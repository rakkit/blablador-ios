//! The plan and the planner's tools: `plan.json` and its units, and the requests through which the planner changes
//! it — appended by its tools, applied by the team's process, so the plan has one writer.

use super::{ENV_KEY, ENV_ROLE, ENV_TEAM, PLANNER};
use crate::plugin::{Kind, Plugin, Tool, ToolCtx, ToolOutput};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a unit that gives up does to its team: end it, go on without it, or ask the planner.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OnFail {
    Stop,
    Continue,
    Planner,
}

/// A model list as written: a list, or one name — the single `model` of older files, read as a one-item list.
fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Option::<OneOrMany>::deserialize(d)? {
        None => Vec::new(),
        Some(OneOrMany::One(m)) => vec![m],
        Some(OneOrMany::Many(list)) => list,
    })
}

/// What the planner may add, when the recipe lets a planner run at all, and the models it and its units run on.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PlannerLimits {
    /// The most units it may make, split parts included.
    #[serde(default)]
    pub max_units: Option<usize>,
    /// The agent types its units may have; empty: any.
    #[serde(default)]
    pub types: Vec<String>,
    /// The planner's own models, in order of preference; empty: the team's. With `choose`, a choice with no order,
    /// which the main agent makes when it starts the team.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub choose: bool,
    /// The most its units may run on: their models, in order of preference; empty: the team's. With `unit_choose`, a
    /// choice the planner makes per unit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unit_models: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unit_choose: bool,
    /// The check every unit it adds must have: a check's name, or `program` for anything but a vote or none.
    #[serde(default)]
    pub check: String,
    /// Recipes its units may run as sub-teams.
    #[serde(default)]
    pub recipes: Vec<String>,
}

/// `"planner": false` (none runs, ever), `true`, or its limits. Left out: a planner with no limits.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum PlannerRule {
    Allowed(bool),
    Limited(PlannerLimits),
}

impl Default for PlannerRule {
    fn default() -> Self {
        PlannerRule::Allowed(true)
    }
}

impl PlannerRule {
    /// The planner's limits, or None when the team has no planner.
    pub fn limits(&self) -> Option<PlannerLimits> {
        match self {
            PlannerRule::Allowed(true) => Some(PlannerLimits::default()),
            PlannerRule::Allowed(false) => None,
            PlannerRule::Limited(l) => Some(l.clone()),
        }
    }
}

/// A role in a recipe's `team.json`: what the units made from it are.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Role {
    /// Its agent type.
    #[serde(default, rename = "type")]
    pub kind: String,
    /// The models its units may run on, in order of preference; `model: "x"` reads as `["x"]`. Empty: the team's.
    #[serde(default, alias = "model", deserialize_with = "one_or_many", skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// The list is a choice with no order: the main agent picks per unit when it starts the team.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub choose: bool,
    /// Said to every unit of this role, before its goal.
    #[serde(default)]
    pub brief: String,
    #[serde(default)]
    pub independent: bool,
}

/// A unit as the recipe's author writes it in `team.json`. Becomes a fixed [`Unit`] when the team starts.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpecUnit {
    pub id: String,
    #[serde(default)]
    pub role: String,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub after: Vec<String>,
    #[serde(default)]
    pub race: String,
    #[serde(default)]
    pub last: bool,
    #[serde(default)]
    pub check: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub locked: Vec<String>,
    /// Its own models, in order of preference, over its role's; `model: "x"` reads as `["x"]`.
    #[serde(default, alias = "model", deserialize_with = "one_or_many", skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub choose: bool,
    #[serde(default)]
    pub independent: bool,
    #[serde(default)]
    pub recipe: String,
    #[serde(default)]
    pub budget: Option<u64>,
}

/// A recipe's team, from its `team.json`: roles, the fixed units, what the planner may do and what a give-up does.
/// Copied into `plan.json` when the team starts, so a run never reads the recipe again.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    #[serde(default)]
    pub roles: BTreeMap<String, Role>,
    #[serde(default)]
    pub units: Vec<SpecUnit>,
    #[serde(default)]
    pub planner: PlannerRule,
    #[serde(default)]
    pub on_fail: Option<OnFail>,
}

impl Spec {
    pub fn has_planner(&self) -> bool {
        self.planner.limits().is_some()
    }

    /// The recipe's `on_fail`, else `planner` with a planner and `stop` without.
    pub fn on_fail(&self) -> OnFail {
        self.on_fail.unwrap_or(if self.has_planner() { OnFail::Planner } else { OnFail::Stop })
    }
}

/// Why a team stopped. Each cause decides what happens to running units, `last` units and the summary.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StopCause {
    /// Every unit ended.
    Finished,
    Budget,
    /// A unit gave up and the recipe says `on_fail: stop`.
    OnFail,
    /// The user, in /jobs.
    User,
    ConversationEnded,
    /// The team this one is a unit of stopped.
    Parent,
    /// This team was a unit in a race that another unit won.
    LostRace,
    /// Something the team cannot work without failed, such as making its branch in the repository: the summary says what.
    Error,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Unit {
    pub id: String,
    pub goal: String,
    /// Units that must be done first.
    #[serde(default)]
    pub after: Vec<String>,
    /// The files it may change. Empty: anything (a unit that only reads, or one the plan does not narrow).
    #[serde(default)]
    pub files: Vec<String>,
    /// How it is accepted: a command, `evidence`, `none`, or a vote by reviewers on the unit's models: `vote`, `vote:N`,
    /// or empty.
    #[serde(default)]
    pub check: String,
    /// Paths it may not change: a locked statement, a test file.
    #[serde(default)]
    pub locked: Vec<String>,
    /// Its agent type.
    #[serde(default = "worker_type", alias = "type")]
    pub kind: String,
    /// The model it starts on: picked by the planner (its units) or the main agent (the recipe's), or spread by bla
    /// over a list that is a choice. None: the first of its models (`team::models`).
    #[serde(default)]
    pub model: Option<String>,
    /// The models it may run on, from the recipe: its own in `team.json`, else its role's. Empty: its team's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// Those models are a choice, not an order.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub choose: bool,
    /// The models its attempts ran on, each once, in the order they first ran.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<String>,
    /// pending, queued (handed to the engine), running, done, gave up, dropped, partial (handed off at a wrap-up).
    #[serde(default)]
    pub status: String,
    /// Made by the recipe's author: the planner cannot change it until it gives up.
    #[serde(default)]
    pub fixed: bool,
    /// The role in `team.json` it was made from.
    #[serde(default)]
    pub role: String,
    /// Its race group: the first unit of the group to pass wins, and the others are stopped.
    #[serde(default)]
    pub race: String,
    /// Runs once every other unit has ended.
    #[serde(default)]
    pub last: bool,
    /// Not handed the board; the handoffs it gets are claims to check.
    #[serde(default)]
    pub independent: bool,
    /// Done by a sub-team running this recipe, instead of by one agent.
    #[serde(default)]
    pub recipe: String,
    /// The most requests it may spend; for a sub-team, the budget it is given.
    #[serde(default)]
    pub budget: Option<u64>,
    /// What the worker said it did, found and worries about — all the planner reads of it.
    #[serde(default)]
    pub handoff: String,
    /// The registry id of the agent doing it now, so a post to `@unit` reaches its mailbox.
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub worktree: String,
    /// Why it gave up, when it did.
    #[serde(default)]
    pub error: String,
    /// Every agent its attempts started, so a message to any of them is routed and none is ever woken like a helper.
    #[serde(default)]
    pub agents: Vec<String>,
    /// The units the planner split it into. Its state is `split` until they all end: done when they all passed and
    /// then its own check did.
    #[serde(default)]
    pub parts: Vec<String>,
    /// For a unit with a `recipe`: the folder of the sub-team doing it, `<team>/teams/<unit>-<random>/`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sub_team: String,
    /// What that sub-team spent, once it ended: counted as the team's own spending from then on, and no longer kept for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_spent: Option<u64>,
}

fn worker_type() -> String {
    "worker".into()
}

