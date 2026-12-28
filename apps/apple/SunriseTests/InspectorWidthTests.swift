#if os(macOS)
import SwiftUI
import Testing

@testable import Sunrise

/// The task inspector at its narrowest and at the width it opens at: every
/// pane fits the column, with no control wider than it or cut at an edge
/// (#1547).
///
/// The task is one that uses everything a single device can give it, saved to
/// the vault: the editor reads its task again as it opens, so a field set on a
/// copy alone is gone before it is drawn. What an opened rule and a conflict
/// draw is laid out on its own.
@MainActor
struct InspectorWidthTests {
    @Test(arguments: TaskEditorPane.allCases, [260, 340] as [CGFloat])
    func everyPaneFitsTheColumn(_ pane: TaskEditorPane, _ width: CGFloat) async throws {
        let vault = try await TestVault()
        let task = try await fullTask(vault)
        // Enough to say the pane drew the task's content and not its empty
        // state: the pane picker, and the list or the form's rows below it.
        let controls: [TaskEditorPane: Int] = [.details: 15, .notes: 5, .attachments: 2, .activity: 2]
        let editor = TaskEditorView(
            task: task, bridge: vault.bridge, presentation: .inspector, pane: pane,
            apply: { _, _ in true }, delete: {}
        )
        try await expectFits(editor, width, "\(pane)", controls: controls[pane] ?? 0)
        await vault.bridge.shutdown()
    }

    /// A rule's controls show only once it is opened, so they are laid out
    /// open here, in the form the editor puts them in.
    @Test(arguments: [260, 340] as [CGFloat])
    func anOpenedRuleFitsTheColumn(_ width: CGFloat) async throws {
        let form = Form {
            ConstraintSections(
                model: .constant(ConstraintsModel(constraints: [Self.rule])),
                catalogue: [], opened: [0]
            )
        }
        .formStyle(.grouped)
        try await expectFits(form, width, "an opened rule", controls: 6)
    }

    /// A conflict takes two devices to make, so its section is given one, in
    /// the form the editor puts it in: each value with its button.
    @Test(arguments: [260, 340] as [CGFloat])
    func aConflictFitsTheColumn(_ width: CGFloat) async throws {
        let vault = try await TestVault()
        let choices = [Self.long, "Renew the visa"].enumerated().map { index, text in
            TaskConflictsModel.Choice(
                id: "\(index)", field: L10n.TaskEditor.titleField, text: text,
                isShown: index == 0, keep: .restore(id: "tsk_1")
            )
        }
        let field = TaskConflictsModel.Field(
            id: "title", label: L10n.TaskEditor.titleField, note: Self.long, choices: choices
        )
        let model = TaskConflictsModel(
            bridge: vault.bridge, task: "tsk_1",
            groups: [.init(id: "tsk_1", title: Self.long, fields: [field])]
        )
        let form = Form { TaskConflictsSection(model: model) }.formStyle(.grouped)
        // Its buttons are SwiftUI's own drawing and not controls, so what says
        // they are there is the form's height.
        let height = try await expectFits(form, width, "a conflict", controls: 0)
        #expect(height > 200, "the conflict was drawn: \(height)")
        await vault.bridge.shutdown()
    }

    // MARK: - Helpers

    private static let long = "Renew the passport before the trip in August, with both photographs"

    /// Lay `view` out in a column of `width`, once it draws at least
    /// `controls` controls, and expect it and each of them to fit. Returns how
    /// tall what it scrolls is.
    @discardableResult
    private func expectFits(
        _ view: some View, _ width: CGFloat, _ name: String, controls: Int
    ) async throws -> CGFloat {
        let taken = Taken()
        let host = NSHostingView(rootView: view.onGeometryChange(for: Double.self) {
            Double($0.size.width)
        } action: { taken.width = $0 })
        host.sizingOptions = []
        // Borderless, because the system shortens a titled window to the
        // screen, and a form builds only the rows it has room for.
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: width, height: 2400),
            styleMask: [.borderless], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        window.contentView = host
        window.orderFront(nil)
        defer { window.close() }
        var drawn: [(String, CGRect)] = []
        for _ in 0 ..< 100 {
            try await Task.sleep(for: .milliseconds(100))
            host.layoutSubtreeIfNeeded()
            let earlier = drawn.count
            drawn = Self.controls(in: host, of: host)
            // The same count twice: nothing is still arriving.
            if drawn.count >= controls, drawn.count == earlier { break }
        }

        #expect(drawn.count >= controls, "\(name) drew \(drawn.map(\.0))")
        #expect(taken.width > 0 && taken.width <= width, "\(name) takes \(taken.width)")
        for (control, frame) in drawn {
            #expect(frame.minX >= 0 && frame.maxX <= width, "\(name): \(control) at \(frame)")
        }
        return Self.scrolled(in: host)?.frame.height ?? 0
    }

    private static func scrolled(in view: NSView) -> NSView? {
        (view as? NSScrollView)?.documentView ?? view.subviews.lazy.compactMap(scrolled).first
    }

    private static var rule: Constraint {
        Constraint(
            timeOfDay: TimeWindow(
                start: DayScheduleModel.civilTime(22 * 60), end: DayScheduleModel.civilTime(23 * 60 + 30)
            ),
            daysOfWeek: [.mo, .we],
            dateRange: DateWindow(
                start: ConstraintsModel.civilDate(Date(timeIntervalSince1970: 1_796_000_000)),
                end: ConstraintsModel.civilDate(Date(timeIntervalSince1970: 1_798_000_000))
            ),
            severity: .hard, atPlace: []
        )
    }

    /// A task with a note, a target, a deadline, a rule, a place, a blocker
    /// and an attachment, each with text longer than the column.
    private func fullTask(_ vault: borrowing TestVault) async throws -> TaskItem {
        let long = Self.long
        let bridge = vault.bridge
        let place = try await bridge.submit(.createPlace(draft: PlaceDraftIn(
            name: "Passport office on the corner of the high street",
            latE7: 10, lonE7: 20, radiusM: 150, addressLabel: nil
        ))).entity
        let needs = Constraint(
            timeOfDay: nil, daysOfWeek: [], dateRange: nil, severity: .soft, atPlace: [place]
        )
        let blocker = try await bridge.submit(.createTask(draft: draft("Find: \(long)", []))).entity
        let task = try await bridge.submit(.createTask(draft: draft(long, [Self.rule, needs]))).entity
        await BlockersModel(bridge: bridge, task: task).add(blocker, title: long)

        let file = vault.directory.appending(path: "\(long).pdf")
        try Data("%PDF-1.7".utf8).write(to: file)
        await AttachmentsModel(bridge: bridge, task: task, syncs: false).attach(contentsOf: file)

        guard case let .task(stored) = try await bridge.query(.entityById(id: task)) else {
            throw CancellationError()
        }
        return stored
    }

    private func draft(_ title: String, _ constraints: [Constraint]) -> TaskDraftIn {
        TaskDraftIn(
            title: title, body: NoteFixture.body([
                .paragraph(inline: NoteFixture.plain(title)),
                .paragraph(inline: NoteFixture.plain(String(repeating: "photograph", count: 8)))
            ]), streamId: nil, contexts: [], priority: nil, energy: nil,
            estimatedDurationS: 5400, scheduledAt: nil, dueAt: .allDay(date: "2026-06-08"),
            schedulingConstraints: constraints, assignee: nil, reminderLeadS: nil,
            targetAt: .allDay(date: "2026-06-06")
        )
    }

    /// The width the view was laid out at.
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
