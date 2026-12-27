/**
 * What the browser specs share: whether the wasm bundle was built, and a
 * handle on the page's own core worker.
 *
 * The app has no capture UI yet, and its one list is Today, which a task with
 * no plan or deadline never reaches. So the specs do not drive the UI to
 * create a task. They wrap `Worker` before the page's scripts run, keep the
 * worker `src/wasm.ts` starts, and speak the worker's own protocol
 * (`CoreRequest` in, `WorkerMessage` out) to it. Everything under test is
 * still the shipped code: the page starts the worker, the worker loads the
 * bundle and opens the vault in OPFS, and the specs' calls queue behind the
 * page's own.
 */

import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import type { JSHandle, Page } from "@playwright/test";
import { ROOT_FILE } from "../src/vault-root";
import type { CoreCallName, CoreRequest, WorkerMessage } from "../src/wasm";

export { ROOT_FILE };

/** `mise run web-wasm` writes it; `vite build` copies it into `dist/`. */
const BUNDLE = fileURLToPath(
    new URL("../public/wasm/sunrise_core_wasm_bg.wasm", import.meta.url),
);

/** Why a spec is skipped, or `null` when the bundle is there to test. */
export function missingBundle(): string | null {
    return existsSync(BUNDLE)
        ? null
        : `no web core bundle at ${BUNDLE}; run \`mise run web-wasm\` (or \`mise run web-e2e\`, which builds it first)`;
}

/** The page-side record the init script keeps. */
interface Harness {
    workers: Worker[];
    /** What the page's worker posted that answers no request. */
    lifecycle: WorkerMessage[];
    nextId: number;
}

declare global {
    interface Window {
        __sunriseE2E?: Harness;
    }
}

/**
 * Wrap `Worker` on every document the page loads, before the app's scripts,
 * and record what the worker says about opening the vault.
 */
export async function captureCoreWorker(page: Page): Promise<void> {
    await page.addInitScript(() => {
        const harness: Harness = { workers: [], lifecycle: [], nextId: 0 };
        window.__sunriseE2E = harness;
        const Native = window.Worker;
        window.Worker = class extends Native {
            constructor(url: string | URL, options?: WorkerOptions) {
                super(url, options);
                harness.workers.push(this);
                this.addEventListener(
                    "message",
                    (event: MessageEvent<WorkerMessage>) => {
                        if (!("id" in event.data)) {
                            harness.lifecycle.push(event.data);
                        }
                    },
                );
            }
        };
    });
}

/**
 * The first thing the page's worker said: `ready`, `locked`, or `failed` and
 * why.
 */
export async function workerOutcome(page: Page): Promise<WorkerMessage> {
    const handle = await page.waitForFunction(
        () => window.__sunriseE2E?.lifecycle[0],
    );
    return (await handle.jsonValue()) as WorkerMessage;
}

/**
 * One core call on the page's worker: resolves to what it answers, rejects
 * with the core's error. Ids start far above the page's own counter, which
 * counts from 0, so a reply is never taken for the other's.
 */
export function coreCall(
    page: Page,
    call: CoreCallName,
    arg: CoreRequest["arg"],
): Promise<string> {
    return page.evaluate(
        ([call, arg]) =>
            new Promise<string>((resolve, reject) => {
                const harness = window.__sunriseE2E;
                const worker = harness?.workers[0];
                if (!harness || !worker) {
                    reject(new Error("the page started no worker"));
                    return;
                }
                const id = 1_000_000 + harness.nextId++;
                const onMessage = (event: MessageEvent<WorkerMessage>) => {
                    const msg = event.data;
                    if (msg.kind !== "reply" || msg.id !== id) {
                        return;
                    }
                    worker.removeEventListener("message", onMessage);
                    if (msg.ok) {
                        resolve(msg.json);
                    } else {
                        reject(new Error(msg.error));
                    }
                };
                worker.addEventListener("message", onMessage);
                worker.postMessage({ id, call, arg } satisfies CoreRequest);
            }),
        [call, arg] as const,
    );
}

