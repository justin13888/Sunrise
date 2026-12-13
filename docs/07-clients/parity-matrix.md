---
status: accepted
---

# Client Feature Parity Matrix

Marks: **MUST** = part of the parity target for that client's **device class**;
**SHOULD** = worth building once the class's MUSTs are met; **MAY** = optional;
**N/A** = does not apply on the platform. Sunrise has no product release to gate
on: it stays at v0.x ([ADR-0042](../11-adr/0042-v0-forever.md)). An unmet mark is
therefore a ranked issue on the [roadmap](../roadmap.md), not a release gate or
a deferral.

> **The marks are requirement levels, not status.** A MUST says "a client of
> this class is not at parity without this"; it does not claim the capability
> exists today. The [status audit](#status-audit) below is the separate,
> measured record of what is actually reachable from a running binary, and it is
> the one to read if the question is "is it built yet". Keeping the two apart is
> deliberate: a requirement edited to match the tree stops being a requirement.

**Device classes and parity.** Every client belongs to one class, and all
clients in a class carry the **same marks**:

| Class | Clients | Status |
|---|---|---|
| Desktop | macOS; Windows and Linux when built | macOS built |
| Phone / tablet | iOS / iPadOS; Android when built | iOS built |
| CLI | `sunrise` | built |
| Web | browser client | wasm core over OPFS, no sync ([ADR-0055](../11-adr/0055-web-wasm-core.md)) |

macOS leads: a capability is firmed up on the desktop first, then moved into the
narrower phone form factor, where iOS carries MUSTs on the same terms as macOS.
The phone/tablet marks started as SHOULDs under [ADR-0028](../11-adr/0028-ios-is-a-v1-client.md);
ADR-0042 made them MUSTs. A later platform in a class (Windows, Linux, Android)
inherits its class's column in full, and its gaps are ranked issues. The
portability CI that keeps those clients reachable is tracked in [#369](https://github.com/justin13888/Sunrise/issues/369). The
**TUI** was removed by [ADR-0019](../11-adr/0019-swiftui-macos-client.md); its
column is kept so the table records what was withdrawn rather than quietly
losing it.

| Capability | macOS | CLI | iOS | Android | Web | TUI |
|---|---|---|---|---|---|---|
| | *desktop* | *CLI* | *phone / tablet* | *phone / tablet, not built* | *web, local core, not graded* | *removed* |
| Read/write tasks | MUST | MUST | MUST | — | — | — |
| Streams, contexts, routines | MUST | MUST (read + capture) | MUST | — | — | — |
| Today / Inbox / Stream views | MUST | MUST (list form) | MUST | — | — | — |
| Upcoming (7 / 14 / 30 days, no-date lane) | MUST | MUST (list form) | MUST | — | — | — |
| Focus mode | MUST | MUST (`next`, `focus <id>`) | MUST | — | — | — |
| Time-blocking on calendar grid | MUST | N/A | MUST | — | — | — |
| Notes (rich text) | MUST (a Task's `body`; scope per [ADR-0020](../11-adr/0020-v1-must-demotions.md)) | MAY | MUST (a Task's `body`; scope per [ADR-0020](../11-adr/0020-v1-must-demotions.md)) | — | — | — |
| Attachments — view image/PDF | MUST | N/A | MUST | — | — | — |
| Attachments — upload | MUST | MAY | MUST | — | — | — |
| Search (FTS) | MUST | MUST | MUST | — | — | — |
| Saved searches / views | MUST | MAY | MUST | — | — | — |
| Keyboard navigation | MUST (full) | N/A (non-interactive) | MUST (iPad with an attached keyboard: the desktop set; iPhone: the list keymap) | — | — | — |
| Drag-and-drop | MUST | N/A | MUST (long-press) | — | — | — |
| Quick capture (global hotkey / system surface) | MUST (global hotkey, menu bar) | MUST (`sunrise capture`) | MUST (capture sheet, inline bar, App Shortcut) | — | — | — |
| Reminders / scheduled local notifications | MUST | N/A (one-shot process) | MUST | — | — | — |
| Multi-account | MUST | MUST (`SUNRISE_VAULT`) | MUST | — | — | — |
| Pairing — scan QR | MUST (camera or paste) | MAY (manual code entry) | MUST (camera or paste) | — | — | — |
| Pairing — show QR | MUST | MAY (ASCII QR) | MUST | — | — | — |
| Sharing — accept invite | MUST ([#133](https://github.com/justin13888/Sunrise/issues/133)) | MAY | MUST ([#133](https://github.com/justin13888/Sunrise/issues/133)) | — | — | — |
| Sharing — view shared stream as editor | MUST ([#133](https://github.com/justin13888/Sunrise/issues/133)) | MUST ([#133](https://github.com/justin13888/Sunrise/issues/133)) | MUST ([#133](https://github.com/justin13888/Sunrise/issues/133)) | — | — | — |
| Calendar integration (Google, Microsoft, CalDAV; read and write) | MUST ([#924](https://github.com/justin13888/Sunrise/issues/924)) | MAY | MUST ([#924](https://github.com/justin13888/Sunrise/issues/924)) | — | — | — |
| iCal import / export | MUST | MUST | MUST | — | — | — |
| Background sync | MUST (while running) | N/A (`sync --once` for cron) | MUST (frontmost, refresh task, silent push) | — | — | — |
| Menu bar | MUST | N/A | N/A | — | — | — |
| Lock screen / home screen widget | MUST (Notification Center widget, [#14](https://github.com/justin13888/Sunrise/issues/14)) | N/A | MUST ([#14](https://github.com/justin13888/Sunrise/issues/14)) | — | — | — |
| Watch app | N/A | N/A | MAY | — | — | — |
| OS automation surface (App Intents / Shortcuts) | MUST | MUST (the CLI *is* one) | MUST | — | — | — |
| Vim-style modal navigation | SHOULD (opt-in) | N/A | MUST (opt-in; attached keyboard) | — | — | — |
| Mouse | MUST | N/A | MAY (iPadOS pointer) | — | — | — |
| Touch | MAY | N/A | MUST | — | — | — |
| Print / PDF export | SHOULD | MAY (`export`) | MAY | — | — | — |
| First-run pairing | MUST | SHOULD | MUST | — | — | — |

## Scoping history (ADR-0020, amended by ADR-0042)

[ADR-0020](../11-adr/0020-v1-must-demotions.md) once took five cells out of a
release definition: four lost a MUST and one kept it with a scope note. There is
no release definition any more ([ADR-0042](../11-adr/0042-v0-forever.md)), so
the three demoted capabilities, **sharing** (two rows) and **calendar
integration**, are MUSTs again and sit on the [roadmap](../roadmap.md) as
[#133](https://github.com/justin13888/Sunrise/issues/133) and [#924](https://github.com/justin13888/Sunrise/issues/924). They are unmet, and the
audit below says so. The reasoning ADR-0020 recorded about *why* each is hard
still stands, and is kept here:

- **Sharing — accept invite** and **Sharing — view shared stream as
  editor.** The crypto and domain designs are
  specified in full and the underlying primitives are frozen and tested. The
  core emits and folds a viewer `share_grant` op to a `Person` and re-seals it
  on every rotation ([#1318](https://github.com/justin13888/Sunrise/issues/1318)),
  and ends a share by `share_revoke` or `share_decline`
  ([#1325](https://github.com/justin13888/Sunrise/issues/1325)). The CLI
  offers a share and accepts one (`sunrise share`, `sunrise accept`,
  [#1333](https://github.com/justin13888/Sunrise/issues/1333)), and the Apple
  app accepts one from its accept sheet, lists it in Settings and declines it
  ([#1338](https://github.com/justin13888/Sunrise/issues/1338)). Nothing
  reads or writes the `persons` table and no other client offers a share.
  Sync reads an accepted Stream through its relay grant
  ([#1341](https://github.com/justin13888/Sunrise/issues/1341); a gap, blobs
  and the replica's rebuild
  [#1343](https://github.com/justin13888/Sunrise/issues/1343)), and only the
  CLI shows what it read (`sunrise share tasks`). Core applies
  what it reads in a replica of the recipient's own and the CLI lists it
  ([#1337](https://github.com/justin13888/Sunrise/issues/1337)); the Stream
  carries what a recipient verifies and keys it with
  ([#1336](https://github.com/justin13888/Sunrise/issues/1336)). Closing it is a
  second, security-critical epic — a sharing model that is almost right in an
  end-to-end-encrypted product is a vulnerability, not a partial feature.
- **Calendar integration.** Only the Google client logic exists, with no
  consumer: the event types (`crates/sunrise-integrations/src/gcal/mod.rs`),
  the OAuth flow and stored credential
  (`crates/sunrise-integrations/src/gcal/oauth.rs`), and the transport trait
  and change detection (`crates/sunrise-integrations/src/gcal/poll.rs`). The
  design is now read and write on Google, Microsoft and CalDAV with per-device
  OAuth ([ADR-0071](../11-adr/0071-calendar-read-write-through-synced-intents.md)).
- **Notes (rich text)** (macOS) stays a **MUST**, and it is now **met** — this is
  a scope clarification, not a deferral. The row means a **Task's `body`**:
  persisted, FTS-indexed, and editable across the seam as structured blocks
  rather than as bytes the client parses. It does **not** mean the free-standing
  `Note` entity (specified, never wired), and it does not mean collaborative
  text — a body merges as one last-writer-wins unit
  ([ADR-0014](../11-adr/0014-entity-level-lww-merge.md)), so two devices editing
  one body concurrently leave one survivor, not a merge.

  The editor shipped with a safety interlock worth naming here, because it is
  what keeps the LWW rule from being lossy in the ordinary case: the domain
  codec reports a `Fidelity`, computed by **re-encoding the decoded blocks and
  comparing bytes**. A body this build cannot reproduce exactly is rendered
  **read-only** instead of being rewritten, so an editor that does not
  understand a future block shape cannot silently flatten it on the next save.

## Status audit

Measured on `master` by tracing each
capability from a
**user-reachable surface** — a view something presents, a menu command, a
subcommand, an OS entry point — down to a real seam or core call. A file that
compiles is not evidence; an unreachable correct implementation counts as unmet,
which is the whole point of grading this way.

Verdicts: **met** / **partial** (reachable, narrower than the row) / **unmet**.
A verdict carrying a parenthetical qualifier — `met *(paste half)*` and its
kind — is a **met**. The row's requirement is discharged; the qualifier is a
scope note recording which part of the specified capability the reachable
surface covers, so that the narrowness never has to be re-derived. It is not a
*partial*, which is reserved for a row whose core action a user cannot
complete.

**Every MUST graded below is met, except these ones that ADR-0042 restored or
added:**

- Sharing (two rows) and calendar integration. None of these has a reachable
  surface, and each is a ranked issue.
- The macOS **widget** row. The Notification Centre widget is built and
  embedded ([#14](https://github.com/justin13888/Sunrise/issues/14)), but
  nobody has seen a Mac offer it, so it stays **unmet** until someone does
  ([#1116](https://github.com/justin13888/Sunrise/issues/1116)).

The iOS widget row is graded **met**. The graded MUSTs live in
three columns: macOS, the CLI, and iOS. iOS's rows were SHOULDs under
[ADR-0028](../11-adr/0028-ios-is-a-v1-client.md) when they were last graded,
and became MUSTs under ADR-0042 without any verdict changing. Each verdict was
traced from a surface rather than taken on report. What remains narrower than the prose
around it is recorded in the cells below and in
[What is still narrow](#what-is-still-narrow) — an audit whose every row says
"met" is worth nothing if the narrowness is not written down beside it.

### macOS — 25 MUSTs

| Capability | Verdict | Reached from |
|---|---|---|
| Read/write tasks | met | sidebar → `TaskListView` → `TaskListModel` → `submit`/`query` |
| Streams, contexts, routines | met | `BrowseSidebar` CRUD; `RoutinesView` → `RoutineEditorView` |
| Today / Inbox / Stream views | met | `Destination.fixed` + per-stream tags → `TaskListView` |
| Upcoming | met *(no context filter)* | sidebar → `TaskListKind.upcoming(span:)` (⌘3, View menu) → `TaskListView`, which draws `CoreQuery.upcoming`'s days as they arrive (`UpcomingLayout`) under the pinned Unplanned section (`CoreQuery.unplanned`, which replaces the report's per-stream no-date lane on Apple, [#1386](https://github.com/justin13888/Sunrise/issues/1386)), with the 7 / 14 / 30 chips writing the device's `views.upcoming.span_days`. A task dragged onto a day or onto the Unplanned section is previewed through `plan_preview` while it hovers and committed on drop as one undo step (`UpcomingPlanner`); ⌥← / ⌥→ move the selection a day and Return commits. `UpcomingModelTests` drives it against a real vault. "Save this view…" saves it as an `upcoming` view, which recalls over the device's own span ([#1229](https://github.com/justin13888/Sunrise/issues/1229)). No context filter |
| Focus mode | met | sidebar → `FocusView` → `FocusModel` (plan, start, interrupt, cascade) |
| Time-blocking on calendar grid | met | sidebar → `CalendarView` → `CalendarModel`; day and week |
| Notes (rich text) | met | task editor → Notes pane → `NoteBodyEditor`; scope per ADR-0020 |
| Attachments — view image/PDF | met *(bytes this device can get)* | task editor → Attachments pane; `PDFKit` inline, images inline. The scope note narrowed with [#227](https://github.com/justin13888/Sunrise/issues/227): what it can draw is no longer only what is *stored* here. Under the 10 MiB auto-fetch threshold the sync driver fetches an attachment unasked ([#176](https://github.com/justin13888/Sunrise/issues/176)); over it, the row is the placeholder [`../02-domain/attachments.md`](../02-domain/attachments.md) §Lazy fetch specifies — file name, size, and a **Download** button (`apps/apple/Sunrise/Views/AttachmentsView.swift#transferControls`) → `AttachmentsModel.download(_:)` (`apps/apple/Sunrise/Tasks/AttachmentsModel.swift#download`) → `CoreBridge.fetchAttachment` (`apps/apple/Sunrise/Core/CoreBridge+Attachments.swift#fetchAttachment`) → the seam (`crates/sunrise-core-bindings/src/attachments.rs#fetch_attachment`) → `Core::fetch_attachment` (`crates/sunrise-core/src/blob_fetch.rs#fetch_attachment`), which queues the request and lets the driver, which owns the transport, fetch it with no size predicate. During the transfer the row draws progress and a **Cancel** button, which marks the attachment `partial` and needs no relay to do it. What stays outside the row: `auto_fetch_on_cellular`, resume-from-partial (excluded by §Lazy fetch itself — a cancelled transfer restarts from byte 0), and the LRU cache with its configurable size |
| Attachments — upload | met | `Attach…` file importer (`AttachmentsView.swift:38`) **and** a drop target on the pane (`:32`) → `AttachmentsModel.attach(contentsOf:)` (`AttachmentsModel.swift:130`) → `CoreBridge.attachFile` (`CoreBridge.swift:109`) → the seam (`crates/sunrise-core-bindings/src/attachments.rs#attach_file`) → `Core::attach_file` (`sunrise-core/src/attach.rs:148`), which mints a per-blob key, seals each chunk into **this vault's** blob store (`sunrise-private-file/src/blob_store.rs:73`, `:89`), submits `Command::AttachFile`, and queues the blob in `blob_uploads`. The sync driver drains that queue over `POST /blobs/init` → `PUT` → `finalize`, and a paired device fetches the ciphertext back with `GET /blobs/{id}` ([#176](https://github.com/justin13888/Sunrise/issues/176), `crates/sunrise-core/src/blob_sync.rs`, proven end to end by `crates/sunrise-e2e/tests/attachment_bytes_round_trip.rs`). The upload needs no network at attach time: the row is durable and the next session drains it |
| Search (FTS) | met | sidebar / `⌘F` / `⌘K` → `SearchView`, 150 ms debounce → `SearchModel`: the task rows from `CoreQuery.search` (`Query::Search`) with their titles highlighted, and every other kind from `CoreQuery.searchGrouped` (`Query::SearchGrouped`) in the core's group order, titles and snippets highlighted, with "Show all N". Operator autocomplete from `searchCompletions`; `⌘F` from a stream's or a context's list prefills its scope token. [search.md](../08-features/search.md) §What is built lists what the Apple view leaves out |
| Saved searches / views | met | toolbar → `SavedViewsMenu`; the same `views.toml` the CLI reads. `⌘S` in Search saves the query's canonical text as a saved search, and recalling one puts it back in the field |
| Keyboard navigation | met | every binding in [keyboard.md](../08-features/keyboard.md)'s macOS column, transcribed as data in `Keymap.swift`, plus the palette and the cheat sheet. Every bound action shows its key wherever it appears ([Rule 1](../08-features/keyboard.md#1-hints-everywhere)): the menu bar's native equivalents, drawn from `CommandMenus`; the row context menu; the Undo and Redo tooltips; the palette, the cheat sheet and the empty states of Today, the Inbox, a stream and Search. `NoLiteralChordTests` fails on any `.keyboardShortcut(` that does not read `Keymap`, and `KeymapReachTests` on a bound action missing from the palette, the cheat sheet or a menu |
| Drag-and-drop | met | all eight rows in [interaction-patterns.md](./interaction-patterns.md#drag-and-drop-matrix)'s matrix: task → stream, task → context, task → calendar block, calendar block → task (a grip on the block, dropped on a task row, binds or unbinds it — `TaskListModel.toggleBinding(_:block:)`), block move/resize on the grid (planned by the core, [planner.md](../08-features/planner.md)), task → task reorder, stream reorder, file → attachments |
| Quick capture (hotkey / menu bar) | met | Carbon `RegisterEventHotKey` ⌘⇧N + `MenuBarExtra`; both via `previewCapture` |
| Reminders / local notifications | met | `ReminderScheduler` follows the change feed, reconciles against pending requests, snooze targets from the domain |
| Multi-account | met | Settings → vault picker → `SessionModel.switchTo`, teardown before reopen |
| Pairing — scan QR | met | `PairingView`'s **Scan the code** → `QRScannerView` (`Pairing/QRScanner.swift`): an `AVCaptureSession` over the system's preferred camera, Continuity Camera included, with Vision barcode detection, behind `com.apple.security.device.camera` and a purpose string, asked for only on Scan. The scanned text goes to `RelayPairing.accept` as read, and the pairing is three phases — scan, compare the SAS, done — over the relay (`Pairing/PairingRelay.swift`). **Enter code** sits beside the button for a device that cannot scan: the six digits the other device shows go to `RelayPairing.acceptCode`, which the relay resolves within the account, with the SAS as that path's only check. Paste stays below, and a refused or missing camera lands on the code field in one tap. With no relay, no signed-in account, or a relay that does not answer, the sheet says which and runs the **eight-leg** copy-and-paste script over `DevicePairing` (offer → request → grant at the end since #105, because the device holding the vault cannot certify keys the joining device has not minted yet) |
| Pairing — show QR | met | `QRCode.image` (CoreImage) rendered on the code leg, with the relay's six-digit code (`RelayPairing.code`) and copyable text beside it |
| Pairing — sponsor a device | met *(with a stated limit)* | Settings → **Add a device…**, disabled with an explanation on a vault that was itself added by pairing. Such a vault holds `ID_S_pub` and no signing key, so it cannot issue a certificate — the same absence that stops a *revoked* device certifying itself back in. `SunriseCore.canSponsorPairing()` is the question; `SessionModel.canSponsorPairing` is the snapshot a view body can read |
| iCal import / export | met *(windowed, no round-trip)* | File → Import Calendar… (⌘⇧I) and Export Calendar ▸ Today \| This Week → `AppSurfaces` → `IcalModel` → `CoreBridge.importIcal` / `.exportIcal` → the seam's `import_ical` / `export_ical` |
| Background sync (while running) | met | `startSync` spawns a live driver for the life of the window; off when no relay URL is set |
| Menu bar | met | `MenuBarExtra` with real Today / Inbox / sync data off the change feed |
| Lock screen / home screen widget (Notification Centre) | unmet | Built but never observed. `SunriseWidgets` is embedded under `Contents/PlugIns` and draws the snapshot `WidgetPublisher` writes from `Query::Today`, as on iOS. A Mac loads only a sandboxed widget whose App Group it has granted, and no build this repository makes has the team that grant is keyed to (`DEVELOPMENT_TEAM: ""`; `mise run macos-app` builds with `CODE_SIGNING_ALLOWED=NO`). So no one has watched the widget appear in the gallery. Measuring it on a Developer ID build is [#1116](https://github.com/justin13888/Sunrise/issues/1116) |
| OS automation (App Intents) | met | eight intents (capture, complete, defer, today, inbox, stream summary, start and end focus) + `AppShortcutsProvider` + `TaskEntity` and `StreamEntity` queries; `IntentVault` counted lease |
| Mouse | met | standard AppKit/SwiftUI controls; a click selects a task and the task inspector beside the list follows it, a double-click moves the keyboard into the inspector, and context menus |
| First-run pairing | met | `OnboardingView` "Pair with that device", and the same route out of `LockedView` |

**iCal import / export** on macOS is `SunriseCore::import_ical` /
`::export_ical` and the `IcalImportReport` / `IcalNotice` DTOs, the same ones
`sunrise-cli` consumes, reached through `CoreBridge.importIcal` /
`.exportIcal`, an `IcalModel` holding the report as a value, and the two File
menu items. The import's notices are **shown to the user, grouped by code**,
rather than counted — an importer that silently drops a `VTODO` is the failure
the notice list exists to prevent, and a notice nobody sees is the same failure
one layer up. Export covers Today and This Week; a Stream-scoped export is
still not built (see [icalendar.md](../09-integrations/icalendar.md)).

**Print / PDF export** is macOS **SHOULD**, and it is now **met** as well: ⌘P
and File → Export as PDF…, rendering through `ImageRenderer` into a paginated
`PDFDocument` and then either `PDFDocument.printOperation` or a save panel. It
covers the four surfaces with a paper shape — task lists, search results, the
calendar day and week grids, and the weekly and daily reviews. It deliberately
does **not** cover Review → Trends (a chart) or Review → History (links); both
already carry the CSV/JSON export beside them, which remains the seam's only
`ExportFormat` pair. On those two the menu item is **disabled and says why** —
the reason is a sentence used as both `.help` and `.accessibilityHint`, because
[`../10-cross-cutting/accessibility.md`](../10-cross-cutting/accessibility.md)
forbids a state carried by appearance alone. A screen that *can* print but is
empty right now stays enabled and beeps; that is a different condition, and a
menu item flickering as tasks come and go would explain less.

### CLI — 12 MUSTs

| Capability | Verdict | Reached from |
|---|---|---|
| Read/write tasks | met | `capture` (`CreateTask`), `edit <id>… <tokens>` (`UpdateTask`, plus `PromoteToStream` when the line carries `#stream`), `defer` (`DeferTaskTo`), `done` (`CompleteTask`), `drop` (`DeleteTask`), `retitle <id> <text>…` (`UpdateTask` with a title patch), `note <id>` (`UpdateTask` with a `body` patch). Retitle is its own verb rather than an `edit` token because a title is free text that will eventually contain a `#` or a `!`, and inside the annotate grammar a bare word would be ambiguous between title text and a malformed token — which would force `edit` to weaken its rule that one bad token rejects the whole line |
| Streams, contexts, routines (read + capture) | met | `streams`, `contexts`, `routines` list them; `#stream` / `@context` resolve **existing** entities in `capture` and warn on an unknown one. `streams create\|edit\|archive\|unarchive\|delete` (`CreateStream`, …) and `contexts create\|edit\|archive\|unarchive\|delete` (`CreateContext`, …) change the two lists, `streams move <x> before <y>\|last` reorders streams (`UpdateStream { sort_order }`), and `routines create\|edit\|archive\|unarchive\|pause\|resume\|delete\|skip` (`CreateRoutine`, …) manage routines |
| Today / Inbox / Stream views (list form) | met *(today, no context filter)* | `today` (`Query::Today`), `inbox` (`Query::Inbox`), `stream <id\|name>` (`Query::StreamTasks`), and `context <id\|name>` (`Query::ContextTasks`) beside it. Both resolvers take an id, an exact name or a unique prefix, and fail loudly rather than printing an empty list. `today` cannot yet be filtered by context, though `Query::Today` takes the list |
| Upcoming (list form) | met *(no drag, no context filter)* | `upcoming [7\|14\|30]` (`Query::Upcoming`): one block per civil day in the reader's zone, its blocks, plans and deadlines, then each stream's undated tasks, five each with "N more". With no span the device's `views.upcoming.span_days` decides; `--json` prints the days with their bounds. Rescheduling is `defer` / `schedule`, since a terminal has no drag |
| Focus mode (`next`, `focus <id>`) | met | `next`, `focus <id>`, bare `focus`, and `focus end [--done]` (`EndFocus`). End resolves the session through `Query::RunningFocusSessions` rather than taking an `fcs_` id, because neither `focus` nor `next` ever prints one — and it closes every running session, since two devices can each mint a valid one |
| Search (FTS) | met | `sunrise search [--kind <k>] [--all] <query>…` (`Query::SearchGrouped`) — results grouped by kind, and the query takes the operators [search.md](../08-features/search.md) specifies (`#stream`, `@context`, `!1`, `state:`, `kind:`, `is:`, `has:`, `due<fri`) |
| Quick capture (`sunrise capture`) | met | the full token syntax, same parser as every other surface |
| Multi-account (`SUNRISE_VAULT`) | met *(0600 on unix only)* | each vault directory mints its own 32-byte root from the injected RNG on first open and keeps it in the keystore (`SUNRISE_KEYSTORE`), one mode-0600 file per vault, **outside** the vault directory; `vaults` lists them. Two vaults share no SQLCipher key and no Stream keys. Still no passphrase — the root is random and something local holds it |
| iCal import / export | met *(windowed, no round-trip)* | `sunrise ical import <path\|->` and `sunrise ical export [today\|day\|week] [path]` |
| OS automation surface | met | stdout is the script contract, notes to stderr, `-` reads stdin, meaningful exit codes |
| Device list and revocation | met | `sunrise devices` marks revoked and non-current devices distinctly, and `sunrise device revoke <id-prefix> [--reason …]` rotates every Stream key — **and** the account identity, when run from the device that created the account ([ADR-0037](../11-adr/0037-identity-transition.md)). Only that device holds `ID_S_priv` since #105, so a revocation elsewhere cuts the keys and logs `core.identity.rotation_unavailable`; it costs little, because a revoked device that was itself paired cannot certify itself back in either way. It prints the two-state disclosure — revoked locally versus the relay has been told — because those are different guarantees and the second is the one a user pressing the button believes they are getting ([#160](https://github.com/justin13888/Sunrise/issues/160)). **Both Apple clients now have it too** ([#144](https://github.com/justin13888/Sunrise/issues/144)): `DeviceListSection` is a section of the Settings form that `VaultWindow` presents on macOS and `VaultTabs` on iOS, so one file serves both, and `DeviceListModel` drives it off `CoreQuery.deviceList` and the change feed. Removing a device is a swipe action and a context-menu item, confirmed through a dialog offering the four reasons the register records, and the result states both halves the CLI states plus the streams the rotation could not reach. Three signals reach a user there that previously reached none: this vault holding the only copy of `ID_D_priv`, a device id first seen after a revocation, and `CommandResult::unrotated_streams`. Withdrawing this device's own revocation is `sunrise device withdraw <id-prefix>` on the CLI and "Withdraw removal" on a row whose `withdrawable` is true in both Apple clients ([ADR-0056](../11-adr/0056-a-revocation-is-withdrawn-only-by-its-author.md) §6, [#1240](https://github.com/justin13888/Sunrise/issues/1240)): its confirmation states the keys the device is sent, the other revokers that still stand and the relay that refuses a device it was told of until the next sync asks it to let the device back in, and that refuses the request where another device removed it there too or this one lost the key it removed it with, and its result calls the device back only when the core says it was reinstated and says whether the relay's reinstatement is queued or was refused, the remedy for the second being to pair the device again ([#1315](https://github.com/justin13888/Sunrise/issues/1315)) |
| Identity status and rotation | met *(CLI only; no client surface)* | `sunrise identity status` prints the chain — the account's stable `genesis_identity_id`, the identity in force, the rotation count, whether this device still speaks for the account, whether it can seal a recovery code, and whether it can **add another device** — and `sunrise identity rotate [--keep-code]` replaces the identity while keeping every current device, refusing by name on a device admitted by pairing; without `--keep-code` it retires the recovery code and prints a new one, and `sunrise identity new-code` re-issues one alone ([ADR-0070](../11-adr/0070-a-recovery-code-survives-a-rotation-that-carries-it.md)). A code a rotation retired fails `recover` on every client with its own error. **Still CLI-only**, and narrower than the row above suggests: the Apple device list reads `SunriseCore::holds_identity_key` and `can_sponsor_pairing` directly, so the two facts a user acts on are on screen, but nothing in either app calls `Query::IdentityStatus` and neither offers a rotation |

The CLI also carries surfaces this table has no row for: `login` / `logout` /
`whoami` (OIDC + PKCE, token stored mode-0600 and device-bound), `review`,
`export` as an *analytics* export, `vaults`, and **pairing** — `sunrise pair
join` / `sunrise pair add <code>`, over the relay with the SAS printed and
confirmed on both devices through the same client-layer `PairingFlow` and
`RelayPairing` the Apple apps drive, and `sunrise pair offer | request | issue
| accept`, the four-command file exchange for a device with no relay. Both make
a second vault a second device. The last is security-relevant and unrowed.

It replaced `SUNRISE_PAIRING_FILE` and `SUNRISE_EXPORT_PAIRING_FILE`, which are
**gone**. They moved one file, read before `Core::open` on every subcommand,
carrying the account identity including `ID_S_priv` — and withholding that key
is what stops a revoked device certifying itself back in
([#105](https://github.com/justin13888/Sunrise/issues/105)). A pairing is three
messages now and the middle one carries keys the joining device mints, so no
single file written at startup can stand in for it. The CLI is the driver with
no channel at all, which is why the protocol had to be transport-agnostic.

`SUNRISE_VAULT_ROOT` is the other unrowed surface, and it is the one to read
carefully: it supplies a root outright and touches no keystore, which hands two
vaults the same at-rest key without making them one account (each still mints
its own identity; joining an account is `sunrise pair`), and is how a vault
created before per-vault keys existed is opened. Without it, such a vault is
**refused** with a
typed `PreMultiAccount` error rather than opened by guessing the old constant —
and the refusal quotes that constant, so the data can still be read out once and
moved. Refusing and then telling the user exactly how to proceed is the point:
guessing would have left every such vault readable by anyone holding a copy of
`sunrise`.

### iOS — 25 MUSTs

Measured the same way, and against the same two trees the iOS product compiles:
`apps/apple/iOS/` for the shell, and the shared `apps/apple/Sunrise/` for
everything below it. **All 25 met**. The Upcoming row is the newest met row, after the widget's. The other 23
were graded as SHOULDs under
[ADR-0028](../11-adr/0028-ios-is-a-v1-client.md) and are MUSTs of the
phone/tablet class under ADR-0042. It is the record of what a user can
actually reach on a phone.

| Capability | Verdict | Reached from |
|---|---|---|
| Read/write tasks | met | Today tab (`iOS/VaultTabs.swift:69-71`) → the shared `TaskListView` (`:149-166`); tapping a row pushes the Mac's own `TaskEditorView` as a page on iPhone, and shows it in the task inspector beside the list on iPad (`Views/TaskInspector.swift`); swipe actions for Delete and Tomorrow (`:199-203`) |
| Streams, contexts, routines | met | Browse tab → `BrowseSidebar`: the toolbar's **Add** menu, which is where iOS puts what the Mac draws as a bottom bar (`:100-113`) → `StreamEditorView` / `ContextEditorView` (`:122-135`), and per-row Edit / Pause / Archive / Delete on a stream (`:268-285`) and on a context (`:311-318`). More → Routines → `RoutinesView`'s **New routine** (`:44`) |
| Upcoming | met *(no context filter)* | Browse → **Upcoming** (`iOS/TabRoute.swift` pushes it onto Browse) → the shared `TaskListView`, the Mac's screen: the pinned Unplanned section, the days and the span chips, drawn in a `ScrollView` stack (`UpcomingStack`) rather than the Mac's `List`. That is because an iOS `List` offers a drag that one of its own rows started to no drop target inside it ([#1234](https://github.com/justin13888/Sunrise/issues/1234)). A task long-pressed and dragged onto a day or the Unplanned section is previewed on that heading while it hovers and committed on drop as one undo step, through the Mac's `UpcomingPlanner`. `SunriseiOSUITests/UpcomingUITests` reaches Upcoming from Browse, drags a task from tomorrow onto a later day, finds it there, and undoes it back in one step. The hover preview is not observable from XCUITest, so `UpcomingTests` asserts it against a real vault. The rows carry no swipe actions, which only a `List` row has; Defer and Delete are in each row's context menu. Same narrowness as the Mac's row: no context filter |
| Today / Inbox / Stream views | met | Today is a tab root (`VaultTabs.swift:69-71`); the Inbox, a stream and a context push onto Browse instead, so the list they came from stays behind them (`iOS/TabRoute.swift:97-98`) |
| Focus mode | met | Focus tab (`VaultTabs.swift:87-93`) → the shared `FocusView`, and **Start focus session** on any row (`TaskListView.swift:225`) |
| Time-blocking on calendar grid | met | Calendar tab (`VaultTabs.swift:77-83`) → the shared `CalendarView`: drag-to-create (`CalendarView.swift:279`), block move (`:467`) and resize (`:504`), `BlockEditorView` on tap |
| Notes (rich text) | met | task editor → Notes pane → `NoteBodyEditor` (`TaskEditorView.swift:92`). Checklist ticks draw as filling circles rather than switches, because the iOS default for a `Toggle` says "this setting is on" where a checklist means "this is done" (`PlatformKit.swift:204-229`). Scope per ADR-0020 |
| Attachments — view image/PDF | met *(bytes this device can get)* | task editor → Attachments pane (`TaskEditorView.swift:93`); `PDFView` bridged through `UIViewRepresentable` (`AttachmentsView.swift:224-226`). Same scope note as the Mac's row and for the same reason: `apps/apple/Sunrise/` compiles into both targets, so the Download placeholder and its Cancel ([#227](https://github.com/justin13888/Sunrise/issues/227)) are literally the same view here. iOS carries one narrowing the Mac does not: `auto_fetch_on_cellular` is specified and unbuilt, so a phone on a cellular link fetches under-threshold attachments exactly as it would on Wi-Fi |
| Attachments — upload | met | `.fileImporter` (`AttachmentsView.swift:38`) and a URL drop target beside it (`:32`) — the same shared `AttachmentsModel` and the same core path the Mac reaches, since `apps/apple/Sunrise/` compiles into both targets (`project.yml:195`, `:353`), so the relay upload and the paired-device fetch are the Mac's ([#176](https://github.com/justin13888/Sunrise/issues/176)). See the macOS row above |
| Search (FTS) | met | the `.search`-role tab (`VaultTabs.swift:97-99`) → the shared `SearchView` and `SearchModel`, so the groups, highlights, autocomplete, `⌘S` and the scope token are the Mac's. See the macOS row above |
| Saved searches / views | met | the shared `SavedViewsMenu` on the toolbar of the three screens a saved view can name — Today, a pushed list and Search (`iOS/VaultTabs.swift`, `savedViewsButton(for:)`) — recalling through the same `show(_:)` a deep link uses, and saving through `SaveViewSheet` on a detent (`iOS/VaultSurfaces.swift`, `LibrarySurfaces`). Not Browse's overflow, where "Save this view…" would have meant the sidebar. Driven end to end by `LibraryReachUITests` |
| Keyboard navigation | met | `onKeyChord(scope: .list…)` on the shared `TaskListView` — every row-scoped binding in [keyboard.md](../08-features/keyboard.md), on an attached keyboard. On an **iPad** the `.application`-scoped chords as well: `KeyCommandMenus` (`Sunrise/Keyboard/KeyboardCommands.swift`), attached to the scene in `iOS/SunriseiOSApp.swift`, turns `CommandMenus` into `UIKeyCommand`-backed menu commands, and `VaultTabs.perform(_:)` opens the palette (⇧⌘P) and the cheat sheet (⌘/, or `?` in a list). On an **iPhone** both stay inert by decision ([#348](https://github.com/justin13888/Sunrise/issues/348)), and so do the empty-state hints; the ⌘ commands themselves still answer an attached keyboard. ⌘P prints the screen on show; Export as PDF is the Mac's alone and is not offered, because the iOS print sheet saves the same PDF (`AppAction.isOffered`). `PadKeyboardUITests` drives ⇧⌘P and `?` and skips on an iPhone simulator, which is the one the `ios-app` task runs |
| Drag-and-drop | met *(six of eight cells)* | six of the eight cells, from shared files with one platform fork. `.draggable` on the task row (`TaskRowView.swift:92`) is the source for two of them — stream and context rows accept it (`BrowseSidebar.swift:264`, `:312`). *Task → Task (reorder)* is the fork. An iOS `List` offers a drag one of its own rows started to no drop target inside it ([#1234](https://github.com/justin13888/Sunrise/issues/1234)), and the Mac's reorder is a drop target on the row: measured in the Inbox on the iPhone simulator, the row lifted over its sibling and the drop was refused ([#1297](https://github.com/justin13888/Sunrise/issues/1297)). So on iOS the Inbox, stream and context lists reorder through the `List`'s own `ForEach.onMove` (`TaskRows.rowList`), which an iOS `List` does deliver for its own rows, writing the same `MoveTasks` as the Mac's drop. `SunriseiOSUITests/TaskReorderUITests` drags an Inbox row onto its sibling and finds it drawn above it. The other three need no task drag: stream order is `ForEach.onMove` (`BrowseSidebar.swift:45`), files drop onto the attachments pane (`AttachmentsView.swift:32`), and a block moves and resizes inside the grid by its own gestures (`BlockChip`, `CalendarView.swift:417`, moved at `:467` and resized at `:504`). The gesture is a long-press drag rather than a click-drag. Two cells are **No**. *Calendar block → Task* is unbuilt on both platforms (`BlockChip` carries no `.draggable`; `TaskListView`'s drop only reorders). *Task → Calendar block* — a **Yes** on macOS — fails on iOS for reach: the grid's drop target (`CalendarView.swift:328`, `GridTaskDropTarget` at `CalendarTaskChip.swift:91`) is shared and built, and plans `tsk_` payloads only, so it serves this cell and no other — but no iOS screen shows a task row and the grid together, no `Tab` carries a `dropDestination`, and nothing configures spring-loading. Those last two are the cell's load-bearing claims, so they are asserted rather than described: `SunriseTests/TabDropTargetTests.swift` reads every source under `apps/apple/iOS/` and fails if one of them configures a `dropDestination`, an `onDrop` or spring-loading, with a second test that the shell still declares the five tabs it is reading — so the cell goes red on the commit that would overturn it. It replaced a two-second simulator drag ([#215](https://github.com/justin13888/Sunrise/issues/215)), which asserted the same negative through a timing-dependent gesture: it failed CI on a pull request that touched five markdown files and then passed a re-run of the same commit, and an assertion that can fail spuriously can pass spuriously — a drag that never lifted satisfies "the tab did not change" without anything having been measured. So the **one-handed** gesture is recorded as *unbuilt* rather than as measured-and-absent ([#72](https://github.com/justin13888/Sunrise/issues/72)), and the two-handed one stays unmeasured, because XCUITest has no API for two independent simultaneous touches; the cell stays **No** on this table's own rule that a completable path has to be shown. Of the six, *File → Task* needs iPad multitasking ([`interaction-patterns.md`](interaction-patterns.md#drag-and-drop-matrix)) |
| Quick capture (system surface) | met | a **Capture** toolbar button on all five tab roots and on every pushed task list (`VaultTabs.swift:410-416`, attached at `:81`, `:91`, `:162`, `:173`, `:189`, `:278`; the six other pushed destinations at `:282-293` carry none, because a `.toolbar` on a `NavigationStack` root is not inherited by a `navigationDestination`), routed to the inline bar where the list has one and to the sheet where it does not (`:450-456`, `:459-468`); `sunrise://capture?text=`, registered by the iOS target in its own right (`project.yml:394-397`); and the **Capture Task** App Shortcut (`SunriseShortcuts.swift:23-33`) |
| Reminders / local notifications | met | `ReminderScheduler` follows the change feed for the life of the shell (`iOS/VaultSurfaces.swift:68`, inside the `Lifecycle` modifier the shell applies at `VaultTabs.swift:56-62`); the category with its buttons (`NotificationCenterClient.swift:88-113`) and the response delegate (`:235-264`) are one shared file; Settings asks for authorization (`iOS/SettingsSheet.swift:30`) |
| Multi-account | met | More → Settings (`VaultTabs.swift:240`, the sheet at `iOS/SettingsSheet.swift:20-43`) → the vault picker (`AccountView.swift:133-142`), whose binding setter calls `SessionModel.switchTo` (`AccountView.swift:191-193`); teardown before reopen is in the method itself (`SessionModel.swift:400`) — `await bridge?.shutdown()` then re-point (`:413-414`, `:420-424`), then reopen through the same launch decision a cold start takes (`:429`) |
| Pairing — scan QR | met | `PairingView`'s **Scan the code**, reached from Settings → **Add a device…**, scans with VisionKit's `DataScannerViewController` (`Pairing/QRScanner.swift`), asking for the camera only then, with the purpose string `project.yml` sets. The rest is the Mac's — `apps/apple/Sunrise/Pairing/` compiles into both targets: three phases over `RelayPairing`, paste beside the button and one tap away from a refused camera, and the eight-leg copy-and-paste script when there is no relay to run over. `SunriseiOSUITests/PairingScanUITests` injects a pairing QR into the scanner and refuses the camera |
| Pairing — show QR | met | `QRCode.image` (`QRCode.swift:29-48`) through `PlatformImage`'s `UIImage` branch (`PlatformKit.swift:42-52`), with the copyable text beside it |
| iCal import / export | met *(windowed, no round-trip)* | Browse → More → **Import calendar…** / **Export calendar ▸ Today \| This Week** (`iOS/VaultTabs.swift`, `overflowMenu`), into the same URL-taking `AppSurfaces.importIcal(from:)` / `exportIcal(_:to:)` the Mac's File menu reaches — a `fileImporter` and a `fileExporter` in place of the Mac's two `NSPanel`s (`iOS/VaultSurfaces.swift`, `iOS/IcalDocuments.swift`), and `IcalSurfaces` hung on the tab shell as the Mac hangs it on its window, so the notice report an import produces is shown here too. The picked document's security scope is held across the read. Same scope note as the Mac's row, and for the same reason: it is the seam's |
| Background sync | met | Frontmost: `startSync` (`iOS/VaultTabs.swift`) on the shell's `.task` and again on every relay-URL change (`iOS/VaultSurfaces.swift`, `Lifecycle`), exactly as the Mac's window does it. Suspended: a `BGAppRefreshTask` re-armed 15 minutes out, a `BGProcessingTask` on power, and the silent APNs push, all running one single-flight `SessionModel.backgroundSync` over `SunriseCore::sync_once` (`iOS/BackgroundHost.swift`, `Sunrise/Sync/BackgroundSync.swift`), which opens the vault on a cold launch, re-plans reminders and republishes the widget snapshot. The APNs token is filed with the relay through a signed `POST /api/v1/devices/push-tokens`. `BackgroundSyncTests` covers the re-arm, the single flight, expiry and the guardrails; `crates/sunrise-e2e/tests/background_sync_once.rs` and `push_token_registration.rs` cover the core and the upload against a live relay. No simulator test delivers a push yet ([mobile-ios.md](./mobile-ios.md#background-sync)) |
| Lock screen / home screen widget | met *(Next Up only)* | Home Screen or Lock Screen → the widget gallery → Sunrise → **Next Up**, served by `SunriseWidgetsiOS`, which is embedded in the app's `PlugIns`. It reads the App Group snapshot that `WidgetPublisher` writes from `Query::Today` and `today_section` (`Sunrise/App/WidgetPublisher.swift`), and every row links to `sunrise://task/<id>?action=open`. The group is granted, not just declared: `WidgetPublisherTests.theAppNamesItsAppGroup` asserts that iOS hands the signed test host its container, and iOS refuses the container to a process without the grant. The Quick Capture widget and the Stream tile that [mobile-ios.md](./mobile-ios.md#widgets) also specifies are built, and covered by `WidgetPublisherTests` and `QuickCaptureRequestTests`, but nobody has watched them on a device, so they do not change this row's grade |
| OS automation (App Intents) | met | `Sunrise/Intents/` compiles into both products; the iOS target names `AppIntents.framework` in `project.yml`, which is what makes Xcode write the metadata bundle without which the intents link and are never offered; eight `AppShortcut`s in `SunriseShortcuts.swift`, covering the five verbs [mobile-ios.md](./mobile-ios.md#shortcuts-and-app-intents) lists — capture, mark-done, defer, start-focus, stream-summary — plus the two fixed lists and End Focus; the live vault is adopted in `AppSurfaces.attach` so an intent fired while the app is open is answered rather than refused. On iOS alone, a **Focus filter** (`SunriseFocusFilter`) scopes Today and mutes other streams' reminders, and the two focus intents are `LiveActivityIntent`s, so a session started from Siri puts its timer on the Lock Screen ([mobile-ios.md](./mobile-ios.md#focus-filters), [§Live Activities](./mobile-ios.md#live-activities)) |
| Vim-style modal navigation | met | the same ten-binding subset behind the same toggle — `onKeyChord(… vim:)` (`TaskListView.swift:118`) and Settings → Keyboard → **Vim-style motions** (`AccountView.swift:245-254`). Needs an attached keyboard, which is the row's own scope |
| Touch | met | tap-to-select on tagged rows, which iOS does **not** give for free and which left every `BrowseSidebar` entry inert until it was added (`PlatformKit.swift:133-159`); swipe actions (`TaskListView.swift:199-203`); a **Done** toolbar to put the software keyboard away, since a phone has no Escape (`CaptureBar.swift:84-85`); **Cancel** / **Add** in the capture sheet, where the Mac has only Return and Escape (`QuickCaptureView.swift:66-85`); haptic refusal feedback where the Mac beeps (`PlatformKit.swift:122-128`) |
| First-run pairing | met | `OnboardingView`'s **Pair with that device** (`:63`), and the same route out of `LockedView` (`:62`) |

**The three MAYs are in prose because the audit grades MUSTs only.** *Watch app*
is unbuilt: `apps/apple` contains no `WatchConnectivity` and `project.yml`
declares no watch extension target. *Mouse* is met by inheritance rather than
by intent — an iPad with a pointer gets the shared controls, the row's
tap-to-select with the task inspector following the selection (`Views/TaskInspector.swift`) and the context menus, none of
which were written for a pointer. *Print / PDF export* is **met** on iOS: a
**Print…** button on Today and every pushed task list, and ⌘P, hand the shared
document to `UIPrintInteractionController` (`iOS/PrintController.swift`). The
split is exact: `Sunrise/Print/` builds, paginates and renders the pages for
both platforms, and only the panel differs — `macOS/PrintJob.swift` on the Mac.
The iOS print sheet saves the PDF to Files, so there is no Export as PDF
([mobile-ios.md](./mobile-ios.md#printing)).

Three iOS system surfaces have no row because the matrix has no capability
for them, and all three are built: the focus **Live Activity**, the **share
extension**, which files shared text, links and images into the Inbox, and the
**Focus filter** in the automation row above. Each is described in
[mobile-ios.md](./mobile-ios.md#platform-surfaces).

### What is still narrow

Nothing above demotes a mark, and nothing above is graded up past what a user
can reach. What is narrower than the row's prose, recorded rather than smoothed
over:

- **macOS.** Pairing runs over the relay only when *both* devices have a
  relay and a signed-in account, and sign-in lives in Settings, which a device
  on first run cannot reach before it has a vault. Unless an earlier sign-in
  is still in its Keychain, the device being added therefore walks the eight
  copy-and-paste legs, with the sheet saying why. No test drives a real
  camera: the scanner's reader is tested on a still image of a real code, and
  the capture session around it only on a Mac with one
  ([#464](https://github.com/justin13888/Sunrise/issues/464)). Drag-and-drop is missing the Calendar
  block → Task gesture — unbuilt rather than inexpressible: the block chip is
  not a drag source and the task row's drop only reorders. iCal is windowed on
  the way out and narrow on the way in: export offers Today and This Week and no
  Stream scope, because a day and a week are the only Block windows the core
  has. Import maps `RRULE`, `EXDATE` and `RECURRENCE-ID` onto one recurring
  Block and `DESCRIPTION` and `LOCATION` onto its notes and location
  ([icalendar.md §Recurrence](../09-integrations/icalendar.md#recurrence)); a
  rule outside the engine subset or a whole-day recurring event still lands
  as its first occurrence. Every loss raises a notice rather than passing
  silently. Print covers four surfaces and
  skips two by decision. **Attachments now have a route to every byte**, and
  two pieces of the policy around it are still missing.
  [#176](https://github.com/justin13888/Sunrise/issues/176) built the automatic
  half and [#227](https://github.com/justin13888/Sunrise/issues/227) the asked-
  for half, so the greyed row is gone: under the threshold the pane waits a
  drain, over it there is a Download button
  (`apps/apple/Sunrise/Views/AttachmentsView.swift:99`) and a Cancel during
  transfer. What is left is **`auto_fetch_on_cellular`**, which
  [attachments.md](../02-domain/attachments.md) §Lazy fetch specifies as a
  per-platform setting and nothing implements — so a phone on a cellular link
  fetches under-threshold attachments as if it were on Wi-Fi — and the
  **per-device LRU cache**, whose configurable size is specified and whose
  eviction does not exist: a fetched blob is kept for the life of the vault.
  Resume-from-partial is *not* on this list; §Lazy fetch excludes it by
  name, and a cancelled transfer's chunks are discarded so the next attempt
  starts from byte 0, which is the behaviour that section describes. Search
  issues `Query::Search`, which takes the operators
  [search.md](../08-features/search.md) specifies and returns tasks only; the
  by-kind grouping `Query::SearchGrouped` answers has no Apple caller.
- **CLI.** `ical export` takes the same windows and no Stream scope — `today`, `day`,
  `week` — and `ical import` maps a recurring event onto one recurring Block,
  with its `DESCRIPTION` and `LOCATION`, reporting what it cannot hold as the
  app does. Both halves are the seam's, so the CLI
  is narrow here in exactly the way the app is.
  `Query::Today`'s context filter has no flag. The mode-0600 keystore guarantee
  is `#[cfg(unix)]`; elsewhere the file is written with default permissions.
- **iOS.** No MUST is unmet. **Saved views** are a toolbar menu on the
  screens a saved view can name, and **iCal import / export** a document
  importer and exporter behind Browse's overflow where the Mac has a File menu. Background sync runs frontmost, on the OS's refresh schedule,
  and on a silent push.
  An iPad with an attached keyboard gets the desktop keyboard set — the ⌘
  bindings as menu commands, the palette and the cheat sheet — and an iPhone
  the list keymap, with the palette and the cheat sheet inert. *File → Task* drag is
  iPad-only, because dragging in from another app needs two apps on screen —
  and *Task → Calendar block*, a drag macOS has, is **No** here: its two ends
  are shared and unguarded but no screen shows them together, and the target
  declares no `UIApplicationSupportsMultipleScenes`, so there is no second
  window to span either. The shell builds no path across the bar
  either — no `Tab` carries a `dropDestination` and nothing configures
  spring-loading, which `SunriseTests/TabDropTargetTests.swift` asserts over
  the `iOS/` sources on every build rather than leaving to a two-second
  simulator drag that could pass for the wrong reason
  ([#215](https://github.com/justin13888/Sunrise/issues/215)). What a held
  drag does on a bar nobody configured
  ([#72](https://github.com/justin13888/Sunrise/issues/72)) is not claimed
  here in either direction, and the two-handed gesture is beyond what
  XCUITest can express. Both halves are written up in
  [`interaction-patterns.md`](interaction-patterns.md#drag-and-drop-matrix).
  Search, *Pairing — scan QR* and the two *Attachments* rows are
  narrow here in exactly the way they are on the Mac, and none of the three
  narrownesses is iOS's: the tasks-only search query and the attachment byte path
  are the seam's, while when pairing falls back to copy and paste is shared
  SwiftUI rather than anything in the core. See the macOS
  note above.

  Two things that were narrow here are no longer, and both are recorded rather
  than deleted, because a green row is a claim somebody traced. **The shared
  sheets were Mac-shaped**: seven unconditional `.frame(width:)` calls the tab
  shell could put on screen, every one wider than the `iPhone 17 Pro` the UI
  tests run on. All seven now go through `.macSheetFrame(width:height:)`
  (`PlatformKit.swift`), which is the Mac's frame on macOS and nothing at all
  on iOS, so a sheet takes the width the phone has. Two more went with them for
  the same reason and are not in the seven: `IcalView.swift`'s 520×460 and
  `SavedViewsMenu.swift`'s 360, both of which the row above has just made
  reachable. **And the copy called the device a Mac**: twenty-eight lines
  across six shared files. The ones about *this* device now interpolate
  `Platform.deviceName` (`PlatformKit.swift`), which is what it exists for; the
  ones about the *other* end of a pairing say "device", because this end cannot
  know what is at the other, and the two in `SyncPresentation.swift` and the
  one in `NotificationAuthorization.swift` say "device" too — both types are
  plain values constructed off the main actor by their tests, and
  `deviceName` is main-actor isolated.

Every one of these is inside a row graded **met**, because each row asks for a
capability and each capability is reachable. They are written down so that
"met" never has to be re-derived from scratch to find out what it covered.

## Hard rules

- **A met MUST cannot regress silently.** A pull request that takes a row
  graded **met** in the audit above back to unmet updates that audit row in the
  same pull request, and files a ranked issue to restore it. There is no release
  line to protect ([ADR-0042](../11-adr/0042-v0-forever.md)), so the rule
  protects what a user already has.
- A capability marked N/A is a deliberate choice; if revisited, document the
  change in [`../11-adr/`](../11-adr/).
- **No capability is "deferred".** An unbuilt MUST is a ranked issue on the
  [roadmap](../roadmap.md). Its rank can change and its mark cannot drift to
  match the code: a mark changes only with the reason recorded in
  [`../11-adr/`](../11-adr/).
- **Clients in one device class carry the same column.** A capability is not
  at parity until every built client of its class reaches it. A platform-specific
  surface (menu bar, Live Activity) maps to the class-level capability it
  serves, not to a column of its own.
- A user can run **without** any specific OS feature (Live Activities,
  Spotlight, etc.); fallbacks via plain notifications must exist.
- **A qualified *met* is still a met.** A verdict written with a parenthetical
  qualifier — `met *(paste half)*`, `met *(tasks only)*`,
  `met *(list keymap)*`, `met *(frontmost only)*`,
  `met *(seven of eight cells)*`, `met *(six of eight cells)*`,
  `met *(windowed, no round-trip)*`, `met *(0600 on unix only)*`,
  `met *(today, no context filter)*` — discharges the row's requirement. The
  qualifier names which part of the specified capability is reachable, and it
  is repeated under
  [What is still narrow](#what-is-still-narrow) so the narrowness never has to
  be re-derived. A qualifier is **not** a *partial*: *partial* means a user
  cannot complete the row's core action.

  **A qualifier attaches wherever a row's reach falls short of the full
  capability, in any column.** It is not an iOS device: a MUST-carrying column
  takes one on the same terms, and a row that reaches seven of eight cells is
  scoped exactly as much as one that reaches six. Leaving the better-served
  column bare would make the qualifier read as a mark of the weaker client
  rather than as the scope note it is.

  **The set is bounded by what is already written down.** A qualifier is owed
  wherever the audit above or [What is still narrow](#what-is-still-narrow)
  already records a shortfall for that row. That is a finite list anyone can
  check against the notes, and it is deliberately not an obligation to go
  hunting for shortfalls nobody has recorded — an unrecorded narrowness is a
  gap in the notes first, and gets a qualifier when it is written down. Two
  things sit outside the set. A scope the row's own **title** already carries
  needs no second copy in the verdict. A title parenthetical covers only what
  it says, though — *Today / Inbox / Stream
  views (list form)* names the output shape, so the missing `today` context
  filter is a different shortfall and still earns its qualifier. And a recorded
  shortfall with **no verdict cell** cannot carry a qualifier at all: the
  audits grade the macOS, CLI and iOS MUSTs, so a narrowness
  belonging to a capability this column grades at any *other* level has nothing
  to attach to and stays in prose. The test is mechanical — find the capability
  in the requirement table above, and if its mark in that column is not the one
  that column's audit grades, there is no cell to qualify. Among the ones
  recorded today: macOS *Print / PDF export*, a **SHOULD** the macOS audit
  has no line for; and on iOS the **MAY**s the audit keeps in prose rather than in the table —
  *Watch app*, *Mouse* and *Print / PDF export*. No count is given because the
  set grows every time a narrowness is written down against a capability the
  audits do not grade. Outside the mechanism altogether are the
  two items under [What is still narrow](#what-is-still-narrow) that no row is
  about — the Mac-shaped sheets and the copy that says "Mac" — which belong to
  no capability at any level.

## What the CLI is and is not

The CLI is a **capture, triage, review and automation** surface, not a second
interactive client. It is where the SSH and scripting story lives now that the
TUI is gone, and the honest boundary is: everything one-shot works over SSH;
living in the app does not.

It is also the reason the core stays provable without a UI. `cargo test -p
sunrise-cli` drives the real binary against a real vault and an in-process
relay. That is a standing requirement — the day it stops covering the stack is
the day the core's tests stop describing a usable system.

## Capture-surface portability

Every client MUST implement its native capture surface: macOS the global
hotkey and menu bar; the CLI a subcommand; iOS the capture sheet, the inline
bar and the capture App Shortcut. Any platform MAY implement additional surfaces. There is no requirement for
cross-platform parity *of capture surfaces*; the
requirement is parity of *capture semantics* — the resulting Task is identical
regardless of capture origin, because every surface calls the same parser
(`sunrise_domain::capture`).

## Vim-mode opt-in

- Settings toggle `keyboard.vim_mode: bool = false`. Persisted as a per-device
  local pref (not synced). Reachable from Settings → Keyboard and from the `?`
  cheat sheet.
- Available on macOS, and **implemented as a navigational subset** — ten
  bindings over the task list (`h j k l`, `gg`, `G`, `u`, `⌃R`, `/`, `:`),
  additive rather than modal, with no Insert mode and no caret motions.
  `dd` and `yy` are deliberately absent: `d` is already Defer, and an
  operator-pending `d` would turn a one-key defer into the first half of a
  delete. The full list, and the reason for each omission, is in
  [`../08-features/keyboard.md`](../08-features/keyboard.md).
- The row is **SHOULD**, and the shipped subset meets it.
