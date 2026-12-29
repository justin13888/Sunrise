---
status: proposed
---

# Android Client

> **Status: proposed. Not yet built; ranked on the roadmap ([`../roadmap.md`](../roadmap.md)).**
> [ADR-0027](../11-adr/0027-v1-self-host-first.md) clause 4 defers Android.
> This document is the design of record for that work, not a description of
> anything that ships.
>
> **What exists in the tree:** the string `"android"` in the device-platform
> allowlist (`crates/sunrise-server/src/api/devices.rs:19#PLATFORMS`,
> `store/devices.rs:79`, `crates/sunrise-relay-client/src/bootstrap.rs:53#DeviceIdentity`) and two
> comments saying Kotlin bindings would be generated when Android arrives
> (`crates/sunrise-core-bindings/src/lib.rs:5`, its `Cargo.toml:10`), and the
> Kotlin smoke build below. No Android source, no Gradle or SDK configuration,
> no Android CI job, no device.
> `.github/workflows/release.yml:893` puts it plainly: "Google Play — there is
> no Android app."
>
> **Why it is not built:** [ADR-0019](../11-adr/0019-swiftui-macos-client.md)
> committed the graphical client to SwiftUI on macOS. A second native client is
> a separate build, a separate store pipeline and a separate QA surface, none of
> which exist.
>
> **What holds regardless:** nothing here constrains current code. The UniFFI seam
> this document assumes is real and is exercised by the macOS app, so the
> starting position for the work is better than the rest of this page implies.

Native Kotlin / Jetpack Compose app. The Sunrise core ships as an `.aar` via UniFFI bindings (JNI under the hood).

Target: Android 10 (API 29) and above. Wear OS support is MAY.

## Why native

- Same reasoning as iOS: deep OS surface use (Quick Settings tile, Glance widgets, Tasker integration, sharing intents).
- WorkManager scheduling for background sync is platform-specific.
- Jetpack Compose gives us a fast UI iteration loop.

## Architecture

```
Compose UI ──▶ ViewModels ──▶ CoreClient (Kotlin wrapper)
                                  │
                                  ▼
                       UniFFI binding (JNI)
                                  │
                                  ▼
                          sunrise-core (Rust .so)
```

### The Kotlin smoke build

The seam's Kotlin half is checked on every push to `master`, nightly and on
dispatch (not on a pull request, #1117), without an emulator,
by CI's `kotlin-smoke` job, which is `mise run kotlin-smoke`
(issue #369). It builds `sunrise-core-bindings` as a Linux `cdylib`, generates
Kotlin from it with `tools/uniffi-bindgen`, compiles that and
`tools/kotlin-smoke/Smoke.kt` against JNA and kotlinx-coroutines, and runs the
program on a JVM. The program opens a fresh vault through the async
`SunriseCore.open` constructor and queries its Inbox.

**What it proves:**

- The generated Kotlin compiles. A seam change Swift accepts and Kotlin does
  not, such as an exported name that shadows a Kotlin type, fails the job.
  Its first run found one: `NoteBlock::List` shadowed `kotlin.collections.List`
  inside `NoteBlock`, and `crates/sunrise-core-bindings/uniffi.toml` renames it
  to `NoteBlock.ItemList` for Kotlin alone.
- JNA loads the library, and the checksum of every exported function matches
  between the generated Kotlin and the library. That is the check that catches
  bindings generated from a different build than the one loaded.
- An async constructor and an async method complete across the seam through
  kotlinx-coroutines, and a SQLCipher vault opens and answers a query.

**What it does not prove:**

- Nothing about Android. No Android target (`aarch64-linux-android` and the
  rest) is compiled, so nothing here shows the core builds against the NDK,
  links against Bionic, or loads under ART. The Android Keystore, WorkManager
  and every surface below are untouched.
- Nothing about the `.aar` packaging this page describes, or about Gradle.
- Only one query of the seam's surface is called. The rest compiles, and
  nothing else about it is shown to work.

## Android-specific surfaces

### Glance widgets (Home screen)

- Today summary, Stream tile, capture button.
- Implemented with Jetpack Glance for App Widgets.
- Bound to a Repository that reads a periodically-refreshed snapshot from the core.

### Quick Settings tile

- Tile labeled "Sunrise: Capture."
- Tap → launches capture sheet directly.
- Present alongside Wi-Fi, Bluetooth, etc.

### Tasker / automation

- Expose Sunrise actions via:
  - **App Actions** (Google's manifest-driven assistant integration).
  - **Tasker plugin** (intent-based; Tasker users compose advanced flows).

### Sharing intents

- Receive `ACTION_SEND` and `ACTION_SEND_MULTIPLE` for text, images, files.
- Captured into Inbox as a task with attached note/file.

### Foreground service for focus

- A persistent notification while in focus mode.
- Avoids being killed by the OS during a session.

### Notifications

- Channels per Stream and per type (reminders, sharing).
- Action buttons: Done, Snooze 1h, Snooze until tomorrow.
- Bundled by Stream when many reminders fire close in time.

### Wear OS (MAY)

- Tile + complication for Today count.
- Voice capture via Wear's voice intent.

## Background sync

- **WorkManager** PeriodicWorkRequest (~15 min cadence) for routine sync.
- **OneTimeWorkRequest** scheduled when an op leaves the outbox while the app is backgrounded, for prompt delivery on next opportunity.
- **Doze / app standby** are respected; we don't try to escape them.

## Push (FCM)

- Content-less data messages.
- `alert` tier for direct-relevance ops (a reminder fired, a sharing action); `silent` tier for background sync.
- On receipt: schedule a high-priority WorkManager task to drain.

## OS keystore

- **Android Keystore** for identity / device private keys.
- On devices with **StrongBox** (hardware-backed, available on most flagships from Pixel 3+): keys are non-extractable.
- Without StrongBox (older or budget devices): fall back to TEE-backed Keystore.
- Without TEE: fall back to a passphrase-derived wrapping key.
- User authentication required to unwrap (biometric or device credential).

## File system

- Vault under `Context.filesDir/sunrise/<account>/`.
- Excluded from cloud backup (`android:allowBackup="false"` for the app data flag, with a `BackupAgent` that filters out vault content).

## Distribution

- Play Store (primary): Android App Bundle.
- F-Droid (secondary, FOSS-only build): no Google services. Push falls back to UnifiedPush. Distribution lag of a few weeks behind Play Store is expected.

## OEM quirks

- **Battery optimization whitelisting**: ask once on first launch (with explanation), document in help. Some OEMs (Xiaomi, Huawei, OnePlus historically) aggressively kill background work; document workarounds and degrade gracefully.
- **Custom skins** that override widget rendering. A skin matrix will be needed;
  none is claimed here. Earlier revisions of this file named five specific
  devices under the heading "Device used in CI / QA", which asserted a test
  estate that has never existed.

## Performance budgets

- Cold start to Today: ≤ 700 ms on Pixel 7 Wi-Fi; ≤ 1100 ms on Pixel 4a / Galaxy A52 Wi-Fi.
- Op apply rate ≥ 5 k/sec on the same.
- Doze-friendly: average background CPU ≤ 20 s/day. WorkManager 15-min cadence is approximate (Doze can extend to ~hourly).
