#!/usr/bin/env python3
"""Fail when a client shows a person words that are not in `i18n/en.toml`.

Why this gate exists
--------------------

`docs/10-cross-cutting/i18n.md` gives every string a person reads one source,
`i18n/en.toml`, and the generated bindings (`L10n`, `t`, `strings::`) as the
only way to show one. A literal beside them compiles, reads correctly in
English and can never be translated, and nothing else notices it.

What it reads
-------------

Swift under `apps/apple`, TypeScript and TSX under `apps/web/src`, and Rust
under `crates/sunrise-cli/src`. Tests are not scanned. Each file is lexed, not
matched line by line, so a comment, a string inside an interpolation and a
multi-line literal are each what the compiler says they are.

What it reports
---------------

1. **Prose anywhere**: a literal holding two words in a row, or a word beside
   an interpolated value (`"\\(count) tasks"`).
2. **One capitalized word**: `case .tomorrow: "Tomorrow"`.
3. **One word where words are shown**: a literal holding a word in a position
   whose value is drawn — `Text("Done")`, `.help("Undo")`, `title: "Today"`,
   `aria-label="Close"`, JSX text, `println!("saved")`.

What it leaves alone, because a person using the app never reads it:

- the arguments of a log line, an assertion or a trap, and what a thrown
  JavaScript `Error` says, which the web client shows only as the diagnostic
  inside a catalog sentence (DEVELOPER_CALLS);
- a row the CLI prints for a script to split, whose cells are one word or one
  value each with two spaces between them (`"deleted  {id}"`,
  `"state      {}"`): `docs/10-cross-cutting/i18n.md` calls that a record;
- an attribute, an `@available` message, a `#Preview`, `#[cfg(test)]` code and
  a Swift `#if DEBUG` branch;
- an App Shortcut's `phrases:` and an intent's `Summary("…")`: Xcode takes both
  from the source and keys their translations by the English;
- a literal that is compared or matched with rather than shown (`== "x y"`,
  `case "x y":`, `"x y" =>`).

An exception is written beside the literal, with its reason:

    let format = "EEEE d MMMM" // i18n-exempt: a date pattern, never shown

on the literal's own line, or on a comment line directly above the line it
starts on. One with no reason fails, and so does one that excuses nothing: it
would hide the next literal written there.

Usage: hardcoded-text-gate.py [--root PATH] [FILE...]
With FILEs, reads only those of them it would read anyway. Exit 0 clean, 1 on
a violation, 2 when a client has no source to read (a gate that measured
nothing is red, not green).

The routes above are asserted in `test_hardcoded_text_gate.py` beside this
file.
"""

from __future__ import annotations

import argparse
import dataclasses
import pathlib
import re
import sys

EXEMPT = re.compile(r"i18n-exempt\b(?::[ \t]*(?P<reason>.*?))?[ \t]*(?:\*/\}?)?[ \t]*$")
TEST_FILE = re.compile(r"(?:^|/)tests?(?:/|\.rs$)|_tests?\.rs$|\.test\.tsx?$")

# Stands in a literal's text where an interpolated value was.
HOLE = "\0"

WORD = r"[^\W\d_][^\W\d_'’]*"
LONG_WORD = r"[^\W\d_]{2}[^\W\d_'’]*"
# Two words in a row: "Move to", "Nothing here", "Save, then". A hyphen, dot,
# slash or underscore between them is an identifier or a path, not a space. A
# number may stand between them: "Add 3 items".
TWO_WORDS = re.compile(
    rf'(?<![\w./:@#$%=<>-]){WORD}[,;:.!?…)"”’]*[ \n]+(?:\d[\d.,]*[ \n]+)?[("“‘]*{WORD}(?![\w/=(]|[-._:]\w)'
)
# A word separated from an interpolated value by a space, the value in quotes or
# not: "\(n) tasks", "Delete “\(name)”?".
WORD_AND_HOLE = re.compile(
    rf"\0[”’»]?[ ]+{LONG_WORD}(?![\w/=(]|[-._:][\w\0])|(?<![\w./:@#$%=<>-]){LONG_WORD}[:,]?[ ]+[“‘«]?\0"
)
# A literal that is one capitalized word: "Tomorrow". An identifier has a hump or
# a digit in it, or is spelt in lower case.
CAPITALIZED = re.compile(r"\s*[A-Z][a-z]+[.!?:…]?\s*")
ONE_WORD = re.compile(rf"(?<![\w./:@#$%=<>-]){WORD}(?![\w/=(]|[-._:]\w)")

