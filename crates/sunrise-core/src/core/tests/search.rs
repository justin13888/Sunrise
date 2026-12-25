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

/// The vault's connection is held by the test itself while it searches, on the
/// same thread: a search that needed it would never return.
#[tokio::test]
// The guard is the point: the searches below run while the vault is held.
#[allow(clippy::await_holding_lock)]
async fn a_search_answers_while_a_write_holds_the_vault() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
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
    assert_eq!(titles(&core, "passport").await, ["Renew the passport"]);
    let grouped = core
        .query(Query::SearchGrouped {
            text: "pasport".into(),
            now_ms: 1_700_000_000_000,
            prefix: true,
            per_group: None,
        })
        .await
        .unwrap();
    assert!(matches!(grouped, QueryResult::Search(r) if r.groups[0].total == 1));
    let saved = core.query(Query::SavedView(view)).await.unwrap();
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
    core.close().await.unwrap();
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
    assert_eq!(opened(&view), "unopened");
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
