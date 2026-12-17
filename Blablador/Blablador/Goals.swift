import SwiftUI

/// A goal set with /goal: Blablador keeps working on it until it's reached or it needs the user.
struct Goal: Codable, Hashable {
    enum Status: String, Codable { case active, done, blocked }
    var text: String
    var status: Status = .active
    /// What was done, or what the user needs to answer.
    var summary: String?
    var started = Date()
}

enum GoalTools {
    /// Tool rounds for one reply that works on a goal, chosen in Settings. A goal is meant to be worked through
    /// without coming back to the user, so the limit is high: the model settles it with goal_status, it doesn't
    /// run out of rounds.
    static var maxRounds: Int {
        get { max(1, UserDefaults.standard.object(forKey: "goalRounds") as? Int ?? 1000) }
        set { UserDefaults.standard.set(max(1, newValue), forKey: "goalRounds") }
    }

    /// What Settings offers for that limit.
    static let roundChoices = [60, 100, 250, 500, 1000, 2000]

    /// How often a reply that stops without settling the goal is told to keep going.
    static let maxNudges = 3

    static let tool: [String: Any] = [
        "type": "function",
        "function": [
            "name": "goal_status",
            "description": "Report the chat's goal as reached (done) or say you can't go on without the user (blocked).",
            "parameters": [
                "type": "object",
                "properties": [
                    "status": ["type": "string", "enum": ["done", "blocked"]],
                    "summary": ["type": "string", "description": "done: what was achieved, in one or two sentences. blocked: the question or decision the user has to answer."]
                ],
                "required": ["status", "summary"]
            ]
        ]
    ]

    static func systemPrompt(_ goal: Goal) -> String {
        "The user set a goal for this chat: \"\(goal.text)\". Work towards it on your own, step by step, with update_plan and any tools you need, without stopping to ask unless you can't go on. When the goal is fully reached, call goal_status with done; if you need the user's decision or information you can't find, call goal_status with blocked and your question."
    }

    static let nudge = "The goal isn't reached yet. Keep working on it now, without asking. If it is reached, call goal_status with done; if you can't go on without the user, call goal_status with blocked."

    /// The goal in "/goal <text>"; "" for a bare /goal; nil when the text isn't the command.
    static func command(_ text: String) -> String? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.lowercased() == "/goal" || trimmed.lowercased().hasPrefix("/goal ") || trimmed.lowercased().hasPrefix("/goal\n") else { return nil }
        return String(trimmed.dropFirst(5)).trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static let mention = Mention(kind: .tool, value: "goal", name: "Goal", icon: "flag")
}

/// A second look before a task's answer goes to the user.
enum SelfCheck {
    enum Result: String, Codable { case passed, corrected }

    static var enabled: Bool {
        get { UserDefaults.standard.object(forKey: "selfCheck") as? Bool ?? true }
        set { UserDefaults.standard.set(newValue, forKey: "selfCheck") }
    }

    static let prompt = """
    Before this goes to the user, check your work against their request: is every part done, are numbers, names, dates and files right, did each tool really succeed, is anything claimed that a tool didn't confirm? \
    If the answer is complete and correct, reply with exactly CHECKED and nothing else. \
    Otherwise fix what's wrong (use tools if you need to) and then write the complete corrected answer, which replaces the previous one; don't mention this check.
    """

    /// Replies worth checking: a plan, a goal or at least two real tool calls.
    static func worthChecking(_ trace: Trace?, hasPlan: Bool, goal: Bool) -> Bool {
        let calls = trace?.calls.filter { !["update_plan", "goal_status", "remember", "forget"].contains($0.tool) }.count ?? 0
        return hasPlan || goal || calls >= 2
    }

    static func passed(_ answer: String) -> Bool {
        let text = answer.trimmingCharacters(in: .whitespacesAndNewlines.union(.punctuationCharacters)).uppercased()
        return text.isEmpty || (text.hasPrefix("CHECKED") && text.count < 40)
    }
}

