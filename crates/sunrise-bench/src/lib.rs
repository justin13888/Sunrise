//! Benchmark support: a deterministic synthetic-vault generator plus a small
//! harness for opening a real file-backed SQLCipher vault wired to the
//! [`sunrise_core`] command/query [`Engine`].
//!
//! The generator drives the **real** `Engine::apply` command path with a fixed
//! [`Clock`] and a seeded [`Rng`], so a given seed always produces the same
//! task ids, timestamps, and titles. That determinism makes the output reusable
//! by future chaos / property work, not just Criterion benches.
//!
//! Nothing here is a hot production path; it only ever runs under `cargo bench`
//! and unit tests, so it opens tempdir-backed vaults directly rather than going
//! through [`sunrise_core::Core`]'s async lifecycle.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
// Product names (SQLCipher, ChaCha8, …) read fine unquoted in prose; the rest
// of the workspace relaxes this pedantic lint the same way.
#![allow(clippy::doc_markdown)]

pub mod budget;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::Timestamp;
use parking_lot::Mutex;
use rand_chacha::ChaCha8Rng;
use rand_core::{Rng as _, SeedableRng};
use sunrise_core::{Clock, Command, Engine, Keychain, Rng};
use sunrise_crypto::keys::VaultRootKey;
use sunrise_domain::TaskDraft;
use sunrise_storage::Db;
use tempfile::TempDir;

/// Fixed wall-clock instant used for every seeded vault (2025-06-15T22:13:20Z,
/// in ms since the Unix epoch). All synthetic scheduling is spread relative to
/// this instant so the generated data is stable across runs and machines.
pub const FIXED_NOW_MS: u64 = 1_750_000_000_000;

/// Milliseconds in a day.
const DAY_MS: i64 = 86_400_000;

/// The vault root key every seeded bench vault is encrypted under. Fixed so a
/// bench can reopen [`BenchVault::db_path`] on its own connection.
pub const VAULT_ROOT_KEY_BYTES: [u8; 32] = [7u8; 32];

/// A rare marker word injected into ~1% of seeded titles. Benches search for it
/// to exercise the FTS path against a realistically selective query.
pub const RARE_WORD: &str = "quokka";

/// Common words drawn (deterministically) into synthetic titles so full-text
/// search has realistic tokens to match.
const WORDS: &[&str] = &[
    "review", "email", "report", "meeting", "design", "plan", "write", "code", "test", "deploy",
    "budget", "call", "draft", "research", "update", "invoice", "schedule", "prepare", "follow",
    "sync",
];

/// Deterministic, fixed wall clock.
#[derive(Debug)]
struct FixedClock(u64);

impl Clock for FixedClock {
    fn now_ms(&self) -> u64 {
        self.0
    }
}

/// Deterministic, seedable RNG (`ChaCha8`). Interior-mutable so it satisfies the
/// `&self` [`Rng`] contract while producing a reproducible stream.
#[derive(Debug)]
struct SeededRng(Mutex<ChaCha8Rng>);

impl SeededRng {
    fn new(seed: u64) -> Self {
        Self(Mutex::new(ChaCha8Rng::seed_from_u64(seed)))
    }
}

impl Rng for SeededRng {
    fn fill_bytes(&self, dest: &mut [u8]) {
        self.0.lock().fill_bytes(dest);
    }
}

/// A ready-to-drive benchmark vault: a file-backed SQLCipher [`Db`] plus the
/// [`Engine`] that mutates and queries it. The backing tempdir is held for the
/// lifetime of the struct and cleaned up on drop.
#[derive(Debug)]
pub struct BenchVault {
    /// The command/query engine (fixed clock + seeded rng).
    pub engine: Engine,
    /// The open, file-backed SQLCipher database.
    pub db: Db,
    // The file behind `db`, so a bench can reopen it on a cold connection.
    db_path: PathBuf,
    // Kept last so the DB is dropped before the directory is removed.
    _dir: TempDir,
}

