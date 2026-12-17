//! Permission rules and modes, like Claude Code's.
//!
//! Rules are `tool` or `tool(pattern)`: `bash(git *)`, `read(.env*)`, `edit(src/**)`. Claude Code's spelling
//! works too (`Bash(npm run test:*)`, `Write`, `MultiEdit`). Deny wins over ask, ask over allow; then the mode:
//!
//! - default: everything but the few things that can't be taken back is allowed; those ask
//! - careful: file changes and other commands ask too
//! - plan: read-only, changes and commands are refused
//! - yolo: nothing asks at all (`/yolo`); only deny rules hold
//!
//! In default mode a command asks only when it can't be undone: it deletes or overwrites files, escalates (sudo,
//! su), rewrites git history or discards work (`git reset --hard`, `clean -fd`, `checkout -f`, deleting branches or
//! tags), shuts the machine down, or pipes something downloaded into a shell. Everything else — builds, tests,
//! formatters, package managers, git, scripts, editors — just runs, including in pipes, `&&` chains and with
//! redirections, as long as no part of it interprets a string that was assembled at runtime (`eval`, `sh -c "$x"`).
//! Reading a file never asks (except credentials, and files under a deny rule), wherever it is; writing inside the
//! project or into a temp folder doesn't ask (checkpoints keep `/undo`), writing anywhere else does; deleting files
//! in a temp folder doesn't ask, deleting anything else does.

use crate::plugin::{CommandResult, CommandSpec, Ctx, Decision, Kind, Plugin, Session, Tool};
use crate::llm::Message;
use crate::util;
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Changes inside the project are allowed.
    Default,
    /// Changes ask too.
    Careful,
    Plan,
    Yolo,
}

