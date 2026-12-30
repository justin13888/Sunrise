# Sunrise for Apple platforms

The native SwiftUI apps for macOS and iOS/iPadOS, built on the Rust core through the UniFFI seam
([`sunrise-core-bindings`](../../crates/sunrise-core-bindings/README.md)). `Sunrise/` compiles into
both apps. `macOS/` and `iOS/` hold only what does not cross platforms: the menu bar, the global
hotkey and the capture panel on one side, and the tab shell on the other. `Widgets/` and `Share/` are
the widget and share extensions.

## Prerequisites

Xcode, [XcodeGen](https://github.com/yonaskolb/XcodeGen), SwiftLint at the version `mise.toml`'s
`[tools]` pins (`mise install` fetches it, and `apple-preflight` refuses any other), and the Rust
targets for the iOS slices of the xcframework:

```bash
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
```

## Running

Only the `-run` tasks put an app on screen:

```bash
mise run macos-run            # build the macOS app and open it
mise run ios-run              # build the iOS app and launch it on the simulator
```

Every task builds the Debug configuration, **Sunrise Dev** (`net.justinchung.sunrise.dev`), which has
its own data, Keychain items and App Group and never updates itself. It can run next to the release
app without touching its data. The release app comes from a GitHub release, or from
`SUNRISE_RELEASE_INSTALL=1 mise run macos-install-release` (owner only), which refuses a tree with
uncommitted changes unless `SUNRISE_ALLOW_DIRTY=1` is set, and appends the commit and time of each
install to `~/Library/Logs/Sunrise/installs.log`.

`macos-run`, `ios-run` and `macos-install-release` number the build by commit count and record the
commit in the bundle (`tools/apple-build-stamp.sh`); Settings › About shows both and copies them for a
bug report.

`SUNRISE_PSEUDO=accented` or `=rtl` before either shows the
[pseudo-locale](../../docs/10-cross-cutting/i18n.md#pseudo-locale).

`mise run macos-open` generates the Xcode project and opens it. Every Apple task, and what each one
does *not* do, is listed in [`docs/07-clients/mobile-ios.md`](../../docs/07-clients/mobile-ios.md#the-apple-tasks).
The macOS build and UI tests are covered in [`docs/07-clients/desktop.md`](../../docs/07-clients/desktop.md#build).

## Tests on an iPad

`mise run ios-app` runs the unit and UI tests on an iPhone simulator, then a chosen set of the UI
tests on an iPad one (`ipad_sim` in `mise.toml`), from the same build. It runs the second pass even
when the first fails. A failed test in either fails the task, and the output names the device it was
on. The iPad's result bundle is `out/test-results/ipad.xcresult`, beside the iPhone's `ios.xcresult`.

The list is `ipad_tests` in the `ios-app` task:

- the accessibility audits of Calendar, Browse, the calendar's task tray, Upcoming's three grids, and the
  palette and the `?` sheet at the largest text size. An iPad lays the first two out differently, and only an
  iPad has the others;
- nine of `PadCommandUITests`, which an iPhone skips: a key changed in Settings, a planning key on a block,
  a task placed from the tray, Down past the tray's foot, `?` with Place set to `/`, the tray's row after the
  `?` sheet closes, the palette's Return, `?` on the calendar, and ⌘. out of the capture field;
- four of `PadKeyboardUITests`, which an iPhone skips too: a view key right after a capture, ⌘K on Search,
  and `?` and a row's keys after a switch to a list.

The pass gives its simulator the US region and keyboard, as another region's keys can type other characters. They
stay set afterwards, on a laptop's simulator too, which restarts once for them.

It also runs one unit suite, `HeldFocusTests`: tests there attach a hardware keyboard, which changes nothing
on an iPhone. CI has only an iPadOS 26 simulator until it has Xcode 27 (#1458), and there blocks and tray rows take
the keyboard another way than on iPadOS 27 (`HeldFocus`). So run the suite on an iPadOS 27 one too after a change to
that: `mise run ios-app` with Xcode 27 does.

CI runs the two passes in a job each, with a build each: `SUNRISE_IOS_PASS=iphone` or `=ipad` narrows the task to one.
Together they took about 80 of one job's 90 minutes. The iPad's job takes about half an hour, eleven minutes of it
for the build. The task prints what each pass took. To keep that job short these are left out:

- `TimeSettingsUITests`. It passes on an iPad, but takes three and a half minutes there on a laptop,
  and the iPhone's pass runs it.
- The audits of Onboarding, Today and Focus, which pass on an iPad and which the iPhone's pass runs.
- The span chips of Upcoming's grids. The grids' audit presses the same chips.
- The audits of the palette and the `?` sheet at the default text size, of the shortcuts, and of the task
  tray at the largest, for their time.
- The other six of `PadCommandUITests`, for their time. Vim's keys, a drag from the tray and a symbol as a
  planning key are among them.
- The other five of `PadKeyboardUITests`, `PadCoveredRowsUITests` and `PadLongListUITests`, for their time.

No other pass runs the tests an iPhone skips, so run them on an iPad after a change to its keys or to who has
the keyboard (`docs/08-features/keyboard.md`).

The rest of the UI suite drives the phone's tab bar, so it does not run on an iPad at all.

## Before merging

CI runs the Apple jobs on a push to `master`, nightly and on `gh workflow run ci.yml --ref <branch>`,
but **not on a pull request**. That dispatch runs what a push to `master` runs; the nightly-only jobs
need `-f nightly=true`, and no Apple job is among them.

Before merging a change that touches anything the apps are built from,
run `mise run apple-app` on a Mac at the pull request's head. That covers `crates/`, `tools/`, `schemas/`,
any `Cargo.toml`/`Cargo.lock`, a `.rs` file, `rust-toolchain*`, `.cargo/`, `apps/apple/`, `mise.toml`, the
generated `tokens.swift`, `Strings.swift` or `Localizable.xcstrings`, and the CI workflow and actions.
