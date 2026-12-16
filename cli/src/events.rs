//! Lets one plugin tell another that something happened.
//!
//! bla's hooks hang off the agent loop, which is the only place `hooks.rs` can see. Everything else worth
//! hooking belongs to a plugin: compaction is a plugin, permissions is a plugin. So there was nowhere for a
//! `PreCompact` hook to fire from, and the hook surface could not grow past the loop however many events were
//! added to it.
//!
//! This is the one piece of coordination that lives in the core rather than in a plugin, and it is deliberately
//! the smallest thing that works: whoever handles events says so once, and anyone may announce one. It is not a
//! general message bus — there is a single listener, because there is a single thing that runs the user's hooks.

use serde_json::Value;
use std::sync::{Mutex, OnceLock};

/// What a listener decided. A hook may refuse what is about to happen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// Why it must not go ahead.
    pub blocked: Option<String>,
    /// Anything the listener wants added to the conversation.
    pub context: Option<String>,
}

type Listener = Box<dyn Fn(&str, &Value) -> Outcome + Send + Sync>;

fn sink() -> &'static Mutex<Option<Listener>> {
    static SINK: OnceLock<Mutex<Option<Listener>>> = OnceLock::new();
    SINK.get_or_init(|| Mutex::new(None))
}

/// Registers the one thing that handles events. Called when the plugin that runs the user's hooks is built;
/// calling it again replaces the listener, which is what a second session in the same process needs.
pub fn listen(listener: Listener) {
    *sink().lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
}

/// Forgets the listener. A process with no hooks plugin must not keep calling the last one it had.
pub fn silence() {
    *sink().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Announces an event. Does nothing, and refuses nothing, when there is no listener — a plugin announcing
/// something must not depend on the hooks plugin being switched on.
pub fn emit(name: &str, payload: &Value) -> Outcome {
    let guard = sink().lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(listener) => listener(name, payload),
        None => Outcome::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// These share one listener slot, so they take turns rather than overwrite each other's.
    static TURN: Mutex<()> = Mutex::new(());

    #[test]
    fn an_event_reaches_the_listener_and_can_be_refused() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let seen = Arc::new(AtomicUsize::new(0));
        let count = seen.clone();
        listen(Box::new(move |name, _| {
            count.fetch_add(1, Ordering::Relaxed);
            if name == "PreCompact" {
                Outcome { blocked: Some("not now".into()), context: None }
            } else {
                Outcome::default()
            }
        }));
        assert_eq!(emit("PostCompact", &json!({})).blocked, None);
        assert_eq!(emit("PreCompact", &json!({})).blocked.as_deref(), Some("not now"));
        assert_eq!(seen.load(Ordering::Relaxed), 2);
        silence();
    }

    /// A plugin announcing something must not care whether hooks are switched on at all.
    #[test]
    fn with_nobody_listening_nothing_is_refused() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        silence();
        assert_eq!(emit("PreCompact", &json!({"from": "test"})), Outcome::default());
    }
}
