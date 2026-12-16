//! The built-in plugins and the list a session starts with. Each can be turned off with
//! `"plugins": {"disabled": [...]}` or `--no-plugin NAME`, the provider and the core tools included.

pub mod artifacts;
pub mod aside;
pub mod ask;
pub mod blablador;
pub mod checkpoints;
pub mod compaction;
pub mod context;
pub mod core_tools;
pub mod external;
pub mod hooks;
pub mod hermes;
pub mod mcp;
pub mod memory;
pub mod messages;
pub mod timer;
pub mod openai;
pub mod permissions;
pub mod plan;
pub mod processes;
pub mod proof;
pub mod search;
pub mod skills;
pub mod swarm;
pub mod web;

use crate::config::Settings;
use crate::plugin::Plugin;
use std::path::Path;
use std::sync::Arc;

pub const BUILT_IN: &[(&str, &str)] = &[
    ("openai", "Model provider for OpenAI-compatible endpoints (Blablador)"),
    ("core-tools", "read, write, edit, bash with bash_output and bash_kill, glob and grep"),
    ("context", "AGENTS.md and CLAUDE.md instructions, the git branch, and @file mentions"),
    ("permissions", "Allow, ask and deny rules and the default, careful, plan and yolo modes"),
    ("hooks", "Shell hooks at session start, prompt, tool calls and stop (Claude Code format)"),
    ("skills", "SKILL.md skills: listed in the prompt, loaded on demand, and written by the agent itself"),
    ("memory", "The long-term memory shared with the Blablador apps, frozen into each session's prompt"),
    ("messages", "Reach the user's other sessions and agents: list_agents, send_message, read_messages"),
    ("timer", "Reminders and repeating ticks that come back as a message: timer_set"),
    ("plan", "update_plan checklists and /goal: keep working until a goal is reached"),
    ("blablador", "Blablador's other models as tools: vision, OCR, image generation, transcription"),
    ("web", "web_search on Blablador's SearXNG and read_page for public pages and PDFs"),
    ("artifacts", "A place for results too long to say: artifact_write, artifact_read, artifact_list"),
    ("aside", "/btw: a question answered from the conversation without being added to it"),
    ("ask", "ask_user: put a question to the user with a few options instead of burying it in a paragraph"),
    ("swarm", "The agent tool, and teams of named agents on one shared board: /swarm, /swarm recipes"),
    ("processes", "/jobs, the page of everything running, and /audit"),
    ("proof", "Lean 4 theorem proving with Mathlib: /proof, lean_check, lean_search, math_python, proof_verify"),
    ("hermes", "Hermes' scheduled jobs: cron_list, cron_edit, cron_state, cron_runs; /cron"),
    ("mcp", "MCP servers from ~/.bla/mcp.json and a trusted project's .mcp.json, as tools"),
    ("checkpoints", "Keeps files as they were before each turn; /undo restores them"),
    ("compaction", "Summarises long conversations so they fit the model's context"),
];

pub struct Options<'a> {
    pub settings: &'a Settings,
    pub cwd: &'a Path,
    pub api_key: String,
    /// The chat's model, which look_at_image tries first.
    pub model: String,
    pub mode: permissions::Mode,
    /// How the session began: startup, resume, clear or compact. Reported to the SessionStart hook.
    pub source: &'a str,
    pub disabled: &'a [String],
}

