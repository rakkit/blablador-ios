//! The chat screen. A full-screen view with the Blablador logo pinned in the top right corner, over a conversation
//! which scrolls with the mouse wheel, the scroll bar or Page Up/Down; dragging selects text and copies it; a click on
//! a tool call or on the thinking opens or closes it. It blinks now and then. Below: what is running, questions with
//! buttons, messages waiting their turn, the input box (history, / completion, @path completion) and a status line.
//!
//! The agent stays on the main thread and talks to the screen through `Screen` (which is a `Ui`); the screen
//! draws and reads the keyboard and mouse on its own thread, so typing, scrolling and Esc work while the
//! model answers. Lines typed during an answer wait in a queue and are sent after it; `/steer` instead: the
//! message reaches the model at its next step, between tool calls, without stopping the answer.

use crate::llm::Usage;
use crate::plugin::ToolOutput;
use crate::price;
use crate::ui::{Approval, Ui};
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange, EnableMouseCapture, Event, KeyCode,
    KeyEvent, KeyEventKind, KeyModifiers,
    KeyboardEnhancementFlags, MouseButton, MouseEvent, MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::crossterm::{cursor, execute};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What the status says while the model works, as in the apps.
const VERBS: &[&str] = &[
    "Potatoing",
    "Spudding",
    "Mashing",
    "Tuberising",
    "Peeling",
    "Sprouting",
    "Roasting",
    "Baking",
    "Frying",
    "Boiling",
    "Chipping",
    "Hash-browning",
    "Rösti-ing",
    "Gratinating",
    "Scalloping",
    "Wedging",
    "Tater-totting",
    "Jacketing",
    "Eye-sprouting",
    "Earthing up",
    "Harvesting",
    "Digging",
    "Gnocchi-ing",
    "Croquetting",
    "Latke-ing",
    "Dauphinoising",
    "Smashing",
    "Crisping",
    "Fermenting",
    "Couch-potatoing",
    "Hot-potatoing",
    "Sofa-spudding",
    "Deep-frying",
    "Air-frying",
    "Blanching",
    "Parboiling",
    "Hasselbacking",
    "Fondant-ing",
    "Boulangère-ing",
    "Duchess-ing",
    "Ricing",
    "Pommes-friting",
    "Curly-frying",
    "Tornado-potatoing",
    "Knödel-ing",
    "Kartoffelsalat-ing",
    "Stamppotting",
    "Colcannoning",
    "Bubble-and-squeaking",
    "Aloo-ing",
    "Papas-ing",
    "Peruna-ing",
    "Kartoffeling",
    "Aardappeling",
    "Maris-Pipering",
    "King-Edwarding",
    "Yukon-Golding",
    "Bintje-ing",
    "Russet-ing",
    "Chitting",
    "Hilling up",
    "Trenching",
    "Lifting",
    "Curing",
    "Sacking",
    "Grating",
    "Chive-snipping",
    "Sour-creaming",
    "Spud-gunning",
    "Mr-Potato-Head-ing",
];
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const ACCENT: Color = Color::Rgb(0xf2, 0xb1, 0x34);
/// A link on the status line, underlined and clickable.
const LINK: Color = Color::Rgb(0x61, 0xaf, 0xef);
/// Lines of a tool's output shown before it is opened.
/// How many lines of something long are shown before the rest is folded away. The user's `previewLines`
/// setting, kept here because it is read while drawing every frame, by the same code whether it is a tool's
/// output, an agent's answer or a message that arrived.
static PREVIEW_LINES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(3);

fn preview() -> usize {
    PREVIEW_LINES.load(Ordering::Relaxed).max(1)
}

/// Set once from settings when the chat starts.
pub fn set_preview(lines: usize) {
    PREVIEW_LINES.store(lines.clamp(1, 200), Ordering::Relaxed);
}

/// The next verb: the clock picks one, and if it is the one before, then another. So the thinking, each tool call
/// and the status line never say the same word twice in a row, as the apps pick a fresh one every time.
fn next_verb(last: &mut usize) -> &'static str {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos() as usize).unwrap_or(0);
    let mut next = n % VERBS.len();
    if next == *last {
        next = (next + 1 + n / VERBS.len() % (VERBS.len() - 1)) % VERBS.len();
    }
    *last = next;
    VERBS[next]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Welcome,
    /// A page of facts printed into the transcript (/context): drawn, not plain text, so the colours and
    /// the grid survive, and every line stays selectable for copying like any other output.
    Page,
    User,
    Answer,
    Thinking,
    Tool,
    Output,
    Notice,
    /// Something another session said. Folded, like thinking: what matters at a glance is that one arrived
    /// and who from, and the words themselves are one keypress away.
    Message,
    Error,
}

/// One thing in the conversation: a message, a tool call, a notice.
struct Item {
    kind: Kind,
    text: String,
    /// Tool: the summary of its arguments.
    title: String,
    /// Tool: its output, once it ended.
    output: Option<ToolOutput>,
    /// Tool: what it has written so far, while it is still running. A long command used to show nothing at
    /// all until it ended, so there was no way to tell a slow job from a stuck one.
    live: String,
    open: bool,
    done: bool,
    started: Instant,
    took: Duration,
    /// Thinking: the potato verb it says while it streams, never the one the status line shows.
    verb: &'static str,
    /// Rows drawn for a width; dropped when the item changes.
    cache: Option<(u16, Vec<Row>)>,
    /// Page: the panel to draw.
    page: Option<std::sync::Arc<crate::picker::Panel>>,
}

impl Item {
    fn new(kind: Kind, text: impl Into<String>) -> Item {
        Item {
            kind,
            text: text.into(),
            title: String::new(),
            output: None,
            live: String::new(),
            open: false,
            done: true,
            started: Instant::now(),
            took: Duration::ZERO,
            verb: VERBS[0],
            cache: None,
            page: None,
        }
    }

    /// Whether a click shows more or less of it.
    fn foldable(&self) -> bool {
        match self.kind {
            Kind::Thinking => self.done && !self.text.trim().is_empty(),
            // Foldable only when there is something folded away: a short message is simply shown.
            Kind::Message => self.text.trim_end().lines().count() > preview(),
            Kind::Tool => self.output.as_ref().is_some_and(|o| o.content.lines().count() > preview()),
            _ => false,
        }
    }
}

#[derive(Clone)]
struct Row {
    line: Line<'static>,
    /// The same row as plain text, for copying.
    plain: String,
}

struct Question {
    name: String,
    summary: String,
    reason: String,
    answer: Sender<Approval>,
    /// Asked every time: Yes and No only, with no Always to remember.
    once: bool,
}

impl Question {
    /// The buttons it offers, in order.
    fn buttons(&self) -> Vec<(&'static str, Approval)> {
        if self.once {
            vec![(" Yes (y) ", Approval::Once), (" No (n) ", Approval::No)]
        } else {
            vec![(" Yes (y) ", Approval::Once), (" Always here (a) ", Approval::Always), (" No (n) ", Approval::No)]
        }
    }
}

/// An agent's conversation, as the transcript shows it while you are looking at that agent.
#[derive(Clone)]
struct Viewed {
    id: String,
    name: String,
    /// Whether it is on a board, so whether anything you type can reach it.
    member: bool,
    /// Over for good. Its conversation is still there to read, which is why you can go into it from the
    /// Retired page of /jobs, but nothing typed here can reach it: a line sent to one was written to a mailbox
    /// nobody reads and then waited for an answer that never came. Re-read with its log, so one that retires
    /// while you are looking at it stops taking messages too.
    retired: bool,
    /// What it has said, newest last, re-read as it works.
    lines: Vec<(bool, String)>,
    /// How big its log was when that was read, so an unchanged log is not parsed again.
    size: u64,
    looked: Option<Instant>,
    /// Another conversation, opened from /jobs to read: its session id. Only shown, never written to — it is not
    /// running, and a line sent to it would start it in the background. `/resume` takes it up for real.
    past: Option<String>,
}

/// Whether the agent is retired, by its record.
fn is_retired(id: &str) -> bool {
    crate::registry::find(id).is_some_and(|a| a.state == crate::registry::State::Retired)
}

