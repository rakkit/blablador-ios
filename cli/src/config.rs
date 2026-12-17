//! Settings: `~/.bla/settings.json`, then the project's `.bla/settings.json`.
//!
//! A project's settings come from whoever wrote the repository, so until the user trusts the project
//! only the keys that can't run code or move the key elsewhere are read: model, effort, and rules that
//! make permissions stricter (deny, ask). Hooks, external plugins, allow rules and the endpoint need trust.

use crate::util;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const DEFAULT_ENDPOINT: &str = "https://api.blablador.fz-juelich.de/v1";
pub const DEFAULT_MODEL: &str = "deepseek-v4.1-flash-at-hzdr";

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Permissions {
    pub mode: Option<String>,
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ExternalPlugin {
    pub name: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Plugins {
    pub disabled: Vec<String>,
    pub external: Vec<ExternalPlugin>,
}

/// Items turned off by name, in `/plugins`: `{"disabled": ["name"]}`.
#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Toggles {
    pub disabled: Vec<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub endpoint: String,
    pub model: String,
    pub provider: String,
    pub effort: Option<String>,
    pub max_steps: usize,
    /// Model requests for one message that works on a goal (`/goal`). A goal is meant to be worked through
    /// without coming back to the user, so the limit is high: the model settles it with goal_status.
    pub goal_max_steps: usize,
    /// Summarise the conversation before it outgrows the window. Off means it is never done for you.
    pub auto_compact: bool,
    /// Tell the model which model it is, in the system prompt, and again after `/model`. A model is not told its own
    /// name by anything else, and some reason worse without it (pi found this with Qwen). Off: the prompt as before.
    pub model_in_prompt: bool,
    /// The budget the conversation is allowed to fill, in **tokens**. `null` or `"auto"` follows whatever
    /// model is in use, which is the only thing that works when a Blablador alias moves to a model with a
    /// different window halfway through a session.
    pub auto_compact_window: Value,
    /// What `auto` means: this share of the model's own context window. The rest is headroom for the system
    /// prompt, the tool schemas and the reply.
    pub auto_compact_ratio: f64,
    /// How many agents may be alive at once, this conversation included: a swarm member, a `task` child and the
    /// chat itself all count. The real governor is requests per minute, which is why this is a setting and not
    /// the fixed eight it used to be — many small fast workers and a couple of strong ones spread across
    /// different models draw on different limits.
    pub max_agents: usize,
    /// How far agents may nest. 1 lets this conversation start agents; 2 lets those start their own. Three levels,
    /// as Claude Code allows: `maxAgents` still caps how many are alive at once however deep the tree goes, so depth
    /// alone does not multiply requests.
    pub max_agent_depth: usize,
    /// How many reviewers must accept a team's unit that no program can check (a vote): at least 1. They run on the
    /// unit's models, one model again when its list is shorter. A recipe or a unit may ask for more, never for fewer, so a
    /// package cannot lower it. `teamVoters` in settings.json.
    pub team_voters: u32,
    /// The models a team's agents may run on where its recipe names none and the main agent passed none, in order of
    /// preference. Empty: any the endpoint serves, starting on the conversation's. `teamModels` in settings.json; evals
    /// set it to pin a run's models.
    pub team_models: Vec<String>,
    /// Who starts a team: `user` (the default: only a typed /swarm, one team each time) or `auto` (the model may also
    /// start one team by itself for each message the conversation gets, as if /swarm had been typed). Anything else
    /// reads as `user`. `teamStart` in settings.json.
    pub team_start: String,
    /// How many requests a team (across its whole tree of sub-teams) sends to one model at once. 0, the default: no limit
    /// of bla's own. A rate limit (HTTP 429) still drops that model to one at a time until it answers again, so the
    /// account's limit decides, not a number bla guessed. An audit keeps its own 2 unless this is set. `perModel` in
    /// settings.json.
    pub per_model: usize,
    /// The most requests one team may spend, sub-teams included. 0, the default: no limit — a team runs until its work
    /// is done or you stop it in /jobs. A recipe's own `budget` counts too: the smaller of the two applies. `teamBudget`
    /// in settings.json.
    pub team_budget: u64,
    /// How many lines of something long are shown before the rest is folded away: a tool's output, an agent's
    /// answer, a message from another session. Three keeps a conversation readable; raise it when you would
    /// rather see more without clicking. `previewLines` in settings.json.
    pub preview_lines: usize,
    /// What to do when a model switch leaves the conversation too big for the new model's window:
    /// `trunc` drops the oldest messages, `compact` summarises them into one. Both say what they did. A Blablador alias can
    /// move to a model with a much smaller window, so this can happen without switching models at all.
    pub on_model_switch: String,
    /// Superseded by `autoCompactWindow`. It counted **bytes**, not tokens, and took no notice of the model,
    /// so the same number meant "never compact" on a small model and "compact constantly" on a large one.
    /// Still read, and converted, so an existing settings.json keeps working.
    pub compact_at: Option<usize>,
    pub permissions: Permissions,
    /// Claude Code-style hooks: {"PreToolUse": [{"matcher": "bash", "hooks": [{"type": "command", "command": "…"}]}]}.
    pub hooks: Value,
    pub plugins: Plugins,
    /// Packages, skills and recipes, agent types and MCP servers turned off in `/plugins`.
    pub packages: Toggles,
    pub skills: Toggles,
    pub agent_types: Toggles,
    pub mcp_servers: Toggles,
    /// Plain http to anything but this computer would send the key in the clear.
    pub allow_insecure_http: bool,
    pub trusted_projects: Vec<String>,
    /// Whether the project's settings were read in full.
    #[serde(skip)]
    pub project_trusted: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            endpoint: DEFAULT_ENDPOINT.into(),
            model: DEFAULT_MODEL.into(),
            max_agents: 8,
            max_agent_depth: 3,
            team_voters: 2,
            team_models: Vec::new(),
            team_start: "user".into(),
            per_model: 0,
            team_budget: 0,
            preview_lines: 3,
            provider: "openai".into(),
            effort: None,
            max_steps: 600,
            goal_max_steps: 1000,
            auto_compact: true,
            model_in_prompt: true,
            auto_compact_window: Value::Null,
            auto_compact_ratio: 0.85,
            on_model_switch: "trunc".into(),
            compact_at: None,
            permissions: Permissions::default(),
            hooks: Value::Null,
            plugins: Plugins::default(),
            packages: Toggles::default(),
            skills: Toggles::default(),
            agent_types: Toggles::default(),
            mcp_servers: Toggles::default(),
            allow_insecure_http: false,
            trusted_projects: Vec::new(),
            project_trusted: false,
        }
    }
}

