import Foundation

/// What a withdrawn removal says about the relay, and about a refusal.
extension DeviceListModel {
    /// Where the relay's reinstatement stands after `outcome`, as
    /// ``Withdrawal`` takes it. `read` runs only when the relay may have been
    /// told: a cancelled telling, or no report, leaves nothing to reverse. A
    /// failed read falls back to `clear`, the line that claims neither a
    /// queued request nor a refusal it did not see.
    static func relayAfterWithdrawal(
        _ outcome: CommandOutcome,
        read: () async throws -> RelayReinstatementKind
    ) async -> RelayReinstatementKind {
        guard outcome.withdrawal?.relayIntentCancelled == false else { return .clear }
        return (try? await read()) ?? .clear
    }

    /// Where the relay's reinstatement of a listed device stands. A failed
    /// read is `clear`, so the list never marks a queued request or a refusal
    /// it did not see. The core answers `clear` for a device the account calls
    /// removed, which already carries its own mark.
    static func relayOnRow(
        read: () async throws -> RelayReinstatementKind
    ) async -> RelayReinstatementKind {
        (try? await read()) ?? .clear
    }

    /// The features whose gate can refuse a withdrawal: `core.revoke_withdraw`
    /// for a device's own removal, `core.revoke_withdraw_authority` for one
    /// the account identity made, which the identity key's holder may
    /// withdraw.
    nonisolated static let withdrawalFeatures: Set<String> = [
        "core.revoke_withdraw", "core.revoke_withdraw_authority"
    ]

    /// What to show for a withdrawal the core refused.
    ///
    /// The feature gate's refusal (ADR-0056 §7) crosses the seam as
    /// `BindingError.FeatureUnsupportedByDevices`, and `featureRefusal` reads
    /// the feature and the devices to update out of its message. The user is
    /// told how many, then each on its own line by the name `rows` gives it
    /// beside its id, or by its id alone where the list does not hold it, as
    /// `sunrise device withdraw` lists them. Anything else falls back to the core's own words: never to a
    /// claim that the removal was withdrawn.
    nonisolated static func withdrawalRefusal(_ error: Error, rows: [DeviceRow]) -> String {
        guard case let .FeatureUnsupportedByDevices(message)? = error as? BindingError,
              let refusal = featureRefusal(message: message),
              withdrawalFeatures.contains(refusal.feature)
        else { return error.localizedDescription }
        // The id as the row shows it, so the line can be matched to a row.
        let names = refusal.devices.map { id in
            let shown = String(id.prefix(16))
            return rows.first { $0.deviceID == id }.map { "\($0.nickname) (\(shown))" } ?? shown
        }
        return ([L10n.Devices.withdrawAwaitsUpdate(count: refusal.devices.count)] + names)
            .joined(separator: "\n")
    }
}
