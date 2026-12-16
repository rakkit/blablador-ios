//! A team written down, instead of described in a paragraph.
//!
//! A swarm's shape used to exist only as prose: `/proof swarm` built a string of domain rules, pasted the
//! generic coordinator guide onto it and hoped the model would raise the team it described. Nothing checked that
//! it did. A recipe says who exists, what each owns, which model each runs on and who verifies whom, as data —
//! so bla creates the roster itself and the model is left with the judgement, which is the part it is for.
//!
//! Deliberately not a language. A roster and named phases are data; conditions, loops and expressions are not.
//! Anything that needs real control flow belongs in the coordinator's brief, where a model can reason about it,
//! or in a plugin — not in a field here. A recipe that wants an `if` is a recipe that should be two recipes.
//!
//! Recipes live in `BLA_HOME/recipes/<name>.json` and in a trusted project's `.bla/recipes/`. The ones bla ships
//! are built in and need no file.

use serde::Deserialize;
use std::path::PathBuf;

/// One member of the team.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Member {
    pub name: String,
    /// What it owns, what it must not touch, what done means.
    pub brief: String,
    /// Left out to let the engine choose by role.
    #[serde(default)]
    pub model: Option<String>,
    /// plan, accept-edits or yolo. Left out means accept-edits, as `swarm_add` has it.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub worktree: bool,
    /// The members whose work this one checks. Naming them is what makes verification a rule.
    #[serde(default)]
    pub verifies: Vec<String>,
    /// Which phase it belongs to. A label a viewer can draw; the engine does not schedule on it.
    #[serde(default)]
    pub phase: Option<String>,
    /// Hold it asleep until something is addressed to it, instead of starting it on its brief.
    ///
    /// A member starts when a post names it, and being handed its brief *is* such a post — so a team whose work
    /// depends on the coordinator doing something first woke up immediately and found nothing to do. The proof
    /// team showed it plainly: all four members reported "no proof projects yet" before the statement had been
    /// locked, four model requests spent on saying there was nothing to say. With this, the brief is kept and
    /// given to the member on its first real wake-up instead.
    #[serde(default)]
    pub wait: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Recipe {
    pub name: String,
    /// One line, for `/swarm recipes`.
    pub title: String,
    /// What the coordinator is told, on top of the generic guide.
    #[serde(default)]
    pub brief: String,
    /// The phases this team works in, in order. Labels only.
    #[serde(default)]
    pub phases: Vec<String>,
    pub members: Vec<Member>,
}

impl Recipe {
    /// Everything that would make the team impossible to raise. Checked before anything starts, because half a
    /// team is worse than none.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.members.is_empty() {
            problems.push("it has no members".into());
        }
        if self.members.len() > crate::plugins::swarm::MAX_MEMBERS {
            problems.push(format!("it has {} members, more than the {} a swarm holds", self.members.len(), crate::plugins::swarm::MAX_MEMBERS));
        }
        let names: Vec<&str> = self.members.iter().map(|m| m.name.as_str()).collect();
        for (i, member) in self.members.iter().enumerate() {
            if member.name.trim().is_empty() {
                problems.push(format!("member {} has no name", i + 1));
            }
            if member.brief.trim().is_empty() {
                problems.push(format!("@{} has no brief", member.name));
            }
            if names.iter().filter(|n| **n == member.name).count() > 1 {
                problems.push(format!("@{} appears twice", member.name));
            }
            if let Some(mode) = &member.mode {
                if !matches!(mode.as_str(), "plan" | "accept-edits" | "yolo") {
                    problems.push(format!("@{} has mode {mode}, which is not plan, accept-edits or yolo", member.name));
                }
            }
            // A verifier watching nobody, or watching someone who is not on the team, is a gate that can never
            // be satisfied or one that silently guards nothing.
            for watched in &member.verifies {
                if watched == &member.name {
                    problems.push(format!("@{} is set to verify itself", member.name));
                } else if !names.contains(&watched.as_str()) {
                    problems.push(format!("@{} verifies @{watched}, who is not on the team", member.name));
                }
            }
            if let Some(phase) = &member.phase {
                if !self.phases.is_empty() && !self.phases.contains(phase) {
                    problems.push(format!("@{} is in phase {phase}, which the recipe does not list", member.name));
                }
            }
        }
        problems
    }

    /// What the coordinator is told once the team exists: who is there, and what is left for it to decide.
    pub fn briefing(&self, task: &str) -> String {
        let mut out = String::new();
        if !self.brief.trim().is_empty() {
            out.push_str(self.brief.trim());
            out.push_str("\n\n");
        }
        out.push_str("The team is already on the board, so do not add members unless the work needs one that is missing:\n");
        for member in &self.members {
            let phase = member.phase.as_deref().map(|p| format!(" [{p}]")).unwrap_or_default();
            let verifies = if member.verifies.is_empty() {
                String::new()
            } else {
                format!(" — verifies {}", member.verifies.iter().map(|v| format!("@{v}")).collect::<Vec<_>>().join(", "))
            };
            out.push_str(&format!("- @{}{phase}{verifies}\n", member.name));
        }
        if !self.phases.is_empty() {
            out.push_str(&format!("\nPhases, in order: {}.\n", self.phases.join(" → ")));
        }
        out.push_str("\nYour job is to brief them on this task, judge what comes back and keep it moving. Call swarm_done before you \
                      report: it refuses while a verifier has not accepted.\n\nThe task: ");
        out.push_str(task.trim());
        out
    }
}

