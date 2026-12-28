import Foundation

/// Every setting here that changes the schedule, in one comparable value, so a
/// screen can watch it and reconcile once per real change.
struct ReminderPolicy: Equatable, Sendable {
    /// Whether this device reminds at all.
    var isOn: Bool
    /// The global lead time, in seconds.
    var leadS: UInt32
    /// `nil` for never quiet.
    var quietHours: QuietWindow?
}

/// The per-device half of the notification configuration.
///
/// The core's preferences, read and written through the open vault (#489):
/// `notifications.enabled`, `notifications.task_reminder.lead_s`,
/// `notifications.quiet_hours.window` and `.policy`, each written to this
/// device's overlay. ``bind(to:)`` loads them when a vault opens; until then, and in
/// a test that never binds, the values here are the spec's defaults and an
/// edit stays in memory.
///
/// The per-*task* and per-*Stream* lead times are not here. They are entity
/// fields, they describe the work rather than the machine, and they are edited
/// in the task and stream editors.
@MainActor
@Observable
final class NotificationPreferences {
    /// The core's half of ``isOn``: `notifications.enabled`.
    var isEnabled: Bool {
        didSet { save(.enabled) }
    }

    /// Signed out of the account here, and quiet until someone signs in or
    /// turns ``isOn`` back on: the vault stays open, and reminding with its
    /// titles is what a sign-out on a shared device is meant to stop.
    ///
    /// Not the core's switch, because signing in again has to undo it without
    /// turning on what the user had turned off. In `UserDefaults`, so a
    /// relaunch does not undo it either.
    var isSilenced: Bool {
        didSet { defaults.set(isSilenced, forKey: Key.silenced) }
    }

    /// This device's own switch, as Settings shows it. Off, only security
    /// alerts come through.
    var isOn: Bool {
        get { isEnabled && !isSilenced }
        set {
            if newValue { isSilenced = false }
            isEnabled = newValue
        }
    }

    /// The global lead time, in minutes. The floor of the hierarchy; the spec's
    /// default is 0 — "fire at the scheduled time".
    var leadMinutes: Int {
        didSet { save(.lead) }
    }

    var quietHoursEnabled: Bool {
        didSet { save(.quiet) }
    }

    /// Local wall clock, as minutes past midnight.
    var quietStartMinutes: Int {
        didSet { save(.quiet) }
    }

    var quietEndMinutes: Int {
        didSet { save(.quiet) }
    }

    /// Queue to the end of the window, or drop. The spec's default is queue.
    var quietPolicyIsDrop: Bool {
        didSet { save(.quiet) }
    }

    /// Why the last read or write through the core failed, or `nil`.
    private(set) var errorMessage: String?

    /// What the settings screen says while ``errorMessage`` is set: the
    /// toggles may show values the core never stored.
    var refusal: String? {
        errorMessage.map { L10n.Account.Notifications.notStored(reason: $0) }
    }

    /// Holds the posted-notification ledger, and the values an earlier build
    /// kept, until ``bind(to:)`` moves them into the core.
    private let defaults: UserDefaults
    /// What `migrate_legacy_defaults` writes client settings into.
    private let directory: URL
    /// The open vault the preferences are read from and written to.
    @ObservationIgnored private var bridge: CoreBridge?
    /// Set while ``bind(to:)`` loads, so loading writes nothing back.
    @ObservationIgnored private var loading = false
    /// The write in flight; the next one, and ``saved()``, wait for it.
    @ObservationIgnored private var writing: _Concurrency.Task<Void, Never>?

    /// Starts from the values an earlier build left in `defaults`, where there
    /// are any, so a device that has not opened its vault since still reads
    /// its own; ``bind(to:)`` replaces them with the core's.
    init(defaults: UserDefaults = .standard, directory: URL = AppSettings.standardDirectory) {
        self.defaults = defaults
        self.directory = directory
        isEnabled = defaults.object(forKey: Key.enabled) as? Bool ?? true
        isSilenced = defaults.bool(forKey: Key.silenced)
        leadMinutes = defaults.object(forKey: Key.leadMinutes) as? Int ?? 0
        quietHoursEnabled = defaults.object(forKey: Key.quietEnabled) as? Bool ?? false
        quietStartMinutes = defaults.object(forKey: Key.quietStart) as? Int ?? (22 * 60)
        quietEndMinutes = defaults.object(forKey: Key.quietEnd) as? Int ?? (7 * 60)
        quietPolicyIsDrop = defaults.object(forKey: Key.quietDrop) as? Bool ?? false
    }

