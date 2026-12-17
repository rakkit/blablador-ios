//! What has been asked of which model, kept on this machine and nowhere else.
//!
//! An append-only `BLA_HOME/stats.jsonl`, deliberately apart from the session logs: a deleted session
//! should not take the totals with it, and compaction rewrites a session's history while these lines are
//! never rewritten. Nothing here is sent anywhere — there is no account to send it to, and the numbers are
//! only meaningful for the machine that made the requests.
//!
//! Rate limits are recorded as **observations, not predictions**. Blablador returns no quota headers, only
//! `Retry-After` on a 429, and the same key is used by the Mac app, the desktop app and the web frontend —
//! so bla can honestly say "this model refused us at 14:02", never "you have N requests left".

use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub at: i64,
    pub model: String,
    pub input: u64,
    pub output: u64,
    /// Which session it belonged to, so "how many sessions" and "how long was the longest" can be
    /// answered without reading the session logs, which compaction rewrites and deletion removes.
    pub session: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    pub at: i64,
    pub model: String,
    /// Seconds the endpoint asked us to wait, when it said.
    pub retry: Option<u64>,
}

#[derive(Default, Clone, Debug)]
pub struct Stats {
    pub requests: Vec<Request>,
    pub limits: Vec<Limit>,
}

/// What the Overview reports, worked out in one pass over the period.
#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub requests: u64,
    pub input: u64,
    pub output: u64,
    pub sessions: u64,
    /// Seconds between a session's first and last request.
    pub longest_session: i64,
    pub active_days: u64,
    /// Days from the first recorded to the last, whether or not anything happened on them.
    pub span_days: u64,
    pub longest_streak: u32,
    pub current_streak: u32,
    /// Days since the epoch, for the day with the most tokens.
    pub busiest_day: Option<i64>,
    pub favourite: Option<String>,
    /// Tokens a day, for the heatmap.
    pub per_day: std::collections::BTreeMap<i64, u64>,
}

/// Totals for one model over the chosen period.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelTotals {
    pub model: String,
    pub requests: u64,
    pub input: u64,
    pub output: u64,
    pub limited: u64,
}

pub fn path() -> PathBuf {
    crate::util::bla_home().join("stats.jsonl")
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn append(line: Value) {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Best effort: a lost line costs a row in a chart, and must never interrupt a turn.
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{line}");
    }
}

/// One request: its tokens and, when it streamed, how fast — `ft`, seconds to the first word, and `tps`, output tokens a
/// second after it — so speed is kept with what it cost, not only in the turn's memory.
pub fn record_request(session: &str, model: &str, input: u64, output: u64, timing: Option<(std::time::Duration, std::time::Duration)>) {
    if input == 0 && output == 0 {
        return;
    }
    let mut row = json!({"t": now(), "type": "request", "model": model, "in": input, "out": output, "s": session});
    if let Some((first, streaming)) = timing {
        row["ft"] = json!((first.as_secs_f64() * 100.0).round() / 100.0);
        if let Some(tps) = crate::speed::throughput(output, streaming) {
            row["tps"] = json!(tps.round());
        }
    }
    append(row);
}

/// A 429: this model turned us away, and this is how long it asked us to wait.
pub fn record_limit(model: &str, retry: Option<u64>) {
    append(json!({"t": now(), "type": "limit", "model": model, "retry": retry}));
}

pub fn load() -> Stats {
    let Ok(text) = std::fs::read_to_string(path()) else { return Stats::default() };
    parse(&text)
}

pub fn parse(text: &str) -> Stats {
    let mut stats = Stats::default();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let at = v["t"].as_i64().unwrap_or(0);
        let model = v["model"].as_str().unwrap_or_default().to_string();
        match v["type"].as_str() {
            Some("request") => stats.requests.push(Request {
                at,
                model,
                input: v["in"].as_u64().unwrap_or(0),
                output: v["out"].as_u64().unwrap_or(0),
                session: v["s"].as_str().unwrap_or_default().to_string(),
            }),
            Some("limit") => stats.limits.push(Limit { at, model, retry: v["retry"].as_u64() }),
            _ => {}
        }
    }
    stats
}

