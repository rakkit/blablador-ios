//! The four tools every session starts with, as in pi: read, write, edit and bash.
//!
//! Files must be read before they are changed, and must not have changed on disk since: the model then
//! never overwrites work it hasn't seen. Writes go to a temporary file first and are renamed into place.

use crate::jobs;
use crate::plugin::{Kind, Plugin, Tool, ToolCtx, ToolOutput};
use crate::util;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

const READ_LINES: usize = 2000;
const READ_BYTES: usize = 50 * 1024;
const BASH_LINES: usize = 2000;
const BASH_BYTES: usize = 50 * 1024;
const MAX_FILE: u64 = 20 * 1024 * 1024;

/// When each file was last read or written by a tool, so edits can check nothing changed in between.
#[derive(Default)]
pub struct Seen(Mutex<HashMap<PathBuf, Option<SystemTime>>>);

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl Seen {
    fn record(&self, path: &Path) {
        self.0.lock().unwrap().insert(path.to_path_buf(), modified(path));
    }

    /// An error when an existing file wasn't read first or changed since.
    fn check(&self, path: &Path, shown: &str) -> Result<(), String> {
        if !path.exists() {
            return Ok(());
        }
        match self.0.lock().unwrap().get(path) {
            None => Err(format!("{shown} exists and you haven't read it yet. Read it first, then change it.")),
            Some(when) if *when != modified(path) => Err(format!("{shown} changed on disk since you read it. Read it again first.")),
            Some(_) => Ok(()),
        }
    }
}

fn path_arg(args: &Value) -> Option<&str> {
    args["path"].as_str().or(args["file_path"].as_str()).filter(|p| !p.trim().is_empty())
}

/// Writes through a temporary file in the same folder, keeping the file's permissions.
fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_file_name(format!(".{}.bla-{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("file"), util::random_hex(6)));
    std::fs::write(&tmp, contents)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

pub struct Read {
    seen: Arc<Seen>,
}

impl Tool for Read {
    fn name(&self) -> &str {
        "read"
    }
    fn description(&self) -> &str {
        "Read a text file, with line numbers. Long files come in parts: give offset (first line, from 1) and limit. A folder lists its entries."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "path": {"type": "string", "description": "File or folder, relative to the working directory or absolute"},
            "offset": {"type": "integer", "description": "First line to read, from 1"},
            "limit": {"type": "integer", "description": "How many lines"}
        }, "required": ["path"]})
    }
    fn kind(&self, _args: &Value) -> Kind {
        Kind::Read
    }
    fn subject(&self, args: &Value) -> Option<String> {
        path_arg(args).map(String::from)
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(given) = path_arg(args) else { return ToolOutput::err("Give a path.") };
        let path = util::resolve(ctx.cwd, given);
        if path.is_dir() {
            let mut names: Vec<String> = match std::fs::read_dir(&path) {
                Ok(entries) => entries.flatten().map(|e| e.file_name().to_string_lossy().to_string() + if e.path().is_dir() { "/" } else { "" }).collect(),
                Err(e) => return ToolOutput::err(format!("{given}: {e}")),
            };
            names.sort();
            return ToolOutput::ok(if names.is_empty() { "(empty folder)".to_string() } else { names.join("\n") });
        }
        match std::fs::metadata(&path) {
            Ok(m) if m.len() > MAX_FILE => return ToolOutput::err(format!("{given} is {} MB; read parts of it with bash (head, sed -n).", m.len() / 1_000_000)),
            Err(e) => return ToolOutput::err(format!("{given}: {e}")),
            _ => {}
        }
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => return ToolOutput::err(format!("{given}: {e}")),
        };
        if bytes.iter().take(8000).any(|&b| b == 0) {
            let image = bytes.starts_with(&[0x89, b'P', b'N', b'G']) || bytes.starts_with(&[0xff, 0xd8]) || bytes.starts_with(b"GIF8") || bytes.starts_with(b"RIFF");
            return ToolOutput::err(if image {
                format!("{given} is an image: use look_at_image to see it (or ocr_image for the exact text of a document).")
            } else {
                format!("{given} is a binary file.")
            });
        }
        self.seen.record(&path);
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let offset = args["offset"].as_u64().unwrap_or(1).max(1) as usize;
        let limit = args["limit"].as_u64().map(|l| l as usize).unwrap_or(READ_LINES).min(READ_LINES);
        if offset > lines.len().max(1) {
            return ToolOutput::err(format!("{given} has {} lines.", lines.len()));
        }
        let mut out = String::new();
        let mut last = offset - 1;
        for (i, line) in lines.iter().enumerate().skip(offset - 1).take(limit) {
            let numbered = format!("{:>6}\t{}\n", i + 1, util::clip(line, 2000));
            if out.len() + numbered.len() > READ_BYTES {
                break;
            }
            out.push_str(&numbered);
            last = i + 1;
        }
        if last < lines.len() {
            out.push_str(&format!("\n[Lines {offset}–{last} of {}. Read on with offset={}.]", lines.len(), last + 1));
        }
        if out.is_empty() {
            out = "(empty file)".into();
        }
        ToolOutput::ok(out)
    }
}

