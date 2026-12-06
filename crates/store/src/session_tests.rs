use election_core::session::Stage;
use sqlx::{ConnectOptions, Executor, SqliteConnection, sqlite::SqliteConnectOptions};

use super::*;

async fn raw(dir: &Path) -> SqliteConnection {
    SqliteConnectOptions::new()
        .filename(dir.join(MAIN_DB))
        .foreign_keys(false)
        .connect()
        .await
        .unwrap()
}

/// An open election with two two-nominee positions and one unopposed position.
async fn open_election(store: &Store) -> (i64, [i64; 3]) {
    store.create_district("North").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    let department = store.create_department("Board").await.unwrap();
    let election = store
        .create_election("Test", "2026-12-06", ElectionScope::National)
        .await
        .unwrap();
    store.start_registration(election).await.unwrap();
    let mut positions = [0; 3];
    for (index, nominees) in [2, 2, 1].into_iter().enumerate() {
        let id = store
            .create_position(
                election,
                PositionInput {
                    department_id: department,
                    title: format!("Position {index}"),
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
        for n in 0..nominees {
            store
                .add_outside_nominee(id, &format!("Nominee {n}"), None, "invited")
                .await
                .unwrap();
        }
        store.mark_position_ready(id).await.unwrap();
        positions[index] = id;
    }
    store
        .add_roll_voter(
            election,
            roll::Voter {
                first_name: "Ana".into(),
                middle_name: None,
                last_name: "Example".into(),
                license_number: "L-1".into(),
                birth_date: "1990-01-01".into(),
                sex: "F".into(),
                district: "North".into(),
                section: "Alpha".into(),
                license_level: None,
            },
        )
        .await
        .unwrap();
    store
        .import_election_public_key(election, &[7; 32])
        .await
        .unwrap();
    store.open_election(election, "start").await.unwrap();
    (election, positions)
}

async fn state_of(store: &Store, election: i64, position: i64) -> String {
    let positions = store.positions(election).await.unwrap();
    positions
        .into_iter()
        .find(|p| p.id == position)
        .unwrap()
        .state
}

async fn audit_len(store: &Store) -> usize {
    store.verify_audit_chain().await.unwrap()
}

#[tokio::test]
async fn each_transition_leaves_one_audit_entry() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (election, [first, second, unopposed]) = open_election(&store).await;
    let mut entries = audit_len(&store).await;
    macro_rules! one_more {
        () => {
            entries += 1;
            assert_eq!(audit_len(&store).await, entries);
        };
    }

    let started = store.start_session(first, Stage::One, 60).await.unwrap();
    one_more!();
    assert_eq!(state_of(&store, election, first).await, "s1_open");
    assert!(matches!(
        store.start_session(second, Stage::One, 60).await,
        Err(StoreError::AnotherPositionUnfinished)
    ));
    store
        .extend_session(started.session_id, 30, "slow network")
        .await
        .unwrap();
    one_more!();
    assert_eq!(store.suspend_all_sessions().await.unwrap(), 1);
    one_more!();
    assert_eq!(store.suspend_all_sessions().await.unwrap(), 0);
    assert!(matches!(
        store
            .close_session(started.session_id, CloseTrigger::Operator)
            .await,
        Err(StoreError::SessionSuspended)
    ));
    assert!(matches!(
        store.close_election(election, "done").await,
        Err(StoreError::OpenSessionExists)
    ));
    store
        .resume_session(started.session_id, 60, "restarted")
        .await
        .unwrap();
    one_more!();
    store
        .close_session(started.session_id, CloseTrigger::Deadline)
        .await
        .unwrap();
    one_more!();
    assert_eq!(state_of(&store, election, first).await, "s1_closed");
    assert!(store.unfinished_session().await.unwrap().is_none());
    store.void_position(first, "rerun").await.unwrap();
    one_more!();
    assert_eq!(state_of(&store, election, first).await, "ready");
    assert!(matches!(
        store.start_session(unopposed, Stage::One, 60).await,
        Err(StoreError::NotEnoughNominees)
    ));
    store.elect_unopposed(unopposed).await.unwrap();
    one_more!();
    assert_eq!(state_of(&store, election, unopposed).await, "elected");
    assert!(matches!(
        store.void_position(unopposed, "no").await,
        Err(StoreError::PositionState)
    ));
    assert_eq!(audit_len(&store).await, entries);
}

#[tokio::test]
async fn session_triggers_reject_violations() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (_, [first, _, unopposed]) = open_election(&store).await;
    let session = store.start_session(first, Stage::One, 60).await.unwrap();
    store.elect_unopposed(unopposed).await.unwrap();
    let mut conn = raw(dir.path()).await;

    assert!(
        conn.execute("UPDATE positions SET state = 'bogus'")
            .await
            .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE positions SET elected_reason = 'other' WHERE elected_reason IS NOT NULL"
        )
        .await
        .is_err()
    );
    for immutable in [
        "UPDATE position_sessions SET id = 99",
        "UPDATE position_sessions SET position_id = 99",
        "UPDATE position_sessions SET stage = 2",
        "UPDATE position_sessions SET opened_at = 'x'",
        "UPDATE position_sessions SET duration_seconds = 99",
        "UPDATE position_sessions SET suspended_at = 'x', closed_at = 'y'",
    ] {
        assert!(conn.execute(immutable).await.is_err(), "{immutable}");
    }
    store
        .close_session(session.session_id, CloseTrigger::Operator)
        .await
        .unwrap();
    assert!(
        conn.execute("UPDATE position_sessions SET deadline = 'x'")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn migration_0004_applies_to_a_0003_database() {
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
    ] {
        std::fs::write(migrations.path().join(name), sql).unwrap();
    }
    let mut conn = SqliteConnectOptions::new()
        .filename(dir.path().join(MAIN_DB))
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    sqlx::migrate::Migrator::new(migrations.path())
        .await
        .unwrap()
        .run(&mut conn)
        .await
        .unwrap();
    sqlx::Connection::close(conn).await.unwrap();

    Store::open(dir.path()).await.unwrap();
    let mut conn = raw(dir.path()).await;
    let (delay,): (String,) =
        sqlx::query_as("SELECT value FROM settings WHERE key = 'ballot_delay_max_seconds'")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(delay, "20");
    conn.execute("SELECT suspended_at FROM position_sessions")
        .await
        .unwrap();
    conn.execute("SELECT elected_nominee_id, elected_reason FROM positions")
        .await
        .unwrap();
}

