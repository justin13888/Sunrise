import SwiftUI

// Whether the user can read a row, and how far its list has to scroll until
// they can: `docs/08-features/keyboard.md` §Who has the keyboard. Every list
// asks here, so there is one answer to what covers a row.

/// Where one row is, and what lies over it, in its window's coordinates with
/// `y` growing downwards on both platforms.
struct RowPlace: Equatable {
    var row: CGRect
    /// What is left for rows: the scroll view, less the bars and the software
    /// keyboard it is inset for, and less whatever clips it.
    var clear: CGRect
    /// What is drawn over the rows inside that: pinned headings, the plan's
    /// summary, a popover's window.
    var covers: [CGRect] = []
    /// Whether something inside the list clips the row, where no scroll of the
    /// list would show it.
    var isCut = false
    /// How tall a line of text is.
    var line: CGFloat = 17

    /// How much of a row's edge may be hidden. Rows have at least this much
    /// air above and below their text.
    static let slack: CGFloat = 3

    /// The covers over any part of the row's width.
    private var over: [CGRect] {
        covers.filter { !$0.isEmpty && $0.minX < row.maxX && $0.maxX > row.minX }
    }

    /// Where the room for this row begins: the edge of the list, or of what is
    /// pinned to it.
    var top: CGFloat {
        over.sorted { $0.minY < $1.minY }.reduce(clear.minY) { edge, cover in
            cover.minY <= edge + 8 ? max(edge, cover.maxY) : edge
        }
    }

    /// Where it ends: the edge of the list, or of what is laid over its end.
    private var bottom: CGFloat {
        over.sorted { $0.maxY > $1.maxY }.reduce(clear.maxY) { edge, cover in
            cover.maxY >= edge - 8 ? min(edge, cover.minY) : edge
        }
    }

    /// Whether the user can read the row. All of it is in the open, or, if it
    /// is taller than the room, its first line and half a screenful are.
    var isReadable: Bool {
        let (top, bottom) = (top, bottom)
        guard !isCut, clear.width > 0, bottom > top else { return false }
        let across = min(row.maxX, clear.maxX) - max(row.minX, clear.minX)
        guard row.width > 0, across >= row.width * 0.75 else { return false }
        let slack = min(Self.slack, row.height / 4)
        var text = row.insetBy(dx: 0, dy: slack)
        guard text.minY >= clear.minY else { return false }
        if row.height > bottom - top {
            text.size.height = min(text.maxY, bottom) - text.minY
            guard text.height >= max(line, (bottom - top) / 2) else { return false }
        }
        return text.maxY <= bottom && !over.contains { $0.minY < text.maxY && $0.maxY > text.minY }
    }

    /// Whether one of ``covers`` is all that hides the row.
    var isOnlyCovered: Bool {
        var bare = self
        bare.covers = []
        return !isReadable && bare.isReadable
    }

    /// How far to scroll down until the row is readable; negative scrolls up.
    ///
    /// `heading` is how tall a heading may be that is pinned once the list has
    /// scrolled up: it is not there yet to be measured.
    func distance(heading: CGFloat = 0) -> CGFloat {
        guard !isReadable else { return 0 }
        let above = row.minY < clear.minY
        let start = above ? max(top, clear.minY + heading) : top
        if row.minY < top || row.height > bottom - start { return row.minY - start }
        return max(0, row.maxY - bottom)
    }
}

/// Which of one list's rows can be read, and the scroll that makes one so.
///
/// The cursor can be on a row that cannot be: after a scroll by hand, or in a
/// list just switched to. A key that acts on it then scrolls to it instead,
/// and the next press acts.
@MainActor
@Observable
final class RowSight {
    struct Request: Equatable {
        let id = UUID()
        let row: EntityRef
    }

    /// Which way a row that is not drawn is, and how far to go at a time.
    private struct Bearing {
        weak var list: PlatformScroller?
        var distance: CGFloat
    }

