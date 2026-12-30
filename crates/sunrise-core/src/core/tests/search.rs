//! Search through the core: it runs beside the writes and never holds them up
//! (issue #1492), and its indexes are built at open and re-tokenized when the
//! content language changes.

use super::*;
use crate::core::search::SearchReader;
use sunrise_domain::TaskDraft;

async fn capture(core: &Core, title: &str) -> sunrise_id::EntityRef {
    core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        ..Default::default()
    }))
    .await
    .unwrap()
    .entity
}

async fn titles(core: &Core, text: &str) -> Vec<String> {
    let q = Query::Search {
        text: text.into(),
        limit: 10,
        prefix: false,
    };
    match core.query(q).await.unwrap() {
        QueryResult::Tasks(t) => t.into_iter().map(|t| t.title).collect(),
        other => panic!("{other:?}"),
    }
}

fn opened(core: &Core) -> &'static str {
    match *core.search_reader.lock() {
        SearchReader::Unopened => "unopened",
        SearchReader::Open(_) => "open",
        SearchReader::Unavailable => "unavailable",
    }
}

/// How long a search that waits for nothing is given, on a loaded host.
const UNHELD: Duration = Duration::from_secs(30);

/// What `q` answers on another thread, which must not wait for this one.
async fn answered_apart(core: &Arc<Core>, q: Query) -> QueryResult {
    let core = Arc::clone(core);
    let asked = tokio::spawn(async move { core.query(q).await });
    tokio::time::timeout(UNHELD, asked)
        .await
        .expect("the search waited for the vault")
        .unwrap()
        .unwrap()
}

/// The searches run on another thread while the test holds the vault's
/// connection: one that needed it would wait for as long as the test does, so
/// it is given [`UNHELD`] and then the test fails. Two workers, because the one
/// such a search holds up cannot run the timer that gives up on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
// The guard is the point: the searches below run while the vault is held.
#[allow(clippy::await_holding_lock)]
async fn a_search_answers_while_a_write_holds_the_vault() {
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::open(cfg(dir.path()), unlock()).await.unwrap());
    capture(&core, "Renew the passport").await;
    let view = core
        .submit(Command::CreateSavedView(sunrise_domain::SavedViewDraft {
            name: "Papers".into(),
            view: sunrise_domain::ViewKind::Search,
            filter: sunrise_domain::ViewFilter {
                text: "passport".into(),
                ..Default::default()
            },
            sort: sunrise_domain::ViewSort::Default,
        }))
        .await
        .unwrap()
        .entity;
    assert_eq!(opened(&core), "unopened", "nothing has searched");

    let mut held = core.db.lock();
    // Part way through a write, whose row no search may see yet.
    let tx = held.conn_mut().transaction().unwrap();
    tx.execute("DELETE FROM search_docs", []).unwrap();
    let plain = Query::Search {
        text: "passport".into(),
        limit: 10,
        prefix: false,
    };
    let plain = answered_apart(&core, plain).await;
    assert!(matches!(plain, QueryResult::Tasks(t) if t.len() == 1));
    let grouped = Query::SearchGrouped {
        text: "pasport".into(),
        now_ms: 1_700_000_000_000,
        prefix: true,
        per_group: None,
    };
    let grouped = answered_apart(&core, grouped).await;
    assert!(matches!(grouped, QueryResult::Search(r) if r.groups[0].total == 1));
    let saved = answered_apart(&core, Query::SavedView(view)).await;
    assert!(matches!(saved, QueryResult::SavedView(r) if r.tasks.len() == 1));
    drop(tx);
    drop(held);
    assert_eq!(opened(&core), "open");

    // And a write goes through while a search holds the other connection.
    let searching = core.search_reader.lock();
    capture(&core, "Post the passport form").await;
    drop(searching);
    // Which the next search finds.
    let mut found = titles(&core, "passport").await;
    found.sort();
    assert_eq!(found, ["Post the passport form", "Renew the passport"]);
    Arc::into_inner(core).unwrap().close().await.unwrap();
}

/// The read-only connection never outlives the read-write one, which folds
/// the `-wal` into the vault as it closes, and it goes at shutdown.
#[tokio::test]
async fn closing_the_vault_closes_the_search_connection_first() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    capture(&core, "Renew the passport").await;
    assert_eq!(titles(&core, "passport").await.len(), 1);
    drop(core);
    assert!(!dir.path().join("vault.db-wal").exists());

    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    assert_eq!(titles(&core, "passport").await.len(), 1);
    core.shutdown().await;
    assert_eq!(opened(&core), "unavailable");
}