# Calls whose arguments a developer reads, never the person using the app.
DEVELOPER_CALLS = {
    "swift": re.compile(
        r"(?:^@?|\.)(?:assert|assertionFailure|precondition|preconditionFailure|fatalError|XCTFail|NSLog"
        r"|os_log|os_signpost|debugPrint|Logger|OSLog|OSSignposter|DispatchQueue|NSPredicate|NSRegularExpression"
        r"|beginInterval|endInterval|emitEvent|deprecated|available|Preview|unavailable"
        # Matched with, never shown.
        r"|contains|hasPrefix|hasSuffix"
        # An intent's sentence in Shortcuts, which Xcode keys by its own words.
        r"|Summary)$"
        r"|(?i:(?:^|\.)_?(?:\w*log|\w*logger)\.(?:trace|debug|info|notice|warning|warn|error|critical|fault|log)$)"
        r"|^Log\."
    ),
    "ts": re.compile(
        r"(?:^|\.)console\.\w+$|\.warn$|(?:^|\.)\w*Error$|(?:^|\.)(?:describe|it|test|expect|querySelector|querySelectorAll|matchMedia)$"
        r"|(?:^|\.)invariant$"
    ),
    "rust": re.compile(
        r"(?:^|::)(?:trace|debug|info|warn|error|event|span|instrument|info_span|debug_span|warn_span|error_span|trace_span"
        r"|panic|unreachable|unimplemented|todo|assert|assert_eq|assert_ne|debug_assert|debug_assert_eq|debug_assert_ne"
        r"|include_str|include|concat|compile_error|env|option_env|cfg|matches)!$"
        r"|(?:^|\.)expect$|(?:^|\.)expect_err$"
    ),
}

# Positions that draw their value: the callee, or the argument or attribute name.
SHOWN_CALLS = {
    "swift": re.compile(
        r"^(?:Text|Button|Label|Toggle|Picker|Section|TextField|SecureField|TextEditor|Menu|Link|NavigationLink"
        r"|LabeledContent|DisclosureGroup|GroupBox|ContentUnavailableView|DatePicker|Stepper|ProgressView|Gauge"
        r"|CommandMenu|Window|WindowGroup|MenuBarExtra|ControlGroup|Tab|ShareLink|NSMenuItem|UIAlertAction"
        r"|UIAlertController|IntentDialog|Slider|OutlineGroup|LocalizedStringKey|LocalizedStringResource"
        r"|DisplayRepresentation|TypeDisplayRepresentation|IntentDescription)$"
        r"|\.(?:navigationTitle|navigationSubtitle|help|accessibilityLabel|accessibilityValue|accessibilityHint"
        r"|accessibilityInputLabels|accessibilityRotor|accessibilityCustomContent|alert|confirmationDialog|badge"
        r"|searchable|configurationDisplayName|description|setTitle|addButton|setAccessibilityLabel"
        r"|setAccessibilityHelp|setAccessibilityTitle|dialog)$"
    ),
    "ts": re.compile(r"(?:^|\.)(?:alert|confirm|prompt)$"),
    "rust": re.compile(r"^(?:print|println|eprint|eprintln|bail|anyhow)!$"),
}
SHOWN_LABELS = {
    "swift": re.compile(
        r"^(?:title|subtitle|message|prompt|placeholder|caption|footnote|headline|hint|help|heading|named|messageText|label"
        r"|informativeText|accessibilityLabel|accessibilityHint|accessibilityValue|toolTip|shortTitle|categoryName|body)$"
    ),
    "ts": re.compile(r"^(?:title|alt|label|placeholder|aria-label|aria-description|aria-placeholder|aria-roledescription|aria-valuetext|textContent|innerText)$"),
    "rust": re.compile(r"(?!)"),
}
# Argument names whose value is a key, a symbol or an address, never words.
NAME_LABELS = {
    "swift": re.compile(
        r"^(?:systemImage|systemImageName|systemName|image|accessibilityIdentifier|identifier|id|key|forKey|\w*Key|path|table|tableName|category|extraArgs"
        r"|subsystem|suiteName|forResource|withExtension|comment|dateFormat"
        # What a person says to Siri, which Xcode takes from the source.
        r"|phrases)$"
    ),
    "ts": re.compile(r"^(?:className|id|key|type|name|href|src|role|autoComplete|method|kind|mode|htmlFor|value)$"),
    "rust": re.compile(r"(?!)"),
}
# Of those, the ones that hold words as often as a key: `<input type="submit"
# value="Save changes">`. Prose under one is reported. A single word is not: it
# is a form's or a state's value (`value="Dark"`) far more often than a label.
EITHER_LABELS = {"swift": re.compile(r"(?!)"), "ts": re.compile(r"^(?:name|value)$"), "rust": re.compile(r"(?!)")}


