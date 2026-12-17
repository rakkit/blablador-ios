//! `bla audit`: a security audit of a codebase by several Blablador models that check each other's work.
//!
//! The rules (roster, lenses, prompts, voting, report) are `blablador_models::audit`, shared with the desktop app;
//! this file runs them. Every model job is a child `bla --json` in careful mode with only the file tools, so a model
//! reads the code with rg and sed but anything that would change a file or run the project is declined: a child has
//! no one to ask. Phases:
//!
//! 0. scanners (semgrep, gitleaks, osv-scanner, when installed) give leads;
//! 1. the longest-context model maps the code into a threat model and priorities;
//! 2. hunters read each unit through one lens at a time, different families on the same unit;
//! 3. each finding is checked by two core models of other families, from the claim and the code alone;
//! 4. split votes go to a judge; 5. the report, in Markdown and SARIF.
//!
//! State is saved after every job in `~/.bla/work/audit/<id>/state.json` (`~/.bla/audits/` before), so `--resume`
//! carries an interrupted audit on.

use crate::config::Settings;
use crate::plugin::Host;
use crate::plugins::{self, permissions::Mode};
use crate::child::Outcome;
use crate::{engine, secret, util};
use blablador_models::audit::{self as rules, Finding, Roster, Status, Track, Unit, Verdict};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// An audit outlives the app or terminal that started it (it can be attached to again), so writing to a closed pipe
// must not end it: std's print macros panic on that, and with panic = "abort" the whole audit died. These shadow
// them in this file and drop the error instead.
macro_rules! println {
    ($($t:tt)*) => {{ use std::io::Write; let _ = writeln!(std::io::stdout(), $($t)*); }};
}
macro_rules! print {
    ($($t:tt)*) => {{ use std::io::Write; let _ = write!(std::io::stdout(), $($t)*); }};
}
macro_rules! eprintln {
    ($($t:tt)*) => {{ use std::io::Write; let _ = writeln!(std::io::stderr(), $($t)*); }};
}

pub const USAGE: &str = "Usage: bla audit [PATH] [options]
       bla audit --roster
       bla audit --resume ID

A read-only security audit of PATH (default: this folder) by several Blablador models working together:
hunters of different model families read each part of the code through one lens at a time, and every
finding must be confirmed from the code by two models that did not report it. Nothing is changed and the
project's code is never run.

Options:
      --models A,B,…    the core models (hunt, verify, judge) instead of the curated ones
      --all             every other served chat model hunts too
      --focus L,…       only these lenses: injection, access, secrets, files, memory, supply
      --budget N        at most N hunting jobs (default 150)
  -j, --jobs N          model jobs at a time (default: every model at once, 2 jobs each)
      --out FILE        also write the report here (.md; the SARIF goes next to it)
      --no-scanners     don't run semgrep, gitleaks or osv-scanner
      --resume ID       carry on an interrupted audit
      --roster          show the models, which are served, and how each has done
  -t, --thinking        show what each model answered (hidden by default)
      --json            JSON lines on stdout for the apps: start, event, progress, done, error";

const UNIT_BYTES: u64 = 60_000;
const MAX_FILE: u64 = 400_000;
/// What `ask` says when a job ran past a limit. No job has one (a model takes as long as it takes), so this is
/// only reached if a caller gives one.
const TOO_LONG: &str = engine::TOO_LONG;
/// What `ask` says when a model kept making the same tool call (`rules::LoopGuard`): the job goes to another model.
const LOOPING: &str = engine::LOOPING;
/// Another model answered the same job first: the engine stopped this attempt.
const BEATEN: &str = "beaten";
/// Plugins a child doesn't need: an auditor reads, it doesn't search the web, remember, delegate or schedule.
const CHILD_OFF: &[&str] = &["skills", "memory", "checkpoints", "blablador", "mcp", "web", "agents", "swarm", "processes", "plan", "hooks", "lean", "timer"];

#[derive(Default)]
struct Options {
    target: Option<String>,
    models: Vec<String>,
    all: bool,
    focus: Vec<String>,
    budget: usize,
    jobs: usize,
    out: Option<PathBuf>,
    scanners: bool,
    resume: Option<String>,
    roster: bool,
    json: bool,
    thinking: bool,
}

fn parse(argv: &[String]) -> Result<Options, String> {
    // jobs 0: as many as the roster allows, worked out once the models are known.
    let mut o = Options { budget: 150, jobs: 0, scanners: true, ..Default::default() };
    let mut it = argv.iter();
    let list = |v: &str| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--models" | "-m" => o.models = list(&value()?),
            "--all" => o.all = true,
            "--focus" => {
                o.focus = list(&value()?);
                if let Some(bad) = o.focus.iter().find(|f| rules::lens(f).is_none()) {
                    return Err(format!("No lens {bad}: injection, access, secrets, files, memory, supply"));
                }
            }
            "--budget" => o.budget = value()?.parse().map_err(|_| "--budget wants a number")?,
            "-j" | "--jobs" => o.jobs = value()?.parse::<usize>().map_err(|_| "--jobs wants a number")?.clamp(1, 64),
            "--out" => o.out = Some(PathBuf::from(value()?)),
            "--no-scanners" => o.scanners = false,
            "--resume" => o.resume = Some(value()?),
            "--roster" => o.roster = true,
            "--json" => o.json = true,
            "-t" | "--thinking" => o.thinking = true,
            "-h" | "--help" => return Err(USAGE.into()),
            _ if a.starts_with('-') => return Err(format!("Unknown option {a}.\n\n{USAGE}")),
            _ if o.target.is_none() => o.target = Some(a.clone()),
            _ => return Err(format!("One folder at a time.\n\n{USAGE}")),
        }
    }
    Ok(o)
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct State {
    id: String,
    target: PathBuf,
    started: String,
    roster: Roster,
    #[serde(default)]
    unavailable: Vec<String>,
    #[serde(default)]
    focus: Vec<String>,
    budget: usize,
    /// 0 scanners, 1 map, 2 hunt, 3 verify, 4 judge, 5 done.
    phase: u8,
    #[serde(default)]
    leads: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    threat_model: String,
    #[serde(default)]
    units: Vec<Unit>,
    /// Hunting jobs finished, by key, so a resumed audit doesn't repeat them.
    #[serde(default)]
    hunted: Vec<String>,
    #[serde(default)]
    findings: Vec<Finding>,
    #[serde(default)]
    jobs: usize,
    #[serde(default)]
    tokens: u64,
    /// The unified fix plan the planner wrote after the checks, and whether it was asked (it may have failed).
    #[serde(default)]
    fix_plan: String,
    #[serde(default)]
    planned: bool,
}

/// Where audits keep their folders: a work folder each, `BLA_HOME/work/audit/<id>/`.
fn audits_dir() -> PathBuf {
    util::bla_home().join("work").join("audit")
}

/// The folders audits are in: the current place, and `BLA_HOME/audits/`, where they were kept before.
pub fn audit_roots() -> [PathBuf; 2] {
    [audits_dir(), util::bla_home().join("audits")]
}

/// The folder of audit `id`: wherever it already is, else the current place.
fn dir_of(id: &str) -> PathBuf {
    audit_roots().into_iter().map(|r| r.join(id)).find(|d| d.join("state.json").is_file()).unwrap_or_else(|| audits_dir().join(id))
}

/// Every audit folder, in both places.
fn audit_folders() -> Vec<PathBuf> {
    audit_roots().iter().filter_map(|r| std::fs::read_dir(r).ok()).flat_map(|e| e.flatten().map(|x| x.path())).collect()
}

impl State {
    fn dir(&self) -> PathBuf {
        dir_of(&self.id)
    }
    fn save(&self) {
        let dir = self.dir();
        let _ = std::fs::create_dir_all(dir.join("logs"));
        // Which chat started it, so that chat follows this audit and no other bla's.
        if let Ok(owner) = std::env::var(OWNER_ENV) {
            if !owner.is_empty() && !dir.join("owner").exists() {
                let _ = std::fs::write(dir.join("owner"), owner);
            }
        }
        let tmp = dir.join("state.json.tmp");
        if let Ok(text) = serde_json::to_string_pretty(self) {
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join("state.json"));
            }
        }
    }
    fn load(id: &str) -> Result<State, String> {
        let text = std::fs::read_to_string(dir_of(id).join("state.json")).map_err(|_| format!("No audit {id} in {}.", audits_dir().display()))?;
        serde_json::from_str(&text).map_err(|e| format!("The audit's state is damaged: {e}"))
    }
}

fn say(text: &str) {
    eprintln!("{}", util::Style::stderr().dim(text));
}

