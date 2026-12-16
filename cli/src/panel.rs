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

/// The registry id this conversation answers to, if it has a record: what `/jobs` lists and `send_message`
/// addresses. This process's own id first, since that is the mailbox it reads; otherwise the record that points
/// at this session. Both are only trusted when the index actually holds them.
fn agent_id_for(session_id: &str, me: Option<String>) -> Option<String> {
    let me = me.filter(|me| crate::registry::all().iter().any(|a| &a.id == me));
    me.or_else(|| crate::registry::for_session(session_id).map(|a| a.id))
}

/// The rows that say which conversation this is. A conversation had two identifiers shown as "Name" and "ID",
/// with the first falling back to the second, so an unnamed session read the same twice and neither said what it
/// was for. Each value is the bare identifier, alone on its row, so it can be copied. Where the registry gives a
/// conversation the id of its session (every new one) there is one id and one row, which says what else it
/// answers to; a conversation recorded earlier has a different agent id, and gets a row of its own, labelled.
fn identity_rows(session_id: &str, title: &str, agent_id: Option<&str>) -> Vec<Row> {
    // `Session::title` falls back to the id when nothing has named the conversation yet; showing it again under
    // "Name" says nothing and looks like two copies of one value.
    let name = if title.trim().is_empty() || title == session_id { "none yet · /rename NAME gives it one".to_string() } else { title.to_string() };
    let mut rows = vec![Row::Pair("Name", name), Row::Pair("Session ID", session_id.to_string())];
    match agent_id {
        // Nothing to add: one conversation, one id. Saying so in a sentence under it only suggests there is
        // something else to know.
        Some(id) if id == session_id => {}
        Some(id) => {
            rows.push(Row::Pair("Agent ID", id.to_string()));
            rows.push(Row::Note("Session ID: /resume ID, bla -r ID. Agent ID: send_message, /jobs.".into()));
        }
        None => {}
    }
    rows
}

fn session_sections(agent: &Agent, settings: &Settings, output: u64, permissions: &str) -> Sections {
    let project = crate::config::project_root(&agent.session.cwd);
    let branch = crate::plugins::context::git_branch(&agent.session.cwd).map(|b| format!(" · ⎇ {b}")).unwrap_or_default();
    let project_name = project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut rows = identity_rows(&agent.session.id, &agent.session.title(), agent_id_for(&agent.session.id, crate::registry::self_id()).as_deref());
    rows.extend([
        Row::Pair("Project", format!("{project_name}{branch}")),
        Row::Pair("Folder", crate::util::display_path(&crate::util::home(), &agent.session.cwd)),
        Row::Pair("Model", match (agent.effort.as_deref(), agent.provider.ignores_effort(&agent.model)) {
            (Some(e), true) => format!("{} · effort {e}, which this model ignores", agent.model),
            (Some(e), false) => format!("{} · effort {e}", agent.model),
            (None, _) => format!("{} · effort default", agent.model),
        }),
        Row::Pair("Permissions", permissions.to_string()),
        Row::Pair("Messages", format!("{} · {} output tokens this session", agent.session.messages.len(), group(output))),
    ]);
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

/// How many models a list on a page names before folding the rest into one line.
const NAMED: usize = 4;

/// A list as rows under one label: `Row::Pair` is one line and loses whatever does not fit at the end, so
/// several models joined into one value kept the first model's name and dropped every figure after it. Blablador's
/// own model names are long enough to fill a line alone ("01 - GPT-OSS-120b - an open model released by …").
/// One row each, with the figure first so that what gets cut is the name, and the label only on the first.
fn listed(label: &'static str, lines: Vec<String>) -> Vec<Row> {
    lines.into_iter().enumerate().map(|(i, line)| Row::Pair(if i == 0 { label } else { "" }, line)).collect()
}

/// "3 other models", for the line that stands in for everything past the first few.
fn others(n: usize) -> String {
    format!("{n} other model{}", if n == 1 { "" } else { "s" })
}

/// What each model took of the period, busiest first, as a percentage that leads its line.
fn share_rows(by_model: &[crate::stats::ModelTotals]) -> Vec<Row> {
    let all: u64 = by_model.iter().map(|m| m.input + m.output).sum();
    let percent = |tokens: u64| format!("{:.0}%", if all == 0 { 0.0 } else { tokens as f64 / all as f64 * 100.0 });
    let mut lines: Vec<String> = by_model.iter().take(NAMED).map(|m| format!("{:>4}  {}", percent(m.input + m.output), m.model)).collect();
    if by_model.len() > NAMED {
        let rest: u64 = by_model[NAMED..].iter().map(|m| m.input + m.output).sum();
        lines.push(format!("{:>4}  {}", percent(rest), others(by_model.len() - NAMED)));
    }
    listed("Share", lines)
}

/// What bla sent in the last minute, per model, busiest first. This is the window Blablador itself counts
/// in, so the count has to survive a long name.
fn rate_rows(recent: &[(String, usize)]) -> Vec<Row> {
    if recent.is_empty() {
        return vec![Row::Pair("Last minute", "nothing in the last minute".into())];
    }
    let mut lines: Vec<String> = recent.iter().take(NAMED).map(|(m, n)| format!("{n:>3} req  {m}")).collect();
    if recent.len() > NAMED {
        let rest: usize = recent[NAMED..].iter().map(|(_, n)| n).sum();
        lines.push(format!("{rest:>3} req  {}", others(recent.len() - NAMED)));
    }
    listed("Last minute", lines)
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
    let limited: Vec<&crate::stats::ModelTotals> = by_model.iter().filter(|m| m.limited > 0).collect();
    let mut limits = rate_rows(&recent);
    limits.push(Row::Pair("Models used", if by_model.is_empty() { "none yet".into() } else { format!("{} · {} refused us", by_model.len(), limited.len()) }));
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
    let mut period = vec![
        Row::Pair("Requests", group(requests)),
        Row::Pair("Tokens", format!("{} in · {} out", short(input), short(out))),
    ];
    period.extend(share_rows(&by_model));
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
            // The share leads the value, not the name: a name is cut at the end when it is long, and the
            // share is not something to lose with it.
            (
                m.model.clone(),
                format!("{share:.0}% · in {} · out {} · {} req · {} elsewhere{limited}", short(m.input), short(m.output), group(m.requests), crate::price::money(crate::price::usd(m.input, m.output))),
            )
        })
        .collect();
    vec![
        ("".into(), vec![Row::Series { title: "Tokens a day".into(), series, ends }]),
        ("".into(), vec![Row::Grid(facts)]),
    ]
}

