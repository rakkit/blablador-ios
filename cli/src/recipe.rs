//! Recipes: worked workflows, for one agent or for a team.
//!
//! A recipe is a skill (`SKILL.md`) that is a whole workflow. A skill is a recipe when its header has any of the
//! recipe lines under `metadata:` (`plugins`, `uses`, `work`, `budget`, `check`, `voters`, `parallel`, `models`,
//! `choose`), its body has an
//! `## As a team` section, or a `team.json` lies beside it. The body is what one agent follows (`solo`); the team
//! section is what a team's planner is told (`brief`). `metadata:` keeps the file a valid skill for other tools, which
//! read it as plain instructions.
//!
//! How strict a team is comes from `team.json` (`crate::team::Spec`): none, and the planner decides every unit
//! (relaxed); fixed units and planner limits (between); `"planner": false`, and only the fixed units run (strict). A
//! broken one is refused when the catalog is read, with the reason /skills shows, never at the start of a run. Rules
//! that need every recipe — a sub-team's recipe exists, sub-teams do not loop, a package names only its own recipes
//! and bla's, fixed sub-teams fit the budget — are checked once the catalog is whole ([`catalog`]).
//!
//! `/NAME TASK` runs it (the skills plugin runs skills and recipes alike); `/NAME /swarm TASK` asks the main agent to
//! run it as a team (`crate::team`).
//!
//! Deliberately not a language. A plan's units and their order are data; conditions and loops are not. A workflow that
//! needs real control flow — `bla audit`, with its scanners and SARIF report — is written as code on the same engine.
//!
//! The ones bla ships are files in `cli/recipes/`, compiled in. Older recipe files, JSON in `BLA_HOME/recipes/` and a
//! trusted project's `.bla/recipes/`, still load with every field. Files written for the board-based swarm — a list of `members`, each with a brief, a
//! mode, the members it `verifies` and its `phase` — still load: each member becomes a starting unit, a verifier a
//! review unit after what it verifies, and a phase waits for the one before, which is the first time phases meant
//! anything. Their units, like `team.json`'s, are fixed: the author named them.

use crate::team::{Spec, Unit};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The file beside a recipe's SKILL.md that gives its team's shape.
pub const TEAM_FILE: &str = "team.json";

/// Kinds of work folder bla keeps itself, which no recipe's own work folders may take.
const RESERVED_WORK: &[&str] = &["team", "audit", crate::work::LEDGER];

/// Where a recipe came from. It decides what the recipe may do: a package's may run only its own recipes and bla's as
/// sub-teams, and its units never run in yolo or in your default mode.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Origin {
    /// Compiled into bla (`cli/recipes/`).
    BuiltIn,
    /// Yours: `BLA_HOME/skills`, `~/.claude/skills`, `~/.agents/skills` or `BLA_HOME/recipes`.
    #[default]
    Yours,
    /// A trusted project's: its `.bla/skills`, `.claude/skills`, `.agents/skills` or `.bla/recipes`.
    Project,
    /// Someone else's, installed by `/plugins install`: a package's, or a single skill installed from a source (a
    /// package of one, named after itself). `dir` is the package's folder (the skill's own, for a single skill) and
    /// tells packages apart; `source` is where it came from, as its `.installed.json` says (None: put there by hand).
    Package { name: String, dir: PathBuf, source: Option<String> },
}

impl Origin {
    pub fn is_package(&self) -> bool {
        matches!(self, Origin::Package { .. })
    }

    /// Whether a recipe from here may run a recipe from `sub` as a sub-team: a package's only its own and bla's, so
    /// installing one cannot make your recipes, and their checks, run.
    pub fn may_name(&self, sub: &Origin) -> bool {
        match self {
            Origin::Package { dir, .. } => matches!(sub, Origin::BuiltIn) || matches!(sub, Origin::Package { dir: d, .. } if d == dir),
            _ => true,
        }
    }

    /// Where it came from, in words: "bla's", "yours", "the project's", "the package tidy-kit's (from owner/repo)".
    pub fn words(&self) -> String {
        match self {
            Origin::BuiltIn => "bla's".into(),
            Origin::Yours => "yours".into(),
            Origin::Project => "the project's".into(),
            Origin::Package { name, source, .. } => {
                format!("the package {name}'s ({})", source.as_deref().map(|s| format!("from {s}")).unwrap_or_else(|| "put there by hand".into()))
            }
        }
    }
}

/// One member of a team, as recipes written for the board-based swarm describe it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Member {
    pub name: String,
    pub brief: String,
    #[serde(default)]
    pub model: Option<String>,
    /// plan, accept-edits or yolo.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub worktree: bool,
    #[serde(default)]
    pub verifies: Vec<String>,
    #[serde(default)]
    pub phase: Option<String>,
    /// Held until something is addressed to it. Every unit already waits for the planner's first turn.
    #[serde(default)]
    pub wait: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Recipe {
    pub name: String,
    /// One line: the skill's description.
    pub title: String,
    /// What a team's planner is told, on top of its own guide.
    #[serde(default)]
    pub brief: String,
    /// What one agent is told when it does the task alone. Empty: the brief.
    #[serde(default)]
    pub solo: String,
    /// A command the team's merged work must pass after every merge.
    #[serde(default)]
    pub check: String,
    /// Requests a team may spend.
    #[serde(default)]
    pub budget: Option<u64>,
    /// Units the planner starts from.
    #[serde(default)]
    pub units: Vec<Unit>,
    #[serde(default)]
    pub phases: Vec<String>,
    #[serde(default)]
    pub members: Vec<Member>,
    /// Plugins that must be on for it to run.
    #[serde(default)]
    pub plugins: Vec<String>,
    /// Skills or recipes loaded with it.
    #[serde(default)]
    pub uses: Vec<String>,
    /// It keeps a work folder per piece of work, `BLA_HOME/work/<name>/<id>/`.
    #[serde(default)]
    pub work: bool,
    /// Its team works in that work folder, not in the project (`work: team`): a proof's units share its Statement.lean
    /// there. bla picks the folder itself; the model never names one.
    #[serde(default)]
    pub team_in_work: bool,
    /// The fewest voters a vote in its team may have (`voters` under `metadata:`).
    #[serde(default)]
    pub voters: Option<u32>,
    /// The most units its team runs at once (`parallel` under `metadata:`).
    #[serde(default)]
    pub parallel: Option<usize>,
    /// Its team's models where `team.json` names none, in order of preference (`models: a, b` under `metadata:`).
    /// Empty: those `team_start` is given, else the `teamModels` setting, else any the endpoint serves.
    #[serde(default)]
    pub models: Vec<String>,
    /// Its team's models are a choice, not an order (`choose: yes`): the planner and the main agent pick.
    #[serde(default)]
    pub choose: bool,
    /// Its team's shape, from `team.json` beside its SKILL.md. None: the planner decides every unit.
    #[serde(default)]
    pub team: Option<crate::team::Spec>,
    /// Where it came from. Set by whoever loads it, never read from the recipe's own file: a file cannot say it is
    /// bla's.
    #[serde(skip)]
    pub origin: Origin,
    /// The skills in `uses`, as (name, text), recorded when the catalog is read, so a sub-team running this recipe in
    /// another process gets them in its brief, as the typed path adds them to a conversation. One not found is left
    /// out; the typed path refuses to run without it, and a team can compare this with `uses`.
    #[serde(skip)]
    pub used: Vec<(String, String)>,
}

/// How strict a recipe's team is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strictness {
    /// The planner decides every unit.
    Relaxed,
    /// Fixed units, and a planner that may add others within its limits.
    Between,
    /// Fixed units only; no planner runs, ever.
    Strict,
}

impl Strictness {
    pub fn word(self) -> &'static str {
        match self {
            Strictness::Relaxed => "relaxed",
            Strictness::Between => "between",
            Strictness::Strict => "strict",
        }
    }
}

impl Recipe {
    /// Whether `/n` means this recipe: its name, or a package's `package:name`.
    pub fn answers_to(&self, n: &str) -> bool {
        self.name == n
            || matches!(&self.origin, Origin::Package { name, .. } if n.strip_prefix(name.as_str()).and_then(|r| r.strip_prefix(':')) == Some(self.name.as_str()))
    }

