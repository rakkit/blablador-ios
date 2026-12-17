//! Small helpers shared by the core and the plugins: paths, globs, truncation, time and running programs.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{IsTerminal, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Variables a child process never sees: the API key and the Telegram bot tokens stay with bla. The bridge itself
/// removes them again where it runs, so its own agent still reaches the bot.
pub const SECRET_ENV: &[&str] = &["BLABLADOR_API_KEY", "BLA_TELEGRAM_TOKEN", "BLA_TELEGRAM_NEW_TOKEN"];

/// Who this process *is*, which nothing it starts may inherit by accident.
///
/// An agent is handed its identity in the environment, and identity decides which conversation a bla process
/// writes into. Left in place for a shell command, `bla` run from a tool call adopts the parent's session and
/// appends to its transcript — and a compaction inside that nested run rewrites the parent's history. A
/// spawner that means to pass identity on sets it explicitly on the child's own command (see `child.rs`); it
/// must never arrive by inheritance.
pub const IDENTITY_ENV: &[&str] = &[
    "BLA_AGENT",
    "BLA_ROOT",
    "BLA_SWARM_BOARD",
    "BLA_SWARM_MEMBER",
    // A team's: its folder, the planner's role and secret, and the project whose settings its agents keep. A command an
    // agent runs — a test suite, a build, a `bla` of its own — is none of those.
    "BLA_TEAM_DIR",
    "BLA_TEAM_ROLE",
    "BLA_TEAM_KEY",
    "BLA_PROJECT",
    // An agent type's limits belong to the agent, not to whatever it runs.
    "BLA_AGENT_PROFILE",
    "BLA_AGENT_TOOLS",
    "BLA_AGENT_DISALLOWED",
];

/// Takes the key and this process's identity off a command that is not one of our own agents.
pub fn strip_identity(command: &mut std::process::Command) {
    for name in SECRET_ENV.iter().chain(IDENTITY_ENV) {
        command.env_remove(name);
    }
}

pub fn home() -> PathBuf {
    directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
}

/// `~/.bla`, or `BLA_HOME`: settings, sessions, skills, memory and plugins.
pub fn bla_home() -> PathBuf {
    #[cfg(test)]
    return test_home();
    #[cfg(not(test))]
    std::env::var_os("BLA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".bla"))
}

/// One home for the whole test run: tests run in parallel, so they must not change the environment.
#[cfg(test)]
pub fn test_home() -> PathBuf {
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    HOME.get_or_init(|| std::env::temp_dir().join(format!("bla-test-home-{}", random_hex(8)))).clone()
}

/// A path the model gave, relative to the working directory, with `~` expanded and `.`/`..` folded.
pub fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = path.trim();
    let joined = if let Some(rest) = path.strip_prefix("~/") {
        home().join(rest)
    } else if path == "~" {
        home()
    } else if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        cwd.join(path)
    };
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The path with symlinks resolved as far as it exists, so a link can't lead out of the workspace unseen.
pub fn real_path(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut real = existing.canonicalize().unwrap_or(existing);
    for name in rest.into_iter().rev() {
        real.push(name);
    }
    real
}

/// Whether `path` is inside `root` once symlinks are resolved.
pub fn inside(root: &Path, path: &Path) -> bool {
    real_path(path).starts_with(real_path(root))
}

/// The path as the user thinks of it: relative to the working directory when inside it.
pub fn display_path(cwd: &Path, path: &Path) -> String {
    match path.strip_prefix(cwd) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.display().to_string(),
        Ok(_) => ".".into(),
        Err(_) => path.display().to_string(),
    }
}

/// Glob match. `*` and `?` stay within one path segment when `paths` is set, `**` crosses them;
/// without `paths` (commands) `*` matches anything.
pub fn glob_match(pattern: &str, text: &str, paths: bool) -> bool {
    let (p, t) = (pattern.as_bytes(), clip(text, 64 * 1024).as_bytes());
    // memo[i * (t.len() + 1) + j]: does p[i..] match t[j..]? Keeps it O(pattern × text).
    let mut memo = vec![None; (p.len() + 1) * (t.len() + 1)];
    fn go(p: &[u8], t: &[u8], i: usize, j: usize, paths: bool, memo: &mut Vec<Option<bool>>) -> bool {
        let key = i * (t.len() + 1) + j;
        if let Some(known) = memo[key] {
            return known;
        }
        let result = if i == p.len() {
            j == t.len()
        } else if p[i] == b'*' {
            let deep = !paths || p.get(i + 1) == Some(&b'*');
            let mut next = i + 1;
            while next < p.len() && p[next] == b'*' {
                next += 1;
            }
            // `**/` also matches no folder at all.
            (deep && paths && p.get(next) == Some(&b'/') && go(p, t, next + 1, j, paths, memo))
                || (j..=t.len()).take_while(|&k| deep || k == j || t[k - 1] != b'/').any(|k| go(p, t, next, k, paths, memo))
        } else if j < t.len() && (p[i] == t[j] || (p[i] == b'?' && !(paths && t[j] == b'/'))) {
            go(p, t, i + 1, j + 1, paths, memo)
        } else {
            false
        };
        memo[key] = Some(result);
        result
    }
    go(p, t, 0, 0, paths, &mut memo)
}

