import SwiftUI
import Testing

@testable import Sunrise

/// How wide the recovery code's words are drawn, measured from the view.
///
/// The words never wrap, so a grid wider than what it was offered is one whose
/// words run off the sheet.
@MainActor
struct RecoveryWordGridTests {
    /// Eight letters, the longest a BIP-39 word is, all twenty-four times.
    private nonisolated static let longest = Array(repeating: "mountain", count: 24)

    /// What the sheet leaves the grid on a 375-point iPhone, the narrowest
    /// iOS 26 runs on: 28 points of padding on each side of the sheet, 12 on
    /// each side of the grid.
    private static let narrowest: CGFloat = 375 - 2 * 28 - 2 * 12

    /// Every length a word has, so the columns differ: four of these to a row
    /// fit as wide as their words, and not as wide as the widest four times.
    private nonisolated static let mixed = Array(repeating: ["mountain", "abstract", "zoo", "card"], count: 6)
        .flatMap(\.self)

    @Test(arguments: [longest, mixed])
    func theWordsFitTheNarrowestIPhone(words: [String]) {
        #expect(Self.size(of: words, offered: Self.narrowest).width <= Self.narrowest)
    }

    /// Fewer to a row is taller, and only where four do not fit.
    @Test
    func aWideSheetKeepsRowsOfFour() {
        let wide = Self.size(of: Self.longest, offered: 600)
        let narrow = Self.size(of: Self.longest, offered: Self.narrowest)
        #expect(wide.height < narrow.height)
    }

    /// Where four fit, the columns share the width evenly: drawn as wide as
    /// what it was offered, not packed at the left.
    @Test
    func theColumnsShareAWideSheet() {
        #expect(Self.size(of: Self.mixed, offered: 600).width == 600)
    }

    private static func size(of words: [String], offered width: CGFloat) -> CGSize {
        let grid = RecoveryWordGrid(words: words)
        let offered = CGSize(width: width, height: 2000)
        #if os(macOS)
        return NSHostingController(rootView: grid).sizeThatFits(in: offered)
        #else
        return UIHostingController(rootView: grid).sizeThatFits(in: offered)
        #endif
    }
}
