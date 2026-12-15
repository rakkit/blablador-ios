# Android

[MainActivity.kt](app/src/main/java/de/fz_juelich/blablador/MainActivity.kt) hosts Compose.
[ChatViewModel.kt](app/src/main/java/de/fz_juelich/blablador/ChatViewModel.kt) owns conversations, per-chat
replies, approvals, settings and scheduled work. Paths below are relative to
[the Kotlin package](app/src/main/java/de/fz_juelich/blablador).

- Keep composables in `ui/` and network, persistence and device logic in `data/`. Check the
  [Apple equivalent](../Blablador/CLAUDE.md) for shared behavior. The two apps implement it independently.
- Keep `ui/SlashCommands.kt`, `PanelAction` and dispatch in `ui/ChatScreen.kt` consistent. Test an exact
  command, a partial suggestion and ordinary text beginning with a slash. Preserve hardware keyboard handling
  in `onPreviewKeyEvent` and test with the software keyboard too.
- Verify message edits, alternative versions, attachments and media regeneration against `ReanswerTest` and
  `VersionTest`. Preserve `newDisappearingChat` and `deleteEphemeral` exclusions during search, learning and
  persistence.
- Keep encrypted data and decrypted cache files out of backups. The manifest sets `allowBackup="false"`
  rather than listing exclusions, because a rule list misses each new file: do not reintroduce
  `backup_rules.xml` or `data_extraction_rules.xml`. Plain copies go through `EncryptedStorage.writePrivate`
  into owner-only folders and are swept at start and when the app leaves the screen. Check `data/Storage.kt`,
  manifest permissions and [data rules](../.claude/rules/data-integrity.md) together. Key handoff uses
  `Build.MODEL`. Incoming `blablador://key` links must never be treated as chat prompts.
- For alarm delivery inspect `data/Tasks.kt` and `TaskAlarmReceiver`. For calendar writes inspect
  `data/Calendars.kt`, including an exception for a single occurrence and `UNTIL` for changes to this and
  future occurrences. Check `CalendarsTest` and `ClockTest`.
- Follow the [shared guide](../shared/CLAUDE.md) for generated examples and packaged skills. See
  [integrations](../docs/architecture/integrations.md) for document and voice behavior.

From `android/` run `./gradlew :app:testDebugUnitTest :app:assembleDebug`.
[Unit tests](app/src/test/java/de/fz_juelich/blablador) do not exercise device permissions, camera, Android
Keystore or share intents. Test those paths on a supported device when affected. See
[build requirements](README.md#building).
