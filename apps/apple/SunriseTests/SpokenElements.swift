import SwiftUI

@testable import Sunrise

/// The accessibility tree of this process's own windows, read as VoiceOver
/// reads it: what a hosted view says, where nothing else tells what it drew.
@MainActor
enum SpokenElements {
    #if os(macOS)
    typealias Element = AXUIElement

    static func attribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
        var value: AnyObject?
        AXUIElementCopyAttributeValue(element, name as CFString, &value)
        return value
    }

    static var windows: [AXUIElement] {
        OwnWindows.elements
    }

    static func children(of element: AXUIElement) -> [AXUIElement] {
        attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? []
    }

    private static func words(of element: AXUIElement) -> [String] {
        [kAXValueAttribute, kAXTitleAttribute, kAXDescriptionAttribute]
            .compactMap { attribute(element, $0) as? String }
    }
    #else
    typealias Element = NSObject

    /// SwiftUI builds the elements VoiceOver reads only while something asks
    /// for them. This is the switch XCUITest turns on; a hosted test has no
    /// public one.
    static let areBuilt: Bool = {
        guard let library = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW),
              let symbol = dlsym(library, "_AXSSetAutomationEnabled")
        else { return false }
        typealias Switch = @convention(c) (Int32) -> Void
        unsafeBitCast(symbol, to: Switch.self)(1)
        return true
    }()

    static var windows: [NSObject] {
        guard areBuilt else { return [] }
        return UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap(\.windows)
    }

    static func children(of element: NSObject) -> [NSObject] {
        let count = element.accessibilityElementCount()
        let listed = count == NSNotFound
            ? [] : (0 ..< count).compactMap { element.accessibilityElement(at: $0) }
        return listed.compactMap { $0 as? NSObject } + ((element as? UIView)?.subviews ?? [])
    }

    private static func words(of element: NSObject) -> [String] {
        [element.accessibilityLabel, element.accessibilityValue].compactMap { $0 }
    }
    #endif

    /// The first element under `root`, or `root`, that matches.
    static func first(in root: Element, where matches: (Element) -> Bool) -> Element? {
        if matches(root) { return root }
        for child in children(of: root) {
            if let found = first(in: child, where: matches) { return found }
        }
        return nil
    }

    /// Whether anything on screen says `text`, alone or among other words.
    static func say(_ text: String) -> Bool {
        windows.contains { window in
            first(in: window) { words(of: $0).contains { $0.contains(text) } } != nil
        }
    }
}