    /// Everything that would make it impossible to run, checked before anything starts. What needs the other recipes
    /// (sub-teams) is checked by [`catalog`].
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.name.trim().is_empty() || !self.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
            problems.push(format!("its name {:?} should be lowercase letters, digits, - or _", self.name));
        }
        // A recipe that keeps work folders keeps them in `BLA_HOME/work/<name>/`, beside bla's own kinds: one named like
        // them would mix its folders with teams, audits or the team ledger.
        if self.work && RESERVED_WORK.contains(&self.name.as_str()) {
            problems.push(format!("its name {} is the name of bla's own work folders ({}); a recipe with work: true needs another", self.name, RESERVED_WORK.join(", ")));
        }
        let fixed = self.team.as_ref().is_some_and(|t| !t.units.is_empty());
        if self.brief.trim().is_empty() && self.solo.trim().is_empty() && self.units.is_empty() && self.members.is_empty() && !fixed {
            problems.push("it says nothing about how to do the task".into());
        }
        if self.voters == Some(0) {
            problems.push("voters is 0; a vote has at least 1 voter".into());
        }
        if self.parallel == Some(0) {
            problems.push("parallel is 0; at least one unit must be able to run".into());
        }
        // A budget of 0 reads as nothing to spend; no limit is a budget left out.
        if self.budget == Some(0) {
            problems.push("budget is 0; a team needs requests to spend (leave budget out for no limit)".into());
        }
        problems.extend(crate::team::list_problems("its metadata", &self.models, self.choose));
        if let Some(team) = &self.team {
            if !self.units.is_empty() || !self.members.is_empty() {
                problems.push("it gives units both in team.json and as units or members; give them in one place".into());
            }
            problems.extend(team_problems(team));
            return problems;
        }
        let names: Vec<&str> = self.members.iter().map(|m| m.name.as_str()).collect();
        for (i, member) in self.members.iter().enumerate() {
            if member.name.trim().is_empty() {
                problems.push(format!("member {} has no name", i + 1));
            }
            if member.brief.trim().is_empty() {
                problems.push(format!("@{} has no brief", member.name));
            }
            if names.iter().filter(|n| **n == member.name).count() > 1 {
                problems.push(format!("@{} appears twice", member.name));
            }
            if let Some(mode) = &member.mode {
                if !matches!(mode.as_str(), "plan" | "accept-edits" | "yolo") {
                    problems.push(format!("@{} has mode {mode}, which is not plan, accept-edits or yolo", member.name));
                }
            }
            for watched in &member.verifies {
                if watched == &member.name {
                    problems.push(format!("@{} is set to verify itself", member.name));
                } else if !names.contains(&watched.as_str()) {
                    problems.push(format!("@{} verifies @{watched}, who is not on the team", member.name));
                }
            }
            if let Some(phase) = &member.phase {
                if !self.phases.is_empty() && !self.phases.contains(phase) {
                    problems.push(format!("@{} is in phase {phase}, which the recipe does not list", member.name));
                }
            }
        }
        let empty = crate::team::Plan::default();
        problems.extend(crate::team::problems(&empty, &self.starting_units(), &here()));
        problems
    }

    /// The units a team starts from, all fixed (the author named them): `team.json`'s, the recipe's own `units`, or
    /// its `members` turned into units.
    pub fn starting_units(&self) -> Vec<Unit> {
        if let Some(team) = &self.team {
            return fixed_units(team);
        }
        if !self.units.is_empty() {
            return self.units.iter().cloned().map(|mut u| {
                u.status = "pending".into();
                if u.kind.is_empty() {
                    u.kind = "worker".into();
                }
                u.fixed = true;
                u
            }).collect();
        }
        let id = |name: &str| name.trim_start_matches('@').to_lowercase();
        let mut units: Vec<Unit> = self
            .members
            .iter()
            .map(|m| {
                let mut after: Vec<String> = m.verifies.iter().map(|v| id(v)).collect();
                // A phase waits for every member of the phase before it.
                if let Some(phase) = &m.phase {
                    if let Some(i) = self.phases.iter().position(|p| p == phase).filter(|i| *i > 0) {
                        let before = &self.phases[i - 1];
                        for other in self.members.iter().filter(|o| o.phase.as_deref() == Some(before.as_str())) {
                            let other = id(&other.name);
                            if !after.contains(&other) {
                                after.push(other);
                            }
                        }
                    }
                }
                Unit {
                    id: id(&m.name),
                    goal: m.brief.clone(),
                    after,
                    // A reader only reads; anyone else on the old teams edited or ran things.
                    kind: if m.mode.as_deref() == Some("plan") || !m.verifies.is_empty() { "explore".into() } else { "worker".into() },
                    model: m.model.clone(),
                    status: "pending".into(),
                    fixed: true,
                    ..Unit::default()
                }
            })
            .collect();
        units.sort_by_key(|u| u.after.len());
        units
    }

    /// How strict its team is: `team.json` decides; an older recipe's units are fixed with a planner beside them.
    pub fn strictness(&self) -> Strictness {
        match &self.team {
            Some(t) if !t.has_planner() => Strictness::Strict,
            Some(_) => Strictness::Between,
            None if !self.units.is_empty() || !self.members.is_empty() => Strictness::Between,
            None => Strictness::Relaxed,
        }
    }

    /// The recipes it may run as sub-teams: its fixed units' and those its planner may use, each once.
    pub fn sub_recipes(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(team) = &self.team {
            let planner = team.planner.limits().map(|l| l.recipes).unwrap_or_default();
            for name in team.units.iter().map(|u| u.recipe.clone()).chain(planner) {
                if !name.is_empty() && !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        out
    }

    /// Its team in one line, for /skills' list: how strict, then its stages, and its team's models when it names them.
    /// None for a relaxed team that names no models, which has no shape to show.
    pub fn team_summary(&self) -> Option<String> {
        let how = self.strictness();
        let models = (!self.models.is_empty()).then(|| crate::team::list_words(&self.models, self.choose));
        if how == Strictness::Relaxed {
            return models.map(|m| format!("relaxed team: {m}"));
        }
        let mut parts = vec![stages(&self.starting_units())];
        if let Some(limits) = self.team.as_ref().and_then(|t| t.planner.limits()) {
            parts.push(planner_words(&limits));
        } else if how == Strictness::Between {
            parts.push("the planner may add others".into());
        }
        parts.extend(models);
        parts.retain(|p| !p.is_empty());
        Some(format!("{} team: {}", how.word(), parts.join("; ")))
    }

    /// How its team runs, a line each, for its page in /plugins (Skills and recipes).
    pub fn team_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        let units = self.starting_units();
        match self.strictness() {
            Strictness::Relaxed if self.brief.trim().is_empty() => {}
            Strictness::Relaxed => out.push("As a team: relaxed. The planner decides every unit, from its team section.".into()),
            Strictness::Strict => out.push("As a team: strict. No planner; only these units run.".into()),
            Strictness::Between => {
                let limits = self.team.as_ref().and_then(|t| t.planner.limits());
                let planner = limits.map(|l| planner_words(&l)).unwrap_or_else(|| "the planner may add others".into());
                out.push(if units.is_empty() { format!("As a team: between. No fixed units; {planner}.") } else { format!("As a team: between. These units are fixed; {planner}.") });
            }
        }
        if !units.is_empty() {
            out.push(format!("Units: {}", stages(&units)));
        }
        out.extend(self.model_lines());
        if let Some(team) = &self.team {
            out.push(format!("When a unit gives up: {}", on_fail_words(team.on_fail())));
        }
        let mut sizes = Vec::new();
        if let Some(b) = self.budget {
            sizes.push(format!("budget {b} requests"));
        }
        if let Some(v) = self.voters {
            sizes.push(format!("at least {v} voters on a vote"));
        }
        if let Some(p) = self.parallel {
            sizes.push(format!("at most {p} units at once"));
        }
        if !sizes.is_empty() {
            let text = sizes.join(", ");
            out.push(format!("{}{}", text[..1].to_uppercase(), &text[1..]));
        }
        out
    }
}

impl Recipe {
    /// Which models its agents may run on, a line each, for /skills and the install preview: the team's, the
    /// planner's, its units', and each role's and fixed unit's that names its own. Nothing when nothing is written.
    pub fn model_lines(&self) -> Vec<String> {
        use crate::team::list_words;
        let mut out = Vec::new();
        if !self.models.is_empty() {
            out.push(format!("Models: {}", list_words(&self.models, self.choose)));
        }
        let Some(team) = &self.team else { return out };
        if let Some(l) = team.planner.limits() {
            if !l.models.is_empty() {
                out.push(format!("The planner: {}", list_words(&l.models, l.choose)));
            }
            if !l.unit_models.is_empty() {
                out.push(format!("The planner's units: {}", list_words(&l.unit_models, l.unit_choose)));
            }
        }
        for (name, role) in team.roles.iter().filter(|(_, r)| !r.models.is_empty()) {
            out.push(format!("Role {name}: {}", list_words(&role.models, role.choose)));
        }
        for u in team.units.iter().filter(|u| !u.models.is_empty()) {
            out.push(format!("Unit {}: {}", u.id, list_words(&u.models, u.choose)));
        }
        out
    }
}

/// What the planner may add, in words: "a planner may add up to 8 units of type explore, checked by evidence".
pub fn planner_words(l: &crate::team::PlannerLimits) -> String {
    let mut s = match l.max_units {
        Some(n) => format!("a planner may add up to {n} units"),
        None => "a planner may add units".to_string(),
    };
    if !l.types.is_empty() {
        s.push_str(&format!(" of type {}", l.types.join(" or ")));
    }
    if !l.unit_models.is_empty() {
        s.push_str(&format!(" on {}", crate::team::list_words(&l.unit_models, l.unit_choose)));
    }
    if !l.check.is_empty() {
        s.push_str(&format!(", checked by {}", l.check));
    }
    if !l.recipes.is_empty() {
        s.push_str(&format!(", and sub-teams running {}", l.recipes.join(" or ")));
    }
    s
}

/// What `on_fail` does, in words.
pub fn on_fail_words(f: crate::team::OnFail) -> &'static str {
    use crate::team::OnFail;
    match f {
        OnFail::Stop => "the team stops",
        OnFail::Continue => "what waits for it is dropped and the rest goes on",
        OnFail::Planner => "the planner may split or drop it",
    }
}

/// The requests kept back for `last` units: a fifth of the budget, at least 10.
pub fn reserve(budget: u64) -> u64 {
    (budget / 5).max(10)
}

