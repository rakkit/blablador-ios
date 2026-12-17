# Which commands work in each client?

[Choose a client](../README.md) · [Terminal guide](../cli/README.md) · [How dispatch works](architecture/agent-engine.md)

**Trying `/effort high` on Mac?** In a Rust `bla` chat, type it at the prompt. In the native Mac app,
open the model menu and choose **Thinking effort → High** for a supported model. In the Swift fallback
CLI, use `--effort high` when starting the program. These paths save preferences differently.

This map compares **interactive slash commands**. Mac means the SwiftUI app. Desktop means the Rust
GUI on Windows, Linux, Raspberry Pi and macOS. iOS includes iPadOS. See [other inputs](#other-inputs)
for the Swift CLI, Xbox, Telegram and shell commands.

- **Yes** means the client recognizes that spelling. Arguments and effects can differ.
- **via bla** means the GUI recognizes the command and needs a Rust `bla` executable to run it.
- A named control or another `/command` is an alternative, sometimes only partial.
- **—** means no matching slash entry and no direct alternative listed. The model may still have a
  tool for the task. Unrecognized text in a GUI can go to the model as a question.

## Starting from bla

These names come from interactive `/help` and the built-in plugins. Availability depends on which
plugins are enabled. `/system` is handled directly even though it is absent from the help list.

| Terminal | Mac | Desktop | iOS | Android | What changes across clients |
| --- | --- | --- | --- | --- | --- |
| `/model` | Model menu | Model picker | Model menu | Model picker | Pick a model. The CLI opens a picker (`/model WORDS` narrows it) and saves a default. |
| `/effort` | Model menu | Thinking selector | Model menu | Model picker | CLI saves its default. GUI levels depend on the model. |
| `/new` | New chat | New chat | New chat | New chat | Starts a new session or conversation. |
| `/resume` `/sessions` | History | History | History | History | The CLI's `/resume` opens a picker of this project's sessions; its `/sessions` now only says to use `/resume`. Only the native Mac app has a [chat bridge](architecture/storage.md#interactive-cli-history-on-mac) with the CLI. |
| `/rename` | History menu, toolbar pencil | — | History menu | History drawer | Names a session or chat. The CLI also tells the Mac app. |
| `/feedback` | Settings > About "Send feedback", Help > "Send Feedback…" | Settings "Send feedback" link | Settings > About "Send feedback" | Settings > About "Send feedback" | Opens a GitHub issue prefilled with version and platform. The CLI also prints the address. Xbox has no equivalent. |
| `/status` `/context` | — | — | — | — | CLI only: session, model, the Blablador group of the key (on Blablador's own endpoint) and where the context window has gone, drawn as a grid. `/context` prints into the transcript, so a script can read it and the lines can be selected; `/status` opens the panel on the same page. |
| `/config` | Settings | Settings | Settings | Settings | CLI only as a panel: shows each setting, which file it came from, and what an untrusted project had ignored. The apps have their own settings screens. |
| `/autocompact` | Automatic | Automatic | Automatic | Automatic | CLI only: choose the token budget before the conversation is summarised, or `auto` to follow the model. The apps compact on their own threshold and offer no control. |
| `/usage` | — | — | — | — | CLI only: what this session has spent, the requests bla sent in the last minute, and the rate limits it was actually refused by. Blablador sends no quota headers, so what is left cannot be shown. |
| `/stats` | — | — | — | — | CLI only: a calendar of active days and tokens a day per model, from a local ledger. The apps keep no such history. |
| `/login` | Settings | Settings | Settings | Settings | Authenticate or replace a key. |
| `/voice` | `/talk` | `/talk` | `/talk` | `/talk` | Live conversation. Audio engines and interruption rules differ. |
| `/steer` | Steer button | — | Steer button | Steer button | CLI injects a message during the turn. The button stops the reply and sends the queued message. |
| `/memory` | Yes | Yes | Yes | Yes | **Different effect.** The CLI opens a window of the remembered facts, where `k` forgets one, or all. The apps toggle memory. |
| `/skills` | Yes | — | Yes | Yes | CLI opens the Skills and recipes tab of `/plugins` (a recipe is a skill that is a whole workflow); any of them runs as `/NAME TASK`, several stacked as `/a /b TASK`. Built in: the recipes `/review`, `/proof` and `/proof-paper`, and `/swarm`, which asks the main agent to run the task as a team. The apps open a manager. |
| `/mcp` | `/connect` | `/connect` | `/connect` | `/connect` | Server management. Local stdio servers require Mac, Desktop or CLI. |
| `/yolo` | — | Yes | — | — | Desktop changes command approval. CLI changes the session permission mode; Shift+Tab cycles the others (default, careful, plan), shown under the input box. App rules are per tool (`/permissions`). |
| `/safe` | — | `/default` | — | — | Return to default approval behavior. |
| `/goal` | Yes | — | Yes | Yes | Use `/goal TEXT` to start. In apps, use the banner to end a goal. |
| `/plan` | Plan card | — | Plan card | Plan card | Display progress. The CLI's plan permission mode (Shift+Tab) is separate. |
| `/decide` | Yes | — | Yes | Yes | CLI asks questions in sequence. The apps open the Clef form. |
| `/audit` | via bla | via bla | — | — | A GUI starts its own audit and renders its events; one started elsewhere is that one's to show and stop. |
| `/lean` | — | — | — | — | CLI only: what is installed for Lean's tools; `/lean setup FOLDER` installs Lean and Mathlib there. The apps reach it as `/proof setup`. |
| `/undo` | File change review | — | — | — | CLI restores checkpoints. Mac can undo recorded file changes. |
| `/compact` | Automatic | — | Automatic | Automatic | Manual summarization in CLI, threshold-based in Apple and Android. |
| `/btw` | Yes | Yes | Yes | Yes | A side question, answered from the conversation without being added to it. The CLI answers it with no tools and keeps neither the question nor the answer in the session; the apps answer it in a chat of their own. |
| `/jobs` | — | — | — | — | Background shell jobs, agents, timers and teams belong to the CLI. A team starts after `/swarm` (a built-in skill, see `/skills`) and runs in its own process. `/jobs` covers the conversation, the agents it started and the shell jobs, with what each has spent, which models are rate limited, and a view per job showing what it did. |
| `/agents` | — | — | — | — | CLI only: the agent types the `agent` tool and teams use. |
| `/cron` | — | — | — | — | A timer for this conversation: `/cron in 20m TEXT` or `every 1h TEXT`; the model sets the same timers with `timer_set`. App tasks use a separate scheduler. |
| `/tools` `/plugins` `/system` | — | — | — | — | Inspect the agent's tools or prompt. In the CLI `/plugins` is one window for packages, plugins, skills and recipes, agent types, MCP servers and hooks, with `/plugins install SOURCE`, `uninstall NAME` and `update NAME`. |
| `/help` `/exit` | — | — | — | — | CLI help and session controls. Type `/` in a GUI to browse its list. |

Aliases such as `/?`, `/q`, `/quit` and `/clear`, user skills and external plugin commands are excluded.
A fresh `bla /command` invocation and an interactive chat have different dispatch paths.

## Starting from an app

These spellings are absent from the standard CLI slash list. They include shortcuts for GUI actions,
platform integrations and alternate names for CLI features.

| App command | Mac | Desktop | iOS | Android | Purpose |
| --- | --- | --- | --- | --- | --- |
| `/files` `/paste` | Yes | Yes | Yes | Yes | Attach files or clipboard content. Accepted types vary. |
| `/photos` `/scan` | Yes | — | Yes | Yes | Photo selection and text extraction. |
| `/camera` | Yes | — | Yes | Yes | Capture a photo. Apple filters this by camera availability. |
| `/text` `/image` `/video` `/speech` | Yes | Yes | Yes | Yes | Select a reply mode. `/text` ends a media mode. |
| `/talk` | Yes | Yes | Yes | Yes | Voice conversation, corresponding to CLI `/voice`. |
| `/proof` | via bla | via bla | — | — | Runs bla's `/proof` recipe (in the terminal a recipe like `/review`, see `/skills`) and keeps the bla session for follow-up messages. `/proof setup` is bla's `/lean setup`, `/proof status` and `list` its `/lean`, and `/proof paper` its `/proof-paper` with the user as author. In the terminal `/swarm /proof STATEMENT` asks for a team, which is CLI only. |
| `/clone` `/voices` | Yes | — | Yes | Yes | Create or manage voices. |
| `/web` | Yes | Yes | Yes | Yes | Toggle search. CLI search is a tool. |
| `/images` `/python` `/calendar` | Yes | — | Yes | Yes | Toggle tools. `/images` differs from `/image`. |
| `/knowledge` | Yes | Yes | Yes | Yes | Manage or select knowledge bases. |
| `/connect` | Yes | Yes | Yes | Yes | Open connected tools. |
| `/permissions` `/tasks` | Yes | — | Yes | Yes | Open permissions or scheduled tasks. |
| `/room` `/proteins` | Yes | Yes | Yes | Yes | Open dedicated service panels. |
| `/folder` | Yes | Yes | — | — | Native Mac workspace tools vs. desktop shell working folder. Both GUIs also have an "Agent mode" toolbar button that picks the folder, or stops working in it. |
| `/telegram` | Settings | Yes | Settings | Yes | Computers configure the service. Mobile clients explain setup and open the bot. |
| `/drive` | Yes | — | — | — | Mac only, when Google Drive roots are available. |
| `/commands` `/careful` `/default` | — | Yes | — | — | Desktop shell controls. |
| `/memories` `/settings` | — | Yes | — | — | Desktop memory manager and settings. |

## Other inputs

- **Swift CLI fallback.** The [bundled shell script](../Blablador/Blablador/bla) calls
  [Blablador --cli](../Blablador/Blablador/Bla.swift). It handles `--model`, `--effort`, `--system`,
  `--thinking`, `--models` and `--help`. It sends interactive lines as questions. Run `bla --help`
  to identify your binary. The Rust help lists `sessions` and `plugins`.
- **Shell.** `bla telegram` sets up a bot and `bla audit` runs an audit.
  In a terminal chat `/swarm` asks the main agent to run the task as a team and `/audit` starts a background job.
- **Telegram.** The [bot](../cli/src/telegram.rs) handles `/new`, `/speak`, `/whoami`, `/start` and `/help` itself.
- **Xbox.** [Chat::send](../xbox/src/chat.rs) sends text directly. There is no slash parser.

## Maintaining the map

For every command change, compare [the dispatch paths](architecture/agent-engine.md#where-a-command-goes)
with [CLI plugins](../cli/src/plugins) and the [desktop table](../desktop/src/commands.rs).
Check a real invocation, including arguments, persistence, approval and unsupported inputs.
When a GUI gains a CLI spelling, change its cell and keep any remaining semantic difference in the last
column. Move an app-only row into the first table if it becomes a terminal command.

A useful first comparison for Mac and desktop is `/model`, `/effort` and `/new`. Each already has a
control that can supply the behavior. Permission changes and `/memory` require a separate decision
about semantics. Keep the table as a user reference even after the gaps close.
