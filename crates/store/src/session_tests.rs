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
    // Ben is on the roll but never enrolls a phone, so R counts Ana only and the
    // R4 tests have a participant with no device (`unenrolled_voter`).
    store
        .add_roll_voter(
            election,
            roll::Voter {
                first_name: "Ben".into(),
                middle_name: None,
                last_name: "Example".into(),
                license_number: "L-2".into(),
                birth_date: "1990-01-01".into(),
                sex: "M".into(),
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
    crate::tests::enroll_voters(store, election, &["L-1"]).await;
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

// ---------------------------------------------------------------------------
// M6.4: submit, spool and group commit
// ---------------------------------------------------------------------------

mod submit {
    use std::io;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use election_core::ballot::SEALED_LEN;
    use election_core::spool::{RECORD_LEN, decode};

    use super::*;
    use crate::{BallotTotals, DiskSpool, SpoolBatch};
    use sqlx::Connection;

    type SharedHashes = Arc<Mutex<std::collections::HashSet<(i64, [u8; 32])>>>;

    /// A spool that keeps nothing on disk, counts durable appends and can be
    /// told to fail them.
    #[derive(Clone, Default)]
    struct FakeSpool {
        appends: Arc<Mutex<Vec<(i64, usize)>>>,
        fail: Arc<AtomicBool>,
        hashes: SharedHashes,
    }

    impl SpoolFiles for FakeSpool {
        fn append_durable(&mut self, session: i64, records: &[Vec<u8>]) -> io::Result<()> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(io::Error::other("injected fdatasync failure"));
            }
            self.appends.lock().unwrap().push((session, records.len()));
            let mut hashes = self.hashes.lock().unwrap();
            for bytes in records {
                let decoded = decode(bytes);
                if let Some(record) = decoded.records.first() {
                    hashes.insert((session, record.inclusion_hash));
                }
            }
            Ok(())
        }

        fn contains_inclusion_hash(
            &mut self,
            session: i64,
            inclusion_hash: &[u8; 32],
        ) -> io::Result<bool> {
            Ok(self
                .hashes
                .lock()
                .unwrap()
                .contains(&(session, *inclusion_hash)))
        }

        fn hashes(&mut self, session: i64) -> io::Result<Vec<[u8; 32]>> {
            Ok(self
                .hashes
                .lock()
                .unwrap()
                .iter()
                .filter(|(owner, _)| *owner == session)
                .map(|(_, hash)| *hash)
                .collect())
        }
    }

    /// An open election with `voters` voters and one two-nominee position.
    async fn election_with_voters(store: &Store, voters: usize) -> (i64, Vec<i64>) {
        store.create_district("North").await.unwrap();
        store.create_section("North", "Alpha").await.unwrap();
        let election = store
            .create_election("Test", "2026-12-06", ElectionScope::National)
            .await
            .unwrap();
        store.start_registration(election).await.unwrap();
        let position = store
            .create_position(
                election,
                PositionInput {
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
        for n in 0..2 {
            store
                .add_outside_nominee(position, &format!("Nominee {n}"), None, "invited")
                .await
                .unwrap();
        }
        store.mark_position_ready(position).await.unwrap();
        for n in 0..voters {
            store
                .add_roll_voter(
                    election,
                    roll::Voter {
                        first_name: format!("Voter{n}"),
                        middle_name: None,
                        last_name: "Example".into(),
                        license_number: format!("L-{n}"),
                        birth_date: "1990-01-01".into(),
                        sex: "F".into(),
                        district: "North".into(),
                        section: "Alpha".into(),
                        license_level: None,
                    },
                )
                .await
                .unwrap();
        }
        store
            .import_election_public_key(election, &[7; 32])
            .await
            .unwrap();
        crate::tests::enroll_everyone(store, election).await;
        store.open_election(election, "start").await.unwrap();
        let ids: Vec<(i64,)> = sqlx::query_as("SELECT id FROM voters ORDER BY id")
            .fetch_all(&store.main_read)
            .await
            .unwrap();
        (position, ids.into_iter().map(|(id,)| id).collect())
    }

    fn item(voter: i64, session: i64, seed: u8, may_commit: bool) -> SubmitItem {
        SubmitItem {
            voter_id: voter,
            position_session_id: session,
            inclusion_hash: [seed; 32],
            sealed_payload: [seed ^ 0xa5; SEALED_LEN],
            may_commit: Box::new(move || may_commit),
        }
    }

    #[tokio::test]
    async fn a_submit_is_spooled_then_recorded_and_gets_the_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (position, voters) = election_with_voters(&store, 1).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;

        let outcome = store
            .submit_ballot(item(voters[0], session, 1, true))
            .await
            .unwrap();
        let SubmitOutcome::Receipt { receipt_stamp } = outcome else {
            panic!("expected a receipt, got {outcome:?}");
        };
        assert_eq!(receipt_stamp.len(), 64);
        assert_eq!(store.participation_count(session).await.unwrap(), 1);
        // Nothing reaches ballots.db until the batch writer (M6.6).
        assert_eq!(store.ballot_count(session).await.unwrap(), 0);

        // The spool holds exactly one whole record, with no voter data in it.
        let segment = dir.path().join(format!("spool/session-{session}/0.seg"));
        let bytes = std::fs::read(&segment).unwrap();
        assert_eq!(bytes.len(), RECORD_LEN);
        let decoded = decode(&bytes);
        assert_eq!(decoded.records.len(), 1);
        assert_eq!(decoded.records[0].position_session_id, session);
        assert_eq!(decoded.records[0].inclusion_hash, [1; 32]);
        assert_eq!(decoded.records[0].sealed_payload, [1 ^ 0xa5; SEALED_LEN]);
    }

    #[tokio::test]
    async fn a_second_submit_from_the_same_voter_spools_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (position, voters) = election_with_voters(&store, 1).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        let first = store
            .submit_ballot(item(voters[0], session, 1, true))
            .await
            .unwrap();
        let same = store
            .submit_ballot(item(voters[0], session, 1, true))
            .await
            .unwrap();
        assert_eq!(same, first);
        let again = store
            .submit_ballot(item(voters[0], session, 2, true))
            .await
            .unwrap();
        assert_eq!(again, SubmitOutcome::AlreadyVoted);
        let segment = dir.path().join(format!("spool/session-{session}/0.seg"));
        assert_eq!(std::fs::metadata(segment).unwrap().len(), RECORD_LEN as u64);
        assert_eq!(store.participation_count(session).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_retry_after_a_crash_completes_the_unreceipted_ballot_once() {
        let dir = tempfile::tempdir().unwrap();
        let spool = FakeSpool::default();
        let store = Store::open_with_spool(dir.path(), Box::new(spool.clone()))
            .await
            .unwrap();
        let (position, voters) = election_with_voters(&store, 2).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;

        // A crash between the spool fsync and the participation commit leaves a
        // durable ballot with no row: D = B - P = 1.
        spool.hashes.lock().unwrap().insert((session, [5; 32]));
        assert_eq!(store.participation_count(session).await.unwrap(), 0);

        // The owner never got a receipt and retries with the same code (rule 3):
        // a row and the stamp, and no second ballot in the spool.
        let completed = store
            .submit_ballot(item(voters[0], session, 5, true))
            .await
            .unwrap();
        assert!(matches!(completed, SubmitOutcome::Receipt { .. }));
        assert_eq!(store.participation_count(session).await.unwrap(), 1);
        assert!(spool.appends.lock().unwrap().is_empty());

        // D is now 0, so the same code from another voter is refused (rule 4)
        // and nothing is written.
        let refused = store
            .submit_ballot(item(voters[1], session, 5, true))
            .await
            .unwrap();
        assert_eq!(refused, SubmitOutcome::CodeRefused);
        assert_eq!(store.participation_count(session).await.unwrap(), 1);
        assert!(spool.appends.lock().unwrap().is_empty());

        // The owner retrying again gets the identical receipt (rule 2).
        let again = store
            .submit_ballot(item(voters[0], session, 5, true))
            .await
            .unwrap();
        assert_eq!(again, completed);
    }

    #[tokio::test]
    async fn a_counted_code_is_refused_for_a_voter_without_a_row() {
        let dir = tempfile::tempdir().unwrap();
        let spool = FakeSpool::default();
        let store = Store::open_with_spool(dir.path(), Box::new(spool.clone()))
            .await
            .unwrap();
        let (position, voters) = election_with_voters(&store, 2).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        let first = store
            .submit_ballot(item(voters[0], session, 1, true))
            .await
            .unwrap();
        assert!(matches!(first, SubmitOutcome::Receipt { .. }));

        let refused = store
            .submit_ballot(item(voters[1], session, 1, true))
            .await
            .unwrap();
        assert_eq!(refused, SubmitOutcome::CodeRefused);
        assert_eq!(store.participation_count(session).await.unwrap(), 1);
        assert_eq!(*spool.appends.lock().unwrap(), vec![(session, 1)]);
    }

    #[tokio::test]
    async fn two_voters_in_one_group_cannot_share_a_fresh_code() {
        let dir = tempfile::tempdir().unwrap();
        let spool = FakeSpool::default();
        let store = Store::open_with_spool(dir.path(), Box::new(spool.clone()))
            .await
            .unwrap();
        let (position, voters) = election_with_voters(&store, 2).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        let outcomes = futures_join_all([
            store.submit_ballot(item(voters[0], session, 3, true)),
            store.submit_ballot(item(voters[1], session, 3, true)),
        ])
        .await;
        let receipts = outcomes
            .iter()
            .filter(|outcome| matches!(outcome, Ok(SubmitOutcome::Receipt { .. })))
            .count();
        let refused = outcomes
            .iter()
            .filter(|outcome| matches!(outcome, Ok(SubmitOutcome::CodeRefused)))
            .count();
        assert_eq!((receipts, refused), (1, 1));
        assert_eq!(store.participation_count(session).await.unwrap(), 1);
        assert_eq!(*spool.appends.lock().unwrap(), vec![(session, 1)]);
    }

    #[tokio::test]
    async fn same_code_submits_in_one_writer_group_share_one_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let spool = FakeSpool::default();
        let store = Store::open_with_spool(dir.path(), Box::new(spool.clone()))
            .await
            .unwrap();
        let (position, voters) = election_with_voters(&store, 1).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        let futures = (0..2).map(|_| store.submit_ballot(item(voters[0], session, 9, true)));
        let outcomes = futures_join_all(futures).await;
        let first = outcomes[0].as_ref().unwrap();
        let second = outcomes[1].as_ref().unwrap();
        assert_eq!(first, second);
        assert!(matches!(first, SubmitOutcome::Receipt { .. }));
        assert_eq!(store.participation_count(session).await.unwrap(), 1);
        assert_eq!(*spool.appends.lock().unwrap(), vec![(session, 1)]);
    }

    #[tokio::test]
    async fn a_refused_permit_spools_and_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (position, voters) = election_with_voters(&store, 1).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        let outcome = store
            .submit_ballot(item(voters[0], session, 1, false))
            .await
            .unwrap();
        assert_eq!(outcome, SubmitOutcome::Closed);
        assert_eq!(store.participation_count(session).await.unwrap(), 0);
        assert!(!dir.path().join("spool").exists());
    }

    #[tokio::test]
    async fn a_failed_fdatasync_issues_no_receipt_and_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let spool = FakeSpool::default();
        spool.fail.store(true, Ordering::SeqCst);
        let store = Store::open_with_spool(dir.path(), Box::new(spool.clone()))
            .await
            .unwrap();
        let (position, voters) = election_with_voters(&store, 1).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        let failed = store.submit_ballot(item(voters[0], session, 1, true)).await;
        assert!(matches!(failed, Err(StoreError::SubmitFailed(_))));
        assert_eq!(store.participation_count(session).await.unwrap(), 0);

        // Once the disk works again the same voter can submit.
        spool.fail.store(false, Ordering::SeqCst);
        let retry = store
            .submit_ballot(item(voters[0], session, 1, true))
            .await
            .unwrap();
        assert!(matches!(retry, SubmitOutcome::Receipt { .. }));
        assert_eq!(store.participation_count(session).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn submits_waiting_together_share_one_durable_append() {
        let dir = tempfile::tempdir().unwrap();
        let spool = FakeSpool::default();
        let store = Store::open_with_spool(dir.path(), Box::new(spool.clone()))
            .await
            .unwrap();
        let (position, voters) = election_with_voters(&store, 10).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        let submits = voters.iter().enumerate().map(|(n, voter)| {
            store.submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
        });
        let outcomes = futures_join_all(submits).await;
        assert!(
            outcomes
                .into_iter()
                .all(|o| matches!(o, Ok(SubmitOutcome::Receipt { .. })))
        );
        assert_eq!(store.participation_count(session).await.unwrap(), 10);
        // One fdatasync for the whole group, carrying all ten records.
        assert_eq!(*spool.appends.lock().unwrap(), vec![(session, 10)]);
    }

    #[tokio::test]
    async fn two_hundred_parallel_distinct_voters_never_get_a_refusal_with_a_row() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (position, voters) = election_with_voters(&store, 200).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        let outcomes = futures_join_all(voters.iter().enumerate().map(|(n, voter)| {
            store.submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
        }))
        .await;
        let mut receipts = 0_i64;
        for outcome in outcomes {
            match outcome {
                Ok(SubmitOutcome::Receipt { .. }) => receipts += 1,
                Err(StoreError::Busy) => {}
                other => panic!("unexpected submit outcome: {other:?}"),
            }
        }
        assert_eq!(store.participation_count(session).await.unwrap(), receipts);
        assert!(receipts > 0);
    }

    // -----------------------------------------------------------------------
    // M6.6: batch writer, replay and the close sequence
    // -----------------------------------------------------------------------

    /// A real spool whose segment deletion can be made to fail, to show that
    /// the spool is cleared only after the ballots are committed.
    struct DeleteFails {
        inner: DiskSpool,
        fail: Arc<AtomicBool>,
    }

    impl SpoolFiles for DeleteFails {
        fn append_durable(&mut self, session: i64, records: &[Vec<u8>]) -> io::Result<()> {
            self.inner.append_durable(session, records)
        }

        fn contains_inclusion_hash(
            &mut self,
            session: i64,
            inclusion_hash: &[u8; 32],
        ) -> io::Result<bool> {
            self.inner.contains_inclusion_hash(session, inclusion_hash)
        }

        fn hashes(&mut self, session: i64) -> io::Result<Vec<[u8; 32]>> {
            self.inner.hashes(session)
        }

        fn sessions(&mut self) -> io::Result<Vec<i64>> {
            self.inner.sessions()
        }

        fn begin_batch(&mut self, session: i64) -> io::Result<SpoolBatch> {
            self.inner.begin_batch(session)
        }

        fn finish_batch(&mut self, session: i64, batch: &SpoolBatch) -> io::Result<()> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(io::Error::other("injected delete failure"));
            }
            self.inner.finish_batch(session, batch)
        }
    }

    /// The `.seg` files a session still has, by name.
    fn segments(dir: &Path, session: i64) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(dir.join(format!("spool/session-{session}")))
                .map(|entries| {
                    entries
                        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                        .filter(|name| name.ends_with(".seg"))
                        .collect()
                })
                .unwrap_or_default();
        names.sort();
        names
    }

    /// Spool records still waiting for the session, read from its segments.
    fn spooled(dir: &Path, session: i64) -> usize {
        segments(dir, session)
            .iter()
            .map(|name| {
                let bytes =
                    std::fs::read(dir.join(format!("spool/session-{session}/{name}"))).unwrap();
                decode(&bytes).records.len()
            })
            .sum()
    }

    /// Waits until the writer has finished everything queued before this call,
    /// including a batch that runs right after a group commit. An empty
    /// participation group is a writer command that writes nothing.
    async fn barrier(store: &Store) {
        store.record_participation(Vec::new()).await.unwrap();
    }

    async fn open_session_with_voters(store: &Store, voters: usize) -> (i64, Vec<i64>) {
        let (position, voters) = election_with_voters(store, voters).await;
        let session = store
            .start_session(position, Stage::One, 60)
            .await
            .unwrap()
            .session_id;
        (session, voters)
    }

    async fn insert_ballot_directly(dir: &Path, session: i64, hash: [u8; 32]) {
        let mut conn = SqliteConnectOptions::new()
            .filename(dir.join(crate::BALLOTS_DB))
            .connect()
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
             VALUES (?, ?, ?, ?)",
        )
        .bind([7_u8; 16].as_slice())
        .bind(session)
        .bind(vec![1_u8; SEALED_LEN])
        .bind(hash.as_slice())
        .execute(&mut conn)
        .await
        .unwrap();
        conn.close().await.unwrap();
    }

    #[tokio::test]
    async fn nothing_reaches_ballots_db_below_twenty_until_the_close() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (session, voters) = open_session_with_voters(&store, 19).await;
        for (n, voter) in voters.iter().enumerate() {
            let outcome = store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
            assert!(matches!(outcome, SubmitOutcome::Receipt { .. }));
        }
        assert_eq!(store.ballot_count(session).await.unwrap(), 0);
        assert_eq!(spooled(dir.path(), session), 19);

        // The close runs the final batch, however few ballots wait.
        let totals = store.finish_session_ballots(session).await.unwrap();
        assert_eq!(
            totals,
            BallotTotals {
                participation: 19,
                ballots: 19
            }
        );
        assert_eq!(store.ballot_count(session).await.unwrap(), 19);
        assert_eq!(spooled(dir.path(), session), 0);
    }

    #[tokio::test]
    async fn at_twenty_the_batch_runs_shuffled_and_the_spool_keeps_taking_submits() {
        let dir = tempfile::tempdir().unwrap();
        let spool = DiskSpool::new(dir.path().join("spool"));
        let store = Store::open_with_spool_seeded(dir.path(), Box::new(spool), Some(42))
            .await
            .unwrap();
        let (session, voters) = open_session_with_voters(&store, 25).await;
        for (n, voter) in voters.iter().enumerate().take(19) {
            store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
        }
        assert_eq!(store.ballot_count(session).await.unwrap(), 0);

        // The twentieth waiting ballot starts the batch.
        store
            .submit_ballot(item(voters[19], session, 19, true))
            .await
            .unwrap();
        barrier(&store).await;
        assert_eq!(store.ballot_count(session).await.unwrap(), 20);
        assert_eq!(spooled(dir.path(), session), 0);
        assert_eq!(segments(dir.path(), session), vec!["1.seg".to_owned()]);

        // The ballots got their ids in shuffled order: the hash behind the k-th
        // id the seeded generator hands out is the k-th record of the shuffle,
        // and that order is not submit order.
        let mut shuffle = crate::writer::Shuffle::Seeded(42);
        let submit_order: Vec<u8> = (0..20).collect();
        let mut shuffled = submit_order.clone();
        shuffle.shuffle(&mut shuffled).unwrap();
        assert_ne!(shuffled, submit_order);
        for expected in shuffled {
            let id = shuffle.ballot_id().unwrap();
            let (hash,): (Vec<u8>,) =
                sqlx::query_as("SELECT inclusion_hash FROM ballots WHERE id = ?")
                    .bind(id.as_slice())
                    .fetch_one(&store.ballots_read)
                    .await
                    .unwrap();
            assert_eq!(hash, vec![expected; 32]);
        }

        // Submits after the batch land in the next segment and wait.
        for (n, voter) in voters.iter().enumerate().skip(20) {
            store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
        }
        assert_eq!(store.ballot_count(session).await.unwrap(), 20);
        assert_eq!(spooled(dir.path(), session), 5);
        assert_eq!(store.participation_count(session).await.unwrap(), 25);
    }

    #[tokio::test]
    async fn the_spool_is_cleared_only_after_the_ballots_are_committed() {
        let dir = tempfile::tempdir().unwrap();
        let fail = Arc::new(AtomicBool::new(true));
        let spool = DeleteFails {
            inner: DiskSpool::new(dir.path().join("spool")),
            fail: Arc::clone(&fail),
        };
        let store = Store::open_with_spool(dir.path(), Box::new(spool))
            .await
            .unwrap();
        let (session, voters) = open_session_with_voters(&store, 20).await;
        for (n, voter) in voters.iter().enumerate() {
            store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
        }
        barrier(&store).await;
        // The batch committed 20 ballots, then could not delete the segment: a
        // kill at that point. Both copies exist and nothing is counted twice.
        assert_eq!(store.ballot_count(session).await.unwrap(), 20);
        assert_eq!(spooled(dir.path(), session), 20);

        // Replay drops the records that are already in ballots.db.
        fail.store(false, Ordering::SeqCst);
        let replayed = store.replay_spool().await.unwrap();
        assert_eq!(replayed.len(), 1);
        assert_eq!((replayed[0].moved, replayed[0].dropped), (0, 20));
        assert_eq!(replayed[0].totals.unreceipted(), 0);
        assert_eq!(store.ballot_count(session).await.unwrap(), 20);
        assert_eq!(spooled(dir.path(), session), 0);
    }

    #[tokio::test]
    async fn a_kill_mid_batch_loses_nothing_and_creates_no_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (session, voters) = open_session_with_voters(&store, 3).await;
        for (n, voter) in voters.iter().enumerate() {
            store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
        }
        // One ballot of the segment is already in ballots.db, as after a batch
        // that committed and was killed before it deleted the segment.
        insert_ballot_directly(dir.path(), session, [1; 32]).await;

        let replayed = store.replay_spool().await.unwrap();
        assert_eq!((replayed[0].moved, replayed[0].dropped), (2, 1));
        assert_eq!(store.ballot_count(session).await.unwrap(), 3);
        assert_eq!(store.participation_count(session).await.unwrap(), 3);
        assert_eq!(replayed[0].totals.unreceipted(), 0);
        assert_eq!(spooled(dir.path(), session), 0);

        // Replaying again has nothing to do and logs nothing new.
        let entries = store.audit_entries().await.unwrap().len();
        assert!(store.replay_spool().await.unwrap().is_empty());
        assert_eq!(store.audit_entries().await.unwrap().len(), entries);
    }

    #[tokio::test]
    async fn a_kill_between_spool_and_participation_leaves_d_above_zero_and_the_retry_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (session, voters) = open_session_with_voters(&store, 4).await;
        for (n, voter) in voters.iter().enumerate().take(3) {
            store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
        }
        // The fourth voter's record reached the spool and the process died
        // before the participation commit: a durable record and no row.
        let orphan = election_core::spool::encode(session, &[99; 32], &[0x5a; SEALED_LEN]);
        let segment = dir.path().join(format!("spool/session-{session}/0.seg"));
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(segment)
            .unwrap();
        std::io::Write::write_all(&mut file, &orphan).unwrap();
        drop(file);

        let replayed = store.replay_spool().await.unwrap();
        assert_eq!(
            replayed[0].totals,
            BallotTotals {
                participation: 3,
                ballots: 4
            }
        );
        assert_eq!(replayed[0].totals.unreceipted(), 1);
        let entry = store
            .audit_entries()
            .await
            .unwrap()
            .into_iter()
            .rev()
            .find(|entry| entry.action == "spool_replayed")
            .unwrap();
        assert!(entry.detail.contains("unreceipted=1"), "{}", entry.detail);
        assert!(entry.detail.contains("participation=3"), "{}", entry.detail);
        assert!(entry.detail.contains("ballots=4"), "{}", entry.detail);

        // The fourth voter retries with the same code: D falls by one, there
        // is no second ballot, and the receipt comes back.
        let completed = store
            .submit_ballot(item(voters[3], session, 99, true))
            .await
            .unwrap();
        assert!(matches!(completed, SubmitOutcome::Receipt { .. }));
        assert_eq!(store.participation_count(session).await.unwrap(), 4);
        assert_eq!(store.ballot_count(session).await.unwrap(), 4);
        let totals = store.finish_session_ballots(session).await.unwrap();
        assert_eq!(totals.unreceipted(), 0);
    }

    #[tokio::test]
    async fn a_torn_tail_is_ignored_and_dropped_with_its_segment() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (session, voters) = open_session_with_voters(&store, 2).await;
        for (n, voter) in voters.iter().enumerate() {
            store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
        }
        // A write cut off by the crash: half a record at the end.
        let partial = election_core::spool::encode(session, &[77; 32], &[0x11; SEALED_LEN]);
        let segment = dir.path().join(format!("spool/session-{session}/0.seg"));
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(segment)
            .unwrap();
        std::io::Write::write_all(&mut file, &partial[..RECORD_LEN / 2]).unwrap();
        drop(file);

        let replayed = store.replay_spool().await.unwrap();
        assert_eq!(replayed[0].moved, 2);
        assert_eq!(replayed[0].totals.unreceipted(), 0);
        assert_eq!(spooled(dir.path(), session), 0);
        let entry = store
            .audit_entries()
            .await
            .unwrap()
            .into_iter()
            .find(|entry| entry.action == "spool_replayed")
            .unwrap();
        assert!(
            entry
                .detail
                .contains(&format!("torn_bytes={}", RECORD_LEN / 2)),
            "{}",
            entry.detail
        );
    }

    #[tokio::test]
    async fn the_close_sequence_batches_audits_counts_and_truncates_both_logs() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (session, voters) = open_session_with_voters(&store, 5).await;
        for (n, voter) in voters.iter().enumerate() {
            store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
        }
        let totals = store.finish_session_ballots(session).await.unwrap();
        assert_eq!(
            totals,
            BallotTotals {
                participation: 5,
                ballots: 5
            }
        );
        assert_eq!(store.ballot_count(session).await.unwrap(), 5);
        assert_eq!(spooled(dir.path(), session), 0);

        // One entry, counts only: no voter, device, code or choice.
        let entries: Vec<_> = store
            .audit_entries()
            .await
            .unwrap()
            .into_iter()
            .filter(|entry| entry.action == "session_ballots_committed")
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].detail,
            format!("session_id={session}; participation=5; ballots=5; unreceipted=0")
        );
        assert!(store.verify_audit_chain().await.is_ok());

        // Both write-ahead logs were truncated.
        for name in ["main.db-wal", "ballots.db-wal"] {
            let len = std::fs::metadata(dir.path().join(name)).map_or(0, |meta| meta.len());
            assert_eq!(len, 0, "{name} was not truncated");
        }

        // Repeating the close is safe: nothing moves twice.
        let again = store.finish_session_ballots(session).await.unwrap();
        assert_eq!(again, totals);
        assert_eq!(store.ballot_count(session).await.unwrap(), 5);
    }

    #[tokio::test]
    async fn ballot_rows_are_not_in_submit_order_and_carry_no_time_or_sequence() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (session, voters) = open_session_with_voters(&store, 30).await;
        for (n, voter) in voters.iter().enumerate() {
            store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
        }
        store.finish_session_ballots(session).await.unwrap();

        // Read in the table's own order. The table is WITHOUT ROWID, so that is
        // primary key order, which is random ids and not submit order.
        let rows: Vec<(Vec<u8>,)> =
            sqlx::query_as("SELECT inclusion_hash FROM ballots ORDER BY id")
                .fetch_all(&store.ballots_read)
                .await
                .unwrap();
        let stored: Vec<u8> = rows.iter().map(|(hash,)| hash[0]).collect();
        let submit_order: Vec<u8> = (0..30).collect();
        assert_eq!(stored.len(), 30);
        assert_ne!(stored, submit_order, "ballots came out in submit order");
        let mut sorted = stored.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, submit_order, "a ballot is missing or doubled");

        // No column carries a time or a sequence, in either table.
        for (table, expected) in [
            (
                "ballots",
                vec![
                    "id",
                    "position_session_id",
                    "sealed_payload",
                    "inclusion_hash",
                ],
            ),
            (
                "participation",
                vec!["voter_id", "position_session_id", "receipt_stamp"],
            ),
        ] {
            let pool = if table == "ballots" {
                &store.ballots_read
            } else {
                &store.main_read
            };
            let columns: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT name FROM pragma_table_info('{table}') ORDER BY cid"
            )))
            .fetch_all(pool)
            .await
            .unwrap();
            let names: Vec<&str> = columns.iter().map(|(n,)| n.as_str()).collect();
            assert_eq!(names, expected, "{table}");
        }
    }

    /// A real disk spool whose durable append can be made to fail, so a submit
    /// dies before its fsync.
    struct FailsAppend {
        inner: DiskSpool,
        fail: Arc<AtomicBool>,
    }

    impl SpoolFiles for FailsAppend {
        fn append_durable(&mut self, session: i64, records: &[Vec<u8>]) -> io::Result<()> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(io::Error::other("injected crash before the fsync"));
            }
            self.inner.append_durable(session, records)
        }

        fn contains_inclusion_hash(
            &mut self,
            session: i64,
            inclusion_hash: &[u8; 32],
        ) -> io::Result<bool> {
            self.inner.contains_inclusion_hash(session, inclusion_hash)
        }

        fn hashes(&mut self, session: i64) -> io::Result<Vec<[u8; 32]>> {
            self.inner.hashes(session)
        }

        fn sessions(&mut self) -> io::Result<Vec<i64>> {
            self.inner.sessions()
        }

        fn begin_batch(&mut self, session: i64) -> io::Result<SpoolBatch> {
            self.inner.begin_batch(session)
        }

        fn finish_batch(&mut self, session: i64, batch: &SpoolBatch) -> io::Result<()> {
            self.inner.finish_batch(session, batch)
        }
    }

    /// Stops the writer and opens the data directory again, as after a kill.
    async fn restart(store: Store, dir: &Path) -> Store {
        drop(store);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        Store::open(dir).await.unwrap()
    }

    /// Every ballot hash in `ballots.db`, by its first byte (the tests build
    /// each hash from one repeated byte).
    async fn stored_seeds(store: &Store) -> Vec<u8> {
        let rows: Vec<(Vec<u8>,)> = sqlx::query_as("SELECT inclusion_hash FROM ballots")
            .fetch_all(&store.ballots_read)
            .await
            .unwrap();
        let mut seeds: Vec<u8> = rows.iter().map(|(hash,)| hash[0]).collect();
        seeds.sort_unstable();
        seeds
    }

    /// One session that goes through every crash point of the plan 9.2 table
    /// and one restart. Receipted ballots are all present once, `D` is exactly
    /// the number of unreceipted ones, and the retry rules finish the job.
    #[tokio::test]
    async fn every_crash_point_of_the_table_keeps_receipted_ballots_with_the_right_d() {
        let dir = tempfile::tempdir().unwrap();
        let fail = Arc::new(AtomicBool::new(false));
        let spool = FailsAppend {
            inner: DiskSpool::new(dir.path().join("spool")),
            fail: Arc::clone(&fail),
        };
        let store = Store::open_with_spool(dir.path(), Box::new(spool))
            .await
            .unwrap();
        let (session, voters) = open_session_with_voters(&store, 8).await;
        let seed = |n: usize| u8::try_from(n).unwrap();

        // Row 7, mid-delete: the first batch finished and the segment is gone.
        store
            .submit_ballot(item(voters[5], session, seed(5), true))
            .await
            .unwrap();
        store.finish_session_ballots(session).await.unwrap();
        assert_eq!(spooled(dir.path(), session), 0);

        // Row 1, before the spool fsync: no receipt, nothing durable, no row.
        fail.store(true, Ordering::SeqCst);
        let lost = store
            .submit_ballot(item(voters[0], session, seed(0), true))
            .await;
        assert!(matches!(lost, Err(StoreError::SubmitFailed(_))));
        fail.store(false, Ordering::SeqCst);
        assert_eq!(spooled(dir.path(), session), 0);

        // Row 4, after the receipt: complete.
        for n in [1, 2] {
            let outcome = store
                .submit_ballot(item(voters[n], session, seed(n), true))
                .await
                .unwrap();
            assert!(matches!(outcome, SubmitOutcome::Receipt { .. }));
        }

        // Row 3, after the participation commit, before the reply arrives: the
        // voter holds no receipt but the row and the spool record exist.
        let SubmitOutcome::Receipt {
            receipt_stamp: lost_reply,
        } = store
            .submit_ballot(item(voters[3], session, seed(3), true))
            .await
            .unwrap()
        else {
            panic!("expected a receipt");
        };

        // Row 2, after the spool fsync, before the participation commit: a
        // durable record and no row for voter 4.
        let orphan = election_core::spool::encode(session, &[seed(4); 32], &[0x5a; SEALED_LEN]);
        let current = segments(dir.path(), session).pop().unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(
                dir.path()
                    .join(format!("spool/session-{session}/{current}")),
            )
            .unwrap();
        std::io::Write::write_all(&mut file, &orphan).unwrap();
        drop(file);

        // Row 6, after the batch commit, before the segment is deleted: voter
        // 1's ballot is already in ballots.db while its record is still here.
        insert_ballot_directly(dir.path(), session, [seed(1); 32]).await;

        // Row 5, mid-batch, is the same state as the start of a batch: the
        // transaction rolled back and the segment is intact.

        // The kill and the restart. Replay runs before anything is accepted.
        let store = restart(store, dir.path()).await;
        let replayed = store.replay_spool().await.unwrap();
        assert_eq!(replayed.len(), 1);
        assert_eq!((replayed[0].moved, replayed[0].dropped), (3, 1));
        assert_eq!(
            replayed[0].totals,
            BallotTotals {
                participation: 4,
                ballots: 5
            }
        );
        assert_eq!(replayed[0].totals.unreceipted(), 1);
        assert_eq!(spooled(dir.path(), session), 0);
        assert_eq!(stored_seeds(&store).await, [1, 2, 3, 4, 5]);

        // Row 3 again: the voter retries and gets the same receipt, with no
        // second ballot and no change to D.
        let again = store
            .submit_ballot(item(voters[3], session, seed(3), true))
            .await
            .unwrap();
        assert_eq!(
            again,
            SubmitOutcome::Receipt {
                receipt_stamp: lost_reply
            }
        );
        assert_eq!(store.participation_count(session).await.unwrap(), 4);
        assert_eq!(store.ballot_count(session).await.unwrap(), 5);

        // Row 2 again: voter 4 retries with the same code; D falls to zero.
        let claimed = store
            .submit_ballot(item(voters[4], session, seed(4), true))
            .await
            .unwrap();
        assert!(matches!(claimed, SubmitOutcome::Receipt { .. }));
        assert_eq!(store.participation_count(session).await.unwrap(), 5);
        assert_eq!(store.ballot_count(session).await.unwrap(), 5);

        // D is zero now, so someone else's counted code is refused (rule 4).
        let stranger = store
            .submit_ballot(item(voters[6], session, seed(2), true))
            .await
            .unwrap();
        assert_eq!(stranger, SubmitOutcome::CodeRefused);
        assert_eq!(store.participation_count(session).await.unwrap(), 5);

        // Row 1 again: voter 0 submits normally after the failed attempt.
        let fresh = store
            .submit_ballot(item(voters[0], session, seed(0), true))
            .await
            .unwrap();
        assert!(matches!(fresh, SubmitOutcome::Receipt { .. }));

        // The close: every receipted ballot is present exactly once.
        let totals = store.finish_session_ballots(session).await.unwrap();
        assert_eq!(
            totals,
            BallotTotals {
                participation: 6,
                ballots: 6
            }
        );
        assert_eq!(totals.unreceipted(), 0);
        assert_eq!(stored_seeds(&store).await, [0, 1, 2, 3, 4, 5]);
        assert_eq!(spooled(dir.path(), session), 0);
    }

    /// A full disk under the spool (M6.8): the spool append is injected to
    /// fail with an I/O error (equivalent to ENOSPC on a real full disk), so
    /// the submit must fail cleanly with no receipt, no participation row and
    /// no half record. Work resumes once the failure is cleared.
    #[tokio::test]
    async fn a_full_disk_under_the_spool_fails_cleanly_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let fail = Arc::new(AtomicBool::new(false));
        let spool = FailsAppend {
            inner: DiskSpool::new(dir.path().join("spool")),
            fail: Arc::clone(&fail),
        };
        let store = Store::open_with_spool(dir.path(), Box::new(spool))
            .await
            .unwrap();
        let (session, voters) = open_session_with_voters(&store, 2).await;

        fail.store(true, Ordering::SeqCst);
        for _ in 0..2 {
            let failed = store.submit_ballot(item(voters[0], session, 1, true)).await;
            assert!(matches!(failed, Err(StoreError::SubmitFailed(_))));
            assert_eq!(store.participation_count(session).await.unwrap(), 0);
            assert_eq!(store.ballot_count(session).await.unwrap(), 0);
        }

        // Space is freed: the failure is cleared.
        fail.store(false, Ordering::SeqCst);
        let receipt = store
            .submit_ballot(item(voters[0], session, 1, true))
            .await
            .unwrap();
        assert!(matches!(receipt, SubmitOutcome::Receipt { .. }));
        let second = store
            .submit_ballot(item(voters[1], session, 2, true))
            .await
            .unwrap();
        assert!(matches!(second, SubmitOutcome::Receipt { .. }));
        assert_eq!(store.participation_count(session).await.unwrap(), 2);
    }

    /// A full disk under `ballots.db` (M6.8): the batch cannot commit, so the
    /// ballots stay in the spool. Voters still get their receipts, because the
    /// spool and the participation row are durable. Once the space is back the
    /// next batch moves everything and the counts reconcile. The failure is
    /// made with a trigger that raises the error SQLite gives for a full disk.
    #[tokio::test]
    async fn a_full_disk_under_ballots_db_keeps_ballots_in_the_spool_until_space_returns() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let (session, voters) = open_session_with_voters(&store, 20).await;

        let mut conn = SqliteConnectOptions::new()
            .filename(dir.path().join(crate::BALLOTS_DB))
            .connect()
            .await
            .unwrap();
        sqlx::query(
            "CREATE TRIGGER disk_full BEFORE INSERT ON ballots
             BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END",
        )
        .execute(&mut conn)
        .await
        .unwrap();

        // The twentieth submit starts a batch that fails. Every voter still has
        // a receipt and no ballot is lost.
        for (n, voter) in voters.iter().enumerate() {
            let outcome = store
                .submit_ballot(item(*voter, session, u8::try_from(n).unwrap(), true))
                .await
                .unwrap();
            assert!(matches!(outcome, SubmitOutcome::Receipt { .. }));
        }
        barrier(&store).await;
        assert_eq!(store.participation_count(session).await.unwrap(), 20);
        assert_eq!(store.ballot_count(session).await.unwrap(), 0);
        assert_eq!(spooled(dir.path(), session), 20);

        // The close cannot finish while the disk is full, and changes nothing.
        assert!(store.finish_session_ballots(session).await.is_err());
        assert_eq!(spooled(dir.path(), session), 20);
        assert_eq!(store.ballot_count(session).await.unwrap(), 0);

        // Space is back: the next close moves every ballot once.
        sqlx::query("DROP TRIGGER disk_full")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();
        let totals = store.finish_session_ballots(session).await.unwrap();
        assert_eq!(
            totals,
            BallotTotals {
                participation: 20,
                ballots: 20
            }
        );
        assert_eq!(totals.unreceipted(), 0);
        assert_eq!(spooled(dir.path(), session), 0);
        assert_eq!(stored_seeds(&store).await, (0..20).collect::<Vec<u8>>());
    }

    /// `join_all` without a new dependency: poll every future on this task.
    async fn futures_join_all<F: std::future::Future>(
        futures: impl IntoIterator<Item = F>,
    ) -> Vec<F::Output> {
        let mut pinned: Vec<std::pin::Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
        let mut outputs: Vec<Option<F::Output>> = pinned.iter().map(|_| None).collect();
        std::future::poll_fn(|cx| {
            let mut pending = false;
            for (slot, future) in outputs.iter_mut().zip(pinned.iter_mut()) {
                if slot.is_none() {
                    match future.as_mut().poll(cx) {
                        std::task::Poll::Ready(value) => *slot = Some(value),
                        std::task::Poll::Pending => pending = true,
                    }
                }
            }
            if pending {
                std::task::Poll::Pending
            } else {
                std::task::Poll::Ready(())
            }
        })
        .await;
        outputs.into_iter().flatten().collect()
    }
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
    let voter = unenrolled_voter(dir.path()).await;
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

