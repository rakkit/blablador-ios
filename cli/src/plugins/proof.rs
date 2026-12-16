//! `/proof`: Lean 4 theorem proving, after NousResearch's proof-finder for Hermes. The model formalizes a statement
//! against Mathlib, the user agrees to it and it is locked (Challenge.lean and its SHA-256), then the model works on a
//! proof or a counterexample with `lean_check`, `lean_search` and `math_python`, keeps a ledger of what failed, and
//! only `proof_verify` can say "proved": the proof compiles with the locked statement checked against it by the kernel,
//! no `sorry`, and `#print axioms` showing nothing beyond propext, Quot.sound and Classical.choice.
//!
//! Nothing is installed until the user asks: the first `/proof` lists what is missing and how it would be installed
//! (elan through Homebrew or its own script, Mathlib with its prebuilt cache, a uv virtual environment with sympy,
//! numpy, scipy, mpmath and z3), and `/proof setup` does it in the background. Everything lives in `~/.bla/proof`.

use crate::llm::Message;
use crate::plugin::{CommandResult, CommandSpec, Ctx, Kind, Plugin, Tool, ToolCtx, ToolOutput};
use crate::util;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The axioms a finished proof may rest on: Lean's standard three. Anything else (sorryAx, Lean.ofReduceBool from
/// native_decide, an axiom of the proof's own) refuses it.
const ALLOWED_AXIOMS: &[&str] = &["propext", "Quot.sound", "Classical.choice"];
const PY_PACKAGES: &[&str] = &["sympy", "numpy", "scipy", "mpmath", "z3-solver"];
const DEFAULT_HEADER: &str = "import Mathlib";

pub fn root() -> PathBuf {
    std::env::var_os("BLA_PROOF_HOME").map(PathBuf::from).unwrap_or_else(|| util::bla_home().join("proof"))
}

/// The Lean project proofs are compiled in: `lake env lean` runs with this as its working directory, so this is
/// what decides that `import Mathlib` resolves.
///
/// `BLA_PROOF_BASE` points it at a Mathlib project you already have, instead of bla building a second one.
/// Its own copy is 7.6 GB of unpacked build artifacts, and Lean has no system-wide library install — Lake is
/// per-project, like cargo or npm — so a project has to exist somewhere; there is no reason it has to be a
/// project bla made. When it is yours, bla only ever *reads* it: it does not create it, fill its cache, or
/// remove it, all of which it does to one of its own.
fn base_dir() -> PathBuf {
    own_base().unwrap_or_else(|| root().join("base"))
}

/// A Mathlib project of the user's own, if they named one.
fn own_base() -> Option<PathBuf> {
    std::env::var_os("BLA_PROOF_BASE").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty())
}

fn projects_dir() -> PathBuf {
    root().join("projects")
}

fn venv_python() -> PathBuf {
    let venv = root().join("venv");
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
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

/// What turns paper.tex into a PDF: tectonic (fetches only the LaTeX packages it needs), else a TeX distribution.
fn tex_engine() -> Option<PathBuf> {
    which("tectonic").or_else(|| Some(root().join("bin").join(exe("tectonic"))).filter(|p| p.is_file())).or_else(|| which("pdflatex"))
}

fn paper_plan() -> Option<Step> {
    if tex_engine().is_some() {
        return None;
    }
    let how = if which("brew").is_some() {
        "brew install tectonic".to_string()
    } else if cfg!(windows) {
        "not automatic on Windows: install tectonic (tectonic-typesetting.github.io) or MiKTeX, or write only the LaTeX".to_string()
    } else {
        format!("tectonic's installer (drop-sh.fullyjustified.net) into {}", root().join("bin").display())
    };
    Some(Step { what: "tectonic, to make the paper's PDF", how })
}

fn install_tex(cancel: &AtomicBool) -> Result<(), String> {
    if tex_engine().is_some() {
        return Ok(());
    }
    if let Some(brew) = which("brew") {
        let mut c = Command::new(brew);
        c.args(["install", "tectonic"]).env("HOMEBREW_NO_AUTO_UPDATE", "1");
        step(c, "brew install tectonic", cancel)?;
    } else if cfg!(windows) {
        return Err("install tectonic or MiKTeX yourself on Windows, then try again".into());
    } else {
        let bin = root().join("bin");
        std::fs::create_dir_all(&bin).map_err(|e| e.to_string())?;
        let mut c = sh("curl --proto '=https' --tlsv1.2 -fsSL https://drop-sh.fullyjustified.net | sh");
        c.current_dir(&bin);
        step(c, "tectonic installer", cancel)?;
    }
    tex_engine().map(|_| ()).ok_or_else(|| "tectonic was installed but can't be found".into())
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

fn python_ready() -> bool {
    venv_python().is_file()
}

pub fn ready() -> bool {
    lake().is_some() && mathlib_ready()
}

// ---------------------------------------------------------------------------------------------------------------
// Setup: what is missing, how it would be installed, and doing it in the background when the user says so.

#[derive(Clone, Debug, PartialEq)]
struct Step {
    what: &'static str,
    how: String,
}

/// The install plan for this machine, empty when everything is there. Lean (elan) and Mathlib are needed;
/// the Python environment only feeds math_python and failing it is not fatal.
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
            what: "Mathlib (about 5 GB, prebuilt)",
            how: format!(
                "lake +leanprover-community/mathlib4:lean-toolchain new base math in {}, then lake exe cache get",
                root().display()
            ),
        });
    }
    if !python_ready() {
        let packages = PY_PACKAGES.join(" ");
        let how = if which("uv").is_some() {
            format!("uv venv + uv pip install {packages}")
        } else if which("python3").is_some() || which("python").is_some() {
            format!("python3 -m venv + pip install {packages}")
        } else {
            "no Python on this machine: install one, and math_python will work the next time setup runs".to_string()
        };
        steps.push(Step { what: "Python for math_python (optional)", how });
    }
    steps
}

fn plan_text(steps: &[Step]) -> String {
    let mut text = String::from("Proving needs Lean 4 and Mathlib, which aren't installed yet. /proof setup would install:\n");
    for s in steps {
        text.push_str(&format!("  • {}: {}\n", s.what, s.how));
    }
    text.push_str(&format!("Everything goes into {} (and ~/.elan for Lean). Type /proof setup to install it now.", root().display()));
    text
}

#[derive(Default)]
struct SetupState {
    running: bool,
    finished: Option<Result<(), String>>,
}

fn setup_log() -> PathBuf {
    root().join("setup.log")
}

