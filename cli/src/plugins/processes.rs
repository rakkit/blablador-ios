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
                // One at a time. This chat's own is a job: /jobs shows it and k stops it.
                if jobs::table().is_running("audit") {
                    return Ok(CommandResult::Output("This chat's audit is running: /jobs shows it, and k there stops it (it saves after the jobs in flight, so it can be resumed).".into()));
                }
                // Another bla's audit is that bla's: not shown here, nor stopped from here.
                if let Some((id, target)) = crate::audit::running() {
                    return Ok(CommandResult::Output(format!("Another audit is running ({id}, of {target}), started by another bla. Let it finish, or stop it there.")));
                }
                let me = crate::util::own_exe().ok_or("Can't find bla's own program to start the audit from.")?;
                let quoted = format!("'{}'", me.to_string_lossy().replace('\'', "'\\''"));
                let id = jobs::table().start_shell_as(
                    &format!("{}={} {quoted} audit {}", crate::audit::OWNER_ENV, crate::audit::token(), audit_args(args, &ctx.session.cwd)),
                    Some("audit"),
                    &ctx.session.cwd,
                    jobs::Sort::Audit,
                )?;
                crate::audit::FOLLOWING.store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(CommandResult::Output(format!(
                    "The audit runs as job {id}: its steps show here as they come, and what each model answered is folded like thinking \
                     (click to show). /jobs shows it; k there stops it, saving what is done so it can be resumed."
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

/// What `/audit` typed becomes on `bla audit`'s command line, through the shell: a folder whose name has spaces stays one
/// argument (`/audit ~/My Project`, and `bla audit "~/My Project"`, which arrives the same way), and every word is quoted,
/// so nothing typed is read as shell.
fn audit_args(args: &str, cwd: &std::path::Path) -> String {
    let quote = |w: &str| format!("'{}'", w.replace('\'', "'\\''"));
    let whole = args.trim();
    if !whole.is_empty() && !whole.starts_with('-') {
        let path = crate::util::resolve(cwd, whole);
        if path.exists() {
            return quote(&path.to_string_lossy());
        }
    }
    whole.split_whitespace().map(quote).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    /// A folder with a space in its name is one argument, and nothing typed is run as shell.
    #[test]
    fn audit_arguments_keep_spaces_and_are_quoted() {
        let dir = std::env::temp_dir().join(format!("bla audit {}", crate::util::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd = std::env::temp_dir();
        assert_eq!(super::audit_args(&dir.to_string_lossy(), &cwd), format!("'{}'", dir.display()));
        assert_eq!(super::audit_args("src; rm -rf x", &cwd), "'src;' 'rm' '-rf' 'x'");
        assert_eq!(super::audit_args("--resume 20261217-x", &cwd), "'--resume' '20261217-x'");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