/// The roll voter who never enrolled a device (Ben in `open_election`).
async fn unenrolled_voter(dir: &Path) -> i64 {
    let mut conn = raw(dir).await;
    let (voter,): (i64,) = sqlx::query_as("SELECT id FROM voters WHERE license_number = 'L-2'")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    voter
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
    let voter = unenrolled_voter(dir.path()).await;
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
async fn evidence_facts_and_the_audit_chain_do_not_depend_on_the_stage_names() {
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(
        dir.path(),
        &[Choice::Nominee(1), Choice::Abstain, Choice::Nominee(1)],
        &[],
    )
    .await;
    let facts_before = store.evidence_facts(session).await.unwrap();
    let audit_before = store.audit_entries().await.unwrap();
    let head_before = store.verify_audit_chain().await.unwrap();

    // The names are locked once voting opens, so a direct write stands in for an
    // election that was set up with other names. Only the display columns change.
    let mut conn = raw(dir.path()).await;
    sqlx::query("UPDATE elections SET stage1_name = ?, stage2_name = ? WHERE id = ?")
        .bind("Nominate <b>")
        .bind("Final vote")
        .bind(facts_before.election_id)
        .execute(&mut conn)
        .await
        .unwrap();
    let names = store
        .stage_names(facts_before.election_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (names.stage1(), names.stage2()),
        ("Nominate <b>", "Final vote")
    );

    let facts_after = store.evidence_facts(session).await.unwrap();
    assert_eq!(facts_before, facts_after);
    assert_eq!(audit_before, store.audit_entries().await.unwrap());
    assert_eq!(head_before, store.verify_audit_chain().await.unwrap());
    let text = format!("{facts_after:?}");
    assert!(!text.contains("Nominate") && !text.contains("Final vote"));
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

// ---- M7.2 group 2: R4 acknowledgement, publish check, R5 note ---------------

/// A closed, sealed session whose one participant R4 flags (no active device).
async fn closed_sealed_flagged(dir: &Path) -> (Store, i64) {
    use election_core::ballot::Choice;
    let (store, session, _) = started_first_session(dir).await;
    let voter = unenrolled_voter(dir).await;
    seed_session(dir, &store, session, &[Choice::Abstain], &[voter]).await;
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(session).await.unwrap();
    (store, session)
}

async fn entries_of(store: &Store, action: &str) -> Vec<String> {
    store
        .recent_audit(100)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.action == action)
        .map(|e| e.detail)
        .collect()
}

#[tokio::test]
async fn a_clean_session_may_publish_without_an_acknowledgement() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    let check = store
        .publish_check(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(check.allowed);
    assert!(!check.r4_acknowledged, "nothing was flagged to acknowledge");
    assert_eq!(reconciliation_entries(&store).await.len(), 1);
}

#[tokio::test]
async fn an_r4_flag_blocks_publish_until_acknowledged_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed_flagged(dir.path()).await;

    let blocked = store
        .publish_check(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(!blocked.allowed);
    assert!(!blocked.r4_acknowledged);
    assert!(blocked.reconciliation.allows_tally());

    for empty in ["", "   \n"] {
        assert!(matches!(
            store
                .acknowledge_r4(session, "operator", empty, SpoolState::EMPTY)
                .await,
            Err(StoreError::InvalidReference(_))
        ));
    }
    assert!(entries_of(&store, "r4_acknowledged").await.is_empty());

    let flags = store
        .acknowledge_r4(
            session,
            "operator",
            "  voter enrolled late, paper roll checked  ",
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    assert_eq!(flags, 1);
    let acks = entries_of(&store, "r4_acknowledged").await;
    assert_eq!(
        acks,
        vec![format!(
            "session={session}; flags=1; reason=voter enrolled late, paper roll checked"
        )]
    );

    let allowed = store
        .publish_check(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(allowed.allowed);
    assert!(allowed.r4_acknowledged);
}

#[tokio::test]
async fn an_acknowledgement_only_counts_for_the_flag_count_it_named() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed_flagged(dir.path()).await;
    store
        .acknowledge_r4(session, "operator", "checked", SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(store.r4_acknowledged(session, 1).await.unwrap());
    assert!(!store.r4_acknowledged(session, 2).await.unwrap());
    assert!(!store.r4_acknowledged(session + 1, 1).await.unwrap());
}

#[tokio::test]
async fn nothing_to_acknowledge_on_a_clean_session_and_nothing_on_an_open_one() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    assert!(matches!(
        store
            .acknowledge_r4(session, "operator", "why not", SpoolState::EMPTY)
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    assert!(matches!(
        store
            .acknowledge_r4(session + 99, "operator", "why not", SpoolState::EMPTY)
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    assert!(entries_of(&store, "r4_acknowledged").await.is_empty());

    let dir = tempfile::tempdir().unwrap();
    let (store, open_session, _) = started_first_session(dir.path()).await;
    assert!(matches!(
        store
            .acknowledge_r4(open_session, "operator", "too early", SpoolState::EMPTY)
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    assert!(matches!(
        store
            .record_r5_note(open_session, "operator", "too early")
            .await,
        Err(StoreError::InvalidReference(_))
    ));
}

#[tokio::test]
async fn an_acknowledgement_never_overrides_a_failed_integrity_check() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed_flagged(dir.path()).await;
    store
        .acknowledge_r4(session, "operator", "checked", SpoolState::EMPTY)
        .await
        .unwrap();
    let mut conn = ballots_conn(dir.path()).await;
    conn.execute("DROP TRIGGER ballots_no_update")
        .await
        .unwrap();
    conn.execute("UPDATE ballots SET sealed_payload = x'00'")
        .await
        .unwrap();
    let check = store
        .publish_check(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(check.r4_acknowledged);
    assert!(!check.allowed);
    assert!(!check.reconciliation.allows_tally());

    // A spool leftover blocks as well, on a session that is otherwise sound.
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    let check = store
        .publish_check(
            session,
            SpoolState {
                segments_remaining: 1,
                spooled_not_committed: 0,
            },
        )
        .await
        .unwrap();
    assert!(!check.allowed);
}

#[tokio::test]
async fn each_publish_check_runs_the_checks_again_and_leaves_one_entry() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    for expected in 1..=3 {
        store
            .publish_check(session, SpoolState::EMPTY)
            .await
            .unwrap();
        assert_eq!(reconciliation_entries(&store).await.len(), expected);
    }
}

#[tokio::test]
async fn an_r5_note_is_recorded_listed_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    assert!(store.r5_notes(session).await.unwrap().is_empty());
    store
        .record_r5_note(session, "operator", "  paper count matched the report  ")
        .await
        .unwrap();
    store
        .record_r5_note(session, "operator", "witness signed")
        .await
        .unwrap();
    assert_eq!(
        store.r5_notes(session).await.unwrap(),
        vec![
            "paper count matched the report".to_owned(),
            "witness signed".to_owned()
        ]
    );
    assert!(store.r5_notes(session + 1).await.unwrap().is_empty());

    let before = audit_len(&store).await;
    for bad in [
        String::new(),
        "   ".to_owned(),
        "x".repeat(R5_NOTE_MAX_CHARS + 1),
    ] {
        assert!(matches!(
            store.record_r5_note(session, "operator", &bad).await,
            Err(StoreError::InvalidReference(_))
        ));
    }
    store
        .record_r5_note(session, "operator", &"x".repeat(R5_NOTE_MAX_CHARS))
        .await
        .unwrap();
    assert_eq!(audit_len(&store).await, before + 1);
}

// ---- M7.2 group 3: read-only report and session lookups ---------------------

#[tokio::test]
async fn the_report_matches_a_run_and_writes_nothing() {
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session) =
        closed_sealed(dir.path(), &[Choice::Abstain, Choice::Abstain], &[]).await;
    let before = audit_len(&store).await;
    let report = store
        .reconciliation_report(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert_eq!(audit_len(&store).await, before, "a report writes nothing");
    assert_eq!(report.ballots, 2);
    assert_eq!(report.participation, 0);
    assert!(matches!(
        report.result.r1,
        election_core::reconcile::R1::UnreceiptedBallots { .. }
    ));
    let run = store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert_eq!(run, report.result);
    assert_eq!(audit_len(&store).await, before + 1);
}

#[tokio::test]
async fn session_lookups_find_the_election_and_the_latest_closed_session() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, position) = started_first_session(dir.path()).await;
    assert!(store.session_election_id(session).await.unwrap().is_some());
    assert!(
        store
            .session_election_id(session + 9)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(store.latest_closed_session(position).await.unwrap(), None);
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    assert_eq!(
        store.latest_closed_session(position).await.unwrap(),
        Some(session)
    );
    assert_eq!(
        store.latest_closed_session(position + 900).await.unwrap(),
        None
    );
}

// ---- M7.2 decision 9: scope follows the roll as it was at opening ----------

/// A closed, sealed session of a District-North-scoped position, whose one
/// roll voter (from North, holding an active device) participated, so R4
/// sees scope and nothing else.
async fn north_scoped_session(dir: &Path) -> (Store, i64) {
    use election_core::ballot::Choice;
    let store = Store::open(dir).await.unwrap();
    store.create_district("North").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    store.create_district("South").await.unwrap();
    store.create_section("South", "Alpha").await.unwrap();
    let election = store
        .create_election("Test", "2026-12-06", ElectionScope::National)
        .await
        .unwrap();
    store.start_registration(election).await.unwrap();
    let position = store
        .create_position(
            election,
            PositionInput {
                title: "North seat".into(),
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
    for n in 0..2 {
        store
            .add_outside_nominee(position, &format!("Nominee {n}"), None, "invited")
            .await
            .unwrap();
    }
    store.mark_position_ready(position).await.unwrap();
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
    // The voter's device exists before opening: enrollment closes at open.
    let mut conn = raw(dir).await;
    let (voter,): (i64,) = sqlx::query_as("SELECT id FROM voters LIMIT 1")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO devices (election_id, voter_id, token_hash, pin_hash, enrolled_at, status)
         VALUES (?, ?, 'tok', 'pin', '2026-01-01T00:00:00.000Z', 'active')",
    )
    .bind(election)
    .bind(voter)
    .execute(&mut conn)
    .await
    .unwrap();
    store.open_election(election, "start").await.unwrap();
    let started = store.start_session(position, Stage::One, 60).await.unwrap();

    seed_session(
        dir,
        &store,
        started.session_id,
        &[Choice::Abstain],
        &[voter],
    )
    .await;
    store
        .close_session(started.session_id, CloseTrigger::Operator)
        .await
        .unwrap();
    store
        .seal_session_ballots(started.session_id)
        .await
        .unwrap();
    (store, started.session_id)
}

/// Moves the voter to district South (same-named section) and records the
/// district correction that a real approval would have written.
async fn correct_voter_to_south(dir: &Path, decided_at: &str) {
    let mut conn = raw(dir).await;
    let (voter,): (i64,) = sqlx::query_as("SELECT id FROM voters LIMIT 1")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let (south,): (i64,) = sqlx::query_as("SELECT id FROM districts WHERE name = 'South'")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let (south_alpha,): (i64,) =
        sqlx::query_as("SELECT id FROM sections WHERE district_id = ? AND name = 'Alpha'")
            .bind(south)
            .fetch_one(&mut conn)
            .await
            .unwrap();
    sqlx::query("UPDATE voters SET district_id = ?, section_id = ? WHERE id = ?")
        .bind(south)
        .bind(south_alpha)
        .bind(voter)
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO voter_corrections
             (voter_id, field, old_value, new_value, status, decided_at)
         VALUES (?, 'district', 'North', 'South', 'approved', ?)",
    )
    .bind(voter)
    .bind(decided_at)
    .execute(&mut conn)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_participant_outside_the_scope_raises_r4() {
    use election_core::reconcile::R4Reason;
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = north_scoped_session(dir.path()).await;

    let mut conn = raw(dir.path()).await;
    let (south,): (i64,) = sqlx::query_as("SELECT id FROM districts WHERE name = 'South'")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let (south_alpha,): (i64,) =
        sqlx::query_as("SELECT id FROM sections WHERE district_id = ? AND name = 'Alpha'")
            .bind(south)
            .fetch_one(&mut conn)
            .await
            .unwrap();
    sqlx::query("UPDATE voters SET district_id = ?, section_id = ?")
        .bind(south)
        .bind(south_alpha)
        .execute(&mut conn)
        .await
        .unwrap();

    let run = store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(run.allows_tally(), "an R4 flag never blocks the tally");
    assert!(!run.allows_publish(false));
    match run.r4 {
        R4::Flagged(flags) => {
            assert_eq!(flags.len(), 1);
            assert_eq!(flags[0].reason, R4Reason::OutOfScope);
        }
        R4::Pass => panic!("a South voter is outside a North-scoped position"),
    }
}

#[tokio::test]
async fn a_voter_corrected_to_another_district_after_opening_does_not_raise_r4() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = north_scoped_session(dir.path()).await;
    correct_voter_to_south(
        dir.path(),
        "2999-01-01T00:00:00.000Z", // decided after the session opened
    )
    .await;

    let run = store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert_eq!(
        run.r4,
        R4::Pass,
        "the voter was inside the scope when the session opened"
    );
    assert!(run.allows_publish(false));
}

#[tokio::test]
async fn a_correction_approved_before_opening_is_not_rolled_back() {
    use election_core::reconcile::R4Reason;
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = north_scoped_session(dir.path()).await;
    correct_voter_to_south(
        dir.path(),
        "2000-01-01T00:00:00.000Z", // decided before the session opened
    )
    .await;

    let run = store
        .reconcile_session(session, SpoolState::EMPTY)
        .await
        .unwrap();
    match run.r4 {
        R4::Flagged(flags) => {
            assert_eq!(flags.len(), 1);
            assert_eq!(flags[0].reason, R4Reason::OutOfScope);
        }
        R4::Pass => panic!("the voter was already in South when the session opened"),
    }
}

// ---- M7.2 group 4: the step at close ----------------------------------------

#[tokio::test]
async fn close_reconciliation_seals_once_and_runs_the_checks_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    assert_eq!(
        store.spool_state(session, false).await.unwrap(),
        SpoolState::EMPTY
    );

    let run = store.close_reconciliation(session).await.unwrap();
    assert!(run.allows_tally());
    assert_eq!(entries_of(&store, "ballots_sealed").await.len(), 1);
    assert_eq!(reconciliation_entries(&store).await.len(), 1);
    assert!(store.recorded_sealed_root(session).await.unwrap().is_some());

    // Repeating (a retried tick) seals nothing twice and adds one run.
    store.close_reconciliation(session).await.unwrap();
    assert_eq!(entries_of(&store, "ballots_sealed").await.len(), 1);
    assert_eq!(reconciliation_entries(&store).await.len(), 2);
}

#[tokio::test]
async fn close_reconciliation_on_an_open_session_is_refused_and_writes_no_run() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = started_first_session(dir.path()).await;
    assert!(store.close_reconciliation(session).await.is_err());
    assert!(reconciliation_entries(&store).await.is_empty());
}

// ---- M7.4 group 1: publish applies the stage 1 decision ---------------------

async fn position_row(store: &Store, position: i64) -> (String, Option<i64>, Option<String>) {
    sqlx::query_as("SELECT state, elected_nominee_id, elected_reason FROM positions WHERE id = ?")
        .bind(position)
        .fetch_one(&store.main_read)
        .await
        .unwrap()
}

async fn tallied(dir: &Path) -> (Store, i64, SessionFacts) {
    let (store, session) = closed_sealed(dir, &[], &[]).await;
    store.record_tally(session, tally_write()).await.unwrap();
    let facts = store.session_facts(session).await.unwrap();
    (store, session, facts)
}

#[tokio::test]
async fn session_facts_describe_a_closed_session_and_refuse_an_open_one() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, position) = started_first_session(dir.path()).await;
    assert!(matches!(
        store.session_facts(session).await,
        Err(StoreError::InvalidReference(_))
    ));
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    let facts = store.session_facts(session).await.unwrap();
    assert_eq!(facts.position_id, position);
    assert_eq!(facts.stage, Stage::One);
    assert_eq!(
        facts.position_state,
        election_core::rules::PositionState::Stage1Closed
    );
    assert!(facts.nominee_ids.len() >= 2);
    assert!(facts.nominee_ids.windows(2).all(|w| w[0] < w[1]));
    assert!(matches!(
        store.session_facts(session + 40).await,
        Err(StoreError::InvalidReference(_))
    ));
}

#[tokio::test]
async fn publishing_a_winner_elects_and_publishes_in_one_step() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = tallied(dir.path()).await;
    let winner = facts.nominee_ids[0];
    let result = store
        .publish_session(
            session,
            "  counts match the printed report  ",
            PublishDecision::Elected {
                nominee_id: winner,
                reason: "stage1_two_thirds",
            },
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    assert_eq!(result, PublishResult::Published);
    assert_eq!(
        position_row(&store, facts.position_id).await,
        (
            "elected".to_owned(),
            Some(winner),
            Some("stage1_two_thirds".to_owned())
        )
    );
    assert!(
        store
            .stored_tally(session)
            .await
            .unwrap()
            .unwrap()
            .published
    );
    let reason: (Option<String>,) =
        sqlx::query_as("SELECT publish_reason FROM tallies WHERE position_session_id = ?")
            .bind(session)
            .fetch_one(&store.main_read)
            .await
            .unwrap();
    assert_eq!(reason.0.as_deref(), Some("counts match the printed report"));
    let entries = entries_of(&store, "result_published").await;
    assert_eq!(
        entries,
        vec![format!(
            "session_id={session}; position_id={}; outcome=elected; nominee_id={winner}; \
             rule=stage1_two_thirds; reason=counts match the printed report",
            facts.position_id
        )]
    );
    // A published tally is never published twice.
    assert!(matches!(
        store
            .publish_session(
                session,
                "again",
                PublishDecision::Top3Review,
                SpoolState::EMPTY
            )
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(entries_of(&store, "result_published").await.len(), 1);
}

#[tokio::test]
async fn no_winner_sends_the_position_to_top3_review() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = tallied(dir.path()).await;
    let result = store
        .publish_session(
            session,
            "no one reached two thirds",
            PublishDecision::Top3Review,
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    assert_eq!(result, PublishResult::Published);
    assert_eq!(
        position_row(&store, facts.position_id).await,
        ("top3_review".to_owned(), None, None)
    );
    assert!(
        store
            .stored_tally(session)
            .await
            .unwrap()
            .unwrap()
            .published
    );
}

#[tokio::test]
async fn a_publish_that_cannot_apply_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = tallied(dir.path()).await;
    let before = audit_len(&store).await;

    // An empty reason.
    assert!(matches!(
        store
            .publish_session(
                session,
                "  ",
                PublishDecision::Top3Review,
                SpoolState::EMPTY
            )
            .await,
        Err(StoreError::ReasonRequired)
    ));
    // A winner who is not a nominee of the position.
    assert!(matches!(
        store
            .publish_session(
                session,
                "why",
                PublishDecision::Elected {
                    nominee_id: 9_999,
                    reason: "stage1_two_thirds"
                },
                SpoolState::EMPTY
            )
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    assert!(
        !store
            .stored_tally(session)
            .await
            .unwrap()
            .unwrap()
            .published
    );
    assert_eq!(position_row(&store, facts.position_id).await.0, "s1_closed");
    assert!(entries_of(&store, "result_published").await.is_empty());
    // Only the reconciliation runs of the two attempts were written.
    assert!(audit_len(&store).await <= before + 2);
}

#[tokio::test]
async fn a_session_without_a_tally_cannot_be_published() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[], &[]).await;
    assert!(matches!(
        store
            .publish_session(
                session,
                "why",
                PublishDecision::Top3Review,
                SpoolState::EMPTY
            )
            .await,
        Err(StoreError::InvalidReference(_))
    ));
}

#[tokio::test]
async fn an_unacknowledged_r4_flag_blocks_publishing_until_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed_flagged(dir.path()).await;
    store.record_tally(session, tally_write()).await.unwrap();
    let facts = store.session_facts(session).await.unwrap();

    let blocked = store
        .publish_session(
            session,
            "why",
            PublishDecision::Top3Review,
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    assert!(matches!(blocked, PublishResult::Blocked(check) if !check.allowed));
    assert!(
        !store
            .stored_tally(session)
            .await
            .unwrap()
            .unwrap()
            .published
    );
    assert_eq!(position_row(&store, facts.position_id).await.0, "s1_closed");

    store
        .acknowledge_r4(session, "operator", "checked", SpoolState::EMPTY)
        .await
        .unwrap();
    let done = store
        .publish_session(
            session,
            "why",
            PublishDecision::Top3Review,
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    assert_eq!(done, PublishResult::Published);
    assert_eq!(
        position_row(&store, facts.position_id).await.0,
        "top3_review"
    );
}

// ---- M7.4 group 2: the signed top-3 approval --------------------------------

fn approval_for(approved: Vec<i64>) -> ApprovalWrite {
    ApprovalWrite {
        approved,
        disqualifications: Vec::new(),
        tie_break_reason: None,
        signed_json: r#"{"signed":true}"#.to_owned(),
        signature: vec![5_u8; 64],
    }
}

/// A published stage 1 tally that sent the position to top-3 review.
async fn in_review(dir: &Path) -> (Store, i64, SessionFacts) {
    let (store, session, facts) = tallied(dir).await;
    store
        .publish_session(
            session,
            "no winner",
            PublishDecision::Top3Review,
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    (store, session, facts)
}

#[tokio::test]
async fn an_approval_is_stored_and_the_position_moves_to_stage_2_ready() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = in_review(dir.path()).await;
    let (first, second) = (facts.nominee_ids[0], facts.nominee_ids[1]);
    let mut approval = approval_for(vec![second, first]);
    approval.disqualifications = vec![];
    approval.tie_break_reason = Some("drew lots".to_owned());
    store.approve_top3(session, approval).await.unwrap();

    assert_eq!(position_row(&store, facts.position_id).await.0, "s2_ready");
    let stored = store.approval(session).await.unwrap().unwrap();
    assert_eq!(stored.approved, vec![second, first]);
    assert_eq!(stored.signed_json, r#"{"signed":true}"#);
    assert_eq!(stored.signature, vec![5_u8; 64]);
    assert_eq!(
        entries_of(&store, "top3_approved").await,
        vec![format!(
            "session_id={session}; position_id={}; approved={second},{first}; \
             tie_break_reason=drew lots",
            facts.position_id
        )]
    );
    assert!(store.approval(session + 1).await.unwrap().is_none());
    // Approved once only.
    assert!(matches!(
        store.approve_top3(session, approval_for(vec![first])).await,
        Err(StoreError::InvalidReference(_))
    ));
}

#[tokio::test]
async fn every_disqualification_reason_reaches_the_audit_entry() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = in_review(dir.path()).await;
    let (first, second) = (facts.nominee_ids[0], facts.nominee_ids[1]);
    let mut approval = approval_for(vec![second]);
    approval.disqualifications = vec![(first, "left the college".to_owned())];
    store.approve_top3(session, approval).await.unwrap();
    let entries = entries_of(&store, "top3_approved").await;
    assert_eq!(entries.len(), 1);
    assert!(
        entries[0].contains(&format!("disqualified={first} reason=left the college")),
        "{entries:?}"
    );
}

#[tokio::test]
async fn an_approval_that_cannot_apply_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = in_review(dir.path()).await;
    let first = facts.nominee_ids[0];
    let mut no_reason = approval_for(vec![first]);
    no_reason.disqualifications = vec![(facts.nominee_ids[1], "  ".to_owned())];
    for bad in [
        approval_for(vec![]),
        approval_for(vec![9_999]),
        approval_for(vec![first, first, first, first]),
        no_reason,
    ] {
        assert!(matches!(
            store.approve_top3(session, bad).await,
            Err(StoreError::InvalidReference(_))
        ));
    }
    assert_eq!(
        position_row(&store, facts.position_id).await.0,
        "top3_review"
    );
    assert!(store.approval(session).await.unwrap().is_none());
    assert!(entries_of(&store, "top3_approved").await.is_empty());
}

#[tokio::test]
async fn an_unpublished_tally_or_a_position_not_in_review_cannot_be_approved() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = tallied(dir.path()).await;
    assert!(matches!(
        store
            .approve_top3(session, approval_for(vec![facts.nominee_ids[0]]))
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    // An elected position is not in review.
    store
        .publish_session(
            session,
            "winner",
            PublishDecision::Elected {
                nominee_id: facts.nominee_ids[0],
                reason: "stage1_two_thirds",
            },
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    assert!(
        store
            .approve_top3(session, approval_for(vec![facts.nominee_ids[0]]))
            .await
            .is_err()
    );
    assert_eq!(position_row(&store, facts.position_id).await.0, "elected");
}

// ---- M7.4 group 3: the candidate call and stage 2 publish -------------------

#[tokio::test]
async fn the_candidate_call_lists_every_nominee_in_stage_1_and_the_approved_list_in_stage_2() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = in_review(dir.path()).await;
    let position = facts.position_id;
    let (first, second) = (facts.nominee_ids[0], facts.nominee_ids[1]);

    // Before the approval there is no stage 2 list at all.
    assert_eq!(store.stage2_candidates(position).await.unwrap(), None);
    assert!(
        store
            .ballot_candidates(position, Stage::Two)
            .await
            .unwrap()
            .is_empty()
    );

    store
        .approve_top3(session, approval_for(vec![second, first]))
        .await
        .unwrap();
    // The list is returned in nominee id order, whatever order it was approved in.
    assert_eq!(
        store.stage2_candidates(position).await.unwrap(),
        Some(vec![first, second])
    );
    let stage1: Vec<i64> = store
        .ballot_candidates(position, Stage::One)
        .await
        .unwrap()
        .iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(stage1, facts.nominee_ids);
    let stage2: Vec<i64> = store
        .ballot_candidates(position, Stage::Two)
        .await
        .unwrap()
        .iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(stage2, vec![first, second]);
}

#[tokio::test]
async fn a_narrowed_approval_hides_the_other_nominees_from_the_stage_2_call() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = in_review(dir.path()).await;
    let second = facts.nominee_ids[1];
    store
        .approve_top3(session, approval_for(vec![second]))
        .await
        .unwrap();
    let ids: Vec<i64> = store
        .ballot_candidates(facts.position_id, Stage::Two)
        .await
        .unwrap()
        .iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(ids, vec![second]);
}

#[tokio::test]
async fn a_stage_2_session_runs_from_the_approval_to_a_published_winner() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = in_review(dir.path()).await;
    let position = facts.position_id;
    let (first, second) = (facts.nominee_ids[0], facts.nominee_ids[1]);
    store
        .approve_top3(session, approval_for(vec![second]))
        .await
        .unwrap();

    let started = store.start_session(position, Stage::Two, 60).await.unwrap();
    let stage2_session = started.session_id;
    assert_ne!(stage2_session, session);
    assert_eq!(position_row(&store, position).await.0, "s2_open");
    seed_session(dir.path(), &store, stage2_session, &[], &[]).await;
    store
        .close_session(stage2_session, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(stage2_session).await.unwrap();

    // The evidence of stage 2 names stage 2 and the approved list only.
    let evidence = store.evidence_facts(stage2_session).await.unwrap();
    assert_eq!(evidence.stage, Stage::Two);
    let listed: Vec<i64> = evidence.candidates.iter().map(|(id, _)| *id).collect();
    assert_eq!(listed, vec![second]);
    assert!(!listed.contains(&first));
    // Stage 1 evidence still lists every nominee.
    let stage1 = store.evidence_facts(session).await.unwrap();
    assert_eq!(stage1.stage, Stage::One);
    assert_eq!(stage1.candidates.len(), facts.nominee_ids.len());

    store
        .record_tally(stage2_session, tally_write())
        .await
        .unwrap();
    let result = store
        .publish_session(
            stage2_session,
            "counts match the printed report",
            PublishDecision::Elected {
                nominee_id: second,
                reason: "stage2_plurality",
            },
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    assert_eq!(result, PublishResult::Published);
    assert_eq!(
        position_row(&store, position).await,
        (
            "elected".to_owned(),
            Some(second),
            Some("stage2_plurality".to_owned())
        )
    );
    assert_eq!(
        entries_of(&store, "result_published")
            .await
            .first()
            .cloned(),
        Some(format!(
            "session_id={stage2_session}; position_id={position}; outcome=elected; \
             nominee_id={second}; rule=stage2_plurality; reason=counts match the printed report"
        ))
    );
}

#[tokio::test]
async fn a_stage_2_publish_cannot_start_a_top_3_review() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = in_review(dir.path()).await;
    let position = facts.position_id;
    store
        .approve_top3(session, approval_for(vec![facts.nominee_ids[0]]))
        .await
        .unwrap();
    let stage2_session = store
        .start_session(position, Stage::Two, 60)
        .await
        .unwrap()
        .session_id;
    seed_session(dir.path(), &store, stage2_session, &[], &[]).await;
    store
        .close_session(stage2_session, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(stage2_session).await.unwrap();
    store
        .record_tally(stage2_session, tally_write())
        .await
        .unwrap();
    assert!(matches!(
        store
            .publish_session(
                stage2_session,
                "no",
                PublishDecision::Top3Review,
                SpoolState::EMPTY
            )
            .await,
        Err(StoreError::PositionState)
    ));
    assert_eq!(position_row(&store, position).await.0, "s2_closed");
    assert!(
        !store
            .stored_tally(stage2_session)
            .await
            .unwrap()
            .unwrap()
            .published
    );
}

// ---- M7.4 group 4: the stage 2 first-place tie decision ---------------------

fn tie_for(tied: Vec<i64>, winner: i64, reason: &str) -> TieDecisionWrite {
    TieDecisionWrite {
        tied,
        winner,
        reason: reason.to_owned(),
        signed_json: r#"{"signed":"tie"}"#.to_owned(),
        signature: vec![6_u8; 64],
    }
}

/// A closed, tallied, unpublished stage 2 session after an approval of the
/// first two nominees. Returns the stage 2 session and the nominee ids.
async fn stage2_tallied(dir: &Path) -> (Store, i64, SessionFacts) {
    let (store, session, facts) = in_review(dir).await;
    store
        .approve_top3(
            session,
            approval_for(vec![facts.nominee_ids[0], facts.nominee_ids[1]]),
        )
        .await
        .unwrap();
    let stage2 = store
        .start_session(facts.position_id, Stage::Two, 60)
        .await
        .unwrap()
        .session_id;
    seed_session(dir, &store, stage2, &[], &[]).await;
    store
        .close_session(stage2, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(stage2).await.unwrap();
    store.record_tally(stage2, tally_write()).await.unwrap();
    (store, stage2, facts)
}

#[tokio::test]
async fn a_tie_decision_is_stored_with_its_signature_and_one_audit_entry() {
    let dir = tempfile::tempdir().unwrap();
    let (store, stage2, facts) = stage2_tallied(dir.path()).await;
    let (first, second) = (facts.nominee_ids[0], facts.nominee_ids[1]);
    assert!(store.tie_decision(stage2).await.unwrap().is_none());

    store
        .decide_tie(
            stage2,
            tie_for(vec![first, second], second, "  drew lots  "),
        )
        .await
        .unwrap();

    let stored = store.tie_decision(stage2).await.unwrap().unwrap();
    assert_eq!(stored.winner, second);
    assert_eq!(stored.reason, "drew lots");
    assert_eq!(stored.signed_json, r#"{"signed":"tie"}"#);
    assert_eq!(stored.signature, vec![6_u8; 64]);
    assert_eq!(
        entries_of(&store, "tie_decided").await,
        vec![format!(
            "session_id={stage2}; position_id={}; tied={first},{second}; winner={second}; \
             reason=drew lots",
            facts.position_id
        )]
    );
    // The position waits for publish; nothing is elected yet.
    assert_eq!(
        position_row(&store, facts.position_id).await,
        ("s2_closed".to_owned(), None, None)
    );
    // The stage 1 session has no tie decision, and a decision is made once.
    assert!(store.tie_decision(stage2 - 1).await.unwrap().is_none());
    assert!(matches!(
        store
            .decide_tie(stage2, tie_for(vec![first, second], first, "again"))
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    assert_eq!(entries_of(&store, "tie_decided").await.len(), 1);
}

#[tokio::test]
async fn a_tie_decision_that_cannot_apply_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, stage2, facts) = stage2_tallied(dir.path()).await;
    let (first, second) = (facts.nominee_ids[0], facts.nominee_ids[1]);
    let outsider = facts.nominee_ids.iter().copied().max().unwrap() + 100;
    for bad in [
        // The winner is not among the tied.
        tie_for(vec![first, second], outsider, "x"),
        // Fewer than two tied.
        tie_for(vec![first], first, "x"),
        // A tied name that was never approved.
        tie_for(vec![first, outsider], first, "x"),
    ] {
        assert!(matches!(
            store.decide_tie(stage2, bad).await,
            Err(StoreError::InvalidReference(_))
        ));
    }
    assert!(matches!(
        store
            .decide_tie(stage2, tie_for(vec![first, second], first, "   "))
            .await,
        Err(StoreError::ReasonRequired)
    ));
    assert!(store.tie_decision(stage2).await.unwrap().is_none());
    assert!(entries_of(&store, "tie_decided").await.is_empty());
}

#[tokio::test]
async fn a_tie_decision_needs_an_unpublished_stage_2_tally() {
    let dir = tempfile::tempdir().unwrap();
    let (store, stage2, facts) = stage2_tallied(dir.path()).await;
    let (first, second) = (facts.nominee_ids[0], facts.nominee_ids[1]);
    // A stage 1 session never takes a tie decision.
    let stage1 = stage2 - 1;
    assert!(matches!(
        store
            .decide_tie(stage1, tie_for(vec![first, second], first, "x"))
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    // Once published, the result is final.
    store
        .publish_session(
            stage2,
            "counts match",
            PublishDecision::Elected {
                nominee_id: first,
                reason: "stage2_plurality",
            },
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .decide_tie(stage2, tie_for(vec![first, second], second, "late"))
            .await,
        Err(StoreError::InvalidReference(_))
    ));
    assert!(store.tie_decision(stage2).await.unwrap().is_none());
}

// ---- M7.4 group 5: vacancy and the linked next round ---------------------------

async fn nominee_names(store: &Store, position: i64) -> Vec<String> {
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT display_name FROM nominees WHERE position_id = ? ORDER BY id")
            .bind(position)
            .fetch_all(&store.main_read)
            .await
            .unwrap();
    rows.into_iter().map(|(name,)| name).collect()
}

/// `(round, vacated_from_id)` of a position.
async fn round_row(store: &Store, position: i64) -> (i64, Option<i64>) {
    sqlx::query_as("SELECT round, vacated_from_id FROM positions WHERE id = ?")
        .bind(position)
        .fetch_one(&store.main_read)
        .await
        .unwrap()
}

/// A published stage 1 win for the first nominee of the first position: an
/// elected position with two nominees. Returns the store, the facts and the
/// winner.
async fn elected_first(dir: &Path) -> (Store, SessionFacts, i64) {
    let (store, session, facts) = tallied(dir).await;
    let winner = facts.nominee_ids[0];
    store
        .publish_session(
            session,
            "counts match",
            PublishDecision::Elected {
                nominee_id: winner,
                reason: "stage1_two_thirds",
            },
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    (store, facts, winner)
}

#[tokio::test]
async fn a_vacancy_vacates_the_seat_and_opens_a_linked_round_without_the_holder() {
    let dir = tempfile::tempdir().unwrap();
    let (store, facts, winner) = elected_first(dir.path()).await;
    let original = facts.position_id;
    let before = store.positions(facts.election_id).await.unwrap();
    let original_row = before.iter().find(|p| p.id == original).unwrap().clone();
    let entries_before = audit_len(&store).await;

    let replacement = store
        .vacate_position(original, "  resigned  ", false)
        .await
        .unwrap();

    // The original keeps its result and is marked vacated.
    assert_eq!(
        position_row(&store, original).await,
        (
            "vacated".to_owned(),
            Some(winner),
            Some("stage1_two_thirds".to_owned())
        )
    );
    // The new round is linked, ready, and copies what the original had.
    let after = store.positions(facts.election_id).await.unwrap();
    let new_row = after.iter().find(|p| p.id == replacement).unwrap();
    assert_eq!(new_row.state, "ready");
    assert_eq!(new_row.title, format!("{}, round 2", original_row.title));
    assert_eq!(new_row.scope_kind, original_row.scope_kind);
    assert_eq!(new_row.s1_seconds, original_row.s1_seconds);
    assert_eq!(new_row.s2_seconds, original_row.s2_seconds);
    // R is the value fixed at opening, never recomputed.
    assert!(original_row.registered_count.is_some());
    assert_eq!(new_row.registered_count, original_row.registered_count);
    assert_eq!(round_row(&store, replacement).await, (2, Some(original)));
    // The nominee list is the original's without the previous holder.
    assert_eq!(nominee_names(&store, original).await.len(), 2);
    assert_eq!(nominee_names(&store, replacement).await, vec!["Nominee 1"]);
    // The new round sits right after the original; the rest keep their order.
    let mut ordered: Vec<_> = after.iter().collect();
    ordered.sort_by_key(|p| p.sort_order);
    let titles: Vec<&str> = ordered.iter().map(|p| p.title.as_str()).collect();
    assert_eq!(
        titles,
        vec![
            "Position 0",
            "Position 0, round 2",
            "Position 1",
            "Position 2"
        ]
    );
    // One vacancy row and one audit entry, in one step.
    let vacancies = store.vacancies(facts.election_id).await.unwrap();
    assert_eq!(vacancies.len(), 1);
    assert_eq!(vacancies[0].position_id, original);
    assert_eq!(vacancies[0].replacement_id, replacement);
    assert_eq!(vacancies[0].holder_nominee_id, Some(winner));
    assert_eq!(vacancies[0].reason, "resigned");
    assert_eq!(
        entries_of(&store, "position_vacated").await,
        vec![format!(
            "position_id={original}; replacement_id={replacement}; \
             holder_nominee_id={winner}; round=2; previous_holder_excluded=true; \
             nominees_copied=1; state=ready; reason=resigned"
        )]
    );
    assert_eq!(audit_len(&store).await, entries_before + 1);
}

#[tokio::test]
async fn the_operator_may_allow_the_previous_holder_back() {
    let dir = tempfile::tempdir().unwrap();
    let (store, facts, winner) = elected_first(dir.path()).await;
    let replacement = store
        .vacate_position(facts.position_id, "recall", true)
        .await
        .unwrap();
    assert_eq!(
        nominee_names(&store, replacement).await,
        vec!["Nominee 0", "Nominee 1"]
    );
    assert_eq!(
        entries_of(&store, "position_vacated").await,
        vec![format!(
            "position_id={}; replacement_id={replacement}; holder_nominee_id={winner}; \
             round=2; previous_holder_excluded=false; nominees_copied=2; state=ready; \
             reason=recall",
            facts.position_id
        )]
    );
}

#[tokio::test]
async fn a_chain_of_two_vacancies_keeps_r_and_excludes_each_previous_holder() {
    let dir = tempfile::tempdir().unwrap();
    let (store, facts, first_holder) = elected_first(dir.path()).await;
    let election = facts.election_id;
    let r1 = facts.position_id;
    let registered = |positions: &[PositionRecord], id: i64| {
        positions
            .iter()
            .find(|p| p.id == id)
            .unwrap()
            .registered_count
    };
    let fixed = registered(&store.positions(election).await.unwrap(), r1);
    assert!(fixed.is_some());

    // Round 2 has one nominee left, so it can be elected unopposed.
    let r2 = store.vacate_position(r1, "first", false).await.unwrap();
    let second_holder = store.elect_unopposed(r2).await.unwrap();
    assert_ne!(second_holder, first_holder);
    // Round 3 loses the second holder too, so nobody is left to copy: it is a
    // draft the operator fills, and the round suffix is replaced, not stacked.
    let r3 = store.vacate_position(r2, "second", false).await.unwrap();
    let positions = store.positions(election).await.unwrap();
    let round3 = positions.iter().find(|p| p.id == r3).unwrap();
    assert_eq!(round3.title, "Position 0, round 3");
    assert_eq!(round3.state, "draft");
    assert_eq!(round3.nominee_count, 0);
    assert_eq!(round3.registered_count, fixed);
    assert_eq!(round_row(&store, r3).await, (3, Some(r2)));
    assert_eq!(state_of(&store, election, r1).await, "vacated");
    assert_eq!(state_of(&store, election, r2).await, "vacated");
    assert!(nominee_names(&store, r3).await.is_empty());
    // A draft round takes a nominee and becomes ready like any new position.
    store
        .add_outside_nominee(r3, "Nominee 9", None, "invited")
        .await
        .unwrap();
    store.mark_position_ready(r3).await.unwrap();
    assert_eq!(state_of(&store, election, r3).await, "ready");

    let vacancies = store.vacancies(election).await.unwrap();
    let chain: Vec<(i64, i64, Option<i64>)> = vacancies
        .iter()
        .map(|v| (v.position_id, v.replacement_id, v.holder_nominee_id))
        .collect();
    assert_eq!(
        chain,
        vec![(r1, r2, Some(first_holder)), (r2, r3, Some(second_holder))]
    );
}

#[tokio::test]
async fn a_vacancy_that_cannot_apply_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, facts, _) = elected_first(dir.path()).await;
    let election = facts.election_id;
    let original = facts.position_id;
    let entries = audit_len(&store).await;
    let count = store.positions(election).await.unwrap().len();

    // A reason is required.
    assert!(matches!(
        store.vacate_position(original, "   ", false).await,
        Err(StoreError::ReasonRequired)
    ));
    // Only an elected position can be vacated: a ready one cannot.
    let ready = store
        .positions(election)
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.state == "ready")
        .unwrap()
        .id;
    assert!(matches!(
        store.vacate_position(ready, "no", false).await,
        Err(StoreError::PositionState)
    ));
    assert!(matches!(
        store.vacate_position(original + 1000, "no", false).await,
        Err(StoreError::PositionState)
    ));
    assert_eq!(audit_len(&store).await, entries);
    assert_eq!(store.positions(election).await.unwrap().len(), count);
    assert!(store.vacancies(election).await.unwrap().is_empty());
    assert_eq!(position_row(&store, original).await.0, "elected");

    // A vacated position cannot be vacated again.
    store
        .vacate_position(original, "first", false)
        .await
        .unwrap();
    assert!(matches!(
        store.vacate_position(original, "again", false).await,
        Err(StoreError::PositionState)
    ));
    assert_eq!(store.vacancies(election).await.unwrap().len(), 1);
    assert_eq!(entries_of(&store, "position_vacated").await.len(), 1);
}

#[tokio::test]
async fn a_vacancy_needs_an_open_election() {
    let dir = tempfile::tempdir().unwrap();
    let (store, facts, _) = elected_first(dir.path()).await;
    store
        .close_election(facts.election_id, "event over")
        .await
        .unwrap();
    let entries = audit_len(&store).await;
    assert!(matches!(
        store
            .vacate_position(facts.position_id, "late", false)
            .await,
        Err(StoreError::ElectionNotOpen)
    ));
    assert_eq!(audit_len(&store).await, entries);
    assert_eq!(position_row(&store, facts.position_id).await.0, "elected");
}

// ---- M7.5 group 1: published results are the only public read ----------------

#[tokio::test]
async fn only_a_published_tally_is_a_published_result() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, facts) = tallied(dir.path()).await;
    // Tallied but not published: nothing is public.
    assert!(store.published_results().await.unwrap().is_empty());
    let winner = facts.nominee_ids[0];
    store
        .publish_session(
            session,
            "counts match",
            PublishDecision::Elected {
                nominee_id: winner,
                reason: "stage1_two_thirds",
            },
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    let results = store.published_results().await.unwrap();
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result.session_id, session);
    assert_eq!(result.position_id, facts.position_id);
    assert_eq!(result.stage, Stage::One);
    assert_eq!(result.counts_json, tally_write().counts_json);
    assert_eq!(result.merkle_root, "ab".repeat(32));
    assert_eq!(
        result
            .nominees
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        facts.nominee_ids
    );
    let (id, name, rule) = result.winner.clone().expect("the session decided a winner");
    assert_eq!(id, winner);
    assert_eq!(rule, "stage1_two_thirds");
    assert!(
        result
            .nominees
            .iter()
            .any(|(n, display)| *n == id && *display == name)
    );
    // The row carries counts and names only: no ballot, voter or key.
    assert!(!format!("{result:?}").contains("signature"));
}

#[tokio::test]
async fn a_stage_one_result_that_goes_to_review_has_no_winner() {
    let dir = tempfile::tempdir().unwrap();
    let (store, session, _) = tallied(dir.path()).await;
    store
        .publish_session(
            session,
            "no two thirds",
            PublishDecision::Top3Review,
            SpoolState::EMPTY,
        )
        .await
        .unwrap();
    let results = store.published_results().await.unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].winner.is_none());
}