static JSON_PROGRESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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
    // A project of the user's own is theirs: bla compiles in it and changes nothing about it. Making or
    // emptying one is only ever done to the project bla made itself — the branch below starts by *deleting*
    // what it finds, which must never be pointed at somebody's repository.
    match own_base() {
        Some(theirs) => {
            let lakefile = theirs.join("lakefile.toml").is_file() || theirs.join("lakefile.lean").is_file();
            if !lakefile {
                return Err(format!("BLA_PROOF_BASE is {} and that is not a Lean project: it has no lakefile.", theirs.display()));
            }
            if !mathlib_ready() {
                return Err(format!(
                    "BLA_PROOF_BASE is {} but Mathlib is not built there. Run `lake exe cache get` in it yourself, or unset \
                     BLA_PROOF_BASE and let /proof setup make its own.",
                    theirs.display()
                ));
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
    if !python_ready() {
        if let Err(e) = install_python(cancel) {
            log(&format!("Python environment skipped: {e}"));
        }
    }
    // A first check loads Mathlib once, which also proves the whole chain works.
    let check = lean_run(&format!("{DEFAULT_HEADER}\n\nexample : 2 + 2 = 4 := by norm_num\n"), Duration::from_secs(900), cancel)?;
    if !check.ok {
        return Err(format!("Lean is installed but a first check failed:\n{}", check.messages));
    }
    Ok(())
}

/// The virtual environment `math_python` runs in.
///
/// `uv` is used when it is already on the machine, and **not installed when it is not**. Setting up Lean used to
/// install a Python package manager as a side effect — `brew install uv`, or piping astral's installer into a
/// shell — which is a thing to be asked about rather than a step inside something else, and the fallback here
/// does the same job with the Python that is already there. Only the speed differs.
fn install_python(cancel: &AtomicBool) -> Result<(), String> {
    let venv = root().join("venv");
    let venv_s = venv.display().to_string();
    if let Some(uv) = which("uv") {
        let mut c = Command::new(&uv);
        c.args(["venv", "--quiet", &venv_s]);
        step(c, "uv venv", cancel)?;
        let mut c = Command::new(&uv);
        c.args(["pip", "install", "--quiet", "--python", &venv_python().display().to_string()]).args(PY_PACKAGES);
        return step(c, "uv pip install", cancel);
    }
    let python = which("python3").or_else(|| which("python")).ok_or("no Python and no uv")?;
    let mut c = Command::new(python);
    c.args(["-m", "venv", &venv_s]);
    step(c, "python3 -m venv", cancel)?;
    let mut c = Command::new(venv_python());
    c.args(["-m", "pip", "install", "--quiet"]).args(PY_PACKAGES);
    step(c, "pip install", cancel)
}

// ---------------------------------------------------------------------------------------------------------------
// Running Lean.

struct LeanResult {
    ok: bool,
    sorries: usize,
    messages: String,
}

/// Checks one Lean file inside the Mathlib project (`lake env lean`), so `import Mathlib` finds the prebuilt files.
fn lean_run(source: &str, timeout: Duration, cancel: &AtomicBool) -> Result<LeanResult, String> {
    let lake = lake().ok_or("Lean isn't installed: /proof setup installs it.")?;
    if !base_dir().is_dir() {
        return Err("Mathlib isn't set up: /proof setup installs it.".into());
    }
    let dir = root().join("scratch");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("Check{}.lean", util::random_hex(8)));
    std::fs::write(&file, source).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(lake);
    cmd.arg("env").arg("lean").arg(&file).current_dir(base_dir());
    let done = util::run(cmd, &[], timeout, cancel);
    let _ = std::fs::remove_file(&file);
    let done = done.map_err(|e| format!("could not run lean: {e}"))?;
    let raw = format!("{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    let messages = raw.replace(&file.display().to_string(), "check.lean");
    if done.code.is_none() {
        return Ok(LeanResult { ok: false, sorries: 0, messages: format!("Lean did not finish within {} s.\n{messages}", timeout.as_secs()) });
    }
    let errors = messages.lines().any(|l| l.contains(": error"));
    let sorries = messages.matches("declaration uses 'sorry'").count();
    Ok(LeanResult { ok: done.code == Some(0) && !errors, sorries, messages: messages.trim().to_string() })
}

/// Words a submitted proof may not contain: they would change what the statement means or what Lean accepts.
const FORBIDDEN: &[&str] = &[
    "sorry", "admit", "axiom", "notation", "infix", "infixl", "infixr", "prefix", "postfix", "macro", "macro_rules",
    "syntax", "elab", "elab_rules", "unsafe", "implemented_by", "extern", "import", "debug.skipKernelTC",
];

fn forbidden_word(code: &str) -> Option<&'static str> {
    let stripped = strip_comments(code);
    let words: Vec<&str> = stripped.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).collect();
    FORBIDDEN.iter().copied().find(|f| words.contains(f))
}

fn strip_comments(code: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '/' && chars.peek() == Some(&'-') {
            chars.next();
            depth += 1;
        } else if depth > 0 && c == '-' && chars.peek() == Some(&'/') {
            chars.next();
            depth -= 1;
        } else if depth == 0 && c == '-' && chars.peek() == Some(&'-') {
            for c in chars.by_ref() {
                if c == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if depth == 0 {
            out.push(c);
        }
    }
    out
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

/// The file `proof_verify` compiles: the locked header, the proof inside a section of its own (its `open`s end with
/// it), then the locked statement checked against the proved theorem and its axioms printed.
fn verify_source(p: &Project, body: &str, disproof: bool) -> String {
    let name = if disproof { format!("{}_false", p.theorem) } else { p.theorem.clone() };
    let statement = if disproof { format!("¬ ({})", p.statement) } else { p.statement.clone() };
    format!(
        "{}\n\nsection BlaProof\n{}\nend BlaProof\n\n-- bla: the locked statement\nexample : {statement} := _root_.{name}\n\n#print axioms _root_.{name}\n",
        p.header.trim(),
        body.trim()
    )
}

// ---------------------------------------------------------------------------------------------------------------
// Projects: a locked statement and a ledger.

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Project {
    slug: String,
    title: String,
    header: String,
    theorem: String,
    statement: String,
    sha256: String,
    created: String,
    #[serde(default)]
    verdict: Option<String>,
}

impl Project {
    fn challenge(&self) -> String {
        format!("{}\n\ntheorem {} : {} := by\n  sorry\n", self.header.trim(), self.theorem, self.statement)
    }
    fn dir(&self) -> PathBuf {
        projects_dir().join(&self.slug)
    }
    fn save(&self) -> Result<(), String> {
        std::fs::create_dir_all(self.dir()).map_err(|e| e.to_string())?;
        std::fs::write(self.dir().join("project.json"), serde_json::to_string_pretty(self).unwrap()).map_err(|e| e.to_string())
    }
    fn record(&self, entry: Value) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.dir().join("ledger.jsonl")) {
            let mut entry = entry;
            entry["at"] = json!(util::timestamp());
            let _ = writeln!(f, "{entry}");
        }
    }
    fn ledger(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir().join("ledger.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
    /// The statement as locked: Challenge.lean must still hash to what was recorded.
    fn intact(&self) -> bool {
        std::fs::read(self.dir().join("Challenge.lean")).map(|b| hex(&Sha256::digest(&b)) == self.sha256).unwrap_or(false)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn slugify(text: &str) -> String {
    let mut slug: String = text.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let slug = slug.trim_matches('-').chars().take(40).collect::<String>();
    if slug.is_empty() { "proof".into() } else { slug }
}

fn projects() -> Vec<Project> {
    let mut list: Vec<Project> = std::fs::read_dir(projects_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path().join("project.json")).ok()?).ok())
        .collect();
    list.sort_by(|a, b| b.created.cmp(&a.created));
    list
}

fn project(slug: &str) -> Result<Project, String> {
    let all = projects();
    let found = if slug.is_empty() { all.first() } else { all.iter().find(|p| p.slug == slug) };
    found.cloned().ok_or_else(|| {
        if all.is_empty() {
            "No proof projects yet: lock a statement with proof_start first.".to_string()
        } else {
            format!("No project {slug:?}. Projects: {}", all.iter().map(|p| p.slug.as_str()).collect::<Vec<_>>().join(", "))
        }
    })
}

fn valid_ident(name: &str) -> bool {
    !name.is_empty()
        && name.split('.').all(|part| {
            let mut c = part.chars();
            c.next().is_some_and(|f| f.is_alphabetic() || f == '_') && c.all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '\'')
        })
}

// ---------------------------------------------------------------------------------------------------------------
// Tools.

fn s<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or_default().trim()
}

