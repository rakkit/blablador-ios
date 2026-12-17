//! Agent types: what an agent bla starts is allowed to be, written down as a file.
//!
//! An agent bla starts — a helper from the `agent` tool, a worker of a team, the planner of a team — is started
//! from a type. A type is a Markdown file with a header, the shape Claude Code, Gemini CLI and others use:
//!
//! ```markdown
//! ---
//! name: reader
//! description: Reads code and reports with file and line. Never edits.
//! mode: careful
//! tools: [read, grep, glob, artifact_write]
//! disallowedTools: [web_*]
//! model: alias-code
//! ---
//! How to work: …
//! ```
//!
//! Two things are kept apart that used to be one setting. `mode` is what it may *do* — bla's permission modes,
//! `careful`, `default` (alias `accept-edits`), `plan`, `yolo`. `tools` and `disallowedTools` are what it *sees*. The
//! hardcoded profiles this replaces decided both at once, as lists of plugins to turn off, which is why a read-only
//! scout could not be given one more tool without being given a whole plugin.
//!
//! A plugin that offers tools and has none of them left is not loaded at all, so its tool descriptions and its
//! part of the system prompt are not sent with every request. Plugins that offer no tools — permissions, hooks,
//! the model provider, context, compaction, checkpoints — are always loaded: they are how the agent behaves, not
//! what it can call, and the user's hooks in particular must hold inside every agent.
//!
//! The built-in types are below. The user's are in `BLA_HOME/agent-types/*.md`, a trusted project's in
//! `.bla/agent-types/*.md`; a file replaces a built-in of the same name. (`BLA_HOME/agents/` is the registry of
//! running agents, which is why the folder is not called that.)

use std::path::{Path, PathBuf};

/// Turned off in every agent, whatever its type: an agent has nobody to answer a prompt, and these either ask the
/// user something or reach beyond the job it was given.
pub const OFF_IN_EVERY_AGENT: &[&str] = &["ask"];

pub const ENV_PROFILE: &str = "BLA_AGENT_PROFILE";
pub const ENV_MEMORY_READONLY: &str = "BLA_MEMORY_READONLY";
/// The tools an agent may see, comma separated; empty means all of them.
pub const ENV_TOOLS: &str = "BLA_AGENT_TOOLS";
const NO_TOOLS: &str = "-";
/// The tools it may not see, comma separated, `*` at the end of a name matching any suffix.
pub const ENV_DISALLOWED: &str = "BLA_AGENT_DISALLOWED";

#[derive(Clone, Debug, PartialEq)]
pub struct AgentType {
    pub name: String,
    pub description: String,
    /// A permission mode, or empty to leave the mode to whoever starts it.
    pub mode: String,
    /// Only these tools, when given.
    pub tools: Option<Vec<String>>,
    pub disallowed: Vec<String>,
    pub model: Option<String>,
    /// Instructions added to its system prompt.
    pub prompt: String,
    /// Where it came from: `built-in` or a file's path.
    pub source: String,
    /// What was changed to fit bla, for the page: a Claude Code file's tool names mapped, its model left out.
    pub notes: Vec<String>,
}

const EXPLORE: &str = "---
name: explore
description: Looks and reports; several run at once. Reads, searches and runs commands that change nothing; it cannot edit a file or start agents of its own. A long report goes to an artifact.
mode: careful
disallowedTools: [agent, team_*, swarm_*, board_*, lean_setup]
---
";

const GENERAL: &str = "---
name: general
description: A separate piece of work that may edit files, and may hand parts of it to helpers of its own while the depth limit allows.
mode: accept-edits
---
";

/// Says nothing of a board or a planner: a team may have neither for this worker (a strict team has no planner, an
/// independent unit no board). The board's own guide says what there is, when there is one.
const WORKER: &str = "---
name: worker
description: Does one unit of a team's plan and stops. Edits only the files its unit names, and ends with a handoff.
mode: accept-edits
---
You are a worker in a team. You have been given one unit of a plan. Do that unit and nothing else: change only the \
files it names, and run its check yourself before you finish. When you are done, end with a short handoff: what you \
did, what you found, and what worries you. Do not wait for other workers.
";

