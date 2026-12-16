//! What `Core::open` records in the vault's `schema_history`: the commit the
//! config names, at the injected clock's time.

use super::*;

/// The migrations a vault holds a record of, as `(storage_v, at, commit)`.
fn history(core: &Core) -> Vec<(u32, u64, String)> {
    core.db
        .lock()
        .migration_history()
        .unwrap()
        .into_iter()
        .map(|r| (r.storage_v, r.applied_at_ms, r.commit))
        .collect()
}

#[tokio::test]
async fn an_open_that_migrates_records_the_build_and_the_clock() {
    let dir = tempfile::tempdir().unwrap();
    let commit = "0123456789abcdef0123456789abcdef01234567-dirty";
    let core = Core::open(cfg(dir.path()).with_build_commit(commit), unlock())
        .await
        .unwrap();
    let rows = history(&core);
    assert_eq!(rows.len(), sunrise_storage::MIGRATIONS.len());
    assert!(
        rows.iter()
            .all(|(_, at, c)| *at == 1_700_000_000_000 && c == commit),
        "{rows:?}"
    );
    core.close().await.unwrap();

    // A current vault migrates nothing, so the next build records nothing.
    let core = Core::open(cfg(dir.path()).with_build_commit("another"), unlock())
        .await
        .unwrap();
    assert_eq!(history(&core), rows);
    core.close().await.unwrap();
}

#[tokio::test]
async fn a_config_that_names_no_commit_records_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    assert!(history(&core).iter().all(|(_, _, c)| c == "unknown"));
    core.close().await.unwrap();
}
