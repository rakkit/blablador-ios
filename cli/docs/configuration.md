# Configure bla

[Back to bla](../README.md)

## Updates

At the start of an interactive chat, standalone builds periodically check for updates. The updater
downloads the matching binary, checks it against `SHA256SUMS.txt` and runs `--version` before
restarting. Use `bla update --check` to check manually or `bla update` to install.
Homebrew, Cargo and Mac app builds use their own installation method for updates.

- `BLA_NO_UPDATE_CHECK=1` disables the GitHub check.
- `BLA_NO_AUTO_UPDATE=1` allows the check and disables automatic installation.

## Sign in

1. Run `bla login`. The [Token Generator](https://token.blablador.fz-juelich.de) receives a request
   named `bla (command line) on <hostname>`.
2. Open the link, even on a different device for SSH. Sign in with your institution, match the code
   shown in the terminal and press **Approve**.
3. The terminal collects the approved key. You can also paste one or select a detected key by number
   while waiting. If the approval flow is unavailable, create a key in the prefilled form and paste it.

## The API key and where it lives

The key is looked up in this order, the first one that has it wins:

1. `BLABLADOR_API_KEY` — set it for one shell, or `setx` it on Windows.
2. The system keyring: macOS Keychain, GNOME Keyring/KWallet on Linux, Windows Credential Manager. The entry is
   service `de.fz-juelich.blablador`, account `apiKey` — on Windows its target name is
   `apiKey.de.fz-juelich.blablador`, visible under Control Panel → Credential Manager → Windows Credentials. The
   desktop app writes the same entry, so the two share a key. `BLABLADOR_NO_KEYRING=1` skips it.
3. The file `~/.bla/.apikey` (on Windows `%USERPROFILE%\.bla\.apikey`, and `BLA_HOME` moves `~/.bla`). On macOS
   and Linux it is created `0600`, so it is never readable by others, even briefly. It is the fallback for a keyring
   that rejects writes or silently drops them (the written key is read back to tell) — so a key can land here even
   where a keyring exists, and `bla login` says which place it saved to. On Windows the mode is a no-op: the file is
   protected only by the permissions it inherits in your profile.

`bla login` tries the key against the configured endpoint before saving it and prints how many chat models it sees;
if the endpoint is down it says so and saves the key anyway. `bla logout` deletes both the keyring entry and the
file. The CLI removes `BLABLADOR_API_KEY` from the environment of shell commands, hooks and external plugins.

For non-interactive login, `bla login` accepts a key on standard input. Avoid putting a literal key
in a command or shell history. Use the hidden prompt for manual entry.

## Permissions

Default mode allows ordinary reads and edits inside the working directory. Many shell commands, including builds
and tests, can run without a prompt. Careful mode asks before edits and commands other than read-only checks.
Choose a mode with `/mode`. Use `/undo` for checkpointed file edits. It cannot reverse arbitrary shell effects.

The **Always** approval is remembered for the project (in `~/.bla/approvals.json`) and covers the program and its
subcommand: approving `cargo test --release` also allows `cargo test` and `cargo test foo` later, and `npm run
build` allows `npm run lint`. For anything that deletes, escalates, reaches the network or runs a script
(`rm`, `sudo`, `curl`, `git push`, `python3 x.py`…) it covers only that exact command.

| Mode | Reads | File changes | Commands |
|---|---|---|---|
| default | allowed anywhere but the secrets | allowed inside the folder and in temp | ask only when it can't be undone |
| careful | allowed anywhere but the secrets | ask | ask, except looking and "always" |
| plan | subject to the same secret checks | refused | refused |
| yolo | allowed | allowed | allowed, deny rules aside |

`/yolo` switches to yolo mode for the rest of the session, `/safe` back to default.

Rules in `settings.json` take precedence in the order deny, ask, allow. Yolo skips ask rules.

```json
{
  "model": "deepseek-v4.1-flash-at-hzdr",
  "permissions": {
    "mode": "default",
    "allow": ["bash(cargo test*)", "bash(npm run test:*)", "edit(src/**)"],
    "ask": ["bash(git push*)"],
    "deny": ["read(.env*)", "bash(rm -rf *)"]
  }
}
```

`tool(pattern)` matches the command for bash and the path for file tools (`*` within a folder, `**` across
folders; a bare name matches in any folder). The spelling other agents use (`Bash(npm run test:*)`, `Write`, `MultiEdit`)
works too.

- **Allow rules** only apply to a single command: `cargo test && curl … | sh` asks even with `bash(cargo test*)`
  allowed.
- **Deny and ask rules** are checked against every part of a command line, including what follows `sudo`, `env` or
  `sh -c`. A shell can still hide a command in ways no pattern catches, though. For read-only exploration, review allow rules and plugins before using plan mode.

Other safeguards:

- **Read before change:** files have to be read before they are changed, and the change is refused if the file
  changed on disk since. Writes go through a temporary file and a rename, so a file is never half-written.
- **`/undo`:** puts back the files the last turn changed (the checkpoints plugin).
- **Secrets:** the API key never reaches commands, hooks or plugins (it is removed from their environment) and is
  never sent over plain http except to this computer.
- **Session files:** sessions are written readable only by you.

## Settings and trust

`~/.bla/settings.json`, then the project's `.bla/settings.json`. A repository you cloned shouldn't be able to run
code on your machine, so until you run `bla trust` in it, only its `model`, `effort` and its `deny`/`ask` rules
are read. Its hooks, plugins, skills, allow rules and endpoint are ignored.

`/config` shows the settings in use, which file each came from and what an untrusted project had ignored, and
changes the common ones in place — the permission mode, thinking effort, the step budgets and auto-compaction.
Anything it changes is written to `~/.bla/settings.json` and applies to new chats; the rest of the file, and
the settings below that are lists rather than choices, are edited by hand.

| Setting | Meaning |
|---|---|
| `model`, `effort` | as the options |
| `endpoint` | any OpenAI-compatible API (default Blablador); `allowInsecureHttp` for plain http elsewhere |
| `maxSteps` | model requests per message (600) |
| `goalMaxSteps` | model requests for one message that works on a `/goal`, which settles it with `goal_status` rather than running out (1000) |
| `autoCompact` | summarise the conversation before it outgrows the window (`true`) |
| `autoCompactWindow` | the budget it may fill, in **tokens**, or `"auto"` to follow whichever model is in use (`"auto"`) |
| `autoCompactRatio` | what `auto` means: this share of the model's own window, the rest being room for the system prompt, the tools and the reply (`0.85`) |
| `onModelSwitch` | when a switch leaves the conversation too big for the new model: `"trunc"` drops the oldest messages, `"compact"` summarises them into one. Both say what they did, and the session log keeps everything either way (`"trunc"`) |
| `maxAgents` | 8 | Agents alive at once, this conversation included. The real governor is requests a minute, which is why this is a setting: many small fast workers and a couple of strong ones draw on different models' limits. |
| `maxAgentDepth` | 1 | How far agents may nest. 1 lets this conversation start agents; 2 would let those start their own. A tree of agents multiplies requests against one key. |
| `compactAt` | **superseded** by `autoCompactWindow`. It counted bytes and ignored the model, so the same number meant "never compact" on a small model and "compact constantly" on a large one. Still read, and converted as the bytes it was |
| `permissions` | above |
| `hooks` | [Hook events](plugins.md#hooks) |
| `plugins` | `{"disabled": ["memory"], "external": [{"name": "x", "command": ["python3", "x.py"]}]}` |

CLI settings and sessions live in `~/.bla` (or `BLA_HOME`): `settings.json`, `sessions/`, `skills/`, `memory/`, `plugins/`,
`AGENTS.md` (instructions for every project), `history`, `stats.jsonl` and `tokens.json`.

## Counting the context

bla carries no tokeniser — DeepSeek, Qwen and Mistral each use a different one — so a token count is the
endpoint's own `prompt_tokens` for everything it has already seen, plus an estimate of what has been added
since. `/context` says which of the two you are looking at rather than presenting a guess as a measurement.

The estimate's bytes-per-token ratio is **measured per model** and kept in `tokens.json`: German, CJK and
dense code sit at very different ratios, and a fixed "about four characters a token" is wrong for most of
them. Old samples are halved once they pile up, so a Blablador alias that starts pointing at another model
is followed rather than outvoted by its own history. Delete the file to start the measurements again.

`stats.jsonl` is an append-only line per request — when, which model, which session, tokens in and out — and a line for
every rate limit bla was refused by. `/stats` and `/usage` read it. It is deliberately separate from the
session logs: deleting a session keeps the totals, and compaction rewrites a session's history while these
lines are never rewritten. Nothing in it leaves the machine. Delete the file to forget the history.
