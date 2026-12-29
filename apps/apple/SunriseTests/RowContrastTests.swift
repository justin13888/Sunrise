#if os(macOS)
import SwiftUI
import Testing

@testable import Sunrise

/// A selected row's words and marks on the colour the system fills it with
/// (#1620): the accent while its list has the keyboard in the window in front,
/// and a grey in any other window or without the keyboard.
@MainActor
@Suite(.serialized)
struct RowContrastTests {
    /// Rows that between them draw every mark and chip a row has.
    private static let rows: [TaskFacets] = {
        let names = NameBook(streams: ["str_01ARZ3NDEKTSV4RRFFQ69G5FAV": "travel"], contexts: [:])
        let late = TimeValue.allDay(date: "2026-03-03")
        let drafts = [
            Fixture.task(priority: 1, energy: .med, estimateS: 5400, dueAt: late),
            Fixture.task(priority: 3, scheduledAt: .allDay(date: "2026-03-11")),
            Fixture.task(state: .done, estimateS: 5400)
        ]
        return drafts.map { task in
            TaskFacets(
                task: task, nowMs: Fixture.now, timeZone: Fixture.zone, names: names,
                marks: RowMarks(blocked: [task.id], attachments: [task.id: 2])
            )
        }
    }()

    private struct SelectedRow: View {
        let facets: TaskFacets

        var body: some View {
            List(selection: .constant(Set([0]))) {
                TaskRowView(facets: facets, isCursor: true, isTicked: true, complete: {}).tag(0)
            }
            .listStyle(.inset)
        }
    }

    @Test(arguments: [NSAppearance.Name.aqua, .darkAqua], [true, false])
    func aSelectedRowCanBeRead(_ appearance: NSAppearance.Name, _ hasKeyboard: Bool) async throws {
        for (index, facets) in Self.rows.enumerated() {
            let stage = Stage(width: 520, height: 90) { SelectedRow(facets: facets) }
            defer { stage.close() }
            stage.window.appearance = NSAppearance(named: appearance)
            #expect(await Stage.eventually { stage.all(NSTableRowView.self).contains(where: \.isSelected) })
            let selected = stage.all(NSTableRowView.self).first(where: \.isSelected)
            let row = try #require(selected)
            row.isEmphasized = hasKeyboard
            await Stage.settle()

            let picture = try #require(Picture(of: row))
            // Past the row's rounded ends, which show the list behind it.
            let inside = row.bounds.insetBy(dx: 14, dy: 1)
            let ground = try #require(picture.ground(in: inside))
            let fill = try #require(Self.fill(hasKeyboard, in: row.effectiveAppearance))
            #expect(abs(ground - fill) < 0.04, "drawn on \(ground), and the selection is \(fill)")
            let ratios = picture.contrasts(in: inside)
            #expect(ratios.count > 10, "the row's letters: \(ratios.count)")
            #expect(ratios.allSatisfy { $0 >= 4.5 }, "row \(index): \(ratios.filter { $0 < 4.5 })")
        }
    }

    private static func fill(_ hasKeyboard: Bool, in appearance: NSAppearance) -> Double? {
        var fill: NSColor?
        appearance.performAsCurrentDrawingAppearance {
            let system: NSColor = hasKeyboard
                ? .selectedContentBackgroundColor : .unemphasizedSelectedContentBackgroundColor
            fill = system.usingColorSpace(.sRGB)
        }
        return fill.map { colour in
            Picture.luminance(
                [colour.redComponent, colour.greenComponent, colour.blueComponent].map(Double.init)
            )
        }
    }
}
#endif
