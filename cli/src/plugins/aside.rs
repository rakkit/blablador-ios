//! `/btw`: a question asked on the side, answered without becoming part of the conversation.
//!
//! Some questions are about the work without being the work — "which of these two is the branch I was on?",
//! "what does that flag do again?". Asked as an ordinary message they cost what every later message costs,
//! because the question and its answer sit in the context for the rest of the session and are sent again with
//! every request. Asked in another terminal they cost nothing, but then they cannot see what is on screen,
//! which is usually the whole point of asking.
//!
//! So the question is answered *from* the conversation and kept *out* of it: the model is given the history as
//! it stands, plus the question, and neither the question nor the answer is written to the session. The answer
//! is printed and gone. The apps have had this as `/btw` for a while
//! ([desktop/src/aside.rs](../../../desktop/src/aside.rs)); this is the same idea where the conversation is a
//! file rather than a window.
//!
//! No tools. An aside that can run commands is not an aside, it is a turn — and a turn belongs in the
//! conversation, where it can be seen and undone.

use crate::llm::Message;
use crate::plugin::{CommandResult, CommandSpec, Ctx, Plugin};

/// How much of the conversation an aside is given, as a share of the model's window. The answer and the
/// question itself have to fit in what is left, and an aside is a short question by nature.
const SHARE: u64 = 2;

const SYSTEM: &str = "You are answering a question the user asked on the side, while working on something else. The conversation so far is \
for context: answer the question from it, briefly and directly, and do not carry on with the work or offer to. Your answer is shown once \
and is not kept, so say the thing itself rather than referring to what you will do next.";

pub struct Aside;

impl Plugin for Aside {
    fn name(&self) -> &str {
        "aside"
    }
    fn description(&self) -> &str {
        "/btw: a question answered from the conversation without being added to it"
    }
    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec { name: "btw".into(), help: "ask something on the side; it is not kept in the conversation".into() }]
    }
    fn command(&self, ctx: &Ctx, name: &str, args: &str, messages: &mut Vec<Message>) -> Option<Result<CommandResult, String>> {
        if name != "btw" {
            return None;
        }
        let question = args.trim();
        if question.is_empty() {
            return Some(Err("Ask something: /btw WHAT YOU WANT TO KNOW".into()));
        }
        // Read, never written. `messages` is the session's own list, and the whole point is that what happens
        // here leaves no trace in it.
        let window = crate::context::resolve(ctx.model, ctx.provider.context_length(ctx.model));
        let text = crate::plugins::compaction::transcript_within(messages, window / SHARE, crate::tokens::ratio(ctx.model));
        let asked = format!("The conversation so far:\n\n{text}\n\nThe question, asked on the side: {question}");
        Some(match ctx.provider.complete(ctx.model, SYSTEM, &asked) {
            Ok(answer) if answer.trim().is_empty() => Err("The answer came back empty.".into()),
            Ok(answer) => Ok(CommandResult::Output(answer.trim().to_string())),
            Err(e) => Err(e),
        })
    }
}
