//! Compaction: when the conversation grows past `compactAt` characters, the model summarises everything but the
//! recent part, and the summary replaces it. `/compact` does it now. The rewrite is logged, so resuming works.

use crate::llm::Message;
use crate::plugin::{CommandResult, CommandSpec, Ctx, Plugin};
use crate::util;
use serde_json::json;

const KEEP_CHARS: usize = 40_000;

const SUMMARY_PROMPT: &str = "You summarise a coding session so it can continue with only your summary. Keep: the user's goals and \
requests in their words, the limits and corrections they set (these still hold), decisions and their reasons, files changed and \
how, commands and test results that matter, errors met and how they were solved, and what is left to do. Say which request is \
still open, word for word; requests already answered are history. Be specific (paths, names, numbers); leave out chatter. Write \
plain text. Only summarise: don't carry on the work.";

pub struct Compaction {
    /// The budget the conversation may fill, in tokens, and whether it is applied at all.
    pub settings: crate::config::Settings,
    /// The size at which compaction last failed or didn't help: no new try until the history grows past it.
    pub gave_up_at: std::sync::Mutex<u64>,
}

impl Compaction {
    pub fn new(settings: crate::config::Settings) -> Compaction {
        Compaction { settings, gave_up_at: std::sync::Mutex::new(0) }
    }

    /// How many tokens the conversation is worth, and how many it is allowed.
    ///
    /// The count leans on the endpoint's own figure for everything it has already seen and estimates only
    /// what has been added since, at the ratio measured for this model. Counting bytes instead — which is
    /// what this did before — made the trigger depend on the language the user writes in.
    fn tokens_and_limit(&self, ctx: &Ctx, messages: &[Message]) -> (u64, u64) {
        let ratio = crate::tokens::ratio(ctx.model);
        let at = ctx.session.measured_at;
        let used = match ctx.session.measured {
            // The anchor covered the system prompt and tools as well, so only the tail is guessed at.
            Some(measured) if messages.len() >= at => {
                measured + crate::tokens::estimate_at(ratio, messages.iter().skip(at).map(|m| m.size() as u64).sum())
            }
            _ => crate::tokens::estimate_at(ratio, messages.iter().map(|m| m.size() as u64).sum()),
        };
        let window = crate::context::resolve(ctx.model, ctx.provider.context_length(ctx.model));
        (used, self.settings.compact_limit(window))
    }
}

/// Drops the oldest messages until what is left fits `limit` tokens, and says how many went.
///
/// The blunt alternative to summarising: instant and needs no model, but what goes is gone from the
/// conversation. The cut never lands on a tool result, so no result is left without the call it answers.
pub fn trim_to(messages: &mut Vec<Message>, limit: u64, ratio: f64) -> usize {
    let tokens = |m: &Message| crate::tokens::estimate_at(ratio, m.size() as u64);
    if messages.iter().map(tokens).sum::<u64>() <= limit {
        return 0;
    }
    // Walk back from the newest, keeping what fits, and stop at a message that is not a tool result.
    let mut kept = 0u64;
    let mut cut = messages.len();
    for (i, m) in messages.iter().enumerate().rev() {
        let next = kept + tokens(m);
        if next > limit && cut < messages.len() {
            break;
        }
        kept = next;
        if m.role != "tool" {
            cut = i;
        }
        if kept > limit {
            break;
        }
    }
    if cut == 0 || cut >= messages.len() {
        return 0;
    }
    messages.drain(..cut);
    cut
}

/// Where the kept tail starts: never at a tool result, so every result keeps the call it answers.
/// A long single task (one user message, many tool calls) can be cut before any assistant message.
fn cut_point(messages: &[Message], keep: usize) -> Option<usize> {
    let mut size = 0;
    let mut cut = None;
    for (i, m) in messages.iter().enumerate().rev() {
        size += m.size();
        if m.role != "tool" && i > 0 {
            cut = Some(i);
            if size >= keep {
                break;
            }
        }
    }
    cut
}

/// The messages as text for the summariser, with each one cut to `each` characters (tool results to a
/// quarter of that, tool arguments to a sixteenth, since those are the longest and the least worth
/// keeping whole). This is lossy by design: what is past the cut never reaches the summary.
fn transcript(messages: &[Message], each: usize) -> String {
    let mut out = String::new();
    for m in messages {
        match m.role.as_str() {
            "tool" => out.push_str(&format!("[tool result]\n{}\n\n", util::clip(&m.content, each / 4))),
            role => {
                out.push_str(&format!("[{role}]\n{}\n", util::clip(&m.content, each)));
                for c in &m.tool_calls {
                    out.push_str(&format!("(calls {} {})\n", c.name, util::clip(&c.arguments, each / 16)));
                }
                out.push('\n');
            }
        }
    }
    out
}

