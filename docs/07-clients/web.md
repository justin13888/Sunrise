---
status: accepted
---

# Web Client

A React (TS) PWA running the Sunrise core compiled to WebAssembly. Offline-capable; installable; runs without a browser session-by-session.

> **Status — the WASM core runs, locally
> ([ADR-0055](../11-adr/0055-web-wasm-core.md)), and a vault is protected at rest
> only where the user sets a passphrase
> ([ADR-0087](../11-adr/0087-web-vault-passphrase.md)); deployable to Cloudflare
> Pages, and not yet deployed
> ([#11](https://github.com/justin13888/Sunrise/issues/11)).**
> `crates/sunrise-core-wasm` compiles `sunrise-core` to `wasm32-unknown-unknown`
> and exposes it as JSON in, JSON out, beside the four typed calls the page
> makes (`createTask`, `completeTask`, `today`, `inbox`;
> `crates/sunrise-core-wasm/src/calls.rs`), so the page spells no command or
> query JSON itself. `apps/web/src/core.worker.ts` runs it in a
> dedicated worker over the OPFS `SyncAccessHandle` pool VFS, and
> `apps/web/src/wasm.ts`'s `loadVault()` uses it where the browser has workers,
> OPFS and `navigator.locks`, falling back to the `localStorage` stub elsewhere
> or when no bundle was built (`mise run web-wasm`), but never where a vault has,
> or may have, a passphrase (§Authentication unlock). The stub keeps captured tasks
> in an Inbox and has no Today: which tasks are on Today is the core's decision,
> and a stub that guessed it would disagree with the core the moment it loads. The `web-pages` job in
> `.github/workflows/release.yml` deploys it on an `app-v*` tag once the Pages project
> and its secrets exist, and deploys nothing until then (§Self-host vs managed
> cloud).
>
> What the architecture below describes and the build does not yet do:
>
> - **Sync.** The worker opens a local vault only; the SSE transport is
>   native-only. The server to sync with is already chosen
>   (§Self-host vs managed cloud); nothing reads it yet.
> - **Attachments.** The blob store is `std::fs`, which the wasm target lacks;
>   adding one fails with an error.
> - **Read-only tabs.** One tab holds the vault; another waits for it rather
>   than showing a read-only view.
> - **Pairing and recovery.** Neither flow exists: every web vault is its own
>   account, and clearing the origin's storage, or forgetting its passphrase,
>   loses it.

## Targets

- Latest Chrome, Edge, Safari, Firefox; one major version back supported (best-effort).
- Mobile Safari and Mobile Chrome are first-class targets (the web app is a real fallback when the user can't install a native app).

## Architecture

```
React UI ──▶ Web Worker (sunrise-core WASM)
                │
                ▼ via OPFS
         vault.db (sqlite-wasm) + blob chunks
                │
                ▼ via SSE (down) + typed POST (up), ADR-0023
            Sync server
```

## Web-specific concerns

### Storage

- **OPFS (Origin Private File System)** for the vault DB and blob chunks. Reliable, large quota, not user-deletable from "Clear browsing data" in most browsers (per-origin behavior varies).
- **IndexedDB** as a fallback for browsers without OPFS.
- **`localStorage` is never used** for anything sensitive (session cache only, < 5 KB).

#### OPFS quota handling

- Storage usage = sum of OPFS file sizes under `sunrise/`. Computed via `navigator.storage.estimate()` (browser-reported) and a recursive `getDirectoryHandle().values()` walk for our own accounting.
- Warn at 80% of `quota`; block writes at 95%. **The code is unallocated:** `STORAGE_QUOTA_EXCEEDED` was removed from the registry with ADR-0027 and its id is burned, so a browser-local storage cap needs a new one before this can be built.

### SQLite in the browser

- `sqlite-wasm-rs` (SQLCipher's SQLite compiled for `wasm32-unknown-unknown`, FTS5 included), bound by `rusqlite`'s `ffi-sqlite-wasm-rs`, so the core's storage layer runs unchanged; persisted through `sqlite-wasm-vfs`'s OPFS `SyncAccessHandle` pool, which needs a dedicated worker ([ADR-0055](../11-adr/0055-web-wasm-core.md)). Synchronous inside the worker; the page reaches it by message only. Not `wa-sqlite`: a second SQLite would put the storage layer behind a different API on one platform.
- We are not using the browser's built-in WebSQL or any other sync API.

### Service Worker

- Caches the app shell for offline launch.
- Receives Web Push and posts a message to the active tab (or wakes a hidden tab to drain sync).
- Coordinates background fetch where supported (Chrome) for initial sync resumption.

### Web Crypto API

We use Web Crypto for **TLS-relevant operations and basic primitives** but **not** for our crypto core — that's in the WASM bundle (RustCrypto + ChaCha + BLAKE3) for consistency with native clients.

Argon2id runs in WASM, once for each unlock of a vault with a passphrase. Tradeoff: slower than native, but consistent and side-channel-aware.

#### Argon2id WASM perf budget

- Target: ≤ 2 s on a 2022-class laptop, ≤ 5 s on a 2020-class phone browser.
- *Not built:* calibration on first unlock; if > 5 s, surface "Recovery is slow on this browser" notice.

### Multi-tab handling

Two open tabs sharing a vault would otherwise corrupt SQLite. Solution:

- **Web Lock API** (`navigator.locks`) acquires an exclusive lock for the writer tab. *Built:* the core worker takes `sunrise-vault` before it reads the vault's key or opens the vault, and holds it for its lifetime, locked or open. It is also what keeps two tabs from setting or changing the passphrase at once.
- Other tabs become read-only views, listening via `BroadcastChannel` for change notifications. *Not built:* another tab's worker waits on the lock instead.
- The writer tab can transfer the lock if it closes. *Built:* a waiting tab opens the vault the moment the holder closes.

### Limitations vs native

| Limitation | Mitigation |
|---|---|
| No global hotkey (browser-scoped only) | Browser extension companion (separate spec; not built) |
| No background sync without Service Worker tricks; no guaranteed background time | Periodic Background Sync API where available; otherwise sync on tab focus |
| Reduced clipboard / drag-and-drop privileges | Use modern Clipboard API; permissions prompt as needed |
| Push only via Web Push (VAPID); no APNs/FCM directly | Use Web Push; iOS Safari supports it (16.4+) |
| OPFS has different quota policies per browser | Show storage usage in settings; warn at 80% |
| Private browsing: no persistent storage | Detect; warn user that data won't persist; fall back to in-memory only |

### Installable PWA

- Manifest with name, icons, themes.
- Standalone display mode.
- "Add to Home Screen" first-class.
- App-launch routing handled by the Service Worker.

### URL handling

- App routes use the History API.
- Deep links: `app.sunrise.example/capture?text=…` works in browser and as PWA.
- `share_target` declared in the manifest so the user can share to the PWA from other apps.

#### Deep-link service-worker timing

Deep links arriving before the Service Worker is ready are queued in `localStorage.deeplink_queue` (max 8 entries, FIFO) and replayed on the first SW-activated event. Entries older than 5 minutes are discarded.

### Authentication unlock

A browser gives a page no OS keystore, so the vault root, the key to the
database, is kept in OPFS beside it. The user can set a passphrase that wraps it
([ADR-0087](../11-adr/0087-web-vault-passphrase.md) has the reasons and the
rules).

*Built* (`apps/web/src/vault-root.ts`, `UnlockScreen.tsx`,
`PassphraseSettings.tsx`):

| | Without a passphrase, the default | With one |
|---|---|---|
| Stored | the root as it is | the root under an Argon2id key; neither the passphrase nor the root |
| Opening the page | opens the vault, with a notice that nothing protects it | asks for the passphrase |
| Someone with a copy of the browser profile | reads the vault | has to guess the passphrase, offline |

- **What it does not protect:** a vault that is open in a tab, from whoever uses
  the tab or from script on the origin; the key's old, unprotected bytes, which
  may be recoverable from the disk and still open the vault, because setting a
  passphrase does not change the key; an older copy of the profile, from whoever
  knows the passphrase it had, because changing the passphrase does not change
  the key either; and a passphrase the browser saved, which is
  in the profile.
- **A forgotten passphrase loses the vault.** There is no reset.
- It is set, changed and removed in the settings view; changing and removing ask
  for the current one. The page wants 12 characters or more.
- **Nothing remembers it.** There is no "remember on this device" and no idle
  lock: closing the tab locks the vault, and opening it asks again.
- **Locked, a wrong passphrase and a vault that will not open are states of their
  own.** The `localStorage` stub never stands in for a vault that has, or may
  have, a passphrase, whatever failed, nor for a database whose key is gone. That
  one says that the key is missing, and no new key is made. A browser that gives
  the page no storage, as some private windows do, is told what helps there.

### Performance budgets

- First paint: ≤2s on a 4G connection, cold cache.
- Interactive: ≤3s.
- Time to "Today rendered": ≤4s on cold cache; ≤500ms on warm cache.

### Self-host vs managed cloud

The web client connects to whatever relay its browser has chosen, so one deployment of the static assets serves every self-hosted relay. There is one server shape, self-host ([ADR-0027](../11-adr/0027-v1-self-host-first.md)), so there is no managed alternative to choose between.

*Built* (`apps/web/src/server-url.ts`). The relay is a run-time, per-browser setting, never baked into a deployment. It is an origin — `https`, no path; `http` only on loopback, since an `https` page cannot reach anything else over `http` — by the rule every client shares (`sunrise_client_core::relay_url`; the TypeScript restatement and the Rust rule are both tested against `crates/sunrise-client-core/vectors/relay-url.json`, and the web core exports the Rust one as `checkRelayUrl`). It is resolved in this order:

1. **The stored choice**, in `localStorage`. A relay URL is not sensitive: the relay sees ciphertext only.
2. **A link**, `?server=https://relay.example` on the app's address — how an operator points a user at their relay. Followed only while nothing is stored, then stored, and taken off the address. A link to a different relay than the stored one is not followed at start-up (a console warning says so): a link must not move a user onto another relay without anything on screen saying so, and the settings view below is where it is offered.
3. **The build default**, `SUNRISE_WEB_DEFAULT_SERVER_URL` at build time — for an operator hosting the app for their own relay. Not stored, so a rebuilt default reaches every browser that never chose. Only `SUNRISE_WEB_*` variables reach the bundle (`envPrefix`), and all of them are public.

*Built* (`apps/web/src/server-settings.ts`, rendered by `ServerSettings.tsx`). The settings view shows the relay in use and where it came from, accepts a new one through the same rule, and asks before a stored relay is replaced. A link the start-up read ignored for naming a different relay is offered there behind the same confirmation, so following an operator's link onto another relay is one deliberate tap rather than clearing the site's data. "Forget this server" removes only the stored choice — the build default applies again, if there is one — and never touches the vault. A browser that refuses the write keeps the choice for the visit and says so.

*Not built.* Nothing reads the setting until the web core syncs. There is no "settings handshake" protocol beyond the link.

*Deploy.* `apps/web/wrangler.toml` names the Cloudflare Pages project (`sunrise-web`) and its output directory. The `web-pages` job in `.github/workflows/release.yml` builds the core bundle and the client on a tag and deploys them — a prerelease to the `prerelease` preview alias — once the owner has created the project (`bunx wrangler pages project create sunrise-web --production-branch master`) and the `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` secrets. Until then it deploys nothing and says so in the job summary, which is the intended state while a deployed copy has no relay to reach. `ci.yml`'s `web-build` job builds the client on every push.

## What about the browser as a *capture* tool?

A browser extension (separate codebase, smaller scope) gives us:

- Global keyboard shortcut.
- "Send page to Sunrise" action.
- Selection-to-task command.

Not built.
