//! Skills: folders with a `SKILL.md` (front matter `name` and `description`, then instructions), the format
//! Claude Code, pi and Hermes share. They are found in `~/.bla/skills`, `~/.claude/skills`, `~/.agents/skills`
//! and the same folders in the project (`.bla/skills`…, only when the project is trusted).
//!
//! Only names and descriptions go in the prompt; the `skill` tool loads one when a task needs it. Like Hermes,
//! the agent can save what it learned as a new skill in `~/.bla/skills`, and `/<skill> task` runs one directly.
//!
//! Recipes are skills too (`crate::recipe`), so this plugin runs both, with the built-in ones compiled into bla.
//! Commands stack at the start of a message — `/review /swarm TASK` — and a typed `/swarm` is what lets the main
//! agent start a team.

use crate::llm::Message;
use crate::plugin::{CommandResult, CommandSpec, Ctx, Kind, Plugin, Session, Tool, ToolCtx, ToolOutput};
use crate::util;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use crate::recipe::Entry;
use std::sync::{Arc, RwLock};

/// `name` and `description` from YAML front matter, and the body after it.
pub fn front_matter(text: &str) -> (Option<String>, Option<String>, &str) {
    let Some(rest) = text.strip_prefix("---") else { return (None, None, text) };
    let Some(end) = rest.find("\n---") else { return (None, None, text) };
    let (mut name, mut description) = (None, None);
    for line in rest[..end].lines() {
        if let Some((key, value)) = line.split_once(':') {
            let value = value.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
            match key.trim() {
                "name" => name = Some(value),
                "description" => description = Some(value),
                _ => {}
            }
        }
    }
    let body = rest[end + 4..].trim_start_matches(|c| c != '\n').trim_start();
    (name, description, body)
}

/// Skills every app starts with: `shared/skills/<name>/SKILL.md`, the files Android packs and the Swift app copies.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("arxiv", include_str!("../../../shared/skills/arxiv/SKILL.md")),
    ("blablador-limits", include_str!("../../../shared/skills/blablador-limits/SKILL.md")),
];

/// Writes each built-in skill into `own` once (`.seeded` lists them): one the user deleted or changed stays that way.
fn seed_built_ins(own: &Path) {
    let marker = own.join(".seeded");
    let seeded = std::fs::read_to_string(&marker).unwrap_or_default();
    let mut list: Vec<&str> = seeded.lines().collect();
    let mut changed = false;
    for (name, text) in BUILT_IN {
        if list.contains(name) {
            continue;
        }
        let dir = own.join(name);
        if !dir.join("SKILL.md").exists() && std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("SKILL.md"), text)).is_err() {
            continue;
        }
        list.push(name);
        changed = true;
    }
    if changed {
        let _ = std::fs::write(&marker, list.join("\n") + "\n");
    }
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !name.starts_with('-')
}

pub struct Skills {
    dirs: Vec<PathBuf>,
    own: PathBuf,
    found: Arc<RwLock<Vec<Entry>>>,
    /// What was not loaded and why, and notes on names, as `/skills` shows them.
    problems: Arc<RwLock<Vec<String>>>,
    /// The skills and recipes not loaded because something in them is wrong, by name, with why.
    refused: Arc<RwLock<Vec<(String, String)>>>,
    cwd: PathBuf,
    trusted: bool,
    /// The plugins that are on, for a recipe that needs one.
    plugins_on: Vec<String>,
}

impl Skills {
    /// `own` is where new skills go; `dirs` are searched after it, in order.
    pub fn new(own: PathBuf, dirs: Vec<PathBuf>) -> Skills {
        seed_built_ins(&own);
        Skills {
            dirs,
            own,
            found: Arc::new(RwLock::new(Vec::new())),
            problems: Arc::new(RwLock::new(Vec::new())),
            refused: Arc::new(RwLock::new(Vec::new())),
            cwd: std::env::temp_dir(),
            trusted: false,
            plugins_on: Vec::new(),
        }
    }

    /// Where the conversation is, whether its project may add skills and recipes, and which plugins are on.
    pub fn with_context(mut self, cwd: &Path, trusted: bool, plugins_on: Vec<String>) -> Skills {
        self.cwd = cwd.to_path_buf();
        self.trusted = trusted;
        self.plugins_on = plugins_on;
        self
    }

    pub fn default_dirs(cwd: &Path, trusted: bool) -> (PathBuf, Vec<PathBuf>) {
        let home = util::home();
        let mut dirs = vec![home.join(".claude/skills"), home.join(".agents/skills")];
        if trusted {
            let root = crate::config::config_root(cwd);
            dirs.extend([root.join(".bla/skills"), root.join(".claude/skills"), root.join(".agents/skills")]);
        }
        // The packages that are on: their `skills/`, and their `commands/`, read as skills.
        let off = crate::config::Settings::load(cwd).map(|s| s.packages.disabled).unwrap_or_default();
        for p in crate::packages::enabled(&off) {
            dirs.extend([p.dir.join("skills"), p.dir.join("commands")]);
        }
        (util::bla_home().join("skills"), dirs)
    }

    fn get(&self, name: &str) -> Option<Entry> {
        self.found.read().unwrap().iter().find(|s| s.answers_to(name)).cloned()
    }

