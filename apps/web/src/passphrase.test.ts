import { describe, expect, it } from "vitest";
import { issueText, MIN_PASSPHRASE, newPassphraseIssue } from "./passphrase";

describe("newPassphraseIssue", () => {
    it("wants enough characters, typed the same twice", () => {
        const long = "x".repeat(MIN_PASSPHRASE);
        expect(newPassphraseIssue(long, long)).toBeNull();
        expect(newPassphraseIssue(long.slice(1), long.slice(1))).toBe(
            "too-short",
        );
        expect(newPassphraseIssue(long, `${long}x`)).toBe("mismatch");
        expect(newPassphraseIssue("", "")).toBe("too-short");
    });

    it("counts and compares characters as they are stored", () => {
        // An accent typed on its own adds no length, and is the same letter.
        const precomposed = "\u00e9".repeat(MIN_PASSPHRASE);
        const combining = "e\u0301".repeat(MIN_PASSPHRASE);
        expect(newPassphraseIssue(combining, precomposed)).toBeNull();
        expect(newPassphraseIssue("e\u0301".repeat(6), "")).toBe("too-short");
        // Two UTF-16 units, one character.
        expect(newPassphraseIssue("\u{1f305}".repeat(6), "")).toBe("too-short");
    });

    it("says what to do about each", () => {
        expect(issueText("too-short")).toContain(String(MIN_PASSPHRASE));
        expect(issueText("mismatch")).not.toBe("");
    });
});
