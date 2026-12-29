import SwiftUI

/// Everything about time away that both shells hang on their window: its
/// sheets, and keeping up with it.
struct ShiftSurfaces: ViewModifier {
    let models: VaultModels
    let surfaces: AppSurfaces
    let reveal: (EntityRef) -> Void

    @Environment(\.scenePhase) private var scenePhase
    /// A task chosen in the summary, shown once the sheet is gone: a phone
    /// shows it in a sheet of its own, and puts up only one at a time.
    @State private var chosen: EntityRef?

    func body(content: Content) -> some View {
        @Bindable var shifts = models.shifts
        content
            .sheet(item: $shifts.sheet, onDismiss: revealChosen) { sheet in
                switch sheet {
                case .start: ShiftEditorView(model: shifts, shift: nil)
                case let .edit(shift): ShiftEditorView(model: shifts, shift: shift)
                case let .summary(shift): AwaySummaryView(model: shifts, shift: shift) { chosen = $0 }
                }
            }
            .task { await shifts.follow() }
            .task(id: shifts.nextChange) { await shifts.followClock() }
            // A phone's clock does not run a sleep in the background.
            .onChange(of: scenePhase) { _, phase in
                if phase == .active { Task { await shifts.refresh() } }
            }
            // One that starts or ends by the clock changes no row, so the list
            // is told.
            .onChange(of: shifts.active, initial: true) { was, active in
                surfaces.showsTimeAway(active != nil, in: shifts)
                if was != active { Task { await models.list.refresh() } }
            }
            .onDisappear { surfaces.showsTimeAway(false, in: shifts) }
    }

    private func revealChosen() {
        guard let task = chosen else { return }
        chosen = nil
        reveal(task)
    }
}

/// The lines about time away above the screen: one that ended without being
/// ended here, and what a command had to say. In the layout with the other
/// banners, over nothing, and never with the keyboard.
struct ShiftNotes: View {
    let model: ShiftModel

    var body: some View {
        if let notice = model.notice {
            NoteBanner(text: notice) { model.dismissNotice() }.background(.bar)
        }
        if let ended = model.ended {
            NoteBanner(text: L10n.TimeAway.ended(name: ended.name)) { model.dismissEnded() }
                .background(.bar)
            Button(L10n.TimeAway.seeSummary) { model.openEnded() }
                .buttonStyle(.borderless)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(.bar)
                .accessibilityIdentifier("time-away.see-summary")
        }
    }
}

/// The mark of the one that runs: in the Mac's toolbar, and a bar across
/// the top on iPhone and iPad. Pressing it opens the sheet that changes or ends
/// it.
struct ShiftMark: View {
    let model: ShiftModel

    @Environment(\.keymap) private var keymap
    #if os(iOS)
    @Environment(\.dynamicTypeSize) private var textSize
    #endif

    var body: some View {
        if let active = model.active {
            Button { model.sheet = .edit(active) } label: { label(active) }
                .accessibilityLabel(L10n.TimeAway.mark(name: active.name))
                .accessibilityValue(until(active) ?? "")
                .accessibilityHint(L10n.TimeAway.markHint)
                .accessibilityIdentifier("time-away.mark")
            #if os(macOS)
                .help(keymap.help(
                    "\(L10n.TimeAway.mark(name: active.name)). \(L10n.TimeAway.markHint)", for: .editTimeAway
                ))
            #else
                .buttonStyle(.plain)
                .background(.bar)
            #endif
        }
    }

    #if os(macOS)
    private func label(_ active: ShiftItem) -> some View {
        // The whole of it, since a Mac's toolbar reads out what a button shows
        // and not the label it is given.
        Label(L10n.TimeAway.mark(name: active.name), systemImage: "suitcase")
            .labelStyle(.titleAndIcon)
            .lineLimit(1)
            .truncationMode(.tail)
            .frame(maxWidth: 240)
    }
    #else
    private func label(_ active: ShiftItem) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "suitcase")
            VStack(alignment: .leading, spacing: 2) {
                // At the largest sizes the name alone, which is what tells one
                // from another, and room for it.
                Text(textSize.isAccessibilitySize ? active.name : L10n.TimeAway.mark(name: active.name))
                    .font(.subheadline.weight(.medium))
                    .lineLimit(textSize.isAccessibilitySize ? 3 : 2)
                if let until = until(active) {
                    Text(until).font(.caption).foregroundStyle(.muted)
                }
            }
            Spacer(minLength: 0)
            Image(systemName: "chevron.right").font(.caption).foregroundStyle(.muted)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 6)
        .frame(minHeight: 44)
        .contentShape(.rect)
    }
    #endif

    private func until(_ active: ShiftItem) -> String? {
        active.endsAt.map {
            L10n.TimeAway.until(when: ShiftForm.date($0).formatted(date: .abbreviated, time: .shortened))
        }
    }
}

#if os(iOS)
/// Time away in Browse's overflow menu: start it, or one level down change or
/// end the one that runs. One row either way, since that menu is taller than
/// the screen gives it.
struct TimeAwayMenuRow: View {
    let model: ShiftModel
    let keymap: Keymap

    var body: some View {
        if model.active == nil {
            start
        } else {
            Menu(L10n.TimeAway.title, systemImage: "suitcase") {
                item(.editTimeAway)
                item(.endTimeAway).disabledUnlessEditable(.shift)
                start
            }
        }
    }

    private var start: some View {
        item(.startTimeAway).disabledUnlessEditable(.shift)
    }

    private func item(_ action: AppAction) -> some View {
        keymap.menuRow(action.title, action.symbol, action) { _ = model.run(action) }
    }
}
#endif
