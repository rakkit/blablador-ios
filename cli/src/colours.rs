//! What the terminal can show: whether its background is dark or light, and whether it knows 24-bit colour.
//!
//! An answer is written in pure white on a dark background and pure black on a light one, whatever the profile's
//! own text colour is. And 24-bit colours become the nearest of the 256 standard ones where the terminal has not
//! said it knows them: Terminal.app before macOS 26 reads `38;2;R;G;B` as separate codes, of which 2 is "faint", so
//! accents came out in the colour and faintness of whatever was drawn just before.

use ratatui::buffer::Buffer;
use ratatui::style::Color;
use std::sync::OnceLock;

/// Pure white and pure black from the fixed part of the 256 colours. The first 16 are the profile's to change.
const WHITE: u8 = 231;
const BLACK: u8 = 16;

/// Whether the background is light; unset until `detect` ran, None when the terminal didn't say.
static LIGHT: OnceLock<Option<bool>> = OnceLock::new();

pub fn light() -> Option<bool> {
    LIGHT.get().copied().flatten()
}

/// The colour answers are written in, or None (the profile's own) when the background is unknown.
fn strong_index() -> Option<u8> {
    light().map(|light| if light { BLACK } else { WHITE })
}

pub fn strong() -> Option<Color> {
    strong_index().map(Color::Indexed)
}

/// `text` in the colour of an answer, for plain output.
pub fn strong_text(text: &str) -> String {
    match strong_index() {
        Some(i) if !text.is_empty() => format!("\x1b[38;5;{i}m{text}\x1b[39m"),
        _ => text.to_string(),
    }
}

/// Asks the terminal for its background, once. Returns what the user typed meanwhile, so it isn't lost.
pub fn detect() -> String {
    if LIGHT.get().is_some() {
        return String::new();
    }
    let reply = ask();
    let light = background(&reply).map(is_light).or_else(|| std::env::var("COLORFGBG").ok().and_then(|v| from_colorfgbg(&v)));
    let _ = LIGHT.set(light);
    typed(&reply)
}

/// Sends the question and reads until the terminal has answered. Every terminal answers the second question (what
/// it is), so one that doesn't know the first costs no waiting, and no late answer turns up as typed text.
#[cfg(unix)]
fn ask() -> Vec<u8> {
    use ratatui::crossterm::terminal;
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    use std::io::{IsTerminal, Write};
    use std::time::{Duration, Instant};

    let (stdin, mut stdout) = (std::io::stdin(), std::io::stdout());
    let mut got = Vec::new();
    if !stdin.is_terminal() || !stdout.is_terminal() || std::env::var("TERM").map_or(true, |t| t.is_empty() || t == "dumb") {
        return got;
    }
    // A background job that touches the terminal's settings is stopped by the system.
    if rustix::termios::tcgetpgrp(&stdin).ok() != Some(rustix::process::getpgrp()) {
        return got;
    }
    let was_raw = terminal::is_raw_mode_enabled().unwrap_or(false);
    // Outside a chat there is no input box to put type-ahead in, so what is already waiting stays for whoever reads
    // next. A key pressed in the few milliseconds of the question is dropped: it must not answer a later approval unseen.
    let now = Timespec { tv_sec: 0, tv_nsec: 0 };
    if !was_raw && !matches!(poll(&mut [PollFd::new(&stdin, PollFlags::IN)], Some(&now)), Ok(0)) {
        return got;
    }
    if !was_raw && terminal::enable_raw_mode().is_err() {
        return got;
    }
    if stdout.write_all(b"\x1b]11;?\x1b\\\x1b[c").and_then(|_| stdout.flush()).is_ok() {
        let until = Instant::now() + Duration::from_secs(1);
        while !answered(&got) {
            let left = until.saturating_duration_since(Instant::now());
            let wait = Timespec { tv_sec: left.as_secs() as _, tv_nsec: left.subsec_nanos() as _ };
            if left.is_zero() || !matches!(poll(&mut [PollFd::new(&stdin, PollFlags::IN)], Some(&wait)), Ok(1..)) {
                break;
            }
            let mut buf = [0u8; 256];
            match rustix::io::read(&stdin, &mut buf) {
                Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
    }
    if !was_raw {
        let _ = terminal::disable_raw_mode();
        // Raw mode turned Ctrl-C into a plain byte; it still means stop.
        if got.contains(&3) {
            let _ = rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::INT);
        }
    }
    got
}

#[cfg(not(unix))]
fn ask() -> Vec<u8> {
    Vec::new()
}

/// Splits what was read into escape sequences and the text between them.
fn pieces(reply: &[u8]) -> (Vec<String>, String) {
    let text = String::from_utf8_lossy(reply);
    let (mut sequences, mut rest) = (Vec::new(), String::new());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            rest.push(c);
            continue;
        }
        let mut s = String::new();
        match chars.next() {
            Some('[') => {
                s.push('[');
                for c in chars.by_ref() {
                    s.push(c);
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                s.push(']');
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' {
                        chars.next();
                        break;
                    }
                    s.push(c);
                }
            }
            _ => {}
        }
        sequences.push(s);
    }
    (sequences, rest)
}

#[cfg(unix)]
fn answered(reply: &[u8]) -> bool {
    pieces(reply).0.iter().any(|s| s.starts_with("[?") && s.ends_with('c'))
}

