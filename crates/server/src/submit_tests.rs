//! Tests for `POST /vote/submit` (M6.4): eligibility, the spool, the receipt
//! stamp, the auto-lock after a receipt, and the commit grace.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use election_core::spool::{RECORD_LEN, decode};
use store::{Store, SubmitItem, SubmitOutcome};
use tower::ServiceExt;

use crate::app_with_controller;
use crate::clock::Clocks;
use crate::controller::SessionController;
use crate::voter_web::tests::{
    alpha_position, body_string, cookie_pair, get_csrf, open_with_position, seed_store_with_spool,
    seed_store_with_voter, start_running,
};

const CODE: &str = "0123456789abcdef0123456789abcdef";

fn sealed_hex(fill: &str) -> String {
    fill.repeat(304)
}

/// A spool that keeps nothing and fails on demand.
#[derive(Clone, Default)]
struct FlakySpool {
    fail: Arc<AtomicBool>,
}

impl store::SpoolFiles for FlakySpool {
    fn append_durable(&mut self, _session: i64, _records: &[Vec<u8>]) -> io::Result<()> {
        if self.fail.load(Ordering::SeqCst) {
            Err(io::Error::other("injected disk failure"))
        } else {
            Ok(())
        }
    }

    fn contains_inclusion_hash(
        &mut self,
        _session: i64,
        _inclusion_hash: &[u8; 32],
    ) -> io::Result<bool> {
        Ok(false)
    }
}

pub(crate) struct Harness {
    pub(crate) app: axum::Router,
    pub(crate) store: Store,
    pub(crate) controller: SessionController,
    pub(crate) csrf_cookie: String,
    pub(crate) csrf_token: String,
    pub(crate) _dir: tempfile::TempDir,
}

impl Harness {
    pub(crate) async fn new(store_and_dir: (tempfile::TempDir, Store, i64)) -> (Self, i64) {
        Self::with_clocks(store_and_dir, Clocks::system()).await
    }

    pub(crate) async fn with_clocks(
        store_and_dir: (tempfile::TempDir, Store, i64),
        clocks: Clocks,
    ) -> (Self, i64) {
        Self::build(store_and_dir, clocks, None).await
    }

    /// Like [`Harness::with_clocks`] with session backups configured
    /// (M7.7-D).
    pub(crate) async fn with_clocks_and_backup(
        store_and_dir: (tempfile::TempDir, Store, i64),
        clocks: Clocks,
        backup: Option<crate::controller::BackupConfig>,
    ) -> (Self, i64) {
        Self::build(store_and_dir, clocks, backup).await
    }

    async fn build(
        store_and_dir: (tempfile::TempDir, Store, i64),
        clocks: Clocks,
        backup: Option<crate::controller::BackupConfig>,
    ) -> (Self, i64) {
        let (dir, store, eid) = store_and_dir;
        store.start_registration(eid).await.unwrap();
        let controller = SessionController::configured(store.clone(), clocks, backup, None);
        let app = app_with_controller(controller.clone());
        let (csrf_cookie, csrf_token) = get_csrf(&app).await;
        (
            Self {
                app,
                store,
                controller,
                csrf_cookie,
                csrf_token,
                _dir: dir,
            },
            eid,
        )
    }

    /// Stops the process and starts it again on the same data directory: a new
    /// store, a new controller and a new router. Device credentials survive
    /// (they are in `main.db`); voter sessions and the start-up gate do not.
    pub(crate) async fn restart(self, clocks: Clocks) -> Self {
        let Self {
            app,
            store,
            controller,
            _dir,
            ..
        } = self;
        drop((app, store, controller));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let store = Store::open(_dir.path()).await.unwrap();
        let controller = SessionController::new(store.clone(), clocks);
        let app = app_with_controller(controller.clone());
        let (csrf_cookie, csrf_token) = get_csrf(&app).await;
        Self {
            app,
            store,
            controller,
            csrf_cookie,
            csrf_token,
            _dir,
        }
    }

