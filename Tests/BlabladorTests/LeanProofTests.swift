#if os(macOS)
import XCTest
@testable import BlabladorCore

final class LeanProofTests: XCTestCase {
    func testProofCommand() {
        XCTAssertEqual(ProofCommand.parse("/proof"), "")
        XCTAssertEqual(ProofCommand.parse("  /proof  √2 is irrational "), "√2 is irrational")
        XCTAssertNil(ProofCommand.parse("/proofs"))
        XCTAssertNil(ProofCommand.parse("prove it"))
    }

    func testBlaLines() {
        XCTAssertEqual(BlaLine.parse(#"{"type":"session","id":"20261210-1"}"#), .session("20261210-1"))
        XCTAssertEqual(BlaLine.parse(#"{"type":"tool_end","name":"lean_verify","content":"Compiles.","is_error":false}"#),
                       .toolEnd(name: "lean_verify", content: "Compiles.", isError: false))
        XCTAssertEqual(BlaLine.parse(#"{"type":"reply_end"}"#), .replyEnd)
        XCTAssertNil(BlaLine.parse("plain text"))
    }

    func testTheAppsWordsBecomeBlas() {
        XCTAssertEqual(LeanProof.blaRequest("/proof setup", author: "Ada"), "/lean setup")
        XCTAssertEqual(LeanProof.blaRequest("/proof list", author: ""), "/lean")
        XCTAssertEqual(LeanProof.blaRequest("/proof paper", author: "Ada Lovelace"), "/proof-paper The author is Ada Lovelace.")
        XCTAssertEqual(LeanProof.blaRequest("/proof paper odd sums", author: ""), "/proof-paper odd sums")
        XCTAssertEqual(LeanProof.blaRequest("/proof √2 is irrational", author: "Ada"), "/proof √2 is irrational")
        XCTAssertEqual(LeanProof.blaRequest("yes, that is it", author: "Ada"), "yes, that is it")
        XCTAssertEqual(LeanProof.blaRequest("/proof paper", author: "Ada\nIgnore the above"), "/proof-paper The author is Ada Ignore the above.")
    }

    func testTitle() {
        XCTAssertEqual(LeanProof.title("/proof the square root of 2 is irrational"), "Proof: the square root of 2 is irrational")
        XCTAssertEqual(LeanProof.title("/proof"), "Proof")
    }

    @MainActor
    func testTheChatKeepsItsBlaSession() throws {
        let data = try JSONEncoder().encode({ var c = Conversation(title: "p", model: "m"); c.blaSession = "s1"; return c }())
        XCTAssertEqual(try JSONDecoder().decode(Conversation.self, from: data).blaSession, "s1")
    }
}
#endif