/// The periods `/stats` offers, in the order `r` cycles through them.
pub const PERIODS: [(&str, Option<i64>); 3] = [("All time", None), ("Last 7 days", Some(7)), ("Last 30 days", Some(30))];

impl Stats {
    fn cutoff(days: Option<i64>) -> i64 {
        days.map_or(i64::MIN, |d| now() - d * 86_400)
    }

    pub fn requests_in(&self, days: Option<i64>) -> Vec<&Request> {
        let from = Self::cutoff(days);
        self.requests.iter().filter(|r| r.at >= from).collect()
    }

    pub fn limits_in(&self, days: Option<i64>) -> Vec<&Limit> {
        let from = Self::cutoff(days);
        self.limits.iter().filter(|l| l.at >= from).collect()
    }

    /// Per model, busiest first.
    pub fn by_model(&self, days: Option<i64>) -> Vec<ModelTotals> {
        let mut map: std::collections::HashMap<String, ModelTotals> = std::collections::HashMap::new();
        for r in self.requests_in(days) {
            let e = map.entry(r.model.clone()).or_insert_with(|| ModelTotals {
                model: r.model.clone(),
                requests: 0,
                input: 0,
                output: 0,
                limited: 0,
            });
            e.requests += 1;
            e.input += r.input;
            e.output += r.output;
        }
        for l in self.limits_in(days) {
            if let Some(e) = map.get_mut(&l.model) {
                e.limited += 1;
            }
        }
        let mut out: Vec<ModelTotals> = map.into_values().collect();
        out.sort_by_key(|m| std::cmp::Reverse(m.input + m.output));
        out
    }

    /// Everything the Overview says in one pass, so the page cannot contradict itself.
    pub fn summary(&self, days: Option<i64>) -> Summary {
        let requests = self.requests_in(days);
        let day = |at: i64| at.div_euclid(86_400);
        let mut per_day: std::collections::BTreeMap<i64, u64> = std::collections::BTreeMap::new();
        let mut per_model: std::collections::HashMap<&str, u64> = std::collections::HashMap::new();
        let mut spans: std::collections::HashMap<&str, (i64, i64)> = std::collections::HashMap::new();
        let (mut input, mut output) = (0u64, 0u64);
        for r in &requests {
            *per_day.entry(day(r.at)).or_default() += r.input + r.output;
            *per_model.entry(r.model.as_str()).or_default() += r.input + r.output;
            let span = spans.entry(r.session.as_str()).or_insert((r.at, r.at));
            span.0 = span.0.min(r.at);
            span.1 = span.1.max(r.at);
            input += r.input;
            output += r.output;
        }
        // A streak is consecutive calendar days with anything on them, counted from the oldest.
        let active: Vec<i64> = per_day.iter().filter(|(_, v)| **v > 0).map(|(d, _)| *d).collect();
        let (mut longest, mut run) = (0u32, 0u32);
        for (i, d) in active.iter().enumerate() {
            run = if i > 0 && active[i - 1] + 1 == *d { run + 1 } else { 1 };
            longest = longest.max(run);
        }
        // The current streak only counts if it reaches today or yesterday; older than that it has ended.
        let today = day(now());
        let current = match active.last() {
            Some(last) if today - last <= 1 => run,
            _ => 0,
        };
        // Ties go to the most recent day, which is the more useful answer for "most active day".
        let busiest = per_day.iter().max_by_key(|(_, v)| **v).map(|(d, _)| *d);
        Summary {
            requests: requests.len() as u64,
            input,
            output,
            sessions: spans.len() as u64,
            longest_session: spans.values().map(|(a, b)| (b - a).max(0)).max().unwrap_or(0),
            active_days: active.len() as u64,
            span_days: per_day.keys().next().zip(per_day.keys().next_back()).map(|(a, b)| (b - a + 1) as u64).unwrap_or(0),
            longest_streak: longest,
            current_streak: current,
            busiest_day: busiest,
            favourite: per_model.into_iter().max_by_key(|(_, v)| *v).map(|(m, _)| m.to_string()),
            per_day,
        }
    }