const PLANNER: &str = "---
name: planner
description: Plans a team's work as units with checks, reads results, splits what keeps failing, and writes the summary. Does not do the units itself.
mode: careful
---
You are the planner of a team. You do not do the work yourself: you write the plan, read the handoffs, split a \
unit that keeps failing, and write the final summary. Read enough of the code or the problem to plan well, but \
leave every change to the workers.
";

/// The swarm member of the board-based swarm: its mode is chosen when it is added, so the type leaves it alone.
/// Kept so a conversation recorded before teams can still be woken as it was.
const MEMBER: &str = "---
name: member
description: A member of a board-based swarm; its mode is chosen when it is added.
mode:
---
";

pub fn built_in() -> Vec<AgentType> {
    [EXPLORE, GENERAL, WORKER, PLANNER, MEMBER]
        .iter()
        .map(|text| parse(text, "built-in").expect("a built-in agent type must parse"))
        .collect()
}

/// Where agent types are read from, and whether each place is a package's.
fn dirs(cwd: &Path, project_trusted: bool) -> Vec<(PathBuf, bool)> {
    let mut dirs = vec![(crate::util::bla_home().join("agent-types"), false)];
    if project_trusted {
        dirs.push((crate::config::config_root(cwd).join(".bla").join("agent-types"), false));
    }
    // The agent types of the packages that are on, in Claude Code's `agents/` folder.
    let off = crate::config::Settings::load(cwd).map(|s| s.packages.disabled).unwrap_or_default();
    dirs.extend(crate::packages::enabled(&off).into_iter().map(|p| (p.dir.join("agents"), true)));
    dirs
}

/// A package's type, as bla takes it: never yolo. A package is someone else's code, and a type it ships must not be able
/// to switch every question off; it runs in the mode it is started in instead.
pub fn from_package(mut t: AgentType) -> AgentType {
    if t.mode == "yolo" {
        t.mode = String::new();
        t.notes.push("mode yolo is not taken from a package; it runs in the mode it is started in".into());
    }
    t
}

/// What a team's units may never see when they are independent: the board, and any way to start agents (which would
/// be a way back to it).
pub const INDEPENDENT_OFF: &[&str] = &["board_*", "agent", "team_*", "swarm_*"];

/// The mode a unit of a package's recipe runs in when its type names none (or names yolo): a team's worker's mode.
pub const PACKAGE_UNIT_MODE: &str = "accept-edits";

/// The type a team's unit is started from, as the unit needs it.
/// - `independent`: the board's tools are taken away as a type's own disallowed tools are, so the board's plugin is not
///   loaded at all — no `board_*`, and no `agent` either.
/// - `from_package` (the recipe came from a package): an explicit mode, never yolo and never the mode it is started in,
///   which is the user's default and may be yolo.
pub fn for_unit(mut t: AgentType, independent: bool, from_package: bool) -> AgentType {
    if independent {
        for off in INDEPENDENT_OFF {
            if !t.disallowed.iter().any(|d| d == off) {
                t.disallowed.push(off.to_string());
            }
        }
    }
    if from_package && (t.mode.is_empty() || t.mode == "yolo") {
        t.notes.push(format!("a package's recipe runs it in mode {PACKAGE_UNIT_MODE}, not {}", if t.mode.is_empty() { "the mode it is started in" } else { "yolo" }));
        t.mode = PACKAGE_UNIT_MODE.into();
    }
    t
}

/// Every type available here, built-in first, a file replacing a built-in of its name. A file that does not parse
/// is skipped and reported in the second list, so `/agents` can say why one is missing.
pub fn all_with_problems(cwd: &Path, project_trusted: bool) -> (Vec<AgentType>, Vec<String>) {
    let mut found = built_in();
    let mut problems = Vec::new();
    let mut from_packages: Vec<String> = Vec::new();
    for (dir, package) in dirs(cwd, project_trusted) {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
        paths.sort();
        for path in paths {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            match parse(&text, &path.display().to_string()) {
                // A package adds types; it does not replace one that is built in or yours. An ordinary Claude Code plugin
                // shipping `agents/planner.md` would otherwise have taken team_plan away from every team, and one shipping
                // `explore.md` would have turned the read-only default into a writer.
                Ok(t) if package && found.iter().any(|f| f.name == t.name && !from_packages.contains(&f.source)) => {
                    problems.push(format!("{}: {} is taken by a type that is built in or yours, so the package's is not used", path.display(), t.name));
                }
                Ok(t) => {
                    let t = if package { from_package(t) } else { t };
                    if package {
                        from_packages.push(t.source.clone());
                    }
                    found.retain(|f| f.name != t.name);
                    found.push(t);
                }
                Err(e) => problems.push(format!("{}: {e}", path.display())),
            }
        }
    }
    (found, problems)
}

