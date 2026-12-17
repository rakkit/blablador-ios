# Plugins, workers and hooks

[Back to bla](../README.md)

## Plugins

A plugin is code that extends the agent: most give it tools, some add a command or check what it does. `/plugins`
opens one window for everything that extends bla, in tabs: packages, plugins, skills and recipes, agent types, MCP
servers and hooks (`/skills`, `/agents` and `/mcp` open their tab). Enter turns an item on or off for new chats; the
model provider and the permission checks stay on. `bla plugins` prints the plugins that are on, and `--no-plugin NAME`
turns one off for one run. See [settings and project trust](configuration.md#settings-and-trust).

**Packages.** `/plugins install SOURCE` installs a package: what Claude Code calls a plugin, a folder in its layout —
`.claude-plugin/plugin.json`, `skills/`, `commands/` (read as skills), `agents/` (agent types; Claude Code's tool names
are mapped to bla's and its model names left out, and the page says so), `hooks/hooks.json` and `.mcp.json` — and
possibly a bla plugin program (`plugin.json` at its root). SOURCE is a GitHub `owner/repo` or a git URL, either with an
optional `#ref`, or a folder. Before anything is installed, bla lists what it would add, every hook's command and
every server's program included, and asks. A source that is one skill installs into `~/.bla/skills/NAME`; a package
into `~/.bla/plugins/NAME/`. `/plugins uninstall NAME` removes one (`k` in the window does too, asked twice) and
`/plugins update NAME` fetches one installed from git, shows its new commits and what they add or drop, and applies them after a yes. From a terminal, `bla plugins install SOURCE` is the same command
in a new chat; `--yes` installs without asking, for a script that means it.

| Plugin | Responsibility |
|---|---|
| openai | the model provider: streaming chat completions with tools, for any OpenAI-compatible endpoint |
| core-tools | read, write, edit, bash, glob, grep; `bash_output`/`bash_kill` for whatever bash leaves running, and `job_status` for all of this conversation's background work |
| context | `~/.bla/AGENTS.md`, then `AGENTS.md` or `CLAUDE.md` per directory from the project root to the working folder (40 KiB per file), the git branch and `@file` |
| permissions | rules and modes (Shift+Tab, `/yolo`, `/safe`) |
| hooks | shell hooks in the common agent hook format |
| skills | `SKILL.md` skills and [recipes](#recipes) from `~/.bla/skills`, `~/.claude/skills` and `~/.agents/skills` plus the corresponding project folders when trusted, and the built-in ones (the recipes `review`, `proof` and `proof-paper`, and the skills `swarm` and `extend-bla`); the agent saves new ones; `/skills`, `/NAME task`, several stacked as `/a /b task` |
| memory | the long-term memory shared with the Blablador apps (on the Mac through the app, `Blablador --memory`; on Linux and Windows the desktop app's encrypted `memories.json`), frozen into each session's prompt; `/memory` opens them in a window, where `k` forgets one, or all of them, in the apps too (asked twice). Facts in the old `~/.bla/memory` are moved over once |
| checkpoints | `/undo` |
| compaction | summarises long conversations; `/compact` |
| blablador | Blablador's other models: `look_at_image` (vision), `ocr_image`, `generate_image`, `transcribe_audio`, and `blablador_models`, a catalog of every served model in `~/.bla/models.json` (new ones are looked up on Hugging Face or the web and described) |
| web | `web_search` on Blablador's SearXNG and `read_page` for public pages, PDFs and shared Google Docs; local and private addresses are refused |
| swarm | `agent` starts [one helper](#agents) of an [agent type](#agent-types); `team_start` starts a [team](#teams) after you type `/swarm`; `/agents` |
| messages | `list_agents`, `send_message` and `read_messages`: [reaching another conversation](#talking-to-another-conversation), and where an agent's answer arrives |
| aside | `/btw`: a question answered from the conversation without being added to it, and without tools |
| timer | `timer_set`, and `/cron` for you: [something to come back later](#later-and-again), once or over and over; `/jobs` lists what is set |
| lean | [Lean 4 tools](tasks.md#proofs-in-lean), shaped after lean-lsp-mcp's: `lean_run_code`, `lean_diagnostic_messages`, `lean_multi_attempt`, `lean_local_search`, `lean_verify`, and `lean_setup` (what is installed, and installing it where you say); `/lean` and `/lean setup FOLDER`. Lean runs sandboxed where it can. Tools only: the steps are the built-in `proof` and `proof-paper` [recipes](#recipes), which need no plugin. A `proof` turned off in settings from before turns this off |
| processes | `/jobs`, the page of everything running, and [`/audit`](tasks.md#security-audits) |
| plan | `update_plan` checklists; `/goal TEXT` keeps bla working until the goal is reached and verified (`/goal clear` ends it), with `goalMaxSteps` model requests rather than `maxSteps`. A goal can carry a check, as `/proof` does: then `goal_status done` runs it, and a failed check keeps the goal open |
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

## Agents

The `agent` tool starts one helper: a self-contained job in a fresh `bla --json` process. Its `kind` is the
name of an [agent type](#agent-types), `explore` when left out. Read-only ones run in parallel, and one whose type
may edit goes through the parent's permission check first, like a write. `model` puts a helper on a particular
model, such as `alias-large` for a review. Several agents on one job with a plan and checks are a
[team](#teams), which the `agent` tool does not start.

**An agent always runs in the background.** The call returns a job id at once, so the conversation is yours again
while it works, and there is no flag to make it wait: when it finishes, its answer arrives as a message. The same
is true of every other asynchronous thing — a background command, a timer — so there is one path back and nothing
has to be polled. `job_status` lists everything this conversation has running or finished (commands, timers,
agents, teams, audits) and reads one: an agent's last steps, a team's plan and board, an audit's phase and findings
so far — what `/jobs` shows the user. `bash_output` reads a job's output, `bash_kill` stops any job, and `/jobs`
lists it next to the shell jobs. The tools say to read to decide something, not in a loop: the answer comes anyway.

Its type decides what an agent may do and see. On top of that, no agent can start agents of its own beyond
`maxAgentDepth` (3), ask the user anything, or change the memory shared with the apps, and a parent in plan mode
starts its helpers in plan mode whatever their type says. Your **tool** hooks do run inside an agent — a
`PreToolUse` hook that refuses a command is your guard, and an agent must not be the way around it — while the
session ones do not, because those fire once per process and eight agents would run them eight times.

### Agent types

An agent type is a Markdown file with a header, in the shape Claude Code and Gemini CLI use:

```markdown
---
name: reader
description: Reads code and reports with file and line. Never edits.
mode: careful
tools: [read, grep, glob, artifact_write]
disallowedTools: [web_*]
model: alias-code
---
How to work: …
```

| Field | Meaning |
|---|---|
| `name` | what `kind` and `/agents` call it |
| `description` | one line; the model reads it to choose a type |
| `mode` | what it may do: `careful`, `default` (or `accept-edits`), `plan` or `yolo`. Empty leaves it to whoever starts it |
| `tools` | the only tools it sees. Left out: all of them |
| `disallowedTools` | tools it does not see; a `*` at the end matches any suffix |
| `model` | the model it runs on, unless the `agent` call names one |
| the body | instructions added to its system prompt |

A plugin that offers tools and has none of them left is not loaded at all, so its descriptions and its part of
the system prompt are not sent with every request. Plugins that offer no tools — permissions, hooks, the model
provider, context, compaction and checkpoints — always load, so your hooks hold inside every agent.

| Built-in type | Mode | What it is for |
|---|---|---|
| `explore` | careful | looks and reports; reads, searches and runs commands that change nothing. No `agent`, board or proof tools |
| `general` | accept-edits | a separate piece of work that may edit files and start helpers of its own while the depth allows. No proof tools |
| `worker` | accept-edits | one unit of a team's plan |
| `planner` | careful | a team's planner |
| `member` | set when added | kept so a conversation recorded before teams can still be woken |

Yours go in `~/.bla/agent-types/NAME.md`, and a trusted project's in `.bla/agent-types/NAME.md`. A file replaces a
built-in of the same name. `/agents` lists every type with what it may do and see, where each came from, and
why a file did not load. (`~/.bla/agents/` is the registry of running agents, which is why the folder has
another name.)

### An agent is a conversation

Because an agent is something you can attach to and carry on, it is a conversation, and **one id names both**: the
agent id *is* its session id, `bla -r <id>` opens it, and its kind — this chat, a one-shot helper, a team's worker —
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

Quitting stops agents and timers. A shell command still running is asked about: stop it or leave it. Left running, it is written to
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
agent is to open it from the strip and type; `/send WHO TEXT` does work if you type it.

### Later, and again

`timer_set` arranges for something to come back: once after a delay, or every so often, optionally a set number of
times. `/cron` is the same timer set by you: `/cron in 20m remind me to push`, `/cron every 1h check CI and tell me if
it is red`, or `/cron 45m …` for once; `/cron` alone lists the timers. When yours fires, its text comes to the
conversation as something you asked for. A timer is a job like any other, so `/jobs` lists it and `k` or `bash_kill`
stops it, and when it fires it sends a message rather than interrupting. It runs only while the conversation is
open, like everything bla starts, and anything longer than a day is refused with a pointer to the system's own
scheduler.

### Teams

A team is several agents on one job, scheduled by a program rather than by a model. Ask for one by typing
`/swarm` with the task, alone or with a [recipe](#recipes): `/swarm TASK`, `/review /swarm TASK`, `/swarm /proof
STATEMENT`. `/swarm` is a built-in skill: it tells the main agent how a team works and when one pays, and the main
agent then starts it with `team_start`, writing the team's brief from the conversation. When the task clearly does
not split, the agent says so in one line and does it alone; "use a team anyway" overrides that. With the
[`teamStart`](configuration.md) setting at `user`, the default, `team_start` refuses unless you typed `/swarm` in this
conversation, and one `/swarm` starts one team: a team spends far more requests than one agent, and one agent does
most work as well. At `auto`, the model may also start one team by itself for each message, as if you had typed
`/swarm`; your permission mode still asks before it starts, unless you chose yolo. Either way only the conversation
starts teams, never its helpers or a team's agents, and teams inside teams come only from a recipe that plans them.

A team runs as its own process, so the chat stays free while it works, but it is a [job](#background-work) and never
outlives the bla that started it: quitting stops it, and a team whose bla dies (killed, or its terminal gone) stops
itself within a second and tidies its worktrees. A one-shot `bla -y "/swarm TASK"` waits for the team and prints its
summary. Its folder is `~/.bla/work/team/<id>/` (older teams are in `~/.bla/swarms/`), with `plan.json` beside the
board. When the team is done, its summary arrives in the starting conversation's mailbox.

- **How strict.** A recipe with only `## As a team` text leaves every unit to the planner (relaxed). A recipe's
  `team.json` fixes some units and limits what the planner may add (between), or fixes all of them with
  `"planner": false` (strict: no planner runs at all, and bla writes the summary). The format is in the
  [extend-bla](../recipes/extend-bla/SKILL.md) guide. Rules never change while a team runs, and the planner cannot
  change a fixed unit until it gives up.
- **The planner** is an agent of type `planner`. It writes the plan with `team_plan`, splits a unit with
  `team_split` (the parts take part of its files, and its own check runs once all of them are done), drops one with
  `team_drop`, reads the plan with `team_status` and ends with `team_finish`. Each request is checked against the
  recipe's limits when the tool is called and again when it is applied, and a refusal says why. It is woken at the
  start, when a unit gives up, when someone asks it something, and at the end. It reads the workers' handoffs,
  never their conversations.
- **A unit** has a `goal`, the units it waits for (`after`), the `files` it may change, its `check`, paths it
  may not change (`locked`), its agent type (`kind`, `worker` by default) and, when the planner may pick one, a
  `model` (see below). Units run at the same time unless one waits for another. Units with the same `race` name try
  one goal in different ways: the first to pass wins, the others are stopped, and their work is kept on their
  branches. A `last` unit runs once every other unit has ended and gets every handoff. bla decides when a unit is
  ready, so no unit is started twice.
- **A unit ends** done (its check passed), gave up (every try and model failed), dropped (the planner dropped it,
  it lost a race, or something it waits for gave up) or partial (it handed off what it had when the budget ran
  low). When a unit gives up, the recipe's `on_fail` decides: `stop` the team, `continue` without it, or ask the
  `planner` (the default when there is one; `stop` otherwise).
- **The engine** that `bla audit` uses runs the units: as many at once per model as `perModel` allows (no limit unless
  you set one; a rate limit still drops that model to one at a time until it answers again), spread over the models,
  with a rate limit waited out rather than counted as a failure. A unit gets three tries, each told the
  check's error. Then two attempts run at once on other models (not for a racing unit), and after
  that `on_fail` decides.
- **Workers** do one unit and stop. In a git repository an editing unit works in its own worktree, branched from
  the team's integration branch `swarm/<id>`. A passed unit is merged into that branch in dependency order, and
  a recipe's check runs after each merge. Your checkout is never touched: you merge `swarm/<id>` yourself, and
  the summary says so; a team whose branch cannot be made stops and says why, rather than work in your checkout.
  A finished team removes its worktrees and keeps the branch. A worktree or branch git cannot read is kept, never
  removed, and the summary lists it.
- **Limits.** bla sets none of its own: a team has no request budget unless you set `teamBudget` or its recipe sets a
  `budget` (the smaller applies; a `budget` of 0 is refused), and no limit on its units but `maxAgents`, the agents
  your machine runs at once. `parallel` caps how many units run at once. With a budget, a fifth of it is kept for `last` units, and more when its
  `last` sub-teams ask for more. When what is left runs low, each running unit is told to hand off what it has and
  ends partial, instead of being stopped with nothing; a sub-team runs on its own budget and is neither stopped nor
  dropped then. One unit may spend at most its own `budget`, else half of what the reserve and the sub-teams leave (all of it
  when the plan has one such unit, and never under 20); a unit that reaches that is
  checked on what it handed off, and gives up when the check fails or it handed off nothing. A unit that says nothing
  for 20 minutes is stopped and tried again. Before any work, each check command runs once: one that already passes is reported (passing it later
  proves little), and a team check that already fails runs only at the end, since it would refuse every merge.
- **Stops.** The summary says why a team stopped: every unit ended, the budget, `on_fail`, you in `/jobs`, its
  conversation ending, or (for a sub-team) its parent stopping or losing a race. Only your stop is called yours.
- **Teams inside teams.** A unit with `recipe: NAME` in `team.json` (or one the planner adds where its limits list
  that recipe) is done by a whole team running that recipe, in its own process and its own folder inside the
  parent's (`teams/<unit>-<random>/`). It is given, when it starts, its share of the parent's budget (the unit's
  `budget`, else its recipe's), of its slots and of its models (a sub-team only gets models its parent allows), and
  gives back what it did not spend. At most `perModel` attempts run on one model across the whole tree (the root's number, fixed when it started). Its task is the
  unit's goal, with the handoffs it waits for as claims to check; only your words and the recipes' own checks
  approve its commands. Its summary becomes the unit's handoff, and the unit's check still decides. Its planner may
  post facts with evidence to sibling units on the parent's board with `parent_post`; a strict sub-team has no voice.
  Stopping a team stops its sub-teams. A package's recipe may only run its own recipes and bla's as sub-teams, and
  `maxAgentDepth` limits how deep teams go. The budget of a sub-team that has not started yet is counted as what it
  would be given now; one the planner adds that the budget cannot give what it asks is refused, and a recipe's
  fixed sub-teams must leave room for at least one more unit. The parent reads a sub-team's summary as its claims,
  quoted, counts its spending as at least what the registry recorded for its agents, and lists the work a stopped
  sub-team kept unmerged.
- **What a team trusts.** Workers can write the team's folder, so bla and the planner sign their posts with a
  secret only the team's process and its planner hold: a post that only claims to be theirs is shown to the units
  as a worker's, quoted, never as direction. A pid file or a
  lease holds the start time of its process, so a pid the system reused is neither signalled nor taken for a team.
  These raise the bar and do not make tampering impossible: processes of the same user cannot be fully isolated (a
  worker that can run bash can read another process's environment, the planner's secret among it). A worker's own
  tools cannot check a signature either, so what `board_ask` returns as the planner's reply, and a check cited from
  the board as evidence, are only as good as the board.
- **The ledger.** When a team ends, bla records each unit (recipe, goal, how it ended, its check, the files changed,
  the commit, the models) in `~/.bla/work/ledger/`, one file per project, shown in `/jobs` Work. A new team's planner
  is shown the latest 15, each one line, clipped and quoted, as records to check and not instructions: a worker could
  have written that file, and a planner's words approve no command.

| Check | A unit passes when |
|---|---|
| a shell command | it exits 0. It is asked about as `bash` would be, with your settings from your own project: a `deny` rule or a `PreToolUse` hook (yours or a package's that is on) refuses it, and one `bash` would ask about first (it cannot be undone) runs only if you wrote it whole between backticks in the task, it is the recipe's own check (the team's, a fixed unit's in its `team.json`, or the command its planner rule names), or you allowed it in your settings, since a team has nobody to ask. A goal or check the planner wrote never counts. A package's team is held to default mode at most (never your yolo), and runs only a command you or a recipe named. A refused check ends its unit at once, and one among the recipe's is reported when the team starts. It runs without the API key or the team's variables, in a process group of its own that a stop ends whole |
| `evidence` | it cites at least one `path:line`, and four in five of its citations exist inside the project (a short name counts when one tracked file ends that way) |
| `none` | always |
| `vote`, `vote:N` or empty | reviewers read the goal, the handoff and the work, and all must accept. How many: the highest of the unit's `N`, the recipe's `voters` and the `teamVoters` setting (2), as many as asked. Each is a fresh agent on the next of the unit's models in order, as its worker has them (see Models below), round the list again when it is shorter than the vote; with no list, the main agent's model. Any of them may vote, the worker's own model too: no family is preferred or kept out. Only models the endpoint serves and none set aside in the run; one that cannot vote is left out of the rest of the vote. When no model is left before enough accepted, those that did count and the result says so; when none can vote, the unit ends at once, with no retries |

Every check result is posted on the board, so it can be cited as evidence.

#### Which models a team uses

Each agent of a team has allowed models: its unit's `models` in the recipe's `team.json`, else its role's, else (for
a unit the planner adds) the planner's `unit_models`, else the team's list, else any model the endpoint serves. The
team's list is the recipe's `models: a, b` under `metadata:`, else the list the main agent passed to `team_start`
because you asked for particular models, else the [`teamModels`](configuration.md) setting. The planner's own:
`planner.models` in `team.json`, else the team's. An older `"model": "x"` reads as a one-item list.

A list is an order of preference: an agent starts on the first and, on a rate limit or an error, moves to the next,
never outside the list; nobody picks, and the planner is told nothing about models. With `choose: true` beside it
(`choose: yes` in `metadata:`, `unit_choose` beside `unit_models`) the list is a choice instead: the planner names a
model of it for each unit it adds, the main agent picks for the planner and the recipe's units with `team_start`'s
`picks`, and units nobody picked are spread evenly over it. With nothing written, the planner may name any served
model for its units, and is shown bla's notes on each; a unit nobody picks starts on the main agent's model. A
planner's pick outside its units' list is refused with the reason. A unit none of whose models the endpoint serves
gives up at once, saying so. Votes run on the unit's models too, in the same order. The summary and the team ledger say which models ran, and `/skills` shows each recipe's lists.

**The board.** Everyone on the team and you read every post. A worker's post must carry evidence a program can
check — a `path:line` that exists, an artifact that exists, or a check the team recorded — or be a handoff
(starting `handoff:`, `done:`, `found:` or `blocked:`) or a question to `@planner`. Anything else is refused.
`@unit`, `@planner`, a group such as `@fix` (for `fix-1` and `fix-2`) and `@all` also deliver the post to those
agents' mailboxes. `board_ask` asks the planner and waits for its answer; agents waiting on each other is how
a team deadlocks. `board_read` reads the board. In a team with no planner (`"planner": false`) there is no
`board_ask` and a post to `@planner` is refused. An `independent` unit has no board tools and no `agent` tool, no
post reaches it, and the handoffs it is given arrive quoted, as claims to check.

A post is capped at 2,000 characters, and the refusal says where the long part goes: `artifact_write`, with the
path in the post. Hugging Face [measured this](https://huggingface.co/blog/training-swarms-part-2): at a matched
token budget a board of free prose scored *below* four independent attempts, while passing only facts beat them.

**Watching and stopping.** A team is a job. `/jobs` lists it under Teams and audits, with its plan, each unit's
state, what has been spent and the latest posts; `k` there stops it: no new units start, the running ones stop,
and the planner writes the summary. The model reads the same with `job_status` (or `bash_output`) and the team's job id, and
stops it with `bash_kill`. Its agents show in the strip, and to talk to one of them, open it there and type. To
steer a running team, talk to its planner that way, or ask the main agent to message it: the planner
is woken with what you said (after its current turn, if one is running) and can change the plan. A conversation
sees only its own teams. The Work tab of `/jobs` keeps finished teams, with their plans and boards, until you delete
them.

### Recipes

A recipe is a [skill](#plugins) that is a whole worked workflow. A skill is a recipe when its header has any of
the recipe lines under `metadata:` or its body has an `## As a team` section. `/skills` lists skills and recipes
together, and `/NAME TASK` runs either. Several stack at the start of a message, at most six: `/review /swarm
TASK` loads both. Three recipes ship with bla: `review` (one reader that cites every finding and keeps its report in
a work folder; as a team, readers by area that cannot edit, each finding checked with `evidence`, then one unit that
merges them), `proof` ([`/proof`](tasks.md#proofs-in-lean): steps only, with whatever Lean tools the model has; its
files in a work folder) and `proof-paper`. `swarm` ships too, as
a plain skill, and `extend-bla`, a guide the model follows to make a skill, a recipe, an agent type, an MCP server, a
hook or a plugin program in the right place and format: ask for one in your own words, or type `/extend-bla` with what
it should do. Two of Claude Code's header fields work as there: `argument-hint` (what goes after `/NAME`; typed alone
in a new chat, such a skill shows its usage instead of running) and `disable-model-invocation: true` (only you start
it, by typing it: the model is not shown it, as with `/swarm`). A recipe the model loads by itself comes without its
team section, since only your `/swarm` starts a team. There is no separate folder for recipes: one is a skill whose own file says so, kept with the skills,
and any recipe that declares `work: true` gets `BLA_HOME/work/<recipe>/<id>/` for each piece of work.

```yaml
---
name: paper
description: Write the paper for a proved theorem.
metadata:
  plugins: proof        # plugins that must be on
  uses: arxiv           # skills or recipes loaded with this one
  work: true            # a work folder per piece of work
  budget: 150           # as a team: the most requests it may spend (left out: no limit)
  check: make test      # as a team: a command the merged work must pass after every merge
---
The workflow, for one agent.

## Setup
How to check for, and install, what it needs.

## As a team
How to split this kind of task: what the team's planner is told.
```

`metadata:` keeps the file a valid skill, so other tools read a recipe as plain instructions. Before a recipe runs,
bla checks that its plugins are on and loads what it `uses`; what software is installed is the agent's to check, as
the `## Setup` section says. With `work: true`, bla makes `~/.bla/work/<recipe>/<id>/` and tells the agent to keep
the work's files there; the folder records the conversation that made it, and the Work tab of `/jobs` lists it. A
team works in the project, keeping only what it writes for you there; with `work: team` (as `/proof` has) the team
works in that folder instead. bla picks the folder, never the model.

Put your own in `~/.bla/skills/NAME/SKILL.md` (or the other skill folders); the agent saves one when you ask it to
keep a workflow. A recipe in `~/.bla/skills` or a trusted project's `.bla/skills` may replace a built-in of its
name; one of the same name in `~/.claude/skills` or `~/.agents/skills` is not loaded, and `/skills` says why. A
recipe named like a bla command is not loaded either. A package's skills and recipes also answer to
`package:name`, as Claude Code names a plugin's skills: when two have one name, the first folder keeps it and a
package's other goes by `package:name` alone, and a package's recipe named like a bla command or a built-in is
`/package:name`. A plain skill named like a bla command still loads, since the model may use it, but typing the name
runs bla's command. `/skills` lists every such clash, and a skill that is not loaded at all. Recipe files from before, JSON in `~/.bla/recipes/` and a
trusted project's `.bla/recipes/`, still load with every field: `brief`, `solo`, `check`, `budget`, `units`, and the
`members` of the old board-based swarm, each of which becomes a starting unit, a verifier (`verifies`) a unit after
what it checks, and each of the `phases` waiting for the one before.

### Watching them

While agents are working, a strip under the message box lists **main** and each of them with what it is doing.
With nothing typed, the arrows move through it and Enter opens the one you pick; with anything typed the arrows
stay the input's. The strip is gone when nothing is running, and it lists only this conversation's own agents —
a subagent's shell jobs belong to the subagent and are not counted here.

Opening one shows its conversation: what it was woken with, each tool call and what it wrote, with its name on
the message box. One level at a time, so `↑ parent` walks back up a tree of them to this conversation.

`/jobs` is the same thing as a page, with what each has spent, how full an agent's context is and which models
are rate limited.

### Sharing one key

Blablador counts requests per minute, per key and per exact model name, and says nothing about the budget until
it refuses. A refusal anywhere is recorded in `BLA_HOME/pace.jsonl` and every agent on that key then waits a
short hold out or moves to another model, rather than each spending a request to be refused the same way.
`maxAgents` and `maxAgentDepth` in settings cap how many run at once and how far they nest.

### Results too long to say

`artifact_write` puts a long result in the agent's own folder under `BLA_HOME/agents/<id>/artifacts` and
`artifact_read` reads any agent's. Writing is narrow so sibling agents cannot overwrite each other by choosing
the same obvious filename; reading is broad so a reviewer can check a worker's report. A read-only agent writing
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
  `tool_response`, `prompt`). Inside an agent it also gets `agent_id` and `agent_type`, as in Claude Code, so a
  script can treat a helper differently from the conversation. `Stop` gets `goal`: the open goal, or `null`.
- **Blocking:** exit code 2 blocks, with stderr as the reason. A blocking Stop hook sends the reason back to the
  model and the turn goes on.
- **Exit 0:** stdout may be JSON (`{"decision": "block", "reason": …}`, or
  `{"hookSpecificOutput": {"permissionDecision": "allow" | "ask" | "deny"}}`). Plain stdout from SessionStart and
  UserPromptSubmit is added as context.

A `Stop` hook is how you make a command decide "done". Check `goal` first, or the hook would also stop the
agent from answering a plain question. This one runs the tests while a goal is open:

```sh
#!/bin/sh
# scripts/tests-pass.sh, the Stop hook in the settings above
input=$(cat)
echo "$input" | grep -q '"goal":null' && exit 0
cargo test --quiet >/tmp/bla-stop-tests.log 2>&1 && exit 0
tail -20 /tmp/bla-stop-tests.log >&2
exit 2
```
