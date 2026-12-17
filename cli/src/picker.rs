//! Search and resume a CLI session or Mac conversation. The startup picker and the chat share
//! rendering and key handling, but only the startup path takes over the terminal.

use crate::session::Session;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// One conversation that can be resumed.
#[derive(Clone)]
pub struct Entry {
    /// A bla session id, or `app:<uuid>`.
    pub id: String,
    pub title: String,
    pub branch: Option<String>,
    pub local: bool,
    /// Where it was had: a folder, or "Blablador app".
    pub place: String,
    /// Seconds since 1970.
    pub when: f64,
    pub preview: String,
    /// Lowercase text for repeated searches.
    pub text: String,
}

/// Up to this much of a conversation is searched.
const TEXT_LIMIT: usize = 40_000;

/// bla's sessions and the app's chats (those that didn't start in bla), newest first.
fn entries(project: Option<&Path>) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut local_count = 0;
    // Resuming is the door into a tree, not a way to land inside a branch of one. An agent somebody started
    // has a conversation like any other — that is what lets you go into it and talk to it — but you reach it
    // *through* the conversation that started it, from the strip or from /jobs, where its parent, its brief
    // and what it was doing are all still there. On its own in this list it would be a chat with no beginning,
    // and twenty of them would bury the conversations the user actually had.
    let started_by_someone: std::collections::HashSet<String> =
        crate::registry::all().into_iter().filter(|a| a.parent.is_some()).map(|a| a.id).collect();
    for (index, s) in Session::list().into_iter().enumerate() {
        if started_by_someone.contains(&s.id) {
            continue;
        }
        let local = project.is_some_and(|p| project_of(Path::new(&s.cwd)) == p);
        // Keep recent project sessions even when other projects fill the global list.
        if index >= 400 && (!local || local_count >= 400) {
            continue;
        }
        local_count += usize::from(local);
        let text = session_text(&s.id);
        out.push(Entry {
            preview: text.chars().take(2000).collect(),
            text: text.to_lowercase(),
            when: s.modified.duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0),
            place: s.cwd,
            title: s.title,
            branch: s.branch,
            local,
            id: s.id,
        });
    }
    let app = crate::app_chats::list_full_with_names();
    // A name chosen in the app for a chat that is also a bla session replaces the local one, so both show the same.
    for e in out.iter_mut() {
        if let Some(name) = app.names.get(&e.id).filter(|n| **n != e.title) {
            if crate::session::rename(&e.id, name).is_ok() {
                e.title = name.clone();
            }
        }
    }
    for (id, title, when, text) in app.unlinked {
        out.push(Entry {
            id, title, place: "Blablador app".into(), when, branch: None, local: false,
            preview: text.chars().take(2000).collect(), text: text.to_lowercase(),
        });
    }
    out.sort_by(|a, b| b.when.total_cmp(&a.when));
    out
}

/// Stream only the start of the log. Opening a session here could repair it and change its timestamp.
fn session_text(id: &str) -> String {
    let Ok(file) = std::fs::File::open(crate::session::dir().join(format!("{id}.jsonl"))) else { return String::new() };
    let mut text = String::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        let m = &v["message"];
        if v["type"] == "message" && (m["role"] == "user" || m["role"] == "assistant") {
            text.push_str(crate::util::clip(m["content"].as_str().unwrap_or_default(), TEXT_LIMIT - text.len()));
            text.push('\n');
            if text.len() >= TEXT_LIMIT - 3 { break; }
        }
    }
    text
}

/// The entries whose title, place or conversation has every word of the query; titles first.
pub fn search<'a>(all: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return all.iter().collect();
    }
    let has = |e: &Entry, w: &str| e.title.to_lowercase().contains(w) || e.place.to_lowercase().contains(w) || e.text.contains(w);
    let mut found: Vec<(bool, &Entry)> =
        all.iter().filter(|e| words.iter().all(|w| has(e, w))).map(|e| (words.iter().all(|w| e.title.to_lowercase().contains(w)), e)).collect();
    // Stable: newest first within titles that match and within the rest.
    found.sort_by_key(|(in_title, _)| !*in_title);
    found.into_iter().map(|(_, e)| e).collect()
}

fn ago(when: f64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let s = (now - when).max(0.0) as u64;
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

/// "3 min", "2 h": a gap in seconds, said as a person would.
pub fn spell_duration(seconds: i64) -> String {
    match seconds.max(0) as u64 {
        0..=59 => "moments".into(),
        60..=3599 => format!("{} min", seconds / 60),
        3600..=86_399 => format!("{} h", seconds / 3600),
        _ => format!("{} days", seconds / 86_400),
    }
}

/// `~/.bla` holds the user's global settings, so it must not make the whole home folder one project.
pub fn project_of(cwd: &Path) -> std::path::PathBuf {
    let root = crate::config::project_root(cwd);
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    if home.as_deref() == Some(root.as_path()) && !root.join(".git").exists() { cwd.to_path_buf() } else { root }
}

/// One selector for the startup terminal and the existing chat's event loop.
#[derive(Default)]
pub struct Dialog {
    entries: Vec<Entry>,
    project: std::path::PathBuf,
    branch: Option<String>,
    all: bool,
    branch_only: bool,
    query: String,
    selected: usize,
    rows: usize,
    preview: bool,
    editing: Option<String>,
    rename_only: bool,
    notice: String,
    /// The open chat's own session: never deletable from here.
    current: Option<String>,
    confirm_delete: Option<(String, String)>,
    panel: Option<Panel>,
    /// Rolled when the panel opens, so the mascot is a different colour each time.
    logo_color: ratatui::style::Color,
    /// What the last draw put on screen, line by line, as plain text. A full-screen page swallows the
    /// terminal's own selection, so the page has to do the selecting itself — and it can only do that
    /// against what it actually drew.
    drawn: Vec<String>,
    /// A drag, from where it started to where it is now, as (row, column) into `drawn`.
    selection: Option<(Spot, Spot)>,
    dragging: bool,
    /// Where the page was drawn, so a drag outside it is not a selection.
    area: ratatui::layout::Rect,
}

/// A place in the drawn page: which line, and how far along it.
pub type Spot = (usize, usize);

pub type Sections = Vec<(String, Vec<Row>)>;

/// One sub-tab. `periods` holds the same view worked out for each of [`crate::stats::PERIODS`], so
/// cycling the date range with `r` never has to go back to the data.
pub struct View {
    pub name: String,
    pub periods: Vec<Sections>,
    /// What Enter on this view opens, if anything. A page of agents is a way to reach them, not only to read
    /// about them: this carries the one being looked at back to whoever opened the page.
    pub opens: Option<String>,
    /// What `k` on this view stops. Anything that runs can be stopped from the page that shows it running —
    /// otherwise the only way to end a job is to ask the model to do it, which is no use when the thing that
    /// is stuck is the model's own work.
    pub kills: Option<String>,
}

impl View {
    pub fn plain(sections: Sections) -> View {
        View { name: String::new(), periods: vec![sections], opens: None, kills: None }
    }
}

pub struct Tab {
    pub name: String,
    pub views: Vec<View>,
}

impl Tab {
    pub fn new(name: &str, sections: Sections) -> Tab {
        Tab { name: name.into(), views: vec![View::plain(sections)] }
    }
}

/// A setting the user can change from inside the panel.
pub struct Setting {
    pub key: &'static str,
    pub label: &'static str,
    pub value: String,
    /// What the option reads as, and the JSON written to `settings.json` when it is chosen.
    pub options: Vec<(String, serde_json::Value)>,
    pub help: String,
}

/// Which level of the menu the arrows belong to, so one set of keys drives the whole panel: the tab bar
/// across the top, the rows under it, and the options of whichever row is open.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Focus {
    #[default]
    Tabs,
    /// The Overview/Models row of a page that has one.
    Views,
    /// The All time / Last 7 days / Last 30 days row.
    Dates,
    Body,
    Options,
}

impl Focus {
    /// Whether the highlighted row should look highlighted: only once the rows themselves have focus.
    fn in_body(self) -> bool {
        matches!(self, Focus::Body | Focus::Options)
    }
}

/// A page of facts, in tabs (/status, /config, /usage, /stats and /context).
pub struct Panel {
    pub title: String,
    pub tabs: Vec<Tab>,
    pub tab: usize,
    pub sub: usize,
    pub period: usize,
    /// Which settable row is highlighted, counted among the settable rows of the current view.
    pub selected: usize,
    pub scroll: usize,
    /// The open option list for the highlighted setting.
    pub choosing: Option<usize>,
    pub focus: Focus,
    pub notice: String,
    /// A list only to read through, like /agents: its entries cannot be stopped or gone to, so neither key is offered.
    pub read_only: bool,
    /// A deletion asked for once: the id it is for. The second `k` on the same entry deletes; any other key keeps it.
    pub confirm: Option<String>,
}

impl Panel {
    /// A single untabbed page, which is what `/context` prints.
    pub fn simple(title: &str, sections: Sections) -> Panel {
        Panel::tabbed(title, vec![Tab::new("", sections)])
    }

    pub fn tabbed(title: &str, tabs: Vec<Tab>) -> Panel {
        // The arrows start on the row that is actually there to be operated. A page with one tab draws no tab
        // bar, so leaving focus on it means the first ←→ does nothing at all and the page looks dead — which
        // is how /jobs opened: on a row of pages nobody could reach.
        let focus = if tabs.len() < 2 && tabs.first().is_some_and(|t| t.views.len() > 1) { Focus::Views } else { Focus::Tabs };
        Panel {
            title: title.into(),
            tabs,
            tab: 0,
            sub: 0,
            period: 0,
            selected: 0,
            scroll: 0,
            choosing: None,
            focus,
            notice: String::new(),
            read_only: false,
            confirm: None,
        }
    }

    /// Opens on the page with this name, wherever it is, so stepping into something from elsewhere lands on
    /// it rather than on a list to search. An empty or unknown name changes nothing.
    pub fn showing(mut self, name: &str) -> Panel {
        let name = name.trim();
        if name.is_empty() {
            return self;
        }
        // An entry first, and by its id: that is what "take me to this one" means on a page that is a list,
        // and the cursor lands on it rather than at the top of a page it happens to be on.
        for (tab, page) in self.tabs.iter().enumerate() {
            for (sub, view) in page.views.iter().enumerate() {
                let entries: Vec<&str> = view
                    .periods
                    .first()
                    .into_iter()
                    .flatten()
                    .flat_map(|(_, rows)| rows)
                    .filter_map(|r| match r {
                        Row::Entry { id, .. } => Some(id.as_str()),
                        _ => None,
                    })
                    .collect();
                if let Some(at) = entries.iter().position(|id| *id == name) {
                    self.tab = tab;
                    self.sub = sub;
                    self.selected = at;
                    self.focus = Focus::Body;
                    return self;
                }
            }
            if let Some(sub) = page.views.iter().position(|v| v.name.eq_ignore_ascii_case(name)) {
                self.tab = tab;
                self.sub = sub;
                self.focus = Focus::Views;
                return self;
            }
        }
        // A whole page by name, for a caller that means the page rather than one thing on it.
        if let Some(tab) = self.tabs.iter().position(|t| t.name.eq_ignore_ascii_case(name)) {
            self.tab = tab;
            self.focus = Focus::Body;
        }
        self
    }

    /// Opens on the named tab, so `/config` and `/stats` land where the user asked.
    pub fn at(mut self, name: &str) -> Panel {
        if let Some(i) = self.tabs.iter().position(|t| t.name.eq_ignore_ascii_case(name)) {
            self.tab = i;
        }
        self
    }

    /// Opens with one setting already picked out and its scale showing, for a command that names it
    /// (`/autocompact`). Falls back to the page it is on if the setting is not there.
    pub fn editing(mut self, key: &str) -> Panel {
        for (tab, page) in self.tabs.iter().enumerate() {
            for (sub, view) in page.views.iter().enumerate() {
                let found = view.periods.first().into_iter().flatten().flat_map(|(_, rows)| rows).filter_map(|r| match r {
                    Row::Set(s) => Some(s.key),
                    _ => None,
                });
                if let Some(index) = found.enumerate().find(|(_, k)| *k == key).map(|(i, _)| i) {
                    self.tab = tab;
                    self.sub = sub;
                    self.selected = index;
                    let at = self.settings().get(index).and_then(|s| s.options.iter().position(|(t, _)| *t == s.value)).unwrap_or(0);
                    self.choosing = Some(at);
                    self.focus = Focus::Options;
                    return self;
                }
            }
        }
        self
    }

    /// The levels this page actually has, top to bottom — and only the ones that are **controls**.
    ///
    /// Focus never rests on a line of text: a page of readings has nothing below its tab bar to operate,
    /// so the arrows scroll it instead of lighting up a row that does nothing when pressed.
    fn levels(&self) -> Vec<Focus> {
        let mut out = vec![Focus::Tabs];
        if self.tabs.get(self.tab).is_some_and(|t| t.views.len() > 1) {
            out.push(Focus::Views);
        }
        if self.periodic() {
            out.push(Focus::Dates);
        }
        if self.in_body_count() > 0 {
            out.push(Focus::Body);
        }
        out
    }

    /// Whether this page has anything to operate below its tab bar.
    fn has_controls_below_tabs(&self) -> bool {
        self.levels().len() > 1
    }

    /// The level above or below the one in use, stopping at either end.
    fn step_level(&self, by: isize) -> Focus {
        let levels = self.levels();
        let at = levels.iter().position(|l| *l == self.focus).unwrap_or(0) as isize;
        let next = (at + by).clamp(0, levels.len() as isize - 1) as usize;
        levels[next]
    }

    pub fn current(&self) -> &Sections {
        static EMPTY: std::sync::OnceLock<Sections> = std::sync::OnceLock::new();
        self.tabs
            .get(self.tab)
            .and_then(|t| t.views.get(self.sub))
            .and_then(|v| v.periods.get(self.period.min(v.periods.len().saturating_sub(1))))
            .unwrap_or_else(|| EMPTY.get_or_init(Vec::new))
    }

