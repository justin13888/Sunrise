//! The CLI's user-facing strings: the generated catalog binding and the
//! runtime it calls (ADR-0054).
//!
//! [`strings`] is `packages/sunrise-i18n/generated/strings.rs`, compiled from
//! `i18n/*.toml` and committed; nothing here parses a catalog at run time. The
//! binding calls three things, which are [`rt`]: the catalog locale in use,
//! the CLDR cardinal category of an integer, and an integer in that locale's
//! digits. ICU4X answers the last two from CLDR data baked into the binary.
//!
//! What a line of output *is* — a record `sunrise vaults | wc -l` counts, an id
//! a script reads — is not a message and stays out of the catalog. Only prose
//! a person reads goes through here.

/// The generated messages: `strings::sync::live()`,
/// `strings::devices::unwound(3)`, one function per `cli.*` key.
#[allow(
    // The doc comment on each function is the source message verbatim, and
    // ICU syntax is not markdown.
    clippy::doc_markdown,
    // Two arms rendering the same English (`one {# pending} other {#
    // pending}`) are still two arms: another locale's are not the same.
    clippy::match_same_arms,
    // With one translation a key dispatches `match rt::locale() { "pl" =>
    // …, _ => … }`, which is the same shape at one locale as at ten.
    clippy::single_match_else
)]
pub mod strings {
    use super::rt;

    include!("../../../packages/sunrise-i18n/generated/strings.rs");
}

/// What the generated binding calls.
pub mod rt {
    use std::sync::OnceLock;

    use icu_decimal::input::Decimal;
    use icu_decimal::options::DecimalFormatterOptions;
    use icu_decimal::DecimalFormatter;
    use icu_locale_core::Locale;
    use icu_plurals::{PluralCategory, PluralRules};

    use super::strings::LOCALES;

