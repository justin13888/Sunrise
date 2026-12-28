import { type Ref, useId } from "react";

/**
 * One labelled passphrase field. Uncontrolled, so React keeps no copy of what
 * is typed, and nameless, so a form that is submitted by the browser itself
 * has nothing to put in an address.
 */
export function PassphraseField({
    label,
    inputRef,
    fresh = false,
    describedBy,
    invalid = false,
}: {
    label: string;
    inputRef: Ref<HTMLInputElement>;
    /** A new passphrase, and not one the browser may fill in. */
    fresh?: boolean;
    describedBy?: string;
    invalid?: boolean;
}) {
    const id = useId();
    return (
        <div style={{ marginBlock: 8 }}>
            <label htmlFor={id} style={{ display: "block" }}>
                {label}
            </label>
            <input
                id={id}
                ref={inputRef}
                type="password"
                autoComplete={fresh ? "new-password" : "current-password"}
                autoCapitalize="none"
                spellCheck={false}
                aria-describedby={describedBy}
                aria-invalid={invalid ? true : undefined}
                style={{ inlineSize: "100%", boxSizing: "border-box" }}
            />
        </div>
    );
}
