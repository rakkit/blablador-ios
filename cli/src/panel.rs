//! The pages behind `/status`, `/context`, `/config`, `/usage` and `/stats`.
//!
//! All five are the same panel opened on a different tab, so a reader who came for one number can reach
//! the rest without going back to the prompt. `/context` is the exception: it also prints as plain text,
//! because it is the one of the five a script is likely to call, and a window that waits for Esc would
//! hang a pipeline.

use crate::agent::Agent;
use crate::config::Settings;
use crate::picker::{Blocks, Panel, Row, Sections, Setting, Slice, Tab, Tone, View};
use crate::util::{group, short};
use serde_json::{json, Value};

/// The window the model can hold, and whether the endpoint said so or it was guessed from the name.
pub fn window_of(agent: &Agent) -> (u64, &'static str) {
    let reported = agent.provider.context_length(&agent.model);
    (crate::context::resolve(&agent.model, reported), if reported.is_some() { "reported" } else { "estimated" })
}

/// What the next request will carry.
pub fn measure(agent: &Agent) -> crate::tokens::Context {
    let (anchor, stale_model) = agent.session.anchor(&agent.model);
    let (message_bytes, new_bytes) = agent.session.message_bytes();
    crate::tokens::Prompt {
        ratio: crate::tokens::ratio(&agent.model),
        system_bytes: agent.system_prompt().len() as u64,
        tool_bytes: serde_json::to_string(&agent.host.schemas()).map(|t| t.len() as u64).unwrap_or(0),
        message_bytes,
        new_bytes,
        anchor,
        stale_model,
    }
    .resolve()
}

/// The context page: where the window has gone, as a picture first and numbers second.
pub fn context_sections(agent: &Agent, settings: &Settings) -> Sections {
    let (window, source) = window_of(agent);
    let used = measure(agent);
    let limit = settings.compact_limit(window);
    // The window is shown whole: what is in it, what is still free, and the slice held back so there is
    // somewhere to put a reply. Auto-compaction is part of the picture rather than a footnote.
    let buffer = window.saturating_sub(limit);
    let free = limit.saturating_sub(used.total.min(limit));
    let mut slices = vec![
        Slice { label: "System prompt".into(), tokens: used.system, tone: Tone::System },
        Slice { label: "Tool definitions".into(), tokens: used.tools, tone: Tone::Tools },
        Slice { label: format!("Messages ({})", agent.session.messages.len()), tokens: used.messages, tone: Tone::Messages },
        Slice { label: "Free".into(), tokens: free, tone: Tone::Free },
    ];
    if settings.auto_compact && buffer > 0 {
        slices.push(Slice { label: "Compaction buffer".into(), tokens: buffer, tone: Tone::Buffer });
    }
    let blocks = Blocks {
        headline: format!("{} · {} of {} tokens ({:.0}%)", agent.model, short(used.total), short(window), used.fraction(window) * 100.0),
        window,
        slices,
    };
    let compaction = if settings.auto_compact {
        format!("Compacts at {} · /autocompact", short(limit))
    } else {
        "Auto-compact off · /compact".to_string()
    };
    vec![("Context".into(), vec![
        Row::Blocks(blocks),
        Row::Note(format!("Window {source} · {} · {compaction}", used.how())),
    ])]
}

fn session_sections(agent: &Agent, settings: &Settings, output: u64, permissions: &str) -> Sections {
    let project = crate::config::project_root(&agent.session.cwd);
    let branch = crate::plugins::context::git_branch(&agent.session.cwd).map(|b| format!(" · ⎇ {b}")).unwrap_or_default();
    let project_name = project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let rows = vec![
        Row::Pair("Name", agent.session.title()),
        Row::Pair("ID", agent.session.id.clone()),
        Row::Pair("Project", format!("{project_name}{branch}")),
        Row::Pair("Folder", crate::util::display_path(&crate::util::home(), &agent.session.cwd)),
        Row::Pair("Model", match (agent.effort.as_deref(), agent.provider.ignores_effort(&agent.model)) {
            (Some(e), true) => format!("{} · effort {e}, which this model ignores", agent.model),
            (Some(e), false) => format!("{} · effort {e}", agent.model),
            (None, _) => format!("{} · effort default", agent.model),
        }),
        Row::Pair("Permissions", permissions.to_string()),
        Row::Pair("Messages", format!("{} · {} output tokens this session", agent.session.messages.len(), group(output))),
    ];
    let mut out = vec![("Session".into(), rows)];
    // Status shows the context in full rather than a teaser with its own tab: there is one answer to
    // "how full is it", and two places showing it is two places to disagree.
    out.extend(context_sections(agent, settings));
    out
}

