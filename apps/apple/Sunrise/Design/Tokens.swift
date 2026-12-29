import SwiftUI

/// The SwiftUI adapter over the generated token set.
///
/// `packages/sunrise-ui-tokens/generated/tokens.swift` is compiled into both
/// app targets and knows nothing about SwiftUI — it is numbers and sRGB
/// triples. Everything that turns one of those into something a view can draw
/// lives here, and only here, so that "what colour is a stream" has exactly one
/// answer on this platform.
///
/// Two environment values do the resolving: `\.colorScheme` picks light or dark,
/// and `\.accessibilityReduceMotion` decides whether there is an animation at
/// all. Neither is a build flag, so neither can be baked into the generated
/// file.

extension Color {
    /// A generated sRGB triple as a SwiftUI colour.
    init(_ token: SunriseTokens.RGB) {
        self.init(.sRGB, red: token.red, green: token.green, blue: token.blue, opacity: 1)
    }
}

/// The semantic surface palette, resolved for one colour scheme.
///
/// A view reads it as
/// `SunrisePalette.resolved(for: colorScheme)` with
/// `@Environment(\.colorScheme) private var colorScheme`.
struct SunrisePalette: Equatable {
    let bg: Color
    let fg: Color
    let muted: Color
    let accent: Color
    let accentText: Color
    let border: Color
    let danger: Color
    let warning: Color
    let success: Color
    let info: Color

    /// The palette for `scheme`. The only place light and dark are chosen.
    static func resolved(for scheme: ColorScheme) -> SunrisePalette {
        scheme == .dark
            ? SunrisePalette(
                bg: Color(SunriseTokens.Surface.Dark.bg),
                fg: Color(SunriseTokens.Surface.Dark.fg),
                muted: Color(SunriseTokens.Surface.Dark.muted),
                accent: Color(SunriseTokens.Surface.Dark.accent),
                accentText: Color(SunriseTokens.Surface.Dark.accentText),
                border: Color(SunriseTokens.Surface.Dark.border),
                danger: Color(SunriseTokens.Surface.Dark.danger),
                warning: Color(SunriseTokens.Surface.Dark.warning),
                success: Color(SunriseTokens.Surface.Dark.success),
                info: Color(SunriseTokens.Surface.Dark.info)
            )
            : SunrisePalette(
                bg: Color(SunriseTokens.Surface.Light.bg),
                fg: Color(SunriseTokens.Surface.Light.fg),
                muted: Color(SunriseTokens.Surface.Light.muted),
                accent: Color(SunriseTokens.Surface.Light.accent),
                accentText: Color(SunriseTokens.Surface.Light.accentText),
                border: Color(SunriseTokens.Surface.Light.border),
                danger: Color(SunriseTokens.Surface.Light.danger),
                warning: Color(SunriseTokens.Surface.Light.warning),
                success: Color(SunriseTokens.Surface.Light.success),
                info: Color(SunriseTokens.Surface.Light.info)
            )
    }
}

extension StreamColor {
    /// The swatch for a stream's colour, in `scheme`.
    ///
    /// The *names* are the domain's — `slate`, `rose`, `emerald` — and this only
    /// decides what each one looks like. It used to decide it with system
    /// colours (`.gray`, `.pink`, …) plus one raw `Color(red:green:blue:)`,
    /// which meant the Mac and the web app drew different palettes under the
    /// same eight names.
    func tint(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(darkToken) : Color(lightToken)
    }

    private var lightToken: SunriseTokens.RGB {
        switch self {
        case .slate: SunriseTokens.Stream.Light.slate
        case .rose: SunriseTokens.Stream.Light.rose
        case .amber: SunriseTokens.Stream.Light.amber
        case .emerald: SunriseTokens.Stream.Light.emerald
        case .sky: SunriseTokens.Stream.Light.sky
        case .indigo: SunriseTokens.Stream.Light.indigo
        case .violet: SunriseTokens.Stream.Light.violet
        case .pink: SunriseTokens.Stream.Light.pink
        // A colour a newer client wrote: drawn as the core's fallback, slate.
        case .unknown: SunriseTokens.Stream.Light.slate
        }
    }

    private var darkToken: SunriseTokens.RGB {
        switch self {
        case .slate: SunriseTokens.Stream.Dark.slate
        case .rose: SunriseTokens.Stream.Dark.rose
        case .amber: SunriseTokens.Stream.Dark.amber
        case .emerald: SunriseTokens.Stream.Dark.emerald
        case .sky: SunriseTokens.Stream.Dark.sky
        case .indigo: SunriseTokens.Stream.Dark.indigo
        case .violet: SunriseTokens.Stream.Dark.violet
        case .pink: SunriseTokens.Stream.Dark.pink
        case .unknown: SunriseTokens.Stream.Dark.slate
        }
    }

