#!/usr/bin/env python3
"""Fail when a release build could show, or holds, the pseudo-locale.

Why this gate exists
--------------------

The pseudo-locale (`packages/sunrise-i18n/src/pseudo.ts`) is English made
unreadable enough to notice, for finding cut-off and hard-coded text. It is for
development builds: a person whose release app switched to it would think the
app broken. Two mechanisms keep it out, and neither says so when it stops
working: `EXCLUDED_SOURCE_FILE_NAMES` in Release leaves its table out of the
Apple bundles, and `import.meta.env.DEV` lets the web bundler drop its module.

What it checks
--------------

With no arguments, the sources (CI, in a second):

- `apps/apple/project.yml` excludes `Pseudo.xcstrings` from every Release
  build, in the project's own settings, and no target overrides that;
- in `Strings.swift` everything about it is inside `#if DEBUG`;
- the web client uses it only inside `if (import.meta.env.DEV) { ... }`, the
  constant a production build drops the block by;
- no committed binding a release ships holds its text.

With `--built DIR...`, what a build made: every file under each DIR is read for
the bracket that opens every pseudo-localized message, in the encodings a
bundle holds text in. Nothing is run. `release.yml` does this to both archives
and to the web app before any of them leaves the runner, and `ci.yml`'s
`web-build` to the web app.

Usage: pseudo-locale-gate.py [--root PATH] [--built DIR...]
Exit 0 clean, 1 on a violation, 2 when there is nothing to read (a gate that
measured nothing is red, not green).

The routes above are asserted in `test_pseudo_locale_gate.py` beside this file.
"""

from __future__ import annotations

import argparse
import pathlib
import plistlib
import re
import sys

TABLE = "Pseudo.xcstrings"
GENERATED = "packages/sunrise-i18n/generated"
# The bindings that ship; the other two generated files are the pseudo-locale.
SHIPPED = ("messages.ts", "Localizable.xcstrings", "Strings.swift", "strings.rs")

# `OPEN` in pseudo.ts. No message of the catalog and no client uses it.
MARK = "\u27e6"
ESCAPED = "\\u27e6"
# In a compiled file the mark's three bytes also turn up by chance, about once
# in sixteen megabytes. There it counts with what follows it: two accented
# letters, or the character that starts a right-to-left word.
IN_BINARY = re.compile(MARK.encode() + b"(?:\xe2\x80\x8f|(?:[\xc3-\xc9][\x80-\xbf]){2})")


def holds_mark(data: bytes) -> bool:
    """Whether a built file's `data` holds pseudo-localized text."""
    if data.startswith((b"\xff\xfe", b"\xfe\xff")):
        return MARK in data.decode("utf-16", errors="replace")
    if data.startswith(b"bplist"):
        # A compiled strings table: UTF-16 between numbers, so it is parsed
        # rather than searched for two bytes that occur in it by chance.
        try:
            return MARK in str(plistlib.loads(data))
        except (plistlib.InvalidFileException, ValueError, OverflowError):
            return True
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        return IN_BINARY.search(data) is not None
    return MARK in text or ESCAPED in text


def release_settings(project: str) -> str:
    """The text of `settings.configs.Release` at the top level of project.yml."""
    settings = re.search(r"^settings:\n((?:[ \t].*\n|\s*#.*\n|\n)*)", project, re.M)
    configs = re.search(r"^  configs:\n((?:    .*\n|\s*#.*\n|\n)*)", settings.group(1), re.M) if settings else None
    release = re.search(r"^    Release:\n((?:      .*\n|\s*#.*\n|\n)*)", configs.group(1), re.M) if configs else None
    return release.group(1) if release else ""


def outside_debug(swift: str) -> list[tuple[int, str]]:
    """The lines of `swift` a Release build compiles, with their numbers."""
    kept, stack = [], []
    for number, line in enumerate(swift.split("\n"), 1):
        directive = re.match(r"\s*#(if|elseif|else|endif)\b\s*(.*)", line)
        if directive is None:
            if not any(stack):
                kept.append((number, line))
        elif directive.group(1) == "if":
            stack.append(directive.group(2).strip() == "DEBUG")
        elif directive.group(1) == "endif":
            stack.pop()
        else:
            stack[-1] = False
    return kept


WEB = "apps/web/src"
DEV_ONLY = re.compile(r"\bif \(import\.meta\.env\.DEV\) \{")
# The module by its package name, or its generated file by any path to it.
PSEUDO_MODULE = r"(?:@sunrise/i18n|[^\"'`\n]*\bgenerated)/pseudo(?:\.[jt]s)?"
PSEUDO_IMPORT = re.compile(rf"""import\s+(type\s+)?\{{([^}}]*)\}}\s+from\s+["']{PSEUDO_MODULE}["'];?""")
# A `//` after a colon is an address.
COMMENT = re.compile(r"/\*.*?\*/|(?<!:)//[^\n]*", re.S)
# Read together, so that a `//` in a string and a quote in a comment are each
# taken for what they are.
COMMENT_OR_STRING = re.compile(
    r"""(?P<comment>/\*.*?\*/|//[^\n]*)|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`""", re.S
)


