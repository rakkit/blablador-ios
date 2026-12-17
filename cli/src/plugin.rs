//! Everything is a plugin. A plugin contributes tools, model providers and commands, and hooks into the
//! turn: the system prompt, the user's prompt, each request, each tool call and the end of a turn.
//! The `Host` holds the plugins in order and dispatches to them; the core loop only talks to the host.

use crate::llm::{Message, Provider};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// What a tool call does, for permission rules and plan mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Only looks: runs in parallel with other reads, allowed in plan mode.
    Read,
    /// Changes files.
    Write,
    /// Runs programs.
    Exec,
    /// Changes bla's own state (memory, a plan): allowed without asking.
    Internal,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> ToolOutput {
        ToolOutput { content: content.into(), is_error: false }
    }

    pub fn err(content: impl Into<String>) -> ToolOutput {
        ToolOutput { content: content.into(), is_error: true }
    }
}

pub struct ToolCtx<'a> {
    pub cwd: &'a Path,
    pub cancel: &'a AtomicBool,
}

pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    /// JSON Schema of the arguments.
    fn parameters(&self) -> Value;
    fn kind(&self, args: &Value) -> Kind;
    /// What permission rules match against: the command for bash, the path for file tools.
    fn subject(&self, _args: &Value) -> Option<String> {
        None
    }
    /// One line for the terminal.
    fn summary(&self, args: &Value) -> String {
        self.subject(args).unwrap_or_default()
    }
    /// A tool whose read-only or harmless nature is only a claim from outside (an MCP server's hint): it asks the
    /// first time in default mode unless an allow rule covers it, and "always" remembers it per tool.
    fn asks_first(&self) -> bool {
        false
    }
    /// This call always asks first, whatever the mode but yolo, and plan mode refuses it: for a call that installs
    /// gigabytes, which the user agrees to each time rather than once.
    fn always_asks(&self, _args: &Value) -> bool {
        false
    }
    /// Why a write with no path asks in default mode, in the tool's own words. None: the usual reason (memory and
    /// skills change what bla remembers in every session).
    fn ask_reason(&self, _args: &Value) -> Option<String> {
        None
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput;
}

/// A plugin's verdict on a tool call. The strictest verdict of all plugins wins: Deny, then Ask, then Allow.
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    Allow,
    Ask(String),
    Deny(String),
}

impl Decision {
    fn rank(&self) -> u8 {
        match self {
            Decision::Allow => 0,
            Decision::Ask(_) => 1,
            Decision::Deny(_) => 2,
        }
    }

    pub fn strictest(self, other: Decision) -> Decision {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }
}

/// Plugins get what they need from these; not every built-in plugin reads every field.
#[allow(dead_code)]
pub struct Session<'a> {
    pub id: &'a str,
    pub cwd: &'a Path,
    pub interactive: bool,
    /// The endpoint's own token count for the first `measured_at` messages, when that measurement was
    /// taken on the model now in use. Lets a plugin anchor a count instead of estimating all of it.
    pub measured: Option<u64>,
    pub measured_at: usize,
}

#[allow(dead_code)]
/// What `before_request` and commands get: the model to ask for small jobs, and the cancel flag.
pub struct Ctx<'a> {
    pub session: &'a Session<'a>,
    pub provider: &'a dyn Provider,
    pub model: &'a str,
    pub cancel: &'a AtomicBool,
}

#[allow(dead_code)]
pub enum Event<'a> {
    TurnStart { turn: usize },
    ToolStart { name: &'a str, args: &'a Value },
    ToolEnd { name: &'a str, args: &'a Value, output: &'a ToolOutput },
    TurnEnd { turn: usize },
}

pub struct CommandSpec {
    pub name: String,
    pub help: String,
}

pub enum CommandResult {
    /// Shown to the user.
    Output(String),
    /// Sent to the model as the user's message.
    Prompt(String),
}

