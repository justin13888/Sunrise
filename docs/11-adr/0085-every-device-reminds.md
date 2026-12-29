# 0085 — Every device reminds, and a snooze is synced

**Status:** accepted

**Amends** [ADR-0066](./0066-times-survive-travel.md) §5: what a notification's
identifier is made of. [ADR-0050](./0050-preferences-and-day-schedule.md)'s
primary notification device is withdrawn.

**Built by** [#1484](https://github.com/justin13888/Sunrise/issues/1484).

## Context

One device per account, the *primary*, sent every reminder and the others
stayed silent. A person may have any number of devices, and nothing says which
one they are near. The primary was whichever had claimed the role first, so a
reminder could ring only on a laptop in a drawer. The plan to hand over from a
quiet primary needed a relay that knows when each device was last used, and
would have shown duplicates while it did.

Ringing everywhere brings its own problem: a reminder answered on the phone is
still on the Mac's screen.

## Decision

**1. Every device sends every reminder.** Each has one switch of its own,
`notifications.enabled`, in its own overlay. There is no primary device, no
register naming one and no takeover. A value an older build wrote under
`notifications.primary_device` stays in the vault as an unknown key and is read
by nothing.

**2. Acting on one device clears the others when they sync.** A notification
stands while the vault still says it is due. Completing the task, skipping the
occurrence, moving it or snoozing it changes that on every device, and each
re-plan takes down what no longer stands, on screen or still to come.

**3. A snooze is a preference.** `notifications.snoozed.<kind>[-<EntityRef>]`
holds `{ of, until }`: which firing was moved, and to when. It applies only to
the firing it names, so a task moved since is not held back by it. A task
reminder's snooze also moves the task, but only to a time after its planned
start (amended by [#1634](https://github.com/justin13888/Sunrise/issues/1634)).
It moved the task every time before, and nothing rang again where the lead time
was as long as the snooze.

**4. An identifier says what a notification is about, never when it fires.** It
is `sunrise.notify.<kind>`, then the entity, then the date or occurrence where
one kind has several. A *revision* stored with it covers the instant and every
word shown, so a renamed task replaces its request.

**5. The soonest 64 are held.** That is all iOS keeps for one app. Snoozed
reminders and waiting alerts count, and nothing far off displaces something
near.

**6. A device removed from the account is quieted as a sign-out is.** It may be
lost, and its reminders are task titles on a lock screen. Once it knows it was
removed it takes down every notification it holds or shows, schedules none, and
posts one alert that says it was removed and that reminders have stopped there.
That alert names no task. Whether it is removed is read from the vault's
revocation register on every re-plan, so a device reinstated later
([ADR-0056](./0056-a-revocation-is-withdrawn-only-by-its-author.md)) plans again by itself, and
a second removal is announced again.

**7. A running session with no planned end holds a reminder for four hours at
most**, counted from its start: the cap quiet hours already have. What it holds
is with the OS for that moment from the beginning, so a phone that sleeps
through the session's end still rings. Nothing due after the cap is held.

**8. Whoever opens a vault re-plans before letting go of it.** A window, a
notification's button, a background run, an App Intent and a Focus filter all
go through one place that reads the OS permission again and re-plans, whatever
became of the work in between.

## Alternatives considered

| Alternative | Why not |
|---|---|
| **A removed device keeps reminding, since its vault is still open** | Whoever holds a lost phone would go on being shown its tasks. |
| **A removed device goes quiet on the relay's refusal** | The relay refuses it with the answer it gives an unknown device or a bad signature, so a fault there would silence a device nobody removed. |
| **A session with no end drops what falls in it** | One left running costs every reminder after it. |
| **The device used last reminds** | Needs a heartbeat to the relay, and is wrong for someone who has just picked up the other device. |
| **An op per notification shown, so only the first device rings** | Two offline devices both ring anyway, and every reminder writes to the log. |
| **A snooze field on the task** | Four of the kinds that can be snoozed are about no task, and it would need a migration. |
| **A new entity for snoozes** | A preference already merges per key, and `core-v0.2.0` keeps keys it does not know. |

## Consequences

- Someone with four devices in one room hears a reminder four times, and turns
  the switch off on three.
- A device that is offline keeps showing a reminder answered elsewhere until it
  syncs.
- A device that was offline when it was removed goes on reminding until the
  removal reaches it. The relay refuses its next session before any op is sent,
  so one that never syncs again is not quieted by this.
- An older build does not read a snooze. It rings at the old time, and does not
  lose the entry. A build that reads snoozes but not a task reminder's does the
  same with that one.

## What would force revisiting this

A platform that lets an app withdraw a notification from the user's other
devices without a sync.