/// A duration in the fewest characters that still say it: 48s, 3m 12s, 1h 04m.
fn spell_short(seconds: u64) -> String {
    match seconds {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m {:02}s", s / 60, s % 60),
        s => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// Where you are standing: the agent you have gone into, or this conversation.
fn here(s: &State) -> String {
    match &s.viewing {
        Some(seen) => seen.id.clone(),
        None => crate::registry::self_id().unwrap_or_default(),
    }
}

/// The rows of the strip under the input box, after the row that goes up: the agents working for whatever you
/// are standing in, and the one you are inside even when it has stopped working.
///
/// One level at a time, like a folder. An agent may itself start agents, and a strip that only ever showed
/// main's children could not reach a grandchild at all, while a strip that showed the whole tree flattened
/// would stop saying who is working for whom. So the strip is the contents of where you are, and the first
/// row takes you up — which also makes it the way out, at any depth.
///
/// The agent you went into stays on it even once it has stopped working, because otherwise going into one
/// that then finished left the conversation showing that agent and nothing on screen to leave it by.
fn strip(s: &State) -> Vec<Running> {
    let at = here(s);
    let mut rows: Vec<Running> = s.tree.iter().filter(|(parent, working, _)| *working && *parent == at).map(|(_, _, row)| row.clone()).take(5).collect();
    // Background jobs stand beside the agents, because from where the user sits they are the same thing:
    // something this conversation started that is still going. A command moved to the background used to
    // vanish from the screen entirely, which is indistinguishable from it having been killed.
    //
    // Read from state rather than from the job table, so that what the strip shows is decided in one place,
    // once a second, and a test can say what is running without a real job existing.
    if s.viewing.is_none() {
        rows.extend(s.jobs.iter().cloned());
    }
    if let Some(seen) = &s.viewing {
        if !rows.iter().any(|r| r.id == seen.id) {
            // Shown as a row of its own so there is always something marked as where you are.
            let known = s.tree.iter().find(|(_, _, row)| row.id == seen.id).map(|(_, _, row)| row.clone());
            let doing = if seen.past.is_some() { "read only" } else { "idle" };
            rows.insert(0, known.unwrap_or(Running { name: seen.name.clone(), doing: doing.into(), member: seen.member, id: seen.id.clone(), job: None, seconds: 0, tokens: 0 }));
        }
    }
    rows
}

/// What the first row of the strip goes back to: the agent above the one you are in, and its name.
///
/// Nothing when you are already at the top. With nesting this is "up one", not "all the way home": walking
/// down a tree and being thrown to the root on the way back is not how anyone expects to move around one.
fn above(s: &State) -> Option<(String, String)> {
    let seen = s.viewing.as_ref()?;
    let parent = s.tree.iter().find(|(_, _, row)| row.id == seen.id).map(|(parent, _, _)| parent.clone()).unwrap_or_default();
    let me = crate::registry::self_id().unwrap_or_default();
    if parent.is_empty() || parent == me {
        return Some((String::new(), "main".into()));
    }
    let name = s.tree.iter().find(|(_, _, row)| row.id == parent).map(|(_, _, row)| row.name.clone()).unwrap_or_else(|| "main".into());
    Some((parent, name))
}

/// An agent working for this conversation, as the strip under the box shows it.
#[derive(Clone)]
struct Running {
    name: String,
    doing: String,
    /// How to reach it. A named member is posted to; anything else has no channel to talk on.
    member: bool,
    /// Its registry id, so its conversation can be found.
    id: String,
    /// For a background job rather than an agent: its job number, which is how it is read and stopped.
    job: Option<usize>,
    /// How long it has been going, and what it has spent. The first question about anything still running is
    /// how long it has been at it.
    seconds: u64,
    tokens: u64,
}

/// A question the model put to the user, with its own options rather than the approval prompt's fixed three.
/// Separate from `Question` because that one answers "may this tool run"; this one answers "which of these".
struct Choice {
    text: String,
    options: Vec<String>,
    answer: Sender<Option<String>>,
}

/// Where things were drawn, for the mouse.
#[derive(Default)]
struct Hits {
    transcript: Rect,
    bar: Option<Rect>,
    jump: Option<Rect>,
    /// The "Ctrl-B backgrounds it" words on the status line, which can be clicked instead of typed. A key a
    /// terminal multiplexer eats is no use on its own, and a thing you are told you can do should be doable
    /// where you are told it.
    background: Option<Rect>,
    input: Rect,
    buttons: Vec<(Rect, Approval)>,
    suggestions: Vec<(Rect, usize)>,
    /// Each option of an open question, with the index it stands for.
    choices: Vec<(Rect, usize)>,
    /// The open picker's box, and each of its rows with the index of the choice it shows.
    picker: Option<Rect>,
    picks: Vec<(Rect, usize)>,
    /// For each transcript row on screen: which item and which absolute row.
    rows: Vec<(usize, usize)>,
    total: usize,
    top: usize,
    /// The PR# link on the status line, when there is an open pull request.
    pr: Option<Rect>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Point {
    row: usize,
    col: usize,
}

#[derive(Clone)]
struct Info {
    model: String,
    effort: String,
    cwd: String,
    /// What this conversation is called. Shown so that after /resume or /rename you can see which one you
    /// are in: an id is not something anyone recognises, and two terminals look identical without it.
    name: String,
    input_tokens: u64,
    output_tokens: u64,
    /// How congested the model looked at its last answer: the coloured dot beside its name.
    congestion: Option<crate::speed::Congestion>,
    /// The open pull request of this repository, shown on the status line.
    pr: Option<Pr>,
    /// The permission mode, first on the line under the box: which questions bla will ask is the thing most worth
    /// seeing at a glance. Read from the permissions plugin once a second, and set by Shift+Tab.
    mode: String,
    /// Whether this chat has been in yolo (started in it, or `/yolo` typed): only then does Shift+Tab come round to it.
    /// Never asking is a choice to type, not something to land on by pressing a key once too often.
    yolo_ok: bool,
}

use crate::plugins::context::Pr;

impl Info {
    /// The counts are this conversation's, whichever model sent them, so a switch keeps them.
    fn switch_model(&mut self, model: &str) {
        self.model = model.to_string();
    }
}

/// A list to choose from with the arrows, the wheel or a click (`/model`). Choosing one sends `/{command} {value}`
/// as if it had been typed; typing narrows the list.
pub struct Picker {
    pub title: String,
    pub command: String,
    /// The value sent, what is shown, what is shown dimmed beside it, and whether it is the current one.
    pub choices: Vec<(String, String, String, bool)>,
    filter: String,
    selected: usize,
    top: usize,
}

impl Picker {
    pub fn new(title: &str, command: &str, choices: Vec<(String, String, String, bool)>) -> Picker {
        let selected = choices.iter().position(|c| c.3).unwrap_or(0);
        Picker { title: title.into(), command: command.into(), choices, filter: String::new(), selected, top: 0 }
    }

    /// What Enter would send now, for a test.
    #[cfg(test)]
    pub fn first_choice(&self) -> Option<String> {
        self.choose(0)
    }

    /// Opens already narrowed to what was typed after the command: `/model qwen` shows the models with qwen in the name.
    pub fn filtered(mut self, text: &str) -> Picker {
        self.filter = text.trim().to_string();
        if let Some(&first) = self.shown().first() {
            self.selected = first;
        }
        self
    }

    /// The indices of the choices that match what was typed.
    fn shown(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        self.choices.iter().enumerate().filter(|(_, c)| c.1.to_lowercase().contains(&f)).map(|(i, _)| i).collect()
    }

    fn step(&mut self, by: isize) {
        let n = self.shown().len();
        if n > 0 {
            self.selected = (self.selected as isize + by).clamp(0, n as isize - 1) as usize;
        }
    }

    /// The command for the choice at this position of the shown list.
    fn choose(&self, at: usize) -> Option<String> {
        self.shown().get(at).map(|&i| format!("/{} {}", self.command, self.choices[i].0))
    }
}

struct State {
    items: Vec<Item>,
    input: Vec<char>,
    cursor: usize,
    history: Vec<String>,
    /// Position while going through the history, and what was typed before.
    browsing: Option<(usize, Vec<char>)>,
    /// None follows the end; Some is the first row shown.
    top: Option<usize>,
    busy: bool,
    /// The verb the status line shows, and the one before it, so the next is a different one.
    verb: &'static str,
    last_verb: usize,
    since: Instant,
    queued: Vec<String>,
    /// Messages sent with /steer during an answer, for the agent to pick up at its next step.
    steering: Vec<String>,
    question: Option<Question>,
    choice: Option<Choice>,
    /// The agents working for this conversation right now, as name and what each is doing. Refreshed on the
    /// clock rather than on every keystroke: it comes off disk, and only changes when an agent does.
    /// How far the mailbox has been taken in but not yet written down as read. Kept apart from `inbox_at`
    /// so that a message is only recorded as read once it has actually reached the model.
    read_to: u64,
    /// Which agent's mailbox `inbox_at` counts into. Identity changes when the conversation does (/resume,
    /// /new), and a cursor into one mailbox means nothing in another: carried over, it either skipped new
    /// mail or replayed old mail, depending on which box was longer.
    inbox_for: String,
    /// Background jobs still running, as the strip shows them. Refreshed with the rest, once a second.
    jobs: Vec<Running>,
    /// Lines going to the model that the user did not type, so they are not echoed back as theirs nor kept
    /// in the history they walk through with the arrows.
    silent: Vec<String>,
    /// Messages that have arrived and are waiting to be handed to the model, framed. Held here rather than
    /// sent straight on, because the screen draws from a thread that has no way to start a turn.
    delivering: Vec<String>,
    /// This conversation's whole tree: (parent id, whether it is working, the row). One level of it is drawn
    /// at a time; keeping all of it is what lets going into an agent show that agent's own agents.
    tree: Vec<(String, bool, Running)>,
    looked: Option<Instant>,
    /// Which row of the strip is picked: 0 is main, then one per agent.
    agent_row: usize,
    /// How far through this session's mailbox has already been shown.
    inbox_at: u64,
    /// The agent whose conversation the transcript is showing, if not this one. Looking at an agent means
    /// reading what it is actually saying, in the place you read everything else — not a summary of it on a
    /// page of its own.
    viewing: Option<Viewed>,
    selected_button: usize,
    commands: Vec<(String, String)>,
    suggestion: usize,
    picker: Option<Picker>,
    sessions: Option<(crate::picker::Dialog, Sender<String>)>,
    /// An empty Enter is an answer too (`/decide` ends its questions with one).
    accept_empty: bool,
    /// The suggestions were closed with Esc for this input.
    hide_suggestions: bool,
    /// The project's files, for `@` to offer, and when they were listed: listed again after a few seconds, so a file
    /// made a moment ago can be picked.
    files: Option<(Instant, Vec<String>)>,
    selection: Option<(Point, Point)>,
    dragging: Option<Drag>,
    /// Where a selection in the input box started; it runs from here to the cursor.
    input_anchor: Option<usize>,
    /// Queued messages taken back into the box (Up) or sent at once (Ctrl-X Ctrl-S): the chat loop has them in its
    /// channel already, so it skips them when they come up.
    withdrawn: Vec<String>,
    /// Ctrl-X was pressed: Ctrl-S next sends now.
    chord_x: bool,
    toast: Option<(String, Instant)>,
    /// Ctrl-C once more to quit.
    quit_armed: Option<Instant>,
    info: Info,
    /// Set while voice mode is on: what it is doing, and Esc's way to stop it talking.
    voice: Option<crate::voice::Watch>,
    hits: Hits,
    stop: bool,
    dirty: bool,
    /// Draw everything again from a cleared screen (Ctrl-L, focus back): something else wrote on the terminal.
    repaint: bool,
    /// Commands that run at once instead of waiting in the queue (`/yolo`).
    now: Option<crate::plugin::Immediate>,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Select,
    Bar,
    /// Selecting text in the input box.
    Input,
}

impl State {
    /// An empty screen, for the keys' tests.
    #[cfg(test)]
    fn empty() -> State {
        State {
            items: Vec::new(),
            input: Vec::new(),
            cursor: 0,
            history: Vec::new(),
            browsing: None,
            top: None,
            busy: false,
            verb: VERBS[0],
            last_verb: usize::MAX,
            since: Instant::now(),
            queued: Vec::new(),
            steering: Vec::new(),
            question: None,
            choice: None,
            viewing: None,
            jobs: Vec::new(),
            read_to: 0,
            inbox_for: String::new(),
            silent: Vec::new(),
            delivering: Vec::new(),
            tree: Vec::new(),
            looked: None,
            agent_row: 0,
            inbox_at: 0,
            selected_button: 0,
            commands: Vec::new(),
            now: None,
            suggestion: 0,
            picker: None,
            sessions: None,
            accept_empty: false,
            hide_suggestions: false,
            files: None,
            selection: None,
            dragging: None,
            input_anchor: None,
            withdrawn: Vec::new(),
            chord_x: false,
            toast: None,
            quit_armed: None,
            info: Info { model: String::new(), effort: String::new(), cwd: String::new(), name: String::new(), input_tokens: 0, output_tokens: 0, congestion: None, pr: None, mode: String::new(), yolo_ok: false },
            voice: None,
            hits: Hits::default(),
            stop: false,
            repaint: false,
            dirty: true,
        }
    }

    fn changed(&mut self) {
        self.dirty = true;
    }

    fn push(&mut self, item: Item) {
        self.items.push(item);
        self.changed();
    }

    fn last_mut(&mut self, kind: Kind) -> Option<&mut Item> {
        let item = self.items.last_mut().filter(|i| i.kind == kind && !i.done)?;
        item.cache = None;
        Some(item)
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
        self.changed();
    }

    fn input_text(&self) -> String {
        self.input.iter().collect()
    }

    fn set_input(&mut self, text: &str) {
        self.input = text.chars().collect();
        self.cursor = self.input.len();
        self.hide_suggestions = false;
        self.suggestion = 0;
    }

    /// The `@word` the cursor is in: where its `@` is, and what follows it so far.
    fn mention(&self) -> Option<(usize, String)> {
        let before = &self.input[..self.cursor.min(self.input.len())];
        let start = before.iter().rposition(|c| c.is_whitespace()).map(|i| i + 1).unwrap_or(0);
        (before.get(start) == Some(&'@')).then(|| (start, before[start + 1..].iter().collect()))
    }

    /// Files matching the `@word` being typed, best first: a name that starts with it, then one that has it, then a path
    /// that has it. The way to attach a file without remembering where it is.
    fn file_matches(&mut self) -> Vec<String> {
        if self.browsing.is_some() || self.hide_suggestions || self.question.is_some() || self.input.first() == Some(&'/') {
            return Vec::new();
        }
        let Some((_, typed)) = self.mention() else { return Vec::new() };
        if self.files.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(10)) {
            self.files = Some((Instant::now(), project_files(&std::env::current_dir().unwrap_or_default())));
        }
        let typed = typed.to_lowercase();
        let mut found: Vec<(u8, usize, &String)> = self
            .files
            .as_ref()
            .map(|(_, f)| f.as_slice())
            .unwrap_or_default()
            .iter()
            .filter_map(|path| {
                let lower = path.to_lowercase();
                let name = lower.rsplit('/').next().unwrap_or(&lower);
                let rank = if name.starts_with(&typed) {
                    0
                } else if name.contains(&typed) {
                    1
                } else if lower.contains(&typed) {
                    2
                } else {
                    return None;
                };
                Some((rank, path.len(), path))
            })
            .collect();
        found.sort();
        found.into_iter().take(50).map(|(_, _, p)| p.clone()).collect()
    }

    /// Commands matching what is typed, while the input is a / command without arguments yet.
    fn suggestions(&self) -> Vec<usize> {
        // Not while walking back through history. A recalled line that happens to be a command would otherwise
        // open the list, and the list takes the arrows — so Up and Down stopped moving through history and
        // there was no way back out to the rest of it.
        if self.browsing.is_some() {
            return Vec::new();
        }
        if self.hide_suggestions || self.question.is_some() || self.input.first() != Some(&'/') || self.input.contains(&' ') || self.input.contains(&'\n') {
            return Vec::new();
        }
        let typed: String = self.input[1..].iter().collect::<String>().to_lowercase();
        self.commands.iter().enumerate().filter(|(_, (name, _))| name.starts_with(&typed)).map(|(i, _)| i).collect()
    }
}

/// The main thread's side of the screen.
pub struct Screen {
    state: Arc<Mutex<State>>,
    lines: Receiver<Option<String>>,
    /// The keyboard thread's end of the same channel, for voice mode to speak into.
    send: Sender<Option<String>>,
    /// Set while the user is talking instead of typing.
    voice: Option<crate::voice::Voice>,
    thread: Option<std::thread::JoinHandle<()>>,
    history_file: PathBuf,
}

fn restore() {
    let mut out = std::io::stdout();
    let _ = execute!(out, PopKeyboardEnhancementFlags, DisableFocusChange, DisableBracketedPaste, DisableMouseCapture, LeaveAlternateScreen, cursor::Show);
    let _ = terminal::disable_raw_mode();
}

impl Screen {
    /// Takes over the terminal. `cancel` is set by Esc or Ctrl-C to stop the answer.
    pub fn open(cancel: Arc<AtomicBool>, history_file: PathBuf) -> Result<Screen, String> {
        let history = std::fs::read_to_string(&history_file)
            .map(|t| t.lines().filter(|l| *l != "#V2" && !l.is_empty()).map(|l| l.replace("\\n", "\n").replace("\\\\", "\\")).collect())
            .unwrap_or_default();
        terminal::enable_raw_mode().map_err(|e| format!("terminal: {e}"))?;
        // Before the screen's thread starts reading keys, which would swallow the terminal's answer.
        let typed: Vec<char> = crate::colours::detect().chars().collect();
        let mut out = std::io::stdout();
        execute!(out, EnterAlternateScreen, EnableMouseCapture, EnableBracketedPaste, EnableFocusChange).map_err(|e| format!("terminal: {e}"))?;
        // Shift-Enter for a new line where the terminal can tell it apart.
        if terminal::supports_keyboard_enhancement().unwrap_or(false) {
            let _ = execute!(out, PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES));
        }
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            previous(info);
        }));
        let state = Arc::new(Mutex::new(State {
            items: Vec::new(),
            cursor: typed.len(),
            input: typed,
            history,
            browsing: None,
            top: None,
            busy: false,
            verb: VERBS[0],
            last_verb: usize::MAX,
            since: Instant::now(),
            queued: Vec::new(),
            steering: Vec::new(),
            question: None,
            choice: None,
            viewing: None,
            jobs: Vec::new(),
            read_to: 0,
            inbox_for: String::new(),
            silent: Vec::new(),
            delivering: Vec::new(),
            tree: Vec::new(),
            looked: None,
            agent_row: 0,
            inbox_at: 0,
            selected_button: 0,
            commands: Vec::new(),
            now: None,
            suggestion: 0,
            picker: None,
            sessions: None,
            accept_empty: false,
            hide_suggestions: false,
            files: None,
            selection: None,
            dragging: None,
            input_anchor: None,
            withdrawn: Vec::new(),
            chord_x: false,
            toast: None,
            quit_armed: None,
            info: Info { model: String::new(), effort: String::new(), cwd: String::new(), name: String::new(), input_tokens: 0, output_tokens: 0, congestion: None, pr: None, mode: String::new(), yolo_ok: false },
            voice: None,
            hits: Hits::default(),
            stop: false,
            repaint: false,
            dirty: true,
        }));
        let (send, lines) = channel();
        let shared = state.clone();
        let keyboard = send.clone();
        let thread = std::thread::spawn(move || run(shared, keyboard, cancel));
        Ok(Screen { state, lines, send, voice: None, thread: Some(thread), history_file })
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let r = f(&mut state);
        state.dirty = true;
        r
    }

    /// The header: the logo, the version, the model and the folder, and lines under it.
    pub fn welcome(&self, lines: Vec<String>) {
        self.with(|s| s.push(Item::new(Kind::Welcome, lines.join("\n"))));
    }

    /// Shows the folder's open pull request on the status line, if it has one, and keeps it up to date:
    /// read in the background every so often, so `gh` never stalls typing or drawing.
    pub fn watch_pr(&self, cwd: PathBuf) {
        let state = self.state.clone();
        std::thread::spawn(move || loop {
            let pr = crate::plugins::context::open_pr(&cwd);
            {
                let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                if s.stop {
                    return;
                }
                if s.info.pr != pr {
                    s.info.pr = pr;
                    s.dirty = true;
                }
            }
            for _ in 0..PR_REFRESH.as_millis().div_ceil(250) {
                std::thread::sleep(Duration::from_millis(250));
                let s = state.lock().unwrap_or_else(|e| e.into_inner());
                if s.stop {
                    return;
                }
            }
        });
    }

    pub fn set_info(&self, model: &str, effort: Option<&str>, cwd: &str) {
        self.with(|s| {
            s.info.switch_model(model);
            s.info.congestion = crate::speed::congestion(model);
            s.info.effort = effort.unwrap_or_default().to_string();
            s.info.cwd = cwd.to_string();
        });
    }

    /// Names the conversation on the status line and in the terminal's own title bar.
    ///
    /// The title bar is where a person looks to tell one window from another, and with several bla terminals
    /// open they are otherwise indistinguishable. Set again after /rename and /resume, because that is
    /// exactly when which conversation you are in has just changed.
    pub fn set_session(&self, name: &str) {
        self.with(|s| s.info.name = crate::util::clip(name.trim(), 60).to_string());
        // OSC 2. Terminals that do not know it ignore it; the string is cleaned first so a conversation
        // named from a prompt cannot write control codes into the title.
        let clean: String = name.trim().chars().filter(|c| !c.is_control()).take(60).collect();
        let mut out = std::io::stdout();
        let _ = write!(out, "\x1b]2;{clean} — bla\x07");
        let _ = out.flush();
    }

    /// The commands that run at once, also while an answer is being written.
    pub fn set_immediate(&self, now: crate::plugin::Immediate) {
        self.state.lock().unwrap().now = Some(now);
    }

    /// This session's totals so far, from the ledger: at the start, and when another conversation is taken up. Counting
    /// from when bla opened showed 0 after every /resume.
    pub fn set_usage(&self, input: u64, output: u64) {
        self.with(|s| {
            s.info.input_tokens = input;
            s.info.output_tokens = output;
        });
    }

    pub fn usage_counts(&self) -> (u64, u64) {
        let s = self.state.lock().unwrap();
        (s.info.input_tokens, s.info.output_tokens)
    }

    /// Keep a single owner of terminal input. Closing the picker drops its sender.
    /// Goes to an agent: the transcript becomes its conversation and the box addresses it. Called when a page
    /// of agents is used to pick one, so looking at the list and going to one are the same gesture.
    pub fn view_agent(&self, id: &str) {
        let lines = agent_lines(id);
        let found = crate::registry::all().into_iter().find(|a| a.id == id);
        let name = found
            .as_ref()
            .map(|a| if a.name.trim().is_empty() { a.kind.label().to_string() } else { a.name.clone() })
            .unwrap_or_else(|| id.to_string());
        let member = found.as_ref().map(|a| a.kind == crate::registry::Kind::Member).unwrap_or(false);
        let retired = found.is_some_and(|a| a.state == crate::registry::State::Retired);
        self.with(|s| {
            s.viewing = Some(Viewed { id: id.to_string(), name: crate::util::clip(&name, 18).to_string(), member, retired, lines, size: 0, looked: Some(Instant::now()), past: None });
            // On the way back, so Enter goes back. Left where it was, it could sit on the agent you are in, and Enter
            // went into that same agent again: nothing changed, and there seemed to be no way out.
            s.agent_row = 0;
            s.top = None;
        });
    }

    /// Opens another conversation to read, the way an agent is gone into: the strip's first row comes back here. For a
    /// piece of work from /jobs, whose conversation is not this one.
    pub fn view_conversation(&self, session: &str, name: &str) {
        let id = crate::registry::id_for_session(session);
        let lines = agent_lines(&id);
        self.with(|s| {
            s.viewing = Some(Viewed {
                id,
                name: crate::util::clip(name, 18).to_string(),
                member: false,
                retired: false,
                lines,
                size: 0,
                looked: Some(Instant::now()),
                past: Some(session.to_string()),
            });
            s.agent_row = 0;
            s.top = None;
        });
    }

    pub fn session_dialog(&self, dialog: crate::picker::Dialog) -> Option<String> {
        let (send, receive) = channel();
        self.with(|s| s.sessions = Some((dialog, send)));
        receive.recv().ok()
    }

    pub fn set_commands(&self, commands: Vec<(String, String)>) {
        self.with(|s| s.commands = commands);
    }

    /// Whether Enter on an empty input is sent as an empty line, for a question that takes one as its answer.
    pub fn accept_empty(&self, yes: bool) {
        self.with(|s| s.accept_empty = yes);
    }

    /// Opens a list to choose from over the conversation.
    pub fn pick(&self, picker: Picker) {
        self.with(|s| s.picker = Some(picker));
    }

    /// A question from an earlier session, drawn again on resuming.
    /// A line of the conversation as it is replayed. Mail that arrived is drawn as the envelope it was, not
    /// as a wall of tags the user appears to have typed: the model was given the framed text and the record
    /// keeps it, but a person reading their own conversation back should see what they saw at the time.
    pub fn replay_user(&self, text: &str) {
        match crate::registry::unquoted(text) {
            Some((title, body)) => self.with(|s| {
                let mut item = Item::new(Kind::Message, clean(&body));
                item.title = title;
                item.done = true;
                s.push(item);
            }),
            None => self.with(|s| s.push(Item::new(Kind::User, clean(text)))),
        }
    }

    /// Plain output, such as a command's.
    pub fn say(&self, text: &str) {
        self.with(|s| s.push(Item::new(Kind::Output, clean(text))));
    }

    /// Prints a panel into the transcript instead of opening a window, so a script never waits on a key.
    pub fn show_page(&self, page: crate::picker::Panel) {
        let mut item = Item::new(Kind::Page, String::new());
        item.page = Some(std::sync::Arc::new(page));
        self.with(|s| s.push(item));
    }

    /// Everything but the header goes; for a new session.
    pub fn clear(&self) {
        self.with(|s| {
            s.items.retain(|i| i.kind == Kind::Welcome);
            s.top = None;
            s.selection = None;
            s.info.input_tokens = 0;
            s.info.output_tokens = 0;
            // The conversation on screen has been replaced, so everything that pointed into the old one goes
            // with it. Left behind, the transcript still showed the previous chat's agent, what you typed was
            // addressed to it, and mail queued for the old identity would have been handed to the new one.
            s.viewing = None;
            s.agent_row = 0;
            s.delivering.clear();
            s.silent.clear();
            s.inbox_for.clear();
            s.inbox_at = 0;
        });
    }

    /// Starts talking: the microphone writes into the same channel the keyboard does, so a spoken
    /// question reaches the chat loop as a typed one. Returns what to tell the user.
    pub fn start_voice(&mut self, endpoint: &str, key: String, language: Option<String>, engine: crate::voice::Engine, cancel: Arc<AtomicBool>) -> Result<String, String> {
        self.stop_voice();
        let voice = crate::voice::Voice::start(endpoint, key, language.clone(), engine, None, self.send.clone(), cancel)?;
        let watch = voice.watch();
        self.with(|s| s.voice = Some(watch));
        self.voice = Some(voice);
        let language = language.map(|l| format!(" in {l}")).unwrap_or_else(|| " in the language you speak first".into());
        let reader = if engine == crate::voice::Engine::Drama { "Drama 3 reads the answers" } else { "this computer's voice reads the answers (/voice drama for Drama 3)" };
        Ok(format!("Talking{language}; {reader}. Esc or \"stop\" in any language stops the answer, /voice off ends it."))
    }

    pub fn stop_voice(&mut self) -> bool {
        self.with(|s| s.voice = None);
        match self.voice.take() {
            Some(v) => {
                v.stop();
                true
            }
            None => false,
        }
    }

    /// Whatever went wrong since the last time we asked: no microphone, Whisper, Drama 3.
    pub fn voice_trouble(&self) -> Option<String> {
        self.voice.as_ref().and_then(|v| v.watch().take_trouble())
    }

    /// True when the microphone gave up and voice mode is over whatever the user wanted.
    pub fn voice_ended(&self) -> bool {
        self.voice.as_ref().is_some_and(|v| v.watch().ended())
    }

    /// Waits for the next line the user sends; None when they quit.
    pub fn read_line(&mut self) -> Option<String> {
        // A quit asked for during the turn that just ended: no queued message is sent after it.
        if QUIT.load(Ordering::Relaxed) {
            QUIT_SEEN.store(true, Ordering::Relaxed);
            return None;
        }
        // A steer that came too late for the answer it meant is the next message.
        let late = self.with(|s| {
            s.busy = false;
            (!s.steering.is_empty()).then(|| s.steering.remove(0))
        });
        let line = match late {
            Some(line) => line,
            None => loop {
                let line = self.lines.recv().ok().flatten()?;
                // A queued message taken back to edit, or already sent with Ctrl-X Ctrl-S, is not sent again.
                let taken = self.with(|s| match s.withdrawn.iter().position(|w| *w == line) {
                    Some(i) => {
                        s.withdrawn.remove(i);
                        true
                    }
                    None => false,
                });
                if !taken {
                    break line;
                }
            },
        };
        self.with(|s| {
            if let Some(i) = s.queued.iter().position(|q| *q == line) {
                s.queued.remove(i);
            }
            // A message that arrived on its own is already on screen as an envelope, and the user never typed
            // it, so it is neither echoed back as something they said nor put in their history to walk through.
            let own = match s.silent.iter().position(|q| *q == line) {
                Some(i) => {
                    s.silent.remove(i);
                    false
                }
                None => true,
            };
            if own && !line.trim().is_empty() {
                s.history.retain(|h| *h != line);
                s.history.push(line.clone());
            }
            if own {
                s.push(Item::new(Kind::User, clean(&line)));
            }
            s.top = None;
            s.busy = true;
            s.verb = next_verb(&mut s.last_verb);
            s.since = Instant::now();
        });
        let history: Vec<String> = self.with(|s| s.history.iter().rev().take(500).rev().cloned().collect());
        let mut text = String::from("#V2\n");
        for h in history {
            text.push_str(&h.replace('\\', "\\\\").replace('\n', "\\n"));
            text.push('\n');
        }
        if let Some(dir) = self.history_file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&self.history_file, text);
        Some(line)
    }

    /// Gives the terminal back for a moment, for something that talks to the user in the ordinary way (`/login`
    /// asks for a key with a hidden prompt). The screen comes back when the guard is dropped.
    pub fn suspend(&self) -> Suspend<'_> {
        restore();
        Suspend { screen: self, resumed: false }
    }

    /// Gives the terminal back.
    pub fn close(mut self) {
        self.with(|s| s.stop = true);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// See [`Screen::suspend`]: the screen takes the terminal back when this is dropped, or at once with [`resume`].
pub struct Suspend<'a> {
    screen: &'a Screen,
    resumed: bool,
}

impl Suspend<'_> {
    /// Takes the screen back now rather than at the end of the borrow.
    pub fn resume(mut self) {
        self.take_back();
    }

    fn take_back(&mut self) {
        if self.resumed {
            return;
        }
        self.resumed = true;
        let _ = terminal::enable_raw_mode();
        let mut out = std::io::stdout();
        let _ = execute!(out, EnterAlternateScreen, EnableMouseCapture, EnableBracketedPaste, EnableFocusChange);
        if terminal::supports_keyboard_enhancement().unwrap_or(false) {
            let _ = execute!(out, PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES));
        }
        // Painted whole again: the other program wrote over the screen.
        self.screen.with(|s| s.dirty = true);
    }
}

impl Drop for Suspend<'_> {
    fn drop(&mut self) {
        self.take_back();
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            self.with(|s| s.stop = true);
            let _ = t.join();
        }
    }
}

impl Ui for Screen {
    fn steer(&mut self) -> Vec<String> {
        self.with(|s| {
            let steer = std::mem::take(&mut s.steering);
            for line in &steer {
                s.history.retain(|h| h != line);
                s.history.push(line.clone());
                s.push(Item::new(Kind::User, clean(line)));
            }
            s.top = None;
            steer
        })
    }

    fn text(&mut self, text: &str) {
        if let Some(v) = &mut self.voice {
            v.feed(text);
        }
        self.with(|s| {
            if let Some(t) = s.last_mut(Kind::Thinking) {
                t.done = true;
                t.took = t.started.elapsed();
            }
            match s.last_mut(Kind::Answer) {
                Some(item) => item.text.push_str(text),
                None => {
                    let mut item = Item::new(Kind::Answer, text);
                    item.done = false;
                    s.push(item);
                    // The thinking is over and the answer is coming: a new verb while it streams.
                    s.verb = next_verb(&mut s.last_verb);
                }
            }
        });
    }

    fn thinking(&mut self, text: &str) {
        self.with(|s| match s.last_mut(Kind::Thinking) {
            Some(item) => item.text.push_str(text),
            None => {
                if text.trim().is_empty() {
                    return;
                }
                let mut item = Item::new(Kind::Thinking, text.trim_start());
                item.done = false;
                // Its own verb, and a different one for the status line, so the two don't say the same word.
                item.verb = next_verb(&mut s.last_verb);
                s.verb = next_verb(&mut s.last_verb);
                s.push(item);
            }
        });
    }

    fn end_reply(&mut self) {
        if let Some(v) = &mut self.voice {
            v.end_reply();
        }
        self.with(|s| {
            for item in s.items.iter_mut().rev().take(3) {
                if !item.done && matches!(item.kind, Kind::Answer | Kind::Thinking) {
                    if item.kind == Kind::Thinking {
                        item.took = item.started.elapsed();
                    }
                    item.done = true;
                    item.cache = None;
                }
            }
        });
    }

    fn tool_start(&mut self, name: &str, summary: &str) {
        self.with(|s| {
            let mut item = Item::new(Kind::Tool, name);
            item.title = clean(summary);
            item.done = false;
            // The status line moves on: a tool is running, and the word is a new one.
            s.verb = next_verb(&mut s.last_verb);
            s.push(item);
        });
    }

    fn tool_end(&mut self, name: &str, output: &ToolOutput) {
        self.with(|s| {
            let item = s.items.iter_mut().rev().find(|i| i.kind == Kind::Tool && !i.done && i.text == name);
            match item {
                Some(item) => {
                    // A plan is always shown in full.
                    item.open = name == "update_plan";
                    item.output = Some(ToolOutput { content: clean(&output.content), is_error: output.is_error });
                    item.done = true;
                    item.took = item.started.elapsed();
                    item.cache = None;
                    // The tool is done; whatever comes next gets a new verb, so the status keeps moving.
                    s.verb = next_verb(&mut s.last_verb);
                }
                // Refused before it started.
                None => {
                    let mut item = Item::new(Kind::Tool, name);
                    s.verb = next_verb(&mut s.last_verb);
                    item.output = Some(ToolOutput { content: clean(&output.content), is_error: output.is_error });
                    s.push(item);
                }
            }
        });
    }

    fn choose(&mut self, question: &str, options: &[String]) -> Option<String> {
        let (send, receive) = channel();
        let options = options.to_vec();
        self.with(|s| {
            s.choice = Some(Choice { text: question.to_string(), options, answer: send });
            s.selected_button = 0;
            s.top = None;
        });
        // Blocks this turn until the user answers, exactly as the approval prompt does. A closed channel means
        // the screen went away, which is the same as nobody answering.
        receive.recv().unwrap_or(None)
    }

    fn approve(&mut self, name: &str, summary: &str, reason: &str) -> Approval {
        let (send, receive) = channel();
        self.with(|s| {
            s.question = Some(Question { name: name.to_string(), summary: clean(summary), reason: clean(reason), answer: send, once: false });
            s.selected_button = 0;
            s.top = None;
        });
        let answer = receive.recv().unwrap_or(Approval::No);
        self.with(|s| {
            let what = match answer {
                Approval::Once => "allowed",
                Approval::Always => "allowed from now on in this project",
                Approval::No => "declined",
            };
            s.push(Item::new(Kind::Notice, format!("{name} {what}")));
        });
        answer
    }