/// Every page, with the date ranges worked out in advance so `r` is instant.
/// Every agent this bla knows about, as a tree, with what each is spending. Until there was one record for all
/// of them, a fan-out run left no trace at all and a swarm could only be watched one swarm at a time.
pub fn agent_sections(jobs: Option<&str>) -> Sections {
    // This conversation and what it started. Another session's agents belong to that session.
    //
    // This conversation is not one of its own agents: you are reading this inside it. It was once counted in
    // the totals, on the grounds that what it spends is spent — but then a page with nothing running at all
    // said "Running: 1", and the only honest answer to "what is running?" was "you are". The tallies are
    // about the agents, so the conversation is taken out of them first.
    let me = crate::registry::self_id();
    let agents: Vec<crate::registry::Agent> = crate::registry::mine().into_iter().filter(|a| Some(&a.id) != me.as_ref()).collect();
    let mut out: Sections = Vec::new();

    let live = agents.iter().filter(|a| a.live()).count();
    let requests: u64 = agents.iter().map(|a| a.requests).sum();
    let tokens: u64 = agents.iter().map(|a| a.tokens).sum();
    out.push((
        "Now".into(),
        vec![Row::Grid(vec![
            ("Running".into(), live.to_string()),
            ("Started".into(), agents.len().to_string()),
            ("Requests".into(), group(requests)),
            ("Tokens".into(), group(tokens)),
        ])],
    ));

    // Rate limits are the thing that actually stops a swarm, and the only word the endpoint gives is a refusal.
    // A hold lasts seconds, so a page that showed only live ones was blank almost always and told you nothing
    // about whether you have been hitting the limit at all. Recent refusals answer that.
    let waiting = crate::pace::waiting();
    let mut limits: Vec<Row> = waiting
        .iter()
        .map(|(model, left)| Row::Pair("Held now", format!("{model} · {}s left", left.as_secs())))
        .collect();
    let recent = crate::stats::load();
    let mut lately: Vec<&crate::stats::Limit> = recent.limits_in(Some(1));
    lately.sort_by_key(|l| std::cmp::Reverse(l.at));
    let held: Vec<&str> = waiting.iter().map(|(m, _)| m.as_str()).collect();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    for limit in lately.iter().take(4) {
        if held.contains(&limit.model.as_str()) {
            continue;
        }
        let asked = limit.retry.map(|s| format!(", asked for {s}s")).unwrap_or_default();
        limits.push(Row::Pair("Refused", format!("{} · {} ago{asked}", limit.model, spell_span((now - limit.at).max(0)))));
    }
    if limits.is_empty() {
        limits.push(Row::Note("No model has refused a request today.".into()));
    }
    out.push((format!("Rate limits · {} today", lately.len()), limits));

    // Commands only. An agent is a job too — it is in the same table, with the same id — but it is listed
    // below under Agents, where its state, its model and what it spent can be said properly. Listing it in
    // both places counted one agent twice and made a conversation look busier than it was.
    if let Some(text) = jobs {
        let commands: Vec<&str> = text
            .lines()
            .filter(|l| l.split("  ").nth(2).map(str::trim) != Some(crate::jobs::Sort::Agent.label()))
            .collect();
        // Which job, what it is called, how it is. Not the command itself: this is a list to find something
        // in, and a hundred lines of shell in it is not a title, it is the page.
        let rows: Vec<Row> = match commands.as_slice() {
            [] | ["No background jobs."] => vec![Row::Note("No background commands.".into())],
            listed => listed
                .iter()
                .map(|line| {
                    let fields: Vec<&str> = line.split("  ").map(str::trim).filter(|f| !f.is_empty()).collect();
                    match (fields.first(), fields.get(1), fields.get(3)) {
                        (Some(id), Some(name), Some(status)) => Row::Note(format!("{id}  {}  ·  {status}", crate::util::clip(name, 40))),
                        _ => Row::Note(crate::util::clip(line.trim(), 100).to_string()),
                    }
                })
                .collect(),
        };
        out.push(("Commands".into(), rows));
    }

    if agents.is_empty() {
        out.push(("Agents".into(), vec![Row::Note("This conversation has not started any agents.".into())]));
        return out;
    }

    // Children under their parent, so who started what is visible. Anything whose parent is not in the record
    // is shown at the top rather than dropped.
    let known: std::collections::HashSet<&str> = agents.iter().map(|a| a.id.as_str()).collect();
    let mut rows = Vec::new();
    let mut draw: Vec<(usize, &crate::registry::Agent)> = Vec::new();
    for agent in agents.iter().filter(|a| a.parent.as_deref().is_none_or(|p| !known.contains(p))) {
        draw.push((0, agent));
        let mut stack = vec![(1usize, agent.id.as_str())];
        while let Some((depth, parent)) = stack.pop() {
            for child in agents.iter().filter(|a| a.parent.as_deref() == Some(parent)) {
                draw.push((depth, child));
                stack.push((depth + 1, child.id.as_str()));
            }
        }
    }
    for (depth, agent) in draw {
        let indent = "  ".repeat(depth.min(4));
        // Running first, so a glance down the column finds what is still going.
        let mark = match agent.state {
            crate::registry::State::Working => "●",
            crate::registry::State::Waiting | crate::registry::State::Starting => "○",
            _ => "·",
        };
        let doing = if agent.doing.is_empty() { String::new() } else { format!(" · {}", agent.doing) };
        let spent = if agent.requests == 0 { "nothing yet".into() } else { format!("{} req, {} tok", agent.requests, group(agent.tokens)) };
        rows.push(Row::Note(format!(
            "{indent}{mark} {} · {} · {} · {spent}{doing}",
            crate::util::clip(&describe(agent), 34),
            agent.state.label(),
            crate::util::clip(&agent.model, 24),
        )));
    }
    out.push(("Agents".into(), rows));
    out
}