/**
 * A same-origin document that does not start the core: the bundle's own
 * loader, which is always there when these run. Going to it ends the worker,
 * which lets go of its files in OPFS.
 */
export const NO_CORE = "/wasm/sunrise_core_wasm.js";

/** The vault-root file's bytes in this origin's OPFS, or `null` if absent. */
export function readRootFile(page: Page): Promise<number[] | null> {
    return page.evaluate(async (name) => {
        const dir = await navigator.storage.getDirectory();
        try {
            const handle = await dir.getFileHandle(name);
            const file = await handle.getFile();
            return [...new Uint8Array(await file.arrayBuffer())];
        } catch {
            return null;
        }
    }, ROOT_FILE);
}

/** Replace a vault-root file in this origin's OPFS with `bytes`. */
export function writeRootFile(
    page: Page,
    bytes: number[],
    file = ROOT_FILE,
): Promise<void> {
    return page.evaluate(
        async ([name, bytes]) => {
            const dir = await navigator.storage.getDirectory();
            const handle = await dir.getFileHandle(name, { create: true });
            const writable = await handle.createWritable();
            await writable.write(new Uint8Array(bytes));
            await writable.close();
        },
        [file, bytes] as const,
    );
}

/**
 * Where the vault is: the file the pool VFS names `/sunrise/vault.db`
 * (`VAULT_DIR` in `core.worker.ts`), in the pool's directory
 * (`POOL_DIRECTORY` in `sunrise-core-wasm`). The pool keeps each SQLite file
 * in a slot of its own under a random name: a 4096-byte header that starts
 * with the SQLite name, NUL-terminated, then the file's bytes.
 */
const VAULT_SLOT = {
    path: [".sunrise-sahpool", ".opaque"],
    name: "/sunrise/vault.db",
    header: 4096,
};

/**
 * The pool slot holding the vault. There must be a vault already, and the
 * page must not be running the core, whose worker holds every slot: go to
 * another document first.
 */
function vaultSlot(page: Page): Promise<JSHandle<FileSystemFileHandle>> {
    return page.evaluateHandle(async (slot) => {
        let dir = await navigator.storage.getDirectory();
        for (const part of slot.path) {
            dir = await dir.getDirectoryHandle(part);
        }
        for await (const handle of dir.values()) {
            if (!(handle instanceof FileSystemFileHandle)) {
                continue;
            }
            const head = (await handle.getFile()).slice(0, slot.header);
            if ((await head.text()).split("\0")[0] === slot.name) {
                return handle;
            }
        }
        throw new Error(`no ${slot.name} in the pool`);
    }, VAULT_SLOT);
}

/** The vault's SQLite file as OPFS stores it, on `vaultSlot`'s terms. */
export async function readVaultFile(page: Page): Promise<Buffer> {
    const slot = await vaultSlot(page);
    const url = await slot.evaluate(async (handle, header) => {
        const file = await handle.getFile();
        const reader = new FileReader();
        return new Promise<string>((resolve, reject) => {
            reader.onload = () => resolve(String(reader.result));
            reader.onerror = () => reject(reader.error);
            reader.readAsDataURL(file.slice(header));
        });
    }, VAULT_SLOT.header);
    return Buffer.from(url.slice(url.indexOf(",") + 1), "base64");
}

/** Replace the vault's SQLite file with `bytes`, on `vaultSlot`'s terms. */
export async function writeVaultFile(page: Page, bytes: Buffer): Promise<void> {
    const slot = await vaultSlot(page);
    await slot.evaluate(
        async (handle, [header, base64]) => {
            const head = (await handle.getFile()).slice(0, header);
            const data = await fetch(
                `data:application/octet-stream;base64,${base64}`,
            );
            const file = new Blob([head, await data.blob()]);
            const writable = await handle.createWritable();
            await writable.write(file);
            await writable.close();
        },
        [VAULT_SLOT.header, bytes.toString("base64")] as const,
    );
}

