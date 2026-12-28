/**
 * Where the web vault's root is kept, and the passphrase over it (ADR-0087).
 *
 * The root is the 32-byte key to the vault. Without a passphrase it is stored
 * as it is in `ROOT_FILE`, beside the database it opens, and protects nothing
 * at rest (ADR-0055's amendment). With one, only `WRAPPED_FILE` holds it,
 * wrapped under a key derived from the passphrase.
 *
 * Every method runs in the core worker, which holds the origin's
 * `sunrise-vault` lock from before the first read until it dies. That lock is
 * what keeps two tabs from doing any of this at once: the second tab's worker
 * reads nothing until the first is gone.
 *
 * A tab can die between any two writes. So:
 *
 * - a new file is written, read back and opened before an old one goes;
 * - a whole wrapped file wins over a raw root, so a half-finished change
 *   never leaves the vault less protected than the user was last told;
 * - what a dead tab left is cleared only once the vault has opened;
 * - a root is minted only where none of the three files is there, and no
 *   database either. A wrapped file that cannot be read, or a database whose
 *   key is gone, is an error, never an empty vault.
 */

/** The vault root as it is, when there is no passphrase. */
export const ROOT_FILE = "sunrise-vault-root";
/** The vault root wrapped under the passphrase. */
export const WRAPPED_FILE = "sunrise-vault-root-wrapped";
/** The next `WRAPPED_FILE`, while the passphrase is being changed. */
export const NEXT_FILE = "sunrise-vault-root-wrapped.next";
export const ROOT_BYTES = 32;

/** The vault's directory inside the pool VFS. */
export const VAULT_DIR = "/sunrise";
/**
 * Where OPFS holds the database: in the pool's directories (`POOL_DIRECTORY`
 * in `sunrise-core-wasm`), in a slot under a random name. A slot is a header
 * that starts with the SQLite file's name, then the file's bytes.
 */
export const DATABASE = {
    pool: [".sunrise-sahpool", ".opaque"],
    name: `${VAULT_DIR}/vault.db`,
    header: 4096,
};

/**
 * What a passphrase does for this vault now. `incomplete` is a vault with a
 * passphrase and a raw root still beside it, because the browser would not
 * delete that: the passphrase does not protect it yet.
 */
export type Protection = "none" | "passphrase" | "incomplete";

/** The bundle's half (`crates/sunrise-core-wasm/src/passphrase.rs`). */
export interface RootCipher {
    wrapRoot(root: Uint8Array, passphrase: Uint8Array): Uint8Array;
    /** `undefined` when the passphrase does not open it. */
    unwrapRoot(
        wrapped: Uint8Array,
        passphrase: Uint8Array,
    ): Uint8Array | undefined;
    /** `whole`, `damaged`, or `newer` for a later build's format. */
    wrappedRootState(wrapped: Uint8Array): string;
}

/**
 * The part of an OPFS directory this uses. A `FileSystemDirectoryHandle` is
 * one.
 */
export interface RootDirectory {
    getFileHandle(
        name: string,
        options?: { create: boolean },
    ): Promise<RootFileHandle>;
    getDirectoryHandle(name: string): Promise<RootDirectory>;
    removeEntry(name: string): Promise<void>;
    /** Directories are among them, and have no `getFile`. */
    values(): AsyncIterable<{ kind: string; getFile?(): Promise<Blob> }>;
}

/** The part of a `FileSystemFileHandle` this uses. */
export interface RootFileHandle {
    getFile(): Promise<{ size: number; arrayBuffer(): Promise<ArrayBuffer> }>;
    createSyncAccessHandle(): Promise<{
        truncate(size: number): void;
        write(buffer: Uint8Array, options: { at: number }): number;
        flush(): void;
        close(): void;
    }>;
}

function isNotFound(e: unknown): boolean {
    return (e as { name?: unknown } | null)?.name === "NotFoundError";
}

/** The file's handle, or `null` when it does not exist. */
async function find(
    dir: RootDirectory,
    name: string,
): Promise<RootFileHandle | null> {
    try {
        return await dir.getFileHandle(name);
    } catch (e) {
        if (isNotFound(e)) {
            return null;
        }
        throw e;
    }
}

/**
 * Whether the pool holds the vault's database. A slot starts with the name of
 * the file it holds, NUL-terminated, or with nothing.
 */
