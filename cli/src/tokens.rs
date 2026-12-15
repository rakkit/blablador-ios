//! Token counts without a tokenizer.
//!
//! bla can't tokenize locally: DeepSeek, Qwen, Mistral and the rest each use a different tokenizer, and
//! shipping them all is not worth it. But the endpoint reports `usage.prompt_tokens` for every request, and
//! that figure is exact for what was actually sent. So a count here is an **exact anchor plus an estimate of
//! what came after it**, and the estimate's bytes-per-token ratio is learned per model from those reports
//! rather than guessed. German prose, CJK and dense code all sit at very different ratios, so a fixed "about
//! four characters a token" is wrong for most of them, and wrong in a different direction for each.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// Until a model has been measured: about four bytes a token, which is close for English prose and code.
pub const DEFAULT_RATIO: f64 = 4.0;
/// Below one byte a token is impossible; above twelve means something was miscounted, not a language.
const SANE: std::ops::Range<f64> = 1.0..12.0;
/// Enough measured bytes for the ratio to mean anything; under this the default is closer.
const ENOUGH: u64 = 2_000;

#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Bytes sent, totalled.
    pub bytes: u64,
    /// Tokens the endpoint reported for those bytes, totalled.
    pub tokens: u64,
}

impl Sample {
    fn ratio(&self) -> Option<f64> {
        if self.tokens == 0 || self.bytes < ENOUGH {
            return None;
        }
        let r = self.bytes as f64 / self.tokens as f64;
        SANE.contains(&r).then_some(r)
    }
}

pub fn path() -> PathBuf {
    crate::util::bla_home().join("tokens.json")
}

pub fn load() -> HashMap<String, Sample> {
    std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// How many bytes one token of this model's text is worth, as measured so far.
pub fn ratio_in(table: &HashMap<String, Sample>, model: &str) -> f64 {
    table.get(model).and_then(Sample::ratio).unwrap_or(DEFAULT_RATIO)
}

pub fn ratio(model: &str) -> f64 {
    ratio_in(&load(), model)
}

pub fn estimate_at(ratio: f64, bytes: u64) -> u64 {
    if ratio <= 0.0 {
        return 0;
    }
    (bytes as f64 / ratio).round() as u64
}

/// Adds one measurement to a table: this many bytes went out, the endpoint called them this many tokens.
///
/// Totals are halved once they grow large so a model that changes behind an alias — which is how Blablador
/// aliases work — is followed rather than averaged with a year of history.
pub fn apply(table: &mut HashMap<String, Sample>, model: &str, bytes: u64, tokens: u64) {
    if bytes == 0 || tokens == 0 {
        return;
    }
    let entry = table.entry(model.to_string()).or_default();
    entry.bytes += bytes;
    entry.tokens += tokens;
    if entry.bytes > 50_000_000 {
        entry.bytes /= 2;
        entry.tokens /= 2;
    }
}

/// Measures one request and writes the table back.
pub fn record(model: &str, bytes: u64, tokens: u64) {
    if bytes == 0 || tokens == 0 {
        return;
    }
    let mut table = load();
    apply(&mut table, model, bytes, tokens);
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(&table) {
        // A lost sample costs nothing, so this never interrupts a turn.
        let temporary = path.with_extension("json.tmp");
        if std::fs::write(&temporary, text + "\n").is_ok() {
            let _ = std::fs::rename(&temporary, &path);
        }
    }
}

/// What the next request will carry, in tokens.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    pub total: u64,
    pub system: u64,
    pub tools: u64,
    pub messages: u64,
    /// The endpoint counted exactly this conversation: nothing has been added since.
    pub measured: bool,
    /// Set when the only measurement to hand was taken on a different model.
    pub stale_model: Option<String>,
}

impl Context {
    /// How full the window is, 0.0 to 1.0.
    pub fn fraction(&self, window: u64) -> f64 {
        if window == 0 { 0.0 } else { (self.total as f64 / window as f64).min(1.0) }
    }

    /// How the figure was arrived at, for the reader.
    pub fn how(&self) -> String {
        match (&self.stale_model, self.measured) {
            (Some(model), _) => format!("estimated; the last measurement was on {model}"),
            (None, true) => "measured by the endpoint".into(),
            (None, false) => "measured, plus an estimate of what came after".into(),
        }
    }
}

/// The pieces a request is built from, in bytes, plus whatever the endpoint last measured.
pub struct Prompt {
    pub ratio: f64,
    pub system_bytes: u64,
    pub tool_bytes: u64,
    /// Every message in the conversation.
    pub message_bytes: u64,
    /// Only the messages added since the measurement.
    pub new_bytes: u64,
    /// The endpoint's own count for the measured prompt, when it was taken on this model.
    pub anchor: Option<u64>,
    /// The model it was taken on, when that was a different one.
    pub stale_model: Option<String>,
}