pub struct Write {
    seen: Arc<Seen>,
}

impl Tool for Write {
    fn name(&self) -> &str {
        "write"
    }
    fn description(&self) -> &str {
        "Write a whole file: create it, or replace an existing file you have read. Folders are created as needed."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "path": {"type": "string"},
            "content": {"type": "string", "description": "The complete new content"}
        }, "required": ["path", "content"]})
    }
    fn kind(&self, _args: &Value) -> Kind {
        Kind::Write
    }
    fn subject(&self, args: &Value) -> Option<String> {
        path_arg(args).map(String::from)
    }
    fn summary(&self, args: &Value) -> String {
        let lines = args["content"].as_str().map(|c| c.lines().count()).unwrap_or(0);
        format!("{} ({lines} lines)", path_arg(args).unwrap_or_default())
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(given) = path_arg(args) else { return ToolOutput::err("Give a path.") };
        let Some(content) = args["content"].as_str() else { return ToolOutput::err("Give the content.") };
        let path = util::resolve(ctx.cwd, given);
        if path.is_dir() {
            return ToolOutput::err(format!("{given} is a folder."));
        }
        if let Err(e) = self.seen.check(&path, given) {
            return ToolOutput::err(e);
        }
        let existed = path.exists();
        if let Err(e) = write_atomic(&path, content.as_bytes()) {
            return ToolOutput::err(format!("{given}: {e}"));
        }
        self.seen.record(&path);
        ToolOutput::ok(format!("{} {given} ({} lines).", if existed { "Replaced" } else { "Created" }, content.lines().count()))
    }
}

pub struct Edit {
    seen: Arc<Seen>,
}

/// One replacement: `all` replaces every occurrence instead of demanding exactly one.
pub struct Change {
    pub old: String,
    pub new: String,
    pub all: bool,
}

/// The file's lines most like the first line of `old`, so a failed edit says where the text really is.
fn closest(text: &str, old: &str) -> Option<String> {
    let first = old.lines().map(str::trim).find(|l| !l.is_empty())?;
    let words: Vec<&str> = first.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| w.len() > 1).collect();
    if words.is_empty() {
        return None;
    }
    let lines: Vec<&str> = text.lines().collect();
    let (best, score) = lines
        .iter()
        .enumerate()
        .map(|(i, l)| (i, words.iter().filter(|w| l.contains(*w)).count()))
        .max_by_key(|&(i, n)| (n, std::cmp::Reverse(i)))?;
    if score * 2 < words.len() {
        return None;
    }
    let span = old.lines().count().max(1);
    let shown: Vec<String> = lines.iter().enumerate().skip(best).take(span.min(8)).map(|(i, l)| format!("{:>6}\t{l}", i + 1)).collect();
    Some(shown.join("\n"))
}

