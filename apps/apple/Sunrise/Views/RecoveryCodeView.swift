import SwiftUI

/// The recovery-code ceremony on screen: twenty-four words, once, and a
/// paste-back before the user is allowed to move on.
///
/// Presented as a sheet that does not dismiss by gesture. That is the one
/// interaction decision here worth defending: every other sheet in this app
/// closes on a swipe, and this one must not, because a swipe would be
/// indistinguishable from "done" and the code is shown exactly once. The user
/// leaves by confirming, or — from ``RecoveryCodeModel/Phase/notThisDevice`` and
/// ``RecoveryCodeModel/Phase/failed(_:)`` — by a button that says what it is
/// doing.
///
/// See ``RecoveryCodeModel`` for why the ceremony has the shape it has.
struct RecoveryCodeView: View {
    let model: RecoveryCodeModel
    let dismiss: () -> Void

    @State private var typed = ""

    var body: some View {
        // The words are the one content here the user must have seen to the
        // end: "I have written it down" is not offered before that.
        SheetScaffold(step: title, mustReachEnd: model.phase == .show) {
            header
            content
        } actions: {
            actions
        }
        .macSheetFrame(minWidth: 420, minHeight: 380)
        .task { await model.start() }
        // A swipe would look exactly like "I have written this down".
        .interactiveDismissDisabled(needsTheUser)
    }

    private var header: some View {
        HStack(spacing: 10) {
            Image(systemName: "key.horizontal")
                .font(.title2)
                .foregroundStyle(.orange)
            Text(title)
                .font(.title2.weight(.semibold))
        }
    }

