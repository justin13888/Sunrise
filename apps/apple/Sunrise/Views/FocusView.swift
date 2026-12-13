import SwiftUI

/// Focus: pick something, run a session on it, log what got in the way, and
/// see what finishing it released.
struct FocusView: View {
    @Bindable var model: FocusModel

    #if os(iOS)
    /// Whether this is a phone-width column. `horizontalSizeClass` is an iOS
    /// environment value and has no macOS declaration at all, so it cannot
    /// simply be read and compared on both.
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    #endif

    var body: some View {
        VStack(spacing: 0) {
            controls
            Divider()
            if let session = model.running, let progress = model.progress {
                RunningSessionView(
                    session: session,
                    progress: progress,
                    title: model.runningTitle,
                    interrupt: { await model.logInterruption($0) },
                    end: { await model.end(completingTask: $0) }
                )
                Divider()
            }
            if let cascade = model.cascade {
                CascadeBanner(cascade: cascade) { model.dismissCascade() }
                Divider()
            }
            planList
            if let stats = model.stats {
                Divider()
                FocusStatsStrip(stats: stats)
            }
        }
        .navigationTitle(L10n.Focus.title)
        .task { await model.refresh() }
        .task { await model.follow() }
        .onDisappear { model.stopTicking() }
    }

    /// The two things you choose before a session: how much you have in you,
    /// and how long you want.
    ///
    /// Side by side on a Mac and an iPad, stacked on an iPhone. The two
    /// pickers ask for up to 200 and 260 points, and on a phone the row they
    /// share is 378 — so the energy picker was allotted about a character's
    /// width and "any" came out as "an" over "y". Neither number is a minimum,
    /// so side by side is not a layout a phone can be made to hold; it is one
    /// to stop asking for.
    ///
    /// A size class rather than `ViewThatFits`, which the calendar toolbar
    /// beside this uses and which does not work here. `ViewThatFits` measures
    /// each candidate's *ideal* width, and a menu picker's ideal width is just
    /// its current selection — "any" and "one pomodoro" — so the wide row
    /// reports that it fits and then draws exactly the way this is trying to
    /// stop. The calendar's row is fixed-width segmented controls, whose ideal
    /// widths really do say whether the row fits.
    private var controls: some View {
        layout
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
    }

    @ViewBuilder
    private var layout: some View {
        #if os(iOS)
        if horizontalSizeClass == .compact {
            VStack(alignment: .leading, spacing: 8) {
                energyPicker
                sessionPicker
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            wideControls
        }
        #else
        wideControls
        #endif
    }

    private var wideControls: some View {
        HStack(spacing: 16) {
            energyPicker.frame(maxWidth: 200)
            sessionPicker.frame(maxWidth: 260)
            Spacer()
        }
    }

    private var energyPicker: some View {
        Picker(L10n.Focus.energy, selection: $model.energy) {
            Text(energyLabel(energy: nil)).tag(nil as Energy?)
            Text(energyLabel(energy: .low)).tag(Energy.low as Energy?)
            Text(energyLabel(energy: .med)).tag(Energy.med as Energy?)
            Text(energyLabel(energy: .high)).tag(Energy.high as Energy?)
        }
    }

    private var sessionPicker: some View {
        Picker(L10n.Focus.session, selection: $model.length) {
            ForEach(SessionLength.offered, id: \.self) { option in
                Text(sessionLengthLabel(length: option)).tag(option)
            }
        }
    }

    @ViewBuilder
    private var planList: some View {
        if let message = model.errorMessage {
            Label(message, systemImage: "exclamationmark.triangle")
                .font(.callout)
                .foregroundStyle(.orange)
                .padding(12)
        }
        if model.plan.isEmpty {
            EmptyStateView(
                title: L10n.Focus.emptyTitle,
                systemImage: "timer",
                description: L10n.Focus.emptyMessage
            )
        } else {
            List(model.plan, id: \.task.id) { row in
                PlanRowView(row: row, streamName: model.names.stream(row.task.streamId)) {
                    await model.start(row)
                }
                .disabled(model.isRunning)
            }
            .listStyle(.inset)
        }
    }
}

/// One planner row: what it is, and why it sits where it does.
struct PlanRowView: View {
    let row: PlanRow
    let streamName: String?
    let start: () async -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                Text(row.task.title)
                HStack(spacing: 8) {
                    if let streamName {
                        Text("#\(streamName)").font(.caption).foregroundStyle(.muted)
                    }
                    // The whole sentence comes from `plan_reason`: leverage,
                    // energy fit and the session that would open, worded once
                    // in the domain so this app and `sunrise-cli` explain the
                    // same ranking the same way.
                    Text(row.reason).font(.caption).foregroundStyle(.muted)
                    if row.priorSessions > 0 {
                        Text(L10n.Focus.priorSessions(count: Int(row.priorSessions)))
                            .font(.caption)
                            .foregroundStyle(.muted)
                            .monospacedDigit()
                    }
                }
            }
            Spacer(minLength: 0)
            Button(L10n.Focus.start) { Task { await start() } }
                .accentProminentButton()
                .disabledUnlessEditable(.focusSession)
                .accessibilityLabel(L10n.Focus.startLabel(title: row.task.title))
        }
        .padding(.vertical, 3)
    }
}

