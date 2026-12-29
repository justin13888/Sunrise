/**
 * The web client's bridge to the core (ADR-0055).
 *
 * `loadVault()` runs the real `sunrise-core`, compiled to wasm, in a dedicated
 * worker (`core.worker.ts`) when the browser can host it: workers, OPFS and
 * `navigator.locks`. Where it cannot, or where the worker fails to open the
 * vault (no wasm bundle was built, or OPFS refused a sync access handle), it
 * falls back to a `localStorage` stub with the same surface, so the shell
 * still renders.
 *
 * It never does that to a vault with a passphrase, or to one whose key is
 * gone (ADR-0087). A stub in its place would show an empty list as if the
 * vault were gone, and take new tasks into storage nothing protects. So a
 * vault that is `locked` or `unavailable` says so, and the stub is used only
 * where the page has looked for itself and found neither.
 *
 * Everything below `loadVault` is pure and is what `wasm.test.ts` drives: the
 * call each method makes, and how a reply becomes `Task`s. The calls are the
 * web core's typed ones (`crates/sunrise-core-wasm/src/calls.rs`), so no
 * command or query JSON is spelled here: the page names a call and its
 * argument, and the core builds its own `Command` and `Query`.
 */

import {
    lookForVault,
    type Protection,
    type RootDirectory,
} from "./vault-root";

export type TaskState = "todo" | "in_progress" | "done" | "cancelled";

const TASK_STATES: ReadonlySet<string> = new Set<TaskState>([
    "todo",
    "in_progress",
    "done",
    "cancelled",
]);

/**
 * The state logic and rendering act on. The core sends a state a newer build
 * wrote as its raw string (ADR-0045 §6); like the core, this reads it as
 * `todo`, the open fallback.
 */
export function effectiveTaskState(state: string): TaskState {
    return TASK_STATES.has(state) ? (state as TaskState) : "todo";
}

export interface Task {
    id: string;
    title: string;
    /** A known `TaskState`, or a newer build's state kept verbatim. */
    state: string;
    stream_id: string;
    /** The plan (`planned_at`, ADR-0047), under its wire name. */
    scheduled_at?: string | null;
    /** The hard deadline (`hard_due_at`), under its wire name. */
    due_at?: string | null;
    /** The soft deadline; absent when unset. */
    target_at?: string | null;
}

export interface CoreApi {
    queryToday(): Promise<Task[]>;
    queryInbox(): Promise<Task[]>;
    createTask(title: string): Promise<{ id: string }>;
    completeTask(id: string): Promise<void>;
}

/** The web core's typed calls, by their JS names. */
export type CoreCallName = "createTask" | "completeTask" | "today" | "inbox";

/** What the page asks the worker for: one typed core call. */
export interface CoreRequest {
    id: number;
    call: CoreCallName;
    arg: string | number | null;
}

/**
 * What the page asks the worker about the passphrase. Passphrases cross as
 * UTF-8 bytes, transferred, so the page keeps no copy and the worker can wipe
 * the one there is.
 */
export type PassphraseRequest = { id: number; passphrase: Uint8Array } & (
    | { ask: "unlock" | "set" | "remove" }
    | { ask: "change"; next: Uint8Array }
);

export type WorkerRequest = CoreRequest | PassphraseRequest;

/**
 * `wrong` is a passphrase that does not open the vault root. A `failed` one
 * says what protects the vault now, where that is known.
 */
export type PassphraseOutcome =
    | { kind: "done"; protection: Protection }
    | { kind: "wrong" }
    | { kind: "failed"; reason: string; protection?: Protection };

/** What the worker answers with. */
export type WorkerMessage =
    | { kind: "ready"; protection: Protection }
    | { kind: "locked" }
    | { kind: "failed"; reason: string }
    | { kind: "passphrase"; id: number; outcome: PassphraseOutcome }
    | { kind: "reply"; id: number; ok: true; json: string }
    | { kind: "reply"; id: number; ok: false; error: string };

/**
 * One core call: resolves to what the call answers (an id, nothing, or rows
 * as JSON), rejects with the core's error.
 */
export type CoreCall = (
    call: CoreCallName,
    arg: CoreRequest["arg"],
) => Promise<string>;

/** The passphrase over an open vault. */
export interface PassphraseControl {
    set(passphrase: string): Promise<PassphraseOutcome>;
    change(current: string, next: string): Promise<PassphraseOutcome>;
    remove(current: string): Promise<PassphraseOutcome>;
}

