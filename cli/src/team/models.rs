//! Which models a team's agents run on.
//!
//! Every agent has allowed models: its unit's list, else its role's in `team.json`, else — for a unit the planner made
//! — the planner's `unit_models`, else the team's list (the recipe's `models:`, else the list `team_start` was given,
//! else the `teamModels` setting), else every model the endpoint serves (`auto`). The planner's own: `planner.models`,
//! else the team's, else auto. Units done by a sub-team (`recipe`) are left out: their recipe decides.
//!
//! A written list is an order of preference. An agent starts on its first model, and on a rate limit or an error the
//! engine moves it to the next, as it does within any job's models: the job is given the list and nothing else, so it
//! never runs outside it. Nobody picks, and the planner is told nothing about models. With `choose` beside it, a list
//! is a choice instead: the planner picks for the units it makes, the main agent for the planner and the recipe's units
//! when it starts the team, and units nobody picked are spread evenly over the list. With `auto`, a unit nobody picks
//! starts on the main agent's model, then the usual fallbacks (`swarm::models_for`). A unit none of whose models the
//! endpoint serves gives up at once, saying so.

use super::{Plan, PlannerLimits, Unit, PLANNER};
use std::collections::{BTreeMap, BTreeSet};

/// The most models the planner is shown when it may name any the endpoint serves.
const MENU_MAX: usize = 24;

/// An agent's allowed models.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Allowed {
    /// In order of preference, as written. Empty: auto.
    pub models: Vec<String>,
    /// A choice, not an order.
    pub choose: bool,
}

impl Allowed {
    fn any() -> Allowed {
        Allowed { models: Vec::new(), choose: true }
    }

    fn of(models: &[String], choose: bool) -> Option<Allowed> {
        (!models.is_empty()).then(|| Allowed { models: models.to_vec(), choose })
    }

    pub fn auto(&self) -> bool {
        self.models.is_empty()
    }

    /// Someone may pick: a choice, or auto.
    pub fn open(&self) -> bool {
        self.choose || self.auto()
    }
}

/// A model list in words: "any model the endpoint serves", "model a", "models a, b in that order", "a choice of models
/// a, b".
pub fn list_words(models: &[String], choose: bool) -> String {
    match models {
        [] => "any model the endpoint serves".into(),
        [one] => format!("model {one}"),
        _ if choose => format!("a choice of models {}", models.join(", ")),
        _ => format!("models {} in that order", models.join(", ")),
    }
}

/// What is wrong with a model list as written (`what` names whose it is): an empty name, a name twice, or `choose`
/// with no list beside it.
pub fn list_problems(what: &str, models: &[String], choose: bool) -> Vec<String> {
    let mut out = Vec::new();
    if choose && models.is_empty() {
        out.push(format!("{what} says choose but lists no models to choose from"));
    }
    if models.iter().any(|m| m.trim().is_empty()) {
        out.push(format!("{what} lists a model with no name"));
    }
    for (i, m) in models.iter().enumerate() {
        if models[..i].contains(m) {
            out.push(format!("{what} lists the model {m} twice"));
        }
    }
    out
}

/// Names as given: trimmed, none empty, each once.
pub(super) fn clean(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in list.iter().map(|m| m.trim()).filter(|m| !m.is_empty()) {
        if !out.iter().any(|o| o == m) {
            out.push(m.to_string());
        }
    }
    out
}

/// The team's list, its `choose`, and where it came from: the recipe's, else the one `team_start` was given, else the
/// `teamModels` setting, else none (auto). Only the recipe's can be a choice.
pub(super) fn team_list(recipe: Option<&crate::recipe::Recipe>, passed: &[String], setting: &[String]) -> (Vec<String>, bool, String) {
    if let Some(r) = recipe.filter(|r| !r.models.is_empty()) {
        return (r.models.clone(), r.choose, "recipe".into());
    }
    for (list, from) in [(passed, "team_start"), (setting, "teamModels")] {
        let list = clean(list);
        if !list.is_empty() {
            return (list, false, from.into());
        }
    }
    (Vec::new(), false, String::new())
}

fn limits(plan: &Plan) -> PlannerLimits {
    plan.spec.as_ref().and_then(|s| s.planner.limits()).unwrap_or_default()
}

fn team(plan: &Plan) -> Option<Allowed> {
    Allowed::of(&plan.models, plan.choose)
}

/// The main agent's model: what a team with no list starts on.
fn main(plan: &Plan) -> String {
    if plan.model.is_empty() { blablador_models::DEFAULT_MODEL.to_string() } else { plan.model.clone() }
}

/// The list a unit has from above it: its role's in `team.json`; for a unit the planner made, the planner's
/// `unit_models`; else the team's. None: auto.
pub(super) fn role_list(plan: &Plan, u: &Unit) -> Option<Allowed> {
    let role = plan.spec.as_ref().and_then(|s| s.roles.get(&u.role)).filter(|_| !u.role.is_empty());
    role.and_then(|r| Allowed::of(&r.models, r.choose))
        .or_else(|| {
            if u.fixed {
                return None;
            }
            let l = limits(plan);
            Allowed::of(&l.unit_models, l.unit_choose)
        })
        .or_else(|| team(plan))
}

