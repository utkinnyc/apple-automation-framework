import CoreGraphics
import XCTest
@testable import RunnerCore

final class ScreenTests: XCTestCase {
    let bounds = CGRect(x: 0, y: 0, width: 390, height: 844)

    func testDepthFirstAndKeyboard() throws {
        let keyboard = CGRect(x: 0, y: 540, width: 390, height: 304)
        let cell = Element(type: "Cell", frame: bounds, label: "Notes", identifier: "note_0",
                           children: [Element(type: "Button", frame: bounds, label: "Save")])
        let table = Element(type: "Table", frame: bounds,
                            children: [cell])
        let key = Element(type: "Key", frame: CGRect(x: 10, y: 550, width: 20, height: 30), label: "q")
        let root = Element(type: "Application", frame: bounds, children: [
            table, Element(type: "Keyboard", frame: keyboard, children: [key]), Element(type: "Alert", frame: bounds),
        ])
        var ref = 1
        let message = Screen(root: root, nextRef: &ref).message(bundle: "com.example")
        XCTAssertEqual(message.nodes.map(\.type),
                       ["Application", "Table", "Cell", "Button", "Keyboard", "Key", "Alert"])
        XCTAssertEqual(message.nodes.map(\.depth), [0, 1, 2, 3, 1, 2, 1])
        XCTAssertEqual(message.nodes[2].ref, "e3")
        XCTAssertEqual(message.keyboard.kind, "visible")
        XCTAssertEqual(message.keyboard.frame, keyboard.message)
        XCTAssertFalse(message.hasVisibility)
        XCTAssertTrue(message.nodes[0].hasFocused)
        XCTAssertFalse(message.nodes[0].hasHittable)
    }

    func testScrollEvidenceIsScopedToOneContainer() {
        var bar = Element(type: "Other", frame: bounds, label: "Vertical scroll bar, 3 pages", value: "50%")
        var table = Element(type: "Table", frame: bounds,
                            children: [Element(type: "CollectionView", frame: bounds, children: [bar])])
        XCTAssertNil(table.scrollReasons)
        table.children = [bar]
        XCTAssertEqual(table.scrollReasons, ["scroll-hidden-above", "scroll-hidden-below"])
        var ref = 1
        let message = Screen(root: table, nextRef: &ref).message(bundle: "com.example")
        XCTAssertEqual(message.visibility.reasons, table.scrollReasons)
        XCTAssertEqual(message.keyboard.kind, "absent")
        XCTAssertFalse(message.keyboard.hasFrame)
        bar.value = "0%"
        table.children = [bar]
        XCTAssertEqual(table.scrollReasons, ["scroll-hidden-below"])
        table.children[0].value = "100%"
        XCTAssertEqual(table.scrollReasons, ["scroll-hidden-above"])
        let split = Element(type: "Window", frame: bounds, children: [table, table])
        XCTAssertFalse(Screen(root: split, nextRef: &ref).message(bundle: "com.example").hasVisibility)
    }

    func testStaleOrChangedFieldCannotClear() throws {
        let field = Element(type: "TextView", frame: bounds, label: "Edit note", value: "café")
        var root = Element(type: "Application", frame: bounds, children: [
            field,
            Element(type: "TextView", frame: bounds, value: ""),
            Element(type: "TextField", frame: bounds, value: "Placeholder", placeholder: "Placeholder"),
            Element(type: "TextField", frame: bounds, value: "Disabled", enabled: false),
        ])
        var ref = 1
        let screen = Screen(root: root, nextRef: &ref)
        XCTAssertEqual(Array(screen.drafts.keys), ["e2"])
        XCTAssertNoThrow(try screen.verify(ref: "e2", expected: "café", live: root))
        XCTAssertThrowsError(try screen.verify(ref: "e2", expected: "cafe\u{301}", live: root))
        XCTAssertThrowsError(try Screen(root: root, nextRef: &ref).verify(ref: "e2", expected: "café", live: root))
        for change: (inout Element) -> Void in [
            { $0.value = "edit" }, { $0.enabled = false }, { $0.frame.origin.x += 1 },
            { $0.identifier = "other" }, { $0.label = "other" }, { $0.type = "Other" },
            { $0.placeholder = "café" }, { $0.focused = true },
        ] {
            root.children = [field]
            change(&root.children[0])
            XCTAssertThrowsError(try screen.verify(ref: "e2", expected: "café", live: root))
        }
        root.children = [field]
        root.identifier = "other-container"
        XCTAssertThrowsError(try screen.verify(ref: "e2", expected: "café", live: root))
        root.identifier = ""
        root.children = []
        XCTAssertThrowsError(try screen.verify(ref: "e2", expected: "café", live: root))
    }
}
