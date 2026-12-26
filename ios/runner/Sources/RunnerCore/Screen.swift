import CoreGraphics
import Foundation

extension CGRect {
    var message: Automation_Runner_V1_Rect {
        .with {
            $0.x = origin.x
            $0.y = origin.y
            $0.width = width
            $0.height = height
        }
    }
}

public struct Element {
    public var type: String
    public var frame: CGRect
    var label: String
    var identifier: String
    public var value: String?
    public internal(set) var placeholder: String?
    var enabled: Bool
    var selected: Bool
    public var focused: Bool
    public var children: [Element]

    public init(type: String, frame: CGRect, label: String = "", identifier: String = "",
                value: String? = nil, placeholder: String? = nil, enabled: Bool = true,
                selected: Bool = false, focused: Bool = false, children: [Element] = []) {
        self.type = type
        self.frame = frame
        self.label = label
        self.identifier = identifier
        self.value = value
        self.placeholder = placeholder
        self.enabled = enabled
        self.selected = selected
        self.focused = focused
        self.children = children
    }

    var editable: Bool { ["TextView", "TextField", "SearchField"].contains(type) }

    public func sameField(as other: Element) -> Bool {
        editable && other.type == type && other.identifier == identifier &&
            other.label == label && other.frame == frame && other.placeholder == placeholder
    }

    var draft: String? {
        guard editable, enabled, !frame.isEmpty, let value, !value.isEmpty, value != placeholder else { return nil }
        return value
    }

    public func matches(_ expected: String) -> Bool {
        draft?.utf8.elementsEqual(expected.utf8) == true
    }

    public func stillMatches(_ current: Element, expected: String) -> Bool {
        sameField(as: current) && focused == current.focused && current.matches(expected)
    }

    // Nested scroll views have their own indicators. Only use direct children.
    static let scrollTypes: Set<String> = ["Table", "CollectionView", "ScrollView"]
    var isScrollable: Bool { Self.scrollTypes.contains(type) }

    var scrollReasons: [String]? {
        guard isScrollable else { return nil }
        let bars = children.filter { $0.label.hasPrefix("Vertical scroll bar") }
        if bars.count == 1, let bar = bars.first, !bar.label.hasSuffix(", 1 page"),
           let text = bar.value, text.hasSuffix("%"),
           let percent = Double(text.dropLast()), (0...100).contains(percent) {
            var reasons = [String]()
            if percent > 0 { reasons.append("scroll-hidden-above") }
            if percent < 100 { reasons.append("scroll-hidden-below") }
            return reasons
        }
        let cells = children.filter { $0.type == "Cell" && !$0.frame.isEmpty }
        if cells.contains(where: { $0.frame.minY < frame.minY }),
           cells.contains(where: { $0.frame.maxY > frame.maxY }) {
            return ["scroll-hidden-above", "scroll-hidden-below"]
        }
        return nil
    }
}

public struct Screen {
    private typealias Ancestor = (type: String, identifier: String, index: Int)
    private typealias Field = (element: Element, path: [Ancestor])
    private var fields = [String: Field]()
    private var snapshot = Automation_Runner_V1_Screen()
    private let frame: CGRect
    private var scrollContainers = 0

    public init(root: Element, nextRef: inout Int) {
        frame = root.frame
        snapshot.viewport.width = frame.width
        snapshot.viewport.height = frame.height
        snapshot.keyboard.kind = "absent"
        append(root, path: [], nextRef: &nextRef)
    }

    private mutating func append(_ element: Element, path: [Ancestor], nextRef: inout Int) {
        let ref = "e\(nextRef)"
        nextRef += 1
        var node = Automation_Runner_V1_Node()
        node.ref = ref
        node.type = element.type
        node.depth = UInt32(path.count)
        node.rect = element.frame.message
        node.label = element.label
        node.identifier = element.identifier
        node.enabled = element.enabled
        node.selected = element.selected
        node.focused = element.focused
        node.editable = element.editable
        if element.type != "SecureTextField", let value = element.value { node.value = value }
        snapshot.nodes.append(node)
        if element.draft != nil { fields[ref] = Field(element: element, path: path) }
        if element.type == "Keyboard", frame.intersects(element.frame) {
            snapshot.keyboard.kind = "visible"
            snapshot.keyboard.frame = element.frame.message
        }
        if element.isScrollable, !path.contains(where: { Element.scrollTypes.contains($0.type) }) {
            scrollContainers += 1
            if scrollContainers == 1, let reasons = element.scrollReasons {
                snapshot.visibility.reasons = reasons
            } else {
                snapshot.clearVisibility()
            }
        }
        for (index, child) in element.children.enumerated() {
            let parent = Ancestor(type: element.type, identifier: element.identifier, index: index)
            append(child, path: path + [parent], nextRef: &nextRef)
        }
    }

    public func message(bundle: String) -> Automation_Runner_V1_Screen {
        var message = snapshot
        message.appBundleID = bundle
        return message
    }

    public var drafts: [String: Element] {
        fields.mapValues(\.element)
    }

    public func verify(ref: String, expected: String, live: Element) throws -> Element {
        guard let field = fields[ref], field.element.matches(expected) else { throw Failure.stale }
        var current = live
        for parent in field.path {
            guard current.type == parent.type, current.identifier == parent.identifier,
                  current.children.indices.contains(parent.index) else { throw Failure.stale }
            current = current.children[parent.index]
        }
        guard field.element.stillMatches(current, expected: expected) else { throw Failure.stale }
        return current
    }
}
