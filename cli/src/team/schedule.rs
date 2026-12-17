//! Which units run and how they settle. The team decides when a unit is ready ([`ready`], a plain function of the
//! plan), marks it `queued` under the plan lock and hands it to the engine with nothing to wait for, so no unit is
//! handed out twice. The engine runs attempts; this file says what an attempt is, what accepts it — first of its race
//! group, under one lock — and what a unit that gives up does to its team (`on_fail`).

use super::{git, save, OnFail, Plan, StopCause, Team, Unit, RUN_TIMEOUT};
use crate::engine::{self, Exec, Job};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A unit that says nothing for this long is stopped and tried again.
pub(super) const STALL: Duration = Duration::from_secs(20 * 60);
/// Tries per unit before two other models get a go at once.
const TRIES: u32 = 3;

// ---------------------------------------------------------------------------------------------------------------
// The ready function.

/// What the scheduler knows besides the plan.
#[derive(Clone, Debug, Default)]
pub(super) struct Moment {
    /// A planner turn is running, or waiting to run: it may change the plan.
    pub planner_turn: bool,
    /// The planner's first turn has ended (always, for a team without one).
    pub first_plan: bool,
    /// Units that gave up and whose planner turn has not ended: what waits for them is held, not dropped.
    pub held: BTreeSet<String>,
    /// The budget is running out: no unit but a `last` one starts, and those not started are dropped.
    pub wrapping: bool,
    /// The team is stopping: nothing starts.
    pub stopping: bool,
}

/// What the ready function decided.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Ready {
    /// Units to mark `queued` and hand to the engine.
    pub start: Vec<String>,
    /// Units to drop, and why.
    pub drop: Vec<(String, String)>,
}

enum Dep {
    Done,
    Waiting,
    Failed(String),
}

fn unit_dep(u: &Unit, held: &BTreeSet<String>) -> Dep {
    match u.status.as_str() {
        "done" => Dep::Done,
        "gave up" if held.contains(&u.id) => Dep::Waiting,
        "gave up" => Dep::Failed(format!("{} gave up", u.id)),
        "dropped" => Dep::Failed(format!("{} was dropped", u.id)),
        "partial" => Dep::Failed(format!("{} handed off unfinished when the budget ran out", u.id)),
        _ => Dep::Waiting,
    }
}

/// Where a unit or race group named in `after` (or a part of a split unit) stands. A race group is done when one of its
/// units passed, and failed when all ended without one passing.
fn dep(plan: &Plan, name: &str, held: &BTreeSet<String>) -> Dep {
    if let Some(u) = plan.unit(name) {
        return unit_dep(u, held);
    }
    let members = plan.members(name);
    if members.is_empty() {
        return Dep::Failed(format!("{name} is not in the plan"));
    }
    if members.iter().any(|u| u.status == "done") {
        return Dep::Done;
    }
    if members.iter().any(|u| matches!(unit_dep(u, held), Dep::Waiting)) {
        return Dep::Waiting;
    }
    Dep::Failed(format!("every unit of the race {name} ended without passing"))
}

/// Whether `u` could start now as far as the plan goes: not started, everything it waits for done, and — a `last` one —
/// every other unit ended. What a team-unit's share of the slots is counted against (`nest`).
pub(super) fn may_start(plan: &Plan, u: &Unit) -> bool {
    u.open() && u.after.iter().all(|d| matches!(dep(plan, d, &BTreeSet::new()), Dep::Done)) && (!u.last || plan.units.iter().filter(|x| !x.last).all(Unit::ended))
}

/// Which units start now and which are dropped. A unit starts when everything it waits for is done, the planner's
/// first turn has ended, and it is not wrap-up time. A `last` unit also waits until every other unit has ended and no
/// planner turn is running or due. A unit is dropped when something it waits for gave up (and no planner turn for it
/// is due), was dropped, or handed off unfinished; and, when nothing is running and nothing can change, when what it
/// waits for can never finish. A split unit is dropped when one of its parts ends without passing. Nothing here gives
/// up, so nothing here triggers `on_fail`.
pub(super) fn ready(plan: &Plan, m: &Moment) -> Ready {
    let mut out = Ready::default();
    if m.stopping {
        return out;
    }
    let mut p = plan.clone();
    let drop = |p: &mut Plan, out: &mut Ready, id: String, why: String| {
        if let Some(u) = p.unit_mut(&id) {
            u.status = "dropped".into();
            u.error = why.clone();
        }
        out.drop.push((id, why));
    };
    loop {
        // Drops cascade: one drop can fail what waits for it.
        loop {
            let mut found = None;
            for u in p.units.iter().filter(|u| u.open() || u.status == "split") {
                // A team-unit runs on its own budget, set aside for it: a wrap-up does not drop it.
                if m.wrapping && !u.last && u.recipe.is_empty() && u.open() {
                    found = Some((u.id.clone(), "the budget ran out before it started".to_string()));
                    break;
                }
                if let Some(why) = u.waits_on().iter().find_map(|d| match dep(&p, d, &m.held) {
                    Dep::Failed(why) => Some(if u.status == "split" { format!("its part {why}") } else { format!("it waited for {d}: {why}") }),
                    _ => None,
                }) {
                    found = Some((u.id.clone(), why));
                    break;
                }
            }
            match found {
                Some((id, why)) => drop(&mut p, &mut out, id, why),
                None => break,
            }
        }
        if !m.first_plan {
            return out;
        }
        let rest_ended = p.units.iter().filter(|u| !u.last).all(Unit::ended);
        let quiet = !m.planner_turn && m.held.is_empty();
        out.start = p
            .units
            .iter()
            .filter(|u| u.open() && u.after.iter().all(|d| matches!(dep(&p, d, &m.held), Dep::Done)))
            .filter(|u| if u.last { rest_ended && quiet } else { !m.wrapping || !u.recipe.is_empty() })
            .map(|u| u.id.clone())
            .collect();
        let idle = quiet && !p.units.iter().any(|u| matches!(u.status.as_str(), "queued" | "running"));
        if !out.start.is_empty() || !idle {
            return out;
        }
        // Nothing runs and nothing can change, yet units wait: for each other, or for a unit that waits in turn. They
        // never start. (`last` units wait for the rest to end first.)
        let stuck: Vec<(String, String)> = p
            .units
            .iter()
            .filter(|u| u.open() && (!u.last || rest_ended))
            .map(|u| {
                let on = u.after.iter().find(|d| !matches!(dep(&p, d, &m.held), Dep::Done)).cloned().unwrap_or_default();
                (u.id.clone(), format!("it waited for {on}, which could never finish"))
            })
            .collect();
        if stuck.is_empty() {
            return out;
        }
        for (id, why) in stuck {
            drop(&mut p, &mut out, id, why);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Give-ups, holds and `on_fail`.

/// Units held while the planner's turn for them runs: released on every path, the turn skipped or failed included.
pub(super) struct Hold<'a> {
    team: &'a Team,
    ids: Vec<String>,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        {
            let mut held = self.team.held.lock().unwrap();
            for id in &self.ids {
                held.remove(id);
            }
        }
        self.team.notify();
    }
}

/// A unit (or a whole race group) that gave up, and what its team does about it.
pub(super) struct GaveUp<'a> {
    label: String,
    then: Then,
    _hold: Option<Hold<'a>>,
}

enum Then {
    /// A race goes on, the team is already stopping, or `on_fail: continue`: what waits for it is dropped.
    Nothing,
    Stop,
    AskPlanner,
}

