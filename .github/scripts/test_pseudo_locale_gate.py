#!/usr/bin/env python3
"""The exit-code contract of `pseudo-locale-gate.py`, as assertions.

Why this file exists
--------------------

The gate is what says a release holds no pseudo-locale, and nobody looks at
the release itself for it. So each way in is planted here and must be found:
the setting gone, moved to the wrong configuration or overridden by a target,
the switch outside `#if DEBUG`, and the text in a built file in each encoding a
bundle uses. `TheRepository` runs it on the real tree, so a contract that holds
only for the trees built here cannot stand for the shipped ones.

Run it with `mise run gate-contracts`, or directly:
`python3 .github/scripts/test_pseudo_locale_gate.py`.
"""

from __future__ import annotations

import pathlib
import plistlib
import subprocess
import sys
import tempfile
import unittest

GATE = pathlib.Path(__file__).resolve().parent / "pseudo-locale-gate.py"

OK = 0
VIOLATION = 1
COULD_NOT_RUN = 2

PROJECT = """\
name: Sunrise
settings:
  base:
    A: B
  # A comment at this level.
  configs:
    Debug:
      NAME: Dev
    Release:
      NAME: Real
      # Why.
      EXCLUDED_SOURCE_FILE_NAMES: Pseudo.xcstrings

targets:
  Sunrise:
    settings:
      configs:
        Release:
          OTHER: 1
"""
SWIFT = """\
enum L10n {
    static func tr() -> String {
        #if DEBUG
            if let pseudo = PseudoLocale.current { return pseudo.a }
        #endif
        return ""
    }
}
#if DEBUG
    enum PseudoLocale { case accented }
#endif
"""
WEB = """import { createMessages } from "@sunrise/i18n";
import { createPseudoMessages, pseudoVariant } from "@sunrise/i18n/pseudo";

// createPseudoMessages is for development.
export function messagesFor(search: string) {
    if (import.meta.env.DEV) {
        const variant = pseudoVariant(search);
        if (variant) {
            return createPseudoMessages(variant);
        }
    }
    return createMessages([]);
}
"""
EXCLUDES = "      EXCLUDED_SOURCE_FILE_NAMES: Pseudo.xcstrings\n"


