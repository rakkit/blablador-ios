//! Lean 4 tools: compile code against Mathlib, look at a file's errors, try several tactics at one line, search
//! Mathlib, print a theorem's axioms, and install Lean and Mathlib where the user says. Tools only: the steps of a
//! proof are the `/proof` recipe's, and a model may as well use other Lean tools (an MCP server such as lean-lsp-mcp,
//! or `lake env lean` through bash). The tools are named and shaped after lean-lsp-mcp's, the Lean server Claude Code
//! and Codex users run, so a model that knows those knows these.
//!
//! Lean and Mathlib live where they always did, so an install from before keeps working: `BLA_PROOF_HOME`, else the
//! folder the user chose (`BLA_HOME/proof.json`), else `BLA_HOME/proof`; a Mathlib project of the user's own
//! (`BLA_PROOF_BASE`, or one chosen with `lean_setup`) is used read only.

use crate::plugin::{CommandResult, CommandSpec, Ctx, Kind, Plugin, Tool, ToolCtx, ToolOutput};
use crate::util;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The axioms Lean's own library rests on. Anything else (`sorryAx`, what `native_decide` adds, an
/// axiom of the file's own) is reported as not standard.
const STANDARD_AXIOMS: &[&str] = &["propext", "Quot.sound", "Classical.choice"];
const DEFAULT_HEADER: &str = "import Mathlib";

/// Where Lean's Mathlib project is: `BLA_PROOF_HOME`, else the folder the user chose with `lean_setup`, else
/// `BLA_HOME/proof` (the place the apps have always used).
pub fn root() -> PathBuf {
    if let Some(home) = std::env::var_os("BLA_PROOF_HOME") {
        return PathBuf::from(home);
    }
    // Only a folder bla made: one recorded before installs went into a `bla-proof` of their own may be the user's.
    chosen("home").filter(|h| h.join(OWN_MARK).is_file()).unwrap_or_else(default_root)
}

/// The place used before a folder could be chosen; also where proof projects from before this design were kept.
pub fn default_root() -> PathBuf {
    std::env::var_os("BLA_PROOF_HOME").map(PathBuf::from).unwrap_or_else(|| util::bla_home().join("proof"))
}

