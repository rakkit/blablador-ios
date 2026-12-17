//! The security audit in the chat: `/audit [folder]` (or the side panel's button) runs `bla audit <folder> --json`,
//! and what it does is the answer to that message, written as it goes and ending with the report.
//!
//! The audit itself lives in bla (several models hunt, two other families confirm each finding, a judge settles
//! splits), so the terminal and the app run exactly the same one. bla is found next to the app (the Windows
//! installer puts bla.exe there; the Mac app has it in Resources), then on the PATH. The app's key and endpoint go
//! to it in its environment. `/audit stop` stops it after the jobs in flight; `/audit resume` carries it on. Only an
//! audit this app started is shown or stopped here: one another bla runs is that bla's.

use crate::api::Api;
use eframe::egui;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

pub const RELEASES: &str = "https://github.com/surak/blablador-ios/releases/latest";

#[derive(Default)]
struct Shared {
    running: bool,
    pid: Option<u32>,
    id: Option<String>,
    events: Vec<String>,
    progress: String,
    /// The report's Markdown and where it was written, once it is done.
    report: Option<(String, String)>,
    stopped: bool,
    error: Option<String>,
    /// What each model answered, as (model · job, text): shown folded away, like a reply's thinking.
    outputs: Vec<(String, String)>,
    /// The jobs running now, by key: (model · job, what it has done so far).
    working: std::collections::BTreeMap<String, (String, String)>,
    /// Goes up with every change, so the chat rewrites the answer only when there is something new.
    version: u64,
}

#[derive(Default)]
pub struct Audit {
    folder: Option<PathBuf>,
    shared: Arc<Mutex<Shared>>,
}

/// One line of `bla audit --json`, applied to the state.
fn apply(s: &mut Shared, line: &str) {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    let text = || v["text"].as_str().unwrap_or_default().to_string();
    match v["type"].as_str().unwrap_or_default() {
        "start" => {
            s.id = v["id"].as_str().map(String::from);
            let core: Vec<&str> = v["core"].as_array().into_iter().flatten().filter_map(|m| m.as_str()).collect();
            s.events.push(format!("Models checking each other: {}", core.join(", ")));
        }
        "event" => s.events.push(text()),
        "progress" => s.progress = text(),
        "error" => s.error = Some(text()),
        "done" => s.report = Some((v["markdown"].as_str().unwrap_or_default().to_string(), v["report"].as_str().unwrap_or_default().to_string())),
        "stopped" => s.stopped = true,
        "working" => {
            let title = format!("{} · {}", v["model"].as_str().unwrap_or_default(), v["label"].as_str().unwrap_or_default());
            s.working.insert(v["key"].as_str().unwrap_or_default().to_string(), (title, v["text"].as_str().unwrap_or_default().trim().to_string()));
        }
        "working_done" => {
            s.working.remove(v["key"].as_str().unwrap_or_default());
        }
        "output" => s.outputs.push((
            format!("{} · {}", v["model"].as_str().unwrap_or_default(), v["label"].as_str().unwrap_or_default()),
            v["text"].as_str().unwrap_or_default().trim().to_string(),
        )),
        _ => return,
    }
    s.version += 1;
}

/// The answer in the chat: the steps so far while it runs, then the report.
fn render(s: &Shared) -> String {
    // Phases as paragraphs of their own, the rest as bullets: Markdown runs a bold line into the bullet before it
    // unless blank lines part them.
    let steps: Vec<String> = s.events.iter().map(|e| {
        let e = e.trim();
        if e.starts_with("Audit ") || e.starts_with("Models checking") { format!("\n**{e}**\n") } else { format!("- {e}") }
    }).collect();
    let mut out = String::new();
    if let Some((markdown, path)) = &s.report {
        out.push_str(markdown.trim());
        out.push_str(&format!("\n\n---\nReport file: `{path}`\n"));
        return out;
    }
    out.push_str(&steps.join("\n"));
    if s.running && !s.progress.is_empty() {
        out.push_str(&format!("\n\n_{}…_", s.progress));
    } else if s.running && steps.is_empty() {
        out.push_str("_Starting the audit…_");
    }
    if s.stopped {
        out.push_str(&format!(
            "\n\n**Stopped.** Type `/audit resume` to carry on where it stopped{}.",
            if s.id.is_some() { " (or `/audit` in bla, in that folder)" } else { "" }
        ));
    }
    if let Some(e) = &s.error {
        out.push_str(&format!("\n\n**The audit failed:** {e}"));
    }
    out
}