/// What one agent has been doing, read from the events it wrote. A list of agents is a directory, not a
/// monitor: the point of knowing an agent exists is being able to look at what it did.
pub fn agent_events(id: &str, most: usize) -> Sections {
    let Ok(text) = std::fs::read_to_string(crate::registry::log_of(id)) else {
        return vec![("Events".into(), vec![Row::Note("Nothing recorded for this agent.".into())])];
    };
    let mut rows = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let kind = v["type"].as_str().unwrap_or_default();
        let row = match kind {
            // What it was woken with, which is the thing you most want to see first.
            "wake" => Some(format!("woken on {} · {}", v["model"].as_str().unwrap_or("?"), crate::util::clip(v["prompt"].as_str().unwrap_or_default(), 160))),
            "tool_start" => Some(format!("· {} {}", v["name"].as_str().unwrap_or_default(), crate::util::clip(v["summary"].as_str().unwrap_or_default(), 120))),
            "text" => v["text"].as_str().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).map(|t| crate::util::clip(&t, 200).to_string()),
            "error" => Some(format!("error: {}", crate::util::clip(v["text"].as_str().unwrap_or_default(), 160))),
            "usage" => Some(format!(
                "spent {} in, {} out",
                group(v["input"].as_u64().unwrap_or(0)),
                group(v["output"].as_u64().unwrap_or(0))
            )),
            _ => None,
        };
        if let Some(row) = row {
            rows.push(Row::Note(row));
        }
    }
    // The end is the interesting part of a log.
    let skip = rows.len().saturating_sub(most);
    let rows = if skip > 0 { rows.split_off(skip) } else { rows };
    vec![("Events".into(), if rows.is_empty() { vec![Row::Note("Nothing recorded for this agent.".into())] } else { rows })]
}

/// What to call an agent. Its own name where it has one; otherwise what kind it is and enough of its id to tell
/// two apart, because a list of four rows all reading "session" names nothing.
fn describe(agent: &crate::registry::Agent) -> String {
    // The conversation you are reading this in. Calling it by its id, among the agents it started, reads as
    // though it were one of them.
    if crate::registry::self_id().as_deref() == Some(agent.id.as_str()) {
        return if agent.name.trim().is_empty() { "main".into() } else { format!("main · {}", agent.name) };
    }
    if !agent.name.trim().is_empty() {
        return agent.name.clone();
    }
    let tail: String = agent.id.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{} {tail}", agent.kind.label())
}

/// What a conversation has been saying, read back from its own session file. A `task` child or a swarm member
/// writes an event log; a session does not, because its events are the screen you are looking at — but stepping
/// into one still has to show something, or the view is a dead end.
fn session_lines(session: &str, most: usize) -> Vec<Row> {
    let path = crate::util::bla_home().join("sessions").join(format!("{session}.jsonl"));
    let Ok(text) = std::fs::read_to_string(path) else {
        return vec![Row::Note("Nothing recorded for this conversation.".into())];
    };
    let mut rows = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let message = &v["message"];
        let who = message["role"].as_str().unwrap_or_default();
        let said = message["content"].as_str().unwrap_or_default().trim();
        if said.is_empty() || !matches!(who, "user" | "assistant") {
            continue;
        }
        let mark = if who == "user" { "›" } else { "·" };
        rows.push(Row::Note(format!("{mark} {}", crate::util::clip(said, 160))));
    }
    let skip = rows.len().saturating_sub(most);
    let rows = if skip > 0 { rows.split_off(skip) } else { rows };
    if rows.is_empty() {
        vec![Row::Note("Nothing said yet.".into())]
    } else {
        rows
    }
}

