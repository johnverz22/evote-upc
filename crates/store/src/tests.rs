use election_core::audit::{ChainError, GENESIS_HASH};
use roll::Voter;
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

fn test_voter(number: usize) -> Voter {
    Voter {
        first_name: format!("Voter{number}"),
        middle_name: None,
        last_name: "Example".into(),
        license_number: format!("L-{number:04}"),
        birth_date: "1980-01-01".into(),
        sex: "F".into(),
        district: "North".into(),
        section: "One".into(),
        license_level: None,
    }
}

async fn draft_election(dir: &Path) -> i64 {
    let mut conn = raw(dir, MAIN_DB).await;
    conn.execute("INSERT INTO districts (name) VALUES ('North')")
        .await
        .unwrap();
    conn.execute("INSERT INTO sections (district_id, name) VALUES (1, 'One')")
        .await
        .unwrap();
    conn.execute(
        "INSERT INTO elections (name, date, scope_kind) VALUES ('Test', '2026-01-01', 'national')",
    )
    .await
    .unwrap();
    1
}

#[tokio::test]
async fn thousand_row_import_is_atomic_and_frozen_after_opening() {
    let (dir, store) = open_temp().await;
    let election_id = draft_election(dir.path()).await;
    let rows: Vec<_> = (0..1000).map(test_voter).collect();
    assert_eq!(
        store
            .commit_roll(election_id, rows.clone(), false, false)
            .await
            .unwrap(),
        (1000, 0)
    );
    assert_eq!(store.roll_voters(election_id).await.unwrap().len(), 1000);

    let mut invalid = test_voter(1001);
    invalid.birth_date = "not-a-date".into();
    assert!(matches!(
        store
            .commit_roll(election_id, vec![test_voter(1000), invalid], false, false)
            .await,
        Err(StoreError::InvalidRollRow { row: 3, .. })
    ));
    assert_eq!(store.roll_voters(election_id).await.unwrap().len(), 1000);

    store.start_registration(election_id).await.unwrap();
    store
        .add_roll_voter(election_id, test_voter(1001))
        .await
        .unwrap();
    let expected = roll::roll_hash(&store.roll_voters(election_id).await.unwrap());
    assert_eq!(store.freeze_roll(election_id).await.unwrap(), expected);
    assert!(matches!(
        store.add_roll_voter(election_id, test_voter(1002)).await,
        Err(StoreError::FrozenRoll)
    ));
}