@dataclasses.dataclass
class Frame:
    """An open bracket: which, what was called, and the argument being read."""

    bracket: str
    callee: str = ""
    label: str = ""
    skipped: bool = False


@dataclasses.dataclass
class Literal:
    line: int
    end_line: int
    text: str
    callees: tuple[str, ...]
    label: str
    before: str
    skipped: bool
    jsx: bool = False
    after: str = ""


@dataclasses.dataclass
class Scan:
    literals: list[Literal]
    comments: dict[int, str]


class LexError(Exception):
    pass


CALLEE = {
    "swift": re.compile(r"[@#]?[.\w]*(?:\?|!)?$"),
    "ts": re.compile(r"[.\w$]*\??$"),
    "rust": re.compile(r"[.:\w]*!?$"),
}
# `title: x ? "A" : "B"` labels both, and so does `title = x ? "A" : "B"`.
ARGUMENT = {
    "swift": re.compile(r"^\s*(\w+)\s*:"),
    "ts": re.compile(r"^\s*([\w-]+)\s*:"),
    "rust": re.compile(r"(?!)"),
}
ASSIGNED = re.compile(r"([\w-]+)\??\s*(?::[^=]*)?(?<![=!<>])=(?![=>])[^=]*$")


class Lexer:
    """One pass over a file, giving every literal with where it stands."""

    def __init__(self, text: str, language: str, tsx: bool = False) -> None:
        self.text = text
        self.language = language
        self.tsx = tsx
        self.at = 0
        self.line = 1
        self.scan = Scan([], {})
        self.stack: list[Frame] = []
        # The code since the last bracket, separator or statement, with the
        # literals and comments in it left out.
        self.recent = ""
        self.debug_depth: list[bool] = []
        self.pending_skip = False

    # -- helpers ----------------------------------------------------------

    def startswith(self, what: str) -> bool:
        return self.text.startswith(what, self.at)

    def advance(self, count: int) -> str:
        piece = self.text[self.at : self.at + count]
        self.line += piece.count("\n")
        self.at += count
        return piece

    def until(self, what: str) -> str:
        end = self.text.find(what, self.at)
        if end < 0:
            raise LexError(f"line {self.line}: no closing {what!r}")
        return self.advance(end + len(what) - self.at)

    def comment(self, line: int, text: str) -> None:
        for offset, part in enumerate(text.split("\n")):
            self.scan.comments[line + offset] = self.scan.comments.get(line + offset, "") + part

    def emit(self, line: int, text: str, before: str, jsx: bool = False) -> None:
        callees: list[str] = []
        for frame in reversed(self.stack):
            if frame.bracket == "{" and not frame.callee:
                break
            if frame.callee:
                callees.append(frame.callee)
        frame = self.stack[-1] if self.stack else Frame("{")
        match = ASSIGNED.search(before)
        if frame.bracket == "(" or (frame.bracket == "{" and self.language == "ts"):
            match = ARGUMENT[self.language].match(before) or match
        label = match.group(1) if match else frame.label
        self.scan.literals.append(
            Literal(
                line=line,
                end_line=self.line,
                text=text,
                callees=tuple(callees),
                label=label,
                before=before.strip(),
                skipped=self.pending_skip
                or any(self.debug_depth)
                or any(frame.skipped for frame in self.stack),
                jsx=jsx,
                after=self.text[self.at : self.at + 40].lstrip()[:8],
            )
        )

    # -- the pass ---------------------------------------------------------

    def run(self) -> Scan:
        self.code(None)
        return self.scan

    def code(self, closing: str | None) -> None:
        """Read code until `closing` at this depth, or to the end."""
        depth = len(self.stack)
        while self.at < len(self.text):
            char = self.text[self.at]
            if self.trivia(char) or self.quoted(char):
                continue
            if closing is not None and char == closing and len(self.stack) == depth:
                self.advance(1)
                return
            if self.tsx and char == "<" and self.jsx_starts():
                self.element()
                self.recent = ")"
                continue
            if char in "([{":
                self.open(char)
                continue
            if char in ")]}":
                self.advance(1)
                if len(self.stack) > depth or (closing is None and self.stack):
                    self.stack.pop()
                self.recent = char
                continue
            self.advance(1)
            if char == ";" or (char == "," and self.stack and self.stack[-1].bracket != "{"):
                self.recent = ""
                if char == ";":
                    self.pending_skip = False
            else:
                self.recent = (self.recent + char)[-200:]
        if closing is not None:
            raise LexError(f"line {self.line}: no closing {closing!r}")

    def open(self, char: str) -> None:
        self.advance(1)
        callee = ""
        if char == "(" or (self.language == "rust" and self.recent.endswith("!")):
            match = CALLEE[self.language].search(self.recent.rstrip() if self.language == "rust" else self.recent)
            callee = match.group(0).rstrip("?") if match else ""
            if callee and self.language == "swift" and callee.startswith("#"):
                self.pending_skip = callee == "#Preview" or self.pending_skip
        elif char == "{" and self.language == "swift":
            match = re.search(r"#Preview\s*$", self.recent)
            self.pending_skip = self.pending_skip or match is not None
        frame = Frame(char, callee)
        if char == "[" and self.language == "swift":
            # The elements of `phrases: ["a", "b"]` are that argument's.
            named = ARGUMENT["swift"].match(self.recent)
            frame.label = named.group(1) if named else ""
        if char == "{" and self.pending_skip:
            frame.skipped, self.pending_skip = True, False
        self.stack.append(frame)
        self.recent = ""

    def trivia(self, char: str) -> bool:
        if char == "\n":
            self.advance(1)
            if self.language == "swift" and not (self.stack and self.stack[-1].bracket != "{"):
                # A Swift statement ends with its line unless it plainly goes on.
                if not re.search(r"[=+?:,(]\s*$", self.recent):
                    self.recent = ""
            else:
                self.recent += " "
            return True
        if self.startswith("//") and not (self.language == "ts" and self.recent.endswith(":")):
            start = self.line
            end = self.text.find("\n", self.at)
            self.comment(start, self.advance((end if end >= 0 else len(self.text)) - self.at))
            return True
        if self.startswith("/*"):
            self.block_comment()
            return True
        if char == "#" and self.language == "swift":
            directive = re.compile(r"#(if|elseif|else|endif)\b([^\n]*)").match(self.text, self.at)
            if directive:
                self.conditional(directive.group(1), directive.group(2).split("//")[0].strip())
                self.advance(directive.end() - self.at)
                return True
        if char == "#" and self.language == "rust":
            attribute = re.compile(r"#!?\[").match(self.text, self.at)
            if attribute:
                self.attribute()
                return True
        return False

    def block_comment(self) -> None:
        start, begin, depth = self.line, self.at, 0
        nested = self.language in ("swift", "rust")
        pattern = re.compile(r"/\*|\*/")
        at = self.at
        while True:
            match = pattern.search(self.text, at)
            if match is None:
                raise LexError(f"line {start}: no closing '*/'")
            at = match.end()
            if match.group() == "/*":
                depth = depth + 1 if nested or depth == 0 else depth
            else:
                depth -= 1
            if depth == 0:
                break
        self.comment(start, self.advance(at - begin))

    def conditional(self, word: str, condition: str) -> None:
        if word == "if":
            self.debug_depth.append(condition == "DEBUG")
        elif word == "endif":
            if self.debug_depth:
                self.debug_depth.pop()
        elif self.debug_depth:
            self.debug_depth[-1] = word == "elseif" and condition == "DEBUG"

    def attribute(self) -> None:
        begin = self.at
        self.advance(self.text.index("[", self.at) + 1 - self.at)
        saved = self.scan.literals
        self.scan.literals = []
        self.stack.append(Frame("[", "", skipped=True))
        self.code("]")
        self.stack.pop()
        self.scan.literals = saved
        if re.match(r"#\[\s*(?:cfg\s*\(\s*(?:all\s*\()?\s*test\b|test\b)", self.text[begin : self.at]):
            self.pending_skip = True

    # -- strings ----------------------------------------------------------

    def quoted(self, char: str) -> bool:
        if self.language == "swift":
            match = re.compile(r'(#*)("""|")').match(self.text, self.at)
            if match:
                self.swift_string(match.group(1), match.group(2))
                return True
        elif self.language == "rust":
            match = re.compile(r'(?:b|c)?r(#*)"').match(self.text, self.at)
            if match and not re.search(r"\w$", self.recent):
                line, before = self.line, self.recent
                self.advance(match.end() - self.at)
                close = '"' + match.group(1)
                body = self.until(close)[: -len(close)]
                self.rust_literal(line, body, before)
                return True
            if char == '"':
                self.rust_string()
                return True
            if char == "'":
                match = re.compile(r"'(?:\\(?:u\{[^}]*\}|x..|.)|[^\\'])'", re.S).match(self.text, self.at)
                self.advance(match.end() - self.at if match else 1)
                return True
        else:
            if char in "\"'":
                self.js_string(char)
                return True
            if char == "`":
                self.js_template()
                return True
            if char == "/" and re.search(r"(?:^|[=(,:!&|?;{}\[]|\breturn)\s*$", self.recent):
                match = re.compile(r"/(?:\\.|\[(?:\\.|[^\]\\\n])*\]|[^/\\\n\[])+/[a-z]*").match(self.text, self.at)
                if match:
                    self.advance(match.end() - self.at)
                    self.recent += "/"
                    return True
        return False

    def inner_code(self, closing: str) -> None:
        """An interpolation: its own statement, inside the literal's position."""
        saved = self.recent
        self.recent = ""
        self.stack.append(Frame("{", "interpolation"))
        self.code(closing)
        self.stack.pop()
        self.recent = saved

    def swift_string(self, hashes: str, quote: str) -> None:
        line, before = self.line, self.recent
        self.advance(len(hashes) + len(quote))
        close, escape = quote + hashes, "\\" + hashes
        out = []
        while not self.startswith(close):
            if self.at >= len(self.text):
                raise LexError(f"line {line}: a string that does not end")
            if self.startswith(escape):
                self.advance(len(escape))
                if self.startswith("("):
                    self.advance(1)
                    self.inner_code(")")
                    out.append(HOLE)
                elif self.startswith("u{"):
                    self.until("}")
                    out.append("·")
                elif self.startswith("\n"):
                    self.advance(1)
                else:
                    out.append(" " if self.advance(1) in "nrt" else "·")
                continue
            out.append(self.advance(1))
        self.advance(len(close))
        self.emit(line, "".join(out), before)
        self.recent += '"'

    def rust_string(self) -> None:
        line, before = self.line, re.sub(r"\b[bc]$", "", self.recent)
        self.advance(1)
        out = []
        while not self.startswith('"'):
            if self.at >= len(self.text):
                raise LexError(f"line {line}: a string that does not end")
            if self.startswith("\\"):
                self.advance(1)
                if self.startswith("\n"):
                    self.advance(len(re.compile(r"\s*").match(self.text, self.at).group()))
                elif self.startswith("u{"):
                    self.until("}")
                    out.append("·")
                else:
                    out.append(" " if self.advance(1) in "nrt" else "·")
                continue
            out.append(self.advance(1))
        self.advance(1)
        self.rust_literal(line, "".join(out), before)

    def rust_literal(self, line: int, text: str, before: str) -> None:
        # `{x}` is a value only where a formatting macro reads it, and prose
        # beside one is prose anyway.
        text = text.replace("{{", "·").replace("}}", "·")
        self.emit(line, re.sub(r"\{[^{}\n]*\}", HOLE, text), before)
        self.recent += '"'

    def js_string(self, quote: str) -> None:
        line, before = self.line, self.recent
        self.advance(1)
        out = []
        while not self.startswith(quote):
            if self.at >= len(self.text):
                raise LexError(f"line {line}: a string that does not end")
            if self.startswith("\\"):
                self.advance(1)
                out.append(" " if self.advance(1) in "nrt\n" else "·")
                continue
            out.append(self.advance(1))
        self.advance(1)
        self.emit(line, "".join(out), before)
        self.recent += '"'

    def js_template(self) -> None:
        line, before = self.line, self.recent
        self.advance(1)
        out = []
        while not self.startswith("`"):
            if self.at >= len(self.text):
                raise LexError(f"line {line}: a template that does not end")
            if self.startswith("\\"):
                self.advance(2)
                out.append("·")
            elif self.startswith("${"):
                self.advance(2)
                self.inner_code("}")
                out.append(HOLE)
            else:
                out.append(self.advance(1))
        self.advance(1)
        self.emit(line, "".join(out), before)
        self.recent += '"'

    # -- JSX --------------------------------------------------------------

    def jsx_starts(self) -> bool:
        return bool(
            re.compile(r"<(?:[A-Za-z][\w.]*(?=[\s/>])|>)").match(self.text, self.at)
            and re.search(r"(?:^|[=(,:?&|{>\[;)]|\breturn|=>)\s*$", self.recent)
        )

    def element(self) -> None:
        """An element, its attributes and its children, through its end tag."""
        tag = re.compile(r"<([A-Za-z][\w.]*)?").match(self.text, self.at)
        self.advance(tag.end() - self.at)
        self.recent = ""
        self.stack.append(Frame("<", "tag"))
        while not self.startswith(">"):
            if self.at >= len(self.text):
                raise LexError(f"line {self.line}: a tag that does not end")
            if self.startswith("/>"):
                self.advance(2)
                self.stack.pop()
                return
            char = self.text[self.at]
            if self.startswith("//") or self.startswith("/*") or char == "\n":
                self.trivia(char)
            elif char in "\"'":
                self.js_string(char)
                self.recent = ""
            elif char == "{":
                self.advance(1)
                name = re.search(r"([\w-]+)\s*=\s*$", self.recent)
                self.stack.append(Frame("{", "attribute", label=name.group(1) if name else ""))
                self.stack[-1].skipped = self.stack[-1].label == "style"
                self.recent = ""
                self.code("}")
                self.stack.pop()
                self.recent = ""
            else:
                self.recent += self.advance(1)
        self.advance(1)
        self.stack.pop()
        line, out = self.line, []

        def flush() -> None:
            nonlocal out
            text = "".join(out)
            if text.strip():
                lead = text[: len(text) - len(text.lstrip())]
                self.emit(line + lead.count("\n"), " ".join(text.split()), "", jsx=True)
            out = []

        while not self.startswith("</"):
            if self.at >= len(self.text):
                raise LexError(f"line {self.line}: an element that does not end")
            char = self.text[self.at]
            if char == "<":
                flush()
                self.element()
                line = self.line
            elif char == "{":
                flush()
                self.advance(1)
                self.recent = ""
                self.stack.append(Frame("{", "child"))
                self.code("}")
                self.stack.pop()
                line = self.line
            else:
                out.append(self.advance(1))
        flush()
        self.until(">")
        self.recent = ""


