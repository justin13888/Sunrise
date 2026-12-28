import Foundation

/// When a routine runs, as its editor's controls hold it: the day it starts,
/// a time of day or none, where that time is, the last day, and how long each
/// task has.
///
/// The seam turns a picked moment into a routine time and back
/// (`routineAnchor`, `routineAnchorMs`). A part left as it opened is handed
/// back as it was stored, kind included.
struct RoutineDates {
    struct Values: Equatable {
        var allDay = false
        /// The first day, and the time of day unless `allDay`, on this
        /// device's clock.
        var starts: Date
        /// The zone the time is in; `nil` is wherever the reader is.
        var zone: String?
        var hasEnd = false
        /// The last day.
        var ends: Date
        var target = Offset()
        var deadline = Offset()
    }

    /// How long after its day a task is aimed at, or must be done.
    struct Offset: Equatable {
        var isOn = false
        /// Days after the occurrence's own.
        var days = 0
        /// By the end of the day without a time.
        var hasTime = false
        var time = Offset.at(minute: 17 * 60)
        /// What a newer client stored beside these, handed back.
        private var extra: Data?

        init() {}

        init(_ stored: DeadlineOffset?) {
            guard let stored else { return }
            isOn = true
            days = Int(clamping: stored.days)
            extra = stored.extra
            hasTime = stored.minuteOfDay != nil
            if let minute = stored.minuteOfDay { time = Self.at(minute: Int(minute)) }
        }

        var stored: DeadlineOffset? {
            guard isOn else { return nil }
            let clock = Calendar.current.dateComponents([.hour, .minute], from: time)
            let minute = (clock.hour ?? 0) * 60 + (clock.minute ?? 0)
            return DeadlineOffset(
                days: UInt32(clamping: days),
                minuteOfDay: hasTime ? UInt32(minute) : nil,
                extra: extra
            )
        }

        /// A picker's moment for a time of day, on a day no clock changed.
        private static func at(minute: Int) -> Date {
            let day = DateComponents(year: 2001, month: 1, day: 15, hour: minute / 60, minute: minute % 60)
            return Calendar.current.date(from: day) ?? Date()
        }
    }

    var values: Values
    private let opened: Values
    /// The stored end, when it stops at a time and not with its day.
    let endTime: Date?
    /// The zone the pickers show times in.
    private static var reader: String { TimeZone.current.identifier }

    /// A new routine starts today, at the minute it is made, and does not
    /// stop.
    init(now: Date) {
        let now = Calendar.current.dateInterval(of: .minute, for: now)?.start ?? now
        values = Values(starts: now, ends: now)
        opened = values
        endTime = nil
    }

    init(form: RoutineEditorForm, now: Date) {
        var values = Values(starts: now, ends: now)
        let reader = Self.reader
        let moment = { (time: TimeValue?) -> Date? in
            guard let time, let ms = try? routineAnchorMs(anchor: time, reader: reader) else { return nil }
            return Date(timeIntervalSince1970: Double(ms) / 1000)
        }
        values.starts = moment(form.startsAtTime) ?? now
        switch form.startsAtTime {
        case .allDay: values.allDay = true
        case .zoned: values.zone = form.timezone
        default: break
        }
        if let end = moment(form.endsAtTime) { (values.hasEnd, values.ends) = (true, end) }
        values.target = Offset(form.targetOffset)
        values.deadline = Offset(form.hardDueOffset)
        self.values = values
        opened = values
        if case .floating = form.endsAtTime { endTime = values.ends } else { endTime = nil }
    }

    /// Whether the end still is the stored one that stops at a time. A whole
    /// day has none to stop at, so the seam writes that day whole.
    var keepsEndTime: Bool {
        endTime != nil && !values.allDay && values.hasEnd && values.ends == opened.ends
    }

    /// Whether the last day is not before the first.
    var endsInOrder: Bool {
        !values.hasEnd || Calendar.current.compare(values.ends, to: values.starts, toGranularity: .day)
            != .orderedAscending
    }

    /// Whether `offset` is over before the task it belongs to starts, which
    /// the core refuses.
    func isEarly(_ offset: Offset) -> Bool {
        guard let stored = offset.stored, let anchor = try? anchor() else { return false }
        return routineOffsetIsEarly(offset: stored, anchor: anchor)
    }

    var deadlinesInOrder: Bool { !isEarly(values.target) && !isEarly(values.deadline) }

    /// Write what was changed into `form`.
    func apply(to form: inout RoutineEditorForm) throws {
        if (values.allDay, values.starts, values.zone) != (opened.allDay, opened.starts, opened.zone) {
            form.startsAtTime = try anchor()
        }
        if let zone = values.zone { form.timezone = zone }
        if (values.hasEnd, values.ends) != (opened.hasEnd, opened.ends) {
            form.endsAt = nil
            form.endsAtTime = try end()
        }
        if values.target != opened.target { form.targetOffset = values.target.stored }
        if values.deadline != opened.deadline { form.hardDueOffset = values.deadline.stored }
    }

    func anchor() throws -> TimeValue {
        try routineAnchor(
            ms: ms(values.starts), allDay: values.allDay, pinned: values.zone, reader: Self.reader
        )
    }

    /// The last day, whole; `nil` for a routine that does not stop.
    func end() throws -> TimeValue? {
        guard values.hasEnd else { return nil }
        return try routineAnchor(ms: ms(values.ends), allDay: true, pinned: nil, reader: Self.reader)
    }

    private func ms(_ date: Date) -> Int64 {
        Int64((date.timeIntervalSince1970 * 1000).rounded(.down))
    }
}