/// A unit's allowed models: its own list, else [`role_list`], else auto.
pub(super) fn allowed(plan: &Plan, u: &Unit) -> Allowed {
    Allowed::of(&u.models, u.choose).or_else(|| role_list(plan, u)).unwrap_or_else(Allowed::any)
}

/// The planner's allowed models: `planner.models`, else the team's, else auto.
pub(super) fn planner_allowed(plan: &Plan) -> Allowed {
    let l = limits(plan);
    Allowed::of(&l.models, l.choose).or_else(|| team(plan)).unwrap_or_else(Allowed::any)
}

/// The allowed models of a unit the planner would make now.
fn planners_units(plan: &Plan) -> Allowed {
    allowed(plan, &Unit::default())
}

/// Whether the endpoint serves `m`, as far as the team knows: anything is, while it could not be asked.
fn is_served(plan: &Plan, m: &str) -> bool {
    plan.served.is_empty() || plan.served.iter().any(|s| s.eq_ignore_ascii_case(m))
}

fn served_of(plan: &Plan, list: &[String]) -> Vec<String> {
    list.iter().filter(|m| is_served(plan, m)).cloned().collect()
}

/// How many units start on each model: picked, or spread. `live`: only those that have not ended.
fn assigned(plan: &Plan, live: bool) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for u in plan.units.iter().filter(|u| !live || !u.ended()) {
        if let Some(m) = &u.model {
            *out.entry(m.clone()).or_default() += 1;
        }
    }
    out
}

/// The models a unit's job is given, in the order the engine tries them. A list in order: its models the endpoint
/// serves, as written. A choice: its pick first, then the others, the least busy first. None of them served: the list
/// as written, and the attempt ends the unit at once ([`unserved`]). Auto: as before this decision, its pick or its
/// agent type's model or the main agent's, then the usual fallbacks.
pub(super) fn job_models(plan: &Plan, u: &Unit, mode: &str, type_model: Option<&str>) -> Vec<String> {
    let a = allowed(plan, u);
    if a.auto() {
        let asked = u.model.clone().or_else(|| type_model.map(String::from)).or_else(|| Some(plan.model.clone()).filter(|m| !m.is_empty()));
        return crate::plugins::swarm::models_for(&u.id, mode, asked.as_deref());
    }
    let mut list = served_of(plan, &a.models);
    if list.is_empty() {
        return a.models;
    }
    if a.choose {
        let busy = assigned(plan, true);
        let first = u.model.clone().filter(|m| list.contains(m));
        // Stable: ties keep the list's order.
        list.sort_by_key(|m| (Some(m) != first.as_ref(), busy.get(m).copied().unwrap_or(0)));
    }
    list
}

/// Gives a unit nobody picked, whose models are a choice, the one fewest units start on (the first such on a tie), so
/// units nobody picked are spread evenly over the list. Recorded as its `model`. Nothing for any other unit.
pub(super) fn spread(plan: &mut Plan, id: &str) {
    let Some(u) = plan.unit(id) else { return };
    if !u.recipe.is_empty() || u.model.is_some() {
        return;
    }
    let a = allowed(plan, u);
    if a.auto() || !a.choose {
        return;
    }
    let used = assigned(plan, false);
    let Some(m) = served_of(plan, &a.models).into_iter().min_by_key(|m| used.get(m).copied().unwrap_or(0)) else { return };
    if let Some(u) = plan.unit_mut(id) {
        u.model = Some(m);
    }
}

/// Why a unit cannot run at all: the endpoint serves none of its models. Asked before its worker starts.
pub(super) fn unserved(plan: &Plan, u: &Unit) -> Option<String> {
    if !u.recipe.is_empty() || plan.served.is_empty() {
        return None;
    }
    let a = allowed(plan, u);
    (!a.auto() && served_of(plan, &a.models).is_empty()).then(|| format!("the endpoint serves none of its models ({})", a.models.join(", ")))
}

/// The model the planner's next turn runs on: the main agent's pick when its list is a choice, else the first of its
/// list that is served and not set aside in this run (the first of the list when none is left: never outside it). With
/// no list, its agent type's model or the main agent's, as before.
pub(super) fn planner_model(plan: &Plan, type_model: Option<&str>, set_aside: &BTreeSet<String>) -> String {
    let a = planner_allowed(plan);
    if a.auto() {
        return type_model.map(String::from).unwrap_or_else(|| main(plan));
    }
    let up = |m: &String| is_served(plan, m) && !set_aside.contains(m);
    if let Some(p) = plan.planner_pick.as_ref().filter(|p| a.choose && a.models.contains(p) && up(p)) {
        return p.clone();
    }
    a.models.iter().find(|m| up(m)).or_else(|| a.models.iter().find(|m| is_served(plan, m))).unwrap_or(&a.models[0]).clone()
}

/// The model of an agent the team starts that is neither the planner nor a unit's (a merge's resolver): the first of
/// the team's list that is served, or the main agent's when there is none.
pub(super) fn team_model(plan: &Plan) -> String {
    match team(plan) {
        Some(a) => served_of(plan, &a.models).into_iter().next().unwrap_or_else(|| a.models[0].clone()),
        None => main(plan),
    }
}

