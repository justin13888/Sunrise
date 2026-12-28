import SwiftUI

/// A sheet's content with its buttons under it, whatever the text size.
///
/// On iOS the content scrolls and the buttons stay below it, side by side or,
/// at the accessibility sizes, one over another. Where they would then take
/// most of the sheet, as with the keyboard up, they follow the content instead.
/// A sheet there is as tall as the screen and no taller, so a plain stack
/// longer than that puts its last lines and its buttons past the edge, and
/// where the sheet refuses the swipe there is then no way on and no way out. A Mac's text does not grow and its
/// sheet grows to its content, so there this is the plain stack.
///
/// For a sheet that is not a `Form` or a `List`, which scroll already.
struct SheetScaffold<Content: View, Actions: View>: View {
    /// Which step of the sheet is on screen. A new one starts at its top.
    let step: AnyHashable
    var padding: CGFloat = 28
    var spacing: CGFloat = 16
    /// Whether the buttons wait until the end of the content has been on
    /// screen. Until then their place is taken by one that scrolls a page.
    var mustReachEnd = false
    @ViewBuilder let content: () -> Content
    /// Laid out by the scaffold, against the trailing edge. ``SheetGap`` pushes
    /// what comes before it to the leading one.
    @ViewBuilder let actions: () -> Actions

    var body: some View {
        #if os(macOS)
        VStack(alignment: .leading, spacing: spacing) {
            content()
            Spacer(minLength: 0)
            HStack(content: actions)
                .frame(maxWidth: .infinity, alignment: .trailing)
        }
        .padding(padding)
        #else
        ScrollingSheet(
            padding: padding,
            spacing: spacing,
            mustReachEnd: mustReachEnd,
            content: content,
            actions: actions
        )
        .id(step)
        #endif
    }
}

/// The room between a sheet's leading and trailing buttons. A `Spacer` would
/// take the height of the sheet where the buttons are stacked.
struct SheetGap: View {
    var body: some View {
        Spacer(minLength: 0).frame(maxHeight: 0)
    }
}

/// A name, and what belongs to it at the trailing edge: beside it, or under it
/// at the accessibility text sizes, where the two no longer fit on one line.
struct TrailingRow<Leading: View, Trailing: View>: View {
    var alignment: VerticalAlignment = .center
    @ViewBuilder let leading: () -> Leading
    @ViewBuilder let trailing: () -> Trailing
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        if dynamicTypeSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: 4) {
                leading()
                trailing()
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            HStack(alignment: alignment) {
                leading()
                Spacer(minLength: 12)
                trailing()
            }
        }
    }
}

#if !os(macOS)
/// ``SheetScaffold`` on iOS, one step of it.
private struct ScrollingSheet<Content: View, Actions: View>: View {
    let padding: CGFloat
    let spacing: CGFloat
    let mustReachEnd: Bool
    let content: () -> Content
    let actions: () -> Actions

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var position = ScrollPosition(edge: .top)
    @State private var reach = SheetReach()
    /// Stays true once it is: scrolling back up to check a word does not take
    /// the buttons away again.
    @State private var hasReachedEnd = false
    @State private var height: CGFloat = 0

    /// Stacked buttons at the largest size are up to 300 points tall. A sheet
    /// on the smallest iPhone has 637, and 377 over the keyboard.
    private var actionsFollowContent: Bool {
        dynamicTypeSize.isAccessibilitySize && height < 480 && !mustReachEnd
    }

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: spacing) {
                    content()
                    if actionsFollowContent { arrangedActions }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding([.horizontal, .top], padding)
                .padding(.bottom, spacing)
            }
            .scrollPosition($position)
            .scrollBounceBehavior(.basedOnSize)
            .scrollDismissesKeyboard(.interactively)
            .scrollIndicatorsFlash(onAppear: true)
            .onScrollGeometryChange(for: SheetReach.self, of: SheetReach.init) { _, now in
                reach = now
                if now.isAtEnd { hasReachedEnd = true }
            }
            if !actionsFollowContent {
                // Content going under the buttons is cut by a line, so a gap
                // that happens to fall there does not read as the end.
                Divider().opacity(reach.isAtEnd ? 0 : 1)
                footer
                    .padding(.horizontal, padding)
                    .padding(.vertical, 12)
            }
        }
        .onGeometryChange(for: CGFloat.self, of: \.size.height) { height = $0 }
    }

    @ViewBuilder
    private var footer: some View {
        if mustReachEnd, !hasReachedEnd {
            Button(L10n.Recovery.moreBelow, systemImage: "chevron.down") {
                withAnimation(Motion.standard(reduceMotion: reduceMotion)) {
                    position.scrollTo(y: reach.nextTop)
                }
            }
            .keyboardShortcut(.defaultAction)
            .frame(maxWidth: .infinity)
            .accessibilityIdentifier("sheet.more")
        } else {
            arrangedActions
        }
    }

    private var arrangedActions: some View {
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .trailing, spacing: 12))
            : AnyLayout(HStackLayout())
        return layout { actions() }
            // Long labels wrap; given less height they would be cut short.
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .trailing)
    }
}

/// How far down its content a sheet is.
struct SheetReach: Equatable {
    /// The lowest point of the content on screen.
    var bottom: CGFloat = 0
    /// The height of content one screen of it shows.
    var page: CGFloat = 0
    var content: CGFloat = 0
    var topInset: CGFloat = 0

    /// False before the first layout, which has measured nothing yet.
    var isAtEnd: Bool {
        page > 0 && content > 0 && bottom >= content - 1
    }

    /// Where to scroll to for the next page, less a fifth of one: the lines at
    /// the bottom are still on screen afterwards, so none is passed unseen.
    /// Past the end the scroll view stops at the end.
    var nextTop: CGFloat {
        bottom - page * 0.2 - topInset
    }
}

extension SheetReach {
    init(_ geometry: ScrollGeometry) {
        // The visible rectangle reaches under a status bar or a home
        // indicator; `containerSize` is what is left between them.
        self.init(
            bottom: geometry.visibleRect.maxY - geometry.contentInsets.bottom,
            page: geometry.containerSize.height,
            content: geometry.contentSize.height,
            topInset: geometry.contentInsets.top
        )
    }
}
#endif
