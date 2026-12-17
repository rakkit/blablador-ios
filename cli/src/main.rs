//! bla: Blablador on the command line. A small, fast coding agent where everything is a plugin.
#![forbid(unsafe_code)]

mod agent;
mod audit;
mod colours;
mod config;
mod context;
mod decide;
mod engine;
mod handoff;
mod http;

/// The reasoning efforts bla offers, as in the apps.
const EFFORTS: [&str; 5] = ["off", "low", "medium", "high", "max"];
mod llm;
mod onboard;
mod plugin;
mod plugins;
mod price;
mod secret;
mod session;
mod speed;
mod telegram;
mod telegram_setup;
mod tui;
mod ui;
mod update;
mod util;
mod voice;
mod app_chats;
mod picker;
mod tokens;
mod stats;
mod panel;
mod registry;
mod pace;
mod agent_type;
mod team;
mod events;
mod recipe;
mod child;
mod jobs;
mod packages;
mod work;

use agent::Agent;
use config::Settings;
use plugin::{CommandResult, Host};
use plugins::permissions::Mode;
use session::Session;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use ui::Ui;
use util::Style;

const USAGE: &str = "Usage: bla [options] [question…]
       bla login | logout | sessions | plugins | trust | update
       bla plugins install SOURCE | uninstall NAME | update NAME   (a GitHub owner/repo, a git URL or a folder)
       bla audit [PATH] [options]   a security audit by several models (bla audit --help)
       bla telegram [setup|--from-hermes|status|start|stop|off|give-back]
       bla serve --telegram [--telegram-allow ID]… [--telegram-groups]

Asks Blablador and lets it work in the current folder: read, edit and write files and run commands,
asking before it changes anything. Text piped in is added to the question:
  git diff | bla \"write a commit message\"
Without a question in a terminal, starts a chat.

Options:
  -m, --model ID        model to use
  -e, --effort LEVEL    thinking effort: off, low, medium, high or max
  -s, --system TEXT     extra instructions for the model
  -t, --thinking        show the model's thinking
  -c, -C, --continue    continue the last session in this folder, shown again
  -r, --resume [ID|WORDS]  resume a session: alone, a picker of bla's sessions and the app's chats;
                        with a session's exact name, that session; with other words, the picker
                        searching everything said for them
      --all             with -r, include all projects and Mac app chats
      --mode MODE       permissions: default (edits allowed), careful, plan or yolo
  -y, --yes             approve everything that would ask (careful)
      --no-tools        just answer, without tools
      --no-plugin NAME  turn a plugin off for this run (repeatable)
      --json            write events as JSON lines (for scripts)
      --telegram        (with serve) answer on Telegram, with the bot token in
                        BLA_TELEGRAM_TOKEN or ~/.bla/telegram.json
      --telegram-allow ID  a chat that may talk to it (repeatable, and required)
      --telegram-groups    also allow group chats (off: everyone there could give orders)
      --speak           (with serve) read the answers aloud as voice notes
      --quiet           no update of bla at the start of a chat
  -l, --models          list the models
  -v, --version         show the version, and whether a newer one is out
      --update          install a newer bla now (same as bla update)
  -h, --help            show this help

In a chat: /help lists commands, !command runs a shell command, @file attaches a file,
Ctrl-C stops the answer, Ctrl-D quits.";

#[derive(Default)]
struct Args {
    model: Option<String>,
    effort: Option<String>,
    system: Option<String>,
    thinking: bool,
    continue_last: bool,
    resume: Option<String>,
    all: bool,
    mode: Option<String>,
    yes: bool,
    no_tools: bool,
    disabled: Vec<String>,
    json: bool,
    list_models: bool,
    telegram: bool,
    telegram_allow: Vec<i64>,
    telegram_groups: bool,
    speak: bool,
    quiet: bool,
    words: Vec<String>,
}

fn parse(argv: Vec<String>) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = argv.into_iter().peekable();
    let value = |it: &mut std::iter::Peekable<std::vec::IntoIter<String>>, flag: &str| it.next().ok_or(format!("{flag} needs a value"));
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-m" | "--model" => a.model = Some(value(&mut it, &arg)?),
            "-e" | "--effort" => {
                let level = value(&mut it, &arg)?.to_lowercase();
                if !["off", "low", "medium", "high", "max"].contains(&level.as_str()) {
                    return Err("effort is off, low, medium, high or max".into());
                }
                a.effort = Some(level);
            }
            "-s" | "--system" => a.system = Some(value(&mut it, &arg)?),
            "-t" | "--thinking" => a.thinking = true,
            "-c" | "-C" | "--continue" | "-continue" => a.continue_last = true,
            // Alone, or with words that aren't a session id: the picker (searching for those words).
            "-r" | "--resume" => a.resume = Some(if it.peek().is_some_and(|v| !v.starts_with('-')) { it.next().unwrap_or_default() } else { String::new() }),
            "--all" => {
                a.all = true;
                if a.resume.as_deref() == Some("") && it.peek().is_some_and(|v| !v.starts_with('-')) {
                    a.resume = it.next();
                }
            }
            "--mode" => a.mode = Some(value(&mut it, &arg)?),
            "-y" | "--yes" => a.yes = true,
            "--no-tools" => a.no_tools = true,
            "--no-plugin" => a.disabled.push(value(&mut it, &arg)?),
            "--json" => a.json = true,
            "-l" | "--models" => a.list_models = true,
            "--telegram" => a.telegram = true,
            "--telegram-allow" => {
                let id = value(&mut it, &arg)?;
                a.telegram_allow.push(id.parse().map_err(|_| format!("--telegram-allow wants a chat id, not {id}"))?);
            }
            "--telegram-groups" => a.telegram_groups = true,
            "--speak" => a.speak = true,
            "--quiet" => a.quiet = true,
            "-h" | "--help" => return Err(USAGE.into()),
            // Asking about the version is a question about updates, so it answers both. A slow or missing GitHub must
            // not hold up `bla -v`, which is used in scripts: once the cached tag says the answer, don't ask again.
            "-v" | "--version" => return Err(match update::latest_if_stale() {
                Some(latest) if update::is_newer(&latest, update::current()) => format!(
                    "bla {} ({} is out{})",
                    update::current(),
                    latest,
                    if update::can_install() { "; `bla update` installs it" } else { "; `bla update` for how to get it" }
                ),
                _ => format!("bla {}", update::current()),
            }),
            "--update" => return Err(update::update()),
            "--" => a.words.extend(it.by_ref()),
            _ if arg.starts_with('-') && arg.len() > 1 => return Err(format!("Unknown option {arg}.\n\n{USAGE}")),
            _ => a.words.push(arg),
        }
    }
    if a.all && a.resume.is_none() { return Err("--all requires --resume".into()); }
    Ok(a)
}

