//! One pace for every agent sharing a key. Blablador counts requests per minute, per key **and per exact model
//! string**, and tells a client nothing about its budget until it refuses — a 429 with `Retry-After` is the only
//! signal there is. bla already recorded those refusals in `stats.jsonl` and then never read them, so eight
//! swarm members would each discover the same wall a few seconds apart and all rotate to the same next model
//! together.
//!
//! `BLA_HOME/pace.jsonl` holds, per model, when it is expected to answer again. Whoever is refused appends a
//! line; everyone else reads it and waits instead of spending a request to be told no. It is append-only for the
//! same reason the agent index is: several agents write it at once, and reading a file to modify and rewrite it
//! loses whatever another one wrote in between. A hold therefore never has to be merged — the furthest one
//! standing wins, whatever order the lines arrived in.
//!
//! Because the limit belongs to the key rather than to one swarm, this lives beside `stats.jsonl` and not in a
//! swarm's folder: two swarms and the conversation you are typing in all draw on the same allowance.
//!
//! Nothing here predicts a limit. It records what the endpoint actually said and believes it until it expires.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Longer than this and waiting is worse than trying elsewhere: the caller is told to pick another model.
pub const PATIENCE: u64 = 45;

/// Past this many lines the file is rewritten with only the holds that still stand.
const TIDY_AT: usize = 2_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Line {
    model: String,
    /// Unix seconds after which the model is expected to answer again. Zero means the hold is over.
    until: u64,
    /// What the endpoint asked for, kept so a reader can tell a long hold from a short one.
    #[serde(default)]
    asked: u64,
    at: u64,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn path() -> PathBuf {
    crate::util::bla_home().join("pace.jsonl")
}

fn append(line: &Line) {
    let Ok(mut text) = serde_json::to_string(line) else { return };
    text.push('\n');
    let file = path();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
        let _ = f.write_all(text.as_bytes());
    }
}

fn lines() -> Vec<Line> {
    let Ok(text) = std::fs::read_to_string(path()) else { return Vec::new() };
    text.lines().filter_map(|l| serde_json::from_str::<Line>(l).ok()).collect()
}

/// When each model is expected to answer again. A model is held until the furthest hold written for it, unless
/// something later said it answered, which ends the hold whatever time was left on it.
fn holds() -> HashMap<String, (u64, u64)> {
    let mut cleared: HashMap<String, u64> = HashMap::new();
    for line in lines() {
        if line.until == 0 {
            let seen = cleared.entry(line.model.clone()).or_default();
            *seen = (*seen).max(line.at);
        }
    }
    let mut held: HashMap<String, (u64, u64)> = HashMap::new();
    for line in lines() {
        if line.until == 0 || cleared.get(&line.model).is_some_and(|c| *c >= line.at) {
            continue;
        }
        let entry = held.entry(line.model.clone()).or_insert((0, 0));
        if line.until > entry.0 {
            *entry = (line.until, line.asked);
        }
    }
    held
}

/// Rewrites the file with only the holds that still stand, once it has grown enough to be worth it. Written to
/// a new file and renamed, so a reader sees the old one or the new one and never half of either.
fn tidy() {
    let all = lines();
    if all.len() < TIDY_AT {
        return;
    }
    let now = now();
    let keep: Vec<Line> = holds()
        .into_iter()
        .filter(|(_, (until, _))| *until > now)
        .map(|(model, (until, asked))| Line { model, until, asked, at: now })
        .collect();
    let mut text = String::new();
    for line in &keep {
        if let Ok(one) = serde_json::to_string(line) {
            text.push_str(&one);
            text.push('\n');
        }
    }
    let file = path();
    let temp = file.with_extension("jsonl.new");
    if std::fs::write(&temp, text).is_ok() {
        let _ = std::fs::rename(&temp, &file);
    }
}

/// A model just refused a request. `retry` is its `Retry-After` in seconds, when it sent one.
pub fn refused(model: &str, retry: Option<u64>) {
    if model.trim().is_empty() {
        return;
    }
    // No Retry-After means the gateway said only "not now". A minute is its own stated window, and waiting one
    // is better than hammering a model that is already refusing.
    let asked = retry.unwrap_or(60).clamp(1, 3600);
    append(&Line { model: model.to_string(), until: now() + asked, asked, at: now() });
    tidy();
}

/// A model answered, so whatever hold it was under is over. Said once, when a model that *was* held comes back,
/// rather than after every reply: this file is for refusals, not for traffic.
pub fn answered(model: &str) {
    if model.trim().is_empty() || !is_held(model) {
        return;
    }
    append(&Line { model: model.to_string(), until: 0, asked: 0, at: now() });
}

fn is_held(model: &str) -> bool {
    holds().get(model).is_some_and(|(until, _)| *until > now())
}

/// How much longer this model is expected to refuse, if it is under a hold at all.
pub fn held_for(model: &str) -> Option<Duration> {
    let (until, _) = holds().get(model).copied()?;
    let now = now();
    (until > now).then(|| Duration::from_secs(until - now))
}