/// Even steps up to what the model holds, so the scale reads as a scale: ten rungs of the same size,
/// rounded to something a person would say. A 1M model steps by 100k, a 128K one by 10k.
fn window_options(model_window: u64) -> Vec<(String, Value)> {
    let mut out = vec![("auto".to_string(), json!("auto"))];
    if model_window == 0 {
        return out;
    }
    let rough = model_window / 10;
    let step = [1_000u64, 5_000, 10_000, 25_000, 50_000, 100_000, 200_000, 250_000, 500_000]
        .into_iter()
        .min_by_key(|s| rough.abs_diff(*s))
        .unwrap_or(100_000);
    let mut at = step;
    while at < model_window {
        out.push((short(at), json!(at)));
        at += step;
    }
    out
}

/// Just the auto-compact window, on its own, for `/autocompact`. The same row the Config page shows, so
/// there is one definition of it, but reached without walking into a panel of unrelated things.
pub fn autocompact_page(agent: &Agent, settings: &Settings) -> Panel {
    let (window, _) = window_of(agent);
    let rows: Vec<Row> = config_sections(agent, settings)
        .into_iter()
        .flat_map(|(_, rows)| rows)
        .filter(|r| matches!(r, Row::Set(s) if s.key == "autoCompactWindow" || s.key == "autoCompact"))
        .collect();
    let limit = settings.compact_limit(window);
    Panel::simple("Auto-compact window", vec![
        ("".into(), vec![Row::Note(format!(
            "The conversation is summarised as it nears this size, or {}'s own window ({}) if that is smaller. Currently {}.",
            agent.model, short(window), short(limit)
        ))]),
        ("".into(), rows),
    ])
    .editing("autoCompactWindow")
}

