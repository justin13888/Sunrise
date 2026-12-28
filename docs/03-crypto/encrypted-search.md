---
status: accepted
---

# Encrypted Search

Search runs **entirely on-device** against the decrypted vault. The server never sees queries, query strings, results, or index contents. There is no Searchable Symmetric Encryption (SSE) component.

## Decision

- **Index:** SQLite FTS5 inside the encrypted vault DB (which is itself encrypted by SQLCipher; see [`../04-storage/local-database.md`](../04-storage/local-database.md) for the chosen cipher and KDF). FTS5 inherits the vault's at-rest protection, which on the web takes a passphrase ([below](#web-client-constraints)).
- **Sources indexed:** [`../08-features/search.md`](../08-features/search.md) §What is indexed is the list of record.
- **Tokenizers:** two indexes, words (`unicode61 remove_diacritics 2`, with Porter stemming when the content language is English) and trigrams ([ADR-0052](../11-adr/0052-search-v2.md)).
- **Refresh:** on every committed op affecting an indexed field, the FTS row is updated in the same SQL transaction that applies the op.

### Changing the content language

The stemmer follows the vault's `search.content_language` preference, which syncs,
so every device stems alike. Changing it re-tokenizes the word index in the
background, a batch at a time, and search keeps working meanwhile
([`../08-features/search.md`](../08-features/search.md)).

## Why not server-side encrypted search

- Searchable Symmetric Encryption schemes leak access patterns (which document was opened) and are weaker than plain AEAD.
- The full vault fits on each device for the user shape we target (10k tasks ≈ tens of MB).
- Mobile devices have ample CPU and disk for FTS5.

## Cross-device consistency

Each device builds and maintains its own FTS5 index from its own decrypted op log. **Indexes are not synced.** Search results may differ briefly across devices while ops are propagating; this is acceptable.

## Search affordances

- **Free-text** — default tokenized FTS over indexed fields.
- **Facets** — `stream:`, `context:`, `priority:`, `state:`, `due:before:`, `created:after:`, etc., parsed at the UI layer into structured filters that compose with the FTS match.
- **Saved searches** — the saved query string is itself synced (in vault-meta); results are re-computed locally.

## Cold-start budgets

When a new device pairs in:

1. Pull encrypted op log from the relay.
2. Decrypt and apply ops to local state.
3. Build the FTS index incrementally as ops are applied (single SQL transaction per op batch).

For a 10 000-task vault on the platform performance baselines defined in [`../10-cross-cutting/performance-budgets.md`](../10-cross-cutting/performance-budgets.md):

- Mobile (Pixel 7 / iPhone 13 baseline): ≤ 30 s wall time end-to-end.
- Desktop (M1 / Ryzen 5 5600 baseline): ≤ 10 s.

## Web client constraints

The web client runs the same core and the same FTS5 index over `sqlite-wasm-rs`, built with SQLCipher and persisted in OPFS ([`../07-clients/web.md`](../07-clients/web.md) §SQLite in the browser). **The index is safe at rest there only under a passphrase**, and while the vault is closed: without one the key to the database lies unprotected beside it ([ADR-0087](../11-adr/0087-web-vault-passphrase.md)). Where the browser has no OPFS the page falls back to a `localStorage` stub that has no index; where it has OPFS and refuses it, as some private windows do, the page says that the vault cannot be opened. No web screen searches yet.

## Attachments and search

- Filename and user-set caption are indexed.
- Document text extraction (PDF, OCR, etc.) is **not implemented**. If shipped later, extraction runs on-device and produces additional ops that flow through the normal indexing path; nothing about extraction touches the server.

## Privacy boundary

- Search history is not persisted by default. A "remember recent searches" preference defaults to off.
- A user export ("export my data") includes vault content; it does NOT include FTS index files. Search history if enabled is included only when explicitly chosen in the export dialog.

## Out of scope

Side-channel observation by an attacker with screen access (over-the-shoulder, screen recording) is not a defense target.
