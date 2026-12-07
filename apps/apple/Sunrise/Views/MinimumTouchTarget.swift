import SwiftUI

/// A control's hit area at least 44 points on a side on iOS
/// (`docs/10-cross-cutting/accessibility.md` §Touch targets), whatever its
/// glyph measures. A Mac is pointed at, and keeps the control's own size.
struct MinimumTouchTarget: ViewModifier {
    func body(content: Content) -> some View {
        #if os(iOS)
        content
            .frame(minWidth: 44, minHeight: 44)
            .contentShape(.rect)
        #else
        content
        #endif
    }
}