/// Applies the replacements in order; each old text must occur exactly once unless `all` is set.
pub fn apply_edits(text: &str, edits: &[Change]) -> Result<String, String> {
    let mut out = text.to_string();
    for (n, c) in edits.iter().enumerate() {
        let which = if edits.len() > 1 { format!("Edit {}: ", n + 1) } else { String::new() };
        if c.old.is_empty() {
            return Err(format!("{which}old_text is empty."));
        }
        if c.old == c.new {
            return Err(format!("{which}old_text and new_text are the same; nothing to change."));
        }
        match out.matches(c.old.as_str()).count() {
            0 => {
                let hint = if out.replace("\r\n", "\n").contains(&c.old.replace("\r\n", "\n")) || out.contains(c.old.trim()) {
                    " It almost matches: check whitespace and line endings.".to_string()
                } else if let Some(near) = closest(&out, &c.old) {
                    format!(" The closest text in the file is:\n{near}\nCopy old_text exactly from it (without the line numbers).")
                } else {
                    " Read the file again and copy the text exactly.".to_string()
                };
                return Err(format!("{which}old_text was not found.{hint}"));
            }
            _ if c.all => out = out.replace(c.old.as_str(), &c.new),
            1 => out = out.replacen(c.old.as_str(), &c.new, 1),
            count => return Err(format!("{which}old_text occurs {count} times; include more surrounding lines so it is unique, or set replace_all to change every one.")),
        }
    }
    Ok(out)
}

impl Tool for Edit {
    fn name(&self) -> &str {
        "edit"
    }
    fn description(&self) -> &str {
        "Change a file you have read by replacing exact text. old_text must match the file exactly (whitespace included) and occur once (or set replace_all to change every occurrence, e.g. to rename). Several changes to one file go in edits, applied in order."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "path": {"type": "string"},
            "old_text": {"type": "string", "description": "Exact text to replace"},
            "new_text": {"type": "string", "description": "What replaces it"},
            "replace_all": {"type": "boolean", "description": "Replace every occurrence of old_text"},
            "edits": {"type": "array", "description": "Several replacements instead of old_text/new_text",
                      "items": {"type": "object", "properties": {"old_text": {"type": "string"}, "new_text": {"type": "string"}, "replace_all": {"type": "boolean"}}, "required": ["old_text", "new_text"]}}
        }, "required": ["path"]})
    }
    fn kind(&self, _args: &Value) -> Kind {
        Kind::Write
    }
    fn subject(&self, args: &Value) -> Option<String> {
        path_arg(args).map(String::from)
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(given) = path_arg(args) else { return ToolOutput::err("Give a path.") };
        let path = util::resolve(ctx.cwd, given);
        let change = |e: &Value| -> Option<Change> {
            let old = e["old_text"].as_str().or(e["old_string"].as_str())?;
            let new = e["new_text"].as_str().or(e["new_string"].as_str()).unwrap_or_default();
            Some(Change { old: old.into(), new: new.into(), all: e["replace_all"].as_bool().unwrap_or(false) })
        };
        // Some models send edits as a JSON string rather than an array.
        let list = match &args["edits"] {
            Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
            other => other.clone(),
        };
        let mut edits: Vec<Change> = list.as_array().map(|l| l.iter().filter_map(change).collect()).unwrap_or_default();
        edits.extend(change(args));
        if edits.is_empty() {
            return ToolOutput::err("Give old_text and new_text, or edits.");
        }
        if !path.exists() {
            return ToolOutput::err(format!("{given} doesn't exist; use write to create it."));
        }
        if let Err(e) = self.seen.check(&path, given) {
            return ToolOutput::err(e);
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return ToolOutput::err(format!("{given}: {e}")),
        };
        let changed = match apply_edits(&text, &edits) {
            Ok(t) => t,
            Err(e) => return ToolOutput::err(e),
        };
        if let Err(e) = write_atomic(&path, changed.as_bytes()) {
            return ToolOutput::err(format!("{given}: {e}"));
        }
        self.seen.record(&path);
        let delta = changed.lines().count() as i64 - text.lines().count() as i64;
        ToolOutput::ok(format!("Edited {given}: {} change{}, {}{delta} lines.", edits.len(), if edits.len() == 1 { "" } else { "s" }, if delta >= 0 { "+" } else { "" }))
    }
}

pub struct Bash;

