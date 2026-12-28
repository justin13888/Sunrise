import SwiftUI

/// When and where a task may be done: the "When" and "Places" sections of the
/// task editor and of the routine editor, over one ``ConstraintsModel``.
///
/// A rule is a line that says what it means, opening to its controls, and a
/// new one opens at once. Both sections say "Required" or "Preferred" with the
/// same picker, because that is one idea: whether planning elsewhere is
/// refused or only ranked lower.
struct ConstraintSections: View {
    @Binding var model: ConstraintsModel
    /// The live places; a ref the task holds that is not here shows as a
    /// deleted place.
    let catalogue: [PlaceItem]

    /// Which rules show their controls.
    @State private var opened: Set<UInt32>

    init(model: Binding<ConstraintsModel>, catalogue: [PlaceItem], opened: Set<UInt32> = []) {
        _model = model
        self.catalogue = catalogue
        _opened = State(initialValue: opened)
    }

    var body: some View {
        rulesSection
        placesSection
    }

    private var rulesSection: some View {
        Section {
            ForEach(model.rules(catalogue: catalogue)) { row in
                FoldingGroup(isExpanded: isOpen(row.index)) {
                    RuleControls(row: row) { model.setRule(at: row.index, to: $0) } remove: {
                        // Every later rule moves up one, so what is open is
                        // not what was opened.
                        opened = []
                        model.removeRule(at: row.index)
                    }
                } label: {
                    RuleLabel(row: row)
                }
                .accessibilityIdentifier("constraints.rule.\(row.index)")
            }
            Menu {
                Button(L10n.Constraints.timeOfDay, systemImage: "clock") { add(.timeOfDay) }
                Button(L10n.Constraints.weekdays, systemImage: "calendar") { add(.weekdays) }
                Button(L10n.Constraints.dates, systemImage: "calendar.badge.clock") { add(.dates) }
            } label: {
                AddRowLabel(title: L10n.Constraints.add)
            }
            .disabled(!model.canAddRule)
            .accessibilityIdentifier("constraints.add")
            if !model.canAddRule {
                Text(L10n.Constraints.limit(count: String(ConstraintsModel.maxConstraints)))
                    .font(.callout)
                    .foregroundStyle(.formMuted)
            }
        } header: {
            Text(L10n.Constraints.section)
        } footer: {
            Text(L10n.Constraints.footer)
                .foregroundStyle(.formMuted)
                .accessibilityIdentifier("constraints.footer")
        }
    }

    private func add(_ kind: RuleKind) {
        model.addRule(kind)
        if let added = model.rules(catalogue: catalogue).last { opened.insert(added.index) }
    }

    private func isOpen(_ index: UInt32) -> Binding<Bool> {
        Binding(
            get: { opened.contains(index) },
            set: { if $0 { opened.insert(index) } else { opened.remove(index) } }
        )
    }

