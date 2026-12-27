import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import { t } from "./i18n";
import { PassphraseField } from "./PassphraseField";
import type { LockedVault, OpenVault } from "./wasm";

/**
 * What a locked vault shows instead of its tasks: one field, focused, that
 * Enter submits. A refused passphrase stays in the field, selected, to be
 * corrected or typed over.
 */
export function UnlockScreen({
    vault,
    onOpen,
}: {
    vault: LockedVault;
    onOpen: (vault: OpenVault) => void;
}) {
    const field = useRef<HTMLInputElement>(null);
    const [busy, setBusy] = useState(false);
    // Numbered, so a second identical refusal is a new alert and is announced.
    const [error, setError] = useState<{ n: number; text: string } | null>(
        null,
    );
    const errorId = useId();
    const headingId = useId();

    useEffect(() => field.current?.focus(), []);

    async function onSubmit(event: FormEvent) {
        event.preventDefault();
        const input = field.current;
        if (busy || !input || input.value === "") {
            input?.focus();
            return;
        }
        setBusy(true);
        setError(null);
        const outcome = await vault.unlock(input.value);
        setBusy(false);
        if (outcome.kind === "open") {
            input.value = "";
            onOpen(outcome);
            return;
        }
        const text =
            outcome.kind === "wrong"
                ? t.web.vault.wrongPassphrase()
                : t.web.vault.unlockFailed({ reason: outcome.reason });
        setError((last) => ({ n: (last?.n ?? 0) + 1, text }));
        input.focus();
        input.select();
    }

    return (
        <section aria-labelledby={headingId}>
            <h2 id={headingId}>{t.web.vault.lockedHeading()}</h2>
            <form onSubmit={onSubmit} noValidate>
                <PassphraseField
                    label={t.web.vault.passphraseField()}
                    inputRef={field}
                    describedBy={error ? errorId : undefined}
                    invalid={error !== null}
                />
                <button type="submit" aria-disabled={busy}>
                    {t.web.vault.unlock()}
                </button>
            </form>
            <output style={{ display: "block" }}>
                {busy ? t.web.vault.unlocking() : ""}
            </output>
            {error && (
                <p
                    key={error.n}
                    id={errorId}
                    role="alert"
                    style={{ color: "tomato" }}
                >
                    {error.text}
                </p>
            )}
            <p style={{ opacity: 0.75 }}>{t.web.vault.noReset()}</p>
        </section>
    );
}
