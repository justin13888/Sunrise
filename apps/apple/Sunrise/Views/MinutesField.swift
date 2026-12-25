import SwiftUI

/// A whole number of minutes, written back at every keystroke.
///
/// `TextField(value:format:)` hands on a number as it is typed, but not that
/// the field was emptied: clearing an estimate and pressing Save stored the old
/// one. Here an empty field is 0. What is not a number changes nothing, and
/// leaving the field puts back the number it holds.
struct MinutesField: View {
    @Binding var minutes: Int

    @State private var text: String
    @FocusState private var focused: Bool

    /// The most the core takes: an estimate is a `u32` of seconds.
    private static let range = 0...Int(UInt32.max / 60)

    init(minutes: Binding<Int>) {
        _minutes = minutes
        _text = State(initialValue: minutes.wrappedValue.formatted(.number))
    }

    var body: some View {
        TextField("", text: typed)
            .focused($focused)
            .onChange(of: minutes) { if read(text) != minutes { show() } }
            .onChange(of: focused) { if !focused { show() } }
            .textInput(.number)
    }

    private var typed: Binding<String> {
        Binding {
            text
        } set: { new in
            text = new
            if let number = read(new), number != minutes { minutes = number }
        }
    }

    /// The number in `text`; an empty field is none.
    private func read(_ text: String) -> Int? {
        let text = text.trimmingCharacters(in: .whitespaces)
        guard !text.isEmpty else { return 0 }
        guard let number = try? Int(text, format: .number), Self.range.contains(number) else { return nil }
        return number
    }

    private func show() {
        text = minutes.formatted(.number)
    }
}
