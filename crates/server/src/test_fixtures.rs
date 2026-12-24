//! Shared fixtures for the M7 route tests (`docs/implementation-tasks.md`
//! package X0): a closed session with real sealed ballots submitted through
//! the router, so tally, publish, receipt-check and print tests exercise the
//! whole path instead of stored rows.
//!
//! Everything here is invented data sealed to each session's ballot key. No
//! real voter, key or ballot exists.

use axum::{
    Router,
    http::{Method, StatusCode},
    response::Response,
};
use crypto_box::{PublicKey, aead::OsRng};
use election_core::ballot::{self, Choice, PADDING_LEN};
use roll::Voter;
use serde_json::{Value, json};
use store::{ElectionScope, PositionInput, Store};

use crate::api::tests::{local, request, send};
use crate::app_with_tally;
use crate::operator;
use crate::submit_tests::Harness;
use crate::tally::TallyConfig;
use crate::voter_web::tests::cookie_pair;

/// How many invented roll voters a fixture election gets per submitted
/// ballot. Each voter votes once, so the count equals `choices.len()`.
const MAX_VOTERS: usize = 16;

const PINS: [&str; 10] = [
    "4829", "7351", "6248", "5063", "8417", "9352", "6741", "8093", "3579", "4692",
];

/// The public ballot key of one session, as its ballot page publishes it.
pub(crate) async fn ballot_public_key(store: &Store, session_id: i64) -> PublicKey {
    let bytes = store.ballot_public_key(session_id).await.unwrap().unwrap();
    PublicKey::from_slice(&bytes).unwrap()
}

/// One invented roll voter, enrolled through the real routes.
struct VoterSpec {
    voter: Voter,
    pin: &'static str,
}

fn voter_specs(count: usize) -> Vec<VoterSpec> {
    (0..count.min(MAX_VOTERS))
        .map(|i| VoterSpec {
            voter: Voter {
                first_name: "Fixture".into(),
                middle_name: None,
                last_name: format!("Voter{i:02}"),
                license_number: format!("LIC-F{i:03}"),
                birth_date: format!("19{:02}-{:02}-{:02}", 70 + i % 30, i % 12 + 1, i % 27 + 1),
                sex: if i % 2 == 0 { "F" } else { "M" }.into(),
                district: "North".into(),
                section: if i % 2 == 0 { "Alpha" } else { "Beta" }.into(),
                license_level: None,
            },
            pin: PINS[i % PINS.len()],
        })
        .collect()
}

/// A store seeded like `voter_web::tests::seed_store_with_voter`, but with
/// `voters` invented roll voters and no registration started (the caller's
/// [`Harness`] does that).
async fn seed_fixture_store(voters: usize) -> (tempfile::TempDir, Store, i64, Vec<VoterSpec>) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let op = operator::NewOperator::generate("admin", "correct horse battery").unwrap();
    store
        .create_operator(&op.username, &op.password_hash)
        .await
        .unwrap();
    store.create_district("North").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    store.create_section("North", "Beta").await.unwrap();
    let eid = store
        .create_election("Fixture election", "2026-12-06", ElectionScope::National)
        .await
        .unwrap();
    let specs = voter_specs(voters.max(1));
    for spec in &specs {
        store.add_roll_voter(eid, spec.voter.clone()).await.unwrap();
    }
    (dir, store, eid, specs)
}

