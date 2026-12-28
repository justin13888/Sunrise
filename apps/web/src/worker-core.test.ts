import { describe, expect, it, vi } from "vitest";
import type { Protection, VaultRoot } from "./vault-root";
import type { WorkerMessage, WorkerRequest } from "./wasm";
import { serve, startVault, type WasmCore } from "./worker-core";

/** A promise and the function that settles it. */
function deferred<T>() {
    let resolve!: (value: T) => void;
    const promise = new Promise<T>((r) => {
        resolve = r;
    });
    return { promise, resolve };
}

function fakeCore(overrides: Partial<WasmCore>): WasmCore {
    const unexpected = () => Promise.reject(new Error("unexpected call"));
    return {
        createTask: unexpected,
        completeTask: unexpected,
        today: unexpected,
        inbox: unexpected,
        closeVault: unexpected,
        ...overrides,
    };
}

/** Serve `core`, returning what it posts and a way to send it a request. */
function served(core: WasmCore) {
    const posted: WorkerMessage[] = [];
    let listener: ((event: { data: WorkerRequest }) => void) | undefined;
    serve(
        core,
        (msg) => posted.push(msg),
        (l) => {
            listener = l;
        },
    );
    const send = (data: WorkerRequest) => listener?.({ data });
    return { posted, send };
}

describe("serve", () => {
    it("answers in arrival order and never overlaps two calls", async () => {
        const slow = deferred<string>();
        const log: string[] = [];
        const core = fakeCore({
            createTask: async (title) => {
                log.push(`start ${title}`);
                const id = await slow.promise;
                log.push(`end ${title}`);
                return id;
            },
            inbox: async () => {
                log.push("start inbox");
                return "[]";
            },
        });
        const { posted, send } = served(core);
        send({ id: 1, call: "createTask", arg: "A" });
        send({ id: 2, call: "inbox", arg: null });

        await vi.waitFor(() => expect(log).toEqual(["start A"]));
        expect(posted).toEqual([]);

        slow.resolve("tsk_a");
        await vi.waitFor(() => expect(posted).toHaveLength(2));
        expect(log).toEqual(["start A", "end A", "start inbox"]);
        expect(posted).toEqual([
            { kind: "reply", id: 1, ok: true, json: "tsk_a" },
            { kind: "reply", id: 2, ok: true, json: "[]" },
        ]);
    });

    it("passes each call its argument", async () => {
        const seen: unknown[] = [];
        const core = fakeCore({
            completeTask: async (id) => {
                seen.push(id);
            },
            today: async (nowMs) => {
                seen.push(nowMs);
                return "[]";
            },
        });
        const { posted, send } = served(core);
        send({ id: 1, call: "completeTask", arg: "tsk_a" });
        send({ id: 2, call: "today", arg: 1_700_000_000_000 });
        await vi.waitFor(() => expect(posted).toHaveLength(2));
        expect(seen).toEqual(["tsk_a", 1_700_000_000_000]);
        expect(posted).toEqual([
            { kind: "reply", id: 1, ok: true, json: "" },
            { kind: "reply", id: 2, ok: true, json: "[]" },
        ]);
    });

    it("answers a throw with ok:false and goes on", async () => {
        const core = fakeCore({
            createTask: () => Promise.reject(new Error("title is empty")),
            inbox: async () => "[]",
        });
        const { posted, send } = served(core);
        send({ id: 1, call: "createTask", arg: "" });
        send({ id: 2, call: "inbox", arg: null });
        await vi.waitFor(() => expect(posted).toHaveLength(2));
        expect(posted).toEqual([
            {
                kind: "reply",
                id: 1,
                ok: false,
                error: "Error: title is empty",
            },
            { kind: "reply", id: 2, ok: true, json: "[]" },
        ]);
    });
});

/**
 * `startVault` over a vault root that says what it was asked. The files
 * themselves are `vault-root.test.ts`'s.
 */