/// Why the old `proof` check is refused: it checked a proof project, and those are gone with the proof plugin.
pub const PROOF_GONE: &str = "there is no proof check any more: a Lean proof is accepted by a vote (a reviewer compiles it \
with Lean), or by a command such as `lake env lean Attempt.lean`";

/// The old Lean check of a proof project, `proof` or `proof:FILE`: refused wherever it is written.
pub fn is_proof(check: &str) -> bool {
    let c = check.trim();
    c == "proof" || c.starts_with("proof:")
}

/// A check that is a vote by other models: `vote`, `vote:N`, or nothing named.
pub(super) fn is_vote(check: &str) -> bool {
    let c = check.trim();
    c.is_empty() || c == "vote" || c.starts_with("vote:")
}

/// A check that is a command to run, not one of the named kinds.
pub fn is_command(check: &str) -> bool {
    let c = check.trim();
    !is_vote(c) && !is_proof(c) && c != "none" && c != "evidence"
}

impl Unit {
    pub(super) fn open(&self) -> bool {
        self.status.is_empty() || self.status == "pending"
    }

    /// Done, gave up, dropped or partial: nothing more happens to it.
    pub(super) fn ended(&self) -> bool {
        matches!(self.status.as_str(), "done" | "gave up" | "dropped" | "partial")
    }

    /// Its race group, when it names one.
    pub(super) fn group(&self) -> Option<&str> {
        (!self.race.is_empty()).then_some(self.race.as_str())
    }

    /// What it waits for: its parts while it is split, otherwise its `after` (units and race groups).
    pub(super) fn waits_on(&self) -> &[String] {
        if self.status == "split" {
            &self.parts
        } else {
            &self.after
        }
    }