fn config_sections(agent: &Agent, settings: &Settings) -> Sections {
    let (window, _) = window_of(agent);
    let shown = settings.compact_window().map(|n| {
        window_options(window).into_iter().find(|(_, v)| v.as_u64() == Some(n)).map(|(t, _)| t).unwrap_or_else(|| short(n))
    });
    let user = crate::config::user_settings_path();
    let project = crate::config::project_root(&agent.session.cwd).join(".bla").join("settings.json");
    // The readings sit together after the controls, so the two label columns are never side by side.
    let mut where_from = vec![
        Row::Pair("Model", format!("{} · /model changes it", agent.model)),
        Row::Pair("Endpoint", settings.endpoint.clone()),
        Row::Pair("Rules", format!(
            "{} allow · {} ask · {} deny · /mode for this chat only",
            settings.permissions.allow.len(), settings.permissions.ask.len(), settings.permissions.deny.len()
        )),
        Row::Pair("Yours", user.display().to_string()),
        Row::Pair("Project", if project.exists() { project.display().to_string() } else { "none".into() }),
    ];
    if project.exists() && !settings.project_trusted {
        where_from.push(Row::Note("Untrusted: only model, effort and deny/ask read. `bla trust` reads the rest.".into()));
    }
    where_from.push(Row::Note("Changes are written to your settings and apply to new chats.".into()));
    vec![
        ("Conversation".into(), vec![
            Row::Set(Setting {
                key: "autoCompact",
                label: "Auto-compact",
                value: if settings.auto_compact { "on".into() } else { "off".into() },
                options: vec![("on".into(), json!(true)), ("off".into(), json!(false))],
                help: "Summarise before the conversation outgrows the window.".into(),
            }),
            Row::Set(Setting {
                key: "autoCompactWindow",
                label: "Auto-compact window",
                value: shown.unwrap_or_else(|| "auto".into()),
                options: window_options(window),
                help: format!("auto follows the model: {}% of its window, {} here.", (settings.auto_compact_ratio * 100.0) as u64, short(settings.compact_limit(window))),
            }),
            Row::Set(Setting {
                key: "onModelSwitch",
                label: "Too big for a new model",
                value: settings.on_model_switch.clone(),
                options: vec![("trunc".into(), json!("trunc")), ("compact".into(), json!("compact"))],
                help: "trunc drops the oldest messages; compact summarises them into one. Both keep the session log whole.".into(),
            }),
        ]),
        ("Model".into(), vec![
            Row::Set(Setting {
                key: "effort",
                label: "Thinking effort",
                value: match (settings.effort.clone(), agent.provider.ignores_effort(&agent.model)) {
                    // Saying "high" when this model refused it and bla stopped sending it would be a lie.
                    (Some(e), true) => format!("{e} · ignored by {}", agent.model),
                    (Some(e), false) => e,
                    (None, _) => "default".into(),
                },
                options: ["default", "off", "low", "medium", "high", "max"].iter().map(|e| (e.to_string(), if *e == "default" { Value::Null } else { json!(e) })).collect(),
                help: "Not every model has every level. max is sent as high.".into(),
            }),
            Row::Set(Setting {
                key: "maxSteps",
                label: "Steps a message",
                value: settings.max_steps.to_string(),
                options: steps_options(&[100, 200, 300, 400, 600, 800, 1000, 1500, 2000]),
                help: "How many model requests one message may take before it stops and asks.".into(),
            }),
            Row::Set(Setting {
                key: "goalMaxSteps",
                label: "Steps for a goal",
                value: settings.goal_max_steps.to_string(),
                options: steps_options(&[200, 400, 600, 1000, 1500, 2000, 3000]),
                help: "The same, for a message working on a /goal, which settles itself instead.".into(),
            }),
        ]),
        ("Permissions".into(), vec![
            Row::Set(Setting {
                key: "permissions.mode",
                label: "Permission mode",
                value: settings.permissions.mode.clone().unwrap_or_else(|| "default".into()),
                options: ["default", "careful", "plan", "yolo"].iter().map(|m| (m.to_string(), json!(m))).collect(),
                help: "default edits and runs inside the folder; careful asks first; plan refuses both; yolo asks nothing.".into(),
            }),
            Row::Set(Setting {
                key: "allowInsecureHttp",
                label: "Plain http elsewhere",
                value: if settings.allow_insecure_http { "allowed".into() } else { "refused".into() },
                options: vec![("refused".into(), json!(false)), ("allowed".into(), json!(true))],
                help: "Off, an endpoint that is not this machine must use https, so the key is never sent in the clear.".into(),
            }),
        ]),
        ("This setup".into(), where_from),
    ]
}

/// Step counts as options, labelled with the number itself.
fn steps_options(choices: &[u64]) -> Vec<(String, Value)> {
    choices.iter().map(|n| (n.to_string(), json!(n))).collect()
}

/// The Usage page: what bla itself has spent, and the limits it has actually run into.
///
/// Blablador counts **requests a minute, per key and per exact model name**, and sends no quota headers,
/// so there is no "N left" to show. What can be shown honestly is bla's own rate — the thing that causes a
/// 429 — and the refusals it has seen.
/// The rate-limit rows, kept apart from the session ones so they can be checked without a live agent.
fn limit_rows(stats: &crate::stats::Stats, days: Option<i64>, now: i64) -> Vec<Row> {
    let by_model = stats.by_model(days);

    // Requests bla sent in the last minute, per model: the window Blablador itself counts in.
    let mut recent: Vec<(String, usize)> = Vec::new();
    for r in stats.requests.iter().filter(|r| now - r.at <= 60) {
        match recent.iter_mut().find(|(m, _)| *m == r.model) {
            Some((_, n)) => *n += 1,
            None => recent.push((r.model.clone(), 1)),
        }
    }
    recent.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let rate = if recent.is_empty() {
        "nothing in the last minute".to_string()
    } else {
        recent.iter().map(|(m, n)| format!("{m} {n}")).collect::<Vec<_>>().join(" · ")
    };
    let limited: Vec<&crate::stats::ModelTotals> = by_model.iter().filter(|m| m.limited > 0).collect();
    let mut limits = vec![
        Row::Pair("Last minute", rate),
        Row::Pair("Models used", if by_model.is_empty() { "none yet".into() } else { format!("{} · {} refused us", by_model.len(), limited.len()) }),
    ];
    for m in &limited {
        // The most recent refusal is the one worth showing: it says whether the wait is over.
        let last = stats.limits_in(days).into_iter().filter(|l| l.model == m.model).max_by_key(|l| l.at);
        if let Some(l) = last {
            let ago = (now - l.at).max(0);
            let wait = l.retry.map(|s| if ago < s as i64 { format!(", {}s left", s as i64 - ago) } else { ", over".into() }).unwrap_or_default();
            limits.push(Row::Note(format!("{} refused {}× · last {} ago{wait}", m.model, m.limited, crate::picker::spell_duration(ago))));
        }
    }
    if limited.is_empty() && !by_model.is_empty() {
        limits.push(Row::Note("No rate limit hit in this period.".into()));
    }
    limits.push(Row::Note("Counted per request, per key, per exact model name. No quota headers, so what is left cannot be shown — /skills blablador-limits.".into()));
    limits
}

