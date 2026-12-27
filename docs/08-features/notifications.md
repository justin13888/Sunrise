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
   `ReminderIntent` — what, when, which category, which actions, which deep
   link — by the pure `sunrise_domain::notify` functions (today
   `crates/sunrise-domain/src/notify/pipeline.rs:73#plan_reminders`), so the rules are the
   same on every client and testable without a device. A client only registers
   intents with the OS and routes the responses back as commands. It never
   decides whether or when something fires.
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
| 1 | Task reminder | A task's `planned_at` time minus its resolved lead time (§Lead times). Not for date-only plans. | Mark Done · Snooze 1 h · Snooze until tomorrow | on | `notifications.task_reminder.enabled` | scheduled | active |
| 2 | Deadline | A task's `hard_due_at`: lead time before a timed deadline (default 60 min); morning-brief time on the day of a date-only one. Never for `target_at`. | Mark Done · Defer… · Snooze 1 h | on | `notifications.deadline.enabled`, `.lead_s` | scheduled | active |
| 3 | Routine due | A routine occurrence's `planned_at` time minus its lead time. Replaces #1 for routine tasks, never adds to it. | Mark Done · Skip · Snooze 1 h | on | `notifications.routine_due.enabled` | scheduled | active |
| 4 | Block start | A block's start minus its lead time (default 15 min). | Start Focus · Snooze 5 min | on | `notifications.block_start.enabled` | scheduled | time-sensitive |
| 5 | Morning brief | Wake + 15 min per the day schedule; 08:00 without one. | Plan My Day · Open Triage (when the queue is non-empty) | on | `notifications.morning_brief.enabled`, `.offset_s` | scheduled | active |
| 6 | Late-task triage nudge | Once a day, when the triage queue ([ADR-0047](../11-adr/0047-deadlines-and-lateness.md)) is non-empty and has changed since the last nudge. Fires at the morning-brief time, **folded into the brief** when #5 is on. | Open Triage | on | `notifications.triage_nudge.enabled` | scheduled (content refreshed on each re-plan) | passive |
| 7 | Evening plan | Sleep − 120 min per the day schedule; 20:00 without one. | Move Open Tasks to Tomorrow · Open | on | `notifications.evening_plan.enabled`, `.offset_s` | scheduled | active |
| 8 | Wind-down | Sleep − `lead_s` (default 60 min) per the day schedule ([#301](https://github.com/justin13888/Sunrise/issues/301)). Never fires without a sleep time. | See Tomorrow · Snooze 15 min | on once a sleep time is set | `notifications.wind_down.enabled`, `.lead_s` | scheduled | time-sensitive; see §Wind-down |
| 9 | Focus session end / break | A focus session's planned end, and a break's end. | +5 min · Start Break / End Session | on | `notifications.focus_end.enabled` | scheduled at session start, cancelled if the session ends early | time-sensitive |
| 10 | Time zone changed | The device's zone differs from the zone it last observed. | Review Times · Keep | **off** | `notifications.timezone_changed.enabled` | on event | passive |
| 11 | Weekly review | The review cadence ([`reviews-and-stats.md`](./reviews-and-stats.md)); default Friday 16:00. | Start Review · Snooze until tomorrow | on | `notifications.weekly_review.enabled`, `review.cadence` | scheduled | active |
| 12 | Sync stalled | Local ops unacknowledged by the relay for 6 h while the device had network, or a terminal refusal from the relay. | Open Sync Status | on | `notifications.sync_stalled.enabled` | on event | active |
| 13 | New device paired | A device joins the account. Every other device. | Review Devices | **always** | — | on event | time-sensitive |
| 14 | Device revoked | A device is revoked. Every remaining device, and the revoked one ("This Mac was removed from your account"). | Review Devices | **always** | — | on event | time-sensitive |
| 15 | Recovery code used or changed | The account's recovery blob is fetched, or a new recovery code is sealed. Every device. | Review Security | **always** | — | on event (needs a server-originated account event) | time-sensitive |
| 16 | Calendar reconnect needed | This device's calendar token is rejected; or, on the primary device only, no device has fetched an account for 24 h ([ADR-0049](../11-adr/0049-calendar-integrations-per-device-oauth.md)). | Reconnect | on | `notifications.calendar_reconnect.enabled` | on event | active |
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

"Built" means the kind is scheduled from a core intent and delivered with its
actions. macOS and iOS/iPadOS are the shipping clients; Android, Windows and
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
| 3 | Routine due | **built** (`ReminderKind::Routine` for a routine occurrence, under its own identifier, with the task category's actions and so no Skip, [#1485](https://github.com/justin13888/Sunrise/issues/1485)) | **built** (same) | not delivered | no client | no client | no client |
| 4 | Block start | **built** (open only; no actions, [#1485](https://github.com/justin13888/Sunrise/issues/1485)) | **built** (same) | not delivered | no client | no client | no client |
| 5 | Morning brief | **built** (Plan My Day opens the day's plan as a preview; Open Triage when the nudge is folded in) | **built** (same) | not delivered | no client | no client | no client |
| 6 | Triage nudge | **built** (Open Triage opens the triage queue, a sheet over the window with the queue's four actions) | **built** (same) | not delivered | no client | no client | no client |
| 7 | Evening plan | **built** (Move Open Tasks to Tomorrow and Open open the end-of-day plan, where the move is) | **built** (same) | not delivered | no client | no client | no client |
| 8 | Wind-down | **built** (`.timeSensitive`, with the Time Sensitive entitlement on the Mac's Release build and both iOS builds; a Mac Debug build lacks it, so the system delivers it as active. See Tomorrow opens the end-of-day plan; Snooze 15 min posts it again) | **built** (same) | not delivered | no client | no client | no client |
| 9 | Focus end / break | not built ([#1485](https://github.com/justin13888/Sunrise/issues/1485)) | not built (same) | not delivered | no client | no client | no client |
| 10 | Time zone changed | **built** (posted on the re-plan a zone change causes; Review Times opens the calendar) | **built** (same) | not delivered | no client | no client | no client |
| 11 | Weekly review | not built ([#1485](https://github.com/justin13888/Sunrise/issues/1485)) | not built (same) | not delivered | no client | no client | no client |
| 12 | Sync stalled | **built** (Open Sync Status opens Settings) | **built** (same) | not delivered | no client | no client | no client |
| 13 | New device paired | **built** (Review Devices opens Settings) | **built** (same) | not delivered | no client | no client | no client |
| 14 | Device revoked | **built** (same) | **built** (same) | not delivered | no client | no client | no client |
| 15 | Recovery code used or changed | **built** for a rotation that retires the code (Review Security opens Settings); a fetch of the blob is blocked on a server account event | same | not delivered | no client | no client | no client |
| 16 | Calendar reconnect | not built; blocked on [#930](https://github.com/justin13888/Sunrise/issues/930) | not built; same | not delivered | no client | no client | no client |
| 17 | Shared change | not built ([#1485](https://github.com/justin13888/Sunrise/issues/1485)); sharing, which it waited on, has landed | not built; same | not delivered | no client | no client | no client |
| 18 | Place arrival | **built** (posted at once on a region enter by `PlaceMonitor`, under one alert identifier that names no place; Open "Here Now" opens the Here Now sheet; Mark Done when one task). A place is required from the task editor | **built** (same) | not delivered | no client | no client | no client |

**Known defects** ([#1484](https://github.com/justin13888/Sunrise/issues/1484)), all on the Apple clients: a renamed task keeps its
old title in a pending reminder; task, routine and block reminders are not held
during focus; turning the master switch off also stops the security events that
§Security events says are always on; only the next 24 hours are scheduled;
`notifications.block_start.lead_s` is ignored; and no device takes over from a
quiet primary. Settings also shows a switch for each kind not built
([#1485](https://github.com/justin13888/Sunrise/issues/1485)).

What exists today, read from the tree:

- **The core** produces intents for two sources, a task's `planned_at` and a
  block's start (`crates/sunrise-core/src/engine/notify.rs#query_reminder_intents`).
  A task that is a routine occurrence plans as `ReminderKind::Routine` (#3),
  in place of `ReminderKind::Task`, never beside it. The core also reads what
  the rest of the catalog is planned from
  (`crates/sunrise-core/src/core/notify.rs`): the open tasks with a hard
  deadline, the security events from after this device joined (another
  device's certificate, a revocation, a rotation that carried no share to the
  recovery code's holders), and the age of the oldest op the relay has not
  acknowledged.
- **The catalog is data.** `NotificationKind`
  (`crates/sunrise-domain/src/notify_catalog.rs#NotificationKind`) is one row
  of §Catalog each: its key, default, level, delivery, audience, actions, and
  whether focus and quiet hours hold it; a test holds it equal to the table
  above. `place` is the one path every catalog kind's fire time takes:
  focus (§Focus suppression), then quiet hours.
- **The Apple clients** share one scheduler: `ReminderScheduler`
  (`apps/apple/Sunrise/Notifications/ReminderScheduler.swift`) follows the
  change feed, re-plans on a clock or calendar-day change (iOS's
  significant-time-change notification, macOS's `NSSystemClockDidChange` and
  `NSCalendarDayChanged`), and reconciles against the OS's pending requests.
  Each pass hands the OS three things: the rest of the catalog and the alerts
  from `SunriseCore::schedule_notifications`, applied as the core reconciled
  them, with the revision stored in each request's `userInfo` and the ledger
  kept per vault in `UserDefaults`; wind-down from
  `SunriseCore::wind_down_plan`; and the reminders, still planned in Swift
  from `Query::ReminderIntents` under the settings `NotificationPreferences`
  reads from the vault's preferences (#489), with a kind switched off left out and the cap shared with the
  first two. The master switch and the primary-device flag those settings hold
  also gate the catalog: off plans nothing, and a device that is not primary
  keeps only the kinds every device shows. A category is registered per kind
  of the catalog with the catalog's buttons
  (`apps/apple/Sunrise/Notifications/ReminderPlan.swift#ReminderCategory`); a
  catalog snooze posts the notification again under `sunrise.snoozed.`, which
  no reconcile cancels, since the core fixes the briefs' and the deadline's
  instants. Every request carries the catalog's interruption level, and its
  calendar trigger carries its zone, so it keeps its instant across a zone
  change. The time-zone notice is the catalog's alert, posted on the re-plan
  the zone change causes. Settings → Notifications lists each kind with its
  switch, written to the key's own scope, and its key hint where the keymap
  binds one (`apps/apple/Sunrise/Views/NotificationKindsSection.swift`).
- **The wind-down trigger** (#8) is computed: the client layer's
  `reminders::wind_down_notification`
  (`crates/sunrise-client-core/src/reminders/wind_down.rs`) takes the next
  sleep time of the day schedule
  ([`../02-domain/day-schedule.md`](../02-domain/day-schedule.md)) in the
  reader's zone, less `notifications.wind_down.lead_s`, on the primary device
  with `notifications.enabled` and `notifications.wind_down.enabled` on. It is
  held under its own identifier, `sunrise.wind_down`, outside the reminder
  namespace, so the reminder reconcile never cancels it, and
  `reconcile_wind_down` says whether to add, replace, cancel or keep it; a
  zone change moves it and replaces it. `Schedule::wind_down` carries it,
  the seam exports it as `SunriseCore::wind_down_plan`, and `sunrise reminders
  plan` prints it. The Apple clients schedule it at the time-sensitive level
  and carry the Time Sensitive entitlement (the Mac on Release only, in
  `apps/apple/macOS/Sunrise.entitlements`; iOS in the target's entitlements
  in `apps/apple/project.yml`). The App ID capability and the provisioning
  profiles that grant it to a signed build are not in place yet
  ([#1329](https://github.com/justin13888/Sunrise/issues/1329)). Settings
  shows whether time-sensitive delivery is allowed beside the wind-down row
  and explains the Sleep Focus when it is turned on (§Wind-down).
- **The client layer** turns the core's intents into an OS schedule
  (`crates/sunrise-client-core/src/reminders/mod.rs`): the 24-hour horizon,
  the 56-request cap with the earliest kept, the body text, and the reconcile
  against what the OS holds. A request's identifier is the intent's
  `identity()` — `sunrise.reminder.<kind>.<entity>`, never its fire time
  ([ADR-0066](../11-adr/0066-times-survive-travel.md) §5) — and a *revision*
  stored with the request says whether it still fires at the planned instant
  with the planned text. A reminder that moved, including a floating one
  re-planned after a zone change, is **replaced** under its identifier rather
  than cancelled and added; an unchanged plan touches the OS not at all. Each
  request fires at an absolute instant, so an OS trigger built from it must
  keep that instant across a zone change ([#520](https://github.com/justin13888/Sunrise/issues/520)).
  `schedule` (`crates/sunrise-client-core/src/reminders/schedule.rs`) does the
  whole re-plan in one call, Focus filter included, and the seam exports it
  as `SunriseCore::schedule_reminders`. The Apple scheduler still plans the
  reminders in Swift until it adopts this.
- **The rest of the catalog** is planned beside the reminders, in
  `ReminderKind`-free records so no client's exhaustive switch over it breaks
  (`crates/sunrise-client-core/src/reminders/catalog.rs`,
  `crates/sunrise-client-core/src/reminders/alerts.rs`). The deadline, the two
  briefs and the triage nudge are *scheduled*, under `sunrise.notify.`, and
  reconciled like the reminders; the security, sync and zone notices are
  *posted once*, under `sunrise.alert.`, which no reconcile cancels. What this
  device has already posted is a `NotificationLedger` the caller keeps beside
  its own device state (`crates/sunrise-client-core/src/reminders/ledger.rs`);
  a fresh one adopts the events the vault already holds without posting them.
  Reminders and scheduled catalog kinds share the 56-request cap. The seam
  exports it all as `SunriseCore::schedule_notifications` and the catalog as
  `notification_catalog`; `sunrise reminders plan` prints the schedule, and
  `sunrise reminders kinds|on|off` list and toggle the kinds.
- **The keys** of §Preference keys are in the core's key table
  (`crates/sunrise-domain/src/preferences/keys.rs#PREFERENCE_KEYS`), stored and
  resolved there and served by `Query::Preferences` ([#337](https://github.com/justin13888/Sunrise/issues/337)).
  The client layer reads the master switch, the task-reminder lead time, the
  quiet window and policy, the primary-device register and the
  `task_reminder`, `block_start` and `routine_due` toggles from them
  (`crates/sunrise-client-core/src/reminders/policy.rs#reminder_policy`), and
  maps the Apple client's old `UserDefaults` values onto them for a one-time
  move (`crates/sunrise-client-core/src/preferences/legacy.rs`,
  [#489](https://github.com/justin13888/Sunrise/issues/489)). An unset
  primary register reads as primary and asks the client to claim it. The
  Apple client reads these through `reminder_policy` when a vault opens, runs
  that one-time move on the same bind, and writes each edit to this device's
  overlay (`apps/apple/Sunrise/Notifications/NotificationPreferences.swift`);
  the planner itself does not read the keys yet
  ([#347](https://github.com/justin13888/Sunrise/issues/347)): the
  `block_start.lead_s` floor in particular is still the domain's constant.
- **On iOS**, on-event kinds need a background wake. The scheduler reconciles
  at the end of every background run — each refresh task and silent push
  ([`mobile-ios.md`](../07-clients/mobile-ios.md#background-sync), #367) — so
  an event a peer wrote is scheduled at the next such run rather than at the
  next launch; how soon that is, the OS decides.

### Notifications with no vault open

A tap or a button used while no vault is open is lost, on both Apple clients:
`ReminderScheduler` is what the notification center reports to, and it exists
only while a vault does. `AppSurfaces` already holds a `sunrise://` link until a
vault opens and runs it once
([`interaction-patterns.md`](../07-clients/interaction-patterns.md#a-link-that-arrives-with-no-vault-open)),
and #1484 can hand it these. What that hold carries today:

- **It holds links only.** Opening something, completing a task and the task
  reminder's snoozes (1 h, tomorrow, next week) are links. The catalog's snooze
  (5 min, 15 min, 1 h, tomorrow) is not: it posts the delivered notification
  again, and a link has no room for that notification's content. #1484 has to
  give it a form that can be held, or post it again without a vault.
- **On a Mac, a tap that finds no vault window opens one.** The link runs once.
  A tap delivered at launch, after the app's first window has been made but
  before it is on screen, can still open a second window beside it, so #1484
  should not ask for a window until launch has finished.

## Details

### Morning brief and triage nudge

The brief opens the morning summary (`sunrise://morning`). When the triage queue
is non-empty, the brief's body names it ("3 tasks need a decision") and offers
**Open Triage**, and no separate nudge fires. With the brief off, the nudge fires
alone at the same time. The nudge fires at most once per civil day and only when
the queue changed since the last one, so an untouched queue does not nag.

A date with no day schedule fires the brief at 08:00 and the evening plan at
20:00, whatever their offsets: an offset counts from a wake or a sleep time, and
that date has neither. A date-only deadline (#2) fires at the morning brief's
time of its date, whether or not the brief itself is on.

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

Kinds 13–15 are always on, go to **every** device regardless of the primary
device rule, are never suppressed by quiet hours or focus, and cannot be
snoozed. They are raised when the device applies the op that records the event
(a `device_cert` publication for a new device, a `device_revoke`, an
`identity_transition` that carries no share to the recovery code's holders and
so retires the code, [ADR-0070](../11-adr/0070-a-recovery-code-survives-a-rotation-that-carries-it.md)
§1), so a device learns of them on its next sync. Only events from after the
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
  to 15 minutes; timed deadlines to 60 minutes.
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
The core applies quiet hours before it returns an intent
(`crates/sunrise-domain/src/notify/policy.rs#apply_quiet_hours`), and an intent moved by
them carries `deferred_from` so the client can say "delayed from 06:15" only
when that is true.

Security events (13–15) ignore quiet hours. Wind-down and focus end are
scheduled into quiet hours only if the user placed them there (a sleep time
inside quiet hours means wind-down fires anyway, because the user asked for it
at that time).

## Focus suppression

During an in-app focus session ([`focus-mode.md`](./focus-mode.md)), only that
session's own end and break notifications (#9) and security events fire. Every
other kind is queued under the quiet-hours rule until 30 s after the session's
planned end: dropped under `drop`, and dropped when that wait passes the 4-hour
cap. An open-ended session has no end to wait for, so what falls in it is
dropped, as a notification still inside quiet hours at its cap is. A held
reminder says "Held for focus" where quiet hours would say "Held for quiet
hours".

## Multi-device dedup

One device per account is the **primary**; it delivers every kind except
security events (every device) and the device-local kinds (#12, #18, and #16's
token-rejected case, which fire on the device concerned). Other devices stay
silent.

- **One register.** `notifications.primary_device` is a `vault`-scope register
  holding a device id. It is unset by default; the first device that enables
  notifications while it is unset claims it by writing its own id. Because it is
  one LWW register, exactly one primary exists by construction: two concurrent
  claims converge on one id. The user moves it from Settings on any device. A
  register naming a revoked device reads as unset.
- **The core enforces it.** `ReminderIntents` returns no primary-only intent
  on a device whose id is not the one the register holds.

When the primary goes quiet (no check-in for 1 hour), the relay tells every
active device to take over; users may briefly see duplicates. This is
deliberately simple: no first-to-fire suppression op.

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
the notification opens.

## Settings → Notifications

Lists every kind in catalog order with its toggle (security events shown as
always on), its timing where it has one, and this device's delivery state
(permission, time-sensitive allowed). Also: global lead times, quiet hours, and
the primary-device choice. On desktop, each row's action shows its shortcut
hint where one exists ([`keyboard.md`](./keyboard.md)).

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
| `notifications.primary_device` | device id, or unset | unset; the first device that enables notifications claims it (§Multi-device dedup) | `vault` |
| `notifications.quiet_hours.window` | `{ start: civil-time, end: civil-time }`, or absent; `start` MUST NOT equal `end` | absent | `vault_overridable` |
| `notifications.quiet_hours.policy` | `"queue"` / `"drop"` | `"queue"` | `vault_overridable` |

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
  day; a sleep time past midnight; a disabled kind yields no intent; the
  primary-device rule.
- **Clients:** the reconcile schedules every kind the core returns, with its
  category and actions; a deep-link test per kind with a destination.
- *Target:* an end-to-end test that a reminder set 1 minute ahead fires within
  ±5 s. What is covered today is the scheduling arithmetic
  (`a_task_reminder_fires_at_its_scheduled_time_by_default` in
  `crates/sunrise-domain/src/notify/pipeline.rs`), not delivery.
- A manual regression check on each major OS release, because notification APIs
  change often.