    /// Tokens a day for each of the busiest models, on one shared run of days.
    pub fn per_day_by_model(&self, days: Option<i64>, most: usize) -> (Vec<(String, Vec<u64>)>, Vec<String>) {
        let requests = self.requests_in(days);
        if requests.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let day = |at: i64| at.div_euclid(86_400);
        let last = requests.iter().map(|r| day(r.at)).max().unwrap();
        let first = requests.iter().map(|r| day(r.at)).min().unwrap().max(last - 180);
        let width = (last - first + 1).max(1) as usize;
        let wanted: Vec<String> = self.by_model(days).into_iter().take(most).map(|m| m.model).collect();
        let mut series: Vec<(String, Vec<u64>)> = wanted.iter().map(|m| (m.clone(), vec![0; width])).collect();
        for r in &requests {
            let Some(i) = day(r.at).checked_sub(first).filter(|i| *i >= 0).map(|i| i as usize) else { continue };
            if let Some((_, points)) = series.iter_mut().find(|(m, _)| *m == r.model) {
                points[i] += r.input + r.output;
            }
        }
        let label = |d: i64| {
            let (_, m, day, ..) = crate::util::civil(d * 86_400);
            format!("{} {day}", ["", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][m as usize])
        };
        (series, vec![label(first), label(last)])
    }

