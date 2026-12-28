#if os(macOS)
import SwiftUI
import Testing
import UniformTypeIdentifiers

@testable import Sunrise

/// ⌘V from the menu's `paste:` to the attachment, through the pane as it is
/// drawn. The user's clipboard is neither read nor written: a pasteboard of
/// the test's own stands in for the general one while the command is sent.
@MainActor
struct AttachmentPasteTests {
    private static let png = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] + "not a picture".utf8)

    /// Says it is the key window, which SwiftUI asks of the window it takes a
    /// command in, without taking the keyboard from the app in front.
    private final class KeyWindow: NSWindow {
        override var isKeyWindow: Bool { true }
    }

    private func window(_ model: AttachmentsModel) async throws -> NSWindow {
        let window = KeyWindow(
            contentRect: CGRect(x: 100, y: 100, width: 500, height: 500),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(
            rootView: AttachmentsView(model: model).environment(\.appearsActive, true)
        )
        window.orderFrontRegardless()
        window.becomeKey()
        try await settle()
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            window.sendEvent(try #require(NSEvent.mouseEvent(
                with: type, location: CGPoint(x: 250, y: 300), modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber, context: nil,
                eventNumber: 0, clickCount: 1, pressure: 1
            )))
        }
        try await settle()
        return window
    }

    private func settle() async throws {
        try await _Concurrency.Task.sleep(for: .milliseconds(500))
    }

    /// Choose Edit → Paste with `board` as the clipboard, and return whether
    /// the item was enabled.
    private func paste(_ board: NSPasteboard, in window: NSWindow) throws -> Bool {
        let general = try #require(
            class_getClassMethod(NSPasteboard.self, NSSelectorFromString("generalPasteboard"))
        )
        let own = try #require(
            class_getClassMethod(NSPasteboard.self, #selector(NSPasteboard.boardUnderTest))
        )
        // No `await` until they are back, so no other test sees this.
        NSPasteboard.underTest = board
        method_exchangeImplementations(general, own)
        defer {
            method_exchangeImplementations(general, own)
            NSPasteboard.underTest = nil
        }
        try #require(NSPasteboard.general.name == board.name)

        let action = #selector(NSText.paste(_:))
        var responder = window.firstResponder
        while let next = responder, !next.responds(to: action) { responder = next.nextResponder }
        let target = try #require(responder, "something in the pane takes a paste")
        let item = NSMenuItem(title: "Paste", action: action, keyEquivalent: "v")
        let isEnabled = (target as? any NSUserInterfaceValidations)?.validateUserInterfaceItem(item)
            ?? (target as? any NSMenuItemValidation)?.validateMenuItem(item)
        guard isEnabled == true else { return false }
        return NSApp.sendAction(action, to: target, from: item)
    }

    @Test
    func pasteReachesTheFocusedPaneMoreThanOnceAndNeverWithText() async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(try await vault.bridge.previewCapture(
            "File the tax return", timeZone: Fixture.zone
        ).draft)
        let task = try #require(list.tasks.first).id
        let model = AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)
        let window = try await window(model)
        let board = NSPasteboard.withUniqueName()
        defer {
            window.orderOut(nil)
            board.releaseGlobally()
        }

        board.clearContents()
        board.setString("Call the bank", forType: .string)
        #expect(try !paste(board, in: window), "Paste is disabled for text")

        // Twice: the first file replaces the message that was clicked, and the
        // focus must not go with it.
        for count in 1...2 {
            board.clearContents()
            board.setData(Self.png, forType: .png)
            #expect(try paste(board, in: window))
            for _ in 0..<20 where model.rows.count < count || model.isBusy { try await settle() }
            try #require(model.rows.count == count)
        }
        #expect(model.rows.allSatisfy { $0.item.mimeType == "image/png" })
        #expect(model.attachReport?.text == nil)
        await vault.bridge.shutdown()
    }
}

extension NSPasteboard {
    fileprivate nonisolated(unsafe) static var underTest: NSPasteboard?

    /// Stands in for `generalPasteboard`, only while `underTest` is set.
    @objc fileprivate dynamic class func boardUnderTest() -> NSPasteboard {
        underTest ?? NSPasteboard(name: .init("net.justinchung.sunrise.dev.tests"))
    }
}
#endif
