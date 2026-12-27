# sunrise-core-wasm

The web client's wasm-bindgen seam over `sunrise-core`, with SQLite in OPFS. `mise run web-wasm` builds it into `apps/web`.

`src/passphrase.rs` wraps and unwraps the vault root under a passphrase ([ADR-0087](../../docs/11-adr/0087-web-vault-passphrase.md)); the worker in `apps/web` keeps the file.
