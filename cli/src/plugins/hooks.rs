//! Hooks: shell commands run at points of a session, configured like Claude Code's, so its hook scripts work:
//!
//! ```json
//! "hooks": {"PreToolUse": [{"matcher": "Bash|Write", "hooks": [{"type": "command", "command": "./check.sh", "timeout": 30}]}]}
//! ```
//!
//! Events: SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, Stop, SessionEnd. The hook gets a JSON
//! object on stdin (session_id, cwd, hook_event_name, tool_name, tool_input, tool_response, prompt).
//! Exit code 2 blocks, with stderr as the reason; exit 0 may print JSON: `{"decision": "block", "reason": …}`
//! or `{"hookSpecificOutput": {"permissionDecision": "allow" | "ask" | "deny", "permissionDecisionReason": …,
//! "additionalContext": …}}`. Plain stdout from SessionStart and UserPromptSubmit is added as context.

use crate::llm::Message;
use crate::plugin::{Decision, Plugin, Session, Tool, ToolOutput};
use crate::util;
use serde_json::{json, Value};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::time::Duration;

struct Hook {
    matcher: String,
    command: String,
    timeout: u64,
}

pub struct Hooks {
    events: Vec<(String, Vec<Hook>)>,
    start_context: Mutex<String>,
    stop_active: Mutex<bool>,
    /// How this session began: startup, resume, clear or compact. It was always reported as "startup", so a
    /// hook could not tell a fresh start from a conversation being picked up again.
    source: String,
    /// The session a plugin-announced event belongs to. Events from other plugins arrive without one, so the
    /// id and folder of the conversation in hand are remembered when it starts.
    current: Mutex<Option<(String, std::path::PathBuf)>>,
    /// This conversation's goal, so a `Stop` hook can be told it: a hook that should only check "done" while a goal
    /// is open could not tell otherwise, and would block every answer to a plain question.
    goals: Option<crate::plugins::plan::Goals>,
}

