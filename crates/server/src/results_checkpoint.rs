//! Checkpoint `results_checkpoint` (`docs/implementation-tasks.md` M7): one
//! invented election run end to end — a national position wins stage 1 at
//! exactly `3N = 2R`, a section position goes through top-3 review with a
//! third-place tie, stage 2 and a decided first-place tie, a third position
//! is vacated and re-elected, every close reconciles and backs up, and the
//! audit chain, evidence packages, printed page, receipt checks and the
//! latest backup all verify. CP6 covers the three refusal variants.
//!
//! Everything is invented data sealed to the invented fixture keys in
//! `tests/fixtures`; the backup identity is generated per test.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
    response::Response,
};
use crypto_box::{PublicKey, aead::OsRng};
use election_core::ballot::{self, Choice, PADDING_LEN};
use election_core::session::Stage;
use roll::Voter;
use store::{ElectionScope, PositionInput, SpoolState, Store};
use tower::ServiceExt;

use crate::app_with_tally;
use crate::clock::Clocks;
use crate::keys::{self, parse_public_key_hex};
use crate::operator;
use crate::restore::{self, RestoreArgs};
use crate::submit_tests::Harness;
use crate::tally::TallyConfig;
use crate::test_fixtures::keys_dir;
use crate::voter_web::tests::cookie_pair;

const PASSPHRASE: &str = "test-invented-passphrase";
const OPERATOR_PASSWORD: &str = "correct horse battery";
const BINARY_HASH: &str = "b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1b1";
const VOTERS: usize = 9;

const PINS: [&str; 10] = [
    "4829", "7351", "6248", "5063", "8417", "9352", "6741", "8093", "3579", "4692",
];

fn fixture_pub(name: &str) -> [u8; 32] {
    parse_public_key_hex(&std::fs::read_to_string(keys_dir().join(name)).unwrap()).unwrap()
}

fn voter_spec(i: usize) -> Voter {
    Voter {
        first_name: "Checkpoint".into(),
        middle_name: None,
        last_name: format!("Voter{i:02}"),
        license_number: format!("LIC-C{i:03}"),
        birth_date: format!("19{:02}-{:02}-{:02}", 70 + i % 30, i % 12 + 1, i % 27 + 1),
        sex: if i.is_multiple_of(2) { "F" } else { "M" }.into(),
        district: "North".into(),
        // Even indices sit in Alpha, odd in Beta: five and four voters.
        section: if i.is_multiple_of(2) { "Alpha" } else { "Beta" }.into(),
        license_level: None,
    }
}

/// One enrolled voter account.
struct VoterAccount {
    device: String,
    pin: &'static str,
    voter: Voter,
}

/// The whole checkpoint election: store, router, positions, voters, keys.
struct Election {
    harness: Harness,
    election: i64,
    national: i64,
    section: i64,
    vacancy: i64,
    /// `position_id -> nominee ids in id order`.
    nominees: BTreeMap<i64, Vec<i64>>,
    voters: Vec<VoterAccount>,
    key_dir: tempfile::TempDir,
    backup_dir: tempfile::TempDir,
    backup_identity: age::x25519::Identity,
    code: AtomicU64,
}

impl Election {
    fn store(&self) -> &Store {
        &self.harness.store
    }

    fn nominees_of(&self, position: i64) -> &[i64] {
        &self.nominees[&position]
    }

