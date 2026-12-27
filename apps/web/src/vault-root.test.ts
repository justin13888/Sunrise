import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
    DATABASE,
    lookForVault,
    NEXT_FILE,
    ROOT_BYTES,
    ROOT_FILE,
    type RootCipher,
    type RootDirectory,
    VaultRoot,
    WRAPPED_FILE,
} from "./vault-root";

const ROOT = Uint8Array.from({ length: ROOT_BYTES }, (_, i) => i + 1);

function text(value: string): Uint8Array {
    return new TextEncoder().encode(value);
}

/**
 * A stand-in for the bundle: `W`, the root, then the passphrase. The real one
 * is tested in `crates/sunrise-core-wasm/src/passphrase.rs`; this one lets a
 * test see which root and which passphrase a file holds.
 */
const cipher: RootCipher = {
    wrapRoot: (root, passphrase) =>
        Uint8Array.from([0x57, ...root, ...passphrase, 0x2e]),
    unwrapRoot: (file, passphrase) =>
        String(file.slice(1 + ROOT_BYTES, -1)) === String(passphrase)
            ? file.slice(1, 1 + ROOT_BYTES)
            : undefined,
    wrappedRootState: (file) =>
        file[0] === 0x4e
            ? "newer"
            : file[0] === 0x57 && file.at(-1) === 0x2e
              ? "whole"
              : "damaged",
};

const wrapped = (passphrase: string, root = ROOT) =>
    cipher.wrapRoot(root, text(passphrase));

/** Thrown where the tab dies. Nothing after it runs. */
class TabDied extends Error {}

class NotFound extends Error {
    override name = "NotFoundError";
}

/**
 * OPFS as the three files see it. `dieAfter(n)` lets `n` changes to storage
 * happen and dies in the next: a write dies half-written, as `torn` says.
 */
class FakeOpfs implements RootDirectory {
    files = new Map<string, Uint8Array>();
    /** Every change to storage, in order. */
    log: string[] = [];
    /** Fails the next matching change once, without killing the tab. */
    refuse: string | null = null;
    private left = Number.POSITIVE_INFINITY;
    /** The names in the database pool's slots; `null` with no pool. */
    pool: string[] | null = null;
    dead = false;

    constructor(files: Record<string, Uint8Array> = {}) {
        for (const [name, bytes] of Object.entries(files)) {
            this.files.set(name, bytes.slice());
        }
    }

    dieAfter(changes: number) {
        this.left = changes;
    }

    /** The same storage, as the next tab finds it. */
    reopened(): FakeOpfs {
        return new FakeOpfs(Object.fromEntries(this.files));
    }

    private change(what: string, torn: () => void) {
        this.alive();
        if (this.left-- === 0) {
            torn();
            this.dead = true;
            throw new TabDied(what);
        }
        this.log.push(what);
        if (this.refuse === what) {
            this.refuse = null;
            throw new Error(`refused: ${what}`);
        }
    }

    private alive() {
        if (this.dead) {
            throw new TabDied("already");
        }
    }

    async getFileHandle(name: string, options?: { create: boolean }) {
        this.alive();
        if (!this.files.has(name)) {
            if (!options?.create) {
                throw new NotFound(name);
            }
            this.files.set(name, new Uint8Array(0));
        }
        return {
            getFile: async () => ({
                size: this.files.get(name)?.length ?? 0,
                arrayBuffer: async () => {
                    this.alive();
                    return this.files.get(name)?.slice().buffer as ArrayBuffer;
                },
            }),
            createSyncAccessHandle: async () => ({
                truncate: (size: number) => {
                    const old = this.files.get(name) ?? new Uint8Array(0);
                    const cut = new Uint8Array(size);
                    cut.set(old.subarray(0, size));
                    this.files.set(name, cut);
                },
                write: (bytes: Uint8Array) => {
                    this.change(`write ${name}`, () =>
                        this.files.set(name, bytes.slice(0, 20)),
                    );
                    this.files.set(name, bytes.slice());
                    return bytes.length;
                },
                flush: () => {},
                close: () => {},
            }),
        };
    }

    async getDirectoryHandle(name: string): Promise<RootDirectory> {
        this.alive();
        const slots = this.pool;
        if (!slots || !DATABASE.pool.includes(name)) {
            throw new NotFound(name);
        }
        return {
            getFileHandle: () => Promise.reject(new NotFound(name)),
            removeEntry: () => Promise.reject(new NotFound(name)),
            getDirectoryHandle: (next) => this.getDirectoryHandle(next),
            values: async function* () {
                for (const slot of slots) {
                    const file = new Blob([
                        slot.padEnd(DATABASE.header, "\0"),
                        "pages",
                    ]);
                    yield { kind: "file", getFile: async () => file };
                }
            },
        };
    }

