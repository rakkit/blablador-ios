//! Teams on a board, and the agent tool.
//!
//! A team (`crate::team`) runs as its own process: a planner, units, a check on each, all scheduled by the engine.
//! This plugin is what the conversation and the team's agents see of it:
//!
//! - the conversation: the main agent starts a team with `team_start`, which works only after the user typed `/swarm`
//!   (a built-in skill, run by the skills plugin). A team is a job: /jobs shows it, `k` stops it, `bash_output` reads
//!   its plan and board. `/agents` lists the agent types, and the `agent` tool starts one helper, as before.
//! - a team's agents (`BLA_SWARM_BOARD` and `BLA_SWARM_MEMBER` set): `board_post`, `board_ask` and `board_read` on the
//!   team's board, `~/.bla/work/team/<id>/board.jsonl`, one post per line. In a team with no planner (a strict
//!   recipe) there is no `board_ask`, a post to `@planner` is refused, and nothing an agent is told names a planner. An
//!   independent unit has none of these: its type loses them (`agent_type::for_unit`), and no post reaches it.
//!
//! The board is public: the whole team and the user see every post. `@unit` (or `@planner`) in a post also delivers
//! it to that agent's mailbox, which a running agent reads between steps; `@group` and `@all` reach several. A post
//! carries evidence a program can check — a `file:line` that exists, an artifact that exists, a check the team
//! recorded — or is a handoff or a question to the planner: Hugging Face's matched comparison put a free-for-all
//! board at 0.369 and one that forwarded only facts at 0.959.
//!
//! What this file no longer has, and why: a coordinator model briefing named members and judging their posts, members
//! woken by reading the board twice a second, a verifier's "accepted" as the definition of done, and `/swarm tell`.
//! A program now schedules, a check now decides, delivery goes through mailboxes, and typing in an agent's view
//! reaches it like any other message.

use crate::plugin::{CommandResult, CommandSpec, Ctx, Kind, Plugin, Session, Tool, ToolCtx, ToolOutput};
use crate::llm::Message;
use crate::plugins::permissions::{Mode, Permissions};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const ENV_BOARD: &str = "BLA_SWARM_BOARD";
pub const ENV_NAME: &str = "BLA_SWARM_MEMBER";
/// The longest a post written *by a model* may be. Generous enough for a real report — a paragraph or two, a
/// path, a stack trace — and short enough that nobody pastes a file into everyone else's context.
///
/// Checked in the tools rather than in [`Board::post`], which is also how a member is handed its brief and how
/// the swarm records what it did to itself. Capping the primitive capped those too, so a coordinator with a
/// long brief for a worker could not create the worker at all.
const MAX_POST: usize = 2000;

/// Refuses a post that is the work rather than a message about it.
///
/// A board post lands in the context of every member it names and wakes each of them to read it. Unbounded,
/// members pasted whole files into it. Hugging Face measured this exact shape: a blackboard of free prose
/// scored *below* four independent attempts at the same token budget, while passing facts and keeping the talk
/// short beat them — and they capped a message at a handful of tokens to make the point structural rather than
/// advisory. `artifact_write` is where something long goes; the post carries its path.
pub(crate) fn within_a_post(text: &str) -> Result<(), String> {
    let length = text.chars().count();
    if length > MAX_POST {
        return Err(format!(
            "That post is {length} characters and the board takes {MAX_POST}. A post is a message, not the work: \
             write the long part with artifact_write and post the path, or say the short version."
        ));
    }
    Ok(())
}
/// Blablador's models and what each is for, so every member runs on the one its job needs.
pub const MODELS: &[(&str, &str)] = &[
    ("alias-code", "writing and fixing code: the default for workers that edit or build"),
    ("alias-fast", "tiny, single-step jobs only (list files, one lookup); it loops on anything longer, research included"),
    ("alias-large", "careful reasoning and review: the default for verifiers, so they don't share the workers' blind spots"),
    ("alias-huge", "the hardest pieces only (design, subtle bugs, races): the strongest and the slowest"),
    (blablador_models::DEFAULT_MODEL, "the default: research, long documents and broad reading, writing, and general work"),
];

/// The models a member tries in order: the one asked for (deepseek at HZDR when none is), then the aliases that
/// suit its job, so a model that is down or out of quota hands the work on instead of stopping it.
pub fn models_for(name: &str, mode: &str, asked: Option<&str>) -> Vec<String> {
    let by_role: &[&str] = if name == "verifier" || group(name) == Some("verifier") {
        &["alias-large", "alias-huge", "alias-code", "alias-fast"]
    } else if mode == "plan" {
        &["alias-large", "alias-code", "alias-huge", "alias-fast"]
    } else {
        &["alias-code", "alias-large", "alias-huge", "alias-fast"]
    };
    let mut chain = vec![asked.unwrap_or(blablador_models::DEFAULT_MODEL).to_string()];
    if asked.is_some() {
        chain.push(blablador_models::DEFAULT_MODEL.to_string());
    }
    for m in by_role {
        if !chain.iter().any(|c| c == m) {
            chain.push(m.to_string());
        }
    }
    chain.dedup();
    chain
}

const MEMBER_GUIDE: &str = "You are an agent of a team working on one task. The team's board is public: the planner, every \
other agent and the user read it. Post with board_post: facts other units need, each with its evidence (a file and line as \
path:line, an artifact path, or a check the team recorded); a question to @planner; or, at the end, your handoff. Anything \
else is refused, so do not chat. Use @unit names to reach the agents doing those units, @planner for the planner. If you cannot \
get on without an answer, ask the planner with board_ask and wait; never wait for another worker. Long results go to a file \
with artifact_write, and the post carries the path.";

/// The same for a team with no planner: nobody answers questions, so it names nobody to ask.
const MEMBER_GUIDE_NO_PLANNER: &str = "You are an agent of a team working on one task. The team's board is public: every other \
agent and the user read it. Post with board_post: facts other units need, each with its evidence (a file and line as \
path:line, an artifact path, or a check the team recorded), or, at the end, your handoff. Anything else is refused, so do not \
chat. Use @unit names to reach the agents doing those units. Nobody on this team answers questions: when something is \
unclear, take the safer reading, say so in your handoff, and never wait for another agent. Long results go to a file with \
artifact_write, and the post carries the path.";

/// What an agent of a team is told about its board.
fn member_guide(has_planner: bool) -> &'static str {
    if has_planner { MEMBER_GUIDE } else { MEMBER_GUIDE_NO_PLANNER }
}

