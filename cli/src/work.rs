//! Work folders: what bla keeps of one piece of work — a team's plan and board, an audit, or a recipe's files (a
//! proof's, say) — finished or not. They live in `BLA_HOME/work/<kind>/<id>/`; folders from before that, in
//! `BLA_HOME/swarms/`, `BLA_HOME/proof/projects/` and `BLA_HOME/audits/`, are listed too. `/jobs` shows them in its
//! Work tab, where one can be opened (its conversation shown to read, with main on the strip to come back) or deleted.
//! So is each project's team ledger, `BLA_HOME/work/ledger/<project key>.jsonl` (see `team::ledger`): a file, not a
//! folder, listed with the project it is about.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// The recipe work folder made for this conversation that `path` is in — `BLA_HOME/work/<recipe>/<id>/`, its
/// `conversation.json` naming this agent — or None. Writing there is the recipe's own work, so it does not ask (as a
/// write in the project does not), and a team the recipe starts may work there.
pub fn this_chats_folder(path: &Path) -> Option<PathBuf> {
    folder_of(path, &crate::registry::self_id()?)
}

/// The newest work folder of `recipe` that this conversation made (`BLA_HOME/work/<recipe>/<id>/`): where the team of a
/// recipe whose team works in its folder (`work: team`) runs. bla picks it, never the model.
pub fn this_chats_newest(recipe: &str) -> Option<PathBuf> {
    let me = crate::registry::self_id()?;
    newest_of(recipe, &me)
}

/// As `this_chats_newest`, for the conversation `me`.
fn newest_of(recipe: &str, me: &str) -> Option<PathBuf> {
    let root = crate::util::bla_home().join("work").join(recipe);
    let mut mine: Vec<PathBuf> = std::fs::read_dir(&root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|d| read_json(&d.join("conversation.json"))["agent"].as_str() == Some(me))
        .collect();
    // Ids start with the date and time: the last is the newest.
    mine.sort();
    mine.pop().map(|d| crate::util::real_path(&d))
}

/// As `this_chats_folder`, for the conversation `me`.
fn folder_of(path: &Path, me: &str) -> Option<PathBuf> {
    let work = crate::util::real_path(&crate::util::bla_home().join("work"));
    let rel = crate::util::real_path(path).strip_prefix(&work).ok()?.to_path_buf();
    let mut parts = rel.components();
    let (kind, id) = (parts.next()?, parts.next()?);
    let dir = work.join(kind).join(id);
    (read_json(&dir.join("conversation.json"))["agent"].as_str() == Some(me)).then_some(dir)
}

/// One work folder, as the Work tab shows it.
#[derive(Clone, Debug)]
pub struct Item {
    /// team, proof, audit, or the recipe's name.
    pub kind: String,
    pub id: String,
    pub dir: PathBuf,
    pub title: String,
    /// In a few words: running, finished, its verdict.
    pub state: String,
    /// Still running: it cannot be deleted.
    pub running: bool,
    /// The session of the conversation that made it, when that was recorded.
    pub session: Option<String>,
    /// The project it is about, for work that belongs to a project rather than to a conversation (a team ledger).
    pub project: Option<PathBuf>,
}

/// The kind of a team ledger: `BLA_HOME/work/ledger/`, one file per project.
pub const LEDGER: &str = "ledger";