# -- judging a literal -------------------------------------------------------

COMPARED = re.compile(r"(?:[=!]=|~=|\bcase)\s*$")


def is_row(text: str) -> bool:
    """Whether CLI output is a row of columns: words and values two spaces apart."""
    cells = [cell for cell in re.split(r" {2,}", text.strip()) if cell]
    return len(cells) > 1 and all(" " not in cell for cell in cells)


def verdict(literal: Literal, language: str) -> str | None:
    """Why `literal` is text a person reads, or None when it is not."""
    if literal.skipped:
        return None
    nearest = next((c for c in literal.callees if c not in ("interpolation", "attribute", "child", "tag")), "")
    if any(DEVELOPER_CALLS[language].search(callee) for callee in literal.callees):
        return None
    if COMPARED.search(literal.before) or (language == "rust" and re.match(r"=>|\|", literal.after)):
        return None
    if language == "ts" and re.search(r"\b(?:import|from|require\()\s*$", literal.before):
        return None
    prose = TWO_WORDS.search(literal.text) or WORD_AND_HOLE.search(literal.text)
    if literal.label and NAME_LABELS[language].search(literal.label):
        return "prose" if prose and EITHER_LABELS[language].search(literal.label) else None
    if language == "rust" and is_row(literal.text):
        return None
    if prose:
        return "prose"
    if not ONE_WORD.search(literal.text.replace(HOLE, " ")):
        return None
    if literal.jsx or (literal.callees and literal.callees[0] == "child"):
        return "JSX text"
    if literal.label and SHOWN_LABELS[language].search(literal.label):
        return f"`{literal.label}`"
    if CAPITALIZED.fullmatch(literal.text):
        return "one word"
    if literal.callees and SHOWN_CALLS[language].search(nearest) and (language == "rust" or not literal.label):
        return f"`{nearest}`"
    return None


