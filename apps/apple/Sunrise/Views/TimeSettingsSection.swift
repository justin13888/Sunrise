import SwiftUI

/// Settings → Time and calendar: the time preferences every screen follows
/// (`docs/02-domain/preferences.md`), each written as it is chosen.
///
/// What a value means, and whether it is allowed, is the core's; this names
/// the choices and shows its refusal.
struct TimeSettingsSection: View {
    let model: TimePreferences
    /// The scheduler, for the zone-change switch: the one the notification
    /// list above also shows. Without it the switch is left out.
    let reminders: ReminderScheduler?

    var body: some View {
        Section(L10n.Time.title) {
            Picker(
                L10n.Time.weekStart,
                selection: choice(model.settings.weekStart) { await model.setWeekStart($0) }
            ) {
                ForEach(DayScheduleModel.weekdays, id: \.self) { Text($0.name).tag($0) }
            }
            .accessibilityIdentifier("time.week-start")

            ChoiceRow(
                title: L10n.Time.homeZone,
                value: model.settings.homeZone.map(ZoneName.city) ?? L10n.Time.homeZoneNone,
                identifier: "time.home-zone",
                selection: model.settings.homeZone,
                sections: { Self.zones },
                save: { await model.setHomeZone($0) }
            )
            caption(L10n.Time.homeZoneCaption)

            if let reminders, let policy = reminders.catalogPolicy {
                Toggle(L10n.Time.zoneChange, isOn: Binding(
                    get: { NotificationCatalog.isOn(.timezoneChanged, in: policy) },
                    set: { on in Task { await reminders.setKind(.timezoneChanged, enabled: on) } }
                ))
                .accessibilityIdentifier("time.zone-change")
            }

            Picker(
                L10n.Time.staleAfter,
                selection: choice(model.settings.staleAfterDays) { await model.setStaleAfterDays($0) }
            ) {
                ForEach(TimePreferences.staleChoices(including: model.settings.staleAfterDays), id: \.self) {
                    Text($0 == 0 ? L10n.Time.staleNever : L10n.Time.staleDays(days: Int($0))).tag($0)
                }
            }
            .accessibilityIdentifier("time.stale-after")
            caption(L10n.Time.staleCaption)

            ChoiceRow(
                title: L10n.Time.contentLanguage,
                value: model.settings.contentLanguage.map(Self.languageName) ?? L10n.Time.contentLanguageNone,
                identifier: "time.content-language",
                selection: model.settings.contentLanguage,
                sections: { Self.languages },
                save: { await model.setContentLanguage($0) }
            )
            caption(L10n.Time.contentLanguageCaption)

            if let error = model.errorMessage {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("time.error")
            }
        }
    }

    private func choice<Value: Hashable & Sendable>(
        _ value: Value,
        save: @escaping @MainActor (Value) async -> Void
    ) -> Binding<Value> {
        Binding(get: { value }, set: { new in Task { await save(new) } })
    }

    private func caption(_ text: String) -> some View {
        Text(text).font(.caption).foregroundStyle(.muted)
    }

    /// No home zone and the device's own first, then every zone by its city.
    private static var zones: [ChoiceList.Group] {
        func choice(_ id: String) -> ChoiceList.Choice {
            ChoiceList.Choice(value: id, title: ZoneName.city(id), detail: ZoneName.full(id))
        }
        let all = TimeZone.knownTimeZoneIdentifiers.map(choice)
            .sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
        return [
            ChoiceList.Group(title: nil, choices: [
                ChoiceList.Choice(value: nil, title: L10n.Time.homeZoneNone, detail: nil),
                choice(TimeZone.current.identifier)
            ]),
            ChoiceList.Group(title: L10n.Time.homeZoneAll, choices: all)
        ]
    }

    /// Not chosen and the user's own languages first, then every other.
    private static var languages: [ChoiceList.Group] {
        func choice(_ code: String) -> ChoiceList.Choice {
            ChoiceList.Choice(value: code, title: languageName(code), detail: nil)
        }
        let preferred = Locale.preferredLanguages.reduce(into: [String]()) { codes, tag in
            guard let code = Locale(identifier: tag).language.languageCode?.identifier,
                  !codes.contains(code) else { return }
            codes.append(code)
        }
        let known = Set(Locale.availableIdentifiers.compactMap {
            Locale(identifier: $0).language.languageCode?.identifier
        })
        return [
            ChoiceList.Group(
                title: nil,
                choices: [ChoiceList.Choice(value: nil, title: L10n.Time.contentLanguageNone, detail: nil)]
                    + preferred.map(choice)
            ),
            ChoiceList.Group(
                title: L10n.Time.contentLanguageAll,
                choices: known.subtracting(preferred).map(choice)
                    .sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
            )
        ]
    }

