# Credentials, storage and external data

[System map](README.md) · [Data integrity checks](../../.claude/rules/data-integrity.md)

## Which process owns the data?

| Client | Credentials and files |
| --- | --- |
| [Apple](../../Blablador/Blablador/KeychainHelper.swift) | Keychain entries for the API key and AES-GCM storage key. `AppFolder.url` uses Application Support on iOS and a bundle-specific subdirectory on Mac. Ordinary preferences such as model choice live in UserDefaults. |
| [Android](../../android/app/src/main/java/de/fz_juelich/blablador/data/Storage.kt) | Keystore-backed encrypted preferences hold secrets. If unavailable, the API key stays in memory. `EncryptedStorage` uses encrypted files. Ordinary settings have separate preferences. See [backup and permissions configuration](../../android/app/src/main/AndroidManifest.xml). |
| [Rust desktop](../../desktop/src/storage.rs) | Platform data directory or `BLABLADOR_DATA_DIR`. AES-GCM protects stored data. The system keyring or private fallback files hold secrets. `BLABLADOR_NO_KEYRING=1` selects files. |
| [CLI](../../cli/src/secret.rs) | `BLABLADOR_API_KEY`, then the desktop keyring entry, then `~/.bla/.apikey`. `BLA_HOME` relocates CLI files such as settings and sessions. [Session files](../../cli/src/session.rs) and the shared memory store have different protection and locations. |
| [Xbox](../../xbox/src/chat.rs) | UWP `LocalFolder/apikey` stores the key as text in app-local storage. Conversation state lives in memory. |

On Apple, `EncryptedStorage` handles chat files, memories, attachments, knowledge bases, skills, tasks,
connected tool settings and custom instructions. Launch migrates recognized legacy files. The Mac must leave
the system's own `Application Support/Knowledge` alone. Players and share sheets use temporary decrypted
copies, cleaned on launch. Android uses `cacheDir/decrypted`.

The Mac can use the data protection or login keychain. The legacy native storage key is 32 raw bytes. The
base64 desktop key is a different value and must not be migrated as a native key. Preserve the old entry until
its replacement has been stored. Losing a storage key makes encrypted history unreadable.
[StorageTests](../../Tests/BlabladorTests/StorageTests.swift) cover these failure paths.

## Getting a key