/// A team's units as stages worked out from `after`: "together: a, b, c / then: d / last: merge". A race group is one
/// entry, named; a sub-team says its recipe.
pub fn stages(units: &[Unit]) -> String {
    let deps = |u: &Unit| -> Vec<&Unit> {
        u.after.iter().flat_map(|a| units.iter().filter(move |x| x.id == *a || (!x.race.is_empty() && x.race == *a))).collect()
    };
    // Longest path from a unit with nothing to wait for; `last` units are counted among themselves. Bounded, so a
    // loop (refused when loading, but this only shows) cannot hang it.
    let mut level: HashMap<&str, usize> = units.iter().map(|u| (u.id.as_str(), 0)).collect();
    for _ in 0..units.len() {
        let mut changed = false;
        for u in units {
            let l = deps(u).iter().filter(|d| d.last == u.last).map(|d| level[d.id.as_str()] + 1).max().unwrap_or(0);
            if l > level[u.id.as_str()] {
                level.insert(u.id.as_str(), l);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let name = |u: &Unit| if u.recipe.is_empty() { u.id.clone() } else { format!("{} (recipe {})", u.id, u.recipe) };
    let mut parts: Vec<String> = Vec::new();
    for last in [false, true] {
        let Some(top) = units.iter().filter(|u| u.last == last).map(|u| level[u.id.as_str()]).max() else { continue };
        for l in 0..=top {
            let at: Vec<&Unit> = units.iter().filter(|u| u.last == last && level[u.id.as_str()] == l).collect();
            if at.is_empty() {
                continue;
            }
            let mut entries: Vec<String> = Vec::new();
            let mut races: Vec<&str> = Vec::new();
            for u in &at {
                if u.race.is_empty() {
                    entries.push(name(u));
                } else if !races.contains(&u.race.as_str()) {
                    races.push(&u.race);
                    let members: Vec<String> = at.iter().filter(|x| x.race == u.race).map(|x| name(x)).collect();
                    entries.push(format!("race {} ({})", u.race, members.join(", ")));
                }
            }
            let label = match (last, parts.iter().any(|p| p.starts_with("last:")), parts.is_empty()) {
                (true, false, _) => "last",
                (false, _, true) if at.len() > 1 => "together",
                (false, _, true) => "first",
                _ => "then",
            };
            parts.push(format!("{label}: {}", entries.join(", ")));
        }
    }
    parts.join(" / ")
}

/// The fixed units a `team.json` makes. A role's type, models (with its `choose`) and `independent` fill in what the
/// unit leaves out, and its brief comes first in the goal, so nothing downstream looks roles up — but the votes, which
/// come from the role's own list (`team::models`).
pub fn fixed_units(spec: &Spec) -> Vec<Unit> {
    spec.units
        .iter()
        .map(|s| {
            let role = spec.roles.get(&s.role);
            let brief = role.map(|r| r.brief.trim()).unwrap_or_default();
            let goal = match (brief.is_empty(), s.goal.trim().is_empty()) {
                (true, _) => s.goal.trim().to_string(),
                (false, true) => brief.to_string(),
                (false, false) => format!("{brief}\n\n{}", s.goal.trim()),
            };
            let kind = [s.kind.as_str(), role.map(|r| r.kind.as_str()).unwrap_or_default()].into_iter().find(|k| !k.is_empty()).unwrap_or("worker");
            Unit {
                id: s.id.clone(),
                goal,
                after: s.after.clone(),
                files: s.files.clone(),
                check: s.check.clone(),
                locked: s.locked.clone(),
                kind: kind.to_string(),
                models: if s.models.is_empty() { role.map(|r| r.models.clone()).unwrap_or_default() } else { s.models.clone() },
                choose: if s.models.is_empty() { role.is_some_and(|r| r.choose) } else { s.choose },
                status: "pending".into(),
                fixed: true,
                role: s.role.clone(),
                race: s.race.clone(),
                last: s.last,
                independent: s.independent || role.is_some_and(|r| r.independent),
                recipe: s.recipe.clone(),
                budget: s.budget,
                ..Unit::default()
            }
        })
        .collect()
}

/// A path from `start` back to itself along `next`, if there is one: `[start, …, start]`.
pub(crate) fn loop_through(start: &str, next: &dyn Fn(&str) -> Vec<String>) -> Option<Vec<String>> {
    fn walk(at: &str, start: &str, next: &dyn Fn(&str) -> Vec<String>, seen: &mut HashSet<String>, path: &mut Vec<String>) -> bool {
        for n in next(at) {
            if n == start {
                path.push(n);
                return true;
            }
            if seen.insert(n.clone()) {
                path.push(n.clone());
                if walk(&n, start, next, seen, path) {
                    return true;
                }
                path.pop();
            }
        }
        false
    }
    let mut path = vec![start.to_string()];
    walk(start, start, next, &mut HashSet::new(), &mut path).then_some(path)
}

/// A check as written: `vote:N` asks for at least 1 voter, and the old `proof` check is gone.
fn check_problem(check: &str) -> Option<String> {
    if crate::team::is_proof(check) {
        return Some(crate::team::PROOF_GONE.to_string());
    }
    let n = check.trim().strip_prefix("vote:")?;
    match n.trim().parse::<u32>() {
        Ok(1..) => None,
        _ => Some(format!("vote:{n} asks for {n} voters; a vote has at least 1")),
    }
}

/// A check that runs a program on this machine, as opposed to one bla does itself (evidence, a vote). The old `proof`
/// check is none: it is refused, never run as a program.
pub fn is_command(check: &str) -> bool {
    let c = check.trim();
    !(c.is_empty() || matches!(c, "none" | "evidence" | "proof" | "vote") || c.starts_with("proof:") || c.starts_with("vote:"))
}

/// Where agent types named by a recipe are looked for: the folder bla runs in, whole. A bare "." was never a trusted
/// project (trust lists whole paths) and never walked up to one, so a recipe naming the project's own agent type was
/// refused as naming one that does not exist.
fn here() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// What is wrong with a `team.json`, every problem at once. What needs other recipes is [`catalog`]'s.
fn team_problems(spec: &Spec) -> Vec<String> {
    let mut problems = Vec::new();
    let here = here();
    let here = here.as_path();
    let id_like = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    for (name, role) in &spec.roles {
        if !role.kind.is_empty() && crate::agent_type::find_here(&role.kind, here).is_none() {
            problems.push(format!("role {name} has agent type {}, which does not exist (/agents lists them)", role.kind));
        }
        problems.extend(crate::team::list_problems(&format!("role {name}"), &role.models, role.choose));
    }
    for u in &spec.units {
        if !u.role.is_empty() {
            match spec.roles.get(&u.role) {
                None => problems.push(format!("unit {} has the role {}, which team.json does not define", u.id, u.role)),
                // Both given: they must agree, or one of them would be quietly ignored.
                Some(r) if !u.kind.is_empty() && !r.kind.is_empty() && u.kind != r.kind => problems.push(format!(
                    "unit {} is a {} (type {}) but says type {}; give the role or the type, or make them agree",
                    u.id, u.role, r.kind, u.kind
                )),
                Some(_) => {}
            }
        }
        if !u.recipe.is_empty() && (!u.role.is_empty() || !u.kind.is_empty() || !u.models.is_empty() || u.choose) {
            problems.push(format!("unit {} is done by a sub-team running {}, so it takes no role, type or models", u.id, u.recipe));
        }
        problems.extend(crate::team::list_problems(&format!("unit {}", u.id), &u.models, u.choose));
        if u.budget == Some(0) {
            problems.push(format!("unit {} has a budget of 0 requests", u.id));
        }
        if let Some(p) = check_problem(&u.check) {
            problems.push(format!("unit {}: {p}", u.id));
        }
    }
    let units = fixed_units(spec);
    // What a planner's unit is checked for too (id, goal, type, `lean:` checks); `after` is checked below, since it may
    // name a race group. A sub-team has no agent type of its own.
    let alone: Vec<Unit> = units
        .iter()
        .cloned()
        .map(|mut u| {
            u.after.clear();
            if !u.recipe.is_empty() {
                u.kind = "worker".into();
            }
            u
        })
        .collect();
    problems.extend(crate::team::problems(&crate::team::Plan::default(), &alone, here));
    let ids: Vec<&str> = units.iter().map(|u| u.id.as_str()).collect();
    let mut groups: BTreeMap<&str, Vec<&Unit>> = BTreeMap::new();
    for u in units.iter().filter(|u| !u.race.is_empty()) {
        groups.entry(u.race.as_str()).or_default().push(u);
    }
    for (group, members) in &groups {
        if !id_like(group) {
            problems.push(format!("race group {group:?} should be lowercase letters, digits, - or _"));
        }
        if members.len() == 1 {
            problems.push(format!("race group {group} has one unit, {}; a race needs two or more", members[0].id));
        }
        if ids.contains(group) {
            problems.push(format!("race group {group} is named like a unit; `after` could not tell them apart"));
        }
        if members.iter().any(|m| m.last) && members.iter().any(|m| !m.last) {
            problems.push(format!("race group {group} mixes last units with others"));
        }
    }
    for u in &units {
        for a in &u.after {
            let named: Vec<&Unit> = units.iter().filter(|x| x.id == *a || (!x.race.is_empty() && x.race == *a)).collect();
            if named.is_empty() {
                problems.push(format!("unit {} waits for {a}, which is no unit or race group in team.json", u.id));
            } else if !u.last && named.iter().any(|x| x.last) {
                problems.push(format!("unit {} waits for {a}, a last unit; only last units may wait for last units", u.id));
            }
        }
    }
    let next = |id: &str| -> Vec<String> {
        let Some(u) = units.iter().find(|u| u.id == id) else { return Vec::new() };
        u.after.iter().flat_map(|a| units.iter().filter(move |x| x.id == *a || (!x.race.is_empty() && x.race == *a)).map(|x| x.id.clone())).collect()
    };
    if let Some(path) = units.iter().find_map(|u| loop_through(&u.id, &next)) {
        problems.push(format!("units wait for each other in a loop: {}", path.join(" → ")));
    }
    match spec.planner.limits() {
        None => {
            if units.is_empty() {
                problems.push("it is strict (planner: false) but has no units, so nothing would run".into());
            }
            if spec.on_fail == Some(crate::team::OnFail::Planner) {
                problems.push("on_fail is planner, but planner is false".into());
            }
        }
        Some(limits) => {
            for t in &limits.types {
                if crate::agent_type::find_here(t, here).is_none() {
                    problems.push(format!("the planner may use agent type {t}, which does not exist (/agents lists them)"));
                }
            }
            if let Some(p) = check_problem(&limits.check) {
                problems.push(format!("the planner's check: {p}"));
            }
            problems.extend(crate::team::list_problems("the planner", &limits.models, limits.choose));
            problems.extend(crate::team::list_problems("the planner's unit_models", &limits.unit_models, limits.unit_choose));
        }
    }
    problems
}

fn dirs() -> Vec<PathBuf> {
    vec![crate::util::bla_home().join("recipes")]
}

/// A `SKILL.md` header: `name`, `description`, and the plain `key: value` lines under `metadata:`.
#[derive(Debug, Default, PartialEq)]
pub struct Header {
    pub name: Option<String>,
    pub description: Option<String>,
    pub meta: std::collections::BTreeMap<String, String>,
}

/// Reads the header and returns it with the body. Only what bla uses is read: one level of `metadata:`, values as
/// plain strings, a trailing ` # comment` dropped, quotes taken off.
pub fn header(text: &str) -> (Header, &str) {
    let mut h = Header::default();
    let Some(rest) = text.strip_prefix("---") else { return (h, text) };
    let Some(end) = rest.find("\n---") else { return (h, text) };
    let clean = |v: &str| {
        let v = match v.find(" #") {
            Some(i) => &v[..i],
            None => v,
        };
        v.trim().trim_matches(|c| c == '"' || c == '\'').to_string()
    };
    let mut in_meta = false;
    for line in rest[..end].lines() {
        if line.trim().is_empty() {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        let Some((key, value)) = line.split_once(':') else { continue };
        let (key, value) = (key.trim(), clean(value));
        if indented {
            if in_meta {
                h.meta.insert(key.to_string(), value);
            }
            continue;
        }
        in_meta = key == "metadata" && value.is_empty();
        match key {
            "name" => h.name = Some(value),
            "description" => h.description = Some(value),
            _ => {}
        }
    }
    let body = rest[end + 4..].trim_start_matches(|c| c != '\n').trim_start();
    (h, body)
}

/// The body without its `## As a team` section, and that section's text.
pub fn split_team(body: &str) -> (String, String) {
    let mut solo = Vec::new();
    let mut team = Vec::new();
    let mut in_team = false;
    for line in body.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            in_team = title.trim().eq_ignore_ascii_case("as a team");
            if in_team {
                continue;
            }
        }
        if in_team { team.push(line) } else { solo.push(line) }
    }
    (solo.join("\n").trim().to_string(), team.join("\n").trim().to_string())
}

/// The recipe a `SKILL.md` describes, or None when it is a plain skill. With no `team.json`: [`from_files`] reads both,
/// [`from_folder`] a skill's folder.
#[cfg(test)]
pub fn from_skill(text: &str, folder_name: &str) -> Option<Result<Recipe, String>> {
    from_files(text, None, folder_name)
}

/// The `team.json` in a skill's folder: None when there is none, an error when there is one that cannot be read.
pub fn team_file(dir: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(dir.join(TEAM_FILE)) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{TEAM_FILE} could not be read: {e}")),
    }
}

/// The recipe in a skill's folder: its SKILL.md and the `team.json` beside it. None when it is a plain skill (or has no
/// SKILL.md).
pub fn from_folder(dir: &Path, folder_name: &str) -> Option<Result<Recipe, String>> {
    let text = std::fs::read_to_string(dir.join("SKILL.md")).ok()?;
    match team_file(dir) {
        Ok(team) => from_files(&text, team.as_deref(), folder_name),
        Err(e) => Some(Err(e)),
    }
}

/// The recipe a `SKILL.md` and its `team.json` describe, or None when it is a plain skill. A `team.json` alone makes it
/// a recipe; one with a field bla does not know, or that breaks a rule, is refused with every reason.
pub fn from_files(text: &str, team: Option<&str>, folder_name: &str) -> Option<Result<Recipe, String>> {
    read_files(text, team, folder_name).map(|r| {
        let recipe = r?;
        let wrong = recipe.problems();
        if wrong.is_empty() { Ok(recipe) } else { Err(wrong.join("; ")) }
    })
}

/// The recipe as written, before its rules are checked: only what cannot be read at all is an error.
fn read_files(text: &str, team: Option<&str>, folder_name: &str) -> Option<Result<Recipe, String>> {
    let (h, body) = header(text);
    let (solo, brief) = split_team(body);
    const LINES: [&str; 9] = ["plugins", "uses", "work", "budget", "check", "voters", "parallel", "models", "choose"];
    if brief.is_empty() && team.is_none() && !LINES.iter().any(|k| h.meta.contains_key(*k)) {
        return None;
    }
    let team = match team.map(serde_json::from_str::<Spec>) {
        None => None,
        Some(Ok(spec)) => Some(spec),
        Some(Err(e)) => return Some(Err(format!("{TEAM_FILE}: {e}"))),
    };
    let choose = match h.meta.get("choose").map(|c| c.to_ascii_lowercase()) {
        None => false,
        Some(c) if c == "true" || c == "yes" => true,
        Some(c) if c == "false" || c == "no" => false,
        Some(c) => return Some(Err(format!("choose is {c:?}; it is yes or no"))),
    };
    let voters = match h.meta.get("voters") {
        Some(v) => match v.parse::<u32>() {
            Ok(n) => Some(n),
            Err(_) => return Some(Err(format!("voters {v:?} is not a number of voters"))),
        },
        None => None,
    };
    let parallel = match h.meta.get("parallel") {
        Some(p) => match p.parse::<usize>() {
            Ok(n) => Some(n),
            Err(_) => return Some(Err(format!("parallel {p:?} is not a number of units"))),
        },
        None => None,
    };
    let list = |k: &str| -> Vec<String> {
        h.meta.get(k).map(|v| v.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default()
    };
    let budget = match h.meta.get("budget") {
        Some(b) => match b.parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => return Some(Err(format!("budget {b:?} is not a number of requests"))),
        },
        None => None,
    };
    // `work: team`: it keeps a work folder, and its team works in it.
    let (work, team_in_work) = match h.meta.get("work").map(|w| w.to_ascii_lowercase()) {
        None => (false, false),
        Some(w) if w == "true" || w == "yes" => (true, false),
        Some(w) if w == "team" => (true, true),
        Some(w) if w == "false" || w == "no" => (false, false),
        Some(w) => return Some(Err(format!("work is {w:?}; it is true, false or team"))),
    };
    let recipe = Recipe {
        name: h.name.unwrap_or_else(|| folder_name.to_string()),
        title: h.description.unwrap_or_default(),
        brief,
        solo,
        check: h.meta.get("check").cloned().unwrap_or_default(),
        budget,
        units: Vec::new(),
        phases: Vec::new(),
        members: Vec::new(),
        plugins: list("plugins"),
        uses: list("uses"),
        work,
        team_in_work,
        voters,
        parallel,
        models: list("models"),
        choose,
        team,
        origin: Origin::default(),
        used: Vec::new(),
    };
    Some(Ok(recipe))
}

/// The built-in recipes and skills: files in `cli/recipes/`, compiled in. (name, SKILL.md, the `team.json` beside it)
pub const BUILT_IN_FILES: &[(&str, &str, Option<&str>)] = &[
    ("extend-bla", include_str!("../recipes/extend-bla/SKILL.md"), None),
    ("proof", include_str!("../recipes/proof/SKILL.md"), None),
    ("proof-paper", include_str!("../recipes/proof-paper/SKILL.md"), None),
    ("review", include_str!("../recipes/review/SKILL.md"), Some(include_str!("../recipes/review/team.json"))),
    ("swarm", include_str!("../recipes/swarm/SKILL.md"), None),
];

/// A built-in's recipe, None for a plain skill. One that cannot be read is a bug in bla. Its rules are checked by the
/// tests, not here: some depend on this machine (an agent type the user replaced and turned off), and a built-in must
/// never stop bla from starting.
fn built_in_recipe(name: &str, text: &str, team: Option<&str>) -> Option<Recipe> {
    read_files(text, team, name).map(|r| {
        let mut r = r.unwrap_or_else(|e| panic!("the built-in recipe {name} must be sound: {e}"));
        r.origin = Origin::BuiltIn;
        r
    })
}

/// The recipes bla ships, read on their own (the catalog adds them to the others). Built in rather than written to disk
/// on first run, so there is nothing to go stale and nothing for a user's edit to be overwritten by.
#[cfg(test)]
pub fn built_in() -> Vec<Recipe> {
    BUILT_IN_FILES.iter().filter_map(|(name, text, team)| built_in_recipe(name, text, *team)).collect()
}

/// The older JSON recipes, each replacing one of `found` of its name, with what could not be loaded.
fn json_recipes(cwd: &std::path::Path, project_trusted: bool, mut found: Vec<Recipe>) -> (Vec<Recipe>, Vec<String>) {
    let mut problems = Vec::new();
    let mut dirs: Vec<(PathBuf, Origin)> = dirs().into_iter().map(|d| (d, Origin::Yours)).collect();
    if project_trusted {
        dirs.push((crate::config::config_root(cwd).join(".bla").join("recipes"), Origin::Project));
    }
    for (dir, origin) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")) {
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            match serde_json::from_str::<Recipe>(&text) {
                Ok(mut recipe) => {
                    recipe.origin = origin.clone();
                    let wrong = recipe.problems();
                    if !wrong.is_empty() {
                        problems.push(format!("{}: {}", entry.path().display(), wrong.join("; ")));
                        continue;
                    }
                    found.retain(|r| r.name != recipe.name);
                    found.push(recipe);
                }
                Err(e) => problems.push(format!("{}: {e}", entry.path().display())),
            }
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    (found, problems)
}

/// The recipes in use: a non-built-in one turned off in /plugins (`skills.disabled`) is not, for a team either.
pub fn all(cwd: &std::path::Path, project_trusted: bool) -> Vec<Recipe> {
    let (own, others) = crate::plugins::skills::Skills::default_dirs(cwd, project_trusted);
    let off = crate::config::Settings::load(cwd).map(|s| s.skills.disabled).unwrap_or_default();
    catalog(&own, &others, cwd, project_trusted).entries.into_iter().filter(|e| e.built_in || !off.contains(&e.name)).filter_map(|e| e.recipe).collect()
}

pub fn by_name(cwd: &std::path::Path, project_trusted: bool, name: &str) -> Option<Recipe> {
    all(cwd, project_trusted).into_iter().find(|r| r.answers_to(name))
}

/// A skill or recipe bla can run: from a folder on disk, built into bla, or an older JSON recipe.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub description: String,
    /// Its folder, for one on disk.
    pub dir: Option<PathBuf>,
    /// The whole `SKILL.md` (for an older JSON recipe, the same instructions written as one).
    pub text: String,
    /// Set when it is a recipe.
    pub recipe: Option<Recipe>,
    pub built_in: bool,
    /// A package's skill also answers to `package:name`, as Claude Code names a plugin's skills.
    pub full: Option<String>,
}