    fn approve_once(&mut self, name: &str, summary: &str, reason: &str) -> bool {
        let (send, receive) = channel();
        self.with(|s| {
            s.question = Some(Question { name: name.to_string(), summary: clean(summary), reason: clean(reason), answer: send, once: true });
            s.selected_button = 0;
            s.top = None;
        });
        let yes = !matches!(receive.recv().unwrap_or(Approval::No), Approval::No);
        self.with(|s| s.push(Item::new(Kind::Notice, format!("{name} {}", if yes { "allowed, this once" } else { "declined" }))));
        yes
    }

    fn notice(&mut self, text: &str) {
        self.with(|s| s.push(Item::new(Kind::Notice, clean(text))));
    }

    fn error(&mut self, text: &str) {
        self.with(|s| {
            if text == "cancelled" {
                s.push(Item::new(Kind::Notice, "Stopped."));
            } else {
                s.push(Item::new(Kind::Error, clean(text)));
            }
        });
    }

    /// Every request's tokens, added to this session's totals: what /usage says for "This session".
    fn usage(&mut self, usage: &Usage) {
        self.with(|s| {
            s.info.input_tokens += usage.input;
            s.info.output_tokens += usage.output;
        });
    }

    fn speed(&mut self, speed: &crate::speed::Speed, congestion: Option<crate::speed::Congestion>) {
        let line = speed.line();
        self.with(|s| {
            // Under the answer too, dim, as the apps show each reply's time: the status line alone went unnoticed.
            s.items.push(Item::new(Kind::Notice, line.clone()));
            s.changed();
            s.info.congestion = congestion;
        });
    }
}

