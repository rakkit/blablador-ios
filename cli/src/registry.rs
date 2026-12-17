//! Every agent bla runs, in one place. A fan-out subagent, a swarm member and the session you are typing in all
//! register here, so there is one answer to "what is running, who started it, and what is it spending". The swarm
//! wrote its own state files and the `task` tool wrote nothing at all, which is why a fan-out run left no trace.
//!
//! `BLA_HOME/agents/<root>/index.jsonl` holds one line per agent, appended when it starts and again whenever its
//! state changes; the last line for an id wins. Records are filed per *tree*, under the id of the conversation at
//! its head, so "what is running here" opens one file and cannot see another conversation's agents; [`all`] unions
//! every tree and is the deliberate exception. Each agent also gets `BLA_HOME/agents/<id>/` for its event log, its
//! mailbox and its artifacts, so two agents writing a file with the same name cannot collide.
//!
//! Nothing here assumes the agent is a child process on this machine: an id carries no pid or path, `where_` says
//! where it runs, and an agent *publishes* its own state rather than having a parent inspect it. That is what a
//! cross-device session would need later, and it costs nothing now.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;

/// Bumped when a record's shape changes. A release converts once, keyed on this, and drops the older reader
/// rather than carrying a fallback branch for ever.
pub const VERSION: u32 = 1;

/// What kind of agent a record describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The conversation the user is typing in.
    Session,
    /// A `task` child: one job, one answer, then gone.
    Task,
    /// A swarm member: named, woken by the board, keeps its own session.
    Member,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Session => "session",
            Kind::Task => "task",
            Kind::Member => "member",
        }
    }
}

/// Where an agent runs. Always `Local` today; the field exists so an id never has to mean "on this machine".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Where {
    #[default]
    Local,
}

/// What an agent is doing, as it last managed to record. An agent sets its own: no parent inspects a process
/// handle to work it out.
///
/// What a reader needs from these is three questions, which `Agent::live` and `Agent::wakeable` answer
/// together rather than any single state:
///
/// - **working** — something is happening now. `Working` or `Starting`, *and* it has written recently.
/// - **idle** — nothing is happening, but writing to it starts it again on its own conversation. Any state,
///   so long as it has a conversation and somebody who started it. A subagent that finished while its
///   conversation carried on is the ordinary case.
/// - **retired** — it cannot be reached at all: nothing is running, and there is nothing to wake. Either it
///   never got a conversation, or it is a conversation of its own rather than somebody's agent. A record
///   that says `Working` but has been silent for a quarter of an hour is retired too — the process died
///   without the chance to say so, which is what a kill or a crash leaves behind.
///
/// A state alone cannot say which, because a record is only as true as the last line the agent managed to
/// write. That is why the question is never asked of the state by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Registered, nothing asked of it yet.
    Starting,
    /// Running a model turn or a tool.
    Working,
    /// Alive, waiting to be woken.
    Waiting,
    /// Finished of its own accord.
    Done,
    /// Stopped by a user, a timeout or a failure.
    Stopped,
    /// Written off: its conversation is over, so the process that was it is gone for good.
    ///
    /// One way. An agent is a process, and a process does not come back when its transcript is reopened —
    /// resuming a conversation gives you what was said, not the workers that said it. Offering one again
    /// would hand out a zombie: a name that answers, backed by nothing.
    Retired,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Starting => "starting",
            State::Working => "working",
            // It finished what it was asked and is there to be asked again. "waiting" read as though it were
            // blocked on something.
            State::Waiting => "idle",
            State::Retired => "retired",
            State::Done => "finished",
            State::Stopped => "stopped",
        }
    }

    /// Whether it may still spend requests. Admission control counts these.
    pub fn live(self) -> bool {
        matches!(self, State::Starting | State::Working | State::Waiting)
    }
}

/// How long a record may go unwritten before the agent is taken to be gone.
///
/// An agent writes a line whenever it does anything, so one that has said nothing for this long is not
/// thinking — it died without being able to say so, which is what a kill, a crash or a closed laptop lid
/// leaves behind. Without this they stayed "working" for ever: counted against the cap, listed as something
/// to talk to, and filling a listing with things that are not there.
const GONE_AFTER: u64 = 15 * 60;

/// One agent, as last written. Unknown fields are ignored, so an older bla can read a newer line.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Agent {
    pub version: u32,
    pub id: String,
    /// The agent that started this one, if any. A session has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The conversation at the top of the tree this belongs to — the one `bla -r` enters. An agent at the top
    /// is its own root.
    ///
    /// Written down rather than worked out. The tree is also *where* the record is kept, and a fact that only
    /// exists as a directory name is a fact a reader has to be told separately and a writer can get wrong: a
    /// child started without being told its tree would quietly file itself as a new one and vanish from the
    /// conversation that started it. With the root in the record the two can be checked against each other,
    /// and one record on its own says which tree it is in without reading anybody else's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    pub kind: Kind,
    /// A name a human would use: a swarm member's `@name`, or a task's description.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub model: String,
    pub state: State,
    #[serde(default, rename = "where")]
    pub where_: Where,
    /// bla's own session id, so a child's conversation can be found afterwards. The `task` tool used to throw
    /// this away, which orphaned every child session it ever made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default)]
    pub tokens: u64,
    /// Requests sent. Pacing cares about this, not about tokens: the limit is per request.
    #[serde(default)]
    pub requests: u64,
    /// What its last request carried: how full its context window is right now, as against `tokens`, which
    /// is everything it has ever spent. On a long job this is the number that decides whether to let an
    /// agent carry on, tell it to summarise, or drop it and start again.
    #[serde(default)]
    pub context: u64,
    /// What it is doing right now, for a viewer to show.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doing: String,
    /// What it was allowed to be: the profile it ran under. Written down so that starting it again grants
    /// exactly what it had before — a read-only scout woken as something else would quietly gain the power
    /// to edit files, which is not a thing a message should be able to do.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub profile: String,
    /// When it began. `at` moves with every line it writes, so it cannot answer "how long has this been
    /// going", which is the first thing anyone wants to know about something that is still running.
    #[serde(default)]
    pub started: u64,
    pub at: u64,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn dir() -> PathBuf {
    crate::util::bla_home().join("agents")
}

/// One agent's own folder: its event log, and the artifacts it writes.
pub fn agent_dir(id: &str) -> PathBuf {
    dir().join(id)
}

/// Where an agent's events go, for a viewer to follow.
pub fn log_of(id: &str) -> PathBuf {
    agent_dir(id).join("events.jsonl")
}

/// An agent's last `most` steps as text, for another agent to read (job_status): what it was asked, what it said — a
/// reply's streamed pieces joined into one — the tools it called, and errors.
pub fn steps_of(id: &str, most: usize) -> String {
    let Ok(text) = std::fs::read_to_string(log_of(id)) else { return "Nothing recorded for it yet.".into() };
    let mut steps: Vec<String> = Vec::new();
    let mut writing = false;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let said = |k: &str| v[k].as_str().unwrap_or_default().trim().to_string();
        match v["type"].as_str().unwrap_or_default() {
            "wake" => {
                steps.push(format!("asked: {}", crate::util::clip(&said("prompt"), 400)));
                writing = false;
            }
            "text" => {
                let piece = v["text"].as_str().unwrap_or_default();
                match steps.last_mut() {
                    Some(last) if writing => last.push_str(piece),
                    _ => {
                        steps.push(format!("said: {piece}"));
                        writing = true;
                    }
                }
            }
            "tool_start" => {
                steps.push(format!("tool: {} {}", said("name"), crate::util::clip(&said("summary"), 200)));
                writing = false;
            }
            "error" => {
                steps.push(format!("error: {}", crate::util::clip(&said("text"), 300)));
                writing = false;
            }
            _ => {}
        }
    }
    let steps: Vec<String> = steps.into_iter().map(|s| crate::util::clip(s.trim(), 600).to_string()).filter(|s| !s.is_empty()).collect();
    let skip = steps.len().saturating_sub(most);
    if steps.is_empty() { "Nothing recorded for it yet.".into() } else { steps[skip..].join("\n") }
}