#[tokio::test]
async fn migration_0005_applies_to_a_0004_database_and_keeps_the_operator() {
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
    ] {
        std::fs::write(migrations.path().join(name), sql).unwrap();
    }
    let mut conn = SqliteConnectOptions::new()
        .filename(dir.path().join(MAIN_DB))
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    sqlx::migrate::Migrator::new(migrations.path())
        .await
        .unwrap()
        .run(&mut conn)
        .await
        .unwrap();
    // A 0004 database as it stands today: an operator with a TOTP secret and the
    // last accepted TOTP step in `settings`.
    conn.execute(
        sqlx::query(
            "INSERT INTO operator (username, password_hash, totp_secret) VALUES ('admin', '$argon2id$stub', ?)",
        )
        .bind(vec![9u8; 20]),
    )
    .await
    .unwrap();
    conn.execute("INSERT INTO settings (key, value) VALUES ('last_totp_step', '57000000')")
        .await
        .unwrap();
    sqlx::Connection::close(conn).await.unwrap();

    let store = Store::open(dir.path()).await.unwrap();

    // The account survives, and its old secret is kept so TOTP can return.
    let operator = store.operator().await.unwrap().unwrap();
    assert_eq!(operator.username, "admin");
    assert_eq!(operator.password_hash, "$argon2id$stub");
    let mut conn = raw(dir.path()).await;
    let (secret,): (Option<Vec<u8>>,) = sqlx::query_as("SELECT totp_secret FROM operator")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(secret, Some(vec![9u8; 20]));
    // The step record is gone; other settings stay.
    let (steps,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM settings WHERE key = 'last_totp_step'")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(steps, 0);
    let (delay,): (String,) =
        sqlx::query_as("SELECT value FROM settings WHERE key = 'ballot_delay_max_seconds'")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(delay, "20");

    // The username is still unique and still cannot be blank.
    assert!(
        conn.execute("INSERT INTO operator (username, password_hash) VALUES ('admin', 'x')")
            .await
            .is_err()
    );
    assert!(
        conn.execute("INSERT INTO operator (username, password_hash) VALUES ('  ', 'x')")
            .await
            .is_err()
    );

    // A new account needs no secret.
    conn.execute("DELETE FROM operator").await.unwrap();
    store
        .create_operator("second", "$argon2id$other")
        .await
        .unwrap();
    let (secret,): (Option<Vec<u8>>,) = sqlx::query_as("SELECT totp_secret FROM operator")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(secret, None);
}

