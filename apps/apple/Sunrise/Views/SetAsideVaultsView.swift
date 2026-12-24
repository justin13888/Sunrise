import SwiftUI

/// Which vault this is, in the words its card and files give without a key:
/// what a user compares before deciding what to do with one.
struct VaultFactsView: View {
    let facts: VaultFactsItem

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(L10n.VaultFacts.id(id: facts.fingerprint ?? L10n.VaultFacts.unknown))
                .font(.callout.monospaced())
                .textSelection(.enabled)
                .accessibilityIdentifier("vaultFacts.id")
            ForEach(Self.lines(facts), id: \.self) { line in
                Text(line).font(.caption).foregroundStyle(.muted)
            }
        }
    }

    /// The rest, one line each, leaving out what is not known.
    static func lines(_ facts: VaultFactsItem) -> [String] {
        var lines: [String] = []
        if let made = facts.createdAtMs {
            lines.append(L10n.VaultFacts.created(date: date(made)))
        }
        if let opened = facts.lastOpenedAtMs {
            lines.append(L10n.VaultFacts.lastOpened(date: date(opened)))
        }
        if let device = facts.deviceName, let version = facts.appVersion {
            lines.append(L10n.VaultFacts.openedBy(version: version, device: device))
        }
        if let commit = facts.buildCommit.flatMap(shortCommit) {
            lines.append(L10n.VaultFacts.commit(commit: commit))
        }
        lines.append(L10n.VaultFacts.size(
            size: ByteCountFormatStyle(style: .file).format(Int64(clamping: facts.sizeBytes))
        ))
        return lines
    }

    /// The first 12 digits of the commit a build was stamped with, keeping the
    /// `-dirty` that marks changes never committed. `nil` for a build that did
    /// not know its commit.
    private static func shortCommit(_ stamp: String) -> String? {
        let parts = stamp.split(separator: "-", maxSplits: 1)
        guard let hash = parts.first, hash != "unknown" else { return nil }
        return ([hash.prefix(12)] + parts.dropFirst()).joined(separator: "-")
    }

    private static func date(_ ms: Int64) -> String {
        SnapshotsModel.date(ms).formatted(date: .abbreviated, time: .shortened)
    }
}

/// **Start fresh**, with the question it asks first. The vault is moved
/// aside with its key, never deleted, and the question says where to find it.
struct StartFreshButton: View {
    let start: () async -> Void
    @State private var asking = false

    var body: some View {
        Button(L10n.StartFresh.button) { asking = true }
            .accessibilityIdentifier("startFresh")
            .confirmationDialog(
                L10n.StartFresh.confirmTitle, isPresented: $asking, titleVisibility: .visible
            ) {
                Button(L10n.StartFresh.confirm) { Task { await start() } }
                    .accessibilityIdentifier("startFresh.confirm")
                Button(L10n.Action.cancel, role: .cancel) {}
            } message: {
                Text(L10n.StartFresh.confirmMessage)
            }
    }
}

/// Settings → Data: this vault's id, and the vaults set aside beside it, each
/// with **Put back** and **Delete permanently…**.
struct SetAsideSection: View {
    let session: SessionModel

    var body: some View {
        Section(L10n.SetAside.title) {
            VaultFactsView(facts: CoreBridge.facts(in: session.location.directory))
            if !session.setAside.items.isEmpty {
                // No identifier on the group: it would replace every row's own.
                DisclosureGroup(L10n.SetAside.list(count: String(session.setAside.items.count))) {
                    SetAsideRows(session: session)
                }
            }
            if let error = session.setAside.errorMessage {
                Text(error).font(.caption).foregroundStyle(.red)
            }
        }
        .task { session.refreshSetAside() }
    }
}

/// The rows themselves, which onboarding shows too: after starting fresh, the
/// way back must not wait for a new vault.
struct SetAsideRows: View {
    let session: SessionModel
    @State private var restoring: String?
    @State private var deleting: String?
    @State private var typed = ""

    var body: some View {
        ForEach(session.setAside.items, id: \.facts.path) { item in
            VStack(alignment: .leading, spacing: 6) {
                VaultFactsView(facts: item.facts)
                HStack {
                    Button(L10n.SetAside.restore) { restoring = item.facts.path }
                        .accessibilityIdentifier("setAside.restore")
                    Button(L10n.SetAside.delete, role: .destructive) {
                        typed = ""
                        deleting = deleting == item.facts.path ? nil : item.facts.path
                    }
                    .accessibilityIdentifier("setAside.delete")
                }
                .buttonStyle(.bordered)
                .disabled(session.setAside.working)
                .confirmationDialog(
                    L10n.SetAside.restoreTitle,
                    isPresented: Binding(
                        get: { restoring == item.facts.path },
                        set: { if !$0 { restoring = nil } }
                    ),
                    titleVisibility: .visible
                ) {
                    Button(L10n.SetAside.restore) { Task { await session.restoreSetAside(item) } }
                        .accessibilityIdentifier("setAside.restore.confirm")
                    Button(L10n.Action.cancel, role: .cancel) {}
                } message: {
                    Text(L10n.SetAside.restoreMessage)
                }
                if deleting == item.facts.path { deletion(item) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.vertical, 4)
        }
    }

    /// The typed confirmation. The core checks it again before it deletes.
    private func deletion(_ item: SetAsideVaultItem) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(L10n.SetAside.deletePrompt(phrase: item.confirmPhrase))
                .font(.caption)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                TextField(item.confirmPhrase, text: $typed)
                    .textFieldStyle(.roundedBorder)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("setAside.delete.phrase")
                Button(L10n.SetAside.deleteConfirm, role: .destructive) {
                    Task {
                        if await session.deleteSetAside(item, typed: typed) { deleting = nil }
                    }
                }
                .disabled(session.setAside.working || !CoreBridge.confirmsDelete(
                    item.facts.path, in: session.location.directory, typed: typed
                ))
                .accessibilityIdentifier("setAside.delete.confirm")
            }
        }
    }
}
