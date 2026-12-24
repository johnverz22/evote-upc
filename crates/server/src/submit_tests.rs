//! The test harness the route tests share: a store with one election in
//! registration, driven through the JSON API the way the React app drives it.
//!
//! The submit-path coverage itself lives in `api/tests.rs`; this file keeps
//! the harness and the spool double the other test modules use.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::http::StatusCode;
use serde_json::json;
use store::Store;

use crate::api::tests::{get, post};
use crate::app_with_controller;
use crate::clock::Clocks;
use crate::controller::SessionController;
use crate::voter_web::tests::cookie_pair;

/// A spool that keeps nothing and fails on demand.
#[derive(Clone, Default)]
pub(crate) struct FlakySpool {
    pub(crate) fail: Arc<AtomicBool>,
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
        Self::build(store_and_dir, clocks).await
    }

    async fn build(store_and_dir: (tempfile::TempDir, Store, i64), clocks: Clocks) -> (Self, i64) {
        let (dir, store, eid) = store_and_dir;
        store.start_registration(eid).await.unwrap();
        let controller = SessionController::new(store.clone(), clocks);
        let app = app_with_controller(controller.clone());
        (
            Self {
                app,
                store,
                controller,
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
        } = self;
        drop((app, store, controller));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let store = Store::open(_dir.path()).await.unwrap();
        let controller = SessionController::new(store.clone(), clocks);
        let app = app_with_controller(controller.clone());
        Self {
            app,
            store,
            controller,
            _dir,
        }
    }

    /// Enrols a voter with unchanged details through the API and returns the
    /// device cookie.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn enroll(
        &self,
        license: &str,
        birth: &str,
        _first: &str,
        _last: &str,
        _sex: &str,
        _section: &str,
        pin: &str,
    ) -> String {
        let matched = post(
            &self.app,
            "/api/voter/enroll/match",
            "",
            json!({ "license_number": license, "birth_date": birth }),
        )
        .await;
        assert_eq!(matched.status(), StatusCode::OK);
        let ticket = cookie_pair(&matched, "evote_enroll").unwrap();
        let record = get(&self.app, "/api/voter/enroll/confirm", &ticket).await;
        assert_eq!(record.status(), StatusCode::OK);
        let confirmed = post(
            &self.app,
            "/api/voter/enroll/confirm",
            &ticket,
            json!({ "confirm": "ok" }),
        )
        .await;
        assert_eq!(confirmed.status(), StatusCode::OK);
        let done = post(
            &self.app,
            "/api/voter/enroll/pin",
            &ticket,
            json!({ "pin": pin, "pin_confirm": pin }),
        )
        .await;
        assert_eq!(done.status(), StatusCode::OK);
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

    /// Unlocks and returns the device and voter cookies together.
    pub(crate) async fn unlock(&self, device: &str, pin: &str) -> String {
        let res = post(
            &self.app,
            "/api/voter/unlock",
            device,
            json!({ "pin": pin }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let voter = cookie_pair(&res, "evote_voter").unwrap();
        format!("{device}; {voter}")
    }

    /// Submits one sealed ballot; `voter` is the unlock's cookie pair.
    pub(crate) async fn submit(
        &self,
        _device: &str,
        voter: &str,
        code: &str,
        sealed: &str,
    ) -> axum::response::Response {
        post(
            &self.app,
            "/api/voter/submit",
            voter,
            json!({ "inclusion_code": code, "sealed_payload": sealed }),
        )
        .await
    }
}
