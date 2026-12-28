import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
    type CoreCall,
    effectiveTaskState,
    makeWorkerCore,
    supportsWorkerCore,
    tasksFromRows,
    type Vault,
    type WorkerMessage,
    type WorkerRequest,
} from "./wasm";

/**
 * The rows below are what `crates/sunrise-core-wasm/src/calls.rs` answers
 * `today` and `inbox` with; its own test pins the same shape from the Rust
 * side.
 */
describe("the web core bridge", () => {
    it("reads the rows the typed calls answer with", () => {
        const row = {
            id: "tsk_a",
            title: "A",
            state: "todo",
            stream_id: "str_inbox",
        };
        expect(tasksFromRows(JSON.stringify([row]))).toEqual([row]);
        expect(tasksFromRows(JSON.stringify([{ ...row, extra: 1 }]))).toEqual([
            row,
        ]);
    });

    it("keeps a newer build's state raw and reads it as todo", () => {
        const row = {
            id: "tsk_b",
            title: "B",
            state: "someday",
            stream_id: "str_inbox",
        };
        const [task] = tasksFromRows(JSON.stringify([row]));
        expect(task?.state).toBe("someday");
        expect(effectiveTaskState("someday")).toBe("todo");
        for (const known of ["todo", "in_progress", "done", "cancelled"]) {
            expect(effectiveTaskState(known)).toBe(known);
        }
    });

    it("refuses a result that is not a task list", () => {
        expect(() => tasksFromRows(JSON.stringify("SyncStatus"))).toThrow(
            /expected a task list/,
        );
    });

    it("routes each CoreApi call through one core call", async () => {
        const sent: [string, unknown][] = [];
        const call: CoreCall = async (name, arg) => {
            sent.push([name, arg]);
            if (name === "createTask") {
                return "tsk_new";
            }
            return name === "completeTask" ? "" : "[]";
        };
        const core = makeWorkerCore(call, () => 7);

        expect(await core.createTask("T")).toEqual({ id: "tsk_new" });
        await core.completeTask("tsk_new");
        expect(await core.queryInbox()).toEqual([]);
        expect(await core.queryToday()).toEqual([]);
        expect(sent).toEqual([
            ["createTask", "T"],
            ["completeTask", "tsk_new"],
            ["inbox", null],
            ["today", 7],
        ]);
    });

    it("surfaces the core's refusal as a rejection", async () => {
        const core = makeWorkerCore(
            () => Promise.reject(new Error("vault is closed")),
            () => 0,
        );
        await expect(core.queryInbox()).rejects.toThrow("vault is closed");
    });

    it("takes the worker path only with workers, OPFS and locks", () => {
        const full = {
            Worker: class {},
            navigator: { storage: { getDirectory: () => {} }, locks: {} },
        };
        expect(supportsWorkerCore(full)).toBe(true);
        expect(supportsWorkerCore({ ...full, Worker: undefined })).toBe(false);
        expect(supportsWorkerCore({ ...full, navigator: { locks: {} } })).toBe(
            false,
        );
        expect(
            supportsWorkerCore({
                ...full,
                navigator: { storage: { getDirectory: () => {} } },
            }),
        ).toBe(false);
        expect(supportsWorkerCore({})).toBe(false);
    });
});

/**
 * A stand-in for the dedicated worker: records what the page posts, and lets
 * a test play the worker's side of the conversation.
 */
class FakeWorker {
    static built: FakeWorker[] = [];
    readonly posted: WorkerRequest[] = [];
    readonly moved: Transferable[] = [];
    terminated = false;
    private readonly listeners = {
        message: [] as ((event: { data: WorkerMessage }) => void)[],
        error: [] as ((event: { message: string }) => void)[],
    };

    constructor(
        readonly url: URL,
        readonly options: { type?: string },
    ) {
        FakeWorker.built.push(this);
    }

    addEventListener(type: "message" | "error", listener: never) {
        this.listeners[type].push(listener);
    }

    postMessage(request: WorkerRequest, moved: Transferable[] = []) {
        this.posted.push(request);
        this.moved.push(...moved);
    }

    terminate() {
        this.terminated = true;
    }

    say(data: WorkerMessage) {
        for (const listener of this.listeners.message) {
            listener({ data });
        }
    }

    crash(message: string) {
        for (const listener of this.listeners.error) {
            listener({ message });
        }
    }
}

/**
 * `loadVault` end to end over a fake `Worker`: which path it takes, and how
 * replies find their callers. Each case imports a fresh module, because
 * `loadVault` caches its vault for the life of the page.
 */
