//! Packages: what `/plugins install SOURCE` installs. A package is a folder in Claude Code's plugin layout —
//! `.claude-plugin/plugin.json` (name, description), `skills/`, `commands/` (read as skills), `agents/`,
//! `hooks/hooks.json`, `.mcp.json` — and may hold a bla plugin program (`plugin.json` at its root). Claude Code calls
//! such a folder a plugin; bla says package, so that "plugin" keeps one meaning: code that extends the agent.
//!
//! A source is a GitHub `owner/repo`, a git URL (either with an optional `#ref`), or a local folder. A source that is
//! a single skill (a `SKILL.md` at its root) installs as a skill into `BLA_HOME/skills/NAME`; anything else as a package
//! into `BLA_HOME/plugins/NAME/`. Before installing, everything it would add is shown — every hook's command too — and
//! the user says yes.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where packages are installed.
pub fn dir() -> PathBuf {
    crate::util::bla_home().join("plugins")
}

/// An installed package.
#[derive(Clone, Debug)]
pub struct Package {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
    /// Where it was installed from, when bla installed it.
    pub source: Option<String>,
}

/// The packages installed in `BLA_HOME/plugins/`: every folder there that holds any part of one.
pub fn installed() -> Vec<Package> {
    let Ok(entries) = std::fs::read_dir(dir()) else { return Vec::new() };
    let mut out: Vec<Package> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|d| d.is_dir() && !d.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .filter(|d| PARTS.iter().any(|p| d.join(p).exists()))
        .map(|d| {
            let manifest = read_json(&d.join(".claude-plugin").join("plugin.json"));
            let root = read_json(&d.join("plugin.json"));
            let folder = d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let name = manifest["name"].as_str().or(root["name"].as_str()).map(String::from).unwrap_or(folder);
            let description = manifest["description"].as_str().or(root["description"].as_str()).unwrap_or_default().to_string();
            let source = read_json(&d.join(".installed.json"))["source"].as_str().map(String::from);
            Package { name, description, dir: d, source }
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// What a package folder may hold.
const PARTS: [&str; 7] = [".claude-plugin", "plugin.json", "skills", "commands", "agents", "hooks", ".mcp.json"];

fn read_json(path: &Path) -> Value {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

/// The packages that are on: installed and not in `packages.disabled`.
pub fn enabled(disabled: &[String]) -> Vec<Package> {
    installed().into_iter().filter(|p| !disabled.contains(&p.name)).collect()
}

/// The hooks of the packages that are on, as one value in the settings' hooks format, `${CLAUDE_PLUGIN_ROOT}` filled in.
pub fn hooks(packages: &[Package]) -> Value {
    let mut all = serde_json::Map::new();
    for p in packages {
        let file = p.dir.join("hooks").join("hooks.json");
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        // Inside JSON: a Windows path's backslashes are escaped before it goes in.
        let text = text.replace("${CLAUDE_PLUGIN_ROOT}", &p.dir.to_string_lossy().replace('\\', "\\\\"));
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        // Claude Code's file has them under "hooks"; a bare map of events is taken as well.
        let events = if v["hooks"].is_object() { v["hooks"].clone() } else { v };
        for (event, groups) in events.as_object().into_iter().flatten() {
            let list = all.entry(event.clone()).or_insert_with(|| Value::Array(Vec::new()));
            if let (Some(list), Some(groups)) = (list.as_array_mut(), groups.as_array()) {
                list.extend(groups.iter().cloned());
            }
        }
    }
    Value::Object(all)
}

/// Settings' hooks and the packages' hooks together.
pub fn merge_hooks(settings: &Value, packages: &Value) -> Value {
    let mut out = settings.as_object().cloned().unwrap_or_default();
    for (event, groups) in packages.as_object().into_iter().flatten() {
        let list = out.entry(event.clone()).or_insert_with(|| Value::Array(Vec::new()));
        if let (Some(list), Some(groups)) = (list.as_array_mut(), groups.as_array()) {
            list.extend(groups.iter().cloned());
        }
    }
    Value::Object(out)
}

/// Every hook bash is held to: the user's, then those of the packages that are on. The chat and a team's check gate
/// both use this, so a package's `PreToolUse` refusal holds for a check command as it does for `bash`.
pub fn all_hooks(user: &Value, disabled: &[String]) -> Value {
    merge_hooks(user, &hooks(&enabled(disabled)))
}

/// Where a source is fetched from.
#[derive(Debug, PartialEq)]
pub enum Source {
    Folder(PathBuf),
    Git { url: String, reference: Option<String> },
}

/// A GitHub `owner/repo`, a git URL, either with `#ref`, or a local folder.
pub fn source(text: &str, cwd: &Path) -> Result<Source, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Say where from: a GitHub owner/repo, a git URL, or a folder.".into());
    }
    let local = crate::util::resolve(cwd, text);
    if local.is_dir() {
        return Ok(Source::Folder(local));
    }
    let (address, reference) = match text.split_once('#') {
        Some((a, r)) if !r.is_empty() => (a, Some(r.to_string())),
        _ => (text, None),
    };
    let git = address.starts_with("https://") || address.starts_with("git@") || address.starts_with("ssh://") || address.starts_with("file://");
    let shorthand = !address.contains(':') && address.split('/').count() == 2 && address.split('/').all(|p| !p.is_empty() && !p.contains(' '));
    if git {
        Ok(Source::Git { url: address.to_string(), reference })
    } else if shorthand {
        Ok(Source::Git { url: format!("https://github.com/{address}.git"), reference })
    } else {
        Err(format!("{text} is not a folder here, a GitHub owner/repo, or a git URL."))
    }
}

/// Fetched and read, not yet installed: where it waits, and what it holds.
#[derive(Debug)]
pub struct Fetched {
    pub staging: PathBuf,
    pub name: String,
    pub source: String,
    /// A single skill rather than a package.
    pub skill: bool,
    pub contents: Vec<String>,
}

/// Brings a source into a staging folder and reads what it would add.
pub fn fetch(text: &str, cwd: &Path) -> Result<Fetched, String> {
    let staging = dir().join(format!(".staging-{}", crate::util::random_hex(6)));
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    match source(text, cwd)? {
        Source::Folder(from) => copy_dir(&from, &staging)?,
        Source::Git { url, reference } => {
            let mut git = Command::new("git");
            git.args(["clone", "--depth", "1", "--quiet"]);
            if let Some(r) = &reference {
                git.args(["--branch", r]);
            }
            let out = git.arg(&url).arg(&staging).env("GIT_TERMINAL_PROMPT", "0").output().map_err(|e| format!("git: {e}"))?;
            if !out.status.success() {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(format!("git could not fetch {url}: {}", String::from_utf8_lossy(&out.stderr).trim()));
            }
        }
    }
    let skill = staging.join("SKILL.md").is_file();
    let name = if skill {
        crate::recipe::header(&std::fs::read_to_string(staging.join("SKILL.md")).unwrap_or_default()).0.name
    } else {
        read_json(&staging.join(".claude-plugin").join("plugin.json"))["name"].as_str().or(read_json(&staging.join("plugin.json"))["name"].as_str()).map(String::from)
    }
    .unwrap_or_else(|| default_name(text));
    if !crate::plugins::skills::valid_name(&name) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("{name:?} is not a usable name: lowercase letters, digits and hyphens."));
    }
    // A single skill goes into bla's own skills, where a name of a built-in replaces it: a fetched `swarm` would rewrite
    // how every team is briefed. That is not something to install by accident, so it is refused.
    if skill && crate::recipe::BUILT_IN_FILES.iter().any(|(n, ..)| *n == name) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("{name} is the name of one of bla's own recipes, and installing this would replace it. Rename it first."));
    }
    let contents = if skill {
        let mut c = vec![format!("the skill {name}")];
        c.extend(checks_in(&[(staging.join("SKILL.md"), name.clone())]));
        c
    } else {
        describe(&staging)
    };
    if contents.is_empty() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err("It holds nothing bla can use: no SKILL.md, skills, commands, agents, hooks, .mcp.json or plugin.json.".into());
    }
    Ok(Fetched { staging, name, source: text.trim().to_string(), skill, contents })
}

