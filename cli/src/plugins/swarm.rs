//! Swarms, after Antigravity's `/swarm`: the conversation becomes a coordinator that splits a task into pieces
//! that don't collide, briefs named workers (`@parser`, `@fix-1`…) and a `@verifier` for every two to four of
//! them, and judges what comes back. Everyone talks on one shared board, in order, with `@name`, `@group` (the
//! name without its `-n`, so `@fix` reaches `@fix-1` to `@fix-4`) and `@all`; nobody talks in private, except the
//! user with `/swarm tell`.
//!
//! The board is `~/.bla/swarms/<id>/board.jsonl`, one post per line; a post's number is its line. Beside it, `owner`
//! holds the registry id of the conversation that raised it, which is how `/swarm board` finds a conversation's
//! own board again after it has quit and been resumed. Each worker is a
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
fn within_a_post(text: &str) -> Result<(), String> {
    let length = text.chars().count();
    if length > MAX_POST {
        return Err(format!(
            "That post is {length} characters and the board takes {MAX_POST}. A post is a message, not the work: \
             write the long part with artifact_write and post the path, or say the short version."
        ));
    }
    Ok(())
}
/// One wake-up of one worker: a run that goes on longer is stopped.
const RUN_TIMEOUT: Duration = Duration::from_secs(60 * 60);