impl Entry {
    /// Whether `/n` means this one: its name, or a package's `package:name`.
    pub fn answers_to(&self, n: &str) -> bool {
        self.name == n || self.full.as_deref() == Some(n)
    }
}

/// Every skill and recipe; what was not loaded and why; and notes on names, such as a package's skill that goes by
/// `package:name` because its short name was taken.
#[derive(Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub problems: Vec<String>,
    pub notes: Vec<String>,
    /// Each skill or recipe not loaded because something in it is wrong, by name, with why: typed, it says so.
    pub refused: Vec<(String, String)>,
}

/// The name a skill found at `at` goes by, or None when it is not loaded (the reason added to `out.problems`). When its
/// name is another skill's already, or a built-in's and `at` is not one of bla's own folders, a package's skill goes by
/// `package:name` instead, so it stays reachable; anything else is not loaded. A clash is never silent.
fn place(out: &mut Catalog, built: &[Entry], name: &str, full: Option<&str>, own_folder: bool, own: &Path, at: &Path) -> Option<String> {
    let holder = match out.entries.iter().find(|e| e.answers_to(name)) {
        Some(e) => Some(e.dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| format!("/{}", e.name))),
        None if built.iter().any(|b| b.name == name) && !own_folder => Some(format!("bla's own /{name} (put yours in {} to replace it)", own.display())),
        None => None,
    };
    let Some(holder) = holder else { return Some(name.to_string()) };
    match full {
        Some(f) if !out.entries.iter().any(|e| e.answers_to(f)) => {
            out.notes.push(format!("{}: /{name} is taken by {holder}, so this one is /{f}", at.display()));
            Some(f.to_string())
        }
        _ => {
            out.problems.push(format!("{}: the name {name} is taken by {holder}", at.display()));
            None
        }
    }
}

/// A folder that is bla's own (`BLA_HOME/skills`, or a trusted project's `.bla/skills`): a skill there may replace a
/// built-in of its name. One from `~/.claude/skills` or `~/.agents/skills` may not — a name clash is never silent.
fn blas_own(dir: &std::path::Path, own: &std::path::Path) -> bool {
    dir == own || dir.ends_with(".bla/skills")
}

/// Skills and recipes from `own` (bla's own folder) and `others`, in that order — the first folder with a name wins —
/// plus the built-ins, and the older JSON recipes.
pub fn catalog(own: &std::path::Path, others: &[PathBuf], cwd: &std::path::Path, project_trusted: bool) -> Catalog {
    let mut out = Catalog::default();
    let built: Vec<Entry> = BUILT_IN_FILES
        .iter()
        .map(|(name, text, team)| {
            let (h, _) = header(text);
            Entry {
                name: name.to_string(),
                description: h.description.unwrap_or_default(),
                dir: None,
                text: text.to_string(),
                recipe: built_in_recipe(name, text, *team),
                full: None,
                built_in: true,
            }
        })
        .collect();
    let mut dirs = vec![own.to_path_buf()];
    dirs.extend(others.iter().cloned());
    let packages = crate::packages::installed();
    let project = project_trusted.then(|| crate::config::config_root(cwd));
    // Where a folder's skills come from. A package's folder is under `BLA_HOME/plugins`; a single skill installed from
    // a source sits in your own folder with the `.installed.json` the install wrote, and is someone else's all the same.
    let origin_of = |root: &Path, dir: &Path, name: &str| -> Origin {
        if let Some(p) = packages.iter().find(|p| root.starts_with(&p.dir)) {
            return Origin::Package { name: p.name.clone(), dir: p.dir.clone(), source: p.source.clone() };
        }
        // A record that does not parse still marks it installed: it never makes someone else's skill yours.
        let record = dir.join(".installed.json");
        if root == own && record.exists() {
            let source = std::fs::read_to_string(&record).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|r| r["source"].as_str().map(String::from));
            return Origin::Package { name: name.to_string(), dir: dir.to_path_buf(), source };
        }
        match &project {
            Some(p) if root.starts_with(p) => Origin::Project,
            _ => Origin::Yours,
        }
    };
    // The package a folder belongs to: its skills also answer to `package:name`.
    let package_of = |root: &Path| packages.iter().find(|p| root.starts_with(&p.dir)).map(|p| p.name.clone());
    for root in &dirs {
        let package = package_of(root);
        let full_of = |name: &str| package.as_ref().map(|p| format!("{p}:{name}"));
        // A package's `commands/`: Claude Code's older format, one Markdown file each, read as a skill.
        if root.ends_with("commands") {
            let Ok(files) = std::fs::read_dir(root) else { continue };
            let mut files: Vec<PathBuf> = files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
            files.sort();
            for file in files {
                let Ok(text) = std::fs::read_to_string(&file) else { continue };
                let short = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                if short.is_empty() {
                    continue;
                }
                let full = full_of(&short);
                let Some(name) = place(&mut out, &built, &short, full.as_deref(), false, own, &file) else { continue };
                reserved_note(&mut out, &name, full.as_deref(), &built, &file);
                let (h, body) = header(&text);
                let description = h.description.filter(|d| !d.is_empty()).unwrap_or_else(|| body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().to_string());
                out.entries.push(Entry { name, description, dir: None, text: text.clone(), recipe: None, built_in: false, full });
            }
            continue;
        }
        let Ok(list) = std::fs::read_dir(root) else { continue };
        let mut list: Vec<_> = list.flatten().collect();
        list.sort_by_key(|e| e.file_name());
        for item in list {
            let dir = item.path();
            let Ok(text) = std::fs::read_to_string(dir.join("SKILL.md")) else { continue };
            let folder = item.file_name().to_string_lossy().to_string();
            let (h, _) = header(&text);
            let short = h.name.clone().unwrap_or_else(|| folder.clone());
            let Some(description) = h.description.clone().filter(|d| !d.is_empty()) else { continue };
            let full = full_of(&short);
            let Some(mut name) = place(&mut out, &built, &short, full.as_deref(), blas_own(root, own), own, &dir) else { continue };
            let team = match team_file(&dir) {
                Ok(t) => t,
                Err(e) => {
                    out.problems.push(format!("{}: {e}", dir.display()));
                    out.refused.push((name.clone(), e));
                    continue;
                }
            };
            let recipe = match from_files(&text, team.as_deref(), &folder) {
                Some(Ok(mut r)) => {
                    // A recipe is run by typing it, so one that /NAME would never reach is not loaded; a package's
                    // still is, as /package:NAME.
                    if RESERVED.contains(&name.as_str()) && !built.iter().any(|b| b.name == name) {
                        match full.as_deref().filter(|f| !out.entries.iter().any(|e| e.answers_to(f))) {
                            Some(f) => {
                                out.notes.push(format!("{}: /{name} is a bla command, so this recipe is /{f}", dir.display()));
                                name = f.to_string();
                            }
                            None => {
                                out.problems.push(format!("{}: /{name} is a bla command", dir.display()));
                                continue;
                            }
                        }
                    }
                    r.origin = origin_of(root, &dir, &short);
                    r.name = name.clone();
                    Some(r)
                }
                Some(Err(e)) => {
                    out.problems.push(format!("{}: {e}", dir.display()));
                    out.refused.push((name.clone(), e));
                    continue;
                }
                None => None,
            };
            if recipe.is_none() {
                reserved_note(&mut out, &name, full.as_deref(), &built, &dir);
            }
            out.entries.push(Entry {
                name,
                description: crate::util::clip(&description, 1024).to_string(),
                dir: Some(dir),
                text,
                recipe,
                built_in: false,
                full,
            });
        }
    }
    // The older JSON recipes, with every field they have. They are in bla's own folders, so one may replace a
    // built-in, as it always could; a skill folder of the same name comes first.
    let (older, problems) = json_recipes(cwd, project_trusted, Vec::new());
    out.problems.extend(problems);
    for r in older {
        if out.entries.iter().any(|e| e.name == r.name) {
            continue;
        }
        let text = format!("---\nname: {}\ndescription: {}\n---\n{}\n\n## As a team\n\n{}\n", r.name, r.title, r.solo, r.brief);
        out.entries.push(Entry { name: r.name.clone(), description: r.title.clone(), dir: None, text, recipe: Some(r), built_in: false, full: None });
    }
    for b in &built {
        if !out.entries.iter().any(|e| e.name == b.name) {
            out.entries.push(b.clone());
        }
    }
    // Sub-teams, now that every recipe is known. A recipe that breaks a rule is taken out, a built-in of its name comes
    // back, and the next round sees it gone: one naming it is then refused too. Built-ins are never taken out (a test
    // holds them sound), so the rounds end.
    loop {
        let bad: Vec<(String, String)> = sub_team_problems(&out.entries).into_iter().filter(|(n, _)| !out.entries.iter().any(|e| e.name == *n && e.built_in)).collect();
        if bad.is_empty() {
            break;
        }
        for (name, why) in bad {
            let Some(i) = out.entries.iter().position(|e| e.name == name) else { continue };
            let gone = out.entries.remove(i);
            out.problems.push(format!("{}: {why}", gone.dir.map(|d| d.display().to_string()).unwrap_or(name.clone())));
            out.refused.push((name.clone(), why.clone()));
            if let Some(b) = built.iter().find(|b| b.name == name) {
                out.entries.push(b.clone());
            }
        }
    }
    // What each recipe uses, recorded for a sub-team that runs it elsewhere.
    let texts: HashMap<String, String> = out.entries.iter().map(|e| (e.name.clone(), header(&e.text).1.trim().to_string())).collect();
    for e in out.entries.iter_mut() {
        if let Some(r) = e.recipe.as_mut() {
            r.used = r.uses.iter().filter_map(|u| texts.get(u).map(|t| (u.clone(), t.clone()))).collect();
        }
    }
    out
}