class GateCase(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = pathlib.Path(self._tmp.name) / "repo"
        self.built = pathlib.Path(self._tmp.name) / "built"
        self.built.mkdir()
        self.file("apps/apple/project.yml", PROJECT)
        self.file("packages/sunrise-i18n/generated/Strings.swift", SWIFT)
        self.file("apps/web/src/i18n.ts", WEB)
        for name in ("messages.ts", "Localizable.xcstrings", "strings.rs"):
            self.file(f"packages/sunrise-i18n/generated/{name}", "Today\n")

    def file(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def assert_gate(self, expected: int, *fragments: str, args: tuple[str, ...] | None = None) -> None:
        result = subprocess.run(
            [sys.executable, str(GATE), *(args if args is not None else ("--root", str(self.root)))],
            capture_output=True,
            text=True,
            check=False,
        )
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, expected, output)
        for fragment in fragments:
            self.assertIn(fragment, output)


class Sources(GateCase):
    def test_a_tree_that_keeps_it_to_debug_passes(self):
        self.assert_gate(OK, "OK: pseudo-locale clean")

    def test_the_setting_must_be_there_and_in_release(self):
        for project in (
            PROJECT.replace(EXCLUDES, ""),
            PROJECT.replace(EXCLUDES, "      # " + EXCLUDES.strip() + "\n"),
            PROJECT.replace(EXCLUDES, "").replace("      NAME: Dev\n", "      NAME: Dev\n" + EXCLUDES),
            PROJECT.replace(EXCLUDES, "").replace("          OTHER: 1\n", "          " + EXCLUDES.strip() + "\n"),
        ):
            with self.subTest(project=project):
                self.file("apps/apple/project.yml", project)
                self.assert_gate(VIOLATION, "`settings.configs.Release` must say")

    def test_a_target_may_not_set_it_again(self):
        self.file("apps/apple/project.yml", PROJECT.replace("OTHER: 1", "EXCLUDED_SOURCE_FILE_NAMES: Other.swift"))
        self.assert_gate(VIOLATION, "is set 2 times")

    def test_the_switch_must_be_inside_if_debug(self):
        self.file(
            "packages/sunrise-i18n/generated/Strings.swift",
            SWIFT.replace("#if DEBUG\n    enum", "#if DEBUG\n#else\n    enum"),
        )
        self.assert_gate(VIOLATION, "Strings.swift:11: the pseudo-locale is outside `#if DEBUG`")

    def test_the_web_switch_must_be_inside_the_dev_guard(self):
        for web, line in (
            (WEB.replace("if (import.meta.env.DEV) {", "if (search) {"), 7),
            (WEB.replace("if (import.meta.env.DEV) {", "if (import.meta.env.DEV || search) {"), 7),
            (WEB.replace("return createMessages([]);", 'return createPseudoMessages("accented");'), 12),
            ('const { x } = await import("@sunrise/i18n/pseudo");\n', 1),
            ('import * as pseudo from "@sunrise/i18n/pseudo";\n', 1),
            ('import * as pseudo from "../../../packages/sunrise-i18n/generated/pseudo";\n', 1),
            (
                WEB.replace("@sunrise/i18n/pseudo", "../../../packages/sunrise-i18n/generated/pseudo.ts").replace(
                    "return createMessages([]);", 'return createPseudoMessages("rtl");'
                ),
                12,
            ),
            # A brace in a string or a template does not hold the guard open.
            *(
                (
                    WEB.replace("const variant", f"log({text}); const variant").replace(
                        "return createMessages([]);", 'return createPseudoMessages("rtl");'
                    ),
                    12,
                )
                for text in ('"{"', "'{'", "`{`", '"a \\" {"', '"http://a/{"')
            ),
            # Nor does a quote that is no string's hide a use.
            *(
                (WEB.replace("return createMessages([]);", use), 12)
                for use in (
                    'return `{${createPseudoMessages("rtl")}`;',
                    'return `${createPseudoMessages("rtl").web.a({ n: 1 })}`;',
                    'return a.replace(/"/g, createPseudoMessages("rtl").x).replace(/"/g, "");',
                    "return <p>Don't {createPseudoMessages(v).x} isn't</p>;",
                    "return a.replace(/`/g, createPseudoMessages(v).x) + `b`;",
                    "return <p>http://a {createPseudoMessages(v).x}</p>;",
                )
            ),
        ):
            with self.subTest(web=web):
                self.file("apps/web/src/i18n.ts", web)
                self.assert_gate(VIOLATION, f"apps/web/src/i18n.ts:{line}: the pseudo-locale is outside")

    def test_a_guarded_use_passes_whatever_its_strings_hold(self):
        for text in ('"}"', "`}`", '"it\'s // {"'):
            with self.subTest(text=text):
                self.file("apps/web/src/i18n.ts", WEB.replace("const variant", f"log({text}); const variant"))
                self.assert_gate(OK)

    def test_a_missing_web_client_is_red_not_green(self):
        (self.root / "apps/web/src/i18n.ts").unlink()
        (self.root / "apps/web/src").rmdir()
        self.assert_gate(COULD_NOT_RUN, "is missing")

    def test_a_shipped_binding_may_not_hold_the_text(self):
        for name in ("messages.ts", "Localizable.xcstrings", "strings.rs"):
            with self.subTest(name=name):
                path = f"packages/sunrise-i18n/generated/{name}"
                self.file(path, "\u27e6T\u00f3\u00f3d\u00e1\u00e1\u00fd\u27e7\n")
                self.assert_gate(VIOLATION, f"{path}: holds pseudo-localized text")
                self.file(path, "Today\n")

    def test_a_missing_file_is_red_not_green(self):
        (self.root / "packages/sunrise-i18n/generated/strings.rs").unlink()
        self.assert_gate(COULD_NOT_RUN, "is missing")


class Built(GateCase):
    def built_gate(self, expected: int, *fragments: str) -> None:
        self.assert_gate(expected, *fragments, args=("--built", str(self.built)))

    def test_a_build_without_it_passes(self):
        (self.built / "index.js").write_text('const a = "Today";')
        # The mark's bytes, met by chance in compiled code and in a compiled
        # table, as offsets.
        (self.built / "Sunrise").write_bytes(b"\xff\xe6\x27\x00\x27\xe6\xe2\x9f\xa6\x00\xff")
        table = plistlib.dumps([str(n) for n in range(10300)], fmt=plistlib.FMT_BINARY)
        self.assertTrue(b"\x27\xe6" in table)
        (self.built / "A.stringsdict").write_bytes(table)
        self.built_gate(OK, "no pseudo-localized text in 3 built files")

    def test_a_table_that_cannot_be_read_is_red_not_green(self):
        (self.built / "A.strings").write_bytes(b"bplist00\xff\xff")
        self.built_gate(VIOLATION, "A.strings")

    def test_the_text_is_found_in_every_encoding_a_bundle_holds(self):
        text = "\u27e6T\u00f3\u00f3\u27e7"
        for name, data in {
            "assets/index.js": f'const a = "{text}";'.encode(),
            "assets/escaped.js": b'const a = "\\u27e6T";',
            "en.lproj/A.strings": plistlib.dumps({"a": text}, fmt=plistlib.FMT_BINARY),
            "en.lproj/B.strings": f'"a" = "{text}";'.encode("utf-16"),
            "Sunrise": b"\x00\x01" + "\u27e6\u0162\u00f3\u00f3\u27e7".encode() + b"\xff",
            "SunriseRTL": b"\xff" + "\u27e6\u200f\u202e\u0162".encode() + b"\xff",
        }.items():
            with self.subTest(name=name):
                path = self.built / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
                self.built_gate(VIOLATION, f"{path}: holds pseudo-localized text")
                path.unlink()

    def test_the_compiled_table_is_found_by_name(self):
        for name in ("Pseudo.strings", "Pseudo.stringsdict", "Pseudo.loctable"):
            with self.subTest(name=name):
                path = self.built / name
                path.write_bytes(b"compressed")
                self.built_gate(VIOLATION, "the pseudo-locale's table is in the build")
                path.unlink()

    def test_an_empty_build_is_red_not_green(self):
        self.built_gate(COULD_NOT_RUN, "holds no file")


class TheRepository(GateCase):
    def test_the_shipped_sources_pass(self):
        self.assert_gate(OK, args=())

    def test_the_mark_is_the_one_the_generator_writes(self):
        table = GATE.parents[2] / "packages/sunrise-i18n/generated/Pseudo.xcstrings"
        self.assertIn("\u27e6", table.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
