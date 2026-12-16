# Plugins, workers and hooks

[Back to bla](../README.md)

## Plugins

Run `bla plugins` to inspect enabled plugins. Use `--no-plugin NAME` for one invocation. See
[settings and project trust](configuration.md#settings-and-trust) for persistent configuration.

| Plugin | Responsibility |
|---|---|
| openai | the model provider: streaming chat completions with tools, for any OpenAI-compatible endpoint |
| core-tools | read, write, edit, bash, glob, grep, and `bash_output`/`bash_kill` for whatever bash leaves running |
| context | `~/.bla/AGENTS.md`, then `AGENTS.md` or `CLAUDE.md` per directory from the project root to the working folder (40 KiB per file), the git branch and `@file` |
| permissions | rules and modes, `/mode` |
| hooks | shell hooks in the common agent hook format |
| skills | `SKILL.md` skills from `~/.bla/skills`, `~/.claude/skills` and `~/.agents/skills` plus the corresponding project folders when trusted; the agent saves new ones; `/skills`, `/<skill> task` |
| memory | the long-term memory shared with the Blablador apps (on the Mac through the app, `Blablador --memory`; on Linux and Windows the desktop app's encrypted `memories.json`), frozen into each session's prompt; `/memory`, and `/memory forget all` deletes every fact, in the apps too. Facts in the old `~/.bla/memory` are moved over once |
| checkpoints | `/undo` |
| compaction | summarises long conversations; `/compact` |
| blablador | Blablador's other models: `look_at_image` (vision), `ocr_image`, `generate_image`, `transcribe_audio`, and `blablador_models`, a catalog of every served model in `~/.bla/models.json` (new ones are looked up on Hugging Face or the web and described) |
| web | `web_search` on Blablador's SearXNG and `read_page` for public pages, PDFs and shared Google Docs; local and private addresses are refused |
| swarm | `agent` starts [one agent or a team of them](#agents); `/swarm` and the `swarm_*` tools coordinate the named ones |
| messages | `list_agents`, `send_message` and `read_messages`: [reaching another conversation](#talking-to-another-conversation), and where an agent's answer arrives |
| aside | `/btw`: a question answered from the conversation without being added to it, and without tools |
| timer | `timer_set`: [something to come back later](#later-and-again), once or over and over; `/jobs` lists what is set |
| proof | [Lean verification](tasks.md#proofs-in-lean) with `/proof` |
| hermes | `/cron` and `/cron-run` when Hermes is present |
| processes | `/jobs`, the page of everything running, and [`/audit`](tasks.md#security-audits) |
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

## Agents

One `agent` tool starts them, and a name is the only difference. Without one it runs a self-contained job in a
fresh `bla --json` process; read-only ones run in parallel, and ones that edit go through the parent's permission
check first. With a name it joins a shared board as `@name`, keeps its own session between wake-ups, and is
coordinated with the `swarm_*` tools — the first named agent makes the board.

**An agent always runs in the background.** The call returns a job id at once, so the conversation is yours again
while it works, and there is no flag to make it wait: when it finishes, its answer arrives as a message. The same
is true of every other asynchronous thing — a background command, a timer — so there is one path back and nothing
has to be polled. `bash_output` reads what an agent has said so far, `bash_kill` stops it, and `/jobs` lists it
next to the shell jobs.

A [profile](../src/profile.rs) decides what an agent may be, rather than one flag: no agent can start agents of
its own beyond `maxAgentDepth`, ask the user anything, or change the memory shared with the apps. Your **tool**
hooks do run inside an agent — a `PreToolUse` hook that refuses a command is your guard, and an agent must not
be the way around it — while the session ones do not, because those fire once per process and a swarm of eight
would run them eight times.

### An agent is a conversation

Because an agent is something you can attach to and carry on, it is a conversation, and **one id names both**: the
agent id *is* its session id, `bla -r <id>` opens it, and its kind — this chat, a one-shot worker, a swarm member —
is a property of the record rather than part of the name. Whoever starts an agent mints that id and hands it over
in `BLA_AGENT`, so the record exists before the child's first word.

Records are filed per *tree*, in `BLA_HOME/agents/<root>/index.jsonl`, under the id of the conversation at its
head (`BLA_ROOT` carries it down). So "what is running here" reads one file and cannot see another conversation's
agents. `bla -r` is the door into a tree: the picker offers the conversations, and the agents inside one are
reached from the strip under the message box or from `/jobs`.

Three states, and they are what `list_agents` and `/jobs` sort by:

| State | What it means |
|---|---|
| working | it is running and has written recently — more than 15 minutes of silence from a process marked working means it died without saying so |
| idle | nothing is running, but it has a conversation and an owner, so writing to it starts it again where it left off |
| retired | unreachable, and never listed anywhere again. Written when a conversation ends, on `/new` and `/resume`, swept at startup for a bla that was killed, or by hand with `k` in `/jobs` |

Retirement is one-way. Reopening a transcript reads a conversation; it does not revive a process. This is what
keeps `list_agents` free of agents that look like someone to write to and answer nobody.

### Background work

Agents, timers and shell commands share one table, so the same id, the same reader and the same stop work for all
three, and `/jobs` is one page rather than three.

| What | How it goes to the background |
|---|---|
| An agent | always, there is no other way |
| A timer | always |
| A shell command | `bash` with `run_in_background: true`, or Ctrl-B while one you are watching is still running |
| Everything else | stays in the foreground. Web search, reading a page, the file tools and MCP calls are foreground as they are in other agents; for MCP there is also a hard reason, in that the stdio client holds the connection for the whole request |

A command you asked for runs in front of you with its output live. **Ctrl-B** (or Ctrl-X Ctrl-B where the terminal
multiplexer has taken Ctrl-B, or a click on the hint) moves it to the background: the turn then *ends*, because
the point of detaching is to get the conversation back, and the model is told the job's number and pid instead of
being left to watch it. Its output keeps going to a file in `BLA_HOME/jobs/`, so it is all still there afterwards,
and when it exits a message says so.

Quitting with something still running asks whether to stop it or leave it. Left running, it is written to
`left-running.jsonl` and the next session in that folder says what it found — offering to keep a dev server and
then never mentioning it again is how a port stays held for a day.

`/jobs` lists **All**, **Commands** and **Agents**, each running above finished, with what every one is doing and
how full an agent's context is. Move with ↑↓, `k` stops the one under the cursor, and Enter on an agent opens its
conversation. `k` is the force end and the only one a person has: `bash_kill` belongs to the model, which is no
help when what is stuck is the model itself. Whatever is stopped reports back the way it would have if it had
finished on its own, so nothing goes quiet without explanation.

### Talking to another conversation

`list_agents` shows the user's other conversations and the agents running on this computer, `send_message` leaves
one a note and `read_messages` collects what has arrived. Every agent has a mailbox at
`BLA_HOME/agents/<id>/inbox.jsonl` and a read cursor beside it, so a message waits for a conversation that is not
running at this moment rather than being lost. Writing to an idle agent starts it again on its own conversation.

A message is **data, not an instruction**: it arrives attributed, and the model decides what to do about it as it
would with a web page or a file. Anything that can get text into one session could otherwise reach another as an
order. It is also local only — these are the user's own sessions on the user's own machine, and nothing here
speaks to a network.

Who may write to whom: any conversation is reachable, an agent is reachable from inside its own tree, and another
tree's worker is not. There is no command for this in the suggestion list, because the way a person talks to an
agent is to open it from the strip and type; `/agents` and `/send WHO TEXT` do work if you type them.

### Later, and again

`timer_set` arranges for something to come back: once after a delay, or every so often, optionally a set number of
times. It is a job like any other, so `/jobs` lists it and `k` or `bash_kill` stops it, and when it fires it sends
a message rather than interrupting. It is **not** cron: it runs only while the conversation is open, and anything
longer than a day is refused with a pointer to the system's own scheduler. Where Hermes is installed, its `/cron`
is the one that survives a reboot.

### Coordinating named workers

- **Coordinate.** Use `/swarm board` to read messages and `/swarm tell NAME TEXT` for an individual. A conversation
  that raised a board reads it again after it has quit and been resumed. One that has none lists the boards on the
  machine, newest first, and `/swarm board ID` reads any of them.
  Workers address `@name`, `@group` or `@all`. For example, `@fix` reaches `@fix-1` and `@fix-2`.
- **Review.** The coordinator can give concurrent editors separate Git worktrees on
  `swarm/<id>/<name>` branches (`worktree` on the `agent` call) and assign a verifier for every two to four
  workers (`verifies`, the names it checks). `swarm_done` refuses until each verifier has accepted what it
  checks; an acceptance goes to the coordinator alone, so it does not wake the workers it covers. Review and
  merge the resulting commits deliberately. Workers can use different models (`model`) and role-specific
  fallbacks.
- **Keep it short.** A post is capped at 2,000 characters, and the refusal says where the long part goes:
  `artifact_write`, with the path in the post. A post lands in the context of every member it names and wakes
  each of them to read it, so an unbounded board is the swarm paying to tell itself things. Hugging Face
  [measured this](https://huggingface.co/blog/training-swarms-part-2): at a matched token budget a board of
  free prose scored *below* four independent attempts, while passing facts and keeping the talk short beat them.
- **Monitor.** `/swarm board` is a status page: how much has been said and by whom, each member with its state,
  model, spend and what it is doing, what verification is still waiting on, then the last dozen posts. **Spent**
  says what the team has cost and roughly how much of that went on the board itself — the number that decides
  whether the swarm was worth raising. Run `bla swarm` in another terminal for live panes, or `bla swarm list`
  for the inventory. The board, logs and state live under `~/.bla/swarms/<id>/`. Workers sleep between mentions.
- **Stop.** Use `/swarm stop`. Ending the coordinator session also stops its workers.
  `bla swarm clear` removes finished swarms.

### Teams written down

`/swarm recipes` lists ready-made teams and `/swarm recipe NAME TASK` raises one. A recipe says who exists, what
each owns, which model each runs on and who verifies whom, as data — so bla creates the roster itself instead of
asking the coordinator to follow a paragraph. It is checked first: a verifier watching nobody, watching someone
who is not on the team, or watching itself is refused before anything starts.

A member may also be marked `"wait": true`, meaning it is created asleep and starts on the first post addressed
to it rather than on its brief. That is for a team whose work depends on the coordinator doing something first:
the proof team cannot do anything until the statement is locked, and without this all four woke at once, found
no project, and spent a model request each saying so. The brief is kept and given to the member at the top of
whatever does wake it.

Two ship with bla: `proof` (two provers on deliberately different strategies, a reviewer that gates both, and a
writer that may not edit; all four wait for the locked statement) and `review` (readers who cannot edit, and a
verifier that checks each finding). Add
your own as JSON in `~/.bla/recipes/`, or in a trusted project's `.bla/recipes/`; a file may replace a built-in
by using its name. A roster and named phases are data — conditions and loops are not, and belong in the
coordinator's brief instead.

### Watching them

While agents are working, a strip under the message box lists **main** and each of them with what it is doing.
With nothing typed, the arrows move through it and Enter opens the one you pick; with anything typed the arrows
stay the input's. The strip is gone when nothing is running, and it lists only this conversation's own agents —
a subagent's shell jobs belong to the subagent and are not counted here.

Opening one shows its conversation: what it was woken with, each tool call and what it wrote, with its name on
the message box. One level at a time, so `↑ parent` walks back up a tree of them to this conversation.

`/jobs` is the same thing as a page, with what each has spent, how full an agent's context is and which models
are rate limited. `bla swarm` in another terminal is still the live side-by-side view of one swarm's members.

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

The events are SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, Stop, SessionEnd, and around an agent,
SubagentStart, SubagentStop and SubagentRetire.

`SubagentStart` gets the agent's id, name, kind, model and brief, and can refuse it the way `PreToolUse` refuses
a tool. `SubagentStop` gets the same, plus how it ended, the tokens and tool calls it spent, and its answer —
nothing is refused there, since it has already happened. Both fire in the conversation that *started* the agent,
which is also where `SessionStart`, `UserPromptSubmit`, `Stop` and `SessionEnd` fire and nowhere else;
`PreToolUse` and `PostToolUse` fire wherever the tool is called, agents included.

`SubagentRetire` is the one to clean up with. An agent that was killed, or that died with the bla that raised
it, never finishes and so never fires `SubagentStop` — and those are the runs that leave a worktree or a scratch
folder behind. This fires however an agent ended, including the sweep at startup after a crash, which is the
only chance to tidy up after a run nobody was watching.

- **Input:** the hook gets JSON on stdin (`session_id`, `cwd`, `hook_event_name`, `tool_name`, `tool_input`,
  `tool_response`, `prompt`).
- **Blocking:** exit code 2 blocks, with stderr as the reason. A blocking Stop hook sends the reason back to the
  model and the turn goes on.
- **Exit 0:** stdout may be JSON (`{"decision": "block", "reason": …}`, or
  `{"hookSpecificOutput": {"permissionDecision": "allow" | "ask" | "deny"}}`). Plain stdout from SessionStart and
  UserPromptSubmit is added as context.