/// The entry point for `bla audit …`.
pub fn main(argv: &[String], cwd: &Path) -> Result<(), String> {
    let o = parse(argv)?;
    THINKING.store(o.thinking, Ordering::Relaxed);
    if o.json {
        JSON.store(true, Ordering::Relaxed);
        // The app shows the error itself; the exit code still says it failed.
        return audit(o, cwd).map_err(|e| {
            emit(serde_json::json!({"type": "error", "text": e}));
            e
        });
    }
    audit(o, cwd)
}

fn audit(o: Options, cwd: &Path) -> Result<(), String> {
    let settings = Settings::load(cwd)?;
    let Some(key) = secret::api_key() else { return Err("No key: run bla login first.".into()) };
    let only: Vec<String> = ["core-tools", "skills", "memory", "checkpoints", "blablador", "mcp", "web", "agents", "swarm", "processes", "plan", "hooks", "lean", "context", "compaction"]
        .map(String::from)
        .to_vec();
    let (loaded, _) = plugins::load(plugins::Options { settings: &settings, cwd, api_key: key, model: settings.model.clone(), source: "startup", mode: Mode::Careful, disabled: &only });
    let host = Host::new(loaded);
    let provider = host.provider(&settings.provider).ok_or("No model provider: the openai plugin is off.")?;
    let served = provider.models()?;
    let tracks = load_tracks();

    if o.roster {
        print_roster(&served, &tracks);
        return Ok(());
    }

    let state = if let Some(id) = &o.resume {
        let mut s = State::load(id)?;
        // Models set aside last time may be back: everyone gets another chance.
        s.unavailable.clear();
        say(&format!("Resuming audit {id} of {} at phase {}.", s.target.display(), s.phase));
        s
    } else {
        let target = util::resolve(cwd, o.target.as_deref().unwrap_or("."));
        let target = target.canonicalize().map_err(|_| format!("No folder {}", target.display()))?;
        if !target.is_dir() {
            return Err(format!("{} is not a folder.", target.display()));
        }
        let roster = rules::roster(&served, &o.models, o.all, &[]);
        check_roster(&roster, &o.models, &served)?;
        let (y, m, d, h, mi, s) = util::utc_now();
        State {
            id: format!("{y:04}{m:02}{d:02}-{h:02}{mi:02}{s:02}-{}", util::random_hex(4)),
            target,
            started: util::timestamp(),
            roster,
            focus: o.focus.clone(),
            budget: o.budget,
            ..Default::default()
        }
    };
    // One at a time, on this machine: two would share the same models and each take twice as long. Another bla's audit
    // is that bla's: it is not shown here, nor stopped from here. It is said, and this one does not start.
    if let Some((id, target)) = running() {
        return Err(format!("Another audit is running ({id}, of {target}), started by another bla; let it finish, or stop it there, then start this one."));
    }
    state.save();
    let lock_file = state.dir().join("running");
    let _ = std::fs::write(&lock_file, std::process::id().to_string());
    let _lock = Lock(lock_file);
    if o.json {
        emit(serde_json::json!({"type": "start", "id": state.id, "dir": state.target, "core": state.roster.core, "extra": state.roster.extra}));
    }
    eprintln!("Audit {} of {}", state.id, state.target.display());
    say(&format!("core: {}", state.roster.core.join(", ")));
    if !state.roster.extra.is_empty() {
        say(&format!("extra hunters: {}", state.roster.extra.join(", ")));
    }
    say(&format!("watch the jobs in {}", state.dir().join("logs").display()));

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        let _ = ctrlc::set_handler(move || {
            if cancel.swap(true, Ordering::Relaxed) {
                std::process::exit(130);
            }
            eprintln!("\nStopping after the jobs that are running; Ctrl-C again quits at once.");
        });
    }
    let files = list_files(&state.target);
    if files.is_empty() {
        return Err("No source files to audit here.".into());
    }
    let known: Vec<String> = files.iter().map(|(f, _)| f.clone()).collect();
    let state = Arc::new(Mutex::new(state));
    // Jobs left half-done by an earlier, interrupted run are not running now.
    let dir = state.lock().unwrap().dir();
    let _ = std::fs::remove_dir_all(dir.join("working"));
    // The apps see each running job's work as it happens.
    if JSON.load(Ordering::Relaxed) {
        let dir = dir.clone();
        std::thread::spawn(move || {
            let mut seen = BTreeMap::new();
            loop {
                emit_working(&dir, &mut seen);
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }
    // Every model works at once, up to `perModel` jobs each when it is set, else the audit's own 2, unless -j says
    // otherwise. The audit is the apps' too: its pace changes only when the user sets one.
    let per_model = match settings.per_model() {
        0 => 2,
        n => n,
    };
    let workers = if o.jobs > 0 { o.jobs } else { (state.lock().unwrap().roster.all().len() + 1) * per_model };
    let run = Runner { state: state.clone(), cancel: cancel.clone(), workers, per_model };

    if phase(&state) == 0 {
        if o.scanners {
            let target = state.lock().unwrap().target.clone();
            let leads = scanners(&target, &cancel);
            state.lock().unwrap().leads = leads;
        }
        advance(&state, 1);
    }
    if phase(&state) == 1 && !cancel.load(Ordering::Relaxed) {
        run.map(&files);
        advance(&state, 2);
    }
    if phase(&state) == 2 && !cancel.load(Ordering::Relaxed) {
        run.hunt(&known);
        if !cancel.load(Ordering::Relaxed) {
            advance(&state, 3);
        }
    }
    if phase(&state) == 3 && !cancel.load(Ordering::Relaxed) {
        run.verify();
        if !cancel.load(Ordering::Relaxed) {
            advance(&state, 4);
        }
    }
    if phase(&state) == 4 && !cancel.load(Ordering::Relaxed) {
        run.judge();
        if !cancel.load(Ordering::Relaxed) && !state.lock().unwrap().planned {
            run.plan();
        }
        if !cancel.load(Ordering::Relaxed) {
            advance(&state, 5);
        }
    }
    let s = state.lock().unwrap().clone();
    if s.phase < 5 {
        progress(&s, &format!("stopped; bla audit --resume {}", s.id));
        tell(&s, &format!("Audit stopped. Carry on with: bla audit --resume {}", s.id));
        if JSON.load(Ordering::Relaxed) {
            emit(serde_json::json!({"type": "stopped", "id": s.id}));
        }
        return Ok(());
    }
    let mut tracks = tracks;
    if !s.dir().join("recorded").exists() {
        rules::record(&mut tracks, &s.findings);
        save_tracks(&tracks);
        let _ = std::fs::write(s.dir().join("recorded"), "");
    }
    write_report(&s, o.out.as_deref())
}

/// Whether this chat shows audits: only once it asked, with `/audit`, so an audit doesn't fill every open chat — and then
/// only its own (see `mine`).
pub static FOLLOWING: AtomicBool = AtomicBool::new(false);

/// Set on the audit a chat starts, and written into its folder as `owner`.
pub const OWNER_ENV: &str = "BLA_AUDIT_OWNER";

/// This process's token, given to the audits it starts.
pub fn token() -> &'static str {
    static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TOKEN.get_or_init(|| util::random_hex(12))
}

/// This chat's audit, newest, as job_status gives it: where it is, what it has found so far, and its last steps.
pub fn progress_of_mine() -> Option<String> {
    // The one most recently saved, of those this chat started.
    let dir = audit_folders()
        .into_iter()
        .filter(|d| mine(d))
        .filter_map(|d| Some((std::fs::metadata(d.join("state.json")).ok()?.modified().ok()?, d)))
        .max_by_key(|(at, _)| *at)?
        .1;
    let s: State = serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).ok()?).ok()?;
    const PHASES: [&str; 6] = ["running the scanners", "mapping the code", "hunting", "verifying", "judging", "done"];
    let mut out = format!(
        "Audit {} of {}: {} (phase {} of 5), {} model jobs run, {} findings so far.",
        s.id,
        s.target.display(),
        PHASES[(s.phase as usize).min(5)],
        s.phase,
        s.jobs,
        s.findings.len()
    );
    for f in s.findings.iter().take(10) {
        out.push_str(&format!("\n  {:?} {} ({}:{})", f.severity, f.title, f.file, f.line));
    }
    if let Ok(p) = std::fs::read_to_string(dir.join("progress")) {
        out.push_str(&format!("\nNow: {}", p.trim()));
    }
    if let Ok(events) = std::fs::read_to_string(dir.join("events")) {
        let lines: Vec<&str> = events.lines().collect();
        out.push_str(&format!("\nLast steps:\n  {}", lines[lines.len().saturating_sub(8)..].join("\n  ")));
    }
    Some(out)
}

