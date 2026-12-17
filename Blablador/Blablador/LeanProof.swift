#if os(macOS)
import Foundation

/// One JSON line of `bla --json`: what the agent says, thinks and does.
enum BlaLine: Equatable {
    case session(String)
    case text(String)
    case thinking(String)
    case replyEnd
    case toolStart(name: String, summary: String)
    case toolEnd(name: String, content: String, isError: Bool)
    case notice(String)
    case error(String)

    static func parse(_ line: String) -> BlaLine? {
        guard let data = line.trimmingCharacters(in: .whitespaces).data(using: .utf8),
              let o = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let type = o["type"] as? String else { return nil }
        let text = o["text"] as? String ?? ""
        switch type {
        case "session": return .session(o["id"] as? String ?? "")
        case "text": return .text(text)
        case "thinking": return .thinking(text)
        case "reply_end": return .replyEnd
        case "tool_start": return .toolStart(name: o["name"] as? String ?? "", summary: o["summary"] as? String ?? "")
        case "tool_end": return .toolEnd(name: o["name"] as? String ?? "", content: o["content"] as? String ?? "", isError: o["is_error"] as? Bool ?? false)
        case "notice": return .notice(text)
        case "error": return .error(text)
        default: return nil
        }
    }
}

/// `/proof`: theorems proved in Lean 4 by the bundled `bla` (its `/proof` recipe), answered in a chat of the app.
/// The first `/proof` starts a bla session; every later message in that chat goes to the same session (`bla -r`),
/// so confirming the statement or "continue" are just replies. The app's own words go to bla's: `/proof setup`
/// installs Lean and Mathlib (`/lean setup`), `/proof status` and `list` report (`/lean`), and `/proof paper` writes a
/// paper (`/proof-paper`) with the user as its author.
@MainActor
final class LeanProof: ObservableObject {
    static let shared = LeanProof()

    @Published private(set) var running = false
    private var process: Process?
    private var buffer = Data()
    private weak var store: ChatStore?
    private var chat: UUID?
    private var answer: UUID?
    private var text = ""
    private var steps: [String] = []
    private var error: String?