    /// The entries of the page being shown, in order. What the arrows move through when there are any.
    pub fn entries(&self) -> Vec<(&str, &str)> {
        self.current().iter().flat_map(|(_, rows)| rows).filter_map(|r| match r {
            Row::Entry { id, label, .. } => Some((id.as_str(), label.as_str())),
            _ => None,
        }).collect()
    }

    /// What the arrows act on in the body: the entries if there are any, else the settings.
    fn in_body_count(&self) -> usize {
        match self.entries().len() {
            0 => self.settings().len(),
            n => n,
        }
    }

    /// The entry the cursor is on.
    pub fn picked(&self) -> Option<String> {
        self.entries().get(self.selected).map(|(id, _)| id.to_string())
    }

    /// The line the entry under the cursor shows, which says whether it is on or off.
    fn picked_label(&self) -> &str {
        self.entries().get(self.selected).map(|(_, label)| *label).unwrap_or_default()
    }

    /// The lowest level of this page that has something to operate: its list or settings, else its views, else its bar.
    fn deepest(&self) -> Focus {
        *self.levels().last().unwrap_or(&Focus::Tabs)
    }

    fn settings(&self) -> Vec<&Setting> {
        self.current().iter().flat_map(|(_, rows)| rows).filter_map(|r| match r {
            Row::Set(s) => Some(s),
            _ => None,
        }).collect()
    }

    /// Whether the date range applies here: only where more than one was worked out.
    pub fn periodic(&self) -> bool {
        self.tabs.get(self.tab).and_then(|t| t.views.get(self.sub)).is_some_and(|v| v.periods.len() > 1)
    }

    /// The same page as plain lines, for output that must not take over the terminal.
    pub fn text(&self) -> String {
        let mut out = format!("{}\n{}", self.title, "─".repeat(46));
        for (heading, rows) in self.current() {
            out += &format!("\n{heading}");
            for row in rows {
                match row {
                    Row::Pair(label, value) => out += &format!("\n  {label:<13} {value}"),
                    Row::Note(text) => out += &format!("\n  {text}"),
                    Row::Set(s) => out += &format!("\n  {:<13} {}", s.label, s.value),
                    // Copied in full: the page shows one entry's detail at a time to fit, but a copy is for
                    // pasting somewhere else, where there is room.
                    Row::Entry { label, detail, .. } => {
                        out += &format!("\n  {label}");
                        for line in detail {
                            out += &format!("\n      {line}");
                        }
                    }
                    Row::Grid(pairs) => {
                        for (label, value) in pairs {
                            out += &format!("\n  {label}: {value}");
                        }
                    }
                    Row::Heatmap(per_day) => {
                        let peak = per_day.values().copied().max().unwrap_or(0);
                        let days: String = per_day.values().map(|v| shade(*v, peak)).collect();
                        out += &format!("\n  {days}");
                    }
                    Row::Series { title, series, ends } => {
                        out += &format!("\n  {title}");
                        for (model, points) in series {
                            out += &format!("\n  {model}: {} tokens", crate::util::short(points.iter().sum::<u64>()));
                        }
                        if let [first, last] = &ends[..] {
                            out += &format!("\n  {first} → {last}");
                        }
                    }
                    Row::Blocks(blocks) => {
                        out += &format!("\n  {}", blocks.headline);
                        let bar: String = blocks.cells(50).iter().map(|t| t.mark()).collect();
                        out += &format!("\n  [{bar}]");
                        for (tone, text) in blocks.key() {
                            out += &format!("\n  {} {text}", tone.mark());
                        }
                    }
                }
            }
        }
        out
    }
}

/// The key that picks a section, for the footer: "1-6" on a page of six.
const SECTION_KEYS: [&str; 9] = ["1", "1-2", "1-3", "1-4", "1-5", "1-6", "1-7", "1-8", "1-9"];

/// What Enter and k do to an entry, by what it is, as the footer says it. None: the key does nothing there, so it is
/// not offered. Every page's entries are named `kind:what`, and the kind decides.
fn entry_keys(id: &str, label: &str) -> (Option<&'static str>, Option<&'static str>) {
    // The row ends with its state after the last "·".
    let toggle = if label.rsplit('·').next().map(str::trim) == Some("off") { "Turn on" } else { "Turn off" };
    match id.split_once(':').map(|(kind, _)| kind).unwrap_or_default() {
        "agent" => (Some("Go to"), Some("Stop")),
        "job" => (None, Some("Stop")),
        "work" => (Some("Show"), Some("Delete")),
        "package" => (Some(toggle), Some("Uninstall")),
        "plugin" | "skill" | "agent-type" | "mcp" => (Some(toggle), None),
        "memory" => (None, Some("Forget")),
        "memory-all" => (None, Some("Forget all")),
        // Built in (always on), and /agents' types: there to read.
        "fixed" | "type" => (None, None),
        _ => (Some("Go to"), Some("Stop")),
    }
}

/// Down from a control: to the next control if there is one, otherwise the page scrolls. Focus is never
/// left sitting on a line of text that does nothing when operated.
fn step_down(panel: &mut Panel) {
    let next = panel.step_level(1);
    if next == panel.focus {
        panel.scroll += 1;
    } else {
        panel.focus = next;
    }
}

/// The settings key of the n-th settable row of the view on screen.
fn s_key(panel: &Panel, index: usize) -> String {
    panel.settings().get(index).map(|s| s.key.to_string()).unwrap_or_default()
}

/// Shows the chosen option straight away, so the row does not have to be rebuilt from the file.
fn set_value(panel: &mut Panel, index: usize, text: String) {
    let (tab, sub, period) = (panel.tab, panel.sub, panel.period);
    let Some(view) = panel.tabs.get_mut(tab).and_then(|t| t.views.get_mut(sub)) else { return };
    let at = period.min(view.periods.len().saturating_sub(1));
    let Some(sections) = view.periods.get_mut(at) else { return };
    let mut seen = 0;
    for (_, rows) in sections.iter_mut() {
        for row in rows.iter_mut() {
            if let Row::Set(setting) = row {
                if seen == index {
                    setting.value = text;
                    return;
                }
                seen += 1;
            }
        }
    }
}

/// The mascot's colours: each one readable on a white terminal and a black one.
const LOGO_COLORS: [ratatui::style::Color; 6] = [
    ratatui::style::Color::Cyan,
    ratatui::style::Color::Magenta,
    ratatui::style::Color::Blue,
    ratatui::style::Color::Green,
    ratatui::style::Color::Red,
    ratatui::style::Color::LightBlue,
];

fn a_colour() -> ratatui::style::Color {
    let n = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos() as usize).unwrap_or(0);
    LOGO_COLORS[n % LOGO_COLORS.len()]
}

/// Draws a page and gives back its plain text, line by line, with any selection shown in reverse.
///
/// A full-screen page takes the mouse away from the terminal, so the terminal can no longer select
/// anything on it. The page therefore does its own selecting, the same way the conversation does: the
/// drag marks the cells, and the text comes from what was drawn rather than from the data behind it —
/// what is copied is then exactly what was on screen.
fn render_page(frame: &mut ratatui::Frame, area: ratatui::layout::Rect, lines: Vec<ratatui::text::Line<'static>>, selection: Option<(Spot, Spot)>) -> Vec<String> {
    use ratatui::layout::Position;
    use ratatui::style::{Modifier, Style};
    let drawn: Vec<String> = lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
    frame.render_widget(ratatui::widgets::Paragraph::new(lines), area);
    if let Some((a, b)) = selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) }) {
        for row in a.0..=b.0 {
            if row >= area.height as usize {
                break;
            }
            let from = if row == a.0 { a.1 } else { 0 };
            let to = if row == b.0 { b.1 } else { area.width as usize };
            for x in from..to.min(area.width as usize) {
                if let Some(cell) = frame.buffer_mut().cell_mut(Position::new(area.x + x as u16, area.y + row as u16)) {
                    cell.set_style(Style::default().add_modifier(Modifier::REVERSED));
                }
            }
        }
    }
    drawn
}

/// One row of tabs, the chosen one picked out.
fn tab_bar(names: &[&str], chosen: usize, width: usize, focused: bool) -> ratatui::text::Line<'static> {
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span};
    let mut spans = vec![Span::raw(" ")];
    // Too narrow for the names: just say where we are.
    if names.iter().map(|n| n.chars().count() + 3).sum::<usize>() + 2 > width {
        spans.push(Span::styled(
            format!("{} ({}/{})", names.get(chosen).copied().unwrap_or_default(), chosen + 1, names.len()),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ));
        return Line::from(spans);
    }
    for (i, name) in names.iter().enumerate() {
        // The chosen tab is always marked; it is marked more strongly while the arrows belong to this bar,
        // so there is never a doubt about what Left and Right are about to move.
        let style = if i == chosen && focused {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else if i == chosen {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        spans.push(Span::styled(format!(" {name} "), style));
        spans.push(Span::raw(" "));
    }
    Line::from(spans)
}

/// The rows of the page as drawn, shared by the panel window and the printed `/context`, so the two can
/// never drift apart. `logo` is (width, height, lines already used) when the mascot is taking up the corner.
/// How wide a setting's label is, and so where every value on a settings page starts.
const SET_LABEL: usize = 30;

pub fn body_lines(panel: &Panel, width: usize, roomy: bool, logo: Option<(usize, usize, usize)>) -> Vec<ratatui::text::Line<'static>> {
    body_and_cursor(panel, width, roomy, logo).0
}

/// The body, and where the highlighted row is in it: from its own line to the end of what it shows under itself
/// (an entry's details, a setting's scale). For the last control the end is the end of the page, so being on it
/// shows whatever comes after it, as far as it fits.
fn body_and_cursor(panel: &Panel, width: usize, roomy: bool, logo: Option<(usize, usize, usize)>) -> (Vec<ratatui::text::Line<'static>>, Option<(usize, usize)>) {
    let has_settings = !panel.settings().is_empty();
    let controls = panel.in_body_count();
    // Readings line their values up in one column, as wide as their longest label needs.
    let pair_width = panel
        .current()
        .iter()
        .flat_map(|(_, rows)| rows)
        .filter_map(|r| match r {
            Row::Pair(label, _) => Some(label.chars().count()),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .max(13);
    let mut cursor: Option<(usize, usize)> = None;
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span};
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(Color::DarkGray);
    let mut settable = 0usize;
    let mut body: Vec<Line> = Vec::new();
    for (heading, rows) in panel.current() {
        if roomy {
            body.push(Line::default());
        }
        if !heading.is_empty() {
            body.push(Line::styled(format!(" {heading}"), bold));
        }
        for row in rows {
            let avail = match logo {
                Some((logo_width, logo_height, used)) if body.len() + used < logo_height => width.saturating_sub(logo_width + 3),
                _ => width,
            };
            match row {
                // On a page with settings the readings use the settings' label width, so every value starts in one
                // column; two columns side by side made the eye jump between them.
                Row::Pair(label, value) => {
                    // A setting's line is a space, a two-wide marker and the label, so its value starts at 3 + SET_LABEL.
                    let head = if has_settings { format!("   {label:<SET_LABEL$}") } else { format!("   {label:<pair_width$} ") };
                    let used = head.chars().count();
                    body.push(Line::from(vec![Span::styled(head, dim), Span::raw(clip(&plain(value), avail.saturating_sub(used)))]))
                }
                Row::Note(text) => body.extend(wrap(&plain(text), avail.saturating_sub(4)).into_iter().map(|part| Line::styled(format!("   {part}"), dim))),
                Row::Blocks(blocks) => body.extend(block_lines(blocks, avail)),
                Row::Grid(pairs) => body.extend(grid_lines(pairs, avail)),
                Row::Heatmap(per_day) => body.extend(heatmap_lines(per_day, avail)),
                Row::Series { title, series, ends } => body.extend(series_lines(title, series, ends, avail)),
                Row::Entry { label, detail, .. } => {
                    let here = settable;
                    settable += 1;
                    let on = here == panel.selected && panel.focus.in_body();
                    let marker = if on { "❯ " } else { "  " };
                    let style = if on { Style::default().fg(Color::Black).bg(a_colour()).add_modifier(Modifier::BOLD) } else { Style::default() };
                    let start = body.len();
                    body.push(Line::from(vec![Span::styled(format!(" {marker}"), dim), Span::styled(clip(&plain(label), avail.saturating_sub(4)), style)]));
                    // Only the one you are on explains itself; the rest stay one line each, so a long list
                    // still fits and still reads.
                    if on {
                        for line in detail {
                            // The room each line has, not the room the entry's first line had: below the mascot, the
                            // whole width. Kept from the first line, the details stayed squeezed into half the page.
                            let room = match logo {
                                Some((logo_width, logo_height, used)) if body.len() + used < logo_height => width.saturating_sub(logo_width + 3),
                                _ => width,
                            };
                            body.extend(wrap(&plain(line), room.saturating_sub(6)).into_iter().map(|part| Line::styled(format!("      {part}"), dim)));
                        }
                        cursor = Some((start, body.len()));
                    }
                }
                Row::Set(setting) => {
                    let here = settable;
                    settable += 1;
                    let on = here == panel.selected && panel.focus.in_body();
                    let start = body.len();
                    // The one you are on is a solid bar, the way a list's entry is: coloured text alone was too easy
                    // to lose on a page of thirty rows.
                    let mut spans = vec![Span::styled(if on { " ❯ " } else { "   " }, dim)];
                    if on {
                        spans.push(Span::styled(format!("{:<w$}", setting.label, w = SET_LABEL), Style::default().fg(Color::Black).bg(a_colour()).add_modifier(Modifier::BOLD)));
                    } else {
                        spans.push(Span::raw(format!("{:<w$}", setting.label, w = SET_LABEL)));
                    }
                    spans.push(Span::styled(clip(&plain(&setting.value), avail.saturating_sub(36)), if on { bold } else { Style::default() }));
                    spans.push(Span::styled(if setting.options.is_empty() { "" } else { " ›" }, dim));
                    body.push(Line::from(spans));
                    if on {
                        if let Some(choice) = panel.choosing {
                            body.extend(slider_lines(setting, choice, avail));
                        }
                        cursor = Some((start, body.len()));
                    }
                }
            }
        }
    }
    // On the last control, what comes after it is part of what you are looking at: there is nothing further down to
    // move to, so the page shows the rest of itself as far as it can while the cursor stays in view.
    if let Some((start, _)) = cursor.filter(|_| panel.selected + 1 >= controls) {
        cursor = Some((start, body.len()));
    }
    (body, cursor)
}

/// A setting's choices laid out as a scale with a marker, rather than a list to scroll: the options are
/// ordered (off to max, small window to large), so where a value sits among the others is the useful part.
fn slider_lines(setting: &Setting, choice: usize, width: usize) -> Vec<ratatui::text::Line<'static>> {
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span};
    let dim = Style::default().fg(Color::DarkGray);
    let accent = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    if !setting.help.is_empty() {
        for part in wrap(&setting.help, width.saturating_sub(8)) {
            lines.push(Line::styled(format!("      {part}"), dim));
        }
    }
    let marks: Vec<String> = setting.options.iter().map(|(t, _)| t.split_whitespace().next().unwrap_or(t).to_string()).collect();
    let chosen = marks.get(choice).cloned().unwrap_or_default();
    lines.push(Line::from(vec![Span::styled("      Set to: ", dim), Span::styled(chosen, accent)]));
    // A scale the full width of the page, with the marker where the value sits along it: the useful part
    // of a setting with an order to it is how far along it is, not its place in a list.
    let room = width.saturating_sub(8).max(12);
    let last = marks.len().saturating_sub(1);
    let at = |i: usize| if last == 0 { 0 } else { i * (room - 1) / last };
    let here = at(choice);
    lines.push(Line::styled(format!("      {}▲{}", "─".repeat(here), "─".repeat(room - here - 1)), dim));
    // Labels written under their own position on the scale. Where they would collide the lesser ones are
    // dropped, but the ends and the one in use are always kept so the scale still reads.
    let mut row: Vec<char> = vec![' '; room];
    let mut taken: Vec<(usize, usize)> = Vec::new();
    let mut order: Vec<usize> = vec![choice];
    order.extend([0, last]);
    order.extend(0..marks.len());
    for i in order {
        let Some(mark) = marks.get(i) else { continue };
        let text: Vec<char> = mark.chars().collect();
        let start = at(i).saturating_sub(text.len() / 2).min(room.saturating_sub(text.len()));
        let span = (start, start + text.len());
        if taken.iter().any(|(a, b)| span.0 < *b + 1 && *a < span.1 + 1) {
            continue;
        }
        taken.push(span);
        for (n, c) in text.iter().enumerate() {
            row[start + n] = *c;
        }
    }
    // The chosen label is picked out of the row by splitting it at that label's own span.
    let (cut_a, cut_b) = taken.first().copied().unwrap_or((0, 0));
    let text: String = row.iter().collect();
    lines.push(Line::from(vec![
        Span::raw("      "),
        Span::styled(text.chars().take(cut_a).collect::<String>(), dim),
        Span::styled(text.chars().skip(cut_a).take(cut_b - cut_a).collect::<String>(), accent),
        Span::styled(text.chars().skip(cut_b).collect::<String>(), dim),
    ]));
    lines.push(Line::styled("      ←/→ to adjust · Enter to apply · Esc to cancel", dim));
    lines
}

