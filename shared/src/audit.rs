//! A security audit by several models at once: what `bla audit` runs and what the desktop app will run, so the two
//! agree on who hunts, who checks, what counts as a finding and what the report says.
//!
//! The work is in phases. Scanners (when installed) give leads; one long-context model maps the code into a threat
//! model; hunters, each a different family on the same piece of code, look through one lens at a time; every finding
//! is then checked by two models that did not report it, from the code and the claim alone; split votes go to a judge.
//! A finding one model reports is a lead. One that two other families confirm from the code is a finding.
//!
//! Nothing here talks to the network or the disk: callers run the models and hand the answers in.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// What a model is trusted with in an audit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Hunts, verifies and judges.
    Core,
    /// Hunts only: its findings still need two core models to agree.
    Hunter,
    /// Never used: not a general coding model, too small, or a duplicate route.
    Excluded,
}

/// One model the audit knows about. `family` is the underlying model: two ids serving the same weights count as one
/// voice, or a finding could be "confirmed" by the model that made it up.
pub struct Entry {
    pub id: &'static str,
    pub family: &'static str,
    pub role: Role,
    /// Its context window in tokens, as served; the mapper wants the largest.
    pub context: u32,
    pub note: &'static str,
}

/// The curated roster, checked against Blablador's `/v1/models` and the models' published results on 2026-12-01.
/// **Update it when Blablador's models change**: `bla audit --models` lists chat models missing from it and roster
/// entries that are no longer served. Within a role, order is preference.
pub const ROSTER: &[Entry] = &[
    // Core: five families. Sources and scores in shared/AUDIT-MODELS.md.
    Entry { id: "deepseek-v4.1-flash-at-hzdr", family: "deepseek-v4.1-flash", role: Role::Core, context: 1_048_576, note: "DeepSeek V4.1 Flash: highest CyberGym (88.1), DeepSWE 74.2; the anchor" },
    Entry { id: "alias-deepseek-v41-flash-booster", family: "deepseek-v4.1-flash", role: Role::Core, context: 1_048_576, note: "the same DeepSeek on JUWELS Booster: a second route, one vote" },
    Entry { id: "alias-kimi-k31-pro", family: "kimi-k3.1", role: Role::Core, context: 1_048_576, note: "Kimi K3.1 Pro: strongest agentic coder (TB 4.0 67%); cyber training removed, so a better judge than hunter" },
    Entry { id: "alias-glm-5.3-flash", family: "glm-5.3", role: Role::Core, context: 202_752, note: "GLM-5.3 Flash: TB 2.1 84.3, family scores CyberGym 84.5" },
    Entry { id: "alias-mimo-v2.6-pro", family: "mimo-v2.6-pro", role: Role::Core, context: 262_144, note: "MiMo V2.6 Pro: DeepSWE 71.9, reasoning-heavy verifier" },
    Entry { id: "alias-mistral-large", family: "mistral-4-large", role: Role::Core, context: 524_288, note: "Mistral Large 4: DeepSWE 61.7, a European lineage for a second opinion" },
    // Extra hunters: they find, the core checks.
    Entry { id: "alias-kimi-k3-1m", family: "kimi-k3", role: Role::Hunter, context: 1_048_576, note: "Kimi K3 1M: CyberGym 80.0, whole-repo context" },
    Entry { id: "alias-mimo-v2.6-flash", family: "mimo-v2.6-flash", role: Role::Hunter, context: 262_144, note: "MiMo V2.6 Flash: CyberBench 75.4" },
    Entry { id: "alias-qwen3.8-flash-next", family: "qwen3.8-flash", role: Role::Hunter, context: 262_144, note: "Qwen 3.8 Flash Next: SWE-bench Pro 62.5" },
    Entry { id: "alias-qwen3.8-27b", family: "qwen3.8-27b", role: Role::Hunter, context: 262_144, note: "Qwen 3.8 27B dense: SWE-bench Pro 61.7, cheap" },
    Entry { id: "alias-qwen38-27b", family: "qwen3.8-27b", role: Role::Hunter, context: 262_144, note: "another route to Qwen 3.8 27B: one vote" },
    Entry { id: "Swift-Qwen3.8-27b", family: "qwen3.8-27b", role: Role::Hunter, context: 262_144, note: "another route to Qwen 3.8 27B: one vote" },
    Entry { id: "alias-hyper-arete", family: "hyper-arete", role: Role::Hunter, context: 131_072, note: "Hyper-Arete: recommended by the Blablador team, no public scores" },
    Entry { id: "alias-arete", family: "hyper-arete", role: Role::Hunter, context: 131_072, note: "the same model as Hyper-Arete: one vote" },
    Entry { id: "alias-science", family: "hydrogen", role: Role::Hunter, context: 131_072, note: "Hydrogen 1.0, scientific model: recommended by the Blablador team" },
    Entry { id: "alias-qwen38-quick", family: "qwen3.8-quick", role: Role::Hunter, context: 131_072, note: "quick Qwen 3.8 route: recommended by the Blablador team" },
    Entry { id: "alias-muse-spark", family: "muse-spark", role: Role::Hunter, context: 1_048_576, note: "Muse Spark Open 816B: no coding scores published, tool calls untested" },
    // Never: no code or security results, specialists, or compatibility names.
    Entry { id: "alias-fast", family: "fast", role: Role::Excluded, context: 0, note: "loops on multi-step work" },
    Entry { id: "alias-apertus-70b", family: "apertus", role: Role::Excluded, context: 0, note: "Apertus 1.5: no coding results, basic tool calls" },
    Entry { id: "alias-apertus", family: "apertus", role: Role::Excluded, context: 0, note: "Apertus" },
    Entry { id: "alias-aleph-kolibri-1", family: "kolibri", role: Role::Excluded, context: 0, note: "Kolibri: developer numbers only" },
    Entry { id: "alias-hyperqwen", family: "hyperqwen", role: Role::Excluded, context: 0, note: "nothing published" },
    Entry { id: "alias-hyperqwen-27b", family: "hyperqwen", role: Role::Excluded, context: 0, note: "nothing published" },
    Entry { id: "alias-medgemma", family: "medgemma", role: Role::Excluded, context: 0, note: "medical model" },
    Entry { id: "alias-eve", family: "eve", role: Role::Excluded, context: 0, note: "Earth observation model" },
    Entry { id: "gpt-3.5-turbo", family: "legacy", role: Role::Excluded, context: 0, note: "compatibility name, not a model choice" },
];