describe("startVault", () => {
    const bytes = (value: string) => new TextEncoder().encode(value);
    const KEY = "the vault root";

    function setUp({
        locked = false,
        protection = "passphrase",
        open = async () => fakeCore({ inbox: async () => "[]" }),
        root = {},
    }: {
        locked?: boolean;
        protection?: Protection;
        open?: () => Promise<WasmCore>;
        root?: Partial<VaultRoot>;
    } = {}) {
        const log: string[] = [];
        const handed: Uint8Array[] = [];
        const key = () => {
            const key = bytes(KEY);
            handed.push(key);
            return key;
        };
        const said = (passphrase: Uint8Array) =>
            new TextDecoder().decode(passphrase);
        const vault = {
            load: async () => (locked ? null : key()),
            unlock: async (passphrase: Uint8Array) => {
                log.push(`unlock ${said(passphrase)}`);
                return said(passphrase) === "right" ? key() : null;
            },
            settle: async () => {
                log.push("settle");
                return protection;
            },
            protection: async () => protection,
            set: async (passphrase: Uint8Array) => {
                log.push(`set ${said(passphrase)}`);
            },
            change: async (current: Uint8Array, next: Uint8Array) => {
                log.push(`change ${said(current)} ${said(next)}`);
                return said(current) === "right";
            },
            clear: async (current: Uint8Array) => {
                log.push(`clear ${said(current)}`);
                return said(current) === "right";
            },
            ...root,
        } as VaultRoot;
        const posted: WorkerMessage[] = [];
        const listeners: ((event: { data: WorkerRequest }) => void)[] = [];
        const started = startVault(
            vault,
            async (root) => {
                log.push(`open ${said(root)}`);
                return open();
            },
            (msg) => posted.push(msg),
            (listener) => listeners.push(listener),
        );
        const send = (data: WorkerRequest) => {
            for (const listener of listeners) {
                listener({ data });
            }
        };
        const sent = async (data: WorkerRequest) => {
            const before = posted.length;
            send(data);
            await vi.waitFor(() => expect(posted).toHaveLength(before + 1));
            return posted.at(-1);
        };
        return { started, posted, sent, log, handed };
    }

    const wiped = (secret: Uint8Array) => secret.every((byte) => byte === 0);

    it("opens an unprotected vault at once and serves it", async () => {
        const { started, posted, sent, log, handed } = setUp({
            protection: "none",
        });
        await started;
        expect(posted).toEqual([{ kind: "ready", protection: "none" }]);
        // Cleared up only once the vault is open.
        expect(log).toEqual([`open ${KEY}`, "settle"]);
        expect(handed.every(wiped)).toBe(true);
        expect(await sent({ id: 4, call: "inbox", arg: null })).toEqual({
            kind: "reply",
            id: 4,
            ok: true,
            json: "[]",
        });
    });

    it("rejects, wiping the root, when the vault does not open", async () => {
        const { started, posted, log, handed } = setUp({
            open: () => Promise.reject(new Error("not a database")),
        });
        await expect(started).rejects.toThrow("not a database");
        expect(posted).toEqual([]);
        expect(log).toEqual([`open ${KEY}`]);
        expect(handed.every(wiped)).toBe(true);
    });

    it("says it is locked, and opens for the right passphrase only", async () => {
        const { started, posted, sent, log, handed } = setUp({ locked: true });
        await started;
        expect(posted).toEqual([{ kind: "locked" }]);
        const wrong = bytes("wrong");
        expect(await sent({ id: 1, ask: "unlock", passphrase: wrong })).toEqual(
            { kind: "passphrase", id: 1, outcome: { kind: "wrong" } },
        );
        expect(wiped(wrong)).toBe(true);
        expect(log).toEqual(["unlock wrong"]);

        const right = bytes("right");
        expect(await sent({ id: 2, ask: "unlock", passphrase: right })).toEqual(
            {
                kind: "passphrase",
                id: 2,
                outcome: { kind: "done", protection: "passphrase" },
            },
        );
        expect(wiped(right)).toBe(true);
        expect(handed.every(wiped)).toBe(true);
        expect(log.slice(1)).toEqual(["unlock right", `open ${KEY}`, "settle"]);
        expect(await sent({ id: 3, call: "inbox", arg: null })).toMatchObject({
            ok: true,
        });
    });

    it("stays locked when the root is right and the vault does not open", async () => {
        const { started, sent, log } = setUp({
            locked: true,
            open: () => Promise.reject(new Error("not a database")),
        });
        await started;
        const ask = (id: number, passphrase: string) =>
            sent({ id, ask: "unlock", passphrase: bytes(passphrase) });
        expect(await ask(1, "right")).toEqual({
            kind: "passphrase",
            id: 1,
            outcome: { kind: "failed", reason: "Error: not a database" },
        });
        expect(log).not.toContain("settle");
        expect(await ask(2, "wrong")).toMatchObject({
            outcome: { kind: "wrong" },
        });
    });

    it("changes nothing about a vault that is locked", async () => {
        const { started, sent, log } = setUp({ locked: true });
        await started;
        for (const ask of ["set", "remove"] as const) {
            expect(
                await sent({ id: 1, ask, passphrase: bytes("right") }),
            ).toMatchObject({
                outcome: {
                    kind: "failed",
                    reason: "Error: the vault is locked",
                },
            });
        }
        expect(log).toEqual([]);
    });

    it("sets, changes and removes, and says what is in force", async () => {
        const { started, sent, log } = setUp();
        await started;
        log.length = 0;
        const done = { kind: "done", protection: "passphrase" };
        const passphrase = () => bytes("right");
        expect(
            await sent({ id: 1, ask: "set", passphrase: passphrase() }),
        ).toMatchObject({ outcome: done });
        const next = bytes("next");
        expect(
            await sent({
                id: 2,
                ask: "change",
                passphrase: passphrase(),
                next,
            }),
        ).toMatchObject({ outcome: done });
        expect(wiped(next)).toBe(true);
        expect(
            await sent({ id: 3, ask: "remove", passphrase: passphrase() }),
        ).toMatchObject({ outcome: done });
        expect(
            await sent({ id: 4, ask: "remove", passphrase: bytes("no") }),
        ).toMatchObject({ outcome: { kind: "wrong" } });
        expect(log).toEqual([
            "set right",
            "change right next",
            "clear right",
            "clear no",
        ]);
    });

    it("reports a failure with what protects the vault after it", async () => {
        const { started, sent } = setUp({
            protection: "incomplete",
            root: { set: () => Promise.reject(new Error("quota")) },
        });
        await started;
        const passphrase = bytes("four words");
        const answer = await sent({ id: 1, ask: "set", passphrase });
        expect(answer).toEqual({
            kind: "passphrase",
            id: 1,
            outcome: {
                kind: "failed",
                reason: "Error: quota",
                protection: "incomplete",
            },
        });
        expect(wiped(passphrase)).toBe(true);
    });
});