/// Breaks text into lines no wider than `width`, on spaces.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    // A word longer than a line (a path, a URL) is cut into pieces: left whole, it ran on under the mascot and off the edge.
    let width = width.max(10);
    let words = text.split_whitespace().flat_map(|w| {
        let chars: Vec<char> = w.chars().collect();
        chars.chunks(width).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>()
    });
    for word in words {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// The context window as a grid of cells with a key beside it, so "where did my window go" is one look
/// rather than a column of numbers to add up. Wide terminals put the key to the right of the grid.
fn block_lines(blocks: &Blocks, width: usize) -> Vec<ratatui::text::Line<'static>> {
    use ratatui::style::{Modifier, Style};
    use ratatui::text::{Line, Span};
    let key = blocks.key();
    // Each cell is drawn two columns wide so the grid reads as squares rather than a solid bar.
    let (columns, rows) = if width >= 92 { (25, 4) } else if width >= 56 { (20, 5) } else { (10, 10) };
    let beside = width >= columns * 2 + 42;
    let cells = blocks.cells(columns * rows);
    let mut lines = vec![Line::from(vec![Span::styled(format!("   {}", blocks.headline), Style::default().add_modifier(Modifier::BOLD))])];
    for row in 0..rows {
        let mut spans = vec![Span::raw("   ")];
        for column in 0..columns {
            let tone = cells.get(row * columns + column).copied().unwrap_or(Tone::Free);
            spans.push(Span::styled("■ ", Style::default().fg(tone.color())));
        }
        // The key sits level with the first rows of the grid when there is room for both.
        if beside {
            if let Some((tone, text)) = key.get(row) {
                spans.push(Span::styled("  ■ ", Style::default().fg(tone.color())));
                spans.push(Span::raw(text.clone()));
            }
        }
        lines.push(Line::from(spans));
    }
    // A key longer than the grid is tall carries on under the key column, not back at the margin.
    let rest = if beside { key.len().min(rows) } else { 0 };
    let indent = if beside { " ".repeat(columns * 2 + 3) } else { String::new() };
    for (tone, text) in key.into_iter().skip(rest) {
        lines.push(Line::from(vec![Span::raw(indent.clone()), Span::styled("  ■ ", Style::default().fg(tone.color())), Span::raw(text)]));
    }
    lines
}

/// Five shades for a density, lightest first: the key under the heatmap spells them out.
const SHADES: [char; 5] = ['·', '░', '▒', '▓', '█'];

fn shade(value: u64, peak: u64) -> char {
    if value == 0 || peak == 0 {
        return SHADES[0];
    }
    // Quarters of the peak, so one enormous day cannot wash the rest out to nothing.
    let step = ((value as f64 / peak as f64) * 4.0).ceil() as usize;
    SHADES[step.clamp(1, 4)]
}

/// A calendar of days, weeks running down and months across, as a contribution graph does. Days with
/// nothing on them keep their place, which is the point: the gaps are as informative as the marks.
fn heatmap_lines(per_day: &std::collections::BTreeMap<i64, u64>, width: usize) -> Vec<ratatui::text::Line<'static>> {
    use ratatui::style::{Color, Style};
    use ratatui::text::{Line, Span};
    let dim = Style::default().fg(Color::DarkGray);
    let mark = Style::default().fg(Color::Cyan);
    let Some((first, last)) = per_day.keys().next().zip(per_day.keys().next_back()) else {
        return vec![Line::styled("   Nothing recorded yet.", dim)];
    };
    let peak = per_day.values().copied().max().unwrap_or(0);
    // 1970-01-01 was a Thursday, so this lands Monday at the top of each column.
    let weekday = |d: i64| (d + 3).rem_euclid(7) as usize;
    let start = first - weekday(*first) as i64;
    let weeks = (((last - start) / 7) + 1).max(1) as usize;
    let room = width.saturating_sub(8).max(10);
    let weeks = weeks.min(room);
    let start = last - (weeks as i64 * 7) + 1 + (6 - weekday(*last)) as i64;
    let mut lines = Vec::new();
    // Month names above the week they begin in.
    // The first column always says which month it is, and every change of month after it is marked.
    // Keying off "the week containing the 1st" alone left a short history with no month on the axis at all.
    const MONTHS: [&str; 13] = ["", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month_of = |w: usize| crate::util::civil((start + w as i64 * 7) * 86_400).1 as usize;
    let mut header: Vec<char> = Vec::new();
    for w in 0..weeks {
        if w > 0 && month_of(w) == month_of(w - 1) {
            continue;
        }
        // A name is written where its month begins, nudged right if the previous one is still there.
        // A month or two slightly out of place reads better than a month missing from the axis.
        let at = header.len().max(w);
        if at >= weeks {
            continue;
        }
        header.resize(at, ' ');
        header.extend(MONTHS[month_of(w)].chars());
    }
    lines.push(Line::styled(format!("      {}", header.iter().collect::<String>()), dim));
    for row in 0..7 {
        let label = match row {
            0 => "Mon ",
            2 => "Wed ",
            4 => "Fri ",
            6 => "Sun ",
            _ => "    ",
        };
        let mut spans = vec![Span::styled(format!("  {label}"), dim)];
        let cells: String = (0..weeks).map(|w| shade(per_day.get(&(start + w as i64 * 7 + row)).copied().unwrap_or(0), peak)).collect();
        spans.push(Span::styled(cells, mark));
        lines.push(Line::from(spans));
    }
    let key: String = SHADES.iter().skip(1).collect();
    lines.push(Line::from(vec![
        Span::styled("      Less ", dim),
        Span::styled(key, mark),
        Span::styled(" More", dim),
    ]));
    lines
}

/// Colours for the model series, in the order the models are listed.
const SERIES_COLORS: [ratatui::style::Color; 5] = [
    ratatui::style::Color::Cyan,
    ratatui::style::Color::Green,
    ratatui::style::Color::Yellow,
    ratatui::style::Color::Magenta,
    ratatui::style::Color::Blue,
];

/// A line chart of several models over the same days: a scale down the left, one coloured line each,
/// the dates under it and a key below that.
fn series_lines(title: &str, series: &[(String, Vec<u64>)], ends: &[String], width: usize) -> Vec<ratatui::text::Line<'static>> {
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span};
    const HEIGHT: usize = 8;
    let dim = Style::default().fg(Color::DarkGray);
    let peak = series.iter().flat_map(|(_, p)| p.iter()).copied().max().unwrap_or(0);
    if peak == 0 {
        return vec![Line::styled("   Nothing recorded yet.", dim)];
    }
    let at_row = |row: usize| peak * (HEIGHT - row) as u64 / HEIGHT as u64;
    let gutter = (0..=HEIGHT).map(|r| crate::util::short(at_row(r)).chars().count()).max().unwrap_or(4);
    let room = width.saturating_sub(gutter + 7).clamp(10, 120);
    // The days are fitted to the columns either way: squeezed when there are more days than columns —
    // each column keeping the busiest day it covers, so a spike is never averaged away — and stretched
    // when there are fewer, so a short period still uses the whole chart instead of a corner of it.
    let fit = |points: &[u64]| -> Vec<u64> {
        if points.is_empty() {
            return vec![0; room];
        }
        if points.len() >= room {
            return (0..room)
                .map(|c| {
                    let (from, to) = (c * points.len() / room, ((c + 1) * points.len() / room).max(c * points.len() / room + 1));
                    points[from..to.min(points.len())].iter().copied().max().unwrap_or(0)
                })
                .collect();
        }
        (0..room).map(|c| points[c * points.len() / room]).collect()
    };
    // Each cell remembers which series drew it, so the lines keep their colours where they cross.
    let mut grid: Vec<Vec<Option<(char, usize)>>> = vec![vec![None; room]; HEIGHT + 1];
    for (i, (_, points)) in series.iter().enumerate() {
        let points = fit(points);
        let row_of = |v: u64| HEIGHT - ((v as f64 / peak as f64) * HEIGHT as f64).round() as usize;
        let mut previous: Option<usize> = None;
        for (x, value) in points.iter().enumerate().take(room) {
            let y = row_of(*value).min(HEIGHT);
            // The climb or fall between two days, so the line is continuous rather than a row of dots.
            if let Some(p) = previous {
                for y in p.min(y)..=p.max(y) {
                    grid[y][x].get_or_insert(('│', i));
                }
            }
            grid[y][x] = Some(('─', i));
            previous = Some(y);
        }
    }
    let mut lines = vec![Line::styled(format!("   {title}"), Style::default().add_modifier(Modifier::BOLD))];
    for (row, cells) in grid.iter().enumerate() {
        let mut spans = vec![
            Span::styled(format!("   {:>gutter$} ", crate::util::short(at_row(row))), dim),
            Span::styled(if row == HEIGHT { "└" } else { "┤" }, dim),
        ];
        for cell in cells {
            match cell {
                Some((c, i)) => spans.push(Span::styled(c.to_string(), Style::default().fg(SERIES_COLORS[i % SERIES_COLORS.len()]))),
                None if row == HEIGHT => spans.push(Span::styled("─", dim)),
                None => spans.push(Span::raw(" ")),
            }
        }
        lines.push(Line::from(spans));
    }
    if let [first, last] = ends {
        let pad = room.saturating_sub(first.chars().count() + last.chars().count());
        lines.push(Line::styled(format!("   {:>gutter$}  {first}{}{last}", "", " ".repeat(pad)), dim));
    }
    // The key, on as many lines as it takes. It was one line however many names there were, so a long name
    // pushed the later ones off the edge and left their lines on the chart with nothing to say whose they were.
    let mut spans = vec![Span::raw("   ")];
    let mut used = 3;
    for (i, (model, _)) in series.iter().enumerate() {
        let name = clip(&plain(model), width.saturating_sub(5).max(8));
        let need = 2 + name.chars().count();
        if used > 3 && used + 3 + need > width {
            lines.push(Line::from(std::mem::replace(&mut spans, vec![Span::raw("   ")])));
            used = 3;
        }
        if used > 3 {
            spans.push(Span::styled(" · ", dim));
            used += 3;
        }
        spans.push(Span::styled("● ", Style::default().fg(SERIES_COLORS[i % SERIES_COLORS.len()])));
        spans.push(Span::raw(name));
        used += need;
    }
    lines.push(Line::from(spans));
    lines
}