/// Whether an audit folder is one this chat started. Following "every audit" once this chat had run one showed another
/// bla's audit, started later, as if it were this chat's.
fn mine(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("owner")).is_ok_and(|o| o.trim() == token())
}

/// Set by `--json`: the apps read stdout as JSON lines instead of the text meant for a terminal.
static JSON: AtomicBool = AtomicBool::new(false);
/// Set by `-t`: each model's answer is printed in the terminal. The apps always get them (as `output` lines) and
/// keep them folded away like a reply's thinking.
static THINKING: AtomicBool = AtomicBool::new(false);

/// What a model answered for one job: kept in `outputs.jsonl` (so an attached viewer sees it too), sent to the apps,
/// and printed dimmed under `-t`.
fn output(dir: &Path, key: &str, label: &str, model: &str, text: &str) {
    let line = serde_json::json!({"type": "output", "key": key, "label": label, "model": model, "text": text});
    {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("outputs.jsonl")) {
            let _ = writeln!(f, "{line}");
        }
    }
    show_output(&line);
}

fn show_output(line: &serde_json::Value) {
    if JSON.load(Ordering::Relaxed) {
        emit(line.clone());
    } else if THINKING.load(Ordering::Relaxed) {
        let style = util::Style::stderr();
        eprintln!("{}", style.dim(&format!("── {} · {}\n{}\n", line["model"].as_str().unwrap_or(""), line["label"].as_str().unwrap_or(""), line["text"].as_str().unwrap_or("").trim())));
    }
}

fn emit(v: serde_json::Value) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

/// Says what is happening, on stderr and in `events`, which a chat that started the audit shows in its transcript.
fn tell(s: &State, text: &str) {
    tell_in(&s.dir(), text)
}

fn tell_in(dir: &Path, text: &str) {
    if JSON.load(Ordering::Relaxed) {
        emit(serde_json::json!({"type": "event", "text": text}));
    } else {
        eprintln!("{text}");
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("events")) {
        let _ = writeln!(f, "{}", text.replace('\n', " "));
    }
}

/// One line on how far the audit is, for the chat's status bar (`live`).
fn progress(s: &State, doing: &str) {
    let found = s.findings.len();
    let confirmed = s.findings.iter().filter(|f| rules::final_status(f) == Status::Confirmed).count();
    let line = format!("audit {}: {doing} · {found} reported, {confirmed} confirmed", s.target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    if JSON.load(Ordering::Relaxed) {
        emit(serde_json::json!({"type": "progress", "text": line, "phase": s.phase}));
    }
    let _ = std::fs::write(s.dir().join("progress"), line);
}

/// What a chat shows of an audit: its steps, and each model's answer, folded away like a reply's thinking.
#[derive(Debug, PartialEq)]
pub enum Feed {
    Line(String),
    Output { title: String, text: String },
}

/// What audits have written since `since` that this reader hasn't seen, from their `events` and `outputs.jsonl`;
/// a running audit is followed from its first step even if it started before the chat. `seen` keeps how far each
/// file has been read. The chat calls it about once a second.
pub fn new_events(seen: &mut BTreeMap<PathBuf, u64>, since: std::time::SystemTime) -> Vec<Feed> {
    let mut out = Vec::new();
    let dirs = audit_folders();
    let mut dirs: Vec<PathBuf> = dirs;
    dirs.sort();
    for dir in dirs.into_iter().filter(|d| mine(d)) {
        let live = std::fs::read_to_string(dir.join("running")).ok().and_then(|t| t.trim().parse::<u32>().ok()).is_some_and(alive);
        for name in ["events", "outputs.jsonl"] {
            let path = dir.join(name);
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if !live && meta.modified().map(|m| m < since).unwrap_or(true) {
                continue;
            }
            let from = *seen.get(&path).unwrap_or(&0);
            if meta.len() <= from {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let fresh = &bytes[(from as usize).min(bytes.len())..];
            // Only whole lines: the writer may be half way through one.
            let Some(end) = fresh.iter().rposition(|b| *b == b'\n') else { continue };
            for line in String::from_utf8_lossy(&fresh[..end]).lines() {
                if name == "events" {
                    out.push(Feed::Line(line.to_string()));
                } else if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                    let title = format!("{} · {}", v["model"].as_str().unwrap_or(""), v["label"].as_str().unwrap_or(""));
                    out.push(Feed::Output { title, text: v["text"].as_str().unwrap_or("").to_string() });
                }
            }
            seen.insert(path, from + end as u64 + 1);
        }
    }
    out
}

/// The newest stopped audit of `target` (an id), when it has not reached its report and nothing runs it: what `/audit`
/// in that folder offers to resume.
pub fn stopped_of(target: &Path) -> Option<String> {
    let target = util::real_path(target);
    let mut ids: Vec<String> = audit_folders()
        .iter()
        // Not one that is running — but a `running` file left by a bla that was killed is not a running audit, and
        // skipping it meant a killed audit was never offered to resume: a new one started instead.
        .filter(|d| !std::fs::read_to_string(d.join("running")).ok().and_then(|t| t.trim().parse::<u32>().ok()).is_some_and(alive))
        .filter_map(|d| d.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .collect();
    ids.sort();
    ids.into_iter().rev().find(|id| State::load(id).ok().is_some_and(|s| s.phase < 5 && util::real_path(&s.target) == target))
}

/// The newest audit's progress line while one is running (or ended in the last five minutes), for the status bar.
pub fn live() -> Option<String> {
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    for dir in audit_folders().into_iter().filter(|d| mine(d)) {
        let p = dir.join("progress");
        if let Ok(t) = std::fs::metadata(&p).and_then(|m| m.modified()) {
            if t.elapsed().map(|d| d < Duration::from_secs(300)).unwrap_or(false) && newest.as_ref().map(|n| t > n.0).unwrap_or(true) {
                newest = Some((t, p));
            }
        }
    }
    std::fs::read_to_string(newest?.1).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// Whether a process is still alive, so a lock left by a crash doesn't block audits for ever.
pub fn alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    let probe = Command::new("kill").args(["-0", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success());
    #[cfg(windows)]
    let probe = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()));
    probe.unwrap_or(false)
}

/// The audit that is running now, if any: its id and folder. One at a time, because two would share the same models
/// and each would take twice as long, and two of the same folder would do the same work twice.
pub fn running() -> Option<(String, String)> {
    for dir in audit_folders() {
        let Ok(text) = std::fs::read_to_string(dir.join("running")) else { continue };
        let pid = text.trim().parse::<u32>().unwrap_or(0);
        let id = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if pid != 0 && alive(pid) {
            let target = State::load(&id).map(|s| s.target.display().to_string()).unwrap_or_default();
            return Some((id, target));
        }
        let _ = std::fs::remove_file(dir.join("running"));
    }
    None
}

/// Removes the lock when the audit ends, however it ends.
struct Lock(PathBuf);
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}


/// The jobs running now and what each has done so far, from `working/`: sends a `working` line for each one that
/// changed and `working_done` for each that ended. `seen` keeps what was last sent.
fn emit_working(dir: &Path, seen: &mut BTreeMap<String, String>) {
    let mut now: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    for e in std::fs::read_dir(dir.join("working")).into_iter().flatten().flatten() {
        if let Ok(v) = std::fs::read_to_string(e.path()).map_err(|_| ()).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).map_err(|_| ())) {
            now.insert(v["key"].as_str().unwrap_or_default().to_string(), v);
        }
    }
    for (key, v) in &now {
        let text = v["text"].as_str().unwrap_or_default().to_string();
        if seen.get(key) != Some(&text) {
            let mut line = v.clone();
            line["type"] = "working".into();
            emit(line);
            seen.insert(key.clone(), text);
        }
    }
    let gone: Vec<String> = seen.keys().filter(|k| !now.contains_key(*k)).cloned().collect();
    for key in gone {
        emit(serde_json::json!({"type": "working_done", "key": key}));
        seen.remove(&key);
    }
}

fn phase(state: &Mutex<State>) -> u8 {
    state.lock().unwrap().phase
}

fn advance(state: &Mutex<State>, to: u8) {
    let mut s = state.lock().unwrap();
    s.phase = to;
    s.save();
    let doing = ["scanning", "mapping", "hunting", "checking", "judging", "writing the report"][to.min(5) as usize];
    progress(&s, doing);
}