/// Builds the plugins in order. Problems with optional plugins become warnings rather than errors.
pub fn load(o: Options) -> (Vec<Arc<dyn Plugin>>, Vec<String>) {
    let on = |name: &str| !o.settings.plugins.disabled.iter().any(|d| d == name) && !o.disabled.iter().any(|d| d == name);
    let mut plugins: Vec<Arc<dyn Plugin>> = Vec::new();
    let mut warnings = Vec::new();
    let s = o.settings;
    if on("openai") {
        match openai::OpenAi::new(&s.endpoint, o.api_key.clone(), s.allow_insecure_http) {
            Ok(p) => plugins.push(Arc::new(openai::OpenAiPlugin::new(p))),
            Err(e) => warnings.push(e),
        }
    }
    if on("plan") {
        plugins.push(Arc::new(plan::Plan::new()));
    }
    if on("blablador") {
        plugins.push(Arc::new(blablador::Blablador::new(&s.endpoint, o.api_key.clone(), &o.model)));
    }
    if on("permissions") {
        let p = &s.permissions;
        plugins.push(Arc::new(permissions::Permissions::new(o.mode, &p.allow, &p.ask, &p.deny, s.project_trusted)));
    }
    if on("core-tools") {
        plugins.push(Arc::new(core_tools::CoreTools::new()));
    }
    if on("context") {
        plugins.push(Arc::new(context::Context));
    }
    if on("hooks") {
        let hooks = Arc::new(hooks::Hooks::with_source(&s.hooks, o.source));
        if !hooks.is_empty() {
            // Also the listener for events other plugins announce, such as compaction, which has nowhere else
            // to fire from: both it and hooks are plugins.
            hooks::listen_for_events(hooks.clone());
            plugins.push(hooks);
        }
    } else {
        // Nothing runs the user's hooks in this process, so nothing should answer for them either.
        crate::events::silence();
    }
    if on("skills") {
        let (own, dirs) = skills::Skills::default_dirs(o.cwd, s.project_trusted);
        plugins.push(Arc::new(skills::Skills::new(own, dirs)));
    }
    if on("messages") {
        plugins.push(Arc::new(messages::Messages));
    }
    if on("timer") {
        plugins.push(Arc::new(timer::Timers));
    }
    if on("memory") {
        plugins.push(Arc::new(memory::Memory::new(crate::util::bla_home().join("memory"))));
    }
    if on("web") {
        plugins.push(Arc::new(web::Web::new()));
    }
    if on("processes") {
        plugins.push(Arc::new(processes::Processes::new()));
    }
    if on("proof") {
        plugins.push(Arc::new(proof::Proof::new(&s.endpoint, o.api_key.clone())));
    }
    // Only on a machine that has Hermes: elsewhere the tools could do nothing but say so.
    if on("hermes") && hermes::Hermes::present() {
        plugins.push(Arc::new(hermes::Hermes));
    }
    if on("ask") {
        plugins.push(Arc::new(ask::Ask));
    }
    if on("artifacts") {
        plugins.push(Arc::new(artifacts::Artifacts));
    }
    if on("aside") {
        plugins.push(Arc::new(aside::Aside));
    }
    if on("swarm") {
        plugins.push(Arc::new(swarm::Swarm::new(&o.model, o.settings.max_agents, o.settings.max_agent_depth, o.cwd, s.project_trusted)));
    }
    if on("mcp") {
        let mcp = mcp::Mcp::new(&crate::config::project_root(o.cwd), s.project_trusted);
        warnings.extend(mcp.take_warnings());
        plugins.push(Arc::new(mcp));
    }
    if on("checkpoints") {
        plugins.push(Arc::new(checkpoints::Checkpoints::default()));
    }
    if on("compaction") {
        plugins.push(Arc::new(compaction::Compaction::new(s.clone())));
    }
    // External plugins: from settings, ~/.bla/plugins, and the project's .bla/plugins when trusted.
    let mut external: Vec<(String, String, Vec<String>, std::path::PathBuf)> =
        s.plugins.external.iter().map(|e| (e.name.clone(), e.description.clone(), e.command.clone(), o.cwd.to_path_buf())).collect();
    external.extend(external::manifests(&crate::util::bla_home().join("plugins")));
    if s.project_trusted {
        external.extend(external::manifests(&crate::config::project_root(o.cwd).join(".bla").join("plugins")));
    }
    for (name, description, command, dir) in external {
        if !on(&name) || plugins.iter().any(|p| p.name() == name) {
            continue;
        }
        match external::External::start(&name, &description, &command, &dir) {
            Ok(p) => plugins.push(Arc::new(p)),
            Err(e) => warnings.push(format!("plugin {name}: {e}")),
        }
    }
    (plugins, warnings)
}
