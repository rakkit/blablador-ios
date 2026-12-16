//! Asking the user a question with options, instead of burying one in a paragraph.
//!
//! bla's only structured prompt was the permission dialog. An agent that needed a decision wrote a wall of text
//! with the choices somewhere inside it and waited for the next message — which is how a question gets missed.
//!
//! It is a tool rather than part of the loop so `--no-plugin ask` turns it off, and so an agent's capability
//! profile can withhold it. A child must never have it: its stdin is closed and there is nobody to answer, so in
//! any run that cannot ask it declines at once and says what it wanted to know, rather than blocking a swarm for
//! twenty minutes on a question nobody will see.

use crate::plugin::{Kind, Plugin, Tool, ToolCtx, ToolOutput};
use serde_json::{json, Value};
use std::sync::Arc;

/// At most this many options: past a handful a question is a menu, and a menu is a sign the question is wrong.
const MOST: usize = 4;

/// What an answer looks like coming back. Separate from the tool so it can be checked without a terminal.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub text: String,
    pub options: Vec<String>,
}

impl Question {
    /// Reads the arguments, or says what is wrong with them.
    pub fn read(args: &Value) -> Result<Question, String> {
        let text = args["question"].as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("Ask something.")?;
        let options: Vec<String> = args["options"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        if options.len() < 2 {
            return Err("Give at least two options, or just write the question in your reply instead.".into());
        }
        if options.len() > MOST {
            return Err(format!("Give at most {MOST} options. More than that is a menu, not a question."));
        }
        let mut seen = options.clone();
        seen.sort();
        seen.dedup();
        if seen.len() != options.len() {
            return Err("Two options say the same thing.".into());
        }
        Ok(Question { text: text.to_string(), options })
    }

    /// The question as the user sees it when there is no window to draw one in.
    pub fn written(&self) -> String {
        let lines: Vec<String> = self.options.iter().enumerate().map(|(i, o)| format!("  {}. {o}", i + 1)).collect();
        format!("{}\n{}", self.text, lines.join("\n"))
    }
}

struct AskTool;

impl Tool for AskTool {
    fn name(&self) -> &str {
        "ask_user"
    }
    fn description(&self) -> &str {
        "Ask the user a question with two to four options, when you genuinely cannot choose: the answer changes what you do \
         next, and guessing wrong would waste the work. Not for choices with an obvious default, and not for asking \
         permission — a tool that needs it asks for itself."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "question": {"type": "string", "description": "The whole question, standing on its own"},
            "options": {"type": "array", "items": {"type": "string"}, "description": "Two to four short, distinct answers"}
        }, "required": ["question", "options"]})
    }
    /// Asking changes nothing, so no permission rule has to cover it.
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn subject(&self, args: &Value) -> Option<String> {
        args["question"].as_str().map(String::from)
    }
    fn summary(&self, args: &Value) -> String {
        crate::util::clip(args["question"].as_str().unwrap_or_default(), 60).to_string()
    }
    /// Never reached in a chat: the loop recognises this tool and asks for it, because only the loop can reach
    /// the terminal. Running it directly means nothing was there to ask.
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        match Question::read(args) {
            Ok(question) => answer(&question, None),
            Err(why) => ToolOutput::err(why),
        }
    }
}

/// Whether this tool call is a question for the user, and whether it is a sensible one. The agent loop asks
/// before running the tool, since the tool itself is given no way to reach the terminal.
pub fn wanted(tool: &str, args: &Value) -> Option<Result<Question, String>> {
    (tool == "ask_user").then(|| Question::read(args))
}

/// Turns whatever the user said, or said nothing, into the tool's result.
pub fn answer(question: &Question, chosen: Option<String>) -> ToolOutput {
    match chosen {
        Some(answer) => ToolOutput::ok(format!("The user chose: {answer}")),
        // No one to answer: say what was wanted and get on, rather than hold the turn open on a question that
        // nobody will ever see.
        None => ToolOutput::err(format!(
            "Nobody can answer here, so this is for you to decide. The question was:\n{}\nPick the most reasonable option, say \
             which you picked and why, and carry on.",
            question.written()
        )),
    }
}

pub struct Ask;

impl Plugin for Ask {
    fn name(&self) -> &str {
        "ask"
    }
    fn description(&self) -> &str {
        "ask_user: put a question to the user with a few options instead of burying it in a paragraph"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(AskTool)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_needs_a_real_choice() {
        assert!(Question::read(&json!({"question": "", "options": ["a", "b"]})).is_err());
        assert!(Question::read(&json!({"question": "Which?"})).is_err(), "no options is not a question with options");
        assert!(Question::read(&json!({"question": "Which?", "options": ["only one"]})).is_err());
        let many: Vec<String> = (0..MOST + 1).map(|i| format!("option {i}")).collect();
        assert!(Question::read(&json!({"question": "Which?", "options": many})).is_err(), "a menu is not a question");
        assert!(Question::read(&json!({"question": "Which?", "options": ["same", "same"]})).is_err());
        let ok = Question::read(&json!({"question": " Rebase or merge? ", "options": [" Rebase ", "Merge"]})).unwrap();
        assert_eq!(ok.text, "Rebase or merge?");
        assert_eq!(ok.options, vec!["Rebase".to_string(), "Merge".to_string()]);
    }

    /// The loop recognises the tool and asks for it, because a tool is handed a folder and a cancel flag and
    /// never the terminal. Anything else goes through its own `run`.
    #[test]
    fn only_a_question_is_taken_out_of_the_loop() {
        let args = json!({"question": "Rebase or merge?", "options": ["Rebase", "Merge"]});
        assert!(wanted("read", &args).is_none(), "an ordinary tool runs as itself");
        let question = wanted("ask_user", &args).expect("this one is asked for").expect("and it is a sound question");
        assert_eq!(question.options.len(), 2);
        // A badly formed question is refused here, before anything is put on the screen.
        assert!(wanted("ask_user", &json!({"question": "One?", "options": ["only"]})).unwrap().is_err());
    }

    /// Nobody to answer is not a failure to retry: the model is told to decide and carry on, with the question
    /// in front of it, rather than asking again into the same silence.
    #[test]
    fn with_nobody_to_answer_the_model_is_told_to_decide() {
        let q = Question { text: "Rebase or merge?".into(), options: vec!["Rebase".into(), "Merge".into()] };
        let chosen = answer(&q, Some("Merge".into()));
        assert!(!chosen.is_error);
        assert!(chosen.content.contains("Merge"));
        let nobody = answer(&q, None);
        assert!(nobody.is_error, "so the model does not read it as an answer");
        assert!(nobody.content.contains("for you to decide") && nobody.content.contains("Rebase or merge?"));
    }

    /// Where there is no window, the question still has to be readable on its own.
    #[test]
    fn the_written_form_stands_alone() {
        let q = Question { text: "Rebase or merge?".into(), options: vec!["Rebase".into(), "Merge".into()] };
        let written = q.written();
        assert!(written.starts_with("Rebase or merge?"));
        assert!(written.contains("1. Rebase") && written.contains("2. Merge"));
    }
}