/// The models votes on a unit come from, in order: the unit's own, as its worker has them ([`allowed`]); with none
/// written, the main agent's model and then the usual fallbacks, as for a unit nobody picked. The worker's own model may
/// vote, and no family is preferred or kept out: the list is the rule, for its reviewers as for its worker.
pub(super) fn voter_models(plan: &Plan, u: &Unit) -> Vec<String> {
    let a = allowed(plan, u);
    if a.auto() {
        return crate::plugins::swarm::models_for("verifier", "plan", Some(&main(plan)));
    }
    a.models
}

/// Why the planner may not name the model it named for a unit it makes, if it may not: its units' models are given in
/// a fixed order (by the recipe, `team_start` or the setting: nobody picks), or the model is not one of them, or — with
/// no list — the endpoint does not serve it or bla never gives it a team's work.
pub(super) fn pick_refusal(plan: &Plan, u: &Unit) -> Option<String> {
    let m = u.model.as_ref()?;
    if !u.recipe.is_empty() {
        return None;
    }
    let a = allowed(plan, u);
    if a.auto() {
        if blablador_models::audit::excluded(m) {
            let why = blablador_models::audit::entry(m).map(|e| format!(": {}", e.note)).unwrap_or_default();
            return Some(format!("unit {} names model {m}, which bla never gives a team's work{why}", u.id));
        }
        return (!is_served(plan, m)).then(|| format!("unit {} names model {m}, which the endpoint does not serve", u.id));
    }
    if !a.choose {
        let list = a.models.join(", ");
        return Some(format!("unit {} names model {m}, but the models of your units are given in a fixed order ({list}); leave model out", u.id));
    }
    if !a.models.contains(m) {
        return Some(format!("unit {} names model {m}; your units may run only on {}", u.id, a.models.join(", ")));
    }
    (!is_served(plan, m)).then(|| format!("unit {} names model {m}, which the endpoint does not serve now; pick another of {}", u.id, a.models.join(", ")))
}

/// What the planner's unit schema says about `model`, or None when it may not name one (a fixed order).
pub(super) fn pick_wording(plan: &Plan) -> Option<String> {
    let a = planners_units(plan);
    if a.auto() {
        Some(format!("The model it runs on, from those in your first message. Left out, it starts on {}, the main agent's.", main(plan)))
    } else if a.choose {
        Some(format!("The model it runs on: one of {}. Left out, bla spreads such units evenly over them.", a.models.join(", ")))
    } else {
        None
    }
}

/// bla's notes on a model: what it is for (`swarm::MODELS`), else the audit roster's note.
pub(super) fn note(m: &str) -> String {
    crate::plugins::swarm::MODELS
        .iter()
        .find(|(id, _)| *id == m)
        .map(|(_, n)| n.to_string())
        .or_else(|| blablador_models::audit::entry(m).map(|e| e.note.to_string()))
        .unwrap_or_else(|| "no notes".into())
}

/// The models a planner with no list may name, best known first: the main agent's, bla's aliases, the audit roster
/// (one a family, none it excludes), then whatever else the endpoint serves that can chat — on an endpoint with
/// aliases only aliases, since plain names there are mostly other routes to the same models. Only what is served,
/// when that is known.
fn auto_menu(plan: &Plan) -> Vec<String> {
    use blablador_models::audit::{excluded, family, Role, ROSTER};
    let mut out: Vec<String> = Vec::new();
    let mut families: Vec<String> = Vec::new();
    let aliased = plan.served.iter().any(|m| m.starts_with("alias-"));
    let named = std::iter::once(main(plan)).chain(crate::plugins::swarm::MODELS.iter().map(|(m, _)| m.to_string()));
    let served = plan.served.iter().filter(|m| !aliased || m.starts_with("alias-")).cloned();
    let rest = ROSTER.iter().filter(|e| e.role != Role::Excluded).map(|e| e.id.to_string()).chain(served);
    for (m, by_family) in named.map(|m| (m, false)).chain(rest.map(|m| (m, true))) {
        if out.contains(&m) || excluded(&m) || !blablador_models::is_chat_capable(&m) || !is_served(plan, &m) {
            continue;
        }
        let f = family(&m);
        if by_family && families.contains(&f) {
            continue;
        }
        families.push(f);
        out.push(m);
    }
    out.truncate(MENU_MAX);
    out
}

/// What the planner is told about its units' models at its first turn: nothing when they are given in a fixed order;
/// otherwise those it may pick from, each with bla's notes.
pub(super) fn menu(plan: &Plan) -> Option<String> {
    let a = planners_units(plan);
    if !a.open() {
        return None;
    }
    let (head, list) = if a.auto() {
        (
            format!("You may name the model of each unit you add (model). Left out, it starts on {}, the main agent's. What the endpoint serves, with bla's notes:", main(plan)),
            auto_menu(plan),
        )
    } else {
        let served = served_of(plan, &a.models);
        (
            "Name the model of each unit you add (model), from these alone; units you leave without one are spread evenly over them. bla's notes on each:".to_string(),
            if served.is_empty() { a.models.clone() } else { served },
        )
    };
    let lines: Vec<String> = list.iter().map(|m| format!("- {m}: {}", note(m))).collect();
    Some(format!("{head}\n{}", lines.join("\n")))
}

