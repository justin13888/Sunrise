//! A routine's series: the rule's expansion ([`super::expand`]) applied to one
//! [`Routine`], with its anchor read in civil space, the zone its occurrences
//! resolve in, its end, its pause and its skips; and the intended key of a
//! materialized occurrence.
//!
//! Apart from the expansion because it changes with what a routine holds
//! (#506 made its times `SunriseTime`s), and the expansion with what a rule
//! means.

use super::{
    civil_frame_rule, expand, occurrence_task_id, within_bound, ExpandError, Occurrence,
    OccurrenceKey,
};
use crate::routine::{end_of_series, Routine};
use crate::time::SunriseTime;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use sunrise_id::EntityRef;

impl Routine {
    /// This routine as its series reads it: normalized, with the end and the
    /// `UNTIL` it means ([`end_of_series`]). Two devices can together leave an
    /// end at a time on a routine that is all day, so what is stored is not
    /// changed here.
    fn as_read(&self) -> Self {
        let mut r = self.clone().normalized();
        if r.is_all_day() {
            let whole = |t| end_of_series(&r.starts_at, t, &r.timezone);
            r.ends_at = r.ends_at.take().map(whole);
            r.rrule.until = r.rrule.until.take().map(whole);
        }
        r
    }

    /// Every occurrence of this routine's rule within `window`, resolved for
    /// a reader in `reader`, before the end, pause and skip filters of
    /// [`Routine::occurrences_in`]: the series as the rule and the anchor
    /// define it. The routine's legacy instants are read as
    /// [`Routine::normalize_legacy_times`] reads them.
    ///
    /// # Errors
    ///
    /// [`ExpandError::WindowTooLarge`] from [`expand`].
    pub fn series_in(
        &self,
        window: (Timestamp, Timestamp),
        reader: &TimeZone,
    ) -> Result<Vec<Occurrence>, ExpandError> {
        let r = self.as_read();
        let Some(anchor) = r.anchor_civil() else {
            return Ok(Vec::new());
        };
        let tz = r.occurrence_zone(reader);
        let mut occ = expand(&r.rrule, anchor, &tz, window)?;
        if let Some(end) = &r.ends_at {
            occ.retain(|o| within_bound(end, o.civil, o.at, &tz).unwrap_or(false));
        }
        Ok(occ)
    }

    /// Expand this routine's occurrences within `window` for a reader in
    /// `reader`: its anchor and rule, its `ends_at`, its pause, and its skip
    /// filter. An archived or
    /// deleted routine yields no occurrences, and neither does a paused one
    /// with no `paused_until`. A paused one with a `paused_until` yields the
    /// occurrences at or after it ([`Routine::is_paused_at`]).
    ///
    /// # Errors
    ///
    /// [`ExpandError::WindowTooLarge`] from [`expand`].
    pub fn occurrences_in(
        &self,
        window: (Timestamp, Timestamp),
        reader: &TimeZone,
    ) -> Result<Vec<Occurrence>, ExpandError> {
        if self.archived || self.deleted || (self.paused && self.paused_until.is_none()) {
            return Ok(Vec::new());
        }
        let mut occ = self.series_in(window, reader)?;
        occ.retain(|o| !self.is_paused_at(o, reader) && !self.is_skipped(&o.key));
        Ok(occ)
    }

    /// Whether the pause holds `occ` back, for a reader in `reader`.
    ///
    /// Only while [`Routine::paused`] is set. With no `paused_until` every
    /// occurrence is paused. With one, an occurrence before it is paused and
    /// one at or after it is generated, so a pause that has run out resumes
    /// generation without anyone unpausing it (`docs/10-cross-cutting/time.md`
    /// §6): a `floating` expiry is compared with the key's wall clock, an
    /// `all_day` one ends at the start of that day in the reader's zone, and
    /// an instant or `zoned` one on the timeline. An expiry of a kind this
    /// build cannot place pauses everything, the reading that generates
    /// nothing a newer build may not have meant.
    #[must_use]
    pub fn is_paused_at(&self, occ: &Occurrence, reader: &TimeZone) -> bool {
        if !self.paused {
            return false;
        }
        match &self.paused_until {
            None => true,
            Some(SunriseTime::Floating { civil }) => occ.civil < *civil,
            Some(until) => until.resolve_in(reader).is_none_or(|end| occ.at < end),
        }
    }

    /// Whether the user skipped occurrence `key`.
    #[must_use]
    pub fn is_skipped(&self, key: &OccurrenceKey) -> bool {
        self.skipped_keys.contains(key)
    }

    /// The routine whose id this one's occurrences are keyed on: itself, or
    /// for a routine a build before `DOC_SCHEMA_V` 37 split off another, the
    /// one it was split from. Those builds wrote the root in `split_from`,
    /// which this one keeps among [`Routine::unknown`]; keying on it still is
    /// what stops the two builds from generating one occurrence twice.
    #[must_use]
    pub fn series_root(&self) -> EntityRef {
        self.unknown
            .get("split_from")
            .and_then(|v| v.0.deserialized::<EntityRef>().ok())
            .unwrap_or(self.id)
    }

    /// The task id of this routine's occurrence `key`.
    #[must_use]
    pub fn occurrence_task_id(&self, key: &OccurrenceKey) -> EntityRef {
        occurrence_task_id(&self.series_root(), key)
    }

    /// This normalized routine's rule for an expansion in the civil-as-UTC
    /// frame: its `UNTIL` as wall clock in the anchor's zone
    /// ([`civil_frame_rule`]).
    fn civil_frame_rule(&self) -> crate::rrule::RRule {
        let zone = match &self.starts_at {
            SunriseTime::Zoned { tz, .. } => TimeZone::get(tz).ok(),
            _ => None,
        };
        civil_frame_rule(&self.rrule, zone.as_ref())
    }

