//! Which snapshots to keep: a pure function of the list and the time, so a
//! year of daily snapshots can be pruned against a synthetic clock in a test
//! (`docs/04-storage/snapshots.md` §Retention).
//!
//! - **Daily** snapshots: the newest of each of the 7 most recent UTC days
//!   that have one, the newest of each of the 4 most recent ISO weeks that
//!   have one, and the newest of each of the 6 most recent months that have
//!   one. A snapshot that is the newest of its day, week or month in any of
//!   those windows is kept; the rest are pruned.
//! - **Pre-migration** snapshots: every one taken in the last 90 days.
//! - **Manual** snapshots: never pruned.
//!
//! "Most recent buckets that have one", not "the last 7 calendar days": a
//! device that was off for a fortnight keeps a week of history, rather than
//! pruning everything it had down to the one snapshot it takes on waking.

use std::collections::BTreeSet;

use super::{civil_from_days, SnapshotKind};

/// One day in milliseconds.
pub const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How many of each bucket are kept, and how long pre-migration snapshots
/// stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Newest daily snapshot of each of this many most recent days.
    pub daily: usize,
    /// Newest daily snapshot of each of this many most recent ISO weeks.
    pub weekly: usize,
    /// Newest daily snapshot of each of this many most recent months.
    pub monthly: usize,
    /// Pre-migration snapshots younger than this are kept.
    pub pre_migration_ms: u64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            daily: 7,
            weekly: 4,
            monthly: 6,
            pre_migration_ms: 90 * DAY_MS,
        }
    }
}

/// What [`to_prune`] needs to know about one snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate<'a> {
    /// The snapshot's id.
    pub id: &'a str,
    /// Its kind.
    pub kind: SnapshotKind,
    /// When it was taken, Unix milliseconds.
    pub created_at_ms: u64,
}

/// The ids of the snapshots in `list` that `policy` does not keep at
/// `now_ms`, in the order `list` has them.
///
/// Pure: no clock, no file system. A snapshot dated after `now_ms` (a clock
/// that went back) is kept, since nothing says how old it is.
#[must_use]
pub fn to_prune<'a>(list: &[Candidate<'a>], now_ms: u64, policy: &RetentionPolicy) -> Vec<&'a str> {
    let mut daily: Vec<&Candidate<'a>> = list
        .iter()
        .filter(|c| c.kind == SnapshotKind::Daily)
        .collect();
    // Newest first, ties broken by id so the answer does not depend on the
    // order the directory listed them in.
    daily.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(a.id))
    });
    let mut keep: BTreeSet<&str> = BTreeSet::new();
    keep_newest_per_bucket(&daily, policy.daily, day_of, &mut keep);
    keep_newest_per_bucket(&daily, policy.weekly, week_of, &mut keep);
    keep_newest_per_bucket(&daily, policy.monthly, month_of, &mut keep);
    list.iter()
        .filter(|c| match c.kind {
            SnapshotKind::Manual => false,
            SnapshotKind::PreMigration => {
                c.created_at_ms <= now_ms && now_ms - c.created_at_ms >= policy.pre_migration_ms
            }
            SnapshotKind::Daily => c.created_at_ms <= now_ms && !keep.contains(c.id),
        })
        .map(|c| c.id)
        .collect()
}

/// Walk `newest_first` and keep the first snapshot of each new bucket, until
/// `n` buckets have one.
fn keep_newest_per_bucket<'a>(
    newest_first: &[&Candidate<'a>],
    n: usize,
    bucket: fn(u64) -> i64,
    keep: &mut BTreeSet<&'a str>,
) {
    let mut last: Option<i64> = None;
    let mut seen = 0usize;
    for c in newest_first {
        if seen == n {
            return;
        }
        let b = bucket(c.created_at_ms);
        if last != Some(b) {
            keep.insert(c.id);
            last = Some(b);
            seen += 1;
        }
    }
}

/// Days since 1970-01-01, UTC.
fn day_of(ms: u64) -> i64 {
    i64::try_from(ms / DAY_MS).unwrap_or(i64::MAX)
}

/// ISO weeks since the Monday before 1970-01-01, a Thursday.
fn week_of(ms: u64) -> i64 {
    (day_of(ms) + 3).div_euclid(7)
}