    async *values() {}

    async removeEntry(name: string) {
        this.alive();
        if (!this.files.has(name)) {
            throw new NotFound(name);
        }
        this.change(`remove ${name}`, () => {});
        this.files.delete(name);
    }
}

/** Open the vault as a new tab does; `null` when it asks for a passphrase. */
async function open(opfs: FakeOpfs, passphrase?: string) {
    const vault = new VaultRoot(opfs, cipher);
    let root = await vault.load();
    if (!root && passphrase !== undefined) {
        root = await vault.unlock(text(passphrase));
    }
    if (root) {
        await vault.settle();
    }
    return { vault, root };
}

const names = (opfs: FakeOpfs) => [...opfs.files.keys()].sort();

beforeEach(() => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
});
afterEach(() => {
    vi.restoreAllMocks();
});

describe("a vault with no passphrase", () => {
    it("reads a root of the right length as it is", async () => {
        const opfs = new FakeOpfs({ [ROOT_FILE]: ROOT });
        const { vault, root } = await open(opfs);
        expect(root).toEqual(ROOT);
        expect(await vault.protection()).toBe("none");
        expect(opfs.log).toEqual([]);
    });

    it.each([
        1,
        ROOT_BYTES - 1,
        ROOT_BYTES + 1,
    ])("refuses a %i-byte root and leaves it in place", async (size) => {
        const stored = new Uint8Array(size).fill(7);
        const opfs = new FakeOpfs({ [ROOT_FILE]: stored });
        await expect(open(opfs)).rejects.toThrow(
            `${ROOT_FILE} is ${size} bytes, expected ${ROOT_BYTES}`,
        );
        expect(opfs.files.get(ROOT_FILE)).toEqual(stored);
    });

    it("mints a root on first run, which the next run reads back", async () => {
        const opfs = new FakeOpfs();
        const { root } = await open(opfs);
        expect(root).toHaveLength(ROOT_BYTES);
        expect(opfs.log).toEqual([`write ${ROOT_FILE}`]);
        expect((await open(opfs)).root).toEqual(root);
    });

    it("mints one beside a pool that holds no vault", async () => {
        for (const slots of [[], ["", "/sunrise/other.db"]]) {
            const opfs = new FakeOpfs();
            opfs.pool = slots;
            expect((await open(opfs)).root).toHaveLength(ROOT_BYTES);
        }
    });

    it.each([
        ["no root file", {}],
        ["an empty root file", { [ROOT_FILE]: new Uint8Array(0) }],
    ])("mints nothing for a database with %s", async (_, files) => {
        const opfs = new FakeOpfs(files);
        opfs.pool = ["", DATABASE.name];
        await expect(open(opfs)).rejects.toThrow("the vault's key is missing");
        expect(opfs.log).toEqual([]);
        expect(names(opfs)).toEqual(Object.keys(files));
    });

    it("keeps no root it could not store", async () => {
        const opfs = new FakeOpfs();
        opfs.refuse = `write ${ROOT_FILE}`;
        await expect(open(opfs)).rejects.toThrow("refused");
        expect(names(opfs)).toEqual([]);
    });
});

describe("a vault with a passphrase", () => {
    it("asks for it, and opens for no other", async () => {
        const opfs = new FakeOpfs({ [WRAPPED_FILE]: wrapped("right") });
        expect((await open(opfs)).root).toBeNull();
        expect((await open(opfs, "wrong")).root).toBeNull();
        const { vault, root } = await open(opfs, "right");
        expect(root).toEqual(ROOT);
        expect(await vault.protection()).toBe("passphrase");
        expect(opfs.log).toEqual([]);
    });

    it.each([
        ["empty", new Uint8Array(0)],
        ["cut short", wrapped("right").slice(0, 20)],
    ])("never mints a root over a file that is %s", async (_, damaged) => {
        const opfs = new FakeOpfs({ [WRAPPED_FILE]: damaged });
        await expect(open(opfs)).rejects.toThrow(`${WRAPPED_FILE} is damaged`);
        expect(opfs.log).toEqual([]);
        expect(names(opfs)).toEqual([WRAPPED_FILE]);
    });

    it("leaves a newer build's file alone, a raw root beside it or not", async () => {
        const besides: Record<string, Uint8Array>[] = [
            {},
            { [ROOT_FILE]: ROOT },
        ];
        for (const beside of besides) {
            const opfs = new FakeOpfs({
                ...beside,
                [WRAPPED_FILE]: Uint8Array.of(0x4e, 1, 2),
            });
            await expect(open(opfs)).rejects.toThrow("newer Sunrise");
            expect(opfs.log).toEqual([]);
        }
    });

    it("does not take a storage error for a missing file", async () => {
        const opfs = new FakeOpfs();
        vi.spyOn(opfs, "getFileHandle").mockRejectedValue(
            new Error("disk error"),
        );
        await expect(open(opfs)).rejects.toThrow("disk error");
    });
});