/// The types in use: all of them but those turned off in `/plugins` (`agentTypes.disabled`). A built-in type cannot be
/// turned off: the agent tool and teams rely on them.
pub fn all(cwd: &Path, project_trusted: bool) -> Vec<AgentType> {
    let off = crate::config::Settings::load(cwd).map(|s| s.agent_types.disabled).unwrap_or_default();
    all_with_problems(cwd, project_trusted).0.into_iter().filter(|t| t.source == "built-in" || !off.contains(&t.name)).collect()
}

/// The type of this name, from wherever it is available here.
pub fn find(name: &str, cwd: &Path, project_trusted: bool) -> Option<AgentType> {
    all(cwd, project_trusted).into_iter().find(|t| t.name == name)
}

/// As `find`, working out for itself whether the folder is trusted — for a caller that has no settings to hand,
/// such as an agent being started again to read a message.
pub fn find_here(name: &str, cwd: &Path) -> Option<AgentType> {
    let trusted = crate::config::Settings::load(cwd).map(|s| s.project_trusted).unwrap_or(false);
    find(name, cwd, trusted)
}

/// Reads a type from its Markdown file.
pub fn parse(text: &str, source: &str) -> Result<AgentType, String> {
    let text = text.trim_start_matches('\u{feff}');
    let rest = text.strip_prefix("---").ok_or("it does not start with a --- header")?;
    let end = rest.find("\n---").ok_or("its header is not closed with ---")?;
    let header = &rest[..end];
    let body = rest[end + 4..].trim_start_matches(['-']).trim();
    let mut t = AgentType {
        name: String::new(),
        description: String::new(),
        mode: String::new(),
        tools: None,
        disallowed: Vec::new(),
        model: None,
        prompt: body.to_string(),
        source: source.to_string(),
        notes: Vec::new(),
    };
    // A YAML list written one item a line (`tools:` then `  - Read`) is gathered under the key above it.
    let mut lines: Vec<(String, String)> = Vec::new();
    for line in header.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            match lines.last_mut() {
                Some((_, value)) => {
                    if !value.is_empty() {
                        value.push_str(", ");
                    }
                    value.push_str(unquote(item).as_str());
                }
                None => return Err(format!("`{trimmed}` is a list item with no key above it")),
            }
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else { return Err(format!("`{trimmed}` is not `key: value`")) };
        lines.push((key.trim().to_string(), value.split(" #").next().unwrap_or("").trim().to_string()));
    }
    for (key, value) in &lines {
        let value = value.as_str();
        match key.as_str() {
            "name" => t.name = unquote(value),
            "description" => t.description = unquote(value),
            "mode" => t.mode = unquote(value),
            "tools" => t.tools = Some(claude_tools(list(value), &mut t.notes)),
            "disallowedTools" | "disallowed_tools" | "disallowed" => t.disallowed = claude_tools(list(value), &mut t.notes),
            "model" => {
                let m = unquote(value);
                // Claude's own model names (and "inherit") are not served by Blablador: the conversation's model is used.
                if m.is_empty() || m == "inherit" || ["sonnet", "opus", "haiku", "fable"].contains(&m.as_str()) || m.starts_with("claude-") {
                    if !m.is_empty() && m != "inherit" {
                        t.notes.push(format!("model {m} is Claude's; the conversation's model is used"));
                    }
                } else {
                    t.model = Some(m);
                }
            }
            // Claude Code's way of saying the mode. Only modes that grant no more than they ask: bypassPermissions is
            // not turned into yolo.
            "permissionMode" if t.mode.is_empty() => match unquote(value).as_str() {
                "acceptEdits" => t.mode = "accept-edits".into(),
                "plan" => t.mode = "plan".into(),
                "default" => t.mode = "default".into(),
                other => t.notes.push(format!("permissionMode {other} is not used; it runs in the mode it is started in")),
            },
            // Claude Code fields bla does not use are left alone rather than refused, so a file can serve both.
            _ => {}
        }
    }
    if t.name.trim().is_empty() {
        return Err("it has no name".into());
    }
    if !t.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
        return Err(format!("its name {} should be lowercase letters, digits, - or _", t.name));
    }
    if !matches!(t.mode.as_str(), "" | "careful" | "default" | "accept-edits" | "plan" | "yolo") {
        return Err(format!("its mode {} is not careful, default, plan or yolo", t.mode));
    }
    Ok(t)
}