struct LeanCheck;

impl Tool for LeanCheck {
    fn name(&self) -> &str {
        "lean_check"
    }
    fn description(&self) -> &str {
        "Compile Lean 4 code against Mathlib and return Lean's errors, warnings and the number of sorries. Start the code \
         with `import Mathlib` (added when no import is given). Unsolved goals appear in the errors; put `trace_state`, \
         `sorry` or `?_` where you want to see the goal, and use #check, #eval or `exact?`/`apply?` to explore."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "code": {"type": "string", "description": "A whole Lean file"},
            "timeout_seconds": {"type": "integer", "description": "Default 300"}
        }, "required": ["code"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn summary(&self, args: &Value) -> String {
        format!("{} lines", s(args, "code").lines().count())
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let code = s(args, "code");
        if code.is_empty() {
            return ToolOutput::err("Give code.");
        }
        let code = if code.lines().any(|l| l.trim_start().starts_with("import ")) { code.to_string() } else { format!("{DEFAULT_HEADER}\n\n{code}") };
        let timeout = Duration::from_secs(args["timeout_seconds"].as_u64().unwrap_or(300).clamp(10, 3600));
        match lean_run(&code, timeout, ctx.cancel) {
            Err(e) => ToolOutput::err(e),
            Ok(r) => {
                let head = if r.ok { format!("ok, {} sorr{}", r.sorries, if r.sorries == 1 { "y" } else { "ies" }) } else { "errors".to_string() };
                let (text, _) = util::truncate_tail(&r.messages, 300, 30_000);
                ToolOutput { content: format!("{head}\n{text}").trim().to_string(), is_error: !r.ok }
            }
        }
    }
}

struct LeanSearch;

impl Tool for LeanSearch {
    fn name(&self) -> &str {
        "lean_search"
    }
    fn description(&self) -> &str {
        "Search Mathlib's sources for declarations. `query` is words that must all appear in a declaration's name or \
         first line (case-insensitive, e.g. `prime dvd mul`, `Finset sum_range`), or a regular expression with regex=true. \
         Returns file:line and the declaration's first lines."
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
            return ToolOutput::err("Mathlib isn't set up: /proof setup installs it.");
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

struct MathPython;

/// Whether math_python runs without network and writing only its own folder.
fn sandboxed() -> bool {
    cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").is_file() || cfg!(target_os = "linux") && which("bwrap").is_some()
}

impl Tool for MathPython {
    fn name(&self) -> &str {
        "math_python"
    }
    fn description(&self) -> &str {
        "Run Python for numerical and symbolic experiments: sympy, numpy, scipy, mpmath and z3 are installed. No network; \
         print what you want to see. Use it to test conjectures on small cases and hunt counterexamples, never as a proof."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "code": {"type": "string"},
            "timeout_seconds": {"type": "integer", "description": "Default 60"}
        }, "required": ["code"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        if sandboxed() { Kind::Read } else { Kind::Exec }
    }
    fn summary(&self, args: &Value) -> String {
        util::clip(s(args, "code").lines().next().unwrap_or_default(), 60).to_string()
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let python = if python_ready() { venv_python() } else {
            match which("python3").or_else(|| which("python")) {
                Some(p) => p,
                None => return ToolOutput::err("No Python: /proof setup installs one with sympy, numpy, scipy, mpmath and z3."),
            }
        };
        let dir = std::env::temp_dir().join(format!("bla-math-{}", util::random_hex(8)));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return ToolOutput::err(e.to_string());
        }
        let dir = util::real_path(&dir);
        let script = dir.join("main.py");
        if let Err(e) = std::fs::write(&script, s(args, "code")) {
            return ToolOutput::err(e.to_string());
        }
        let py = python.display().to_string();
        let home = util::real_path(&std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()));
        let venv = util::real_path(&root().join("venv"));
        let mut cmd = if cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").is_file() {
            // No network, no writes outside the scratch folder, and no reading the user's home (keys, chats,
            // histories): Python may read itself, its environment and the scratch folder, nothing else private.
            let mut allowed = vec![dir.clone(), venv.clone()];
            if let Ok(real_py) = std::fs::canonicalize(&python) {
                if real_py.starts_with(&home) {
                    if let Some(prefix) = real_py.parent().and_then(Path::parent) {
                        allowed.push(prefix.to_path_buf());
                    }
                }
            }
            let allow: String = allowed.iter().map(|p| format!(" (subpath \"{}\")", p.display())).collect();
            let profile = format!(
                "(version 1)(allow default)(deny network*)(deny file-write*)(allow file-write* (subpath \"{}\") (literal \"/dev/null\") (literal \"/dev/stdout\") (literal \"/dev/stderr\"))(deny file-read* (subpath \"{}\"))(allow file-read*{})",
                dir.display(),
                home.display(),
                allow
            );
            let mut c = Command::new("/usr/bin/sandbox-exec");
            c.args(["-p", &profile, &py, "-I", "-B", "main.py"]);
            c
        } else if let (true, Some(bwrap)) = (cfg!(target_os = "linux"), which("bwrap")) {
            // No network, no session bus and no home folder: the home is covered by an empty tmpfs, then the
            // scratch folder and the Python environment are bound back in.
            let d = dir.display().to_string();
            let mut c = Command::new(bwrap);
            c.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]);
            if home.is_dir() {
                let h = home.display().to_string();
                c.args(["--tmpfs", &h]);
                let v = venv.display().to_string();
                if venv.is_dir() && venv.starts_with(&home) {
                    c.args(["--ro-bind", &v, &v]);
                }
            }
            c.args(["--bind", &d, &d, "--unshare-net", "--die-with-parent", "--chdir", &d, &py, "-I", "-B", "main.py"]);
            c.env_remove("DBUS_SESSION_BUS_ADDRESS").env_remove("XDG_RUNTIME_DIR");
            c
        } else {
            let mut c = Command::new(&py);
            c.args(["-I", "-B", "main.py"]);
            c
        };
        cmd.current_dir(&dir).env("MPLBACKEND", "Agg");
        let timeout = Duration::from_secs(args["timeout_seconds"].as_u64().unwrap_or(60).clamp(1, 1800));
        let done = util::run(cmd, &[], timeout, ctx.cancel);
        let _ = std::fs::remove_dir_all(&dir);
        match done {
            Err(e) => ToolOutput::err(format!("could not run Python: {e}")),
            Ok(d) => {
                let text = format!("{}{}", String::from_utf8_lossy(&d.stdout), String::from_utf8_lossy(&d.stderr));
                let (text, _) = util::truncate_tail(text.trim(), 400, 30_000);
                match d.code {
                    Some(0) => ToolOutput::ok(if text.is_empty() { "(no output; print what you want to see)".into() } else { text }),
                    Some(c) => ToolOutput::err(format!("exit {c}\n{text}")),
                    None => ToolOutput::err(format!("stopped after {} s\n{text}", timeout.as_secs())),
                }
            }
        }
    }
}

struct ProofStart;