    /// The intended wall-clock start of occurrence `key`, when this
    /// routine's rule produces it (before its end, pause and skips): the
    /// key's minute with the anchor's seconds, which the key leaves out.
    #[must_use]
    pub fn occurrence_civil(&self, key: &OccurrenceKey) -> Option<DateTime> {
        let r = self.as_read();
        let anchor = r.anchor_civil()?;
        let at = civil_utc(key.civil()?)?;
        let end = at
            .checked_add(jiff::SignedDuration::from_mins(1))
            .unwrap_or(at);
        expand(&r.civil_frame_rule(), anchor, &TimeZone::UTC, (at, end))
            .ok()?
            .into_iter()
            .find(|o| o.key == *key)
            .map(|o| o.civil)
    }

    /// Whether calendar occurrence `key` is one of this routine's: its rule
    /// produces it and it is not past the routine's end. Not its pause, which
    /// holds generation back without taking the occurrence out of the series,
    /// and not a skip. Always false for a routine that repeats after
    /// completion, whose occurrences are the ones it already has.
    #[must_use]
    pub fn produces(&self, key: &OccurrenceKey) -> bool {
        self.occurrence_civil(key)
            .is_some_and(|civil| self.within_end(civil))
    }

    /// Whether [`Routine::produces`] `key` and the user did not skip it.
    #[must_use]
    pub fn has_occurrence(&self, key: &OccurrenceKey) -> bool {
        !self.is_skipped(key) && self.produces(key)
    }

    /// Whether an occurrence intended at `civil` is within the routine's end.
    #[must_use]
    pub fn within_end(&self, civil: DateTime) -> bool {
        let r = self.as_read();
        let Some(end) = r.ends_at.as_ref() else {
            return true;
        };
        let tz = TimeZone::get(&r.timezone).unwrap_or(TimeZone::UTC);
        r.occurrence_instant(civil, &tz).is_some_and(|at| {
            within_bound(end, civil, at, &r.occurrence_zone(&tz)).unwrap_or(false)
        })
    }

    /// The intended key of the occurrence whose task is `task`, given the
    /// instant it was due at (`Task.routine_occurrence`), or `None` when no
    /// occurrence of the rule near that instant has that task id.
    ///
    /// The task id is a function of the key ([`occurrence_task_id`]), so the
    /// key is recovered exactly: by expanding the series around `near` and
    /// finding the key whose id is `task`. This is what the streak counts and
    /// what a skip names, so the task id, the skip and the streak share one
    /// key even on a day the DST rule moved the occurrence (#331), and
    /// whichever zone the occurrence was due in. Every key resolves in UTC
    /// within 26 hours of where any real zone resolves it, so three days each
    /// side of `near` hold it. The `UNTIL` is read in that civil-as-UTC frame
    /// (`civil_frame_rule`), so east of UTC an
    /// ended series still finds its last occurrence.
    #[must_use]
    pub fn occurrence_key_of(&self, task: &EntityRef, near: Timestamp) -> Option<OccurrenceKey> {
        let span = jiff::SignedDuration::from_hours(72);
        let window = (
            near.checked_sub(span).unwrap_or(Timestamp::MIN),
            near.checked_add(span).unwrap_or(Timestamp::MAX),
        );
        let utc = TimeZone::UTC;
        let r = self.as_read();
        let anchor = r.anchor_civil()?;
        expand(&r.civil_frame_rule(), anchor, &utc, window)
            .ok()?
            .into_iter()
            .find(|o| self.occurrence_task_id(&o.key) == *task)
            .map(|o| o.key)
    }

    /// The instant the occurrence keyed at wall-clock `civil` is due at, for a
    /// reader in `reader`: its planned time ([`Routine::occurrence_time`])
    /// resolved there. One that is all day is due at the end of its day, not
    /// where its plan is placed, at the start.
    #[must_use]
    pub fn occurrence_instant(&self, civil: DateTime, reader: &TimeZone) -> Option<Timestamp> {
        if self.is_all_day() {
            return SunriseTime::floating(civil).resolve_in(reader);
        }
        self.as_read().occurrence_time(civil).resolve_in(reader)
    }
}

/// A civil value as the UTC instant at the same wall clock: a frame with no
/// DST to move a key.
fn civil_utc(civil: DateTime) -> Option<Timestamp> {
    TimeZone::UTC.to_zoned(civil).ok().map(|z| z.timestamp())
}

/// Parse the text of a calendar occurrence key back into the wall-clock value
/// it names; `None` for text that is not one.
#[must_use]
pub fn parse_occurrence_key(key: &str) -> Option<DateTime> {
    OccurrenceKey::from(key).civil()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ciborium::value::Value;
    use sunrise_cbor::CborValue;
    use sunrise_id::EntityKind;

    /// A routine an older build split names its root in a field this build
    /// does not have. Its occurrences keep the ids they had under that root,
    /// and a value that names no entity leaves it its own root.
    #[test]
    fn a_split_routine_is_keyed_on_the_one_it_was_split_from() {
        let mut r = crate::streak::tests::routine();
        let first = EntityRef::new(EntityKind::Routine, [0xF1; 16]);
        assert_eq!(r.series_root(), r.id);

        let split_from = |v| [("split_from".to_owned(), CborValue(v))].into();
        r.unknown = split_from(Value::serialized(&first).unwrap());
        assert_eq!(r.series_root(), first);
        let key: OccurrenceKey = "2026-03-05T09:00".into();
        assert_eq!(r.occurrence_task_id(&key), occurrence_task_id(&first, &key));

        for damaged in [Value::Null, Value::Text("first".into())] {
            r.unknown = split_from(damaged);
            assert_eq!(r.series_root(), r.id);
        }
    }
}