fn check_roster(r: &Roster, asked: &[String], served: &[String]) -> Result<(), String> {
    if let Some(missing) = asked.iter().find(|m| !served.iter().any(|s| s.eq_ignore_ascii_case(m))) {
        return Err(format!("{missing} is not served; bla -l lists the models."));
    }
    let families: std::collections::BTreeSet<String> = r.core.iter().map(|m| rules::family(m)).collect();
    if families.len() < 3 {
        return Err(format!(
            "An audit needs at least three core model families (one finds, two others check); only {} {} served.",
            r.core.join(", "),
            if r.core.len() == 1 { "is" } else { "are" }
        ));
    }
    Ok(())
}

fn print_roster(served: &[String], tracks: &BTreeMap<String, Track>) {
    print!("{}", roster_text(served, tracks));
}

/// The roster as text: the curated models with their role, whether they are served and how they have done, then
/// the served chat models the table doesn't know yet. For `bla audit --roster` and `/audit --roster`.
pub fn roster_text(served: &[String], tracks: &BTreeMap<String, Track>) -> String {
    let (curated, unknown) = rules::roster_review(served);
    let mut out = String::new();
    for (e, up) in curated {
        let record = tracks
            .get(e.id)
            .map(|t| match t.precision() {
                Some(p) => format!("  {:.0}% of {} findings held up", p * 100.0, t.confirmed + t.rejected),
                None => format!("  {} reported so far", t.reported),
            })
            .unwrap_or_default();
        let role = format!("{:?}", e.role).to_lowercase();
        out.push_str(&format!("{:<34} {:<9} {}{}{}\n", e.id, role, e.note, record, if up { "" } else { "  (not served)" }));
    }
    if !unknown.is_empty() {
        out.push_str("\nServed chat models the roster doesn't know (they hunt only with --all; add them to ROSTER in shared/src/audit.rs):\n");
        for m in unknown {
            out.push_str(&format!("  {m}\n"));
        }
    }
    out
}

/// The roster with this machine's record of how each model has done.
pub fn roster_now(served: &[String]) -> String {
    roster_text(served, &load_tracks())
}

fn tracks_file() -> PathBuf {
    util::bla_home().join("audit-models.json")
}
fn load_tracks() -> BTreeMap<String, Track> {
    std::fs::read_to_string(tracks_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}
fn save_tracks(t: &BTreeMap<String, Track>) {
    if let Ok(text) = serde_json::to_string_pretty(t) {
        let _ = std::fs::write(tracks_file(), text);
    }
}

/// The source files, relative with `/`: git's list when it is a repository (so .gitignore holds), else a walk.
fn list_files(root: &Path) -> Vec<(String, u64)> {
    let mut names: Vec<String> = Vec::new();
    let git = Command::new("git").args(["ls-files", "-z", "--cached", "--others", "--exclude-standard"]).current_dir(root).stderr(Stdio::null()).output();
    match git {
        Ok(out) if out.status.success() && !out.stdout.is_empty() => {
            names = String::from_utf8_lossy(&out.stdout).split('\0').filter(|s| !s.is_empty()).map(String::from).collect();
        }
        _ => walk(root, root, &mut names, 0),
    }
    names
        .into_iter()
        .filter(|n| rules::is_code(n) && !n.split('/').any(|part| rules::SKIP_DIRS.contains(&part)))
        .filter_map(|n| {
            let meta = std::fs::symlink_metadata(root.join(&n)).ok()?;
            (meta.is_file() && meta.len() > 0 && meta.len() <= MAX_FILE).then(|| (n, meta.len()))
        })
        .collect()
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>, depth: usize) {
    if depth > 20 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            if !rules::SKIP_DIRS.contains(&name.as_str()) && (!name.starts_with('.') || name == ".github") {
                walk(root, &e.path(), out, depth + 1);
            }
        } else if kind.is_file() {
            if let Ok(rel) = e.path().strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

/// Phase 0: whatever scanners are installed, each as leads by file.
fn scanners(root: &Path, cancel: &AtomicBool) -> BTreeMap<String, Vec<String>> {
    let mut leads: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut add = |file: &str, text: String| {
        let file = file.trim_start_matches("./").to_string();
        let list = leads.entry(file).or_default();
        if list.len() < 15 {
            list.push(text);
        }
    };
    let run = |program: &str, args: &[&str]| -> Option<String> {
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(root);
        say(&format!("scanner: {program}"));
        match util::run(cmd, b"", Duration::from_secs(600), cancel) {
            Ok(done) => Some(String::from_utf8_lossy(&done.stdout).to_string()),
            Err(_) => None,
        }
    };
    let installed = |p: &str| Command::new(p).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok();

    if installed("semgrep") {
        if let Some(out) = run("semgrep", &["scan", "--config", "p/security-audit", "--metrics", "off", "--json", "--quiet", "."]) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out) {
                for r in v["results"].as_array().into_iter().flatten() {
                    let msg = r["extra"]["message"].as_str().unwrap_or_default();
                    add(r["path"].as_str().unwrap_or_default(), format!("semgrep line {}: {}", r["start"]["line"], util::clip(msg, 200)));
                }
            }
        }
    }
    if installed("gitleaks") {
        let report = std::env::temp_dir().join(format!("bla-gitleaks-{}.json", util::random_hex(6)));
        let path = report.to_string_lossy().to_string();
        let _ = run("gitleaks", &["dir", ".", "--no-banner", "--redact", "--report-format", "json", "--report-path", &path]);
        if let Ok(text) = std::fs::read_to_string(&report) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                for r in v.as_array().into_iter().flatten() {
                    add(r["File"].as_str().unwrap_or_default(), format!("gitleaks line {}: possible secret ({})", r["StartLine"], r["RuleID"].as_str().unwrap_or("?")));
                }
            }
        }
        let _ = std::fs::remove_file(report);
    }
    if installed("osv-scanner") {
        if let Some(out) = run("osv-scanner", &["scan", "source", "-r", "--format", "json", "."]) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out) {
                for r in v["results"].as_array().into_iter().flatten() {
                    let file = r["source"]["path"].as_str().unwrap_or_default();
                    let rel = Path::new(file).strip_prefix(root).map(|p| p.to_string_lossy().to_string()).unwrap_or(file.to_string());
                    for p in r["packages"].as_array().into_iter().flatten() {
                        let ids: Vec<&str> = p["vulnerabilities"].as_array().into_iter().flatten().filter_map(|x| x["id"].as_str()).collect();
                        add(&rel, format!("osv-scanner: {} {} has {}", p["package"]["name"].as_str().unwrap_or("?"), p["package"]["version"].as_str().unwrap_or("?"), ids.join(", ")));
                    }
                }
            }
        }
    }
    let n: usize = leads.values().map(Vec::len).sum();
    if n > 0 {
        say(&format!("scanners: {n} leads in {} files", leads.len()));
    }
    leads
}

struct Runner {
    state: Arc<Mutex<State>>,
    cancel: Arc<AtomicBool>,
    workers: usize,
    /// Jobs on one model at once: the `perModel` setting.
    per_model: usize,
}

/// A model job of the audit: what the engine schedules, and the prompt it is asked.
struct Job {
    key: String,
    label: String,
    prompt: String,
    /// Models to try in order; the first that answers does the job.
    models: Vec<String>,
}

/// What a job hands back: the model that did it and its answer.
type Done = (String, String);

/// The audit's side of the engine: each attempt is a read-only child bla (`ask`), and each answer is counted,
/// shown and handed to the phase's `done`.
struct Audit<'a> {
    runner: &'a Runner,
    prompts: BTreeMap<String, String>,
    target: PathBuf,
    logs: PathBuf,
    total: usize,
    finished: Mutex<usize>,
    /// Attempts running per job: a second one is a racing copy, with its own log and live trace.
    running: Mutex<BTreeMap<String, usize>>,
    /// Tokens each attempt spent, until its answer is kept.
    tokens: Mutex<BTreeMap<(String, String), u64>>,
    done: &'a (dyn Fn(&engine::Job, Option<Done>) + Sync),
}