pub trait Plugin: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;

    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        Vec::new()
    }
    fn providers(&self) -> Vec<Arc<dyn Provider>> {
        Vec::new()
    }
    fn commands(&self) -> Vec<CommandSpec> {
        Vec::new()
    }

    fn session_start(&self, _session: &Session) {}
    /// Adds sections to the system prompt. Called once per session, so the prompt stays cacheable.
    fn system_prompt(&self, _session: &Session, _sections: &mut Vec<String>) {}
    /// May rewrite the user's message, or refuse it with a reason.
    fn user_prompt(&self, _session: &Session, _text: &mut String) -> Result<(), String> {
        Ok(())
    }
    /// May change the history before it is sent; returns true when it did, so the change is logged.
    fn before_request(&self, _ctx: &Ctx, _messages: &mut Vec<Message>) -> bool {
        false
    }
    /// Whether this plugin, as it stands now, asks about a command only for the parts that can't be undone (default
    /// mode), so "always" need remember only those.
    fn asks_only_irreversible(&self) -> bool {
        false
    }
    /// Judges a tool call and may rewrite its arguments.
    fn pre_tool(&self, _session: &Session, _tool: &dyn Tool, _args: &mut Value) -> Decision {
        Decision::Allow
    }
    fn post_tool(&self, _session: &Session, _tool: &dyn Tool, _args: &Value, _output: &mut ToolOutput) {}
    /// When the model stops: Some(message) keeps the turn going with that message.
    fn turn_end(&self, _session: &Session, _messages: &[Message]) -> Option<String> {
        None
    }
    /// Whether a goal the user set is still open, which lets the turn use the goal's step budget rather than the
    /// ordinary one (the plan plugin's `/goal`).
    fn goal_open(&self, _session: &Session) -> bool {
        false
    }
    fn event(&self, _session: &Session, _event: &Event) {}
    /// Handles `/name args` when it owns the command; None when it doesn't.
    fn command(&self, _ctx: &Ctx, _name: &str, _args: &str, _messages: &mut Vec<Message>) -> Option<Result<CommandResult, String>> {
        None
    }
    /// Handles `/name args` at once, even while an answer is being written, for a command that only changes a setting
    /// (`/yolo`): queued behind the answer it is meant to change, it would come too late. What to tell the user.
    fn command_now(&self, _name: &str, _args: &str) -> Option<Result<String, String>> {
        None
    }
    fn session_end(&self, _session: &Session) {}
}

/// Runs a command at once from another thread (the chat window's), when a plugin takes it that way.
pub type Immediate = Arc<dyn Fn(&str, &str) -> Option<Result<String, String>> + Send + Sync>;

pub struct Host {
    pub plugins: Vec<Arc<dyn Plugin>>,
    tools: Vec<Arc<dyn Tool>>,
    providers: Vec<Arc<dyn Provider>>,
    pub warnings: Vec<String>,
}

impl Host {
    /// The plugins, narrowed to what this process's agent type lets it see (nothing is narrowed in a conversation).
    pub fn new(plugins: Vec<Arc<dyn Plugin>>) -> Host {
        Host::filtered(plugins, crate::agent_type::ToolFilter::from_env().as_ref())
    }

    /// The plugins with only the tools `filter` allows. A plugin that offers tools and has none left is not loaded
    /// at all — its descriptions and its part of the system prompt would only cost tokens — while a plugin that
    /// offers none (permissions, hooks, the provider, context) always stays: those are how the agent behaves, not
    /// what it can call.
    pub fn filtered(plugins: Vec<Arc<dyn Plugin>>, filter: Option<&crate::agent_type::ToolFilter>) -> Host {
        let plugins: Vec<Arc<dyn Plugin>> = match filter {
            None => plugins,
            Some(f) => plugins
                .into_iter()
                .filter(|p| {
                    // Only bla's own plugins are unloaded. An external plugin may carry the user's policy hooks
                    // (pre_tool, post_tool, turn_end) beside its tools: it stays, with only its tools filtered.
                    let own = crate::plugins::BUILT_IN.iter().any(|(name, _)| *name == p.name());
                    let offered = p.tools();
                    !own || offered.is_empty() || offered.iter().any(|t| f.allows(t.name()))
                })
                .collect(),
        };
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        let mut providers = Vec::new();
        let mut warnings = Vec::new();
        for plugin in &plugins {
            for tool in plugin.tools().into_iter().filter(|t| filter.is_none_or(|f| f.allows(t.name()))) {
                if tools.iter().any(|t| t.name() == tool.name()) {
                    warnings.push(format!("{}: tool {} is already provided by another plugin", plugin.name(), tool.name()));
                } else {
                    tools.push(tool);
                }
            }
            providers.extend(plugin.providers());
        }
        Host { plugins, tools, providers, warnings }
    }

    pub fn tool(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.tools.iter().find(|t| t.name() == name)
    }

    pub fn tools(&self) -> &[Arc<dyn Tool>] {
        &self.tools
    }

    pub fn provider(&self, name: &str) -> Option<Arc<dyn Provider>> {
        self.providers.iter().find(|p| p.name() == name).or_else(|| self.providers.first()).cloned()
    }