#[tokio::test]
async fn damaged_database_files_fail_the_named_check() {
    for (file, expected) in [
        (MAIN_DB, "integrity_check of main.db"),
        (BALLOTS_DB, "integrity_check of ballots.db"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(file), "not a database ".repeat(1000)).unwrap();
        assert!(matches!(
            Store::open_checked(dir.path()).await,
            Err(StoreError::StartupCheck { check, .. }) if check == expected
        ));
    }
}

#[tokio::test]
async fn broken_foreign_key_and_tampered_audit_chain_abort_the_start() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path())
        .await
        .unwrap()
        .append_audit("system", "app_start", "one")
        .await
        .unwrap();
    let (_, report) = Store::open_checked(dir.path()).await.unwrap();
    assert_eq!(report.audit_entries, 1);

    let mut conn = raw(dir.path()).await;
    conn.execute("DROP TRIGGER audit_log_no_update")
        .await
        .unwrap();
    conn.execute("UPDATE audit_log SET detail = 'edited'")
        .await
        .unwrap();
    assert!(matches!(
        Store::open_checked(dir.path()).await,
        Err(StoreError::StartupCheck {
            check: "audit chain verification",
            ..
        })
    ));

    conn.execute("INSERT INTO voter_corrections (voter_id, field) VALUES (999, 'x')")
        .await
        .unwrap();
    assert!(matches!(
        Store::open_checked(dir.path()).await,
        Err(StoreError::StartupCheck {
            check: "foreign_key_check of main.db",
            ..
        })
    ));
}

#[tokio::test]
async fn voiding_flags_every_session_of_the_round_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (_, [first, second, _]) = open_election(&store).await;
    let mut conn = raw(dir.path()).await;

    // Void from an open session, from a closed one, and again after a rerun.
    let open = store.start_session(first, Stage::One, 60).await.unwrap();
    store.void_position(first, "mistake").await.unwrap();
    let closed = store.start_session(first, Stage::One, 60).await.unwrap();
    store
        .close_session(closed.session_id, CloseTrigger::Operator)
        .await
        .unwrap();
    store.void_position(first, "rerun").await.unwrap();

    type FlagRow = (i64, Option<String>, Option<String>, Option<String>);
    let rows: Vec<FlagRow> = sqlx::query_as(
        "SELECT id, closed_at, voided_at, void_reason FROM position_sessions ORDER BY id",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, open.session_id);
    assert_eq!(rows[0].3.as_deref(), Some("mistake"));
    assert_eq!(rows[1].0, closed.session_id);
    assert!(rows[1].1.is_some(), "closed_at is kept");
    assert!(rows[1].2.is_some(), "the closed row is flagged");
    assert_eq!(rows[1].3.as_deref(), Some("rerun"));

    // A voided row never changes again, and a closed row may only gain the flag.
    for sql in [
        "UPDATE position_sessions SET void_reason = 'other' WHERE id = 2",
        "UPDATE position_sessions SET voided_at = NULL, void_reason = NULL WHERE id = 2",
    ] {
        assert!(conn.execute(sql).await.is_err(), "{sql}");
    }
    let other = store.start_session(second, Stage::One, 60).await.unwrap();
    store
        .close_session(other.session_id, CloseTrigger::Operator)
        .await
        .unwrap();
    for sql in [
        "UPDATE position_sessions SET closed_at = 'x' WHERE id = 3",
        "UPDATE position_sessions SET extended_seconds = 5 WHERE id = 3",
        "UPDATE position_sessions SET suspended_at = 'x' WHERE id = 3",
        "UPDATE position_sessions SET deadline = 'x' WHERE id = 3",
    ] {
        assert!(conn.execute(sql).await.is_err(), "{sql}");
    }
}

