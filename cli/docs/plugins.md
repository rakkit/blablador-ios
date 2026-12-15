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

A server describes its own tools, so what it says about them is taken as a hint and not as a promise: each
MCP tool asks the first time it is called, even one marked read-only, until a rule or **Always** covers it,
and plan mode refuses it outright. A server address over plain `http://` is accepted only when the host is
exactly `localhost`, `127.0.0.1` or `[::1]` — a name that merely begins that way, such as
`http://localhost.example.org`, is not on this machine and would send its headers in the clear.

## Subagents and swarms

For an independent question, ask the agent to delegate with the `task` tool. Each child starts a fresh
`bla --json` process. Read-only exploration can run in parallel. General tasks can edit files after the
parent's permission check. The child returns its result to the parent.

Use `/swarm TASK` for an ongoing team. The coordinator can assign up to eight named members, including
verifiers. Each worker resumes its own session when mentioned on a shared board. Both kinds of child
start with the `agents` plugin disabled, so a worker cannot recursively delegate through `task`.

- **Coordinate.** Use `/swarm board` to read messages and `/swarm tell NAME TEXT` for an individual.
  Workers address `@name`, `@group` or `@all`. For example, `@fix` reaches `@fix-1` and `@fix-2`.
- **Review.** The coordinator can give concurrent editors separate Git worktrees on
  `swarm/<id>/<name>` branches and assign a verifier for every two to four workers. Review and merge
  the resulting commits deliberately. Workers can use different models and role-specific fallbacks.
- **Monitor.** Run `bla swarm` in another terminal for live panes, or `bla swarm list` for the inventory.
  The board, logs and state live under `~/.bla/swarms/<id>/`. Workers sleep between mentions.
- **Stop.** Use `/swarm stop`. Ending the coordinator session also stops its workers.
  `bla swarm clear` removes finished swarms.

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