/// The Agents tab: everything at once, then one view per agent, so you can step into the one you care about with
/// ← and → instead of only reading a list of names. Every agent gets one — a view that exists for some of them
/// and not others is worse than none, because the arrows then do nothing and nothing says why.
/// The three pages `/jobs` is made of: everything at a glance, the commands, and the agents.
///
/// Each is one page with a list down it, not a row of pages across the top. A row works for a handful of
/// fixed things and breaks the moment there can be hundreds — it runs off the screen and what is past the
/// edge cannot be reached. A column always works: the arrows move down it, the one you are on shows its
/// detail, `k` stops it, and Enter goes to it.
pub fn job_tabs(jobs: Option<&str>, output: &dyn Fn(usize) -> Option<String>) -> Vec<crate::picker::Tab> {
    vec![
        crate::picker::Tab::new("All", agent_sections(jobs)),
        // Running first and finished under it: what is still going is what you came to look at, and what has
        // ended is history you may still want to read. Mixed together, the one you want is wherever it
        // happens to fall.
        crate::picker::Tab::new(
            "Commands",
            vec![("Running".into(), command_entries(jobs, output, true)), ("Finished".into(), command_entries(jobs, output, false))],
        ),
        // The same shape as the commands: what is working first, what is idle or finished under it. Retired
        // ones are a page of their own rather than a third section, so they are one key away instead of under
        // everything you came to look at: they cannot be reached or woken, and the only reason to open them is
        // to read what one did before it ended.
        crate::picker::Tab {
            name: "Agents".into(),
            views: vec![
                crate::picker::View {
                    name: "Current".into(),
                    periods: vec![vec![
                        ("Working".into(), agent_entries(Shown::Working)),
                        ("Idle".into(), agent_entries(Shown::Idle)),
                    ]],
                    opens: None,
                    kills: None,
                },
                crate::picker::View { name: "Retired".into(), periods: vec![vec![(String::new(), agent_entries(Shown::Retired))]], opens: None, kills: None },
            ],
        },
    ]
}

/// Which agents a page is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// Running, and it has said something recently enough to believe.
    Working,
    /// Stopped, but it keeps a conversation and an owner, so writing to it starts it again.
    Idle,
    /// Over for good. Listed for its record alone.
    Retired,
}

/// How much of a long command is shown before the rest is folded away, and how much of its output.
const COMMAND_LINES: usize = 6;
const OUTPUT_LINES: usize = 20;

/// One entry per background command, newest last, with what it is and what it has written.
fn command_entries(jobs: Option<&str>, output: &dyn Fn(usize) -> Option<String>, running: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for line in jobs.unwrap_or_default().lines() {
        let fields: Vec<&str> = line.split("  ").map(str::trim).filter(|f| !f.is_empty()).collect();
        let Some(id) = fields.first().and_then(|n| n.parse::<usize>().ok()) else { continue };
        let name = fields.get(1).copied().unwrap_or("job");
        let sort = fields.get(2).copied().unwrap_or_default();
        if sort == crate::jobs::Sort::Agent.label() {
            continue;
        }
        let status = fields.get(3).copied().unwrap_or_default();
        if (status.starts_with("running") || status == "stopping") != running {
            continue;
        }
        let what = fields.get(4).copied().unwrap_or_default().trim_matches(['(', ')']);
        // Two parts, said so: what was run, and what it wrote. A command can be a hundred lines of shell —
        // putting it in the heading makes the heading unreadable and tells you nothing at a glance, and
        // running it into the output leaves you unable to tell which is which.
        let mut detail = vec!["Command".to_string()];
        detail.extend(what.lines().take(COMMAND_LINES).map(|l| format!("  {}", crate::util::clip(l, 200))));
        if what.lines().count() > COMMAND_LINES {
            detail.push(format!("  … {} more lines", what.lines().count() - COMMAND_LINES));
        }
        detail.push(String::new());
        detail.push("Output".to_string());
        match output(id) {
            Some(text) if !text.trim().is_empty() => {
                let lines: Vec<&str> = text.lines().collect();
                detail.extend(lines[lines.len().saturating_sub(OUTPUT_LINES)..].iter().map(|l| format!("  {}", crate::util::clip(l, 200))));
            }
            _ => detail.push("  Nothing written yet.".into()),
        }
        // The heading says which job and how it is, and nothing else: it has one line to be read in.
        rows.push(Row::Entry { id: format!("job:{id}"), label: format!("{id}  {}  ·  {status}", crate::util::clip(name, 40)), detail });
    }
    if rows.is_empty() {
        rows.push(Row::Note(
            if running { "Nothing running. bash with run_in_background starts one." } else { "Nothing has finished yet." }.into(),
        ));
    }
    rows
}