describe("setting, changing and removing", () => {
    it("sets a passphrase and keeps only the wrapped root", async () => {
        const opfs = new FakeOpfs({ [ROOT_FILE]: ROOT });
        const { vault } = await open(opfs);
        await vault.set(text("first"));
        expect(await vault.protection()).toBe("passphrase");
        expect(names(opfs)).toEqual([WRAPPED_FILE]);
        expect(opfs.log).toEqual([
            `write ${WRAPPED_FILE}`,
            `remove ${ROOT_FILE}`,
        ]);
        expect((await open(opfs, "first")).root).toEqual(ROOT);
        await expect(vault.set(text("again"))).rejects.toThrow(
            "already has a passphrase",
        );
    });

    it("changes it, by way of a second file", async () => {
        const opfs = new FakeOpfs({ [WRAPPED_FILE]: wrapped("old") });
        const { vault } = await open(opfs, "old");
        expect(await vault.change(text("not it"), text("new"))).toBe(false);
        expect(opfs.log).toEqual([]);
        expect(await vault.change(text("old"), text("new"))).toBe(true);
        expect(opfs.log).toEqual([
            `write ${NEXT_FILE}`,
            `write ${WRAPPED_FILE}`,
            `remove ${NEXT_FILE}`,
        ]);
        expect(names(opfs)).toEqual([WRAPPED_FILE]);
        expect((await open(opfs, "old")).root).toBeNull();
        expect((await open(opfs, "new")).root).toEqual(ROOT);
    });

    it("removes it only for whoever knows it", async () => {
        const opfs = new FakeOpfs({ [WRAPPED_FILE]: wrapped("old") });
        const { vault } = await open(opfs, "old");
        expect(await vault.clear(text("not it"))).toBe(false);
        expect(names(opfs)).toEqual([WRAPPED_FILE]);
        expect(await vault.clear(text("old"))).toBe(true);
        expect(opfs.log).toEqual([
            `write ${ROOT_FILE}`,
            `remove ${WRAPPED_FILE}`,
        ]);
        expect(await vault.protection()).toBe("none");
        expect((await open(opfs)).root).toEqual(ROOT);
        // And it can be set again in the same tab.
        await vault.set(text("next"));
        expect(names(opfs)).toEqual([WRAPPED_FILE]);
    });

    it("removes a half-made change along with it", async () => {
        const opfs = new FakeOpfs({
            [WRAPPED_FILE]: wrapped("old"),
            [NEXT_FILE]: wrapped("new"),
        });
        // Clearing up at the unlock failed, so both are still there.
        opfs.refuse = `remove ${NEXT_FILE}`;
        const { vault } = await open(opfs, "old");
        expect(names(opfs)).toEqual([WRAPPED_FILE, NEXT_FILE]);
        expect(await vault.clear(text("old"))).toBe(true);
        expect(names(opfs)).toEqual([ROOT_FILE]);
        expect((await open(opfs)).root).toEqual(ROOT);
    });

    it("keeps the raw root when the wrapped one does not open", async () => {
        const opfs = new FakeOpfs({ [ROOT_FILE]: ROOT });
        const vault = new VaultRoot(opfs, {
            ...cipher,
            unwrapRoot: () => undefined,
        });
        await vault.load();
        await expect(vault.set(text("first"))).rejects.toThrow("does not open");
        expect(names(opfs)).toEqual([ROOT_FILE]);
        expect(opfs.files.get(ROOT_FILE)).toEqual(ROOT);
    });

    it("says so when the raw root would not go, and clears it next time", async () => {
        const opfs = new FakeOpfs({ [ROOT_FILE]: ROOT });
        const { vault } = await open(opfs);
        opfs.refuse = `remove ${ROOT_FILE}`;
        await vault.set(text("first"));
        expect(await vault.protection()).toBe("incomplete");

        const next = await open(opfs, "first");
        expect(await next.vault.protection()).toBe("passphrase");
        expect(names(opfs)).toEqual([WRAPPED_FILE]);
    });

    it("leaves a raw root alone until the vault has opened", async () => {
        const opfs = new FakeOpfs({
            [ROOT_FILE]: ROOT,
            [WRAPPED_FILE]: wrapped("first"),
        });
        const vault = new VaultRoot(opfs, cipher);
        expect(await vault.load()).toBeNull();
        expect(await vault.unlock(text("wrong"))).toBeNull();
        expect(await vault.unlock(text("first"))).toEqual(ROOT);
        expect(opfs.log).toEqual([]);
        await vault.settle();
        expect(names(opfs)).toEqual([WRAPPED_FILE]);
    });

    it("wipes the root it read once it is done with it", async () => {
        const seen: Uint8Array[] = [];
        const opfs = new FakeOpfs({ [WRAPPED_FILE]: wrapped("old") });
        const vault = new VaultRoot(opfs, {
            ...cipher,
            unwrapRoot: (file, passphrase) => {
                const root = cipher.unwrapRoot(file, passphrase);
                if (root) {
                    seen.push(root);
                }
                return root;
            },
        });
        await vault.change(text("old"), text("new"));
        await vault.clear(text("new"));
        expect(seen).toHaveLength(3);
        for (const root of seen) {
            expect(root).toEqual(new Uint8Array(ROOT_BYTES));
        }
    });
});

