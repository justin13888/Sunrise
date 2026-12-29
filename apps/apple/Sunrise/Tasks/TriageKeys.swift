import Foundation

/// What a key pressed on the triage queue does, and what each action asks
/// first. Apart from the view, so that a test presses the keys the view does.
extension TriageModel {
    /// A command from a key. An action takes the ticked rows, as the bar does,
    /// and nothing when none is.
    func run(_ command: AppAction, canEdit: Bool) -> Bool {
        switch command {
        case .cheatSheet: showsKeys = true
        case .moveUp: moveSelection(by: -1)
        case .moveDown: moveSelection(by: 1)
        default: return canEdit && act(command)
        }
        return true
    }

    private func act(_ command: AppAction) -> Bool {
        let ids = selected
        guard !ids.isEmpty else { return false }
        if command == .triageDone {
            Task { await markDoneNow(ids) }
            return true
        }
        guard let action = TriageView.Action.allCases.first(where: { $0.command == command }),
              action != .never || canExempt(ids) else { return false }
        take(action, on: ids)
        return true
    }

    /// Take `action`, or ask its question first.
    func take(_ action: TriageView.Action, on ids: [EntityRef]) {
        switch action {
        case .deferToNextFreeSlot:
            Task { await deferToNextFreeSlot(ids) }
        case .deferToDate:
            // Tomorrow, the day a deferral is most often to.
            ask {
                let now = await self.openDatePicker()
                guard !Task.isCancelled else { return }
                self.deferDate = Calendar.current.date(byAdding: .day, value: 1, to: now) ?? now
                self.deferHasTime = false
                self.prompt = .deferTo(ids)
            }
        case .keep:
            Task { await keep(ids) }
        case .never:
            Task { await exempt(ids) }
        case .alreadyDone:
            ask {
                let now = await self.openDatePicker()
                guard !Task.isCancelled else { return }
                self.doneAt = now
                self.prompt = .alreadyDone(ids)
            }
        case .drop:
            reason = ""
            prompt = .drop(ids)
        }
    }

    /// Ask once the clock is read, unless the queue has closed by then.
    private func ask(_ question: @escaping @MainActor () async -> Void) {
        asking?.cancel()
        asking = Task { await question() }
    }
}

extension TriageView {
    /// The actions, in the order ADR-0047 §4 lists them.
    enum Action: String, CaseIterable, Identifiable {
        case deferToDate = "deferTo"
        case deferToNextFreeSlot = "defer"
        case alreadyDone = "done"
        case drop
        case keep
        case never

        var id: Self { self }

        var title: String {
            switch self {
            case .deferToDate: L10n.Triage.deferToDate
            case .deferToNextFreeSlot: L10n.Triage.deferAction
            case .alreadyDone: L10n.Triage.alreadyDone
            case .drop: L10n.Triage.drop
            case .keep: L10n.Triage.keep
            case .never: L10n.Triage.never
            }
        }

        var help: String {
            switch self {
            case .deferToDate: L10n.Triage.deferToDateHelp
            case .deferToNextFreeSlot: L10n.Triage.deferHelp
            case .alreadyDone: L10n.Triage.alreadyDoneHelp
            case .drop: L10n.Triage.dropHelp
            case .keep: L10n.Triage.keepHelp
            case .never: L10n.Triage.neverHelp
            }
        }

        /// The command whose key does this.
        var command: AppAction {
            switch self {
            case .deferToDate: .triageDeferTo
            case .deferToNextFreeSlot: .triageDefer
            case .alreadyDone: .triageDoneAt
            case .drop: .triageDrop
            case .keep: .triageKeep
            case .never: .triageNever
            }
        }

        var symbol: String {
            switch self {
            case .deferToDate: "calendar.badge.clock"
            case .deferToNextFreeSlot: "arrow.turn.up.right"
            case .alreadyDone: "checkmark.circle"
            case .drop: "xmark.circle"
            case .keep: "hand.raised"
            case .never: "bell.slash"
            }
        }
    }

    /// The question an action asks before it is taken, and the tasks it will
    /// be taken on — captured when the sheet opens, so a row that leaves the
    /// queue meanwhile is still the row the user chose.
    enum Prompt: Identifiable {
        case deferTo([EntityRef])
        case alreadyDone([EntityRef])
        case drop([EntityRef])

        var id: String {
            switch self {
            case let .deferTo(ids): "defer:" + ids.joined(separator: ",")
            case let .alreadyDone(ids): "done:" + ids.joined(separator: ",")
            case let .drop(ids): "drop:" + ids.joined(separator: ",")
            }
        }
    }
}
