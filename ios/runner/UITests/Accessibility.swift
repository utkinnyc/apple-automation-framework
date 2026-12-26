import RunnerCore
import XCTest

extension Element {
    @MainActor
    init(_ snapshot: XCUIElementSnapshot) {
        let raw = snapshot.value
        self.init(
            type: Self.name(snapshot.elementType), frame: snapshot.frame,
            label: snapshot.label, identifier: snapshot.identifier,
            value: raw as? String ?? (raw as? NSNumber)?.stringValue,
            placeholder: snapshot.placeholderValue, enabled: snapshot.isEnabled,
            selected: snapshot.isSelected, focused: snapshot.hasFocus,
            children: snapshot.children.map(Element.init)
        )
    }

    var containsKeyboard: Bool {
        type == "Keyboard" || children.contains(where: \.containsKeyboard)
    }

    // XCTest exposes an integer element type, not its accessibility name.
    private static func name(_ type: XCUIElement.ElementType) -> String {
        let index = Int(type.rawValue)
        return names.indices.contains(index) ? names[index] : "Other"
    }

    private static let names = [
        "Any", "Other", "Application", "Group", "Window", "Sheet",
        "Drawer", "Alert", "Dialog", "Button", "RadioButton", "RadioGroup",
        "CheckBox", "DisclosureTriangle", "PopUpButton", "ComboBox", "MenuButton", "ToolbarButton",
        "Popover", "Keyboard", "Key", "NavigationBar", "TabBar", "TabGroup",
        "Toolbar", "StatusBar", "Table", "TableRow", "TableColumn", "Outline",
        "OutlineRow", "Browser", "CollectionView", "Slider", "PageIndicator", "ProgressIndicator",
        "ActivityIndicator", "SegmentedControl", "Picker", "PickerWheel", "Switch", "Toggle",
        "Link", "Image", "Icon", "SearchField", "ScrollView", "ScrollBar",
        "StaticText", "TextField", "SecureTextField", "DatePicker", "TextView", "Menu",
        "MenuItem", "MenuBar", "MenuBarItem", "Map", "WebView", "IncrementArrow",
        "DecrementArrow", "Timeline", "RatingIndicator", "ValueIndicator", "SplitGroup", "Splitter",
        "RelevanceIndicator", "ColorWell", "HelpTag", "Matte", "DockItem", "Ruler",
        "RulerMarker", "Grid", "LevelIndicator", "Cell", "LayoutArea", "LayoutItem",
        "Handle", "Stepper", "Tab", "TouchBar", "StatusItem",
    ]
}
