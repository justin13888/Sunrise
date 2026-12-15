# @sunrise/web

The web client: a React + Vite PWA that runs the Rust core, compiled to WebAssembly
([`sunrise-core-wasm`](../../crates/sunrise-core-wasm/README.md)), in a worker over OPFS. It does not
sync yet. Where the browser cannot host the core, it falls back to a `localStorage` stub.

```bash
mise run web-wasm                       # build the core into public/wasm/
bun run --filter @sunrise/web dev       # dev server
mise run web-e2e                        # Playwright end-to-end tests
```

A Cloudflare Pages deploy is wired up (`wrangler.toml`) but not enabled.