def sources(root: pathlib.Path) -> dict[str, list[pathlib.Path]]:
    """The files each client's rule reads, by client."""

    def under(directory: str, suffixes: tuple[str, ...], skipped: frozenset[str] = frozenset()) -> list[pathlib.Path]:
        base = root / directory
        return sorted(
            path
            for path in base.rglob("*")
            if path.suffix in suffixes
            and path.is_file()
            and not skipped.intersection(path.relative_to(base).parts)
            and not TEST_FILE.search(path.relative_to(base).as_posix())
            and not path.name.endswith(".d.ts")
        )

    return {
        "apps/apple": under(
            "apps/apple",
            (".swift",),
            frozenset({"SunriseTests", "SunriseUITests", "SunriseiOSUITests", "UITestSupport", "Generated", "build"}),
        ),
        "apps/web/src": under("apps/web/src", (".ts", ".tsx")),
        "crates/sunrise-cli/src": under("crates/sunrise-cli/src", (".rs",)),
    }


def language_of(path: pathlib.Path) -> str:
    return {".swift": "swift", ".rs": "rust"}.get(path.suffix, "ts")


def shorten(text: str) -> str:
    flat = " ".join(text.replace(HOLE, "…").split())
    return flat if len(flat) <= 70 else flat[:69] + "…"