fn read_json(path: &Path) -> Value {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

fn pid_alive(path: &Path) -> bool {
    std::fs::read_to_string(path).ok().and_then(|t| t.trim().parse::<u32>().ok()).is_some_and(crate::audit::alive)
}

/// The folders where work is kept, each with the kind of work in it: the current layout and the older one.
fn roots() -> Vec<(String, PathBuf)> {
    let home = crate::util::bla_home();
    let mut out = Vec::new();
    if let Ok(kinds) = std::fs::read_dir(home.join("work")) {
        for k in kinds.flatten().filter(|k| k.path().is_dir()) {
            out.push((k.file_name().to_string_lossy().to_string(), k.path()));
        }
    }
    out.push(("team".into(), home.join("swarms")));
    // bla's own old place, never the folder a user chose to install Lean in: every folder in that one would have been
    // listed as a proof, and `k` deletes.
    out.push(("proof".into(), crate::plugins::lean::default_root().join("projects")));
    out.push(("audit".into(), home.join("audits")));
    out
}

fn item(kind: &str, dir: &Path) -> Item {
    let id = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut it = Item { kind: kind.into(), id: id.clone(), dir: dir.to_path_buf(), title: String::new(), state: String::new(), running: false, session: None, project: None };
    match kind {
        LEDGER => {
            let records = crate::team::ledger::read(dir);
            let project = records.iter().rev().map(|r| r.project.as_str()).find(|p| !p.is_empty()).map(PathBuf::from);
            it.id = id.trim_end_matches(".jsonl").to_string();
            it.title = format!("team ledger of {}", project.as_ref().map(|p| crate::util::display_path(&crate::util::home(), p)).unwrap_or_else(|| it.id.clone()));
            it.state = format!("{} unit{}", records.len(), if records.len() == 1 { "" } else { "s" });
            it.project = project;
        }
        "team" => {
            it.title = std::fs::read_to_string(dir.join("title")).unwrap_or_default().trim().to_string();
            it.running = crate::team::running(&dir);
            let plan = read_json(&dir.join("plan.json"));
            it.state = if it.running {
                "running".into()
            } else if plan["finished"].as_bool().unwrap_or(false) {
                "finished".into()
            } else {
                "stopped".into()
            };
            let owner = std::fs::read_to_string(dir.join("owner")).unwrap_or_default();
            it.session = crate::registry::find(owner.trim()).and_then(|a| a.session);
        }
        // A proof project from before `/proof` was a recipe, kept to read; the recipe's own folders are as any recipe's.
        "proof" if dir.join("project.json").is_file() => {
            let p = read_json(&dir.join("project.json"));
            it.title = p["title"].as_str().or(p["statement"].as_str()).unwrap_or_default().to_string();
            it.state = p["verdict"].as_str().unwrap_or("open").to_string();
            it.session = p["session"].as_str().filter(|s| !s.is_empty()).map(String::from);
        }
        "audit" => {
            let s = read_json(&dir.join("state.json"));
            it.title = s["target"].as_str().unwrap_or_default().to_string();
            it.running = pid_alive(&dir.join("running"));
            it.state = if it.running {
                "running".into()
            } else if dir.join("report.md").is_file() || s["finished"].as_bool().unwrap_or(false) {
                "finished".into()
            } else {
                "stopped".into()
            };
        }
        _ => {
            let c = read_json(&dir.join("conversation.json"));
            it.session = c["session"].as_str().filter(|s| !s.is_empty()).map(String::from);
            // A recipe's folder is in use while the conversation that made it is in a turn: it may be writing there.
            let agent = c["agent"].as_str().filter(|a| !a.is_empty()).and_then(crate::registry::find);
            it.running = agent.is_some_and(|a| a.state == crate::registry::State::Working && a.live());
            it.state = if it.running { "in use".into() } else { "kept".into() };
        }
    }
    if it.title.is_empty() {
        it.title = id;
    }
    it
}

/// Whether a folder holds this kind of work, by the file bla writes in it. Only these are listed, and so only these can be
/// deleted from the Work tab: a folder that merely sits where work is kept is not bla's to remove.
fn is_work(kind: &str, dir: &Path) -> bool {
    let has = |name: &str| dir.join(name).exists();
    if kind == LEDGER {
        return dir.is_file() && dir.extension().is_some_and(|e| e == "jsonl");
    }
    if !dir.is_dir() {
        return false;
    }
    match kind {
        "team" => has("title") || has("plan.json"),
        "proof" => has("project.json") || has("conversation.json"),
        "audit" => has("state.json") || has("report.md") || has("running"),
        _ => has("conversation.json"),
    }
}

/// Every work folder, newest first.
pub fn items() -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for (kind, root) in roots() {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        for dir in entries.flatten().map(|e| e.path()) {
            if out.iter().any(|i| i.dir == dir) || !is_work(&kind, &dir) {
                continue;
            }
            out.push(item(&kind, &dir));
        }
    }
    // Each folder's time read once: read in the comparison, a folder written to during the sort (a running team) made
    // the order inconsistent, and the sort panics on that.
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    out.sort_by_cached_key(|i| std::cmp::Reverse(modified(&i.dir)));
    out
}