    /// A unit as the planner may make it: what it may set kept, everything bla records or the author decides reset.
    /// A planner cannot hand in a unit that is already done, carries a handoff, is routed to an agent, or is the
    /// author's (`fixed`, `last`, `role`, a model list). Its `model` is its pick, checked by [`refusals`].
    pub(super) fn from_planner(self) -> Unit {
        Unit {
            id: self.id,
            goal: self.goal,
            after: self.after,
            files: self.files,
            check: self.check,
            locked: self.locked,
            kind: if self.kind.is_empty() { worker_type() } else { self.kind },
            model: self.model,
            status: "pending".into(),
            race: self.race,
            independent: self.independent,
            recipe: self.recipe,
            budget: self.budget,
            ..Unit::default()
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Plan {
    pub task: String,
    /// What the recipe tells the planner, on top of its own guide.
    #[serde(default)]
    pub brief: String,
    /// A check the whole team's merged work must pass after every merge (a test suite).
    #[serde(default)]
    pub check: String,
    #[serde(default)]
    pub units: Vec<Unit>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub finished: bool,
    /// The main agent's model: where a team with no model list starts (`team::models`).
    #[serde(default)]
    pub model: String,
    /// The team's models, where its recipe's roles and units name none: the recipe's (`models:` in SKILL.md), else
    /// those `team_start` was given, else the `teamModels` setting. Empty: any model the endpoint serves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// The team's list is a choice with no order (`choose: yes` beside the recipe's `models:`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub choose: bool,
    /// Where the team's list came from: `recipe`, `team_start` or `teamModels`; empty for none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub models_from: String,
    /// The main agent's pick for the planner, when the planner's list is a choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planner_pick: Option<String>,
    /// What the endpoint served when the team started. Empty: it could not be asked, and nothing is left out for not
    /// being served.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub served: Vec<String>,
    /// The models the planner ran on, each once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planner_used: Vec<String>,
    /// The conversation that started it: where the summary goes.
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub planner: String,
    #[serde(default)]
    pub planner_session: String,
    /// The integration branch and the worktree that holds it, when the folder is a git repository.
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub cwd: PathBuf,
    #[serde(default)]
    pub recipe: String,
    #[serde(default)]
    pub budget: u64,
    #[serde(default)]
    pub spent: u64,
    /// The recipe's team shape, copied at start. None: relaxed, the planner decides every unit.
    #[serde(default)]
    pub spec: Option<Spec>,
    /// How deep in the tree it is: a team the conversation starts is 1, its sub-teams 2.
    #[serde(default)]
    pub depth: u32,
    /// Where the summary goes when it is not the owner's conversation: a sub-team's parent team folder.
    #[serde(default)]
    pub reply_to: String,
    /// The root team's folder, where the leases per model are kept. Empty: this team is the root.
    #[serde(default)]
    pub root: PathBuf,
    /// The most units running at once in this team.
    #[serde(default)]
    pub parallel: Option<usize>,
    /// Attempts on one model at once across the whole tree: the `perModel` setting when the root team started (0: no
    /// limit), handed down unchanged, so every process of the tree counts its leases against the same number. None: a
    /// plan from before the setting, which runs with the old 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_model: Option<usize>,
    /// The fewest voters a vote may have: the recipe's `voters`, raised to the `teamVoters` setting when the team
    /// starts (`checks::voters_floor`).
    #[serde(default)]
    pub voters: Option<u32>,
    /// What approves a check command besides the recipes' own checks, when it is not this team's task: a sub-team is
    /// handed its root's, so its own task (a planner's goal, handoffs) approves nothing. None: the task, the user's words.
    #[serde(default)]
    pub approvals: Option<Vec<String>>,
    /// Its recipe came from a package: every unit runs in a mode bla chooses, never yolo and never the user's default.
    #[serde(default)]
    pub from_package: bool,
    /// Why it stopped, once it has.
    #[serde(default)]
    pub stop_cause: Option<StopCause>,
    /// How far into `requests.jsonl` the team has applied: the planner's tools check a new request against the plan with
    /// the rest of its turn's requests applied on top (`with_pending`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub requests_at: u64,
    /// Every recipe of the tree, copied in when the root team starts and handed down to each sub-team, so no team of the
    /// tree reads a recipe again (`nest`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub recipes: BTreeMap<String, super::nest::SubRecipe>,
    /// A sub-team's unit in the team it works for: the name it posts under there, and reads posts to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent_unit: String,
    /// A sub-team's context: the task of the team it works for. Never approves anything (`approvals`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub context: String,
    /// The handoffs a sub-team's unit waited for, as a quoted block of claims to check: kept apart from its task.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub claims: String,
    /// Where a sub-team whose recipe keeps work (`work: true`) keeps it: a folder inside its own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub work_dir: String,
    /// Work that was not merged and was kept, once the team ended: worktrees and branches, each with why. A stopped
    /// sub-team's summary is not read, so its parent reads this.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
}

impl Plan {
    pub fn unit(&self, id: &str) -> Option<&Unit> {
        self.units.iter().find(|u| u.id == id)
    }
    pub(super) fn unit_mut(&mut self, id: &str) -> Option<&mut Unit> {
        self.units.iter_mut().find(|u| u.id == id)
    }

    /// Whether a planner runs: always for a team with no `team.json`, never for one that says `"planner": false`.
    pub fn has_planner(&self) -> bool {
        self.spec.as_ref().is_none_or(|s| s.has_planner())
    }

    /// Attempts on one model at once across the tree (`perModel` when the root started); 0 for no limit.
    pub fn per_model(&self) -> usize {
        self.per_model.unwrap_or(super::nest::PER_MODEL)
    }

    /// What happens when a unit gives up: the recipe's `on_fail`, else `planner` with a planner and `stop` without.
    pub fn on_fail(&self) -> OnFail {
        self.spec.as_ref().map_or(OnFail::Planner, |s| s.on_fail())
    }

    /// The units of a race group.
    pub(super) fn members(&self, group: &str) -> Vec<&Unit> {
        self.units.iter().filter(|u| u.group() == Some(group)).collect()
    }

    /// Whether a `last` unit has started: from then on the planner cannot add units.
    pub(super) fn last_started(&self) -> bool {
        self.units.iter().any(|u| u.last && !u.open())
    }
}

pub fn load(dir: &Path) -> Plan {
    std::fs::read_to_string(dir.join("plan.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Written whole and renamed into place, so a reader never sees half a plan.
pub fn save(dir: &Path, plan: &Plan) -> Result<(), String> {
    let text = serde_json::to_string_pretty(plan).map_err(|e| e.to_string())?;
    let tmp = dir.join("plan.json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("plan.json")).map_err(|e| e.to_string())
}

/// What the plan looks like now, for `/swarm board` and the conversation's `team_status`.
pub fn plan_text(plan: &Plan) -> String {
    if plan.units.is_empty() {
        return if plan.finished { "No units.".into() } else { "The planner is writing the plan.".into() };
    }
    let mut out = Vec::new();
    for u in &plan.units {
        let mark = match u.status.as_str() {
            "done" => "☑",
            "running" => "◐",
            "gave up" => "✗",
            "dropped" => "–",
            "partial" => "◑",
            "split" => "⋔",
            _ => "☐",
        };
        let after = if u.after.is_empty() { String::new() } else { format!(" (after {})", u.after.join(", ")) };
        let mut tags = Vec::new();
        if !u.race.is_empty() {
            tags.push(format!("race {}", u.race));
        }
        if u.last {
            tags.push("last".to_string());
        }
        if !u.recipe.is_empty() {
            tags.push(format!("sub-team {}", u.recipe));
        }
        if !u.parts.is_empty() {
            tags.push(format!("split into {}", u.parts.join(", ")));
        }
        if u.status == "partial" {
            tags.push("handed off unfinished".to_string());
        }
        if !u.used.is_empty() {
            tags.push(format!("on {}", u.used.join(", ")));
        }
        let tags = if tags.is_empty() { String::new() } else { format!(" [{}]", tags.join("; ")) };
        out.push(format!("{mark} {} — {}{after}{tags}", u.id, crate::util::clip(&u.goal, 90)));
        if !u.error.is_empty() && matches!(u.status.as_str(), "gave up" | "dropped") {
            out.push(format!("    {}", crate::util::clip(&u.error, 160)));
        }
    }
    out.push(if plan.budget == 0 { format!("{} requests spent (no budget).", plan.spent) } else { format!("{} of {} requests spent.", plan.spent, plan.budget) });
    if plan.finished && !plan.summary.is_empty() {
        out.push(String::new());
        out.push(plan.summary.clone());
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------------------------------------------
// The planner's tools.

/// `team_plan`, `team_split`, `team_drop`, `team_finish`: given only to a team's planner. They append to
/// `requests.jsonl` rather than writing the plan, which the team's own process applies.
pub struct PlannerTools {
    dir: PathBuf,
    key: String,
    /// A sub-team's planner: the board of the team it works for, and its unit's name there (`parent_post`).
    parent: Option<(PathBuf, String)>,
}

impl PlannerTools {
    pub fn from_env() -> Option<PlannerTools> {
        if std::env::var(ENV_ROLE).ok().as_deref() != Some(PLANNER) {
            return None;
        }
        let dir = PathBuf::from(std::env::var(ENV_TEAM).ok()?);
        let key = std::env::var(ENV_KEY).ok().filter(|k| !k.is_empty())?;
        let parent = super::nest::parent_from_env();
        dir.join("plan.json").is_file().then_some(PlannerTools { dir, key, parent })
    }
}

/// A request's signature: a hash of the planner's secret and the request. The secret itself is never written down —
/// workers can read the team's folder — so a request a worker appends cannot be signed.
fn signature(key: &str, value: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(key.as_bytes());
    h.update(b"\n");
    h.update(value.to_string().as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn request(dir: &Path, key: &str, mut value: Value) -> Result<(), String> {
    use std::io::Write;
    let sig = signature(key, &value);
    value["sig"] = json!(sig);
    let mut line = value.to_string();
    line.push('\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("requests.jsonl"))
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .map_err(|e| e.to_string())
}

/// The unit list a planner's tool takes, for the team whose plan this is: how many vote on a unit with no check, and
/// whether the planner may name a unit's model at all (not when the recipe gives its units' models in a fixed order).
fn unit_schema(plan: &Plan) -> Value {
    let voters = super::checks::voters_needed("", plan);
    let mut schema = json!({"type": "array", "items": {"type": "object", "properties": {
        "id": {"type": "string", "description": "Short, lowercase: lemma-2, parser, docs-config"},
        "goal": {"type": "string", "description": "What the worker must do and what done means. It sees only this, the handoffs of the units it waits for, and posts addressed to it."},
        "after": {"type": "array", "items": {"type": "string"}, "description": "Units that must be done first"},
        "files": {"type": "array", "items": {"type": "string"}, "description": "The only files it may change (paths from the project root). Leave out for a unit that only reads."},
        "check": {"type": "string", "description": format!("How it is accepted: a shell command that must exit 0 (tests, a build); `evidence` for a report whose every file:line must exist; `none`. Left out, or `vote`: {voters} reviewer(s) on the unit's models vote on it and all must accept; `vote:N` asks for N, never fewer than {voters}.")},
        "locked": {"type": "array", "items": {"type": "string"}, "description": "Files it may not change, such as the tests that check it"},
        "kind": {"type": "string", "description": "Agent type: worker (default, may edit), explore (only reads), or one from /agents"},
        "race": {"type": "string", "description": "A race group of your own: units that try the same thing different ways. The first to pass wins and the others are stopped; units that wait for the group's name get the winner's handoff. Its units share one check."},
        "recipe": {"type": "string", "description": "Only where the recipe lets you: a recipe a whole sub-team runs to do this unit, the goal being its task. Its summary is the unit's handoff, and the unit's check still decides."},
        "budget": {"type": "integer", "description": "For a unit with a recipe: the requests its sub-team is given out of this team's (left out: its recipe's). Otherwise the most this unit may spend."}
    }, "required": ["id", "goal"]}});
    if let Some(said) = super::models::pick_wording(plan) {
        schema["items"]["properties"]["model"] = json!({"type": "string", "description": said});
    }
    schema
}

/// Checks units before they are queued: a bad plan is refused whole, with every problem, rather than half-run.
/// `after` may name a unit or a race group; only a `last` unit may wait for a `last` one.
pub fn problems(existing: &Plan, units: &[Unit], cwd: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let mut ids: Vec<String> = existing.units.iter().map(|u| u.id.clone()).collect();
    let groups: Vec<&str> = existing.units.iter().chain(units).map(|u| u.race.as_str()).filter(|r| !r.is_empty()).collect();
    let last: Vec<&str> = existing.units.iter().chain(units).filter(|u| u.last).map(|u| u.id.as_str()).collect();
    for u in units {
        if u.id.is_empty() || !u.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
            problems.push(format!("unit id {:?} should be short lowercase letters, digits, - or _", u.id));
        }
        if ids.contains(&u.id) {
            problems.push(format!("unit {} already exists", u.id));
        }
        if u.id == PLANNER || u.id == "all" || u.id == "user" {
            problems.push(format!("{} is not a unit name", u.id));
        }
        if u.goal.trim().is_empty() {
            problems.push(format!("unit {} has no goal", u.id));
        }
        if crate::agent_type::find_here(&u.kind, cwd).is_none() {
            problems.push(format!("unit {} has agent type {}, which does not exist (/agents lists them)", u.id, u.kind));
        }
        if u.check.starts_with("lean:") {
            problems.push(format!("unit {}: write lemma checks as commands, or use a vote", u.id));
        }
        if is_proof(&u.check) {
            problems.push(format!("unit {}: {PROOF_GONE}", u.id));
        }
        if groups.contains(&u.id.as_str()) {
            problems.push(format!("{} is the name of a race group, so it cannot be a unit's too", u.id));
        }
        ids.push(u.id.clone());
    }
    for u in units {
        if !u.race.is_empty() && ids.contains(&u.race) {
            problems.push(format!("unit {}'s race group {} is named like a unit", u.id, u.race));
        }
        for a in &u.after {
            if !ids.contains(a) && !groups.contains(&a.as_str()) {
                problems.push(format!("unit {} waits for {a}, which is not in the plan", u.id));
            }
            if a == &u.id || (!u.race.is_empty() && a == &u.race) {
                problems.push(format!("unit {} waits for itself", u.id));
            }
            if !u.last && last.contains(&a.as_str()) {
                problems.push(format!("unit {} waits for {a}, a last unit; only a last unit may wait for one", u.id));
            }
        }
    }
    // Waiting in a loop, through the plan as it would be (a race group stands for its members): refused now, as team.json
    // refuses one, rather than accepted and then dropped as stuck.
    let all: Vec<&Unit> = existing.units.iter().chain(units).collect();
    let next = |id: &str| -> Vec<String> {
        all.iter()
            .filter(|u| u.id == id)
            .flat_map(|u| u.after.iter())
            .flat_map(|a| {
                let members: Vec<String> = all.iter().filter(|m| m.race == *a).map(|m| m.id.clone()).collect();
                if members.is_empty() { vec![a.clone()] } else { members }
            })
            .collect()
    };
    for u in units {
        if let Some(path) = crate::recipe::loop_through(&u.id, &next).filter(|p| p.len() > 2) {
            problems.push(format!("unit {} waits in a loop: {}", u.id, path.join(" → ")));
        }
    }
    problems
}

/// A request from the planner, for [`refusals`].
pub(super) enum Ask<'a> {
    Add(&'a [Unit]),
    Split(&'a str, &'a [Unit]),
    Drop(&'a str),
}

/// What a check rule from `team.json` lets through: a check's name, or `program` for anything but a vote or none.
fn check_allowed(rule: &str, check: &str) -> bool {
    let c = check.trim();
    match rule.trim() {
        "" => true,
        "program" => !is_vote(c) && c != "none",
        "vote" => is_vote(c),
        r => c == r,
    }
}

/// The parts of a split as they would be added: a `last` unit's parts are `last`, and each part keeps what the
/// original might not change.
pub(super) fn prepared_parts(plan: &Plan, original: &str, parts: &[Unit]) -> Vec<Unit> {
    let Some(o) = plan.unit(original) else { return parts.to_vec() };
    parts
        .iter()
        .cloned()
        .map(|mut p| {
            p.last = o.last;
            for l in &o.locked {
                if !p.locked.contains(l) {
                    p.locked.push(l.clone());
                }
            }
            p
        })
        .collect()
}

/// Whether the path `f` is `dir` or lies in it.
pub(super) fn inside(f: &str, dir: &str) -> bool {
    let (f, dir) = (f.trim_start_matches("./"), dir.trim_start_matches("./").trim_end_matches('/'));
    f == dir || f.starts_with(&format!("{dir}/"))
}

/// Whether two file lists can touch the same file: one names a path the other's lies in. Returns the narrower one.
fn overlap(a: &[String], b: &[String]) -> Option<String> {
    a.iter().find_map(|x| b.iter().find(|y| inside(x, y) || inside(y, x)).map(|y| if x.len() >= y.len() { x.clone() } else { y.clone() }))
}

/// Why the planner may not do what it asks, in one place: the tools ask it before writing a request, and the team asks
/// it again before applying one, since the request file is on disk. Empty: allowed.
///
/// The recipe's fixed units never change until they give up (decision 2); the planner works within the recipe's
/// limits on the number of units, their types, checks and sub-recipes, and names a unit's model only from its allowed
/// models when they are a choice (`team::models`); it may make race groups of its own,
/// one check per group, but not join the recipe's; nothing is added once a `last` unit has started; and a split's
/// parts take parts of the original's files, none shared.
pub(super) fn refusals(plan: &Plan, ask: &Ask, cwd: &Path) -> Vec<String> {
    let Some(limits) = plan.spec.as_ref().map_or(Some(PlannerLimits::default()), |s| s.planner.limits()) else {
        return vec!["this team has no planner, so its plan does not change".into()];
    };
    let mut out = Vec::new();
    let new_units: Vec<Unit> = match ask {
        Ask::Add(units) => {
            if plan.last_started() {
                out.push("the last units have started, so no units can be added now".into());
            }
            units.to_vec()
        }
        Ask::Split(id, parts) => {
            match plan.unit(id) {
                None => out.push(format!("there is no unit {id}")),
                Some(o) => {
                    if o.fixed && o.status != "gave up" {
                        out.push(format!("{id} is the recipe's and runs as written until it gives up"));
                    } else if !(o.status == "gave up" || o.open()) {
                        out.push(format!("{id} is {}; only a unit that gave up, or one of yours that has not started, can be split", o.status));
                    }
                    if plan.last_started() && !o.last {
                        out.push("the last units have started, so only a last unit that gave up can be split now".into());
                    }
                    for p in parts.iter() {
                        if p.after.iter().any(|a| a == id) {
                            out.push(format!("part {} waits for {id}, the unit it is part of", p.id));
                        }
                        if !o.files.is_empty() {
                            if p.files.is_empty() {
                                out.push(format!("part {} names no files; {id} may change only {}, so each part takes some of them", p.id, o.files.join(", ")));
                            }
                            for f in &p.files {
                                if !o.files.iter().any(|d| inside(f, d)) {
                                    out.push(format!("part {} would change {f}, which is not one of {id}'s files", p.id));
                                }
                            }
                        }
                    }
                    for (i, a) in parts.iter().enumerate() {
                        for b in &parts[i + 1..] {
                            if let Some(f) = overlap(&a.files, &b.files) {
                                out.push(format!("parts {} and {} would both change {f}; give each its own files", a.id, b.id));
                            }
                        }
                    }
                }
            }
            prepared_parts(plan, id, parts)
        }
        Ask::Drop(id) => {
            match plan.unit(id) {
                None => out.push(format!("there is no unit {id}")),
                Some(u) if u.fixed && u.status != "gave up" => out.push(format!("{id} is the recipe's and runs as written until it gives up")),
                Some(u) if !(u.open() || u.status == "gave up") => {
                    out.push(format!("{id} is {}; only a unit that has not started, or one that gave up, can be dropped", if u.status.is_empty() { "pending" } else { &u.status }))
                }
                _ => {}
            }
            Vec::new()
        }
    };
    if new_units.is_empty() {
        return out;
    }
    out.extend(problems(plan, &new_units, cwd));
    if let Some(max) = limits.max_units {
        let made = plan.units.iter().filter(|u| !u.fixed).count();
        if made + new_units.len() > max {
            out.push(format!("the recipe lets the planner make at most {max} units, parts included; it has made {made}"));
        }
    }
    for u in &new_units {
        if !limits.types.is_empty() && !limits.types.contains(&u.kind) {
            out.push(format!("unit {} has type {}; the recipe allows {}", u.id, u.kind, limits.types.join(", ")));
        }
        if let Some(why) = super::models::pick_refusal(plan, u) {
            out.push(why);
        }
        if !check_allowed(&limits.check, &u.check) {
            let shown = if u.check.trim().is_empty() { "a vote" } else { u.check.trim() };
            out.push(format!("unit {} is checked by {shown}; the recipe asks for {}", u.id, if limits.check == "program" { "a program (anything but a vote or none)" } else { &limits.check }));
        }
        if !u.recipe.is_empty() && !limits.recipes.contains(&u.recipe) {
            out.push(format!("unit {} would run recipe {} as a team; the recipe does not allow that", u.id, u.recipe));
        }
        // 0 is no budget at all, not "no limit": leave it out for the recipe's (a sub-team) or the team's share (a unit).
        if u.budget == Some(0) {
            out.push(format!("unit {} has a budget of 0 requests; leave budget out, or give it at least one", u.id));
        }
        if u.race.is_empty() {
            continue;
        }
        if plan.units.iter().any(|x| x.fixed && x.race == u.race) {
            out.push(format!("race group {} is the recipe's; make a group of your own instead", u.race));
            continue;
        }
        let checks: Vec<&str> = plan.units.iter().chain(&new_units).filter(|x| x.race == u.race).map(|x| x.check.trim()).collect();
        if checks.iter().any(|c| *c != checks[0]) && !out.iter().any(|p| p.contains(&format!("race group {} ", u.race))) {
            out.push(format!("the units of race group {} must share one check", u.race));
        }
    }
    // A sub-team the budget cannot give what it asks: its set-aside would leave nothing for the units already running,
    // and the wrap-up would start at once.
    if !new_units.iter().any(|u| u.budget == Some(0)) {
        out.extend(super::sub_teams_unfit(plan, &new_units));
    }
    out
}

fn units_arg(args: &Value, key: &str) -> Result<Vec<Unit>, String> {
    let list = args[key].as_array().ok_or_else(|| format!("Give {key} as a list of units."))?;
    let mut units = Vec::new();
    for v in list {
        let u: Unit = serde_json::from_value(v.clone()).map_err(|e| format!("A unit could not be read: {e}"))?;
        units.push(u.from_planner());
    }
    if units.is_empty() {
        return Err(format!("{key} is empty."));
    }
    Ok(units)
}

struct TeamPlan {
    dir: PathBuf,
    key: String,
}

impl Tool for TeamPlan {
    fn name(&self) -> &str {
        "team_plan"
    }
    fn description(&self) -> &str {
        "Add units to the team's plan. Each unit is done by one worker, once, and accepted by its check; units that do not \
         wait for each other run at the same time, spread over the models. Split the work so units do not change the same \
         files, give each a check that a program can run where you can, and make each goal self-contained: the worker sees \
         nothing else."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"units": unit_schema(&load(&self.dir))}, "required": ["units"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let units = match units_arg(args, "units") {
            Ok(u) => u,
            Err(e) => return ToolOutput::err(e),
        };
        let plan = with_pending(&self.dir, &self.key, ctx.cwd);
        let refused = refusals(&plan, &Ask::Add(&units), ctx.cwd);
        if !refused.is_empty() {
            return ToolOutput::err(format!("Not added:\n- {}", refused.join("\n- ")));
        }
        match request(&self.dir, &self.key, json!({"op": "add", "units": units})) {
            Ok(()) => ToolOutput::ok(format!("Added {} unit(s). They start once you finish this turn.", units.len())),
            Err(e) => ToolOutput::err(e),
        }
    }
}

struct TeamSplit {
    dir: PathBuf,
    key: String,
}

impl Tool for TeamSplit {
    fn name(&self) -> &str {
        "team_split"
    }
    fn description(&self) -> &str {
        "Split a unit that gave up (or one of yours that has not started) into parts. Each part takes some of its files, none \
         shared, and a check of its own. Units that waited for it keep waiting: once every part is done, its own check runs \
         on the merged work and decides whether it is done."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"unit": {"type": "string"}, "into": unit_schema(&load(&self.dir))}, "required": ["unit", "into"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(unit) = args["unit"].as_str() else { return ToolOutput::err("Say which unit.") };
        let units = match units_arg(args, "into") {
            Ok(u) => u,
            Err(e) => return ToolOutput::err(e),
        };
        let plan = with_pending(&self.dir, &self.key, ctx.cwd);
        let refused = refusals(&plan, &Ask::Split(unit, &units), ctx.cwd);
        if !refused.is_empty() {
            return ToolOutput::err(format!("Not split:\n- {}", refused.join("\n- ")));
        }
        match request(&self.dir, &self.key, json!({"op": "split", "unit": unit, "into": units})) {
            Ok(()) => ToolOutput::ok(format!("{unit} will be split into {} part(s).", units.len())),
            Err(e) => ToolOutput::err(e),
        }
    }
}

struct TeamDrop {
    dir: PathBuf,
    key: String,
}

impl Tool for TeamDrop {
    fn name(&self) -> &str {
        "team_drop"
    }
    fn description(&self) -> &str {
        "Drop a unit that is not worth doing after all, saying why. Units waiting for it are dropped too."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"unit": {"type": "string"}, "why": {"type": "string"}}, "required": ["unit", "why"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let (Some(unit), Some(why)) = (args["unit"].as_str(), args["why"].as_str()) else { return ToolOutput::err("Say which unit and why.") };
        let refused = refusals(&with_pending(&self.dir, &self.key, ctx.cwd), &Ask::Drop(unit), ctx.cwd);
        if !refused.is_empty() {
            return ToolOutput::err(format!("Not dropped:\n- {}", refused.join("\n- ")));
        }
        match request(&self.dir, &self.key, json!({"op": "drop", "unit": unit, "why": why})) {
            Ok(()) => ToolOutput::ok(format!("{unit} will be dropped.")),
            Err(e) => ToolOutput::err(e),
        }
    }
}

struct TeamFinish {
    dir: PathBuf,
    key: String,
}

impl Tool for TeamFinish {
    fn name(&self) -> &str {
        "team_finish"
    }
    fn description(&self) -> &str {
        "End the team with the summary the user reads: what was done, what passed its check and what did not, what is left, \
         and where the work is (the branch, the files). Say plainly what failed."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"summary": {"type": "string"}}, "required": ["summary"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let Some(summary) = args["summary"].as_str().filter(|s| !s.trim().is_empty()) else { return ToolOutput::err("Write the summary.") };
        match request(&self.dir, &self.key, json!({"op": "finish", "summary": summary})) {
            Ok(()) => ToolOutput::ok("Noted. The team ends once the running units are done."),
            Err(e) => ToolOutput::err(e),
        }
    }
}

struct TeamRead {
    dir: PathBuf,
}

impl Tool for TeamRead {
    fn name(&self) -> &str {
        "team_status"
    }
    fn description(&self) -> &str {
        "The plan as it stands: every unit, its state, and why the ones that gave up did. With all=true, also the handoffs units wrote."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"all": {"type": "boolean"}}})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let plan = load(&self.dir);
        let mut text = plan_text(&plan);
        if args["all"].as_bool() == Some(true) {
            for u in plan.units.iter().filter(|u| !u.handoff.is_empty()) {
                text.push_str(&format!("\n\n{} handed off:\n{}", u.id, u.handoff.trim()));
            }
        }
        ToolOutput::ok(text)
    }
}

impl Plugin for PlannerTools {
    fn name(&self) -> &str {
        "team"
    }
    fn description(&self) -> &str {
        "A team's planner: team_plan, team_split, team_drop, team_finish, team_status"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let mut tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(TeamPlan { dir: self.dir.clone(), key: self.key.clone() }),
            Arc::new(TeamSplit { dir: self.dir.clone(), key: self.key.clone() }),
            Arc::new(TeamDrop { dir: self.dir.clone(), key: self.key.clone() }),
            Arc::new(TeamFinish { dir: self.dir.clone(), key: self.key.clone() }),
            Arc::new(TeamRead { dir: self.dir.clone() }),
        ];
        if let Some((board, unit)) = &self.parent {
            tools.push(Arc::new(super::nest::ParentPost::new(board, unit)));
        }
        tools
    }
}

/// The plan as it will be once the requests this turn has made so far are applied: what a new request is checked
/// against, so two that each fit alone but not together (more units than the recipe allows, say) are refused now, in
/// the turn that can still fix them, rather than at the next one.
fn with_pending(dir: &Path, key: &str, cwd: &Path) -> Plan {
    let mut plan = load(dir);
    let from = plan.requests_at;
    let _ = apply_requests(dir, &mut plan, from, key, cwd);
    plan
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// What applying the planner's requests did.
#[derive(Debug, Default)]
pub(super) struct Applied {
    /// How far into `requests.jsonl` is applied now.
    pub at: u64,
    /// The units it added, split parts included.
    pub added: Vec<String>,
    /// Requests refused, and why: posted to the planner.
    pub refused: Vec<String>,
}

/// Applies what the planner asked for since `from`. Only requests carrying `key` count, and each is checked again here
/// by [`refusals`], against the plan as the requests before it left it: the tools check them too, but the file is on
/// disk and the plan may have moved on since.
pub(super) fn apply_requests(dir: &Path, plan: &mut Plan, from: u64, key: &str, cwd: &Path) -> Applied {
    let text = std::fs::read_to_string(dir.join("requests.jsonl")).unwrap_or_default();
    let start = (from as usize).min(text.len());
    let start = if text.is_char_boundary(start) { start } else { text.len() };
    // Whole lines only: a request being written as this reads ends in no newline yet, and taking it now would lose it
    // (invalid as it stands, and its rest never read, since reading starts past it next time).
    let end = text[start..].rfind('\n').map_or(start, |i| start + i + 1);
    let mut out = Applied { at: end as u64, ..Applied::default() };
    for line in text[start..end].lines() {
        let Ok(mut v) = serde_json::from_str::<Value>(line) else { continue };
        let Some(sig) = v.as_object_mut().and_then(|o| o.remove("sig")).and_then(|s| s.as_str().map(String::from)) else { continue };
        if key.is_empty() || sig != signature(key, &v) {
            continue;
        }
        let units: Vec<Unit> = serde_json::from_value::<Vec<Unit>>(v[if v["op"] == "split" { "into" } else { "units" }].clone())
            .unwrap_or_default()
            .into_iter()
            .map(Unit::from_planner)
            .collect();
        let named = v["unit"].as_str().unwrap_or_default().to_string();
        let (ask, what) = match v["op"].as_str() {
            Some("add") => (Ask::Add(&units), format!("team_plan ({})", units.iter().map(|u| u.id.as_str()).collect::<Vec<_>>().join(", "))),
            Some("split") => (Ask::Split(&named, &units), format!("team_split of {named}")),
            Some("drop") => (Ask::Drop(&named), format!("team_drop of {named}")),
            Some("finish") => {
                plan.summary = v["summary"].as_str().unwrap_or_default().to_string();
                continue;
            }
            _ => continue,
        };
        let refused = refusals(plan, &ask, cwd);
        if !refused.is_empty() {
            out.refused.push(format!("{what} was not applied: {}", refused.join("; ")));
            continue;
        }
        match ask {
            Ask::Add(_) => {
                for u in units {
                    out.added.push(u.id.clone());
                    plan.units.push(u);
                }
            }
            Ask::Split(_, _) => {
                // The original waits for its parts, and what waited for it keeps waiting for it: its own check runs once
                // they are all done.
                let parts = prepared_parts(plan, &named, &units);
                let ids: Vec<String> = parts.iter().map(|u| u.id.clone()).collect();
                if let Some(u) = plan.unit_mut(&named) {
                    u.status = "split".into();
                    u.error = format!("split into {}", ids.join(", "));
                    u.parts = ids.clone();
                }
                out.added.extend(ids);
                plan.units.extend(parts);
            }
            Ask::Drop(_) => drop_with_dependents(plan, &named, v["why"].as_str().unwrap_or_default()),
        }
    }
    out
}

/// Drops a unit that has not started or gave up, and every open unit that waits for it.
fn drop_with_dependents(plan: &mut Plan, gone: &str, why: &str) {
    let mut queue = vec![gone.to_string()];
    while let Some(id) = queue.pop() {
        if let Some(u) = plan.unit_mut(&id) {
            if u.open() || (id == gone && u.status == "gave up") {
                u.status = "dropped".into();
                u.error = if id == gone { why.to_string() } else { format!("it waited for {gone}, which was dropped") };
            }
        }
        for u in plan.units.iter().filter(|u| u.after.contains(&id) && u.open()) {
            queue.push(u.id.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(id: &str, after: &[&str]) -> Unit {
        Unit { id: id.into(), goal: format!("do {id}"), after: after.iter().map(|s| s.to_string()).collect(), kind: "worker".into(), status: "pending".into(), ..Unit::default() }
    }

    /// The strict old `/proof`, as the plan writes it: two provers race, a reviewer and a writer follow, no planner.
    const STRICT_PROOF: &str = r#"{
      "roles": {
        "prover":   {"type": "worker", "brief": "Prove the locked statement."},
        "reviewer": {"type": "explore", "model": "alias-large", "independent": true, "brief": "Explain each step."},
        "writer":   {"type": "explore", "brief": "Write the idea in plain words."}
      },
      "units": [
        {"id": "prover-1", "role": "prover", "race": "prove", "check": "vote", "goal": "By automation."},
        {"id": "prover-2", "role": "prover", "race": "prove", "check": "vote", "goal": "By induction."},
        {"id": "reviewer", "role": "reviewer", "after": ["prove"], "check": "none"},
        {"id": "writer", "role": "writer", "after": ["reviewer"], "check": "none"}
      ],
      "planner": false,
      "on_fail": "stop"
    }"#;

    #[test]
    fn a_team_json_reads_as_a_spec_and_refuses_what_it_does_not_know() {
        let strict: Spec = serde_json::from_str(STRICT_PROOF).unwrap();
        assert!(!strict.has_planner() && strict.on_fail() == OnFail::Stop);
        assert_eq!(strict.units.iter().filter(|u| u.race == "prove").count(), 2);
        assert!(strict.roles["reviewer"].independent && strict.roles["reviewer"].kind == "explore");

        let review: Spec = serde_json::from_str(
            r#"{"units": [{"id": "merge", "type": "explore", "last": true, "independent": true, "check": "evidence", "goal": "Merge."}],
                "planner": {"types": ["explore"], "check": "evidence", "max_units": 8}}"#,
        )
        .unwrap();
        let limits = review.planner.limits().unwrap();
        assert!(limits.types == ["explore"] && limits.max_units == Some(8));
        assert_eq!(review.on_fail(), OnFail::Planner, "with a planner, a give-up goes to it unless the recipe says otherwise");
        assert!(serde_json::from_str::<Spec>("{}").unwrap().has_planner(), "no planner line: a planner with no limits");

        // A typo is an error, not a field quietly ignored: `aftr` would otherwise run the unit at once.
        assert!(serde_json::from_str::<Spec>(r#"{"units": [{"id": "a", "aftr": ["b"]}]}"#).is_err());
        assert!(serde_json::from_str::<Spec>(r#"{"unit": []}"#).is_err());
        assert!(serde_json::from_str::<Spec>(r#"{"on_fail": "retry"}"#).is_err());
    }

    #[test]
    fn a_plan_written_before_teams_had_shapes_still_loads() {
        let old = r#"{"task": "t", "units": [{"id": "a", "goal": "g", "status": "done", "kind": "explore"}], "budget": 200, "spent": 12}"#;
        let plan: Plan = serde_json::from_str(old).unwrap();
        let a = plan.unit("a").unwrap();
        assert!(plan.spec.is_none() && plan.depth == 0 && plan.stop_cause.is_none());
        assert!(!a.fixed && !a.last && a.race.is_empty() && a.recipe.is_empty() && a.status == "done");
        // `type`, as team.json spells it, is read as the unit's kind too.
        let typed: Unit = serde_json::from_str(r#"{"id": "b", "goal": "g", "type": "explore"}"#).unwrap();
        assert_eq!(typed.kind, "explore");
    }

    #[test]
    fn a_planner_cannot_hand_in_a_unit_that_is_done_fixed_or_last() {
        let sneaky: Unit = serde_json::from_value(json!({
            "id": "x", "goal": "g", "status": "done", "handoff": "all fine", "agent": "someone", "fixed": true, "last": true,
            "role": "reviewer", "race": "r", "check": "cargo test", "independent": true
        }))
        .unwrap();
        let u = sneaky.from_planner();
        assert!(u.status == "pending" && u.handoff.is_empty() && u.agent.is_empty(), "{u:?}");
        assert!(!u.fixed && !u.last && u.role.is_empty(), "the author's fields are the author's: {u:?}");
        assert!(u.race == "r" && u.check == "cargo test" && u.independent && u.kind == "worker", "{u:?}");
    }

    #[test]
    fn a_plan_is_refused_whole_with_every_problem() {
        let plan = Plan { units: vec![unit("a", &[])], ..Plan::default() };
        let bad = vec![unit("a", &[]), unit("Bad Id", &[]), Unit { goal: String::new(), ..unit("c", &["zzz"]) }, unit("planner", &[])];
        let p = problems(&plan, &bad, Path::new("."));
        assert!(p.iter().any(|x| x.contains("already exists")));
        assert!(p.iter().any(|x| x.contains("lowercase")));
        assert!(p.iter().any(|x| x.contains("no goal")));
        assert!(p.iter().any(|x| x.contains("zzz")));
        assert!(p.iter().any(|x| x.contains("not a unit name")));
        assert!(problems(&plan, &[unit("b", &["a"])], Path::new(".")).is_empty());
        // A loop the planner would make, directly or through the units already planned, is refused at once.
        let looped = problems(&plan, &[unit("x", &["y"]), unit("y", &["x"])], Path::new("."));
        assert!(looped.iter().any(|p| p.contains("waits in a loop: x → y → x")), "{looped:?}");
        let mut waits = plan.clone();
        waits.units.push(unit("w", &["z"]));
        let through = problems(&waits, &[unit("z", &["w"])], Path::new("."));
        assert!(through.iter().any(|p| p.contains("waits in a loop")), "{through:?}");
    }

    /// The planner's tools only append; the team applies them. A split leaves what waited for the old unit waiting for it:
    /// the old unit is `split` until its parts are done, and its own check decides then.
    #[test]
    fn a_split_keeps_what_waited_for_the_old_unit_waiting_for_it() {
        let dir = std::env::temp_dir().join(format!("bla-team-test-{}", crate::registry::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut plan = Plan { units: vec![unit("a", &[]), unit("b", &["a"])], ..Plan::default() };
        request(&dir, "k", json!({"op": "split", "unit": "a", "into": [unit("a1", &[]), unit("a2", &["a1"])]})).unwrap();
        request(&dir, "k", json!({"op": "finish", "summary": "done"})).unwrap();
        // What a worker could append by hand: no key, and a unit id that would be a path.
        request(&dir, "forged", json!({"op": "finish", "summary": "pwned"})).unwrap();
        request(&dir, "k", json!({"op": "add", "units": [unit("../../etc", &[])]})).unwrap();
        let applied = apply_requests(&dir, &mut plan, 0, "k", Path::new("."));
        assert_eq!(applied.added, ["a1", "a2"]);
        let a = plan.unit("a").unwrap();
        assert!(a.status == "split" && a.parts == ["a1", "a2"], "{a:?}");
        assert_eq!(plan.unit("b").unwrap().after, ["a"], "b still waits for a, which is done once its parts and its check are");
        assert_eq!(plan.summary, "done", "a request without the planner's key is ignored");
        assert!(plan.unit("../../etc").is_none(), "an id that is a path is dropped");
        assert!(applied.refused.iter().any(|r| r.contains("../../etc")), "and the planner is told: {:?}", applied.refused);
        assert!(!std::fs::read_to_string(dir.join("requests.jsonl")).unwrap().contains("\"k\""), "the key itself is never written down");
        let again = apply_requests(&dir, &mut plan, applied.at, "k", Path::new("."));
        assert_eq!((again.at, again.added.len()), (applied.at, 0), "applied once");
        // A request caught half written: not taken now, and taken whole once its line is complete.
        let whole = {
            let probe = std::env::temp_dir().join(format!("bla-team-test-{}", crate::registry::new_id()));
            std::fs::create_dir_all(&probe).unwrap();
            request(&probe, "k", json!({"op": "add", "units": [unit("late", &[])]})).unwrap();
            let line = std::fs::read_to_string(probe.join("requests.jsonl")).unwrap();
            let _ = std::fs::remove_dir_all(&probe);
            line
        };
        let (head, tail) = whole.split_at(whole.len() / 2);
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(dir.join("requests.jsonl")).unwrap();
        f.write_all(head.as_bytes()).unwrap();
        let half = apply_requests(&dir, &mut plan, again.at, "k", Path::new("."));
        assert_eq!((half.at, half.added.len()), (again.at, 0), "half a line is left for later");
        f.write_all(tail.as_bytes()).unwrap();
        let full = apply_requests(&dir, &mut plan, half.at, "k", Path::new("."));
        assert_eq!(full.added, ["late"], "and taken whole once written");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recipes_units_start_fixed_with_their_roles() {
        let spec: Spec = serde_json::from_str(STRICT_PROOF).unwrap();
        let units = crate::recipe::fixed_units(&spec);
        assert_eq!(units.iter().map(|u| u.id.as_str()).collect::<Vec<_>>(), ["prover-1", "prover-2", "reviewer", "writer"]);
        assert!(units.iter().all(|u| u.fixed && u.status == "pending"));
        let p1 = &units[0];
        assert!(p1.kind == "worker" && p1.race == "prove" && p1.role == "prover", "{p1:?}");
        assert_eq!(p1.goal, "Prove the locked statement.\n\nBy automation.", "the role's brief comes before the goal");
        let reviewer = &units[2];
        // `"model": "alias-large"` on the role: a one-item list, the unit's, with nothing picked.
        assert!(reviewer.kind == "explore" && reviewer.independent && reviewer.models == ["alias-large"] && reviewer.model.is_none(), "{reviewer:?}");
        assert_eq!(reviewer.goal, "Explain each step.", "no goal of its own: the brief is the goal");
        assert_eq!(reviewer.after, ["prove"], "it waits for the race group");
        assert!(problems(&Plan::default(), &units, Path::new(".")).is_empty(), "a group in `after` is a known name");
    }

    fn between(limits: &str) -> Plan {
        let spec: Spec = serde_json::from_str(&format!(
            r#"{{"units": [{{"id": "merge", "type": "explore", "last": true, "check": "evidence", "goal": "Merge."}},
                          {{"id": "lint", "check": "cargo clippy", "race": "fast", "goal": "Lint."}}],
               "planner": {limits}}}"#
        ))
        .unwrap();
        Plan { units: crate::recipe::fixed_units(&spec), spec: Some(spec), ..Plan::default() }
    }

    fn reader(id: &str) -> Unit {
        Unit { kind: "explore".into(), check: "evidence".into(), ..unit(id, &[]) }
    }

    /// Two requests in one turn that each fit alone but not together: the second is refused at once, in the turn that
    /// can still fix it, since it is checked against the plan with the first applied. It was refused only once applied,
    /// and the planner heard of it a turn later.
    #[test]
    fn a_request_is_checked_against_the_turns_earlier_ones() {
        let dir = std::env::temp_dir().join(format!("bla-pending-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let mut plan = between(r#"{"types": ["explore"], "check": "evidence", "max_units": 2}"#);
        plan.task = "t".into();
        save(&dir, &plan).unwrap();
        let key = "k".to_string();
        let tool = TeamPlan { dir: dir.clone(), key: key.clone() };
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let ctx = ToolCtx { cwd: Path::new("."), cancel: &cancel };
        let add = |ids: &[&str]| tool.run(&json!({"units": ids.iter().map(|i| json!({"id": i, "goal": "read", "kind": "explore", "check": "evidence"})).collect::<Vec<_>>()}), &ctx);
        assert!(!add(&["r1", "r2"]).is_error);
        let second = add(&["r3"]);
        assert!(second.is_error && second.content.contains("at most 2"), "refused in the same turn: {}", second.content);
        // Once the team has applied the first, it says how far, and the check starts from there.
        let mut applied = load(&dir);
        let done = apply_requests(&dir, &mut applied, 0, &key, Path::new("."));
        applied.requests_at = done.at;
        save(&dir, &applied).unwrap();
        assert_eq!(with_pending(&dir, &key, Path::new(".")).units.len(), applied.units.len(), "nothing pending is counted twice");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The planner's requests are checked in one place, against the recipe: its fixed units, its limits, its races and
    /// its `last` units.
    #[test]
    fn the_planner_works_within_the_recipe() {
        let cwd = Path::new(".");
        let plan = between(r#"{"types": ["explore"], "check": "evidence", "max_units": 2}"#);
        assert!(refusals(&plan, &Ask::Add(&[reader("r1"), reader("r2")]), cwd).is_empty());
        let r = refusals(&plan, &Ask::Add(&[reader("r1"), reader("r2"), reader("r3")]), cwd);
        assert!(r.iter().any(|x| x.contains("at most 2")), "{r:?}");
        let r = refusals(&plan, &Ask::Add(&[unit("w", &[])]), cwd);
        assert!(r.iter().any(|x| x.contains("type worker")) && r.iter().any(|x| x.contains("checked by a vote")), "{r:?}");
        let r = refusals(&plan, &Ask::Add(&[Unit { recipe: "review".into(), ..reader("sub") }]), cwd);
        assert!(r.iter().any(|x| x.contains("recipe review")), "only sub-recipes the recipe lists: {r:?}");
        // Fixed units never change until they give up.
        let r = refusals(&plan, &Ask::Drop("lint"), cwd);
        assert!(r.iter().any(|x| x.contains("the recipe's")), "{r:?}");
        let r = refusals(&plan, &Ask::Split("lint", &[reader("l1")]), cwd);
        assert!(r.iter().any(|x| x.contains("the recipe's")), "{r:?}");
        let mut gave_up = plan.clone();
        gave_up.unit_mut("lint").unwrap().status = "gave up".into();
        assert!(refusals(&gave_up, &Ask::Drop("lint"), cwd).is_empty(), "once it gave up, the planner may drop it");
        // Waiting for a `last` unit, and joining the recipe's race group, are refused.
        let r = refusals(&plan, &Ask::Add(&[reader_after("r1", "merge")]), cwd);
        assert!(r.iter().any(|x| x.contains("last unit")), "{r:?}");
        let r = refusals(&plan, &Ask::Add(&[Unit { race: "fast".into(), ..reader("r1") }]), cwd);
        assert!(r.iter().any(|x| x.contains("race group fast is the recipe's")), "{r:?}");
        // Its own race groups are fine, one check per group.
        let free = Plan::default();
        let racer = |id: &str, check: &str| Unit { race: "mine".into(), check: check.into(), ..unit(id, &[]) };
        assert!(refusals(&free, &Ask::Add(&[racer("x1", "make a"), racer("x2", "make a")]), cwd).is_empty());
        let r = refusals(&free, &Ask::Add(&[racer("x1", "make a"), racer("x2", "make b")]), cwd);
        assert!(r.iter().any(|x| x.contains("share one check")), "{r:?}");
        let r = refusals(&free, &Ask::Add(&[Unit { race: "x1".into(), ..unit("x1", &[]) }]), cwd);
        assert!(r.iter().any(|x| x.contains("named like a unit")), "{r:?}");
        // Once a last unit has started, nothing is added.
        let mut late = plan.clone();
        late.unit_mut("merge").unwrap().status = "running".into();
        let r = refusals(&late, &Ask::Add(&[reader("r1")]), cwd);
        assert!(r.iter().any(|x| x.contains("last units have started")), "{r:?}");
        // A team with no planner takes no requests at all.
        let mut strict = plan.clone();
        strict.spec.as_mut().unwrap().planner = PlannerRule::Allowed(false);
        assert!(!refusals(&strict, &Ask::Add(&[reader("r1")]), cwd).is_empty());
    }

    fn reader_after(id: &str, after: &str) -> Unit {
        Unit { after: vec![after.into()], ..reader(id) }
    }

    #[test]
    fn a_split_takes_parts_of_the_originals_files_none_shared() {
        let cwd = Path::new(".");
        let mut plan = Plan { units: vec![Unit { files: vec!["src/a".into(), "src/b.rs".into()], status: "gave up".into(), ..unit("a", &[]) }], ..Plan::default() };
        let part = |id: &str, files: &[&str]| Unit { files: files.iter().map(|f| f.to_string()).collect(), check: format!("test {id}"), ..unit(id, &[]) };
        assert!(refusals(&plan, &Ask::Split("a", &[part("a1", &["src/a/x.rs"]), part("a2", &["src/b.rs"])]), cwd).is_empty());
        let r = refusals(&plan, &Ask::Split("a", &[part("a1", &["src/a/x.rs"]), part("a2", &["src/a"])]), cwd);
        assert!(r.iter().any(|x| x.contains("both change src/a/x.rs")), "overlap is refused: {r:?}");
        let r = refusals(&plan, &Ask::Split("a", &[part("a1", &["docs/x.md"])]), cwd);
        assert!(r.iter().any(|x| x.contains("not one of a's files")), "{r:?}");
        let r = refusals(&plan, &Ask::Split("a", &[part("a1", &[])]), cwd);
        assert!(r.iter().any(|x| x.contains("names no files")), "{r:?}");
        let r = refusals(&plan, &Ask::Split("a", &[Unit { after: vec!["a".into()], ..part("a1", &["src/b.rs"]) }]), cwd);
        assert!(r.iter().any(|x| x.contains("the unit it is part of")), "{r:?}");
        plan.units[0].status = "running".into();
        assert!(!refusals(&plan, &Ask::Split("a", &[part("a1", &["src/b.rs"])]), cwd).is_empty(), "a running unit is not split");
        // A last unit's parts are last, and keep what it might not change.
        let last = Plan { units: vec![Unit { last: true, locked: vec!["tests/".into()], status: "gave up".into(), ..unit("z", &[]) }], ..Plan::default() };
        let parts = prepared_parts(&last, "z", &[unit("z1", &[])]);
        assert!(parts[0].last && parts[0].locked == ["tests/"], "{:?}", parts[0]);
    }

    /// Checked again when applied: the plan may have moved on since the tool checked it, and the file is on disk.
    #[test]
    fn a_request_the_plan_no_longer_allows_is_refused_when_applied() {
        let dir = std::env::temp_dir().join(format!("bla-team-test-{}", crate::registry::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut plan = between(r#"{"types": ["explore"], "check": "evidence", "max_units": 1}"#);
        request(&dir, "k", json!({"op": "add", "units": [reader("r1")]})).unwrap();
        request(&dir, "k", json!({"op": "add", "units": [reader("r2")]})).unwrap();
        request(&dir, "k", json!({"op": "drop", "unit": "lint", "why": "not needed"})).unwrap();
        let applied = apply_requests(&dir, &mut plan, 0, "k", Path::new("."));
        assert_eq!(applied.added, ["r1"]);
        assert_eq!(applied.refused.len(), 2, "{:?}", applied.refused);
        assert!(applied.refused[0].contains("at most 1") && applied.refused[1].contains("the recipe's"), "{:?}", applied.refused);
        assert_eq!(plan.unit("lint").unwrap().status, "pending");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dropping_a_unit_drops_what_waits_for_it() {
        let mut plan = Plan { units: vec![unit("a", &[]), unit("b", &["a"]), unit("c", &["b"]), unit("d", &[])], ..Plan::default() };
        drop_with_dependents(&mut plan, "a", "not needed");
        let status: Vec<&str> = plan.units.iter().map(|u| u.status.as_str()).collect();
        assert_eq!(status, ["dropped", "dropped", "dropped", "pending"]);
        assert!(plan.unit("c").unwrap().error.contains("waited for a"));
    }

    /// The planner's tools offer `model` only when it may name one: with no list, or a list that is a choice. A list in
    /// a fixed order gets no `model` to fill in.
    #[test]
    fn the_unit_schema_offers_a_model_only_when_the_planner_may_pick() {
        let offered = |plan: &Plan| unit_schema(plan)["items"]["properties"].get("model").and_then(|m| m["description"].as_str()).map(String::from);
        let free = Plan { model: "main".into(), ..Plan::default() };
        assert!(offered(&free).unwrap().contains("starts on main"));
        let with = |planner: &str| Plan { spec: Some(serde_json::from_str(&format!(r#"{{"planner": {planner}}}"#)).unwrap()), ..free.clone() };
        assert!(offered(&with(r#"{"unit_models": ["a", "b"], "unit_choose": true}"#)).unwrap().contains("one of a, b"));
        assert_eq!(offered(&with(r#"{"unit_models": ["a", "b"]}"#)), None);
        assert_eq!(offered(&Plan { models: vec!["t".into()], ..free.clone() }), None, "the team's list, in order");
    }

    #[test]
    fn the_plan_reads_as_a_checklist() {
        let mut plan = Plan { budget: 200, spent: 12, units: vec![unit("a", &[]), unit("b", &["a"])], ..Plan::default() };
        plan.units[0].status = "done".into();
        plan.units[1].status = "gave up".into();
        plan.units[1].error = "tests failed".into();
        let text = plan_text(&plan);
        assert!(text.contains("☑ a") && text.contains("✗ b") && text.contains("(after a)") && text.contains("tests failed") && text.contains("12 of 200"));
    }
}