/// What is wrong with the main agent's picks (`team_start`'s `picks`: a unit's id, or `planner`, to a model): a pick is
/// for an agent whose list the recipe marks `choose`, and must be one of that list.
pub(super) fn pick_problems(plan: &Plan, picks: &BTreeMap<String, String>) -> Vec<String> {
    let mut out = Vec::new();
    for (id, m) in picks {
        let (a, who) = if id == PLANNER {
            if !plan.has_planner() {
                out.push("this team has no planner, so there is no planner to pick a model for".into());
                continue;
            }
            (planner_allowed(plan), "the planner".to_string())
        } else {
            match plan.unit(id) {
                None => {
                    out.push(format!("the recipe has no unit {id} to pick a model for"));
                    continue;
                }
                Some(u) if !u.recipe.is_empty() => {
                    out.push(format!("unit {id} is done by a sub-team running {}, whose recipe says which models it uses", u.recipe));
                    continue;
                }
                Some(u) => (allowed(plan, u), format!("unit {id}")),
            }
        };
        if a.auto() {
            out.push(format!("{who} has no list of models, so it starts on your model; a pick is only for a list the recipe marks choose"));
        } else if !a.choose {
            out.push(format!("{who} runs on {}, which is not a choice; a pick is only for a list the recipe marks choose", list_words(&a.models, false)));
        } else if !a.models.contains(m) {
            out.push(format!("{who} may run only on {}; {m} is not one of them", a.models.join(", ")));
        }
    }
    out
}

/// Records the main agent's picks, checked by [`pick_problems`]: a unit's as its `model`, the planner's in the plan.
pub(super) fn apply_picks(plan: &mut Plan, picks: &BTreeMap<String, String>) {
    for (id, m) in picks {
        if id == PLANNER {
            plan.planner_pick = Some(m.clone());
        } else if let Some(u) = plan.unit_mut(id) {
            u.model = Some(m.clone());
        }
    }
}

/// Which models the team will use, for the line the user is shown when it starts. `passed`: the list `team_start` was
/// given.
pub(super) fn start_words(plan: &Plan, passed: &[String]) -> String {
    let whole = match plan.models_from.as_str() {
        "" => format!("any model the endpoint serves, starting on {}", main(plan)),
        "recipe" => format!("the recipe's {}", list_words(&plan.models, plan.choose)),
        "team_start" => format!("{}, as you passed them", list_words(&plan.models, plan.choose)),
        _ => format!("{}, from the teamModels setting", list_words(&plan.models, plan.choose)),
    };
    let mut out = format!("Models: {whole}.");
    if !clean(passed).is_empty() && plan.models_from == "recipe" {
        out.push_str(" The recipe's own list wins over the one you passed.");
    }
    let own: Vec<String> = plan
        .units
        .iter()
        .filter(|u| u.recipe.is_empty())
        .filter_map(|u| {
            let a = allowed(plan, u);
            (Some(&a) != team(plan).as_ref() && !a.auto()).then(|| format!("{} on {}", u.id, list_words(&a.models, a.choose)))
        })
        .collect();
    if !own.is_empty() {
        out.push_str(&format!(" The recipe names its own for {}.", own.join("; ")));
    }
    let spread: Vec<&str> = plan
        .units
        .iter()
        .filter(|u| u.recipe.is_empty() && u.model.is_none())
        .filter(|u| {
            let a = allowed(plan, u);
            a.choose && !a.auto()
        })
        .map(|u| u.id.as_str())
        .collect();
    if !spread.is_empty() {
        let (verb, whose) = if spread.len() == 1 { ("is", "its") } else { ("are", "their") };
        out.push_str(&format!(" With no pick from you, {} {verb} spread evenly over {whose} list.", spread.join(", ")));
    }
    out
}

/// Which models the team's agents ran on, for its summary: the planner's, then each unit's that ran. None before any
/// ran.
pub(super) fn used_line(plan: &Plan) -> Option<String> {
    let mut parts = Vec::new();
    if !plan.planner_used.is_empty() {
        parts.push(format!("the planner on {}", plan.planner_used.join(", then ")));
    }
    for u in plan.units.iter().filter(|u| !u.used.is_empty()) {
        parts.push(format!("{} on {}", u.id, u.used.join(", then ")));
    }
    (!parts.is_empty()).then(|| format!("Models used: {}.", parts.join("; ")))
}