fn dirs() -> Vec<PathBuf> {
    vec![crate::util::bla_home().join("recipes")]
}

/// The recipes bla ships. Built in rather than written to disk on first run, so there is nothing to go stale and
/// nothing for a user's edit to be overwritten by.
pub fn built_in() -> Vec<Recipe> {
    vec![serde_json::from_str(PROOF).expect("the built-in proof recipe must parse"), serde_json::from_str(REVIEW).expect("the built-in review recipe must parse")]
}

/// Every recipe available here: the built-in ones, then any file, which may replace a built-in by using its name.
pub fn all(cwd: &std::path::Path, project_trusted: bool) -> Vec<Recipe> {
    let mut found = built_in();
    let mut dirs = dirs();
    if project_trusted {
        dirs.push(crate::config::project_root(cwd).join(".bla").join("recipes"));
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")) {
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            let Ok(recipe) = serde_json::from_str::<Recipe>(&text) else { continue };
            found.retain(|r| r.name != recipe.name);
            found.push(recipe);
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

pub fn by_name(cwd: &std::path::Path, project_trusted: bool, name: &str) -> Option<Recipe> {
    all(cwd, project_trusted).into_iter().find(|r| r.name == name)
}

/// Two provers on different strategies so they do not share a blind spot, a reviewer that reads the diffs and
/// the ledger, and someone to write the explanation. The gate is Lean's own kernel, through `proof_verify`.
const PROOF: &str = r#"{
  "name": "proof",
  "title": "Prove a statement in Lean 4: two provers, a reviewer and a writer",
  "phases": ["Formalise", "Prove", "Review"],
  "brief": "Formalise the statement yourself first and lock it with proof_start, so everyone works on the same claim, and tell each prover the project slug. Only proof_verify can say it is proved: Lean checks the proof against the locked statement and refuses anything resting on sorry, so no amount of agreement between provers settles anything. Provers use only lean_check, lean_search, math_python, proof_status and proof_record_attempt. Proved lemmas go on the board with their Lean code so the others build on them, and dead ends in the ledger with proof_record_attempt. When a prover is stuck, have it split its goal into lemmas and hand some to the other. When the statement might be false, have someone hunt a counterexample with math_python. Once it is settled, show the user the proof and its idea, and offer /proof paper SLUG.",
  "members": [
    {
      "name": "prover-1",
      "wait": true,
      "brief": "Prove the locked statement with automation and library search: lean_search for Mathlib lemmas, then lean_check. You own Proof.lean. Post lemmas you prove so prover-2 can use them.",
      "model": "alias-code",
      "mode": "yolo",
      "phase": "Prove"
    },
    {
      "name": "prover-2",
      "wait": true,
      "brief": "Prove the same statement a different way: induction, an explicit construction, or decomposition into lemmas. Do not edit Proof.lean, which prover-1 owns; post what you prove. If you find a counterexample, say so at once.",
      "model": "alias-huge",
      "mode": "yolo",
      "phase": "Prove"
    },
    {
      "name": "reviewer",
      "wait": true,
      "brief": "Read the diffs and the ledger. Check that what is claimed is what was locked, that nothing rests on sorry, and that proof_verify accepted it. Accept with board_verdict only then.",
      "model": "alias-large",
      "mode": "yolo",
      "verifies": ["prover-1", "prover-2"],
      "phase": "Review"
    },
    {
      "name": "writer",
      "wait": true,
      "brief": "Once the reviewer accepts, write the idea of the proof in plain words for someone who knows the area but not this proof. Use artifact_write and post the path. Do not change any Lean file.",
      "model": "alias-large",
      "mode": "plan",
      "phase": "Review"
    }
  ]
}"#;

/// Reading a change without writing any of it: the shape most people want first.
const REVIEW: &str = r#"{
  "name": "review",
  "title": "Review a change: readers who cannot edit, and one verifier",
  "phases": ["Read", "Judge"],
  "brief": "Nobody here edits anything. Split the change by area and have each reader report what it found, with artifact_write for anything long.",
  "members": [
    {
      "name": "reader-1",
      "brief": "Read the change for correctness: what breaks, what is not covered, what contradicts the code around it. Report findings with the file and line.",
      "model": "alias-large",
      "mode": "plan",
      "phase": "Read"
    },
    {
      "name": "reader-2",
      "brief": "Read the same change for the things the first reader will miss: tests, documentation, and whether the project's own rules are kept. Report findings with the file and line.",
      "model": "alias-code",
      "mode": "plan",
      "phase": "Read"
    },
    {
      "name": "verifier",
      "brief": "Check each finding against the code before it counts. Drop what does not hold up. Accept with board_verdict once the surviving findings are sound.",
      "model": "alias-huge",
      "mode": "yolo",
      "verifies": ["reader-1", "reader-2"],
      "phase": "Judge"
    }
  ]
}"#;

