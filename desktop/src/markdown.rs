//! Answers in Markdown, with tables that fit the window.
//!
//! `egui_commonmark` lays a table's cells out in `ui.horizontal`, so a cell holding a sentence makes its column as
//! wide as that sentence and the last columns walk out of the window, where nothing says they are there. Tables are
//! therefore taken out of the Markdown here and drawn with columns sized to the room the answer has, wrapping
//! inside them; a table with more columns than fit keeps a readable minimum and scrolls sideways instead.

use eframe::egui;
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

#[derive(Debug, PartialEq)]
pub(crate) enum Block {
    Markdown(String),
    Table(Table),
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Table {
    pub header: Vec<String>,
    pub align: Vec<Align>,
    pub rows: Vec<Vec<String>>,
}

/// A cell's margins, left and right, which the width of a column counts.
const CELL_PADDING: f32 = 20.0;
/// Narrower than this is a column of about one word per line.
pub(crate) const FLOOR: f32 = 56.0 + CELL_PADDING;

/// The answer's blocks in order: the Markdown around each table, and the tables themselves.
pub(crate) fn blocks(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<Block> = Vec::new();
    let mut plain: Vec<&str> = Vec::new();
    let mut fenced = false;
    let mut i = 0;
    fn flush(plain: &mut Vec<&str>, out: &mut Vec<Block>) {
        if !plain.is_empty() {
            out.push(Block::Markdown(plain.join("\n")));
            plain.clear();
        }
    }
    while i < lines.len() {
        let line = lines[i];
        let fence = line.trim_start();
        if fence.starts_with("```") || fence.starts_with("~~~") {
            fenced = !fenced;
            plain.push(line);
            i += 1;
            continue;
        }
        // A table is a row of cells with a line of dashes under it.
        if !fenced && line.contains('|') && i + 1 < lines.len() && is_separator(lines[i + 1]) {
            let mut rows: Vec<Vec<String>> = Vec::new();
            let mut j = i + 2;
            while j < lines.len() && lines[j].contains('|') && !lines[j].trim().is_empty() {
                rows.push(cells(lines[j]));
                j += 1;
            }
            let header = cells(line);
            // Every row as wide as the header, which is what the column widths are counted over.
            let count = header.len();
            for row in rows.iter_mut() {
                while row.len() < count {
                    row.push(String::new());
                }
                row.truncate(count);
            }
            flush(&mut plain, &mut out);
            out.push(Block::Table(Table { header, align: alignments(lines[i + 1]), rows }));
            i = j;
            continue;
        }
        plain.push(line);
        i += 1;
    }
    flush(&mut plain, &mut out);
    out
}

/// The cells of a row: split on the bars that are not escaped, trimmed.
fn cells(line: &str) -> Vec<String> {
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut escaped = false;
    for c in line.trim().trim_matches('|').chars() {
        if escaped {
            cell.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '|' {
            row.push(cell.trim().to_string());
            cell = String::new();
        } else {
            cell.push(c);
        }
    }
    row.push(cell.trim().to_string());
    row
}

fn is_separator(line: &str) -> bool {
    if !line.contains('-') {
        return false;
    }
    cells(line).iter().all(|cell| {
        let dashes = cell.trim_matches(':');
        !dashes.is_empty() && dashes.chars().all(|c| c == '-')
    })
}

fn alignments(line: &str) -> Vec<Align> {
    cells(line)
        .iter()
        .map(|cell| match (cell.starts_with(':'), cell.ends_with(':')) {
            (true, true) => Align::Center,
            (false, true) => Align::Right,
            _ => Align::Left,
        })
        .collect()
}

/// How wide each column is in `width`: by how much text it holds, so a column of short values stays narrow and the
/// one with sentences in it gets the room. No column is narrower than its longest word, which egui would otherwise
/// break in two ("Registrati / on fee"); the table fits in `width` unless even those widths do not, and then it
/// scrolls sideways instead.
#[cfg(test)]
pub(crate) fn column_widths(table: &Table, width: f32) -> Vec<f32> {
    column_widths_measured(table, width, &word_widths(table, estimate))
}

/// About how wide a word is in the body font, for callers that have no fonts to measure with: tests, above all.
#[cfg(test)]
fn estimate(word: &str) -> f32 {
    word.chars().count() as f32 * 7.0
}

/// [`column_widths`], given how wide each column's longest word is drawn.
pub(crate) fn column_widths_measured(table: &Table, width: f32, words: &[f32]) -> Vec<f32> {
    let count = table.header.len().max(1);
    // A point of slack: the cell is drawn with the same rounding, and a word half a point too wide breaks anyway.
    let floors: Vec<f32> = (0..count)
        .map(|column| FLOOR.max(words.get(column).copied().unwrap_or(0.0).ceil() + 1.0 + CELL_PADDING))
        .collect();
    if count == 1 {
        return vec![width.max(floors[0])];
    }
    let weights: Vec<f32> = (0..count)
        .map(|column| {
            let longest = std::iter::once(&table.header[column])
                .chain(table.rows.iter().map(|row| &row[column]))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(1);
            (longest as f32).powf(0.7).clamp(4.0, 60.0)
        })
        .collect();
    // No column takes more than this while another has room for one line more.
    let ceiling = floors.iter().copied().fold(FLOOR, f32::max).max(width * 0.6);
    let mut widths = vec![0.0f32; count];
    let mut open: Vec<usize> = (0..count).collect();
    let mut left = width.max(floors.iter().sum());
    while !open.is_empty() {
        let total: f32 = open.iter().map(|c| weights[*c]).sum();
        let mut done: Vec<usize> = Vec::new();
        for column in &open {
            let share = left * weights[*column] / total;
            if share < floors[*column] {
                widths[*column] = floors[*column];
                done.push(*column);
            } else if share > ceiling {
                widths[*column] = ceiling;
                done.push(*column);
            }
        }
        if done.is_empty() {
            for column in &open {
                widths[*column] = left * weights[*column] / total;
            }
            return widths;
        }
        for column in &done {
            left -= widths[*column];
        }
        open.retain(|c| !done.contains(c));
        // What is left would give some column less than its own minimum again: stop here, and the table is wider
        // than the room it has, so it scrolls.
        if left < open.iter().map(|c| floors[*c]).sum::<f32>() {
            for column in &open {
                widths[*column] = floors[*column];
            }
            return widths;
        }
    }
    widths
}

/// How wide each column's longest word is drawn, which is what no cell may be narrower than.
fn word_widths(table: &Table, width: impl Fn(&str) -> f32) -> Vec<f32> {
    (0..table.header.len())
        .map(|column| {
            let cells = std::iter::once(&table.header[column]).chain(table.rows.iter().map(|row| &row[column]));
            cells
                .flat_map(|cell| {
                    plain_cell(cell)
                        .split_whitespace()
                        .map(|word| word.to_owned())
                        .collect::<Vec<_>>()
                })
                .map(|word| width(&word))
                .fold(0.0, f32::max)
        })
        .collect()
}

/// A cell without the Markdown around it, so a marker is not counted as part of a word.
fn plain_cell(cell: &str) -> String {
    let mut text = cell.replace("<br>", " ").replace("<br/>", " ");
    for marker in ["**", "__", "*", "_", "`", "~"] {
        text = text.replace(marker, "");
    }
    // A link keeps its text, not its target: [text](url) becomes [text].
    if let Some(open) = text.find('(') {
        if text[..open].ends_with(']') {
            if let Some(close) = text[open..].find(')') {
                text.replace_range(open..open + close + 1, "");
            }
        }
    }
    text
}

/// A piece of a cell and how it is drawn.
#[derive(Debug, Default, Clone, PartialEq)]
struct Span {
    text: String,
    bold: bool,
    italic: bool,
    code: bool,
    strike: bool,
}

/// A cell's inline Markdown — **bold**, *italic*, `code`, ~~struck~~ and [links](url), which keep their text — as
/// styled pieces. A cell used to be drawn as plain text, its asterisks and backticks and all. `_` is left alone:
/// in a cell it is far more often part of a name (snake_case) than emphasis.
fn spans(cell: &str) -> Vec<Span> {
    let text = cell.replace("<br>", "\n").replace("<br/>", "\n");
    let chars: Vec<char> = text.chars().collect();
    let closes = |from: usize, marker: &str| -> bool {
        let m: Vec<char> = marker.chars().collect();
        (from..chars.len().saturating_sub(m.len() - 1)).any(|i| chars[i..i + m.len()] == m[..])
    };
    let mut out: Vec<Span> = Vec::new();
    let mut cur = Span::default();
    let mut i = 0;
    let push = |cur: &mut Span, out: &mut Vec<Span>| {
        if !cur.text.is_empty() {
            out.push(cur.clone());
            cur.text.clear();
        }
    };
    while i < chars.len() {
        let at = |m: &str| chars[i..].iter().take(m.chars().count()).copied().eq(m.chars());
        if cur.code {
            if chars[i] == '`' {
                push(&mut cur, &mut out);
                cur.code = false;
            } else {
                cur.text.push(chars[i]);
            }
            i += 1;
            continue;
        }
        if chars[i] == '`' && closes(i + 1, "`") {
            push(&mut cur, &mut out);
            cur.code = true;
            i += 1;
        } else if at("**") && (cur.bold || closes(i + 2, "**")) {
            push(&mut cur, &mut out);
            cur.bold = !cur.bold;
            i += 2;
        } else if at("~~") && (cur.strike || closes(i + 2, "~~")) {
            push(&mut cur, &mut out);
            cur.strike = !cur.strike;
            i += 2;
        } else if chars[i] == '*' && (cur.italic || closes(i + 1, "*")) {
            push(&mut cur, &mut out);
            cur.italic = !cur.italic;
            i += 1;
        } else if chars[i] == '[' {
            // [text](url): the text only.
            let rest: String = chars[i..].iter().collect();
            if let Some(close) = rest.find("](") {
                if let Some(end) = rest[close..].find(')') {
                    cur.text.push_str(&rest[1..close]);
                    i += rest[..close + end + 1].chars().count();
                    continue;
                }
            }
            cur.text.push('[');
            i += 1;
        } else {
            cur.text.push(chars[i]);
            i += 1;
        }
    }
    push(&mut cur, &mut out);
    out
}

/// A cell as one wrapped label in the reply's fonts and colours.
fn cell_job(ui: &egui::Ui, cell: &str, header: bool) -> egui::text::LayoutJob {
    let style = ui.style();
    let body = egui::TextStyle::Body.resolve(style);
    let mono = egui::TextStyle::Monospace.resolve(style);
    let normal = style.visuals.text_color();
    let strong = style.visuals.strong_text_color();
    let mut job = egui::text::LayoutJob::default();
    for span in spans(cell) {
        let mut format = egui::TextFormat {
            font_id: if span.code { mono.clone() } else { body.clone() },
            color: if span.bold || header { strong } else { normal },
            italics: span.italic,
            ..Default::default()
        };
        if span.code {
            format.background = style.visuals.code.bg_color;
        }
        if span.strike {
            format.strikethrough = egui::Stroke::new(1.0, format.color);
        }
        job.append(&span.text, 0.0, format);
    }
    job
}

/// Shows an answer: its tables drawn to fit the window, everything else as Markdown.
pub(crate) fn show(ui: &mut egui::Ui, cache: &mut CommonMarkCache, text: &str, id: egui::Id) {
    for (index, block) in blocks(text).into_iter().enumerate() {
        match block {
            Block::Markdown(body) => {
                if !body.trim().is_empty() {
                    CommonMarkViewer::new().show(ui, cache, &body);
                }
            }
            Block::Table(table) => table_ui(ui, &table, id.with(index)),
        }
    }
}

fn table_ui(ui: &mut egui::Ui, table: &Table, id: egui::Id) {
    // The room the table is seen through, which is what the columns are sized to and where the fade sits.
    let width = ui.available_width();
    // The widest word of each column in the font the cells are drawn in: a column narrower than that would break
    // the word in two ("Registrati / on fee").
    let font = egui::FontId::proportional(14.0);
    let words: Vec<f32> = word_widths(table, |word| {
        ui.ctx().fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(word.to_owned(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        })
    });
    let widths = column_widths_measured(table, width, &words);
    let overflowing = widths.iter().sum::<f32>() > width + 1.0;
    let faint = ui.visuals().faint_bg_color;
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    let mut seen = egui::Rect::NOTHING;
    egui::Frame::new().stroke(stroke).corner_radius(10.0).show(ui, |ui| {
        // What the reader sees: the room, not the whole table, which may be wider.
        seen = ui.max_rect();
        ui.set_width(width);
        egui::ScrollArea::horizontal().id_salt(id).auto_shrink([false, true]).show(ui, |ui| {
            egui::Grid::new(id.with("grid")).spacing([0.0, 0.0]).show(ui, |ui| {
                row_ui(ui, &table.header, table, &widths, Some(faint), true);
                for cells in &table.rows {
                    row_ui(ui, cells, table, &widths, None, false);
                    ui.end_row();
                }
            });
        });
        seen = seen.intersect(ui.min_rect());
    });

    // A table that goes on sideways fades out at the edge, so it is plain that it can be scrolled.
    if overflowing {
        let fade = 28.0;
        let painter = ui.painter();
        let right = seen.right();
        for step in 0..fade as i32 {
            let t = step as f32 / fade;
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(right - fade + step as f32, seen.top()),
                    egui::vec2(1.0, seen.height()),
                ),
                0.0,
                ui.visuals().panel_fill.gamma_multiply(0.9 * t),
            );
        }
    }
}

