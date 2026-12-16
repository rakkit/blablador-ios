//! Things that happen later: a reminder, or a tick every so often.
//!
//! A timer is not a new kind of machinery. It is a background job that spends its time waiting, and when it
//! fires it does what every other piece of asynchronous work does — posts to the mailbox of whoever set it,
//! which the chat hands to the model when it is free. So a timer is listed by `/jobs` like anything else,
//! stopped with `bash_kill` like anything else, and needs no scheduler, no daemon and no second service.
//!
//! **What it cannot do.** bla is not a daemon: a timer lives in the process that set it, so it fires while
//! that conversation is open and stops when bla does. That is the honest limit of doing this in-process, and
//! it is said plainly in the tool's own description so a model does not promise the user otherwise. Surviving
//! a closed terminal needs the operating system's own scheduler to start bla, which is a separate thing and
//! is not pretended at here.

use crate::jobs;
use crate::plugin::{Kind, Plugin, Session, Tool, ToolCtx, ToolOutput};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const GUIDE: &str = "You can set a timer with timer_set: once, after so many seconds, or every so many seconds. When it fires it \
sends you a message saying so, which arrives in this conversation on its own — you do not wait for it and you do not poll it. It \
runs only while this conversation is open. /jobs lists timers and bash_kill with the job id stops one.";

/// Checked often enough that stopping a timer feels immediate, whatever it is counting down.
const STEP: Duration = Duration::from_millis(200);

struct Set;

impl Tool for Set {
    fn name(&self) -> &str {
        "timer_set"
    }
    fn description(&self) -> &str {
        "Arrange for something to come back to you later: once after a delay, or every so often. When it fires it sends you a \
         message here, so you neither wait nor poll. It runs only while this conversation is open — it is not a system cron and \
         will not fire after bla is closed. /jobs lists it; bash_kill with its job id stops it."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "seconds": {"type": "integer", "description": "How long to wait before it fires"},
            "what": {"type": "string", "description": "What to say when it fires: the reminder, or what you meant to do then"},
            "repeat": {"type": "boolean", "description": "Fire every `seconds` rather than once"},
            "times": {"type": "integer", "description": "With repeat, stop after this many firings. Left out, it goes on until stopped."}
        }, "required": ["seconds", "what"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        // It changes nothing by itself; what it does is come back and say so.
        Kind::Read
    }
    fn summary(&self, args: &Value) -> String {
        let seconds = args["seconds"].as_u64().unwrap_or(0);
        let every = if args["repeat"].as_bool().unwrap_or(false) { "every" } else { "in" };
        format!("{every} {seconds}s · {}", args["what"].as_str().unwrap_or_default())
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let Some(seconds) = args["seconds"].as_u64().filter(|s| *s > 0) else { return ToolOutput::err("Say how many seconds to wait.") };
        let Some(what) = args["what"].as_str().filter(|w| !w.trim().is_empty()) else { return ToolOutput::err("Say what it is for.") };
        // A day is already a long time to hold a terminal open; beyond that the operating system's scheduler
        // is the right tool and this one would only be pretending.
        if seconds > 86_400 {
            return ToolOutput::err("That is more than a day. A timer only runs while this conversation is open, so use the system's own scheduler for longer than that.");
        }
        let repeat = args["repeat"].as_bool().unwrap_or(false);
        let times = args["times"].as_u64().filter(|_| repeat);
        let Some(owner) = crate::registry::self_id() else {
            return ToolOutput::err("This process is not a registered agent, so there is nobody for a timer to come back to.");
        };

        let wait = Duration::from_secs(seconds);
        let said = what.trim().to_string();
        let note = said.clone();
        let whom = owner.clone();
        let name = crate::util::clip(&said, 30).to_string();
        let called = name.clone();
        let job = jobs::table().start_work(&name, what.trim(), None, jobs::Sort::Timer, move |stop, say| {
            let mut fired = 0u64;
            loop {
                let from = Instant::now();
                // Counted in small steps so that stopping it does not wait out the whole interval.
                while from.elapsed() < wait {
                    if stop.load(Ordering::Relaxed) {
                        return format!("stopped after {fired} firing(s)");
                    }
                    std::thread::sleep(STEP.min(wait.saturating_sub(from.elapsed())));
                }
                fired += 1;
                say(&format!("fired ({fired})\n"));
                // Each firing goes back the same way every other piece of asynchronous work does.
                let body = format!("Timer: {note}");
                let _ = crate::registry::send(&whom, &format!("timer-{called}"), "timer", &body);
                if !repeat || times.is_some_and(|n| fired >= n) {
                    return format!("fired {fired} time(s)");
                }
            }
        });
        let how = if repeat {
            match times {
                Some(n) => format!("every {seconds}s, {n} times"),
                None => format!("every {seconds}s until stopped"),
            }
        } else {
            format!("once in {seconds}s")
        };
        ToolOutput::ok(format!(
            "Timer set {how}, as job {job}. It will send you a message here when it fires — do not wait for it. \
             bash_kill with id {job} stops it, and /jobs shows it. It runs only while this conversation is open."
        ))
    }
}

pub struct Timers;

impl Plugin for Timers {
    fn name(&self) -> &str {
        "timer"
    }
    fn description(&self) -> &str {
        "Reminders and repeating ticks that come back to you: timer_set"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(Set)]
    }
    fn system_prompt(&self, _: &Session, sections: &mut Vec<String>) {
        sections.push(GUIDE.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// A timer is a job, so it is listed, stopped and reported like every other kind. The point of the test is
    /// that it comes *back* on its own: a reminder nobody is told about is not a reminder.
    #[test]
    fn a_timer_fires_and_says_so_then_can_be_stopped() {
        let table = jobs::Jobs::default();
        let who = format!("timer-test-{}", crate::util::random_hex(6));
        let _them = crate::registry::Handle::start(&who, crate::registry::Kind::Session, None, "waiting", "m");
        let whom = who.clone();
        let id = table.start_work("soon", "say hello", None, jobs::Sort::Timer, move |stop, say| {
            for fired in 1..=3u64 {
                for _ in 0..20 {
                    if stop.load(Ordering::Relaxed) {
                        return format!("stopped after {} firing(s)", fired - 1);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                say(&format!("fired ({fired})\n"));
                let _ = crate::registry::send(&whom, "timer-soon", "timer", "Timer: say hello");
            }
            "fired 3 time(s)".into()
        });
        // It is an ordinary job while it waits.
        assert!(table.listing().contains("timer"), "{}", table.listing());

        // It comes back by itself, into the mailbox of whoever set it.
        let mut arrived = 0;
        for _ in 0..200 {
            arrived = crate::registry::inbox(&who, 0).0.len();
            if arrived >= 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(arrived >= 1, "a timer that never says anything is not a timer");
        assert!(crate::registry::inbox(&who, 0).0.iter().any(|m| m.text.contains("say hello")));

        // And stopping it is the same as stopping any job.
        table.kill(id).unwrap();
        let stopped = AtomicBool::new(false);
        for _ in 0..200 {
            if !table.listing().contains("running") {
                stopped.store(true, Ordering::Relaxed);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(stopped.load(Ordering::Relaxed), "it should stop promptly, not at the end of its interval: {}", table.listing());
    }
}