/// Opens the election with one national position and two outside nominees.
/// Mirrors `open_with_position`.
async fn open_fixture_position(store: &Store, eid: i64) -> i64 {
    let position = store
        .create_position(
            eid,
            PositionInput {
                title: "Fixture position".into(),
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
    for name in ["Fixture One", "Fixture Two"] {
        store
            .add_outside_nominee(position, name, None, "invited")
            .await
            .unwrap();
    }
    store.mark_position_ready(position).await.unwrap();
    store.open_election(eid, "start").await.unwrap();
    position
}

/// Enrolls a device straight through the store for every roll voter who has no
/// live one. Enrollment closes when voting opens and `R` counts enrolled voters
/// only, so tests that open an election without going through the voter routes
/// call this first.
pub(crate) async fn enroll_unenrolled(store: &Store, election: i64) {
    for voter in store.roll_voters(election).await.unwrap() {
        let record = store
            .find_voter_by_license(election, &voter.license_number)
            .await
            .unwrap()
            .unwrap();
        if store.has_live_device(record.id).await.unwrap() {
            continue;
        }
        store
            .enroll_device(
                election,
                record.id,
                &format!("fixture-token-{}", record.id),
                "fixture-pin-hash",
                "fixture phone",
                Vec::new(),
            )
            .await
            .unwrap();
    }
}

/// A small manual-clock election for tests that drive the controller
/// directly: two contested positions and one unopposed one. The election is
/// left in registration unless `open` is set.
pub(crate) struct Fixture {
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) store: Store,
    pub(crate) controller: crate::controller::SessionController,
    pub(crate) clock: std::sync::Arc<crate::clock::ManualClock>,
    pub(crate) app: Router,
    pub(crate) positions: [i64; 3],
}

pub(crate) async fn fixture(open: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let account = operator::NewOperator::generate("admin", "correct horse battery").unwrap();
    store
        .create_operator(&account.username, &account.password_hash)
        .await
        .unwrap();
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
            Voter {
                first_name: "Ana".into(),
                middle_name: None,
                last_name: "Secretvoter".into(),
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
    if open {
        enroll_unenrolled(&store, election).await;
        store.open_election(election, "start").await.unwrap();
    }
    let (clocks, clock) = crate::clock::Clocks::manual();
    let controller = crate::controller::SessionController::new(store.clone(), clocks);
    let app = app_with_tally(
        controller.clone(),
        TallyConfig {
            binary_hash: "b1".repeat(32),
        },
    );
    Fixture {
        _dir: dir,
        store,
        controller,
        clock,
        app,
        positions,
    }
}

impl Fixture {
    /// Passes the start-up gate for a rehearsal.
    pub(crate) async fn pass_gate(&self) {
        self.controller.confirm_clock("admin").await.unwrap();
    }
}

pub(crate) async fn fetch_public(f: &Fixture, uri: &str) -> (StatusCode, String) {
    let response = send(&f.app, local(request(Method::GET, uri, "", None))).await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 256)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// A closed, tallied-inputs session: `choices.len()` voters each submitted one
/// real ballot sealed to the session's ballot key, the session was closed and
/// the final batch committed. Nothing is tallied or published yet.
pub(crate) struct VotedSession {
    pub(crate) _dir: tempfile::TempDir,
    pub(crate) store: Store,
    /// The router, with the binary hash configured for the tally.
    pub(crate) app: Router,
    pub(crate) election: i64,
    pub(crate) position_id: i64,
    pub(crate) session_id: i64,
    /// The inclusion code of each submit, in submit order.
    pub(crate) receipts: Vec<String>,
}

/// Builds a [`VotedSession`] with one real `POST /vote/submit` per choice.
/// `Choice::Nominee` ids are `1` and `2` for the fixture position's two
/// nominees. Abstentions are `Choice::Abstain`.
pub(crate) async fn closed_voted_session(choices: &[Choice]) -> VotedSession {
    voted_session(choices, false, true).await
}

/// Like [`closed_voted_session`], but one extra roll voter takes part without
/// ever enrolling a device: a participation row and a sealed ballot are
/// written directly before the close, so reconciliation R1 to R3 pass and R4
/// flags exactly that voter (`NoActiveDevice`). Used by the publish tests.
pub(crate) async fn closed_voted_session_flagged(choices: &[Choice]) -> VotedSession {
    voted_session(choices, true, true).await
}

/// Like [`closed_voted_session`], but the session is still open: votes are
/// in, the close has not run. Used by the publish-refusal tests.
pub(crate) async fn open_voted_session(choices: &[Choice]) -> VotedSession {
    voted_session(choices, false, false).await
}

async fn voted_session(choices: &[Choice], idle_voter: bool, close: bool) -> VotedSession {
    let count = choices.len();
    assert!(count <= MAX_VOTERS, "too many choices for the fixture");
    let voters = if idle_voter { count + 1 } else { count };
    assert!(voters <= MAX_VOTERS, "too many voters for the fixture");
    let (dir, store, eid, specs) = seed_fixture_store(voters).await;
    let (mut harness, eid) =
        Harness::with_clocks((dir, store, eid), crate::clock::Clocks::system()).await;
    // The tally records a binary hash; rebuild the router with one.
    harness.app = app_with_tally(
        harness.controller.clone(),
        TallyConfig {
            binary_hash: "b1".repeat(32),
        },
    );
    // Enrollment closes when voting opens and `R` counts enrolled voters only,
    // so every voter who votes enrolls first. The idle voter also enrolls so that
    // R includes them (keeping R1 satisfied when their injected ballot is added).
    // After the election opens their device row is deleted directly so that
    // `had_active_device` is false and R4 flags their participation.
    let enrolled = voters; // includes idle voter when idle_voter == true
    let mut devices = Vec::with_capacity(enrolled);
    for spec in specs.iter().take(enrolled) {
        devices.push(
            harness
                .enroll(
                    &spec.voter.license_number,
                    &spec.voter.birth_date,
                    &spec.voter.first_name,
                    &spec.voter.last_name,
                    &spec.voter.sex,
                    &spec.voter.section,
                    spec.pin,
                )
                .await,
        );
    }
    let position_id = open_fixture_position(&harness.store, eid).await;
    // Remove the idle voter's device so R4 flags them (they participated but
    // have no device record, triggering the out-of-scope check).
    if idle_voter {
        use sqlx::{ConnectOptions, sqlite::SqliteConnectOptions};
        let mut conn = SqliteConnectOptions::new()
            .filename(harness._dir.path().join(store::MAIN_DB))
            .foreign_keys(false)
            .connect()
            .await
            .unwrap();
        let idle_spec = &specs[count];
        sqlx::query(
            "DELETE FROM devices WHERE voter_id = \
             (SELECT id FROM voters WHERE license_number = ?)",
        )
        .bind(&idle_spec.voter.license_number)
        .execute(&mut conn)
        .await
        .unwrap();
    }
    harness.controller.confirm_clock("admin").await.unwrap();
    let session_id = harness
        .controller
        .start(position_id, election_core::session::Stage::One, 3600)
        .await
        .unwrap()
        .session_id;

    let public = ballot_public_key(&harness.store, session_id).await;
    let mut receipts = Vec::with_capacity(count);
    for (i, choice) in choices.iter().enumerate() {
        let spec = &specs[i];
        let device = devices[i].clone();
        let voter = harness.unlock(&device, spec.pin).await;
        let code = format!("{:032x}", i + 1);
        let session_u64 = u64::try_from(session_id).unwrap();
        let padding = [0xA0 + i as u8; PADDING_LEN];
        let plaintext = ballot::encode(session_u64, *choice, &padding);
        let sealed = public.seal(&mut OsRng, &plaintext).unwrap();
        let response = harness
            .submit(&device, &voter, &code, &hex::encode(sealed))
            .await;
        assert_eq!(response.status(), StatusCode::OK, "submit {i} refused");
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1 << 16)
                .await
                .unwrap(),
        )
        .unwrap();
        let inclusion_code = body["inclusion_code"].as_str().unwrap().to_owned();
        receipts.push(inclusion_code);
    }

    if idle_voter {
        // The extra voter is on the roll but never enrolled: one participation
        // row and one sealed ballot, written the way the batch writer leaves
        // them, so R1 to R3 pass and only R4 flags.
        let spec = &specs[count];
        let voter_id = {
            use sqlx::{ConnectOptions, sqlite::SqliteConnectOptions};
            let mut conn = SqliteConnectOptions::new()
                .filename(harness._dir.path().join(store::MAIN_DB))
                .foreign_keys(false)
                .connect()
                .await
                .unwrap();
            let (id,): (i64,) = sqlx::query_as("SELECT id FROM voters WHERE license_number = ?")
                .bind(&spec.voter.license_number)
                .fetch_one(&mut conn)
                .await
                .unwrap();
            id
        };
        harness
            .store
            .record_participation(vec![store::ParticipationEntry {
                voter_id,
                position_session_id: session_id,
            }])
            .await
            .unwrap();
        {
            use sqlx::{ConnectOptions, sqlite::SqliteConnectOptions};
            let mut conn = SqliteConnectOptions::new()
                .filename(harness._dir.path().join(store::BALLOTS_DB))
                .foreign_keys(false)
                .connect()
                .await
                .unwrap();
            let session_u64 = u64::try_from(session_id).unwrap();
            let padding = [0xEE_u8; PADDING_LEN];
            let plaintext = ballot::encode(session_u64, Choice::Abstain, &padding);
            let sealed = public.seal(&mut OsRng, &plaintext).unwrap();
            let code = [0xCC_u8; ballot::INCLUSION_CODE_LEN];
            sqlx::query(
                "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
                 VALUES (?, ?, ?, ?)",
            )
            .bind([0xDD_u8; 16].as_slice())
            .bind(session_id)
            .bind(sealed)
            .bind(ballot::inclusion_hash(&code).as_slice())
            .execute(&mut conn)
            .await
            .unwrap();
        }
    }

    if close {
        harness.controller.close_now(session_id).await.unwrap();
        harness.controller.tick().await.unwrap();
    }

    VotedSession {
        _dir: harness._dir,
        store: harness.store,
        app: harness.app,
        election: eid,
        position_id,
        session_id,
        receipts,
    }
}

