//! What an agent is allowed to be. bla's sandbox for an agent has always been its plugin set — a child was
//! started with `--no-plugin agents` and nothing else — which is one flag deciding everything and is why a
//! `task` child, denied the `task` tool, still received the swarm *coordinator* tools and could raise a team of
//! its own.
//!
//! A profile is that decision written down per kind of agent: which plugins it gets, what permission mode it
//! runs in, whether it may change the memory shared with the Blablador apps, and whether the user's hooks run
//! inside it. Everything here is still expressed as plugins and existing flags, so the extension contract and
//! the trust boundary stay the same mechanism.

/// Turned off in every agent, whatever its profile: an agent has nobody to answer a prompt, and these either ask
/// or reach beyond the job it was given.
///
/// `proof` used to be here, and that quietly broke the thing it was most needed for. `/swarm recipe proof`
/// raises two provers and a reviewer whose whole job is `lean_check`, `lean_search`, `proof_start` and
/// `proof_verify` — and every one of them was started with `--no-plugin proof`, so the team was briefed to
/// prove a theorem with tools it did not have. It is off per profile now, where the reason for it being off
/// actually applies.
const OFF_IN_EVERY_AGENT: &[&str] = &["hermes", "ask"];

/// What an agent may do with the memory shared with the apps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    /// Reads what is remembered, changes nothing. What every agent gets: memory reaches every later session,
    /// and an agent reading web pages is the last thing that should be able to add to it.
    Read,
    /// Does not see it at all.
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: &'static str,
    /// The permission mode its own bla runs in.
    pub mode: &'static str,
    /// Plugins turned off on top of `OFF_IN_EVERY_AGENT`.
    pub plugins_off: &'static [&'static str],
    pub memory: Memory,
    /// Whether the user's hooks run in this agent's process.
    ///
    /// On everywhere now, and the hooks plugin decides *which* ones: the tool hooks run, the session ones do
    /// not. Turning the lot off per profile was the wrong cut. A `PreToolUse` hook is the user's own guard, so
    /// one that refuses a command protected the chat and not a single agent it started — the way round an
    /// awkward hook was to ask an agent to do the thing. What actually needed keeping out was the
    /// session-level hooks, because those fire once per process and a swarm of eight is eight processes.
    pub hooks: bool,
}

/// Looks only, in parallel with others, and cannot change a file. Its report goes to an artifact, not into a
/// long message, so a read-only agent can still leave something behind.
pub const EXPLORE: Profile = Profile {
    name: "explore",
    mode: "careful",
    plugins_off: &["swarm", "processes", "checkpoints", "proof"],
    memory: Memory::Read,
    hooks: true,
};

/// A separate piece of work that edits files.
/// A separate piece of work that edits files, and that may break its own work up further.
///
/// It keeps the swarm plugin, which is how an agent can start agents at all. That is not a board: the plugin
/// hands out the coordinator's tools only to the conversation at the top, and the `agent` tool only while the
/// depth cap leaves room below. With the default cap of one there is still no room, so nothing changes until
/// `maxAgentDepth` is raised deliberately — a tree of agents multiplies requests against one key, and that
/// has to be the user's decision rather than a default.
pub const GENERAL: Profile = Profile {
    name: "general",
    mode: "accept-edits",
    // No proof tools: a fan-out worker has no business locking a statement or recording an attempt against
    // somebody's proof project. A swarm member does, which is what the proof recipe is.
    plugins_off: &["proof"],
    memory: Memory::Read,
    hooks: true,
};

/// A swarm member. Its mode is chosen when it is added, so the profile leaves it alone.
///
/// It keeps the swarm plugin, which is how it gets `board_post`, `board_ask` and `board_verdict` — the plugin
/// hands out the *member's* tools when `BLA_SWARM_BOARD` is set and the coordinator's only when it is not, so
/// keeping it on cannot let a member raise a team. Turning it off for everyone left members unable to say
/// anything: both of a pair reported through the answer their supervisor posted for them, and one of them spent
/// its turn explaining that it had no board to post to.
/// It keeps the proof tools, because `/swarm recipe proof` is a team of provers: a prover without `lean_check`
/// is a worker briefed to do a job with none of the tools for it.
pub const MEMBER: Profile = Profile { name: "member", mode: "", plugins_off: &[], memory: Memory::Read, hooks: true };

/// The profile of this name, for starting an agent again as it was.
pub fn by_name(name: &str) -> Option<Profile> {
    [EXPLORE, GENERAL, MEMBER].into_iter().find(|p| p.name == name)
}

impl Profile {
    /// Every plugin this agent must not have.
    pub fn off(&self) -> Vec<&'static str> {
        let mut off: Vec<&'static str> = OFF_IN_EVERY_AGENT.to_vec();
        for name in self.plugins_off {
            if !off.contains(name) {
                off.push(name);
            }
        }
        // Seeing nothing of the memory is the same as not having the plugin.
        if self.memory == Memory::None && !off.contains(&"memory") {
            off.push("memory");
        }
        if !self.hooks && !off.contains(&"hooks") {
            off.push("hooks");
        }
        off
    }

    /// The arguments to add to a child's command line, after `--json`.
    pub fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        for name in self.off() {
            args.push("--no-plugin".into());
            args.push(name.into());
        }
        if !self.mode.is_empty() {
            args.push("--mode".into());
            args.push(self.mode.into());
        }
        args
    }

    /// Environment for the child. Read-only memory stays a plugin — the agent still benefits from knowing who
    /// the user is — but its writing tool is withheld, because memory reaches every later session and an agent
    /// reading web pages is the last thing that should be able to add to it.
    pub fn env(&self) -> Vec<(&'static str, String)> {
        let mut env = vec![(ENV_PROFILE, self.name.to_string())];
        if self.memory == Memory::Read {
            env.push((ENV_MEMORY_READONLY, "1".to_string()));
        }
        env
    }
}

