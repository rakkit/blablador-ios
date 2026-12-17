//! Background work, whatever kind it is: one table for the whole program.
//!
//! A dev server, a long test run, a security audit and an agent are the same thing from where the user sits —
//! something that was started, is still going, and can be looked at, read, stopped or left running. They were
//! not the same thing in the code: shell commands had a job table with ids, output and `/jobs`, while an agent
//! blocked the turn that started it, so nothing else could be typed until it answered, and it never appeared
//! among the jobs at all.
//!
//! So the table is not shell-specific any more. A job is a name, a ring of what it has written, and a *body*:
//! either a child process, or work on a thread of this process. An agent run is the second kind — it is, as the
//! user put it, a very natural async background task. Both are reached by the same id, read with the same
//! `bash_output`, stopped the same way, listed on the same page, and offered the same choice when the session
//! ends.
//!
//! This is core rather than a plugin for the same reason [`crate::registry`] and [`crate::events`] are: more
//! than one plugin needs the same table, and a table per plugin would mean a job the other one cannot see.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::util;

const KEEP: usize = 200_000;
/// Most returned by one read.
const SHOW: usize = 30_000;

#[derive(Default)]
pub struct Buffer {
    data: Vec<u8>,
    /// Bytes dropped from the front so far, so readers know what they missed.
    dropped: usize,
}

impl Buffer {
    pub fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        if self.data.len() > KEEP {
            let cut = self.data.len() - KEEP;
            self.data.drain(..cut);
            self.dropped += cut;
        }
    }

}

/// What kind of work it is. The user sees this as the difference between a command and an agent; everything
/// else about a job is the same for both.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sort {
    Shell,
    Agent,
    /// Something that fires after a while, or every so often.
    Timer,
    /// A team, in its own process: its output is its plan and the latest of its board.
    Team,
    /// `bla audit`, in its own process.
    Audit,
}

impl Sort {
    pub fn label(self) -> &'static str {
        match self {
            Sort::Shell => "command",
            Sort::Agent => "agent",
            Sort::Timer => "timer",
            Sort::Team => "team",
            Sort::Audit => "audit",
        }
    }
}

/// Makes sure a job is recorded as over however its work ends, panic included.
struct EndOnDrop {
    over: Arc<Mutex<Option<String>>>,
}

impl EndOnDrop {
    fn finish(self, how: String) {
        *self.over.lock().unwrap_or_else(|e| e.into_inner()) = Some(how);
        std::mem::forget(self);
    }
}

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        let mut over = self.over.lock().unwrap_or_else(|e| e.into_inner());
        if over.is_none() {
            *over = Some("ended unexpectedly".into());
        }
    }
}

/// Work on a thread of this process, as against a child of it.
struct Work {
    /// Asks it to stop. An agent passes this to its child as the cancel flag.
    stop: Arc<AtomicBool>,
    /// How it ended, once it has. `None` while it is still going.
    over: Arc<Mutex<Option<String>>>,
    /// When it was asked to stop, so that work which never answers can be written off.
    asked: Arc<Mutex<Option<Instant>>>,
}

enum Body {
    Child(Child),
    Work(Work),
}

struct Job {
    id: usize,
    name: String,
    /// The command, or what the agent was asked to do.
    what: String,
    sort: Sort,
    body: Body,
    output: Arc<Mutex<Buffer>>,
    /// Absolute position read up to.
    read: usize,
    started: Instant,
    /// For an agent job: its id in the registry, so its page and its own log can be found.
    agent: Option<String>,
    /// Who to tell when it ends, if nobody is waiting for it. The whole point of letting something run on its
    /// own is that you stop thinking about it — so it has to come back and say when it is done, rather than
    /// waiting to be asked. Cleared once told, so it is said once.
    tell: Option<String>,
    /// Where its output is kept, so a result outlives the session that started it.
    log: Option<PathBuf>,
    /// Left running on purpose when this session ended, so it is not stopped with the rest.
    detached: bool,
    code: Option<Option<i32>>,
    /// A team's folder, where its plan and board are read from.
    dir: Option<PathBuf>,
}

impl Job {
    fn status(&mut self) -> String {
        match &mut self.body {
            Body::Child(child) => {
                if self.code.is_none() {
                    if let Ok(Some(s)) = child.try_wait() {
                        self.code = Some(s.code());
                    }
                }
                match self.code {
                    None => format!("running for {} s", self.started.elapsed().as_secs()),
                    Some(Some(c)) => format!("exited with code {c}"),
                    Some(None) => "stopped".into(),
                }
            }
            Body::Work(work) => match work.over.lock().unwrap().clone() {
                Some(how) => how,
                None if work.stop.load(Ordering::Relaxed) => "stopping".into(),
                None => format!("running for {} s", self.started.elapsed().as_secs()),
            },
        }
    }

    fn running(&mut self) -> bool {
        let status = self.status();
        status.starts_with("running") || status == "stopping"
    }

