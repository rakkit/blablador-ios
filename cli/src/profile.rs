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
const OFF_IN_EVERY_AGENT: &[&str] = &["swarm", "hermes", "proof", "ask"];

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
    /// Whether the user's hooks run in this agent's process. Off by default: a worker firing the project's
    /// `SessionStart` hook once per wake-up means the hook runs as many times as there are workers.
    pub hooks: bool,
}

/// Looks only, in parallel with others, and cannot change a file. Its report goes to an artifact, not into a
/// long message, so a read-only agent can still leave something behind.
pub const EXPLORE: Profile = Profile {
    name: "explore",
    mode: "careful",
    plugins_off: &["processes", "checkpoints"],
    memory: Memory::Read,
    hooks: false,
};

/// A separate piece of work that edits files.
pub const GENERAL: Profile = Profile {
    name: "general",
    mode: "accept-edits",
    plugins_off: &[],
    memory: Memory::Read,
    hooks: false,
};

/// A swarm member. Its mode is chosen when it is added, so the profile leaves it alone.
pub const MEMBER: Profile = Profile { name: "member", mode: "", plugins_off: &[], memory: Memory::Read, hooks: false };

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

    /// The hole this closes. A `task` child was denied `agents`, so it could not call `task` again — but it
    /// still got the swarm coordinator tools and could start a team of its own instead.
    #[test]
    fn no_agent_can_raise_a_team_of_its_own() {
        for profile in [EXPLORE, GENERAL, MEMBER] {
            let off = profile.off();
            assert!(off.contains(&"swarm"), "{} may still start agents of its own", profile.name);
        }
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

    /// Hooks are the user's, and they run once per process. Eight members would run them eight times.
    #[test]
    fn hooks_do_not_run_inside_an_agent_unless_asked_for() {
        assert!(EXPLORE.off().contains(&"hooks"));
        let with_hooks = Profile { hooks: true, ..EXPLORE };
        assert!(!with_hooks.off().contains(&"hooks"));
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