impl Team {
    pub(super) fn hold(&self, ids: &[String]) -> Hold<'_> {
        self.held.lock().unwrap().extend(ids.iter().cloned());
        Hold { team: self, ids: ids.to_vec() }
    }

    /// Marks `id` as given up (with `why`, unless it already has a reason) and works out what its team does: the
    /// planner's turn is held for before the mark, so what waits for it is never dropped in between.
    pub(super) fn give_up(&self, id: &str, why: Option<&str>) -> GaveUp<'_> {
        let (members, on_fail, planner) = {
            let p = self.plan.lock().unwrap();
            let group = p.unit(id).and_then(|u| u.group().map(String::from));
            let members: Vec<(String, String)> = match &group {
                Some(g) => p.members(g).iter().map(|m| (m.id.clone(), if m.id == id { why.unwrap_or(m.error.as_str()).to_string() } else { m.error.clone() })).collect(),
                None => vec![(id.to_string(), why.map(String::from).unwrap_or_else(|| p.unit(id).map(|u| u.error.clone()).unwrap_or_default()))],
            };
            (members, p.on_fail(), p.has_planner())
        };
        // Held before the mark, when the planner may be asked, so what waits for it is never dropped in between; let go
        // below if it is not asked after all.
        let ids: Vec<String> = members.iter().map(|(m, _)| m.clone()).collect();
        let mut hold = (matches!(on_fail, OnFail::Planner) && planner).then(|| self.hold(&ids));
        // The mark and whether its race goes on, under one lock: two members giving up at once each saw the other still
        // running, so neither applied on_fail and the race ended with nothing done about it.
        let (reason, others_open) = self.with_plan(|p| {
            let group = p.unit(id).and_then(|u| u.group().map(String::from));
            let u = p.unit_mut(id)?;
            u.status = "gave up".into();
            if let Some(w) = why.filter(|w| !w.is_empty()) {
                u.error = w.to_string();
            } else if u.error.is_empty() {
                u.error = "every try failed its check".into();
            }
            let reason = u.error.clone();
            let others_open = group.is_some() && p.members(group.as_deref().unwrap_or_default()).iter().any(|m| m.id != id && !m.ended());
            Some((reason, others_open))
        })
        .map_or((None, false), |(r, o)| (Some(r), o));
        let ending = self.stop.load(Ordering::Relaxed) || self.wrapping.load(Ordering::Relaxed);
        let then = if others_open || ending {
            Then::Nothing
        } else {
            match on_fail {
                OnFail::Continue => Then::Nothing,
                OnFail::Planner if planner => Then::AskPlanner,
                _ => Then::Stop,
            }
        };
        if !matches!(then, Then::AskPlanner) {
            hold = None;
        }
        let reason = reason.unwrap_or_default();
        self.post(&self.with_planner(&[]), &format!("{id} gave up. {}", crate::util::clip(&reason, 600)));
        let label = if members.len() > 1 {
            let each: Vec<String> = members.iter().map(|(m, e)| format!("{m} ({})", crate::util::clip(if m == id { &reason } else { e }, 300))).collect();
            format!("every unit of its race gave up: {}", each.join("; "))
        } else {
            format!("{id} gave up: {}", crate::util::clip(&reason, 600))
        };
        self.notify();
        GaveUp { label, then, _hold: hold }
    }

    /// Does what the recipe's `on_fail` says for a give-up: stop the team, or ask the planner (holding what waits for it
    /// meanwhile). With `continue` there is nothing to do here: the ready function drops what waits for it.
    pub(super) fn on_fail(&self, g: GaveUp) {
        match g.then {
            Then::Nothing => {}
            Then::Stop => {
                *self.failed_on.lock().unwrap() = g.label;
                self.stop_with(StopCause::OnFail);
            }
            Then::AskPlanner => {
                self.wake_planner(&format!(
                    "A unit gave up after every try: {}\nSplit it into smaller units with team_split, or drop it with team_drop. What waits for it \
                     is held until you finish this turn, then dropped if it still gave up.",
                    g.label
                ));
            }
        }
    }

    /// Runs the own check of every split unit whose parts are all done, once, under the merge lock: it passes and the
    /// unit is done, or it fails and the unit gave up (the merged parts stay merged) and `on_fail` applies.
    pub(super) fn verify_splits(&self) {
        loop {
            let due: Vec<String> = {
                let p = self.plan.lock().unwrap();
                p.units
                    .iter()
                    .filter(|u| u.status == "split" && !u.parts.is_empty() && u.parts.iter().all(|x| p.unit(x).is_some_and(|x| x.status == "done")))
                    .map(|u| u.id.clone())
                    .collect()
            };
            if due.is_empty() {
                return;
            }
            let mut progressed = false;
            for id in due {
                progressed |= self.verify_split(&id);
            }
            if !progressed {
                return;
            }
        }
    }

    fn verify_split(&self, id: &str) -> bool {
        let gave_up = {
            let _one_at_a_time = self.merging.lock().unwrap();
            let (unit, answer) = {
                let p = self.plan.lock().unwrap();
                let Some(u) = p.unit(id).cloned() else { return false };
                if u.status != "split" || !u.parts.iter().all(|x| p.unit(x).is_some_and(|x| x.status == "done")) {
                    return false;
                }
                let answer: Vec<String> = u.parts.iter().filter_map(|x| p.unit(x)).map(|x| format!("{} handed off:\n{}", x.id, x.handoff.trim())).collect();
                (u, answer.join("\n\n"))
            };
            if let Some(winner) = self.race_won_by(&unit) {
                self.with_plan(|p| {
                    if let Some(u) = p.unit_mut(id) {
                        u.status = "dropped".into();
                        u.error = format!("{winner} won its race first");
                    }
                });
                self.notify();
                return true;
            }
            let base = match self.integration() {
                Ok(b) => b.unwrap_or_else(|| self.cwd.clone()),
                // The team stops, saying why (`fail`).
                Err(_) => return false,
            };
            let result = self.run_check(&unit, &answer, &base);
            let what = if unit.check.trim().is_empty() { "review" } else { unit.check.trim() };
            match &result {
                Ok(t) => {
                    self.with_plan(|p| {
                        if let Some(u) = p.unit_mut(id) {
                            u.handoff = answer.clone();
                        }
                    });
                    self.win(id);
                    self.save_handoff(id, &answer);
                    self.post(&self.with_planner(&[]), &format!("check of {id} ({}) after its parts passed: {}", crate::util::clip(what, 80), crate::util::clip(t, 300)));
                }
                Err(e) => self.post(&self.with_planner(&[]), &format!("check of {id} ({}) after its parts failed: {}", crate::util::clip(what, 80), crate::util::clip(e, 600))),
            }
            result.err()
        };
        if let Some(e) = gave_up {
            let g = self.give_up(id, Some(&format!("its parts are done, but its own check failed: {}", crate::util::clip(&e, 1500))));
            self.on_fail(g);
        }
        self.notify();
        true
    }

    /// The unit of `unit`'s race group that already passed, if one did.
    fn race_won_by(&self, unit: &Unit) -> Option<String> {
        let group = unit.group()?;
        self.plan.lock().unwrap().members(group).iter().find(|m| m.status == "done" && m.id != unit.id).map(|m| m.id.clone())
    }

    /// `id` passed: done, and — first of its race group — every other unit of the group is dropped and stopped. Called
    /// under the merge lock, so two units that pass together cannot both win.
    fn win(&self, id: &str) {
        let losers: Vec<String> = self.with_plan(|p| {
            if let Some(u) = p.unit_mut(id) {
                u.status = "done".into();
            }
            let Some(group) = p.unit(id).and_then(|u| u.group().map(String::from)) else { return Vec::new() };
            let mut losers = Vec::new();
            for u in p.units.iter_mut().filter(|u| u.id != id && u.group() == Some(group.as_str()) && !u.ended()) {
                u.status = "dropped".into();
                u.error = format!("{id} won its race first");
                losers.push(u.id.clone());
            }
            losers
        });
        if losers.is_empty() {
            return;
        }
        for ((unit, _), flag) in self.stops.lock().unwrap().iter() {
            if losers.contains(unit) {
                flag.store(true, Ordering::Relaxed);
            }
        }
        self.post(&self.with_planner(&[]), &format!("{id} passed first; {} stopped.", losers.join(", ")));
        self.notify();
    }

    /// Accepts a unit whose check passed: first of its race group, merged into the team's branch, done — decided under
    /// one lock for every kind of unit, read-only ones included. `WITHDRAWN` when another attempt or another unit of its
    /// race got there first, or the unit ended meanwhile (a wrap-up, a drop).
    pub(super) fn accept(&self, unit: &Unit, folder: &Path) -> Result<(), String> {
        let _one_at_a_time = self.merging.lock().unwrap();
        if self.plan.lock().unwrap().unit(&unit.id).is_none_or(|u| u.ended() || u.status == "split") {
            return Err(engine::WITHDRAWN.into());
        }
        if let Some(winner) = self.race_won_by(unit) {
            self.with_plan(|p| {
                if let Some(u) = p.unit_mut(&unit.id) {
                    u.status = "dropped".into();
                    u.error = format!("{winner} won its race first");
                }
            });
            return Err(engine::WITHDRAWN.into());
        }
        self.merge_locked(unit, folder)?;
        self.win(&unit.id);
        Ok(())
    }

    /// An attempt's worktree whose work is not merged — it lost a race, or handed off unfinished: its work is committed
    /// to its branch, which is kept and listed, and the folder is removed (build output there can take gigabytes). One
    /// that changed nothing goes with its branch.
    pub(super) fn shelve(&self, id: &str, folder: &Path, why: &str) {
        if !folder.starts_with(self.dir.join("worktrees")) || !folder.is_dir() {
            return;
        }
        // Any git failure keeps the folder as it is, listed: never removed, nor its branch deleted, on a failure read as
        // "nothing to keep".
        let keep = |what: &str, e: String| {
            self.shelved.lock().unwrap().push(format!("{} ({id}: {why}; its work could not be {what}: {})", folder.display(), crate::util::clip(e.trim(), 160)));
        };
        if let Err(e) = git(folder, &["add", "-A"]) {
            return keep("staged", e);
        }
        let staged = match git(folder, &["diff", "--cached", "--name-only"]) {
            Ok(o) => !o.trim().is_empty(),
            Err(e) => return keep("read", e),
        };
        if staged {
            if let Err(e) = git(folder, &["commit", "-q", "-m", &format!("{id}: {why} (not merged)")]) {
                return keep("committed", e);
            }
        }
        let branch = match git(folder, &["rev-parse", "--abbrev-ref", "HEAD"]) {
            Ok(b) => b.trim().to_string(),
            Err(e) => return keep("read", e),
        };
        let team_branch = self.plan.lock().unwrap().branch.clone();
        let changed = match git(folder, &["rev-list", "--count", &format!("{team_branch}..HEAD")]) {
            Ok(o) => o.trim() != "0",
            Err(e) => return keep("read", e),
        };
        if git(&self.cwd, &["worktree", "remove", "--force", &folder.to_string_lossy()]).is_err() {
            return;
        }
        if changed {
            self.shelved.lock().unwrap().push(format!("the branch {branch} ({id}: {why})"));
        } else if branch.starts_with(&format!("{team_branch}-")) {
            let _ = git(&self.cwd, &["branch", "-D", &branch]);
        }
    }

    /// Ends `id` as partial: it handed off at a wrap-up. Its check is not run and nothing of it is merged; its work stays
    /// on its branch and its handoff goes to the `last` units.
    pub(super) fn end_partial(&self, id: &str, answer: &str, folder: Option<&Path>) {
        let handoff = self.with_plan(|p| {
            let u = p.unit_mut(id)?;
            u.status = "partial".into();
            if !answer.trim().is_empty() {
                u.handoff = answer.to_string();
            }
            u.error = "the budget ran out while it ran; it handed off unfinished".into();
            Some(u.handoff.clone())
        });
        if let Some(h) = handoff.filter(|h| !h.trim().is_empty()) {
            self.save_handoff(id, &h);
        }
        if let Some(f) = folder {
            self.shelve(id, f, "handed off unfinished");
        }
        self.notify();
    }

    /// What became of a unit while its attempt ran, once the attempt is over. `Some(WITHDRAWN)` when it ended meanwhile
    /// — then the engine never tries it again — or when it handed off now that it was told to: at a wrap-up it ends as
    /// partial; at its cap it gave up, and its handoff says how far it got.
    pub(super) fn after_run(&self, id: &str, answer: &str, folder: &Path) -> Option<String> {
        let (status, last, team_unit) = self.plan.lock().unwrap().unit(id).map(|u| (u.status.clone(), u.last, !u.recipe.is_empty()))?;
        let said = !answer.trim().is_empty();
        let at_cap = self.capped.lock().unwrap().contains_key(id) || (said && self.notices.lock().unwrap().get(id).is_some_and(|n| n.1 == super::Notice::Cap));
        match status.as_str() {
            "done" => {}
            "dropped" => {
                let why = self.plan.lock().unwrap().unit(id).map(|u| u.error.clone()).unwrap_or_default();
                self.shelve(id, folder, &crate::util::clip(&why, 60));
            }
            "partial" => self.end_partial(id, answer, Some(folder)),
            "gave up" => {}
            // A sub-team that ends during its parent's wrap-up ran on its own budget: its check and merge run as ever.
            _ if said && self.wrapping.load(Ordering::Relaxed) && !last && !team_unit => self.end_partial(id, answer, Some(folder)),
            // At its cap, having handed off: its check runs on what it did, as for any unit, and only if that fails does it
            // give up (no further try starts: `attempt` sees the cap). A unit that finished its work as the cap came must
            // not be thrown away unchecked.
            _ if at_cap && said => {
                self.capped.lock().unwrap().insert(id.to_string(), answer.to_string());
                return None;
            }
            // At its cap with nothing handed off: it gives up when the engine settles it (`settled`).
            _ if at_cap => {
                self.capped.lock().unwrap().entry(id.to_string()).or_default();
            }
            _ => return None,
        }
        Some(engine::WITHDRAWN.into())
    }

    /// The engine's job for a unit, with nothing to wait for: the team decided it is ready. Its models are its allowed
    /// ones (`models::job_models`), all the engine may move it between; a sub-team's unit keeps the models it had.
    /// Units in a race group never widen; only a unit that reads may be raced by a spare model.
    pub(super) fn job_for(&self, plan: &Plan, u: &Unit) -> Job {
        // A team-unit: a sub-team, not a model, does it (`nest`). A model name of its own, so no real model is ever set
        // aside for it; one try, never widened, never raced. Kept apart from how a unit's models are chosen below.
        if !u.recipe.is_empty() {
            let mut job = Job::new(u.id.clone(), crate::util::clip(&u.goal, 60).to_string(), vec![super::nest::team_model(&u.id)]);
            job.tries = 1;
            job.widen = false;
            job.race = false;
            return job;
        }
        let kind = crate::agent_type::find_here(&u.kind, &self.cwd);
        let mode = kind.as_ref().map(|k| k.mode.clone()).unwrap_or_default();
        let type_model = kind.as_ref().and_then(|k| k.model.clone());
        let models = if u.recipe.is_empty() {
            super::models::job_models(plan, u, &mode, type_model.as_deref())
        } else {
            let asked = u.model.clone().or(type_model).or_else(|| Some(plan.model.clone()).filter(|m| !m.is_empty()));
            crate::plugins::swarm::models_for(&u.id, &mode, asked.as_deref())
        };
        let read_only = matches!(mode.as_str(), "careful" | "plan");
        let mut job = Job::new(u.id.clone(), crate::util::clip(&u.goal, 60).to_string(), models);
        job.tries = TRIES;
        job.widen = u.group().is_none();
        // Two attempts at an editing unit would each edit; only a unit that reads may be raced.
        job.race = read_only;
        job
    }

    /// Runs the ready function under the plan lock and applies it: what is ready is marked `queued` and returned as jobs,
    /// what can no longer run is dropped. Two callers at once never get the same unit.
    pub(super) fn take_ready(&self) -> Vec<Job> {
        let moment = self.moment();
        let mut plan = self.plan.lock().unwrap();
        let r = ready(&plan, &moment);
        if r.start.is_empty() && r.drop.is_empty() {
            return Vec::new();
        }
        for (id, why) in &r.drop {
            if let Some(u) = plan.unit_mut(id) {
                u.status = "dropped".into();
                u.error = why.clone();
            }
        }
        let mut jobs = Vec::new();
        for id in &r.start {
            if let Some(u) = plan.unit_mut(id) {
                u.status = "queued".into();
            }
            // A unit nobody picked a model for, whose models are a choice, gets the least used of them.
            super::models::spread(&mut plan, id);
            if let Some(u) = plan.unit(id) {
                jobs.push(self.job_for(&plan, u));
            }
        }
        let _ = save(&self.dir, &plan);
        drop(plan);
        for (id, why) in &r.drop {
            self.say_line(&format!("  dropped {id}: {why}"));
        }
        jobs
    }
}