export interface OpenVault {
    kind: "open";
    core: CoreApi;
    protection: Protection;
    passphrase: PassphraseControl;
}

export interface LockedVault {
    kind: "locked";
    /** Resolves to the open vault, or to why it is still locked. */
    unlock(
        passphrase: string,
    ): Promise<OpenVault | Exclude<PassphraseOutcome, { kind: "done" }>>;
}

export type Vault =
    | OpenVault
    | LockedVault
    /** No vault, and none that could be hidden: tasks go to `localStorage`. */
    | { kind: "stub"; core: CoreApi }
    /**
     * There is, or may be, a vault that a stub would hide, and it did not
     * open. `keyless`: its key is gone. `refused`: the browser gives this
     * page no storage. `failed`: anything else, which may pass.
     */
    | {
          kind: "unavailable";
          cause: "failed" | "keyless" | "refused";
          reason: string;
      };

let cached: Promise<Vault> | null = null;

/**
 * Returns the vault. Cached, so every caller shares one worker and one vault,
 * and once it is unlocked finds it so.
 */
export function loadVault(): Promise<Vault> {
    cached ??= openWorkerVault();
    return cached;
}

/** The capabilities the worker path needs, read off `globalThis`. */
export interface WorkerEnv {
    Worker?: unknown;
    navigator?: {
        storage?: { getDirectory?: unknown };
        locks?: unknown;
    };
}

/**
 * Whether this browser can host the worker core: a dedicated worker for the
 * SAHPool VFS, OPFS for the vault, and `navigator.locks` for single-tab
 * ownership.
 */
export function supportsWorkerCore(env: WorkerEnv): boolean {
    return (
        typeof env.Worker === "function" &&
        typeof env.navigator?.storage?.getDirectory === "function" &&
        env.navigator?.locks !== undefined
    );
}

/**
 * The rows `today` and `inbox` answer with, as the core writes them: `id`,
 * `title`, `state` and `stream_id`, nothing else.
 */
export function tasksFromRows(json: string): Task[] {
    const rows = JSON.parse(json) as unknown;
    if (!Array.isArray(rows)) {
        throw new Error(`expected a task list, got ${json.slice(0, 80)}`);
    }
    return rows.map(({ id, title, state, stream_id }: Task) => ({
        id,
        title,
        state,
        stream_id,
    }));
}

/** The `CoreApi` over a core call, however the call is carried. */
export function makeWorkerCore(call: CoreCall, now: () => number): CoreApi {
    return {
        async queryToday() {
            return tasksFromRows(await call("today", now()));
        },
        async queryInbox() {
            return tasksFromRows(await call("inbox", null));
        },
        async createTask(title: string) {
            return { id: await call("createTask", title) };
        },
        async completeTask(id: string) {
            await call("completeTask", id);
        },
    };
}

/**
 * What to show when no worker can open the vault. The stub, but only once the
 * page has looked in OPFS and found nothing it would hide. A browser that has
 * OPFS and will not say (a private window, a storage error) gets no stub
 * either.
 */
async function withoutWorker(env: WorkerEnv, reason: string): Promise<Vault> {
    const storage = env.navigator?.storage as
        | { getDirectory?: () => Promise<RootDirectory> }
        | undefined;
    const look =
        typeof storage?.getDirectory === "function"
            ? await lookForVault(async () => {
                  // Called on `storage`, which the browser insists on.
                  return (await storage.getDirectory?.()) as RootDirectory;
              })
            : "none";
    if (look !== "none") {
        console.warn(`the vault did not open: ${reason}`);
        const cause =
            look === "keyless" || look === "refused" ? look : "failed";
        return { kind: "unavailable", cause, reason };
    }
    console.warn(`web core unavailable, using the stub: ${reason}`);
    return { kind: "stub", core: makeStub() };
}

/**
 * Start the worker and wait for it to open the vault, or to say that it is
 * locked.
 *
 * Waits as long as another tab holds the vault: the worker queues on the
 * lock, and goes on when that tab closes (ADR-0055 §4).
 */