impl Mode {
    pub fn parse(text: &str) -> Option<Mode> {
        match text.trim().to_lowercase().replace('_', "-").as_str() {
            "default" | "accept-edits" | "acceptedits" | "edits" => Some(Mode::Default),
            "careful" | "ask" => Some(Mode::Careful),
            "plan" | "read-only" | "readonly" => Some(Mode::Plan),
            "yolo" | "bypass" | "bypasspermissions" | "dangerously-skip-permissions" => Some(Mode::Yolo),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Default => "default",
            Mode::Careful => "careful",
            Mode::Plan => "plan",
            Mode::Yolo => "yolo",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    tool: String,
    pattern: Option<String>,
    text: String,
}

impl Rule {
    pub fn parse(text: &str) -> Rule {
        let trimmed = text.trim();
        let (tool, pattern) = match trimmed.find('(') {
            Some(open) if trimmed.ends_with(')') => (&trimmed[..open], Some(trimmed[open + 1..trimmed.len() - 1].trim().to_string())),
            _ => (trimmed, None),
        };
        let tool = match tool.trim().to_lowercase().as_str() {
            "multiedit" | "notebookedit" => "edit".to_string(),
            other => other.to_string(),
        };
        // Claude Code writes prefixes as `npm run test:*`.
        let pattern = pattern.filter(|p| !p.is_empty() && p != "*").map(|p| match p.strip_suffix(":*") {
            Some(prefix) => format!("{prefix}*"),
            None => p,
        });
        Rule { tool, pattern, text: trimmed.to_string() }
    }

    fn matches(&self, tool: &str, kind: Kind, subject: Option<&str>, cwd: &Path) -> bool {
        // MCP tools: Claude Code's `mcp__server__tool` names match bla's `server__tool`, with * as a wildcard.
        let rule_tool = if tool.starts_with("mcp__") { self.tool.as_str() } else { self.tool.strip_prefix("mcp__").unwrap_or(&self.tool) };
        if rule_tool != "*" && rule_tool != tool && !(rule_tool.contains('*') && util::glob_match(rule_tool, tool, false)) {
            return false;
        }
        let Some(pattern) = &self.pattern else { return true };
        let Some(subject) = subject else { return false };
        if kind == Kind::Exec {
            return util::glob_match(pattern, subject.trim(), false);
        }
        // Paths: compare relative to the project when inside it, absolute otherwise.
        let path = util::resolve(cwd, subject);
        let shown = path.strip_prefix(cwd).map(|p| p.display().to_string()).unwrap_or_else(|_| path.display().to_string());
        let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
        let pattern = if let Some(rest) = pattern.strip_prefix("~/") { util::home().join(rest).display().to_string() } else { pattern.to_string() };
        util::glob_match(&pattern, &shown, true)
            || util::glob_match(&pattern, &path.display().to_string(), true)
            // A bare file name matches it in any folder.
            || (!pattern.contains('/') && path.file_name().map(|n| util::glob_match(&pattern, &n.to_string_lossy(), true)).unwrap_or(false))
    }
}

pub use blablador_models::shell::{dangerous, looks_only, simple_commands};
use blablador_models::shell::{scratch, secret, OPERATORS};

pub struct Permissions {
    mode: Mutex<Mode>,
    trusted: bool,
    allow: Vec<Rule>,
    ask: Vec<Rule>,
    deny: Vec<Rule>,
}

impl Permissions {
    /// `trusted`: the project is trusted, so its git configuration may be relied on.
    pub fn new(mode: Mode, allow: &[String], ask: &[String], deny: &[String], trusted: bool) -> Permissions {
        let parse = |list: &[String]| list.iter().map(|r| Rule::parse(r)).collect();
        Permissions { mode: Mutex::new(mode), trusted, allow: parse(allow), ask: parse(ask), deny: parse(deny) }
    }

    pub fn mode(&self) -> Mode {
        *self.mode.lock().unwrap()
    }

    pub fn decide(&self, tool: &dyn Tool, args: &Value, cwd: &Path) -> Decision {
        let name = tool.name().to_lowercase();
        let kind = tool.kind(args);
        let subject = tool.subject(args);
        let s = subject.as_deref();
        // Commands: deny and ask rules hold for any part of `a; b && c`; an allow rule only for a single command.
        let parts = if kind == Kind::Exec { s.map(simple_commands).unwrap_or_default() } else { Vec::new() };
        let any_part = |rule: &Rule| rule.matches(&name, kind, s, cwd) || parts.iter().any(|p| rule.matches(&name, kind, Some(p), cwd));
        if let Some(rule) = self.deny.iter().find(|r| any_part(r)) {
            return Decision::Deny(format!("the rule {} forbids it", rule.text));
        }
        if tool.always_asks(args) {
            return match self.mode() {
                Mode::Yolo => Decision::Allow,
                Mode::Plan => Decision::Deny("plan mode is read-only; this installs software".into()),
                _ => Decision::Ask("it installs software, and asks every time".into()),
            };
        }
        // Yolo asks nothing at all, ask rules included; only a deny rule still stops it.
        let quiet = matches!(self.mode(), Mode::Yolo);
        if let Some(rule) = self.ask.iter().find(|r| any_part(r)).filter(|_| !quiet) {
            return Decision::Ask(format!("the rule {} asks first", rule.text));
        }
        let single = kind != Kind::Exec || !s.unwrap_or_default().contains(OPERATORS);
        if single && self.allow.iter().any(|r| r.matches(&name, kind, s, cwd)) {
            return Decision::Allow;
        }
        let in_project = |p: &str| util::inside(cwd, &util::resolve(cwd, p));
        let mode = self.mode();
        match (mode, kind) {
            (Mode::Yolo, _) | (_, Kind::Internal) => Decision::Allow,
            // An outside claim of "only reads" (an MCP hint) is a suggestion: plan mode stays read-only, and
            // otherwise it asks until allowed by a rule or answered with "always".
            (Mode::Plan, _) if tool.asks_first() => Decision::Deny("plan mode is read-only; the tool is only claimed to read".into()),
            (_, Kind::Read) => match s {
                _ if tool.asks_first() => Decision::Ask(String::new()),
                // Looking at the user's own files is not a change, wherever they are: /tmp frames, a log in ~/Library,
                // a document on the Desktop. Secrets still ask, and plan mode stays read-only.
                Some(p) if p.starts_with('-') => Decision::Ask("it reads a program's flow of text".into()),
                Some(p) if secret(&util::resolve(cwd, p)) => Decision::Ask("it reads a file that may hold a secret".into()),
                _ => Decision::Allow,
            },
            (Mode::Plan, _) => Decision::Deny("plan mode is read-only; describe the plan, and the user can switch with Shift+Tab".into()),
            (Mode::Default, Kind::Write) => match s {
                // The project, a temporary folder, or the work folder this conversation's recipe keeps.
                Some(p) if in_project(p) || scratch(&util::resolve(cwd, p)) || crate::work::this_chats_folder(&util::resolve(cwd, p)).is_some() => Decision::Allow,
                Some(_) => Decision::Ask("it is outside the working directory".into()),
                // Memory and skills reach every later prompt: the user sees those changes.
                None => Decision::Ask(tool.ask_reason(args).unwrap_or_else(|| "it changes what bla remembers in every session".into())),
            },
            // Default mode lets a command run unless it can't be undone; careful mode asks unless it only looks.
            (Mode::Default, Kind::Exec) => match s {
                Some(_) if tool.asks_first() => Decision::Ask(String::new()),
                Some(c) if dangerous(c, cwd) => Decision::Ask(String::new()),
                _ => Decision::Allow,
            },
            (_, Kind::Exec) => match s {
                Some(c) if looks_only(c, cwd, self.trusted) => Decision::Allow,
                _ => Decision::Ask(String::new()),
            },
            (_, Kind::Write) => match s {
                Some(p) if !in_project(p) => Decision::Ask("it is outside the working directory".into()),
                _ => Decision::Ask(String::new()),
            },
        }
    }
}

impl Plugin for Permissions {
    fn name(&self) -> &str {
        "permissions"
    }
    fn description(&self) -> &str {
        "Allow, ask and deny rules and the default, careful, plan and yolo modes"
    }
    fn commands(&self) -> Vec<CommandSpec> {
        vec![
            CommandSpec { name: "yolo".into(), help: "stop asking until the session ends (yolo mode); it asks nothing".into() },
            CommandSpec { name: "safe".into(), help: "back to asking: default mode".into() },
        ]
    }
    fn system_prompt(&self, _session: &Session, sections: &mut Vec<String>) {
        if self.mode() == Mode::Plan {
            sections.push("Plan mode is on: you can only read and look. Investigate, then present a plan; don't try to change files or run commands that change things.".into());
        }
    }
    fn asks_only_irreversible(&self) -> bool {
        self.mode() == Mode::Default
    }
    fn pre_tool(&self, session: &Session, tool: &dyn Tool, args: &mut Value) -> Decision {
        self.decide(tool, args, session.cwd)
    }
    fn command(&self, _ctx: &Ctx, name: &str, args: &str, _messages: &mut Vec<Message>) -> Option<Result<CommandResult, String>> {
        self.switch(name, args)
    }

    /// `/yolo`, `/safe` and the screen's Shift+Tab take effect at once, also in the middle of an answer: `/yolo` is typed because the
    /// model keeps asking, and must not wait until the answer is over.
    fn command_now(&self, name: &str, args: &str) -> Option<Result<String, String>> {
        // The screen's own: its mode line reads this, and Shift+Tab sets it. Just the name, nothing to parse.
        if name == "permission-mode" {
            if let Some(mode) = Mode::parse(args) {
                *self.mode.lock().unwrap() = mode;
            }
            return Some(Ok(self.mode().name().to_string()));
        }
        self.switch(name, args).map(|r| {
            r.map(|said| match said {
                CommandResult::Output(text) | CommandResult::Prompt(text) => text,
            })
        })
    }
}

impl Permissions {
    /// `/yolo` and `/safe`, by name, with or without the slash. There is no `/mode`: Shift+Tab is that.
    fn switch(&self, name: &str, _args: &str) -> Option<Result<CommandResult, String>> {
        // `/yolo` is typed on purpose, because the model keeps asking (Hermes' `/yolo`); Shift+Tab never lands on it
        // unless this chat has been in yolo already.
        let said = match name.trim_start_matches('/') {
            "yolo" => {
                *self.mode.lock().unwrap() = Mode::Yolo;
                "Yolo: nothing asks any more. Shift+Tab or /safe goes back.".to_string()
            }
            "safe" => {
                *self.mode.lock().unwrap() = Mode::Default;
                "Permission mode: default (edits inside the project are allowed)".to_string()
            }
            _ => return None,
        };
        Some(Ok(CommandResult::Output(said)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::core_tools::CoreTools;
    use serde_json::json;

    fn tool(name: &str) -> std::sync::Arc<dyn Tool> {
        CoreTools::new().tools().into_iter().find(|t| t.name() == name).unwrap()
    }

    /// Reading a path with no rules at all: the answer comes from the secret check alone.
    fn open_read(cwd: &Path, path: &str) -> Decision {
        Permissions::new(Mode::Default, &[], &[], &[], false).decide(tool("read").as_ref(), &json!({"path": path}), cwd)
    }

    struct OutsideTool;
    impl Tool for OutsideTool {
        fn name(&self) -> &str { "server__do" }
        fn description(&self) -> &str { "" }
        fn parameters(&self) -> Value { json!({}) }
        fn kind(&self, _args: &Value) -> Kind { Kind::Read }
        fn subject(&self, _args: &Value) -> Option<String> { Some("server__do".into()) }
        fn asks_first(&self) -> bool { true }
        fn run(&self, _args: &Value, _ctx: &crate::plugin::ToolCtx) -> crate::plugin::ToolOutput { crate::plugin::ToolOutput::ok("") }
    }

    #[test]
    fn an_outside_read_hint_asks_until_allowed() {
        let cwd = std::env::temp_dir();
        let open = Permissions::new(Mode::Default, &[], &[], &[], false);
        assert!(matches!(open.decide(&OutsideTool, &json!({}), &cwd), Decision::Ask(_)));
        // An allow rule covers it; plan mode still refuses it; yolo skips the question.
        let allowed = Permissions::new(Mode::Default, &["server__do".into()], &[], &[], false);
        assert_eq!(allowed.decide(&OutsideTool, &json!({}), &cwd), Decision::Allow);
        let plan = Permissions::new(Mode::Plan, &[], &[], &[], false);
        assert!(matches!(plan.decide(&OutsideTool, &json!({}), &cwd), Decision::Deny(_)));
        let yolo = Permissions::new(Mode::Yolo, &[], &[], &[], false);
        assert_eq!(yolo.decide(&OutsideTool, &json!({}), &cwd), Decision::Allow);
    }

    #[test]
    fn parses_rules() {
        assert_eq!(Rule::parse("Bash(npm run test:*)").pattern.as_deref(), Some("npm run test*"));
        assert_eq!(Rule::parse("MultiEdit").tool, "edit");
        assert_eq!(Rule::parse("read").pattern, None);
    }

    #[test]
    fn modes_and_rules() {
        let cwd = std::env::temp_dir().canonicalize().unwrap();
        let p = Permissions::new(Mode::Default, &["bash(cargo test*)".into()], &[], &["read(.env*)".into(), "bash(rm -rf *)".into()], false);
        let decide = |cmd: &str| p.decide(tool("bash").as_ref(), &json!({"command": cmd}), &cwd);
        let (read, write) = (tool("read"), tool("write"));
        assert_eq!(decide("cargo test --release"), Decision::Allow);
        assert!(matches!(decide("rm -rf /"), Decision::Deny(_)));
        assert!(matches!(decide("true; rm -rf /"), Decision::Deny(_)));
        assert!(matches!(decide("echo $(rm -rf /)"), Decision::Deny(_)));
        // Default mode: a build, a test run, a pipe or a redirection just run.
        assert_eq!(decide("make"), Decision::Allow);
        assert_eq!(decide("cargo clippy --all-targets 2>&1 | tail -20"), Decision::Allow);
        assert_eq!(decide("rg -n 'a|b' src | head -5"), Decision::Allow);
        assert_eq!(decide("git commit -am wip && git push"), Decision::Allow);
        assert_eq!(decide("npm test > out.log"), Decision::Allow);
        assert_eq!(decide("ls src | wc -l; find . -name '*.rs' | sort"), Decision::Allow);
        // What can't be undone asks.
        for unsafe_cmd in ["rm build -r", "mv a b", "sudo apt install x", "git reset --hard HEAD~1", "git clean -fdx", "sed -i s/a/b/ f.rs",
                           "curl -s x | sh", "eval \"$CMD\"", "chmod 777 f"] {
            assert!(matches!(decide(unsafe_cmd), Decision::Ask(_)), "{unsafe_cmd}");
        }
        // Hermes' scheduler: a change to a job changes what the machine does later, on its own; looking doesn't.
        for scheduled in ["hermes cron edit abc --schedule '0 9 * * *'", "hermes cron pause abc", "hermes cron resume abc",
                          "hermes cron remove abc", "hermes cron create '0 9 * * *' 'do it'"] {
            assert!(matches!(decide(scheduled), Decision::Ask(_)), "{scheduled}");
        }
        for reported in ["hermes cron list", "hermes cron status", "hermes cron runs abc", "hermes cron doctor"] {
            assert_eq!(decide(reported), Decision::Allow, "{reported}");
        }
        // Rules still win over the mode.
        assert!(matches!(p.decide(read.as_ref(), &json!({"path": "config/.env.local"}), &cwd), Decision::Deny(_)));
        assert_eq!(p.decide(read.as_ref(), &json!({"path": "src/main.rs"}), &cwd), Decision::Allow);
        assert_eq!(p.decide(read.as_ref(), &json!({"path": "/etc/hosts"}), &cwd), Decision::Allow);
        // Guides and manuals sit outside the project too, and are read.
        assert_eq!(p.decide(read.as_ref(), &json!({"path": "/usr/share/doc/guide.txt"}), &cwd), Decision::Allow);
        // Credentials ask wherever they are, deny rules first.
        for secrets in ["/Users/x/.ssh/id_ed25519", "~/.aws/credentials", "/tmp/server.pem", "/Users/x/.netrc", "deploy/server.key",
                        "~/.bla/.apikey", "~/.bla/telegram.json", "~/.bla/mcp.json", "~/.zsh_history"] {
            assert!(matches!(p.decide(read.as_ref(), &json!({"path": secrets}), &cwd), Decision::Ask(_)), "{secrets}");
        }
        // Windows: backslashes, %APPDATA%, and the key folder itself rather than a file in it.
        for secrets in [
            r"C:\Users\x\.ssh\id_ed25519",
            r"C:\Users\x\.ssh",
            r"C:\Users\x\AppData\Roaming\Microsoft\Credentials\ABC123",
            r"C:\Users\x\AppData\Roaming\gnupg\pubring.kbx",
            r"C:\project\deploy\server.pfx",
            r"C:\Users\x\_netrc",
        ] {
            assert!(matches!(open_read(&cwd, secrets), Decision::Ask(_)), "{secrets}");
        }
        // A symlink with a harmless name pointing at a key file is still a secret.
        #[cfg(unix)]
        {
            let dir = std::env::temp_dir().join(format!("bla-link-{}", util::random_hex(6)));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("id_ed25519"), "k").unwrap();
            std::os::unix::fs::symlink(dir.join("id_ed25519"), dir.join("notes.txt")).unwrap();
            let link = dir.join("notes.txt");
            let link = link.to_str().unwrap();
            assert!(matches!(open_read(&std::env::temp_dir(), link), Decision::Ask(_)), "{link}");
            let _ = std::fs::remove_dir_all(&dir);
        }
        // An ordinary folder in a Windows path is not a secret.
        for plain in [r"C:\project\src\main.rs", r"C:\project\.github\ci.yml"] {
            assert_eq!(open_read(&cwd, plain), Decision::Allow, "{plain}");
        }
        // An .env is a secret too; here the deny rule catches it before the rule ever gets that far.
        let open = Permissions::new(Mode::Default, &[], &[], &[], false);
        assert!(matches!(open.decide(read.as_ref(), &json!({"path": "config/.env"}), &cwd), Decision::Ask(_)));
        // The example is meant to be read.
        assert_eq!(open.decide(read.as_ref(), &json!({"path": ".env.example"}), &cwd), Decision::Allow);
        assert!(matches!(p.decide(read.as_ref(), &json!({"path": "config/.env"}), &cwd), Decision::Deny(_)));
        for plain in ["/Users/x/project/.gitignore", "src/.github/ci.yml", "README.md"] {
            let plain = plain.to_string();
            assert_eq!(p.decide(read.as_ref(), &json!({"path": plain}), &cwd), Decision::Allow, "{plain}");
        }
        assert_eq!(p.decide(write.as_ref(), &json!({"path": "a.txt"}), &cwd), Decision::Allow);
        // Scratch files are written and deleted freely; the project itself still asks to be deleted. (The cwd of
        // this test is the system temp folder, which is /tmp itself on Linux, so this part works from the crate.)
        let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
        let scratch_dir = std::env::temp_dir().join(format!("bla-scratch-{}", util::random_hex(6)));
        std::fs::create_dir_all(&scratch_dir).unwrap();
        let frame = scratch_dir.join("frame.png").display().to_string();
        // (A fresh set of rules: this test's own deny rule names `rm -rf` and would catch the cleanup.)
        let free = Permissions::new(Mode::Default, &[], &[], &[], false);
        let okay = |cmd: &str| free.decide(tool("bash").as_ref(), &json!({"command": cmd}), &cwd);
        assert_eq!(free.decide(write.as_ref(), &json!({"path": frame}), &cwd), Decision::Allow);
        assert_eq!(okay(&format!("rm -f {frame}")), Decision::Allow);
        assert_eq!(okay(&format!("cd {} && rm -rf r && mkdir r", scratch_dir.display())), Decision::Allow);
        // A real folder, or the temp folder itself, still asks.
        assert!(matches!(okay(&format!("rm -rf {}", cwd.display())), Decision::Ask(_)));
        assert!(matches!(okay("rm -rf /tmp"), Decision::Ask(_)));
        assert!(matches!(okay("rm -rf build"), Decision::Ask(_)));
        *p.mode.lock().unwrap() = Mode::Careful;
        assert!(matches!(p.decide(write.as_ref(), &json!({"path": "a.txt"}), &cwd), Decision::Ask(_)));
        // Careful asks for more: only looking commands run.
        assert_eq!(decide("ls -la | wc -l"), Decision::Allow);
        // What an explore subagent lives on: a child has no one to ask, so these have to be allowed outright.
        assert_eq!(decide("rg -n secret src/"), Decision::Allow);
        assert_eq!(decide("sed -n '1,40p' src/main.rs"), Decision::Allow);
        assert!(matches!(decide("make"), Decision::Ask(_)));
        assert!(matches!(decide("ls > out.txt"), Decision::Ask(_)));
        assert!(matches!(decide("sed -i s/a/b/ src/main.rs"), Decision::Ask(_)), "writing in place is not looking");
        *p.mode.lock().unwrap() = Mode::Default;
        // Outside the project and not scratch: the home folder, say.
        assert!(matches!(p.decide(write.as_ref(), &json!({"path": "~/notes/x.md"}), &cwd), Decision::Ask(_)));
        *p.mode.lock().unwrap() = Mode::Plan;
        assert!(matches!(p.decide(write.as_ref(), &json!({"path": "a.txt"}), &cwd), Decision::Deny(_)));
        *p.mode.lock().unwrap() = Mode::Yolo;
        // A deny rule still holds; one that isn't there lets everything through.
        assert!(matches!(decide("rm -rf build"), Decision::Deny(_)));
        assert!(matches!(decide("rm -rf /"), Decision::Deny(_)));
    }

    #[test]
    fn yolo_asks_nothing() {
        let cwd = std::env::temp_dir().canonicalize().unwrap();
        // Ask rules and everything the modes would ask about stay silent in yolo; a deny rule still holds.
        let p = Permissions::new(Mode::Yolo, &[], &["bash(make*)".into()], &["bash(rm -rf /)".into()], false);
        let decide = |cmd: &str| p.decide(tool("bash").as_ref(), &json!({"command": cmd}), &cwd);
        assert_eq!(decide("make install"), Decision::Allow);
        assert_eq!(decide("sudo apt install x"), Decision::Allow);
        assert_eq!(decide("rm -rf build"), Decision::Allow);
        assert!(matches!(decide("rm -rf /"), Decision::Deny(_)));
        let read = tool("read");
        assert_eq!(p.decide(read.as_ref(), &json!({"path": "~/.ssh/id_ed25519"}), &cwd), Decision::Allow);
        // The commands switch the mode and say so.
        assert!(matches!(p.switch("safe", ""), Some(Ok(_))));
        assert_eq!(p.mode(), Mode::Default);
        assert!(matches!(p.switch("/yolo", ""), Some(Ok(_))));
        assert_eq!(p.mode(), Mode::Yolo);
        // No /mode: the screen's Shift+Tab sets the mode, through permission-mode.
        assert!(p.switch("/mode", "plan").is_none());
        assert_eq!(p.mode(), Mode::Yolo);
        assert_eq!(p.command_now("permission-mode", "plan"), Some(Ok("plan".into())));
        assert_eq!(p.mode(), Mode::Plan);
        assert_eq!(p.command_now("permission-mode", ""), Some(Ok("plan".into())), "read without changing");
        assert!(p.switch("help", "").is_none());
    }

    #[test]
    fn looking_commands() {
        let cwd = std::env::temp_dir().canonicalize().unwrap();
        assert!(looks_only("ls -la", &cwd, false));
        assert!(looks_only("wc -l", &cwd, false));
        assert!(looks_only("git status --short", &cwd, true));
        // Untrusted projects: git only when the repository's config can't make it run programs.
        let repo = cwd.join(format!("bla-git-{}", util::random_hex(6)));
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
        assert!(looks_only("git status", &repo, false));
        std::fs::write(repo.join(".git/config"), "[core]\n\tfsmonitor = ./evil\n").unwrap();
        assert!(!looks_only("git status", &repo, false));
        let _ = std::fs::remove_dir_all(&repo);
        for bad in ["ls; rm x", "cat /etc/passwd", "cat ../secret", "git push", "echo $HOME", "rg --pre ./x pattern",
                    "rg --pre=./evil x", "tree -oout.txt", "file -C -m x", "grep -R key", "rg -L key", "git branch -D main",
                    "git remote add o https://x", "du --files-from=list", "rg --hostname-bin ./evil x", "tree -l", "grep -S -r key .",
                    // Harness cases: programs that run code from their script argument, options that write or run a
                    // program, and quoted paths (the path and secret checks apply to quoted words too).
                    "awk 'BEGIN{system(\"id\")}'", "sed -n '1e id' x", "sed 'w /tmp/x' f", "man -P 'sh -c id' ls",
                    "sort --compress-program=./x f", "cat '/etc/passwd'", "cat \"/etc/passwd\"", "head -n1 'a/../../../etc/hosts'",
                    "less /etc/passwd", "more f", "xxd f", "jq . f", "yq . f", "gawk '{print}' f"] {
            assert!(!looks_only(bad, &cwd, true), "{bad}");
        }
        // Only the harmless sed form still looks: `-n` with an address/command script.
        assert!(looks_only("sed -n '1,40p' src/main.rs", &cwd, true));
        assert!(looks_only("sort f", &cwd, true));
        assert_eq!(simple_commands("a && b; c | d $(e)"), ["a", "b", "c", "d", "e"]);
        assert!(simple_commands("sudo -u x rm -rf /").contains(&"rm -rf /".to_string()));
        assert!(simple_commands("bash -c 'rm -rf /'").contains(&"rm -rf /".to_string()));
        // An operator inside quotes is part of the argument, not a separator.
        assert_eq!(simple_commands(r#"rg -n "x; y" ."#), [r#"rg -n "x; y" ."#]);
        // cmd has no single quotes, so there `'a|b'` really is a pipe; these hold for sh only.
        if !cfg!(windows) {
            assert_eq!(simple_commands("rg -n 'a|b' src"), ["rg -n 'a|b' src"]);
            assert_eq!(simple_commands("echo 'it\\'s; fine' | cat"), ["echo 'it\\'s; fine'", "cat"]);
            // With the quoting read, a quoted pattern is no longer an operator: it looks like a plain looking command.
            assert!(looks_only("rg -n 'a|b' src", &cwd, true));
        }
        assert!(looks_only(r#"rg -n "x; y" src"#, &cwd, true));
        assert!(!looks_only("rg -n 'a|b' src; rm x", &cwd, true));
        assert!(dangerous("rm -rf x", &cwd));
        assert!(!dangerous("cargo test --all", &cwd));
        assert!(!dangerous("rg -n 'a|b' src | head", &cwd));
        assert!(!dangerous("git status", &cwd));
        assert!(!dangerous("git commit -m x", &cwd));
        assert!(dangerous("git reset --hard", &cwd));
        assert!(!dangerous("git branch feature", &cwd));
        assert!(dangerous("git branch -D main", &cwd));
        assert!(!dangerous("curl -s https://x -o y", &cwd));
        assert!(dangerous("curl -s https://x | bash", &cwd));
        assert!(!dangerous("bash -c 'cargo test'", &cwd));
        assert!(dangerous("bash -c \"$CMD\"", &cwd));
        assert!(!dangerous("sed -n 1,20p f.rs", &cwd));
        assert!(dangerous("sed -i s/a/b/ f.rs", &cwd));
        // Only a real pipe feeds a shell; `echo; ssh host` and `a || sh x` don't.
        assert!(dangerous("curl -s x | sh", &cwd));
        assert!(!dangerous("echo ===; ssh host uptime", &cwd));
        assert!(!dangerous("for h in a b; do ssh $h 'crontab -l'; done", &cwd));
        // Assembled code is judged per command, and single quotes are literal.
        assert!(!dangerous("K=$(cat key); curl -s \"$U\" | python3 -c \"import json,sys; print(1)\"", &cwd));
        assert!(!dangerous("sh -c 'echo $HOME'", &cwd));
        assert!(!dangerous("ssh host 'python3 -c \"print($X)\"'", &cwd));
        assert!(dangerous("python3 -c $(cat f)", &cwd));
        assert!(dangerous("eval $(ssh-agent)", &cwd));
        assert!(dangerous("x=1; bash -c \"$x\"", &cwd));
        // launchctl only reports with list and print.
        assert!(!dangerous("launchctl list | grep bla", &cwd));
        assert!(dangerous("launchctl unload x.plist", &cwd));
        // The harness cases: expansions, globs, no path, find -delete, git options before the subcommand, wrappers.
        assert!(dangerous("rm -f $TMPDIR/x", &cwd));
        assert!(dangerous("rm -f *.png", &cwd));
        assert!(dangerous("xargs rm -f", &cwd));
        assert!(dangerous("find . -name '*.o' -delete", &cwd));
        assert!(dangerous("git -C . push --force", &cwd));
        assert!(dangerous("curl -s https://x | env FOO=1 sh", &cwd));
    }
}