/// Text without terminal escape codes or control characters, tabs as spaces.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.peek() {
                Some('[') => {
                    chars.next();
                    while let Some(&n) = chars.peek() {
                        chars.next();
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    // OSC: up to BEL or ESC \.
                    while let Some(n) = chars.next() {
                        if n == '\u{7}' || (n == '\u{1b}' && chars.peek() == Some(&'\\')) {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            },
            '\t' => out.push_str("    "),
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            '\n' => out.push('\n'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

// ---------- Laying out text ----------

/// Fills rows of at most `width` columns word by word, with a prefix on the first row and another on the rest.
struct Wrap {
    width: usize,
    rest: Vec<(String, Style)>,
    rows: Vec<Row>,
    spans: Vec<Span<'static>>,
    plain: String,
    col: usize,
    indent: usize,
}

impl Wrap {
    fn new(width: usize, first: (&str, Style), rest: (&str, Style)) -> Wrap {
        Wrap::spans(width, &[(first.0.to_string(), first.1)], &[(rest.0.to_string(), rest.1)])
    }

    /// Prefixes made of several differently styled pieces, such as a quote bar before a list bullet.
    fn spans(width: usize, first: &[(String, Style)], rest: &[(String, Style)]) -> Wrap {
        let pw = |p: &[(String, Style)]| p.iter().map(|(t, _)| t.width()).sum::<usize>();
        let width = width.max(pw(first).max(pw(rest)) + 8);
        let mut w = Wrap { width, rest: rest.to_vec(), rows: Vec::new(), spans: Vec::new(), plain: String::new(), col: 0, indent: 0 };
        w.start(first);
        w
    }

    fn start(&mut self, prefix: &[(String, Style)]) {
        self.plain.clear();
        for (t, s) in prefix {
            if !t.is_empty() {
                self.spans.push(Span::styled(t.clone(), *s));
                self.plain.push_str(t);
            }
        }
        self.col = self.plain.width();
        self.indent = self.col;
    }

    fn newline(&mut self) {
        let spans = std::mem::take(&mut self.spans);
        let plain = std::mem::take(&mut self.plain);
        self.rows.push(Row { line: Line::from(spans), plain });
        let p = self.rest.clone();
        self.start(&p);
    }

    fn put(&mut self, text: &str, style: Style) {
        match self.spans.last_mut() {
            Some(last) if last.style == style && self.col > self.indent => last.content.to_mut().push_str(text),
            _ => self.spans.push(Span::styled(text.to_string(), style)),
        }
        self.plain.push_str(text);
        self.col += text.width();
    }

    fn word(&mut self, word: &str, style: Style) {
        let w = word.width();
        let space = word.chars().all(char::is_whitespace);
        if space && self.col == self.indent && !self.rows.is_empty() {
            return;
        }
        if self.col + w <= self.width {
            self.put(word, style);
        } else if space {
            self.newline();
        } else if w <= self.width - self.indent.max(self.rest.iter().map(|(t, _)| t.width()).sum()) && self.col > self.indent {
            self.newline();
            self.put(word, style);
        } else {
            for c in word.chars() {
                let cw = c.width().unwrap_or(0);
                if self.col + cw > self.width {
                    self.newline();
                }
                let mut b = [0; 4];
                self.put(c.encode_utf8(&mut b), style);
            }
        }
    }

    fn text(&mut self, text: &str, style: Style) {
        let mut start = 0;
        let mut space = None;
        for (i, c) in text.char_indices() {
            let s = c.is_whitespace();
            if space.is_some_and(|was| was != s) {
                self.word(&text[start..i], style);
                start = i;
            }
            space = Some(s);
        }
        if start < text.len() {
            self.word(&text[start..], style);
        }
    }

    fn finish(mut self) -> Vec<Row> {
        if !self.spans.is_empty() || self.rows.is_empty() || self.col > self.indent {
            self.newline();
        }
        self.rows
    }
}

fn wrapped(text: &str, width: usize, first: (&str, Style), rest: (&str, Style), style: Style) -> Vec<Row> {
    let mut rows = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        let mut w = if i == 0 { Wrap::new(width, first, rest) } else { Wrap::new(width, rest, rest) };
        w.text(line, style);
        rows.extend(w.finish());
    }
    rows
}

#[path = "markdown.rs"]
mod md;
use md::markdown;

fn blank() -> Row {
    Row { line: Line::default(), plain: String::new() }
}

fn elapsed(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{}s", s)
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

fn welcome(text: &str, width: usize) -> Vec<Row> {
    let dim = Style::default().fg(Color::DarkGray);
    let mut info: Vec<(String, Style)> = vec![
        (format!("bla {}", env!("CARGO_PKG_VERSION")), Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
        ("BLABLADOR on the command line".into(), Style::default()),
        (String::new(), Style::default()),
    ];
    for (i, line) in text.lines().enumerate() {
        info.push((line.to_string(), if i < 2 { Style::default() } else { dim }));
    }
    // The logo itself is pinned to the top right corner of the screen, above the transcript.
    info.iter().flat_map(|(t, s)| wrapped(t, width, (" ", Style::default()), (" ", Style::default()), *s)).collect()
}

/// The pinned logo, 14 × 6 characters: blablador-ng-notext.svg (28 × 30 pixels) an eighth of its height, drawn in
/// the terminal's own colour so it is dark on light terminals and light on dark ones, like the SVG's dark mode.
pub const SMALL_LOGO: [&str; 6] = ["▄▀▀▀▀▀▀▀▀▀▀▀▀▄", "█ ▄█▄  ▄█    █", "█   ▄▄▄   ██ █", "█    ▀    ██ █", "▀▄▄▄▄▄▄▄▄▄██ █", "            ▀█"];

/// The same logo with the eyes shut — a lid where each pupil was, the usual way block art blinks. Same width, so it
/// covers the logo exactly.
const BLINKING_LOGO: [&str; 6] = [SMALL_LOGO[0], "█ ▄▄▄  ▄▄    █", SMALL_LOGO[2], SMALL_LOGO[3], SMALL_LOGO[4], SMALL_LOGO[5]];

/// The eyes are shut for `BLINK_TICKS` ticks (90 ms each) out of every `BLINK_EVERY`: 180 ms about every 4 seconds,
/// which reads as a blink rather than a flicker.
const BLINK_TICKS: usize = 2;
/// How many / suggestions are shown at once; the rest scroll into view.
const SUGGESTIONS_SHOWN: usize = 10;
const BLINK_EVERY: usize = 47;

fn blinking(tick: usize) -> bool {
    tick % BLINK_EVERY < BLINK_TICKS
}

/// Draws the logo in the top right corner over what is there, when the terminal is wide enough for it and for the
/// text beside it. At the tick of a blink the eyes are shut.
fn draw_logo(frame: &mut Frame, transcript: Rect, tick: usize) {
    let logo = if blinking(tick) { &BLINKING_LOGO } else { &SMALL_LOGO };
    let w = SMALL_LOGO[0].chars().count() as u16;
    if transcript.width < w + 40 || transcript.height < SMALL_LOGO.len() as u16 {
        return;
    }
    let x = transcript.x + transcript.width.saturating_sub(w + 2);
    for (i, line) in logo.iter().enumerate() {
        frame.buffer_mut().set_string(x, transcript.y + i as u16, line, Style::default());
    }
}

/// Gives `colour` to the text that has none of its own; accents, links and highlighted code keep theirs.
fn in_colour(mut rows: Vec<Row>, colour: Option<Color>) -> Vec<Row> {
    if let Some(colour) = colour {
        for span in rows.iter_mut().flat_map(|r| r.line.spans.iter_mut()) {
            span.style.fg.get_or_insert(colour);
        }
    }
    rows
}

/// The rows of one item at a width; a blank row separates items.
fn render(item: &Item, width: usize, tick: usize) -> Vec<Row> {
    let dim = Style::default().fg(Color::DarkGray);
    let mut rows = vec![blank()];
    match item.kind {
        Kind::Welcome => return welcome(&item.text, width),
        Kind::User => rows.extend(wrapped(
            &item.text,
            width,
            ("› ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            ("  ", Style::default()),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Kind::Answer => rows.extend(in_colour(markdown(item.text.trim_matches('\n'), width, "● ", Style::default()), crate::colours::strong())),
        Kind::Message => {
            let mut w = Wrap::new(width, ("✉ ", Style::default().fg(ACCENT)), ("  ", dim));
            w.text(&item.title, Style::default().add_modifier(Modifier::BOLD));
            rows.extend(w.finish());
            // The beginning is always there, and only what does not fit is folded away — the same rule a
            // tool's output follows. A message short enough to read at a glance should never need a click,
            // and a long one should never push everything else off the screen.
            let lines: Vec<&str> = item.text.trim_end().lines().collect();
            let shown = if item.open { lines.len() } else { preview().min(lines.len()) };
            let text = lines[..shown].join("\n");
            if !text.is_empty() {
                rows.extend(wrapped(&text, width, ("  ⎿ ", dim), ("    ", dim), Style::default()));
            }
            if lines.len() > shown {
                rows.extend(wrapped(&format!("… {} more lines (click to show)", lines.len() - shown), width, ("    ", dim), ("    ", dim), dim));
            } else if item.open && lines.len() > preview() {
                rows.extend(wrapped("(click to hide)", width, ("    ", dim), ("    ", dim), dim));
            }
        }
        Kind::Thinking => {
            let star = if item.done { "✻ ".to_string() } else { format!("{} ", SPINNER[tick % SPINNER.len()]) };
            // The same potato verbs the apps use while a reply is being worked out.
            let head = if !item.done {
                format!("{}…", item.verb)
            } else if !item.title.is_empty() {
                item.title.clone()
            } else if item.took < Duration::from_secs(1) {
                "Thought process".into()
            } else {
                format!("Thought process, {}", elapsed(item.took))
            };
            let hint = if item.done && !item.open {
                "  (click to show)"
            } else if item.open {
                "  (click to hide)"
            } else {
                ""
            };
            let mut w = Wrap::new(width, (&star, Style::default().fg(ACCENT)), ("  ", dim));
            w.text(&head, Style::default().add_modifier(Modifier::ITALIC));
            w.text(hint, dim);
            rows.extend(w.finish());
            let text = item.text.trim();
            if item.open {
                rows.extend(wrapped(text, width, ("  ", dim), ("  ", dim), dim.add_modifier(Modifier::ITALIC)));
            } else if !item.done {
                let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
                let tail = lines[lines.len().saturating_sub(2)..].join("\n");
                let mut more = wrapped(&tail, width, ("  ", dim), ("  ", dim), dim.add_modifier(Modifier::ITALIC));
                let n = more.len();
                rows.extend(more.drain(n.saturating_sub(2)..));
            }
        }
        Kind::Tool => {
            let (mark, color) = match &item.output {
                None => (SPINNER[tick % SPINNER.len()], ACCENT),
                Some(o) if o.is_error => ("●", Color::Red),
                Some(_) => ("●", Color::Green),
            };
            let mut w = Wrap::new(width, (&format!("{mark} "), Style::default().fg(color)), ("  ", Style::default()));
            w.text(&item.text, Style::default().add_modifier(Modifier::BOLD));
            w.text(" ", Style::default());
            w.text(&item.title, Style::default());
            if item.done && item.took >= Duration::from_secs(2) {
                w.text(&format!("  {}", elapsed(item.took)), dim);
            }
            rows.extend(w.finish());
            if item.output.is_none() && !item.live.trim().is_empty() {
                rows.extend(wrapped(item.live.trim_end(), width, ("  ⎿ ", dim), ("    ", dim), dim));
            }
            if let Some(o) = &item.output {
                let style = if o.is_error { Style::default().fg(Color::Red) } else { dim };
                let lines: Vec<&str> = o.content.trim_end().lines().collect();
                let shown = if item.open { lines.len() } else { preview().min(lines.len()) };
                let text = lines[..shown].join("\n");
                if !text.is_empty() {
                    rows.extend(wrapped(&text, width, ("  ⎿ ", dim), ("    ", dim), style));
                }
                if lines.len() > shown {
                    rows.extend(wrapped(&format!("… {} more lines (click to show)", lines.len() - shown), width, ("    ", dim), ("    ", dim), dim));
                } else if item.open && lines.len() > preview() {
                    rows.extend(wrapped("(click to hide)", width, ("    ", dim), ("    ", dim), dim));
                }
            }
        }
        Kind::Output => rows.extend(wrapped(&item.text, width, ("", Style::default()), ("", Style::default()), Style::default())),
        Kind::Page => {
            if let Some(page) = &item.page {
                for line in crate::picker::body_lines(page, width, false, None) {
                    let plain: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                    rows.push(Row { line, plain });
                }
            }
        }
        Kind::Notice => rows.extend(wrapped(&item.text, width, ("  ", dim), ("  ", dim), dim)),
        Kind::Error => {
            rows.extend(wrapped(&item.text, width, ("✗ ", Style::default().fg(Color::Red)), ("  ", Style::default()), Style::default().fg(Color::Red)))
        }
    }
    rows
}

// ---------- The input box ----------

/// Where each character of the input goes in a box `width` wide: (row, column), plus the end.
fn input_layout(input: &[char], width: usize) -> Vec<(usize, usize)> {
    let width = width.max(4);
    let mut pos = Vec::with_capacity(input.len() + 1);
    let (mut row, mut col) = (0, 0);
    for &c in input {
        if c == '\n' {
            pos.push((row, col));
            row += 1;
            col = 0;
            continue;
        }
        let w = c.width().unwrap_or(0);
        if col + w > width {
            row += 1;
            col = 0;
        }
        pos.push((row, col));
        col += w;
    }
    if col >= width {
        row += 1;
        col = 0;
    }
    pos.push((row, col));
    pos
}

/// Rows the input box takes: one per line of text, up to `INPUT_MAX_ROWS`, after which it scrolls.
fn input_height(input: &[char], width: usize) -> u16 {
    input_lines(input, width).len().clamp(1, INPUT_MAX_ROWS) as u16
}

/// Lines the input box grows with before it scrolls, as the composer does in the apps.
const INPUT_MAX_ROWS: usize = 6;

fn input_lines(input: &[char], width: usize) -> Vec<String> {
    let layout = input_layout(input, width);
    let rows = layout.last().map(|p| p.0 + 1).unwrap_or(1);
    let mut lines = vec![String::new(); rows];
    for (i, &c) in input.iter().enumerate() {
        if c != '\n' {
            lines[layout[i].0].push(c);
        }
    }
    lines
}

// ---------- Drawing ----------

fn draw(frame: &mut Frame, s: &mut State, tick: usize) {
    if let Some((picker, _)) = &mut s.sessions {
        picker.draw(frame);
        return;
    }
    let area = frame.area();
    let dim = Style::default().fg(Color::DarkGray);
    let mut hits = Hits::default();
    let inner_width = area.width.saturating_sub(4).max(4) as usize;
    let input_rows = input_height(&s.input, inner_width);

    let mut bottom: Vec<(u16, &str)> = Vec::new();
    // Who is working, re-read about once a second: it comes off disk and only changes when an agent does.
    if s.looked.is_none_or(|at| at.elapsed() > Duration::from_millis(900)) {
        s.looked = Some(Instant::now());
        // The mode, which /yolo and /safe change as well as Shift+Tab.
        if let Some(Ok(mode)) = s.now.clone().and_then(|now| now("permission-mode", "")) {
            s.info.yolo_ok |= mode == "yolo";
            s.info.mode = mode;
        }
        // This conversation's tree, not every agent on the machine — one file, by where records are kept.
        // Another chat's workers are not yours to watch or talk to, and listing them beside "main" says they
        // are. The whole tree is kept, not just the top level, so going into an agent can show *its* agents.
        s.tree = crate::registry::mine()
            .into_iter()
            .map(|a| {
                // While it is working, time runs now — not to its last record. An agent waiting on a long
                // command writes nothing, so measuring to its last line froze the clock at a second or two
                // for exactly the jobs anyone would want to time.
                let until = if a.state == crate::registry::State::Working { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(a.at) } else { a.at };
                let row = Running {
                    name: crate::util::clip(if a.name.trim().is_empty() { a.kind.label() } else { &a.name }, 18).to_string(),
                    doing: crate::util::clip(&a.doing, 36).to_string(),
                    member: a.kind == crate::registry::Kind::Member,
                    id: a.id.clone(),
                    job: None,
                    seconds: until.saturating_sub(a.started),
                    tokens: a.tokens,
                };
                (a.parent.unwrap_or_default(), a.state == crate::registry::State::Working, row)
            })
            .collect();
        // Not the one being waited for: that is already on screen as the running tool call, and listing it
        // again as something in the background says it has been put there when it has not.
        let waiting_on = crate::jobs::foreground();
        s.jobs = crate::jobs::table()
            .all()
            .into_iter()
            // Not an agent: an agent is already a row of its own, from the registry, where it says what it
            // is doing rather than how long its job has been open. Listed from both it appeared twice —
            // once as itself and once as what looked like a command it was running.
            .filter(|j| j.sort != crate::jobs::Sort::Agent)
            .filter(|j| j.running && Some(j.id) != waiting_on)
            .map(|j| Running {
                name: crate::util::clip(&j.name, 18).to_string(),
                doing: crate::util::clip(&j.status, 36).to_string(),
                member: false,
                id: format!("job:{}", j.id),
                job: Some(j.id),
                seconds: j.seconds,
                tokens: 0,
            })
            .take(5)
            .collect();
        s.agent_row = s.agent_row.min(strip(s).len());
    }
    // Anything that was let go and has since ended says so, into the mailbox of whoever started it. Done from
    // here because the screen already beats once a second, so no job needs a thread sitting and waiting.
    crate::jobs::table().reap();
    // What the command in hand has written so far, under the tool call that is running. Read every frame and
    // never consumed, so what the model later reads with bash_output is untouched.
    if let Some(job) = crate::jobs::foreground() {
        if let Some(text) = crate::jobs::table().peek(job, preview().max(8)) {
            if let Some(item) = s.items.iter_mut().rev().find(|i| i.kind == Kind::Tool && i.output.is_none()) {
                if item.live != text {
                    item.live = text;
                    item.cache = None;
                }
            }
        }
    }
    // Mail from another session. It is shown as it arrives rather than waiting for the model to go and look,
    // because a message nobody is told about is not a message.
    //
    // And it is handed to the model, not merely announced. A message that sits in a box until somebody thinks
    // to call `read_messages` is a message that is never answered: the whole reason to write to another
    // session is that something there should happen. Only when this conversation is free, though — never into
    // the middle of an answer, a question waiting for the user, or a compaction — so it is held until then.
    if let Some(me) = crate::registry::self_id() {
        // Where this conversation had read up to when it last ran. Without it, starting bla again delivered
        // every message in the mailbox afresh.
        if s.inbox_for != me {
            s.inbox_at = crate::registry::marked(&me);
            s.inbox_for = me.clone();
        }
        let (arrived, next) = crate::registry::inbox(&me, s.inbox_at);
        if !arrived.is_empty() {
            // Moved in memory now, so the next frame does not pick the same mail up again — but not written
            // down until it has actually been handed over. Recording it as read while it is still queued
            // means a bla that is closed or killed in between loses the message for good.
            s.inbox_at = next;
            s.read_to = next;
            for message in arrived {
                let who = if message.from_name.trim().is_empty() { message.from.clone() } else { message.from_name.clone() };
                let mut item = Item::new(Kind::Message, clean(message.text.trim()));
                item.title = format!("Message from {}", crate::util::clip(&who, 40));
                item.done = true;
                s.push(item);
                // Framed as what it is on the way in, so that what another session wrote arrives as
                // something said, and not as a line of this conversation's own instructions. The frame is
                // for the model; the envelope above is what a person reads, so the tags are not shown twice.
                let framed = crate::registry::quoted(&message);
                s.silent.push(framed.clone());
                s.delivering.push(framed);
            }
            s.toast("A message arrived");
        }
    }
    let status_h = if s.busy || s.toast.is_some() { 1 } else { 0 };
    let voice_h = if s.voice.is_some() { 1 } else { 0 };
    let question_h = if s.question.is_some() { 5 } else { 0 };
    let choice_h = s.choice.as_ref().map(|c| c.options.len() as u16 + 4).unwrap_or(0);
    let queue_h = (s.queued.len() + s.steering.len()).min(3) as u16;
    // main, plus whatever agents are working right now. Nothing is shown when nothing is running: a strip that
    // is always there is furniture, and the point is to notice when something else is going on.
    //
    // While you are inside an agent the strip is always drawn, and the agent you are in is on it even when it
    // has stopped working. It is the way back: without it, going into an agent that then finished — or into an
    // idle one from /jobs — left the conversation showing that agent with nothing on screen saying how to
    // leave it.
    let running = strip(s);
    let agents_h = if running.is_empty() { 0 } else { running.len() as u16 + 1 };
    bottom.push((status_h, "status"));
    let below = status_h + voice_h + question_h + choice_h + agents_h + queue_h + input_rows + 2 + 1;
    let transcript = Rect { x: 0, y: 0, width: area.width, height: area.height.saturating_sub(below) };
    let mut y = transcript.height;

    // The conversation — this one, or the agent being looked at.
    let width = transcript.width.saturating_sub(2).max(10) as usize;
    if let Some(seen) = &mut s.viewing {
        // Re-read about once a second, so a running agent is watched rather than frozen — but only when its
        // log has actually grown. Parsing the whole thing every second on the drawing thread made going into
        // a long-running agent feel stuck, and a log holds one line per piece of a reply, so "the whole
        // thing" is thousands of lines within a minute or two.
        if seen.looked.is_none_or(|at| at.elapsed() > Duration::from_millis(900)) {
            seen.looked = Some(Instant::now());
            let size = std::fs::metadata(crate::registry::log_of(&seen.id)).map(|m| m.len()).unwrap_or(0);
            if size != seen.size || seen.lines.is_empty() {
                seen.size = size;
                seen.lines = agent_lines(&seen.id);
                seen.retired = is_retired(&seen.id);
            }
        }
        let seen = s.viewing.clone().expect("just checked");
        let mut rows: Vec<Line> = Vec::new();
        for (mine, text) in &seen.lines {
            for (i, part) in crate::picker::wrap(text, width.saturating_sub(2)).iter().enumerate() {
                let mark = if i > 0 { "  " } else if *mine { "· " } else { "› " };
                let style = if *mine { Style::default() } else { Style::default().add_modifier(Modifier::BOLD) };
                rows.push(Line::from(vec![Span::styled(mark, dim), Span::styled(part.to_string(), style)]));
            }
        }
        if rows.is_empty() {
            rows.push(Line::from(Span::styled(format!("@{} has not said anything yet.", seen.name), dim)));
        }
        let height = transcript.height as usize;
        let first = rows.len().saturating_sub(height);
        for (i, row) in rows.into_iter().skip(first).take(height).enumerate() {
            frame.render_widget(Paragraph::new(row), Rect { x: 2, y: transcript.y + i as u16, width: width as u16, height: 1 });
        }
        y = transcript.height;
    } else {
    let mut flat: Vec<(usize, usize)> = Vec::new();
    for (i, item) in s.items.iter_mut().enumerate() {
        let animated = !item.done;
        if animated || item.cache.as_ref().map(|c| c.0) != Some(width as u16) {
            item.cache = Some((width as u16, render(item, width, tick)));
        }
        let n = item.cache.as_ref().map(|c| c.1.len()).unwrap_or(0);
        flat.extend((0..n).map(|r| (i, r)));
    }
    let total = flat.len();
    let height = transcript.height as usize;
    let max_top = total.saturating_sub(height);
    if s.top.is_some_and(|t| t >= max_top) {
        s.top = None;
    }
    let top = s.top.unwrap_or(max_top);
    let selection = s.selection.map(|(a, b)| if (a.row, a.col) <= (b.row, b.col) { (a, b) } else { (b, a) });
    for (screen_row, &(item, r)) in flat.iter().skip(top).take(height).enumerate() {
        let row = &s.items[item].cache.as_ref().expect("rendered").1[r];
        let y = transcript.y + screen_row as u16;
        frame.buffer_mut().set_line(transcript.x + 1, y, &row.line, width as u16);
        hits.rows.push((item, top + screen_row));
        if let Some((a, b)) = selection {
            let abs = top + screen_row;
            if abs >= a.row && abs <= b.row {
                let from = if abs == a.row { a.col } else { 0 };
                let to = if abs == b.row { b.col } else { width };
                for x in from..to.min(width) {
                    if let Some(cell) = frame.buffer_mut().cell_mut(Position::new(transcript.x + 1 + x as u16, y)) {
                        cell.set_style(Style::default().add_modifier(Modifier::REVERSED));
                    }
                }
            }
        }
    }
    // The scroll bar, when there is more than fits.
    if total > height && height > 0 {
        let bar = Rect { x: transcript.width.saturating_sub(1), y: transcript.y, width: 1, height: transcript.height };
        let thumb = (height * height / total).max(1);
        let pos = if max_top == 0 { 0 } else { (height - thumb) * top / max_top };
        for i in 0..height {
            let (symbol, style) = if i >= pos && i < pos + thumb { ("┃", Style::default().fg(ACCENT)) } else { ("│", dim) };
            frame.buffer_mut().set_string(bar.x, bar.y + i as u16, symbol, style);
        }
        hits.bar = Some(bar);
        if s.top.is_some() {
            let below = total - (top + height);
            let label = format!(" ↓ {below} more lines · click or End ");
            let w = label.width() as u16;
            let r = Rect { x: transcript.width.saturating_sub(w + 2), y: transcript.y + transcript.height - 1, width: w, height: 1 };
            frame.render_widget(Clear, r);
            frame.buffer_mut().set_string(r.x, r.y, &label, Style::default().fg(Color::Black).bg(ACCENT));
            hits.jump = Some(r);
        }
    }
    hits.transcript = transcript;
    hits.total = total;
    hits.top = top;
    // The small logo sits in the corner over the first rows, so it doesn't scroll away with the chat.
    draw_logo(frame, transcript, tick);

    // What is running, or a short message.
    if status_h > 0 {
        let line = if let Some((t, _)) = &s.toast {
            Line::from(Span::styled(format!("  {t}"), Style::default().fg(ACCENT)))
        } else {
            Line::from(vec![
                Span::styled(format!("  {} ", SPINNER[tick % SPINNER.len()]), Style::default().fg(ACCENT)),
                Span::styled(format!("{}… ", s.verb), Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
                // What you can do about it, where you are already looking. The input box says this too, but
                // only while it is empty and only in grey behind the cursor — so the one key that gets a long
                // command out of your way was, in practice, invisible.
                Span::styled(
                    match crate::jobs::foreground() {
                        Some(_) => format!("({} · Esc stops it · ", elapsed(s.since.elapsed())),
                        None => format!("({} · Esc to stop)", elapsed(s.since.elapsed())),
                    },
                    dim,
                ),
                Span::styled(if crate::jobs::foreground().is_some() { "Ctrl-B backgrounds it" } else { "" }, Style::default().fg(ACCENT)),
                Span::styled(if crate::jobs::foreground().is_some() { ")" } else { "" }, dim),
            ])
        };
        // Where those words are, so a click on them does what they say.
        if s.toast.is_none() && crate::jobs::foreground().is_some() {
            let before = format!("  {} {}… ({} · Esc stops it · ", SPINNER[tick % SPINNER.len()], s.verb, elapsed(s.since.elapsed()));
            let at = before.width() as u16;
            hits.background = Some(Rect { x: at, y, width: "Ctrl-B backgrounds it".width() as u16, height: 1 });
        }
        frame.render_widget(Paragraph::new(line), Rect { x: 0, y, width: area.width, height: 1 });
        y += 1;
    }

    // The microphone: what it is doing and how loud the room is.
    if let Some(watch) = &s.voice {
        let status = watch.status();
        let symbol = match status.mode {
            crate::voice::Mode::Speaking => "🔊",
            crate::voice::Mode::Transcribing => "✎",
            _ => "🎙",
        };
        let meter: String = (0..12).map(|i| if status.level * 12.0 > i as f32 { '▇' } else { '▁' }).collect();
        let colour = if status.mode == crate::voice::Mode::Speaking { ACCENT } else { Color::Green };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(format!("  {symbol}  "), Style::default().fg(colour)),
                Span::styled(format!("{:<14}", status.mode.label()), Style::default().fg(colour).add_modifier(Modifier::BOLD)),
                Span::styled(meter, Style::default().fg(colour)),
                Span::styled("   Esc stops it (or drops what you are saying) · /voice off", dim),
            ])),
            Rect { x: 0, y, width: area.width, height: 1 },
        );
        y += 1;
    }

    }

    // A question with buttons.
    if let Some(q) = &s.question {
        let r = Rect { x: 0, y, width: area.width, height: question_h };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(ACCENT))
            .title(Span::styled(" Allow? ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)));
        let inner = block.inner(r);
        frame.render_widget(block, r);
        let head = Line::from(vec![
            Span::styled(format!("{} ", q.name), Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(q.summary.lines().next().unwrap_or_default().to_string()),
        ]);
        frame.render_widget(Paragraph::new(head), Rect { height: 1, ..inner });
        frame.render_widget(
            Paragraph::new(Span::styled(q.reason.lines().next().unwrap_or_default().to_string(), dim)),
            Rect { y: inner.y + 1, height: 1, ..inner },
        );
        let mut x = inner.x;
        for (i, (label, answer)) in q.buttons().into_iter().enumerate()
        {
            let w = label.width() as u16;
            let style = if i == s.selected_button {
                Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().add_modifier(Modifier::REVERSED)
            };
            let b = Rect { x, y: inner.y + 2, width: w.min(inner.right().saturating_sub(x)), height: 1 };
            frame.buffer_mut().set_string(b.x, b.y, label, style);
            hits.buttons.push((b, answer));
            x += w + 2;
        }
        y += question_h;
    }

    // Messages waiting for the answer to end, and steers waiting for its next step.
    for (mark, q) in s.steering.iter().map(|q| ("  ↪ ", q)).chain(s.queued.iter().map(|q| ("  ⏳ ", q))).take(3) {
        let line = Line::from(vec![Span::styled(mark, dim), Span::styled(crate::util::clip(q.lines().next().unwrap_or_default(), 300).to_string(), dim)]);
        frame.render_widget(Paragraph::new(line), Rect { x: 0, y, width: area.width, height: 1 });
        y += 1;
    }

    // The input.
    let r = Rect { x: 0, y, width: area.width, height: input_rows + 2 };
    let border = if s.question.is_some() { dim } else { Style::default().fg(ACCENT) };
    let block = Block::default().borders(Borders::ALL).border_type(BorderType::Rounded).border_style(border);
    let inner = Rect { x: r.x + 2, y: r.y + 1, width: r.width.saturating_sub(4), height: input_rows };
    frame.render_widget(block, r);
    // Whose conversation this box is writing into, on its top edge. The box itself says "Message @name…"
    // only while it is empty; once you start typing, the border is the only thing still saying where the
    // words are going — and sending a line to the wrong agent is not a mistake you can take back.
    if let Some(seen) = &s.viewing {
        let label = format!(" {} ", crate::util::clip(&seen.name, 40));
        let at = r.width.saturating_sub(label.width() as u16 + 2);
        if at > 10 {
            frame.buffer_mut().set_string(at, r.y, &label, Style::default().fg(ACCENT).add_modifier(Modifier::BOLD));
        }
    } else if !s.info.name.is_empty() {
        // Which conversation this is, where the eye already is: after /resume or /rename, and with two terminals open.
        let label = format!(" {} ", crate::util::clip(&s.info.name, (r.width as usize / 2).max(12)));
        let at = r.width.saturating_sub(label.width() as u16 + 2);
        if at > 10 {
            frame.buffer_mut().set_string(at, r.y, &label, dim);
        }
    }
    hits.input = inner;
    let layout = input_layout(&s.input, inner_width);
    let cursor_at = layout[s.cursor.min(s.input.len())];
    let first_row = cursor_at.0.saturating_sub(input_rows as usize - 1);
    if s.input.is_empty() {
        let hint =
            if let Some(seen) = &s.viewing {
                // Whatever can be said to it, the way out is the thing to say: this is the only exit.
                // Anything can be written to now: a member on its board, and anything else by waking it on
                // its own conversation. Saying it "reports when it is done" was true only while it was
                // running, and told you not to try exactly when trying would have worked.
                if let Some(session) = &seen.past {
                    &format!("{}: shown here to read · /resume {session} takes it up · Enter or Esc goes back", seen.name)
                } else if seen.retired {
                    &format!("@{} is retired: read only · Enter or Esc goes back", seen.name)
                } else {
                    &format!("Message @{}… · Enter on the empty box or Esc goes back", seen.name)
                }
            } else if s.busy && crate::jobs::foreground().is_some() {
                "Ctrl-B (or Ctrl-X Ctrl-B) puts it in the background · Esc stops it"
            } else if s.busy && !s.queued.is_empty() { "↑ edits the queued message · Ctrl-X Ctrl-S sends it now · Esc stops the answer" } else if s.busy { "Enter queues a message · Ctrl-X Ctrl-S sends it now · Esc stops it" } else { "Ask anything · / commands · @file · !shell · Shift-Enter new line" };
        frame.buffer_mut().set_string(inner.x, inner.y, hint, dim);
    } else {
        for (i, text) in input_lines(&s.input, inner_width).iter().enumerate().skip(first_row).take(input_rows as usize) {
            let style = if s.input.first() == Some(&'/') || s.input.first() == Some(&'!') { Style::default().fg(ACCENT) } else { Style::default() };
            frame.buffer_mut().set_string(inner.x, inner.y + (i - first_row) as u16, text, style);
        }
    }
    // The input box's selection, drawn reversed over the text.
    if let Some((lo, hi)) = input_selection(s) {
        let reversed = Style::default().add_modifier(Modifier::REVERSED);
        for i in lo..hi {
            let (row, col) = layout[i];
            if s.input[i] != '\n' && row >= first_row && row < first_row + input_rows as usize {
                frame.buffer_mut().set_string(inner.x + col as u16, inner.y + (row - first_row) as u16, s.input[i].to_string(), reversed);
            }
        }
    }
    frame.buffer_mut().set_string(r.x + 1, inner.y, "›", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD));
    if s.question.is_none() {
        frame.set_cursor_position(Position::new(inner.x + cursor_at.1 as u16, inner.y + (cursor_at.0 - first_row) as u16));
    }
    y += input_rows + 2;

    // main and the agents working for it, with the selected one marked. /jobs opens the one you pick.
    //
    // Two things are marked, because they are two different things: ● is where you *are*, and the highlight is
    // what Enter would go to. Marking only the cursor meant that after going into an agent the strip said you
    // were on main while the whole transcript was the agent's.
    if agents_h > 0 {
        let viewing = s.viewing.as_ref().map(|v| v.id.clone());
        let row = |here: bool, cursor: bool, name: &str, doing: &str| {
            let mark = if here { "● " } else { "○ " };
            let style = match (here, cursor) {
                (_, true) => Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD),
                (true, false) => Style::default().add_modifier(Modifier::BOLD),
                _ => dim,
            };
            let mut spans = vec![Span::styled(mark, Style::default().fg(ACCENT)), Span::styled(format!(" {name} "), style)];
            if !doing.is_empty() {
                spans.push(Span::styled(format!("  {doing}"), dim));
            }
            Line::from(spans)
        };
        let up = above(s);
        let (up_name, back) = match &up {
            Some((_, name)) => (format!("↑ {name}"), "Enter goes back up"),
            None => ("main".to_string(), ""),
        };
        frame.render_widget(Paragraph::new(row(viewing.is_none(), s.agent_row == 0, &up_name, back)), Rect { x: 2, y, width: area.width.saturating_sub(2), height: 1 });
        y += 1;
        for (i, agent) in running.iter().enumerate() {
            let line = row(viewing.as_deref() == Some(agent.id.as_str()), s.agent_row == i + 1, &agent.name, &agent.doing);
            // How long and how much, right-aligned, the way a job listing reads.
            let spent = format!("{} · {} tok", spell_short(agent.seconds), crate::util::short(agent.tokens));
            let place = Rect { x: 2, y, width: area.width.saturating_sub(2), height: 1 };
            frame.render_widget(Paragraph::new(line), place);
            let at = area.width.saturating_sub(spent.width() as u16 + 2);
            if at > 24 {
                frame.buffer_mut().set_string(at, y, &spent, dim);
            }
            y += 1;
        }
    }

    // A question from the model, with its own options.
    if let Some(c) = &s.choice {
        let r = Rect { x: 0, y, width: area.width, height: choice_h };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(ACCENT))
            .title(Span::styled(" Which? ", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)));
        let inner = block.inner(r);
        frame.render_widget(block, r);
        // The question is the model's text, so it is cleaned before it is drawn: it must not redraw this box.
        frame.render_widget(
            Paragraph::new(Span::styled(clean(&c.text), Style::default().add_modifier(Modifier::BOLD))),
            Rect { height: 1, ..inner },
        );
        for (i, option) in c.options.iter().enumerate() {
            let style = if i == s.selected_button {
                Style::default().fg(Color::Black).bg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let row = Rect { y: inner.y + 2 + i as u16, height: 1, ..inner };
            if row.y < inner.bottom() {
                let label = format!(" {}. {} ", i + 1, clean(option));
                frame.buffer_mut().set_string(row.x, row.y, &label, style);
                hits.choices.push((Rect { width: label.width() as u16, ..row }, i));
            }
        }
        y += choice_h;
    }

    // The status line. The PR# link at its end is underlined, and a click opens the pull request.
    let (spans, at) = status_line(&s.info, area.width);
    if let Some((x, w)) = at {
        hits.pr = Some(Rect { x, y, width: w, height: 1 });
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), Rect { x: 0, y, width: area.width, height: 1 });

    // Files for the `@word` being typed, over the conversation just above the input, the way commands are.
    let files = s.file_matches();
    if !files.is_empty() {
        s.suggestion = s.suggestion.min(files.len() - 1);
        let rows = files.len().min(SUGGESTIONS_SHOWN).min(r.y as usize).max(1);
        let first = s.suggestion.saturating_sub(rows - 1).min(files.len() - rows);
        let top = r.y.saturating_sub(rows as u16);
        for (n, path) in files.iter().enumerate().skip(first).take(rows) {
            let row = Rect { x: 1, y: top + (n - first) as u16, width: area.width.saturating_sub(2), height: 1 };
            let arrow = if n == first && first > 0 { "↑" } else if n + 1 == first + rows && first + rows < files.len() { "↓" } else { " " };
            let style = if n == s.suggestion { Style::default().fg(Color::Black).bg(ACCENT) } else { Style::default() };
            frame.render_widget(Clear, row);
            frame.render_widget(Paragraph::new(Line::from(Span::styled(format!("{arrow}@{path}"), style))).style(style), row);
        }
    }
    // / suggestions, over the conversation just above the input.
    let suggestions = s.suggestions();
    if !suggestions.is_empty() {
        s.suggestion = s.suggestion.min(suggestions.len() - 1);
        // At most SUGGESTIONS_SHOWN rows; the window follows the selection, so Up/Down (and the wheel) reach them all.
        let rows = suggestions.len().min(SUGGESTIONS_SHOWN).min(r.y as usize).max(1);
        let first = s.suggestion.saturating_sub(rows - 1).min(suggestions.len() - rows);
        let h = rows as u16;
        let top = r.y.saturating_sub(h);
        let name_w = suggestions.iter().map(|&i| s.commands[i].0.width()).max().unwrap_or(0) + 2;
        let more_above = first > 0;
        let more_below = first + rows < suggestions.len();
        for (n, &i) in suggestions.iter().enumerate().skip(first).take(rows) {
            let row = Rect { x: 1, y: top + (n - first) as u16, width: area.width.saturating_sub(2), height: 1 };
            let arrow = if n == first && more_above { "↑" } else if n + 1 == first + rows && more_below { "↓" } else { " " };
            let (name, help) = &s.commands[i];
            let selected = n == s.suggestion;
            let style = if selected { Style::default().fg(Color::Black).bg(ACCENT) } else { Style::default() };
            frame.render_widget(Clear, row);
            let line = Line::from(vec![
                Span::styled(format!("{arrow}/{name:<name_w$}"), style.add_modifier(Modifier::BOLD)),
                Span::styled(format!("{help} "), if selected { style } else { dim }),
            ]);
            frame.render_widget(Paragraph::new(line).style(style), row);
            hits.suggestions.push((row, n));
        }
    }
    // The picker, a box over the conversation.
    if let Some(p) = s.picker.as_mut() {
        let shown = p.shown();
        p.selected = p.selected.min(shown.len().saturating_sub(1));
        let t = hits.transcript;
        let rows = (shown.len().max(1) as u16).min(t.height.saturating_sub(2).max(1)).min(16);
        let width = t.width.saturating_sub(2).min(100);
        let rect = Rect { x: t.x + (t.width - width) / 2, y: (t.y + t.height).saturating_sub(rows + 2), width, height: rows + 2 };
        let visible = rows as usize;
        if p.selected < p.top {
            p.top = p.selected;
        } else if p.selected >= p.top + visible {
            p.top = p.selected + 1 - visible;
        }
        p.top = p.top.min(shown.len().saturating_sub(visible));
        let title = if p.filter.is_empty() { format!(" {} ", p.title) } else { format!(" {}: {} ", p.title, p.filter) };
        let footer = format!(" {}/{} · ↑↓ Enter · type to filter · Esc ", (p.selected + 1).min(shown.len()), shown.len());
        frame.render_widget(Clear, rect);
        frame.render_widget(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(ACCENT))
                .title(Span::styled(title, Style::default().add_modifier(Modifier::BOLD)))
                .title_bottom(Line::from(Span::styled(footer, dim)).right_aligned()),
            rect,
        );
        let label_w = shown.iter().map(|&i| p.choices[i].1.width()).max().unwrap_or(0) + 2;
        for (n, &i) in shown.iter().enumerate().skip(p.top).take(visible) {
            let row = Rect { x: rect.x + 1, y: rect.y + 1 + (n - p.top) as u16, width: rect.width - 2, height: 1 };
            let (_, label, detail, current) = &p.choices[i];
            let selected = n == p.selected;
            let style = if selected { Style::default().fg(Color::Black).bg(ACCENT) } else { Style::default() };
            let mark = if *current { "* " } else { "  " };
            let line = Line::from(vec![
                Span::styled(format!("{mark}{label:<label_w$}"), style.add_modifier(Modifier::BOLD)),
                Span::styled(format!("{detail} "), if selected { style } else { dim }),
            ]);
            frame.render_widget(Paragraph::new(line).style(style), row);
            hits.picks.push((row, n));
        }
        if shown.is_empty() {
            let row = Rect { x: rect.x + 1, y: rect.y + 1, width: rect.width - 2, height: 1 };
            frame.render_widget(Paragraph::new(Span::styled("  nothing matches", dim)), row);
        }
        hits.picker = Some(rect);
    }
    s.hits = hits;
}

fn tokens(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

// ---------- Input ----------

/// One piece of the line under the box, and how soon it gives way when the line is too narrow: the highest goes first,
/// and 0 never does.
struct Piece {
    text: String,
    gives_way: u8,
    kind: PieceKind,
}

#[derive(PartialEq)]
enum PieceKind {
    Model,
    Pr,
    Other,
}

/// What the mode says first, and the hint after it that goes as soon as room is short.
const MODE_HINT: &str = " (shift+tab to cycle)";

fn mode_text(info: &Info) -> String {
    if info.mode.is_empty() { String::new() } else { format!("⏵⏵ {} mode", info.mode) }
}

/// The line under the input box, fitted to `width`: the mode, the model and the tokens always; then whatever else fits,
/// giving way in this order when it does not — the Shift+Tab hint, the price, the effort, an audit's progress, the PR
/// link. No folder (/status has it) and no speed (it is under every answer): a line that ran off the edge showed
/// neither anyway.
fn status_pieces(info: &Info, width: usize) -> (bool, Vec<Piece>) {
    let model = format!("{}{}", short_model(&info.model), if info.congestion.is_some() { " ●" } else { "" });
    let mut pieces = vec![Piece { text: model, gives_way: 0, kind: PieceKind::Model }];
    if !info.effort.is_empty() {
        pieces.push(Piece { text: format!("effort {}", info.effort), gives_way: 3, kind: PieceKind::Other });
    }
    // Sent and received, as arrows: the words took a quarter of the line.
    pieces.push(Piece { text: format!("↑ {} ↓ {}", tokens(info.input_tokens), tokens(info.output_tokens)), gives_way: 0, kind: PieceKind::Other });
    if info.input_tokens + info.output_tokens > 0 {
        pieces.push(Piece { text: price::line(info.input_tokens, info.output_tokens), gives_way: 4, kind: PieceKind::Other });
    }
    if let Some(audit) = audit_line() {
        pieces.push(Piece { text: audit, gives_way: 2, kind: PieceKind::Other });
    }
    if let Some(pr) = &info.pr {
        pieces.push(Piece { text: pr_label(pr), gives_way: 1, kind: PieceKind::Pr });
    }
    let mut hint = !info.mode.is_empty();
    while status_text(info, hint, &pieces).width() > width {
        if hint {
            hint = false;
            continue;
        }
        match pieces.iter().enumerate().filter(|(_, p)| p.gives_way > 0).max_by_key(|(_, p)| p.gives_way).map(|(i, _)| i) {
            Some(i) => {
                pieces.remove(i);
            }
            None => break,
        }
    }
    (hint, pieces)
}

fn status_text(info: &Info, hint: bool, pieces: &[Piece]) -> String {
    let mut out = String::from("  ");
    let mode = mode_text(info);
    if !mode.is_empty() {
        out.push_str(&mode);
        if hint {
            out.push_str(MODE_HINT);
        }
        out.push_str(" · ");
    }
    out.push_str(&pieces.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join(" · "));
    out
}

/// The whole line as text, with room for all of it.
#[cfg(test)]
fn status(info: &Info) -> String {
    let (hint, pieces) = status_pieces(info, usize::MAX);
    status_text(info, hint, &pieces)
}

/// A model's name short enough to leave the line room: Blablador's own names are a name and then a sentence about it
/// ("DeepSeek V4.1 Flash 1214 - fast reasoning & coding, 1M context"), so the part before " - " when that is a name.
fn short_model(model: &str) -> String {
    let head = model.split(" - ").next().unwrap_or(model).trim();
    let name = if head.chars().count() >= 8 { head } else { model };
    if name.chars().count() <= 30 { name.to_string() } else { name.chars().take(29).chain(['…']).collect() }
}

/// The mode after this one, for Shift+Tab: default, careful, plan, and round again — with yolo only in a chat that
/// has been in it.
fn next_mode(now: &str, yolo_ok: bool) -> &'static str {
    match now {
        "default" => "careful",
        "careful" => "plan",
        "plan" if yolo_ok => "yolo",
        _ => "default",
    }
}

/// Shift+Tab: the next mode, straight away (also in the middle of an answer), through the permissions plugin.
fn cycle_mode(s: &mut State) {
    let Some(now) = s.now.clone() else { return };
    let next = next_mode(&s.info.mode, s.info.yolo_ok);
    if let Some(Ok(mode)) = now("permission-mode", next) {
        s.info.mode = mode;
    }
}

/// What a pull request looks like on the status line: `PR#39`.
fn pr_label(pr: &Pr) -> String {
    format!("PR#{}", pr.number)
}

/// The spans of the status line, fitted to `width`, and where the PR# link sits (x, width) when there is one and it
/// fits. The link is underlined; a click opens it.
fn status_line(info: &Info, width: u16) -> (Vec<Span<'static>>, Option<(u16, u16)>) {
    let dim = Style::default().fg(Color::DarkGray);
    let (hint, pieces) = status_pieces(info, width as usize);
    let mut spans = vec![Span::styled("  ", dim)];
    let mode = mode_text(info);
    if !mode.is_empty() {
        // The one that asks nothing in red, the one that changes nothing in cyan.
        let colour = match info.mode.as_str() {
            "yolo" => Color::Red,
            "plan" => Color::Cyan,
            "careful" => Color::Yellow,
            _ => Color::Gray,
        };
        spans.push(Span::styled(mode, Style::default().fg(colour).add_modifier(Modifier::BOLD)));
        if hint {
            spans.push(Span::styled(MODE_HINT, dim));
        }
        spans.push(Span::styled(" · ", dim));
    }
    let mut at = None;
    for (i, piece) in pieces.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", dim));
        }
        let x = spans.iter().map(|s| s.content.width()).sum::<usize>() as u16;
        match piece.kind {
            PieceKind::Model => match (info.congestion, piece.text.strip_suffix(" ●")) {
                (Some(c), Some(name)) => {
                    let colour = match c {
                        crate::speed::Congestion::Clear => Color::Green,
                        crate::speed::Congestion::Busy => Color::Yellow,
                        crate::speed::Congestion::Congested => Color::Red,
                    };
                    spans.push(Span::styled(name.to_string(), dim));
                    spans.push(Span::styled(" ●", Style::default().fg(colour)));
                }
                _ => spans.push(Span::styled(piece.text, dim)),
            },
            PieceKind::Pr => {
                let w = piece.text.width() as u16;
                if x + w <= width {
                    at = Some((x, w));
                }
                spans.push(Span::styled(piece.text, Style::default().fg(LINK).add_modifier(Modifier::UNDERLINED)));
            }
            PieceKind::Other => spans.push(Span::styled(piece.text, dim)),
        }
    }
    // Still too wide with only what never gives way: cut it, and say so.
    let total: usize = spans.iter().map(|s| s.content.width()).sum();
    if total > width as usize && width > 1 {
        let mut room = width as usize - 1;
        let mut kept = Vec::new();
        for span in spans {
            let w = span.content.width();
            if w <= room {
                room -= w;
                kept.push(span);
            } else {
                let cut: String = span.content.chars().scan(0, |used, c| { *used += c.to_string().width(); (*used <= room).then_some(c) }).collect();
                kept.push(Span::styled(cut, span.style));
                break;
            }
        }
        kept.push(Span::styled("…", dim));
        spans = kept;
    }
    (spans, at)
}

