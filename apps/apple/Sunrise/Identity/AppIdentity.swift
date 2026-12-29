import Foundation

/// Which app this build is: Sunrise, or the Debug build "Sunrise Dev".
///
/// The two are separate apps on one machine (`SUNRISE_IDENTITY_PREFIX` in
/// `apps/apple/project.yml`), and everything that names the app's data — its
/// folder under Application Support, its Keychain services, its own
/// `UserDefaults` keys, its saved-views file — is derived from here, so a
/// Debug build never reaches the Release app's vault. `project.yml` writes the
/// values into the bundle's Info.plist; this type reads them.
///
/// Every value falls back to the Release identity when its key is missing,
/// empty or unusable. That is what an app built before these keys existed was,
/// and it is the direction that keeps an installed Release app on the data it
/// already has.
struct AppIdentity: Equatable, Sendable {
    /// Info.plist keys, as `project.yml` spells them.
    static let prefixKey = "SunriseIdentityPrefix"
    static let dataDirectoryKey = "SunriseDataDirectory"
    static let configDirectoryKey = "SunriseConfigDirectory"

    /// The Release app's identity, which every fallback is.
    static let release = AppIdentity(
        prefix: "net.justinchung.sunrise",
        dataDirectory: "Sunrise", // i18n-exempt: a folder name
        configDirectory: "sunrise"
    )

    /// The bundle identifier, and the stem of every Keychain service and
    /// `UserDefaults` key the app owns: `net.justinchung.sunrise`, or
    /// `net.justinchung.sunrise.dev` on Debug.
    let prefix: String
    /// The folder under Application Support: `Sunrise`, or `Sunrise Dev`.
    let dataDirectory: String
    /// The folder under `~/.config` (or `$XDG_CONFIG_HOME`) holding the saved
    /// views the CLI shares: `sunrise`, or `sunrise-dev`, which is the debug
    /// CLI's.
    let configDirectory: String

    /// This process's identity, read once from its own bundle.
    static let current = AppIdentity(infoDictionary: Bundle.main.infoDictionary ?? [:])

    init(prefix: String, dataDirectory: String, configDirectory: String) {
        self.prefix = prefix
        self.dataDirectory = dataDirectory
        self.configDirectory = configDirectory
    }

    /// The identity `info` declares, key by key, with the Release value for
    /// each key that is missing or unusable.
    init(infoDictionary info: [String: Any]) {
        func value(_ key: String, _ fallback: String, valid: (String) -> Bool) -> String {
            guard let found = info[key] as? String, valid(found) else { return fallback }
            return found
        }
        let release = Self.release
        self.init(
            prefix: value(Self.prefixKey, release.prefix, valid: Self.isUsablePrefix),
            dataDirectory: value(
                Self.dataDirectoryKey, release.dataDirectory, valid: Self.isUsableFolder
            ),
            configDirectory: value(
                Self.configDirectoryKey, release.configDirectory, valid: Self.isUsableFolder
            )
        )
    }

    /// `name` under this app's prefix: a Keychain service or `UserDefaults`
    /// key no other build of the app shares.
    func scoped(_ name: String) -> String {
        "\(prefix).\(name)"
    }

    /// `~/Library/Application Support/<dataDirectory>`, which holds the vaults
    /// and the settings files.
    var supportDirectory: URL {
        URL.applicationSupportDirectory.appending(path: dataDirectory)
    }

    /// `~/Library/Logs/<dataDirectory>`, which holds the core's log
    /// (`init_logging`): `Sunrise` or `Sunrise Dev`, beside the Release app's
    /// `installs.log`. The Mac app is not sandboxed (ADR-0031), so on macOS
    /// that is the user's own `~/Library/Logs`, where Console.app lists it; on
    /// iOS it is the `Library/Logs` of the app's container.
    var logDirectory: URL {
        URL.libraryDirectory.appending(path: "Logs").appending(path: dataDirectory)
    }

    /// Reverse-DNS: non-empty, and nothing a Keychain service or defaults key
    /// would not carry.
    private static func isUsablePrefix(_ prefix: String) -> Bool {
        !prefix.isEmpty && !prefix.hasPrefix(".") && !prefix.hasSuffix(".") && prefix.allSatisfy {
            $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "." || $0 == "-")
        }
    }

    /// One path component: a value with a `/` or a `..` in it would put the
    /// vault somewhere this type does not name.
    private static func isUsableFolder(_ name: String) -> Bool {
        !name.isEmpty && name != "." && name != ".." && !name.contains("/") && !name.contains(":")
    }
}
