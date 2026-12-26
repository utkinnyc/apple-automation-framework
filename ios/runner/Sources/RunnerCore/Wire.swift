import CoreGraphics
import Foundation
import GRPCCore
import SwiftProtobuf

public enum ObservationMode: String, Sendable {
    case accessibility, screenshot
}

public struct Settings: Sendable {
    public let mode: ObservationMode
    private let authorization: [UInt8]
    public let port: UInt16

    public init(environment: [String: String]) throws {
        let bytes = Array((environment["IOS_RUNNER_TOKEN"] ?? "").utf8)
        let decimal = environment["IOS_RUNNER_PORT"] ?? "8765"
        guard let mode = ObservationMode(rawValue: environment["IOS_OBSERVATION_MODE"] ?? "accessibility"),
              bytes.count == 64, bytes.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
              decimal.utf8.allSatisfy({ (48...57).contains($0) }),
              let port = UInt16(decimal), port > 0 else {
            throw Failure("CONFIG", "Invalid runner settings")
        }
        self.mode = mode
        self.port = port
        authorization = Array("Bearer ".utf8) + bytes
    }

    func authenticates(_ candidate: String) -> Bool {
        guard candidate.utf8.count == authorization.count else { return false }
        return zip(authorization, candidate.utf8).reduce(UInt8(0)) { $0 | ($1.0 ^ $1.1) } == 0
    }
}

public struct Failure: Error {
    let code: String
    let message: String
    let uncertain: Bool

    public init(_ code: String, _ message: String, uncertain: Bool = false) {
        self.code = code
        self.message = message
        self.uncertain = uncertain
    }

    public static let invalid = Failure("INVALID_REQUEST", "Invalid request")
    public static let stale = Failure("STALE_REF", "Cannot verify editable field and draft")
    public static let background = Failure("NOT_FOREGROUND", "Target is not in foreground")
    public static let unknown = Failure("UNKNOWN", "Could not verify operation", uncertain: true)
}

@MainActor
public protocol Target: AnyObject {
    var bundle: String { get }
    var foreground: Bool { get }
    var frame: CGRect { get }
    func open() throws
    func snapshot() throws -> Automation_Runner_V1_Screen
    func screenshot() throws -> (png: Data, size: CGSize)
    func press(_ point: CGPoint, settle: Bool) throws
    func pan(from: CGPoint, to: CGPoint, milliseconds: Int) throws
    func clear(ref: String, expected: String) throws
    func terminate() throws
}

private extension Metadata {
    func single(_ key: String) -> String? {
        var values = self[stringValues: key].makeIterator()
        guard let value = values.next(), values.next() == nil else { return nil }
        return value
    }
}

// Validate and dispatch synchronously on the main actor. No other RPC may interleave
// between a foreground check and the corresponding XCTest action.
@MainActor
final class Session: Automation_Runner_V1_Runner.ServiceProtocol {
    private let target: Target
    private let settings: Settings
    private var seen = Set<String>()
    private var hasSnapshot = false
    private var finished = false
    var shutdown: () -> Void = {}

    init(_ target: Target, settings: Settings) {
        self.target = target
        self.settings = settings
    }

    private func handle<Reply: SwiftProtobuf.Message>(
        _ headers: Metadata, _ operation: () throws -> Reply
    ) throws -> ServerResponse<Reply> {
        var response = Metadata()
        do {
            guard let id = headers.single("x-request-id"), id.unicodeScalars.allSatisfy(\.isASCII),
                  id.wholeMatch(of: /[A-Za-z0-9_.-]{1,128}/) != nil
            else { throw Failure.invalid }
            response.addString(id, forKey: "x-request-id")
            guard headers.single("x-runner-version") == "1" else {
                throw Failure("VERSION", "Unsupported version")
            }
            response.addString("1", forKey: "x-runner-version")
            guard let auth = headers.single("authorization"), settings.authenticates(auth) else {
                throw Failure("UNAUTHORIZED", "Authentication failed")
            }
            guard seen.insert(id).inserted else {
                throw Failure("DUPLICATE_ID", "Request already received", uncertain: true)
            }
            guard !finished, !Task.isCancelled else { throw Failure.invalid }
            let message = try operation()
            // The transport caps requests only. Count Protobuf framing fields as well as raw PNG bytes.
            guard try message.serializedData().count <= maxResponse else {
                throw Failure("TOO_LARGE", "Reply too large", uncertain: true)
            }
            return ServerResponse(message: message, metadata: response)
        } catch {
            let failure = error as? Failure ?? .unknown
            response.addString(failure.code, forKey: "x-runner-code")
            response.addString(failure.uncertain ? "unknown" : "no", forKey: "x-dispatched")
            throw RPCError(code: failure.uncertain ? .unknown : .failedPrecondition,
                           message: failure.message, metadata: response)
        }
    }

    private func requireAccessibility() throws {
        guard settings.mode == .accessibility else {
            throw Failure("OBSERVATION_MODE", "Accessibility operations are disabled in screenshot mode")
        }
    }

    private func requireForeground() throws {
        guard target.foreground else {
            hasSnapshot = false
            throw Failure.background
        }
    }

