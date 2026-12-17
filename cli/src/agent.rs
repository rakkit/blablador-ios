//! The loop: ask the model, run the tools it calls, repeat until it answers without tools.
//! Everything around it (the prompt, permissions, compaction, hooks) comes from plugins through the host.

use crate::llm::{Delta, Message, Provider, Request};
use crate::plugin::{Ctx, Decision, Event, Host, Kind, Session as PluginSession, Tool, ToolCtx, ToolOutput};
use crate::session::Session;
use crate::ui::{Approval, Ui};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How many times plugins may keep a finished turn going (a Stop hook, a goal), so it can't loop forever.
const MAX_CONTINUATIONS: usize = 25;

pub struct Agent {
    pub host: Host,
    pub provider: Arc<dyn Provider>,
    pub session: Session,
    pub model: String,
    pub effort: Option<String>,
    pub max_steps: usize,
    /// Model requests for one message that works on a goal, instead of `max_steps`.
    pub goal_max_steps: usize,
    pub interactive: bool,
    /// Approve everything that would ask (--yes).
    pub yes: bool,
    /// Whether "always" is saved for the project. Off for the Telegram bridge: answers there are for the session only.
    pub persist_approvals: bool,
    pub cancel: Arc<AtomicBool>,
    /// Extra instructions from -s.
    pub instructions: Option<String>,
    /// While the user is talking rather than typing: write the answer to be heard.
    pub spoken: bool,
    /// Whether the system prompt names the model answering (the `modelInPrompt` setting).
    pub name_model: bool,
    /// This conversation's own entry in the agent registry, so its spending is counted beside its children's.
    /// A bridge that is not a registered agent leaves it unset.
    pub registered: Option<Arc<Mutex<crate::registry::Handle>>>,
    system: Option<String>,
    always: HashSet<String>,
    turn: usize,
    /// How often each exact tool call came this message, to catch a model going round in circles.
    repeats: std::collections::HashMap<String, u32>,
}

pub fn base_prompt(cwd: &std::path::Path) -> String {
    // The shell matters: the `bash` tool runs `cmd /C` on Windows, where the Unix recipes below don't exist.
    let shell = if cfg!(windows) {
        "The bash tool runs through cmd.exe on this Windows machine, so give it cmd commands: dir, type, where, \
         findstr, copy, del, mkdir; path separators are \\. Pipes and redirection work; ls, rg, find, cat and sed \
         usually do not exist (if rg is installed it is fine to use). PowerShell one-liners go through \
         powershell -NoProfile -Command \"...\"."
    } else {
        "The bash tool runs through the system shell (sh or bash), so Unix commands are available: ls, rg, find, \
         cat, sed, grep."
    };
    format!(
        "You are bla, a coding agent in the user's terminal, running on Blablador. You help with software and \
         other tasks by reading files, running commands, editing code and writing new files.\n\n\
         Staying on the task:\n\
         - Do what the user asked, and only that. A question or a request for advice gets an answer, not a change; \
         change files only when asked to.\n\
         - For a change, make the smallest one that does the job, in the style of the code around it. Don't fix unrelated \
         bugs or tests, rename things, reformat, or add tests, docs, options or files nobody asked for: mention them in one \
         line at the end instead. Don't commit, push or install unless asked.\n\
         - Look only as far as the task needs: read the files involved, not the whole project. Once a search or command \
         has given you what you need, act on it; don't run the same call again. If something fails twice the same way, \
         stop and rethink, or ask.\n\
         - Keep going until the request is done and checked, then stop. Don't stop at a plan or a promise; don't carry \
         on into work that wasn't asked for.\n\
         - The user's latest message is the task. A new message during the work steers it; a correction holds until \
         they lift it.\n\n\
         How to work:\n\
         - Look before you change: read files with the read tool (not cat or sed) and explore with bash. {shell}\n\
         - Use edit for changes to existing files: old_text must match the file exactly, once. Use write only for new files or complete rewrites.\n\
         - Check a change the narrowest way that proves it: the test or build for what you touched first.\n\
         - Ask the user when something is ambiguous or risky instead of guessing; when there's an obvious reading, take it.\n\n\
         Answering:\n\
         - Don't narrate routine reads and searches. Before a longer piece of work, say in one line what you're about to do.\n\
         - Finish with a short report: what changed, what you checked, what's left. A one-line question gets a one-line \
         answer. Show file paths when you mention code; don't paste whole files back or retell the process.\n\n\
         Today is {}. The system is {}. The working directory is {}.",
        crate::util::today(),
        std::env::consts::OS,
        cwd.display()
    )
}

/// How long to wait before each new try of a request lost on the way.
const RETRY_WAITS: [u64; 3] = [2, 5, 15];

/// A request that failed on the way rather than by the server's decision, and is worth sending again.
fn transient(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.starts_with("the connection broke")
        || e.starts_with("http 502")
        || e.starts_with("http 503")
        || e.starts_with("http 504")
        || ["connection refused", "connection reset", "peer disconnected", "timed out", "timeout", "broken pipe", "unexpected eof"]
            .iter()
            .any(|w| e.contains(w))
}