/// Ids that look like a chat model but must never join: research checkpoints and compatibility names.
fn excluded_by_name(id: &str) -> bool {
    let l = id.to_ascii_lowercase();
    l.contains("trustllm") || l.contains("medgemma") || l.contains("vggt") || l.contains("kolibri") || id.contains(' ')
}

/// A model the audit never uses: marked excluded in the roster, or excluded by its name. A team's planner, picking
/// models where no list is written, keeps to the same.
pub fn excluded(id: &str) -> bool {
    entry(id).is_some_and(|e| e.role == Role::Excluded) || excluded_by_name(id)
}

pub fn entry(id: &str) -> Option<&'static Entry> {
    ROSTER.iter().find(|e| e.id.eq_ignore_ascii_case(id))
}

/// The models an audit runs with.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Roster {
    /// Hunt, verify, judge; at least two families are needed to verify anything.
    pub core: Vec<String>,
    /// Hunt only.
    pub extra: Vec<String>,
    /// The longest-context model, for the map.
    pub mapper: String,
}

impl Roster {
    pub fn all(&self) -> Vec<String> {
        self.core.iter().chain(&self.extra).cloned().collect()
    }
}

/// The family a model id speaks for. Unknown ids are their own family.
pub fn family(id: &str) -> String {
    entry(id).map(|e| e.family.to_string()).unwrap_or_else(|| id.to_ascii_lowercase())
}

/// Picks the roster from what the endpoint serves. `asked` (from `--models`) replaces the curated core, keeping the
/// order given; `all` adds every other chat model as an extra hunter. One id per family.
pub fn roster(served: &[String], asked: &[String], all: bool, unavailable: &[String]) -> Roster {
    let up = |id: &str| served.iter().any(|s| s.eq_ignore_ascii_case(id)) && !unavailable.iter().any(|u| u.eq_ignore_ascii_case(id));
    let mut families: Vec<String> = Vec::new();
    let mut take = |id: &str, list: &mut Vec<String>| {
        let f = family(id);
        if up(id) && !families.contains(&f) {
            families.push(f);
            list.push(id.to_string());
        }
    };
    let mut r = Roster::default();
    if asked.is_empty() {
        for e in ROSTER.iter().filter(|e| e.role == Role::Core) {
            take(e.id, &mut r.core);
        }
    } else {
        for id in asked {
            take(id, &mut r.core);
        }
    }
    for e in ROSTER.iter().filter(|e| e.role == Role::Hunter) {
        take(e.id, &mut r.extra);
    }
    if all {
        for id in served {
            let curated = entry(id).is_some();
            // Plain names are mostly other routes of the aliases; the aliases are the stable handles.
            if !curated && id.starts_with("alias-") && crate::is_chat_capable(id) && !excluded_by_name(id) && !["alias-code", "alias-large", "alias-huge"].contains(&id.as_str()) {
                take(id, &mut r.extra);
            }
        }
    }
    // The first of the longest: ties go to the more trusted model, not whichever came last.
    r.mapper = r
        .all()
        .into_iter()
        .rev()
        .max_by_key(|id| entry(id).map(|e| e.context).unwrap_or(0))
        .unwrap_or_default();
    r
}

/// What `bla audit --models` reports: curated entries and their state, plus served chat models the table lacks.
pub fn roster_review(served: &[String]) -> (Vec<(&'static Entry, bool)>, Vec<String>) {
    let curated = ROSTER.iter().map(|e| (e, served.iter().any(|s| s.eq_ignore_ascii_case(e.id)))).collect();
    let unknown = served
        .iter()
        .filter(|id| crate::is_chat_capable(id) && entry(id).is_none() && !excluded_by_name(id))
        .filter(|id| !["alias-code", "alias-large", "alias-huge", "alias-fast"].contains(&id.as_str()))
        .cloned()
        .collect();
    (curated, unknown)
}

/// The lenses a hunter looks through, one per job, so a model reads a unit with one question in mind.
pub const LENSES: &[(&str, &str)] = &[
    ("injection", "injection of any kind: SQL, shell/command, code eval, template, LDAP/XPath, log and header injection, XSS and HTML/Markdown injection, unsafe deserialization, prompt injection reaching tools"),
    ("access", "authentication and authorization: missing or bypassable checks, IDOR, privilege escalation, session and token handling, CSRF, trust in client-supplied identity, confused deputies"),
    ("secrets", "secrets and cryptography: hard-coded keys and tokens, secrets in logs or URLs, weak or misused crypto (static IV/nonce, ECB, MD5/SHA1 for security, homemade crypto), bad randomness, missing TLS verification, insecure storage"),
    ("files", "files, paths and the network: path traversal and symlink escapes, zip slip, unsafe temp files and permissions, SSRF and redirects to private addresses, open redirects, unrestricted uploads"),
    ("memory", "memory and concurrency safety: unsafe/FFI code, buffer and integer overflows, use-after-free, TOCTOU races, unbounded allocation and other denial of service from input, panics reachable from input"),
    ("supply", "dependencies and build: vulnerable or unpinned dependencies, install scripts, CI workflows that run untrusted input (pull_request_target, script injection), update and download checks (signatures, checksums)"),
];

pub fn lens(name: &str) -> Option<&'static str> {
    LENSES.iter().find(|(n, _)| *n == name).map(|(_, d)| *d)
}

/// Where the code is: directories never worth reading and the files that are.
pub const SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "target", "build", "dist", "out", ".build", "Pods", "vendor", ".gradle", "DerivedData",
    "__pycache__", ".venv", "venv", ".next", ".idea", "Carthage", ".tox", "coverage",
];
const CODE_EXT: &[&str] = &[
    "rs", "swift", "kt", "kts", "java", "c", "h", "cc", "cpp", "hpp", "m", "mm", "go", "py", "rb", "php", "js", "mjs",
    "cjs", "ts", "tsx", "jsx", "cs", "scala", "sh", "bash", "zsh", "ps1", "sql", "lua", "pl", "ex", "exs", "dart",
    "vue", "svelte", "html", "xml", "plist", "entitlements", "yml", "yaml", "toml", "json", "gradle", "tf", "dockerfile",
];

pub fn is_code(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if name == "dockerfile" || name == "makefile" || name.ends_with(".lock") || name == "package-lock.json" {
        return name == "dockerfile" || name == "makefile";
    }
    name.rsplit_once('.').is_some_and(|(_, ext)| CODE_EXT.contains(&ext))
}

/// A piece of code one hunter reads in one job: files from one folder, up to a size a model reads properly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unit {
    pub name: String,
    pub files: Vec<String>,
    pub bytes: u64,
    /// From the map: higher is read first and by more models.
    #[serde(default)]
    pub priority: u32,
}

