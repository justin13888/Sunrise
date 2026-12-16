import SwiftUI

/// A snapshot opened read-only, in a window of its own (a sheet on iOS): its
/// Streams on one side, the tasks of the one picked on the other, and a
/// banner saying nothing here can be changed. There is no edit control: the
/// core behind it refuses every write anyway.
struct SnapshotBrowserView: View {
    let request: SnapshotWindowRequest
    @State var model: SnapshotBrowserModel
    @State private var selection: EntityRef?

    var body: some View {
        VStack(spacing: 0) {
            Label(L10n.Snapshots.readOnlyBanner, systemImage: "lock")
                .font(.callout)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(10)
                .background(.thinMaterial)
                .accessibilityIdentifier("snapshot-read-only-banner")
            content
        }
        .navigationTitle(request.title)
        .task {
            await model.load()
            if selection == nil { selection = model.streams.first?.id }
        }
        .task(id: selection) { await model.show(selection) }
        .onDisappear { Task { await model.close() } }
    }

    @ViewBuilder private var content: some View {
        switch model.phase {
        case .opening:
            ProgressView(L10n.Snapshots.opening)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case let .failed(message):
            Text(message)
                .foregroundStyle(.red)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .ready:
            NavigationSplitView {
                List(model.streams, id: \.id, selection: $selection) { stream in
                    Text(stream.name).tag(stream.id)
                }
            } detail: {
                if model.tasks.isEmpty {
                    Text(L10n.Snapshots.noTasks)
                        .foregroundStyle(.muted)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    List(model.tasks, id: \.id) { task in
                        Label {
                            Text(task.title)
                                .strikethrough(task.state == .done || task.state == .cancelled)
                        } icon: {
                            Image(systemName: task.state == .done ? "checkmark.circle" : "circle")
                        }
                    }
                }
            }
        }
    }
}