/// Facts two to a line, so a page of them reads as a table rather than a long column.
fn grid_lines(pairs: &[(String, String)], width: usize) -> Vec<ratatui::text::Line<'static>> {
    use ratatui::style::{Color, Style};
    use ratatui::text::{Line, Span};
    let dim = Style::default().fg(Color::DarkGray);
    let room = width.saturating_sub(4);
    let value_room = pairs.iter().map(|(_, v)| v.chars().count()).max().unwrap_or(0);
    // A label gets twenty columns, or what its value leaves when that is more, and never more than half the
    // line: a model's name is the label on the Models page, and one left to run on pushed every figure off
    // the right edge, where the only way to read them was a wider terminal.
    let label_cap = room.saturating_sub(value_room + 5).clamp(20, (room / 2).max(20));
    let label_room = pairs.iter().map(|(l, _)| l.chars().count()).max().unwrap_or(0).min(label_cap) + 2;
    // Two columns only when both fit whole. Squeezing them in and cutting the ends with an ellipsis
    // loses the numbers, which are the only reason the page exists.
    let wanted = label_room + value_room + 3;
    let columns = if room >= wanted * 2 { 2 } else { 1 };
    let cell = room / columns;
    // A page narrower than its own labels has no room left for values; that is a cramped page, not a crash.
    let value_cell = cell.saturating_sub(label_room);
    let mut lines = Vec::new();
    for row in pairs.chunks(columns) {
        let mut spans = vec![Span::raw("   ")];
        for (label, value) in row {
            spans.push(Span::styled(format!("{:<label_room$}", format!("{}:", clip(label, label_room - 2))), dim));
            spans.push(Span::raw(format!("{:<value_cell$}", clip(value, value_cell))));
        }
        lines.push(Line::from(spans));
    }
    lines
}

pub enum Row {
    Pair(&'static str, String),
    Note(String),
    /// A setting the panel can change.
    Set(Setting),
    /// Facts side by side, two to a line.
    Grid(Vec<(String, String)>),
    /// A year of days as a calendar of densities, like a contribution graph.
    Heatmap(std::collections::BTreeMap<i64, u64>),
    /// One line per model over the same run of days, with the ends labelled.
    Series { title: String, series: Vec<(String, Vec<u64>)>, ends: Vec<String> },
    /// The context window drawn as a grid, one cell per hundredth, with a legend.
    Blocks(Blocks),
    /// One of a list you move through with the arrows: a job, an agent, anything there may be many of.
    ///
    /// A list, not a row of pages. Pages across the top work for a handful of fixed things and fall apart
    /// the moment there can be hundreds: the row runs off the screen and the ones past the edge cannot be
    /// reached at all. Moving down a column always works, however long it is, and only the one you are on
    /// needs to show its detail.
    Entry {
        /// What picking it means, for whoever opened the page: `job:7`, `agent:…`.
        id: String,
        label: String,
        /// Shown under it while it is the one selected.
        detail: Vec<String>,
    },
}

/// What a slice of the context window is, which decides its colour and its place in the key.
#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    System,
    Tools,
    Messages,
    Free,
    Buffer,
}

impl Tone {
    /// The same slice without colour, for copied or piped output.
    fn mark(self) -> char {
        match self {
            Tone::System => 'S',
            Tone::Tools => 'T',
            Tone::Messages => 'M',
            Tone::Free => '·',
            Tone::Buffer => 'c',
        }
    }

    fn color(self) -> ratatui::style::Color {
        use ratatui::style::Color;
        match self {
            Tone::System => Color::Cyan,
            Tone::Tools => Color::Blue,
            Tone::Messages => Color::Green,
            Tone::Free => Color::DarkGray,
            Tone::Buffer => Color::Yellow,
        }
    }
}

pub struct Slice {
    pub label: String,
    pub tokens: u64,
    pub tone: Tone,
}

/// The context window as a picture: every cell is a hundredth of what the model can hold.
pub struct Blocks {
    pub headline: String,
    pub window: u64,
    pub slices: Vec<Slice>,
}

impl Blocks {
    /// One cell per hundredth of the window, each slice taking as many as it has earned. A slice with
    /// anything in it gets at least one cell, so a small but real part never disappears entirely.
    fn cells(&self, total: usize) -> Vec<Tone> {
        let mut out = Vec::with_capacity(total);
        if self.window == 0 {
            return out;
        }
        for slice in &self.slices {
            let exact = slice.tokens as f64 / self.window as f64 * total as f64;
            let want = if slice.tokens > 0 { exact.round().max(1.0) as usize } else { 0 };
            for _ in 0..want.min(total.saturating_sub(out.len())) {
                out.push(slice.tone);
            }
        }
        while out.len() < total {
            out.push(Tone::Free);
        }
        out.truncate(total);
        out
    }

    fn key(&self) -> Vec<(Tone, String)> {
        self.slices
            .iter()
            .filter(|s| s.tokens > 0 || s.tone == Tone::Free)
            .map(|s| {
                let share = if self.window == 0 { 0.0 } else { s.tokens as f64 / self.window as f64 * 100.0 };
                (s.tone, format!("{:<18}{:>8}  {:>5.1}%", s.label, crate::util::short(s.tokens), share))
            })
            .collect()
    }
}

pub enum Action {
    Stay,
    Close,
    Open(String),
    /// Stop what this view is about, whatever kind of thing it is.
    Kill(String),
}

impl Dialog {
    pub fn new(cwd: &Path, query: &str, all: bool) -> Self {
        let project = project_of(cwd);
        Self {
            entries: entries(Some(&project)),
            project,
            branch: crate::plugins::context::git_branch(cwd),
            all: all || !query.is_empty(),
            query: query.into(),
            rows: 1,
            ..Default::default()
        }
    }

    pub fn keeping(mut self, current: &str) -> Self {
        self.current = Some(current.into());
        self
    }

    pub fn panel(panel: Panel) -> Self {
        Self { panel: Some(panel), logo_color: a_colour(), ..Default::default() }
    }

    pub fn rename(title: String) -> Self {
        Self { editing: Some(title), rename_only: true, ..Default::default() }
    }

    fn matches(&self) -> Vec<&Entry> {
        let mut found = search(&self.entries, &self.query);
        if !self.all {
            found.retain(|e| e.local && (!self.branch_only || e.branch == self.branch));
        } else if !self.query.is_empty() {
            found.sort_by_key(|e| !e.local);
        }
        found
    }

