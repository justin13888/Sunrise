import Foundation

/// The Place editor's state: a name, a point, a radius and a label.
///
/// A point is set only by an explicit act (`docs/02-domain/places.md`
/// §Commands): a pick on the map, a search result chosen, or "use my current
/// location" tapped once. Nothing here reverse-geocodes: the label is what
/// the user typed or the search result's own text, because turning a point
/// into an address would send the point to a geocoding service.
@MainActor
@Observable
final class PlaceEditorModel: Identifiable {
    /// The place being edited, or `nil` for a new one.
    let original: PlaceItem?

    var name: String
    /// Degrees; `nil` until a point is chosen.
    var latitude: Double?
    var longitude: Double?
    var radiusM: UInt32
    /// Display text only.
    var addressLabel: String

    init(editing original: PlaceItem? = nil) {
        self.original = original
        name = original?.name ?? ""
        latitude = original.map { PlaceGeometry.degrees($0.latE7) }
        longitude = original.map { PlaceGeometry.degrees($0.lonE7) }
        radiusM = original?.radiusM ?? PlaceGeometry.defaultRadiusM
        addressLabel = original?.addressLabel ?? ""
    }

    /// Whether this edits an existing place.
    var isEditing: Bool { original != nil }

    /// The point, when one is chosen and valid.
    var point: ApproxPosition? {
        guard let latitude, let longitude,
              PlaceGeometry.isValid(latitude: latitude, longitude: longitude) else { return nil }
        return ApproxPosition(latitude: latitude, longitude: longitude)
    }

    /// Whether the core would accept what is entered.
    var canSave: Bool {
        !name.trimmed.isEmpty && point != nil && PlaceGeometry.radiusRange.contains(radiusM)
    }

    /// Set the point from a map pick, or from "use my current location".
    func pick(latitude: Double, longitude: Double) {
        self.latitude = latitude
        self.longitude = longitude
    }

    /// Take a search result: its point, its name where the place has none
    /// yet, and its own address text as the label. The text came with the
    /// result; nothing is looked up from the point.
    func choose(name resultName: String?, address: String?, latitude: Double, longitude: Double) {
        pick(latitude: latitude, longitude: longitude)
        if name.trimmed.isEmpty, let resultName, !resultName.trimmed.isEmpty {
            name = resultName.trimmed
        }
        if let address, !address.trimmed.isEmpty {
            addressLabel = address.trimmed
        }
    }

    /// The write this editor makes: a create, an edit of the fields that
    /// changed, or `nil` when it cannot save or nothing changed.
    func command() -> CoreCommand? {
        guard canSave, let point else { return nil }
        let label = addressLabel.trimmed
        guard let original else {
            return .createPlace(draft: PlaceDraftIn(
                name: name.trimmed,
                latE7: point.latE7,
                lonE7: point.lonE7,
                radiusM: radiusM,
                addressLabel: label.isEmpty ? nil : label
            ))
        }
        var edit = PlaceEdit(
            name: nil, latE7: nil, lonE7: nil, radiusM: nil,
            addressLabel: nil, clearAddressLabel: false
        )
        if name.trimmed != original.name { edit.name = name.trimmed }
        if point.latE7 != original.latE7 { edit.latE7 = point.latE7 }
        if point.lonE7 != original.lonE7 { edit.lonE7 = point.lonE7 }
        if radiusM != original.radiusM { edit.radiusM = radiusM }
        if label != (original.addressLabel ?? "") {
            if label.isEmpty { edit.clearAddressLabel = true } else { edit.addressLabel = label }
        }
        let unchanged = edit.name == nil && edit.latE7 == nil && edit.lonE7 == nil
            && edit.radiusM == nil && edit.addressLabel == nil && !edit.clearAddressLabel
        return unchanged ? nil : .updatePlace(id: original.id, edit: edit)
    }
}