fn row_ui(ui: &mut egui::Ui, cells: &[String], table: &Table, widths: &[f32], fill: Option<egui::Color32>, header: bool) {
    for (column, cell) in cells.iter().enumerate() {
        let layout = match table.align.get(column).unwrap_or(&Align::Left) {
            Align::Left => egui::Align::Min,
            Align::Center => egui::Align::Center,
            Align::Right => egui::Align::Max,
        };
        // The width is the column's, so the text wraps inside it rather than pushing the column wider.
        egui::Frame::new()
            .fill(fill.unwrap_or(egui::Color32::TRANSPARENT))
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width((widths[column] - CELL_PADDING).max(1.0));
                ui.with_layout(egui::Layout::top_down(layout), |ui| {
                    ui.add(egui::Label::new(cell_job(ui, cell, header)).wrap());
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_shows_its_markdown_styled_not_its_markers() {
        let pieces = spans("**Design & cost** is `NGG`, *quick* and ~~old~~ [docs](https://x.org)");
        let text: String = pieces.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "Design & cost is NGG, quick and old docs");
        assert!(pieces.iter().any(|s| s.bold && s.text == "Design & cost"));
        assert!(pieces.iter().any(|s| s.code && s.text == "NGG"));
        assert!(pieces.iter().any(|s| s.italic && s.text == "quick"));
        assert!(pieces.iter().any(|s| s.strike && s.text == "old"));
        // A lone marker is just a character, and snake_case keeps its underscores.
        let lone: String = spans("2 * 3 and my_var_name").iter().map(|s| s.text.as_str()).collect();
        assert_eq!(lone, "2 * 3 and my_var_name");
    }

    fn table(header: &[&str], rows: &[&[&str]]) -> Table {
        Table {
            header: header.iter().map(|c| c.to_string()).collect(),
            align: vec![Align::Left; header.len()],
            rows: rows.iter().map(|row| row.iter().map(|c| c.to_string()).collect()).collect(),
        }
    }

    #[test]
    fn a_table_is_taken_out_of_the_prose_in_order() {
        let text = "Before.\n\n| Model | Context |\n|---|---|\n| alias-fast | small |\n\nAfter.\n";
        let blocks = blocks(text);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], Block::Markdown("Before.\n".into()));
        match &blocks[1] {
            Block::Table(t) => {
                assert_eq!(t.header, vec!["Model", "Context"]);
                assert_eq!(t.rows, vec![vec!["alias-fast", "small"]]);
            }
            other => panic!("expected a table, got {other:?}"),
        }
        assert_eq!(blocks[2], Block::Markdown("\nAfter.".into()));
    }

    #[test]
    fn bars_without_a_line_of_dashes_are_just_text() {
        assert_eq!(blocks("either | or\n"), vec![Block::Markdown("either | or".into())]);
    }

    #[test]
    fn a_table_in_a_code_fence_stays_code() {
        let text = "```\n| a | b |\n|---|---|\n```\n";
        assert_eq!(blocks(text), vec![Block::Markdown(text.trim_end().into())]);
    }

    #[test]
    fn alignment_comes_from_the_separator() {
        assert_eq!(alignments("|:--|:-:|--:|"), vec![Align::Left, Align::Center, Align::Right]);
    }

    #[test]
    fn columns_share_the_room() {
        let t = table(
            &["Model", "Context", "Best for"],
            &[
                &["DeepSeek V4.1 Flash", "128k", "Fast chat, coding and long documents in many languages"],
                &["alias-fast", "small", "Titles, summaries and tiny single-step jobs"],
            ],
        );
        for width in [328.0, 640.0] {
            let widths = column_widths(&t, width);
            assert!((widths.iter().sum::<f32>() - width).abs() < 1.0, "{width}: {widths:?}");
            // The column of short values stays narrow, the one with sentences takes the room.
            assert!(widths[1] < widths[2] / 2.0, "{width}: {widths:?}");
            assert!(widths[0] < widths[2], "{width}: {widths:?}");
            assert!(widths[1] >= FLOOR, "{width}: {widths:?}");
        }
    }

    /// The reported bug: a column narrower than its longest word broke the word in two ("Registrati / on fee"),
    /// so no column may be narrower than the words it holds.
    #[test]
    fn a_column_is_never_narrower_than_its_longest_word() {
        let t = table(
            &["Registration fee", "Recurring", "Notes"],
            &[
                &["included in membership", "$99 / year", "Per membership year, individual or company, same price"],
                &["$25 one-time (~€22)", "€0", "Never expires; no renewal"],
            ],
        );
        // A stand-in for the fonts: 8 points a character.
        let words: Vec<f32> = (0..t.header.len())
            .map(|column| {
                word_widths(&t, |word| word.chars().count() as f32 * 8.0)
                    .get(column)
                    .copied()
                    .unwrap_or(0.0)
            })
            .collect();
        for width in [320.0, 343.0, 393.0] {
            let widths = column_widths_measured(&t, width, &words);
            for column in 0..t.header.len() {
                assert!(
                    widths[column] - CELL_PADDING >= words[column],
                    "at {width} points column {column} is {} wide but its longest word needs {}: {widths:?}",
                    widths[column] - CELL_PADDING,
                    words[column]
                );
            }
        }
    }

    /// Draws the answer at `width` points and says how wide it came out.
    fn rendered_width(text: &str, width: f32) -> f32 {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 800.0))),
            ..Default::default()
        };
        let mut rendered = 0.0;
        let mut output = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let left = ui.min_rect().left();
                show(ui, &mut cache, text, egui::Id::unique("answer"));
                rendered = ui.min_rect().right() - left;
            });
        });
        output.textures_delta.clear();
        output.shapes.clear();
        rendered
    }

    /// The bug: at 380 points egui_commonmark laid this table out 411 wide and it walked out of the window.
    #[test]
    fn a_table_stays_inside_the_room_it_has() {
        let text = "| Model | Context | Best for |\n|---|---|---|\n| DeepSeek V4.1 Flash | 128k | Fast chat, coding and long documents in many languages |\n";
        for width in [380.0, 700.0, 1100.0] {
            let rendered = rendered_width(text, width);
            assert!(rendered <= width + 1.0, "at {width} points the table rendered {rendered} wide");
        }
        // Prose beside it is unaffected, and a long line still wraps inside the same room.
        let prose = format!("{}

{}", "word ".repeat(200), text);
        for width in [380.0, 1100.0] {
            let rendered = rendered_width(&prose, width);
            assert!(rendered <= width + 1.0, "at {width} points the answer rendered {rendered} wide");
        }
    }

    #[test]
    fn too_many_columns_keep_a_readable_minimum_and_scroll() {
        let header: Vec<String> = (1..=7).map(|i| format!("Column {i}")).collect();
        let many = Table {
            align: vec![Align::Left; 7],
            rows: vec![header.iter().map(|_| "a value".to_string()).collect()],
            header,
        };
        let widths = column_widths(&many, 360.0);
        assert_eq!(widths.len(), 7);
        assert!((widths.iter().sum::<f32>() - 7.0 * FLOOR).abs() < 1.0, "{widths:?}");
        assert!((column_widths(&many, 900.0).iter().sum::<f32>() - 900.0).abs() < 1.0);
    }
}
