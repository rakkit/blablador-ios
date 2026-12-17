---
name: extend-bla
description: Make or change something that extends bla — a skill, a recipe, an agent type, an MCP server, a hook or a plugin program — in the right place and format.
argument-hint: "[what it should do]"
---
Help the user make one of these, in bla's format. First settle what it is for: ask in one question if the request
leaves the job unclear. Then pick the kind that fits, show the user the whole file before writing it, write it, and
say how to try it. Never put a key, token or password in any of these files.

Which kind:
- **A skill**: instructions the model follows for one kind of task ("how we write release notes").
- **A recipe**: a skill that is a whole workflow with needs of its own — plugins that must be on, other skills it
  loads, a folder to keep its work, or a way to run it as a team.
- **An agent type**: what a helper agent may do, which tools it sees and which model it uses ("a reader that never
  edits").
- **An MCP server**: an outside program that brings tools.
- **A hook**: a command bla runs on an event ("run the formatter after every edit").
- **A plugin program**: new tools or checks written as code, in any language.

## Skills and recipes

One folder per skill, `~/.bla/skills/NAME/SKILL.md` (a project's own go in its `.bla/skills/NAME/`, read once the
project is trusted). Write it with the skill tool, action create; it asks the user first. Other files in the folder
(templates, examples) are read with the skill tool, action view and file.

```markdown
---
name: release-notes
description: Write release notes from the merged pull requests since the last tag. Use when asked for release notes or a changelog.
argument-hint: "[version]"
---
1. List the merged pull requests since the last tag: ...
2. ...
```

- `name`: lowercase letters, digits and hyphens; the folder has the same name. Not the name of one of bla's own
  (`review`, `proof`, `proof-paper`, `swarm`, `extend-bla`) unless the user means to replace it.
- `description`: what it does and when to use it, specific. The model decides from this line alone whether to load
  it, so "Helps with docs" is useless and "Checks that every setting in docs/configuration.md matches src/config.rs"
  is right.
- `argument-hint` (optional): what is typed after `/NAME`. With one, `/NAME` typed alone in a new chat shows how to
  use it instead of running.
- `disable-model-invocation: true` (optional): only the user starts it, by typing `/NAME`; the model is not shown it.
- The body: steps a capable person could follow, short. Say how to check the result, and what not to do.

**A recipe** is the same file with any of these under `metadata:`, or a `## As a team` section:

```markdown
---
name: docs-check
description: Find statements in the docs that the code contradicts, each with both places as path:line.
metadata:
  plugins: web
  uses: style-guide
  work: true
  budget: 80
  check: python3 scripts/check_docs.py
---
How one agent does it: ...

## As a team

How to brief a team: split by folder, one unit each, ...
```

- `plugins`: plugins that must be on (comma-separated); without them `/NAME` says what is missing.
- `uses`: other skills loaded with it.
- `work: true`: a folder for each piece of work, `~/.bla/work/NAME/ID/`; tell the body to keep its files there. A team
  of this recipe still works in the project. `work: team`: the team works in that folder instead (a proof's units all
  read its Statement.lean there); bla picks the folder, never the model.
- `budget`: the most requests a team may spend. Leave it out for no limit: the user's `teamBudget`, if set, still
  applies, and the smaller of the two wins.
- `check`: a command the team's merged work must pass after every merge (a test suite). It must give the same answer
  every time and exit 0 only on success; a test suite or a script, never "ask the model". bla runs it once before any
  work: if it already fails, it runs only at the end.
- `voters`: the fewest models that vote on a unit that has no check a program can run (at least 1; the user's
  `teamVoters` setting may ask for more).
- `parallel`: the most units the team runs at once.
- `## As a team`: how the planner should split the work when the user types `/NAME /swarm TASK`. Say how to split it
  into units that can each be checked on their own, which agent type each unit uses, and what each unit's check is.
  Start small: one unit, and more only when it gives up.

Try it: `/skills` lists it (marked recipe if it is one), and `/NAME TASK` runs it.

### A team's shape: team.json

How much of a team the author fixes is up to the author:

| How strict | What the recipe has | Who makes the units |
| --- | --- | --- |
| relaxed | only `## As a team` text | the planner, all of them |
| between | `team.json` with some units and limits on the planner | bla makes the author's units; the planner adds others within the limits |
| strict | `team.json` with `"planner": false` | bla only; no planner runs |

`team.json` sits next to SKILL.md. Units run at the same time unless one waits for another, and each one's handoff
goes to whatever waits for it. Three words change that, and there are no conditions or loops:

- `after`: wait for these units (or race groups) to be done.
- `race`: units with the same race name try the same goal in different ways; the first to pass its check wins and
  the others are stopped.
- `last`: run once every other unit has ended, the planner's included; it gets every handoff.

A strict proof team: two provers race, each accepted by a reviewer who compiles its proof, then a reviewer and a
writer.

```json
{
  "roles": {
    "prover":   {"type": "worker", "brief": "Prove the statement in Statement.lean, which you never change."},
    "reviewer": {"type": "explore", "independent": true, "brief": "Lean has accepted the proof. Explain each step."},
    "writer":   {"type": "explore", "brief": "Write the proof's idea in plain words."}
  },
  "units": [
    {"id": "prover-1", "role": "prover", "race": "prove", "check": "vote",
     "goal": "Prove it with automation and library search. Write the whole proof to Attempt-prover-1.lean."},
    {"id": "prover-2", "role": "prover", "race": "prove", "check": "vote",
     "goal": "Prove it by induction or an explicit construction. Write it to Attempt-prover-2.lean."},
    {"id": "reviewer", "role": "reviewer", "after": ["prove"], "check": "none"},
    {"id": "writer",   "role": "writer",   "after": ["reviewer"], "check": "none"}
  ],
  "planner": false,
  "on_fail": "stop"
}
```

A proof team needs its statement first: the main agent writes Statement.lean in the recipe's work folder, confirms
it with the user, and starts the team, which runs in that folder because the recipe says `work: team`.

Between: bla's own `review` keeps a fixed last unit that merges the readers' findings, and lets the planner add only
read-only readers whose claims are checked.

```json
{
  "units": [{"id": "merge", "type": "explore", "last": true, "independent": true, "check": "evidence",
             "goal": "Merge every reader's findings into one report, each re-checked against the code."}],
  "planner": {"types": ["explore"], "check": "evidence"}
}
```

The fields:

- `roles`: a name and `type` (an agent type), `brief` (said before each unit's goal) and `independent`.
- A unit: `id`, `role` or `type`, `goal`, `after`, `race`, `last`, `check`, `files` (the files it may change), `locked`
  (paths it may not change), `independent`.
- `check` of a unit: a command that must exit 0; `evidence` (it cites a path:line, and four in five of those it cites exist); `none`; `vote` or `vote:N` (that many reviewers on the unit's
  models read the work and all must accept; empty means vote). bla runs each command check once before any work and says so
  when it already passes, since then passing it later proves little.
- `independent: true`: a unit that checks others' work is not handed the board, and the handoffs it gets are marked as
  claims to check.
- `planner`: `false`, or its limits: `max_units`, `types`, `check` (the check every unit it adds must have, or
  `program` for any check but a vote or none), `recipes`.
- `on_fail`, when a unit gives up after every try: `stop` the team, `continue` without it (what waits for it is
  dropped), or `planner` (it may split or drop the unit). Without it: `planner` when there is one, else `stop`.

Rules never change while a team runs, and the author's units cannot be changed by the planner until they give up.
`/skills` shows a recipe's team as stages, and the package install screen shows every command a team.json would run.

## Agent types

A file `~/.bla/agent-types/NAME.md` (a project's in `.bla/agent-types/`). Write it with the write tool; it asks the
user, because it is outside the project.

```markdown
---
name: reader
description: Reads code and reports with file and line. Never edits.
mode: careful
tools: [read, grep, glob]
disallowedTools: [web_*]
model: alias-code
---
How to work: read the files named, report each finding as path:line ...
```

- `mode`: what it may do. `careful` asks before any change (a reader), `default` changes files in the project,
  `plan` only reads. Never `yolo` unless the user asks for it in so many words.
- `tools` / `disallowedTools`: what it sees; leave both out for everything the conversation has.
- `model` (optional): a model name from `/model`; left out, the conversation's model.
- Not the name of a built-in type (`explore`, `general`, `worker`, `planner`) unless the user means to replace it.

Try it: `/agents` lists it with what it may do; ask for "an agent of type reader to …".

## MCP servers

Entries under `mcpServers` in `~/.bla/mcp.json` (a trusted project's `.mcp.json`). A program on this machine:

```json
{"mcpServers": {"notes": {"command": "npx", "args": ["-y", "some-notes-mcp"]}}}
```

or a server over Streamable HTTP: `{"mcpServers": {"tracker": {"url": "https://example.org/mcp"}}}`. Plain `http://`
only to this machine. Keep the other servers in the file as they are. `/mcp add safari` adds the Safari preset. Try
it: `/mcp` shows the server, its status and tools, after restarting bla.

## Hooks

Under `hooks` in `~/.bla/settings.json` (Claude Code's layout), one list per event (`PreToolUse`, `PostToolUse`,
`UserPromptSubmit`, `Stop`, `SessionStart`, `SubagentStart`, `SubagentStop`, `SubagentRetire`):

```json
"hooks": {"PostToolUse": [{"matcher": "Edit|Write", "hooks": [{"type": "command", "command": "cargo fmt", "timeout": 30}]}]}
```

The command gets the event as JSON on stdin. Exit code 2 blocks, with stderr as the reason. Read the settings file
and change only the `hooks` part. Try it: `/plugins`, Hooks tab.

## Plugin programs

A folder `~/.bla/plugins/NAME/` with a `plugin.json` and the program, in any language:

```json
{"name": "word-count", "description": "Counts words", "command": ["python3", "word_count.py"]}
```

The program reads JSON-RPC 2.0 requests from stdin, one per line, and answers each on stdout with the same `id`.
`initialize` comes first; its result says what the plugin offers, for example
`{"tools": [{"name": "word_count", "description": "Count the words in a text", "kind": "read", "parameters": {"type":
"object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}]}`. Then each call is a `tool` request
with `name` and `arguments`, answered with `{"content": "…", "is_error": false}`. A tool's `kind` decides how
permissions treat it: `read` runs freely, `write` like a file change, `exec` asks. Hooks into the prompt and into every
tool call are possible too (`pre_tool`, `post_tool`, `system_prompt`, `turn_end`); the whole protocol is in bla's
PLUGINS.md. The plugin never sees the API key. Try it: `bla plugins` lists it; start a new chat to load it.

For several of these at once, to share or install elsewhere, make a package instead: a folder in Claude Code's plugin
layout (`.claude-plugin/plugin.json`, `skills/`, `agents/`, `hooks/hooks.json`, `.mcp.json`), installed with
`/plugins install FOLDER`.
