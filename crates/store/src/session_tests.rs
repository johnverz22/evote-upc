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

// ---- M7.0 group 4: ballot reads, sealing and the seeding helper -------------

/// Ballots written the way M6.6 will write them, sealed to an invented key.
struct Seeded {
    secret: crypto_box::SecretKey,
    codes: Vec<[u8; election_core::ballot::INCLUSION_CODE_LEN]>,
}

/// Writes one sealed ballot per entry of `choices` for `session_id` to
/// `ballots.db`, in random-id order (no insertion order carries meaning), and
/// one participation row per voter in `voters`. The two counts may differ, so
/// a test can build the `B > P` case of plan 9.2.
async fn seed_session(
    dir: &Path,
    store: &Store,
    session_id: i64,
    choices: &[election_core::ballot::Choice],
    voters: &[i64],
) -> Seeded {
    use crypto_box::{SecretKey, aead::OsRng};
    use election_core::ballot::{self, INCLUSION_CODE_LEN, PADDING_LEN};

    let secret = SecretKey::from_bytes([42_u8; 32]);
    let public = secret.public_key();
    let mut conn = SqliteConnectOptions::new()
        .filename(dir.join(BALLOTS_DB))
        .foreign_keys(false)
        .connect()
        .await
        .unwrap();
    let mut codes = Vec::new();
    for choice in choices {
        let mut code = [0_u8; INCLUSION_CODE_LEN];
        let mut padding = [0_u8; PADDING_LEN];
        let mut id = [0_u8; 16];
        getrandom::fill(&mut code).unwrap();
        getrandom::fill(&mut padding).unwrap();
        getrandom::fill(&mut id).unwrap();
        let plaintext = ballot::encode(u64::try_from(session_id).unwrap(), *choice, &padding);
        let sealed = public.seal(&mut OsRng, &plaintext).unwrap();
        assert_eq!(sealed.len(), ballot::SEALED_LEN);
        sqlx::query(
            "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
             VALUES (?, ?, ?, ?)",
        )
        .bind(id.as_slice())
        .bind(session_id)
        .bind(sealed)
        .bind(ballot::inclusion_hash(&code).as_slice())
        .execute(&mut conn)
        .await
        .unwrap();
        codes.push(code);
    }
    let entries = voters
        .iter()
        .map(|voter| ParticipationEntry {
            voter_id: *voter,
            position_session_id: session_id,
        })
        .collect();
    store.record_participation(entries).await.unwrap();
    Seeded { secret, codes }
}

/// Root computed without `election-core::merkle`: sort by hash, hash the
/// leaves, pair neighbours, promote an odd last node.
fn independent_root(mut ballots: Vec<(Vec<u8>, Vec<u8>)>) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    if ballots.is_empty() {
        return Sha256::digest(b"evote/merkle-empty/v1").into();
    }
    ballots.sort();
    let mut level: Vec<[u8; 32]> = ballots
        .iter()
        .map(|(hash, payload)| {
            let mut h = Sha256::new();
            h.update(b"evote/leaf/v1");
            h.update(hash);
            h.update(payload);
            h.finalize().into()
        })
        .collect();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|pair| match pair {
                [left, right] => {
                    let mut h = Sha256::new();
                    h.update(b"evote/node/v1");
                    h.update(left);
                    h.update(right);
                    h.finalize().into()
                }
                [only] => *only,
                _ => unreachable!(),
            })
            .collect();
    }
    level[0]
}

async fn started_first_session(dir: &Path) -> (Store, i64, i64) {
    let store = Store::open(dir).await.unwrap();
    let (_election, [first, ..]) = open_election(&store).await;
    let started = store.start_session(first, Stage::One, 60).await.unwrap();
    (store, started.session_id, first)
}