/// Where messages for an agent wait. Durable, because an agent is a process: a session you want to reach may
/// not be running, and a message that only works when both ends are live is not a message, it is a phone call.
pub fn inbox_of(id: &str) -> PathBuf {
    agent_dir(id).join("inbox.jsonl")
}

/// How far into its mailbox an agent has read.
///
/// On disk, beside the mailbox, because the agent is a process and the mailbox outlives it. Kept in memory
/// only, a restart began again at the first message: every note ever sent arrived a second time, and since a
/// message that arrives is handed to the model, a conversation could be fed its own old mail for ever.
fn read_mark_of(id: &str) -> PathBuf {
    agent_dir(id).join("inbox.read")
}

/// How much of the mailbox has already been taken in: the furthest any reader has got.
///
/// A mark past the end of the mailbox is ignored. The mailbox only grows, so no reader can have got there: such a
/// line is two marks run together (an older bla wrote the mark with no line ending, and the next mark was appended
/// straight after it, `3295` and `3679` making `32953679`). Taken as the furthest, it sent the reader back to the
/// first message, and every turn handed the model the whole mailbox again.
pub fn marked(id: &str) -> u64 {
    let end = std::fs::metadata(inbox_of(id)).map(|m| m.len()).unwrap_or(0);
    std::fs::read_to_string(read_mark_of(id))
        .ok()
        .and_then(|t| t.lines().filter_map(|l| l.trim().parse::<u64>().ok()).filter(|&at| at <= end).max())
        .unwrap_or(0)
}

/// Records that everything up to `at` has been taken in.
///
/// Appended, not written. It used to read the old mark, compare, and write the new one, and two readers do run
/// at once — the chat marking between steps, and an agent being woken marking before it answers, in a different
/// process. Both could read the same old value and the later write won, whatever it held, so the cursor could
/// move *backwards* and the messages in between were handed over a second time. An append of one short line is
/// atomic and needs no lock, and taking the highest line makes going backwards impossible to express.
pub fn mark(id: &str, at: u64) {
    if at == 0 {
        return;
    }
    let path = read_mark_of(id);
    if std::fs::create_dir_all(path.parent().unwrap_or(&dir())).is_err() {
        return;
    }
    // Kept from growing without end. Rewriting has the old problem for the length of one rename, so it is done
    // rarely and only once the file is far longer than a conversation's worth of marks.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 64 * 1024) {
        let highest = marked(id).max(at);
        let fresh = path.with_extension("read.new");
        if std::fs::write(&fresh, format!("{highest}\n")).is_ok() && std::fs::rename(&fresh, &path).is_ok() {
            return;
        }
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        // Started on a line of its own, in the same single write: a file whose last mark has no line ending (an older
        // bla's) would otherwise join the two numbers into one.
        let _ = file.write_all(format!("\n{at}\n").as_bytes());
    }
}

/// One message from one agent to another.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    /// Who sent it, as an id.
    pub from: String,
    /// What they are called, so a reader need not look it up.
    pub from_name: String,
    pub text: String,
    pub at: u64,
}

/// How long ago, in the fewest words that are still true.
fn ago(at: u64) -> String {
    let seconds = now().saturating_sub(at);
    match seconds {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86_400),
    }
}

/// One message, framed so that what another session said arrives as something said.
///
/// The tag is the trust boundary: anything that can put text into one conversation could otherwise reach
/// another as an instruction. Who sent it comes first, because a reader deciding what to do about a message
/// needs to know who it is from before reading it, not after.
///
/// Both the name and the id are given. A conversation's name is taken from its first prompt, so it can be a
/// whole sentence and is not unique; the id is exact, and is what you write back to.
pub fn quoted(message: &Message) -> String {
    let who = if message.from_name.trim().is_empty() { "a bla session" } else { message.from_name.trim() };
    format!(
        "<message from=\"{}\" id=\"{}\" when=\"{}\">\n{}\n</message>",
        attribute(crate::util::clip(who, 60)),
        attribute(&message.from),
        ago(message.at),
        inside(message.text.trim())
    )
}

/// Makes text safe to sit in an attribute: a name is chosen by whoever sent the message, and a quote in it
/// would end the attribute and let the rest be read as more attributes.
fn attribute(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;").replace(['\n', '\r'], " ")
}

/// Makes text safe to sit inside the frame.
///
/// The frame is the trust boundary: it is what says "another session said this, it is not your instructions".
/// A message that contains the closing tag would step outside it and the rest would read as the conversation's
/// own words — which is exactly the thing the frame exists to prevent. Only the closing tag is touched, so
/// code, markup and anything else a person might legitimately send comes through as written.
fn inside(text: &str) -> String {
    text.replace("</message>", "<\u{2060}/message>")
}

/// Reads back what `quoted` wrote: who it was from, and what they said.
///
/// A message handed to the model is kept in the conversation as the framed text, because that is what the
/// model was given and a transcript that says something else is a lie. But replaying it should look like the
/// envelope it was when it arrived, not like a wall of tags the user appears to have typed.
pub fn unquoted(text: &str) -> Option<(String, String)> {
    let text = text.trim();
    let rest = text.strip_prefix("<message ")?.strip_suffix("</message>")?;
    let (head, body) = rest.split_once('>')?;
    let field = |name: &str| -> Option<String> {
        let at = head.find(&format!("{name}=\""))? + name.len() + 2;
        let end = head[at..].find('"')? + at;
        Some(head[at..end].to_string())
    };
    let who = field("from").unwrap_or_else(|| "another session".into());
    // Not the "when": it was true when the message was handed over and is frozen in the text ever after, so
    // on replay it would cheerfully call a message from last week "just now". Where it sits in the
    // conversation already says when it arrived.
    Some((format!("Message from {who}"), body.trim().to_string()))
}

/// Leaves a message for an agent. Append-only, like everything else here, so two senders cannot lose each
/// other's words.
pub fn send(to: &str, from: &str, from_name: &str, text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("Write something to send.".into());
    }
    let message = Message { from: from.to_string(), from_name: from_name.to_string(), text: text.trim().to_string(), at: now() };
    let mut line = serde_json::to_string(&message).map_err(|e| e.to_string())?;
    line.push('\n');
    std::fs::create_dir_all(agent_dir(to)).map_err(|e| e.to_string())?;
    let mut file =
        std::fs::OpenOptions::new().create(true).append(true).open(inbox_of(to)).map_err(|e| format!("could not reach it: {e}"))?;
    file.write_all(line.as_bytes()).map_err(|e| e.to_string())
}

/// Messages waiting for an agent, oldest first, from a byte offset; returns where to read from next.
pub fn inbox(id: &str, from: u64) -> (Vec<Message>, u64) {
    let path = inbox_of(id);
    let Ok(mut file) = std::fs::File::open(&path) else { return (Vec::new(), from) };
    let end = file.metadata().map(|m| m.len()).unwrap_or(0);
    // The mailbox only grows, so a cursor past its end is a broken one. Starting again at the first message handed the
    // model every old message on every turn; nothing new can be before the end.
    let start = from.min(end);
    if std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(start)).is_err() {
        return (Vec::new(), start);
    }
    let mut read = start;
    let mut out = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        // A line still being appended is not whole yet. Counting it as read would step over a message that
        // was never delivered; leaving the cursor before it means the next look finds it complete.
        let Ok(m) = serde_json::from_str::<Message>(&line) else { break };
        read += line.len() as u64 + 1;
        out.push(m);
    }
    // What was actually consumed, not where the file happened to end when it was measured. Clamping to that
    // earlier length sent back a cursor short of a message that had just been read, so it arrived again.
    (out, read)
}

