# Commands, agents and the bla process

[System map](README.md) · [Conversation lifecycle](conversations.md) · [CLI user guide](../../cli/README.md)

## Where a command goes

Use the [command map](../commands.md) to compare spellings, UI alternatives and missing commands.
Use the sources below to trace what happens after pressing Enter.

A slash command belongs to the program that reads the input. A **tool** is an operation the model can request
during a turn. A **subprocess** is a program the host launches explicitly. These three paths have different
registries and permission checks.

| Input surface | Suggestion and dispatch path |
| --- | --- |
| Apple composer | [SlashCommand in Goals.swift](../../Blablador/Blablador/Goals.swift) → [ComposerView.runSlashCommand](../../Blablador/Blablador/ChatView.swift) → [ToolsPanel.Action](../../Blablador/Blablador/ToolsPanel.swift). Some commands, including `/goal` and `/btw`, reach [ChatStore.send](../../Blablador/Blablador/ChatStore.swift) as messages. |
| Android composer | [SlashCommands](../../android/app/src/main/java/de/fz_juelich/blablador/ui/SlashCommands.kt) → [ChatScreen](../../android/app/src/main/java/de/fz_juelich/blablador/ui/ChatScreen.kt) and `PanelAction`. |
| Rust desktop | [TABLE and parse](../../desktop/src/commands.rs) → [App::run_command](../../desktop/src/app.rs). The composer also handles [side questions](../../desktop/src/aside.rs). |
| Terminal | [TUI](../../cli/src/tui.rs) → [built-in dispatch](../../cli/src/main.rs) and [plugin commands](../../cli/src/plugin.rs). |

**Example — thinking effort.** In a terminal chat `/effort high` changes the agent's effort and saves the CLI
default. In the native GUI, use the [model menu](../../Blablador/Blablador/ChatView.swift) or
[Settings](../../Blablador/Blablador/SettingsView.swift). Both call `ChatStore.setEffort`.
[ReasoningEffort](../../Blablador/Blablador/BlabladorAPI.swift) stores a per-model preference in UserDefaults.
The Apple slash table has no `/effort` entry. Unrecognized text can go to the model as a question.

Swift offers only supported levels. For example, some models toggle between Off and High. The default is
Medium when available. The API retries alternative request fields on 400 or 422, remembers a working form and
can fall back to omitting effort. Compare
[Android](../../android/app/src/main/java/de/fz_juelich/blablador/data/ReasoningEffort.kt),
[desktop](../../desktop/src/effort.rs) and the [CLI provider](../../cli/src/plugins/openai.rs) when changing
model support.

## Native Mac agent

Selecting a folder — the **Agent mode** button in the toolbar, `/folder`, or **+ → More → Work in a folder** —
sets `Conversation.workspace`. The Mac app builds its own context and executes its own tools.

1. [ProjectOverview](../../Blablador/Blablador/AgentChanges.swift) gathers Git state, recent commits, a file
   tree, build hints and short extracts of instructions. It reads up to 3,000 characters per instruction file
   and caps the overview at 14,000 characters.
2. [ChatStore](../../Blablador/Blablador/ChatStore.swift) streams model responses and dispatches tool calls.
   [ToolPermissions](../../Blablador/Blablador/Permissions.swift) filters disabled tools. `authorize` checks
   the rule, chat-specific grants and pending approval. Each request belongs to a chat.
3. [AgentTools](../../Blablador/Blablador/AgentTools.swift) resolves file paths including symlinks. Leaving
   the folder has separate read and write permissions. Edits also use the files rule. Shell commands use the
   command rule and run through `zsh -lc`. A working directory alone does not sandbox a shell.
4. Steps attach to the reply. [AgentViews](../../Blablador/Blablador/AgentViews.swift) and
   [AgentChanges](../../Blablador/Blablador/AgentChanges.swift) present approvals, output, diffs and undo
   where available.

The Rust desktop can run commands in a chosen folder using its [own tool loop](../../desktop/src/chat.rs) and
[shared shell classification](../../shared/src/shell.rs). It does not run the Swift file tools. The two toolbar
buttons are not equivalent: the desktop's sets `workspace` and `commands` together and clears both, since
`chat.rs` requires both before it offers command tools, while the Mac's sets the folder alone and leaves every
call to `ToolPermissions`.

## Which bla runs?

