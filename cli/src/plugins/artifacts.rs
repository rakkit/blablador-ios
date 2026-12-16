//! Somewhere for an agent to put something too long to say. A subagent's only way to report was its final
//! answer, so a long investigation had to come back as a wall of text that then sat in the parent's context —
//! and an explore agent, which may not write files at all, could not leave a report behind even when that was
//! the whole point of sending it.
//!
//! Every agent writes into its own folder under `BLA_HOME/agents/<id>/artifacts` and reads from any of them.
//! Narrow writing is deliberate: sibling agents given one shared scratch folder pick the same obvious filename
//! and silently overwrite each other's work, which is a real and reported failure in other harnesses, not a
//! hypothetical one. Reading stays broad so a verifier can read what a worker produced.
//!
//! This is not the project. An artifact is bla's own working material, kept out of the user's files, and a
//! read-only agent writing one is still read-only as far as their repository is concerned.

use crate::plugin::{Kind, Plugin, Session, Tool, ToolCtx, ToolOutput};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

const GUIDE: &str = "When what you found is long — a survey, a report, a table, a list of findings — write it with artifact_write and \
report the path and a short summary, rather than putting the whole thing in your answer. Whoever asked can read it with artifact_read, \
and it does not fill anyone's context until they do. Keep your answer to what it found and where it is.";

/// Names are bla's, not the model's: no folders, no climbing out, nothing hidden.
fn safe_name(name: &str) -> Option<String> {
    let name = name.trim().trim_start_matches('/');
    if name.is_empty() || name.len() > 120 {
        return None;
    }
    let ok = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    (ok && !name.starts_with('.') && !name.contains("..")).then(|| name.to_string())
}

/// Where this agent may write. A conversation that is not a registered agent writes under its own id all the
/// same, so nothing has to special-case the chat.
fn my_dir() -> Option<PathBuf> {
    let id = crate::registry::self_id()?;
    let dir = crate::registry::artifacts_of(&id);
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Resolves a path given to `artifact_read`: either a bare name in this agent's own folder, or
/// `<agent-id>/<name>` for someone else's. Never anything outside the artifacts of some agent.
fn resolve(path: &str) -> Option<PathBuf> {
    let path = path.trim().trim_start_matches('/');
    match path.split_once('/') {
        None => Some(my_dir()?.join(safe_name(path)?)),
        Some((agent, name)) => {
            let agent = safe_name(agent)?;
            let dir = crate::registry::artifacts_of(&agent);
            Some(dir.join(safe_name(name)?))
        }
    }
}

struct Write;

impl Tool for Write {
    fn name(&self) -> &str {
        "artifact_write"
    }
    fn description(&self) -> &str {
        "Write a long result where others can read it without it filling their context: a report, a survey, a table. \
         Returns the path to give in your answer. This is bla's own working space, not the user's files."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {
            "name": {"type": "string", "description": "A filename, e.g. findings.md. Letters, digits, dash, underscore and dot"},
            "content": {"type": "string"}
        }, "required": ["name", "content"]})
    }
    /// bla's own working space, inside its own folder, which no permission rule is protecting: writing here is
    /// not a change to anything of the user's.
    fn kind(&self, _: &Value) -> Kind {
        Kind::Internal
    }
    fn summary(&self, args: &Value) -> String {
        args["name"].as_str().unwrap_or_default().to_string()
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let Some(name) = args["name"].as_str().and_then(safe_name) else {
            return ToolOutput::err("Give a plain filename: letters, digits, dash, underscore and dot, no folders.");
        };
        let Some(content) = args["content"].as_str() else { return ToolOutput::err("Give the content.") };
        let Some(dir) = my_dir() else {
            return ToolOutput::err("There is nowhere to write artifacts: this process is not a registered agent.")
        };
        let id = crate::registry::self_id().unwrap_or_default();
        match std::fs::write(dir.join(&name), content) {
            Ok(()) => ToolOutput::ok(format!(
                "Wrote {name} ({} bytes). Others read it as {id}/{name}; say what it contains and give that path.",
                content.len()
            )),
            Err(e) => ToolOutput::err(format!("could not write {name}: {e}")),
        }
    }
}