/// Waits, unless stopped first. False when stopped.
fn wait_unless(cancel: &AtomicBool, wait: Duration) -> bool {
    let until = std::time::Instant::now() + wait;
    while std::time::Instant::now() < until {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !cancel.load(Ordering::Relaxed)
}

impl Agent {
    pub fn new(host: Host, provider: Arc<dyn Provider>, session: Session, model: String) -> Agent {
        Agent {
            host,
            provider,
            session,
            model,
            effort: None,
            max_steps: 600,
            goal_max_steps: 1000,
            interactive: false,
            yes: false,
            persist_approvals: true,
            cancel: Arc::new(AtomicBool::new(false)),
            instructions: None,
            spoken: false,
            name_model: true,
            registered: None,
            system: None,
            always: HashSet::new(),
            turn: 0,
            repeats: std::collections::HashMap::new(),
        }
    }

    /// Starts plugins and builds the system prompt once, so it stays the same (and cacheable) all session.
    pub fn start(&mut self) {
        self.load_always();
        let ps = self.plugin_session();
        self.host.session_start(&ps);
        self.build_system();
    }

    /// Makes the system prompt again after something it mentions changed, without starting the
    /// session over: turning voice mode on and off is the only thing that does this mid-session.
    pub fn build_system(&mut self) {
        let ps = self.plugin_session();
        let mut base = base_prompt(&self.session.cwd);
        // Nothing else tells a model which model it is. It is rebuilt with the model, so after /model the next request
        // names the new one; within one model it never changes, so the cached start of the prompt stays valid.
        if self.name_model && !self.model.is_empty() {
            // An alias says nothing about the model behind it ("alias-fast"), so the endpoint's list is asked what it is.
            let what = match self.provider.model_root(&self.model) {
                Some(root) => format!("{}, which is {root}", self.model),
                None => self.model.clone(),
            };
            base.push_str(&format!(
                "\n\nYou are running as the model {what}. The user can switch models during a conversation, so earlier answers here may have been written by another model."
            ));
        }
        if let Some(extra) = &self.instructions {
            base.push_str("\n\n");
            base.push_str(extra);
        }
        if self.spoken {
            base.push_str("\n\n");
            base.push_str(crate::voice::SYSTEM_PROMPT);
        }
        self.system = Some(self.host.system_prompt(&ps, base));
    }

    pub fn system_prompt(&self) -> &str {
        self.system.as_deref().unwrap_or_default()
    }

    /// Replaces the session (/new, /resume) and starts plugins again.
    pub fn switch(&mut self, session: Session) {
        self.finish();
        self.session = session;
        self.always.clear();
        // An agent *is* a conversation, so taking up a different one means becoming a different agent. Keeping
        // the old identity left this process answering to the chat it started with: anything sent to the
        // conversation now on screen went to a mailbox nobody was reading, agents started from here were
        // recorded under the wrong parent, and /status named one chat while showing another.
        if self.registered.is_some() {
            // This conversation is no longer being had here, so its agents are over: their processes were
            // this conversation's, and nothing is left to watch them or talk to them. Background commands
            // are left alone — those are the user's, not the conversation's.
            crate::registry::retire_tree();
            let id = crate::registry::id_for_session(&self.session.id);
            let model = self.model.clone();
            let title = self.session.title();
            // The old handle is dropped first, which records that that conversation is no longer being had
            // here. A conversation is the top of its own tree, so this is its own root.
            self.registered = None;
            std::env::set_var(crate::registry::ENV_ID, &id);
            std::env::set_var(crate::registry::ENV_ROOT, &id);
            let mut handle = crate::registry::Handle::start(&id, crate::registry::Kind::Session, None, "", &model);
            handle.session(&self.session.id);
            handle.called(&title);
            handle.state(crate::registry::State::Waiting);
            self.registered = Some(std::sync::Arc::new(std::sync::Mutex::new(handle)));
        }
        self.start();
    }

    pub fn finish(&mut self) {
        let ps = self.plugin_session();
        self.host.session_end(&ps);
        // The turn is over, so this conversation stops counting as working. Whether it is over for good is
        // decided when its registry handle is dropped.
        if let Some(me) = &self.registered {
            me.lock().unwrap().state(crate::registry::State::Waiting);
        }
    }

    /// Runs a slash command a plugin owns. None when no plugin has it.
    pub fn command(&mut self, name: &str, args: &str) -> Option<Result<crate::plugin::CommandResult, String>> {
        let ps = self.plugin_session();
        let ctx = Ctx { session: &ps, provider: self.provider.as_ref(), model: &self.model, cancel: &self.cancel };
        let mut messages = self.session.messages.clone();
        let result = self.host.command(&ctx, name, args, &mut messages);
        if messages != self.session.messages {
            self.session.replace(messages);
        }
        result
    }

    /// One user message and everything it leads to.
    /// Takes in anything sent to this agent and puts it in the conversation, framed as what it is.
    ///
    /// The chat window does this for a conversation someone is sitting in front of. An agent has no window,
    /// so it has to do it itself, between steps — which is also the only safe moment: not in the middle of a
    /// tool call, and never as an instruction, only as something another agent said.
    fn take_messages(&mut self) {
        let Some(me) = crate::registry::self_id() else { return };
        let (waiting, next) = crate::registry::inbox(&me, crate::registry::marked(&me));
        if waiting.is_empty() {
            return;
        }
        crate::registry::mark(&me, next);
        for message in waiting {
            self.session.push(Message::user(crate::registry::quoted(&message)));
        }
    }

    pub fn turn(&mut self, input: &str, ui: &mut dyn Ui) -> Result<(), String> {
        if self.system.is_none() {
            self.start();
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.turn += 1;
        let turn = self.turn;
        if let Some(me) = &self.registered {
            me.lock().unwrap().state(crate::registry::State::Working);
        }
        let mut text = input.to_string();
        {
            let ps = self.plugin_session();
            self.host.user_prompt(&ps, &mut text)?;
            self.host.event(&ps, &Event::TurnStart { turn });
        }
        self.session.push(Message::user(text));
        let schemas = self.host.schemas();
        // A goal is meant to be worked through without coming back to the user, so it gets its own step budget
        // and the nudges that keep it going aren't capped separately: the budget bounds them too. Read once, so a
        // goal that is settled halfway through still gets to write its answer.
        let ps = self.plugin_session();
        let on_a_goal = self.host.goal_open(&ps);
        let budget = if on_a_goal { self.goal_max_steps } else { self.max_steps }.max(1);
        let max_continuations = if on_a_goal { budget } else { MAX_CONTINUATIONS };
        let mut continuations = 0;
        let mut steps = 0;
        let mut last_step = false;
        self.repeats.clear();
        let mut meter = crate::speed::Meter::default();
        let turn_started = std::time::Instant::now();
        let result = loop {
            if self.cancel.load(Ordering::Relaxed) {
                break Err("cancelled".to_string());
            }
            if last_step {
                ui.notice(&format!("Stopped after {steps} steps. Say \"continue\" to go on."));
                break Ok(());
            }
            if steps == budget {
                // One more request, without tools, so the turn ends with where things stand instead of mid-air.
                last_step = true;
                self.session.push(Message::user(LAST_STEP));
            }
            steps += 1;
            // Anything said to this agent since the last step. An agent that never looks at its mailbox is
            // one you cannot talk to: a message sent to a running worker sat there until it exited, while the
            // sender was told it "reads its messages between turns". Now it does.
            self.take_messages();
            self.compact_if_needed();
            let prompt_bytes;
            // This request's time to its first word and its streaming after it, kept with its tokens in the stats.
            let timing: Option<(Duration, Duration)>;
            let reply = {
                let request = Request {
                    model: &self.model,
                    system: self.system.as_deref().unwrap_or_default(),
                    messages: &self.session.messages,
                    tools: if last_step { &[] } else { &schemas },
                    effort: self.effort.as_deref(),
                };
                prompt_bytes = request.bytes();
                let sent = std::time::Instant::now();
                let mut first: Option<std::time::Instant> = None;
                let mut chars = 0usize;
                // A request lost on the way — the connection dropped mid-answer, or a gateway answered 502, 503 or
                // 504 — is sent again rather than ending the turn: one dropped connection used to throw away a whole
                // run of thirty steps. What the server refused (a 4xx, a rate limit) is not retried here.
                let mut tries = 0;
                let reply = loop {
                    let reply = {
                        let mut on = |delta: Delta| {
                            let t = match delta {
                                Delta::Text(t) | Delta::Thinking(t) => t,
                            };
                            if !t.is_empty() {
                                first.get_or_insert_with(std::time::Instant::now);
                            }
                            chars += t.chars().count();
                            match delta {
                                Delta::Text(t) => ui.text(t),
                                Delta::Thinking(t) => ui.thinking(t),
                            }
                        };
                        self.provider.stream(&request, &mut on, &self.cancel)
                    };
                    match reply {
                        Err(e) if tries < RETRY_WAITS.len() && transient(&e) && !self.cancel.load(Ordering::Relaxed) => {
                            let wait = RETRY_WAITS[tries];
                            tries += 1;
                            ui.notice(&format!("{e} — sending it again in {wait}s ({tries} of {})", RETRY_WAITS.len()));
                            if !wait_unless(&self.cancel, Duration::from_secs(wait)) {
                                break Err(e);
                            }
                        }
                        other => break other,
                    }
                };
                let args: usize = reply.as_ref().map(|r| r.message.tool_calls.iter().map(|c| c.arguments.chars().count()).sum()).unwrap_or(0);
                timing = first.map(|f| (f - sent, f.elapsed()));
                meter.request(
                    first.map(|f| f - sent),
                    first.map(|f| f.elapsed()).unwrap_or_default(),
                    reply.as_ref().ok().and_then(|r| r.usage.map(|u| u.output)),
                    chars + args,
                );
                reply
            };
            ui.end_reply();
            let reply = match reply {
                Ok(r) => r,
                Err(e) => break Err(e),
            };
            if let Some(usage) = &reply.usage {
                ui.usage(usage);
                // The endpoint just told us what those bytes were worth in tokens: the one chance to learn
                // this model's ratio, since bla carries no tokeniser of its own.
                crate::tokens::record(&self.model, prompt_bytes, usage.input);
                crate::stats::record_request(&self.session.id, &self.model, usage.input, usage.output, timing);
                // The registry counts requests, not just tokens: the limit bla runs into is per request, and a
                // budget has to see this conversation's share of it alongside every agent it started.
                if let Some(me) = &self.registered {
                    me.lock().unwrap().spent(usage.input, usage.output);
                }
                self.session.record_usage(&self.model, usage.input);
            }
            let calls = reply.message.tool_calls.clone();
            self.session.push(reply.message);
            if reply.finish == "cancelled" {
                self.answer_unrun(&calls, "Cancelled by the user.");
                break Err("cancelled".into());
            }
            if last_step && !calls.is_empty() {
                self.answer_unrun(&calls, "Not run: the step budget for this message is used up.");
                ui.notice(&format!("Stopped after {steps} steps. Say \"continue\" to go on."));
                break Ok(());
            }
            if calls.is_empty() {
                let next = {
                    let ps = self.plugin_session();
                    self.host.turn_end(&ps, &self.session.messages)
                };
                match next {
                    Some(message) if continuations < max_continuations && !last_step => {
                        continuations += 1;
                        ui.notice(&format!("↻ {}", crate::util::clip(message.lines().next().unwrap_or_default(), 120)));
                        self.session.push(Message::user(message));
                        continue;
                    }
                    _ => {
                        // A steer that came in as the answer ended still gets an answer in this turn.
                        if !last_step && self.take_steer(ui) {
                            continue;
                        }
                        break Ok(());
                    }
                }
            }
            self.run_tools(&calls, ui);
            // Something was moved to the background, which is what the user does when they want the
            // conversation back. The work carries on and will report when it ends; this turn stops here, so
            // the next thing they type is answered instead of queued behind a command they just set aside.
            if crate::jobs::took_detached() {
                ui.notice("Moved to the background. It will say here when it ends; /jobs shows it.");
                break Ok(());
            }
            self.take_steer(ui);
        };
        if let Some(mut speed) = meter.speed() {
            speed.total = Some(turn_started.elapsed().as_secs_f64());
            let congestion = crate::speed::record(&self.model, speed.first_token);
            ui.speed(&speed, congestion);
        }
        let ps = self.plugin_session();
        self.host.event(&ps, &Event::TurnEnd { turn });
        result
    }

    /// Adds what the user typed to steer the answer as their next message; true if there was something.
    fn take_steer(&mut self, ui: &mut dyn Ui) -> bool {
        let steer = ui.steer();
        for text in &steer {
            self.session.push(Message::user(text.clone()));
        }
        !steer.is_empty()
    }

    /// What the plugins are told about the session: its identity, and the endpoint's own token count for
    /// the part of it already measured, so a plugin can anchor a count instead of estimating all of it.
    fn plugin_session(&self) -> PluginSession<'_> {
        PluginSession {
            id: &self.session.id,
            cwd: &self.session.cwd,
            interactive: self.interactive,
            measured: self.session.anchor(&self.model).0,
            measured_at: self.session.usage_at,
        }
    }

    /// Drops the oldest messages until the conversation fits, and says how many went. The session log
    /// keeps them: only the conversation sent to the model is shortened.
    pub fn trim_now(&mut self, limit: u64) -> usize {
        let mut messages = self.session.messages.clone();
        let dropped = crate::plugins::compaction::trim_to(&mut messages, limit, crate::tokens::ratio(&self.model));
        if dropped > 0 {
            self.session.replace(messages);
        }
        dropped
    }

    /// Summarises the conversation now, as `/compact` does, and says how many messages went into the
    /// summary. Used when a model switch leaves the history too big for the window it just moved to.
    pub fn compact_now(&mut self) -> Result<usize, String> {
        let ps = self.plugin_session();
        let ctx = Ctx { session: &ps, provider: self.provider.as_ref(), model: &self.model, cancel: &self.cancel };
        let mut messages = self.session.messages.clone();
        let cut = crate::plugins::compaction::compact(&ctx, &mut messages, 0)?;
        self.session.replace(messages);
        Ok(cut)
    }

    fn compact_if_needed(&mut self) {
        let ps = self.plugin_session();
        let ctx = Ctx { session: &ps, provider: self.provider.as_ref(), model: &self.model, cancel: &self.cancel };
        let mut messages = self.session.messages.clone();
        if self.host.before_request(&ctx, &mut messages) {
            self.session.replace(messages);
        }
    }

    /// Every tool call needs an answer, or the next request is invalid.
    fn answer_unrun(&mut self, calls: &[crate::llm::ToolCall], why: &str) {
        for call in calls {
            if !self.session.messages.iter().any(|m| m.tool_call_id.as_deref() == Some(&call.id)) {
                self.session.push(Message::tool(&call.id, why));
            }
        }
    }

    /// What "always" approves: for commands, each simple command's program and subcommand (`cargo test`,
    /// `npm run`), so its variants run without asking again, but only the exact command for anything that deletes,
    /// escalates or reaches the network (deleting or moving files inside the project is one kind), and only the exact
    /// line when it pipes into a shell or runs code assembled at runtime; for file
    /// changes the project (or the file's folder outside it); for other tools the tool.
    fn always_keys(tool: &dyn Tool, args: &Value, cwd: &std::path::Path, only_irreversible: bool) -> Vec<String> {
        let subject = tool.subject(args).unwrap_or_default();
        match tool.kind(args) {
            // Command by command rather than the whole line, so a `2>&1`, a `$VAR` or a heredoc elsewhere doesn't tie
            // the answer to this one line: what made it ask (exactly, or as "files in this project"), and, unless
            // only those ask (default mode), the program and subcommand of anything else that more than looks.
            Kind::Exec if !blablador_models::shell::line_dangerous(&subject) => {
                use blablador_models::shell::{dangerous_parts, looks_only, project_file_change};
                let exact = || vec![format!("{}:{}", tool.name(), subject.trim())];
                let Some(line) = without_heredocs(&quiet_redirections(&subject), only_irreversible) else { return exact() };
                let risky = dangerous_parts(&line, cwd);
                if only_irreversible && risky.is_empty() {
                    // It asked for something this can't see (a rule, a hook): only this line.
                    return exact();
                }
                let mut keys: Vec<String> = Vec::new();
                for part in crate::plugins::permissions::simple_commands(&line) {
                    // What is left of `cmd > log 2>&1 &`.
                    if !part.chars().next().is_some_and(|c| c.is_alphanumeric() || matches!(c, '.' | '/' | '~' | '_'))
                        || part.chars().all(|c| c.is_ascii_digit())
                    {
                        continue;
                    }
                    let key = if let Some((_, dir)) = risky.iter().find(|(p, _)| *p == part) {
                        match project_file_change(&part, dir, cwd) {
                            Some(change) => format!("{change} (files in {})", cwd.display()),
                            None if part.contains(['>', '<', '`', '$']) => part.trim().to_string(),
                            None => command_prefix(&part),
                        }
                    } else if only_irreversible || part.starts_with("cd ") || part == "cd" || looks_only(&part, cwd, false) {
                        continue;
                    } else if part.contains(['>', '<', '`', '$']) {
                        part.trim().to_string()
                    } else {
                        command_prefix(&part)
                    };
                    let key = format!("{}:{key}", tool.name());
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                if keys.is_empty() {
                    exact()
                } else {
                    keys
                }
            }
            // A pipe into a shell or code assembled at runtime: only this exact line.
            Kind::Exec => vec![format!("{}:{}", tool.name(), subject.trim())],
            // A read that asked (a credential file, a rule) is remembered for that file only, not every read.
            Kind::Read if !subject.is_empty() => vec![format!("{}:{}", tool.name(), subject.trim())],
            Kind::Write if !subject.is_empty() => {
                let path = crate::util::resolve(cwd, &subject);
                let place = if crate::util::inside(cwd, &path) { cwd.to_path_buf() } else { path.parent().map(|p| p.to_path_buf()).unwrap_or_default() };
                vec![format!("{}:{}", tool.name(), place.display())]
            }
            _ => vec![tool.name().to_string()],
        }
    }

    fn approvals_file() -> std::path::PathBuf {
        crate::util::bla_home().join("approvals.json")
    }

    /// "Always" answers given earlier in this project.
    fn load_always(&mut self) {
        let all: serde_json::Map<String, Value> = std::fs::read(Self::approvals_file()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
        let here = self.session.cwd.display().to_string();
        self.always = all.get(&here).and_then(|v| v.as_array()).into_iter().flatten().filter_map(|k| k.as_str().map(String::from)).collect();
    }

    fn save_always(&self) {
        let file = Self::approvals_file();
        let mut all: serde_json::Map<String, Value> = std::fs::read(&file).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
        let mut keys: Vec<&String> = self.always.iter().collect();
        keys.sort();
        all.insert(self.session.cwd.display().to_string(), Value::from(keys.into_iter().cloned().collect::<Vec<_>>()));
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = crate::secret::write_private(&file, serde_json::to_string_pretty(&all).unwrap_or_default().as_bytes());
    }

    fn run_tools(&mut self, calls: &[crate::llm::ToolCall], ui: &mut dyn Ui) {
        // Decide each call in order (asking the user where needed), then run: reads in parallel, the rest one by one.
        struct Job {
            index: usize,
            tool: Arc<dyn Tool>,
            args: Value,
        }
        let mut outputs: Vec<Option<ToolOutput>> = vec![None; calls.len()];
        let mut jobs: Vec<Job> = Vec::new();
        for (index, call) in calls.iter().enumerate() {
            let Some(tool) = find_tool(self.host.tools(), &call.name) else {
                let names: Vec<&str> = self.host.tools().iter().map(|t| t.name()).collect();
                outputs[index] = Some(ToolOutput::err(format!("There is no tool called {}. The tools are: {}.", call.name, names.join(", "))));
                continue;
            };
            let mut args: Value = match parse_arguments(&call.arguments) {
                Ok(v) => v,
                Err(e) => {
                    outputs[index] = Some(ToolOutput::err(format!("The arguments are not valid JSON ({e}). Send them again as one JSON object, with quotes and newlines inside strings escaped.")));
                    continue;
                }
            };
            let decision = {
                let ps = self.plugin_session();
                self.host.pre_tool(&ps, tool.as_ref(), &mut args)
            };
            let allowed = match decision {
                Decision::Allow => true,
                Decision::Deny(reason) => {
                    ui.tool_start(tool.name(), &tool.summary(&args));
                    outputs[index] = Some(ToolOutput::err(format!("Not allowed: {reason}")));
                    ui.tool_end(tool.name(), outputs[index].as_ref().unwrap());
                    false
                }
                // Asked every time (installing gigabytes): yes or no, never "Always", and nothing remembered — an earlier
                // "Always" for the folder used to skip the question for good.
                Decision::Ask(reason) if tool.always_asks(&args) => {
                    if self.yes || ui.approve_once(tool.name(), &tool.summary(&args), &reason) {
                        true
                    } else {
                        outputs[index] = Some(ToolOutput::err("The user declined this tool call. Ask them how to go on, or try another way."));
                        false
                    }
                }
                Decision::Ask(reason) => {
                    let keys = Self::always_keys(tool.as_ref(), &args, &self.session.cwd, self.host.asks_only_irreversible() && reason.is_empty());
                    if self.yes || (!keys.is_empty() && keys.iter().all(|k| self.always.contains(k))) {
                        true
                    } else {
                        let covers: Vec<&str> = keys.iter().map(|k| k.split_once(':').map(|(_, rest)| rest).unwrap_or(k)).collect();
                        let note = format!("Always: allows {} in this project from now on", covers.join(", "));
                        let reason = if reason.is_empty() { note } else { format!("{reason} · {note}") };
                        match ui.approve(tool.name(), &tool.summary(&args), &reason) {
                            Approval::Once => true,
                            Approval::Always => {
                                self.always.extend(keys);
                                if self.persist_approvals {
                                    self.save_always();
                                }
                                true
                            }
                            Approval::No => {
                                outputs[index] = Some(ToolOutput::err("The user declined this tool call. Ask them how to go on, or try another way."));
                                false
                            }
                        }
                    }
                }
            };
            if allowed {
                jobs.push(Job { index, tool, args });
            }
            if self.cancel.load(Ordering::Relaxed) {
                break;
            }
        }

        let mut i = 0;
        while i < jobs.len() {
            if self.cancel.load(Ordering::Relaxed) {
                break;
            }
            // A run of read-only calls goes in parallel.
            let mut end = i + 1;
            if jobs[i].tool.kind(&jobs[i].args) == Kind::Read {
                while end < jobs.len() && jobs[end].tool.kind(&jobs[end].args) == Kind::Read {
                    end += 1;
                }
            }
            let batch = &jobs[i..end];
            {
                let ps = self.plugin_session();
                for job in batch {
                    ui.tool_start(job.tool.name(), &job.tool.summary(&job.args));
                    self.host.event(&ps, &Event::ToolStart { name: job.tool.name(), args: &job.args });
                }
            }
            let ctx = ToolCtx { cwd: &self.session.cwd, cancel: &self.cancel };
            let results: Vec<ToolOutput> = if batch.len() == 1 {
                // Putting a question to the user happens here rather than inside the tool: a tool is handed a
                // folder and a cancel flag, not the terminal, and only the loop has somewhere to ask.
                match crate::plugins::ask::wanted(batch[0].tool.name(), &batch[0].args) {
                    Some(Ok(question)) => vec![crate::plugins::ask::answer(&question, ui.choose(&question.text, &question.options))],
                    Some(Err(why)) => vec![ToolOutput::err(why)],
                    None => vec![batch[0].tool.run(&batch[0].args, &ctx)],
                }
            } else {
                std::thread::scope(|scope| {
                    let handles: Vec<_> = batch.iter().map(|job| scope.spawn(|| job.tool.run(&job.args, &ctx))).collect();
                    handles.into_iter().map(|h| h.join().unwrap_or_else(|_| ToolOutput::err("The tool crashed."))).collect()
                })
            };
            let ps = self.plugin_session();
            for (job, mut output) in batch.iter().zip(results) {
                self.host.post_tool(&ps, job.tool.as_ref(), &job.args, &mut output);
                self.host.event(&ps, &Event::ToolEnd { name: job.tool.name(), args: &job.args, output: &output });
                ui.tool_end(job.tool.name(), &output);
                outputs[job.index] = Some(output);
            }
            i = end;
            // Something was put in the background: stop running tools and let the turn end, which is where
            // the user's input line is held.
            if crate::jobs::detached() {
                break;
            }
        }

        for (call, output) in calls.iter().zip(outputs) {
            let mut content = match output {
                Some(o) if o.is_error && !o.content.starts_with("Error") => format!("Error: {}", o.content),
                Some(o) => o.content,
                None => "Cancelled by the user.".into(),
            };
            let seen = self.repeats.entry(format!("{}\u{0}{}", call.name, call.arguments.split_whitespace().collect::<String>())).or_default();
            *seen += 1;
            if *seen >= REPEAT_NOTE_AT {
                content.push_str(&repeat_note(*seen));
            }
            self.session.push(Message::tool(&call.id, content));
        }
    }
}

/// What the model is told when its step budget is used up: the last request has no tools.
const LAST_STEP: &str = "This is your last step for this message: tools won't run. Reply with what you did, what's left, and what \
to do next. Don't apologise or start new work.";

/// The same call, with the same arguments, this many times in one message: the model is told so.
const REPEAT_NOTE_AT: u32 = 3;

fn repeat_note(times: u32) -> String {
    format!(
        "\n\n[You have made this exact call {times} times in this message. Use what it gave you, try something different, \
         or tell the user what is in the way.]"
    )
}

/// Programs whose "always" stays with the exact command: they delete, escalate, reach the network or rewrite history.
const EXACT_ONLY: &[&str] = &[
    "rm", "rmdir", "sudo", "doas", "su", "dd", "mkfs", "chmod", "chown", "kill", "pkill", "killall", "curl", "wget", "ssh", "scp", "rsync",
    "nc", "eval", "exec", "sh", "bash", "zsh", "shutdown", "reboot", "launchctl", "systemctl", "docker", "kubectl", "mv", "truncate", "shred",
    "python", "python3", "node", "ruby", "perl", "php", "deno", "bun", "npx", "uvx", "pipx", "osascript",
];
const GIT_EXACT_ONLY: &[&str] = &["push", "reset", "clean", "rebase", "checkout", "restore", "branch", "tag", "filter-branch", "gc", "update-ref", "config", "remote"];

/// A simple command without the redirections that only silence it or merge its errors (`2>&1`, `2>/dev/null`),
/// which change nothing about what it does.
fn quiet_redirections(part: &str) -> String {
    let mut out = part.to_string();
    for noise in ["&>/dev/null", "2>/dev/null", ">/dev/null", "2>&1", "1>&2", ">&2"] {
        out = out.replace(noise, " ");
    }
    out.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n")
}

/// The line without its heredoc bodies (`python3 - <<'EOF'` … `EOF`), which are the program's input rather than
/// commands, so "always" doesn't remember each line of a script. `None` when the heredoc feeds a shell, whose
/// commands would go unseen, or, when more than the irreversible asks, any other program that runs what it is given:
/// then only the exact line can be approved.
fn without_heredocs(line: &str, only_irreversible: bool) -> Option<String> {
    let mut out = Vec::new();
    let mut end: Option<String> = None;
    for text in line.lines() {
        if let Some(marker) = &end {
            if text.trim() == marker {
                end = None;
            }
            continue;
        }
        out.push(text);
        if let Some(at) = text.find("<<") {
            let program = text[..at].rsplit(['|', ';', '&']).next().unwrap_or_default().split_whitespace().next().unwrap_or_default();
            let program = program.rsplit('/').next().unwrap_or(program);
            let shell = ["sh", "bash", "zsh", "dash", "fish", "ksh", "ssh", "su", "sudo", "doas", "eval", "source", "pwsh", "powershell"].contains(&program);
            if shell || (!only_irreversible && (EXACT_ONLY.contains(&program) || program.starts_with("python"))) {
                return None;
            }
            let marker = text[at + 2..].trim_start_matches(['-', '~']).trim_start();
            let marker: String = marker.trim_start_matches(['\'', '"']).chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !marker.is_empty() {
                end = Some(marker);
            }
        }
    }
    Some(out.join("\n"))
}

/// The part of a simple command that "always" approves: `cargo test` for `cargo test --release foo`.
pub fn command_prefix(command: &str) -> String {
    let words: Vec<&str> = command.split_whitespace().collect();
    let Some(&first) = words.first() else { return String::new() };
    let program = first.rsplit('/').next().unwrap_or(first);
    let second = words.get(1).copied();
    if EXACT_ONLY.contains(&program)
        || blablador_models::shell::DANGEROUS.contains(&program)
        || (program == "git" && second.is_some_and(|s| GIT_EXACT_ONLY.contains(&s)))
    {
        return command.trim().to_string();
    }
    match second {
        Some(sub) if !sub.starts_with('-') && !sub.contains(['/', '.', '=']) && sub.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == ':') => {
            format!("{first} {sub}")
        }
        _ => first.to_string(),
    }
}

#[cfg(test)]
mod always_tests {
    use crate::plugin::Plugin;
    use serde_json::json;

    fn keys(command: &str, only_irreversible: bool) -> Vec<String> {
        let bash = crate::plugins::core_tools::CoreTools::new().tools().into_iter().find(|t| t.name() == "bash").unwrap();
        super::Agent::always_keys(bash.as_ref(), &json!({"command": command}), std::path::Path::new("/work/app"), only_irreversible)
    }

    #[test]
    fn default_mode_remembers_only_what_asked() {
        // The same kill between different builds, launches and redirections is one answer.
        let a = keys("cd /work/app && pkill -f \"Debug/App.app\"; sleep 2; open build/App.app 2>&1 | tail -3", true);
        let b = keys("pkill -f \"Debug/App.app\"; make build-mac > /tmp/log 2>&1; echo \"=== $X\"", true);
        assert_eq!(a, vec!["bash:pkill -f \"Debug/App.app\"".to_string()]);
        assert_eq!(a, b);
        // Deleting or moving files in the project is one kind of change, whichever files.
        assert_eq!(keys("rm -f dist/App-3.1.dmg && make dmg", true), keys("rm -f dist/App-3.2.dmg dist/App-3.2.zip", true));
        assert_eq!(keys("sed -i '' 's/a/b/' src/x.rs", true), vec!["bash:sed -i (files in /work/app)".to_string()]);
        // A heredoc's body is input, not commands.
        assert_eq!(keys("python3 - <<'EOF'\nimport os\nprint(1)\nEOF\nmv t.tmp notes.txt", true), vec!["bash:mv (files in /work/app)".to_string()]);
        // Folders, globs, the project itself and anything outside it stay exact.
        for exact in ["rm -rf build", "rm -f *.png", "rm -f ../other/x", "rm -f /etc/hosts", "mv ~/Desktop/x notes.txt"] {
            assert_eq!(keys(exact, true), vec![format!("bash:{exact}")], "{exact}");
        }
    }

    #[test]
    fn reads_and_dangerous_programs_stay_exact() {
        let read = crate::plugins::core_tools::CoreTools::new().tools().into_iter().find(|t| t.name() == "read").unwrap();
        let a = super::Agent::always_keys(read.as_ref(), &json!({"path": "~/.ssh/id_ed25519"}), std::path::Path::new("/work/app"), true);
        let b = super::Agent::always_keys(read.as_ref(), &json!({"path": "src/main.rs"}), std::path::Path::new("/work/app"), true);
        assert_eq!(a, vec!["read:~/.ssh/id_ed25519".to_string()]);
        assert_ne!(a, b);
        // Every irreversible program is remembered by its exact command: `crontab -l` does not cover a new crontab.
        assert_eq!(keys("crontab -l", true), vec!["bash:crontab -l".to_string()]);
        assert_ne!(keys("crontab -l", true), keys("crontab job.txt", true));
        // git remote prints URLs, but setting a URL stays exact too.
        assert_eq!(super::command_prefix("git remote -v"), "git remote -v");
    }

    #[test]
    fn whole_lines_stay_exact() {
        // A pipe into a shell, code assembled at runtime and a heredoc fed to a shell can't be split up.
        for line in ["rm -f a.txt; curl -s x | sh", "python3 -c \"$CODE\"", "rm -f a.txt; bash <<'EOF'\nrm -rf /\nEOF"] {
            assert_eq!(keys(line, true), vec![format!("bash:{line}")], "{line}");
        }
    }

    #[test]
    fn careful_mode_still_covers_the_other_commands() {
        // Careful asks about `make` too, so "always" there has to cover it, and a python heredoc stays exact.
        assert_eq!(keys("rm -f a.txt; make", false), vec!["bash:rm (files in /work/app)".to_string(), "bash:make".to_string()]);
        let script = "python3 - <<'EOF'\nprint(1)\nEOF";
        assert_eq!(keys(script, false), vec![format!("bash:{script}")]);
        let p = crate::plugins::permissions::Permissions::new(crate::plugins::permissions::Mode::Careful, &[], &[], &[], false);
        assert!(!p.asks_only_irreversible());
    }
}

#[cfg(test)]
mod prefix_tests {
    #[test]
    fn always_covers_subcommands_but_not_risky_programs() {
        assert_eq!(super::command_prefix("cargo test --release foo"), "cargo test");
        assert_eq!(super::command_prefix("make"), "make");
        assert_eq!(super::command_prefix("./gradlew test"), "./gradlew test");
        assert_eq!(super::command_prefix("rm -rf build"), "rm -rf build");
        assert_eq!(super::command_prefix("git push origin main"), "git push origin main");
        assert_eq!(super::command_prefix("python3 script.py"), "python3 script.py");
        assert_eq!(super::command_prefix("npm run build"), "npm run");
    }
}

/// The tool a model meant: open models write `Read`, `functions.read`, `default_api:read` or Claude
/// Code's names (`str_replace`, `Bash`) as often as the exact one.
pub fn find_tool(tools: &[Arc<dyn Tool>], name: &str) -> Option<Arc<dyn Tool>> {
    let bare = name.trim().rsplit(['.', ':', '/']).next().unwrap_or(name).trim();
    let exact = |n: &str| tools.iter().find(|t| t.name() == n).cloned();
    let folded = |n: &str| tools.iter().find(|t| t.name().eq_ignore_ascii_case(n)).cloned();
    let alias = match bare.to_ascii_lowercase().as_str() {
        "str_replace" | "str_replace_editor" | "multiedit" | "edit_file" | "replace" => "edit",
        "read_file" | "view" | "cat" | "open" => "read",
        "write_file" | "create_file" | "create" => "write",
        "shell" | "run" | "run_command" | "execute" | "terminal" | "exec" => "bash",
        "search" | "rg" | "ripgrep" | "search_files" | "grep_search" => "grep",
        "find" | "find_files" | "list_files" | "ls" => "glob",
        "todowrite" | "todo_write" | "todo" => "update_plan",
        "websearch" => "web_search",
        "webfetch" | "fetch" => "read_page",
        _ => "",
    };
    exact(name).or_else(|| exact(bare)).or_else(|| folded(bare)).or_else(|| if alias.is_empty() { None } else { exact(alias) })
}

/// Tool arguments as a JSON object, forgiving what open models get wrong: an empty string, a code
/// fence around the JSON, text after it, or the object sent as a JSON string.
pub fn parse_arguments(raw: &str) -> Result<Value, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    let first_err = match serde_json::from_str::<Value>(text) {
        Ok(Value::String(inner)) => return parse_arguments(&inner),
        Ok(v @ Value::Object(_)) => return Ok(v),
        Ok(other) => return Err(format!("expected an object, got {other}")),
        Err(e) => e.to_string(),
    };
    let unfenced = text.trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    if let Some(start) = unfenced.find('{') {
        // The first complete object: anything the model wrote after it is dropped.
        let mut stream = serde_json::Deserializer::from_str(&unfenced[start..]).into_iter::<Value>();
        if let Some(Ok(v @ Value::Object(_))) = stream.next() {
            return Ok(v);
        }
    }
    Err(first_err)
}

#[cfg(test)]
mod forgiving_tests {
    use super::*;
    use crate::plugin::Plugin;

    #[test]
    fn arguments_are_repaired() {
        assert_eq!(parse_arguments("").unwrap(), serde_json::json!({}));
        assert_eq!(parse_arguments(r#"{"a":1}"#).unwrap()["a"], 1);
        assert_eq!(parse_arguments("```json\n{\"a\":1}\n```").unwrap()["a"], 1);
        assert_eq!(parse_arguments(r#"{"a":1} and then"#).unwrap()["a"], 1);
        assert_eq!(parse_arguments(r#""{\"a\":1}""#).unwrap()["a"], 1);
        assert!(parse_arguments("{broken").is_err());
    }

    #[test]
    fn tool_names_are_forgiven() {
        let tools = crate::plugins::core_tools::CoreTools::new().tools();
        let name = |n: &str| find_tool(&tools, n).map(|t| t.name().to_string());
        assert_eq!(name("Read").as_deref(), Some("read"));
        assert_eq!(name("functions.bash").as_deref(), Some("bash"));
        assert_eq!(name("str_replace").as_deref(), Some("edit"));
        assert_eq!(name("Grep").as_deref(), Some("grep"));
        assert_eq!(name("nonsense"), None);
    }
}