/// Keeps the end of long output (where errors are), at most `max_lines` and `max_bytes`.
pub fn truncate_tail(text: &str, max_lines: usize, max_bytes: usize) -> (String, bool) {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept = Vec::new();
    let mut bytes = 0;
    for line in lines.iter().rev() {
        if kept.len() == max_lines || bytes + line.len() + 1 > max_bytes {
            break;
        }
        bytes += line.len() + 1;
        kept.push(*line);
    }
    let cut = kept.len() < lines.len();
    kept.reverse();
    (kept.join("\n"), cut)
}

/// Cuts `text` to at most `max` bytes on a character boundary.
pub fn clip(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub fn random_hex(len: usize) -> String {
    let mut out = String::new();
    while out.len() < len {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out.truncate(len);
    out
}

/// (year, month, day, hour, minute, second) in UTC.
pub fn utc_now() -> (i64, u32, u32, u32, u32, u32) {
    civil(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
}

/// The same, for any moment: seconds since the epoch to a calendar date in UTC.
pub fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, (rem / 3600) as u32, (rem % 3600 / 60) as u32, (rem % 60) as u32)
}

/// 42358 -> "42,358".
pub fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 19_800_000 -> "19.8m", 100_000 -> "100k": for a figure where the exact digits are noise. A round
/// number keeps no decimal point, because "100.0k" reads as a measurement rather than a choice.
pub fn short(n: u64) -> String {
    let scaled = |value: f64, suffix: &str| {
        if (value - value.round()).abs() < 0.05 { format!("{}{suffix}", value.round()) } else { format!("{value:.1}{suffix}") }
    };
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => scaled(n as f64 / 1_000.0, "k"),
        1_000_000..=999_999_999 => scaled(n as f64 / 1_000_000.0, "m"),
        _ => scaled(n as f64 / 1_000_000_000.0, "b"),
    }
}