impl Prompt {
    /// An exact anchor plus an estimate of what came after it, falling back to all-estimate.
    pub fn resolve(&self) -> Context {
        let system = estimate_at(self.ratio, self.system_bytes);
        let tools = estimate_at(self.ratio, self.tool_bytes);
        match self.anchor {
            // The anchor counted the system prompt and tools too, so the parts come out of it rather than
            // add to it: the three always sum to the total the endpoint actually reported. They are scaled
            // to fit rather than clipped — subtracting an estimate from a measurement can leave the last
            // part at zero, which would say "no messages" about a conversation that plainly has some.
            Some(anchor) => {
                let total = anchor + estimate_at(self.ratio, self.new_bytes);
                let messages_guess = estimate_at(self.ratio, self.message_bytes);
                let guessed = system + tools + messages_guess;
                let (system, tools) = if guessed == 0 {
                    (0, 0)
                } else {
                    let scale = total as f64 / guessed as f64;
                    ((system as f64 * scale) as u64, (tools as f64 * scale) as u64)
                };
                Context {
                    total,
                    system,
                    tools,
                    messages: total.saturating_sub(system + tools),
                    measured: self.new_bytes == 0,
                    stale_model: None,
                }
            }
            None => {
                let messages = estimate_at(self.ratio, self.message_bytes);
                Context {
                    total: system + tools + messages,
                    system,
                    tools,
                    messages,
                    measured: false,
                    stale_model: self.stale_model.clone(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(anchor: Option<u64>, new_bytes: u64) -> Prompt {
        Prompt {
            ratio: 4.0,
            system_bytes: 4_000,
            tool_bytes: 8_000,
            message_bytes: 40_000,
            new_bytes,
            anchor,
            stale_model: None,
        }
    }

    #[test]
    fn with_no_measurement_everything_is_estimated() {
        let c = prompt(None, 0).resolve();
        assert_eq!((c.system, c.tools, c.messages), (1_000, 2_000, 10_000));
        assert_eq!(c.total, 13_000);
        assert!(!c.measured);
    }

    #[test]
    fn a_measurement_is_used_whole_and_the_parts_still_add_up() {
        // The endpoint said 20,000; the parts must come out of that, not be added to it.
        let c = prompt(Some(20_000), 0).resolve();
        assert_eq!(c.total, 20_000);
        assert_eq!(c.system + c.tools + c.messages, 20_000);
        assert!(c.measured, "nothing was added since, so this is exact");
    }

    #[test]
    fn what_came_after_the_measurement_is_estimated_on_top() {
        let c = prompt(Some(20_000), 4_000).resolve();
        assert_eq!(c.total, 21_000);
        assert!(!c.measured, "an estimate rode along, so it is no longer exact");
        assert_eq!(c.how(), "measured, plus an estimate of what came after");
    }

    #[test]
    fn a_measurement_from_another_model_is_not_used_as_an_anchor() {
        let mut p = prompt(None, 0);
        p.stale_model = Some("other".into());
        let c = p.resolve();
        assert_eq!(c.total, 13_000);
        assert!(c.how().contains("other"));
    }

    #[test]
    fn the_fraction_never_runs_past_full() {
        let c = Context { total: 300_000, ..Context::default() };
        assert_eq!(c.fraction(200_000), 1.0);
        assert_eq!(c.fraction(0), 0.0);
        assert!((c.fraction(600_000) - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn an_unmeasured_model_uses_the_default() {
        let table = HashMap::new();
        assert_eq!(ratio_in(&table, "anything"), DEFAULT_RATIO);
        assert_eq!(estimate_at(DEFAULT_RATIO, 4_000), 1_000);
    }

    #[test]
    fn a_measured_model_uses_what_was_measured() {
        let mut table = HashMap::new();
        // German and CJK pack fewer bytes into a token than English does.
        table.insert("dense".to_string(), Sample { bytes: 20_000, tokens: 10_000 });
        assert_eq!(ratio_in(&table, "dense"), 2.0);
        assert_eq!(estimate_at(2.0, 20_000), 10_000);
    }

    #[test]
    fn too_little_or_impossible_data_falls_back() {
        let mut table = HashMap::new();
        // One short request says nothing about the ratio.
        table.insert("new".to_string(), Sample { bytes: 100, tokens: 25 });
        assert_eq!(ratio_in(&table, "new"), DEFAULT_RATIO);
        // 0.5 bytes a token cannot happen; something was miscounted.
        table.insert("broken".to_string(), Sample { bytes: 5_000, tokens: 10_000 });
        assert_eq!(ratio_in(&table, "broken"), DEFAULT_RATIO);
        // Nor can 40.
        table.insert("silly".to_string(), Sample { bytes: 400_000, tokens: 10_000 });
        assert_eq!(ratio_in(&table, "silly"), DEFAULT_RATIO);
    }

    #[test]
    fn a_zero_sample_is_ignored() {
        // A cancelled or failed request reports nothing; it must not drag the ratio anywhere.
        let mut table = HashMap::new();
        apply(&mut table, "m", 0, 10);
        apply(&mut table, "m", 10, 0);
        assert!(table.is_empty());
    }

    #[test]
    fn samples_add_up() {
        let mut table = HashMap::new();
        apply(&mut table, "m", 8_000, 2_000);
        apply(&mut table, "m", 8_000, 2_000);
        assert_eq!(table.get("m"), Some(&Sample { bytes: 16_000, tokens: 4_000 }));
        assert_eq!(ratio_in(&table, "m"), 4.0);
    }

    #[test]
    fn a_long_history_is_halved_so_an_alias_can_move() {
        // Blablador aliases point at a different model over time; old samples must not outvote new ones.
        let mut table = HashMap::new();
        apply(&mut table, "alias-fast", 50_000_000, 12_500_000);
        apply(&mut table, "alias-fast", 1_000, 250);
        let after = table["alias-fast"];
        assert!(after.bytes < 50_000_000, "totals should have been halved, got {}", after.bytes);
        assert_eq!(ratio_in(&table, "alias-fast"), 4.0);
    }

    #[test]
    fn the_file_round_trips() {
        let table: HashMap<String, Sample> = [("m".to_string(), Sample { bytes: 8_000, tokens: 2_000 })].into();
        let text = serde_json::to_string(&table).unwrap();
        assert_eq!(serde_json::from_str::<HashMap<String, Sample>>(&text).unwrap(), table);
    }
}