    fn stop(&mut self) {
        match &mut self.body {
            // A team is asked to stop: no new units, the running ones stopped, and the planner writes the summary.
            // It ends itself. (Quitting bla stops it at once, from main.)
            Body::Child(_) if self.sort == Sort::Team => {
                if let Some(dir) = &self.dir {
                    let _ = crate::team::stop(dir);
                }
            }
            // An audit is told the way Ctrl-C tells it, so it saves after the jobs in flight; the whole group, so the
            // signal reaches `bla audit` and not only the shell around it. If it has not ended a while later, it is
            // killed.
            Body::Child(child) if self.sort == Sort::Audit => {
                if self.code.is_none() {
                    let pid = child.id();
                    util::term_group(pid);
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(15));
                        if crate::audit::alive(pid) {
                            util::kill_group(pid);
                        }
                    });
                }
            }
            Body::Child(child) => {
                if self.code.is_none() {
                    util::kill_group(child.id());
                    let _ = child.kill();
                    let _ = child.wait();
                    self.code = Some(None);
                }
            }
            // The thread is asked, not killed: an agent has a child of its own to stop and a registry entry to
            // close, and only it knows how. But asking is not always enough — work can be wedged somewhere
            // that never looks at the flag again — so the moment of asking is noted, and `reap` writes the
            // job off if it has not ended a little later. A job you cannot end is worse than one that ends
            // untidily: it holds a slot against the agent cap and is asked about at every exit, for ever.
            Body::Work(work) => {
                work.stop.store(true, Ordering::Relaxed);
                let mut asked = work.asked.lock().unwrap_or_else(|e| e.into_inner());
                if asked.is_none() {
                    *asked = Some(Instant::now());
                }
            }
        }
    }
}

/// One job, as a page or a strip needs it: no locks held, nothing that can be stopped by accident.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub id: usize,
    pub name: String,
    pub what: String,
    pub sort: Sort,
    pub status: String,
    pub running: bool,
    pub seconds: u64,
    pub agent: Option<String>,
}

#[derive(Default)]
pub struct Jobs {
    list: Mutex<Vec<Job>>,
}

/// Anything, as a single line: a script, a brief, a command with a heredoc in it.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Where a job's output is kept, so what it produced is still there after the session that started it.
fn log_dir() -> PathBuf {
    util::bla_home().join("jobs")
}

/// The job this turn is waiting on, if any, and whether the user has asked for it to be let go.
///
/// A command the model runs is a job like any other — it just happens to have someone waiting for it. Saying
/// which one that is lets the screen show its output while it runs instead of only when it ends, and lets the
/// user push it into the background and carry on.
static FOREGROUND: Mutex<Option<usize>> = Mutex::new(None);
static DETACH_ASKED: AtomicBool = AtomicBool::new(false);

/// Marks a job as the one being waited for, and clears any stale request to let go of the last one.
pub fn hold(id: usize) {
    *FOREGROUND.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
    DETACH_ASKED.store(false, Ordering::Relaxed);
}

pub fn release() {
    *FOREGROUND.lock().unwrap_or_else(|e| e.into_inner()) = None;
    DETACH_ASKED.store(false, Ordering::Relaxed);
}

pub fn foreground() -> Option<usize> {
    *FOREGROUND.lock().unwrap_or_else(|e| e.into_inner())
}

/// The user asked for the job in hand to carry on without being waited for.
pub fn ask_to_detach() -> bool {
    if foreground().is_none() {
        return false;
    }
    DETACH_ASKED.store(true, Ordering::Relaxed);
    true
}

pub fn detach_asked() -> bool {
    DETACH_ASKED.load(Ordering::Relaxed)
}

/// Set when a detach was actually carried out, and cleared by whoever acts on it.
///
/// Putting a command in the background is only worth anything if the user gets the conversation back. The
/// model, told its command had been detached, would start another one to watch it — so the turn ran on and
/// the input line stayed locked, and from where the user sat nothing had happened at all. So the turn ends:
/// the work carries on, its result arrives as a message, and the next thing typed is answered.
static DETACHED: AtomicBool = AtomicBool::new(false);

pub fn note_detached() {
    DETACHED.store(true, Ordering::Relaxed);
}

/// Whether a detach has happened and not yet been acted on.
pub fn detached() -> bool {
    DETACHED.load(Ordering::Relaxed)
}

/// Whether a detach happened since this was last asked. Clears as it answers.
pub fn took_detached() -> bool {
    DETACHED.swap(false, Ordering::Relaxed)
}

/// The one table for this process. A job started by any plugin is a job every plugin can see.
pub fn table() -> &'static Jobs {
    static JOBS: OnceLock<Jobs> = OnceLock::new();
    JOBS.get_or_init(Jobs::default)
}

