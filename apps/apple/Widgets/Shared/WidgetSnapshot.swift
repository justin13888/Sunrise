import Foundation
#if os(macOS)
import Security
#endif

/// What the widgets draw: the head of Today, and of each stream, as the app
/// last read them.
///
/// **A projection, not a cache of the vault.** The widget extension never
/// opens the vault. It could not: the core holds the vault lock for as long as
/// the app runs, the vault root lives in the app's Keychain items, and a
/// widget's memory ceiling is far below what `Core::open` needs. So the app
/// reads Today through the ordinary seam, projects the few fields a glance
/// needs into this value, and writes it into the App Group container the
/// extension can read. Everything the widget knows is here, and nothing else
/// leaves the SQLCipher vault — see `docs/07-clients/mobile-ios.md`
/// §Widgets for what that costs and why it is bounded.
///
/// Compiled into both apps *and* both widget extensions, so it may import
/// system frameworks and nothing else: no seam types, no SwiftUI, no
/// `DeepLink`. The
/// links a row opens are therefore carried as finished URLs the app built with
/// `DeepLink.url`, rather than re-derived here from a second copy of the
/// scheme.
struct WidgetSnapshot: Codable, Equatable, Sendable {
    /// Bumped whenever a field changes meaning. A widget that reads a snapshot
    /// written by a different version treats it as absent, which draws "open
    /// Sunrise" rather than a misread.
    ///
    /// 2 added ``streams``, for the Stream tile. 3 took the core's four groups
    /// of Today in place of three sections, and ``late`` for ``overdue``.
    static let currentVersion = 3

    /// How many rows the snapshot carries, for Today and for each stream. The
    /// large family draws the most, and the rest are cut from here — which is
    /// also the ceiling on how many titles of one list ever leave the vault.
    static let rowLimit = 8

    /// How many streams the snapshot carries, in the core's stream order.
    ///
    /// The ceiling on what the Stream tile's picker can offer, and with
    /// ``rowLimit`` the ceiling on how many titles leave the vault for it:
    /// every stream is one more query on each publish and up to eight more
    /// plaintext titles, so the set is bounded rather than the whole vault.
    static let streamLimit = 12

    /// The head of Today, in the order the core returned it.
    struct Row: Codable, Equatable, Sendable, Identifiable {
        /// The task's `EntityRef`.
        let id: String
        let title: String
        let section: Section
        /// `sunrise://task/<id>?action=open`, built by the app.
        let link: URL?
    }

    /// Which part of Today a row sits in: the core's group
    /// (`CoreQuery.todayView`), copied here as data, because a widget
    /// re-deriving it from a timestamp would disagree with the list behind
    /// it.
    enum Section: String, Codable, Sendable {
        case planned
        case carriedOver
        case dueToday
        case late
    }

    var version = WidgetSnapshot.currentVersion
    /// When the app wrote this, as Unix milliseconds. The Home Screen sizes
    /// print it as a relative time: the spec asks for the stamp, because a
    /// widget cannot say how stale it is any other way.
    var writtenAtMs: Int64
    /// Every open task in Today, not just the rows carried.
    var outstanding: Int
    var late: Int
    /// At most ``rowLimit``.
    var rows: [Row]
    /// The streams the Stream tile can show: at most ``streamLimit``, none
    /// archived, in the order the core lists them.
    var streams: [StreamTile] = []

    /// One stream, as the Stream tile draws it: its open tasks, in the order
    /// `Query::StreamTasks` returns them.
    struct StreamTile: Codable, Equatable, Sendable, Identifiable {
        /// The stream's `EntityRef`. What the widget's configuration stores.
        let id: String
        let name: String
        /// Every open task in the stream, not just the rows carried.
        let outstanding: Int
        /// At most ``WidgetSnapshot/rowLimit``.
        let rows: [Item]

        /// One open task. No section: a stream is not split the way Today is.
        struct Item: Codable, Equatable, Sendable, Identifiable {
            /// The task's `EntityRef`.
            let id: String
            let title: String
            /// `sunrise://task/<id>?action=open`, built by the app.
            let link: URL?
        }
    }

    /// The stream a Stream tile was configured with, or `nil` when the
    /// snapshot does not carry it: archived, deleted, or past ``streamLimit``.
    func stream(_ id: String) -> StreamTile? {
        streams.first { $0.id == id }
    }

    /// Whether two snapshots draw the same widget.
    ///
    /// Everything but the stamp, which is why every field here is one some
    /// size draws: a field no view reads would spend a reload on a change
    /// nobody sees, and carry one more thing out of the vault for nothing.
    /// That is why there is no Inbox count. The app writes — and asks WidgetKit to
    /// reload, which iOS budgets — only when this is false, so a burst of
    /// changes that leaves Today as it was costs nothing.
    func drawsTheSameAs(_ other: WidgetSnapshot) -> Bool {
        var stamped = other
        stamped.writtenAtMs = writtenAtMs
        return self == stamped
    }
}

/// Where the snapshot lives, and the only code that touches that file.
///
/// A directory rather than a hard-coded App Group lookup, so a test can hand it
/// a scratch directory and the app can hand it the group container.
struct WidgetSnapshotStore: Sendable {
    static let fileName = "widget-snapshot.json"

