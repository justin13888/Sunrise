import SwiftUI

/// How adding files went, for each task of an open vault.
///
/// Kept by the vault and not by a task's pane: files go on being added after
/// the editor is closed, and one that then fails (a photo iCloud cannot hand
/// over, say) has to be told somewhere. While a task's pane is open it shows
/// the report; after that the shell does (``unseen``), beside what an undo
/// could not do.
@MainActor
@Observable
final class AttachReports {
    private struct Entry {
        var title = ""
        var report: AttachReport?
        /// How many batches are being added.
        var running = 0
        /// How many panes show this task's report.
        var panes = 0
    }

    private var entries: [EntityRef: Entry] = [:]

    func report(for task: EntityRef) -> AttachReport? { entries[task]?.report }

    func isAdding(to task: EntityRef) -> Bool { (entries[task]?.running ?? 0) > 0 }

    /// A batch starts. A second one, started while one runs, adds to its
    /// report.
    func begin(_ task: EntityRef, title: String) {
        var entry = entries[task] ?? Entry()
        if entry.running == 0 { entry.report = nil }
        entry.title = title
        entry.running += 1
        entries[task] = entry
    }

    func add(_ report: AttachReport, to task: EntityRef) {
        let sum = (entries[task]?.report ?? AttachReport()) + report
        entries[task]?.report = sum
    }

    func end(_ task: EntityRef) { entries[task]?.running -= 1 }

    func paneOpened(_ task: EntityRef) { entries[task, default: Entry()].panes += 1 }

    /// The pane is gone. A failure it was showing moves to the shell until it
    /// is dismissed; a mere note, already read there, does not.
    func paneClosed(_ task: EntityRef) {
        entries[task]?.panes -= 1
        guard let entry = entries[task], entry.panes <= 0, entry.running == 0 else { return }
        if entry.report?.failed.isEmpty ?? true { entries[task] = nil }
    }

    func dismiss(_ task: EntityRef) { entries[task]?.report = nil }

    /// What no open pane shows, under each task's title, or `nil`.
    var unseen: String? {
        let lines = entries.values
            .filter { $0.panes <= 0 }
            .sorted { $0.title < $1.title }
            .compactMap { entry in
                entry.report?.text.map { "\(L10n.Attachments.addingTo(title: entry.title))\n\($0)" }
            }
        return lines.isEmpty ? nil : lines.joined(separator: "\n")
    }

    func dismissUnseen() {
        for (task, entry) in entries where entry.panes <= 0 { dismiss(task) }
    }
}

extension AttachmentsModel {
    /// What the files last added came to, when there is anything to say. Kept
    /// where it outlives this model, and apart from ``errorMessage``, which
    /// every ``refresh()`` clears.
    var attachReport: AttachReport? { reports.report(for: task) }
    var isBusy: Bool { reports.isAdding(to: task) }

    func dismissReport() { reports.dismiss(task) }
    func paneOpened() { reports.paneOpened(task) }
    func paneClosed() { reports.paneClosed(task) }
}

private struct AttachReportsKey: EnvironmentKey {
    static let defaultValue: AttachReports? = nil
}

extension EnvironmentValues {
    /// The open vault's attach reports, set by the shell.
    var attachReports: AttachReports? {
        get { self[AttachReportsKey.self] }
        set { self[AttachReportsKey.self] = newValue }
    }
}