impl engine::Exec for Audit<'_> {
    fn attempt(&self, job: &engine::Job, model: &str, _carry: Option<&str>, stop: &AtomicBool) -> Result<(String, u64, u64), String> {
        let racing = {
            let mut r = self.running.lock().unwrap();
            let n = r.entry(job.key.clone()).or_default();
            *n += 1;
            *n > 1
        };
        // A racing copy keeps its own log and live trace, so both show in the apps.
        let name = job.key.replace(['/', ' ', ':'], "_") + if racing { "-race" } else { "" };
        let log = self.logs.join(format!("{name}.txt"));
        let working = self.logs.parent().unwrap_or(&self.logs).join("working");
        let _ = std::fs::create_dir_all(&working);
        let live_file = working.join(format!("{name}.json"));
        let head = serde_json::json!({"key": job.key, "label": job.label, "model": model});
        let prompt = self.prompts.get(&job.key).map(String::as_str).unwrap_or_default();
        let result = ask(model, prompt, &self.target, &log, None, &self.runner.cancel, stop, Some((live_file.clone(), head)));
        let _ = std::fs::remove_file(&live_file);
        if let Some(n) = self.running.lock().unwrap().get_mut(&job.key) {
            *n -= 1;
        }
        let (answer, tokens, requests) = result?;
        self.tokens.lock().unwrap().insert((job.key.clone(), model.to_string()), tokens);
        Ok((answer, tokens, requests))
    }

    fn settled(&self, job: &engine::Job, result: Option<Done>) -> Vec<engine::Job> {
        if let Some((model, answer)) = &result {
            let tokens = self.tokens.lock().unwrap().remove(&(job.key.clone(), model.clone())).unwrap_or(0);
            {
                let mut s = self.runner.state.lock().unwrap();
                s.jobs += 1;
                s.tokens += tokens;
            }
            let n = {
                let mut f = self.finished.lock().unwrap();
                *f += 1;
                *f
            };
            say(&format!("  [{n}/{}] {} · {model}", self.total, job.label));
            {
                let s = self.runner.state.lock().unwrap();
                let doing = ["scanning", "mapping", "hunting", "checking", "judging", "reporting"][s.phase.min(5) as usize];
                progress(&s, &format!("{doing} {n}/{}", self.total));
            }
            output(self.logs.parent().unwrap_or(&self.logs), &job.key, &job.label, model, answer);
        }
        (self.done)(job, result);
        Vec::new()
    }

    fn say(&self, text: &str) {
        say(text);
    }

    fn tell(&self, text: &str) {
        tell_in(self.logs.parent().unwrap_or(&self.logs), text);
    }

    fn usable(&self, model: &str) -> bool {
        !self.runner.state.lock().unwrap().unavailable.iter().any(|m| m == model)
    }

    fn failed(&self, job: &engine::Job, model: &str, error: &str) {
        // A model that errors (down, out of quota, refusing) is set aside for the rest of the audit; the job goes
        // back for the next one. A rate limit is not an error: the engine waits for the model instead.
        let mut s = self.runner.state.lock().unwrap();
        tell(&s, &format!("  {model} failed on {}: {}; it sits out the rest of the audit", job.label, util::clip(error, 160)));
        if !s.unavailable.iter().any(|m| m == model) {
            s.unavailable.push(model.to_string());
            s.save();
        }
    }

    fn skipped(&self, job: &engine::Job, why: &str) {
        say(&format!("  skipped {}: {why}; `bla audit --resume` tries it again", job.label));
    }
}

impl Runner {
    fn target(&self) -> PathBuf {
        self.state.lock().unwrap().target.clone()
    }

    /// Runs jobs `workers` at a time, at most `per_model` on one model, and calls `done` with each answer as it comes.
    /// When the queue is empty and a job has run far longer than the others, an idle model takes a copy of it: the
    /// first answer wins and the other attempt is stopped. The scheduling is `engine::run`'s.
    fn run(&self, jobs: Vec<Job>, done: impl Fn(&engine::Job, Option<Done>) + Sync) {
        let total = jobs.len();
        let logs = self.state.lock().unwrap().dir().join("logs");
        let prompts = jobs.iter().map(|j| (j.key.clone(), j.prompt.clone())).collect();
        let jobs: Vec<engine::Job> = jobs.into_iter().map(|j| engine::Job::new(j.key, j.label, j.models)).collect();
        let exec = Audit {
            runner: self,
            prompts,
            target: self.target(),
            logs,
            total,
            finished: Mutex::new(0),
            running: Mutex::new(BTreeMap::new()),
            tokens: Mutex::new(BTreeMap::new()),
            done: &done,
        };
        // One worker per job at most, as before: a lone job (the map, the plan) is never raced.
        let limits = engine::Limits { workers: self.workers.min(total.max(1)), per_model: self.per_model, stall: None, budget_requests: None };
        engine::run(jobs, &limits, &self.cancel, &exec);
    }

    fn map(&self, files: &[(String, u64)]) {
        let (target, roster) = {
            let s = self.state.lock().unwrap();
            (s.target.clone(), s.roster.clone())
        };
        tell(&self.state.lock().unwrap(), &format!("Audit 1/5: mapping {} files with {}", files.len(), roster.mapper));
        let tree: Vec<String> = files.iter().take(3000).map(|(f, n)| format!("{f} ({n} B)")).collect();
        let manifests = manifests(&target, files);
        let mut models = vec![roster.mapper.clone()];
        models.extend(roster.core.iter().cloned());
        let job = Job { key: "map".into(), label: "map".into(), prompt: rules::map_prompt(&tree.join("\n"), &manifests), models };
        let answer = Mutex::new(None);
        self.run(vec![job], |_, done| *answer.lock().unwrap() = done.map(|d| d.1));
        let answer = answer.into_inner().unwrap().unwrap_or_default();
        let map = rules::extract_json(&answer).unwrap_or_default();
        let mut units = rules::units(files, UNIT_BYTES);
        let threat_model = if map.is_object() {
            rules::prioritise(&mut units, &map);
            threat_text(&map)
        } else {
            for u in &mut units {
                u.priority = 3;
            }
            // No map: a chat reply ("may I run bash?") is no threat model, and pasting it into every hunting prompt
            // only confuses the hunters.
            say("  the map came back without its JSON; every unit gets the same priority and no threat model");
            String::new()
        };
        let mut s = self.state.lock().unwrap();
        s.threat_model = threat_model;
        s.units = units;
        say(&format!("  {} units", s.units.len()));
    }

    fn hunt(&self, known: &[String]) {
        let s = self.state.lock().unwrap().clone();
        let hunters = s.roster.all();
        let mut jobs = Vec::new();
        let mut turn = 0usize;
        for (ui, u) in s.units.iter().enumerate() {
            let used: &mut Vec<String> = &mut Vec::new();
            for (li, lens) in lenses_for(u, &s.focus).into_iter().enumerate() {
                // A second hunter on the units that matter most, from yet another family.
                let copies = if u.priority >= 4 && li < 2 { 2 } else { 1 };
                for c in 0..copies {
                    let key = format!("hunt-{ui}-{lens}-{c}");
                    // Rotate through the hunters, preferring a family this unit hasn't had yet.
                    let mut order: Vec<String> = (0..hunters.len()).map(|i| hunters[(turn + i) % hunters.len()].clone()).collect();
                    order.sort_by_key(|m| used.iter().any(|u| rules::family(u) == rules::family(m)));
                    turn += 1;
                    used.push(order[0].clone());
                    if s.hunted.contains(&key) {
                        continue;
                    }
                    let leads: Vec<String> = u.files.iter().flat_map(|f| s.leads.get(f).into_iter().flatten().map(move |l| format!("{f}: {l}"))).collect();
                    jobs.push(Job { key, label: format!("{} ({lens})", u.name), prompt: rules::hunt_prompt(u, lens, &s.threat_model, &leads), models: order });
                }
            }
        }
        let skipped = jobs.len().saturating_sub(s.budget.saturating_sub(s.hunted.len()));
        jobs.truncate(s.budget.saturating_sub(s.hunted.len()));
        tell(&s, &format!("Audit 2/5: {} hunting jobs over {} units{}", jobs.len(), s.units.len(), if skipped > 0 { format!(" ({skipped} over the budget left out)") } else { String::new() }));
        self.run(jobs, |job, done| {
            let mut s = self.state.lock().unwrap();
            if let Some((model, answer)) = done {
                let lens = job.key.split('-').nth(2).unwrap_or_default();
                let found = rules::parse_findings(&answer, &model, lens, known);
                let before: Vec<String> = s.findings.iter().map(|f| format!("{}:{}", f.id, f.finders.len())).collect();
                let mut all = std::mem::take(&mut s.findings);
                all.extend(found);
                s.findings = rules::dedupe(all);
                let news: Vec<String> = s
                    .findings
                    .iter()
                    .filter(|f| !before.contains(&format!("{}:{}", f.id, f.finders.len())))
                    .map(|f| {
                        if f.finders.len() == 1 {
                            format!("  {} {}: {} at {}:{} (found by {model})", f.id, f.severity.name(), f.title, f.file, f.line)
                        } else {
                            format!("  {} also found by {model}: {}", f.id, f.title)
                        }
                    })
                    .collect();
                for n in news {
                    tell(&s, &n);
                }
                // Only a job that got an answer counts as done; a skipped one is hunted again on resume.
                s.hunted.push(job.key.clone());
            }
            s.save();
        });
    }