pub fn today() -> String {
    let (y, m, d, ..) = utc_now();
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn timestamp() -> String {
    let (y, mo, d, h, mi, s) = utc_now();
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// The shell for `bash` tool calls and hooks.
pub fn shell() -> (String, &'static str) {
    if cfg!(windows) {
        ("cmd".into(), "/C")
    } else if Path::new("/bin/bash").exists() {
        ("/bin/bash".into(), "-c")
    } else {
        ("/bin/sh".into(), "-c")
    }
}

pub struct Finished {
    /// None when killed: timed out or cancelled.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

/// Runs a program with `input` on stdin, without the API key in its environment, until it ends,
/// `timeout` passes or `cancel` is set.
pub fn run(mut command: Command, input: &[u8], timeout: Duration, cancel: &AtomicBool) -> std::io::Result<Finished> {
    for name in SECRET_ENV.iter().chain(IDENTITY_ENV) {
        command.env_remove(name);
    }
    // No pager and no password prompt: either would open /dev/tty and draw over bla's screen, then wait for a key
    // nobody can send. A command that needs a password fails and says so instead.
    command.env("PAGER", "cat").env("GIT_PAGER", "cat").env("GIT_TERMINAL_PROMPT", "0").env("SYSTEMD_PAGER", "");
    // Its own process group, so a timeout or Ctrl-C stops what it started in the background too.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take();
    let input = input.to_vec();
    std::thread::spawn(move || {
        if let Some(stdin) = stdin.as_mut() {
            let _ = stdin.write_all(&input);
        }
    });
    // The readers collect as they go: a background grandchild may hold the pipes open long after the shell ends.
    fn collect(pipe: Option<impl Read + Send + 'static>) -> (std::sync::Arc<std::sync::Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>) {
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (done, finished) = std::sync::mpsc::channel();
        let shared = buf.clone();
        std::thread::spawn(move || {
            if let Some(mut pipe) = pipe {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = pipe.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    shared.lock().unwrap().extend_from_slice(&chunk[..n]);
                }
            }
            let _ = done.send(());
        });
        (buf, finished)
    }
    let (out, out_done) = collect(child.stdout.take());
    let (err, err_done) = collect(child.stderr.take());
    let start = Instant::now();
    let mut timed_out = false;
    let pid = child.id();
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break status.code();
        }
        timed_out = start.elapsed() > timeout;
        if timed_out || cancel.load(Ordering::Relaxed) {
            kill_group(pid);
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let grace = Duration::from_millis(if code.is_some() { 500 } else { 100 });
    let _ = out_done.recv_timeout(grace);
    let _ = err_done.recv_timeout(grace);
    let stdout = std::mem::take(&mut *out.lock().unwrap());
    let stderr = std::mem::take(&mut *err.lock().unwrap());
    Ok(Finished { code, stdout, stderr, timed_out })
}

/// Stops a whole process group (Unix); without `unsafe`, through kill(1). Windows has no process groups, so
/// `taskkill /T` walks the tree of children instead: a stopped job must not leave what it started running.
/// Asks a process group to end (SIGTERM), so a program that handles it can tidy up first. On Windows there is no
/// such request between processes, so it is ended.
pub fn term_group(pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-s", "TERM", "--", &format!("-{pid}")]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    #[cfg(not(unix))]
    kill_group(pid);
}

pub fn kill_group(pid: u32) {
    #[cfg(unix)]
    {
        // `--` matters: without it, procps kill (Ubuntu 22.04) misreads `-<pgid>` and kills its own group.
        let _ = Command::new("kill").args(["-s", "KILL", "--", &format!("-{pid}")]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

/// The program to start for a subagent or a swarm member.
///
/// `current_exe` is not enough. It answers a deleted path while the running image lives on, which is what happens
/// after an upgrade: the old file is unlinked, this process keeps running from it, and every child started from it
/// fails with ENOENT. macOS makes it worse, because the live path carries a ` (deleted)` suffix. So each candidate is
/// checked for being a file that still exists, and the PATH `bla` is the last resort.
pub fn own_exe() -> Option<PathBuf> {
    pick_exe(std::env::current_exe().ok(), std::env::args_os().next().map(PathBuf::from), &which("bla"))
}

/// The first candidate that is a file that still exists. Split from `own_exe` so a test can drive it without
/// reaching into this process.
fn pick_exe(current: Option<PathBuf>, arg0: Option<PathBuf>, on_path: &[PathBuf]) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(exe) = current {
        // macOS spells the unlinked file's live path this way; the plain name beside it is tried next.
        let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        candidates.push(exe.clone());
        if let Some(stem) = name.strip_suffix(" (deleted)") {
            candidates.push(exe.with_file_name(stem));
        }
    }
    // A program named with no directory in it is found on PATH, not here.
    if let Some(arg0) = arg0.filter(|a| a.components().count() > 1) {
        candidates.push(arg0);
    }
    candidates.extend(on_path.iter().cloned());
    candidates.into_iter().find(|p| p.is_file())
}

/// The `bla` programs named on PATH, in the order PATH has them.
fn which(name: &str) -> Vec<PathBuf> {
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT".into()).split(';').map(|e| e.to_lowercase()).collect()
    } else {
        vec![String::new()]
    };
    let Some(path) = std::env::var_os("PATH") else { return Vec::new() };
    let mut found = Vec::new();
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                found.push(candidate);
                break;
            }
        }
    }
    found
}

/// Opens `url` in the user's browser. Best effort, and never fatal: a machine with no browser, a headless server or
/// a locked-down session must still be able to paste a key, so the caller prints the address either way.
/// Windows goes through ShellExecute via `start`, which needs `cmd /C` to exist as a built-in.
pub fn open_url(url: &str) -> bool {
    let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("open", &[])
    } else if cfg!(windows) {
        ("cmd", &["/C", "start", ""])
    } else {
        ("xdg-open", &[])
    };
    let mut command = Command::new(program);
    command.args(args).arg(url);
    // The browser has no use for the key, and it must not leak into a page's process.
    for name in SECRET_ENV.iter().chain(IDENTITY_ENV) {
        command.env_remove(name);
    }
    command
        // A browser can print warnings of its own; they are not bla's to show.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// ANSI styling, off when the stream isn't a terminal or NO_COLOR is set.