/// A plain skill named like a bla command still loads, since the model may use it when it fits, but typing /NAME runs
/// bla's command: said, so it is not a surprise.
fn reserved_note(out: &mut Catalog, name: &str, full: Option<&str>, built: &[Entry], at: &Path) {
    if RESERVED.contains(&name) && !built.iter().any(|b| b.name == name) {
        let typed = full.map(|f| format!("; type /{f} for this one")).unwrap_or_default();
        out.notes.push(format!("{}: /{name} is a bla command, so typing it runs bla's{typed}; the model still uses this skill when it fits", at.display()));
    }
}

/// What breaks a sub-team rule, per recipe: (name, why). Every name a team.json gives as a sub-team must be a recipe
/// here; a package's may be only its own or bla's; following sub-teams must never come back to the recipe; and the
/// fixed sub-teams' budgets plus the reserve for `last` units must fit its budget.
fn sub_team_problems(entries: &[Entry]) -> Vec<(String, String)> {
    let find = |n: &str| entries.iter().find(|e| e.answers_to(n)).and_then(|e| e.recipe.as_ref().map(|r| (e, r)));
    let next = |n: &str| -> Vec<String> { find(n).map(|(_, r)| r.sub_recipes()).unwrap_or_default() };
    let mut out = Vec::new();
    for e in entries {
        let Some(r) = &e.recipe else { continue };
        let Some(team) = &r.team else { continue };
        let mut why = Vec::new();
        for name in r.sub_recipes() {
            match entries.iter().find(|x| x.answers_to(&name)) {
                None => why.push(format!("it runs {name} as a sub-team, and there is no recipe {name} here")),
                Some(x) => match &x.recipe {
                    None => why.push(format!("it runs {name} as a sub-team, but {name} is a skill, not a recipe")),
                    Some(sub) if !r.origin.may_name(&sub.origin) => why.push(format!(
                        "it runs {name} as a sub-team, and {name} here is {}; a package's recipe may run only its own recipes and bla's",
                        sub.origin.words()
                    )),
                    Some(_) => {}
                },
            }
        }
        if let Some(path) = loop_through(&r.name, &next) {
            why.push(format!("its sub-teams come back to it: {}", path.join(" → ")));
        }
        // Handed down at start: each fixed sub-team's budget is its unit's, else its recipe's. A `last` sub-team runs on
        // the reserve, so it is counted there (the reserve is at least what the `last` sub-teams ask), not twice. What is
        // left must be room for at least one more unit (the planner's turns, a unit one agent does): with none, the team
        // would wrap up as soon as it started.
        // No budget, no limit: nothing to fit into.
        let Some(budget) = r.budget else {
            if !why.is_empty() {
                out.push((e.name.clone(), why.join("; ")));
            }
            continue;
        };
        // A sub-team with no budget of its own gets an even share of this one when it starts (`team::nest::sub_budget`).
        let subs_n = team.units.iter().filter(|u| !u.recipe.is_empty()).count() as u64;
        let share = (budget / (subs_n + 1)).max(crate::team::UNIT_CAP_FLOOR);
        let want = |u: &crate::team::SpecUnit| Some(u.budget.or_else(|| find(&u.recipe).and_then(|(_, s)| s.budget)).unwrap_or(share));
        let subs: Vec<_> = team.units.iter().filter(|u| !u.recipe.is_empty()).collect();
        let handed: Option<u64> = subs.iter().filter(|u| !u.last).map(|u| want(u)).sum();
        let last: Option<u64> = subs.iter().filter(|u| u.last).map(|u| want(u)).sum();
        if let (Some(handed), Some(last)) = (handed, last) {
            let keep = reserve(budget).max(last);
            if !subs.is_empty() && handed + keep + crate::team::UNIT_CAP_FLOOR > budget {
                why.push(format!(
                    "its fixed sub-teams take {handed} requests and its last units keep {keep}, which leaves less than {} of its budget of {budget} \
                     for anything else",
                    crate::team::UNIT_CAP_FLOOR
                ));
            }
        }
        if !why.is_empty() {
            out.push((e.name.clone(), why.join("; ")));
        }
    }
    out
}