/** One thing this origin stores, and its bytes. */
export interface Stored {
    where: string;
    bytes: Buffer;
}

/**
 * Everything in this origin's OPFS, IndexedDB, `localStorage` and
 * `sessionStorage`: every file whole, every pool slot included, and every key
 * and value. On `vaultSlot`'s terms.
 */
export async function dumpStorage(page: Page): Promise<Stored[]> {
    const dump = await page.evaluate(async () => {
        const out: { where: string; base64: string }[] = [];
        const base64 = (blob: Blob) =>
            new Promise<string>((resolve, reject) => {
                const reader = new FileReader();
                reader.onload = () => {
                    const url = String(reader.result);
                    resolve(url.slice(url.indexOf(",") + 1));
                };
                reader.onerror = () => reject(reader.error);
                reader.readAsDataURL(blob);
            });
        const add = async (where: string, blob: Blob) => {
            out.push({ where, base64: await base64(blob) });
        };

        const walk = async (dir: FileSystemDirectoryHandle, path: string) => {
            for await (const [name, handle] of dir.entries()) {
                if (handle instanceof FileSystemDirectoryHandle) {
                    await walk(handle, `${path}/${name}`);
                } else {
                    const file = await (
                        handle as FileSystemFileHandle
                    ).getFile();
                    await add(`${path}/${name}`, file);
                }
            }
        };
        await walk(await navigator.storage.getDirectory(), "opfs:");

        for (const [name, storage] of [
            ["localStorage", localStorage],
            ["sessionStorage", sessionStorage],
        ] as const) {
            await add(name, new Blob([JSON.stringify(storage)]));
        }

        const done = <T>(request: IDBRequest<T>) =>
            new Promise<T>((resolve, reject) => {
                request.onsuccess = () => resolve(request.result);
                request.onerror = () => reject(request.error);
            });
        // Bytes as bytes, so a key kept as an array is found like any other.
        const parts = (value: unknown): BlobPart[] => {
            if (value instanceof Blob || value instanceof ArrayBuffer) {
                return [value];
            }
            if (ArrayBuffer.isView(value)) {
                return [value as Uint8Array<ArrayBuffer>];
            }
            return value !== null && typeof value === "object"
                ? Object.entries(value).flat().flatMap(parts)
                : [String(value)];
        };
        for (const { name } of await indexedDB.databases()) {
            const db = await done(indexedDB.open(name ?? ""));
            for (const store of db.objectStoreNames) {
                const objects = db.transaction(store).objectStore(store);
                const rows = await Promise.all([
                    done(objects.getAllKeys()),
                    done(objects.getAll()),
                ]);
                await add(`indexedDB:/${name}/${store}`, new Blob(parts(rows)));
            }
            db.close();
        }
        return out;
    });
    return dump.map(({ where, base64 }) => ({
        where,
        bytes: Buffer.from(base64, "base64"),
    }));
}

/**
 * Where `secret` is stored: as it is, or as hexadecimal, base64 or the two
 * bytes a character Chromium keeps some strings in.
 */
export function storedPlaces(dump: Stored[], secret: Buffer): string[] {
    const forms = [
        secret,
        Buffer.from(secret.toString("hex")),
        Buffer.from(secret.toString("hex").toUpperCase()),
        Buffer.from(secret.toString("base64").replace(/=+$/, "")),
        Buffer.from(secret.toString("base64url")),
        Buffer.from(JSON.stringify([...secret]).slice(1, -1)),
        Buffer.from(secret.toString("latin1"), "utf16le"),
    ];
    return dump
        .filter(({ bytes }) => forms.some((form) => bytes.includes(form)))
        .map(({ where }) => where);
}
