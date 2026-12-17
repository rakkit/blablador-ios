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
pub mod mcp;
pub mod memory;
pub mod messages;
pub mod timer;
pub mod openai;
pub mod permissions;
pub mod plan;
pub mod processes;
pub mod lean;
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
    ("timer", "Reminders and repeating ticks that come back as a message: timer_set, and /cron for you"),
    ("plan", "update_plan checklists and /goal: keep working until a goal is reached"),
    ("blablador", "Blablador's other models as tools: vision, OCR, image generation, transcription"),
    ("web", "web_search on Blablador's SearXNG and read_page for public pages and PDFs"),
    ("artifacts", "A place for results too long to say: artifact_write, artifact_read, artifact_list"),
    ("aside", "/btw: a question answered from the conversation without being added to it"),
    ("ask", "ask_user: put a question to the user with a few options instead of burying it in a paragraph"),
    ("swarm", "The agent tool, and teams on one shared board, started by the main agent once the user types /swarm; /agents"),
    ("processes", "/jobs, the page of everything running, and /audit"),
    ("lean", "Lean 4 tools: compile against Mathlib, try tactics, search Mathlib, print axioms; /lean setup installs Lean and Mathlib"),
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
    // `lean` was `proof` before it held only tools: a `proof` turned off still turns it off.
    let off = |d: &String, name: &str| d == name || (name == "lean" && d == "proof");
    let on = |name: &str| !o.settings.plugins.disabled.iter().any(|d| off(d, name)) && !o.disabled.iter().any(|d| off(d, name));
    let mut plugins: Vec<Arc<dyn Plugin>> = Vec::new();
    let mut warnings = Vec::new();
    let s = o.settings;
    if on("openai") {
        match openai::OpenAi::new(&s.endpoint, o.api_key.clone(), s.allow_insecure_http) {
            Ok(p) => plugins.push(Arc::new(openai::OpenAiPlugin::new(p))),
            Err(e) => warnings.push(e),
        }
    }
    // Shared: the hooks tell a `Stop` hook the open goal, and recipes start goals with a check.
    let mut goals = None;
    if on("plan") {
        let plan = plan::Plan::new();
        goals = Some(plan.goals());
        plugins.push(Arc::new(plan));
    }
    if on("blablador") {
        plugins.push(Arc::new(blablador::Blablador::new(&s.endpoint, o.api_key.clone(), &o.model)));
    }
    // Held by the swarm plugin too, so an agent added while the parent is in plan mode runs in plan mode as well.
    let mut permissions = None;
    if on("permissions") {
        let p = &s.permissions;
        let perms = Arc::new(permissions::Permissions::new(o.mode, &p.allow, &p.ask, &p.deny, s.project_trusted));
        permissions = Some(perms.clone());
        plugins.push(perms);
    }
    if on("core-tools") {
        plugins.push(Arc::new(core_tools::CoreTools::new()));
    }
    if on("context") {
        plugins.push(Arc::new(context::Context));
    }
    if on("hooks") {
        // The user's hooks and those of the packages that are on.
        let all = crate::packages::all_hooks(&s.hooks, &s.packages.disabled);
        let hooks = Arc::new(hooks::Hooks::with_source(&all, o.source).with_goals(goals.clone()));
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
        // A recipe says which plugins it needs; these are the ones that are on.
        let mut on_now: Vec<String> = BUILT_IN.iter().map(|(n, _)| n.to_string()).filter(|n| on(n)).collect();
        on_now.extend(s.plugins.external.iter().map(|e| e.name.clone()));
        plugins.push(Arc::new(skills::Skills::new(own, dirs).with_context(o.cwd, s.project_trusted, on_now)));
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
    if on("lean") {
        plugins.push(Arc::new(lean::Lean::new()));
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
    // A team's planner: the plan tools, given only in the planner's own process.
    if let Some(planner) = crate::team::PlannerTools::from_env() {
        plugins.push(Arc::new(planner));
    }
    if on("swarm") {
        plugins.push(Arc::new(swarm::Swarm::new(
            &o.model,
            o.settings.max_agents,
            o.settings.max_agent_depth,
            o.cwd,
            s.project_trusted,
            permissions.clone(),
        ).with_team_start(o.settings.teams_auto())));
    }
    if on("mcp") {
        let files: Vec<std::path::PathBuf> = crate::packages::enabled(&s.packages.disabled).into_iter().map(|p| p.dir.join(".mcp.json")).collect();
        let mcp = mcp::Mcp::with_packages(&crate::config::config_root(o.cwd), s.project_trusted, &files, &s.mcp_servers.disabled);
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
    // A package turned off in /plugins brings no program either. Matched by its folder: the package's name comes from
    // `.claude-plugin/plugin.json` and the program's from `plugin.json`, and when the two differed the program of a
    // package that was off still started.
    external.extend(package_programs(&s.packages.disabled));
    if s.project_trusted {
        external.extend(external::manifests(&crate::config::config_root(o.cwd).join(".bla").join("plugins")));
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

/// The programs of the packages that are on: a package turned off in /plugins brings no program. Matched by folder as
/// well as by name, since a package's name comes from `.claude-plugin/plugin.json` and its program's from `plugin.json`.
fn package_programs(disabled: &[String]) -> Vec<(String, String, Vec<String>, std::path::PathBuf)> {
    let off: Vec<std::path::PathBuf> = crate::packages::installed().into_iter().filter(|p| disabled.contains(&p.name)).map(|p| p.dir).collect();
    external::manifests(&crate::packages::dir()).into_iter().filter(|(name, _, _, dir)| !off.contains(dir) && !disabled.contains(name)).collect()
}

#[cfg(test)]
mod tests {
    /// A package whose program has a name of its own is still off when the package is.
    #[test]
    fn a_package_turned_off_brings_no_program_whatever_it_is_called() {
        let tag = crate::util::random_hex(6);
        let pkg = crate::packages::dir().join(format!("kit-{tag}"));
        std::fs::create_dir_all(pkg.join(".claude-plugin")).unwrap();
        std::fs::write(pkg.join(".claude-plugin/plugin.json"), format!("{{\"name\": \"kit-{tag}\"}}")).unwrap();
        std::fs::write(pkg.join("plugin.json"), format!("{{\"name\": \"prog-{tag}\", \"command\": [\"true\"]}}")).unwrap();
        let named = |list: Vec<(String, String, Vec<String>, std::path::PathBuf)>| list.iter().any(|(n, ..)| *n == format!("prog-{tag}"));
        assert!(named(super::package_programs(&[])), "on: its program runs");
        assert!(!named(super::package_programs(&[format!("kit-{tag}")])), "off by the package's name: no program");
        let _ = std::fs::remove_dir_all(&pkg);
    }
}