/// Groups files (relative paths with `/`, and sizes) into units of at most `max_bytes`, folder by folder. A file
/// larger than that is a unit by itself.
pub fn units(files: &[(String, u64)], max_bytes: u64) -> Vec<Unit> {
    let mut by_dir: BTreeMap<String, Vec<(String, u64)>> = BTreeMap::new();
    for (path, size) in files {
        let dir = path.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_else(|| ".".into());
        by_dir.entry(dir).or_default().push((path.clone(), *size));
    }
    let mut out = Vec::new();
    for (dir, mut list) in by_dir {
        list.sort();
        let mut current: Vec<String> = Vec::new();
        let mut size = 0;
        let mut part = 1;
        let mut flush = |current: &mut Vec<String>, size: &mut u64, part: &mut u32| {
            if !current.is_empty() {
                let name = if *part == 1 { dir.clone() } else { format!("{dir} ({part})") };
                out.push(Unit { name, files: std::mem::take(current), bytes: *size, priority: 0 });
                *size = 0;
                *part += 1;
            }
        };
        for (path, s) in list {
            if size + s > max_bytes && !current.is_empty() {
                flush(&mut current, &mut size, &mut part);
            }
            current.push(path);
            size += s;
        }
        flush(&mut current, &mut size, &mut part);
    }
    out
}

/// Takes the map's priorities (`[{"path": …, "priority": 1-5}]`): a unit gets the highest that matches one of its
/// files or folders. Units are then sorted, most important first.
pub fn prioritise(units: &mut [Unit], map: &Value) {
    let list = map["priorities"].as_array().cloned().unwrap_or_default();
    for u in units.iter_mut() {
        for p in &list {
            let path = p["path"].as_str().unwrap_or_default().trim_matches('/');
            let level = p["priority"].as_u64().unwrap_or(3) as u32;
            if !path.is_empty() && u.files.iter().any(|f| f == path || f.starts_with(&format!("{path}/")) || u.name.starts_with(path)) {
                u.priority = u.priority.max(level);
            }
        }
    }
    units.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.name.cmp(&b.name)));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub fn parse(s: &str) -> Severity {
        match s.trim().to_ascii_lowercase().as_str() {
            "critical" => Severity::Critical,
            "high" => Severity::High,
            "medium" | "moderate" => Severity::Medium,
            "low" => Severity::Low,
            _ => Severity::Info,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Severity::Critical => "critical",
            Severity::High => "high",
            Severity::Medium => "medium",
            Severity::Low => "low",
            Severity::Info => "info",
        }
    }
    fn sarif(self) -> &'static str {
        match self {
            Severity::Critical | Severity::High => "error",
            Severity::Medium => "warning",
            _ => "note",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Confirmed,
    Rejected,
    Unsure,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Vote {
    pub model: String,
    pub verdict: Verdict,
    pub reason: String,
    /// A verifier may correct the severity it was given.
    #[serde(default)]
    pub severity: Option<Severity>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Not yet checked.
    Open,
    Confirmed,
    Rejected,
    /// The verifiers split; a judge decides.
    Disputed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub title: String,
    pub severity: Severity,
    #[serde(default)]
    pub cwe: String,
    pub file: String,
    pub line: u32,
    /// How attacker-controlled input gets from where it enters to where it hurts.
    pub path: String,
    /// The lines that show it.
    pub evidence: String,
    #[serde(default)]
    pub exploit: String,
    #[serde(default)]
    pub fix: String,
    pub lens: String,
    /// Every model that reported it, first one first.
    pub finders: Vec<String>,
    #[serde(default)]
    pub votes: Vec<Vote>,
    pub status: Status,
    #[serde(default)]
    pub judge: Option<Vote>,
}

impl Finding {
    pub fn confidence(&self) -> f32 {
        let yes = self.votes.iter().filter(|v| v.verdict == Verdict::Confirmed).count() as f32;
        let all = self.votes.len().max(1) as f32;
        let judged = match &self.judge {
            Some(j) if j.verdict == Verdict::Confirmed => 0.5,
            _ => 0.0,
        };
        (yes / all * 0.7 + (self.finders.len().min(3) as f32 - 1.0) * 0.1 + judged).min(1.0)
    }
}

/// The JSON a model's answer ends with: the last ```json fence, else the last balanced `{…}` or `[…]`.
pub fn extract_json(text: &str) -> Option<Value> {
    let mut best = None;
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let body_start = after.find('\n').map(|n| n + 1).unwrap_or(0);
        let Some(end) = after[body_start..].find("```") else { break };
        if let Ok(v) = serde_json::from_str::<Value>(after[body_start..body_start + end].trim()) {
            best = Some(v);
        }
        rest = &after[body_start + end + 3..];
    }
    if best.is_some() {
        return best;
    }
    // No fence: try from each opening bracket, latest first.
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate().rev() {
        if b == b'{' || b == b'[' {
            let mut de = serde_json::Deserializer::from_str(&text[i..]).into_iter::<Value>();
            if let Some(Ok(v)) = de.next() {
                if v.is_object() || v.is_array() {
                    // Keep going back while an enclosing value also parses: we want the outermost.
                    best = Some(v);
                    continue;
                }
            }
            if best.is_some() {
                break;
            }
        }
    }
    best
}