pub const GUIDE: &str = "You are the coordinator of a swarm. Don't do the technical work yourself: split it, brief, judge, report.\n\
1. Split the task into pieces that don't collide (one worker per file, package or question). For each, call agent with a \
name (parser, api-tests, docs; a pool of similar workers as fix-1, fix-2… so @fix reaches them all) and a brief that says \
what it owns, what it must not touch, and what done means. The first named agent makes the board. Read-only investigators \
get kind explore.\n\
2. Add a verifier (name verifier, or verifier-1…) for every 2 to 4 workers, giving it `verifies` with the names it checks: it \
reads the diffs, runs the tests and reports problems to the worker that wrote the code, which fixes them. It can run on another \
model. Naming them in `verifies` is what makes it a rule: swarm_done refuses while a verifier has not accepted.\n\
Members share one web search service, which refuses everyone for minutes when it is asked too fast: tell researchers \
to search a few times, read the pages they find, and report what they couldn't check rather than keep searching.\n\
3. When several workers edit or build at once, give each worktree: true, and have them commit before you remove them; \
then merge their branches.\n\
4. swarm_wait for the board, judge what comes back, swarm_post corrections, and repeat until the work is done and verified. \
When swarm_wait says everyone is idle, the work has stalled: restart it with a post. Remove workers that are done.\n\
5. Call swarm_done before you say the work is finished: it refuses while a verifier has not accepted what it checks, and tells \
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
called finished until you accept it. An acceptance goes to the coordinator alone, so don't write to the workers about it: every post \
to a member wakes it, and whatever it says next counts as new work that you would have to accept again. If a result is long, write \
it with artifact_write and post the path instead of the whole thing.";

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
    /// Its brief, when it was held back rather than posted — given to it on its first real wake-up instead.
    held: Option<String>,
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

    /// What the team has cost, and how much of it went on talking.
    ///
    /// A swarm's whole claim is that several agents beat one, and the only way to see whether it did is to see
    /// what it spent. Hugging Face's figures put a plain message board *below* four independent attempts at the
    /// same token budget — the cost of coordinating is the thing that decides it — and bla had every member's
    /// spend already and showed it nowhere a person would look. The share spent on posts is a rough count from
    /// their length, not a measurement, and says so.
    fn spending(&self, posts: &[Post]) -> String {
        let spent: u64 = self.members.iter().map(|m| *m.tokens.lock().unwrap()).sum();
        if spent == 0 {
            return "Nothing spent yet.".into();
        }
        let mut most: Vec<(String, u64)> = self.members.iter().map(|m| (m.name.clone(), *m.tokens.lock().unwrap())).collect();
        most.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
        let biggest: Vec<String> =
            most.iter().filter(|(_, t)| *t > 0).take(4).map(|(name, t)| format!("@{name} {}", crate::util::short(*t))).collect();
        // About four characters to a token, which is the ratio bla assumes anywhere it has not measured one.
        let said: usize = posts.iter().map(|p| p.text.chars().count()).sum::<usize>() / 4;
        let share = if spent == 0 { 0 } else { (said as u64 * 100 / spent).min(100) };
        format!(
            "{} tokens across {} members — {}\nRoughly {} of it on the board itself (~{share}% of the spend; counted from the posts' length, not measured).",
            crate::util::short(spent),
            self.members.len(),
            biggest.join(" · "),
            crate::util::short(said as u64),
        )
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
            .and_then(|_| claim(&dir, crate::registry::self_id()))
            .map_err(|e| format!("can't make the board: {e}"))?;
        let board = Board { dir };
        shared.running = Some(Running { id: id.clone(), board, cwd: self.cwd.clone(), members: Vec::new(), seen: 0 });
        let r = shared.running.as_mut().expect("just set");
        let mut added = Vec::new();
        for member in &recipe.members {
            let mode = member.mode.as_deref().unwrap_or("accept-edits");
            match add_member(r, &self.model, &member.name, &member.brief, mode, member.model.as_deref(), member.worktree, member.verifies.clone(), member.wait) {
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

/// A list of names the way a model writes one: an array, or a string such as `fix-1, fix-2`.
fn list_arg(args: &Value, key: &str) -> Vec<String> {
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
    json!({"type": "array", "items": {"type": "string"}, "description": "Names without @: a member, a group (fix for fix-1…), coordinator, or all"})
}

/// The members a verifier checks, as written in the `verifies` argument: lowercase, without the `@`.
fn verifies_arg(args: &Value) -> Vec<String> {
    list_arg(args, "verifies").into_iter().map(|v| v.trim().trim_start_matches('@').to_lowercase()).filter(|v| !v.is_empty()).collect()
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
        "Start an agent: a fresh copy of you with its own context (kind explore is read-only and several run at once; kind \
         general may edit files). It runs in the background and this returns at once with a job id, so you and the user can \
         carry on: bash_output reads what it has said so far, bash_kill stops it, /jobs shows it. There is no waiting for \
         one — when it finishes, its answer arrives as a message to you, so start it, get on with something else, and read \
         the answer when it comes. With a name it instead joins the shared board as @name, keeps its own conversation, and \
         you coordinate it with the swarm_* tools."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "description": {"type": "string", "description": "A few words on what it does, shown to the user"},
            "prompt": {"type": "string", "description": "The full brief: goal, context, where to look, what to report"},
            "kind": {"type": "string", "enum": ["explore", "general"]},
            "name": {"type": "string", "description": "Lowercase, e.g. parser or fix-1. Giving one makes it a lasting member of the board instead of a job you wait for"},
            // The three below are for a named agent only. They were arguments of `swarm_add`, and the one tool that
            // replaced it read them but never listed them, so a model had no way to know they were there: a
            // verifier could not be made a rule (`swarm_done` then said "Verified" to anything), a worker could not
            // be given its own worktree, and the model-per-job guidance had nothing to act on.
            "verifies": {"type": "array", "items": {"type": "string"}, "description": "Named agents only: for a verifier, the names of the members it checks (without @). swarm_done refuses until it has accepted what they did."},
            "worktree": {"type": "boolean", "description": "Named agents only: its own git worktree and branch, for members that edit or build at the same time"},
            "model": {"type": "string", "description": "Named agents only: by its job, as in the model guide. Leave it out unless the job needs a particular one"}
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
        let id = crate::registry::new_id();
        let kind = args["kind"].as_str().unwrap_or("explore");
        let described = args["description"].as_str().unwrap_or(kind);
        let handle = Arc::new(Mutex::new(crate::registry::Handle::start(
            &id,
            crate::registry::Kind::Task,
            crate::registry::self_id().as_deref(),
            described,
            &self.model,
        )));
        handle.lock().unwrap().under(profile.name);
        handle.lock().unwrap().state(crate::registry::State::Working);

        // An agent is a background job like any other. It is put in the table whichever way it was asked for,
        // so /jobs shows it while it works, bash_output reads what it has said so far, and bash_kill stops it.
        // Waiting for it is then a choice the caller makes, not something the shape of the code forces.
        let (model, cwd, prompt_text) = (self.model.clone(), ctx.cwd.to_path_buf(), prompt.to_string());
        let agent_id = id.clone();
        let watching = handle.clone();
        // Nobody waits on the far end any more; the sender is kept so the closure's shape is unchanged and
        // the outcome has somewhere to go if a caller is ever added back.
        let (done, _answered) = std::sync::mpsc::channel::<(crate::child::Outcome, Option<String>, Option<String>)>();
        // A hook can refuse an agent before it starts, the way PreToolUse refuses a tool. The surface is the
        // same shell-hook configuration as every other event, so there is nothing new to learn to use it.
        let about = json!({"agent_id": id, "name": described, "kind": kind, "model": self.model, "prompt": prompt});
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
                .and_then(|_| claim(&dir, crate::registry::self_id()))
            {
                return ToolOutput::err(format!("can't make the board: {e}"));
            }
            shared.running = Some(Running { id, board: Board { dir }, cwd: ctx.cwd.to_path_buf(), members: Vec::new(), seen: 0 });
        }
        let Some(r) = shared.running.as_mut() else { return ToolOutput::err("The board could not be started.") };
        // careful, not plan: plan refuses every command, so a reader could open whole files and never grep. It
        // still declines anything that changes one, and a member has nobody to ask for an exception.
        let mode = if args["kind"].as_str() == Some("general") { "accept-edits" } else { "careful" };
        let verifies = verifies_arg(args);
        match add_member(r, &self.model, name, brief, mode, text_arg(args, "model"), args["worktree"].as_bool().unwrap_or(false), verifies, false) {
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

/// Every member's stop switch, by the registry id of the agent it is.
///
/// A member is a thread the coordinator owns rather than an entry in the job table, so `/jobs` could list one —
/// the registry knows about it — and then had nothing to end it with: pressing `k` on a member said "use
/// /swarm remove" and left the person to type it. Anything that runs and is listed has to be stoppable from the
/// page that lists it, so the switch is put where a page can reach it. Nothing else here is global: the board,
/// the roster and the members themselves stay with the conversation that raised them.
fn stoppers() -> &'static Mutex<Vec<(String, Arc<AtomicBool>)>> {
    static STOPPERS: std::sync::OnceLock<Mutex<Vec<(String, Arc<AtomicBool>)>>> = std::sync::OnceLock::new();
    STOPPERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Stops the swarm member with this registry id, if it is one. The member reports its own ending on the board
/// and in the registry, the same as if its work had finished.
pub fn stop_member(agent: &str) -> Option<String> {
    let found = stoppers().lock().unwrap().iter().find(|(id, _)| id == agent).map(|(_, kill)| kill.clone())?;
    if found.swap(true, Ordering::Relaxed) {
        return Some("It is already stopping.".into());
    }
    Some("Stopping it. Its worktree and branch, if it has them, stay.".into())
}

/// The thread that sleeps on the board for one member and runs it when a post mentions it.
fn spawn_worker(m: &Member, board: Board) {
    let (name, models, on, mode, folder) = (m.name.clone(), m.models.clone(), m.on.clone(), m.mode.clone(), m.folder.clone());
    let (state, kill, doing, tokens) = (m.state.clone(), m.kill.clone(), m.doing.clone(), m.tokens.clone());
    // A brief that was not posted, because posting it would have started this member before there was anything
    // for it to do. It goes at the top of whatever first wakes it instead, so it is told what it is for and what
    // is being asked of it in the same breath.
    let mut held = m.held.clone();
    board.set_state(&name, "waiting", &models[0], "");
    // A member is an agent like any other: it goes in the one registry beside this session and any task child,
    // so "what is running" has a single answer. Its own .state file stays for `bla swarm`.
    let agent_id = crate::registry::new_id();
    let agent = Arc::new(Mutex::new(crate::registry::Handle::start(
        &agent_id,
        crate::registry::Kind::Member,
        crate::registry::self_id().as_deref(),
        &name,
        &models[0],
    )));
    // So `k` on its page can end it: the id a page shows is the id a page can stop.
    stoppers().lock().unwrap().push((agent_id.clone(), kill.clone()));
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
            let mut prompt = String::new();
            if let Some(brief) = held.take() {
                prompt.push_str(&format!("Your brief: {brief}\n\n"));
            }
            prompt.push_str("New posts on the board for you:\n");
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
        // Nothing left to stop, so the switch goes: a list of them that only grows would offer to end members
        // that ended long ago.
        stoppers().lock().unwrap().retain(|(id, _)| id != &agent_id);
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
        if let Err(why) = within_a_post(text) {
            return ToolOutput::err(why);
        }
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
    wait: bool,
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
    // Posting the brief is what starts a member, so a member that must not start yet keeps it instead.
    if !wait {
        r.board.post(COORDINATOR, std::slice::from_ref(&name.to_string()), &format!("Brief for @{name}: {brief}"), false)?;
    }
    let member = Member {
        held: wait.then(|| brief.to_string()),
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
    let how = if wait { "added, waiting for its first post" } else { "added and briefed" };
    Ok(format!("@{name} {how}{place}"))
}

/// What is still unverified: for each verifier, the members it checks that it has not accepted, or that have
/// asked it to look again since. Kept apart from the tool so it can be checked without a swarm running.
///
/// An acceptance is invalidated only by a later post the member addressed **to that verifier** — not by any post
/// at all. The stricter rule reopened the gate on a worker saying "acknowledged, nothing further needed", which
/// cannot be told apart from new work by its timestamp; the coordinator then asked for another acceptance, which
/// produced another acknowledgement, and a one-file task cost six extra model requests on a loop that ended only
/// because the worker ran out of things to say. A worker that has really redone something tells its verifier, by
/// name or `@all`, because that is what its brief asks of it; a worker replying to the coordinator is the
/// coordinator's business, and the coordinator is the one calling `swarm_done`.
fn outstanding(posts: &[Post], verifiers: &[(String, Vec<String>)]) -> Vec<String> {
    let mut left = Vec::new();
    for (verifier, watched) in verifiers {
        let accepted = posts
            .iter()
            .filter(|p| &p.from == verifier && p.verdict.as_deref() == Some("accepted"))
            .map(|p| p.time)
            .max();
        for name in watched {
            // Anything at all from the member: without it there is no work to have verified.
            if !posts.iter().any(|p| &p.from == name) {
                continue;
            }
            // And the last time it put something in front of this verifier.
            let asked = posts.iter().filter(|p| &p.from == name && p.for_member(verifier)).map(|p| p.time).max();
            match (accepted, asked) {
                (None, _) => left.push(format!("@{verifier} has not accepted @{name}'s work")),
                (Some(when), Some(asked)) if asked > when => {
                    left.push(format!("@{verifier} accepted @{name}'s work, but @{name} has asked it to look again since"))
                }
                (Some(_), _) => {}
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
    // The same question `swarm_done` asks, answered on the page: a person watching a swarm wants to know what is
    // holding it up, and until now the only way to find out was to be the model and call the tool.
    let verifiers: Vec<(String, Vec<String>)> =
        r.members.iter().filter(|m| !m.verifies.is_empty()).map(|m| (m.name.clone(), m.verifies.clone())).collect();
    let gate = if verifiers.is_empty() {
        "Nobody has been given anything to verify, so swarm_done is not held up.".to_string()
    } else {
        match outstanding(&r.board.posts(), &verifiers) {
            left if left.is_empty() => "Everything a verifier watches has been accepted.".into(),
            left => left.join("\n"),
        }
    };
    board_page(&r.board, "", &r.roster(), Some(&gate), Some(&r.spending(&r.board.posts())), last)
}

/// How many lines of a post are shown before the rest is folded away. The same three as everywhere else bla
/// folds something long, so a board reads like the rest of a conversation rather than like a log file.
const POST_LINES: usize = 3;

/// How many posts a board page ends with: about a screen, so what is above them is still on it.
const SHOWN_POSTS: usize = 12;

/// A board as `/swarm board` prints it.
///
/// A status page, not a chat log. It used to print every post as one long `@from#n → @to: text` paragraph,
/// wrapped across four lines and clipped mid-sentence at 600 characters, with no times and nothing to separate
/// one post from the next — so the questions a person actually opens it with (who is alive, who is stuck, what
/// verification is waiting on, how much has been spent talking) were answerable only by reading all of it. So
/// the counts come first, then who is on it, then what the gate says, and the posts last: a time, an aligned
/// sender, and the text indented under it, folded like anything else long.
///
/// `note` is a line about the board itself, such as that nothing is running it now; empty for the one this
/// conversation runs. `gate` is what verification is waiting on, where that is known — it is not, for a board
/// read back from disk, because who verifies whom lives in the running swarm and not in the files.
fn board_page(board: &Board, note: &str, roster: &str, gate: Option<&str>, spent: Option<&str>, last: usize) -> String {
    let posts: Vec<Post> = board.posts().into_iter().filter(|p| !p.private).collect();
    let skip = posts.len().saturating_sub(last);
    let now = now();
    let mut out = vec![format!("Swarm: {}  ·  {}", board.title(), board.dir.display())];
    // The one line that answers "is anything happening": how much has been said, by how many, and how long ago.
    let who = posts.iter().map(|p| p.from.as_str()).collect::<std::collections::BTreeSet<_>>().len();
    let quiet = posts.iter().map(|p| p.time).max().map(|t| ago(now, t)).unwrap_or_else(|| "nothing yet".into());
    out.push(format!("{} posts · {who} talking · last {quiet}", posts.len()));
    if !note.trim().is_empty() {
        out.push(note.trim().to_string());
    }
    out.push(String::new());
    out.push("Members".into());
    out.extend(roster.lines().map(|l| format!("  {l}")));
    if let Some(spent) = spent {
        out.push(String::new());
        out.push("Spent".into());
        out.extend(spent.lines().map(|l| format!("  {l}")));
    }
    if let Some(gate) = gate {
        out.push(String::new());
        out.push("Verification".into());
        out.extend(gate.lines().map(|l| format!("  {l}")));
    }
    out.push(String::new());
    out.push(if posts.is_empty() { "No posts yet.".into() } else { format!("Posts ({} of {})", posts.len() - skip, posts.len()) });
    if skip > 0 {
        out.push(format!("  … {skip} earlier, in {}", board.dir.join("board.jsonl").display()));
    }
    let width = page_width();
    for p in &posts[skip..] {
        out.push(said(p, now, width));
    }
    out.join("\n")
}

/// One post: who and when on the first line, what they said indented under it.
///
/// Wrapped here rather than left to the screen. A long line handed to the transcript wraps at column zero, which
/// puts the second half of a post hard against the left margin and undoes the indent that said which post it
/// belonged to — the thing that made the old page unreadable in the first place.
fn said(p: &Post, now: u64, width: usize) -> String {
    const INDENT: &str = "        ";
    let to = p.to.iter().map(|t| format!("@{}", t.trim_start_matches('@'))).collect::<Vec<_>>().join(" ");
    // A verdict is the thing a reader is hunting for, so it goes where the eye already is rather than inside
    // the prose: an acceptance is what decides whether the work can be called done.
    let verdict = p.verdict.as_deref().map(|v| format!("  [{}]", v.to_uppercase())).unwrap_or_default();
    let about = p.about.as_deref().map(|a| format!(" (answering {a})")).unwrap_or_default();
    let head = format!("@{}#{} → {to}{about}{verdict}", p.from, p.n);
    let mut lines = vec![format!("  {:>11}  {}", ago(now, p.time), crate::util::clip(&head, width.saturating_sub(15)))];
    let body = width.saturating_sub(INDENT.len()).max(20);
    let wrote: Vec<String> = p.text.trim().lines().filter(|l| !l.trim().is_empty()).flat_map(|l| crate::picker::wrap(l.trim(), body)).collect();
    lines.extend(wrote.iter().take(POST_LINES).map(|l| format!("{INDENT}{l}")));
    if wrote.len() > POST_LINES {
        lines.push(format!("{INDENT}… {} more lines", wrote.len() - POST_LINES));
    }
    lines.join("\n")
}

/// How wide to lay the page out. The command runs in the terminal that asked for it, so the terminal is the
/// honest answer; a pipe or `--json` has no size, and 100 is a sane page either way.
///
/// Four columns short of the terminal, because the transcript draws inside a border and a line laid out to the
/// full width wraps one word onto the margin — which is the fault this wrapping exists to avoid.
fn page_width() -> usize {
    ratatui::crossterm::terminal::size().map(|(w, _)| w as usize).unwrap_or(100).clamp(40, 120) - 4
}

// ---------- Boards on disk ----------

/// Where every board lives.
fn swarms_dir() -> PathBuf {
    crate::util::bla_home().join("swarms")
}

/// Records which conversation raised a board, so that conversation can find it again after it has quit and been
/// resumed. The name is the registry id of the agent that is making it — the one thing both creation paths know —
/// and a resumed conversation keeps its id. Nothing is written when there is no id to write (a test, a bare
/// process), and a board without one still reads; it just belongs to nobody in particular.
fn claim(dir: &Path, owner: Option<String>) -> std::io::Result<()> {
    match owner {
        Some(owner) => std::fs::write(dir.join("owner"), owner),
        None => Ok(()),
    }
}

/// One board found on disk.
#[derive(Debug, PartialEq)]
struct Listed {
    id: String,
    dir: PathBuf,
    title: String,
    /// The registry id of the conversation that raised it, when it was recorded.
    owner: Option<String>,
    /// Seconds since the epoch of its last post, as far as the file says.
    touched: u64,
    /// The process that raised it.
    pid: Option<u32>,
}

impl Listed {
    /// The chat that raised it is still a live process, so it may still be going. Asked only of the boards that
    /// are shown: each answer is a process spawned.
    fn live(&self) -> bool {
        self.pid.is_some_and(crate::audit::alive)
    }
}

/// Every board under `root`, newest first. Boards are append-only, so a file's own modification time is the
/// moment of its last post and no board has to be read to be placed.
fn boards_in(root: &Path) -> Vec<Listed> {
    let mut list: Vec<Listed> = std::fs::read_dir(root)
        .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.join("board.jsonl").is_file()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| {
            let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
            let touched = std::fs::metadata(dir.join("board.jsonl"))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            Listed {
                id: dir.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                title: read("title").unwrap_or_default(),
                owner: read("owner"),
                pid: read("pid").and_then(|p| p.parse().ok()),
                touched,
                dir,
            }
        })
        .collect();
    list.sort_by(|a, b| b.touched.cmp(&a.touched).then_with(|| b.id.cmp(&a.id)));
    list
}

/// The newest board that one of `mine` raised. `mine` is every id this conversation has answered to.
fn owned_by<'a>(boards: &'a [Listed], mine: &[String]) -> Option<&'a Listed> {
    boards.iter().find(|b| b.owner.as_ref().is_some_and(|o| mine.contains(o)))
}

/// The board a person meant: its whole id, or a part of it that only one board has.
fn find_board<'a>(boards: &'a [Listed], what: &str) -> Result<&'a Listed, String> {
    let what = what.trim();
    if let Some(exact) = boards.iter().find(|b| b.id == what) {
        return Ok(exact);
    }
    let near: Vec<&Listed> = boards.iter().filter(|b| b.id.contains(what)).collect();
    match near.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("No board matches {what}. /swarm board lists the ones there are.")),
        many => Err(format!(
            "{what} could mean any of {}. Use more of the id.",
            many.iter().take(6).map(|b| b.id.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// How long ago, in the way the rest of bla says it.
fn ago(now: u64, then: u64) -> String {
    format!("{} ago", crate::picker::spell_duration(now.saturating_sub(then) as i64))
}

/// What to say when this conversation has no board of its own: which boards there are, how recent, and how to
/// read one. A bare "no swarm" was a dead end for someone who had just watched one run in another window.
fn listing(boards: &[Listed], now: u64) -> String {
    if boards.is_empty() {
        return "No swarm has run on this machine yet. /swarm TASK starts one, /swarm recipes lists ready-made teams.".into();
    }
    const SHOWN: usize = 8;
    let rows: Vec<String> = boards
        .iter()
        .take(SHOWN)
        .map(|b| {
            let posts = Board { dir: b.dir.clone() }.posts().iter().filter(|p| !p.private).count();
            let title = if b.title.is_empty() { "untitled".to_string() } else { crate::util::clip(&b.title, 60).to_string() };
            format!("  {}  {:<11} {:>3} posts  {title}", b.id, if b.live() { "running".to_string() } else { ago(now, b.touched) }, posts)
        })
        .collect();
    let more = if boards.len() > SHOWN { format!("\n  … and {} older ones (`bla swarm list` shows every one)", boards.len() - SHOWN) } else { String::new() };
    format!(
        "This conversation has not run a swarm. Boards on this machine, newest first:\n{}{more}\n\n\
         /swarm board ID reads one here (any part of the ID that only one board has will do). `bla swarm ID` in another terminal \
         watches one live. /swarm TASK starts a new one.",
        rows.join("\n")
    )
}

/// Which board `/swarm board` is about.
#[derive(Debug, PartialEq)]
enum Shown<'a> {
    /// The one this process is running: its members are threads here, so the roster is exact.
    Live,
    /// One on disk.
    Saved(&'a Listed),
    /// None in particular: say which there are.
    List,
}

/// Asked for by name, that board. Otherwise the one running here, else the one this conversation raised before
/// (it may have quit and been resumed since), else a list. `running` is the id of the board this process runs.
fn which_board<'a>(running: Option<&str>, boards: &'a [Listed], mine: &[String], asked: &str) -> Result<Shown<'a>, String> {
    let asked = asked.trim();
    if !asked.is_empty() {
        return match find_board(boards, asked) {
            Ok(b) if running == Some(b.id.as_str()) => Ok(Shown::Live),
            Ok(b) => Ok(Shown::Saved(b)),
            // Raised a moment ago and not written to yet, so it is not on disk to be found.
            Err(_) if running.is_some_and(|r| r.contains(asked)) => Ok(Shown::Live),
            Err(e) => Err(e),
        };
    }
    if running.is_some() {
        return Ok(Shown::Live);
    }
    Ok(owned_by(boards, mine).map(Shown::Saved).unwrap_or(Shown::List))
}

/// `/swarm board [ID]`. It used to read only what this process was running, so any conversation that was not
/// coordinating at that moment — a new one, or one resumed after the swarm finished — said there was no swarm
/// while the boards sat on disk.
fn board_command(running: Option<&Running>, session: &str, asked: &str) -> Result<String, String> {
    let boards = boards_in(&swarms_dir());
    // Everything this conversation answers to: this process's own id, and the record that points at its session.
    let mut mine: Vec<String> = crate::registry::self_id().into_iter().collect();
    mine.extend(crate::registry::for_session(session).map(|a| a.id));
    Ok(match which_board(running.map(|r| r.id.as_str()), &boards, &mine, asked)? {
        // A screenful. Forty posts at three lines each scrolled the counts, the roster and the gate — the part
        // worth having — off the top of the page before the reader saw them, which is the opposite of the point.
        Shown::Live => running.map(|r| board_text(r, SHOWN_POSTS)).unwrap_or_default(),
        Shown::Saved(b) => saved_board_text(b, SHOWN_POSTS),
        Shown::List => listing(&boards, now()),
    })
}

/// Who was on a board and what each last said, from the state files its members left. Only what was last
/// written: the board has no process of its own to ask.
fn saved_roster(board: &Board) -> String {
    let posts = board.posts();
    let mut names: Vec<String> = std::fs::read_dir(board.dir.join("logs"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".state").map(String::from))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    if names.is_empty() {
        return "Nobody was recorded on it.".into();
    }
    names
        .iter()
        .map(|name| {
            let saved = std::fs::read_to_string(board.dir.join("logs").join(format!("{name}.state"))).unwrap_or_default();
            let mut lines = saved.lines();
            let (state, model) = (lines.next().unwrap_or("?"), lines.next().unwrap_or(""));
            let last = posts.iter().rev().find(|p| &p.from == name).map(|p| format!("#{}", p.n)).unwrap_or_else(|| "–".into());
            format!("@{name:<14} {state:<8} {model}  last post {last}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A board read from disk: one this conversation raised earlier, or one it was asked for by name.
fn saved_board_text(b: &Listed, last: usize) -> String {
    let board = Board { dir: b.dir.clone() };
    let note = if b.live() {
        "Its chat is still open, so it may be going; the roster is as members last wrote it.\n"
    } else {
        "Nothing is running it now; the roster is as members last wrote it.\n"
    };
    // No gate: who verifies whom belongs to the running swarm, and the files do not record it. Saying nothing
    // is better than a page that implies nothing was being verified.
    board_page(&board, note, &saved_roster(&board), None, None, last)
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
        if let Err(why) = within_a_post(text) {
            return ToolOutput::err(why);
        }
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
        if let Err(why) = within_a_post(text) {
            return ToolOutput::err(why);
        }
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

/// Who a verdict is for. The coordinator always reads it. A rejection also goes to whoever must act on it, which
/// wakes them. An acceptance goes to the coordinator alone: addressed to the workers it woke them for nothing, and
/// the acknowledgement each then posted came after the acceptance, so `swarm_done` read it as new work and refused
/// until the verifier accepted again — which woke them again.
fn verdict_recipients(accepted: bool, asked: Vec<String>) -> Vec<String> {
    if accepted {
        return vec![COORDINATOR.to_string()];
    }
    let mut to: Vec<String> = asked.into_iter().map(|t| t.trim().trim_start_matches('@').to_string()).filter(|t| !t.is_empty()).collect();
    if !to.iter().any(|t| t == COORDINATOR) {
        to.push(COORDINATOR.to_string());
    }
    to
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
        "For a verifier: accept or reject the work you checked. The swarm cannot be called done until you accept. A rejection \
         says what was wrong and is addressed to whoever wrote it, which wakes them; an acceptance goes to the coordinator \
         alone, because anything a member says after it counts as new work."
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
        if let Err(why) = within_a_post(text) {
            return ToolOutput::err(why);
        }
        let Some(accepted) = args["accepted"].as_bool() else { return ToolOutput::err("Say whether you accept it.") };
        let to = verdict_recipients(accepted, to_arg(args));
        let verdict = Some(if accepted { "accepted".to_string() } else { "rejected".to_string() });
        match self.board.post_full(&self.name, &to, text, false, None, verdict) {
            Ok(n) => ToolOutput::ok(format!(
                "Posted #{n} as {}{}.",
                if accepted { "accepted" } else { "rejected" },
                if accepted { ", to the coordinator only" } else { "" }
            )),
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
        // How far down this agent already is: a conversation is 0, an agent it started is 1. An agent may
        // start agents of its own only while the cap leaves room below it, and it is given the tool only
        // then — a tool that always refuses is worse than one that is not there, because the model spends a
        // turn finding out.
        let depth = crate::registry::self_id()
            .map(|me| crate::registry::depth_of(&me, &crate::registry::all()))
            .unwrap_or(0);
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        if depth < self.max_depth {
            // One way to start an agent, named or not. `swarm_add` was the same thing for the named case and
            // is gone; `swarm_start` is gone too, since naming the first agent makes the board.
            tools.push(Arc::new(AgentTool {
                shared: s.clone(),
                model: self.model.clone(),
                max_agents: self.max_agents,
                max_depth: self.max_depth,
            }));
        }
        // Running a board is the conversation's job. An agent that is itself someone's worker may start
        // helpers of its own, but it does not get the coordinator's tools for a swarm it is not running.
        if depth == 0 {
            tools.extend([
                Arc::new(PostTool { shared: s.clone() }) as Arc<dyn Tool>,
                Arc::new(Wait { shared: s.clone() }),
                Arc::new(Status { shared: s.clone() }),
                Arc::new(Done { shared: s.clone() }),
                Arc::new(Remove { shared: s.clone() }),
            ]);
        }
        tools
    }
    fn commands(&self) -> Vec<CommandSpec> {
        if self.member.is_some() {
            return Vec::new();
        }
        vec![CommandSpec {
            name: "swarm".into(),
            help: "TASK: a team of named workers on one board; /swarm recipes, /swarm recipe NAME TASK, /swarm board [ID], /swarm tell NAME TEXT, /swarm stop".into(),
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
            "board" | "status" => board_command(shared.running.as_ref(), ctx.session.id, rest).map(CommandResult::Output),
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
        let mut shared = self.shared.lock().unwrap();
        if let Some(r) = shared.running.as_ref() {
            r.members.iter().for_each(|m| m.kill.store(true, Ordering::Relaxed));
            let deadline = Instant::now() + Duration::from_secs(3);
            while r.members.iter().any(|m| *m.state.lock().unwrap() != State::Killed) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        // And this process is no longer holding that swarm. `/new` and `/resume` end a conversation the same
        // way quitting does, and a board left in memory belonged to the conversation that raised it: the next
        // one would have shown somebody else's members under `/swarm board` and offered to stop threads that
        // were already dead. Its files stay on disk, where `/swarm board ID` can still reach them.
        shared.running = None;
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

        // It accepted, and then the worker asked it to look again: the acceptance no longer covers the work.
        let mut again = at("parser", 30, None);
        again.to = vec!["verifier".into()];
        let posts = vec![at("parser", 10, None), at("verifier", 20, Some("accepted")), again];
        assert_eq!(outstanding(&posts, &watches).len(), 1, "an acceptance does not cover work put in front of it afterwards");

        // But the worker talking to the coordinator does not reopen it. This is the loop the gate used to
        // cause: "acknowledged, nothing further needed" looked exactly like new work, so the coordinator asked
        // for another acceptance, which drew another acknowledgement.
        let posts = vec![at("parser", 10, None), at("verifier", 20, Some("accepted")), at("parser", 30, None)];
        assert!(outstanding(&posts, &watches).is_empty(), "a reply to the coordinator is not a request to re-verify");

        // Rejection is not acceptance.
        let posts = vec![at("parser", 10, None), at("verifier", 20, Some("rejected"))];
        assert_eq!(outstanding(&posts, &watches).len(), 1);

        // Nobody was asked to verify anything, so there is nothing to wait for.
        assert!(outstanding(&posts, &[]).is_empty());

        // A member that has not said anything yet is not holding the gate shut.
        assert!(outstanding(&[at("verifier", 5, None)], &watches).is_empty());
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
        assert!(board.post(COORDINATOR, &["parser".to_string()], &long_brief, false).is_ok(), "a brief is not capped");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Anything a page lists has to be stoppable from that page. A member is a thread the coordinator owns
    /// rather than a row in the job table, so pressing `k` on it used to print instructions for typing a
    /// different command instead of ending it.
    #[test]
    fn a_member_can_be_stopped_by_the_id_its_page_shows() {
        let id = format!("member-stop-{}", crate::util::random_hex(6));
        let kill = Arc::new(AtomicBool::new(false));
        stoppers().lock().unwrap().push((id.clone(), kill.clone()));
        assert!(stop_member("nothing-by-this-name").is_none(), "only a member this process is running");
        assert!(stop_member(&id).is_some());
        assert!(kill.load(Ordering::Relaxed), "the switch is thrown");
        assert!(stop_member(&id).unwrap().contains("already"), "a second press says so rather than pretending to act");
        stoppers().lock().unwrap().retain(|(k, _)| k != &id);
    }

    /// A post's text stays under its own heading. Handed to the screen unwrapped, the second half of a long
    /// post came back at column zero, against the margin, and the page stopped being readable at all.
    #[test]
    fn a_long_post_wraps_under_its_own_indent() {
        let p = Post {
            n: 2,
            seq: 2,
            about: None,
            verdict: Some("accepted".into()),
            from: "verifier".into(),
            to: vec!["coordinator".into()],
            text: "word ".repeat(60),
            time: 0,
            private: false,
        };
        let text = said(&p, 0, 60);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].contains("@verifier#2 → @coordinator"), "{text}");
        assert!(lines[0].contains("[ACCEPTED]"), "a verdict goes where the eye already is: {text}");
        assert!(lines.len() > 1, "a long post has a body: {text}");
        assert!(lines[1..].iter().all(|l| l.starts_with("        ")), "every later line keeps the indent: {text}");
        assert!(lines.iter().all(|l| l.chars().count() <= 60), "and nothing runs past the page: {text}");
        assert!(text.contains("… "), "the rest is folded away, not printed: {text}");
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
    /// A scratch folder of boards: `(id, title, owner, last post)`. The last post's time is set on the file, since
    /// that is what places a board in the list.
    fn boards_on_disk(boards: &[(&str, &str, Option<&str>, u64)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("bla-boards-{}", crate::util::random_hex(6)));
        for (id, title, owner, touched) in boards {
            let dir = root.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("title"), title).unwrap();
            if let Some(owner) = owner {
                std::fs::write(dir.join("owner"), owner).unwrap();
            }
            let board = Board { dir: dir.clone() };
            board.post(COORDINATOR, &["scout".into()], &format!("Brief for @scout: look into {title}"), false).unwrap();
            board.post("scout", &[COORDINATOR.into()], "Found it.", false).unwrap();
            board.set_state("scout", "waiting", "alias-code", "");
            let file = std::fs::File::options().write(true).open(dir.join("board.jsonl")).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(*touched)).unwrap();
        }
        root
    }

    /// The bug: `/swarm board` read only what this process was running, so a conversation that was not coordinating
    /// right then — a new one, or one resumed after its swarm had finished — printed "No swarm" with boards on disk.
    #[test]
    fn a_conversation_finds_the_board_it_raised_after_it_has_gone_and_come_back() {
        let root = boards_on_disk(&[
            ("20261216-010000-aaaa", "Older job", Some("session-mine"), 1_000),
            ("20261216-020000-bbbb", "Someone else's job", Some("session-other"), 3_000),
            ("20261216-030000-cccc", "My newer job", Some("session-mine"), 2_000),
            ("20261216-040000-dddd", "A board from before owners were recorded", None, 500),
        ]);
        let boards = boards_in(&root);
        let order: Vec<&str> = boards.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(order, ["20261216-020000-bbbb", "20261216-030000-cccc", "20261216-010000-aaaa", "20261216-040000-dddd"], "newest post first");

        // Nothing running here, and this conversation raised two: its most recent one.
        let mine = vec!["session-mine".to_string()];
        let shown = which_board(None, &boards, &mine, "").unwrap();
        assert_eq!(shown, Shown::Saved(&boards[1]), "its own, not the newest on the machine");
        let text = saved_board_text(&boards[1], 40);
        assert!(text.contains("Swarm: My newer job"), "{text}");
        assert!(text.contains("2 posts · 2 talking"), "the counts come first: {text}");
        // Who and when on one line, what they said indented under it.
        assert!(text.contains("@coordinator#1 → @scout"), "the senders keep their format: {text}");
        assert!(text.contains("Brief for @scout: look into My newer job"), "{text}");
        assert!(text.contains("@scout#1 → @coordinator"), "{text}");
        assert!(text.contains("Found it."), "{text}");
        assert!(text.contains("@scout          waiting  alias-code  last post #1"), "who was on it: {text}");
        // A board read back from disk does not know who verifies whom, so it says nothing about it rather than
        // implying nothing was being verified.
        assert!(!text.contains("Verification"), "{text}");

        // A conversation that never raised one is not handed someone else's.
        assert_eq!(which_board(None, &boards, &["session-new".to_string()], "").unwrap(), Shown::List);
        // What it is running now wins over what it raised before.
        assert_eq!(which_board(Some("20261216-050000-eeee"), &boards, &mine, "").unwrap(), Shown::Live);
        let _ = std::fs::remove_dir_all(root);
    }

    /// A conversation with no board of its own is told which exist, how recent, and how to read one: not left at
    /// a dead end.
    #[test]
    fn with_no_board_of_its_own_it_says_which_boards_there_are() {
        let root = boards_on_disk(&[("20261216-020000-bbbb", "Read the trace merger", None, 10_000), ("20261216-010000-aaaa", "Scan a template", None, 6_400)]);
        let boards = boards_in(&root);
        let text = listing(&boards, 10_000 + 180);
        assert!(text.contains("20261216-020000-bbbb  3 min ago"), "name and how recent: {text}");
        assert!(text.contains("Read the trace merger"), "{text}");
        assert!(text.contains("20261216-010000-aaaa  1 h ago"), "{text}");
        assert!(text.contains("2 posts"), "{text}");
        assert!(text.contains("/swarm board ID"), "and how to read one: {text}");
        assert!(text.find("bbbb").unwrap() < text.find("aaaa").unwrap(), "newest first: {text}");
        assert!(!text.contains("No swarm in this conversation"), "the dead end is gone: {text}");

        // Nothing on disk at all says so, and still says what to do.
        let nothing = listing(&[], 0);
        assert!(nothing.contains("/swarm TASK"), "{nothing}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Asking for a board by name reads that one, whoever raised it, and a part of an id is enough when it is only
    /// one board's.
    #[test]
    fn a_board_can_be_asked_for_by_a_part_of_its_id() {
        let root = boards_on_disk(&[("20261216-020000-bbbb", "B", None, 2), ("20261216-010000-aaaa", "A", Some("session-other"), 1), ("20261217-010000-aaab", "C", None, 3)]);
        let boards = boards_in(&root);
        assert_eq!(find_board(&boards, "20261216-010000-aaaa").unwrap().title, "A", "the whole id");
        assert_eq!(find_board(&boards, "bbbb").unwrap().title, "B", "the end of it");
        assert_eq!(which_board(None, &boards, &[], "bbbb").unwrap(), Shown::Saved(&boards[1]), "read here although it belongs to nobody");
        assert_eq!(which_board(Some("20261216-020000-bbbb"), &boards, &[], "bbbb").unwrap(), Shown::Live, "the running one is read live");
        let many = find_board(&boards, "aaa").unwrap_err();
        assert!(many.contains("20261216-010000-aaaa") && many.contains("20261217-010000-aaab"), "an ambiguous part names what it could mean: {many}");
        assert!(find_board(&boards, "zzzz").unwrap_err().contains("No board matches zzzz"));
        let _ = std::fs::remove_dir_all(root);
    }

    /// A member as `add_member` makes one, without the thread that would run it: nothing here starts a process.
    fn member_named(name: &str, verifies: Vec<String>) -> Member {
        Member {
            name: name.into(),
            models: vec!["alias-code".into()],
            on: Arc::default(),
            mode: "accept-edits".into(),
            folder: PathBuf::new(),
            worktree: false,
            state: Arc::new(Mutex::new(State::Waiting)),
            kill: Arc::new(AtomicBool::new(false)),
            doing: Arc::default(),
            tokens: Arc::default(),
            verifies,
            held: None,
        }
    }

    /// The bug, found by running a real swarm: `agent` read `verifies`, `worktree` and `model` for a named agent but
    /// never listed them, so the model could not know they were there. Every verifier it added was a plain member,
    /// `swarm_done` had nothing to wait for and answered "Verified." to work nobody had checked.
    #[test]
    fn the_agent_tool_lists_what_a_named_agent_can_be_given() {
        let tool = AgentTool { shared: Arc::default(), model: "alias-code".into(), max_agents: 8, max_depth: 1 };
        let schema = tool.parameters();
        let listed = schema["properties"].as_object().expect("properties");
        for key in ["description", "prompt", "kind", "name", "verifies", "worktree", "model"] {
            assert!(listed.contains_key(key), "{key} is not in the schema, so a model cannot pass it");
        }
        // An agent is always asynchronous: there must be no way to ask for one that holds up the turn, and
        // therefore the user, for as long as it takes.
        assert!(!listed.contains_key("wait"), "waiting for an agent must not be offerable");
        assert!(tool.description().contains("background"), "and the tool has to say so: {}", tool.description());
        assert_eq!(listed["verifies"]["type"], "array");
        assert_eq!(listed["worktree"]["type"], "boolean");
        // What the coordinator is told to do has to be something it can do with the tool it has.
        for word in ["`verifies`", "worktree: true"] {
            assert!(GUIDE.contains(word), "the guide no longer says {word}");
        }
        let required = schema["required"].as_array().expect("required");
        assert!(!required.iter().any(|r| r == "verifies" || r == "worktree" || r == "model"), "they are for a named agent only");
    }

    /// A model writes a list as an array or as a sentence, with or without `@`, in any case.
    #[test]
    fn verifies_is_read_the_way_a_model_writes_it() {
        assert_eq!(verifies_arg(&json!({"verifies": ["fix-1", "@Fix-2"]})), ["fix-1", "fix-2"]);
        assert_eq!(verifies_arg(&json!({"verifies": "@fix-1, fix-2 api"})), ["fix-1", "fix-2", "api"]);
        assert!(verifies_arg(&json!({"verifies": []})).is_empty());
        assert!(verifies_arg(&json!({"verifies": ["", "@"]})).is_empty(), "nothing to check is nothing declared");
        assert!(verifies_arg(&json!({})).is_empty());
        assert!(verifies_arg(&json!({"verifies": 3})).is_empty());
        assert_eq!(to_arg(&json!({"to": "all, coordinator"})), ["all", "coordinator"], "posts still read their recipients the same way");
    }

    /// The gate through the tool itself: a verifier declared with `verifies` stops `swarm_done` until it accepts, and
    /// a verifier that was never declared stops nothing — which is how the swarm behaved before the schema listed it.
    #[test]
    fn swarm_done_waits_for_the_verifier_the_coordinator_declared() {
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        let run = |members: Vec<Member>| {
            let running = Running { id: "x".into(), board: board.clone(), cwd: dir.clone(), members, seen: 0 };
            let done = Done { shared: Arc::new(Mutex::new(Shared { running: Some(running) })) };
            let cancel = AtomicBool::new(false);
            done.run(&json!({}), &ToolCtx { cwd: &dir, cancel: &cancel })
        };
        let declared = || vec![member_named("fix-1", Vec::new()), member_named("verifier", verifies_arg(&json!({"verifies": ["@fix-1"]})))];

        board.post(COORDINATOR, &["fix-1".into()], "Brief", false).unwrap();
        board.post("fix-1", &[COORDINATOR.into(), "verifier".into()], "Done, please check", false).unwrap();

        // The verifier was added without saying what it checks: nothing is waited for.
        let undeclared = run(vec![member_named("fix-1", Vec::new()), member_named("verifier", Vec::new())]);
        assert!(!undeclared.is_error, "{}", undeclared.content);

        // Declared, and it has not accepted.
        let waiting = run(declared());
        assert!(waiting.is_error && waiting.content.contains("@verifier has not accepted @fix-1"), "{}", waiting.content);

        // A rejection is not an acceptance.
        board.post_full("verifier", &["fix-1".into()], "The file is empty", false, None, Some("rejected".into())).unwrap();
        assert!(run(declared()).is_error);

        // Accepted.
        board.post_full("verifier", &[COORDINATOR.into()], "Checked", false, None, Some("accepted".into())).unwrap();
        let accepted = run(declared());
        assert!(!accepted.is_error, "{}", accepted.content);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Found by running a real swarm: the verifier addressed its acceptance to the workers it had checked, each woke,
    /// said it had noted it, and `swarm_done` took that as work done after the acceptance and refused.
    #[test]
    fn an_acceptance_does_not_wake_the_workers_but_a_rejection_does() {
        let asked = || vec!["fix-1".to_string(), "@fix-2".to_string()];
        assert_eq!(verdict_recipients(true, asked()), [COORDINATOR], "nobody else is woken to acknowledge it");
        assert_eq!(verdict_recipients(false, asked()), ["fix-1", "fix-2", COORDINATOR], "the workers must hear what is wrong");
        assert_eq!(verdict_recipients(false, vec!["@coordinator".into(), "fix-1".into()]), [COORDINATOR, "fix-1"], "never twice");
        assert_eq!(verdict_recipients(false, Vec::new()), [COORDINATOR], "a rejection with no one named still reaches the coordinator");

        // On the board it is what makes the gate hold: the acceptance is the last word about the work.
        let dir = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let board = Board { dir: dir.clone() };
        board.post("fix-1", &[COORDINATOR.into(), "verifier".into()], "Done", false).unwrap();
        let tool = MemberVerdict { board: board.clone(), name: "verifier".into() };
        let cancel = AtomicBool::new(false);
        let said = tool.run(&json!({"accepted": true, "text": "Checked", "to": ["fix-1"]}), &ToolCtx { cwd: &dir, cancel: &cancel });
        assert!(!said.is_error, "{}", said.content);
        let posts = board.posts();
        let verdict = posts.last().unwrap();
        assert_eq!(verdict.verdict.as_deref(), Some("accepted"));
        assert!(!verdict.for_member("fix-1"), "fix-1 is not woken by being accepted");
        assert!(verdict.for_member(COORDINATOR));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The worktree arguments are reachable again, so what they promise has to hold: a member gets its own branch, removing
    /// it refuses while there is uncommitted work, and once that is committed the folder goes and the branch stays.
    #[test]
    fn removing_a_worktree_member_keeps_its_branch_and_refuses_unsaved_work() {
        let root = std::env::temp_dir().join(format!("bla-swarm-{}", crate::util::random_hex(6)));
        let (repo, board) = (root.join("repo"), root.join("board"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("README.md"), "hi").unwrap();
        let sh = |dir: &Path, args: &[&str]| git(dir, &[&["-c", "user.email=t@example.com", "-c", "user.name=t"], args].concat()).unwrap();
        sh(&repo, &["init", "-q"]);
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-qm", "init"]);

        let folder = add_worktree(&repo, &board, "the-swarm", "fix-1").unwrap();
        assert!(folder.join("README.md").exists(), "a checkout of the repository");
        assert!(sh(&repo, &["branch", "--list", "swarm/the-swarm/fix-1"]).contains("swarm/the-swarm/fix-1"));

        let mut member = member_named("fix-1", Vec::new());
        member.worktree = true;
        member.folder = folder.clone();
        // Already stopped, as a member is by the time it is removed: no thread here to wait for.
        *member.state.lock().unwrap() = State::Killed;

        std::fs::write(folder.join("one.txt"), "one").unwrap();
        let refused = remove(&member, false, "the-swarm").unwrap_err();
        assert!(refused.contains("uncommitted"), "{refused}");
        assert!(folder.join("one.txt").exists(), "nothing was thrown away");

        sh(&folder, &["add", "one.txt"]);
        sh(&folder, &["commit", "-qm", "one"]);
        let said = remove(&member, false, "the-swarm").unwrap();
        assert!(said.contains("swarm/the-swarm/fix-1"), "{said}");
        assert!(!folder.exists(), "the worktree is gone");
        assert_eq!(sh(&repo, &["show", "swarm/the-swarm/fix-1:one.txt"]), "one", "its work is on the branch");
        let _ = std::fs::remove_dir_all(root);
    }

    /// What `claim` writes is what `owned_by` reads, and a board without one belongs to nobody.
    #[test]
    fn a_board_remembers_who_raised_it() {
        let root = boards_on_disk(&[("20261216-010000-aaaa", "Claimed", None, 1), ("20261216-020000-bbbb", "Unclaimed", None, 2)]);
        claim(&root.join("20261216-010000-aaaa"), Some("session-20261216-0100-me".into())).unwrap();
        claim(&root.join("20261216-020000-bbbb"), None).unwrap();
        let boards = boards_in(&root);
        let mine = vec!["session-20261216-0100-me".to_string()];
        assert_eq!(owned_by(&boards, &mine).map(|b| b.title.as_str()), Some("Claimed"));
        assert!(boards.iter().find(|b| b.title == "Unclaimed").unwrap().owner.is_none(), "no id, no owner file");
        assert!(owned_by(&boards, &[]).is_none());
        let _ = std::fs::remove_dir_all(root);
    }
}