    /// The swatch as a style, so a call site needs no `@Environment` of its own.
    ///
    /// `ShapeStyle.resolve(in:)` is handed the `EnvironmentValues` the view is
    /// drawing in, which is how `.foregroundStyle(stream.tint)` follows the
    /// colour scheme without every call site plumbing one through.
    var tint: ThemedColor { ThemedColor(light: Color(lightToken), dark: Color(darkToken)) }
}

/// A token colour that resolves against the environment it is drawn in: a
/// stream's swatch, or one of the palette's semantic colours.
///
/// It holds the two resolved colours rather than the `StreamColor` itself:
/// `ShapeStyle` refines `Sendable`, and the UniFFI-generated enum is `public`,
/// so it gets no implicit `Sendable` conformance. `Color` has one.
struct ThemedColor: ShapeStyle {
    let light: Color
    let dark: Color

    func resolve(in environment: EnvironmentValues) -> Color {
        environment.colorScheme == .dark ? dark : light
    }
}

/// The palette's text colours as styles, so `.foregroundStyle(.muted)` follows
/// the colour scheme with no `@Environment` at the call site.
///
/// `.muted` is what secondary text uses where it has to be read. The system's
/// `.secondary` is the label colour at 60% opacity, which measures about
/// 3.5:1 on a white surface; the accessibility audit fails it, and
/// `docs/10-cross-cutting/accessibility.md` asks for 4.5:1. The palette's
/// muted holds AA on both schemes' surfaces (ADR-0030). SwiftLint's
/// `secondary_foreground` rule (`apps/apple/.swiftlint.yml`) refuses
/// `.foregroundStyle(.secondary)` in the app, so it stays that way.
extension ShapeStyle where Self == ThemedColor {
    static var muted: ThemedColor {
        ThemedColor(
            light: Color(SunriseTokens.Surface.Light.muted),
            dark: Color(SunriseTokens.Surface.Dark.muted)
        )
    }

    /// Secondary text on a form's rows in the task and routine editors, and in
    /// the calendar's task tray. A Mac draws the inspector's on a grey fill,
    /// #ececec in light, where ``muted`` reads 4.29:1, and an iPad the tray on
    /// #e6e9ed, where it reads 4.16:1 (#1625). This is muted a quarter of the
    /// way to the text colour, and holds AA there (#1547).
    static var formMuted: ThemedColor {
        let light = SunrisePalette.resolved(for: .light)
        return ThemedColor(
            light: light.muted.mix(with: light.fg, by: 0.25),
            dark: SunrisePalette.resolved(for: .dark).muted
        )
    }

    /// The accent, as a tint: links, bordered buttons and the fill behind
    /// ``accentText``.
    static var accent: ThemedColor {
        ThemedColor(
            light: Color(SunriseTokens.Surface.Light.accent),
            dark: Color(SunriseTokens.Surface.Dark.accent)
        )
    }

    /// The accent where the system draws it on a grey fill rather than on
    /// the background: the tint of the iOS tab view, whose selected title
    /// sits on an iPad's floating selection pill. The ``accent`` reads
    /// 4.27:1 there; this holds AA in both schemes (#1442).
    static var accentStrong: ThemedColor {
        ThemedColor(
            light: Color(SunriseTokens.Surface.Light.accentStrong),
            dark: Color(SunriseTokens.Surface.Dark.accentStrong)
        )
    }

    /// A good state, said in colour: synced. The system green is under 3:1 on
    /// a light surface; the palette's holds AA in both schemes.
    static var success: ThemedColor {
        ThemedColor(
            light: Color(SunriseTokens.Surface.Light.success),
            dark: Color(SunriseTokens.Surface.Dark.success)
        )
    }

    /// A state that wants attention, said in colour. The system orange is
    /// about 2:1 on a light surface; the palette's holds AA in both schemes.
    static var warning: ThemedColor {
        ThemedColor(
            light: Color(SunriseTokens.Surface.Light.warning),
            dark: Color(SunriseTokens.Surface.Dark.warning)
        )
    }

    /// Text drawn on an ``accent`` fill.
    static var accentText: ThemedColor {
        ThemedColor(
            light: Color(SunriseTokens.Surface.Light.accentText),
            dark: Color(SunriseTokens.Surface.Dark.accentText)
        )
    }
}

