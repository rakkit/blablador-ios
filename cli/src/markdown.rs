//! Markdown in the terminal, in the manner of Glow: headings as badges, tables in boxes with wrapped cells,
//! highlighted code blocks, quotes with a bar, bullets, task lists and links that show where they go.
//! A child of `tui`, so it lays out with the same `Wrap` and `Row`.

use super::{Row, Wrap, ACCENT};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

type Runs = Vec<(String, Style)>;

const DIM: Style = Style::new().fg(Color::DarkGray);
const CODE_BG: Color = Color::Rgb(0x30, 0x30, 0x30);
const LINK: Color = Color::Rgb(0x61, 0xaf, 0xef);

/// One level of nesting: what goes before its first row and before the rest.
struct Pre {
    first: Runs,
    rest: Runs,
    used: bool,
}

struct Table {
    aligns: Vec<Alignment>,
    rows: Vec<Vec<Runs>>,
    header: bool,
}

struct Md {
    width: usize,
    rows: Vec<Row>,
    pre: Vec<Pre>,
    runs: Runs,
    styles: Vec<Style>,
    links: Vec<String>,
    lists: Vec<Option<u64>>,
    heading: Option<HeadingLevel>,
    code: Option<(String, String)>,
    table: Option<Table>,
    gap: bool,
}

/// Markdown as the model writes it, `first` before the first row and two spaces before the others.
pub(super) fn markdown(text: &str, width: usize, first: &str, first_style: Style) -> Vec<Row> {
    let mut md = Md {
        width,
        rows: Vec::new(),
        pre: vec![Pre { first: vec![(first.into(), first_style)], rest: vec![(" ".repeat(first.width()), Style::default())], used: false }],
        runs: Vec::new(),
        styles: vec![Style::default()],
        links: Vec::new(),
        lists: Vec::new(),
        heading: None,
        code: None,
        table: None,
        gap: false,
    };
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(text, opts) {
        md.event(event);
    }
    md.flush();
    if md.rows.is_empty() {
        md.rows.push(Row { line: Line::from(Span::styled(first.to_string(), first_style)), plain: first.into() });
    }
    md.rows
}

impl Md {
    fn style(&self) -> Style {
        *self.styles.last().unwrap_or(&Style::default())
    }

    fn push_style(&mut self, f: impl Fn(Style) -> Style) {
        let s = f(self.style());
        self.styles.push(s);
    }

    fn text(&mut self, t: &str, style: Style) {
        if let Some(table) = self.table.as_mut() {
            if let Some(cell) = table.rows.last_mut().and_then(|r| r.last_mut()) {
                cell.push((t.into(), style));
            }
            return;
        }
        self.runs.push((t.into(), style));
    }

    /// The prefix pieces for the next row; the first row of a nesting level shows its marker once.
    fn prefix(&mut self, first: bool) -> Runs {
        let mut out = Vec::new();
        for p in self.pre.iter_mut() {
            if first && !p.used {
                out.extend(p.first.iter().cloned());
                p.used = true;
            } else {
                out.extend(p.rest.iter().cloned());
            }
        }
        out
    }

    fn rest(&self) -> Runs {
        self.pre.iter().flat_map(|p| if p.used { p.rest.clone() } else { p.rest.clone() }).collect()
    }

    fn prefix_width(&self) -> usize {
        self.rest().iter().map(|(t, _)| t.width()).sum()
    }

    /// A blank row between blocks, keeping quote bars.
    fn block(&mut self) {
        if self.gap && !self.rows.is_empty() {
            let mut r = RowBuf::default();
            for (t, s) in self.rest() {
                r.push(t.trim_end_matches(' '), s);
            }
            self.rows.push(r.row());
        }
        self.gap = false;
    }

    fn row(&mut self, mut r: RowBuf, first: bool) {
        let mut line = RowBuf::default();
        for (t, s) in self.prefix(first) {
            line.push(&t, s);
        }
        line.spans.append(&mut r.spans);
        line.plain.push_str(&r.plain);
        self.rows.push(line.row());
    }