    fn load(&self) {
        let catalog = crate::recipe::catalog(&self.own, &self.dirs, &self.cwd, self.trusted);
        // Turned off in /plugins: not offered, not run. A built-in stays: /swarm and the recipes bla ships.
        let off = crate::config::Settings::load(&self.cwd).map(|s| s.skills.disabled).unwrap_or_default();
        *self.found.write().unwrap() = catalog.entries.into_iter().filter(|e| e.built_in || !off.contains(&e.name)).collect();
        *self.problems.write().unwrap() = catalog.problems.iter().map(|p| format!("not loaded: {p}")).chain(catalog.notes).collect();
        *self.refused.write().unwrap() = catalog.refused;
    }

    /// `/skills`: every skill and recipe, and what was not loaded. A one-shot `bla "/skills"` runs before the session has
    /// started, so before `session_start` read them: read now, or it said "No skills yet" with bla's own recipes there.
    fn listing(&self) -> String {
        if self.found.read().unwrap().is_empty() {
            self.load();
        }
        let found = self.found.read().unwrap();
        let mut out = Vec::new();
        if found.is_empty() {
            out.push(format!("No skills yet. Put folders with a SKILL.md in {}, or ask bla to save one.", self.own.display()));
        }
        for s in found.iter() {
            let kind = if s.recipe.is_some() { "recipe" } else { "skill " };
            let from = if s.built_in { " (built in)" } else { "" };
            out.push(format!("{:<20} {kind}  {}{from}", s.name, util::clip(&s.description, 90)));
            // A team with a shape says it: how strict, and its stages.
            if let Some(team) = s.recipe.as_ref().and_then(|r| r.team_summary()) {
                out.push(format!("{:<20}         {}", "", util::clip(&team, 110)));
            }
        }
        let problems = self.problems.read().unwrap();
        if !problems.is_empty() {
            out.push(String::new());
            out.extend(problems.iter().cloned());
        }
        out.push(String::new());
        out.push("/NAME TASK runs one; /a /b TASK runs several together; /swarm with them asks for a team.".into());
        out.join("\n")
    }

    /// `/NAME …`: the skill or recipe named, and any others stacked at the start of the task, at most six. Only names
    /// of skills and recipes count, so a task that starts with a path stays text.
    fn stack(&self, first: Entry, args: &str) -> (Vec<Entry>, String) {
        let mut stack = vec![first];
        let mut rest = args.trim();
        while stack.len() < MAX_STACK {
            let Some(word) = rest.split_whitespace().next() else { break };
            let Some(name) = word.strip_prefix('/') else { break };
            let Some(next) = self.get(name) else { break };
            if !stack.iter().any(|s| s.name == next.name) {
                stack.push(next);
            }
            rest = rest[word.len()..].trim_start();
        }
        (stack, rest.to_string())
    }

    /// What the main agent is handed for a stack of skills and recipes.
    fn prompt(&self, session: &str, stack: &[Entry], task: &str) -> Result<String, String> {
        let team = stack.iter().any(|s| s.name == "swarm");
        // Each entry with what it uses, which is loaded with it, and the name of the recipe that uses it.
        let mut entries: Vec<(Entry, Option<&str>)> = Vec::new();
        for s in stack {
            entries.push((s.clone(), None));
            for used in s.recipe.as_ref().map(|r| r.uses.clone()).unwrap_or_default() {
                match self.get(&used) {
                    Some(u) => entries.push((u, Some(s.name.as_str()))),
                    None => return Err(format!("The recipe {} uses {used}, which is not here.", s.name)),
                }
            }
        }
        // A recipe needs its plugins, and so does one it uses: said plainly, before anything is spent.
        for (e, by) in &entries {
            if let Some(r) = &e.recipe {
                let off: Vec<&str> = r.plugins.iter().filter(|p| !self.plugins_on.contains(p)).map(|p| p.as_str()).collect();
                if !off.is_empty() {
                    let by = by.map(|b| format!(" ({b} uses it)")).unwrap_or_default();
                    return Err(format!("The recipe {}{by} needs the plugin {}, which is off here.", e.name, off.join(", ")));
                }
            }
        }
        let mut parts = Vec::new();
        let mut loaded: Vec<String> = Vec::new();
        let mut add = |e: &Entry, parts: &mut Vec<String>| {
            if loaded.contains(&e.name) {
                return;
            }
            loaded.push(e.name.clone());
            let (_, body) = crate::recipe::header(&e.text);
            // Alone, a recipe's team section is only noise; with /swarm it is what the team is to be told.
            let body = if e.recipe.is_some() && !team { crate::recipe::split_team(body).0 } else { body.trim().to_string() };
            let kind = if e.recipe.is_some() { "recipe" } else { "skill" };
            let folder = e.dir.as_ref().map(|d| format!(" (folder {})", d.display())).unwrap_or_default();
            parts.push(format!("## The {kind} {}{folder}\n\n{body}", e.name));
        };
        for (e, _) in &entries {
            add(e, &mut parts);
        }
        for s in stack {
            if s.recipe.as_ref().is_some_and(|r| r.work) {
                let folder = work_folder(&s.name, session)?;
                parts.push(format!("The recipe {} keeps this work's files in {}: write them there.", s.name, folder.display()));
            }
        }
        if team {
            let recipes: Vec<&str> = stack.iter().filter(|s| s.recipe.is_some()).map(|s| s.name.as_str()).collect();
            if !recipes.is_empty() {
                parts.push(format!("If you start a team, pass the recipe {} to team_start.", recipes.join(" and ")));
            }
        }
        let names: Vec<&str> = stack.iter().map(|s| s.name.as_str()).collect();
        // Typed with nothing after it: the task is what the conversation is already about. Told "follow them" with no task,
        // the model ran the recipe's own first steps (setting Lean up) for nobody.
        let task = if task.trim().is_empty() {
            "nothing was typed with the command. It is what this conversation is about so far, or, when the instructions above \
             say what to work on by themselves (the current changes, say), that. If they need something the user has not \
             given, ask the user in one line what it is and do nothing else: no tools."
                .to_string()
        } else {
            task.trim().to_string()
        };
        Ok(format!("Use {}:\n\n{}\n\nThe task: {task}", names.join(" and "), parts.join("\n\n")))
    }
}