    pub fn draw(&mut self, frame: &mut ratatui::Frame) {
        use ratatui::style::{Color, Modifier, Style};
        use ratatui::text::{Line, Span};
        use ratatui::widgets::Paragraph;
        let area = frame.area();
        self.area = area;
        let (height, width) = (area.height as usize, area.width as usize);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let accent = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
        let dim = Style::default().fg(Color::DarkGray);
        let rule = Line::styled("─".repeat(width), dim);
        // Where the page has to be for the highlighted row to show, written back once the page is drawn.
        let mut follow = None;
        let page = if let Some(panel) = &self.panel {
            let logo = crate::tui::SMALL_LOGO;
            let logo_width = logo[0].chars().count();
            // The mascot sits top right when there is room, and the first rows give way to it.
            // A page with a chart on it gives the chart the whole width: the mascot is decoration, and a
            // calendar or an axis squeezed into what is left of the line reads badly.
            let wide = panel.current().iter().flat_map(|(_, rows)| rows).any(|r| matches!(r, Row::Heatmap(_) | Row::Series { .. }));
            let show_logo = width >= logo_width + 60 && height >= 16 && !wide;
            let tabbed = panel.tabs.len() > 1;
            let roomy = height >= 20;
            let mut lines = Vec::new();
            // The tabs are the heading when there are tabs; repeating the panel's name above them wastes
            // the one line a short terminal can least spare.
            if tabbed {
                lines.push(tab_bar(&panel.tabs.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), panel.tab, width, panel.focus == Focus::Tabs));
            } else {
                lines.push(Line::styled(format!(" {}", panel.title), accent));
            }
            // With the mascot in the corner the rule would run into it, so it waits until the picture ends.
            if !show_logo {
                lines.push(rule.clone());
            }
            if let Some(tab) = panel.tabs.get(panel.tab) {
                if tab.views.len() > 1 {
                    lines.push(tab_bar(&tab.views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), panel.sub, width, panel.focus == Focus::Views));
                }
            }
            if panel.periodic() {
                let names: Vec<&str> = crate::stats::PERIODS.iter().map(|(n, _)| *n).collect();
                lines.push(tab_bar(&names, panel.period, width, panel.focus == Focus::Dates));
            }
            let (body, cursor) = body_and_cursor(panel, width, roomy, if show_logo { Some((logo_width, logo.len(), lines.len())) } else { None });
            // The footer: the keys, always, and a notice on a line of its own above them. A notice used to take the keys'
            // place, so a page that opened with one (/plugins) never said what its keys did.
            let foot = if panel.notice.is_empty() { 1 } else { 2 };
            let room = height.saturating_sub(lines.len() + 1 + foot);
            // The highlighted row is always on screen, and what it shows under itself as far as that fits: the page
            // follows it up and down, and nothing — the wheel, Page Down — can scroll it away.
            let mut top = panel.scroll;
            if let Some((start, end)) = cursor.filter(|_| room > 0) {
                if end > top + room {
                    top = end - room;
                }
                // Its own line wins over what is under it, with the line above it (often its heading) when it can.
                if start < top || start >= top + room {
                    top = start.saturating_sub(1);
                }
            }
            follow = Some(top);
            let scroll = top.min(body.len().saturating_sub(room.max(1)));
            lines.extend(body.into_iter().skip(scroll).take(room));
            lines.truncate(height.saturating_sub(1 + foot));
            lines.resize(height.saturating_sub(1 + foot), Line::default());
            lines.push(rule.clone());
            // The footer says what the arrows do *here*, because that changes with the level.
            let mut keys: Vec<(&str, &str)> = Vec::new();
            let has_settings = !panel.settings().is_empty();
            match panel.focus {
                Focus::Options => {
                    keys.push(("←→", "Adjust"));
                    keys.push(("Enter", "Apply"));
                    keys.push(("Esc", "Cancel"));
                }
                Focus::Body => {
                    let listed = !panel.entries().is_empty();
                    // What Enter and k do to the row under the cursor, in its words; a key that does nothing there is
                    // not offered.
                    let (enter, kill) = if panel.read_only { (None, None) } else { panel.picked().map(|id| entry_keys(&id, panel.picked_label())).unwrap_or((None, None)) };
                    if let Some(said) = enter {
                        keys.push(("Enter", said));
                    }
                    if let Some(said) = kill {
                        keys.push(("k", said));
                    } else if !listed && panel.tabs.get(panel.tab).and_then(|t| t.views.get(panel.sub)).is_some_and(|v| v.kills.is_some()) {
                        keys.push(("k", "Stop"));
                    }
                    keys.push(("↑↓", if has_settings || listed { "Move" } else { "Scroll" }));
                    if has_settings {
                        keys.push(("→", "Change"));
                    } else if listed && panel.tabs.get(panel.tab).is_some_and(|t| t.views.len() > 1) {
                        keys.push(("←→", "View"));
                    }
                    if panel.in_body_count() > 5 {
                        keys.push(("PgUp/PgDn", "5 rows"));
                    }
                    keys.push(("Tab", "Top bar"));
                }
                Focus::Tabs => {
                    if tabbed {
                        keys.push(("←→", "Section"));
                    }
                    keys.push(("↑↓", if panel.has_controls_below_tabs() { "Down" } else { "Scroll" }));
                    if panel.has_controls_below_tabs() {
                        keys.push(("Tab", "List"));
                    }
                }
                Focus::Views => {
                    keys.push(("←→", "View"));
                    keys.push(("↑↓", "Move"));
                    if panel.tabs.get(panel.tab).and_then(|t| t.views.get(panel.sub)).is_some_and(|v| v.kills.is_some()) {
                        keys.push(("k", "Stop"));
                    }
                }
                Focus::Dates => {
                    keys.push(("←→", "Period"));
                    keys.push(("↑↓", "Move"));
                }
            }
            if panel.focus != Focus::Options && tabbed {
                keys.push((SECTION_KEYS[panel.tabs.len().min(9) - 1], "Section"));
            }
            if panel.focus != Focus::Options {
                keys.push(("y", "Copy"));
            }
            if panel.focus != Focus::Options {
                if panel.tabs.get(panel.tab).is_some_and(|t| t.views.len() > 1) && panel.focus != Focus::Views {
                    keys.push(("[ ]", "View"));
                }
                if panel.periodic() && panel.focus != Focus::Dates {
                    keys.push(("r", "Dates"));
                }
                keys.push(("Esc", "Close"));
            }
            if !panel.notice.is_empty() {
                lines.push(Line::styled(format!(" {}", panel.notice), Style::default().fg(Color::Green)));
            }
            lines.push(hints(&fit_hints(keys, width)));
            let drawn = render_page(frame, area, lines, self.selection);
            if show_logo {
                // A different colour each time it is opened: the mascot has no job but to be looked at.
                let picture: Vec<Line> = logo.iter().map(|l| Line::styled(*l, Style::default().fg(self.logo_color))).collect();
                let place = ratatui::layout::Rect { x: area.x + (width - logo_width - 2) as u16, y: area.y, width: logo_width as u16, height: logo.len() as u16 };
                frame.render_widget(Paragraph::new(picture), place);
            }
            Some(drawn)
        } else {
            None
        };
        if let (Some(top), Some(panel)) = (follow, self.panel.as_mut()) {
            panel.scroll = top;
        }
        if let Some(drawn) = page {
            self.drawn = drawn;
            return;
        }
        // Title, meta and a blank line per entry; tight terminals drop the blank line, then the meta.
        let per = if height < 12 { 1 } else if height < 22 { 2 } else { 3 };
        let foot = if width < 78 || height < 14 { 1 } else { 2 };
        // Header, search, rule above the list, rule above the footer.
        self.rows = (height.saturating_sub(4 + foot) / per).max(1);
        let found = self.matches();

        if self.rename_only {
            let name = self.editing.clone().unwrap_or_default();
            let lines = vec![
                Line::styled(" Rename session", accent),
                rule.clone(),
                Line::from(vec![Span::styled(" ✎ ", accent), Span::raw(format!("{name}▏"))]),
                Line::default(),
                hints(&[("Enter", "Save"), ("Ctrl+U", "Clear"), ("Esc", "Cancel")]),
            ];
            self.drawn = render_page(frame, area, lines, self.selection);
            return;
        }

        // Scope as three tabs, so the state of Ctrl+A and Ctrl+B is always visible.
        let tab = |label: String, on: bool| Span::styled(format!(" {label} "), if on { Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD) } else { dim });
        let name = self.project.file_name().unwrap_or(self.project.as_os_str()).to_string_lossy().into_owned();
        let mut head = vec![Span::styled(" Resume ", bold), Span::raw(" "), tab(plain(&name), !self.all && !self.branch_only)];
        if let Some(b) = self.branch.as_ref().filter(|_| width >= 60) {
            head.push(tab(format!("⎇ {}", plain(b)), self.branch_only));
        }
        head.push(tab("All projects".into(), self.all));
        let count = format!("{} {} ", found.len(), if found.len() == 1 { "conversation" } else { "conversations" });
        let used: usize = head.iter().map(|s| s.content.chars().count()).sum();
        head.push(Span::raw(" ".repeat(width.saturating_sub(used + count.chars().count()))));
        head.push(Span::styled(count, dim));

        let search = match &self.editing {
            Some(name) => Line::from(vec![Span::styled(" ✎ Rename ▸ ", accent), Span::raw(format!("{name}▏"))]),
            None if self.query.is_empty() => Line::from(vec![Span::styled(" ⌕ ", dim), Span::styled("Type to search…", dim)]),
            None => Line::from(vec![Span::styled(" ⌕ ", accent), Span::raw(format!("{}▏", self.query))]),
        };
        let mut lines = vec![Line::from(head), search, rule.clone()];

        let selected = found.get(self.selected);
        if let Some(entry) = selected.filter(|_| self.preview) {
            lines.push(Line::styled(clip(&format!(" {}", plain(&entry.title)), width), accent));
            lines.push(Line::styled(clip(&format!(" {}  ·  {}", entry.id, ago(entry.when)), width), dim));
            lines.push(Line::default());
            for line in entry.preview.lines().filter(|s| !s.trim().is_empty()).take(height.saturating_sub(9)) {
                lines.push(Line::raw(clip(&format!(" {}", plain(line)), width)));
            }
        } else if found.is_empty() {
            lines.push(Line::default());
            lines.push(Line::styled(if self.all { " No matches." } else { " No sessions in this project yet." }, bold));
            lines.push(Line::styled(if self.all { " Edit the search, or press Esc." } else { " Press Ctrl+A to look in all projects." }, dim));
        } else {
            let first = (self.selected + 1).saturating_sub(self.rows);
            for (i, entry) in found.iter().enumerate().skip(first).take(self.rows) {
                let active = i == self.selected;
                let bar = if active { Span::styled(" ▌", Style::default().fg(Color::Cyan)) } else { Span::raw("  ") };
                let title = clip(&format!(" {}", plain(&entry.title)), width.saturating_sub(2));
                let title_style = if active { Style::default().add_modifier(Modifier::BOLD).bg(Color::Indexed(236)) } else { Style::default() };
                lines.push(Line::from(vec![bar.clone(), Span::styled(pad(&title, width.saturating_sub(2)), title_style)]));
                if per > 1 {
                    let mut meta = vec![bar.clone(), Span::styled(format!(" {}", ago(entry.when)), dim)];
                    if let Some(b) = &entry.branch {
                        meta.push(Span::styled(format!("  ⎇ {}", plain(b)), Style::default().fg(Color::Green)));
                    }
                    if self.all {
                        meta.push(Span::styled(format!("  {}", plain(&short_place(&entry.place))), Style::default().fg(Color::Blue)));
                    }
                    lines.push(Line::from(meta));
                }
                if per > 2 {
                    lines.push(Line::default());
                }
            }
        }
        lines.truncate(height.saturating_sub(foot + 1));
        lines.resize(height.saturating_sub(foot + 1), Line::default());
        lines.push(rule);
        if let Some((_, name)) = &self.confirm_delete {
            lines.push(Line::styled(clip(&format!(" Delete “{}”?  Ctrl+D again to confirm, any other key cancels", plain(name)), width), Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)));
        } else if !self.notice.is_empty() {
            lines.push(Line::styled(clip(&format!(" {}", self.notice), width), Style::default().fg(Color::Yellow)));
        } else if self.editing.is_some() {
            lines.push(hints(&[("Enter", "Save"), ("Ctrl+U", "Clear"), ("Esc", "Cancel")]));
        } else if foot == 1 {
            lines.push(hints(&[("↑↓", ""), ("Enter", "Open"), ("^A", "Scope"), ("^D", "Delete"), ("Esc", "")]));
        } else {
            lines.push(hints(&[("↑↓", "Select"), ("Enter", "Resume"), ("^P", "Preview"), ("^R", "Rename"), ("^D", "Delete")]));
        }
        if foot == 2 {
            let position = if found.is_empty() { String::new() } else { format!("{}/{}", self.selected + 1, found.len()) };
            let mut line = hints(&[("^A", "All/Project"), ("^B", "Branch"), ("Esc", "Close")]);
            let used: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
            line.spans.push(Span::raw(" ".repeat(width.saturating_sub(used + position.chars().count() + 1))));
            line.spans.push(Span::styled(position, dim));
            lines.push(line);
        }
        self.drawn = render_page(frame, area, lines, self.selection);
    }

    /// The mouse on an open page: the wheel scrolls, and a drag selects and copies.
    ///
    /// Copying is on the button coming up, as it is in the conversation — what the mouse selects is on the
    /// clipboard without a key to press afterwards.
    pub fn mouse(&mut self, m: event::MouseEvent) -> Action {
        use event::{MouseButton, MouseEventKind};
        let spot = |d: &Self, x: u16, y: u16| -> Spot {
            let row = y.saturating_sub(d.area.y) as usize;
            let col = x.saturating_sub(d.area.x) as usize;
            (row.min(d.drawn.len().saturating_sub(1)), col)
        };
        match m.kind {
            MouseEventKind::ScrollUp => self.scroll_by(-3),
            MouseEventKind::ScrollDown => self.scroll_by(3),
            MouseEventKind::Down(MouseButton::Left) => {
                let at = spot(self, m.column, m.row);
                self.selection = Some((at, at));
                self.dragging = true;
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging => {
                // Past the bottom or top edge the page follows, so a selection can run longer than the screen.
                if m.row <= self.area.y {
                    self.scroll_by(-1);
                } else if m.row + 1 >= self.area.y + self.area.height {
                    self.scroll_by(1);
                }
                let at = spot(self, m.column, m.row);
                if let Some(sel) = self.selection.as_mut() {
                    sel.1 = at;
                }
            }
            MouseEventKind::Up(MouseButton::Left) if self.dragging => {
                self.dragging = false;
                let text = self.selected_text();
                if text.trim().is_empty() {
                    // A click, not a drag: nothing to copy, and the marks go away.
                    self.selection = None;
                } else {
                    crate::tui::copy(&text);
                    let n = text.lines().count();
                    let said = if n == 1 { "Copied.".to_string() } else { format!("Copied {n} lines.") };
                    match &mut self.panel {
                        Some(panel) => panel.notice = said,
                        None => self.notice = said,
                    }
                }
            }
            _ => {}
        }
        Action::Stay
    }

    /// The marked text, row by row, from what was drawn.
    fn selected_text(&self) -> String {
        let Some((a, b)) = self.selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) }) else {
            return String::new();
        };
        let mut out = String::new();
        for row in a.0..=b.0.min(self.drawn.len().saturating_sub(1)) {
            let chars: Vec<char> = self.drawn[row].chars().collect();
            let from = if row == a.0 { a.1 } else { 0 };
            let to = if row == b.0 { b.1 } else { chars.len() };
            if from < chars.len() {
                out.extend(&chars[from.min(chars.len())..to.min(chars.len())]);
            }
            if row < b.0 {
                out.push('\n');
            }
        }
        out.trim_end().to_string()
    }

    /// The wheel, wherever it lands: the panel's body, or the list.
    fn scroll_by(&mut self, by: isize) {
        if let Some(panel) = &mut self.panel {
            panel.scroll = (panel.scroll as isize + by).max(0) as usize;
            return;
        }
        let most = self.matches().len().saturating_sub(1);
        self.selected = (self.selected as isize + by).clamp(0, most as isize) as usize;
    }

    /// Says something on the page without closing it.
    pub fn notice(&mut self, said: &str) {
        match &mut self.panel {
            Some(panel) => panel.notice = said.to_string(),
            None => self.notice = said.to_string(),
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(name) = &mut self.editing {
            name.push_str(&plain(text));
        } else {
            self.query.push_str(&plain(text));
            self.selected = 0;
        }
    }

    /// Keys for the tabbed panel, as a menu with levels rather than one flat set of shortcuts.
    ///
    /// The arrows always act on whatever has focus: the tab bar across the top, the rows under it, or the
    /// options of the row that is open. Right steps in, left steps back out, and Enter applies. That way
    /// the same four keys reach everything, and left can never throw you to another tab while you are
    /// trying to change a value — which is what happens when the arrows mean two things at once.
    fn panel_key(&mut self, key: event::KeyEvent, ctrl: bool) -> Action {
        let Some(panel) = &mut self.panel else { return Action::Stay };
        panel.notice.clear();
        // A deletion that was asked about is kept only by the same key pressed again.
        if !matches!(key.code, KeyCode::Char('k') | KeyCode::Char('d')) {
            panel.confirm = None;
        }
        let settings = panel.in_body_count();
        let subs = panel.tabs.get(panel.tab).map(|t| t.views.len()).unwrap_or(1);
        let go_to_tab = |panel: &mut Panel, want: usize| {
            panel.tab = want % panel.tabs.len().max(1);
            panel.sub = 0;
            panel.selected = 0;
            panel.scroll = 0;
            panel.choosing = None;
        };
        // Shortcuts that work at any level: they name what they do, so they cannot be ambiguous.
        match key.code {
            KeyCode::Char('c') if ctrl => return Action::Close,
            // A panel of numbers is worth nothing if they cannot be pasted into a message or an issue. The
            // mouse copies what it selects (see `mouse`); these copy the whole page at once. Ctrl+S is XOFF in
            // a terminal that still has flow control on, where it never reaches us at all, so plain `y` too.
            KeyCode::Char('s') if ctrl => {
                crate::tui::copy(&panel.text());
                panel.notice = "This page copied to the clipboard.".into();
                return Action::Stay;
            }
            // Stop what is being looked at. On the row of pages, because that is where you pick which one.
            // Ctrl-D as well as `k`: `k` matches `y` for copy, and Ctrl-D is what the session list already
            // uses for "get rid of this one", so neither is a new idea to learn.
            KeyCode::Char('k') | KeyCode::Char('d') if panel.focus == Focus::Views || panel.focus == Focus::Body => {
                // The one under the cursor, when the page is a list of them.
                if panel.focus == Focus::Body && !panel.entries().is_empty() {
                    let (enter, kill) = panel.picked().map(|id| entry_keys(&id, panel.picked_label())).unwrap_or((None, None));
                    if panel.read_only || kill.is_none() {
                        panel.notice = match enter {
                            Some(said) if !panel.read_only => format!("k does nothing here; Enter: {}.", said.to_lowercase()),
                            _ => "Nothing here to stop.".into(),
                        };
                        return Action::Stay;
                    }
                    return match panel.picked() {
                        // Deleting a work folder cannot be undone, so it is asked once and done on the second press.
                        Some(id) if ["work:", "package:", "memory:", "memory-all:"].iter().any(|p| id.starts_with(p)) && panel.confirm.as_deref() != Some(id.as_str()) => {
                            let what = id.split_once(':').map(|(_, w)| w).unwrap_or_default();
                            panel.notice = if id.starts_with("memory-all:") {
                                "k again forgets everything, in the apps too; any other key keeps it.".into()
                            } else if id.starts_with("memory:") {
                                "k again forgets it, in the apps too; any other key keeps it.".into()
                            } else {
                                format!("k again {} {what}; any other key keeps it.", if id.starts_with("package:") { "uninstalls" } else { "deletes" })
                            };
                            panel.confirm = Some(id);
                            Action::Stay
                        }
                        Some(id) => {
                            panel.confirm = None;
                            Action::Kill(id)
                        }
                        None => Action::Stay,
                    };
                }
                match panel.tabs.get(panel.tab).and_then(|t| t.views.get(panel.sub)).and_then(|v| v.kills.clone()) {
                    Some(what) => return Action::Kill(what),
                    None => {
                        panel.notice = "Nothing here to stop.".into();
                        return Action::Stay;
                    }
                }
            }
            KeyCode::Char('y') if panel.focus != Focus::Options => {
                crate::tui::copy(&panel.text());
                panel.notice = "This page copied to the clipboard.".into();
                return Action::Stay;
            }
            // Enter on an agent's page goes to it, the way picking a session resumes it. Only from the row of
            // pages: in the body Enter belongs to the setting under the cursor.
            // Only when this view actually opens something. /stats, /config and the rest have views too, and
            // swallowing Enter there took away the key that steps down into the page.
            KeyCode::Enter if panel.focus == Focus::Views && panel.tabs.get(panel.tab).and_then(|t| t.views.get(panel.sub)).is_some_and(|v| v.opens.is_some()) => {
                let what = panel.tabs[panel.tab].views[panel.sub].opens.clone().unwrap_or_default();
                return Action::Open(what);
            }
            KeyCode::Char('q') if panel.focus != Focus::Options => return Action::Close,
            // Tab goes between the bar at the top and the list, from wherever you are: no walking up row by row.
            KeyCode::Tab | KeyCode::BackTab if panel.focus != Focus::Options => {
                panel.focus = if panel.focus == Focus::Tabs { panel.deepest() } else { Focus::Tabs };
                return Action::Stay;
            }
            // A section by its number, straight into its list.
            KeyCode::Char(c @ '1'..='9') if panel.focus != Focus::Options => {
                let want = c as usize - '1' as usize;
                if want < panel.tabs.len() {
                    go_to_tab(panel, want);
                    panel.focus = panel.deepest();
                }
                return Action::Stay;
            }
            KeyCode::Char('[') if panel.focus != Focus::Options => {
                panel.sub = (panel.sub + subs.saturating_sub(1)) % subs.max(1);
                panel.selected = 0;
                return Action::Stay;
            }
            KeyCode::Char(']') if panel.focus != Focus::Options => {
                panel.sub = (panel.sub + 1) % subs.max(1);
                panel.selected = 0;
                return Action::Stay;
            }
            KeyCode::Char('r') if panel.focus != Focus::Options && panel.periodic() => {
                panel.period = (panel.period + 1) % crate::stats::PERIODS.len();
                return Action::Stay;
            }
            _ => {}
        }
        match panel.focus {
            // The options of one setting. The arrows move along its scale; nothing is written until Enter.
            Focus::Options => {
                let choice = panel.choosing.unwrap_or(0);
                let options = panel.settings().get(panel.selected).map(|s| s.options.len()).unwrap_or(0);
                match key.code {
                    KeyCode::Left | KeyCode::Up => panel.choosing = Some(choice.saturating_sub(1)),
                    KeyCode::Right | KeyCode::Down => panel.choosing = Some((choice + 1).min(options.saturating_sub(1))),
                    KeyCode::Home => panel.choosing = Some(0),
                    KeyCode::End => panel.choosing = Some(options.saturating_sub(1)),
                    KeyCode::Esc => {
                        panel.choosing = None;
                        panel.focus = Focus::Body;
                    }
                    KeyCode::Enter => {
                        let chosen = panel
                            .settings()
                            .get(panel.selected)
                            .and_then(|s| s.options.get(choice).cloned())
                            .map(|(text, value)| (s_key(panel, panel.selected), text, value));
                        if let Some((key_name, text, value)) = chosen {
                            match crate::config::Settings::save_user(&key_name, value) {
                                Ok(()) => {
                                    set_value(panel, panel.selected, text);
                                    panel.notice = "Saved to your settings. New chats pick it up.".into();
                                }
                                Err(reason) => panel.notice = reason,
                            }
                        }
                        panel.choosing = None;
                        panel.focus = Focus::Body;
                    }
                    _ => {}
                }
            }
            // The settings rows. This level only exists where there are settings to land on.
            Focus::Body => match key.code {
                KeyCode::Esc => return Action::Close,
                KeyCode::Up if panel.selected == 0 => panel.focus = panel.step_level(-1),
                KeyCode::Up => panel.selected -= 1,
                // The cursor only ever rests on something to operate, so past the last one it stays where it is. Being
                // on the last one already shows what follows it (see `body_and_cursor`).
                KeyCode::Down => panel.selected = (panel.selected + 1).min(settings.saturating_sub(1)),
                KeyCode::PageUp => panel.selected = panel.selected.saturating_sub(5),
                KeyCode::PageDown => panel.selected = (panel.selected + 5).min(settings.saturating_sub(1)),
                KeyCode::Home => panel.selected = 0,
                KeyCode::End => panel.selected = settings.saturating_sub(1),
                // A list with views (Work's This session / This project / All projects): the arrows across pick the view
                // from where you are, as they do on its row — the list has no other use for them.
                KeyCode::Left | KeyCode::Right if subs > 1 && !panel.entries().is_empty() && panel.settings().is_empty() => {
                    panel.sub = if key.code == KeyCode::Right { (panel.sub + 1) % subs } else { (panel.sub + subs - 1) % subs };
                    panel.selected = 0;
                    panel.scroll = 0;
                    if panel.entries().is_empty() {
                        // Nothing to stand on in that view: the cursor goes to the views row, still in reach.
                        panel.focus = Focus::Views;
                    }
                }
                KeyCode::Left => panel.focus = panel.step_level(-1),
                // Enter on an entry means "take me to this one", which is what the page was opened for.
                KeyCode::Enter if !panel.entries().is_empty() => {
                    if let Some(id) = panel.picked().filter(|_| !panel.read_only) {
                        if entry_keys(&id, panel.picked_label()).0.is_some() {
                            return Action::Open(id);
                        }
                    }
                }
                KeyCode::Right | KeyCode::Enter => {
                    if panel.settings().get(panel.selected).is_some_and(|s| !s.options.is_empty()) {
                        // Opens on whatever is set now, so stepping in and straight out changes nothing.
                        let at = panel.settings().get(panel.selected).and_then(|s| s.options.iter().position(|(t, _)| *t == s.value)).unwrap_or(0);
                        panel.choosing = Some(at);
                        panel.focus = Focus::Options;
                    }
                }
                _ => {}
            },
            // The Overview/Models row: left and right pick one, down goes to the next control.
            Focus::Views => match key.code {
                KeyCode::Esc => return Action::Close,
                KeyCode::Right => {
                    panel.sub = (panel.sub + 1) % subs.max(1);
                    panel.selected = 0;
                    panel.scroll = 0;
                }
                KeyCode::Left => {
                    panel.sub = (panel.sub + subs.saturating_sub(1)) % subs.max(1);
                    panel.selected = 0;
                    panel.scroll = 0;
                }
                KeyCode::Up => panel.focus = panel.step_level(-1),
                KeyCode::Down | KeyCode::Enter => step_down(panel),
                KeyCode::PageUp => panel.scroll = panel.scroll.saturating_sub(10),
                KeyCode::PageDown => panel.scroll += 10,
                _ => {}
            },
            // The date range. The same keys, one row lower.
            Focus::Dates => match key.code {
                KeyCode::Esc => return Action::Close,
                KeyCode::Right => panel.period = (panel.period + 1) % crate::stats::PERIODS.len(),
                KeyCode::Left => panel.period = (panel.period + crate::stats::PERIODS.len() - 1) % crate::stats::PERIODS.len(),
                KeyCode::Up => panel.focus = panel.step_level(-1),
                KeyCode::Down | KeyCode::Enter => step_down(panel),
                KeyCode::PageUp => panel.scroll = panel.scroll.saturating_sub(10),
                KeyCode::PageDown => panel.scroll += 10,
                _ => {}
            },
            // The tab bar. Left and right change page; down goes to the next control, if there is one.
            Focus::Tabs => match key.code {
                KeyCode::Esc => return Action::Close,
                KeyCode::Right => go_to_tab(panel, panel.tab + 1),
                KeyCode::Left => go_to_tab(panel, panel.tab + panel.tabs.len().saturating_sub(1)),
                KeyCode::Down | KeyCode::Enter => step_down(panel),
                KeyCode::Up => panel.scroll = panel.scroll.saturating_sub(1),
                KeyCode::PageUp => panel.scroll = panel.scroll.saturating_sub(10),
                KeyCode::PageDown => panel.scroll += 10,
                _ => {}
            },
        }
        Action::Stay
    }

    pub fn key(&mut self, key: event::KeyEvent) -> Action {
        self.notice.clear();
        // A key moves or changes what is on the page, so marks over the old text would be over the wrong text.
        self.selection = None;
        self.dragging = false;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.panel.is_some() {
            return self.panel_key(key, ctrl);
        }
        if let Some((id, _)) = self.confirm_delete.take() {
            if ctrl && key.code == KeyCode::Char('d') {
                match crate::session::delete(&id) {
                    Ok(()) => {
                        self.entries.retain(|e| e.id != id);
                        self.notice = "Deleted.".into();
                    }
                    Err(reason) => self.notice = reason,
                }
                self.selected = self.selected.min(self.matches().len().saturating_sub(1));
            }
            return Action::Stay;
        }
        if let Some(name) = &mut self.editing {
            match key.code {
                KeyCode::Esc if self.rename_only => return Action::Close,
                KeyCode::Char('c') if ctrl && self.rename_only => return Action::Close,
                KeyCode::Esc => self.editing = None,
                KeyCode::Char('c') if ctrl => self.editing = None,
                KeyCode::Char('u') if ctrl => name.clear(),
                KeyCode::Char(c) if !ctrl && !c.is_control() => name.push(c),
                KeyCode::Backspace => { name.pop(); }
                KeyCode::Enter => {
                    let name = self.editing.take().unwrap();
                    if self.rename_only {
                        return Action::Open(name);
                    }
                    if name.trim() == "--reset" {
                        self.notice = "Use /rename --reset inside the session.".into();
                        self.editing = Some(name);
                        return Action::Stay;
                    }
                    if let Some(e) = self.matches().get(self.selected) {
                        let id = e.id.clone();
                        match crate::session::rename(&id, &name) {
                            Ok(()) => {
                                crate::app_chats::rename(&id, name.trim());
                                self.entries.iter_mut().find(|e| e.id == id).unwrap().title = name.trim().into();
                                self.query.clear();
                                self.selected = self.matches().iter().position(|e| e.id == id).unwrap_or(0);
                            }
                            Err(reason) => {
                                self.notice = reason;
                                self.editing = Some(name);
                            }
                        }
                    }
                }
                _ => {}
            }
            return Action::Stay;
        }
        match key.code {
            KeyCode::Esc => return Action::Close,
            KeyCode::Char('c') if ctrl => return Action::Close,
            KeyCode::Char('a') if ctrl => {
                self.all = !self.all;
                self.branch_only = false;
                self.selected = 0;
            }
            KeyCode::Char('b') if ctrl => {
                if self.branch.is_some() {
                    self.branch_only = !self.branch_only;
                    self.all = false;
                    self.selected = 0;
                } else {
                    self.notice = "No current Git branch".into();
                }
            }
            KeyCode::Char(' ') if self.query.is_empty() => self.preview = !self.preview,
            KeyCode::Char('p') if ctrl => self.preview = !self.preview,
            KeyCode::Char('d') if ctrl => {
                if let Some(e) = self.matches().get(self.selected) {
                    if e.id.starts_with("app:") {
                        self.notice = "Delete app chats in the Blablador app.".into();
                    } else if self.current.as_deref() == Some(e.id.as_str()) {
                        self.notice = "This is the open session; /new first.".into();
                    } else {
                        self.confirm_delete = Some((e.id.clone(), e.title.clone()));
                    }
                }
            }
            KeyCode::Char('r') if ctrl => {
                if let Some(e) = self.matches().get(self.selected) {
                    if e.id.starts_with("app:") {
                        self.notice = "Resume this app chat first, then use /rename.".into();
                    } else {
                        self.editing = Some(e.title.clone());
                    }
                }
            }
            KeyCode::Enter => {
                if let Some(e) = self.matches().get(self.selected) {
                    return Action::Open(e.id.clone());
                }
            }
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected += 1,
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(self.rows),
            KeyCode::PageDown => self.selected += self.rows,
            KeyCode::Backspace => { self.query.pop(); self.selected = 0; }
            KeyCode::Char(c) if !ctrl && !c.is_control() => { self.query.push(c); self.selected = 0; }
            _ => {}
        }
        self.selected = self.selected.min(self.matches().len().saturating_sub(1));
        Action::Stay
    }
}