    @ViewBuilder
    private var content: some View {
        switch model.phase {
        case .idle, .working:
            ProgressView(L10n.Recovery.settingUp)
                .frame(maxWidth: .infinity, alignment: .center)
        case .show:
            VStack(alignment: .leading, spacing: 14) {
                Text(RecoveryCodeModel.warning)
                    .font(.callout)
                    .foregroundStyle(.muted)
                    .fixedSize(horizontal: false, vertical: true)
                wordGrid
                Text(L10n.Recovery.shownOnce)
                    .font(.footnote)
                    .foregroundStyle(.muted)
            }
        case .verify, .mismatch:
            VStack(alignment: .leading, spacing: 14) {
                Text(L10n.Recovery.verifyInstruction)
                    .font(.callout)
                    .foregroundStyle(.muted)
                    .fixedSize(horizontal: false, vertical: true)
                // i18n-exempt: recovery words, which are English in every language
                TextField("abandon ability able …", text: $typed, axis: .vertical)
                    .textFieldStyle(.roundedBorder)
                    .lineLimit(3 ... 6)
                    .font(.body.monospaced())
                    .accessibilityIdentifier("recovery.verify.field")
                    #if os(iOS)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    #endif
                if model.phase == .mismatch {
                    Label(L10n.Recovery.mismatch, systemImage: "exclamationmark.triangle")
                    .font(.callout)
                    .foregroundStyle(.orange)
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
        case .done:
            Label(L10n.Recovery.done, systemImage: "checkmark.seal")
                .font(.callout)
        case .notThisDevice:
            Text(L10n.Recovery.notThisDevice(device: Platform.deviceName))
                .font(.callout)
                .foregroundStyle(.muted)
                .fixedSize(horizontal: false, vertical: true)
        case let .failed(message):
            VStack(alignment: .leading, spacing: 8) {
                Text(L10n.Recovery.failed)
                    .font(.callout.weight(.medium))
                Text(message)
                    .font(.callout)
                    .foregroundStyle(.muted)
                    .fixedSize(horizontal: false, vertical: true)
                Text(L10n.Recovery.failedCaption)
                    .font(.footnote)
                    .foregroundStyle(.muted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private var wordGrid: some View {
        RecoveryWordGrid(words: model.words)
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.quaternary.opacity(0.4), in: RoundedRectangle(cornerRadius: 8))
            .textSelection(.enabled)
            .accessibilityIdentifier("recovery.words")
    }

    @ViewBuilder
    private var actions: some View {
        switch model.phase {
        case .idle, .working:
            EmptyView()
        case .show:
            Button(L10n.Recovery.written) { model.beginVerification() }
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("recovery.written")
        case .verify:
            Button(L10n.Recovery.showAgain) { model.showAgain() }
                .accessibilityIdentifier("recovery.again")
            Button(L10n.Recovery.confirm) { model.confirm(typed) }
                .keyboardShortcut(.defaultAction)
                .disabled(typed.trimmed.isEmpty)
                .accessibilityIdentifier("recovery.confirm")
        case .mismatch:
            Button(L10n.Recovery.showAgain) {
                typed = ""
                model.showAgain()
            }
            .keyboardShortcut(.defaultAction)
            .accessibilityIdentifier("recovery.again")
            Button(L10n.Action.tryAgain) { model.beginVerification() }
                .accessibilityIdentifier("recovery.retry")
        case .done, .notThisDevice:
            Button(L10n.Action.done, action: dismiss)
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("recovery.done")
        case .failed:
            Button(L10n.Action.tryAgain) { Task { await model.start() } }
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("recovery.retry")
            Button(L10n.Recovery.notNow, action: dismiss)
                .accessibilityIdentifier("recovery.later")
        }
    }

    private var title: String {
        switch model.phase {
        case .idle, .working: L10n.Recovery.titleSettingUp
        case .show: L10n.Recovery.titleShow
        case .verify, .mismatch: L10n.Recovery.titleVerify
        case .done: L10n.Recovery.titleDone
        case .notThisDevice: L10n.Recovery.titleNotThisDevice
        case .failed: L10n.Recovery.titleFailed
        }
    }

    /// Whether closing the sheet right now would lose something.
    private var needsTheUser: Bool {
        switch model.phase {
        case .show, .verify, .mismatch: true
        case .idle, .working, .done, .notThisDevice, .failed: false
        }
    }
}

/// Rows of four, matching what `sunrise bootstrap` prints — twenty-four words
/// on one wrapped line is what a transcription error looks like before it
/// happens. The four columns share the width evenly where there is room for
/// four of the longest word, which a Mac's sheet always has. Below that they
/// are as wide as their words, and then fewer to a row: an iPhone is too
/// narrow for four of the longest words, and a word broken over two lines is
/// the same error by another route.
struct RecoveryWordGrid: View {
    let words: [String]

    var body: some View {
        ViewThatFits(in: .horizontal) {
            grid(columns: 4, evenly: true)
            grid(columns: 4)
            grid(columns: 3)
            grid(columns: 2)
            grid(columns: 1)
        }
    }

    private func grid(columns: Int, evenly: Bool = false) -> some View {
        Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 6) {
            ForEach(Array(stride(from: 0, to: words.count, by: columns)), id: \.self) { start in
                GridRow {
                    ForEach(start ..< min(start + columns, words.count), id: \.self) { index in
                        if evenly {
                            // The longest word sets every column's least
                            // width, so they fit only if equal ones do.
                            ZStack(alignment: .leading) {
                                word(longest).hidden()
                                word(words[index])
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        } else {
                            word(words[index])
                        }
                    }
                }
            }
        }
    }

    private func word(_ text: String) -> some View {
        Text(text)
            .font(.body.monospaced())
            .fixedSize()
    }

    /// In a monospaced font, the one with the most letters.
    private var longest: String { words.max { $0.count < $1.count } ?? "" }
}

#Preview("Shown") {
    RecoveryCodeView(
        model: RecoveryCodeModel(publish: {
            (0 ..< 24).map { "word\($0)" }.joined(separator: " ")
        }),
        dismiss: {}
    )
}

#Preview("Paired device") {
    RecoveryCodeView(model: RecoveryCodeModel(publish: { nil }), dismiss: {})
}

/// So a `RecoveryCodeModel` can drive a `sheet(item:)`.
///
/// Identity is the object's own — one ceremony per sheet — rather than
/// anything derived from its phase, which changes at every step and would
/// rebuild the sheet underneath the user mid-ceremony. The same rule
/// `PairingModel` follows, for the same reason.
extension RecoveryCodeModel: Identifiable {
    nonisolated var id: ObjectIdentifier { ObjectIdentifier(self) }
}