/// How many skills and recipes one message may stack.
const MAX_STACK: usize = 6;

/// A new work folder for a recipe, `BLA_HOME/work/<recipe>/<id>/`, which records the conversation that made it.
fn work_folder(recipe: &str, session: &str) -> Result<PathBuf, String> {
    let id = format!("{}-{}", chrono_id(), util::random_hex(4));
    let dir = util::bla_home().join("work").join(recipe).join(id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make the work folder: {e}"))?;
    let record = json!({"session": session, "agent": crate::registry::self_id()});
    let _ = std::fs::write(dir.join("conversation.json"), record.to_string());
    Ok(dir)
}

/// The local time as a sortable id, as sessions name themselves.
fn chrono_id() -> String {
    crate::registry::new_id().split('-').take(2).collect::<Vec<_>>().join("-")
}

struct SkillTool {
    own: PathBuf,
    found: Arc<RwLock<Vec<Entry>>>,
}

impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }
    fn description(&self) -> &str {
        "Skills hold instructions for particular tasks; a recipe is a skill that is a whole worked workflow. view loads one's \
         instructions (and lists its other files; give file to read one). create saves a new one: content is a SKILL.md with \
         front matter (name, description) and the steps. To save a recipe, add under `metadata:` any of `plugins` (plugins it \
         needs, comma-separated), `uses` (skills or recipes loaded with it), `work: true` (a work folder per piece of work), \
         `budget` and `check` (for a team), and optionally a `## Setup` and an `## As a team` section. update replaces one you \
         created. Loading the swarm skill does not let you start a team: only the user's typed /swarm does."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "action": {"type": "string", "enum": ["view", "create", "update"]},
            "name": {"type": "string", "description": "Lowercase letters, digits and hyphens"},
            "file": {"type": "string", "description": "A file in the skill's folder, for view"},
            "content": {"type": "string", "description": "The whole SKILL.md, for create and update"}
        }, "required": ["action", "name"]})
    }
    fn kind(&self, args: &Value) -> Kind {
        match args["action"].as_str() {
            Some("create") | Some("update") => Kind::Write,
            _ => Kind::Read,
        }
    }
    fn summary(&self, args: &Value) -> String {
        format!("{} {}", args["action"].as_str().unwrap_or("view"), args["name"].as_str().unwrap_or_default())
    }
    fn run(&self, args: &Value, _ctx: &ToolCtx) -> ToolOutput {
        let name = args["name"].as_str().unwrap_or_default().trim();
        match args["action"].as_str().unwrap_or("view") {
            "view" => {
                let Some(skill) = self.found.read().unwrap().iter().find(|s| s.answers_to(name)).cloned() else {
                    return ToolOutput::err(format!("There is no skill {name}."));
                };
                if user_only(&skill.text) {
                    return ToolOutput::err(format!("/{name} is started by the user typing it, not loaded by you. If it fits, tell them to type /{name}."));
                }
                // A team needs the user's /swarm, so the team section is only noise to a model loading it: it is told how
                // the user runs it as a team instead.
                let as_team = |body: &str| -> String {
                    let (solo, team) = crate::recipe::split_team(body);
                    if team.trim().is_empty() {
                        body.trim().to_string()
                    } else {
                        format!("{}\n\n(The user can run this as a team by typing /{name} /swarm with the task.)", solo.trim())
                    }
                };
                let Some(dir) = skill.dir.clone() else {
                    // Built into bla, or an older JSON recipe: no folder and no other files.
                    if args["file"].as_str().is_some_and(|f| !f.is_empty()) {
                        return ToolOutput::err(format!("{name} is built into bla and has no other files."));
                    }
                    let (_, body) = crate::recipe::header(&skill.text);
                    return ToolOutput::ok(format!("{} {name} (built into bla):\n\n{}", if skill.recipe.is_some() { "Recipe" } else { "Skill" }, as_team(body)));
                };
                if let Some(file) = args["file"].as_str().filter(|f| !f.is_empty()) {
                    let path = util::resolve(&dir, file);
                    if !util::inside(&dir, &path) {
                        return ToolOutput::err("That file is outside the skill's folder.");
                    }
                    return match std::fs::read_to_string(&path) {
                        Ok(t) => ToolOutput::ok(util::clip(&t, 100 * 1024).to_string()),
                        Err(e) => ToolOutput::err(format!("{file}: {e}")),
                    };
                }
                let text = std::fs::read_to_string(dir.join("SKILL.md")).unwrap_or_default();
                let (_, body) = crate::recipe::header(&text);
                let mut files: Vec<String> = std::fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| n != "SKILL.md" && !n.starts_with('.'))
                    .collect();
                files.sort();
                let kind = if skill.recipe.is_some() { "Recipe" } else { "Skill" };
                let mut out = format!("{kind} {name} (folder {}):\n\n{}", dir.display(), as_team(body));
                if !files.is_empty() {
                    out.push_str(&format!("\n\nOther files in it (view them with file): {}", files.join(", ")));
                }
                ToolOutput::ok(out)
            }
            action @ ("create" | "update") => {
                if !valid_name(name) {
                    return ToolOutput::err("Skill names use lowercase letters, digits and hyphens, at most 64.");
                }
                let content = args["content"].as_str().unwrap_or_default();
                let (fm_name, description, body) = front_matter(content);
                if description.as_deref().map(str::is_empty).unwrap_or(true) || body.trim().is_empty() {
                    return ToolOutput::err("content needs front matter with name and description, then the instructions.");
                }
                if fm_name.as_deref().is_some_and(|n| n != name) {
                    return ToolOutput::err("The name in the front matter must match name.");
                }
                let dir = self.own.join(name);
                let file = dir.join("SKILL.md");
                if action == "create" && file.exists() {
                    return ToolOutput::err(format!("A skill {name} exists already; use update."));
                }
                if action == "update" && !file.exists() {
                    return ToolOutput::err(format!("You can only update skills in {}.", self.own.display()));
                }
                // A recipe's lines are checked now, not the next time bla starts and quietly leaves it out, with the
                // team.json already in its folder.
                let team = match crate::recipe::team_file(&dir) {
                    Ok(t) => t,
                    Err(e) => return ToolOutput::err(e),
                };
                let recipe = match crate::recipe::from_files(content, team.as_deref(), name) {
                    Some(Err(e)) => return ToolOutput::err(format!("As a recipe it is not sound: {e}")),
                    Some(Ok(r)) => Some(r),
                    None => None,
                };
                if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&file, content)) {
                    return ToolOutput::err(format!("{}: {e}", file.display()));
                }
                let mut found = self.found.write().unwrap();
                found.retain(|s| s.name != name);
                found.insert(0, Entry { name: name.into(), description: description.unwrap_or_default(), dir: Some(dir), text: content.to_string(), recipe, built_in: false, full: None });
                ToolOutput::ok(format!("Saved the skill {name} in {}.", file.display()))
            }
            other => ToolOutput::err(format!("Unknown action {other}; use view, create or update.")),
        }
    }
}

