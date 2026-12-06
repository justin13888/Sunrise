import Foundation

/// The Place editor's state: a name, a point, a radius and a label.
///
/// A point is set only by an explicit act (`docs/02-domain/places.md`
/// §Commands): a pick on the map, a search result chosen, or "use my current
/// location" tapped once. Nothing here reverse-geocodes: the label is what
/// the user typed or the search result's own text, because turning a point
/// into an address would send the point to a geocoding service.
///
/// The fields are the sheet's, bound to its controls; what they mean is the
/// core's (`sunrise_client_core::places::editor`): whether they can be saved,
/// what a search result changes, and the write a save makes.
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
        let form = placeEditorForm(original: original)
        name = form.name
        latitude = form.latitude
        longitude = form.longitude
        radiusM = form.radiusM
        addressLabel = form.addressLabel
    }

    /// Whether this edits an existing place.
    var isEditing: Bool { original != nil }

    /// What the sheet holds, as the core reads it.
    private var form: PlaceEditorForm {
        get {
            PlaceEditorForm(
                name: name, latitude: latitude, longitude: longitude,
                radiusM: radiusM, addressLabel: addressLabel
            )
        }
        set {
            name = newValue.name
            latitude = newValue.latitude
            longitude = newValue.longitude
            radiusM = newValue.radiusM
            addressLabel = newValue.addressLabel
        }
    }

    /// The point, when one is chosen and valid.
    var point: ApproxPosition? { placeEditorPoint(form: form) }

    /// Whether the core would accept what is entered.
    var canSave: Bool { placeEditorCanSave(form: form) }

    /// Set the point from a map pick, or from "use my current location".
    func pick(latitude: Double, longitude: Double) {
        self.latitude = latitude
        self.longitude = longitude
    }

    /// Take a search result: its point, its name where the place has none
    /// yet, and its own address text as the label. The text came with the
    /// result; nothing is looked up from the point.
    func choose(name resultName: String?, address: String?, latitude: Double, longitude: Double) {
        form = placeEditorChoose(
            form: form, name: resultName, address: address,
            latitude: latitude, longitude: longitude
        )
    }

    /// The write this editor makes: a create, an edit of the fields that
    /// changed, or `nil` when it cannot save or nothing changed.
    func command() -> CoreCommand? {
        switch placeEditorWrite(form: form, original: original) {
        case let .create(draft)?: .createPlace(draft: draft)
        case let .update(id, edit)?: .updatePlace(id: id, edit: edit)
        case nil: nil
        }
    }
}
