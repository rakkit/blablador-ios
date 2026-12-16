//! Sessions are append-only JSON lines in `~/.bla/sessions`, one file per session, readable only by the user.
//! Whatever the model saw is in the log, so a session can always be resumed exactly:
//! `{"type":"meta",…}`, then `{"type":"message","message":…}` per message, and `{"type":"replace","messages":[…]}`
//! when a plugin rewrote the history (compaction).

use crate::llm::Message;
use crate::util;
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub struct Session {
    pub id: String,
    pub cwd: PathBuf,
    pub messages: Vec<Message>,
    path: PathBuf,
    file: Option<File>,
    model: String,
    /// The Blablador app chat this session carries on (`bla -r app:<id>`), until the app has linked them.
    pub app_chat: Option<String>,
    /// Display fallback for a conversation imported from the Mac app.
    pub app_title: Option<String>,
    /// The model and prompt size of the last request since the conversation was last rewritten (compaction).
    pub usage: Option<(String, u64)>,
    /// How many messages that measurement covered, so only what came after it has to be estimated.
    /// Derived on replay rather than stored, so logs written before this existed still line up.
    pub usage_at: usize,
}

pub struct Summary {
    pub id: String,
    pub cwd: String,
    pub title: String,
    pub branch: Option<String>,
    pub modified: SystemTime,
}

pub fn dir() -> PathBuf {
    util::bla_home().join("sessions")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Separate names keep the append-only log and its activity timestamp intact for `bla -c`.
fn name_path(id: &str) -> PathBuf {
    dir().join(format!("{id}.name"))
}

fn custom_name(id: &str) -> Option<String> {
    let name = std::fs::read_to_string(name_path(id)).ok()?;
    (!name.trim().is_empty() && !name.contains(char::is_control)).then_some(name)
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.contains(char::is_control) || name.trim().chars().count() > 120 {
        return Err("Choose a single-line name of 1–120 characters.".into());
    }
    Ok(())
}

pub fn rename(id: &str, name: &str) -> Result<(), String> {
    if !Session::exists(id) {
        return Err("Only saved bla sessions can be renamed.".into());
    }
    let path = name_path(id);
    if name == "--reset" {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    validate_name(name)?;
    let name = name.trim();
    let tmp = dir().join(format!(".{id}-{}.tmp", util::random_hex(12)));
    crate::secret::write_private(&tmp, name.as_bytes()).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(tmp);
        format!("Could not save name: {e}")
    })
}

/// Removes a saved session and its name. There is no undo, so callers confirm first.
pub fn delete(id: &str) -> Result<(), String> {
    if !valid_id(id) || !Session::exists(id) {
        return Err("Only saved bla sessions can be deleted.".into());
    }
    std::fs::remove_file(dir().join(format!("{id}.jsonl"))).map_err(|e| format!("Could not delete: {e}"))?;
    match std::fs::remove_file(name_path(id)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Deleted the log, but not its name: {e}")),
    }
}

fn first_line(text: &str) -> Option<String> {
    let line = text.trim().lines().next()?;
    Some(line.chars().filter(|c| !c.is_control()).take(70).collect())
}

impl Session {
    pub fn title(&self) -> String {
        custom_name(&self.id)
            .or_else(|| self.app_title.clone())
            .or_else(|| self.messages.iter().find(|m| m.role == "user").and_then(|m| first_line(&m.content)))
            .unwrap_or_else(|| self.id.clone())
    }

    pub fn rename(&mut self, name: &str) -> Result<(), String> {
        if self.file.is_none() && !self.path.exists() && name != "--reset" {
            validate_name(name)?;
            self.ensure_file();
        }
        rename(&self.id, name)
    }

    pub fn new(cwd: &Path, model: &str) -> Session {
        Session::named(&crate::registry::new_id(), cwd, model)
    }

    /// A conversation with an id decided elsewhere.
    ///
    /// An agent *is* a conversation: its history is a session, and that is why any agent can be attached to and
    /// talked to. So an agent's id is its conversation's id, and whoever starts an agent decides that id before
    /// the agent runs — it has to, because the record of the agent exists before its first word. The child is
    /// handed the id and keeps the conversation under it, rather than inventing a second name for the same
    /// thing afterwards.
    pub fn named(id: &str, cwd: &Path, model: &str) -> Session {
        Session {
            path: dir().join(format!("{id}.jsonl")),
            id: id.to_string(),
            cwd: cwd.to_path_buf(),
            messages: Vec::new(),
            file: None,
            model: model.into(),
            app_chat: None,
            app_title: None,
            usage: None,
            usage_at: 0,
        }
    }