    /// The last row the list was asked to scroll to.
    private(set) var request: Request?
    /// A marker behind each row drawn, and more than one for a task that
    /// Upcoming draws on two days.
    @ObservationIgnored private let markers = NSHashTable<RowMarker>.weakObjects()
    /// A marker behind each thing drawn over the rows.
    @ObservationIgnored private let covers = NSHashTable<CoverMarker>.weakObjects()
    @ObservationIgnored private var scrolling: Task<Void, Never>?
    @ObservationIgnored private var bearing: Bearing?

    init() {
        #if os(iOS)
        _ = SoftwareKeyboard.shared // listening from now on
        #endif
    }

    func add(_ marker: RowMarker) {
        marker.sight = self
        markers.add(marker)
    }

    func add(_ cover: CoverMarker) { covers.add(cover) }

    func canSee(_ row: EntityRef) -> Bool {
        markers.allObjects.contains { $0.row == row && $0.isInSight }
    }

    func scroll(to row: EntityRef) { request = Request(row: row) }

    /// Scroll to the cursor each time it moves, and to every row asked for,
    /// until cancelled. `start` is the cursor the list was drawn with, and
    /// `draw` what ``bring(_:among:draw:)`` takes.
    ///
    /// Not a view's `onChange`: SwiftUI runs one of those only once in a
    /// frame, and drops what changes later in it ("tried to update multiple
    /// times per frame"). Two moves within a frame, from a held key or on a
    /// busy machine, would leave the list on the row the first one reached.
    func follow(
        _ selection: ListSelection, from start: EntityRef?, draw: @escaping (EntityRef) -> Void
    ) async {
        let (changes, change) = AsyncStream.makeStream(of: Void.self, bufferingPolicy: .bufferingNewest(1))
        func watched() -> (cursor: EntityRef?, request: Request?) {
            withObservationTracking { (selection.cursor, request) } onChange: { change.yield() }
        }
        var last = (cursor: start, request: request)
        change.yield()
        for await _ in changes {
            let now = watched()
            let row = now.cursor == last.cursor ? nil : now.cursor
            let asked = now.request == last.request ? nil : now.request?.row
            last = now
            guard let row = row ?? asked else { continue }
            bring(row, among: selection.ids) { draw(row) }
        }
    }

    /// Whether a key may act on the cursor's row. If the user cannot read the
    /// row, it may not, and the list scrolls to it.
    func admits(cursor: EntityRef?) -> Bool {
        guard let cursor, !canSee(cursor) else { return true }
        scroll(to: cursor)
        return false
    }

    /// Scroll `row` clear if something has just been drawn over it.
    func uncover(_ row: EntityRef?) {
        guard let row else { return }
        Task {
            try? await Task.sleep(for: .milliseconds(50)) // the cover is laid out by then
            let drawn = markers.allObjects.filter { $0.row == row }.compactMap(\.place)
            if !drawn.contains(where: \.isReadable), drawn.contains(where: \.isOnlyCovered) {
                scroll(to: row)
            }
        }
    }

    /// Scroll until `row` can be read.
    ///
    /// `order` is every row of the list from the top, and `draw` asks the list
    /// to draw this one, wherever it is: a lazy list has no view, and so no
    /// place, for a row far away. SwiftUI's guess at where such a row is can
    /// leave it undrawn, so after two asks the list is paged towards it.
    ///
    /// Measured again for a moment after the first scroll, because the lists
    /// lay out late: a heading is pinned, and rows drawn on the way turn out
    /// taller than was guessed, only once they have been scrolled to.
    func bring(_ row: EntityRef, among order: [EntityRef], draw: @escaping () -> Void) {
        scrolling?.cancel()
        takeBearing(of: row, among: order)
        if !step(to: row, first: true) { draw() }
        scrolling = Task { [weak self] in
            var (still, waited, asked) = (0, 0, 1)
            for _ in 1...60 + order.count where still < 3 {
                try? await Task.sleep(for: .milliseconds(16))
                guard let self, !Task.isCancelled else { return }
                if canSee(row) {
                    still += 1
                    continue
                }
                still = 0
                if step(to: row, first: false) {
                    waited += 1
                    if waited > 20 { return } // as clear as a scroll can make it
                } else if asked > 2 {
                    page(towards: row, among: order)
                } else {
                    waited += 1
                    if waited.isMultiple(of: 4) {
                        asked += 1
                        draw()
                    }
                }
            }
        }
    }

