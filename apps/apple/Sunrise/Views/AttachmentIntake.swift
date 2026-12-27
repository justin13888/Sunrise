#if os(iOS)
import PhotosUI
#endif
import SwiftUI
import UniformTypeIdentifiers

/// The buttons that add files to a task: Attach and Paste on the Mac, and on
/// iPhone and iPad an Attach menu of the system's file and photo pickers.
/// Each takes several at once.
struct AttachButtons: View {
    let model: AttachmentsModel

    @State private var choosingFiles = false
    #if os(iOS)
    @State private var choosingPhotos = false
    @State private var photos: [PhotosPickerItem] = []
    #endif

    var body: some View {
        buttons
            .disabledUnlessEditable(.attachment)
            .fileImporter(
                isPresented: $choosingFiles,
                allowedContentTypes: [.item],
                allowsMultipleSelection: true
            ) { result in
                switch result {
                case let .success(urls): Task { await model.attach(urls.map(IncomingFile.file)) }
                case let .failure(error): model.pickingFailed(error)
                }
            }
    }

    #if os(macOS)
    @ViewBuilder
    private var buttons: some View {
        // The system's own button: it is enabled only while the clipboard
        // holds something it takes, and reading it raises no prompt.
        PasteButton(supportedContentTypes: AttachmentIntake.pasteTypes) { providers in
            Task { await model.attach(IncomingFile.pasted(providers)) }
        }
        .accessibilityIdentifier("paste-attachment")
        Button(L10n.Attachments.attach, systemImage: "paperclip") { choosingFiles = true }
            .accessibilityIdentifier("attach-file")
    }
    #else
    private var buttons: some View {
        Menu(L10n.Attachments.attach, systemImage: "paperclip") {
            Button(L10n.Attachments.choosePhotos, systemImage: "photo.on.rectangle") { choosingPhotos = true }
            Button(L10n.Attachments.chooseFiles, systemImage: "folder") { choosingFiles = true }
        }
        .accessibilityIdentifier("attach-file")
        .photosPicker(
            isPresented: $choosingPhotos,
            selection: $photos,
            selectionBehavior: .ordered,
            matching: .images,
            preferredItemEncoding: .current
        )
        .onChange(of: photos) { _, picked in
            guard !picked.isEmpty else { return }
            photos = []
            Task { await model.attach(IncomingFile.photos(picked)) }
        }
    }
    #endif
}

/// The ways into a task's attachments that are not a button: a drop, and on
/// the Mac ⌘V.
///
/// ⌘V reaches this only while the pane has the focus. A text field that has it
/// keeps every paste: text goes in as text, and an image, which a field
/// cannot hold, does nothing there. The field may be one of another screen,
/// such as the capture bar, so attaching to this task instead would be a guess.
struct AttachmentIntake: ViewModifier {
    /// What a paste can attach. No text: a sentence on the clipboard is not a
    /// file.
    static let pasteTypes: [UTType] = [.fileURL, .image]

    let model: AttachmentsModel
    @Environment(\.editGate) private var gate

    private var isEditable: Bool { gate?.allows(.attachment) ?? true }

    func body(content: Content) -> some View {
        content
            .dropDestination(for: URL.self) { urls, _ in
                guard isEditable, !urls.isEmpty else { return false }
                Task { await model.attach(urls.map(IncomingFile.file)) }
                return true
            }
            #if os(macOS)
            // The pane itself takes the focus when it is clicked, and not only
            // what is in it: the first file added replaces the empty message,
            // and the focus would go with it, and the next ⌘V nowhere.
            .focusable(interactions: .edit)
            .onPasteCommand(of: Self.pasteTypes) { providers in
                guard isEditable else { return }
                Task { await model.attach(IncomingFile.pasted(providers)) }
            }
            #endif
    }
}