#[tokio::test]
async fn opening_an_election_makes_one_stamp_key_and_nothing_logs_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (election, _) = open_election(&store).await;
    let mut conn = raw(dir.path()).await;
    let rows: Vec<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?")
        .bind(format!("stamp_key_{election}"))
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let key = &rows[0].0;
    assert_eq!(key.len(), 64);
    assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
    // The key is never written to the audit log.
    let details: Vec<(String,)> = sqlx::query_as("SELECT detail FROM audit_log")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert!(details.iter().all(|(d,)| !d.contains(key.as_str())));
}

#[tokio::test]
async fn participation_is_recorded_once_and_a_retry_gets_the_same_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (election, [first, _, _]) = open_election(&store).await;
    let started = store.start_session(first, Stage::One, 60).await.unwrap();
    let mut conn = raw(dir.path()).await;
    let (voter,): (i64,) = sqlx::query_as("SELECT id FROM voters LIMIT 1")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let (hex,): (String,) = sqlx::query_as("SELECT value FROM settings WHERE key = ?")
        .bind(format!("stamp_key_{election}"))
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let mut key = [0_u8; 32];
    for (slot, pair) in key.iter_mut().zip(hex.as_bytes().chunks(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
    }
    let entry = ParticipationEntry {
        voter_id: voter,
        position_session_id: started.session_id,
    };

    assert_eq!(
        store.participation_count(started.session_id).await.unwrap(),
        0
    );
    let first_try = store.record_participation(vec![entry]).await.unwrap();
    assert_eq!(first_try.len(), 1);
    assert!(first_try[0].newly_recorded);
    assert_eq!(
        first_try[0].receipt_stamp,
        election_core::ballot::receipt_stamp(&key, voter, started.session_id)
    );
    let retry = store.record_participation(vec![entry]).await.unwrap();
    assert!(!retry[0].newly_recorded);
    assert_eq!(retry[0].receipt_stamp, first_try[0].receipt_stamp);
    assert_eq!(
        store.participation_count(started.session_id).await.unwrap(),
        1
    );
    assert_eq!(store.turnout(started.session_id).await.unwrap(), 1);
    assert_eq!(store.ballot_count(started.session_id).await.unwrap(), 0);
}

#[tokio::test]
async fn an_unknown_session_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (_, [first, _, _]) = open_election(&store).await;
    let started = store.start_session(first, Stage::One, 60).await.unwrap();
    let mut conn = raw(dir.path()).await;
    let (voter,): (i64,) = sqlx::query_as("SELECT id FROM voters LIMIT 1")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let good = ParticipationEntry {
        voter_id: voter,
        position_session_id: started.session_id,
    };
    let bad = ParticipationEntry {
        voter_id: voter,
        position_session_id: started.session_id + 1000,
    };
    assert!(matches!(
        store.record_participation(vec![good, bad]).await,
        Err(StoreError::InvalidReference(_))
    ));
    // The whole group rolled back, including the good entry.
    assert_eq!(
        store.participation_count(started.session_id).await.unwrap(),
        0
    );
}

#[tokio::test]
async fn participation_rows_still_carry_no_time_or_order_and_stay_append_only() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path()).await.unwrap();
    let mut conn = raw(dir.path()).await;
    let columns: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM pragma_table_info('participation')")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    let names: Vec<&str> = columns.iter().map(|(n,)| n.as_str()).collect();
    assert_eq!(names, ["voter_id", "position_session_id", "receipt_stamp"]);
    let (without_rowid,): (i64,) =
        sqlx::query_as("SELECT wr FROM pragma_table_list('participation')")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(without_rowid, 1);
    let index: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND name = 'participation_by_session'",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    assert_eq!(index.len(), 1);
}