/// `Key Label · Key Label`: the key in bold, its action dim.
/// The footer's keys, fewest first to go when the line is too narrow: a footer cut at the edge lost exactly the hint for
/// the key you needed (Work's `[ ]` view switch at 80 columns).
fn fit_hints<'a>(mut keys: Vec<(&'a str, &'a str)>, width: usize) -> Vec<(&'a str, &'a str)> {
    let wide = |keys: &[(&str, &str)]| -> usize { 1 + keys.iter().map(|(k, l)| k.chars().count() + 1 + l.chars().count() + 5).sum::<usize>() };
    for least in ["Copy", "5 rows", "Section", "Dates", "View", "Top bar", "List", "Scroll", "Down", "Move", "Back"] {
        if wide(&keys) <= width {
            break;
        }
        // `[ ]` is the second way to switch views; ←→ stays when it is there.
        if least == "View" && !keys.iter().any(|(k, l)| *k == "←→" && *l == "View") {
            continue;
        }
        if let Some(i) = keys.iter().position(|(k, l)| *l == least && !(least == "View" && *k == "←→")) {
            keys.remove(i);
        }
    }
    keys
}

fn hints(items: &[(&str, &str)]) -> ratatui::text::Line<'static> {
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span};
    let mut spans = vec![Span::raw(" ")];
    for (i, (key, label)) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  ·  ", Style::default().fg(Color::DarkGray)));
        }
        spans.push(Span::styled(key.to_string(), Style::default().add_modifier(Modifier::BOLD)));
        if !label.is_empty() {
            spans.push(Span::styled(format!(" {label}"), Style::default().fg(Color::DarkGray)));
        }
    }
    Line::from(spans)
}

fn pad(text: &str, width: usize) -> String {
    let n = text.chars().count();
    if n >= width { text.into() } else { format!("{text}{}", " ".repeat(width - n)) }
}

fn clip(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.into();
    }
    text.chars().take(width.saturating_sub(1)).chain(['…']).collect()
}

/// `~/code/app` instead of `/Users/me/code/app`.
fn short_place(place: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && place.starts_with(&home) => format!("~{}", &place[home.len()..]),
        _ => place.into(),
    }
}

