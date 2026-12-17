#if os(macOS)
import XCTest
@testable import BlabladorCore

final class SecurityAuditTests: XCTestCase {
    func testTheAuditCommand() {
        XCTAssertEqual(AuditCommand.parse("/audit"), "")
        XCTAssertEqual(AuditCommand.parse("  /audit /tmp/x "), "/tmp/x")
        XCTAssertEqual(AuditCommand.parse("/audit ~/src"), NSString(string: "~/src").expandingTildeInPath)
        XCTAssertNil(AuditCommand.parse("/auditing"))
        XCTAssertNil(AuditCommand.parse("please /audit"))
    }

    func testParsesEveryLine() {
        XCTAssertEqual(AuditLine.parse(#"{"type":"start","id":"20261201-1","dir":"/x","core":["a"],"extra":[]}"#), .start(id: "20261201-1", dir: "/x"))
        XCTAssertEqual(AuditLine.parse(#"{"type":"event","text":"Audit 2/5: 40 jobs"}"#), .event("Audit 2/5: 40 jobs"))
        XCTAssertEqual(AuditLine.parse(#"{"type":"progress","text":"hunting 12/40","phase":2}"#), .progress("hunting 12/40", phase: 2))
        XCTAssertEqual(AuditLine.parse(##"{"type":"done","id":"i","report":"/r.md","sarif":"/s","confirmed":1,"undecided":2,"reported":3,"markdown":"# R"}"##),
                       .done(id: "i", report: "/r.md", sarif: "/s", confirmed: 1, undecided: 2, reported: 3, markdown: "# R"))
        XCTAssertEqual(AuditLine.parse(#"{"type":"stopped","id":"i"}"#), .stopped(id: "i"))
        XCTAssertEqual(AuditLine.parse(#"{"type":"error","text":"No key"}"#), .error("No key"))
    }

    func testIgnoresPlainTextAndUnknownTypes() {
        XCTAssertNil(AuditLine.parse("Usage: bla [options]"))
        XCTAssertNil(AuditLine.parse(#"{"type":"something"}"#))
        XCTAssertNil(AuditLine.parse(""))
    }

    @MainActor func testStateFollowsLines() {
        let audit = SecurityAudit()
        audit.handle(#"{"type":"start","id":"a1","dir":"/x"}"#)
        audit.handle(#"{"type":"event","text":"found x.c:3"}"#)
        audit.handle(#"{"type":"progress","text":"p","phase":3}"#)
        audit.handle(#"{"type":"stopped","id":"a1"}"#)
        XCTAssertEqual(audit.auditID, "a1")
        XCTAssertEqual(audit.events, ["found x.c:3"])
        XCTAssertEqual(audit.phase, 3)
        XCTAssertTrue(audit.stopped)
    }

    func testResumeFindsTheNewestUnfinishedAudit() throws {
        let home = FileManager.default.temporaryDirectory.appendingPathComponent("bla-home-\(UUID().uuidString)")
        func audit(_ id: String, phase: Int, target: String) throws {
            let d = home.appendingPathComponent("audits/\(id)")
            try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: ["id": id, "phase": phase, "target": target]).write(to: d.appendingPathComponent("state.json"))
        }
        XCTAssertNil(SecurityAudit.lastUnfinished(home: home))
        try audit("20261201-100000-aaaa", phase: 2, target: "/old")
        try audit("20261201-120000-bbbb", phase: 3, target: "/newer")
        try audit("20261201-130000-cccc", phase: 5, target: "/finished")
        let last = SecurityAudit.lastUnfinished(home: home)
        XCTAssertEqual(last?.id, "20261201-120000-bbbb")
        XCTAssertEqual(last?.folder.path, "/newer")
    }

    @MainActor
    func testRunningJobsShowInTheTrace() {
        let audit = SecurityAudit()
        audit.handle(#"{"type":"working","key":"map","label":"map","model":"m1","text":"→ read app.py"}"#)
        XCTAssertTrue(audit.reasoningText().contains("**m1 · map** (working…)\n\n→ read app.py"), audit.reasoningText())
        XCTAssertFalse(audit.transcript().contains("read app.py"), "the visible reply stays the steps")
        audit.handle(#"{"type":"working_done","key":"map"}"#)
        XCTAssertFalse(audit.reasoningText().contains("working…"))
    }

    @MainActor
    func testTheAnswerInTheChatFollowsTheAudit() {
        let audit = SecurityAudit()
        audit.handle(#"{"type":"start","id":"a1","dir":"/x","core":["m1"],"extra":[]}"#)
        audit.handle(#"{"type":"event","text":"Audit 2/5: 6 hunting jobs"}"#)
        audit.handle(#"{"type":"event","text":"  F1 high: SQL injection at db.py:3 (found by m1)"}"#)
        let text = audit.transcript()
        XCTAssertTrue(text.contains("**Audit 2/5: 6 hunting jobs**"), text)
        XCTAssertTrue(text.contains("- F1 high: SQL injection"), text)
        audit.handle(#"{"type":"stopped","id":"a1"}"#)
        XCTAssertTrue(audit.transcript().contains("/audit resume"))
        audit.handle(##"{"type":"done","id":"a1","report":"/r.md","sarif":"/r.sarif","confirmed":1,"undecided":0,"reported":2,"markdown":"# Report"}"##)
        XCTAssertTrue(audit.transcript().hasPrefix("# Report"))
    }

    @MainActor
    func testModelOutputsGoToTheThinkingTrace() {
        XCTAssertEqual(AuditLine.parse(#"{"type":"output","label":"src (injection)","model":"m1","text":"long answer"}"#),
                       .output(label: "src (injection)", model: "m1", text: "long answer"))
        let audit = SecurityAudit()
        audit.handle(#"{"type":"event","text":"Audit 2/5: hunting"}"#)
        audit.handle(#"{"type":"output","label":"src (injection)","model":"m1","text":"SECRET-ANSWER"}"#)
        audit.handle(#"{"type":"output","label":"lib (auth)","model":"m2","text":"second"}"#)
        XCTAssertFalse(audit.transcript().contains("SECRET-ANSWER"))
        let trace = audit.reasoningText()
        XCTAssertTrue(trace.contains("**m1 · src (injection)**\n\nSECRET-ANSWER"), trace)
        XCTAssertTrue(trace.contains("---"), trace)
        XCTAssertTrue(trace.contains("**m2 · lib (auth)**"), trace)
    }

    /// bla keeps new audits in `work/audit`; older ones in `audits` are still found, and a running audit is never
    /// offered to resume.
    func testAuditsInTheWorkFolderAndNoResumeOfARunningOne() throws {
        let home = FileManager.default.temporaryDirectory.appendingPathComponent("bla-home-\(UUID().uuidString)")
        func audit(_ path: String, phase: Int, target: String, pid: Int32? = nil) throws {
            let d = home.appendingPathComponent(path)
            try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: ["id": d.lastPathComponent, "phase": phase, "target": target]).write(to: d.appendingPathComponent("state.json"))
            if let pid { try "\(pid)\n".write(to: d.appendingPathComponent("running"), atomically: true, encoding: .utf8) }
        }
        try audit("audits/20261201-100000-aaaa", phase: 2, target: "/old")
        try audit("work/audit/20261202-100000-bbbb", phase: 2, target: "/new")
        XCTAssertEqual(SecurityAudit.lastUnfinished(home: home)?.id, "20261202-100000-bbbb", "the newest, in the work folder")
        try audit("work/audit/20261203-100000-cccc", phase: 2, target: "/running", pid: getpid())
        XCTAssertEqual(SecurityAudit.lastUnfinished(home: home)?.id, "20261202-100000-bbbb", "a running audit is not offered")
        XCTAssertEqual(SecurityAudit.runningAudit(home: home)?.id, "20261203-100000-cccc")
    }

    func testFindsTheAuditThatIsRunning() throws {
        let home = FileManager.default.temporaryDirectory.appendingPathComponent("bla-home-\(UUID().uuidString)")
        func audit(_ id: String, pid: Int32, target: String) throws {
            let d = home.appendingPathComponent("audits/\(id)")
            try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
            try JSONSerialization.data(withJSONObject: ["id": id, "phase": 2, "target": target]).write(to: d.appendingPathComponent("state.json"))
            try "\(pid)\n".write(to: d.appendingPathComponent("running"), atomically: true, encoding: .utf8)
        }
        XCTAssertNil(SecurityAudit.runningAudit(home: home))
        try audit("20261201-130000-dead", pid: 999999, target: "/dead")
        XCTAssertNil(SecurityAudit.runningAudit(home: home))
        try audit("20261201-120000-live", pid: getpid(), target: "/live")
        let running = SecurityAudit.runningAudit(home: home)
        XCTAssertEqual(running?.id, "20261201-120000-live")
        XCTAssertEqual(running?.folder?.path, "/live")
    }
}
#endif