fn usage_sections(stats: &crate::stats::Stats, days: Option<i64>, agent: &Agent, output: u64) -> Sections {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let by_model = stats.by_model(days);
    let limits = limit_rows(stats, days, now);

    // This session, from the ledger, so it survives a resume rather than counting from when bla opened.
    let mine: Vec<&crate::stats::Request> = stats.requests.iter().filter(|r| r.session == agent.session.id).collect();
    let (sent, got): (u64, u64) = (mine.iter().map(|r| r.input).sum(), mine.iter().map(|r| r.output).sum());
    let span = mine.iter().map(|r| r.at).min().zip(mine.iter().map(|r| r.at).max()).map(|(a, b)| b - a).unwrap_or(0);
    let session = vec![
        Row::Pair("Model", format!("{} · effort {}", agent.model, agent.effort.as_deref().unwrap_or("default"))),
        Row::Pair("Requests", format!("{} · {} in · {} out", mine.len(), short(sent), short(if got > 0 { got } else { output }))),
        Row::Pair("Open for", crate::picker::spell_duration(span)),
        Row::Pair("Comparison", format!("{} if bought from a commercial provider — Blablador is free", crate::price::money(crate::price::usd(sent, got)))),
    ];

    // The period, so the page is not only about the last sixty seconds.
    let (requests, input, out) = stats.totals(days);
    let all: u64 = by_model.iter().map(|m| m.input + m.output).sum();
    let mut period = vec![
        Row::Pair("Requests", group(requests)),
        Row::Pair("Tokens", format!("{} in · {} out", short(input), short(out))),
    ];
    if !by_model.is_empty() {
        let share = by_model
            .iter()
            .take(4)
            .map(|m| format!("{} {:.0}%", m.model, if all == 0 { 0.0 } else { (m.input + m.output) as f64 / all as f64 * 100.0 }))
            .collect::<Vec<_>>()
            .join(" · ");
        period.push(Row::Pair("Share", share));
    }
    vec![("Rate limits".into(), limits), ("This session".into(), session), ("This period".into(), period)]
}

