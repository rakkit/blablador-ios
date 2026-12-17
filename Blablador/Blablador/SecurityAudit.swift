#if os(macOS)
import AppKit
import SwiftUI

/// One JSON line of `bla audit <DIR> --json`.
enum AuditLine: Equatable {
    case start(id: String, dir: String)
    case event(String)
    /// A model's full answer to one job: kept out of the reply, in its thinking trace.
    case output(label: String, model: String, text: String)
    /// A job still running and what its model has done so far (files opened, text written), replaced as it goes.
    case working(key: String, label: String, model: String, text: String)
    case workingDone(key: String)
    case progress(String, phase: Int?)
    case done(id: String, report: String?, sarif: String?, confirmed: Int, undecided: Int, reported: Int, markdown: String)
    case stopped(id: String)
    case error(String)

    /// Nil for anything that isn't one of bla's JSON lines (the old Swift `bla` prints plain text).
    static func parse(_ line: String) -> AuditLine? {
        guard let data = line.trimmingCharacters(in: .whitespaces).data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let type = object["type"] as? String else { return nil }
        let text = object["text"] as? String ?? ""
        let id = object["id"] as? String ?? ""
        func int(_ key: String) -> Int { (object[key] as? NSNumber)?.intValue ?? 0 }
        switch type {
        case "start": return .start(id: id, dir: object["dir"] as? String ?? "")
        case "event": return .event(text)
        case "output": return .output(label: object["label"] as? String ?? "", model: object["model"] as? String ?? "", text: text)
        case "working":
            return .working(key: object["key"] as? String ?? "", label: object["label"] as? String ?? "",
                            model: object["model"] as? String ?? "", text: text)
        case "working_done": return .workingDone(key: object["key"] as? String ?? "")
        case "progress": return .progress(text, phase: (object["phase"] as? NSNumber)?.intValue)
        case "done":
            return .done(id: id, report: object["report"] as? String, sarif: object["sarif"] as? String,
                         confirmed: int("confirmed"), undecided: int("undecided"), reported: int("reported"),
                         markdown: object["markdown"] as? String ?? "")
        case "stopped": return .stopped(id: id)
        case "error": return .error(text)
        default: return nil
        }
    }
}

/// Runs the bundled `bla audit` as a child process: a read-only, multi-model security audit of a folder.
/// One audit at a time; it outlives the sheet, and every audit that ends leaves a chat in the history.
@MainActor
final class SecurityAudit: ObservableObject {
    static let shared = SecurityAudit()

    /// The + panel's Security audit and `/audit [folder | stop | resume]`: a folder typed after the command is used
    /// as it is, a bare one (or one that isn't a folder) asks for it. The audit is answered in the chat, as a
    /// question would be: its steps as they happen, then the report. Only audits this app started are shown or
    /// stopped here: one that another bla runs is that bla's.
    /// Returns a line for the user when there is nothing to do.
    @discardableResult
    func begin(typed: String, store: ChatStore) -> String? {
        switch typed.lowercased() {
        case "stop":
            guard running else { return "No audit started here is running" }
            stop()
            return "Stopping after the jobs that are running…"
        case "attach":
            return "An audit is shown by the app or terminal that started it"
        case "resume":
            if running { return "The audit is still running" }
            if Self.runningAudit() != nil { return "Another audit is running; it has to finish first" }
            // The newest audit that didn't finish, also one started before the app was last opened or in a terminal.
            guard let last = Self.lastUnfinished() else { return "There is no stopped audit to carry on" }
            auditID = last.id
            folder = last.folder
            answer = store.appendActivity(title: "Security audit of \(last.folder.lastPathComponent)",
                                          request: "/audit resume (\(last.folder.path))").message
            resume(store: store)
            return nil
        default: break
        }
        if running { return "An audit is already running; /audit stop stops it" }
        // One audit at a time on this machine; one started in a terminal or elsewhere is that one's to show and stop.
        if Self.runningAudit() != nil { return "Another audit is running, started outside this app; it has to finish first" }
        var isDir: ObjCBool = false
        let folder: URL?
        if !typed.isEmpty, FileManager.default.fileExists(atPath: typed, isDirectory: &isDir), isDir.boolValue {
            folder = URL(fileURLWithPath: typed)
        } else {
            folder = chooseAuditFolder()
        }
        guard let folder else { return nil }
        answer = store.appendActivity(title: "Security audit of \(folder.lastPathComponent)", request: "/audit \(folder.path)").message
        start(folder: folder, store: store)
        return nil
    }