fn plain(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

pub fn pick(cwd: &Path, query: &str, all: bool) -> Option<String> {
    let mut dialog = Dialog::new(cwd, query, all);
    let mut term = ratatui::try_init().ok()?;
    let result = loop {
        if term.draw(|frame| dialog.draw(frame)).is_err() { break None; }
        match event::read() {
            Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => match dialog.key(key) {
                Action::Open(id) => break Some(id),
                // The startup picker shows no running jobs, so there is nothing here to stop.
                Action::Kill(_) => {}
                Action::Close => break None,
                Action::Stay => {}
            },
            Ok(Event::Paste(text)) => dialog.paste(&text),
            Err(_) => break None,
            _ => {}
        }
    };
    ratatui::restore();
    result
}

/// For the search_chats tool: the best matches with a line of what was said around the first word found.
pub fn found_text(query: &str) -> String {
    let all = entries(None);
    // Every word first; when nothing has them all, any of them.
    let mut found: Vec<&Entry> = search(&all, query);
    if found.is_empty() {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).filter(|w| w.len() > 2).collect();
        found = all.iter().filter(|e| words.iter().any(|w| e.title.to_lowercase().contains(w) || e.text.contains(w))).collect();
    }
    if found.is_empty() {
        return format!("No earlier conversation mentions \"{query}\".");
    }
    let first = query.split_whitespace().next().unwrap_or_default().to_lowercase();
    let mut out = String::new();
    for e in found.iter().take(8) {
        let snippet = e.text.find(&first).map(|at| {
            let start = e.text[..at].char_indices().rev().nth(80).map_or(0, |(i, _)| i);
            e.text[start..].chars().take(220).collect::<String>().replace('\n', " ")
        });
        out += &format!("- {} ({}, {}): {}\n", e.id, ago(e.when), if e.place.is_empty() { "?" } else { &e.place }, e.title);
        if let Some(s) = snippet {
            out += &format!("  …{s}…\n");
        }
    }
    out + "\nThe user can carry one on with /resume <id> here, or bla -r <id> in its folder."
}

#[cfg(test)]
mod tests {
    use super::*;
    use event::KeyEvent;

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn plain(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn demo_panel() -> Panel {
        let setting = |key: &'static str, value: &str| {
            Row::Set(Setting {
                key,
                label: key,
                value: value.into(),
                options: vec![("on".into(), serde_json::json!(true)), ("off".into(), serde_json::json!(false))],
                help: String::new(),
            })
        };
        Panel::tabbed("bla", vec![
            Tab::new("Status", vec![("Session".into(), vec![Row::Pair("ID", "abc".into())])]),
            Tab::new("Config", vec![("Conversation".into(), vec![setting("autoCompact", "on"), setting("other", "off")])]),
            Tab {
                name: "Stats".into(),
                views: vec![
                    View { name: "Overview".into(), periods: vec![
                        vec![("All".into(), vec![Row::Pair("Requests", "9".into())])],
                        vec![("Week".into(), vec![Row::Pair("Requests", "2".into())])],
                        vec![("Month".into(), vec![Row::Pair("Requests", "5".into())])],
                    ], opens: None, kills: None},
                    View::plain(vec![("Models".into(), vec![Row::Note("m".into())])]),
                ],
            },
        ])
    }

    #[test]
    fn a_command_opens_its_own_tab() {
        assert_eq!(demo_panel().at("config").tab, 1);
        assert_eq!(demo_panel().at("stats").tab, 2);
        // An unknown name leaves the panel where it was rather than failing.
        assert_eq!(demo_panel().at("nonsense").tab, 0);
    }

