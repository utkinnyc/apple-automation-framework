import CoreGraphics
import Foundation
import RunnerCore
import SwiftProtobuf

@main
@MainActor
final class FixtureTarget: Target {
    static func main() async {
        do {
            guard CommandLine.arguments.count == 2 else { throw Failure("USAGE", "Expected a fixture") }
            let settings = try Settings(environment: ProcessInfo.processInfo.environment)
            let fixture = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
            try await serve(try FixtureTarget(fixture), settings: settings)
        } catch {
            FileHandle.standardError.write(Data("Cannot start AutomationRunnerFake. Check fixture and settings.\n".utf8))
            exit(1)
        }
    }

    let bundle: String
    let frame: CGRect
    private var screen: Automation_Runner_V1_Screen
    private(set) var foreground = true

    init(_ fixture: Data) throws {
        var options = JSONDecodingOptions()
        options.ignoreUnknownFields = true
        screen = try Automation_Runner_V1_Screen(jsonUTF8Bytes: fixture, options: options)
        bundle = screen.appBundleID
        let size = screen.viewport
        guard !bundle.isEmpty, size.width > 0, size.height > 0, screen.hasKeyboard else {
            throw Failure("FIXTURE", "Invalid fixture")
        }
        frame = CGRect(x: 0, y: 0, width: size.width, height: size.height)
    }

    func open() { foreground = true }
    func snapshot() -> Automation_Runner_V1_Screen { screen }
    func screenshot() -> (png: Data, size: CGSize) {
        // Synthetic 1x1 PNG.
        let png = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")!
        return (png, frame.size)
    }
    func press(_ point: CGPoint, settle: Bool) {}
    func pan(from: CGPoint, to: CGPoint, milliseconds: Int) {}
    func clear(ref: String, expected: String) throws {
        let matches = screen.nodes.indices.filter { screen.nodes[$0].ref == ref }
        guard matches.count == 1, let i = matches.first,
              screen.nodes[i].editable, screen.nodes[i].enabled,
              screen.nodes[i].value.utf8.elementsEqual(expected.utf8)
        else { throw Failure.stale }
        screen.nodes[i].value = ""
    }
    func terminate() { foreground = false }
}