describe("loadVault", () => {
    const store = new Map<string, string>();

    /** The directory SQLite keeps its files in, with a vault in it. */
    const pool = {
        getDirectoryHandle: async () => pool,
        values: async function* () {
            const file = new Blob(["/sunrise/vault.db".padEnd(4096, "\0")]);
            yield { kind: "file", getFile: async () => file };
        },
    };

    /** OPFS as the page sees it: which files it holds, or how it fails. */
    function storageWith(files: string[] | Error, busy = false) {
        return {
            getDirectory: async () => {
                if (files instanceof Error) {
                    throw files;
                }
                const missing = async (name: string) => {
                    throw new DOMException(name, "NotFoundError");
                };
                return {
                    getDirectoryHandle: async (name: string) =>
                        files.includes("database") ? pool : missing(name),
                    getFileHandle: async (name: string) => {
                        if (busy) {
                            throw new Error("busy");
                        }
                        if (!files.includes(name)) {
                            throw new DOMException(name, "NotFoundError");
                        }
                        return {};
                    },
                };
            },
        };
    }

    beforeEach(() => {
        vi.resetModules();
        FakeWorker.built = [];
        store.clear();
        vi.stubGlobal("Worker", FakeWorker);
        vi.stubGlobal("navigator", { storage: storageWith([]), locks: {} });
        vi.spyOn(console, "warn").mockImplementation(() => {});
        vi.stubGlobal("localStorage", {
            getItem: (key: string) => store.get(key) ?? null,
            setItem: (key: string, value: string) => store.set(key, value),
        });
    });

    afterEach(() => {
        vi.unstubAllGlobals();
        vi.restoreAllMocks();
    });

    async function start() {
        const { loadVault } = await import("./wasm");
        const vault = loadVault();
        const worker = FakeWorker.built.at(-1);
        return { vault, worker, loadVault };
    }

    /** The open vault behind a worker that says it is ready. */
    async function ready() {
        const { vault, worker, loadVault } = await start();
        worker?.say({ kind: "ready", protection: "none" });
        const opened = await vault;
        if (opened.kind !== "open" || !worker) {
            throw new Error(`the vault is ${opened.kind}`);
        }
        return { opened, api: opened.core, worker, loadVault };
    }

    /** The stub keeps tasks in `localStorage` and posts nothing. */
    async function expectStub(
        worker: FakeWorker | undefined,
        vault: Promise<Vault>,
    ) {
        const stub = await vault;
        if (stub.kind !== "stub") {
            throw new Error(`the vault is ${stub.kind}`);
        }
        const api = stub.core;
        const { id } = await api.createTask("Offline");
        expect(id).toMatch(/^tsk_/);
        expect((await api.queryInbox()).map((t) => t.title)).toEqual([
            "Offline",
        ]);
        // Today is the core's decision; the stub does not guess it.
        expect(await api.queryToday()).toEqual([]);
        expect(worker?.posted ?? []).toEqual([]);
    }

    it("builds no worker where the browser cannot host one", async () => {
        for (const navigator of [{ storage: storageWith([]) }, { locks: {} }]) {
            vi.resetModules();
            store.clear();
            vi.stubGlobal("navigator", navigator);
            const { vault, worker } = await start();
            expect(worker).toBeUndefined();
            await expectStub(worker, vault);
        }
    });

    it("falls back to the stub when the worker cannot open the vault", async () => {
        const { vault, worker } = await start();
        expect(worker?.url.pathname).toMatch(/core\.worker\.ts$/);
        expect(worker?.options).toEqual({ type: "module" });
        worker?.say({ kind: "failed", reason: "no wasm bundle" });
        await expectStub(worker, vault);
        expect(worker?.terminated).toBe(true);
        expect(console.warn).toHaveBeenCalledWith(
            expect.stringContaining("no wasm bundle"),
        );
    });

    it("falls back to the stub when the worker errors before ready", async () => {
        const { vault, worker } = await start();
        worker?.crash("import failed");
        await expectStub(worker, vault);
        expect(worker?.terminated).toBe(true);
    });

    /**
     * Whatever failed: a stub in place of a vault would show it as empty, and
     * store what is captured next where nothing protects it.
     */
    describe("where a vault may exist", () => {
        const failures: [string, (worker?: FakeWorker) => void][] = [
            [
                "the worker fails",
                (worker) =>
                    worker?.say({ kind: "failed", reason: "no bundle" }),
            ],
            ["the worker errors", (worker) => worker?.crash("no bundle")],
        ];
        type Storage = ReturnType<typeof storageWith>;
        const storages: [string, Storage, string][] = [
            [
                "a wrapped root",
                storageWith(["sunrise-vault-root-wrapped"]),
                "failed",
            ],
            [
                "a half-made change",
                storageWith(["sunrise-vault-root-wrapped.next"]),
                "failed",
            ],
            ["a storage error", storageWith([], true), "failed"],
            [
                "a browser that refuses storage",
                storageWith(new Error("SecurityError")),
                "refused",
            ],
            ["a database and no key", storageWith(["database"]), "keyless"],
        ];
        for (const [what, fail] of failures) {
            for (const [where, storage, cause] of storages) {
                it(`never uses the stub when ${what} with ${where}`, async () => {
                    vi.stubGlobal("navigator", {
                        storage,
                        locks: {},
                    });
                    const { vault, worker } = await start();
                    fail(worker);
                    expect(await vault).toEqual({
                        kind: "unavailable",
                        cause,
                        reason: expect.stringContaining("no bundle"),
                    });
                    expect(worker?.terminated).toBe(true);
                    expect(store.size).toBe(0);
                });
            }
        }

        it("never uses the stub in a browser that cannot host the core", async () => {
            vi.stubGlobal("navigator", {
                storage: storageWith(["sunrise-vault-root-wrapped"]),
            });
            const { vault, worker } = await start();
            expect(worker).toBeUndefined();
            expect((await vault).kind).toBe("unavailable");
        });
    });

    it("unlocks with the passphrase, moved and not copied, then stays open", async () => {
        const { vault, worker, loadVault } = await start();
        worker?.say({ kind: "locked" });
        const locked = await vault;
        if (locked.kind !== "locked" || !worker) {
            throw new Error(`the vault is ${locked.kind}`);
        }
        const wrong = locked.unlock("wrong one");
        const [request] = worker.posted;
        expect(request).toEqual({
            id: 0,
            ask: "unlock",
            passphrase: new TextEncoder().encode("wrong one"),
        });
        expect(worker.moved).toEqual([
            (request as { passphrase: Uint8Array }).passphrase.buffer,
        ]);
        worker.say({ kind: "passphrase", id: 0, outcome: { kind: "wrong" } });
        expect(await wrong).toEqual({ kind: "wrong" });
        expect((await loadVault()).kind).toBe("locked");

        const right = locked.unlock("right one");
        worker.say({
            kind: "passphrase",
            id: 1,
            outcome: { kind: "done", protection: "passphrase" },
        });
        const opened = await right;
        expect(opened).toMatchObject({
            kind: "open",
            protection: "passphrase",
        });
        expect(await loadVault()).toBe(opened);
        expect(worker.terminated).toBe(false);
    });

    it("carries each passphrase question and its answer", async () => {
        const { opened, worker } = await ready();
        const utf8 = (value: string) => new TextEncoder().encode(value);
        const { passphrase } = opened;
        const asked = [
            passphrase.set("one"),
            passphrase.change("one", "two"),
            passphrase.remove("two"),
        ];
        expect(worker.posted).toEqual([
            { id: 0, ask: "set", passphrase: utf8("one") },
            {
                id: 1,
                ask: "change",
                passphrase: utf8("one"),
                next: utf8("two"),
            },
            { id: 2, ask: "remove", passphrase: utf8("two") },
        ]);
        expect(worker.moved).toHaveLength(4);
        const done = { kind: "done", protection: "none" } as const;
        worker.say({ kind: "passphrase", id: 2, outcome: done });
        expect(await asked[2]).toEqual(done);
        // The rest are answered too when the worker dies.
        worker.crash("out of memory");
        const failed = {
            kind: "failed",
            reason: "web core worker: out of memory",
        };
        expect(await Promise.all(asked.slice(0, 2))).toEqual([failed, failed]);
    });

    it("routes each reply to its caller by id, in any order", async () => {
        const { opened, api, worker, loadVault } = await ready();
        expect(await loadVault()).toBe(opened);
        expect(worker?.terminated).toBe(false);

        const created = api.createTask("Renew passport");
        const inbox = api.queryInbox();
        const completed = api.completeTask("tsk_gone");
        expect(worker?.posted).toEqual([
            { id: 0, call: "createTask", arg: "Renew passport" },
            { id: 1, call: "inbox", arg: null },
            { id: 2, call: "completeTask", arg: "tsk_gone" },
        ]);

        worker?.say({ kind: "reply", id: 2, ok: false, error: "no such task" });
        worker?.say({
            kind: "reply",
            id: 1,
            ok: true,
            json: JSON.stringify([
                { id: "tsk_a", title: "A", state: "todo", stream_id: "s" },
            ]),
        });
        worker?.say({
            kind: "reply",
            id: 0,
            ok: true,
            json: "tsk_new",
        });

        await expect(completed).rejects.toThrow("no such task");
        expect(await inbox).toEqual([
            { id: "tsk_a", title: "A", state: "todo", stream_id: "s" },
        ]);
        expect(await created).toEqual({ id: "tsk_new" });
    });

    it("rejects the calls in flight when the worker errors after ready", async () => {
        const { api, worker } = await ready();

        const first = api.queryInbox();
        const second = api.createTask("T");
        worker?.crash("out of memory");

        await expect(first).rejects.toThrow("web core worker: out of memory");
        await expect(second).rejects.toThrow("web core worker: out of memory");
        // A reply that arrives after the crash has no caller left to reach.
        expect(() =>
            worker?.say({ kind: "reply", id: 0, ok: true, json: "{}" }),
        ).not.toThrow();
    });
});
