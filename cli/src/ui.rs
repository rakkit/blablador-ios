//! What the user sees. The terminal shows text as it streams and one line per tool call; `--json` writes
//! one JSON object per event instead, for scripts and other programs.

use crate::llm::Usage;
use crate::plugin::ToolOutput;
use crate::util::Style;
use serde_json::json;
use std::io::{BufRead, IsTerminal, Write};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Approval {
    Once,
    /// For the rest of the session.
    Always,
    No,
}

pub trait Ui {
    fn text(&mut self, text: &str);
    fn thinking(&mut self, text: &str);
    /// The end of one model reply.
    fn end_reply(&mut self);
    fn tool_start(&mut self, name: &str, summary: &str);
    fn tool_end(&mut self, name: &str, output: &ToolOutput);
    fn approve(&mut self, name: &str, summary: &str, reason: &str) -> Approval;
    /// A question that is asked every time (installing gigabytes): yes or no, with no "Always" to offer or remember.
    /// Where only the three-way question exists, "Always" counts as yes this once.
    fn approve_once(&mut self, name: &str, summary: &str, reason: &str) -> bool {
        !matches!(self.approve(name, summary, reason), Approval::No)
    }
    fn notice(&mut self, text: &str);
    fn error(&mut self, text: &str);
    fn usage(&mut self, _usage: &Usage) {}
    /// The turn's time to first token and throughput, with how congested the model looks.
    fn speed(&mut self, _speed: &crate::speed::Speed, _congestion: Option<crate::speed::Congestion>) {}
    /// Messages the user typed to steer the answer while it runs; the agent reads them between steps.
    fn steer(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// Puts a question with a few options to the user and waits. None where there is nobody to ask — a `--json`
    /// run, a Telegram chat, a subagent — so the model is told to decide for itself instead of hanging.
    fn choose(&mut self, _question: &str, _options: &[String]) -> Option<String> {
        None
    }
}

/// Text safe to print on one line of the terminal: no escape codes, no control characters, no line breaks.
fn one_line(text: &str) -> String {
    crate::tui::clean(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub struct Terminal {
    /// In a chat everything goes to stdout; in one-shot mode only the answer does, the rest to stderr.
    pub chat: bool,
    pub show_thinking: bool,
    out: Style,
    err: Style,
    in_thinking: bool,
    line_open: bool,
}

impl Terminal {
    pub fn new(chat: bool, show_thinking: bool) -> Terminal {
        let out = Style::stdout();
        if out.on {
            crate::colours::detect();
        }
        Terminal { chat, show_thinking, out, err: Style::stderr(), in_thinking: false, line_open: false }
    }

    fn side(&mut self, text: &str) {
        self.close_line();
        if self.chat {
            println!("{text}");
        } else {
            eprintln!("{text}");
        }
    }

    fn close_line(&mut self) {
        if self.line_open {
            if self.in_thinking && !self.chat {
                eprintln!();
            } else {
                println!();
            }
            self.line_open = false;
        }
        self.in_thinking = false;
    }

    fn side_style(&self) -> &Style {
        if self.chat {
            &self.out
        } else {
            &self.err
        }
    }
}

/// The first lines of a tool's output, dimmed, for the chat view.
fn preview(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    let mut shown: Vec<String> = all.iter().take(lines).map(|l| crate::util::clip(l, 160).to_string()).collect();
    if all.len() > lines {
        shown.push(format!("… {} more lines", all.len() - lines));
    }
    shown.iter().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")
}

impl Ui for Terminal {
    fn text(&mut self, text: &str) {
        if self.in_thinking {
            self.close_line();
        }
        if self.out.on {
            print!("{}", crate::colours::strong_text(text));
        } else {
            print!("{text}");
        }
        let _ = std::io::stdout().flush();
        self.line_open = !text.ends_with('\n');
    }

    fn thinking(&mut self, text: &str) {
        if !self.show_thinking {
            return;
        }
        let styled = self.side_style().dim(text);
        if self.chat {
            print!("{styled}");
            let _ = std::io::stdout().flush();
        } else {
            eprint!("{styled}");
        }
        self.in_thinking = true;
        self.line_open = !text.ends_with('\n');
    }

    fn end_reply(&mut self) {
        self.close_line();
    }

    fn tool_start(&mut self, name: &str, summary: &str) {
        let s = self.side_style();
        let line = format!("{} {} {}", s.cyan("●"), s.bold(name), crate::util::clip(summary, 200));
        self.side(&line);
    }

    fn tool_end(&mut self, _name: &str, output: &ToolOutput) {
        if output.is_error {
            let line = self.side_style().red(&preview(&output.content, 4));
            self.side(&line);
        } else if self.chat {
            let line = self.side_style().dim(&preview(&output.content, 3));
            self.side(&line);
        }
    }

    fn approve(&mut self, name: &str, summary: &str, reason: &str) -> Approval {
        self.close_line();
        // The command comes from the model: escape sequences must not hide or change what is approved,
        // and a line break in it must not look like a line of this prompt.
        let (summary, reason) = (one_line(summary), one_line(reason));
        let s = Style::stderr();
        eprintln!("{} {} {}", s.yellow("?"), s.bold(name), summary);
        if !reason.is_empty() {
            eprintln!("  {}", s.dim(&reason));
        }
        eprint!("  Allow? [y]es  [a]lways here  [n]o › ");
        let _ = std::io::stderr().flush();
        let answer = read_answer();
        if answer.is_empty() {
            eprintln!("(no one to answer: no)");
        }
        match answer.trim().to_lowercase().as_str() {
            "y" | "yes" => Approval::Once,
            "a" | "always" => Approval::Always,
            _ => Approval::No,
        }
    }

    fn choose(&mut self, question: &str, options: &[String]) -> Option<String> {
        self.close_line();
        // The question comes from the model, so it must not be able to hide or redraw this prompt.
        let s = Style::stderr();
        eprintln!("{} {}", s.yellow("?"), s.bold(&one_line(question)));
        for (i, option) in options.iter().enumerate() {
            eprintln!("  {}. {}", i + 1, one_line(option));
        }
        eprint!("  Which? [1-{}] › ", options.len());
        let _ = std::io::stderr().flush();
        let answer = read_answer();
        if answer.trim().is_empty() {
            eprintln!("(no one to answer)");
            return None;
        }
        // A number, or the start of an option's own words, so typing "rebase" works as well as "1".
        let typed = answer.trim().to_lowercase();
        typed
            .parse::<usize>()
            .ok()
            .filter(|n| *n >= 1 && *n <= options.len())
            .map(|n| options[n - 1].clone())
            .or_else(|| options.iter().find(|o| o.to_lowercase().starts_with(&typed)).cloned())
    }

    fn notice(&mut self, text: &str) {
        let line = self.side_style().dim(text);
        self.side(&line);
    }

    fn error(&mut self, text: &str) {
        self.close_line();
        eprintln!("{}", Style::stderr().red(text));
    }

    fn usage(&mut self, usage: &Usage) {
        if self.chat {
            let line = self.out.dim(&format!("  {} in · {} out", usage.input, usage.output));
            self.side(&line);
        }
    }
}

/// An answer typed at the terminal, even when stdin is a pipe.
fn read_answer() -> String {
    let mut line = String::new();
    if std::io::stdin().is_terminal() {
        let _ = std::io::stdin().lock().read_line(&mut line);
    } else {
        #[cfg(unix)]
        if let Ok(tty) = std::fs::File::open("/dev/tty") {
            let _ = std::io::BufReader::new(tty).read_line(&mut line);
        }
    }
    line
}

/// One JSON object per line on stdout.
pub struct Json;

impl Json {
    fn emit(&self, value: serde_json::Value) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{value}");
        let _ = out.flush();
    }
}

impl Ui for Json {
    fn text(&mut self, text: &str) {
        self.emit(json!({"type": "text", "text": text}));
    }
    fn thinking(&mut self, text: &str) {
        self.emit(json!({"type": "thinking", "text": text}));
    }
    fn end_reply(&mut self) {
        self.emit(json!({"type": "reply_end"}));
    }
    fn tool_start(&mut self, name: &str, summary: &str) {
        self.emit(json!({"type": "tool_start", "name": name, "summary": summary}));
    }
    fn tool_end(&mut self, name: &str, output: &ToolOutput) {
        self.emit(json!({"type": "tool_end", "name": name, "content": output.content, "is_error": output.is_error}));
    }
    fn approve(&mut self, name: &str, summary: &str, reason: &str) -> Approval {
        self.emit(json!({"type": "denied", "name": name, "summary": summary, "reason": reason}));
        Approval::No
    }
    fn notice(&mut self, text: &str) {
        self.emit(json!({"type": "notice", "text": text}));
    }
    fn error(&mut self, text: &str) {
        self.emit(json!({"type": "error", "text": text}));
    }
    fn usage(&mut self, usage: &Usage) {
        self.emit(json!({"type": "usage", "input": usage.input, "output": usage.output}));
    }
    fn speed(&mut self, speed: &crate::speed::Speed, _congestion: Option<crate::speed::Congestion>) {
        self.emit(json!({"type": "speed", "first_token_s": speed.first_token, "tokens_per_s": speed.tokens_per_sec, "total_s": speed.total}));
    }
}