    /// A CLDR cardinal plural category.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Category {
        /// CLDR `zero`.
        Zero,
        /// CLDR `one`.
        One,
        /// CLDR `two`.
        Two,
        /// CLDR `few`.
        Few,
        /// CLDR `many`.
        Many,
        /// CLDR `other`.
        Other,
    }

    impl From<PluralCategory> for Category {
        fn from(c: PluralCategory) -> Self {
            match c {
                PluralCategory::Zero => Self::Zero,
                PluralCategory::One => Self::One,
                PluralCategory::Two => Self::Two,
                PluralCategory::Few => Self::Few,
                PluralCategory::Many => Self::Many,
                PluralCategory::Other => Self::Other,
            }
        }
    }

    fn parse(locale: &str) -> Locale {
        // Every tag reaching here is one the generator wrote (a catalog file
        // name it validated) or the source locale, so a parse failure is a
        // generator bug; `und` still yields CLDR's root rules rather than a
        // panic in the middle of printing a message.
        locale.parse().unwrap_or(Locale::UNKNOWN)
    }

    /// The CLDR cardinal category of `n` in `locale`.
    #[must_use]
    pub fn plural(locale: &str, n: i64) -> Category {
        match PluralRules::try_new_cardinal(parse(locale).into()) {
            Ok(rules) => rules.category_for(n).into(),
            Err(_) => Category::Other,
        }
    }

    /// `n` in `locale`'s digits and grouping: `1,000` in English.
    #[must_use]
    pub fn number(locale: &str, n: i64) -> String {
        match DecimalFormatter::try_new(parse(locale).into(), DecimalFormatterOptions::default()) {
            Ok(f) => f.format(&Decimal::from(n)).to_string(),
            Err(_) => n.to_string(),
        }
    }

    /// The catalog locale for `requested` tags in preference order.
    ///
    /// POSIX spellings are accepted as the environment writes them —
    /// `pl_PL.UTF-8`, `ar_EG@latn` — since that is where the CLI's come from.
    #[must_use]
    pub fn negotiate<'a>(requested: impl IntoIterator<Item = &'a str>) -> &'static str {
        negotiate_among(LOCALES, requested)
    }

    /// The one of `available` to serve for `requested`: for each tag in turn,
    /// the exact one, then the tag with its last subtags dropped one by one,
    /// then any in the same language that does not name another script; and
    /// the source locale, `available`'s first, when no tag finds one.
    ///
    /// `negotiate` in `packages/sunrise-i18n/src/runtime.ts` is the same rule,
    /// and `test/fixtures/negotiation.json` there holds the cases every client
    /// is tested on.
    pub(super) fn negotiate_among<'a, 'l>(
        available: &[&'l str],
        requested: impl IntoIterator<Item = &'a str>,
    ) -> &'l str {
        let held: Vec<(&'l str, Vec<String>)> =
            available.iter().map(|tag| (*tag, subtags(tag))).collect();
        for raw in requested {
            let tag = raw.split(['.', '@']).next().unwrap_or_default();
            if tag == "C" || tag == "POSIX" {
                // The untranslated locale, asked for by name.
                break;
            }
            let wanted = subtags(tag);
            let Some(language) = wanted.first() else {
                continue;
            };
            for n in (1..=wanted.len()).rev() {
                if let Some((hit, _)) = held.iter().find(|(_, parts)| parts[..] == wanted[..n]) {
                    return hit;
                }
            }
            let script = script_of(&wanted);
            let sibling = held.iter().find(|(_, parts)| {
                let theirs = script_of(parts);
                parts.first() == Some(language)
                    && (script.is_none() || theirs.is_none() || script == theirs)
            });
            if let Some((hit, _)) = sibling {
                return hit;
            }
        }
        available.first().copied().unwrap_or("en")
    }

    /// A language tag's lower-cased subtags, or none for what is not one.
    fn subtags(tag: &str) -> Vec<String> {
        let parts: Vec<String> = tag.split(['-', '_']).map(str::to_ascii_lowercase).collect();
        let valid =
            |p: &String| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric());
        if parts.iter().all(valid) {
            parts
        } else {
            Vec::new()
        }
    }

    fn script_of(parts: &[String]) -> Option<&str> {
        parts
            .iter()
            .skip(1)
            .find(|p| p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphabetic()))
            .map(String::as_str)
    }

    /// The language the environment asks for: the first of the three POSIX
    /// variables that is set, an empty one counting as unset. The ones after
    /// it are not read, whatever it says: `LC_ALL=C` is how a script asks for
    /// output that does not depend on `LANG`.
    pub(super) fn requested(var: impl Fn(&str) -> Option<String>) -> Option<String> {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|name| var(name))
            .find(|value| !value.is_empty())
    }

    /// The catalog locale this process speaks, negotiated once from the
    /// environment in POSIX precedence: `LC_ALL`, then `LC_MESSAGES`, then
    /// `LANG`. An empty variable is skipped, as POSIX says it is.
    #[must_use]
    pub fn locale() -> &'static str {
        static LOCALE: OnceLock<&'static str> = OnceLock::new();
        LOCALE.get_or_init(|| negotiate(requested(|name| std::env::var(name).ok()).as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::rt::{self, Category};
    use super::strings;

    /// ICU4X's CLDR data must agree with the categories the catalog's checks
    /// read from `Intl.PluralRules` — the same three locales the CI plural
    /// matrix runs, one sample per category they distinguish.
    #[test]
    fn cldr_categories_across_the_matrix_locales() {
        let cases: &[(&str, i64, Category)] = &[
            ("en", 1, Category::One),
            ("en", 0, Category::Other),
            ("en", 2, Category::Other),
            ("pl", 1, Category::One),
            ("pl", 2, Category::Few),
            ("pl", 5, Category::Many),
            ("pl", 22, Category::Few),
            ("ar", 0, Category::Zero),
            ("ar", 1, Category::One),
            ("ar", 2, Category::Two),
            ("ar", 3, Category::Few),
            ("ar", 11, Category::Many),
            ("ar", 100, Category::Other),
        ];
        for &(locale, n, want) in cases {
            assert_eq!(rt::plural(locale, n), want, "{locale} {n}");
        }
    }

    #[test]
    fn numbers_use_the_locale_grouping() {
        assert_eq!(rt::number("en", 1_234_567), "1,234,567");
        assert_eq!(rt::number("en", -5), "-5");
    }

    #[test]
    fn negotiation_reads_posix_spellings_and_falls_back_to_the_source() {
        assert_eq!(rt::negotiate(["en_US.UTF-8"]), "en");
        assert_eq!(rt::negotiate(["C", "POSIX", ""]), "en");
        // `zz` is an unassigned language subtag, so no catalog will ever hold it.
        assert_eq!(rt::negotiate(["zz_ZZ.UTF-8", "zz@latn"]), "en");
        assert_eq!(rt::negotiate(["zz", "EN-gb"]), "en");
        assert_eq!(rt::negotiate([]), "en");
    }

    /// The cases the web client and the Apple apps are tested on too.
    #[test]
    fn negotiation_chooses_as_every_client_does() {
        let shared: serde_json::Value = serde_json::from_str(include_str!(
            "../../../packages/sunrise-i18n/test/fixtures/negotiation.json"
        ))
        .unwrap();
        let tags = |v: &serde_json::Value| -> Vec<String> {
            serde_json::from_value(v.clone()).expect("a list of tags")
        };
        let available = tags(&shared["available"]);
        let available: Vec<&str> = available.iter().map(String::as_str).collect();
        let cases = shared["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let requested = tags(&case["requested"]);
            assert_eq!(
                rt::negotiate_among(&available, requested.iter().map(String::as_str)),
                case["chosen"].as_str().unwrap(),
                "{}",
                case["name"]
            );
        }
        // The environment's own spellings, which no other client is given.
        for (posix, want) in [
            ("pl_PL.UTF-8", "pl"),
            ("ar_EG@latn", "ar"),
            ("C.UTF-8", "en"),
            ("POSIX", "en"),
        ] {
            assert_eq!(rt::negotiate_among(&available, [posix]), want, "{posix}");
        }
    }

    #[test]
    fn the_environment_is_read_in_posix_precedence() {
        let env = |set: &'static [(&str, &str)]| {
            rt::requested(move |name| {
                set.iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| (*v).to_owned())
            })
        };
        assert_eq!(
            env(&[
                ("LANG", "en_US"),
                ("LC_ALL", "pl_PL"),
                ("LC_MESSAGES", "ar")
            ]),
            Some("pl_PL".to_owned())
        );
        assert_eq!(
            env(&[("LC_ALL", ""), ("LANG", "pl_PL")]),
            Some("pl_PL".to_owned())
        );
        assert_eq!(env(&[]), None);

        // A script's `LC_ALL=C` holds over the user's `LANG`, and so does a
        // language nobody translated.
        let among = |set| rt::negotiate_among(&["en", "pl"], env(set).as_deref());
        assert_eq!(among(&[("LC_ALL", "C"), ("LANG", "pl_PL.UTF-8")]), "en");
        assert_eq!(among(&[("LC_MESSAGES", "POSIX"), ("LANG", "pl_PL")]), "en");
        assert_eq!(among(&[("LC_ALL", "zz_ZZ"), ("LANG", "pl_PL")]), "en");
        assert_eq!(among(&[("LANG", "pl_PL.UTF-8")]), "pl");
        assert_eq!(rt::negotiate_among(&["en", "pl"], ["C.UTF-8", "pl"]), "en");
    }

    /// The generated functions select their arms by the rules above, and
    /// render `#` in the locale's digits.
    #[test]
    fn generated_messages_pluralize() {
        assert_eq!(
            strings::login::signed_in(1),
            "Signed in. Access token valid for 1 second."
        );
        assert_eq!(
            strings::login::signed_in(3600),
            "Signed in. Access token valid for 3,600 seconds."
        );
        assert_eq!(
            strings::sync::pending(2, "Connecting"),
            "sync: 2 pending (Connecting)"
        );
        assert!(strings::devices::unwound(1).contains("one other device, because"));
        assert!(strings::devices::unwound(4).contains("4 other devices, because"));
        assert_eq!(
            strings::focus::started_on("Write"),
            "focus started on Write"
        );
    }

    /// The multi-line messages moved out of Rust string continuations, where
    /// a trailing `\` silently eats the next line's indentation. These are the
    /// bytes the literals printed, so a catalog edit that changes the layout
    /// a person reads in their terminal is a decision rather than an accident.
    #[test]
    fn multi_line_messages_keep_their_layout() {
        assert_eq!(
            strings::recover::aftercare("abc"),
            "Account abc is restored on this device.\n\n\
             Two things are worth doing now, and neither is automatic:\n\n\
             * Revoke the devices you lost. Until you do, anything still\n\
             holding them can read what this account writes.\n\
             * Rotate your Stream keys. A recovery means an unknown-state\n\
             environment, and rotation is what bounds what a lost device\n\
             keeps reading. See docs/03-crypto/key-rotation.md.\n\n\
             Your recovery code still works and has not changed. This device now\n\
             holds ID_D_priv, so it can seal a new one if you ever rotate it."
        );
        assert_eq!(
            strings::pair::offer_written("o.cbor"),
            "wrote the pairing offer -> o.cbor\nmove it to the device you are adding, \
             then run:\n  sunrise pair request --offer <that file> --out request.cbor"
        );
        assert_eq!(
            strings::vault::pre_multi_account("/v", "SUNRISE_VAULT_ROOT", "00"),
            "the vault at /v was created before vaults had their own keys, when every \
             vault shared one root compiled into this binary. It is not opened by \
             guessing that root, because that would leave it readable by anyone holding \
             a copy of `sunrise`. To open it once and move the work somewhere new:\n    \
             SUNRISE_VAULT_ROOT=00 sunrise export activity json > out.json\n\
             Otherwise pick a fresh directory; this build makes a new key for it."
        );
        assert_eq!(
            strings::streams::move_usage(),
            // The retired `USAGE` literal from `move_stream`, kept in its own
            // continuation form: the `\` eats the next line's indentation, so
            // the second line starts at column 0.
            "usage: streams move <id|name> before <id|name>\n\
                                streams move <id|name> last"
        );
        let usage = strings::usage::text();
        assert!(usage.starts_with("sunrise — command-line client for Sunrise\n\nUSAGE:\n"));
        assert!(usage.contains("\n    sunrise edit tsk_01J… '#work !1 ^next friday'\n"));
        assert!(usage.ends_with("read times in this zone for this command\n"));
        assert!(strings::pair::usage().starts_with("usage:\n  over the relay"));
        assert!(strings::pair::usage().contains("\n  sunrise pair offer    --out"));
    }

    /// The words that stood in `println!` before they moved here, as they
    /// were printed.
    #[test]
    fn printed_lines_keep_their_words() {
        for (line, want) in [
            (strings::conflicts::set_aside(), "set aside"),
            (
                strings::conflicts::edited_while_deleted(),
                "edited while deleted",
            ),
            (strings::conflicts::by("0123abcd"), "by 0123abcd"),
            (
                strings::streams::moved_into("str_01J"),
                "moved into str_01J",
            ),
            (strings::streams::open(1), "1 open"),
            (strings::streams::archived(), "archived"),
            (strings::contexts::archived(), "archived"),
            (strings::contexts::tasks(1), "1 task"),
            (strings::contexts::tasks(2), "2 tasks"),
            (strings::routines::paused(), "paused"),
            (
                strings::routines::next_and_streak("2026-03-04", 7),
                "next 2026-03-04 streak 7",
            ),
            (
                strings::review::totals(1, 2, 3, 4, 5),
                "completed 1  deferred 2  dropped 3  created 4  reopened 5",
            ),
            (
                strings::review::stream(1, 2, 3),
                "1 done · 2 deferred · 3 untouched",
            ),
            (strings::review::slipped(), "slipped"),
            (strings::retitle::was("\"Old\""), "was \"Old\""),
            (strings::focus::unblocks(3), "unblocks 3"),
            (strings::focus::session_started(), "focus session started"),
            (strings::focus::focused("25"), "focused 25m"),
            (strings::day_schedule::day_of_month("last"), "day last"),
            // A count is grouped as every other number in a message is.
            (strings::streams::open(1000), "1,000 open"),
        ] {
            assert_eq!(line, want);
        }
    }

    /// A count reads as a plural, never as "1 devices".
    #[test]
    fn counts_are_plurals() {
        assert_eq!(
            strings::devices::ambiguous(2, "ab"),
            "`ab` matches 2 devices; use more characters"
        );
        assert_eq!(strings::attachments::written(1, "x"), "1 byte written to x");
        assert_eq!(
            strings::recover::replaying(1),
            "replaying history: 1 change applied"
        );
        assert_eq!(
            strings::recover::replaying_of(12, "3"),
            "replaying history: 3 of 12 changes applied"
        );
        assert_eq!(
            strings::vault::bad_root_hex("V", 64, 32, 3),
            "V must be exactly 64 hex characters (32 bytes); got 3"
        );
    }
}