impl BenchVault {
    /// The SQLCipher file behind [`Self::db`].
    ///
    /// A bench that wants a *cold* connection — no warm page cache, which is
    /// what a real `Core::open` gets — reopens this path with
    /// [`VAULT_ROOT_KEY_BYTES`] rather than reusing [`Self::db`].
    #[must_use]
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }
}

/// Open a fresh, empty, file-backed SQLCipher vault in a tempdir, wired to an
/// [`Engine`] backed by a fixed clock and a `seed`-seeded RNG.
///
/// Two calls with the same `seed` mint the same device identity and, when driven
/// with the same commands, produce byte-for-byte identical op streams.
///
/// # Panics
/// Panics if the tempdir, database, or keychain cannot be created — benches and
/// tests treat those as unrecoverable setup failures.
#[must_use]
pub fn open_vault(seed: u64) -> BenchVault {
    let dir = tempfile::tempdir().expect("create tempdir");
    let db_path = dir.path().join("vault.db");
    let mut db =
        Db::open(&db_path, &VaultRootKey::from_bytes(VAULT_ROOT_KEY_BYTES)).expect("open vault db");

    let clock: Arc<dyn Clock> = Arc::new(FixedClock(FIXED_NOW_MS));
    let rng: Arc<dyn Rng> = Arc::new(SeededRng::new(seed));
    let keychain = Keychain::open(
        &mut db,
        VaultRootKey::from_bytes(VAULT_ROOT_KEY_BYTES),
        clock.as_ref(),
        rng.as_ref(),
        &sunrise_core::IdentitySeed::Own,
    )
    .expect("open keychain");
    let engine = Engine::from_clock(clock, rng, Arc::new(keychain));

    BenchVault {
        engine,
        db,
        db_path,
        _dir: dir,
    }
}

/// Seed `n_tasks` tasks into a fresh vault through [`seed_tasks`], then close
/// it, and return the directory that holds it.
///
/// Nothing holds the vault open afterwards: the seeding connection is dropped
/// once the write-ahead log has been checkpointed into `vault.db`, so a
/// [`sunrise_core::Core::open`] on the directory (with [`core_config`] and
/// [`bench_unlock`]) is the only connection, as it is when an app launches.
/// The directory is removed when the returned [`TempDir`] drops.
///
/// # Panics
/// Panics if seeding or the checkpoint fails.
#[must_use]
pub fn seeded_vault_dir(n_tasks: usize, content_seed: u64) -> TempDir {
    let mut vault = open_vault(5);
    seed_tasks(&mut vault, n_tasks, content_seed);
    vault
        .db
        .conn()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .expect("checkpoint the seeded vault");
    let BenchVault {
        engine,
        db,
        _dir: dir,
        ..
    } = vault;
    drop(engine);
    drop(db);
    dir
}

/// A [`sunrise_core::CoreConfig`] for the vault in `vault_dir`, offline, on
/// the same fixed clock every seeded vault was written under and a seeded RNG.
#[must_use]
pub fn core_config(vault_dir: &Path) -> sunrise_core::CoreConfig {
    sunrise_core::CoreConfig::with_clock(
        vault_dir.to_path_buf(),
        "0.0.0+bench",
        Arc::new(FixedClock(FIXED_NOW_MS)),
        Arc::new(SeededRng::new(6)),
    )
}

/// The unlock every seeded vault opens under: [`VAULT_ROOT_KEY_BYTES`], the
/// device's own identity.
#[must_use]
pub fn bench_unlock() -> sunrise_core::Unlock {
    sunrise_core::Unlock::Passphrase(VaultRootKey::from_bytes(VAULT_ROOT_KEY_BYTES))
}

