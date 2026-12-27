import Foundation
import UniformTypeIdentifiers

/// One file on its way onto a task, however it came: picked, dropped, pasted
/// or a photo. ``AttachmentsModel/attach(_:)`` takes them all.
///
/// Every byte is attached as it was handed over: a pasted image keeps the
/// format it was copied in and a photo its metadata, its location included.
/// What an incoming file cannot bring is said (``Opened/note``).
struct IncomingFile {
    /// What to call it when it cannot be opened, and so has no better name.
    let name: String
    /// Put it on disk. A copy it makes is under ``PreviewFiles``.
    let open: @MainActor () async throws -> Opened

    /// A file the core can read.
    struct Opened {
        let url: URL
        /// Whether ``url`` is a copy made for this, deleted once it is
        /// attached, and not the user's own file.
        var isCopy = false
        /// What was left behind, worded for the user.
        var note: String?
    }

    /// Why one could not be opened.
    enum Failure: LocalizedError {
        /// The app that offered it did not hand it over, and gave no reason.
        case unavailable

        var errorDescription: String? { L10n.Attachments.unavailable }
    }

    /// A file the user picked or dropped.
    static func file(_ url: URL) -> Self {
        Self(name: url.lastPathComponent) { Opened(url: url) }
    }

    // MARK: - Pasting

    /// What a paste offers to attach: each copied file, or, for an item that
    /// is no file, the image it holds. An item with neither, such as text, is
    /// not one of them.
    ///
    /// The file comes first because a file copied in Finder brings a picture
    /// of its icon along.
    @MainActor
    static func pasted(_ providers: [NSItemProvider], at date: Date = .now) -> [Self] {
        var images = 0
        return providers.compactMap { provider in
            let types = provider.registeredTypeIdentifiers.compactMap { UTType($0) }
            if types.contains(where: { $0.conforms(to: .fileURL) }) {
                return Self(name: provider.suggestedName ?? L10n.Attachments.pastedFile) {
                    Opened(url: try await fileURL(of: provider))
                }
            }
            guard let type = imageType(among: types) else { return nil }
            images += 1
            let name = imageName(provider.suggestedName, type: type, at: date, number: images)
            return Self(name: name) {
                Opened(url: try await copy(of: provider, as: type, named: name), isCopy: true)
            }
        }
    }

    /// The type to take an image as: the first it is offered in that is a
    /// compressed one. The system offers a copied PNG as TIFF too, which is
    /// the same picture many times the size.
    static func imageType(among types: [UTType]) -> UTType? {
        let images = types.filter { $0.conforms(to: .image) && !$0.conforms(to: .icns) }
        return images.first { !$0.conforms(to: .tiff) } ?? images.first
    }

    /// What a pasted image is called: the name it was copied with, or
    /// "Pasted image" and the time, with its type's extension.
    static func imageName(_ suggested: String?, type: UTType, at date: Date, number: Int) -> String {
        let given = (suggested ?? "").replacingOccurrences(of: "/", with: "-")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard given.isEmpty else {
            let isTyped = UTType(filenameExtension: (given as NSString).pathExtension)?.conforms(to: type)
            return isTyped == true ? given : given + suffix(type)
        }
        return L10n.Attachments.pastedImage(when: stamp(date, number)) + suffix(type)
    }

    /// What a photo is called: its name in the library, such as
    /// `IMG_0042.HEIC`. The picker hands some over named by an id nobody gave
    /// them, and those are "Photo" and the time.
    static func photoName(_ received: String, at date: Date, number: Int) -> String {
        let name = received as NSString
        guard UUID(uuidString: String(name.deletingPathExtension.prefix(36))) != nil else { return received }
        let type = name.pathExtension.isEmpty ? "" : ".\(name.pathExtension)"
        return L10n.Attachments.photoTaken(when: stamp(date, number)) + type
    }

    /// What a photo offered as `types` leaves behind: a Live Photo its motion.
    static func photoNote(_ types: [UTType], name: String) -> String? {
        types.contains { $0.conforms(to: .livePhoto) } ? L10n.Attachments.livePhoto(filename: name) : nil
    }

    /// `2026-12-27 14.03.05`, on this device's clock, with ` (2)` after it for
    /// the second of one paste. Digits and stops only: it is a file name.
    static func stamp(_ date: Date, _ number: Int, in zone: TimeZone = .current) -> String {
        let format = DateFormatter()
        format.locale = Locale(identifier: "en_US_POSIX")
        format.timeZone = zone
        format.dateFormat = "yyyy-MM-dd HH.mm.ss"
        return format.string(from: date) + (number > 1 ? " (\(number))" : "")
    }

    static func suffix(_ type: UTType) -> String {
        type.preferredFilenameExtension.map { ".\($0)" } ?? ""
    }

    @MainActor
    private static func fileURL(of provider: NSItemProvider) async throws -> URL {
        try await withCheckedThrowingContinuation { done in
            _ = provider.loadObject(ofClass: URL.self) { @Sendable url, error in
                if let url, url.isFileURL {
                    done.resume(returning: url)
                } else {
                    done.resume(throwing: error ?? Failure.unavailable)
                }
            }
        }
    }

    /// The system's own file is gone when its handler returns, so the copy is
    /// made inside it.
    @MainActor
    private static func copy(
        of provider: NSItemProvider, as type: UTType, named name: String
    ) async throws -> URL {
        try await withCheckedThrowingContinuation { done in
            _ = provider.loadFileRepresentation(forTypeIdentifier: type.identifier) { @Sendable url, error in
                done.resume(with: Result {
                    guard let url else { throw error ?? Failure.unavailable }
                    return try keep(url, named: name)
                })
            }
        }
    }

    /// Copy `file` under ``PreviewFiles`` as `name`.
    static func keep(_ file: URL, named name: String) throws -> URL {
        let kept = try PreviewFiles.place(id: "incoming-\(UUID().uuidString)", filename: name)
        do {
            try FileManager.default.copyItem(at: file, to: kept)
        } catch {
            PreviewFiles.remove(kept)
            throw error
        }
        return kept
    }
}

/// How attaching several files went, by name.
struct AttachReport: Equatable {
    struct Failure: Equatable {
        let name: String
        let reason: String
    }

    var added: [String] = []
    var failed: [Failure] = []
    var notes: [String] = []

    static func + (first: Self, then: Self) -> Self {
        Self(
            added: first.added + then.added,
            failed: first.failed + then.failed,
            notes: first.notes + then.notes
        )
    }

    /// What to tell the user, or `nil` when every file was added whole, which
    /// the list shows by itself. Beside a failure the files that were added
    /// are named too, so nobody has to compare two lists.
    var text: String? {
        guard !failed.isEmpty || !notes.isEmpty else { return nil }
        var lines = failed.map { L10n.Attachments.notAdded(filename: $0.name, reason: $0.reason) }
        if !failed.isEmpty, !added.isEmpty {
            lines.append(L10n.Attachments.added(filenames: added.formatted(.list(type: .and))))
        }
        return (lines + notes).joined(separator: "\n")
    }
}
