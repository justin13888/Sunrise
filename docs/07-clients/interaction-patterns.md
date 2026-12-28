---
status: accepted
---

# Interaction Patterns

Cross-platform user-facing behaviors. Implemented natively per platform; consistent in *what* the user can do.

## Quick capture

| Trigger | Platform |
|---|---|
| Global hotkey (default `Cmd + Shift + N`), menu bar item | macOS |
| `sunrise capture "…"` | CLI |
| Lock-screen widget tap | iOS |
| Quick Settings tile | Android |
| Browser keyboard shortcut (when extension installed) | Web |

Capture syntax (parsed by core):

- `Buy milk` → task in Inbox
- `Buy milk #errands` → task in stream "errands" (creates if missing — confirms first time)
- `Buy milk @home` → task with context "home"
- `Buy milk ^tomorrow 9am` → scheduled
- `Buy milk !2` → priority 2
- `Buy milk ~30m` → estimated 30 min
- Multiple: `Buy milk #errands @home ^tomorrow 9am !2`

Parser is a single deterministic function in core (string in, structured task draft out).

## Mark done

- Click the checkbox, or press `Space` in keyboard mode. `sunrise done <id>` from a script.
- Confetti? No. We don't gamify.

## Defer

- Right-click → "Defer to…" / long-press → menu / keyboard `d` then a date picker.
- The system increments `deferred_count`; weekly review surfaces serial deferrers.

## Promote (Inbox → Stream)

- Drag onto a Stream / `m` then pick stream.
- One-shot inline: type `#stream` in the task title.

## Reorder

- Drag within a list (cross-platform).
- Keyboard: `Alt+↑/↓` to move within parent.

**Both sync.** Each half of the gesture writes a fractional index through the
core:

| | Where the order lives | Syncs |
|---|---|---|
| Streams | `Stream.sort_order`, a fractional index ([`../02-domain/streams.md` §Sort order](../02-domain/streams.md#sort-order)) | Yes |
| Tasks | `Task.sort_order`, the same encoding, one order per task within its stream ([`../02-domain/tasks.md`](../02-domain/tasks.md), [#340](https://github.com/justin13888/Sunrise/issues/340)) | Yes |

A client never computes a task key. It hands the list it shows and the drop to
`sunrise_client_core::task_order::plan_move` (`plan_task_move` across the
seam), which names the rows that move and their two neighbours, and submits the
`MoveTasks` that comes back; the core computes the keys. Rows nobody placed
come after the placed ones, in the order the core returned them, so a task
arriving by sync or capture never looks like somebody rewrote the arrangement.
The CLI's gesture is `sunrise move <id>... before|after <id>` and
`sunrise move <id>... first|last`.

The Apple client kept a per-device order in `UserDefaults` before tasks had
one. `ListOrderImport` writes it into the vault once per list, on that list's
first refresh, through `import_task_list_order`, which places what the device
kept ahead of the rest and imports nothing into a list another device already
arranged; the stored order is then deleted. A task has one place in every list
that holds it, so rows the device's own import of one list placed are not taken
for another device's arrangement of the next: that list's stored rows go after
them. `ListOrder.swift` is otherwise a
drag adapter over `plan_task_move`. Lists the core itself ranks — Today, sectioned by urgency, and
Search, ranked per keystroke — decline the gesture rather than accepting a drop
they cannot honour.

## Schedule

- Drag onto Today / drag onto a calendar block / open detail and edit.
- Keyboard: `s` to open scheduler, then natural-language input ("tomorrow 9am").

## Focus mode

- Pick a task → "Focus" button or `f`.
- Renders task full-screen with optional Pomodoro timer.
- One key to: complete (`x`), defer (`d`), capture-aside (`a`), exit (`Esc`).
- Breaks (5 min default after 25 min focus) are surfaced as a soft suggestion.

## Multi-select

- Cmd/Shift-click on desktop and web.
- Long-press + tap-to-extend on mobile.
- `V` enters visual (range) selection when vim mode is on.

## Undo

- `Cmd+Z`, or `u` when vim mode is on. Implemented by `sunrise-client-core::undo`, which builds the **inverse command** from the rows the client is holding — undo is a new write that converges, not a rollback.
- **Undoable**: any user-initiated CRUD on entities; explicit user actions in views.
- A row's complete, reopen, defer, schedule, move, edit and delete are each one step, named after the task. The same action on a selection is one `Command::BulkTasks`: every row changes or none does, and one undo takes all of it back (`crates/sunrise-client-core/src/task_change.rs#TaskChange`).
- Undoing a reopen gives the task back the ending it had: done, with the time it was completed, or cancelled, with its reason.
- An action that changes nothing (a move to the stream a task is in) succeeds and is not a step, so undo and redo stand as they were. When it changes some of a selection, the step covers those rows and no others: undoing "complete" over an open task and a done one reopens the first only.
- An undo or a redo takes one step, and takes back only what that step wrote (`crates/sunrise-client-core/src/history/reconcile.rs`):
  - A task's ending (its state, completion time and reason) and a deletion go back only while the vault still holds the ones this step wrote. The step remembers which write they are, not only how they read, so a later finish or delete stays, from any device, even when it looks the same. The step's other fields, and its other rows, still go back.
  - Undoing the deletion of a stream brings the stream back with every task, block, routine and child stream the deletion moved out of it, in one commit (`Command::RestoreStream`). An item that has been moved or deleted since stays where it is: the step remembers which write gave each its place, as it does for an ending. So does one another device moved elsewhere without having seen the deletion, when the two are in conflict: the undo leaves the conflict open, to be settled by hand. The redo deletes the stream again with whatever it holds by then. The undo of a stream's create, which deletes it, is redone the same way.
  - Undoing a newer step puts back what an older one wrote, and the older one can then be undone in turn.
  - Any other field is written over a later value, as a manual edit would.
  - What the vault refuses because of its present state is left out: an edit of a deleted place, saved view or shift, a context name taken since, a plan that breaks a hard constraint, blockers that would form a cycle. A refused row costs no other row of a selection.
  - A row left out of an undo, or already as the undo would leave it, is left out of its redo too, and the same the other way round. When that is every row, the step is spent, it changes nothing, and the step before it is next.
- The user is told how many items were left out, in the apps and in `sunrise undo` and `redo` (`--json`: `left_out`). A stream deletion in an undo file that a build before [#1569](https://github.com/justin13888/Sunrise/issues/1569) wrote does not say what it moved out, so its undo brings back the stream alone, and `sunrise undo` says so (`stream_alone`). When nothing was written, no client says "undone" or "redone".
- A step is kept, to be tried again, only for a failure that may pass, such as a storage error, a closed vault or a build that has to be updated first. The engine says which it was (`EngineError::class` in `crates/sunrise-core/src/engine/replay.rs`); no client reads the error's text.
- Undoing an un-skip takes the occurrence away again, also one that was edited and then deleted, and undoing a skip of an occurrence in progress leaves it in progress.
- **Not undoable**: sync receipts (other-device ops), background routine generation, server-initiated ops, and a skip of an occurrence that was already deleted or was never made, since its un-skip would give one back.
- Time-bound: undo within 5 min is one-tap. > 5 min: confirmation modal `"Undo this change from <Nm ago>?"`.
- Per-device undo stack, 64 entries; not synced.

## Drag-and-drop matrix

Android and Web are omitted; see [`parity-matrix.md`](./parity-matrix.md).
The iOS column is not a second implementation: every modifier below sits in a
shared file with two platform forks: the grip a block is dragged onto a
task by is the Mac's alone, and *Task → Task (reorder)* is a row drop on the
Mac but the list's own `onMove` on iOS. Four things still differ. The gesture
is a long-press drag where the Mac has a click-drag. Reorder takes a different
route to the same `Task.sort_order` write, per the section below. Two cells
split outright —
*Task → Calendar block* and *Calendar block → Task* are each a **Yes** on
macOS and a **No** on iOS — which is not about the gesture at all, but about
which surfaces the shell can put in front of a user at once. And one is
narrowed rather than lost: *File → Task* is a plain **Yes** on the Mac and
iPad-only on iOS, because dragging a file in from another app needs two apps
on screen. The gesture is the whole of the first difference; the others
are set out below.

| From → To | macOS | iOS | CLI |
|---|---|---|---|
| Task → Stream | Yes | Yes | N/A |
| Task → Context | Yes | Yes | N/A |
| Task → Calendar block | Yes | **No** — see below | N/A |
| Calendar block → Task | Yes | **No** — see below | N/A |
| Calendar block → Calendar (move / resize) | Yes | Yes | N/A |
| File → Task (attach) | Yes | Yes *(iPad)* | N/A |
| Task → Task (reorder) | Yes *(row drop)* | Yes *(`ForEach.onMove`)* | N/A |
| Stream → Stream (reorder) | Yes | Yes | N/A |

**Calendar block → Task binds or unbinds, and on the Mac only.** Dragging a
block's chip moves it on the grid, so the chip cannot also be the drag source:
a small grip on it (`BlockChip.bindGrip`, macOS only) is `.draggable` with the
block's `EntityRef`. A task row's `dropDestination` (`TaskListView.swift`)
takes a `blk_` payload before it tries a reorder, in every list, Today and
Search included, because it changes the task and not where the row sits.
`TaskListModel.toggleBinding(_:block:)` sends `Command::BindTask` when the
task is not bound to that block and `Command::UnbindTask` (from the whole
block) when it is, the same two commands the block editor sends. The iPhone
cell stays **No** for the reason *Task → Calendar block* is No there: no
screen shows the grid beside a task list. The grip is left off iOS rather than
shipped unreachable.

**Moving and resizing a block is planned.** Every drag of a block is sent to
the core's planner (`plan_preview`,
[`../08-features/planner.md`](../08-features/planner.md)) on each snapped
position; the grid draws the diff it returns — a ghost where each item goes,
a dashed outline where it was, tinted by the worst rule it breaks — and a
summary line names the consequence. The drop commits exactly that diff as one
undo step; dropped back where it started, or after Esc, it commits nothing.
The keyboard path is the planning keys on a block with focus (Mac): ⌥↑/⌥↓,
⇧⌥↑/⇧⌥↓, ⌥←/⌥→, Return and Esc (`Keymap.planning`). A drag of one event of a
repeating block names that event, previews it alone, and on its drop (or
Return) asks how far it reaches, *this event*, *this and following* or *all
events*, and commits the plan for the answer
([#1324](https://github.com/justin13888/Sunrise/issues/1324)).

**A task dropped on the grid is planned there; it does not become a block.**
The grid draws every open task planned for a time of day, in a track of its
own beside the blocks, as long as the planner's slot for it: its estimate,
or the `planner.default_task_duration_s` preference. A task dragged over the
grid — from a list, or along the grid where it is drawn — is a `MoveTask`
gesture like a block drag: each snapped position is previewed with ghosts and
a summary line, leaving the grid cancels it, and the drop commits that diff
as one undo step, writing the task's `planned_at`. A drop makes a plan rather
than a block because a plan is what the person asked for — *do this at
two* — and the planner can then ripple it and hold it to its constraints, as
it does every other plan; a block is a commitment of time of its own, made
by drawing one, and binding a task to it stays a separate act (the block
editor, or *Calendar block → Task*). Before the grid drew tasks a drop had to
make a block, or the task would have vanished from the screen it was dropped
on.

**The iOS cell for *Task → Calendar block* is No: both ends ship, and no screen
in the shell presents them together.** The drag source (`TaskRowView.swift:92`)
and the grid's drop target (`CalendarView.swift:328`, into `GridTaskDropTarget`
at `CalendarTaskChip.swift:91`) are shared, unguarded and compiled into `SunriseiOS` — this cell
fails on reach, not on code. `TaskRowView` renders only inside `TaskListView`
(`:172`) and `DailyBriefBody` (`DailyBriefView.swift:82`); the grid renders on
iOS only at `VaultTabs.swift:79`, its own tab, and `:283`, a pushed destination
that replaces the list on the same stack. The tab is not the boundary and it
would be wrong to say it is: `pushed(destination:)` (`VaultTabs.swift:264`) is
attached to the Today and the Browse stacks alike (`:160`, `:171`), so the grid
can be pushed onto the very stack a task list is on — it just arrives *instead
of* the list, not beside it. Three things the tree establishes: no iOS screen
shows a task row and the grid together, no `Tab` carries a `dropDestination`,
and nothing configures spring-loading. Nothing in the tree shows a path that
completes the gesture, and that is what the **No** records.

**The third of those three is now a test rather than a claim.**
`SunriseTests/TabDropTargetTests.swift` reads every Swift source under
`apps/apple/iOS/` — the shell, and only the shell, since four views under
`Sunrise/` are drop targets on purpose — and fails if any of them writes a
`dropDestination`, an `onDrop`, a `springLoadingBehavior` or a
`UISpringLoadedInteraction`. A companion test asserts the shape it is reading,
so it cannot go green by finding a file that has moved. The commit that gives a
tab a drop target is the commit that reds this cell.

It replaced a two-second simulator drag, and the reason is worth recording.
`SunriseiOSUITests/DragAcrossTabsUITests` used to lift a task row on Today,
drag it onto the **Calendar** tab and hold it there, asserting that the tab did
not change. It failed the `ios-app` job on a pull request that touched five
markdown files, then passed a re-run of the same commit
([#215](https://github.com/justin13888/Sunrise/issues/215)). A negative
assertion that can fail spuriously can pass spuriously too: if the long-press
never lifted the row, nothing was ever dragged anywhere and "the tab did not
change" is satisfied by the gesture having failed to start. Twenty-six minutes
of CI were buying a **No** that rested on the absence of an event the test
could not show had happened.

So what [#72](https://github.com/justin13888/Sunrise/issues/72) asked — what a
*held* drag does as it crosses the bar — is recorded here as **not claimed**
rather than as measured. What is claimed, and asserted, is the thing the
verdict actually needs: nothing in this app builds a path for such a drag to
complete along.

The **two-handed** gesture — hold the row with one finger, tap a tab with the
other — is unmeasured for a different and permanent reason. XCUITest drives one
gesture at a time and offers no API for two independent simultaneous touches,
so the harness that runs on every build cannot express it; settling it would
take a person with a device, and a result nothing in CI would then hold in
place. The verdict stays **No** on the rule this table already applies: a
completable path has to be *shown*, not left open. What would overturn it is a
built path — a drop destination on the tab itself, spring-loading configured,
or a screen that shows a list and the grid together — and the first two of
those three are what the test above watches for.

**The other way out would be a second window, and that one the tree does
close.** It is also what separates this cell from *File → Task*. A second
Sunrise window would put a list beside the grid, but this app cannot vend one:
`iOS/SunriseiOSApp.swift:24-26` declares a single `WindowGroup`, and multiple
windows on iPadOS are gated on `UIApplicationSupportsMultipleScenes` inside
`UIApplicationSceneManifest`, which nothing here sets. The `SunriseiOS` target
has no checked-in plist at all — its Info.plist is generated
(`project.yml:390-399`, `GENERATE_INFOPLIST_FILE: YES` at `:346`) from three
`properties` (`CFBundleURLTypes` and the two version keys) and three
`INFOPLIST_KEY_` settings (`UILaunchScreen_Generation`, and the two
`UISupportedInterfaceOrientations`, `:347-355`). Neither key appears in any of
them, or anywhere in `apps/apple`; absent, `UIApplicationSupportsMultipleScenes`
takes its default of `NO`, so iPadOS grants the app one scene and there is no
second window to drag into. *File → Task* is qualified to the iPad for the
complementary reason: it needs a second **app** — Files beside Sunrise in Split
View — which asks nothing of this app's own scene support. One window each is
exactly what Split View hands out.

Every file named above is under `Sunrise/`, so every modifier this section
names compiles into the Mac app and the iOS app alike — what differs between
the columns is which of them a user can bring together on one screen, not
which of them exist. One cell is a platform fork: *Task → Task (reorder)*.
`TaskRowView` is `.draggable`, and it is accepted by the sidebar's stream and
context rows (`BrowseSidebar`) and, on the Mac, by other task rows
(`TaskListView`'s `dropDestination`, which declines the drop in Today and in
Search because the core ranks those lists). On iOS that row drop never
receives a sibling row's drag from inside the same `List` (#1297, as #1234
found for Upcoming), so the iOS reorder is `rowList`'s `ForEach.onMove`
(`#if os(iOS)`, `nil` where the list cannot be arranged by hand), writing the
same `MoveTasks`; `TaskReorderUITests` drags an Inbox row onto its sibling on
the simulator and finds it drawn above it. Whether the row's drag still
reaches a target outside the `List` (a second iPad window) with `onMove`
present is unmeasured, and the one-scene limit above leaves no such window to
measure it in.
The attachments pane takes files (`AttachmentsView`), and a block moves and
resizes within the grid by its own gestures rather than by a drop. The grid's
own drop target (an `onDrop` delegate, `GridTaskDropTarget`, because previewing a
hovering task needs the pointer's position) serves exactly one cell — *Task →
Calendar block*, since it plans `tsk_` payloads only — so it is evidence for
that cell and for no other. Stream reorder is `ForEach.onMove` writing
`Stream.sort_order` through the core, so it syncs; task reorder writes
`Task.sort_order` the same way, per [§Reorder](#reorder) above.

### Drag-and-drop UX tokens

- Snap grid (Calendar): 15-min increments by default; user-configurable {5, 10, 15, 30, 60} minutes.
- Ghost opacity: 0.65.
- Drop-target visual: 2 px solid `accent` border + 8% `accent` background tint.

## Notification interactions

- "Mark done" action button on every reminder push.
- "Defer 1 hour" action.
- "Snooze until tomorrow" action.

These run via local OS APIs (deep links into the app for desktop; native action handlers for iOS / Android; Web Push action buttons for web).

### Action wiring (per platform)

| Action | macOS | iOS | Android | Web |
|---|---|---|---|---|
| Complete task | `UNNotificationAction` `complete`, deep link `sunrise://task/<id>?action=complete` | same | Notification `Action` with `PendingIntent` carrying the same URI | Web Push `actions[0].action = "complete"`, app handles in `notificationclick` |
| Snooze | one action per span the catalog offers (the core answers where each lands; the client does no date arithmetic of its own) | `snooze_1h` | same | `actions[1]` |
| Open | tap body | tap body | tap body | default action |

**macOS and iOS are both implemented today**, and not as two implementations:
the categories, their buttons and the response delegate are one shared file
(`apps/apple/Sunrise/Notifications/NotificationCenterClient.swift`) compiled
into both products. The iOS column carries SHOULDs rather than MUSTs
([ADR-0028](../11-adr/0028-ios-is-a-v1-client.md)). Android and Web are
[not built](./parity-matrix.md) and carry no MUSTs at all.

The app intercepts `sunrise://` URIs (or the equivalent intent / click) and translates to an op without opening UI when possible.

## URL scheme

`sunrise://` deep links. The scheme is registered by **both** Apple apps, each
through its own `info:` block in `project.yml` (`:124-140` for macOS,
`:192-203` for iOS), because `CFBundleURLTypes` has no `INFOPLIST_KEY_`
equivalent and the generated plists are gitignored. The parser
(`Sunrise/Notifications/DeepLink.swift`) is shared; the destination it produces
is resolved to a sidebar selection on macOS and to a tab plus a stack on iOS
(`iOS/TabRoute.swift:83-116`). A link may also name an *entity* as well as a
screen, and then the screen is only half of it: `DeepLink.reveal`
(`DeepLink.swift`) carries the id through, and the shell reads it out of the
vault — a Task opens its editor, a Block moves the grid onto the day it is on
(`CalendarModel.reveal(_:)`). One row below, the share link, names no screen:
it opens an accept sheet over whatever is on screen.

| Link | Status | Notes |
|---|---|---|
| `sunrise://morning` | **live** | The morning summary. Also ⌘⌥M. |
| `sunrise://plan` | **live** | The Plan My Day preview, over whatever is on screen. Also ⌘⌥P. |
| `sunrise://evening` | **live** | End-of-day planning. Also ⌘⌥E. |
| `sunrise://capture?text=…` | **live** | Opens quick capture pre-filled. A link with no text, or only whitespace, is refused by both parsers (`DeepLink.swift` and `sunrise-client-core`'s `links.rs`). An empty capture sheet is not a link: the iOS Lock Screen capture widget opens one through `OpenCaptureIntent`, a foreground App Intent the app performs ([`mobile-ios.md`](./mobile-ios.md#widgets)). |
| `sunrise://entity/<EntityRef>` | **live** | Opens the screen the entity lives on **and the entity on it** — a Block routes to the calendar, moved onto the block's own day; a Task routes to Today and opens its editor, which shows the task whether or not Today happens to hold it. This is the link a block reminder carries and the one "Copy permalink" writes ([`../02-domain/identifiers.md`](../02-domain/identifiers.md)). An id this vault does not hold opens the screen and reveals nothing. |
| `sunrise://task/<id>?action=…` | **live** | `complete`, `open`, or a snooze span. What a task reminder's body tap opens. |
| `sunrise://review` | **live** | The review screen, from the weekly review. |
| `sunrise://shared` | **live** | Settings, where the streams others share with this account are listed, from a shared change. |
| `sunrise://focus/<TaskId>` | **live** | Starts a one-pomodoro session on that task and opens Focus — the same write `F` on a row makes. It declines while another session is running rather than opening a second one the screen cannot show; you land on Focus either way, so what is running is the first thing you see. Also reachable by `F` on a row and from the sidebar. |
| `sunrise://share/<token>` | **live** | `sunrise accept <link>` on the CLI; an accept sheet on Apple. See below. |

All deep links are validated; unknown shapes are ignored (no shell injection).
A link naming an entity that does not exist resolves to the nearest sensible
screen rather than an error dialog, because a notification tapped after its task
was deleted elsewhere is an ordinary event, not a failure.

### A link that arrives with no vault open

A `sunrise://` link is **held while no vault is open, and runs once when one
opens**, in the order the links arrived. That covers every row above, except
that the share link's accept sheet waits in an inbox of its own. A second copy
of a link already held is ignored. (A key command or a menu item is dropped
instead: [`keyboard.md`](../08-features/keyboard.md#with-no-vault-open).)

A tapped notification and a notification's buttons are held with them. A button
is held as the firing it was pressed on rather than as a link, because it does
nothing once that firing is gone
([`notifications.md`](../08-features/notifications.md#notifications-with-no-vault-open)).

- **A snooze counts from when it runs.** "One hour" tapped on a locked vault is
  an hour after the unlock.
- **A link that changes a task runs only in the vault that holds the task.** The
  task's id says which vault it was meant for. If a different vault opens first,
  completing, snoozing or starting a focus session there changes nothing, and
  the link is spent: it does not run later, when nobody is expecting it.
- **A capture link fills the capture field and writes nothing**, so the person
  sees which vault is open before they add it. The field is one line, so a
  second text waits until the first is added or dismissed, and until a line
  someone is typing is. Asking for capture again leaves the line that is there.
- **Links that change a task run one at a time**, so two focus links start one
  session.
- **What is held lasts only while the app runs.** Held links and capture texts
  are kept in memory and never written to disk, where they would sit
  unencrypted outside every vault. Quit Sunrise before unlocking and they are
  gone, so the link has to be followed again.
- **Links held while nothing was open survive a failed unlock.** Links and
  commands an open vault had not yet acted on are dropped when it closes or is
  switched, except a capture link's text that nobody has added or dismissed:
  that is held again for the next vault.

The screen or sheet a link asks for waits, as a command does, for the vault
window in front, and for the recovery-code and restore sheets to be dismissed.
The capture field waits for those two sheets as well, on both platforms and
whatever asked for it. On a Mac a window showing a snapshot is not a vault
window: a link that arrives with one in front brings a vault window forward.

### `sunrise://share/<token>` — accepted by the CLI and the Apple app

The link an owner hands the person a Stream is shared with
([`../03-crypto/sharing-with-others.md`](../03-crypto/sharing-with-others.md)
§Granting access, step 4). The token is base64url, unpadded, of
`0x01 || claim_token (32) || granter_id_s_pub (32) || grant`:

* `claim_token` claims the relay viewer grant the owner registered
  ([ADR-0074](../11-adr/0074-a-viewer-reads-a-shared-stream-through-a-relay-grant.md) §1).
  It is a credential: a client never logs it.
* `granter_id_s_pub` is the key the grant's signature verifies under, and what
  the recipient compares with the owner's fingerprint out of band. The grant
  does not name it, and the relay has no lookup from an identity to its keys.
* `grant` is the canonical `ShareGrantPayload`.

`sunrise-client-core`'s `links::ShareLink` builds and parses it. A token that is
not canonical unpadded base64url, has another version byte or a short head,
runs past the largest grant, or carries a grant that is not a well-formed
viewer grant is refused like any other unknown shape. Nothing is verified at
parse time: the signature covers the recipient's `ID_D_pub`, which only the
recipient holds.

The CLI makes and takes the link
([#1333](https://github.com/justin13888/Sunrise/issues/1333)):

* `sunrise share <stream> <share-key> [--days <n>]` writes the grant
  (`Core::share_stream`), registers the relay viewer grant under a fresh
  32-byte claim token, and prints the link. The share key is what
  `sunrise share key` prints on the recipient's side: base64url, unpadded, of
  its `ID_S_pub || ID_D_pub`, handed over out of band.
* `sunrise accept <link>` opens the grant first (`Core::open_share_grant`):
  it must name this account's identity, verify under the link's
  `granter_id_s_pub` over this account's `ID_D_pub`, and not have expired.
  Only then does it show the Stream's name and the granter's identity id and
  claim the relay grant, so a link made for someone else claims nothing.
  Opening needs `ID_D_priv`, which only the device that created the account
  holds.

The Apple app takes it too
([#1338](https://github.com/justin13888/Sunrise/issues/1338)).
`DeepLink.swift` reads the token through the client layer's parser
(`parseDeepLink`), so both parsers refuse the same shapes. The link opens
no screen: it opens an accept sheet over the open vault, and a link that
arrives while the vault is locked waits for the unlock. The sheet makes the
same checks in the same order as `sunrise accept`, through
`sunrise-core-bindings`' `shares.rs`:

* It opens the grant first, which sends nothing. It shows the Stream's name,
  the granter's identity id in full, a request to check that id out of band,
  and when the share ends.
* Accept claims the relay grant, withdraws a claimed grant on another Stream
  than the link's, and holds the key.
* A link that does not open for this account is not dropped in silence the
  way an unknown shape is. The parser read it as a share, so the sheet says
  why it did not open and whom to ask.
* Settings lists every accepted share under Shared with you, with Decline.

> **Not shown on Apple yet.** Accepting claims the relay grant and holds the
> Stream key the grant seals. Sync reads the Stream through the grant into a
> replica of the recipient's own
> ([#1337](https://github.com/justin13888/Sunrise/issues/1337),
> [#1341](https://github.com/justin13888/Sunrise/issues/1341),
> [#1343](https://github.com/justin13888/Sunrise/issues/1343)), and the CLI
> prints its Tasks (`sunrise share tasks`). No Apple screen shows a shared
> Stream's contents: Settings lists it, and the sheet and the list both say
> so.

## Conflict-of-shortcut handling

Where platform-standard shortcuts disagree (e.g. `Cmd+T` is "new tab" on a browser), the web app yields and uses `Cmd+Shift+T` for new task; the desktop app uses `Cmd+N`. No global "consistent across all platforms" mandate that fights the OS.