/// Deletes one work folder. Only a folder bla keeps work in, and never one still running.
pub fn delete(dir: &Path) -> Result<String, String> {
    let item = items().into_iter().find(|i| i.dir == dir).ok_or_else(|| format!("{} is not one of bla's work folders.", dir.display()))?;
    if item.running {
        return Err(format!("{} {} is still running: stop it first.", item.kind, item.id));
    }
    let removed = if item.kind == LEDGER { std::fs::remove_file(dir) } else { std::fs::remove_dir_all(dir) };
    removed.map_err(|e| format!("could not delete {}: {e}", dir.display()))?;
    Ok(format!("Deleted the {} {}.", item.kind, item.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The folder a `work: team` recipe's team runs in: the newest of that recipe's folders this conversation made, never
    /// another conversation's.
    #[test]
    fn a_teams_work_folder_is_this_conversations_newest() {
        let recipe = format!("t-newest-{}", crate::util::random_hex(6));
        let root = crate::util::bla_home().join("work").join(&recipe);
        for (id, agent) in [("20261217-100000-aaaa", "me"), ("20261217-110000-bbbb", "me"), ("20261217-120000-cccc", "someone-else")] {
            std::fs::create_dir_all(root.join(id)).unwrap();
            std::fs::write(root.join(id).join("conversation.json"), format!(r#"{{"session":"s","agent":"{agent}"}}"#)).unwrap();
        }
        let got = newest_of(&recipe, "me").unwrap();
        assert!(got.ends_with("20261217-110000-bbbb"), "{got:?}");
        assert!(newest_of(&recipe, "nobody").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn work_folders_are_listed_and_deleted_only_when_safe() {
        let home = crate::util::bla_home();
        let id = format!("t-{}", crate::util::random_hex(6));
        let recipe = home.join("work").join("paper").join(&id);
        std::fs::create_dir_all(&recipe).unwrap();
        std::fs::write(recipe.join("conversation.json"), r#"{"session":"20261217-000000-abc"}"#).unwrap();
        let team = home.join("work").join("team").join(format!("{id}-team"));
        std::fs::create_dir_all(&team).unwrap();
        std::fs::write(team.join("title"), "fix the parser").unwrap();
        std::fs::write(team.join("pid"), std::process::id().to_string()).unwrap();

        let all = items();
        let r = all.iter().find(|i| i.dir == recipe).expect("a recipe's work folder is listed");
        assert_eq!((r.kind.as_str(), r.session.as_deref()), ("paper", Some("20261217-000000-abc")));
        let t = all.iter().find(|i| i.dir == team).expect("a team's folder is listed");
        assert!(t.running && t.title == "fix the parser", "{t:?}");

        assert!(delete(&team).unwrap_err().contains("still running"), "a running team is not deleted");
        // A folder without the file its kind writes is not work: not listed, so not deletable.
        let stray = home.join("work").join("proof").join(format!("{id}-stray"));
        std::fs::create_dir_all(&stray).unwrap();
        assert!(!items().iter().any(|i| i.dir == stray));
        assert!(delete(&stray).is_err() && stray.exists());
        let _ = std::fs::remove_dir_all(&stray);
        assert!(delete(Path::new("/tmp")).is_err(), "only bla's own work folders");
        // A recipe's folder is not deleted while the conversation that made it is in a turn, and is once it is not.
        let agent = format!("{id}-agent");
        let mut chat = crate::registry::Handle::start(&agent, crate::registry::Kind::Session, None, "chat", "m");
        std::fs::write(recipe.join("conversation.json"), format!(r#"{{"session":"20261217-000000-abc","agent":"{agent}"}}"#)).unwrap();
        chat.state(crate::registry::State::Working);
        assert!(delete(&recipe).unwrap_err().contains("still running") && recipe.exists(), "a recipe folder in use is not deleted");
        chat.state(crate::registry::State::Waiting);
        assert!(delete(&recipe).unwrap().contains("Deleted"));
        assert!(!recipe.exists());
        let _ = std::fs::remove_dir_all(&team);
    }

    /// A recipe's work folder is this conversation's when its record names this conversation's agent: anything in it is,
    /// and a folder of another conversation, the work root itself or a path outside it is not.
    #[test]
    fn a_recipe_folder_belongs_to_the_conversation_that_made_it() {
        let home = crate::util::bla_home();
        let tag = crate::util::random_hex(6);
        let dir = home.join("work").join("proof").join(format!("mine-{tag}"));
        std::fs::create_dir_all(dir.join("paper")).unwrap();
        std::fs::write(dir.join("conversation.json"), format!(r#"{{"session":"s-{tag}","agent":"a-{tag}"}}"#)).unwrap();
        let me = format!("a-{tag}");
        let real = crate::util::real_path(&dir);
        assert_eq!(folder_of(&dir, &me), Some(real.clone()));
        assert_eq!(folder_of(&dir.join("paper").join("paper.tex"), &me), Some(real.clone()), "what is inside it too");
        assert_eq!(folder_of(&dir, "someone-else"), None, "another conversation's");
        assert_eq!(folder_of(&home.join("work"), &me), None);
        assert_eq!(folder_of(&home.join("work").join("proof"), &me), None);
        assert_eq!(folder_of(&std::env::temp_dir(), &me), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A project's team ledger is listed with the project it is about, and k deletes the file; another file beside it
    /// is not a ledger, so it is neither listed nor deleted.
    #[test]
    fn a_team_ledger_is_listed_by_project_and_deleted() {
        let project = std::env::temp_dir().join(format!("bla-ledger-project-{}", crate::util::random_hex(6)));
        let file = crate::team::ledger::path_for(&project);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let record = crate::team::ledger::Record { unit: "parser".into(), project: project.to_string_lossy().into_owned(), ..Default::default() };
        let line = serde_json::to_string(&record).unwrap() + "\n";
        std::fs::write(&file, line.repeat(2)).unwrap();
        let stray = file.with_extension("txt");
        std::fs::write(&stray, "not a ledger").unwrap();

        let all = items();
        let it = all.iter().find(|i| i.dir == file).expect("the ledger is listed");
        assert_eq!((it.kind.as_str(), it.state.as_str(), it.project.as_deref(), it.session.as_deref()), (LEDGER, "2 units", Some(project.as_path()), None));
        assert!(it.title.starts_with("team ledger of") && !it.id.ends_with(".jsonl"), "{it:?}");
        assert!(!all.iter().any(|i| i.dir == stray));
        assert!(delete(&stray).is_err() && stray.exists());
        assert!(delete(&file).unwrap().contains("Deleted the ledger"));
        assert!(!file.exists());
        let _ = std::fs::remove_file(&stray);
    }
}