impl Tool for ProofStart {
    fn name(&self) -> &str {
        "proof_start"
    }
    fn description(&self) -> &str {
        "Lock the statement to prove, once the user has agreed that the Lean statement says what they mean. It must \
         compile (checked here as `theorem NAME : STATEMENT := by sorry`). Afterwards the statement can't change: \
         Challenge.lean is kept with its SHA-256 and proof_verify checks every proof against it."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "title": {"type": "string", "description": "Short name of the problem"},
            "theorem": {"type": "string", "description": "Lean name of the theorem, e.g. sum_cubes"},
            "statement": {"type": "string", "description": "The proposition only, e.g. ∀ n : ℕ, ∑ i in Finset.range (n+1), i^3 = (n*(n+1)/2)^2"},
            "header": {"type": "string", "description": "Imports and opens before it; default `import Mathlib`"}
        }, "required": ["title", "theorem", "statement"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        s(args, "theorem").to_string()
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let theorem = s(args, "theorem");
        let statement = s(args, "statement");
        if !valid_ident(theorem) {
            return ToolOutput::err("theorem must be a Lean name such as sum_cubes.");
        }
        if statement.is_empty() {
            return ToolOutput::err("Give the statement.");
        }
        let header = match s(args, "header") { "" => DEFAULT_HEADER, h => h };
        if forbidden_word(header).is_some_and(|w| w != "import") || forbidden_word(statement).is_some() {
            return ToolOutput::err("The header and statement may not contain sorry, axioms, notation or macros.");
        }
        let title = match s(args, "title") { "" => theorem, t => t };
        let mut slug = slugify(title);
        if projects_dir().join(&slug).exists() {
            slug = format!("{slug}-{}", util::random_hex(4));
        }
        let mut p = Project {
            slug,
            title: title.into(),
            header: header.into(),
            theorem: theorem.into(),
            statement: statement.into(),
            sha256: String::new(),
            created: util::timestamp(),
            verdict: None,
        };
        let challenge = p.challenge();
        match lean_run(&challenge, Duration::from_secs(600), ctx.cancel) {
            Err(e) => return ToolOutput::err(e),
            Ok(r) if !r.ok => return ToolOutput::err(format!("The statement doesn't compile:\n{}", r.messages)),
            Ok(_) => {}
        }
        p.sha256 = hex(&Sha256::digest(challenge.as_bytes()));
        if let Err(e) = p.save().and_then(|_| std::fs::write(p.dir().join("Challenge.lean"), &challenge).map_err(|e| e.to_string())) {
            return ToolOutput::err(e);
        }
        p.record(json!({"kind": "locked", "summary": format!("{} : {}", p.theorem, p.statement), "sha256": p.sha256, "model": current_model()}));
        ToolOutput::ok(format!(
            "Locked as project {} (Challenge.lean, sha256 {}).\nProve `theorem {} : {}` and check it with proof_verify; \
             if it is false, prove `theorem {}_false : ¬ ({})` instead and verify with disproof=true.",
            p.slug, &p.sha256[..16], p.theorem, p.statement, p.theorem, p.statement
        ))
    }
}

struct ProofStatus;

impl Tool for ProofStatus {
    fn name(&self) -> &str {
        "proof_status"
    }
    fn description(&self) -> &str {
        "The locked statement of a proof project (the newest when no project is given), its verdict and its ledger of attempts."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"project": {"type": "string"}}})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        match project(s(args, "project")) {
            Err(e) => ToolOutput::err(e),
            Ok(p) => ToolOutput::ok(describe(&p, true)),
        }
    }
}

fn describe(p: &Project, with_ledger: bool) -> String {
    let mut text = format!(
        "{} ({}): {}\n{}\ntheorem {} : {}\nverdict: {}{}",
        p.title,
        p.slug,
        p.dir().display(),
        p.header.trim(),
        p.theorem,
        p.statement,
        p.verdict.as_deref().unwrap_or("open"),
        if p.intact() { "" } else { "\nWARNING: Challenge.lean no longer matches its SHA-256" }
    );
    if with_ledger {
        let ledger = p.ledger();
        let tail = &ledger[ledger.len().saturating_sub(30)..];
        if !tail.is_empty() {
            text.push_str("\n\nLedger:");
            for e in tail {
                text.push_str(&format!("\n- [{}] {}", e["kind"].as_str().unwrap_or("?"), e["summary"].as_str().unwrap_or_default()));
            }
        }
    }
    text
}

struct ProofRecord;

impl Tool for ProofRecord {
    fn name(&self) -> &str {
        "proof_record_attempt"
    }
    fn description(&self) -> &str {
        "Write to a proof project's ledger what an approach did, so it isn't repeated: kind failed, partial, \
         strategy_refuted, lemma (a proved helper, with its Lean code) or note, and a specific summary (the tactic, the \
         lemma, the goal it got stuck on)."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "project": {"type": "string"},
            "kind": {"type": "string", "enum": ["failed", "partial", "strategy_refuted", "lemma", "note"]},
            "summary": {"type": "string"},
            "code": {"type": "string"}
        }, "required": ["kind", "summary"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        s(args, "kind").to_string()
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        match project(s(args, "project")) {
            Err(e) => ToolOutput::err(e),
            Ok(p) => {
                p.record(json!({"kind": s(args, "kind"), "summary": s(args, "summary"), "code": s(args, "code")}));
                ToolOutput::ok(format!("Recorded in {}.", p.slug))
            }
        }
    }
}

struct ProofVerify;

impl Tool for ProofVerify {
    fn name(&self) -> &str {
        "proof_verify"
    }
    fn description(&self) -> &str {
        "The only way to settle a proof project. Give the Lean code (no imports: the locked header is used) that proves \
         `theorem NAME : STATEMENT`, or with disproof=true `theorem NAME_false : ¬ (STATEMENT)`, plus any helper lemmas \
         before it. It passes when Lean compiles it with no sorry, the locked statement checks against the theorem, and \
         the axioms are only propext, Quot.sound and Classical.choice. Only then may you say the statement is proved."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "project": {"type": "string"},
            "code": {"type": "string"},
            "disproof": {"type": "boolean"}
        }, "required": ["code"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        if args["disproof"].as_bool() == Some(true) { "disproof".into() } else { "proof".into() }
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let mut p = match project(s(args, "project")) {
            Ok(p) => p,
            Err(e) => return ToolOutput::err(e),
        };
        let disproof = args["disproof"].as_bool().unwrap_or(false);
        let code = unwrap_saved(s(args, "code"));
        let code = code.as_str();
        match verify(&p, code, disproof, ctx.cancel) {
            Err(reason) => {
                p.record(json!({"kind": "verify_failed", "summary": util::clip(&reason, 300)}));
                ToolOutput::err(format!("Not accepted: {reason}"))
            }
            Ok(axioms) => {
                let verdict = if disproof { "disproved" } else { "proved" };
                let file = if disproof { "Disproof.lean" } else { "Proof.lean" };
                // A settled project keeps the file that settled it: checking it again (for a paper) changes nothing.
                let settled = p.verdict.is_some() && p.dir().join(file).is_file();
                if !settled {
                    let _ = std::fs::write(p.dir().join(file), verify_source(&p, code, disproof));
                }
                p.verdict = Some(verdict.into());
                let _ = p.save();
                p.record(json!({"kind": verdict, "model": current_model(), "summary": format!("accepted; axioms: {}", if axioms.is_empty() { "none".into() } else { axioms.join(", ") })}));
                ToolOutput::ok(format!(
                    "ACCEPTED: {} is {verdict}. The kernel checked it against the locked statement; axioms: {}. Saved as {}.\n\
                     Show the user the proof and its idea, then offer to write a paper about it: they type /proof paper {}.",
                    p.theorem,
                    if axioms.is_empty() { "none".into() } else { axioms.join(", ") },
                    p.dir().join(file).display(),
                    p.slug
                ))
            }
        }
    }
}

