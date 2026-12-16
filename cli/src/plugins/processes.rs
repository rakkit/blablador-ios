//! The page of everything running, and security audits: `/jobs` and `/audit`.
//!
//! The tools that read and stop a background job used to be here, away from the `bash` that starts one, and an
//! agent whose profile dropped this plugin could therefore start a job it had no way to read or stop. They are
//! one facility, so they are in one plugin now — [`crate::plugins::core_tools`], next to `bash` — and "may run
//! a command" and "may see what it wrote" travel together.
//!
//! The table itself is [`crate::jobs`], not any plugin, because an agent run is a background job too and is
//! started from somewhere else entirely. The page, the ids, the output ring and the question asked when the
//! session ends are shared with every other kind of job.

use crate::jobs;
use crate::plugin::{CommandResult, CommandSpec, Ctx, Plugin};

#[derive(Default)]
pub struct Processes;

impl Processes {
    pub fn new() -> Processes {
        Processes
    }
}

impl Plugin for Processes {
    fn name(&self) -> &str {
        "processes"
    }
    fn description(&self) -> &str {
        "The page of everything running, and security audits: /jobs, /audit"
    }
    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec { name: "jobs".into(), help: "background jobs and their state".into() },
            CommandSpec { name: "audit".into(), help: "a security audit by several models, in the background (/audit --help)".into() },
        ]
    }
    /// Listing the jobs changes nothing and needs no model, so the page that shows everything running can ask
    /// for it directly rather than taking a turn to find out.
    fn command_now(&self, name: &str, args: &str) -> Option<Result<String, String>> {
        if name != "jobs" {
            return None;
        }
        // With a number, what that job has written, so a page can show one job rather than only name it.
        match args.trim().parse::<usize>() {
            Ok(id) => Some(jobs::table().output(id, false)),
            Err(_) => Some(Ok(jobs::table().listing())),
        }
    }
    fn command(&self, ctx: &Ctx, name: &str, args: &str, _messages: &mut Vec<crate::llm::Message>) -> Option<Result<CommandResult, String>> {
        match name {
            "jobs" => Some(Ok(CommandResult::Output(jobs::table().listing()))),
            // `bla audit` as a background job of this chat: /jobs shows how far it is, and the model can read it.
            // Questions about the audit are answered here; only a real audit becomes a job.
            "audit" if args.split_whitespace().any(|a| a == "--roster") => {
                Some(ctx.provider.models().map(|served| CommandResult::Output(crate::audit::roster_now(&served))))
            }
            "audit" if args.split_whitespace().any(|a| a == "--help" || a == "-h") => {
                Some(Ok(CommandResult::Output(crate::audit::USAGE.replace("bla audit", "/audit"))))
            }
            "audit" => Some((|| {
                let arg = args.trim();
                if arg == "hide" {
                    crate::audit::FOLLOWING.store(false, std::sync::atomic::Ordering::Relaxed);
                    return Ok(CommandResult::Output("Audits no longer show in this chat; /audit attach shows the running one again.".into()));
                }
                if arg == "stop" {
                    return Ok(CommandResult::Output(match crate::audit::stop_running() {
                        Some(id) => format!("Stopping audit {id} after the jobs in flight; /audit resume carries it on."),
                        None => "No audit is running.".into(),
                    }));
                }
                // A running audit, from this chat, another one, a terminal or an app, is shown here, not started again:
                // its steps appear as they come, and each model's answer folded like thinking.
                if jobs::table().is_running("audit") || crate::audit::running().is_some() {
                    crate::audit::FOLLOWING.store(true, std::sync::atomic::Ordering::Relaxed);
                    let what = crate::audit::running().map(|(id, target)| format!(" ({id}, of {target})")).unwrap_or_default();
                    return Ok(CommandResult::Output(format!("An audit is already running{what}: its steps show here as they come. /audit hide hides it, /audit stop stops it.")));
                }
                if arg == "attach" {
                    return Ok(CommandResult::Output("No audit is running.".into()));
                }
                let args = if arg == "resume" {
                    let (id, target) = crate::audit::last_unfinished().ok_or("There is no stopped audit to carry on.")?;
                    format!("--resume {id} # {}", target.display())
                } else {
                    arg.to_string()
                };
                let me = crate::util::own_exe().ok_or("Can't find bla's own program to start the audit from.")?;
                let quoted = format!("'{}'", me.to_string_lossy().replace('\'', "'\\''"));
                let id = jobs::table().start_shell(&format!("{quoted} audit {}", args), Some("audit"), &ctx.session.cwd)?;
                crate::audit::FOLLOWING.store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(CommandResult::Output(format!(
                    "The audit runs as job {id}: its steps show here as they come, and what each model answered is folded like thinking (click to show)."
                )))
            })()),
            _ => None,
        }
    }
    // Deliberately no `session_end` here, and no stopping of background jobs.
    //
    // That hook runs whenever the conversation changes, not only when bla quits — `/new`, `/resume`, `/clear`
    // and every Telegram chat switch go through it. Stopping jobs there meant resuming another conversation
    // silently killed the agents and the dev server the previous one had started, with nothing said and no
    // chance to keep them. Jobs belong to the program, not to one conversation, so they are stopped where the
    // program ends, after the user has been asked (`jobs::table().kill_all()` in main).
}
