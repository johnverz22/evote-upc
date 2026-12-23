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
        Err(StoreError::ReferenceExists)
    ));
    store.create_section("North", "One").await.unwrap();
    assert!(matches!(
        store.create_section("North", "one").await,
        Err(StoreError::ReferenceExists)
    ));
    store.create_license_level("Local").await.unwrap();
    assert!(matches!(
        store.create_license_level("local").await,
        Err(StoreError::ReferenceExists)
    ));
    // Renaming onto an existing name is the same conflict.
    assert!(matches!(
        store.rename_district("North", "north").await,
        Err(StoreError::ReferenceExists)
    ));
    assert!(matches!(
        store.rename_section("North", "One", "one").await,
        Err(StoreError::ReferenceExists)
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
async fn saving_the_roll_auto_picks_the_qualified_voters_of_each_position() {
    let (_dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    store.create_district("South").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    store.create_section("South", "Beta").await.unwrap();
    store.create_license_level("Elder").await.unwrap();
    let eid = store
        .create_election("Synod", "2026-10-01", ElectionScope::National)
        .await
        .unwrap();

    // A women-only, elder-only position scoped to North/Alpha.
    let pid = store
        .create_position(
            eid,
            crate::PositionInput {
                title: "Alpha Elder Women".into(),
                scope: ElectionScope::Section {
                    district: "North".into(),
                    section: "Alpha".into(),
                },
                min_license_rank: Some(1),
                min_age: Some(60),
                max_age: None,
                sex_rule: "F".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();
    assert!(
        store.nominees(pid).await.unwrap().is_empty(),
        "no roll yet, so no auto nominees"
    );

    let voter = |first: &str,
                 last: &str,
                 license: &str,
                 birth: &str,
                 sex: &str,
                 district: &str,
                 section: &str,
                 level: Option<&str>| roll::Voter {
        first_name: first.into(),
        middle_name: None,
        last_name: last.into(),
        license_number: license.into(),
        birth_date: birth.into(),
        sex: sex.into(),
        district: district.into(),
        section: section.into(),
        license_level: level.map(str::to_owned),
    };
    store
        .commit_roll(
            eid,
            vec![
                // Qualifies: elder woman in scope with a license.
                voter(
                    "Ada",
                    "Alpha",
                    "A-1",
                    "1950-01-01",
                    "F",
                    "North",
                    "Alpha",
                    Some("Elder"),
                ),
                // Too young.
                voter(
                    "Young",
                    "Alpha",
                    "A-2",
                    "1990-01-01",
                    "F",
                    "North",
                    "Alpha",
                    Some("Elder"),
                ),
                // Wrong sex.
                voter(
                    "Man",
                    "Alpha",
                    "A-3",
                    "1950-01-01",
                    "M",
                    "North",
                    "Alpha",
                    Some("Elder"),
                ),
                // Out of scope.
                voter(
                    "Bee",
                    "Beta",
                    "B-1",
                    "1950-01-01",
                    "F",
                    "South",
                    "Beta",
                    Some("Elder"),
                ),
            ],
            false,
            false,
        )
        .await
        .unwrap();

    let nominees = store.nominees(pid).await.unwrap();
    assert_eq!(nominees.len(), 1);
    assert_eq!(nominees[0].display_name, "Ada Alpha");
    assert!(nominees[0].qualified);
    assert_eq!(audit_count(&store, "auto_nominees_synced").await, 1);
    store.mark_position_ready(pid).await.unwrap();

    // The operator removes the auto nominee; later saves do not add her back.
    store.remove_nominee(nominees[0].id).await.unwrap();
    store
        .add_roll_voter(
            eid,
            voter(
                "Cyd",
                "Alpha",
                "A-4",
                "1950-01-01",
                "F",
                "North",
                "Alpha",
                Some("Elder"),
            ),
        )
        .await
        .unwrap();
    let names: Vec<String> = store
        .nominees(pid)
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.display_name)
        .collect();
    assert_eq!(names, ["Cyd Alpha"]);

    // A manual exception nominee is never touched by the sync.
    let beth = store
        .find_voter_by_license(eid, "A-2")
        .await
        .unwrap()
        .unwrap();
    store
        .add_roll_nominee(pid, beth.id, Some("Board waiver"))
        .await
        .unwrap();
    store
        .update_position(
            pid,
            crate::PositionInput {
                title: "Alpha Elder Women".into(),
                scope: ElectionScope::Section {
                    district: "North".into(),
                    section: "Alpha".into(),
                },
                min_license_rank: Some(1),
                min_age: Some(30),
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();
    let names: Vec<String> = store
        .nominees(pid)
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.display_name)
        .collect();
    // Young Alpha now qualifies and is auto-picked; the manual exception row
    // stays exactly once; the removed Ada stays out.
    assert!(names.contains(&"Young Alpha".to_owned()));
    assert_eq!(names.iter().filter(|n| *n == "Young Alpha").count(), 1);
    assert!(!names.contains(&"Ada Alpha".to_owned()));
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
            "auto_nominee_opt_outs",
            "devices",
            "districts",
            "elections",
            "evidence_packages",
            "license_levels",
            "nominees",
            "operator",
            "participation",
            "position_sessions",
            "positions",
            "sections",
            "session_ballot_keys",
            "session_private_keys",
            "settings",
            "tallies",
            "vacancies",
            "voter_corrections",
            "voters",
        ]
    );
}

#[tokio::test]
async fn ballot_key_rows_are_write_once() {
    let (dir, _store) = open_temp().await;
    let mut conn = raw(dir.path(), MAIN_DB).await;
    // Invented rows with no session behind them; only the triggers are on test.
    for sql in [
        "PRAGMA foreign_keys = OFF",
        "INSERT INTO session_ballot_keys VALUES (1, zeroblob(32))",
        "INSERT INTO session_private_keys VALUES (1, zeroblob(32))",
    ] {
        sqlx::query(sql).execute(&mut conn).await.unwrap();
    }
    for sql in [
        "UPDATE session_ballot_keys SET public_key = randomblob(32)",
        "DELETE FROM session_ballot_keys",
        "UPDATE session_private_keys SET private_key = randomblob(32)",
    ] {
        let error = sqlx::query(sql).execute(&mut conn).await.unwrap_err();
        assert!(error.to_string().contains("write-once"), "{sql}: {error}");
    }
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
    assert_eq!(columns, ["voter_id", "position_session_id"]);
    assert!(
        conn.execute("SELECT rowid FROM participation")
            .await
            .is_err()
    );

    // The raw connection has foreign keys off, so no parent rows are needed.
    conn.execute("INSERT INTO participation VALUES (1, 1)")
        .await
        .unwrap();
    let duplicate = conn
        .execute("INSERT INTO participation VALUES (1, 1)")
        .await;
    assert!(duplicate.unwrap_err().to_string().contains("UNIQUE"));
    let update = conn.execute("UPDATE participation SET voter_id = 2").await;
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
        .create_operator(" admin ", "$argon2id$stub")
        .await
        .unwrap();
    assert_eq!(id, 1);
    let second = store.create_operator("other", "$argon2id$stub").await;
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

#[tokio::test]
async fn reset_operator_replaces_the_credentials_and_audits_it() {
    let (_dir, store) = open_temp().await;
    store
        .create_operator("admin", "$argon2id$old")
        .await
        .unwrap();

    store
        .reset_operator("operator", "$argon2id$new")
        .await
        .unwrap();
    let operator = store.operator().await.unwrap().unwrap();
    assert_eq!(operator.username, "operator");
    assert_eq!(operator.password_hash, "$argon2id$new");

    let entries = store.audit_entries().await.unwrap();
    assert_eq!(
        entries
            .iter()
            .filter(|entry| entry.action == "operator_reset")
            .count(),
        1
    );
    assert_eq!(store.verify_audit_chain().await.unwrap(), entries.len());

    // A fresh store has no account to reset.
    let (_dir2, empty) = open_temp().await;
    assert!(matches!(
        empty.reset_operator("admin", "$argon2id$x").await,
        Err(crate::StoreError::OperatorMissing)
    ));
}

#[tokio::test]
async fn positions_validate_scope_rules_reorder_and_session_lock() {
    let (dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    store.create_district("South").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    store.create_section("South", "Beta").await.unwrap();
    store.create_license_level("Local").await.unwrap();

    let nat_id = store
        .create_election("National Assembly", "2026-09-01", ElectionScope::National)
        .await
        .unwrap();
    let north_id = store
        .create_election(
            "North Assembly",
            "2026-09-02",
            ElectionScope::District("North".into()),
        )
        .await
        .unwrap();

    // Section position inside a national event is allowed.
    let p1 = store
        .create_position(
            nat_id,
            crate::PositionInput {
                title: "Alpha Rep".into(),
                scope: ElectionScope::Section {
                    district: "North".into(),
                    section: "Alpha".into(),
                },
                min_license_rank: Some(1),
                min_age: Some(21),
                max_age: Some(65),
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();

    // Bad rules: min_age > max_age refused.
    let bad_age = store
        .create_position(
            nat_id,
            crate::PositionInput {
                title: "Invalid Age".into(),
                scope: ElectionScope::National,
                min_license_rank: None,
                min_age: Some(40),
                max_age: Some(30),
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(bad_age, crate::StoreError::InvalidPositionRule(_)));

    // Out-of-scope: South/Beta inside North district event is refused.
    let out_of_scope = store
        .create_position(
            north_id,
            crate::PositionInput {
                title: "Beta Rep".into(),
                scope: ElectionScope::Section {
                    district: "South".into(),
                    section: "Beta".into(),
                },
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(
        out_of_scope,
        crate::StoreError::PositionOutOfScope
    ));

    // National position inside North district event is refused.
    let nat_in_dist = store
        .create_position(
            north_id,
            crate::PositionInput {
                title: "National Rep".into(),
                scope: ElectionScope::National,
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(nat_in_dist, crate::StoreError::PositionOutOfScope));

    // Add second position and reorder.
    let p2 = store
        .create_position(
            nat_id,
            crate::PositionInput {
                title: "President".into(),
                scope: ElectionScope::National,
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 90,
                s2_seconds: 90,
            },
        )
        .await
        .unwrap();
    store.reorder_positions(nat_id, vec![p2, p1]).await.unwrap();
    let listed = store.positions(nat_id).await.unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|p| (p.id, p.state.as_str()))
            .collect::<Vec<_>>(),
        vec![(p2, "draft"), (p1, "draft")]
    );

    // Simulate a started session on p1; editing p1 must now be refused.
    let mut conn = raw(dir.path(), MAIN_DB).await;
    sqlx::query(
        "INSERT INTO position_sessions (position_id, stage, opened_at, deadline, duration_seconds)
         VALUES (?, 1, '2026-09-01T09:00:00Z', '2026-09-01T09:01:00Z', 60)",
    )
    .bind(p1)
    .execute(&mut conn)
    .await
    .unwrap();

    let locked = store
        .update_position(
            p1,
            crate::PositionInput {
                title: "Edited After Session".into(),
                scope: ElectionScope::National,
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(locked, crate::StoreError::PositionSessionStarted));
}

#[tokio::test]
async fn nominees_rules_exceptions_outside_duplicates_and_section_in_national() {
    let (_dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    store.create_district("South").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    store.create_section("South", "Beta").await.unwrap();
    store.create_license_level("Local").await.unwrap();
    store.create_license_level("General").await.unwrap();

    let eid = store
        .create_election("National", "2026-10-01", ElectionScope::National)
        .await
        .unwrap();

    // Add 5 voters:
    // 1. Alpha, General (rank 2), 35yo, F -> qualifies for all rules below.
    // 2. Alpha, Local (rank 1), 35yo, F -> LicenseRankTooLow.
    // 3. Alpha, no license, 19yo, M -> MissingLicenseLevel, YoungerThanMinimum, SexDoesNotMatch.
    // 4. Alpha, General, 75yo, F -> OlderThanMaximum.
    // 5. Beta (South), General, 35yo, F -> outside North/Alpha section!
    let voters = vec![
        roll::Voter {
            first_name: "Alice".into(),
            middle_name: None,
            last_name: "Alpha".into(),
            license_number: "LIC-1".into(),
            birth_date: "1991-01-01".into(),
            sex: "F".into(),
            district: "North".into(),
            section: "Alpha".into(),
            license_level: Some("General".into()),
        },
        roll::Voter {
            first_name: "Beth".into(),
            middle_name: None,
            last_name: "LowRank".into(),
            license_number: "LIC-2".into(),
            birth_date: "1991-01-01".into(),
            sex: "F".into(),
            district: "North".into(),
            section: "Alpha".into(),
            license_level: Some("Local".into()),
        },
        roll::Voter {
            first_name: "Carl".into(),
            middle_name: None,
            last_name: "Young".into(),
            license_number: "LIC-3".into(),
            birth_date: "2007-01-01".into(),
            sex: "M".into(),
            district: "North".into(),
            section: "Alpha".into(),
            license_level: None,
        },
        roll::Voter {
            first_name: "Dora".into(),
            middle_name: None,
            last_name: "Senior".into(),
            license_number: "LIC-4".into(),
            birth_date: "1950-01-01".into(),
            sex: "F".into(),
            district: "North".into(),
            section: "Alpha".into(),
            license_level: Some("General".into()),
        },
        roll::Voter {
            first_name: "Eve".into(),
            middle_name: None,
            last_name: "Beta".into(),
            license_number: "LIC-5".into(),
            birth_date: "1991-01-01".into(),
            sex: "F".into(),
            district: "South".into(),
            section: "Beta".into(),
            license_level: Some("General".into()),
        },
    ];
    store.commit_roll(eid, voters, false, false).await.unwrap();

    // Section position inside national event: min rank 2, age 25..=65, sex F.
    let pid = store
        .create_position(
            eid,
            crate::PositionInput {
                title: "Alpha Women Lead".into(),
                scope: ElectionScope::Section {
                    district: "North".into(),
                    section: "Alpha".into(),
                },
                min_license_rank: Some(2),
                min_age: Some(25),
                max_age: Some(65),
                sex_rule: "F".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();

    // Eligible nominee list must exclude Eve (South/Beta) and show exact failed reasons for Alpha voters.
    let eligible = store.eligible_roll_voters_for_position(pid).await.unwrap();
    assert_eq!(eligible.len(), 4);
    assert!(!eligible.iter().any(|v| v.license_number == "LIC-5"));

    // The single-voter check (M6.3) agrees with the roll query for everyone on
    // the roll, and refuses an out-of-scope voter and an unknown id.
    for voter in &eligible {
        assert!(
            store.voter_in_position_scope(pid, voter.id).await.unwrap(),
            "{}",
            voter.license_number
        );
    }
    let (eve_id,): (i64,) = sqlx::query_as("SELECT id FROM voters WHERE license_number = 'LIC-5'")
        .fetch_one(&store.main_read)
        .await
        .unwrap();
    assert!(!store.voter_in_position_scope(pid, eve_id).await.unwrap());
    assert!(!store.voter_in_position_scope(pid, i64::MAX).await.unwrap());

    let alice = eligible
        .iter()
        .find(|v| v.license_number == "LIC-1")
        .unwrap();
    assert!(alice.qualified);
    assert!(alice.qualification_reason.is_none());

    let beth = eligible
        .iter()
        .find(|v| v.license_number == "LIC-2")
        .unwrap();
    assert!(!beth.qualified);
    assert!(
        beth.qualification_reason
            .as_deref()
            .unwrap()
            .contains("license rank 1 is below required 2")
    );

    let carl = eligible
        .iter()
        .find(|v| v.license_number == "LIC-3")
        .unwrap();
    assert!(!carl.qualified);
    let carl_reason = carl.qualification_reason.as_deref().unwrap();
    assert!(carl_reason.contains("missing license level"));
    assert!(carl_reason.contains("below minimum 25"));
    assert!(carl_reason.contains("sex does not match"));

    let dora = eligible
        .iter()
        .find(|v| v.license_number == "LIC-4")
        .unwrap();
    assert!(!dora.qualified);
    assert!(
        dora.qualification_reason
            .as_deref()
            .unwrap()
            .contains("exceeds maximum 65")
    );

    // Cannot mark ready with zero nominees.
    assert!(matches!(
        store.mark_position_ready(pid).await,
        Err(crate::StoreError::NoNominees)
    ));

    // Nominating unqualified voter without exception reason is refused.
    assert!(matches!(
        store.add_roll_nominee(pid, beth.id, None).await,
        Err(crate::StoreError::ExceptionReasonRequired)
    ));

    // Nominating qualified voter Alice succeeds; duplicate is refused; single nominee is unopposed.
    store.add_roll_nominee(pid, alice.id, None).await.unwrap();
    assert!(matches!(
        store.add_roll_nominee(pid, alice.id, None).await,
        Err(crate::StoreError::DuplicateNominee)
    ));
    let pos = store.positions(eid).await.unwrap();
    assert!(pos[0].is_unopposed);

    // Mark ready succeeds with nominees.
    store.mark_position_ready(pid).await.unwrap();
    assert_eq!(store.positions(eid).await.unwrap()[0].state, "ready");

    // Nominating unqualified voter with reason and outside person with reason succeed and are audited.
    store
        .add_roll_nominee(pid, beth.id, Some("Board waiver"))
        .await
        .unwrap();
    assert!(matches!(
        store.add_outside_nominee(pid, "Guest", None, "   ").await,
        Err(crate::StoreError::ExceptionReasonRequired)
    ));
    let out_id = store
        .add_outside_nominee(
            pid,
            "Pastor Guest",
            Some("Visiting"),
            "Invited by committee",
        )
        .await
        .unwrap();
    let nominees = store.nominees(pid).await.unwrap();
    assert_eq!(nominees.len(), 3);
    let outside = nominees.iter().find(|n| n.id == out_id).unwrap();
    assert!(outside.outside_person);
    assert!(outside.voter_id.is_none());
    assert_eq!(
        outside.exception_reason.as_deref(),
        Some("Invited by committee")
    );
    assert!(!store.positions(eid).await.unwrap()[0].is_unopposed);

    let entries = store.audit_entries().await.unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e.action == "nominee_added" && e.detail.contains("Board waiver"))
    );
    assert!(
        entries
            .iter()
            .any(|e| e.action == "nominee_added" && e.detail.contains("Invited by committee"))
    );
}

#[tokio::test]
async fn open_and_close_enforce_transitions_compute_r_and_freeze_roll() {
    let (dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    store.create_district("South").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    store.create_section("North", "Gamma").await.unwrap();
    store.create_section("South", "Beta").await.unwrap();

    let eid = store
        .create_election("National", "2026-10-15", ElectionScope::National)
        .await
        .unwrap();

    // Illegal transition: draft -> open refused.
    assert!(matches!(
        store.open_election(eid, "Too early").await,
        Err(crate::StoreError::ElectionState)
    ));

    store.start_registration(eid).await.unwrap();

    // Illegal transition: registration -> closed refused.
    assert!(matches!(
        store.close_election(eid, "Not open").await,
        Err(crate::StoreError::ElectionState)
    ));

    // Open refused without positions.
    assert!(matches!(
        store.open_election(eid, "No positions").await,
        Err(crate::StoreError::OpenRequirementsNotMet(_))
    ));

    // Add 3 positions: National, District(North), Section(North/Alpha).
    let p_nat = store
        .create_position(
            eid,
            crate::PositionInput {
                title: "Nat".into(),
                scope: ElectionScope::National,
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();
    let p_dist = store
        .create_position(
            eid,
            crate::PositionInput {
                title: "North".into(),
                scope: ElectionScope::District("North".into()),
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();
    let p_sec = store
        .create_position(
            eid,
            crate::PositionInput {
                title: "Alpha".into(),
                scope: ElectionScope::Section {
                    district: "North".into(),
                    section: "Alpha".into(),
                },
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();

    // Open refused with empty roll.
    assert!(matches!(
        store.open_election(eid, "Empty roll").await,
        Err(crate::StoreError::OpenRequirementsNotMet(_))
    ));

    // Add 3 voters: 1 in North/Alpha, 1 in North/Gamma, 1 in South/Beta.
    let voters = vec![
        roll::Voter {
            first_name: "A".into(),
            middle_name: None,
            last_name: "One".into(),
            license_number: "L1".into(),
            birth_date: "1990-01-01".into(),
            sex: "M".into(),
            district: "North".into(),
            section: "Alpha".into(),
            license_level: None,
        },
        roll::Voter {
            first_name: "B".into(),
            middle_name: None,
            last_name: "Two".into(),
            license_number: "L2".into(),
            birth_date: "1990-01-01".into(),
            sex: "F".into(),
            district: "North".into(),
            section: "Gamma".into(),
            license_level: None,
        },
        roll::Voter {
            first_name: "C".into(),
            middle_name: None,
            last_name: "Three".into(),
            license_number: "L3".into(),
            birth_date: "1990-01-01".into(),
            sex: "M".into(),
            district: "South".into(),
            section: "Beta".into(),
            license_level: None,
        },
    ];
    store.commit_roll(eid, voters, false, false).await.unwrap();

    // Open refused while no voter has enrolled a device.
    assert!(matches!(
        store.open_election(eid, "Nobody enrolled").await,
        Err(crate::StoreError::OpenRequirementsNotMet(_))
    ));

    // Enroll L1 (North/Alpha) and L3 (South/Beta); L2 stays on the roll without a phone.
    enroll_voters(&store, eid, &["L1", "L3"]).await;

    // Open election: freezes roll, computes R from enrolled voters only
    // = 2 (nat), 1 (North), 1 (Alpha), and records the hash of the whole roll.
    let roll_hash = store.open_election(eid, "Ready to start").await.unwrap();
    assert_eq!(roll_hash.len(), 64);

    let positions = store.positions(eid).await.unwrap();
    let r_nat = positions
        .iter()
        .find(|p| p.id == p_nat)
        .unwrap()
        .registered_count;
    let r_dist = positions
        .iter()
        .find(|p| p.id == p_dist)
        .unwrap()
        .registered_count;
    let r_sec = positions
        .iter()
        .find(|p| p.id == p_sec)
        .unwrap()
        .registered_count;
    assert_eq!((r_nat, r_dist, r_sec), (Some(2), Some(1), Some(1)));

    // Roll edits refused after open.
    let extra = roll::Voter {
        first_name: "D".into(),
        middle_name: None,
        last_name: "Four".into(),
        license_number: "L4".into(),
        birth_date: "1990-01-01".into(),
        sex: "M".into(),
        district: "North".into(),
        section: "Alpha".into(),
        license_level: None,
    };
    assert!(matches!(
        store.add_roll_voter(eid, extra).await,
        Err(crate::StoreError::FrozenRoll)
    ));

    // Enrollment closed when voting opened: a late phone would vote without being counted in R.
    let late = store
        .find_voter_by_license(eid, "L2")
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        store
            .enroll_device(
                eid,
                late.id,
                "late-token",
                "pin-hash",
                "late phone",
                Vec::new()
            )
            .await,
        Err(crate::StoreError::ElectionState)
    ));

    // Close refused while a position session is open.
    let mut conn = raw(dir.path(), MAIN_DB).await;
    sqlx::query(
        "INSERT INTO position_sessions (position_id, stage, opened_at, deadline, duration_seconds)
         VALUES (?, 1, '2026-10-15T09:00:00Z', '2026-10-15T09:01:00Z', 60)",
    )
    .bind(p_nat)
    .execute(&mut conn)
    .await
    .unwrap();
    assert!(matches!(
        store.close_election(eid, "Closing early").await,
        Err(crate::StoreError::OpenSessionExists)
    ));

    // Close the session, then close the election.
    sqlx::query(
        "UPDATE position_sessions SET closed_at = '2026-10-15T09:01:00Z' WHERE position_id = ?",
    )
    .bind(p_nat)
    .execute(&mut conn)
    .await
    .unwrap();
    store.close_election(eid, "All done").await.unwrap();
    assert_eq!(store.elections().await.unwrap()[0].status, "closed");

    // Illegal transition: closed -> open refused.
    assert!(matches!(
        store.open_election(eid, "Reopen").await,
        Err(crate::StoreError::ElectionState)
    ));
}

/// Enrolls one device for each roll voter named by license number.
pub(crate) async fn enroll_voters(store: &crate::Store, election: i64, licenses: &[&str]) {
    for license in licenses {
        let record = store
            .find_voter_by_license(election, license)
            .await
            .unwrap()
            .unwrap();
        store
            .enroll_device(
                election,
                record.id,
                &format!("test-token-{}", record.id),
                "test-pin-hash",
                "test phone",
                Vec::new(),
            )
            .await
            .unwrap();
    }
}

/// Enrolls a device for every voter on the roll. Enrollment closes when voting
/// opens and `R` counts enrolled voters, so fixtures call this before opening.
pub(crate) async fn enroll_everyone(store: &crate::Store, election: i64) {
    let licenses: Vec<String> = store
        .roll_voters(election)
        .await
        .unwrap()
        .into_iter()
        .map(|voter| voter.license_number)
        .collect();
    let licenses: Vec<&str> = licenses.iter().map(String::as_str).collect();
    enroll_voters(store, election, &licenses).await;
}

#[tokio::test]
async fn opening_is_refused_while_an_enrollment_waits_for_approval() {
    let (_dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    let eid = store
        .create_election("Approval", "2026-10-15", ElectionScope::National)
        .await
        .unwrap();
    store.start_registration(eid).await.unwrap();
    store
        .create_position(
            eid,
            crate::PositionInput {
                title: "Nat".into(),
                scope: ElectionScope::National,
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();
    store
        .commit_roll(
            eid,
            vec![roll::Voter {
                first_name: "A".into(),
                middle_name: None,
                last_name: "One".into(),
                license_number: "L1".into(),
                birth_date: "1990-01-01".into(),
                sex: "M".into(),
                district: "North".into(),
                section: "Alpha".into(),
                license_level: None,
            }],
            false,
            false,
        )
        .await
        .unwrap();
    let mut settings = store.admin_settings().await.unwrap();
    settings.approve_enrollments = true;
    store.update_admin_settings(settings).await.unwrap();
    enroll_voters(&store, eid, &["L1"]).await;

    assert!(matches!(
        store.open_election(eid, "Waiting").await,
        Err(crate::StoreError::OpenRequirementsNotMet(_))
    ));

    let device_id = store.list_enrollments(eid).await.unwrap().rows[0].device_id;
    store.approve_device(device_id).await.unwrap();
    store.open_election(eid, "Approved").await.unwrap();
}

#[tokio::test]
async fn admin_settings_validate_range_and_audit() {
    let (_dir, store) = open_temp().await;
    let defaults = store.admin_settings().await.unwrap();
    assert_eq!(defaults.s1_default_seconds, 60);
    assert_eq!(defaults.s2_default_seconds, 60);
    assert!(!defaults.approve_enrollments);

    // Out-of-range durations refused.
    assert!(matches!(
        store
            .update_admin_settings(crate::AdminSettings {
                s1_default_seconds: 9,
                s2_default_seconds: 60,
                approve_enrollments: false,
            })
            .await,
        Err(crate::StoreError::InvalidPositionRule(_))
    ));
    assert!(matches!(
        store
            .update_admin_settings(crate::AdminSettings {
                s1_default_seconds: 60,
                s2_default_seconds: 3601,
                approve_enrollments: false,
            })
            .await,
        Err(crate::StoreError::InvalidPositionRule(_))
    ));

    store
        .update_admin_settings(crate::AdminSettings {
            s1_default_seconds: 120,
            s2_default_seconds: 90,
            approve_enrollments: true,
        })
        .await
        .unwrap();
    let updated = store.admin_settings().await.unwrap();
    assert_eq!(updated.s1_default_seconds, 120);
    assert_eq!(updated.s2_default_seconds, 90);
    assert!(updated.approve_enrollments);
    let entries = store.audit_entries().await.unwrap();
    let audited = entries
        .iter()
        .find(|e| e.action == "settings_updated")
        .unwrap();
    assert!(audited.detail.contains("s1_default_seconds=120"));
}

#[tokio::test]
async fn corrections_queue_high_risk_decisions_and_post_opening_r_invariant() {
    let (dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    store.create_district("South").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    store.create_section("South", "Beta").await.unwrap();

    let eid = store
        .create_election("National", "2026-10-15", ElectionScope::National)
        .await
        .unwrap();
    store.start_registration(eid).await.unwrap();
    let p_north = store
        .create_position(
            eid,
            crate::PositionInput {
                title: "North Rep".into(),
                scope: ElectionScope::District("North".into()),
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();

    let voters = vec![roll::Voter {
        first_name: "Alice".into(),
        middle_name: None,
        last_name: "Voter".into(),
        license_number: "LIC-100".into(),
        birth_date: "1990-01-01".into(),
        sex: "F".into(),
        district: "North".into(),
        section: "Alpha".into(),
        license_level: None,
    }];
    store.commit_roll(eid, voters, false, false).await.unwrap();
    enroll_everyone(&store, eid).await;
    store.open_election(eid, "Open election").await.unwrap();

    // R for North is 1 at opening.
    assert_eq!(
        store.positions(eid).await.unwrap()[0].registered_count,
        Some(1)
    );

    // Seed pending corrections directly (voters create them in M4.3).
    let mut conn = raw(dir.path(), MAIN_DB).await;
    let (voter_id,): (i64,) = sqlx::query_as("SELECT id FROM voters WHERE election_id = ?")
        .bind(eid)
        .fetch_one(&mut conn)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO voter_corrections (voter_id, field, old_value, new_value)
         VALUES (?, 'license_number', 'LIC-100', 'LIC-200'),
                (?, 'birth_date', '1990-01-01', '1991-02-02'),
                (?, 'section', 'North / Alpha', 'South / Beta')",
    )
    .bind(voter_id)
    .bind(voter_id)
    .bind(voter_id)
    .execute(&mut conn)
    .await
    .unwrap();

    let queue = store.corrections(eid).await.unwrap();
    assert_eq!(queue.len(), 3);
    assert!(queue[0].high_risk);
    assert!(!queue[0].post_opening_r_warning);
    assert!(queue[1].high_risk);
    assert!(!queue[2].high_risk);
    assert!(queue[2].post_opening_r_warning);

    // Reject birth_date change, approve section change.
    store
        .decide_correction(queue[1].id, false, "ID card did not match")
        .await
        .unwrap();
    store
        .decide_correction(queue[2].id, true, "Moved to South/Beta")
        .await
        .unwrap();

    // Voter record updated to South/Beta, birth_date unchanged, R for p_north stays 1!
    let updated_voters = store.roll_voters(eid).await.unwrap();
    assert_eq!(updated_voters[0].district, "South");
    assert_eq!(updated_voters[0].section, "Beta");
    assert_eq!(updated_voters[0].birth_date, "1990-01-01");
    assert_eq!(
        store
            .positions(eid)
            .await
            .unwrap()
            .iter()
            .find(|p| p.id == p_north)
            .unwrap()
            .registered_count,
        Some(1)
    );

    // Re-deciding an already decided correction is refused.
    assert!(
        store
            .decide_correction(queue[2].id, false, "Retry")
            .await
            .is_err()
    );

    let entries = store.audit_entries().await.unwrap();
    assert!(
        entries.iter().any(
            |e| e.action == "correction_rejected" && e.detail.contains("ID card did not match")
        )
    );
    assert!(
        entries
            .iter()
            .any(|e| e.action == "correction_approved" && e.detail.contains("Moved to South/Beta"))
    );
}

#[tokio::test]
async fn migration_0003_applies_to_0002_db_and_enforces_triggers_and_indexes() {
    use sqlx::sqlite::SqliteConnectOptions;

    let dir = tempfile::tempdir().unwrap();
    let main_path = dir.path().join(crate::MAIN_DB);
    let ballots_path = dir.path().join(crate::BALLOTS_DB);

    // Seed a 0002 database before Store::open applies 0003_enrollment.sql.
    {
        let mut conn = SqliteConnectOptions::new()
            .filename(&main_path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        let m0001 = include_str!("../migrations/main/0001_audit_log.sql");
        let m0002 = include_str!("../migrations/main/0002_schema.sql");
        let mig_dir = tempfile::tempdir().unwrap();
        std::fs::write(mig_dir.path().join("0001_audit_log.sql"), m0001).unwrap();
        std::fs::write(mig_dir.path().join("0002_schema.sql"), m0002).unwrap();
        let m2 = sqlx::migrate::Migrator::new(mig_dir.path()).await.unwrap();
        m2.run(&mut conn).await.unwrap();
    }
    // Also initialize ballots.db with 0001 so Store::open succeeds.
    {
        let mut conn = SqliteConnectOptions::new()
            .filename(&ballots_path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        let mig_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            mig_dir.path().join("0001_ballots.sql"),
            include_str!("../migrations/ballots/0001_ballots.sql"),
        )
        .unwrap();
        let mb = sqlx::migrate::Migrator::new(mig_dir.path()).await.unwrap();
        mb.run(&mut conn).await.unwrap();
    }

    // Store::open applies 0003_enrollment.sql on top of the 0002 database.
    let store = Store::open(dir.path()).await.unwrap();
    store.create_district("North").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    let e1 = store
        .create_election("E1", "2026-10-15", ElectionScope::National)
        .await
        .unwrap();
    let e2 = store
        .create_election("E2", "2026-10-16", ElectionScope::National)
        .await
        .unwrap();
    store
        .add_roll_voter(
            e1,
            Voter {
                first_name: "Ana".into(),
                middle_name: None,
                last_name: "Reyes".into(),
                license_number: "LIC-1".into(),
                birth_date: "1990-01-01".into(),
                sex: "F".into(),
                district: "North".into(),
                section: "Alpha".into(),
                license_level: None,
            },
        )
        .await
        .unwrap();
    let (voter_id,): (i64,) = sqlx::query_as("SELECT id FROM voters WHERE election_id = ?")
        .bind(e1)
        .fetch_one(&store.main_read)
        .await
        .unwrap();

    // Open a direct write connection to test 0003 triggers and indexes.
    let mut write_conn = SqliteConnectOptions::new()
        .filename(&main_path)
        .connect()
        .await
        .unwrap();

    // 1. Trigger devices_voter_same_election rejects voter from another election.
    let wrong_election = sqlx::query(
        "INSERT INTO devices (election_id, voter_id, token_hash, pin_hash, enrolled_at, status, label)
         VALUES (?, ?, 'tok0', 'pin0', '2026-10-15T00:00:00Z', 'active', 'Other')",
    )
    .bind(e2)
    .bind(voter_id)
    .execute(&mut write_conn)
    .await;
    assert!(wrong_election.is_err());

    // 2. Insert a pending_approval device, then verify devices_one_live rejects a second live device.
    sqlx::query(
        "INSERT INTO devices (election_id, voter_id, token_hash, pin_hash, enrolled_at, status, label)
         VALUES (?, ?, 'tok1', 'pin1', '2026-10-15T00:00:00Z', 'pending_approval', 'iPhone, Safari')",
    )
    .bind(e1)
    .bind(voter_id)
    .execute(&mut write_conn)
    .await
    .unwrap();

    let second_live = sqlx::query(
        "INSERT INTO devices (election_id, voter_id, token_hash, pin_hash, enrolled_at, status, label)
         VALUES (?, ?, 'tok2', 'pin2', '2026-10-15T00:00:00Z', 'active', 'Android, Chrome')",
    )
    .bind(e1)
    .bind(voter_id)
    .execute(&mut write_conn)
    .await;
    assert!(second_live.is_err());

    // 3. Trigger devices_immutable_and_revoked_final rejects changing immutable columns.
    assert!(
        sqlx::query("UPDATE devices SET token_hash = 'tamper' WHERE token_hash = 'tok1'")
            .execute(&mut write_conn)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE devices SET pin_hash = 'tamper' WHERE token_hash = 'tok1'")
            .execute(&mut write_conn)
            .await
            .is_err()
    );

    // Revoke tok1 (valid update) -> subsequent update is rejected.
    sqlx::query(
        "UPDATE devices SET status = 'revoked', revoked_reason = 'Lost' WHERE token_hash = 'tok1'",
    )
    .execute(&mut write_conn)
    .await
    .unwrap();
    assert!(
        sqlx::query(
            "UPDATE devices SET status = 'active', revoked_reason = NULL WHERE token_hash = 'tok1'"
        )
        .execute(&mut write_conn)
        .await
        .is_err()
    );

    // After revocation, a new live device for the same voter is allowed.
    sqlx::query(
        "INSERT INTO devices (election_id, voter_id, token_hash, pin_hash, enrolled_at, status, label)
         VALUES (?, ?, 'tok3', 'pin3', '2026-10-15T00:01:00Z', 'active', 'Android, Chrome')",
    )
    .bind(e1)
    .bind(voter_id)
    .execute(&mut write_conn)
    .await
    .unwrap();

    // 4. Index voter_corrections_one_pending rejects a second pending correction for the same field.
    sqlx::query(
        "INSERT INTO voter_corrections (voter_id, field, old_value, new_value, status)
         VALUES (?, 'last_name', 'Reyes', 'Santos', 'pending')",
    )
    .bind(voter_id)
    .execute(&mut write_conn)
    .await
    .unwrap();
    let dup_pending = sqlx::query(
        "INSERT INTO voter_corrections (voter_id, field, old_value, new_value, status)
         VALUES (?, 'last_name', 'Reyes', 'Cruz', 'pending')",
    )
    .bind(voter_id)
    .execute(&mut write_conn)
    .await;
    assert!(dup_pending.is_err());

    // Different field is allowed.
    sqlx::query(
        "INSERT INTO voter_corrections (voter_id, field, old_value, new_value, status)
         VALUES (?, 'first_name', 'Ana', 'Anna', 'pending')",
    )
    .bind(voter_id)
    .execute(&mut write_conn)
    .await
    .unwrap();
}

#[tokio::test]
async fn voter_election_and_single_live_election_rule() {
    let (_dir, store) = open_temp().await;
    assert!(store.voter_election().await.unwrap().is_none());

    let e1 = store
        .create_election("First", "2026-10-15", ElectionScope::National)
        .await
        .unwrap();
    let e2 = store
        .create_election("Second", "2026-10-16", ElectionScope::National)
        .await
        .unwrap();

    // Draft is not live.
    assert!(store.voter_election().await.unwrap().is_none());

    // Moving e1 to registration makes it the live voter election.
    store.start_registration(e1).await.unwrap();
    let live = store.voter_election().await.unwrap().unwrap();
    assert_eq!(live.id, e1);
    assert_eq!(live.status, "registration");

    // Moving e2 into registration while e1 is live is refused.
    assert!(matches!(
        store.start_registration(e2).await,
        Err(crate::StoreError::AnotherElectionLive)
    ));
}

// ---- M7.6 group 1: the audit reads for the viewer --------------------------

#[tokio::test]
async fn audit_page_pages_and_filters_without_gaps_or_repeats() {
    let (_dir, store) = open_temp().await;
    for i in 0..5 {
        let action = if i % 2 == 0 { "app_start" } else { "other" };
        store
            .append_audit("system", action, &format!("n={i}"))
            .await
            .unwrap();
    }

    // Newest first, capped at 200.
    let page = store.audit_page(None, None, 3).await.unwrap();
    assert_eq!(page.len(), 3);
    assert!(page[0].id > page[1].id && page[1].id > page[2].id);
    assert!(store.audit_page(None, None, u32::MAX).await.unwrap().len() <= 200);

    // before_id continues strictly older: no gap, no repeat.
    let mut seen: Vec<i64> = page.iter().map(|e| e.id).collect();
    let mut before = page.last().unwrap().id;
    loop {
        let next = store.audit_page(None, Some(before), 3).await.unwrap();
        if next.is_empty() {
            break;
        }
        before = next.last().unwrap().id;
        seen.extend(next.iter().map(|e| e.id));
    }
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 5);
    assert_eq!(seen, vec![1, 2, 3, 4, 5]);

    // The exact-action filter returns only that action, still paged.
    let filtered = store
        .audit_page(Some("app_start"), None, 200)
        .await
        .unwrap();
    assert_eq!(filtered.len(), 3);
    assert!(filtered.iter().all(|e| e.action == "app_start"));
    let filtered_next = store
        .audit_page(Some("app_start"), Some(filtered[0].id), 200)
        .await
        .unwrap();
    assert!(filtered_next.iter().all(|e| e.id < filtered[0].id));

    // The filter list is distinct and sorted.
    assert_eq!(
        store.audit_actions().await.unwrap(),
        vec!["app_start".to_owned(), "other".to_owned()]
    );
}

#[tokio::test]
async fn audit_status_is_verified_with_count_and_head_then_broken_with_an_id() {
    let (dir, store) = open_temp().await;
    store
        .append_audit("system", "app_start", "one")
        .await
        .unwrap();
    store
        .append_audit("system", "app_start", "two")
        .await
        .unwrap();
    match store.audit_status().await.unwrap() {
        AuditStatus::Verified { entries, head_hash } => {
            assert_eq!(entries, 2);
            let all = store.audit_entries().await.unwrap();
            assert_eq!(head_hash, all.last().unwrap().hash);
        }
        AuditStatus::Broken { .. } => panic!("a fresh chain verifies"),
    }

    // An edited entry breaks the chain at that entry's id.
    let mut conn = raw(dir.path(), MAIN_DB).await;
    conn.execute("DROP TRIGGER audit_log_no_update")
        .await
        .unwrap();
    conn.execute("UPDATE audit_log SET detail = 'tampered' WHERE id = 1")
        .await
        .unwrap();
    match store.audit_status().await.unwrap() {
        AuditStatus::Broken { first_bad_id } => assert_eq!(first_bad_id, 1),
        AuditStatus::Verified { .. } => panic!("an edited entry must break the chain"),
    }
}

#[tokio::test]
async fn record_export_writes_one_entry_and_the_chain_still_verifies() {
    let (_dir, store) = open_temp().await;
    let before = store.audit_entries().await.unwrap().len();
    store
        .record_export("operator", "audit_exported", "entries=3; head=abc")
        .await
        .unwrap();
    let entries = store.audit_entries().await.unwrap();
    assert_eq!(entries.len(), before + 1);
    let entry = entries.last().unwrap();
    assert_eq!(entry.action, "audit_exported");
    assert_eq!(entry.detail, "entries=3; head=abc");
    assert_eq!(store.verify_audit_chain().await.unwrap(), entries.len());
    // Only the two export kinds are accepted.
    assert!(store.record_export("operator", "other", "x").await.is_err());
}

#[tokio::test]
async fn migration_0008_drops_departments_and_keeps_positions_nominees_and_triggers() {
    use sqlx::Connection;
    use sqlx::sqlite::SqliteConnectOptions;

    let dir = tempfile::tempdir().unwrap();
    let main_path = dir.path().join(crate::MAIN_DB);
    let ballots_path = dir.path().join(crate::BALLOTS_DB);

    // A 0007 database holding one department, one position and one nominee.
    {
        let mut conn = SqliteConnectOptions::new()
            .filename(&main_path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        let mig_dir = tempfile::tempdir().unwrap();
        for (name, sql) in [
            (
                "0001_audit_log.sql",
                include_str!("../migrations/main/0001_audit_log.sql"),
            ),
            (
                "0002_schema.sql",
                include_str!("../migrations/main/0002_schema.sql"),
            ),
            (
                "0003_enrollment.sql",
                include_str!("../migrations/main/0003_enrollment.sql"),
            ),
            (
                "0004_sessions.sql",
                include_str!("../migrations/main/0004_sessions.sql"),
            ),
            (
                "0005_drop_totp.sql",
                include_str!("../migrations/main/0005_drop_totp.sql"),
            ),
            (
                "0006_voting.sql",
                include_str!("../migrations/main/0006_voting.sql"),
            ),
            (
                "0007_results.sql",
                include_str!("../migrations/main/0007_results.sql"),
            ),
        ] {
            std::fs::write(mig_dir.path().join(name), sql).unwrap();
        }
        let migrator = sqlx::migrate::Migrator::new(mig_dir.path()).await.unwrap();
        migrator.run(&mut conn).await.unwrap();
        sqlx::query("INSERT INTO departments (id, name, sort_order) VALUES (1, 'Board', 1)")
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO elections (id, name, date, scope_kind) VALUES (1, 'E', '2026-10-15', 'national')",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO positions (id, election_id, department_id, title, sort_order, scope_kind, s1_seconds, s2_seconds)
             VALUES (1, 1, 1, 'Chair', 1, 'national', 60, 60)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO nominees (id, position_id, display_name, outside_person) VALUES (1, 1, 'Ana', 1)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        conn.close().await.unwrap();
    }
    {
        let mut conn = SqliteConnectOptions::new()
            .filename(&ballots_path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        let mig_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            mig_dir.path().join("0001_ballots.sql"),
            include_str!("../migrations/ballots/0001_ballots.sql"),
        )
        .unwrap();
        let migrator = sqlx::migrate::Migrator::new(mig_dir.path()).await.unwrap();
        migrator.run(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    }

    // Store::open applies 0008 on top.
    let store = Store::open(dir.path()).await.unwrap();
    let positions = store.positions(1).await.unwrap();
    assert_eq!(positions.len(), 1);
    assert_eq!(positions[0].title, "Chair");
    assert_eq!(store.nominees(1).await.unwrap().len(), 1);

    let mut conn = SqliteConnectOptions::new()
        .filename(&main_path)
        .connect()
        .await
        .unwrap();
    let departments: Option<(String,)> =
        sqlx::query_as("SELECT name FROM sqlite_master WHERE name = 'departments'")
            .fetch_optional(&mut conn)
            .await
            .unwrap();
    assert!(departments.is_none(), "the departments table is dropped");
    let violations = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert!(violations.is_empty(), "no dangling foreign keys");
    let triggers: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'positions' ORDER BY name",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(
        triggers.into_iter().map(|(n,)| n).collect::<Vec<_>>(),
        [
            "positions_state_valid_insert",
            "positions_state_valid_update",
            "positions_winner_write_once"
        ]
    );
    let bad_state = sqlx::query("UPDATE positions SET state = 'nonsense' WHERE id = 1")
        .execute(&mut conn)
        .await;
    assert!(bad_state.is_err(), "the state trigger still fires");
}

#[tokio::test]
async fn stage_names_default_then_change_with_an_audit_entry() {
    use election_core::setup::{StageNameError, StageNames};

    let (dir, store) = open_temp().await;
    let election_id = draft_election(dir.path()).await;

    // The columns default to the names election-core defines.
    assert_eq!(
        store.stage_names(election_id).await.unwrap(),
        Some(StageNames::defaults())
    );
    assert_eq!(store.stage_names(99).await.unwrap(), None);

    store
        .set_stage_names(election_id, "  Nominate ", "Final vote")
        .await
        .unwrap();
    let names = store.stage_names(election_id).await.unwrap().unwrap();
    assert_eq!(names.stage1(), "Nominate");
    assert_eq!(names.stage2(), "Final vote");
    let actions = store.audit_actions().await.unwrap();
    assert_eq!(
        actions
            .iter()
            .filter(|action| action.as_str() == "stage_names_changed")
            .count(),
        1
    );
    let entries = store.audit_entries().await.unwrap();
    let change = entries
        .iter()
        .find(|entry| entry.action == "stage_names_changed")
        .unwrap();
    assert!(change.detail.contains("old_stage1=Nomination"));
    assert!(change.detail.contains("new_stage1=Nominate"));
    assert!(change.detail.contains("new_stage2=Final vote"));

    // Saving the same names again changes nothing and writes no audit entry.
    store
        .set_stage_names(election_id, "Nominate", "Final vote")
        .await
        .unwrap();
    assert_eq!(
        store
            .audit_actions()
            .await
            .unwrap()
            .iter()
            .filter(|action| action.as_str() == "stage_names_changed")
            .count(),
        1
    );

    // Invalid names are refused and leave the stored names alone.
    assert!(matches!(
        store.set_stage_names(election_id, "  ", "x").await,
        Err(StoreError::InvalidStageName(StageNameError::Empty))
    ));
    assert!(matches!(
        store
            .set_stage_names(election_id, &"a".repeat(41), "x")
            .await,
        Err(StoreError::InvalidStageName(StageNameError::TooLong))
    ));
    assert!(matches!(
        store.set_stage_names(election_id, "a\nb", "x").await,
        Err(StoreError::InvalidStageName(
            StageNameError::ControlCharacter
        ))
    ));
    assert_eq!(
        store.stage_names(election_id).await.unwrap().unwrap(),
        names
    );
    assert!(matches!(
        store.set_stage_names(99, "a", "b").await,
        Err(StoreError::ElectionState)
    ));
    store.verify_audit_chain().await.unwrap();
}

#[tokio::test]
async fn stage_names_lock_when_voting_opens() {
    let (dir, store) = open_temp().await;
    let election_id = draft_election(dir.path()).await;
    let mut conn = raw(dir.path(), MAIN_DB).await;

    // Registration still allows a change.
    conn.execute("UPDATE elections SET status = 'registration' WHERE id = 1")
        .await
        .unwrap();
    store
        .set_stage_names(election_id, "One", "Two")
        .await
        .unwrap();

    for status in ["open", "closed", "archived"] {
        let sql = format!("UPDATE elections SET status = '{status}' WHERE id = 1");
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&mut conn)
            .await
            .unwrap();
        assert!(
            matches!(
                store.set_stage_names(election_id, "Three", "Four").await,
                Err(StoreError::StageNamesLocked)
            ),
            "{status} locks the names"
        );
    }
    let names = store.stage_names(election_id).await.unwrap().unwrap();
    assert_eq!((names.stage1(), names.stage2()), ("One", "Two"));
}

#[tokio::test]
async fn license_lookup_ignores_dashes_spaces_and_case() {
    let (dir, store) = open_temp().await;
    let election_id = draft_election(dir.path()).await;
    store
        .add_roll_voter(election_id, test_voter(1))
        .await
        .unwrap();
    for typed in ["L-0001", "L0001", "l0001", " l 0001 "] {
        assert!(
            store
                .find_voter_by_license(election_id, typed)
                .await
                .unwrap()
                .is_some(),
            "{typed}"
        );
    }
    assert!(
        store
            .find_voter_by_license(election_id, "L0002")
            .await
            .unwrap()
            .is_none()
    );
    // The stored value keeps its dash.
    let stored = store
        .find_voter_by_license(election_id, "L0001")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.voter.license_number, "L-0001");
}

fn plain_position(title: &str, s1_seconds: i64, s2_seconds: i64) -> crate::PositionInput {
    crate::PositionInput {
        title: title.into(),
        scope: ElectionScope::National,
        min_license_rank: None,
        min_age: None,
        max_age: None,
        sex_rule: "any".into(),
        s1_seconds,
        s2_seconds,
    }
}

async fn audit_count(store: &Store, action: &str) -> usize {
    store
        .audit_entries()
        .await
        .unwrap()
        .iter()
        .filter(|entry| entry.action == action)
        .count()
}

#[tokio::test]
async fn one_duration_applies_to_both_stages_of_every_position() {
    let (dir, store) = open_temp().await;
    let election_id = draft_election(dir.path()).await;
    for (title, s1, s2) in [("A", 60, 90), ("B", 45, 45)] {
        store
            .create_position(election_id, plain_position(title, s1, s2))
            .await
            .unwrap();
    }
    let before = store.launch_data(election_id).await.unwrap().unwrap();
    assert_eq!(before.common_stage_seconds, None, "the durations differ");

    store
        .set_all_stage_durations(election_id, 120)
        .await
        .unwrap();
    let positions = store.positions(election_id).await.unwrap();
    assert!(
        positions
            .iter()
            .all(|p| p.s1_seconds == 120 && p.s2_seconds == 120)
    );
    let after = store.launch_data(election_id).await.unwrap().unwrap();
    assert_eq!(after.common_stage_seconds, Some(120));
    assert_eq!(audit_count(&store, "stage_durations_set").await, 1);

    // An unchanged save writes nothing.
    store
        .set_all_stage_durations(election_id, 120)
        .await
        .unwrap();
    assert_eq!(audit_count(&store, "stage_durations_set").await, 1);

    // Outside 10 to 3600 seconds is refused and changes nothing.
    for bad in [9_u32, 3601] {
        assert!(matches!(
            store.set_all_stage_durations(election_id, bad).await,
            Err(StoreError::InvalidPositionRule(_))
        ));
    }
    assert!(matches!(
        store.set_all_stage_durations(99, 60).await,
        Err(StoreError::ElectionState)
    ));
    assert_eq!(audit_count(&store, "stage_durations_set").await, 1);

    // Locked once voting opens.
    let mut conn = raw(dir.path(), MAIN_DB).await;
    conn.execute("UPDATE elections SET status = 'open' WHERE id = 1")
        .await
        .unwrap();
    assert!(matches!(
        store.set_all_stage_durations(election_id, 30).await,
        Err(StoreError::ElectionState)
    ));
    let positions = store.positions(election_id).await.unwrap();
    assert!(positions.iter().all(|p| p.s1_seconds == 120));
}

#[tokio::test]
async fn launch_data_lists_what_is_missing_and_plans_the_sessions() {
    use election_core::setup::{MissingItem, PlanError};

    let (dir, store) = open_temp().await;
    let election_id = draft_election(dir.path()).await;
    assert!(store.launch_data(99).await.unwrap().is_none());

    let empty = store.launch_data(election_id).await.unwrap().unwrap();
    assert_eq!(empty.status, "draft");
    assert_eq!(
        (
            empty.roll_voters,
            empty.enrolled_voters,
            empty.pending_approvals
        ),
        (0, 0, 0)
    );
    assert!(empty.positions.is_empty());
    assert_eq!(
        empty.missing_items(true),
        vec![
            MissingItem::NoPositions,
            MissingItem::EmptyRoll,
        ]
    );

    store
        .add_roll_voter(election_id, test_voter(1))
        .await
        .unwrap();
    store
        .create_position(election_id, plain_position("Presbyter", 60, 60))
        .await
        .unwrap();
    let data = store.launch_data(election_id).await.unwrap().unwrap();
    assert_eq!(data.roll_voters, 1);
    assert_eq!(
        data.missing_items(false),
        vec![
            MissingItem::NoEnrolledVoters,
            MissingItem::StartupChecksFailing,
        ]
    );
    let plan = data.plan(90).unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].title, "Presbyter");
    assert_eq!(plan[0].registered, 0, "nobody has enrolled a device yet");
    assert_eq!((plan[0].stage1_seconds, plan[0].stage2_seconds), (90, 90));
    assert_eq!(data.plan(5), Err(PlanError::DurationOutOfRange));
}

#[tokio::test]
async fn a_preset_creates_an_ordinary_position_and_blanks_a_missing_level() {
    use election_core::domain::SexRule;
    use election_core::setup::{COMMON_POSITIONS, PositionPreset};

    let (dir, store) = open_temp().await;
    let election_id = draft_election(dir.path()).await;
    let find = |positions: Vec<crate::PositionRecord>, id: i64| {
        positions.into_iter().find(|p| p.id == id).unwrap()
    };

    // A blank title falls back to the preset's own.
    let men = COMMON_POSITIONS
        .iter()
        .find(|preset| preset.title == "Apostolic Men's Department President")
        .unwrap();
    let men = store
        .create_position_from_preset(election_id, men, "  ", ElectionScope::National)
        .await
        .unwrap();
    let men = find(store.positions(election_id).await.unwrap(), men);
    assert_eq!(men.title, "Apostolic Men's Department President");
    assert_eq!(men.sex_rule, "M");
    assert_eq!((men.s1_seconds, men.s2_seconds), (60, 60));
    assert_eq!(audit_count(&store, "position_created").await, 1);

    // A level the managed list does not have is left blank.
    let preset = PositionPreset {
        title: "Elder",
        scopes: &[],
        min_license_level: Some("Senior"),
        min_age: Some(25),
        max_age: Some(70),
        sex: SexRule::Any,
    };
    let missing = store
        .create_position_from_preset(
            election_id,
            &preset,
            "Section One Elder",
            ElectionScope::National,
        )
        .await
        .unwrap();
    let missing = find(store.positions(election_id).await.unwrap(), missing);
    assert_eq!(missing.title, "Section One Elder");
    assert_eq!(missing.min_license_rank, None);
    assert_eq!((missing.min_age, missing.max_age), (Some(25), Some(70)));

    // Once the level exists the name resolves to its rank.
    store.create_license_level("Junior").await.unwrap();
    store.create_license_level("Senior").await.unwrap();
    let found = store
        .create_position_from_preset(election_id, &preset, "", ElectionScope::National)
        .await
        .unwrap();
    let found = find(store.positions(election_id).await.unwrap(), found);
    assert_eq!(found.title, "Elder");
    assert_eq!(found.min_license_rank, Some(2));
}

#[tokio::test]
async fn common_license_levels_load_only_into_an_empty_list() {
    use election_core::setup::COMMON_LICENSE_LEVELS;

    let (_dir, store) = open_temp().await;
    let added = store.seed_common_license_levels().await.unwrap();
    assert_eq!(added, COMMON_LICENSE_LEVELS.len());
    let levels = store.roll_reference_data().await.unwrap().license_levels;
    let levels: Vec<&str> = levels.iter().map(String::as_str).collect();
    assert_eq!(levels.as_slice(), COMMON_LICENSE_LEVELS);

    // A list that has entries is never touched again.
    store.create_license_level("Added later").await.unwrap();
    assert_eq!(store.seed_common_license_levels().await.unwrap(), 0);
    let after = store.roll_reference_data().await.unwrap().license_levels;
    assert_eq!(after.len(), COMMON_LICENSE_LEVELS.len() + 1);
}

#[tokio::test]
async fn election_details_can_be_updated_in_draft_and_registration_with_scope_lock() {
    let (_dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    let eid = store
        .create_election("Draft Name", "2026-10-01", ElectionScope::National)
        .await
        .unwrap();

    // Unchanged save writes no audit entry.
    store
        .update_election_details(eid, "Draft Name", "2026-10-01", ElectionScope::National)
        .await
        .unwrap();
    assert_eq!(audit_count(&store, "election_details_changed").await, 0);

    // Updating name, date, and scope succeeds before positions exist.
    store
        .update_election_details(
            eid,
            "North Conference",
            "2026-10-02",
            ElectionScope::District("North".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(audit_count(&store, "election_details_changed").await, 1);
    let summary = store
        .elections()
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.id == eid)
        .unwrap();
    assert_eq!(summary.name, "North Conference");
    assert_eq!(summary.date, "2026-10-02");
    assert_eq!(summary.scope, "District: North");

    // Once a position exists, scope cannot change, though name/date still can.
    store
        .create_position(
            eid,
            PositionInput {
                title: "Presbyter".to_owned(),
                scope: ElectionScope::District("North".to_owned()),
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".to_owned(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();
    let err = store
        .update_election_details(
            eid,
            "North Conference",
            "2026-10-02",
            ElectionScope::National,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::InvalidReference(_)));
    store
        .update_election_details(
            eid,
            "North Assembly",
            "2026-10-03",
            ElectionScope::District("North".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(audit_count(&store, "election_details_changed").await, 2);

    // Locked once open.
    store.create_section("North", "Alpha").await.unwrap();
    store.start_registration(eid).await.unwrap();
    let mut v = test_voter(1);
    v.district = "North".to_owned();
    v.section = "Alpha".to_owned();
    store.add_roll_voter(eid, v).await.unwrap();
    enroll_everyone(&store, eid).await;
    store.open_election(eid, "open").await.unwrap();
    let err = store
        .update_election_details(
            eid,
            "Too Late",
            "2026-10-03",
            ElectionScope::District("North".to_owned()),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::ElectionState));
}

#[tokio::test]
async fn voter_address_setting_is_validated_stored_cleared_and_audited() {
    let (_dir, store) = open_temp().await;
    assert_eq!(store.voter_address().await.unwrap(), None);

    let err = store.set_voter_address("ftp://bad").await.unwrap_err();
    assert!(matches!(err, StoreError::InvalidReference(_)));

    store
        .set_voter_address("https://vote.example.org:8443")
        .await
        .unwrap();
    assert_eq!(
        store.voter_address().await.unwrap().as_deref(),
        Some("https://vote.example.org:8443")
    );
    assert_eq!(audit_count(&store, "voter_address_set").await, 1);

    // Unchanged save writes no audit entry.
    store
        .set_voter_address("https://vote.example.org:8443")
        .await
        .unwrap();
    assert_eq!(audit_count(&store, "voter_address_set").await, 1);

    // Empty clears it.
    store.set_voter_address("   ").await.unwrap();
    assert_eq!(store.voter_address().await.unwrap(), None);
    assert_eq!(audit_count(&store, "voter_address_set").await, 2);
}

#[tokio::test]
async fn a_live_device_blocks_reenrollment_until_the_operator_revokes_it() {
    let (_dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    store.create_section("North", "One").await.unwrap();
    let eid = store
        .create_election("General", "2026-10-01", ElectionScope::National)
        .await
        .unwrap();
    let v = test_voter(1);
    let license = v.license_number.clone();
    store.add_roll_voter(eid, v).await.unwrap();
    let vid = store
        .find_voter_by_license(eid, &license)
        .await
        .unwrap()
        .unwrap()
        .id;
    store.start_registration(eid).await.unwrap();

    store
        .enroll_device(eid, vid, "tok-1", "pin-1", "Phone A", vec![])
        .await
        .unwrap();
    let err = store
        .enroll_device(eid, vid, "tok-2", "pin-2", "Phone B", vec![])
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::DeviceAlreadyLive));

    let list = store.list_enrollments(eid).await.unwrap();
    assert_eq!(list.rows.len(), 1);
    assert_eq!(list.rows[0].status, "active");

    store
        .revoke_device(list.rows[0].device_id, "Lost phone")
        .await
        .unwrap();
    store
        .enroll_device(eid, vid, "tok-2", "pin-2", "Phone B", vec![])
        .await
        .unwrap();

    let list = store.list_enrollments(eid).await.unwrap();
    assert_eq!(list.rows.len(), 2);
    let first = list.rows.iter().find(|d| d.label == "Phone A").unwrap();
    let second = list.rows.iter().find(|d| d.label == "Phone B").unwrap();
    assert_eq!(first.status, "revoked");
    assert_eq!(first.revoked_reason.as_deref(), Some("Lost phone"));
    assert_eq!(second.status, "active");
    assert_eq!(audit_count(&store, "device_revoked").await, 1);
    assert_eq!(audit_count(&store, "device_enrolled").await, 2);
    assert!(store.verify_audit_chain().await.unwrap() >= 3);
}

#[tokio::test]
async fn setup_progress_counts_each_wizard_step() {
    let (_dir, store) = open_temp().await;
    store.create_district("North").await.unwrap();
    store.create_section("North", "One").await.unwrap();
    let eid = store
        .create_election("Synod", "2026-10-01", ElectionScope::National)
        .await
        .unwrap();

    let progress = store.setup_progress().await.unwrap();
    assert_eq!(
        progress,
        vec![SetupProgress {
            election_id: eid,
            positions: 0,
            voters: 0,
            enrolled: 0,
        }]
    );

    store
        .create_position(
            eid,
            crate::PositionInput {
                title: "President".into(),
                scope: ElectionScope::National,
                min_license_rank: None,
                min_age: None,
                max_age: None,
                sex_rule: "any".into(),
                s1_seconds: 60,
                s2_seconds: 60,
            },
        )
        .await
        .unwrap();
    store
        .commit_roll(eid, vec![test_voter(1), test_voter(2)], false, false)
        .await
        .unwrap();
    store.start_registration(eid).await.unwrap();
    enroll_voters(&store, eid, &["L-0001"]).await;

    let progress = store.setup_progress().await.unwrap();
    assert_eq!(progress[0].positions, 1);
    assert_eq!(progress[0].voters, 2);
    assert_eq!(progress[0].enrolled, 1);
}

#[tokio::test]
async fn migration_0012_drops_the_stamp_and_keeps_participation_append_only() {
    let dir = tempfile::tempdir().unwrap();
    let migrations = tempfile::tempdir().unwrap();
    for (name, sql) in [
        (
            "0001_audit_log.sql",
            include_str!("../migrations/main/0001_audit_log.sql"),
        ),
        (
            "0002_schema.sql",
            include_str!("../migrations/main/0002_schema.sql"),
        ),
        (
            "0003_enrollment.sql",
            include_str!("../migrations/main/0003_enrollment.sql"),
        ),
        (
            "0004_sessions.sql",
            include_str!("../migrations/main/0004_sessions.sql"),
        ),
        (
            "0005_drop_totp.sql",
            include_str!("../migrations/main/0005_drop_totp.sql"),
        ),
        (
            "0006_voting.sql",
            include_str!("../migrations/main/0006_voting.sql"),
        ),
        (
            "0007_results.sql",
            include_str!("../migrations/main/0007_results.sql"),
        ),
        (
            "0008_drop_departments.sql",
            include_str!("../migrations/main/0008_drop_departments.sql"),
        ),
        (
            "0009_stage_names.sql",
            include_str!("../migrations/main/0009_stage_names.sql"),
        ),
        (
            "0010_auto_nominees.sql",
            include_str!("../migrations/main/0010_auto_nominees.sql"),
        ),
        (
            "0011_drop_ballot_delay.sql",
            include_str!("../migrations/main/0011_drop_ballot_delay.sql"),
        ),
    ] {
        std::fs::write(migrations.path().join(name), sql).unwrap();
    }
    let mut conn = SqliteConnectOptions::new()
        .filename(dir.path().join(MAIN_DB))
        .create_if_missing(true)
        .foreign_keys(false)
        .connect()
        .await
        .unwrap();
    sqlx::migrate::Migrator::new(migrations.path())
        .await
        .unwrap()
        .run(&mut conn)
        .await
        .unwrap();
    // Migration 0008 turns foreign keys back on; the invented rows have no parents.
    conn.execute("PRAGMA foreign_keys = OFF").await.unwrap();
    for sql in [
        "INSERT INTO participation VALUES (1, 1, 'invented-stamp')",
        "INSERT INTO settings (key, value) VALUES ('stamp_key_1', 'invented')",
        "INSERT INTO settings (key, value) VALUES ('backup_recipient_1', 'invented')",
        "INSERT INTO settings (key, value) VALUES ('signing_public_key_1', 'invented')",
    ] {
        conn.execute(sql).await.unwrap();
    }

    sqlx::migrate!("./migrations/main")
        .run(&mut conn)
        .await
        .unwrap();

    let rows: Vec<(i64, i64)> = sqlx::query_as("SELECT * FROM participation")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert_eq!(rows, [(1, 1)]);
    let keys: Vec<(String,)> = sqlx::query_as(
        "SELECT key FROM settings
         WHERE key IN ('stamp_key_1', 'backup_recipient_1', 'signing_public_key_1')",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert!(keys.is_empty(), "{keys:?}");
    for table in ["tallies", "approvals"] {
        let columns: Vec<(String,)> =
            sqlx::query_as(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .fetch_all(&mut conn)
                .await
                .unwrap();
        assert!(
            columns.iter().all(|(name,)| name != "signature"),
            "{table}"
        );
    }
    for sql in [
        "UPDATE participation SET voter_id = 2",
        "DELETE FROM participation",
    ] {
        assert!(conn.execute(sql).await.is_err(), "{sql}");
    }
}