impl Tool for Bash {
    fn name(&self) -> &str {
        "bash"
    }
    fn description(&self) -> &str {
        "Run a shell command in the working directory and get its output (the last 2000 lines or 50 KB) and exit code. Default timeout 120 s, at most 600. Not for interactive programs. To find files or text use glob and grep, to see a file use read, not find, grep, cat or sed."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "command": {"type": "string"},
            "timeout": {"type": "integer", "description": "Seconds, default 120"},
            "run_in_background": {"type": "boolean", "description": "Start it and carry on without waiting. It becomes a background job: it says here when it ends, bash_output reads it meanwhile by job id, bash_kill stops it, and /jobs shows it."}
        }, "required": ["command"]})
    }
    fn kind(&self, _args: &Value) -> Kind {
        Kind::Exec
    }
    fn subject(&self, args: &Value) -> Option<String> {
        args["command"].as_str().map(String::from)
    }
    /// Runs it as a background job that this turn happens to wait for.
    ///
    /// Every running thing belongs in one table — agents, scripts, servers — and a command the model runs is
    /// only a job with someone waiting on it. Going through the table is what lets the screen show its output
    /// while it runs instead of a blank wait and then everything at once, and what lets the user push it into
    /// the background and get on with something else, with an id to come back by.
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(command) = args["command"].as_str().filter(|c| !c.trim().is_empty()) else { return ToolOutput::err("Give a command.") };
        let seconds = args["timeout"].as_u64().unwrap_or(120).clamp(1, 600);
        let name = util::clip(command.trim().lines().next().unwrap_or(command), 30).to_string();
        let id = match crate::jobs::table().start_shell(command, Some(&name), ctx.cwd) {
            Ok(id) => id,
            Err(e) => return ToolOutput::err(e),
        };
        // Asked to be left running: hand back the job and carry on, without waiting at all.
        if args["run_in_background"].as_bool().unwrap_or(false) {
            if let Some(me) = crate::registry::self_id() {
                crate::jobs::table().notify(id, &me);
            }
            let pid = crate::jobs::table().pid_of(id).map(|p| format!(" (pid {p})")).unwrap_or_default();
            return ToolOutput::ok(format!(
                "Started job {id}{pid}. It tells you here when it ends; bash_output (id {id}) reads it meanwhile, \
                 bash_kill stops it."
            ));
        }
        crate::jobs::hold(id);
        let started = std::time::Instant::now();
        let outcome = loop {
            // Let go: the job carries on, nobody waits for it, and the id is how to find it again.
            if crate::jobs::detach_asked() {
                crate::jobs::release();
                crate::jobs::note_detached();
                if let Some(me) = crate::registry::self_id() {
                    crate::jobs::table().notify(id, &me);
                }
                let pid = crate::jobs::table().pid_of(id).map(|p| format!(" (pid {p})")).unwrap_or_default();
                return ToolOutput::ok(format!(
                    "The user moved this to the background as job {id}{pid}. It is still running and will say here when \
                     it ends. Do not wait for it, do not poll it, and do not start anything to watch it — say what you \
                     have and stop, so the user can type. /jobs shows it; bash_kill with id {id} stops it."
                ));
            }
            match crate::jobs::table().finished(id) {
                Some(code) => break Some(code),
                None if ctx.cancel.load(std::sync::atomic::Ordering::Relaxed) => break None,
                None if started.elapsed() > Duration::from_secs(seconds) => break None,
                None => std::thread::sleep(Duration::from_millis(60)),
            }
        };
        crate::jobs::release();
        let timed_out = outcome.is_none() && started.elapsed() > Duration::from_secs(seconds);
        let text = crate::jobs::table().peek(id, BASH_LINES).unwrap_or_default();
        if outcome.is_none() {
            let _ = crate::jobs::table().kill(id);
        }
        let (mut out, cut) = util::truncate_tail(text.trim_end(), BASH_LINES, BASH_BYTES);
        if cut {
            out = format!("[Earlier output cut; showing the end.]\n{out}");
        }
        match outcome {
            Some(Some(0)) => ToolOutput::ok(if out.is_empty() { "(no output)".into() } else { out }),
            Some(Some(code)) => ToolOutput::err(format!("{out}\n[exit code {code}]").trim_start().to_string()),
            Some(None) => ToolOutput::err(format!("{out}\n[stopped]").trim_start().to_string()),
            None if timed_out => ToolOutput::err(format!("{out}\n[stopped after {seconds} s]").trim_start().to_string()),
            None => ToolOutput::err(format!("{out}\n[stopped by the user]").trim_start().to_string()),
        }
    }
}