    /// Signs in as the operator once and returns `(cookies, csrf)`.
    async fn operator_login(&self) -> (String, String) {
        let login = self
            .harness
            .app
            .clone()
            .oneshot(Request::get("/operator/login").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let csrf = cookie_pair(&login, "evote_csrf").unwrap();
        let token = csrf.split_once('=').unwrap().1.to_owned();
        let signed_in = self
            .harness
            .app
            .clone()
            .oneshot(
                Request::post("/operator/login")
                    .header(header::COOKIE, &csrf)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!(
                        "csrf={token}&username=admin&password={}",
                        OPERATOR_PASSWORD.replace(' ', "%20")
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(signed_in.status(), StatusCode::SEE_OTHER);
        let session = cookie_pair(&signed_in, "evote_session").unwrap();
        (format!("{csrf}; {session}"), token)
    }

    /// A form POST as the operator, with the loopback peer the key pages need.
    async fn operator_post(&self, uri: &str, cookies: &str, csrf: &str, form: &str) -> Response {
        self.harness
            .app
            .clone()
            .oneshot(
                Request::post(uri)
                    .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                        [127, 0, 0, 1],
                        50_000,
                    ))))
                    .header(header::COOKIE, cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf}&{form}")))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// Opens a session on `position` and returns its id.
    async fn open(&self, position: i64, stage: Stage) -> i64 {
        self.harness
            .controller
            .start(position, stage, 3600)
            .await
            .unwrap()
            .session_id
    }

    /// One real submit by roll voter `index` for `session_id`. Returns the
    /// `(inclusion code, receipt stamp)` of the receipt.
    async fn vote(&self, index: usize, session_id: i64, choice: Choice) -> (String, String) {
        let account = &self.voters[index];
        let voter = self.harness.unlock(&account.device, account.pin).await;
        let code = format!("{:032x}", self.code.fetch_add(1, Ordering::Relaxed) + 1);
        let public = PublicKey::from(fixture_pub("election.pub"));
        let padding = [0xC0_u8; PADDING_LEN];
        let plaintext = ballot::encode(u64::try_from(session_id).unwrap(), choice, &padding);
        let sealed = public.seal(&mut OsRng, &plaintext).unwrap();
        let response = self
            .harness
            .submit(&account.device, &voter, &code, &hex::encode(sealed))
            .await;
        assert_eq!(response.status(), StatusCode::OK, "submit refused");
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1 << 16)
                .await
                .unwrap(),
        )
        .unwrap();
        (
            body["inclusion_code"].as_str().unwrap().to_owned(),
            body["receipt_stamp"].as_str().unwrap().to_owned(),
        )
    }

    /// Closes `session_id` and runs the tick: final batch, seal,
    /// reconciliation and the encrypted backup.
    async fn close(&self, session_id: i64) {
        self.harness.controller.close_now(session_id).await.unwrap();
        self.harness.controller.tick().await.unwrap();
    }

    /// Tallies through the loopback route with the fixture passphrase.
    async fn tally(&self, session_id: i64) {
        let (cookies, csrf) = self.operator_login().await;
        let response = self
            .operator_post(
                &format!(
                    "/operator/elections/{}/sessions/{session_id}/tally",
                    self.election
                ),
                &cookies,
                &csrf,
                &format!("passphrase={PASSPHRASE}"),
            )
            .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "tally refused");
    }

    /// Publishes with a typed reason; asserts the redirect.
    async fn publish(&self, session_id: i64, reason: &str) {
        let (cookies, csrf) = self.operator_login().await;
        let response = self
            .operator_post(
                &format!(
                    "/operator/elections/{}/sessions/{session_id}/publish",
                    self.election
                ),
                &cookies,
                &csrf,
                &format!("reason={}", reason.replace(' ', "%20")),
            )
            .await;
        assert_eq!(
            response.status(),
            StatusCode::SEE_OTHER,
            "publish of session {session_id} refused"
        );
    }

    /// Approves the top-3 list of a stage 1 session (typed tie reason).
    async fn approve_top3(&self, session_id: i64, advance: &[i64], tie_reason: &str) {
        let (cookies, csrf) = self.operator_login().await;
        let mut form = format!(
            "passphrase={PASSPHRASE}&tie_reason={}",
            tie_reason.replace(' ', "%20")
        );
        for id in advance {
            form.push_str(&format!("&advance_{id}=on"));
        }
        let response = self
            .operator_post(
                &format!(
                    "/operator/elections/{}/sessions/{session_id}/top3",
                    self.election
                ),
                &cookies,
                &csrf,
                &form,
            )
            .await;
        assert_eq!(
            response.status(),
            StatusCode::SEE_OTHER,
            "top-3 approval of session {session_id} refused"
        );
    }

    /// Records the stage 2 first-place tie decision with a typed reason.
    async fn decide_tie(&self, session_id: i64, winner: i64, reason: &str) {
        let (cookies, csrf) = self.operator_login().await;
        let response = self
            .operator_post(
                &format!(
                    "/operator/elections/{}/sessions/{session_id}/tie",
                    self.election
                ),
                &cookies,
                &csrf,
                &format!(
                    "winner={winner}&reason={}&passphrase={PASSPHRASE}",
                    reason.replace(' ', "%20")
                ),
            )
            .await;
        assert_eq!(
            response.status(),
            StatusCode::SEE_OTHER,
            "tie decision of session {session_id} refused"
        );
    }

    /// Acknowledges the R4 flags of a session with a typed reason.
    async fn acknowledge_r4(&self, session_id: i64, reason: &str) {
        let (cookies, csrf) = self.operator_login().await;
        let response = self
            .operator_post(
                &format!(
                    "/operator/elections/{}/sessions/{session_id}/reconciliation/acknowledge",
                    self.election
                ),
                &cookies,
                &csrf,
                &format!("reason={}", reason.replace(' ', "%20")),
            )
            .await;
        assert_eq!(
            response.status(),
            StatusCode::SEE_OTHER,
            "R4 acknowledgement of session {session_id} refused"
        );
    }

    /// The `.tar.age` files in the backup directory, oldest first.
    fn backups(&self) -> Vec<PathBuf> {
        let mut files: Vec<_> = std::fs::read_dir(self.backup_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "age"))
            .collect();
        files.sort_by_key(|path| {
            std::fs::metadata(path)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        });
        files
    }

    fn key_dir_path(&self) -> &Path {
        self.key_dir.path()
    }

    /// Audit entries, oldest first.
    async fn audit(&self) -> Vec<election_core::audit::AuditRecord> {
        self.store().audit_entries().await.unwrap()
    }

    /// The actions of the audit chain, oldest first.
    async fn audit_actions(&self) -> Vec<String> {
        self.audit()
            .await
            .into_iter()
            .map(|entry| entry.action)
            .collect()
    }
}