/// A transcript that fits `budget` tokens, cutting each message harder until it does.
///
/// Without this the summary request was simply sent and hoped for: a conversation of many ordinary
/// messages does not shrink when each is cut to 8,000 characters, so a small model was handed far more
/// than it could read and refused it — taking the compaction, and the user's own request, down with it.
pub fn transcript_within(messages: &[Message], budget: u64, ratio: f64) -> String {
    let fits = |text: &str| crate::tokens::estimate_at(ratio, text.len() as u64) <= budget;
    // First cut each message harder. That is enough when the size comes from a few enormous messages.
    let mut each = 8_000;
    while each > 250 {
        let text = transcript(messages, each);
        if fits(&text) {
            return text;
        }
        each /= 2;
    }
    // Still too big, so the size comes from the sheer number of messages and no amount of cutting each
    // one will do it. The oldest are left out, and the summary is told they were, so it does not present
    // a partial history as a whole one.
    let mut from = 0usize;
    while from + 1 < messages.len() {
        let text = format!("[earlier messages left out: too many to summarise at once]\n\n{}", transcript(&messages[from..], each));
        if fits(&text) {
            return text;
        }
        from += ((messages.len() - from) / 4).max(1);
    }
    transcript(&messages[messages.len().saturating_sub(1)..], each)
}

pub fn compact(ctx: &Ctx, messages: &mut Vec<Message>, keep: usize) -> Result<usize, String> {
    let Some(cut) = cut_point(messages, keep) else { return Err("The conversation is too short to compact.".into()) };
    // The summary has to be written by this model, so what is sent must fit this model: half the window,
    // leaving room for the summary itself to come back.
    let window = crate::context::resolve(ctx.model, ctx.provider.context_length(ctx.model));
    let text = transcript_within(&messages[..cut], window / 2, crate::tokens::ratio(ctx.model));
    let summary = ctx.provider.complete(ctx.model, SUMMARY_PROMPT, &text)?;
    if summary.trim().is_empty() {
        return Err("The summary came back empty.".into());
    }
    let mut next = vec![Message::user(format!("Summary of the conversation so far (earlier messages were compacted). Carry on from it: don't redo finished work or \
         answer requests it says were answered; the open request, and any newer message after this one, is the task.\n\n{}", summary.trim()))];
    next.extend_from_slice(&messages[cut..]);
    *messages = next;
    Ok(cut)
}