    pub(crate) async fn post_form(
        &self,
        uri: &str,
        cookies: &str,
        body: String,
    ) -> axum::response::Response {
        self.app
            .clone()
            .oneshot(
                Request::post(uri)
                    .header(header::COOKIE, cookies)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    /// Enrols a voter with unchanged details and returns the device cookie.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn enroll(
        &self,
        license: &str,
        birth: &str,
        first: &str,
        last: &str,
        sex: &str,
        section: &str,
        pin: &str,
    ) -> String {
        let matched = self
            .post_form(
                "/enroll",
                &self.csrf_cookie,
                format!(
                    "csrf={}&license_number={license}&birth_date={birth}",
                    self.csrf_token
                ),
            )
            .await;
        let enroll_cookie = cookie_pair(&matched, "evote_enroll").unwrap();
        let cookies = format!("{}; {enroll_cookie}", self.csrf_cookie);
        let confirm = self
            .post_form(
                "/enroll/confirm",
                &cookies,
                format!(
                    "csrf={}&first_name={first}&middle_name=&last_name={last}&license_number={license}&birth_date={birth}&sex={sex}&district=North&section={section}",
                    self.csrf_token
                ),
            )
            .await;
        assert_eq!(confirm.status(), StatusCode::SEE_OTHER);
        let done = self
            .post_form(
                "/enroll/pin",
                &cookies,
                format!("csrf={}&pin={pin}&pin_confirm={pin}", self.csrf_token),
            )
            .await;
        assert_eq!(done.status(), StatusCode::SEE_OTHER);
        cookie_pair(&done, "evote_device").unwrap()
    }

    pub(crate) async fn enroll_ana(&self) -> String {
        self.enroll(
            "LIC-100",
            "1990-04-27",
            "Ana",
            "Reyes",
            "F",
            "Alpha",
            "4829",
        )
        .await
    }

    pub(crate) async fn enroll_ben(&self) -> String {
        self.enroll("LIC-200", "1988-05-12", "Ben", "Cruz", "M", "Beta", "7351")
            .await
    }

    /// Unlocks and returns the voter session cookie.
    pub(crate) async fn unlock(&self, device: &str, pin: &str) -> String {
        let res = self
            .post_form(
                "/vote/unlock",
                &format!("{}; {device}", self.csrf_cookie),
                format!("csrf={}&pin={pin}", self.csrf_token),
            )
            .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        cookie_pair(&res, "evote_voter").unwrap()
    }

    pub(crate) fn cookies(&self, device: &str, voter: &str) -> String {
        format!("{}; {device}; {voter}", self.csrf_cookie)
    }

    pub(crate) async fn submit(
        &self,
        device: &str,
        voter: &str,
        code: &str,
        sealed: &str,
    ) -> axum::response::Response {
        self.post_form(
            "/vote/submit",
            &self.cookies(device, voter),
            format!(
                "csrf={}&inclusion_code={code}&sealed_payload={sealed}",
                self.csrf_token
            ),
        )
        .await
    }

    pub(crate) fn spool_segment(&self, session: i64) -> std::path::PathBuf {
        self._dir
            .path()
            .join(format!("spool/session-{session}/0.seg"))
    }
}

#[tokio::test]
async fn an_eligible_voter_gets_a_receipt_and_is_locked_out_of_the_page() {
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    let device = h.enroll_ana().await;
    let position = open_with_position(&h.store, eid).await;
    let session = start_running(&h.controller, position).await;
    let voter = h.unlock(&device, "4829").await;

    let res = h.submit(&device, &voter, CODE, &sealed_hex("cd")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    // The voter session is destroyed in the same response; the device stays.
    let cleared: Vec<_> = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter(|v| v.starts_with("evote_voter=") && v.contains("Max-Age=0"))
        .collect();
    assert_eq!(cleared.len(), 1);
    let body = body_string(res).await;
    let code = hex::encode([
        0x01_u8, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab,
        0xcd, 0xef,
    ]);
    let receipt: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(receipt["inclusion_code"], code);
    let stamp = receipt["receipt_stamp"].as_str().unwrap();
    assert_eq!(stamp.len(), 64);
    assert!(stamp.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(receipt["qr_svg"].as_str().unwrap().contains("<svg"));

    // Participation and the spool are both durable; ballots.db waits for M6.6.
    assert_eq!(h.store.participation_count(session).await.unwrap(), 1);
    assert_eq!(h.store.ballot_count(session).await.unwrap(), 0);
    let bytes = std::fs::read(h.spool_segment(session)).unwrap();
    assert_eq!(bytes.len(), RECORD_LEN);
    let record = &decode(&bytes).records[0];
    assert_eq!(record.position_session_id, session);
    assert_eq!(
        record.inclusion_hash,
        election_core::ballot::inclusion_hash(&[
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab,
            0xcd, 0xef
        ])
    );
    // Nothing that names the voter is in the spool.
    let text = String::from_utf8_lossy(&bytes);
    for forbidden in ["LIC-100", "Ana", "Reyes", "1990-04-27"] {
        assert!(!text.contains(forbidden), "{forbidden}");
    }

    // The old voter session no longer reaches /vote.
    let after = h
        .app
        .clone()
        .oneshot(
            Request::get("/vote")
                .header(header::COOKIE, h.cookies(&device, &voter))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        after.headers().get(header::LOCATION).unwrap(),
        "/vote/unlock"
    );

    // A retry with the same inclusion code returns the same stamp and does
    // not add a second spool record.
    let voter_again = h.unlock(&device, "4829").await;
    let retry = h
        .submit(&device, &voter_again, CODE, &sealed_hex("ee"))
        .await;
    assert_eq!(retry.status(), StatusCode::OK);
    let retry: serde_json::Value = serde_json::from_str(&body_string(retry).await).unwrap();
    assert_eq!(retry["inclusion_code"], code);
    assert_eq!(retry["receipt_stamp"], stamp);
    assert_eq!(retry["qr_svg"], receipt["qr_svg"]);
    assert_eq!(
        std::fs::metadata(h.spool_segment(session)).unwrap().len(),
        RECORD_LEN as u64
    );

    // A different code from the same voter is "already voted" and nothing
    // more is spooled.
    let voter_again = h.unlock(&device, "4829").await;
    let again = h
        .submit(
            &device,
            &voter_again,
            "ffffffffffffffffffffffffffffffff",
            &sealed_hex("ee"),
        )
        .await;
    assert_eq!(again.status(), StatusCode::CONFLICT);
    assert_eq!(
        std::fs::metadata(h.spool_segment(session)).unwrap().len(),
        RECORD_LEN as u64
    );
    assert_eq!(h.store.participation_count(session).await.unwrap(), 1);
}

#[tokio::test]
async fn concurrent_same_code_submits_create_one_receipt_and_one_record() {
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    let device = h.enroll_ana().await;
    let position = open_with_position(&h.store, eid).await;
    let session = start_running(&h.controller, position).await;
    let voter = h.unlock(&device, "4829").await;
    let sealed = sealed_hex("cd");

    let (first, second) = tokio::join!(
        h.submit(&device, &voter, CODE, &sealed),
        h.submit(&device, &voter, CODE, &sealed),
    );
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(second.status(), StatusCode::OK);
    let first_body = body_string(first).await;
    let second_body = body_string(second).await;
    assert_eq!(first_body, second_body);
    assert_eq!(h.store.participation_count(session).await.unwrap(), 1);
    assert_eq!(h.store.ballot_count(session).await.unwrap(), 0);
    assert_eq!(
        std::fs::metadata(h.spool_segment(session)).unwrap().len(),
        RECORD_LEN as u64
    );
}

#[tokio::test]
async fn refused_submits_write_nothing() {
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    let ana = h.enroll_ana().await;
    let position = open_with_position(&h.store, eid).await;
    let national = start_running(&h.controller, position).await;
    let ana_voter = h.unlock(&ana, "4829").await;

    // Malformed: short code, wrong sealed length, non-hex.
    for (code, sealed) in [
        ("abcd", sealed_hex("cd")),
        (CODE, "cd".repeat(100)),
        (CODE, "zz".repeat(304)),
    ] {
        let res = h.submit(&ana, &ana_voter, code, &sealed).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }
    // Over 1 KiB.
    let huge = h.submit(&ana, &ana_voter, CODE, &"cd".repeat(2000)).await;
    assert_eq!(huge.status(), StatusCode::PAYLOAD_TOO_LARGE);
    // No CSRF token.
    let no_csrf = h
        .post_form(
            "/vote/submit",
            &h.cookies(&ana, &ana_voter),
            format!("inclusion_code={CODE}&sealed_payload={}", sealed_hex("cd")),
        )
        .await;
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
    assert_eq!(h.store.participation_count(national).await.unwrap(), 0);
    assert!(!h._dir.path().join("spool").exists());

    // A revoked device is sent back to enrol, and nothing is written.
    let enrollments = h.store.list_enrollments(eid).await.unwrap();
    for row in &enrollments.rows {
        h.store.revoke_device(row.device_id, "lost").await.unwrap();
    }
    let revoked = h.submit(&ana, &ana_voter, CODE, &sealed_hex("cd")).await;
    assert_eq!(revoked.status(), StatusCode::SEE_OTHER);
    assert_eq!(revoked.headers().get(header::LOCATION).unwrap(), "/enroll");
    assert_eq!(h.store.participation_count(national).await.unwrap(), 0);
    assert!(!h._dir.path().join("spool").exists());
}

#[tokio::test]
async fn a_locked_device_cannot_submit_an_existing_voter_session() {
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    let device = h.enroll_ana().await;
    let position = open_with_position(&h.store, eid).await;
    let session = start_running(&h.controller, position).await;
    let voter = h.unlock(&device, "4829").await;

    for _ in 0..5 {
        let _ = h
            .post_form(
                "/vote/unlock",
                &format!("{}; {device}", h.csrf_cookie),
                format!("csrf={}&pin=0000", h.csrf_token),
            )
            .await;
    }
    let res = h.submit(&device, &voter, CODE, &sealed_hex("cd")).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers().get(header::LOCATION).unwrap(), "/vote/unlock");
    assert_eq!(h.store.participation_count(session).await.unwrap(), 0);
    assert!(!h._dir.path().join("spool").exists());
}

#[tokio::test]
async fn a_voided_session_ends_the_unlock_and_nothing_is_written() {
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    let device = h.enroll_ana().await;
    let position = open_with_position(&h.store, eid).await;
    let session = start_running(&h.controller, position).await;
    let voter = h.unlock(&device, "4829").await;

    h.controller.void(position, "rehearsal").await.unwrap();
    let res = h.submit(&device, &voter, CODE, &sealed_hex("cd")).await;
    // The device is still good; only the unlock is gone.
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers().get(header::LOCATION).unwrap(), "/vote/unlock");
    assert_eq!(h.store.participation_count(session).await.unwrap(), 0);
    assert!(!h._dir.path().join("spool").exists());
}

#[tokio::test]
async fn a_closed_session_refuses_submit_without_writing() {
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    let device = h.enroll_ana().await;
    let position = open_with_position(&h.store, eid).await;
    let session = start_running(&h.controller, position).await;
    let voter = h.unlock(&device, "4829").await;

    h.controller.close_now(session).await.unwrap();
    let res = h.submit(&device, &voter, CODE, &sealed_hex("cd")).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers().get(header::LOCATION).unwrap(), "/vote/unlock");
    assert_eq!(h.store.participation_count(session).await.unwrap(), 0);
    assert!(!h._dir.path().join("spool").exists());
}

