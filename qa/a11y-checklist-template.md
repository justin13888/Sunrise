# Accessibility checklist: RELEASE

Copy this file to `qa/a11y-<release>.md`, fill it in during the release's
manual pass, and commit it with the release. The checks are the ones
[`docs/10-cross-cutting/accessibility.md`](../docs/10-cross-cutting/accessibility.md)
requires; that spec is the authority where the two disagree.

- **Release:**
- **Build:** (version and commit)
- **Date:**
- **Testers:** (a designer and an engineer)
- **Devices and OS versions:**

Mark each row `pass`, `fail` or `n/a`. Every `fail` links the issue filed for it,
and an `n/a` says why.

## Automated, before the manual pass

| Check | Command | Result |
|---|---|---|
| macOS XCUITest audit (`performAccessibilityAudit()`) | `mise run macos-uitest` | |
| iOS simulator UI tests | `mise run ios-app` | |
| Web `axe-core` critical paths | the web suite | |

## Screens

Run every column on every screen. The screens are the ones the automated
audit covers, so a manual result and an automated one can be compared.

| Screen | VoiceOver names and order | Keyboard only | Largest text size | Reduce Motion | Without colour |
|---|---|---|---|---|---|
| Onboarding | | | | | |
| Pairing | | | | | |
| Today | | | | | |
| Inbox | | | | | |
| A stream | | | | | |
| Calendar | | | | | |
| Focus | | | | | |
| Search | | | | | |
| Task editor | | | | | |
| Settings | | | | | |

What each column checks:

- **VoiceOver names and order:** every control is announced with a name that
  says what it does, and the reading order matches the visual order. A task row
  reads its title, its state and its actions. A calendar block reads its title,
  time range and stream, and its actions rotor moves it earlier and later,
  ends it earlier and later, moves it a day either way, and applies or
  discards the plan those preview.
- **Keyboard only:** with the pointer untouched, every control is reachable,
  the focus ring is visible on each one, and Tab moves in visual order.
- **Largest text size:** at the largest accessibility size (iOS `accessibility5`,
  or 200% on macOS), no primary label is truncated and no layout breaks.
- **Reduce Motion:** with Reduce Motion on, no transition animates.
- **Without colour:** with Differentiate Without Colour on, or in grayscale,
  every coloured state still has a glyph, label or pattern.

## Flows

| Flow | macOS, keyboard only | iOS, VoiceOver | Result |
|---|---|---|---|
| Capture a task | | | |
| Triage the Inbox | | | |
| Schedule a task on the calendar (the drag fallback) | | | |
| Pair a device | | | |

## Findings

| # | Screen or flow | Platform | Finding | Severity | Issue |
|---|---|---|---|---|---|
| | | | | | |

Accessibility bugs are P1 by default, and a release does not ship with a known
severe regression.