#[tokio::test]
async fn election_scope_and_registration_transition_are_validated_and_audited() {
    let (_dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    store.create_section("North", "One").await.unwrap();
    let event_id = store
        .create_election(
            "Annual meeting",
            "2026-12-05",
            ElectionScope::Section {
                district: "North".into(),
                section: "One".into(),
            },
        )
        .await
        .unwrap();
    let events = store.elections().await.unwrap();
    assert_eq!(events[0].scope, "Section: North / One");
    assert_eq!(events[0].status, "draft");
    store.start_registration(event_id).await.unwrap();
    assert!(matches!(
        store.start_registration(event_id).await,
        Err(StoreError::ElectionState)
    ));
    assert!(matches!(
        store
            .create_election("Bad date", "2026-02-30", ElectionScope::National)
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(store.verify_audit_chain().await.unwrap(), 2);
}

#[tokio::test]
async fn managed_license_level_cannot_be_removed_while_used() {
    let (dir, store) = open_temp().await;
    let election_id = draft_election(dir.path()).await;
    store.create_license_level("Local").await.unwrap();
    let mut voter = test_voter(5);
    voter.license_level = Some("Local".into());
    store.add_roll_voter(election_id, voter).await.unwrap();
    assert!(matches!(
        store.remove_license_level("Local").await,
        Err(StoreError::LicenseLevelInUse)
    ));
}

#[tokio::test]
async fn managed_license_levels_can_be_renamed_and_reordered() {
    let (_dir, store) = open_temp().await;
    store.create_license_level("Local").await.unwrap();
    store.create_license_level("Senior").await.unwrap();
    store.rename_license_level("Local", "Basic").await.unwrap();
    store
        .reorder_license_levels(vec!["Senior".into(), "Basic".into()])
        .await
        .unwrap();
    assert_eq!(
        store.roll_reference_data().await.unwrap().license_levels,
        ["Senior", "Basic"]
    );
    assert!(matches!(
        store.reorder_license_levels(vec!["Senior".into()]).await,
        Err(StoreError::InvalidReference(_))
    ));
}

#[tokio::test]
async fn managed_reference_names_are_unique_without_case_sensitivity() {
    let (_dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    assert!(matches!(
        store.create_district("north").await,
        Err(StoreError::InvalidReference(_))
    ));
    store.create_section("North", "One").await.unwrap();
    assert!(matches!(
        store.create_section("North", "one").await,
        Err(StoreError::InvalidReference(_))
    ));
    store.create_license_level("Local").await.unwrap();
    assert!(matches!(
        store.create_license_level("local").await,
        Err(StoreError::InvalidReference(_))
    ));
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

    // ballots.db must never gain a foreign key: its rows carry no voter link.
    let mut ballots = raw(dir.path(), BALLOTS_DB).await;
    let ballot_refs: Vec<(String,)> = sqlx::query_as(
        "SELECT m.name FROM sqlite_master m, pragma_foreign_key_list(m.name) f WHERE m.type = 'table'",
    )
    .fetch_all(&mut ballots)
    .await
    .unwrap();
    assert!(ballot_refs.is_empty());

    // main.db may use foreign keys between its own tables. SQLite cannot
    // express a cross-file reference, so the only way a link to ballots.db
    // could appear is a foreign key whose target does not resolve locally.
    let mut main = raw(dir.path(), MAIN_DB).await;
    let dangling: Vec<(String, String)> = sqlx::query_as(
        "SELECT m.name, f.\"table\" FROM sqlite_master m, pragma_foreign_key_list(m.name) f
         WHERE m.type = 'table'
           AND f.\"table\" NOT IN (SELECT name FROM sqlite_master WHERE type = 'table')",
    )
    .fetch_all(&mut main)
    .await
    .unwrap();
    assert!(
        dangling.is_empty(),
        "foreign keys escape main.db: {dangling:?}"
    );
}

#[tokio::test]
async fn audit_entries_carry_a_time() {
    let (_dir, store) = open_temp().await;
    let entry = store
        .append_audit("system", "app_start", "one")
        .await
        .unwrap();
    assert_eq!(entry.at.len(), 24);
    assert!(entry.at.ends_with('Z'));
    assert_eq!(store.audit_entries().await.unwrap()[0].at, entry.at);
}

#[tokio::test]
async fn editing_the_time_is_detected() {
    let (dir, store) = open_temp().await;
    store
        .append_audit("system", "app_start", "one")
        .await
        .unwrap();
    let mut conn = raw(dir.path(), MAIN_DB).await;
    conn.execute("DROP TRIGGER audit_log_no_update")
        .await
        .unwrap();
    conn.execute("UPDATE audit_log SET at = '2000-01-01T00:00:00.000Z'")
        .await
        .unwrap();
    let error = store.verify_audit_chain().await.unwrap_err();
    assert!(matches!(
        error,
        StoreError::AuditChain(ChainError::BadHash { id: 1 })
    ));
}

#[tokio::test]
async fn main_db_has_every_planned_table() {
    let (dir, _store) = open_temp().await;
    let mut conn = raw(dir.path(), MAIN_DB).await;
    let tables: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '_sqlx_%' ORDER BY name",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let tables: Vec<_> = tables.into_iter().map(|(name,)| name).collect();
    assert_eq!(
        tables,
        [
            "approvals",
            "audit_log",
            "departments",
            "devices",
            "districts",
            "elections",
            "license_levels",
            "nominees",
            "operator",
            "participation",
            "position_sessions",
            "positions",
            "sections",
            "settings",
            "tallies",
            "vacancies",
            "voter_corrections",
            "voters",
        ]
    );
}

#[tokio::test]
async fn participation_has_no_time_and_is_append_only() {
    let (dir, _store) = open_temp().await;
    let mut conn = raw(dir.path(), MAIN_DB).await;
    let columns: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM pragma_table_info('participation') ORDER BY cid")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    let columns: Vec<_> = columns.into_iter().map(|(name,)| name).collect();
    assert_eq!(
        columns,
        ["voter_id", "position_session_id", "receipt_stamp"]
    );
    assert!(
        conn.execute("SELECT rowid FROM participation")
            .await
            .is_err()
    );

    // The raw connection has foreign keys off, so no parent rows are needed.
    conn.execute("INSERT INTO participation VALUES (1, 1, 'r1')")
        .await
        .unwrap();
    let duplicate = conn
        .execute("INSERT INTO participation VALUES (1, 1, 'r2')")
        .await;
    assert!(duplicate.unwrap_err().to_string().contains("UNIQUE"));
    let update = conn
        .execute("UPDATE participation SET receipt_stamp = 'x'")
        .await;
    assert!(update.unwrap_err().to_string().contains("append-only"));
    let delete = conn.execute("DELETE FROM participation").await;
    assert!(delete.unwrap_err().to_string().contains("append-only"));
}

#[tokio::test]
async fn corrections_are_decided_once_and_never_deleted() {
    let (dir, _store) = open_temp().await;
    let mut conn = raw(dir.path(), MAIN_DB).await;
    conn.execute(
        "INSERT INTO voter_corrections (voter_id, field, old_value, new_value) VALUES (1, 'last_name', 'Cruz', 'Dela Cruz')",
    )
    .await
    .unwrap();

    let rewrite = conn
        .execute("UPDATE voter_corrections SET new_value = 'Other'")
        .await;
    assert!(rewrite.unwrap_err().to_string().contains("append-only"));
    conn.execute(
        "UPDATE voter_corrections SET status = 'approved', decided_at = '2026-01-01T00:00:00.000Z'",
    )
    .await
    .unwrap();
    let redecide = conn
        .execute("UPDATE voter_corrections SET status = 'rejected'")
        .await;
    assert!(redecide.unwrap_err().to_string().contains("append-only"));
    let delete = conn.execute("DELETE FROM voter_corrections").await;
    assert!(delete.unwrap_err().to_string().contains("append-only"));
}

#[tokio::test]
async fn only_one_position_session_is_open() {
    let (dir, _store) = open_temp().await;
    let mut conn = raw(dir.path(), MAIN_DB).await;
    let open = "INSERT INTO position_sessions (position_id, stage, opened_at, deadline, duration_seconds) VALUES (1, 1, 'a', 'b', 60)";
    conn.execute(open).await.unwrap();
    let second = conn.execute(open).await;
    assert!(second.unwrap_err().to_string().contains("UNIQUE"));
    conn.execute("UPDATE position_sessions SET closed_at = 'c'")
        .await
        .unwrap();
    conn.execute(open).await.unwrap();
}

#[tokio::test]
async fn settings_have_defaults() {
    let (dir, _store) = open_temp().await;
    let mut conn = raw(dir.path(), MAIN_DB).await;
    let settings: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM settings ORDER BY key")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    assert_eq!(
        settings,
        [
            ("approve_enrollments".to_owned(), "false".to_owned()),
            ("s1_default_seconds".to_owned(), "60".to_owned()),
            ("s2_default_seconds".to_owned(), "60".to_owned()),
        ]
    );
}

#[tokio::test]
async fn first_operator_is_created_once_with_an_audit_entry() {
    let (_dir, store) = open_temp().await;
    let id = store
        .create_operator(" admin ", "$argon2id$stub", &[1, 2, 3])
        .await
        .unwrap();
    assert_eq!(id, 1);
    let second = store.create_operator("other", "$argon2id$stub", &[4]).await;
    assert!(matches!(second, Err(crate::StoreError::OperatorExists)));
    let entries = store.audit_entries().await.unwrap();
    let created: Vec<_> = entries
        .iter()
        .filter(|entry| entry.action == "operator_created")
        .collect();
    assert_eq!(created.len(), 1);
    assert!(!created[0].detail.contains("argon2"));
    assert_eq!(store.verify_audit_chain().await.unwrap(), entries.len());
}
