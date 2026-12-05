import Foundation
import Testing

@testable import Sunrise

/// What VoiceOver reads and offers on a calendar block (#1348): its label is
/// its title, its time range and its stream, and every planning key is an
/// action on it.
///
/// The actions themselves are the planning keys' own presses, previewed and
/// committed by `CalendarPlanner.press` (`PlannedDragTests` covers that path);
/// what is pinned here is that no key is left without an action, and that
/// the label says what the grid draws.
struct BlockChipAccessibilityTests {
    /// 2026-03-02 04:00 to 05:00 UTC.
    private static let startMs: Int64 = 1_772_424_000_000
    private static let endMs: Int64 = startMs + 3_600_000
    private static let utc = TimeZone(identifier: "UTC")!
    private static let english = Locale(identifier: "en_US")

    private func label(
        title: String? = "Studio hours",
        timeZone: TimeZone = utc,
        stream: String? = "Work"
    ) -> String {
        BlockChip.spokenLabel(
            title: title,
            startMs: Self.startMs,
            endMs: Self.endMs,
            timeZone: timeZone,
            stream: stream,
            locale: Self.english
        )
    }

    /// Title first, then when, then where it is filed.
    @Test
    func theLabelReadsTitleTimeRangeAndStream() {
        let said = label()
        #expect(said.hasPrefix("Studio hours, "))
        #expect(said.hasSuffix(", Work"))
        #expect(said.contains("4:00"))
        #expect(said.contains("5:00"))
    }

    /// The range is read in the grid's zone, not the device's: the same
    /// instant on a Tokyo grid is the afternoon.
    @Test
    func theTimeRangeIsTheGridsZone() throws {
        let tokyo = try #require(TimeZone(identifier: "Asia/Tokyo"))
        let said = label(timeZone: tokyo)
        #expect(said.contains("1:00"))
        #expect(said.contains("2:00"))
        #expect(!said.contains("4:00"))
    }

    /// A block with no title reads as the grid draws it, not as silence.
    @Test
    func anUntitledBlockReadsAsTheGridDrawsIt() {
        #expect(label(title: nil).hasPrefix("\(L10n.Calendar.untitledBlock), "))
        #expect(label(title: "").hasPrefix("\(L10n.Calendar.untitledBlock), "))
    }

    /// A stream whose name has not loaded is left out, not read as a blank.
    @Test
    func aStreamWithNoNameIsLeftOut() {
        let said = label(stream: nil)
        #expect(said.hasPrefix("Studio hours, "))
        #expect(!said.hasSuffix(", "))
        #expect(said.split(separator: ",").count == 2)
    }

    /// Every planning key is an action, each with its own name: the move and
    /// resize keys, the day keys, and the commit and cancel that end a plan.
    @Test
    func everyPlanningKeyIsANamedAction() {
        let keys = Keymap.planning.map { $0.key }
        let all: [PlanKey] = [.earlier, .later, .shorter, .longer, .previousDay, .nextDay, .commit, .cancel]
        #expect(Set(keys) == Set(all))
        let names = keys.map(\.spokenName)
        #expect(names.allSatisfy { !$0.isEmpty })
        #expect(Set(names).count == names.count)
    }
}
