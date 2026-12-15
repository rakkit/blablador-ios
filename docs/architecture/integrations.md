# Service and device integrations

[System map](README.md) · [Storage and external data](storage.md)

The Apple client is the reference path below. The other clients implement different subsets. API paths are
relative to the configured base URL. [Swift](../../Blablador/Blablador/BlabladorAPI.swift),
[Kotlin](../../android/app/src/main/java/de/fz_juelich/blablador/data/BlabladorApi.kt) and
[Rust](../../shared/src/lib.rs) define their model names.

## Documents and Python

| Input or output | Implementation |
| --- | --- |
| PDF or photo | [PDFExtractor](../../Blablador/Blablador/PDFExtractor.swift) uses PDFKit and Vision. Android uses [PdfBox and ML Kit](../../android/app/src/main/java/de/fz_juelich/blablador/data/PdfExtractor.kt). Optional LightOnOCR (`alias-ocr`) sends images to Blablador, converts HTML tables to Markdown and falls back to local OCR on failure. |
| CSV, Excel or JSON | `DocumentAttachment.dataFile` identifies an encrypted original. The chat gets a description and preview. `DataFiles` supplies bytes to Python in `/data`. |
| Markdown answer | [DocumentExport](../../Blablador/Blablador/DocumentExport.swift) copies HTML plus text or writes DOCX, XLSX and PPTX directly. Tables become sheets, headings become slides. `save_document` returns a named attachment via `DataFiles.store` and replaces a same-named result. Android uses [OfficeExport.kt](../../android/app/src/main/java/de/fz_juelich/blablador/data/OfficeExport.kt). |
| Computation | [PythonRunner.swift](../../Blablador/Blablador/PythonRunner.swift) and [PythonRunner.kt](../../android/app/src/main/java/de/fz_juelich/blablador/data/PythonRunner.kt) run Pyodide in a web view. The runner retains state across calls in one chat and restarts on a chat switch. Text, last values and errors go back to the model. Figures and generated files attach to the reply. |

The web view downloads Pyodide and installs document libraries on demand. Check `pyodideURL` and `PYODIDE_URL`
together when changing versions. When upgrading, test a dashed Matplotlib line, which hung older WebKit
combinations. Keep the 600-second Swift timeout and cancellation independent of the running code. A busy
WebContent process can outlive a page cancellation. Keep the timer and the run racing for one continuation so
Stop cannot resume the same request twice. Return each output once, skipping scratch names in the working
directory, `/out`, `/tmp` and `/mnt/data`.

Keep both Office compatibility fixes across runners. `pptxFix` supplies the notes master list needed by
Keynote. `xlsxFix` rewrites short defined names consistently in workbook, sheet and chart formulas for Excel
while preserving cell references and quoted text. Check
[DocumentTests](../../Tests/BlabladorTests/DocumentTests.swift), Android `DocumentToolsTest` and actual
readers. [AppLog](../../Blablador/Blablador/AppLog.swift) separates tool, Python, model and file events.

## Media

[ChatStore](../../Blablador/Blablador/ChatStore.swift) routes explicit media modes independently of the text
turn. Preserve `task` and `request`, including the original picture, when editing or regenerating. See also
[desktop media](../../desktop/src/media.rs) and
[Android chat state](../../android/app/src/main/java/de/fz_juelich/blablador/ChatViewModel.kt).

- **Images.** Generation uses `images/generations`. An edit goes through `images/edits` with `alias-image` and
  the attached source. [ImageStore](../../Blablador/Blablador/ImageStore.swift) stores local files.
- **Video.** `videos/sync` receives a multipart request with duration in `extra_params`. Supplying
  `first_frame` replaces the size and aspect settings. [VideoClip](../../Blablador/Blablador/VoiceViews.swift)
  uses native AVPlayer views to avoid a SwiftUI VideoPlayer crash. Continue extracts the last frame for the
  next request.
- **Speech.** [SpeechRecognizer](../../Blablador/Blablador/SpeechRecognizer.swift) handles device dictation
  and read-aloud. [VoiceLibrary](../../Blablador/Blablador/VoiceLibrary.swift) manages Drama 3 voices. A
  cloned reference includes audio and transcript. Transcription uses `audio/transcriptions` and generation
  uses `audio/speech`.
- **Conversation.** [VoiceConversation](../../Blablador/Blablador/VoiceConversation.swift) uses device
  recognition or Whisper. On Mac, `MicrophoneCapture` uses AVCaptureSession. Playback runs sentence by
  sentence, using the selected voice. Voice mode requests short replies and suppresses duplicate speech
  generation. Hardware, headphone and echo handling differ across
  [Android](../../android/app/src/main/java/de/fz_juelich/blablador/data/VoiceConversation.kt),
  [desktop](../../desktop/src/audio.rs) and [CLI](../../cli/src/voice.rs). Test a real interruption and a
  speaker echo.

