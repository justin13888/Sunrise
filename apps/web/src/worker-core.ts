/**
 * The web core worker's logic, with its handles injected (ADR-0055).
 *
 * `core.worker.ts` opens the vault the moment it is imported, so nothing in it
 * can be tested. What it decides lives here instead, with the vault root, the
 * reply channel and the message source passed in: whether to open the vault or
 * ask for a passphrase first, and answering requests one at a time. Where the
 * root is kept is `vault-root.ts`'s.
 */

import type { Protection, VaultRoot } from "./vault-root";
import type {
    CoreRequest,
    PassphraseOutcome,
    PassphraseRequest,
    WorkerMessage,
    WorkerRequest,
} from "./wasm";

/** The bundle's typed calls (`crates/sunrise-core-wasm/src/calls.rs`). */
export interface WasmCore {
    createTask(title: string): Promise<string>;
    completeTask(id: string): Promise<void>;
    today(nowMs: number): Promise<string>;
    inbox(): Promise<string>;
    closeVault(): Promise<void>;
}

/** How the worker hears the page. */
export type AddListener = (
    listener: (event: { data: WorkerRequest }) => void,
) => void;

/** One request, as the call it names. */
async function dispatch(core: WasmCore, req: CoreRequest): Promise<string> {
    switch (req.call) {
        case "createTask":
            return core.createTask(String(req.arg));
        case "completeTask":
            await core.completeTask(String(req.arg));
            return "";
        case "today":
            return core.today(Number(req.arg));
        case "inbox":
            return core.inbox();
    }
}

/**
 * Open the vault, or say that it is locked and open it once a passphrase
 * does; then answer what the page asks. Posts `ready` or `locked`. Rejects
 * when there is no root to open the vault with, or it does not open.
 *
 * `open` hands the root to the core. Every root and passphrase that reaches
 * this is wiped once it has been used.
 */
export async function startVault(
    root: VaultRoot,
    open: (root: Uint8Array) => Promise<WasmCore>,
    post: (msg: WorkerMessage) => void,
    addListener: AddListener,
): Promise<void> {
    let opened = false;

    async function start(key: Uint8Array): Promise<Protection> {
        let core: WasmCore;
        try {
            core = await open(key);
        } finally {
            key.fill(0);
        }
        opened = true;
        serve(core, post, addListener);
        return root.settle();
    }

    async function answer(
        request: PassphraseRequest,
    ): Promise<PassphraseOutcome> {
        const { passphrase } = request;
        if (request.ask === "unlock") {
            if (!opened) {
                const key = await root.unlock(passphrase);
                if (!key) {
                    return { kind: "wrong" };
                }
                await start(key);
            }
        } else if (!opened) {
            throw new Error("the vault is locked");
        } else if (request.ask === "set") {
            await root.set(passphrase);
        } else {
            const accepted =
                request.ask === "change"
                    ? await root.change(passphrase, request.next)
                    : await root.clear(passphrase);
            if (!accepted) {
                return { kind: "wrong" };
            }
        }
        return { kind: "done", protection: await root.protection() };
    }

    const key = await root.load();
    const protection = key ? await start(key) : null;
    let queue: Promise<void> = Promise.resolve();
    addListener(({ data }) => {
        if (!("ask" in data)) {
            return;
        }
        queue = queue.then(async () => {
            let outcome: PassphraseOutcome;
            try {
                outcome = await answer(data);
            } catch (e) {
                outcome = { kind: "failed", reason: String(e) };
                const now = opened
                    ? await root.protection().catch(() => undefined)
                    : undefined;
                if (now) {
                    outcome.protection = now;
                }
            }
            data.passphrase.fill(0);
            if (data.ask === "change") {
                data.next.fill(0);
            }
            post({ kind: "passphrase", id: data.id, outcome });
        });
    });
    post(protection ? { kind: "ready", protection } : { kind: "locked" });
}

/**
 * Answer the requests `addListener` delivers through `post`, in arrival
 * order, so no two core calls overlap. A call that throws is answered with
 * `ok: false` and the queue goes on. What is not a core call is not for this.
 */
export function serve(
    core: WasmCore,
    post: (msg: WorkerMessage) => void,
    addListener: AddListener,
): void {
    let queue: Promise<void> = Promise.resolve();
    addListener((event) => {
        const request = event.data;
        if (!("call" in request)) {
            return;
        }
        const { id } = request;
        queue = queue.then(async () => {
            try {
                const out = await dispatch(core, request);
                post({ kind: "reply", id, ok: true, json: out });
            } catch (e) {
                post({ kind: "reply", id, ok: false, error: String(e) });
            }
        });
    });
}