/// A span of seconds as "77d 4h 22m", leaving out the parts that are zero.
fn spell_span(seconds: i64) -> String {
    let (d, h, m) = (seconds / 86_400, seconds % 86_400 / 3600, seconds % 3600 / 60);
    match (d, h) {
        (0, 0) => format!("{m}m"),
        (0, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h {m}m"),
    }
}

fn day_name(day: i64) -> String {
    let (_, month, number, ..) = crate::util::civil(day * 86_400);
    format!("{} {number}", ["", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][month as usize])
}

fn overview_sections(stats: &crate::stats::Stats, days: Option<i64>) -> Sections {
    let s = stats.summary(days);
    if s.requests == 0 {
        return vec![("".into(), vec![Row::Note("Nothing recorded yet. Ask something and come back.".into())])];
    }
    let facts = vec![
        ("Favourite model".to_string(), s.favourite.clone().unwrap_or_else(|| "none".into())),
        ("Total tokens".to_string(), short(s.input + s.output)),
        ("Sessions".to_string(), group(s.sessions)),
        ("Longest session".to_string(), spell_span(s.longest_session)),
        ("Active days".to_string(), format!("{}/{}", s.active_days, s.span_days)),
        ("Longest streak".to_string(), format!("{} days", s.longest_streak)),
        ("Most active day".to_string(), s.busiest_day.map(day_name).unwrap_or_else(|| "none".into())),
        ("Current streak".to_string(), format!("{} days", s.current_streak)),
        ("Requests".to_string(), group(s.requests)),
        ("In · out".to_string(), format!("{} · {}", short(s.input), short(s.output))),
        // Blablador is free; this is what the same tokens would have cost elsewhere, for scale.
        ("Worth elsewhere".to_string(), crate::price::money(crate::price::usd(s.input, s.output))),
        ("Free here".to_string(), "Blablador charges nothing".to_string()),
    ];
    vec![
        ("".into(), vec![Row::Heatmap(s.per_day)]),
        ("".into(), vec![Row::Grid(facts)]),
        ("".into(), vec![Row::Note(format!(
            "\"Worth elsewhere\" is these tokens at {} — a comparison, not a bill. Kept on this machine only, in stats.jsonl.",
            crate::price::REFERENCE.name
        ))]),
    ]
}

fn models_sections(stats: &crate::stats::Stats, days: Option<i64>) -> Sections {
    let by_model = stats.by_model(days);
    if by_model.is_empty() {
        return vec![("".into(), vec![Row::Note("Nothing recorded yet. Ask something and come back.".into())])];
    }
    let all: u64 = by_model.iter().map(|m| m.input + m.output).sum();
    let (series, ends) = stats.per_day_by_model(days, 5);
    let facts: Vec<(String, String)> = by_model
        .iter()
        .map(|m| {
            let share = if all == 0 { 0.0 } else { (m.input + m.output) as f64 / all as f64 * 100.0 };
            let limited = if m.limited > 0 { format!(" · {} limited", m.limited) } else { String::new() };
            (
                format!("{} ({:.0}%)", m.model, share),
                format!("in {} · out {} · {} req · {} elsewhere{limited}", short(m.input), short(m.output), group(m.requests), crate::price::money(crate::price::usd(m.input, m.output))),
            )
        })
        .collect();
    vec![
        ("".into(), vec![Row::Series { title: "Tokens a day".into(), series, ends }]),
        ("".into(), vec![Row::Grid(facts)]),
    ]
}

/// Every page, with the date ranges worked out in advance so `r` is instant.
pub fn build(agent: &Agent, settings: &Settings, output: u64, permissions: &str) -> Panel {
    let stats = crate::stats::load();
    let periods = |make: &dyn Fn(Option<i64>) -> Sections| crate::stats::PERIODS.iter().map(|(_, days)| make(*days)).collect::<Vec<_>>();
    Panel::tabbed("bla", vec![
        Tab::new("Status", session_sections(agent, settings, output, permissions)),
        Tab::new("Config", config_sections(agent, settings)),
        Tab { name: "Usage".into(), views: vec![View { name: String::new(), periods: periods(&|d| usage_sections(&stats, d, agent, output)) }] },
        Tab {
            name: "Stats".into(),
            views: vec![
                View { name: "Overview".into(), periods: periods(&|d| overview_sections(&stats, d)) },
                View { name: "Models".into(), periods: periods(&|d| models_sections(&stats, d)) },
            ],
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::Stats;

    #[test]
    fn window_options_stop_at_what_the_model_holds() {
        // Offering 500k on a 128K model would be offering a setting that does nothing.
        let small = window_options(128_000);
        assert_eq!(small[0].0, "auto");
        assert!(small.iter().all(|(_, v)| v.as_u64().is_none_or(|n| n < 128_000)));
        assert!(window_options(0).len() == 1, "an unknown window offers only auto");
    }

    #[test]
    fn the_scale_climbs_in_even_steps_sized_to_the_model() {
        // Ten rungs of the same size, each a round number: a scale, not an arbitrary list.
        let options = window_options(1_000_000);
        let big: Vec<&str> = options.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(big, ["auto", "100k", "200k", "300k", "400k", "500k", "600k", "700k", "800k", "900k"]);
        // A small model gets a small step rather than one usable choice.
        let small = window_options(128_000);
        assert_eq!(small[1].0, "10k");
        assert_eq!(small[2].0, "20k");
    }

    /// Blablador counts requests a minute, so bla's own rate in that window is the one number that
    /// actually predicts a refusal — and it is the only one bla can know.
    #[test]
    fn usage_reports_the_rate_bla_itself_sent_in_the_last_minute() {
        let now = 10_000i64;
        let lines = format!(
            "{{\"t\":{},\"type\":\"request\",\"model\":\"a\",\"in\":1,\"out\":1,\"s\":\"s\"}}\n\
             {{\"t\":{},\"type\":\"request\",\"model\":\"a\",\"in\":1,\"out\":1,\"s\":\"s\"}}\n\
             {{\"t\":{},\"type\":\"request\",\"model\":\"b\",\"in\":1,\"out\":1,\"s\":\"s\"}}\n",
            now - 10,
            now - 50,
            now - 600
        );
        let stats = crate::stats::parse(&lines);
        let text = crate::picker::Panel::simple("Usage", vec![("".into(), limit_rows(&stats, None, now))]).text();
        assert!(text.contains("a 2"), "two of model a went out inside the minute: {text}");
        assert!(!text.contains("b 1"), "model b was ten minutes ago, so it is not in the minute: {text}");
    }

    #[test]
    fn a_refusal_says_whether_the_wait_is_over() {
        let now = 10_000i64;
        let lines = format!(
            "{{\"t\":{},\"type\":\"request\",\"model\":\"a\",\"in\":1,\"out\":1,\"s\":\"s\"}}\n\
             {{\"t\":{},\"type\":\"limit\",\"model\":\"a\",\"retry\":60}}\n",
            now - 100,
            now - 10
        );
        let waiting = crate::picker::Panel::simple("U", vec![("".into(), limit_rows(&crate::stats::parse(&lines), None, now))]).text();
        assert!(waiting.contains("50s left"), "the wait is still running: {waiting}");
        // The same refusal, long past: no countdown, just that it happened.
        let over = crate::picker::Panel::simple("U", vec![("".into(), limit_rows(&crate::stats::parse(&lines), None, now + 600))]).text();
        assert!(over.contains("over"), "the wait has elapsed: {over}");
    }

    /// Blablador is free, so the figure is a comparison and has to read as one wherever it appears.
    #[test]
    fn stats_say_what_the_tokens_would_have_cost_elsewhere() {
        let stats = crate::stats::parse(
            "{\"t\":1000,\"type\":\"request\",\"model\":\"a\",\"in\":1000000,\"out\":1000000,\"s\":\"s\"}\n",
        );
        let overview = crate::picker::Panel::simple("S", overview_sections(&stats, None)).text();
        // A million in and a million out at the reference rates.
        assert!(overview.contains("$60"), "the comparison is shown: {overview}");
        assert!(overview.contains("not a bill"), "and framed as a comparison: {overview}");
        assert!(overview.contains("charges nothing"), "and says Blablador is free: {overview}");
        let models = crate::picker::Panel::simple("S", models_sections(&stats, None)).text();
        assert!(models.contains("elsewhere"), "each model carries it too: {models}");
    }

    #[test]
    fn a_quiet_history_still_renders_every_page() {
        // Nothing recorded must not mean an empty or panicking panel.
        let stats = Stats::default();
        assert!(!limit_rows(&stats, None, 1_000).is_empty());
        assert!(!overview_sections(&stats, None).is_empty());
        let models = models_sections(&stats, None);
        assert_eq!(models.len(), 1);
    }

    #[test]
    fn a_rate_limit_is_named_and_everything_else_is_left_unsaid() {
        // bla cannot know about models it never called, so it must not imply they are fine.
        let stats = crate::stats::parse(
            "{\"t\":1,\"type\":\"request\",\"model\":\"big\",\"in\":10,\"out\":1}\n{\"t\":2,\"type\":\"limit\",\"model\":\"big\",\"retry\":60}\n",
        );
        let text = crate::picker::Panel::simple("Usage", vec![("Rate limits".into(), limit_rows(&stats, None, 1_000))]).text();
        assert!(text.contains("big"), "the limited model is named: {text}");
        assert!(text.contains("1 · 1 refused us"), "counts only models actually used: {text}");
    }
}