/// Stops one thing by what a page calls it: `job:<n>` for a background job, `agent:<id>` for an agent.
///
/// The force end, and the only one a person has. `bash_kill` is the model's, which is no use when what is
/// stuck is the model's own work — and a job that cannot be ended holds a slot against the agent cap and is
/// asked about at every exit, for ever. Whatever is stopped reports back the same way it would have if it
/// had finished on its own, so nothing goes quiet without explanation.
pub fn stop(what: &str) -> String {
    // A memory from /memory: forgotten, after the page asked.
    if let Some(id) = what.strip_prefix("memory:") {
        return match crate::plugins::memory::Store::shared().remove(id) {
            Ok(()) => "Forgotten, in the apps too.".into(),
            Err(e) => e,
        };
    }
    if what.starts_with("memory-all:") {
        let store = crate::plugins::memory::Store::shared();
        return match store.forget_all() {
            Ok(()) => format!("Forgotten: every memory is gone from {}.", store.place()),
            Err(e) => e,
        };
    }
    // A package from /plugins: uninstalled, after the page asked.
    if let Some(name) = what.strip_prefix("package:") {
        return match crate::packages::uninstall(name) {
            Ok(said) => format!("{said} New chats no longer use it."),
            Err(said) => said,
        };
    }
    if what.starts_with("skill:") || what.starts_with("plugin:") || what.starts_with("agent-type:") || what.starts_with("mcp:") || what.starts_with("fixed:") {
        return "Nothing to stop: Enter turns it on or off.".into();
    }
    // A work folder from the Work tab: deleted, after the page asked.
    if let Some(dir) = what.strip_prefix("work:") {
        return match crate::work::delete(std::path::Path::new(dir)) {
            Ok(said) | Err(said) => said,
        };
    }
    if let Some(id) = what.strip_prefix("job:").and_then(|n| n.trim().parse::<usize>().ok()) {
        if let Some(me) = crate::registry::self_id() {
            table().notify(id, &me);
        }
        return match table().kill(id) {
            Ok(said) => said,
            Err(why) => why,
        };
    }
    if let Some(agent) = what.strip_prefix("agent:") {
        let job = table().all().into_iter().find(|j| j.agent.as_deref() == Some(agent));
        if let Some(job) = job {
            if let Some(me) = crate::registry::self_id() {
                table().notify(job.id, &me);
            }
            return match table().kill(job.id) {
                Ok(said) => format!("{said} It may take a moment to let go."),
                Err(why) => why,
            };
        }
        // A team's agent is run by the team's own process, not from this table: the team is stopped as a whole. A
        // finished agent has nothing left to stop. Say which it is rather than failing silently.
        return match crate::registry::find(agent) {
            Some(found) if found.live() && found.kind == crate::registry::Kind::Member => {
                format!("@{} belongs to a team: stop the team itself, under Teams and audits.", found.name)
            }
            // Nothing is running it, so stopping it means writing it off: it will not be offered again.
            Some(found) if found.state != crate::registry::State::Retired => {
                let called = if found.name.is_empty() { found.id.clone() } else { found.name.clone() };
                crate::registry::retire(&found.id);
                format!("Retired @{called}. It will not be listed or woken again.")
            }
            Some(found) => format!("@{} is already retired.", found.name),
            None => "There is nothing by that name to stop.".into(),
        };
    }
    "There is nothing to stop here.".into()
}

/// What an earlier session left running, newest first, for a new one to mention.
///
/// Only a record of what was let go, not a handle on it: the processes belong to no session now. A shell
/// job is still its own process group and can be found by pid; an agent carries on writing its own log,
/// which is readable from its page whether or not anything is watching.
pub fn left_running() -> Vec<String> {
    let path = util::bla_home().join("left-running.jsonl");
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        // A day is long enough to be worth mentioning and short enough not to nag for ever.
        .filter(|one| now.saturating_sub(one["at"].as_u64().unwrap_or(0)) < 86_400)
        .map(|one| {
            let name = one["name"].as_str().unwrap_or("something").to_string();
            let sort = one["sort"].as_str().unwrap_or("job");
            match one["pid"].as_u64() {
                Some(pid) => format!("{name} ({sort}, pid {pid})"),
                None => format!("{name} ({sort})"),
            }
        })
        .take(8)
        .collect()
}

impl Jobs {
    fn add(&self, name: Option<&str>, what: &str, sort: Sort, body: Body, output: Arc<Mutex<Buffer>>, agent: Option<String>) -> usize {
        let mut list = self.list.lock().unwrap();
        let id = list.iter().map(|j| j.id).max().unwrap_or(0) + 1;
        let name = name.filter(|n| !n.trim().is_empty()).map(String::from).unwrap_or_else(|| util::clip(what, 40).to_string());
        list.push(Job { id, name, what: what.to_string(), sort, body, output, read: 0, started: Instant::now(), agent, tell: None, log: None, code: None, detached: false, dir: None });
        id
    }