    /// What a screen watches to re-plan.
    var policy: ReminderPolicy {
        ReminderPolicy(isOn: isOn, leadS: UInt32(clamping: max(0, leadMinutes) * 60), quietHours: quietWindow)
    }

    /// The quiet window as it is in effect. One whose start equals its end
    /// silences nothing (the domain says so), so it reads as none.
    var quietWindow: QuietWindow? {
        guard quietHoursEnabled, quietStartMinutes != quietEndMinutes else { return nil }
        return QuietWindow(
            start: Self.civilTime(minutesPastMidnight: quietStartMinutes),
            end: Self.civilTime(minutesPastMidnight: quietEndMinutes),
            policy: quietPolicyIsDrop ? .drop : .queue
        )
    }

    /// `HH:MM:SS`, which is what a `jiff::civil::Time` parses back from.
    ///
    /// The seam carries civil times as their ISO-8601 text — lossless in both
    /// directions — so a malformed string here would come back as a
    /// `BindingError.BadTime` at query time rather than at edit time. Building
    /// it from a clamped minute count is what makes that unreachable.
    static func civilTime(minutesPastMidnight minutes: Int) -> CivilTime {
        let wrapped = ((minutes % 1440) + 1440) % 1440
        return String(format: "%02d:%02d:00", wrapped / 60, wrapped % 60)
    }

    /// The same value as the user reads it, in their own locale.
    static func clockLabel(minutesPastMidnight minutes: Int) -> String {
        let wrapped = ((minutes % 1440) + 1440) % 1440
        var components = DateComponents()
        components.hour = wrapped / 60
        components.minute = wrapped % 60
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .current
        guard let date = calendar.date(from: components) else {
            return civilTime(minutesPastMidnight: wrapped)
        }
        return date.formatted(date: .omitted, time: .shortened)
    }

    /// What this device has already posted for the vault `device` belongs
    /// to: the core's `NotificationLedger`, as JSON, kept here because it is
    /// device state and never syncs. One per vault, keyed by this install's
    /// device id in it, so switching vaults does not post one vault's history
    /// as news in the other.
    func ledger(for device: String) -> String? {
        defaults.string(forKey: Key.ledger(device))
    }

    /// Keep the ledger the last re-plan returned, once its alerts are posted.
    func setLedger(_ json: String, for device: String) {
        defaults.set(json, forKey: Key.ledger(device))
    }

    /// The choices the quiet-hours pickers offer: every half hour.
    static let clockChoices = Array(stride(from: 0, to: 1440, by: 30))

    /// The lead times the picker offers, in minutes. `0` is the documented
    /// default and is a value rather than an absence.
    static let leadChoices = [0, 5, 10, 15, 30, 60]

    /// The `UserDefaults` keys an earlier build kept these under, and the
    /// ledger's, which stays there.
    enum Key {
        static let enabled = "notify.enabled"
        /// Which device reminded for the account, before every device did.
        /// Nothing reads it: it is handed to the migration to be deleted.
        static let primary = "notify.isPrimaryDevice"
        static let silenced = "notify.signedOut"
        static let leadMinutes = "notify.leadMinutes"
        static let quietEnabled = "notify.quietHours.enabled"
        static let quietStart = "notify.quietHours.startMinutes"
        static let quietEnd = "notify.quietHours.endMinutes"
        static let quietDrop = "notify.quietHours.drop"
        static func ledger(_ device: String) -> String { "notify.ledger.\(device)" }
        /// The old keys that held a `Bool`, and those that held an `Int`.
        static let legacyFlags = [enabled, primary, quietEnabled, quietDrop]
        static let legacyCounts = [leadMinutes, quietStart, quietEnd]
    }

    /// The core's preference keys these are read from and written to.
    enum Preference {
        static let enabled = "notifications.enabled"
        static let leadSeconds = "notifications.task_reminder.lead_s"
        static let quietWindow = "notifications.quiet_hours.window"
        static let quietPolicy = "notifications.quiet_hours.policy"
    }

    /// Which setting an edit changed.
    enum Edit { case enabled, lead, quiet }

    // MARK: - Through the core

    /// Bind to the vault that just opened: move what an earlier build left in
    /// `UserDefaults` into it, once, then read the preferences back.
    ///
    /// A migration the core refuses — a vault write refused while another
    /// device has not advertised `preferences.entity`, say — keeps the old
    /// keys, and the next bind tries again rather than dropping them.
    func bind(to bridge: CoreBridge) async {
        self.bridge = bridge
        errorMessage = nil
        do {
            try await migrateLegacyValues(into: bridge)
        } catch {
            errorMessage = error.localizedDescription
        }
        await reload(from: bridge)
    }