/// What a caller should do before sending to `model`.
#[derive(Clone, Debug, PartialEq)]
pub enum Advice {
    /// Nothing known against it.
    Go,
    /// Under a hold worth waiting out.
    Wait(Duration),
    /// Under a hold too long to sit through: try another model.
    Elsewhere(Duration),
}

pub fn advise(model: &str) -> Advice {
    match held_for(model) {
        None => Advice::Go,
        Some(left) if left.as_secs() > PATIENCE => Advice::Elsewhere(left),
        Some(left) => Advice::Wait(left),
    }
}

/// Sits out a short hold, giving up early if the user cancels. Returns whether the model is clear now. Only an
/// agent should call this: a conversation someone is watching would rather be told than silently paused.
pub fn hold(model: &str, cancel: &AtomicBool) -> bool {
    loop {
        match advise(model) {
            Advice::Go => return true,
            Advice::Elsewhere(_) => return false,
            Advice::Wait(_) => {
                if cancel.load(Ordering::Relaxed) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

/// The models under a hold right now, longest first, for a page or a viewer to show.
pub fn waiting() -> Vec<(String, Duration)> {
    let now = now();
    let mut out: Vec<(String, Duration)> = holds()
        .into_iter()
        .filter(|(_, (until, _))| *until > now)
        .map(|(model, (until, _))| (model, Duration::from_secs(until - now)))
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests share one BLA_HOME and write the same file at once, so each works on a model name only it uses.
    fn model(prefix: &str) -> String {
        format!("{prefix}-{}", crate::util::random_hex(6))
    }

    #[test]
    fn a_refusal_holds_the_model_and_an_answer_ends_it() {
        let m = model("hold");
        assert_eq!(advise(&m), Advice::Go);
        refused(&m, Some(5));
        match advise(&m) {
            Advice::Wait(left) => assert!(left.as_secs() <= 5 && left.as_secs() > 0),
            other => panic!("expected a short wait, got {other:?}"),
        }
        answered(&m);
        assert_eq!(advise(&m), Advice::Go, "a model that answered is not held");
    }

    /// The point of the file: a refusal one agent met is known to all of them.
    #[test]
    fn every_agent_sees_the_same_hold() {
        let m = model("shared");
        refused(&m, Some(10));
        assert!(held_for(&m).is_some(), "another reader sees it without having been refused itself");
        assert!(waiting().iter().any(|(name, _)| name == &m));
    }

    /// A long hold is not worth sitting through; the caller should move to another model instead.
    #[test]
    fn a_long_hold_sends_the_caller_elsewhere() {
        let m = model("long");
        refused(&m, Some(600));
        match advise(&m) {
            Advice::Elsewhere(left) => assert!(left.as_secs() > PATIENCE),
            other => panic!("expected elsewhere, got {other:?}"),
        }
    }

    /// Several agents refused at once write in whatever order they like. The furthest hold has to win either
    /// way, or one of them talks the rest into trying early.
    #[test]
    fn the_furthest_hold_wins_whatever_order_it_arrived_in() {
        let m = model("order");
        refused(&m, Some(120));
        refused(&m, Some(5));
        match advise(&m) {
            Advice::Elsewhere(left) => assert!(left.as_secs() > PATIENCE, "the long hold stands, got {left:?}"),
            other => panic!("expected the longer hold to stand, got {other:?}"),
        }
        let n = model("order-reverse");
        refused(&n, Some(5));
        refused(&n, Some(120));
        assert!(matches!(advise(&n), Advice::Elsewhere(_)));
    }

    /// No Retry-After still means "not now": the gateway's own window is a minute.
    #[test]
    fn a_refusal_without_a_retry_after_still_holds() {
        let m = model("bare");
        refused(&m, None);
        assert!(held_for(&m).is_some());
    }

    /// The limit is per exact model string, so a hold on one must not quiet another.
    #[test]
    fn a_hold_is_per_exact_model() {
        let a = model("one");
        let b = model("two");
        refused(&a, Some(30));
        assert_eq!(advise(&b), Advice::Go);
    }

    #[test]
    fn an_empty_model_name_is_not_recorded() {
        refused("   ", Some(30));
        assert!(!waiting().iter().any(|(name, _)| name.trim().is_empty()));
    }

    /// Waiting must answer to the user's cancel rather than sleeping out the hold.
    #[test]
    fn cancelling_stops_the_wait() {
        let m = model("cancel");
        refused(&m, Some(30));
        let cancel = AtomicBool::new(true);
        assert!(!hold(&m, &cancel));
    }

    /// A model that was never held does not get a line every time it answers: this file is for refusals.
    #[test]
    fn answering_an_unheld_model_writes_nothing() {
        let m = model("quiet");
        answered(&m);
        // Counted for this model alone: other tests are appending to the same file at the same time, so the
        // file's total length says nothing.
        assert_eq!(lines().iter().filter(|l| l.model == m).count(), 0, "nothing to clear, so nothing written");
    }
}