    /// Most of a screenful towards a row that is not drawn, from the row that
    /// is and comes nearest to it in the list.
    ///
    /// At a large text size the headings of a few empty days fill the screen.
    /// With no row drawn there, it goes on the way it was going, and turns
    /// back at the end of the list.
    private func page(towards row: EntityRef, among order: [EntityRef]) {
        takeBearing(of: row, among: order)
        guard let bearing, let list = bearing.list else { return }
        let before = list.offset
        list.inside.scroll(by: bearing.distance)
        if list.offset == before { self.bearing?.distance.negate() }
    }

    private func takeBearing(of row: EntityRef, among order: [EntityRef]) {
        let places = Dictionary(order.enumerated().map { ($1, $0) }, uniquingKeysWith: { first, _ in first })
        guard let wanted = places[row] else { return }
        let drawn = markers.allObjects.compactMap { marker in
            marker.place.flatMap { place in places[marker.row].map { (marker, $0, place.clear.height) } }
        }
        guard let (marker, index, height) = drawn.min(by: { abs($0.1 - wanted) < abs($1.1 - wanted) }) else {
            return
        }
        bearing = Bearing(list: marker.scroller, distance: height * (wanted < index ? -0.8 : 0.8))
    }

    /// One scroll towards the nearest place `row` is drawn. `false` if it is
    /// drawn nowhere.
    private func step(to row: EntityRef, first: Bool) -> Bool {
        let drawn = markers.allObjects.filter { $0.row == row }
            .compactMap { marker in marker.place.map { (marker: marker, place: $0) } }
        if drawn.contains(where: { $0.place.isReadable }) { return true }
        let ways = drawn.map { way in
            (way.marker, way.place.distance(heading: first ? tallestHeading(over: way.marker) : 0))
        }
        guard let (marker, distance) = ways.min(by: { abs($0.1) < abs($1.1) }) else { return false }
        if distance != 0 { marker.scroll(by: distance) }
        return true
    }

    private func tallestHeading(over marker: RowMarker) -> CGFloat {
        covers.allObjects.filter { $0.scroller != nil && $0.scroller === marker.scroller }
            .compactMap(\.place?.height).max() ?? 0
    }

    /// What is drawn over the rows in `window`.
    fileprivate func covers(in window: PlatformWindow) -> [CGRect] {
        covers.allObjects.filter { $0.window === window }.compactMap(\.place)
    }
}

/// Marks a row to its list's ``RowSight``.
///
/// A platform view, measured when a key is pressed. SwiftUI's own
/// `onScrollVisibilityChange` never says that a row left a Mac `List`, and
/// calls the rows it draws ahead of the scroll visible.
struct RowSighting: ViewModifier {
    let row: EntityRef
    let sight: RowSight

    func body(content: Content) -> some View {
        content.background {
            Marker { RowMarker() } update: { marker in
                marker.row = row
                if marker.sight !== sight { sight.add(marker) }
            }
            .accessibilityHidden(true)
        }
    }
}

/// Marks what is drawn over a list's rows: a heading that is pinned while they
/// scroll under it, or a note over the top of them.
struct RowCover: ViewModifier {
    let sight: RowSight

    func body(content: Content) -> some View {
        content.background {
            Marker { CoverMarker() } update: { sight.add($0) }
                .accessibilityHidden(true)
        }
    }
}

