//! The key that names one occurrence of a series.
//!
//! A calendar rule keys an occurrence by its intended wall-clock start,
//! `YYYY-MM-DDTHH:MM`; a rule that repeats after completion keys it by its
//! place in the series, `#1`, `#2` (ADR-0082 §3). Everything outside this
//! crate treats a key as opaque: the core supplies it, a client hands it back.

use jiff::civil::{Date, DateTime, Time};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// The name of one occurrence within its series.
///
/// Opaque: only the core makes one, from a rule or from what it stored, and
/// a client hands back the one it was given. A key read from outside
/// (`From<String>`) names nothing until a command finds the series has it.
///
/// Keys order as their occurrences do. A place compares as a number, so
/// `#10` comes after `#2`; the text of the two does not.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OccurrenceKey(pub(crate) String);

impl OccurrenceKey {
    /// The key of the occurrence whose intended start is `civil`, at the
    /// minute.
    pub(crate) fn of_civil(civil: DateTime) -> Self {
        let (date, tod) = (civil.date(), civil.time());
        Self(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}",
            date.year(),
            date.month(),
            date.day(),
            tod.hour(),
            tod.minute(),
        ))
    }

    /// The key of the `n`th occurrence of a series that repeats after
    /// completion, from 1.
    #[must_use]
    pub fn of_place(n: u32) -> Self {
        Self(format!("#{n}"))
    }

    /// The key as it is stored and hashed.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The key's text.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }

    /// The intended wall-clock start a calendar key names; `None` for a place
    /// and for text that is no key.
    #[must_use]
    pub fn civil(&self) -> Option<DateTime> {
        let (date, time) = self.0.split_once('T')?;
        let date: Date = date.parse().ok()?;
        let (h, m) = time.split_once(':')?;
        let tod = Time::new(h.parse().ok()?, m.parse().ok()?, 0, 0).ok()?;
        Some(DateTime::from_parts(date, tod)).filter(|c| Self::of_civil(*c) == *self)
    }

    /// The place in the series a `#n` key names; `None` for a calendar key
    /// and for text that is no key.
    #[must_use]
    pub fn place(&self) -> Option<u32> {
        let n: u32 = self.0.strip_prefix('#')?.parse().ok()?;
        (n > 0 && Self::of_place(n) == *self).then_some(n)
    }
}

impl Ord for OccurrenceKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.place()
            .cmp(&other.place())
            .then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialEq<str> for OccurrenceKey {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for OccurrenceKey {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialOrd for OccurrenceKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for OccurrenceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for OccurrenceKey {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for OccurrenceKey {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl From<OccurrenceKey> for String {
    fn from(k: OccurrenceKey) -> Self {
        k.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(s: &str) -> OccurrenceKey {
        s.into()
    }

    #[test]
    fn places_order_as_numbers_and_dates_as_dates() {
        assert!(key("#2") < key("#10"));
        assert!(key("2026-03-02T09:00") < key("2026-03-10T09:00"));
        assert_ne!(key("#2").cmp(&key("2026-03-02T09:00")), Ordering::Equal);
    }

    #[test]
    fn a_key_reads_back_only_in_its_one_spelling() {
        assert_eq!(key("#7").place(), Some(7));
        for no in ["#0", "#07", "#-1", "#", "7", "2026-03-02T09:00"] {
            assert_eq!(key(no).place(), None, "{no}");
        }
        assert!(key("2026-03-02T09:00").civil().is_some());
        for no in ["2026-03-02T9:00", "2026-3-2T09:00", "#7", "tomorrow"] {
            assert_eq!(key(no).civil(), None, "{no}");
        }
    }
}