// ---- M7.5 group 1: the operator results overview ---------------------------

async fn extra_position(store: &Store, election: i64, title: &str) -> i64 {
    let id = store
        .create_position(
            election,
            PositionInput {
                title: title.into(),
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
        .add_outside_nominee(id, "Nominee A", None, "invited")
        .await
        .unwrap();
    store
        .add_outside_nominee(id, "Nominee B", None, "invited")
        .await
        .unwrap();
    store.mark_position_ready(id).await.unwrap();
    id
}

#[tokio::test]
async fn the_results_overview_marks_every_session_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (election, [first, second, _]) = open_election(&store).await;
    let voided_pos = extra_position(&store, election, "Voided").await;

    // Voided while open: the position is finished, so the next start is legal.
    let voided = store
        .start_session(voided_pos, Stage::One, 60)
        .await
        .unwrap()
        .session_id;
    store.void_position(voided_pos, "mistake").await.unwrap();

    // Published: tallied and published both flip. Elected finishes the
    // position; a top-3 review would still count as unfinished.
    let winner = store.nominees(first).await.unwrap()[0].id;
    let published = store
        .start_session(first, Stage::One, 60)
        .await
        .unwrap()
        .session_id;
    store
        .close_session(published, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(published).await.unwrap();
    store.record_tally(published, tally_write()).await.unwrap();
    store
        .publish_session(
            published,
            "done",
            PublishDecision::Elected {
                nominee_id: winner,
                reason: "stage1_two_thirds",
            },
            SpoolState::EMPTY,
        )
        .await
        .unwrap();

    // Tallied but not published: the one unfinished position, started last.
    let tallied = store
        .start_session(second, Stage::One, 60)
        .await
        .unwrap()
        .session_id;
    store
        .close_session(tallied, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(tallied).await.unwrap();
    store.record_tally(tallied, tally_write()).await.unwrap();

    let rows = store.tally_overview(election).await.unwrap();
    assert_eq!(rows.len(), 3);
    let by_id = |id: i64| rows.iter().find(|r| r.session_id == id).unwrap();
    let published_row = by_id(published);
    assert!(published_row.tallied && published_row.published && published_row.closed);
    assert_eq!(published_row.position_title, "Position 0");
    let tallied_row = by_id(tallied);
    assert!(tallied_row.tallied && !tallied_row.published && tallied_row.closed);
    assert_eq!(tallied_row.stage, Stage::One);
    let voided_row = by_id(voided);
    assert!(voided_row.voided && !voided_row.closed && !voided_row.tallied);
    assert_eq!(voided_row.position_title, "Voided");
    assert!(
        store
            .tally_overview(election + 50)
            .await
            .unwrap()
            .is_empty()
    );

    // The overview carries status words only: no counts and no voter link.
    let debug = format!("{rows:?}");
    assert!(!debug.contains("counts"));
}

#[tokio::test]
async fn a_ballot_in_the_overview_never_leaks_a_choice() {
    // The overview query must stay counts-free: seed a real ballot, then read.
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session) =
        closed_sealed(dir.path(), &[Choice::Nominee(1), Choice::Abstain], &[]).await;
    let election = {
        let mut conn = raw(dir.path()).await;
        let (id,): (i64,) =
            sqlx::query_as("SELECT election_id FROM positions p JOIN position_sessions s ON s.position_id = p.id WHERE s.id = ?")
                .bind(session)
                .fetch_one(&mut conn)
                .await
                .unwrap();
        id
    };
    store.record_tally(session, tally_write()).await.unwrap();
    let rows = store.tally_overview(election).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].tallied);
}