/// A view drawn as nothing, there to be measured.
class SightMarker: PlatformView {
    #if os(macOS)
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    #else
    override init(frame: CGRect) {
        super.init(frame: frame)
        isUserInteractionEnabled = false
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }
    #endif
}

/// The view behind something that covers rows.
final class CoverMarker: SightMarker {
    /// Where it is, or `nil` while it is not drawn. A `List` gives a heading a
    /// band wider and taller than its own text.
    var place: CGRect? {
        guard isDrawn else { return nil }
        let band = sequence(first: self as PlatformView, next: \.superview).first(where: \.isHeadingBand)
        return (band ?? self).onWindow
    }
}

/// The view behind a row that can say whether the row can be read.
final class RowMarker: SightMarker {
    fileprivate(set) var row: EntityRef = ""
    fileprivate(set) weak var sight: RowSight?

    /// Where the row is, or `nil` while it is not drawn.
    var place: RowPlace? {
        guard let window, isDrawn else { return nil }
        return RowPlace(
            row: onWindow,
            clear: room(in: window),
            covers: (sight?.covers(in: window) ?? []) + window.windowsOver,
            isCut: isCut,
            line: lineHeight
        )
    }

    private var isCut: Bool {
        let row = onWindow.insetBy(dx: RowPlace.slack, dy: RowPlace.slack)
        return sequence(first: self as PlatformView, next: \.superview)
            .prefix { $0 !== scroller?.inside }
            .contains { $0.clipsToBounds && !$0.onWindow.contains(row) }
    }

    /// Whether the row can be read: nothing known of is over it, and nothing
    /// else answers for the pixels it is on.
    var isInSight: Bool {
        guard let place, place.isReadable else { return false }
        let seen = place.row.intersection(place.clear)
        return [0.1, 0.5].allSatisfy { along in
            isInFront(at: CGPoint(x: seen.minX + seen.width * along, y: seen.midY))
        }
    }

    /// Whether `point` belongs to this row's list. A sidebar or a panel laid
    /// over the list answers for itself.
    private func isInFront(at point: CGPoint) -> Bool {
        guard let list = scroller, let hit = window?.view(at: point) else { return true }
        return hit.isDescendant(of: list) || list.isDescendant(of: hit)
    }
}

#if os(macOS)
typealias PlatformView = NSView
typealias PlatformWindow = NSWindow
typealias PlatformScroller = NSScrollView

private struct Marker<Drawn: SightMarker>: NSViewRepresentable {
    let make: () -> Drawn
    let update: (Drawn) -> Void

    func makeNSView(context: Context) -> Drawn { make() }
    func updateNSView(_ marker: Drawn, context: Context) { update(marker) }
}

private extension NSView {
    var scroller: NSScrollView? { enclosingScrollView }
    var isDrawn: Bool { window != nil && !isHiddenOrHasHiddenAncestor }
    var isHeadingBand: Bool { self is NSTableRowView }
    var onWindow: CGRect { onWindow(bounds) }

    func onWindow(_ rect: CGRect) -> CGRect {
        let there = convert(rect, to: nil)
        return CGRect(x: there.minX, y: -there.maxY, width: there.width, height: there.height)
    }

    /// What the window and every scroll view around this leave. Not
    /// `visibleRect`: for a view that does not clip, which is the default, it
    /// reaches outside the view.
    func room(in window: NSWindow) -> CGRect {
        let frame = window.contentView?.superview ?? self
        let around: NSView = scroller?.contentView ?? self
        return sequence(first: around, next: \.superview).reduce(frame.onWindow) { room, view in
            guard let clip = view as? NSClipView else {
                return view.clipsToBounds ? room.intersection(view.onWindow) : room
            }
            let insets = clip.contentInsets
            var clear = clip.bounds
            clear.origin.x += insets.left
            clear.size.width -= insets.left + insets.right
            clear.origin.y += clip.isFlipped ? insets.top : insets.bottom
            clear.size.height -= insets.top + insets.bottom
            return room.intersection(clip.onWindow(clear))
        }
    }

