import SwiftUI

/// A `DisclosureGroup` VoiceOver can open on a Mac (#1539).
///
/// In a grouped form, macOS builds SwiftUI's own group as a disclosure
/// triangle with no press action: a press is accepted and changes nothing, and
/// neither its value nor its expanded state can be set. So the label carries
/// the press. On the label and not on the group, which would turn every plain
/// row inside into a button too. iOS gives the group its action already.
struct FoldingGroup<Content: View>: View {
    let title: String
    @Binding var isExpanded: Bool
    @ViewBuilder let content: () -> Content

    var body: some View {
        DisclosureGroup(isExpanded: $isExpanded, content: content) {
            #if os(macOS)
            Text(title).accessibilityAction { isExpanded.toggle() }
            #else
            Text(title)
            #endif
        }
    }
}
