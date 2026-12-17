//! Hands jobs to several models at once: the scheduler `bla audit` grew, kept apart from what an audit's jobs are so
//! other work (agent teams) can share it.
//!
//! A job names the models that may do it, in order of preference; the first with room does it. At most
//! `Limits::per_model` jobs run on one model at a time. Every job settles once, with the model that did it and its
//! answer, or with nothing when it gave up. What happens on the way:
//!
//! - a model that loops (`rules::LoopGuard`, [`LOOPING`]), hangs ([`TOO_LONG`]) or stalls (`Limits::stall`) hands
//!   the job to its next model and stays in the run;
//! - a network error makes everyone wait (`rules::network_backoff`), and the job goes back to the front;
//! - a rate limit (HTTP 429) is a wait, not a failure. The model runs one job at a time until it has answered again,
//!   and nothing is sent to it while `pace` says it is held. A short hold is waited out, a long one
//!   (over `pace::PATIENCE`) sends the job to its next model. A held model is never retried in a loop: Blablador
//!   locks out a client that keeps hammering it;
//! - any other error sets the model aside for the rest of the run and the job goes to its next model;
//! - when the queue is empty and a job has run far longer than the others (`rules::race_after`), an idle model of
//!   another family takes a copy of it: the first answer wins and the other attempt is stopped;
//! - an answer can be checked (`Exec::check`). A failed check is tried again up to `Job::tries` times, with the
//!   error carried to the next model; then, with `Job::widen`, two other models try at once and the first to pass
//!   wins;
//! - a job waits for the jobs named in `Job::after`, and gives up if one of them did;
//! - once `Limits::budget_requests` requests are spent, no new attempt starts and what is left gives up;
//! - the caller may hold an attempt back where the engine cannot see (`Exec::admit`, then `Exec::ended`): a team's
//!   own slots, and attempts on the same model in the other processes of its tree;
//! - `Exec::settled` may hand back new jobs, which join the queue.

use crate::util;
use blablador_models::audit as rules;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What an attempt says when its model kept making the same tool call: the job goes to another model.
pub const LOOPING: &str = "went round in circles";
/// What an attempt says when it ran past a limit of its own: the job goes to another model.
pub const TOO_LONG: &str = "took too long";
/// What an attempt returns when its job is no longer wanted — another unit already settled what it was for. The job
/// gives up at once: no retry, no other model, and the model is not blamed for it.
pub const WITHDRAWN: &str = "no longer needed";

/// How long a pace reading is trusted before the file is read again.
const PACE_FRESH: Duration = Duration::from_secs(1);
/// How long a rate-limited model is held when neither the error nor the pace file says: the gateway's own window.
const DEFAULT_HOLD: u64 = 60;

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub key: String,
    pub label: String,
    /// In order of preference; the first with room does it.
    pub models: Vec<String>,
    /// Keys of jobs that must have settled with an answer first.
    pub after: Vec<String>,
    /// How many answers may fail their check before the job gives up (or widens). At least one try is made.
    pub tries: u32,
    /// After `tries` failed checks, two models not tried yet work at once; the first to pass wins.
    pub widen: bool,
    /// Whether an idle model may race a straggler. Only for jobs that change nothing.
    pub race: bool,
}

impl Job {
    /// A job with no dependencies, one try, no widening, and racing allowed: what an audit runs.
    pub fn new(key: impl Into<String>, label: impl Into<String>, models: Vec<String>) -> Job {
        Job { key: key.into(), label: label.into(), models, after: Vec::new(), tries: 1, widen: false, race: true }
    }
}

/// What the work is: the engine decides who does what and when, this does it.
pub trait Exec: Sync {
    /// One try. `carry` is the previous failed check's error, to hand to the agent. The attempt should end soon after
    /// `stop` is set. Returns (answer, tokens, requests).
    fn attempt(&self, job: &Job, model: &str, carry: Option<&str>, stop: &AtomicBool) -> Result<(String, u64, u64), String>;
    /// After a successful attempt: Ok = accepted; Err(text) = check failed, text is the error to carry.
    fn check(&self, _job: &Job, _model: &str, _answer: &str) -> Result<(), String> {
        Ok(())
    }
    /// The job is settled: Some((model, answer)) if accepted, None if it gave up. May return new jobs to enqueue.
    fn settled(&self, job: &Job, result: Option<(String, String)>) -> Vec<Job>;
    /// A line about the run, for whoever watches it.
    fn say(&self, text: &str);
    /// A line worth keeping with the run's events (a model taking over, waiting, failing). Defaults to `say`.
    fn tell(&self, text: &str) {
        self.say(text)
    }
    /// False for a model the caller already set aside (an earlier run of the same work found it broken).
    fn usable(&self, _model: &str) -> bool {
        true
    }
    /// A model failed outright (down, refusing, out of quota) and sits out the rest of this run.
    fn failed(&self, job: &Job, model: &str, error: &str) {
        self.tell(&format!("  {model} failed on {}: {}; it sits out the rest of this run", job.label, util::clip(error, 160)));
    }
    /// The job gives up without an answer, for `why`. `settled(job, None)` follows.
    fn skipped(&self, job: &Job, why: &str) {
        self.say(&format!("  skipped {}: {why}", job.label));
    }
    /// Asked once the engine has chosen `model` for an attempt of `job` and its own limits leave room: false holds the
    /// attempt back for now, as if the model were full. A team uses it for what the engine cannot see — slots it counts
    /// itself, and attempts on the model in other processes of its tree. Every true is followed by `ended`.
    fn admit(&self, _job: &Job, _model: &str) -> bool {
        true
    }
    /// The attempt `admit` let start has ended, whatever its result.
    fn ended(&self, _job: &Job, _model: &str) {}
}

pub struct Limits {
    /// Attempts at a time.
    pub workers: usize,
    /// Attempts at a time on one model; 0 for no limit (a rate limit still throttles it).
    pub per_model: usize,
    /// An attempt with no answer after this long is stopped and the job goes to its next model.
    pub stall: Option<Duration>,
    /// Requests the whole run may spend.
    pub budget_requests: Option<u64>,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { workers: 4, per_model: 2, stall: None, budget_requests: None }
    }
}

/// True when `error` is the gateway refusing over its rate limit. See `rules::is_rate_limit`.
pub fn is_rate_limit(error: &str) -> bool {
    rules::is_rate_limit(error)
}