/// The tool's name as Claude Code spells it, so matchers written for it still match.
fn claude_name(tool: &str) -> String {
    let mut chars = tool.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

fn matches(matcher: &str, tool: &str) -> bool {
    let matcher = matcher.trim();
    if matcher.is_empty() || matcher == "*" {
        return true;
    }
    matcher.split('|').any(|m| {
        let m = m.trim();
        m.eq_ignore_ascii_case(tool) || util::glob_match(&m.to_lowercase(), &tool.to_lowercase(), false) || (m == "MultiEdit" && tool == "edit")
    })
}

/// This process's agent id and type, when it is an agent rather than a conversation.
fn agent_identity() -> Option<(String, String)> {
    let kind = std::env::var(crate::agent_type::ENV_PROFILE).ok().filter(|k| !k.is_empty())?;
    Some((crate::registry::self_id()?, kind))
}

struct Outcome {
    blocked: Option<String>,
    decision: Option<Decision>,
    context: String,
}

impl Hooks {
    /// `source` says how the session began, for the `SessionStart` event.
    pub fn with_source(config: &Value, source: &str) -> Hooks {
        let mut events = Vec::new();
        if let Some(map) = config.as_object() {
            for (event, groups) in map {
                let mut hooks = Vec::new();
                for group in groups.as_array().into_iter().flatten() {
                    let matcher = group["matcher"].as_str().unwrap_or("").to_string();
                    for h in group["hooks"].as_array().into_iter().flatten() {
                        if let Some(command) = h["command"].as_str() {
                            hooks.push(Hook { matcher: matcher.clone(), command: command.into(), timeout: h["timeout"].as_u64().unwrap_or(60).clamp(1, 600) });
                        }
                    }
                }
                events.push((event.clone(), hooks));
            }
        }
        Hooks {
            events,
            start_context: Mutex::new(String::new()),
            stop_active: Mutex::new(false),
            source: source.to_string(),
            current: Mutex::new(None),
            goals: None,
        }
    }

    /// Tells `Stop` hooks this conversation's open goal.
    pub fn with_goals(mut self, goals: Option<crate::plugins::plan::Goals>) -> Hooks {
        self.goals = goals;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.events.iter().all(|(_, h)| h.is_empty())
    }

    fn run(&self, event: &str, tool: Option<&str>, session: &Session, input: Value) -> Outcome {
        self.fire(event, tool, &session.id, session.cwd, input)
    }

    /// Whether an event about the conversation itself should fire in this process.
    ///
    /// Inside an agent, no. Hooks used to be switched off in agents altogether, and that was both too much and
    /// too little. Too little, because a `PreToolUse` hook is the user's guard — one that refuses `rm -rf`
    /// protected the chat and not the agents it started, so asking an agent to do a thing walked straight past
    /// it. Too much, because the reason for switching them off was only ever the session-level ones: a project
    /// whose `SessionStart` builds an index would have built it once per worker, eight times over for a swarm
    /// of eight. So the split is by event, not by process: what happens to a tool happens in every agent, and
    /// what happens to a conversation happens only in the conversation the user is having.
    fn about_the_conversation(&self) -> bool {
        crate::registry::self_id().is_none() || std::env::var_os(crate::agent_type::ENV_PROFILE).is_none()
    }

    /// Runs the hooks for an event. Split from `run` so an event announced by another plugin, which has no
    /// Session to hand, still reaches the same hooks with the same payload.
    fn fire(&self, event: &str, tool: Option<&str>, session_id: &str, cwd: &std::path::Path, mut input: Value) -> Outcome {
        let mut outcome = Outcome { blocked: None, decision: None, context: String::new() };
        let Some((_, hooks)) = self.events.iter().find(|(e, _)| e == event) else { return outcome };
        input["session_id"] = json!(session_id);
        input["cwd"] = json!(cwd);
        input["hook_event_name"] = json!(event);
        // Inside an agent, which one: the same two fields Claude Code passes, so a script can treat a helper
        // differently from the conversation — and a script written for Claude Code reads them unchanged.
        if let Some((id, kind)) = agent_identity() {
            input["agent_id"] = json!(id);
            input["agent_type"] = json!(kind);
        }
        let payload = input.to_string();
        let cancel = AtomicBool::new(false);
        for hook in hooks.iter().filter(|h| tool.map(|t| matches(&h.matcher, t)).unwrap_or(true)) {
            let (shell, flag) = util::shell();
            let mut cmd = Command::new(shell);
            cmd.arg(flag).arg(&hook.command).current_dir(cwd).env("BLA_PROJECT_DIR", cwd).env("CLAUDE_PROJECT_DIR", cwd);
            let done = match util::run(cmd, payload.as_bytes(), Duration::from_secs(hook.timeout), &cancel) {
                Ok(d) => d,
                Err(e) => {
                    outcome.context.push_str(&format!("(hook {} could not start: {e})\n", hook.command));
                    continue;
                }
            };
            let stdout = String::from_utf8_lossy(&done.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&done.stderr).trim().to_string();
            match done.code {
                Some(2) => {
                    outcome.blocked = Some(if stderr.is_empty() { format!("blocked by the hook {}", hook.command) } else { stderr });
                    return outcome;
                }
                Some(0) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&stdout) {
                        if v["decision"] == "block" || v["continue"] == false {
                            outcome.blocked = Some(v["reason"].as_str().or(v["stopReason"].as_str()).unwrap_or("blocked by a hook").to_string());
                            return outcome;
                        }
                        let specific = &v["hookSpecificOutput"];
                        let reason = specific["permissionDecisionReason"].as_str().unwrap_or_default().to_string();
                        let decision = match specific["permissionDecision"].as_str() {
                            Some("deny") => Some(Decision::Deny(if reason.is_empty() { "a hook denied it".into() } else { reason })),
                            Some("ask") => Some(Decision::Ask(reason)),
                            Some("allow") => Some(Decision::Allow),
                            _ => None,
                        };
                        // Several hooks: the strictest verdict wins.
                        if let Some(d) = decision {
                            outcome.decision = Some(match outcome.decision.take() {
                                Some(previous) => previous.strictest(d),
                                None => d,
                            });
                        }
                        if let Some(extra) = specific["additionalContext"].as_str() {
                            outcome.context.push_str(extra);
                            outcome.context.push('\n');
                        }
                    } else if !stdout.is_empty() {
                        outcome.context.push_str(&stdout);
                        outcome.context.push('\n');
                    }
                }
                _ if done.timed_out => outcome.context.push_str(&format!("(hook {} timed out)\n", hook.command)),
                _ => {}
            }
        }
        outcome
    }
}