fn s(v: &Value, key: &str) -> String {
    match &v[key] {
        Value::String(t) => t.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// A hunter's findings. A finding without a file, a line and evidence is dropped: it is a guess, and checking guesses
/// is where audits spend their money.
pub fn parse_findings(answer: &str, finder: &str, lens: &str, known_files: &[String]) -> Vec<Finding> {
    let Some(v) = extract_json(answer) else { return Vec::new() };
    let list = v["findings"].as_array().cloned().or_else(|| v.as_array().cloned()).unwrap_or_default();
    list.iter()
        .filter_map(|f| {
            let file = s(f, "file").trim_start_matches("./").to_string();
            let line = f["line"].as_u64().or_else(|| s(f, "line").split(['-', ':']).next()?.parse().ok())? as u32;
            let evidence = s(f, "evidence");
            if file.is_empty() || line == 0 || evidence.len() < 8 {
                return None;
            }
            if !known_files.is_empty() && !known_files.iter().any(|k| k == &file || k.ends_with(&format!("/{file}"))) {
                return None;
            }
            let file = known_files.iter().find(|k| *k == &file || k.ends_with(&format!("/{file}"))).cloned().unwrap_or(file);
            Some(Finding {
                id: String::new(),
                title: s(f, "title"),
                severity: Severity::parse(&s(f, "severity")),
                cwe: s(f, "cwe"),
                file,
                line,
                path: s(f, "path"),
                evidence,
                exploit: s(f, "exploit"),
                fix: s(f, "fix"),
                lens: lens.to_string(),
                finders: vec![finder.to_string()],
                votes: Vec::new(),
                status: Status::Open,
                judge: None,
            })
        })
        .collect()
}

fn words(t: &str) -> Vec<String> {
    t.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() > 3)
        .map(String::from)
        .collect()
}

fn same_issue(a: &Finding, b: &Finding) -> bool {
    if a.file != b.file || a.line.abs_diff(b.line) > 5 {
        return false;
    }
    if !a.cwe.is_empty() && a.cwe == b.cwe {
        return true;
    }
    let (wa, wb) = (words(&a.title), words(&b.title));
    let shared = wa.iter().filter(|w| wb.contains(w)).count();
    shared * 2 >= wa.len().min(wb.len()).max(1)
}

/// Merges reports of the same issue (same file, lines within 5, same CWE or a similar title): the finders add up,
/// the highest severity stays. Ids are given in order, `F1`, `F2`…, keeping ids already given.
pub fn dedupe(findings: Vec<Finding>) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    for f in findings {
        if let Some(existing) = out.iter_mut().find(|e| same_issue(e, &f)) {
            for m in f.finders {
                if !existing.finders.contains(&m) {
                    existing.finders.push(m);
                }
            }
            existing.severity = existing.severity.max(f.severity);
            if existing.exploit.is_empty() {
                existing.exploit = f.exploit;
            }
            if existing.fix.is_empty() {
                existing.fix = f.fix;
            }
        } else {
            out.push(f);
        }
    }
    let mut next = out.iter().filter_map(|f| f.id.strip_prefix('F')?.parse::<u32>().ok()).max().unwrap_or(0);
    for f in out.iter_mut().filter(|f| f.id.is_empty()) {
        next += 1;
        f.id = format!("F{next}");
    }
    out
}

pub fn parse_vote(answer: &str, model: &str) -> Option<Vote> {
    let v = extract_json(answer)?;
    let verdict = match s(&v, "verdict").to_ascii_lowercase().as_str() {
        "confirmed" | "confirm" | "true" | "valid" | "real" => Verdict::Confirmed,
        "rejected" | "reject" | "false" | "invalid" | "false_positive" | "false positive" => Verdict::Rejected,
        _ => Verdict::Unsure,
    };
    let severity = Some(s(&v, "severity")).filter(|t| !t.is_empty()).map(|t| Severity::parse(&t));
    Some(Vote { model: model.to_string(), verdict, reason: s(&v, "reason"), severity })
}

/// The status the votes give: two confirmations and no rejection confirm, two rejections and no confirmation reject;
/// anything else, including too few answers, is for the judge.
pub fn decide(votes: &[Vote]) -> Status {
    let yes = votes.iter().filter(|v| v.verdict == Verdict::Confirmed).count();
    let no = votes.iter().filter(|v| v.verdict == Verdict::Rejected).count();
    match (yes, no) {
        (y, 0) if y >= 2 => Status::Confirmed,
        (0, n) if n >= 2 => Status::Rejected,
        _ => Status::Disputed,
    }
}

/// The severity after the votes: the median of what the finders and the confirming verifiers said.
pub fn settled_severity(f: &Finding) -> Severity {
    let mut all = vec![f.severity];
    all.extend(f.votes.iter().filter(|v| v.verdict == Verdict::Confirmed).filter_map(|v| v.severity));
    all.sort();
    all[all.len() / 2]
}

/// Who checks a finding: core models of other families than the one that reported it first, the least busy first.
/// A family that found the same issue on its own may check it: an obvious bug is found by nearly every family, and
/// excluding them all left nobody to check exactly the findings that matter most.
pub fn verifiers(f: &Finding, core: &[String], load: &BTreeMap<String, usize>, n: usize) -> Vec<String> {
    let finder_families: Vec<String> = f.finders.first().map(|m| family(m)).into_iter().collect();
    let mut candidates: Vec<&String> = core.iter().filter(|m| !finder_families.contains(&family(m))).collect();
    candidates.sort_by_key(|m| load.get(*m).copied().unwrap_or(0));
    candidates.into_iter().take(n).cloned().collect()
}

const READ_ONLY: &str = "You are part of a read-only security audit. Read files with your tools; never change, create or \
delete a file, never run the project's code, its tests or anything that installs or downloads. Reading commands (rg, grep, \
sed -n, ls, git log/show/blame) are fine.";

pub fn map_prompt(tree: &str, manifests: &str) -> String {
    format!(
        "{READ_ONLY}\n\nMap this codebase for a security audit. You see its file list and its manifests and READMEs below; read \
more with your tools if you need to.\n\nReport, as JSON in a ```json fence at the end:\n\
{{\"summary\": \"what it is and what it runs on, 2-4 sentences\",\n \"entry_points\": [\"where untrusted input arrives: endpoints, \
CLI args, files opened, IPC, URLs, network replies, model output that drives tools…\"],\n \"trust_boundaries\": [\"…\"],\n \
\"assets\": [\"what an attacker wants: keys, user data, code execution…\"],\n \"priorities\": [{{\"path\": \"file or folder\", \
\"priority\": 1-5, \"why\": \"…\"}}]}}\nGive priority 5 to code that parses untrusted input, runs commands, handles keys or \
crosses a trust boundary, and 1 to tests and generated code.\n\nFiles:\n{tree}\n\nManifests and READMEs:\n{manifests}"
    )
}

pub fn hunt_prompt(unit: &Unit, lens_name: &str, threat_model: &str, leads: &[String]) -> String {
    let lens_text = lens(lens_name).unwrap_or(lens_name);
    let leads = if leads.is_empty() {
        String::new()
    } else {
        format!("\n\nScanner leads in these files (check each, report only the real ones):\n- {}", leads.join("\n- "))
    };
    let threat_model = if threat_model.trim().is_empty() { String::new() } else { format!("Threat model of the project:\n{}\n\n", threat_model.trim()) };
    format!(
        "{READ_ONLY}\n\nYou are hunting for exploitable vulnerabilities. Lens: {lens_text}.\n\n{threat_model}\
Read every one of these files in full (and whatever they call into, when you need it to follow the data):\n- {}{leads}\n\n\
Report only issues of this lens: other hunters read the same files for the other kinds, so a finding outside \
the lens is work done twice. Report only what you can show from the code: where attacker-controlled data comes from, the path it takes, and the line where \
it does harm. No style issues, no 'consider adding validation', no issues that need the attacker to already control the \
machine. Zero findings is a good answer when the code is sound.\n\nEnd with a ```json fence:\n\
{{\"findings\": [{{\"title\": \"…\", \"severity\": \"critical|high|medium|low\", \"cwe\": \"CWE-78\", \"file\": \"path as listed\", \
\"line\": 123, \"path\": \"source → … → sink\", \"evidence\": \"the exact lines, quoted\", \"exploit\": \"how to trigger it\", \
\"fix\": \"the smallest fix\"}}]}}",
        unit.files.join("\n- ")
    )
}