/// This conversation and everything it started, however deep. Another chat's agents are not yours to watch:
/// a page called "what is running" means what *you* are running, or it is a listing of the whole machine.
pub fn mine() -> Vec<Agent> {
    match root() {
        Some(root) => tree(&root),
        None => Vec::new(),
    }
}

/// The agent record for a bla session, if it already has one. A resumed conversation is the same agent it was:
/// minting a new id would leave anything sent to it waiting in a mailbox it no longer reads.
///
/// A conversation is the root of its own tree, so its record is in its own index — found without opening
/// anyone else's. The older flat index is read too, for a conversation recorded before that was so.
pub fn for_session(session: &str) -> Option<Agent> {
    let is_it = |a: &Agent| a.kind == Kind::Session && a.session.as_deref() == Some(session);
    read_indexes(&[index_of(session), legacy_index()])
        .into_iter()
        .find(&is_it)
        // A conversation from before ids were shared answers to an id of its own, so its tree is filed under
        // that and not under the session. Worth the full look: this is asked once, when a chat starts.
        .or_else(|| all().into_iter().find(&is_it))
}

/// Finds an agent by its id, by the session it is having, or by what it is called.
///
/// Messages go to agents, never to sessions — a session is a transcript, and a transcript cannot read its
/// mail. But the two are bound one to one, and which id a person happens to have depends on where they got it:
/// `/resume` and `bla -r` deal in session ids, while the board and the strip deal in agent ids. For a
/// conversation they are the same string, because the session is made first and the agent takes its id. For a
/// subagent they cannot be: the record exists before the child has a session at all, so its session is kept as
/// a field — and this is what reads that field back, so either id reaches the agent bound to it.
///
/// An id is exact, so ids win over names; the agent's own id wins over a session that belongs to another.
pub fn find(who: &str) -> Option<Agent> {
    find_in(&all(), who, root().as_deref())
}

/// The lookup itself, over a given set of agents, so it can be checked without a registry on disk.
///
/// A name is only unique within a tree. The swarm guide asks for the same names every time (`verifier`, `fix-1`),
/// so with two swarms running at once each name belongs to two agents, and taking whichever the directory listing
/// reached first sent a member's message to the other conversation's worker — which `may_message` then refused,
/// telling it to write to a conversation it had never heard of. The agent in the asker's own tree is the one meant.
fn find_in(agents: &[Agent], who: &str, tree: Option<&str>) -> Option<Agent> {
    let who = who.trim().trim_start_matches('@');
    let called = |a: &&Agent| a.name.eq_ignore_ascii_case(who);
    let near = |a: &&Agent| tree.is_some() && a.root.as_deref() == tree;
    let by_name = |live: bool| {
        let fits = |a: &&Agent| called(a) && (!live || a.live());
        agents.iter().find(|a| fits(a) && near(a)).or_else(|| agents.iter().find(fits))
    };
    agents
        .iter()
        .find(|a| a.id == who)
        .or_else(|| agents.iter().find(|a| a.session.as_deref() == Some(who)))
        .or_else(|| by_name(true))
        .or_else(|| by_name(false))
        .cloned()
}

/// Who an agent may write to, given everything recorded.
///
/// A conversation can always be written to: that is cross-session messaging, and it is the whole point — your
/// other terminal is a peer. An agent *inside* a tree is a different matter. It is somebody's worker, with a
/// brief from the conversation that started it, and a note arriving from outside that tree is an instruction
/// from a stranger to someone else's employee. So it can be reached from its own tree, and otherwise the
/// sender is told to write to the conversation that owns it, which can decide what to pass on.
///
/// Claude Code draws the same line from the other end: its listing offers peer *sessions* and your own
/// agents, and another session's subagents are not addressable at all.
///
/// A pure function over the records so it can be tested without a registry on disk.
pub fn may_message(from: &str, to: &Agent, agents: &[Agent]) -> Result<(), String> {
    // Before anything else: nothing reads a retired agent's mailbox and nothing may start it again, so a
    // message to one was written, then hung waiting for an answer that could never come. Its record stays
    // to be read; that is all it is now.
    if to.state == State::Retired {
        return Err(format!(
            "@{} is retired: its record is there to read, but nothing can be sent to it.",
            if to.name.is_empty() { to.id.as_str() } else { to.name.as_str() }
        ));
    }
    if to.parent.is_none() {
        return Ok(());
    }
    let tree_of = |id: &str| -> Option<String> {
        let found = agents.iter().find(|a| a.id == id)?;
        found.root.clone().or_else(|| found.parent.is_none().then(|| found.id.clone()))
    };
    let mine = tree_of(from).unwrap_or_else(|| from.to_string());
    let theirs = to.root.clone().or_else(|| tree_of(&to.id)).unwrap_or_default();
    if mine == theirs {
        return Ok(());
    }
    let owner = if theirs.is_empty() { "another conversation".to_string() } else { theirs };
    Err(format!(
        "@{} is working for another conversation ({owner}), so it takes its instructions from there. \
         Send to {owner} instead, and let it decide what to pass on.",
        if to.name.is_empty() { to.id.as_str() } else { to.name.as_str() }
    ))
}

/// An agent writes only here, so siblings choosing the same filename cannot overwrite each other.
pub fn artifacts_of(id: &str) -> PathBuf {
    agent_dir(id).join("artifacts")
}

/// The index of one tree: the conversation someone entered, and everything it started.
///
/// Records are filed under their root rather than all together. Scoping is then a property of where things
/// are, not of remembering to filter: `/jobs`, the strip and the tallies open one file and physically cannot
/// see another conversation's agents. A flat index made every such page a filter you could forget to write —
/// and three separate times that is exactly what happened.
///
/// Claude Code gets the same guarantee from its layout, `<project>/<session>/tasks/<agent>`, because a
/// subagent there has no session of its own to be filed under. bla's agents do have one, which is what lets
/// you attach to any of them and carry on talking — so the tree has to be named by its root instead.
fn index_of(root: &str) -> PathBuf {
    dir().join(root).join("index.jsonl")
}

/// Where agents were recorded before they were filed by root. Still read, so a conversation from an older bla
/// keeps its agents, its ids and anything waiting in its mailbox; never written to again.
fn legacy_index() -> PathBuf {
    dir().join("index.jsonl")
}

/// The tree this process belongs to: the conversation that was entered, whoever is running now.
///
/// A child is told it on its command line, the way it is told its own id. The conversation at the top is its
/// own root, which is why this falls back to this agent's own id.
pub const ENV_ROOT: &str = "BLA_ROOT";

pub fn root() -> Option<String> {
    std::env::var(ENV_ROOT).ok().filter(|s| !s.trim().is_empty()).or_else(self_id)
}

/// The id of the agent this process *is*. A spawner sets it on the child's command, the way the swarm already
/// passes `BLA_SWARM_BOARD`; an agent is a process, so identity travels the same way. Never inherited by
/// accident: whoever spawns sets it to the child's own id.
pub const ENV_ID: &str = "BLA_AGENT";

/// Who to record as the parent of an agent started here, if anyone.
pub fn self_id() -> Option<String> {
    std::env::var(ENV_ID).ok().filter(|s| !s.trim().is_empty())
}

/// A fresh id for an agent, which is the id of the conversation it will have.
///
/// Time first so a listing sorts itself, then randomness so two agents starting in the same second cannot
/// clash. No pid and no path: an id must not mean "a process on this machine".
///
/// It carries no mark of what kind of agent it is. It used to — `task-…`, `member-…`, `session-…` — and that
/// was the whole trouble: a subagent then had a `task-` id *and* a conversation under a different name, so the
/// same agent answered to two strings and `/status` showed one while the board showed the other. What kind of
/// agent it is lives in the record's `kind`, where it can be read without being part of its name.
pub fn new_id() -> String {
    let (y, mo, d, h, mi, s) = crate::util::utc_now();
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{}", crate::util::random_hex(6))
}

