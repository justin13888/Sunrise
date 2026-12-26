import SwiftUI

/// A `DisclosureGroup` VoiceOver can open on a Mac (#1539).
///
/// In a grouped form, macOS builds SwiftUI's own group as a disclosure
/// triangle with no press action: a press is accepted and changes nothing, and
/// neither its value nor its expanded state can be set. So the label carries
/// the press. On the label and not on the group, which would turn every plain
/// row inside into a button too. iOS gives the group its action already.
///
/// A label of more than one view has to combine them into one element, which
/// then carries the press.
struct FoldingGroup<Content: View, Title: View>: View {
    @Binding var isExpanded: Bool
    @ViewBuilder let content: () -> Content
    @ViewBuilder let label: () -> Title

    var body: some View {
        DisclosureGroup(isExpanded: $isExpanded, content: content) {
            #if os(macOS)
            label().accessibilityAction { isExpanded.toggle() }
            #else
            label()
            #endif
        }
    }
}

extension FoldingGroup where Title == Text {
    init(title: String, isExpanded: Binding<Bool>, @ViewBuilder content: @escaping () -> Content) {
        self.init(isExpanded: isExpanded, content: content) { Text(title) }
    }
}