impl Exec for Team {
    fn attempt(&self, job: &Job, model: &str, carry: Option<&str>, stop: &AtomicBool) -> Result<(String, u64, u64), String> {
        let Some(unit) = self.plan.lock().unwrap().unit(&job.key).cloned() else { return Err(engine::WITHDRAWN.into()) };
        // Ended while it waited (dropped at a wrap-up, lost its race): no try starts.
        if unit.ended() || unit.status == "split" {
            return Err(engine::WITHDRAWN.into());
        }
        // It reached its cap between tries: no other try, it gives up.
        let at_cap = self.notices.lock().unwrap().get(&unit.id).is_some_and(|n| n.1 == super::Notice::Cap) || self.capped.lock().unwrap().contains_key(&unit.id);
        if at_cap {
            self.capped.lock().unwrap().entry(unit.id.clone()).or_default();
            return Err(engine::WITHDRAWN.into());
        }
        // A wrap-up began between its tries: it ends as partial, and no retry starts. Not a team-unit: its sub-team runs on
        // its own budget, set aside for it, and `budget_for` says whether it still can.
        if self.wrapping.load(Ordering::Relaxed) && !unit.last && unit.recipe.is_empty() {
            if unit.status == "running" {
                self.end_partial(&unit.id, "", None);
            } else {
                self.with_plan(|p| {
                    if let Some(u) = p.unit_mut(&unit.id) {
                        u.status = "dropped".into();
                        u.error = "the budget ran out before it started".into();
                    }
                });
            }
            return Err(engine::WITHDRAWN.into());
        }
        // None of its models served: it ends now, saying so, and `on_fail` applies.
        let unserved = super::models::unserved(&self.plan.lock().unwrap(), &unit);
        if let Some(why) = unserved {
            return Err(self.end_now(&unit.id, &why));
        }
        // A unit only a vote can accept, with nobody to vote: it ends now, before its worker spends anything.
        if let Some(why) = self.no_voters(&unit) {
            return Err(self.end_now(&unit.id, &why));
        }
        // A team-unit: its sub-team does it.
        if !unit.recipe.is_empty() {
            return self.sub_attempt(&unit, model, stop);
        }
        // What fails here is the unit's, not the model's: it ends now, saying why (`end_now`), and no model is set aside
        // for it — an error returned as the attempt's would have been taken for the model failing.
        let Some(kind) = crate::agent_type::find_here(&unit.kind, &self.cwd) else {
            return Err(self.end_now(&unit.id, &format!("there is no agent type {} here (/agents lists them)", unit.kind)));
        };
        let kind = crate::agent_type::for_unit(kind, unit.independent, self.plan.lock().unwrap().from_package);
        let read_only = matches!(kind.mode.as_str(), "careful" | "plan");
        let folder = match self.folder_for(&unit, read_only) {
            Ok(f) => f,
            Err(e) => return Err(self.end_now(&unit.id, &e)),
        };
        let key = (unit.id.clone(), model.to_string());
        self.folders.lock().unwrap().insert(key.clone(), folder.clone());
        let prompt = self.unit_prompt(&unit, carry, &folder);
        let owner = self.plan.lock().unwrap().owner.clone();
        let id = crate::registry::new_id();
        let handle = Arc::new(Mutex::new(crate::registry::Handle::start(&id, crate::registry::Kind::Member, Some(&owner).filter(|o| !o.is_empty()).map(|o| o.as_str()), &unit.id, model)));
        handle.lock().unwrap().under(&kind.name);
        handle.lock().unwrap().state(crate::registry::State::Working);
        self.with_plan(|p| {
            if let Some(u) = p.unit_mut(&unit.id) {
                u.status = "running".into();
                u.agent = id.clone();
                u.agents.push(id.clone());
                u.worktree = folder.to_string_lossy().into_owned();
                if u.recipe.is_empty() {
                    super::models::record(&mut u.used, model);
                }
            }
        });
        let spec = crate::child::Spec {
            prompt: &prompt,
            model,
            profile: kind,
            cwd: &folder,
            resume: None,
            system: None,
            env: vec![
                (crate::plugins::swarm::ENV_BOARD.to_string(), self.dir.to_string_lossy().into_owned()),
                (crate::plugins::swarm::ENV_NAME.to_string(), unit.id.clone()),
                // Its settings, trust and hooks are the project's, not those of the worktree it works in.
                (crate::config::ENV_PROJECT.to_string(), crate::config::project_root(&self.cwd).to_string_lossy().into_owned()),
            ],
            timeout: RUN_TIMEOUT,
            log: self.board.log(&unit.id),
            quiet: true,
        };
        // Its own switch, thrown by the engine's flag, by the team (stopped, another unit won its race, a wrap-up, its
        // cap), or by silence: a worker that has written nothing for `STALL` is stopped, and the job moves to another
        // model. Silence, not running time — a long unit that keeps working is left to work.
        let mine = Arc::new(AtomicBool::new(false));
        let silent = AtomicBool::new(false);
        self.stops.lock().unwrap().insert(key.clone(), mine.clone());
        self.track(&id, &unit.id);
        let ended = AtomicBool::new(false);
        let report = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !ended.load(Ordering::Relaxed) {
                    if stop.load(Ordering::Relaxed) || self.stop.load(Ordering::Relaxed) {
                        mine.store(true, Ordering::Relaxed);
                    }
                    let quiet_for = crate::registry::find(&id).map(|a| now_secs().saturating_sub(a.at)).unwrap_or(0);
                    if quiet_for > STALL.as_secs() {
                        silent.store(true, Ordering::Relaxed);
                        mine.store(true, Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
            let report = crate::child::run(spec, &handle, &mine, &|_| {});
            ended.store(true, Ordering::Relaxed);
            report
        });
        self.stops.lock().unwrap().remove(&key);
        handle.lock().unwrap().state(crate::registry::State::Done);
        // Exact, from its record: every request it made, failed checks and all.
        let made = crate::registry::find(&id).map(|a| a.requests).unwrap_or_else(|| report.as_ref().map_or(0, |r| r.outcome.tools as u64 + 1));
        self.untrack(&id, made);
        // Its process could not be started at all (bla's own program gone, say): the unit's failure, not the model's.
        let r = match report {
            Ok(r) => r,
            Err(e) => return Err(self.end_now(&unit.id, &format!("its agent could not be started: {e}"))),
        };
        if let Some(e) = self.after_run(&unit.id, &r.outcome.answer, &folder) {
            return Err(e);
        }
        // Stopped by the team at its cap after it wrote a handoff: its check runs on that, as for any unit. Read as a hang,
        // it moved the job to another model, and a team with one model gave the unit up unchecked.
        if self.capped.lock().unwrap().contains_key(&unit.id) && !r.outcome.answer.trim().is_empty() {
            return Ok((r.outcome.answer, r.outcome.tokens, made));
        }
        // Silent too long, or still going at the run limit: a hang, which moves the job to another model, never a broken
        // model to be set aside.
        let ours = stop.load(Ordering::Relaxed) || self.stop.load(Ordering::Relaxed);
        if silent.load(Ordering::Relaxed) || (r.stopped.is_some() && !ours) {
            return Err(engine::TOO_LONG.into());
        }
        if let Some(why) = &r.stopped {
            return Err(why.clone());
        }
        if r.outcome.answer.trim().is_empty() {
            return Err(r.outcome.errors.last().cloned().unwrap_or_else(|| "it ended without a handoff".into()));
        }
        Ok((r.outcome.answer, r.outcome.tokens, made))
    }

    /// The unit's check, then — when it passes — the race and the merge, here rather than in `settled`: the engine
    /// counts a unit done when this returns Ok, and a unit that waits for it must find its work merged by then. A merge
    /// that fails is a failed check, so the unit is tried again on top of what is merged.
    fn check(&self, job: &Job, model: &str, answer: &str) -> Result<(), String> {
        let Some(unit) = self.plan.lock().unwrap().unit(&job.key).cloned() else { return Ok(()) };
        let folder = self.folders.lock().unwrap().get(&(unit.id.clone(), model.to_string())).cloned().unwrap_or_else(|| self.cwd.clone());
        // Done by its other attempt, or ended meanwhile (it lost its race, a wrap-up): not checked, not merged.
        if unit.status == "done" {
            return Err(engine::WITHDRAWN.into());
        }
        if let Some(winner) = self.race_won_by(&unit) {
            self.with_plan(|p| {
                if let Some(u) = p.unit_mut(&unit.id).filter(|u| !u.ended()) {
                    u.status = "dropped".into();
                    u.error = format!("{winner} won its race first");
                }
            });
            self.shelve(&unit.id, &folder, "lost its race");
            return Err(engine::WITHDRAWN.into());
        }
        if unit.status == "partial" {
            self.end_partial(&unit.id, answer, Some(&folder));
            return Err(engine::WITHDRAWN.into());
        }
        if unit.ended() || unit.status == "split" {
            return Err(engine::WITHDRAWN.into());
        }
        let mut result = self.run_check(&unit, answer, &folder);
        // Ended at once (no voter): its reason is posted and recorded already.
        if result.as_ref().is_err_and(|e| e == engine::WITHDRAWN) {
            return Err(engine::WITHDRAWN.into());
        }
        if result.is_ok() {
            // Kept as soon as it passed: a stop between here and the merge would otherwise lose what the worker said.
            self.with_plan(|p| {
                if let Some(u) = p.unit_mut(&unit.id) {
                    u.handoff = answer.to_string();
                }
            });
            match self.accept(&unit, &folder) {
                Err(e) if e == engine::WITHDRAWN => {
                    if self.plan.lock().unwrap().unit(&unit.id).is_some_and(|u| u.status == "dropped") {
                        self.shelve(&unit.id, &folder, "lost its race");
                    }
                    return Err(e);
                }
                Err(e) => result = Err(e),
                Ok(()) => {}
            }
        }
        let what = if unit.check.trim().is_empty() { "review" } else { unit.check.trim() };
        let (verdict, detail) = match &result {
            Ok(t) => ("passed", t.clone()),
            Err(e) => ("failed", e.clone()),
        };
        self.post(&self.with_planner(&[&unit.id]), &format!("check of {} ({}) {verdict}: {}", unit.id, crate::util::clip(what, 80), crate::util::clip(detail.trim(), 600)));
        result.map(|_| ())
    }

    fn settled(&self, job: &Job, result: Option<(String, String)>) -> Vec<Job> {
        let status = self.plan.lock().unwrap().unit(&job.key).map(|u| u.status.clone());
        match (status, result) {
            (None, _) => {}
            (Some(_), Some((model, answer))) => {
                // Checked and merged already (`check`): what is left is to say so.
                self.with_plan(|p| {
                    if let Some(u) = p.unit_mut(&job.key) {
                        u.handoff = answer.clone();
                        u.status = "done".into();
                    }
                });
                self.save_handoff(&job.key, &answer);
                self.capped.lock().unwrap().remove(&job.key);
                self.post(&self.with_planner(&[]), &format!("{} is done ({model}):\n{}", job.key, crate::util::clip(answer.trim(), 1500)));
                self.verify_splits();
            }
            // Done by its other attempt, dropped (a race lost, the planner, a wrap-up), handed off unfinished, or split:
            // nothing gave up.
            (Some(s), None) if matches!(s.as_str(), "done" | "dropped" | "partial" | "split") => {}
            (Some(_), None) => {
                let capped = self.capped.lock().unwrap().remove(&job.key).map(|said| {
                    let said = if said.trim().is_empty() { String::new() } else { format!(" It handed off:\n{}", crate::util::clip(said.trim(), 1500)) };
                    format!("it reached its cap of {} requests.{said}", self.unit_cap(&job.key))
                });
                // Otherwise its reason is what it failed on (`end_now` wrote it, for a vote with nobody to vote).
                let g = self.give_up(&job.key, capped.as_deref());
                self.on_fail(g);
            }
        }
        self.notify();
        self.take_ready()
    }

    fn say(&self, text: &str) {
        self.say_line(text);
    }

    /// The team's slots, and a place on the model across the whole tree (`nest`): what the engine cannot see.
    fn admit(&self, job: &Job, model: &str) -> bool {
        self.admit_attempt(&job.key, model)
    }

    fn ended(&self, job: &Job, model: &str) {
        self.end_attempt(&job.key, model);
    }

    fn failed(&self, job: &Job, model: &str, error: &str) {
        self.say_line(&format!("  {model} failed on {}: {}", job.label, crate::util::clip(error, 160)));
        // Set aside by the engine for the rest of its run: it votes on nothing either.
        self.votes.set_aside(model);
        self.with_plan(|p| {
            if let Some(u) = p.unit_mut(&job.key).filter(|u| !u.ended()) {
                u.error = crate::util::clip(error, 600).to_string();
            }
        });
    }

    fn skipped(&self, job: &Job, why: &str) {
        self.say_line(&format!("  skipped {}: {why}", job.label));
        self.with_plan(|p| {
            // A unit that ended already says why (which unit won its race, its cap, the wrap-up), and so does one that ended
            // at once (`end_now`): "no longer needed" would say less.
            if let Some(u) = p.unit_mut(&job.key).filter(|u| !u.ended() && !(why == engine::WITHDRAWN && !u.error.is_empty())) {
                u.error = why.to_string();
            }
        });
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::plan::{PlannerRule, Spec};
    use std::path::PathBuf;
    use std::process::Command;

    fn unit(id: &str, after: &[&str]) -> Unit {
        Unit { id: id.into(), goal: format!("do {id}"), after: after.iter().map(|s| s.to_string()).collect(), kind: "worker".into(), status: "pending".into(), ..Unit::default() }
    }

    fn with(mut u: Unit, f: impl FnOnce(&mut Unit)) -> Unit {
        f(&mut u);
        u
    }

    fn status(u: Unit, s: &str) -> Unit {
        with(u, |u| u.status = s.into())
    }

    /// A folder for one test: the team's folder and a project folder that is not a repository.
    fn scratch(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("bla-team-{tag}-{}", crate::registry::new_id()));
        std::fs::create_dir_all(root.join("team")).unwrap();
        std::fs::create_dir_all(root.join("proj")).unwrap();
        root
    }

    /// A team past its planner's first turn, as the run loop has it.
    fn team(root: &Path, mut plan: Plan) -> Team {
        if plan.cwd.as_os_str().is_empty() {
            plan.cwd = root.join("proj");
        }
        if plan.task.is_empty() {
            plan.task = "t".into();
        }
        let t = Team::new(&root.join("team"), plan);
        t.first_plan.store(true, Ordering::Relaxed);
        t
    }

    /// A team with no planner, giving up as `on_fail` says.
    fn strict(on_fail: OnFail) -> Option<Spec> {
        Some(Spec { planner: PlannerRule::Allowed(false), on_fail: Some(on_fail), ..Spec::default() })
    }

    fn at(plan: &Team, id: &str) -> Unit {
        plan.plan.lock().unwrap().unit(id).cloned().unwrap()
    }

    fn moment() -> Moment {
        Moment { first_plan: true, ..Moment::default() }
    }

    fn sh(d: &Path, args: &[&str]) {
        let ok = Command::new("git").arg("-C").arg(d).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(ok.status.success(), "{args:?}: {}", String::from_utf8_lossy(&ok.stderr));
    }

    /// A repository with one commit and an identity, as a user's would have.
    fn repo(root: &Path) -> PathBuf {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        sh(&repo, &["add", "-A"]);
        sh(&repo, &["commit", "-qm", "init"]);
        sh(&repo, &["config", "user.name", "t"]);
        sh(&repo, &["config", "user.email", "t@t"]);
        repo
    }

    // --- The ready function -------------------------------------------------------------------------------------

    /// The bug this guards: `settled` ran outside the lock, so two units settling at once both started the unit after
    /// them. Marked `queued` under the plan lock, each unit is handed out once.
    #[test]
    fn two_units_settling_at_once_queue_the_next_unit_once() {
        let root = scratch("queue");
        let plan = Plan { units: vec![status(unit("a", &[]), "done"), status(unit("b", &[]), "done"), unit("c", &["a", "b"]), unit("d", &["a"])], ..Plan::default() };
        let t = team(&root, plan);
        let handed: Vec<String> = std::thread::scope(|scope| {
            let all: Vec<_> = (0..8).map(|_| scope.spawn(|| t.take_ready().into_iter().map(|j| j.key).collect::<Vec<_>>())).collect();
            all.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        let mut sorted = handed.clone();
        sorted.sort();
        assert_eq!(sorted, ["c", "d"], "each once: {handed:?}");
        assert!(at(&t, "c").status == "queued" && at(&t, "d").status == "queued");
        assert!(t.take_ready().is_empty(), "nothing is handed out again");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn what_waits_for_a_unit_that_gave_up_is_held_during_the_planner_turn_then_dropped_without_on_fail() {
        let plan = Plan { units: vec![status(unit("a", &[]), "gave up"), unit("b", &["a"]), unit("c", &["b"]), unit("d", &[])], ..Plan::default() };
        let held = Moment { held: ["a".to_string()].into(), ..moment() };
        let r = ready(&plan, &held);
        assert!(r.drop.is_empty(), "held, not dropped: {r:?}");
        assert_eq!(r.start, ["d"], "what does not wait for it goes on");
        let r = ready(&plan, &moment());
        let dropped: Vec<&str> = r.drop.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(dropped, ["b", "c"], "the drop cascades");
        assert!(r.drop[0].1.contains("a gave up") && r.drop[1].1.contains("b was dropped"), "{:?}", r.drop);

        // Through the team: the hold is released on every path, and only then is what waits dropped — never given up.
        let root = scratch("held");
        let t = team(&root, plan);
        {
            let _hold = t.hold(&["a".to_string()]);
            t.take_ready();
            assert_eq!(at(&t, "b").status, "pending");
        }
        t.take_ready();
        assert!(at(&t, "b").status == "dropped" && at(&t, "c").status == "dropped", "dropped, so no on_fail for them");
        assert!(!t.stop.load(Ordering::Relaxed));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_last_unit_waits_for_every_other_unit_the_planner_and_the_first_plan() {
        let last = with(unit("z", &[]), |u| u.last = true);
        let mut plan = Plan { units: vec![status(unit("a", &[]), "running"), status(unit("b", &[]), "gave up"), last], ..Plan::default() };
        assert!(ready(&plan, &moment()).start.is_empty(), "a still runs");
        plan.units[0].status = "done".into();
        assert!(ready(&plan, &Moment { planner_turn: true, ..moment() }).start.is_empty(), "a planner turn may add units");
        assert!(ready(&plan, &Moment { held: ["b".to_string()].into(), ..moment() }).start.is_empty(), "a turn for b is due");
        assert!(ready(&plan, &Moment::default()).start.is_empty(), "no first plan yet");
        assert_eq!(ready(&plan, &moment()).start, ["z"], "every other unit ended, the planner is quiet");
        assert!(ready(&plan, &Moment { stopping: true, ..moment() }).start.is_empty(), "a stopping team runs no last unit");
    }

    #[test]
    fn units_that_can_never_start_are_dropped_once_nothing_runs() {
        let plan = Plan { units: vec![unit("a", &["b"]), unit("b", &["a"]), status(unit("c", &[]), "running")], ..Plan::default() };
        assert!(ready(&plan, &moment()).drop.is_empty(), "c runs: something may still change");
        let plan = Plan { units: vec![unit("a", &["b"]), unit("b", &["a"]), with(unit("z", &[]), |u| u.last = true)], ..Plan::default() };
        let r = ready(&plan, &moment());
        let dropped: Vec<&str> = r.drop.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(dropped, ["a", "b"]);
        assert_eq!(r.start, ["z"], "then the last unit runs");
    }

    /// The loop waits for a change — a hold released, a turn ended — instead of spinning, and goes on as soon as it comes.
    #[test]
    fn the_loop_waits_for_a_change_and_does_not_spin() {
        let root = scratch("wait");
        let plan = Plan { units: vec![status(unit("a", &[]), "gave up"), unit("b", &["a"])], ..Plan::default() };
        let t = team(&root, plan);
        let hold = t.hold(&["a".to_string()]);
        let seen = t.changes();
        assert!(t.take_ready().is_empty() && !t.over(), "nothing to run, but not over: b is held");
        let started = std::time::Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(hold);
            });
            t.wait_change(seen, Duration::from_secs(10));
        });
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(150) && waited < Duration::from_secs(5), "it slept until the change: {waited:?}");
        t.take_ready();
        assert!(at(&t, "b").status == "dropped" && t.over());
        let _ = std::fs::remove_dir_all(&root);
    }