/**
 * Each operation with the tab dying in each of its changes to storage. After
 * every one of them the next tab still reaches the same root, and what is on
 * disk is no weaker than the user was last told.
 */
describe("a tab that dies part-way", () => {
    /** Every state `work` can leave, one per change it makes, then whole. */
    async function interrupted(
        files: Record<string, Uint8Array>,
        passphrase: string | undefined,
        work: (vault: VaultRoot) => Promise<unknown>,
    ): Promise<FakeOpfs[]> {
        const left: FakeOpfs[] = [];
        for (let changes = 0; ; changes++) {
            const opfs = new FakeOpfs(files);
            const { vault } = await open(opfs, passphrase);
            opfs.dieAfter(changes);
            await work(vault).catch((e) => {
                if (!(e instanceof TabDied)) {
                    throw e;
                }
            });
            left.push(opfs.reopened());
            if (!opfs.dead) {
                return left;
            }
        }
    }

    it("while setting: the raw root opens it, or the new passphrase does", async () => {
        const states = await interrupted(
            { [ROOT_FILE]: ROOT },
            undefined,
            (vault) => vault.set(text("new")),
        );
        expect(states.map(names)).toEqual([
            [ROOT_FILE, WRAPPED_FILE],
            [ROOT_FILE, WRAPPED_FILE],
            [WRAPPED_FILE],
        ]);
        const outcomes = [];
        for (const opfs of states) {
            const unasked = await open(opfs);
            const { vault, root } = unasked.root
                ? unasked
                : await open(opfs, "new");
            expect(root).toEqual(ROOT);
            outcomes.push(await vault.protection());
            // One file, whatever was there: nothing raw beside a wrapped one.
            expect(names(opfs)).toHaveLength(1);
        }
        expect(outcomes).toEqual(["none", "passphrase", "passphrase"]);
    });

    it("while changing: one of the two passphrases always opens it", async () => {
        const states = await interrupted(
            { [WRAPPED_FILE]: wrapped("old") },
            "old",
            (vault) => vault.change(text("old"), text("new")),
        );
        expect(states.map(names)).toEqual([
            [WRAPPED_FILE, NEXT_FILE],
            [WRAPPED_FILE, NEXT_FILE],
            [WRAPPED_FILE, NEXT_FILE],
            [WRAPPED_FILE],
        ]);
        const opens = [];
        for (const state of states) {
            const by = [];
            for (const passphrase of ["old", "new"]) {
                const opfs = state.reopened();
                expect((await open(opfs)).root).toBeNull();
                const { vault, root } = await open(opfs, passphrase);
                if (root) {
                    expect(root).toEqual(ROOT);
                    expect(await vault.protection()).toBe("passphrase");
                    expect(names(opfs)).toEqual([WRAPPED_FILE]);
                    // The one that opened it is now the only one that does.
                    const other = passphrase === "old" ? "new" : "old";
                    expect((await open(opfs, other)).root).toBeNull();
                    by.push(passphrase);
                }
            }
            opens.push(by);
        }
        expect(opens).toEqual([["old"], ["new"], ["new"], ["new"]]);
    });

    it("between the two files of a change: either passphrase opens it", async () => {
        for (const passphrase of ["old", "new"]) {
            const opfs = new FakeOpfs({
                [WRAPPED_FILE]: wrapped("old"),
                [NEXT_FILE]: wrapped("new"),
            });
            expect((await open(opfs, passphrase)).root).toEqual(ROOT);
            expect(opfs.files.get(WRAPPED_FILE)).toEqual(wrapped(passphrase));
            expect(names(opfs)).toEqual([WRAPPED_FILE]);
        }
    });

    it("while removing: it stays locked until the wrapped root is gone", async () => {
        const states = await interrupted(
            { [WRAPPED_FILE]: wrapped("old") },
            "old",
            (vault) => vault.clear(text("old")),
        );
        expect(states.map(names)).toEqual([
            [ROOT_FILE, WRAPPED_FILE],
            [ROOT_FILE, WRAPPED_FILE],
            [ROOT_FILE],
        ]);
        const asked = [];
        for (const opfs of states) {
            const unasked = await open(opfs);
            asked.push(unasked.root === null);
            const { root } = unasked.root ? unasked : await open(opfs, "old");
            expect(root).toEqual(ROOT);
            expect(names(opfs)).toHaveLength(1);
        }
        expect(asked).toEqual([true, true, false]);
    });

    it("twice, in two changes: the first one's file is not overwritten first", async () => {
        // The first change died writing `WRAPPED_FILE`, so `NEXT_FILE` is the
        // only whole copy, and clearing up after it failed.
        const opfs = new FakeOpfs({
            [WRAPPED_FILE]: wrapped("old").slice(0, 20),
            [NEXT_FILE]: wrapped("new"),
        });
        opfs.refuse = `write ${WRAPPED_FILE}`;
        const { vault } = await open(opfs, "new");
        expect(names(opfs)).toEqual([WRAPPED_FILE, NEXT_FILE]);
        opfs.log = [];
        await vault.change(text("new"), text("newer"));
        expect(opfs.log.slice(0, 3)).toEqual([
            `write ${WRAPPED_FILE}`,
            `remove ${NEXT_FILE}`,
            `write ${NEXT_FILE}`,
        ]);
        expect((await open(opfs, "newer")).root).toEqual(ROOT);
    });
});

