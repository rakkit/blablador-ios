//! Every agent bla runs, in one place. A fan-out subagent, a swarm member and the session you are typing in all
//! register here, so there is one answer to "what is running, who started it, and what is it spending". The swarm
//! wrote its own state files and the `task` tool wrote nothing at all, which is why a fan-out run left no trace.
//!
//! `BLA_HOME/agents/index.jsonl` holds one line per agent, appended when it starts and again whenever its state
//! changes; the last line for an id wins. Each agent also gets `BLA_HOME/agents/<id>/` for its event log and its
//! artifacts, so two agents writing a file with the same name cannot collide.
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

/// What an agent is doing. An agent sets its own: no parent inspects a process handle to work it out.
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
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Starting => "starting",
            State::Working => "working",
            State::Waiting => "waiting",
            State::Done => "done",
            State::Stopped => "stopped",
        }
    }

    /// Whether it may still spend requests. Admission control counts these.
    pub fn live(self) -> bool {
        matches!(self, State::Starting | State::Working | State::Waiting)
    }
}

/// One agent, as last written. Unknown fields are ignored, so an older bla can read a newer line.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Agent {
    pub version: u32,
    pub id: String,
    /// The agent that started this one, if any. A session has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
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
    /// What it is doing right now, for a viewer to show.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doing: String,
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

/// An agent writes only here, so siblings choosing the same filename cannot overwrite each other.
pub fn artifacts_of(id: &str) -> PathBuf {
    agent_dir(id).join("artifacts")
}

fn index() -> PathBuf {
    dir().join("index.jsonl")
}

/// The id of the agent this process *is*. A spawner sets it on the child's command, the way the swarm already
/// passes `BLA_SWARM_BOARD`; an agent is a process, so identity travels the same way. Never inherited by
/// accident: whoever spawns sets it to the child's own id.
pub const ENV_ID: &str = "BLA_AGENT";

/// Who to record as the parent of an agent started here, if anyone.
pub fn self_id() -> Option<String> {
    std::env::var(ENV_ID).ok().filter(|s| !s.trim().is_empty())
}

/// A fresh id. Time first so a listing sorts itself, then randomness so two agents starting in the same second
/// cannot clash. No pid and no path: an id must not mean "a process on this machine".
pub fn new_id(kind: Kind) -> String {
    let (y, mo, d, h, mi, s) = crate::util::utc_now();
    format!("{}-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{}", kind.label(), crate::util::random_hex(4))
}

impl Agent {
    pub fn new(id: &str, kind: Kind, parent: Option<&str>, name: &str, model: &str) -> Agent {
        Agent {
            version: VERSION,
            id: id.to_string(),
            parent: parent.map(String::from),
            kind,
            name: name.to_string(),
            model: model.to_string(),
            state: State::Starting,
            where_: Where::Local,
            session: None,
            tokens: 0,
            requests: 0,
            doing: String::new(),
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
    if std::fs::create_dir_all(dir()).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(index()) {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Every agent, latest line per id, oldest first. Later lines replace earlier ones, so a state change is an
/// append rather than a rewrite: nothing is ever truncated under a reader.
pub fn all() -> Vec<Agent> {
    let Ok(file) = std::fs::File::open(index()) else { return Vec::new() };
    let mut order: Vec<String> = Vec::new();
    let mut latest: std::collections::HashMap<String, Agent> = std::collections::HashMap::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(agent) = serde_json::from_str::<Agent>(&line) else { continue };
        if !latest.contains_key(&agent.id) {
            order.push(agent.id.clone());
        }
        latest.insert(agent.id.clone(), agent);
    }
    order.into_iter().filter_map(|id| latest.remove(&id)).collect()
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
/// raise a team of its own through `swarm_add`.
pub fn may_start(parent: Option<&str>, max_agents: usize, max_depth: usize) -> Result<(), String> {
    allows(&all(), parent, max_agents, max_depth)
}

/// The decision itself, over a given set of agents, so it can be checked without a registry on disk.
fn allows(agents: &[Agent], parent: Option<&str>, max_agents: usize, max_depth: usize) -> Result<(), String> {
    let live: Vec<&Agent> = agents.iter().filter(|a| a.state.live()).collect();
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
    pub fn name_from(&mut self, name: &str) {
        if self.agent.name.is_empty() && !name.trim().is_empty() {
            self.agent.name = crate::util::clip(name.trim(), 80).to_string();
            write(&self.agent);
        }
    }

    /// The model it is really on, after a fallback.
    pub fn model(&mut self, model: &str) {
        if self.agent.model != model {
            self.agent.model = model.to_string();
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
    pub fn spent(&mut self, tokens: u64) {
        self.agent.tokens += tokens;
        self.agent.requests += 1;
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
                let total = v["input"].as_u64().unwrap_or(0) + v["output"].as_u64().unwrap_or(0);
                self.spent(total);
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

    #[test]
    fn the_last_line_for_an_id_wins() {
        let id = ids("latest");
        let mut h = Handle::start(&id, Kind::Task, Some("session-1"), "look around", "alias-code");
        h.state(State::Working);
        h.spent(300);
        h.state(State::Done);
        let agents = all();
        let found: Vec<&Agent> = agents.iter().filter(|a| a.id == id).collect();
        assert_eq!(found.len(), 1, "one entry per agent, however many lines it wrote");
        assert_eq!(found[0].state, State::Done);
        assert_eq!(found[0].tokens, 300);
        assert_eq!(found[0].requests, 1);
        assert_eq!(found[0].parent.as_deref(), Some("session-1"));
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

    #[test]
    fn an_id_carries_no_machine_detail() {
        let id = new_id(Kind::Member);
        assert!(id.starts_with("member-"));
        assert!(!id.contains(std::path::MAIN_SEPARATOR), "an id must never be a path");
        assert_ne!(id, new_id(Kind::Member), "two agents in the same second must differ");
    }
}
