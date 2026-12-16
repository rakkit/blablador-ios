//! Swarms, after Antigravity's `/swarm`: the conversation becomes a coordinator that splits a task into pieces
//! that don't collide, briefs named workers (`@parser`, `@fix-1`…) and a `@verifier` for every two to four of
//! them, and judges what comes back. Everyone talks on one shared board, in order, with `@name`, `@group` (the
//! name without its `-n`, so `@fix` reaches `@fix-1` to `@fix-4`) and `@all`; nobody talks in private, except the
//! user with `/swarm tell`.
//!
//! The board is `~/.bla/swarms/<id>/board.jsonl`, one post per line; a post's number is its line. Each worker is a
//! thread here that sleeps on the board for nothing and, when a post mentions it, runs `bla --json` in its folder
//! with the new posts, resuming its own session so it keeps its conversation. Inside, the worker has `board_post`
//! and `board_read` (this plugin again, in member mode, chosen by `BLA_SWARM_BOARD`). A worker's final answer goes
//! to the coordinator when it posted nothing itself. A worker's child can't ask the user anything (`--json`
//! declines), so its mode is chosen when it is added, and a mode that runs commands passes the parent's permission
//! check first. There is no `@monitor` model: `swarm_wait` itself notices when every member sleeps and nothing is
//! addressed to the coordinator, and says so, which costs no tokens.
//!
//! A worker may get its own git worktree on the branch `swarm/<id>/<name>`; removing it deletes the worktree but
//! keeps the branch, and refuses while there are uncommitted changes unless told to discard them.

use crate::plugin::{CommandResult, CommandSpec, Ctx, Kind, Plugin, Session, Tool, ToolCtx, ToolOutput};
use crate::llm::Message;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const COORDINATOR: &str = "coordinator";
const ENV_BOARD: &str = "BLA_SWARM_BOARD";
const ENV_NAME: &str = "BLA_SWARM_MEMBER";
/// Members at most, verifiers included: each is a full agent, and a swarm spends quota fast.
pub const MAX_MEMBERS: usize = 8;
/// One wake-up of one worker: a run that goes on longer is stopped.
const RUN_TIMEOUT: Duration = Duration::from_secs(60 * 60);

pub const GUIDE: &str = "You are the coordinator of a swarm. Don't do the technical work yourself: split it, brief, judge, report.\n\
1. Split the task into pieces that don't collide (one worker per file, package or question). For each, call agent with a \
name (parser, api-tests, docs; a pool of similar workers as fix-1, fix-2… so @fix reaches them all) and a brief that says \
what it owns, what it must not touch, and what done means. The first named agent makes the board. Read-only investigators \
get kind explore.\n\
3. Add a verifier (name verifier, or verifier-1…) for every 2 to 4 workers, giving it `verifies` with the names it checks: it \
reads the diffs, runs the tests and reports problems to the worker that wrote the code, which fixes them. It can run on another \
model. Naming them in `verifies` is what makes it a rule: swarm_done refuses while a verifier has not accepted.\n\
Members share one web search service, which refuses everyone for minutes when it is asked too fast: tell researchers \
to search a few times, read the pages they find, and report what they couldn't check rather than keep searching.\n\
4. When several workers edit or build at once, give each worktree: true, and have them commit before you remove them; \
then merge their branches.\n\
5. swarm_wait for the board, judge what comes back, swarm_post corrections, and repeat until the work is done and verified. \
When swarm_wait says everyone is idle, the work has stalled: restart it with a post. Remove workers that are done.\n\
6. Call swarm_done before you say the work is finished: it refuses while a verifier has not accepted what it checks, and tells \
you what is left. Then report the outcome to the user. The user can watch with /swarm board, or every member side by side with `bla swarm` in another terminal.";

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

pub fn models_guide() -> String {
    let lines: Vec<String> = MODELS.iter().map(|(m, what)| format!("- {m}: {what}")).collect();
    format!("Pick each member's model by its job:\n{}\nUsually leave it out: without one, every member runs on deepseek-v4.1-flash-at-hzdr; when a model fails, the member falls back to the aliases for its job (verifiers and read-only members alias-large, the others alias-code, then the rest).", lines.join("\n"))
}

const MEMBER_GUIDE: &str = "You are a member of a swarm, working with other agents on one task. You talk to them only on the \
shared board: board_post with @names (@coordinator, another member, a group such as @fix for fix-1…, or @all), and \
board_read to read it. Do what your brief says and only that; don't touch what others own. When you are done, or blocked, \
post a short report to @coordinator (and to @verifier when there is one and your work needs checking): what changed, \
which files, how it was tested. Keep posts short; put details in files when they are long. If you are a verifier: read \
the diffs (git diff), run the tests, and post problems to the worker that wrote the code, and the verdict to @coordinator.\n\
When you need something from another member before you can get on, ask them directly with board_ask and wait; the coordinator \
does not have to carry it. When you answer someone's question, set `about` to the post you are answering (@name#number) so they \
know it is for them. If you are a verifier, say what you decided with board_verdict rather than in words: the work cannot be \
called finished until you accept it. If a result is long, write it with artifact_write and post the path instead of the whole thing.";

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
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `fix-3` is in the group `fix`.
pub fn group(name: &str) -> Option<&str> {
    let (base, n) = name.rsplit_once('-')?;
    (!base.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(base)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !matches!(name, "all" | COORDINATOR | "user")
}

impl Post {
    /// Whether this post is for `name`: mentioned directly, by its group or by @all, and not its own.
    pub fn for_member(&self, name: &str) -> bool {
        self.from != name
            && self.to.iter().any(|t| {
                let t = t.trim_start_matches('@');
                t == name || t == "all" || group(name) == Some(t)
            })
    }

    fn line(&self) -> String {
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

    /// The sender's own count, kept per sender rather than as one number for the board: a single counter needs
    /// every writer to agree, which processes on one machine only manage because they share this file, and
    /// machines would not manage at all.
    /// How many posts a sender has written. Answers "did it say anything this time" without reading the board.
    pub fn seq_of(&self, from: &str) -> u64 {
        std::fs::read_to_string(self.dir.join("seq").join(from)).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0)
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
        let to: Vec<String> = to.iter().map(|t| t.trim().trim_start_matches('@').to_string()).filter(|t| !t.is_empty()).collect();
        if to.is_empty() {
            return Err("Say who it is for: @name, @group or @all.".into());
        }
        let post = Post { n: 0, seq: self.next_seq(from), about, verdict, from: from.into(), to, text: text.into(), time: now(), private };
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

    /// Where a member's live events go, for `bla swarm` to show.
    pub fn log(&self, name: &str) -> PathBuf {
        self.dir.join("logs").join(format!("{name}.jsonl"))
    }

    /// A member's state for the viewer: `working|waiting|killed`, its model and what it is doing, one per line.
    pub fn set_state(&self, name: &str, state: &str, model: &str, doing: &str) {
        let dir = self.dir.join("logs");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(format!("{name}.state")), format!("{state}\n{model}\n{doing}\n"));
    }

    pub fn title(&self) -> String {
        std::fs::read_to_string(self.dir.join("title")).unwrap_or_default().trim().to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Working,
    Waiting,
    Killed,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Working => "working",
            State::Waiting => "waiting",
            State::Killed => "killed",
        }
    }
}