    pub fn schemas(&self) -> Vec<Value> {
        self.tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {"name": t.name(), "description": t.description(), "parameters": t.parameters()}
                })
            })
            .collect()
    }

    pub fn commands(&self) -> Vec<(String, CommandSpec)> {
        self.plugins.iter().flat_map(|p| p.commands().into_iter().map(|c| (p.name().to_string(), c))).collect()
    }

    pub fn session_start(&self, session: &Session) {
        for p in &self.plugins {
            p.session_start(session);
        }
    }

    pub fn system_prompt(&self, session: &Session, base: String) -> String {
        let mut sections = vec![base];
        for p in &self.plugins {
            p.system_prompt(session, &mut sections);
        }
        sections.retain(|s| !s.trim().is_empty());
        sections.join("\n\n")
    }

    pub fn user_prompt(&self, session: &Session, text: &mut String) -> Result<(), String> {
        for p in &self.plugins {
            p.user_prompt(session, text)?;
        }
        Ok(())
    }

    pub fn before_request(&self, ctx: &Ctx, messages: &mut Vec<Message>) -> bool {
        let mut changed = false;
        for p in &self.plugins {
            changed |= p.before_request(ctx, messages);
        }
        changed
    }

    /// See [`Plugin::asks_only_irreversible`].
    pub fn asks_only_irreversible(&self) -> bool {
        self.plugins.iter().any(|p| p.asks_only_irreversible())
    }

    /// Every plugin judges the call. When one rewrites the arguments, all judge the final arguments again,
    /// so a rewrite can't slip past permissions that already looked.
    pub fn pre_tool(&self, session: &Session, tool: &dyn Tool, args: &mut Value) -> Decision {
        let mut decision = Decision::Allow;
        for round in 0..3 {
            let before = args.clone();
            for p in &self.plugins {
                decision = decision.strictest(p.pre_tool(session, tool, args));
            }
            if *args == before {
                return decision;
            }
            if round == 2 {
                break;
            }
        }
        decision.strictest(Decision::Ask("plugins kept rewriting the arguments".into()))
    }

    pub fn post_tool(&self, session: &Session, tool: &dyn Tool, args: &Value, output: &mut ToolOutput) {
        for p in &self.plugins {
            p.post_tool(session, tool, args, output);
        }
    }

    pub fn turn_end(&self, session: &Session, messages: &[Message]) -> Option<String> {
        self.plugins.iter().find_map(|p| p.turn_end(session, messages))
    }

    pub fn goal_open(&self, session: &Session) -> bool {
        self.plugins.iter().any(|p| p.goal_open(session))
    }

    pub fn event(&self, session: &Session, event: &Event) {
        for p in &self.plugins {
            p.event(session, event);
        }
    }

    pub fn command(&self, ctx: &Ctx, name: &str, args: &str, messages: &mut Vec<Message>) -> Option<Result<CommandResult, String>> {
        self.plugins.iter().find_map(|p| p.command(ctx, name, args, messages))
    }

    /// The commands that run at once, for the chat window to call while the chat loop is busy with an answer.
    pub fn immediate(&self) -> Immediate {
        let plugins = self.plugins.clone();
        Arc::new(move |name: &str, args: &str| plugins.iter().find_map(|p| p.command_now(name, args)))
    }

    pub fn session_end(&self, session: &Session) {
        for p in &self.plugins {
            p.session_end(session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plugin with tools, named as an external one would be.
    struct Outside(Vec<Arc<dyn Tool>>);
    impl Plugin for Outside {
        fn name(&self) -> &str {
            "company-policy"
        }
        fn description(&self) -> &str {
            "an external plugin"
        }
        fn tools(&self) -> Vec<Arc<dyn Tool>> {
            self.0.clone()
        }
    }

    /// A type's tool list narrows what an agent sees, but it must not take away an external plugin: those can carry the
    /// user's policy hooks beside their tools. bla's own plugins with nothing left are unloaded; external ones stay.
    #[test]
    fn a_tool_list_never_unloads_an_external_plugin() {
        let core: Arc<dyn Plugin> = Arc::new(crate::plugins::core_tools::CoreTools::new());
        let outside: Arc<dyn Plugin> = Arc::new(Outside(crate::plugins::core_tools::CoreTools::new().tools().into_iter().take(1).collect()));
        let only_grep = crate::agent_type::ToolFilter { allow: Some(vec!["web_search".into()]), deny: Vec::new() };
        let host = Host::filtered(vec![core, outside], Some(&only_grep));
        let names: Vec<&str> = host.plugins.iter().map(|p| p.name()).collect();
        assert!(names.contains(&"company-policy"), "the external plugin stays: {names:?}");
        assert!(!names.contains(&"core-tools"), "bla's own plugin with none of its tools allowed goes: {names:?}");
        assert!(host.tools().is_empty(), "and none of the tools that were not allowed are offered");
    }
}