fn typed(reply: &[u8]) -> String {
    pieces(reply).1.chars().filter(|c| !c.is_control()).collect()
}

/// The colour in `ESC ] 11 ; rgb:RRRR/GGGG/BBBB`, each part 1 to 4 hex digits, as fractions of full.
fn background(reply: &[u8]) -> Option<[f32; 3]> {
    let (sequences, _) = pieces(reply);
    let colour = sequences.iter().find_map(|s| s.strip_prefix("]11;"))?;
    let (_, parts) = colour.split_once(':')?;
    let mut out = [0.0; 3];
    let mut parts = parts.split('/');
    for o in &mut out {
        let p = parts.next().filter(|p| (1..=4).contains(&p.len()))?;
        *o = u32::from_str_radix(p, 16).ok()? as f32 / (16u32.pow(p.len() as u32) - 1) as f32;
    }
    Some(out)
}

/// Whether black reads better than white on it (WCAG contrast, equal at a luminance of 0.179).
fn is_light(rgb: [f32; 3]) -> bool {
    let [r, g, b] = rgb.map(|c| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) });
    0.2126 * r + 0.7152 * g + 0.0722 * b > 0.179
}

/// rxvt, Konsole and others say `foreground;background` as numbers of the 16 colours.
fn from_colorfgbg(value: &str) -> Option<bool> {
    let background: u8 = value.rsplit(';').next()?.parse().ok()?;
    (background < 16).then_some(background == 7 || background > 8)
}

fn truecolour() -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    // Windows consoles know 24-bit colour and don't announce it.
    *KNOWN.get_or_init(|| cfg!(windows) || std::env::var("COLORTERM").is_ok_and(|v| v == "truecolor" || v == "24bit"))
}

/// Turns a finished frame's 24-bit colours into ones this terminal knows.
pub fn fit(buffer: &mut Buffer) {
    if !truecolour() {
        to_256(buffer);
    }
}

fn to_256(buffer: &mut Buffer) {
    for cell in &mut buffer.content {
        cell.fg = nearest(cell.fg);
        cell.bg = nearest(cell.bg);
    }
}

/// The closest of the 6×6×6 cube and the grey ramp.
fn nearest(colour: Color) -> Color {
    let Color::Rgb(r, g, b) = colour else { return colour };
    let level = |i: u8| if i == 0 { 0 } else { 55 + 40 * i };
    let distance = |x: [u8; 3]| -> i32 { x.iter().zip([r, g, b]).map(|(&a, b)| (a as i32 - b as i32).pow(2)).sum() };
    let cube = (0..216u8).map(|i| (16 + i, [level(i / 36), level(i / 6 % 6), level(i % 6)]));
    let greys = (0..24u8).map(|i| (232 + i, [8 + 10 * i; 3]));
    cube.chain(greys).min_by_key(|&(_, x)| distance(x)).map_or(colour, |(i, _)| Color::Indexed(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_background_is_read_from_the_terminals_answer() {
        let light = |reply: &[u8]| background(reply).map(is_light);
        assert_eq!(light(b"\x1b]11;rgb:0000/0000/0000\x1b\\\x1b[?62;4c"), Some(false));
        assert_eq!(light(b"\x1b]11;rgb:ffff/ffff/ffff\x07\x1b[?1;2c"), Some(true));
        assert_eq!(light(b"\x1b]11;rgb:1e/1e/1e\x07"), Some(false));
        assert_eq!(light(b"\x1b]11;rgba:fdfd/f6f6/e3e3/ffff\x07"), Some(true));
        assert_eq!(light(b"\x1b[?1;2c"), None, "a terminal that doesn't know the question");
        assert_eq!(light(b"\x1b]11;rgb:zz/00\x07"), None);
    }

    #[test]
    fn what_was_typed_meanwhile_is_kept() {
        assert_eq!(typed(b"he\x1b]11;rgb:0000/0000/0000\x1b\\l\x1b[?62cp\r"), "help");
    }

    #[cfg(unix)]
    #[test]
    fn only_the_second_answer_ends_the_wait() {
        assert!(!answered(b"\x1b]11;rgb:0000/0000/0000\x1b\\"));
        assert!(!answered(b"\x1b[?62;"));
        assert!(answered(b"\x1b[?62;4c"));
    }

    #[test]
    fn colorfgbg_is_understood() {
        assert_eq!(from_colorfgbg("15;0"), Some(false));
        assert_eq!(from_colorfgbg("0;default;15"), Some(true));
        assert_eq!(from_colorfgbg("12;8"), Some(false));
        assert_eq!(from_colorfgbg("15;default"), None);
    }

    #[test]
    fn no_24_bit_colour_is_left_in_a_frame() {
        assert_eq!(nearest(Color::Rgb(0xf2, 0xb1, 0x34)), Color::Indexed(215));
        assert_eq!(nearest(Color::Rgb(0x30, 0x30, 0x30)), Color::Indexed(236));
        assert_eq!(nearest(Color::Green), Color::Green);
        let mut b = Buffer::empty(ratatui::layout::Rect::new(0, 0, 2, 1));
        b.content[0].fg = Color::Rgb(1, 2, 3);
        b.content[1].bg = Color::Rgb(0xf2, 0xb1, 0x34);
        to_256(&mut b);
        assert!(b.content.iter().all(|c| !matches!(c.fg, Color::Rgb(..)) && !matches!(c.bg, Color::Rgb(..))));
    }
}
