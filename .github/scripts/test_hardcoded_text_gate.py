#!/usr/bin/env python3
"""The exit-code contract of `hardcoded-text-gate.py`, as assertions.

Why this file exists
--------------------

The gate decides what is text a person reads by lexing three languages, and it
can rot in either direction. A lexer that lost its place inside an
interpolation would read the rest of the file as one string and see nothing; a
rule that grew too wide would be answered with exceptions nobody reads. So
each case plants a literal in a small repository and drives the shipped gate at
it with `--root`: once where it must be reported, with its line, and once
where the same words must be left alone.

Run it with `mise run gate-contracts`, or directly:
`python3 .github/scripts/test_hardcoded_text_gate.py`.
"""

from __future__ import annotations

import pathlib
import subprocess
import sys
import tempfile
import unittest

GATE = pathlib.Path(__file__).resolve().parent / "hardcoded-text-gate.py"

OK = 0
VIOLATION = 1
COULD_NOT_RUN = 2

SWIFT = "apps/apple/Sunrise/Views/A.swift"
TSX = "apps/web/src/A.tsx"
TS = "apps/web/src/a.ts"
RUST = "crates/sunrise-cli/src/a.rs"


class GateCase(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = pathlib.Path(self._tmp.name)
        # One clean file per client, so a case plants only its own.
        self.file("apps/apple/Sunrise/Clean.swift", "let x = 1\n")
        self.file("apps/web/src/clean.ts", "export const x = 1;\n")
        self.file("crates/sunrise-cli/src/clean.rs", "fn x() {}\n")

    def file(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def run_gate(self, *extra: str) -> tuple[int, str]:
        result = subprocess.run(
            [sys.executable, str(GATE), "--root", str(self.root), *extra],
            capture_output=True,
            text=True,
            check=False,
        )
        return result.returncode, result.stdout + result.stderr

    def assert_reports(self, rel: str, code: str, *lines: int) -> str:
        """`code`, alone in `rel`, is reported on `lines` and nowhere else."""
        self.file(rel, code)
        status, output = self.run_gate()
        found = [int(row.split(":")[1]) for row in output.splitlines() if row.startswith(f"{rel}:")]
        self.assertEqual(found, list(lines), f"{code}\n{output}")
        self.assertEqual(status, VIOLATION if lines else OK, output)
        return output

    def each_reports(self, rel: str, *codes: str) -> None:
        for code in codes:
            with self.subTest(code=code):
                self.assert_reports(rel, code, 1)

    def each_passes(self, rel: str, *codes: str) -> None:
        for code in codes:
            with self.subTest(code=code):
                self.assert_reports(rel, code)


class Swift(GateCase):
    def test_words_a_view_shows_are_reported(self):
        self.each_reports(
            SWIFT,
            'Text("Nothing here yet")\n',
            'Text("Done")\n',
            'Text("done")\n',
            'Button("Save") { save() }\n',
            'Label("Today", systemImage: "sun.max")\n',
            '    .help("Undo")\n',
            '    .accessibilityLabel("close")\n',
            '    .accessibilityValue(open ? "open" : L10n.closed)\n',
            'LabeledContent(label, value: "None")\n',
            'let row = Row(title: "today")\n',
            'let text = "\\(count) tasks"\n',
            'let text = "Deleted \\(name)"\n',
            'let text = "Delete “\\(name)”?"\n',
            'let text = "Add 3 items"\n',
            'Text(String(format: "%d tasks left", n))\n',
            'let format = "Nothing to show here"\n',
            'Text(verbatim: "Nothing here yet")\n',
            'let text = """\n    Nothing here\n    """\n',
            'let text = #"Nothing here"#\n',
        )

    def test_one_capitalized_word_is_reported_wherever_it_is(self):
        self.assert_reports(
            SWIFT,
            'var name: String {\n    switch self {\n    case .today: "Today"\n    case .later: "later"\n    }\n}\n',
            3,
        )

    def test_only_the_phrases_of_a_shortcut_are_excused(self):
        self.assert_reports(
            SWIFT, 'AppShortcut(\nphrases: [\n"Add a task"\n],\nshortTitle: "Add a task")\n', 5
        )

    def test_a_string_inside_an_interpolation_is_read_as_code(self):
        self.assert_reports(
            SWIFT,
            'let a = "\\(rows.map { "Row \\($0) of" }.joined(separator: ", "))"\nlet b = "tail here"\n',
            1,
            2,
        )

    def test_what_no_person_reads_passes(self):
        self.each_passes(
            SWIFT,
            "Text(L10n.Today.title)\n",
            '// Text("Nothing here")\n',
            '/* outer /* Text("Nothing here") */ still a comment "a b" */\n',
            'Image(systemName: "sun.max")\n',
            'Label(name, systemImage: pinned ? "pin" : "clock")\n',
            'Log.sync.info("the relay answered late")\n',
            'logger.debug("the relay answered late")\n',
            'preconditionFailure("never reached here")\n',
            'formatter.dateFormat = "EEEE d MMMM"\n',
            'if message == "vault is locked" {}\n',
            'switch name {\ncase "two words": break\ndefault: break\n}\n',
            'Text(LocalizedStringResource("intents.a.title", table: "Localizable"))\n',
            '@available(*, deprecated, message: "use the other one")\nfunc a() {}\n',
            '#Preview("A long name") {\n    Text("Nothing here")\n}\n',
            '#if DEBUG\nlet a = "Nothing here"\n#endif\n',
            'let key = "net.justinchung.sunrise.vault-root"\n',
            'AppShortcut(intent: A(), phrases: [\n"Capture in \\(.applicationName)",\n"Add a task"\n], shortTitle: name)\n',
            'Summary("Complete \\(\\.$task) in Sunrise")\n',
            'if message.contains("vault locked by pid") {}\n',
            'let query = "place:\\(id) state:open"\n',
        )

    def test_a_release_branch_of_a_debug_condition_is_read(self):
        self.assert_reports(SWIFT, '#if DEBUG\nlet a = "Debug words"\n#else\nlet a = "Shown words"\n#endif\n', 4)

    def test_test_targets_are_not_read(self):
        for target in ("SunriseTests", "SunriseUITests", "SunriseiOSUITests", "UITestSupport"):
            self.file(f"apps/apple/{target}/A.swift", 'let a = "Nothing here"\n')
        self.assertEqual(self.run_gate()[0], OK)


class TypeScript(GateCase):
    def test_words_a_page_shows_are_reported(self):
        self.each_reports(
            TSX,
            "const a = <p>Nothing here</p>;\n",
            "const a = <button type='button'>Save</button>;\n",
            'const a = <img alt="logo" />;\n',
            'const a = <button aria-label="close" />;\n',
            'const a = <button title={open ? "close" : t.open()} />;\n',
            'const a = <p>{open ? "yes" : t.no()}</p>;\n',
            "const a = <p>{`${count} tasks`}</p>;\n",
            "const a = <><b>{x}</b> of these</>;\n",
            'const a = <input type="submit" value="Save changes" />;\n',
            'const name = "Nothing is here";\n',
        )
        self.each_reports(TS, 'export const a = "Nothing here";\n', "export const a = `Deleted ${name}`;\n")

    def test_jsx_text_is_reported_on_the_line_it_starts(self):
        self.assert_reports(TSX, "const a = (\n    <p>\n        {t.a()}\n        and more\n    </p>\n);\n", 4)

    def test_what_no_person_reads_passes(self):
        self.each_passes(
            TSX,
            "const a = <p>{t.web.app.empty()}</p>;\n",
            'const a = <p role="alert" className="wide tall">{t.a()}</p>;\n',
            'const a = <hr style={{ border: "1px solid currentColor" }} />;\n',
            'const a = open && <b key="set">{t.a()}</b>;\n',
            'const a = <option value="Dark">{t.a()}</option>;\n',
            "const a = <p>{/* Nothing here */}</p>;\n",
            "const a = b < c && d > e;\n",
            'const a = <p>{t.a()}</p>; // "Nothing here"\n',
        )
        self.each_passes(
            TS,
            'throw new Error("the vault is locked");\n',
            'console.warn("could not clear it");\n',
            'import { a } from "./some module";\n',
            'if (reason === "not a word") a();\n',
            'const a = b.replace(/"not a string/, "x");\n',
            'const url = "https://example.org/a"; // a note\n',
        )

    def test_a_test_file_is_not_read(self):
        self.file("apps/web/src/a.test.ts", 'const a = "Nothing here";\n')
        self.assertEqual(self.run_gate()[0], OK)


class Rust(GateCase):
    def test_words_a_command_prints_are_reported(self):
        self.each_reports(
            RUST,
            'fn a() { println!("nothing here"); }\n',
            'fn a() { println!("saved"); }\n',
            'fn a() { println!("{} open", n); }\n',
            'fn a() -> R { Err("no such task".into()) }\n',
            'fn a() -> String { format!("deleted {name}") }\n',
            'fn a() -> &str { r#"a "quoted" word"# }\n',
            'fn a() -> &str { "one \\\n    line" }\n',
        )

    def test_a_row_of_columns_is_a_record(self):
        self.each_passes(
            RUST,
            'fn a() { println!("deleted  {raw}"); }\n',
            'fn a() { println!("state      {}", s); }\n',
            'fn a() { println!("{}  {}  {}", a, b, c); }\n',
        )
        self.each_reports(RUST, 'fn a() { println!("{}  deferred to {when}", id); }\n')

    def test_what_no_person_reads_passes(self):
        self.each_passes(
            RUST,
            'fn a() { println!("{}", strings::sync::live()); }\n',
            'fn a() { tracing::info!("the relay answered late"); }\n',
            'fn a() { b.expect("a list of tags"); }\n',
            'fn a() { unreachable!("every item is one"); }\n',
            '#[expect(clippy::all, reason = "a good reason")]\nfn a() {}\n',
            '#[cfg(test)]\nmod tests {\n    const A: &str = "nothing here";\n}\n',
            '//! "nothing here"\nfn a<\'a>(b: &\'a str) -> char { \'"\' }\n',
            'fn a(b: &str) { match b { "two words" => {} _ => {} } }\n',
            'fn a() -> &str { "a.b/c-d_e" }\n',
        )

    def test_code_after_a_test_module_is_read(self):
        self.assert_reports(
            RUST, '#[cfg(test)]\nmod tests {\n    fn a() {}\n}\nfn b() { println!("nothing here"); }\n', 5
        )


class Exceptions(GateCase):
    """An exception stands beside the literal, says why, and is needed."""

    PLANTED = {
        SWIFT: 'let a = "Nothing here"',
        TS: 'const a = "Nothing here";',
        RUST: 'const A: &str = "nothing here";',
    }

    def test_one_with_a_reason_is_taken_on_the_line_or_above_it(self):
        for rel, code in self.PLANTED.items():
            with self.subTest(rel=rel):
                self.assert_reports(rel, f"{code} // i18n-exempt: logged only\n")
                self.assert_reports(rel, f"// i18n-exempt: logged only,\n// and never shown\n{code}\n")
        self.assert_reports(TSX, "const a = (\n    <p>\n        {/* i18n-exempt: a name */}\n        Some Name\n    </p>\n);\n")

    def test_one_without_a_reason_is_refused(self):
        for rel, code in self.PLANTED.items():
            with self.subTest(rel=rel):
                output = self.assert_reports(rel, f"{code} // i18n-exempt\n", 1, 1)
                self.assertIn("needs its reason", output)
                self.assert_reports(rel, f"{code} // i18n-exempt:\n", 1, 1)

    def test_one_that_excuses_nothing_is_refused(self):
        output = self.assert_reports(SWIFT, "let a = 1 // i18n-exempt: was a sentence\n", 1)
        self.assertIn("excuses nothing", output)

    def test_it_reaches_no_further_than_its_literal(self):
        self.assert_reports(SWIFT, '// i18n-exempt: logged\nlet a = "One two"\nlet b = "Three four"\n', 3)


class Runs(GateCase):
    def test_a_clean_tree_passes_and_says_how_much_it_read(self):
        status, output = self.run_gate()
        self.assertEqual(status, OK, output)
        self.assertIn("clean over 3 files", output)

    def test_a_client_with_no_source_is_red_not_green(self):
        (self.root / "apps/web/src/clean.ts").unlink()
        status, output = self.run_gate()
        self.assertEqual(status, COULD_NOT_RUN, output)
        self.assertIn("no source under apps/web/src", output)

    def test_a_file_it_cannot_read_is_reported_not_skipped(self):
        self.file(SWIFT, 'let a = "no end\n')
        status, output = self.run_gate()
        self.assertEqual(status, VIOLATION, output)
        self.assertIn("could not read the file", output)

    def test_named_files_are_read_alone(self):
        self.file(SWIFT, 'let a = "Nothing here"\n')
        self.assertEqual(self.run_gate("crates/sunrise-cli/src/clean.rs")[0], OK)
        self.assertEqual(self.run_gate(SWIFT)[0], VIOLATION)

    def test_the_failure_says_what_to_do(self):
        output = self.assert_reports(SWIFT, 'let a = "Nothing here"\n', 1)
        for told in ("i18n/en.toml", "mise run i18n", "i18n-exempt: <reason>", '"Nothing here"'):
            self.assertIn(told, output)


if __name__ == "__main__":
    unittest.main()