    pub fn open(id: &str) -> Result<Session, String> {
        if !valid_id(id) {
            return Err(format!("no session {id}"));
        }
        let path = dir().join(format!("{id}.jsonl"));
        let file = File::open(&path).map_err(|_| format!("no session {id}"))?;
        let mut session = Session { id: id.into(), cwd: PathBuf::from("."), messages: Vec::new(), path, file: None, model: String::new(), app_chat: None, app_title: None, usage: None, usage_at: 0 };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let Ok(entry) = serde_json::from_str::<Value>(&line) else { continue };
            match entry["type"].as_str() {
                Some("meta") => {
                    session.cwd = PathBuf::from(entry["cwd"].as_str().unwrap_or("."));
                    session.app_title = entry["app_title"].as_str().and_then(first_line);
                    session.model = entry["model"].as_str().unwrap_or_default().into();
                }
                Some("message") => {
                    if let Ok(m) = serde_json::from_value(entry["message"].clone()) {
                        session.messages.push(m);
                    }
                }
                Some("replace") => {
                    if let Ok(list) = serde_json::from_value(entry["messages"].clone()) {
                        session.messages = list;
                        session.usage = None;
                        session.usage_at = 0;
                    }
                }
                Some("usage") => {
                    session.usage = entry["input"].as_u64().map(|n| (entry["model"].as_str().unwrap_or_default().into(), n));
                    // The line sits after the messages that request carried, so the count here is that prompt's.
                    session.usage_at = session.messages.len();
                }
                _ => {}
            }
        }
        session.repair();
        Ok(session)
    }

    /// A session that ended mid-tool (a crash, a kill) has calls without results; answer them so the history is valid.
    fn repair(&mut self) {
        let answered: std::collections::HashSet<String> = self.messages.iter().filter_map(|m| m.tool_call_id.clone()).collect();
        if self.messages.iter().all(|m| m.tool_calls.iter().all(|c| answered.contains(&c.id))) {
            return;
        }
        // Each missing result goes right after the results its message did get.
        let mut fixed = Vec::with_capacity(self.messages.len());
        let mut owed: Vec<String> = Vec::new();
        for m in std::mem::take(&mut self.messages) {
            if m.role != "tool" {
                for id in owed.drain(..) {
                    fixed.push(Message::tool(&id, "Interrupted: bla stopped before this tool finished."));
                }
            }
            owed.extend(m.tool_calls.iter().map(|c| c.id.clone()).filter(|id| !answered.contains(id)));
            fixed.push(m);
        }
        for id in owed {
            fixed.push(Message::tool(&id, "Interrupted: bla stopped before this tool finished."));
        }
        self.replace(fixed);
    }

    fn ensure_file(&mut self) {
        if self.file.is_none() {
            let _ = std::fs::create_dir_all(dir());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(dir(), std::fs::Permissions::from_mode(0o700));
            }
            let fresh = !self.path.exists();
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            self.file = options.open(&self.path).ok();
            if fresh {
                let branch = crate::plugins::context::git_branch(&self.cwd);
                let meta = json!({"type": "meta", "id": self.id, "cwd": self.cwd, "model": self.model,
                                  "branch": branch, "app_title": self.app_title, "created": util::timestamp(), "version": env!("CARGO_PKG_VERSION")});
                if let Some(f) = self.file.as_mut() {
                    let _ = writeln!(f, "{meta}");
                }
            }
        }
    }

    fn append(&mut self, entry: Value) {
        self.ensure_file();
        if let Some(f) = self.file.as_mut() {
            let _ = writeln!(f, "{entry}");
        }
    }

    pub fn push(&mut self, message: Message) {
        self.append(json!({"type": "message", "message": message}));
        self.messages.push(message);
    }

    /// Records a rewritten history (after compaction).
    /// Remembers how large the last prompt was, so /context has a measurement after a resume.
    pub fn record_usage(&mut self, model: &str, input: u64) {
        if input > 0 {
            self.append(json!({"type": "usage", "model": model, "input": input}));
            self.usage = Some((model.into(), input));
            // Called before the reply is pushed, so these are exactly the messages that were measured.
            self.usage_at = self.messages.len();
        }
    }

    /// Bytes of the whole conversation, and of only the messages added since the last measurement.
    /// Bytes rather than characters because that is what the endpoint tokenises, and the two differ by
    /// a factor of three or more once the text stops being English.
    pub fn message_bytes(&self) -> (u64, u64) {
        let size = |m: &Message| m.size() as u64;
        let total = self.messages.iter().map(size).sum();
        let new = self.messages.iter().skip(self.usage_at).map(size).sum();
        (total, new)
    }

    /// The endpoint's own count for this conversation, when it was taken on `model`; otherwise the model it
    /// was taken on, which makes the figure an estimate.
    pub fn anchor(&self, model: &str) -> (Option<u64>, Option<String>) {
        match &self.usage {
            Some((measured_on, n)) if measured_on == model => (Some(*n), None),
            Some((measured_on, _)) => (None, Some(measured_on.clone())),
            None => (None, None),
        }
    }

    pub fn replace(&mut self, messages: Vec<Message>) {
        self.append(json!({"type": "replace", "messages": messages}));
        self.messages = messages;
        self.usage = None;
        self.usage_at = 0;
    }

    /// Whether there is a session with this id.
    pub fn exists(id: &str) -> bool {
        valid_id(id) && dir().join(format!("{id}.jsonl")).is_file()
    }

    pub fn list() -> Vec<Summary> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir()) else { return out };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()).map(String::from) else { continue };
            if !valid_id(&id) { continue; }
            let mut branch = None;
            let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            let (mut cwd, mut title) = (String::new(), String::new());
            if let Ok(file) = File::open(&path) {
                for line in BufReader::new(file).lines().map_while(Result::ok).take(50) {
                    let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                    if v["type"] == "meta" {
                        branch = v["branch"].as_str().map(String::from);
                        title = v["app_title"].as_str().and_then(first_line).unwrap_or_default();
                        cwd = v["cwd"].as_str().unwrap_or_default().into();
                    } else if v["type"] == "message" && v["message"]["role"] == "user" {
                        if title.is_empty() {
                            title = v["message"]["content"].as_str().and_then(first_line).unwrap_or_default();
                        }
                        break;
                    }
                }
            }
            let title = custom_name(&id).unwrap_or_else(|| if title.is_empty() { id.clone() } else { title });
            out.push(Summary { id, cwd, title, branch, modified });
        }
        out.sort_by(|a, b| b.modified.cmp(&a.modified));
        out
    }

    /// The most recent session started in `cwd`.
    /// The one session whose title is exactly `name` (ignoring case), so `bla -r "my name"` needn't open the picker.
    /// Two with the same title are ambiguous, and then the picker decides.
    pub fn by_name(name: &str) -> Option<String> {
        let name = name.trim().to_lowercase();
        if name.is_empty() {
            return None;
        }
        let mut found = Session::list().into_iter().filter(|s| s.title.to_lowercase() == name);
        let first = found.next()?;
        found.next().is_none().then_some(first.id)
    }

    pub fn last_in(cwd: &Path) -> Option<String> {
        Session::list().into_iter().find(|s| Path::new(&s.cwd) == cwd).map(|s| s.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_keeps_the_log_id_and_last_active_session() {
        let cwd = util::test_home().join(util::random_hex(10));
        let mut a = Session::new(&cwd, "model");
        a.push(Message::user("Original question\nsecond line"));
        let mut b = Session::new(&cwd, "model");
        b.push(Message::user("Second session"));
        let older = SystemTime::now() - std::time::Duration::from_secs(60);
        a.file.as_ref().unwrap().set_modified(older).unwrap();
        let log = std::fs::read(&a.path).unwrap();
        let before = a.path.metadata().unwrap().modified().unwrap();
        a.rename("  日本語 🥔  ").unwrap();
        b.rename("日本語 🥔").unwrap();
        assert_eq!(Session::last_in(&cwd).as_deref(), Some(b.id.as_str()));
        assert_eq!(Session::open(&a.id).unwrap().title(), "日本語 🥔");
        assert_eq!(Session::list().iter().filter(|s| s.cwd == cwd.to_string_lossy() && s.title == "日本語 🥔").count(), 2);
        a.rename("Changed").unwrap();
        assert_eq!(std::fs::read(&a.path).unwrap(), log);
        assert_eq!(a.path.metadata().unwrap().modified().unwrap(), before);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(name_path(&a.id).metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        a.rename("--reset").unwrap();
        assert_eq!(a.title(), "Original question");
        assert_eq!(b.title(), "日本語 🥔");
    }

    #[test]
    fn the_last_prompt_size_survives_a_resume_and_ends_at_a_rewrite() {
        let mut s = Session::new(Path::new("/test"), "m");
        s.push(Message::user("x".repeat(400).as_str()));
        assert_eq!(s.message_bytes(), (400, 400), "nothing measured yet, so every byte is new");
        s.record_usage("m", 0);
        assert!(s.usage.is_none());
        s.record_usage("m", 4321);
        assert_eq!(Session::open(&s.id).unwrap().usage, Some(("m".into(), 4321)));
        // The measurement covered the message already there, so only what follows has to be estimated.
        assert_eq!(s.message_bytes(), (400, 0));
        s.push(Message::user("later"));
        assert_eq!(s.message_bytes(), (405, 5));
        assert_eq!(s.anchor("m"), (Some(4321), None));
        assert_eq!(s.anchor("other"), (None, Some("m".into())), "a measurement on another model is not an anchor");
        // The position survives a reload, so a resumed session does not re-estimate what was measured.
        let reopened = Session::open(&s.id).unwrap();
        assert_eq!(reopened.usage_at, 1);
        s.replace(vec![Message::user("summary")]);
        assert!(Session::open(&s.id).unwrap().usage.is_none());
    }

    #[test]
    fn a_unique_exact_name_finds_its_session() {
        let cwd = util::test_home().join(util::random_hex(10));
        let (mut a, mut b) = (Session::new(&cwd, "m"), Session::new(&cwd, "m"));
        a.push(Message::user("first"));
        b.push(Message::user("second"));
        let name = format!("Unique {}", util::random_hex(6));
        a.rename(&name).unwrap();
        assert_eq!(Session::by_name(&name.to_uppercase()).as_deref(), Some(a.id.as_str()));
        b.rename(&name).unwrap();
        assert_eq!(Session::by_name(&name), None);
        assert_eq!(Session::by_name("  "), None);
    }

    #[test]
    fn delete_removes_the_log_and_name_of_one_session_only() {
        let cwd = util::test_home().join(util::random_hex(10));
        let mut a = Session::new(&cwd, "m");
        a.push(Message::user("one"));
        let mut b = Session::new(&cwd, "m");
        b.push(Message::user("two"));
        a.rename("Named").unwrap();
        delete(&a.id).unwrap();
        assert!(!Session::exists(&a.id) && !name_path(&a.id).exists());
        assert!(Session::exists(&b.id));
        assert!(delete(&a.id).is_err() && delete("../x").is_err());
    }

    #[test]
    fn new_sessions_can_be_named_before_an_answer() {
        let mut s = Session::new(Path::new("/test"), "m");
        for bad in [" ", "line\nbreak", "bad\x1b[0m", &"x".repeat(121)] {
            assert!(s.rename(bad).is_err());
        }
        assert!(!s.path.exists());
        assert!(rename("../other", "name").is_err());
        s.rename("Work").unwrap();
        assert_eq!(Session::open(&s.id).unwrap().title(), "Work");
        s.push(Message::user("question"));
        s.replace(vec![Message::user("summary")]);
        assert_eq!(Session::open(&s.id).unwrap().title(), "Work");
    }

    #[test]
    fn legacy_logs_and_imported_titles_need_no_migration() {
        let mut s = Session::new(Path::new("/test"), "m");
        std::fs::create_dir_all(dir()).unwrap();
        let log = r#"{"type":"meta","cwd":"/test","model":"m"}
{"type":"message","message":{"role":"user","content":"Legacy question"}}
"#;
        crate::secret::write_private(&s.path, log.as_bytes()).unwrap();
        let old = Session::list().into_iter().find(|row| row.id == s.id).unwrap();
        assert_eq!(old.title, "Legacy question");
        assert_eq!(old.branch, None);
        s.rename("Named later").unwrap();
        assert_eq!(std::fs::read_to_string(&s.path).unwrap(), log);
        let mut imported = Session::new(Path::new("/test"), "m");
        imported.app_title = Some("From Mac".into());
        imported.push(Message::user("First message"));
        imported.rename("Local").unwrap();
        imported.rename("--reset").unwrap();
        assert_eq!(Session::open(&imported.id).unwrap().title(), "From Mac");
    }

    #[test]
    fn round_trips_and_replaces() {
        let mut s = Session::new(Path::new("/tmp/project"), "m");
        s.push(Message::user("hello"));
        s.push(Message { role: "assistant".into(), content: "hi".into(), reasoning: "thinking".into(), ..Default::default() });
        s.replace(vec![Message::user("summary")]);
        s.push(Message { role: "assistant".into(), tool_calls: vec![crate::llm::ToolCall { id: "c9".into(), name: "bash".into(), arguments: "{}".into() }], ..Default::default() });
        s.push(Message::user("again"));
        let back = Session::open(&s.id).unwrap();
        assert_eq!(back.cwd, PathBuf::from("/tmp/project"));
        // The unanswered call got its answer right after the call.
        assert_eq!(back.messages.len(), 4);
        assert_eq!(back.messages[0], Message::user("summary"));
        assert_eq!(back.messages[2].tool_call_id.as_deref(), Some("c9"));
        assert_eq!(back.messages[3], Message::user("again"));
        assert!(Session::open("../etc/passwd").is_err());
    }
}