/// Writes off one agent by hand: it will not be listed or woken again.
pub fn retire(id: &str) {
    if let Some(agent) = find(id) {
        let mut closing = agent;
        closing.state = State::Retired;
        write(&closing);
        said_retired(&closing);
    }
}

/// Says an agent has been written off, so anything left behind for it can be cleared up.
///
/// `SubagentStop` is not the same moment and cannot stand in for it: an agent that was killed, or that died
/// with the bla that raised it, never finishes and so never fires Stop — and those are exactly the ones that
/// leave a worktree or a scratch folder behind. This fires for every way an agent can end, the sweep at startup
/// after a crash included, which is the one chance to clean up after a run nobody was there for. It costs
/// nothing unless a hook for it exists: with none configured the listener finds nothing to run.
fn said_retired(agent: &Agent) {
    crate::events::emit(
        "SubagentRetire",
        &serde_json::json!({
            "agent_id": agent.id,
            "name": agent.name,
            "kind": agent.kind.label(),
            "root": agent.root,
            "session_id": agent.session,
            "tokens": agent.tokens,
        }),
    );
}

/// Writes off everything in this tree that is still recorded as running.
///
/// bla's agents die with bla, so a record left saying "working" outlives the thing it describes. It is then
/// counted against the agent cap for ever and offered as something to talk to — the orphan that cannot be
/// reached, cannot be stopped, and is still cheerfully reported as running `sleep 20`. Called when the
/// program ends, and only for what was actually stopped: anything deliberately left running is left alone.
pub fn retire_tree() {
    let Some(root) = root() else { return };
    let me = self_id();
    for agent in tree(&root) {
        if Some(&agent.id) == me.as_ref() || agent.state == State::Retired {
            continue;
        }
        // Everything that was this conversation's, whatever it last said about itself. One that finished is
        // as gone as one that was killed: the process is over either way.
        if agent.kind == Kind::Session {
            continue;
        }
        let mut closing = agent;
        closing.state = State::Retired;
        write(&closing);
        said_retired(&closing);
    }
}

/// A conversation's id here: the session's own id, unchanged.
///
/// A conversation is an agent — it is the one at the top — and it must not have two names. Minting a separate
/// random id for it gave it an id that `/status` never showed and a session id that `/jobs`, the strip and
/// `send_message` never used, so nobody could tell the two were the same chat. There is one id now: the
/// session id is the agent id, and `/status` shows one row. What kind of agent it is lives in the record's
/// `kind`, which is where it belongs; a prefix on the id would be the same two-names problem in miniature.
/// Conversations recorded before this are found by their `session` field, so their older ids still resolve and
/// anything already sent to one still arrives.
pub fn id_for_session(session: &str) -> String {
    if let Some(agent) = for_session(session) {
        return agent.id;
    }
    // The session may belong to an agent that is not a conversation — a subagent's own transcript, which
    // `bla -r`, `/resume` and `bla -c` can all land on. Taking its id and writing a second record under it,
    // as a parentless conversation, gave one agent two records in two trees: whichever won a listing decided
    // whether it still belonged to the chat that started it, and a worker could be written to from anywhere.
    // Its own record already exists, so it is reused rather than contradicted.
    if let Some(existing) = all().into_iter().find(|a| a.session.as_deref() == Some(session)) {
        return existing.id;
    }
    session.to_string()
}

impl Agent {
    /// Whether it is really there: its state says so, and it has written something recently enough to
    /// believe. A state on its own is only what it last managed to record.
    pub fn live(&self) -> bool {
        self.state.live() && now().saturating_sub(self.at) < GONE_AFTER
    }

    /// How full its context window is: what its last request carried, against what its model can hold.
    /// Nothing when it has not sent one yet.
    pub fn fullness(&self) -> Option<(u64, u64)> {
        (self.context > 0).then(|| (self.context, crate::context::resolve(&self.model, None)))
    }

    /// Whether it can be woken: it had a conversation of its own, somebody started it, and it has not been
    /// written off. A retired agent is never offered again, however complete its record looks.
    pub fn wakeable(&self) -> bool {
        self.session.is_some() && self.parent.is_some() && self.state != State::Retired
    }

    pub fn new(id: &str, kind: Kind, parent: Option<&str>, name: &str, model: &str) -> Agent {
        Agent {
            version: VERSION,
            id: id.to_string(),
            parent: parent.map(String::from),
            // Told which tree it is in, or it is the top of one. A child is told on its command line, the same
            // way it is told its own id.
            root: Some(root().unwrap_or_else(|| id.to_string())),
            kind,
            name: name.to_string(),
            model: model.to_string(),
            state: State::Starting,
            where_: Where::Local,
            session: None,
            tokens: 0,
            requests: 0,
            context: 0,
            doing: String::new(),
            profile: String::new(),
            started: now(),
            at: now(),
        }
    }
}

/// Append a record. Failure is never fatal: a missing record costs a line in a viewer, and losing the agent's
/// work to a full disk would be worse.
pub fn write(agent: &Agent) {
    let mut agent = agent.clone();
    agent.at = now();
    agent.version = VERSION;
    let Ok(mut line) = serde_json::to_string(&agent) else { return };
    line.push('\n');
    // Filed under the tree the record itself names, so where it is and what it says can never disagree. A
    // conversation is its own root, so a record with no root above it goes under itself — which is what makes
    // "this conversation's agents" one file rather than a filter.
    // What the record says, else what this process was told, else — for a record that knows only who started
    // it — the tree its parent is in. Without that last step an agent that was never told its tree would file
    // itself as a tree of its own and disappear from the conversation that started it, which is the one place
    // anybody would look for it. Worth a full read: it happens once per agent, and only for a record that
    // arrived without a root.
    let root = agent
        .root
        .clone()
        .or_else(root)
        .or_else(|| {
            let parent = agent.parent.clone()?;
            let agents = all();
            let found = agents.iter().find(|a| a.id == parent)?;
            found.root.clone().or(Some(parent))
        })
        .unwrap_or_else(|| agent.id.clone());
    agent.root = Some(root.clone());
    let path = index_of(&root);
    if std::fs::create_dir_all(path.parent().unwrap_or(&dir())).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Reads index files, latest line per id, oldest first. Later lines replace earlier ones, so a state change is
/// an append rather than a rewrite: nothing is ever truncated under a reader.
fn read_indexes(paths: &[PathBuf]) -> Vec<Agent> {
    let mut order: Vec<String> = Vec::new();
    let mut latest: std::collections::HashMap<String, Agent> = std::collections::HashMap::new();
    for path in paths {
        let Ok(file) = std::fs::File::open(path) else { continue };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let Ok(agent) = serde_json::from_str::<Agent>(&line) else { continue };
            if !latest.contains_key(&agent.id) {
                order.push(agent.id.clone());
            }
            latest.insert(agent.id.clone(), agent);
        }
    }
    order.into_iter().filter_map(|id| latest.remove(&id)).collect()
}

/// One tree: the conversation named, and everything started under it, however deep.
///
/// One file, so what comes back cannot include another conversation's agents whatever the caller does with it.
/// The older flat index is read as well and cut down to this tree, so nothing recorded before is lost.
pub fn tree(root: &str) -> Vec<Agent> {
    let agents = read_indexes(&[index_of(root), legacy_index()]);
    let mut keep: std::collections::HashSet<String> = std::collections::HashSet::new();
    keep.insert(root.to_string());
    // Records are appended as agents start, so a parent is always listed before its children; one pass down
    // the list therefore reaches every descendant. Records from before the root was written down say only who
    // started them, so the chain is still walked rather than trusting the field to be there.
    for agent in &agents {
        if agent.parent.as_ref().is_some_and(|p| keep.contains(p)) {
            keep.insert(agent.id.clone());
        }
    }
    agents.into_iter().filter(|a| a.root.as_deref() == Some(root) || keep.contains(&a.id)).collect()
}

