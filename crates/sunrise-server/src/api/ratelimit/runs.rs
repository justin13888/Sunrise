//! Which refusal of a run is logged, for every limit.
//!
//! Each relay node keeps its own, beside the shared rate cells: what it bounds
//! is that node's log.

use super::store::MAX_KEYS;
use parking_lot::Mutex;
use std::collections::HashMap;

/// The least time between two lines about one key. A limit that frees a place
/// every few milliseconds, as a bucket of a thousand a minute and the full table
/// of pairing sessions both do, would otherwise start a new run with each.
pub const QUIET_MS: u64 = 60_000;

/// How long a table found full of quiet keys is not searched again for ones
/// that have ended, so that a refusal stays cheap when the table is full.
const SEARCH_EVERY_MS: u64 = 1_000;

/// When each key that was refused may next be logged.
#[derive(Debug, Default)]
pub struct Runs {
    table: Mutex<Table>,
}

#[derive(Debug, Default)]
struct Table {
    quiet_until_ms: HashMap<String, u64>,
    search_at_ms: u64,
}

impl Runs {
    /// Whether a refusal on `key` at `now_ms` is the first of its run, and so
    /// logged. The key then stays quiet for the `Retry-After` it was told, or
    /// [`QUIET_MS`] where that is shorter.
    ///
    /// A full table that holds only quiet keys logs nothing new: the flood
    /// that filled it is what this protects the log from, and
    /// `sunrise_ratelimit_rejected_total` still counts every refusal.
    pub fn begins(&self, key: String, retry_after_ms: u64, now_ms: u64) -> bool {
        let mut table = self.table.lock();
        let Table {
            quiet_until_ms: quiet,
            search_at_ms,
        } = &mut *table;
        match quiet.get(&key) {
            Some(&until) if now_ms < until => return false,
            Some(_) => {}
            None if quiet.len() < MAX_KEYS => {}
            None if now_ms < *search_at_ms => return false,
            None => {
                *search_at_ms = now_ms.saturating_add(SEARCH_EVERY_MS);
                quiet.retain(|_, until| now_ms < *until);
                if quiet.len() >= MAX_KEYS {
                    return false;
                }
            }
        }
        quiet.insert(key, now_ms.saturating_add(retry_after_ms.max(QUIET_MS)));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_800_000_000_000;

    #[test]
    fn a_key_is_quiet_until_its_retry_after_has_passed() {
        let runs = Runs::default();
        let begins = |key: &str, at| runs.begins(key.to_owned(), 3_600_000, T0 + at);
        assert!(begins("a", 0));
        assert!(!begins("a", 1));
        assert!(!begins("a", 3_599_999));
        assert!(begins("b", 1), "another key has a run of its own");
        assert!(begins("a", 3_600_000));
        assert!(!begins("a", 3_600_001));
    }

    #[test]
    fn a_short_retry_after_still_keeps_a_minute_quiet() {
        let runs = Runs::default();
        assert!(runs.begins("a".to_owned(), 1, T0));
        assert!(!runs.begins("a".to_owned(), 1, T0 + QUIET_MS - 1));
        assert!(runs.begins("a".to_owned(), 1, T0 + QUIET_MS));
    }

    #[test]
    fn a_full_table_stays_bounded_and_forgets_what_has_ended() {
        let runs = Runs::default();
        for i in 0..MAX_KEYS {
            assert!(runs.begins(i.to_string(), 0, T0));
        }
        assert!(!runs.begins("one more".to_owned(), 0, T0));
        assert_eq!(runs.table.lock().quiet_until_ms.len(), MAX_KEYS);
        assert!(runs.begins("one more".to_owned(), 0, T0 + QUIET_MS));
        assert_eq!(runs.table.lock().quiet_until_ms.len(), 1);
    }
}