def check(path: pathlib.Path, name: str) -> list[str]:
    """Every problem in one file, each as `path:line: message`."""
    language = language_of(path)
    try:
        scan = Lexer(path.read_text(encoding="utf-8"), language, tsx=path.suffix == ".tsx").run()
    except LexError as error:
        return [f"{name}: this gate could not read the file: {error}"]
    excuses: dict[int, str] = {}
    problems: list[str] = []
    code_lines = path.read_text(encoding="utf-8").split("\n")
    for line, text in sorted(scan.comments.items()):
        match = EXEMPT.search(text)
        if match is None:
            continue
        if not match.group("reason"):
            problems.append(f"{name}:{line}: `i18n-exempt` needs its reason: `i18n-exempt: why no person reads this`")
            continue
        excuses[line] = match.group("reason")
    used: set[int] = set()
    for literal in scan.literals:
        why = verdict(literal, language)
        if why is None:
            continue
        excuse = next((n for n in range(literal.line, literal.end_line + 1) if n in excuses), None)
        above = literal.line - 1
        while excuse is None and above > 0 and re.match(r"\s*(?://|\*|/\*|\{/\*)", code_lines[above - 1]):
            if above in excuses:
                excuse = above
            above -= 1
        if excuse is not None:
            used.add(excuse)
            continue
        problems.append(f'{name}:{literal.line}: hard-coded text ({why}): "{shorten(literal.text)}"')
    for line in sorted(set(excuses) - used):
        problems.append(f"{name}:{line}: `i18n-exempt` excuses nothing here; remove it")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2])
    parser.add_argument("files", nargs="*", type=pathlib.Path)
    args = parser.parse_args()
    root = args.root.resolve()
    found = sources(root)
    for client, paths in found.items():
        if not paths:
            print(f"::error::hardcoded-text: no source under {client}; the gate could not run.", file=sys.stderr)
            return 2
    chosen = {(root / f).resolve() for f in args.files}
    paths = [p for group in found.values() for p in group if not chosen or p in chosen]
    problems = [problem for path in paths for problem in check(path, path.relative_to(root).as_posix())]
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        print(
            f"::error::hardcoded-text: {len(problems)} problem(s). Add the words to i18n/en.toml, run `mise run i18n`"
            " and show them through the generated binding (docs/10-cross-cutting/i18n.md). If no person reads the"
            " literal, say why beside it: `i18n-exempt: <reason>`.",
            file=sys.stderr,
        )
        return 1
    print(f"OK: hardcoded-text clean over {len(paths)} files.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