#[tokio::test]
async fn ballots_come_back_sorted_and_open_to_what_was_sealed() {
    use election_core::ballot::{self, Choice};
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    let choices = [
        Choice::Nominee(1),
        Choice::Abstain,
        Choice::Nominee(2),
        Choice::Nominee(1),
        Choice::Abstain,
    ];
    let seeded = seed_session(dir.path(), &store, session, &choices, &[]).await;
    let sorted = store.ballots_sorted(session).await.unwrap();

    assert_eq!(sorted.len(), choices.len());
    assert!(
        sorted
            .windows(2)
            .all(|w| w[0].inclusion_hash < w[1].inclusion_hash)
    );
    let mut expected: Vec<_> = seeded.codes.iter().map(ballot::inclusion_hash).collect();
    expected.sort();
    let got: Vec<_> = sorted.iter().map(|b| b.inclusion_hash).collect();
    assert_eq!(got, expected);
    let mut wires: Vec<u32> = sorted
        .iter()
        .map(|b| {
            let plain = seeded.secret.unseal(&b.sealed_payload).unwrap();
            ballot::decode(&plain).unwrap().choice.to_wire()
        })
        .collect();
    wires.sort_unstable();
    assert_eq!(wires, vec![0, 0, 1, 1, 2]);
    assert!(store.ballots_sorted(session + 1).await.unwrap().is_empty());
}

#[tokio::test]
async fn sealing_records_the_root_once_and_matches_an_independent_computation() {
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    seed_session(
        dir.path(),
        &store,
        session,
        &[Choice::Nominee(1), Choice::Abstain, Choice::Nominee(2)],
        &[],
    )
    .await;
    assert!(
        store.seal_session_ballots(session).await.is_err(),
        "an open session is never sealed"
    );
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();

    let before = audit_len(&store).await;
    let first = store.seal_session_ballots(session).await.unwrap();
    assert_eq!(first.count, 3);
    let independent = independent_root(
        store
            .ballots_sorted(session)
            .await
            .unwrap()
            .into_iter()
            .map(|b| (b.inclusion_hash.to_vec(), b.sealed_payload))
            .collect(),
    );
    assert_eq!(first.root, independent);
    assert_eq!(audit_len(&store).await, before + 1);

    let second = store.seal_session_ballots(session).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(
        audit_len(&store).await,
        before + 1,
        "a second call changes nothing"
    );
    let sealed_entries = store
        .recent_audit(10)
        .await
        .unwrap()
        .into_iter()
        .filter(|entry| entry.action == "ballots_sealed")
        .count();
    assert_eq!(sealed_entries, 1);
}

#[tokio::test]
async fn an_empty_session_seals_to_the_empty_root() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    let sealed = store.seal_session_ballots(session).await.unwrap();
    assert_eq!(sealed.count, 0);
    assert_eq!(sealed.root, election_core::merkle::empty_root());
    assert!(matches!(
        store.seal_session_ballots(session + 100).await,
        Err(StoreError::InvalidReference(_))
    ));
}

#[tokio::test]
async fn a_ballot_edited_outside_the_app_no_longer_matches_the_sealed_root() {
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    seed_session(
        dir.path(),
        &store,
        session,
        &[Choice::Nominee(1), Choice::Nominee(2)],
        &[],
    )
    .await;
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(session).await.unwrap();

    let mut conn = SqliteConnectOptions::new()
        .filename(dir.path().join(BALLOTS_DB))
        .connect()
        .await
        .unwrap();
    conn.execute("DROP TRIGGER ballots_no_update")
        .await
        .unwrap();
    conn.execute("UPDATE ballots SET sealed_payload = x'00'")
        .await
        .unwrap();
    assert!(matches!(
        store.seal_session_ballots(session).await,
        Err(StoreError::InvalidReference(_))
    ));
}

#[tokio::test]
async fn participation_for_reconcile_lists_participants_and_never_ballots() {
    use election_core::ballot::Choice;
    use election_core::reconcile::{R4, R4Reason, check_r4};
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    let mut conn = raw(dir.path()).await;
    let (voter,): (i64,) = sqlx::query_as("SELECT id FROM voters LIMIT 1")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    seed_session(dir.path(), &store, session, &[Choice::Abstain], &[voter]).await;

    let participants = store.participation_for_reconcile(session).await.unwrap();
    assert_eq!(participants.len(), 1);
    assert!(participants[0].on_roll);
    assert!(participants[0].in_scope, "the position is national");
    assert!(
        !participants[0].had_active_device,
        "nobody enrolled a device"
    );
    match check_r4(participants) {
        R4::Flagged(flags) => {
            assert_eq!(flags.len(), 1);
            assert_eq!(flags[0].reason, R4Reason::NoActiveDevice);
        }
        R4::Pass => panic!("a voter without a device must be flagged"),
    }
    assert!(matches!(
        store.participation_for_reconcile(session + 100).await,
        Err(StoreError::InvalidReference(_))
    ));
}