async function openWorkerVault(): Promise<Vault> {
    const env = globalThis as WorkerEnv;
    if (!supportsWorkerCore(env)) {
        // i18n-exempt: a diagnostic, shown inside `vault.unavailable_reason`
        return withoutWorker(env, "this browser cannot host the core");
    }
    const worker = new Worker(new URL("./core.worker.ts", import.meta.url), {
        type: "module",
    });
    const calls = new Map<
        number,
        { resolve: (json: string) => void; reject: (e: Error) => void }
    >();
    const asked = new Map<number, (outcome: PassphraseOutcome) => void>();
    type Opening = Extract<
        WorkerMessage,
        { kind: "ready" | "locked" | "failed" }
    >;
    const opening = await new Promise<Opening>((resolve) => {
        worker.addEventListener("error", (event) => {
            // Before the worker has said anything this is the answer; after
            // it, no reply is coming for what is in flight, so say so rather
            // than hang.
            // i18n-exempt: a diagnostic, as above
            const reason = `web core worker: ${event.message}`;
            resolve({ kind: "failed", reason });
            for (const waiter of calls.values()) {
                waiter.reject(new Error(reason));
            }
            calls.clear();
            for (const answer of asked.values()) {
                answer({ kind: "failed", reason });
            }
            asked.clear();
        });
        worker.addEventListener(
            "message",
            (event: MessageEvent<WorkerMessage>) => {
                const msg = event.data;
                if (msg.kind === "passphrase") {
                    asked.get(msg.id)?.(msg.outcome);
                    asked.delete(msg.id);
                } else if (msg.kind !== "reply") {
                    resolve(msg);
                } else {
                    const waiter = calls.get(msg.id);
                    calls.delete(msg.id);
                    if (msg.ok) {
                        waiter?.resolve(msg.json);
                    } else {
                        waiter?.reject(new Error(msg.error));
                    }
                }
            },
        );
    });
    if (opening.kind === "failed") {
        worker.terminate();
        return withoutWorker(env, opening.reason);
    }

    let next = 0;
    const call: CoreCall = (name, arg) =>
        new Promise((resolve, reject) => {
            const id = next++;
            calls.set(id, { resolve, reject });
            worker.postMessage({ id, call: name, arg } satisfies CoreRequest);
        });
    const utf8 = new TextEncoder();
    const ask = (
        name: PassphraseRequest["ask"],
        current: string,
        changed = "",
    ): Promise<PassphraseOutcome> =>
        new Promise((resolve) => {
            const id = next++;
            asked.set(id, resolve);
            const passphrase = utf8.encode(current);
            const changedTo = utf8.encode(changed);
            const request: PassphraseRequest =
                name === "change"
                    ? { id, ask: name, passphrase, next: changedTo }
                    : { id, ask: name, passphrase };
            const moved = [passphrase.buffer];
            if (name === "change") {
                moved.push(changedTo.buffer);
            }
            worker.postMessage(request, moved);
        });
    const opened = (protection: Protection): OpenVault => ({
        kind: "open",
        core: makeWorkerCore(call, Date.now),
        protection,
        passphrase: {
            set: (passphrase) => ask("set", passphrase),
            change: (current, changed) => ask("change", current, changed),
            remove: (current) => ask("remove", current),
        },
    });
    if (opening.kind === "ready") {
        return opened(opening.protection);
    }
    return {
        kind: "locked",
        async unlock(passphrase) {
            const outcome = await ask("unlock", passphrase);
            if (outcome.kind !== "done") {
                return outcome;
            }
            const vault = opened(outcome.protection);
            cached = Promise.resolve(vault);
            return vault;
        },
    };
}

/**
 * The stand-in when there is no core: a list in `localStorage`, so capture
 * still works and the shell renders.
 *
 * It has no Today. Which tasks are on Today — scheduled, due or overdue,
 * read in the reader's zone — is the core's decision, and a stub that
 * guessed it would show a list the real one disagrees with the moment the
 * core loads. Today is empty here; the Inbox holds what was captured.
 */
function makeStub(): CoreApi {
    const KEY = "sunrise-web-stub-tasks-v1";
    function read(): Task[] {
        try {
            const raw = localStorage.getItem(KEY);
            return raw ? (JSON.parse(raw) as Task[]) : [];
        } catch {
            return [];
        }
    }
    function write(t: Task[]) {
        localStorage.setItem(KEY, JSON.stringify(t));
    }
    return {
        async queryToday() {
            return [];
        },
        async queryInbox() {
            return read();
        },
        async createTask(title: string) {
            const tasks = read();
            const id = `tsk_${Date.now()}_${Math.random().toString(36).slice(2, 8)}`;
            tasks.push({ id, title, state: "todo", stream_id: "str_inbox" });
            write(tasks);
            return { id };
        },
        async completeTask(id: string) {
            const tasks = read().map((t) =>
                t.id === id ? { ...t, state: "done" as const } : t,
            );
            write(tasks);
        },
    };
}