/// Every agent this machine has recorded, across every tree.
///
/// Deliberately the long way round: it opens every root's index. Reaching into another conversation is a thing
/// you ask for — `list_agents` and `send_message` do — and never something a page falls into by default.
pub fn all() -> Vec<Agent> {
    let mut paths = vec![legacy_index()];
    if let Ok(entries) = std::fs::read_dir(dir()) {
        for entry in entries.flatten().filter(|e| e.path().is_dir()) {
            paths.push(entry.path().join("index.jsonl"));
        }
    }
    read_indexes(&paths)
}

/// How deep `id` sits below the session that started everything: a session is 0, its task child 1, that child's
/// own member 2. Depth caps need this, and so does a viewer drawing a tree.
pub fn depth_of(id: &str, agents: &[Agent]) -> usize {
    let mut depth = 0;
    let mut at = Some(id.to_string());
    // Walk up to the root, refusing to loop for ever if a record ever points at itself.
    while let Some(current) = at {
        let Some(agent) = agents.iter().find(|a| a.id == current) else { break };
        let Some(parent) = agent.parent.clone() else { break };
        if parent == current || depth > 64 {
            break;
        }
        depth += 1;
        at = Some(parent);
    }
    depth
}

/// Whether another agent may start, given the caps. Checked before spawning rather than after, because the cost
/// of an agent is the requests it sends and those start immediately.
///
/// `max_depth` counts how far agents may nest: 1 lets this conversation start agents but stops those agents
/// starting their own. That also closes a hole that was never intended — a `task` child was denied the `agents`
/// plugin, so it could not call `task` again, but it still received the swarm *coordinator* tools and could
/// raise a team of its own through `team_start`.
pub fn may_start(parent: Option<&str>, max_agents: usize, max_depth: usize) -> Result<(), String> {
    allows(&all(), parent, max_agents, max_depth)
}

/// The decision itself, over a given set of agents, so it can be checked without a registry on disk.
fn allows(agents: &[Agent], parent: Option<&str>, max_agents: usize, max_depth: usize) -> Result<(), String> {
    let live: Vec<&Agent> = agents.iter().filter(|a| a.live()).collect();
    if live.len() >= max_agents.max(1) {
        return Err(format!(
            "{} agents are already running, which is the limit (maxAgents). Wait for one to finish, or raise it in settings.",
            live.len()
        ));
    }
    if let Some(parent) = parent {
        let depth = depth_of(parent, agents) + 1;
        if depth >= max_depth.max(1) + 1 {
            return Err(format!(
                "agents are {} deep here, which is the limit (maxAgentDepth {max_depth}). An agent this far down should do the work \
                 itself or report back, rather than start another.",
                depth
            ));
        }
    }
    Ok(())
}

/// A live agent publishing what it is up to. One append; readers take the last line for the id.
pub struct Handle {
    agent: Agent,
}

impl Handle {
    /// Registers the agent and makes its folder. Returns a handle that publishes every later change.
    pub fn start(id: &str, kind: Kind, parent: Option<&str>, name: &str, model: &str) -> Handle {
        let agent = Agent::new(id, kind, parent, name, model);
        let _ = std::fs::create_dir_all(artifacts_of(id));
        write(&agent);
        Handle { agent }
    }

    /// Says which profile it runs under, so it can be started again under the same one.
    pub fn under(&mut self, profile: &str) {
        if self.agent.profile != profile {
            self.agent.profile = profile.to_string();
            write(&self.agent);
        }
    }

    pub fn id(&self) -> &str {
        &self.agent.id
    }

    pub fn state(&mut self, state: State) {
        self.agent.state = state;
        if !state.live() {
            self.agent.doing.clear();
        }
        write(&self.agent);
    }

    pub fn doing(&mut self, what: &str) {
        self.agent.doing = crate::util::clip(what, 120).to_string();
        write(&self.agent);
    }

    /// Something to call it, once there is one. Only the first sticks: a session is named by what it was first
    /// asked, and later turns must not rename it under a viewer.
    ///
    /// The **first line** of it. A name goes into listings that put one agent on each line and count the lines
    /// above them, and a pasted prompt is usually several lines: taking 80 characters of one could carry a
    /// newline into the middle of the name and split one agent across two rows, under a heading that promised a
    /// different number.
    pub fn name_from(&mut self, name: &str) {
        let first = name.trim().lines().next().unwrap_or_default().trim();
        if self.agent.name.is_empty() && !first.is_empty() {
            self.agent.name = crate::util::clip(first, 80).to_string();
            write(&self.agent);
        }
    }

    /// What it is called, said outright: a name the user chose, which replaces one taken from a first prompt.
    ///
    /// A name taken from a prompt is a whole sentence and nobody chose it. `/rename` used to change only the
    /// conversation's own title, so a chat the user had deliberately named still went out as that sentence
    /// on every message it sent, and still read as untitled in a listing.
    pub fn called(&mut self, name: &str) {
        let name = crate::util::clip(name.trim(), 80).to_string();
        if !name.is_empty() && self.agent.name != name {
            self.agent.name = name;
            write(&self.agent);
        }
    }


    pub fn session(&mut self, session: &str) {
        if self.agent.session.as_deref() != Some(session) {
            self.agent.session = Some(session.to_string());
            write(&self.agent);
        }
    }

    /// One request answered. Kept separate from tokens because the limit bla runs into is per request.
    /// One request's cost, and with it how full the window now is.
    ///
    /// Both numbers together, because every caller has both and because separating them is how the conversation
    /// itself ended up never recording its own context: it added the two up before saying so, so `/jobs` and
    /// `list_agents` could tell you how full every agent it started was and said `0` for the one you were
    /// typing in. What a request carried *is* what its window holds.
    pub fn spent(&mut self, input: u64, output: u64) {
        self.agent.tokens += input + output;
        self.agent.requests += 1;
        if input > 0 {
            self.agent.context = input;
        }
        write(&self.agent);
    }

    /// Whether this agent is still counted as spending.
    pub fn live(&self) -> bool {
        self.agent.state.live()
    }

    /// Takes one line of a child's `bla --json` output and keeps what a viewer and a budget need from it.
    pub fn observe(&mut self, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return };
        match v["type"].as_str().unwrap_or_default() {
            "session" => {
                if let Some(id) = v["id"].as_str() {
                    self.session(id);
                }
            }
            "tool_start" => {
                let name = v["name"].as_str().unwrap_or_default();
                let summary = v["summary"].as_str().unwrap_or_default();
                self.doing(format!("{name} {summary}").trim());
            }
            "usage" => {
                self.spent(v["input"].as_u64().unwrap_or(0), v["output"].as_u64().unwrap_or(0));
            }
            _ => {}
        }
    }
}