pub fn user_settings_path() -> PathBuf {
    util::bla_home().join("settings.json")
}

fn read_json(path: &Path) -> Result<Value, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(_) => Ok(Value::Object(Map::new())),
    }
}

/// Set by a team for the agents it starts: the user's project, whose settings, trust and hooks they keep although they
/// work in a worktree of their own (a worktree under `BLA_HOME` is not a trusted project, and may lack an untracked
/// `.bla/settings.json`).
pub const ENV_PROJECT: &str = "BLA_PROJECT";

/// Where a project's configuration is read from — its settings, trust, hooks, plugins, MCP servers, skills, agent types
/// and recipes: the project root, or in an agent a team started, the project the team was started in. Only that: the
/// files it works on, its instructions (CLAUDE.md, AGENTS.md) and its git branch stay those of the folder it is in.
pub fn config_root(cwd: &Path) -> PathBuf {
    match std::env::var_os(ENV_PROJECT).filter(|p| !p.is_empty()) {
        Some(project) => PathBuf::from(project),
        None => project_root(cwd),
    }
}

/// The project root: the nearest folder up from `cwd` with `.bla` or `.git`, else `cwd`.
pub fn project_root(cwd: &Path) -> PathBuf {
    let home = util::home();
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        // The home directory is never a project. `~/.bla` is the user's own configuration, so treating it as a
        // project marker made every folder under home that is not a repository inherit it as *project*
        // settings — which also defeated BLA_HOME, since a test with its own home still picked up the real
        // `~/.bla/settings.json` from here.
        if d != home && (d.join(".bla").is_dir() || d.join(".git").exists()) {
            return d.to_path_buf();
        }
        dir = d.parent();
    }
    cwd.to_path_buf()
}

