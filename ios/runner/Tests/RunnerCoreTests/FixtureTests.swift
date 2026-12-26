import XCTest
@testable import AutomationRunnerFake
@testable import RunnerCore

final class FixtureTests: XCTestCase {
    @MainActor
    func testReplayTarget() async throws {
        let fixture = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../protocol/examples/notes.json")
        let target = try FixtureTarget(Data(contentsOf: fixture))
        XCTAssertEqual(target.bundle, "com.example.notes")
        XCTAssertEqual(target.frame.width, 390)
        XCTAssertEqual(target.snapshot().nodes.map(\.ref), ["e1", "e2", "e3"])
        XCTAssertEqual(target.snapshot().nodes.last?.label, "New note")
        XCTAssertEqual(Array(target.screenshot().png.prefix(8)), [137, 80, 78, 71, 13, 10, 26, 10])
        XCTAssertThrowsError(try target.clear(ref: "e3", expected: "New note"))
    }
}