    // --- Races --------------------------------------------------------------------------------------------------

    /// Two units of one race whose checks pass together: one wins, under one lock, for units that only read too; the
    /// other is dropped and stopped, and its pass counts for nothing.
    #[test]
    fn one_unit_of_a_race_wins_and_a_late_pass_counts_for_nothing() {
        let root = scratch("race");
        let racer = |id: &str| with(status(unit(id, &[]), "running"), |u| {
            u.race = "r".into();
            u.check = "none".into();
            u.kind = "explore".into();
        });
        let plan = Plan { units: vec![racer("p1"), racer("p2"), racer("p3"), unit("w", &["r"])], ..Plan::default() };
        let t = team(&root, plan);
        let flag = Arc::new(AtomicBool::new(false));
        t.stops.lock().unwrap().insert(("p3".into(), "m".into()), flag.clone());
        let (j1, j2) = (Job::new("p1", "p1", vec!["m".into()]), Job::new("p2", "p2", vec!["m".into()]));
        let (r1, r2) = std::thread::scope(|scope| {
            let a = scope.spawn(|| t.check(&j1, "m", "p1: found it"));
            let b = scope.spawn(|| t.check(&j2, "m", "p2: found it"));
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!([&r1, &r2].iter().filter(|r| r.is_ok()).count(), 1, "one winner: {r1:?} {r2:?}");
        let winner = if r1.is_ok() { "p1" } else { "p2" };
        let loser = if r1.is_ok() { "p2" } else { "p1" };
        assert_eq!(at(&t, winner).status, "done");
        assert!(at(&t, loser).status == "dropped" && at(&t, loser).error.contains("won its race"), "{:?}", at(&t, loser));
        assert!(at(&t, "p3").status == "dropped" && flag.load(Ordering::Relaxed), "a member still running is stopped");
        // p3's attempt ends with a pass anyway: not checked, not merged, not done.
        assert_eq!(t.check(&Job::new("p3", "p3", vec!["m".into()]), "m", "late").unwrap_err(), engine::WITHDRAWN);
        assert_eq!(at(&t, "p3").status, "dropped");
        // What waits for the race starts, and gets the winner's handoff.
        assert_eq!(t.take_ready().iter().map(|j| j.key.clone()).collect::<Vec<_>>(), ["w"]);
        let w = at(&t, "w");
        let prompt = t.unit_prompt(&w, None, &root);
        assert!(prompt.contains(&format!("{winner}: found it")) && prompt.contains("won the race r"), "{prompt}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Editing units race too: one merge, and the loser's work committed to its branch, which is kept, while its
    /// worktree folder goes.
    #[test]
    fn editing_units_race_once_and_the_losers_work_is_kept_on_its_branch() {
        if cfg!(windows) {
            return;
        }
        let root = scratch("race-git");
        let repo = repo(&root);
        let racer = |id: &str| with(status(unit(id, &[]), "running"), |u| {
            u.race = "r".into();
            u.check = "none".into();
        });
        let t = team(&root, Plan { units: vec![racer("p1"), racer("p2")], cwd: repo.clone(), budget: 10, ..Plan::default() });
        let one = t.folder_for(&at(&t, "p1"), false).unwrap();
        let two = t.folder_for(&at(&t, "p2"), false).unwrap();
        std::fs::write(one.join("a.txt"), "one\n").unwrap();
        std::fs::write(two.join("b.txt"), "two\n").unwrap();
        t.folders.lock().unwrap().insert(("p1".into(), "m".into()), one.clone());
        t.folders.lock().unwrap().insert(("p2".into(), "m".into()), two.clone());
        let (j1, j2) = (Job::new("p1", "p1", vec!["m".into()]), Job::new("p2", "p2", vec!["m".into()]));
        let (r1, r2) = std::thread::scope(|scope| {
            let a = scope.spawn(|| t.check(&j1, "m", "one"));
            let b = scope.spawn(|| t.check(&j2, "m", "two"));
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!([&r1, &r2].iter().filter(|r| r.is_ok()).count(), 1, "{r1:?} {r2:?}");
        let branch = t.plan.lock().unwrap().branch.clone();
        let merges = Command::new("git").arg("-C").arg(&repo).args(["log", "--merges", "--oneline", &branch]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&merges.stdout).lines().count(), 1, "one merge on the team's branch");
        let lost = if r1.is_ok() { &two } else { &one };
        assert!(!lost.exists(), "the loser's folder is removed");
        let kept = t.shelved.lock().unwrap().clone();
        assert_eq!(kept.len(), 1, "{kept:?}");
        let lost_branch = kept[0].split_whitespace().nth(2).unwrap().to_string();
        let ahead = Command::new("git").arg("-C").arg(&repo).args(["rev-list", "--count", &format!("{branch}..{lost_branch}")]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ahead.stdout).trim(), "1", "its work is committed on its kept branch: {kept:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Two attempts at one unit whose checks pass at the same moment: one is merged, the other is told it is no longer
    /// needed — never both merged, which made a resolver combine two versions of the same unit.
    #[test]
    fn two_attempts_that_pass_together_are_merged_once() {
        if cfg!(windows) {
            return;
        }
        let root = scratch("merge");
        let repo = repo(&root);
        let u = with(unit("u", &[]), |u| u.check = "none".into());
        let t = team(&root, Plan { units: vec![u.clone()], cwd: repo.clone(), budget: 10, ..Plan::default() });
        let one = t.folder_for(&u, false).unwrap();
        let two = t.folder_for(&u, false).unwrap();
        assert_ne!(one, two, "each attempt has its own worktree");
        std::fs::write(one.join("a.txt"), "one\n").unwrap();
        std::fs::write(two.join("a.txt"), "two\n").unwrap();
        t.folders.lock().unwrap().insert(("u".into(), "m1".into()), one);
        t.folders.lock().unwrap().insert(("u".into(), "m2".into()), two);
        let job = Job::new("u", "u", vec!["m1".into(), "m2".into()]);
        let (r1, r2) = std::thread::scope(|scope| {
            let a = scope.spawn(|| t.check(&job, "m1", "handoff: one"));
            let b = scope.spawn(|| t.check(&job, "m2", "handoff: two"));
            (a.join().unwrap(), b.join().unwrap())
        });
        let oks = [&r1, &r2].iter().filter(|r| r.is_ok()).count();
        assert_eq!(oks, 1, "exactly one merged: {r1:?} {r2:?}");
        assert!([&r1, &r2].iter().any(|r| r.as_ref().err().is_some_and(|e| e == engine::WITHDRAWN)));
        let branch = t.plan.lock().unwrap().branch.clone();
        let merges = Command::new("git").arg("-C").arg(&repo).args(["log", "--merges", "--oneline", &branch]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&merges.stdout).lines().count(), 1, "one merge on the team's branch");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file git cannot read: `git add -A` fails on it. None when this user can read it anyway (root).
    fn unreadable(dir: &Path) -> Option<PathBuf> {
        let f = dir.join("secret.txt");
        std::fs::write(&f, "work\n").unwrap();
        Command::new("chmod").arg("000").arg(&f).status().unwrap();
        if std::fs::read(&f).is_ok() {
            Command::new("chmod").arg("644").arg(&f).status().unwrap();
            return None;
        }
        Some(f)
    }

    /// The bugs this guards: a git command that failed was read as "nothing to keep". Shelving ignored a failed
    /// `git add` and removed the worktree by force; the end's tidy read a failed `git status` as clean and removed it
    /// too; a merge ignored a failed `git add` and marked the unit done with nothing merged. Any git failure there keeps
    /// the work where it is and lists it, and a merge whose work could not be staged fails.
    #[test]
    fn a_git_failure_keeps_the_work_and_says_so() {
        if cfg!(windows) {
            return;
        }
        let root = scratch("git-fail");
        let repo = repo(&root);
        let u = with(status(unit("u", &[]), "running"), |u| u.check = "none".into());
        let t = team(&root, Plan { units: vec![u.clone()], cwd: repo.clone(), budget: 10, ..Plan::default() });
        // Shelving a worktree whose work git cannot stage.
        let lost = t.folder_for(&u, false).unwrap();
        let Some(secret) = unreadable(&lost) else { return };
        t.shelve("u", &lost, "lost its race");
        assert!(lost.is_dir() && secret.exists(), "the worktree is kept");
        let kept = t.shelved.lock().unwrap().clone();
        assert!(kept.iter().any(|k| k.contains(&*lost.to_string_lossy()) && k.contains("could not be staged")), "{kept:?}");
        // A merge of it fails, saying so; nothing is marked done.
        let merged = t.merge_locked(&u, &lost).unwrap_err();
        assert!(merged.contains("could not be staged") && merged.contains(&*lost.to_string_lossy()), "{merged}");
        Command::new("chmod").arg("644").arg(&secret).status().unwrap();
        // The end's tidy, with a worktree whose `git status` fails (its index is broken): kept, listed.
        let other = t.folder_for(&u, false).unwrap();
        std::fs::write(other.join("new.txt"), "unsaved work\n").unwrap();
        let git_dir = Command::new("git").arg("-C").arg(&other).args(["rev-parse", "--git-dir"]).output().unwrap();
        std::fs::write(PathBuf::from(String::from_utf8_lossy(&git_dir.stdout).trim()).join("index"), "broken").unwrap();
        let branch = t.plan.lock().unwrap().branch.clone();
        let kept = crate::team::tidy_worktrees(&t.dir, &repo, &branch);
        assert!(other.join("new.txt").is_file(), "not removed by force: {kept:?}");
        assert!(kept.iter().any(|k| k.contains(&*other.to_string_lossy()) && k.contains("git could not read it")), "{kept:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The bug this guards: in a repository, when the team's branch could not be made, editing units were sent to work
    /// in the user's own checkout. Now the team stops, saying why; a folder that is not a repository works as before.
    #[test]
    fn a_team_whose_branch_cannot_be_made_stops_and_never_works_in_the_users_checkout() {
        if cfg!(windows) {
            return;
        }
        let root = scratch("no-branch");
        let repo = repo(&root);
        // Its branch's name is taken: `git worktree add -b` fails.
        sh(&repo, &["branch", "swarm/team"]);
        let u = unit("u", &[]);
        let t = team(&root, Plan { units: vec![u.clone()], cwd: repo.clone(), budget: 10, spec: strict(OnFail::Stop), ..Plan::default() });
        let refused = t.folder_for(&u, false).unwrap_err();
        assert!(refused.contains("swarm/team") && refused.contains("could not be made"), "{refused}");
        assert!(t.folder_for(&u, true).is_err(), "nor for a unit that only reads");
        assert!(t.stop.load(Ordering::Relaxed) && t.cause() == StopCause::Error, "the team stops");
        assert!(t.why(StopCause::Error).starts_with("The team stopped: the team's branch swarm/team could not be made"), "{}", t.why(StopCause::Error));
        // Not a repository: the project itself, as before.
        let plain = scratch("no-repo");
        let t = team(&plain, Plan { units: vec![u.clone()], budget: 10, ..Plan::default() });
        assert_eq!(t.folder_for(&u, false).unwrap(), plain.join("proj"));
        assert!(!t.stop.load(Ordering::Relaxed));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&plain);
    }

    /// The bug this guards: a unit whose agent type is gone returned that as its attempt's error, which the engine took
    /// for the model failing: the model was set aside for the rest of the run, votes included. It is the unit's failure:
    /// it ends now, saying why, and gives up like any other.
    #[test]
    fn a_failure_that_is_not_the_models_ends_the_unit_and_sets_no_model_aside() {
        let root = scratch("not-model");
        let u = with(unit("u", &[]), |u| {
            u.kind = "no-such-type".into();
            u.check = "none".into();
        });
        let t = team(&root, Plan { units: vec![u], spec: strict(OnFail::Continue), ..Plan::default() });
        let jobs = t.take_ready();
        assert_eq!(jobs.len(), 1);
        engine::run(jobs, &engine::Limits { workers: 1, per_model: 2, stall: None, budget_requests: None }, &AtomicBool::new(false), &t);
        let u = at(&t, "u");
        assert!(u.status == "gave up" && u.error.contains("no agent type no-such-type"), "{u:?}");
        assert!(t.votes.aside().is_empty(), "no model was set aside: {:?}", t.votes.aside());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn units_in_a_race_never_widen_and_no_job_waits_in_the_engine() {
        let root = scratch("widen");
        let plan = Plan {
            units: vec![with(unit("r1", &[]), |u| u.race = "r".into()), unit("plain", &["r1"])],
            ..Plan::default()
        };
        let t = team(&root, plan);
        let p = t.plan.lock().unwrap().clone();
        let job = |id: &str| t.job_for(&p, p.unit(id).unwrap());
        assert!(!job("r1").widen, "a race member never widens");
        assert!(job("plain").widen);
        assert!(job("plain").after.is_empty(), "the team decided it is ready: the engine waits for nothing");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// One member giving up is not the race giving up: `on_fail` fires once, when every member has.
    #[test]
    fn a_race_whose_units_all_give_up_fires_on_fail_once() {
        let root = scratch("race-fail");
        let racer = |id: &str| with(status(unit(id, &[]), "running"), |u| u.race = "r".into());
        let plan = Plan { units: vec![racer("p1"), racer("p2"), unit("w", &["r"])], spec: strict(OnFail::Stop), ..Plan::default() };
        let t = team(&root, plan);
        let g = t.give_up("p1", Some("no luck"));
        t.on_fail(g);
        assert!(!t.stop.load(Ordering::Relaxed), "p2 still runs");
        assert_eq!(at(&t, "w").status, "pending");
        let g = t.give_up("p2", Some("no luck either"));
        t.on_fail(g);
        assert!(t.stop.load(Ordering::Relaxed) && t.cause() == StopCause::OnFail);
        let why = t.why(StopCause::OnFail);
        assert!(why.contains("every unit of its race gave up") && why.contains("p1 (no luck)") && why.contains("p2 (no luck either)"), "{why}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The same two give-ups at the same moment, many times over: exactly one of them applies on_fail. Each used to see
    /// the other still running, so neither did, and a race that had wholly failed ended with nothing done about it.
    #[test]
    fn two_race_units_giving_up_at_once_fire_on_fail_once() {
        for n in 0..40 {
            let root = scratch(&format!("race-at-once-{n}"));
            let racer = |id: &str| with(status(unit(id, &[]), "running"), |u| u.race = "r".into());
            let plan = Plan { units: vec![racer("p1"), racer("p2"), unit("w", &["r"])], spec: strict(OnFail::Stop), ..Plan::default() };
            let t = team(&root, plan);
            let stops = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for id in ["p1", "p2"] {
                    let (t, stops) = (&t, &stops);
                    scope.spawn(move || {
                        if matches!(t.give_up(id, Some("no luck")).then, Then::Stop) {
                            stops.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            });
            assert_eq!(stops.load(Ordering::Relaxed), 1, "run {n}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    // --- Budget -------------------------------------------------------------------------------------------------

    #[test]
    fn the_engine_gets_no_request_budget() {
        let root = scratch("limits");
        let t = team(&root, Plan { budget: 50, parallel: Some(2), ..Plan::default() });
        let l = t.limits(7);
        assert!(l.budget_requests.is_none(), "the team's guard owns the budget");
        assert_eq!(l.workers, 2, "the recipe's parallel, within the slots");
        assert_eq!(team(&root, Plan { parallel: Some(20), ..Plan::default() }).limits(7).workers, 7);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_reserve_keeps_the_last_units_alive_through_a_wrap_up() {
        use crate::team::{reserve, wrap_up_due};
        let last = with(unit("z", &[]), |u| u.last = true);
        let plan = Plan { budget: 100, units: vec![status(unit("a", &[]), "running"), status(unit("b", &[]), "running"), unit("c", &[]), last.clone()], ..Plan::default() };
        assert_eq!(reserve(&plan), 20, "a fifth");
        assert_eq!(reserve(&Plan { budget: 30, ..plan.clone() }), 10, "at least 10");
        assert_eq!(reserve(&Plan { budget: 100, units: vec![unit("a", &[])], ..Plan::default() }), 5, "no last units: the summary turn");
        assert_eq!(reserve(&Plan { budget: 100, units: vec![unit("a", &[])], spec: strict(OnFail::Stop), ..Plan::default() }), 0);
        assert!(!wrap_up_due(&plan, 75), "80 outside the reserve, 5 left, two running");
        assert!(wrap_up_due(&plan, 76), "4 left: 2 per running unit");
        let r = ready(&plan, &Moment { wrapping: true, ..moment() });
        assert_eq!(r.drop, [("c".to_string(), "the budget ran out before it started".to_string())]);
        let mut ended = plan.clone();
        ended.units[0].status = "partial".into();
        ended.units[1].status = "partial".into();
        ended.units[2].status = "dropped".into();
        assert_eq!(ready(&ended, &Moment { wrapping: true, ..moment() }).start, ["z"], "the last unit runs on the reserve");
        assert!(!wrap_up_due(&ended, 99), "nothing but last units left: no wrap-up to start");
    }

    fn team_unit(id: &str, budget: Option<u64>) -> Unit {
        with(unit(id, &[]), |u| {
            u.recipe = "review".into();
            u.budget = budget;
            u.check = "none".into();
        })
    }

    /// A team whose planner may add `review` sub-teams (whose recipe asks for 400), with a budget of 200.
    fn with_review(units: Vec<Unit>) -> Plan {
        use crate::team::nest::SubRecipe;
        use crate::team::plan::PlannerLimits;
        let recipes = [("review".to_string(), SubRecipe { name: "review".into(), budget: Some(400), ..SubRecipe::default() })].into();
        let limits = PlannerLimits { recipes: vec!["review".into()], ..PlannerLimits::default() };
        Plan { budget: 200, units, recipes, spec: Some(Spec { planner: PlannerRule::Limited(limits), ..Spec::default() }), ..Plan::default() }
    }

    /// The bug this guards: a sub-team not started yet was counted at the whole budget it wants, so one the planner added
    /// with no budget of its own (its recipe's 400, in a team of 200) started the wrap-up at once, and the wrap-up dropped
    /// everything not started — the sub-team too. Now it counts as what it would be given now, a planner's that cannot
    /// fit is refused, and a wrap-up never drops a team-unit: its budget is set aside, not part of what ran out.
    #[test]
    fn a_sub_team_not_started_counts_as_what_it_would_be_given_and_a_wrap_up_keeps_it() {
        use crate::team::plan::{refusals, Ask};
        use crate::team::{handed_down, set_aside, wrap_up_due};
        let budget_for = |p: &Plan, id: &str, spent: u64| crate::team::nest::budget_for(p, p.unit(id).unwrap(), spent);
        let cwd = Path::new(".");
        let plan = with_review(vec![status(unit("a", &[]), "running")]);
        let why = refusals(&plan, &Ask::Add(&[team_unit("r", None)]), cwd);
        assert!(why.iter().any(|w| w.contains("with 400 requests") && w.contains("only 195 are left")), "its recipe's 400 cannot fit: {why:?}");
        assert!(refusals(&plan, &Ask::Add(&[team_unit("r", Some(0))]), cwd).iter().any(|w| w.contains("budget of 0")), "0 is refused, not no limit");
        assert!(refusals(&plan, &Ask::Add(&[team_unit("r", Some(100))]), cwd).is_empty(), "one that fits is added");
        let fits = with_review(vec![status(unit("a", &[]), "running"), team_unit("r", Some(100))]);
        assert_eq!(handed_down(&fits, 0), 100);
        assert!(!wrap_up_due(&fits, 0), "95 left outside the reserve and its budget");
        // One that asks for more than is left (a fixed one, say) is counted as what it would get: what is left.
        let big = with_review(vec![status(unit("a", &[]), "running"), unit("b", &[]), team_unit("r", None)]);
        assert_eq!(set_aside(&big, 10), [("r".to_string(), 185)], "200 − 10 spent − 5 kept for the summary");
        assert_eq!(budget_for(&big, "r", 10), Ok(185));
        // The wrap-up drops the units one agent does that have not started, and keeps the sub-team: it may still start.
        let r = ready(&big, &Moment { wrapping: true, ..moment() });
        assert_eq!(r.drop.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["b"], "{r:?}");
        assert_eq!(r.start, ["r"]);
        // Through the guard: the sub-team stays pending, and a running one is not cut.
        let root = scratch("wrap-sub");
        let agent = crate::registry::new_id();
        let mut handle = crate::registry::Handle::start(&agent, crate::registry::Kind::Member, None, "a", "m");
        let mut units = big.units.clone();
        units[0].agent = agent.clone();
        units.push(with(team_unit("s", Some(20)), |u| {
            u.status = "running".into();
            u.sub_team = "/sub".into();
        }));
        let t = team(&root, Plan { units, ..big.clone() });
        t.track(&agent, "a");
        handle.spent(1, 1);
        t.meter();
        assert!(t.wrapping.load(Ordering::Relaxed), "a's 1 request leaves nothing outside the reserve and r's share");
        assert!(at(&t, "b").status == "dropped" && at(&t, "r").status == "pending" && at(&t, "s").status == "running", "{:?}", t.plan.lock().unwrap().units);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A `last` sub-team runs on the reserve: counted there, never in what is handed down as well. A team-unit that was
    /// split, or whose sub-team ended, has nothing set aside; one that runs keeps what it was given.
    #[test]
    fn a_sub_teams_budget_is_counted_once() {
        use crate::team::{handed_down, reserve};
        let budget_for = |p: &Plan, id: &str, spent: u64| crate::team::nest::budget_for(p, p.unit(id).unwrap(), spent);
        let last = with(team_unit("z", Some(60)), |u| u.last = true);
        let plan = with_review(vec![unit("a", &[]), last]);
        assert_eq!((reserve(&plan), handed_down(&plan, 0)), (60, 0), "a fifth would be 40; z's 60 is kept back instead, once");
        assert_eq!(budget_for(&plan, "z", 150), Ok(45), "what is left of the whole budget, less the summary turn");
        let split = with_review(vec![unit("a", &[]), with(team_unit("s", Some(100)), |u| u.status = "split".into()), unit("s1", &[])]);
        assert_eq!(handed_down(&split, 0), 0, "its sub-team never ran; its parts are units of their own");
        let ran = with(team_unit("s", Some(100)), |u| {
            u.status = "running".into();
            u.sub_team = "/sub".into();
            u.budget = Some(80);
        });
        assert_eq!(handed_down(&with_review(vec![ran.clone()]), 0), 80, "what it was given");
        assert_eq!(handed_down(&with_review(vec![with(ran, |u| u.sub_spent = Some(30))]), 0), 0, "its spending is counted in spent instead");
    }

    /// The bug this guards: a sub-team that ended during its parent's wrap-up was taken for a unit handing off at the
    /// wrap-up, so it ended as partial and its work was thrown away. It ran on its own budget: its check and merge run.
    #[test]
    fn a_sub_team_that_ends_during_the_wrap_up_is_checked_and_merged() {
        let root = scratch("wrap-ends");
        let s = with(team_unit("s", Some(50)), |u| u.status = "running".into());
        let t = team(&root, Plan { units: vec![s, status(unit("a", &[]), "running")], ..with_review(Vec::new()) });
        t.wrapping.store(true, Ordering::Relaxed);
        assert_eq!(t.after_run("s", "The sub-team found two bugs.", &root), None, "on to its check");
        assert_eq!(at(&t, "s").status, "running");
        assert_eq!(t.after_run("a", "handoff: half done", &root).as_deref(), Some(engine::WITHDRAWN), "a unit one agent does hands off");
        assert_eq!(at(&t, "a").status, "partial");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A running unit at the wrap-up is told to hand off; after 2 more requests it ends as partial — marked before it is
    /// stopped, so the engine never retries it — and its handoff is kept for the last units.
    #[test]
    fn a_wrap_up_ends_running_units_as_partial_with_their_handoff() {
        let root = scratch("wrap");
        let agent = crate::registry::new_id();
        let mut handle = crate::registry::Handle::start(&agent, crate::registry::Kind::Member, None, "a", "m");
        let a = with(status(unit("a", &[]), "running"), |u| u.agent = agent.clone());
        let last = with(unit("z", &[]), |u| u.last = true);
        let t = team(&root, Plan { budget: 40, units: vec![a, unit("b", &["a"]), unit("c", &[]), last], spec: strict(OnFail::Stop), ..Plan::default() });
        let flag = Arc::new(AtomicBool::new(false));
        t.stops.lock().unwrap().insert(("a".into(), "m".into()), flag.clone());
        t.track(&agent, "a");
        for _ in 0..27 {
            handle.spent(1, 1);
        }
        t.meter();
        assert!(!t.wrapping.load(Ordering::Relaxed), "30 outside the reserve of 10; 3 left");
        handle.spent(1, 1);
        handle.spent(1, 1);
        t.meter();
        assert!(t.wrapping.load(Ordering::Relaxed) && t.cause() == StopCause::Budget && !t.stop.load(Ordering::Relaxed), "a wrap-up, not a stop");
        assert!(at(&t, "b").status == "dropped" && at(&t, "c").status == "dropped", "units not started are dropped");
        let (mail, _) = crate::registry::inbox(&agent, 0);
        assert!(mail.iter().any(|m| m.text.contains("hand off")), "a is told to hand off");
        assert_eq!(at(&t, "a").status, "running", "it has 2 requests to do so");
        handle.spent(1, 1);
        handle.spent(1, 1);
        t.meter();
        assert!(at(&t, "a").status == "partial" && flag.load(Ordering::Relaxed), "partial first, then stopped");
        assert_eq!(t.after_run("a", "handoff: half of it, the rest is in x.rs", &root).as_deref(), Some(engine::WITHDRAWN));
        assert!(at(&t, "a").handoff.contains("half of it"));
        assert!(std::fs::read_to_string(t.handoff_path("a")).unwrap().contains("half of it"), "kept whole in the team's folder");
        t.untrack(&agent, 31);
        let next = t.settled(&Job::new("a", "a", vec!["m".into()]), None);
        assert_eq!(at(&t, "a").status, "partial", "partial is not a give-up");
        assert!(!t.stop.load(Ordering::Relaxed), "so on_fail: stop did not fire");
        assert_eq!(next.iter().map(|j| j.key.clone()).collect::<Vec<_>>(), ["z"], "the last unit runs");
        let z = at(&t, "z");
        let prompt = t.unit_prompt(&z, None, &root);
        assert!(prompt.contains("half of it") && prompt.contains("partial") && prompt.contains("a.md"), "{prompt}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_unit_at_its_cap_is_checked_on_its_handoff_then_gives_up() {
        use crate::team::unit_cap;
        let four = Plan { budget: 200, units: vec![unit("a", &[]), unit("b", &[]), unit("c", &[]), unit("d", &[])], spec: strict(OnFail::Stop), ..Plan::default() };
        assert_eq!(unit_cap(&four, &four.units[0]), 100, "half the budget when more than one unit is planned");
        assert_eq!(unit_cap(&four, &with(unit("e", &[]), |u| u.budget = Some(30))), 30, "unless the unit says");
        let sub = Plan { units: vec![unit("a", &[]), unit("b", &[]), with(unit("s", &[]), |u| { u.recipe = "review".into(); u.budget = Some(100) })], ..four.clone() };
        assert_eq!(unit_cap(&sub, &sub.units[0]), 50, "a sub-team's budget is handed down first, then half of the rest");
        assert_eq!(unit_cap(&Plan { budget: 40, ..four.clone() }, &four.units[0]), 20, "at least 20");

        let root = scratch("cap");
        let agent = crate::registry::new_id();
        let mut handle = crate::registry::Handle::start(&agent, crate::registry::Kind::Member, None, "a", "m");
        let mut plan = four.clone();
        plan.spec = strict(OnFail::Continue);
        plan.units[0] = with(status(unit("a", &[]), "running"), |u| u.agent = agent.clone());
        plan.units[1] = unit("b", &["a"]);
        let t = team(&root, plan);
        t.track(&agent, "a");
        for _ in 0..100 {
            handle.spent(1, 1);
        }
        t.meter();
        assert_eq!(t.notices.lock().unwrap().get("a").map(|n| n.1), Some(crate::team::Notice::Cap));
        assert!(!t.wrapping.load(Ordering::Relaxed), "a cap is the unit's, not the team's wrap-up");
        // It handed off: its check runs on what it did, as for any unit ...
        assert_eq!(t.after_run("a", "handoff: I got through half", &root), None, "a capped unit that handed off is checked");
        // ... and when that check fails, no further try starts (`attempt` sees the cap): it gives up with what it said.
        t.untrack(&agent, 100);
        t.settled(&Job::new("a", "a", vec!["m".into()]), None);
        let a = at(&t, "a");
        assert!(a.status == "gave up" && a.error.contains("cap of 100") && a.error.contains("got through half"), "{a:?}");
        assert_eq!(at(&t, "b").status, "dropped", "on_fail: continue drops what waits for it");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A unit that ends at once (`end_now`: a vote with nobody to vote) gives up when the engine settles it, keeping its
    /// reason, and `on_fail` applies.
    #[test]
    fn a_unit_that_ends_at_once_gives_up_and_on_fail_applies() {
        let root = scratch("now");
        let t = team(&root, Plan { units: vec![status(unit("u", &[]), "running"), unit("v", &["u"])], spec: strict(OnFail::Stop), ..Plan::default() });
        let job = Job::new("u", "u", vec!["m".into()]);
        assert_eq!(t.end_now("u", "nobody can vote on it"), engine::WITHDRAWN);
        t.skipped(&job, engine::WITHDRAWN);
        t.settled(&job, None);
        let u = at(&t, "u");
        assert!(u.status == "gave up" && u.error.contains("nobody can vote on it"), "{u:?}");
        assert!(t.stop.load(Ordering::Relaxed) && t.cause() == StopCause::OnFail, "on_fail applies");
        assert!(crate::team::unit_cap(&Plan { budget: 0, ..Plan::default() }, &unit("x", &[])) == u64::MAX, "no budget, no cap");
        let _ = std::fs::remove_dir_all(&root);
    }

    // --- Stops --------------------------------------------------------------------------------------------------

    #[test]
    fn a_stop_file_says_who_stopped_the_team() {
        let root = scratch("stopfile");
        let dir = root.join("team");
        assert_eq!(crate::team::requested_stop(&dir), None);
        crate::team::stop(&dir).unwrap();
        assert_eq!(crate::team::requested_stop(&dir), Some(StopCause::User));
        crate::team::kill(&dir);
        assert_eq!(crate::team::requested_stop(&dir), Some(StopCause::ConversationEnded));
        for (text, cause) in [("parent", StopCause::Parent), ("lost_race", StopCause::LostRace), ("nonsense", StopCause::User)] {
            std::fs::write(dir.join("stop"), text).unwrap();
            assert_eq!(crate::team::requested_stop(&dir), Some(cause));
        }
        // The first cause stands — but a stop ends a wrap-up, and one with no summary overrides any other.
        let t = team(&root, Plan::default());
        t.record_cause(StopCause::Budget);
        t.record_cause(StopCause::User);
        assert_eq!(t.cause(), StopCause::User);
        t.record_cause(StopCause::OnFail);
        assert_eq!(t.cause(), StopCause::User);
        t.record_cause(StopCause::ConversationEnded);
        assert_eq!(t.cause(), StopCause::ConversationEnded);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Each cause in the table: what it does to running and `last` units, and what the summary says. A team without a
    /// planner has its summary from bla; one stopped from outside gets one line and no model call.
    #[test]
    fn each_stop_cause_does_what_it_says() {
        let end = |cause: Option<StopCause>, killed: bool| {
            let root = scratch("cause");
            let last = with(unit("z", &[]), |u| u.last = true);
            let a = with(status(unit("a", &[]), "done"), |u| u.handoff = "a found the bug at x.rs:3".into());
            let t = team(&root, Plan { units: vec![a, status(unit("b", &[]), "running"), last], spec: strict(OnFail::Stop), ..Plan::default() });
            *t.failed_on.lock().unwrap() = "b gave up: tests failed".into();
            if let Some(c) = cause {
                t.stop_with(c);
            }
            t.killed.store(killed, Ordering::Relaxed);
            let out = ready(&t.plan.lock().unwrap(), &t.moment());
            super::super::finish(&t);
            let p = t.plan.lock().unwrap().clone();
            let _ = std::fs::remove_dir_all(&root);
            (out, p)
        };
        for cause in [StopCause::OnFail, StopCause::User, StopCause::Budget] {
            let (out, p) = end(Some(cause), false);
            assert!(out.start.is_empty(), "{cause:?}: nothing starts, the last unit included");
            assert_eq!(p.stop_cause, Some(cause));
            assert!(p.finished && p.units.iter().all(Unit::ended), "{cause:?}: every unit ended: {:?}", p.units);
            assert!(p.unit("z").unwrap().status == "dropped" && p.unit("z").unwrap().error.contains("before it started"));
            assert!(p.summary.contains("a found the bug"), "{cause:?}: bla's summary has the handoffs: {}", p.summary);
            assert_eq!(p.summary.contains("The user stopped the team"), cause == StopCause::User, "only the user's stop says so: {}", p.summary);
        }
        let (_, p) = end(Some(StopCause::OnFail), false);
        assert!(p.summary.starts_with("The team stopped because b gave up: tests failed"), "{}", p.summary);
        let (_, p) = end(Some(StopCause::Budget), false);
        assert!(p.summary.starts_with("The team's request budget ran out"), "{}", p.summary);
        // Stopped from outside: one line by bla.
        for (cause, killed, says) in [(None, true, "with its conversation"), (Some(StopCause::Parent), false, "works for stopped"), (Some(StopCause::LostRace), false, "won the race")] {
            let (_, p) = end(cause, killed);
            assert!(p.summary.contains(says) && p.summary.ends_with("1 of 3 units were done.") && !p.summary.contains('\n'), "{}", p.summary);
        }
    }

    // --- Split --------------------------------------------------------------------------------------------------

    /// The original's own check runs once, when all its parts are done, and decides: passes, done; fails, it gave up and
    /// `on_fail` applies, its merged parts staying merged.
    #[test]
    fn a_split_units_own_check_runs_once_after_its_parts() {
        if cfg!(windows) {
            return;
        }
        let root = scratch("split");
        let count = root.join("count.txt");
        let cmd = format!("echo x >> {}", count.display());
        let part = |id: &str, h: &str| with(status(unit(id, &[]), "done"), |u| u.handoff = h.into());
        let a = with(status(unit("a", &[]), "split"), |u| {
            u.parts = vec!["a1".into(), "a2".into()];
            u.check = cmd.clone();
        });
        let b = with(status(unit("b", &[]), "split"), |u| {
            u.parts = vec!["b1".into()];
            u.check = "false".into();
        });
        let plan = Plan {
            task: format!("check with `{cmd}` and `false`"),
            units: vec![a, part("a1", "first half"), part("a2", "second half"), b, part("b1", "all of b"), unit("c", &["a"]), unit("d", &["b"])],
            spec: strict(OnFail::Continue),
            ..Plan::default()
        };
        let t = team(&root, plan);
        assert!(ready(&t.plan.lock().unwrap(), &t.moment()).start.is_empty(), "c waits for a, which is split, not done");
        std::thread::scope(|scope| {
            scope.spawn(|| t.verify_splits());
            scope.spawn(|| t.verify_splits());
        });
        assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1, "the original's check ran once");
        let a = at(&t, "a");
        assert!(a.status == "done" && a.handoff.contains("first half") && a.handoff.contains("second half"), "{a:?}");
        let b = at(&t, "b");
        assert!(b.status == "gave up" && b.error.contains("own check failed"), "{b:?}");
        assert_eq!(at(&t, "b1").status, "done", "its part stays done");
        let started: Vec<String> = t.take_ready().into_iter().map(|j| j.key).collect();
        assert_eq!(started, ["c"]);
        assert_eq!(at(&t, "d").status, "dropped", "on_fail: continue");
        // A part that ends without passing drops the original, and what waits for it.
        let plan = Plan { units: vec![with(status(unit("x", &[]), "split"), |u| u.parts = vec!["x1".into(), "x2".into()]), status(unit("x1", &[]), "dropped"), unit("x2", &[]), unit("y", &["x"])], ..Plan::default() };
        let r = ready(&plan, &moment());
        assert!(r.drop.iter().any(|(id, why)| id == "x" && why.contains("x1 was dropped")) && r.drop.iter().any(|(id, _)| id == "y"), "{r:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    // --- Strict -------------------------------------------------------------------------------------------------

    #[test]
    fn a_strict_team_has_no_planner_to_wake_and_bla_writes_its_summary() {
        let root = scratch("strict");
        let spec: Spec = serde_json::from_str(
            r#"{"roles": {"prover": {"type": "worker", "brief": "Prove it."}},
                "units": [{"id": "p", "role": "prover", "check": "none", "goal": "By induction."},
                          {"id": "w", "type": "explore", "last": true, "check": "none", "goal": "Explain it."}],
                "planner": false}"#,
        )
        .unwrap();
        let t = team(&root, Plan { units: crate::recipe::fixed_units(&spec), spec: Some(spec), ..Plan::default() });
        assert!(!t.has_planner());
        assert!(t.wake_planner("anything").is_empty());
        assert!(t.plan.lock().unwrap().planner.is_empty() && t.turns.load(Ordering::Relaxed) == 0, "no planner ran");
        assert_eq!(t.with_planner(&[]), ["user"], "nothing is posted to a planner");
        assert_eq!(t.take_ready().iter().map(|j| j.key.clone()).collect::<Vec<_>>(), ["p"]);
        t.with_plan(|p| {
            let u = p.unit_mut("p").unwrap();
            u.status = "done".into();
            u.handoff = "proved by induction on n".into();
        });
        assert_eq!(t.take_ready().iter().map(|j| j.key.clone()).collect::<Vec<_>>(), ["w"]);
        t.with_plan(|p| {
            let u = p.unit_mut("w").unwrap();
            u.status = "done".into();
            u.handoff = "In plain words: it grows by one each step.".into();
        });
        assert!(t.over());
        super::super::finish(&t);
        let p = t.plan.lock().unwrap().clone();
        assert_eq!(p.stop_cause, Some(StopCause::Finished));
        assert!(p.summary.starts_with("Every unit ended."), "{}", p.summary);
        assert!(p.summary.contains("proved by induction") && p.summary.contains("w (done):\nIn plain words"), "the last unit's answer is always there: {}", p.summary);
        let _ = std::fs::remove_dir_all(&root);
    }
}
