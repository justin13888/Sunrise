import SwiftUI

/// The calendar toolbar's two arrangements, over the same four subviews in
/// this order: the span picker, the stepper, the date and the snap picker.
///
/// **Wide**, when the controls fit on one line with room for the date's
/// longest word: the span picker at 140 points, the stepper, the date, and
/// the snap picker at 130 points (more, once larger text needs it) against
/// the trailing edge. The date is on one line where there is room for it, and
/// wraps at its words where there is not.
///
/// **Stacked** otherwise: the span picker beside the snap picker, then the
/// stepper with the date beside it, or below it once `dateBelowStepper` (the
/// accessibility text sizes). The stepper keeps its width and the date wraps
/// at its words in what is left, so it is never offered less than a word,
/// which is what once wrapped it into a column of single characters.
///
/// One layout rather than a `ViewThatFits` of two rows, so crossing from one
/// arrangement to the other moves the views without replacing them, which is
/// what the accessibility audit needs to follow the text as it grows (#1438).
struct CalendarToolbarLayout: Layout {
    var dateBelowStepper: Bool

    private static let spanWidth: CGFloat = 140
    private static let snapWidth: CGFloat = 130
    private static let gap: CGFloat = 12
    private static let rowGap: CGFloat = 8

    private struct Parts {
        let span: LayoutSubview
        let stepper: LayoutSubview
        let date: LayoutSubview
        let snap: LayoutSubview

        init?(_ subviews: LayoutSubviews) {
            guard subviews.count == 4 else { return nil }
            span = subviews[0]
            stepper = subviews[1]
            date = subviews[2]
            snap = subviews[3]
        }
    }

    /// The layout's size and each subview's frame, in subview order, relative
    /// to the layout's origin.
    private struct Arrangement {
        var size: CGSize
        var frames: [CGRect]
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let parts = Parts(subviews) else { return .zero }
        return arrange(parts, width: proposal.width).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let parts = Parts(subviews) else { return }
        let frames = arrange(parts, width: bounds.width).frames
        for (subview, frame) in zip(subviews, frames) {
            subview.place(
                at: CGPoint(x: bounds.minX + frame.midX, y: bounds.minY + frame.midY),
                anchor: .center,
                proposal: ProposedViewSize(frame.size)
            )
        }
    }

    /// The snap picker's width in the wide row: 130 points, or more once
    /// larger text needs it, so its value is never cut off.
    private func snapWidth(_ parts: Parts) -> CGFloat {
        max(Self.snapWidth, parts.snap.sizeThatFits(.unspecified).width)
    }

    /// The wide row's width less the date's: the two pickers, the stepper,
    /// and a gap between each.
    private func wideControlsWidth(_ parts: Parts) -> CGFloat {
        Self.spanWidth + snapWidth(parts)
            + parts.stepper.sizeThatFits(.unspecified).width
            + 4 * Self.gap
    }

    /// Whether the wide row fits `width`: the controls, and the date in half
    /// its one-line width, since the date wraps in the wide row too. Half is
    /// two lines, and wider than the date's longest word ("December") at
    /// every text size, so the date is never offered less than a word.
    ///
    /// Two lines rather than one, so the answer hardly moves as the text
    /// grows: a regular-width iPad takes the wide row at every text size and
    /// a phone the stacked one, and the auditor, which steps the text size up
    /// while it watches, never sees the views move from one arrangement to the
    /// other mid-audit.
    private func fitsWide(_ parts: Parts, width: CGFloat) -> Bool {
        let twoLineDate = parts.date.sizeThatFits(.unspecified).width / 2
        return wideControlsWidth(parts) + twoLineDate <= width
    }

    /// An unbounded proposal asks for the ideal size: the wide row with the
    /// date on one line.
    private func arrange(_ parts: Parts, width: CGFloat?) -> Arrangement {
        guard let width else {
            let ideal = wideControlsWidth(parts) + parts.date.sizeThatFits(.unspecified).width
            return wide(parts, width: ideal)
        }
        return fitsWide(parts, width: width) ? wide(parts, width: width) : stacked(parts, width: width)
    }

    private func wide(_ parts: Parts, width: CGFloat) -> Arrangement {
        let span = parts.span.sizeThatFits(ProposedViewSize(width: Self.spanWidth, height: nil))
        let stepper = parts.stepper.sizeThatFits(.unspecified)
        let snapWidth = snapWidth(parts)
        let snap = parts.snap.sizeThatFits(ProposedViewSize(width: snapWidth, height: nil))
        // The date on one line where there is room, and wrapped at its words
        // in what the controls leave where there is not.
        let room = max(width - wideControlsWidth(parts), 0)
        let dateWidth = min(parts.date.sizeThatFits(.unspecified).width, room)
        let date = parts.date.sizeThatFits(ProposedViewSize(width: dateWidth, height: nil))
        let height = max(span.height, stepper.height, date.height, snap.height)
        func centred(_ x: CGFloat, _ width: CGFloat, _ size: CGSize) -> CGRect {
            CGRect(x: x, y: (height - size.height) / 2, width: width, height: size.height)
        }
        let spanFrame = centred(0, Self.spanWidth, span)
        let stepperFrame = centred(spanFrame.maxX + Self.gap, stepper.width, stepper)
        let dateFrame = centred(stepperFrame.maxX + Self.gap, dateWidth, date)
        let snapFrame = centred(width - snapWidth, snapWidth, snap)
        return Arrangement(
            size: CGSize(width: width, height: height),
            frames: [spanFrame, stepperFrame, dateFrame, snapFrame]
        )
    }

    private func stacked(_ parts: Parts, width: CGFloat) -> Arrangement {
        // Row one: the snap picker at its natural width, the span picker
        // taking what is left.
        let snap = parts.snap.sizeThatFits(.unspecified)
        let spanWidth = max(width - snap.width - Self.gap, 0)
        let span = parts.span.sizeThatFits(ProposedViewSize(width: spanWidth, height: nil))
        let rowOne = max(span.height, snap.height)
        let spanFrame = CGRect(x: 0, y: (rowOne - span.height) / 2, width: spanWidth, height: span.height)
        let snapFrame = CGRect(
            x: width - snap.width, y: (rowOne - snap.height) / 2,
            width: snap.width, height: snap.height
        )
        // Row two: the stepper, and the date beside it or below it.
        let stepper = parts.stepper.sizeThatFits(.unspecified)
        let top = rowOne + Self.rowGap
        let stepperFrame: CGRect
        let dateFrame: CGRect
        if dateBelowStepper {
            let date = parts.date.sizeThatFits(ProposedViewSize(width: width, height: nil))
            stepperFrame = CGRect(x: 0, y: top, width: stepper.width, height: stepper.height)
            dateFrame = CGRect(x: 0, y: stepperFrame.maxY + Self.rowGap, width: width, height: date.height)
        } else {
            let dateWidth = max(width - stepper.width - Self.gap, 0)
            let date = parts.date.sizeThatFits(ProposedViewSize(width: dateWidth, height: nil))
            let rowTwo = max(stepper.height, date.height)
            stepperFrame = CGRect(
                x: 0, y: top + (rowTwo - stepper.height) / 2,
                width: stepper.width, height: stepper.height
            )
            dateFrame = CGRect(
                x: stepper.width + Self.gap, y: top + (rowTwo - date.height) / 2,
                width: dateWidth, height: date.height
            )
        }
        return Arrangement(
            size: CGSize(width: width, height: max(stepperFrame.maxY, dateFrame.maxY)),
            frames: [spanFrame, stepperFrame, dateFrame, snapFrame]
        )
    }
}
