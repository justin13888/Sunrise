import { afterEach, describe, expect, it, vi } from "vitest";
import { applyDocumentLocale, messagesFor, t } from "./i18n";

describe("the web client's locale", () => {
    it("falls back to the source catalog outside a browser", () => {
        expect(t.locale).toBe("en");
        expect(t.web.app.empty()).toBe("Nothing on the list.");
    });

    it("writes lang, dir and the tab title onto <html>", () => {
        const doc = { title: "" };
        const root = { lang: "", dir: "", ownerDocument: doc };
        applyDocumentLocale(root as unknown as HTMLElement);
        expect(root).toMatchObject({ lang: "en", dir: "ltr" });
        expect(doc.title).toBe(t.web.app.title());
    });
});

describe("messagesFor", () => {
    afterEach(() => {
        vi.unstubAllEnvs();
    });

    it.each([
        ["an exact match", ["en"]],
        ["a language without its region", ["en-NZ"]],
        ["an unknown language", ["zz-ZZ", "tlh"]],
        ["an empty setting", []],
        ["a setting that is not a language", ["", "@@", "not a language"]],
        ["no setting at all", undefined],
        ["a null setting", null],
        ["the pseudo-locale's own tags", ["en-XA", "en-XB", "ar-XB"]],
        ["a right-to-left language nobody translated", ["ar-EG"]],
    ])("gives English for %s", (_, languages) => {
        const messages = messagesFor({ languages, search: "" });
        expect([messages.locale, messages.dir]).toEqual(["en", "ltr"]);
        expect(messages.web.app.empty()).toBe("Nothing on the list.");
    });

    it("shows the pseudo-locale a development build asks for", () => {
        const accented = messagesFor({
            languages: ["en"],
            search: "?pseudo=accented",
        });
        expect(accented.dir).toBe("ltr");
        expect(accented.web.app.empty()).toMatch(/^⟦Ñ.*⟧$/);
        const rtl = messagesFor({ languages: ["en"], search: "?pseudo=rtl" });
        expect(rtl.dir).toBe("rtl");
        expect(
            messagesFor({ languages: ["en"], search: "?pseudo=other" }).locale,
        ).toBe("en");
    });

    it("has no pseudo-locale outside a development build", () => {
        vi.stubEnv("DEV", false);
        const messages = messagesFor({
            languages: ["en"],
            search: "?pseudo=accented",
        });
        expect(messages.web.app.empty()).toBe("Nothing on the list.");
    });
});
