//! The IANA zone each Windows time zone name stands for.
//!
//! Outlook and Exchange write a `TZID` as Windows names the zone (`W. Europe
//! Standard Time`), which no IANA database holds. The pairs are the Unicode
//! CLDR's `windowsZones.xml`, one per name: its `001` territory, the zone
//! CLDR gives when nothing says which country is meant, under its current
//! IANA name where CLDR keeps an older alias. Two names Windows has retired,
//! and CLDR with it, are kept for the files that still carry them:
//! `Kamchatka Standard Time` and `Mid-Atlantic Standard Time`.

/// The IANA name for a Windows zone name, ignoring ASCII case.
pub(super) fn iana_name(windows: &str) -> Option<&'static str> {
    ZONES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(windows))
        .map(|(_, iana)| *iana)
}

/// Windows name, IANA name, from the west of the date line eastwards.
pub(super) const ZONES: &[(&str, &str)] = &[
    ("Dateline Standard Time", "Etc/GMT+12"),
    ("UTC-11", "Etc/GMT+11"),
    ("Aleutian Standard Time", "America/Adak"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("Marquesas Standard Time", "Pacific/Marquesas"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("UTC-09", "Etc/GMT+9"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("Pacific Standard Time (Mexico)", "America/Tijuana"),
    ("UTC-08", "Etc/GMT+8"),
    ("British Columbia Standard Time", "America/Vancouver"),
    ("Mountain Standard Time", "America/Denver"),
    ("Mountain Standard Time (Mexico)", "America/Mazatlan"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Yukon Standard Time", "America/Whitehorse"),
    ("Alberta Standard Time", "America/Edmonton"),
    ("Central Standard Time", "America/Chicago"),
    ("Manitoba Standard Time", "America/Winnipeg"),
    ("Central Standard Time (Mexico)", "America/Mexico_City"),
    ("Central America Standard Time", "America/Guatemala"),
    ("Canada Central Standard Time", "America/Regina"),
    ("Easter Island Standard Time", "Pacific/Easter"),
    ("Eastern Standard Time", "America/New_York"),
    ("Eastern Standard Time (Mexico)", "America/Cancun"),
    ("US Eastern Standard Time", "America/Indiana/Indianapolis"),
    ("SA Pacific Standard Time", "America/Bogota"),
    ("Cuba Standard Time", "America/Havana"),
    ("Haiti Standard Time", "America/Port-au-Prince"),
    ("Turks And Caicos Standard Time", "America/Grand_Turk"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("SA Western Standard Time", "America/La_Paz"),
    ("Central Brazilian Standard Time", "America/Cuiaba"),
    ("Pacific SA Standard Time", "America/Santiago"),
    ("Paraguay Standard Time", "America/Asuncion"),
    ("Venezuela Standard Time", "America/Caracas"),
    ("Newfoundland Standard Time", "America/St_Johns"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("SA Eastern Standard Time", "America/Cayenne"),
    ("Argentina Standard Time", "America/Argentina/Buenos_Aires"),
    ("Bahia Standard Time", "America/Bahia"),
    ("Magallanes Standard Time", "America/Punta_Arenas"),
    ("Montevideo Standard Time", "America/Montevideo"),
    ("Saint Pierre Standard Time", "America/Miquelon"),
    ("Tocantins Standard Time", "America/Araguaina"),
    ("Greenland Standard Time", "America/Nuuk"),
    ("UTC-02", "Etc/GMT+2"),
    ("Mid-Atlantic Standard Time", "Etc/GMT+2"),
    ("Azores Standard Time", "Atlantic/Azores"),
    ("Cape Verde Standard Time", "Atlantic/Cape_Verde"),
    ("UTC", "Etc/UTC"),
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("Sao Tome Standard Time", "Africa/Sao_Tome"),
    ("Morocco Standard Time", "Africa/Casablanca"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("Romance Standard Time", "Europe/Paris"),
    ("W. Central Africa Standard Time", "Africa/Lagos"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("FLE Standard Time", "Europe/Kyiv"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("Kaliningrad Standard Time", "Europe/Kaliningrad"),
    ("Egypt Standard Time", "Africa/Cairo"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("Libya Standard Time", "Africa/Tripoli"),
    ("Middle East Standard Time", "Asia/Beirut"),
    ("Namibia Standard Time", "Africa/Windhoek"),
    ("South Africa Standard Time", "Africa/Johannesburg"),
    ("South Sudan Standard Time", "Africa/Juba"),
    ("Sudan Standard Time", "Africa/Khartoum"),
    ("West Bank Standard Time", "Asia/Hebron"),
    ("Arab Standard Time", "Asia/Riyadh"),
    ("Arabic Standard Time", "Asia/Baghdad"),
    ("Belarus Standard Time", "Europe/Minsk"),
    ("E. Africa Standard Time", "Africa/Nairobi"),
    ("Jordan Standard Time", "Asia/Amman"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("Syria Standard Time", "Asia/Damascus"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Volgograd Standard Time", "Europe/Volgograd"),
    ("Iran Standard Time", "Asia/Tehran"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("Astrakhan Standard Time", "Europe/Astrakhan"),
    ("Azerbaijan Standard Time", "Asia/Baku"),
    ("Caucasus Standard Time", "Asia/Yerevan"),
    ("Georgian Standard Time", "Asia/Tbilisi"),
    ("Mauritius Standard Time", "Indian/Mauritius"),
    ("Russia Time Zone 3", "Europe/Samara"),
    ("Saratov Standard Time", "Europe/Saratov"),
    ("Afghanistan Standard Time", "Asia/Kabul"),
    ("Ekaterinburg Standard Time", "Asia/Yekaterinburg"),
    ("Pakistan Standard Time", "Asia/Karachi"),
    ("Qyzylorda Standard Time", "Asia/Qyzylorda"),
    ("West Asia Standard Time", "Asia/Tashkent"),
    ("India Standard Time", "Asia/Kolkata"),
    ("Sri Lanka Standard Time", "Asia/Colombo"),
    ("Nepal Standard Time", "Asia/Kathmandu"),
    ("Bangladesh Standard Time", "Asia/Dhaka"),
    ("Central Asia Standard Time", "Asia/Bishkek"),
    ("Omsk Standard Time", "Asia/Omsk"),
    ("Myanmar Standard Time", "Asia/Yangon"),
    ("Altai Standard Time", "Asia/Barnaul"),
    ("N. Central Asia Standard Time", "Asia/Novosibirsk"),
    ("North Asia Standard Time", "Asia/Krasnoyarsk"),
    ("SE Asia Standard Time", "Asia/Bangkok"),
    ("Tomsk Standard Time", "Asia/Tomsk"),
    ("W. Mongolia Standard Time", "Asia/Hovd"),
    ("China Standard Time", "Asia/Shanghai"),
    ("North Asia East Standard Time", "Asia/Irkutsk"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("Taipei Standard Time", "Asia/Taipei"),
    ("Ulaanbaatar Standard Time", "Asia/Ulaanbaatar"),
    ("W. Australia Standard Time", "Australia/Perth"),
    ("Aus Central W. Standard Time", "Australia/Eucla"),
    ("Korea Standard Time", "Asia/Seoul"),
    ("North Korea Standard Time", "Asia/Pyongyang"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("Transbaikal Standard Time", "Asia/Chita"),
    ("Yakutsk Standard Time", "Asia/Yakutsk"),
    ("AUS Central Standard Time", "Australia/Darwin"),
    ("Cen. Australia Standard Time", "Australia/Adelaide"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("E. Australia Standard Time", "Australia/Brisbane"),
    ("Tasmania Standard Time", "Australia/Hobart"),
    ("Vladivostok Standard Time", "Asia/Vladivostok"),
    ("West Pacific Standard Time", "Pacific/Port_Moresby"),
    ("Lord Howe Standard Time", "Australia/Lord_Howe"),
    ("Bougainville Standard Time", "Pacific/Bougainville"),
    ("Central Pacific Standard Time", "Pacific/Guadalcanal"),
    ("Magadan Standard Time", "Asia/Magadan"),
    ("Norfolk Standard Time", "Pacific/Norfolk"),
    ("Russia Time Zone 10", "Asia/Srednekolymsk"),
    ("Sakhalin Standard Time", "Asia/Sakhalin"),
    ("Fiji Standard Time", "Pacific/Fiji"),
    ("Kamchatka Standard Time", "Asia/Kamchatka"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
    ("Russia Time Zone 11", "Asia/Kamchatka"),
    ("UTC+12", "Etc/GMT-12"),
    ("Chatham Islands Standard Time", "Pacific/Chatham"),
    ("Samoa Standard Time", "Pacific/Apia"),
    ("Tonga Standard Time", "Pacific/Tongatapu"),
    ("UTC+13", "Etc/GMT-13"),
    ("Line Islands Standard Time", "Pacific/Kiritimati"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::TimeZone;

    /// A pair naming a zone the bundled database lacks would import as a
    /// zone nothing can resolve, which is worse than UTC.
    #[test]
    fn every_zone_is_known_and_every_name_appears_once() {
        for (i, (name, iana)) in ZONES.iter().enumerate() {
            assert!(TimeZone::get(iana).is_ok(), "{name} -> {iana}");
            assert!(
                ZONES[..i]
                    .iter()
                    .all(|(n, _)| !n.eq_ignore_ascii_case(name)),
                "{name} twice"
            );
        }
    }
}