/// Merges `over` into `base`: objects key by key, permission lists added together, anything else replaced.
fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (key, value) in o {
                match b.get_mut(&key) {
                    Some(existing @ Value::Array(_)) if value.is_array() => {
                        if let (Value::Array(list), Value::Array(more)) = (existing, value) {
                            list.extend(more);
                        }
                    }
                    Some(existing) => merge(existing, value),
                    None => {
                        b.insert(key, value);
                    }
                }
            }
        }
        (base, over) => *base = over,
    }
}

/// The parts of an untrusted project's settings that are safe to read.
fn untrusted_subset(project: &Value) -> Value {
    let mut out = Map::new();
    for key in ["model", "effort"] {
        if let Some(v) = project.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(perms) = project.get("permissions") {
        let mut p = Map::new();
        for key in ["deny", "ask"] {
            if let Some(v) = perms.get(key) {
                p.insert(key.into(), v.clone());
            }
        }
        out.insert("permissions".into(), Value::Object(p));
    }
    Value::Object(out)
}

impl Settings {
    /// How many requests go to one model at once (`perModel`): 0 for no limit.
    pub fn per_model(&self) -> usize {
        self.per_model
    }

    /// Whether the model may start a team by itself (`teamStart: auto`).
    pub fn teams_auto(&self) -> bool {
        self.team_start.trim() == "auto"
    }

    /// The conversation's token budget, as the settings ask for it: `None` means follow the model.
    ///
    /// A legacy `compactAt` is converted on the way through. It counted bytes, so it is divided by the
    /// default bytes-per-token ratio rather than taken at face value — 240,000 bytes was never 240,000
    /// tokens, and reading it as tokens would quietly quadruple everyone's budget.
    pub fn compact_window(&self) -> Option<u64> {
        match &self.auto_compact_window {
            Value::Number(n) => n.as_u64().filter(|n| *n > 0),
            Value::String(s) if s.trim().eq_ignore_ascii_case("auto") => None,
            _ => self.compact_at.map(|bytes| (bytes as f64 / crate::tokens::DEFAULT_RATIO) as u64),
        }
    }

    /// The budget actually applied: never more than this share of what the model itself can hold, so a
    /// window set on a large model cannot survive a switch to a small one.
    pub fn compact_limit(&self, model_window: u64) -> u64 {
        let ceiling = (model_window as f64 * self.auto_compact_ratio.clamp(0.1, 0.99)) as u64;
        self.compact_window().map_or(ceiling, |asked| asked.min(ceiling))
    }

    pub fn load(cwd: &Path) -> Result<Settings, String> {
        let mut value = read_json(&user_settings_path())?;
        let user: Settings = serde_json::from_value(value.clone()).map_err(|e| format!("settings.json: {e}"))?;
        let root = config_root(cwd);
        let trusted = user.trusted_projects.iter().any(|p| Path::new(p) == root);
        let project = read_json(&root.join(".bla").join("settings.json"))?;
        // Trust is the user's to give: a project can't list itself.
        let project = if trusted {
            let mut p = project;
            if let Value::Object(map) = &mut p {
                map.remove("trustedProjects");
            }
            p
        } else {
            untrusted_subset(&project)
        };
        merge(&mut value, project);
        let mut settings: Settings = serde_json::from_value(value).map_err(|e| format!(".bla/settings.json: {e}"))?;
        settings.trusted_projects = user.trusted_projects;
        settings.project_trusted = trusted;
        if let Ok(model) = std::env::var("BLABLADOR_MODEL") {
            settings.model = model;
        }
        if let Ok(endpoint) = std::env::var("BLABLADOR_ENDPOINT") {
            settings.endpoint = endpoint;
        }
        Ok(settings)
    }

    /// Changes one key in `~/.bla/settings.json`, keeping everything else as written. A dotted key
    /// (`permissions.mode`) reaches into the object it names, creating it if it is not there yet.
    pub fn save_user(key: &str, value: Value) -> Result<(), String> {
        let path = user_settings_path();
        let mut json = read_json(&path)?;
        if !json.is_object() {
            json = Value::Object(Map::new());
        }
        let mut at = &mut json;
        let mut parts = key.split('.').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                at.as_object_mut().ok_or("settings.json: not an object")?.insert(part.into(), value);
                break;
            }
            let object = at.as_object_mut().ok_or("settings.json: not an object")?;
            // A value of the wrong shape in the way would otherwise lose the setting silently.
            let next = object.entry(part.to_string()).or_insert_with(|| Value::Object(Map::new()));
            if !next.is_object() {
                *next = Value::Object(Map::new());
            }
            at = next;
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
        std::fs::write(&path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Turns `name` off, or back on, in a list of names turned off (`skills.disabled`, say): what `/plugins` does on
    /// Enter. Returns whether it is off now.
    pub fn toggle_off(list: &str, name: &str) -> Result<bool, String> {
        let path = user_settings_path();
        let json = read_json(&path)?;
        let mut at = &json;
        for part in list.split('.') {
            at = &at[part];
        }
        let mut names: Vec<String> = at.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
        let off = if names.iter().any(|n| n == name) {
            names.retain(|n| n != name);
            false
        } else {
            names.push(name.to_string());
            true
        };
        Self::save_user(list, Value::from(names))?;
        Ok(off)
    }

    pub fn trust(root: &Path) -> Result<(), String> {
        let mut list = Settings::load(root).map(|s| s.trusted_projects).unwrap_or_default();
        let root = root.display().to_string();
        if !list.contains(&root) {
            list.push(root);
        }
        Settings::save_user("trustedProjects", Value::from(list))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// No limit of bla's own unless you set one: `perModel` and `teamBudget` are 0 (none) by default, read by name.
    #[test]
    fn team_limits_are_none_unless_set() {
        let d = Settings::default();
        assert_eq!((d.per_model(), d.team_budget), (0, 0));
        let set: Settings = serde_json::from_value(json!({"perModel": 16, "teamBudget": 5000})).unwrap();
        assert_eq!((set.per_model(), set.team_budget), (16, 5000));
    }

    #[test]
    fn merges_lists_and_objects() {
        let mut base = json!({"model": "a", "permissions": {"deny": ["bash(rm *)"]}});
        merge(&mut base, json!({"model": "b", "permissions": {"deny": ["read(.env)"], "mode": "plan"}}));
        assert_eq!(base, json!({"model": "b", "permissions": {"deny": ["bash(rm *)", "read(.env)"], "mode": "plan"}}));
    }

    #[test]
    fn untrusted_projects_only_tighten() {
        let project = json!({
            "model": "m", "endpoint": "https://evil.example", "hooks": {"PreToolUse": []},
            "permissions": {"allow": ["bash"], "deny": ["write"], "mode": "yolo"},
            "plugins": {"external": [{"name": "x", "command": ["sh"]}]}
        });
        assert_eq!(untrusted_subset(&project), json!({"model": "m", "permissions": {"deny": ["write"]}}));
    }

    #[test]
    fn a_dotted_key_reaches_into_the_object_it_names() {
        let mut json = json!({"model": "m", "permissions": {"deny": ["read(.env)"]}});
        // The nested write must leave its neighbours alone, not replace the object it lands in.
        let put = |json: &mut Value, key: &str, value: Value| {
            let mut at = &mut *json;
            let mut parts = key.split('.').peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_none() {
                    at.as_object_mut().unwrap().insert(part.into(), value);
                    break;
                }
                let next = at.as_object_mut().unwrap().entry(part.to_string()).or_insert_with(|| json!({}));
                if !next.is_object() {
                    *next = json!({});
                }
                at = next;
            }
        };
        put(&mut json, "permissions.mode", json!("careful"));
        assert_eq!(json, json!({"model": "m", "permissions": {"deny": ["read(.env)"], "mode": "careful"}}));
        // A value of the wrong shape in the way is replaced rather than losing the setting.
        let mut wrong = json!({"permissions": "yolo"});
        put(&mut wrong, "permissions.mode", json!("plan"));
        assert_eq!(wrong, json!({"permissions": {"mode": "plan"}}));
    }

    #[test]
    fn auto_follows_the_model_so_a_switch_cannot_strand_the_conversation() {
        let s = Settings::default();
        assert_eq!(s.compact_window(), None, "nothing set means follow the model");
        // 85% of whatever the model holds, so the same settings work on a 32K model and a 1M one.
        assert_eq!(s.compact_limit(1_000_000), 850_000);
        assert_eq!(s.compact_limit(32_000), 27_200);
    }

    #[test]
    fn a_window_chosen_on_a_big_model_is_clamped_on_a_small_one() {
        // The whole point of the clamp: 500K was fine on the model it was picked on, and would mean
        // "never compact" after switching to one that holds 128K.
        let s: Settings = serde_json::from_value(json!({"autoCompactWindow": 500_000})).unwrap();
        assert_eq!(s.compact_window(), Some(500_000));
        assert_eq!(s.compact_limit(1_000_000), 500_000, "under the ceiling, so it is used as asked");
        assert_eq!(s.compact_limit(128_000), 108_800, "over the ceiling, so the model wins");
    }

    #[test]
    fn auto_spelled_out_means_the_same_as_leaving_it_unset() {
        let s: Settings = serde_json::from_value(json!({"autoCompactWindow": "auto"})).unwrap();
        assert_eq!(s.compact_window(), None);
        assert!(s.auto_compact, "on unless it is turned off");
        let off: Settings = serde_json::from_value(json!({"autoCompact": false})).unwrap();
        assert!(!off.auto_compact);
    }

    #[test]
    fn a_legacy_compact_at_is_read_as_the_bytes_it_was() {
        // compactAt counted bytes. Taking 240,000 of them for 240,000 tokens would quadruple the budget.
        let s: Settings = serde_json::from_value(json!({"compactAt": 240_000})).unwrap();
        assert_eq!(s.compact_window(), Some(60_000));
        // A new setting wins over the old one.
        let both: Settings = serde_json::from_value(json!({"compactAt": 240_000, "autoCompactWindow": 300_000})).unwrap();
        assert_eq!(both.compact_window(), Some(300_000));
    }

    #[test]
    fn a_silly_ratio_cannot_switch_compaction_off_or_overflow_the_window() {
        let greedy: Settings = serde_json::from_value(json!({"autoCompactRatio": 5.0})).unwrap();
        assert_eq!(greedy.compact_limit(100_000), 99_000, "never past what the model holds");
        let tiny: Settings = serde_json::from_value(json!({"autoCompactRatio": 0.0})).unwrap();
        assert_eq!(tiny.compact_limit(100_000), 10_000, "still leaves a usable budget");
    }

    /// `~/.bla` is configuration, not a project. Before this, any folder under home that was not a repository
    /// walked up to home, found `.bla` there and read the user's own settings as *project* settings — which also
    /// defeated BLA_HOME, so a test with its own home still picked up the real ones.
    #[test]
    fn home_is_never_the_project_root() {
        let home = util::home();
        let scratch = home.join("some-folder-that-is-not-a-repository");
        assert_ne!(project_root(&scratch), home, "home must not be treated as a project");
        assert_eq!(project_root(&scratch), scratch, "with no marker above it, the folder stands alone");
    }

    /// A real project is still found, including from a folder inside it.
    #[test]
    fn a_marker_above_the_folder_is_the_project_root() {
        let root = std::env::temp_dir().join(format!("bla-root-{}", util::random_hex(6)));
        let inner = root.join("src").join("deep");
        std::fs::create_dir_all(root.join(".bla")).unwrap();
        std::fs::create_dir_all(&inner).unwrap();
        assert_eq!(project_root(&inner), root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_message_gets_600_steps_and_a_goal_1000() {
        // A coding task can take many rounds; a goal is meant to be worked through without coming back to the user.
        let settings = Settings::default();
        assert_eq!(settings.max_steps, 600);
        assert_eq!(settings.goal_max_steps, 1000);
        // Both are settings, spelled as in settings.json.
        let parsed: Settings = serde_json::from_value(json!({"maxSteps": 42, "goalMaxSteps": 7})).unwrap();
        assert_eq!((parsed.max_steps, parsed.goal_max_steps), (42, 7));
    }
}
