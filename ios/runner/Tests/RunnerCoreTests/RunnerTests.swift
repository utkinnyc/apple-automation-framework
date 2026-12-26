import CoreGraphics
import XCTest
import GRPCCore
@testable import RunnerCore

let token = String(repeating: "0123456789abcdef", count: 4)
let settings = try! Settings(environment: ["IOS_RUNNER_TOKEN": token])

@MainActor
final class Stub: Target {
    let bundle = "com.example.demo"
    var foreground = true
    private(set) var frameReads = 0
    var frame: CGRect {
        frameReads += 1
        return CGRect(x: 0, y: 0, width: 390, height: 844)
    }
    var actions = [String]()
    var image = Data([137, 80, 78, 71])
    var failTap = false

    func open() { actions.append("open"); foreground = true }
    func terminate() { actions.append("stop"); foreground = false }
    func snapshot() -> Automation_Runner_V1_Screen {
        actions.append("snapshot")
        return .with {
            $0.appBundleID = bundle
            $0.viewport.width = frame.width
            $0.viewport.height = frame.height
            $0.keyboard.kind = "absent"
            $0.nodes = [.with {
                $0.ref = "e1"
                $0.type = "Application"
                $0.label = "Demo"
                $0.rect = frame.message
            }]
        }
    }
    func screenshot() -> (png: Data, size: CGSize) {
        actions.append("screenshot")
        return (image, CGSize(width: 402, height: 874))
    }
    func press(_ point: CGPoint, settle: Bool) throws {
        actions.append("press \(point.x) \(point.y) \(settle)")
        if failTap { throw NSError(domain: "private", code: 0) }
    }
    func pan(from: CGPoint, to: CGPoint, milliseconds: Int) {
        actions.append("pan \(from.x) \(from.y) \(to.x) \(to.y) \(milliseconds)")
    }
    func clear(ref: String, expected: String) { actions.append("clear \(ref) \(expected)") }
}

final class RunnerTests: XCTestCase {
    func testSettings() throws {
        XCTAssertEqual(settings.port, 8765)
        XCTAssertEqual(settings.mode, .accessibility)
        XCTAssertThrowsError(try Settings(environment: ["IOS_RUNNER_TOKEN": token, "IOS_OBSERVATION_MODE": "auto"]))
        XCTAssertTrue(settings.authenticates("Bearer " + token))
        XCTAssertFalse(settings.authenticates("bearer " + token))
        XCTAssertFalse(settings.authenticates("Bearer " + token.dropLast() + "0"))
        XCTAssertFalse(settings.authenticates(token))
        for value in ["", "a", token.uppercased(), token + "0", String(repeating: "g", count: 64)] {
            XCTAssertThrowsError(try Settings(environment: ["IOS_RUNNER_TOKEN": value]))
        }
        for port in ["", "0", "-1", "+1", "65536", "1.5", "abc"] {
            XCTAssertThrowsError(try Settings(environment: ["IOS_RUNNER_TOKEN": token, "IOS_RUNNER_PORT": port]))
        }
    }

    @MainActor
    func testScreenshotModeNeverReadsTreeOrAppFrameDuringObservation() async throws {
        let stub = Stub()
        let visual = try Settings(environment: ["IOS_RUNNER_TOKEN": token, "IOS_OBSERVATION_MODE": "screenshot"])
        try await withRunner(stub, configuration: visual) { client in
            try await rejected("OBSERVATION_MODE") { try await client.snapshot(.init(), metadata: headers()) }
            try await rejected("OBSERVATION_MODE") {
                try await client.clear(.with { $0.ref = "e1"; $0.expected = "draft" }, metadata: headers())
            }
            let image = try await client.screenshot(.init(), metadata: headers())
            XCTAssertEqual(image.png, stub.image)
            XCTAssertEqual(image.viewport.width, 402)
            XCTAssertEqual(image.viewport.height, 874)
            stub.image = Data()
            try await rejected("UNKNOWN", uncertain: true) {
                try await client.screenshot(.init(), metadata: headers())
            }
            XCTAssertEqual(stub.frameReads, 0)
            XCTAssertEqual(stub.actions, ["screenshot", "screenshot"])
            _ = try await client.press(.with { $0.x = 50; $0.y = 20; $0.settle = false }, metadata: headers())
            XCTAssertEqual(stub.actions.last, "press 50.0 20.0 false")
        }
    }