/// Whether the team whose board is in `dir` has a planner: every team but a recipe's with `"planner": false`.
pub fn has_planner(dir: &Path) -> bool {
    crate::team::load(dir).spec.as_ref().is_none_or(|s| s.has_planner())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Post {
    /// What to call it when showing it. Taken from `seq`, not from the line's position, so a board with an
    /// unreadable line in it does not rename everything after that line.
    #[serde(skip)]
    pub n: usize,
    /// The sender's own count of its posts, assigned when written. Absent on a board written before this.
    #[serde(default)]
    pub seq: u64,
    /// The post this one answers, as `@name#seq`. What turns a board of announcements into a conversation:
    /// without it, an agent that needs something from another has no way to wait for the answer and every
    /// dependency has to go back through the coordinator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// A verifier's judgement: `accepted` or `rejected`. What makes a verifier a rule rather than a request —
    /// the coordinator was told in its prompt to add one, and nothing happened if it never did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    pub from: String,
    pub to: Vec<String>,
    pub text: String,
    pub time: u64,
    /// The user's word to one member, not shown on the board.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    /// For a team's board: an HMAC of the post with the team's secret, which only the team's own process and its planner
    /// hold. Workers can append to the board file, so a post that says it is the planner's or bla's is only taken as
    /// such when it is signed (`Post::signed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
}

/// HMAC-SHA256 (RFC 2104) of `msg` with `key`, as hex.
pub fn hmac_sha256_hex(key: &[u8], msg: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut k = if key.len() > BLOCK { Sha256::digest(key).to_vec() } else { key.to_vec() };
    k.resize(BLOCK, 0);
    let pad = |b: u8| k.iter().map(|x| x ^ b).collect::<Vec<u8>>();
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(msg).finalize();
    Sha256::new().chain_update(pad(0x5c)).chain_update(inner).finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// What a post's signature covers: everything it says, and who and when.
fn signature(key: &str, p: &Post) -> String {
    let body = serde_json::json!([p.seq, p.from, p.to, p.text, p.time, p.private, p.about, p.verdict]).to_string();
    hmac_sha256_hex(key.as_bytes(), body.as_bytes())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `fix-3` is in the group `fix`.
pub fn group(name: &str) -> Option<&str> {
    let (base, n) = name.rsplit_once('-')?;
    (!base.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(base)
}


impl Post {
    /// Whether the team's secret `key` signed it: bla or the planner wrote it, not someone using their name.
    pub fn signed(&self, key: &str) -> bool {
        !key.is_empty() && self.sig.as_deref().is_some_and(|s| s == signature(key, self))
    }

    /// Whether this post is for `name`: mentioned directly, by its group or by @all, and not its own.
    pub fn for_member(&self, name: &str) -> bool {
        self.from != name
            && self.to.iter().any(|t| {
                let t = t.trim_start_matches('@');
                t == name || t == "all" || group(name) == Some(t)
            })
    }

    pub fn line(&self) -> String {
        let to = self.to.iter().map(|t| format!("@{}", t.trim_start_matches('@'))).collect::<Vec<_>>().join(" ");
        // Numbered by its sender, so `@parser#3` names one post exactly; a board-wide number would need every
        // writer to agree on it.
        let about = self.about.as_deref().map(|a| format!(" (answering {a})")).unwrap_or_default();
        let verdict = self.verdict.as_deref().map(|v| format!(" [{v}]")).unwrap_or_default();
        format!("@{}#{} → {to}{}{about}{verdict}: {}", self.from, self.n, if self.private { " (private)" } else { "" }, self.text.trim())
    }
}

/// The board on disk. Appends are single writes to a file opened for appending, so posts from several processes
/// don't interleave, and their order is their number.
#[derive(Clone, Debug)]
pub struct Board {
    pub dir: PathBuf,
}

impl Board {
    fn file(&self) -> PathBuf {
        self.dir.join("board.jsonl")
    }


    fn next_seq(&self, from: &str) -> u64 {
        let path = self.dir.join("seq");
        let _ = std::fs::create_dir_all(&path);
        let file = path.join(from);
        let next = std::fs::read_to_string(&file).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0) + 1;
        let _ = std::fs::write(&file, next.to_string());
        next
    }

    pub fn post(&self, from: &str, to: &[String], text: &str, private: bool) -> Result<usize, String> {
        self.post_about(from, to, text, private, None)
    }

    /// As `post`, naming the post this one answers.
    pub fn post_about(&self, from: &str, to: &[String], text: &str, private: bool, about: Option<String>) -> Result<usize, String> {
        self.post_full(from, to, text, private, about, None)
    }

    /// As `post_about`, carrying a verifier's judgement.
    pub fn post_full(&self, from: &str, to: &[String], text: &str, private: bool, about: Option<String>, verdict: Option<String>) -> Result<usize, String> {
        self.write(from, to, text, private, about, verdict, None)
    }

    /// As `post_about`, signed with a team's secret `key`: what bla and a team's planner post (`Post::signed`).
    pub fn post_signed(&self, from: &str, to: &[String], text: &str, about: Option<String>, key: &str) -> Result<usize, String> {
        self.write(from, to, text, false, about, None, Some(key))
    }

    #[allow(clippy::too_many_arguments)]
    fn write(&self, from: &str, to: &[String], text: &str, private: bool, about: Option<String>, verdict: Option<String>, key: Option<&str>) -> Result<usize, String> {
        let to: Vec<String> = to.iter().map(|t| t.trim().trim_start_matches('@').to_string()).filter(|t| !t.is_empty()).collect();
        if to.is_empty() {
            return Err("Say who it is for: @name, @group or @all.".into());
        }
        let mut post = Post { n: 0, seq: self.next_seq(from), about, verdict, from: from.into(), to, text: text.into(), time: now(), private, sig: None };
        if let Some(key) = key.filter(|k| !k.is_empty()) {
            post.sig = Some(signature(key, &post));
        }
        let mut line = serde_json::to_string(&post).map_err(|e| e.to_string())?;
        line.push('\n');
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(self.file()).map_err(|e| e.to_string())?;
        file.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
        // The sender's own number for it. This used to re-read and re-parse the whole board to say how many
        // posts there now were, which made every write cost the length of the conversation so far.
        Ok(post.seq as usize)
    }

    pub fn posts(&self) -> Vec<Post> {
        self.posts_from(0).0
    }

    /// Where the board currently ends. A reader that only wants what happens *after* this moment starts here;
    /// asking for everything from a huge offset would not do, since an offset past the end is treated as a
    /// board that shrank and starts again from the beginning.
    pub fn end(&self) -> u64 {
        std::fs::metadata(self.file()).map(|m| m.len()).unwrap_or(0)
    }

    /// Posts from a byte offset, and where to read from next. A reader keeps the offset instead of counting
    /// posts, so polling costs what arrived rather than everything ever said — and an unreadable line can no
    /// longer shift what every later post is called, which used to drop or replay a worker's wake-up.
    pub fn posts_from(&self, offset: u64) -> (Vec<Post>, u64) {
        let Ok(mut file) = std::fs::File::open(self.file()) else { return (Vec::new(), offset) };
        let end = file.metadata().map(|m| m.len()).unwrap_or(0);
        // A board that shrank is a different board: start again rather than read from the middle of a line.
        let start = if offset > end { 0 } else { offset };
        if std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(start)).is_err() {
            return (Vec::new(), start);
        }
        let mut read = start;
        let mut posts = Vec::new();
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            read += line.len() as u64 + 1;
            if let Ok(mut p) = serde_json::from_str::<Post>(&line) {
                // A board written before posts carried their own number. Those swarms are finished — nothing is
                // still writing to them — so they are read whole, from zero, and the position is all there is
                // to name a post by. A live board always has `seq`, so this never applies to one.
                p.n = if p.seq > 0 {
                    p.seq as usize
                } else if start == 0 {
                    posts.len() + 1
                } else {
                    0
                };
                posts.push(p);
            }
        }
        (posts, read.min(end))
    }

    /// Where a member's live events go.
    pub fn log(&self, name: &str) -> PathBuf {
        self.dir.join("logs").join(format!("{name}.jsonl"))
    }


    pub fn title(&self) -> String {
        std::fs::read_to_string(self.dir.join("title")).unwrap_or_default().trim().to_string()
    }
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// A list of names the way a model writes one: an array, or a string such as `fix-1, fix-2`.
pub(crate) fn list_arg(args: &Value, key: &str) -> Vec<String> {
    match &args[key] {
        Value::Array(a) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        Value::String(s) => s.split([' ', ',']).filter(|s| !s.is_empty()).map(String::from).collect(),
        _ => Vec::new(),
    }
}

fn to_arg(args: &Value) -> Vec<String> {
    list_arg(args, "to")
}

fn to_schema() -> Value {
    json!({"type": "array", "items": {"type": "string"}, "description": "Names without @: a unit, a group (fix for fix-1…), planner, or all"})
}

/// How long a helper started by the `agent` tool may run.
const TIMEOUT: Duration = Duration::from_secs(20 * 60);

const AGENT_GUIDE: &str = "The agent tool hands a self-contained job to a fresh copy of you with its own context: a helper. Write \
the prompt as a full brief: the goal, what you already know, where to look, and what to report back. Don't use it for a single file read or a \
quick command, and if the answer will be long tell it to write an artifact and report the path. Kind explore is read-only and several in \
one reply run at the same time; kind general may edit files. Your own context stays small either way.";

/// `/agents`: the types there are, what each may do and see, and where each comes from — a file that would not
/// load is named with the reason, since otherwise a type the user wrote simply never appears.
fn agent_types_page(cwd: &Path, project_trusted: bool) -> String {
    // The chat window opens this as a page (main.rs); here it is the same page as text, for `--json` and scripts.
    crate::panel::agent_types_page(cwd, project_trusted).text()
}

/// What the child is allowed to be: the agent type its `kind` names (explore when it names none). A parent in
/// plan mode stays read-only: its agent runs in plan mode too, whatever its type says, so starting one is not a way
/// round the read-only mode.
fn type_for(args: &Value, cwd: &Path, project_trusted: bool, parent: Option<Mode>) -> Result<crate::agent_type::AgentType, String> {
    let kind = args["kind"].as_str().filter(|k| !k.trim().is_empty()).unwrap_or("explore");
    let mut found = crate::agent_type::find(kind, cwd, project_trusted)
        .ok_or_else(|| format!("There is no agent type {kind}. /agents lists them."))?;
    if parent == Some(Mode::Plan) {
        found.mode = "plan".into();
    }
    Ok(found)
}

struct AgentTool {
    model: String,
    max_agents: usize,
    max_depth: usize,
    /// The session's permission plugin, when it is on: a child started while the parent is in plan mode runs in
    /// plan mode too.
    permissions: Option<Arc<Permissions>>,
    /// Where agent types are looked up, and whether the project's own may be used.
    cwd: PathBuf,
    project_trusted: bool,
    /// The types there are, one line each, for the description: a model can only use a type it has heard of.
    types: String,
}

impl Tool for AgentTool {
    fn name(&self) -> &str {
        "agent"
    }
    fn description(&self) -> &str {
        "Start an agent: a fresh copy of you with its own context (kind explore is read-only and several run at once; kind \
         general may edit files). It runs in the background and this returns at once with a job id, so you and the user can \
         carry on: bash_output reads what it has said so far, bash_kill stops it, /jobs shows it. There is no waiting for \
         one — when it finishes, its answer arrives as a message to you, so start it, get on with something else, and read \
         the answer when it comes. For a team of agents on one job, team_start — only after the user typed /swarm in \
         this conversation; asked in other words, tell them to type /swarm with the task."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "description": {"type": "string", "description": "A few words on what it does, shown to the user"},
            "prompt": {"type": "string", "description": "The full brief: goal, context, where to look, what to report"},
            "kind": {"type": "string", "description": "The agent type; explore when left out. One of:\n".to_string() + &self.types},
            "model": {"type": "string", "description": "Leave it out unless the job needs a particular model: alias-large to review, alias-huge for the hardest piece"}
        }, "required": ["description", "prompt"]})
    }
    /// Starting an agent that may change files asks like a write does; one that only looks does not. Decided by
    /// the type's mode, so a user's own read-only type is treated like explore.
    fn kind(&self, args: &Value) -> Kind {
        match type_for(args, &self.cwd, self.project_trusted, None) {
            Ok(t) if matches!(t.mode.as_str(), "careful" | "plan") => Kind::Read,
            Err(_) => Kind::Read,
            Ok(_) => Kind::Write,
        }
    }
    fn subject(&self, args: &Value) -> Option<String> {
        args["description"].as_str().map(String::from)
    }
    fn summary(&self, args: &Value) -> String {
        format!("{} ({})", args["description"].as_str().unwrap_or_default(), args["kind"].as_str().unwrap_or("explore"))
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(prompt) = args["prompt"].as_str().filter(|p| !p.trim().is_empty()) else { return ToolOutput::err("Give a prompt.") };
        if let Err(why) = crate::registry::may_start(crate::registry::self_id().as_deref(), self.max_agents, self.max_depth) {
            return ToolOutput::err(why);
        }
        let profile = match type_for(args, &self.cwd, self.project_trusted, self.permissions.as_ref().map(|p| p.mode())) {
            Ok(t) => t,
            Err(why) => return ToolOutput::err(why),
        };
        // A type may name its model; otherwise it runs on this conversation's. Recorded and told to hooks as the model it
        // really runs on.
        let model = text_arg(args, "model").map(String::from).or_else(|| profile.model.clone()).unwrap_or_else(|| self.model.clone());
        let id = crate::registry::new_id();
        let kind = args["kind"].as_str().unwrap_or("explore");
        let described = args["description"].as_str().unwrap_or(kind);
        let handle = Arc::new(Mutex::new(crate::registry::Handle::start(
            &id,
            crate::registry::Kind::Task,
            crate::registry::self_id().as_deref(),
            described,
            &model,
        )));
        // Recorded with its mode when that is plan, so starting it again later to read a message keeps it read-only.
        handle.lock().unwrap().under(&if profile.mode == "plan" { format!("{}@plan", profile.name) } else { profile.name.clone() });
        handle.lock().unwrap().state(crate::registry::State::Working);

        // An agent is a background job like any other. It is put in the table whichever way it was asked for,
        // so /jobs shows it while it works, bash_output reads what it has said so far, and bash_kill stops it.
        // Waiting for it is then a choice the caller makes, not something the shape of the code forces.
        let (cwd, prompt_text) = (ctx.cwd.to_path_buf(), prompt.to_string());
        let agent_id = id.clone();
        let watching = handle.clone();
        // Nobody waits on the far end any more; the sender is kept so the closure's shape is unchanged and
        // the outcome has somewhere to go if a caller is ever added back.
        let (done, _answered) = std::sync::mpsc::channel::<(crate::child::Outcome, Option<String>, Option<String>)>();
        // A hook can refuse an agent before it starts, the way PreToolUse refuses a tool. The surface is the
        // same shell-hook configuration as every other event, so there is nothing new to learn to use it.
        let about = json!({"agent_id": id, "name": described, "kind": kind, "model": model, "prompt": prompt});
        if let Some(why) = crate::events::emit("SubagentStart", &about).blocked {
            handle.lock().unwrap().state(crate::registry::State::Stopped);
            return ToolOutput::err(format!("A hook refused this agent: {why}"));
        }
        let announced = about.clone();
        // Who to give the answer to when it is ready, and what to call it when doing so.
        let for_whom = crate::registry::self_id();
        let told = described.to_string();
        let job = crate::jobs::table().start_work(described, prompt, Some(id.clone()), crate::jobs::Sort::Agent, move |stop, say| {
            let spec = crate::child::Spec {
                prompt: &prompt_text,
                model: &model,
                profile,
                cwd: &cwd,
                // One job, one answer: a subagent keeps no conversation to come back to.
                resume: None,
                system: None,
                env: Vec::new(),
                timeout: TIMEOUT,
                log: crate::registry::log_of(&agent_id),
                quiet: false,
            };
            // What it says goes into the job's output as it says it, so a reader sees it working rather than
            // only its result — the same as watching a build.
            let report = crate::child::run(spec, &watching, stop, &|v| {
                if v["type"] == "tool_start" {
                    say(&format!("· {} {}\n", v["name"].as_str().unwrap_or_default(), v["summary"].as_str().unwrap_or_default()));
                }
            });
            let (outcome, session, stopped, how) = match report {
                Ok(r) => {
                    let how = match (&r.stopped, r.outcome.answer.trim().is_empty()) {
                        (Some(why), _) => why.clone(),
                        (None, true) => "gave no answer".into(),
                        (None, false) => format!("answered {}", r.outcome.tally()),
                    };
                    (r.outcome, r.session, r.stopped, how)
                }
                Err(e) => (crate::child::Outcome::default(), None, Some(e.clone()), format!("could not start: {e}")),
            };
            if !outcome.answer.trim().is_empty() {
                say(&format!("\n{}\n", outcome.answer.trim()));
            }
            watching.lock().unwrap().state(if stopped.is_some() { crate::registry::State::Stopped } else { crate::registry::State::Done });
            // Said once the agent is over, whichever way it ended, so a hook can collect what it did without
            // the parent having to be the one to tell it. Nothing is refused here: it has already happened.
            let mut ending = announced.clone();
            ending["how"] = json!(how);
            ending["tokens"] = json!(outcome.tokens);
            ending["tools"] = json!(outcome.tools);
            ending["answer"] = json!(outcome.answer.trim());
            crate::events::emit("SubagentStop", &ending);
            // The answer is delivered, not waited for. An agent is always asynchronous, so nobody is holding
            // the turn to receive what it found — and a result that has to be remembered and collected is a
            // result that gets forgotten. It goes to the mailbox of whoever started it: durable, survives a
            // restart, and arrives in the conversation as an envelope like any other message.
            if let Some(parent) = &for_whom {
                let note = match (&stopped, outcome.answer.trim().is_empty()) {
                    (Some(why), _) => format!("Agent @{told} was {why}. {}", outcome.answer.trim()),
                    (None, true) => format!("Agent @{told} finished without an answer. {}", outcome.errors.last().cloned().unwrap_or_default()),
                    (None, false) => format!("Agent @{told} finished {}:\n\n{}", outcome.tally(), outcome.answer.trim()),
                };
                let _ = crate::registry::send(parent, &agent_id, &told, note.trim());
            }
            let _ = done.send((outcome, session, stopped));
            how
        });

        // An agent is always asynchronous. There is no option to wait for one: waiting is exactly what made a
        // subagent hold the whole conversation — the user's next message included — for as long as it took.
        // Its answer is delivered to this conversation when it is ready, so nothing is lost by not standing
        // still for it, and nothing has to be remembered to go and collect.
        ToolOutput::ok(format!(
            "Started {described} as background job {job} (agent {id}). It runs while you carry on, and its answer will \
             arrive here as a message when it is done — do not wait for it, and do not poll it. Meanwhile bash_output \
             with id {job} reads what it has said so far, bash_kill stops it, and /jobs shows it."
        ))
    }
}