struct Read;

impl Tool for Read {
    fn name(&self) -> &str {
        "artifact_read"
    }
    fn description(&self) -> &str {
        "Read an artifact: a bare name for one of your own, or <agent-id>/<name> for one another agent wrote."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn summary(&self, args: &Value) -> String {
        args["path"].as_str().unwrap_or_default().to_string()
    }
    fn run(&self, args: &Value, _: &ToolCtx) -> ToolOutput {
        let Some(path) = args["path"].as_str().and_then(resolve) else { return ToolOutput::err("Give an artifact's path.") };
        match std::fs::read_to_string(&path) {
            Ok(text) => ToolOutput::ok(text),
            Err(e) => ToolOutput::err(format!("could not read it: {e}")),
        }
    }
}

struct List;

impl Tool for List {
    fn name(&self) -> &str {
        "artifact_list"
    }
    fn description(&self) -> &str {
        "The artifacts written in this session: whose they are, what they are called and how big."
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    fn kind(&self, _: &Value) -> Kind {
        Kind::Read
    }
    fn run(&self, _: &Value, _: &ToolCtx) -> ToolOutput {
        let mut lines = Vec::new();
        // This session's own agents: another chat's working files are not part of this conversation.
        for agent in crate::registry::mine() {
            let dir = crate::registry::artifacts_of(&agent.id);
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                let who = if agent.name.is_empty() { agent.kind.label().to_string() } else { agent.name.clone() };
                lines.push(format!("{}/{} — {size} bytes, from {who}", agent.id, entry.file_name().to_string_lossy()));
            }
        }
        lines.sort();
        ToolOutput::ok(if lines.is_empty() { "No artifacts yet.".to_string() } else { lines.join("\n") })
    }
}

pub struct Artifacts;

impl Plugin for Artifacts {
    fn name(&self) -> &str {
        "artifacts"
    }
    fn description(&self) -> &str {
        "A place for results too long to say: artifact_write, artifact_read, artifact_list"
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(Write), Arc::new(Read), Arc::new(List)]
    }
    fn system_prompt(&self, _: &Session, sections: &mut Vec<String>) {
        sections.push(GUIDE.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_may_not_climb_out_of_the_folder() {
        assert_eq!(safe_name("findings.md").as_deref(), Some("findings.md"));
        assert_eq!(safe_name("  report-1_v2.txt "), Some("report-1_v2.txt".to_string()));
        for bad in ["../secrets", "a/b", ".hidden", "", "..", "with space", "sub/../..", "x\0y"] {
            assert_eq!(safe_name(bad), None, "{bad:?} must be refused");
        }
        assert_eq!(safe_name(&"x".repeat(200)), None, "a name has a limit");
    }

    /// Reading another agent's artifact is how a verifier checks a worker's report; both halves of the path are
    /// still names, so neither can reach outside the artifacts of some agent.
    #[test]
    fn another_agents_artifact_is_addressed_by_its_id() {
        let mine = resolve("report.md");
        assert!(mine.is_none() || mine.unwrap().ends_with("report.md"));
        let theirs = resolve("task-123/report.md").expect("a two-part path resolves");
        assert!(theirs.ends_with("report.md"));
        assert!(theirs.to_string_lossy().contains("task-123"));
        assert_eq!(resolve("../../etc/passwd"), None);
        assert_eq!(resolve("task-123/../../etc/passwd"), None);
    }

    /// Writing is not a change to the user's files, so it must not be treated as one: an explore agent runs in
    /// careful mode, where a write would be declined and it could never leave a report.
    #[test]
    fn writing_an_artifact_is_not_a_file_change() {
        assert_eq!(Write.kind(&json!({})), Kind::Internal);
        assert_eq!(Read.kind(&json!({})), Kind::Read);
    }
}