pub struct CoreTools {
    seen: Arc<Seen>,
}

impl CoreTools {
    pub fn new() -> CoreTools {
        CoreTools { seen: Arc::new(Seen::default()) }
    }
}

impl Plugin for CoreTools {
    fn name(&self) -> &str {
        "core-tools"
    }
    fn description(&self) -> &str {
        "read, write, edit, bash (with bash_output and bash_kill for what it leaves running), glob and grep"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(Read { seen: self.seen.clone() }),
            Arc::new(Write { seen: self.seen.clone() }),
            Arc::new(Edit { seen: self.seen.clone() }),
            Arc::new(Bash),
            Arc::new(Output),
            Arc::new(Kill),
            Arc::new(JobStatus),
            Arc::new(super::search::Glob),
            Arc::new(super::search::Grep),
        ]
    }
}

/// What you can see in /jobs, the model can read: everything this conversation has running or finished, and the progress
/// of one — an agent's last steps, a team's plan and board, an audit's findings so far. Results still come by themselves.
struct JobStatus;

impl Tool for JobStatus {
    fn name(&self) -> &str {
        "job_status"
    }
    fn description(&self) -> &str {
        "This conversation's background work. With no id: every job and agent, running or finished — commands, timers, \
         agents, teams, audits — with its id, kind and state. With an id (a job number, or an agent's id or name from \
         list_agents): its progress — an agent's last steps, a team's plan (each unit and its state) and latest board \
         posts, an audit's phase and findings so far, a command's last lines. Everything reports back by itself as a \
         message when it is done: read this to decide something or when the user asks, never in a loop to wait. \
         bash_kill with a job number stops any of them."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"id": {"type": "string", "description": "A job number, or an agent's id or name; leave out for the list"}}})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let wanted = args["id"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from).or_else(|| args["id"].as_u64().map(|n| n.to_string()));
        match wanted {
            None => ToolOutput::ok(job_list()),
            Some(id) => match job_progress(&id) {
                Ok(text) => ToolOutput::ok(text),
                Err(e) => ToolOutput::err(e),
            },
        }
    }
}

/// Every job of this process and every agent of this conversation, one line each.
fn job_list() -> String {
    let me = crate::registry::self_id().unwrap_or_default();
    let mut lines = Vec::new();
    let jobs = jobs::table().all();
    for j in &jobs {
        let state = if j.running { "running" } else { "finished" };
        lines.push(format!("job {}  {}  {state}  {}s  {}  ({})", j.id, j.sort.label(), j.seconds, util::clip(&j.name, 60), util::clip(&j.status, 80)));
    }
    // Agents that are not a job of this process: a team's members, and agents idle between messages.
    for a in crate::registry::mine() {
        if a.id == me || jobs.iter().any(|j| j.agent.as_deref() == Some(a.id.as_str())) {
            continue;
        }
        let name = if a.name.trim().is_empty() { a.kind.label().to_string() } else { a.name.clone() };
        lines.push(format!("agent {}  @{name}  {}  {}  {}", a.id, a.kind.label(), a.state.label(), util::clip(&a.doing, 80)));
    }
    if lines.is_empty() {
        "Nothing is running or has run in this conversation.".into()
    } else {
        lines.join("\n")
    }
}