/// One entry per agent, newest first, with what it is and the last of what it said.
fn agent_entries(shown: Shown) -> Vec<Row> {
    let me = crate::registry::self_id();
    let all = crate::registry::mine();
    let mut agents: Vec<crate::registry::Agent> = all
        .iter()
        .filter(|a| Some(&a.id) != me.as_ref())
        .filter(|a| match shown {
            Shown::Working => a.live(),
            Shown::Idle => !a.live() && a.wakeable(),
            Shown::Retired => a.state == crate::registry::State::Retired,
        })
        .cloned()
        .collect();
    agents.reverse();
    if agents.is_empty() {
        return vec![Row::Note(
            match shown {
                Shown::Working => "Nothing is working for this conversation.",
                Shown::Idle => "No agents are waiting to be asked again.",
                Shown::Retired => "Nothing has been retired here.",
            }
            .into(),
        )];
    }
    agents
        .into_iter()
        .map(|agent| {
            // Depth only once there is a tree to be lost in: everything this conversation starts itself is 1.
            let deep = match crate::registry::depth_of(&agent.id, &all) {
                n if n > 1 => format!(" · depth {n}"),
                _ => String::new(),
            };
            let mut detail = vec![
                format!("{} · {} · {} req · {} tokens{deep}", agent.kind.label(), agent.model, agent.requests, group(agent.tokens)),
                match agent.fullness() {
                    Some((used, window)) => format!("Context {}", crate::plugins::messages::said_fullness(used, window)),
                    None => "Context: it has not sent a request yet".to_string(),
                },
                agent.id.clone(),
            ];
            // What it actually did, which is the reason to look at it at all.
            let said = if crate::registry::log_of(&agent.id).is_file() {
                agent_events(&agent.id, 12)
            } else if let Some(session) = &agent.session {
                vec![("Said".into(), session_lines(session, 12))]
            } else {
                Vec::new()
            };
            for (_, rows) in said {
                for row in rows {
                    if let Row::Note(text) = row {
                        detail.push(text);
                    }
                }
            }
            Row::Entry {
                id: format!("agent:{}", agent.id),
                label: format!("{}  ·  {}", crate::util::clip(&describe(&agent), 40), agent.state.label()),
                detail,
            }
        })
        .collect()
}



