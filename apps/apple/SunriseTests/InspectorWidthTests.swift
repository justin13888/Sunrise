#if os(macOS)
import SwiftUI
import Testing

@testable import Sunrise

/// The task inspector at its narrowest: every pane fits the column, with no
/// control wider than it or cut at an edge (#1547).
@MainActor
struct InspectorWidthTests {
    @Test(arguments: TaskEditorPane.allCases)
    func everyPaneFitsTheNarrowestColumn(_ pane: TaskEditorPane) async throws {
        let vault = try await TestVault()
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(TaskDraftIn(
            title: "Renew the passport before the trip in August", body: nil, streamId: nil, contexts: [],
            priority: nil, energy: nil, estimatedDurationS: nil, scheduledAt: nil, dueAt: nil,
            schedulingConstraints: [], assignee: nil, reminderLeadS: nil
        ))
        var task = try #require(list.tasks.first)
        task.targetAt = .allDay(date: "2026-06-06")
        task.dueAt = .allDay(date: "2026-06-08")
        task.schedulingConstraints = [Constraint(
            timeOfDay: nil, daysOfWeek: [.mo], dateRange: nil, severity: .hard, atPlace: []
        )]

        let width: CGFloat = 260
        let taken = Taken()
        let editor = TaskEditorView(
            task: task, bridge: vault.bridge, presentation: .inspector, pane: pane,
            apply: { _, _ in true }, delete: {}
        )
        .onGeometryChange(for: Double.self) {
            Double($0.size.width)
        } action: { taken.width = $0 }
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: width, height: 1400),
            styleMask: [.titled], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        let host = NSHostingView(rootView: editor)
        host.sizingOptions = []
        window.contentView = host
        window.orderFront(nil)
        try await Task.sleep(for: .milliseconds(400))
        host.layoutSubtreeIfNeeded()

        #expect(taken.width > 0 && taken.width <= width, "\(pane) takes \(taken.width)")
        for (name, frame) in Self.controls(in: host, of: host) {
            #expect(frame.minX >= 0 && frame.maxX <= width, "\(pane): \(name) at \(frame)")
        }
        window.close()
        await vault.bridge.shutdown()
    }

    /// The width the editor was laid out at.
    private final class Taken {
        var width = 0.0
    }

    private static func controls(in view: NSView, of host: NSView) -> [(String, CGRect)] {
        let within = view.subviews.flatMap { controls(in: $0, of: host) }
        guard view is NSControl, !(view is NSScroller) else { return within }
        return [("\(type(of: view))", view.convert(view.bounds, to: host))] + within
    }
}
#endif