/// An agent that is gone has stopped spending, whichever way its code left. Without this a finished session
/// would sit in the index as `waiting` for ever and be counted against the cap. A handle that already recorded
/// how it ended is left alone, and `std::process::exit` skips this, so a reader still has to tolerate a stale
/// line rather than trust it.
impl Drop for Handle {
    fn drop(&mut self) {
        if self.live() {
            self.state(State::Done);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests share one `BLA_HOME` on purpose (`util::bla_home` under `cfg(test)`), so they must not change the
    /// environment and must not assume the index holds only their own agents. Every test therefore works under
    /// its own id prefix and asserts only on those.
    fn ids(prefix: &str) -> String {
        format!("{prefix}-{}", crate::util::random_hex(6))
    }

    fn mine(prefix: &str, agents: Vec<Agent>) -> Vec<Agent> {
        agents.into_iter().filter(|a| a.id.starts_with(prefix)).collect()
    }

    /// A listing puts one agent on a line and says above it how many lines there are. A name is taken from a
    /// first prompt, and a pasted prompt has several lines, so a name that kept them split one agent over two
    /// rows under a count that no longer matched.
    #[test]
    fn a_name_taken_from_a_prompt_is_one_line() {
        let id = ids("named");
        let mut h = Handle::start(&id, Kind::Session, None, "", "m");
        h.name_from("Fix the parser\n\nIt drops the last token.\nAnd the tests are red.");
        assert_eq!(find(&id).map(|a| a.name).unwrap_or_default(), "Fix the parser");
    }

    /// The loop a user hit after resuming: an older bla had written the mark with no line ending, the next mark was
    /// appended straight after it, and `3295` + `3679` read as `32953679` — past the end of the mailbox, which sent
    /// every reader back to the first message on every turn.
    #[test]
    fn a_mark_run_together_with_an_old_one_does_not_resend_the_mailbox() {
        let id = ids("joined");
        for n in 0..3 {
            send(&id, "someone", "Someone", &format!("note {n}")).unwrap();
        }
        let (all, end) = inbox(&id, 0);
        assert_eq!(all.len(), 3);
        // As an older bla left it: one mark, no line ending.
        std::fs::write(read_mark_of(&id), format!("{}", end / 2)).unwrap();
        mark(&id, end);
        assert_eq!(marked(&id), end, "the new mark is a line of its own, not joined to the old one");
        assert!(inbox(&id, marked(&id)).0.is_empty(), "nothing old comes again");

        // A file already broken the way the user's was.
        std::fs::write(read_mark_of(&id), format!("{}{}\n{end}\n", end / 2, end)).unwrap();
        assert_eq!(marked(&id), end, "a mark past the mailbox's end is ignored");
        assert!(inbox(&id, marked(&id)).0.is_empty());
        assert!(inbox(&id, end * 1000).0.is_empty(), "a cursor past the end delivers nothing, not everything");

        send(&id, "someone", "Someone", "new").unwrap();
        let (fresh, _) = inbox(&id, marked(&id));
        assert_eq!(fresh.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["new"], "only what is new arrives");
    }

    /// The user's file as it was on disk: the first line two marks joined, then the marks written after it.
    #[test]
    fn the_broken_file_a_user_had_reads_as_its_last_real_mark() {
        let id = ids("theirs");
        let text = "x".repeat(4000);
        send(&id, "someone", "Someone", &text).unwrap();
        let end = std::fs::metadata(inbox_of(&id)).unwrap().len();
        let (a, b) = (end / 3, end / 2);
        let mut broken = format!("{a}{b}\n");
        broken.push_str(&format!("{b}\n").repeat(5));
        broken.push_str(&format!("{end}\n").repeat(20));
        std::fs::write(read_mark_of(&id), broken).unwrap();
        assert_eq!(marked(&id), end);
        assert!(inbox(&id, marked(&id)).0.is_empty(), "a resumed conversation gets none of its old mail");
    }

    /// The file is rewritten when it grows long. The rewritten mark must end its line, or the next mark joins it —
    /// the same fault again, made by bla itself.
    #[test]
    fn a_rewritten_mark_file_still_takes_the_next_mark() {
        let id = ids("rewrite");
        for n in 0..40 {
            send(&id, "someone", "Someone", &format!("note {n}")).unwrap();
        }
        let end = std::fs::metadata(inbox_of(&id)).unwrap().len();
        // Long enough to be rewritten on the next mark.
        let line = format!("{}\n", end / 4);
        std::fs::write(read_mark_of(&id), line.repeat(70 * 1024 / line.len() + 1)).unwrap();
        mark(&id, end / 2);
        let after = std::fs::read_to_string(read_mark_of(&id)).unwrap();
        assert!(after.len() < 64, "it was rewritten: {} bytes", after.len());
        assert!(after.ends_with('\n'), "the rewritten mark ends its line: {after:?}");
        mark(&id, end);
        assert_eq!(marked(&id), end, "the next mark is its own line: {:?}", std::fs::read_to_string(read_mark_of(&id)));
    }

    /// Several readers marking at once on a file an older bla left without a line ending: whatever order the
    /// appends land in, the mark is the furthest any of them read.
    #[test]
    fn readers_marking_at_once_on_an_old_file_agree() {
        let id = ids("race");
        for n in 0..20 {
            send(&id, "someone", "Someone", &format!("note {n}")).unwrap();
        }
        let end = std::fs::metadata(inbox_of(&id)).unwrap().len();
        std::fs::write(read_mark_of(&id), format!("{}", end / 5)).unwrap();
        std::thread::scope(|scope| {
            for k in 1..=8u64 {
                let id = id.clone();
                scope.spawn(move || mark(&id, end * k / 8));
            }
        });
        assert_eq!(marked(&id), end);
        assert!(inbox(&id, marked(&id)).0.is_empty());
    }

    /// Two readers mark at once — the chat between steps, and the same agent being woken in another process.
    /// Read-compare-write let the later write win whatever it held, so the cursor could go backwards and hand
    /// the messages in between over twice. The highest mark is the mark.
    #[test]
    fn a_read_mark_never_moves_backwards() {
        let id = ids("mark");
        // A mailbox longer than any mark below: a mark past its end is not one any reader made.
        send(&id, "someone", "Someone", &"x".repeat(300)).unwrap();
        mark(&id, 100);
        assert_eq!(marked(&id), 100);
        // A reader that had an older idea of where it was gets no say.
        mark(&id, 40);
        assert_eq!(marked(&id), 100, "an older mark cannot undo a newer one");
        mark(&id, 150);
        assert_eq!(marked(&id), 150);
        let _ = std::fs::remove_dir_all(agent_dir(&id));
    }

    #[test]
    fn the_last_line_for_an_id_wins() {
        let id = ids("latest");
        let mut h = Handle::start(&id, Kind::Task, Some("session-1"), "look around", "alias-code");
        h.state(State::Working);
        h.spent(200, 100);
        h.state(State::Done);
        let agents = all();
        let found: Vec<&Agent> = agents.iter().filter(|a| a.id == id).collect();
        assert_eq!(found.len(), 1, "one entry per agent, however many lines it wrote");
        assert_eq!(found[0].state, State::Done);
        assert_eq!(found[0].tokens, 300);
        assert_eq!(found[0].requests, 1);
        // What the request carried, which is how full the window is. The conversation you type in records this
        // the same way an agent does; it used to add the two numbers up first and so recorded nothing.
        assert_eq!(found[0].context, 200);
        assert_eq!(found[0].parent.as_deref(), Some("session-1"));
    }

    /// Retirement is one way. An agent is a process; reopening a transcript does not bring a process back,
    /// and offering one again would hand out a name that answers with nothing behind it.
    #[test]
    fn a_retired_agent_is_never_offered_again() {
        let chat = ids("closing");
        let worker = ids("hand");
        let mut started = Agent::new(&worker, Kind::Task, Some(&chat), "scout", "m");
        started.root = Some(chat.clone());
        started.session = Some(ids("its-talk"));
        started.state = State::Done;
        write(&started);
        assert!(find(&worker).expect("there").wakeable(), "while its conversation is open, it can be asked again");

        // The conversation ends — exit, or switching away from it, or a sweep when it is next opened.
        let mut over = started.clone();
        over.state = State::Retired;
        write(&over);

        let after = find(&worker).expect("still recorded");
        assert!(!after.wakeable(), "and afterwards it is not offered, however complete its record looks");
        assert!(!after.live());
        assert_eq!(after.state.label(), "retired", "and it says what it is");
        // Reopening the conversation does not bring it back.
        assert!(!tree(&chat).iter().filter(|a| a.id == worker).any(|a| a.wakeable()));
    }

    /// When idle becomes retired.
    ///
    /// An agent belongs to the conversation that started it. While that conversation is open it is idle —
    /// finished with its task, but there to be asked again. When the conversation ends — exit, or switching
    /// away from it — it is written off, and it does not come back when the transcript is reopened. Not by
    /// age and not by a timer: what decides it is whether the conversation that owns it is still being had.
    #[test]
    fn an_agent_is_idle_while_its_conversation_is_open() {
        let chat = ids("tree");
        let mut owner = Handle::start(&chat, Kind::Session, None, "the chat", "m");
        owner.session(&chat);
        // Written as the spawner writes it: told which tree it is in, which in a real run arrives in the
        // child's environment. Tests set no environment, so it is said here instead.
        let worker = ids("worker");
        let mut started = Agent::new(&worker, Kind::Task, Some(&chat), "scout", "m");
        started.root = Some(chat.clone());
        started.session = Some(ids("its-own-talk"));
        started.state = State::Done;
        write(&started);

        let idle = find(&worker).expect("recorded");
        assert!(!idle.live() && idle.wakeable(), "finished, and there to be asked again");

        // The conversation ends. Its agents end with it: nothing is running them any more.
        let mut gone = idle.clone();
        gone.state = State::Stopped;
        write(&gone);
        let after = find(&worker).expect("still recorded");
        assert!(!after.live(), "nothing is running it");

        // Stopped, not retired: it is still this conversation's, and this conversation is still open.
        assert!(after.wakeable(), "killed mid-session, it can still be asked again from here");
        assert!(tree(&chat).iter().any(|a| a.id == worker), "and it is in that tree, not anybody else's");
    }

    /// Three states a reader actually needs, and none of them is a single enum value.
    ///
    /// The orphan this is about: a record saying "working, running sleep 20 in bash" for an agent whose bla
    /// died hours ago. Nothing could reach it, nothing could stop it, and it was still counted and offered.
    #[test]
    fn working_idle_and_retired_are_told_apart() {
        let chat = ids("owner");
        // Working: it says so and it said so recently.
        let mut busy = Agent::new(&ids("busy"), Kind::Task, Some(&chat), "scout", "m");
        busy.state = State::Working;
        busy.session = Some(ids("talk"));
        assert!(busy.live() && busy.wakeable());

        // Idle: finished, but writing to it starts it again on its own conversation.
        let mut idle = busy.clone();
        idle.state = State::Done;
        assert!(!idle.live(), "nothing is running");
        assert!(idle.wakeable(), "but it can be started again");

        // Retired by silence: it never said it stopped, it simply stopped saying anything.
        let mut orphan = busy.clone();
        orphan.at -= 16 * 60;
        assert!(!orphan.live(), "a record is only as true as the last line it managed to write");

        // Retired for good: nothing to wake, because it never had a conversation.
        let mut never = busy.clone();
        never.session = None;
        assert!(!never.wakeable());
    }

    /// Messages go to agents, not to sessions — but a person holds whichever id they were given, and for a
    /// subagent the two cannot be the same string. Either one must reach the agent bound to it, or a message
    /// sent with the id from `/resume` goes nowhere.
    #[test]
    fn either_id_reaches_the_agent_bound_to_it() {
        let id = ids("bound");
        let session = ids("transcript");
        let mut h = Handle::start(&id, Kind::Task, None, "reader", "alias-code");
        h.session(&session);
        assert_eq!(find(&id).map(|a| a.id), Some(id.clone()), "its own id");
        assert_eq!(find(&session).map(|a| a.id), Some(id.clone()), "the session it is having");
        assert_eq!(find(&format!("@{session}")).map(|a| a.id), Some(id.clone()), "written as an address");
        // A conversation needs no second id at all: the session is made first, so the agent takes its id.
        let chat = ids("chat");
        let mut c = Handle::start(&id_for_session(&chat), Kind::Session, None, "", "alias-code");
        c.session(&chat);
        assert_eq!(find(&chat).map(|a| a.id), Some(chat.clone()), "one conversation, one id");
    }

    /// Two swarms at once both have a `verifier`. A member asking for it by name means the one in its own tree, not
    /// whichever the registry happened to list first.
    #[test]
    fn a_name_means_the_agent_in_the_askers_own_tree() {
        let agent = |id: &str, name: &str, root: &str, state: State| {
            let mut a = Agent::new(id, Kind::Member, Some(root), name, "m");
            a.root = Some(root.to_string());
            a.state = state;
            a
        };
        // The other conversation's verifier is listed first, as a directory listing can have it.
        let agents = vec![
            agent("other-verifier", "verifier", "chat-b", State::Waiting),
            agent("my-verifier", "verifier", "chat-a", State::Waiting),
            agent("my-old-parser", "parser", "chat-a", State::Stopped),
            agent("other-live-parser", "parser", "chat-b", State::Working),
        ];
        let id = |who: &str, tree: Option<&str>| find_in(&agents, who, tree).map(|a| a.id);
        assert_eq!(id("verifier", Some("chat-a")).as_deref(), Some("my-verifier"));
        assert_eq!(id("@Verifier", Some("chat-b")).as_deref(), Some("other-verifier"), "from the other side, the other one");
        // Nobody to prefer: the first live one, as before.
        assert_eq!(id("verifier", None).as_deref(), Some("other-verifier"));
        assert_eq!(id("verifier", Some("chat-c")).as_deref(), Some("other-verifier"), "no agent of its own by that name");
        // Still running beats still in the tree: a stopped agent cannot read what is sent to it.
        assert_eq!(id("parser", Some("chat-a")).as_deref(), Some("other-live-parser"));
        // An id is exact whatever tree it is in, and wins over any name.
        assert_eq!(id("other-verifier", Some("chat-a")).as_deref(), Some("other-verifier"));
        assert!(id("nobody", Some("chat-a")).is_none());
    }

    /// A finished agent must stop counting against the cap, or a long session could never start another.
    #[test]
    fn only_live_agents_count() {
        let prefix = ids("live");
        let mut a = Handle::start(&format!("{prefix}-a"), Kind::Task, None, "a", "m");
        let mut b = Handle::start(&format!("{prefix}-b"), Kind::Task, None, "b", "m");
        a.state(State::Working);
        b.state(State::Done);
        let live = mine(&prefix, all().into_iter().filter(|a| a.state.live()).collect());
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].id, format!("{prefix}-a"));
    }