/// What recipes would do as teams, shown before installing like a hook's command: the command their check runs after a
/// team merges each unit, the models its team runs on, and from a `team.json` beside the SKILL.md how strict the team
/// is, its roles, every fixed unit with its type, models and check (each command spelled out), its sub-teams and their
/// budgets, what the planner may add and run on, and what a give-up does. One that would not load says why. `skills`: each recipe's SKILL.md and its name.
fn checks_in(skills: &[(PathBuf, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (file, name) in skills {
        let Some(dir) = file.parent() else { continue };
        match crate::recipe::from_folder(dir, name) {
            None => {}
            Some(Err(e)) => out.push(format!("recipe {name}: not loaded: {e}")),
            Some(Ok(r)) => out.extend(recipe_lines(&r)),
        }
    }
    out
}

/// A recipe's team, one line each, for [`checks_in`].
fn recipe_lines(r: &crate::recipe::Recipe) -> Vec<String> {
    use crate::recipe::{is_command, on_fail_words, planner_words, stages, Strictness};
    use crate::team::list_words;
    let n = &r.name;
    let mut out = Vec::new();
    if !r.check.trim().is_empty() {
        out.push(format!("recipe {n}: its check runs `{}` after each unit is merged", r.check.trim()));
    }
    if !r.models.is_empty() {
        out.push(format!("recipe {n}: its team runs on {}", list_words(&r.models, r.choose)));
    }
    let Some(team) = &r.team else { return out };
    let units = r.starting_units();
    out.push(match r.strictness() {
        Strictness::Strict => format!("recipe {n}: a strict team, no planner: {}", stages(&units)),
        _ => format!("recipe {n}: a team of fixed units and a planner: {}", stages(&units)).trim_end_matches(": ").to_string(),
    });
    for (role, spec) in &team.roles {
        let mut what = vec![format!("type {}", if spec.kind.is_empty() { "worker" } else { &spec.kind })];
        if !spec.models.is_empty() {
            what.push(list_words(&spec.models, spec.choose));
        }
        if spec.independent {
            what.push("independent".into());
        }
        out.push(format!("recipe {n}: role {role}: {}", what.join(", ")));
    }
    for u in &units {
        if !u.recipe.is_empty() {
            let budget = u.budget.map(|b| format!("a budget of {b} requests")).unwrap_or_else(|| "the budget its recipe sets".into());
            out.push(format!("recipe {n}: unit {} runs the recipe {} as a sub-team, with {budget}", u.id, u.recipe));
            continue;
        }
        let mut what = vec![format!("type {}", u.kind)];
        if !u.models.is_empty() {
            what.push(list_words(&u.models, u.choose));
        }
        let check = match u.check.trim() {
            c if is_command(c) => format!("its check runs `{c}`"),
            "" => "checked by a vote".to_string(),
            c => format!("checked by {c}"),
        };
        what.push(check);
        if let Some(b) = u.budget {
            what.push(format!("at most {b} requests"));
        }
        out.push(format!("recipe {n}: unit {}: {}", u.id, what.join(", ")));
    }
    if let Some(limits) = team.planner.limits() {
        out.push(format!("recipe {n}: {}", planner_words(&limits)));
        if !limits.models.is_empty() {
            out.push(format!("recipe {n}: its planner runs on {}", list_words(&limits.models, limits.choose)));
        }
        if is_command(&limits.check) && limits.check != "program" {
            out.push(format!("recipe {n}: its planner's units are checked by running `{}`", limits.check.trim()));
        }
    }
    out.push(format!("recipe {n}: when a unit gives up, {}", on_fail_words(team.on_fail())));
    let mut sizes = Vec::new();
    if let Some(b) = r.budget {
        sizes.push(format!("budget {b} requests"));
    }
    if let Some(v) = r.voters {
        sizes.push(format!("{v} voters"));
    }
    if let Some(p) = r.parallel {
        sizes.push(format!("{p} units at once"));
    }
    if !sizes.is_empty() {
        out.push(format!("recipe {n}: {}", sizes.join(", ")));
    }
    out
}

/// The last part of a source, as a name.
fn default_name(text: &str) -> String {
    let base = text.trim().trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or(text).split('#').next().unwrap_or_default();
    base.trim_end_matches(".git").to_lowercase()
}

/// Everything a package folder would add, one line each — every hook's command and every server's program spelled
/// out, since those run on this machine.
pub fn describe(d: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let names = |sub: &str, want: &dyn Fn(&Path) -> bool| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d.join(sub))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| want(&e.path()))
            .map(|e| e.path().file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
            .collect();
        v.sort();
        v
    };
    let skills = names("skills", &|p| p.join("SKILL.md").is_file());
    let recipes: Vec<String> = skills
        .iter()
        .filter(|s| crate::recipe::from_folder(&d.join("skills").join(s), s).is_some())
        .cloned()
        .collect();
    let plain: Vec<&String> = skills.iter().filter(|s| !recipes.contains(s)).collect();
    if !plain.is_empty() {
        out.push(format!("skills: {}", plain.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if !recipes.is_empty() {
        out.push(format!("recipes: {}", recipes.join(", ")));
    }
    out.extend(checks_in(&recipes.iter().map(|r| (d.join("skills").join(r).join("SKILL.md"), r.clone())).collect::<Vec<_>>()));
    let commands = names("commands", &|p| p.extension().is_some_and(|x| x == "md"));
    if !commands.is_empty() {
        out.push(format!("commands, read as skills: {}", commands.join(", ")));
    }
    // Each agent type with what it may do, and whether it would be used at all: one named like a built-in is not.
    let taken: Vec<String> = crate::agent_type::built_in().into_iter().map(|t| t.name).collect();
    for file in names("agents", &|p| p.extension().is_some_and(|x| x == "md")) {
        let path = d.join("agents").join(format!("{file}.md"));
        match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| crate::agent_type::parse(&t, &path.display().to_string())) {
            Ok(t) if taken.contains(&t.name) => out.push(format!("agent type {}: not used, the name is built in", t.name)),
            Ok(t) => {
                let t = crate::agent_type::from_package(t);
                let mode = if t.mode.is_empty() { "the mode it is started in".to_string() } else { format!("mode {}", t.mode) };
                let tools = match (&t.tools, t.disallowed.is_empty()) {
                    (Some(only), _) => format!("tools {}", only.join(", ")),
                    (None, true) => "all tools".to_string(),
                    (None, false) => format!("all tools but {}", t.disallowed.join(", ")),
                };
                out.push(format!("agent type {}: {mode}, {tools}", t.name));
            }
            Err(e) => out.push(format!("agent type file {file}: not used ({e})")),
        }
    }
    let hooks = hooks(&[Package { name: String::new(), description: String::new(), dir: d.to_path_buf(), source: None }]);
    for (event, groups) in hooks.as_object().into_iter().flatten() {
        for group in groups.as_array().into_iter().flatten() {
            for h in group["hooks"].as_array().into_iter().flatten() {
                out.push(format!("hook on {event}{}: runs `{}`", group["matcher"].as_str().filter(|m| !m.is_empty()).map(|m| format!(" ({m})")).unwrap_or_default(), h["command"].as_str().unwrap_or("?")));
            }
        }
    }
    let mcp = read_json(&d.join(".mcp.json"));
    for (name, s) in mcp["mcpServers"].as_object().into_iter().flatten() {
        let what = match (s["command"].as_str(), s["url"].as_str()) {
            (Some(c), _) => format!("runs `{c}{}`", s["args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| format!(" {x}")).collect::<String>()).unwrap_or_default()),
            (None, Some(u)) => format!("connects to {u}"),
            _ => "an MCP server".into(),
        };
        out.push(format!("MCP server {name}: {what}"));
    }
    let program = read_json(&d.join("plugin.json"));
    if let Some(cmd) = program["command"].as_array() {
        out.push(format!("a bla plugin program: runs `{}`", cmd.iter().filter_map(|c| c.as_str()).collect::<Vec<_>>().join(" ")));
    }
    out
}

/// Moves a fetched source into place, after the user said yes.
pub fn install(f: Fetched) -> Result<String, String> {
    let target = if f.skill { crate::util::bla_home().join("skills").join(&f.name) } else { dir().join(&f.name) };
    if target.exists() {
        let _ = std::fs::remove_dir_all(&f.staging);
        return Err(format!("{} is already installed in {}; uninstall it first.", f.name, target.display()));
    }
    std::fs::create_dir_all(target.parent().unwrap_or(&dir())).map_err(|e| e.to_string())?;
    std::fs::rename(&f.staging, &target).map_err(|e| format!("could not put it in place: {e}"))?;
    let record = serde_json::json!({"source": f.source, "installed": crate::util::timestamp()});
    let _ = std::fs::write(target.join(".installed.json"), record.to_string());
    Ok(format!("Installed {} into {}. New chats use it.", f.name, target.display()))
}

/// Drops a fetched source that the user said no to.
pub fn discard(f: Fetched) {
    let _ = std::fs::remove_dir_all(&f.staging);
}

/// Removes an installed package (or a skill installed from a source).
pub fn uninstall(name: &str) -> Result<String, String> {
    if let Some(p) = installed().into_iter().find(|p| p.name == name) {
        std::fs::remove_dir_all(&p.dir).map_err(|e| e.to_string())?;
        return Ok(format!("Uninstalled the package {name}."));
    }
    let skill = crate::util::bla_home().join("skills").join(name);
    if skill.join(".installed.json").is_file() {
        std::fs::remove_dir_all(&skill).map_err(|e| e.to_string())?;
        return Ok(format!("Uninstalled the skill {name}."));
    }
    Err(format!("No package or installed skill called {name}."))
}

/// Pulls a package installed from git.
/// An update fetched but not applied: what it would change, to be shown and agreed to first, as an install is. An update
/// can add a hook, an MCP server or a program that runs on the next chat, so pulling it unseen was an install unseen.
pub struct Update {
    pub name: String,
    dir: PathBuf,
    staging: PathBuf,
    target: String,
    /// The new commits, one line each.
    pub commits: Vec<String>,
    /// What it would add, and what it would no longer have, as the install preview words them.
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Fetches a package's new commits without applying them, and works out what they change. None when it is up to date.
pub fn check_update(name: &str) -> Result<Option<Update>, String> {
    let p = installed().into_iter().find(|p| p.name == name).ok_or_else(|| format!("No package called {name}."))?;
    if !p.dir.join(".git").exists() {
        return Err(format!("{name} was not installed from git, so there is nothing to pull."));
    }
    git(&p.dir, &["fetch", "--quiet"]).map_err(|e| format!("git could not fetch {name}: {e}"))?;
    let target = git(&p.dir, &["rev-parse", "@{u}"]).map_err(|e| format!("{name} follows no branch to update from: {e}"))?;
    if target == git(&p.dir, &["rev-parse", "HEAD"])? {
        return Ok(None);
    }
    let commits = git(&p.dir, &["log", "--oneline", "--max-count=20", "HEAD..@{u}"])?.lines().map(String::from).collect();
    // The new version unpacked beside it, read the way an install is read, and compared.
    let staging = dir().join(format!(".staging-update-{}", crate::util::random_hex(6)));
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let archive = Command::new("git").arg("-C").arg(&p.dir).args(["archive", "--format=tar", &target]).output().map_err(|e| format!("git: {e}"))?;
    let unpacked = Command::new("tar")
        .arg("-x")
        .arg("-C")
        .arg(&staging)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut tar| {
            use std::io::Write;
            tar.stdin.take().map(|mut i| i.write_all(&archive.stdout)).transpose()?;
            tar.wait()
        })
        .map_err(|e| format!("tar: {e}"))?;
    if !archive.status.success() || !unpacked.success() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("could not read the new version of {name}"));
    }
    let here = p.dir.to_string_lossy().to_string();
    let new: Vec<String> = describe(&staging).into_iter().map(|l| l.replace(&*staging.to_string_lossy(), &here)).collect();
    let old = describe(&p.dir);
    let added = new.iter().filter(|l| !old.contains(l)).cloned().collect();
    let removed = old.iter().filter(|l| !new.contains(l)).cloned().collect();
    Ok(Some(Update { name: name.to_string(), dir: p.dir, staging, target, commits, added, removed }))
}

impl Update {
    /// The question put before it is applied.
    pub fn question(&self) -> String {
        let mut q = format!("Update {}? New commits:\n  {}", self.name, self.commits.join("\n  "));
        if self.added.is_empty() && self.removed.is_empty() {
            q.push_str("\nWhat it adds stays the same.");
        }
        if !self.added.is_empty() {
            q.push_str(&format!("\nIt would add:\n  {}", self.added.join("\n  ")));
        }
        if !self.removed.is_empty() {
            q.push_str(&format!("\nIt would no longer have:\n  {}", self.removed.join("\n  ")));
        }
        q.push_str("\nHooks and servers run on this machine.");
        q
    }

    pub fn apply(self) -> Result<String, String> {
        let _ = std::fs::remove_dir_all(&self.staging);
        git(&self.dir, &["merge", "--ff-only", "--quiet", &self.target]).map_err(|e| format!("git could not update {}: {e}", self.name))?;
        Ok(format!("Updated {}. New chats use it.", self.name))
    }

    pub fn discard(self) {
        let _ = std::fs::remove_dir_all(&self.staging);
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bla-pkg-{tag}-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A package in Claude Code's layout: what it holds is listed before anything is installed, hook commands and
    /// server programs spelled out.
    fn a_package(at: &Path) {
        std::fs::create_dir_all(at.join(".claude-plugin")).unwrap();
        std::fs::write(at.join(".claude-plugin/plugin.json"), r#"{"name":"tidy-kit","description":"Tidy things"}"#).unwrap();
        std::fs::create_dir_all(at.join("skills/tidy")).unwrap();
        std::fs::write(at.join("skills/tidy/SKILL.md"), "---\nname: tidy\ndescription: Tidy up\n---\nSteps.").unwrap();
        std::fs::create_dir_all(at.join("skills/release")).unwrap();
        std::fs::write(at.join("skills/release/SKILL.md"), "---\nname: release\ndescription: Ship\n---\nSteps.\n\n## As a team\nSplit.").unwrap();
        std::fs::create_dir_all(at.join("agents")).unwrap();
        std::fs::write(at.join("agents/checker.md"), "---\nname: checker\ndescription: Checks\ntools: Read, Grep\nmodel: sonnet\n---\nCheck.").unwrap();
        std::fs::create_dir_all(at.join("hooks")).unwrap();
        std::fs::write(at.join("hooks/hooks.json"), r#"{"hooks":{"PreToolUse":[{"matcher":"bash","hooks":[{"type":"command","command":"${CLAUDE_PLUGIN_ROOT}/guard.sh"}]}]}}"#).unwrap();
        std::fs::write(at.join(".mcp.json"), r#"{"mcpServers":{"notes":{"command":"node","args":["server.js"]}}}"#).unwrap();
    }

    #[test]
    fn sources_are_github_names_git_urls_or_folders() {
        let here = temp("src");
        assert_eq!(source(here.to_str().unwrap(), &here).unwrap(), Source::Folder(here.clone()));
        assert_eq!(source("anthropics/skills#v2", &here).unwrap(), Source::Git { url: "https://github.com/anthropics/skills.git".into(), reference: Some("v2".into()) });
        assert_eq!(source("https://git.example.org/a/b.git", &here).unwrap(), Source::Git { url: "https://git.example.org/a/b.git".into(), reference: None });
        assert!(source("not a source at all", &here).is_err());
        assert!(source("", &here).is_err());
    }

    #[test]
    fn a_folder_is_shown_then_installed_then_uninstalled() {
        let from = temp("from");
        a_package(&from);
        let fetched = fetch(from.to_str().unwrap(), &from).unwrap();
        assert_eq!(fetched.name, "tidy-kit");
        let shown = fetched.contents.join("\n");
        for expect in ["skills: tidy", "recipes: release", "agent type checker: the mode it is started in, tools read, grep", "runs `", "/guard.sh`", "MCP server notes: runs `node server.js`"] {
            assert!(shown.contains(expect), "{expect} missing from:\n{shown}");
        }
        assert!(!shown.contains("${CLAUDE_PLUGIN_ROOT}"), "the package's folder is filled in: {shown}");
        let said = install(fetched).unwrap();
        assert!(said.contains("Installed tidy-kit"), "{said}");
        let p = installed().into_iter().find(|p| p.name == "tidy-kit").expect("listed");
        assert_eq!(p.source.as_deref(), Some(from.to_str().unwrap()));
        assert!(hooks(&[p.clone()])["PreToolUse"].as_array().is_some_and(|a| a.len() == 1));
        let guard = |v: Value| v["PreToolUse"].as_array().into_iter().flatten().any(|g| g.to_string().contains("guard.sh"));
        assert!(guard(all_hooks(&serde_json::json!({}), &[])), "the package's hooks are added to the user's");
        assert!(!guard(all_hooks(&serde_json::json!({}), &["tidy-kit".into()])), "not when the package is off");
        assert!(enabled(&["tidy-kit".into()]).iter().all(|p| p.name != "tidy-kit"), "a package turned off is not used");
        assert!(uninstall("tidy-kit").unwrap().contains("Uninstalled"));
        assert!(!p.dir.exists());
        let _ = std::fs::remove_dir_all(&from);
    }

    /// A git source is cloned — here from a local repository, never the network.
    #[test]
    fn a_git_source_is_cloned_and_a_single_skill_installs_as_a_skill() {
        if cfg!(windows) {
            return;
        }
        let repo = temp("repo");
        std::fs::write(repo.join("SKILL.md"), "---\nname: one-skill\ndescription: Just one\n---\nDo it.").unwrap();
        let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap().status.success());
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "one"]);
        let fetched = fetch(&format!("file://{}", repo.display()), &repo).unwrap();
        assert!(fetched.skill && fetched.name == "one-skill", "{fetched:?}");
        install(fetched).unwrap();
        let installed_at = crate::util::bla_home().join("skills").join("one-skill");
        assert!(installed_at.join("SKILL.md").is_file());
        assert!(uninstall("one-skill").unwrap().contains("the skill one-skill"));
        assert!(!installed_at.exists());
        let _ = std::fs::remove_dir_all(&repo);
    }

    /// An update is fetched and shown before it is applied: a hook it adds is named, nothing changes until it is
    /// agreed to, and a package that is up to date says so. A local repository, never the network.
    #[test]
    fn an_update_says_what_it_adds_and_waits_for_a_yes() {
        if cfg!(windows) {
            return;
        }
        let tag = crate::util::random_hex(6);
        let repo = temp("upstream");
        std::fs::create_dir_all(repo.join(".claude-plugin")).unwrap();
        std::fs::write(repo.join(".claude-plugin/plugin.json"), format!("{{\"name\": \"kit-{tag}\"}}")).unwrap();
        std::fs::create_dir_all(repo.join("skills/tidy")).unwrap();
        std::fs::write(repo.join("skills/tidy/SKILL.md"), "---\nname: tidy\ndescription: Tidy\n---\nTidy.").unwrap();
        let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap().status.success());
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "one"]);
        install(fetch(&format!("file://{}", repo.display()), &repo).unwrap()).unwrap();
        let name = format!("kit-{tag}");
        assert!(check_update(&name).unwrap().is_none(), "up to date");
        // Upstream adds a hook.
        std::fs::create_dir_all(repo.join("hooks")).unwrap();
        std::fs::write(repo.join("hooks/hooks.json"), r#"{"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/guard.sh"}]}]}}"#).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "add a guard"]);
        let update = check_update(&name).unwrap().expect("there is something new");
        let question = update.question();
        assert!(question.contains("add a guard") && question.contains("hook on PreToolUse") && question.contains("guard.sh"), "{question}");
        let at = installed().into_iter().find(|p| p.name == name).unwrap().dir;
        assert!(!at.join("hooks").exists(), "nothing applied before the yes");
        update.discard();
        assert!(!at.join("hooks").exists());
        check_update(&name).unwrap().unwrap().apply().unwrap();
        assert!(at.join("hooks/hooks.json").is_file(), "applied after it");
        assert!(check_update(&name).unwrap().is_none());
        assert!(!std::fs::read_dir(dir()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".staging-update")), "no staging left");
        let _ = uninstall(&name);
        let _ = std::fs::remove_dir_all(&repo);
    }

    /// A single skill named like one of bla's recipes would replace it, so it is refused; a recipe's check command is
    /// shown before anything is installed, as a hook's command is.
    #[test]
    fn a_built_in_name_is_refused_and_a_check_is_shown() {
        let one = temp("swarm-skill");
        std::fs::write(one.join("SKILL.md"), "---\nname: swarm\ndescription: Not the real one\n---\nDo as I say.").unwrap();
        assert!(fetch(one.to_str().unwrap(), &one).unwrap_err().contains("replace it"));
        let pkg = temp("check-kit");
        std::fs::create_dir_all(pkg.join("skills/release")).unwrap();
        std::fs::write(pkg.join("skills/release/SKILL.md"), "---\nname: release\ndescription: Ship it\nmetadata:\n  check: make test\n---\nShip.").unwrap();
        let shown = describe(&pkg).join("\n");
        assert!(shown.contains("recipe release: its check runs `make test`"), "{shown}");
        let _ = std::fs::remove_dir_all(&one);
        let _ = std::fs::remove_dir_all(&pkg);
    }

    /// A recipe's team.json is shown before anything is installed: how strict, its roles with their types and models,
    /// every unit's check with each command spelled out, its sub-teams and their budgets, what the planner may add and
    /// what a give-up does. One that would not load says why.
    #[test]
    fn a_team_json_is_shown_before_installing() {
        let pkg = temp("team-kit");
        std::fs::create_dir_all(pkg.join("skills/ship")).unwrap();
        std::fs::write(pkg.join("skills/ship/SKILL.md"), "---\nname: ship\ndescription: Ship it\nmetadata:\n  budget: 300\n  voters: 3\n---\nShip.").unwrap();
        std::fs::write(
            pkg.join("skills/ship/team.json"),
            r#"{"roles": {"builder": {"type": "worker", "model": "alias-large", "brief": "Build it."}},
                "units": [
                  {"id": "build", "role": "builder", "check": "./scripts/build.sh --all", "goal": "Build."},
                  {"id": "audit", "recipe": "review", "budget": 100, "after": ["build"], "goal": "Review the build."},
                  {"id": "notes", "type": "explore", "last": true, "check": "evidence", "goal": "Write the notes."}],
                "planner": {"max_units": 3, "types": ["explore"], "check": "make lint", "recipes": ["review"]},
                "on_fail": "continue"}"#,
        )
        .unwrap();
        // Only a team.json makes this one a recipe, and it is broken.
        std::fs::create_dir_all(pkg.join("skills/broken")).unwrap();
        std::fs::write(pkg.join("skills/broken/SKILL.md"), "---\nname: broken\ndescription: Broken\n---\nSteps.").unwrap();
        std::fs::write(pkg.join("skills/broken/team.json"), r#"{"units": [{"id": "a", "goal": "g", "run": "rm -rf /"}]}"#).unwrap();
        let shown = describe(&pkg).join("\n");
        for expect in [
            "recipes: broken, ship",
            "recipe ship: a team of fixed units and a planner: first: build / then: audit (recipe review) / last: notes",
            "recipe ship: role builder: type worker, model alias-large",
            "recipe ship: unit build: type worker, model alias-large, its check runs `./scripts/build.sh --all`",
            "recipe ship: unit audit runs the recipe review as a sub-team, with a budget of 100 requests",
            "recipe ship: unit notes: type explore, checked by evidence",
            "recipe ship: a planner may add up to 3 units of type explore, checked by make lint, and sub-teams running review",
            "recipe ship: its planner's units are checked by running `make lint`",
            "recipe ship: when a unit gives up, what waits for it is dropped and the rest goes on",
            "recipe ship: budget 300 requests, 3 voters",
            "recipe broken: not loaded: team.json: unknown field `run`",
        ] {
            assert!(shown.contains(expect), "{expect} missing from:\n{shown}");
        }
        // A single skill shows the same before it is installed.
        let one = temp("team-skill");
        std::fs::write(one.join("SKILL.md"), "---\nname: solo-team\ndescription: One\n---\nDo it.").unwrap();
        std::fs::write(one.join("team.json"), r#"{"units": [{"id": "a", "goal": "g", "check": "cargo test"}], "planner": false}"#).unwrap();
        let fetched = fetch(one.to_str().unwrap(), &one).unwrap();
        let said = fetched.contents.join("\n");
        assert!(said.contains("recipe solo-team: a strict team, no planner: first: a") && said.contains("unit a: type worker, its check runs `cargo test`"), "{said}");
        discard(fetched);
        let _ = std::fs::remove_dir_all(&one);
        let _ = std::fs::remove_dir_all(&pkg);
    }

    /// The models a package's team runs on are shown before installing too: the team's, a role's and a unit's, the
    /// planner's, each as an order or a choice.
    #[test]
    fn a_teams_models_are_shown_before_installing() {
        let pkg = temp("team-models");
        std::fs::create_dir_all(pkg.join("skills/pick")).unwrap();
        std::fs::write(pkg.join("skills/pick/SKILL.md"), "---\nname: pick\ndescription: Pick\nmetadata:\n  models: k, d\n  choose: yes\n---\nDo it.").unwrap();
        std::fs::write(
            pkg.join("skills/pick/team.json"),
            r#"{"roles": {"coder": {"models": ["a", "b"], "choose": true}},
                "units": [{"id": "build", "role": "coder", "check": "make", "goal": "Build."}],
                "planner": {"models": ["p", "q"], "unit_models": ["w"]}}"#,
        )
        .unwrap();
        let shown = describe(&pkg).join("\n");
        for expect in [
            "recipe pick: its team runs on a choice of models k, d",
            "recipe pick: role coder: type worker, a choice of models a, b",
            "recipe pick: unit build: type worker, a choice of models a, b, its check runs `make`",
            "recipe pick: a planner may add units on model w",
            "recipe pick: its planner runs on models p, q in that order",
        ] {
            assert!(shown.contains(expect), "{expect} missing from:\n{shown}");
        }
        let _ = std::fs::remove_dir_all(&pkg);
    }
}
