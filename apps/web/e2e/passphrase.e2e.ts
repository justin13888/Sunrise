/**
 * A web vault with a passphrase (ADR-0087), driven through the page: what is
 * left in the browser's storage, what the page shows while it is locked, and
 * that no failure puts the unprotected stub in its place.
 */

import { expect, type Page, test } from "@playwright/test";
import { WRAPPED_FILE } from "../src/vault-root";
import type { Task } from "../src/wasm";
import {
    captureCoreWorker,
    coreCall,
    dumpStorage,
    missingBundle,
    NO_CORE,
    ROOT_FILE,
    readRootFile,
    storedPlaces,
    workerOutcome,
    writeRootFile,
} from "./harness";

const FIRST = "vermilion otter spanning 4 bridges";
const SECOND = "nine quiet lanterns, crème brûlée";
const STUB_KEY = "sunrise-web-stub-tasks-v1";

const skipReason = missingBundle();
test.skip(skipReason !== null, skipReason ?? "");

test.beforeEach(async ({ page }) => {
    await captureCoreWorker(page);
});

const unlockField = (page: Page) =>
    page.getByLabel("Passphrase", { exact: true });

/** Open the app to a vault with no passphrase, and give it a task. */
async function freshVault(page: Page, title: string): Promise<Buffer> {
    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({
        kind: "ready",
        protection: "none",
    });
    await coreCall(page, "createTask", title);
    return Buffer.from((await readRootFile(page)) ?? []);
}

/** Set `FIRST` the way a user does, from the notice above the list. */
async function setPassphrase(page: Page): Promise<void> {
    await fillNewPassphrase(page);
    await expect(page.getByText("Passphrase set.")).toBeVisible();
}

async function fillNewPassphrase(page: Page): Promise<void> {
    await expect(
        page.getByText("does not protect the tasks it stores on this device"),
    ).toBeVisible();
    await page.getByRole("button", { name: "Set a passphrase" }).click();
    // The button is gone, and must not take the focus with it.
    await expect(
        page.getByRole("heading", { name: "Settings", level: 1 }),
    ).toBeFocused();
    await page.getByLabel("New passphrase", { exact: true }).fill(FIRST);
    await page.getByLabel("New passphrase again").fill(FIRST);
    await page.getByRole("button", { name: "Set passphrase" }).click();
}

/** Load the app afresh and expect it to ask for the passphrase. */
async function locked(page: Page): Promise<void> {
    await page.goto(NO_CORE);
    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({ kind: "locked" });
    await expect(unlockField(page)).toBeFocused();
}

/** Type `passphrase` and press Enter. */
async function unlock(page: Page, passphrase: string): Promise<void> {
    await unlockField(page).fill(passphrase);
    await unlockField(page).press("Enter");
}

async function inboxTitles(page: Page): Promise<string[]> {
    const rows = JSON.parse(await coreCall(page, "inbox", null)) as Task[];
    return rows.map((task) => task.title);
}

test("leaves nothing in storage that opens the vault without the passphrase", async ({
    page,
}) => {
    const title = `e2e protected ${Date.now()}`;
    const root = await freshVault(page, title);
    await page.goto(NO_CORE);
    // Before: the root is there to be found, by this same search.
    expect(storedPlaces(await dumpStorage(page), root)).toEqual([
        "opfs:/sunrise-vault-root",
    ]);

    await page.goto("/");
    await setPassphrase(page);
    expect(page.url()).not.toContain("?");
    await page.goto(NO_CORE);
    const dump = await dumpStorage(page);
    expect(dump.map(({ where }) => where)).toContain(
        "opfs:/sunrise-vault-root-wrapped",
    );
    expect(storedPlaces(dump, root)).toEqual([]);
    expect(storedPlaces(dump, Buffer.from(FIRST))).toEqual([]);
    expect(storedPlaces(dump, Buffer.from(title))).toEqual([]);

    // Locked: the page asks, and shows neither the list nor the tasks.
    await locked(page);
    await expect(page.getByRole("list")).toHaveCount(0);

    // And opening it writes neither back.
    await unlock(page, FIRST);
    await expect(page.getByRole("list")).toBeVisible();
    expect(await inboxTitles(page)).toContain(title);
    await page.goto(NO_CORE);
    const after = await dumpStorage(page);
    expect(storedPlaces(after, root)).toEqual([]);
    expect(storedPlaces(after, Buffer.from(FIRST))).toEqual([]);
});