/// Makes this the thing that runs the user's hooks for events other plugins announce, such as compaction. One
/// listener, because there is one set of hooks.
pub fn listen_for_events(hooks: std::sync::Arc<Hooks>) {
    crate::events::listen(Box::new(move |event, payload| {
        // An event can be announced before the session has started — the sweep that writes off what an earlier
        // run left behind happens as the registry is first read, which is before any plugin has been told there
        // is a conversation. Dropping those was silent and cost the one event that exists for exactly that
        // moment: `SubagentRetire`, whose whole purpose is tidying up after a run nobody was watching. So when
        // there is no session to name yet, the process says what it knows about itself instead.
        let (id, cwd) = match hooks.current.lock().unwrap().clone() {
            Some(known) => known,
            None => (
                crate::registry::self_id().unwrap_or_default(),
                std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
            ),
        };
        let outcome = hooks.fire(event, None, &id, &cwd, payload.clone());
        crate::events::Outcome {
            blocked: outcome.blocked,
            context: (!outcome.context.trim().is_empty()).then(|| outcome.context.trim().to_string()),
        }
    }));
}

impl Plugin for Hooks {
    fn name(&self) -> &str {
        "hooks"
    }
    fn description(&self) -> &str {
        "Your shell hooks at session start, prompt, tool calls and stop (Claude Code format); the tool ones run inside agents too"
    }
    fn session_start(&self, session: &Session) {
        // Recorded either way: an event another plugin announces still needs somewhere to fire from.
        *self.current.lock().unwrap() = Some((session.id.to_string(), session.cwd.to_path_buf()));
        if !self.about_the_conversation() {
            return;
        }
        let outcome = self.run("SessionStart", None, session, json!({"source": self.source}));
        *self.start_context.lock().unwrap() = outcome.context;
    }
    fn system_prompt(&self, _session: &Session, sections: &mut Vec<String>) {
        let context = self.start_context.lock().unwrap();
        if !context.trim().is_empty() {
            sections.push(format!("Context from session hooks:\n{}", context.trim()));
        }
    }
    fn user_prompt(&self, session: &Session, text: &mut String) -> Result<(), String> {
        *self.stop_active.lock().unwrap() = false;
        // An agent's "prompt" is the brief its parent wrote, not something the user typed.
        if !self.about_the_conversation() {
            return Ok(());
        }
        let outcome = self.run("UserPromptSubmit", None, session, json!({"prompt": text}));
        if let Some(reason) = outcome.blocked {
            return Err(format!("A hook refused the message: {reason}"));
        }
        if !outcome.context.trim().is_empty() {
            text.push_str(&format!("\n\n<hook-context>\n{}\n</hook-context>", outcome.context.trim()));
        }
        Ok(())
    }
    fn pre_tool(&self, session: &Session, tool: &dyn Tool, args: &mut Value) -> Decision {
        let outcome = self.run("PreToolUse", Some(tool.name()), session, json!({"tool_name": claude_name(tool.name()), "tool_input": args}));
        if let Some(reason) = outcome.blocked {
            return Decision::Deny(reason);
        }
        outcome.decision.unwrap_or(Decision::Allow)
    }
    fn post_tool(&self, session: &Session, tool: &dyn Tool, args: &Value, output: &mut ToolOutput) {
        let response = json!({"content": output.content, "is_error": output.is_error});
        let outcome = self.run("PostToolUse", Some(tool.name()), session, json!({"tool_name": claude_name(tool.name()), "tool_input": args, "tool_response": response}));
        if let Some(reason) = outcome.blocked {
            output.content.push_str(&format!("\n\n[Hook feedback: {reason}]"));
        } else if !outcome.context.trim().is_empty() {
            output.content.push_str(&format!("\n\n[Hook: {}]", outcome.context.trim()));
        }
    }
    fn turn_end(&self, session: &Session, messages: &[Message]) -> Option<String> {
        // A Stop hook is about the conversation being finished with. An agent's turn ending is its parent's
        // business, and `SubagentStop` is the event for it.
        if !self.about_the_conversation() {
            return None;
        }
        let active = *self.stop_active.lock().unwrap();
        let last = messages.last().map(|m| m.content.clone()).unwrap_or_default();
        let goal = self.goals.as_ref().and_then(|g| g.open());
        let outcome = self.run("Stop", None, session, json!({"stop_hook_active": active, "last_assistant_message": last, "goal": goal}));
        let reason = outcome.blocked?;
        *self.stop_active.lock().unwrap() = true;
        Some(format!("A stop hook says the task isn't finished: {reason}"))
    }
    fn session_end(&self, session: &Session) {
        if self.about_the_conversation() {
            let _ = self.run("SessionEnd", None, session, json!({"reason": "exit"}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hook could not tell a fresh start from a conversation picked up again: the source was always
    /// "startup", whatever had happened.
    #[test]
    fn the_session_start_source_is_what_actually_happened() {
        let config = json!({"SessionStart": [{"hooks": [{"command": "true"}]}]});
        assert_eq!(Hooks::with_source(&config, "resume").source, "resume");
        assert_eq!(Hooks::with_source(&config, "compact").source, "compact");
        assert_eq!(Hooks::with_source(&config, "startup").source, "startup");
    }

    use crate::plugins::core_tools::CoreTools;

    #[test]
    fn blocks_and_decides() {
        if cfg!(windows) {
            return;
        }
        let cwd = std::env::temp_dir();
        let session = Session { id: "s", cwd: &cwd, interactive: false, measured: None, measured_at: 0 };
        let hooks = Hooks::with_source(&json!({
            "PreToolUse": [
                {"matcher": "Bash", "hooks": [{"type": "command", "command": "grep -q 'rm -rf' && { echo 'no rm -rf' >&2; exit 2; } || exit 0"}]},
                {"matcher": "Write|Edit", "hooks": [{"type": "command", "command": "echo '{\"hookSpecificOutput\": {\"permissionDecision\": \"ask\", \"permissionDecisionReason\": \"check\"}}'"}]}
            ],
            "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "echo extra"}]}]
        }), "startup");
        let tools = CoreTools::new().tools();
        let bash = tools.iter().find(|t| t.name() == "bash").unwrap();
        let write = tools.iter().find(|t| t.name() == "write").unwrap();
        assert_eq!(hooks.pre_tool(&session, bash.as_ref(), &mut json!({"command": "rm -rf /"})), Decision::Deny("no rm -rf".into()));
        assert_eq!(hooks.pre_tool(&session, bash.as_ref(), &mut json!({"command": "ls"})), Decision::Allow);
        assert_eq!(hooks.pre_tool(&session, write.as_ref(), &mut json!({"path": "a"})), Decision::Ask("check".into()));
        let mut text = "hi".to_string();
        hooks.user_prompt(&session, &mut text).unwrap();
        assert!(text.contains("<hook-context>\nextra\n</hook-context>"));
    }

    /// A `Stop` hook is how a user makes a command decide "done", and it has to know whether a goal is open: without
    /// that, a hook running the tests would also stop the agent from answering a plain question.
    #[test]
    fn a_stop_hook_is_told_the_open_goal() {
        if cfg!(windows) {
            return;
        }
        let cwd = std::env::temp_dir();
        let session = Session { id: "s", cwd: &cwd, interactive: false, measured: None, measured_at: 0 };
        let plan = crate::plugins::plan::Plan::new();
        let hooks = Hooks::with_source(
            &json!({"Stop": [{"hooks": [{"command": "grep -q '\"goal\":\"tests pass\"' && { echo 'tests still fail' >&2; exit 2; } || exit 0"}]}]}),
            "startup",
        )
        .with_goals(Some(plan.goals()));
        assert!(hooks.turn_end(&session, &[]).is_none(), "no goal open: a plain answer may end");
        plan.goals().start("tests pass");
        let blocked = hooks.turn_end(&session, &[]).expect("with the goal open, the hook decides");
        assert!(blocked.contains("tests still fail"), "{blocked}");
    }
}