#[tokio::test]
async fn closing_the_session_moves_the_spooled_ballots_into_ballots_db() {
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    let device = h.enroll_ana().await;
    let position = open_with_position(&h.store, eid).await;
    let session = start_running(&h.controller, position).await;
    let voter = h.unlock(&device, "4829").await;
    let res = h.submit(&device, &voter, CODE, &sealed_hex("cd")).await;
    assert_eq!(res.status(), StatusCode::OK);
    // One waiting ballot is below the batch threshold of 20.
    assert_eq!(h.store.ballot_count(session).await.unwrap(), 0);

    // The permit is released, so the close needs no grace: the session closes
    // and the final batch follows.
    h.controller.close_now(session).await.unwrap();
    h.controller.tick().await.unwrap();

    assert_eq!(h.store.ballot_count(session).await.unwrap(), 1);
    assert_eq!(h.store.participation_count(session).await.unwrap(), 1);
    assert!(!h.spool_segment(session).exists());
    let committed = h
        .store
        .recent_audit(5)
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.action == "session_ballots_committed")
        .unwrap();
    assert_eq!(
        committed.detail,
        format!("session_id={session}; participation=1; ballots=1; unreceipted=0")
    );
}

#[tokio::test]
async fn a_suspended_session_refuses_submit_without_writing() {
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    let device = h.enroll_ana().await;
    let position = open_with_position(&h.store, eid).await;
    let session = start_running(&h.controller, position).await;
    let voter = h.unlock(&device, "4829").await;

    // Recovery suspends the running session and rebuilds the public state as
    // paused, as it does before the listener starts after a process restart.
    h.controller.recover().await.unwrap();
    let res = h.submit(&device, &voter, CODE, &sealed_hex("cd")).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers().get(header::LOCATION).unwrap(), "/vote/unlock");
    assert_eq!(h.store.participation_count(session).await.unwrap(), 0);
    assert!(!h._dir.path().join("spool").exists());
}