// ---- M7.5 group 2: the published ballot list --------------------------------

#[tokio::test]
async fn the_published_ballot_list_is_none_until_published() {
    use election_core::ballot::{self, Choice};
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(
        dir.path(),
        &[Choice::Nominee(1), Choice::Abstain, Choice::Nominee(2)],
        &[],
    )
    .await;
    assert!(store.published_ballots(session).await.unwrap().is_none());
    store.record_tally(session, tally_write()).await.unwrap();
    assert!(
        store.published_ballots(session).await.unwrap().is_none(),
        "a tally that is not published lists nothing"
    );
    assert!(
        store
            .published_ballots(session + 50)
            .await
            .unwrap()
            .is_none()
    );

    // Publish the way the store allows: published_at and publish_reason
    // together, once (the tallies_write_once trigger enforces the rest).
    let mut conn = raw(dir.path()).await;
    sqlx::query(
        "UPDATE tallies SET published_at = '2026-12-07T01:00:00.000Z', \
         publish_reason = 'test' WHERE position_session_id = ?",
    )
    .bind(session)
    .execute(&mut conn)
    .await
    .unwrap();

    let list = store.published_ballots(session).await.unwrap().unwrap();
    // The struct is exactly root, count and hashes: a literal with these
    // three fields compiles only while no payload field exists.
    let rebuilt = PublishedBallots {
        root: list.root,
        count: list.count,
        hashes: list.hashes.clone(),
    };
    assert_eq!(rebuilt, list);
    assert_eq!(list.count, 3);
    assert_eq!(
        list.root,
        store.recorded_sealed_root(session).await.unwrap().unwrap()
    );
    let sorted = store.ballots_sorted(session).await.unwrap();
    let expected: Vec<_> = sorted.iter().map(|b| b.inclusion_hash).collect();
    assert_eq!(list.hashes, expected, "hashes in sorted order");
    assert!(
        list.hashes.windows(2).all(|w| w[0] < w[1]),
        "sorted byte-wise"
    );

    // A ballot added after the seal makes the count disagree: an error,
    // never a partial list.
    let mut ballots_conn = SqliteConnectOptions::new()
        .filename(dir.path().join(BALLOTS_DB))
        .connect()
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
         VALUES (?, ?, ?, ?)",
    )
    .bind([9_u8; 16].as_slice())
    .bind(session)
    .bind(vec![0_u8; ballot::SEALED_LEN])
    .bind([8_u8; 32].as_slice())
    .execute(&mut ballots_conn)
    .await
    .unwrap();
    assert!(store.published_ballots(session).await.is_err());
}

