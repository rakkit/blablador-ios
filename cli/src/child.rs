//! Running one agent, whatever kind it is.
//!
//! A `task` child and a swarm member are the same thing underneath: a `bla --json` process, started with a
//! profile, watched line by line, its events tee'd to its own log and its spending recorded. Both hand-rolled
//! that separately — two spawns, two reader threads, two wait loops, two ways of noticing a cancel — and the two
//! copies had already drifted: only one of them stopped its child from auto-updating bla out from under the
//! parent.
//!
//! What differs between them stays with them: a member resumes its own session and falls back between models, a
//! task waits for its one answer. That is a difference in how an agent is *used*, not in what an agent is.

use crate::agent_type::AgentType;
use serde_json::Value;
use crate::registry::Handle;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often an agent checks that whoever started it is still there.
const ORPHAN_CHECK: Duration = Duration::from_secs(5);

/// Ends this agent when whoever started it is gone.
///
/// A coordinator or a chat can be killed outright — the terminal closes, SIGHUP, SIGKILL — and then nothing runs
/// its exit path, so nothing tells its agents to stop. They are each in a process group of their own, which is
/// what lets a stuck one be stopped along with everything it started, and is also why the terminal's hangup
/// never reaches them: a swarm member and the `sleep 600` it had been told to run were both still going two
/// minutes after the bla that raised them had died, spending the same key with nobody left to read the answer.
///
/// So the child watches rather than waiting to be told. Being reparented is the one fact that needs no
/// cooperation from a process that may already be dead, and it cannot be missed: an orphan's parent id becomes
/// init's and never goes back.
#[cfg(unix)]
pub fn exit_when_orphaned() {
    let started_under = std::os::unix::process::parent_id();
    // Nothing to watch: already an orphan, or init really is the parent (a service, a container's pid 1).
    if started_under <= 1 {
        return;
    }
    std::thread::spawn(move || loop {
        std::thread::sleep(ORPHAN_CHECK);
        if std::os::unix::process::parent_id() == started_under {
            continue;
        }
        // Its own children are in groups of their own, so they have to be ended here rather than left to
        // follow: the whole point is that nothing survives the conversation that asked for it.
        crate::jobs::table().kill_all();
        if let Some(me) = crate::registry::self_id() {
            crate::registry::retire(&me);
        }
        std::process::exit(0);
    });
}

/// Windows has no cheap equivalent of noticing reparenting, so an agent there is cleaned up by whoever started
/// it, or by the sweep when that conversation is next opened.
#[cfg(not(unix))]
pub fn exit_when_orphaned() {}

/// What a child's JSON lines add up to.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// The text of its last reply.
    pub answer: String,
    pub tools: usize,
    pub tokens: u64,
    pub errors: Vec<String>,
}

impl Outcome {
    /// Takes one JSON line of `bla --json`; `reply` collects the reply being written.
    pub fn take(&mut self, line: &str, reply: &mut String) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return };
        match v["type"].as_str().unwrap_or_default() {
            "text" => reply.push_str(v["text"].as_str().unwrap_or_default()),
            "reply_end" => {
                if !reply.trim().is_empty() {
                    self.answer = std::mem::take(reply);
                }
                reply.clear();
            }
            "tool_start" => self.tools += 1,
            "usage" => self.tokens += v["input"].as_u64().unwrap_or(0) + v["output"].as_u64().unwrap_or(0),
            "error" => self.errors.push(v["text"].as_str().unwrap_or_default().to_string()),
            _ => {}
        }
    }

    pub fn tally(&self) -> String {
        let tokens = if self.tokens >= 1000 { format!("{:.1}k", self.tokens as f64 / 1000.0) } else { self.tokens.to_string() };
        format!("({} tool call{}, {tokens} tokens)", self.tools, if self.tools == 1 { "" } else { "s" })
    }
}

#[cfg(test)]
fn parse(lines: &str) -> Outcome {
    let mut outcome = Outcome::default();
    let mut reply = String::new();
    for line in lines.lines() {
        outcome.take(line, &mut reply);
    }
    if !reply.trim().is_empty() {
        outcome.answer = reply;
    }
    outcome
}

/// What to start, and how it is allowed to behave.
pub struct Spec<'a> {
    pub prompt: &'a str,
    pub model: &'a str,
    pub profile: AgentType,
    pub cwd: &'a Path,
    /// A conversation to carry on, for an agent that keeps one between wake-ups.
    pub resume: Option<&'a str>,
    /// Extra instructions, as `-s`.
    pub system: Option<&'a str>,
    /// Anything else the agent needs to find, such as the board it talks on.
    pub env: Vec<(String, String)>,
    /// Beyond this it is stopped. An agent cannot be asked whether it wants longer.
    pub timeout: Duration,
    /// Where its events go, so what it did can be read back after it is gone.
    pub log: PathBuf,
    /// Quieter output, for an agent nobody is watching directly.
    pub quiet: bool,
}

/// How it went.
pub struct Report {
    pub outcome: Outcome,
    /// Its own session, so the conversation can be found again and carried on.
    pub session: Option<String>,
    /// Why it stopped early, if it did.
    pub stopped: Option<String>,
}

/// Starts the agent and watches it to the end. `watching` is its entry in the registry, which is told what it is
/// doing and what it spends as the lines arrive; `each_line` is for anything the caller keeps of its own.
pub fn run(
    spec: Spec,
    watching: &Arc<Mutex<Handle>>,
    cancel: &AtomicBool,
    each_line: &(dyn Fn(&serde_json::Value) + Sync),
) -> Result<Report, String> {
    run_with(spec, &[], watching, cancel, each_line)
}