    fn verify(&self) {
        let s = self.state.lock().unwrap().clone();
        let dir = s.dir();
        let mut load: BTreeMap<String, usize> = BTreeMap::new();
        let mut jobs = Vec::new();
        for f in s.findings.iter().filter(|f| f.status == Status::Open) {
            let mut who = rules::verifiers(f, &s.roster.core, &load, 4);
            // Too few other families among the core: extra hunters may check, never the finder's family.
            if who.len() < 2 {
                who.extend(rules::verifiers(f, &s.roster.extra, &load, 2 - who.len()));
            }
            let voted: Vec<&String> = f.votes.iter().map(|v| &v.model).collect();
            let todo: Vec<String> = who.into_iter().filter(|m| !voted.contains(&m)).collect();
            for (n, slot) in (f.votes.len()..2).enumerate() {
                // Each slot tries its own model first, then the rest of the candidates.
                let mut models = todo.clone();
                let turn = n.min(models.len().saturating_sub(1));
                models.rotate_left(turn);
                if let Some(first) = models.first() {
                    *load.entry(first.clone()).or_default() += 1;
                }
                jobs.push(Job { key: format!("verify-{}-{slot}", f.id), label: format!("check {} {}", f.id, util::clip(&f.title, 60)), prompt: rules::verify_prompt(f), models });
            }
        }
        tell(&s, &format!("Audit 3/5: checking {} findings with {} reviews by other model families", s.findings.len(), jobs.len()));
        self.run(jobs, |job, done| {
            let id = job.key.split('-').nth(1).unwrap_or_default().to_string();
            let mut s = self.state.lock().unwrap();
            if let Some(f) = s.findings.iter_mut().find(|f| f.id == id) {
                if let Some((model, answer)) = done {
                    // A model can't check the same finding twice, nor one its own family reported.
                    if !f.votes.iter().any(|v| v.model == model) && f.finders.first().is_none_or(|m| rules::family(m) != rules::family(&model)) {
                        let vote = rules::parse_vote(&answer, &model).unwrap_or(rules::Vote { model: model.clone(), verdict: Verdict::Unsure, reason: "gave no verdict".into(), severity: None });
                        f.votes.push(vote);
                    }
                }
                if f.votes.len() >= 2 {
                    f.status = rules::decide(&f.votes);
                    let line = match f.status {
                        Status::Confirmed => format!("  {} confirmed by {}: {}", f.id, f.votes.iter().map(|v| v.model.as_str()).collect::<Vec<_>>().join(" and "), f.title),
                        Status::Rejected => format!("  {} rejected as a false positive: {}", f.id, f.title),
                        _ => format!("  {} disputed, goes to a judge: {}", f.id, f.title),
                    };
                    tell_in(&dir, &line);
                }
            }
            s.save();
        });
        // Whatever couldn't get two votes goes to the judge.
        let mut s = self.state.lock().unwrap();
        for f in s.findings.iter_mut().filter(|f| f.status == Status::Open) {
            f.status = Status::Disputed;
        }
        s.save();
    }

    /// One unified fix plan for everything confirmed: shared causes fixed once, in an order that breaks nothing. The
    /// strongest core model writes it from the code; when it can't, the report uses the hunters' own fixes.
    fn plan(&self) {
        let s = self.state.lock().unwrap().clone();
        let confirmed = rules::ranked(&s.findings);
        let undecided: Vec<&Finding> = s.findings.iter().filter(|f| rules::final_status(f) == Status::Disputed).collect();
        if confirmed.is_empty() && undecided.is_empty() {
            self.state.lock().unwrap().planned = true;
            return;
        }
        let mut models = s.roster.core.clone();
        if let Some(i) = models.iter().position(|m| m == "alias-kimi-k31-pro") {
            let kimi = models.remove(i);
            models.insert(0, kimi);
        }
        tell(&s, &format!("Audit 5/5: writing one fix plan for {} findings with {}", confirmed.len() + undecided.len(), models.first().cloned().unwrap_or_default()));
        let job = Job { key: "plan".into(), label: "fix plan".into(), prompt: rules::plan_prompt(&confirmed, &undecided), models };
        let answer = Mutex::new(None);
        self.run(vec![job], |_, done| *answer.lock().unwrap() = done.map(|d| d.1));
        let mut st = self.state.lock().unwrap();
        st.fix_plan = answer.into_inner().unwrap().unwrap_or_default().trim().to_string();
        st.planned = true;
        st.save();
    }

    fn judge(&self) {
        let s = self.state.lock().unwrap().clone();
        let dir = s.dir();
        let jobs: Vec<Job> = s
            .findings
            .iter()
            .filter(|f| f.status == Status::Disputed && f.judge.is_none())
            .map(|f| {
                let taken: Vec<String> = f.finders.iter().take(1).chain(f.votes.iter().map(|v| &v.model)).map(|m| rules::family(m)).collect();
                let mut models: Vec<String> = s.roster.core.iter().filter(|m| !taken.contains(&rules::family(m))).cloned().collect();
                // Everyone has spoken: a core model that didn't find it may still judge.
                models.extend(s.roster.core.iter().filter(|m| f.finders.first().is_none_or(|x| rules::family(x) != rules::family(m))).cloned());
                models.dedup();
                Job { key: format!("judge-{}", f.id), label: format!("judge {} {}", f.id, util::clip(&f.title, 60)), prompt: rules::judge_prompt(f), models }
            })
            .collect();
        tell(&s, &format!("Audit 4/5: {} disputed findings to judge", jobs.len()));
        self.run(jobs, |job, done| {
            let id = job.key.trim_start_matches("judge-");
            let mut s = self.state.lock().unwrap();
            if let (Some(f), Some((model, answer))) = (s.findings.iter_mut().find(|f| f.id == id), done) {
                f.judge = rules::parse_vote(&answer, &model);
                if let Some(j) = f.judge.clone() {
                    let line = format!("  {} {} by the judge, {}: {}", f.id, format!("{:?}", j.verdict).to_lowercase(), j.model, f.title);
                    tell_in(&dir, &line);
                }
            }
            s.save();
        });
    }
}

/// The lenses a unit is read through: supply only where there are manifests or CI, memory only in languages where
/// it is the programmer's problem, and fewer for tests and generated code.
fn lenses_for(u: &Unit, focus: &[String]) -> Vec<&'static str> {
    let ext = |e: &[&str]| u.files.iter().any(|f| e.iter().any(|x| f.to_ascii_lowercase().ends_with(x)));
    let manifests = u.files.iter().any(|f| {
        let l = f.to_ascii_lowercase();
        l.starts_with(".github/") || l.ends_with("cargo.toml") || l.ends_with("package.json") || l.ends_with(".gradle") || l.ends_with(".kts") || l.ends_with("requirements.txt") || l.ends_with("pyproject.toml") || l.ends_with("dockerfile") || l.ends_with("go.mod") || l.ends_with("package.swift")
    });
    let mut out: Vec<&'static str> = Vec::new();
    for (name, _) in rules::LENSES {
        let fits = match *name {
            "supply" => manifests,
            "memory" => ext(&[".c", ".h", ".cc", ".cpp", ".hpp", ".m", ".mm", ".rs", ".go", ".swift", ".zig"]),
            "access" => u.priority >= 2,
            "secrets" => true,
            _ => !manifests || u.files.len() > 1,
        };
        if fits && (focus.is_empty() || focus.iter().any(|f| f == name)) {
            out.push(name);
        }
    }
    if u.priority <= 1 && focus.is_empty() {
        out.retain(|l| *l == "secrets" || *l == "injection");
    }
    out
}

/// READMEs and manifests for the map, up to 20 kB.
fn manifests(root: &Path, files: &[(String, u64)]) -> String {
    let mut out = String::new();
    let wanted = |f: &str| {
        let name = f.rsplit('/').next().unwrap_or(f).to_ascii_lowercase();
        f.matches('/').count() <= 2
            && (name.starts_with("readme") || ["cargo.toml", "package.json", "build.gradle.kts", "package.swift", "pyproject.toml", "go.mod", "dockerfile", "info.plist", "androidmanifest.xml"].contains(&name.as_str()) || name.ends_with(".entitlements"))
    };
    let mut names: Vec<String> = files.iter().map(|(f, _)| f.clone()).filter(|f| wanted(f)).collect();
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.to_ascii_lowercase().starts_with("readme") && !names.contains(&n) {
                names.insert(0, n);
            }
        }
    }
    for n in names {
        if out.len() > 20_000 {
            break;
        }
        if let Ok(text) = std::fs::read_to_string(root.join(&n)) {
            out.push_str(&format!("\n--- {n}\n{}\n", util::clip(&text, 4_000)));
        }
    }
    out
}