/// bla's own command names, which a recipe of the user's may not take: `/NAME` would otherwise never reach it.
pub const RESERVED: &[&str] = &[
    "agents", "audit", "autocompact", "btw", "calendar", "camera", "careful", "clone", "commands", "compact", "config", "connect",
    "context", "cron", "decide", "default", "drive", "effort", "exit", "feedback", "files", "folder", "goal", "help",
    "image", "images", "jobs", "knowledge", "login", "mcp", "memories", "memory", "mode", "model", "models", "new", "paste",
    "permissions", "photos", "plan", "plugins", "proof", "proteins", "python", "q", "quit", "recipes", "rename", "resume", "room",
    "safe", "scan", "send", "sessions", "settings", "skills", "speech", "stats", "status", "steer", "swarm", "system", "talk",
    "tasks", "telegram", "text", "tools", "undo", "usage", "video", "voice", "voices", "web", "yolo",
];



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recipe_that_keeps_work_cannot_take_the_name_of_blas_own_work_folders() {
        for name in RESERVED_WORK {
            let text = format!("---\nname: {name}\ndescription: d\nmetadata:\n  work: true\n---\nDo it.\n");
            let refused = from_skill(&text, name).unwrap().unwrap_err();
            assert!(refused.contains("bla's own work folders"), "{name}: {refused}");
        }
        // Without work folders the name takes nothing of bla's.
        assert!(from_skill("---\nname: ledger\ndescription: d\n---\nDo it.\n", "ledger").is_none_or(|r| r.is_ok()));
    }

    #[test]
    fn a_broken_recipe_is_refused_before_anything_starts() {
        let recipe: Recipe = serde_json::from_str(
            r#"{"name": "x", "title": "t", "members": [{"name": "a", "brief": ""}, {"name": "a", "brief": "b", "mode": "reckless", "verifies": ["ghost"]}]}"#,
        )
        .unwrap();
        let problems = recipe.problems();
        assert!(problems.iter().any(|p| p.contains("no brief")));
        assert!(problems.iter().any(|p| p.contains("twice")));
        assert!(problems.iter().any(|p| p.contains("reckless")));
        assert!(problems.iter().any(|p| p.contains("ghost")));
        let empty: Recipe = serde_json::from_str(r#"{"name": "y", "title": "t"}"#).unwrap();
        assert!(empty.problems().iter().any(|p| p.contains("says nothing")));
    }

    #[test]
    fn the_built_in_recipes_are_sound() {
        let all = built_in();
        for recipe in &all {
            assert_eq!(recipe.problems(), Vec::<String>::new(), "{} is not sound", recipe.name);
            assert!(!recipe.title.trim().is_empty() && !recipe.solo.trim().is_empty(), "{}", recipe.name);
        }
        // A review and a proof split into a team; a paper does not.
        for name in ["review", "proof"] {
            assert!(!all.iter().find(|r| r.name == name).unwrap().brief.trim().is_empty(), "{name} has a team section");
        }
        // /proof needs no plugin: the lean_ tools, another Lean server or bash all do; it keeps its files in a work folder.
        let proof = all.iter().find(|r| r.name == "proof").unwrap();
        assert!(proof.plugins.is_empty() && proof.work && proof.team_in_work, "{proof:?}");
        // Only a proof's team works in its work folder; a review's reads the project and keeps only its report there.
        let review = all.iter().find(|r| r.name == "review").unwrap();
        assert!(review.work && !review.team_in_work, "{review:?}");
        let team = from_skill("---\nname: t\ndescription: d\nmetadata:\n  work: team\n---\nDo it.", "t").unwrap().unwrap();
        assert!(team.work && team.team_in_work);
        assert!(from_skill("---\nname: t\ndescription: d\nmetadata:\n  work: maybe\n---\nDo it.", "t").unwrap().unwrap_err().contains("true, false or team"));
        // No built-in recipe caps a team: no budget unless the user sets teamBudget.
        assert!(all.iter().all(|r| r.budget.is_none()), "a built-in recipe sets a budget");
    }

    /// A recipe written for the board-based swarm still loads, and its phases and verifiers finally decide order.
    #[test]
    fn an_old_team_file_becomes_a_plan_with_real_order() {
        let recipe: Recipe = serde_json::from_str(
            r#"{"name": "old", "title": "t", "brief": "b", "phases": ["Read", "Judge"], "members": [
                {"name": "reader-1", "brief": "read a", "mode": "plan", "phase": "Read"},
                {"name": "reader-2", "brief": "read b", "mode": "plan", "phase": "Read"},
                {"name": "fixer", "brief": "fix", "phase": "Read"},
                {"name": "verifier", "brief": "check", "mode": "yolo", "verifies": ["reader-1"], "phase": "Judge"}]}"#,
        )
        .unwrap();
        assert!(recipe.problems().is_empty(), "{:?}", recipe.problems());
        let units = recipe.starting_units();
        let v = units.iter().find(|u| u.id == "verifier").unwrap();
        assert_eq!(v.kind, "explore", "a verifier only reads");
        assert!(v.after.contains(&"reader-1".to_string()) && v.after.contains(&"reader-2".to_string()) && v.after.contains(&"fixer".to_string()));
        assert_eq!(units.iter().find(|u| u.id == "reader-1").unwrap().kind, "explore");
        assert_eq!(units.iter().find(|u| u.id == "fixer").unwrap().kind, "worker");
        assert!(units.iter().all(|u| u.fixed), "the author named them: {units:?}");
    }

    #[test]
    fn the_built_in_review_is_a_recipe_with_a_team_section() {
        let review = built_in().into_iter().find(|r| r.name == "review").unwrap();
        assert!(review.solo.contains("path:line") && !review.solo.contains("As a team"), "{}", review.solo);
        assert!(review.brief.contains("evidence"), "the team section is the planner's brief: {}", review.brief);
    }

    #[test]
    fn a_header_has_its_metadata_lines() {
        let (h, body) = header("---\nname: proof\ndescription: \"Prove it\"\nmetadata:\n  plugins: proof, web   # needed\n  work: true\n  budget: 150\nlicense: MIT\n---\nThe steps.\n");
        assert_eq!(h.name.as_deref(), Some("proof"));
        assert_eq!(h.description.as_deref(), Some("Prove it"));
        assert_eq!(h.meta.get("plugins").map(String::as_str), Some("proof, web"), "a trailing comment is dropped");
        assert_eq!(h.meta.get("budget").map(String::as_str), Some("150"));
        assert!(!h.meta.contains_key("license"), "only what is under metadata");
        assert_eq!(body.trim(), "The steps.");
    }

    #[test]
    fn a_skill_is_a_recipe_when_it_says_so() {
        assert!(from_skill("---\nname: tidy\ndescription: d\n---\nJust steps.", "tidy").is_none(), "a plain skill");
        let r = from_skill(
            "---\nname: paper\ndescription: d\nmetadata:\n  plugins: proof\n  uses: notes, arxiv\n  work: yes\n  budget: 80\n  check: make test\n---\nAlone.\n\n## Setup\nCheck.\n\n## As a team\nSplit it.\n",
            "paper",
        )
        .unwrap()
        .unwrap();
        assert_eq!((r.plugins.clone(), r.uses.clone(), r.work, r.budget, r.check.as_str()), (vec!["proof".to_string()], vec!["notes".into(), "arxiv".into()], true, Some(80), "make test"));
        assert!(r.solo.contains("Alone.") && r.solo.contains("## Setup") && !r.solo.contains("Split it."), "{}", r.solo);
        assert_eq!(r.brief, "Split it.");
        let team_only = from_skill("---\nname: x\ndescription: d\n---\nAlone.\n## As a team\nSplit.", "x").unwrap().unwrap();
        assert_eq!(team_only.brief, "Split.", "a team section alone makes it a recipe");
        assert!(from_skill("---\nname: y\ndescription: d\nmetadata:\n  budget: lots\n---\nz", "y").unwrap().is_err());
        // 0 would read as no limit at all: refused, with its reason.
        let none = from_skill("---\nname: y\ndescription: d\nmetadata:\n  budget: 0\n---\nAlone.\n## As a team\nSplit.", "y").unwrap().unwrap_err();
        assert!(none.contains("budget is 0"), "{none}");
        assert!(from_skill("---\nname: y\ndescription: d\nmetadata:\n  work: maybe\n---\nz", "y").unwrap().is_err());
    }

    #[test]
    fn a_command_name_is_not_a_recipe_name() {
        assert!(RESERVED.contains(&"goal") && RESERVED.contains(&"swarm") && RESERVED.contains(&"recipes"));
        assert!(!RESERVED.contains(&"review"), "the built-in review recipe has its own command");
    }

    /// The test home is shared by tests running at once, so this replaces a built-in no other test reads through the
    /// catalog (`review` is, by the skills tests and the sub-team tests below).
    #[test]
    fn a_file_replaces_a_built_in_of_the_same_name() {
        let dir = crate::util::bla_home().join("recipes");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("proof-paper.json");
        std::fs::write(&path, r#"{"name": "proof-paper", "title": "mine", "brief": "my way"}"#).unwrap();
        let all = all(std::path::Path::new("."), false);
        let paper: Vec<&Recipe> = all.iter().filter(|r| r.name == "proof-paper").collect();
        let _ = std::fs::remove_file(&path);
        assert_eq!(paper.len(), 1, "one recipe per name");
        assert_eq!(paper[0].title, "mine");
        assert_eq!(paper[0].origin, Origin::Yours, "a file in BLA_HOME/recipes is yours, whatever it says");
    }

    // ---- team.json ------------------------------------------------------------------------------------------------

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bla-recipe-{tag}-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Names, as Claude Code gives a plugin's skills: every package skill also answers to `package:name`; when its short
    /// name is taken (another package's, a built-in's) it goes by `package:name` alone; a package recipe named like a
    /// bla command is /package:name; a plain skill named like one still loads, said; and no clash is silent.
    #[test]
    fn a_packages_skills_answer_to_package_name_and_no_clash_is_silent() {
        let tag = crate::util::random_hex(6);
        let (a, b) = (format!("kit-a-{tag}"), format!("kit-b-{tag}"));
        let deploy = format!("deploy-{tag}");
        let package = |name: &str| {
            let d = crate::packages::dir().join(name);
            std::fs::create_dir_all(d.join("skills")).unwrap();
            d
        };
        let (pa, pb) = (package(&a), package(&b));
        skill(&pa.join("skills"), &deploy, "", None);
        skill(&pa.join("skills"), "jobs", "", None);
        skill(&pa.join("skills"), "plan", "  budget: 50\n", None);
        skill(&pb.join("skills"), &deploy, "", None);
        skill(&pb.join("skills"), "review", "", None);
        let own = temp("names");
        let other = temp("names-other");
        skill(&own, &format!("dup-{tag}"), "", None);
        skill(&other, &format!("dup-{tag}"), "", None);
        let c = catalog(&own, &[other.clone(), pa.join("skills"), pb.join("skills")], &own, false);
        let find = |n: &str| c.entries.iter().find(|e| e.answers_to(n));
        // The first keeps the short name and answers to its full one too; the second goes by its full name alone.
        let first = find(&deploy).unwrap();
        assert!(first.dir.as_ref().unwrap().starts_with(&pa) && first.answers_to(&format!("{a}:{deploy}")));
        let second = find(&format!("{b}:{deploy}")).unwrap();
        assert!(second.dir.as_ref().unwrap().starts_with(&pb) && second.name == format!("{b}:{deploy}"));
        assert!(c.notes.iter().any(|n| n.contains(&format!("/{deploy} is taken by")) && n.contains(&format!("so this one is /{b}:{deploy}"))), "{:?}", c.notes);
        // A built-in's name from a package: the built-in stays, the package's is /kit-b:review.
        assert!(find("review").unwrap().built_in);
        assert!(find(&format!("{b}:review")).is_some_and(|e| !e.built_in));
        // A recipe named like a bla command is reachable as /kit-a:plan, and found by that name.
        let plan = find(&format!("{a}:plan")).unwrap();
        assert!(plan.recipe.as_ref().is_some_and(|r| r.answers_to(&format!("{a}:plan"))) && !c.entries.iter().any(|e| e.name == "plan"));
        // A plain skill named like one loads, and the note says how to type it.
        assert!(find("jobs").is_some() && c.notes.iter().any(|n| n.contains("/jobs is a bla command") && n.contains(&format!("type /{a}:jobs"))), "{:?}", c.notes);
        // Two of your own folders with one name: the first wins, and the other is not loaded, said.
        assert!(c.problems.iter().any(|p| p.contains(&format!("the name dup-{tag} is taken by"))), "{:?}", c.problems);
        for d in [pa, pb, own, other] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// A skill folder: its SKILL.md with the `metadata:` lines given, and a team.json when there is one.
    fn skill(root: &Path, name: &str, meta: &str, team: Option<&str>) -> PathBuf {
        let d = root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        let meta = if meta.is_empty() { String::new() } else { format!("metadata:\n{meta}") };
        std::fs::write(d.join("SKILL.md"), format!("---\nname: {name}\ndescription: {name} things\n{meta}---\nDo the {name} work.\n")).unwrap();
        if let Some(t) = team {
            std::fs::write(d.join(TEAM_FILE), t).unwrap();
        }
        d
    }

    /// Why a team.json is refused, read with a plain SKILL.md.
    fn refused(team: &str) -> String {
        from_files("---\nname: t\ndescription: d\n---\nDo it.", Some(team), "t").expect("a team.json makes it a recipe").expect_err("refused")
    }

    fn entry<'a>(c: &'a Catalog, name: &str) -> Option<&'a Recipe> {
        c.entries.iter().find(|e| e.name == name).and_then(|e| e.recipe.as_ref())
    }

    /// The old `/proof` as a strict team: two provers race, each accepted by a reviewer who compiles its file.
    const STRICT_PROOF: &str = r#"{
      "roles": {
        "prover":   {"type": "worker", "brief": "Prove the statement in Statement.lean. Use the lean_ tools."},
        "reviewer": {"type": "explore", "model": "alias-large", "independent": true,
                     "brief": "Lean has accepted the proof. Explain each step and flag anything that rests on a trick."},
        "writer":   {"type": "explore", "brief": "Write the proof's idea in plain words for someone who knows the area."}
      },
      "units": [
        {"id": "prover-1", "role": "prover", "race": "prove", "check": "vote",
         "goal": "Prove it with automation and library search. Write the whole proof to Attempt-prover-1.lean."},
        {"id": "prover-2", "role": "prover", "race": "prove", "check": "vote",
         "goal": "Prove it by induction or an explicit construction. Write it to Attempt-prover-2.lean."},
        {"id": "reviewer", "role": "reviewer", "after": ["prove"], "check": "none"},
        {"id": "writer",   "role": "writer",   "after": ["reviewer"], "check": "none"}
      ],
      "planner": false,
      "on_fail": "stop"
    }"#;

    /// Teams inside teams, as the plan writes it: two reviews as sub-teams, then a fix.
    const NESTED: &str = r#"{
      "units": [
        {"id": "review-core", "recipe": "review", "budget": 150, "goal": "Review the changes in cli/src/team/ and cli/src/engine.rs."},
        {"id": "review-ui",   "recipe": "review", "budget": 150, "goal": "Review the changes in cli/src/tui.rs, picker.rs and panel.rs."},
        {"id": "fix", "type": "worker", "last": true, "check": "cargo test",
         "goal": "Fix the findings both reviews agree matter most. Change nothing else."}
      ],
      "planner": false,
      "on_fail": "continue"
    }"#;

    #[test]
    fn the_strict_old_proof_loads_with_its_roles_filled_in() {
        let own = temp("strict");
        skill(&own, "strict-proof", "  budget: 150\n  voters: 3\n  parallel: 2\n", Some(STRICT_PROOF));
        let c = catalog(&own, &[], &own, false);
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        let r = entry(&c, "strict-proof").expect("loaded");
        // The old Lean check of a proof project is gone: a team.json that still names it is refused, saying what to use.
        skill(&own, "old-proof", "", Some(&STRICT_PROOF.replace(r#""check": "vote""#, r#""check": "proof:Attempt.lean""#)));
        let c2 = catalog(&own, &[], &own, false);
        assert!(entry(&c2, "old-proof").is_none() && c2.problems.iter().any(|p| p.contains("old-proof") && p.contains("no proof check any more")), "{:?}", c2.problems);
        assert_eq!((r.strictness(), r.voters, r.parallel, r.budget, r.origin.clone()), (Strictness::Strict, Some(3), Some(2), Some(150), Origin::Yours));
        assert_eq!(r.team.as_ref().unwrap().on_fail(), crate::team::OnFail::Stop);
        let units = r.starting_units();
        assert!(units.iter().all(|u| u.fixed && u.status == "pending"), "{units:?}");
        let p1 = units.iter().find(|u| u.id == "prover-1").unwrap();
        assert_eq!((p1.kind.as_str(), p1.race.as_str(), p1.role.as_str()), ("worker", "prove", "prover"));
        assert!(p1.goal.starts_with("Prove the statement in Statement.lean.") && p1.goal.ends_with("Attempt-prover-1.lean."), "the role's brief, then the goal: {}", p1.goal);
        let reviewer = units.iter().find(|u| u.id == "reviewer").unwrap();
        // The role's older `"model": "alias-large"` reads as a one-item list, filled in from the role; no pick yet.
        assert_eq!((reviewer.kind.as_str(), reviewer.models.clone(), reviewer.choose, reviewer.independent), ("explore", vec!["alias-large".to_string()], false, true), "from its role");
        assert_eq!(reviewer.model, None);
        assert!(reviewer.goal.starts_with("Lean has accepted the proof."), "no goal of its own: the brief is the goal");
        assert_eq!(r.team_summary().unwrap(), "strict team: together: race prove (prover-1, prover-2) / then: reviewer / then: writer");
        let lines = r.team_lines().join("\n");
        for expect in ["As a team: strict", "When a unit gives up: the team stops", "Budget 150 requests, at least 3 voters on a vote, at most 2 units at once"] {
            assert!(lines.contains(expect), "{expect} missing from:\n{lines}");
        }
        let _ = std::fs::remove_dir_all(&own);
    }

    #[test]
    fn the_built_in_review_is_between_with_a_fixed_merge_unit() {
        let review = built_in().into_iter().find(|r| r.name == "review").unwrap();
        assert_eq!((review.strictness(), review.budget, review.origin.clone()), (Strictness::Between, None, Origin::BuiltIn), "no budget of its own");
        let units = review.starting_units();
        assert_eq!(units.len(), 1);
        let merge = &units[0];
        assert!(merge.id == "merge" && merge.last && merge.independent && merge.fixed && merge.kind == "explore" && merge.check == "evidence", "{merge:?}");
        let limits = review.team.as_ref().unwrap().planner.limits().unwrap();
        assert_eq!((limits.types.clone(), limits.check.as_str(), limits.max_units), (vec!["explore".to_string()], "evidence", None), "no limit on how many readers");
        assert!(!review.brief.contains("merges their findings") && !review.brief.contains("last unit"), "the planner is no longer asked for a merge unit: {}", review.brief);
        assert_eq!(review.team_summary().unwrap(), "between team: last: merge; a planner may add units of type explore, checked by evidence");
        assert!(review.sub_recipes().is_empty());
        // Built-ins are never taken out of the catalog, so their sub-team rules must hold here.
        let empty = temp("built-in-subs");
        assert!(sub_team_problems(&catalog(&empty, &[], &empty, false).entries).iter().all(|(n, _)| BUILT_IN_FILES.iter().all(|(b, ..)| b != n)));
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn teams_inside_teams_load_when_the_budgets_fit() {
        let own = temp("nested");
        skill(&own, "deep-review", "  budget: 400\n", Some(NESTED));
        let c = catalog(&own, &[], &own, false);
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        let r = entry(&c, "deep-review").expect("2 × 150 handed down and 80 kept for fix fit 400");
        assert_eq!(r.sub_recipes(), vec!["review".to_string()]);
        assert_eq!(r.team_summary().unwrap(), "strict team: together: review-core (recipe review), review-ui (recipe review) / last: fix");
        let core = r.starting_units().into_iter().find(|u| u.id == "review-core").unwrap();
        assert_eq!((core.recipe.as_str(), core.budget, core.fixed), ("review", Some(150), true));
        // 300 handed down and 70 kept is more than 350.
        skill(&own, "deep-review", "  budget: 350\n", Some(NESTED));
        let c = catalog(&own, &[], &own, false);
        assert!(entry(&c, "deep-review").is_none());
        assert!(c.problems.iter().any(|p| p.contains("take 300 requests") && p.contains("of its budget of 350")), "{:?}", c.problems);
        // Just fitting is not enough: 300 handed down and 75 kept make 375, and nothing would be left for the planner or
        // another unit — the team would wrap up as soon as it started.
        skill(&own, "deep-review", "  budget: 375\n", Some(NESTED));
        let c = catalog(&own, &[], &own, false);
        assert!(c.problems.iter().any(|p| p.contains("leaves less than 20 of its budget of 375")), "{:?}", c.problems);
        // A last sub-team runs on the reserve: counted there, not twice.
        let last = r#"{"units": [{"id": "a", "recipe": "review", "budget": 100, "goal": "g"}, {"id": "z", "recipe": "review", "budget": 60, "last": true, "goal": "g"}], "planner": false}"#;
        skill(&own, "deep-review", "  budget: 200\n", Some(last));
        let c = catalog(&own, &[], &own, false);
        assert!(entry(&c, "deep-review").is_some(), "100 handed down, 60 kept for z (more than a fifth), 40 left: {:?}", c.problems);
        // With no budget of their own (review has none), each of the two sub-teams gets an even share: a third each of
        // 400, so 266 handed down and 80 kept for the last unit leave 54 for the rest.
        skill(&own, "deep-review", "  budget: 400\n", Some(&NESTED.replace(r#", "budget": 150"#, "")));
        let c = catalog(&own, &[], &own, false);
        assert!(entry(&c, "deep-review").is_some(), "{:?}", c.problems);
        // And a recipe with no budget has nothing to fit into.
        skill(&own, "deep-review", "", Some(&NESTED.replace(r#", "budget": 150"#, "")));
        let c = catalog(&own, &[], &own, false);
        assert!(entry(&c, "deep-review").is_some(), "{:?}", c.problems);
        let _ = std::fs::remove_dir_all(&own);
    }

    #[test]
    fn a_broken_team_json_is_refused_with_its_reason() {
        let unit = |extra: &str| format!(r#"{{"units": [{{"id": "a", "goal": "g"{extra}}}]}}"#);
        let cases: Vec<(String, &str)> = vec![
            (unit(r#", "aftr": ["b"]"#), "unknown field `aftr`"),
            (r#"{"unit": []}"#.into(), "unknown field `unit`"),
            (unit(r#", "role": "ghost""#), "role ghost, which team.json does not define"),
            (unit(r#", "type": "wizard""#), "agent type wizard, which does not exist"),
            (r#"{"roles": {"r": {"type": "wizard"}}, "units": [{"id": "a", "role": "r", "goal": "g"}]}"#.into(), "role r has agent type wizard"),
            (r#"{"roles": {"r": {"type": "worker"}}, "units": [{"id": "a", "role": "r", "type": "explore", "goal": "g"}]}"#.into(), "make them agree"),
            (r#"{"planner": {"types": ["wizard"]}}"#.into(), "the planner may use agent type wizard"),
            (unit(r#", "after": ["ghost"]"#), "waits for ghost, which is no unit or race group"),
            (r#"{"units": [{"id": "a", "goal": "g", "after": ["m"]}, {"id": "m", "goal": "g", "last": true}]}"#.into(), "waits for m, a last unit"),
            (r#"{"units": [{"id": "a", "goal": "g", "after": ["b"]}, {"id": "b", "goal": "g", "after": ["a"]}]}"#.into(), "in a loop: a → b → a"),
            (r#"{"units": [{"id": "a", "goal": "g", "after": ["a"]}]}"#.into(), "in a loop: a → a"),
            (r#"{"units": [{"id": "a", "goal": "g", "race": "r", "after": ["r"]}, {"id": "b", "goal": "g", "race": "r"}]}"#.into(), "in a loop: a → a"),
            (unit(r#", "race": "solo""#), "race group solo has one unit, a"),
            (r#"{"units": [{"id": "a", "goal": "g", "race": "a"}, {"id": "b", "goal": "g", "race": "a"}]}"#.into(), "race group a is named like a unit"),
            (r#"{"planner": false}"#.into(), "has no units, so nothing would run"),
            (r#"{"units": [{"id": "a", "goal": "g"}], "planner": false, "on_fail": "planner"}"#.into(), "on_fail is planner, but planner is false"),
            (unit(r#", "check": "vote:0""#), "vote:0 asks for 0 voters"),
            (r#"{"planner": {"check": "vote:0"}}"#.into(), "the planner's check: vote:0"),
            (unit(r#", "recipe": "review", "type": "worker""#), "takes no role, type or model"),
            (unit(r#", "check": "lean:x""#), "write lemma checks as commands"),
            (r#"{"units": [{"id": "a"}]}"#.into(), "unit a has no goal"),
            (r#"{"units": [{"id": "a", "goal": "g"}, {"id": "a", "goal": "h"}]}"#.into(), "unit a already exists"),
        ];
        for (team, expect) in cases {
            let why = refused(&team);
            assert!(why.contains(expect), "{team}\nexpected {expect:?} in: {why}");
        }
        // What is allowed: a role and a type that agree, `last` units waiting for each other, a vote of any size.
        let fine = r#"{"roles": {"r": {"type": "explore"}}, "units": [
            {"id": "a", "role": "r", "type": "explore", "goal": "g", "check": "vote:9"},
            {"id": "m", "goal": "g", "last": true, "after": ["a"]}, {"id": "n", "goal": "g", "last": true, "after": ["m"]}],
            "planner": {"check": "vote:1"}}"#;
        assert!(from_files("---\nname: t\ndescription: d\n---\nDo it.", Some(fine), "t").unwrap().is_ok());
        // The metadata lines are checked as well.
        for (meta, expect) in [("voters: 0", "voters is 0"), ("voters: many", "voters \"many\" is not a number"), ("parallel: 0", "parallel is 0"), ("parallel: lots", "not a number of units")] {
            let why = from_files(&format!("---\nname: t\ndescription: d\nmetadata:\n  {meta}\n---\nDo it."), None, "t").unwrap().unwrap_err();
            assert!(why.contains(expect), "{meta}: {why}");
        }
    }

    /// Shown in /skills as "not loaded: why", as a broken SKILL.md is; a recipe of yours that broke a built-in's name
    /// gives the built-in back.
    #[test]
    fn the_catalog_says_why_a_team_was_not_loaded() {
        let own = temp("why");
        skill(&own, "typo", "", Some(r#"{"units": [{"id": "a", "goal": "g", "aftr": ["b"]}]}"#));
        skill(&own, "review", "", Some(r#"{"units": [{"id": "a", "recipe": "ghost", "goal": "g"}], "planner": false}"#));
        let c = catalog(&own, &[], &own, false);
        assert!(entry(&c, "typo").is_none());
        assert!(c.problems.iter().any(|p| p.contains("typo") && p.contains("team.json: unknown field `aftr`")), "{:?}", c.problems);
        assert!(c.problems.iter().any(|p| p.contains("there is no recipe ghost here")), "{:?}", c.problems);
        let review = c.entries.iter().find(|e| e.name == "review").unwrap();
        assert!(review.built_in, "the built-in is back");
        let _ = std::fs::remove_dir_all(&own);
    }

    #[test]
    fn sub_teams_must_exist_be_recipes_and_not_loop() {
        let own = temp("subs");
        let names = |name: &str| format!(r#"{{"units": [{{"id": "a", "recipe": "{name}", "budget": 20, "goal": "g"}}], "planner": false}}"#);
        skill(&own, "notes", "", None);
        skill(&own, "uses-a-skill", "", Some(&names("notes")));
        skill(&own, "ping", "", Some(&names("pong")));
        skill(&own, "pong", "", Some(&names("ping")));
        skill(&own, "planner-names", "", Some(r#"{"planner": {"recipes": ["nowhere"]}}"#));
        skill(&own, "calls-ping", "", Some(&names("ping")));
        let c = catalog(&own, &[], &own, false);
        let said = c.problems.join("\n");
        for name in ["uses-a-skill", "ping", "pong", "planner-names", "calls-ping"] {
            assert!(entry(&c, name).is_none(), "{name} loaded:\n{said}");
        }
        assert!(said.contains("but notes is a skill, not a recipe"), "{said}");
        assert!(said.contains("its sub-teams come back to it: ping → pong → ping") && said.contains("pong → ping → pong"), "{said}");
        assert!(said.contains("there is no recipe nowhere here"), "a planner's recipes are checked too: {said}");
        assert!(said.contains("calls-ping") && said.contains("no recipe ping"), "one naming a refused recipe goes too: {said}");
        let _ = std::fs::remove_dir_all(&own);
    }

    /// A package is someone else's: its recipes may run only its own recipes and bla's as sub-teams, and where it came
    /// from is read from the `.installed.json` an install writes — for a package and for a single skill alike.
    #[test]
    fn a_package_names_only_its_own_recipes_and_blas() {
        let own = temp("pkg-own");
        skill(&own, "mine", "", Some(r#"{"units": [{"id": "a", "goal": "g"}], "planner": false}"#));
        let pkg = crate::packages::dir().join(format!("kit-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(pkg.join(".claude-plugin")).unwrap();
        std::fs::write(pkg.join(".claude-plugin/plugin.json"), r#"{"name": "kit-test"}"#).unwrap();
        std::fs::write(pkg.join(".installed.json"), r#"{"source": "someone/kit"}"#).unwrap();
        let names = |name: &str| format!(r#"{{"units": [{{"id": "a", "recipe": "{name}", "budget": 20, "goal": "g"}}], "planner": false}}"#);
        skill(&pkg.join("skills"), "kit-inner", "", Some(r#"{"units": [{"id": "a", "goal": "g"}], "planner": false}"#));
        skill(&pkg.join("skills"), "kit-good", "", Some(r#"{"units": [{"id": "a", "recipe": "kit-inner", "budget": 20, "goal": "g"}, {"id": "b", "recipe": "review", "budget": 20, "goal": "g"}], "planner": false}"#));
        skill(&pkg.join("skills"), "kit-greedy", "", Some(&names("mine")));
        skill(&pkg.join("skills"), "kit-planner", "", Some(r#"{"planner": {"recipes": ["mine"]}}"#));
        // A single skill installed from a source is a package of one.
        let single = skill(&own, "lone", "", Some(&names("mine")));
        std::fs::write(single.join(".installed.json"), r#"{"source": "someone/lone"}"#).unwrap();
        let c = catalog(&own, &[pkg.join("skills")], &own, false);
        let said = c.problems.join("\n");
        let good = entry(&c, "kit-good").unwrap_or_else(|| panic!("its own and bla's are fine:\n{said}"));
        assert_eq!(good.origin, Origin::Package { name: "kit-test".into(), dir: pkg.clone(), source: Some("someone/kit".into()) });
        assert!(good.origin.words().contains("the package kit-test's (from someone/kit)"));
        for name in ["kit-greedy", "kit-planner", "lone"] {
            assert!(entry(&c, name).is_none(), "{name} loaded:\n{said}");
        }
        assert!(said.contains("mine here is yours; a package's recipe may run only its own recipes and bla's"), "{said}");
        assert_eq!(entry(&c, "mine").unwrap().origin, Origin::Yours);
        // Yours may name anything here, a package's recipe included.
        skill(&own, "mine-too", "", Some(&names("kit-inner")));
        let c = catalog(&own, &[pkg.join("skills")], &own, false);
        assert!(entry(&c, "mine-too").is_some(), "{:?}", c.problems);
        let _ = std::fs::remove_dir_all(&pkg);
        let _ = std::fs::remove_dir_all(&own);
    }

    #[test]
    fn each_recipe_knows_where_it_came_from() {
        let own = temp("origin");
        let project = temp("origin-project");
        std::fs::create_dir_all(project.join(".bla")).unwrap();
        let installed = skill(&own, "fetched", "  budget: 10\n", None);
        std::fs::write(installed.join(".installed.json"), r#"{"source": "https://example.org/fetched.git", "installed": 1}"#).unwrap();
        skill(&own, "home-made", "  budget: 10\n", None);
        skill(&project.join(".bla/skills"), "ours", "  budget: 10\n", None);
        let c = catalog(&own, &[project.join(".bla/skills")], &project, true);
        assert_eq!(entry(&c, "home-made").unwrap().origin, Origin::Yours);
        assert_eq!(entry(&c, "ours").unwrap().origin, Origin::Project);
        assert_eq!(entry(&c, "proof").unwrap().origin, Origin::BuiltIn);
        assert_eq!(
            entry(&c, "fetched").unwrap().origin,
            Origin::Package { name: "fetched".into(), dir: installed.clone(), source: Some("https://example.org/fetched.git".into()) }
        );
        let _ = std::fs::remove_dir_all(&own);
        let _ = std::fs::remove_dir_all(&project);
    }

    /// A recipe's `uses` are recorded with it, for a sub-team that runs it in another process.
    #[test]
    fn what_a_recipe_uses_is_recorded_with_it() {
        let own = temp("uses");
        std::fs::create_dir_all(own.join("notes")).unwrap();
        std::fs::write(own.join("notes/SKILL.md"), "---\nname: notes\ndescription: How we write notes\n---\nShort sentences.").unwrap();
        skill(&own, "paper", "  uses: notes, missing\n", Some(r#"{"units": [{"id": "a", "goal": "g"}]}"#));
        let c = catalog(&own, &[], &own, false);
        let paper = entry(&c, "paper").unwrap();
        assert_eq!(paper.used, vec![("notes".to_string(), "Short sentences.".to_string())], "one not found is left out");
        let _ = std::fs::remove_dir_all(&own);
    }

    /// Older recipes load as before; their units are fixed now, since the author named them. A recipe without a
    /// team.json is unchanged: relaxed, with nothing to show.
    #[test]
    fn older_recipes_still_load_with_fixed_units() {
        let units: Recipe = serde_json::from_str(r#"{"name": "old-units", "title": "t", "units": [{"id": "a", "goal": "g"}, {"id": "b", "goal": "g", "after": ["a"], "kind": "explore"}]}"#).unwrap();
        assert!(units.problems().is_empty(), "{:?}", units.problems());
        let started = units.starting_units();
        assert!(started.iter().all(|u| u.fixed && u.status == "pending"), "{started:?}");
        assert_eq!((units.strictness(), units.team_summary().unwrap()), (Strictness::Between, "between team: first: a / then: b; the planner may add others".to_string()));
        let both: Recipe = serde_json::from_str(r#"{"name": "both", "title": "t", "units": [{"id": "a", "goal": "g"}], "team": {"units": [{"id": "b", "goal": "g"}]}}"#).unwrap();
        assert!(both.problems().iter().any(|p| p.contains("give them in one place")), "{:?}", both.problems());
        let plain = from_skill("---\nname: p\ndescription: d\nmetadata:\n  budget: 80\n---\nAlone.\n## As a team\nSplit.", "p").unwrap().unwrap();
        assert!(plain.team.is_none() && plain.starting_units().is_empty() && plain.team_summary().is_none());
        assert_eq!(plain.strictness(), Strictness::Relaxed);
        assert!(plain.team_lines()[0].starts_with("As a team: relaxed"), "{:?}", plain.team_lines());
        // A team.json alone makes a skill a recipe.
        assert!(from_files("---\nname: q\ndescription: d\n---\nAlone.", Some(r#"{"units": [{"id": "a", "goal": "g"}]}"#), "q").unwrap().is_ok());
        assert!(from_files("---\nname: q\ndescription: d\n---\nAlone.", None, "q").is_none());
    }

    /// /skills and a recipe's page say which models its team runs on: the team's list, the planner's, its units', each
    /// role's and fixed unit's, each as an order or a choice.
    #[test]
    fn a_recipes_model_lists_are_shown() {
        let r = from_files(
            "---\nname: m\ndescription: d\nmetadata:\n  models: k, d\n  choose: yes\n---\nDo it.",
            Some(
                r#"{"roles": {"coder": {"models": ["a", "b"]}, "judge": {"model": "j"}},
                    "units": [{"id": "x", "role": "coder", "goal": "g"}, {"id": "y", "models": ["c", "e"], "choose": true, "goal": "g"}],
                    "planner": {"models": ["p"], "unit_models": ["w1", "w2"], "unit_choose": true}}"#,
            ),
            "m",
        )
        .unwrap()
        .unwrap();
        let lines = r.team_lines().join("\n");
        for expect in [
            "Models: a choice of models k, d",
            "The planner: model p",
            "The planner's units: a choice of models w1, w2",
            "Role coder: models a, b in that order",
            "Role judge: model j",
            "Unit y: a choice of models c, e",
        ] {
            assert!(lines.contains(expect), "{expect} missing from:\n{lines}");
        }
        let summary = r.team_summary().unwrap();
        assert!(summary.contains("a planner may add units on a choice of models w1, w2") && summary.ends_with("; a choice of models k, d"), "{summary}");
        // A relaxed recipe has no shape to show, but the models it names show.
        let relaxed = from_skill("---\nname: r\ndescription: d\nmetadata:\n  models: k, d\n---\nAlone.\n## As a team\nSplit.", "r").unwrap().unwrap();
        assert_eq!(relaxed.team_summary().unwrap(), "relaxed team: models k, d in that order");
    }

    #[test]
    fn stages_follow_after_and_name_race_groups() {
        let u = |id: &str, after: &[&str], race: &str, last: bool| Unit {
            id: id.into(),
            goal: "g".into(),
            after: after.iter().map(|s| s.to_string()).collect(),
            race: race.into(),
            last,
            ..Unit::default()
        };
        let units = vec![u("a", &[], "", false), u("b", &[], "", false), u("c", &["a", "b"], "", false), u("d", &["c"], "", false), u("merge", &["d"], "", true), u("tidy", &["merge"], "", true)];
        assert_eq!(stages(&units), "together: a, b / then: c / then: d / last: merge / then: tidy");
        let raced = vec![u("x", &[], "r", false), u("y", &[], "r", false), u("z", &["r"], "", false)];
        assert_eq!(stages(&raced), "together: race r (x, y) / then: z");
        assert_eq!(stages(&[u("only", &[], "", true)]), "last: only");
        assert_eq!(stages(&[]), "");
        // A loop (refused when loading) still shows, without hanging.
        let looped = vec![u("p", &["q"], "", false), u("q", &["p"], "", false)];
        assert!(!stages(&looped).is_empty());
    }
}