/// Build the `i`-th synthetic [`TaskDraft`] from a content RNG.
///
/// Titles carry two common searchable words; every 100th task additionally
/// carries [`RARE_WORD`] (≈1% selectivity for FTS). `scheduled_at` / `due_at`
/// are spread over ±30 days around [`FIXED_NOW_MS`], with `due_at` always kept
/// at or after `scheduled_at` to satisfy the domain invariant.
fn synth_draft(i: usize, rng: &mut ChaCha8Rng) -> TaskDraft {
    let word = |rng: &mut ChaCha8Rng| -> &'static str {
        let len = u32::try_from(WORDS.len()).expect("word list fits u32");
        WORDS[(rng.next_u32() % len) as usize]
    };
    let a = word(rng);
    let b = word(rng);
    let title = if i.is_multiple_of(100) {
        format!("{a} {b} {RARE_WORD} {i}")
    } else {
        format!("{a} {b} task {i}")
    };

    let base = i64::try_from(FIXED_NOW_MS).expect("fixed now fits i64");
    // planned_at: present ~70% of the time, spread -30..=30 days.
    let scheduled_at = if rng.next_u32() % 10 < 7 {
        let off_days = i64::from(rng.next_u32() % 61) - 30;
        Some(ts(base + off_days * DAY_MS))
    } else {
        None
    };
    // hard_due_at: present ~40% of the time. When both are set, keep due >= scheduled
    // by anchoring it 0..=14 days after the scheduled instant.
    let due_at = if rng.next_u32() % 10 < 4 {
        let extra_days = i64::from(rng.next_u32() % 15);
        let anchor = match scheduled_at {
            Some(s) => s.as_millisecond(),
            None => base + i64::from(rng.next_u32() % 61) * DAY_MS,
        };
        Some(ts(anchor + extra_days * DAY_MS))
    } else {
        None
    };

    let priority = if rng.next_u32().is_multiple_of(4) {
        Some(u8::try_from(rng.next_u32() % 5 + 1).expect("1..=5 fits u8"))
    } else {
        None
    };

    TaskDraft {
        title,
        planned_at: scheduled_at.map(Into::into),
        hard_due_at: due_at.map(Into::into),
        priority,
        ..Default::default()
    }
}

/// A single representative draft for the submit micro-benchmark (deterministic,
/// no RNG). The engine still mints a fresh id per apply.
#[must_use]
pub fn submit_draft() -> TaskDraft {
    TaskDraft {
        title: "review budget report".to_string(),
        planned_at: Some(ts(i64::try_from(FIXED_NOW_MS).expect("fits") + DAY_MS).into()),
        ..Default::default()
    }
}

/// Seed `n` synthetic tasks into `vault` via the real `Engine::apply` command
/// path, marking ~10% of them done. Returns the created task ids (as canonical
/// strings) in creation order — the determinism unit is that two same-seed runs
/// return identical id vectors.
///
/// The content spread (titles, schedule offsets) is driven by a `content_seed`
/// separate from the vault's identity/op RNG, so callers can vary the payload
/// distribution without disturbing device-identity determinism.
///
/// # Panics
/// Panics if any command fails to apply (a seeding bug, not an expected error).
pub fn seed_tasks(vault: &mut BenchVault, n: usize, content_seed: u64) -> Vec<String> {
    let mut content_rng = ChaCha8Rng::seed_from_u64(content_seed);
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        let draft = synth_draft(i, &mut content_rng);
        let res = vault
            .engine
            .apply(&mut vault.db, Command::CreateTask(draft))
            .expect("seed create task");
        let id = res.entity;
        ids.push(id.to_str());
        // ~10% completed so Today/queries see a realistic done ratio.
        if i % 10 == 0 {
            vault
                .engine
                .apply(&mut vault.db, Command::CompleteTask(id))
                .expect("seed complete task");
        }
    }
    ids
}

/// A CJK title fragment injected into ~1% of [`seed_search_vault`]'s titles,
/// so the bench measures the trigram index's CJK path as well as words.
pub const CJK_WORD: &str = "東京出張";

