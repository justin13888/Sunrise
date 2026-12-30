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
  first source is EventKit, local to each Apple device ([#1483](https://github.com/justin13888/Sunrise/issues/1483),
  [ADR-0081](../11-adr/0081-calendar-sources-and-per-device-authentication.md)).
  Then read and write on Google, Microsoft and CalDAV, each device signing in for
  itself ([ADR-0071](../11-adr/0071-calendar-read-write-through-synced-intents.md)).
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

Measured on `master` by tracing each capability from a **user-reachable
surface** (a view, a menu command, a subcommand, an OS entry point) down to a
real seam or core call. A file that compiles is not evidence; an unreachable
correct implementation counts as unmet.

Verdicts: **met** / **partial** (reachable, narrower than the row) / **unmet**.
A verdict with a parenthetical qualifier, such as `met *(no context filter)*`,
is a **met**: the qualifier records which part of the capability the reachable
surface covers. *Partial* is reserved for a row whose core action a user cannot
complete.

**Every MUST graded below is met, except:**

- Sharing (two rows, [#133](https://github.com/justin13888/Sunrise/issues/133))
  and calendar integration
  ([#924](https://github.com/justin13888/Sunrise/issues/924)). Neither has a
  reachable surface on any client.
- The macOS **widget** row. The Notification Centre widget is built and
  embedded ([#14](https://github.com/justin13888/Sunrise/issues/14)), but
  nobody has seen a Mac offer it, so it stays **unmet** until someone does
  ([#1116](https://github.com/justin13888/Sunrise/issues/1116)).

The graded MUSTs live in three columns: macOS, the CLI and iOS.

### macOS — 25 MUSTs

| Capability | Verdict | Reached from |
|---|---|---|
| Read/write tasks | met | sidebar → `TaskListView` → `TaskListModel` → `submit`/`query` |
| Streams, contexts, routines | met | `BrowseSidebar` CRUD; `RoutinesView` → `RoutineEditorView` |
| Today / Inbox / Stream views | met | `Destination.fixed` + per-stream tags → `TaskListView` |
| Upcoming | met *(no context filter)* | sidebar → `TaskListKind.upcoming(span:)` (⌘3) → `TaskListView` with `UpcomingLayout` under the pinned Unplanned section ([#1386](https://github.com/justin13888/Sunrise/issues/1386)); drag onto a day is previewed through `plan_preview` and committed as one undo step (`UpcomingPlanner`) |
| Focus mode | met | sidebar → `FocusView` → `FocusModel` (plan, start, interrupt, cascade) |
| Time-blocking on calendar grid | met | sidebar → `CalendarView` → `CalendarModel`; day and week; a date's own hours in the toolbar's **Day schedule** menu |
| Notes (rich text) | met | task editor → Notes pane → `NoteBodyEditor`; scope per ADR-0020 |
| Attachments — view image/PDF | met *(bytes this device can get)* | task editor → Attachments pane; `PDFKit` and images inline. Over the auto-fetch threshold the row is a **Download** button → `AttachmentsModel.download(_:)` → `Core::fetch_attachment` ([#227](https://github.com/justin13888/Sunrise/issues/227)); a transfer that was cut off goes on from the chunks it has, as [attachments.md](../02-domain/attachments.md) §Lazy fetch specifies |
| Attachments — upload | met | `Attach…` file importer (several at once), **Paste** and ⌘V, and a drop target on the pane → `AttachmentsModel.attach(_:)` → `Core::attach_from`; the sync driver uploads the queued blob ([#176](https://github.com/justin13888/Sunrise/issues/176), proven by `crates/sunrise-e2e/tests/attachment_bytes_round_trip.rs`) |
| Search (FTS) | met | sidebar / `⌘F` / `⌘K` → `SearchView` → `SearchModel` over `Query::Search` and `Query::SearchGrouped`; [search.md](../08-features/search.md) §What is built lists what the view leaves out |
| Saved searches / views | met | toolbar → `SavedViewsMenu`; the same `views.toml` the CLI reads; `⌘S` in Search saves the query |
| Keyboard navigation | met | every binding in [keyboard.md](../08-features/keyboard.md)'s macOS column, as data in `CommandTable.swift`, changeable in Settings → Keyboard, plus the palette and the cheat sheet; `KeymapTests`, `KeyHintTests` and `KeyBindingTests` hold it there |
| Drag-and-drop | met | all eight cells of [interaction-patterns.md](./interaction-patterns.md#drag-and-drop-matrix)'s matrix |
| Quick capture (hotkey / menu bar) | met | Carbon `RegisterEventHotKey` ⌘⇧N + `MenuBarExtra`; both via `previewCapture` |
| Reminders / local notifications | met | Every kind but the calendar reconnect, which nothing sends yet. `ReminderScheduler` follows the change feed and applies the core's plan |
| Multi-account | met | Settings → vault picker → `SessionModel.switchTo`, teardown before reopen |
| Pairing — scan QR | met | `PairingView` → **Scan the code** → `QRScannerView` (AVCapture + Vision) → `RelayPairing.accept`; **Enter code** and paste beside it; with no relay, the copy-and-paste legs over `DevicePairing` |
| Pairing — show QR | met | `QRCode.image` on the code leg, with the relay's six-digit code and copyable text |
| Pairing — sponsor a device | met *(with a stated limit)* | Settings → **Add a device…**, disabled with an explanation on a vault that was itself added by pairing (it holds no signing key); `SunriseCore.canSponsorPairing()` |
| iCal import / export | met *(windowed, no round-trip)* | File → Import Calendar… (⌘⇧I) and Export Calendar ▸ Today \| This Week → `IcalModel` → the seam's `import_ical` / `export_ical`; notices shown grouped by code |
| Background sync (while running) | met | `startSync` spawns a live driver for the life of the window; off when no relay URL is set |
| Menu bar | met | `MenuBarExtra` with real Today / Inbox / sync data off the change feed |
| Lock screen / home screen widget (Notification Centre) | unmet | Built but never observed: no build this repository makes has the team the App Group grant is keyed to ([#1116](https://github.com/justin13888/Sunrise/issues/1116)) |
| OS automation (App Intents) | met | eight intents + `AppShortcutsProvider` + `TaskEntity` and `StreamEntity` queries |
| Mouse | met | standard controls; click selects and the task inspector follows; context menus |
| First-run pairing | met | `OnboardingView` "Pair with that device", and the same route out of `LockedView` |

**Print / PDF export** is a macOS **SHOULD** and is met: ⌘P and File → Export
as PDF… cover task lists, search results, the calendar grids and the reviews.
Review → Trends and Review → History are left out by decision; both carry
CSV/JSON export.

### CLI — 12 MUSTs

| Capability | Verdict | Reached from |
|---|---|---|
| Read/write tasks | met | `capture`, `edit`, `defer`, `done`, `drop`, `retitle`, `note` |
| Streams, contexts, routines (read + capture) | met | `streams`, `contexts`, `routines` and their `create` / `edit` / `archive` / … subcommands; `#stream` / `@context` in `capture` |
| Today / Inbox / Stream views (list form) | met *(today, no context filter)* | `today`, `inbox`, `stream <id\|name>`, `context <id\|name>` |
| Upcoming (list form) | met *(no drag, no context filter)* | `upcoming [7\|14\|30]` (`Query::Upcoming`); rescheduling is `defer` / `schedule` |
| Focus mode (`next`, `focus <id>`) | met | `next`, `focus <id>`, bare `focus`, `focus end [--done]` |
| Search (FTS) | met | `sunrise search [--kind <k>] [--all] <query>…` (`Query::SearchGrouped`), with the [search.md](../08-features/search.md) operators |
| Quick capture (`sunrise capture`) | met | the full token syntax, same parser as every other surface |
| Multi-account (`SUNRISE_VAULT`) | met *(0600 on unix only)* | a per-vault random root in the keystore (`SUNRISE_KEYSTORE`), outside the vault directory; `vaults` lists them |
| iCal import / export | met *(windowed, no round-trip)* | `sunrise ical import <path\|->` and `sunrise ical export [today\|day\|week] [path]` |
| OS automation surface | met | stdout is the script contract, notes to stderr, `-` reads stdin, meaningful exit codes |
| Device list and revocation | met | `sunrise devices`, `sunrise device revoke <id-prefix>` (rotates Stream keys, and the account identity on the device that holds it, [ADR-0037](../11-adr/0037-identity-transition.md); with `--retire-code` where that retires the recovery code and `--finish-elsewhere` where it has to be finished on another device; `sunrise identity sides` and `identity choose` between replacements of the identity, which both Apple clients offer above the device list, [ADR-0089](../11-adr/0089-only-the-person-moves-a-device-to-another-identity.md)), `sunrise device withdraw` ([ADR-0056](../11-adr/0056-a-revocation-is-withdrawn-only-by-its-author.md)). Both Apple clients have it too, in Settings' `DeviceListSection` ([#144](https://github.com/justin13888/Sunrise/issues/144)) |
| Identity status and rotation | met *(rotation: CLI only)* | `sunrise identity status`, `identity rotate [--keep-code]`, `identity new-code` ([ADR-0070](../11-adr/0070-a-recovery-code-survives-a-rotation-that-carries-it.md)); the Apple apps read `Query::IdentityStatus` for the choice between replacements in the row above and offer no rotation |

Unrowed CLI surfaces: `login` / `logout` / `whoami`, `review`, `export`,
`vaults`, and pairing (`pair join` / `pair add` over the relay;
`pair offer | request | issue | accept` as a file exchange).
`SUNRISE_VAULT_ROOT` supplies a root outright and touches no keystore; without
it a vault created before per-vault keys is refused with a typed
`PreMultiAccount` error.

### iOS — 25 MUSTs

Measured against `apps/apple/iOS/` and the shared `apps/apple/Sunrise/`.
**All 25 met.**

| Capability | Verdict | Reached from |
|---|---|---|
| Read/write tasks | met | Today tab → the shared `TaskListView`; a row opens `TaskEditorView` (a page on iPhone, the inspector on iPad); swipe actions |
| Streams, contexts, routines | met | Browse tab → `BrowseSidebar`'s **Add** menu and per-row actions; More → Routines |
| Upcoming | met *(no context filter)* | Browse → **Upcoming** → the shared `TaskListView` in a `ScrollView` stack (`UpcomingStack`, [#1234](https://github.com/justin13888/Sunrise/issues/1234)); long-press drag onto a day through `UpcomingPlanner`; `UpcomingUITests` |
| Today / Inbox / Stream views | met | Today is a tab root; Inbox, stream and context push onto Browse |
| Focus mode | met | Focus tab → the shared `FocusView`; **Start focus session** on any row |
| Time-blocking on calendar grid | met | Calendar tab → the shared `CalendarView`: drag-to-create, move, resize, `BlockEditorView`; the Mac's **Day schedule** menu |
| Notes (rich text) | met | task editor → Notes pane → `NoteBodyEditor`; scope per ADR-0020 |
| Attachments — view image/PDF | met *(bytes this device can get)* | task editor → Attachments pane; `PDFView` via `UIViewRepresentable`; the Mac's Download and Cancel ([#227](https://github.com/justin13888/Sunrise/issues/227)) |
| Attachments — upload | met | the Attach menu's photo picker and `.fileImporter`, several at once, and a drop target; no camera or scanner ([#1596](https://github.com/justin13888/Sunrise/issues/1596)); the Mac's `AttachmentsModel` and core path ([#176](https://github.com/justin13888/Sunrise/issues/176)) |
| Search (FTS) | met | the `.search`-role tab → the shared `SearchView` and `SearchModel` |
| Saved searches / views | met | the shared `SavedViewsMenu` on Today, pushed lists and Search; `SaveViewSheet`; `LibraryReachUITests` |
| Keyboard navigation | met | `onKeyChord(scopes: [.list…])` on an attached keyboard; on iPad also `KeyCommandMenus`, the calendar's planning keys, the palette and the cheat sheet; the bindings change in Settings → Keyboard; on iPhone those stay inert by decision ([#348](https://github.com/justin13888/Sunrise/issues/348)); `PadKeyboardUITests`, `PadCommandUITests` |
| Drag-and-drop | met *(seven of eight cells)* | task → stream/context, task reorder (`ForEach.onMove`, [#1297](https://github.com/justin13888/Sunrise/issues/1297); `TaskReorderUITests`), stream reorder, file → attachments, block move/resize, and on iPad *Task → Calendar block* from the calendar's task tray. *Calendar block → Task* is **No**: no iOS screen shows the grid beside a task list, and no tab is a drop target, which `SunriseTests/TabDropTargetTests.swift` asserts. *File → Task* needs iPad multitasking ([interaction-patterns.md](./interaction-patterns.md#drag-and-drop-matrix)) |
| Quick capture (system surface) | met | a **Capture** toolbar button on the tab roots and pushed task lists; `sunrise://capture?text=`; the **Capture Task** App Shortcut |
| Reminders / local notifications | met *(same)* | `ReminderScheduler` on the change feed for the life of the shell; shared notification category and response delegate |
| Multi-account | met | More → Settings → the vault picker → `SessionModel.switchTo` |
| Pairing — scan QR | met | `PairingView`'s **Scan the code** (VisionKit `DataScannerViewController`); the rest is the Mac's shared `Pairing/`; `PairingScanUITests` |
| Pairing — show QR | met | `QRCode.image` through `PlatformImage`'s `UIImage` branch, with copyable text |
| iCal import / export | met *(windowed, no round-trip)* | Browse → More → **Import calendar…** / **Export calendar ▸** → the shared `AppSurfaces`, via `fileImporter` / `fileExporter` |
| Background sync | met | frontmost `startSync`; `BGAppRefreshTask`, `BGProcessingTask` and silent APNs push over `SunriseCore::sync_once` (`iOS/BackgroundHost.swift`); `BackgroundSyncTests` and `crates/sunrise-e2e/tests/background_sync_once.rs` |
| Lock screen / home screen widget | met *(Next Up only)* | widget gallery → **Next Up** (`SunriseWidgetsiOS`), reading the App Group snapshot `WidgetPublisher` writes; Quick Capture and the Stream tile are built but unobserved on a device |
| OS automation (App Intents) | met | the shared `Sunrise/Intents/`, eight `AppShortcut`s, a **Focus filter**, and focus intents as `LiveActivityIntent`s ([mobile-ios.md](./mobile-ios.md#shortcuts-and-app-intents)) |
| Vim-style modal navigation | met | the same ten-binding subset behind Settings → Keyboard → **Vim-style motions**; needs an attached keyboard |
| Touch | met | tap-to-select on rows, swipe actions, a keyboard **Done** toolbar, **Cancel** / **Add** in the capture sheet, haptic refusal |
| First-run pairing | met | `OnboardingView`'s **Pair with that device**, and the same route out of `LockedView` |

The MAYs are ungraded. *Watch app* is unbuilt. *Mouse* comes with the shared
controls on an iPad with a pointer. *Print / PDF export* is met through
`UIPrintInteractionController` ([mobile-ios.md](./mobile-ios.md#printing)).
The Live Activity, the share extension and the Focus filter have no row and
are built ([mobile-ios.md](./mobile-ios.md#platform-surfaces)).

### What is still narrow

Each qualifier in the tables above is the record. The ones that span rows:

- **iCal** is windowed on export (Today, This Week; no Stream scope) and maps
  recurrence onto one Block on import; what it cannot hold raises a notice
  ([icalendar.md §Recurrence](../09-integrations/icalendar.md#recurrence)).
  The CLI and both apps share the seam, so they are narrow the same way.
- **Context filter.** Upcoming has none on any client, and the CLI's `today`
  has no flag for one, though `Query::Today` accepts the list.
- **Pairing** runs over the relay only when both devices have a relay and a
  signed-in account; otherwise the sheet says why and falls back to copy and
  paste. No test drives a real camera
  ([#464](https://github.com/justin13888/Sunrise/issues/464)).
- **The CLI keystore's** mode-0600 guarantee is `#[cfg(unix)]`.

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
- **A qualified *met* is still a met.** A parenthetical qualifier such as
  `met *(windowed, no round-trip)*` discharges the row's requirement and names
  which part of the capability is reachable. A qualifier is **not** a
  *partial*: *partial* means a user cannot complete the row's core action. A
  qualifier attaches wherever a graded row's recorded reach falls short, in any
  column, unless the row's own title already carries that scope. A shortfall
  in a capability a column does not grade as a MUST has no cell to qualify and
  stays in prose.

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
- Available on macOS and, with an attached keyboard, on iOS, and **implemented as a navigational subset** — ten
  bindings over the task list (`h j k l`, `gg`, `G`, `u`, `⌃R`, `/`, `:`),
  additive rather than modal, with no Insert mode and no caret motions.
  `dd` and `yy` are deliberately absent: `d` is already Defer, and an
  operator-pending `d` would turn a one-key defer into the first half of a
  delete. The full list, and the reason for each omission, is in
  [`../08-features/keyboard.md`](../08-features/keyboard.md).
- The row is **SHOULD**, and the shipped subset meets it.