/// The proof itself when a model sends a file proof_verify saved before (import, `section BlaProof`, the locked
/// statement's check): wrapped again, it would nest and pile a second check under the first.
fn unwrap_saved(code: &str) -> String {
    let body = code.split("-- bla: the locked statement").next().unwrap_or(code);
    body.lines()
        .filter(|l| {
            let t = l.trim();
            !(t.starts_with("import ") || t == "section BlaProof" || t == "end BlaProof")
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Every check of a proof; the axioms on success, the reason otherwise.
fn verify(p: &Project, code: &str, disproof: bool, cancel: &AtomicBool) -> Result<Vec<String>, String> {
    if !p.intact() {
        return Err("Challenge.lean was changed after it was locked; the project can't be verified.".into());
    }
    if code.is_empty() {
        return Err("no code given".into());
    }
    if let Some(word) = forbidden_word(code) {
        return Err(format!("the proof contains `{word}`, which isn't allowed (no sorry, axioms, notation, macros or imports)"));
    }
    let name = if disproof { format!("{}_false", p.theorem) } else { p.theorem.clone() };
    let r = lean_run(&verify_source(p, code, disproof), Duration::from_secs(1800), cancel)?;
    if !r.ok {
        return Err(format!("Lean reports errors:\n{}", util::truncate_tail(&r.messages, 200, 20_000).0));
    }
    if r.sorries > 0 {
        return Err("the proof still uses sorry".into());
    }
    let axioms = axioms_of(&r.messages, &name).ok_or_else(|| format!("#print axioms gave no answer for {name}:\n{}", r.messages))?;
    let extra: Vec<&String> = axioms.iter().filter(|a| !ALLOWED_AXIOMS.contains(&a.as_str())).collect();
    if !extra.is_empty() {
        return Err(format!("it depends on axioms beyond Lean's standard three: {}", extra.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    }
    Ok(axioms)
}

struct PaperWrite;

/// The files a paper is made of, written into the project's `paper/` folder and nowhere else.
const PAPER_FILES: &[&str] = &["paper.tex", "refs.bib", "README.md", "referee.md"];

impl Tool for PaperWrite {
    fn name(&self) -> &str {
        "proof_paper_write"
    }
    fn description(&self) -> &str {
        "Write one file of a proved project's paper into its paper/ folder: paper.tex (the LaTeX source), refs.bib, \
         README.md (a plain summary) or referee.md (a referee's report). Send the whole file each time."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "project": {"type": "string"},
            "file": {"type": "string", "enum": PAPER_FILES},
            "content": {"type": "string"}
        }, "required": ["file", "content"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        s(args, "file").to_string()
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let p = match project(s(args, "project")) {
            Ok(p) => p,
            Err(e) => return ToolOutput::err(e),
        };
        let file = s(args, "file");
        if !PAPER_FILES.contains(&file) {
            return ToolOutput::err(format!("file must be one of {}", PAPER_FILES.join(", ")));
        }
        let dir = p.dir().join("paper");
        let path = dir.join(file);
        match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, args["content"].as_str().unwrap_or_default())) {
            Ok(()) => {
                p.record(json!({"kind": "paper", "summary": format!("wrote {file}")}));
                ToolOutput::ok(format!("Wrote {}", path.display()))
            }
            Err(e) => ToolOutput::err(e.to_string()),
        }
    }
}

struct PaperBuild;

impl Tool for PaperBuild {
    fn name(&self) -> &str {
        "proof_paper_build"
    }
    fn description(&self) -> &str {
        "Typeset a project's paper/paper.tex into paper.pdf (tectonic, else pdflatex) and return the errors and warnings, \
         or where the PDF is. The Lean files are copied next to it as Challenge.lean and Proof.lean."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"project": {"type": "string"}}})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn run(&self, args: &Value, ctx: &ToolCtx) -> ToolOutput {
        let p = match project(s(args, "project")) {
            Ok(p) => p,
            Err(e) => return ToolOutput::err(e),
        };
        let dir = p.dir().join("paper");
        if !dir.join("paper.tex").is_file() {
            return ToolOutput::err("No paper.tex yet: write it with proof_paper_write.");
        }
        for f in ["Challenge.lean", "Proof.lean", "Disproof.lean"] {
            let _ = std::fs::copy(p.dir().join(f), dir.join(f));
        }
        let Some(engine) = tex_engine() else {
            return ToolOutput::err("No TeX engine: /proof setup paper installs tectonic. paper.tex is kept as it is.");
        };
        let tectonic = engine.file_stem().is_some_and(|n| n == "tectonic");
        let mut cmd = Command::new(&engine);
        if tectonic {
            cmd.args(["--keep-logs", "paper.tex"]);
        } else {
            cmd.args(["-interaction=nonstopmode", "-halt-on-error", "paper.tex"]);
        }
        cmd.current_dir(&dir);
        let done = match util::run(cmd, &[], Duration::from_secs(600), ctx.cancel) {
            Ok(d) => d,
            Err(e) => return ToolOutput::err(format!("could not run {}: {e}", engine.display())),
        };
        let out = format!("{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
        let notable: Vec<&str> =
            out.lines().filter(|l| l.contains("error") || l.contains("Error") || l.starts_with('!') || l.contains("Undefined") || l.contains("warning")).take(60).collect();
        let pdf = dir.join("paper.pdf");
        if done.code == Some(0) && pdf.is_file() {
            p.record(json!({"kind": "paper", "summary": "built paper.pdf"}));
            ToolOutput::ok(format!("Built {}{}", pdf.display(), if notable.is_empty() { String::new() } else { format!("\nWarnings:\n{}", notable.join("\n")) }))
        } else {
            ToolOutput::err(format!("The PDF wasn't made:\n{}", if notable.is_empty() { util::truncate_tail(&out, 60, 8000).0 } else { notable.join("\n") }))
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The plugin and /proof.

const GUIDE: &str = "You are proving a theorem in Lean 4 with Mathlib. Work like this:

1. Formalize. Write the statement in Lean and check it compiles with lean_check (`theorem name : statement := by sorry`). \
Write big operators in current Mathlib syntax (`∑ i ∈ Finset.range n, f i`, not the old `∑ i in`). Look names up with lean_search; check that it isn't vacuous (hypotheses that can't hold, a wrong type such as ℕ subtraction \
or division) with an `example` that instantiates it. Show the user the Lean statement next to their words and ask them to \
confirm it, unless they already gave Lean code. Then lock it with proof_start.
2. Explore. Test small cases with math_python (sympy, numpy, mpmath, z3) to see whether it is even true. If it looks false, \
find a counterexample and prove the negation instead (proof_verify with disproof=true).
3. Prove. Build the proof up with lean_check: try automation first (simp, omega, linarith, nlinarith, positivity, norm_num, \
decide, aesop, exact?), then split it into lemmas, each with a sorry, and fill them one at a time. After every dead end, \
proof_record_attempt with the specific reason, and read proof_status before choosing a new approach so you don't repeat one. \
Never give up after one or two tries, and never 'prove' an infinite claim by checking finitely many cases.
4. Settle it only with proof_verify. Until it says ACCEPTED, the statement is not proved, whatever lean_check showed. \
Then show the user the final proof and explain its idea in a few sentences.

Use only these tools for Lean and Python, not bash: they know where Lean and Mathlib are.";

/// The paper, after proof-finder's Phase C, as a swarm: an author, referees on other models, revisions until they agree.
const PAPER_GUIDE: &str = "Write a short mathematical paper about this verified result. The result is settled: don't run proof_verify again or change the project's Lean files, only read them. First a draft, fast, by yourself \
on the chat's model (deepseek-v4.1-flash-at-hzdr by default), then referees on other models.
1. Draft it yourself now, without a swarm: write paper/paper.tex with proof_paper_write — a LaTeX article with title, \
abstract, introduction, the statement in mathematical notation, the proof written for people (following the Lean proof's \
structure: its lemmas become lemmas), a section on the formal verification (the Lean statement verbatim in a listing, Lean \
and Mathlib, the axioms it depends on, that the kernel checked it against the locked statement), and references (refs.bib) \
only to works you are sure exist. Use standard packages (amsmath, amsthm, amssymb, hyperref, listings) and plain ASCII in \
listings. Run proof_paper_build until it compiles, and write README.md, a plain-language summary. Tell the user where the \
draft is.
2. Then referee it with a swarm: two referees on other models (alias-large and alias-huge), read-only, who read \
paper/paper.tex against Challenge.lean and Proof.lean in the project folder line by line: every claim must match what Lean \
proved, the statement must be exactly the locked one (no stronger claim), nothing unproved may be stated as a theorem, every \
citation must be real, and the authorship note and the Blablador acknowledgement are there as required. Each posts its verdict on the board: accept, or the list of required changes, and writes referee.md \
through you (post it; you save it with proof_paper_write).
3. Revise the paper yourself after each round and rebuild it, until both referees accept; at most 4 rounds, then report \
what is still disputed. Remove the referees, tell the user where paper.pdf is and summarize the reports.";

/// The model answering now, so the ledger can say which model locked and proved what (the paper names them).
static MODEL: Mutex<String> = Mutex::new(String::new());

fn current_model() -> String {
    MODEL.lock().unwrap().clone()
}

/// Who the paper is by: the person the apps greet. `BLA_AUTHOR_NAME` (the apps pass the name they greet with), else
/// the Blablador Token Generator's name for the key (`/api/v1/user`, as the apps ask), on Blablador only.
fn author_name(endpoint: &str, key: &str) -> Option<String> {
    if let Some(name) = std::env::var("BLA_AUTHOR_NAME").ok().map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
        return Some(name);
    }
    if endpoint.trim_end_matches('/') != crate::config::DEFAULT_ENDPOINT {
        return None;
    }
    let key = crate::secret::api_key().filter(|k| !k.trim().is_empty()).unwrap_or_else(|| key.to_string());
    if key.is_empty() {
        return None;
    }
    // The fixed token generator: BLABLADOR_TOKEN_GENERATOR is for the hand-off, before there is a key, and
    // must not redirect a request that carries one.
    let url = format!("{}/api/v1/user", blablador_models::TOKEN_GENERATOR);
    let agent = crate::http::agent(Duration::from_secs(10), Some(Duration::from_secs(10)));
    let response = crate::http::check(agent.get(&url).header("Authorization", &format!("Bearer {key}")).call()).ok()?;
    blablador_models::token_user_name(&crate::http::text(response).ok()?)
}

/// The models the ledger says worked on the project, each with the dates it did.
fn models_used(p: &Project) -> Vec<String> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for e in p.ledger() {
        let (Some(model), Some(at)) = (e["model"].as_str().filter(|m| !m.is_empty()), e["at"].as_str()) else { continue };
        let day = at.get(..10).unwrap_or(at).to_string();
        if !seen.iter().any(|(m, d)| m == model && *d == day) {
            seen.push((model.to_string(), day));
        }
    }
    seen.into_iter().map(|(m, d)| format!("{m} ({d})")).collect()
}

/// What the paper must say about who wrote it and how Blablador is acknowledged
/// (sdlaml.pages.jsc.fz-juelich.de/ai/guides/blablador_acknowledgements).
fn authorship(author: Option<&str>, models: &[String]) -> String {
    let models = if models.is_empty() { "the models named in the ledger".to_string() } else { models.join(", ") };
    format!(
        "Authorship and acknowledgement (required):
- Author: {}. A language model is never an author.
- Right under the author, a note (\\thanks or a remark): \"The proof was written and proved by Helmholtz Blablador and \
checked by the Lean 4 kernel; the paper was drafted by Blablador.\"
- An Acknowledgements section before the references with exactly this sentence: \"The authors gratefully acknowledge the use \
of Helmholtz Blablador, the large language model service operated by the Jülich Supercomputing Centre (JSC) at \
Forschungszentrum Jülich, and the computing time on the JUWELS Booster supercomputer through which its models are served.\" \
Add the partner site when a model ran there (a name ending in -at-hzdr ran at HZDR, Helmholtz-Zentrum Dresden-Rossendorf), \
then name the models by their real names and dates of use and what each did: {models}; and cite \
\\url{{https://sdlaml.pages.jsc.fz-juelich.de/ai/guides/blablador_acknowledgements}}.
- README.md says the same in one paragraph.",
        author.map(|a| a.to_string()).unwrap_or_else(|| "the user (ask for their name if you don't know it)".into())
    )
}

pub struct Proof {
    setup: Arc<Mutex<SetupState>>,
    endpoint: String,
    key: String,
}

impl Proof {
    pub fn new(endpoint: &str, key: String) -> Proof {
        Proof { setup: Arc::default(), endpoint: endpoint.to_string(), key }
    }

    fn start_setup(&self) -> String {
        let mut state = self.setup.lock().unwrap();
        if state.running {
            return format!("Setup is already running. /proof status shows how far it is; the log is {}.", setup_log().display());
        }
        let steps = plan();
        if steps.is_empty() {
            return "Lean, Mathlib and Python are all installed. /proof THEOREM to start.".into();
        }
        state.running = true;
        state.finished = None;
        let shared = self.setup.clone();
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
        text.push_str(&format!(
            "Mathlib's cache is several gigabytes, so this takes a while. /proof status shows progress; the log is {}.",
            setup_log().display()
        ));
        text
    }

    fn start_setup_paper(&self) -> String {
        let Some(step) = paper_plan() else { return "A TeX engine is installed: /proof paper SLUG.".into() };
        let mut state = self.setup.lock().unwrap();
        if state.running {
            return "Setup is already running; /proof status shows how far it is.".into();
        }
        state.running = true;
        state.finished = None;
        let shared = self.setup.clone();
        std::thread::spawn(move || {
            let result = install_tex(&AtomicBool::new(false));
            log(&match &result {
                Ok(()) => "tectonic is installed.".to_string(),
                Err(e) => format!("Setup failed: {e}"),
            });
            let mut state = shared.lock().unwrap();
            state.running = false;
            state.finished = Some(result);
        });
        format!("Installing in the background: {}: {}. /proof status shows when it's done.", step.what, step.how)
    }

    fn status(&self) -> String {
        let state = self.setup.lock().unwrap();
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
            "Lean (lake): {}\nMathlib: {} (in {})\nPython for math_python: {}{}\nmath_python sandbox: {}\nTeX for papers: {}\nProjects in {}: {}",
            lake().map(|p| p.display().to_string()).unwrap_or("no".into()),
            yes(mathlib_ready()),
            match own_base() {
                Some(theirs) => format!("{}, yours, named by BLA_PROOF_BASE", theirs.display()),
                None => base_dir().display().to_string(),
            },
            yes(python_ready()),
            if python_ready() { String::new() } else { " (the system python3 is used without sympy etc.)".into() },
            yes(sandboxed()),
            tex_engine().map(|p| p.display().to_string()).unwrap_or("no (/proof setup paper)".into()),
            projects_dir().display(),
            projects().len()
        ));
        text
    }
}

/// Setup in the foreground, for a bla that ends when its one command does (the apps run it that way).
fn setup_now(paper: bool) -> Result<CommandResult, String> {
    let cancel = AtomicBool::new(false);
    let result = if paper { install_tex(&cancel) } else { install(&cancel) };
    result.map(|()| {
        CommandResult::Output(if paper { "tectonic is installed.".into() } else { "Lean, Mathlib and Python are installed. /proof STATEMENT to start.".into() })
    })
}

impl Plugin for Proof {
    fn name(&self) -> &str {
        "proof"
    }
    fn description(&self) -> &str {
        "Lean 4 theorem proving with Mathlib: /proof, lean_check, lean_search, math_python, proof_verify"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(LeanCheck),
            Arc::new(LeanSearch),
            Arc::new(MathPython),
            Arc::new(ProofStart),
            Arc::new(ProofStatus),
            Arc::new(ProofRecord),
            Arc::new(ProofVerify),
            Arc::new(PaperWrite),
            Arc::new(PaperBuild),
        ]
    }
    fn before_request(&self, ctx: &Ctx, _: &mut Vec<Message>) -> bool {
        *MODEL.lock().unwrap() = ctx.model.to_string();
        false
    }
    fn commands(&self) -> Vec<CommandSpec> {
        vec![CommandSpec {
            name: "proof".into(),
            help: "STATEMENT: prove (or disprove) it in Lean 4; /proof swarm STATEMENT with several provers; /proof paper SLUG \
                   writes a refereed paper; /proof setup installs Lean and Mathlib (setup paper: tectonic); /proof status, /proof list"
                .into(),
        }]
    }
    fn command(&self, ctx: &Ctx, name: &str, args: &str, _: &mut Vec<Message>) -> Option<Result<CommandResult, String>> {
        if name != "proof" {
            return None;
        }
        let args = args.trim();
        let out = |t: String| Some(Ok(CommandResult::Output(t)));
        let interactive = ctx.session.interactive;
        match args {
            "setup" | "install" if !interactive => return Some(setup_now(false)),
            "setup paper" | "install paper" if !interactive => return Some(setup_now(true)),
            "setup" | "install" => return out(self.start_setup()),
            "setup paper" | "install paper" => return out(self.start_setup_paper()),
            "status" => return out(self.status()),
            "author" => {
                return out(match author_name(&self.endpoint, &self.key) {
                    Some(name) => format!("Papers are by {name} (set BLA_AUTHOR_NAME to change it)."),
                    None => "No name found: the Blablador Token Generator didn't give one for this key. Set BLA_AUTHOR_NAME.".into(),
                })
            }
            "list" => {
                let list = projects();
                return out(if list.is_empty() {
                    "No proof projects yet.".into()
                } else {
                    list.iter().map(|p| format!("{} [{}] {}", p.slug, p.verdict.as_deref().unwrap_or("open"), p.title)).collect::<Vec<_>>().join("\n")
                });
            }
            _ => {}
        }
        if self.setup.lock().unwrap().running {
            return out(format!("Lean and Mathlib are still being installed.\n\n{}", self.status()));
        }
        if !ready() {
            return out(plan_text(&plan()));
        }
        if args.is_empty() {
            return out(format!(
                "Lean and Mathlib are ready. /proof STATEMENT (in words or Lean) to start; /proof continue NAME to resume one.\n\n{}",
                self.status()
            ));
        }
        if let Some(rest) = args.strip_prefix("paper").filter(|r| r.is_empty() || r.starts_with(' ')) {
            let mut words: Vec<&str> = rest.split_whitespace().collect();
            let tex_only = words.iter().any(|w| *w == "tex");
            words.retain(|w| *w != "tex");
            let p = match project(words.first().copied().unwrap_or("")) {
                Ok(p) => p,
                Err(e) => return Some(Err(e)),
            };
            if p.verdict.is_none() {
                return Some(Err(format!("{} isn't settled yet: a paper comes after proof_verify accepts it (/proof continue {}).", p.slug, p.slug)));
            }
            if !tex_only {
                if let Some(step) = paper_plan() {
                    return out(format!(
                        "A PDF needs a TeX engine, which isn't installed. /proof setup paper would install:\n  • {}: {}\n\
                         Or /proof paper {} tex writes only the LaTeX.",
                        step.what, step.how, p.slug
                    ));
                }
            }
            let author = author_name(&self.endpoint, &self.key);
            return Some(Ok(CommandResult::Prompt(format!(
                "{PAPER_GUIDE}\n\n{}{}\n\n{}\n\n{}\n\nThe project ({} in {}):\n{}",
                authorship(author.as_deref(), &models_used(&p)),
                if tex_only { "\nThere is no TeX engine: skip proof_paper_build and check the LaTeX by reading it." } else { "" },
                super::swarm::GUIDE,
                super::swarm::models_guide(),
                p.slug,
                p.dir().display(),
                describe(&p, true)
            ))));
        }
        if let Some(rest) = args.strip_prefix("swarm").filter(|r| r.is_empty() || r.starts_with(' ')).map(str::trim) {
            // There is one proof team, and it is the `proof` recipe. Briefing a coordinator to raise it from a
            // paragraph, when `/swarm recipe` raises it from the recipe itself and checks it first, was the same
            // command written twice with the weaker one better known.
            let task = match rest.strip_prefix("continue").map(str::trim) {
                Some(slug) => match project(slug) {
                    Ok(p) => p.slug,
                    Err(e) => return Some(Err(e)),
                },
                None => rest.to_string(),
            };
            let said = if task.is_empty() {
                "/swarm recipe proof STATEMENT puts a team on a theorem: two provers on different strategies, a reviewer that \
                 gates both, and a writer. /swarm recipes lists the teams."
                    .to_string()
            } else {
                format!(
                    "A team on a theorem is /swarm recipe proof — it raises the provers, the reviewer and the writer itself, and \
                     checks the team before anything starts. Run:\n\n  /swarm recipe proof {task}"
                )
            };
            return Some(Ok(CommandResult::Output(said)));
        }
        if let Some(slug) = args.strip_prefix("continue").map(str::trim) {
            return Some(project(slug).map(|p| {
                CommandResult::Prompt(format!("{GUIDE}\n\nContinue this locked project (skip step 1):\n{}", describe(&p, true)))
            }));
        }
        Some(Ok(CommandResult::Prompt(format!("{GUIDE}\n\nThe statement: {args}"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Project {
        Project {
            slug: "t".into(),
            title: "t".into(),
            header: "import Mathlib".into(),
            theorem: "two_add".into(),
            statement: "2 + 2 = 4".into(),
            sha256: String::new(),
            created: String::new(),
            verdict: None,
        }
    }

    #[test]
    fn forbidden_words_are_found_outside_comments_only() {
        assert_eq!(forbidden_word("theorem x : True := by sorry"), Some("sorry"));
        assert_eq!(forbidden_word("axiom cheat : False"), Some("axiom"));
        assert_eq!(forbidden_word("-- no sorry here\n/- nor axiom -/ theorem x : True := trivial"), None);
        assert_eq!(forbidden_word("theorem sorryless : True := trivial"), None);
        assert_eq!(forbidden_word("@[implemented_by f] def g := 1"), Some("implemented_by"));
    }

    #[test]
    fn axioms_are_read_from_print_axioms() {
        let m = "check.lean:1:0: info: 'two_add' depends on axioms: [propext, Classical.choice, Quot.sound]";
        assert_eq!(axioms_of(m, "two_add").unwrap(), vec!["propext", "Classical.choice", "Quot.sound"]);
        assert_eq!(axioms_of("'two_add' does not depend on any axioms", "two_add").unwrap(), Vec::<String>::new());
        assert!(axioms_of("nothing", "two_add").is_none());
        let m = "'x' depends on axioms: [sorryAx]";
        assert_eq!(axioms_of(m, "x").unwrap(), vec!["sorryAx"]);
    }

    #[test]
    fn the_locked_statement_is_checked_after_the_proof() {
        let p = sample();
        let src = verify_source(&p, "theorem two_add : 2 + 2 = 4 := by norm_num", false);
        assert!(src.starts_with("import Mathlib\n"));
        let body = src.find("section BlaProof").unwrap();
        let check = src.find("example : 2 + 2 = 4 := _root_.two_add").unwrap();
        assert!(body < check && src.contains("#print axioms _root_.two_add"));
        let src = verify_source(&p, "theorem two_add_false : ¬ (2 + 2 = 4) := by norm_num", true);
        assert!(src.contains("example : ¬ (2 + 2 = 4) := _root_.two_add_false"));
    }

    #[test]
    fn a_saved_proof_sent_again_is_not_wrapped_twice() {
        let p = sample();
        let saved = verify_source(&p, "theorem two_add : 2 + 2 = 4 := by norm_num", false);
        let body = unwrap_saved(&saved);
        assert_eq!(body, "theorem two_add : 2 + 2 = 4 := by norm_num");
        assert_eq!(verify_source(&p, &body, false), saved);
        assert_eq!(unwrap_saved("theorem x : True := trivial"), "theorem x : True := trivial");
    }

    #[test]
    fn names_and_slugs() {
        assert!(valid_ident("sum_cubes") && valid_ident("Nat.foo'") && !valid_ident("1x") && !valid_ident("a b"));
        assert_eq!(slugify("Sum of Cubes!"), "sum-of-cubes");
        assert_eq!(slugify("∑∑"), "proof");
    }

    #[test]
    fn search_finds_declarations_by_words() {
        let dir = std::env::temp_dir().join(format!("bla-proof-search-{}", util::random_hex(6)));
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
    fn the_paper_names_the_author_and_acknowledges_blablador() {
        let text = authorship(Some("Ada Lovelace"), &["deepseek-v4.1-flash-at-hzdr (2026-12-10)".into()]);
        assert!(text.contains("Author: Ada Lovelace"));
        assert!(text.contains("written and proved by Helmholtz Blablador"));
        assert!(text.contains("JUWELS Booster") && text.contains("HZDR") && text.contains("deepseek-v4.1-flash-at-hzdr (2026-12-10)"));
        assert!(text.contains("https://sdlaml.pages.jsc.fz-juelich.de/ai/guides/blablador_acknowledgements"));
        assert!(authorship(None, &[]).contains("ask for their name"));
    }

    #[test]
    fn the_first_proof_lists_what_it_would_install() {
        let text = plan_text(&[Step { what: "Lean 4 (elan, lean, lake)", how: "brew install elan-init".into() }]);
        assert!(text.contains("brew install elan-init") && text.contains("/proof setup"));
    }
}

/// The whole chain on this machine: installs what is missing into BLA_PROOF_HOME, locks a statement, accepts a real
/// proof and a disproof, and refuses sorry, a wrong statement and native_decide.
/// `BLA_PROOF_HOME=~/.bla/proof cargo test live_proof -- --ignored --nocapture`
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore]
    fn live_proof() {
        assert!(std::env::var_os("BLA_PROOF_HOME").is_some(), "set BLA_PROOF_HOME");
        let cancel = AtomicBool::new(false);
        eprintln!("plan: {:?}", plan());
        install(&cancel).unwrap();
        assert!(ready());
        let ctx = ToolCtx { cwd: Path::new("."), cancel: &cancel };
        let start = ProofStart.run(&json!({"title": "live sum", "theorem": "live_sum", "statement": "∀ n : ℕ, 2 * (∑ i ∈ Finset.range (n + 1), i) = n * (n + 1)"}), &ctx);
        assert!(!start.is_error, "{}", start.content);
        let slug = start.content.split_whitespace().nth(3).unwrap().to_string();
        let v = |code: &str, dis: bool| ProofVerify.run(&json!({"project": slug, "code": code, "disproof": dis}), &ctx);
        let bad = v("theorem live_sum : ∀ n : ℕ, 2 * (∑ i ∈ Finset.range (n + 1), i) = n * (n + 1) := by sorry", false);
        assert!(bad.is_error && bad.content.contains("sorry"), "{}", bad.content);
        let wrong = v("theorem live_sum : ∀ n : ℕ, n = n := fun _ => rfl", false);
        assert!(wrong.is_error, "{}", wrong.content);
        let good = v("theorem live_sum : ∀ n : ℕ, 2 * (∑ i ∈ Finset.range (n + 1), i) = n * (n + 1) := by\n  intro n\n  induction n with\n  | zero => simp\n  | succ k ih => rw [Finset.sum_range_succ, mul_add, ih]; ring", false);
        assert!(!good.is_error, "{}", good.content);
        let start = ProofStart.run(&json!({"title": "live false", "theorem": "live_false", "statement": "∀ n : ℕ, n ^ 2 ≠ 4"}), &ctx);
        let slug2 = start.content.split_whitespace().nth(3).unwrap().to_string();
        let nd = ProofVerify.run(&json!({"project": slug2, "code": "theorem live_false_false : ¬ (∀ n : ℕ, n ^ 2 ≠ 4) := by native_decide", "disproof": true}), &ctx);
        assert!(nd.is_error, "{}", nd.content);
        let dis = ProofVerify.run(&json!({"project": slug2, "code": "theorem live_false_false : ¬ (∀ n : ℕ, n ^ 2 ≠ 4) := fun h => h 2 (by norm_num)", "disproof": true}), &ctx);
        assert!(!dis.is_error, "{}", dis.content);
        let py = MathPython.run(&json!({"code": "import sympy, z3\nprint(sympy.isprime(2**61-1))\nimport urllib.request\ntry:\n  urllib.request.urlopen('https://example.com', timeout=5); print('NET')\nexcept Exception as e: print('nonet')\ntry:\n  open('/tmp/bla-escape','w'); print('WROTE')\nexcept Exception: print('nowrite')"}), &ctx);
        eprintln!("{}", py.content);
        assert!(py.content.contains("True") && py.content.contains("nonet") && py.content.contains("nowrite"));
        for slug in [slug, slug2] {
            let _ = std::fs::remove_dir_all(projects_dir().join(slug));
        }
    }
}