/// The running session: the clock, the interruption buttons, and the two ways
/// to stop.
struct RunningSessionView: View {
    let session: SessionRow
    let progress: SessionProgress
    let title: String?
    let interrupt: (InterruptionReason) async -> Void
    let end: (Bool) async -> Void

    private static let reasons: [InterruptionReason] = [
        .selfInterrupt, .meeting, .blocked, .other
    ]

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(progress.clock)
                    .font(.system(size: 34, weight: .medium, design: .rounded))
                    .monospacedDigit()
                    .foregroundStyle(progress.overran ? .orange : .primary)
                    .accessibilityLabel(L10n.Focus.elapsed(clock: progress.clock))

                VStack(alignment: .leading, spacing: 2) {
                    Text(title ?? L10n.Focus.focusing)
                        .font(.headline)
                    Text(remainingLine)
                        .font(.caption)
                        .foregroundStyle(progress.overran ? AnyShapeStyle(.orange) : AnyShapeStyle(.muted))
                }
                Spacer()
                // Done ends the session and completes its task.
                Button(L10n.Focus.done) { Task { await end(true) } }
                    .accentProminentButton()
                    .disabledUnlessEditable(.focusSession, .task)
                Button(L10n.Focus.stop) { Task { await end(false) } }
                    .disabledUnlessEditable(.focusSession)
            }

            HStack(spacing: 8) {
                Text(L10n.Focus.interruptedBy).font(.caption).foregroundStyle(.muted)
                ForEach(Self.reasons, id: \.self) { reason in
                    Button(interruptionLabel(reason: reason)) {
                        Task { await interrupt(reason) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabledUnlessEditable(.focusSession)
                }
                if !session.interruptions.isEmpty {
                    Text(L10n.Focus.interruptionsLogged(count: session.interruptions.count))
                        .font(.caption)
                        .foregroundStyle(.muted)
                        .monospacedDigit()
                }
            }
        }
        .padding(12)
    }

    /// An open-ended session has no remaining time — not zero. Saying "0:00"
    /// there would read as "you are out of time" for a session that never had
    /// a limit.
    private var remainingLine: String {
        if progress.overran { return L10n.Focus.overPlan }
        guard let clock = progress.remainingClock else { return L10n.Focus.untilDone }
        return L10n.Focus.timeLeft(clock: clock)
    }
}

/// What a completion released. Shown once, dismissible: it is news, not state.
struct CascadeBanner: View {
    let cascade: Cascade
    let dismiss: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "arrow.triangle.branch")
            Text(summary)
            Spacer()
            Button(L10n.Action.dismiss, systemImage: "xmark", action: dismiss)
                .labelStyle(.iconOnly)
                .buttonStyle(.plain)
        }
        .font(.callout)
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(.green.opacity(0.12))
    }

    private var summary: String {
        let released = cascade.released.count
        let blocked = cascade.stillBlocked.count
        let head = L10n.Focus.unblocked(count: released)
        return blocked == 0 ? head : "\(head); \(L10n.Focus.stillWaiting(count: blocked))"
    }
}

/// Totals and calibration. No score, no streak, no quota — the domain is
/// deliberate about that and so is this strip.
struct FocusStatsStrip: View {
    let stats: FocusTotals

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    /// One row, and a column at the accessibility text sizes, where the
    /// figures no longer fit across and a row would cut their labels.
    ///
    /// `AnyLayout` rather than `ViewThatFits`: switching the layout keeps
    /// each figure the same view, where `ViewThatFits` swaps in a second copy,
    /// and the text-size audit reads a figure that is replaced as it grows as
    /// one that only partly follows Dynamic Type.
    var body: some View {
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
            : AnyLayout(HStackLayout(alignment: .top, spacing: 20))
        layout {
            figures
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 12)
        .padding(.top, 8)
        #if os(iOS)
        // Clear of the floating tab bar's shadow, which reaches about 25
        // points above the bar: inside it the labels measured under 4.5:1.
        .padding(.bottom, 24)
        #else
        .padding(.bottom, 8)
        #endif
    }

    @ViewBuilder
    private var figures: some View {
        stat(L10n.Focus.statSessions, "\(stats.workSessions)")
        stat(L10n.Focus.statFocused, shortDuration(secs: stats.totalFocusedMs / 1000))
        stat(L10n.Focus.statInterruptions, "\(stats.interruptions)")
        if let overall = stats.overall {
            stat(L10n.Focus.statEstimates, calibration(overall))
        }
    }

    private func stat(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(value).font(.callout.weight(.medium)).monospacedDigit()
            Text(label).font(.caption).foregroundStyle(.muted)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("focus.stat")
    }

    /// `factor > 1` means work runs long against its estimate — the domain's
    /// reading, stated as it defines it.
    private func calibration(_ row: CalibrationRow) -> String {
        String(format: "%.1f\u{00d7}", row.factor)
    }
}