    /// Lays out the paragraph or heading collected so far.
    fn flush(&mut self) {
        if self.runs.iter().all(|(t, _)| t.trim().is_empty()) {
            self.runs.clear();
            return;
        }
        self.block();
        let runs = std::mem::take(&mut self.runs);
        let first = self.prefix(true);
        let rest = self.rest();
        let mut w = Wrap::spans(self.width, &first, &rest);
        for (t, s) in runs {
            for (i, part) in t.split('\n').enumerate() {
                if i > 0 {
                    w.newline();
                }
                w.text(part, s);
            }
        }
        self.rows.extend(w.finish());
        self.gap = true;
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => {
                if let Some((_, code)) = self.code.as_mut() {
                    code.push_str(&t);
                } else {
                    let s = self.style();
                    self.text(&t, s);
                }
            }
            Event::Code(t) => {
                let s = self.style().fg(ACCENT).bg(CODE_BG);
                self.text(&t, s);
            }
            Event::InlineMath(t) | Event::DisplayMath(t) => {
                let s = self.style().add_modifier(Modifier::ITALIC);
                self.text(&t, s);
            }
            Event::Html(t) | Event::InlineHtml(t) => {
                let t = t.trim_end_matches('\n').to_string();
                self.text(&t, DIM);
            }
            Event::FootnoteReference(t) => self.text(&format!("[{t}]"), DIM),
            Event::SoftBreak => {
                let s = self.style();
                self.text(" ", s);
            }
            Event::HardBreak => self.text("\n", Style::default()),
            Event::Rule => {
                self.flush();
                self.block();
                let n = self.width.saturating_sub(self.prefix_width()).min(80);
                let mut r = RowBuf::default();
                r.push(&"─".repeat(n), DIM);
                self.row(r, true);
                self.gap = true;
            }
            Event::TaskListMarker(done) => {
                if let Some(p) = self.pre.last_mut().filter(|p| !p.used) {
                    let indent = p.first.first().map(|(t, _)| t.len() - t.trim_start().len()).unwrap_or(0);
                    let (mark, style) = if done { ("✓ ", Style::default().fg(Color::Green)) } else { ("☐ ", Style::default().fg(ACCENT)) };
                    p.first = vec![(format!("{}{mark}", " ".repeat(indent)), style)];
                }
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => self.flush(),
            Tag::Heading { level, .. } => {
                self.flush();
                self.gap = !self.rows.is_empty();
                self.heading = Some(level);
                let bold = Style::default().add_modifier(Modifier::BOLD);
                match level {
                    HeadingLevel::H1 => {
                        let s = bold.fg(Color::Black).bg(ACCENT);
                        self.styles.push(s);
                        self.runs.push((" ".into(), s));
                    }
                    l => {
                        let s = bold.fg(ACCENT);
                        self.runs.push((format!("{} ", "#".repeat(l as usize)), s));
                        self.styles.push(if l == HeadingLevel::H2 { s } else { bold });
                    }
                }
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.block();
                let bar = vec![("│ ".to_string(), DIM)];
                self.pre.push(Pre { first: bar.clone(), rest: bar, used: false });
                self.push_style(|s| s.add_modifier(Modifier::ITALIC));
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.split(|c: char| c == ',' || c.is_whitespace()).next().unwrap_or("").to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush();
                if self.lists.is_empty() {
                    self.block();
                }
                self.lists.push(start);
            }
            Tag::Item => {
                self.flush();
                let depth = self.lists.len().saturating_sub(1);
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    _ => ["• ", "◦ ", "▪ "][depth % 3].to_string(),
                };
                let width = marker.width();
                self.pre.push(Pre { first: vec![(marker, Style::default().fg(ACCENT))], rest: vec![(" ".repeat(width), Style::default())], used: false });
                self.gap = false;
            }
            Tag::Table(aligns) => {
                self.flush();
                self.block();
                self.table = Some(Table { aligns, rows: Vec::new(), header: false });
            }
            Tag::TableHead => {
                if let Some(t) = self.table.as_mut() {
                    t.rows.push(Vec::new());
                    t.header = true;
                }
                self.push_style(|s| s.add_modifier(Modifier::BOLD));
            }
            Tag::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    t.rows.push(Vec::new());
                }
            }
            Tag::TableCell => {
                if let Some(row) = self.table.as_mut().and_then(|t| t.rows.last_mut()) {
                    row.push(Vec::new());
                }
            }
            Tag::Emphasis => self.push_style(|s| s.add_modifier(Modifier::ITALIC)),
            Tag::Strong => self.push_style(|s| s.add_modifier(Modifier::BOLD)),
            Tag::Strikethrough => self.push_style(|s| s.add_modifier(Modifier::CROSSED_OUT)),
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push(dest_url.to_string());
                self.push_style(|s| s.fg(LINK).add_modifier(Modifier::UNDERLINED));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush(),
            TagEnd::Heading(level) => {
                if level == HeadingLevel::H1 {
                    let s = self.style();
                    self.runs.push((" ".into(), s));
                }
                self.styles.pop();
                self.heading = None;
                self.flush();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.pre.pop();
                self.styles.pop();
                self.gap = true;
            }
            TagEnd::CodeBlock => {
                if let Some((lang, code)) = self.code.take() {
                    self.code_block(&lang, &code);
                }
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
                self.gap = self.lists.is_empty();
            }
            TagEnd::Item => {
                self.flush();
                self.pre.pop();
                self.gap = false;
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.draw_table(t);
                }
                self.gap = true;
            }
            TagEnd::TableHead => {
                self.styles.pop();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link | TagEnd::Image => {
                self.styles.pop();
                let url = self.links.pop().unwrap_or_default();
                let shown: String = match self.table.as_ref() {
                    Some(t) => t.rows.last().and_then(|r| r.last()).map(|c| c.iter().map(|(t, _)| t.as_str()).collect()).unwrap_or_default(),
                    None => self.runs.iter().map(|(t, _)| t.as_str()).collect(),
                };
                let bare = url.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("mailto:");
                // In a table the address would crowd out the content; the link's text is enough there.
                if !url.is_empty() && !shown.ends_with(bare) && self.table.is_none() {
                    self.text(&format!(" ({url})"), DIM);
                }
            }
            _ => {}
        }
    }

    fn code_block(&mut self, lang: &str, code: &str) {
        self.block();
        let label = if lang.is_empty() { "code" } else { lang };
        let mut head = RowBuf::default();
        head.push(&format!("╭─ {label}"), DIM);
        self.row(head, true);
        let room = self.width.saturating_sub(self.prefix_width() + 2).max(8);
        for line in code.trim_end_matches('\n').split('\n') {
            let tokens = highlight(lang, line);
            let mut r = RowBuf::default();
            r.push("│ ", DIM);
            let mut col = 0;
            for (t, s) in tokens {
                for c in t.chars() {
                    let cw = c.width().unwrap_or(0);
                    if col + cw > room {
                        self.row(std::mem::take(&mut r), false);
                        r.push("│ ", DIM);
                        col = 0;
                    }
                    let mut b = [0; 4];
                    r.push(c.encode_utf8(&mut b), s);
                    col += cw;
                }
            }
            self.row(r, false);
        }
        let mut foot = RowBuf::default();
        foot.push("╰─", DIM);
        self.row(foot, false);
        self.gap = true;
    }

    fn draw_table(&mut self, t: Table) {
        let n = t.rows.iter().map(Vec::len).max().unwrap_or(0);
        if n == 0 {
            return;
        }
        let plain = |c: &Runs| c.iter().map(|(t, _)| t.as_str()).collect::<String>();
        let mut natural = vec![1usize; n];
        let mut least = vec![1usize; n];
        for row in &t.rows {
            for (i, cell) in row.iter().enumerate() {
                let p = plain(cell);
                natural[i] = natural[i].max(p.lines().map(|l| l.trim().width()).max().unwrap_or(0));
                least[i] = least[i].max(p.split_whitespace().map(|w| w.width()).max().unwrap_or(0).min(20));
            }
        }
        let room = self.width.saturating_sub(self.prefix_width() + 3 * n + 1).max(n * 3);
        let widths: Vec<usize> = if natural.iter().sum::<usize>() <= room {
            natural.clone()
        } else {
            let mut base: Vec<usize> = least.iter().map(|&l| l.min((room / n).max(3))).collect();
            let used: usize = base.iter().sum();
            if used < room {
                let spare = room - used;
                let want: Vec<usize> = natural.iter().zip(&base).map(|(n, b)| n.saturating_sub(*b)).collect();
                let total: usize = want.iter().sum::<usize>().max(1);
                for i in 0..n {
                    base[i] += want[i] * spare / total;
                }
            }
            base
        };
        let border = |l: &str, m: &str, r: &str| {
            let mut b = RowBuf::default();
            let mid: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
            b.push(&format!("{l}{}{r}", mid.join(m)), DIM);
            b
        };
        let cells: Vec<Vec<Vec<Runs>>> = t.rows.iter().map(|row| (0..n).map(|i| wrap_cell(row.get(i).map(|c| c.as_slice()).unwrap_or(&[]), widths[i])).collect()).collect();
        let tall = cells.iter().skip(1).any(|r| r.iter().any(|c| c.len() > 1));
        let top = border("╭", "┬", "╮");
        self.row(top, true);
        for (ri, row) in cells.iter().enumerate() {
            if ri > 0 {
                if ri == 1 && t.header {
                    let b = border("├", "┼", "┤");
                    self.row(b, false);
                } else if tall {
                    let mut b = RowBuf::default();
                    let mid: Vec<String> = widths.iter().map(|w| "╌".repeat(w + 2)).collect();
                    b.push(&format!("│{}│", mid.join("┼")), DIM);
                    self.row(b, false);
                }
            }
            let height = row.iter().map(Vec::len).max().unwrap_or(1).max(1);
            for li in 0..height {
                let mut r = RowBuf::default();
                r.push("│", DIM);
                for (ci, cell) in row.iter().enumerate() {
                    let line: &[(String, Style)] = cell.get(li).map(|l| l.as_slice()).unwrap_or(&[]);
                    let w: usize = line.iter().map(|(t, _)| t.width()).sum();
                    let pad = widths[ci].saturating_sub(w);
                    let (left, right) = match t.aligns.get(ci) {
                        Some(Alignment::Right) => (pad, 0),
                        Some(Alignment::Center) => (pad / 2, pad - pad / 2),
                        _ => (0, pad),
                    };
                    r.push(&" ".repeat(left + 1), Style::default());
                    for (t, s) in line {
                        r.push(t, *s);
                    }
                    r.push(&" ".repeat(right + 1), Style::default());
                    r.push("│", DIM);
                }
                self.row(r, false);
            }
        }
        let bottom = border("╰", "┴", "╯");
        self.row(bottom, false);
    }
}