impl Plugin for Skills {
    fn name(&self) -> &str {
        "skills"
    }
    fn description(&self) -> &str {
        "SKILL.md skills and recipes: listed in the prompt, loaded on demand, written by the agent itself; /NAME runs one"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(SkillTool { own: self.own.clone(), found: self.found.clone() })]
    }
    fn commands(&self) -> Vec<CommandSpec> {
        let mut list = vec![CommandSpec { name: "skills".into(), help: "the skills and recipes".into() }];
        for s in self.found.read().unwrap().iter() {
            let kind = if s.recipe.is_some() { "recipe" } else { "skill" };
            // What goes after it comes first, the way every command that takes text says so: picking one from the list
            // then fills the box and waits, instead of running it with nothing.
            let hint = argument_hint(&s.text).unwrap_or_else(|| "[task]".into());
            list.push(CommandSpec { name: s.name.clone(), help: format!("{hint} {kind}: {}", util::clip(&s.description, 70)) });
        }
        list
    }
    fn session_start(&self, _session: &Session) {
        self.load();
    }
    fn system_prompt(&self, _session: &Session, sections: &mut Vec<String>) {
        let found = self.found.read().unwrap();
        let mut text = String::from(
            "Skills hold instructions for particular tasks. When a task matches a skill's description, load it with the skill tool (view) before you start; don't load one only because a word matches. \
             Save a procedure as a skill (create) when the user asks, or, once a long task is finished and checked, when it is plainly one they will want again: never in the middle of the work.",
        );
        if !found.is_empty() {
            text.push_str("\n\n<skills>");
            for s in found.iter().filter(|s| !user_only(&s.text)) {
                let mark = if s.recipe.is_some() { " (recipe)" } else { "" };
                text.push_str(&format!("\n- {}{mark}: {}", s.name, s.description));
            }
            text.push_str("\n</skills>");
        }
        sections.push(text);
    }
    fn command(&self, ctx: &Ctx, name: &str, args: &str, messages: &mut Vec<Message>) -> Option<Result<CommandResult, String>> {
        if name == "skills" {
            return Some(Ok(CommandResult::Output(self.listing())));
        }
        if let Some(usage) = self.usage_alone(name, args, messages) {
            return Some(Ok(CommandResult::Output(usage)));
        }
        self.typed(ctx.session.id, name, args).map(|r| r.map(CommandResult::Prompt))
    }
}

