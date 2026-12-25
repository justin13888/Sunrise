---
status: accepted
---

# Inbox and Capture

The capture surface is the most-used surface in the app. It must be uncompromisingly fast.

## Goals

- Time from intent to confirmed-saved: ≤2 seconds, including the time it takes the user to think and type.
- Available from every surface, with no app-launch needed if the user is on a device with a global hotkey or system widget.
- Parses inline annotations so the user can capture *and* triage in one step when they have the context.

## Capture parser

A pure function `parse(input: &str, now: Timestamp, tz: &TimeZone, streams: &[NamedRef<'_>], contexts: &[NamedRef<'_>]) -> Capture`, in `crates/sunrise-domain/src/capture.rs`. A `Capture` is the `TaskDraft` plus the tokens it could not apply (`unresolved`), whose text stays in the title.

Recognized syntax:

| Token | Effect |
|---|---|
| `#name` | Stream — case-insensitive exact match, else a unique prefix; ambiguous or unknown → unresolved, with the candidates when ambiguous |
| `@name` | Context — matched the same way |
| `^when` | Planned at (`planned_at`); "when" is the bounded phrase set of `parse_when_time`, kind per [`time.md`](../10-cross-cutting/time.md) §1 |
| `!N` (1..5) | Priority |
| `~Xm` / `~Xh` / `~Xd` | Estimated duration; units combine (`~1h30m`), and a bare `~90` is minutes |
| `*due:when*` | Hard deadline (`hard_due_at`; less common, more verbose to avoid collision with markdown). One word: "when" holds no space |
| `*target:when*` | Soft deadline (`target_at`), written the same way |
| Naked text | Title (everything else) |

Examples:

- `Renew passport #travel @errands ^next saturday !1 ~1h`
- `Email Sara about Q3` → unsorted Inbox task
- `Standup ^weekday 9:30 #work-acme` → stream, with `^weekday` unresolved and left in the title: recurrence belongs to a Routine's RRULE

Parser runs *as the user types*; an inline preview shows the structured interpretation. Pressing Enter commits the parsed draft.

## Capture UX patterns

- **Single field.** No labels, no required form fields beyond the title.
- **Stream default.** Capture writes **no stream** (or the vault's `capture_default_stream` preference when set, [`../02-domain/preferences.md`](../02-domain/preferences.md)), so an undated capture lands in the Inbox view, **unless** the user is actively typing into a specific Stream's task list at the moment of capture (in which case that Stream is the implicit target — overridable inline with `#inbox`, which writes no stream). Capture from outside the app (share sheets, hotkeys, widgets, Siri/Tasker, CLI subcommand) **always** follows the no-stream rule. There is no per-device "respect current stream" preference.
- **Today default.** The same rule for the field Today selects on. Capturing into the bar at the top of an unfiltered Today gives a line with no plan, target or deadline `planned_at` = today (an `all_day` value), so the row appears where it was typed. Any of the three in the line still wins, exactly as an explicit `#stream` overrides the Stream default above. Without this the line is filed in Inbox — correct, and invisible on the screen that just accepted it, with nothing on screen to say where it went. This is the *only* other implicit target; a Today narrowed by contexts offers no capture bar at all, because a captured line carries none of the contexts the filter names and would be written and filtered straight back out.
- **A line that lands elsewhere says where it went.** When the task a bar just saved is not in the list under it, because the line named another stream or another day, one line under the bar names the stream, the day or the Inbox it went to.
- **A line is never lost.** The field clears the moment the line is sent, and what is saved is a fresh parse of the whole line rather than the preview, which runs a moment behind the typing. A line that could not be saved goes back in the field with the reason under it.
- **Voice capture** on supporting platforms (iOS Siri, Android voice, watchOS). Voice goes through the same parser.
- **Batch capture.**
  - Web/Desktop: paste of multi-line text auto-detects line-separated batch; a modal preview shows parsed items with checkboxes; user confirms.
  - Mobile: explicit "Batch capture" entry inside the Inbox view (multi-line textarea).
  - Each line becomes a Task (line ≥ 3 non-whitespace chars; shorter lines are skipped).
- **Dedup.** Dedup key is `(account_id, normalized_title, source, captured_within_5_min)`. `normalized_title` = lowercase + strip leading/trailing whitespace + collapse internal whitespace. Duplicate captures are silently dropped; UI shows a brief "Already captured" toast.

## Inbox view

The Inbox is a **view**, not a Stream
([ADR-0046](../11-adr/0046-optional-stream.md) §3). It lists every **untriaged**
task: open, with no effective stream (`stream_id IS NULL` after re-homing), none
of `planned_at`, `target_at` or `hard_due_at`, and no `triaged_at`. Giving a
task a stream or any of the three times moves it out of the Inbox because the
predicate stops holding; **Mark triaged** sets `triaged_at` for a task that
belongs to no stream and has no date, and **Return to Inbox** clears it.

> **Today's build** still keeps the Inbox as a Stream under the fixed id
> [`INBOX_STREAM_ID`](../../crates/sunrise-domain/src/inbox.rs); ADR-0046 §5
> migrates it to the view above.

Inbox view characteristics:

- Reverse-chronological default (newest first).
- Multi-select to bulk-promote, defer, delete.
- "Triage mode": one-task-at-a-time presentation, one keypress per outcome — keep, promote, schedule, defer, delete.

## Capture from outside the app

The **Status** column is measured against the tree, not promised: this table
is part specification and part description, and which half a row is in matters
more than the row itself.

| Source | Result | Status |
|---|---|---|
| macOS global hotkey | Capture window | **live** — `RegisterEventHotKey` ⌘⇧N, plus the menu bar item |
| Apple URL scheme (`sunrise://capture?text=`) | Capture sheet, pre-filled | **live** on both Apple apps; each registers the scheme in its own `info:` block |
| iOS Siri / Shortcuts | Voice → parser → task | **live** — `CaptureTaskIntent` behind the **Capture Task** App Shortcut, shared with macOS |
| iOS Lock Screen widget | Capture sheet | **built, not observed on a device**. The **Quick Capture** widget's button runs `OpenCaptureIntent`, which opens the app with the capture sheet empty. A request that arrives before a vault is open is held until one is ([mobile-ios.md](../07-clients/mobile-ios.md#widgets), [#376](https://github.com/justin13888/Sunrise/issues/376)) |
| iOS Share Sheet | Task with attached link/file/text | **live** for text, a web link and images — the `SunriseShare` extension queues them in the App Group and the app files them into the Inbox on its next open, the link in the note and each image as an attachment ([mobile-ios.md](../07-clients/mobile-ios.md#sharing-extension)). Other files are not offered |
| Android Quick Settings tile | Capture sheet | **not built**; ranked ([`../roadmap.md`](../roadmap.md)) |
| Android share intent | Task with attached link/file/text | **not built**; ranked |
| Android Tasker | Task with arbitrary fields | **not built**; ranked |
| Web bookmarklet / extension | Capture sheet pre-filled | **not built**; ranked |
| CLI subcommand | One-shot commit | **live** — `sunrise capture`, the same parser |
| Email-to-Sunrise | — | **not built**; ranked |

## Performance constraints

- The capture window must render and be ready for input ≤100ms after the trigger fires.
- The parse function must run inline without input lag (< 5ms per keystroke on a 100-char line).
- Commit is local; no network is awaited before the user can dismiss.

## States

Empty / loading / error states follow the three-state contract in [`../07-clients/shared-ui-system.md`](../07-clients/shared-ui-system.md#three-state-view-contract).