/// Seed a vault shaped for the search bench: `n_tasks` tasks through
/// [`seed_tasks`]'s titles, a third of them with a note, in one stream per
/// thousand tasks, and one block per twenty tasks, all through the real
/// command path so the index writers run as they do on a device.
///
/// Notes are a dozen of the common title words, and one note in a hundred names
/// [`RARE_WORD`]; one title in a hundred carries [`CJK_WORD`]. Returns the
/// stream names, which the bench's `#stream` query names.
///
/// # Panics
/// Panics if any command fails to apply (a seeding bug, not an expected error).
pub fn seed_search_vault(vault: &mut BenchVault, n_tasks: usize, content_seed: u64) -> Vec<String> {
    use sunrise_domain::{
        encode_note_body, BlockDraft, Inline, NoteBlock, StreamDraft, SunriseTime,
    };
    let mut rng = ChaCha8Rng::seed_from_u64(content_seed);
    let word = |rng: &mut ChaCha8Rng| -> &'static str {
        let len = u32::try_from(WORDS.len()).expect("word list fits u32");
        WORDS[(rng.next_u32() % len) as usize]
    };
    let n_streams = (n_tasks / 1_000).max(1);
    let mut names = Vec::with_capacity(n_streams);
    let mut streams = Vec::with_capacity(n_streams);
    for i in 0..n_streams {
        let name = format!("area {i}");
        let id = vault
            .engine
            .apply(
                &mut vault.db,
                Command::CreateStream(StreamDraft {
                    name: name.clone(),
                    ..Default::default()
                }),
            )
            .expect("seed stream")
            .entity;
        names.push(name);
        streams.push(id);
    }
    let base = i64::try_from(FIXED_NOW_MS).expect("fixed now fits i64");
    for i in 0..n_tasks {
        let mut draft = synth_draft(i, &mut rng);
        if i % 100 == 50 {
            draft.title = format!("{} {CJK_WORD}の準備", draft.title);
        }
        if i % 3 == 0 {
            let mut text = Vec::new();
            for _ in 0..12 {
                text.push(word(&mut rng));
            }
            if i % 100 == 3 {
                text.push(RARE_WORD);
            }
            draft.body = Some(encode_note_body(&[NoteBlock::Paragraph {
                inline: vec![Inline::text(text.join(" "))],
            }]));
        }
        draft.stream_id = Some(streams[i % n_streams]);
        vault
            .engine
            .apply(&mut vault.db, Command::CreateTask(draft))
            .expect("seed task");
        if i % 20 == 0 {
            let start = ts(base + i64::try_from(i).expect("fits") * 60_000);
            let end = ts(start.as_millisecond() + 3_600_000);
            vault
                .engine
                .apply(
                    &mut vault.db,
                    Command::CreateBlock(BlockDraft {
                        stream_id: Some(streams[i % n_streams]),
                        starts_at: SunriseTime::from(start),
                        ends_at: SunriseTime::from(end),
                        title: Some(format!("{} {} session {i}", word(&mut rng), word(&mut rng))),
                        title_track_task: false,
                        tasks: Vec::new(),
                    }),
                )
                .expect("seed block");
        }
    }
    names
}

/// How many real commands [`grow_op_log`] applies before it starts cloning.
///
/// Public for the same reason [`FIXED_NOW_MS`] and [`RARE_WORD`] are: it
/// describes the data a bench is measuring against, and a bench that reasons
/// about how many *distinct* envelopes its vault holds needs the number.
pub const OP_LOG_REAL_TASKS: usize = 200;

/// The window [`grow_op_log`] spreads `ts_ms` over: two years, in milliseconds.
///
/// Public because it, with the row count, is what says how many rows are
/// expected to share a millisecond — the quantity that decides whether a
/// `WHERE ts_ms = ?` lookup returns one row or a thousand.
pub const OP_LOG_SPAN_MS: i64 = 2 * 365 * DAY_MS;