    /// The places the task requires, any one of which satisfies it, and how
    /// strongly (`docs/02-domain/places.md` §Requirement).
    private var placesSection: some View {
        Section {
            let rows = model.rows(catalogue: catalogue)
            if model.hasOwnedPlaces {
                SeverityPicker(selection: $model.severity, choices: model.severityChoices)
                if model.isHardElsewhere {
                    Label(L10n.TaskEditor.placeHardElsewhere, systemImage: "info.circle")
                        .font(.callout)
                        .foregroundStyle(.formMuted)
                        .accessibilityIdentifier("taskEditor.place.hardElsewhere")
                }
            }
            ForEach(rows) { row in
                HStack {
                    Label(
                        row.name ?? L10n.TaskEditor.placeDeleted,
                        systemImage: row.deleted ? "mappin.slash" : "mappin.and.ellipse"
                    )
                    .foregroundStyle(row.deleted ? AnyShapeStyle(.formMuted) : AnyShapeStyle(.primary))
                    Spacer()
                    Button(
                        L10n.TaskEditor.placeRemove(place: row.name ?? L10n.TaskEditor.placeDeleted),
                        systemImage: "minus.circle"
                    ) {
                        // A constraint that named only this place goes with
                        // it, and the rules after it move up.
                        opened = []
                        model.remove(row.place)
                    }
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderless)
                    .modifier(MinimumTouchTarget())
                }
                .accessibilityIdentifier("taskEditor.place.\(row.place)")
            }
            addPlaceMenu
            if let limit = model.addLimit {
                Text(Self.message(limit))
                    .font(.callout)
                    .foregroundStyle(.formMuted)
            }
        } header: {
            Text(L10n.TaskEditor.placesSection)
        } footer: {
            Text(L10n.TaskEditor.placesFooter)
                .foregroundStyle(.formMuted)
        }
    }

    private var addPlaceMenu: some View {
        let addable = model.addable(catalogue: catalogue)
        return Menu {
            if addable.isEmpty {
                Text(L10n.TaskEditor.placeAddNone)
            }
            ForEach(addable, id: \.id) { place in
                Button(place.name) { model.add(place.id) }
            }
        } label: {
            AddRowLabel(title: L10n.TaskEditor.placeAdd)
        }
        .disabled(!model.canAdd)
        .accessibilityIdentifier("taskEditor.place.add")
    }

    /// What the line under the disabled add menu says: the limit that is
    /// actually reached, the owned requirement's places or the task's rules.
    private static func message(_ limit: PlaceAddLimit) -> String {
        switch limit {
        case .places:
            L10n.TaskEditor.placeAddLimit(count: String(ConstraintsModel.maxPlacesPerConstraint))
        case .constraints:
            L10n.TaskEditor.placeAddConstraintLimit(count: String(ConstraintsModel.maxConstraints))
        }
    }
}

extension ShapeStyle where Self == ThemedColor {
    /// Secondary text in the inspector's form. A Mac draws a form's rows on
    /// a grey fill, #ececec in light, where ``muted`` reads 4.29:1; this is
    /// muted a quarter of the way to the text colour, and holds AA there.
    static var formMuted: ThemedColor {
        let light = SunrisePalette.resolved(for: .light)
        return ThemedColor(
            light: light.muted.mix(with: light.fg, by: 0.25),
            dark: SunrisePalette.resolved(for: .dark).muted
        )
    }
}

/// The label of a menu that adds a row. A menu in a form answers only on its
/// label, so on iOS, where a row is pressed anywhere, the label is the row.
private struct AddRowLabel: View {
    let title: String

    var body: some View {
        Label(title, systemImage: "plus")
        #if !os(macOS)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(.rect)
        #endif
    }
}