/// The verifier gets the claim and the code, not the finder's reasoning, so it judges the code and isn't anchored.
pub fn verify_prompt(f: &Finding) -> String {
    format!(
        "{READ_ONLY}\n\nA security claim about this codebase needs checking. Be sceptical: most automated findings are false \
positives. Open the file, read the code around the line and follow the data back to its source and forward to the sink. \
Check whether an attacker can really control the input, whether something on the way already validates, escapes or \
restricts it, and whether the impact is real.\n\nClaim: {}\nWeakness: {}\nWhere: {}:{}\nClaimed path: {}\n\n\
End with a ```json fence: {{\"verdict\": \"confirmed|rejected|unsure\", \"severity\": \"critical|high|medium|low\", \
\"reason\": \"two or three sentences that cite the lines\"}}",
        f.title,
        if f.cwe.is_empty() { "-" } else { &f.cwe },
        f.file,
        f.line,
        f.path
    )
}

pub fn judge_prompt(f: &Finding) -> String {
    let votes: Vec<String> = f
        .votes
        .iter()
        .enumerate()
        .map(|(i, v)| format!("Reviewer {} said {:?}: {}", i + 1, v.verdict, v.reason))
        .collect();
    format!(
        "{READ_ONLY}\n\nReviewers disagree about a security finding. Read the code yourself and decide.\n\nClaim: {}\nWeakness: {}\n\
Where: {}:{}\nClaimed path: {}\nEvidence given:\n{}\n\n{}\n\nEnd with a ```json fence: {{\"verdict\": \"confirmed|rejected\", \
\"severity\": \"critical|high|medium|low\", \"reason\": \"what settles it, citing lines\"}}",
        f.title,
        if f.cwe.is_empty() { "-" } else { &f.cwe },
        f.file,
        f.line,
        f.path,
        f.evidence,
        votes.join("\n")
    )
}

/// How well each model's findings held up, kept across audits: the next roster can lean on the ones that are right.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub reported: u32,
    pub confirmed: u32,
    pub rejected: u32,
    /// Verifications it gave that matched the final status.
    #[serde(default)]
    pub agreed: u32,
    #[serde(default)]
    pub disagreed: u32,
}

impl Track {
    pub fn precision(&self) -> Option<f32> {
        let decided = self.confirmed + self.rejected;
        (decided >= 3).then(|| self.confirmed as f32 / decided as f32)
    }
}

/// Adds an audit's outcome to the record.
pub fn record(tracks: &mut BTreeMap<String, Track>, findings: &[Finding]) {
    for f in findings {
        let status = final_status(f);
        for m in &f.finders {
            let t = tracks.entry(m.clone()).or_default();
            t.reported += 1;
            match status {
                Status::Confirmed => t.confirmed += 1,
                Status::Rejected => t.rejected += 1,
                _ => {}
            }
        }
        for v in &f.votes {
            let t = tracks.entry(v.model.clone()).or_default();
            match (status, v.verdict) {
                (Status::Confirmed, Verdict::Confirmed) | (Status::Rejected, Verdict::Rejected) => t.agreed += 1,
                (Status::Confirmed, Verdict::Rejected) | (Status::Rejected, Verdict::Confirmed) => t.disagreed += 1,
                _ => {}
            }
        }
    }
}

/// The status after the judge, if there was one.
pub fn final_status(f: &Finding) -> Status {
    match (&f.status, &f.judge) {
        (Status::Disputed, Some(j)) if j.verdict == Verdict::Confirmed => Status::Confirmed,
        (Status::Disputed, Some(j)) if j.verdict == Verdict::Rejected => Status::Rejected,
        (s, _) => *s,
    }
}

/// The confirmed findings, most severe and most certain first.
pub fn ranked(findings: &[Finding]) -> Vec<&Finding> {
    let mut list: Vec<&Finding> = findings.iter().filter(|f| final_status(f) == Status::Confirmed).collect();
    list.sort_by(|a, b| {
        settled_severity(b)
            .cmp(&settled_severity(a))
            .then(b.confidence().partial_cmp(&a.confidence()).unwrap_or(std::cmp::Ordering::Equal))
    });
    list
}

pub struct Summary<'a> {
    pub target: &'a str,
    pub date: &'a str,
    pub threat_model: &'a str,
    pub roster: &'a Roster,
    pub units: usize,
    pub jobs: usize,
    pub tokens: u64,
    /// The planner's unified fix plan, empty when there was none (then the hunters' own fixes are used).
    pub fix_plan: &'a str,
}

pub fn report_markdown(s: &Summary, findings: &[Finding]) -> String {
    let confirmed = ranked(findings);
    let disputed: Vec<&Finding> = findings.iter().filter(|f| final_status(f) == Status::Disputed).collect();
    let rejected = findings.iter().filter(|f| final_status(f) == Status::Rejected).count();
    let mut out = format!(
        "# Security audit of {}\n\n{} · {} confirmed, {} undecided, {} rejected as false positives · {} units, {} model jobs, {} tokens\n\n\
Core models: {}  \nExtra hunters: {}\n\nEvery confirmed finding was reported by at least one model and confirmed from the code by \
two models of other families (or by a judge when they split). This is a code review by language models, not a proof: check each \
finding before acting on it, and don't read the absence of a finding as the absence of a flaw.\n\n## Threat model\n\n{}\n\n## Confirmed\n\n",
        s.target,
        s.date,
        confirmed.len(),
        disputed.len(),
        rejected,
        s.units,
        s.jobs,
        s.tokens,
        s.roster.core.join(", "),
        if s.roster.extra.is_empty() { "none".to_string() } else { s.roster.extra.join(", ") },
        s.threat_model.trim()
    );
    if confirmed.is_empty() {
        out.push_str("None.\n\n");
    }
    for f in &confirmed {
        out.push_str(&finding_markdown(f));
    }
    if !disputed.is_empty() {
        out.push_str("## Undecided\n\nThe models could not agree on these; they are worth a human look.\n\n");
        for f in &disputed {
            out.push_str(&finding_markdown(f));
        }
    }
    if !confirmed.is_empty() || !disputed.is_empty() {
        // Four backticks, because the findings' evidence inside has fences of three.
        out.push_str(&format!(
            "## Fix it all\n\nOne prompt for bla, Blablador's coding agent, started in the project's folder (or the Mac app's agent mode on that \
folder): copy the block and paste it.\n\n````markdown\n{}\n````\n",
            fix_prompt(s.target, &confirmed, &disputed, s.fix_plan).trim()
        ));
    }
    out
}

