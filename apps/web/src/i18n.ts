/**
 * The web client's messages, for the reader's languages.
 *
 * Negotiated once, at load, from `navigator.languages` against the locales
 * `i18n/*.toml` carries; a language the catalog has not been translated into
 * gets English. Every user-visible string in `src/` comes from here — see
 * `docs/10-cross-cutting/i18n.md` §String catalog.
 */

import { createMessages, type Messages } from "@sunrise/i18n";
import { createPseudoMessages, pseudoVariant } from "@sunrise/i18n/pseudo";

/** What the choice of messages reads from the page. */
export interface LocaleEnv {
    /** `navigator.languages`, which a hardened browser may leave out. */
    readonly languages: readonly string[] | null | undefined;
    /** `location.search`. */
    readonly search: string;
}

/**
 * The messages for the reader's languages.
 *
 * In a development build, `?pseudo=accented` or `?pseudo=rtl` shows the
 * pseudo-locale instead. `import.meta.env.DEV` is `false` in every
 * `vite build`, and the constant is what lets the bundler drop the
 * pseudo-locale's text; `.github/scripts/pseudo-locale-gate.py` reads the
 * built app to see that it did.
 */
export function messagesFor(env: LocaleEnv): Messages {
    if (import.meta.env.DEV) {
        const variant = pseudoVariant(
            new URLSearchParams(env.search).get("pseudo"),
        );
        if (variant !== undefined) {
            return createPseudoMessages(variant);
        }
    }
    return createMessages(env.languages ?? []);
}

export const t = messagesFor({
    languages: globalThis.navigator?.languages,
    search: globalThis.location?.search ?? "",
});

/**
 * Put the negotiated locale on `<html>`: `lang` for screen readers and
 * hyphenation, `dir` so a right-to-left locale mirrors the layout — which it
 * can only do because layout here is written in logical properties
 * (`paddingInline`, not `paddingLeft`). The build writes `<title>` in the
 * source locale; this re-titles the tab in the negotiated one.
 */
export function applyDocumentLocale(root: HTMLElement): void {
    root.lang = t.locale;
    root.dir = t.dir;
    root.ownerDocument.title = t.web.app.title();
}