/// A running audit's progress, read at most once a second: the status line is drawn far more often.
fn audit_line() -> Option<String> {
    #[cfg(test)]
    return None;
    #[cfg(not(test))]
    {
        static CACHE: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);
        let mut c = CACHE.lock().ok()?;
        if c.as_ref().map(|(at, _)| at.elapsed() > Duration::from_secs(1)).unwrap_or(true) {
            let line = if crate::audit::FOLLOWING.load(std::sync::atomic::Ordering::Relaxed) { crate::audit::live() } else { None };
            *c = Some((Instant::now(), line));
        }
        c.as_ref().and_then(|(_, line)| line.clone())
    }
}

/// The selected text, row by row.
fn selected_text(s: &State) -> String {
    let Some((a, b)) = s.selection else {
        return String::new();
    };
    let (a, b) = if (a.row, a.col) <= (b.row, b.col) { (a, b) } else { (b, a) };
    let width = s.hits.transcript.width.saturating_sub(2).max(10) as usize;
    let mut rows: Vec<&Row> = Vec::new();
    for item in &s.items {
        if let Some((_, r)) = &item.cache {
            rows.extend(r.iter());
        }
    }
    let mut out = Vec::new();
    for (i, row) in rows.iter().enumerate().take(b.row + 1).skip(a.row) {
        let from = if i == a.row { a.col } else { 0 };
        let to = if i == b.row { b.col } else { width };
        let mut col = 0;
        let mut text = String::new();
        for c in row.plain.chars() {
            let w = c.width().unwrap_or(0);
            if col >= from && col < to {
                text.push(c);
            }
            col += w;
        }
        out.push(text.trim_end().to_string());
    }
    out.join("\n")
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Copies to the clipboard: the system's tool where there is one, and OSC 52 for terminals over SSH.
pub fn copy(text: &str) {
    use std::process::{Command, Stdio};
    let tools: &[&[&str]] = if cfg!(target_os = "macos") {
        &[&["pbcopy"]]
    } else if cfg!(windows) {
        &[&["clip"]]
    } else {
        &[&["wl-copy"], &["xclip", "-selection", "clipboard"], &["xsel", "--clipboard", "--input"]]
    };
    for tool in tools {
        if let Ok(mut child) = Command::new(tool[0]).args(&tool[1..]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if child.wait().is_ok_and(|s| s.success()) {
                return;
            }
        }
    }
    let mut out = std::io::stdout();
    let _ = write!(out, "\u{1b}]52;c;{}\u{7}", base64(text.as_bytes()));
    let _ = out.flush();
}

/// Completes the @path being typed at the cursor with names in the folder.
fn complete_path(s: &mut State) -> bool {
    let before: String = s.input[..s.cursor].iter().collect();
    let Some(at) = before.rfind('@') else {
        return false;
    };
    let word = &before[at + 1..];
    if word.contains(char::is_whitespace) {
        return false;
    }
    let (dir, prefix) = match word.rfind('/') {
        Some(i) => (&word[..=i], &word[i + 1..]),
        None => ("", word),
    };
    let base = if dir.is_empty() { PathBuf::from(".") } else { crate::util::resolve(&std::env::current_dir().unwrap_or_default(), dir) };
    let Ok(entries) = std::fs::read_dir(base) else {
        return false;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            (name.starts_with(prefix) && (!name.starts_with('.') || prefix.starts_with('.'))).then(|| if e.path().is_dir() { format!("{name}/") } else { name })
        })
        .collect();
    names.sort();
    let Some(first) = names.first() else {
        return false;
    };
    // The longest start all names share.
    let mut common = first.clone();
    for n in &names[1..] {
        while !n.starts_with(&common) {
            common.pop();
        }
    }
    if common.len() <= prefix.len() {
        s.toast(names.iter().take(12).cloned().collect::<Vec<_>>().join("  "));
        return true;
    }
    let add: Vec<char> = common[prefix.len()..].chars().collect();
    let n = add.len();
    s.input.splice(s.cursor..s.cursor, add);
    s.cursor += n;
    true
}

/// The selected part of the input box, if any, as a range of its characters.
fn input_selection(s: &State) -> Option<(usize, usize)> {
    let a = s.input_anchor?;
    let (lo, hi) = (a.min(s.cursor), a.max(s.cursor).min(s.input.len()));
    (lo < hi).then_some((lo, hi))
}

/// Deletes the input box's selection, for typing or pasting over it.
fn delete_input_selection(s: &mut State) {
    if let Some((lo, hi)) = input_selection(s) {
        s.input.drain(lo..hi);
        s.cursor = lo;
    }
    s.input_anchor = None;
}

/// Where a mouse position falls in the input box's text.
fn input_index(s: &State, x: u16, y: u16) -> usize {
    let width = s.hits.input.width.max(4) as usize;
    let layout = input_layout(&s.input, width);
    let first_row = layout[s.cursor.min(s.input.len())].0.saturating_sub(s.hits.input.height as usize - 1);
    let row = first_row + y.saturating_sub(s.hits.input.y) as usize;
    nearest(&layout, row, x.saturating_sub(s.hits.input.x) as usize)
}

