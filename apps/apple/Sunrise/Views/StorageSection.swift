import SwiftUI

/// Settings → Storage (ADR-0053 §5–§6): what the attachment cache holds, its
/// limit, **Clear cache**, and the cellular toggle.
///
/// Every word on it is `L10n.Storage`, compiled from `i18n/en.toml`'s
/// `[apple.storage]` table.
struct StorageSection: View {
    let model: AttachmentCacheModel

    @State private var confirmingClear = false

    var body: some View {
        Section(L10n.Storage.title) {
            LabeledContent(L10n.Storage.cache) {
                Text(model.usage)
                    .monospacedDigit()
                    // A form row's value is drawn in the system's secondary
                    // label colour, under 4.5:1 on a light form.
                    .foregroundStyle(.muted)
            }
            .accessibilityIdentifier("attachment-cache-usage")
            Picker(L10n.Storage.limit, selection: limit) {
                ForEach(model.choices, id: \.self) { bytes in
                    Text(AttachmentCacheModel.format(bytes)).tag(bytes)
                }
            }
            Toggle(L10n.Storage.cellular, isOn: cellular)
                .accessibilityIdentifier("auto-fetch-on-cellular")
            SettingsCaption(hint: L10n.Storage.cellularHint)
            Button(L10n.Storage.clear, role: .destructive) { confirmingClear = true }
                .disabled(model.evictableBytes == 0)
                .accessibilityIdentifier("clear-attachment-cache")
            SettingsCaption(hint: L10n.Storage.erasedLater)
            if let error = model.errorMessage {
                Text(error).font(.caption).foregroundStyle(.red)
            }
        }
        .task { await model.refresh() }
        .confirmationDialog(
            L10n.Storage.clearTitle(size: AttachmentCacheModel.format(model.evictableBytes)),
            isPresented: $confirmingClear
        ) {
            Button(L10n.Storage.clear, role: .destructive) {
                Task { await model.clear() }
            }
        } message: {
            Text(L10n.Storage.clearMessage)
        }
    }

    private var limit: Binding<UInt64> {
        Binding(
            get: { model.limitBytes },
            set: { bytes in Task { await model.setLimit(bytes) } }
        )
    }

    private var cellular: Binding<Bool> {
        Binding(
            get: { model.autoFetchOnCellular },
            set: { on in Task { await model.setAutoFetchOnCellular(on) } }
        )
    }
}