async function hasDatabase(dir: RootDirectory): Promise<boolean> {
    let pool = dir;
    try {
        for (const name of DATABASE.pool) {
            pool = await pool.getDirectoryHandle(name);
        }
    } catch (e) {
        if (isNotFound(e)) {
            return false;
        }
        throw e;
    }
    for await (const slot of pool.values()) {
        if (slot.getFile) {
            const file = await slot.getFile();
            const head = await file.slice(0, DATABASE.header).text();
            if (head.split("\0")[0] === DATABASE.name) {
                return true;
            }
        }
    }
    return false;
}

/**
 * What the page finds when it looks for a vault itself:
 *
 * - `none`: nothing that a stub would hide;
 * - `protected`: a vault with a passphrase;
 * - `keyless`: a database, and no root that could open it;
 * - `refused`: the browser gives this page no storage at all;
 * - `unknown`: it does, and then failed to say what is in it.
 */
export type VaultLook =
    | "none"
    | "protected"
    | "keyless"
    | "refused"
    | "unknown";

/** Look for a vault in `getDirectory`. Takes no lock and changes nothing. */
export async function lookForVault(
    getDirectory: () => Promise<RootDirectory>,
): Promise<VaultLook> {
    let dir: RootDirectory;
    try {
        dir = await getDirectory();
    } catch {
        return "refused";
    }
    try {
        for (const name of [WRAPPED_FILE, NEXT_FILE]) {
            if (await find(dir, name)) {
                return "protected";
            }
        }
        const raw = await (await find(dir, ROOT_FILE))?.getFile();
        return raw?.size !== ROOT_BYTES && (await hasDatabase(dir))
            ? "keyless"
            : "none";
    } catch {
        return "unknown";
    }
}

function sameBytes(a: Uint8Array | null, b: Uint8Array): boolean {
    return a?.length === b.length && a.every((byte, i) => byte === b[i]);
}

/** One vault's root. The caller wipes every root it is handed. */
export class VaultRoot {
    /** The file the open vault's root came from. */
    private source = ROOT_FILE;

    constructor(
        private readonly dir: RootDirectory,
        private readonly cipher: RootCipher,
    ) {}

    /** The root, minted on first run, or `null` when it takes a passphrase. */
    async load(): Promise<Uint8Array | null> {
        const wrapped = await this.wrappedStates();
        if (wrapped.includes("whole")) {
            return null;
        }
        const root = await this.read(ROOT_FILE);
        if (root?.length === ROOT_BYTES) {
            return root;
        }
        if (wrapped.length > 0) {
            throw new Error(`${WRAPPED_FILE} is damaged`);
        }
        if (root && root.length > 0) {
            // Refused and not replaced: a new root would not open the vault
            // the old one made.
            throw new Error(
                `${ROOT_FILE} is ${root.length} bytes, expected ${ROOT_BYTES}`,
            );
        }
        if (await hasDatabase(this.dir)) {
            // A new root would not open it, and would hide that its own is
            // gone.
            throw new Error("the vault's key is missing");
        }
        const minted = crypto.getRandomValues(new Uint8Array(ROOT_BYTES));
        try {
            await this.write(ROOT_FILE, minted);
        } catch (e) {
            await this.discard(ROOT_FILE);
            throw e;
        }
        return minted;
    }

    /** The root, or `null` when `passphrase` does not open it. */
    async unlock(passphrase: Uint8Array): Promise<Uint8Array | null> {
        const states = await this.wrappedStates();
        if (!states.includes("whole")) {
            throw new Error(`${WRAPPED_FILE} is damaged`);
        }
        // `NEXT_FILE` too: a change cut short may have finished only that
        // one, and the user cannot know which passphrase is in force.
        for (const name of [WRAPPED_FILE, NEXT_FILE]) {
            const file = await this.read(name);
            if (file && this.cipher.wrappedRootState(file) === "whole") {
                const root = this.cipher.unwrapRoot(file, passphrase);
                if (root) {
                    this.source = name;
                    return root;
                }
            }
        }
        return null;
    }

    /**
     * Clear what a tab that died part-way left behind. Only for once the root
     * has opened the vault. It never fails: what stays behind is reported.
     */
    async settle(): Promise<Protection> {
        try {
            if (this.source === NEXT_FILE) {
                await this.promoteNext();
            }
            await this.remove(NEXT_FILE);
            await this.remove(
                this.source === ROOT_FILE ? WRAPPED_FILE : ROOT_FILE,
            );
        } catch (e) {
            console.warn(`could not clear an old vault root: ${String(e)}`);
        }
        return this.protection();
    }

    async protection(): Promise<Protection> {
        if ((await this.read(WRAPPED_FILE)) === null) {
            return "none";
        }
        const raw = await this.read(ROOT_FILE);
        raw?.fill(0);
        return raw === null ? "passphrase" : "incomplete";
    }

