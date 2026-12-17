# bla

Blablador's Rust coding agent for macOS, Windows, Linux and Raspberry Pi. Run it inside a project
for an interactive chat, give it one task or pipe in text. It can read and edit files and run commands.

## Install

| System | Installation |
| --- | --- |
| Mac | `brew install --cask surak/tap/blablador` or **Settings → Command line** in the Mac app |
| Linux, Raspberry Pi, standalone Mac | [Shell installer](https://surak.github.io/blablador-ios/install.sh) |
| Windows | [PowerShell installer](https://surak.github.io/blablador-ios/install.ps1) |
| Manual | Download the `Blablador-<version>-bla-<platform>` archive from [releases](https://github.com/surak/blablador-ios/releases/latest), extract it and put the executable on `PATH` |

**Linux, Raspberry Pi or Mac**

```sh
curl -fsSL https://surak.github.io/blablador-ios/install.sh | sh
```

**Windows PowerShell**

```powershell
iex ((New-Object Net.WebClient).DownloadString('https://surak.github.io/blablador-ios/install.ps1'))
```

The Windows installer uses `%LOCALAPPDATA%\Programs\bla` by default. Open a new terminal after installation.

## First session

Run `bla login`. Check the code in your browser and approve it, or paste a key at the hidden prompt.
On a remote machine, open the approval link on another device.

```sh
bla --mode plan "Explain the structure of this project"
bla                                     # interactive chat in this folder
git diff | bla "Suggest a commit message"
bla -c                                  # continue the last session here
bla -r                                  # choose a conversation
```

**Default mode allows file edits and many commands without asking.** Use `--mode plan` for exploration
or `--mode careful` for prompts before changes. Review [permissions](docs/configuration.md#permissions)
before enabling tools in an unfamiliar project.

## Find a command

Run `bla --help` for shell options. Inside a chat, type `/help` to see commands for the active plugins.
For example, `/effort high` changes thinking effort and `/jobs` shows background jobs.
[Compare the terminal with the apps](../docs/commands.md) for different names and equivalent controls.

| Task | Guide |
| --- | --- |
| Choose a model, resume work, steer or use voice and Telegram | [Terminal sessions](docs/terminal.md) |
| Manage credentials, updates, permissions and project trust | [Configuration](docs/configuration.md) |
| Delegate to agents or a team, connect tools or run hooks | [Plugins, agents and teams](docs/plugins.md) |
| Verify a theorem or review an audit report | [Specialized tasks](docs/tasks.md) |
| Write an external plugin | [JSON-RPC protocol](PLUGINS.md) |

The release archive includes the four guides under `docs/`. The Windows install script copies just
the README. For the full set of links, open the
[online CLI guide](https://github.com/surak/blablador-ios/tree/main/cli).

## Building

From the repository root with stable Rust and Cargo, run the following. On Debian or Ubuntu, install
`libasound2-dev`, `libdbus-1-dev` and `pkg-config` first.

```sh
cd cli
cargo test
cargo build --release
```

Alternatively, `cargo install --path cli` from the repository root installs a local build.
See [which bla runs](../docs/architecture/agent-engine.md#which-bla-runs) for GUI integration,
[the component guide](CLAUDE.md) for contributors and [the test matrix](../CONTRIBUTING.md) for CI.