/// The models' answers, for the reply's thinking section.
/// The models' answers, for the reply's thinking section, then what the running jobs have done so far.
fn trace(s: &Shared) -> String {
    let done = s.outputs.iter().map(|(title, text)| format!("**{title}**\n\n{text}"));
    let running = s.working.values().map(|(title, text)| {
        format!("**{title}** (working…)\n\n{}", if text.is_empty() { "Reading the code…" } else { text })
    });
    done.chain(running).collect::<Vec<_>>().join("\n\n---\n\n")
}

/// Whether a process is alive, so a lock left by a crash is not taken for a running audit.
fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    let probe = Command::new("kill").args(["-0", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success());
    #[cfg(windows)]
    let probe = {
        use std::os::windows::process::CommandExt;
        Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).creation_flags(0x0800_0000).output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
    };
    probe.unwrap_or(false)
}

/// Every audit folder: bla keeps them in `work/audit`, and kept them in `audits` before.
fn audit_folders(home: &Path) -> Vec<PathBuf> {
    [home.join("work").join("audit"), home.join("audits")]
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|e| e.flatten().map(|x| x.path()))
        .collect()
}

/// Whether the audit in this folder is running now.
fn is_running(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("running")).ok().and_then(|t| t.trim().parse::<u32>().ok()).is_some_and(alive)
}

/// The audit running now, started somewhere else (a terminal, another app): its folder. One runs at a time, and one
/// another bla runs is not shown or stopped from here.
pub fn running_elsewhere() -> Option<PathBuf> {
    audit_folders(&bla_home()).into_iter().find(|d| is_running(d)).map(|d| {
        let state: Value = std::fs::read_to_string(d.join("state.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        PathBuf::from(state["target"].as_str().unwrap_or_default())
    })
}

/// Where bla keeps its audits: BLA_HOME, else ~/.bla.
pub(crate) fn bla_home() -> PathBuf {
    std::env::var_os("BLA_HOME").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default()).join(".bla")
    })
}

/// The newest stopped audit (never got to its report, and nothing runs it), and its folder. Ids start with the date,
/// so the newest sorts last.
fn last_unfinished(home: &Path) -> Option<(String, PathBuf)> {
    let mut dirs: Vec<PathBuf> = audit_folders(home).into_iter().filter(|d| !is_running(d)).collect();
    dirs.sort_by_key(|d| d.file_name().map(|n| n.to_os_string()));
    dirs.into_iter().rev().find_map(|dir| {
        let id = dir.file_name()?.to_string_lossy().to_string();
        let text = std::fs::read_to_string(dir.join("state.json")).ok()?;
        let state: Value = serde_json::from_str(&text).ok()?;
        (state["phase"].as_u64().unwrap_or(0) < 5).then(|| (id, PathBuf::from(state["target"].as_str().unwrap_or_default())))
    })
}

/// Where bla is: beside this program, inside the Mac app, then on the PATH and the usual install places.
pub(crate) fn find_bla() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "bla.exe" } else { "bla" };
    let mut places = Vec::new();
    if let Ok(me) = std::env::current_exe() {
        if let Some(dir) = me.parent() {
            places.push(dir.join(exe));
            places.push(dir.join("../Resources").join(exe));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        // Empty and relative entries on PATH would pick up a program from the current folder; the
        // `bla` found here receives the API key, so only absolute folders are trusted.
        places.extend(std::env::split_paths(&path).filter(|d| d.is_absolute()).map(|d| d.join(exe)));
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        places.push(PathBuf::from(&home).join(".local/bin").join(exe));
        places.push(PathBuf::from(&home).join(".cargo/bin").join(exe));
    }
    for p in ["/opt/homebrew/bin/bla", "/usr/local/bin/bla", "/Applications/Blablador.app/Contents/Resources/bla"] {
        places.push(PathBuf::from(p));
    }
    places.into_iter().find(|p| p.is_file())
}

impl Audit {
    pub fn running(&self) -> bool {
        self.shared.lock().unwrap().running
    }

