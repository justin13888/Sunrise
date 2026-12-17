import Foundation
import Testing

@testable import Sunrise

/// Which app a build is, read from its Info.plist (`AppIdentity`).
///
/// The point of the type is that a Debug build never names the Release app's
/// data, so what these pin is both halves: the values come from the bundle,
/// and a bundle that says nothing usable is the Release app it always was.
struct AppIdentityTests {
    @Test
    func theValuesComeFromTheInfoDictionary() {
        let identity = AppIdentity(infoDictionary: [
            AppIdentity.prefixKey: "net.justinchung.sunrise.dev",
            AppIdentity.dataDirectoryKey: "Sunrise Dev",
            AppIdentity.configDirectoryKey: "sunrise-dev"
        ])
        #expect(identity.prefix == "net.justinchung.sunrise.dev")
        #expect(identity.dataDirectory == "Sunrise Dev")
        #expect(identity.configDirectory == "sunrise-dev")
        #expect(identity.scoped("vault-root") == "net.justinchung.sunrise.dev.vault-root")
        #expect(identity.supportDirectory.lastPathComponent == "Sunrise Dev")
        #expect(identity.logDirectory.lastPathComponent == "Sunrise Dev")
        #expect(identity.logDirectory.deletingLastPathComponent().lastPathComponent == "Logs")
    }

    @Test
    func missingKeysFallBackToTheReleaseApp() {
        let identity = AppIdentity(infoDictionary: [:])
        #expect(identity == AppIdentity.release)
        #expect(identity.prefix == "net.justinchung.sunrise")
        #expect(identity.dataDirectory == "Sunrise")
        #expect(identity.configDirectory == "sunrise")
        #expect(identity.scoped("vault-root") == "net.justinchung.sunrise.vault-root")
    }

    /// Each key falls back on its own: one present value is not discarded for
    /// another's absence.
    @Test
    func eachKeyFallsBackOnItsOwn() {
        let identity = AppIdentity(infoDictionary: [AppIdentity.dataDirectoryKey: "Sunrise Dev"])
        #expect(identity.prefix == AppIdentity.release.prefix)
        #expect(identity.dataDirectory == "Sunrise Dev")
        #expect(identity.configDirectory == AppIdentity.release.configDirectory)
    }

    /// An empty value, one of the wrong type, an unexpanded build setting, or
    /// a folder that climbs out of Application Support is not an identity.
    @Test
    func unusableValuesFallBackToTheReleaseApp() {
        for info: [String: Any] in [
            [AppIdentity.prefixKey: "", AppIdentity.dataDirectoryKey: "", AppIdentity.configDirectoryKey: ""],
            [AppIdentity.prefixKey: 1, AppIdentity.dataDirectoryKey: true, AppIdentity.configDirectoryKey: 2],
            [
                AppIdentity.prefixKey: "$(SUNRISE_IDENTITY_PREFIX)",
                AppIdentity.dataDirectoryKey: "..",
                AppIdentity.configDirectoryKey: "../etc"
            ],
            [AppIdentity.prefixKey: "net.example.", AppIdentity.dataDirectoryKey: "a/b"]
        ] {
            #expect(AppIdentity(infoDictionary: info) == AppIdentity.release)
        }
    }

    /// The test host is a Debug build, which is Sunrise Dev: its Keychain
    /// services and data folder are not the Release app's.
    #if DEBUG
    @Test @MainActor
    func theDebugHostIsSunriseDev() {
        let current = AppIdentity.current
        #expect(current.prefix == "net.justinchung.sunrise.dev")
        #expect(current.dataDirectory == "Sunrise Dev")
        #expect(current.configDirectory == "sunrise-dev")
        #expect(KeychainVaultRootStore.service == "net.justinchung.sunrise.dev.vault-root")
        #expect(AppSettings.standardDirectory.lastPathComponent == "Sunrise Dev")
        #expect(Bundle.main.bundleIdentifier == current.prefix)
    }
    #endif
}