/// What the planner is asked: every finding to fix, so it can see shared causes and the order that breaks nothing.
pub fn plan_prompt(confirmed: &[&Finding], undecided: &[&Finding]) -> String {
    let list = |fs: &[&Finding]| fs.iter().map(|f| format!("- {} {} `{}:{}` {} — path: {} — suggested fix: {}", f.id, settled_severity(f).name(), f.file, f.line, f.title, f.path, if f.fix.is_empty() { "-" } else { &f.fix })).collect::<Vec<_>>().join("\n");
    format!(
        "{READ_ONLY}\n\nA security audit of this codebase confirmed the findings below. Read the code around each one and write one \
unified fix plan a developer (or a coding agent) can carry out in one go:\n\
- group findings with a shared root cause and fix that cause once (one validation helper, one safe wrapper) instead of patching each line;\n\
- for each change say the file, the function, and exactly what the code should do instead, with a short code sketch where it helps;\n\
- order the changes so nothing breaks in between, and say which tests to add to prove each fix;\n\
- keep behaviour that is meant to stay; don't refactor what isn't involved.\n\
Write Markdown with a section per change, referring to findings by id (F1, F2…). Don't repeat the findings themselves.\n\n\
Confirmed:\n{}\n\nUndecided (only check these; fix one only if the code shows it is real):\n{}",
        list(confirmed),
        if undecided.is_empty() { "none".to_string() } else { list(undecided) }
    )
}

/// The prompt to paste into a coding agent: what to fix, each finding once, and the plan.
pub fn fix_prompt(target: &str, confirmed: &[&Finding], undecided: &[&Finding], plan: &str) -> String {
    let item = |f: &&Finding| {
        format!(
            "### {} · {} · `{}:{}` — {}\n- Problem: {}\n- Evidence:\n```\n{}\n```\n- Suggested fix: {}\n",
            f.id,
            settled_severity(f).name(),
            f.file,
            f.line,
            f.title,
            f.path,
            f.evidence.trim(),
            if f.fix.is_empty() { "work out the smallest fix that removes the cause" } else { &f.fix }
        )
    };
    let mut out = format!(
        "Fix the security problems a multi-model audit found in this project ({target}). For each one: read the code first and \
make sure the problem is real here, then fix its cause with the smallest change that keeps intended behaviour, and add a test \
that fails before the fix and passes after. Group fixes that share a cause. Don't change unrelated code. When done, run the \
project's tests and list what you changed per finding id.\n\n## Confirmed findings\n\n"
    );
    for f in confirmed {
        out.push_str(&item(f));
        out.push('\n');
    }
    if !undecided.is_empty() {
        out.push_str("## Undecided findings: check each, fix only if real, and say which you skipped and why\n\n");
        for f in undecided {
            out.push_str(&item(f));
            out.push('\n');
        }
    }
    if !plan.trim().is_empty() {
        out.push_str("## Plan\n\n");
        out.push_str(plan.trim());
        out.push('\n');
    }
    out
}

fn finding_markdown(f: &Finding) -> String {
    // One line for the checks, not every model's reasoning: those are in the models' traces.
    let names = |verdict: Verdict| f.votes.iter().filter(|v| v.verdict == verdict).map(|v| v.model.as_str()).collect::<Vec<_>>().join(", ");
    let mut checks = Vec::new();
    for (verdict, word) in [(Verdict::Confirmed, "confirmed by"), (Verdict::Rejected, "rejected by"), (Verdict::Unsure, "unsure:")] {
        let who = names(verdict);
        if !who.is_empty() {
            checks.push(format!("{word} {who}"));
        }
    }
    if let Some(j) = &f.judge {
        checks.push(format!("judge {} ({}): {}", j.model, format!("{:?}", j.verdict).to_lowercase(), j.reason));
    }
    format!(
        "### {} · {} — {}\n\n`{}:{}`{} · confidence {:.0}% · found by {}\n\n**Path:** {}\n\n```\n{}\n```\n\n{}{}**Checks:** {}\n\n",
        f.id,
        settled_severity(f).name(),
        f.title,
        f.file,
        f.line,
        if f.cwe.is_empty() { String::new() } else { format!(" · {}", f.cwe) },
        f.confidence() * 100.0,
        f.finders.join(", "),
        f.path,
        f.evidence.trim(),
        if f.exploit.is_empty() { String::new() } else { format!("**Exploit:** {}\n\n", f.exploit) },
        if f.fix.is_empty() { String::new() } else { format!("**Fix:** {}\n\n", f.fix) },
        if checks.is_empty() { "none".to_string() } else { checks.join(" · ") }
    )
}

/// SARIF 2.1.0, for GitHub code scanning and editors: confirmed findings only.
pub fn report_sarif(findings: &[Finding], version: &str) -> Value {
    let results: Vec<Value> = ranked(findings)
        .iter()
        .map(|f| {
            serde_json::json!({
                "ruleId": if f.cwe.is_empty() { f.lens.clone() } else { f.cwe.clone() },
                "level": settled_severity(f).sarif(),
                "message": {"text": format!("{} — {}", f.title, f.path)},
                "locations": [{"physicalLocation": {"artifactLocation": {"uri": f.file}, "region": {"startLine": f.line}}}],
                "properties": {"severity": settled_severity(f).name(), "confidence": f.confidence(), "finders": f.finders, "id": f.id}
            })
        })
        .collect();
    serde_json::json!({
        "version": "2.1.0",
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "runs": [{"tool": {"driver": {"name": "bla audit", "version": version, "informationUri": "https://github.com/surak/blablador-ios"}}, "results": results}]
    })
}

/// The same tool call (name and what it was on) this many times in one job means the model is going round in a
/// circle: one audit's model read the same file 525 times in three hours, and the audit waited for it.
pub const LOOP_LIMIT: u32 = 40;

/// Counts a job's tool calls and says when one has come back `LOOP_LIMIT` times.
#[derive(Default)]
pub struct LoopGuard {
    counts: std::collections::HashMap<String, u32>,
}

impl LoopGuard {
    /// Notes a call; true once it is looping.
    pub fn see(&mut self, name: &str, summary: &str) -> bool {
        let n = self.counts.entry(format!("{name}\u{0}{summary}")).or_default();
        *n += 1;
        *n >= LOOP_LIMIT
    }
}