    #[test]
    fn the_arrows_move_between_pages_and_wrap_and_numbers_and_tab_jump() {
        let mut d = Dialog::panel(demo_panel());
        d.key(plain(KeyCode::Right));
        assert_eq!(d.panel.as_ref().unwrap().tab, 1);
        d.key(plain(KeyCode::Right));
        d.key(plain(KeyCode::Right));
        assert_eq!(d.panel.as_ref().unwrap().tab, 0, "past the last tab comes the first");
        d.key(plain(KeyCode::Left));
        assert_eq!(d.panel.as_ref().unwrap().tab, 2, "and back again the other way");
        // A number goes to that page and straight into what it has to operate.
        d.key(plain(KeyCode::Char('2')));
        let panel = d.panel.as_ref().unwrap();
        assert_eq!((panel.tab, panel.focus), (1, Focus::Body));
        // Tab goes to the bar at the top from anywhere, and back down again.
        d.key(plain(KeyCode::Down));
        d.key(plain(KeyCode::Tab));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Tabs);
        d.key(plain(KeyCode::Tab));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Body);
        // A page with nothing to operate is entered at its bar.
        d.key(plain(KeyCode::Char('1')));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Tabs);
    }

    /// Down steps into the page, up at the top steps back out, right opens a row and left backs out of it:
    /// the four arrows reach every level without ever meaning two things at once.
    #[test]
    fn the_arrows_walk_in_and_out_of_the_menu() {
        let mut d = Dialog::panel(demo_panel().at("config"));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Tabs);
        d.key(plain(KeyCode::Down));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Body);
        d.key(plain(KeyCode::Down));
        assert_eq!(d.panel.as_ref().unwrap().selected, 1);
        d.key(plain(KeyCode::Up));
        d.key(plain(KeyCode::Up));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Tabs, "up past the first row leaves the page");
        d.key(plain(KeyCode::Down));
        d.key(plain(KeyCode::Right));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Options);
        d.key(plain(KeyCode::Esc));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Body, "Esc backs out one level, not all the way");
        d.key(plain(KeyCode::Left));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Tabs);
    }

    /// The bug this replaced: left and right switched tabs while a value was being changed, so the panel
    /// jumped away mid-edit and nothing could be set.
    #[test]
    fn adjusting_a_value_never_changes_tab() {
        let mut d = Dialog::panel(demo_panel().at("config"));
        d.key(plain(KeyCode::Down));
        d.key(plain(KeyCode::Right));
        for _ in 0..6 {
            d.key(plain(KeyCode::Right));
            d.key(plain(KeyCode::Left));
        }
        let panel = d.panel.as_ref().unwrap();
        assert_eq!(panel.tab, 1, "still on Config");
        assert_eq!(panel.focus, Focus::Options);
    }

    /// The bug: on a page whose only controls were the sub-tab and date rows, Down did nothing visible,
    /// because those rows were not part of the menu at all — only the letter keys reached them.
    #[test]
    fn down_walks_through_the_sub_tab_and_date_rows() {
        let mut d = Dialog::panel(demo_panel().at("stats"));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Tabs);
        d.key(plain(KeyCode::Down));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Views, "Overview/Models is a level of its own");
        d.key(plain(KeyCode::Down));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Dates, "and so is the date range");
        d.key(plain(KeyCode::Right));
        assert_eq!(d.panel.as_ref().unwrap().period, 1, "right picks the next period");
        assert!(d.panel.as_ref().unwrap().text().contains("Week"));
        // Stats has no settings, so there is nothing below the dates to focus: the page scrolls instead.
        d.key(plain(KeyCode::Down));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Dates);
        assert_eq!(d.panel.as_ref().unwrap().scroll, 1);
        d.key(plain(KeyCode::Up));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Views, "and up retraces the same steps");
    }

    /// Focus belongs on things that can be operated. A page of readings has only its tab bar, so Down
    /// scrolls rather than lighting up a line of text that does nothing when pressed.
    #[test]
    fn focus_never_rests_on_a_row_that_is_not_a_control() {
        let mut d = Dialog::panel(demo_panel());
        assert!(!d.panel.as_ref().unwrap().has_controls_below_tabs());
        d.key(plain(KeyCode::Down));
        let panel = d.panel.as_ref().unwrap();
        assert_eq!(panel.focus, Focus::Tabs, "still on the only control the page has");
        assert_eq!(panel.scroll, 1, "and the page moved instead");
    }

    #[test]
    fn a_page_of_settings_does_put_focus_on_them() {
        let mut d = Dialog::panel(demo_panel().at("config"));
        assert!(d.panel.as_ref().unwrap().has_controls_below_tabs());
        d.key(plain(KeyCode::Down));
        assert_eq!(d.panel.as_ref().unwrap().focus, Focus::Body);
        // Past the last setting the cursor stays on it: it never wraps, and never rests on a line it cannot change.
        d.key(plain(KeyCode::Down));
        d.key(plain(KeyCode::Down));
        let panel = d.panel.as_ref().unwrap();
        assert_eq!(panel.selected, 1, "two settings, so it stops at the second");
        assert_eq!(panel.focus, Focus::Body);
    }

    #[test]
    fn autocompact_style_shortcuts_open_a_setting_directly() {
        let panel = demo_panel().editing("autoCompact");
        assert_eq!(panel.tab, 1);
        assert_eq!(panel.selected, 0);
        assert_eq!(panel.focus, Focus::Options, "the scale is already showing");
        assert_eq!(panel.choosing, Some(0), "and opens on what is set now");
        // A key that is nowhere leaves the panel as it was rather than guessing.
        assert_eq!(demo_panel().editing("nothingLikeThis").focus, Focus::Tabs);
    }

    #[test]
    fn the_date_range_only_cycles_where_there_is_more_than_one() {
        let mut d = Dialog::panel(demo_panel().at("stats"));
        assert!(d.panel.as_ref().unwrap().periodic());
        d.key(plain(KeyCode::Char('r')));
        assert_eq!(d.panel.as_ref().unwrap().period, 1);
        assert!(d.panel.as_ref().unwrap().text().contains("Week"));
        // The second view has one period, so r must not pretend to do anything.
        d.key(plain(KeyCode::Char(']')));
        assert!(!d.panel.as_ref().unwrap().periodic());
        d.key(plain(KeyCode::Char('r')));
        assert!(d.panel.as_ref().unwrap().text().contains("Models"));
    }

    /// Each list says what its keys do on the row you are on: a plugin that is on says Enter turns it off, a built-in one
    /// offers nothing, and a notice is a line of its own, never in place of the keys.
    #[test]
    fn the_footer_says_what_enter_and_k_do_on_this_row() {
        let rows = vec![
            Row::Entry { id: "plugin:web".into(), label: "web  searches  ·  on".into(), detail: vec![] },
            Row::Entry { id: "plugin:voice".into(), label: "voice  speaks  ·  off".into(), detail: vec![] },
            Row::Entry { id: "fixed:openai".into(), label: "openai  the model  ·  always on".into(), detail: vec![] },
        ];
        let mut panel = Panel::tabbed("Plugins", vec![Tab::new("Plugins", vec![(String::new(), rows)]), Tab::new("Hooks", vec![])]);
        panel.notice = "Changes here apply to new chats.".into();
        let mut d = Dialog::panel(panel);
        let footer = |d: &mut Dialog| -> String {
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 20)).unwrap();
            terminal.draw(|f| d.draw(f)).unwrap();
            let b = terminal.backend().buffer().clone();
            (18..20).map(|y| (0..120).map(|x| b[(x, y)].symbol().to_string()).collect::<String>()).collect::<Vec<_>>().join("\n")
        };
        let first = footer(&mut d);
        assert!(first.contains("Changes here apply") && first.contains("Esc Close"), "the notice and the keys:\n{first}");
        d.key(plain(KeyCode::Down));
        let on = footer(&mut d);
        assert!(on.contains("Enter Turn off") && !on.contains("Go to") && !on.contains("k Stop"), "{on}");
        d.key(plain(KeyCode::Down));
        assert!(footer(&mut d).contains("Enter Turn on"));
        d.key(plain(KeyCode::Down));
        let fixed = footer(&mut d);
        assert!(!fixed.contains("Enter") && !fixed.contains("k "), "a built-in one offers neither:\n{fixed}");
        assert!(matches!(d.key(plain(KeyCode::Enter)), Action::Stay), "and Enter on it does nothing");
    }

    /// A word longer than the line is cut, so nothing runs off the edge or under the mascot.
    #[test]
    fn a_long_path_is_wrapped_too() {
        let lines = wrap("in /private/tmp/claude-501/s/181871684098/scratchpad/live-team-view/home/work/team/x", 20);
        assert!(lines.iter().all(|l| l.chars().count() <= 20), "{lines:?}");
        assert_eq!(lines.concat().replace(' ', ""), "in/private/tmp/claude-501/s/181871684098/scratchpad/live-team-view/home/work/team/x");
    }

    /// In a list whose tab has views (Work: This session / This project / All projects), ← and → pick the view from the list
    /// itself; a view with nothing in it leaves the cursor on the views row, still in reach.
    #[test]
    fn the_arrows_across_a_list_switch_its_view() {
        let entry = |id: &str| Row::Entry { id: id.into(), label: id.into(), detail: vec![] };
        let view = |name: &str, rows: Vec<Row>| View { name: name.into(), periods: vec![vec![(String::new(), rows)]], opens: None, kills: None };
        let tab = Tab { name: "Work".into(), views: vec![view("This session", vec![entry("work:a")]), view("All", vec![entry("work:a"), entry("work:b")]), view("Empty", vec![Row::Note("nothing".into())])] };
        let mut d = Dialog::panel(Panel::tabbed("Jobs", vec![Tab::new("All", vec![]), tab]));
        d.key(plain(KeyCode::Char('2')));
        assert_eq!((d.panel.as_ref().unwrap().sub, d.panel.as_ref().unwrap().focus), (0, Focus::Body));
        d.key(plain(KeyCode::Right));
        assert_eq!((d.panel.as_ref().unwrap().sub, d.panel.as_ref().unwrap().focus), (1, Focus::Body), "the next view, still in the list");
        d.key(plain(KeyCode::Right));
        assert_eq!((d.panel.as_ref().unwrap().sub, d.panel.as_ref().unwrap().focus), (2, Focus::Views), "nothing to stand on: the views row");
        d.key(plain(KeyCode::Left));
        assert_eq!(d.panel.as_ref().unwrap().sub, 1, "and back from there");
    }

    #[test]
    fn a_setting_needs_enter_twice_so_arrowing_past_it_changes_nothing() {
        let home = crate::util::test_home();
        std::fs::create_dir_all(&home).unwrap();
        let mut d = Dialog::panel(demo_panel().at("config"));
        d.key(plain(KeyCode::Down));
        d.key(plain(KeyCode::Down));
        assert_eq!(d.panel.as_ref().unwrap().selected, 1, "moving the highlight writes nothing");
        assert!(d.panel.as_ref().unwrap().choosing.is_none());
        d.key(plain(KeyCode::Up));
        d.key(plain(KeyCode::Enter));
        // Opens on what is already set, so stepping in and out again is a no-op rather than a surprise.
        assert_eq!(d.panel.as_ref().unwrap().choosing, Some(0));
        d.key(plain(KeyCode::Esc));
        assert!(d.panel.as_ref().unwrap().choosing.is_none(), "Esc backs out of the list, not the panel");
    }

    #[test]
    fn choosing_an_option_writes_it_and_shows_it() {
        let home = crate::util::test_home();
        std::fs::create_dir_all(&home).unwrap();
        let mut d = Dialog::panel(demo_panel().at("config"));
        d.key(plain(KeyCode::Down));
        d.key(plain(KeyCode::Right));
        d.key(plain(KeyCode::Right));
        d.key(plain(KeyCode::Enter));
        let panel = d.panel.as_ref().unwrap();
        assert_eq!(panel.settings()[0].value, "off", "the row shows the new value at once");
        assert!(panel.notice.contains("Saved"), "and says where it went: {}", panel.notice);
        let written: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(crate::config::user_settings_path()).unwrap()).unwrap();
        assert_eq!(written["autoCompact"], serde_json::json!(false));
    }

    #[test]
    fn esc_closes_a_panel_that_is_not_choosing_anything() {
        let mut d = Dialog::panel(demo_panel());
        assert!(matches!(d.key(plain(KeyCode::Esc)), Action::Close));
    }

    /// Draws every page at sizes from a cramped terminal to a wide one. The point is that nothing panics
    /// on a slice or a subtraction: a page of numbers must never be the thing that takes the session down.
    #[test]
    fn every_page_draws_at_any_size() {
        for (w, h) in [(20u16, 6u16), (40, 10), (80, 24), (200, 60)] {
            for tab in 0..3 {
                let mut panel = demo_panel();
                panel.tab = tab;
                // A chart, a meter and a long value, which are the rows that do arithmetic on the width.
                panel.tabs[0].views[0].periods[0].push((
                    "Drawn".into(),
                    vec![
                        Row::Heatmap((0..90).map(|i| (20_000 + i, (i as u64 * 37) % 500)).collect()),
                        Row::Series { title: "Tokens a day".into(), series: vec![("m".into(), (0..90).map(|i| (i * 11 % 400) as u64).collect())], ends: vec!["Jan 1".into(), "Mar 31".into()] },
                        Row::Note("x".repeat(400)),
                        Row::Pair("Long", "y".repeat(400)),
                    ],
                ));
                let mut d = Dialog::panel(panel);
                d.key(plain(KeyCode::Enter));
                let backend = ratatui::backend::TestBackend::new(w, h);
                let mut terminal = ratatui::Terminal::new(backend).unwrap();
                terminal.draw(|frame| d.draw(frame)).unwrap();
            }
        }
    }

    fn text_of(lines: &[ratatui::text::Line<'static>]) -> String {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    /// The scale, the axis and the key are what make a chart readable rather than a row of blocks.
    #[test]
    fn the_model_chart_has_a_scale_an_axis_and_a_key() {
        let series = vec![("alias-fast".to_string(), vec![0, 50, 100]), ("alias-huge".to_string(), vec![100, 0, 0])];
        let ends = vec!["Jul 20".to_string(), "Dec 14".to_string()];
        let drawn = text_of(&series_lines("Tokens a day", &series, &ends, 100));
        assert!(drawn.contains("Tokens a day"));
        assert!(drawn.contains("100"), "the peak is labelled: {drawn}");
        assert!(drawn.contains('┤') && drawn.contains('└'), "axis is drawn: {drawn}");
        assert!(drawn.contains("Jul 20") && drawn.contains("Dec 14"), "both ends are dated: {drawn}");
        assert!(drawn.contains("● alias-fast") && drawn.contains("● alias-huge"), "key names each model: {drawn}");
    }

    /// The key was one line however many names it held, so a long name pushed the later ones off the edge of
    /// the screen and left their lines on the chart with nothing to say whose they were.
    #[test]
    fn the_chart_key_names_every_model_on_as_many_lines_as_it_takes() {
        let long = [
            "01 - GPT-OSS-120b - an open model released by OpenAI in August 2025",
            "02 - Qwen3 235B A22B Instruct 2507 - the largest Qwen3 mixture of experts model hosted at JSC",
            "03 - Llama 3.3 70B Instruct - Meta's multilingual instruction tuned model",
        ];
        let series: Vec<(String, Vec<u64>)> = long.iter().map(|m| (m.to_string(), vec![1, 5, 3])).collect();
        for width in [100, 60, 36] {
            let drawn = text_of(&series_lines("t", &series, &[], width));
            let key: Vec<&str> = drawn.lines().filter(|l| l.contains('●')).collect();
            assert_eq!(key.len(), 3, "a long name takes a line to itself at {width}: {drawn}");
            for (line, name) in key.iter().zip(long) {
                assert!(line.chars().count() <= width, "a key line is wider than {width}: {line:?}");
                assert!(line.contains(&name[..12]), "the name starts where it should at {width}: {line:?}");
            }
        }
        // Short names share a line, as they did.
        let short: Vec<(String, Vec<u64>)> = ["a", "b", "c"].iter().map(|m| (m.to_string(), vec![1, 5, 3])).collect();
        let drawn = text_of(&series_lines("t", &short, &[], 60));
        assert_eq!(drawn.lines().filter(|l| l.contains('●')).count(), 1, "{drawn}");
        assert!(drawn.contains("● a · ● b · ● c"), "{drawn}");
    }

    /// A model's name is the label on the Models page. A label was written whole however long it was, so it
    /// pushed the figures beside it off the right edge, and below a certain width the subtraction under it
    /// went negative and took the session down.
    #[test]
    fn a_long_label_in_a_grid_is_cut_and_the_figures_beside_it_stay_on_screen() {
        let pairs: Vec<(String, String)> = [
            "01 - GPT-OSS-120b - an open model released by OpenAI in August 2025",
            "02 - Qwen3 235B A22B Instruct 2507 - the largest Qwen3 mixture of experts model hosted at JSC",
            "Phi 4",
        ]
        .iter()
        .map(|m| (m.to_string(), "42% · in 1.5m · out 34.8k".to_string()))
        .collect();
        for width in [120, 80, 60, 40] {
            let drawn = text_of(&grid_lines(&pairs, width));
            for line in drawn.lines() {
                assert!(line.chars().count() <= width, "a line is wider than {width}: {line:?}");
                assert!(line.contains("42% · in"), "the figures are on screen at {width}: {line:?}");
            }
            assert_eq!(drawn.lines().count(), 3, "one model a line: {drawn}");
        }
        // Room to spare: the name is whole.
        assert!(text_of(&grid_lines(&pairs, 200)).contains(&pairs[0].0[..67]));
        // Narrower than the labels themselves is cramped, not fatal.
        for width in 0..30 {
            let _ = grid_lines(&pairs, width);
        }
        // And short labels still sit two to a line when both fit whole.
        let facts: Vec<(String, String)> = [("Sessions", "52"), ("Requests", "97")].iter().map(|(l, v)| (l.to_string(), v.to_string())).collect();
        assert_eq!(grid_lines(&facts, 100).len(), 1);
    }

    #[test]
    fn a_short_period_still_fills_the_chart() {
        // Three days across a wide terminal must stretch, not huddle in the left corner.
        let series = vec![("m".to_string(), vec![1, 9, 4])];
        let drawn = text_of(&series_lines("t", &series, &[], 100));
        let widest = drawn.lines().map(|l| l.chars().count()).max().unwrap_or(0);
        assert!(widest > 80, "the chart should reach across the page, got {widest}");
    }

    #[test]
    fn the_calendar_names_every_weekday_row_it_labels() {
        // A week reads top to bottom Monday to Sunday; Sunday was missing its label.
        let day = 20_000i64;
        let per_day: std::collections::BTreeMap<i64, u64> = (0..40).map(|i| (day + i, (i as u64 % 5) * 10)).collect();
        let drawn = text_of(&heatmap_lines(&per_day, 100));
        for name in ["Mon", "Wed", "Fri", "Sun"] {
            assert!(drawn.contains(name), "{name} is missing: {drawn}");
        }
        assert!(drawn.contains("Less") && drawn.contains("More"), "the density key is there: {drawn}");
    }

    #[test]
    fn an_empty_calendar_and_chart_say_so_rather_than_panicking() {
        assert!(text_of(&heatmap_lines(&Default::default(), 80)).contains("Nothing recorded"));
        assert!(text_of(&series_lines("t", &[("m".into(), vec![0, 0])], &[], 80)).contains("Nothing recorded"));
    }

    /// Deleting work cannot be undone: the first k asks, the second deletes, and any other key in between keeps it.
    #[test]
    fn a_work_folder_is_deleted_only_on_the_second_k() {
        let entry = |id: &str| Row::Entry { id: id.into(), label: id.into(), detail: Vec::new() };
        let page = || {
            let mut p = Panel::simple("Jobs", vec![(String::new(), vec![entry("work:/w/team/1"), entry("job:3")])]);
            p.focus = Focus::Body;
            p
        };
        let mut d = Dialog::panel(page());
        assert!(matches!(d.key(KeyCode::Char('k').into()), Action::Stay));
        assert!(d.panel.as_ref().unwrap().notice.contains("k again deletes /w/team/1"));
        assert!(matches!(d.key(KeyCode::Char('k').into()), Action::Kill(id) if id == "work:/w/team/1"));
        let mut d = Dialog::panel(page());
        d.key(KeyCode::Char('k').into());
        d.key(KeyCode::Down.into());
        d.key(KeyCode::Up.into());
        assert!(matches!(d.key(KeyCode::Char('k').into()), Action::Stay), "moving away and back asks again");
        // A job is stopped on the first press, as before.
        let mut d = Dialog::panel(page());
        d.key(KeyCode::Down.into());
        assert!(matches!(d.key(KeyCode::Char('k').into()), Action::Kill(id) if id == "job:3"));
    }

    #[test]
    fn an_empty_chart_says_so_instead_of_dividing_by_zero() {
        let mut panel = demo_panel();
        panel.tabs[0].views[0].periods[0] = vec![("Quiet".into(), vec![Row::Heatmap([(20_000i64, 0u64)].into_iter().collect())])];
        let mut d = Dialog::panel(panel);
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| d.draw(frame)).unwrap();
    }

    #[test]
    fn scopes_search_preview_and_cancel() {
        let entry = |id: &str, local: bool, branch: Option<&str>| Entry {
            id: id.into(), local, branch: branch.map(String::from), title: "Shared title".into(),
            place: String::new(), text: "two words".into(), when: 0.0, preview: "Two Words".into(),
        };
        let mut dialog = Dialog {
            entries: vec![entry("other", false, Some("main")), entry("legacy", true, None), entry("here", true, Some("main"))],
            branch: Some("main".into()),
            ..Default::default()
        };
        assert_eq!(dialog.matches().len(), 2);
        dialog.key(ctrl('b'));
        assert_eq!(dialog.matches().len(), 1);
        assert!(matches!(dialog.key(KeyCode::Enter.into()), Action::Open(id) if id == "here"));
        dialog.key(ctrl('a'));
        assert_eq!(dialog.matches().len(), 3);
        dialog.key(KeyCode::Char(' ').into());
        assert!(dialog.preview);
        dialog.paste("two");
        dialog.key(KeyCode::Char(' ').into());
        dialog.paste("words");
        assert_eq!(dialog.query, "two words");
        assert_eq!(dialog.matches()[0].id, "legacy");
        dialog.key(ctrl('r'));
        dialog.key(ctrl('u'));
        dialog.paste("cancel this");
        dialog.key(KeyCode::Esc.into());
        assert_eq!(dialog.matches()[0].title, "Shared title");
        assert!(matches!(dialog.key(KeyCode::Esc.into()), Action::Close));
    }

    #[test]
    fn rename_in_picker_keeps_the_same_id_selected_after_search() {
        let mut s = Session::new(Path::new("/test"), "m");
        s.push(crate::llm::Message::user("Before"));
        let mut d = Dialog {
            query: "Before".into(),
            entries: vec![Entry {
                id: s.id.clone(), local: true, branch: None, title: s.title(),
                place: String::new(), text: String::new(), when: 0.0, preview: String::new(),
            }],
            ..Default::default()
        };
        d.key(ctrl('r'));
        d.key(ctrl('u'));
        d.paste("After");
        d.key(KeyCode::Enter.into());
        assert_eq!(s.title(), "After");
        assert!(matches!(d.key(KeyCode::Enter.into()), Action::Open(id) if id == s.id));
    }

    #[test]
    fn delete_needs_a_second_ctrl_d_and_spares_the_open_session() {
        let mut keep = Session::new(Path::new("/test"), "m");
        keep.push(crate::llm::Message::user("keep"));
        let mut gone = Session::new(Path::new("/test"), "m");
        gone.push(crate::llm::Message::user("gone"));
        let entry = |s: &Session| Entry {
            id: s.id.clone(), local: true, branch: None, title: s.title(),
            place: String::new(), text: String::new(), when: 0.0, preview: String::new(),
        };
        let mut d = Dialog { entries: vec![entry(&keep), entry(&gone)], all: true, ..Default::default() }.keeping(&keep.id);
        d.key(ctrl('d'));
        assert!(d.confirm_delete.is_none() && Session::exists(&keep.id));
        d.selected = 1;
        d.key(ctrl('d'));
        d.key(KeyCode::Char('n').into());
        assert!(Session::exists(&gone.id));
        d.key(ctrl('d'));
        d.key(ctrl('d'));
        assert!(!Session::exists(&gone.id) && Session::exists(&keep.id));
        assert_eq!(d.matches().len(), 1);
    }

    #[test]
    fn the_home_folder_is_not_a_project_just_because_of_its_global_bla_folder() {
        let home = crate::util::test_home().join(crate::util::random_hex(8));
        for dir in [".bla", "a/b", "repo/.git", "repo/sub"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        let saved = std::env::var_os("HOME");
        std::env::set_var("HOME", &home);
        let (loose, nested, at_home) = (project_of(&home.join("a/b")), project_of(&home.join("repo/sub")), project_of(&home));
        match saved { Some(h) => std::env::set_var("HOME", h), None => std::env::remove_var("HOME") }
        assert_eq!(loose, home.join("a/b"));
        assert_eq!(nested, home.join("repo"));
        assert_eq!(at_home, home);
    }
}
