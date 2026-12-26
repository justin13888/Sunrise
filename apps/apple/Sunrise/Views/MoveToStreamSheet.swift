import SwiftUI

/// `M`: move the selection into a stream.
struct MoveToStreamSheet: View {
    let count: Int
    let streams: [StreamChoice]
    let commit: (EntityRef) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var chosen: EntityRef = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(count == 1 ? L10n.Tasks.moveTitle : L10n.Tasks.moveTitleMany(count: count))
                .font(.headline)
            Picker(L10n.Tasks.streamPicker, selection: $chosen) {
                ForEach(streams) { stream in
                    Text(stream.name).tag(stream.id)
                }
            }
            .labelsHidden()
            HStack {
                Spacer()
                Button(L10n.Action.cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(L10n.Tasks.move) {
                    Task {
                        await commit(chosen)
                        dismiss()
                    }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(chosen.isEmpty)
            }
        }
        .padding(16)
        .macSheetFrame(width: 320)
        .onAppear { chosen = streams.first?.id ?? "" }
    }
}
