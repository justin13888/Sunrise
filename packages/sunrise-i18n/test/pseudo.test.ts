/**
 * The pseudo-locale: what it does to a message, and that over the whole
 * catalog it changes only the words.
 */

import { describe, expect, it } from "vitest";
import { createMessages } from "../generated/messages";
import { createPseudoMessages, pseudoVariant } from "../generated/pseudo";
import { loadCatalog, SOURCE_LOCALE } from "../src/catalog";
import { emitRust } from "../src/emit-rust";
import { emitPseudoXcstrings, emitXcstrings } from "../src/emit-swift";
import { emitTs } from "../src/emit-ts";
import { argumentsOf, type Message, parseMessage } from "../src/message";
import { pluralProblems } from "../src/plural";
import {
    CLOSE,
    OPEN,
    PSEUDO_VARIANTS,
    pseudoMessage,
    pseudoMessages,
} from "../src/pseudo";
import { formatParts } from "../src/runtime";

const catalog = await loadCatalog();
const source = catalog.messages.get(SOURCE_LOCALE) ?? new Map();

/** A message with its text taken out: what a translation may not change. */
function skeleton(message: Message): unknown {
    return message
        .filter((part) => part.kind !== "text")
        .map((part) =>
            part.kind === "plural"
                ? {
                      ...part,
                      arms: part.arms.map((arm) => ({
                          key: arm.key,
                          parts: skeleton(arm.parts),
                      })),
                  }
                : part,
        );
}

function textOf(message: Message): string {
    return message
        .map((part) => (part.kind === "text" ? part.value : ""))
        .join("");
}

describe("pseudoMessage", () => {
    const message = parseMessage(
        "Move {title} to {count, plural, =0 {nowhere} one {# list} other {# lists}}. See #work.",
    );

    it("accents, lengthens and brackets the words, and leaves the rest", () => {
        const accented = pseudoMessage(message, "accented");
        const show = (count: number): string =>
            formatParts("en", accented, { title: "Plain title", count });
        expect(show(0)).toBe(
            "⟦Ṁóóṽéé Plain title ţóó ñóóŵĥééŕéé. Šéééé #work.⟧",
        );
        expect(show(1)).toContain(" 1 ĺííšţ.");
        expect(show(2)).toContain(" 2 ĺííšţš.");
    });

    it("runs each word from the right in the rtl variant, but no argument", () => {
        const rtl = pseudoMessage(parseMessage("Hi {name}, 5 #tag"), "rtl");
        expect(formatParts("en", rtl, { name: "Ann" })).toBe(
            "⟦\u200f\u202eĤíí\u202c\u200f Ann, 5 #tag⟧",
        );
    });

    it("keeps what a person copies or types", () => {
        for (const kept of [
            "https://example.org/a",
            "@home",
            "~30m",
            "--json",
            "en.toml",
            "a_b",
        ]) {
            expect(
                textOf(pseudoMessage(parseMessage(kept), "accented")),
                kept,
            ).toBe(`${OPEN}${kept}${CLOSE}`);
        }
    });
});

describe.each(PSEUDO_VARIANTS)("%s over the whole catalog", (variant) => {
    const messages = pseudoMessages(catalog, variant);

    it("has every key, with its arguments and its plural arms", () => {
        expect([...messages.keys()]).toEqual([...source.keys()]);
        for (const [key, message] of messages) {
            const from = source.get(key) ?? [];
            expect(skeleton(message), key).toEqual(skeleton(from));
            expect(argumentsOf(message), key).toEqual(argumentsOf(from));
            expect(pluralProblems(SOURCE_LOCALE, message), key).toEqual([]);
        }
    });

    it("brackets every message once, and leaves no message plain", () => {
        for (const [key, message] of messages) {
            const text = textOf(message);
            expect(text.startsWith(OPEN) && text.endsWith(CLOSE), key).toBe(
                true,
            );
            expect(text.split(OPEN).length, key).toBe(2);
        }
    });

    it("is a table of its own on Apple, keyed by variant", () => {
        const doc = JSON.parse(emitPseudoXcstrings(catalog));
        const real = JSON.parse(emitXcstrings(catalog));
        const key = "apple.about.build";
        expect(doc.strings[`${variant}.${key}`].localizations).toEqual({
            en: {
                stringUnit: {
                    state: "translated",
                    value: textOf(messages.get(key) ?? []),
                },
            },
        });
        expect(Object.keys(doc.strings)).toHaveLength(
            PSEUDO_VARIANTS.length * Object.keys(real.strings).length,
        );
    });
});

it("is half as long again as English at most, and a quarter longer at least", () => {
    let english = 0;
    let pseudo = 0;
    for (const [key, message] of pseudoMessages(catalog, "accented")) {
        english += [...textOf(source.get(key) ?? [])].length;
        pseudo += [...textOf(message)].length;
    }
    expect(pseudo / english).toBeGreaterThan(1.25);
    expect(pseudo / english).toBeLessThan(1.5);
});

describe("where the pseudo-locale is", () => {
    it("is in neither the catalog's locales nor a binding a release ships", () => {
        expect(catalog.locales).toEqual(["en"]);
        for (const emit of [emitTs, emitXcstrings, emitRust]) {
            expect(emit(catalog)).not.toContain(OPEN);
        }
    });

    it("answers through the web's accessor tree", () => {
        const t = createPseudoMessages("rtl");
        expect([t.locale, t.dir]).toEqual(["en-XB", "rtl"]);
        expect(createPseudoMessages("accented").web.app.empty()).toBe(
            "⟦Ñóóţĥííñĝ óóñ ţĥéé ĺííšţ.⟧",
        );
        expect(Object.keys(t.web)).toEqual(Object.keys(createMessages([]).web));
    });

    it("is chosen by name and by no other word", () => {
        expect(pseudoVariant("accented")).toBe("accented");
        expect(pseudoVariant("rtl")).toBe("rtl");
        for (const name of ["en-XA", "", "toString", null, undefined]) {
            expect(pseudoVariant(name)).toBeUndefined();
        }
    });
});
