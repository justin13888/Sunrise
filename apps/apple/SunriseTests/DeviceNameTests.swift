import Foundation
import Testing

@testable import Sunrise

/// This device's name (#1383): the name a vault is created under, and the
/// rename in Settings, against a real vault over the real seam.
///
/// Compiled into `SunriseTests` and `SunriseiOSTests` alike, as
/// `DeviceListModelTests` is.
@MainActor
struct DeviceNameTests {
    /// The name is editable on a vault that founded its account, and a rename
    /// reaches the certificate and the row.
    @Test
    func theFoundingDeviceRenamesItself() async throws {
        let vault = try await TestVault()
        let model = DeviceListModel(bridge: vault.bridge)
        await model.refresh()
        #expect(model.canRenameThisDevice)
        #expect(!model.thisDeviceName.isEmpty)

        await model.renameThisDevice(to: "  Desk Mac ")
        #expect(model.renameError == nil)
        #expect(model.thisDeviceName == "Desk Mac")
        #expect(await vault.bridge.deviceNickname() == "Desk Mac")
        #expect(model.rows.first { $0.isThisDevice }?.nickname == "Desk Mac")

        // A blank field puts the name back; an over-long one is refused
        // before it reaches the core.
        await model.renameThisDevice(to: "   ")
        #expect(model.thisDeviceName == "Desk Mac")
        await model.renameThisDevice(to: String(repeating: "x", count: 65))
        #expect(model.renameError == L10n.Devices.renameTooLong)
        #expect(model.thisDeviceName == "Desk Mac")
        await vault.bridge.shutdown()
    }

    /// A host name is fitted to what a certificate carries rather than failing
    /// the vault's creation or a pairing.
    @Test
    func aDerivedNicknameIsFitted() {
        #expect(Platform.fittedNickname("  Studio Mac \n") == "Studio Mac")
        #expect(Platform.fittedNickname("   ") == "Sunrise device")
        let long = Platform.fittedNickname(String(repeating: "é", count: 40))
        #expect(long == String(repeating: "é", count: 32))
        #expect(long.utf8.count <= Platform.maxNicknameBytes)
    }
}
