/** What a new passphrase must be. The rest is `vault-root.ts`'s. */

import { t } from "./i18n";

/**
 * Whoever has the browser profile can try passphrases for as long as they
 * like, with nothing to slow them but the 64 MiB each try takes. A length is
 * a floor and no judge of a good one, which is what the hint beside it is for.
 */
export const MIN_PASSPHRASE = 12;

export type NewPassphraseIssue = "too-short" | "mismatch";

/** Why `passphrase` cannot be used, or `null`. Counted as it is stored: NFC. */
export function newPassphraseIssue(
    passphrase: string,
    repeated: string,
): NewPassphraseIssue | null {
    const typed = passphrase.normalize("NFC");
    if ([...typed].length < MIN_PASSPHRASE) {
        return "too-short";
    }
    return typed === repeated.normalize("NFC") ? null : "mismatch";
}

export function issueText(issue: NewPassphraseIssue): string {
    return issue === "too-short"
        ? t.web.passphrase.tooShort({ min: MIN_PASSPHRASE })
        : t.web.passphrase.mismatch();
}