    /// The `Info.plist` key both the app and the extension carry, holding the
    /// App Group identifier `project.yml` gave them.
    ///
    /// Read from the bundle rather than written here, because it differs by
    /// platform and by signing team: iOS requires a `group.` identifier, and a
    /// Developer ID Mac app needs one prefixed with its team to be granted it
    /// with no provisioning profile. `project.yml` is where both are spelled,
    /// next to the entitlement that grants them.
    static let groupInfoKey = "SunriseAppGroup"

    let directory: URL

    var file: URL { directory.appending(path: Self.fileName) }

    /// The store in this process's App Group container, or `nil` when the
    /// bundle declares no group or the process was not granted it.
    ///
    /// **Granted, not merely named.** iOS enforces that itself: its
    /// `containerURL` answers `nil` to a process without the entitlement.
    /// macOS answers with a path either way, so there the grant is read off
    /// this process's own signature (``isGranted(_:)``). That keeps a build
    /// with no entitlements (`mise run macos-app` signs nothing), or one
    /// signed ad hoc (a Debug Run, `macos-uitest`), out of a group container
    /// macOS would not let it into without asking — which is also the
    /// container a signed, installed Sunrise's widgets read.
    static func appGroup(bundle: Bundle = .main) -> WidgetSnapshotStore? {
        guard let group = bundle.object(forInfoDictionaryKey: groupInfoKey) as? String,
              !group.isEmpty,
              isGranted(group),
              let directory = FileManager.default.containerURL(
                  forSecurityApplicationGroupIdentifier: group
              ) else { return nil }
        return WidgetSnapshotStore(directory: directory)
    }

    /// Whether macOS lets this process into `group`'s container without
    /// asking. Always `true` on iOS, where `containerURL` is the check.
    ///
    /// Entitled is not enough on macOS. Since macOS 15 a process that opens
    /// `~/Library/Group Containers/<group>` gets in silently only when the
    /// group is *validated*: prefixed with the team that signed it (what a
    /// Developer ID build carries, ``groupInfoKey``) or authorised by a
    /// provisioning profile. Every other opener makes the system ask the user
    /// whether "Sunrise" may "access data from other apps". A team-less build
    /// is signed ad hoc with the bare `net.justinchung.sunrise.dev` group, so it is never
    /// validated, and each rebuild is a new signature the answer does not
    /// carry over to: the question came back on every Debug Run and UI-test
    /// pass. Such a build has no widgets worth feeding (its extension is
    /// refused the same way), so it publishes nothing instead.
    static func isGranted(_ group: String) -> Bool {
        #if os(macOS)
        guard let task = SecTaskCreateFromSelf(nil),
              let value = SecTaskCopyValueForEntitlement(
                  task,
                  "com.apple.security.application-groups" as CFString,
                  nil
              ),
              let groups = value as? [String] else { return false }
        return isValidated(group, entitled: groups, team: signingTeam())
        #else
        // `containerURL` is the check on iOS; see above.
        return true
        #endif
    }

    /// The macOS rule ``isGranted(_:)`` applies, apart from reading the
    /// process: `group` is among the `entitled` groups and carries the
    /// prefix of the `team` that signed the process. With no team (ad hoc or
    /// unsigned) nothing is validated.
    static func isValidated(_ group: String, entitled: [String], team: String?) -> Bool {
        guard entitled.contains(group), let team, !team.isEmpty else { return false }
        return group.hasPrefix(team + ".")
    }

    #if os(macOS)
    /// The team identifier in this process's code signature, or `nil` for an
    /// ad hoc or unsigned build.
    static func signingTeam() -> String? {
        var code: SecCode?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code else { return nil }
        var staticCode: SecStaticCode?
        guard SecCodeCopyStaticCode(code, [], &staticCode) == errSecSuccess,
              let staticCode else { return nil }
        var info: CFDictionary?
        guard SecCodeCopySigningInformation(
            staticCode,
            SecCSFlags(rawValue: kSecCSSigningInformation),
            &info
        ) == errSecSuccess,
            let info = info as? [String: Any] else { return nil }
        return info[kSecCodeInfoTeamIdentifier as String] as? String
    }
    #endif

    /// The snapshot on disk, or `nil` for none, an unreadable one, or one
    /// from a different ``WidgetSnapshot/currentVersion``.
    func read() -> WidgetSnapshot? {
        guard let data = try? Data(contentsOf: file),
              let snapshot = try? JSONDecoder().decode(WidgetSnapshot.self, from: data),
              snapshot.version == WidgetSnapshot.currentVersion else { return nil }
        return snapshot
    }

    /// Replace the snapshot, atomically.
    ///
    /// On iOS the file stays readable after the first unlock since boot, and
    /// not before: a Lock Screen widget has to draw while the phone is
    /// locked, and `.complete` would make it unreadable at exactly that
    /// moment. What it guards is the gap between boot and the first unlock,
    /// which is the class the rest of an iOS app's files are in by default.
    func write(_ snapshot: WidgetSnapshot) throws {
        try FileManager.default.createDirectory(
            at: directory,
            withIntermediateDirectories: true
        )
        let data = try JSONEncoder().encode(snapshot)
        #if os(iOS)
        try data.write(to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        #else
        try data.write(to: file, options: .atomic)
        #endif
    }

    /// Remove the snapshot. Called whenever no vault is open, so that locking
    /// Sunrise, signing out or switching vaults takes the titles off the Home
    /// Screen too. Absent already is success.
    func erase() throws {
        do {
            try FileManager.default.removeItem(at: file)
        } catch CocoaError.fileNoSuchFile {
            return
        }
    }
}
