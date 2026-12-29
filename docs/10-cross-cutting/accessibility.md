---
status: accepted
---

# Accessibility

Accessibility is a baseline, not a feature. Every release passes the checks in this spec.

## Targets

- **WCAG 2.1 AA** for visual contrast, keyboard navigation, screen reader support — across the board, on every platform.
- **WCAG 2.1 AAA** for the small set of surfaces where readability under stress matters most: error-state copy, focus-mode timer text, password-entry hints. AAA on these surfaces is a target, not a release gate; AA remains the only blocking bar.
- **iOS:** VoiceOver, Dynamic Type, Reduce Motion, Differentiate Without Color, Voice Control.
- **Android:** TalkBack, font scaling, color inversion, switch access.
- **Desktop / Web:** NVDA, VoiceOver (macOS), JAWS; full keyboard equivalence.
- **CLI:** plain text on stdout, one record per line, no colour and no glyph art — which makes it the most screen-reader-friendly surface Sunrise has, and a usable fallback for anything the GUI gets wrong.

## Concrete requirements

### Color and contrast

- Text on surface: AA (4.5:1) minimum, AAA (7:1) preferred for body text.
- Interactive elements at AA against their background.
- Color is never the *only* signal: every color-coded state has a glyph, label, or pattern.

### Type

- Respect Dynamic Type (iOS) and font scale (Android, OS).
- Supports up to 200% scale without truncation or layout breakage.
- Minimum body size: 14pt on mobile, 13pt on desktop.

### Motion

- Respect `prefers-reduced-motion`.
- Transitions disabled or instant in reduced-motion mode.
- No essential information is conveyed only through motion.

### Keyboard

- Every action reachable by keyboard.
- Tab order matches visual order.
- Focus indicator always visible (`outline: none` is forbidden).

### Screen reader

- Every interactive element has an accessible name.
- Live regions used for status changes (sync state, save confirmation).
- Custom controls expose ARIA roles or platform equivalents.

### Touch targets

- 44×44pt minimum on iOS; 48dp on Android.
- Adequate spacing between adjacent targets.

### Captions / alternatives

- Voice captures: optional transcription preview.
- Attached audio/video: future; no autoplay.

## Tooling

- **axe-core** in CI for the web app (zero violations on critical paths).
- **iOS Accessibility Inspector** smoke pass per release.
- **Android Accessibility Scanner** smoke pass per release.
- **Manual screen reader** spot checks: TalkBack on Android, VoiceOver on iOS and macOS, NVDA on Windows.
- **CLI:** already structured text; validate that every column a human needs is present without colour.

### Per-platform a11y CI

| Platform | Tool | When | Gate |
|---|---|---|---|
| Web | `axe-core` invoked from every Playwright critical-path test | every PR | zero violations required |
| macOS | XCUITest `performAccessibilityAudit()` over the main screens (`apps/apple/SunriseUITests/AccessibilityAuditUITests.swift`) | `mise run macos-uitest`, on a Mac with developer mode on | suite must pass |
| iOS | XCUITest `performAccessibilityAudit()` over the main screens (`apps/apple/SunriseiOSUITests/AccessibilityAuditUITests.swift`), plus an Accessibility Inspector smoke test on a Release build | `mise run ios-app` on every build, on an iPhone, and five of its tests on an iPad too, which CI runs after a merge; the smoke test on release-PR branches | suite must pass |
| Android | Accessibility Scanner on the signed APK | nightly on `main` | suite must pass |
| All platforms | 2-hour manual checklist run by a designer + engineer | every release | results checked in at `qa/a11y-<release>.md`, copied from [`qa/a11y-checklist-template.md`](../../qa/a11y-checklist-template.md) |

### The Apple audit