// ---- M7.2 group 1: reconciliation runner ------------------------------------

use election_core::reconcile::{R1, R2, R3, R4};

async fn closed_sealed(
    dir: &Path,
    choices: &[election_core::ballot::Choice],
    voters: &[i64],
) -> (Store, i64) {
    let (store, session, _) = started_first_session(dir).await;
    seed_session(dir, &store, session, choices, voters).await;
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(session).await.unwrap();
    (store, session)
}

async fn only_voter(dir: &Path) -> i64 {
    let mut conn = raw(dir).await;
    let (voter,): (i64,) = sqlx::query_as("SELECT id FROM voters LIMIT 1")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    voter
}

async fn reconciliation_entries(store: &Store) -> Vec<String> {
    store
        .recent_audit(50)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "reconciliation")
        .map(|e| e.detail)
        .collect()
}

#[tokio::test]
async fn a_clean_session_passes_and_each_run_leaves_one_entry() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    let run = store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(run.integrity_ok() && run.allows_tally() && run.allows_publish(false));
    assert_eq!(run.r4, R4::Pass);
    store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    let entries = reconciliation_entries(&store).await;
    assert_eq!(entries.len(), 2);
    assert!(entries[0].contains("r1=pass; r2=pass; r3=pass; r4=pass"));
}

#[tokio::test]
async fn more_ballots_than_participants_fails_r1() {
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    let voter = only_voter(dir.path()).await;
    seed_session(
        dir.path(),
        &store,
        session,
        &[Choice::Abstain, Choice::Nominee(1)],
        &[voter],
    )
    .await;
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(session).await.unwrap();
    let run = store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert_eq!(
        run.r1,
        R1::UnreceiptedBallots {
            participation: 1,
            ballots: 2
        }
    );
    assert!(!run.allows_tally());
}

#[tokio::test]
async fn a_spool_leftover_fails_r2() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    let run = store
        .reconcile_session(
            session,
            SpoolState {
                segments_remaining: 1,
                spooled_not_committed: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        run.r2,
        R2::Fail {
            segments_remaining: 1,
            spooled_not_committed: 2
        }
    );
    assert!(!run.allows_tally());
}

#[tokio::test]
async fn an_unsealed_session_has_no_recorded_root() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    let run = store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert_eq!(run.r3, R3::NoRecordedRoot);
}

async fn ballots_conn(dir: &Path) -> SqliteConnection {
    SqliteConnectOptions::new()
        .filename(dir.join(BALLOTS_DB))
        .connect()
        .await
        .unwrap()
}

#[tokio::test]
async fn an_edited_deleted_or_extra_ballot_fails_r3() {
    use election_core::ballot::Choice;
    let choices = [Choice::Nominee(1), Choice::Nominee(2), Choice::Abstain];
    for fault in ["edit", "delete", "extra"] {
        let dir = tempfile::tempdir().unwrap();
        let (store, session) = closed_sealed(dir.path(), &choices, &[]).await;
        let mut conn = ballots_conn(dir.path()).await;
        match fault {
            "edit" => {
                conn.execute("DROP TRIGGER ballots_no_update")
                    .await
                    .unwrap();
                conn.execute("UPDATE ballots SET sealed_payload = x'00'")
                    .await
                    .unwrap();
            }
            "delete" => {
                conn.execute("DROP TRIGGER ballots_no_delete")
                    .await
                    .unwrap();
                conn.execute("DELETE FROM ballots WHERE id = (SELECT id FROM ballots LIMIT 1)")
                    .await
                    .unwrap();
            }
            _ => {
                sqlx::query(
                    "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
                     VALUES (?, ?, x'01', ?)",
                )
                .bind([7_u8; 16].as_slice())
                .bind(session)
                .bind([7_u8; 32].as_slice())
                .execute(&mut conn)
                .await
                .unwrap();
            }
        }
        let run = store
            .reconcile_session(session, SpoolState::EMPTY)
            .await
            .unwrap();
        assert!(
            matches!(run.r3, R3::RootMismatch { .. }),
            "{fault}: {:?}",
            run.r3
        );
        assert!(!run.allows_tally(), "{fault}");
    }
}