    /// Where bla keeps audits: `work/audit` in `~/.bla` (or BLA_HOME), and `audits`, where they were before.
    nonisolated static func auditsDirs(home: URL?) -> [URL] {
        let base = home ?? ProcessInfo.processInfo.environment["BLA_HOME"].map { URL(fileURLWithPath: $0) }
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".bla")
        return [base.appendingPathComponent("work").appendingPathComponent("audit"), base.appendingPathComponent("audits")]
    }

    /// Every audit folder in both places, newest first: ids start with the date and time.
    nonisolated static func auditFolders(home: URL?) -> [URL] {
        auditsDirs(home: home).flatMap { dir in
            ((try? FileManager.default.contentsOfDirectory(atPath: dir.path)) ?? []).map { dir.appendingPathComponent($0) }
        }.sorted { $0.lastPathComponent > $1.lastPathComponent }
    }

    /// Whether the audit in this folder is running now (`running` holds a live pid).
    nonisolated static func isRunning(_ audit: URL) -> Bool {
        guard let text = try? String(contentsOf: audit.appendingPathComponent("running"), encoding: .utf8),
              let pid = Int32(text.trimmingCharacters(in: .whitespacesAndNewlines)), pid > 0 else { return false }
        return kill(pid, 0) == 0
    }

    /// The audit running now anywhere (`audits/<id>/running` holds a live pid), and its folder when known.
    nonisolated static func runningAudit(home: URL? = nil) -> (id: String, folder: URL?)? {
        for audit in auditFolders(home: home) where isRunning(audit) {
            let target = (try? Data(contentsOf: audit.appendingPathComponent("state.json")))
                .flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
                .flatMap { $0["target"] as? String }
            return (audit.lastPathComponent, target.map { URL(fileURLWithPath: $0) })
        }
        return nil
    }

    /// The newest stopped audit (never got to its report, and nothing runs it), and its folder.
    nonisolated static func lastUnfinished(home: URL? = nil) -> (id: String, folder: URL)? {
        for audit in auditFolders(home: home) where !isRunning(audit) {
            guard let data = try? Data(contentsOf: audit.appendingPathComponent("state.json")),
                  let state = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                  let target = state["target"] as? String,
                  ((state["phase"] as? NSNumber)?.intValue ?? 0) < 5 else { continue }
            return (audit.lastPathComponent, URL(fileURLWithPath: target))
        }
        return nil
    }

    /// The reply in the chat that the audit writes into.
    private var answer: UUID?

    /// What the reply says: the steps so far while it runs, then the report.
    func transcript() -> String {
        if let result { return result.markdown.isEmpty ? Self.summary(result) : result.markdown + (result.report.map { "\n\n---\nReport file: `\($0)`" } ?? "") }
        var lines = events.map { line -> String in
            let t = line.trimmingCharacters(in: .whitespaces)
            return t.hasPrefix("Audit ") ? "**\(t)**" : "- \(t)"
        }
        if running { lines.append(progress.isEmpty ? (lines.isEmpty ? "_Starting the audit…_" : "") : "\n_\(progress)…_") }
        if stopped { lines.append("\n**Stopped.** Type `/audit resume` to carry on (or `/audit` in bla, in that folder).") }
        if let error { lines.append("\n**The audit failed:** \(error)") }
        return lines.joined(separator: "\n")
    }

    /// Every model's full answer, for the reply's collapsed thinking trace.
    func reasoningText() -> String {
        let done = outputs.map { "**\($0.model) · \($0.label)**\n\n\($0.text)" }
        // The jobs running now, so the trace shows the models at work instead of staying empty until one ends.
        let running = working.keys.sorted().compactMap { working[$0] }.map { job -> String in
            let text = job.text.trimmingCharacters(in: .whitespacesAndNewlines)
            return "**\(job.model) · \(job.label)** (working…)\n\n\(text.isEmpty ? "Reading the code…" : text)"
        }
        return (done + running).joined(separator: "\n\n---\n\n")
    }

    private func show(finished: Bool = false) {
        guard let store, let answer else { return }
        store.updateActivityChat(answer, text: transcript(), reasoning: reasoningText(), finished: finished, failed: finished && result == nil && !stopped)
    }

    struct Result: Equatable {
        var markdown: String
        var confirmed: Int
        var undecided: Int
        var reported: Int
        var report: String?
    }

    @Published private(set) var folder: URL?
    @Published private(set) var running = false
    @Published private(set) var auditID: String?
    @Published private(set) var phase: Int?
    @Published private(set) var progress = ""
    @Published private(set) var events: [String] = []
    @Published private(set) var outputs: [(label: String, model: String, text: String)] = []
    /// The jobs running now, by key.
    @Published private(set) var working: [String: (label: String, model: String, text: String)] = [:]
    @Published private(set) var result: Result?
    @Published private(set) var stopped = false
    @Published private(set) var error: String?

    private var process: Process?
    private var buffer = Data()
    private var sawJSON = false
    /// What bla last wrote to stderr: when it refuses without a JSON line (another audit is running, no key), that is
    /// what to show, not a guess that this bla cannot audit.
    private var refusal = ""
    private weak var store: ChatStore?

    static let cannotAudit = "This build's bla can't audit; install bla from the releases."

    /// The `bla` in the app bundle, built by scripts/embed-cli.sh.
    static var executable: URL? {
        Bundle.main.resourceURL.map { $0.appendingPathComponent("bla") }
            .flatMap { FileManager.default.isExecutableFile(atPath: $0.path) ? $0 : nil }
    }

    func start(folder: URL, store: ChatStore) {
        launch(arguments: ["audit", folder.path, "--json"], folder: folder, store: store)
    }

    /// Carries on a stopped audit (`bla audit --resume ID --json`).
    func resume(store: ChatStore) {
        guard let id = auditID, let folder else { return }
        launch(arguments: ["audit", "--resume", id, "--json"], folder: folder, store: store, keepEvents: true)
    }

    /// Stops this app's own audit the way Ctrl-C does: it finishes the jobs in flight, saves, and can be resumed.
    func stop() {
        process?.interrupt()
    }

    private func launch(arguments: [String], folder: URL, store: ChatStore, keepEvents: Bool = false) {
        guard !running else { return }
        self.store = store
        self.folder = folder
        if !keepEvents { events = []; outputs = []; auditID = nil }
        working = [:]
        phase = nil; progress = ""; result = nil; stopped = false; error = nil
        buffer = Data(); sawJSON = false; refusal = ""
        guard let bla = Self.executable else { error = Self.cannotAudit; show(finished: true); return }

        let process = Process()
        process.executableURL = bla
        process.arguments = arguments
        process.currentDirectoryURL = folder
        process.standardInput = FileHandle.nullDevice
        var environment = ProcessInfo.processInfo.environment
        if !store.apiKey.isEmpty { environment["BLABLADOR_API_KEY"] = store.apiKey }
        environment["BLABLADOR_ENDPOINT"] = BlabladorAPI.endpoint
        process.environment = environment
        let out = Pipe(), err = Pipe()
        process.standardOutput = out
        process.standardError = err
        // Stderr is drained so the pipe never fills and blocks bla; its last line is kept, to show when bla refuses
        // without a JSON line.
        err.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            guard !data.isEmpty else { return }
            let text = String(decoding: data, as: UTF8.self)
            Task { @MainActor [weak self] in self?.heard(text) }
        }
        out.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            guard !data.isEmpty else { handle.readabilityHandler = nil; return }
            Task { @MainActor in self?.receive(data) }
        }
        process.terminationHandler = { [weak self] process in
            let status = process.terminationStatus
            let rest = out.fileHandleForReading.readDataToEndOfFile()
            out.fileHandleForReading.readabilityHandler = nil
            err.fileHandleForReading.readabilityHandler = nil
            Task { @MainActor in
                if !rest.isEmpty { self?.receive(rest) }
                self?.finished(status: status)
            }
        }
        do {
            try process.run()
            self.process = process
            running = true
        } catch {
            self.error = error.localizedDescription
            show(finished: true)
        }
    }

    private func receive(_ data: Data) {
        buffer.append(data)
        while let newline = buffer.firstIndex(of: 0x0A) {
            let line = String(decoding: buffer[buffer.startIndex..<newline], as: UTF8.self)
            buffer.removeSubrange(buffer.startIndex...newline)
            handle(line)
        }
    }

    func handle(_ text: String) {
        guard let line = AuditLine.parse(text) else { return }
        sawJSON = true
        switch line {
        case let .start(id, _): auditID = id
        case let .event(text): events.append(text); show()
        case let .output(label, model, text): outputs.append((label, model, text)); show()
        case let .working(key, label, model, text): working[key] = (label, model, text); show()
        case let .workingDone(key): working[key] = nil; show()
        case let .progress(text, phase):
            progress = text
            if let phase { self.phase = phase }
            show()
        case let .done(id, report, _, confirmed, undecided, reported, markdown):
            if !id.isEmpty { auditID = id }
            result = Result(markdown: markdown, confirmed: confirmed, undecided: undecided, reported: reported, report: report)
        case let .stopped(id):
            if !id.isEmpty { auditID = id }
            stopped = true
        case let .error(text): error = text
        }
    }

    /// Keeps the last line bla wrote to stderr.
    private func heard(_ text: String) {
        if let line = text.split(whereSeparator: \.isNewline).last(where: { !$0.trimmingCharacters(in: .whitespaces).isEmpty }) {
            refusal = String(line).trimmingCharacters(in: .whitespaces)
        }
    }

    private func finished(status: Int32) {
        if !buffer.isEmpty { handle(String(decoding: buffer, as: UTF8.self)); buffer = Data() }
        running = false
        process = nil
        // bla said why it would not run: that, rather than a guess that this bla cannot audit.
        if status != 0, !sawJSON, error == nil { error = refusal.isEmpty ? Self.cannotAudit : refusal }
        else if status != 0, error == nil, result == nil, !stopped { error = "bla stopped with exit code \(status)." }
        record()
    }

    /// The reply in the chat is the audit's record in the history: its last state is written when it ends.
    private func record() {
        show(finished: true)
        answer = nil
    }

    static func summary(_ result: Result) -> String {
        "\(result.confirmed) confirmed, \(result.undecided) undecided, \(result.reported) reported."
    }

}

/// Asks for the folder to audit.
/// `/audit` in the composer: nil when the text is something else, "" for a bare /audit (then the folder is asked
/// for), or the folder typed after it, with `~` expanded.
enum AuditCommand {
    static func parse(_ text: String) -> String? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard t == "/audit" || t.hasPrefix("/audit ") else { return nil }
        let rest = t.dropFirst("/audit".count).trimmingCharacters(in: .whitespaces)
        return (rest as NSString).expandingTildeInPath
    }
}

@MainActor
func chooseAuditFolder() -> URL? {
    let panel = NSOpenPanel()
    panel.canChooseDirectories = true
    panel.canChooseFiles = false
    panel.allowsMultipleSelection = false
    panel.prompt = "Audit"
    panel.message = "Choose a folder to audit for security problems"
    return panel.runModal() == .OK ? panel.url : nil
}

#endif