    /// Scroll the list `distance` further down.
    func scroll(by distance: CGFloat) {
        guard let scroller else { return }
        let clip = scroller.contentView
        var bounds = clip.bounds
        bounds.origin.y += clip.isFlipped ? distance : -distance
        clip.scroll(to: clip.constrainBoundsRect(bounds).origin)
        scroller.reflectScrolledClipView(clip)
    }

    var lineHeight: CGFloat {
        let font = NSFont.preferredFont(forTextStyle: .body)
        return font.ascender - font.descender
    }
}

private extension NSScrollView {
    /// The view its content is in.
    var inside: NSView { contentView }
    var offset: CGFloat { contentView.bounds.minY }
}

private extension NSWindow {
    /// A popover is a window over this one, and may leave the keys here.
    var windowsOver: [CGRect] {
        (childWindows ?? []).filter { $0.isVisible && $0.alphaValue > 0 }.map { child in
            let there = convertFromScreen(child.frame)
            return CGRect(x: there.minX, y: -there.maxY, width: there.width, height: there.height)
        }
    }

    func view(at point: CGPoint) -> NSView? {
        contentView?.superview?.hitTest(CGPoint(x: point.x, y: -point.y))
    }
}
#else
typealias PlatformView = UIView
typealias PlatformWindow = UIWindow
typealias PlatformScroller = UIScrollView

private struct Marker<Drawn: SightMarker>: UIViewRepresentable {
    let make: () -> Drawn
    let update: (Drawn) -> Void

    func makeUIView(context: Context) -> Drawn { make() }
    func updateUIView(_ marker: Drawn, context: Context) { update(marker) }
}

private extension UIView {
    var scroller: UIScrollView? {
        sequence(first: self, next: \.superview).lazy.compactMap { $0 as? UIScrollView }.first
    }

    var isDrawn: Bool {
        window != nil && !sequence(first: self, next: \.superview).contains { $0.isHidden || $0.alpha < 0.01 }
    }

    var isHeadingBand: Bool { self is UICollectionReusableView || self is UITableViewHeaderFooterView }
    var onWindow: CGRect { convert(bounds, to: nil) }

    /// What the window and every scroll view around this leave, clear of the
    /// bars and the software keyboard they are inset for.
    func room(in window: UIWindow) -> CGRect {
        let around: UIView = scroller ?? self
        return sequence(first: around, next: \.superview).reduce(window.bounds) { room, view in
            if let scroll = view as? UIScrollView {
                let clear = scroll.bounds.inset(by: scroll.adjustedContentInset)
                return room.intersection(scroll.convert(clear, to: nil))
            }
            return view.clipsToBounds ? room.intersection(view.onWindow) : room
        }
    }

    /// Scroll the list `distance` further down.
    func scroll(by distance: CGFloat) {
        guard let scroller, !scroller.isTracking else { return }
        let insets = scroller.adjustedContentInset
        let end = scroller.contentSize.height + insets.bottom - scroller.bounds.height
        let wanted = min(scroller.contentOffset.y + distance, end)
        scroller.setContentOffset(
            CGPoint(x: scroller.contentOffset.x, y: max(wanted, -insets.top)), animated: false
        )
    }

    var lineHeight: CGFloat {
        UIFont.preferredFont(forTextStyle: .body, compatibleWith: traitCollection).lineHeight
    }
}

private extension UIScrollView {
    /// The view its content is in.
    var inside: UIView { self }
    var offset: CGFloat { contentOffset.y }
}

private extension UIWindow {
    /// The software keyboard is a window over this one. Anything presented is
    /// in this one, and takes the keys.
    var windowsOver: [CGRect] {
        [convert(SoftwareKeyboard.shared.frame, from: screen.coordinateSpace)]
    }

    func view(at point: CGPoint) -> UIView? { hitTest(point, with: nil) }
}
#endif