pub const ENV_PROFILE: &str = "BLA_AGENT_PROFILE";
pub const ENV_MEMORY_READONLY: &str = "BLA_MEMORY_READONLY";

/// Whether this process may change the shared memory. True for a conversation; false inside an agent whose
/// profile only reads.
pub fn may_write_memory() -> bool {
    std::env::var_os(ENV_MEMORY_READONLY).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Who may run a board, and who may only be on one.
    ///
    /// Turning the whole plugin off per profile was a blunt way of saying "not the coordinator's tools", and
    /// it also took away the one tool an agent needs to break its own work up. The plugin decides instead,
    /// from where the agent sits: the coordinator's tools go to the conversation at the top, the member set
    /// to an agent on a board, and `agent` itself only while the depth cap leaves room below. A read-only
    /// scout keeps the plugin off outright: parallel lookers are the thing it is for, and one that quietly
    /// raises a team of its own is not that.
    #[test]
    fn a_scout_cannot_raise_a_team_and_a_member_keeps_its_board() {
        assert!(EXPLORE.off().contains(&"swarm"), "a read-only scout does not start agents");
        assert!(!GENERAL.off().contains(&"swarm"), "work that can be broken up further needs the agent tool");
        assert!(!MEMBER.off().contains(&"swarm"), "a member with no swarm plugin cannot post to its own board");
    }

    /// The proof recipe is a team of provers, so a member has to have the prover's tools. They were turned off
    /// in every agent, which left `/swarm recipe proof` briefing two provers and a reviewer to use
    /// `lean_check`, `proof_start` and `proof_verify` — none of which they had.
    #[test]
    fn a_swarm_member_keeps_the_tools_the_proof_recipe_briefs_it_to_use() {
        assert!(!MEMBER.off().contains(&"proof"), "the proof recipe's provers and reviewer are members");
        // A fan-out worker is not on a proof team and has no business locking somebody's statement.
        assert!(EXPLORE.off().contains(&"proof"));
        assert!(GENERAL.off().contains(&"proof"));
    }

    /// An agent has nobody to ask: its stdin is closed. Offering it the tool would hang a worker on a question
    /// that never reaches a screen.
    #[test]
    fn an_agent_cannot_put_a_question_to_the_user() {
        for profile in [EXPLORE, GENERAL, MEMBER] {
            assert!(profile.off().contains(&"ask"), "{} would wait on an answer nobody can give", profile.name);
        }
    }

    /// Memory reaches every later session, so an agent reading the open web must not be able to add to it.
    #[test]
    fn an_agent_reads_memory_but_does_not_write_it() {
        assert_eq!(EXPLORE.memory, Memory::Read);
        assert!(!EXPLORE.off().contains(&"memory"), "it still knows who the user is");
        assert!(EXPLORE.env().iter().any(|(k, v)| *k == ENV_MEMORY_READONLY && v == "1"));
    }

    /// A `PreToolUse` hook is the user's guard, so it has to hold inside an agent too: with hooks switched off
    /// per profile, the way around a hook that refused a command was to ask an agent to run it. Which hooks
    /// fire is the hooks plugin's decision — tool ones everywhere, session ones only in the conversation —
    /// and the profile's job is only to leave the plugin there to make it.
    #[test]
    fn an_agent_is_not_a_way_round_the_users_hooks() {
        for profile in [EXPLORE, GENERAL, MEMBER] {
            assert!(!profile.off().contains(&"hooks"), "{} would not run the user's tool hooks", profile.name);
        }
        let without = Profile { hooks: false, ..EXPLORE };
        assert!(without.off().contains(&"hooks"));
    }

    /// An explore agent has to be able to grep; plan mode refuses every command, so careful is the mode.
    #[test]
    fn explore_may_look_but_not_change() {
        assert_eq!(EXPLORE.mode, "careful");
        assert_eq!(GENERAL.mode, "accept-edits");
        assert_ne!(EXPLORE.mode, "plan", "plan refuses the bash a search needs");
    }

    /// A member's mode is chosen when it is added, so the profile must not force one on it.
    #[test]
    fn a_member_keeps_the_mode_it_was_added_with() {
        assert!(MEMBER.mode.is_empty());
        assert!(!MEMBER.args().iter().any(|a| a == "--mode"));
    }

    #[test]
    fn the_command_line_says_what_is_off() {
        let args = EXPLORE.args();
        let pairs: Vec<&String> = args.iter().filter(|a| *a != "--no-plugin").collect();
        assert!(pairs.iter().any(|a| *a == "swarm"), "the plugin that starts agents is named: {pairs:?}");
        assert!(args.windows(2).any(|w| w[0] == "--mode" && w[1] == "careful"));
    }

}
