import AppIntents
import Foundation

/// Say how one stream stands: how much is open, and what comes first.
///
/// The read half of `mobile-ios.md` §Shortcuts and App Intents' list, beside
/// the two fixed lists. "What's left in Errands?" is a question about one
/// stream, and answering it with the whole Today list would answer a different
/// one.
struct StreamSummaryIntent: AppIntent {
    static let title: LocalizedStringResource = LocalizedStringResource(
        "intents.stream_summary.title",
        table: "Localizable"
    )

    static let description = IntentDescription(
        LocalizedStringResource("intents.stream_summary.description", table: "Localizable"),
        categoryName: LocalizedStringResource("intents.category_tasks", table: "Localizable"),
        searchKeywords: [
            LocalizedStringResource("intents.keywords.stream", table: "Localizable"),
            LocalizedStringResource("intents.keywords.summary", table: "Localizable"),
            LocalizedStringResource("intents.keywords.project", table: "Localizable"),
            LocalizedStringResource("intents.keywords.area", table: "Localizable"),
            LocalizedStringResource("intents.keywords.open", table: "Localizable")
        ]
    )

    /// Runs without pulling Sunrise forward; see ``CaptureTaskIntent``.
    static let supportedModes: IntentModes = .background

    static var parameterSummary: some ParameterSummary {
        Summary("Summarise \(\.$stream) in Sunrise")
    }

    @Parameter(
        title: LocalizedStringResource("intents.stream_type", table: "Localizable"),
        requestValueDialog: IntentDialog(
            LocalizedStringResource("intents.stream_summary.stream_prompt", table: "Localizable")
        )
    )
    var stream: StreamEntity

    init() {}

    init(stream: StreamEntity) {
        self.stream = stream
    }

    func perform() async throws -> some IntentResult & ReturnsValue<[TaskEntity]> & ProvidesDialog {
        let target = stream.id
        let summary = try await IntentVault.withVault { bridge in
            try await Self.summarise(target, in: bridge)
        }
        return .result(value: summary.tasks, dialog: IntentDialog("\(summary.message)"))
    }

    /// How many open tasks a summary names. Past this a spoken answer stops
    /// being one.
    static let named = 3

    /// What one summary produced.
    struct Report: Sendable, Equatable {
        /// Every open task in the stream, in the core's order.
        let tasks: [TaskEntity]
        let message: String
    }

    /// The whole of the work, with the vault passed in — see
    /// ``CaptureTaskIntent/capture(_:into:)``.
    ///
    /// The open tasks are `Query::StreamTasks` with the finished ones removed,
    /// by ``TaskListReader/open(from:)`` — the same rule the two list intents
    /// use, so "open" means one thing across the surface.
    static func summarise(_ id: EntityRef, in bridge: CoreBridge) async throws -> Report {
        let row = try await StreamLookup.row(id, in: bridge)
        do {
            guard case let .tasks(rows) = try await bridge.query(.streamTasks(stream: id)) else {
                return Report(tasks: [], message: message(stream: row.name, open: []))
            }
            let open = TaskListReader.open(from: rows.filter { !$0.deleted })
            return Report(tasks: open, message: message(stream: row.name, open: open))
        } catch {
            throw IntentError.wrapping(error)
        }
    }

    static func message(stream: String, open: [TaskEntity]) -> String {
        guard !open.isEmpty else { return L10n.Intents.StreamSummary.none(stream: stream) }
        let titles = open.prefix(named).map(\.title).joined(separator: ", ")
        let rest = open.count - named
        return rest > 0
            ? L10n.Intents.StreamSummary.openAndMore(
                count: open.count, stream: stream, titles: titles, rest: rest
            )
            : L10n.Intents.StreamSummary.open(count: open.count, stream: stream, titles: titles)
    }
}