#[cfg(test)]
mod tests {
    use super::*;

    /// A recipe that cannot be raised must say so before anything starts: half a team is worse than none.
    #[test]
    fn a_broken_recipe_is_refused_before_anything_starts() {
        let nameless: Recipe = serde_json::from_str(r#"{"name":"x","title":"t","members":[{"name":"","brief":"b"}]}"#).unwrap();
        assert!(nameless.problems().iter().any(|p| p.contains("no name")));

        let silent: Recipe = serde_json::from_str(r#"{"name":"x","title":"t","members":[{"name":"a","brief":"  "}]}"#).unwrap();
        assert!(silent.problems().iter().any(|p| p.contains("no brief")));

        let empty: Recipe = serde_json::from_str(r#"{"name":"x","title":"t","members":[]}"#).unwrap();
        assert!(empty.problems().iter().any(|p| p.contains("no members")));

        let twice: Recipe =
            serde_json::from_str(r#"{"name":"x","title":"t","members":[{"name":"a","brief":"b"},{"name":"a","brief":"c"}]}"#).unwrap();
        assert!(twice.problems().iter().any(|p| p.contains("twice")));

        let bad_mode: Recipe =
            serde_json::from_str(r#"{"name":"x","title":"t","members":[{"name":"a","brief":"b","mode":"careful"}]}"#).unwrap();
        assert!(bad_mode.problems().iter().any(|p| p.contains("careful")));
    }

    /// A gate that guards nobody, or guards somebody who is not there, is worse than no gate: it looks like
    /// verification and is not.
    #[test]
    fn a_verifier_must_watch_someone_who_is_there() {
        let missing: Recipe = serde_json::from_str(
            r#"{"name":"x","title":"t","members":[{"name":"v","brief":"b","verifies":["ghost"]}]}"#,
        )
        .unwrap();
        assert!(missing.problems().iter().any(|p| p.contains("not on the team")));

        let itself: Recipe =
            serde_json::from_str(r#"{"name":"x","title":"t","members":[{"name":"v","brief":"b","verifies":["v"]}]}"#).unwrap();
        assert!(itself.problems().iter().any(|p| p.contains("verify itself")));
    }

    #[test]
    fn a_phase_has_to_be_one_the_recipe_lists() {
        let stray: Recipe = serde_json::from_str(
            r#"{"name":"x","title":"t","phases":["Read"],"members":[{"name":"a","brief":"b","phase":"Write"}]}"#,
        )
        .unwrap();
        assert!(stray.problems().iter().any(|p| p.contains("does not list")));
    }

    /// The recipes bla ships have to be sound, or the first thing a user tries is broken.
    #[test]
    fn the_built_in_recipes_are_sound() {
        let recipes = built_in();
        assert!(!recipes.is_empty());
        for recipe in recipes {
            assert_eq!(recipe.problems(), Vec::<String>::new(), "{} is not sound", recipe.name);
            assert!(!recipe.title.trim().is_empty(), "{} has no title", recipe.name);
            assert!(recipe.members.iter().any(|m| !m.verifies.is_empty()), "{} has nobody verifying anything", recipe.name);
        }
    }

    /// The proof team can do nothing until the statement is locked, and being handed a brief is what starts a
    /// member — so every one of them woke at once, found no project, and spent a model request saying so.
    #[test]
    fn the_proof_team_waits_for_the_statement_to_be_locked() {
        let proof = built_in().into_iter().find(|r| r.name == "proof").unwrap();
        assert!(proof.members.iter().all(|m| m.wait), "nobody on a proof team starts before there is a claim");
        // The review team has its work in front of it from the first moment, so it does not wait.
        let review = built_in().into_iter().find(|r| r.name == "review").unwrap();
        assert!(review.members.iter().all(|m| !m.wait));
    }

    /// The proof recipe is the one the whole refactor was meant to make expressible. Two provers on different
    /// strategies, and a reviewer that gates both.
    #[test]
    fn the_proof_recipe_has_two_strategies_and_a_gate() {
        let proof = built_in().into_iter().find(|r| r.name == "proof").unwrap();
        let provers: Vec<&Member> = proof.members.iter().filter(|m| m.name.starts_with("prover")).collect();
        assert_eq!(provers.len(), 2, "one prover shares its own blind spot");
        assert_ne!(provers[0].model, provers[1].model, "the same model twice is the same blind spot twice");
        let reviewer = proof.members.iter().find(|m| m.name == "reviewer").unwrap();
        assert_eq!(reviewer.verifies.len(), 2, "the reviewer gates both provers");
        // The writer must not be able to edit the proof it is describing.
        let writer = proof.members.iter().find(|m| m.name == "writer").unwrap();
        assert_eq!(writer.mode.as_deref(), Some("plan"));
    }

    #[test]
    fn the_briefing_names_the_team_and_the_task() {
        let proof = built_in().into_iter().find(|r| r.name == "proof").unwrap();
        let text = proof.briefing("the sum of the first n odd numbers is n²");
        assert!(text.contains("@prover-1") && text.contains("@reviewer"));
        assert!(text.contains("verifies @prover-1"), "who gates whom is in the briefing");
        assert!(text.contains("Formalise → Prove → Review"));
        assert!(text.contains("the sum of the first n odd numbers is n²"));
        assert!(text.contains("swarm_done"));
    }

    /// A file may replace a built-in by using its name, rather than both existing under one name.
    #[test]
    fn a_file_replaces_a_built_in_of_the_same_name() {
        let dir = crate::util::bla_home().join("recipes");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("review.json");
        std::fs::write(&path, r#"{"name":"review","title":"mine","members":[{"name":"a","brief":"b"}]}"#).unwrap();
        let found = all(&crate::util::bla_home(), false);
        let review: Vec<&Recipe> = found.iter().filter(|r| r.name == "review").collect();
        assert_eq!(review.len(), 1, "one recipe per name");
        assert_eq!(review[0].title, "mine");
        let _ = std::fs::remove_file(path);
    }
}