// ---------- A team's tools ----------

/// A post to `@planner` in a team that has none: refused, since nothing would ever read it.
fn to_absent_planner(to: &[String], has_planner: bool) -> Option<String> {
    (!has_planner && to.iter().any(|t| t.trim_start_matches('@') == crate::team::PLANNER)).then(|| {
        "This team has no planner, so nobody reads @planner. Post facts for the units that need them, or put it in your handoff.".to_string()
    })
}

/// What a post must carry to go on the board. Facts with evidence a program can check, a handoff, or a question to the
/// planner (when the team has one): anything else is refused, which is how "facts only" is enforced rather than asked
/// for.
fn admissible(text: &str, to: &[String], cwd: &Path, board: &Board, has_planner: bool) -> Result<(), String> {
    if let Some(why) = to_absent_planner(to, has_planner) {
        return Err(why);
    }
    let lower = text.trim_start().to_lowercase();
    if ["handoff:", "done:", "found:", "blocked:"].iter().any(|p| lower.starts_with(p)) {
        return Ok(());
    }
    if has_planner && !to.is_empty() && to.iter().all(|t| t.trim_start_matches('@') == crate::team::PLANNER) {
        return Ok(());
    }
    if has_evidence(text, cwd, board) {
        return Ok(());
    }
    Err(if has_planner {
        "The board takes facts with their evidence: cite a file and line as path:line, an artifact path, or a check the team \
         recorded. A handoff starts with handoff:, and a question goes to @planner. Say it again with its evidence, or keep it."
    } else {
        "The board takes facts with their evidence: cite a file and line as path:line, an artifact path, or a check the team \
         recorded. A handoff starts with handoff:. Say it again with its evidence, or keep it."
    }
    .into())
}

