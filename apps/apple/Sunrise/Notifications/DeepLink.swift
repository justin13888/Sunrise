import Foundation

/// A `sunrise://` link, parsed and validated.
///
/// `docs/07-clients/interaction-patterns.md` §URL scheme defines the shapes and
/// says the last word on them: *"All deep links are validated; unknown shapes
/// are ignored."* So this is a failable parser over a closed set rather than a
/// dictionary of whatever a URL happened to carry — a link the app cannot act
/// on returns `nil` here and is dropped, instead of arriving half-understood at
/// a router that then has to guess.
///
/// Two of the cases are the views issue #9 asks a notification to open into.
/// They are not in the doc's list because they did not exist when it was
/// written; the rest are its list.
enum DeepLink: Equatable, Sendable {
    /// `sunrise://morning` — the morning summary.
    case morningSummary
    /// `sunrise://evening` — the end-of-day plan.
    case endOfDayPlan
    /// `sunrise://entity/<EntityRef>` — show where that entity lives.
    case entity(EntityRef)
    /// `sunrise://capture?text=…&stream=…` — quick capture, pre-filled.
    case capture(text: String)
    /// `sunrise://task/<id>?action=…` — act on one task.
    case task(EntityRef, TaskLinkAction)
    /// `sunrise://focus/<TaskId>` — focus on that task.
    case focus(EntityRef)
    /// `sunrise://triage` — the triage queue (ADR-0047 §3), the late and
    /// stale tasks waiting on a decision, which the triage nudge and the
    /// morning brief's Open Triage open.
    case triage
    /// `sunrise://plan` — the day's plan, previewed ("Plan My Day"), which the
    /// morning summary's button and the morning brief's action open.
    case planMyDay
    /// `sunrise://upcoming` — what is coming up, which the time-zone notice's
    /// Review Times opens. The calendar is where timed items are laid out.
    case upcoming
    /// `sunrise://sync` — sync status, from the sync-stalled notice.
    case sync
    /// `sunrise://devices` — this account's devices, from a device alert.
    case devices
    /// `sunrise://settings/security` — the recovery code, from its alert.
    case security
    /// `sunrise://share/<token>` — a Stream another account shared with this
    /// one, which the accept sheet opens. The token as the link carries it:
    /// it holds the relay grant's claim token, a credential, so it is never
    /// logged.
    case share(token: String)
    /// `sunrise://here` — "Here now", the open tasks whose place requirement
    /// is satisfied, which `place_arrival`'s Open "Here now" opens.
    case hereNow
    /// `sunrise://review` — the review screen, from the weekly review.
    case review
    /// `sunrise://shared` — what others share with this account, from a
    /// shared change.
    case sharedStreams
    /// A button pressed on a notification. Not a URL and never parsed from
    /// one: it is a case here so that it waits for a vault, in turn and once,
    /// with the links that do (``AppSurfaces/open(_:raisingAWindow:)``).
    case press(NotificationPress)

    /// The scheme, lowercase. Registered in `apps/apple/project.yml`.
    static let scheme = "sunrise"

    /// Parse a URL, or refuse it.
    init?(url: URL) {
        guard url.scheme?.lowercased() == Self.scheme,
              let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              // `sunrise://morning` puts "morning" in `host`, not in `path`.
              let route = parts.host?.lowercased() else { return nil }
        // A share link's token is read by the client layer's own parser
        // (`links::ShareLink`), which every client shares: its version byte,
        // its head and the grant it carries are checked there, not
        // approximated here.
        if route == "share" {
            guard case let .share(token)? = parseDeepLink(url: url.absoluteString) else { return nil }
            self = .share(token: token)
            return
        }
        // These routes take at most one path segment.
        let segments = parts.path
            .split(separator: "/", omittingEmptySubsequences: true)
            .map(String.init)
        guard let link = Self.parse(
            route: route,
            segments: segments,
            query: parts.queryItems ?? []
        ) else { return nil }
        self = link
    }