/// A rule in one line: what it says, how strongly, and what is wrong with it.
private struct RuleLabel: View {
    let row: SchedulingRuleRow

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(row.phrase)
            if let problem = row.problem {
                Label(Self.message(problem), systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundStyle(.orange)
            } else {
                Text(row.rule.severity.label)
                    .font(.caption)
                    .foregroundStyle(.formMuted)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private static func message(_ problem: RuleProblem) -> String {
        switch problem {
        case .empty: L10n.Constraints.problemEmpty
        case .sameTimes: L10n.Constraints.problemSameTimes
        case .datesReversed: L10n.Constraints.problemDatesReversed
        case .invalid: L10n.Constraints.problemInvalid
        case .outsidePlan: L10n.Constraints.problemOutsidePlan
        }
    }
}

/// A rule's controls: only those for what it limits, then how strongly.
private struct RuleControls: View {
    let row: SchedulingRuleRow
    let set: (Constraint) -> Void
    let remove: () -> Void

    var body: some View {
        if let window = row.rule.timeOfDay { times(window) }
        if !row.rule.daysOfWeek.isEmpty || row.problem == .empty { days }
        if let range = row.rule.dateRange { dates(range) }
        SeverityPicker(selection: edited(\.severity), choices: severities)
        Button(L10n.Constraints.remove, role: .destructive, action: remove)
            .accessibilityIdentifier("constraints.remove")
    }

    @ViewBuilder
    private func times(_ window: TimeWindow) -> some View {
        clock(L10n.Constraints.from, window.start) { $0.timeOfDay?.start = $1 }
        clock(L10n.Constraints.to, window.end) { $0.timeOfDay?.end = $1 }
    }

    private func clock(
        _ label: String,
        _ time: CivilTime,
        write: @escaping (inout Constraint, CivilTime) -> Void
    ) -> some View {
        LabeledContent(label) {
            ClockPicker(label: label, minutes: DayScheduleModel.minutes(time)) { minutes in
                var rule = row.rule
                write(&rule, DayScheduleModel.civilTime(minutes))
                set(rule)
            }
            .labelsHidden()
        }
    }

    /// Seven toggles sharing the row's width, so it fits any screen.
    private var days: some View {
        HStack(spacing: 4) {
            ForEach(DayScheduleModel.weekdays, id: \.self) { day in
                let isOn = row.rule.daysOfWeek.contains(day)
                Button {
                    set(schedulingRuleToggleDay(rule: row.rule, day: day))
                } label: {
                    Text(Self.symbol(day))
                        .font(.callout.weight(isOn ? .semibold : .regular))
                        .frame(maxWidth: .infinity, minHeight: 32)
                        .background(
                            isOn ? AnyShapeStyle(.tint.opacity(0.2)) : AnyShapeStyle(.quaternary),
                            in: .capsule
                        )
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(day.name)
                .accessibilityAddTraits(isOn ? [.isSelected] : [])
            }
        }
    }

    /// The day's shortest name in the user's language.
    private static func symbol(_ day: Weekday) -> String {
        Calendar.current.veryShortStandaloneWeekdaySymbols[day.calendarWeekday - 1]
    }

    @ViewBuilder
    private func dates(_ range: DateWindow) -> some View {
        DatePicker(
            L10n.Constraints.firstDay,
            selection: day(range.start) { $0.dateRange?.start = $1 },
            displayedComponents: [.date]
        )
        Toggle(L10n.Constraints.hasLastDay, isOn: Binding(
            get: { range.end != nil },
            set: { on in
                var rule = row.rule
                rule.dateRange?.end = on ? range.start : nil
                set(rule)
            }
        ))
        if let end = range.end {
            DatePicker(
                L10n.Constraints.lastDay,
                selection: day(end) { $0.dateRange?.end = $1 },
                displayedComponents: [.date]
            )
        }
    }

    private func day(
        _ civil: CivilDate,
        write: @escaping (inout Constraint, CivilDate) -> Void
    ) -> Binding<Date> {
        Binding(get: { ConstraintsModel.date(civil) }, set: { date in
            var rule = row.rule
            write(&rule, ConstraintsModel.civilDate(date))
            set(rule)
        })
    }

    private func edited<Value>(_ path: WritableKeyPath<Constraint, Value>) -> Binding<Value> {
        Binding(get: { row.rule[keyPath: path] }, set: { value in
            var rule = row.rule
            rule[keyPath: path] = value
            set(rule)
        })
    }

    /// Required, Preferred, and a severity a newer client wrote, offered as
    /// itself so leaving it alone keeps it.
    private var severities: [ConstraintSeverity] {
        if case .unknown = row.rule.severity { [.hard, .soft, row.rule.severity] } else { [.hard, .soft] }
    }
}

/// How strongly a rule or a place is meant: Required or Preferred.
private struct SeverityPicker: View {
    @Binding var selection: ConstraintSeverity
    let choices: [ConstraintSeverity]

    var body: some View {
        Picker(L10n.TaskEditor.placeSeverity, selection: $selection) {
            ForEach(choices, id: \.self) { Text($0.label).tag($0) }
        }
    }
}