/// One job's or agent's progress, by what it is.
fn job_progress(id: &str) -> Result<String, String> {
    if let Some(n) = id.trim_start_matches('#').parse::<usize>().ok() {
        let j = jobs::table().all().into_iter().find(|j| j.id == n).ok_or(format!("There is no job {n}; job_status with no id lists them."))?;
        let head = format!("job {}  {}  {}  {}s  {}", j.id, j.sort.label(), if j.running { "running" } else { "finished" }, j.seconds, j.name);
        let body = match j.sort {
            jobs::Sort::Agent => j.agent.as_deref().map(|a| crate::registry::steps_of(a, 30)).unwrap_or_default(),
            jobs::Sort::Audit => crate::audit::progress_of_mine().or_else(|| jobs::table().peek(n, 30)).unwrap_or_default(),
            // A team's is its plan and the latest of its board; a command's and a timer's, what it printed.
            _ => jobs::table().peek(n, if j.sort == jobs::Sort::Team { 80 } else { 30 }).unwrap_or_default(),
        };
        return Ok(format!("{head}\n{body}"));
    }
    let name = id.trim_start_matches('@');
    let a = crate::registry::mine()
        .into_iter()
        .find(|a| a.id == name || a.name == name)
        .ok_or(format!("No job or agent of this conversation is called {id}; job_status with no id lists them."))?;
    Ok(format!("agent {}  @{}  {}  {}\n{}", a.id, a.name, a.kind.label(), a.state.label(), crate::registry::steps_of(&a.id, 30)))
}

/// A background job's id, however the model spelled it.
fn id_arg(args: &Value) -> Option<usize> {
    args["id"].as_u64().map(|i| i as usize).or_else(|| args["id"].as_str().and_then(|s| s.trim().parse().ok()))
}

/// Reads a background job. Here beside `bash` rather than in its own plugin: starting a command and seeing
/// what it wrote are one facility, and splitting them let an agent have the first without the second.
struct Output;
struct Kill;


impl Tool for Output {
    fn name(&self) -> &str {
        "bash_output"
    }
    fn description(&self) -> &str {
        "Read a background job's output: by default only what is new since the last read; with since_last false, the last 200 KB. Also says whether it is still running."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "id": {"type": "integer"},
            "since_last": {"type": "boolean"}
        }, "required": ["id"]})
    }
    fn kind(&self, _args: &Value) -> Kind {
        Kind::Read
    }
    fn run(&self, args: &Value, _ctx: &ToolCtx) -> ToolOutput {
        let Some(id) = id_arg(args) else { return ToolOutput::err("Give the job's id.") };
        match jobs::table().output(id, args["since_last"].as_bool().unwrap_or(true)) {
            Ok(t) => ToolOutput::ok(t),
            Err(e) => ToolOutput::err(e),
        }
    }
}