#[tokio::test]
async fn a_voided_session_has_no_published_ballot_list() {
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session) = closed_sealed(dir.path(), &[Choice::Abstain], &[]).await;
    let position = {
        let mut conn = raw(dir.path()).await;
        let (id,): (i64,) =
            sqlx::query_as("SELECT position_id FROM position_sessions WHERE id = ?")
                .bind(session)
                .fetch_one(&mut conn)
                .await
                .unwrap();
        id
    };
    store.record_tally(session, tally_write()).await.unwrap();
    let mut conn = raw(dir.path()).await;
    sqlx::query(
        "UPDATE tallies SET published_at = '2026-12-07T01:00:00.000Z', \
         publish_reason = 'test' WHERE position_session_id = ?",
    )
    .bind(session)
    .execute(&mut conn)
    .await
    .unwrap();
    assert!(store.published_ballots(session).await.unwrap().is_some());
    store.void_position(position, "mistake").await.unwrap();
    assert!(store.published_ballots(session).await.unwrap().is_none());
}

// ---- M7.5 group 3: the two receipt lookups ----------------------------------

#[tokio::test]
async fn the_receipt_lookups_answer_only_for_a_published_session() {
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
    let hash = store.ballots_sorted(session).await.unwrap()[0].inclusion_hash;
    let mut conn = raw(dir.path()).await;
    let (stamp,): (String,) =
        sqlx::query_as("SELECT receipt_stamp FROM participation WHERE position_session_id = ?")
            .bind(session)
            .fetch_one(&mut conn)
            .await
            .unwrap();

    // Tallied but unpublished: even real values answer false.
    store.record_tally(session, tally_write()).await.unwrap();
    assert!(!store.ballot_included(session, &hash).await.unwrap());
    assert!(!store.stamp_recorded(session, &stamp).await.unwrap());

    sqlx::query(
        "UPDATE tallies SET published_at = '2026-12-07T01:00:00.000Z', \
         publish_reason = 'test' WHERE position_session_id = ?",
    )
    .bind(session)
    .execute(&mut conn)
    .await
    .unwrap();

    assert!(store.ballot_included(session, &hash).await.unwrap());
    assert!(!store.ballot_included(session, &[9_u8; 32]).await.unwrap());
    assert!(store.stamp_recorded(session, &stamp).await.unwrap());
    assert!(
        !store
            .stamp_recorded(session, &"0".repeat(64))
            .await
            .unwrap()
    );
    assert!(!store.ballot_included(session + 50, &hash).await.unwrap());
    assert!(!store.stamp_recorded(session + 50, &stamp).await.unwrap());
}