## Other model responses

The outer HTTP response does not always contain a finished chat message.

| Feature | Response and UI |
| --- | --- |
| [Clef decisions](../../Blablador/Blablador/DecisionView.swift) | `alias-clef` uses `systemone` for typed questions and probabilities. Edit the presets in their [generator source](../../shared/CLAUDE.md). |
| [Room Mapper](../../Blablador/Blablador/RoomMapper.swift) | `alias-visual-geometry` takes commands and photos through chat completions. `step` updates the top-down map. `queue`, `finish` and multipart download lead to a PLY point cloud. Compare [Android](../../android/app/src/main/java/de/fz_juelich/blablador/data/RoomMapper.kt) and [desktop](../../desktop/src/mapper.rs). |
| [Molecular jobs](../../Blablador/Blablador/Proteins.swift) | Asynchronous job state belongs to the service. [ProteinViews](../../Blablador/Blablador/ProteinViews.swift) displays stage, messages and queue order. Completion of a response envelope does not establish job success. Retain the encrypted local record and retrieve finished results before expiry. Compare [Android](../../android/app/src/main/java/de/fz_juelich/blablador/data/Proteins.kt) and [desktop](../../desktop/src/proteins.rs). |

## Web, connected tools and system services

- [WebSearch](../../Blablador/Blablador/WebSearch.swift) searches SearXNG, keeps HTTPS images with the reply
  and reads public pages and PDFs. Recheck addresses after redirects. Anything fetched from outside is read
  **bounded**: the body is streamed and stopped at a byte limit rather than read whole into memory, and going
  over it is a refusal with a message, not a truncated document. The limits belong to each client and differ —
  a page is 10 MB on Apple (`WebPage.maxBytes`), in [bla](../../cli/src/plugins/web.rs) and on the
  [desktop](../../desktop/src/tools.rs), 3 MB on Android (`WebPage.MAX_BYTES`), while an Android MCP answer is
  8 MB and a Telegram or voice download 50 MB. Separately from that, only the first 24,000 characters of a
  page reach the model in the Rust clients. `pdftotext` is stopped after 20 seconds and the desktop PDF
  parser's panics are caught, so a crafted file cannot hang a turn.
  [GoogleDocs](../../Blablador/Blablador/GoogleDocs.swift) handles shared Docs, Sheets and Slides via export
  URLs. A sign-in page is not document content. The Mac Drive tools also use the locally mounted folder. Saves
  create new files.
- [MCP.swift](../../Blablador/Blablador/MCP.swift) and
  [Mcp.kt](../../android/app/src/main/java/de/fz_juelich/blablador/data/Mcp.kt) support Streamable HTTP, JSON
  or event streams, session IDs and `server__tool` names. So does [desktop](../../desktop/src/mcp.rs). The Mac
  and desktop can also start a local command over stdio and reinitialize it after exit. Desktop asks once per
  server, for the session or always. The Mac app, desktop and CLI Safari presets launch `/usr/bin/safaridriver --mcp`. The
  executable can exist without supporting that option. Keep each server's approval setting and treat results
  as outside content.
- [DeviceTools](../../Blablador/Blablador/DeviceTools.swift) uses system accounts through EventKit. Calendar
  reads and writes have different permissions. Check recurrence scope, free-time estimates, attendee display
  and reminders. EventKit cannot send invitations. Android uses
  [CalendarContract](../../android/app/src/main/java/de/fz_juelich/blablador/data/Calendars.kt).
- [SystemActions](../../Blablador/Blablador/SystemActions.swift) uses AlarmKit where available on iOS 26+,
  otherwise notifications. Android delegates to the Clock app. Apple song recognition uses ShazamKit. The Mac
  runs Shortcuts and AppleScript with separate permissions. Check entitlements and usage descriptions as well
  as [SystemActionsTests](../../Tests/BlabladorTests/SystemActionsTests.swift).
- [SiriIntents](../../Blablador/Blablador/SiriIntents.swift) exposes chat, skill and memory actions.
  [SiriCommandCenter](../../Blablador/Blablador/SiriCommandCenter.swift) routes files and URLs. The
  [share extension](../../Blablador/BlabladorShare) writes into the
  [App Group inbox](../../Blablador/Blablador/ShareInbox.swift) for pickup when the app becomes active. The
  Mac extension opens the app. On iOS the user opens it.