| Launch path | Executable selection |
| --- | --- |
| Native Mac GUI | [SecurityAudit.executable](../../Blablador/Blablador/SecurityAudit.swift) uses the bundle's `Contents/Resources/bla`, also used for proofs and Telegram setup. |
| Terminal | The shell resolves `bla` on `PATH`. [Mac Settings](../../Blablador/Blablador/Bla.swift) can link the bundled executable into a writable install directory. Homebrew also links it. |
| Rust desktop | [find_bla](../../desktop/src/audit.rs) tries the executable directory, then `../Resources`, `PATH`, user install locations and common Mac paths. Release archives carry both binaries. |

The Mac-only [Xcode build phase](../../Blablador/Blablador.xcodeproj/project.pbxproj) runs
[embed-cli.sh](../../scripts/embed-cli.sh). With Cargo and matching targets it builds release binaries for the
requested architectures and embeds `bla` and `blablador-rust-gui`. The latter is a separate application. The
script reuses unchanged signed bytes so a no-op rebuild does not invalidate the app signature.

Without Cargo the [bundled script](../../Blablador/Blablador/bla) calls
[Launcher](../../Blablador/Blablador/BlabladorApp.swift) with `--cli`. This runs
[BlaCommand](../../Blablador/Blablador/Bla.swift), a Swift chat fallback with a smaller interface. It cannot
provide Rust audit, proof or Telegram setup events. A fresh terminal build does not replace a copy inside an existing app.

## When a GUI starts bla

```mermaid
sequenceDiagram
    actor User
    participant App as Native Mac or Rust desktop
    participant CLI as bla subprocess
    User->>App: /proof statement
    App->>CLI: Start with --json and the request
    CLI-->>App: session event with id
    App->>App: Store id on the proof chat
    loop Output lines
        CLI-->>App: Reply text or tool events
        App-->>User: Update the chat
    end
    User->>App: Follow-up in the same chat
    App->>CLI: Start again with -r and saved id
    CLI-->>App: Events for the resumed session
```

