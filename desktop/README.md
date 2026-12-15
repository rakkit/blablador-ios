# Blablador desktop

The Rust app runs on Windows, Linux, Raspberry Pi (64-bit) and macOS. It uses egui. For the SwiftUI app on
Mac, see the [Apple client](../Blablador/README.md).

[Commands](../docs/commands.md) · [Architecture](../docs/architecture/README.md) · [Contributing](../CONTRIBUTING.md) ·
[Release history](../docs/history.md)

## Installation

Choose the build for your machine from the
[latest release](https://github.com/surak/blablador-ios/releases/latest). Archives include the matching `bla`
executable. Keep it alongside the app for proofs, audits and Telegram setup.

| Platform | Download |
| --- | --- |
| Windows x86-64 or ARM64 | `Blablador-windows-setup.exe` or `Blablador-windows-arm64-setup.exe` |
| Linux x86-64 | `Blablador-<version>-linux-x86_64.tar.gz` |
| Linux ARM64, including Raspberry Pi OS 64-bit | `Blablador-<version>-linux-arm64.tar.gz` |
| macOS Apple silicon | `Blablador-<version>-macos-arm64-desktop.tar.gz` |

With the Mac Homebrew cask, `blablador-rust-gui` launches this interface. The regular Blablador app launches SwiftUI.

At launch the app [checks for updates](src/update.rs) on GitHub. A banner shows the new version, the
release title's tagline and a **Download** link.

## Using the app

- **Chat.** Choose a model and thinking effort, attach PDFs or text, search the web and earlier chats, and
  select knowledge bases. The welcome screen offers six ideas and a **More ideas** list. Type `/` to see
  commands.
- **Side questions.** Use `/btw <question>` to ask about the chat up to the point where a long reply started.
  The answer appears above the composer. For a regular chat, it is saved separately with the original context.
- **Pictures, sound and video.** `/image`, `/speech` and `/video` set a mode until `/text` or a chat change.
  Attach a picture to edit it or use it as the first frame of a video. Regenerate repeats the operation. Video
  opens in the system player from a plain copy in an owner-only folder, removed when the player closes.
- **Voice.** Dictate transcribes with Whisper. Read aloud uses Drama 3. `/talk` listens for conversational
  turns and speaks the answer. Echo filtering helps distinguish interruptions from playback.
- **Telegram.** Open **Settings → Telegram** or type `/telegram`. Choose a bot from BotFather or take over
  a Hermes bot. Scan the pairing QR code or open the link in Telegram and press **Start**. The panel shows
  whether the service is running. Use **Turn off** to remove the service or **Give back to Hermes** to
  restore the previous bot. See [how setup communicates with bla](../docs/architecture/agent-engine.md#telegram-setup).
- **Connected tools (MCP).** Open **Connected tools** in the side panel or type `/connect`. Add a service by its
  HTTPS address, with an access token if it needs one, or a program on this computer by its command. The first
  call to a server asks: allow it for this session, always, or not. Servers are saved encrypted.
- **Working in a folder.** The app can run shell commands subject to the selected approval mode. Use the
  [CLI](../cli/README.md) for the full coding agent.
- **Audits and proofs.** Choose **Security audit** in the side panel or type `/audit`. The report goes into
  chat history. `/proof STATEMENT` opens a chat backed by a resumable `bla` session. Lean and Mathlib install
  only on `/proof setup`. See [process integration](../docs/architecture/agent-engine.md).
- **3D room and proteins.** Room mapping builds a floor plan and point cloud from photos. The app tracks
  molecular jobs while open, stores results locally and shows queue order without promising a finish time.
  Remote results expire after 48 hours.

Desktop does not currently offer the Apple app's scanned-PDF OCR, voice cloning, agent file tools, skills or
scheduled tasks.

## Building

From `desktop/` with stable Rust and Cargo, run the following.

```sh
cargo test
cargo run --release
```

Linux needs libxkbcommon, GTK 3 for file dialogs, D-Bus for the secret service, ALSA headers and pkg-config.
See [the Linux CI job](../.github/workflows/pr-tests.yml) for package names and
[local integration builds](../CONTRIBUTING.md#rust-builds) to test with a freshly built CLI.

`BLABLADOR_API_KEY` overrides the saved key. `BLABLADOR_DATA_DIR` changes the data directory.
`BLABLADOR_NO_KEYRING=1` keeps secrets in private files. See
[storage and memory](../docs/architecture/storage.md) and the [desktop contributor guide](CLAUDE.md).