#[tokio::test]
async fn signing_key_and_backup_recipient_are_imported_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (election, _) = open_election(&store).await;

    let key = [9_u8; 32];
    let fingerprint = store
        .import_signing_public_key(election, &key)
        .await
        .unwrap();
    assert_eq!(fingerprint, election_core::audit::sha256_hex(&key));
    // The same key again is accepted and adds nothing.
    assert_eq!(
        store
            .import_signing_public_key(election, &key)
            .await
            .unwrap(),
        fingerprint
    );
    assert!(matches!(
        store.import_signing_public_key(election, &[8_u8; 32]).await,
        Err(StoreError::KeyAlreadyImported)
    ));
    assert!(matches!(
        store.import_signing_public_key(election, &[1_u8; 31]).await,
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(
        store.signing_public_key_hex(election).await.unwrap(),
        Some("09".repeat(32))
    );

    let recipient = format!("age1{}", "q".repeat(58));
    let recipient_fp = store
        .import_backup_recipient(election, &recipient)
        .await
        .unwrap();
    assert_eq!(
        recipient_fp,
        election_core::audit::sha256_hex(recipient.as_bytes())
    );
    assert_eq!(
        store.backup_recipient(election).await.unwrap(),
        Some(recipient.clone())
    );
    for bad in ["not-a-key", "age1abc!", ""] {
        assert!(
            matches!(
                store.import_backup_recipient(election, bad).await,
                Err(StoreError::InvalidReference(_))
            ),
            "{bad}"
        );
    }
    assert!(matches!(
        store.import_signing_public_key(9999, &key).await,
        Err(StoreError::ElectionState)
    ));

    // One audit entry per key, holding the fingerprint and never the key.
    let mut conn = raw(dir.path()).await;
    for (action, fp) in [
        ("signing_public_key_imported", &fingerprint),
        ("backup_recipient_imported", &recipient_fp),
    ] {
        let details: Vec<(String,)> =
            sqlx::query_as("SELECT detail FROM audit_log WHERE action = ?")
                .bind(action)
                .fetch_all(&mut conn)
                .await
                .unwrap();
        assert_eq!(details.len(), 1, "{action}");
        assert!(details[0].0.contains(fp.as_str()));
        assert!(!details[0].0.contains(&"09".repeat(32)));
        assert!(!details[0].0.contains(&recipient));
    }
    store.verify_audit_chain().await.unwrap();
}

#[tokio::test]
async fn imported_key_settings_are_write_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (election, _) = open_election(&store).await;
    store
        .import_signing_public_key(election, &[9_u8; 32])
        .await
        .unwrap();
    let mut conn = raw(dir.path()).await;
    let key = format!("signing_public_key_{election}");
    assert!(
        sqlx::query("UPDATE settings SET value = 'x' WHERE key = ?")
            .bind(&key)
            .execute(&mut conn)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM settings WHERE key = ?")
            .bind(&key)
            .execute(&mut conn)
            .await
            .is_err()
    );
    // Other settings still change.
    assert!(
        sqlx::query("UPDATE settings SET value = '30' WHERE key = 'ballot_delay_max_seconds'")
            .execute(&mut conn)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn result_tables_are_write_once() {
    let dir = tempfile::tempdir().unwrap();
    let _store = Store::open(dir.path()).await.unwrap();
    let mut conn = raw(dir.path()).await;

    // Evidence packages: no update, no delete.
    conn.execute("INSERT INTO evidence_packages (position_session_id, package) VALUES (1, x'01')")
        .await
        .unwrap();
    for sql in [
        "UPDATE evidence_packages SET package = x'02'",
        "DELETE FROM evidence_packages",
    ] {
        assert!(conn.execute(sql).await.is_err(), "{sql}");
    }

    // Approvals: no update, no delete.
    conn.execute("INSERT INTO approvals (position_session_id, approved_list) VALUES (1, '[]')")
        .await
        .unwrap();
    for sql in [
        "UPDATE approvals SET approved_list = '[1]'",
        "DELETE FROM approvals",
    ] {
        assert!(conn.execute(sql).await.is_err(), "{sql}");
    }

    // Tallies: content is final; publication sets two fields once.
    conn.execute(
        "INSERT INTO tallies (position_session_id, counts, invalid_count, merkle_root)
         VALUES (1, '{}', 0, 'root')",
    )
    .await
    .unwrap();
    for sql in [
        "UPDATE tallies SET counts = '{\"1\":5}'",
        "UPDATE tallies SET invalid_count = 1",
        "UPDATE tallies SET merkle_root = 'other'",
        "UPDATE tallies SET signature = x'00'",
        "DELETE FROM tallies",
    ] {
        assert!(conn.execute(sql).await.is_err(), "{sql}");
    }
    conn.execute(
        "UPDATE tallies SET published_at = '2026-12-06T09:00:00Z', publish_reason = 'reviewed'",
    )
    .await
    .unwrap();
    for sql in [
        "UPDATE tallies SET published_at = '2026-12-06T10:00:00Z'",
        "UPDATE tallies SET publish_reason = 'again'",
    ] {
        assert!(conn.execute(sql).await.is_err(), "{sql}");
    }
}