/// Whether a post carries evidence a program can check: a `file:line` that exists, an artifact that exists, or a check
/// the team recorded on `board`.
pub(crate) fn has_evidence(text: &str, cwd: &Path, board: &Board) -> bool {
    if crate::team::evidence(text, cwd).is_ok() {
        return true;
    }
    let artifact = text.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| matches!(c, '`' | '(' | ')' | ',' | ';' | '"'));
        w.contains("artifacts") && std::path::Path::new(w).is_file()
    });
    // A check the team recorded, named by its unit: "check of parser" counts only if the team posted a check of
    // parser. Any post containing the words once any check existed was not evidence of anything.
    let posts = board.posts();
    let check = text.match_indices("check of ").any(|(i, _)| {
        let unit: String = text[i + "check of ".len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
        !unit.is_empty() && posts.iter().any(|p| p.from == "bla" && p.text.starts_with(&format!("check of {unit} (")))
    });
    artifact || check
}

/// The mailboxes a post is delivered to: the agents doing the units it names, the planner, or everyone running — never an
/// independent unit's, which judges the work without the board.
pub(crate) fn recipients(board: &Board, to: &[String], from: &str) -> Vec<String> {
    let plan = crate::team::load(&board.dir);
    let mut ids = Vec::new();
    for t in to {
        let t = t.trim_start_matches('@');
        if t == crate::team::PLANNER && !plan.planner.is_empty() {
            ids.push(plan.planner.clone());
        }
        for u in plan.units.iter().filter(|u| u.status == "running" && !u.agent.is_empty() && u.id != from && !u.independent) {
            if t == "all" || t == u.id || group(&u.id) == Some(t) {
                ids.push(u.agent.clone());
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

struct MemberPost {
    board: Board,
    name: String,
    has_planner: bool,
}

impl Tool for MemberPost {
    fn name(&self) -> &str {
        "board_post"
    }
    fn description(&self) -> &str {
        if self.has_planner {
            "Post to the team's board, which everyone on the team and the user reads. A post is a fact with its evidence (path:line, \
             an artifact path, a check the team recorded), your handoff (start it with handoff:), or a question to @planner. @unit, \
             @planner and @all also deliver it to those agents."
        } else {
            "Post to the team's board, which everyone on the team and the user reads. A post is a fact with its evidence (path:line, \
             an artifact path, a check the team recorded) or your handoff (start it with handoff:). @unit and @all also deliver it \
             to those agents."
        }
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "to": to_schema(),
            "text": {"type": "string"},
            "about": {"type": "string", "description": "The post this answers, as @name#number, when it answers one"}
        }, "required": ["to", "text"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        format!("→ {}", to_arg(args).join(" "))
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(text) = text_arg(args, "text") else { return ToolOutput::err("Write something.") };
        if let Err(why) = within_a_post(text) {
            return ToolOutput::err(why);
        }
        let to = to_arg(args);
        // A unit done by a sub-team with no planner reads nothing: refused, for the planner too.
        if let Some(why) = crate::team::closed_to_posts(&crate::team::load(&self.board.dir), &to) {
            return ToolOutput::err(why);
        }
        // The planner directs; its posts are instructions and need no citation.
        if self.name != crate::team::PLANNER {
            if let Err(why) = admissible(text, &to, ctx.cwd, &self.board, self.has_planner) {
                return ToolOutput::err(why);
            }
        }
        let about = text_arg(args, "about").map(String::from);
        // A team's planner signs what it posts with the secret only it and its team hold: that is how its workers are told
        // its direction from a worker's post made under its name.
        let key = std::env::var(crate::team::ENV_KEY).ok().filter(|k| !k.is_empty() && self.name == crate::team::PLANNER);
        let posted = match &key {
            Some(key) => self.board.post_signed(&self.name, &to, text, about, key),
            None => self.board.post_about(&self.name, &to, text, false, about),
        };
        match posted {
            Ok(n) => {
                let me = crate::registry::self_id().unwrap_or_default();
                for id in recipients(&self.board, &to, &self.name) {
                    let _ = crate::registry::send(&id, &me, &self.name, &format!("On the team's board (#{n}): {text}"));
                }
                ToolOutput::ok(format!("Posted #{n}."))
            }
            Err(e) => ToolOutput::err(e),
        }
    }
}

/// Asks the planner something and waits for its answer. Only the planner: agents waiting on each other is how a
/// team deadlocks, and the planner is the one agent that is woken for a question.
struct MemberAsk {
    board: Board,
    name: String,
}

impl Tool for MemberAsk {
    fn name(&self) -> &str {
        "board_ask"
    }
    fn description(&self) -> &str {
        "Ask the planner something and wait for its reply. Use it when you cannot get on without the answer; otherwise post to \
         @planner and carry on. Returns the reply, or says it has not come yet."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "text": {"type": "string"},
            "timeout_seconds": {"type": "integer", "description": "Default 300"}
        }, "required": ["text"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, _: &Value) -> String {
        format!("→ @{}", crate::team::PLANNER)
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let to = crate::team::PLANNER.to_string();
        if self.name == to {
            return ToolOutput::err("You are the planner: decide, and post it.");
        }
        let Some(text) = text_arg(args, "text") else { return ToolOutput::err("Write the question.") };
        if let Err(why) = within_a_post(text) {
            return ToolOutput::err(why);
        }
        // Where the board ends before asking, so a reply is never confused with something said earlier.
        let mut seen = self.board.end();
        let seq = match self.board.post(&self.name, &[to.clone()], text, false) {
            Ok(seq) => seq,
            Err(e) => return ToolOutput::err(e),
        };
        let mine = format!("@{}#{seq}", self.name);
        let timeout = Duration::from_secs(args["timeout_seconds"].as_u64().unwrap_or(300).clamp(5, 3600));
        let start = Instant::now();
        while start.elapsed() < timeout && !ctx.cancel.load(Ordering::Relaxed) {
            let (posts, next) = self.board.posts_from(seen);
            seen = next;
            // Its answer: a post about the question, or one the planner addressed to this agent by name — not a post to
            // @all or a group that happens to come in while it waits.
            if let Some(reply) = posts.iter().find(|p| p.from == to && (p.about.as_deref() == Some(mine.as_str()) || p.to.iter().any(|t| t.trim_start_matches('@') == self.name))) {
                return ToolOutput::ok(format!("@{to} replied: {}", reply.text.trim()));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        ToolOutput::err(format!("The planner has not answered {mine} yet. It is on the board: carry on and look again with board_read."))
    }
}

struct MemberRead {
    board: Board,
    name: String,
}

impl Tool for MemberRead {
    fn name(&self) -> &str {
        "board_read"
    }
    fn description(&self) -> &str {
        "Read the swarm's board: the latest posts, everyone's, or only those since a post number."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"since": {"type": "integer", "description": "Only posts numbered above this. Posts are numbered by their sender (@name#N), so this skips each sender's first N"}, "mine": {"type": "boolean", "description": "Only posts for me"}}})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let since = args["since"].as_u64().unwrap_or(0) as usize;
        let mine = args["mine"].as_bool().unwrap_or(false);
        let posts: Vec<String> = self
            .board
            .posts()
            .into_iter()
            .filter(|p| p.n > since && (!p.private || p.to.contains(&self.name)) && (!mine || p.for_member(&self.name)))
            .map(|p| p.line())
            .collect();
        let skip = posts.len().saturating_sub(60);
        ToolOutput::ok(if posts.is_empty() { "No posts.".into() } else { posts[skip..].join("\n") })
    }
}

/// Where a team works: the project, or — for a recipe whose team works in its work folder (`work: team`, as `/proof`'s)
/// — the newest work folder this conversation made for it. bla decides, not the model: a review's team pointed at its
/// report folder once read nothing but an empty folder, and every finding it cited "did not exist".
fn team_folder(recipe: Option<&crate::recipe::Recipe>, project: &Path) -> Result<PathBuf, String> {
    match recipe.filter(|r| r.team_in_work) {
        None => Ok(project.to_path_buf()),
        Some(r) => crate::work::this_chats_newest(&r.name)
            .ok_or_else(|| format!("/{} keeps its team in its work folder, and this conversation has none yet: type /{} first.", r.name, r.name)),
    }
}

/// How far down this agent is: a conversation is 0, an agent it started is 1.
fn own_depth() -> usize {
    crate::registry::self_id().map(|me| crate::registry::depth_of(&me, &crate::registry::all())).unwrap_or(0)
}

/// What `team_start` says with `teamStart: user`, the default.
const TEAM_START_USER: &str = "Start a team of agents on one job, in the background: a planner splits it into units, each done by one \
agent and accepted by a check, several at once across the models. It works only after the user typed /swarm in this conversation; \
follow the swarm skill's instructions for the brief. The summary arrives here as a message when the team is done.";

/// What `team_start` says with `teamStart: auto`: the swarm skill's judgement and brief, since nobody typed /swarm to load it.
const TEAM_START_AUTO: &str = "Start a team of agents on one job, in the background: a planner splits it into units, each done by one \
agent and accepted by a check, several at once across the models. You may start one team for each message from the user, when a \
team pays: the work splits into parts that can each be checked on their own (areas of a review, independent changes with their \
own tests), or it is a hard search where several tries at once help (a proof). Small work, or work that is one step after another, \
do yourself: a team costs many times the requests of one agent. The team sees only your brief: the task in full with what was said \
about it, the files it is about, how to tell it is done (a command that must pass, or what a finished answer contains), and a recipe \
when one fits (/skills lists them). Tell the user you started it. Do not do the team's task yourself while it runs, and do not wait \
for it: the summary arrives here as a message when the team is done.";

/// Starts a team — only once the user has typed `/swarm` in this conversation (see `team::allow_team`), or, with
/// `teamStart: auto`, once for each message the conversation gets.
struct TeamStart {
    /// `teamStart: auto`: the model may start a team by itself, and is told when one pays.
    auto: bool,
    model: String,
    cwd: PathBuf,
    project_trusted: bool,
}

impl Tool for TeamStart {
    fn name(&self) -> &str {
        "team_start"
    }
    fn description(&self) -> &str {
        if self.auto { TEAM_START_AUTO } else { TEAM_START_USER }
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "task": {"type": "string", "description": "The whole job, as the user means it"},
            "recipe": {"type": "string", "description": "A recipe the team follows, such as review or proof (/skills lists them); leave out for none"},
            "models": {"type": "array", "items": {"type": "string"}, "description": "Only when the user asked for particular models: the models the team runs on, in the user's order. They apply wherever the recipe names none; leave out for the teamModels setting, or any model the endpoint serves starting on yours"},
            "picks": {"type": "object", "additionalProperties": {"type": "string"}, "description": "Only for a recipe whose team.json marks a list of models choose: a unit's id, or planner, to the model of that list it runs on. Units you leave out are spread evenly over their list; the start message says which units take a pick"}
        }, "required": ["task"]})
    }
    /// A write with no path: the permission check asks before a team starts (unless the user chose yolo), and a
    /// one-shot `bla --json` — nobody to ask — declines. The task text is not a path and must not be judged as one.
    fn kind(&self, _: &Value) -> Kind {
        Kind::Write
    }
    fn subject(&self, _: &Value) -> Option<String> {
        None
    }
    fn ask_reason(&self, _: &Value) -> Option<String> {
        Some("it starts a team of agents, which spends requests until its work is done, up to its budget if it has one".into())
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        // A team runs in a process of its own that the apps (`bla --json`, one process per message) could neither show nor
        // stop, with its summary sent to a conversation that has already exited.
        if crate::util::json() {
            return ToolOutput::err("A team runs in the terminal: the user can start one with /swarm in bla there.");
        }
        // The user's typed /swarm is what opens this, not the model's judgment.
        if !crate::team::team_allowed(&crate::plugins::skills::gate_key("")) {
            return ToolOutput::err(if self.auto {
                "One team for each message from the user, and this message has started one already."
            } else {
                "A team starts only after the user types /swarm in this conversation. Do the task yourself, or tell the user to type /swarm."
            });
        }
        let Some(task) = text_arg(args, "task") else { return ToolOutput::err("Say what the team is for.") };
        let recipe = match text_arg(args, "recipe") {
            Some(name) => match crate::recipe::by_name(&self.cwd, self.project_trusted, name) {
                Some(r) => Some(r),
                None => return ToolOutput::err(format!("There is no recipe {name}. /skills lists them.")),
            },
            None => None,
        };
        // The project, or the recipe's own work folder when its team works there: bla's choice, never the model's.
        let cwd = match team_folder(recipe.as_ref(), &self.cwd) {
            Ok(dir) => dir,
            Err(e) => return ToolOutput::err(e),
        };
        let models = list_arg(args, "models");
        let picks: std::collections::BTreeMap<String, String> = match &args["picks"] {
            Value::Object(o) => o.iter().filter_map(|(k, v)| Some((k.trim().to_string(), v.as_str()?.trim().to_string()))).filter(|(k, v)| !k.is_empty() && !v.is_empty()).collect(),
            Value::Null => Default::default(),
            _ => return ToolOutput::err("Give picks as an object: a unit's id, or planner, to a model."),
        };
        match crate::team::start(crate::team::Start { task, recipe: recipe.as_ref(), cwd: &cwd, model: &self.model, models: &models, picks: &picks }) {
            // One typed /swarm, one team; a start that failed can be tried again.
            Ok(t) => {
                crate::team::use_team(&crate::plugins::skills::gate_key(""));
                ToolOutput::ok(t)
            }
            Err(e) => ToolOutput::err(e),
        }
    }
}