#[tokio::test]
async fn an_edited_audit_entry_fails_r3_as_a_broken_chain() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    let mut conn = raw(dir.path()).await;
    conn.execute("DROP TRIGGER audit_log_no_update")
        .await
        .unwrap();
    conn.execute("UPDATE audit_log SET detail = 'edited' WHERE action = 'session_started'")
        .await
        .unwrap();
    let run = store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(matches!(run.r3, R3::ChainBroken(_)), "{:?}", run.r3);
}

#[tokio::test]
async fn an_r4_flag_blocks_publish_until_acknowledged_but_not_the_tally() {
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    let voter = only_voter(dir.path()).await;
    seed_session(dir.path(), &store, session, &[Choice::Abstain], &[voter]).await;
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(session).await.unwrap();
    let run = store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(run.allows_tally(), "an R4 flag never blocks the tally");
    assert!(matches!(run.r4, R4::Flagged(_)));
    assert!(!run.allows_publish(false));
    assert!(run.allows_publish(true));
}

// ---- M7.1 group 2: writing the tally ----------------------------------------

fn tally_write() -> TallyWrite {
    TallyWrite {
        counts_json: r#"{"1":2,"2":0,"abstain":1,"invalid":0}"#.to_owned(),
        votes_total: 2,
        abstain: 1,
        invalid: 0,
        merkle_root: "ab".repeat(32),
        signature: vec![7_u8; 64],
        package: b"{\"package\":true}".to_vec(),
    }
}

#[tokio::test]
async fn a_tally_is_written_once_with_its_package_and_one_counts_only_entry() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    assert!(store.stored_tally(session).await.unwrap().is_none());
    let before = audit_len(&store).await;
    store.record_tally(session, tally_write()).await.unwrap();
    assert_eq!(audit_len(&store).await, before + 1);
    let stored = store.stored_tally(session).await.unwrap().unwrap();
    assert_eq!(stored.counts_json, tally_write().counts_json);
    assert_eq!(stored.package, tally_write().package);
    assert_eq!(stored.signature, vec![7_u8; 64]);
    assert!(!stored.published);
    let entry = store.recent_audit(1).await.unwrap().pop().unwrap();
    assert_eq!(entry.action, "tally_computed");
    assert_eq!(
        entry.detail,
        format!("session_id={session}; votes=2; abstain=1; invalid=0")
    );

    assert!(matches!(
        store.record_tally(session, tally_write()).await,
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(
        audit_len(&store).await,
        before + 1,
        "a refused tally writes nothing"
    );
}

#[tokio::test]
async fn an_open_or_unknown_session_cannot_be_tallied() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    let before = audit_len(&store).await;
    assert!(store.record_tally(session, tally_write()).await.is_err());
    assert!(
        store
            .record_tally(session + 50, tally_write())
            .await
            .is_err()
    );
    assert_eq!(audit_len(&store).await, before);
    assert!(store.stored_tally(session).await.unwrap().is_none());
}

// ---- M7.1 group 3: the facts the evidence package is built from -------------

#[tokio::test]
async fn evidence_facts_hold_the_session_and_no_choice() {
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(
        dir.path(),
        &[Choice::Nominee(1), Choice::Abstain, Choice::Nominee(1)],
        &[],
    )
    .await;
    let facts = store.evidence_facts(session).await.unwrap();
    assert_eq!(facts.session_id, session);
    assert_eq!(facts.stage, Stage::One);
    assert_eq!(facts.ballots.len(), 3);
    assert!(
        facts
            .ballots
            .windows(2)
            .all(|pair| pair[0].inclusion_hash < pair[1].inclusion_hash)
    );
    let sealed = store.recorded_sealed_root(session).await.unwrap();
    assert!(sealed.is_some());
    assert_eq!(facts.recorded_root, sealed);
    assert_eq!(facts.roll_hash.len(), 64);
    assert!(!facts.candidates.is_empty());
    assert_eq!(facts.audit, store.audit_entries().await.unwrap());
    assert_eq!(facts.signing_public_key_hex, None);
}

#[tokio::test]
async fn evidence_facts_are_refused_for_an_open_or_unknown_session() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    assert!(matches!(
        store.evidence_facts(session).await,
        Err(StoreError::InvalidReference(_))
    ));
    assert!(store.evidence_facts(session + 50).await.is_err());
}
