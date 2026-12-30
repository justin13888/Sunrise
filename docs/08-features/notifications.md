---
status: accepted
---

# Notifications

The catalog of every notification Sunrise sends: what triggers it, what it
offers, whether it is on by default, the preference that controls it, how it is
delivered, and which clients deliver it today. A notification kind that is not
in this catalog does not exist, and a client that delivers one of these differently
from this page is wrong. [#347](https://github.com/justin13888/Sunrise/issues/347) implements the catalog; it absorbs
[#301](https://github.com/justin13888/Sunrise/issues/301) (wind-down).

## Rules

1. **Scheduling is computed in Rust.** Every kind is produced by the core as a
   planned notification — what, when, which words, which actions, which deep
   link — so the rules are the same on every client and testable without a
   device. A client hands the plan to the OS and hands the presses back. It
   never decides whether or when something fires.
2. **Content is rendered on the device.** The server never sees a notification's
   content. It sends only content-less wake-ups
   ([`../06-server/push-notifications.md`](../06-server/push-notifications.md)).
3. **Parity per device class.** Every client in a device class (desktop:
   macOS, Windows, Linux; phone and tablet: iOS, iPadOS, Android) MUST support
   every kind in this catalog, with the same trigger, actions, default and
   preference. Where an OS lacks a mechanism (an interruption level, an action
   button), the kind degrades in *delivery*, as noted per platform below; it is
   never dropped. A kind is not "done" until every shipping client in its class
   delivers it.
4. **One toggle per kind.** Each kind has its own preference, except security
   events, which cannot be turned off.
5. **Nothing silent.** A notification that could not be delivered as specified
   (permission denied, OS setting off) is reflected in Settings → Notifications
   on that device, next to the kind.

## Catalog

**Preference keys** are listed by name; their types, defaults and scopes are in
§Preference keys, which is the list of record for every notification key.
**Delivery**: *scheduled* — the fire time is known ahead and handed to the OS
scheduler; *on event* — raised when the device observes the event, which needs
the app running or woken by a background refresh or content-less push.
**Level** is the Apple interruption level; other platforms map it per §Platform
mechanisms.

| # | Kind | Trigger | Actions (besides tap-to-open) | Default | Preference keys | Delivery | Level |
|---|---|---|---|---|---|---|---|
| 1 | Task reminder | A task's `planned_at` time minus its resolved lead time (§Lead times); morning-brief time on the day of a date-only one. | Mark Done · Snooze 1 h · Snooze until tomorrow (§Snooze) | on | `notifications.task_reminder.enabled` | scheduled | active |
| 2 | Deadline | A task's `hard_due_at`: lead time before a timed deadline (default 60 min); morning-brief time on the day of a date-only one. Never for `target_at`. | Mark Done · Defer… · Snooze 1 h | on | `notifications.deadline.enabled`, `.lead_s` | scheduled | active |
| 3 | Routine due | A routine occurrence's `planned_at` time minus its lead time; morning-brief time on the day of a date-only one. Replaces #1 for routine tasks, never adds to it. | Mark Done · Skip · Snooze 1 h | on | `notifications.routine_due.enabled` | scheduled | active |
| 4 | Block start | A block's start minus its lead time (default 15 min). | Start Focus · Snooze 5 min | on | `notifications.block_start.enabled` | scheduled | time-sensitive |
| 5 | Morning brief | Wake + 15 min per the day schedule; 08:00 without one. | Plan My Day · Open Triage (when the queue is non-empty) | on | `notifications.morning_brief.enabled`, `.offset_s` | scheduled | active |
| 6 | Late-task triage nudge | Once a day, when the triage queue ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md)) is non-empty and has changed since the last nudge. Fires at the morning-brief time, **folded into the brief** when #5 is on. | Open Triage | on | `notifications.triage_nudge.enabled` | scheduled (content refreshed on each re-plan) | passive |
| 7 | Evening plan | Sleep − 120 min per the day schedule; 20:00 without one. | Move Open Tasks to Tomorrow · Open | on | `notifications.evening_plan.enabled`, `.offset_s` | scheduled | active |
| 8 | Wind-down | Sleep − `lead_s` (default 60 min) per the day schedule ([#301](https://github.com/justin13888/Sunrise/issues/301)). Never fires without a sleep time. | See Tomorrow · Snooze 15 min | on once a sleep time is set | `notifications.wind_down.enabled`, `.lead_s` | scheduled | time-sensitive; see §Wind-down |
| 9 | Focus session end / break | A focus session's planned end, and a break's end. | +5 min · Start Break (a session) / End Session (a break) | on | `notifications.focus_end.enabled` | scheduled at session start, cancelled if the session ends early | time-sensitive |
| 10 | Time zone changed | The device's zone differs from the zone it last observed. | Review Times · Keep | **off** | `notifications.timezone_changed.enabled` | on event | passive |
| 11 | Weekly review | The review cadence ([`reviews-and-stats.md`](./reviews-and-stats.md)); default Friday 16:00. | Start Review · Snooze until tomorrow | on | `notifications.weekly_review.enabled`, `review.cadence` | scheduled | active |
| 12 | Sync stalled | Local ops unacknowledged by the relay for 6 h while the device had network, or a terminal refusal from the relay. | Open Sync Status | on | `notifications.sync_stalled.enabled` | on event | active |
| 13 | New device paired | A device joins the account. Every other device. | Review Devices | **always** | — | on event | time-sensitive |
| 14 | Device revoked | A device is revoked. Every remaining device, and the revoked one ("This Mac was removed from your account"). | Review Devices | **always** | — | on event | time-sensitive |
| 15 | Recovery code used or changed | The account's recovery blob is fetched, or a new recovery code is sealed. Every device. | Review Security | **always** | — | on event (needs a server-originated account event) | time-sensitive |
| 16 | Calendar reconnect needed | This device's calendar token is rejected; or no device has fetched an account for 24 h ([ADR-0049](../11-adr/0049-calendar-integrations-per-device-oauth.md)). | Reconnect | on | `notifications.calendar_reconnect.enabled` | on event | active |
| 17 | Shared change | A peer completes or edits a task in a shared Stream. | Open | on | `notifications.shared_change.enabled` | on event | passive |
| 18 | Place arrival | A region **enter** event for a monitored Place that an open task requires ([ADR-0051](../11-adr/0051-places.md) §4). Evaluated and delivered **on this device only**; the device's presence never leaves it. Requires the `place.entity` feature and location permission. | Open "Here now" · Mark Done (when one task) | **off** | `notifications.place_arrival.enabled` | on event | active |

Not notifications, by decision:

- **Attachment download finished or failed.** A download is started from a
  visible pane and reports in that pane. A notification would duplicate it.
- **Target date passed.** A soft deadline slipping is what the triage nudge
  (#6) batches; a notification per task would be noise.
- **Import finished.** The import report is a sheet on the window that started
  it.

## Status by platform

"Built" means the kind is planned by the core and delivered with its actions. macOS and iOS/iPadOS are the shipping clients; Android, Windows and
Linux have no client yet ([`../07-clients/parity-matrix.md`](../07-clients/parity-matrix.md)).
The CLI is a one-shot process and delivers nothing: `sunrise reminders plan`
prints what would be planned, and `sunrise prefs` turns kinds on and off.

The goal is that every client delivers every kind its platform can, and that
clients of one device type (desktop, or phone and tablet) match each other. A
kind missing from one shipping client and present on its counterpart is a defect.

| # | Kind | macOS | iOS / iPadOS | CLI | Android | Windows | Linux |
|---|---|---|---|---|---|---|---|
| 1 | Task reminder | **built** (actions: Mark Done, Snooze 1 h, Snooze until tomorrow) | **built** | not delivered | no client | no client | no client |
| 2 | Deadline | **built** (Mark Done; Defer… opens the task; Snooze 1 h posts it again) | **built** (same) | not delivered | no client | no client | no client |
| 3 | Routine due | **built** (Mark Done, Skip, Snooze 1 h; Skip is the Routines screen's skip, undo included; an occurrence somebody already worked on stays) | **built** (same) | not delivered | no client | no client | no client |
| 4 | Block start | **built** (Start Focus starts a session on the block's first open task and opens Focus; Snooze 5 min) | **built** (same) | not delivered | no client | no client | no client |
| 5 | Morning brief | **built** (Plan My Day opens the day's plan as a preview; Open Triage when the nudge is folded in) | **built** (same) | not delivered | no client | no client | no client |
| 6 | Triage nudge | **built** (Open Triage opens the triage queue, a sheet over the window with the queue's actions) | **built** (same) | not delivered | no client | no client | no client |
| 7 | Evening plan | **built** (Move Open Tasks to Tomorrow and Open open the end-of-day plan, where the move is) | **built** (same) | not delivered | no client | no client | no client |
| 8 | Wind-down | **built** (`.timeSensitive`, with the Time Sensitive entitlement on the Mac's Release build and both iOS builds; a Mac Debug build lacks it, so the system delivers it as active. See Tomorrow opens the end-of-day plan; Snooze 15 min posts it again) | **built** (same) | not delivered | no client | no client | no client |
| 9 | Focus end / break | **built** (a session with no planned length has no end to announce) | **built** (same) | not delivered | no client | no client | no client |
| 10 | Time zone changed | **built** (posted on the re-plan a zone change causes; Review Times opens the calendar) | **built** (same) | not delivered | no client | no client | no client |
| 11 | Weekly review | **built** (Start Review opens the review) | **built** (same) | not delivered | no client | no client | no client |
| 12 | Sync stalled | **built** (Open Sync Status opens Settings) | **built** (same) | not delivered | no client | no client | no client |
| 13 | New device paired | **built** (Review Devices opens Settings) | **built** (same) | not delivered | no client | no client | no client |
| 14 | Device revoked | **built** (same) | **built** (same) | not delivered | no client | no client | no client |
| 15 | Recovery code used or changed | **built** for a rotation that retires the code (Review Security opens Settings); a fetch of the blob is blocked on a server account event | same | not delivered | no client | no client | no client |
| 16 | Calendar reconnect | not built; blocked on [#930](https://github.com/justin13888/Sunrise/issues/930) | not built; same | not delivered | no client | no client | no client |
| 17 | Shared change | **built** (told to the person a stream is shared with, when its owner changes it; Open opens Settings, where shared streams are) | **built** (same) | not delivered | no client | no client | no client |
| 18 | Place arrival | **built** (posted at once on a region enter by `PlaceMonitor`, under one alert identifier that names no place; Open "Here Now" opens the Here Now sheet; Mark Done when one task). A place is required from the task editor | **built** (same) | not delivered | no client | no client | no client |

What exists today, read from the tree:

- **The catalog is data.** `NotificationKind`
  (`crates/sunrise-domain/src/notify_catalog.rs#NotificationKind`) is one row
  of §Catalog each: its key, default, level, delivery, actions, whether focus
  and quiet hours hold it, and whether any client sends it yet
  (`is_sent`). A test holds it equal to the table above.
- **The core reads what there is to remind of**
  (`crates/sunrise-core/src/core/notify.rs`, `engine/notify.rs`): tasks,
  routine occurrences and blocks with their lead times, open hard deadlines,
  security events from after this device joined, changes the owners of shared
  streams made, the oldest op the relay has not acknowledged, and the snoozes.
- **A routine occurrence is reminded of as Today shows it.** A skip, a rule
  change or a context shift that takes it out of view takes its reminders too,
  and an un-skip brings them back. One that is late against a hard deadline
  ([`routines-and-recurrence.md`](../02-domain/routines-and-recurrence.md#deadlines))
  keeps its deadline reminder; its own time has passed and does not ring again.
- **One call plans every kind.** `schedule`
  (`crates/sunrise-client-core/src/reminders/schedule.rs#schedule`) takes what
  the client knows and the vault does not — whether the OS allows it, the Focus
  filter, what the OS holds and shows — and returns what it should hold, what
  to add, replace, cancel and take off the screen, and the alerts to post now.
  The seam exports it as `SunriseCore::schedule_notifications`, and
  `sunrise reminders plan` prints it.
- **An identifier says what a notification is about, never when it fires**
  ([ADR-0085](../11-adr/0085-every-device-reminds.md) §4). It is
  `sunrise.notify.<kind>`, then the entity, then a date or occurrence key. A
  revision stored with the request covers the instant and every word, so a
  moved or renamed task replaces its request and an unchanged plan touches the
  OS not at all.
- **The horizon fills the OS limit.** The soonest 64 are held, which is all iOS
  keeps for one app, less the alerts already waiting with it. The plan reads 32
  days ahead, and a year where that leaves room. A device nobody opens for a
  week still has its briefs.
- **Alerts are posted once**, under `sunrise.alert.`, which no re-plan cancels.
  What this device has already posted is a `NotificationLedger`
  (`crates/sunrise-client-core/src/reminders/ledger.rs`) the client keeps per
  vault. A new one adopts what the vault already holds without posting it.
- **The Apple clients** share `ReminderScheduler`
  (`apps/apple/Sunrise/Notifications/ReminderScheduler.swift`). It re-plans on
  every change batch for as long as the vault is open, with a window or without,
  on a clock or calendar-day change, on a zone change, when a notification
  setting changes, and whenever something other than a window has had the vault:
  a notification's button, an iOS background run
  ([`mobile-ios.md`](../07-clients/mobile-ios.md#background-sync)), an App Intent
  and a Focus filter. Each re-plan asks the OS for its permission first. How soon
  a background run comes is the OS's choice, and on iOS an event from a peer
  waits for one. Each calendar trigger names its instant in UTC, so it fires then
  after a zone change and in the hour a clock change repeats.
- **Notifications leave with the vault.** They carry task titles, so closing,
  locking or switching a vault withdraws every one, waiting or on screen.
  Signing out does the same and keeps the device quiet until the next sign-in,
  or until its switch is turned on again: the vault is still open and usable
  after a sign-out. A session that lapses by itself is not a sign-out.
- **A device removed from the account goes quiet**
  ([ADR-0085](../11-adr/0085-every-device-reminds.md) §6). Once the removal has
  reached it, everything it holds or shows is taken down, nothing is scheduled,
  and one alert says it was removed and that reminders have stopped there. It
  plans again if it is reinstated.

  A device that was not connected when it was removed normally never learns of it
  by sync. The relay refuses its next session before any op is sent, with the
  answer it gives a sign-in that is no longer good (`AUTH_TOKEN_INVALID`), so the
  device shows itself as offline and keeps trying. It goes on planning and
  showing reminders, task titles included, whether or not anyone opens it, until
  someone signs out, locks the vault or turns its switch off on it. The dialog
  that removes a device says so. A single-user self-hosted relay checks no
  device, so there it goes quiet once the removal arrives.
- **Wind-down's Time Sensitive entitlement** is on the Mac's Release build and
  both iOS builds. The App ID capability and the provisioning profiles that
  grant it to a signed build are not in place yet
  ([#1329](https://github.com/justin13888/Sunrise/issues/1329)).

### Notifications with no vault open

A tap or a button used while no vault is open waits for one and then runs once,
in the hold `sunrise://` links use
([`interaction-patterns.md`](../07-clients/interaction-patterns.md#a-link-that-arrives-with-no-vault-open)).
The app listens from the moment it launches, before any vault opens
(`apps/apple/Sunrise/App/AppSurfaces+Notifications.swift`).

- **A button that opens nothing opens the vault itself** when it launched the
  app, as a background sync does. It never opens a vault the user locked: that
  press waits for the unlock.
- **A press names the firing it was on**, by the notification's identifier and
  its occurrence. The core acts only while that firing still stands
  (`crates/sunrise-client-core/src/reminders/press.rs#press`), so a second
  press, or one on a task since done or moved, changes nothing.
- **A snooze counts from when it runs**, so five minutes pressed on a locked
  vault is five minutes after the unlock.

## Details

### Morning brief and triage nudge

The brief opens the morning summary (`sunrise://morning`). When the triage queue
is non-empty, the brief's body names it ("3 tasks need a decision") and offers
**Open Triage**, and no separate nudge fires. With the brief off, the nudge fires
alone at the same time. The nudge fires at most once per civil day and only when
the queue changed since the last one, so an untouched queue does not nag.

A date with no day schedule fires the brief at 08:00 and the evening plan at
20:00, whatever their offsets: an offset counts from a wake or a sleep time, and
that date has neither. A date-only deadline (#2), and a task or a routine
occurrence planned for a day (#1, #3), fires at the morning brief's time of its
date, whether or not the brief itself is on.

### Wind-down

Its purpose is to reach the user *as they wind down*, which on most phones is
when a Sleep Focus or Bedtime mode is already on. So:

- **Apple.** The request uses the `.timeSensitive` interruption level (the app
  carries the Time Sensitive Notifications entitlement). A Sleep Focus that
  silences time-sensitive notifications still holds it, and the app cannot grant
  itself an exception. When the user turns wind-down on, Sunrise explains this
  and offers to open the system Focus settings so the user can add Sunrise to
  Sleep's allowed apps; the same button stays under the wind-down row. iOS
  publishes no URL for the Focus settings, so there it opens Sunrise's own
  notification settings instead. Settings shows whether time-sensitive
  delivery is allowed (`UNNotificationSettings.timeSensitiveSetting`) beside
  the wind-down row, as allowed, off, or not available (a build without the
  entitlement). Critical alerts are never used.
- **Android.** A dedicated channel `wind_down` with `CATEGORY_REMINDER` and high
  importance. Only the user can let a channel bypass Do Not Disturb or Bedtime
  mode; enabling wind-down deep-links to that channel's settings with the same
  explanation.
- **Windows.** A toast with `scenario="reminder"`, which Focus Assist holds
  unless Sunrise is on its priority list; enabling wind-down points there.
- **Linux.** A desktop notification with urgency `critical` where the
  notification server honours it; otherwise a normal one.

### Time zone changed

Off by default (`notifications.timezone_changed.enabled = false`,
[ADR-0050](../11-adr/0050-preferences-and-day-schedule.md) §2). When on,
the core compares the device's zone with the zone it last observed on this
device (device-local state) at launch, on a significant-time-change event, and
on the platform's zone-change notification. The notification names the new
zone and how many upcoming timed items have fixed (zoned) times, and **Review
Times** opens Upcoming. Floating and all-day items follow the new zone without
comment ([`../10-cross-cutting/time.md`](../10-cross-cutting/time.md)). With the
toggle off the re-plan still happens; only the notification is skipped.

### Security events

Kinds 13–15 are always on, even with this device's switch off, are never
suppressed by quiet hours or focus, and cannot be snoozed. They are raised when the device applies the op that records the event
(a `device_cert` publication for a new device, a `device_revoke`, an
`identity_transition` that carries no share to the recovery code's holders and
so retires the code, [ADR-0070](../11-adr/0070-a-recovery-code-survives-a-rotation-that-carries-it.md)
§1), so a device learns of them on its next sync. Kind 15 also says when another
device replaced the account identity, when several replacements are there to choose
between, when a removed device's was refused, and when a removal still has to be
finished on this device
([ADR-0089](../11-adr/0089-only-the-person-moves-a-device-to-another-identity.md)
§3 and §6). Those sentences are the catalog's (`common.identity_notice`), and a
client writes them from the parts the core gives. Only events from after the
device's own certificate count: a device that pairs learns the account's
history on its first sync, and none of it is news. The rest of kind 15 needs an
event the relay originates, because the recovery blob is fetched from the relay
and no op records the fetch; until the server emits one, that half is not
deliverable.

### Sync stalled

Device-local. Raised once per stall, cleared silently when the relay
acknowledges again. A terminal refusal (revoked device, account gone) raises it
at once with the refusal's own message.

## Lead times

- Task and routine reminders default to 0 (fire at `planned_at`); block starts
  to 15 minutes; timed deadlines to 60 minutes. A lead time counts from a time
  of day, so none moves the reminder of a date-only plan or deadline.
- **Hierarchy:** per task → per Stream → global, first non-null wins. `null` and
  `0` are different answers: `0` means "fire at the time", which is the default,
  so it stops the fallback like any other value. The per-task and per-Stream
  values are entity fields (`Task.reminder_lead_s`, `Stream.reminder_lead_s`)
  because they describe the work; the global value is the preference
  `notifications.task_reminder.lead_s` (§Preference keys), which routine
  occurrences share.
- The UI labels each value with where it came from.

## Quiet hours

A vault default that any device may override
(`vault_overridable`, [`../02-domain/preferences.md`](../02-domain/preferences.md)
§Scope and resolution): set once, quiet hours follow the user to every device,
and a work laptop can keep its own. The window is
`notifications.quiet_hours.window` (`{ start, end }` civil times, one register
so a concurrent edit never pairs one device's start with another's end; `end <
start` wraps midnight). During quiet hours, notifications are queued and fire
at the next allowed time, or are dropped, per
`notifications.quiet_hours.policy = "queue" | "drop"`, default `queue`. A queued notification
fires at the first minute outside quiet hours, capped at 4 hours after its
original time; if still inside quiet hours then, it is dropped with a
`notif.queued.dropped` log line. Several queued notifications collapse into one.
The core applies quiet hours before it returns a plan
(`crates/sunrise-domain/src/notify/policy.rs#apply_quiet_hours`), and a notification moved by
them says so in its body, with the time it was due.

Security events (13–15) ignore quiet hours. Wind-down and focus end are
scheduled into quiet hours only if the user placed them there (a sleep time
inside quiet hours means wind-down fires anyway, because the user asked for it
at that time).

## Focus suppression

During an in-app focus session ([`focus-mode.md`](./focus-mode.md)), only that
session's own end and break notifications (#9) and security events fire. Every
other kind is queued under the quiet-hours rule until 30 s after the session's
planned end: dropped under `drop`, and dropped when that wait passes the 4-hour
cap. An open-ended session counts as one that ends four hours after it began, so
what falls due in those hours is with the OS for their end, and nothing due later
is held however long the session is left running. Ending it lets go of the rest
at once. A reminder that rang before a session reached this device by sync is not
rung again. A held reminder says "Held for focus" where quiet hours would say "Held for quiet
hours". Ending the session early releases what it held on the next re-plan.

## Every device reminds

Every device the account is on sends every kind, and each has one switch of its
own, `notifications.enabled`
([ADR-0085](../11-adr/0085-every-device-reminds.md)). The device-local kinds
(#12, #18 and #16's token-rejected case) are about the device they fire on.

Completing, skipping, moving or snoozing on one device clears the reminder on
the others **once they sync**. A notification stands only while the vault says
it is due, and each re-plan takes down what no longer is. A device that is
offline keeps showing it until then.

## Snooze

A snoozed notification always rings again at the time picked, in quiet hours
too. The snooze is written to the vault as
`notifications.snoozed.<kind>[-<EntityRef>] = { of, until }`, so every device
rings it then and not before. **+5 min** on a focus end writes one too, and
extends what the session holds back with it.

`until` is an instant, so a new time zone does not move it. "Until tomorrow" is
the time of day the notification was due, on the reader's next date.

`of` is the firing that was moved. A snooze on any other firing does nothing, so
a task or block moved since rings at its own time, and one that is done or
deleted does not ring. Once a snooze has rung it is spent: if the same firing is
due again, because its lead time was made shorter, the reader went west, or the
brief a day's task rings with was moved to later, it rings then as well. The next snooze removes entries that fired more than a week
ago. A build that does not know the key keeps it and rings at the old time.

### A task's reminder

A reminder rings before its task by the lead time, a day before it for example.
What its snooze does to the task depends on the time picked
(`crates/sunrise-client-core/src/schedule.rs#reminder_snoozed_to`):

- **Before the task's planned start, or at it:** the task is not touched and no
  deferral is counted, for a move to the time it already has is no move. Only
  the reminder is snoozed, which adds no step to undo. "In an hour" on a reminder
  that rings a day ahead leaves the task on its day.
- **After it:** the task moves, which counts as a deferral and can be undone. "In
  an hour" plans it for that moment. "Until tomorrow" plans it for tomorrow at
  its own time of day. The reminder rings at the time picked, whatever the lead
  time: the snooze names the firing the task has where it moved to.

"Until tomorrow" never rings after the task's new start. If the time of day the
reminder was due is later than that, it rings at the start. A task due at 09:00
and reminded of an hour before is planned for 09:00 tomorrow and rings at 08:00.
It never rings before the moved task's own reminder is due either, or that one
would ring after it. So a task planned for a day rings with tomorrow's brief, at
the time that has tomorrow.

A task whose own `hard` constraints refuse the later time
([`scheduling-constraints.md`](../02-domain/scheduling-constraints.md)) stays
where it is, and only its reminder is snoozed.

Two devices that snooze the same reminder while offline keep the later snooze.
If the earlier one moved the task and the later one did not, that snooze names a
firing the task no longer has. The task stays where it was moved to, and rings
only if its own reminder is still to come.

An older build does not read a task's snooze. It keeps the entry, shows a
reminder it already had on screen until someone clears it, and rings a moved task
by its lead time, once.

All of this is for the buttons of the reminder itself, which act on the
reminder. A `sunrise://task/<id>?action=snooze_…` link, the briefs' menus and the
Defer shortcut act on the task, as the list's Defer does: they move it and leave
its reminder to the lead time, which can have passed by then.

## Actions

Every action is routed through the deep-link and OS action handlers
([`../07-clients/interaction-patterns.md`](../07-clients/interaction-patterns.md))
and runs as a command against the local core. Actions that move time (Snooze,
Defer, Move Open Tasks to Tomorrow, Plan My Day) go through the planner
([`planner.md`](./planner.md)), so a notification action and a drag produce the
same result. **Defer…** and **Move Open Tasks to Tomorrow** are deferrals: each
writes `planned_at` and `+1` on `deferred_count` per task, the same ops as
`Command::Triage` with `Defer` ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md)
§4). An action the OS cannot show as a button remains reachable from the view
the notification opens. **Mark Done**, **Skip** and a snooze that moved its task
can be undone like the same act in a list.

## Settings → Notifications

Lists every kind this platform sends, in catalog order with its toggle (security
events shown as always on), its timing where it has one, and this device's
delivery state (permission, time-sensitive allowed). A kind nothing sends yet
has no row: #16 gets its switch when it is built. Also: this device's own
switch, global lead times and quiet hours. Under how many are scheduled it says
what is not: how many reminders could not be placed and why, that the device's
time zone is not known, or that the device was removed from the account. It also
says when what was last asked of a notification's button, a task link or a kind's
switch was not saved, until a later one is. On desktop, each row's action shows
its shortcut hint where one exists ([`keyboard.md`](./keyboard.md)).

## Preference keys

This page owns every notification preference key; the Preferences entity
([ADR-0050](../11-adr/0050-preferences-and-day-schedule.md),
[`../02-domain/preferences.md`](../02-domain/preferences.md)) stores them and
does not define them. Per-kind keys are `notifications.<kind>.<field>`. Scopes
are the three of `preferences.md`: `vault` (synced), `vault_overridable` (synced
account default a device may override) and `device` (this install only).

| Kind | `.enabled` default | Other fields | Scope |
|---|---|---|---|
| `task_reminder` | `true` | `.lead_s`: `uint`, default `0`; the global floor of the lead-time chain (§Lead times), shared by `routine_due` | `.enabled` `vault_overridable`; `.lead_s` `vault_overridable` |
| `deadline` | `true` | `.lead_s`: `uint`, default `3600` | `.enabled` `vault_overridable`; `.lead_s` `vault` |
| `routine_due` | `true` | — | `vault_overridable` |
| `block_start` | `true` | `.lead_s`: `uint`, default `900` | `.enabled` `vault_overridable`; `.lead_s` `vault` |
| `morning_brief` | `true` | `.offset_s`: `int` −86400..86400, seconds after wake, default `900` | `.enabled` `vault_overridable`; `.offset_s` `vault` |
| `triage_nudge` | `true` | — | `vault_overridable` |
| `evening_plan` | `true` | `.offset_s`: `int` −86400..86400, seconds before sleep, default `7200` | `.enabled` `vault_overridable`; `.offset_s` `vault` |
| `wind_down` | `true` (fires only once a sleep time is set) | `.lead_s`: `uint` 0..14400, default `3600` | `.enabled` `vault_overridable`; `.lead_s` `vault` |
| `focus_end` | `true` | — | `vault_overridable` |
| `timezone_changed` | **`false`** | — | `vault_overridable` |
| `weekly_review` | `true` | — (the time is `review.cadence`, owned by [`reviews-and-stats.md`](./reviews-and-stats.md)) | `vault_overridable` |
| `sync_stalled` | `true` | — | `device` |
| `calendar_reconnect` | `true` | — | `vault_overridable` |
| `shared_change` | `true` | — | `vault_overridable` |
| `place_arrival` | **`false`** | — | `device` (location permission is per device) |

Security events (13–15) have no key. Account-level keys:

| Key | Type | Default | Scope |
|---|---|---|---|
| `notifications.enabled` | `bool` | `true` | `device`: the master switch on this install |
| `notifications.quiet_hours.window` | `{ start: civil-time, end: civil-time }`, or absent; `start` MUST NOT equal `end` | absent | `vault_overridable` |
| `notifications.quiet_hours.policy` | `"queue"` / `"drop"` | `"queue"` | `vault_overridable` |
| `notifications.snoozed` | a map, one register per notification: `<kind>` or `<kind>-<EntityRef>` → `{ of: tstr, until: int ms }` (§Snooze) | empty | `vault` |

A kind this catalog adds is a new row here, and its keys follow the same
pattern.

## Platform mechanisms

| Level | Apple | Android | Windows | Linux |
|---|---|---|---|---|
| passive | `.passive` | channel importance low | toast, no sound | urgency low |
| active | `.active` | channel importance default | toast | urgency normal |
| time-sensitive | `.timeSensitive` (entitlement) | channel importance high | toast `scenario="reminder"` | urgency critical |

Android channels are one per kind, named as in the catalog, so users manage
them in system settings. Every platform's scheduled kinds use absolute-time
triggers (a calendar trigger on Apple, `setExactAndAllowWhileIdle` or its
successor on Android), so a laptop that slept through the fire time delivers on
wake rather than restarting a countdown.

## Testing

- **Rust, per kind:** fire time; quiet-hours queueing; focus suppression; a DST
  day; a sleep time past midnight; a disabled kind is not planned; a press on a
  firing that is gone.
- **Clients:** the reconcile schedules every kind the core returns, with its
  category and actions; a deep-link test per kind with a destination.
- *Target:* an end-to-end test that a reminder set 1 minute ahead fires within
  ±5 s. What is covered today is the scheduling arithmetic
  (`a_task_reminder_fires_at_its_scheduled_time_by_default` in
  `crates/sunrise-domain/src/notify/pipeline.rs`), not delivery.
- A manual regression check on each major OS release, because notification APIs
  change often.
