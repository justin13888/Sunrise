import SwiftUI

// The menu bar is where `docs/08-features/keyboard.md`'s application-scope
// bindings become visible. Not decoration: the accessibility spec forbids a
// shortcut with no visible affordance, and a menu item is the affordance macOS
// already has — it works with no window open, it is readable by VoiceOver, and
// the system's own Keyboard settings can rebind it.
//
// Every one of these is a `View` rather than a `Button` written inline in the
// scene, so that it has an environment to read `openWindow` from: the menu has
// to work with every window closed, which is exactly when someone reaches for
// ⌘⌥M or ⌘⇧I.

/// What the app menu adds: capture, and the two daily briefs.
///
/// A `View` rather than the buttons written inline, so that it has an
/// environment to read `openWindow` from — the menu has to work with every
/// window closed, which is exactly when someone reaches for ⌘⌥M.
struct AppMenuItems: View {
    let surfaces: AppSurfaces

    @Environment(\.openWindow) private var openWindow

    var body: some View {
        ForEach(KeyMenu.app.actions, id: \.self) { action in
            // The briefs follow capture after a rule: they are the same two
            // destinations a reminder opens into, and a view reachable only
            // from a notification would be a view nobody who declined
            // notifications ever sees.
            if action == .morningSummary { Divider() }
            Button(action.title) { run(action) }
                .keyboardShortcut(for: action, in: surfaces.keyboard.menuKeymap)
        }
    }

    /// Capture needs no window; the two briefs are deep links, which open one.
    /// Asked for as commands, so with no vault open they are dropped, not held.
    private func run(_ action: AppAction) {
        switch action {
        case .morningSummary: show(.morningSummary)
        case .endOfDay: show(.endOfDayPlan)
        default: surfaces.openQuickCapture()
        }
    }

    private func show(_ link: DeepLink) {
        openWindow.showMainWindow(among: surfaces.windows)
        surfaces.request(link)
    }
}

/// One menu item, bound to whatever the keymap says.
///
/// A view rather than a `Button` written out ten times, because every one of
/// them does the same two things: open a window if there is none, and hand the
/// action to it. ⌘1 pressed with the app in the background has to work, and
/// that is the half people forget.
struct CommandMenuItem: View {
    let surfaces: AppSurfaces
    let action: AppAction
    /// Why this item is unavailable, or `nil` when it is available.
    ///
    /// The sentence rather than a `Bool`, because
    /// `docs/10-cross-cutting/accessibility.md` requires every interactive
    /// element to have an accessible name and forbids a state carried by
    /// appearance alone. Dimming is exactly that: a sighted user learns only
    /// "not now" and a VoiceOver user learns nothing at all. The same string
    /// is the tooltip and the accessibility hint, so both audiences get the
    /// reason rather than the symptom.
    let unavailable: String?

    @Environment(\.openWindow) private var openWindow

    init(surfaces: AppSurfaces, action: AppAction, unavailable: String? = nil) {
        self.surfaces = surfaces
        self.action = action
        self.unavailable = unavailable
    }

    var body: some View {
        Button(action.title) {
            openWindow.showMainWindow(among: surfaces.windows)
            surfaces.request(action)
        }
        .keyboardShortcut(for: action, in: surfaces.keyboard.menuKeymap)
        .disabled(unavailable != nil)
        .help(unavailable ?? "")
        .accessibilityHint(unavailable ?? "")
    }
}

/// The File menu's top: capture, and a new stream.
struct NewMenuItems: View {
    let surfaces: AppSurfaces

    var body: some View {
        ForEach(KeyMenu.newItem.actions, id: \.self) { action in
            CommandMenuItem(surfaces: surfaces, action: action)
        }
    }
}

/// File → Import Calendar… / Export Calendar ▸ Today | This Week.
///
/// The window is opened before an import runs, because the import's *report*
/// is the point of the feature and the report is a sheet on the window. A
/// notice list nobody can see is the failure mode this menu exists to avoid.
struct IcalMenuItems: View {
    let surfaces: AppSurfaces

    @Environment(\.openWindow) private var openWindow

    var body: some View {
        ForEach(KeyMenu.importExport.actions, id: \.self) { action in
            Button(action.title) {
                openWindow.showMainWindow(among: surfaces.windows)
                Task { await surfaces.importIcal() }
            }
            .keyboardShortcut(for: action, in: surfaces.keyboard.menuKeymap)
            .disabled(surfaces.ical == nil)
        }

        Menu(L10n.Commands.exportCalendar) {
            ForEach(ExportWindow.menuOrder, id: \.self) { window in
                Button(window.menuTitle) {
                    Task { await surfaces.exportIcal(window) }
                }
            }
        }
        .disabled(surfaces.ical == nil)
    }
}

/// File → Export Everything…, under the calendar's two.
///
/// The window is opened first because the export's progress and its outcome
/// are a sheet on it — the same reason Import Calendar… opens one. Disabled
/// with no vault open, and while an export is already running.
struct ExportEverythingMenuItem: View {
    let surfaces: AppSurfaces
    let exporter: ExportEverythingModel

    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Button(L10n.Commands.exportEverything) {
            openWindow.showMainWindow(among: surfaces.windows)
            Task { await exporter.start(from: surfaces.vault) }
        }
        .disabled(surfaces.vault == nil || exporter.isRunning)
    }
}

/// File → Print… / Export as PDF….
///
/// Both hand the request to the window, which is the only thing that knows
/// what is on screen to print. `docs/07-clients/parity-matrix.md` marks this a
/// macOS SHOULD.
///
/// Greyed out, with the reason attached, on the screens that have no paper
/// shape — Focus, Routines, the two briefs, and Review's Trends and History.
/// A beep is a poor explanation for a command that can never work here: it
/// says something went wrong without saying what, and it says nothing at all
/// to a screen reader. A disabled item is what macOS itself does with a
/// command that does not apply, and the window keeps
/// ``AppSurfaces/printRefusal`` up to date so it applies to the screen showing
/// now rather than to the app in general.
///
/// A screen that *can* print but happens to be empty stays enabled and beeps.
/// That is a different condition — nothing in the Inbox today, rather than no
/// such thing as printing the Inbox — and a menu item that flickered as tasks
/// came and went would explain less, not more.
struct PrintMenuItems: View {
    let surfaces: AppSurfaces

    var body: some View {
        ForEach(KeyMenu.printing.actions, id: \.self) { action in
            CommandMenuItem(surfaces: surfaces, action: action, unavailable: surfaces.printRefusal)
        }
    }
}

/// The View menu's additions: the screens, both searches, the palette, and the
/// task inspector.
struct GoMenuItems: View {
    let surfaces: AppSurfaces

    var body: some View {
        ForEach(KeyMenu.go.actions, id: \.self) { action in
            // A rule before each group: the screens, the searches, the palette,
            // the inspector.
            if [.today, .searchInView, .commandPalette, .toggleInspector].contains(action) {
                Divider()
            }
            CommandMenuItem(
                surfaces: surfaces, action: action,
                unavailable: action.needsTimeAway && !surfaces.isAway ? L10n.TimeAway.noneRunning : nil
            )
        }
    }
}

/// Help → Keyboard Shortcuts, and Export Diagnostics….
struct HelpMenuItems: View {
    let surfaces: AppSurfaces

    var body: some View {
        Divider()
        ForEach(KeyMenu.help.actions, id: \.self) { action in
            CommandMenuItem(surfaces: surfaces, action: action)
        }
        Divider()
        ExportDiagnosticsMenuItem(surfaces: surfaces)
    }
}