    private func beginGesture(at start: CGPoint, to end: CGPoint? = nil) throws {
        try requireForeground()
        func valid(_ point: CGPoint) -> Bool {
            point.x.isFinite && point.y.isFinite && target.frame.contains(point)
        }
        guard start != end, valid(start), end.map(valid) ?? true else { throw Failure.invalid }
        hasSnapshot = false
    }

    func ping(request: ServerRequest<Automation_Runner_V1_Empty>, context: ServerContext) async throws
        -> ServerResponse<Automation_Runner_V1_Readiness> {
        try handle(request.metadata) { .with { $0.ready = true } }
    }

    func open(request: ServerRequest<Automation_Runner_V1_Empty>, context: ServerContext) async throws
        -> ServerResponse<Automation_Runner_V1_Application> {
        try handle(request.metadata) {
            hasSnapshot = false
            try target.open()
            guard target.foreground else { throw Failure.unknown }
            return .with { $0.appBundleID = target.bundle }
        }
    }

    func snapshot(request: ServerRequest<Automation_Runner_V1_Empty>, context: ServerContext) async throws
        -> ServerResponse<Automation_Runner_V1_Screen> {
        let response: ServerResponse<Automation_Runner_V1_Screen> = try handle(request.metadata) {
            try requireAccessibility()
            try requireForeground()
            hasSnapshot = false
            let screen = try target.snapshot()
            guard target.foreground, screen.appBundleID == target.bundle,
                  Set(screen.nodes.map(\.ref)).count == screen.nodes.count,
                  screen.visibility.reasons.allSatisfy({ ["scroll-hidden-above", "scroll-hidden-below"].contains($0) })
            else { throw Failure.unknown }
            return screen
        }
        hasSnapshot = true
        return response
    }

    func screenshot(request: ServerRequest<Automation_Runner_V1_Empty>, context: ServerContext) async throws
        -> ServerResponse<Automation_Runner_V1_Image> {
        try handle(request.metadata) {
            try requireForeground()
            // Pixel-only observations use the captured image's size in points.
            // Do not resolve an XCUIElement to obtain the viewport in this mode.
            let appFrame = settings.mode == .accessibility ? target.frame : nil
            let (png, size) = try target.screenshot()
            let frame = appFrame ?? CGRect(origin: .zero, size: size)
            guard target.foreground, appFrame.map({ target.frame == $0 }) ?? true,
                  frame.width.isFinite, frame.height.isFinite, frame.width > 0, frame.height > 0,
                  !png.isEmpty else {
                hasSnapshot = false
                throw Failure.unknown
            }
            return .with {
                $0.png = png
                $0.viewport = frame.message
            }
        }
    }

    private func acknowledge<Input>(_ request: ServerRequest<Input>, _ action: (Input) throws -> Void)
        throws -> ServerResponse<Automation_Runner_V1_Acknowledgement> {
        try handle(request.metadata) {
            try action(request.message)
            return .with { $0.completed = true }
        }
    }

    func press(request: ServerRequest<Automation_Runner_V1_PressRequest>, context: ServerContext) async throws
        -> ServerResponse<Automation_Runner_V1_Acknowledgement> {
        try acknowledge(request) { body in
            guard body.hasX, body.hasY, body.hasSettle else { throw Failure.invalid }
            let point = CGPoint(x: body.x, y: body.y)
            try beginGesture(at: point)
            try target.press(point, settle: body.settle)
        }
    }

    func pan(request: ServerRequest<Automation_Runner_V1_PanRequest>, context: ServerContext) async throws
        -> ServerResponse<Automation_Runner_V1_Acknowledgement> {
        try acknowledge(request) { body in
            guard body.hasX, body.hasY, body.hasDx, body.hasDy,
                  (1...60000).contains(body.durationMs) else { throw Failure.invalid }
            let start = CGPoint(x: body.x, y: body.y)
            let end = CGPoint(x: body.x + body.dx, y: body.y + body.dy)
            try beginGesture(at: start, to: end)
            try target.pan(from: start, to: end, milliseconds: Int(body.durationMs))
        }
    }

    func clear(request: ServerRequest<Automation_Runner_V1_ClearRequest>, context: ServerContext) async throws
        -> ServerResponse<Automation_Runner_V1_Acknowledgement> {
        try acknowledge(request) { body in
            try requireAccessibility()
            guard !body.expected.isEmpty, body.ref.wholeMatch(of: /e[1-9][0-9]*/) != nil else {
                throw Failure.invalid
            }
            try requireForeground()
            guard hasSnapshot else { throw Failure.stale }
            hasSnapshot = false
            try target.clear(ref: body.ref, expected: body.expected)
        }
    }

    func close(request: ServerRequest<Automation_Runner_V1_CloseRequest>, context: ServerContext) async throws
        -> ServerResponse<Automation_Runner_V1_Acknowledgement> {
        try acknowledge(request) { body in
            guard body.hasKeepOpen else { throw Failure.invalid }
            finished = true
            defer { shutdown() }
            if !body.keepOpen { try target.terminate() }
        }
    }
}
