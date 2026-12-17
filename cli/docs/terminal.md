# Using the terminal

[Back to bla](../README.md)

## Command-line options

| Option | Effect |
|---|---|
| `-m, --model ID` | model (default `deepseek-v4.1-flash-at-hzdr`; `/model` in a chat opens a picker of the provider's models (`/model WORDS` narrows it); picking one switches, saves a new default and says its context size, worked out as Hermes does: `src/context.rs`) |
| `-e, --effort LEVEL` | thinking: off, low, medium, high, max |
| `-s, --system TEXT` | extra instructions |
| `-t, --thinking` | show the thinking in one-shot mode (a chat always shows it, dimmed) |
| `-c` / `-r [ID, name or search terms]` | Continue the last session here, or resume by ID or exact name. `bla -r` opens a picker of this project's sessions; `--all` shows every project. In the picker Ctrl+A toggles all projects, Ctrl+B filters by Git branch, Ctrl+P previews, Ctrl+R renames and Ctrl+D deletes after a second Ctrl+D. On Mac it also lists [app chats](../../docs/architecture/storage.md#interactive-cli-history-on-mac). |
| `--mode MODE` | default, careful, plan, yolo |
| `-y, --yes` | approve everything that would ask |
| `--no-tools` | just answer |
| `--no-plugin NAME` | turn a plugin off for this run |
| `--json` | events as JSON lines: text, thinking, tool_start, tool_end, usage, error |
| `--quiet` | no update of bla at the start of a chat |
| `-l, --models` | list the models |
| `-v, --version` | the version, and whether a newer one is out (fast: it uses an answer less than six hours old) |
| `--update` | install a newer bla now (same as `bla update`) |

In one-shot mode only the answer goes to stdout; tool lines and questions go to stderr, so `bla … > file` works.

## Keyboard and output

| Action | Input |
| --- | --- |
| Move through the transcript | Mouse wheel, scroll bar or Page Up and Page Down |
| Select and copy | Drag over text |
| Expand a tool call or thinking | Click it, or use Ctrl-O for all |
| Complete a path | Type `@` and part of the path, then Tab |
| Insert a newline | Shift-Enter or a backslash followed by Enter |
| Recall an earlier message | Up or Down |
| Move by a word | Option-Left/Right, Ctrl-Left/Right or Alt-b/f |
| Delete one word | Option-Delete |
| Jump to the start or end of the line | Ctrl-A or Ctrl-E |

The status line shows the model, effort, folder, input tokens for the last request and output tokens
for the session. The commercial cost estimate is a comparison, not a bill. When the folder's Git
repository (on GitHub, with `gh` installed and signed in) has an open pull request, the status line ends
with `PR#39` underlined: clicking it opens the pull request in the browser. It shows the pull request
for the current branch, or the first open one when the branch has none.

Answers are written in pure white on a dark background and pure black on a light one, whatever text colour
the terminal profile uses. bla asks the terminal for its background when it starts; where the terminal doesn't
say (Windows consoles, for one) it keeps the profile's colour. 24-bit colours are used when `COLORTERM` is
`truecolor` or `24bit`, and the nearest of the 256 standard colours otherwise.

## Inside a chat

Use `/help` to list commands available in this session. A plugin can add commands or be disabled.
The [command map](../../docs/commands.md) shows which spellings work in graphical clients.

| To… | Use |
| --- | --- |
| Start fresh or return to a conversation | `/new`, `/resume` (a picker, or `/resume ID`); `bla sessions` prints the list for scripts |
| Name the session | `/rename NAME`, or `/rename --reset` for the automatic title |
| See where the session stands | `/status` (session ID, agent ID, model, context and permissions, and on Blablador's own endpoint the account's group, such as internal or external, which sets each model's requests a minute), `/context` (how full the window is) |
| See or change settings | `/config` — each setting and which file it came from; `/autocompact` opens the window size directly |
| See what has been spent | `/usage` (this session, and the rate limits bla has run into), `/stats` (a calendar of active days, and tokens a day by model) |
| Inspect or change the model | `/model` (a picker; `/model WORDS` narrows it), `/effort` (a list of levels) or `/effort high` |
| Change credentials without quitting | `/login` |
| Attach a file or run a command yourself | `@path` (typing `@` lists matching files; Enter or Tab picks one) or `!command`, whose output goes to the model |
| View or change approval settings | Shift+Tab cycles the mode, shown under the input box; `/yolo` asks nothing. See [permissions](configuration.md#permissions). |
| Inspect the agent | `/tools`, `/plugins` (packages, plugins, skills and recipes, agent types, MCP servers, hooks; `/skills`, `/agents` and `/mcp` open their tab), `/memory` |
| Install and remove | `/plugins install SOURCE` (a GitHub owner/repo, a git URL or a folder; shown and asked first), `/plugins uninstall NAME`, `/plugins update NAME` (its new commits and what they add are shown and asked first) |
| Start a task and check its plan | `/goal TEXT`, `/plan`, `/goal clear` |
| Put a team or a recipe on a task | `/skills` lists skills and recipes; `/NAME TASK` runs one, `/a /b TASK` several; add `/swarm` to ask for a team (`/swarm TASK`, `/review /swarm TASK`); `/jobs` shows a team and `k` stops it; `/agents` lists the agent types. See [teams](plugins.md#teams) and [recipes](plugins.md#recipes) |
| Ask the Clef decision model | `/decide`, then follow the prompts. Press Enter on an empty line to finish. |
| Restore files changed by the last turn | `/undo` for checkpointed edits |
| Summarize older messages | `/compact` |
| Ask something on the side | `/btw QUESTION` — answered from the conversation, and kept out of it, so it costs nothing later |
| Report a problem or suggest something | `/feedback` opens a GitHub issue with your version and platform filled in |
| Stop the answer or quit | Esc or Ctrl-C to stop, Ctrl-C twice, Ctrl-D or `/exit` to quit. Quitting during a turn stops the turn first, then asks about anything still running |

`/status`, `/config`, `/usage`, `/stats` and `/autocompact` are the same window opened at a different place,
and the arrows drive it like a menu; `/jobs`, `/plugins` and `/memory` work the same way. The arrows only ever
stop on something they can operate, never on a line of text, and they always act on whatever has focus, so nothing
means two things:

| Where you are | ← → | ↑ ↓ | Enter |
| --- | --- | --- | --- |
| The tab bar | previous, next page | ↓ goes down a row | goes down a row |
| Overview / Models | pick one | up or down a row | down a row |
| The date range | pick a period | up or down a row | down a row |
| A row of the page | ← back up, → open a setting | move between rows (it stays on the last), or scroll | what the footer says for that row: open a setting, turn it on or off, go to it |
| A setting's choices | adjust the value | the same | apply and save |

Each row of controls is its own step, so ↓ walks down through them and ↑ walks back. `1`–`9` go straight into
that page's list, `Tab` jumps between the tab bar and the list, `PgUp`/`PgDn` move five rows, `[`/`]` and `r`
are shortcuts for the view and date rows, `/autocompact` opens the window scale on its own, `y` or `Ctrl+S` copies
the page to the clipboard, and `Esc` steps out of a setting without saving, or closes the window. The footer says
what Enter and `k` do on the row you are on; a key that does nothing there is not offered.

/config has two views: Change here, the settings it can change, and Set elsewhere, everything else that is
set (the model, endpoint, rules, plugins, environment and the files settings come from).

`/context` prints its page instead of opening a window, so it can be used in a script without anything
waiting for a key.

### While the agent works

Enter queues a message for the next turn. Up in an empty input takes the last queued message back for
editing. `/steer TEXT` supplies a correction at the next step without stopping the answer. Ctrl-X Ctrl-S
sends the current input as a steer, or the oldest queued message if the input is empty.

A command the agent runs appears with its output as it goes. **Ctrl-B** moves it to the background and gives
you the conversation back — the turn ends there, and a message arrives when the job exits. Use Ctrl-X Ctrl-B if
your terminal multiplexer has taken Ctrl-B, or click the hint on the line. Asking for a long build in the
background to begin with does the same thing without the wait.

`/jobs` lists everything running or finished — commands, agents and timers — with ↑↓ to move, `k` to stop the one
under the cursor and Enter to open an agent's conversation. Quitting stops every agent and team this conversation
started: exit means exit. Only shell commands still running (a dev server, a long build) are asked about; left
running, a command carries on after bla closes, its output is kept, and the next session here says what it found. `/exit`, Ctrl-D and a second
Ctrl-C all quit the same way, even during a turn: the turn is stopped, and if it has not stopped within 10
seconds its jobs, agents and teams are stopped and bla exits. A terminal that goes away stops them too, since
nobody is left to answer. For agents, teams and what else can run asynchronously see [agents](plugins.md#agents).

## Voice

`/voice` turns on the microphone. Whisper transcribes each turn and the computer's voice reads the reply
as it streams. Use `/voice drama` for Drama 3 or `/voice local` for the system voice. Use `/voice pt`
to start in Portuguese, for example. Otherwise bla learns the language from the first turn and can switch
after a longer utterance in another language. `/voice off` ends the conversation mode.

The meter above the input shows when bla is listening, transcribing or speaking. Press Esc or say a short
stop phrase to interrupt. During playback and a short interval afterwards, bla ignores other speech to
avoid answering its own echo. Wait for listening to resume before asking the next question.

The first `/voice` makes your terminal ask for the microphone, and the permission belongs to the terminal
program, not to bla. On Linux, building needs the ALSA headers (`sudo apt-get install libasound2-dev`).

## Telegram

`bla telegram` sets up a bot, pairs the owner and installs a background service on the computer. Scan the
QR code or open the pairing link and press **Start**. Use `bla telegram status` to check it, `start` or
`stop` to control it and `off` to remove the service. See [setup and Hermes handoff](../../docs/architecture/agent-engine.md#telegram-setup).

`bla serve --telegram` answers in a Telegram chat instead of this terminal: the same folder, the same
tools, the same memory, from wherever you are. Send a message and it works; send a voice note and it
listens, through the same Whisper the microphone uses. `--speak` sends the answers back as voice notes
read by Drama 3.

```sh
export BLA_TELEGRAM_TOKEN=123456:AA…          # from @BotFather
bla serve --telegram --telegram-allow 4242    # your chat id
```

The service `bla telegram` installs runs `bla serve --telegram --mode careful`: every command that
does more than look asks in the chat first. Group chats are refused unless `--telegram-groups` (or
`"groups": true` in `~/.bla/telegram.json`) says otherwise, because everyone in a group can then give
orders and answer approvals. An `always` answered in the chat lasts for that run only; it is never
saved to the project's approvals.

The token and the allowed chats can live in `~/.bla/telegram.json` instead:

```json
{ "token": "123456:AA…", "allow": [4242] }
```

**The allow list is not optional.** This gives whoever can message the bot an agent that reads files
and runs commands on the machine you started it on, so a message from any chat that is not on the
list is refused before the model sees a word of it, and the refused chat's id is printed so you can
add it if it was you. Start it without a list and it refuses to start at all. Anything that would ask
in the terminal asks in the chat — the command is shown and nothing runs until an allowed chat replies
`yes`, `always` or `no`, and after ten minutes with no answer it is a no.

In the chat: `/new` forgets the conversation, `/speak` turns reading aloud on and off, `/whoami` gives
the chat id, `/help` lists them. Each chat keeps its own conversation. Ctrl-C stops the bridge.

`BLA_TELEGRAM_API` points it at a bot API server of your own instead of Telegram's.