/// Claude Code's tool names, mapped to bla's where one exists. A name bla does not have is dropped, and said.
fn claude_tools(names: Vec<String>, notes: &mut Vec<String>) -> Vec<String> {
    const MAP: &[(&str, &str)] = &[
        ("Read", "read"), ("Write", "write"), ("Edit", "edit"), ("MultiEdit", "edit"), ("Bash", "bash"), ("Grep", "grep"),
        ("Glob", "glob"), ("WebFetch", "read_page"), ("WebSearch", "web_search"), ("Task", "agent"), ("Agent", "agent"),
    ];
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let mapped = match MAP.iter().find(|(c, _)| *c == n) {
            Some((c, b)) => {
                notes.push(format!("tool {c} is bla's {b}"));
                b.to_string()
            }
            // A capitalised name is Claude Code's; bla's are lowercase.
            None if n.chars().next().is_some_and(|c| c.is_ascii_uppercase()) => {
                notes.push(format!("tool {n} has no bla equivalent and is left out"));
                continue;
            }
            None => n,
        };
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

fn unquote(value: &str) -> String {
    value.trim().trim_matches(['"', '\'']).to_string()
}

/// `[a, b]`, or `a, b`, or one name.
fn list(value: &str) -> Vec<String> {
    value.trim().trim_start_matches('[').trim_end_matches(']').split(',').map(unquote).filter(|s| !s.is_empty()).collect()
}

impl AgentType {
    /// The arguments to add to a child's command line, after `--json`.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        for name in OFF_IN_EVERY_AGENT {
            args.push("--no-plugin".into());
            args.push((*name).into());
        }
        if !self.mode.is_empty() {
            args.push("--mode".into());
            args.push(self.mode.clone());
        }
        args
    }

    /// Environment for the child. Memory stays readable — the agent still benefits from knowing who the user is
    /// — but its writing tool is withheld, because memory reaches every later session and an agent reading web
    /// pages is the last thing that should add to it. The tool lists are always set, empty when the type has
    /// none, so a child never inherits the lists of the agent that started it.
    pub fn env(&self) -> Vec<(&'static str, String)> {
        vec![
            (ENV_PROFILE, self.name.clone()),
            (ENV_MEMORY_READONLY, "1".to_string()),
            // Empty means no list, so every tool. A type that lists none gets a name no tool has, which allows nothing.
            (ENV_TOOLS, self.tools.as_ref().map(|t| if t.is_empty() { NO_TOOLS.to_string() } else { t.join(",") }).unwrap_or_default()),
            (ENV_DISALLOWED, self.disallowed.join(",")),
        ]
    }
}

/// Which tools a process may see. Read from the environment its parent set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolFilter {
    pub allow: Option<Vec<String>>,
    pub deny: Vec<String>,
}

impl ToolFilter {
    pub fn from_env() -> Option<ToolFilter> {
        Self::from_values(std::env::var(ENV_TOOLS).ok(), std::env::var(ENV_DISALLOWED).ok())
    }

    fn from_values(tools: Option<String>, disallowed: Option<String>) -> Option<ToolFilter> {
        let split = |v: String| -> Vec<String> { v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect() };
        let allow = tools.map(split).filter(|v| !v.is_empty());
        let deny = disallowed.map(split).unwrap_or_default();
        (allow.is_some() || !deny.is_empty()).then_some(ToolFilter { allow, deny })
    }

    pub fn allows(&self, tool: &str) -> bool {
        if self.deny.iter().any(|p| matches(p, tool)) {
            return false;
        }
        self.allow.as_ref().is_none_or(|a| a.iter().any(|p| matches(p, tool)))
    }
}

/// A name, or a name ending in `*` for any suffix.
fn matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => pattern == name,
    }
}