    /// Stop writing to the vault: it is closing.
    func unbind() {
        bridge = nil
    }

    /// Wait for the writes in flight to land.
    func saved() async {
        await writing?.value
    }

    /// Read the preferences back from `bridge`.
    ///
    /// Records a failure and never clears one: the caller clears
    /// ``errorMessage`` before the work this ends, so a migration refused
    /// just before a read that succeeds is still reported.
    private func reload(from bridge: CoreBridge) async {
        do {
            let read = try await bridge.notificationPolicy()
            // A vault switched to while this was reading is the one to show.
            guard self.bridge === bridge else { return }
            load(read)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    private func load(_ read: NotificationPolicyItem) {
        loading = true
        defer { loading = false }
        isEnabled = read.enabled
        leadMinutes = Int(read.taskLeadS / 60)
        if let window = read.quietHours {
            quietHoursEnabled = true
            quietStartMinutes = Self.minutes(window.start)
            quietEndMinutes = Self.minutes(window.end)
            quietPolicyIsDrop = window.policy == .drop
        } else {
            quietHoursEnabled = false
        }
    }

    /// Write one edit through the core, after the writes before it.
    private func save(_ edit: Edit) {
        guard !loading, let bridge else { return }
        let commands = commands(for: edit)
        let previous = writing
        writing = _Concurrency.Task { @MainActor [weak self] in
            await previous?.value
            self?.errorMessage = nil
            do {
                for command in commands { _ = try await bridge.submit(command) }
            } catch {
                self?.errorMessage = error.localizedDescription
            }
        }
    }

    /// The writes an edit makes, built from the values as they are now. Each
    /// goes to this device's overlay: the settings are this device's, and a
    /// value in the vault would push one device's quiet hours onto another.
    /// Quiet hours off, or a zero-width window, clears this device's window,
    /// so the account's — if it has one — applies again.
    func commands(for edit: Edit) -> [CoreCommand] {
        switch edit {
        case .enabled:
            return [.setPreference(key: Preference.enabled, value: .bool(value: isEnabled), target: .device)]
        case .lead:
            let seconds = UInt64(max(0, leadMinutes)) * 60
            let lead = PreferenceValue.uint(value: seconds)
            return [.setPreference(key: Preference.leadSeconds, value: lead, target: .device)]
        case .quiet:
            guard quietHoursEnabled, quietStartMinutes != quietEndMinutes else {
                return [.clearPreference(key: Preference.quietWindow, target: .device)]
            }
            let window = PreferenceValue.timeWindow(
                start: Self.civilTime(minutesPastMidnight: quietStartMinutes),
                end: Self.civilTime(minutesPastMidnight: quietEndMinutes)
            )
            let policy = PreferenceValue.text(value: quietPolicyIsDrop ? "drop" : "queue")
            return [
                .setPreference(key: Preference.quietWindow, value: window, target: .device),
                .setPreference(key: Preference.quietPolicy, value: policy, target: .device)
            ]
        }
    }

    /// The values an earlier build left in `UserDefaults`, as the core's
    /// migration takes them.
    func legacyValues() -> [LegacyDefault] {
        let flags = Key.legacyFlags.compactMap { key in
            (defaults.object(forKey: key) as? Bool).map { LegacyDefault(key: key, value: .bool(value: $0)) }
        }
        let counts = Key.legacyCounts.compactMap { key in
            (defaults.object(forKey: key) as? Int).map {
                LegacyDefault(key: key, value: .int(value: Int64($0)))
            }
        }
        return flags + counts
    }

    /// Hand the old values to the core's `migrate_legacy_defaults`, and delete
    /// each key it took once it has written them.
    private func migrateLegacyValues(into bridge: CoreBridge) async throws {
        let old = legacyValues()
        guard !old.isEmpty else { return }
        let report = try await bridge.migrateLegacyDefaults(old, directory: directory)
        for value in old where !report.unmapped.contains(value.key) {
            defaults.removeObject(forKey: value.key)
        }
    }

    /// Minutes past midnight of a civil time's `HH:MM[:SS]` text.
    static func minutes(_ time: CivilTime) -> Int {
        let parts = time.split(separator: ":").compactMap { Int($0) }
        guard parts.count >= 2 else { return 0 }
        return parts[0] * 60 + parts[1]
    }
}