fn threat_text(map: &serde_json::Value) -> String {
    let list = |k: &str| map[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| format!("- {x}")).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let text = format!(
        "{}\n\nEntry points:\n{}\n\nTrust boundaries:\n{}\n\nAssets:\n{}",
        map["summary"].as_str().unwrap_or_default(),
        list("entry_points"),
        list("trust_boundaries"),
        list("assets")
    );
    util::clip(&text, 4_000).to_string()
}

/// One model job: a child bla in careful mode, read-only, its events logged. Fails when the child gives no answer,
/// which is how a model that is down or out of quota shows.
/// While a job runs, what its model has done so far — the files it opened and what it wrote — goes to `live`
/// (about once a second), so the chats can show it working instead of an empty trace until it ends.
fn ask(model: &str, prompt: &str, cwd: &Path, log: &Path, limit: Option<Duration>, cancel: &AtomicBool, beaten: &AtomicBool, live: Option<(PathBuf, serde_json::Value)>) -> Result<(String, u64, u64), String> {
    let me = util::own_exe().ok_or("Can't find bla's own program (moved or deleted by an upgrade?).")?;
    let mut cmd = Command::new(me);
    cmd.args(["--json", "--quiet", "--mode", "careful", "-m", model]);
    for p in CHILD_OFF {
        cmd.args(["--no-plugin", p]);
    }
    cmd.args(["--", prompt]).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("could not start: {e}"))?;
    let outcome = Arc::new(Mutex::new((Outcome::default(), String::new())));
    let stdout = child.stdout.take();
    let shared = outcome.clone();
    let looping = Arc::new(AtomicBool::new(false));
    let looping_seen = looping.clone();
    // Each model request reports its usage once: that is how many requests the job spent.
    let requests = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let requests_seen = requests.clone();
    let log_path = log.to_path_buf();
    let header = format!("model: {model}\n\n{prompt}\n\n---\n");
    let reader = std::thread::spawn(move || {
        let mut text = header;
        let mut trace = String::new();
        let mut guard = rules::LoopGuard::default();
        let mut written = Instant::now() - Duration::from_secs(5);
        if let Some(out) = stdout {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                text.push_str(&line);
                text.push('\n');
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                    if v["type"] == "usage" {
                        requests_seen.fetch_add(1, Ordering::Relaxed);
                    }
                    if v["type"] == "tool_start" && guard.see(v["name"].as_str().unwrap_or_default(), v["summary"].as_str().unwrap_or_default()) {
                        looping_seen.store(true, Ordering::Relaxed);
                    }
                }
                if let (Some((path, head)), Ok(v)) = (&live, serde_json::from_str::<serde_json::Value>(&line)) {
                    match v["type"].as_str().unwrap_or_default() {
                        "tool_start" => {
                            let what = v["summary"].as_str().filter(|s| !s.is_empty()).or(v["name"].as_str()).unwrap_or_default();
                            trace.push_str(&format!("\n→ {}\n", util::clip(what, 200)));
                        }
                        // What the model is thinking, as it streams: without it a model reasoning for minutes looked
                        // dead in the apps' thought process.
                        "text" | "thinking" => trace.push_str(v["text"].as_str().unwrap_or_default()),
                        _ => {}
                    }
                    if written.elapsed() > Duration::from_secs(1) {
                        written = Instant::now();
                        let mut entry = head.clone();
                        entry["text"] = serde_json::Value::String(trace.clone());
                        let _ = std::fs::write(path, entry.to_string());
                    }
                }
                let mut g = shared.lock().unwrap();
                let (o, reply) = &mut *g;
                o.take(&line, reply);
            }
        }
        let _ = std::fs::write(&log_path, text);
    });
    let stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut t = String::new();
        if let Some(mut e) = stderr {
            let _ = std::io::Read::read_to_string(&mut e, &mut t);
        }
        t
    });
    let start = Instant::now();
    let stopped = loop {
        if let Ok(Some(_)) = child.try_wait() {
            break None;
        }
        // No time limit: a model takes as long as it takes. `limit` is None for every job; only Ctrl-C stops one,
        // and a dead connection ends the child's request by itself.
        if looping.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            break Some(LOOPING);
        }
        if beaten.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            break Some(BEATEN);
        }
        if cancel.load(Ordering::Relaxed) || limit.is_some_and(|l| start.elapsed() > l) {
            let _ = child.kill();
            let _ = child.wait();
            break Some(if cancel.load(Ordering::Relaxed) { "stopped" } else { TOO_LONG });
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = reader.join();
    let stderr = errors.join().unwrap_or_default();
    let (mut o, reply) = std::mem::take(&mut *outcome.lock().unwrap());
    if !reply.trim().is_empty() {
        o.answer = reply;
    }
    match (stopped, o.answer.trim().is_empty()) {
        (Some(why), _) => Err(why.to_string()),
        (None, false) => Ok((o.answer, o.tokens, requests.load(Ordering::Relaxed))),
        (None, true) => Err(o.errors.last().cloned().unwrap_or_else(|| util::clip(stderr.trim(), 300).to_string()).replace('\n', " ")),
    }
}

