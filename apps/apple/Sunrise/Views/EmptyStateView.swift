import SwiftUI

/// What a screen says when it has nothing to show: a symbol, a title and a
/// sentence of why.
///
/// In place of `ContentUnavailableView`, which the iOS accessibility audit
/// fails on the two screens a new vault opens on, Today and Focus: its title
/// and description only partly follow Dynamic Type, its description is drawn
/// in a grey under 4.5:1, and in the height a list leaves it the description
/// is cut off at the larger sizes. This one sets every line in a text style,
/// draws the description in the palette's muted colour, and scrolls when the
/// text outgrows the space.
struct EmptyStateView: View {
    let title: String
    let systemImage: String
    let description: String
    /// The colour of its quiet parts: another where it is not on the background.
    var quiet: ThemedColor = .muted

    var body: some View {
        GeometryReader { proxy in
            ScrollView {
                EmptyStateWords(
                    title: title, systemImage: systemImage, description: description, quiet: quiet
                )
                .frame(maxWidth: .infinity, minHeight: proxy.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
    }
}

/// What ``EmptyStateView`` says, for a list that scrolls it with its other rows.
struct EmptyStateWords: View {
    let title: String
    let systemImage: String
    let description: String
    var quiet: ThemedColor = .muted

    var body: some View {
        VStack(spacing: 8) {
            Image(systemName: systemImage)
                .font(.largeTitle)
                .imageScale(.large)
                .foregroundStyle(quiet)
                .padding(.bottom, 4)
                .accessibilityHidden(true)
            Text(title)
                .font(.title2.weight(.bold))
                .accessibilityAddTraits(.isHeader)
            Text(description)
                .font(.callout)
                .foregroundStyle(quiet)
        }
        .multilineTextAlignment(.center)
        .padding(24)
    }
}

#Preview {
    EmptyStateView(
        title: "Today",
        systemImage: "sun.max",
        description: "Nothing is scheduled or due today."
    )
}