/// The files under `dir` that `@` can attach, as paths from it: what git would track (ignored files left out), at most
/// 20,000, nearest first.
fn project_files(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in ignore::WalkBuilder::new(dir).hidden(true).build().flatten() {
        if out.len() >= 20_000 {
            break;
        }
        if entry.file_type().is_some_and(|t| t.is_file()) {
            if let Ok(rel) = entry.path().strip_prefix(dir) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    out
}

/// Puts the picked file in place of the `@word` being typed, with a space after it so typing goes on.
fn pick_file(s: &mut State, path: &str) {
    let Some((start, _)) = s.mention() else { return };
    let end = s.cursor.min(s.input.len());
    let text: Vec<char> = format!("@{path} ").chars().collect();
    let n = text.len();
    s.input.splice(start..end, text);
    s.cursor = start + n;
    s.suggestion = 0;
}

fn insert(s: &mut State, text: &str) {
    let chars: Vec<char> = text.replace("\r\n", "\n").replace('\r', "\n").chars().collect();
    let n = chars.len();
    s.input.splice(s.cursor..s.cursor, chars);
    s.cursor += n;
    s.browsing = None;
    s.hide_suggestions = false;
}

fn scroll(s: &mut State, by: isize) {
    let height = s.hits.transcript.height as usize;
    let max_top = s.hits.total.saturating_sub(height);
    let top = s.top.unwrap_or(max_top) as isize + by;
    let top = top.clamp(0, max_top as isize) as usize;
    s.top = if top >= max_top { None } else { Some(top) };
}

/// While an answer is being written, a command that only changes a setting runs at once instead of waiting in the
/// queue behind that answer: `/yolo`, typed because the model keeps asking, takes effect before its next question.
/// (While a question is on the screen the keys answer it, so there is none to answer here.) Whether it ran.
fn run_now(s: &mut State, text: &str) -> bool {
    if !s.busy {
        return false;
    }
    let Some(command) = text.trim().strip_prefix('/') else { return false };
    let (name, args) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
    let Some(now) = s.now.clone() else { return false };
    let Some(result) = now(name, args.trim()) else { return false };
    match result {
        Ok(said) => s.toast(said),
        Err(why) => s.toast(why),
    }
    true
}

/// Whether a command wants something typed after it. The help says so: one that takes an argument shows the
/// placeholder first — `[ID|WORDS]`, `TEXT`, `STATEMENT:` — and one that takes nothing goes straight to prose.
fn takes_an_argument(help: &str) -> bool {
    let first = help.split_whitespace().next().unwrap_or_default();
    first.starts_with('[') || (first.chars().any(|c| c.is_alphabetic()) && first.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_uppercase()))
}

/// What an agent has said, newest last: true for its own words, false for what was put to it. A swarm member
/// writes an event log; anything else has a session of its own. Re-read as it works, so looking at a running
/// agent shows it running rather than a snapshot of when you opened it.
fn agent_lines(id: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    // Whether the last line is a reply still being written. A tool call is also the agent's own line, so
    // without this the next piece of the reply was appended to it and you read "· grep fooHere is what I
    // found" — the tool call and the answer run together into nonsense.
    let mut writing = false;
    if let Ok(text) = std::fs::read_to_string(crate::registry::log_of(id)) {
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            match v["type"].as_str().unwrap_or_default() {
                "wake" => {
                    out.push((false, v["prompt"].as_str().unwrap_or_default().trim().to_string()));
                    writing = false;
                }
                "text" => {
                    let said = v["text"].as_str().unwrap_or_default();
                    // A reply arrives in pieces; join them so it reads as one answer.
                    match out.last_mut() {
                        Some((true, last)) if writing => last.push_str(said),
                        _ => {
                            out.push((true, said.to_string()));
                            writing = true;
                        }
                    }
                }
                "tool_start" => {
                    out.push((
                        true,
                        format!("· {} {}", v["name"].as_str().unwrap_or_default(), v["summary"].as_str().unwrap_or_default()),
                    ));
                    writing = false;
                }
                _ => {}
            }
        }
    }
    if out.is_empty() {
        // Its own session, or — for a conversation that never had a record, opened from /jobs — the id is the session.
        let session = crate::registry::all().into_iter().find(|a| a.id == id).and_then(|a| a.session).unwrap_or_else(|| id.to_string());
        {
            let path = crate::util::bla_home().join("sessions").join(format!("{session}.jsonl"));
            if let Ok(text) = std::fs::read_to_string(path) {
                for line in text.lines() {
                    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
                    let message = &v["message"];
                    let parts = message["content"].as_array().map(|p| p.iter().filter_map(|x| x["text"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
                    let said = message["content"].as_str().unwrap_or(&parts).trim();
                    match message["role"].as_str().unwrap_or_default() {
                        "user" if !said.is_empty() => out.push((false, said.to_string())),
                        "assistant" if !said.is_empty() => out.push((true, said.to_string())),
                        _ => {}
                    }
                }
            }
        }
    }
    out.retain(|(_, text)| !text.trim().is_empty());
    out
}

fn answer(s: &mut State, a: Approval) {
    if let Some(q) = s.question.take() {
        let _ = q.answer.send(a);
    }
}

/// Answers an open question, by the index of an option or not at all.
fn chose(s: &mut State, which: Option<usize>) {
    if let Some(c) = s.choice.take() {
        let picked = which.and_then(|i| c.options.get(i).cloned());
        let said = picked.clone().unwrap_or_else(|| "left to the model".to_string());
        let _ = c.answer.send(picked);
        s.push(Item::new(Kind::Notice, format!("{} — {said}", clean(&c.text))));
    }
}

fn key(s: &mut State, k: KeyEvent, lines: &Sender<Option<String>>, cancel: &AtomicBool) {
    if let Some((picker, send)) = &mut s.sessions {
        match picker.key(k) {
            crate::picker::Action::Stay => {}
            crate::picker::Action::Close => s.sessions = None,
            crate::picker::Action::Open(id) => {
                let _ = send.send(id);
                s.sessions = None;
            }
            // Stopping something needs no model and no turn, so it happens here and the page stays open.
            crate::picker::Action::Kill(what) => {
                let said = crate::jobs::stop(&what);
                if let Some((picker, _)) = &mut s.sessions {
                    picker.notice(&said);
                }
            }
        }
        return;
    }
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    let shift = k.modifiers.contains(KeyModifiers::SHIFT);
    if !(ctrl && k.code == KeyCode::Char('c')) {
        s.quit_armed = None;
    }
    if let Some(c) = &s.choice {
        let most = c.options.len().saturating_sub(1);
        match k.code {
            KeyCode::Up | KeyCode::Left | KeyCode::BackTab => s.selected_button = s.selected_button.saturating_sub(1),
            KeyCode::Down | KeyCode::Right | KeyCode::Tab => s.selected_button = (s.selected_button + 1).min(most),
            // The number of an option, so a question with three answers takes 1, 2 or 3.
            KeyCode::Char(d) if d.is_ascii_digit() && d != '0' => {
                let i = d as usize - '1' as usize;
                if i <= most {
                    s.selected_button = i;
                    chose(s, Some(i));
                }
            }
            KeyCode::Enter => {
                let i = s.selected_button.min(most);
                chose(s, Some(i))
            }
            // Declining is an answer too: the model is told to decide for itself rather than left waiting.
            KeyCode::Esc => chose(s, None),
            KeyCode::Char('c') if ctrl => chose(s, None),
            KeyCode::PageUp => scroll(s, -(s.hits.transcript.height as isize - 2)),
            KeyCode::PageDown => scroll(s, s.hits.transcript.height as isize - 2),
            _ => {}
        }
        return;
    }
    if s.question.is_some() {
        match k.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => answer(s, Approval::Once),
            KeyCode::Char('a') | KeyCode::Char('A') if s.question.as_ref().is_some_and(|q| !q.once) => answer(s, Approval::Always),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => answer(s, Approval::No),
            KeyCode::Char('c') if ctrl => answer(s, Approval::No),
            KeyCode::Left | KeyCode::BackTab => s.selected_button = s.selected_button.saturating_sub(1),
            KeyCode::Right | KeyCode::Tab => {
                let last = s.question.as_ref().map(|q| q.buttons().len()).unwrap_or(1).saturating_sub(1);
                s.selected_button = (s.selected_button + 1).min(last)
            }
            KeyCode::Enter => {
                let buttons = s.question.as_ref().map(|q| q.buttons()).unwrap_or_default();
                let a = buttons.get(s.selected_button).map(|(_, a)| *a).unwrap_or(Approval::No);
                answer(s, a)
            }
            KeyCode::PageUp => scroll(s, -(s.hits.transcript.height as isize - 2)),
            KeyCode::PageDown => scroll(s, s.hits.transcript.height as isize - 2),
            _ => {}
        }
        return;
    }
    if let Some(p) = s.picker.as_mut() {
        let page = s.hits.picker.map(|r| r.height.saturating_sub(2) as isize).unwrap_or(10).max(1);
        match k.code {
            KeyCode::Esc => s.picker = None,
            KeyCode::Char('c') if ctrl => s.picker = None,
            KeyCode::Up => p.step(-1),
            KeyCode::Down | KeyCode::Tab => p.step(1),
            KeyCode::BackTab => p.step(-1),
            KeyCode::PageUp => p.step(-page),
            KeyCode::PageDown => p.step(page),
            KeyCode::Home => p.selected = 0,
            KeyCode::End => p.step(isize::MAX / 2),
            KeyCode::Backspace => {
                p.filter.pop();
                p.selected = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                p.filter.push(c);
                p.selected = 0;
            }
            KeyCode::Enter => {
                if let Some(line) = p.choose(p.selected) {
                    s.picker = None;
                    s.top = None;
                    let _ = lines.send(Some(line));
                }
            }
            _ => {}
        }
        return;
    }
    // A selection in the input box: Ctrl-C copies it, Ctrl-X cuts it, Backspace and Delete remove it, typing
    // replaces it; any other key lets it go.
    if let Some((lo, hi)) = input_selection(s) {
        let text: String = s.input[lo..hi].iter().collect();
        match k.code {
            KeyCode::Char('c') if ctrl => {
                copy(&text);
                s.toast("Copied.");
                s.input_anchor = None;
                return;
            }
            KeyCode::Char('x') if ctrl => {
                copy(&text);
                delete_input_selection(s);
                s.toast("Cut.");
                return;
            }
            KeyCode::Backspace | KeyCode::Delete => {
                delete_input_selection(s);
                return;
            }
            KeyCode::Char(_) if !ctrl && !alt => delete_input_selection(s),
            _ => {}
        }
    }
    s.input_anchor = None;
    // Ctrl-X Ctrl-B is the other way to put the running command in the background. Ctrl-B alone is the one
    // people know, but it is also tmux's prefix key, so inside tmux it never arrives — and a key that silently
    // does nothing on a perfectly ordinary setup is not a feature. The chord goes through anything.
    if s.chord_x && ctrl && k.code == KeyCode::Char('b') {
        s.chord_x = false;
        if crate::jobs::ask_to_detach() {
            s.toast("Moving it to the background; it keeps running.");
        } else {
            s.toast("Nothing is running to move to the background.");
        }
        return;
    }
    // Ctrl-X Ctrl-S sends now: what is in the box, else the oldest queued message. While an answer is being written
    // it goes in as a steer, which the model reads before its next step.
    if std::mem::take(&mut s.chord_x) && ctrl && k.code == KeyCode::Char('s') {
        let typed = s.input_text();
        let text = if !typed.trim().is_empty() {
            s.set_input("");
            Some(typed)
        } else if !s.queued.is_empty() {
            let q = s.queued.remove(0);
            s.withdrawn.push(q.clone());
            Some(q)
        } else {
            None
        };
        match text {
            Some(text) if s.busy => {
                s.steering.push(text);
                s.toast("Sent now: the model reads it before its next step.");
            }
            Some(text) => {
                let _ = lines.send(Some(text));
            }
            None => s.toast("Nothing to send."),
        }
        s.top = None;
        return;
    }
    if ctrl && k.code == KeyCode::Char('x') {
        s.chord_x = true;
        s.toast("Ctrl-X: Ctrl-S sends now · Ctrl-B backgrounds what is running");
        return;
    }
    let suggestions = s.suggestions();
    let files = s.file_matches();
    match k.code {
        // A file for the `@word` being typed: Enter or Tab puts it in, the arrows move through them, Esc closes them.
        KeyCode::Enter | KeyCode::Tab if !files.is_empty() => {
            let path = files[s.suggestion.min(files.len() - 1)].clone();
            pick_file(s, &path);
        }
        KeyCode::Up if !files.is_empty() => s.suggestion = s.suggestion.checked_sub(1).unwrap_or(files.len() - 1),
        KeyCode::Down if !files.is_empty() => s.suggestion = (s.suggestion + 1) % files.len(),
        KeyCode::Char('c') if ctrl => {
            if s.selection.is_some() {
                let text = selected_text(s);
                copy(&text);
                s.selection = None;
                s.toast("Copied.");
            } else if s.busy {
                if s.quit_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                    request_quit(s, cancel, lines);
                    return;
                }
                cancel.store(true, Ordering::Relaxed);
                s.quit_armed = Some(Instant::now());
                s.toast("Stopping… (Ctrl-C again to quit)");
            } else if !s.input.is_empty() {
                s.set_input("");
            } else if s.quit_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                let _ = lines.send(None);
            } else {
                s.quit_armed = Some(Instant::now());
                s.toast("Press Ctrl-C again to quit");
            }
        }
        KeyCode::Char('d') if ctrl && s.input.is_empty() => {
            if s.busy {
                request_quit(s, cancel, lines);
                return;
            }
            let _ = lines.send(None);
        }
        KeyCode::Esc => {
            if !suggestions.is_empty() || !files.is_empty() {
                s.hide_suggestions = true;
            } else if s.selection.is_some() {
                s.selection = None;
            } else if s.busy {
                cancel.store(true, Ordering::Relaxed);
                if let Some(v) = &s.voice {
                    v.hush();
                }
                s.toast("Stopping…");
            } else if s.viewing.is_some() && s.input.is_empty() {
                // The other way out of an agent or a conversation you went into: straight back to this one.
                s.viewing = None;
                s.agent_row = 0;
                s.top = None;
            } else if let Some(v) = &s.voice {
                // Not thinking, so the only thing left to stop is the voice reading the last answer.
                v.hush();
                s.top = None;
            } else {
                s.top = None;
            }
        }
        KeyCode::Enter if shift || alt => insert(s, "\n"),
        KeyCode::Char('j') if ctrl => insert(s, "\n"),
        // Enter on a picked agent opens it: the strip says what is running, and this is how you go and look.
        // Enter on a picked agent talks to it, rather than opening a page about it. A named member is on the
        // board, so the message box is filled with the line that posts to it and the cursor left at the end:
        // say what you want and press Enter. An unnamed agent has no channel — it is doing one job and will
        // report when it is done — so say so instead of pretending.
        // Enter on a picked agent goes and looks at it: the transcript becomes its conversation and the box
        // addresses it. Enter on main comes back. This is a place you are in, not a page you opened.
        KeyCode::Enter if s.input.is_empty() && s.agent_row > 0 && s.agent_row <= strip(s).len() => {
            let agent = strip(s)[s.agent_row - 1].clone();
            // A job is not a conversation to go into; /jobs is where it is read and stopped — and it opens
            // on that job's own page, not on the list, because you already said which one you meant.
            if agent.job.is_some() {
                // By its id, so the page lands on exactly that job with the cursor on it.
                let _ = lines.send(Some(format!("/jobs {}", agent.id)));
                return;
            }
            s.viewing = Some(Viewed {
                lines: agent_lines(&agent.id), size: 0,
                retired: is_retired(&agent.id),
                id: agent.id,
                name: agent.name,
                member: agent.member,
                looked: Some(Instant::now()),
                past: None,
            });
            s.agent_row = 0;
            s.top = None;
        }
        // Enter on the first row goes up one level: to the agent that started the one you are in, or out to
        // this conversation when that is the top. Walking down a tree and being thrown to the root on the way
        // back is not how anyone expects to move around one.
        KeyCode::Enter if s.input.is_empty() && s.agent_row == 0 && s.viewing.is_some() => {
            match above(s).filter(|(id, _)| !id.is_empty()) {
                Some((parent, name)) => {
                    let member = s.tree.iter().find(|(_, _, row)| row.id == parent).is_some_and(|(_, _, row)| row.member);
                    s.viewing = Some(Viewed { lines: agent_lines(&parent), size: 0, retired: is_retired(&parent), id: parent, name, member, looked: Some(Instant::now()), past: None });
                }
                None => s.viewing = None,
            }
            s.agent_row = 0;
            s.top = None;
        }
        KeyCode::Enter if s.cursor > 0 && s.input.get(s.cursor - 1) == Some(&'\\') => {
            s.input.remove(s.cursor - 1);
            s.cursor -= 1;
            insert(s, "\n");
        }
        KeyCode::Enter | KeyCode::Tab if !suggestions.is_empty() => {
            let picked = &s.commands[suggestions[s.suggestion.min(suggestions.len() - 1)]];
            let (name, help) = (picked.0.clone(), picked.1.clone());
            // Picking a command that takes nothing runs it. Filling the box and waiting for a second Enter is
            // a step that asks nothing: there is no argument left to type.
            let complete = s.input_text() == format!("/{name}") || (k.code == KeyCode::Enter && !takes_an_argument(&help));
            if complete && k.code == KeyCode::Enter {
                s.set_input("");
                if run_now(s, &format!("/{name}")) {
                    return;
                }
                let _ = lines.send(Some(format!("/{name}")));
                if s.busy {
                    s.queued.push(format!("/{name}"));
                }
            } else {
                s.set_input(&format!("/{name} "));
            }
        }
        KeyCode::Tab => {
            complete_path(s);
        }
        KeyCode::Enter => {
            let text = s.input_text();
            if text.trim().is_empty() && (s.busy || !s.accept_empty) {
                return;
            }
            // Quitting is not a message to queue behind the turn: it stops the turn.
            if s.busy && is_quit(&text) {
                s.set_input("");
                request_quit(s, cancel, lines);
                return;
            }
            // Refused here, before the box is cleared, so what you wrote is still there to copy somewhere it can
            // go. Asked of the record, not only the flag, because it may have retired since the screen last looked.
            if let Some(seen) = &s.viewing {
                if let Some(session) = seen.past.clone().filter(|_| !text.trim_start().starts_with('/')) {
                    s.toast(format!("This conversation is only shown here: /resume {session} takes it up. Esc goes back."));
                    return;
                }
                if !text.trim_start().starts_with('/') && (seen.retired || is_retired(&seen.id)) {
                    let name = seen.name.clone();
                    s.toast(format!("@{name} is retired: nothing can be sent to it. Esc goes back."));
                    return;
                }
            }
            s.set_input("");
            s.browsing = None;
            s.selection = None;
            // Looking at an agent, what you type goes to that agent rather than to this conversation. A slash
            // command is still a command: /jobs and the rest have to work from wherever you are standing.
            if let Some(seen) = s.viewing.clone() {
                if !text.trim_start().starts_with('/') {
                    // Every agent has a mailbox, a team's included: what you type goes there, and for a team's agent
                    // a private copy goes on the team's board, so its record shows what it was told.
                    let _ = lines.send(Some(format!("/send {} {}", seen.id, text.trim())));
                    s.top = None;
                    return;
                }
            }
            // /steer is read here, not by the chat loop, which is busy with the answer it steers.
            if let Some(steer) = text.strip_prefix("/steer").filter(|t| t.is_empty() || t.starts_with(char::is_whitespace)) {
                let steer = steer.trim().to_string();
                if steer.is_empty() {
                    s.toast("/steer MESSAGE tells the model something while it answers");
                } else if s.busy {
                    s.steering.push(steer);
                    s.top = None;
                } else {
                    s.top = None;
                    let _ = lines.send(Some(steer));
                }
                return;
            }
            if run_now(s, &text) {
                s.top = None;
                return;
            }
            if s.busy {
                s.queued.push(text.clone());
            }
            s.top = None;
            let _ = lines.send(Some(text));
        }
        // Ctrl-B: let the command in hand carry on without waiting for it. The turn goes on, the job keeps its
        // id, and /jobs has it. Esc still stops it outright — stopping and letting go are different wishes and
        // should not share a key.
        KeyCode::Char('b') if ctrl => {
            if crate::jobs::ask_to_detach() {
                s.toast("Moving it to the background; it keeps running.");
            } else {
                s.toast("Nothing is running to move to the background.");
            }
        }
        KeyCode::Char('o') if ctrl => {
            // Opens or closes every tool output and thought.
            let open = !s.items.iter().any(|i| i.open);
            for item in s.items.iter_mut().filter(|i| i.foldable()) {
                item.open = open;
                item.cache = None;
            }
        }
        KeyCode::Char('l') if ctrl => {
            s.top = None;
            s.repaint = true;
        }
        KeyCode::Char('a') if ctrl => s.cursor = line_start(s),
        KeyCode::Char('e') if ctrl => s.cursor = line_end(s),
        KeyCode::Char('u') if ctrl => {
            let start = line_start(s);
            s.input.drain(start..s.cursor);
            s.cursor = start;
        }
        KeyCode::Char('k') if ctrl => {
            let end = line_end(s);
            s.input.drain(s.cursor..end);
        }
        KeyCode::Char('w') if ctrl => {
            let mut start = s.cursor;
            while start > 0 && s.input[start - 1].is_whitespace() {
                start -= 1;
            }
            while start > 0 && !s.input[start - 1].is_whitespace() {
                start -= 1;
            }
            s.input.drain(start..s.cursor);
            s.cursor = start;
        }
        // Option+Delete deletes the word before the cursor, counted the way Alt+Left moves.
        KeyCode::Backspace if alt => {
            let start = word_start(&s.input, s.cursor);
            s.input.drain(start..s.cursor);
            s.cursor = start;
        }
        // Option+Left and Option+Right, the word keys of a Mac terminal: iTerm2, Terminal.app and the rest send
        // them as Alt+b and Alt+f (the readline keys), not as a cursor key, so the letter was typed instead.
        KeyCode::Char('b') if alt => s.cursor = word_start(&s.input, s.cursor),
        KeyCode::Char('f') if alt => s.cursor = word_end(&s.input, s.cursor),
        KeyCode::Char(c) if !ctrl => {
            let mut b = [0; 4];
            insert(s, c.encode_utf8(&mut b));
            s.suggestion = 0;
        }
        KeyCode::Backspace if s.cursor > 0 => {
            s.cursor -= 1;
            s.input.remove(s.cursor);
            s.hide_suggestions = false;
        }
        KeyCode::Delete if s.cursor < s.input.len() => {
            s.input.remove(s.cursor);
        }
        KeyCode::Left if alt || ctrl => s.cursor = word_start(&s.input, s.cursor),
        KeyCode::Right if alt || ctrl => s.cursor = word_end(&s.input, s.cursor),
        KeyCode::Left => s.cursor = s.cursor.saturating_sub(1),
        KeyCode::Right => s.cursor = (s.cursor + 1).min(s.input.len()),
        KeyCode::Home if ctrl => s.top = Some(0),
        KeyCode::End if ctrl => s.top = None,
        KeyCode::Home => s.cursor = line_start(s),
        KeyCode::End if s.input.is_empty() => s.top = None,
        KeyCode::End => s.cursor = line_end(s),
        // The permission mode, at once, whatever is typed or running.
        KeyCode::BackTab => cycle_mode(s),
        KeyCode::Up if !suggestions.is_empty() => s.suggestion = s.suggestion.checked_sub(1).unwrap_or(suggestions.len() - 1),
        KeyCode::Down if !suggestions.is_empty() => s.suggestion = (s.suggestion + 1) % suggestions.len(),
        KeyCode::Up if shift => scroll(s, -1),
        // Up in an empty box takes the last queued message back to edit; Enter queues it again.
        KeyCode::Up if s.input.is_empty() && !s.queued.is_empty() => {
            let q = s.queued.pop().unwrap_or_default();
            s.withdrawn.push(q.clone());
            s.set_input(&q);
            s.toast("Back in the box: Enter queues it again, Ctrl-X Ctrl-S sends it now.");
        }
        KeyCode::Down if shift => scroll(s, 1),
        // With agents working and nothing typed, the arrows move through the strip under the box: main, then
        // each of them. With anything typed they stay what they were — moving the cursor and browsing history —
        // because taking those away to switch agents would be a bad trade.
        KeyCode::Down if s.input.is_empty() && s.agent_row < strip(s).len() => {
            s.agent_row += 1;
        }
        KeyCode::Up if s.input.is_empty() && !strip(s).is_empty() && s.agent_row > 0 => {
            s.agent_row -= 1;
        }
        KeyCode::Up => {
            let width = s.hits.input.width.max(4) as usize;
            let layout = input_layout(&s.input, width);
            let (row, col) = layout[s.cursor];
            if row > 0 {
                s.cursor = nearest(&layout, row - 1, col);
            } else {
                history(s, -1);
            }
        }
        KeyCode::Down => {
            let width = s.hits.input.width.max(4) as usize;
            let layout = input_layout(&s.input, width);
            let (row, col) = layout[s.cursor];
            if row < layout.last().map(|p| p.0).unwrap_or(0) {
                s.cursor = nearest(&layout, row + 1, col);
            } else {
                history(s, 1);
            }
        }
        KeyCode::PageUp => scroll(s, -(s.hits.transcript.height as isize - 2)),
        KeyCode::PageDown => scroll(s, s.hits.transcript.height as isize - 2),
        _ => {}
    }
}

fn line_start(s: &State) -> usize {
    let mut i = s.cursor;
    while i > 0 && s.input[i - 1] != '\n' {
        i -= 1;
    }
    i
}

fn line_end(s: &State) -> usize {
    let mut i = s.cursor;
    while i < s.input.len() && s.input[i] != '\n' {
        i += 1;
    }
    i
}

/// A word is a run of letters, digits and underscores, like in a shell: `read the file_name` is three stops.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The start of the word before `cursor`, skipping the spaces and punctuation in between.
fn word_start(input: &[char], cursor: usize) -> usize {
    let mut i = cursor;
    while i > 0 && !is_word(input[i - 1]) {
        i -= 1;
    }
    while i > 0 && is_word(input[i - 1]) {
        i -= 1;
    }
    i
}

/// The end of the word at `cursor`, skipping what separates it from the next.
fn word_end(input: &[char], cursor: usize) -> usize {
    let mut i = cursor;
    while i < input.len() && !is_word(input[i]) {
        i += 1;
    }
    while i < input.len() && is_word(input[i]) {
        i += 1;
    }
    i
}

/// The character position closest to a row and column of the input box.
fn nearest(layout: &[(usize, usize)], row: usize, col: usize) -> usize {
    let mut best = None;
    for (i, &(r, c)) in layout.iter().enumerate() {
        if r == row && c <= col {
            best = Some(i);
        }
        if r > row {
            break;
        }
    }
    best.or_else(|| layout.iter().position(|&(r, _)| r == row)).unwrap_or(layout.len() - 1)
}

fn history(s: &mut State, step: isize) {
    if s.history.is_empty() {
        return;
    }
    let (index, typed) = match s.browsing.take() {
        Some(b) => b,
        None if step > 0 => return,
        None => (s.history.len(), s.input.clone()),
    };
    let next = index as isize + step;
    if next < 0 {
        s.browsing = Some((index, typed));
        return;
    }
    let next = next as usize;
    if next >= s.history.len() {
        s.input = typed;
        s.cursor = s.input.len();
        return;
    }
    s.input = s.history[next].chars().collect();
    s.cursor = s.input.len();
    s.browsing = Some((next, typed));
}