test("refuses a wrong passphrase, says so, and lets it be typed again", async ({
    page,
}) => {
    await freshVault(page, "e2e wrong passphrase");
    await setPassphrase(page);
    await locked(page);

    for (const wrong of ["not this one at all", FIRST.toUpperCase()]) {
        await unlock(page, wrong);
        await expect(page.getByRole("alert")).toHaveText(
            "That passphrase does not open this vault.",
        );
        await expect(unlockField(page)).toBeFocused();
        await expect(unlockField(page)).toHaveAttribute("aria-invalid", "true");
        await expect(unlockField(page)).toHaveValue(wrong);
    }

    const started = Date.now();
    await unlock(page, FIRST);
    await expect(page.getByRole("list")).toBeVisible();
    const took = `${Date.now() - started} ms`;
    test.info().annotations.push({ type: "one unlock", description: took });
    console.log(`one unlock took ${took}`);
    await expect(page.getByRole("alert")).toHaveCount(0);
    expect(
        await page.evaluate((key) => localStorage.getItem(key), STUB_KEY),
    ).toBeNull();
});

test("changes the passphrase, then removes it", async ({ page }) => {
    const title = "e2e change and remove";
    const root = await freshVault(page, title);
    await setPassphrase(page);

    const change = page.getByRole("button", { name: "Change passphrase" });
    const current = page.getByLabel("Current passphrase");
    await expect(
        page.getByText("The key itself does not change"),
    ).toBeVisible();
    await current.first().fill("not this one at all");
    await page.getByLabel("New passphrase", { exact: true }).fill(SECOND);
    await page.getByLabel("New passphrase again").fill(SECOND);
    await change.click();
    await expect(page.getByRole("alert")).toHaveText(
        "That passphrase does not open this vault.",
    );
    await current.first().fill(FIRST);
    await change.click();
    await expect(page.getByText("Passphrase changed.")).toBeVisible();

    await locked(page);
    await unlock(page, FIRST);
    await expect(page.getByRole("alert")).toBeVisible();
    // Typed with its accents apart, as some keyboards send them.
    await unlock(page, SECOND.normalize("NFD"));
    await expect(page.getByRole("list")).toBeVisible();
    expect(await inboxTitles(page)).toContain(title);

    await page.getByRole("button", { name: "Settings" }).click();
    await current.last().fill(SECOND);
    await page.getByRole("button", { name: "Remove passphrase" }).click();
    await expect(page.getByText("Passphrase removed.")).toBeVisible();

    await page.goto(NO_CORE);
    expect(storedPlaces(await dumpStorage(page), root)).toEqual([
        "opfs:/sunrise-vault-root",
    ]);
    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({
        kind: "ready",
        protection: "none",
    });
    expect(await inboxTitles(page)).toContain(title);
});

test("never shows the stub in place of a protected vault", async ({ page }) => {
    await freshVault(page, "e2e no stub");
    await setPassphrase(page);

    const noStub = async () => {
        await expect(
            page.getByRole("heading", { name: "Sunrise cannot open" }),
        ).toBeVisible();
        await expect(
            page.getByText("Reload the page to try again"),
        ).toBeVisible();
        await expect(page.getByRole("list")).toHaveCount(0);
        expect(
            await page.evaluate((key) => localStorage.getItem(key), STUB_KEY),
        ).toBeNull();
    };

    // A deploy without the bundle.
    await page.goto(NO_CORE);
    const loader = `**${NO_CORE}`;
    await page.context().route(loader, (route) => route.abort());
    await page.goto("/");
    expect((await workerOutcome(page)).kind).toBe("failed");
    await noStub();
    await page.context().unroute(loader);

    // A wrapped root cut short, with nothing else to open the vault.
    await page.goto(NO_CORE);
    await writeRootFile(page, [0x53, 0x52, 10], "sunrise-vault-root-wrapped");
    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({
        kind: "failed",
        reason: expect.stringContaining("damaged"),
    });
    await noStub();
    // Refused, not replaced.
    await page.goto(NO_CORE);
    expect(await readRootFile(page)).toBeNull();
});

