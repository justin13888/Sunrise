---
status: accepted
---

# Time away

A stretch of time in which only part of the vault matters: a trip, a holiday, a
leave. The user names it, says what to keep in view, and everything else is
grouped and folded until it ends.

It is the context shift of [ADR-0073](../11-adr/0073-context-shift.md), which
decides how it behaves. This page says how the apps show it.

## The name

The screens say **time away**: "context shift" means nothing to somebody who has
not read the ADR, and "context" is already the name of the `@` tags. The core,
the CLI (`sunrise shift`) and the bindings keep `Shift`.

## Starting, changing and ending

- **Start Time Away…** is in the command palette and the View menu on the Mac,
  in the palette and the Go menu on an iPad with a keyboard, and in Browse's
  More menu on iPhone and iPad. While one runs, that menu's row is **Time away**
  and holds the change, the end and the start of another.
- The sheet asks for a name and nothing else. It can also hold an end, the
  streams and contexts to keep in view, a time zone and a place. The time zone
  moves the routines set to use local time. **The place is a note**: nothing
  follows it.
- **The mark** is on screen while one runs: "Time away:" and its name beside a
  suitcase, in the Mac's toolbar and in a bar across the top on iPhone and iPad.
  At the largest text sizes the bar shows the name alone. Both are in the layout,
  over nothing, and neither takes the keyboard. VoiceOver reads "Time away:" and
  the name, and until when. Pressing it opens the sheet, whose first button is
  **End time away**.
- **End Time Away** and **Change Time Away…** are commands too. They are greyed
  out while none runs. A key of the user's own for one says so then.
- Starting, changing and ending are each one undo step.

The three commands have no key to begin with ([`keyboard.md`](./keyboard.md)).

## What is grouped

While one runs that names a stream or a context to keep, Today, a stream's list
and a context's list end with one group, **Paused for *name***, with its count.
It is folded until it is opened, and its rows are the list's own: they open, are
completed and are dragged as anywhere else.

- In the group: what is in no stream it keeps and carries no context it keeps.
  To keep tasks with no stream in view, keep the Inbox. In Today the unplanned
  tasks are grouped by the same rule.
- **Never in the group: a task whose deadline is due today or late.** It stays
  in the section it is always in. Reminders are not changed at all.
- Not grouped: the Inbox, where what is captured meanwhile waits to be sorted;
  Upcoming and Unplanned; search, a place and a saved view, which answer a
  question the user asked; and the widgets. Nothing is ever out of reach of
  search.
- What is captured into a list that groups it says where it went.
- **Plan My Day** leaves out what Today groups, by the same rule, says how many
  tasks that is, and has a button that plans them too. `sunrise plan` does the
  same with `--paused` ([`planner.md`](./planner.md) §Plan My Day).

One that names nothing to keep groups nothing. Which tasks are grouped is
`Shift::sets_aside` in `crates/sunrise-domain/src/shift.rs`.

## While you were away

Ending it here turns the sheet into the summary: the routine occurrences missed,
the deadlines that passed and what was captured (ADR-0073 §6). A task in it
opens where it lives.

One that ends by itself, or on another device, opens nothing over what the user
is doing. A line above the screen says it has ended, with a button to the
summary, also when it ended while the app was closed.

## Other devices

One that another device starts, changes or ends shows once it has synced. When
two run at once, the one started last is the one on screen, and the other is
again once that one ends (ADR-0073 §1).