/// A re-index swaps the word index's table; a connection opened before the
/// swap reads the new one.
#[tokio::test]
async fn a_search_connection_follows_a_reindex() {
    use sunrise_domain::{PrefTarget, PrefValue};
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    capture(&core, "running shoes").await;
    assert_eq!(titles(&core, "runs").await.len(), 1, "English stems");
    core.submit(Command::SetPreference {
        key: "search.content_language".into(),
        value: PrefValue::Text("ko".into()),
        target: PrefTarget::Vault,
    })
    .await
    .unwrap();
    assert!(core.reindex_search().await.unwrap().finished);
    assert!(titles(&core, "runs").await.is_empty(), "Korean does not");
    assert_eq!(titles(&core, "running").await.len(), 1);
    core.close().await.unwrap();
}

/// Write the vault's content language, as Settings does.
async fn speak(core: &Core, language: &str) {
    use sunrise_domain::{PrefTarget, PrefValue};
    core.submit(Command::SetPreference {
        key: "search.content_language".into(),
        value: PrefValue::Text(language.into()),
        target: PrefTarget::Vault,
    })
    .await
    .unwrap();
}

/// Wait for a search for `text` to find `want` tasks: the upkeep runs on its
/// own task, so nothing here is told when it has caught up.
async fn until_found(core: &Core, text: &str, want: usize) {
    for _ in 0..1000 {
        if titles(core, text).await.len() == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("a search for {text} never found {want}");
}

/// The upkeep is what makes a language chosen in Settings take effect: once
/// at the start, for a change made while nothing was listening, and after
/// every change since, with no screen asking for it.
#[tokio::test]
async fn the_upkeep_reindexes_when_the_content_language_changes() {
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::open(cfg(dir.path()), unlock()).await.unwrap());
    capture(&core, "running shoes").await;
    speak(&core, "ko").await;
    assert_eq!(
        titles(&core, "runs").await.len(),
        1,
        "nothing has re-indexed"
    );
    core.start_search_upkeep().unwrap();
    core.start_search_upkeep().unwrap();
    until_found(&core, "runs", 0).await;
    speak(&core, "en-GB").await;
    until_found(&core, "runs", 1).await;
    core.shutdown().await;
    assert!(core.search_upkeep.lock().is_none(), "shutdown reaps it");
}

/// A language chosen on one device re-indexes the others when it arrives.
#[tokio::test]
async fn a_content_language_set_on_another_device_reindexes_this_one() {
    let (owner_dir, sibling_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = Core::open(cfg(owner_dir.path()), unlock()).await.unwrap();
    let payload = owner
        .pair_device_in_process("Phone".into(), "ios".into(), [0x71; 32], [0x72; 32])
        .unwrap();
    let paired = Unlock::DevicePaired {
        root: VaultRootKey::from_bytes([2u8; 32]),
        paired: Some(Box::new(payload)),
    };
    let sibling = Core::open(cfg(sibling_dir.path()), paired).await.unwrap();
    let sibling = Arc::new(sibling);
    capture(&sibling, "running shoes").await;
    sibling.start_search_upkeep().unwrap();
    assert_eq!(titles(&sibling, "runs").await.len(), 1);

    speak(&owner, "ko").await;
    super::rename::deliver(&owner, &sibling).await;
    until_found(&sibling, "runs", 0).await;
    sibling.shutdown().await;
    owner.close().await.unwrap();
}

/// A snapshot's view writes nothing a search could hold up, so it searches
/// on the connection it has.
#[tokio::test]
async fn a_snapshot_view_searches_on_its_own_connection() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    capture(&core, "Renew the passport").await;
    let id = core.create_snapshot().unwrap().id;
    let view = Core::open_snapshot(cfg(dir.path()), unlock(), &id)
        .await
        .unwrap();
    assert_eq!(titles(&view, "passport").await, ["Renew the passport"]);
    assert_eq!(opened(&view), "unavailable");
}