/// The wait a rate-limit error names ("Try again in 30s."), if it names one.
fn retry_after(error: &str) -> Option<u64> {
    let lower = error.to_ascii_lowercase();
    let rest = &lower[lower.find("try again in ")? + "try again in ".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// A job as it moves through the queue: what it has been through so far.
#[derive(Clone)]
struct Entry {
    job: Job,
    carry: Option<String>,
    failed_checks: u32,
    /// Models whose answers failed the check.
    tried: Vec<String>,
    widened: bool,
    /// When widening: the models to start at once.
    launch: Vec<String>,
}

impl Entry {
    fn new(job: Job) -> Entry {
        Entry { job, carry: None, failed_checks: 0, tried: Vec::new(), widened: false, launch: Vec::new() }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Why {
    /// Another attempt answered first.
    Beaten,
    /// No answer for `Limits::stall`.
    Stalled,
}

struct Attempt {
    id: u64,
    model: String,
    stop: Arc<AtomicBool>,
    started: Instant,
    /// Answered; its answer is being checked, so it is not stalling.
    checking: bool,
    why: Option<Why>,
}

/// A job on the way: when it started, its attempts, whether a straggler copy was sent, models still to start
/// (widening), and whether it has its answer.
struct Flight {
    entry: Entry,
    started: Instant,
    attempts: Vec<Attempt>,
    raced: bool,
    settled: bool,
    pending: Vec<String>,
}

/// Whether a model can take an attempt now.
#[derive(PartialEq)]
enum Free {
    Go,
    Full,
    /// Under a short hold: worth waiting for.
    Wait,
    /// Under a hold too long to sit through.
    Elsewhere,
    Unusable,
}

#[derive(Default)]
struct Sched {
    queue: VecDeque<Entry>,
    load: BTreeMap<String, usize>,
    flights: BTreeMap<String, Flight>,
    /// Seconds the answered jobs took, for `rules::race_after`.
    took: Vec<u64>,
    /// Network errors in a row, and when to try again: while the connection is down every worker waits.
    offline: (u32, Option<Instant>),
    /// Settled keys, and whether each got its answer.
    done: BTreeMap<String, bool>,
    set_aside: BTreeSet<String>,
    /// Models refused over their rate limit in this run: one attempt at a time until one answers again.
    throttled: BTreeSet<String>,
    /// Holds this run saw itself, for when the pace file has none.
    holds: BTreeMap<String, Instant>,
    pace: BTreeMap<String, (Instant, Option<Duration>)>,
    spent: u64,
    /// Settlements whose `settled` call is still running: it may add jobs.
    settling: usize,
    /// Jobs ever queued: workers past this many never race, so one job never has a spare worker racing it.
    known: usize,
    next_id: u64,
    alive: usize,
}

/// What a worker does next.
enum Step {
    Exit,
    Idle,
    Give(Job, String),
    Run { job: Job, model: String, carry: Option<String>, id: u64, stop: Arc<AtomicBool>, note: Option<String> },
}

/// Things to say or do once the lock is let go.
enum Out {
    Say(String),
    Tell(String),
    Failed(Job, String, String),
    Give(Job, String),
    Accept(Job, String, String),
}

struct Engine<'a> {
    limits: &'a Limits,
    cancel: &'a AtomicBool,
    exec: &'a dyn Exec,
    s: Mutex<Sched>,
}

/// Runs `jobs` until each has settled, the run is cancelled, or the budget is spent.
pub fn run(jobs: Vec<Job>, limits: &Limits, cancel: &AtomicBool, exec: &dyn Exec) {
    let total = jobs.len();
    let workers = limits.workers.max(1);
    let sched = Sched { known: total, alive: workers, queue: jobs.into_iter().map(Entry::new).collect(), ..Default::default() };
    let e = Engine { limits, cancel, exec, s: Mutex::new(sched) };
    std::thread::scope(|scope| {
        for i in 0..workers {
            let e = &e;
            scope.spawn(move || {
                e.work(i);
                e.s.lock().unwrap().alive -= 1;
            });
        }
        if let Some(stall) = limits.stall {
            let e = &e;
            scope.spawn(move || e.watch(stall));
        }
    });
}

impl Engine<'_> {
    fn work(&self, me: usize) {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return;
            }
            let step = self.next(me);
            match step {
                Step::Exit => return,
                Step::Idle => std::thread::sleep(Duration::from_millis(300)),
                Step::Give(job, why) => self.give(job, &why),
                Step::Run { job, model, carry, id, stop, note } => {
                    if let Some(n) = note {
                        self.exec.tell(&n);
                    }
                    let result = self.exec.attempt(&job, &model, carry.as_deref(), &stop);
                    if !self.after(job, model, id, result) {
                        return;
                    }
                }
            }
        }
    }

    /// Stops attempts that have gone `stall` without an answer.
    fn watch(&self, stall: Duration) {
        loop {
            {
                let mut s = self.s.lock().unwrap();
                if s.alive == 0 {
                    return;
                }
                for fl in s.flights.values_mut() {
                    for a in fl.attempts.iter_mut().filter(|a| a.why.is_none() && !a.checking && a.started.elapsed() >= stall) {
                        a.why = Some(Why::Stalled);
                        a.stop.store(true, Ordering::Relaxed);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn give(&self, job: Job, why: &str) {
        self.exec.skipped(&job, why);
        self.settle(job, None);
    }

    /// Calls `settled` and queues whatever it hands back. The settlement was counted in `settling` under the lock.
    fn settle(&self, job: Job, result: Option<(String, String)>) {
        let more = self.exec.settled(&job, result);
        let mut s = self.s.lock().unwrap();
        s.known += more.len();
        s.queue.extend(more.into_iter().map(Entry::new));
        s.settling -= 1;
    }

    fn spent(&self, s: &Sched) -> bool {
        self.limits.budget_requests.is_some_and(|b| s.spent >= b)
    }

    /// How long `model` is expected to refuse: the pace file (shared with every agent on the key) or what this run
    /// was told itself, whichever is longer.
    fn held(s: &mut Sched, model: &str) -> Option<Duration> {
        let now = Instant::now();
        let mine = s.holds.get(model).and_then(|until| until.checked_duration_since(now));
        let shared = match s.pace.get(model) {
            Some((at, left)) if at.elapsed() < PACE_FRESH => left.map(|d| d.saturating_sub(at.elapsed())),
            _ => {
                let left = crate::pace::held_for(model);
                s.pace.insert(model.to_string(), (now, left));
                left
            }
        };
        mine.into_iter().chain(shared).max().filter(|d| !d.is_zero())
    }

    fn free(&self, s: &mut Sched, model: &str) -> Free {
        if s.set_aside.contains(model) || !self.exec.usable(model) {
            return Free::Unusable;
        }
        match Self::held(s, model) {
            Some(d) if d.as_secs() > crate::pace::PATIENCE => return Free::Elsewhere,
            Some(_) => return Free::Wait,
            None => {}
        }
        // 0: no limit of bla's own; a rate limit still throttles the model to one.
        let cap = if s.throttled.contains(model) {
            1
        } else if self.limits.per_model == 0 {
            usize::MAX
        } else {
            self.limits.per_model
        };
        if s.load.get(model).copied().unwrap_or(0) < cap {
            Free::Go
        } else {
            Free::Full
        }
    }

    /// Starts an attempt of `key`'s flight (making one for `entry` if there is none) on `model`.
    fn launch(s: &mut Sched, entry: Entry, model: &str, pending: Vec<String>) -> Step {
        *s.load.entry(model.to_string()).or_default() += 1;
        s.next_id += 1;
        let id = s.next_id;
        let stop = Arc::new(AtomicBool::new(false));
        let key = entry.job.key.clone();
        let fl = s.flights.entry(key).or_insert_with(|| Flight { entry, started: Instant::now(), attempts: Vec::new(), raced: false, settled: false, pending });
        fl.attempts.push(Attempt { id, model: model.to_string(), stop: stop.clone(), started: Instant::now(), checking: false, why: None });
        Step::Run { job: fl.entry.job.clone(), model: model.to_string(), carry: fl.entry.carry.clone(), id, stop, note: None }
    }

    /// What `me` does next: a second model for a widening job, the first queued job one of whose models has room, or
    /// (with the queue empty) a straggler to race.
    fn next(&self, me: usize) -> Step {
        let mut guard = self.s.lock().unwrap();
        let s = &mut *guard;
        if s.queue.is_empty() && s.flights.is_empty() && s.settling == 0 {
            return Step::Exit;
        }
        if s.offline.1.is_some_and(|until| Instant::now() < until) {
            return Step::Idle;
        }
        let spent = self.spent(s);

        // Widening jobs start their second model as soon as it has room.
        let widening: Vec<String> = s.flights.iter().filter(|(_, f)| !f.pending.is_empty()).map(|(k, _)| k.clone()).collect();
        for key in widening {
            let pending = s.flights[&key].pending.clone();
            let mut keep = Vec::new();
            let mut start = None;
            for m in pending {
                let free = if spent || s.flights[&key].settled { Free::Unusable } else { self.free(s, &m) };
                match free {
                    Free::Unusable => {}
                    Free::Go if start.is_none() && self.exec.admit(&s.flights[&key].entry.job, &m) => start = Some(m),
                    _ => keep.push(m),
                }
            }
            let fl = s.flights.get_mut(&key).unwrap();
            fl.pending = keep;
            if let Some(m) = start {
                let entry = fl.entry.clone();
                return Self::launch(s, entry, &m, Vec::new());
            }
            // Its other models are gone and nothing runs: back to the queue it goes.
            if fl.pending.is_empty() && fl.attempts.is_empty() && !fl.settled {
                let fl = s.flights.remove(&key).unwrap();
                let mut entry = fl.entry;
                entry.launch.clear();
                s.queue.push_front(entry);
            }
        }

        for i in 0..s.queue.len() {
            if spent {
                let entry = s.queue.remove(i).unwrap();
                s.done.insert(entry.job.key.clone(), false);
                s.settling += 1;
                return Step::Give(entry.job, "the request budget is spent".into());
            }
            let (after, candidates) = {
                let entry = &s.queue[i];
                (entry.job.after.clone(), if entry.launch.is_empty() { entry.job.models.clone() } else { entry.launch.clone() })
            };
            let mut blocked = false;
            let mut failed = None;
            for k in &after {
                match s.done.get(k) {
                    Some(true) => {}
                    Some(false) => {
                        failed = Some(k.clone());
                        break;
                    }
                    None => blocked = true,
                }
            }
            if let Some(k) = failed {
                let entry = s.queue.remove(i).unwrap();
                s.done.insert(entry.job.key.clone(), false);
                s.settling += 1;
                return Step::Give(entry.job, format!("it needs {k}, which gave up"));
            }
            if blocked {
                continue;
            }
            let mut usable = 0;
            let mut chosen = None;
            let job = s.queue[i].job.clone();
            for m in &candidates {
                match self.free(s, m) {
                    Free::Unusable => continue,
                    // Room here, but not where the caller counts (`Exec::admit`): as if full.
                    Free::Go if !self.exec.admit(&job, m) => usable += 1,
                    Free::Go => {
                        usable += 1;
                        chosen = Some(m.clone());
                        break;
                    }
                    // Its preferred model is back soon: it waits for it rather than going down the list.
                    Free::Wait => {
                        usable += 1;
                        break;
                    }
                    Free::Full | Free::Elsewhere => usable += 1,
                }
            }
            if usable == 0 {
                let entry = s.queue.remove(i).unwrap();
                s.done.insert(entry.job.key.clone(), false);
                s.settling += 1;
                return Step::Give(entry.job, "none of its models is available".into());
            }
            if let Some(m) = chosen {
                let entry = s.queue.remove(i).unwrap();
                let pending: Vec<String> = entry.launch.iter().filter(|x| **x != m).cloned().collect();
                return Self::launch(s, entry, &m, pending);
            }
        }

        if s.queue.is_empty() {
            // Workers past the number of jobs never race: a lone job is not raced by the run's spare workers.
            if spent || me >= s.known {
                return Step::Idle;
            }
            // Race a straggler.
            let after = Duration::from_secs(rules::race_after(&s.took));
            let stragglers: Vec<String> = s
                .flights
                .iter()
                .filter(|(_, f)| f.entry.job.race && !f.raced && !f.settled && f.pending.is_empty() && !f.attempts.is_empty() && f.started.elapsed() >= after)
                .map(|(k, _)| k.clone())
                .collect();
            for key in stragglers {
                let (job, busy) = {
                    let fl = &s.flights[&key];
                    (fl.entry.job.clone(), fl.attempts.iter().map(|a| rules::family(&a.model)).collect::<Vec<_>>())
                };
                let Some(m) = job.models.iter().find(|m| !busy.contains(&rules::family(m)) && self.free(s, m) == Free::Go && self.exec.admit(&job, m)).cloned() else { continue };
                let fl = s.flights.get_mut(&key).unwrap();
                fl.raced = true;
                let first = fl.attempts.first().map(|a| a.model.clone()).unwrap_or_default();
                let note = format!("  {first} has been on {} for {} min; {m} takes it on as well, the first answer counts", fl.entry.job.label, fl.started.elapsed().as_secs() / 60);
                let entry = fl.entry.clone();
                return match Self::launch(s, entry, &m, Vec::new()) {
                    Step::Run { job, model, carry, id, stop, .. } => Step::Run { job, model, carry, id, stop, note: Some(note) },
                    other => other,
                };
            }
        } else if s.flights.is_empty() && s.settling == 0 && !s.queue.iter().any(|e| e.job.after.iter().all(|k| s.done.contains_key(k))) {
            // Everything left waits on a job that is not coming (never queued, or waiting on it in turn).
            let entry = s.queue.pop_front().unwrap();
            let missing: Vec<String> = entry.job.after.iter().filter(|k| !s.done.contains_key(*k)).cloned().collect();
            s.done.insert(entry.job.key.clone(), false);
            s.settling += 1;
            return Step::Give(entry.job, format!("it waits on {}, which never finished", missing.join(", ")));
        }
        Step::Idle
    }

    /// Deals with an attempt that ended. False when the worker should stop (the run was cancelled).
    fn after(&self, job: Job, model: String, id: u64, result: Result<(String, u64, u64), String>) -> bool {
        // Before anything else, and outside the lock: what `admit` let start has ended.
        self.exec.ended(&job, &model);
        let mut outs = Vec::new();
        let keep_going = {
            let mut guard = self.s.lock().unwrap();
            let s = &mut *guard;
            if let Some(n) = s.load.get_mut(&model) {
                *n = n.saturating_sub(1);
            }
            if let Ok((_, _, requests)) = &result {
                s.spent += requests;
            }
            match result {
                Ok((answer, _, _)) => {
                    let fl = s.flights.get_mut(&job.key).expect("flight");
                    if fl.settled {
                        Self::drop_attempt(s, &job.key, id);
                        outs.push(Out::Say(format!("  {model} finished {} too; the first answer is kept", job.label)));
                    } else {
                        if let Some(a) = fl.attempts.iter_mut().find(|a| a.id == id) {
                            a.checking = true;
                        }
                        s.offline.0 = 0;
                        // It answered: a model slowed down by its rate limit is back to full speed.
                        s.throttled.remove(&model);
                        drop(guard);
                        let checked = self.exec.check(&job, &model, &answer);
                        let mut guard = self.s.lock().unwrap();
                        self.checked(&mut guard, &job, &model, id, answer, checked, &mut outs);
                    }
                    true
                }
                Err(e) => self.failed(s, &job, &model, id, e, &mut outs),
            }
        };
        self.flush(outs);
        keep_going
    }

    fn drop_attempt(s: &mut Sched, key: &str, id: u64) -> Option<Attempt> {
        let fl = s.flights.get_mut(key)?;
        let i = fl.attempts.iter().position(|a| a.id == id)?;
        let a = fl.attempts.remove(i);
        if fl.attempts.is_empty() && fl.pending.is_empty() && fl.settled {
            s.flights.remove(key);
        }
        Some(a)
    }

    #[allow(clippy::too_many_arguments)]
    fn checked(&self, s: &mut Sched, job: &Job, model: &str, id: u64, answer: String, checked: Result<(), String>, outs: &mut Vec<Out>) {
        let fl = s.flights.get_mut(&job.key).expect("flight");
        if fl.settled {
            Self::drop_attempt(s, &job.key, id);
            outs.push(Out::Say(format!("  {model} finished {} too; the first answer is kept", job.label)));
            return;
        }
        match checked {
            Ok(()) => {
                fl.settled = true;
                fl.pending.clear();
                let took = fl.started.elapsed().as_secs();
                for a in fl.attempts.iter_mut().filter(|a| a.id != id) {
                    a.why = Some(Why::Beaten);
                    a.stop.store(true, Ordering::Relaxed);
                }
                let job = fl.entry.job.clone();
                s.took.push(took);
                s.done.insert(job.key.clone(), true);
                s.settling += 1;
                Self::drop_attempt(s, &job.key, id);
                outs.push(Out::Accept(job, model.to_string(), answer));
            }
            // Not a failed check: the job's other attempt already did it. Drop this attempt; give the job up only if
            // nothing else is left of it (the other attempt's result settles it otherwise).
            Err(e) if e == WITHDRAWN => {
                if let Some(i) = fl.attempts.iter().position(|a| a.id == id) {
                    fl.attempts.remove(i);
                }
                if !fl.attempts.is_empty() || !fl.pending.is_empty() || fl.settled {
                    Self::tidy(s, &job.key);
                    return;
                }
                let entry = s.flights.remove(&job.key).unwrap().entry;
                s.done.insert(entry.job.key.clone(), false);
                s.settling += 1;
                outs.push(Out::Give(entry.job, WITHDRAWN.to_string()));
            }
            Err(e) => {
                fl.entry.failed_checks += 1;
                fl.entry.tried.push(model.to_string());
                fl.entry.carry = Some(e.clone());
                let i = fl.attempts.iter().position(|a| a.id == id);
                if let Some(i) = i {
                    fl.attempts.remove(i);
                }
                if !fl.attempts.is_empty() || !fl.pending.is_empty() {
                    outs.push(Out::Tell(format!("  {model}'s answer to {} did not pass its check ({}); the other attempt goes on", job.label, util::clip(&e, 120))));
                    return;
                }
                let mut entry = s.flights.remove(&job.key).unwrap().entry;
                entry.launch.clear();
                if entry.failed_checks < entry.job.tries.max(1) {
                    // The next model in line tries, told what went wrong.
                    entry.job.models.retain(|m| m != model);
                    entry.job.models.push(model.to_string());
                    outs.push(Out::Tell(format!("  {model}'s answer to {} did not pass its check ({}); trying again", job.label, util::clip(&e, 120))));
                    s.queue.push_back(entry);
                } else if entry.job.widen && !entry.widened {
                    entry.widened = true;
                    let usable: Vec<String> = entry.job.models.iter().filter(|m| self.free(s, m) != Free::Unusable).cloned().collect();
                    let mut two: Vec<String> = usable.iter().filter(|m| !entry.tried.contains(m)).take(2).cloned().collect();
                    for m in &usable {
                        if two.len() < 2 && !two.contains(m) {
                            two.push(m.clone());
                        }
                    }
                    if two.is_empty() {
                        s.done.insert(entry.job.key.clone(), false);
                        s.settling += 1;
                        outs.push(Out::Give(entry.job, format!("its answers did not pass the check ({})", util::clip(&e, 120))));
                        return;
                    }
                    outs.push(Out::Tell(format!("  {} did not pass its check {} times; {} try it at once, the first to pass counts", job.label, entry.failed_checks, two.join(" and "))));
                    entry.launch = two;
                    s.queue.push_back(entry);
                } else {
                    s.done.insert(entry.job.key.clone(), false);
                    s.settling += 1;
                    outs.push(Out::Give(entry.job, format!("its answers did not pass the check ({})", util::clip(&e, 120))));
                }
            }
        }
    }

    /// An attempt that ended in an error. False when the run was cancelled.
    fn failed(&self, s: &mut Sched, job: &Job, model: &str, id: u64, e: String, outs: &mut Vec<Out>) -> bool {
        let rate_limited = is_rate_limit(&e);
        if rate_limited {
            // Never set aside, never hammered: one attempt at a time on it, and nothing until its hold is over.
            s.throttled.insert(model.to_string());
            let wait = retry_after(&e).unwrap_or(DEFAULT_HOLD);
            s.holds.insert(model.to_string(), Instant::now() + Duration::from_secs(wait));
            s.pace.remove(model);
        }
        let Some(fl) = s.flights.get_mut(&job.key) else { return true };
        let Some(i) = fl.attempts.iter().position(|a| a.id == id) else { return true };
        let attempt = fl.attempts.remove(i);
        if self.cancel.load(Ordering::Relaxed) {
            return false;
        }
        let others = !fl.attempts.is_empty() || !fl.pending.is_empty() || fl.settled;
        if attempt.why == Some(Why::Beaten) {
            outs.push(Out::Tell(format!("  another model answered {} first; {model} stops", job.label)));
            Self::tidy(s, &job.key);
            return true;
        }
        // The other attempt is still going (or already answered): no need to queue the job again.
        if others {
            outs.push(Out::Tell(format!("  {model} gave up on {} ({}); the other attempt goes on", job.label, util::clip(&e, 120))));
            Self::tidy(s, &job.key);
            return true;
        }
        let mut entry = s.flights.remove(&job.key).unwrap().entry;
        entry.launch.clear();
        if e == WITHDRAWN {
            s.done.insert(entry.job.key.clone(), false);
            s.settling += 1;
            outs.push(Out::Give(entry.job, WITHDRAWN.to_string()));
            return true;
        }
        if attempt.why == Some(Why::Stalled) || e == TOO_LONG || e == LOOPING {
            // Hung or going in circles, not broken: only this job moves to the next model; this one stays in the run.
            let why = if e == LOOPING { "kept repeating the same step" } else { "stopped answering" };
            outs.push(Out::Tell(format!("  {model} {why} on {}; another model takes this job", job.label)));
            entry.job.models.retain(|m| m != model);
            s.queue.push_back(entry);
        } else if rate_limited {
            let left = Self::held(s, model).unwrap_or_default().as_secs();
            if left > crate::pace::PATIENCE {
                outs.push(Out::Tell(format!("  {model} is over its rate limit for {left} s; {} goes to another model", job.label)));
                entry.job.models.retain(|m| m != model);
                entry.job.models.push(model.to_string());
            } else {
                outs.push(Out::Tell(format!("  {model} is over its rate limit; {} waits {left} s for it", job.label)));
            }
            s.queue.push_front(entry);
        } else if rules::is_network_error(&e) {
            // The connection, not the model: everyone waits, the job goes back to the front with its next model
            // first, and nothing is lost or set aside.
            if s.offline.1.is_none_or(|until| Instant::now() >= until) {
                s.offline.0 += 1;
                let wait = rules::network_backoff(s.offline.0);
                s.offline.1 = Some(Instant::now() + Duration::from_secs(wait));
                outs.push(Out::Tell(format!("  network trouble ({}); trying again in {wait} s, nothing is lost", util::clip(&e, 120))));
            }
            entry.job.models.retain(|m| m != model);
            entry.job.models.push(model.to_string());
            s.queue.push_front(entry);
        } else {
            // A model that errors (down, out of quota, refusing) is set aside for the rest of the run; the job goes
            // back for the next one.
            s.set_aside.insert(model.to_string());
            outs.push(Out::Failed(entry.job.clone(), model.to_string(), e));
            s.queue.push_back(entry);
        }
        true
    }

    fn tidy(s: &mut Sched, key: &str) {
        if s.flights.get(key).is_some_and(|f| f.attempts.is_empty() && f.pending.is_empty() && f.settled) {
            s.flights.remove(key);
        }
    }

    fn flush(&self, outs: Vec<Out>) {
        for o in outs {
            match o {
                Out::Say(t) => self.exec.say(&t),
                Out::Tell(t) => self.exec.tell(&t),
                Out::Failed(job, model, e) => self.exec.failed(&job, &model, &e),
                Out::Give(job, why) => self.give(job, &why),
                Out::Accept(job, model, answer) => self.settle(job, Some((model, answer))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Model names only one test uses: tests share one BLA_HOME, and with it the pace file.
    fn names(prefix: &str, n: usize) -> Vec<String> {
        let tag = util::random_hex(4);
        (0..n).map(|i| format!("{prefix}-{tag}-{i}")).collect()
    }

    type Script<'a> = dyn Fn(&Job, &str, Option<&str>, &AtomicBool) -> Result<(String, u64, u64), String> + Sync + 'a;
    type Checker<'a> = dyn Fn(&Job, &str, &str) -> Result<(), String> + Sync + 'a;
    type More<'a> = dyn Fn(&Job, &Option<(String, String)>) -> Vec<Job> + Sync + 'a;

    /// An Exec that runs a script instead of a model, and writes down what happened.
    struct Fake<'a> {
        script: &'a Script<'a>,
        checker: Option<&'a Checker<'a>>,
        more: Option<&'a More<'a>>,
        running: Mutex<BTreeMap<String, usize>>,
        peak: Mutex<BTreeMap<String, usize>>,
        attempts: Mutex<Vec<(String, String, Option<String>)>>,
        settled: Mutex<Vec<(String, Option<(String, String)>)>>,
        lines: Mutex<Vec<String>>,
        failed: Mutex<Vec<String>>,
    }

    impl<'a> Fake<'a> {
        fn new(script: &'a Script<'a>) -> Fake<'a> {
            Fake {
                script,
                checker: None,
                more: None,
                running: Mutex::default(),
                peak: Mutex::default(),
                attempts: Mutex::default(),
                settled: Mutex::default(),
                lines: Mutex::default(),
                failed: Mutex::default(),
            }
        }
        fn settled_keys(&self) -> Vec<String> {
            self.settled.lock().unwrap().iter().map(|(k, _)| k.clone()).collect()
        }
        fn result(&self, key: &str) -> Option<(String, String)> {
            self.settled.lock().unwrap().iter().find(|(k, _)| k == key).and_then(|(_, r)| r.clone())
        }
    }

    impl Exec for Fake<'_> {
        fn attempt(&self, job: &Job, model: &str, carry: Option<&str>, stop: &AtomicBool) -> Result<(String, u64, u64), String> {
            {
                let mut r = self.running.lock().unwrap();
                let n = r.entry(model.to_string()).or_default();
                *n += 1;
                let mut p = self.peak.lock().unwrap();
                let top = p.entry(model.to_string()).or_default();
                *top = (*top).max(*n);
            }
            self.attempts.lock().unwrap().push((job.key.clone(), model.to_string(), carry.map(String::from)));
            let out = (self.script)(job, model, carry, stop);
            *self.running.lock().unwrap().get_mut(model).unwrap() -= 1;
            out
        }
        fn check(&self, job: &Job, model: &str, answer: &str) -> Result<(), String> {
            self.checker.map_or(Ok(()), |c| c(job, model, answer))
        }
        fn settled(&self, job: &Job, result: Option<(String, String)>) -> Vec<Job> {
            let more = self.more.map(|m| m(job, &result)).unwrap_or_default();
            self.settled.lock().unwrap().push((job.key.clone(), result));
            more
        }
        fn say(&self, text: &str) {
            self.lines.lock().unwrap().push(text.to_string());
        }
        fn failed(&self, _job: &Job, model: &str, _error: &str) {
            self.failed.lock().unwrap().push(model.to_string());
        }
    }

    fn quick(ms: u64) -> impl Fn(&Job, &str, Option<&str>, &AtomicBool) -> Result<(String, u64, u64), String> + Sync {
        move |job, model, _, _| {
            std::thread::sleep(Duration::from_millis(ms));
            Ok((format!("{} by {model}", job.key), 10, 1))
        }
    }

    fn limits(workers: usize) -> Limits {
        Limits { workers, ..Default::default() }
    }

    #[test]
    fn no_model_runs_more_than_its_share_at_once() {
        let m = names("cap", 2);
        let script = quick(40);
        let fake = Fake::new(&script);
        let jobs: Vec<Job> = (0..10).map(|i| Job::new(format!("j{i}"), format!("job {i}"), m.clone())).collect();
        run(jobs, &limits(8), &AtomicBool::new(false), &fake);
        assert_eq!(fake.settled_keys().len(), 10);
        assert!(fake.settled.lock().unwrap().iter().all(|(_, r)| r.is_some()));
        let peak = fake.peak.lock().unwrap();
        assert!(peak.values().all(|n| *n <= 2), "{peak:?}");
        assert_eq!(peak.get(&m[0]), Some(&2), "the first model is used to its share");
    }

    #[test]
    fn a_job_waits_for_the_jobs_it_needs_and_gives_up_with_them() {
        let m = names("deps", 2);
        let script = |job: &Job, model: &str, _: Option<&str>, _: &AtomicBool| {
            std::thread::sleep(Duration::from_millis(if job.key == "a" { 80 } else { 5 }));
            if job.key == "bad" {
                Err("refused".to_string())
            } else {
                Ok((format!("{} by {model}", job.key), 0, 1))
            }
        };
        let fake = Fake::new(&script);
        let mut b = Job::new("b", "b", m.clone());
        b.after = vec!["a".into()];
        let mut c = Job::new("c", "c", m.clone());
        c.after = vec!["b".into(), "a".into()];
        let mut d = Job::new("d", "d", m.clone());
        d.after = vec!["bad".into()];
        let mut e = Job::new("e", "e", m.clone());
        e.after = vec!["nobody".into()];
        let jobs = vec![c, b, d, e, Job::new("a", "a", m.clone()), Job::new("bad", "bad", vec![m[0].clone()])];
        run(jobs, &limits(4), &AtomicBool::new(false), &fake);
        let order = fake.settled_keys();
        let at = |k: &str| order.iter().position(|x| x == k).unwrap_or_else(|| panic!("{k} never settled: {order:?}"));
        assert!(at("a") < at("b") && at("b") < at("c"), "{order:?}");
        assert!(fake.result("c").is_some());
        assert!(fake.result("bad").is_none());
        assert!(fake.result("d").is_none(), "a job whose dependency gave up gives up too");
        assert!(fake.result("e").is_none(), "a dependency that never comes does not hang the run");
        assert!(!fake.attempts.lock().unwrap().iter().any(|(k, _, _)| k == "d" || k == "e"), "they never ran");
        assert!(fake.lines.lock().unwrap().iter().any(|l| l.contains("skipped d") && l.contains("bad")));
    }

    #[test]
    fn a_failed_check_is_retried_with_its_error() {
        let m = names("retry", 3);
        let script = quick(1);
        let checks = AtomicUsize::new(0);
        let checker = |_: &Job, _: &str, _: &str| if checks.fetch_add(1, Ordering::SeqCst) < 2 { Err(format!("test {} failed", checks.load(Ordering::SeqCst))) } else { Ok(()) };
        let mut fake = Fake::new(&script);
        fake.checker = Some(&checker);
        let mut job = Job::new("fix", "fix", m.clone());
        job.tries = 3;
        job.race = false;
        run(vec![job], &limits(2), &AtomicBool::new(false), &fake);
        let attempts = fake.attempts.lock().unwrap().clone();
        assert_eq!(attempts.len(), 3, "{attempts:?}");
        assert_eq!(attempts[0].2, None);
        assert_eq!(attempts[1].2.as_deref(), Some("test 1 failed"), "the check's error goes to the next try");
        assert_eq!(attempts[2].2.as_deref(), Some("test 2 failed"));
        let models: Vec<&String> = attempts.iter().map(|a| &a.1).collect();
        assert_eq!(models, vec![&m[0], &m[1], &m[2]], "each try goes to the next model in line");
        assert_eq!(fake.result("fix").map(|r| r.0), Some(m[2].clone()));
    }

    #[test]
    fn out_of_tries_it_gives_up_without_widening() {
        let m = names("give", 3);
        let script = quick(1);
        let checker = |_: &Job, _: &str, _: &str| Err::<(), _>("still broken".to_string());
        let mut fake = Fake::new(&script);
        fake.checker = Some(&checker);
        let mut job = Job::new("fix", "fix", m.clone());
        job.tries = 2;
        run(vec![job], &limits(2), &AtomicBool::new(false), &fake);
        assert_eq!(fake.attempts.lock().unwrap().len(), 2);
        assert_eq!(fake.settled.lock().unwrap().clone(), vec![("fix".to_string(), None)]);
    }

    #[test]
    fn widening_runs_two_untried_models_and_the_first_to_pass_wins() {
        let m = names("widen", 4);
        // m[2] is slow and would pass; m[3] is quick and passes: m[3] wins and m[2] is stopped.
        let slow = m[2].clone();
        let script = move |job: &Job, model: &str, _: Option<&str>, stop: &AtomicBool| {
            if model == slow {
                for _ in 0..300 {
                    if stop.load(Ordering::Relaxed) {
                        return Err("stopped".to_string());
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            Ok((format!("{} by {model}", job.key), 0, 1))
        };
        let (first, second) = (m[0].clone(), m[1].clone());
        let checker = move |_: &Job, model: &str, _: &str| if model == first || model == second { Err(format!("{model} broke it")) } else { Ok(()) };
        let mut fake = Fake::new(&script);
        fake.checker = Some(&checker);
        let mut job = Job::new("fix", "fix", m.clone());
        job.tries = 2;
        job.widen = true;
        job.race = false;
        let started = Instant::now();
        run(vec![job], &limits(4), &AtomicBool::new(false), &fake);
        let attempts: Vec<String> = fake.attempts.lock().unwrap().iter().map(|a| a.1.clone()).collect();
        assert_eq!(&attempts[..2], &m[..2]);
        let mut widened = attempts[2..].to_vec();
        widened.sort();
        assert_eq!(widened, vec![m[2].clone(), m[3].clone()], "the two models not tried yet, at once");
        assert_eq!(fake.result("fix").map(|r| r.0), Some(m[3].clone()));
        assert!(started.elapsed() < Duration::from_secs(2), "the slow one was stopped, not waited for");
        assert!(fake.lines.lock().unwrap().iter().any(|l| l.contains("answered fix first")));
    }

    #[test]
    fn a_rate_limit_is_a_wait_not_a_failure() {
        let m = names("limited", 2);
        let limited = m[0].clone();
        let script = |job: &Job, model: &str, _: Option<&str>, _: &AtomicBool| {
            if model == limited {
                // What the openai plugin does on a 429: it records the hold for everyone, then says so.
                crate::pace::refused(model, Some(600));
                std::thread::sleep(Duration::from_millis(20));
                return Err(format!("Rate limit reached for {model}. Try again in 600s. (Too Many Requests)"));
            }
            Ok((format!("{} by {model}", job.key), 0, 1))
        };
        let fake = Fake::new(&script);
        let jobs: Vec<Job> = (0..6).map(|i| Job::new(format!("j{i}"), format!("job {i}"), m.clone())).collect();
        run(jobs, &limits(3), &AtomicBool::new(false), &fake);
        assert!(fake.failed.lock().unwrap().is_empty(), "a rate-limited model is never set aside");
        assert_eq!(fake.settled_keys().len(), 6);
        assert!(fake.settled.lock().unwrap().iter().all(|(_, r)| r.as_ref().is_some_and(|r| r.0 == m[1])), "a long hold sends the jobs elsewhere");
        // Only the attempts already started when the first refusal came (two, its share) reach it; none after.
        let on_limited = fake.attempts.lock().unwrap().iter().filter(|a| a.1 == limited).count();
        assert!((1..=2).contains(&on_limited), "nothing more is sent to a held model, got {on_limited}");
        assert!(fake.lines.lock().unwrap().iter().any(|l| l.contains("over its rate limit")));
    }

    #[test]
    fn a_short_rate_limit_is_waited_out_on_the_same_model() {
        let m = names("short", 2);
        let limited = m[0].clone();
        let refused = AtomicUsize::new(0);
        let script = |job: &Job, model: &str, _: Option<&str>, _: &AtomicBool| {
            if model == limited && refused.fetch_add(1, Ordering::SeqCst) == 0 {
                crate::pace::refused(model, Some(1));
                return Err(format!("Rate limit reached for {model}. Try again in 1s."));
            }
            Ok((format!("{} by {model}", job.key), 0, 1))
        };
        let fake = Fake::new(&script);
        run(vec![Job::new("j", "job", m.clone())], &limits(2), &AtomicBool::new(false), &fake);
        let attempts: Vec<String> = fake.attempts.lock().unwrap().iter().map(|a| a.1.clone()).collect();
        assert_eq!(attempts, vec![limited.clone(), limited.clone()], "it waited for its first model rather than moving on");
        assert!(fake.failed.lock().unwrap().is_empty());
        assert_eq!(fake.result("j").map(|r| r.0), Some(limited));
    }

    #[test]
    fn a_broken_model_sits_out_and_the_job_moves_on() {
        let m = names("broken", 2);
        let broken = m[0].clone();
        let script = |job: &Job, model: &str, _: Option<&str>, _: &AtomicBool| if model == broken { Err("HTTP 500: no".to_string()) } else { Ok((job.key.clone(), 0, 1)) };
        let fake = Fake::new(&script);
        let jobs: Vec<Job> = (0..3).map(|i| Job::new(format!("j{i}"), format!("job {i}"), m.clone())).collect();
        run(jobs, &limits(1), &AtomicBool::new(false), &fake);
        assert_eq!(fake.failed.lock().unwrap().clone(), vec![broken.clone()]);
        assert_eq!(fake.attempts.lock().unwrap().iter().filter(|a| a.1 == broken).count(), 1);
        assert!(fake.settled.lock().unwrap().iter().all(|(_, r)| r.is_some()));
    }

    /// A job another job made pointless gives up at once: no retry, no other model, and its model is not set aside.
    #[test]
    fn a_withdrawn_job_gives_up_without_blaming_its_model() {
        let m = names("withdrawn", 2);
        let script = |job: &Job, _: &str, _: Option<&str>, _: &AtomicBool| if job.key == "moot" { Err(WITHDRAWN.to_string()) } else { Ok((job.key.clone(), 0, 1)) };
        let fake = Fake::new(&script);
        let mut moot = Job::new("moot", "moot", m.clone());
        moot.tries = 3;
        moot.widen = true;
        run(vec![moot, Job::new("other", "other", m.clone())], &limits(1), &AtomicBool::new(false), &fake);
        assert!(fake.failed.lock().unwrap().is_empty(), "nobody is blamed");
        assert_eq!(fake.attempts.lock().unwrap().iter().filter(|a| a.0 == "moot").count(), 1, "tried once");
        assert_eq!(fake.result("moot"), None);
        assert!(fake.result("other").is_some(), "the other job still ran on the same models");
    }

    #[test]
    fn a_looping_model_hands_the_job_on() {
        let m = names("loop", 2);
        let looping = m[0].clone();
        let script = |job: &Job, model: &str, _: Option<&str>, _: &AtomicBool| if model == looping { Err(LOOPING.to_string()) } else { Ok((job.key.clone(), 0, 1)) };
        let fake = Fake::new(&script);
        run(vec![Job::new("j", "job", m.clone())], &limits(1), &AtomicBool::new(false), &fake);
        assert!(fake.failed.lock().unwrap().is_empty(), "a model that loops stays in the run");
        assert_eq!(fake.result("j").map(|r| r.0), Some(m[1].clone()));
    }

    #[test]
    fn a_stalled_attempt_is_stopped_and_the_job_moves_on() {
        let m = names("stall", 2);
        let stuck = m[0].clone();
        let script = |job: &Job, model: &str, _: Option<&str>, stop: &AtomicBool| {
            if model == stuck {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                return Err("stopped".into());
            }
            Ok((job.key.clone(), 0, 1))
        };
        let fake = Fake::new(&script);
        let l = Limits { workers: 1, stall: Some(Duration::from_millis(150)), ..Default::default() };
        run(vec![Job::new("j", "job", m.clone())], &l, &AtomicBool::new(false), &fake);
        assert_eq!(fake.result("j").map(|r| r.0), Some(m[1].clone()));
        assert!(fake.lines.lock().unwrap().iter().any(|l| l.contains("stopped answering")));
    }

    #[test]
    fn a_spent_budget_starts_nothing_new() {
        let m = names("budget", 1);
        let script = |job: &Job, _: &str, _: Option<&str>, _: &AtomicBool| Ok((job.key.clone(), 0, 3));
        let fake = Fake::new(&script);
        let jobs: Vec<Job> = (0..5).map(|i| Job::new(format!("j{i}"), format!("job {i}"), m.clone())).collect();
        let l = Limits { workers: 1, budget_requests: Some(5), ..Default::default() };
        run(jobs, &l, &AtomicBool::new(false), &fake);
        assert_eq!(fake.attempts.lock().unwrap().len(), 2, "3 + 3 requests passes 5; nothing after that");
        let settled = fake.settled.lock().unwrap().clone();
        assert_eq!(settled.len(), 5);
        assert_eq!(settled.iter().filter(|(_, r)| r.is_some()).count(), 2);
        assert!(fake.lines.lock().unwrap().iter().any(|l| l.contains("budget is spent")));
    }

    #[test]
    fn settling_can_queue_new_jobs() {
        let m = names("split", 2);
        let script = quick(5);
        let tail = m.clone();
        let more = move |job: &Job, _: &Option<(String, String)>| {
            if job.key == "plan" {
                let mut second = Job::new("part-2", "part 2", tail.clone());
                second.after = vec!["part-1".into()];
                vec![Job::new("part-1", "part 1", tail.clone()), second]
            } else {
                Vec::new()
            }
        };
        let mut fake = Fake::new(&script);
        fake.more = Some(&more);
        // One job and two workers: the second one wakes for the new jobs.
        run(vec![Job::new("plan", "plan", m.clone())], &limits(2), &AtomicBool::new(false), &fake);
        assert_eq!(fake.settled_keys(), vec!["plan", "part-1", "part-2"]);
        assert!(fake.settled.lock().unwrap().iter().all(|(_, r)| r.is_some()));
    }

    #[test]
    fn a_rate_limit_message_names_its_wait() {
        assert_eq!(retry_after("Rate limit reached for x. Try again in 30s. (busy)"), Some(30));
        assert_eq!(retry_after("Rate limit reached for x. (busy)"), None);
    }

    /// An Exec that lets one attempt at a time onto its first model, as a team does when another process of its tree
    /// holds the model's other place, and counts what it let in and what ended.
    struct Gated<'a> {
        inner: Fake<'a>,
        first: String,
        on_first: Mutex<usize>,
        admitted: AtomicUsize,
        ended: AtomicUsize,
    }

    impl Exec for Gated<'_> {
        fn attempt(&self, job: &Job, model: &str, carry: Option<&str>, stop: &AtomicBool) -> Result<(String, u64, u64), String> {
            self.inner.attempt(job, model, carry, stop)
        }
        fn settled(&self, job: &Job, result: Option<(String, String)>) -> Vec<Job> {
            self.inner.settled(job, result)
        }
        fn say(&self, text: &str) {
            self.inner.say(text)
        }
        fn admit(&self, _: &Job, model: &str) -> bool {
            if model == self.first {
                let mut n = self.on_first.lock().unwrap();
                if *n >= 1 {
                    return false;
                }
                *n += 1;
            }
            self.admitted.fetch_add(1, Ordering::SeqCst);
            true
        }
        fn ended(&self, _: &Job, model: &str) {
            if model == self.first {
                *self.on_first.lock().unwrap() -= 1;
            }
            self.ended.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// The one hook a team has in the engine: an attempt the caller does not admit is held back as if its model were full,
    /// so the job goes down its list or waits; and every admitted attempt is told when it ends.
    #[test]
    fn an_attempt_the_caller_does_not_admit_waits_as_if_its_model_were_full() {
        let m = names("admit", 2);
        let script = quick(30);
        let gated = Gated { inner: Fake::new(&script), first: m[0].clone(), on_first: Mutex::new(0), admitted: AtomicUsize::new(0), ended: AtomicUsize::new(0) };
        let jobs: Vec<Job> = (0..6).map(|i| Job::new(format!("j{i}"), format!("job {i}"), m.clone())).collect();
        run(jobs, &limits(4), &AtomicBool::new(false), &gated);
        assert_eq!(gated.inner.settled_keys().len(), 6);
        let peak = gated.inner.peak.lock().unwrap().clone();
        assert_eq!(peak.get(&m[0]), Some(&1), "the engine's own share is 2, the caller's 1: {peak:?}");
        assert!(peak.get(&m[1]).is_some_and(|n| *n >= 1), "held back, the jobs went down their list: {peak:?}");
        assert_eq!(gated.admitted.load(Ordering::SeqCst), gated.ended.load(Ordering::SeqCst), "every admitted attempt was told it ended");
        assert_eq!(gated.admitted.load(Ordering::SeqCst), 6);
        // Only one model, never admitted: nothing runs and nothing is lost; cancelled from outside, the run ends.
        let script = quick(1);
        let shut = Gated { inner: Fake::new(&script), first: m[0].clone(), on_first: Mutex::new(1), admitted: AtomicUsize::new(0), ended: AtomicUsize::new(0) };
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(400));
                cancel.store(true, Ordering::SeqCst);
            });
            run(vec![Job::new("only", "only", vec![m[0].clone()])], &limits(2), &cancel, &shut);
        });
        assert!(shut.inner.attempts.lock().unwrap().is_empty() && shut.admitted.load(Ordering::SeqCst) == 0, "it waited");
    }
}