/// The open chat's goal above the composer: what it is, how it's going, and Continue or End.
struct GoalBanner: View {
    @EnvironmentObject private var store: ChatStore
    let goal: Goal

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: icon)
                .scaledFont(.body)
                .foregroundStyle(Theme.gradient)
                .symbolEffect(.pulse, isActive: store.isStreaming)
            VStack(alignment: .leading, spacing: 2) {
                Text(statusText).scaledFont(.caption, weight: .semibold).foregroundStyle(.secondary)
                Text(goal.text).scaledFont(.subheadline).lineLimit(2)
                if let summary = goal.summary, goal.status != .active {
                    Text(summary).scaledFont(.caption).foregroundStyle(.secondary).lineLimit(3)
                }
            }
            Spacer(minLength: 4)
            if goal.status != .done, !store.isStreaming {
                Button("Continue") { store.continueGoal() }
                    .buttonStyle(.borderless)
                    .scaledFont(.caption, weight: .semibold)
            }
            Button { store.endGoal() } label: {
                Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(goal.status == .done ? "Dismiss goal" : "End goal")
        }
        .padding(10)
        .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 14))
        .padding(.horizontal, 12)
        .padding(.bottom, 4)
    }

    private var icon: String {
        switch goal.status {
        case .active: "flag"
        case .done: "flag.checkered"
        case .blocked: "questionmark.circle"
        }
    }

    private var statusText: String {
        switch goal.status {
        case .active: store.isStreaming ? "Working on the goal…" : "Goal · paused"
        case .done: "Goal reached"
        case .blocked: "Goal · needs you"
        }
    }
}

/// Above the composer while a disappearing chat is open.
struct DisappearingBanner: View {
    let onEnd: () -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "eye.slash.fill")
                .scaledFont(.body)
                .foregroundStyle(Theme.gradient)
            VStack(alignment: .leading, spacing: 2) {
                Text("This chat disappears")
                    .scaledFont(.caption, weight: .semibold)
                    .foregroundStyle(.secondary)
                Text("Nothing is saved, and nothing of it is remembered or heard in other chats.")
                    .scaledFont(.subheadline)
                    .lineLimit(2)
            }
            Spacer(minLength: 4)
            Button(action: onEnd) {
                Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("End the disappearing chat")
        }
        .padding(10)
        .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 14))
        .padding(.horizontal, 12)
        .padding(.bottom, 4)
    }
}

/// Above the composer once the chat read outside content: memory changes stay refused until the user lifts it.
struct MemoryLockBanner: View {
    let onUnlock: () -> Void

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "lock.fill")
                .scaledFont(.body)
                .foregroundStyle(Theme.gradient)
            VStack(alignment: .leading, spacing: 2) {
                Text("Memory is locked in this chat")
                    .scaledFont(.caption, weight: .semibold)
                    .foregroundStyle(.secondary)
                Text("It read web pages, files or command output, so nothing is saved to or forgotten from memory here.")
                    .scaledFont(.subheadline)
                    .lineLimit(2)
            }
            Spacer(minLength: 4)
            Button(action: onUnlock) {
                Text("Unlock").scaledFont(.caption, weight: .semibold)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Unlock memory in this chat")
        }
        .padding(10)
        .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 14))
        .padding(.horizontal, 12)
        .padding(.bottom, 4)
    }
}

/// Commands offered while "/" is typed at the start of the draft.
struct SlashSuggestions: View {
    let query: String
    let onPick: (String) -> Void