    /// The route table itself. A `nil` here is the "unknown shapes are
    /// ignored" rule, in one place.
    private static func parse(
        route: String,
        segments: [String],
        query: [URLQueryItem]
    ) -> DeepLink? {
        if segments.isEmpty, let screen = screens[route] { return screen }
        switch (route, segments.count) {
        case ("capture", 0):
            let text = captureLine(query)
            return text.isEmpty ? nil : .capture(text: text)
        case ("entity", 1):
            return entityRef(segments[0]).map { .entity($0) }
        case ("task", 1):
            guard let id = entityRef(segments[0], kind: "tsk_"),
                  let action = TaskLinkAction(query: query) else { return nil }
            return .task(id, action)
        case ("focus", 1):
            // A task, and only a task: a session is time spent on one piece
            // of work, and the core's `StartFocus` takes a `tsk_` id.
            return entityRef(segments[0], kind: "tsk_").map { .focus($0) }
        case ("settings", 1) where segments[0].lowercased() == "security":
            return .security
        default:
            return nil
        }
    }

    /// The routes that name a screen and take nothing else.
    private static let screens: [String: DeepLink] = [
        "morning": .morningSummary,
        "evening": .endOfDayPlan,
        "triage": .triage,
        "plan": .planMyDay,
        "upcoming": .upcoming,
        "sync": .sync,
        "devices": .devices,
        "here": .hereNow,
        "review": .review,
        "shared": .sharedStreams
    ]

    /// The link itself, for a notification's payload. `nil` for a
    /// ``press(_:)``, which is none.
    var url: URL? {
        var parts = URLComponents()
        parts.scheme = Self.scheme
        switch self {
        case .morningSummary:
            parts.host = "morning"
        case .endOfDayPlan:
            parts.host = "evening"
        case let .entity(id):
            parts.host = "entity"
            parts.path = "/\(id)"
        case let .capture(text):
            parts.host = "capture"
            parts.queryItems = [URLQueryItem(name: "text", value: text)]
        case let .task(id, action):
            parts.host = "task"
            parts.path = "/\(id)"
            parts.queryItems = [URLQueryItem(name: "action", value: action.identifier)]
        case let .focus(id):
            parts.host = "focus"
            parts.path = "/\(id)"
        case .triage:
            parts.host = "triage"
        case .planMyDay:
            parts.host = "plan"
        case .upcoming:
            parts.host = "upcoming"
        case .sync:
            parts.host = "sync"
        case .devices:
            parts.host = "devices"
        case .security:
            parts.host = "settings"
            parts.path = "/security"
        case let .share(token):
            parts.host = "share"
            parts.path = "/\(token)"
        case .hereNow:
            parts.host = "here"
        case .review:
            parts.host = "review"
        case .sharedStreams:
            parts.host = "shared"
        case .press:
            return nil
        }
        return parts.url
    }

    /// A surface a link opens *over* the window rather than as a screen in it.
    enum Sheet: Equatable, Sendable {
        /// Settings, where sync status, the device list, the recovery code
        /// and the shared streams live.
        case settings
        /// The triage queue. A sheet rather than a sidebar screen because it
        /// is a decision to take and then leave, from wherever the user was.
        case triage
        /// "Here now" and the places, from `place_arrival` or the toolbar.
        case places
        /// The day's plan, before it is written.
        case planMyDay
    }

    /// The sheet this link opens, if it opens one — and then it is not a
    /// ``destination``: the screen underneath stays where it was.
    var sheet: Sheet? {
        switch self {
        case .sync, .devices, .security, .sharedStreams: .settings
        case .triage: .triage
        case .planMyDay: .planMyDay
        case .hereNow: .places
        default: nil
        }
    }

    /// Where in the app this link lands, when it lands on a screen at all.
    ///
    /// `nil` for the links that are an *operation*: completing or snoozing a
    /// task from a notification button must not drag a window forward, which
    /// is what `docs/07-clients/interaction-patterns.md` means by "translates
    /// to a CRDT op without opening UI when possible". `nil` too for the links
    /// that open a ``sheet``, and for a share, whose accept sheet the window
    /// presents over whatever it shows (``AppSurfaces/shareInbox``).
    var destination: Destination? {
        switch self {
        case .morningSummary: .morning
        case .endOfDayPlan: .evening
        case .upcoming: .calendar
        case .review: .review
        case .capture, .triage, .planMyDay, .sync, .devices, .security, .share, .hereNow, .sharedStreams: nil
        // Start Focus lands where the session it started is.
        case let .press(press): press.action == .startFocus ? .focus : nil
        case let .entity(id): Self.home(of: id)
        case let .task(_, action): action == .open ? .list(.todayAll) : nil
        case .focus: .focus
        }
    }