impl Plugin for Swarm {
    fn name(&self) -> &str {
        "swarm"
    }
    fn description(&self) -> &str {
        "The agent tool and agent types (/agents); team_start, for a team on one job after the user types /swarm; a team's board"
    }
    /// With `teamStart: auto`, each message the conversation gets lets its model start one team, as a typed /swarm does.
    /// Only the conversation's own model: its helpers and a team's agents never start teams.
    fn user_prompt(&self, session: &Session, _text: &mut String) -> Result<(), String> {
        if self.teams_auto && self.member.is_none() && own_depth() == 0 {
            crate::team::allow_team(&crate::plugins::skills::gate_key(session.id));
        }
        Ok(())
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        if let Some((board, name, has_planner)) = &self.member {
            return member_tools(board, name, *has_planner);
        }
        // How far down this agent already is: a conversation is 0, an agent it started is 1. It is given the agent
        // tool only while the cap leaves room below it — a tool that always refuses costs a turn to find out.
        let depth = own_depth();
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        if depth < self.max_depth {
            let types = crate::agent_type::all(&self.cwd, self.project_trusted)
                .iter()
                .filter(|t| !matches!(t.name.as_str(), "member" | "planner" | "worker"))
                .map(|t| format!("- {}: {}", t.name, t.description))
                .collect::<Vec<_>>()
                .join("\n");
            tools.push(Arc::new(AgentTool {
                model: self.model.clone(),
                max_agents: self.max_agents,
                max_depth: self.max_depth,
                permissions: self.permissions.clone(),
                cwd: self.cwd.clone(),
                project_trusted: self.project_trusted,
                types,
            }));
        }
        // Starting a team is the conversation's: an agent that is itself someone's helper does not start teams.
        if depth == 0 {
            tools.push(Arc::new(TeamStart { auto: self.teams_auto, model: self.model.clone(), cwd: self.cwd.clone(), project_trusted: self.project_trusted }));
        }
        tools
    }
    fn commands(&self) -> Vec<CommandSpec> {
        if self.member.is_some() {
            return Vec::new();
        }
        // /swarm and the recipes are skills now, run by the skills plugin.
        vec![CommandSpec { name: "agents".into(), help: "the agent types: what each may do and which tools it sees".into() }]
    }
    fn system_prompt(&self, _: &Session, sections: &mut Vec<String>) {
        match &self.member {
            Some((_, name, has_planner)) => sections.push(format!("{}\nYour name on the board is @{name}.", member_guide(*has_planner))),
            None => sections.push(format!(
                "{AGENT_GUIDE}\n\nA team (team_start: a planner, units each accepted by a check, several agents at once) starts only \
                 after the user types /swarm, which also gives you its instructions. If the user asks for a team in words, tell them \
                 to type /swarm. A team spends far more requests than one agent, and one agent does most work as well."
            )),
        }
    }
    fn command(&self, ctx: &Ctx, name: &str, args: &str, _: &mut Vec<Message>) -> Option<Result<CommandResult, String>> {
        if self.member.is_some() {
            return None;
        }
        let args = args.trim();
        if name == "agents" {
            return Some(Ok(CommandResult::Output(agent_types_page(&self.cwd, self.project_trusted))));
        }
        let _ = (ctx, args);
        None
    }
}

