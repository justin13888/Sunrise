import AppIntents
import Foundation

/// How far to push a task, for the Shortcuts picker.
///
/// The three spans a reminder's snooze buttons already offer, mirrored rather
/// than reused for the reason ``FocusLength`` mirrors `SessionLength`: the
/// generated enum belongs to the seam, and conforming it to `AppEnum` would let
/// a rename there break saved shortcuts.
enum DeferSpan: String, CaseIterable, AppEnum {
    case oneHour
    case tomorrow
    case nextWeek

    static let typeDisplayRepresentation = TypeDisplayRepresentation(
        name: LocalizedStringResource("intents.defer_span.type_name", table: "Localizable")
    )

    static let caseDisplayRepresentations: [DeferSpan: DisplayRepresentation] = [
        .oneHour: DisplayRepresentation(
            title: LocalizedStringResource("intents.defer_span.one_hour", table: "Localizable")
        ),
        .tomorrow: DisplayRepresentation(
            title: LocalizedStringResource("intents.defer_span.tomorrow", table: "Localizable")
        ),
        .nextWeek: DisplayRepresentation(
            title: LocalizedStringResource("intents.defer_span.next_week", table: "Localizable")
        )
    ]

    var snoozeSpan: SnoozeSpan {
        switch self {
        case .oneHour: .oneHour
        case .tomorrow: .tomorrow
        case .nextWeek: .nextWeek
        }
    }

    /// What the dialog says once the task called `title` was put off.
    func deferred(_ title: String) -> String {
        switch self {
        case .oneHour: L10n.Intents.DeferTask.deferredOneHour(title: title)
        case .tomorrow: L10n.Intents.DeferTask.deferredTomorrow(title: title)
        case .nextWeek: L10n.Intents.DeferTask.deferredNextWeek(title: title)
        }
    }
}

/// Push a task out.
///
/// `mobile-ios.md` §Shortcuts and App Intents lists defer beside capture and
/// mark-done, and it is the third thing a person does to a list without opening
/// it.
///
/// **It defers the way the rest of the app defers today.** The write is
/// `Command::DeferTaskTo`, the same one the row's Defer menu and a reminder's
/// snooze buttons send, so the deferral count goes up exactly as it would from
/// either. Where the task lands is the seam's `snooze_time_value`, as it is for
/// those buttons: "tomorrow" is a date and not 86,400,000 ms, and the plan
/// keeps its time of day and its kind.
struct DeferTaskIntent: AppIntent {
    static let title: LocalizedStringResource = LocalizedStringResource(
        "intents.defer_task.title",
        table: "Localizable"
    )

    static let description = IntentDescription(
        LocalizedStringResource("intents.defer_task.description", table: "Localizable"),
        categoryName: LocalizedStringResource("intents.category_tasks", table: "Localizable"),
        searchKeywords: [
            LocalizedStringResource("intents.keywords.defer", table: "Localizable"),
            LocalizedStringResource("intents.keywords.postpone", table: "Localizable"),
            LocalizedStringResource("intents.keywords.snooze", table: "Localizable"),
            LocalizedStringResource("intents.keywords.later", table: "Localizable"),
            LocalizedStringResource("intents.keywords.tomorrow", table: "Localizable")
        ]
    )

    /// Runs without pulling Sunrise forward; see ``CaptureTaskIntent``.
    static let supportedModes: IntentModes = .background

    static var parameterSummary: some ParameterSummary {
        Summary("Defer \(\.$task) \(\.$span)")
    }

    @Parameter(
        title: LocalizedStringResource("intents.task_parameter", table: "Localizable"),
        requestValueDialog: IntentDialog(
            LocalizedStringResource("intents.defer_task.task_prompt", table: "Localizable")
        )
    )
    var task: TaskEntity

    @Parameter(
        title: LocalizedStringResource("intents.defer_task.until", table: "Localizable"),
        default: .tomorrow
    )
    var span: DeferSpan

    init() {}

    init(task: TaskEntity, span: DeferSpan) {
        self.task = task
        self.span = span
    }

    func perform() async throws -> some IntentResult & ReturnsValue<TaskEntity> & ProvidesDialog {
        let target = task.id
        let until = span
        let deferred = try await IntentVault.withVault { bridge in
            try await Self.deferTask(target, span: until, in: bridge)
        }
        return .result(value: deferred.task, dialog: IntentDialog("\(deferred.message)"))
    }

    /// What one deferral produced.
    struct Deferred: Sendable, Equatable {
        let task: TaskEntity
        /// The task's new plan.
        let to: TimeValue
        let message: String
    }

    /// The whole of the work, with the vault passed in, so a test can run it
    /// against a scratch vault — see ``CaptureTaskIntent/capture(_:into:)``.
    static func deferTask(
        _ id: EntityRef,
        span: DeferSpan,
        in bridge: CoreBridge,
        timeZone: TimeZone = .current
    ) async throws -> Deferred {
        do {
            // Read first, so a task deleted since it was picked is reported
            // rather than written to.
            let item = try await TaskLookup.read(id, in: bridge)
            guard item.state != .done, item.state != .cancelled else {
                throw IntentError.taskAlreadyFinished(item.title)
            }
            let now = await bridge.nowMs()
            let to = try snoozeTimeValue(
                scheduledAt: item.scheduledAt, span: span.snoozeSpan, nowMs: now, tz: timeZone.identifier
            )
            _ = try await bridge.submit(.deferTaskTo(id: id, to: to))
            return Deferred(
                task: TaskEntity(item),
                to: to,
                message: span.deferred(item.title)
            )
        } catch {
            throw IntentError.wrapping(error)
        }
    }
}