struct Member {
    name: String,
    /// The models it tries in order, and the one it is on.
    models: Vec<String>,
    on: Arc<Mutex<usize>>,
    mode: String,
    folder: PathBuf,
    worktree: bool,
    state: Arc<Mutex<State>>,
    kill: Arc<AtomicBool>,
    /// What it is doing, from its last tool call.
    doing: Arc<Mutex<String>>,
    tokens: Arc<Mutex<u64>>,
    /// The members this one verifies. A member with any of these must accept their work before the swarm can
    /// be called done.
    verifies: Vec<String>,
}

struct Running {
    id: String,
    board: Board,
    cwd: PathBuf,
    members: Vec<Member>,
    /// How far through the board the coordinator has read, in bytes.
    seen: u64,
}

impl Running {
    fn roster(&self) -> String {
        if self.members.is_empty() {
            return "No members yet.".into();
        }
        let posts = self.board.posts();
        self.members
            .iter()
            .map(|m| {
                let state = *m.state.lock().unwrap();
                let last = posts.iter().rev().find(|p| p.from == m.name).map(|p| format!("#{}", p.n)).unwrap_or_else(|| "–".into());
                let doing = m.doing.lock().unwrap().clone();
                let tokens = *m.tokens.lock().unwrap();
                format!(
                    "@{:<14} {:<8} {}  last post {last}  {} tokens  {}{}",
                    m.name,
                    state.name(),
                    m.models[*m.on.lock().unwrap()],
                    tokens,
                    m.mode,
                    if state == State::Working && !doing.is_empty() { format!("  · {doing}") } else { String::new() }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Every member waiting, which `swarm_wait` reports as a stall. A swarm with nobody in it is not stalled, it
    /// has not started: `all` over no members is true, so waiting before adding anyone used to report that the
    /// work had stalled.
    fn idle(&self) -> bool {
        let alive = self.members.iter().filter(|m| *m.state.lock().unwrap() != State::Killed);
        let mut any = false;
        for m in alive {
            any = true;
            if *m.state.lock().unwrap() == State::Working {
                return false;
            }
        }
        any
    }
}

#[derive(Default)]
struct Shared {
    running: Option<Running>,
}

pub struct Swarm {
    model: String,
    max_agents: usize,
    max_depth: usize,
    /// Where the conversation is, for finding a project's own recipes and for raising a team in the right place.
    cwd: PathBuf,
    project_trusted: bool,
    shared: Arc<Mutex<Shared>>,
    /// Set in a worker's own bla: the board and who it is.
    member: Option<(Board, String)>,
}

impl Swarm {
    /// Raises a team that was written down. bla creates the roster itself and briefs the coordinator on what
    /// exists, so the shape of the team is data that was checked rather than a paragraph the model may or may
    /// not have acted on.
    fn start_recipe(&self, ctx: &Ctx, name: &str, task: &str) -> Result<CommandResult, String> {
        let Some(recipe) = crate::recipe::by_name(&self.cwd, self.project_trusted, name) else {
            let known = crate::recipe::all(&self.cwd, self.project_trusted).iter().map(|r| r.name.clone()).collect::<Vec<_>>().join(", ");
            return Err(format!("No recipe called {name}. There is: {known}."));
        };
        // Checked before anything starts: half a team is worse than none.
        let problems = recipe.problems();
        if !problems.is_empty() {
            return Err(format!("The recipe {name} cannot be used: {}.", problems.join("; ")));
        }
        let mut shared = self.shared.lock().unwrap();
        if let Some(r) = &shared.running {
            if r.members.iter().any(|m| *m.state.lock().unwrap() != State::Killed) {
                return Err(format!("A swarm is running already: {}. Remove its members first.", r.board.title()));
            }
        }
        crate::registry::may_start(crate::registry::self_id().as_deref(), self.max_agents, self.max_depth)?;
        let (y, mo, d, h, mi, sec) = crate::util::utc_now();
        let id = format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{sec:02}-{}", crate::util::random_hex(4));
        let dir = crate::util::bla_home().join("swarms").join(&id);
        let title = format!("{} — {}", recipe.title, crate::util::clip(task, 60));
        std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::write(dir.join("title"), &title))
            .and_then(|_| std::fs::write(dir.join("pid"), std::process::id().to_string()))
            .map_err(|e| format!("can't make the board: {e}"))?;
        let board = Board { dir };
        shared.running = Some(Running { id: id.clone(), board, cwd: self.cwd.clone(), members: Vec::new(), seen: 0 });
        let r = shared.running.as_mut().expect("just set");
        let mut added = Vec::new();
        for member in &recipe.members {
            let mode = member.mode.as_deref().unwrap_or("accept-edits");
            match add_member(r, &self.model, &member.name, &member.brief, mode, member.model.as_deref(), member.worktree, member.verifies.clone()) {
                Ok(_) => added.push(format!("@{}", member.name)),
                // Say what went up before it failed, so nothing is left running unmentioned.
                Err(e) => {
                    let _ = ctx;
                    return Err(format!("@{} could not be added: {e}. Already running: {}.", member.name, added.join(" ")));
                }
            }
        }
        Ok(CommandResult::Prompt(format!("{}\n\n{}\n\n{}", GUIDE, models_guide(), recipe.briefing(task))))
    }

    pub fn new(model: &str, max_agents: usize, max_depth: usize, cwd: &Path, project_trusted: bool) -> Swarm {
        let member = match (std::env::var_os(ENV_BOARD), std::env::var(ENV_NAME)) {
            (Some(dir), Ok(name)) => Some((Board { dir: PathBuf::from(dir) }, name)),
            _ => None,
        };
        Swarm { model: model.into(), max_agents, max_depth, cwd: cwd.to_path_buf(), project_trusted, shared: Arc::default(), member }
    }
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn to_arg(args: &Value) -> Vec<String> {
    match &args["to"] {
        Value::Array(a) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        Value::String(s) => s.split([' ', ',']).filter(|s| !s.is_empty()).map(String::from).collect(),
        _ => Vec::new(),
    }
}

fn to_schema() -> Value {
    json!({"type": "array", "items": {"type": "string"}, "description": "Names without @: a member, a group (fix for fix-1…), coordinator, or all"})
}

const TIMEOUT: Duration = Duration::from_secs(20 * 60);

const AGENT_GUIDE: &str = "The agent tool hands a self-contained job to a fresh copy of you with its own context. Write the prompt as a full brief: \
the goal, what you already know, where to look, and what to report back. Don't use it for a single file read or a quick command, and if the \
answer will be long tell it to write an artifact and report the path.\n\
Without a name it runs the job and returns its answer: kind explore is read-only and several in one reply run at the same time, kind general \
may edit files. Your own context stays small either way.\n\
With a name it stays: it joins the shared board as @name, keeps its own conversation between wake-ups, and you coordinate it with the \
swarm_* tools instead of waiting for it. Name agents when the work is long enough that they need to talk to each other.";

/// What the child is allowed to be. Explore has to be able to grep, so its profile is careful mode: looking
/// commands run, anything that changes a file is declined (a child has no one to ask).
fn profile_for(args: &Value) -> crate::profile::Profile {
    if args["kind"].as_str() == Some("general") {
        crate::profile::GENERAL
    } else {
        crate::profile::EXPLORE
    }
}

struct AgentTool {
    shared: Arc<Mutex<Shared>>,
    model: String,
    max_agents: usize,
    max_depth: usize,
}

impl Tool for AgentTool {
    fn name(&self) -> &str {
        "agent"
    }
    fn description(&self) -> &str {
        "Start an agent: a fresh copy of you with its own context. Without a name it does the job and returns its answer \
         (kind explore is read-only and several run at once; kind general may edit files). With a name it joins the shared \
         board as @name, keeps its own conversation, and you coordinate it with the swarm_* tools instead of waiting."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "description": {"type": "string", "description": "A few words on what it does, shown to the user"},
            "prompt": {"type": "string", "description": "The full brief: goal, context, where to look, what to report"},
            "kind": {"type": "string", "enum": ["explore", "general"]},
            "name": {"type": "string", "description": "Lowercase, e.g. parser or fix-1. Giving one makes it a lasting member of the board instead of a job you wait for"}
        }, "required": ["description", "prompt"]})
    }
    fn kind(&self, args: &Value) -> Kind {
        if args["kind"].as_str() == Some("general") {
            Kind::Write
        } else {
            Kind::Read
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
        // A name is the whole difference: it makes the agent a lasting member of the board, which others can
        // post to and which keeps its own conversation, instead of a job this turn waits for.
        if let Some(name) = text_arg(args, "name").map(|n| n.trim_start_matches('@').to_lowercase()) {
            return self.add_named(&name, prompt, args, ctx);
        }
        let profile = profile_for(args);
        let id = crate::registry::new_id(crate::registry::Kind::Task);
        let kind = args["kind"].as_str().unwrap_or("explore");
        let described = args["description"].as_str().unwrap_or(kind);
        let handle = Arc::new(Mutex::new(crate::registry::Handle::start(
            &id,
            crate::registry::Kind::Task,
            crate::registry::self_id().as_deref(),
            described,
            &self.model,
        )));
        handle.lock().unwrap().state(crate::registry::State::Working);
        let spec = crate::child::Spec {
            prompt,
            model: &self.model,
            profile,
            cwd: ctx.cwd,
            // One job, one answer: a subagent keeps no conversation to come back to.
            resume: None,
            system: None,
            env: Vec::new(),
            timeout: TIMEOUT,
            log: crate::registry::log_of(&id),
            quiet: false,
        };
        let report = match crate::child::run(spec, &handle, ctx.cancel, &|_| {}) {
            Ok(report) => report,
            Err(e) => {
                handle.lock().unwrap().state(crate::registry::State::Stopped);
                return ToolOutput::err(format!("could not start the subagent: {e}"));
            }
        };
        let (o, stopped) = (report.outcome, report.stopped);
        let tally = o.tally();
        handle
            .lock()
            .unwrap()
            .state(if stopped.is_some() { crate::registry::State::Stopped } else { crate::registry::State::Done });
        match (stopped, o.answer.trim().is_empty()) {
            (None, false) => ToolOutput::ok(format!("{}\n\n{tally}", o.answer.trim())),
            (Some(why), _) => ToolOutput::err(format!("The subagent was {why}. {}\n{tally}", o.answer.trim())),
            (None, true) => {
                let why = o.errors.last().cloned().unwrap_or_default();
                ToolOutput::err(format!("The subagent gave no answer. {why} {tally}"))
            }
        }
    }
}


impl AgentTool {
    /// Puts a named agent on the board, starting the swarm if this is the first one. Starting it was a separate
    /// tool call before, which a coordinator could forget — and then get an error instead of a team.
    fn add_named(&self, name: &str, brief: &str, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let mut shared = self.shared.lock().unwrap();
        if shared.running.as_ref().is_none_or(|r| r.members.iter().all(|m| *m.state.lock().unwrap() == State::Killed)) {
            let (y, mo, d, h, mi, sec) = crate::util::utc_now();
            let id = format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{sec:02}-{}", crate::util::random_hex(4));
            let dir = crate::util::bla_home().join("swarms").join(&id);
            let title = args["description"].as_str().unwrap_or("Agents").to_string();
            if let Err(e) = std::fs::create_dir_all(&dir)
                .and_then(|_| std::fs::write(dir.join("title"), &title))
                .and_then(|_| std::fs::write(dir.join("pid"), std::process::id().to_string()))
            {
                return ToolOutput::err(format!("can't make the board: {e}"));
            }
            shared.running = Some(Running { id, board: Board { dir }, cwd: ctx.cwd.to_path_buf(), members: Vec::new(), seen: 0 });
        }
        let Some(r) = shared.running.as_mut() else { return ToolOutput::err("The board could not be started.") };
        let mode = if args["kind"].as_str() == Some("general") { "accept-edits" } else { "plan" };
        let verifies: Vec<String> = match &args["verifies"] {
            Value::Array(a) => a.iter().filter_map(|v| v.as_str()).map(|v| v.trim_start_matches('@').to_lowercase()).collect(),
            _ => Vec::new(),
        };
        match add_member(r, &self.model, name, brief, mode, None, args["worktree"].as_bool().unwrap_or(false), verifies) {
            Ok(said) => ToolOutput::ok(format!("{said}. It is working; swarm_wait for its posts, or swarm_post to it.")),
            Err(e) => ToolOutput::err(e),
        }
    }
}

// ---------- The coordinator's tools ----------



fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

fn add_worktree(cwd: &Path, board: &Path, id: &str, name: &str) -> Result<PathBuf, String> {
    let root = PathBuf::from(git(cwd, &["rev-parse", "--show-toplevel"]).map_err(|_| "Worktrees need a git repository.".to_string())?.trim());
    let folder = board.join("worktrees").join(name);
    let branch = format!("swarm/{id}/{name}");
    git(&root, &["worktree", "add", "-b", &branch, &folder.to_string_lossy(), "HEAD"])?;
    // The same place inside the repository as the coordinator.
    Ok(cwd.strip_prefix(&root).map(|rel| folder.join(rel)).unwrap_or(folder))
}

/// The thread that sleeps on the board for one member and runs it when a post mentions it.
fn spawn_worker(m: &Member, board: Board) {
    let (name, models, on, mode, folder) = (m.name.clone(), m.models.clone(), m.on.clone(), m.mode.clone(), m.folder.clone());
    let (state, kill, doing, tokens) = (m.state.clone(), m.kill.clone(), m.doing.clone(), m.tokens.clone());
    board.set_state(&name, "waiting", &models[0], "");
    // A member is an agent like any other: it goes in the one registry beside this session and any task child,
    // so "what is running" has a single answer. Its own .state file stays for `bla swarm`.
    let agent = Arc::new(Mutex::new(crate::registry::Handle::start(
        &crate::registry::new_id(crate::registry::Kind::Member),
        crate::registry::Kind::Member,
        crate::registry::self_id().as_deref(),
        &name,
        &models[0],
    )));
    std::thread::spawn(move || {
        // Where this worker has read up to, in bytes. It used to be a count of posts, which meant every poll
        // parsed the whole board — twice a second, per member, for ever.
        let mut seen = 0u64;
        let mut session: Option<String> = None;
        while !kill.load(Ordering::Relaxed) {
            let (posts, next) = board.posts_from(seen);
            let new: Vec<&Post> = posts.iter().filter(|p| p.for_member(&name)).collect();
            if new.is_empty() {
                seen = next;
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            seen = next;
            *state.lock().unwrap() = State::Working;
            board.set_state(&name, "working", &models[*on.lock().unwrap()], "");
            agent.lock().unwrap().state(crate::registry::State::Working);
            let mut prompt = String::from("New posts on the board for you:\n");
            for p in &new {
                prompt.push_str(&p.line());
                prompt.push('\n');
            }
            prompt.push_str("\nDo what they ask; post to the board when you have something to report.");
            let before = board.seq_of(&name);
            // The model it is on, then the next ones when it fails; the session goes on with whichever answers, and
            // the member stays on that one.
            let mut result = Err(String::new());
            let mut failures = Vec::new();
            while !kill.load(Ordering::Relaxed) {
                let i = *on.lock().unwrap();
                // Another agent on this key may already have been refused by this model. Sitting out a short
                // hold beats spending a request to be told the same thing; a long one is worth moving for.
                match crate::pace::advise(&models[i]) {
                    crate::pace::Advice::Go => {}
                    crate::pace::Advice::Wait(_) => {
                        board.set_state(&name, "working", &models[i], "waiting out a rate limit");
                        agent.lock().unwrap().doing("waiting out a rate limit");
                        crate::pace::hold(&models[i], &kill);
                    }
                    crate::pace::Advice::Elsewhere(left) if failures.len() + 1 < models.len() => {
                        failures.push(format!("{} is rate limited for {}s", models[i], left.as_secs()));
                        *on.lock().unwrap() = (i + 1) % models.len();
                        continue;
                    }
                    // Nowhere left to go: wait it out rather than give up on the work.
                    crate::pace::Advice::Elsewhere(_) => {
                        board.set_state(&name, "working", &models[i], "waiting out a rate limit");
                        agent.lock().unwrap().doing("waiting out a rate limit");
                        while !kill.load(Ordering::Relaxed) && crate::pace::held_for(&models[i]).is_some() {
                            std::thread::sleep(Duration::from_millis(500));
                        }
                    }
                }
                agent.lock().unwrap().model(&models[i]);
                result = run_member(&name, &models[i], &mode, &folder, &board, &mut session, &prompt, &kill, &doing, &tokens, &agent);
                match &result {
                    Err(e) if !kill.load(Ordering::Relaxed) && failures.len() + 1 < models.len() => {
                        failures.push(format!("{}: {e}", models[i]));
                        *on.lock().unwrap() = (i + 1) % models.len();
                    }
                    _ => break,
                }
            }
            if let (Ok(_), false) = (&result, failures.is_empty()) {
                let _ = board.post(&name, &[COORDINATOR.into()], &format!("Switched to {} after {}.", models[*on.lock().unwrap()], failures.join("; ")), false);
            }
            let posted = board.seq_of(&name) > before;
            match result {
                // It said something but put nothing on the board: that is its report.
                Ok(answer) if !posted && !answer.trim().is_empty() => {
                    let _ = board.post(&name, &[COORDINATOR.into()], answer.trim(), false);
                }
                Ok(_) => {}
                Err(e) if kill.load(Ordering::Relaxed) => {
                    let _ = e;
                }
                // Out of quota, the model away: say so once and wait for the next post, without trying again.
                Err(e) => {
                    let _ = board.post(&name, &[COORDINATOR.into()], &format!("I stopped: {e}. I'll go on when someone posts to me."), false);
                    seen = board.posts_from(seen).1;
                }
            }
            doing.lock().unwrap().clear();
            if !kill.load(Ordering::Relaxed) {
                *state.lock().unwrap() = State::Waiting;
                board.set_state(&name, "waiting", &models[*on.lock().unwrap()], "");
                agent.lock().unwrap().state(crate::registry::State::Waiting);
            }
        }
        *state.lock().unwrap() = State::Killed;
        board.set_state(&name, "killed", &models[*on.lock().unwrap()], "");
        agent.lock().unwrap().state(crate::registry::State::Stopped);
    });
}

#[allow(clippy::too_many_arguments)]
fn run_member(
    name: &str,
    model: &str,
    mode: &str,
    folder: &Path,
    board: &Board,
    session: &mut Option<String>,
    prompt: &str,
    kill: &AtomicBool,
    doing: &Mutex<String>,
    tokens: &Mutex<u64>,
    agent: &Arc<Mutex<crate::registry::Handle>>,
) -> Result<String, String> {
    // What makes this a *member* rather than a one-off agent: it carries on its own conversation, and it is
    // reachable on the board. Everything else about running it is the same, and lives in one place now.
    let base = *tokens.lock().unwrap();
    let spent = Arc::new(Mutex::new(0u64));
    let counted = spent.clone();
    let seen_doing = Mutex::new(String::new());
    let spec = crate::child::Spec {
        prompt,
        model,
        // Its mode was chosen when it was added, so the member profile leaves the mode alone and only says what
        // a member may not be: no agents of its own, no team of its own, no writing to the shared memory.
        profile: crate::profile::Profile { mode: "", ..crate::profile::MEMBER },
        cwd: folder,
        resume: session.as_deref(),
        system: Some(MEMBER_GUIDE),
        env: vec![
            (ENV_BOARD.to_string(), board.dir.to_string_lossy().into_owned()),
            (ENV_NAME.to_string(), name.to_string()),
        ],
        timeout: RUN_TIMEOUT,
        log: board.log(name),
        quiet: true,
    };
    // The mode it was added with still has to reach it; the profile deliberately does not set one.
    let mode_args = ["--mode".to_string(), mode.to_string()];
    let report = crate::child::run_with(spec, &mode_args, agent, kill, &|v| {
        // The swarm's own state file, which `bla swarm` reads, wants these as they happen.
        match v["type"].as_str() {
            Some("tool_start") => {
                let line = format!("{} {}", v["name"].as_str().unwrap_or(""), v["summary"].as_str().unwrap_or(""));
                if *seen_doing.lock().unwrap() != line {
                    board.set_state(name, "working", v["model"].as_str().unwrap_or(""), &line);
                    *seen_doing.lock().unwrap() = line.clone();
                }
                *doing.lock().unwrap() = line;
            }
            Some("usage") => {
                *counted.lock().unwrap() += v["input"].as_u64().unwrap_or(0) + v["output"].as_u64().unwrap_or(0);
            }
            _ => {}
        }
    })?;
    *tokens.lock().unwrap() = base + *spent.lock().unwrap();
    if report.session.is_some() {
        *session = report.session;
    }
    let o = report.outcome;
    match report.stopped {
        Some(_) if kill.load(Ordering::Relaxed) => Err("removed".into()),
        Some(why) => Err(why),
        None if o.answer.trim().is_empty() && !o.errors.is_empty() => Err(o.errors.last().cloned().unwrap_or_default()),
        None => Ok(o.answer),
    }
}

struct PostTool {
    shared: Arc<Mutex<Shared>>,
}

impl Tool for PostTool {
    fn name(&self) -> &str {
        "swarm_post"
    }
    fn description(&self) -> &str {
        "Post to the swarm's board, mentioning who it is for. Mentioned members wake up and act on it."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"to": to_schema(), "text": {"type": "string"}}, "required": ["to", "text"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        format!("→ {}", to_arg(args).join(" "))
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let shared = self.shared.lock().unwrap();
        let Some(r) = shared.running.as_ref() else { return ToolOutput::err("No agents yet. Start one by giving the agent tool a name.") };
        let Some(text) = text_arg(args, "text") else { return ToolOutput::err("Write something.") };
        match r.board.post(COORDINATOR, &to_arg(args), text, false) {
            Ok(n) => ToolOutput::ok(format!("Posted #{n}.")),
            Err(e) => ToolOutput::err(e),
        }
    }
}

struct Wait {
    shared: Arc<Mutex<Shared>>,
}

impl Tool for Wait {
    fn name(&self) -> &str {
        "swarm_wait"
    }
    fn description(&self) -> &str {
        "Wait for posts to the coordinator (or @all) and return them with the roster. Also returns when every member is \
         idle and nothing new is for you (the work has stalled), or after timeout_seconds."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"timeout_seconds": {"type": "integer", "description": "Default 900"}}})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let timeout = Duration::from_secs(args["timeout_seconds"].as_u64().unwrap_or(900).clamp(5, 3 * 3600));
        let start = Instant::now();
        // A member that has just been posted to needs a moment to wake before "everyone is idle" means anything.
        let grace = Duration::from_secs(3);
        loop {
            {
                let mut shared = self.shared.lock().unwrap();
                let Some(r) = shared.running.as_mut() else { return ToolOutput::err("No swarm.") };
                // Read from where it left off without committing: waiting must not consume what it is only
                // peeking at, or a post would be dropped when the wait times out.
                let (posts, next) = r.board.posts_from(r.seen);
                let new: Vec<&Post> = posts.iter().filter(|p| p.for_member(COORDINATOR)).collect();
                let idle = start.elapsed() > grace && r.idle();
                if !new.is_empty() || idle || start.elapsed() > timeout || ctx.cancel.load(Ordering::Relaxed) {
                    // Everything since last time, so it also sees what members told each other.
                    let since: Vec<String> = posts.iter().filter(|p| !p.private).map(|p| p.line()).collect();
                    r.seen = next;
                    let why = if !new.is_empty() {
                        "New posts for you."
                    } else if idle {
                        "Every member is idle and nothing new is for you: if the work isn't done, it has stalled. Post to restart it, or finish."
                    } else if ctx.cancel.load(Ordering::Relaxed) {
                        "Stopped by the user."
                    } else {
                        "Nothing for you yet (timed out); members are still working."
                    };
                    let body = if since.is_empty() { "(no new posts)".to_string() } else { since.join("\n") };
                    return ToolOutput::ok(format!("{why}\n\n{body}\n\nRoster:\n{}", r.roster()));
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

struct Status {
    shared: Arc<Mutex<Shared>>,
}

impl Tool for Status {
    fn name(&self) -> &str {
        "swarm_status"
    }
    fn description(&self) -> &str {
        "The swarm's roster (who is working, waiting or killed, and on what) and its latest posts, without waiting."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn run(&self, _: &Value, _: &ToolCtx) -> ToolOutput {
        let shared = self.shared.lock().unwrap();
        match shared.running.as_ref() {
            Some(r) => ToolOutput::ok(board_text(r, 20)),
            None => ToolOutput::err("No swarm."),
        }
    }
}

/// Raises one member and sets it going. Shared by the `agent` tool and by a recipe, so a team written down and a team
/// the coordinator adds by hand are the same team, created the same way.
#[allow(clippy::too_many_arguments)]
fn add_member(
    r: &mut Running,
    own_model: &str,
    name: &str,
    brief: &str,
    mode: &str,
    asked_model: Option<&str>,
    worktree: bool,
    verifies: Vec<String>,
) -> Result<String, String> {
    if !valid_name(name) {
        return Err("Names are lowercase letters, digits and dashes, up to 32, and not all, coordinator or user.".into());
    }
    if r.members.iter().filter(|m| *m.state.lock().unwrap() != State::Killed).count() >= MAX_MEMBERS {
        return Err(format!("A swarm has at most {MAX_MEMBERS} members at a time. Remove one that is done first."));
    }
    if r.members.iter().any(|m| m.name == name) {
        return Err(format!("@{name} exists already (a removed member can't come back; pick another name)."));
    }
    // On another endpoint the aliases don't exist: there the coordinator's own model is the default.
    let blablador = MODELS.iter().any(|(m, _)| *m == own_model) || own_model.starts_with("alias-");
    if let Some(m) = asked_model.filter(|m| !blablador_models::is_chat_capable(m)) {
        return Err(format!("{m} can't chat."));
    }
    let models = if blablador { models_for(name, mode, asked_model) } else { vec![asked_model.unwrap_or(own_model).to_string()] };
    let folder = if worktree { add_worktree(&r.cwd, &r.board.dir, &r.id, name)? } else { r.cwd.clone() };
    r.board.post(COORDINATOR, std::slice::from_ref(&name.to_string()), &format!("Brief for @{name}: {brief}"), false)?;
    let member = Member {
        verifies,
        name: name.to_string(),
        models,
        on: Arc::default(),
        mode: mode.to_string(),
        folder: folder.clone(),
        worktree,
        state: Arc::new(Mutex::new(State::Waiting)),
        kill: Arc::new(AtomicBool::new(false)),
        doing: Arc::default(),
        tokens: Arc::default(),
    };
    spawn_worker(&member, r.board.clone());
    r.members.push(member);
    let place = if worktree { format!(" in its worktree {} (branch swarm/{}/{name})", folder.display(), r.id) } else { String::new() };
    Ok(format!("@{name} added and briefed{place}"))
}

/// What is still unverified: for each verifier, the members it checks whose latest word came after its latest
/// acceptance. Kept apart from the tool so it can be checked without a swarm running.
fn outstanding(posts: &[Post], verifiers: &[(String, Vec<String>)]) -> Vec<String> {
    let mut left = Vec::new();
    for (verifier, watched) in verifiers {
        // When it last accepted, and when each member it watches last said anything.
        let accepted = posts
            .iter()
            .filter(|p| &p.from == verifier && p.verdict.as_deref() == Some("accepted"))
            .map(|p| p.time)
            .max();
        for name in watched {
            let Some(said) = posts.iter().filter(|p| &p.from == name).map(|p| p.time).max() else { continue };
            match accepted {
                // Accepting before the work changed says nothing about the work as it stands now.
                Some(when) if when >= said => {}
                Some(_) => left.push(format!("@{verifier} accepted @{name}'s work, but @{name} has said something since")),
                None => left.push(format!("@{verifier} has not accepted @{name}'s work")),
            }
        }
    }
    left
}

/// The gate. A coordinator was *told* in its prompt to add a verifier and have it check the work; if it forgot,
/// the work was reported as finished and nothing said otherwise. This refuses while any declared verifier has
/// not accepted what it watches.
struct Done {
    shared: Arc<Mutex<Shared>>,
}

impl Tool for Done {
    fn name(&self) -> &str {
        "swarm_done"
    }
    fn description(&self) -> &str {
        "Say the swarm's work is finished. Refused while a verifier you added has not accepted the work it checks.          Call it before telling the user the work is done."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn run(&self, _: &Value, _: &ToolCtx) -> ToolOutput {
        let shared = self.shared.lock().unwrap();
        let Some(r) = shared.running.as_ref() else { return ToolOutput::err("No swarm.") };
        let verifiers: Vec<(String, Vec<String>)> =
            r.members.iter().filter(|m| !m.verifies.is_empty()).map(|m| (m.name.clone(), m.verifies.clone())).collect();
        let left = outstanding(&r.board.posts(), &verifiers);
        if left.is_empty() {
            return ToolOutput::ok("Verified. Report the outcome to the user, then remove the members.");
        }
        ToolOutput::err(format!(
            "Not yet verified:\n{}\n\nPost to the verifier and wait for it to accept, with board_verdict.",
            left.join("\n")
        ))
    }
}

struct Remove {
    shared: Arc<Mutex<Shared>>,
}

impl Tool for Remove {
    fn name(&self) -> &str {
        "swarm_remove"
    }
    fn description(&self) -> &str {
        "Remove a member for good (it can't be revived). A member with a worktree must have committed its work first; its \
         branch is kept, its worktree deleted. discard: true throws uncommitted changes away."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"name": {"type": "string"}, "discard": {"type": "boolean"}}, "required": ["name"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        format!("@{}", args["name"].as_str().unwrap_or_default())
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let name = args["name"].as_str().unwrap_or_default().trim_start_matches('@');
        let shared = self.shared.lock().unwrap();
        let Some(r) = shared.running.as_ref() else { return ToolOutput::err("No swarm.") };
        let Some(m) = r.members.iter().find(|m| m.name == name) else { return ToolOutput::err(format!("No member @{name}.")) };
        remove(m, args["discard"].as_bool().unwrap_or(false), &r.id).map(ToolOutput::ok).unwrap_or_else(ToolOutput::err)
    }
}

fn remove(m: &Member, discard: bool, id: &str) -> Result<String, String> {
    if m.worktree {
        let dirty = git(&m.folder, &["status", "--porcelain"]).map(|s| !s.trim().is_empty()).unwrap_or(false);
        if dirty && !discard {
            return Err(format!("@{} has uncommitted changes in {}. Have it commit, or pass discard: true.", m.name, m.folder.display()));
        }
    }
    m.kill.store(true, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(5);
    while *m.state.lock().unwrap() != State::Killed && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut note = String::new();
    if m.worktree {
        let root = git(&m.folder, &["rev-parse", "--show-toplevel"]).map(|s| s.trim().to_string()).unwrap_or_default();
        let common = git(&m.folder, &["rev-parse", "--git-common-dir"]).map(|s| s.trim().to_string()).unwrap_or_default();
        let main = Path::new(&common).parent().map(Path::to_path_buf).unwrap_or_default();
        match git(&main, &["worktree", "remove", "--force", &root]) {
            Ok(_) => note = format!(" Its worktree is gone; its work is on the branch swarm/{id}/{}.", m.name),
            Err(e) => note = format!(" Its worktree stays: {e}"),
        }
    }
    Ok(format!("@{} removed.{note}", m.name))
}

fn board_text(r: &Running, last: usize) -> String {
    let posts: Vec<Post> = r.board.posts().into_iter().filter(|p| !p.private).collect();
    let skip = posts.len().saturating_sub(last);
    let lines: Vec<String> = posts[skip..].iter().map(|p| crate::util::clip(&p.line(), 600).to_string()).collect();
    format!(
        "Swarm: {} ({} posts) · {}\n\nRoster:\n{}\n\n{}{}",
        r.board.title(),
        posts.len(),
        r.board.dir.display(),
        r.roster(),
        if skip > 0 { format!("… {skip} earlier posts\n") } else { String::new() },
        if lines.is_empty() { "No posts yet.".into() } else { lines.join("\n") }
    )
}

// ---------- A member's tools ----------

struct MemberPost {
    board: Board,
    name: String,
}

impl Tool for MemberPost {
    fn name(&self) -> &str {
        "board_post"
    }
    fn description(&self) -> &str {
        "Post to the swarm's shared board, mentioning who it is for: coordinator, another member, a group, or all."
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
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let Some(text) = text_arg(args, "text") else { return ToolOutput::err("Write something.") };
        let about = text_arg(args, "about").map(String::from);
        match self.board.post_about(&self.name, &to_arg(args), text, false, about) {
            Ok(n) => ToolOutput::ok(format!("Posted #{n}.")),
            Err(e) => ToolOutput::err(e),
        }
    }
}

/// Asks one member something and waits for its answer. Everything a worker needed from another worker used to
/// go back through the coordinator — a full coordinator turn to carry a question one way and an answer the
/// other, while both the asker and the answerer were already awake and looking at the same board.
struct MemberAsk {
    board: Board,
    name: String,
}

impl Tool for MemberAsk {
    fn name(&self) -> &str {
        "board_ask"
    }
    fn description(&self) -> &str {
        "Ask one member something and wait for its reply. Use it when you cannot get on without their answer; if you can          get on with other work, post instead and carry on. Returns their reply, or says nobody answered in time."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "to": {"type": "string", "description": "One member's name, without @"},
            "text": {"type": "string"},
            "timeout_seconds": {"type": "integer", "description": "Default 300"}
        }, "required": ["to", "text"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        format!("→ @{}", args["to"].as_str().unwrap_or_default().trim_start_matches('@'))
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(to) = text_arg(args, "to").map(|t| t.trim_start_matches('@').to_string()) else {
            return ToolOutput::err("Say who to ask.")
        };
        let Some(text) = text_arg(args, "text") else { return ToolOutput::err("Write the question.") };
        if to == self.name {
            return ToolOutput::err("That is you.");
        }
        // Note where the board ends before asking, so a reply this question gets is never confused with
        // something the same member said earlier.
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
            // Their answer, or anything else they addressed to me while I was waiting: either settles it, and
            // insisting on the marker would hang on a member that answered in its own words.
            if let Some(reply) = posts.iter().find(|p| p.from == to && (p.about.as_deref() == Some(mine.as_str()) || p.for_member(&self.name))) {
                return ToolOutput::ok(format!("@{} replied: {}", to, reply.text.trim()));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        ToolOutput::err(format!(
            "@{to} has not answered {mine} yet. It is on the board, so carry on with something else and look again with board_read."
        ))
    }
}

/// A verifier's judgement. Its acceptance is what `swarm_done` looks for, so it has to be a thing a member
/// does rather than a sentence it writes.
struct MemberVerdict {
    board: Board,
    name: String,
}

impl Tool for MemberVerdict {
    fn name(&self) -> &str {
        "board_verdict"
    }
    fn description(&self) -> &str {
        "For a verifier: accept or reject the work you checked. The swarm cannot be called done until you accept, so say          what was wrong when you reject, addressed to whoever wrote it."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "accepted": {"type": "boolean"},
            "text": {"type": "string", "description": "What you checked, and what was wrong if you rejected it"},
            "to": to_schema()
        }, "required": ["accepted", "text"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        if args["accepted"].as_bool() == Some(true) { "accepted".into() } else { "rejected".into() }
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let Some(text) = text_arg(args, "text") else { return ToolOutput::err("Say what you checked.") };
        let Some(accepted) = args["accepted"].as_bool() else { return ToolOutput::err("Say whether you accept it.") };
        let mut to = to_arg(args);
        if !to.iter().any(|t| t == COORDINATOR) {
            to.push(COORDINATOR.to_string());
        }
        let verdict = Some(if accepted { "accepted".to_string() } else { "rejected".to_string() });
        match self.board.post_full(&self.name, &to, text, false, None, verdict) {
            Ok(n) => ToolOutput::ok(format!("Posted #{n} as {}.", if accepted { "accepted" } else { "rejected" })),
            Err(e) => ToolOutput::err(e),
        }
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
        json!({"type": "object", "properties": {"since": {"type": "integer"}, "mine": {"type": "boolean", "description": "Only posts for me"}}})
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

impl Plugin for Swarm {
    fn name(&self) -> &str {
        "swarm"
    }
    fn description(&self) -> &str {
        "/swarm TASK: named workers and a verifier split a task and talk on one shared board; /swarm board"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        if let Some((board, name)) = &self.member {
            return vec![
                Arc::new(MemberPost { board: board.clone(), name: name.clone() }),
                Arc::new(MemberAsk { board: board.clone(), name: name.clone() }),
                Arc::new(MemberVerdict { board: board.clone(), name: name.clone() }),
                Arc::new(MemberRead { board: board.clone(), name: name.clone() }),
            ];
        }
        let s = &self.shared;
        vec![
            // One way to start an agent, named or not. `swarm_add` was the same thing for the named case and is
            // gone; `swarm_start` is gone too, since naming the first agent makes the board.
            Arc::new(AgentTool {
                shared: s.clone(),
                model: self.model.clone(),
                max_agents: self.max_agents,
                max_depth: self.max_depth,
            }),
            Arc::new(PostTool { shared: s.clone() }),
            Arc::new(Wait { shared: s.clone() }),
            Arc::new(Status { shared: s.clone() }),
            Arc::new(Done { shared: s.clone() }),
            Arc::new(Remove { shared: s.clone() }),
        ]
    }
    fn commands(&self) -> Vec<CommandSpec> {
        if self.member.is_some() {
            return Vec::new();
        }
        vec![CommandSpec {
            name: "swarm".into(),
            help: "TASK: a team of named workers on one board; /swarm recipes, /swarm recipe NAME TASK, /swarm board, /swarm tell NAME TEXT, /swarm stop".into(),
        }]
    }
    fn system_prompt(&self, _: &Session, sections: &mut Vec<String>) {
        match &self.member {
            Some((_, name)) => sections.push(format!("{MEMBER_GUIDE}\nYour name on the board is @{name}.")),
            None => sections.push(format!("{AGENT_GUIDE}\n\n{}",
                "You can raise a team of named workers on a shared board with the swarm_* tools, and `/swarm recipes` lists teams \
                 that are already written down. Do it when the user asks for one — `/swarm`, or in their own words (\"use a swarm\", \
                 \"split this between agents\") — and not otherwise: every member is a full agent, and they all spend the same \
                 per-minute request allowance as this conversation. For a job you can do yourself, do it yourself. If a task would \
                 genuinely go better with a team, say so in a sentence and let the user decide."
            )),
        }
    }
    fn command(&self, ctx: &Ctx, name: &str, args: &str, _: &mut Vec<Message>) -> Option<Result<CommandResult, String>> {
        if name != "swarm" || self.member.is_some() {
            return None;
        }
        let (word, rest) = args.split_once(' ').map(|(a, b)| (a, b.trim())).unwrap_or((args, ""));
        // Recipes are handled before the lock is taken, because raising the team takes it again.
        if word == "recipes" {
            let recipes = crate::recipe::all(&self.cwd, self.project_trusted);
            let lines: Vec<String> = recipes
                .iter()
                .map(|r| format!("  {:<10} {} — {} members", r.name, r.title, r.members.len()))
                .collect();
            return Some(Ok(CommandResult::Output(format!(
                "Teams you can start with /swarm recipe NAME TASK:\n{}",
                lines.join("\n")
            ))));
        }
        if word == "recipe" {
            let (recipe_name, task) = rest.split_once(' ').map(|(a, b)| (a.trim(), b.trim())).unwrap_or((rest, ""));
            if recipe_name.is_empty() {
                return Some(Err("/swarm recipe NAME TASK; /swarm recipes lists them.".into()));
            }
            if task.is_empty() {
                return Some(Err(format!("/swarm recipe {recipe_name} TASK — say what the team is to work on.")));
            }
            return Some(self.start_recipe(ctx, recipe_name, task));
        }
        let shared = self.shared.lock().unwrap();
        Some(match word {
            "" => Err("/swarm TASK starts one; /swarm recipes lists ready-made teams; /swarm board shows the board.".into()),
            "board" | "status" => match shared.running.as_ref() {
                Some(r) => Ok(CommandResult::Output(board_text(r, 40))),
                None => Ok(CommandResult::Output("No swarm in this conversation.".into())),
            },
            "tell" => {
                let (who, text) = rest.split_once(' ').unwrap_or((rest, ""));
                let who = who.trim_start_matches('@');
                match shared.running.as_ref() {
                    None => Err("No swarm.".into()),
                    Some(r) if !r.members.iter().any(|m| m.name == who) => Err(format!("No member @{who}.")),
                    Some(_) if text.trim().is_empty() => Err("/swarm tell NAME TEXT".into()),
                    Some(r) => r
                        .board
                        .post("user", &[who.to_string()], text.trim(), true)
                        .map(|_| CommandResult::Output(format!("Told @{who} (privately)."))),
                }
            }
            "stop" => match shared.running.as_ref() {
                None => Err("No swarm.".into()),
                Some(r) => {
                    r.members.iter().for_each(|m| m.kill.store(true, Ordering::Relaxed));
                    Ok(CommandResult::Output("Every member is stopping. Their worktrees and branches stay.".into()))
                }
            },
            _ => Ok(CommandResult::Prompt(format!("{GUIDE}\n\n{}\n\nThe task: {args}", models_guide()))),
        })
    }
    fn session_end(&self, _: &Session) {
        if let Some(r) = self.shared.lock().unwrap().running.as_ref() {
            r.members.iter().for_each(|m| m.kill.store(true, Ordering::Relaxed));
            let deadline = Instant::now() + Duration::from_secs(3);
            while r.members.iter().any(|m| *m.state.lock().unwrap() != State::Killed) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_reach_names_groups_and_all() {
        let p = |from: &str, to: &[&str]| Post { n: 1, seq: 1, about: None, verdict: None, from: from.into(), to: to.iter().map(|s| s.to_string()).collect(), text: String::new(), time: 0, private: false };
        assert!(p(COORDINATOR, &["parser"]).for_member("parser"));
        assert!(p(COORDINATOR, &["@fix"]).for_member("fix-2"));
        assert!(!p(COORDINATOR, &["fix"]).for_member("fixer"));
        assert!(p("verifier", &["all"]).for_member(COORDINATOR));
        assert!(!p("parser", &["all"]).for_member("parser"), "not its own post");
        assert_eq!(group("api-tests"), None);
        assert_eq!(group("verifier-1"), Some("verifier"));
        let d = blablador_models::DEFAULT_MODEL;
        assert_eq!(models_for("verifier-2", "yolo", None), [d, "alias-large", "alias-huge", "alias-code", "alias-fast"]);
        assert_eq!(models_for("scout", "plan", None)[..2], [d, "alias-large"]);
        assert_eq!(models_for("parser", "accept-edits", Some("alias-huge")), ["alias-huge", d, "alias-code", "alias-large", "alias-fast"]);
        assert!(!valid_name("All") && !valid_name("coordinator") && valid_name("fix-1"));
    }

    #[test]
    fn each_sender_numbers_its_own_posts() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        assert_eq!(board.post(COORDINATOR, &["@parser".into()], "Brief", false), Ok(1));
        // The parser's first post is its own #1, whatever anyone else has said: a board-wide number would need
        // every writer to agree on it, which processes on two machines could not.
        assert_eq!(board.post("parser", &["coordinator".into(), "verifier".into()], "Done", false), Ok(1));
        assert_eq!(board.post("parser", &["coordinator".into()], "And again", false), Ok(2));
        assert!(board.post("parser", &[], "nobody", false).is_err());
        let posts = board.posts();
        assert_eq!(posts[1].line(), "@parser#1 → @coordinator @verifier: Done");
        assert_eq!(board.seq_of("parser"), 2, "its own count, without reading the board");
        assert_eq!(board.seq_of("nobody-here"), 0);
        assert!(posts[1].for_member("verifier") && !posts[0].for_member(COORDINATOR));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The gate. A coordinator that never had its verifier check the work cannot report the work as finished.
    #[test]
    fn work_is_not_done_until_the_verifier_accepts() {
        let at = |from: &str, time: u64, verdict: Option<&str>| Post {
            n: 1,
            seq: 1,
            about: None,
            verdict: verdict.map(String::from),
            from: from.into(),
            to: vec![COORDINATOR.into()],
            text: String::new(),
            time,
            private: false,
        };
        let watches = vec![("verifier".to_string(), vec!["parser".to_string()])];

        // The worker reported and nobody checked it.
        let posts = vec![at("parser", 10, None)];
        assert_eq!(outstanding(&posts, &watches).len(), 1, "unverified work is not done");

        // The verifier accepted afterwards.
        let posts = vec![at("parser", 10, None), at("verifier", 20, Some("accepted"))];
        assert!(outstanding(&posts, &watches).is_empty(), "accepted after the work: done");

        // It accepted, and then the worker changed something.
        let posts = vec![at("parser", 10, None), at("verifier", 20, Some("accepted")), at("parser", 30, None)];
        assert_eq!(outstanding(&posts, &watches).len(), 1, "an acceptance does not cover work done after it");

        // Rejection is not acceptance.
        let posts = vec![at("parser", 10, None), at("verifier", 20, Some("rejected"))];
        assert_eq!(outstanding(&posts, &watches).len(), 1);

        // Nobody was asked to verify anything, so there is nothing to wait for.
        assert!(outstanding(&posts, &[]).is_empty());

        // A member that has not said anything yet is not holding the gate shut.
        assert!(outstanding(&[at("verifier", 5, None)], &watches).is_empty());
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

    /// A swarm nobody has joined yet has not stalled, it has not begun. `swarm_wait` called between
    /// a swarm existed but nobody had joined it yet used to report that the work had stalled.
    #[test]
    fn an_empty_swarm_is_not_idle() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let running = Running { id: "x".into(), board: Board { dir: dir.clone() }, cwd: dir.clone(), members: Vec::new(), seen: 0 };
        assert!(!running.idle(), "no members means not started, not stalled");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A reader takes what arrived since it last looked, not the whole board. This is what stops every member
    /// re-parsing the whole conversation twice a second.
    #[test]
    fn a_reader_picks_up_where_it_left_off() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        board.post(COORDINATOR, &["parser".into()], "First", false).unwrap();
        let (first, mark) = board.posts_from(0);
        assert_eq!(first.len(), 1);
        assert_eq!(board.posts_from(mark).0.len(), 0, "nothing new yet");
        board.post(COORDINATOR, &["parser".into()], "Second", false).unwrap();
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
        board.post(COORDINATOR, &["parser".into()], "First", false).unwrap();
        // As a torn concurrent write would leave it.
        let mut file = std::fs::OpenOptions::new().append(true).open(board.file()).unwrap();
        file.write_all(b"{\"from\":\"parser\",\"to\":[\"coord\n").unwrap();
        drop(file);
        board.post(COORDINATOR, &["parser".into()], "Third", false).unwrap();
        let posts = board.posts();
        assert_eq!(posts.len(), 2, "the broken line is skipped");
        assert_eq!(posts[1].text, "Third");
        assert_eq!(posts[1].n, 2, "still the coordinator's second post, not renumbered to the first");
        let _ = std::fs::remove_dir_all(dir);
    }
}