/// A team agent's tools on its board: `board_ask` only when there is a planner to ask.
fn member_tools(board: &Board, name: &str, has_planner: bool) -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> = vec![Arc::new(MemberPost { board: board.clone(), name: name.to_string(), has_planner })];
    if has_planner {
        tools.push(Arc::new(MemberAsk { board: board.clone(), name: name.to_string() }));
    }
    tools.push(Arc::new(MemberRead { board: board.clone(), name: name.to_string() }));
    tools
}

pub struct Swarm {
    model: String,
    /// The session's permission plugin, when it is on: a helper started while the parent is in plan mode runs in
    /// plan mode too, so starting one is not a way round the read-only mode.
    permissions: Option<Arc<Permissions>>,
    max_agents: usize,
    max_depth: usize,
    /// Where the conversation is: for agent types, recipes and teams.
    cwd: PathBuf,
    project_trusted: bool,
    /// Set in a team's agent: the board, its name on it, and whether the team has a planner.
    member: Option<(Board, String, bool)>,
    /// `teamStart: auto`: the conversation's model may start one team by itself for each message.
    teams_auto: bool,
}

impl Swarm {
    pub fn new(model: &str, max_agents: usize, max_depth: usize, cwd: &Path, project_trusted: bool, permissions: Option<Arc<Permissions>>) -> Swarm {
        let member = match (std::env::var_os(ENV_BOARD), std::env::var(ENV_NAME)) {
            (Some(dir), Ok(name)) => {
                let board = Board { dir: PathBuf::from(dir) };
                let planner = has_planner(&board.dir);
                Some((board, name, planner))
            }
            _ => None,
        };
        Swarm { model: model.into(), permissions, max_agents, max_depth, cwd: cwd.to_path_buf(), project_trusted, member, teams_auto: false }
    }

