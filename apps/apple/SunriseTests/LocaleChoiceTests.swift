import Foundation
import Testing

@testable import Sunrise

/// Which language the app speaks, and the pseudo-locale a Debug build can be
/// switched to.
///
/// Foundation chooses, from the languages the bundle holds and the ones the
/// user prefers. It is asked here with the cases the web client and the CLI
/// are tested on (`negotiation.json`), so the three cannot drift apart.
struct LocaleChoiceTests {
    struct Shared: Decodable {
        let available: [String]
        let cases: [Case]
    }

    struct Case: Decodable, CustomTestStringConvertible {
        let name: String
        let requested: [String]
        let chosen: String

        var testDescription: String { name }
    }

    private final class Token {}

    static let shared: Shared = {
        do {
            let bundle = Bundle(for: Token.self)
            let url = try #require(bundle.url(forResource: "negotiation", withExtension: "json"))
            return try JSONDecoder().decode(Shared.self, from: Data(contentsOf: url))
        } catch {
            fatalError("negotiation.json: \(error)")
        }
    }()

    @Test(arguments: shared.cases)
    func foundationChoosesAsEveryClientDoes(_ shared: Case) {
        let chosen = Bundle.preferredLocalizations(
            from: Self.shared.available, forPreferences: shared.requested
        )
        #expect(chosen.first == shared.chosen)
    }

    /// The app's own languages. A pseudo-locale listed here would be weighed
    /// for every user, and an Arabic reader could be given its right-to-left
    /// variant.
    @Test(arguments: [["en-GB"], ["ar-EG"], ["zz-ZZ"], ["not a language"], []])
    func anyoneIsGivenALanguageTheCatalogHolds(_ preferred: [String]) {
        let languages = Bundle.main.localizations.filter { $0 != "Base" }
        #expect(languages == ["en"])
        #expect(Bundle.preferredLocalizations(from: languages, forPreferences: preferred) == ["en"])
    }

    @Test
    func thePseudoLocaleIsOffUnlessItIsAskedFor() {
        #expect(PseudoLocale(rawValue: "accented") == .accented)
        #expect(PseudoLocale(rawValue: "rtl") == .rtl)
        #expect(PseudoLocale(rawValue: "en-XA") == nil)
        #expect(PseudoLocale.current == nil)
        #expect(L10n.Devices.title == "Devices")
    }

    @Test(arguments: PseudoLocale.allCases)
    func thePseudoLocaleKeepsArgumentsAndPlurals(_ pseudo: PseudoLocale) {
        #expect(pseudo.format(for: "apple.devices.title").hasPrefix("⟦"))
        let english = Locale(identifier: "en")
        func devices(_ count: Int) -> String {
            String(format: pseudo.format(for: "apple.devices.unwound"), locale: english, count)
        }
        #expect(devices(3).contains("3 "))
        #expect(!devices(1).contains("1 "))
        #expect(devices(1) != devices(3))
        let title = String(
            format: pseudo.format(for: "apple.devices.remove_confirm_title"), locale: english, "100% Mac"
        )
        #expect(title.contains("100% Mac"))
        #expect(title.hasPrefix("⟦") && title.hasSuffix("⟧"))
    }

    /// The prompts the system shows are read from the plist's own table.
    @Test
    func permissionPromptsAreInTheCatalog() {
        let camera = Bundle.main.localizedString(
            forKey: "NSCameraUsageDescription", value: nil, table: "InfoPlist"
        )
        #expect(camera == L10n.Purpose.camera)
        #expect(Bundle.main.infoDictionary?["NSCameraUsageDescription"] as? String == camera)
    }
}
