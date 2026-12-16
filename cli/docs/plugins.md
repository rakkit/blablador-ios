# Plugins, workers and hooks

[Back to bla](../README.md)

## Plugins

Run `bla plugins` to inspect enabled plugins. Use `--no-plugin NAME` for one invocation. See
[settings and project trust](configuration.md#settings-and-trust) for persistent configuration.

| Plugin | Responsibility |
|---|---|
| openai | the model provider: streaming chat completions with tools, for any OpenAI-compatible endpoint |
| core-tools | read, write, edit, bash, glob, grep |
| context | `~/.bla/AGENTS.md`, then `AGENTS.md` or `CLAUDE.md` per directory from the project root to the working folder (40 KiB per file), the git branch and `@file` |
| permissions | rules and modes, `/mode` |
| hooks | shell hooks in the common agent hook format |
| skills | `SKILL.md` skills from `~/.bla/skills`, `~/.claude/skills` and `~/.agents/skills` plus the corresponding project folders when trusted; the agent saves new ones; `/skills`, `/<skill> task` |
| memory | the long-term memory shared with the Blablador apps (on the Mac through the app, `Blablador --memory`; on Linux and Windows the desktop app's encrypted `memories.json`), frozen into each session's prompt; `/memory`, and `/memory forget all` deletes every fact, in the apps too. Facts in the old `~/.bla/memory` are moved over once |
| checkpoints | `/undo` |
| compaction | summarises long conversations; `/compact` |
| blablador | Blablador's other models: `look_at_image` (vision), `ocr_image`, `generate_image`, `transcribe_audio`, and `blablador_models`, a catalog of every served model in `~/.bla/models.json` (new ones are looked up on Hugging Face or the web and described) |
| web | `web_search` on Blablador's SearXNG and `read_page` for public pages, PDFs and shared Google Docs; local and private addresses are refused |
| agents | `task`: subagents. `explore` ones are read-only and run in parallel; `general` ones may edit, after the usual permission check |
| swarm | [Coordinate named workers](#subagents-and-swarms) with `/swarm` |
| proof | [Lean verification](tasks.md#proofs-in-lean) with `/proof` |
| hermes | `/cron` and `/cron-run` when Hermes is present |
| processes | `bash_background`, `bash_output`, `bash_kill`, `/jobs` and [`/audit`](tasks.md#security-audits) |
| plan | `update_plan` checklists; `/goal TEXT` keeps bla working until the goal is reached and verified (`/goal clear` ends it), with `goalMaxSteps` model requests rather than `maxSteps` |
| mcp | [Connected servers](#connected-servers) and their `server__tool` names |

Anything else is an external plugin: a program in any language that speaks JSON-RPC over stdin and stdout. It
can add tools and commands, and hook into the system prompt, your messages, every tool call (allow, ask, deny or
rewrite it) and the end of a turn. External plugins run as separate processes with time limits and never see the
key. See [PLUGINS.md](../PLUGINS.md) and the example in [examples/plugins/guard](../examples/plugins/guard).

## Connected servers

Run `/mcp` to inspect servers. Use `mcpServers` entries in `~/.bla/mcp.json` or, after trusting a
project, its `.mcp.json`. Use stdio or Streamable HTTP. `/mcp add safari` registers
`/usr/bin/safaridriver --mcp` on Mac. Check that the installed driver supports that flag and that
Safari allows remote automation. Use `/mcp remove NAME` to remove a server. Restart bla after changes.

## Subagents and swarms

One `agent` tool starts them, and a name is the only difference. Without one it runs a self-contained job in a
fresh `bla --json` process and hands back its answer; read-only ones run in parallel, and ones that edit go
through the parent's permission check first. With a name it joins a shared board as `@name`, keeps its own
session between wake-ups, and is coordinated with the `swarm_*` tools rather than waited for — the first named
agent makes the board.

A [profile](../src/profile.rs) decides what an agent may be, rather than one flag: no agent can start agents of
its own beyond `maxAgentDepth`, ask the user anything, or change the memory shared with the apps, and the user's
hooks do not run inside one unless its profile says so.

- **Coordinate.** Use `/swarm board` to read messages and `/swarm tell NAME TEXT` for an individual.
  Workers address `@name`, `@group` or `@all`. For example, `@fix` reaches `@fix-1` and `@fix-2`.
- **Review.** The coordinator can give concurrent editors separate Git worktrees on
  `swarm/<id>/<name>` branches and assign a verifier for every two to four workers. Review and merge
  the resulting commits deliberately. Workers can use different models and role-specific fallbacks.
- **Monitor.** Run `bla swarm` in another terminal for live panes, or `bla swarm list` for the inventory.
  The board, logs and state live under `~/.bla/swarms/<id>/`. Workers sleep between mentions.
- **Stop.** Use `/swarm stop`. Ending the coordinator session also stops its workers.
  `bla swarm clear` removes finished swarms.

### Teams written down

`/swarm recipes` lists ready-made teams and `/swarm recipe NAME TASK` raises one. A recipe says who exists, what
each owns, which model each runs on and who verifies whom, as data — so bla creates the roster itself instead of
asking the coordinator to follow a paragraph. It is checked first: a verifier watching nobody, watching someone
who is not on the team, or watching itself is refused before anything starts.

Two ship with bla: `proof` (two provers on deliberately different strategies, a reviewer that gates both, and a
writer that may not edit) and `review` (readers who cannot edit, and a verifier that checks each finding). Add
your own as JSON in `~/.bla/recipes/`, or in a trusted project's `.bla/recipes/`; a file may replace a built-in
by using its name. A roster and named phases are data — conditions and loops are not, and belong in the
coordinator's brief instead.

### Watching them

While agents are working, a strip under the message box lists **main** and each of them with what it is doing.
With nothing typed, the arrows move through it and Enter opens the one you pick; with anything typed the arrows
stay the input's. The strip is gone when nothing is running.

`/jobs` shows everything, running or finished: the conversation itself, the agents it started, and background
shell jobs, with what each has spent, which models are rate limited, and a view per one showing what it was
woken with, each tool call and what it wrote. `bla swarm` in another terminal is still the live side-by-side
view of one swarm's members.

### Sharing one key

Blablador counts requests per minute, per key and per exact model name, and says nothing about the budget until
it refuses. A refusal anywhere is recorded in `BLA_HOME/pace.jsonl` and every agent on that key then waits a
short hold out or moves to another model, rather than each spending a request to be refused the same way.
`maxAgents` and `maxAgentDepth` in settings cap how many run at once and how far they nest.

### Results too long to say

`artifact_write` puts a long result in the agent's own folder under `BLA_HOME/agents/<id>/artifacts` and
`artifact_read` reads any agent's. Writing is narrow so sibling agents cannot overwrite each other by choosing
the same obvious filename; reading is broad so a verifier can check a worker's report. A read-only agent writing
one is still read-only as far as your files are concerned.

## Hooks

Hooks use the common agent hook format, so existing hook scripts work as they are:

```json
{
  "hooks": {
    "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "~/.bla/hooks/check.sh", "timeout": 30}]}],
    "PostToolUse": [{"matcher": "Edit|Write", "hooks": [{"type": "command", "command": "cargo fmt"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "./scripts/tests-pass.sh"}]}]
  }
}
```

The events are SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, Stop and SessionEnd.

- **Input:** the hook gets JSON on stdin (`session_id`, `cwd`, `hook_event_name`, `tool_name`, `tool_input`,
  `tool_response`, `prompt`).
- **Blocking:** exit code 2 blocks, with stderr as the reason. A blocking Stop hook sends the reason back to the
  model and the turn goes on.
- **Exit 0:** stdout may be JSON (`{"decision": "block", "reason": …}`, or
  `{"hookSpecificOutput": {"permissionDecision": "allow" | "ask" | "deny"}}`). Plain stdout from SessionStart and
  UserPromptSubmit is added as context.
