import MapKit
import SwiftUI

/// The Place editor: a name, a point picked on the map, from a search
/// result or from one "use my current location" fix, a radius, and a label.
///
/// No reverse geocoding, anywhere: a picked point stays a point, and the
/// label is the user's text or the search result's own.
struct PlaceEditorSheet: View {
    @Bindable var editor: PlaceEditorModel
    /// One fix, or `nil` where this device has no region manager.
    let locate: (@MainActor () async -> ApproxPosition?)?
    /// Writes the place; `false` keeps the sheet up.
    let save: @MainActor () async -> Bool

    @Environment(\.dismiss) private var dismiss
    @State private var camera: MapCameraPosition = .automatic
    @State private var query = ""
    @State private var results: [SearchResult] = []
    @State private var locating = false
    @State private var noLocation = false

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField(L10n.Places.name, text: $editor.name)
                        .accessibilityIdentifier("places.editor.name")
                }
                Section {
                    searchField
                    ForEach(results) { result in
                        Button {
                            editor.choose(
                                name: result.name,
                                address: result.address,
                                latitude: result.latitude,
                                longitude: result.longitude
                            )
                            results = []
                            recenter()
                        } label: {
                            VStack(alignment: .leading) {
                                Text(result.name ?? result.address ?? "")
                                if let address = result.address, result.name != nil {
                                    Text(address).font(.caption).foregroundStyle(.secondary)
                                }
                            }
                        }
                        .buttonStyle(.plain)
                    }
                    if let locate {
                        Button(L10n.Places.useCurrentLocation, systemImage: "location") {
                            Task { await useCurrentLocation(locate) }
                        }
                        .disabled(locating)
                    }
                    if noLocation {
                        Text(L10n.Places.noLocation).font(.caption).foregroundStyle(.secondary)
                    }
                }
                Section {
                    map
                        .frame(minHeight: 240)
                    Text(L10n.Places.mapHint).font(.caption).foregroundStyle(.secondary)
                    VStack(alignment: .leading) {
                        Text(L10n.Places.radius(metres: String(editor.radiusM)))
                        Slider(value: radius, in: radiusBounds, step: 10)
                    }
                }
                Section {
                    TextField(L10n.Places.label, text: $editor.addressLabel)
                    Text(L10n.Places.labelCaption).font(.caption).foregroundStyle(.secondary)
                }
            }
            .formStyle(.grouped)
            .navigationTitle(editor.isEditing ? L10n.Places.edit : L10n.Places.add)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.Action.cancel) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(L10n.Action.save) {
                        Task { if await save() { dismiss() } }
                    }
                    .disabled(!editor.canSave)
                    .accessibilityIdentifier("places.editor.save")
                }
            }
            .onAppear(perform: recenter)
        }
        #if os(macOS)
        .frame(minWidth: 480, minHeight: 600)
        #endif
    }

    private var searchField: some View {
        HStack {
            TextField(L10n.Places.search, text: $query)
                .onSubmit { Task { await search() } }
            Button(L10n.Places.searchButton, systemImage: "magnifyingglass") {
                Task { await search() }
            }
            .labelStyle(.iconOnly)
            .disabled(query.trimmed.isEmpty)
        }
    }

    private var map: some View {
        MapReader { proxy in
            Map(position: $camera) {
                if let center = coordinate {
                    Marker(editor.name.trimmed.isEmpty ? L10n.Places.title : editor.name, coordinate: center)
                    MapCircle(center: center, radius: Double(editor.radiusM))
                        .foregroundStyle(.tint.opacity(0.2))
                        .stroke(.tint, lineWidth: 1)
                }
            }
            .onTapGesture(coordinateSpace: .local) { point in
                guard let picked = proxy.convert(point, from: .local) else { return }
                editor.pick(latitude: picked.latitude, longitude: picked.longitude)
            }
        }
    }

    private var coordinate: CLLocationCoordinate2D? {
        editor.point.map {
            CLLocationCoordinate2D(
                latitude: PlaceGeometry.degrees($0.latE7),
                longitude: PlaceGeometry.degrees($0.lonE7)
            )
        }
    }

    private var radiusBounds: ClosedRange<Double> {
        Double(PlaceGeometry.radiusRange.lowerBound)...Double(PlaceGeometry.radiusRange.upperBound)
    }

    private var radius: Binding<Double> {
        Binding(
            get: { Double(editor.radiusM) },
            set: { editor.radiusM = UInt32(clamping: Int($0.rounded())) }
        )
    }

    private func recenter() {
        guard let center = coordinate else { return }
        let span = Double(editor.radiusM) * 6
        camera = .region(
            MKCoordinateRegion(center: center, latitudinalMeters: span, longitudinalMeters: span)
        )
    }

    private func useCurrentLocation(_ locate: @MainActor () async -> ApproxPosition?) async {
        locating = true
        defer { locating = false }
        guard let here = await locate() else {
            noLocation = true
            return
        }
        noLocation = false
        editor.pick(latitude: PlaceGeometry.degrees(here.latE7), longitude: PlaceGeometry.degrees(here.lonE7))
        recenter()
    }

    /// A text search. The query goes to Apple's search service, as any map
    /// search does; the point it returns comes back with its own text, and
    /// nothing is looked up from a point.
    private func search() async {
        let text = query.trimmed
        guard !text.isEmpty else { return }
        let request = MKLocalSearch.Request()
        request.naturalLanguageQuery = text
        do {
            let response = try await MKLocalSearch(request: request).start()
            results = response.mapItems.prefix(8).map(SearchResult.init(item:))
        } catch {
            results = []
        }
    }
}

/// One search result, reduced to what the editor takes from it.
private struct SearchResult: Identifiable {
    let id = UUID()
    let name: String?
    let address: String?
    let latitude: Double
    let longitude: Double

    init(item: MKMapItem) {
        name = item.name
        address = item.address?.shortAddress ?? item.address?.fullAddress
        latitude = item.location.coordinate.latitude
        longitude = item.location.coordinate.longitude
    }
}