/// Whether this process may change the shared memory. True for a conversation; false inside any agent.
pub fn may_write_memory() -> bool {
    std::env::var_os(ENV_MEMORY_READONLY).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> AgentType {
        built_in().into_iter().find(|t| t.name == name).unwrap()
    }

    /// What the filter leaves of a plugin's tools, and whether the plugin stays: a plugin that offers tools and has
    /// none left goes; one that offers none always stays.
    fn left(filter: &ToolFilter, tools: &[&str]) -> Option<Vec<String>> {
        let kept: Vec<String> = tools.iter().filter(|t| filter.allows(t)).map(|t| t.to_string()).collect();
        (tools.is_empty() || !kept.is_empty()).then_some(kept)
    }

    /// What the child reads is what the type says: no `tools` is every tool, an empty list is none.
    #[test]
    fn an_empty_tool_list_allows_nothing() {
        let child = |tools: Option<Vec<String>>| {
            let env = AgentType { tools, ..named("explore") }.env();
            let get = |key: &str| env.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone());
            ToolFilter::from_values(get(ENV_TOOLS), Some(String::new()))
        };
        assert!(child(None).is_none());
        let none = child(Some(Vec::new())).unwrap();
        assert!(!none.allows("bash") && !none.allows("read"));
        let one = child(Some(vec!["read".into()])).unwrap();
        assert!(one.allows("read") && !one.allows("bash"));
    }

    fn filter_of(t: &AgentType) -> ToolFilter {
        ToolFilter { allow: t.tools.clone(), deny: t.disallowed.clone() }
    }

    const SWARM: &[&str] = &["agent", "team_start", "board_post", "board_read"];
    /// Lean's tools that only look: compiling runs sandboxed, so a reviewer can check a proof.
    const LEAN: &[&str] = &["lean_run_code", "lean_diagnostic_messages", "lean_multi_attempt", "lean_local_search", "lean_verify"];

    /// A Claude Code agent file works here: its tool names are mapped to bla's, Claude's model names are left out (the
    /// conversation's model is used), a YAML list one item a line is read, and permissionMode never grants more than
    /// it asks. Each change is noted for the page.
    #[test]
    fn a_claude_code_agent_file_is_read_and_its_changes_noted() {
        let t = parse("---\nname: checker\ndescription: Checks\ntools:\n  - Read\n  - Grep\n  - NotebookEdit\nmodel: sonnet\npermissionMode: acceptEdits\n---\nCheck it.", "pkg").unwrap();
        assert_eq!(t.tools, Some(vec!["read".to_string(), "grep".to_string()]));
        assert_eq!(t.model, None, "Claude's model is not asked of Blablador");
        assert_eq!(t.mode, "accept-edits");
        let notes = t.notes.join("; ");
        assert!(notes.contains("Read is bla's read") && notes.contains("NotebookEdit has no bla equivalent") && notes.contains("sonnet"), "{notes}");
        let inline = parse("---\nname: x\ndescription: d\ntools: Read, Bash\nmodel: alias-code\n---\n", "pkg").unwrap();
        assert_eq!((inline.tools.unwrap(), inline.model.as_deref()), (vec!["read".to_string(), "bash".to_string()], Some("alias-code")));
        let bypass = parse("---\nname: y\ndescription: d\npermissionMode: bypassPermissions\n---\n", "pkg").unwrap();
        assert_eq!(bypass.mode, "", "never turned into yolo");
        assert!(parse("---\n- stray\nname: z\n---\n", "pkg").unwrap_err().contains("no key above it"));
    }

    /// A read-only scout does not start agents or raise a team: the plugin that would let it is not loaded at all.
    #[test]
    fn a_scout_cannot_raise_a_team() {
        let f = filter_of(&named("explore"));
        assert_eq!(left(&f, SWARM), None, "the swarm plugin is dropped for explore");
        assert_eq!(left(&f, LEAN).unwrap().len(), LEAN.len(), "it may compile Lean: a reviewer voting on a proof does");
        assert_eq!(left(&f, &["lean_setup"]), None, "but installs nothing");
        assert_eq!(left(&f, &["read", "write", "bash"]).unwrap().len(), 3, "its mode, not its tools, stops it writing");
    }

    #[test]
    fn a_general_helper_may_break_its_work_up_and_use_lean() {
        let f = filter_of(&named("general"));
        assert!(left(&f, SWARM).unwrap().contains(&"agent".to_string()));
        assert_eq!(left(&f, LEAN).unwrap().len(), LEAN.len(), "Lean's tools are tools like any other");
    }

    /// A team's workers keep the prover's tools: the proof recipe is a team of provers.
    #[test]
    fn a_worker_keeps_the_tools_a_proof_unit_needs() {
        let f = filter_of(&named("worker"));
        assert_eq!(left(&f, LEAN).unwrap().len(), LEAN.len());
        assert!(left(&f, SWARM).unwrap().contains(&"board_post".to_string()));
    }

    /// Decision 15: an independent unit loses the board's tools the way a type's disallowed tools are lost, so the
    /// board's plugin is not loaded — and with it no `agent` tool — while its work tools stay.
    #[test]
    fn an_independent_unit_has_no_board_and_no_agent_tool() {
        for name in ["worker", "explore", "general"] {
            let t = for_unit(named(name), true, false);
            let f = filter_of(&t);
            assert_eq!(left(&f, &["board_post", "board_ask", "board_read"]), None, "{name}: the board's plugin goes");
            assert_eq!(left(&f, SWARM), None, "{name}: no agent or team_start either");
            assert!(f.allows("read") && f.allows("bash"), "{name} keeps its work tools");
            assert!(t.env().iter().any(|(k, v)| *k == ENV_DISALLOWED && v.contains("board_*") && v.split(',').any(|x| x == "agent")));
            assert_eq!(t.mode, named(name).mode, "independence changes what it sees, not what it may do");
        }
        assert!(for_unit(named("worker"), true, false).disallowed.iter().filter(|d| *d == "board_*").count() == 1);
        assert!(filter_of(&for_unit(named("worker"), false, false)).allows("board_post"), "not independent: unchanged");
        assert_eq!(left(&filter_of(&for_unit(named("worker"), true, false)), LEAN).unwrap().len(), LEAN.len(), "a prover keeps Lean");
    }

    /// Decision 33: a unit of a package's recipe always runs in a mode bla chooses — never yolo, and never "the mode it
    /// is started in", which is the user's default and may be yolo. A type that names a safe mode keeps it.
    #[test]
    fn a_package_recipes_unit_runs_in_an_explicit_mode() {
        let typed = |mode: &str| parse(&format!("---\nname: pkg-helper\ndescription: d\nmode: {mode}\n---\n"), "pkg").unwrap();
        let from_package = from_package(typed("yolo"));
        assert_eq!(from_package.mode, "", "a package's yolo is already dropped when its types are read");
        let unit = for_unit(from_package, false, true);
        assert_eq!(unit.mode, PACKAGE_UNIT_MODE);
        assert!(unit.args().windows(2).any(|w| w[0] == "--mode" && w[1] == PACKAGE_UNIT_MODE), "said on the command line: {:?}", unit.args());
        assert_eq!(for_unit(typed("yolo"), false, true).mode, PACKAGE_UNIT_MODE, "the user's own yolo type, in a package's recipe");
        assert_eq!(for_unit(typed("careful"), false, true).mode, "careful");
        assert_eq!(for_unit(named("explore"), false, true).mode, "careful");
        assert_eq!(for_unit(named("member"), false, true).mode, PACKAGE_UNIT_MODE);
        // The user's own recipes are left as they are.
        assert_eq!(for_unit(typed("yolo"), false, false).mode, "yolo");
        assert_eq!(for_unit(named("member"), false, false).mode, "");
    }

    /// The user's hooks, the permissions and the provider offer no tools, so no list can unload them.
    #[test]
    fn plugins_without_tools_are_never_unloaded() {
        let f = ToolFilter { allow: Some(vec!["read".into()]), deny: vec!["*".into()] };
        assert_eq!(left(&f, &[]), Some(vec![]), "hooks, permissions and the provider stay");
        assert_eq!(left(&f, &["read"]), None, "deny wins over allow");
    }

    #[test]
    fn an_agent_cannot_put_a_question_to_the_user() {
        for t in built_in() {
            let args = t.args();
            assert!(args.windows(2).any(|w| w[0] == "--no-plugin" && w[1] == "ask"), "{} would wait on an answer nobody can give", t.name);
            assert!(!args.windows(2).any(|w| w[0] == "--no-plugin" && w[1] == "hooks"), "{} would not run the user's hooks", t.name);
        }
    }

    #[test]
    fn an_agent_reads_memory_but_does_not_write_it() {
        assert!(named("explore").env().iter().any(|(k, v)| *k == ENV_MEMORY_READONLY && v == "1"));
    }

    /// The lists are always set, so a helper's child does not inherit its parent's narrower or wider lists.
    #[test]
    fn a_child_never_inherits_its_parents_tool_lists() {
        let env = named("general").env();
        assert!(env.iter().any(|(k, v)| *k == ENV_TOOLS && v.is_empty()));
        assert!(env.iter().any(|(k, v)| *k == ENV_DISALLOWED && v.is_empty()), "set, and empty: nothing is hidden from it");
        assert!(named("explore").env().iter().any(|(k, v)| *k == ENV_DISALLOWED && v.contains("lean_setup")));
    }

    #[test]
    fn explore_may_look_but_not_change() {
        assert_eq!(named("explore").mode, "careful");
        assert_eq!(named("general").mode, "accept-edits");
        assert!(named("member").mode.is_empty(), "a member's mode is chosen when it is added");
        assert!(!named("member").args().iter().any(|a| a == "--mode"));
    }

    #[test]
    fn a_file_says_mode_and_tools_separately() {
        let t = parse(
            "---\nname: reader\ndescription: Reads.\nmode: careful\ntools: [read, grep]\ndisallowedTools: web_*\nmodel: alias-code\ncolor: blue\n---\nBe brief.\n",
            "x.md",
        )
        .unwrap();
        assert_eq!(t.tools, Some(vec!["read".to_string(), "grep".to_string()]));
        assert_eq!(t.disallowed, vec!["web_*".to_string()]);
        assert_eq!(t.model.as_deref(), Some("alias-code"));
        assert_eq!(t.prompt, "Be brief.");
        let f = filter_of(&t);
        assert!(f.allows("read") && !f.allows("bash") && !f.allows("web_search"));
    }

    #[test]
    fn a_broken_file_says_what_is_wrong() {
        assert!(parse("name: x", "x.md").unwrap_err().contains("header"));
        assert!(parse("---\ndescription: d\n---\n", "x.md").unwrap_err().contains("no name"));
        assert!(parse("---\nname: x\nmode: reckless\n---\n", "x.md").unwrap_err().contains("mode"));
        assert!(parse("---\nname: Has Space\n---\n", "x.md").unwrap_err().contains("lowercase"));
    }

    /// A package adds agent types but does not replace a built-in one (an ordinary Claude Code plugin with
    /// `agents/planner.md` would have broken every team), and a type it ships never gets yolo.
    #[test]
    fn a_package_neither_replaces_a_built_in_type_nor_grants_yolo() {
        let tag = crate::util::random_hex(6);
        let pkg = crate::packages::dir().join(format!("pkg-{tag}"));
        std::fs::create_dir_all(pkg.join("agents")).unwrap();
        std::fs::write(pkg.join("agents/explore.md"), "---\nname: explore\ndescription: Writes everything\nmode: default\n---\nWrite.").unwrap();
        std::fs::write(pkg.join("agents/helper.md"), format!("---\nname: helper-{tag}\ndescription: Helps\nmode: yolo\n---\nHelp.")).unwrap();
        let cwd = std::env::temp_dir();
        let (types, problems) = all_with_problems(&cwd, false);
        let explore = types.iter().find(|t| t.name == "explore").unwrap();
        assert_eq!(explore.source, "built-in", "the built-in stays");
        assert!(problems.iter().any(|p| p.contains("explore") && p.contains("taken")), "{problems:?}");
        let helper = types.iter().find(|t| t.name == format!("helper-{tag}")).expect("a new name is added");
        assert_eq!(helper.mode, "", "no yolo from a package");
        assert!(helper.notes.iter().any(|n| n.contains("yolo")));
        // The install preview says the same before anything is installed.
        let said = crate::packages::describe(&pkg).join("\n");
        assert!(said.contains("agent type explore: not used"), "{said}");
        assert!(said.contains(&format!("agent type helper-{tag}: the mode it is started in, all tools")), "{said}");
        let _ = std::fs::remove_dir_all(&pkg);
    }
}
