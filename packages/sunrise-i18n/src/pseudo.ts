/**
 * The pseudo-locale: every English message rewritten so that a person can
 * still read it and a layout or a hard-coded string cannot hide.
 *
 * - **Accented.** Each letter keeps its shape and gains a mark, so text that
 *   shows up plain on screen never came from the catalog.
 * - **Lengthened.** Each vowel is doubled, which makes a message about a third
 *   longer, the room `docs/10-cross-cutting/i18n.md` asks for German.
 * - **Bracketed.** `⟦…⟧` is around each whole message: a missing bracket is a
 *   cut-off one, and two pairs on one line are a sentence joined from pieces.
 *
 * The right-to-left variant is the same text with every word overridden to run
 * from the right, which is how it looks without anyone translating it.
 *
 * Only literal text changes. Arguments, `#`, and which plural arms there are
 * stay as English has them, so the variants format by English rules. Neither
 * is a locale of the catalog: `i18n/` does not hold them, no client negotiates
 * its way to one, and no release build carries them
 * (`.github/scripts/pseudo-locale-gate.py`).
 */

import { type Catalog, SOURCE_LOCALE } from "./catalog";
import type { Message, Part } from "./message";

/** The variants, by the name every client's switch takes. */
export const PSEUDO_VARIANTS = ["accented", "rtl"] as const;

/** One variant. */
export type PseudoVariant = (typeof PSEUDO_VARIANTS)[number];

/** What opens and closes every pseudo-localized message, and nothing else. */
export const OPEN = "⟦";
export const CLOSE = "⟧";

const FROM = "aAbBcCdDeEfFgGhHiIjJkKlLmMnNoOpPqQrRsStTuUvVwWxXyYzZ";
const TO = [..."áÁƀƁçÇđĐéÉƒƑĝĜĥĤíÍĵĴķĶĺĹɱṀñÑóÓþÞɋɊŕŔšŠţŢúÚṽṼŵŴẋẊýÝžŽ"];
const ACCENTED = new Map([...FROM].map((c, i) => [c, TO[i] ?? c]));

/**
 * A token a person must be able to copy or type, which keeps its spelling: an
 * address, a path, a `#stream` tag, a flag, an identifier, a file name.
 */
const VERBATIM = /[#@^~\\/<>=_|]|--|\p{L}[.:]\p{L}/u;

const RLM = "\u200f";
const RLO = "\u202e";
const PDF = "\u202c";

function word(token: string, variant: PseudoVariant): string {
    const verbatim = VERBATIM.test(token);
    let out = "";
    for (const c of token) {
        const accented = verbatim ? c : (ACCENTED.get(c) ?? c);
        out +=
            !verbatim && /[aeiou]/i.test(c)
                ? accented + accented.toLowerCase()
                : accented;
    }
    return variant === "rtl" && !verbatim && /\p{L}/u.test(token)
        ? `${RLM}${RLO}${out}${PDF}${RLM}`
        : out;
}

function text(value: string, variant: PseudoVariant): string {
    return value.replace(/\S+/g, (token) => word(token, variant));
}

function parts(from: readonly Part[], variant: PseudoVariant): Part[] {
    return from.map((part): Part => {
        switch (part.kind) {
            case "text":
                return { kind: "text", value: text(part.value, variant) };
            case "plural":
                return {
                    ...part,
                    arms: part.arms.map((arm) => ({
                        key: arm.key,
                        parts: parts(arm.parts, variant),
                    })),
                };
            default:
                return part;
        }
    });
}

/** `message` in `variant`, whole and in brackets. */
export function pseudoMessage(
    message: Message,
    variant: PseudoVariant,
): Message {
    const out: Part[] = [];
    for (const part of [
        { kind: "text", value: OPEN } as const,
        ...parts(message, variant),
        { kind: "text", value: CLOSE } as const,
    ]) {
        const last = out.at(-1);
        if (part.kind === "text" && last?.kind === "text") {
            out[out.length - 1] = {
                kind: "text",
                value: last.value + part.value,
            };
        } else {
            out.push(part);
        }
    }
    return out;
}

/** Every source message in `variant`, by key. */
export function pseudoMessages(
    catalog: Catalog,
    variant: PseudoVariant,
): Map<string, Message> {
    const source = catalog.messages.get(SOURCE_LOCALE) ?? new Map();
    return new Map(
        [...source].map(([key, message]): [string, Message] => [
            key,
            pseudoMessage(message, variant),
        ]),
    );
}