describe("lookForVault", () => {
    const look = (dir: FakeOpfs) => lookForVault(async () => dir);

    it("sees either wrapped file, whole or not, and changes nothing", async () => {
        expect(await look(new FakeOpfs())).toBe("none");
        expect(await look(new FakeOpfs({ [ROOT_FILE]: ROOT }))).toBe("none");
        for (const name of [WRAPPED_FILE, NEXT_FILE]) {
            const opfs = new FakeOpfs({ [name]: new Uint8Array(0) });
            expect(await look(opfs)).toBe("protected");
            expect(names(opfs)).toEqual([name]);
        }
    });

    it("sees a database that no root file opens", async () => {
        const besides: [Record<string, Uint8Array>, string][] = [
            [{}, "keyless"],
            [{ [ROOT_FILE]: new Uint8Array(0) }, "keyless"],
            [{ [ROOT_FILE]: new Uint8Array(ROOT_BYTES - 1) }, "keyless"],
            [{ [ROOT_FILE]: ROOT }, "none"],
            [{ [WRAPPED_FILE]: wrapped("right") }, "protected"],
        ];
        for (const [files, seen] of besides) {
            const opfs = new FakeOpfs(files);
            opfs.pool = [DATABASE.name];
            expect(await look(opfs)).toBe(seen);
            expect(opfs.log).toEqual([]);
        }
    });

    it("tells a browser that refuses storage from one that failed", async () => {
        expect(
            await lookForVault(() =>
                Promise.reject(new Error("SecurityError")),
            ),
        ).toBe("refused");
        const opfs = new FakeOpfs();
        vi.spyOn(opfs, "getFileHandle").mockRejectedValue(new Error("busy"));
        expect(await look(opfs)).toBe("unknown");
    });
});