pub struct Style {
    pub on: bool,
}

impl Style {
    pub fn stderr() -> Style {
        Style { on: std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none() }
    }

    pub fn stdout() -> Style {
        Style { on: std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() }
    }

    fn wrap(&self, code: &str, text: &str) -> String {
        if self.on {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn dim(&self, text: &str) -> String {
        self.wrap("2", text)
    }
    pub fn bold(&self, text: &str) -> String {
        self.wrap("1", text)
    }
    pub fn red(&self, text: &str) -> String {
        self.wrap("31", text)
    }
    pub fn green(&self, text: &str) -> String {
        self.wrap("32", text)
    }
    pub fn yellow(&self, text: &str) -> String {
        self.wrap("33", text)
    }
    pub fn cyan(&self, text: &str) -> String {
        self.wrap("36", text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob_match("src/*.rs", "src/main.rs", true));
        assert!(!glob_match("src/*.rs", "src/a/main.rs", true));
        assert!(glob_match("src/**/*.rs", "src/a/b/main.rs", true));
        assert!(glob_match("src/**/*.rs", "src/main.rs", true));
        assert!(glob_match("**", "a/b/c", true));
        assert!(glob_match(".env*", ".env.local", true));
        assert!(glob_match("git *", "git status --short", false));
        assert!(!glob_match("git *", "gitk", false));
        assert!(glob_match("rm -rf *", "rm -rf /tmp/x", false));
        assert!(glob_match("a?c", "abc", true));
        assert!(glob_match("*.rs", "main.rs", true));
        assert!(!glob_match("*.rs", "src/main.rs", true));
        assert!(glob_match("src/**", "src/a/b", true));
        assert!(glob_match("npm run test*", "npm run test:unit", false));
    }

    #[test]
    fn resolves_paths() {
        let cwd = Path::new("/work/project");
        assert_eq!(resolve(cwd, "src/../README.md"), PathBuf::from("/work/project/README.md"));
        assert_eq!(resolve(cwd, "../other"), PathBuf::from("/work/other"));
        assert_eq!(resolve(cwd, "/etc/hosts"), PathBuf::from("/etc/hosts"));
        assert_eq!(display_path(cwd, Path::new("/work/project/a/b")), "a/b");
    }

    /// After an upgrade the running image answers a path that no longer exists; a child started from it fails with
    /// ENOENT, which is what broke every subagent and swarm worker of a long-lived session.
    #[test]
    fn skips_an_exe_that_was_replaced() {
        let dir = std::env::temp_dir().join(format!("bla-exe-{}", random_hex(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let gone = dir.join("bla");
        let there = dir.join("bla-new");
        std::fs::write(&there, "x").unwrap();
        // current_exe points at the deleted file; the one that exists wins.
        assert_eq!(pick_exe(Some(gone.clone()), None, std::slice::from_ref(&there)), Some(there.clone()));
        // Nothing of ours exists, and nothing is on PATH either: the caller has to say so instead of failing later.
        assert_eq!(pick_exe(Some(gone.clone()), None, &[]), None);
        // macOS spells the live path this way; the plain name beside it is tried next.
        std::fs::write(&gone, "y").unwrap();
        assert_eq!(pick_exe(Some(dir.join("bla (deleted)")), None, &[]), Some(gone.clone()));
        std::fs::remove_file(&gone).unwrap();
        // A bare `bla` in argv[0] is a PATH lookup, not a file here.
        assert_eq!(pick_exe(None, Some(PathBuf::from("bla")), std::slice::from_ref(&there)), Some(there.clone()));
        // An argv[0] with a directory in it is a real candidate.
        assert_eq!(pick_exe(None, Some(there.clone()), &[]), Some(there.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncates_from_the_end() {
        let text = (1..=10).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        let (kept, cut) = truncate_tail(&text, 3, 1000);
        assert_eq!(kept, "8\n9\n10");
        assert!(cut);
        assert_eq!(clip("héllo", 2), "h");
    }

    #[test]
    fn dates() {
        let (y, m, d, ..) = utc_now();
        assert!(y >= 2024 && (1..=12).contains(&m) && (1..=31).contains(&d));
        assert_eq!(random_hex(20).len(), 20);
    }
}

/// Whether this process speaks JSON lines (`bla --json`): how the Mac and desktop apps run it, one process per message.
static JSON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_json(on: bool) {
    JSON.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn json() -> bool {
    JSON.load(std::sync::atomic::Ordering::Relaxed)
}
