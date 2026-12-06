//! Secrecy tests for the voting path (M6.8, M6 decision 16).
//!
//! [`assert_no_voter_ballot_link`] is the shared helper: it scans every file
//! under the data directory (the spool, both databases and their `-wal` and
//! `-shm` files), the audit log text and the captured log output for anything
//! that would pair a voter with a ballot. Tests insert invented voters only.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use crypto_box::{PublicKey, aead::OsRng};
use election_core::ballot::{self, Choice, PADDING_LEN};
use election_core::session::Stage;
use sqlx::ConnectOptions;
use sqlx::Connection;
use sqlx::sqlite::SqliteConnectOptions;
use tracing_subscriber::fmt::MakeWriter;

use crate::clock::Clocks;
use crate::submit_tests::Harness;
use crate::voter_web::tests::{
    alpha_position, body_string, open_with_position, seed_store_with_voter, start_running,
};

/// What a scan looks for. Everything here is invented by the test.
#[derive(Default)]
pub(crate) struct Invented {
    /// Voter identifiers: license numbers, surnames, birth dates. At least five
    /// bytes each, so a chance match inside binary data is negligible.
    pub(crate) voter_tokens: Vec<String>,
    /// Inclusion codes as the browser made them (16 bytes).
    pub(crate) codes: Vec<[u8; 16]>,
    /// Plaintext ballots before sealing.
    pub(crate) plaintexts: Vec<Vec<u8>>,
    /// Sealed payloads as they were submitted.
    pub(crate) sealed: Vec<Vec<u8>>,
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Which databases a file belongs to, by name. A file that is neither is
/// checked against both sides.
fn holds_ballots(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    path.components().any(|part| part.as_os_str() == "spool") || name.starts_with("ballots.db")
}

fn holds_voters(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name.starts_with("main.db")
}

/// Asserts that nothing under `data_dir`, in `audit` or in `logs` links a voter
/// to a ballot (M6 decision 16).
///
/// * Files that hold ballots (the spool, `ballots.db` with its WAL and shared
///   memory) must not contain a voter token, an inclusion code, or a plaintext
///   choice.
/// * Files that hold voters (`main.db` with its WAL and shared memory) must not
///   contain an inclusion code or hash, a sealed payload or a plaintext choice.
/// * The audit text and the logs must contain none of those at all.
pub(crate) fn assert_no_voter_ballot_link(
    data_dir: &Path,
    audit: &str,
    logs: &str,
    invented: &Invented,
) {
    let code_hex: Vec<String> = invented.codes.iter().map(hex::encode).collect();
    let hashes: Vec<[u8; 32]> = invented.codes.iter().map(ballot::inclusion_hash).collect();
    let hash_hex: Vec<String> = hashes.iter().map(hex::encode).collect();

    for path in files_under(data_dir) {
        let bytes = std::fs::read(&path).unwrap();
        let label = path.display().to_string();
        let ballot_side = holds_ballots(&path);
        let voter_side = holds_voters(&path);
        let both = !ballot_side && !voter_side;

        // Nothing ever stores a code or a plaintext, on either side.
        let mut never: Vec<(&str, Vec<u8>)> = Vec::new();
        for code in &invented.codes {
            never.push(("inclusion code", code.to_vec()));
        }
        for code in &code_hex {
            never.push(("inclusion code hex", code.clone().into_bytes()));
        }
        for plaintext in &invented.plaintexts {
            never.push(("plaintext", plaintext.clone()));
        }
        for (what, needle) in &never {
            assert!(!contains(&bytes, needle), "{what} found in {label}");
        }
        if ballot_side || both {
            for token in &invented.voter_tokens {
                assert!(
                    !contains(&bytes, token.as_bytes()),
                    "voter token {token:?} found next to ballots in {label}"
                );
            }
        }
        if voter_side || both {
            let mut apart: Vec<(&str, Vec<u8>)> = Vec::new();
            for hash in &hashes {
                apart.push(("inclusion hash", hash.to_vec()));
            }
            for hash in &hash_hex {
                apart.push(("inclusion hash hex", hash.clone().into_bytes()));
            }
            for sealed in &invented.sealed {
                apart.push(("sealed payload", sealed.clone()));
            }
            for (what, needle) in &apart {
                assert!(
                    !contains(&bytes, needle),
                    "{what} found next to voters in {label}"
                );
            }
        }
    }

    for (name, text) in [("audit log", audit), ("captured logs", logs)] {
        for token in &invented.voter_tokens {
            assert!(!text.contains(token.as_str()), "{token:?} in the {name}");
        }
        for needle in code_hex.iter().chain(hash_hex.iter()) {
            assert!(
                !text.contains(needle.as_str()),
                "a code or hash in the {name}"
            );
        }
        for sealed in &invented.sealed {
            assert!(
                !text.contains(&hex::encode(sealed)),
                "a sealed payload in the {name}"
            );
        }
    }
}

/// Log output captured for one test.
#[derive(Clone, Default)]
pub(crate) struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl io::Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Routes every log line of this thread into the returned buffer until the
/// guard is dropped. `#[tokio::test]` runs on one thread, so the writer task
/// and the handlers are covered.
pub(crate) fn capture_logs() -> (tracing::subscriber::DefaultGuard, LogBuffer) {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .finish();
    (tracing::subscriber::set_default(subscriber), buffer)
}

/// One invented ballot: the plaintext, its sealed form and the code.
pub(crate) struct Cast {
    pub(crate) code: [u8; 16],
    pub(crate) plaintext: Vec<u8>,
    pub(crate) sealed: Vec<u8>,
}

/// Seals a plaintext for `session` to the election key the tests import
/// (`[7; 32]`), with an invented inclusion code.
pub(crate) fn cast(session: i64, choice: Choice, code_seed: u8) -> Cast {
    let padding = [code_seed ^ 0x3c; PADDING_LEN];
    let plaintext = ballot::encode(u64::try_from(session).unwrap(), choice, &padding).to_vec();
    let sealed = PublicKey::from([7_u8; 32])
        .seal(&mut OsRng, &plaintext)
        .expect("seals");
    assert_eq!(sealed.len(), ballot::SEALED_LEN);
    Cast {
        code: [code_seed; 16],
        plaintext,
        sealed,
    }
}

pub(crate) async fn audit_text(store: &store::Store) -> String {
    store
        .audit_entries()
        .await
        .unwrap()
        .into_iter()
        .map(|entry| format!("{} {} {}", entry.actor, entry.action, entry.detail))
        .collect::<Vec<_>>()
        .join("\n")
}

fn invented_voters() -> Vec<String> {
    [
        "LIC-100",
        "LIC-200",
        "Reyes",
        "Cruz",
        "1990-04-27",
        "1988-05-12",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[tokio::test]
async fn a_full_session_leaves_no_voter_to_ballot_link_anywhere() {
    let (_logs_guard, logs) = capture_logs();
    let (h, eid) = Harness::new(seed_store_with_voter().await).await;
    let ana = h.enroll_ana().await;
    let ben = h.enroll_ben().await;
    let position = open_with_position(&h.store, eid).await;
    let session = start_running(&h.controller, position).await;

    let ana_ballot = cast(session, Choice::Nominee(1), 0x11);
    let ben_ballot = cast(session, Choice::Abstain, 0x22);
    let invented = Invented {
        voter_tokens: invented_voters(),
        codes: vec![ana_ballot.code, ben_ballot.code],
        plaintexts: vec![ana_ballot.plaintext.clone(), ben_ballot.plaintext.clone()],
        sealed: vec![ana_ballot.sealed.clone(), ben_ballot.sealed.clone()],
    };

    for (device, pin, ballot) in [(&ana, "4829", &ana_ballot), (&ben, "7351", &ben_ballot)] {
        let voter = h.unlock(device, pin).await;
        let res = h
            .submit(
                device,
                &voter,
                &hex::encode(ballot.code),
                &hex::encode(&ballot.sealed),
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    // Mid-session: the spool holds both ballots, ballots.db none yet.
    assert_eq!(h.store.participation_count(session).await.unwrap(), 2);
    assert_eq!(h.store.ballot_count(session).await.unwrap(), 0);
    assert_no_voter_ballot_link(
        h._dir.path(),
        &audit_text(&h.store).await,
        &logs.text(),
        &invented,
    );

    // After the close: the final batch moved them and truncated both WALs.
    h.controller.close_now(session).await.unwrap();
    h.controller.tick().await.unwrap();
    assert_eq!(h.store.ballot_count(session).await.unwrap(), 2);
    assert_no_voter_ballot_link(
        h._dir.path(),
        &audit_text(&h.store).await,
        &logs.text(),
        &invented,
    );

    // The ballots table has no voter, no time and no sequence column, and the
    // participation table keeps its three.
    let mut conn = SqliteConnectOptions::new()
        .filename(h._dir.path().join("ballots.db"))
        .read_only(true)
        .connect()
        .await
        .unwrap();
    let columns: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM pragma_table_info('ballots') ORDER BY cid")
            .fetch_all(&mut conn)
            .await
            .unwrap();
    let names: Vec<&str> = columns.iter().map(|(n,)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "id",
            "position_session_id",
            "sealed_payload",
            "inclusion_hash"
        ]
    );
    conn.close().await.unwrap();
}

/// Every byte still in the spool directory, whole records or not.
fn spool_bytes(data_dir: &Path) -> u64 {
    let root = data_dir.join("spool");
    if !root.exists() {
        return 0;
    }
    files_under(&root)
        .iter()
        .map(|path| std::fs::metadata(path).unwrap().len())
        .sum()
}

async fn submit_cast(
    h: &Harness,
    device: &str,
    pin: &str,
    cast: &Cast,
) -> axum::response::Response {
    // A voter session ends with every receipt, so each submit unlocks first.
    let voter = h.unlock(device, pin).await;
    h.submit(
        device,
        &voter,
        &hex::encode(cast.code),
        &hex::encode(&cast.sealed),
    )
    .await
}

/// M6 checkpoint, end to end through the router with the manual clock: a
/// national and a section position, eligible and out-of-scope voters, repeated
/// submits, a restart, then close and drain. The counts reconcile, the spool is
/// empty and the secrecy scan is clean.
#[tokio::test]
async fn voting_checkpoint() {
    let (_logs_guard, logs) = capture_logs();
    let (clocks, _manual) = Clocks::manual();
    let (h, eid) = Harness::with_clocks(seed_store_with_voter().await, clocks).await;
    let ana = h.enroll_ana().await;
    let ben = h.enroll_ben().await;
    let national = open_with_position(&h.store, eid).await;
    let alpha = alpha_position(&h.store, eid).await;
    let first = start_running(&h.controller, national).await;

    // Session one is national: both voters are eligible.
    let ana_one = cast(first, Choice::Nominee(1), 0x11);
    let ben_one = cast(first, Choice::Abstain, 0x22);
    let ana_other = cast(first, Choice::Nominee(2), 0x33);
    let res = submit_cast(&h, &ana, "4829", &ana_one).await;
    assert_eq!(res.status(), StatusCode::OK);
    let ana_receipt = body_string(res).await;
    // The same code again gives the same receipt; a different code is refused.
    let again = submit_cast(&h, &ana, "4829", &ana_one).await;
    assert_eq!(again.status(), StatusCode::OK);
    assert_eq!(body_string(again).await, ana_receipt);
    let second = submit_cast(&h, &ana, "4829", &ana_other).await;
    assert_eq!(second.status(), StatusCode::CONFLICT);
    let res = submit_cast(&h, &ben, "7351", &ben_one).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(h.store.participation_count(first).await.unwrap(), 2);
    assert_eq!(h.store.ballot_count(first).await.unwrap(), 0);

    // The process dies and starts again. Recovery suspends the session and
    // replays the spool; the operator resumes it.
    let (clocks, _manual) = Clocks::manual();
    let h = h.restart(clocks).await;
    h.controller.confirm_clock("admin").await.unwrap();
    h.controller
        .override_backup("admin", "rehearsal")
        .await
        .unwrap();
    h.controller.recover().await.unwrap();
    assert_eq!(h.store.participation_count(first).await.unwrap(), 2);
    assert_eq!(h.store.ballot_count(first).await.unwrap(), 2);
    h.controller.resume(first, 3600, "restart").await.unwrap();

    // Voters unlock again. Ana's retry returns the receipt she already held.
    let retry = submit_cast(&h, &ana, "4829", &ana_one).await;
    assert_eq!(retry.status(), StatusCode::OK);
    assert_eq!(body_string(retry).await, ana_receipt);
    assert_eq!(h.store.participation_count(first).await.unwrap(), 2);
    assert_eq!(h.store.ballot_count(first).await.unwrap(), 2);

    // Close and drain: the final batch runs, nothing is left in the spool.
    h.controller.close_now(first).await.unwrap();
    h.controller.tick().await.unwrap();
    assert_eq!(h.store.participation_count(first).await.unwrap(), 2);
    assert_eq!(h.store.ballot_count(first).await.unwrap(), 2);
    assert_eq!(spool_bytes(h._dir.path()), 0);

    // M7.4 (top-3 review) has not landed yet. Void the closed national
    // position so it is no longer "unfinished", allowing the section session
    // to start (M5 decision 18). The ballot and participation rows are kept.
    h.controller.void(national, "done").await.unwrap();
    assert_eq!(h.store.participation_count(first).await.unwrap(), 2);
    assert_eq!(h.store.ballot_count(first).await.unwrap(), 2);

    // Session two is section Alpha: Ana is in scope, Ben is not.
    let second_session = h
        .controller
        .start(alpha, Stage::One, 3600)
        .await
        .unwrap()
        .session_id;
    let ana_two = cast(second_session, Choice::Nominee(3), 0x44);
    let ben_two = cast(second_session, Choice::Nominee(4), 0x55);
    let res = submit_cast(&h, &ana, "4829", &ana_two).await;
    assert_eq!(res.status(), StatusCode::OK);
    for _ in 0..2 {
        let refused = submit_cast(&h, &ben, "7351", &ben_two).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(
        h.store.participation_count(second_session).await.unwrap(),
        1
    );
    h.controller.close_now(second_session).await.unwrap();
    h.controller.tick().await.unwrap();

    // Counts reconcile for both sessions, with no unreceipted ballot.
    for (session, expected) in [(first, 2), (second_session, 1)] {
        assert_eq!(
            h.store.participation_count(session).await.unwrap(),
            expected
        );
        assert_eq!(h.store.ballot_count(session).await.unwrap(), expected);
    }
    assert_eq!(spool_bytes(h._dir.path()), 0);
    let audit = audit_text(&h.store).await;
    for (session, expected) in [(first, 2), (second_session, 1)] {
        assert!(
            audit.contains(&format!(
                "session_id={session}; participation={expected}; ballots={expected}; unreceipted=0"
            )),
            "no reconciled close entry for session {session}"
        );
    }
    assert!(h.store.verify_audit_chain().await.is_ok());

    // The secrecy scan is clean over the whole run.
    let casts = [&ana_one, &ben_one, &ana_other, &ana_two, &ben_two];
    let invented = Invented {
        voter_tokens: invented_voters(),
        codes: casts.iter().map(|c| c.code).collect(),
        plaintexts: casts.iter().map(|c| c.plaintext.clone()).collect(),
        sealed: casts.iter().map(|c| c.sealed.clone()).collect(),
    };
    assert_no_voter_ballot_link(h._dir.path(), &audit, &logs.text(), &invented);
}