/// The snapshot at `path`, taken back to what a build before migration 0063
/// left: no vocabulary, no place indexed, the older layout on record, the
/// routine columns 0064 drops, and nothing a later migration added.
fn age(path: &std::path::Path) {
    let db = Db::open(path, &VaultRootKey::from_bytes([1u8; 32])).unwrap();
    db.conn()
        .execute_batch(crate::test_support::UNDO_0066)
        .unwrap();
    db.conn()
        .execute_batch(
            "DROP TABLE stream_key_holders;
             DROP TABLE stream_key_origins;
             DROP TABLE stream_key_revocations;
             DROP TABLE stream_key_identities;
             DROP TABLE shut_out_identities;
             DROP TABLE stream_key_statements_read;
             DROP VIEW cut_off_devices;
             DROP TABLE replaced_identities;
             DROP TABLE key_requests;
             DROP TABLE identity_choices;
             DROP TABLE paired_here;
             DROP TABLE identity_removals_shown;
             DROP INDEX identity_transitions_by_arrival;
             ALTER TABLE identity_transitions DROP COLUMN arrived;
             ALTER TABLE identity_transitions DROP COLUMN answered;
             ALTER TABLE devices DROP COLUMN first_heard_ms;
             DROP TABLE search_terms;
             ALTER TABLE tasks DROP COLUMN never_stale;
             DROP TABLE pin_repairs;
             DELETE FROM schema_history WHERE storage_v >= 63;
             ALTER TABLE routines ADD COLUMN streak_counter INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE routines ADD COLUMN last_completed_at_ms INTEGER;
             ALTER TABLE routines ADD COLUMN last_completed_at_kind TEXT;
             ALTER TABLE routines ADD COLUMN last_completed_at_tz TEXT;
             ALTER TABLE routines ADD COLUMN last_completed_at_civil TEXT;
             ALTER TABLE routines ADD COLUMN skip_dates BLOB;
             ALTER TABLE routines ADD COLUMN split_from BLOB;
             UPDATE schema_meta SET storage_v = 62;
             UPDATE search_meta SET index_v = 1;
             DELETE FROM search_words WHERE rowid IN
                 (SELECT doc FROM search_docs WHERE kind = 'place');
             DELETE FROM search_tri WHERE rowid IN
                 (SELECT doc FROM search_docs WHERE kind = 'place');
             DELETE FROM search_docs WHERE kind = 'place';
             PRAGMA journal_mode = DELETE;",
        )
        .unwrap();
}

/// A snapshot an older build took is searched as the vault is: the temporary
/// copy it is read through is indexed by its first search, and the snapshot
/// itself is not written.
#[tokio::test]
async fn a_snapshot_from_before_the_index_changed_is_indexed_to_be_searched() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    capture(&core, "Renew the passport").await;
    core.submit(Command::CreatePlace(sunrise_domain::PlaceDraft {
        name: "Passport office".into(),
        lat_e7: 437_000_000,
        lon_e7: -794_000_000,
        radius_m: 150,
        address_label: None,
    }))
    .await
    .unwrap();
    let snap = core.create_snapshot().unwrap();
    age(&snap.path);
    let before = std::fs::read(&snap.path).unwrap();

    let view = Core::open_snapshot(cfg(dir.path()), unlock(), &snap.id)
        .await
        .unwrap();
    let indexed = |view: &Core| -> i64 {
        view.db
            .lock()
            .conn()
            .query_row("SELECT count(*) FROM search_terms", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(indexed(&view), 0, "a view nobody searches pays nothing");
    let found = view
        .query(Query::SearchGrouped {
            text: "pasport".into(),
            now_ms: 1_700_000_000_000,
            prefix: false,
            per_group: None,
        })
        .await
        .unwrap();
    let QueryResult::Search(found) = found else {
        panic!("{found:?}");
    };
    let names: Vec<&str> = found
        .groups
        .iter()
        .flat_map(|g| g.hits.iter().map(|h| h.title.text.as_str()))
        .collect();
    assert_eq!(names, ["Renew the passport", "Passport office"]);
    assert!(indexed(&view) > 0);
    // Which leaves the view as read-only as it was.
    assert!(view
        .db
        .lock()
        .conn()
        .execute_batch("DELETE FROM search_terms")
        .is_err());
    view.close().await.unwrap();
    assert_eq!(std::fs::read(&snap.path).unwrap(), before);
}

/// Every `ev` field the events emitted on this thread carried, while the
/// guard lives.
#[derive(Clone)]
struct EvLog(Arc<PLMutex<Vec<String>>>);

impl Default for EvLog {
    /// The capture pins the interest cache of `tracing` first: without that, a
    /// callsite another test's thread reached with nobody listening stays cached
    /// as one that nobody wants, and this log misses its events.
    fn default() -> Self {
        let _ = sunrise_log::test_util::events_emitted_by(|| {});
        Self(Arc::default())
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for EvLog {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Ev<'a>(&'a mut Vec<String>);
        impl tracing::field::Visit for Ev<'_> {
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                if field.name() == "ev" {
                    self.0.push(value.to_owned());
                }
            }
            fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
        }
        event.record(&mut Ev(&mut self.0.lock()));
    }
}

