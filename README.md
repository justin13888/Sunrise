# Sunrise

**Languages:** English · [Translating Sunrise](#translating-sunrise)

Sunrise is an open-source daily routine app that helps you focus on what matters. It aims to be accessible, available on all major desktop and mobile platforms, open source, and built with performant technologies.

> **Status:** Sunrise is close to its first alpha since the rewrite. Current focus: the Apple apps and UX refinement.

<!-- TODO: Add screenshot and demo link -->

## Why Sunrise?

Everybody has their own way to stay organized. Sunrise gives you simple, well-thought-out tools, for free. Self-host to keep control of your data, contribute to the open-source codebase to add features, and give feedback to help everyone else.

## Features

- **Local-first & end-to-end encrypted**: your data lives on your devices and never leaves them unencrypted.
- **Offline-first sync that converges**: every change is saved locally first and synced as an encrypted operation. Concurrent edits on different devices resolve the same way everywhere, even when a device's clock is wrong.
- **Self-hostable sync relay**: run your own server from a Docker image or a Helm chart ([self-hosting guide](docs/06-server/self-hosting.md)). The relay only ever sees ciphertext.
- **Native apps**: SwiftUI apps for **macOS** and **iOS/iPadOS**. Android and the web are planned.
- **Scriptable**: the `sunrise` CLI captures, edits, defers, triages, reviews, exports and syncs from a shell, a cron job or over SSH. Each vault is a separate account with its own key, so one machine can hold several.
- **Routines with recurrence**: DST-aware recurring routines written in plain English (`every 2 weeks on tue`, `weekdays`, `monthly on the last day`).
- **Calendar interchange**: import and export `.ics` files from the CLI or the macOS app, so time blocks move in and out of any calendar app. Re-importing a file updates what it already created instead of duplicating it, and anything Sunrise cannot represent is reported rather than silently dropped.

## Architecture

Sunrise is a shared, deterministic **Rust core** (`crates/`) with thin **clients** on top: the `sunrise` CLI, the SwiftUI apps in `apps/apple` (linked through UniFFI), and a web app in `apps/web` that runs the core as WebAssembly. The core owns the domain, storage, crypto and sync, so every client behaves the same and the logic can be tested deterministically in isolation. Each component has its own README with its scope.

## Development

### Prerequisites

- [mise](https://mise.jdx.dev): tool versions and every project task (`mise.toml`; `mise tasks` lists them)
- [Bun](https://bun.sh): JS/TS package manager and runtime
- [Rust](https://rustup.rs): `rust-toolchain.toml` selects the toolchain

The Apple apps also need Xcode and a few extra tools; see [`apps/apple`](apps/apple/README.md).

### Getting started

```bash
mise install      # the pinned tools (Node, hk, SwiftLint on macOS)
mise run setup    # bun install + git hooks
mise run validate # JS/TS: Biome CI, typecheck, coverage
mise run rust-test
```

Run `mise install` first. The JS tests need the pinned Node, and under Bun alone some of them fail.

To try the core from a shell, see the [`sunrise` CLI](crates/sunrise-cli/README.md).

### Hooks and CI

Git hooks are managed by [hk](https://hk.jdx.dev) in `hk.pkl`, which only calls mise tasks. Pre-commit fixes and lints what is staged. Pre-push runs the lint and typecheck gates over the whole tree but no tests. Run the tests a change reaches with `mise run test-changed` and `mise run rust-test-changed`, or everything with `mise run pre-push`.

Pull requests run only the fast checks in CI. The full test suites, including the Apple jobs, run after the merge on `master`, nightly, and on demand.

### Documentation

[`docs/`](docs/README.md) holds the design docs and is also published as a site by [`apps/docs`](apps/docs/README.md).

### Releasing

A release is cut by pushing a version tag; [`docs/07-clients/releasing.md`](docs/07-clients/releasing.md#two-version-trains) describes the process.

## Translating Sunrise

Every user-visible string lives in one catalog, [`i18n/en.toml`](i18n/en.toml),
as ICU MessageFormat with CLDR plural rules; the Apple apps, the web client, the
CLI and the docs site read it through generated bindings
([`docs/10-cross-cutting/i18n.md`](docs/10-cross-cutting/i18n.md),
[ADR-0054](docs/11-adr/0054-string-catalog-pipeline.md)). English is the only
language shipped, and community translations are accepted once a surface is
stable.

- **The apps and the CLI:** copy the keys you are translating from
  `i18n/en.toml` into `i18n/<locale>.toml` (`pl.toml`, `pt-BR.toml`), then run
  `mise run i18n` and `mise run i18n-plurals <locale>`. A key you leave out
  falls back to English. The check fails a plural that is missing one of your
  language's CLDR categories.
- **The docs site:** a translated page lives at `docs/<locale>/…`, mirroring the
  English path.
- **This README:** a translation is `README.<locale>.md` beside it, linked from
  the **Languages** line at the top.

## License

Sunrise is licensed under the [AGPL-3.0 License](LICENSE).