/// Word-wraps a cell's runs into lines no wider than `width`, breaking words that cannot fit.
fn wrap_cell(runs: &[(String, Style)], width: usize) -> Vec<Runs> {
    let width = width.max(1);
    let mut lines: Vec<Runs> = vec![Vec::new()];
    let mut col = 0;
    let push = |lines: &mut Vec<Runs>, t: &str, s: Style| match lines.last_mut().unwrap().last_mut() {
        Some((last, ls)) if *ls == s => last.push_str(t),
        _ => lines.last_mut().unwrap().push((t.to_string(), s)),
    };
    for (text, style) in runs {
        for (pi, part) in text.split('\n').enumerate() {
            if pi > 0 {
                lines.push(Vec::new());
                col = 0;
            }
            for word in split_keep(part) {
                let w = word.width();
                let space = word.trim().is_empty();
                if space {
                    if col > 0 && col + w <= width {
                        push(&mut lines, word, *style);
                        col += w;
                    }
                    continue;
                }
                if col + w > width && col > 0 {
                    // Drop the space the line ended on.
                    if let Some((t, _)) = lines.last_mut().unwrap().last_mut() {
                        let trimmed = t.trim_end().len();
                        t.truncate(trimmed);
                    }
                    lines.push(Vec::new());
                    col = 0;
                }
                if w <= width {
                    push(&mut lines, word, *style);
                    col += w;
                } else {
                    for c in word.chars() {
                        let cw = c.width().unwrap_or(0);
                        if col + cw > width {
                            lines.push(Vec::new());
                            col = 0;
                        }
                        let mut b = [0; 4];
                        push(&mut lines, c.encode_utf8(&mut b), *style);
                        col += cw;
                    }
                }
            }
        }
    }
    for l in lines.iter_mut() {
        if let Some((t, _)) = l.last_mut() {
            let trimmed = t.trim_end().len();
            t.truncate(trimmed);
        }
    }
    lines
}