/// As `run`, with arguments the caller adds itself — a swarm member's mode, which is chosen when it is added
/// rather than by its profile.
pub fn run_with(
    spec: Spec,
    extra: &[String],
    watching: &Arc<Mutex<Handle>>,
    cancel: &AtomicBool,
    each_line: &(dyn Fn(&serde_json::Value) + Sync),
) -> Result<Report, String> {
    let me = crate::util::own_exe().ok_or_else(|| {
        "can't find bla's own program to start the agent from: it was moved or deleted under this session, as an \
         upgrade does. Start bla again from its installed path."
            .to_string()
    })?;
    let mut command = Command::new(me);
    command.arg("--json");
    if spec.quiet {
        command.arg("--quiet");
    }
    command.args(spec.profile.args()).args(extra).args(["-m", spec.model]);
    // The type's own instructions and the caller's, both as `-s`: the type says how this kind of agent works,
    // the caller says what this one is for.
    let system = [spec.profile.prompt.trim(), spec.system.unwrap_or("").trim()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("\n\n");
    if !system.is_empty() {
        command.args(["-s", &system]);
    }
    if let Some(id) = spec.resume {
        command.args(["-r", id]);
    }
    for (key, value) in spec.profile.env() {
        command.env(key, value);
    }
    // A team's identity is never inherited: a planner's helper would otherwise get the plan tools and post on the board
    // as the planner, or a sub-team planner's helper its voice on the parent's board. Whoever means an agent to be on a
    // board says so in `spec.env`.
    for key in crate::team::never_inherited() {
        command.env_remove(key);
    }
    for (key, value) in &spec.env {
        command.env(key, value);
    }
    command
        .arg("--")
        .arg(spec.prompt)
        .current_dir(spec.cwd)
        // Its own id, so whatever it starts records it as the parent instead of inheriting ours.
        .env(crate::registry::ENV_ID, watching.lock().unwrap().id())
        // The tree it belongs to, so its record is filed with its parent's rather than starting a tree of its
        // own. Without this a subagent would be invisible to the conversation that started it.
        .env(crate::registry::ENV_ROOT, crate::registry::root().unwrap_or_default())
        // A child that upgraded bla would pull the binary out from under this very session: own_exe() then
        // points at a deleted path and every later agent fails to start.
        .env("BLA_NO_UPDATE_CHECK", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so stopping an agent stops everything it started. Without this, killing the
    // agent left its grandchildren alive holding the pipes open: the reader waited on an end that never came,
    // the run never returned, and the job sat in the table as "running" with no way to force it out. That is
    // the hang — an agent that could not be stopped, for no visible reason.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|e| format!("could not start: {e}"))?;

    let shared = Arc::new(Mutex::new((Outcome::default(), String::new(), None::<String>)));
    let collected = shared.clone();
    let stdout = child.stdout.take();
    let watcher = watching.clone();
    let mut log = std::fs::create_dir_all(spec.log.parent().unwrap_or(Path::new(".")))
        .and_then(|_| std::fs::OpenOptions::new().create(true).append(true).open(&spec.log))
        .ok();
    if let Some(f) = log.as_mut() {
        let _ = writeln!(f, "{}", serde_json::json!({"type": "wake", "model": spec.model, "prompt": spec.prompt}));
    }
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            if let Some(out) = stdout {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if let Some(f) = log.as_mut() {
                        let _ = writeln!(f, "{line}");
                    }
                    watcher.lock().unwrap().observe(&line);
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                        if let Some(id) = v["id"].as_str().filter(|_| v["type"] == "session") {
                            collected.lock().unwrap().2 = Some(id.to_string());
                        }
                        each_line(&v);
                    }
                    let mut guard = collected.lock().unwrap();
                    let (outcome, reply, _) = &mut *guard;
                    outcome.take(&line, reply);
                }
            }
        });
        let stderr = child.stderr.take();
        let errors = scope.spawn(move || {
            let mut text = String::new();
            if let Some(mut err) = stderr {
                let _ = std::io::Read::read_to_string(&mut err, &mut text);
            }
            text
        });
        let start = Instant::now();
        let stopped = loop {
            match child.try_wait() {
                Ok(Some(_)) => break None,
                Ok(None) => {}
                Err(e) => break Some(e.to_string()),
            }
            if cancel.load(Ordering::Relaxed) || start.elapsed() > spec.timeout {
                // The group first: the agent's own children are what hold the pipes open, and leaving them
                // alive is what made a stop fail to stop anything.
                crate::util::kill_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                break Some(if start.elapsed() > spec.timeout {
                    format!("stopped after {} minutes", spec.timeout.as_secs() / 60)
                } else {
                    "stopped by the user".to_string()
                });
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let _ = reader.join();
        let stderr = errors.join().unwrap_or_default();
        let (mut outcome, reply, session) = std::mem::take(&mut *shared.lock().unwrap());
        if !reply.trim().is_empty() {
            outcome.answer = reply;
        }
        // Whatever it wrote to stderr is the only explanation there is when it said nothing at all.
        if outcome.answer.trim().is_empty() && outcome.errors.is_empty() && !stderr.trim().is_empty() {
            outcome.errors.push(crate::util::clip(stderr.trim(), 500).to_string());
        }
        Ok(Report { outcome, session, stopped })
    })
}