// ---- M7.5 group 4: the printed results facts -------------------------------

#[tokio::test]
async fn the_print_facts_list_only_published_results() {
    use election_core::ballot::Choice;
    let dir = tempfile::tempdir().unwrap();
    let (store, session, position) = started_first_session(dir.path()).await;
    let voter = only_voter(dir.path()).await;
    seed_session(
        dir.path(),
        &store,
        session,
        &[Choice::Nominee(1), Choice::Abstain],
        &[voter],
    )
    .await;
    store
        .close_session(session, CloseTrigger::Operator)
        .await
        .unwrap();
    store.seal_session_ballots(session).await.unwrap();
    store.record_tally(session, tally_write()).await.unwrap();
    let mut conn = raw(dir.path()).await;
    let (election,): (i64,) = sqlx::query_as("SELECT election_id FROM positions WHERE id = ?")
        .bind(position)
        .fetch_one(&mut conn)
        .await
        .unwrap();

    // Tallied but unpublished: every position is listed, none has results.
    let facts = store.print_facts(election).await.unwrap().unwrap();
    assert_eq!(facts.election_name, "Test");
    assert_eq!(facts.positions.len(), 3);
    assert!(facts.positions.iter().all(|p| p.results.is_empty()));
    assert!(store.print_facts(election + 50).await.unwrap().is_none());

    sqlx::query(
        "UPDATE tallies SET published_at = '2026-12-07T01:00:00.000Z', \
         publish_reason = 'test' WHERE position_session_id = ?",
    )
    .bind(session)
    .execute(&mut conn)
    .await
    .unwrap();

    let facts = store.print_facts(election).await.unwrap().unwrap();
    let published = facts
        .positions
        .iter()
        .find(|p| p.position_id == position)
        .unwrap();
    assert_eq!(published.results.len(), 1);
    assert_eq!(published.results[0].session_id, session);
    assert_eq!(published.ballot_counts, vec![(session, 2)]);
    assert_eq!(published.title, "Position 0");
    // The other two positions have no published tally.
    assert!(
        facts
            .positions
            .iter()
            .filter(|p| p.position_id != position)
            .all(|p| p.results.is_empty())
    );
    // The audit head is the hash of the newest entry.
    let head = store.recent_audit(1).await.unwrap().pop().unwrap();
    assert_eq!(facts.audit_head_hash, head.hash);
}