    /// The answer as it stands, the models' answers for its thinking section, its version, and whether it ended.
    pub fn answer(&self) -> (String, String, u64, bool) {
        let s = self.shared.lock().unwrap();
        (render(&s), trace(&s), s.version, !s.running)
    }

    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// Whether there is a stopped audit to carry on: this one, or the newest unfinished one on disk (started before
    /// the app was last opened, or in a terminal).
    pub fn resumable(&mut self) -> bool {
        if self.running() {
            return false;
        }
        if let Some((id, folder)) = last_unfinished(&bla_home()) {
            self.shared.lock().unwrap().id = Some(id);
            self.folder = Some(folder);
            return true;
        }
        false
    }

    pub fn start(&mut self, ctx: &egui::Context, api: &Api, folder: PathBuf) {
        self.launch(ctx, api, folder, None);
    }

    pub fn resume(&mut self, ctx: &egui::Context, api: &Api) {
        let (id, folder) = (self.shared.lock().unwrap().id.clone(), self.folder.clone());
        if let (Some(id), Some(folder)) = (id, folder) {
            self.launch(ctx, api, folder, Some(id));
        }
    }

    fn launch(&mut self, ctx: &egui::Context, api: &Api, folder: PathBuf, resume: Option<String>) {
        // A resumed audit keeps the steps it had shown, so the answer reads on from where it stopped.
        let events = if resume.as_deref().is_some_and(|r| !r.is_empty()) { std::mem::take(&mut self.shared.lock().unwrap().events) } else { Vec::new() };
        *self.shared.lock().unwrap() = Shared { running: true, events, version: 1, ..Default::default() };
        self.folder = Some(folder.clone());
        let fail = |shared: &Arc<Mutex<Shared>>, text: String| {
            let mut s = shared.lock().unwrap();
            s.running = false;
            s.error = Some(text);
            s.version += 1;
        };
        let Some(bla) = find_bla() else {
            fail(&self.shared, format!("the audit is run by bla, the command line, and it isn't installed here. Download it from {RELEASES}."));
            return;
        };
        let mut cmd = Command::new(bla);
        cmd.arg("audit");
        // Some(id) carries that one on.
        match resume.as_deref() {
            Some(id) => cmd.args(["--resume", id]),
            None => cmd.arg(&folder),
        };
        cmd.arg("--json").current_dir(&folder).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if !api.key.is_empty() {
            cmd.env("BLABLADOR_API_KEY", &api.key);
        }
        if !api.endpoint.is_empty() {
            cmd.env("BLABLADOR_ENDPOINT", &api.endpoint);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return fail(&self.shared, format!("could not start bla: {e}")),
        };
        self.shared.lock().unwrap().pid = Some(child.id());
        let shared = self.shared.clone();
        let ctx = ctx.clone();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        std::thread::spawn(move || {
            // Drained so a chatty stderr never blocks bla; its last lines explain a failure.
            let tail = std::thread::spawn(move || {
                let mut last = Vec::new();
                if let Some(err) = stderr {
                    for line in BufReader::new(err).lines().map_while(Result::ok) {
                        last.push(line);
                        if last.len() > 5 {
                            last.remove(0);
                        }
                    }
                }
                last.join("\n")
            });
            let mut answered = false;
            if let Some(out) = stdout {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    answered |= line.trim_start().starts_with('{');
                    apply(&mut shared.lock().unwrap(), &line);
                    ctx.request_repaint();
                }
            }
            let status = child.wait();
            let tail = tail.join().unwrap_or_default();
            let mut s = shared.lock().unwrap();
            s.running = false;
            s.pid = None;
            if s.report.is_none() && !s.stopped && s.error.is_none() {
                s.error = Some(if !answered {
                    format!("this bla can't run audits; install a newer one from {RELEASES}.\n{tail}")
                } else {
                    format!("bla ended without a report ({}).\n{tail}", status.map(|s| s.to_string()).unwrap_or_default())
                });
            }
            s.version += 1;
            ctx.request_repaint();
        });
    }

    /// Stops this app's own audit the way Ctrl-C does: it finishes the jobs in flight and saves, so `/audit resume`
    /// carries it on. Windows has no Ctrl-C to send to another process, so there it is ended; bla saves after each
    /// job, so it resumes from the last one that finished.
    pub fn stop(&self) {
        let Some(pid) = self.shared.lock().unwrap().pid else { return };
        #[cfg(unix)]
        let _ = Command::new("kill").args(["-INT", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).creation_flags(0x0800_0000).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_finds_the_newest_unfinished_audit() {
        let home = std::env::temp_dir().join(format!("bla-home-{}", std::process::id()));
        assert_eq!(last_unfinished(&home), None);
        for (id, phase, target) in [("20261201-100000-a", 2, "/old"), ("20261201-120000-b", 3, "/newer"), ("20261201-130000-c", 5, "/done")] {
            let d = home.join("audits").join(id);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("state.json"), serde_json::json!({"phase": phase, "target": target}).to_string()).unwrap();
        }
        assert_eq!(last_unfinished(&home), Some(("20261201-120000-b".into(), PathBuf::from("/newer"))));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_answer_follows_the_audit() {
        let mut s = Shared { running: true, ..Default::default() };
        assert!(render(&s).contains("Starting"));
        apply(&mut s, r#"{"type":"start","id":"a1","core":["m1","m2"]}"#);
        apply(&mut s, r#"{"type":"event","text":"Audit 2/5: 6 hunting jobs"}"#);
        apply(&mut s, r#"{"type":"event","text":"  F1 high: SQL injection at db.py:3 (found by m1)"}"#);
        apply(&mut s, r#"{"type":"progress","text":"hunting 3/6","phase":2}"#);
        let text = render(&s);
        assert!(text.contains("\n**Audit 2/5: 6 hunting jobs**\n") && text.contains("- F1 high: SQL injection") && text.contains("_hunting 3/6…_"), "{text}");
        assert_eq!(s.version, 4);
        apply(&mut s, r#"{"type":"output","label":"src (injection)","model":"m1","text":"No findings."}"#);
        assert!(!render(&s).contains("No findings."), "model answers stay out of the reply");
        assert_eq!(trace(&s), "**m1 · src (injection)**\n\nNo findings.");
        apply(&mut s, r#"{"type":"working","key":"hunt-0","label":"src (files)","model":"m2","text":"→ read app.py"}"#);
        assert!(trace(&s).contains("**m2 · src (files)** (working…)\n\n→ read app.py"), "{}", trace(&s));
        apply(&mut s, r#"{"type":"working_done","key":"hunt-0"}"#);
        assert!(!trace(&s).contains("working…"));
        let version = s.version;
        apply(&mut s, "not json");
        assert_eq!(s.version, version, "noise changes nothing");

        apply(&mut s, r##"{"type":"done","report":"/r.md","markdown":"# Security audit of shop"}"##);
        s.running = false;
        assert!(render(&s).starts_with("# Security audit of shop") && render(&s).contains("`/r.md`"));

        let mut s = Shared { id: Some("a2".into()), ..Default::default() };
        apply(&mut s, r#"{"type":"stopped","id":"a2"}"#);
        assert!(render(&s).contains("/audit resume") && render(&s).contains("`/audit` in bla"), "{}", render(&s));
    }

    /// bla keeps new audits in `work/audit`; ones from before in `audits` are found too, and a running audit is never
    /// offered to resume.
    #[test]
    fn audits_in_both_places_and_no_resume_of_a_running_one() {
        let home = std::env::temp_dir().join(format!("bla-desktop-audits-{}", std::process::id()));
        let save = |path: &str, phase: u64, pid: Option<u32>| {
            let d = home.join(path);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("state.json"), format!(r#"{{"phase":{phase},"target":"/t"}}"#)).unwrap();
            if let Some(pid) = pid {
                std::fs::write(d.join("running"), pid.to_string()).unwrap();
            }
        };
        save("audits/20261201-100000-aaaa", 2, None);
        save("work/audit/20261202-100000-bbbb", 2, None);
        assert_eq!(last_unfinished(&home).map(|(id, _)| id).as_deref(), Some("20261202-100000-bbbb"));
        save("work/audit/20261203-100000-cccc", 2, Some(std::process::id()));
        assert_eq!(last_unfinished(&home).map(|(id, _)| id).as_deref(), Some("20261202-100000-bbbb"), "not the running one");
        let _ = std::fs::remove_dir_all(&home);
    }
}