impl Skills {
    /// One that needs something typed after it (its `argument-hint`), typed alone in a conversation with nothing in it
    /// yet: there is no task to give the model, so it says how to use it and nothing is sent. Later in a conversation the
    /// same `/proof` means "what we have been talking about", and goes to the model.
    fn usage_alone(&self, name: &str, args: &str, messages: &[Message]) -> Option<String> {
        if !args.trim().is_empty() || messages.iter().any(|m| m.role == "user") {
            return None;
        }
        if self.found.read().unwrap().is_empty() {
            self.load();
        }
        let entry = self.get(name)?;
        let hint = argument_hint(&entry.text)?;
        Some(format!("Usage: /{name} {hint}\n{}", entry.description))
    }

    /// `/NAME ARGS` typed by the user: the prompt for the main agent, or why not. None when NAME is not a skill here.
    fn typed(&self, session: &str, name: &str, args: &str) -> Option<Result<String, String>> {
        // A one-shot `bla "/swarm …"` runs the command before the session has started, so before `session_start`
        // loaded the list: load it now. Without this the command fell through to the model as plain text, and a
        // typed /swarm never opened the team gate.
        if self.found.read().unwrap().is_empty() {
            self.load();
        }
        // One that is there but broken: typed, it says why, rather than going to the model as plain text (which a
        // one-shot `bla "/name /swarm …"` did, and then the team it asked for was refused).
        let Some(first) = self.get(name) else {
            let why = self.refused.read().unwrap().iter().find(|(n, _)| n == name).map(|(_, why)| why.clone())?;
            return Some(Err(format!("/{name} was not loaded: {why}")));
        };
        // The old way to ask for a team, said once so nobody is surprised by a lone agent doing it.
        if first.recipe.is_some() && args.trim_start().strip_prefix("swarm").is_some_and(|r| r.is_empty() || r.starts_with(' ')) {
            return Some(Err(format!("/{name} swarm TASK is now /{name} /swarm TASK.")));
        }
        let (stack, task) = self.stack(first, args);
        // Typed by the user: this is the one thing that lets the main agent start a team. Not in the apps (`bla --json`,
        // one process per message), which could neither show nor stop one.
        let swarm = stack.iter().any(|s| s.name == "swarm");
        if swarm && crate::util::json() {
            return Some(Err("A team runs in the terminal: start it with /swarm in bla there.".into()));
        }
        let prompt = self.prompt(session, &stack, &task);
        // Opened only for a command that went through: one refused (a recipe whose plugin is off) asked for nothing.
        if swarm && prompt.is_ok() {
            crate::team::allow_team(&gate_key(session));
        }
        Some(prompt)
    }
}

/// The `argument-hint` line of a SKILL.md (Claude Code's name for it): what is typed after the command, in brackets.
pub fn argument_hint(text: &str) -> Option<String> {
    let hint = front_key(text, "argument-hint")?;
    match hint.as_str() {
        "" => None,
        h if h.starts_with('[') => Some(h.to_string()),
        h => Some(format!("[{h}]")),
    }
}