    private static func languageName(_ tag: String) -> String {
        Locale.current.localizedString(forIdentifier: tag)?.localizedCapitalized ?? tag
    }
}

/// A setting with too many values for a menu: the current one on a row, and
/// the rest in a list with a search field. Pushed on iOS, a sheet on the Mac,
/// whose settings are a sheet with no stack to push on.
struct ChoiceRow: View {
    let title: String
    let value: String
    let identifier: String
    let selection: String?
    let sections: () -> [ChoiceList.Group]
    let save: (String?) async -> Void

    #if os(macOS)
    @State private var choosing = false
    #endif

    var body: some View {
        #if os(macOS)
        LabeledContent(title) {
            Button(value) { choosing = true }
                .accessibilityLabel(Text(verbatim: "\(title), \(value)"))
                .accessibilityIdentifier(identifier)
        }
        .sheet(isPresented: $choosing) {
            VStack(spacing: 0) {
                list
                HStack {
                    Spacer()
                    Button(L10n.Action.cancel, role: .cancel) { choosing = false }
                        .keyboardShortcut(.cancelAction)
                }
                .padding()
            }
            .macSheetFrame(width: 380, height: 480)
        }
        #else
        NavigationLink {
            list
        } label: {
            LabeledContent(title, value: value)
        }
        .accessibilityIdentifier(identifier)
        #endif
    }

    private var list: some View {
        ChoiceList(title: title, selection: selection, sections: sections, save: save)
    }
}

/// The list ``ChoiceRow`` opens: search, then one tap to choose and leave.
struct ChoiceList: View {
    struct Choice: Hashable {
        /// What is written; `nil` clears the setting.
        let value: String?
        let title: String
        let detail: String?
    }

    struct Group: Hashable {
        let title: String?
        let choices: [Choice]
    }

    let title: String
    let selection: String?
    /// Builds the choices. Called once, when the list appears: naming and
    /// sorting every zone takes tens of milliseconds, and the row behind
    /// makes this view each time it is drawn.
    let sections: () -> [Group]
    let save: (String?) async -> Void

    /// `nil` until the list appears.
    @State private var groups: [Group]?
    @State private var query = ""
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        #if os(macOS)
        VStack(alignment: .leading, spacing: 12) {
            Text(title).font(.headline)
            TextField(L10n.Tabs.search, text: $query)
                .textFieldStyle(.roundedBorder)
                .accessibilityIdentifier("choice.search")
            list
        }
        .padding([.top, .horizontal])
        #else
        list
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always))
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
        #endif
    }

    private var list: some View {
        List {
            ForEach(groups ?? [], id: \.self) { group in
                let shown = group.choices.filter(matches)
                if !shown.isEmpty {
                    Section(group.title ?? "") {
                        ForEach(shown, id: \.self) { row($0) }
                    }
                }
            }
        }
        .overlay {
            if let groups, !groups.contains(where: { $0.choices.contains(where: matches) }) {
                ContentUnavailableView.search(text: query)
            }
        }
        .onAppear { if groups == nil { groups = sections() } }
    }

    private func matches(_ choice: Choice) -> Bool {
        query.trimmed.isEmpty
            || choice.title.localizedStandardContains(query.trimmed)
            || choice.detail?.localizedStandardContains(query.trimmed) == true
    }

    private func row(_ choice: Choice) -> some View {
        Button {
            Task {
                await save(choice.value)
                dismiss()
            }
        } label: {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(choice.title)
                    if let detail = choice.detail {
                        Text(detail).font(.caption).foregroundStyle(.muted)
                    }
                }
                Spacer()
                if choice.value == selection {
                    Image(systemName: "checkmark").foregroundStyle(ThemedColor.accentStrong)
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(choice.value == selection ? .isSelected : [])
        .accessibilityIdentifier("choice.\(choice.value ?? "none")")
    }
}