fn write_report(s: &State, out: Option<&Path>) -> Result<(), String> {
    let target = s.target.display().to_string();
    let summary = rules::Summary { target: &target, date: &s.started, threat_model: &s.threat_model, roster: &s.roster, units: s.units.len(), jobs: s.jobs, tokens: s.tokens, fix_plan: &s.fix_plan };
    let md = rules::report_markdown(&summary, &s.findings);
    let sarif = serde_json::to_string_pretty(&rules::report_sarif(&s.findings, crate::update::current())).unwrap_or_default();
    let dir = s.dir();
    std::fs::write(dir.join("report.md"), &md).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("report.sarif"), &sarif).map_err(|e| e.to_string())?;
    // The paste-into-bla prompt on its own as well, for a script or a quick `pbcopy <`.
    let undecided: Vec<&Finding> = s.findings.iter().filter(|f| rules::final_status(f) == Status::Disputed).collect();
    let fix = rules::fix_prompt(&target, &rules::ranked(&s.findings), &undecided, &s.fix_plan);
    let _ = std::fs::write(dir.join("fix-prompt.md"), &fix);
    if let Some(out) = out {
        std::fs::write(out, &md).map_err(|e| format!("{}: {e}", out.display()))?;
        std::fs::write(out.with_extension("sarif"), &sarif).map_err(|e| e.to_string())?;
    }
    let confirmed = rules::ranked(&s.findings);
    let disputed = s.findings.iter().filter(|f| rules::final_status(f) == Status::Disputed).count();
    let style = util::Style::stdout();
    let terminal = !JSON.load(Ordering::Relaxed);
    if terminal { println!("\n{}", style.bold(&format!("{} confirmed, {disputed} undecided, out of {} reported", confirmed.len(), s.findings.len()))); }
    let confirmed_list: Vec<(String, &str, String, u32, String)> =
        confirmed.iter().map(|f| (f.id.clone(), rules::settled_severity(f).name(), f.file.clone(), f.line, f.title.clone())).collect();
    for f in confirmed.iter().filter(|_| terminal) {
        println!("  {} {:<8} {}:{}  {}", f.id, rules::settled_severity(f).name(), f.file, f.line, f.title);
    }
    progress(s, "done, report in ~/.bla/work/audit");
    let report = out.map(Path::to_path_buf).unwrap_or(dir.join("report.md"));
    if JSON.load(Ordering::Relaxed) {
        emit(serde_json::json!({"type": "done", "id": s.id, "report": report, "sarif": dir.join("report.sarif"), "confirmed": confirmed_list.len(), "undecided": disputed, "reported": s.findings.len(), "markdown": md, "fix_prompt": fix}));
    }
    if terminal {
        println!("\nReport: {}\nFix prompt (paste into bla): {}", report.display(), dir.join("fix-prompt.md").display());
    }
    {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("events")) {
            let list: Vec<String> = confirmed_list.iter().map(|f| format!("{} {} {}:{} {}", f.0, f.1, f.2, f.3, f.4)).collect();
            let _ = writeln!(f, "Audit 5/5 done: {} confirmed, {disputed} undecided. {} Report: {} · Fix prompt to paste into bla: {}", confirmed_list.len(), list.join("; "), report.display(), dir.join("fix-prompt.md").display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options() {
        let o = parse(&["src".into(), "--models".into(), "a, b".into(), "--focus".into(), "injection".into(), "-j".into(), "99".into()]).unwrap();
        assert_eq!((o.target.as_deref(), o.models.len(), o.jobs, o.budget), (Some("src"), 2, 64, 150));
        assert_eq!(parse(&[]).unwrap().jobs, 0, "no -j: every model at once");
        assert!(parse(&["--focus".into(), "vibes".into()]).is_err());
    }

    #[test]
    fn lenses_fit_the_code() {
        let unit = |files: &[&str], priority| Unit { name: "u".into(), files: files.iter().map(|s| s.to_string()).collect(), bytes: 1, priority };
        assert_eq!(lenses_for(&unit(&["a.py"], 3), &[]), ["injection", "access", "secrets", "files"]);
        assert!(lenses_for(&unit(&["a.rs", "Cargo.toml"], 3), &[]).contains(&"memory"));
        assert!(lenses_for(&unit(&["a.rs", "Cargo.toml"], 3), &[]).contains(&"supply"));
        assert_eq!(lenses_for(&unit(&["tests/a.py"], 1), &[]), ["injection", "secrets"]);
        assert_eq!(lenses_for(&unit(&["a.py"], 3), &["files".into()]), ["files"]);
    }

    /// An audit is that bla's own: nothing follows or stops another bla's, so those options are gone.
    #[test]
    fn attach_and_stop_are_gone() {
        for gone in ["--attach", "--stop"] {
            let why = parse(&[gone.to_string()]).err().expect("refused");
            assert!(why.contains(&format!("Unknown option {gone}")), "{why}");
        }
        assert!(!USAGE.contains("--attach") && !USAGE.contains("--stop"));
        assert!(parse(&["--resume".into(), "abc".into(), "--json".into()]).is_ok(), "what the apps use stays");
    }

    /// Audits live in work folders now; one from before is still found, and /audit in a folder offers to resume only
    /// a stopped audit of that folder.
    #[test]
    fn audits_in_both_places_and_the_resume_question() {
        let target = std::env::temp_dir().join(format!("bla-audit-target-{}", util::random_hex(6)));
        std::fs::create_dir_all(&target).unwrap();
        let save = |id: &str, phase: u8, root: &Path| {
            let dir = root.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let state = State { id: id.into(), target: target.clone(), phase, ..Default::default() };
            std::fs::write(dir.join("state.json"), serde_json::to_string(&state).unwrap()).unwrap();
            dir
        };
        let old_root = util::bla_home().join("audits");
        let old = save(&format!("20200101-000000-{}", util::random_hex(4)), 2, &old_root);
        let old_id = old.file_name().unwrap().to_string_lossy().to_string();
        assert_eq!(dir_of(&old_id), old, "an audit from before is found where it is");
        assert_eq!(stopped_of(&target).as_deref(), Some(old_id.as_str()), "a stopped audit of this folder is offered");
        let new = State { id: "20990101-000000-new".into(), target: target.clone(), ..Default::default() };
        assert!(new.dir().starts_with(util::bla_home().join("work").join("audit")), "a new one goes to the work folder");
        // Finished, running, or of another folder: not offered.
        std::fs::write(old.join("running"), std::process::id().to_string()).unwrap();
        assert_eq!(stopped_of(&target), None, "a running audit is not offered");
        // Left behind by a bla that was killed: the process is gone, so it is a stopped audit, and offered.
        std::fs::write(old.join("running"), "4194000").unwrap();
        assert_eq!(stopped_of(&target).as_deref(), Some(old_id.as_str()), "a dead pid is not a running audit");
        std::fs::remove_file(old.join("running")).unwrap();
        let elsewhere = std::env::temp_dir().join(format!("bla-audit-other-{}", util::random_hex(6)));
        std::fs::create_dir_all(&elsewhere).unwrap();
        assert_eq!(stopped_of(&elsewhere), None);
        let _ = std::fs::remove_dir_all(&old);
        let _ = std::fs::remove_dir_all(&target);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    /// job_status reads this chat's audit: its phase, how far, what it found so far and its last steps — not another bla's.
    #[test]
    fn this_chats_audit_reads_as_progress() {
        let id = format!("29990101-000000-{}", util::random_hex(4));
        let dir = audits_dir().join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let state = State { id: id.clone(), target: PathBuf::from("/work/app"), phase: 2, jobs: 7, ..Default::default() };
        std::fs::write(dir.join("state.json"), serde_json::to_string(&state).unwrap()).unwrap();
        std::fs::write(dir.join("events"), "Mapped 4 areas\nHunting in src/parser\n").unwrap();
        std::fs::write(dir.join("owner"), "someone-else").unwrap();
        assert!(progress_of_mine().is_none_or(|p| !p.contains(&id)), "another bla's is not this chat's");
        std::fs::write(dir.join("owner"), token()).unwrap();
        let p = progress_of_mine().unwrap();
        assert!(p.contains("hunting (phase 2 of 5), 7 model jobs run, 0 findings") && p.contains("Hunting in src/parser"), "{p}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_chat_sees_each_whole_line_once() {
        let before = std::time::SystemTime::now() - Duration::from_secs(1);
        let dir = audits_dir().join(format!("test-{}", util::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("owner"), token()).unwrap();
        // Another bla's audit, started meanwhile: not this chat's to show.
        let theirs = audits_dir().join(format!("test-{}", util::random_hex(4)));
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join("owner"), "someone-else").unwrap();
        std::fs::write(theirs.join("events"), "Audit 1/5: theirs\n").unwrap();
        std::fs::write(dir.join("events"), "Audit 1/5: mapping\nF1 high: half").unwrap();
        let mut seen = BTreeMap::new();
        let lines = |feed: Vec<Feed>| -> Vec<String> { feed.into_iter().filter_map(|f| if let Feed::Line(l) = f { Some(l) } else { None }).collect() };
        let first: Vec<String> = lines(new_events(&mut seen, before)).into_iter().filter(|l| l.starts_with("Audit 1")).collect();
        assert_eq!(first, ["Audit 1/5: mapping"]);
        std::fs::write(dir.join("events"), "Audit 1/5: mapping\nF1 high: half written\n").unwrap();
        std::fs::write(dir.join("outputs.jsonl"), "{\"model\":\"m1\",\"label\":\"src (injection)\",\"text\":\"no findings\"}\n").unwrap();
        let feed = new_events(&mut seen, before);
        assert!(feed.contains(&Feed::Line("F1 high: half written".into())));
        assert!(feed.contains(&Feed::Output { title: "m1 · src (injection)".into(), text: "no findings".into() }));
        assert!(lines(new_events(&mut seen, before)).iter().all(|l| !l.starts_with("F1 high")));
        assert!(!seen.keys().any(|p| p.starts_with(&theirs)), "another bla's audit is not followed");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&theirs);
    }

    #[test]
    fn lists_source_files_without_vendored_ones() {
        let root = util::test_home().join(format!("audit-{}", util::random_hex(6)));
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.rs"), "fn main() {}").unwrap();
        std::fs::write(root.join("node_modules/x/i.js"), "x").unwrap();
        std::fs::write(root.join("logo.png"), "png").unwrap();
        let files: Vec<String> = list_files(&root).into_iter().map(|f| f.0).collect();
        assert_eq!(files, ["src/a.rs"]);
    }

    /// Run in a child by `a_closed_pipe_does_not_end_the_audit`, with its stdout and stderr already closed.
    #[test]
    fn writes_to_a_closed_pipe() {
        if std::env::var_os("BLA_TEST_CLOSED_PIPE").is_none() {
            return;
        }
        // Tell the parent to close the pipes, give it time, then write as an audit does.
        {
            use std::io::Write;
            let _ = writeln!(std::io::stdout(), "CLOSE_NOW");
            let _ = std::io::stdout().flush();
        }
        std::thread::sleep(Duration::from_millis(300));
        for i in 0..100 {
            eprintln!("event {i}");
            println!("{{\"type\":\"event\",\"text\":\"{i}\"}}");
            print!(".");
        }
        // Before the test harness writes its own summary to the closed pipe.
        std::process::exit(0);
    }

    #[test]
    fn a_closed_pipe_does_not_end_the_audit() {
        // The app that started the audit quits: its ends of the pipes close, and the audit must carry on.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "audit::tests::writes_to_a_closed_pipe", "--nocapture", "--test-threads=1"])
            .env("BLA_TEST_CLOSED_PIPE", "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        while std::io::BufRead::read_line(&mut out, &mut line).unwrap() > 0 && !line.contains("CLOSE_NOW") {
            line.clear();
        }
        drop(out);
        drop(child.stderr.take());
        assert!(child.wait().unwrap().success());
    }
}