fn inside(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

fn point(s: &State, x: u16, y: u16) -> Point {
    let t = s.hits.transcript;
    let y = y.clamp(t.y, (t.y + t.height).saturating_sub(1));
    let row = s.hits.top + (y - t.y) as usize;
    Point { row: row.min(s.hits.total.saturating_sub(1)), col: x.saturating_sub(t.x + 1) as usize }
}

fn bar_to(s: &mut State, y: u16) {
    if let Some(bar) = s.hits.bar {
        let height = s.hits.transcript.height as usize;
        let max_top = s.hits.total.saturating_sub(height);
        let frac = (y.saturating_sub(bar.y) as f64 / bar.height.saturating_sub(1).max(1) as f64).clamp(0.0, 1.0);
        let top = (frac * max_top as f64).round() as usize;
        s.top = if top >= max_top { None } else { Some(top) };
    }
}

/// A click on the PR# link: the page to open and the number it shows, if that is what was clicked.
fn pr_click(s: &State, x: u16, y: u16) -> Option<(String, u64)> {
    let rect = s.hits.pr?;
    if !inside(rect, x, y) {
        return None;
    }
    let pr = s.info.pr.as_ref()?;
    Some((pr.url.clone(), pr.number))
}

fn mouse(s: &mut State, m: MouseEvent, lines: &Sender<Option<String>>) {
    let (x, y) = (m.column, m.row);
    // An open page covers the whole screen: the mouse is its own, for scrolling and for selecting.
    if let Some((picker, send)) = &mut s.sessions {
        match picker.mouse(m) {
            crate::picker::Action::Stay => {}
            crate::picker::Action::Close => s.sessions = None,
            crate::picker::Action::Open(id) => {
                let _ = send.send(id);
                s.sessions = None;
            }
            // Stopping something needs no model and no turn, so it happens here and the page stays open.
            crate::picker::Action::Kill(what) => {
                let said = crate::jobs::stop(&what);
                if let Some((picker, _)) = &mut s.sessions {
                    picker.notice(&said);
                }
            }
        }
        return;
    }
    if let (Some(p), Some(rect)) = (s.picker.as_mut(), s.hits.picker) {
        match m.kind {
            MouseEventKind::ScrollUp => p.step(-1),
            MouseEventKind::ScrollDown => p.step(1),
            MouseEventKind::Down(MouseButton::Left) if !inside(rect, x, y) => s.picker = None,
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(&(_, n)) = s.hits.picks.iter().find(|(r, _)| inside(*r, x, y)) {
                    if let Some(line) = p.choose(n) {
                        s.picker = None;
                        s.top = None;
                        let _ = lines.send(Some(line));
                    }
                }
            }
            _ => {}
        }
        return;
    }
    // The wheel over the / suggestions moves through them.
    let over_suggestions = s.hits.suggestions.iter().any(|(r, _)| inside(*r, x, y));
    match m.kind {
        MouseEventKind::ScrollUp if over_suggestions => s.suggestion = s.suggestion.saturating_sub(1),
        MouseEventKind::ScrollDown if over_suggestions => s.suggestion = (s.suggestion + 1).min(s.suggestions().len().saturating_sub(1)),
        MouseEventKind::ScrollUp => scroll(s, -3),
        MouseEventKind::ScrollDown => scroll(s, 3),
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(&(_, a)) = s.hits.buttons.iter().find(|(r, _)| inside(*r, x, y)) {
                answer(s, a);
                return;
            }
            if let Some((url, number)) = pr_click(s, x, y) {
                s.toast(format!("Opening PR#{number} in your browser."));
                // In the background: launching the browser must not hold up drawing.
                std::thread::spawn(move || {
                    crate::util::open_url(&url);
                });
                return;
            }
            if let Some(&(_, n)) = s.hits.suggestions.iter().find(|(r, _)| inside(*r, x, y)) {
                let list = s.suggestions();
                if let Some(&i) = list.get(n) {
                    let name = s.commands[i].0.clone();
                    s.set_input(&format!("/{name} "));
                }
                return;
            }
            if s.hits.background.is_some_and(|r| inside(r, x, y)) {
                if crate::jobs::ask_to_detach() {
                    s.toast("Moving it to the background; it keeps running.");
                }
                return;
            }
            if s.hits.jump.is_some_and(|r| inside(r, x, y)) {
                s.top = None;
                return;
            }
            if s.hits.bar.is_some_and(|r| inside(r, x, y)) {
                s.dragging = Some(Drag::Bar);
                bar_to(s, y);
                return;
            }
            if inside(s.hits.input, x, y) || inside(Rect { x: 0, y: s.hits.input.y, width: s.hits.transcript.width, height: s.hits.input.height }, x, y) {
                // A click puts the cursor there; dragging from it selects.
                s.cursor = input_index(s, x, y);
                s.input_anchor = Some(s.cursor);
                s.dragging = Some(Drag::Input);
                return;
            }
            if inside(s.hits.transcript, x, y) {
                let p = point(s, x, y);
                s.selection = Some((p, p));
                s.dragging = Some(Drag::Select);
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => match s.dragging {
            Some(Drag::Bar) => bar_to(s, y),
            Some(Drag::Input) => s.cursor = input_index(s, x, y),
            Some(Drag::Select) => {
                // Past the top or bottom edge, the view follows.
                let t = s.hits.transcript;
                if y < t.y + 1 {
                    scroll(s, -1);
                } else if y + 1 >= t.y + t.height {
                    scroll(s, 1);
                }
                let p = point(s, x, y);
                if let Some(sel) = s.selection.as_mut() {
                    sel.1 = p;
                }
            }
            None => {}
        },
        MouseEventKind::Up(MouseButton::Left) => {
            let drag = s.dragging.take();
            if drag == Some(Drag::Input) {
                // Selected text is copied when the button comes up, as in the conversation; it stays selected.
                match input_selection(s) {
                    Some((lo, hi)) => {
                        copy(&s.input[lo..hi].iter().collect::<String>());
                        s.toast("Copied.");
                    }
                    None => s.input_anchor = None,
                }
                return;
            }
            if drag != Some(Drag::Select) {
                return;
            }
            match s.selection {
                Some((a, b)) if a == b => {
                    // A click: open or close what is under it.
                    s.selection = None;
                    let row = (y.saturating_sub(s.hits.transcript.y)) as usize;
                    if let Some(&(item, _)) = s.hits.rows.get(row) {
                        if s.items[item].foldable() {
                            s.items[item].open = !s.items[item].open;
                            s.items[item].cache = None;
                        }
                    }
                }
                Some(_) => {
                    let text = selected_text(s);
                    if !text.trim().is_empty() {
                        copy(&text);
                        let n = text.lines().count();
                        s.toast(if n == 1 { "Copied.".to_string() } else { format!("Copied {n} lines.") });
                    }
                }
                None => {}
            }
        }
        _ => {}
    }
}

/// How often the whole screen is drawn afresh, whatever happened (see `repaint`).
const REPAINT_EVERY: Duration = Duration::from_secs(20);
/// How often the open pull request of the folder is looked up again.
const PR_REFRESH: Duration = Duration::from_secs(15);

/// The screen's thread: draws and handles keys and the mouse until the main thread closes it.
fn run(state: Arc<Mutex<State>>, lines: Sender<Option<String>>, cancel: Arc<AtomicBool>) {
    let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
    let Ok(mut terminal) = ratatui::Terminal::new(backend) else {
        restore();
        let _ = lines.send(None);
        return;
    };
    let _ = terminal.clear();
    let started = Instant::now();
    let mut repainted = Instant::now();
    let mut last_tick = usize::MAX;
    let mut was_blinking = false;
    // What audits are doing goes into the transcript as it happens, once this chat asked with /audit: read once a second.
    let opened = std::time::SystemTime::now();
    let mut audit_seen = std::collections::BTreeMap::new();
    let mut audit_checked = Instant::now();
    loop {
        let tick = (started.elapsed().as_millis() / 90) as usize;
        {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            if s.stop {
                break;
            }
            if audit_checked.elapsed() > Duration::from_secs(1) && crate::audit::FOLLOWING.load(std::sync::atomic::Ordering::Relaxed) {
                audit_checked = Instant::now();
                for feed in crate::audit::new_events(&mut audit_seen, opened) {
                    // Steps as notices; a model's answer folded like thinking, titled with the model and the job.
                    let item = match feed {
                        crate::audit::Feed::Line(line) => Item::new(Kind::Notice, clean(&line)),
                        crate::audit::Feed::Output { title, text } => {
                            let mut item = Item::new(Kind::Thinking, clean(&text));
                            item.title = title;
                            item
                        }
                    };
                    // Before a reply still being written, so the reply isn't cut in two.
                    match s.items.iter().rposition(|i| !i.done) {
                        Some(at) => s.items.insert(at, item),
                        None => s.items.push(item),
                    }
                    s.changed();
                }
            }
            if s.toast.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(3)) {
                s.toast = None;
                s.dirty = true;
            }
            // Mail that arrived goes to the model, but only while this conversation is free: never into the
            // middle of an answer, a question waiting to be answered, or anything else holding the loop. It
            // waits here until then rather than being dropped.
            if !s.delivering.is_empty() && !s.busy && s.question.is_none() && s.choice.is_none() && s.sessions.is_none() {
                for message in std::mem::take(&mut s.delivering) {
                    let _ = lines.send(Some(message));
                }
                // Written down only now: it has been handed over, so it will not be handed over again.
                if let Some(me) = crate::registry::self_id() {
                    crate::registry::mark(&me, s.read_to);
                }
                s.changed();
            }
            // The screen is drawn as changes against what was drawn before. Anything that writes on the terminal behind
            // bla's back (a program run by a command that opens /dev/tty, a terminal that drops the alternate screen)
            // makes those changes land on a screen that is not there: a blank screen with the status line adrift.
            // So now and then, and on Ctrl-L or when the window gets the focus back, everything is drawn afresh.
            // Cleared and drawn again in one synchronized update, so terminals that support it (Ghostty, kitty, WezTerm,
            // recent VTE) never show the empty screen in between.
            let full = s.repaint || repainted.elapsed() > REPAINT_EVERY;
            let animating = s.busy || s.items.iter().any(|i| !i.done);
            // The logo blinks even while nothing else on the screen changes.
            let blink = blinking(tick);
            let drawing = full || s.dirty || blink != was_blinking || (animating && tick != last_tick);
            // Every frame, not only the full repaints, goes out as one synchronized update: a terminal that shows the
            // screen while a frame is half written (Ghostty did, every few seconds, at the logo's blink) can't flicker.
            if drawing {
                let _ = execute!(std::io::stdout(), ratatui::crossterm::terminal::BeginSynchronizedUpdate);
            }
            if full {
                s.repaint = false;
                repainted = Instant::now();
                // Not EnableFocusChange: Linux terminals (VTE, xterm) answer it with a FocusIn at once when the window has
                // the focus, which asked for another repaint, and so on: a screen cleared over and over, only the cursor left.
                let _ = execute!(std::io::stdout(), EnterAlternateScreen, EnableMouseCapture, EnableBracketedPaste);
                let _ = terminal.clear();
                s.dirty = true;
            }
            if drawing {
                s.dirty = false;
                last_tick = tick;
                was_blinking = blink;
                let _ = terminal.draw(|f| {
                    draw(f, &mut s, tick);
                    crate::colours::fit(f.buffer_mut());
                });
            }
            if drawing {
                let _ = execute!(std::io::stdout(), ratatui::crossterm::terminal::EndSynchronizedUpdate);
            }
        }
        match event::poll(Duration::from_millis(30)) {
            Ok(true) => {}
            Ok(false) => continue,
            // The terminal is gone (its window was closed): nobody can type, read or stop bla any more,
            // and voice mode would go on listening and talking to an empty room. Quit, as a hang-up does.
            Err(_) => terminal_gone(),
        }
        // Handle everything that is waiting before drawing again.
        let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match event::read() {
                Err(_) => terminal_gone(),
                Ok(Event::Key(k)) if k.kind != KeyEventKind::Release => key(&mut s, k, &lines, &cancel),
                Ok(Event::Mouse(m)) => mouse(&mut s, m, &lines),
                Ok(Event::Paste(text)) => {
                    if let Some((picker, _)) = &mut s.sessions {
                        picker.paste(&text);
                    } else if s.question.is_none() {
                        delete_input_selection(&mut s);
                        insert(&mut s, &text);
                    }
                }
                Ok(Event::Resize(..)) => {
                    let _ = terminal.autoresize();
                    s.repaint = true;
                }
                // At most once a second, so a terminal that reports the focus whenever it likes can't keep the screen blank.
                Ok(Event::FocusGained) if repainted.elapsed() > Duration::from_secs(1) => s.repaint = true,
                _ => {}
            }
            if !event::poll(Duration::ZERO).unwrap_or(false) {
                break;
            }
        }
        s.dirty = true;
    }
    restore();
}

/// The terminal went away under us: end bla (and voice mode with it) the way a hang-up would. There is nobody left
/// to ask whether background jobs should keep running, so they stop — the answer bla gives when nobody answers.
fn terminal_gone() -> ! {
    restore();
    end_everything();
    std::process::exit(129);
}

/// Set once the user has asked to quit while a turn was running. Seen by `read_line`, which then ends the chat loop
/// instead of handing over the next queued message, so the usual way out — the question about background jobs, then
/// the cleanup — is the way out every time.
static QUIT: AtomicBool = AtomicBool::new(false);
/// Set when the chat loop has seen `QUIT`, so the watchdog knows the turn did stop.
static QUIT_SEEN: AtomicBool = AtomicBool::new(false);

/// How long a stopped turn may take to wind down before bla gives up waiting for it.
const QUIT_GRACE: Duration = Duration::from_secs(10);

/// Quitting while a turn runs. It used to exit on the spot — Ctrl-D, a second Ctrl-C — which skipped the question
/// about background jobs and every cleanup, so shell jobs kept running with nothing to say so; and `/exit` typed during
/// a turn was queued like a message, so bla waited for the whole turn first. Now the turn is stopped (its foreground
/// command with it: tools stop on the same flag Esc sets), and once it has returned the chat loop ends the ordinary way.
/// A tool that ignores the stop does not get to hold bla open: after `QUIT_GRACE` everything is stopped and bla exits.
fn request_quit(s: &mut State, cancel: &AtomicBool, lines: &Sender<Option<String>>) {
    if QUIT.swap(true, Ordering::Relaxed) {
        return;
    }
    cancel.store(true, Ordering::Relaxed);
    if let Some(v) = &s.voice {
        v.hush();
    }
    s.toast("Stopping the turn, then quitting…");
    // Wakes `read_line` if the turn has already ended and it is waiting for a line.
    let _ = lines.send(None);
    // A test process must not be ended from under its other tests.
    if cfg!(test) {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(QUIT_GRACE);
        if !QUIT_SEEN.load(Ordering::Relaxed) {
            restore();
            end_everything();
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "The turn did not stop within {} s, so everything it started was stopped.", QUIT_GRACE.as_secs());
            std::process::exit(130);
        }
    });
}

/// Stops every job and agent this process started and writes that down, for a way out that cannot ask first.
fn end_everything() {
    crate::team::kill_mine();
    crate::jobs::table().kill_all();
    crate::registry::retire_tree();
}

