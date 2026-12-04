use election_core::audit::{ChainError, GENESIS_HASH};
use sqlx::{Connection, Executor, SqliteConnection};

use super::*;

async fn open_temp() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    (dir, store)
}

/// A direct connection that bypasses the writer, to attack the files the way a
/// careless tool or a tamperer would.
async fn raw(dir: &Path, file: &str) -> SqliteConnection {
    SqliteConnection::connect_with(&options(&dir.join(file), false))
        .await
        .unwrap()
}

#[tokio::test]
async fn fresh_store_has_a_valid_empty_chain() {
    let (_dir, store) = open_temp().await;
    assert_eq!(store.verify_audit_chain().await.unwrap(), 0);
}

#[tokio::test]
async fn entries_chain_from_genesis_and_verify() {
    let (_dir, store) = open_temp().await;
    let first = store
        .append_audit("system", "app_start", "one")
        .await
        .unwrap();
    let second = store
        .append_audit("operator", "approve", "two")
        .await
        .unwrap();
    assert_eq!(first.prev_hash, GENESIS_HASH);
    assert_eq!(second.prev_hash, first.hash);
    assert_eq!(store.verify_audit_chain().await.unwrap(), 2);
    assert_eq!(store.audit_entries().await.unwrap(), vec![first, second]);
}

#[tokio::test]
async fn chain_survives_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let first = {
        let store = Store::open(dir.path()).await.unwrap();
        store
            .append_audit("system", "app_start", "one")
            .await
            .unwrap()
    };
    let store = Store::open(dir.path()).await.unwrap();
    let second = store
        .append_audit("system", "app_start", "two")
        .await
        .unwrap();
    assert_eq!(second.prev_hash, first.hash);
    assert_eq!(store.verify_audit_chain().await.unwrap(), 2);
}

#[tokio::test]
async fn concurrent_appends_stay_in_one_chain() {
    let (_dir, store) = open_temp().await;
    let tasks: Vec<_> = (0..20)
        .map(|n| {
            let store = store.clone();
            tokio::spawn(async move {
                store
                    .append_audit("system", "tick", &n.to_string())
                    .await
                    .unwrap()
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(store.verify_audit_chain().await.unwrap(), 20);
}

#[tokio::test]
async fn audit_log_rejects_update_and_delete() {
    let (dir, store) = open_temp().await;
    store
        .append_audit("system", "app_start", "one")
        .await
        .unwrap();
    let mut conn = raw(dir.path(), MAIN_DB).await;

    let update = conn.execute("UPDATE audit_log SET detail = 'edited'").await;
    assert!(update.unwrap_err().to_string().contains("append-only"));
    let delete = conn.execute("DELETE FROM audit_log").await;
    assert!(delete.unwrap_err().to_string().contains("append-only"));
    assert_eq!(store.verify_audit_chain().await.unwrap(), 1);
}

#[tokio::test]
async fn tampering_with_the_triggers_removed_is_still_detected() {
    let (dir, store) = open_temp().await;
    store
        .append_audit("system", "app_start", "one")
        .await
        .unwrap();
    store
        .append_audit("system", "app_start", "two")
        .await
        .unwrap();

    let mut conn = raw(dir.path(), MAIN_DB).await;
    conn.execute("DROP TRIGGER audit_log_no_update")
        .await
        .unwrap();
    conn.execute("UPDATE audit_log SET detail = 'edited' WHERE id = 1")
        .await
        .unwrap();

    let error = store.verify_audit_chain().await.unwrap_err();
    assert!(matches!(
        error,
        StoreError::AuditChain(ChainError::BadHash { id: 1 })
    ));
}

#[tokio::test]
async fn ballots_reject_update_and_delete() {
    let (dir, _store) = open_temp().await;
    let mut conn = raw(dir.path(), BALLOTS_DB).await;
    conn.execute("INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash) VALUES (randomblob(16), 1, x'00', x'01')")
        .await
        .unwrap();

    let update = conn
        .execute("UPDATE ballots SET position_session_id = 2")
        .await;
    assert!(update.unwrap_err().to_string().contains("append-only"));
    let delete = conn.execute("DELETE FROM ballots").await;
    assert!(delete.unwrap_err().to_string().contains("append-only"));
}

#[tokio::test]
async fn ballots_table_has_no_voter_time_or_sequence_column() {
    let (dir, _store) = open_temp().await;
    let mut conn = raw(dir.path(), BALLOTS_DB).await;
    let columns: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM pragma_table_info('ballots') ORDER BY cid")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    let columns: Vec<_> = columns.into_iter().map(|(name,)| name).collect();
    assert_eq!(
        columns,
        [
            "id",
            "position_session_id",
            "sealed_payload",
            "inclusion_hash"
        ]
    );

    // WITHOUT ROWID: there is no hidden insertion order to read back.
    let rowid = conn.execute("SELECT rowid FROM ballots").await;
    assert!(rowid.is_err());
}

#[tokio::test]
async fn the_two_databases_do_not_reference_each_other() {
    let (dir, _store) = open_temp().await;
    let mut main = raw(dir.path(), MAIN_DB).await;
    let mut ballots = raw(dir.path(), BALLOTS_DB).await;
    for conn in [&mut main, &mut ballots] {
        let references: Vec<(String,)> = sqlx::query_as(
            "SELECT m.name FROM sqlite_master m, pragma_foreign_key_list(m.name) f WHERE m.type = 'table'",
        )
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        assert!(references.is_empty());
    }
}