def outside_dev(source: str) -> list[int]:
    """The lines of a web source that reach the pseudo-locale in a release.

    Two copies of the source, each character where it was. A use is looked for
    in `code`, which lacks only the comments: a quote in a regular expression
    or in JSX text is easily taken for a string's, and must hide nothing. Where
    a guarded block ends is read from `shape`, which lacks the strings too, so
    that a brace in one opens and closes nothing. What this still misses is in
    the built app, which `--built` reads.
    """

    def blank(match: re.Match[str]) -> str:
        return re.sub(r"[^\n]", " ", match.group(0))

    def quiet(match: re.Match[str]) -> str:
        if match.group("comment") or match.group(0)[0] != "`":
            return blank(match)
        # The code in a template's `${...}` is still code.
        kept = re.split(r"\$\{([^{}]*)\}", match.group(0))
        return "".join(
            f"  {part} " if index % 2 else re.sub(r"[^\n]", " ", part) for index, part in enumerate(kept)
        )

    code = COMMENT.sub(blank, source)
    shape = COMMENT_OR_STRING.sub(quiet, source)
    names = {
        name.split(" as ")[-1].strip()
        for found in PSEUDO_IMPORT.finditer(code)
        if not found.group(1)
        for name in found.group(2).split(",")
        if name.strip() and not name.strip().startswith("type ")
    }
    code = PSEUDO_IMPORT.sub(blank, code)
    for guard in DEV_ONLY.finditer(shape):
        end, depth = guard.end(), 1
        while depth and end < len(shape):
            depth += {"{": 1, "}": -1}.get(shape[end], 0)
            end += 1
        code = code[: guard.start()] + re.sub(r"[^\n]", " ", code[guard.start() : end]) + code[end:]
    # What is left of the module's own path is an import of another shape.
    reach = "|".join([PSEUDO_MODULE, *(rf"\b{re.escape(name)}\b" for name in sorted(names))])
    return [code.count("\n", 0, found.start()) + 1 for found in re.finditer(reach, code)]


def check_sources(root: pathlib.Path) -> list[str]:
    problems = []
    name = "apps/apple/project.yml"
    project = (root / name).read_text(encoding="utf-8")
    code = re.sub(r"(?m)(?:^|\s)#.*$", "", project)
    lines = [line.strip() for line in code.split("\n") if "EXCLUDED_SOURCE_FILE_NAMES" in line]
    if not re.search(rf"^      EXCLUDED_SOURCE_FILE_NAMES: {re.escape(TABLE)}$", release_settings(project), re.M):
        problems.append(
            f"{name}: `settings.configs.Release` must say `EXCLUDED_SOURCE_FILE_NAMES: {TABLE}`,"
            " or a release app holds the pseudo-locale"
        )
    elif len(lines) != 1:
        problems.append(
            f"{name}: EXCLUDED_SOURCE_FILE_NAMES is set {len(lines)} times; a target's own value replaces the"
            f" project's, and {TABLE} is back in that target's Release build"
        )
    swift = (root / GENERATED / "Strings.swift").read_text(encoding="utf-8")
    for number, line in outside_debug(swift):
        if "pseudo" in line.lower():
            problems.append(f"{GENERATED}/Strings.swift:{number}: the pseudo-locale is outside `#if DEBUG`")
    if not (root / WEB).is_dir():
        raise FileNotFoundError(2, "no such directory", str(root / WEB))
    for path in sorted((root / WEB).rglob("*.ts*")):
        if ".test." in path.name:
            continue
        for number in outside_dev(path.read_text(encoding="utf-8")):
            problems.append(
                f"{path.relative_to(root)}:{number}: the pseudo-locale is outside `if (import.meta.env.DEV)`,"
                " so a production build holds it"
            )
    for file in SHIPPED:
        text = (root / GENERATED / file).read_text(encoding="utf-8")
        if MARK in text:
            problems.append(f"{GENERATED}/{file}: holds pseudo-localized text, and every build ships this file")
    return problems


def check_built(directory: pathlib.Path) -> tuple[int, list[str]]:
    """How many files `directory` holds, and what in them is pseudo-localized."""
    count, problems = 0, []
    for path in sorted(directory.rglob("*")):
        if path.is_symlink() or not path.is_file():
            continue
        count += 1
        if path.name.split(".")[0] == TABLE.split(".")[0]:
            problems.append(f"{path}: the pseudo-locale's table is in the build")
            continue
        if holds_mark(path.read_bytes()):
            problems.append(f"{path}: holds pseudo-localized text")
    return count, problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2])
    parser.add_argument("--built", type=pathlib.Path, nargs="+", metavar="DIR")
    args = parser.parse_args()
    if args.built:
        problems, total = [], 0
        for directory in args.built:
            count, found = check_built(directory)
            if count == 0:
                print(f"::error::pseudo-locale: {directory} holds no file; the gate could not run.", file=sys.stderr)
                return 2
            total += count
            problems += found
        clean = f"no pseudo-localized text in {total} built files"
    else:
        try:
            problems = check_sources(args.root)
        except FileNotFoundError as error:
            print(f"::error::pseudo-locale: {error.filename} is missing; the gate could not run.", file=sys.stderr)
            return 2
        clean = "the sources keep it to development builds"
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        print(
            f"::error::pseudo-locale: {len(problems)} problem(s). It is for development builds only"
            " (docs/10-cross-cutting/i18n.md, Pseudo-locale).",
            file=sys.stderr,
        )
        return 1
    print(f"OK: pseudo-locale clean: {clean}.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
