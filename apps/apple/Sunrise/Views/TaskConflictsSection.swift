import SwiftUI

/// The conflicting changes of one task, on its page, or of every task, in
/// Settings › Sync: each value beside the button that keeps it.
///
/// On a task's page the section is left out while there is none. In Settings it
/// says "None", so that a user who looks for them learns that there are none.
///
/// The model is the caller's, and so is the `.task` that runs it: a section that
/// draws nothing has no view for one to live on.
struct TaskConflictsSection: View {
    let model: TaskConflictsModel?
    /// Whether it lists every task, each under its title.
    var isForAllTasks = false

    @State private var asking: TaskConflictsModel.Choice?

    var body: some View {
        if let model { sections(model) }
    }

    @ViewBuilder
    private func sections(_ model: TaskConflictsModel) -> some View {
        let groups = model.groups ?? []
        if !groups.isEmpty || model.errorMessage != nil {
            Section {
                if let error = model.errorMessage {
                    Text(error).font(.callout).foregroundStyle(.orange)
                }
                ForEach(groups) { group in
                    if isForAllTasks {
                        Text(group.title).font(.headline)
                            .accessibilityAddTraits(.isHeader)
                    }
                    ForEach(group.fields) { row($0) }
                }
            } header: {
                Text(L10n.Conflicts.title)
            } footer: {
                Text(L10n.Conflicts.footer).foregroundStyle(.formMuted)
            }
            .accessibilityIdentifier("task.conflicts")
            .confirmationDialog(
                L10n.Conflicts.confirmTitle(value: asking?.text ?? ""),
                isPresented: Binding(get: { asking != nil }, set: { if !$0 { asking = nil } }),
                titleVisibility: .visible
            ) {
                Button(asking?.isShown == true ? L10n.Conflicts.keep : L10n.Conflicts.use) {
                    guard let choice = asking else { return }
                    asking = nil
                    Task { await model.keep(choice) }
                }
                Button(L10n.Action.cancel, role: .cancel) { asking = nil }
            } message: {
                Text(L10n.Conflicts.confirmMessage)
            }
        } else if isForAllTasks {
            Section(L10n.Conflicts.title) {
                LabeledContent(
                    L10n.Conflicts.settingsLabel,
                    value: model.groups == nil ? L10n.Conflicts.checking : L10n.Conflicts.none
                )
                .foregroundStyle(.formMuted)
            }
            .accessibilityIdentifier("task.conflicts")
        }
    }

    private func row(_ field: TaskConflictsModel.Field) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(field.label).font(.subheadline.weight(.semibold))
            if let note = field.note {
                Text(note).font(.callout).foregroundStyle(.formMuted)
            }
            ForEach(field.choices) { choice in
                // Side by side where both fit, and the button under the value
                // at the largest text sizes and for a long note.
                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .firstTextBaseline, spacing: 12) {
                        value(choice)
                        Spacer(minLength: 12)
                        button(choice)
                    }
                    VStack(alignment: .leading, spacing: 4) {
                        value(choice)
                        button(choice)
                    }
                }
            }
        }
        .padding(.vertical, 4)
    }

    private func value(_ choice: TaskConflictsModel.Choice) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(choice.isShown ? L10n.Conflicts.shownNow : L10n.Conflicts.otherValue)
                .font(.caption)
                .foregroundStyle(.formMuted)
            Text(choice.text).lineLimit(8)
        }
        .accessibilityElement(children: .combine)
    }

    private func button(_ choice: TaskConflictsModel.Choice) -> some View {
        Button(choice.isShown ? L10n.Conflicts.keep : L10n.Conflicts.use) { asking = choice }
            .buttonStyle(.bordered)
            .accessibilityLabel(choice.spokenAction)
            .accessibilityIdentifier(choice.isShown ? "task.conflict.keep" : "task.conflict.use")
            // Waits while the vault locks tasks on this build (ADR-0045 §8).
            .disabledUnlessEditable(.task)
    }
}