test("makes a second tab wait, and then asks it for the passphrase", async ({
    context,
    page,
}) => {
    await freshVault(page, "e2e two tabs");
    // Opened while there is no passphrase: what it read then would be stale.
    const second = await context.newPage();
    await captureCoreWorker(second);
    await second.goto("/");
    await setPassphrase(page);
    expect(await second.evaluate(() => window.__sunriseE2E?.lifecycle)).toEqual(
        [],
    );

    await page.close();
    expect(await workerOutcome(second)).toEqual({ kind: "locked" });
    await unlock(second, FIRST);
    await expect(second.getByRole("list")).toBeVisible();
    expect(await inboxTitles(second)).toContain("e2e two tabs");
});

test("says so in both views while the unprotected key is still there", async ({
    page,
}) => {
    await freshVault(page, "e2e incomplete");
    // An open writer locks the raw root, so the browser refuses to delete it.
    await page.evaluate(async (name) => {
        const dir = await navigator.storage.getDirectory();
        const handle = await dir.getFileHandle(name);
        Object.assign(window, { held: await handle.createWritable() });
    }, ROOT_FILE);
    const warning = page.getByText("so the passphrase does not protect it yet");

    await fillNewPassphrase(page);
    // The state of the section, and what the button did.
    await expect(warning).toHaveCount(2);
    await expect(page.getByRole("alert")).toContainText("does not protect it");
    await expect(page.getByText("Passphrase set.")).toHaveCount(0);

    await page.getByRole("button", { name: "Done" }).click();
    await expect(page.getByRole("list")).toBeVisible();
    await expect(page.getByRole("alert")).toContainText("does not protect it");

    // The next unlock deletes it, and then neither view warns.
    await locked(page);
    await unlock(page, FIRST);
    await expect(page.getByRole("list")).toBeVisible();
    await expect(warning).toHaveCount(0);
    await page.getByRole("button", { name: "Settings" }).click();
    await expect(
        page.getByText("opens only with its passphrase"),
    ).toBeVisible();
    await expect(warning).toHaveCount(0);
});

test("says that the key is missing, and starts no new vault", async ({
    page,
}) => {
    await freshVault(page, "e2e lost key");
    await setPassphrase(page);
    await page.goto(NO_CORE);
    await page.evaluate(async (name) => {
        const dir = await navigator.storage.getDirectory();
        await dir.removeEntry(name);
    }, WRAPPED_FILE);

    // Twice: the first look must not leave a key for the second to find.
    for (let i = 0; i < 2; i++) {
        await page.goto("/");
        expect(await workerOutcome(page)).toEqual({
            kind: "failed",
            reason: expect.stringContaining("the vault's key is missing"),
        });
        await expect(page.getByRole("alert")).toContainText(
            "The key to the vault on this device is missing or damaged",
        );
        await expect(page.getByRole("list")).toHaveCount(0);
        await page.goto(NO_CORE);
        expect(await readRootFile(page)).toBeNull();
    }
});

test("says what helps where the browser refuses storage", async ({ page }) => {
    await page.addInitScript(() => {
        navigator.storage.getDirectory = () =>
            Promise.reject(new DOMException("no storage", "SecurityError"));
    });
    // The worker has its own `navigator`; without the bundle it fails too.
    await page.context().route(`**${NO_CORE}`, (route) => route.abort());
    await page.goto("/");
    await expect(page.getByRole("alert")).toContainText("private window");
    await expect(page.getByRole("alert")).toContainText("allow");
    await expect(page.getByText("Reload the page to try again")).toHaveCount(0);
    await expect(page.getByRole("list")).toHaveCount(0);
});