    /// Where bla works: its own folder, so the chat's project files never land in the user's.
    nonisolated static var workDir: URL {
        let home = ProcessInfo.processInfo.environment["BLA_HOME"].map { URL(fileURLWithPath: $0) }
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".bla")
        return home.appendingPathComponent("proof").appendingPathComponent("work")
    }

    /// `/proof …` typed or picked: in a proof chat it continues there, otherwise it opens one.
    func begin(_ argument: String, store: ChatStore) {
        let command = argument.isEmpty ? "/proof" : "/proof \(argument)"
        run(command, store: store, newChat: store.current?.blaSession == nil)
    }

    /// A message typed in a chat bla is answering.
    func send(_ text: String, store: ChatStore) {
        run(text, store: store, newChat: false)
    }

    func stop() {
        process?.interrupt()
    }

    private func run(_ request: String, store: ChatStore, newChat: Bool) {
        guard !running else { return }
        self.store = store
        let started = newChat ? store.startActivityChat(title: Self.title(request), request: request)
                              : store.appendActivity(title: Self.title(request), request: request)
        if newChat { store.currentID = started.chat }
        chat = started.chat
        answer = started.message
        text = ""; steps = []; error = nil; buffer = Data()
        guard let bla = SecurityAudit.executable else {
            error = "This build has no bla; install it from the releases."
            show(finished: true)
            return
        }
        try? FileManager.default.createDirectory(at: Self.workDir, withIntermediateDirectories: true)
        var arguments = ["--json", "--quiet", "--mode", "accept-edits"]
        // The default model (DeepSeek at HZDR) on Blablador: fast for drafting, whatever bla's own settings say.
        if BlabladorAPI.endpoint == BlabladorAPI.defaultEndpoint { arguments += ["-m", BlabladorAPI.defaultModel] }
        if let session = store.conversations.first(where: { $0.id == started.chat })?.blaSession { arguments += ["-r", session] }
        arguments.append(Self.blaRequest(request, author: store.userName))
        let process = Process()
        process.executableURL = bla
        process.arguments = arguments
        process.currentDirectoryURL = Self.workDir
        process.standardInput = FileHandle.nullDevice
        var environment = ProcessInfo.processInfo.environment
        if !store.apiKey.isEmpty { environment["BLABLADOR_API_KEY"] = store.apiKey }
        environment["BLABLADOR_ENDPOINT"] = BlabladorAPI.endpoint
        // Homebrew's and elan's folders: an app started from the Dock has a bare PATH.
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        environment["PATH"] = ["\(home)/.elan/bin", "/opt/homebrew/bin", "/usr/local/bin", "/Library/TeX/texbin", environment["PATH"] ?? "/usr/bin:/bin"].joined(separator: ":")
        process.environment = environment
        let out = Pipe(), err = Pipe()
        process.standardOutput = out
        process.standardError = err
        err.fileHandleForReading.readabilityHandler = { handle in _ = handle.availableData }
        out.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let data = handle.availableData
            guard !data.isEmpty else { handle.readabilityHandler = nil; return }
            Task { @MainActor in self?.receive(data) }
        }
        process.terminationHandler = { [weak self] p in
            let status = p.terminationStatus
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
            show(finished: false)
        } catch {
            self.error = error.localizedDescription
            show(finished: true)
        }
    }

    /// The app's `/proof` words as bla takes them: `setup` is `/lean setup`, `status` and `list` are `/lean`, and
    /// `paper` is the `/proof-paper` recipe, told who the author is. Anything else goes as it is.
    nonisolated static func blaRequest(_ request: String, author: String) -> String {
        let t = request.trimmingCharacters(in: .whitespaces)
        guard let rest = ProofCommand.parse(t) else { return t }
        let parts = rest.split(separator: " ", maxSplits: 1).map(String.init)
        let more = parts.count > 1 ? parts[1].trimmingCharacters(in: .whitespaces) : ""
        switch parts.first ?? "" {
        case "setup", "install": return "/lean setup"
        case "status", "list": return "/lean"
        case "paper":
            // One line of words: a name with line breaks in it would add lines of its own to what bla is told.
            let name = author.split(whereSeparator: { $0.isWhitespace || $0.isNewline }).joined(separator: " ")
            let who = name.isEmpty ? "" : "The author is \(name)."
            return ["/proof-paper", more, who].filter { !$0.isEmpty }.joined(separator: " ")
        default: return t
        }
    }

    nonisolated static func title(_ request: String) -> String {
        let t = request.hasPrefix("/proof") ? String(request.dropFirst(6)).trimmingCharacters(in: .whitespaces) : request
        return t.isEmpty ? "Proof" : "Proof: \(t.prefix(50))"
    }

    private func receive(_ data: Data) {
        buffer.append(data)
        while let newline = buffer.firstIndex(of: 0x0A) {
            let line = String(decoding: buffer[buffer.startIndex..<newline], as: UTF8.self)
            buffer.removeSubrange(buffer.startIndex...newline)
            handle(line)
        }
    }

    func handle(_ line: String) {
        guard let parsed = BlaLine.parse(line) else { return }
        switch parsed {
        case let .session(id):
            if let chat, !id.isEmpty { store?.setBlaSession(chat, id) }
        case let .text(t): text += t
        case let .thinking(t): steps.append(t)
        case .replyEnd: if !text.isEmpty, !text.hasSuffix("\n\n") { text += "\n\n" }
        case let .toolStart(name, summary): steps.append("▸ **\(name)** \(summary)")
        case let .toolEnd(_, content, isError):
            let first = content.split(separator: "\n").prefix(6).joined(separator: "\n")
            steps.append((isError ? "✗ " : "✓ ") + first)
        case let .notice(t): steps.append(t)
        case let .error(t): error = t
        }
        show(finished: false)
    }

    /// The reply: what bla said, then a failure if there was one; the tool calls go into its thinking trace.
    func transcript(running: Bool) -> String {
        var shown = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if shown.isEmpty, running { shown = steps.last.map { "_\($0.prefix(200))…_" } ?? "_Starting…_" }
        if let error { shown += (shown.isEmpty ? "" : "\n\n") + "**Error:** \(error)" }
        return shown
    }

    private func show(finished: Bool) {
        guard let store, let answer else { return }
        store.updateActivityChat(answer, text: transcript(running: !finished), reasoning: steps.joined(separator: "\n\n"),
                                 finished: finished, failed: finished && error != nil && text.isEmpty)
    }

    private func finished(status: Int32) {
        if !buffer.isEmpty { handle(String(decoding: buffer, as: UTF8.self)); buffer = Data() }
        running = false
        process = nil
        if status != 0, error == nil, text.isEmpty { error = "bla stopped with exit code \(status)." }
        show(finished: true)
        answer = nil
    }
}

/// `/proof` in the composer: nil for anything else, else what follows it.
enum ProofCommand {
    static func parse(_ text: String) -> String? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard t == "/proof" || t.hasPrefix("/proof ") else { return nil }
        return String(t.dropFirst("/proof".count)).trimmingCharacters(in: .whitespaces)
    }
}
#endif
