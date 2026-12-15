# Credentials, storage and external data

[System map](README.md) · [Data integrity checks](../../.claude/rules/data-integrity.md)

## Which process owns the data?

| Client | Credentials and files |
| --- | --- |
| [Apple](../../Blablador/Blablador/KeychainHelper.swift) | Keychain entries for the API key and AES-GCM storage key. `AppFolder.url` uses Application Support on iOS and a bundle-specific subdirectory on Mac, and is marked `isExcludedFromBackup`. The storage key is saved `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, so neither it nor the files it opens are part of a device or iCloud backup. Ordinary preferences such as model choice live in UserDefaults. |
| [Android](../../android/app/src/main/java/de/fz_juelich/blablador/data/Storage.kt) | Keystore-backed encrypted preferences hold secrets. If unavailable, the API key stays in memory. `EncryptedStorage` uses encrypted files. Ordinary settings have separate preferences. The [manifest](../../android/app/src/main/AndroidManifest.xml) sets `allowBackup="false"`: the app takes no backups at all, which replaced per-file exclusion rules that could not cover every new file. |
| [Rust desktop](../../desktop/src/storage.rs) | Platform data directory or `BLABLADOR_DATA_DIR`. AES-GCM protects stored data. The system keyring or private fallback files hold secrets, created owner-only. `BLABLADOR_NO_KEYRING=1` selects files. A keyring that cannot be read is an error, not a missing key, and a new storage key is made only when nothing in the data folder carries the `BLA1` marker. Writes without a usable key are skipped rather than saved empty. |
| [CLI](../../cli/src/secret.rs) | `BLABLADOR_API_KEY`, then the desktop keyring entry, then `~/.bla/.apikey`. `BLA_HOME` relocates CLI files such as settings and sessions. [Session files](../../cli/src/session.rs) and the shared memory store have different protection and locations. |
| [Xbox](../../xbox/src/chat.rs) | UWP `LocalFolder/apikey` stores the key as text in app-local storage. Conversation state lives in memory. |

On Apple, `EncryptedStorage` handles chat files, memories, attachments, knowledge bases, skills, tasks,
connected tool settings and custom instructions. Launch migrates recognized legacy files, and that window
closes: once the conversion has run, `storageMigrationDone` is set and `acceptsPlainFiles` turns false, so a
plain file where an encrypted one is expected is no longer read and converted but treated as unreadable and
moved aside as `.unreadable`. Anyone who can write into the app's folder would otherwise replace the data that
way. The Mac must leave the system's own `Application Support/Knowledge` alone.

Players, share sheets and exports need a plain copy, so these are written into folders created owner-only
(`rwx------`) and removed again: when the player closes, when the app goes to the background or terminates,
and at the next start. Android clears `decrypted`, `exports`, `camera`, `shared` and `legacy` under
`cacheDir` along with the voice leftovers (`talk-*`, `voice-sample.wav`, `voice-download`);
`EncryptedStorage.writePrivate` is the single write path. Desktop and Android also **sweep** at start, deleting
files that no chat, job or base names any more, so a disappearing chat whose process was killed leaves nothing
behind: the desktop takes media (`media::sweep`) and knowledge folders (`knowledge::sweep`), and Android's
`sweepOrphans` takes images, audio, videos, data files, molecular records and knowledge folders.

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
Both lookups are gated on the endpoint being Blablador itself (`ChatStore.loadUserName` on Apple,
`BlabladorApi.isBlabladorEndpoint` on Android, `Api::is_blablador` on the
[desktop](../../desktop/src/api.rs)): a key for another service must never be sent to
`token.blablador.fz-juelich.de` or `codebase.helmholtz.cloud`. Gate any new Blablador-specific lookup the same
way. The address is the fixed `TOKEN_GENERATOR` in the desktop app and in [bla](../../cli/src/plugins/proof.rs)
rather than whatever an environment variable overrides it to: that override exists for the key handoff, which
runs before there is a key, and must not redirect a request that carries one. A failed refresh preserves a
known name. Switching key or endpoint clears it. Apple retries a missing name as the app becomes active.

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
cannot be undone, and the desktop app's [Forget everything](#deletion) removes the session of each chat it
started that way. The title shown is the custom name, then an imported app title, then the first prompt, then
the id. `bla -r` lists the current project first, using [project_root](../../cli/src/config.rs) except that
`~/.bla` does not make the home folder one project. `--all` or Ctrl+A shows every project and Mac chats, and an
exact name resumes without opening the picker.

Two files in `BLA_HOME` sit beside the sessions rather than inside them. [stats.jsonl](../../cli/src/stats.rs)
is an append-only line per request and per rate limit, which `/stats` and `/usage` read: it is separate so a
deleted session keeps its totals and so compaction, which rewrites a session, never rewrites these.
[tokens.json](../../cli/src/tokens.rs) holds the bytes-per-token ratio measured for each model from the
endpoint's own `prompt_tokens`, because bla ships no tokeniser and a fixed ratio is wrong for any language
but English. Neither leaves the machine, and deleting either only loses history, never a conversation.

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

**Forget everything** does not cover the same ground in every client, so check the one you changed:

| Client | What it deletes, and what it keeps |
| --- | --- |
| Apple, Android | Every chat with its attachments and search index, and every memory. Knowledge bases, skills, scheduled tasks, MCP servers and custom instructions are **kept**, and the footer in Settings says so. |
| [Rust desktop](../../desktop/src/app.rs) | The above, plus knowledge bases, custom instructions, molecular jobs and archives, room scans, plain temporary copies and the `bla_session` log and name file of each chat. The API key and settings stay. The confirmation names what goes. |
| CLI | `/memory forget all` clears shared facts only. CLI sessions are separate; delete those in the picker. |

Use isolated fixtures for every one of these paths.