    var body: some View {
        let matches = SlashCommand.available.filter { query.isEmpty || $0.name.hasPrefix(query.lowercased()) }
        if !matches.isEmpty {
            ScrollView {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(matches, id: \.name) { command in
                        Button { onPick(command.name) } label: {
                            HStack(spacing: 8) {
                                ToolIcon(name: command.icon, size: 16).foregroundStyle(Theme.gradient).frame(width: 20)
                                Text("/" + command.name).bold()
                                Text(command.text).foregroundStyle(.secondary).lineLimit(1)
                                Spacer()
                            }
                            .scaledFont(.subheadline)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 7)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
            .frame(maxHeight: 240)
            .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Every / command: /goal and /btw (handled by `ChatStore.send`) and one for each entry of the + panel, which
/// runs the same `ToolsPanel.Action` as the panel (`ComposerView.runSlashCommand`). One table for the
/// suggestions and the dispatch; only an exact name followed by the end or a space is a command, so
/// "/etc/hosts is…" is still sent as a message.
struct SlashCommand {
    enum Kind {
        /// Sent as a message; the store handles it (/goal, /btw).
        case message
        /// Runs a panel action; the argument is what the action makes of the text after the name.
        case action((String) -> ToolsPanel.Action)
    }

    let name: String
    let icon: String
    let text: String
    var kind: Kind
    var isAvailable: () -> Bool = { true }

    private static func panel(_ name: String, _ icon: String, _ text: String, _ action: ToolsPanel.Action) -> SlashCommand {
        SlashCommand(name: name, icon: icon, text: text, kind: .action { _ in action })
    }

    private static func mode(_ name: String, _ icon: String, _ text: String, _ mode: ToolsPanel.ReplyMode) -> SlashCommand {
        SlashCommand(name: name, icon: icon, text: text, kind: .action { .mode(mode, ask: $0) })
    }

    private static func toggle(_ name: String, _ tool: ToolsPanel.ToolSwitch) -> SlashCommand {
        SlashCommand(name: name, icon: tool.icon, text: "Turn \(tool.title) on or off (on/off)", kind: .action { argument in
            switch argument.lowercased() {
            case "on": .toggle(tool, on: true)
            case "off": .toggle(tool, on: false)
            default: .toggle(tool, on: nil)
            }
        })
    }

    @MainActor
    static let all: [SlashCommand] = {
        var all: [SlashCommand] = [
            SlashCommand(name: "goal", icon: "flag", text: "Keep working until it's done", kind: .message),
            SlashCommand(name: "btw", icon: "bubble.left.and.text.bubble.right", text: "Ask something aside, while the reply is written", kind: .message),
            panel("photos", "photo.on.rectangle", "Attach photos", .photos),
            panel("files", "doc", "Attach files", .files),
            panel("paste", "doc.on.clipboard", "Paste a picture or files", .paste),
            panel("scan", "text.viewfinder", "Scan text from pictures", .scanText),
            SlashCommand(name: "camera", icon: "camera", text: "Take a photo", kind: .action { _ in .camera }, isAvailable: { CameraPicker.isAvailable }),
            mode("text", "text.bubble", "Reply with text", .text),
            mode("image", "paintbrush.pointed", "Reply with an image", .image),
            mode("video", "film", "Reply with a video", .video),
            mode("speech", "waveform", "Reply with speech", .speech),
            panel("clone", "person.wave.2.fill", "Clone a voice", .cloneVoice),
            panel("talk", "waveform", "Talk with Blablador", .talk),
            panel("voices", "slider.horizontal.3", "Manage voices", .page(.voices)),
            toggle("web", .web),
            toggle("python", .python),
            toggle("calendar", .calendar),
        ]
#if os(macOS)
        all.append(SlashCommand(name: "drive", icon: ToolsPanel.ToolSwitch.drive.icon, text: "Turn Google Drive on or off (on/off)",
                                kind: toggle("drive", .drive).kind, isAvailable: { !GoogleDrive.roots.isEmpty }))
#endif
        all += [
            toggle("images", .images),
            toggle("memory", .memory),
            panel("knowledge", "plus.rectangle.on.folder", "Knowledge bases", .newKnowledge),
            panel("connect", "link", "Connected tools (MCP)", .page(.connect)),
            panel("skills", "wand.and.stars", "Skills", .page(.skills)),
            panel("tasks", ToolIcon.schedule, "Scheduled tasks", .page(.tasks)),
            panel("permissions", "hand.raised", "Permissions", .page(.permissions)),
        ]
#if os(macOS)
        all.append(SlashCommand(name: "folder", icon: "terminal", text: "Work in a folder", kind: .action { .workspace(path: $0) }))
#endif
        all += [
            panel("decide", "arrow.triangle.branch", "Decide with the Clef decision model", .decide),
            panel("room", "cube.transparent", "3D room from photos", .mapRoom),
            panel("proteins", "atom", "Fold, design and sample proteins", .proteins),
        ]
#if os(macOS)
        all.append(SlashCommand(name: "proof", icon: "function", text: "Prove a theorem in Lean 4 (setup, paper SLUG, list)", kind: .action { .proof(text: $0) }))
        all.append(SlashCommand(name: "audit", icon: "checkmark.shield", text: "Security audit of a folder by several models", kind: .action { .securityAudit(path: $0) }))
#endif
        return all
    }()

    /// The commands this device offers.
    @MainActor
    static var available: [SlashCommand] { all.filter { $0.isAvailable() } }

    /// The command `text` starts with and the text after it, or nil when it starts with no command's exact name.
    @MainActor
    static func parse(_ text: String) -> (command: SlashCommand, argument: String)? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasPrefix("/") else { return nil }
        let word = trimmed.dropFirst().prefix { !$0.isWhitespace }.lowercased()
        guard let command = available.first(where: { $0.name == word }) else { return nil }
        let argument = trimmed.dropFirst(word.count + 1).trimmingCharacters(in: .whitespacesAndNewlines)
        return (command, argument)
    }

    /// The panel action a typed draft runs, or nil when it is a message to send (no command, /goal, /btw).
    @MainActor
    static func action(for text: String) -> ToolsPanel.Action? {
        guard let (command, argument) = parse(text), case let .action(make) = command.kind else { return nil }
        return make(argument)
    }
}