    /// The entity this link asks to be *shown* on that screen.
    ///
    /// A second question, and the one that used to go unanswered: a link can
    /// name a screen, a thing on it, or both. `sunrise://entity/<blk_…>` is
    /// the link a block reminder carries, and moving only the screen opened
    /// the calendar on *today* — so an alert about Thursday's block landed on
    /// a grid the block was not on, which is a failure a user cannot see.
    ///
    /// `nil` for ``focus`` and for a session: the one running is what the
    /// Focus screen shows, so there is nothing left for a reveal to do.
    var reveal: EntityRef? {
        switch self {
        case let .entity(id): Self.home(of: id) == .focus ? nil : id
        case let .task(id, action): action == .open ? id : nil
        default: nil
        }
    }

    /// The screen an entity lives on.
    ///
    /// Where the link *lands*; ``reveal`` is what it then shows there. A
    /// block belongs to the calendar grid, a session to Focus and a task to
    /// Today, and those are what a notification can be about.
    private static func home(of id: EntityRef) -> Destination {
        switch id.prefix(4) {
        case "blk_": .calendar
        case "fcs_": .focus
        default: .list(.todayAll)
        }
    }

    /// `text` and `stream`, recombined into one capture line.
    ///
    /// `#stream` is the shared parser's own annotation, so folding the
    /// `stream` parameter into the text hands the resolution to the same code
    /// a typed line goes through — rather than teaching this file a second way
    /// to name a stream.
    private static func captureLine(_ query: [URLQueryItem]) -> String {
        let text = value(of: "text", in: query)?.trimmed ?? ""
        guard let stream = value(of: "stream", in: query)?.trimmed, !stream.isEmpty else {
            return text
        }
        // A stream name with a space in it cannot be written as `#name`, and
        // inventing a quoting rule the parser does not have would produce a
        // line that reads back wrong. The name is dropped, the text is not.
        guard !stream.contains(" ") else { return text }
        return text.isEmpty ? "#\(stream)" : "\(text) #\(stream)"
    }

    private static func value(of name: String, in query: [URLQueryItem]) -> String? {
        query.first { $0.name == name }?.value
    }

    /// An `EntityRef` shaped like one: `tsk_` + 26 Crockford characters.
    ///
    /// The core validates it properly — `EntityRef::parse_any` throws
    /// `BindingError.BadId` — so this is not the safety check. It is the
    /// *shape* check that keeps a malformed link out of a command instead of
    /// turning into an error banner the user cannot act on.
    private static func entityRef(_ raw: String, kind: String? = nil) -> EntityRef? {
        guard raw.count == 30 else { return nil }
        let prefix = String(raw.prefix(4))
        guard Self.kinds.contains(prefix) else { return nil }
        if let kind, prefix != kind { return nil }
        let body = raw.dropFirst(4)
        guard body.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber) }) else { return nil }
        return raw
    }

    /// Every prefix `sunrise-id`'s `EntityKind` defines.
    private static let kinds: Set<String> = [
        "tsk_", "str_", "ctx_", "rtn_", "blk_",
        "not_", "att_", "prs_", "dev_", "idn_", "fcs_", "rvw_"
    ]
}

/// What a `sunrise://task/<id>` link asks for.
///
/// The identifiers are the ones
/// `docs/07-clients/interaction-patterns.md` §Action wiring names — `complete`
/// and `snooze_1h` — so a link built by any client is understood by this one.
enum TaskLinkAction: Equatable, Sendable {
    /// Show the task. The default when no `action` is given, and what tapping
    /// a notification body does.
    case open
    case complete
    case snooze(SnoozeSpan)

    init?(query: [URLQueryItem]) {
        guard let raw = query.first(where: { $0.name == "action" })?.value else {
            self = .open
            return
        }
        switch raw.lowercased() {
        case "open": self = .open
        case "complete": self = .complete
        case "snooze_1h": self = .snooze(.oneHour)
        case "snooze_tomorrow": self = .snooze(.tomorrow)
        case "snooze_next_week": self = .snooze(.nextWeek)
        default: return nil
        }
    }

    var identifier: String {
        switch self {
        case .open: "open"
        case .complete: "complete"
        case let .snooze(span): span.linkAction
        }
    }
}

extension SnoozeSpan {
    /// The `action=` value that means this span.
    var linkAction: String {
        switch self {
        case .oneHour: "snooze_1h"
        case .tomorrow: "snooze_tomorrow"
        case .nextWeek: "snooze_next_week"
        }
    }
}