    /// A shell command in the background: the same shell, without the API key, in its own process group so that
    /// stopping the job stops everything it started — and so that it can outlive this session when asked to.
    pub fn start_shell(&self, command: &str, name: Option<&str>, cwd: &Path) -> Result<usize, String> {
        self.start_shell_as(command, name, cwd, Sort::Shell)
    }

    /// As `start_shell`, for bla's own work run as a command (`bla audit`): it is never asked about at exit, and it is
    /// stopped gently, so it can save where it got to.
    pub fn start_shell_as(&self, command: &str, name: Option<&str>, cwd: &Path, sort: Sort) -> Result<usize, String> {
        // Its output goes straight to a file, not down a pipe to bla.
        //
        // This is what makes "leave it running" true. With pipes, the moment bla exits the read ends close,
        // and the next thing the job prints kills it with SIGPIPE — so the jobs the feature exists for, dev
        // servers and watchers and test runs, were exactly the ones that died. Writing to a file, the job
        // depends on nothing of ours, and the file is also the record: a result outlives the session that
        // asked for it, which is the other half of letting something run on its own.
        let root = crate::registry::root().unwrap_or_else(|| "local".into());
        let (y, mo, d, h, mi, sec) = crate::util::utc_now();
        // Named so two jobs started in the same second cannot share a file and report each other's output.
        let log = log_dir().join(format!("{root}-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{sec:02}-{}.log", crate::util::random_hex(4)));
        std::fs::create_dir_all(log_dir()).map_err(|e| format!("could not make a place for the job's output: {e}"))?;
        let mut writing = std::fs::OpenOptions::new().create(true).append(true).open(&log).map_err(|e| format!("could not open the job's output: {e}"))?;
        let _ = writeln!(writing, "$ {command}");
        let errors = writing.try_clone().map_err(|e| format!("could not open the job's output: {e}"))?;

        let (shell, flag) = util::shell();
        let mut cmd = Command::new(shell);
        cmd.arg(flag).arg(command).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::from(writing)).stderr(Stdio::from(errors));
        // The key, and this process's identity: a `bla` started from a job must not adopt this conversation
        // and append to its transcript.
        util::strip_identity(&mut cmd);
        // No pager and no password prompt: either waits for a key on a terminal this job does not have, so the
        // job would simply hang. `git log` is the everyday example.
        cmd.env("PAGER", "cat").env("GIT_PAGER", "cat").env("GIT_TERMINAL_PROMPT", "0").env("SYSTEMD_PAGER", "");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd.spawn().map_err(|e| format!("could not start the shell: {e}"))?;
        let id = self.add(name, command, sort, Body::Child(child), Arc::new(Mutex::new(Buffer::default())), None);
        if let Some(job) = self.list.lock().unwrap().iter_mut().find(|j| j.id == id) {
            job.log = Some(log);
        }
        Ok(id)
    }

    /// A process bla started itself, kept as a job: a team. `dir` is where its plan and board are.
    pub fn adopt(&self, name: &str, what: &str, sort: Sort, child: std::process::Child, log: Option<PathBuf>, dir: Option<PathBuf>) -> usize {
        let id = self.add(Some(name), what, sort, Body::Child(child), Arc::new(Mutex::new(Buffer::default())), None);
        if let Some(job) = self.list.lock().unwrap().iter_mut().find(|j| j.id == id) {
            job.log = log;
            job.dir = dir;
        }
        id
    }

    /// What a job has written, read from wherever it keeps it.
    ///
    /// A shell job writes to its own file, so reading is reading that file and nothing is held in memory for
    /// it. Work on a thread has no file of its own and writes into the ring.
    fn said(&self, job: &Job) -> String {
        // A team's output is what it has done: its plan and the latest of its board, not its process's log.
        if let (Sort::Team, Some(dir)) = (job.sort, &job.dir) {
            return crate::team::status_text(dir);
        }
        match &job.log {
            Some(path) => std::fs::read_to_string(path).unwrap_or_default(),
            None => String::from_utf8_lossy(&job.output.lock().unwrap().data).to_string(),
        }
    }

    /// Whether the first line of what `said` gives is the command. A team's is its plan's first line.
    fn starts_with_command(job: &Job) -> bool {
        job.log.is_some() && job.sort != Sort::Team
    }

    /// Work on a thread: an agent run, or anything else that is not a shell command.
    ///
    /// `run` is given the flag that `stop` and `bash_kill` set, and a way to write into the job's output as it
    /// goes, so a reader sees it working rather than only its result. What it returns is how the job ended, in
    /// the few words a listing shows.
    pub fn start_work<F>(&self, name: &str, what: &str, agent: Option<String>, sort: Sort, run: F) -> usize
    where
        F: FnOnce(&AtomicBool, &(dyn Fn(&str) + Sync)) -> String + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let over = Arc::new(Mutex::new(None));
        let output = Arc::new(Mutex::new(Buffer::default()));
        let id = self.add(Some(name), what, sort, Body::Work(Work { stop: stop.clone(), over: over.clone(), asked: Arc::default() }), output.clone(), agent);
        std::thread::spawn(move || {
            // A panic in the work must still end the job. Without this the job stayed "running for N s" for
            // ever: it was counted against the agent cap, it was asked about at every exit, and the clock on
            // the strip kept climbing for something that had already died.
            let ended = over.clone();
            let guard = EndOnDrop { over: ended };
            let say = |text: &str| output.lock().unwrap().push(text.as_bytes());
            let how = run(&stop, &say);
            guard.finish(how);
        });
        id
    }

    /// The end of what a job has written, without moving anybody's read position.
    ///
    /// For watching one as it goes: the screen reads this every frame, and must not consume what the model
    /// will later read with `bash_output`.
    pub fn peek(&self, id: usize, lines: usize) -> Option<String> {
        let list = self.list.lock().unwrap();
        let job = list.iter().find(|j| j.id == id)?;
        let text = self.said(job);
        // The first line of a shell job's file is the command, which the page already shows above it.
        let all: Vec<&str> = text.trim_end().lines().skip(usize::from(Self::starts_with_command(job))).collect();
        let skip = all.len().saturating_sub(lines);
        Some(all[skip..].join("\n"))
    }

    /// How a job ended, or `None` while it is still going. `Some(None)` means it was stopped rather than
    /// exiting on its own.
    pub fn finished(&self, id: usize) -> Option<Option<i32>> {
        let mut list = self.list.lock().unwrap();
        let job = list.iter_mut().find(|j| j.id == id)?;
        if job.running() {
            return None;
        }
        match &job.body {
            Body::Child(_) => Some(job.code.unwrap_or(None)),
            Body::Work(_) => Some(Some(0)),
        }
    }

    /// Starts work for an agent that already has a job, under that same job.
    ///
    /// An agent is one job for as long as it exists. Waking it to answer something is that agent carrying on,
    /// not a new piece of work — and a fresh job number each time would turn one agent into a column of
    /// entries that are all the same agent, with no way to tell which was current.
    pub fn resume_work<F>(&self, agent: &str, name: &str, what: &str, sort: Sort, run: F) -> usize
    where
        F: FnOnce(&AtomicBool, &(dyn Fn(&str) + Sync)) -> String + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let over: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let found = {
            let mut list = self.list.lock().unwrap();
            match list.iter_mut().find(|j| j.agent.as_deref() == Some(agent)) {
                Some(job) => {
                    job.body = Body::Work(Work { stop: stop.clone(), over: over.clone(), asked: Arc::default() });
                    job.started = Instant::now();
                    job.what = what.to_string();
                    job.tell = None;
                    Some((job.id, job.output.clone()))
                }
                None => None,
            }
        };
        let (id, output) = match found {
            Some(it) => it,
            // Nothing in this process knows it yet — a conversation that was resumed, say. It becomes a job
            // here, under its own id, rather than a second one later.
            None => {
                let id = self.start_work(name, what, Some(agent.to_string()), sort, run);
                return id;
            }
        };
        std::thread::spawn(move || {
            let guard = EndOnDrop { over };
            let say = |text: &str| output.lock().unwrap().push(text.as_bytes());
            let how = run(&stop, &say);
            guard.finish(how);
        });
        id
    }

    pub fn output(&self, id: usize, since_last: bool) -> Result<String, String> {
        let mut list = self.list.lock().unwrap();
        let at = list.iter().position(|j| j.id == id).ok_or(format!("There is no background job {id}; /jobs lists them."))?;
        let whole = {
            let job = &list[at];
            self.said(job)
        };
        let job = &mut list[at];
        let status = job.status();
        let dropped = if job.log.is_some() { 0 } else { job.output.lock().unwrap().dropped };
        let from = if since_last { job.read.max(dropped) } else { dropped };
        let missed = if since_last && job.read < dropped { dropped - job.read } else { 0 };
        let bytes = whole.as_bytes();
        let start = (from - dropped).min(bytes.len());
        let mut text = String::from_utf8_lossy(&bytes[start..]).to_string();
        let total = dropped + bytes.len();
        // Only a read that asked for "what is new" moves the mark. Opening /jobs calls this for every job to
        // show the page, and when that advanced the mark the model's next bash_output said "(no new output)"
        // for output it had never been shown.
        if since_last {
            job.read = total;
        }
        let mut cut = String::new();
        if text.len() > SHOW {
            let mut start = text.len() - SHOW;
            while !text.is_char_boundary(start) {
                start += 1;
            }
            text = text[start..].to_string();
            cut = "[earlier output cut]\n".into();
        }
        if missed > 0 {
            cut = format!("[{missed} bytes were dropped before you read them]\n{cut}");
        }
        let body = if text.trim().is_empty() { "(no new output)".to_string() } else { text.trim_end().to_string() };
        Ok(format!("Job {id} ({}) {status}.\n{cut}{body}", job.name))
    }

    pub fn kill(&self, id: usize) -> Result<String, String> {
        let mut list = self.list.lock().unwrap();
        let job = list.iter_mut().find(|j| j.id == id).ok_or(format!("There is no background job {id}."))?;
        job.stop();
        Ok(format!("Stopped job {id} ({}).", job.name))
    }

    pub fn kill_all(&self) {
        for job in self.list.lock().unwrap().iter_mut() {
            if !job.detached {
                job.stop();
            }
        }
    }

    /// Leaves the shell commands still running alone when this session ends, instead of stopping them.
    ///
    /// Only commands: a dev server or a long build is the user's own program and may rightly outlive the chat. An agent
    /// or a timer is bla working, and exit means exit — nothing of bla's goes on once it is closed.
    pub fn detach_all(&self) -> usize {
        let mut left = Vec::new();
        for job in self.list.lock().unwrap().iter_mut() {
            if job.running() && job.sort == Sort::Shell {
                job.detached = true;
                let pid = match &job.body {
                    Body::Child(child) => Some(child.id()),
                    Body::Work(_) => None,
                };
                // The command itself is deliberately not written down. This file exists only to say, next
                // time, that something was left behind — and a command line can carry a token or a password
                // that would then sit on disk, unread by anything, for no purpose at all. The job's own
                // output file holds what it is doing, for whoever wants it.
                left.push(serde_json::json!({
                    "name": job.name,
                    "sort": job.sort.label(),
                    "pid": pid,
                    "log": job.log,
                    "at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
                }));
            }
        }
        // Written down before bla goes. Offering to leave something running and then losing every trace of it
        // is worse than not offering: the user agreed to keep it, so they have to be able to find it again.
        // The next session reads this and says what was left behind.
        if !left.is_empty() {
            let path = util::bla_home().join("left-running.jsonl");
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                for one in &left {
                    let _ = writeln!(file, "{one}");
                }
            }
        }
        left.len()
    }

    /// Marks a job as one nobody is waiting for, so it says when it is done.
    ///
    /// Called when a job is started in the background, and when the user pushes a running one there. A job
    /// somebody is standing over does not need this: they are already watching it.
    pub fn notify(&self, id: usize, who: &str) {
        if let Some(job) = self.list.lock().unwrap().iter_mut().find(|j| j.id == id) {
            job.tell = Some(who.to_string());
        }
    }

    /// The process id of a job's child, for a user who wants to find it in `ps` after letting it go.
    pub fn pid_of(&self, id: usize) -> Option<u32> {
        let list = self.list.lock().unwrap();
        match &list.iter().find(|j| j.id == id)?.body {
            Body::Child(child) => Some(child.id()),
            Body::Work(_) => None,
        }
    }

    /// Tells whoever is owed an answer that their job has ended.
    ///
    /// This is the whole point of the arrangement: work that runs on its own has to come back and say so, or
    /// it is not asynchronous, it is forgotten. Agents, scripts and anything else that is let go all come back
    /// the same way — into the mailbox of whoever started them, which the chat hands to the model when it is
    /// free. Called from the screen's heartbeat, so nothing needs a thread of its own to sit and wait.
    /// How long work gets to notice it was asked to stop before it is written off.
    const PATIENCE: Duration = Duration::from_secs(10);

    pub fn reap(&self) {
        let mut said = Vec::new();
        for job in self.list.lock().unwrap().iter_mut() {
            // Work that was asked to stop and has not: write it off, so the table tells the truth and the
            // slot is freed. Its thread may still be wedged somewhere, but nothing waits on it any more.
            if let Body::Work(work) = &job.body {
                let asked = *work.asked.lock().unwrap_or_else(|e| e.into_inner());
                if asked.is_some_and(|at| at.elapsed() > Self::PATIENCE) {
                    let mut over = work.over.lock().unwrap_or_else(|e| e.into_inner());
                    if over.is_none() {
                        *over = Some("force ended; it did not stop when asked".into());
                    }
                }
            }
            let Some(who) = job.tell.clone() else { continue };
            if job.running() {
                continue;
            }
            job.tell = None;
            let ended = job.status();
            let tail: String = {
                let text = self.said(job);
                let all: Vec<&str> = text.trim_end().lines().skip(usize::from(Self::starts_with_command(job))).collect();
                all[all.len().saturating_sub(20)..].join("\n")
            };
            let kept = job.log.as_ref().map(|p| format!("\nIts output is kept at {}.", p.display())).unwrap_or_default();
            let body = if tail.trim().is_empty() { "(it wrote nothing)".to_string() } else { tail };
            said.push((who, job.id, job.name.clone(), format!("Background job {} ({}) {ended}.\n\n{body}{kept}", job.id, job.name)));
        }
        for (who, id, name, note) in said {
            let _ = crate::registry::send(&who, &format!("job-{id}"), &name, &note);
        }
    }

    /// Whether a job of this name is still running.
    pub fn is_running(&self, name: &str) -> bool {
        self.list.lock().unwrap().iter_mut().any(|j| j.name == name && j.running())
    }

    /// How many are still going, for the question asked when the session ends.
    /// The shell commands still running: what quitting asks about. Agents and timers are not asked about; they stop.
    pub fn still_running(&self) -> Vec<String> {
        self.list
            .lock()
            .unwrap()
            .iter_mut()
            .filter(|j| !j.detached && j.sort == Sort::Shell)
            .filter_map(|j| j.running().then(|| format!("{} ({})", j.name, j.sort.label())))
            .collect()
    }

    /// Every job, for a page that shows them.
    pub fn all(&self) -> Vec<Snapshot> {
        self.list
            .lock()
            .unwrap()
            .iter_mut()
            .map(|j| {
                let status = j.status();
                let running = status.starts_with("running") || status == "stopping";
                Snapshot {
                    id: j.id,
                    name: j.name.clone(),
                    what: j.what.clone(),
                    sort: j.sort,
                    status,
                    running,
                    seconds: j.started.elapsed().as_secs(),
                    agent: j.agent.clone(),
                }
            })
            .collect()
    }

    pub fn listing(&self) -> String {
        let all = self.all();
        if all.is_empty() {
            return "No background jobs.".into();
        }
        // One line per job, whatever it is running. A command can be a whole script, and left as written it
        // broke the listing into pieces that read as jobs of their own — so it is flattened to one line
        // before it is cut.
        all.iter().map(|j| format!("{}  {}  {}  {}  ({})", j.id, j.name, j.sort.label(), j.status, util::clip(&one_line(&j.what), 100))).collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Waits for a job to stop running, so a test never races the thread it started.
    fn settle(jobs: &Jobs, id: usize) -> String {
        for _ in 0..200 {
            let text = jobs.output(id, false).unwrap_or_default();
            if !text.contains("running for") && !text.contains("stopping") {
                return text;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        jobs.output(id, false).unwrap_or_default()
    }

    #[test]
    fn work_is_a_job_like_any_other() {
        let jobs = Jobs::default();
        let id = jobs.start_work("reader-1", "read the parser", Some("task-1".into()), Sort::Agent, |_stop, say| {
            say("looking at src/parser.rs\n");
            "answered".into()
        });
        let text = settle(&jobs, id);
        // It is read by id with the same call a shell job is read with, and says how it ended.
        assert!(text.contains("looking at src/parser.rs"), "{text}");
        assert!(text.contains("answered"), "{text}");
        let listed = jobs.listing();
        assert!(listed.contains("reader-1") && listed.contains("agent"), "{listed}");
        let one = jobs.all().into_iter().find(|j| j.id == id).expect("listed");
        assert_eq!(one.agent.as_deref(), Some("task-1"));
        assert!(!one.running);
    }

    /// An agent is one job for as long as it exists, however often it is woken. A number per waking would
    /// make one agent look like a column of different things, with no way to tell which was current.
    #[test]
    fn waking_an_agent_keeps_the_job_it_already_had() {
        let jobs = Jobs::default();
        let agent = format!("agent-{}", crate::util::random_hex(6));
        let first = jobs.start_work("scout", "read the parser", Some(agent.clone()), Sort::Agent, |_stop, say| {
            say("looked\n");
            "answered".into()
        });
        settle(&jobs, first);

        // Woken to answer something: the same job, running again.
        let again = jobs.resume_work(&agent, "scout", "what did you find?", Sort::Agent, |_stop, say| {
            say("answered again\n");
            "answered".into()
        });
        assert_eq!(again, first, "one agent, one job");
        let text = settle(&jobs, again);
        assert!(text.contains("answered again"), "and it really ran: {text}");
        assert_eq!(jobs.all().iter().filter(|j| j.agent.as_deref() == Some(agent.as_str())).count(), 1, "not a second entry");

        // An agent this process has never seen becomes a job of its own, not a second one later.
        let unknown = format!("agent-{}", crate::util::random_hex(6));
        let made = jobs.resume_work(&unknown, "stranger", "hello", Sort::Agent, |_stop, _say| "answered".into());
        assert_ne!(made, first);
        settle(&jobs, made);
    }

    #[test]
    fn stopping_work_sets_the_flag_it_was_given() {
        let jobs = Jobs::default();
        let seen = Arc::new(AtomicBool::new(false));
        let watched = seen.clone();
        let id = jobs.start_work("slow", "a long job", None, Sort::Agent, move |stop, _say| {
            for _ in 0..400 {
                if stop.load(Ordering::Relaxed) {
                    watched.store(true, Ordering::Relaxed);
                    return "stopped by the user".into();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            "ran out of patience".into()
        });
        // An agent is not asked about at the end of a session: it stops with bla.
        assert!(jobs.still_running().is_empty(), "{:?}", jobs.still_running());
        jobs.kill(id).unwrap();
        let text = settle(&jobs, id);
        assert!(seen.load(Ordering::Relaxed), "the work was never told to stop: {text}");
        assert!(text.contains("stopped by the user"), "{text}");
    }

    /// Exit means exit: "leave them running" keeps the user's shell commands, never an agent.
    #[test]
    fn leaving_jobs_running_keeps_commands_and_stops_agents() {
        if cfg!(windows) {
            return;
        }
        let jobs = Jobs::default();
        let told = Arc::new(AtomicBool::new(false));
        let watched = told.clone();
        let agent = jobs.start_work("helper", "an agent", None, Sort::Agent, move |stop, _say| {
            for _ in 0..400 {
                if stop.load(Ordering::Relaxed) {
                    watched.store(true, Ordering::Relaxed);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            "done".into()
        });
        let dir = std::env::temp_dir().join(format!("bla-jobs-exit-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let shell = jobs.start_shell("sleep 2", Some("server"), &dir).unwrap();
        assert_eq!(jobs.still_running().len(), 1, "only the command is asked about: {:?}", jobs.still_running());
        assert_eq!(jobs.detach_all(), 1, "only the command is left running");
        assert!(jobs.still_running().is_empty());
        jobs.kill_all();
        std::thread::sleep(Duration::from_millis(80));
        assert!(told.load(Ordering::Relaxed), "the agent stops with bla, whatever the answer");
        assert!(jobs.all().iter().any(|j| j.id == shell && j.running), "the command the user kept is still going");
        let _ = settle(&jobs, agent);
        let _ = jobs.kill(shell);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A team is a job: its output is its plan, k asks it to stop (it ends itself, writing its summary), and quitting
    /// never asks whether to keep it. The same for an audit: bla's own work stops with bla.
    #[test]
    fn a_team_is_a_job_read_from_its_plan_and_stopped_gently() {
        if cfg!(windows) {
            return;
        }
        let jobs = Jobs::default();
        let dir = std::env::temp_dir().join(format!("bla-team-job-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let mut plan = crate::team::Plan { task: "fix the parser".into(), ..Default::default() };
        plan.units.push(crate::team::Unit { id: "lexer".into(), goal: "fix the lexer".into(), status: "running".into(), ..Default::default() });
        std::fs::write(dir.join("plan.json"), serde_json::to_string(&plan).unwrap()).unwrap();
        let child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let id = jobs.adopt("team", "fix the parser", Sort::Team, child, None, Some(dir.clone()));
        let out = jobs.output(id, false).unwrap();
        assert!(out.contains("lexer") && out.contains("fix the lexer"), "bash_output reads the plan: {out}");
        assert!(jobs.still_running().is_empty(), "a team is not asked about at quit: it stops");
        jobs.kill(id).unwrap();
        assert!(dir.join("stop").exists(), "k asks the team to stop, so the planner can write its summary");
        assert!(jobs.all().iter().any(|j| j.id == id && j.running), "and leaves it to end itself");
        // An audit is also bla's own work: never kept running past quitting.
        let audit = jobs.start_shell_as("sleep 30", Some("audit"), &dir, Sort::Audit).unwrap();
        assert!(jobs.still_running().is_empty(), "{:?}", jobs.still_running());
        assert_eq!(jobs.detach_all(), 0, "nothing of bla's is left running");
        jobs.kill_all();
        let _ = jobs.kill(audit);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ring_keeps_the_end() {
        let mut b = Buffer::default();
        b.push(&vec![b'a'; KEEP]);
        b.push(b"tail");
        assert_eq!(b.data.len(), KEEP);
        assert_eq!(b.dropped, 4);
        assert!(b.data.ends_with(b"tail"));
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_command_is_still_a_job() {
        let jobs = Jobs::default();
        let dir = std::env::temp_dir();
        let id = jobs.start_shell("echo hello; sleep 30", Some("sleeper"), &dir).unwrap();
        let mut text = String::new();
        for _ in 0..100 {
            text = jobs.output(id, true).unwrap();
            if text.contains("hello") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(text.contains("hello") && text.contains("running"), "{text}");
        assert!(jobs.output(id, true).unwrap().contains("(no new output)"));
        assert!(jobs.output(id, false).unwrap().contains("hello"));
        assert!(jobs.listing().contains("sleeper") && jobs.listing().contains("command"));
        jobs.kill(id).unwrap();
        assert!(jobs.output(id, true).unwrap().contains("stopped"));
        let done = jobs.start_shell("exit 3", None, &dir).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(jobs.output(done, true).unwrap().contains("exited with code 3"));
        assert!(jobs.output(99, true).is_err());
    }
}
