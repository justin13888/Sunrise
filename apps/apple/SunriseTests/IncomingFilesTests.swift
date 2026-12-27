import SwiftUI
import Testing
import UniformTypeIdentifiers

@testable import Sunrise

/// Every way onto a task but a single picked file (#1489): several at once, a
/// paste, and what a photo is called. A paste is given to the app as item
/// providers, so these make their own and leave the clipboard alone.
@MainActor
struct IncomingFilesTests {
    private static let png = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] + "not a picture".utf8)
    /// 2026-12-27 14:03:05 UTC.
    private static let when = Date(timeIntervalSince1970: 1_798_380_185)

    private func file(_ name: String, _ text: String) throws -> URL {
        let folder = FileManager.default.temporaryDirectory
            .appending(path: "sunrise-incoming-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let url = folder.appending(path: name)
        try Data(text.utf8).write(to: url)
        return url
    }

    private func model(_ vault: borrowing TestVault) async throws -> AttachmentsModel {
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.create(try await vault.bridge.previewCapture(
            "File the tax return", timeZone: Fixture.zone
        ).draft)
        let task = try #require(list.tasks.first).id
        return AttachmentsModel(bridge: vault.bridge, task: task, syncs: false)
    }

    /// An item offering `data` as each of `types`, as the system hands a
    /// copied picture over.
    private func provider(_ types: [UTType], _ data: Data, name: String? = nil) -> NSItemProvider {
        let provider = NSItemProvider()
        for type in types {
            provider.registerDataRepresentation(
                forTypeIdentifier: type.identifier, visibility: .all
            ) { done in
                done(data, nil)
                return nil
            }
        }
        provider.suggestedName = name
        return provider
    }

    private func names(_ providers: [NSItemProvider]) -> [String] {
        IncomingFile.pasted(providers, at: Self.when).map(\.name)
    }

    // MARK: - Several at once

    /// Every one is added, in order, and the list is all there is to say.
    @Test
    func severalFilesAreAddedInOrder() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        let urls = try [file("a.txt", "a"), file("b.txt", "b"), file("c.txt", "c")]
        await model.attach(urls.map(IncomingFile.file))
        #expect(model.rows.map(\.item.filename) == ["a.txt", "b.txt", "c.txt"])
        #expect(model.attachReport?.text == nil)
        #expect(!model.isBusy)
        await vault.bridge.shutdown()
    }

    /// One that cannot be added stops neither of the others, and the report
    /// names all three. It outlives the refresh that the upload of the others
    /// brings, and goes with the next files added.
    @Test
    func aPartialFailureNamesWhatWasAddedAndWhatWasNot() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        let urls = try [file("a.txt", "a"), file("empty.txt", ""), file("c.txt", "c")]
        await model.attach(urls.map(IncomingFile.file))

        #expect(model.rows.map(\.item.filename) == ["a.txt", "c.txt"])
        #expect(model.attachReport?.added == ["a.txt", "c.txt"])
        #expect(model.attachReport?.failed.map(\.name) == ["empty.txt"])
        await model.refresh()
        let text = try #require(model.attachReport?.text)
        let lines = text.components(separatedBy: "\n")
        #expect(lines.count == 2)
        #expect(lines.first?.hasPrefix("empty.txt was not added: ") == true)
        #expect(lines.last == "Added: a.txt and c.txt")

        await model.attach([.file(try file("d.txt", "d"))])
        #expect(model.attachReport?.text == nil)
        await vault.bridge.shutdown()
    }

    /// What an incoming file could not bring is said although it was added.
    @Test
    func aNoteIsShownBesideASuccess() {
        let report = AttachReport(added: ["a.heic"], failed: [], notes: ["a.heic is a Live Photo."])
        #expect(report.text == "a.heic is a Live Photo.")
    }

    /// The task's row says how many files it has, from the one read a list
    /// makes, and a removed one no longer counts.
    @Test
    func aListsRowsCarryTheirFiles() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        await model.attach(try [file("a.txt", "a"), file("b.txt", "b")].map(IncomingFile.file))
        let list = TaskListModel(bridge: vault.bridge, kind: .inbox)
        await list.refresh()
        let task = try #require(list.tasks.first)
        #expect(list.facets(for: task).attachments == 2)
        for row in model.rows { await model.detach(row) }
        await list.refresh()
        #expect(list.facets(for: task).attachments == 0)
        await vault.bridge.shutdown()
    }

    // MARK: - Pasting

    /// A pasted image is attached in the format it was copied in, byte for
    /// byte, and its copy on disk is gone afterwards.
    @Test
    func aPastedImageKeepsItsBytesAndType() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        let pasted = IncomingFile.pasted([provider([.tiff, .png], Self.png)], at: Self.when)
        await model.attach(pasted)

        let row = try #require(model.rows.first)
        #expect(row.item.mimeType == "image/png")
        #expect(row.item.filename.hasPrefix("Pasted image 2026-12-2"))
        #expect(row.item.filename.hasSuffix(".png"))
        #expect(try await vault.bridge.attachmentBytes(row.id) == Self.png)
        let left = try? FileManager.default.contentsOfDirectory(atPath: PreviewFiles.launch.path())
        #expect(left?.contains { $0.hasPrefix("incoming-") } != true)
        await vault.bridge.shutdown()
    }

    /// Files copied in Finder come with a picture of their icon. The files are
    /// what is attached, under their own names, all of them.
    @Test
    func pastedFilesAreAttachedAndNotTheirIcons() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        let urls = try [file("lease.txt", "the lease"), file("map.txt", "the map")]
        let providers = urls.map { url in
            let item = provider([.icns, .tiff], Self.png)
            item.registerObject(url as NSURL, visibility: .all)
            return item
        }
        await model.attach(IncomingFile.pasted(providers))
        #expect(model.rows.map(\.item.filename) == ["lease.txt", "map.txt"])
        #expect(model.rows.map(\.item.mimeType) == ["text/plain", "text/plain"])
        #expect(model.attachReport?.text == nil)
        #expect(urls.allSatisfy { FileManager.default.fileExists(atPath: $0.path()) })
        await vault.bridge.shutdown()
    }

    /// Text is no file, so there is nothing of it to attach, here or in what
    /// the paste button and ⌘V ask for.
    @Test
    func textIsNotAttached() {
        #expect(names([NSItemProvider(object: "Call the bank" as NSString)]).isEmpty)
        #expect(AttachmentIntake.pasteTypes.allSatisfy { !UTType.utf8PlainText.conforms(to: $0) })
        #expect(AttachmentIntake.pasteTypes.allSatisfy { !UTType.url.conforms(to: $0) })
    }

    @Test
    func aPastedImageIsNamed() {
        let plain = names([provider([.png], Self.png), provider([.jpeg], Self.png)])
        #expect(plain.count == 2)
        #expect(plain.first?.wholeMatch(of: /Pasted image \d{4}-\d\d-\d\d \d\d\.\d\d\.\d\d\.png/) != nil)
        #expect(plain.last?.hasSuffix(" (2).jpeg") == true)
        #expect(names([provider([.png], Self.png, name: "Sunrise")]) == ["Sunrise.png"])
        #expect(names([provider([.png], Self.png, name: "a/b.png")]) == ["a-b.png"])
        let utc = TimeZone(identifier: "UTC") ?? .current
        #expect(IncomingFile.stamp(Self.when, 1, in: utc) == "2026-12-27 14.03.05")
    }

    /// The system offers a PNG as TIFF as well; the PNG is taken. An icon is
    /// no picture of anything, and TIFF is taken when it is all there is.
    @Test
    func theCompressedImageIsPreferred() {
        #expect(IncomingFile.imageType(among: [.tiff, .png]) == .png)
        #expect(IncomingFile.imageType(among: [.heic, .jpeg]) == .heic)
        #expect(IncomingFile.imageType(among: [.icns, .tiff]) == .tiff)
        #expect(IncomingFile.imageType(among: [.icns, .plainText]) == nil)
    }

    /// An image the other app never hands over is reported by the name it
    /// would have had.
    @Test
    func aPasteThatIsNotHandedOverIsReported() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        let broken = NSItemProvider()
        broken.registerDataRepresentation(
            forTypeIdentifier: UTType.png.identifier, visibility: .all
        ) { done in
            done(nil, CocoaError(.fileReadUnknown))
            return nil
        }
        broken.suggestedName = "Chart"
        await model.attach(IncomingFile.pasted([broken]))
        #expect(model.rows.isEmpty)
        #expect(model.attachReport?.failed.map(\.name) == ["Chart.png"])
        await vault.bridge.shutdown()
    }

    #if os(macOS)
    /// ⌘V goes to what has the focus. Clicking the pane gives it that, and the
    /// first file added must not take it away, or a second ⌘V does nothing.
    @Test
    func thePaneKeepsTheFocusOnceItHasAFile() async throws {
        let vault = try await TestVault()
        let model = try await model(vault)
        let stage = Stage(width: 500, height: 500) { AttachmentsView(model: model) }
        defer { stage.window.orderOut(nil) }
        try await _Concurrency.Task.sleep(for: .milliseconds(500))
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            stage.window.sendEvent(try #require(NSEvent.mouseEvent(
                with: type, location: CGPoint(x: 250, y: 300), modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: stage.window.windowNumber, context: nil,
                eventNumber: 0, clickCount: 1, pressure: 1
            )))
        }
        try await _Concurrency.Task.sleep(for: .milliseconds(300))
        #expect(stage.window.firstResponder !== stage.window, "a click focuses the pane")
        await model.attach([.file(try file("a.txt", "a"))])
        try await _Concurrency.Task.sleep(for: .milliseconds(500))
        #expect(stage.window.firstResponder !== stage.window, "and it still has the focus")
        await vault.bridge.shutdown()
    }
    #endif

    // MARK: - Photos

    /// A photo keeps the library's name, and one handed over under an id gets
    /// a name a person can read.
    @Test
    func aPhotoIsNamed() {
        #expect(IncomingFile.photoName("IMG_0042.HEIC", at: Self.when, number: 1) == "IMG_0042.HEIC")
        let unnamed = IncomingFile.photoName(
            "E621E1F8-C36C-495A-93FC-0C247A3E6E5F.jpeg", at: Self.when, number: 2
        )
        #expect(unnamed.wholeMatch(of: /Photo \d{4}-\d\d-\d\d \d\d\.\d\d\.\d\d \(2\)\.jpeg/) != nil)
    }
}