/// Whether a line typed into the box is a request to quit.
fn is_quit(text: &str) -> bool {
    matches!(text.trim(), "/exit" | "/quit" | "/q")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_written_in_the_strong_colour_and_keeps_its_accents() {
        let white = Color::Indexed(231);
        let md = || markdown("plain **bold** `code`\n\n### Deep\n\n| a | b |\n|---|---|\n| cell | d |", 40, "● ", Style::default());
        let rows = in_colour(md(), Some(white));
        let fg = |text: &str| rows.iter().flat_map(|r| &r.line.spans).find(|s| s.content.contains(text)).unwrap().style.fg;
        for text in ["plain", "bold", "Deep", "cell"] {
            assert_eq!(fg(text), Some(white), "{text}");
        }
        assert_eq!(fg("code"), Some(ACCENT));
        assert!(in_colour(md(), None).iter().flat_map(|r| &r.line.spans).any(|s| s.style.fg.is_none()), "an unknown background changes nothing");
    }

    #[test]
    fn wraps_words_and_long_words() {
        let rows = wrapped("hello world this is bla", 12, ("● ", Style::default()), ("  ", Style::default()), Style::default());
        let plain: Vec<&str> = rows.iter().map(|r| r.plain.as_str()).collect();
        assert!(plain.iter().all(|p| p.width() <= 12), "{plain:?}");
        assert_eq!(plain.join(" ").split_whitespace().collect::<Vec<_>>().join(" "), "● hello world this is bla");
        let rows = wrapped(&"x".repeat(30), 12, ("", Style::default()), ("", Style::default()), Style::default());
        assert!(rows.len() >= 2);
    }

    #[test]
    fn cleans_escape_codes() {
        assert_eq!(clean("\u{1b}[31mred\u{1b}[0m\tx\r\n"), "red    x\n");
    }

    #[test]
    fn markdown_code_and_lists() {
        let rows = markdown("# Title\n- one\n```rust\nlet x = 1;\n```\nsome `code` and **bold**", 40, "● ", Style::default());
        let plain: Vec<String> = rows.iter().map(|r| r.plain.clone()).collect();
        assert_eq!(plain[0].trim_end(), "●  Title");
        assert!(plain.iter().any(|p| p.contains("• one")));
        assert!(plain.iter().any(|p| p.contains("│ let x = 1;")));
        assert!(plain.last().unwrap().contains("some code and bold"));
    }

    #[test]
    fn header_and_logo() {
        // The header is text now; the logo is pinned in the corner of the transcript.
        let rows = welcome("model\nfolder", 80);
        assert!(rows.iter().any(|r| r.plain.contains("bla ")));
        assert!(rows.iter().any(|r| r.plain.contains("BLABLADOR on the command line")));
        assert!(!rows.iter().any(|r| r.plain.contains('█')), "the logo should not scroll with the chat");
        assert_eq!(SMALL_LOGO.len(), 6);
        let all: Vec<char> = SMALL_LOGO.concat().chars().collect();
        assert!(all.iter().any(|c| *c == '█' || *c == '▀' || *c == '▄'));
        assert!(SMALL_LOGO.iter().all(|l| l.chars().count() == 14));
    }

    #[test]
    fn a_model_switch_keeps_the_sessions_totals() {
        let mut state = State::empty();
        let info = &mut state.info;
        info.switch_model("large");
        info.input_tokens = 120_000;
        info.output_tokens = 280;
        info.switch_model("small");
        assert_eq!((info.input_tokens, info.output_tokens, info.model.as_str()), (120_000, 280, "small"));
    }

    #[test]
    fn the_status_line_counts_and_prices_the_tokens() {
        let info = |input_tokens, output_tokens| Info {
            name: String::new(),
            model: "deepseek-v4.1-flash-at-hzdr".into(),
            effort: "medium".into(),
            cwd: "~/code".into(),
            input_tokens,
            output_tokens,
            congestion: None,
            pr: None,
            mode: "careful".into(),
            yolo_ok: false,
        };
        let fresh = status(&info(0, 0));
        assert!(fresh.starts_with("  ⏵⏵ careful mode (shift+tab to cycle) · deepseek"), "the mode comes first: {fresh}");
        assert!(fresh.contains("↑ 0 ↓ 0"), "{fresh}");
        assert!(!fresh.contains('$'), "nothing spent, no price: {fresh}");
        let used = status(&info(150_000, 20_000));
        assert!(used.contains("↑ 150.0k ↓ 20.0k"), "sent and received: {used}");
        assert!(used.contains("≈$2.50 at commercial rates"), "{used}");
        assert!(!used.contains("~/code"), "no folder on the line: {used}");
        assert!(!used.contains("tok/s"), "the speed is under each answer, not here: {used}");
        // A long model name is cut down to its name.
        let long = status(&Info { model: "DeepSeek V4.1 Flash 1214 - fast reasoning & coding, 1M context".into(), ..info(1, 1) });
        assert!(long.contains("· DeepSeek V4.1 Flash 1214 · effort"), "{long}");
        assert_eq!(short_model("01 - GPT-OSS-120b - an open model released by OpenAI in August"), "01 - GPT-OSS-120b - an open m…");
        // In a narrow terminal the line fits: the hint goes first, then the price, then the effort; the mode, the model
        // and the tokens stay.
        let full = Info { model: "DeepSeek V4.1 Flash 1214 - fast reasoning & coding, 1M context".into(), effort: "high".into(), ..info(9_700, 144) };
        let width_of = |w: u16| status_line(&full, w).0.iter().map(|s| s.content.width()).sum::<usize>();
        let text_of = |w: u16| status_line(&full, w).0.iter().map(|s| s.content.to_string()).collect::<String>();
        let wide = text_of(200);
        assert!(wide.contains("(shift+tab to cycle)") && wide.contains("commercial") && wide.contains("effort high"), "{wide}");
        let eighty = text_of(80);
        assert!(width_of(80) <= 80, "{eighty}");
        assert!(eighty.contains("careful mode") && eighty.contains("DeepSeek V4.1 Flash 1214") && eighty.contains("↑ 9.7k ↓ 144"), "{eighty}");
        assert!(!eighty.contains("shift+tab") && !eighty.contains("commercial"), "{eighty}");
        assert!(width_of(30) <= 30 && text_of(30).ends_with('…'), "cut, and it says so: {}", text_of(30));
        // The hint that used to sit on the right is gone.
        assert!(!used.contains("wheel") && !used.contains("drag") && !used.contains("click"), "{used}");
    }

    #[test]
    fn the_status_line_shows_an_open_pr_as_an_underlined_link() {
        let base = Info {
            name: String::new(),
            model: "m".into(),
            effort: "medium".into(),
            cwd: "~/code".into(),
            input_tokens: 10,
            output_tokens: 2,
            congestion: None,
            pr: Some(Pr { number: 39, url: "https://github.com/surak/blablador-ios/pull/39".into() }),
            mode: "default".into(),
            yolo_ok: false,
        };
        let text = status(&base);
        assert!(text.ends_with(" · PR#39"), "{text}");
        let (spans, at) = status_line(&base, 200);
        let last = spans.last().unwrap();
        assert_eq!(last.content, "PR#39");
        assert_eq!(last.style.fg, Some(LINK));
        assert!(last.style.add_modifier.contains(Modifier::UNDERLINED));
        // Where the link is drawn, a click opens its page; elsewhere on the line it does not.
        let (x, w) = at.unwrap();
        assert_eq!(x as usize, spans[..spans.len() - 1].iter().map(|s| s.content.width()).sum::<usize>());
        assert_eq!(w, 5);
        let mut s = State::empty();
        s.info = base.clone();
        s.hits.pr = Some(Rect { x, y: 7, width: w, height: 1 });
        assert_eq!(pr_click(&s, x, 7), Some((base.pr.as_ref().unwrap().url.clone(), 39)));
        assert_eq!(pr_click(&s, x + w - 1, 7).map(|(_, n)| n), Some(39), "inclusive of the last character");
        assert!(pr_click(&s, x + w, 7).is_none());
        assert!(pr_click(&s, x, 6).is_none());
        s.info.pr = None;
        assert!(pr_click(&s, x, 7).is_none(), "no PR, nothing to open");
        // A narrow terminal: the link still fits, or it is not clickable.
        let (_, narrow) = status_line(&base, 3);
        assert!(narrow.is_none());
        // Without a PR there is no link and nothing underlined.
        let (spans, at) = status_line(&Info { pr: None, ..base }, 200);
        assert!(at.is_none() && spans.iter().all(|s| !s.style.add_modifier.contains(Modifier::UNDERLINED)));
    }

    #[test]
    fn the_logo_blinks() {
        // Shut only at the start of a cycle, and only for two ticks: a blink, not a flicker.
        assert!(blinking(0) && blinking(1));
        assert!(!blinking(2));
        assert!(blinking(BLINK_EVERY));
        let shut: Vec<usize> = (0..BLINK_EVERY * 3).filter(|t| blinking(*t)).collect();
        assert_eq!(shut.len(), 6);
        // The shut logo differs only in the row of the eyes, so it covers the open one exactly.
        assert_eq!(BLINKING_LOGO.len(), SMALL_LOGO.len());
        assert!(BLINKING_LOGO.iter().all(|l| l.chars().count() == 14));
        let differ: Vec<usize> = (0..6).filter(|i| BLINKING_LOGO[*i] != SMALL_LOGO[*i]).collect();
        assert_eq!(differ, vec![1], "only the eyes change");
        let walls = |l: &str| (l.chars().next(), l.chars().last());
        assert_eq!(walls(BLINKING_LOGO[1]), walls(SMALL_LOGO[1]));
        // The two eyes were solid blocks and are lids now, so that row has two blocks fewer.
        assert_eq!(SMALL_LOGO[1].matches('█').count(), BLINKING_LOGO[1].matches('█').count() + 2);
    }

    #[test]
    fn base64_matches() {
        assert_eq!(base64(b"bla"), "Ymxh");
        assert_eq!(base64(b"bl"), "Ymw=");
    }

    #[test]
    fn the_input_box_grows_with_its_text_and_stops_at_six_lines() {
        let width = 40;
        assert_eq!(input_height(&[], width), 1);
        assert_eq!(input_height(&"one\ntwo\nthree".chars().collect::<Vec<_>>(), width), 3);
        let many: Vec<char> = std::iter::repeat("line\n").take(30).flat_map(|s| s.chars()).collect();
        assert_eq!(input_height(&many, width), INPUT_MAX_ROWS as u16, "no taller than six lines");
        // Wrapped prose counts by rows too, not by newlines.
        let prose: Vec<char> = "word ".repeat(200).chars().collect();
        assert_eq!(input_height(&prose, width), INPUT_MAX_ROWS as u16);
    }

    #[test]
    fn input_layout_wraps() {
        let input: Vec<char> = "abcdef\ngh".chars().collect();
        let layout = input_layout(&input, 4);
        assert_eq!(layout[4], (1, 0));
        assert_eq!(*layout.last().unwrap(), (2, 2));
    }

    #[test]
    fn the_word_keys_are_not_letters() {
        // Option+Left arrives as Alt+b and Option+Right as Alt+f in a Mac terminal. Both must move by a word;
        // before, they fell through and typed the letter.
        let mut s = screen_for_tests("read the file_name now");
        let (lines, _rx) = std::sync::mpsc::channel();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        key(&mut s, KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT), &lines, &cancel);
        assert_eq!(s.cursor, 19, "to the start of \"now\"");
        assert_eq!(s.input_text(), "read the file_name now", "nothing typed");
        key(&mut s, KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT), &lines, &cancel);
        assert_eq!(s.cursor, 9);
        key(&mut s, KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT), &lines, &cancel);
        assert_eq!(s.cursor, 5);
        key(&mut s, KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT), &lines, &cancel);
        assert_eq!(s.cursor, 8, "the end of \"the\"");
        key(&mut s, KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT), &lines, &cancel);
        assert_eq!(s.cursor, 18, "the end of \"file_name\"");
        // Kept inside the line, and Unicode is counted by character.
        let mut s = screen_for_tests("Grüße, Welt\nab");
        s.cursor = 6;
        key(&mut s, KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT), &lines, &cancel);
        assert_eq!(s.cursor, 0);
        key(&mut s, KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT), &lines, &cancel);
        assert_eq!(s.cursor, 5, "\"Grüße\" ends before the comma");
    }

    /// A fake screen with only what the keys and the input need.
    #[test]
    fn a_selection_in_the_input_is_replaced_or_removed() {
        let mut s = State::empty();
        s.input = "hello wide world".chars().collect();
        s.cursor = 10;
        s.input_anchor = Some(6);
        assert_eq!(input_selection(&s), Some((6, 10)));
        delete_input_selection(&mut s);
        insert(&mut s, "big");
        assert_eq!(s.input.iter().collect::<String>(), "hello big world");
        assert_eq!((s.cursor, s.input_anchor), (9, None));
        s.input_anchor = Some(9);
        assert_eq!(input_selection(&s), None, "an empty selection is no selection");
    }

    #[test]
    fn ctrl_l_draws_everything_again() {
        let (tx, _rx) = channel();
        let cancel = AtomicBool::new(false);
        let mut s = State::empty();
        key(&mut s, KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL), &tx, &cancel);
        assert!(s.repaint && s.top.is_none());
    }

    #[test]
    fn yolo_during_an_answer_runs_at_once() {
        let (tx, rx) = channel();
        let cancel = AtomicBool::new(false);
        let mut s = State::empty();
        s.busy = true;
        let ran = Arc::new(Mutex::new(Vec::new()));
        let seen = ran.clone();
        s.now = Some(Arc::new(move |name: &str, args: &str| {
            seen.lock().unwrap().push(format!("{name}|{args}"));
            (name == "yolo" || name == "mode").then(|| Ok(format!("{name} now")))
        }));
        s.set_input("/yolo");
        s.hide_suggestions = true;
        key(&mut s, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx, &cancel);
        assert_eq!(*ran.lock().unwrap(), ["yolo|"]);
        assert!(s.queued.is_empty(), "not queued behind the answer");
        assert!(rx.try_recv().is_err(), "not sent to the chat loop either");
        // Arguments go along; an ordinary message still waits for the answer to end.
        s.set_input("/mode careful");
        key(&mut s, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx, &cancel);
        assert_eq!(ran.lock().unwrap().last().unwrap(), "mode|careful");
        s.set_input("and then the tests");
        key(&mut s, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx, &cancel);
        assert_eq!(s.queued, ["and then the tests"]);
    }

    /// Picking a command that takes nothing should run it. The help line says which: an argument shows its
    /// placeholder first, so anything starting with a bracket or an all-caps word still waits for typing.
    #[test]
    fn a_command_that_takes_nothing_runs_when_it_is_picked() {
        for wants in ["[ID|WORDS]  pick or resume a conversation", "TEXT   tell the model something", "STATEMENT: prove it", "[LEVEL]  choose the effort"] {
            assert!(takes_an_argument(wants), "{wants:?} needs something typed");
        }
        for ready in [
            "agents and background jobs: what is running",
            "print how full the model's context window is",
            "see and change settings",
            "background jobs and their state",
            "this list",
            "",
        ] {
            assert!(!takes_an_argument(ready), "{ready:?} takes nothing, so picking it should run it");
        }
        // A description that happens to open with a name is still prose, not a placeholder.
        assert!(!takes_an_argument("Blablador's other models as tools"));
    }

    /// The strip under the box takes the arrows only when nothing is typed. Browsing history and moving the
    /// cursor are worth more than switching agents, so they keep the keys whenever there is any input.
    #[test]
    fn the_agent_strip_only_takes_the_arrows_when_the_box_is_empty() {
        let (tx, _rx) = channel();
        let cancel = AtomicBool::new(false);
        let press = |s: &mut State, code| key(s, KeyEvent::new(code, KeyModifiers::NONE), &tx, &cancel);
        let mut s = State::empty();
        // Two agents working for this conversation. An empty parent is "started by whoever this process is",
        // which is what `self_id()` reads as when the tests set no environment.
        let row = |name: &str, id: &str| Running { name: name.into(), doing: "grep".into(), member: true, id: id.into(), job: None, seconds: 3, tokens: 10 };
        s.tree = vec![(String::new(), true, row("parser", "member-1")), (String::new(), true, row("tests", "member-2"))];

        // Empty box: down walks main → parser → tests, and stops at the end.
        press(&mut s, KeyCode::Down);
        assert_eq!(s.agent_row, 1);
        press(&mut s, KeyCode::Down);
        assert_eq!(s.agent_row, 2);
        press(&mut s, KeyCode::Down);
        assert_eq!(s.agent_row, 2, "nothing below the last one");
        press(&mut s, KeyCode::Up);
        assert_eq!(s.agent_row, 1);

        // Anything typed and the arrows go back to the input, leaving the strip where it was.
        s.set_input("some text");
        press(&mut s, KeyCode::Down);
        assert_eq!(s.agent_row, 1, "the box keeps its keys");
        s.set_input("");

        // With nothing running there is no strip, so the arrows are the input's as usual.
        s.tree.clear();
        s.agent_row = 0;
        press(&mut s, KeyCode::Down);
        assert_eq!(s.agent_row, 0);
    }

    /// A message shows its opening and folds only the rest, the way a tool's output does: a short one needs
    /// no click, and a long one must not push the conversation off the screen.
    #[test]
    fn a_message_shows_its_opening_and_folds_the_rest() {
        let short = {
            let mut i = Item::new(Kind::Message, "one line".to_string());
            i.title = "Message from session-2".to_string();
            i.done = true;
            i
        };
        assert!(!short.foldable(), "nothing is hidden, so there is nothing to click");
        let long = {
            let mut i = Item::new(Kind::Message, (1..=10).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n"));
            i.title = "Message from session-2".to_string();
            i.done = true;
            i
        };
        assert!(long.foldable());

        let text = |item: &Item| render(item, 60, 0).iter().map(|r| r.plain.clone()).collect::<Vec<_>>().join("\n");
        let folded = text(&long);
        assert!(folded.contains("Message from session-2"), "who it is from is always shown: {folded}");
        assert!(folded.contains("line 1") && folded.contains(&format!("line {}", preview())), "the opening is always shown: {folded}");
        assert!(!folded.contains("line 10"), "the rest is folded away: {folded}");
        assert!(folded.contains("more lines (click to show)"), "and says so: {folded}");

        let mut opened = long;
        opened.open = true;
        let whole = text(&opened);
        assert!(whole.contains("line 10"), "clicking shows all of it: {whole}");
        assert!(whole.contains("(click to hide)"));
    }

    /// What an agent said, read back from its log. A reply arrives in pieces and has to be joined, but a tool
    /// call is not a piece of the reply — joining text onto it produced "· grep fooHere is what I found",
    /// which reads as neither one thing nor the other.
    #[test]
    fn a_tool_call_and_the_reply_after_it_stay_apart() {
        let id = format!("viewlines-{}", crate::util::random_hex(6));
        let log = crate::registry::log_of(&id);
        std::fs::create_dir_all(log.parent().expect("a folder")).expect("made");
        let lines = [
            r#"{"type":"wake","prompt":"find the parser"}"#,
            r#"{"type":"text","text":"Looking"}"#,
            r#"{"type":"text","text":" now."}"#,
            r#"{"type":"tool_start","name":"grep","summary":"foo"}"#,
            r#"{"type":"text","text":"Here is what"}"#,
            r#"{"type":"text","text":" I found."}"#,
        ];
        std::fs::write(&log, lines.join("\n")).expect("written");

        let said = agent_lines(&id);
        let text: Vec<&str> = said.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(text, ["find the parser", "Looking now.", "· grep foo", "Here is what I found."], "{text:?}");
        // What was put to it is marked as not its own, so the two read differently on screen.
        assert!(!said[0].0 && said[1].0 && said[2].0 && said[3].0);
        let _ = std::fs::remove_file(log);
    }

    /// An agent may start agents of its own. The strip shows one level — where you are standing — so a
    /// grandchild is reachable by walking down, and the first row walks back up one level rather than
    /// throwing you to the top.
    #[test]
    fn going_into_an_agent_lands_on_the_way_back_and_enter_or_esc_takes_it() {
        let (tx, _rx) = channel();
        let cancel = AtomicBool::new(false);
        let press = |s: &mut State, code| key(s, KeyEvent::new(code, KeyModifiers::NONE), &tx, &cancel);
        let mut s = State::empty();
        s.tree = vec![(String::new(), false, Running { name: "calc".into(), doing: String::new(), member: true, id: "calc".into(), job: None, seconds: 1, tokens: 2 })];
        // Picked on the strip and gone into: the cursor was on calc's row, and Enter there used to go into calc again.
        s.viewing = None;
        s.tree[0].1 = true;
        s.agent_row = 1;
        press(&mut s, KeyCode::Enter);
        assert_eq!(s.viewing.as_ref().map(|v| v.id.as_str()), Some("calc"));
        assert_eq!(s.agent_row, 0, "on the way back");
        press(&mut s, KeyCode::Enter);
        assert!(s.viewing.is_none(), "one Enter and you are back");
        s.agent_row = 1;
        press(&mut s, KeyCode::Enter);
        assert!(s.viewing.is_some());
        press(&mut s, KeyCode::Esc);
        assert!(s.viewing.is_none(), "Esc on the empty box goes back too");
    }

    #[test]
    fn the_strip_walks_down_a_tree_and_back_up_one_level() {
        let mut s = State::empty();
        let row = |name: &str, id: &str| Running { name: name.into(), doing: String::new(), member: false, id: id.into(), job: None, seconds: 1, tokens: 2 };
        s.tree = vec![
            (String::new(), true, row("fixer", "child")),
            ("child".into(), true, row("reader", "grandchild")),
        ];

        // At the top: only the child, not the grandchild — the strip says who works for whom.
        let top: Vec<String> = strip(&s).iter().map(|r| r.name.clone()).collect();
        assert_eq!(top, ["fixer"], "one level, not the whole tree flattened");
        assert_eq!(above(&s), None, "nothing above this conversation");

        // Standing inside the child, its own agent is on the strip and the first row goes back to main.
        s.viewing = Some(Viewed { id: "child".into(), name: "fixer".into(), member: false, retired: false, lines: Vec::new(), size: 0, looked: None, past: None });
        let inside: Vec<String> = strip(&s).iter().map(|r| r.name.clone()).collect();
        assert!(inside.contains(&"reader".to_string()), "a grandchild is reachable by walking down: {inside:?}");
        assert_eq!(above(&s).map(|(id, name)| (id, name)), Some((String::new(), "main".into())));

        // Standing inside the grandchild, up is the child — not the root.
        s.viewing = Some(Viewed { id: "grandchild".into(), name: "reader".into(), member: false, retired: false, lines: Vec::new(), size: 0, looked: None, past: None });
        assert_eq!(above(&s), Some(("child".to_string(), "fixer".to_string())), "up one level, not all the way home");
    }

    /// A retired agent can still be gone into, to read what it did, but nothing typed there may be sent: it went
    /// to a mailbox nobody reads and then hung waiting for an answer. The words stay in the box, and a slash
    /// command still works from there.
    #[test]
    fn nothing_is_sent_to_a_retired_agent_from_its_view() {
        let (tx, rx) = channel();
        let cancel = AtomicBool::new(false);
        let press = |s: &mut State, code| key(s, KeyEvent::new(code, KeyModifiers::NONE), &tx, &cancel);
        let mut s = screen_for_tests("are you there?");
        s.viewing = Some(Viewed { id: "gone".into(), name: "fixer".into(), member: false, retired: true, lines: Vec::new(), size: 0, looked: None, past: None });
        press(&mut s, KeyCode::Enter);
        assert!(rx.try_recv().is_err(), "nothing is sent");
        assert_eq!(s.input_text(), "are you there?", "what was typed is kept");
        assert!(s.toast.as_ref().is_some_and(|(t, _)| t.contains("retired")), "and it says why");

        s.set_input("/jobs");
        press(&mut s, KeyCode::Enter);
        assert_eq!(rx.try_recv().ok().flatten().as_deref(), Some("/jobs"), "a command still works from here");

        // The same view of one that is not retired sends, as before.
        s.viewing.as_mut().unwrap().retired = false;
        s.set_input("are you there?");
        press(&mut s, KeyCode::Enter);
        assert_eq!(rx.try_recv().ok().flatten().as_deref(), Some("/send gone are you there?"));
    }

    /// A conversation opened from /jobs' Work tab is only read there: nothing typed is sent to it (it would start it in the
    /// background), and the strip's first row — main — is the way back, as from an agent.
    #[test]
    fn another_conversation_opened_from_work_is_read_only_and_main_is_the_way_back() {
        let (tx, rx) = channel();
        let cancel = AtomicBool::new(false);
        let press = |s: &mut State, code| key(s, KeyEvent::new(code, KeyModifiers::NONE), &tx, &cancel);
        let mut s = screen_for_tests("carry on");
        s.viewing = Some(Viewed { id: "s-old".into(), name: "proof p1".into(), member: false, retired: false, lines: Vec::new(), size: 0, looked: None, past: Some("s-old".into()) });
        press(&mut s, KeyCode::Enter);
        assert!(rx.try_recv().is_err(), "nothing is sent");
        assert!(s.toast.as_ref().is_some_and(|(t, _)| t.contains("/resume s-old")), "and it says how to take it up");
        // The strip shows where you are, and its first row goes back to main.
        let rows = strip(&s);
        assert!(rows.first().is_some_and(|r| r.name == "proof p1" && r.doing == "read only"), "{:?}", rows.iter().map(|r| &r.name).collect::<Vec<_>>());
        assert_eq!(above(&s).map(|(_, name)| name).as_deref(), Some("main"));
        s.set_input("");
        s.agent_row = 0;
        press(&mut s, KeyCode::Enter);
        assert!(s.viewing.is_none(), "back in this conversation");
    }

    /// `@` offers the project's files as you type, best match first; Enter or Tab puts one in, and the message is sent
    /// only on the next Enter. An address like a@b.c is not a file mention.
    #[test]
    fn at_offers_files_and_enter_puts_one_in() {
        let (tx, rx) = channel();
        let cancel = AtomicBool::new(false);
        let press = |s: &mut State, code| key(s, KeyEvent::new(code, KeyModifiers::NONE), &tx, &cancel);
        let mut s = screen_for_tests("look at @pars");
        s.files = Some((Instant::now(), vec!["docs/parsing.md".into(), "src/parser.rs".into(), "src/compare.rs".into(), "README.md".into()]));
        assert_eq!(s.file_matches(), ["src/parser.rs", "docs/parsing.md"], "both have it in the name; the shorter first");
        press(&mut s, KeyCode::Down);
        press(&mut s, KeyCode::Enter);
        assert_eq!(s.input_text(), "look at @docs/parsing.md ");
        assert!(rx.try_recv().is_err(), "picking a file sends nothing");
        assert!(s.file_matches().is_empty(), "past the space the list is gone");
        s.set_input("mail me at a@b.c");
        assert!(s.file_matches().is_empty(), "not a mention");
        s.set_input("@");
        assert_eq!(s.file_matches().len(), 4, "everything, for a bare @");
        press(&mut s, KeyCode::Esc);
        assert!(s.file_matches().is_empty(), "Esc closes it");
    }

    /// A question asked every time has Yes and No only: no Always button, `a` does nothing, and Enter on the second
    /// button is No.
    #[test]
    fn a_question_asked_every_time_has_no_always() {
        let (tx, _rx) = channel();
        let cancel = AtomicBool::new(false);
        let mut s = State::empty();
        let (send, receive) = channel();
        s.question = Some(Question { name: "lean_setup".into(), summary: "install".into(), reason: String::new(), answer: send, once: true });
        assert_eq!(s.question.as_ref().unwrap().buttons().len(), 2);
        key(&mut s, KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE), &tx, &cancel);
        assert!(s.question.is_some(), "a is not an answer here");
        key(&mut s, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx, &cancel);
        key(&mut s, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE), &tx, &cancel);
        key(&mut s, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx, &cancel);
        assert!(matches!(receive.recv().unwrap(), Approval::No));
    }

    /// Shift+Tab goes default, careful, plan and round, at once, through the permissions plugin; yolo is on the way round
    /// only in a chat that has been in it.
    #[test]
    fn shift_tab_cycles_the_mode_and_yolo_only_when_it_was_chosen() {
        let (tx, _rx) = channel();
        let cancel = AtomicBool::new(false);
        let mut s = State::empty();
        let mode = Arc::new(Mutex::new("default".to_string()));
        let held = mode.clone();
        s.now = Some(Arc::new(move |name: &str, args: &str| {
            (name == "permission-mode").then(|| {
                if !args.is_empty() {
                    *held.lock().unwrap() = args.to_string();
                }
                Ok(held.lock().unwrap().clone())
            })
        }));
        s.info.mode = "default".into();
        let mut seen = Vec::new();
        for _ in 0..4 {
            key(&mut s, KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT), &tx, &cancel);
            seen.push(s.info.mode.clone());
        }
        assert_eq!(seen, ["careful", "plan", "default", "careful"]);
        assert_eq!(*mode.lock().unwrap(), "careful", "the plugin's mode, not only the screen's");
        s.info.yolo_ok = true;
        key(&mut s, KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT), &tx, &cancel);
        key(&mut s, KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT), &tx, &cancel);
        assert_eq!(s.info.mode, "yolo");
    }

    /// Quitting during a turn stops the turn and ends the chat the ordinary way — so the question about background
    /// jobs is asked — instead of exiting on the spot (Ctrl-D) or waiting behind the turn (`/exit` was queued).
    #[test]
    fn quitting_during_a_turn_stops_it_and_does_not_queue() {
        let (tx, rx) = channel();
        let cancel = AtomicBool::new(false);
        let mut s = screen_for_tests("/exit");
        s.busy = true;
        key(&mut s, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), &tx, &cancel);
        assert!(cancel.load(Ordering::Relaxed), "the running turn is told to stop");
        assert!(QUIT.load(Ordering::Relaxed));
        assert_eq!(rx.try_recv().ok(), Some(None), "the chat loop is woken to end, not handed a message");
        assert!(s.queued.is_empty(), "/exit is not queued behind the turn");
        assert!(is_quit(" /quit ") && is_quit("/q") && !is_quit("/quiet"));
        QUIT.store(false, Ordering::Relaxed);
    }

    #[test]
    fn a_queued_message_can_be_taken_back_or_sent_now() {
        let (tx, rx) = channel();
        let cancel = AtomicBool::new(false);
        let press = |s: &mut State, code, mods| key(s, KeyEvent::new(code, mods), &tx, &cancel);
        let mut s = State::empty();
        s.busy = true;
        s.queued = vec!["first".into(), "second".into()];
        press(&mut s, KeyCode::Up, KeyModifiers::NONE);
        assert_eq!((s.input_text().as_str(), s.queued.len(), s.withdrawn.len()), ("second", 1, 1));
        press(&mut s, KeyCode::Char('x'), KeyModifiers::CONTROL);
        press(&mut s, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(s.steering, ["second"], "what is in the box goes first");
        assert!(s.input.is_empty());
        press(&mut s, KeyCode::Char('x'), KeyModifiers::CONTROL);
        press(&mut s, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(s.steering, ["second", "first"], "then the oldest queued one");
        assert!(s.queued.is_empty() && s.withdrawn.contains(&"first".to_string()));
        drop(rx);
    }

    fn screen_for_tests(text: &str) -> State {
        let mut s = State::empty();
        s.input = text.chars().collect();
        s.cursor = s.input.len();
        s
    }

    #[test]
    fn verbs_never_repeat() {
        // Each thing that happens says its own verb, and two in a row are never the same.
        let mut last = usize::MAX;
        let mut seen = next_verb(&mut last);
        assert_eq!(seen, VERBS[last]);
        for _ in 0..300 {
            let v = next_verb(&mut last);
            assert_ne!(v, seen, "the same verb twice in a row");
            seen = v;
        }
    }

    #[test]
    fn picker_scrolls_filters_and_chooses() {
        let choices = (0..30).map(|n| (format!("m{n}"), format!("model-{n}"), "128k tokens".into(), n == 5)).collect();
        let mut p = Picker::new("Model", "model", choices);
        assert_eq!(p.selected, 5, "starts on the current model");
        p.step(100);
        assert_eq!(p.selected, 29);
        p.step(-100);
        assert_eq!(p.choose(p.selected).as_deref(), Some("/model m0"));
        p.filter = "-2".into();
        assert_eq!(p.shown().len(), 11);
        assert_eq!(p.choose(0).as_deref(), Some("/model m2"));
    }
}