/// The colours of a list row's quiet text and marks, on the row's background
/// and on its selection (#1620).
///
/// A Mac fills the selected row with the accent colour while its list has the
/// keyboard. No colour of the palette reads on that, so everything there is
/// white, as the system makes it, or black on the accents where white falls under
/// 4.5:1: orange, yellow, green, and pink and graphite in light. Without the keyboard, and on
/// an iPad always, the fill is a grey. The palette's colours fall under 4.5:1 on
/// it, so there they go part of the way to the text colour.
struct RowInk {
    let isSelected: Bool

    var muted: AnyShapeStyle { of(.muted, else: .muted) }

    /// The row's title.
    var text: AnyShapeStyle {
        isSelected ? AnyShapeStyle(OnSelection(colour: nil)) : AnyShapeStyle(.primary)
    }

    /// `colour` for a selected row, and `plain` for one that is not.
    func of(_ colour: ThemedColor, else plain: some ShapeStyle) -> AnyShapeStyle {
        isSelected ? AnyShapeStyle(OnSelection(colour: colour)) : AnyShapeStyle(plain)
    }

    private struct OnSelection: ShapeStyle {
        /// `nil` for the text colour.
        let colour: ThemedColor?

        func resolve(in environment: EnvironmentValues) -> AnyShapeStyle {
            guard environment.backgroundProminence != .increased else {
                #if os(macOS)
                return AnyShapeStyle(RowInk.text(on: environment.selectionFill.resolve(in: environment)))
                #else
                return AnyShapeStyle(.primary)
                #endif
            }
            guard let colour else { return AnyShapeStyle(.primary) }
            let text = SunrisePalette.resolved(for: environment.colorScheme).fg
            return AnyShapeStyle(colour.resolve(in: environment).mix(with: text, by: 0.35))
        }
    }
}

#if os(macOS)
extension RowInk {
    /// White on `fill` where it reads there, and black where it does not. One
    /// of the two is over 4.5:1 on any colour.
    static func text(on fill: Color.Resolved) -> Color {
        let light = 0.2126 * fill.linearRed + 0.7152 * fill.linearGreen + 0.0722 * fill.linearBlue
        return 1.05 / (light + 0.05) >= 4.5 ? .white : .black
    }
}

extension EnvironmentValues {
    /// What a list's selected row is filled with while it has the keyboard. The
    /// system's, from the accent colour the user chose; a test sets others.
    @Entry var selectionFill = Color(nsColor: .selectedContentBackgroundColor)
}
#endif

/// A filled button in the palette's accent, with the palette's own text
/// colour on it.
///
/// On iOS the system's `.borderedProminent` draws white on the tint, and the
/// system blue it defaults to holds under 4.5:1 against white. The palette's
/// pair is checked by the palette gate (ADR-0030) in both schemes, so the fill
/// and its label come from it together: white on the light accent, near-black
/// on the dark one. On macOS the fill stays the user's own accent colour,
/// which is the platform's choice to make.
///
/// A modifier rather than a `PrimitiveButtonStyle` that wraps
/// `.borderedProminent`: that style re-entered itself and overflowed the
/// stack at launch.
extension View {
    func accentProminentButton() -> some View {
        #if os(iOS)
        buttonStyle(.borderedProminent)
            .tint(ThemedColor.accent)
            .foregroundStyle(.accentText)
        #else
        buttonStyle(.borderedProminent)
        #endif
    }
}

/// Animations built from the generated motion tokens.
///
/// Every accessor returns an *optional*: `nil` is how SwiftUI is told not to
/// animate, so honouring `\.accessibilityReduceMotion` is one `nil` rather than
/// a branch at every call site. `docs/10-cross-cutting/accessibility.md` asks
/// for Reduce Motion support; this is the hook it hangs on.
enum Motion {
    /// 120 ms — a state change the user caused and is looking at.
    static func fast(reduceMotion: Bool) -> Animation? {
        animation(SunriseTokens.Motion.fast, reduceMotion: reduceMotion)
    }

    /// 220 ms — the default for anything that moves rather than just changes.
    static func standard(reduceMotion: Bool) -> Animation? {
        animation(SunriseTokens.Motion.med, reduceMotion: reduceMotion)
    }

    /// 360 ms — a whole surface arriving or leaving.
    static func slow(reduceMotion: Bool) -> Animation? {
        animation(SunriseTokens.Motion.slow, reduceMotion: reduceMotion)
    }

    private static func animation(
        _ token: SunriseTokens.MotionToken,
        reduceMotion: Bool
    ) -> Animation? {
        guard !reduceMotion else { return nil }
        return .timingCurve(
            token.easing.x1,
            token.easing.y1,
            token.easing.x2,
            token.easing.y2,
            duration: token.duration
        )
    }
}