/// Splits text into words and the runs of spaces between them.
fn split_keep(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut space = None;
    for (i, c) in text.char_indices() {
        let s = c.is_whitespace();
        if space.is_some_and(|was| was != s) {
            out.push(&text[start..i]);
            start = i;
        }
        space = Some(s);
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

#[derive(Default)]
struct RowBuf {
    spans: Vec<Span<'static>>,
    plain: String,
}

impl RowBuf {
    fn push(&mut self, t: &str, s: Style) {
        if t.is_empty() {
            return;
        }
        match self.spans.last_mut() {
            Some(last) if last.style == s => last.content.to_mut().push_str(t),
            _ => self.spans.push(Span::styled(t.to_string(), s)),
        }
        self.plain.push_str(t);
    }

    fn row(self) -> Row {
        Row { line: Line::from(self.spans), plain: self.plain }
    }
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "pub", "use", "mod", "impl", "struct", "enum", "trait", "match", "if", "else", "for", "while", "loop", "return",
    "break", "continue", "in", "as", "where", "const", "static", "async", "await", "def", "class", "import", "from", "with", "try",
    "except", "finally", "raise", "lambda", "yield", "pass", "not", "and", "or", "is", "None", "True", "False", "true", "false", "null",
    "nil", "var", "function", "new", "this", "self", "Self", "func", "package", "interface", "type", "switch", "case", "default", "do",
    "then", "fi", "done", "elif", "esac", "echo", "export", "local", "public", "private", "protected", "void", "int", "string", "bool",
    "extends", "implements", "throw", "catch", "SELECT", "FROM", "WHERE", "INSERT", "UPDATE", "DELETE", "JOIN", "ON", "AND", "OR",
    "guard", "struct", "extension", "protocol", "override", "init", "deinit", "val", "fun", "object", "when", "unsafe", "dyn", "ref",
];

/// A small highlighter that suits most languages: comments, strings, numbers and keywords.
fn highlight(lang: &str, line: &str) -> Runs {
    // Pale blue can't be read on a light background; there the code is as black as the answer around it.
    let plain = if crate::colours::light() == Some(true) { Style::default() } else { Style::default().fg(Color::Rgb(0x9c, 0xdc, 0xfe)) };
    let keyword = Style::default().fg(Color::Rgb(0xc6, 0x78, 0xdd));
    let string = Style::default().fg(Color::Rgb(0x98, 0xc3, 0x79));
    let number = Style::default().fg(Color::Rgb(0xd1, 0x9a, 0x66));
    let comment = Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC);
    let lang = lang.to_ascii_lowercase();
    if matches!(lang.as_str(), "" | "text" | "txt" | "plain" | "output" | "console" | "log") {
        return vec![(line.to_string(), plain)];
    }
    let hash = matches!(lang.as_str(), "python" | "py" | "sh" | "bash" | "zsh" | "shell" | "ruby" | "rb" | "yaml" | "yml" | "toml" | "r" | "perl" | "makefile" | "dockerfile" | "ini" | "conf");
    let dash = matches!(lang.as_str(), "sql" | "lua" | "haskell" | "hs");
    if lang == "diff" || lang == "patch" {
        let s = if line.starts_with('+') {
            Style::default().fg(Color::Green)
        } else if line.starts_with('-') {
            Style::default().fg(Color::Red)
        } else if line.starts_with("@@") {
            Style::default().fg(Color::Cyan)
        } else {
            plain
        };
        return vec![(line.to_string(), s)];
    }
    let chars: Vec<char> = line.chars().collect();
    let mut out: Runs = Vec::new();
    let mut push = |t: String, s: Style| match out.last_mut() {
        Some((last, ls)) if *ls == s => last.push_str(&t),
        _ => out.push((t, s)),
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest: String = chars[i..].iter().collect();
        if (!hash && !dash && rest.starts_with("//")) || (hash && c == '#') || (dash && rest.starts_with("--")) {
            push(rest, comment);
            break;
        }
        if c == '"' || c == '\'' || c == '`' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != c {
                if chars[j] == '\\' {
                    j += 1;
                }
                j += 1;
            }
            let end = (j + 1).min(chars.len());
            push(chars[i..end].iter().collect(), string);
            i = end;
            continue;
        }
        if c.is_ascii_digit() && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_')) {
            let mut j = i;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '.' || chars[j] == '_') {
                j += 1;
            }
            push(chars[i..j].iter().collect(), number);
            i = j;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let mut j = i;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let word: String = chars[i..j].iter().collect();
            let s = if KEYWORDS.contains(&word.as_str()) { keyword } else { plain };
            push(word, s);
            i = j;
            continue;
        }
        push(c.to_string(), plain);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str, width: usize) -> Vec<String> {
        markdown(text, width, "● ", Style::default()).into_iter().map(|r| r.plain).collect()
    }

    #[test]
    fn a_table_is_drawn_in_a_box_and_its_cells_wrap() {
        let rows = plain(
            "Here:\n\n| Tool | License | Verdict |\n|---|---|---|\n| **Postiz** — [repo](https://github.com/gitroomhq/postiz-app) | AGPL-3.0 | Best all-round pick with a long explanation of why it wins |\n| Mixpost | MIT | Fine |",
            50,
        );
        assert!(rows.iter().any(|r| r.contains("╭") && r.contains("┬")), "{rows:#?}");
        assert!(rows.iter().any(|r| r.contains("│ Tool")));
        assert!(rows.iter().all(|r| r.width() <= 50), "{rows:#?}");
        assert!(!rows.iter().any(|r| r.contains("|---")));
        assert!(!rows.iter().any(|r| r.contains("](")), "links show their text: {rows:#?}");
        // Every row of the table has the same width.
        let table: Vec<&String> = rows.iter().filter(|r| r.contains('│') || r.contains('╭') || r.contains('╰')).collect();
        let w = table[0].width();
        assert!(table.iter().all(|r| r.width() == w), "{table:#?}");
    }

    #[test]
    fn headings_quotes_tasks_and_links() {
        let rows = plain("# Big\n\n## Small\n\n> said\n\n- [x] done\n- [ ] todo\n\nSee [the docs](https://example.com).", 60);
        assert_eq!(rows[0].trim_end(), "●  Big");
        assert!(rows.iter().any(|r| r.contains("## Small")));
        assert!(rows.iter().any(|r| r.contains("│ said")));
        assert!(rows.iter().any(|r| r.contains("✓ done")));
        assert!(rows.iter().any(|r| r.contains("☐ todo")));
        assert!(rows.iter().any(|r| r.contains("the docs (https://example.com)")));
    }

    #[test]
    fn unfinished_streams_still_render() {
        let rows = plain("```python\nprint('hi')", 40);
        assert!(rows.iter().any(|r| r.contains("╭─ python")));
        assert!(rows.iter().any(|r| r.contains("│ print('hi')")));
    }
}