/// Months since January 1970, UTC.
fn month_of(ms: u64) -> i64 {
    let (y, m, _) = civil_from_days(day_of(ms));
    y * 12 + i64::from(m) - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-01-01T00:00:00Z.
    const START_MS: u64 = 1_767_225_600_000;

    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("d{i:03}")).collect()
    }

    #[test]
    fn civil_dates_round_trip_known_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(day_of(START_MS)), (2026, 1, 1));
        assert_eq!(civil_from_days(day_of(START_MS) + 59), (2026, 3, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        // 2024 is a leap year.
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    #[test]
    fn iso_weeks_start_on_monday() {
        // 2026-01-04 is a Sunday, 2026-01-05 a Monday.
        let sunday = START_MS + 3 * DAY_MS;
        assert_eq!(week_of(sunday), week_of(START_MS));
        assert_eq!(week_of(sunday + DAY_MS), week_of(START_MS) + 1);
    }

    /// One daily snapshot a day for a year, pruned every day as the core
    /// does: what is left is 7 days, 4 weeks and 6 months, never more than
    /// 17, and the newest is always kept.
    #[test]
    fn a_year_of_daily_snapshots_settles_to_seven_four_and_six() {
        let names = ids(365);
        let policy = RetentionPolicy::default();
        let mut alive: Vec<Candidate<'_>> = Vec::new();
        for (day, id) in names.iter().enumerate() {
            let now = START_MS + day as u64 * DAY_MS + 3_600_000;
            alive.push(Candidate {
                id,
                kind: SnapshotKind::Daily,
                created_at_ms: now,
            });
            let gone = to_prune(&alive, now, &policy);
            alive.retain(|c| !gone.contains(&c.id));
            assert!(alive.len() <= 17, "day {day}: {} kept", alive.len());
            assert!(alive.iter().any(|c| c.id == id), "the newest is kept");
        }
        let kept_days: Vec<i64> = alive.iter().map(|c| day_of(c.created_at_ms)).collect();
        let last = day_of(START_MS) + 364;
        // The 7 most recent days.
        for d in last - 6..=last {
            assert!(kept_days.contains(&d), "day {d} kept");
        }
        // The newest of each of the last 6 months: the last day of each.
        let months: BTreeSet<i64> = alive.iter().map(|c| month_of(c.created_at_ms)).collect();
        let last_month = month_of(START_MS + 364 * DAY_MS);
        for m in last_month - 5..=last_month {
            assert!(months.contains(&m), "month {m} kept");
        }
        // Nothing older than the sixth month back.
        assert!(alive
            .iter()
            .all(|c| month_of(c.created_at_ms) >= last_month - 5));
        // The newest of each of the last 4 weeks.
        let weeks: BTreeSet<i64> = alive.iter().map(|c| week_of(c.created_at_ms)).collect();
        let last_week = week_of(START_MS + 364 * DAY_MS);
        for w in last_week - 3..=last_week {
            assert!(weeks.contains(&w), "week {w} kept");
        }
    }

    #[test]
    fn manual_snapshots_are_never_pruned_and_pre_migration_ones_last_ninety_days() {
        let policy = RetentionPolicy::default();
        let now = START_MS + 400 * DAY_MS;
        let list = [
            Candidate {
                id: "manual-old",
                kind: SnapshotKind::Manual,
                created_at_ms: START_MS,
            },
            Candidate {
                id: "pre-old",
                kind: SnapshotKind::PreMigration,
                created_at_ms: now - 90 * DAY_MS,
            },
            Candidate {
                id: "pre-new",
                kind: SnapshotKind::PreMigration,
                created_at_ms: now - 89 * DAY_MS,
            },
            Candidate {
                id: "future",
                kind: SnapshotKind::Daily,
                created_at_ms: now + DAY_MS,
            },
        ];
        assert_eq!(to_prune(&list, now, &policy), ["pre-old"]);
    }

    /// A device that was off for weeks keeps the days it has, not the
    /// calendar's.
    #[test]
    fn days_with_no_snapshot_do_not_count() {
        let policy = RetentionPolicy::default();
        let names = ids(10);
        let list: Vec<Candidate<'_>> = names
            .iter()
            .enumerate()
            .map(|(i, id)| Candidate {
                id,
                kind: SnapshotKind::Daily,
                created_at_ms: START_MS + i as u64 * DAY_MS,
            })
            .collect();
        let now = START_MS + 60 * DAY_MS;
        let gone = to_prune(&list, now, &policy);
        // The 7 newest days are kept as days; d000..d002 only survive as the
        // newest of a week or month, and none of them is.
        assert!(gone.iter().all(|id| ["d000", "d001", "d002"].contains(id)));
        assert!(!gone.contains(&"d009"));
    }
}