/// Adds `m` to a list of models used, once.
pub(super) fn record(used: &mut Vec<String>, m: &str) {
    if !used.iter().any(|u| u == m) {
        used.push(m.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{self, Exec, Job};
    use crate::team::plan::{refusals, Ask, PlannerRule, Spec};
    use crate::team::{StopCause, Team};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// Model names only one test uses: tests share one BLA_HOME, and with it the engine's pace file.
    fn fresh(prefix: &str, n: usize) -> Vec<String> {
        let tag = crate::util::random_hex(4);
        (0..n).map(|i| format!("{prefix}-{tag}-{i}")).collect()
    }

    fn unit(id: &str) -> Unit {
        Unit { id: id.into(), goal: format!("do {id}"), kind: "worker".into(), status: "pending".into(), check: "none".into(), ..Unit::default() }
    }

    /// A plan made from a team.json, as `new_plan` makes it: the spec copied, its units fixed.
    fn from_spec(json: &str) -> Plan {
        let spec: Spec = serde_json::from_str(json).unwrap();
        Plan { task: "t".into(), model: "main-model".into(), units: crate::recipe::fixed_units(&spec), spec: Some(spec), ..Plan::default() }
    }

    fn planners(model: &str) -> Unit {
        Unit { model: Some(model.into()), ..unit("p1") }
    }

    fn scratch(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("bla-models-{tag}-{}", crate::registry::new_id()));
        std::fs::create_dir_all(root.join("team")).unwrap();
        std::fs::create_dir_all(root.join("proj")).unwrap();
        root
    }

    fn team(root: &Path, mut plan: Plan) -> Team {
        plan.cwd = root.join("proj");
        let t = Team::new(&root.join("team"), plan);
        t.first_plan.store(true, Ordering::Relaxed);
        t
    }

    /// An Exec that runs no model: it writes down each model it is given, fails on those in `down`, and answers on the
    /// others.
    struct Tries {
        down: Vec<String>,
        tried: Mutex<Vec<String>>,
        settled: Mutex<Option<Option<(String, String)>>>,
    }

    impl Exec for Tries {
        fn attempt(&self, _: &Job, model: &str, _: Option<&str>, _: &AtomicBool) -> Result<(String, u64, u64), String> {
            self.tried.lock().unwrap().push(model.to_string());
            if self.down.iter().any(|d| d == model) { Err(format!("{model} refused: internal error")) } else { Ok(("handoff: done".into(), 1, 1)) }
        }
        fn settled(&self, _: &Job, result: Option<(String, String)>) -> Vec<Job> {
            *self.settled.lock().unwrap() = Some(result);
            Vec::new()
        }
        fn say(&self, _: &str) {}
    }

    fn run(job: Job, down: &[String]) -> (Vec<String>, Option<(String, String)>) {
        let exec = Tries { down: down.to_vec(), tried: Mutex::default(), settled: Mutex::default() };
        engine::run(vec![job], &engine::Limits { workers: 1, per_model: 2, stall: None, budget_requests: None }, &AtomicBool::new(false), &exec);
        let tried = exec.tried.lock().unwrap().clone();
        let settled = exec.settled.lock().unwrap().clone().expect("the job settled");
        (tried, settled)
    }

    /// The single `model` of older files still loads, as a one-item list; `models` and `choose` sit beside it, for
    /// roles, units and the planner, whose limit on its units' models is `unit_models`.
    #[test]
    fn an_old_model_loads_as_a_one_item_list() {
        let spec: Spec = serde_json::from_str(
            r#"{"roles": {"old": {"model": "alias-large"}, "new": {"models": ["a", "b"], "choose": true}},
                "units": [{"id": "u", "model": "c", "goal": "g"}, {"id": "v", "models": ["d", "e"], "goal": "g"}],
                "planner": {"models": ["p"], "unit_models": ["x", "y"], "unit_choose": true}}"#,
        )
        .unwrap();
        assert_eq!((spec.roles["old"].models.clone(), spec.roles["old"].choose), (names(&["alias-large"]), false));
        assert_eq!((spec.roles["new"].models.clone(), spec.roles["new"].choose), (names(&["a", "b"]), true));
        assert_eq!((spec.units[0].models.clone(), spec.units[1].models.clone()), (names(&["c"]), names(&["d", "e"])));
        let l = spec.planner.limits().unwrap();
        assert_eq!((l.models, l.choose, l.unit_models, l.unit_choose), (names(&["p"]), false, names(&["x", "y"]), true));
        // Written the new way, and read back from plan.json, it stays a list.
        let again: Spec = serde_json::from_str(&serde_json::to_string(&spec).unwrap()).unwrap();
        assert_eq!(again, spec);
        // Both at once is one field given twice; a misspelling is refused as before.
        assert!(serde_json::from_str::<Spec>(r#"{"roles": {"r": {"model": "a", "models": ["b"]}}}"#).is_err());
        assert!(serde_json::from_str::<Spec>(r#"{"units": [{"id": "u", "modells": ["a"]}]}"#).is_err());
        // A plan written before lists had them: a unit's `model` is still its pick.
        let old: Plan = serde_json::from_str(r#"{"task": "t", "model": "m", "units": [{"id": "a", "goal": "g", "model": "x"}]}"#).unwrap();
        let a = old.unit("a").unwrap();
        assert!(a.model.as_deref() == Some("x") && a.models.is_empty() && !a.choose && old.models.is_empty());
    }

    /// Its unit's list, else its role's, else (for a unit the planner made) the planner's `unit_models`, else the
    /// team's, else any served. The planner's own: `planner.models`, else the team's, else any.
    #[test]
    fn an_agents_models_are_its_units_else_its_roles_else_the_teams_else_any() {
        let mut plan = from_spec(
            r#"{"roles": {"coder": {"models": ["r1", "r2"]}, "plain": {}},
                "units": [{"id": "own", "role": "coder", "models": ["u1"], "goal": "g"},
                          {"id": "roled", "role": "coder", "goal": "g"},
                          {"id": "bare", "role": "plain", "goal": "g"}],
                "planner": {"models": ["p1"], "unit_models": ["w1", "w2"]}}"#,
        );
        plan.models = names(&["t1", "t2"]);
        let at = |plan: &Plan, id: &str| allowed(plan, plan.unit(id).unwrap()).models;
        assert_eq!(at(&plan, "own"), ["u1"], "the unit's own");
        assert_eq!(at(&plan, "roled"), ["r1", "r2"], "its role's");
        assert_eq!(at(&plan, "bare"), ["t1", "t2"], "a fixed unit without a list: the team's");
        assert_eq!(allowed(&plan, &unit("made")).models, ["w1", "w2"], "a unit the planner made: unit_models");
        assert_eq!(planner_allowed(&plan).models, ["p1"]);
        // Take each away in turn.
        plan.spec.as_mut().unwrap().planner = PlannerRule::Allowed(true);
        assert_eq!(allowed(&plan, &unit("made")).models, ["t1", "t2"]);
        assert_eq!(planner_allowed(&plan).models, ["t1", "t2"]);
        plan.models.clear();
        assert!(allowed(&plan, &unit("made")).auto() && planner_allowed(&plan).auto() && allowed(&plan, plan.unit("bare").unwrap()).auto());
        // Its reviewers run on the unit's models, as its worker does; with none written, on the main agent's first.
        assert_eq!(voter_models(&plan, plan.unit("own").unwrap()), ["u1"]);
        assert_eq!(voter_models(&plan, plan.unit("roled").unwrap()), ["r1", "r2"]);
        assert_eq!(voter_models(&plan, plan.unit("bare").unwrap())[0], main(&plan), "nothing written: the main agent's model first");
    }

    /// The team's list: the recipe's, else the one `team_start` was given, else the `teamModels` setting, else none.
    #[test]
    fn the_teams_list_is_the_recipes_else_team_starts_else_the_setting() {
        let mut r = crate::recipe::from_skill("---\nname: r\ndescription: d\nmetadata:\n  models: k, d\n  choose: yes\n---\nDo it.", "r").unwrap().unwrap();
        assert_eq!((r.models.clone(), r.choose), (names(&["k", "d"]), true));
        let (passed, setting) = (names(&[" s1 ", "s1", "", "s2"]), names(&["e1"]));
        assert_eq!(team_list(Some(&r), &passed, &setting), (names(&["k", "d"]), true, "recipe".into()), "the recipe's wins");
        r.models.clear();
        assert_eq!(team_list(Some(&r), &passed, &setting), (names(&["s1", "s2"]), false, "team_start".into()), "then team_start's, cleaned, in order");
        assert_eq!(team_list(None, &[], &setting), (names(&["e1"]), false, "teamModels".into()), "then the setting");
        assert_eq!(team_list(None, &[], &[]), (Vec::new(), false, String::new()), "then any served");
        // The start message says which applies, and when the main agent's list lost to the recipe's.
        let plan = Plan { model: "main-model".into(), models: names(&["k", "d"]), choose: true, models_from: "recipe".into(), ..Plan::default() };
        let said = start_words(&plan, &names(&["s1"]));
        assert!(said.contains("the recipe's a choice of models k, d") && said.contains("wins over the one you passed"), "{said}");
        assert!(start_words(&Plan { model: "main-model".into(), ..Plan::default() }, &[]).contains("any model the endpoint serves, starting on main-model"));
        // Written in SKILL.md: a choice needs a list, and says yes or no.
        for (meta, expect) in [("choose: yes", "says choose but lists no models"), ("models: a, b, a", "lists the model a twice"), ("models: a\n  choose: maybe", "yes or no")] {
            let why = crate::recipe::from_skill(&format!("---\nname: r\ndescription: d\nmetadata:\n  {meta}\n---\nDo it."), "r").unwrap().unwrap_err();
            assert!(why.contains(expect), "{meta}: {why}");
        }
        let why = crate::recipe::from_files("---\nname: r\ndescription: d\n---\nDo it.", Some(r#"{"roles": {"r": {"choose": true}}, "units": [{"id": "a", "goal": "g", "recipe": "review", "models": ["x"]}]}"#), "r").unwrap().unwrap_err();
        assert!(why.contains("role r says choose but lists no models") && why.contains("takes no role, type or models"), "{why}");
    }

    /// A list in order: the job is given the list (what is served of it) and nothing else, so the engine moves down it
    /// on errors and never outside it; nobody picks, and the planner is told nothing about models.
    #[test]
    fn a_fixed_order_is_never_left_and_nobody_picks() {
        let m = fresh("fixed", 4);
        let mut plan = from_spec(&format!(r#"{{"roles": {{"r": {{"models": ["{}", "{}", "{}"]}}}}, "units": [{{"id": "a", "role": "r", "goal": "g"}}]}}"#, m[0], m[1], m[2]));
        plan.served = vec![m[0].clone(), m[2].clone(), m[3].clone()];
        let a = plan.unit("a").unwrap().clone();
        let models = job_models(&plan, &a, "accept-edits", Some("type-model"));
        assert_eq!(models, [m[0].clone(), m[2].clone()], "in order, what is served of it; not the type's model, not m3");
        spread(&mut plan, "a");
        assert_eq!(plan.unit("a").unwrap().model, None, "nobody picks");
        // The engine: the first fails and is set aside, the next answers; the served model outside the list is never tried.
        let (tried, settled) = run(Job::new("a", "a", models.clone()), &[m[0].clone()]);
        assert_eq!(tried, [m[0].clone(), m[2].clone()]);
        assert_eq!(settled.map(|s| s.0), Some(m[2].clone()));
        let (tried, settled) = run(Job::new("a", "a", models), &m);
        assert_eq!(tried, [m[0].clone(), m[2].clone()], "every model of its list down: it gives up rather than leave the list");
        assert!(settled.is_none());
        // The planner's units, in a fixed order: no `model` to name, no menu, and a pick is refused.
        let mut plan = from_spec(r#"{"planner": {"unit_models": ["w1", "w2"]}}"#);
        assert!(pick_wording(&plan).is_none() && menu(&plan).is_none());
        let r = refusals(&plan, &Ask::Add(&[planners("w1")]), Path::new("."));
        assert!(r.iter().any(|x| x.contains("fixed order (w1, w2); leave model out")), "{r:?}");
        assert!(refusals(&plan, &Ask::Add(&[unit("p1")]), Path::new(".")).is_empty(), "without one it is added");
        plan.models = names(&["t1"]);
        assert_eq!(job_models(&plan, &unit("p1"), "accept-edits", None), ["w1", "w2"]);
    }

    /// A choice: the planner names a model of the list for its units, never another; the main agent picks for the
    /// planner and the recipe's units, only where the list is a choice; units nobody picked are spread evenly.
    #[test]
    fn a_choice_is_picked_from_the_list_or_spread_evenly() {
        let cwd = Path::new(".");
        let plan = from_spec(r#"{"planner": {"unit_models": ["k", "d"], "unit_choose": true}}"#);
        assert!(refusals(&plan, &Ask::Add(&[planners("d")]), cwd).is_empty(), "inside the list");
        let r = refusals(&plan, &Ask::Add(&[planners("q")]), cwd);
        assert!(r.iter().any(|x| x.contains("names model q; your units may run only on k, d")), "{r:?}");
        let r = refusals(&plan, &Ask::Split("x", &[planners("q")]), cwd);
        assert!(r.iter().any(|x| x.contains("may run only on k, d")), "a split's parts too: {r:?}");
        assert!(pick_wording(&plan).unwrap().contains("one of k, d"));
        let said = menu(&plan).unwrap();
        assert!(said.contains("from these alone") && said.contains("- k: no notes"), "{said}");
        let mut served = plan.clone();
        served.served = names(&["k"]);
        assert!(refusals(&served, &Ask::Add(&[planners("d")]), cwd).iter().any(|x| x.contains("does not serve now")));

        // The main agent's picks, checked before the team starts.
        let mut plan = from_spec(
            r#"{"roles": {"pick": {"models": ["k", "d", "g"], "choose": true}, "fixed": {"models": ["k", "d"]}},
                "units": [{"id": "a", "role": "pick", "goal": "g"}, {"id": "b", "role": "pick", "goal": "g"},
                          {"id": "c", "role": "pick", "goal": "g"}, {"id": "e", "role": "pick", "goal": "g"},
                          {"id": "f", "role": "fixed", "goal": "g"}, {"id": "s", "recipe": "review", "goal": "g"}],
                "planner": {"models": ["k", "d"], "choose": true}}"#,
        );
        let picks = |list: &[(&str, &str)]| -> BTreeMap<String, String> { list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let wrong = pick_problems(&plan, &picks(&[("a", "q"), ("f", "k"), ("ghost", "k"), ("s", "k")]));
        let wrong = wrong.join("\n");
        for expect in ["unit a may run only on k, d, g; q is not one of them", "unit f runs on models k, d in that order, which is not a choice", "no unit ghost", "done by a sub-team"] {
            assert!(wrong.contains(expect), "{expect}:\n{wrong}");
        }
        let fine = picks(&[("a", "g"), ("planner", "d")]);
        assert!(pick_problems(&plan, &fine).is_empty());
        apply_picks(&mut plan, &fine);
        assert_eq!(plan.unit("a").unwrap().model.as_deref(), Some("g"));
        assert_eq!(planner_model(&plan, Some("type-model"), &BTreeSet::new()), "d", "the planner runs on its pick");
        // Nobody picked b, c, e: spread evenly, a's pick counted.
        for id in ["b", "c", "e"] {
            spread(&mut plan, id);
        }
        let on: Vec<&str> = ["a", "b", "c", "e"].iter().map(|id| plan.unit(id).unwrap().model.as_deref().unwrap()).collect();
        assert_eq!(on, ["g", "k", "d", "k"], "one each before any gets a second");
        // Its job starts on its model, then the least busy of the rest — never outside the list.
        let b = plan.unit("b").unwrap().clone();
        let jobs = job_models(&plan, &b, "accept-edits", None);
        assert_eq!(jobs[0], "k");
        let mut sorted = jobs.clone();
        sorted.sort();
        assert_eq!(sorted, ["d", "g", "k"]);
        // A team with no planner: nothing to pick for it.
        let mut strict = plan.clone();
        strict.spec.as_mut().unwrap().planner = PlannerRule::Allowed(false);
        assert!(pick_problems(&strict, &picks(&[("planner", "k")]))[0].contains("no planner"));
    }

    /// Nothing written: a unit nobody picks starts on the main agent's model, then the usual fallbacks; the planner may
    /// name any model the endpoint serves (bla's notes beside each), but none bla never gives a team's work.
    #[test]
    fn with_no_list_a_unit_starts_on_the_main_model_then_the_usual_fallbacks() {
        let mut plan = Plan { task: "t".into(), model: "main-model".into(), ..Plan::default() };
        let models = job_models(&plan, &unit("u"), "accept-edits", None);
        assert_eq!(models, crate::plugins::swarm::models_for("u", "accept-edits", Some("main-model")));
        assert_eq!(models[0], "main-model");
        assert_eq!(job_models(&plan, &planners("alias-huge"), "accept-edits", None)[0], "alias-huge", "a pick first");
        assert_eq!(job_models(&plan, &unit("u"), "accept-edits", Some("alias-code"))[0], "alias-code", "an agent type's model, as before");
        assert_eq!(planner_model(&plan, None, &BTreeSet::new()), "main-model");
        let cwd = Path::new(".");
        assert!(refusals(&plan, &Ask::Add(&[planners("alias-kimi-k31-pro")]), cwd).is_empty());
        assert!(refusals(&plan, &Ask::Add(&[planners("alias-fast")]), cwd).iter().any(|x| x.contains("never gives a team's work: loops")));
        plan.served = names(&["main-model", "alias-code", "alias-kimi-k31-pro", "alias-fast", "alias-qwen38-27b", "alias-qwen3.8-27b"]);
        assert!(refusals(&plan, &Ask::Add(&[planners("alias-huge")]), cwd).iter().any(|x| x.contains("does not serve")));
        let said = menu(&plan).unwrap();
        assert!(said.contains("starts on main-model") && said.contains("- alias-code: writing and fixing code") && said.contains("- alias-kimi-k31-pro: Kimi"), "{said}");
        assert!(!said.contains("alias-fast") && !said.contains("alias-huge"), "never excluded, only served: {said}");
        assert_eq!(said.matches("qwen").count(), 1, "one route a family: {said}");
        assert!(pick_wording(&plan).unwrap().contains("starts on main-model"));
    }

    /// None of a unit's models served: it gives up at once, before its worker starts, saying so, and `on_fail` applies.
    #[test]
    fn a_unit_none_of_whose_models_is_served_gives_up_saying_so() {
        let root = scratch("unserved");
        let mut plan = from_spec(r#"{"units": [{"id": "u", "models": ["gone-1", "gone-2"], "check": "none", "goal": "g"}], "planner": false, "on_fail": "stop"}"#);
        plan.served = names(&["other"]);
        let t = team(&root, plan);
        let jobs = t.take_ready();
        assert_eq!(jobs[0].models, ["gone-1", "gone-2"], "the list as written, for the attempt to end it");
        engine::run(jobs, &engine::Limits { workers: 1, per_model: 2, stall: None, budget_requests: None }, &AtomicBool::new(false), &t);
        let u = t.plan.lock().unwrap().unit("u").cloned().unwrap();
        assert_eq!(u.status, "gave up", "{u:?}");
        assert!(u.error.contains("the endpoint serves none of its models (gone-1, gone-2)"), "{}", u.error);
        assert!(u.agents.is_empty() && u.used.is_empty(), "no worker started");
        assert!(t.stop.load(Ordering::Relaxed) && t.cause() == StopCause::OnFail, "on_fail: stop");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A team that ran says which models: in every summary, the planner's or bla's, and in the ledger.
    #[test]
    fn the_summary_and_the_ledger_say_which_models_ran() {
        let root = scratch("used");
        let mut plan = from_spec(r#"{"units": [{"id": "a", "goal": "g"}, {"id": "b", "goal": "g"}], "planner": false}"#);
        plan.planner_used = names(&["p"]);
        plan.units[0].used = names(&["k", "d"]);
        plan.units[0].status = "done".into();
        let line = used_line(&plan).unwrap();
        assert_eq!(line, "Models used: the planner on p; a on k, then d.");
        assert!(crate::team::summary_extras(&plan, &BTreeMap::new(), None).ends_with(&line));
        assert!(crate::team::plan_text(&plan).contains("[on k, d]"), "{}", crate::team::plan_text(&plan));
        assert_eq!(used_line(&Plan::default()), None, "nothing ran: nothing said");
        let t = team(&root, plan);
        let records = crate::team::ledger::records(&t, "Every unit ended.");
        assert_eq!(records.iter().map(|r| r.models.clone()).collect::<Vec<_>>(), [names(&["k", "d"]), Vec::new()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The models of an agent the team starts that is not a unit's or the planner's (a merge's resolver): the team's
    /// list when it has one, the main agent's otherwise. The planner moves down its list past models set aside.
    #[test]
    fn other_agents_keep_to_the_teams_list() {
        let mut plan = Plan { model: "main-model".into(), models: names(&["t1", "t2"]), served: names(&["t2"]), ..Plan::default() };
        assert_eq!(team_model(&plan), "t2");
        assert_eq!(planner_model(&plan, Some("type-model"), &BTreeSet::new()), "t2", "a list wins over the planner type's model");
        plan.served.clear();
        let aside: BTreeSet<String> = ["t1".to_string()].into();
        assert_eq!(planner_model(&plan, None, &aside), "t2");
        let both: BTreeSet<String> = ["t1".to_string(), "t2".to_string()].into();
        assert_eq!(planner_model(&plan, None, &both), "t1", "never outside its list");
        plan.models.clear();
        assert_eq!(team_model(&plan), "main-model");
    }
}