/// True when a job failed because the connection did (VPN dropped, Wi-Fi gone, a gateway timing out), not because
/// the model is broken: the job is tried again once the network is back, and the model stays in the audit.
pub fn is_network_error(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    [
        "network error", "connection broke", "timed out", "timeout", "connection refused", "connection reset",
        "connection closed", "connection aborted", "broken pipe", "dns", "failed to lookup", "no route to host",
        "network is unreachable", "host is down", "http 502", "http 503", "http 504", "status code 502",
        "status code 503", "status code 504", "bad gateway", "service unavailable", "gateway timeout",
        // ureq 3's words for the same things.
        "host not found", "connection failed", "reading stalled",
    ]
    .iter()
    .any(|m| e.contains(m))
}

/// True when a job failed because the gateway refused a request over its rate limit (HTTP 429), not because the
/// model is broken: the model is only busy for a while, so it is waited for or skipped, never set aside.
pub fn is_rate_limit(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    ["rate limit", "rate-limit", "ratelimit", "http 429", "status code 429", "too many requests"].iter().any(|m| e.contains(m))
}

/// Seconds to wait before trying again after `failures` network errors in a row: 5, 10, 20, 40, then every 60.
pub fn network_backoff(failures: u32) -> u64 {
    (5u64 << failures.saturating_sub(1).min(4)).min(60)
}