/// A top-level line of a SKILL.md's header, unquoted.
fn front_key(text: &str, key: &str) -> Option<String> {
    let rest = text.strip_prefix("---")?;
    let end = rest.find("\n---")?;
    rest[..end].lines().find_map(|line| {
        let (k, value) = line.split_once(':')?;
        (k.trim() == key).then(|| value.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
    })
}

/// Claude Code's `disable-model-invocation: true`: only the user starts it, by typing it. The model is not shown it and
/// cannot load it. `/swarm` is one: a model loading it could not start a team anyway, and spent a step finding that out.
pub fn user_only(text: &str) -> bool {
    front_key(text, "disable-model-invocation").is_some_and(|v| v == "true")
}

/// What a typed `/swarm` is remembered under: this conversation's agent id, which follows `/resume` and `/new`, else
/// its session id.
pub fn gate_key(session: &str) -> String {
    crate::registry::self_id().unwrap_or_else(|| session.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn front_matter_and_skills() {
        let (n, d, body) = front_matter("---\nname: pdf\ndescription: \"Work with PDFs\"\n---\n\n# Steps\nDo it.");
        assert_eq!((n.as_deref(), d.as_deref(), body), (Some("pdf"), Some("Work with PDFs"), "# Steps\nDo it."));
        assert!(valid_name("make-release") && !valid_name("../x") && !valid_name("Big"));

        let home = std::env::temp_dir().join(format!("bla-skills-{}", util::random_hex(8)));
        let other = home.join("other");
        std::fs::create_dir_all(other.join("deploy")).unwrap();
        std::fs::write(other.join("deploy/SKILL.md"), "---\nname: deploy\ndescription: Ship it\n---\nRun make.").unwrap();
        std::fs::write(other.join("deploy/notes.md"), "extra").unwrap();
        let skills = Skills::new(home.join("own"), vec![other]);
        let cwd = std::env::temp_dir();
        skills.session_start(&Session { id: "s", cwd: &cwd, interactive: false, measured: None, measured_at: 0 });
        let tool = &skills.tools()[0];
        let cancel = AtomicBool::new(false);
        let ctx = ToolCtx { cwd: &cwd, cancel: &cancel };
        let view = tool.run(&json!({"action": "view", "name": "deploy"}), &ctx);
        assert!(view.content.contains("Run make.") && view.content.contains("notes.md"));
        assert!(tool.run(&json!({"action": "view", "name": "deploy", "file": "../../x"}), &ctx).is_error);
        let made = tool.run(&json!({"action": "create", "name": "tidy", "content": "---\nname: tidy\ndescription: Clean up\n---\nSteps."}), &ctx);
        assert!(!made.is_error, "{}", made.content);
        assert!(home.join("own/tidy/SKILL.md").exists());
        assert!(tool.run(&json!({"action": "create", "name": "bad", "content": "no front matter"}), &ctx).is_error);
        assert!(tool.run(&json!({"action": "update", "name": "deploy", "content": "---\nname: deploy\ndescription: x\n---\ny"}), &ctx).is_error);
        let _ = std::fs::remove_dir_all(home);
    }
    /// A place of its own for each test: bla's own skills folder and a second one, like ~/.claude/skills.
    fn two_folders(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("bla-skills-{tag}-{}", util::random_hex(6)));
        let (own, other) = (root.join("own"), root.join("other"));
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        (own, other)
    }

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(dir.join(name)).unwrap();
        std::fs::write(dir.join(name).join("SKILL.md"), text).unwrap();
    }

    fn loaded(own: &Path, other: &Path, on: &[&str]) -> Skills {
        let skills = Skills::new(own.to_path_buf(), vec![other.to_path_buf()]).with_context(&std::env::temp_dir(), false, on.iter().map(|s| s.to_string()).collect());
        skills.load();
        skills
    }

    /// Commands stack at the start of a message, in either order, at most six; only names of skills and recipes count.
    #[test]
    fn skills_and_recipes_stack_at_the_start_of_a_message() {
        let (own, other) = two_folders("stack");
        write(&own, "tidy", "---\nname: tidy\ndescription: Tidy up\n---\nRemove dead code.");
        let skills = loaded(&own, &other, &[]);
        let both = skills.typed("s-stack-1", "review", "/tidy the parser change").unwrap().unwrap();
        assert!(both.starts_with("Use review and tidy:"), "{both}");
        assert!(both.contains("path:line") && both.contains("Remove dead code."), "{both}");
        assert!(both.ends_with("The task: the parser change"), "{both}");
        assert!(!both.contains("## As a team"), "alone, a recipe's team section stays out: {both}");
        // A path is text, not a skill.
        let path = skills.typed("s-stack-2", "review", "/tmp/x looks odd").unwrap().unwrap();
        assert!(path.starts_with("Use review:") && path.ends_with("The task: /tmp/x looks odd"), "{path}");
        // At most six; the rest stays in the task.
        for n in 1..=7 {
            write(&own, &format!("s{n}"), &format!("---\nname: s{n}\ndescription: step {n}\n---\nDo {n}."));
        }
        let skills = loaded(&own, &other, &[]);
        let many = skills.typed("s-stack-3", "s1", "/s2 /s3 /s4 /s5 /s6 /s7 go").unwrap().unwrap();
        assert!(many.starts_with("Use s1 and s2 and s3 and s4 and s5 and s6:"), "{many}");
        assert!(many.ends_with("The task: /s7 go"), "{many}");
        assert!(skills.typed("s-stack-4", "nonesuch", "x").is_none(), "not a skill: someone else's command");
    }

    /// A one-shot `bla -y "/swarm …"` runs the command before the session starts: the list is loaded then, not missed.
    /// Found live: the command fell through to the model as text, and the gate never opened.
    #[test]
    fn a_command_before_the_session_starts_still_finds_its_skill() {
        let (own, other) = two_folders("early");
        let skills = Skills::new(own, vec![other]).with_context(&std::env::temp_dir(), false, Vec::new());
        let prompt = skills.typed("s-early-1", "swarm", "fix the parser").expect("found without session_start").unwrap();
        assert!(prompt.contains("team_start"), "{prompt}");
        assert!(crate::team::team_allowed("s-early-1"));
    }

    /// The same for `/skills` itself: a one-shot `bla "/skills"` lists bla's own recipes and the user's skills, not "No
    /// skills yet" (found live, checking a test recipe before a run).
    #[test]
    fn skills_before_the_session_starts_lists_them() {
        let (own, other) = two_folders("early-list");
        write(&own, "mine", "---\nname: mine\ndescription: One of the user's.\n---\nDo it.\n");
        let skills = Skills::new(own, vec![other]).with_context(&std::env::temp_dir(), false, Vec::new());
        let listed = skills.listing();
        assert!(!listed.contains("No skills yet") && listed.contains("mine") && listed.contains("review"), "{listed}");
    }

    /// A review is kept: /review has a work folder of its own, made when it is typed and named in its prompt, so its report
    /// can be found again in /jobs' Work tab.
    #[test]
    fn a_review_keeps_its_report_in_a_work_folder() {
        let (own, other) = two_folders("review-work");
        let skills = Skills::new(own, vec![other]).with_context(&std::env::temp_dir(), false, Vec::new());
        let prompt = skills.typed("s-review-work", "review", "the parser change").unwrap().unwrap();
        let folder = prompt.split("keeps this work's files in ").nth(1).and_then(|r| r.split(':').next()).expect("named in the prompt");
        let folder = std::path::Path::new(folder);
        assert!(folder.starts_with(util::bla_home().join("work").join("review")) && folder.is_dir(), "{prompt}");
        assert!(std::fs::read_to_string(folder.join("conversation.json")).unwrap().contains("s-review-work"));
        assert!(prompt.contains("report.md"));
        let _ = std::fs::remove_dir_all(folder);
    }

    /// `/proof` alone in a new chat has no task: it says how to use it and nothing goes to the model. Picked from the
    /// command list, a recipe fills the box rather than running with nothing.
    #[test]
    fn a_recipe_that_needs_text_typed_alone_says_how_to_use_it() {
        let (own, other) = two_folders("bare");
        let skills = Skills::new(own, vec![other]).with_context(&std::env::temp_dir(), false, vec!["proof".into()]);
        let text = skills.usage_alone("proof", "", &[]).expect("usage, not a prompt");
        assert!(text.starts_with("Usage: /proof [statement to prove]"), "{text}");
        // Later in a conversation it means what has been talked about, and goes to the model.
        let talked = vec![Message { role: "user".into(), content: "is every prime above 2 odd?".into(), ..Default::default() }];
        assert!(skills.usage_alone("proof", "", &talked).is_none());
        assert!(skills.usage_alone("proof", "2 + 2 = 4", &[]).is_none(), "with a task it is a task");
        assert!(skills.usage_alone("review", "", &[]).is_none(), "review alone reviews the current change");
        // In the command list a recipe says what goes after it, so picking it waits for that.
        let help = skills.commands().into_iter().find(|c| c.name == "proof").unwrap().help;
        assert!(help.starts_with("[statement to prove]"), "{help}");
        let review = skills.commands().into_iter().find(|c| c.name == "review").unwrap().help;
        assert!(review.starts_with("[task]"), "{review}");
    }

    /// A typed /swarm, first or after a recipe, is what lets the main agent start a team, and in that conversation only.
    /// Loading the skill with the skill tool does not.
    #[test]
    fn only_a_typed_swarm_opens_the_team_gate() {
        let (own, other) = two_folders("gate");
        let skills = loaded(&own, &other, &[]);
        let cwd = std::env::temp_dir();
        let cancel = AtomicBool::new(false);
        let ctx = ToolCtx { cwd: &cwd, cancel: &cancel };
        // /swarm is the user's to type: the model is not shown it and cannot load it.
        let viewed = skills.tools()[0].run(&json!({"action": "view", "name": "swarm"}), &ctx);
        assert!(viewed.is_error && viewed.content.contains("type /swarm"), "{}", viewed.content);
        let mut sections = Vec::new();
        skills.system_prompt(&Session { id: "s-gate-0", cwd: &cwd, interactive: true, measured: None, measured_at: 0 }, &mut sections);
        assert!(!sections.concat().contains("- swarm"), "not listed for the model: {sections:?}");
        // A recipe the model loads comes without its team section, with how the user runs it as a team instead.
        let review = skills.tools()[0].run(&json!({"action": "view", "name": "review"}), &ctx);
        assert!(!review.content.contains("## As a team") && review.content.contains("/review /swarm"), "{}", review.content);
        // The guide to making skills, recipes, agent types and the rest is built in and listed.
        assert!(sections.concat().contains("- extend-bla"), "{sections:?}");
        assert!(!crate::team::team_allowed("s-gate-1"), "loading the skill is not the user asking");
        let typed = skills.typed("s-gate-1", "review", "/swarm the parser change").unwrap().unwrap();
        assert!(crate::team::team_allowed("s-gate-1"));
        assert!(!crate::team::team_allowed("s-gate-other"), "another conversation stays closed");
        assert!(typed.contains("## As a team") && typed.contains("pass the recipe review to team_start"), "{typed}");
        skills.typed("s-gate-2", "swarm", "/review the parser change").unwrap().unwrap();
        assert!(crate::team::team_allowed("s-gate-2"), "either order");
        // The old way says what the new one is.
        assert!(skills.typed("s-gate-3", "review", "swarm the parser").unwrap().unwrap_err().contains("/review /swarm TASK"));
        // One typed /swarm, one team: starting it closes the gate again.
        crate::team::use_team("s-gate-2");
        assert!(!crate::team::team_allowed("s-gate-2"));
    }

    /// A recipe's plugins must be on; what it uses is loaded with it; a work folder is made when it keeps one.
    #[test]
    fn a_recipe_brings_what_it_needs() {
        let (own, other) = two_folders("needs");
        write(&own, "notes", "---\nname: notes\ndescription: How we write notes\n---\nShort sentences.");
        write(
            &own,
            "paper",
            "---\nname: paper\ndescription: Write the paper\nmetadata:\n  plugins: proof\n  uses: notes\n  work: true\n---\nWrite it.",
        );
        let off = loaded(&own, &other, &["web"]);
        let why = off.typed("s-needs-1", "paper", "on imo").unwrap().unwrap_err();
        assert!(why.contains("needs the plugin proof"), "{why}");
        // A /swarm that was refused asked for nothing: the gate stays shut.
        assert!(off.typed("s-needs-2", "paper", "/swarm on imo").unwrap().is_err());
        assert!(!crate::team::team_allowed("s-needs-2"));
        let on = loaded(&own, &other, &["proof"]);
        let prompt = on.typed("s-needs-2", "paper", "on imo").unwrap().unwrap();
        assert!(prompt.contains("Write it.") && prompt.contains("Short sentences."), "uses is loaded with it: {prompt}");
        let folder = prompt.lines().find_map(|l| l.split(" keeps this work's files in ").nth(1)).map(|p| p.trim_end_matches(": write them there."))
            .expect("the work folder is named");
        let folder = PathBuf::from(folder);
        assert!(folder.starts_with(util::bla_home().join("work").join("paper")), "{}", folder.display());
        let record: Value = serde_json::from_str(&std::fs::read_to_string(folder.join("conversation.json")).unwrap()).unwrap();
        assert_eq!(record["session"], "s-needs-2", "the folder records the conversation that made it");
        assert!(on.listing().contains("paper") && on.listing().contains("recipe"), "{}", on.listing());
        // A recipe it uses needs its plugins too.
        write(&own, "draft", "---\nname: draft\ndescription: Draft it\nmetadata:\n  uses: paper\n---\nDraft.");
        let why = loaded(&own, &other, &["web"]).typed("s-needs-3", "draft", "on imo").unwrap().unwrap_err();
        assert!(why.contains("paper (draft uses it) needs the plugin proof"), "{why}");
    }

    /// A recipe that is there but broken says why when it is typed, instead of going to the model as plain text: a
    /// one-shot `bla "/name /swarm …"` did that, and the team it asked for was then refused.
    #[test]
    fn a_broken_recipe_typed_says_why() {
        let (own, other) = two_folders("broken");
        write(&own, "shaky", "---\nname: shaky\ndescription: Two teams\n---\nDo it.");
        std::fs::write(own.join("shaky/team.json"), r#"{"units": [{"id": "a", "goal": "g", "aftr": ["b"]}]}"#).unwrap();
        let skills = loaded(&own, &other, &[]);
        let why = skills.typed("s-broken", "shaky", "/swarm the parser").expect("known").unwrap_err();
        assert!(why.starts_with("/shaky was not loaded:") && why.contains("aftr"), "{why}");
        assert!(!crate::team::team_allowed("s-broken"), "and no team gate opened");
        assert!(skills.typed("s-broken", "never-heard-of", "x").is_none(), "a name nothing has is still not a command");
    }

    /// A built-in's name is bla's: only bla's own folder may replace it, and a clash elsewhere is shown, not silent.
    #[test]
    fn a_built_in_is_replaced_only_from_blas_own_folder() {
        let (own, other) = two_folders("clash");
        write(&other, "review", "---\nname: review\ndescription: someone else's review\n---\nLGTM.");
        let skills = loaded(&own, &other, &[]);
        assert!(skills.get("review").unwrap().built_in, "the built-in stays");
        assert!(skills.listing().contains("not loaded") && skills.listing().contains("the name review is taken by bla's own /review"), "{}", skills.listing());
        write(&own, "review", "---\nname: review\ndescription: our review\n---\nOur steps.");
        let skills = loaded(&own, &other, &[]);
        let mine = skills.get("review").unwrap();
        assert!(!mine.built_in && mine.description == "our review", "bla's own folder replaces it");
    }

    /// /skills shows a team's shape: how strict, and its stages worked out from `after`, race groups named; and a
    /// broken team.json as "not loaded: why".
    #[test]
    fn skills_shows_a_team_as_stages() {
        let (own, other) = two_folders("stages");
        write(&own, "duel", "---\nname: duel\ndescription: Two try, one checks\n---\nTry it.");
        std::fs::write(
            own.join("duel/team.json"),
            r#"{"units": [{"id": "fast", "race": "try", "goal": "g"}, {"id": "slow", "race": "try", "goal": "g"},
                          {"id": "check", "type": "explore", "after": ["try"], "check": "none", "goal": "g"}], "planner": false}"#,
        )
        .unwrap();
        write(&own, "loose", "---\nname: loose\ndescription: Broken\n---\nTry it.");
        std::fs::write(own.join("loose/team.json"), r#"{"units": [{"id": "a", "goal": "g", "race": "alone"}]}"#).unwrap();
        let listing = loaded(&own, &other, &[]).listing();
        assert!(listing.contains("strict team: together: race try (fast, slow) / then: check"), "{listing}");
        assert!(listing.contains("between team: last: merge; a planner may add units of type explore"), "the built-in review: {listing}");
        assert!(listing.contains("not loaded") && listing.contains("race group alone has one unit"), "{listing}");
    }

    #[test]
    fn built_in_skills_are_written_once() {
        let own = std::env::temp_dir().join(format!("bla-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&own);
        seed_built_ins(&own);
        assert!(own.join("arxiv/SKILL.md").exists());
        std::fs::remove_dir_all(own.join("arxiv")).unwrap();
        seed_built_ins(&own);
        assert!(!own.join("arxiv").exists(), "a deleted built-in skill stays deleted");
        let (name, description, _) = front_matter(BUILT_IN[0].1);
        assert_eq!(name.as_deref(), Some("arxiv"));
        assert!(description.is_some());
        let _ = std::fs::remove_dir_all(&own);
    }

}
