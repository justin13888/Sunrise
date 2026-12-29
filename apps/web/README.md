# @sunrise/web

The web client: a React + Vite PWA that runs the Rust core, compiled to WebAssembly
([`sunrise-core-wasm`](../../crates/sunrise-core-wasm/README.md)), in a worker over OPFS. It does not
sync yet. Where the browser cannot host the core, it falls back to a `localStorage` stub.

The vault is protected at rest only once the user sets a passphrase, and then only while it is closed
([ADR-0087](../../docs/11-adr/0087-web-vault-passphrase.md)). `src/vault-root.ts` is where its key is
kept. A vault with a passphrase never falls back to the stub.

```bash
mise run web-wasm                       # build the core into public/wasm/
bun run --filter @sunrise/web dev       # dev server
mise run web-e2e                        # Playwright end-to-end tests
```

`?pseudo=accented` or `?pseudo=rtl` on the dev server's address shows the
[pseudo-locale](../../docs/10-cross-cutting/i18n.md#pseudo-locale).

A Cloudflare Pages deploy is wired up (`wrangler.toml`) but not enabled.
