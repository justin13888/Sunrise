import Foundation
import Testing

@testable import Sunrise

/// How a conflict is worded. What there is to pick between, and the command that
/// keeps each value, is pinned in Rust (`sunrise-client-core`'s `conflicts`).
@MainActor
struct TaskConflictsModelTests {
    private let task = "tsk_01HZX3V5Q9W8E7R6T5Y4U3I2P1"
    private let utc = TimeZone(identifier: "UTC") ?? .current

    private func write(_ seq: Int) -> ConflictWriteItem {
        ConflictWriteItem(
            version: "a.b.\(seq)", hlcMs: 0, hlcLogical: 0, deviceId: "b", origin: "user", value: nil
        )
    }

    private func item(
        _ field: String,
        _ values: [ConflictValueItem],
        edited: Bool = false,
        cycle: [EntityRef] = []
    ) -> ConflictItem {
        let edit = ConflictEditItem(version: "a.c.1", deviceId: "c", fields: ["title"])
        return ConflictItem(
            entity: task, field: field, class: "tracked", winner: write(0), losers: [],
            editedWhileDeleted: edited ? [edit] : [], cycle: cycle,
            choices: values.enumerated().map { index, value in
                ConflictChoice(
                    id: "\(index)", value: value, isShown: index == 0, keep: .restore(id: task)
                )
            }
        )
    }

    private func groups(_ items: [ConflictItem]) -> [TaskConflictsModel.Group] {
        TaskConflictsModel.groups(items, titles: [:], names: NameBook(), timeZone: utc)
    }

    @Test
    func aConflictShowsBothValuesAndSaysWhichIsShown() throws {
        let found = groups([
            item("title", [.text(text: "Renew passport"), .text(text: "Renew visa")]),
            item("state", [.state(state: .done), .state(state: .todo)])
        ])

        let group = try #require(found.first)
        #expect(found.count == 1, "one task, however many fields")
        #expect(group.title == "Untitled task", "a task that cannot be read is still listed")
        #expect(group.fields.map(\.label) == ["Title", "Status"])
        let choices = group.fields[0].choices
        #expect(choices.map(\.text) == ["Renew passport", "Renew visa"])
        #expect(choices.map(\.isShown) == [true, false])
        #expect(choices.map(\.spokenAction) == [
            "Keep Title: Renew passport", "Use Title: Renew visa"
        ])
        #expect(group.fields[1].choices.map(\.text) == ["Done", "To do"])
    }

    @Test
    func eachKindOfValueHasWords() {
        let names = NameBook(streams: ["str_1": "Garden"])
        func text(_ value: ConflictValueItem) -> String {
            TaskConflictsModel.text(value, names: names, timeZone: utc)
        }

        #expect(text(.unset) == "Nothing")
        #expect(text(.text(text: "")) == "Nothing", "an empty line would look like a fault")
        #expect(text(.entity(id: "str_1")) == "Garden")
        #expect(text(.entity(id: "str_2")) == "A stream not received yet")
        #expect(text(.entity(id: "usr_2")) == "Another value")
        #expect(text(.deleted(deleted: true)) == "Deleted")
        #expect(text(.deleted(deleted: false)) == "Not deleted")
        #expect(text(.other) == "Another value")
        let instant = text(.time(at: .instant(at: 1_783_166_400_000)))
        #expect(instant.contains("2026"), "\(instant)")
        #expect(instant.contains("12:00"), "an instant has a time of day: \(instant)")
    }

    @Test
    func aDeletionAndALoopSayMoreThanTheirValues() throws {
        let edited = item("deleted", [.deleted(deleted: true), .deleted(deleted: false)], edited: true)
        #expect(groups([edited])[0].fields[0].note?.contains("before it knew") == true)
        #expect(groups([item("title", [.unset])])[0].fields[0].note == nil)

        let loop = groups([item("blocked_by", [], cycle: [task, "tsk_2", task])])[0].fields[0]
        #expect(loop.choices.isEmpty)
        let note = try #require(loop.note)
        #expect(note.components(separatedBy: "a task not received yet").count == 3, "\(note)")
    }

    /// A field a newer build added is shown by its own name.
    @Test
    func anUnknownFieldKeepsItsName() {
        #expect(TaskConflictsModel.label(forField: "a_newer_field") == "a_newer_field")
    }

    @Test
    func aVaultWithNoConflictSaysSo() async throws {
        let vault = try await TestVault()
        let model = TaskConflictsModel(bridge: vault.bridge, task: nil)
        #expect(model.groups == nil, "nothing is claimed before the first answer")
        await model.refresh()
        #expect(model.groups == [])
        #expect(model.errorMessage == nil)
        await vault.bridge.shutdown()
    }
}