    /// `teamStart: auto`: the model may start one team by itself for each message the conversation gets.
    pub fn with_team_start(mut self, auto: bool) -> Swarm {
        self.teams_auto = auto;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A team works in the project unless its recipe says its team works in its work folder: the model names no folder.
    /// A review's team once ran in its report folder and found every cited line missing.
    #[test]
    fn a_team_works_in_the_project_unless_its_recipe_says_otherwise() {
        let project = std::env::temp_dir();
        let review = crate::recipe::built_in().into_iter().find(|r| r.name == "review").unwrap();
        assert_eq!(team_folder(Some(&review), &project).unwrap(), project);
        assert_eq!(team_folder(None, &project).unwrap(), project);
        let proof = crate::recipe::built_in().into_iter().find(|r| r.name == "proof").unwrap();
        assert!(proof.team_in_work);
        let schema = TeamStart { auto: false, model: "m".into(), cwd: project.clone(), project_trusted: false }.parameters();
        assert!(schema["properties"].get("folder").is_none(), "the model cannot name a folder");
    }

    /// teamStart: by default only a typed /swarm lets the conversation start a team; with `auto`, each message lets its
    /// model start one, and team_start tells it when a team pays. A team start asks first in default mode, saying why.
    #[test]
    fn team_start_auto_opens_one_team_for_each_message() {
        let cwd = std::env::temp_dir();
        let session = |id| Session { id, cwd: &cwd, interactive: true, measured: None, measured_at: 0 };
        let user = Swarm::new("m", 8, 3, &cwd, false, None);
        user.user_prompt(&session("s-teamstart-user"), &mut String::new()).unwrap();
        assert!(!crate::team::team_allowed(&crate::plugins::skills::gate_key("s-teamstart-user")), "user: a message opens nothing");
        let auto = Swarm::new("m", 8, 3, &cwd, false, None).with_team_start(true);
        auto.user_prompt(&session("s-teamstart-auto"), &mut String::new()).unwrap();
        let key = crate::plugins::skills::gate_key("s-teamstart-auto");
        assert!(crate::team::team_allowed(&key), "auto: the message lets the model start one");
        crate::team::use_team(&key);
        assert!(!crate::team::team_allowed(&key), "one team for that message");
        auto.user_prompt(&session("s-teamstart-auto"), &mut String::new()).unwrap();
        assert!(crate::team::team_allowed(&key), "and one for the next");
        crate::team::use_team(&key);
        let said = |s: &Swarm| s.tools().into_iter().find(|t| t.name() == "team_start").map(|t| t.description().to_string()).unwrap();
        assert!(said(&user).contains("only after the user typed /swarm"));
        assert!(said(&auto).contains("one team for each message from the user, when a team pays"), "{}", said(&auto));
        let team_start = auto.tools().into_iter().find(|t| t.name() == "team_start").unwrap();
        let ask = Permissions::new(Mode::Default, &[], &[], &[], false).decide(team_start.as_ref(), &json!({"task": "x"}), &cwd);
        assert_eq!(ask, crate::plugin::Decision::Ask("it starts a team of agents, which spends requests until its work is done, up to its budget if it has one".into()));
        assert!(matches!(Permissions::new(Mode::Plan, &[], &[], &[], false).decide(team_start.as_ref(), &json!({"task": "x"}), &cwd), crate::plugin::Decision::Deny(_)));
    }

    #[test]
    fn mentions_reach_names_groups_and_all() {
        // RFC 4231, test case 2: what signs a team's posts is HMAC-SHA256 as written.
        assert_eq!(hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        let p = |from: &str, to: &[&str]| Post { n: 1, seq: 1, about: None, verdict: None, from: from.into(), to: to.iter().map(|s| s.to_string()).collect(), text: String::new(), time: 0, private: false, sig: None };
        assert!(p("planner", &["parser"]).for_member("parser"));
        assert!(p("planner", &["@fix"]).for_member("fix-2"));
        assert!(!p("planner", &["fix"]).for_member("fixer"));
        assert!(p("verifier", &["all"]).for_member("planner"));
        assert!(!p("parser", &["all"]).for_member("parser"), "not its own post");
        assert_eq!(group("api-tests"), None);
        assert_eq!(group("verifier-1"), Some("verifier"));
        let d = blablador_models::DEFAULT_MODEL;
        assert_eq!(models_for("verifier-2", "yolo", None), [d, "alias-large", "alias-huge", "alias-code", "alias-fast"]);
        assert_eq!(models_for("scout", "plan", None)[..2], [d, "alias-large"]);
        assert_eq!(models_for("parser", "accept-edits", Some("alias-huge")), ["alias-huge", d, "alias-code", "alias-large", "alias-fast"]);
    }

    #[test]
    fn each_sender_numbers_its_own_posts() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        assert_eq!(board.post("planner", &["@parser".into()], "Brief", false), Ok(1));
        // The parser's first post is its own #1, whatever anyone else has said: a board-wide number would need
        // every writer to agree on it, which processes on two machines could not.
        assert_eq!(board.post("parser", &["coordinator".into(), "verifier".into()], "Done", false), Ok(1));
        assert_eq!(board.post("parser", &["coordinator".into()], "And again", false), Ok(2));
        assert!(board.post("parser", &[], "nobody", false).is_err());
        let posts = board.posts();
        assert_eq!(posts[1].line(), "@parser#1 → @coordinator @verifier: Done");
        assert!(posts[1].for_member("verifier") && !posts[0].for_member("planner"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A post is a message to colleagues; the work goes in a file. Unbounded, members pasted whole files into
    /// the board, and every one of those lands in the context of every member the post names and wakes them to
    /// read it — the configuration Hugging Face measured as scoring below four independent attempts.
    #[test]
    fn a_board_post_cannot_be_a_whole_file() {
        assert!(within_a_post("the tests pass").is_ok());
        let refused = within_a_post(&"x".repeat(MAX_POST + 1)).expect_err("a file is not a post");
        assert!(refused.contains("artifact_write"), "it says where the long part goes: {refused}");
        // But the board itself still takes a long one: that is how a member is handed its brief, and a
        // coordinator with a lot to say about a job must still be able to create the worker that does it.
        let dir = std::env::temp_dir().join(format!("bla-post-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        let long_brief = format!("Brief for @parser: {}", "detail ".repeat(400));
        assert!(board.post("planner", &["parser".to_string()], &long_brief, false).is_ok(), "a brief is not capped");
        let _ = std::fs::remove_dir_all(dir);
    }


    /// A reply names the question it answers, so an asker can tell its answer from anything else being said.
    #[test]
    fn a_reply_names_the_post_it_answers() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        board.post("parser", &["api".into()], "Which field holds the id?", false).unwrap();
        board.post_about("api", &["parser".into()], "The outer one.", false, Some("@parser#1".into())).unwrap();
        let posts = board.posts();
        assert_eq!(posts[1].about.as_deref(), Some("@parser#1"));
        assert!(posts[1].line().contains("answering @parser#1"), "the board says what it answers: {}", posts[1].line());
        assert_eq!(posts[0].about, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `board_ask` must not take an older post as its answer. It notes where the board ends before asking, and
    /// an offset past the end would otherwise be read as a board that shrank and start again from the top.
    #[test]
    fn the_end_of_the_board_is_where_a_question_starts_listening() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        assert_eq!(board.end(), 0, "nothing said yet");
        board.post("api", &["parser".into()], "An older answer to something else", false).unwrap();
        let mark = board.end();
        assert!(mark > 0);
        assert!(board.posts_from(mark).0.is_empty(), "nothing after the mark yet");
        board.post("api", &["parser".into()], "The new one", false).unwrap();
        let fresh = board.posts_from(mark).0;
        assert_eq!(fresh.len(), 1, "only what came after");
        assert_eq!(fresh[0].text, "The new one");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A swarm from before posts carried their own number still reads, and its posts are still named something.
    #[test]
    fn an_older_board_still_reads() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        let old = "{\"from\":\"coordinator\",\"to\":[\"parser\"],\"text\":\"Brief\",\"time\":1}\n\
                   {\"from\":\"parser\",\"to\":[\"coordinator\"],\"text\":\"Done\",\"time\":2}\n";
        std::fs::write(board.file(), old).unwrap();
        let posts = board.posts();
        assert_eq!(posts.len(), 2);
        assert_eq!((posts[0].n, posts[1].n), (1, 2), "named by position, which is all an old board has");
        assert_eq!(posts[1].text, "Done");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A reader takes what arrived since it last looked, not the whole board. This is what stops every member
    /// re-parsing the whole conversation twice a second.
    #[test]
    fn a_reader_picks_up_where_it_left_off() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        board.post("planner", &["parser".into()], "First", false).unwrap();
        let (first, mark) = board.posts_from(0);
        assert_eq!(first.len(), 1);
        assert_eq!(board.posts_from(mark).0.len(), 0, "nothing new yet");
        board.post("planner", &["parser".into()], "Second", false).unwrap();
        let (next, mark2) = board.posts_from(mark);
        assert_eq!(next.len(), 1, "only what arrived since");
        assert_eq!(next[0].text, "Second");
        assert!(mark2 > mark);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The bug this replaced: numbering came from a line's position after unreadable lines were dropped, so one
    /// broken line renamed every post after it — and a worker tracking progress by count then missed a wake-up.
    #[test]
    fn a_broken_line_does_not_renumber_the_posts_after_it() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        board.post("planner", &["parser".into()], "First", false).unwrap();
        // As a torn concurrent write would leave it.
        let mut file = std::fs::OpenOptions::new().append(true).open(board.file()).unwrap();
        file.write_all(b"{\"from\":\"parser\",\"to\":[\"coord\n").unwrap();
        drop(file);
        board.post("planner", &["parser".into()], "Third", false).unwrap();
        let posts = board.posts();
        assert_eq!(posts.len(), 2, "the broken line is skipped");
        assert_eq!(posts[1].text, "Third");
        assert_eq!(posts[1].n, 2, "still the coordinator's second post, not renumbered to the first");
        let _ = std::fs::remove_dir_all(dir);
    }






    /// "Facts only" is enforced, not asked for: a post must carry evidence a program can check, be a handoff, or be a
    /// question to the planner.
    #[test]
    fn the_board_takes_facts_with_evidence_handoffs_and_questions() {
        let dir = std::env::temp_dir().join(format!("bla-admit-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "fn a() {}\n").unwrap();
        let board = Board { dir: dir.clone() };
        let all = vec!["all".to_string()];
        assert!(admissible("The parser entry is src/a.rs:1.", &all, &dir, &board, true).is_ok());
        assert!(admissible("handoff: did the parser", &all, &dir, &board, true).is_ok());
        assert!(admissible("which file is mine?", &["planner".to_string()], &dir, &board, true).is_ok());
        let refused = admissible("I think we should rewrite everything", &all, &dir, &board, true).unwrap_err();
        assert!(refused.contains("evidence"), "{refused}");
        assert!(admissible("see src/a.rs:40", &all, &dir, &board, true).is_err(), "a citation that does not exist is not evidence");
        // A recorded check counts only for the unit it was of.
        board.post("bla", &["parser".to_string()], "check of parser (cargo test) passed: ok", false).unwrap();
        assert!(admissible("the parser is fine: check of parser", &all, &dir, &board, true).is_ok());
        assert!(admissible("everything is fine, see the check of lexer", &all, &dir, &board, true).is_err(), "no check of lexer was recorded");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Decision 14, the agent side: a team with no planner gives its workers no `board_ask`, refuses posts to
    /// `@planner`, and tells them of no planner.
    #[test]
    fn a_team_with_no_planner_has_nobody_to_ask() {
        let dir = std::env::temp_dir().join(format!("bla-strict-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "fn a() {}\n").unwrap();
        let board = Board { dir: dir.clone() };
        assert!(has_planner(&dir), "no plan, or a plan without a team shape: a planner");
        let strict = crate::team::Plan { task: "t".into(), spec: Some(serde_json::from_str(r#"{"planner": false, "units": [{"id": "a", "goal": "g"}]}"#).unwrap()), ..Default::default() };
        crate::team::save(&dir, &strict).unwrap();
        assert!(!has_planner(&dir));
        let names = |tools: Vec<Arc<dyn Tool>>| tools.iter().map(|t| t.name().to_string()).collect::<Vec<_>>();
        assert_eq!(names(member_tools(&board, "a", false)), ["board_post", "board_read"]);
        assert_eq!(names(member_tools(&board, "a", true)), ["board_post", "board_ask", "board_read"]);
        // Nothing it is told names a planner: the board's guide, the post tool, nor the worker type's own text.
        assert!(!member_guide(false).to_lowercase().contains("planner"), "{}", member_guide(false));
        assert!(member_guide(true).contains("board_ask"));
        let post = MemberPost { board: board.clone(), name: "a".into(), has_planner: false };
        assert!(!post.description().contains("planner"), "{}", post.description());
        let worker = crate::agent_type::built_in().into_iter().find(|t| t.name == "worker").unwrap();
        assert!(!worker.prompt.to_lowercase().contains("planner") && !worker.prompt.contains("board"), "{}", worker.prompt);
        // A post to @planner is refused, alone or among others; a fact with its evidence still goes on the board.
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctx = ToolCtx { cwd: &dir, cancel: &cancel };
        let asked = post.run(&json!({"to": ["planner"], "text": "which file is mine?"}), &ctx);
        assert!(asked.is_error && asked.content.contains("no planner"), "{}", asked.content);
        assert!(post.run(&json!({"to": ["b", "planner"], "text": "handoff: done, see src/a.rs:1"}), &ctx).is_error);
        let fact = post.run(&json!({"to": ["all"], "text": "The entry point is src/a.rs:1."}), &ctx);
        assert!(!fact.is_error, "{}", fact.content);
        assert!(!board.posts().iter().any(|p| p.to.iter().any(|t| t == "planner")), "nothing to @planner reached the board");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Decision 15: posts never reach an independent unit by mailbox, even to @all or by its own name.
    #[test]
    fn no_post_reaches_an_independent_unit_by_mailbox() {
        let dir = std::env::temp_dir().join(format!("bla-indep-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let running = |id: &str, agent: &str, independent: bool| crate::team::Unit { id: id.into(), goal: "g".into(), status: "running".into(), agent: agent.into(), independent, ..Default::default() };
        let plan = crate::team::Plan { task: "t".into(), units: vec![running("reader", "agent-r", false), running("merge", "agent-m", true)], ..Default::default() };
        crate::team::save(&dir, &plan).unwrap();
        let board = Board { dir: dir.clone() };
        assert_eq!(recipients(&board, &["all".into()], "x"), ["agent-r"]);
        assert!(recipients(&board, &["merge".into()], "x").is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A parent in plan mode stays read-only: its helper runs in plan mode too, whatever its type says.
    #[test]
    fn a_helper_started_in_plan_mode_stays_in_plan_mode() {
        let cwd = std::path::Path::new(".");
        assert_eq!(type_for(&json!({"kind": "general"}), cwd, false, None).unwrap().mode, "accept-edits");
        assert_eq!(type_for(&json!({}), cwd, false, None).unwrap().name, "explore");
        assert_eq!(type_for(&json!({"kind": "general"}), cwd, false, Some(Mode::Plan)).unwrap().mode, "plan");
        assert!(type_for(&json!({"kind": "nonesuch"}), cwd, false, None).unwrap_err().contains("/agents"));
    }
}