#[tokio::test]
async fn an_out_of_scope_voter_is_refused_and_nothing_is_written() {
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    // Ben sits in section Beta; the running position is section Alpha only.
    let ben = h.enroll_ben().await;
    let _ = open_with_position(&h.store, eid).await;
    let alpha = alpha_position(&h.store, eid).await;
    let session = start_running(&h.controller, alpha).await;
    let voter = h.unlock(&ben, "7351").await;

    let res = h.submit(&ben, &voter, CODE, &sealed_hex("cd")).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(h.store.participation_count(session).await.unwrap(), 0);
    assert!(!h._dir.path().join("spool").exists());
}

#[tokio::test]
async fn a_failed_fdatasync_answers_503_with_retry_after_and_no_receipt() {
    let spool = FlakySpool::default();
    spool.fail.store(true, Ordering::SeqCst);
    let (h, eid) = Harness::new(seed_store_with_spool(Some(Box::new(spool.clone()))).await).await;
    let device = h.enroll_ana().await;
    let position = open_with_position(&h.store, eid).await;
    let session = start_running(&h.controller, position).await;
    let voter = h.unlock(&device, "4829").await;

    let res = h.submit(&device, &voter, CODE, &sealed_hex("cd")).await;
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let wait: u32 = res
        .headers()
        .get(header::RETRY_AFTER)
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=3).contains(&wait));
    assert!(!body_string(res).await.contains("receipt_stamp"));
    assert_eq!(h.store.participation_count(session).await.unwrap(), 0);

    // The voter session survives a failed submit, so the browser can retry
    // with the same code once the disk works.
    spool.fail.store(false, Ordering::SeqCst);
    let retry = h.submit(&device, &voter, CODE, &sealed_hex("cd")).await;
    assert_eq!(retry.status(), StatusCode::OK);
    assert_eq!(h.store.participation_count(session).await.unwrap(), 1);
}