/// Search `core` twice, writing between, and return how many times it logged
/// that the second connection could not be opened.
async fn failures_logged_by_two_searches(core: &Core) -> usize {
    use tracing_subscriber::layer::SubscriberExt as _;
    let log = EvLog::default();
    let guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(log.clone()));
    assert_eq!(titles(core, "pasport").await, ["Renew the passport"]);
    assert_eq!(opened(core), "unavailable");
    capture(core, "Post the passport form").await;
    assert_eq!(titles(core, "passport").await.len(), 2);
    assert_eq!(opened(core), "unavailable", "not tried again");
    drop(guard);
    let n = log
        .0
        .lock()
        .iter()
        .filter(|ev| *ev == "core.search.reader_failed")
        .count();
    n
}

/// A vault whose file does not open a second time is still searched, on the
/// connection it has, and says so once.
#[tokio::test]
async fn a_search_answers_where_a_second_connection_cannot_be_opened() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    capture(&core, "Renew the passport").await;
    core.cfg.vault_dir = dir.path().join("nothing-here");
    assert_eq!(failures_logged_by_two_searches(&core).await, 1);
}

/// Out of WAL mode a second connection would wait for the writes, so there is
/// none. That is no failure, and nothing is logged.
#[tokio::test]
async fn a_search_shares_the_connection_of_a_vault_not_in_wal_mode() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    capture(&core, "Renew the passport").await;
    let mode: String = core
        .db
        .lock()
        .conn()
        .query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    assert_eq!(failures_logged_by_two_searches(&core).await, 0);
    core.close().await.unwrap();
}

/// `Core::open` writes both search indexes from the rows when the vault has
/// no record of them, as the first open after migration 0040 finds it, and
/// `Core::reindex_search` re-tokenizes the word index when the content
/// language changes (ADR-0052 §6).
#[tokio::test]
async fn open_builds_the_search_indexes_and_a_language_change_reindexes_them() {
    use sunrise_domain::{PrefTarget, PrefValue, TaskDraft};
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    for title in ["running shoes", "東京出張"] {
        core.submit(Command::CreateTask(TaskDraft {
            title: title.into(),
            ..Default::default()
        }))
        .await
        .unwrap();
    }
    core.close().await.unwrap();
    // What an open after migration 0040 finds: empty indexes, no record.
    {
        let db = Db::open(
            &dir.path().join("vault.db"),
            &VaultRootKey::from_bytes([1u8; 32]),
        )
        .unwrap();
        db.conn()
            .execute_batch(
                "DELETE FROM search_meta; DELETE FROM search_docs;
                 DELETE FROM search_words; DELETE FROM search_tri;
                 DELETE FROM search_terms;",
            )
            .unwrap();
    }
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let found = |core: &Core, q: &str| {
        let db = core.db.lock();
        match core
            .engine
            .query(
                &db,
                Query::Search {
                    text: q.into(),
                    limit: 10,
                    prefix: false,
                },
            )
            .unwrap()
        {
            QueryResult::Tasks(t) => t.len(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(found(&core, "東京"), 1, "rebuilt from the rows at open");
    assert_eq!(found(&core, "runs"), 1, "English stems");
    let step = core.reindex_search().await.unwrap();
    assert!(step.finished && step.copied == 2, "{step:?}");
    core.submit(Command::SetPreference {
        key: "search.content_language".into(),
        value: PrefValue::Text("ko".into()),
        target: PrefTarget::Vault,
    })
    .await
    .unwrap();
    let step = core.reindex_search().await.unwrap();
    assert!(step.finished, "{step:?}");
    assert_eq!(found(&core, "runs"), 0, "Korean does not stem");
    assert_eq!(found(&core, "東京"), 1);
    core.close().await.unwrap();
}
