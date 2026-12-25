import Foundation

/// The capture field's live preview.
///
/// Debounced, because a preview costs two vault reads to resolve `#stream` and
/// `@context` and a text field fires on every keystroke.
@MainActor
@Observable
final class CaptureModel {
    var text: String = "" {
        didSet { schedulePreview() }
    }

    private(set) var preview: CapturePreview?
    /// The line ``preview`` is of, which lags ``text`` by the debounce.
    private var previewed: String?

    /// Why the last line was not saved, said beside the field that has it
    /// back. Until the next line is sent.
    private(set) var failure: String?

    /// Whether the line is worth committing. An empty title is rejected by the
    /// core's own validation, so the button is disabled rather than the error
    /// shown. A line not parsed yet counts as worth it: it is parsed when it is
    /// sent.
    var canCommit: Bool {
        guard previewed == text, let preview else { return !text.trimmed.isEmpty }
        return !preview.draft.title.trimmed.isEmpty
    }

    /// Tokens the parser could not apply. Their text is still in the title, so
    /// this is an explanation and not a warning.
    var issues: [CaptureIssue] { preview?.issues ?? [] }

    private let bridge: CoreBridge
    private let debounce: Duration
    private var pending: Task<Void, Never>?

    init(bridge: CoreBridge, debounce: Duration = .milliseconds(120)) {
        self.bridge = bridge
        self.debounce = debounce
    }

    /// Take the line and clear the field, at the keystroke that sends it, so
    /// the next line can be typed while this one is written. `nil` when there
    /// is nothing to send.
    func takeLine() -> String? {
        let line = text
        guard canCommit else { return nil }
        clear()
        return line
    }

    /// Parse a taken line and hand the draft to `save`, which answers whether
    /// it was written.
    ///
    /// Parsed here rather than taken from ``preview``, which is a debounce
    /// behind the field: a Return right after the last word used to save the
    /// line as it stood before it. A line that is not saved goes back in the
    /// field, in front of anything typed since: the user's words are the one
    /// thing a capture may not lose.
    func send(_ line: String, to save: (TaskDraftIn) async -> Bool) async {
        do {
            let parsed = try await bridge.previewCapture(line, timeZone: TimeZone.current.identifier)
            if !parsed.draft.title.trimmed.isEmpty, await save(parsed.draft) { return }
        } catch {
            fail(error)
        }
        text = text.trimmed.isEmpty ? line : "\(line) \(text)"
    }

    /// Say why a line could not be saved.
    func fail(_ error: Error) {
        failure = L10n.Capture.notSaved(reason: error.localizedDescription)
    }

    func clear() {
        pending?.cancel()
        text = ""
        preview = nil
        failure = nil
    }

    private func schedulePreview() {
        pending?.cancel()
        let line = text
        guard !line.trimmed.isEmpty else {
            preview = nil
            return
        }
        pending = Task { [debounce, bridge] in
            try? await Task.sleep(for: debounce)
            guard !Task.isCancelled else { return }
            let parsed = try? await bridge.previewCapture(line, timeZone: TimeZone.current.identifier)
            guard !Task.isCancelled else { return }
            // A late answer for a line the user has already moved on from must
            // not overwrite a newer one.
            if line == text {
                preview = parsed
                previewed = line
            }
        }
    }
}

extension CaptureIssue {
    /// What to tell the user. Every case keeps the typed text, because the
    /// point is that nothing was lost — the token is still in the title.
    var explanation: String {
        switch self {
        case let .unknownStream(name):
            L10n.Capture.unknownStream(name: name)
        case let .ambiguousStream(typed, candidates):
            L10n.Capture.ambiguous(typed: typed, candidates: candidates.joined(separator: ", "))
        case let .unknownContext(name):
            L10n.Capture.unknownContext(name: name)
        case let .ambiguousContext(typed, candidates):
            L10n.Capture.ambiguous(typed: typed, candidates: candidates.joined(separator: ", "))
        case let .unparseableDate(text):
            L10n.Capture.badDate(text: text)
        case let .priorityOutOfRange(text):
            L10n.Capture.badPriority(text: text)
        case let .unparseableDuration(text):
            L10n.Capture.badDuration(text: text)
        }
    }
}

extension CaptureLanding {
    /// What to tell the user about a task that is not on the screen it was
    /// typed on. `nil` when its stream is one this device cannot name.
    func note(on title: String, streams: [EntityRef: String], timeZone: String) -> String? {
        switch self {
        case let .stream(id):
            return streams[id].map { L10n.Capture.savedInStream(title: title, stream: $0) }
        case let .day(at):
            let formatter = DateFormatter()
            formatter.timeZone = TimeZone(identifier: timeZone)
            formatter.setLocalizedDateFormatFromTemplate("EEEEdMMMy")
            let day = Date(timeIntervalSince1970: Double(timeValueMs(value: at, tz: timeZone)) / 1000)
            return L10n.Capture.savedForDay(title: title, day: formatter.string(from: day))
        case .inbox:
            return L10n.Capture.savedInInbox(title: title)
        }
    }
}