/// How long a job may run before an idle model from another family starts the same job as well, the first answer
/// winning: three times the median of the jobs this stage has finished, between 5 and 30 minutes; 15 minutes before
/// any has finished. A model reasoning in circles keeps streaming, so no silence limit or loop guard catches it.
pub fn race_after(finished_secs: &[u64]) -> u64 {
    if finished_secs.is_empty() {
        return 15 * 60;
    }
    let mut d = finished_secs.to_vec();
    d.sort_unstable();
    (d[d.len() / 2] * 3).clamp(5 * 60, 30 * 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a team's planner keeps to when it picks models: the roster's exclusions and the names the audit never takes.
    #[test]
    fn excluded_models_are_the_rosters_and_the_names_it_never_takes() {
        assert!(excluded("alias-fast") && excluded("alias-medgemma") && excluded("gpt-3.5-turbo"));
        assert!(excluded("some-trustllm-checkpoint") && excluded("01 - A model - with spaces"));
        assert!(!excluded("alias-kimi-k31-pro") && !excluded("deepseek-v4.1-flash-at-hzdr") && !excluded("alias-large"));
    }

    #[test]
    fn ureq_3_network_errors_count_as_network_errors() {
        for e in ["host not found", "connection failed", "body data reading stalled", "timeout: per read", "io: Connection reset by peer"] {
            assert!(is_network_error(e), "{e}");
        }
        for e in ["bad uri: x", "too many redirects", "invalid proxy url"] {
            assert!(!is_network_error(e), "{e}");
        }
    }

    #[test]
    fn a_refusal_over_the_rate_limit_is_not_a_broken_model() {
        // What bla's openai plugin says on a 429, and how other layers put it.
        for e in ["Rate limit reached for alias-fast. Try again in 30s. (Too Many Requests)", "HTTP 429: slow down", "status code 429", "429 Too Many Requests"] {
            assert!(is_rate_limit(e), "{e}");
        }
        for e in ["HTTP 500: internal error", "model not found", "connection refused", "HTTP 401: invalid key", "went round in circles"] {
            assert!(!is_rate_limit(e), "{e}");
        }
        // A rate limit is not a network error: the connection is fine, the model is busy.
        assert!(!is_network_error("Rate limit reached for alias-fast. Try again in 30s."));
    }

    #[test]
    fn a_slow_job_is_raced_after_three_typical_ones() {
        assert_eq!(race_after(&[]), 900);
        assert_eq!(race_after(&[10, 20, 30]), 300);
        assert_eq!(race_after(&[200, 240, 9000]), 720);
        assert_eq!(race_after(&[5000]), 1800);
    }

    fn served(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn one_voice_per_family_and_only_what_is_served() {
        let r = roster(
            &served(&["deepseek-v4.1-flash-at-hzdr", "alias-deepseek-v41-flash-booster", "alias-glm-5.3-flash", "alias-kimi-k3-1m", "alias-medgemma"]),
            &[],
            false,
            &[],
        );
        assert_eq!(r.core, ["deepseek-v4.1-flash-at-hzdr", "alias-glm-5.3-flash"]);
        assert_eq!(r.extra, ["alias-kimi-k3-1m"]);
        assert_eq!(r.mapper, "deepseek-v4.1-flash-at-hzdr");
        // Down: the other route of the same model takes over.
        let r = roster(&served(&["deepseek-v4.1-flash-at-hzdr", "alias-deepseek-v41-flash-booster"]), &[], false, &served(&["deepseek-v4.1-flash-at-hzdr"]));
        assert_eq!(r.core, ["alias-deepseek-v41-flash-booster"]);
    }

    #[test]
    fn all_adds_new_aliases_but_not_specialists() {
        let r = roster(&served(&["alias-glm-5.3-flash", "alias-new-coder", "alias-medgemma", "trustllm-v2-8b-sft", "02 - Something"]), &[], true, &[]);
        assert_eq!(r.extra, ["alias-new-coder"]);
        let (_, unknown) = roster_review(&served(&["alias-new-coder", "alias-glm-5.3-flash", "alias-flux2"]));
        assert_eq!(unknown, ["alias-new-coder"]);
    }

    #[test]
    fn units_stay_in_their_folder_and_size() {
        let files = served(&["src/a.rs", "src/b.rs", "src/c.rs", "lib/x.py"]);
        let sized: Vec<(String, u64)> = files.into_iter().zip([40, 40, 40, 10]).collect();
        let u = units(&sized, 100);
        assert_eq!(u.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(), ["lib", "src", "src (2)"]);
        assert_eq!(u[1].files, ["src/a.rs", "src/b.rs"]);
        let mut u = u;
        prioritise(&mut u, &serde_json::json!({"priorities": [{"path": "src/c.rs", "priority": 5}]}));
        assert_eq!(u[0].name, "src (2)");
    }

    #[test]
    fn reads_json_from_answers() {
        assert_eq!(extract_json("Looked.\n```json\n{\"findings\": []}\n```").unwrap()["findings"], serde_json::json!([]));
        assert_eq!(extract_json("verdict: {\"verdict\": \"rejected\", \"reason\": \"x {y}\"} done").unwrap()["verdict"], "rejected");
        assert!(extract_json("nothing here").is_none());
    }

    #[test]
    fn findings_need_a_place_and_evidence() {
        let answer = r#"```json
{"findings": [
 {"title": "Command injection", "severity": "high", "cwe": "CWE-78", "file": "a.rs", "line": 12, "path": "arg → sh", "evidence": "Command::new(\"sh\").arg(x)"},
 {"title": "Maybe XSS", "severity": "low", "file": "", "line": 0, "evidence": ""},
 {"title": "Made-up file", "severity": "high", "file": "nope.rs", "line": 3, "evidence": "something long"}
]}
```"#;
        let f = parse_findings(answer, "m1", "injection", &served(&["src/a.rs"]));
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].file, "src/a.rs");
        assert_eq!(f[0].severity, Severity::High);
    }

    #[test]
    fn the_same_issue_from_two_models_is_one_finding() {
        let mut a = parse_findings(r#"[{"title": "Shell injection via name", "cwe": "CWE-78", "file": "a.rs", "line": 10, "evidence": "sh -c name"}]"#, "m1", "injection", &[]);
        a.extend(parse_findings(r#"[{"title": "OS command injection", "cwe": "CWE-78", "file": "a.rs", "line": 12, "severity": "critical", "evidence": "sh -c name"}]"#, "m2", "injection", &[]));
        a.extend(parse_findings(r#"[{"title": "Path traversal", "cwe": "CWE-22", "file": "a.rs", "line": 80, "evidence": "open(dir + name)"}]"#, "m2", "files", &[]));
        let d = dedupe(a);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].finders, ["m1", "m2"]);
        assert_eq!(d[0].severity, Severity::Critical);
        assert_eq!((d[0].id.as_str(), d[1].id.as_str()), ("F1", "F2"));
    }

    #[test]
    fn two_other_families_must_agree() {
        let v = |m: &str, verdict| Vote { model: m.into(), verdict, reason: String::new(), severity: None };
        assert_eq!(decide(&[v("a", Verdict::Confirmed), v("b", Verdict::Confirmed)]), Status::Confirmed);
        assert_eq!(decide(&[v("a", Verdict::Rejected), v("b", Verdict::Rejected)]), Status::Rejected);
        assert_eq!(decide(&[v("a", Verdict::Confirmed), v("b", Verdict::Rejected)]), Status::Disputed);
        assert_eq!(decide(&[v("a", Verdict::Confirmed)]), Status::Disputed);
        assert_eq!(parse_vote("```json\n{\"verdict\": \"false positive\", \"reason\": \"escaped\"}\n```", "x").unwrap().verdict, Verdict::Rejected);

        let f = &parse_findings(r#"[{"title": "t", "file": "a.rs", "line": 1, "evidence": "evidence!"}]"#, "deepseek-v4.1-flash-at-hzdr", "injection", &[])[0];
        let core = served(&["alias-deepseek-v41-flash-booster", "alias-glm-5.3-flash", "alias-kimi-k31-pro"]);
        // The other route of the finder's own model never checks it.
        assert_eq!(verifiers(f, &core, &BTreeMap::new(), 2), ["alias-glm-5.3-flash", "alias-kimi-k31-pro"]);
        // Found again by GLM on its own: GLM may still check it, the first finder's family may not.
        let mut again = f.clone();
        again.finders.push("alias-glm-5.3-flash".into());
        assert_eq!(verifiers(&again, &core, &BTreeMap::new(), 3), ["alias-glm-5.3-flash", "alias-kimi-k31-pro"]);
    }

    #[test]
    fn the_record_follows_the_outcome() {
        let mut f = dedupe(parse_findings(r#"[{"title": "t", "file": "a.rs", "line": 1, "evidence": "evidence!"}]"#, "m1", "injection", &[])).remove(0);
        f.votes = vec![
            Vote { model: "m2".into(), verdict: Verdict::Confirmed, reason: String::new(), severity: Some(Severity::Low) },
            Vote { model: "m3".into(), verdict: Verdict::Rejected, reason: String::new(), severity: None },
        ];
        f.status = decide(&f.votes);
        f.judge = Some(Vote { model: "m4".into(), verdict: Verdict::Confirmed, reason: String::new(), severity: None });
        let mut t = BTreeMap::new();
        record(&mut t, std::slice::from_ref(&f));
        assert_eq!(t["m1"].confirmed, 1);
        assert_eq!((t["m2"].agreed, t["m3"].disagreed), (1, 1));
        let md = report_markdown(&Summary { target: "x", date: "d", threat_model: "tm", roster: &Roster::default(), units: 1, jobs: 4, tokens: 0, fix_plan: "Wrap every shell call in one helper." }, &[f.clone()]);
        assert!(md.contains("### F1") && md.contains("1 confirmed"));
        assert!(md.contains("**Checks:** confirmed by m2 · rejected by m3 · judge m4 (confirmed)"), "{md}");
        let fix = md.split("## Fix it all").nth(1).unwrap();
        assert!(fix.contains("````markdown") && fix.contains("### F1") && fix.contains("Wrap every shell call in one helper."));
        assert_eq!(report_sarif(&[f], "1")["runs"][0]["results"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn network_errors_are_told_apart_from_broken_models() {
        for e in [
            "https://api.blablador.fz-juelich.de/v1/chat/completions: Network Error: Network Error: Error encountered in the status line: timed out reading response",
            "the connection broke: timed out reading response",
            "Connection refused (os error 61)",
            "failed to lookup address information",
            "HTTP 504 Gateway Timeout",
        ] {
            assert!(is_network_error(e), "{e}");
        }
        for e in ["HTTP 404: model not found", "HTTP 401 Unauthorized", "quota exceeded", "gave no answer"] {
            assert!(!is_network_error(e), "{e}");
        }
    }

    #[test]
    fn the_wait_for_the_network_grows_to_a_minute() {
        assert_eq!((1..=7).map(network_backoff).collect::<Vec<_>>(), vec![5, 10, 20, 40, 60, 60, 60]);
        assert_eq!(network_backoff(0), 5);
    }

    #[test]
    fn a_model_repeating_one_call_is_looping_but_reading_in_chunks_is_not() {
        let mut g = LoopGuard::default();
        for i in 0..30 {
            assert!(!g.see("read", "app/api/admin.py"), "call {i}");
            assert!(!g.see("bash", &format!("rg -n token app/{i}")));
        }
        assert!(!g.see("read", "app/main.py"));
        let looping = (0..LOOP_LIMIT).map(|_| g.see("read", "app/api/admin.py")).any(|l| l);
        assert!(looping);
        // The same path through another tool is another call.
        assert!(!LoopGuard::default().see("grep", "app/api/admin.py"));
    }
}

