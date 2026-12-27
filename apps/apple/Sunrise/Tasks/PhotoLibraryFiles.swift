#if os(iOS)
import CoreTransferable
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// The photo picker's half of ``IncomingFile``.
///
/// The picker runs outside the app and hands over only what was picked, so the
/// app asks for no access to the photo library.
extension IncomingFile {
    /// The photos picked, in the order they were picked. Each is attached as
    /// the library holds it: `PhotosPicker` is asked for the current encoding,
    /// so an HEIC is not turned into a JPEG.
    @MainActor
    static func photos(_ items: [PhotosPickerItem], at date: Date = .now) -> [Self] {
        items.enumerated().map { index, item in
            let isLive = item.supportedContentTypes.contains { $0.conforms(to: .livePhoto) }
            return Self(name: L10n.Attachments.photoNumber(number: index + 1)) {
                guard let photo = try await item.loadTransferable(type: PickedPhoto.self) else {
                    throw Failure.unavailable
                }
                let name = photoName(photo.received, at: date, number: index + 1)
                let url = photo.copy.deletingLastPathComponent().appending(path: name)
                if url != photo.copy { try FileManager.default.moveItem(at: photo.copy, to: url) }
                return Opened(
                    url: url, isCopy: true,
                    note: isLive ? L10n.Attachments.livePhoto(filename: name) : nil
                )
            }
        }
    }
}

/// A photo's file as the picker hands it over.
private struct PickedPhoto: Transferable {
    /// What the picker called it.
    let received: String
    /// Our copy: the picker's own file is gone once it is received.
    let copy: URL

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .image) { picked in
            let name = picked.file.lastPathComponent
            return Self(received: name, copy: try IncomingFile.keep(picked.file, named: name))
        }
    }
}
#endif