fn fail(message: &str) -> ! {
    // Not eprintln!, which panics when stderr is already closed (the app that started us has quit).
    let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("{}\n", Style::stderr().red(message)));
    hold_window();
    std::process::exit(1)
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    // The old Swift bla was started with --cli; accept and ignore it.
    let mut argv: Vec<String> = argv.into_iter().filter(|a| a != "--cli").collect();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cwd = cwd.canonicalize().unwrap_or(cwd);

    // `bla update` and its `--check`, with a word after it for the one that only looks.
    if argv.first().is_some_and(|a| a == "update")
        && (argv.len() == 1 || (argv.len() == 2 && matches!(argv[1].as_str(), "--check" | "--dry-run" | "-n")))
    {
        if argv.len() == 1 {
            println!("{}", update::update());
        } else {
            println!("{}", update::report().unwrap_or_else(|| format!("Could not reach GitHub; read {}/latest.", update::RELEASES)));
        }
        return;
    }

    // A team's own process, which bla starts itself. Named so nobody types it: `bla team` is an ordinary word.
    if argv.first().is_some_and(|a| a == team::PROCESS_ARG) {
        match team::main(&argv[1..]) {
            Ok(()) => return,
            Err(text) => fail(&text),
        }
    }

    // `bla audit PATH` in a terminal is `/audit PATH` typed in a new chat: the audit runs as a job there, shown as it
    // goes and stopped with the chat. The flags (`--json`, `--resume ID`, `--roster`, `--help`) are the machine
    // interface the apps use: those, and a run with no terminal, go straight to the audit as before.
    if argv.first().is_some_and(|a| a == "audit") {
        let machine = argv[1..].iter().any(|a| matches!(a.as_str(), "--json" | "--resume" | "--roster" | "-h" | "--help"));
        if !machine && std::io::IsTerminal::is_terminal(&std::io::stdout()) && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            *FIRST_INPUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("/{}", argv.join(" ")));
            argv.clear();
        }
    }
    // `bla swarm TASK` is `/swarm TASK` typed in a new chat — the rule for every command that is also a chat command. The old
    // `bla swarm` window and its `list` are gone; asked of the model as the question "swarm", it meant nothing.
    if argv.first().is_some_and(|a| a == "swarm") {
        argv[0] = "/swarm".into();
        if std::io::IsTerminal::is_terminal(&std::io::stdout()) && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            *FIRST_INPUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(argv.join(" "));
            argv.clear();
        }
    }
    // `bla plugins install|uninstall|update …` is the same command typed in a new chat, where it is shown and asked
    // about. With `--yes`, for a script that means it, or with no terminal, it is done here without asking.
    if argv.first().is_some_and(|a| a == "plugins") && argv.get(1).is_some_and(|w| matches!(w.as_str(), "install" | "uninstall" | "update")) {
        let yes = argv.iter().any(|a| a == "--yes" || a == "-y");
        let words: Vec<&str> = argv[1..].iter().map(String::as_str).filter(|a| *a != "--yes" && *a != "-y").collect();
        let terminal = std::io::IsTerminal::is_terminal(&std::io::stdout()) && std::io::IsTerminal::is_terminal(&std::io::stdin());
        if terminal && !yes {
            *FIRST_INPUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("/plugins {}", words.join(" ")));
            argv.clear();
        } else if !yes {
            fail("bla plugins install asks first: run it in a terminal, or add --yes to install without asking.");
        } else {
            let what = words.get(1).copied().unwrap_or_default();
            let result = match words[0] {
                "install" => packages::fetch(what, &cwd).and_then(|f| {
                    println!("{} adds:\n  {}", f.name, f.contents.join("\n  "));
                    packages::install(f)
                }),
                "uninstall" => packages::uninstall(what),
                _ => packages::check_update(what).and_then(|u| match u {
                    None => Ok("Already up to date.".to_string()),
                    Some(u) => {
                        println!("{}", u.question());
                        u.apply()
                    }
                }),
            };
            match result {
                Ok(said) => println!("{said}"),
                Err(e) => fail(&e),
            }
            return;
        }
    }
    // A security audit by several models, with options of its own.
    if argv.first().is_some_and(|a| a == "audit") {
        match audit::main(&argv[1..], &cwd) {
            Ok(()) => return,
            Err(text) if text == audit::USAGE => {
                println!("{text}");
                return;
            }
            Err(text) => fail(&text),
        }
    }

    // `bla telegram`: the bot, its owner and the background service in one go.
    if argv.first().is_some_and(|a| a == "telegram") {
        if let Err(e) = telegram_setup::run(&argv[1..]) {
            fail(&e);
        }
        return;
    }

    if argv.len() == 1 {
        match argv[0].as_str() {
            "login" => {
                login();
                return;
            }
            "logout" => {
                secret::delete();
                println!("The key is removed.");
                return;
            }
            "sessions" => return list_sessions(),
            "plugins" => return list_plugins(&cwd),
            "trust" => {
                let root = config::project_root(&cwd);
                match Settings::trust(&root) {
                    Ok(()) => println!("Trusted {}: its .bla/settings.json, hooks, plugins and skills are used.", root.display()),
                    Err(e) => fail(&e),
                }
                return;
            }
            _ => {}
        }
    }

    let args = match parse(argv) {
        Ok(a) => a,
        Err(text) if text == USAGE || text.starts_with("bla ") => {
            println!("{text}");
            return;
        }
        Err(text) => fail(&text),
    };
    // Clef answers typed questions, not messages: `-m alias-clef` opens the /decide assistant in a chat on the usual
    // model. Any other model that can't chat is refused here rather than with the endpoint's 404.
    let mut args = args;
    let decide_first = args.model.as_deref().is_some_and(|m| blablador_models::kind(m) == blablador_models::Kind::Decision);
    if decide_first {
        args.model = None;
    } else if let Some(m) = args.model.as_deref().filter(|m| !blablador_models::is_chat_capable(m)) {
        fail(&format!("{m} is for {}, not for chatting.", blablador_models::kind(m).name()));
    }
    // A resumed session runs in its own folder, with that folder's settings, trust and plugins.
    let resumed = if let Some(id) = &args.resume {
        // Not an id: choose (or search for) the conversation in the picker.
        let id = if id.starts_with("app:") || Session::exists(id) {
            id.clone()
        } else if let Some(named) = Session::by_name(id) {
            named
        } else {
            if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() || args.json {
                fail("An interactive terminal is required to pick a session. Use bla sessions, then bla -r ID.");
            }
            picker::pick(&cwd, id, args.all).unwrap_or_else(|| std::process::exit(0))
        };
        let id = &id;
        Some(if id.starts_with("app:") {
            app_chats::open(id, &cwd, args.model.as_deref().unwrap_or_default()).unwrap_or_else(|e| fail(&e))
        } else {
            Session::open(id).unwrap_or_else(|e| fail(&e))
        })
    } else if args.continue_last {
        match Session::last_in(&cwd) {
            Some(id) => Some(Session::open(&id).unwrap_or_else(|e| fail(&e))),
            None => fail("No earlier session in this folder."),
        }
    } else {
        None
    };
    let cwd = match &resumed {
        Some(s) if s.cwd != cwd => {
            if std::env::set_current_dir(&s.cwd).is_err() {
                fail(&format!("The session's folder {} is gone.", s.cwd.display()));
            }
            s.cwd.clone()
        }
        _ => cwd,
    };
    let mut settings = Settings::load(&cwd).unwrap_or_else(|e| fail(&e));
    // A default saved before bla knew better (alias-clef, an embedder) would make every question a 404.
    if !blablador_models::is_chat_capable(&settings.model) {
        settings.model = blablador_models::DEFAULT_MODEL.to_string();
    }
    // No key yet and someone at the keyboard (bla.exe double-clicked, or a first `bla`): ask for it here instead of
    // stopping with "run bla login", which a window that closes at once never even shows.
    if secret::api_key().is_none() && std::io::stdin().is_terminal() && !args.list_models {
        login();
        if secret::api_key().is_none() {
            fail("No key saved.");
        }
        eprintln!();
    }
    let mode = match args.mode.as_deref().or(settings.permissions.mode.as_deref()) {
        Some(m) => Mode::parse(m).unwrap_or_else(|| fail("Modes: default, careful, plan, yolo")),
        // Serving on Telegram is reachable from a phone: careful unless set otherwise.
        None if args.telegram => Mode::Careful,
        None => Mode::Default,
    };
    let mut disabled = args.disabled.clone();
    if args.no_tools {
        // Every plugin that carries a tool. `agents` was in this list and is not a plugin — the `agent` tool
        // belongs to `swarm` — so naming it did nothing, and `messages` and `timer` were missing, which left
        // `--no-tools` handing the model five tools after it was told to have none.
        disabled.extend(
            [
                "core-tools", "skills", "memory", "checkpoints", "blablador", "mcp", "web", "swarm", "processes", "messages", "timer", "artifacts",
                "ask", "plan", "lean",
            ]
            .map(String::from),
        );
    }
    let (plugins, warnings) =
        plugins::load(plugins::Options { settings: &settings, cwd: &cwd, api_key: secret::api_key().unwrap_or_default(),
        model: args.model.clone().unwrap_or_else(|| settings.model.clone()), mode, disabled: &disabled,
        // A hook could never tell a fresh start from a conversation picked up again: this was always "startup".
        source: if resumed.is_some() { "resume" } else { "startup" } });
    let host = Host::new(plugins);
    let style = Style::stderr();
    for w in warnings.iter().chain(&host.warnings) {
        eprintln!("{}", style.yellow(&format!("bla: {w}")));
    }
    let Some(provider) = host.provider(&settings.provider) else { fail("No model provider: the openai plugin is off or failed to start.") };

    if args.list_models {
        match provider.models() {
            // The endpoint lists its tools next to its chat models; say which is which.
            Ok(models) => models.iter().for_each(|m| match blablador_models::kind(m) {
                blablador_models::Kind::Chat => println!("{m}"),
                other => println!("{m}  ({})", other.name()),
            }),
            Err(e) => fail(&e),
        }
        return;
    }

    // The question: words, plus whatever is piped in.
    let mut question = args.words.join(" ");
    let stdin_tty = std::io::stdin().is_terminal();
    if !stdin_tty {
        let mut piped = String::new();
        let _ = std::io::stdin().read_to_string(&mut piped);
        if !piped.trim().is_empty() {
            question = if question.is_empty() { piped } else { format!("{question}\n\n```\n{}\n```", piped.trim_end()) };
        }
    }
    let chat = question.trim().is_empty();
    if decide_first && !chat {
        fail(&format!("{} is a decision model: run bla and type /decide, or bla -m {} to start there.", decide::MODEL, decide::MODEL));
    }
    if chat && !stdin_tty {
        fail(USAGE);
    }

    // An agent is a conversation. When this process was started *as* an agent it was handed its id, and that
    // id is the conversation's id — so it keeps its history under the name it is already known by, rather than
    // inventing a second one. Without this a subagent answered to a `task-…` id on the board and to a quite
    // different id in /resume, for one and the same conversation.
    let model_now = args.model.as_deref().unwrap_or(&settings.model);
    let session = match (resumed, registry::self_id()) {
        (Some(s), _) => s,
        (None, Some(mine)) => Session::named(&mine, &cwd, model_now),
        (None, None) => Session::new(&cwd, model_now),
    };

    // This conversation is an agent too, so the registry has the parent of whatever it starts and a viewer can
    // draw the whole tree. A child was given its own id on its command line, so it registers under that instead
    // of claiming to be a new session.
    // Held for as long as this conversation runs: dropping it records that the session is over. A child was
    // handed its own id on its command line and registered itself, so it must not claim to be a new session.
    let registered = registry::self_id().is_none().then(|| {
        // A resumed conversation is the agent it already was. A new id each time would orphan its mailbox and
        // show the same chat as several agents in the list.
        let id = registry::id_for_session(&session.id);
        // A conversation is the root of its own tree, and its record has to be filed there — so this is set
        // before the record is written, not after.
        std::env::set_var(registry::ENV_ROOT, &id);
        // No name yet: a fresh session has no title until the first prompt, and its id would say nothing a
        // viewer cannot already see. `name_from` fills it in once there is something to call it.
        let mut handle =
            registry::Handle::start(&id, registry::Kind::Session, None, "", args.model.as_deref().unwrap_or(&settings.model));
        handle.session(&session.id);
        handle.state(registry::State::Waiting);
        std::env::set_var(registry::ENV_ID, &id);
        // Anything this conversation's tree still claims to be running is a leftover: nothing from a
        // previous run of bla can still be going, and a bla that was killed never got to say so. Swept now,
        // so a resumed conversation never offers an agent that is not there.
        registry::retire_tree();
        std::sync::Arc::new(std::sync::Mutex::new(handle))
    });
    // Nothing registered here means this process was started as somebody's agent. It then has to notice when
    // that somebody dies without being able to say so, or it carries on working for a conversation that no
    // longer exists.
    if registered.is_none() {
        child::exit_when_orphaned();
    }

    let mut agent = Agent::new(host, provider, session, args.model.clone().unwrap_or_else(|| settings.model.clone()));
    // Moved, not cloned: the agent is the only holder, so when it lets go of the record — as it does on
    // /new and /resume, taking up a different conversation — the old one is really closed. A second copy kept
    // here left the previous conversation recorded as live for the rest of the session, counting against the
    // agent cap and showing in listings as something still going on.
    agent.registered = registered;
    agent.effort = args.effort.clone().or(settings.effort.clone());
    agent.max_steps = settings.max_steps.max(1);
    agent.goal_max_steps = settings.goal_max_steps.max(1);
    agent.interactive = chat;
    agent.yes = args.yes;
    agent.instructions = args.system.clone();
    agent.name_model = settings.model_in_prompt;

    // Ctrl-C stops the current answer; twice within a second quits. A hang-up or a terminate — the terminal window
    // closing, a `kill` — arrives here too, so bla stops what it started instead of dying with its background shell jobs
    // still running in process groups of their own, where the terminal's hang-up never reaches them.
    let cancel = agent.cancel.clone();
    let busy = Arc::new(AtomicBool::new(false));
    let last = Arc::new(AtomicU64::new(0));
    {
        let (busy, last) = (busy.clone(), last.clone());
        let _ = ctrlc::set_handler(move || {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            if !busy.load(Ordering::Relaxed) || now.saturating_sub(last.swap(now, Ordering::Relaxed)) < 1000 {
                // Not `eprintln!`: after a hang-up the terminal is gone, and a failed print panics — which with
                // `panic = "abort"` ended bla right here, before anything it started had been stopped.
                {
                    use std::io::Write;
                    let _ = writeln!(std::io::stderr());
                }
                // Nothing here can ask whether background jobs should keep running, so they stop with bla rather
                // than carrying on unseen — teams included.
                team::kill_mine();
                jobs::table().kill_all();
                registry::retire_tree();
                std::process::exit(130);
            }
            cancel.store(true, Ordering::Relaxed);
        });
    }

    if args.words.first().is_some_and(|w| w == "serve") {
        busy.store(true, Ordering::Relaxed);
        if let Err(e) = serve(&mut agent, &settings, &args) {
            agent.finish();
            fail(&e);
        }
        agent.finish();
    } else if chat {
        // A chat is where a newer bla may install itself: not in a pipe, not in JSON, and hidden by --quiet. The check
        // is remembered, so opening chats all day asks GitHub once.
        if !args.quiet {
            update::auto(&style);
        }
        run_chat(&mut agent, &settings, &busy, args.thinking, decide_first);
    } else {
        let mut ui: Box<dyn Ui> = if args.json { Box::new(ui::Json) } else { Box::new(ui::Terminal::new(false, args.thinking)) };
        busy.store(true, Ordering::Relaxed);
        // So a script (a swarm worker) can carry the same conversation on with -r.
        if args.json {
            println!("{}", serde_json::json!({"type": "session", "id": agent.session.id}));
        }
        // `bla "/proof …"` (or the apps running bla): a plugin's command, as in a chat. Its text is the answer, its
        // prompt the question.
        plugins::lean::set_json_progress(args.json);
        util::set_json(args.json);
        let mut question = question;
        // What the user actually asked, kept before a command replaces it with a briefing.
        let asked = question.clone();
        if let Some(rest) = question.trim().strip_prefix('/') {
            let (name, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let (name, rest) = (name.to_string(), rest.trim().to_string());
            match agent.command(&name, &rest) {
                Some(Ok(CommandResult::Output(text))) => {
                    ui.text(&text);
                    ui.end_reply();
                    wait_for_teams(ui.as_mut());
                    agent.finish();
                    jobs::table().kill_all();
                    return;
                }
                Some(Ok(CommandResult::Prompt(prompt))) => {
                    name_by_command(&mut agent, &name, &rest);
                    question = prompt
                }
                Some(Err(e)) => {
                    ui.error(&e);
                    agent.finish();
                    jobs::table().kill_all();
                    std::process::exit(1);
                }
                None => {}
            }
        }
        // Named by what the user asked, not by whatever a command put in front of the model: a slash command
        // replaces the question with a briefing, and a conversation called "You are the coordinator of a swarm"
        // is no use to anyone reading a list of agents.
        if let Some(me) = &agent.registered {
            me.lock().unwrap().name_from(&asked);
        }
        let result = agent.turn(&question, ui.as_mut());
        wait_for_teams(ui.as_mut());
        agent.finish();
        jobs::table().kill_all();
        registry::retire_tree();
        if let Err(e) = result {
            ui.error(&e);
            std::process::exit(1);
        }
    }
}

