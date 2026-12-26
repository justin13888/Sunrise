---
status: accepted
---

# Keyboard

Sunrise must be operable end-to-end with the keyboard alone on every platform that has a keyboard.

## Rules

These four rules are normative for every client with a keyboard. The Apple
clients follow them since [#348](https://github.com/justin13888/Sunrise/issues/348).

### 1. Hints everywhere

Every action that has a key binding MUST show that binding **wherever the
action appears**, so a user learns the key from the place they already reach
for the action:

| Surface | How the hint appears |
|---|---|
| Menu bar items | The platform's native key equivalent (macOS draws it; Windows and Linux menus show the accelerator text) |
| Context menus | The same native key equivalent, or the binding right-aligned where the platform has none |
| Toolbar buttons | In the tooltip (`.help` on Apple), after the action's title: "Undo complete ‘Report’ (⌘Z)" |
| Command palette | The binding beside every command |
| Cheat sheet | Every binding, grouped by scope |
| Empty states | The one action that fills the view, named with its key: "Your Inbox is empty. Press ⌘N to capture." |
| Onboarding tips and coachmarks | The key for each action a tip teaches |
| Settings rows that trigger an action | The binding beside the row's button |
| Notification action rows in Settings | The binding, where the action has one ([`notifications.md`](./notifications.md)) |

One helper renders a hint from the keymap, in the platform's notation (`⇧⌘N` on
Apple platforms, modifiers in the order a Mac menu prints them, ⌃⌥⇧⌘;
`Ctrl+Shift+N` elsewhere). No surface formats a chord by hand. On Apple that is
`Keymap.shortcutLabel(for:)`, placed by `Keymap.help` (a tooltip),
`Keymap.menuTitle` (a context-menu row) and `Keymap.pressHint` (an empty state).

The rule binds a desktop-class client: the Mac, and an iPad. A phone shows no
empty-state hint, because it almost never has a key to press it with.

Hints are text as well as glyphs: every hint has an accessibility label that
reads the chord in words ("Command Shift N").

### 2. One keymap source

Each client has exactly **one** table of bindings (`Keymap` on Apple, in
`apps/apple/Sunrise/Keyboard/Keymap.swift`). Every binding, every hint and every
palette entry is derived from it. No view binds a key with a literal chord, and
every bound action is an action in that table, so the palette and cheat sheet
can list it. A test in each client enforces both halves: no literal chord
outside the table, and every action with a chord appears in the palette, the
cheat sheet and at least one menu.

On Apple the two halves are `NoLiteralChordTests` and `KeymapReachTests`
(`apps/apple/SunriseTests/KeyHintTests.swift`). A `.keyboardShortcut(` may name
an action (`for:`), one of `Keymap`'s control chords, or a role
(`.defaultAction`, `.cancelAction`), whose key the platform picks. The control
chords are the three that belong to a control rather than to the app, so none
is an action and none is in the palette: ⌘Q on the menu bar panel's Quit
button, Return on the capture bar's Add button, and the note editor's marks
below. Which menu carries each action is data too, `CommandMenus`, which the
Mac's menu bar and the iPad's key commands both draw from. The row keys are
bare letters and so cannot be menu equivalents; their menu is the row's
context menu, which prints them.

### 3. Desktop parity

Every desktop client (macOS, Windows, Linux, and the web client on a desktop
browser) MUST offer the same set of actions with the same bindings, translated
only by the platform's modifier convention (⌘ ↔ Ctrl, ⌥ ↔ Alt) and where a
platform reserves a chord. An iPad or Android tablet with a hardware keyboard is
held to the same set: palette, cheat sheet, the ⌘/Ctrl bindings and the list
keymap. A phone with no hardware keyboard is exempt. A binding added to one
desktop client is added to the table this page holds, and so to all of them.

### 4. Who has the keyboard

**A row key acts only on a row the user can read, and the keyboard is never taken
from someone who is typing.** On Apple, `RowKeyboard` and `RowSight`
(`apps/apple/Sunrise/Keyboard/`) hold to it:

- **Nothing reaches the rows from under a cover.** While a sheet, an alert, a
  popover or the palette is over the list, the rows are not given the keyboard
  and answer no key. On the Mac, where a popover is a window of its own and may
  leave the keys with the list, it covers the rows it lies over.
- **A key that changes the screen does nothing while a sheet is over it**: `⌘1`
  to `⌘3`, both searches, in-app capture, the two daily briefs and the inspector
  toggle. The user could not see the change, and the keyboard would leave the
  field being typed into. Undo, Redo and global capture still work there. A
  command chosen in the palette runs as the palette closes.
- **The list scrolls to the cursor** whenever the cursor moves, until the whole
  row is clear of the edges, of the headings pinned over it, of the bars and of
  the software keyboard. A row taller than the screen shows its first line and
  at least half a screenful.
- **A row that is not clear like that cannot be read.** If the cursor's row is
  not, after a scroll by hand say, a key that acts on it scrolls to it and does
  nothing else. The next press acts. This is about the cursor: a key acts on
  every ticked row, wherever it is, because each one was ticked on purpose.
- **Any field that takes the keyboard keeps it.** On iOS the rows cannot always
  take the keyboard at once, so the window asks for them for up to two seconds.
  There is one such hand-off for each window, and it ends when a field takes the
  keyboard or another command runs.

## Per-platform default keymaps

Defaults follow platform conventions.

> **There is no TUI column.** This table carried one until
> [ADR-0019](../11-adr/0019-swiftui-macos-client.md) removed the terminal
> client. The `sunrise` CLI that replaced it is **not** a keyboard-driven
> client — it is a set of twenty-three one-shot subcommands (`capture`, `edit`,
> `defer`, `done`, `drop`, `today`, `inbox`, `next`, `focus`, `search`, …), so
> it has no keymap to specify. The Win/Linux and Web columns are the
> contract for clients that do not exist yet: macOS is the only shipping
> desktop client.

> **Reading the macOS column.** Every binding below is **implemented and
> reachable** in `apps/apple`, transcribed as data in
> `apps/apple/Sunrise/Keyboard/Keymap.swift` and resolved in one of two scopes
> (`.application`, attached to the window; `.list`, attached to the task list).
> The Win/Linux and Web columns are the same actions under the desktop parity
> rule above; nothing in them is implemented yet.

| Action | macOS | Desktop (Win/Linux) | Web |
|---|---|---|---|
| Quick capture (global) | `Cmd+Shift+N` | `Ctrl+Shift+N` | extension shortcut |
| Quick capture (in-app) | `Cmd+N` | `Ctrl+N` | `n` |
| Today | `Cmd+1` | `Ctrl+1` | `g t` |
| Inbox | `Cmd+2` | `Ctrl+2` | `g i` |
| Upcoming | `Cmd+3` | `Ctrl+3` | — |
| Search (keeping the query) | `Cmd+F` | `Ctrl+F` | `/` |
| Search (fresh query) | `Cmd+K` | `Ctrl+K` | `/` |
| Open command palette | `Cmd+Shift+P` | `Ctrl+Shift+P` | `Ctrl+Shift+P` |
| Cheat sheet | `?` (in list), `Cmd+/` (menu) | `?` | `?` |
| New stream | `Cmd+Shift+S` | `Ctrl+Shift+S` | — |
| Import calendar (.ics) | `Cmd+Shift+I` | — | — |
| Print the current screen | `Cmd+P` | — | — |
| Morning summary | `Cmd+Opt+M` | — | — |
| End-of-day plan | `Cmd+Opt+E` | — | — |
| Mark done | `X` (when row selected) | same | same |
| Defer | `D` | same | same |
| Schedule | `S` | same | same |
| Move to Stream | `M` | same | same |
| Focus mode | `F` | same | same |
| Up/Down in list | `↑/↓` or `j/k` | same | same |
| Open detail | `Enter`, `→` or `Cmd+↓` | same | same |
| Close detail | `Esc` or `←` | same | same |
| Show or hide the task inspector | `Cmd+Opt+I` | — | — |
| Multi-select toggle | `Space` | same | same |
| Multi-select range | `Shift+↑/↓` | same | same |
| Undo | `Cmd+Z` | `Ctrl+Z` | `Ctrl+Z` |
| Redo | `Cmd+Shift+Z` | `Ctrl+Y` | `Ctrl+Y` |