On Blablador, clients use the [Token Generator](https://token.blablador.fz-juelich.de) for new keys. For a
device handoff the client sends a device-specific name, description and lifetime to
`POST /api/v1/key-requests`. Phones can include `blablador://key` as a return URL. The client shows a code,
opens the approval link and polls `/api/v1/key-requests/poll` at the supplied interval. Swift doubles the
interval on a 429, up to 60 seconds. Settings closes after approval only if it opened for a missing key. The
client collects the approved key and uses its regular save path.

The user can cancel or restart after expiry or denial. If handoff cannot start, the prefilled `/tokens/new`
form provides a manual path. The CLI can also accept a pasted or discovered key while approval is pending. For
changes compare [Swift](../../Blablador/Blablador/KeyHandoff.swift),
[Kotlin](../../android/app/src/main/java/de/fz_juelich/blablador/data/KeyHandoff.kt),
[shared Rust types](../../shared/src/handoff.rs), [ureq in the CLI](../../cli/src/handoff.rs) and
[reqwest on desktop](../../desktop/src/handoff.rs).

The personalized greeting uses `user.name` from the generator's `GET /api/v1/user`.
[BlabladorAPI.userName](../../Blablador/Blablador/BlabladorAPI.swift) also supports the older Codebase lookup.
A failed refresh preserves a known name. Switching key or endpoint clears it. Apple retries a missing name as
the app becomes active.

## Interactive CLI history on Mac

When it finds the native Mac executable, [bla](../../cli/src/app_chats.rs) passes user and assistant
text from interactive sessions to `Blablador --chats put` over stdin. Tool calls and automated jobs
such as audits and `--json` runs stay out of app history. [ChatsCommand](../../Blablador/Blablador/ChatStore.swift)
matches `cliSession` or an existing app chat ID, preserves unchanged messages and writes through the app's
encrypted conversation library. This ID serves a different purpose from `blaSession` in a proof chat.

A chat can be renamed in the app (history context menu or swipe, or the pencil in the toolbar) and in bla
(`/rename` or the picker). The app stores a name the user chose as `customTitle` on the conversation, and its
helper model only names a chat that still has its first words. `bla` tells the app with
`Blablador --chats rename SESSION NAME`, and `--chats list` reports `named` for chats whose title was chosen, so
the picker can show the app's name for a chat that is also a bla session. Android has the same `customTitle`.
The Rust desktop app keeps its own chats, and its automatic title applies only while the title is "New chat".

`bla sessions` can also list app conversations. [The picker](../../cli/src/picker.rs) supports searching
them with `bla -r`. `bla -r app:<id>` imports the conversation into a CLI session in the current folder
and links subsequent turns back to that chat. For isolated tests set `BLABLADOR_APP` to an existing
test executable. A missing file falls back to normal discovery.

## CLI sessions

[Session files](../../cli/src/session.rs) are append-only logs in `BLA_HOME/sessions/<id>.jsonl`. The header
records the folder, the model and, for new sessions, the Git branch. Older logs have no branch, and the CLI
shows none rather than guessing. Two kinds of line are not messages: `replace` (a compaction) and `usage`
(the model and prompt size of the last request, which a `replace` clears). Only the CLI reads these logs. The
Mac app receives history through `--chats put`, not from the files.

A custom name from `/rename` or the picker is a separate private `<id>.name` file, so renaming never changes a
log or the modified time that `bla -c` uses to find the last session. Deleting a session removes both files and
cannot be undone. The title shown is the custom name, then an imported app title, then the first prompt, then
the id. `bla -r` lists the current project first, using [project_root](../../cli/src/config.rs) except that
`~/.bla` does not make the home folder one project. `--all` or Ctrl+A shows every project and Mac chats, and an
exact name resumes without opening the picker.

Two files in `BLA_HOME` sit beside the sessions rather than inside them. [stats.jsonl](../../cli/src/stats.rs)
is an append-only line per request and per rate limit, which `/stats` and `/usage` read: it is separate so a
deleted session keeps its totals and so compaction, which rewrites a session, never rewrites these.
[tokens.json](../../cli/src/tokens.rs) holds the bytes-per-token ratio measured for each model from the
endpoint's own `prompt_tokens`, because bla ships no tokeniser and a fixed ratio is wrong for any language
but English. Neither leaves the machine, and deleting either only loses history, never a conversation.

## Agents, mailboxes and jobs

An agent **is** a conversation, so it has no separate transcript: its session file is the one above, named by the
same id. What `BLA_HOME/agents/` adds is everything *about* it.

| Path | What it holds |
| --- | --- |
| `agents/<root>/index.jsonl` | [The registry](../../cli/src/registry.rs): one append-only line per agent per state change, last line for an id wins. Filed per **tree**, under the id of the conversation at its head, so one conversation's agents cannot be seen from another; `registry::all` unions every tree and is the only reader that does. A pre-tree `agents/index.jsonl` is still read. |
| `agents/<id>/events.jsonl` | The JSON events of a child agent's run, which is what its page replays. |
| `agents/<id>/inbox.jsonl` | Its mailbox. [Messages](../../cli/src/plugins/messages.rs) are appended by whoever sends one, including the completion of a job or an agent it started; `inbox.read` beside it is the byte cursor, so a restart does not replay what was already delivered and a torn last line is not half-read. |
| `agents/<id>/artifacts/` | [Results too long to say](../../cli/docs/plugins.md#results-too-long-to-say). Writing is narrow, reading is broad. |
| `jobs/<root>-<when>-<hex>.log` | A background command's output, written by the child **straight to the file** rather than through a pipe, so a job the user asked to keep carries on after bla exits instead of dying of SIGPIPE when the reader goes. Named per tree and second with a random tail, so two jobs cannot report each other's output. |
| `left-running.jsonl` | What an earlier session was asked to leave running, so the next one in that folder can say so. A record only — those processes belong to no session now. |
| `swarms/<id>/` | A swarm's board, per-member logs and state, read live by [swarm_view.rs](../../cli/src/swarm_view.rs). |
| `pace.jsonl` | Every rate-limit refusal on this key, so agents sharing it hold off together instead of each spending a request to be refused the same way. |

Deleting any of these loses history, never a conversation. An agent's own id appears in `BLA_AGENT` and its tree's
in `BLA_ROOT`; both are **stripped** from any other process bla starts, so a nested `bla` cannot write to its
parent's transcript.

## Memory and search

The [CLI memory plugin](../../cli/src/plugins/memory.rs) first looks for the native app on Mac. When found, it
calls `Blablador --memory` to list, add, update, remove or forget facts.
[MemoryCommand](../../Blablador/Blablador/Memory.swift) runs in the app process that can read the encryption
key. Otherwise the CLI reads the Rust desktop store's encrypted `memories.json`, including on a Mac without
the native app. The CLI snapshots facts for the session prompt. A new `BLA_HOME` alone does **not**
isolate the shared memory or Mac chat bridge.

For Apple conversations there are three separate retrieval paths.

| Source | Selection and lifetime |
| --- | --- |
| [MemoryStore](../../Blablador/Blablador/Memory.swift) | User facts with source metadata. Above 30, select semantic and keyword matches plus recent facts. `linked` follows shared entities up to two hops and ignores overly common entities. `linkMissing` fills gaps for older facts. |
| [ChatIndex and ChatSearch](../../Blablador/Blablador/Recall.swift) | The encrypted `chat-index.json` maps message IDs to normalized vectors. Updates process up to 256 messages. Combine meaning and keywords and rerank candidates. Delete index entries with their messages and clear the index when deleting all chats. |
| [KnowledgeLibrary](../../Blablador/Blablador/KnowledgeBase.swift) | Per-base document chunks and vectors. Selected bases contribute reranked excerpts to the system prompt with citations such as `[K1]`. |

Recall uses 512-dimensional normalized vectors on Blablador and can fall back to keyword matches. Swift keeps
semantic memory candidates within 0.2 of the best match, with a floor of 0.5.
[RecallTests](../../Tests/BlabladorTests/RecallTests.swift) exercise selection and linking. The helper for
titles and learning is `alias-fast` on Blablador and the selected chat model on other endpoints. Android uses
[Memory.kt](../../android/app/src/main/java/de/fz_juelich/blablador/data/Memory.kt),
[Recall.kt](../../android/app/src/main/java/de/fz_juelich/blablador/data/Recall.kt) and
[Knowledge.kt](../../android/app/src/main/java/de/fz_juelich/blablador/data/Knowledge.kt).

## What leaves the device

- The selected service receives the prompt, included conversation history and context such as relevant
  memories, documents, tool results and retrieved passages. Local extraction still sends text when included in
  a question. Embedding and reranking requests also send input to the service.
- Web search uses Blablador's search service. Reading a page contacts its host. Connected services receive
  tool arguments. Media generation and server OCR, transcription or voice cloning can send images, documents
  or audio. See [integrations](integrations.md).
- In [ChatStore](../../Blablador/Blablador/ChatStore.swift), workspace context, attached documents, retrieved
  citations and external tool results can set `outsideContent`. This prevents direct memory mutations in that
  turn and locks memory for the rest of the chat (`Conversation.memory_locked`, `memoryLocked` in Android and
  Apple): later turns inherit the lock until the user lifts it with the banner above the composer (desktop
  `unlock_memory`, `ChatStore.unlockMemory`, Android `unlockMemory`). Automatic learning then considers only
  the user's question. Spoken and disappearing turns skip learning.

## Deletion

Deleting a conversation must include attachments in **every** version via `Conversation.allMessages`. A
disappearing conversation is excluded from saved chats, indexing, search, titles and learned memories. It is
removed on a new chat or exit. Check [EphemeralTests](../../Tests/BlabladorTests/EphemeralTests.swift),
Android `deleteEphemeral` and desktop [model::saved](../../desktop/src/model.rs).

**Forget everything** in the apps clears chat history and memories. `/memory forget all` in the CLI clears
shared facts, not CLI sessions. Use isolated fixtures for both paths.