    /** Wrap the raw root under `passphrase`, and delete the raw one. */
    async set(passphrase: Uint8Array): Promise<void> {
        if ((await this.protection()) !== "none") {
            throw new Error("the vault already has a passphrase");
        }
        const root = await this.read(ROOT_FILE);
        if (root?.length !== ROOT_BYTES) {
            throw new Error(`${ROOT_FILE} is not the vault root`);
        }
        try {
            await this.writeWrapped(WRAPPED_FILE, root, passphrase);
        } finally {
            root.fill(0);
        }
        this.source = WRAPPED_FILE;
        await this.settle();
    }

    /** `false` when `current` does not open the vault root. */
    async change(current: Uint8Array, next: Uint8Array): Promise<boolean> {
        const root = await this.unlock(current);
        if (!root) {
            return false;
        }
        try {
            if (this.source === NEXT_FILE) {
                // It may be the only whole copy, and is about to be replaced.
                await this.promoteNext();
            }
            await this.writeWrapped(NEXT_FILE, root, next);
        } finally {
            root.fill(0);
        }
        // From here the new passphrase opens the vault whatever happens.
        await this.promoteNext();
        await this.settle();
        return true;
    }

    /**
     * Store the root as it is again. `false` when `current` does not open it.
     */
    async clear(current: Uint8Array): Promise<boolean> {
        const root = await this.unlock(current);
        if (!root) {
            return false;
        }
        try {
            await this.write(ROOT_FILE, root);
        } catch (e) {
            await this.discard(ROOT_FILE);
            throw e;
        } finally {
            root.fill(0);
        }
        // `NEXT_FILE` first: alone, it would still lock the vault.
        await this.remove(NEXT_FILE);
        await this.remove(WRAPPED_FILE);
        this.source = ROOT_FILE;
        return true;
    }

    /** What each wrapped file that exists is. A newer build's is refused. */
    private async wrappedStates(): Promise<string[]> {
        const states: string[] = [];
        for (const name of [WRAPPED_FILE, NEXT_FILE]) {
            const file = await this.read(name);
            if (file) {
                const state = this.cipher.wrappedRootState(file);
                if (state === "newer") {
                    throw new Error(`${name} was written by a newer Sunrise`);
                }
                states.push(state);
            }
        }
        return states;
    }

    /** Write a wrapped file and open it again, or leave none behind. */
    private async writeWrapped(
        name: string,
        root: Uint8Array,
        passphrase: Uint8Array,
    ): Promise<void> {
        try {
            await this.write(name, this.cipher.wrapRoot(root, passphrase));
            const stored = await this.read(name);
            const opened = stored && this.cipher.unwrapRoot(stored, passphrase);
            const same = sameBytes(opened ?? null, root);
            opened?.fill(0);
            if (!same) {
                throw new Error(`${name} does not open`);
            }
        } catch (e) {
            await this.discard(name);
            throw e;
        }
    }

    /** Make `NEXT_FILE` the wrapped file. */
    private async promoteNext(): Promise<void> {
        const next = await this.read(NEXT_FILE);
        if (!next) {
            throw new Error(`${NEXT_FILE} is gone`);
        }
        await this.write(WRAPPED_FILE, next);
        this.source = WRAPPED_FILE;
        await this.remove(NEXT_FILE);
    }

    private async read(name: string): Promise<Uint8Array | null> {
        const file = await (await find(this.dir, name))?.getFile();
        return file ? new Uint8Array(await file.arrayBuffer()) : null;
    }

    /** Write `bytes` as the whole file, and read them back. */
    private async write(name: string, bytes: Uint8Array): Promise<void> {
        const handle = await this.dir.getFileHandle(name, { create: true });
        const access = await handle.createSyncAccessHandle();
        try {
            access.truncate(bytes.length);
            access.write(bytes, { at: 0 });
            access.flush();
        } finally {
            access.close();
        }
        const stored = await this.read(name);
        const same = sameBytes(stored, bytes);
        stored?.fill(0);
        if (!same) {
            throw new Error(`${name} did not store what was written`);
        }
    }

    private async remove(name: string): Promise<void> {
        try {
            await this.dir.removeEntry(name);
        } catch (e) {
            if (!isNotFound(e)) {
                throw e;
            }
        }
    }

    /** `remove`, where an error that is already on its way matters more. */
    private async discard(name: string): Promise<void> {
        await this.remove(name).catch(() => {});
    }
}