#[tokio::test]
async fn a_snapshot_copies_both_databases_and_refuses_open_work() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let (_election, positions) = open_election(&store).await;

    // An open session refuses the snapshot before anything is written.
    let started = store
        .start_session(positions[0], Stage::One, 60)
        .await
        .unwrap();
    let snap = dir.path().join("snap");
    let refused = store.snapshot_to(&snap).await.unwrap_err();
    assert!(matches!(
        refused,
        StoreError::BackupRefused("unfinished_session")
    ));
    assert!(!snap.exists());

    store
        .close_session(started.session_id, CloseTrigger::Operator)
        .await
        .unwrap();

    // A non-empty target is refused.
    std::fs::create_dir_all(&snap).unwrap();
    std::fs::write(snap.join("junk"), b"x").unwrap();
    let refused = store.snapshot_to(&snap).await.unwrap_err();
    assert!(matches!(
        refused,
        StoreError::BackupRefused("target_not_empty")
    ));

    let entries = store.audit_entries().await.unwrap();
    let entries_before = entries.len();
    let head_before = entries.last().unwrap().hash.clone();

    // A fresh directory gets exactly the two database files.
    let fresh = dir.path().join("fresh");
    let files = store.snapshot_to(&fresh).await.unwrap();
    assert_eq!(files.main_path, fresh.join(MAIN_DB));
    assert_eq!(files.ballots_path, fresh.join(BALLOTS_DB));
    let mut names: Vec<_> = std::fs::read_dir(&fresh)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            std::ffi::OsStr::new(BALLOTS_DB).to_owned(),
            std::ffi::OsStr::new(MAIN_DB).to_owned()
        ]
    );

    // The copy passes integrity_check and carries the same audit head.
    let mut conn = SqliteConnectOptions::new()
        .filename(&files.main_path)
        .read_only(true)
        .connect()
        .await
        .unwrap();
    let (integrity,): (String,) = sqlx::query_as("PRAGMA integrity_check")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(integrity, "ok");
    let (audit_rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM audit_log")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(audit_rows as usize, entries_before);
    let (head,): (String,) = sqlx::query_as("SELECT hash FROM audit_log ORDER BY id DESC LIMIT 1")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(head, head_before);

    // ballots.db copies too.
    let mut ballots = SqliteConnectOptions::new()
        .filename(&files.ballots_path)
        .read_only(true)
        .connect()
        .await
        .unwrap();
    let (integrity,): (String,) = sqlx::query_as("PRAGMA integrity_check")
        .fetch_one(&mut ballots)
        .await
        .unwrap();
    assert_eq!(integrity, "ok");
}
