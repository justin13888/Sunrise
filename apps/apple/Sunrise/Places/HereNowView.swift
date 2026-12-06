import SwiftUI

/// "Here now" and the places, in one sheet: the tasks the place the user is
/// at satisfies, whether this device is watching places, and the catalogue.
struct HereNowSheet: View {
    @State private var model: HereNowModel

    @Environment(\.dismiss) private var dismiss

    init(bridge: CoreBridge, monitor: PlaceMonitor?) {
        _model = State(initialValue: HereNowModel(bridge: bridge, monitor: monitor))
    }

    var body: some View {
        NavigationStack {
            HereNowView(model: model)
                .navigationTitle(L10n.Places.title)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button(L10n.Action.done) { dismiss() }
                    }
                }
        }
        #if os(macOS)
        .frame(minWidth: 520, minHeight: 520)
        #endif
    }
}

struct HereNowView: View {
    let model: HereNowModel

    @State private var editing: PlaceEditorModel?
    @State private var deleting: PlaceItem?

    var body: some View {
        List {
            if let monitor = model.monitor {
                Section {
                    MonitoringRow(monitor: monitor)
                }
            }
            Section(L10n.Places.hereNowHeader) {
                if model.hereNow.isEmpty {
                    Text(L10n.Places.hereNowEmpty)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(model.hereNow, id: \.id) { task in
                        Text(task.title)
                            .accessibilityIdentifier("places.here.\(task.id)")
                    }
                }
            }
            Section(L10n.Places.placesHeader) {
                if model.places.isEmpty {
                    Text(L10n.Places.placesEmpty)
                        .foregroundStyle(.secondary)
                }
                ForEach(model.places, id: \.id) { place in
                    placeRow(place)
                }
                Button(L10n.Places.add, systemImage: "plus") {
                    editing = PlaceEditorModel()
                }
                .accessibilityIdentifier("places.add")
            }
            if let message = model.errorMessage {
                Section {
                    Text(message).foregroundStyle(.red)
                }
            }
        }
        .task(id: model.monitor?.presenceRevision) { await model.refresh() }
        .sheet(item: $editing) { editor in
            PlaceEditorSheet(editor: editor, locate: model.monitor?.currentPosition) {
                await model.save(editor)
            }
        }
        .confirmationDialog(
            deleting.map { L10n.Places.deleteConfirm(place: $0.name) } ?? "",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            presenting: deleting
        ) { place in
            Button(L10n.Places.delete, role: .destructive) {
                Task { await model.delete(place) }
            }
        } message: { _ in
            Text(L10n.Places.deleteMessage)
        }
    }

    private func placeRow(_ place: PlaceItem) -> some View {
        Button {
            editing = PlaceEditorModel(editing: place)
        } label: {
            VStack(alignment: .leading, spacing: 2) {
                Text(place.name)
                Text(caption(for: place))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .contextMenu {
            Button(L10n.Places.edit, systemImage: "pencil") { editing = PlaceEditorModel(editing: place) }
            Button(L10n.Places.delete, systemImage: "trash", role: .destructive) { deleting = place }
        }
        .swipeActions {
            Button(L10n.Places.delete, systemImage: "trash", role: .destructive) { deleting = place }
        }
    }

    private func caption(for place: PlaceItem) -> String {
        let count = L10n.Places.taskCount(count: model.taskCounts[place.id] ?? 0)
        guard let label = place.addressLabel, !label.isEmpty else { return count }
        return "\(label) · \(count)"
    }
}

/// Whether this device is watching places, and the one button that may ask
/// for location access.
private struct MonitoringRow: View {
    let monitor: PlaceMonitor

    var body: some View {
        switch monitor.state {
        case .off:
            VStack(alignment: .leading, spacing: 6) {
                Button(L10n.Places.optIn, systemImage: "location") {
                    Task { await monitor.optIn() }
                }
                .accessibilityIdentifier("places.optIn")
                Text(L10n.Places.optInCaption)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        case .awaitingPermission:
            Label(L10n.Places.awaiting, systemImage: "hourglass")
        case .refused:
            stateRow(L10n.Places.refused, symbol: "location.slash")
        case .unavailable:
            stateRow(L10n.Places.unavailable, symbol: "location.slash")
        case let .monitoring(count):
            stateRow(L10n.Places.monitoring(count: Int(count)), symbol: "location.fill")
        }
    }

    private func stateRow(_ text: String, symbol: String) -> some View {
        HStack {
            Label(text, systemImage: symbol)
            Spacer()
            Button(L10n.Places.stop) {
                Task { await monitor.optOut() }
            }
        }
    }
}