#[tokio::test]
async fn a_submit_admitted_before_zero_finishes_in_the_grace_and_a_later_one_is_refused() {
    let (dir, store, eid) = seed_store_with_voter().await;
    store.start_registration(eid).await.unwrap();
    let position = open_with_position(&store, eid).await;
    let (clocks, manual) = Clocks::manual();
    let controller = SessionController::new(store.clone(), clocks);
    let session = start_running(&controller, position).await;
    let voters: Vec<(i64,)> = voter_ids(&store).await;
    let (ana, ben) = (voters[0].0, voters[1].0);

    manual.advance_ms(3_600_000 - 1);
    let early = controller.admit_submit().unwrap();
    let late = controller.admit_submit().unwrap();
    manual.advance_ms(1);
    // Past zero no new submit is admitted, but the two permits stand.
    assert!(controller.admit_submit().is_none());

    let finished = store
        .submit_ballot(item(ana, session, 1, early))
        .await
        .unwrap();
    assert!(matches!(finished, SubmitOutcome::Receipt { .. }));

    // The grace (10 s) ends: the second permit may no longer start a commit.
    manual.advance_ms(election_core::session::COMMIT_GRACE_MS);
    let refused = store
        .submit_ballot(item(ben, session, 2, late))
        .await
        .unwrap();
    assert_eq!(refused, SubmitOutcome::Closed);
    assert_eq!(store.participation_count(session).await.unwrap(), 1);
    let bytes = std::fs::read(dir.path().join(format!("spool/session-{session}/0.seg"))).unwrap();
    assert_eq!(bytes.len(), RECORD_LEN);
}

fn item(voter: i64, session: i64, seed: u8, permit: crate::controller::SubmitPermit) -> SubmitItem {
    SubmitItem {
        voter_id: voter,
        position_session_id: session,
        inclusion_hash: [seed; 32],
        sealed_payload: [seed; election_core::ballot::SEALED_LEN],
        may_commit: Box::new(move || permit.may_commit()),
    }
}

/// The voter ids in roll order, read through the public roll listing.
async fn voter_ids(store: &Store) -> Vec<(i64,)> {
    let eid = store.voter_election().await.unwrap().unwrap().id;
    let mut ids = Vec::new();
    for license in ["LIC-100", "LIC-200"] {
        let voter = store
            .eligible_roll_voters_for_position(store.positions(eid).await.unwrap()[0].id)
            .await
            .unwrap()
            .into_iter()
            .find(|v| v.license_number == license)
            .unwrap();
        ids.push((voter.id,));
    }
    ids
}