/// Grow `vault`'s **op log** to about `n` rows, with `ts_ms` spread over two
/// years and exactly one row at the maximum.
///
/// Driving `n` real commands is not viable past a few tens of thousands — each
/// `Engine::apply` is its own SQLCipher transaction — so this applies
/// [`OP_LOG_REAL_TASKS`] real ones and then clones those rows, doubling, until
/// the table is big enough. A clone is a byte-identical `envelope` under a
/// fresh `op_id` and a shifted `seq`, so the rows are the size and shape the
/// real path produces and the table occupies a realistic number of pages,
/// which is what an unindexed scan pays for.
///
/// `ts_ms` is then spread uniformly over [`OP_LOG_SPAN_MS`] ending at
/// [`FIXED_NOW_MS`], and one real row is put back at `FIXED_NOW_MS` so that
/// `MAX(ts_ms)` selects a single row whose envelope really does carry that
/// physical half. That is the realistic case: a vault's newest op is one op,
/// not a burst sharing a millisecond.
///
/// The result is a vault suitable for **op-log scan** benchmarks only. Cloned
/// rows repeat their source envelope's identity, so their `ts_ms` no longer
/// agrees with the stamp inside their `envelope` and nothing that reads an op's
/// content should be pointed at one.
///
/// Returns the resulting row count.
///
/// # Panics
/// Panics if seeding or any of the bulk statements fails.
pub fn grow_op_log(vault: &mut BenchVault, n: usize) -> usize {
    seed_tasks(vault, OP_LOG_REAL_TASKS, 100);
    let real: i64 = vault
        .db
        .conn()
        .query_row("SELECT COUNT(*) FROM ops", [], |r| r.get(0))
        .expect("count ops");
    let target = i64::try_from(n).expect("target fits i64");

    let mut have = real;
    while have < target {
        // Copy at most what is still missing, so the table lands near `n`
        // rather than at the next power of two above it.
        let take = (target - have).min(have);
        let max_seq: Option<i64> = vault
            .db
            .conn()
            .query_row("SELECT MAX(seq) FROM ops", [], |r| r.get(0))
            .expect("max seq");
        let seq_shift = max_seq.unwrap_or(0) + 1;
        vault
            .db
            .with_tx(|tx| {
                tx.execute(
                    "INSERT INTO ops
                       (op_id, stream_id, device_id, seq, ts_ms, envelope,
                        inner_kind, target_kind, target_id, applied_at,
                        received_from, received_at)
                     SELECT randomblob(16), stream_id, device_id, seq + ?1, ts_ms, envelope,
                            inner_kind, target_kind, target_id, applied_at,
                            received_from, received_at
                       FROM ops
                      ORDER BY rowid
                      LIMIT ?2",
                    rusqlite::params![seq_shift, take],
                )?;
                Ok(())
            })
            .expect("clone ops");
        have += take;
    }

    let base = i64::try_from(FIXED_NOW_MS).expect("fixed now fits i64") - OP_LOG_SPAN_MS;
    vault
        .db
        .with_tx(|tx| {
            tx.execute(
                "UPDATE ops SET ts_ms = ?1 + (abs(random()) % ?2)",
                rusqlite::params![base, OP_LOG_SPAN_MS],
            )?;
            // One row, and a real one, at the maximum.
            tx.execute(
                "UPDATE ops SET ts_ms = ?1 WHERE rowid = 1",
                rusqlite::params![i64::try_from(FIXED_NOW_MS).expect("fixed now fits i64")],
            )?;
            Ok(())
        })
        .expect("spread ts_ms");

    usize::try_from(have).expect("row count fits usize")
}

/// Convert epoch-ms to a jiff [`Timestamp`], clamping to the valid range.
fn ts(ms: i64) -> Timestamp {
    Timestamp::from_millisecond(ms).expect("timestamp in range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeding_100_is_deterministic() {
        let mut a = open_vault(42);
        let ids_a = seed_tasks(&mut a, 100, 7);
        let mut b = open_vault(42);
        let ids_b = seed_tasks(&mut b, 100, 7);
        assert_eq!(ids_a.len(), 100);
        assert_eq!(ids_a, ids_b, "same seed must reproduce the same task ids");
    }

    #[test]
    fn rare_word_selectivity_is_about_one_percent() {
        // Exactly every 100th title carries the rare word.
        let mut rng = ChaCha8Rng::seed_from_u64(1);
        let hits = (0..1000usize)
            .filter(|&i| synth_draft(i, &mut rng).title.contains(RARE_WORD))
            .count();
        assert_eq!(hits, 10, "≈1% of titles carry the rare FTS word");
    }
}
