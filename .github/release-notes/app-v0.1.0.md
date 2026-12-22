## About this release

The first app release of Sunrise: a notarized macOS app on this page, and an
iOS build in TestFlight for the internal testing group. It is for
dogfooding, so expect rough edges, and keep a copy of anything you cannot
lose (**File → Export Everything…** on a Mac). The Mac app updates itself
from here on (**Sunrise → Check for Updates…**); a prerelease reaches it only
after **Sunrise → Include Beta Updates** is turned on.

### What to try

- **Plan a day.** Capture a few tasks, give some a planned date, a target or
  a due date, and leave some undated. Undated open tasks collect in the
  **Unplanned** section pinned to the top of Today and Upcoming, and the
  sidebar counts them.
- **Upcoming as a calendar.** On a Mac or an iPad, switch Upcoming between
  7, 14 and 30 days: a week time-grid, a two-week grid and a month grid.
  Time-blocked tasks draw as events; other dated tasks sit in the all-day
  strip. An iPhone shows the same days as an agenda.
- **Edit in the inspector.** Click a task to open it beside the list (an
  iPhone pushes it as a page). Changes save as you type; there is no Save
  button. On a Mac, ⌘⌥I toggles the inspector, Return or ⌘↓ moves into it
  and Esc returns to the list.
- **Search while typing.** A short last word matches as a prefix, so "sl"
  finds "sleep".
- **Streams and contexts.** Create and edit a few, and file tasks under them.
- **Settings.** The device is named after the computer or phone; rename it
  there. Check the attachment cache line under Storage.
- **Notifications.** Let wind-down and reminders fire, with Focus on and
  off.
- **Accessibility.** VoiceOver, Full Keyboard Access, larger text, light and
  dark appearance.

Syncing two devices needs a relay (`sunrise-server`, released as `core-v*`);
the app works fully on one device without one.

### How to report a problem

Open an issue at <https://github.com/justin13888/Sunrise/issues/new> with:

- the platform and OS version (for example macOS 26.1, or iPhone, iOS 26.1),
  and the app version and build (**Sunrise → About Sunrise** on a Mac;
  TestFlight lists it on iOS);
- what you did, what you expected and what happened instead, with a
  screenshot or screen recording where it shows the problem;
- for a crash on a Mac, the report Console shows under **Crash Reports**; on
  iOS, send it from TestFlight's crash prompt (**Share Beta Feedback**), which
  also takes screenshots.

Never attach an export, a vault file or a recovery phrase to an issue.