pub fn build(agent: &Agent, settings: &Settings, output: u64, permissions: &str) -> Panel {
    let stats = crate::stats::load();
    let periods = |make: &dyn Fn(Option<i64>) -> Sections| crate::stats::PERIODS.iter().map(|(_, days)| make(*days)).collect::<Vec<_>>();
    Panel::tabbed("bla", vec![
        Tab::new("Status", session_sections(agent, settings, output, permissions)),
        Tab::new("Config", config_sections(agent, settings)),
        Tab { name: "Usage".into(), views: vec![View { name: String::new(), periods: periods(&|d| usage_sections(&stats, d, agent, output)), opens: None, kills: None }] },
        Tab {
            name: "Stats".into(),
            views: vec![
                View { name: "Overview".into(), periods: periods(&|d| overview_sections(&stats, d)), opens: None, kills: None },
                View { name: "Models".into(), periods: periods(&|d| models_sections(&stats, d)), opens: None, kills: None },
            ],
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::Stats;

    /// A shell job gets a page of its own; an agent already has one further down, so it must not get two.
    /// And deciding that by the kind field, not by the word appearing somewhere in the line, or a command
    /// that merely mentions an agent loses its page.
    #[test]
    fn a_shell_job_is_listed_and_an_agent_is_not_listed_twice() {
        // Names with spaces in them are the ordinary case for an agent: its name is what it was asked to do.
        let listing = "1  build the docs  command  running for 3 s  (cargo build)\n\
                       2  scan the parser  agent  answered (1 tool call, 2k tokens)  (read the parser)\n\
                       3  hunt  command  running for 1 s  (grep -r agent src/)";
        let rows = command_entries(Some(listing), &|id| Some(format!("output of {id}")), true);
        let labels: Vec<String> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Entry { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect();
        assert!(labels.iter().any(|l| l.contains("build the docs")), "a command is listed: {labels:?}");
        assert!(labels.iter().any(|l| l.contains("hunt")), "even one whose command says \"agent\": {labels:?}");
        assert!(!labels.iter().any(|l| l.contains("scan the parser")), "an agent belongs on the agents page, not here: {labels:?}");
    }

    fn pairs(rows: &[Row]) -> Vec<(&'static str, String)> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Pair(label, value) => Some((*label, value.clone())),
                _ => None,
            })
            .collect()
    }

    /// The bug: "Name" fell back to the session id, so an unnamed conversation read the same id twice under two
    /// labels, and an older conversation's agent id, which `/jobs` and `send_message` use, was nowhere on the page.
    #[test]
    fn status_tells_the_session_id_from_the_agent_id() {
        // A conversation recorded before the two were made one: two ids, each on a row of its own.
        let rows = identity_rows("20261216-032130-8d8732", "20261216-032130-8d8732", Some("session-20261216-032130-fe37"));
        let shown = pairs(&rows);
        assert_eq!(shown[1], ("Session ID", "20261216-032130-8d8732".to_string()), "the bla session id, under the name bla gives it");
        assert_eq!(shown[2], ("Agent ID", "session-20261216-032130-fe37".to_string()), "the registry id on its own row, nothing else in it");
        assert!(!shown[0].1.contains("20261216-032130-8d8732"), "an unnamed session does not show its id as its name: {:?}", shown[0]);
        assert!(shown[0].1.contains("none yet"), "it says plainly that it has no name: {:?}", shown[0]);
        assert!(shown.iter().all(|(label, _)| *label != "ID"), "the bare \"ID\" is what could not be told apart");

        // A conversation that has a name shows it.
        let named = pairs(&identity_rows("20260101-000000-aaaaaa", "Fix the parser", Some("session-old-3b80")));
        assert_eq!(named[0], ("Name", "Fix the parser".to_string()));
        assert_eq!(named[1].1, "20260101-000000-aaaaaa");
        assert_eq!(named[2].1, "session-old-3b80");
    }

    /// Where the agent id is the session id there is one id, shown once and said once. A second row with the
    /// same value would be the old confusion again, and a sentence explaining that one id is one id only
    /// suggests there is something more to know.
    #[test]
    fn one_id_is_shown_once_and_nothing_else_is_said_about_it() {
        let rows = identity_rows("20261216-033035-7a8d8c", "Fix the parser", Some("20261216-033035-7a8d8c"));
        let shown = pairs(&rows);
        assert_eq!(shown, vec![("Name", "Fix the parser".to_string()), ("Session ID", "20261216-033035-7a8d8c".to_string())]);
        assert!(!rows.iter().any(|r| matches!(r, Row::Note(_))), "nothing is added under it");
    }

    /// No registry record, no agent row: a missing id is not made up, and the page still says which session it is.
    #[test]
    fn a_conversation_with_no_agent_record_shows_only_its_session_id() {
        let shown = pairs(&identity_rows("abc-123", "Hello", None));
        assert_eq!(shown, vec![("Name", "Hello".to_string()), ("Session ID", "abc-123".to_string())]);
    }

    /// The lookup reads the registry: a session that was recorded finds its agent id, one that never ran does not.
    #[test]
    fn the_agent_id_comes_from_the_registry_record_of_the_session() {
        let session = format!("sess-panel-{}", crate::util::random_hex(6));
        let id = format!("session-panel-{}", crate::util::random_hex(6));
        let mut h = crate::registry::Handle::start(&id, crate::registry::Kind::Session, None, "", "m");
        h.session(&session);
        assert_eq!(agent_id_for(&session, None), Some(id.clone()));
        assert_eq!(agent_id_for(&session, Some(id.clone())), Some(id.clone()), "this process's own id, once the index holds it");
        assert_eq!(agent_id_for(&session, Some("an-id-nothing-recorded".into())), Some(id), "an id with no record is not trusted");
        assert_eq!(agent_id_for(&format!("never-ran-{}", crate::util::random_hex(6)), None), None);
    }

    /// Stepping into an agent has to show what it actually did, read back from the events it wrote. Without
    /// this the agents page is a list of names, which is a directory and not a monitor.
    #[test]
    fn an_agents_own_view_reads_back_what_it_did() {
        let id = format!("task-panel-{}", crate::util::random_hex(6));
        std::fs::create_dir_all(crate::registry::agent_dir(&id)).unwrap();
        let log = [
            r#"{"type":"wake","model":"alias-code","prompt":"Find every caller of resolve()"}"#,
            r#"{"type":"tool_start","name":"grep","summary":"resolve("}"#,
            r#"{"type":"text","text":"Four callers, all in context.rs."}"#,
            r#"{"type":"usage","input":1200,"output":80}"#,
            "not json at all",
        ]
        .join("
");
        std::fs::write(crate::registry::log_of(&id), log).unwrap();

        let sections = agent_events(&id, 60);
        let shown: Vec<String> = sections
            .iter()
            .flat_map(|(_, rows)| rows.iter())
            .filter_map(|r| match r {
                Row::Note(text) => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(shown.iter().any(|r| r.contains("woken on alias-code") && r.contains("Find every caller")), "{shown:?}");
        assert!(shown.iter().any(|r| r.contains("grep")));
        assert!(shown.iter().any(|r| r.contains("Four callers")));
        assert!(shown.iter().any(|r| r.contains("spent 1,200 in")));
        assert_eq!(shown.len(), 4, "the unreadable line is skipped, not shown: {shown:?}");

        // An agent with no log at all says so rather than showing an empty page.
        let empty = agent_events("task-nothing-here", 60);
        assert!(empty.iter().flat_map(|(_, r)| r.iter()).any(|r| matches!(r, Row::Note(t) if t.contains("Nothing recorded"))));
        let _ = std::fs::remove_dir_all(crate::registry::agent_dir(&id));
    }

    /// An agent is a job, with an id in the same table — but it is listed under Agents, where its state and
    /// what it spent can be said properly. In both places it was one agent counted twice.
    #[test]
    fn an_agent_is_not_listed_among_the_commands() {
        let listing = "1  lister  agent  answered (1 tool call)  (read the parser)\n\
                       2  build  command  running for 3 s  (cargo build)";
        let sections = agent_sections(Some(listing));
        let (_, rows) = sections.iter().find(|(h, _)| h == "Commands").expect("a commands section");
        let text: Vec<String> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Note(t) => Some(t.clone()),
                _ => None,
            })
            .collect();
        assert!(text.iter().any(|t| t.contains("build")), "a command is listed: {text:?}");
        assert!(!text.iter().any(|t| t.contains("lister")), "an agent is not: {text:?}");
    }

    /// Running first, finished under it: what is still going is what you came to look at.
    #[test]
    fn commands_are_split_into_running_and_finished() {
        let listing = "1  build  command  running for 3 s  (cargo build)\n\
                       2  tests  command  exited with code 0  (cargo test)";
        let label_of = |rows: &[Row]| -> Vec<String> {
            rows.iter()
                .filter_map(|r| match r {
                    Row::Entry { label, .. } => Some(label.clone()),
                    _ => None,
                })
                .collect()
        };
        let going = label_of(&command_entries(Some(listing), &|_| None, true));
        let done = label_of(&command_entries(Some(listing), &|_| None, false));
        assert!(going.iter().any(|l| l.contains("build")) && going.len() == 1, "{going:?}");
        assert!(done.iter().any(|l| l.contains("tests")) && done.len() == 1, "{done:?}");
        assert!(!going.iter().any(|l| l.contains("tests")), "a finished command is not among the running: {going:?}");
    }

    /// The list is what you move through, so each entry has to say which job it is and what it has written.
    #[test]
    fn a_background_command_is_listed_with_what_it_wrote() {
        let listing = "3  build  command  running for 12 s  (cargo build --release)";
        let rows = command_entries(Some(listing), &|id| match id {
            3 => Some("Compiling bla v3.23.0\nFinished in 8.2s".into()),
            _ => Some(String::new()),
        }, true);
        let (id, label, detail) = rows
            .iter()
            .find_map(|r| match r {
                Row::Entry { id, label, detail } => Some((id.clone(), label.clone(), detail.clone())),
                _ => None,
            })
            .expect("the command is listed");
        assert_eq!(id, "job:3", "picking it names the job, which is how it is stopped and read");
        assert!(label.contains("build") && label.contains("running"), "the line says which and how it is: {label}");
        // Two labelled parts: what was run, and what it wrote. A long command must not end up in the
        // heading, where it would push out the one thing the heading is for.
        let command_at = detail.iter().position(|d| d == "Command").expect("the command is labelled");
        let output_at = detail.iter().position(|d| d == "Output").expect("the output is labelled");
        assert!(command_at < output_at, "what was run comes before what it wrote: {detail:?}");
        assert!(detail[command_at..output_at].iter().any(|d| d.contains("cargo build --release")), "{detail:?}");
        assert!(detail[output_at..].iter().any(|d| d.contains("Compiling bla")), "{detail:?}");
        assert!(!label.contains("cargo"), "the command is not in the heading: {label}");

        // A command of many lines is folded rather than filling the page.
        let long: String = (1..=20).map(|n| format!("step {n} && ")).collect();
        let big = command_entries(Some(&format!("4  builder  command  running for 1 s  ({long})")), &|_| None, true);
        let shown = big
            .iter()
            .find_map(|r| match r {
                Row::Entry { detail, .. } => Some(detail.clone()),
                _ => None,
            })
            .expect("listed");
        assert!(shown.len() < 40, "a long command does not fill the page: {} lines", shown.len());

        // One that has written nothing says so rather than showing a blank.
        let silent = command_entries(Some("9  watcher  command  running for 2 s  (npm run watch)"), &|_| Some(String::new()), true);
        assert!(silent.iter().any(|r| matches!(r, Row::Entry { detail, .. } if detail.iter().any(|d| d.contains("Nothing written yet")))));

        // Nothing running: say so, rather than an empty page.
        let none = command_entries(Some("No background jobs."), &|_| None, true);
        assert!(none.iter().any(|r| matches!(r, Row::Note(t) if t.contains("Nothing running"))), "it says so when nothing is running");
    }

    /// Only the end of a long log is worth showing, and it must be the end.
    #[test]
    fn a_long_log_shows_its_most_recent_part() {
        let id = format!("task-long-{}", crate::util::random_hex(6));
        std::fs::create_dir_all(crate::registry::agent_dir(&id)).unwrap();
        let lines: Vec<String> = (1..=40).map(|i| format!(r#"{{"type":"text","text":"step {i}"}}"#)).collect();
        std::fs::write(crate::registry::log_of(&id), lines.join("
")).unwrap();
        let shown: Vec<String> = agent_events(&id, 5)
            .into_iter()
            .flat_map(|(_, rows)| rows.into_iter())
            .filter_map(|r| match r {
                Row::Note(text) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(shown.len(), 5);
        assert_eq!(shown.last().map(String::as_str), Some("step 40"), "the latest is kept");
        assert_eq!(shown.first().map(String::as_str), Some("step 36"));
        let _ = std::fs::remove_dir_all(crate::registry::agent_dir(&id));
    }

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
        assert!(text.contains("2 req  a"), "two of model a went out inside the minute: {text}");
        assert!(!text.contains("1 req  b"), "model b was ten minutes ago, so it is not in the minute: {text}");
    }

    fn totals(model: &str, tokens: u64) -> crate::stats::ModelTotals {
        crate::stats::ModelTotals { model: model.into(), requests: 1, input: tokens, output: 0, limited: 0 }
    }

    /// The rows as drawn at a width, one string per line, without the heading above them.
    fn drawn(rows: Vec<Row>, width: usize) -> Vec<String> {
        let panel = crate::picker::Panel::simple("U", vec![("This period".into(), rows)]);
        crate::picker::body_lines(&panel, width, false, None)
            .iter()
            .skip(1)
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect()
    }

    const LONG: [&str; 6] = [
        "01 - GPT-OSS-120b - an open model released by OpenAI in August 2025",
        "02 - Qwen3 235B A22B Instruct 2507 - the largest Qwen3 mixture of experts model hosted at JSC",
        "03 - Llama 3.3 70B Instruct - Meta's multilingual instruction tuned model",
        "04 - Mistral Large 2 - 123B parameter model from Mistral AI with a long context window",
        "05 - Gemma 3 27B - Google's open weights model with image understanding",
        "06 - Phi 4 reasoning plus",
    ];

    /// The bug: the share was every model's name and percentage joined into one `Pair`, which is one line
    /// that loses its end. With Blablador's long names that kept the first model and dropped every figure
    /// after it, at any width a terminal really has.
    #[test]
    fn the_share_of_each_model_survives_long_names_at_any_width() {
        let by_model: Vec<_> = LONG.iter().enumerate().map(|(i, m)| totals(m, [500, 250, 120, 80, 30, 20][i])).collect();
        let rows = share_rows(&by_model);
        for width in [120, 100, 60, 40] {
            let lines = drawn(share_rows(&by_model), width);
            // Four named and the rest folded into one, each on its own line.
            assert_eq!(lines.len(), 5, "one line a model, and one for the rest at {width}: {lines:#?}");
            for (line, percent) in lines.iter().zip(["50%", "25%", "12%", "8%", "5%"]) {
                assert!(line.chars().count() <= width, "a line is wider than {width}: {line:?}");
                assert!(line.contains(&format!("{percent} ")), "the figure leads the line and is never what gets cut at {width}: {line:?}");
            }
            assert!(lines[0].contains("Share"), "the label is on the first line: {lines:#?}");
            assert!(lines[1..].iter().all(|l| !l.contains("Share")), "and only on the first: {lines:#?}");
            assert!(lines[4].contains("2 other models"), "what is left out is counted, not silently dropped: {lines:#?}");
        }
        // Wide enough, the name is whole.
        assert!(drawn(rows, 120)[0].contains(LONG[0]), "a name that fits is not shortened");
    }

    #[test]
    fn a_share_with_few_models_names_them_all_and_with_none_says_nothing() {
        let lines = drawn(share_rows(&[totals("a", 3), totals("b", 1)]), 80);
        assert_eq!(lines.len(), 2, "{lines:#?}");
        assert!(lines[0].contains("75%  a") && lines[1].contains("25%  b"), "{lines:#?}");
        assert!(share_rows(&[]).is_empty(), "no models, no row");
        // Nothing but empty requests must not divide by zero.
        assert!(drawn(share_rows(&[totals("a", 0)]), 80)[0].contains("0%"));
        // One model over the limit is "1 other model", not "1 other models".
        let five: Vec<_> = ["a", "b", "c", "d", "e"].iter().map(|m| totals(m, 1)).collect();
        assert!(drawn(share_rows(&five), 80)[4].contains("1 other model") && !drawn(share_rows(&five), 80)[4].contains("models"));
    }

    /// Same fault, same page: the requests of the last minute are the count that predicts a refusal, so the
    /// number has to be there for every model even when its name takes the whole line.
    #[test]
    fn the_last_minute_keeps_each_models_count_beside_a_long_name() {
        let recent: Vec<(String, usize)> = LONG.iter().enumerate().map(|(i, m)| (m.to_string(), 9 - i)).collect();
        for width in [100, 60, 40] {
            let lines = drawn(rate_rows(&recent), width);
            assert_eq!(lines.len(), 5, "{lines:#?}");
            assert!(lines[0].contains("Last minute") && lines[0].contains("9 req"), "{lines:#?}");
            assert!(lines[1].contains("8 req") && lines[3].contains("6 req"), "{lines:#?}");
            // Five and four, past the first four, folded into one line of nine.
            assert!(lines[4].contains("9 req  2 other models"), "the rest are summed: {lines:#?}");
            assert!(lines.iter().all(|l| l.chars().count() <= width), "{lines:#?}");
        }
        assert!(drawn(rate_rows(&[]), 80)[0].contains("nothing in the last minute"));
    }

    /// The Models page put the name in the label, and a label was never cut, so a long name pushed the
    /// figures out past the edge of the screen.
    #[test]
    fn the_models_page_keeps_its_figures_on_screen_beside_a_long_name() {
        let stats = crate::stats::parse(
            &LONG
                .iter()
                .enumerate()
                .map(|(i, m)| format!("{{\"t\":{},\"type\":\"request\",\"model\":\"{m}\",\"in\":{},\"out\":10,\"s\":\"s\"}}\n", 100 + i, 1000 * (i + 1)))
                .collect::<String>(),
        );
        for width in [120, 80, 60] {
            let panel = crate::picker::Panel::simple("S", models_sections(&stats, None));
            let page: Vec<String> = crate::picker::body_lines(&panel, width, false, None)
                .iter()
                .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
                .collect();
            let facts: Vec<&String> = page.iter().filter(|l| l.contains("% · in ")).collect();
            assert_eq!(facts.len(), LONG.len(), "every model has its line at {width}: {page:#?}");
            assert!(page.iter().all(|l| l.chars().count() <= width), "nothing runs past {width} columns: {page:#?}");
        }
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