- **Proofs.** [LeanProof.swift](../../Blablador/Blablador/LeanProof.swift) and
  [proof.rs](../../desktop/src/proof.rs) use `--json --quiet --mode accept-edits` in a dedicated proof work
  directory. The GUI forwards its key and endpoint in the subprocess environment. A session ID survives the
  process. The [proof plugin](../../cli/src/plugins/proof.rs) owns setup, the locked statement, attempt
  ledger, Lean checks, allowed axioms and optional paper generation. Setup is explicit. `BLA_PROOF_HOME`
  relocates the CLI proof store. The apps can pass `BLA_AUTHOR_NAME` for attribution. See
  [setup, swarm and paper modes](../../cli/docs/tasks.md#proofs-in-lean).
- **Audits.** [SecurityAudit.swift](../../Blablador/Blablador/SecurityAudit.swift) and
  [desktop audit.rs](../../desktop/src/audit.rs) consume the distinct `bla audit … --json` protocol.
  [The runner](../../cli/src/audit.rs) owns job state under `~/.bla/audits/<id>/`. The apps can launch,
  follow, stop and resume runs. Progress, temporary `working` entries and completed `output` lines feed the
  UI. The Mac stores model output in the thinking trace and records the outcome as a chat even after the sheet
  closes. A final `done` event can carry `fix_prompt` alongside the report. Keep the report, SARIF and
  `fix-prompt.md` compatible with the [CLI guide](../../cli/docs/tasks.md#security-audits).

### Telegram setup

The Mac [TelegramSection](../../Blablador/Blablador/TelegramSetup.swift) and
[desktop panel](../../desktop/src/telegram.rs) run `bla telegram` with `--json` and a subcommand
(`detect`, `setup`, `off`/`uninstall` or `give-back`; `setup --from-hermes` takes over a Hermes bot). They
supply the API key and endpoint in the environment. A new BotFather token goes in `BLA_TELEGRAM_NEW_TOKEN`,
never on the command line, and `BLA_TELEGRAM_TOKEN` and `BLA_TELEGRAM_NEW_TOKEN` are both in `SECRET_ENV`, so
neither reaches a shell command, hook or plugin the agent starts. Render the `pair` event's
`t.me/<bot>?start=<code>` link as a QR code while the process waits for the owner to press Start.
On iOS and [Android](../../android/app/src/main/java/de/fz_juelich/blablador/ui/TelegramScreen.kt),
the app explains computer setup and opens the bot.

[CLI setup](../../cli/src/telegram_setup.rs) stores the bot and allow list in `~/.bla/telegram.json`.
It installs `bla serve --telegram` at login through launchd on Mac (`de.fz-juelich.blablador.telegram`),
a systemd user unit on Linux (`bla-telegram`) or a Windows Startup script. Taking over a Hermes bot
marks its Telegram settings in `~/.hermes/.env` and restarts the gateway so only one poller runs.
`give-back` restores those settings from the `.env.before-bla` copy and deletes the copy once that succeeded.
`telegram.json`, the service file and that copy are created `0600` through `secret::write_private`.
The [serving process](../../cli/src/telegram.rs) handles messages and approvals separately from the setup UI.

### Mac storage commands

The CLI can also start the native Mac app through `Blablador --memory` or `Blablador --chats`.
See [history exchange](storage.md#interactive-cli-history-on-mac) and [memory ownership](storage.md#memory-and-search).

### Compatibility checks

For proof changes, check `proof_start`, `proof_verify` and `proof_record_attempt` together. Verification uses
the locked statement and checks the axioms. The ledger also supplies model names and dates for the generated
paper's acknowledgements. Keep `/proof setup` opt-in and one-shot progress visible to GUI consumers.

For audit changes, keep the shared roster distinct from the runner. Preserve model family independence,
resumable state and separate report and trace output. A slow job can still be active. Check the transition
from `working` to `working_done` and `output`, including an attached GUI.

When changing events, inspect [CLI output](../../cli/src/ui.rs) and the corresponding parsers above. Exercise
[LeanProofTests](../../Tests/BlabladorTests/LeanProofTests.swift),
[SecurityAuditTests](../../Tests/BlabladorTests/SecurityAuditTests.swift) and the matching Rust tests. Verify
session resumption separately from audit resumption.

## Inside a terminal turn

[Agent::turn](../../cli/src/agent.rs) calls the provider, processes tools and repeats within a step budget.
Three behaviors there are easy to break and worth preserving: a used-up step budget makes **one last request
with no tools**, so a turn ends with where things stand instead of mid-air; the same tool call with the same
arguments a third time in one message comes back with a note instead of running again; and
[compaction](../../cli/src/plugins/compaction.rs) keeps the user's limits and corrections and the still-open
request word for word, and tells the next turn not to redo finished work.
The [host](../../cli/src/plugin.rs) assembles prompts and tools, applies permission and hook decisions, and
dispatches plugins. The CLI has its own [settings and project trust](../../cli/docs/configuration.md#settings-and-trust),
[sessions](../../cli/src/session.rs) and [external plugin protocol](../../cli/PLUGINS.md).

| Extension point | What to preserve |
| --- | --- |
| [Context](../../cli/src/plugins/context.rs) and [skills](../../cli/src/plugins/skills.rs) | Instructions are loaded from root to working directory. `AGENTS.md` wins over `CLAUDE.md` per directory. Project skills require trust. Only the name and description enter the prompt until a skill is loaded. See [contributor skill discovery](../../CONTRIBUTING.md#working-with-agents). |
| [Agents](../../cli/src/plugins/agents.rs) and [background jobs](../../cli/src/plugins/processes.rs) | A child `bla --json` has no interactive approver. Explore uses `careful` so it can issue read-only searches. General uses `accept-edits`. Background jobs expose output and cancellation through `/jobs`. |
| [Swarm](../../cli/src/plugins/swarm.rs) | The coordinator and workers communicate through a board with mentions. Workers resume separate sessions. [swarm_view.rs](../../cli/src/swarm_view.rs) reads the live board, per-member logs and state. |
| [MCP](../../cli/src/plugins/mcp.rs) | Stdio or Streamable HTTP from `~/.bla/mcp.json` and a trusted project's `.mcp.json`. Tools use `server__tool` names. A server's `readOnlyHint` is a suggestion, not a promise: `Tool::asks_first` makes each MCP tool ask until a rule or **Always** covers it, and plan mode refuses it. Plain http goes only to a host that parses out as exactly `localhost`, `127.0.0.1` or `::1`. External CLI plugins use a separate protocol. |
| [Voice](../../cli/src/voice.rs) and [Telegram](../../cli/src/telegram.rs) | Voice enters the chat loop through the keyboard input channel. Telegram keeps a session per allowed chat and waits for approvals there. |