impl Tool for Kill {
    fn name(&self) -> &str {
        "bash_kill"
    }
    fn description(&self) -> &str {
        "Stop a background job and everything it started."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]})
    }
    fn kind(&self, _args: &Value) -> Kind {
        Kind::Exec
    }
    fn subject(&self, args: &Value) -> Option<String> {
        id_arg(args).map(|id| format!("kill job {id}"))
    }
    fn run(&self, args: &Value, _ctx: &ToolCtx) -> ToolOutput {
        let Some(id) = id_arg(args) else { return ToolOutput::err("Give the job's id.") };
        match jobs::table().kill(id) {
            Ok(t) => ToolOutput::ok(t),
            Err(e) => ToolOutput::err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    /// job_status lists what this conversation has running and reads one: a job's last lines, and an agent's steps with a
    /// streamed reply joined into one; an id that is nothing here is an error, not an empty answer.
    #[test]
    fn job_status_lists_and_reads_background_work() {
        let id = crate::jobs::table().start_work("print-twice", "two lines", None, crate::jobs::Sort::Shell, |_, say| {
            say("line one\n");
            say("line two\n");
            "done".into()
        });
        for _ in 0..100 {
            if crate::jobs::table().peek(id, 5).is_some_and(|t| t.contains("line two")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let cwd = std::env::temp_dir();
        let ctx = ToolCtx { cwd: &cwd, cancel: &cancel };
        let list = JobStatus.run(&json!({}), &ctx);
        assert!(list.content.contains(&format!("job {id}")) && list.content.contains("print-twice"), "{}", list.content);
        let one = JobStatus.run(&json!({"id": id.to_string()}), &ctx);
        assert!(one.content.contains("line one") && one.content.contains("line two"), "{}", one.content);
        assert!(JobStatus.run(&json!({"id": "nobody-here"}), &ctx).is_error);
        // An agent's log, read as steps.
        let agent = format!("steps-{}", crate::util::random_hex(6));
        std::fs::create_dir_all(crate::registry::agent_dir(&agent)).unwrap();
        std::fs::write(
            crate::registry::log_of(&agent),
            "{\"type\":\"wake\",\"prompt\":\"check the parser\"}\n{\"type\":\"text\",\"text\":\"Looking \"}\n{\"type\":\"text\",\"text\":\"now.\"}\n{\"type\":\"tool_start\",\"name\":\"grep\",\"summary\":\"parse\"}\n",
        )
        .unwrap();
        assert_eq!(crate::registry::steps_of(&agent, 10), "asked: check the parser\nsaid: Looking now.\ntool: grep parse");
        let _ = std::fs::remove_dir_all(crate::registry::agent_dir(&agent));
    }

    use super::*;
    use std::sync::atomic::AtomicBool;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bla-tools-{}", util::random_hex(8)));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn edits_need_unique_exact_text() {
        let c = |o: &str, n: &str| Change { old: o.into(), new: n.into(), all: false };
        assert_eq!(apply_edits("a b a", &[c("b", "c")]).unwrap(), "a c a");
        assert!(apply_edits("a b a", &[c("a", "x")]).unwrap_err().contains("2 times"));
        assert_eq!(apply_edits("a b a", &[Change { all: true, ..c("a", "x") }]).unwrap(), "x b x");
        assert!(apply_edits("a b", &[c("z", "x")]).unwrap_err().contains("not found"));
        assert_eq!(apply_edits("one two", &[c("one", "1"), c("two", "2")]).unwrap(), "1 2");
        let near = apply_edits("fn main() {\n    let total = count(items);\n}\n", &[c("let total = count(item_list);", "x")]).unwrap_err();
        assert!(near.contains("     2\t    let total = count(items);"), "{near}");
    }

    #[test]
    fn read_before_write_and_edit() {
        let dir = temp();
        let cancel = AtomicBool::new(false);
        let ctx = ToolCtx { cwd: &dir, cancel: &cancel };
        let plugin = CoreTools::new();
        let tools = plugin.tools();
        let (read, write, edit) = (&tools[0], &tools[1], &tools[2]);
        let created = write.run(&json!({"path": "a/b.txt", "content": "hello\nworld\n"}), &ctx);
        assert!(!created.is_error, "{}", created.content);
        std::fs::write(dir.join("other.txt"), "x").unwrap();
        assert!(edit.run(&json!({"path": "other.txt", "old_text": "x", "new_text": "y"}), &ctx).content.contains("haven't read"));
        assert!(!edit.run(&json!({"path": "a/b.txt", "old_text": "world", "new_text": "there"}), &ctx).is_error);
        assert_eq!(std::fs::read_to_string(dir.join("a/b.txt")).unwrap(), "hello\nthere\n");
        let out = read.run(&json!({"path": "a/b.txt", "offset": 2}), &ctx);
        assert_eq!(out.content, "     2\tthere\n");
        assert!(read.run(&json!({"path": "a"}), &ctx).content.contains("b.txt"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bash_output_and_exit_code() {
        // The commands are Unix shell; Windows runs cmd.
        if cfg!(windows) {
            return;
        }
        let dir = temp();
        let cancel = AtomicBool::new(false);
        let ctx = ToolCtx { cwd: &dir, cancel: &cancel };
        let ok = Bash.run(&json!({"command": "echo hi; echo oops >&2"}), &ctx);
        assert_eq!(ok.content, "hi\noops");
        let failed = Bash.run(&json!({"command": "exit 3"}), &ctx);
        assert!(failed.is_error && failed.content.contains("exit code 3"));
        std::env::set_var("BLABLADOR_API_KEY", "secret-test");
        let env = Bash.run(&json!({"command": "echo \"[$BLABLADOR_API_KEY]\""}), &ctx);
        assert_eq!(env.content, "[]");
        let slow = Bash.run(&json!({"command": "sleep 5", "timeout": 1}), &ctx);
        assert!(slow.content.contains("stopped after 1 s"));
        // A background job holding the pipes doesn't keep the call waiting.
        let started = std::time::Instant::now();
        let background = Bash.run(&json!({"command": "sleep 30 & echo started"}), &ctx);
        assert!(background.content.contains("started"), "{}", background.content);
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(dir);
    }
}