    pub fn totals(&self, days: Option<i64>) -> (u64, u64, u64) {
        let requests = self.requests_in(days);
        (requests.len() as u64, requests.iter().map(|r| r.input).sum(), requests.iter().map(|r| r.output).sum())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: &str = r#"{"t":1000,"type":"request","model":"a","in":100,"out":10,"s":"s1"}
{"t":2000,"type":"request","model":"b","in":50,"out":5,"s":"s1"}
not json at all
{"t":3000,"type":"request","model":"a","in":200,"out":20,"s":"s2"}
{"t":3100,"type":"limit","model":"a","retry":60}
{"t":3200,"type":"limit","model":"gone","retry":null}
"#;

    #[test]
    fn a_damaged_line_does_not_lose_the_rest() {
        let s = parse(LINES);
        assert_eq!(s.requests.len(), 3);
        assert_eq!(s.limits.len(), 2);
        assert_eq!(s.limits[0].retry, Some(60));
        assert_eq!(s.limits[1].retry, None, "the endpoint does not always say how long");
    }

    #[test]
    fn totals_are_per_model_busiest_first() {
        let s = parse(LINES);
        let by = s.by_model(None);
        assert_eq!(by[0].model, "a");
        assert_eq!((by[0].requests, by[0].input, by[0].output), (2, 300, 30));
        assert_eq!(by[0].limited, 1, "a 429 belongs to the model that was refused");
        assert_eq!(by[1].model, "b");
        assert_eq!(s.totals(None), (3, 350, 35));
    }

    #[test]
    fn a_limit_on_a_model_never_used_is_not_invented_into_the_table() {
        // "gone" was refused but never answered, so it has no totals row to attach to.
        let s = parse(LINES);
        assert!(s.by_model(None).iter().all(|m| m.model != "gone"));
    }

    #[test]
    fn empty_days_keep_their_place_in_the_chart() {
        // Two requests three days apart must leave two gaps, or the chart lies about the shape.
        let text = format!(
            "{{\"t\":{},\"type\":\"request\",\"model\":\"a\",\"in\":1,\"out\":0}}\n{{\"t\":{},\"type\":\"request\",\"model\":\"a\",\"in\":3,\"out\":0}}\n",
            10 * 86_400,
            13 * 86_400
        );
        let days: Vec<(i64, u64)> = parse(&text).summary(None).per_day.into_iter().collect();
        // The calendar keeps only the days that happened; the gap between them is the heatmap's job.
        assert_eq!(days.len(), 2);
        assert_eq!((days[0].1, days[1].1), (1, 3));
        assert_eq!(days[1].0 - days[0].0, 3, "three days apart");
    }

    /// Days are counted as calendar days, and a streak is only "current" if it reaches today.
    #[test]
    fn streaks_and_active_days_count_calendar_days() {
        let day = |n: i64| n * 86_400;
        let today = now().div_euclid(86_400);
        let mut lines = String::new();
        // Three days running a while back, then today: a longest streak of 3, a current streak of 1.
        for d in [today - 40, today - 39, today - 38, today] {
            lines += &format!("{{\"t\":{},\"type\":\"request\",\"model\":\"a\",\"in\":10,\"out\":1,\"s\":\"s\"}}\n", day(d));
        }
        let s = parse(&lines).summary(None);
        assert_eq!(s.active_days, 4);
        assert_eq!(s.span_days, 41, "the gap between them still counts towards the span");
        assert_eq!(s.longest_streak, 3);
        assert_eq!(s.current_streak, 1);
        assert_eq!(s.busiest_day, Some(today), "all four days are equal, so the most recent is reported");
    }

    #[test]
    fn a_streak_that_ended_is_not_reported_as_current() {
        let today = now().div_euclid(86_400);
        let lines = format!("{{\"t\":{},\"type\":\"request\",\"model\":\"a\",\"in\":10,\"out\":1,\"s\":\"s\"}}\n", (today - 9) * 86_400);
        assert_eq!(parse(&lines).summary(None).current_streak, 0);
    }

    #[test]
    fn sessions_are_counted_and_measured_from_their_own_requests() {
        let lines = "{\"t\":1000,\"type\":\"request\",\"model\":\"a\",\"in\":1,\"out\":1,\"s\":\"one\"}\n\
                     {\"t\":5000,\"type\":\"request\",\"model\":\"a\",\"in\":1,\"out\":1,\"s\":\"one\"}\n\
                     {\"t\":2000,\"type\":\"request\",\"model\":\"a\",\"in\":1,\"out\":1,\"s\":\"two\"}\n";
        let s = parse(lines).summary(None);
        assert_eq!(s.sessions, 2);
        assert_eq!(s.longest_session, 4000, "first to last request of the busier session");
        assert_eq!(s.favourite.as_deref(), Some("a"));
    }

    #[test]
    fn each_model_gets_its_own_line_over_the_same_run_of_days() {
        let day = |n: i64| n * 86_400;
        let lines = format!(
            "{{\"t\":{},\"type\":\"request\",\"model\":\"a\",\"in\":5,\"out\":0,\"s\":\"s\"}}\n\
             {{\"t\":{},\"type\":\"request\",\"model\":\"b\",\"in\":7,\"out\":0,\"s\":\"s\"}}\n",
            day(10),
            day(12)
        );
        let (series, ends) = parse(&lines).per_day_by_model(None, 5);
        assert_eq!(series.len(), 2);
        // Three days wide, and each model is zero on the day the other one worked.
        for (_, points) in &series {
            assert_eq!(points.len(), 3);
        }
        assert_eq!(series.iter().find(|(m, _)| m == "a").unwrap().1, vec![5, 0, 0]);
        assert_eq!(series.iter().find(|(m, _)| m == "b").unwrap().1, vec![0, 0, 7]);
        assert_eq!(ends.len(), 2);
    }

    #[test]
    fn nothing_recorded_means_an_empty_chart_rather_than_a_panic() {
        let s = Stats::default();
        assert!(s.summary(None).per_day.is_empty());
        assert_eq!(s.totals(None), (0, 0, 0));
        assert!(s.by_model(Some(7)).is_empty());
    }

    #[test]
    fn an_empty_request_is_not_recorded() {
        // A cancelled turn reports nothing; it should not show up as a request that cost zero.
        // Its own session name: other tests write to the same file at the same time.
        let session = format!("s-empty-{}", crate::util::random_hex(6));
        record_request(&session, "m", 0, 0, None);
        let rows = std::fs::read_to_string(path()).unwrap_or_default();
        assert!(!rows.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).any(|r| r["s"] == session.as_str()));
    }

    /// A request keeps its speed with its tokens: seconds to the first word, and output tokens a second after it.
    #[test]
    fn a_request_keeps_how_fast_it_was() {
        let session = format!("s-speed-{}", crate::util::random_hex(6));
        record_request(&session, "m", 100, 50, Some((std::time::Duration::from_millis(1234), std::time::Duration::from_secs(2))));
        record_request(&session, "m", 100, 5, None);
        let rows: Vec<Value> = std::fs::read_to_string(path()).unwrap().lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|r: &Value| r["s"] == session.as_str()).collect();
        assert_eq!((rows[0]["ft"].as_f64(), rows[0]["tps"].as_f64()), (Some(1.23), Some(25.0)));
        assert!(rows[1].get("ft").is_none(), "nothing streamed, no speed");
    }
}
