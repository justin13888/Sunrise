/**
 * The page, `core.worker.ts`, the `sunrise-core-wasm` bundle and OPFS, run
 * together in a browser (#1257). `src/worker-core.test.ts` and
 * `src/wasm.test.ts` cover each side against fakes; these cover the seam.
 */

import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import type { Task } from "../src/wasm";
import { ROOT_BYTES } from "../src/worker-core";
import {
    captureCoreWorker,
    coreCall,
    missingBundle,
    ROOT_FILE,
    readRootFile,
    readVaultFile,
    workerOutcome,
    writeRootFile,
    writeVaultFile,
} from "./harness";

/**
 * A same-origin document that does not start the core: the bundle's own
 * loader, which is always there when these run.
 */
const NO_CORE = "/wasm/sunrise_core_wasm.js";

/**
 * A vault `Core::open` wrote at commit 702c6178, when `STORAGE_V` was 61, and
 * never rewritten since: every later migration runs over it. Two things were
 * done to it after. Its journal mode was set to `DELETE`, which is what a
 * vault in OPFS has. And its one task was deleted from the projection, and
 * the projection stamped as built by the fold before that build's, so the
 * task is in the op log alone until an open rebuilds the projection.
 *
 * Its root is public on purpose, as `FIXTURE_VAULT_ROOT` in
 * `sunrise-storage` is: there is nothing behind it but the task.
 */
const OLDER_VAULT = {
    file: new URL("./fixtures/vault_storage_v61.db", import.meta.url),
    root: new Array<number>(ROOT_BYTES).fill(0x7e),
    task: { id: "tsk_01M16HNP0031S26MRGQ1PFV9YJ", title: "Water the plants" },
};

const skipReason = missingBundle();
test.skip(skipReason !== null, skipReason ?? "");

test.beforeEach(async ({ page }) => {
    await captureCoreWorker(page);
});

test("opens a vault in OPFS, creates a task, and reads it back after a reload", async ({
    page,
}) => {
    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({ kind: "ready" });
    // A fresh vault: nothing on Today, nothing in the Inbox.
    expect(JSON.parse(await coreCall(page, "today", Date.now()))).toEqual([]);
    expect(JSON.parse(await coreCall(page, "inbox", null))).toEqual([]);

    const root = await readRootFile(page);
    expect(root).toHaveLength(ROOT_BYTES);

    const title = `e2e task ${Date.now()}`;
    const id = await coreCall(page, "createTask", title);
    expect(id).not.toBe("");
    const inbox = JSON.parse(await coreCall(page, "inbox", null)) as Task[];
    expect(inbox).toContainEqual(
        expect.objectContaining({ id, title, state: "todo" }),
    );

    // A new document and a new worker: nothing survives but OPFS.
    await page.reload();
    expect(await workerOutcome(page)).toEqual({ kind: "ready" });
    expect(await readRootFile(page)).toEqual(root);
    const reread = JSON.parse(await coreCall(page, "inbox", null)) as Task[];
    expect(reread).toContainEqual(
        expect.objectContaining({ id, title, state: "todo" }),
    );
    // And not by way of the stub, which would have kept it here.
    expect(
        await page.evaluate(() =>
            localStorage.getItem("sunrise-web-stub-tasks-v1"),
        ),
    ).toBeNull();
});

/**
 * What the docs say of the web vault (ADR-0055's amendment), both halves: the
 * database is encrypted, and the vault root stored beside it is all it takes
 * to open it. This is not a claim that the vault is safe at rest. It is not:
 * whoever can read the one file can read the other.
 */
test("encrypts the vault file, under the key it stores unprotected beside it", async ({
    page,
}) => {
    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({ kind: "ready" });
    const title = `e2e secret ${Date.now()}`;
    await coreCall(page, "createTask", title);

    // `NO_CORE` ends the worker, which releases the pool.
    await page.goto(NO_CORE);
    const vault = await readVaultFile(page);
    expect(vault.length).toBeGreaterThan(0);
    // What every plaintext SQLite file starts with, and the task's own text.
    expect(vault.subarray(0, 15).toString("latin1")).not.toBe(
        "SQLite format 3",
    );
    // As a boolean, so a failure does not print the whole file.
    expect(vault.includes(title), "the task's title is in the file").toBe(
        false,
    );

    // The stored bytes are the key itself: other ones do not open the vault,
    const root = await readRootFile(page);
    expect(root).toHaveLength(ROOT_BYTES);
    await writeRootFile(page, new Array<number>(ROOT_BYTES).fill(0x7e));
    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({
        kind: "failed",
        reason: expect.stringContaining("not a database"),
    });

    // and putting them back is enough to read it again.
    await page.goto(NO_CORE);
    await writeRootFile(page, root ?? []);
    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({ kind: "ready" });
    const inbox = JSON.parse(await coreCall(page, "inbox", null)) as Task[];
    expect(inbox).toContainEqual(expect.objectContaining({ title }));
});

test("migrates an older vault and rebuilds its projection when it opens it", async ({
    page,
}) => {
    // A first open makes the pool, for the older vault to take a slot in.
    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({ kind: "ready" });
    await page.goto(NO_CORE);
    await writeRootFile(page, OLDER_VAULT.root);
    await writeVaultFile(page, readFileSync(OLDER_VAULT.file));

    await page.goto("/");
    expect(await workerOutcome(page)).toEqual({ kind: "ready" });
    const inbox = JSON.parse(await coreCall(page, "inbox", null)) as Task[];
    expect(inbox).toEqual([expect.objectContaining(OLDER_VAULT.task)]);
});

test("refuses a vault-root file of the wrong length and leaves it in place", async ({
    page,
}) => {
    await page.goto(NO_CORE);
    await writeRootFile(page, [1, 2, 3, 4, 5]);

    const warnings: string[] = [];
    page.on("console", (msg) => {
        if (msg.type() === "warning") {
            warnings.push(msg.text());
        }
    });
    await page.goto("/");
    const reason = `${ROOT_FILE} is 5 bytes, expected ${ROOT_BYTES}`;
    expect(await workerOutcome(page)).toEqual({
        kind: "failed",
        reason: `Error: ${reason}`,
    });
    // The page falls back to the stub and still renders.
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await expect
        .poll(() => warnings)
        .toContainEqual(expect.stringContaining(reason));
    // Refused, not replaced: a new root would not open the old vault.
    expect(await readRootFile(page)).toEqual([1, 2, 3, 4, 5]);
});
