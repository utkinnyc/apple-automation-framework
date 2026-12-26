import RunnerCore
import XCTest

final class AutomationRunnerUITests: XCTestCase {
    @MainActor
    func testServe() async throws {
        continueAfterFailure = false
        let environment = ProcessInfo.processInfo.environment
        let settings = try Settings(environment: environment)
        guard let bundle = environment["IOS_APP_BUNDLE"],
              bundle.range(of: #"^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+\z"#, options: .regularExpression) != nil
        else { throw Failure("CONFIG", "Missing or invalid app bundle") }
        try await serve(Application(bundle: bundle), settings: settings)
    }
}

@MainActor
private final class Application: Target {
    let bundle: String
    private let app: XCUIApplication
    private var lastSnapshot: (screen: Screen, inputs: [String: XCUIElement])?
    private var nextRef = 1

    init(bundle: String) {
        self.bundle = bundle
        app = XCUIApplication(bundleIdentifier: bundle)
    }

    var foreground: Bool { app.state == .runningForeground }
    var frame: CGRect { app.frame }

    func open() {
        app.activate()
    }

    func terminate() throws {
        if app.state != .notRunning { app.terminate() }
        guard app.state == .notRunning else { throw Failure.unknown }
    }

    func snapshot() throws -> Automation_Runner_V1_Screen {
        lastSnapshot = nil
        var root = try Element(app.snapshot())
        guard !root.frame.isEmpty else { throw Failure.unknown }
        // Some keyboards appear in a separate accessibility window.
        if !root.containsKeyboard, app.keyboards.firstMatch.exists {
            root.children.append(try Element(app.keyboards.firstMatch.snapshot()))
        }
        let screen = Screen(root: root, nextRef: &nextRef)
        // Bind now, so a replacement field at the same index cannot inherit this ref.
        lastSnapshot = (screen, screen.drafts.compactMapValues(boundInput(for:)))
        return screen.message(bundle: bundle)
    }

    func screenshot() -> (png: Data, size: CGSize) {
        let capture = XCUIScreen.main.screenshot()
        return (capture.pngRepresentation, capture.image.size)
    }

    private func coordinate(_ point: CGPoint) throws -> XCUICoordinate {
        let origin = app.coordinate(withNormalizedOffset: .zero)
        let base = origin.screenPoint
        let result = origin.withOffset(CGVector(dx: point.x - base.x, dy: point.y - base.y))
        let resolved = result.screenPoint
        guard app.frame.contains(point), abs(resolved.x - point.x) < 0.01,
              abs(resolved.y - point.y) < 0.01, foreground else { throw Failure.invalid }
        return result
    }

    func press(_ point: CGPoint, settle: Bool) throws {
        try coordinate(point).tap()
        if settle { Thread.sleep(forTimeInterval: 0.2) }
    }

    func pan(from start: CGPoint, to end: CGPoint, milliseconds: Int) throws {
        let speed = hypot(end.x - start.x, end.y - start.y) * 1000 / CGFloat(milliseconds)
        let from = try coordinate(start)
        let to = try coordinate(end)
        from.press(forDuration: 0.05, thenDragTo: to, withVelocity: XCUIGestureVelocity(rawValue: speed),
                   thenHoldForDuration: 0)
    }

    private static let inputTypes: [String: XCUIElement.ElementType] = [
        "TextView": .textView, "TextField": .textField, "SearchField": .searchField,
    ]

    private func boundInput(for field: Element) -> XCUIElement? {
        guard let type = Self.inputTypes[field.type] else { return nil }
        let matches = app.descendants(matching: type).allElementsBoundByAccessibilityElement.filter {
            guard let candidate = try? Element($0.snapshot()) else { return false }
            return field.sameField(as: candidate) && field.value == candidate.value
        }
        return matches.count == 1 ? matches.first : nil
    }

    func clear(ref: String, expected: String) throws {
        defer { lastSnapshot = nil }
        guard let lastSnapshot, let element = lastSnapshot.inputs[ref], element.exists else { throw Failure.stale }
        let field = try lastSnapshot.screen.verify(ref: ref, expected: expected, live: Element(app.snapshot()))
        guard element.isHittable else { throw Failure.stale }
        let current = try Element(element.snapshot())
        guard field.stillMatches(current, expected: expected), foreground else { throw Failure.stale }
        // XCTest requires keyboard focus on this element. Never tap to acquire it or send global keys.
        element.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: expected.count))
        guard foreground, let after = try? Element(element.snapshot()), field.sameField(as: after),
              after.value == "" || after.value == after.placeholder else { throw Failure.unknown }
    }
}