/// The session ids and receipts of one full run (CP0 to CP3).
struct Flow {
    national_s1: i64,
    section_s1: i64,
    section_s2: i64,
    vacancy_s1: i64,
    vacancy_s2: i64,
    /// `(inclusion code, receipt stamp)` of the first national ballot.
    national_receipt: (String, String),
}

/// CP0. Builds the election: invented keys (the fixture pair plus a fresh
/// backup identity), a manual clock, a writable backup directory, twelve-free
/// nine-voter roll — five in section Alpha, four in Beta — and three
/// positions: one national, one section Alpha and one section Beta that will
/// be vacated.
async fn election_with_keys() -> Election {
    let data = tempfile::tempdir().unwrap();
    let store = Store::open(data.path()).await.unwrap();
    let op = operator::NewOperator::generate("admin", OPERATOR_PASSWORD).unwrap();
    store
        .create_operator(&op.username, &op.password_hash)
        .await
        .unwrap();
    store.create_district("North").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    store.create_section("North", "Beta").await.unwrap();
    let election = store
        .create_election("Checkpoint election", "2026-12-06", ElectionScope::National)
        .await
        .unwrap();
    for i in 0..VOTERS {
        store.add_roll_voter(election, voter_spec(i)).await.unwrap();
    }

    let backup_dir = tempfile::tempdir().unwrap();
    let backup_identity = age::x25519::Identity::generate();
    let (clocks, _manual) = Clocks::manual();
    let (mut harness, eid) = Harness::with_clocks_and_backup(
        (data, store, election),
        clocks,
        Some(crate::controller::BackupConfig {
            dir: backup_dir.path().to_path_buf(),
            binary_hash: BINARY_HASH.to_owned(),
        }),
    )
    .await;
    assert_eq!(eid, election);

    // The key stick: the two fixture key files plus a fresh backup identity
    // whose public recipient the election imports.
    let key_dir = tempfile::tempdir().unwrap();
    for name in ["election.key.age", "signing.key.age"] {
        std::fs::copy(keys_dir().join(name), key_dir.path().join(name)).unwrap();
    }
    {
        use age::secrecy::ExposeSecret;
        let secret = backup_identity.to_string();
        let encrypted =
            keys::encrypt_with_passphrase(secret.expose_secret().as_bytes(), PASSPHRASE).unwrap();
        std::fs::write(key_dir.path().join("backup.key.age"), encrypted).unwrap();
        std::fs::write(
            key_dir.path().join("backup.recipient"),
            format!("{}\n", backup_identity.to_public()),
        )
        .unwrap();
    }
    harness.app = app_with_tally(
        harness.controller.clone(),
        TallyConfig {
            key_dir: Some(key_dir.path().to_path_buf()),
            binary_hash: BINARY_HASH.to_owned(),
        },
    );

    // Positions and their outside nominees, all ready before the opening.
    let department = harness
        .store
        .create_department("Checkpoint board")
        .await
        .unwrap();
    let make = |title: &str, scope: ElectionScope, names: &[&str]| {
        let store = harness.store.clone();
        let title = title.to_owned();
        let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        async move {
            let position = store
                .create_position(
                    election,
                    PositionInput {
                        department_id: department,
                        title,
                        scope,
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
            for name in names {
                store
                    .add_outside_nominee(position, &name, None, "invited")
                    .await
                    .unwrap();
            }
            store.mark_position_ready(position).await.unwrap();
            position
        }
    };
    let national = make(
        "Checkpoint national",
        ElectionScope::National,
        &["Nat One", "Nat Two", "Nat Three"],
    )
    .await;
    let section = make(
        "Checkpoint section",
        ElectionScope::Section {
            district: "North".into(),
            section: "Alpha".into(),
        },
        &["Sec One", "Sec Two", "Sec Three", "Sec Four"],
    )
    .await;
    let vacancy = make(
        "Checkpoint vacancy",
        ElectionScope::Section {
            district: "North".into(),
            section: "Beta".into(),
        },
        &["Vac One", "Vac Two", "Vac Three"],
    )
    .await;

    harness
        .store
        .import_election_public_key(election, &fixture_pub("election.pub"))
        .await
        .unwrap();
    harness
        .store
        .import_signing_public_key(election, &fixture_pub("signing.pub"))
        .await
        .unwrap();
    harness
        .store
        .import_backup_recipient(election, &backup_identity.to_public().to_string())
        .await
        .unwrap();
    harness
        .store
        .open_election(election, "start")
        .await
        .unwrap();
    harness.controller.confirm_clock("admin").await.unwrap();

    let mut nominees = BTreeMap::new();
    for position in [national, section, vacancy] {
        let ids = harness
            .store
            .nominees(position)
            .await
            .unwrap()
            .into_iter()
            .map(|nominee| nominee.id)
            .collect();
        nominees.insert(position, ids);
    }

    // Enrol every roll voter once; devices persist across sessions.
    let mut voters = Vec::with_capacity(VOTERS);
    for i in 0..VOTERS {
        let spec = voter_spec(i);
        let device = harness
            .enroll(
                &spec.license_number,
                &spec.birth_date,
                &spec.first_name,
                &spec.last_name,
                &spec.sex,
                &spec.section,
                PINS[i % PINS.len()],
            )
            .await;
        voters.push(VoterAccount {
            device,
            pin: PINS[i % PINS.len()],
            voter: spec,
        });
    }

    Election {
        harness,
        election,
        national,
        section,
        vacancy,
        nominees,
        voters,
        key_dir,
        backup_dir,
        backup_identity,
        code: AtomicU64::new(0),
    }
}

/// Runs the whole scenario of CP0 to CP3 and returns the session ids.
async fn run_all(e: &Election) -> Flow {
    let n = |i: usize| e.nominees_of(e.national)[i];
    let s = |i: usize| e.nominees_of(e.section)[i];
    let v = |i: usize| e.nominees_of(e.vacancy)[i];

    // CP1: the national position. Six of nine registered vote Nat One —
    // 3 * 6 = 2 * 9 exactly — and one abstains.
    let national_s1 = e.open(e.national, Stage::One).await;
    let mut national_receipt = None;
    for (i, choice) in [
        Choice::Nominee(n(0) as u32),
        Choice::Nominee(n(0) as u32),
        Choice::Nominee(n(0) as u32),
        Choice::Nominee(n(0) as u32),
        Choice::Nominee(n(0) as u32),
        Choice::Nominee(n(0) as u32),
        Choice::Abstain,
    ]
    .into_iter()
    .enumerate()
    {
        let receipt = e.vote(i, national_s1, choice).await;
        if i == 0 {
            national_receipt = Some(receipt);
        }
    }
    e.close(national_s1).await;
    e.tally(national_s1).await;
    e.publish(national_s1, "counts match").await;

    // CP2: the section position. Stage 1: Sec One twice, Sec Two/Three/Four
    // once each — no two-thirds winner and a tie at the third-place cutoff.
    let section_s1 = e.open(e.section, Stage::One).await;
    for (i, choice) in [
        Choice::Nominee(s(0) as u32),
        Choice::Nominee(s(0) as u32),
        Choice::Nominee(s(1) as u32),
        Choice::Nominee(s(2) as u32),
        Choice::Nominee(s(3) as u32),
    ]
    .into_iter()
    .enumerate()
    {
        e.vote(2 * i, section_s1, choice).await;
    }
    e.close(section_s1).await;
    e.tally(section_s1).await;
    e.publish(section_s1, "counts match").await;

    // Top-3 review: advance the top three; the cutoff tie between Sec Three
    // and Sec Four is the operator's decision and needs a reason.
    e.approve_top3(
        section_s1,
        &[s(0), s(1), s(2)],
        "the seat went to the earlier nominee",
    )
    .await;

    // Stage 2: Sec One and Sec Two tie for first; the operator decides.
    let section_s2 = e.open(e.section, Stage::Two).await;
    for (i, choice) in [
        Choice::Nominee(s(0) as u32),
        Choice::Nominee(s(0) as u32),
        Choice::Nominee(s(1) as u32),
        Choice::Nominee(s(1) as u32),
        Choice::Nominee(s(2) as u32),
    ]
    .into_iter()
    .enumerate()
    {
        e.vote(2 * i, section_s2, choice).await;
    }
    e.close(section_s2).await;
    e.tally(section_s2).await;
    e.decide_tie(section_s2, s(1), "drew lots, the seat goes to Sec Two")
        .await;
    e.publish(section_s2, "counts match").await;

    // CP3: the Beta position wins stage 1, is vacated, and the new round is
    // elected.
    let vacancy_s1 = e.open(e.vacancy, Stage::One).await;
    for (i, choice) in [
        Choice::Nominee(v(0) as u32),
        Choice::Nominee(v(0) as u32),
        Choice::Nominee(v(0) as u32),
        Choice::Abstain,
    ]
    .into_iter()
    .enumerate()
    {
        e.vote(2 * i + 1, vacancy_s1, choice).await;
    }
    e.close(vacancy_s1).await;
    e.tally(vacancy_s1).await;
    e.publish(vacancy_s1, "counts match").await;

    let replacement = e
        .harness
        .controller
        .vacate(e.vacancy, "winner cannot serve", false)
        .await
        .unwrap();

    // The replacement round has its own copied nominee ids; the first one
    // (Vac Two's copy) is the new round's winner.
    let round2_winner = e.store().nominees(replacement).await.unwrap()[0].id;
    let vacancy_s2 = e.open(replacement, Stage::One).await;
    for (i, choice) in [
        Choice::Nominee(round2_winner as u32),
        Choice::Nominee(round2_winner as u32),
        Choice::Nominee(round2_winner as u32),
        Choice::Abstain,
    ]
    .into_iter()
    .enumerate()
    {
        e.vote(2 * i + 1, vacancy_s2, choice).await;
    }
    e.close(vacancy_s2).await;
    e.tally(vacancy_s2).await;
    e.publish(vacancy_s2, "counts match").await;

    Flow {
        national_s1,
        section_s1,
        section_s2,
        vacancy_s1,
        vacancy_s2,
        national_receipt: national_receipt.unwrap(),
    }
}

async fn get_public(app: &Router, uri: &str) -> String {
    let response = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    let body = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    String::from_utf8_lossy(&body).into_owned()
}

async fn get_operator(e: &Election, uri: &str) -> String {
    let (cookies, _) = e.operator_login().await;
    let response = e
        .harness
        .app
        .clone()
        .oneshot(
            Request::get(uri)
                .header(header::COOKIE, &cookies)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    let body = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    String::from_utf8_lossy(&body).into_owned()
}

// CP1. The national position wins stage 1 at exactly 3N = 2R, publishes,
// shows on /results, and a backup file exists.
#[tokio::test]
async fn cp1_national_wins_stage_1_and_is_backed_up() {
    let e = election_with_keys().await;
    let n0 = e.nominees_of(e.national)[0];
    let session = e.open(e.national, Stage::One).await;
    for i in 0..6 {
        e.vote(i, session, Choice::Nominee(n0 as u32)).await;
    }
    e.vote(6, session, Choice::Abstain).await;
    e.close(session).await;
    e.tally(session).await;
    e.publish(session, "counts match").await;

    // Exactly 3 * 6 = 2 * 9: the stored tally shows six votes for Nat One.
    let tally = e.store().stored_tally(session).await.unwrap().unwrap();
    assert!(
        tally.counts_json.contains(&format!("\"{n0}\":6")),
        "{}",
        tally.counts_json
    );
    let position = e
        .store()
        .positions(e.election)
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.id == e.national)
        .unwrap();
    assert_eq!(position.state, "elected");

    let results = get_public(&e.harness.app, "/results").await;
    assert!(results.contains("Nat One"), "{results}");
    assert!(results.contains("Checkpoint national"), "{results}");
    assert!(!e.backups().is_empty(), "no backup was written");
}

// CP2. The section position goes to top-3 review with a third-place tie;
// the operator approves with a typed reason, stage 2 runs, a first-place
// tie is decided with a reason, and the result publishes.
#[tokio::test]
async fn cp2_section_runs_top3_review_stage2_and_a_decided_tie() {
    let e = election_with_keys().await;
    {
        // Only the section position: stage 1 then stage 2.
        let s = |i: usize| e.nominees_of(e.section)[i];
        let s1 = e.open(e.section, Stage::One).await;
        for (i, choice) in [
            Choice::Nominee(s(0) as u32),
            Choice::Nominee(s(0) as u32),
            Choice::Nominee(s(1) as u32),
            Choice::Nominee(s(2) as u32),
            Choice::Nominee(s(3) as u32),
        ]
        .into_iter()
        .enumerate()
        {
            e.vote(2 * i, s1, choice).await;
        }
        e.close(s1).await;
        e.tally(s1).await;
        e.publish(s1, "counts match").await;
        e.approve_top3(
            s1,
            &[s(0), s(1), s(2)],
            "the seat went to the earlier nominee",
        )
        .await;
        let s2 = e.open(e.section, Stage::Two).await;
        for (i, choice) in [
            Choice::Nominee(s(0) as u32),
            Choice::Nominee(s(0) as u32),
            Choice::Nominee(s(1) as u32),
            Choice::Nominee(s(1) as u32),
            Choice::Nominee(s(2) as u32),
        ]
        .into_iter()
        .enumerate()
        {
            e.vote(2 * i, s2, choice).await;
        }
        e.close(s2).await;
        e.tally(s2).await;
        // First place is tied: publishing waits for the decision.
        let (cookies, csrf) = e.operator_login().await;
        let blocked = e
            .operator_post(
                &format!("/operator/elections/{}/sessions/{s2}/publish", e.election),
                &cookies,
                &csrf,
                "reason=counts%20match",
            )
            .await;
        assert_eq!(blocked.status(), StatusCode::CONFLICT);
        e.decide_tie(s2, s(1), "drew lots, the seat goes to Sec Two")
            .await;
        e.publish(s2, "counts match").await;
    }
    let position = e
        .store()
        .positions(e.election)
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.id == e.section)
        .unwrap();
    assert_eq!(position.state, "elected");
    let results = get_public(&e.harness.app, "/results").await;
    assert!(results.contains("Sec Two"), "{results}");
}

// CP3. The stage 1 winner of the Beta position is vacated; the new round
// runs and is elected, and the vacancy line shows on the printed page.
#[tokio::test]
async fn cp3_vacancy_runs_a_new_round_and_shows_on_the_printed_page() {
    let e = election_with_keys().await;
    let v = |i: usize| e.nominees_of(e.vacancy)[i];

    let s1 = e.open(e.vacancy, Stage::One).await;
    for (i, choice) in [
        Choice::Nominee(v(0) as u32),
        Choice::Nominee(v(0) as u32),
        Choice::Nominee(v(0) as u32),
        Choice::Abstain,
    ]
    .into_iter()
    .enumerate()
    {
        e.vote(2 * i + 1, s1, choice).await;
    }
    e.close(s1).await;
    e.tally(s1).await;
    e.publish(s1, "counts match").await;

    let replacement = e
        .harness
        .controller
        .vacate(e.vacancy, "winner cannot serve", false)
        .await
        .unwrap();
    // The replacement round has its own copied nominee ids; the first one
    // (Vac Two's copy) is the new round's winner.
    let round2_winner = e.store().nominees(replacement).await.unwrap()[0].id;
    let round2 = e.open(replacement, Stage::One).await;
    for (i, choice) in [
        Choice::Nominee(round2_winner as u32),
        Choice::Nominee(round2_winner as u32),
        Choice::Nominee(round2_winner as u32),
        Choice::Abstain,
    ]
    .into_iter()
    .enumerate()
    {
        e.vote(2 * i + 1, round2, choice).await;
    }
    e.close(round2).await;
    e.tally(round2).await;
    e.publish(round2, "counts match").await;

    let positions = e.store().positions(e.election).await.unwrap();
    let original = positions.iter().find(|p| p.id == e.vacancy).unwrap();
    assert_eq!(original.state, "vacated");
    let new_round = positions.iter().find(|p| p.id == replacement).unwrap();
    assert_eq!(new_round.state, "elected");

    let printed = get_operator(&e, &format!("/operator/elections/{}/print", e.election)).await;
    assert!(printed.contains("vacated"), "{printed}");
    assert!(printed.contains("winner cannot serve"), "{printed}");
    assert!(printed.contains("Vac Two"), "{printed}");
}

// CP4. After the full run: a receipt check passes for a real code and
// stamp, the printed page lists every result with both fingerprints and the
// binary hash, every evidence package verifies against the stored signing
// key, and the audit chain verifies and lists every step in order.
#[tokio::test]
async fn cp4_receipts_print_evidence_and_the_audit_chain_all_verify() {
    let e = election_with_keys().await;
    let flow = run_all(&e).await;

    // The receipt check: one code and one stamp from the national session.
    let (code, stamp) = &flow.national_receipt;
    let check_get = e
        .harness
        .app
        .clone()
        .oneshot(
            Request::get(format!("/results/{}/check", flow.national_s1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let csrf_cookie = check_get
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|raw| raw.split(';').next())
        .find(|pair| pair.starts_with("evote_csrf="))
        .unwrap()
        .to_owned();
    let csrf = csrf_cookie.split_once('=').unwrap().1.to_owned();
    for (field, value, expected) in [
        ("code", code.clone(), "is in the published ballot list"),
        ("stamp", stamp.clone(), "is recorded for this session"),
    ] {
        let uri = if field == "code" {
            format!("/results/{}/check/code", flow.national_s1)
        } else {
            format!("/results/{}/check/stamp", flow.national_s1)
        };
        let response = e
            .harness
            .app
            .clone()
            .oneshot(
                Request::post(&uri)
                    .header(header::COOKIE, &csrf_cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf}&{field}={value}")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        let body = axum::body::to_bytes(response.into_body(), 1024 * 256)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&body).contains(expected),
            "{field} check: {}",
            String::from_utf8_lossy(&body)
        );
    }

    // The printed page: every published result, both fingerprints, binary hash.
    let printed = get_operator(&e, &format!("/operator/elections/{}/print", e.election)).await;
    for name in ["Nat One", "Sec Two", "Vac Two"] {
        assert!(printed.contains(name), "printed page lacks {name}");
    }
    let election_fingerprint = election_core::audit::sha256_hex(&fixture_pub("election.pub"));
    let signing_fingerprint = election_core::audit::sha256_hex(&fixture_pub("signing.pub"));
    assert!(printed.contains(&election_fingerprint), "{printed}");
    assert!(printed.contains(&signing_fingerprint), "{printed}");
    assert!(printed.contains(BINARY_HASH), "{printed}");

    // Every tallied session's evidence package verifies against the stored
    // signing public key.
    let signing_hex = e
        .store()
        .signing_public_key_hex(e.election)
        .await
        .unwrap()
        .unwrap();
    let verifying = ed25519_dalek::VerifyingKey::from_bytes(
        &hex::decode(signing_hex).unwrap().try_into().unwrap(),
    )
    .unwrap();
    for session in [
        flow.national_s1,
        flow.section_s1,
        flow.section_s2,
        flow.vacancy_s1,
        flow.vacancy_s2,
    ] {
        let tally = e.store().stored_tally(session).await.unwrap().unwrap();
        let evidence = evidence_format::Evidence::from_json(tally.package.as_slice()).unwrap();
        let signature =
            ed25519_dalek::Signature::from_slice(&hex::decode(&evidence.signature).unwrap())
                .unwrap();
        assert!(
            ed25519_dalek::Verifier::verify(&verifying, &evidence.body.signing_bytes(), &signature)
                .is_ok(),
            "evidence of session {session} does not verify"
        );
    }

    // The audit chain verifies and lists every step in order.
    assert!(e.store().verify_audit_chain().await.is_ok());
    let actions = e.audit_actions().await;
    for required in [
        "session_started",
        "session_closed",
        "reconciliation",
        "ballots_sealed",
        "tally_computed",
        "result_published",
        "top3_approved",
        "tie_decided",
        "position_vacated",
        "backup_written",
    ] {
        assert!(actions.iter().any(|a| a == required), "no {required} entry");
    }
    let first = |action: &str| actions.iter().position(|a| a == action).unwrap();
    assert!(first("session_started") < first("session_closed"));
    assert!(first("tally_computed") < first("result_published"));
    assert!(first("result_published") < first("top3_approved"));
    assert!(first("top3_approved") < first("tie_decided"));
    assert!(first("tie_decided") < first("position_vacated"));
}

// CP5. The latest backup restores into an empty directory and passes R1 to
// R3 there.
#[tokio::test]
async fn cp5_the_latest_backup_restores_and_reverifies() {
    let e = election_with_keys().await;
    let _flow = run_all(&e).await;

    let backups = e.backups();
    assert!(!backups.is_empty());
    let latest = backups.last().unwrap().clone();
    // The manifest names the session the backup saw.
    let (manifest, _, _) = crate::backup::open_backup(&latest, &e.backup_identity).unwrap();

    let data_dir = tempfile::tempdir().unwrap().path().join("restored");
    restore::run_with_passphrase(
        &RestoreArgs {
            from: latest,
            key_dir: e.key_dir_path().to_path_buf(),
            data_dir: data_dir.clone(),
        },
        PASSPHRASE,
    )
    .await
    .unwrap();

    let (restored, _report) = Store::open_checked(&data_dir).await.unwrap();
    let entries = restored.audit_entries().await.unwrap();
    let head = entries.last().unwrap().hash.clone();
    // The restored chain is the backup's chain plus the `restore` entry.
    assert_eq!(entries.len() as u64, manifest.audit_entries + 1);
    assert_ne!(head, manifest.audit_head_hash);
    let report = restored
        .reconciliation_report(manifest.session_id, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(report.result.integrity_ok());
}

// CP6a. A tampered ballot fails R3 and blocks the tally.
#[tokio::test]
async fn cp6a_a_tampered_ballot_fails_r3_and_blocks_the_tally() {
    let e = election_with_keys().await;
    let n0 = e.nominees_of(e.national)[0];
    let session = e.open(e.national, Stage::One).await;
    e.vote(0, session, Choice::Nominee(n0 as u32)).await;
    e.close(session).await;

    // One ballot row whose inclusion hash was never sealed: R3's recomputed
    // root no longer matches the recorded one.
    {
        use sqlx::{ConnectOptions, sqlite::SqliteConnectOptions};
        let mut conn = SqliteConnectOptions::new()
            .filename(e.harness._dir.path().join(store::BALLOTS_DB))
            .foreign_keys(false)
            .connect()
            .await
            .unwrap();
        let public = PublicKey::from(fixture_pub("election.pub"));
        let plaintext = ballot::encode(
            u64::try_from(session).unwrap(),
            Choice::Abstain,
            &[0xBB_u8; PADDING_LEN],
        );
        let sealed = public.seal(&mut OsRng, &plaintext).unwrap();
        sqlx::query(
            "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
             VALUES (?, ?, ?, ?)",
        )
        .bind([0xEE_u8; 16].as_slice())
        .bind(session)
        .bind(sealed)
        .bind([0x77_u8; 32].as_slice())
        .execute(&mut conn)
        .await
        .unwrap();
    }

    let (cookies, csrf) = e.operator_login().await;
    let response = e
        .operator_post(
            &format!(
                "/operator/elections/{}/sessions/{session}/tally",
                e.election
            ),
            &cookies,
            &csrf,
            &format!("passphrase={PASSPHRASE}"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 256)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("R3 FAIL"), "{body}");
    assert!(e.store().stored_tally(session).await.unwrap().is_none());
    assert!(
        !e.audit_actions()
            .await
            .iter()
            .any(|a| a == "tally_computed")
    );
}

// CP6b. An out-of-scope participant blocks publish until acknowledged.
#[tokio::test]
async fn cp6b_an_out_of_scope_participant_blocks_publish_until_acknowledged() {
    let e = election_with_keys().await;
    let s = |i: usize| e.nominees_of(e.section)[i];
    let session = e.open(e.section, Stage::One).await;
    // Four in-scope ballots; the out-of-scope one below makes five in all,
    // exactly the registered count of the Alpha section.
    for (i, choice) in [
        Choice::Nominee(s(0) as u32),
        Choice::Nominee(s(0) as u32),
        Choice::Nominee(s(1) as u32),
        Choice::Nominee(s(2) as u32),
    ]
    .into_iter()
    .enumerate()
    {
        e.vote(2 * i, session, choice).await;
    }

    // A Beta voter — on the roll and enrolled, but outside the Alpha
    // section's scope — has a participation row and a sealed ballot anyway.
    let beta = &e.voters[7].voter;
    let voter_id = {
        use sqlx::{ConnectOptions, sqlite::SqliteConnectOptions};
        let mut conn = SqliteConnectOptions::new()
            .filename(e.harness._dir.path().join(store::MAIN_DB))
            .foreign_keys(false)
            .connect()
            .await
            .unwrap();
        let (id,): (i64,) = sqlx::query_as("SELECT id FROM voters WHERE license_number = ?")
            .bind(&beta.license_number)
            .fetch_one(&mut conn)
            .await
            .unwrap();
        id
    };
    e.store()
        .record_participation(vec![store::ParticipationEntry {
            voter_id,
            position_session_id: session,
        }])
        .await
        .unwrap();
    {
        use sqlx::{ConnectOptions, sqlite::SqliteConnectOptions};
        let mut conn = SqliteConnectOptions::new()
            .filename(e.harness._dir.path().join(store::BALLOTS_DB))
            .foreign_keys(false)
            .connect()
            .await
            .unwrap();
        let public = PublicKey::from(fixture_pub("election.pub"));
        let plaintext = ballot::encode(
            u64::try_from(session).unwrap(),
            Choice::Abstain,
            &[0xDD_u8; PADDING_LEN],
        );
        let sealed = public.seal(&mut OsRng, &plaintext).unwrap();
        let code = [0x42_u8; ballot::INCLUSION_CODE_LEN];
        sqlx::query(
            "INSERT INTO ballots (id, position_session_id, sealed_payload, inclusion_hash)
             VALUES (?, ?, ?, ?)",
        )
        .bind([0x43_u8; 16].as_slice())
        .bind(session)
        .bind(sealed)
        .bind(ballot::inclusion_hash(&code).as_slice())
        .execute(&mut conn)
        .await
        .unwrap();
    }

    e.close(session).await;
    e.tally(session).await;

    // R4 flags the out-of-scope participant; publish is blocked.
    let (cookies, csrf) = e.operator_login().await;
    let blocked = e
        .operator_post(
            &format!(
                "/operator/elections/{}/sessions/{session}/publish",
                e.election
            ),
            &cookies,
            &csrf,
            "reason=counts%20match",
        )
        .await;
    assert_eq!(blocked.status(), StatusCode::CONFLICT);
    let report = e
        .store()
        .reconciliation_report(session, SpoolState::EMPTY)
        .await
        .unwrap();
    assert!(matches!(
        report.result.r4,
        election_core::reconcile::R4::Flagged(_)
    ));

    // The typed acknowledgement clears it and the publish goes through.
    e.acknowledge_r4(session, "reviewed the flagged participant")
        .await;
    e.publish(session, "counts match").await;
}

// CP6c. A wrong passphrase leaves exactly one `key_load_failed` entry and
// no other trace.
#[tokio::test]
async fn cp6c_a_wrong_passphrase_leaves_exactly_one_audit_entry() {
    let e = election_with_keys().await;
    let n0 = e.nominees_of(e.national)[0];
    let session = e.open(e.national, Stage::One).await;
    e.vote(0, session, Choice::Nominee(n0 as u32)).await;
    e.close(session).await;

    let (cookies, csrf) = e.operator_login().await;
    // The login wrote its own entry; count from after it.
    let before = e.audit().await;
    let response = e
        .operator_post(
            &format!(
                "/operator/elections/{}/sessions/{session}/tally",
                e.election
            ),
            &cookies,
            &csrf,
            "passphrase=wrong-invented-passphrase",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let after = e.audit().await;
    let added: Vec<_> = after.iter().skip(before.len()).collect();
    // The tally re-ran reconciliation first, then the key load failed:
    // exactly one `key_load_failed` entry and nothing else.
    assert_eq!(added.len(), 2, "expected exactly two new audit entries");
    assert_eq!(added[0].action, "reconciliation");
    assert_eq!(added[1].action, "key_load_failed");
    assert!(added[1].detail.contains("purpose=tally"));
    assert!(added[1].detail.contains(&format!("session={session}")));
    assert!(e.store().stored_tally(session).await.unwrap().is_none());
}
