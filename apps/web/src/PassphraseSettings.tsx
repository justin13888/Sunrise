import { type FormEvent, useId, useRef, useState } from "react";
import { t } from "./i18n";
import { PassphraseField } from "./PassphraseField";
import { issueText, newPassphraseIssue } from "./passphrase";
import type { Protection } from "./vault-root";
import type { OpenVault, PassphraseOutcome } from "./wasm";

type Ask = "set" | "change" | "remove";

/** One line of feedback, numbered so a repeated one is announced again. */
type Notice = { n: number; text: string; alert: boolean };

const doneText: Record<Ask, () => string> = {
    set: t.web.passphrase.setDone,
    change: t.web.passphrase.changeDone,
    remove: t.web.passphrase.removeDone,
};

/**
 * The passphrase section of the settings view: set one, or change or remove
 * the one there is. What a passphrase costs, and what it does not do, is said
 * before one is set.
 */
export function PassphraseSettings({
    vault,
    onProtection,
}: {
    vault: OpenVault;
    onProtection: (protection: Protection) => void;
}) {
    const heading = useRef<HTMLHeadingElement>(null);
    const [busy, setBusy] = useState(false);
    const [notice, setNotice] = useState<Notice | null>(null);
    const id = useId();
    const { passphrase } = vault;
    const text = t.web.passphrase;

    function say(line: string, alert: boolean) {
        setNotice((last) => ({ n: (last?.n ?? 0) + 1, text: line, alert }));
    }

    /** Resolves to whether the form is done with what was typed into it. */
    async function run(
        ask: Ask,
        work: () => Promise<PassphraseOutcome>,
    ): Promise<boolean> {
        if (busy) {
            return false;
        }
        setBusy(true);
        setNotice(null);
        const outcome = await work();
        setBusy(false);
        if (outcome.kind === "wrong") {
            say(t.web.vault.wrongPassphrase(), true);
            return false;
        }
        if (outcome.protection) {
            onProtection(outcome.protection);
        }
        if (outcome.kind === "failed") {
            const { reason } = outcome;
            say(
                ask === "change"
                    ? text.changeFailed({ reason })
                    : text.failed({ reason }),
                true,
            );
            return false;
        }
        say(
            outcome.protection === "incomplete"
                ? t.web.vault.incomplete()
                : doneText[ask](),
            outcome.protection === "incomplete",
        );
        // The form that had the focus may be gone.
        heading.current?.focus();
        return true;
    }

    return (
        <section aria-labelledby={`${id}-heading`}>
            <h3
                id={`${id}-heading`}
                ref={heading}
                tabIndex={-1}
                style={{ outline: "none" }}
            >
                {text.heading()}
            </h3>
            {vault.protection === "none" ? (
                <>
                    <p>{text.stateNone()}</p>
                    <ul>
                        <li>{text.aboutForgotten()}</li>
                        <li>{text.aboutOldKey()}</li>
                        <li>{text.aboutBrowser()}</li>
                        <li>{text.aboutSession()}</li>
                    </ul>
                    <NewPassphraseForm
                        key="set"
                        label={text.set()}
                        busy={busy}
                        onIssue={(issue) => say(issue, true)}
                        onSubmit={(_, next) =>
                            run("set", () => passphrase.set(next))
                        }
                    />
                </>
            ) : (
                <>
                    <p>
                        {vault.protection === "passphrase"
                            ? text.stateSet()
                            : t.web.vault.incomplete()}
                    </p>
                    <h4>{text.change()}</h4>
                    <ul>
                        <li>{text.aboutForgotten()}</li>
                        <li>{text.aboutChange()}</li>
                        <li>{text.aboutBrowser()}</li>
                    </ul>
                    <NewPassphraseForm
                        key="change"
                        label={text.change()}
                        busy={busy}
                        askCurrent
                        onIssue={(issue) => say(issue, true)}
                        onSubmit={(current, next) =>
                            run("change", () =>
                                passphrase.change(current, next),
                            )
                        }
                    />
                    <h4>{text.remove()}</h4>
                    <p>{text.aboutRemove()}</p>
                    <RemoveForm
                        busy={busy}
                        onSubmit={(current) =>
                            run("remove", () => passphrase.remove(current))
                        }
                    />
                </>
            )}
            <output style={{ display: "block" }}>
                {busy ? text.working() : ""}
            </output>
            {notice && (
                <p
                    key={notice.n}
                    role={notice.alert ? "alert" : "status"}
                    style={notice.alert ? { color: "tomato" } : undefined}
                >
                    {notice.text}
                </p>
            )}
        </section>
    );
}

/** Clear what was typed: the fields outlive the form's own work. */
function empty(...fields: (HTMLInputElement | null)[]) {
    for (const field of fields) {
        if (field) {
            field.value = "";
        }
    }
}

function NewPassphraseForm({
    label,
    busy,
    askCurrent = false,
    onIssue,
    onSubmit,
}: {
    label: string;
    busy: boolean;
    askCurrent?: boolean;
    onIssue: (text: string) => void;
    onSubmit: (current: string, next: string) => Promise<boolean>;
}) {
    const current = useRef<HTMLInputElement>(null);
    const next = useRef<HTMLInputElement>(null);
    const repeated = useRef<HTMLInputElement>(null);

    async function submit(event: FormEvent) {
        event.preventDefault();
        const chosen = next.current?.value ?? "";
        const issue = newPassphraseIssue(chosen, repeated.current?.value ?? "");
        if (issue) {
            onIssue(issueText(issue));
            (issue === "mismatch" ? repeated : next).current?.focus();
            return;
        }
        // Read before the await: the form may be gone after it.
        const fields = [current.current, next.current, repeated.current];
        if (await onSubmit(current.current?.value ?? "", chosen)) {
            empty(...fields);
        } else {
            current.current?.focus();
        }
    }

    return (
        <form onSubmit={submit} noValidate>
            {askCurrent && (
                <PassphraseField
                    label={t.web.passphrase.currentField()}
                    inputRef={current}
                />
            )}
            <PassphraseField
                label={t.web.passphrase.newField()}
                inputRef={next}
                fresh
            />
            <PassphraseField
                label={t.web.passphrase.repeatField()}
                inputRef={repeated}
                fresh
            />
            <button type="submit" aria-disabled={busy}>
                {label}
            </button>
        </form>
    );
}

function RemoveForm({
    busy,
    onSubmit,
}: {
    busy: boolean;
    onSubmit: (current: string) => Promise<boolean>;
}) {
    const current = useRef<HTMLInputElement>(null);

    async function submit(event: FormEvent) {
        event.preventDefault();
        const field = current.current;
        if (await onSubmit(field?.value ?? "")) {
            empty(field);
        } else {
            field?.focus();
        }
    }

    return (
        <form onSubmit={submit} noValidate>
            <PassphraseField
                label={t.web.passphrase.currentField()}
                inputRef={current}
            />
            <button type="submit" aria-disabled={busy}>
                {t.web.passphrase.remove()}
            </button>
        </form>
    );
}