`apps/apple/SunriseiOSUITests/AccessibilityAuditUITests.swift` runs XCUITest's `performAccessibilityAudit()` over every issue type on five screens, on the iPhone simulator: Onboarding, Today, Calendar, Browse and Focus, and on Today again with a task row on it and at the largest accessibility text size (`accessibility5`). A screen fails once and lists all of its issues. On the iPad simulator five of its tests run ([the iPad pass](../../apps/apple/README.md#tests-on-an-ipad)): Browse, Calendar, and what only an iPad draws: Upcoming's three grids, and the palette and the `?` sheet at the largest text size. It is part of `mise run ios-app`, so it runs on every iOS build. It found 71 issues on its first run (#1353), and these fixes cleared them:

- **Contrast.** Secondary text uses the palette's muted colour (`.foregroundStyle(.muted)` in `apps/apple/Sunrise/Design/Tokens.swift`) instead of the system's `.secondary`, which is the label colour at 60% and measures about 3.5:1 on white. On iOS the app's tint is the palette's accent instead of the system blue, and filled buttons use `accentProminentButton()`, the accent with its own text colour (white on the light accent, near-black on the dark one). No token changed. The Focus figures keep clear of the floating tab bar's shadow, where they measured under 4.5:1.
- **Dynamic Type.** No text on these screens uses `.caption2`, the one text style that is the same size from xSmall to Large; the auditor reads text that does not change as it steps the size as only partly supporting Dynamic Type. Layouts that change at the accessibility sizes switch with `AnyLayout` rather than `ViewThatFits`, so each piece of text stays the same view as it grows: the Focus figures stack, the calendar's date moves under its stepper, and the capture bar's Add moves under its field. The calendar's hour grows with its label (`CalendarMetrics`), and its gutter grows to its widest label.
- **Clipping.** Onboarding and the empty states scroll instead of cutting text off (`EmptyStateView` replaces `ContentUnavailableView` on Today and Focus), and the calendar's date wraps at its words instead of shrinking. The capture field's example line (`apple.capture.prompt` in `i18n/en.toml`) is short enough to fit the one-line field whole at the largest text size on an iPhone SE, the narrowest iPhone the app runs on; the old, longer example was shrunk to fit. The recovery-code, restore and shared-stream sheets scroll above buttons that stay in place (`SheetScaffold`), and the recovery code's "I have written it down" appears only once the last word has been on screen.
- **Hit areas and names.** The calendar's Previous and Next buttons are at least 44 points square on iOS (`MinimumTouchTarget`). The calendar's day column, which its drop target makes an element, is named by its day. Its hour rules and a stream's colour dot are hidden from VoiceOver, and the capture field is named "Capture".

The audit of Today with a task row (#1417) found the row's Complete button 17 points square and its chips, such as `#Inbox` at 38 by 14 points, too small to touch inside a tappable row, the chips and the section header's count in `.secondary`, and the section header itself in iOS's secondary label colour. The Complete button is 44 points square (`MinimumTouchTarget`). On iOS a row's title is its one text element (`TaskRowText` in `apps/apple/Sunrise/Views/TaskRowView.swift`), with the row's state and chips, in the core's spoken order, as its value; the priority, waiting mark and chips it speaks are hidden, so no chip is a target of its own. The chips and the section header, heading and count, use the palette's muted colour.

The audit of Calendar once reported text with no element (#1575). It was the toolbar's own Week and Today. The auditor steps the text size up and back while it runs, and the snap picker's UIKit button could keep the size it had at the largest text, so the toolbar stayed too tall and those two were drawn away from the frames the auditor had read. On iOS the picker's label is now the app's own (`snapPicker` in `apps/apple/Sunrise/Views/CalendarView.swift`), which shrinks with the text, and nothing is accepted for it.

The suite accepts three kinds of issue, each expected behaviour rather than a defect, and each limited to the elements it names in `acceptsIssue(_:)` with the reason beside it:

- the capture bar's Add, for contrast, only while it is disabled: WCAG 2.1 §1.4.3 exempts inactive controls;
- scrolling content under the floating tab bar or its shadow, for contrast: the auditor measures it against the bar's glass, and the same text passes once it is scrolled clear;
- Browse's Streams and Contexts headers and its stream rows, for Dynamic Type and clipping: they do grow, but the auditor steps the text size up, and the larger rows above push these out of the lazily built list, where it can no longer measure them.

On an iPad the selected title of the floating tab bar across the top of the window is drawn in the tab view's tint, on the system's selection pill, and the pill takes its shade from what is behind the bar's glass. Measured from the rendered pixels in light mode, the palette's accent `#2563eb` read 4.27:1 on Browse's pill (`#e9e9ed`) and 4.41:1 on Calendar's (`#ededed`), under the 4.5:1 above, so the tab view is tinted with the palette's `accent_strong` instead (#1442): the accent's 700 step `#1d4ed8` in light, 5.53:1 on Browse's pill and 5.72:1 on Calendar's, and its 300 step `#93c5fd` in dark. Its rule in `packages/sunrise-ui-tokens/src/contrast.ts` measures it on `border`, a darker grey than either pill, where it reads 5.32:1 in light and 8.26:1 in dark. Only the bar takes the darker blue: `apps/apple/iOS/VaultTabs.swift` puts the accent back on each tab's content, so links and controls keep the accent, which clears 4.5:1 on every surface the app draws itself (5.17:1 on white and 4.99:1 on `bg`). The suite accepts no contrast issue for the title.

On an iPad the suite also accepts one contrast finding on Browse, on its Routines row (#1545). The auditor fails that row in every run on iOS 26.0, naming it in some runs and no element in others. Measured from the rendered pixels in light mode, the row's title is `#000000` on `#ffffff` (21:1) and its symbol `#2563eb` on `#ffffff` (5.17:1), the colours of the rows around it, which pass. The finding stays when the symbol is drawn in black, follows the row when it moves, and goes when the row does, so it is a misreading and no colour changed. Once that one is spent, another contrast finding on Browse fails the test unless one of the contrast exceptions listed above covers it.

That allowance has a limit: a finding with no element cannot be tied to the row, and nothing checks that the misreading happened. If a later iOS or Xcode stops misreading the row, one real contrast defect on an iPad's Browse that the auditor reports with no element would pass unseen. The suite does not fail when the allowance goes unused, because the auditor's reports vary between runs. Remove the allowance once an iOS or Xcode version no longer reports the row.

That bar has three heights on an iPad, one for each range of text sizes, and UIKit can hang the app when the height changes while it is shown (#1585). `-[_UIFloatingTabBar layoutSubviews]` compares the middle of the selected tab with the middle of the bar, and when they differ it marks the bar for layout again, from inside layout. The tab moves in a later pass, or, in 4 of 60 runs of the Browse audit, never. The auditor changes the text size, and so can a person in Settings. So `apps/apple/iOS/TabContent.swift` keeps the whole tab bar controller at the text size it appeared with, the bar and the sidebar it expands into, while each tab's content follows the user's. A bar shown at a larger text size is still the larger one, and a size changed while the app runs reaches the bar and the sidebar at the next launch.

`apps/apple/SunriseUITests/AccessibilityAuditUITests.swift` runs XCUITest's `performAccessibilityAudit()` over every issue type on ten macOS screens: Onboarding, Pairing, Today, Inbox, Search, Calendar, Focus, a stream, the task editor and Settings, over the calendar again with a block on it, and over Upcoming's three grids (week, two weeks and month) with a block and a task due tomorrow drawn in them. A screen fails once and lists all of its issues. The same file asserts names VoiceOver reads: a task row is one element named by its title, the toolbar's icon buttons and the fixed sidebar rows have a name, and a calendar block reads its title, time range and stream. It runs under `mise run macos-uitest`, and every test in it runs twice, once in dark and once in light: `AccessibilityAuditLightUITests` inherits each test and forces light. The appearance is forced by launch arguments in the app's argument domain (`-AppleInterfaceStyle Dark` and `-NSRequiresAquaSystemAppearance YES`; `-AppleInterfaceStyle Light` is ignored on a Mac set to dark, and `-AppleInterfaceStyle Dark` on one set to light, so the dark tests need a Mac set to dark, #1547), and each audit first checks from the window's pixels that it is drawn in the appearance asked for. Its first runs (#1353), in dark mode, found these, and these fixes cleared them:

- **Contrast.** Settings' captions use the palette's muted colour, as iOS's secondary text does, and the sync badge's colour is the palette's (`success`, `accent`, `muted`, `warning`) rather than the system green, orange and grey. No token changed.
- **Names.** The pairing sheet's email field and Search's field are named; a field with a prompt read only its prompt. The pin and repeat glyphs on a calendar block are hidden, since the block's value says fixed or flexible and whether it repeats.
- **A calendar block's frame.** The day column is named before its drag-to-create and drop target are attached (`DayColumnName`). Named after them, macOS folded their node into the column's first element, and a block an hour long reported the whole 1,056-point column as its frame.

Its first light run found six contrast issues, all secondary text in the system's `.secondary` colour, which passes on dark surfaces and falls under 4.5:1 on light ones. Each now uses the palette's muted colour: the first-run keyboard coachmark, the pairing sheet's explanation of the account hash, the attachment cache's usage in Settings (a form row's value, which macOS draws in the secondary colour unless told otherwise), and the task editor's empty estimate and Places footer. The routine editor's empty estimate and the task editor's place-limit line were the same pattern and changed with them. No token changed.

The task inspector's secondary text is darker than muted in light since #1547. macOS draws a form's rows there on `#ececec`, where muted reads 4.29:1; the inspector mixes it a quarter of the way to the text colour, about 6:1. The routine editor's form, which shares sections with it, uses the same colour, and so do the calendar's task tray and the inspector with no task in it, which iPadOS 27 draws on `#e6e9ed`, where muted reads 4.16:1 (#1625). No token changed. The task editor's audit passed on a 1024x768 display and failed on a 1920x1080 one, in light and dark, for one finding outside the inspector: a selected task row's second line, muted on the selection's blue. On the accent colour the whole row is now white, or black where white reads under 4.5:1: on orange, yellow and green, and on pink and graphite in light. On a grey selection, in a window that is not in front or without the keyboard, the palette's colour goes about a third of the way to the text colour (#1620). `RowContrastTests` measures the rendered pixels, in light and dark, on each of the eight accents and on the grey. The audit itself, `testTheTaskEditorPassesTheAudit`, was not run again on a 1920x1080 display.

Upcoming's grids were first audited on the Mac in #1429, after #1421 shipped them. A block in a two-week or month day cell drew its time beside its title, so in a cell as narrow as a month's the time broke a character at a time and the title was cut to its first letters. The time now has a line of its own under the title, shrinking to three quarters before it truncates, and the time and the block's glyph are in the label colour, as the title is: muted on the block's accent fill they read under 4.5:1 (the glyph 4.17:1). A task in a day cell had the same fault, its Due, Target or time beside its title squeezing a time-blocked task's title to a letter a line, and its mark now goes under the title too. Each grid is named Upcoming, with its span as its value. No token changed.

The suite accepts these, each expected behaviour or a measurement artefact rather than a defect, each limited to the elements it names in `acceptsIssue(_:)` with the reason beside it:

- the system's own parts: the Touch Bar, the title bar's full-screen button, and AppKit's field editor, which is reported with no element while a field has the keyboard;
- the unnamed groups AppKit and SwiftUI put between a window, a sheet or the split view and its content, a `List` section header's host group, and the unnamed element between a scroll view and what it scrolls; a label on the SwiftUI view makes a new group rather than naming these;
- for contrast, anything behind an open sheet, which macOS dims and makes inert (WCAG 2.1 §1.4.3 exempts inactive components), and any text the window clips, which the auditor measures against whatever is behind the window; sidebar row text, the sync badge's glyph, Focus's figures, Settings' captions, three of the task inspector's captions where they wrap (`taskEditor.neverStale.caption`, `taskEditor.blockers.footer`, `constraints.footer`, which the auditor fails even in the text colour) and, in light mode, the hour labels (`calendar.hour.*`, of which the auditor fails whichever sits at an edge of the grid) and Upcoming's "All day" label, and an Upcoming block, each measured from the rendered pixels, where the auditor passes other text drawn the same way (a block's text reads 7.2:1 or better on its fill in dark and 11.4:1 in light, and the auditor's verdict on it changes with the window's width);
- for the missing press action, SwiftUI's `Menu` and `Picker(.menu)`, which macOS builds as pop-up and menu buttons and the auditor flags as it flags Apple's own.

A calendar block (`apps/apple/Sunrise/Views/BlockChip.swift`) is one element whose label is its title, its time range in the grid's zone and its stream, and whose value says whether it is fixed or flexible and whether it repeats. Every planning key is an accessibility action on it, on the Mac and on iOS: Move earlier, Move later, End earlier, End later, Move to the day before, Move to the day after, Apply plan and Discard plan. An action is the key's own press, so it previews through `plan_preview` with ghosts and a spoken summary exactly as the key and the drag do, and nothing is written until Apply plan. XCUITest cannot read an element's custom actions, so `apps/apple/SunriseTests/BlockChipAccessibilityTests.swift` pins that every planning key has a named action, and the label's parts.

Reduce Motion is honoured wherever the app animates: every animation goes through `Motion` in `apps/apple/Sunrise/Design/Tokens.swift`, which returns no animation when `accessibilityReduceMotion` is on. The calendar grid does not animate.

What it does not cover yet:

- **The macOS audit is not a pull-request gate.** Nor is the iOS one: CI runs `mise run ios-app` after a merge, not on a pull request. The macOS UI test target is compiled on every `mise run macos-app` but skipped there. It runs under `mise run macos-uitest`, which needs developer mode and the one-time automation grant for Xcode Helper.
- **The iOS audit covers five screens.** On an iPad Upcoming's grids and the calendar's task tray are two more. It does not reach Search, a stream, the task editor, Settings or the pairing sheet, and only Today, and on an iPad the palette and the `?` sheet, are audited at `accessibility5`. It runs in light mode only.
- **A task row's label and actions.** Only the completion button's name is asserted. A task row is not one accessibility element and has no custom actions: Complete, Defer, Schedule and Move live only in the context menu, the swipe actions and the list's keys (`apps/apple/Sunrise/Views/TaskListView.swift`). Building them is a change to the row, not to this test, and goes to #1352 with the assertion that reads them.
- **Not yet asserted:** Dynamic Type at `accessibility5` beyond iOS's Today and the iPad's palette and `?` sheet, Reduce Motion and the keyboard-only walk. These are checked by hand with the [checklist template](../../qa/a11y-checklist-template.md) until tests exist for them. A calendar block's height is its duration, so at the largest sizes its title is cut to the lines that fit; VoiceOver reads its full label, and the block editor shows the title whole.

## Reduced-functionality fallbacks

| Feature | Fallback |
|---|---|
| Drag-and-drop | Keyboard equivalent (cut + paste, or "Move to…") |
| Calendar grid | List of blocks per day in tabular form |
| Color-coded streams | Stream name always visible; color is supplemental |
| QR pairing | Numeric / alphanumeric code entry |

## Process

- Every PR touching UI runs the automated a11y checks.
- Every release includes a manual a11y test script run by a designer + engineer.
- A11y bugs are P1 by default; we don't ship a release with a known severe a11y regression.