impl VotedSession {
    /// Signs in as the fixture operator through the JSON API and returns the
    /// session cookie header value.
    pub(crate) async fn operator_login(&self) -> String {
        let body = json!({ "username": "admin", "password": "correct horse battery" });
        let request = request(Method::POST, "/api/auth/login", "", Some(&body));
        let response = send(&self.app, local(request)).await;
        assert_eq!(response.status(), StatusCode::OK);
        cookie_pair(&response, "evote_session").unwrap()
    }

    /// A JSON POST to an operator API route, from the server laptop.
    pub(crate) async fn operator_post(&self, uri: &str, cookies: &str, body: Value) -> Response {
        let request = request(Method::POST, uri, cookies, Some(&body));
        send(&self.app, local(request)).await
    }

    /// A GET with no cookies (the public API).
    pub(crate) async fn get_public(&self, uri: &str) -> Response {
        let request = request(Method::GET, uri, "", None);
        send(&self.app, request).await
    }
}

#[cfg(test)]
mod tests {
    use election_core::ballot::{Choice, INCLUSION_CODE_LEN, inclusion_hash};
    use election_core::reconcile::R1;
    use store::SpoolState;

    use super::closed_voted_session;

    /// The fixture position's two outside nominees are ids 1 and 2: the
    /// database is fresh and `nominees.id` is a plain `INTEGER PRIMARY KEY`.
    #[tokio::test]
    async fn three_real_submits_close_into_three_committed_ballots() {
        let voted =
            closed_voted_session(&[Choice::Nominee(1), Choice::Nominee(1), Choice::Abstain]).await;
        assert_eq!(
            voted
                .store
                .participation_count(voted.session_id)
                .await
                .unwrap(),
            3
        );
        assert_eq!(voted.store.ballot_count(voted.session_id).await.unwrap(), 3);
        let report = voted
            .store
            .reconciliation_report(voted.session_id, SpoolState::EMPTY)
            .await
            .unwrap();
        assert_eq!(report.result.r1, R1::Pass);
        assert!(
            voted
                .store
                .recorded_sealed_root(voted.session_id)
                .await
                .unwrap()
                .is_some()
        );

        let ballots = voted.store.ballots_sorted(voted.session_id).await.unwrap();
        assert_eq!(ballots.len(), 3);
        for code in &voted.receipts {
            let bytes: [u8; INCLUSION_CODE_LEN] = hex::decode(code).unwrap().try_into().unwrap();
            let hash = inclusion_hash(&bytes);
            assert!(
                ballots.iter().any(|ballot| ballot.inclusion_hash == hash),
                "receipt code {code} is not a committed ballot"
            );
        }
    }
}