/// A one-shot `bla "/swarm …"` stays until the teams it started are done, then prints what they sent back. Exit means
/// exit: a team stops with the bla that started it, so returning at once would have stopped it before it began. Ctrl-C
/// ends bla, and the team with it.
fn wait_for_teams(ui: &mut dyn Ui) {
    let Some(me) = registry::self_id() else { return };
    if team::running_owned_by(&me).is_empty() {
        return;
    }
    while !team::running_owned_by(&me).is_empty() {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    // The summary comes to this conversation's mailbox; a moment for the last line to land.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let (said, next) = registry::inbox(&me, registry::marked(&me));
    registry::mark(&me, next);
    for message in said {
        ui.text(&message.text);
        ui.end_reply();
    }
}

/// Where a new key comes from: the Blablador Token Generator, its form filled in with a name for this machine.
/// Opening it is the whole point of this screen, since most people arriving here have no key yet.
pub(crate) fn new_key_url() -> String {
    let name = key_name(hostname().as_deref());
    blablador_models::new_token_url(&name, &blablador_models::token_description(&name, &blablador_models::today()), 365)
}

/// "bla (command line) on <host>", or without the host when it can't be found.
pub(crate) fn key_name(host: Option<&str>) -> String {
    blablador_models::handoff::cli_key_name(host)
}

fn hostname() -> Option<String> {
    blablador_models::handoff::hostname()
}

const KEY_GUIDE: &str = "https://sdlaml.pages.jsc.fz-juelich.de/ai/guides/blablador_api_access/";

/// Returns true when a key is saved by the end, so a caller that needs one can carry on.
fn login() -> bool {
    // Without a terminal this is a script or a pipe, where a browser would be wrong and a prompt invisible.
    let interactive = std::io::stdin().is_terminal();
    // The endpoint as configured, so a key is tried against the server it will actually be used with.
    let endpoint = config::Settings::load(&std::env::current_dir().unwrap_or_default())
        .map(|s| s.endpoint)
        .unwrap_or_else(|_| config::DEFAULT_ENDPOINT.to_string());

    // Keys other programs on this machine already have, offered before asking for a new one: the point of onboarding
    // is that most people do have a key somewhere, and hunting for it is what stops them.
    let found = onboard::found_keys();
    // The address a picked key belongs to, so a key from another machine's config is tried where it belongs rather
    // than against whatever endpoint this one has configured.
    let mut picked_url: Option<String> = None;
    let key = if interactive {
        let mut picked = None;
        if !found.is_empty() {
            eprintln!("Keys already on this machine:");
            for (i, f) in found.iter().enumerate() {
                eprintln!("  {}. {}  —  {}", i + 1, f.label, f.base_url);
            }
            eprintln!();
        }
        eprintln!("A Blablador API key comes from the Blablador Token Generator.\n");
        // The hand-off first: approve in the browser and the key arrives by itself. An older token generator (or
        // none reachable) falls back to the prefilled form, whose key is pasted here.
        let base = handoff::base();
        let started = (endpoint == config::DEFAULT_ENDPOINT).then(|| handoff::start(&base, &key_name(hostname().as_deref()))).flatten();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(started) = started {
            let opened = util::open_url(&started.approve_url);
            eprintln!("{} and approve the request. Code: {}", if opened { "Opened your browser: sign in" } else { "Open this link (on any device), sign in" }, started.user_code);
            eprintln!("  {}\n", started.approve_url);
            eprintln!("Waiting for the approval… the key is saved by itself. Or paste a key yourself.\n");
            handoff::spawn(base, started, stop.clone(), tx);
        } else {
            drop(tx);
            let url = new_key_url();
            if util::open_url(&url) {
                eprintln!("Opened your browser to make one. Sign in with your institution (JSC Login), check the prefilled form, press Create Token and paste the key here.\n");
            } else {
                eprintln!("Make one here: sign in with your institution (JSC Login), check the prefilled form, press Create Token and paste the key here.\n  {url}\n");
            }
        }
        let prompt = if found.is_empty() {
            "Paste your key, then Enter.".to_string()
        } else {
            format!("Paste your key, or a number above to use that one (1-{}), then Enter.", found.len())
        };
        eprintln!("{prompt}  (How this works: {KEY_GUIDE})\n");
        let input = handoff::read_key_or_answer(&rx);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let typed = match input {
            handoff::Input::Handed(blablador_models::handoff::Poll::Approved { token, .. }) => {
                // A key made by the token generator belongs to Blablador.
                picked_url = Some(config::DEFAULT_ENDPOINT.to_string());
                token
            }
            handoff::Input::Handed(_) => String::new(),
            handoff::Input::Typed(t) => t,
        };
        let typed = typed.trim().to_string();
        if let Ok(n) = typed.parse::<usize>() {
            if let Some(f) = found.get(n.wrapping_sub(1)) {
                picked = Some(f.key.clone());
                picked_url = Some(f.base_url.clone());
            }
        }
        picked.unwrap_or(typed)
    } else {
        let mut k = String::new();
        let _ = std::io::stdin().read_to_string(&mut k);
        k.trim().to_string()
    };
    if key.is_empty() {
        eprintln!("No key given, so nothing was changed. Make one at {} and run `bla login` again.", new_key_url());
        return false;
    }

    // Tried before it is trusted: a mistyped or expired token says so now, not on the first question.
    let endpoint = picked_url.as_deref().unwrap_or(&endpoint);
    match onboard::probe(endpoint, &key, std::time::Duration::from_secs(30)) {
        Ok(probe) => {
            let models = match probe.first_model.as_deref() {
                Some(model) => format!("{} chat models, e.g. {model}", probe.chat_models),
                None => format!("{} chat models", probe.chat_models),
            };
            println!("The key works: {models} at {endpoint}.");
        }
        Err(e) => {
            // Said, but not fatal: an endpoint that is briefly down must not throw away a key that is fine.
            eprintln!("Note: the key was not confirmed — {e}");
            eprintln!("Saved anyway; `bla login` again to try a different one.");
        }
    }
    match secret::save(&key) {
        Ok(place) => {
            println!("Saved the key in {place}.");
            println!("Key saved.");
            true
        }
        Err(e) => {
            eprintln!("Could not save the key: {e}");
            false
        }
    }
}

/// On Windows a double-clicked bla.exe gets a console window of its own that closes the moment bla exits, taking
/// any error with it; started with no arguments at a keyboard, wait for Enter first.
fn hold_window() {
    if cfg!(windows) && std::env::args().len() <= 1 && std::io::stdin().is_terminal() {
        eprintln!("\nPress Enter to close.");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}

/// `text` padded to `width` columns, then styled: escape codes don't count as columns.
fn padded(text: &str, width: usize, paint: impl Fn(&str) -> String) -> String {
    let pad = width.saturating_sub(text.chars().count());
    format!("{}{}", paint(text), " ".repeat(pad))
}

fn ago(t: std::time::SystemTime) -> String {
    let s = std::time::SystemTime::now().duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

fn list_sessions() {
    let style = Style::stdout();
    for s in Session::list().into_iter().take(30) {
        println!("{}  {:<12} {}  {}", style.bold(&s.id), ago(s.modified), s.title, style.dim(&s.cwd));
    }
    let app = app_chats::list();
    if !app.is_empty() {
        println!("\n{}", style.dim("In the Blablador app (bla -r app:…):"));
        for (id, title, _) in app.into_iter().take(30) {
            println!("{}  {}", style.bold(&id), title);
        }
    }
}

fn list_plugins(cwd: &std::path::Path) {
    let style = Style::stdout();
    let settings = Settings::load(cwd).unwrap_or_default();
    for (name, description) in plugins::BUILT_IN {
        let off = settings.plugins.disabled.iter().any(|d| d == name);
        println!("{} {} {}", padded(name, 13, |t| style.bold(t)), if off { style.red("off") } else { style.green("on ") }, description);
    }
    for e in &settings.plugins.external {
        println!("{} {} {}", padded(&e.name, 13, |t| style.bold(t)), style.cyan("ext"), e.command.join(" "));
    }
    let mut dirs = vec![util::bla_home().join("plugins")];
    if settings.project_trusted {
        dirs.push(config::config_root(cwd).join(".bla").join("plugins"));
    }
    for dir in dirs {
        for (name, description, command, _) in plugins::external::manifests(&dir) {
            println!("{} {} {}", padded(&name, 13, |t| style.bold(t)), style.cyan("ext"), if description.is_empty() { command.join(" ") } else { description });
        }
    }
    if !settings.project_trusted && config::project_root(cwd).join(".bla").exists() {
        println!("\n{}", style.dim("This project has a .bla folder; its hooks, plugins and skills are used once you run `bla trust`."));
    }
}

/// `bla serve --telegram`: the agent answering in a chat on your phone instead of this terminal.
/// The token and the allowed chats come from the command line, the environment, or ~/.bla/telegram.json.
fn serve(agent: &mut Agent, settings: &Settings, args: &Args) -> Result<(), String> {
    if !args.telegram {
        return Err("bla serve needs to know where to serve: --telegram is the one there is.".into());
    }
    let saved: serde_json::Value = std::fs::read_to_string(util::bla_home().join("telegram.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(serde_json::Value::Null);
    let token = std::env::var("BLA_TELEGRAM_TOKEN")
        .ok()
        .filter(|t| !t.is_empty())
        .or_else(|| saved.get("token").and_then(|t| t.as_str()).map(String::from))
        .ok_or("No bot token. Run `bla telegram`, or put it in BLA_TELEGRAM_TOKEN, or in ~/.bla/telegram.json as {\"token\": \"…\"}.")?;
    let mut allowed = args.telegram_allow.clone();
    if let Some(list) = saved.get("allow").and_then(|a| a.as_array()) {
        allowed.extend(list.iter().filter_map(|c| c.as_i64()));
    }
    let groups = args.telegram_groups || saved.get("groups").and_then(|g| g.as_bool()).unwrap_or(false);
    allowed.sort_unstable();
    allowed.dedup();
    let key = secret::api_key().ok_or("No API key. Run `bla login`.")?;
    telegram::serve(
        agent,
        telegram::Options {
            token,
            allowed,
            groups,
            speak: args.speak,
            language: None,
            endpoint: settings.endpoint.clone(),
            key,
            stop: Arc::new(AtomicBool::new(false)),
            api: std::env::var("BLA_TELEGRAM_API").unwrap_or_else(|_| telegram::TELEGRAM.into()),
        },
    )
}

/// The /plugins window, open on the tab of the command that asked for it, until it is closed. Enter on an item turns it
/// on or off; the page opens again on the same item, saying what changed.
fn open_plugins(agent: &Agent, screen: &mut tui::Screen, command: &str) {
    use crate::ui::Ui;
    let tab = match command {
        "skills" => "Skills and recipes",
        "agents" => "Agent types",
        "mcp" => "MCP servers",
        _ => "Packages",
    };
    let mut at: Option<String> = None;
    let mut said = String::new();
    loop {
        // Read again each time, so what was just turned off shows as off.
        let settings = Settings::load(&agent.session.cwd).unwrap_or_default();
        let mut page = panel::plugins_page(agent, &settings).at(tab);
        if let Some(id) = &at {
            page = page.showing(id);
        }
        if !said.is_empty() {
            page.notice = std::mem::take(&mut said);
        }
        let Some(picked) = screen.session_dialog(picker::Dialog::panel(page)) else { break };
        let Some((kind, name)) = picked.split_once(':') else { break };
        let list = match kind {
            "package" => "packages.disabled",
            "plugin" => "plugins.disabled",
            "skill" => "skills.disabled",
            "agent-type" => "agentTypes.disabled",
            "mcp" => "mcpServers.disabled",
            _ => {
                said = format!("{name} is built in and cannot be turned off here.");
                at = Some(picked.clone());
                continue;
            }
        };
        match Settings::toggle_off(list, name) {
            Ok(off) => said = format!("{name} is {} for new chats.", if off { "off" } else { "on" }),
            Err(e) => screen.error(&e),
        }
        at = Some(picked.clone());
    }
}

/// Typed on the command line, to be the chat's first input: `bla audit PATH` is `/audit PATH` in a new chat.
static FIRST_INPUT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// This session's tokens sent and received so far, from the ledger /usage reads, so the line under the box and /usage
/// agree, and a resumed conversation does not start again from 0.
fn session_totals(session: &str) -> (u64, u64) {
    let stats = stats::load();
    let mine = stats.requests.iter().filter(|r| r.session == session);
    mine.fold((0, 0), |(i, o), r| (i + r.input, o + r.output))
}

/// A chat begun with a command is called by what was typed, not by the briefing the command made of it ("Use swarm:").
fn name_by_command(agent: &mut Agent, name: &str, args: &str) {
    if agent.session.messages.is_empty() && agent.session.app_title.is_none() {
        agent.session.app_title = Some(format!("/{name} {args}").trim().to_string());
    }
}

/// What the input box's top edge calls this conversation: its name, or nothing while it has none — a session id says
/// nothing anyone would recognise.
fn shown_title(agent: &Agent) -> String {
    let title = agent.session.title();
    if title == agent.session.id { String::new() } else { title }
}

/// Takes up another conversation in this window: `/resume`.
fn resume_into(agent: &mut Agent, screen: &mut tui::Screen, id: &str) {
    use crate::ui::Ui;
    let args = id;
    match if args.starts_with("app:") { app_chats::open(args, &agent.session.cwd, &agent.model) } else { Session::open(args) } {
        // Another folder has its own settings, trust and plugins: start bla there instead.
        Ok(s) if s.cwd != agent.session.cwd => screen.error(&format!("That session is in {}; run bla -r {args} there.", s.cwd.display())),
        Ok(s) => {
            let n = s.messages.len();
            agent.switch(s);
            screen.clear();
            replay(screen, agent);
            screen.set_session(&shown_title(agent));
            let (sent, got) = session_totals(&agent.session.id);
            screen.set_usage(sent, got);
            screen.notice(&format!("Resumed {} ({n} messages).", agent.session.title()));
        }
        Err(e) => screen.error(&e),
    }
}

/// The endpoint's models, kept for half a minute: `/model WORDS` decides whether WORDS is a name and then shows the
/// picker, and that is one request, not two.
fn listed_models(agent: &Agent) -> Result<Vec<(String, Option<u64>)>, String> {
    static KEPT: std::sync::Mutex<Option<(std::time::Instant, Vec<(String, Option<u64>)>)>> = std::sync::Mutex::new(None);
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, list)) = kept.as_ref() {
        if at.elapsed() < std::time::Duration::from_secs(30) {
            return Ok(list.clone());
        }
    }
    let list = agent.provider.models_with_context()?;
    *kept = Some((std::time::Instant::now(), list.clone()));
    Ok(list)
}

const CHAT_HELP: &str = "/help         this list
/new          start a new session
/resume [ID|WORDS]  pick or resume a conversation
/rename [NAME]  name this session (--reset restores the automatic title)
/status       session, model, context and what has been used
/context      print how full the model's context window is
/config       see and change settings
/autocompact  choose when the conversation is summarised
/usage        rate limits bla has run into
/stats        requests and tokens over time, by model
/jobs         agents and background jobs: what is running, what it spent, and what it did
/login        give or change the API key
/model [WORDS]  pick the model from a list (WORDS narrows it)
/decide [SITUATION]  ask the decision model (alias-clef) a few questions, step by step
/effort [LEVEL]  choose the thinking effort (off, low, medium, high, max)
/voice [LANG] talk instead of typing (/voice off ends it)
/steer TEXT   tell the model something while it answers, without stopping it
/tools        the tools the model has
/plugins      packages, plugins, skills, agent types, MCP servers and hooks; on and off
/feedback     open a GitHub issue to report a problem or idea
/exit         quit (or Ctrl-D)
!command      run a shell command and show the model its output
@path         attach a file to your message";

fn run_chat(agent: &mut Agent, settings: &Settings, busy: &AtomicBool, thinking: bool, decide_first: bool) {
    let _ = thinking;
    let mut screen = match tui::Screen::open(agent.cancel.clone(), util::bla_home().join("history")) {
        Ok(s) => s,
        Err(e) => fail(&e),
    };
    screen.set_immediate(agent.host.immediate());
    agent.start();
    let cwd = util::display_path(&util::home(), &agent.session.cwd);
    let mut lines = vec![
        agent.model.clone(),
        cwd.clone(),
        String::new(),
        "/help commands · @file attaches · !cmd runs a shell command".into(),
        "Esc stops · Ctrl-O opens all tool output · Ctrl-C twice quits".into(),
    ];
    if !agent.session.messages.is_empty() {
        lines.push(format!("Resumed {} ({} messages).", agent.session.id, agent.session.messages.len()));
    }
    if !settings.project_trusted && config::project_root(&agent.session.cwd).join(".bla").exists() {
        lines.push("This project has a .bla folder; its hooks and plugins are ignored until `bla trust`.".into());
    }
    // Anything an earlier session was asked to leave running. Offering to keep something and then never
    // mentioning it again is how a forgotten dev server ends up holding a port for a day.
    let left = jobs::left_running();
    if !left.is_empty() {
        // Names come from whoever started the job, the model included, so they are cleaned before they are
        // drawn: nothing a name contains may write on the screen for itself.
        let safe: Vec<String> = left.iter().map(|one| tui::clean(one)).collect();
        lines.push(format!("Left running by an earlier session: {}.", safe.join(", ")));
    }
    screen.welcome(lines);
    replay(&mut screen, &agent);
    tui::set_preview(settings.preview_lines);
    screen.set_info(&agent.model, agent.effort.as_deref(), &cwd);
    screen.set_session(&shown_title(agent));
    // A resumed conversation (bla -r, bla -c) shows what it has spent so far, not 0.
    let (sent, got) = session_totals(&agent.session.id);
    screen.set_usage(sent, got);
    screen.watch_pr(agent.session.cwd.clone());
    let mut commands: Vec<(String, String)> = CHAT_HELP
        .lines()
        .filter_map(|l| l.strip_prefix('/'))
        .map(|l| {
            let (name, help) = l.split_once(' ').unwrap_or((l, ""));
            (name.to_string(), help.trim().to_string())
        })
        .collect();
    for (_, c) in agent.host.commands() {
        // A plugin may own a command this chat also answers for — /jobs is the processes plugin's, and the
        // page that shows everything running answers it here. One entry, or the suggestions list it twice.
        if !commands.iter().any(|(name, _)| name == &c.name) {
            commands.push((c.name.to_string(), c.help.to_string()));
        }
    }
    commands.sort();
    screen.set_commands(commands);

    // `/decide`'s assistant, while it is asking: every line goes to it, empty ones too.
    let mut wizard: Option<decide::Wizard> = None;
    if decide_first {
        let (w, first) = decide::Wizard::start("");
        wizard = Some(w);
        screen.say(&format!("{} is a decision model, not a chat model; the chat is on {}.\n\n{first}", decide::MODEL, agent.model));
    }
    loop {
        busy.store(false, Ordering::Relaxed);
        screen.accept_empty(wizard.is_some());
        // What was typed on the command line (`bla audit PATH`) comes first, as if typed here.
        let first = FIRST_INPUT.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(line) = first.or_else(|| screen.read_line()) else {
            break;
        };
        if let Some(w) = wizard.as_mut() {
            match w.feed(&line) {
                decide::Next::Ask(q) => screen.say(&q),
                decide::Next::Cancelled => {
                    wizard = None;
                    screen.notice("Decision cancelled.");
                }
                decide::Next::Send { state, questions } => {
                    wizard = None;
                    busy.store(true, Ordering::Relaxed);
                    screen.notice("Asking Clef…");
                    match decide::ask(&settings.endpoint, &secret::api_key().unwrap_or_default(), &state, &questions) {
                        Ok(answers) => {
                            let text = decide::summary(&questions, &answers);
                            screen.say(&text);
                            // In the session, so it is in the history, /resume brings it back and the model can use it.
                            agent.session.push(llm::Message::user(format!(
                                "I asked the decision model {} about this situation:\n{state}\n\nIts answers:\n{text}",
                                decide::MODEL
                            )));
                        }
                        Err(e) => screen.error(&e),
                    }
                }
            }
            continue;
        }
        let input = line.trim();
        if input.is_empty() {
            continue;
        }
        busy.store(true, Ordering::Relaxed);

        if let Some(command) = input.strip_prefix('!') {
            let tool = agent.host.tool("bash").cloned();
            match tool {
                Some(bash) => {
                    let args = serde_json::json!({"command": command});
                    screen.tool_start("bash", command);
                    let out = bash.run(&args, &plugin::ToolCtx { cwd: &agent.session.cwd, cancel: &agent.cancel });
                    screen.tool_end("bash", &out);
                    agent.session.push(llm::Message::user(format!("I ran `{command}` in the shell:\n```\n{}\n```", util::clip(&out.content, 20_000))));
                }
                None => screen.error("The bash tool is off."),
            }
            continue;
        }

        if let Some(rest) = input.strip_prefix('/') {
            let (name, args) = rest.split_once(' ').unwrap_or((rest, ""));
            let args = args.trim();
            match name {
                "exit" | "quit" | "q" => break,
                "help" | "?" => {
                    let mut text = CHAT_HELP.to_string();
                    for (plugin, c) in agent.host.commands() {
                        text.push_str(&format!("\n/{:<13}{} ({plugin})", c.name, c.help));
                    }
                    screen.say(&text);
                }
                "new" | "clear" => {
                    agent.switch(Session::new(&agent.session.cwd.clone(), &agent.model));
                    screen.clear();
                    screen.set_session(&shown_title(agent));
                    screen.notice("New session.");
                }
                // One way to pick a conversation: /resume, which opens the picker.
                "sessions" => screen.error("/sessions is now /resume: it opens the picker of conversations."),
                // What is remembered, in a window: k forgets one, or all (asked twice). Text for scripts comes from the
                // memory plugin.
                "memory" if args.is_empty() => {
                    screen.session_dialog(picker::Dialog::panel(panel::memory_page(&plugins::memory::Store::shared())));
                    // What was forgotten there leaves this conversation's prompt too, not only the next one's.
                    if matches!((agent.host.immediate())("memory-forgotten", ""), Some(Ok(t)) if t == "changed") {
                        agent.build_system();
                    }
                }
                "decide" => {
                    let (w, first) = decide::Wizard::start(args);
                    wizard = Some(w);
                    screen.say(&first);
                }
                // The way out of the circle the error message used to send people round: `bla login` cannot be
                // typed in here, but this can.
                "login" => {
                    let guard = screen.suspend();
                    let saved = login();
                    guard.resume();
                    if saved {
                        // The key is live from here (secret::save), so the next question works without a restart.
                        screen.notice("Key saved. Ask your question.");
                    }
                }
                "rename" => {
                    let name = if args.is_empty() {
                        let Some(name) = screen.session_dialog(picker::Dialog::rename(agent.session.title())) else { continue };
                        name
                    } else {
                        args.to_owned()
                    };
                    match agent.session.rename(&name) {
                        Ok(()) => {
                            if name != "--reset" {
                                app_chats::rename(&agent.session.id, &agent.session.title());
                            }
                            // The name the user chose is what this conversation is called everywhere: on
                            // the status line, in a listing, and on any message it sends.
                            if let Some(me) = &agent.registered {
                                me.lock().unwrap_or_else(|e| e.into_inner()).called(&agent.session.title());
                            }
                            screen.set_session(&shown_title(agent));
                            screen.notice(&format!("Session: {}", agent.session.title()));
                        }
                        Err(e) => screen.error(&e),
                    }
                }
                // Installing: shown first, then asked. Uninstalling asks too.
                "plugins" if args.starts_with("install ") || args == "install" => {
                    let source = args.trim_start_matches("install").trim();
                    match packages::fetch(source, &agent.session.cwd) {
                        Ok(fetched) => {
                            let question = format!(
                                "Install {} from {}? It adds:\n  {}\nHooks and servers run on this machine.",
                                fetched.name,
                                fetched.source,
                                fetched.contents.join("\n  ")
                            );
                            match screen.choose(&question, &["Install".to_string(), "Cancel".to_string()]).as_deref() {
                                Some("Install") => match packages::install(fetched) {
                                    Ok(said) => screen.notice(&said),
                                    Err(e) => screen.error(&e),
                                },
                                _ => {
                                    packages::discard(fetched);
                                    screen.notice("Not installed.");
                                }
                            }
                        }
                        Err(e) => screen.error(&e),
                    }
                }
                "plugins" if args.starts_with("uninstall ") => {
                    let name = args.trim_start_matches("uninstall").trim();
                    let question = format!("Uninstall {name}? Its folder is deleted.");
                    if screen.choose(&question, &["Uninstall".to_string(), "Keep it".to_string()]).as_deref() == Some("Uninstall") {
                        match packages::uninstall(name) {
                            Ok(said) => screen.notice(&said),
                            Err(e) => screen.error(&e),
                        }
                    }
                }
                // Shown and asked first, as an install is: an update can add hooks, servers or a program.
                "plugins" if args.starts_with("update ") => match packages::check_update(args.trim_start_matches("update").trim()) {
                    Ok(None) => screen.notice("Already up to date."),
                    Ok(Some(update)) => match screen.choose(&update.question(), &["Update".to_string(), "Cancel".to_string()]).as_deref() {
                        Some("Update") => match update.apply() {
                            Ok(said) => screen.notice(&said),
                            Err(e) => screen.error(&e),
                        },
                        _ => {
                            update.discard();
                            screen.notice("Not updated.");
                        }
                    },
                    Err(e) => screen.error(&e),
                },
                // One window for what extends bla; each of these opens its tab. `/mcp add` and `/mcp remove` stay the
                // mcp plugin's.
                "plugins" | "skills" | "agents" if args.is_empty() => open_plugins(agent, &mut screen, name),
                "mcp" if args.is_empty() => open_plugins(agent, &mut screen, name),
                "context" | "status" | "config" | "usage" | "stats" | "autocompact" | "jobs" => {
                    if name == "context" {
                        screen.show_page(picker::Panel::simple("Context", panel::context_sections(agent, &settings)));
                    } else if name == "jobs" {
                        // A window rather than plain output: the point is to step into a task and read what it
                        // did, which a printed list cannot do. Background scripts come from the plugin that owns
                        // them, so one page answers "what is running" whatever kind of thing it is.
                        let jobs = match (agent.host.immediate())("jobs", "") {
                            Some(Ok(text)) => Some(text),
                            _ => None,
                        };
                        let page = picker::Panel::tabbed(
                            "Jobs",
                            panel::job_tabs(
                                jobs.as_deref(),
                                &|id| match (agent.host.immediate())("jobs", &id.to_string()) {
                                    Some(Ok(text)) => Some(text),
                                    _ => None,
                                },
                                (&agent.session.id, &agent.session.cwd),
                            ),
                        );
                        // `/jobs NAME` opens that page rather than the list, so stepping into a job from the
                        // strip lands on it instead of making you hunt along a row.
                        let picked = screen.session_dialog(picker::Dialog::panel(page.showing(args.trim())));
                        // Picking an agent's page goes to that agent, the way picking a session resumes it.
                        if let Some(id) = picked.as_deref().and_then(|p| p.strip_prefix("agent:")) {
                            screen.view_agent(id);
                        }
                        // Picking a piece of work shows the conversation that made it, the way an agent is gone into: the
                        // strip's first row comes back here. Taking that conversation up is /resume, said on screen.
                        if let Some(dir) = picked.as_deref().and_then(|p| p.strip_prefix("work:")) {
                            match work::items().into_iter().find(|i| i.dir == std::path::Path::new(dir)) {
                                Some(work::Item { session: Some(session), .. }) if session == agent.session.id => {
                                    screen.notice("That work was done in this conversation: it is above.")
                                }
                                Some(i @ work::Item { session: Some(_), .. }) => {
                                    let session = i.session.clone().unwrap_or_default();
                                    screen.view_conversation(&session, &format!("{} {}", i.kind, i.id));
                                }
                                Some(i) => screen.notice(&format!("No conversation was recorded for the {} {}. Its files are in {}.", i.kind, i.id, i.dir.display())),
                                None => {}
                            }
                        }
                    } else if name == "autocompact" {
                        screen.session_dialog(picker::Dialog::panel(panel::autocompact_page(agent, &settings)));
                    } else {
                        let (_, output) = screen.usage_counts();
                        let permissions = match (agent.host.immediate())("permission-mode", "") {
                            Some(Ok(text)) => text,
                            _ => "unavailable".into(),
                        };
                        let page = panel::build(agent, &settings, output, &permissions).at(name);
                        screen.session_dialog(picker::Dialog::panel(page));
                    }
                }
                "resume" => {
                    let id = if args.starts_with("app:") || Session::exists(args) {
                        args.to_string()
                    } else {
                        let dialog = picker::Dialog::new(&agent.session.cwd, if args == "--all" { "" } else { args }, args == "--all").keeping(&agent.session.id);
                        let Some(id) = screen.session_dialog(dialog) else { continue };
                        id
                    };
                    resume_into(agent, &mut screen, &id);
                }
                // One way to choose a model: the picker. Names are long and exact, so nobody is asked to type one; what is
                // typed after /model narrows the picker. The picker itself sends the exact name back, which switches.
                // Embedders, image models and the molecular job APIs are all in /v1/models; none of them answers a question.
                "model" if args.is_empty() || !listed_models(agent).is_ok_and(|l| l.iter().any(|(m, _)| m == args)) => match listed_models(agent) {
                    Ok(list) => {
                        // Only models that chat can be chosen; the context size each one reports comes with the list.
                        let choices: Vec<_> = list
                            .into_iter()
                            .filter(|(m, _)| blablador_models::is_chat_capable(m) || blablador_models::kind(m) == blablador_models::Kind::Decision)
                            .map(|(m, window)| {
                                let size = if blablador_models::kind(&m) == blablador_models::Kind::Decision {
                                    "decision model: opens /decide".to_string()
                                } else {
                                    window.map(|w| format!("{} tokens", context::human(w))).unwrap_or_default()
                                };
                                let current = m == agent.model;
                                (m.clone(), m, size, current)
                            })
                            .collect();
                        if choices.is_empty() {
                            screen.error("The endpoint lists no chat models.");
                        } else {
                            screen.pick(tui::Picker::new("Model", "model", choices).filtered(args));
                        }
                    }
                    Err(e) => screen.error(&e),
                },
                // Clef answers typed questions about a situation, not messages: choosing it starts /decide.
                "model" if blablador_models::kind(args) == blablador_models::Kind::Decision => {
                    let (w, first) = decide::Wizard::start("");
                    wizard = Some(w);
                    screen.say(&format!("{} is a decision model, not a chat model; the chat stays on {}.\n\n{first}", decide::MODEL, agent.model));
                }
                "model" if !blablador_models::is_chat_capable(args) => screen.error(&format!(
                    "{} is for {}, not for chatting.",
                    args,
                    blablador_models::kind(args).name()
                )),
                "model" => {
                    let carried = panel::measure(agent).total;
                    agent.model = args.to_string();
                    // The prompt names the model answering: the next request, which goes to the new one, says so.
                    agent.build_system();
                    let _ = Settings::save_user("model", serde_json::Value::from(args));
                    screen.set_info(&agent.model, agent.effort.as_deref(), &cwd);
                    let window = context::resolve(args, agent.provider.context_length(args));
                    screen.notice(&format!("Model: {args}, context {} tokens effort {} (saved as the default; /effort {} changes it)",
                        context::human(window),
                        agent.effort.as_deref().unwrap_or("default"),
                        EFFORTS.join("|")
                    ));
                    // A Blablador alias can point at a model with a much smaller window than the one just
                    // left, so the conversation that fitted a moment ago may not fit now. Say so before the
                    // next request fails, rather than after.
                    let limit = settings.compact_limit(window);
                    if carried > limit {
                        screen.error(&format!(
                            "This conversation is about {} tokens and {args} holds {} ({} once there is room for a reply).",
                            util::group(carried), context::human(window), util::group(limit)
                        ));
                        if settings.on_model_switch == "compact" {
                            match agent.compact_now() {
                                Ok(n) => screen.notice(&format!("Summarised the first {n} messages into one.")),
                                Err(e) => screen.error(&e),
                            }
                        } else {
                            // Truncating: the oldest messages go, and the user is told how many, because
                            // this cannot be undone in the conversation (the session log still has them).
                            match agent.trim_now(limit) {
                                0 => {
                                    // Nothing to drop means the conversation was never the problem: the
                                    // system prompt and the tool schemas alone are over the window, and
                                    // no amount of dropping or summarising messages will change that.
                                    let parts = panel::measure(agent);
                                    screen.notice(&format!(
                                        "The messages are only {} tokens — it is the system prompt and tool definitions ({}) that do not fit. \
                                         Go back to a larger model, or turn plugins off to send fewer tools.",
                                        util::group(parts.messages), util::group(parts.system + parts.tools)
                                    ));
                                }
                                n => screen.notice(&format!("Dropped the oldest {n} messages to make it fit. They stay in the session log.")),
                            }
                        }
                    }
                }
                "effort" if EFFORTS.contains(&args) => {
                    agent.effort = Some(args.into());
                    let _ = Settings::save_user("effort", serde_json::Value::from(args));
                    screen.set_info(&agent.model, agent.effort.as_deref(), &cwd);
                    screen.notice(&format!("Effort: {args}"));
                }
                // Every level is offered for every model: the endpoint's /models doesn't say which models think.
                // TODO: Blablador aliases change which model they point to, and /models reports no effort levels, so every
                // level is offered for every model and some are ignored or refused. Show only the levels a model takes
                // once /models reports them, as it does max_model_len.
                "effort" if args.is_empty() => {
                    let current = agent.effort.as_deref();
                    let note = |level: &str| match level {
                        "off" => "no thinking, fastest",
                        "low" => "a little thinking",
                        "medium" => "balanced",
                        "high" => "thorough",
                        _ => "sent as high for now",
                    };
                    let choices = EFFORTS.iter().map(|e| (e.to_string(), e.to_string(), note(e).to_string(), current == Some(*e))).collect();
                    screen.pick(tui::Picker::new("Thinking effort", "effort", choices));
                }
                "effort" => screen.error(&format!("Effort is one of {}.", EFFORTS.join(", "))),
                "voice" if args == "off" || args == "stop" => {
                    if screen.stop_voice() {
                        agent.spoken = false;
                        agent.build_system();
                        screen.notice("Voice off.");
                    } else {
                        screen.notice("Voice wasn't on.");
                    }
                }
                "voice" => {
                    // /voice [drama|local] [language]: without a language, the first one Whisper hears is kept.
                    let mut engine = voice::Engine::Local;
                    let mut language = None;
                    for word in args.split_whitespace() {
                        match word.to_lowercase().as_str() {
                            "drama" | "drama3" | "drama-3" => engine = voice::Engine::Drama,
                            "local" => engine = voice::Engine::Local,
                            other => language = Some(other.to_string()),
                        }
                    }
                    match secret::api_key() {
                        Some(key) => match screen.start_voice(&settings.endpoint, key, language, engine, agent.cancel.clone()) {
                            Ok(note) => {
                                agent.spoken = true;
                                agent.build_system();
                                screen.notice(&note);
                            }
                            Err(e) => screen.error(&e),
                        },
                        None => screen.error("No API key. Run `bla login`."),
                    }
                }
                "tools" => screen
                    .say(&agent.host.tools().iter().map(|t| format!("{:<12} {}", t.name(), util::clip(t.description(), 100))).collect::<Vec<_>>().join("\n")),
                "plugins" => screen.error("/plugins opens the window; /plugins install SOURCE, /plugins uninstall NAME, /plugins update NAME."),
                "system" => screen.say(agent.system_prompt()),
                "feedback" => {
                    let url = blablador_models::feedback_url(env!("CARGO_PKG_VERSION"), blablador_models::platform_name());
                    let how = if util::open_url(&url) { "Opened in your browser" } else { "Open this in a browser" };
                    screen.say(&format!("{how} to send feedback:\n{url}"));
                }
                // In a folder with a stopped audit, ask before starting another: a question, not an action word.
                "audit" if !args.split_whitespace().any(|a| a.starts_with('-')) => {
                    let target = if args.trim().is_empty() { agent.session.cwd.clone() } else { util::resolve(&agent.session.cwd, args.trim()) };
                    let args = match audit::stopped_of(&target) {
                        Some(id) => {
                            let question = format!("A stopped audit of {} ({id}) is here. Resume it, or start again?", target.display());
                            match screen.choose(&question, &["Resume it".to_string(), "Start again".to_string()]).as_deref() {
                                Some("Resume it") => format!("--resume {id}"),
                                Some(_) => args.to_string(),
                                None => continue,
                            }
                        }
                        None => args.to_string(),
                    };
                    match agent.command("audit", &args) {
                        Some(Ok(CommandResult::Output(text))) => screen.say(&text),
                        Some(Err(e)) => screen.error(&e),
                        _ => {}
                    }
                }
                _ => match agent.command(name, args) {
                    Some(Ok(CommandResult::Output(text))) => screen.say(&text),
                    Some(Ok(CommandResult::Prompt(prompt))) => {
                        name_by_command(agent, name, args);
                        if let Err(e) = agent.turn(&prompt, &mut screen) {
                            screen.error(&e);
                        }
                        app_chats::share(&agent.session, &agent.model);
                    }
                    Some(Err(e)) => screen.error(&e),
                    None => screen.error(&format!("Unknown command /{name}. /help lists them.")),
                },
            }
            continue;
        }

        // Named by what the user typed. A command's briefing goes to the model but never names the chat.
        if let Some(me) = &agent.registered {
            me.lock().unwrap().name_from(input);
        }
        if let Err(e) = agent.turn(input, &mut screen) {
            screen.error(&e);
        }
        // A new chat is named by its first message, so the box's top edge says so from here on.
        screen.set_session(&shown_title(agent));
        // The same history as the app: this chat shows up there, and stays up to date.
        app_chats::share(&agent.session, &agent.model);
        if let Some(trouble) = screen.voice_trouble() {
            screen.error(&trouble);
        }
        if screen.voice_ended() {
            screen.stop_voice();
            agent.spoken = false;
            agent.build_system();
        }
    }
    // Exit means exit: every agent and team this chat started stops with it. Only the user's own shell commands — a
    // dev server, a long build — are asked about, since those can rightly outlive the chat. The question is put while
    // the screen is still up, and the answer is theirs.
    for (dir, _) in registry::self_id().map(|me| team::running_owned_by(&me)).unwrap_or_default() {
        team::kill(&dir);
    }
    let left = {
        use crate::ui::Ui;
        let running = jobs::table().still_running();
        if running.is_empty() {
            0
        } else {
            let what = util::clip(&running.join(", "), 120).to_string();
            let question = format!(
                "{} still running: {what}. Leave {} running, or stop {}?",
                if running.len() == 1 { "1 shell command is".into() } else { format!("{} shell commands are", running.len()) },
                if running.len() == 1 { "it" } else { "them" },
                if running.len() == 1 { "it" } else { "them" }
            );
            let options = ["Stop them".to_string(), "Leave them running".to_string()];
            // No answer is the safe answer: stopping is what bla has always done at the end of a session.
            match screen.choose(&question, &options).as_deref() {
                Some("Leave them running") => jobs::table().detach_all(),
                _ => 0,
            }
        }
    };
    screen.stop_voice();
    screen.close();
    agent.finish();
    // The program is ending, so everything it started ends too — except what the user just asked to keep.
    jobs::table().kill_all();
    // And the record says so. Agents die with bla, so one still written down as working is an orphan: it
    // cannot be reached or stopped, and it is counted against the cap for ever. Not done when something was
    // deliberately left running, because then it really is still going.
    if left == 0 {
        registry::retire_tree();
    }
    if left > 0 {
        // Said after the screen is down, so it is still on the terminal once bla is gone.
        println!("{left} shell command{} left running.", if left == 1 { "" } else { "s" });
    }
    println!("Session {} · bla -r {} to continue", agent.session.id, agent.session.id);
}

#[cfg(test)]
mod tests;

/// Draws a resumed session's conversation again, as `claude --continue` does: questions, thinking, tool calls with
/// their output, and answers.
fn replay(screen: &mut tui::Screen, agent: &agent::Agent) {
    use crate::ui::Ui;
    let tools = agent.host.tools();
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for m in &agent.session.messages {
        match m.role.as_str() {
            "user" => screen.replay_user(&m.content),
            "assistant" => {
                if !m.reasoning.trim().is_empty() {
                    screen.thinking(&m.reasoning);
                }
                if !m.content.trim().is_empty() {
                    screen.text(&m.content);
                }
                screen.end_reply();
                for call in &m.tool_calls {
                    let args = agent::parse_arguments(&call.arguments).unwrap_or_default();
                    let (name, summary) = match agent::find_tool(tools, &call.name) {
                        Some(t) => (t.name().to_string(), t.summary(&args)),
                        None => (call.name.clone(), String::new()),
                    };
                    screen.tool_start(&name, &summary);
                    names.insert(call.id.clone(), name);
                }
            }
            "tool" => {
                let name = m.tool_call_id.as_ref().and_then(|id| names.get(id)).cloned().unwrap_or_default();
                let is_error = m.content.starts_with("Error") || m.content.starts_with("Not allowed");
                screen.tool_end(&name, &crate::plugin::ToolOutput { content: m.content.clone(), is_error });
            }
            _ => {}
        }
    }
}