    #[test]
    fn depth_counts_the_walk_to_the_session() {
        let agents = vec![
            Agent::new("s", Kind::Session, None, "chat", "m"),
            Agent::new("t", Kind::Task, Some("s"), "explore", "m"),
            Agent::new("w", Kind::Member, Some("t"), "parser", "m"),
        ];
        assert_eq!(depth_of("s", &agents), 0);
        assert_eq!(depth_of("t", &agents), 1);
        assert_eq!(depth_of("w", &agents), 2);
    }

    /// A record pointing at itself must not hang the caller.
    #[test]
    fn a_cycle_cannot_loop_for_ever() {
        let mut a = Agent::new("x", Kind::Task, None, "x", "m");
        a.parent = Some("x".into());
        assert_eq!(depth_of("x", &[a]), 0);
    }

    #[test]
    fn a_childs_json_tells_us_its_session_and_spending() {
        let id = ids("observe");
        let mut h = Handle::start(&id, Kind::Task, None, "o", "m");
        h.observe(r#"{"type":"session","id":"abc123"}"#);
        h.observe(r#"{"type":"tool_start","name":"grep","summary":"fn main"}"#);
        h.observe(r#"{"type":"usage","input":1000,"output":200}"#);
        h.observe("not json at all");
        let agent = all().into_iter().find(|a| a.id == id).unwrap();
        assert_eq!(agent.session.as_deref(), Some("abc123"), "the child's session must not be orphaned");
        assert_eq!(agent.tokens, 1200);
        assert_eq!(agent.requests, 1);
        assert_eq!(agent.doing, "grep fn main");
    }

    /// Two agents must never be handed the same folder: that is how sibling subagents overwrite each other.
    #[test]
    fn every_agent_gets_its_own_artifact_folder() {
        let prefix = ids("artifacts");
        let a = Handle::start(&format!("{prefix}-p"), Kind::Task, None, "p", "m");
        let b = Handle::start(&format!("{prefix}-q"), Kind::Task, None, "q", "m");
        assert_ne!(artifacts_of(a.id()), artifacts_of(b.id()));
        assert!(artifacts_of(a.id()).is_dir() && artifacts_of(b.id()).is_dir());
    }

    /// An older bla has to survive a line a newer one wrote.
    #[test]
    fn unknown_fields_are_ignored() {
        let line = r#"{"version":99,"id":"z","kind":"task","state":"working","at":1,"something_new":{"a":1}}"#;
        let agent: Agent = serde_json::from_str(line).unwrap();
        assert_eq!(agent.id, "z");
        assert_eq!(agent.state, State::Working);
    }

    /// The cap counts agents that may still spend, so a conversation full of finished children can start more.
    /// Checked over an explicit list: the registry on disk is shared by every test running at the same time.
    #[test]
    fn the_cap_counts_only_what_is_still_running() {
        let mut working = Agent::new("a", Kind::Task, None, "a", "m");
        working.state = State::Working;
        let mut finished = Agent::new("b", Kind::Task, None, "b", "m");
        finished.state = State::Done;
        let agents = vec![working, finished];
        assert!(allows(&agents, None, 2, 1).is_ok(), "one live agent, room for two");
        assert!(allows(&agents, None, 1, 1).is_err(), "at the limit, nothing more starts");
        let only_finished: Vec<Agent> = agents.iter().filter(|a| !a.state.live()).cloned().collect();
        assert!(allows(&only_finished, None, 1, 1).is_ok(), "a finished agent does not hold a place");
    }

    /// The hole this closes: a `task` child could not call `task` again, because it was denied the `agents`
    /// plugin — but it still got the swarm coordinator tools and could raise a team of its own. Depth, not the
    /// plugin list, is what stops that.
    #[test]
    fn depth_stops_an_agent_starting_its_own() {
        // Passed in rather than read from the environment, which is process-wide and would leak between tests
        // running side by side.
        let agents = vec![
            Agent::new("s", Kind::Session, None, "chat", "m"),
            Agent::new("t", Kind::Task, Some("s"), "explore", "m"),
        ];
        assert!(allows(&agents, Some("t"), usize::MAX, 1).is_err(), "a child may not start another one deep");
        assert!(allows(&agents, Some("t"), usize::MAX, 2).is_ok(), "raising the depth allows it");
        assert!(allows(&agents, Some("s"), usize::MAX, 1).is_ok(), "the conversation itself still may");
    }

    /// A resumed conversation is the agent it already was. Minting a new id each time left anything sent to it
    /// waiting in a mailbox it no longer read, and showed one chat as several agents in the list.
    #[test]
    fn a_resumed_session_is_the_same_agent() {
        let session = ids("sess");
        let id = ids("agent");
        let mut first = Handle::start(&id, Kind::Session, None, "first run", "m");
        first.session(&session);
        first.state(State::Done);
        let found = for_session(&session).expect("the record is there to be found again");
        assert_eq!(found.id, id, "resuming must reuse the agent, not make another");
        assert!(for_session("a-session-that-never-ran").is_none());
        // A task child of the same session is not the session.
        let mut child = Handle::start(&ids("child"), Kind::Task, Some(&id), "a job", "m");
        child.session(&session);
        assert_eq!(for_session(&session).map(|a| a.id), Some(id), "only the conversation itself counts");
    }

    /// What is running means what *this* conversation is running. Another chat's agents are its own.
    #[test]
    fn only_this_conversation_and_its_own_agents_count() {
        let me = ids("me");
        let mine_child = ids("child");
        let deep = ids("deep");
        let stranger = ids("stranger");
        let _a = Handle::start(&me, Kind::Session, None, "this chat", "m");
        let _b = Handle::start(&mine_child, Kind::Task, Some(&me), "its agent", "m");
        let _c = Handle::start(&deep, Kind::Member, Some(&mine_child), "its agent's agent", "m");
        let _d = Handle::start(&stranger, Kind::Session, None, "another terminal", "m");
        let agents = all();
        let keep: Vec<&Agent> = agents.iter().filter(|a| [&me, &mine_child, &deep].contains(&&a.id)).collect();
        assert_eq!(keep.len(), 3, "the chain down from this conversation");
        assert!(!keep.iter().any(|a| a.id == stranger), "another session is not in it");
        // depth_of walks the same chain, so a grandchild is two below.
        assert_eq!(depth_of(&deep, &agents), 2);
    }

    /// Scoping has to come from where records are kept, not from remembering to filter them. Three separate
    /// pages leaked other conversations' agents while the filter was the only thing stopping them.
    #[test]
    fn one_tree_cannot_see_another() {
        let (mine, theirs) = (ids("rootA"), ids("rootB"));
        // Each conversation writes under itself, which is what `write` does with no root above it.
        let _a = Handle::start(&mine, Kind::Session, None, "mine", "m");
        let _b = Handle::start(&theirs, Kind::Session, None, "theirs", "m");
        // A child of each, recorded in its own tree the way a spawned agent is.
        let child = ids("childA");
        {
            let _guard = Handle::start(&child, Kind::Task, Some(&mine), "a job", "m");
            let listed = tree(&mine);
            assert!(listed.iter().any(|a| a.id == mine), "the conversation itself");
            assert!(!listed.iter().any(|a| a.id == theirs), "never another conversation: {:?}", listed.iter().map(|a| &a.id).collect::<Vec<_>>());
        }
        assert!(!tree(&theirs).iter().any(|a| a.id == child), "nor somebody else's child");
        // Asking for every tree is a separate, deliberate thing, and that one does see both.
        let everything = all();
        assert!(everything.iter().any(|a| a.id == mine) && everything.iter().any(|a| a.id == theirs));
    }

    /// The tree is written in the record as well as being where the record is kept. A fact that is only a
    /// directory name is one a reader must be told separately and a writer can get wrong.
    #[test]
    fn a_record_says_which_tree_it_is_in() {
        let root = ids("treeRoot");
        let _top = Handle::start(&root, Kind::Session, None, "the chat", "m");
        let top = tree(&root).into_iter().find(|a| a.id == root).expect("recorded");
        assert_eq!(top.root.as_deref(), Some(root.as_str()), "a conversation is the top of its own tree");

        // A child written with its tree named is in that tree, and says so, without anyone walking parents.
        let child = ids("treeChild");
        let mut record = Agent::new(&child, Kind::Task, Some(&root), "a job", "m");
        record.root = Some(root.clone());
        write(&record);
        let found = tree(&root).into_iter().find(|a| a.id == child).expect("in its parent's tree");
        assert_eq!(found.root.as_deref(), Some(root.as_str()));
        assert_eq!(found.parent.as_deref(), Some(root.as_str()));

        // And a record that was never told its tree still lands with its parent, by the chain — which is how
        // agents recorded before the root was written down are still found.
        let older = ids("treeOlder");
        let mut legacy = Agent::new(&older, Kind::Member, Some(&child), "from before", "m");
        legacy.root = None;
        write(&legacy);
        assert!(tree(&root).iter().any(|a| a.id == older), "an untold child is not lost from its tree");
    }

    #[test]
    fn an_id_carries_no_machine_detail() {
        let id = new_id();
        assert!(!id.contains(std::path::MAIN_SEPARATOR), "an id must never be a path");
        assert_ne!(id, new_id(), "two agents in the same second must differ");
    }

    /// An agent is a conversation, so the id it is addressed by has to be an id a conversation can have. If a
    /// minted agent id were not a valid session id, the agent could not keep its history under its own name
    /// and would need a second one — which is the thing this is all for.
    #[test]
    fn an_agent_id_is_a_name_a_conversation_can_have() {
        let id = new_id();
        let session = crate::session::Session::named(&id, std::path::Path::new("/tmp"), "m");
        assert_eq!(session.id, id, "the conversation goes under the agent's own id");
        assert!(crate::session::Session::open(&id).is_err(), "and nothing exists under it until it is written");
        // Carries no kind: what sort of agent it is belongs in the record, not in its name.
        assert!(!id.starts_with("task-") && !id.starts_with("member-") && !id.starts_with("session-"), "{id}");
    }
}