    @MainActor
    func testSharedExamples() async throws {
        let base = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../protocol/examples")
        func example(_ name: String) throws -> Data {
            try Data(contentsOf: base.appendingPathComponent("\(name).json"))
        }
        let stub = Stub()
        try await withRunner(stub) { client in
            let request = try XCTUnwrap(JSONSerialization.jsonObject(with: example("request")) as? [String: Any])
            let fields = try XCTUnwrap(request["metadata"] as? [String: String])
            var metadata = Metadata()
            for (key, value) in fields { metadata.addString(value, forKey: key) }
            let snapshot = try await client.snapshot(.init(), metadata: metadata) { reply in
                XCTAssertEqual(Array(reply.metadata[stringValues: "x-request-id"]), ["example-1"])
                XCTAssertEqual(Array(reply.metadata[stringValues: "x-runner-version"]), ["1"])
                XCTAssertTrue(Array(reply.metadata[stringValues: "authorization"]).isEmpty)
                return try reply.message
            }
            XCTAssertEqual(snapshot, try Automation_Runner_V1_Screen(jsonUTF8Bytes: example("response")))
            stub.foreground = false
            do {
                _ = try await client.snapshot(.init(), metadata: headers("example-2"))
                XCTFail("Accepted background snapshot")
            } catch let error as RPCError {
                let expected = try XCTUnwrap(JSONSerialization.jsonObject(with: example("error")) as? [String: Any])
                XCTAssertEqual(error.code, .failedPrecondition)
                for (key, value) in try XCTUnwrap(expected["metadata"] as? [String: String]) {
                    XCTAssertEqual(Array(error.metadata[stringValues: key]), [value])
                }
            }
        }
    }

    @MainActor
    func testRejectBeforeDispatch() async throws {
        let stub = Stub()
        try await withRunner(stub) { client in
            for x in [390.0, -1, .nan, .infinity] {
                try await rejected("INVALID_REQUEST") {
                    try await client.press(.with { $0.x = x; $0.y = 1; $0.settle = true }, metadata: headers())
                }
            }
            try await rejected("INVALID_REQUEST") {
                try await client.press(.with { $0.x = 0; $0.y = 0 }, metadata: headers())
            }
            for (dx, ms): (Double, UInt64) in [(-2, 50), (0, 50), (2, 0), (2, 60001)] {
                try await rejected("INVALID_REQUEST") {
                    try await client.pan(.with {
                        $0.x = 1; $0.y = 1; $0.dx = dx; $0.dy = 0; $0.durationMs = ms
                    }, metadata: headers())
                }
            }
            try await rejected("INVALID_REQUEST") { try await client.close(.init(), metadata: headers()) }
            for ref in ["e", "e0", "e01", "e1\n", "e١"] {
                try await rejected("INVALID_REQUEST") {
                    try await client.clear(.with { $0.ref = ref; $0.expected = "draft" }, metadata: headers())
                }
            }
            try await rejected("STALE_REF") {
                try await client.clear(.with { $0.ref = "e1"; $0.expected = "draft" }, metadata: headers())
            }
        }
        XCTAssertTrue(stub.actions.isEmpty)
    }

    @MainActor
    func testLifecycleAndGestures() async throws {
        let stub = Stub()
        stub.foreground = false
        try await withRunner(stub) { client in
            let ping = try await client.ping(.init(), metadata: headers())
            XCTAssertTrue(ping.ready)
            try await rejected("NOT_FOREGROUND") { try await client.screenshot(.init(), metadata: headers()) }
            XCTAssertTrue(stub.actions.isEmpty)
            _ = try await client.open(.init(), metadata: headers())
            let image = try await client.screenshot(.init(), metadata: headers())
            XCTAssertEqual(image.png, stub.image)
            XCTAssertEqual(image.viewport, stub.frame.message)
            _ = try await client.press(.with { $0.x = 0; $0.y = 20; $0.settle = false }, metadata: headers())
            _ = try await client.pan(.with {
                $0.x = 5; $0.y = 300; $0.dx = 1; $0.dy = -100; $0.durationMs = 450
            }, metadata: headers())
            _ = try await client.snapshot(.init(), metadata: headers())
            let clear = Automation_Runner_V1_ClearRequest.with { $0.ref = "e1"; $0.expected = "draft" }
            _ = try await client.clear(clear, metadata: headers())
            try await rejected("STALE_REF") { try await client.clear(clear, metadata: headers()) }
            _ = try await client.close(.with { $0.keepOpen = false }, metadata: headers())
        }
        XCTAssertEqual(stub.actions, ["open", "screenshot", "press 0.0 20.0 false",
                                      "pan 5.0 300.0 6.0 200.0 450", "snapshot", "clear e1 draft", "stop"])
    }

    @MainActor
    func testNoRetryOrDiagnosticLeakOnUncertainty() async throws {
        let stub = Stub()
        stub.failTap = true
        try await withRunner(stub) { client in
            for code in ["UNKNOWN", "DUPLICATE_ID"] {
                try await rejected(code, uncertain: true) {
                    try await client.press(.with { $0.x = 5; $0.y = 4; $0.settle = false }, metadata: headers("same"))
                }
            }
            XCTAssertEqual(stub.actions.count, 1)
            stub.image = Data(repeating: 1, count: maxResponse)
            try await rejected("TOO_LARGE", uncertain: true) {
                try await client.screenshot(.init(), metadata: headers())
            }
        }
    }
}