/// What the user chose with `lean_setup`, kept in `BLA_HOME/proof.json`: `home` (installed there) or `base` (a
/// Mathlib project of theirs, used read only).
fn chosen(key: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(util::bla_home().join("proof.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v[key].as_str().filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// What marks a folder as bla's own Lean install, so it can be filled and its `base/` replaced.
const OWN_MARK: &str = ".bla-proof";

/// The folders bla has made for an install, one a line. The mark alone proves nothing: a cloned repository can carry
/// a file of that name, and setup deletes a `base/` in a folder it takes for its own.
fn made_list() -> PathBuf {
    util::bla_home().join("proof-folders")
}

fn is_ours(home: &Path) -> bool {
    let real = util::real_path(home);
    home.join(OWN_MARK).is_file() && std::fs::read_to_string(made_list()).unwrap_or_default().lines().any(|l| Path::new(l) == real)
}

/// Where an install into `dir` goes: `dir` itself when it is a folder bla made, else `bla-proof` inside it.
fn install_target(dir: &Path) -> PathBuf {
    if is_ours(dir) { dir.to_path_buf() } else { dir.join("bla-proof") }
}

/// The folder bla installs into when the user names one: `bla-proof` inside it, never the folder itself. Setup writes
/// `base/`, `scratch/` and `setup.log`, and replaces a `base/` that is not finished, so writing them straight into
/// "~/Developer" would have deleted the user's own `base`. A `bla-proof` that is there already is used only if bla
/// made it.
fn own_folder_in(dir: &Path) -> Result<PathBuf, String> {
    let home = install_target(dir);
    let ours = is_ours(&home);
    let empty = std::fs::read_dir(&home).map(|mut d| d.next().is_none()).unwrap_or(true);
    if !ours && !empty {
        return Err(format!("{} is there already and bla did not make it, so nothing is written into it. Choose another folder.", home.display()));
    }
    std::fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    std::fs::write(home.join(OWN_MARK), "Made by bla's lean_setup: Lean's Mathlib project.\n").map_err(|e| format!("{}: {e}", home.display()))?;
    if !ours {
        use std::io::Write;
        let _ = std::fs::create_dir_all(util::bla_home());
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(made_list())
            .and_then(|mut f| f.write_all(format!("{}\n", util::real_path(&home).display()).as_bytes()))
            .map_err(|e| format!("could not remember {}: {e}", home.display()))?;
    }
    Ok(home)
}

fn choose(key: &str, path: &Path) -> Result<(), String> {
    let _ = std::fs::create_dir_all(util::bla_home());
    let file = util::bla_home().join("proof.json");
    let mut v: Value = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    v[key] = json!(path.to_string_lossy());
    std::fs::write(&file, v.to_string()).map_err(|e| format!("could not remember it: {e}"))
}

/// The Lean project code is compiled in: `lake env lean` runs with this as its working directory, so this is what
/// decides that `import Mathlib` resolves. A Mathlib project of the user's own is only ever read: bla does not create
/// it, fill its cache, or remove it, all of which it does to one of its own.
pub fn base_dir() -> PathBuf {
    own_base().unwrap_or_else(|| root().join("base"))
}

/// A Mathlib project of the user's own, if they named one.
fn own_base() -> Option<PathBuf> {
    std::env::var_os("BLA_PROOF_BASE").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()).or_else(|| chosen("base"))
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// A program from PATH, else from the places its installer puts it.
fn which(name: &str) -> Option<PathBuf> {
    let file = exe(name);
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let home = util::home();
    dirs.extend([home.join(".elan/bin"), home.join(".local/bin"), home.join(".cargo/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

fn lake() -> Option<PathBuf> {
    which("lake")
}

fn mathlib_src() -> PathBuf {
    base_dir().join(".lake/packages/mathlib/Mathlib")
}

/// Mathlib is usable when its sources are there and the cache has put its compiled files next to them.
fn mathlib_ready() -> bool {
    mathlib_src().is_dir() && base_dir().join(".lake/packages/mathlib/.lake/build/lib").is_dir()
}

#[cfg(test)]
fn ready() -> bool {
    lake().is_some() && mathlib_ready()
}

/// What to say when Lean or Mathlib is missing, in the words of where bla runs: the apps type `/lean setup`; in the
/// terminal the model asks the user where, then calls `lean_setup`.
fn missing(what: &str) -> String {
    if util::json() {
        format!("{what} isn't installed: /lean setup installs it.")
    } else {
        format!("{what} isn't installed: ask the user where it should go, then call lean_setup with action install and that folder.")
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Setup: what is missing, how it would be installed, and doing it when the user says so.

#[derive(Clone, Debug, PartialEq)]
struct Step {
    what: &'static str,
    how: String,
}

/// The install plan for this machine, empty when everything is there.
fn plan() -> Vec<Step> {
    let mut steps = Vec::new();
    if lake().is_none() {
        let how = if cfg!(windows) {
            "elan's installer (elan-init.ps1 from github.com/leanprover/elan) in PowerShell".to_string()
        } else if which("brew").is_some() {
            "brew install elan-init".to_string()
        } else {
            "elan's installer: curl https://raw.githubusercontent.com/leanprover/elan/a39a93da45933cf1244b1cda1a300b5804366a15/elan-init.sh | sh -s -- -y --default-toolchain none".to_string()
        };
        steps.push(Step { what: "Lean 4 (elan, lean, lake)", how });
    }
    if !mathlib_ready() {
        steps.push(Step {
            what: "Mathlib (about 5 GB to download, 7.6 GB on disk, prebuilt)",
            how: format!("lake +leanprover-community/mathlib4:lean-toolchain new base math in {}, then lake exe cache get", root().display()),
        });
    }
    steps
}

#[derive(Default)]
struct SetupState {
    running: bool,
    finished: Option<Result<(), String>>,
}

fn setup_log() -> PathBuf {
    root().join("setup.log")
}

static JSON_PROGRESS: AtomicBool = AtomicBool::new(false);

/// When bla runs with --json (the apps), setup lines also go out as notices, so the app can show them as they come.
pub fn set_json_progress(on: bool) {
    JSON_PROGRESS.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn log(line: &str) {
    use std::io::Write;
    if JSON_PROGRESS.load(std::sync::atomic::Ordering::Relaxed) {
        for l in line.lines().filter(|l| !l.trim().is_empty()).take(20) {
            println!("{}", json!({"type": "notice", "text": util::clip(l, 300)}));
        }
    }
    let _ = std::fs::create_dir_all(root());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(setup_log()) {
        let _ = writeln!(f, "{line}");
    }
}

/// Runs one install command, its output into the log. Long timeout: Mathlib's cache is gigabytes.
fn step(mut cmd: Command, label: &str, cancel: &AtomicBool) -> Result<(), String> {
    log(&format!("$ {label}"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs = vec![util::home().join(".elan/bin"), util::home().join(".local/bin")];
    dirs.extend(std::env::split_paths(&path));
    if let Ok(joined) = std::env::join_paths(dirs) {
        cmd.env("PATH", joined);
    }
    let done = util::run(cmd, &[], Duration::from_secs(3 * 3600), cancel).map_err(|e| format!("{label}: {e}"))?;
    let out = format!("{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    log(out.trim());
    match done.code {
        Some(0) => Ok(()),
        code => Err(format!("{label} failed ({}): {}", code.map(|c| c.to_string()).unwrap_or("stopped".into()), util::clip(out.trim(), 600))),
    }
}

fn sh(script: &str) -> Command {
    let mut c = Command::new("sh");
    c.arg("-c").arg(script);
    c
}

fn install(cancel: &AtomicBool) -> Result<(), String> {
    std::fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    if lake().is_none() {
        if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command",
                "$f=\"$env:TEMP\\elan-init.ps1\"; Invoke-WebRequest https://raw.githubusercontent.com/leanprover/elan/a39a93da45933cf1244b1cda1a300b5804366a15/elan-init.ps1 -OutFile $f; & $f -NoPrompt $true -DefaultToolchain none"]);
            step(c, "elan-init.ps1", cancel)?;
        } else if let Some(brew) = which("brew") {
            let mut c = Command::new(brew);
            c.args(["install", "elan-init"]).env("HOMEBREW_NO_AUTO_UPDATE", "1");
            step(c, "brew install elan-init", cancel)?;
        } else {
            step(sh("curl -sSfL https://raw.githubusercontent.com/leanprover/elan/a39a93da45933cf1244b1cda1a300b5804366a15/elan-init.sh | sh -s -- -y --default-toolchain none"), "elan-init.sh", cancel)?;
        }
        if lake().is_none() {
            return Err("elan was installed but lake is not on the PATH or in ~/.elan/bin".into());
        }
    }
    let lake = lake().unwrap();
    // A project of the user's own is theirs: bla compiles in it and changes nothing about it. Making or emptying one is
    // only ever done to the project bla made itself — the branch below starts by deleting what it finds.
    match own_base() {
        Some(theirs) => {
            let lakefile = theirs.join("lakefile.toml").is_file() || theirs.join("lakefile.lean").is_file();
            if !lakefile {
                return Err(format!("{} is not a Lean project: it has no lakefile.", theirs.display()));
            }
            if !mathlib_ready() {
                return Err(format!("Mathlib is not built in {}. Run `lake exe cache get` there yourself, or install bla's own.", theirs.display()));
            }
            log(&format!("Using the Lean project at {} as it is; nothing was installed for it.", theirs.display()));
        }
        None => {
            if !base_dir().join("lakefile.toml").is_file() && !base_dir().join("lakefile.lean").is_file() {
                let _ = std::fs::remove_dir_all(base_dir());
                let mut c = Command::new(&lake);
                c.args(["+leanprover-community/mathlib4:lean-toolchain", "new", "base", "math"]).current_dir(root());
                step(c, "lake new base math", cancel)?;
            }
            if !mathlib_ready() {
                let mut c = Command::new(&lake);
                c.args(["exe", "cache", "get"]).current_dir(base_dir());
                step(c, "lake exe cache get", cancel)?;
            }
        }
    }
    // A first check loads Mathlib once, which also proves the whole chain works.
    let check = lean_run(&format!("{DEFAULT_HEADER}\n\nexample : 2 + 2 = 4 := by norm_num\n"), Duration::from_secs(900), cancel)?;
    if !check.ok {
        return Err(format!("Lean is installed but a first check failed:\n{}", check.messages));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Running Lean.

struct LeanResult {
    ok: bool,
    sorries: usize,
    messages: String,
}

/// Whether Lean can run in a sandbox here: no network, writing only its scratch folder, and reading only that, the
/// Mathlib project and the Lean toolchain. Then compiling only reads, so an agent that may only read — a reviewer
/// voting on a proof — can compile one too.
fn sandboxed() -> bool {
    cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").is_file() || cfg!(target_os = "linux") && which("bwrap").is_some()
}

/// The same for a project of the user's own, found from its files. Lake would run the project's lakefile, which is a
/// program, outside the sandbox; elan would download whatever toolchain the project names.
fn lean_env_of(base: &Path, toolchains: &Path) -> Result<(String, PathBuf), String> {
    let named = std::fs::read_to_string(base.join("lean-toolchain")).map_err(|e| format!("{}: {e}", base.join("lean-toolchain").display()))?;
    let named = named.trim();
    let full = if named.contains(':') { named.to_string() } else { format!("leanprover/lean4:{named}") };
    // elan's own folder names: leanprover/lean4:v4.20.0 is leanprover--lean4---v4.20.0.
    let folder = full.replace('/', "--").replace(':', "---");
    if named.is_empty() || !folder.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c)) || folder.starts_with('.') {
        return Err(format!("{} does not name a Lean toolchain.", base.join("lean-toolchain").display()));
    }
    let lean = toolchains.join(folder).join("bin").join(exe("lean"));
    if !lean.is_file() {
        return Err(format!("The Lean toolchain {named} of {} isn't installed. `elan toolchain install {full}` installs it.", base.display()));
    }
    let mut built = vec![base.to_path_buf()];
    if let Ok(packages) = std::fs::read_dir(base.join(".lake/packages")) {
        built.extend(packages.flatten().map(|p| p.path()));
    }
    built.sort();
    // Lake puts compiled files in build/lib/lean, and before 4.17 in build/lib.
    let libs = built.iter().map(|p| p.join(".lake/build/lib")).filter(|l| l.is_dir()).map(|l| if l.join("lean").is_dir() { l.join("lean") } else { l });
    let path = std::env::join_paths(libs).map_err(|e| e.to_string())?;
    Ok((path.to_string_lossy().to_string(), lean))
}

fn toolchains() -> PathBuf {
    std::env::var_os("ELAN_HOME").map(PathBuf::from).unwrap_or_else(|| util::home().join(".elan")).join("toolchains")
}

/// What `lake env` would give Lean in the Mathlib project: its library path and the toolchain's `lean`. Asked of lake
/// outside the sandbox, since lake runs git, and kept until the project changes. Only bla's own project is asked so.
fn lean_env(cancel: &AtomicBool) -> Result<(String, PathBuf), String> {
    if let Some(theirs) = own_base() {
        return lean_env_of(&theirs, &toolchains());
    }
    static CACHE: Mutex<Option<(PathBuf, String, PathBuf)>> = Mutex::new(None);
    let base = base_dir();
    if let Some((b, path, lean)) = CACHE.lock().unwrap().clone() {
        if b == base && lean.is_file() {
            return Ok((path, lean));
        }
    }
    let lake = lake().ok_or_else(|| missing("Lean"))?;
    let ask = |args: &[&str]| -> Result<String, String> {
        let mut c = Command::new(&lake);
        c.arg("env").args(args).current_dir(&base);
        let out = util::run(c, &[], Duration::from_secs(300), cancel).map_err(|e| format!("could not run lake: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.code == Some(0) && !text.is_empty() {
            Ok(text)
        } else {
            Err(format!("lake env in {} failed: {}", base.display(), util::clip(String::from_utf8_lossy(&out.stderr).trim(), 400)))
        }
    };
    let path = ask(&["printenv", "LEAN_PATH"])?;
    let lean = PathBuf::from(ask(&["which", "lean"])?);
    *CACHE.lock().unwrap() = Some((base, path.clone(), lean.clone()));
    Ok((path, lean))
}

/// bwrap's arguments: an empty root with the system's libraries and what Lean needs, read only, and the scratch folder,
/// writable. No /etc, /var, /run, /opt or home folder; no network, no IPC, no other process to signal.
fn linux_sandbox(readable: &[PathBuf], dir: &Path) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    let mut add = |words: &[&std::ffi::OsStr]| args.extend(words.iter().map(|w| w.to_os_string()));
    let (bind, mask) = ("--ro-bind".as_ref(), "--tmpfs".as_ref());
    for system in ["/usr", "/bin", "/lib", "/lib32", "/lib64", "/nix/store", "/gnu/store", "/etc/ld.so.cache"] {
        let path = Path::new(system);
        match std::fs::read_link(path) {
            // /lib is usually a link to usr/lib.
            Ok(target) => add(&["--symlink".as_ref(), target.as_os_str(), path.as_os_str()]),
            Err(_) if path.exists() => add(&[bind, path.as_os_str(), path.as_os_str()]),
            Err(_) => {}
        }
    }
    if Path::new("/usr/local").is_dir() {
        add(&[mask, "/usr/local".as_ref()]);
    }
    add(&["--dev".as_ref(), "/dev".as_ref(), "--proc".as_ref(), "/proc".as_ref(), mask, "/tmp".as_ref()]);
    for p in readable.iter().filter(|p| p.exists()) {
        add(&[bind, p.as_os_str(), p.as_os_str()]);
    }
    add(&["--bind".as_ref(), dir.as_os_str(), dir.as_os_str()]);
    for flag in ["--unshare-net", "--unshare-ipc", "--unshare-pid", "--die-with-parent"] {
        add(&[flag.as_ref()]);
    }
    args
}

/// `lean FILE` in the sandbox, `dir` the scratch folder it may write.
fn sandboxed_lean(file: &Path, dir: &Path, cancel: &AtomicBool) -> Result<Command, String> {
    let (lean_path, lean) = lean_env(cancel)?;
    // Real paths throughout: a link on the way to one is not there in the Linux sandbox.
    let lean = util::real_path(&lean);
    let lean_path = std::env::join_paths(std::env::split_paths(&lean_path).map(|p| util::real_path(&p))).map_err(|e| e.to_string())?.to_string_lossy().to_string();
    let toolchain = lean.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    let base = util::real_path(&base_dir());
    let readable: Vec<PathBuf> = [dir.to_path_buf(), base, util::real_path(&toolchain)]
        .into_iter()
        .chain(std::env::split_paths(&lean_path).map(|p| util::real_path(&p)))
        .collect();
    let mut cmd = if cfg!(target_os = "macos") {
        // No network, no writes outside the scratch folder, and nothing read from home, keys, chats, /etc or other
        // programs' folders but what Lean needs: what `#eval` in a proof could otherwise reach.
        let deny: String = [
            "/Users", "/home", "/root", "/private/var/root", "/Volumes", "/tmp", "/private/tmp", "/var", "/private/var",
            "/Applications", "/etc", "/private/etc", "/opt", "/usr/local", "/Library", "/mnt", "/media", "/srv", "/net", "/cores",
        ]
        .iter()
        .map(|p| format!(" (subpath \"{p}\")"))
        .collect();
        let allow: String = readable.iter().map(|p| format!(" (subpath \"{}\")", p.display())).collect();
        let profile = format!(
            "(version 1)(allow default)(deny network*)(deny file-write*)(allow file-write* (subpath \"{}\") (literal \"/dev/null\") (literal \"/dev/stdout\") (literal \"/dev/stderr\"))(deny file-read-data{deny})(allow file-read-data{allow})",
            dir.display()
        );
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.arg("-p").arg(profile).arg(&lean).arg(file);
        c
    } else {
        let mut c = Command::new(which("bwrap").ok_or("bwrap is missing")?);
        c.args(linux_sandbox(&readable[1..], dir));
        c.arg(&lean).arg(file);
        c.env_remove("DBUS_SESSION_BUS_ADDRESS").env_remove("XDG_RUNTIME_DIR");
        c
    };
    cmd.env("LEAN_PATH", lean_path).current_dir(dir);
    Ok(cmd)
}

/// Compiles one Lean file against the Mathlib project, so `import Mathlib` finds the prebuilt files: in the sandbox
/// where there is one, else with `lake env lean`. Messages name the file `shown`.
fn lean_run_as(source: &str, shown: &str, timeout: Duration, cancel: &AtomicBool) -> Result<LeanResult, String> {
    let lake = lake().ok_or_else(|| missing("Lean"))?;
    if !base_dir().is_dir() {
        return Err(missing("Mathlib"));
    }
    let dir = std::env::temp_dir().join(format!("bla-lean-{}", util::random_hex(8)));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dir = util::real_path(&dir);
    let file = dir.join("Check.lean");
    std::fs::write(&file, source).map_err(|e| e.to_string())?;
    let cmd = if sandboxed() {
        sandboxed_lean(&file, &dir, cancel)
    } else if own_base().is_some() {
        lean_env(cancel).map(|(path, lean)| {
            let mut c = Command::new(lean);
            c.arg(&file).env("LEAN_PATH", path).current_dir(&dir);
            c
        })
    } else {
        let mut c = Command::new(lake);
        c.arg("env").arg("lean").arg(&file).current_dir(base_dir());
        Ok(c)
    };
    let done = cmd.and_then(|c| util::run(c, &[], timeout, cancel).map_err(|e| format!("could not run lean: {e}")));
    let _ = std::fs::remove_dir_all(&dir);
    let done = done?;
    let raw = format!("{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    let messages = raw.replace(&file.display().to_string(), shown);
    if done.code.is_none() {
        return Ok(LeanResult { ok: false, sorries: 0, messages: format!("Lean did not finish within {} s.\n{messages}", timeout.as_secs()) });
    }
    let errors = messages.lines().any(|l| l.contains(": error"));
    let sorries = sorry_count(&messages);
    Ok(LeanResult { ok: done.code == Some(0) && !errors, sorries, messages: messages.trim().to_string() })
}

fn lean_run(source: &str, timeout: Duration, cancel: &AtomicBool) -> Result<LeanResult, String> {
    lean_run_as(source, "check.lean", timeout, cancel)
}

/// The declarations Lean says use `sorry`. Lean 4 before 4.2x quoted it 'sorry'; newer ones print it in backticks, and
/// counting only one spelling told the model a proof full of holes had none.
fn sorry_count(messages: &str) -> usize {
    messages.matches("declaration uses 'sorry'").count() + messages.matches("declaration uses `sorry`").count()
}

/// The axioms `#print axioms` names, or None when its line isn't in the output.
fn axioms_of(messages: &str, name: &str) -> Option<Vec<String>> {
    if messages.contains(&format!("'{name}' does not depend on any axioms")) {
        return Some(Vec::new());
    }
    let start = messages.find(&format!("'{name}' depends on axioms: ["))?;
    let rest = &messages[start..];
    let list = &rest[rest.find('[')? + 1..rest.find(']')?];
    Some(list.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
}

/// Code as given, with `import Mathlib` in front when it imports nothing.
fn with_header(code: &str) -> String {
    if code.lines().any(|l| l.trim_start().starts_with("import ")) {
        code.to_string()
    } else {
        format!("{DEFAULT_HEADER}\n\n{code}")
    }
}

/// Lean's messages with the lines of `shown` counted as in the file on disk: `with_header` put two lines in front of a
/// file that imported nothing, and `file.lean:4:2` for what is line 2 there sent the model to the wrong line.
fn as_in_file(messages: &str, shown: &str, added: usize) -> String {
    if added == 0 {
        return messages.to_string();
    }
    let at = regex::Regex::new(&format!(r"{}:(\d+):", regex::escape(shown))).unwrap();
    at.replace_all(messages, |c: &regex::Captures| {
        let line: usize = c[1].parse().unwrap_or(0);
        format!("{shown}:{}:", line.saturating_sub(added).max(1))
    })
    .into_owned()
}

/// Compiles a file read from disk, its messages' lines as in that file.
fn lean_run_file(text: &str, shown: &str, extra: &str, timeout: Duration, cancel: &AtomicBool) -> Result<LeanResult, String> {
    let source = with_header(text);
    let added = source.lines().count().saturating_sub(text.lines().count());
    let mut r = lean_run_as(&format!("{}{extra}", source.trim_end()), shown, timeout, cancel)?;
    r.messages = as_in_file(&r.messages, shown, added);
    Ok(r)
}

/// "ok, 2 sorries", "ok, no sorry" or "errors", then Lean's messages.
fn report(r: &LeanResult) -> ToolOutput {
    let head = match (r.ok, r.sorries) {
        (false, _) => "errors".to_string(),
        (true, 0) => "ok, no sorry".to_string(),
        (true, 1) => "ok, 1 sorry".to_string(),
        (true, n) => format!("ok, {n} sorries"),
    };
    let (text, _) = util::truncate_tail(&r.messages, 300, 30_000);
    ToolOutput { content: format!("{head}\n{text}").trim().to_string(), is_error: !r.ok }
}

fn s<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or_default().trim()
}

fn timeout(args: &Value, default: u64) -> Duration {
    Duration::from_secs(args["timeout_seconds"].as_u64().unwrap_or(default).clamp(10, 3600))
}

/// A Lean file the model names, read from disk.
fn read_file(args: &Value, ctx: &ToolCtx) -> Result<(PathBuf, String), String> {
    let name = s(args, "file");
    if name.is_empty() {
        return Err("Give file: the path of a .lean file.".into());
    }
    let path = util::resolve(ctx.cwd, name);
    std::fs::read_to_string(&path).map(|t| (path.clone(), t)).map_err(|e| format!("{}: {e}", path.display()))
}

// ---------------------------------------------------------------------------------------------------------------
// Tools. Lean runs `#eval` while it elaborates, and `#eval` can start processes: in the sandbox that reaches nothing,
// so compiling only reads; without one it is a command, which careful mode asks about and plan mode refuses.

fn compile_kind() -> Kind {
    if sandboxed() { Kind::Read } else { Kind::Exec }
}

struct RunCode;

impl Tool for RunCode {
    fn name(&self) -> &str {
        "lean_run_code"
    }
    fn description(&self) -> &str {
        "Compile a standalone Lean 4 snippet or file against Mathlib and return Lean's errors and warnings, with whether any \
         declaration uses sorry. `import Mathlib` is added when the code imports nothing. Unsolved goals show in the errors: \
         put `sorry`, `?_` or `trace_state` where you want to see a goal, and use #check, `exact?` or `apply?` to explore."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "code": {"type": "string", "description": "Lean code: a snippet or a whole file"},
            "timeout_seconds": {"type": "integer", "description": "Default 300"}
        }, "required": ["code"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        compile_kind()
    }
    fn summary(&self, args: &Value) -> String {
        format!("{} lines", s(args, "code").lines().count())
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let code = s(args, "code");
        if code.is_empty() {
            return ToolOutput::err("Give code.");
        }
        match lean_run(&with_header(code), timeout(args, 300), ctx.cancel) {
            Ok(r) => report(&r),
            Err(e) => ToolOutput::err(e),
        }
    }
}

struct Diagnostics;

impl Tool for Diagnostics {
    fn name(&self) -> &str {
        "lean_diagnostic_messages"
    }
    fn description(&self) -> &str {
        "Compile a Lean file on disk against Mathlib and return all of Lean's messages for it (errors, warnings, sorries, \
         unsolved goals), each with its line."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "file": {"type": "string", "description": "Path of the .lean file"},
            "timeout_seconds": {"type": "integer", "description": "Default 300"}
        }, "required": ["file"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        compile_kind()
    }
    fn summary(&self, args: &Value) -> String {
        s(args, "file").to_string()
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let (path, text) = match read_file(args, ctx) {
            Ok(f) => f,
            Err(e) => return ToolOutput::err(e),
        };
        let shown = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file.lean".into());
        match lean_run_file(&text, &shown, "\n", timeout(args, 300), ctx.cancel) {
            Ok(r) => report(&r),
            Err(e) => ToolOutput::err(e),
        }
    }
}

/// The most snippets one multi-attempt compiles.
const MOST_ATTEMPTS: usize = 8;

struct MultiAttempt;

impl Tool for MultiAttempt {
    fn name(&self) -> &str {
        "lean_multi_attempt"
    }
    fn description(&self) -> &str {
        "Try several snippets at one line of a Lean file: each replaces that line (keeping its indentation), the file is \
         compiled, and you get each snippet's result — whether it closes the goal, and Lean's errors and remaining goals. \
         The file on disk is not changed. Use it to compare tactics (`simp`, `omega`, `nlinarith [...]`, `exact?`) at a \
         `sorry`."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "file": {"type": "string", "description": "Path of the .lean file"},
            "line": {"type": "integer", "description": "The 1-based line each snippet replaces"},
            "snippets": {"type": "array", "items": {"type": "string"}, "description": "At most 8"},
            "timeout_seconds": {"type": "integer", "description": "For each snippet; default 120"}
        }, "required": ["file", "line", "snippets"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        compile_kind()
    }
    fn summary(&self, args: &Value) -> String {
        format!("{}:{} ×{}", s(args, "file"), args["line"].as_u64().unwrap_or(0), args["snippets"].as_array().map(|a| a.len()).unwrap_or(0))
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let (path, text) = match read_file(args, ctx) {
            Ok(f) => f,
            Err(e) => return ToolOutput::err(e),
        };
        let snippets: Vec<&str> = args["snippets"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).collect();
        if snippets.is_empty() {
            return ToolOutput::err("Give snippets: the code to try at that line.");
        }
        let lines: Vec<&str> = text.lines().collect();
        let line = args["line"].as_u64().unwrap_or(0) as usize;
        if line == 0 || line > lines.len() {
            return ToolOutput::err(format!("line must be between 1 and {}.", lines.len()));
        }
        let shown = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file.lean".into());
        let indent: String = lines[line - 1].chars().take_while(|c| c.is_whitespace()).collect();
        let mut out = Vec::new();
        for (i, snippet) in snippets.iter().take(MOST_ATTEMPTS).enumerate() {
            let mut tried: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
            tried[line - 1] = snippet.lines().map(|l| format!("{indent}{}", l.trim_start())).collect::<Vec<_>>().join("\n");
            let result = match lean_run_file(&tried.join("\n"), &shown, "\n", timeout(args, 120), ctx.cancel) {
                Ok(r) => report(&r).content,
                Err(e) => format!("could not compile: {e}"),
            };
            out.push(format!("[{}] {}\n{}", i + 1, snippet.trim(), util::clip(&result, 3000)));
        }
        if snippets.len() > MOST_ATTEMPTS {
            out.push(format!("(only the first {MOST_ATTEMPTS} snippets were tried)"));
        }
        ToolOutput::ok(out.join("\n\n"))
    }
}

struct LocalSearch;

impl Tool for LocalSearch {
    fn name(&self) -> &str {
        "lean_local_search"
    }
    fn description(&self) -> &str {
        "Search Mathlib's sources for declarations. `query` is words that must all appear in a declaration's name or first \
         line (case-insensitive, e.g. `prime dvd mul`, `Finset sum_range`), or a regular expression with regex=true. Returns \
         file:line and the declaration's first lines."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "query": {"type": "string"},
            "regex": {"type": "boolean"},
            "limit": {"type": "integer", "description": "Default 30"}
        }, "required": ["query"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn summary(&self, args: &Value) -> String {
        s(args, "query").to_string()
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let src = mathlib_src();
        if !src.is_dir() {
            return ToolOutput::err(missing("Mathlib"));
        }
        let limit = args["limit"].as_u64().unwrap_or(30).clamp(1, 200) as usize;
        match search(&src, s(args, "query"), args["regex"].as_bool().unwrap_or(false), limit, ctx.cancel) {
            Ok(hits) if hits.is_empty() => ToolOutput::ok("No matches. Try fewer or other words (Mathlib names: Nat.Prime, Finset.sum_range_succ…)."),
            Ok(hits) => ToolOutput::ok(hits.join("\n\n")),
            Err(e) => ToolOutput::err(e),
        }
    }
}

const DECL: &[&str] = &["theorem ", "lemma ", "def ", "abbrev ", "instance ", "structure ", "class ", "inductive "];

fn search(src: &Path, query: &str, regex: bool, limit: usize, cancel: &AtomicBool) -> Result<Vec<String>, String> {
    if query.is_empty() {
        return Err("Give a query.".into());
    }
    let matcher = if regex { Some(regex::Regex::new(query).map_err(|e| e.to_string())?) } else { None };
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    let base = src.parent().unwrap_or(src);
    let mut hits = Vec::new();
    for entry in ignore::WalkBuilder::new(src).standard_filters(false).build().flatten() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) || hits.len() >= limit {
            break;
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lean") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            let t = t.strip_prefix("protected ").or_else(|| t.strip_prefix("private ")).unwrap_or(t);
            let t = t.strip_prefix("noncomputable ").unwrap_or(t);
            if !DECL.iter().any(|d| t.starts_with(d)) {
                continue;
            }
            let found = if let Some(m) = &matcher {
                m.is_match(line)
            } else {
                let lower = line.to_lowercase();
                words.iter().all(|w| lower.contains(w.as_str()))
            };
            if found {
                let shown: Vec<&str> = lines[i..(i + 4).min(lines.len())].iter().take_while(|l| !l.trim().is_empty()).copied().collect();
                let rel = path.strip_prefix(base).unwrap_or(path).to_string_lossy().replace('\\', "/");
                hits.push(format!("{rel}:{}\n{}", i + 1, shown.join("\n")));
                if hits.len() >= limit {
                    break;
                }
            }
        }
    }
    Ok(hits)
}

struct Verify;

impl Tool for Verify {
    fn name(&self) -> &str {
        "lean_verify"
    }
    fn description(&self) -> &str {
        "Check a finished proof: compile a Lean file and print the axioms one theorem in it depends on. Says whether the file \
         compiles, whether anything uses sorry, and whether the theorem rests only on Lean's standard axioms (propext, \
         Quot.sound, Classical.choice); anything else — sorryAx, what native_decide adds, an axiom of the file's \
         own — is named."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "file": {"type": "string", "description": "Path of the .lean file"},
            "theorem": {"type": "string", "description": "The theorem's full name"},
            "timeout_seconds": {"type": "integer", "description": "Default 600"}
        }, "required": ["file", "theorem"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        compile_kind()
    }
    fn summary(&self, args: &Value) -> String {
        format!("{} in {}", s(args, "theorem"), s(args, "file"))
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let (path, text) = match read_file(args, ctx) {
            Ok(f) => f,
            Err(e) => return ToolOutput::err(e),
        };
        let theorem = s(args, "theorem");
        if theorem.is_empty() || theorem.contains(char::is_whitespace) {
            return ToolOutput::err("Give theorem: the full name of one theorem in the file.");
        }
        let shown = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file.lean".into());
        let r = match lean_run_file(&text, &shown, &format!("\n\n#print axioms {theorem}\n"), timeout(args, 600), ctx.cancel) {
            Ok(r) => r,
            Err(e) => return ToolOutput::err(e),
        };
        ToolOutput { content: verdict(&r, theorem), is_error: !r.ok }
    }
}

/// What `lean_verify` says, from Lean's output: compiles, sorries, and the axioms against the standard three.
fn verdict(r: &LeanResult, theorem: &str) -> String {
    let mut out = Vec::new();
    out.push(if r.ok { "Compiles.".to_string() } else { "Does not compile.".to_string() });
    if r.sorries > 0 {
        out.push(format!("{} declaration{} use sorry.", r.sorries, if r.sorries == 1 { "" } else { "s" }));
    }
    match axioms_of(&r.messages, theorem) {
        Some(axioms) => {
            let other: Vec<&String> = axioms.iter().filter(|a| !STANDARD_AXIOMS.contains(&a.as_str())).collect();
            if other.is_empty() {
                out.push(format!("{theorem} depends only on standard axioms: [{}].", axioms.join(", ")));
            } else {
                out.push(format!("{theorem} depends on axioms that are not standard: {}.", other.iter().map(|a| a.as_str()).collect::<Vec<_>>().join(", ")));
            }
        }
        None if r.ok => out.push(format!("Lean printed no axioms for {theorem}: is that its full name?")),
        None => {}
    }
    let (text, _) = util::truncate_tail(&r.messages, 200, 20_000);
    format!("{}\n\n{text}", out.join(" ")).trim().to_string()
}

/// `lean_setup`: what is installed, and installing it where the user says.
struct Setup {
    setup: Arc<Mutex<SetupState>>,
}

impl Setup {
    fn action(args: &Value) -> &str {
        args["action"].as_str().unwrap_or("")
    }
}

impl Tool for Setup {
    fn name(&self) -> &str {
        "lean_setup"
    }
    fn description(&self) -> &str {
        "Lean 4 and Mathlib for the lean_ tools. With no action: what is installed, and how far an install has got. With a \
         folder and action use: a Mathlib project of the user's that is already built, used read only. With a folder and \
         action install: Mathlib (about 5 GB to download, 7.6 GB on disk) is installed into a bla-proof folder inside that \
         folder, and Lean (elan) its standard way into ~/.elan. Never choose the folder yourself: ask the user. Installing \
         asks the user too."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "folder": {"type": "string", "description": "Where the user said: a Mathlib project to use, or a folder to install into"},
            "action": {"type": "string", "enum": ["use", "install"]}
        }})
    }
    fn kind(&self, args: &Value) -> Kind {
        match Self::action(args) {
            "" => Kind::Read,
            "use" => Kind::Write,
            _ => Kind::Exec,
        }
    }
    fn subject(&self, args: &Value) -> Option<String> {
        args["folder"].as_str().map(String::from)
    }
    /// Installing gigabytes is agreed to every time.
    fn always_asks(&self, args: &Value) -> bool {
        Self::action(args) == "install"
    }
    fn summary(&self, args: &Value) -> String {
        let folder = args["folder"].as_str().unwrap_or_default();
        match Self::action(args) {
            "install" => format!("install Mathlib (about 5 GB to download, 7.6 GB on disk) into {}, and Lean into ~/.elan", install_target(&util::resolve(&std::env::current_dir().unwrap_or_default(), folder)).display()),
            "use" => format!("use the Mathlib project in {folder}, read only"),
            _ => "what is installed for Lean".into(),
        }
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let folder = args["folder"].as_str().map(str::trim).filter(|f| !f.is_empty()).map(|f| util::resolve(ctx.cwd, f));
        match (Self::action(args), folder) {
            ("", _) => ToolOutput::ok(status_in(&self.setup)),
            ("use", Some(dir)) => use_project(&dir),
            ("install", Some(dir)) => match install_into(&dir, &self.setup) {
                Ok(text) => ToolOutput::ok(text),
                Err(e) => ToolOutput::err(e),
            },
            (_, None) => ToolOutput::err("Say which folder: the user's answer to where it should go."),
            (other, _) => ToolOutput::err(format!("Unknown action {other}; use use or install, or no action for the report.")),
        }
    }
}

/// A Mathlib project of the user's, remembered and used read only — only one that has been built.
fn use_project(dir: &Path) -> ToolOutput {
    if !dir.join("lean-toolchain").is_file() || !dir.join(".lake").join("packages").join("mathlib").is_dir() {
        return ToolOutput::err(format!("{} is not a Mathlib project that has been built (no lean-toolchain, or no .lake/packages/mathlib).", dir.display()));
    }
    match choose("base", dir) {
        Ok(()) => ToolOutput::ok(format!("Using the Mathlib project in {}, read only.", dir.display())),
        Err(e) => ToolOutput::err(e),
    }
}

/// Starts installing into a `bla-proof` folder of bla's own inside `dir`, in the background.
fn install_into(dir: &Path, setup: &Arc<Mutex<SetupState>>) -> Result<String, String> {
    // Hold the state while the folder is chosen: a second install would otherwise change the folder under the first.
    let state = setup.lock().unwrap();
    if state.running {
        return Err(format!("Setup is already running; its log is {}. Wait for it, then choose again.", setup_log().display()));
    }
    let home = own_folder_in(dir)?;
    choose("home", &home).map_err(|e| format!("{}: {e}", home.display()))?;
    drop(state);
    Ok(format!("Installing into {}, a folder of bla's own inside the one chosen.\n{}", home.display(), start_setup_in(setup)))
}

fn start_setup_in(setup: &Arc<Mutex<SetupState>>) -> String {
    let mut state = setup.lock().unwrap();
    if state.running {
        return format!("Setup is already running; the log is {}.", setup_log().display());
    }
    let steps = plan();
    if steps.is_empty() {
        return "Lean and Mathlib are installed.".into();
    }
    state.running = true;
    state.finished = None;
    let shared = setup.clone();
    let _ = std::fs::create_dir_all(root());
    let _ = std::fs::write(setup_log(), "");
    std::thread::spawn(move || {
        let cancel = AtomicBool::new(false);
        let result = install(&cancel);
        log(&match &result {
            Ok(()) => "Setup finished.".to_string(),
            Err(e) => format!("Setup failed: {e}"),
        });
        let mut state = shared.lock().unwrap();
        state.running = false;
        state.finished = Some(result);
    });
    let mut text = String::from("Installing in the background:\n");
    for s in &steps {
        text.push_str(&format!("  • {}: {}\n", s.what, s.how));
    }
    text.push_str(&format!("Mathlib's cache is several gigabytes, so this takes a while. lean_setup with no action shows progress; the log is {}.", setup_log().display()));
    text
}

fn status_in(setup: &Arc<Mutex<SetupState>>) -> String {
    let state = setup.lock().unwrap();
    let mut text = String::new();
    if state.running {
        let log = std::fs::read_to_string(setup_log()).unwrap_or_default();
        let last: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
        text.push_str(&format!("Setup running. Last lines of {}:\n{}\n\n", setup_log().display(), last[last.len().saturating_sub(5)..].join("\n")));
    } else if let Some(Err(e)) = &state.finished {
        text.push_str(&format!("Setup failed: {e}\n(log: {})\n\n", setup_log().display()));
    }
    let yes = |b: bool| if b { "yes" } else { "no" };
    text.push_str(&format!(
        "Lean (lake): {}\nMathlib: {} (in {})",
        lake().map(|p| p.display().to_string()).unwrap_or("no".into()),
        yes(mathlib_ready()),
        match own_base() {
            Some(theirs) => format!("{}, yours, used read only", theirs.display()),
            None => base_dir().display().to_string(),
        },
    ));
    let steps = plan();
    if !steps.is_empty() && !state.running {
        text.push_str("\n\nMissing, and how it would be installed:");
        for s in &steps {
            text.push_str(&format!("\n  • {}: {}", s.what, s.how));
        }
    }
    text
}

// ---------------------------------------------------------------------------------------------------------------
// The plugin.

pub struct Lean {
    setup: Arc<Mutex<SetupState>>,
}

impl Lean {
    pub fn new() -> Lean {
        Lean { setup: Arc::default() }
    }
}

impl Plugin for Lean {
    fn name(&self) -> &str {
        "lean"
    }
    fn description(&self) -> &str {
        "Lean 4 tools: lean_run_code, lean_diagnostic_messages, lean_multi_attempt, lean_local_search, lean_verify, lean_setup; /lean setup installs Lean and Mathlib"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(RunCode), Arc::new(Diagnostics), Arc::new(MultiAttempt), Arc::new(LocalSearch), Arc::new(Verify), Arc::new(Setup { setup: self.setup.clone() })]
    }
    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec { name: "lean".into(), help: "what is installed for Lean; /lean setup FOLDER installs Lean and Mathlib there".into() }]
    }
    /// `/lean` reports; `/lean setup FOLDER` installs, the user's typing it being the yes. The apps (`bla --json`, one
    /// process per message) install in the foreground, into their usual place when no folder is given.
    fn command(&self, ctx: &Ctx, name: &str, args: &str, _: &mut Vec<crate::llm::Message>) -> Option<Result<CommandResult, String>> {
        if name != "lean" {
            return None;
        }
        let args = args.trim();
        let out = |t: String| Some(Ok(CommandResult::Output(t)));
        let Some(rest) = args.strip_prefix("setup").filter(|r| r.is_empty() || r.starts_with(' ')).map(str::trim) else {
            return if args.is_empty() { out(status_in(&self.setup)) } else { Some(Err("/lean reports; /lean setup FOLDER installs Lean and Mathlib there.".into())) };
        };
        let folder = (!rest.is_empty()).then(|| util::resolve(ctx.session.cwd, rest));
        if util::json() && !ctx.session.interactive {
            if let Some(dir) = &folder {
                if let Err(e) = own_folder_in(dir).and_then(|home| choose("home", &home)) {
                    return Some(Err(e));
                }
            }
            let cancel = AtomicBool::new(false);
            return Some(install(&cancel).map(|()| CommandResult::Output("Lean and Mathlib are installed.".into())));
        }
        match folder {
            Some(dir) => Some(install_into(&dir, &self.setup).map(CommandResult::Output)),
            None if std::env::var_os("BLA_PROOF_HOME").is_some() || chosen("home").is_some_and(|h| h.join(OWN_MARK).is_file()) => out(start_setup_in(&self.setup)),
            None => Some(Err("Say where: /lean setup FOLDER installs Mathlib into a bla-proof folder there (about 5 GB to download).".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installing asks every time but in yolo, even with an allow rule; the report only reads.
    #[test]
    fn lean_setup_installs_only_when_the_user_says_yes() {
        use crate::plugin::Decision;
        use crate::plugins::permissions::{Mode, Permissions};
        let tool = Setup { setup: Arc::default() };
        let cwd = std::env::temp_dir();
        let install = json!({"action": "install", "folder": "/opt/lean"});
        for (mode, expect) in [(Mode::Default, "ask"), (Mode::Careful, "ask"), (Mode::Plan, "deny"), (Mode::Yolo, "allow")] {
            let got = match Permissions::new(mode, &[], &[], &[], false).decide(&tool, &install, &cwd) {
                Decision::Ask(_) => "ask",
                Decision::Deny(_) => "deny",
                Decision::Allow => "allow",
            };
            assert_eq!(got, expect, "{mode:?}");
        }
        let allowed = Permissions::new(Mode::Default, &["lean_setup(/opt/lean)".into()], &[], &[], false);
        assert!(matches!(allowed.decide(&tool, &install, &cwd), Decision::Ask(_)));
        let report = Permissions::new(Mode::Default, &[], &[], &[], false).decide(&tool, &json!({}), &cwd);
        assert!(matches!(report, Decision::Allow), "the report only reads");
        assert!(tool.summary(&install).contains("about 5 GB") && tool.summary(&install).contains("/opt/lean"), "the question says what and where");
    }

    /// Installing "into ~/Developer" goes into ~/Developer/bla-proof: setup replaces its own base/, so it must never be
    /// pointed at the user's. A bla-proof that bla did not make is refused; one it made is used again.
    #[test]
    fn an_install_goes_into_a_folder_of_bla_s_own_inside_the_one_named() {
        let dir = std::env::temp_dir().join(format!("bla-dev-{}", util::random_hex(6)));
        std::fs::create_dir_all(dir.join("base")).unwrap();
        std::fs::write(dir.join("base").join("mine.txt"), "the user's").unwrap();
        let home = own_folder_in(&dir).unwrap();
        assert_eq!(home, dir.join("bla-proof"));
        assert!(home.join(OWN_MARK).is_file());
        assert_eq!(std::fs::read_to_string(dir.join("base").join("mine.txt")).unwrap(), "the user's", "theirs untouched");
        assert_eq!(own_folder_in(&dir).unwrap(), home, "its own is used again");
        assert_eq!(own_folder_in(&home).unwrap(), home, "and named directly too");
        let other = std::env::temp_dir().join(format!("bla-dev-{}", util::random_hex(6)));
        std::fs::create_dir_all(other.join("bla-proof").join("stuff")).unwrap();
        assert!(own_folder_in(&other).unwrap_err().contains("did not make it"));
        assert!(!other.join("bla-proof").join(OWN_MARK).exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    /// A repository can carry the mark; only a folder bla remembers making is filled, and the question names the folder.
    #[test]
    fn a_mark_in_a_cloned_project_does_not_make_it_bla_s() {
        let dir = util::real_path(&std::env::temp_dir()).join(format!("bla-dev-{}", util::random_hex(6)));
        std::fs::create_dir_all(dir.join("base")).unwrap();
        std::fs::write(dir.join(OWN_MARK), "mine").unwrap();
        let asked = |d: &Path| Setup { setup: Arc::default() }.summary(&json!({"action": "install", "folder": d.to_string_lossy()}));
        let home = dir.join("bla-proof");
        assert!(asked(&dir).contains(&format!("{},", home.display())));
        assert_eq!(own_folder_in(&dir).unwrap(), home);
        assert!(asked(&home).contains(&format!("{},", home.display())), "its own, named directly: {}", asked(&home));
        std::fs::create_dir_all(dir.join("x/bla-proof")).unwrap();
        std::fs::write(dir.join("x/bla-proof").join(OWN_MARK), "mine").unwrap();
        assert!(own_folder_in(&dir.join("x")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The toolchain and libraries of a user's project come from its files: nothing of the project runs.
    #[test]
    fn a_project_s_lean_is_found_without_lake() {
        let dir = std::env::temp_dir().join(format!("bla-env-{}", util::random_hex(6)));
        let (base, chains) = (dir.join("project"), dir.join("toolchains"));
        let bin = chains.join("leanprover--lean4---v4.20.0/bin");
        for d in [&bin, &base.join(".lake/build/lib/lean"), &base.join(".lake/packages/mathlib/.lake/build/lib/lean"), &base.join(".lake/packages/old/.lake/build/lib")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(bin.join(exe("lean")), "").unwrap();
        let name = |n: &str| std::fs::write(base.join("lean-toolchain"), n).unwrap();
        name("leanprover/lean4:v4.20.0\n");
        let (path, lean) = lean_env_of(&base, &chains).unwrap();
        assert_eq!(lean, bin.join(exe("lean")));
        let libs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(libs, [base.join(".lake/build/lib/lean"), base.join(".lake/packages/mathlib/.lake/build/lib/lean"), base.join(".lake/packages/old/.lake/build/lib")]);
        name("v4.20.0");
        assert!(lean_env_of(&base, &chains).is_ok());
        for bad in ["", "../../evil", "evil/lean:v1", "a\\b"] {
            name(bad);
            assert!(lean_env_of(&base, &chains).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Linux sandbox shows the system's programs and nothing of the machine's settings or people.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_linux_sandbox_hides_the_machine() {
        let dir = util::real_path(&std::env::temp_dir()).join(format!("bla-box-{}", util::random_hex(6)));
        let given = dir.join("given");
        let scratch = dir.join("scratch");
        std::fs::create_dir_all(&given).unwrap();
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(given.join("a"), "x").unwrap();
        let run = |script: &str| {
            let bwrap = which("bwrap")?;
            Command::new(bwrap).args(linux_sandbox(&[given.clone()], &scratch)).args(["/bin/sh", "-c", script]).current_dir(&scratch).output().ok().map(|o| o.status.success())
        };
        // No bwrap, or a container that may not make namespaces: nothing to test with.
        if run("true") == Some(true) {
            assert_eq!(run(&format!("cat {}/a && echo x > {}/b", given.display(), scratch.display())), Some(true));
            for hidden in ["cat /etc/hosts", "cat /etc/passwd", "ls /var", "ls /home", "ls /root", "ls /run", "ls /opt", &format!("echo x > {}/b", given.display())] {
                assert_eq!(run(hidden), Some(false), "{hidden}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "use" takes a Mathlib project of the user's, read only, and only one that has been built; install never picks a
    /// folder itself.
    #[test]
    fn lean_setup_uses_a_built_mathlib_project_only() {
        let tool = Setup { setup: Arc::default() };
        let dir = std::env::temp_dir().join(format!("bla-mathlib-{}", util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let cancel = AtomicBool::new(false);
        let ctx = ToolCtx { cwd: &dir, cancel: &cancel };
        let not_yet = tool.run(&json!({"action": "use", "folder": dir.to_string_lossy()}), &ctx);
        assert!(not_yet.is_error && not_yet.content.contains("not a Mathlib project"), "{}", not_yet.content);
        assert!(tool.run(&json!({"action": "install"}), &ctx).is_error, "never a folder of its own choosing");
        std::fs::write(dir.join("lean-toolchain"), "leanprover/lean4:v4.20.0\n").unwrap();
        std::fs::create_dir_all(dir.join(".lake/packages/mathlib")).unwrap();
        let used = tool.run(&json!({"action": "use", "folder": dir.to_string_lossy()}), &ctx);
        assert!(!used.is_error, "{}", used.content);
        assert_eq!(chosen("base"), Some(dir.clone()), "remembered");
        let _ = std::fs::remove_file(util::bla_home().join("proof.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_finds_declarations_by_words() {
        let dir = std::env::temp_dir().join(format!("bla-lean-search-{}", util::random_hex(6)));
        std::fs::create_dir_all(dir.join("Mathlib/Data")).unwrap();
        std::fs::write(
            dir.join("Mathlib/Data/Nat.lean"),
            "-- prime dvd mul in a comment\ntheorem Nat.Prime.dvd_mul {p m n : ℕ} (pp : p.Prime) :\n    p ∣ m * n ↔ p ∣ m ∨ p ∣ n := by\n  sorry\n",
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let hits = search(&dir.join("Mathlib"), "prime dvd_mul", false, 10, &cancel).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].starts_with("Mathlib/Data/Nat.lean:2") && hits[0].contains("p ∣ m * n"));
        assert!(search(&dir.join("Mathlib"), "zeta", false, 10, &cancel).unwrap().is_empty());
        assert_eq!(search(&dir.join("Mathlib"), r"dvd_mul\b", true, 10, &cancel).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_sorry_is_counted_however_lean_quotes_it() {
        let old = "a.lean:1:8: warning: declaration uses 'sorry'";
        let new = "check.lean:1:8: warning: declaration uses `sorry`\ncheck.lean:3:8: warning: declaration uses `sorry`";
        assert_eq!(sorry_count(old), 1);
        assert_eq!(sorry_count(new), 2, "Lean 4.37 prints it in backticks");
        assert_eq!(sorry_count("check.lean: no messages"), 0);
    }

    /// lean_verify's verdict, from Lean's own output: standard axioms only, or the others named; a sorry counted; a name
    /// Lean printed nothing for said.
    #[test]
    fn verify_reads_the_axioms_lean_prints() {
        let r = |ok: bool, sorries: usize, messages: &str| LeanResult { ok, sorries, messages: messages.into() };
        let fine = verdict(&r(true, 0, "'odd_sum' depends on axioms: [propext, Classical.choice, Quot.sound]"), "odd_sum");
        assert!(fine.starts_with("Compiles.") && fine.contains("depends only on standard axioms"), "{fine}");
        // Lean 4.37 names native_decide's axiom after the theorem; older ones called it Lean.ofReduceBool.
        let native = verdict(&r(true, 0, "'odd_sum' depends on axioms: [propext, odd_sum._native.native_decide.ax_1_1]"), "odd_sum");
        assert!(native.contains("not standard: odd_sum._native.native_decide.ax_1_1"), "{native}");
        let holes = verdict(&r(true, 1, "warning: declaration uses `sorry`\n'odd_sum' depends on axioms: [sorryAx]"), "odd_sum");
        assert!(holes.contains("1 declaration use sorry") && holes.contains("not standard: sorryAx"), "{holes}");
        assert!(verdict(&r(true, 0, "'odd_sum' does not depend on any axioms"), "odd_sum").contains("standard axioms: []"));
        assert!(verdict(&r(true, 0, "nothing"), "odd").contains("printed no axioms for odd"));
        assert!(verdict(&r(false, 0, "x.lean:3:2: error: unknown identifier"), "odd").starts_with("Does not compile."));
    }

    /// Line numbers are the file's own, also when `import Mathlib` was put in front of it.
    #[test]
    fn line_numbers_are_the_files_own() {
        let messages = "A.lean:4:2: error: Tactic `rfl` failed\nA.lean:3:0: warning: x\nB.lean:9:1: other";
        assert_eq!(as_in_file(messages, "A.lean", 2), "A.lean:2:2: error: Tactic `rfl` failed\nA.lean:1:0: warning: x\nB.lean:9:1: other");
        assert_eq!(as_in_file(messages, "A.lean", 0), messages);
    }

    /// A Lean file named by the model is read from where it says; `import Mathlib` is added only when nothing is imported.
    #[test]
    fn a_file_is_read_and_imports_mathlib_when_it_imports_nothing() {
        assert_eq!(with_header("theorem t : 1 = 1 := rfl"), "import Mathlib\n\ntheorem t : 1 = 1 := rfl");
        assert_eq!(with_header("import Mathlib.Tactic\ntheorem t : 1 = 1 := rfl"), "import Mathlib.Tactic\ntheorem t : 1 = 1 := rfl");
        let dir = std::env::temp_dir().join(format!("bla-lean-file-{}", util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Attempt.lean"), "theorem t : 1 = 1 := rfl").unwrap();
        let cancel = AtomicBool::new(false);
        let ctx = ToolCtx { cwd: &dir, cancel: &cancel };
        let (path, text) = read_file(&json!({"file": "Attempt.lean"}), &ctx).unwrap();
        assert_eq!((path, text.as_str()), (dir.join("Attempt.lean"), "theorem t : 1 = 1 := rfl"));
        assert!(read_file(&json!({"file": "Missing.lean"}), &ctx).is_err());
        let line = MultiAttempt.run(&json!({"file": "Attempt.lean", "line": 9, "snippets": ["simp"]}), &ctx);
        assert!(line.is_error && line.content.contains("between 1 and 1"), "{}", line.content);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The whole chain on this machine: installs what is missing into BLA_PROOF_HOME, compiles, tries tactics, and verifies
/// a proof and a native_decide. `BLA_PROOF_HOME=~/.bla/proof cargo test live_lean -- --ignored --nocapture`
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore]
    fn live_lean() {
        assert!(std::env::var_os("BLA_PROOF_HOME").is_some(), "set BLA_PROOF_HOME");
        let cancel = AtomicBool::new(false);
        install(&cancel).unwrap();
        assert!(ready());
        let dir = std::env::temp_dir().join(format!("bla-lean-live-{}", util::random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = ToolCtx { cwd: &dir, cancel: &cancel };
        let ran = RunCode.run(&json!({"code": "example : 2 + 2 = 4 := by norm_num"}), &ctx);
        assert!(!ran.is_error && ran.content.starts_with("ok, no sorry"), "{}", ran.content);
        std::fs::write(dir.join("A.lean"), "theorem live_sum (n : ℕ) : 2 * (∑ i ∈ Finset.range (n + 1), i) = n * (n + 1) := by\n  sorry\n").unwrap();
        let tried = MultiAttempt.run(&json!({"file": "A.lean", "line": 2, "snippets": ["rfl", "induction n with\n| zero => simp\n| succ k ih => rw [Finset.sum_range_succ, mul_add, ih]; ring"]}), &ctx);
        eprintln!("{}", tried.content);
        assert!(tried.content.contains("[1] rfl\nerrors") && tried.content.contains("A.lean:2:") && tried.content.contains("[2]"), "{}", tried.content);
        std::fs::write(dir.join("A.lean"), "theorem live_sum (n : ℕ) : 2 * (∑ i ∈ Finset.range (n + 1), i) = n * (n + 1) := by\n  induction n with\n  | zero => simp\n  | succ k ih => rw [Finset.sum_range_succ, mul_add, ih]; ring\n").unwrap();
        let good = Verify.run(&json!({"file": "A.lean", "theorem": "live_sum"}), &ctx);
        assert!(!good.is_error && good.content.contains("depends only on standard axioms"), "{}", good.content);
        std::fs::write(dir.join("B.lean"), "theorem live_native : 2 ^ 10 = 1024 := by native_decide\n").unwrap();
        let native = Verify.run(&json!({"file": "B.lean", "theorem": "live_native"}), &ctx);
        assert!(native.content.contains("not standard"), "{}", native.content);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
