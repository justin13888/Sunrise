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
| iOS | Accessibility Inspector smoke test on a Release build | release-PR branches | suite must pass |
| Android | Accessibility Scanner on the signed APK | nightly on `main` | suite must pass |
| All platforms | 2-hour manual checklist run by a designer + engineer | every release | results checked in at `qa/a11y-<release>.md`, copied from [`qa/a11y-checklist-template.md`](../../qa/a11y-checklist-template.md) |

### The Apple audit

`apps/apple/SunriseUITests/AccessibilityAuditUITests.swift` runs XCUITest's `performAccessibilityAudit()` over every issue type on ten macOS screens: Onboarding, Pairing, Today, Inbox, Search, Calendar, Focus, a stream, the task editor and Settings. A screen fails once and lists all of its issues. The same file asserts names VoiceOver reads: a task row's completion button names its task, and the toolbar's icon buttons and the fixed sidebar rows have a name.

What it does not cover yet:

- **It is not a pull-request gate.** The macOS UI test target is compiled on every `mise run macos-app` but skipped there. It runs under `mise run macos-uitest`, which needs developer mode and the one-time automation grant for Xcode Helper.
- **No iOS twin.** `mise run ios-app` runs the iOS UI tests on every build, so an audit there waits until the fixes it would demand have landed.
- **Not yet asserted:** a calendar block's label and its move and resize actions, Dynamic Type at `accessibility5`, Reduce Motion and the keyboard-only walk. These are checked by hand with the [checklist template](../../qa/a11y-checklist-template.md) until tests exist for them.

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