impl Plugin for Compaction {
    fn name(&self) -> &str {
        "compaction"
    }
    fn description(&self) -> &str {
        "Summarises long conversations so they fit the model's context"
    }
    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec { name: "compact".into(), help: "summarise the conversation so far to save context".into() }]
    }
    fn before_request(&self, ctx: &Ctx, messages: &mut Vec<Message>) -> bool {
        if !self.settings.auto_compact {
            return false;
        }
        let (used, limit) = self.tokens_and_limit(ctx, messages);
        let mut gave_up = self.gave_up_at.lock().unwrap();
        if used <= limit || used <= *gave_up + *gave_up / 5 {
            return false;
        }
        // Hooks get a say before the conversation is summarised, and are told afterwards how much it saved.
        // Compaction is a plugin and so are hooks, so this goes through the core's event bus.
        let before = messages.len();
        let refused = crate::events::emit(
            "PreCompact",
            &json!({"trigger": "auto", "model": ctx.model, "tokens": used, "limit": limit, "messages": before}),
        );
        if let Some(why) = refused.blocked {
            // A hook refusing compaction means the conversation stays as it is, so do not come straight back
            // and ask again on the next request.
            let _ = why;
            *gave_up = used;
            return false;
        }
        let ok = compact(ctx, messages, KEEP_CHARS).is_ok();
        let (after, _) = self.tokens_and_limit(ctx, messages);
        crate::events::emit(
            "PostCompact",
            &json!({"trigger": "auto", "model": ctx.model, "before": used, "after": after, "messages_before": before, "messages_after": messages.len()}),
        );
        // Summarising is not guaranteed to be enough — a long kept tail can still be over on a small
        // model. Rather than send a request that will be refused, drop the oldest of what is left.
        if after > limit {
            let dropped = trim_to(messages, limit, crate::tokens::ratio(ctx.model));
            if dropped > 0 {
                return true;
            }
        }
        if !ok || after > limit {
            *gave_up = used.max(after);
        }
        ok
    }
    fn command(&self, ctx: &Ctx, name: &str, _args: &str, messages: &mut Vec<Message>) -> Option<Result<CommandResult, String>> {
        if name != "compact" {
            return None;
        }
        Some(compact(ctx, messages, 0).map(|n| CommandResult::Output(format!("Compacted {n} messages into a summary."))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_cuts_at_a_tool_result() {
        let mut messages = vec![Message::user("a")];
        messages.push(Message { role: "assistant".into(), content: "x".repeat(100), ..Default::default() });
        messages.push(Message::user("b"));
        messages.push(Message { role: "assistant".into(), tool_calls: vec![Default::default()], ..Default::default() });
        messages.push(Message::tool("1", "y".repeat(50)));
        assert_eq!(cut_point(&messages, 10), Some(3));
        assert_eq!(cut_point(&messages, 1000), Some(1));
        assert_eq!(cut_point(&messages[..1], 0), None);
    }

    /// The bug the token budget fixes: the old threshold was a fixed number of bytes, so the same setting
    /// meant "never compact" on a small model and "compact far too early" on a large one.
    #[test]
    fn the_budget_follows_the_model_rather_than_a_fixed_size() {
        let settings = crate::config::Settings::default();
        // A conversation of roughly 60,000 tokens, which the old 240,000-byte threshold never caught.
        let used = 60_000u64;
        // It does not fit a 32K model and must be summarised.
        assert!(used > settings.compact_limit(32_000), "must compact well before a 32K window overflows");
        // The same conversation is nowhere near filling a 1M one, so it is left alone.
        assert!(used < settings.compact_limit(1_000_000), "must not compact a conversation a 1M window holds easily");
    }

    /// Truncating is the blunt option: the oldest go, the newest stay, and a tool result is never
    /// orphaned from the call it answers.
    #[test]
    fn truncating_drops_the_oldest_and_keeps_the_tail() {
        let big = |role: &str, n: usize| Message { role: role.into(), content: "x".repeat(n), ..Default::default() };
        let mut messages = vec![big("user", 4_000), big("assistant", 4_000), big("user", 4_000), big("assistant", 400)];
        // Four bytes a token, so this is 1,000 + 1,000 + 1,000 + 100 tokens; a 1,200 budget keeps the end.
        let dropped = trim_to(&mut messages, 1_200, 4.0);
        assert!(dropped > 0, "something had to go");
        let left: u64 = messages.iter().map(|m| m.size() as u64 / 4).sum();
        assert!(left <= 1_200, "what is left must fit, got {left}");
        assert_eq!(messages.last().unwrap().content.len(), 400, "the newest message is always kept");
    }

    #[test]
    fn truncating_a_conversation_that_already_fits_changes_nothing() {
        let mut messages = vec![Message::user("short"), Message::user("also short")];
        assert_eq!(trim_to(&mut messages, 10_000, 4.0), 0);
        assert_eq!(messages.len(), 2);
    }

    #[test]
    fn a_tool_result_is_never_left_without_its_call() {
        let mut messages = vec![
            Message::user("x".repeat(8_000).as_str()),
            Message { role: "assistant".into(), tool_calls: vec![Default::default()], ..Default::default() },
            Message::tool("1", "y".repeat(8_000)),
            Message::user("newest"),
        ];
        trim_to(&mut messages, 500, 4.0);
        assert_ne!(messages.first().map(|m| m.role.as_str()), Some("tool"), "a result cannot be first: {messages:?}");
    }

    /// The bug: a conversation of many ordinary messages does not shrink when each is cut to 8,000
    /// characters, so the summary request was larger than the model could read and was refused.
    #[test]
    fn the_summary_request_is_cut_down_until_it_fits_the_model() {
        let many: Vec<Message> = (0..300).map(|i| Message::user(format!("message {i} ").repeat(40).as_str())).collect();
        let loose = transcript(&many, 8_000);
        assert!(crate::tokens::estimate_at(4.0, loose.len() as u64) > 16_000, "the naive transcript is too big to send");
        let fitted = transcript_within(&many, 16_000, 4.0);
        assert!(crate::tokens::estimate_at(4.0, fitted.len() as u64) <= 16_000, "but what is sent fits the budget");
        assert!(fitted.contains("earlier messages left out"), "and says it is partial: {}", &fitted[..80]);
    }

    /// Even an absurd budget must produce something sendable rather than loop or return the lot.
    #[test]
    fn a_tiny_budget_still_produces_a_transcript_that_fits_or_nearly() {
        let many: Vec<Message> = (0..50).map(|i| Message::user(format!("message {i}").as_str())).collect();
        let text = transcript_within(&many, 20, 4.0);
        assert!(!text.is_empty());
        assert!(text.len() < 2_000, "it came down to the last message or two, got {}", text.len());
    }

    #[test]
    fn turning_auto_compaction_off_leaves_the_conversation_alone() {
        let off: crate::config::Settings = serde_json::from_value(serde_json::json!({"autoCompact": false})).unwrap();
        assert!(!Compaction::new(off).settings.auto_compact);
    }
}