### Specified bindings, not built

Bindings the feature specs assign, reserved here so no other action takes them.
They join the table above, with their hints, when their features land
([#1486](https://github.com/justin13888/Sunrise/issues/1486), [#1482](https://github.com/justin13888/Sunrise/issues/1482)).

| Action | macOS | Desktop (Win/Linux) | Spec |
|---|---|---|---|
| Needs decision (triage) | `Cmd+4` | `Ctrl+4` | [`planning-views.md`](./planning-views.md) |
| Plan my day | `Cmd+Opt+P` | `Ctrl+Alt+P` | [`planner.md`](./planner.md) |
| Triage: Already done at… | `Shift+X` | same | [`planning-views.md`](./planning-views.md) |
| Triage: Drop | `Backspace` | same | [`planning-views.md`](./planning-views.md) |
| Triage: Keep | `Shift+K` | same | [`planning-views.md`](./planning-views.md) |

Built on macOS in the screens they belong to, and not in the `?` sheet yet
([#1486](https://github.com/justin13888/Sunrise/issues/1486)):

| Action | macOS | Desktop (Win/Linux) | Spec |
|---|---|---|---|
| Save search | `Cmd+S` (in search) | `Ctrl+S` | [`search.md`](./search.md) |
| Nudge a block by one snap | `Opt+↑/↓` | `Alt+↑/↓` | [`planner.md`](./planner.md) |
| Resize a block by one snap | `Shift+Opt+↑/↓` | `Shift+Alt+↑/↓` | [`planner.md`](./planner.md) |
| Move a block a day | `Opt+←/→` | `Alt+←/→` | [`planner.md`](./planner.md) |

Four entries need their exact behaviour stated, because the obvious reading is
wrong:

- **`Cmd+F` is not a find-in-current-list.** Both `Cmd+F` and `Cmd+K` navigate
  to the one Search surface; the only difference is that `Cmd+K` clears the
  standing query first and `Cmd+F` keeps it. There is no in-place list filter.
- **`?` cannot be a menu key equivalent on macOS**, so the cheat sheet also
  carries `Cmd+/`, which is what appears in the Help menu. `?` works while the
  list has focus.
- **`Cmd+P` prints the screen, not the selection.** It renders whatever the
  detail pane is showing — a task list, search results, the calendar day or
  week grid, or the weekly or daily review. On Review → Trends or → History it
  produces a title-and-date page with no rows, by decision; both carry CSV/JSON
  export instead. File → Export as PDF… is the same document written to a file
  and carries no chord of its own.
- **`Cmd+Shift+I` opens a file picker, not an import dialogue.** It is File →
  Import Calendar…, and it raises the main window first, because the import's
  *report* — what was created, what was updated, and every notice grouped by
  code — is a sheet on that window and is the point of the feature. The
  matching export is a submenu (Today | This Week) with no chord, since a
  shortcut that silently picks a window would be guessing.

**Remapping is not implemented** ([#1487](https://github.com/justin13888/Sunrise/issues/1487)). `Keymap.bindings` is a compile-time constant
and Settings → Keyboard offers only the vim toggle below. When remapping lands
it edits the one keymap source, so every hint follows the user's binding.

### Changing a binding

A client that supports it lets each binding be changed, cleared and reset, one
at a time or all at once. The user's bindings are an override over the table on
this page, kept per device and never synced, as the vim switch is: the core
preference `keyboard.bindings`
([`preferences.md`](../02-domain/preferences.md)).

**What is stored.** One JSON object. Each key names a binding as `scope.action`,
and each value is its list of keys; an empty list is a key taken away. A binding
that is not there has its default.

```json
{ "application.today": ["opt+cmd+t"], "list.markDone": ["x", "e"], "list.deferTask": [] }
```

A key is spelled with its modifiers first, in the order `ctrl+`, `opt+`,
`shift+`, `cmd+`, then a character or one of `up`, `down`, `left`, `right`,
`return`, `tab`, `space`, `escape` and `delete`.

**It is read leniently.** Text that is not such an object is no bindings at all;
an entry that cannot be read, or that breaks a rule below, has its default; and
an entry for a command this build does not know is kept and written back.
Between two stored entries that clash, the first in the table keeps its key.

**What is refused**, with the reason said beside the binding:

- a key another command has where both would be live. The refusal names that
  command. Two commands on screens that never overlap may share a key;
- a key the system needs (quit, close, hide, minimise, screenshots, Mission
  Control, Tab, Escape), and one no layout is sure to type: a function key, or
  `Option` with a character and no `Command`;
- a key text editing needs: the clipboard everywhere, and moving, deleting and
  Return wherever a field may have the keyboard;
- a key with no `Command` for something that works while the user types.

A command's own default is always allowed back, unless another command the user
chose has taken it; then that one is named. **Reset All always works.** Return,
Escape, `Cmd+.`, Tab and Backspace in a field, `Cmd+Q`, and the vim motions are
not the user's to move.

### Note editor

The rich-text editor on a Task's body carries its own inline-formatting keymap
(`apps/apple/Sunrise/Notes/NoteInlineText.swift`), which the list keymap does
not shadow:

| Action | macOS |
|---|---|
| Bold | `Cmd+B` |
| Italic | `Cmd+I` |
| Underline | `Cmd+U` |
| Strikethrough | `Cmd+X` |
| Code | `Cmd+E` |

### Calendar block

A block on the calendar grid that has keyboard focus takes the planning keys,
the keyboard path of every drag ([`planner.md`](./planner.md) §Client
contract). Each previews the plan the same drag would, and nothing is written
until Return. They are `Keymap.planning`, not `AppAction`s: each acts on one
block and the plan in progress, so none runs from the palette. The block's
tooltip and spoken hint list them. One event of a repeating block takes them
too: they preview that event alone, and Return asks "which events?" before
it commits.

| Action | macOS |
|---|---|
| Move one snap earlier / later | `Opt+Up` / `Opt+Down` |
| Move the end one snap earlier / later | `Opt+Shift+Up` / `Opt+Shift+Down` |
| Move a day earlier / later | `Opt+Left` / `Opt+Right` |
| Commit the plan | `Return` |
| Cancel the plan | `Esc` |

## Vim mode (opt-in)

Settings toggle `keyboard.vim_mode: bool = false`. Persisted as a per-device
local pref (not synced): the core preference `keyboard.vim_mode`, written to
this device's overlay (`docs/02-domain/preferences.md`). An earlier build kept
it in `UserDefaults` under `editor.vim_mode`; the first vault bind moves it and
deletes that key. Reachable from Settings → Keyboard and from the `?` cheat
sheet, which carries the same toggle so the mode is discoverable from the place
that documents it. **Available on macOS only.** Web is unbuilt.

### What vim mode is

A **navigational subset**, scoped to the task list, and **additive** rather than
modal: a key vim does not claim falls through to the ordinary list keymap, so
`X` `D` `S` `M` `F` keep working with vim on. There is no Insert mode, and
therefore no Normal mode to return to.

### Vim-mode keymap (exhaustive, as shipped)

| Keys | Action |
|---|---|
| `j` `k` | Down / up a row |
| `h` | Close detail (also clears the multi-select set) |
| `l` | Open detail |
| `gg` | Top of list |
| `G` | Bottom of list |
| `u` | Undo |
| `Ctrl-r` | Redo |
| `/` | Search |
| `:` | Command palette |
| `Esc` | Cancel a pending `g`; otherwise falls through to Close detail |

Ten bindings. `gg` is the only prefixed motion. No regex, no macros, no marks.

### Motions deliberately not implemented

An earlier revision of this file specified a full caret-motion set. It is not
implemented, and it is listed here rather than deleted so a reader can tell a
scoping decision from an oversight.

| Keys | Why not |
|---|---|
| `w` `b` `e` `0` `$` | Caret motions need a caret. SwiftUI's `TextField` / `TextEditor` expose no caret position, so there is nothing to move; implementing them means dropping to `NSTextView`. |
| `i` `a` `I` `A` `o` `O` | Insert mode, same reason — and with no Insert mode there is no mode to escape from. |
| `x` `p` `P` | Character-level editing, same reason. |
| `dd` `yy` | These require `d` and `y` to become pending operators. **`d` is already Defer.** A mode that silently turns a one-key defer into the first half of a two-key delete is a mode that loses somebody a task, so the operator-pending state was not built. |

`h` and `l` are also worth calling out: they are bound, but to **Close detail /
Open detail**, not to horizontal motion. There is no horizontal motion in a list.

### Vim-mode conflict mitigation

`Ctrl+Shift+P` is a browser conflict, and macOS is the only shipping client, so
nothing here applies today. Kept as specification for the unbuilt web client:
when vim mode is on, the browser-default `Ctrl+Shift+P` would be intercepted
only inside the Sunrise web-app surface; outside (DevTools open, browser chrome
focused) the browser keeps the binding.

## Discoverability

- `?` in any view opens a contextual cheat sheet — on macOS, and on an iPad
  with an attached keyboard, where `?` works in a list and ⌘/ everywhere. It is
  inert on an iPhone; see [Mobile keyboards](#mobile-keyboards).
- Every surface shows the binding of every action it offers, per
  [Rule 1](#1-hints-everywhere).
- New users see an opt-in "show keyboard tips" coachmark, whose tips name keys.

## Accessibility

- All keyboard shortcuts have a visible UI affordance — no hidden-only commands.
- VoiceOver / TalkBack / NVDA traversal is keyboard-equivalent.
- Focus indicators are *always* visible (no `outline: none` overrides). Contrast is WCAG 2.1 AA minimum (3:1 against adjacent colors). Every interactive element MUST have a visible focus indicator.

### With no vault open

A key command, a menu item and the global capture hotkey act on the open vault,
and **are dropped while there is none**: before the first vault is created,
while it is locked, and between closing one and opening the next. The refusal is
the platform's own (a beep on the Mac, the error haptic on iOS) and nothing is
kept: a ⌘Z that ran by itself after an unlock would be a surprise. The same key
works as soon as the vault is open. A `sunrise://` link is held instead
([`interaction-patterns.md`](../07-clients/interaction-patterns.md#a-link-that-arrives-with-no-vault-open)).

"No vault open" is not "no window". On a Mac with every window closed and the
vault still open, ⌘1 opens a window and shows Today in it. A command waits for a
window that can run it: the vault window in front, once it is not covered by the
recovery-code or restore sheet. A snapshot's window runs none, so with one in
front the menu brings a vault window forward, or opens one, first. Exactly one window runs each press, and each
press is run, so ⌘Z pressed twice before the window is up undoes twice.
Commands still waiting when the vault closes go with it.

## Mobile keyboards

- **An iPad with an attached keyboard runs the desktop set**, as
  [Rule 3](#3-desktop-parity) requires. The row-scoped bindings and the vim
  subset come from `onKeyChord` on the shared `TaskListView`, but for `?`: iOS
  reports that key to `onKeyPress` without its Shift, so on an iPad the rows
  answer it as a key command, live only while they have the keyboard. The `⌘` bindings
  come from `KeyCommandMenus` (`apps/apple/Sunrise/Keyboard/KeyboardCommands.swift`),
  attached to the iOS scene: SwiftUI turns each into a `UIKeyCommand`, listed in
  the ⌘-hold overlay and the iPadOS menu bar, and each hands its action to the
  tab shell exactly as a Mac menu item hands it to the window. The command
  palette (`⇧⌘P`) and the cheat sheet (`⌘/`, or `?` in a list) open as sheets.
  Undo and Redo replace the system's own Edit items rather than sit beside
  them, as `⌘Z` acts on the vault on the Mac. Print and Export as PDF are the
  Mac's alone and are not offered. **An iPhone keeps the palette and the cheat
  sheet inert** and shows no empty-state hints: a phone is exempt from Rule 3,
  and teaching ⌘ chords on a device that almost never has a keyboard is noise.
  Android has no client yet.
- **A software keyboard is told what the field holds.** Capture takes a `text`
  input mode with autocorrect off and no autocapitalisation, so that `#`, `@`,
  `^`, `!` and `~` are typed as-is and predictive text cannot rewrite a token
  the parser is about to read. Both capture fields carry it — the inline bar's
  (`CaptureBar.swift`) and the sheet's (`QuickCaptureView.swift`) — and so does
  search, whose operator grammar has the same exposure.
- **The split is the specification, not the modifier.** The rule is stated over
  a field's *content*: syntax, an identifier the CLI also reads, an opaque
  block of ASCII, a URL, an address, a count. Ordinary prose — a task title, a
  routine title, a block title, a review note — is **not** in that list and
  keeps the system defaults, because autocorrect on a sentence somebody
  dictated is the feature. `TextInputKind` (`PlatformKit.swift`) is the
  vocabulary and `.textInput(_:)` applies it; `keyboardType` and
  `textInputAutocapitalization` have no macOS declaration at all, so the `#if`
  lives there and not at the call sites. `textContentType` is not part of it —
  it is an autofill hint rather than an input mode, and its argument is a
  different type on each platform. `autocorrectionDisabled` does exist on
  both and is applied on both: a Mac's automatic substitutions have no more
  business inside `#travel` than a phone's.
- **Smart Punctuation is not a control this app has.** SwiftUI exposes no
  spell-checking or smart-quote modifier on either platform — the UIKit traits
  that would resolve them (`smartQuotesType`, `smartDashesType`) have no
  SwiftUI spelling — so an in-app toggle for it cannot be built without
  dropping to `UITextField`. It is left to the system setting. Capture syntax
  uses `#`, `@`, `^`, `!` and `~`, none of which smart punctuation rewrites,
  so the exposure this paragraph would have covered is autocorrect and
  autocapitalisation, and those are configured above.
- **What a phone does have** is the affordances a hardware keyboard made
  unnecessary: an explicit **Done** in the capture bar's toolbar, because there
  is no Escape key to hand focus back with, and **Cancel** / **Add** buttons in
  the capture sheet, because the Mac's panel commits on Return and closes on
  Escape and a phone can do neither visibly.
- The per-class target and the audit are in
  [`../07-clients/parity-matrix.md`](../07-clients/parity-matrix.md), which
  grades iOS *Keyboard navigation* `met`: the desktop set on an iPad with an
  attached keyboard, and the list keymap on an iPhone.

## Conflict policy

Where a keyboard shortcut conflicts with a user-installed system shortcut: the user's wins; we silently no-op our handler if the OS reports the binding is intercepted.

### `Ctrl+Shift+P` on web

The web app intercepts `Ctrl+Shift+P` only when focus is inside the app's main element (not in browser chrome / DevTools). Documented in user-facing help. Rebinding is planned ([#1487](https://github.com/justin13888/Sunrise/issues/1487)). Today no client can rebind a key: Settings → Keyboard on macOS and iOS offers only the vim toggle, and the bindings in this document are fixed.
