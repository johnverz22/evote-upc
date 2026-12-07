//! Backup trigger and gate tests (`docs/implementation-tasks.md` M7.7-D):
//! a close, a publish and a vacancy each write one encrypted backup whose
//! manifest names the right session and audit head; a failed backup writes
//! `backup_failed` and closes the start-up gate until a success or the
//! typed override.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use election_core::ballot::Choice;
use tower::ServiceExt;

use crate::backup::Manifest;
use crate::test_fixtures::{VotedSession, closed_voted_session_backed};

/// The backup files in `dir`, sorted by name.
fn backup_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "age"))
        .collect();
    files.sort();
    files
}

/// Decrypts a backup file and returns its manifest plus the tar members.
fn open_backup(
    path: &Path,
    identity: &age::x25519::Identity,
) -> (Manifest, BTreeMap<String, Vec<u8>>) {
    let encrypted = std::fs::read(path).unwrap();
    let decryptor = age::Decryptor::new(&encrypted[..]).unwrap();
    let mut reader = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .unwrap();
    let mut packed = Vec::new();
    reader.read_to_end(&mut packed).unwrap();
    let mut members = BTreeMap::new();
    let mut archive = tar::Archive::new(&packed[..]);
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        members.insert(entry.path().unwrap().to_string_lossy().into_owned(), bytes);
    }
    (
        Manifest::from_json(&members["manifest.json"]).unwrap(),
        members,
    )
}

/// The audit entries whose action is `action`, in id order.
async fn audit_with(voted: &VotedSession, action: &str) -> Vec<election_core::audit::AuditRecord> {
    voted
        .store
        .audit_entries()
        .await
        .unwrap()
        .into_iter()
        .filter(|entry| entry.action == action)
        .collect()
}

/// Tallies through the loopback route with the fixture passphrase.
async fn tally(voted: &VotedSession) {
    let (cookies, csrf) = voted.operator_login().await;
    let response = voted
        .app
        .clone()
        .oneshot(
            Request::post(format!(
                "/operator/elections/{}/sessions/{}/tally",
                voted.election, voted.session_id
            ))
            .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                50_000,
            ))))
            .header(header::COOKIE, &cookies)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "csrf={csrf}&passphrase=test-invented-passphrase"
            )))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

/// The publish POST as the operator, with a typed reason.
async fn publish_post(voted: &VotedSession) {
    let (cookies, token) = voted.operator_login().await;
    let response = voted
        .post_form(
            &format!(
                "/operator/elections/{}/sessions/{}/publish",
                voted.election, voted.session_id
            ),
            &cookies,
            format!("csrf={token}&reason=counts%20match"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

/// The vacate POST as the operator, with a typed reason.
async fn vacate_post(voted: &VotedSession) {
    let (cookies, token) = voted.operator_login().await;
    let response = voted
        .post_form(
            &format!(
                "/operator/elections/{}/positions/{}/vacate",
                voted.election, voted.position_id
            ),
            &cookies,
            format!("csrf={token}&reason=winner%20withdrew&allow_previous_holder=on"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

/// Asserts the newest backup — the file named by the newest
/// `backup_written` entry — has a manifest naming `session_id` and the
/// audit head that stood right before that entry.
async fn check_latest_backup(voted: &VotedSession, dir: &Path, count: usize) {
    let files = backup_files(dir);
    assert_eq!(files.len(), count, "expected {count} backup files");
    let identity = voted.backup_identity.as_ref().unwrap();
    // The audit entry names its file; that is the newest backup.
    let written = audit_with(voted, "backup_written").await;
    assert_eq!(written.len(), count);
    let last_written = written.last().unwrap();
    let name = last_written
        .detail
        .split("; file=")
        .nth(1)
        .expect("backup_written names its file");
    let (manifest, members) = open_backup(&dir.join(name), identity);
    assert_eq!(manifest.election_id, voted.election);
    assert_eq!(manifest.session_id, voted.session_id);
    assert_eq!(manifest.binary_sha256, "b1".repeat(32));
    assert_eq!(
        manifest.main_sha256,
        election_core::audit::sha256_hex(&members["main.db"])
    );
    assert_eq!(
        manifest.ballots_sha256,
        election_core::audit::sha256_hex(&members["ballots.db"])
    );
    // The manifest head is the entry right before the newest
    // `backup_written` entry, and `audit_entries` counts up to it.
    let entries = voted.store.audit_entries().await.unwrap();
    let position = entries
        .iter()
        .position(|entry| entry.id == last_written.id)
        .unwrap();
    assert_eq!(manifest.audit_head_hash, entries[position - 1].hash);
    assert_eq!(manifest.audit_entries as usize, position);
    // The file name carries the session and the head's first 12 characters.
    assert_eq!(
        name,
        format!(
            "evote-{}-s{}-{}.tar.age",
            voted.election,
            voted.session_id,
            &manifest.audit_head_hash[..12]
        )
    );
    assert!(
        last_written
            .detail
            .contains(&format!("session={}", voted.session_id))
    );
}

#[tokio::test]
async fn a_close_writes_one_backup_and_audits_it() {
    let backup_dir = tempfile::tempdir().unwrap();
    let voted =
        closed_voted_session_backed(&[Choice::Nominee(1), Choice::Nominee(2)], backup_dir.path())
            .await;
    check_latest_backup(&voted, backup_dir.path(), 1).await;
    // Exactly one entry, and it names the file, never content.
    let written = audit_with(&voted, "backup_written").await;
    assert_eq!(written.len(), 1);
    assert!(written[0].detail.contains("file=evote-"));
    assert!(audit_with(&voted, "backup_failed").await.is_empty());
}

#[tokio::test]
async fn a_publish_and_a_vacancy_each_write_one_more_backup() {
    let backup_dir = tempfile::tempdir().unwrap();
    let voted = closed_voted_session_backed(
        &[Choice::Nominee(1), Choice::Nominee(1), Choice::Nominee(2)],
        backup_dir.path(),
    )
    .await;
    check_latest_backup(&voted, backup_dir.path(), 1).await;

    tally(&voted).await;
    publish_post(&voted).await;
    check_latest_backup(&voted, backup_dir.path(), 2).await;

    vacate_post(&voted).await;
    check_latest_backup(&voted, backup_dir.path(), 3).await;
}

/// An open election with one ready two-nominee position.
async fn open_position(store: &store::Store) -> (i64, i64) {
    store.create_district("North").await.unwrap();
    store.create_section("North", "Alpha").await.unwrap();
    let department = store.create_department("Board").await.unwrap();
    let election = store
        .create_election("Backup Gate", "2026-12-06", store::ElectionScope::National)
        .await
        .unwrap();
    store.start_registration(election).await.unwrap();
    let position = store
        .create_position(
            election,
            store::PositionInput {
                department_id: department,
                title: "Seat".into(),
                scope: store::ElectionScope::National,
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
    for name in ["One", "Two"] {
        store
            .add_outside_nominee(position, name, None, "invited")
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
    store.open_election(election, "start").await.unwrap();
    (election, position)
}

#[tokio::test]
async fn a_failed_backup_blocks_the_next_start_until_a_success_clears_it() {
    let data = tempfile::tempdir().unwrap();
    let store = store::Store::open(data.path()).await.unwrap();
    let (election, position) = open_position(&store).await;
    let identity = age::x25519::Identity::generate();
    store
        .import_backup_recipient(election, &identity.to_public().to_string())
        .await
        .unwrap();
    let media = tempfile::tempdir().unwrap();
    let dir = media.path().join("backups");
    std::fs::create_dir(&dir).unwrap();
    let (clocks, _manual) = crate::clock::Clocks::manual();
    let controller = crate::controller::SessionController::configured(
        store.clone(),
        clocks,
        Some(crate::controller::BackupConfig {
            dir: dir.clone(),
            binary_hash: "00".repeat(32),
        }),
        None,
    );
    controller.confirm_clock("admin").await.unwrap();
    // A writable directory counts as present: no override was needed.
    assert_eq!(controller.startup_status().await.unwrap().blocker(), None);

    let started = controller
        .start(position, election_core::session::Stage::One, 60)
        .await
        .unwrap();
    let session_id = started.session_id;
    controller.close_now(session_id).await.unwrap();
    controller.tick().await.unwrap();
    // The close wrote one backup and one `backup_written` entry.
    assert_eq!(backup_files(&dir).len(), 1);
    let written = store
        .audit_entries()
        .await
        .unwrap()
        .into_iter()
        .filter(|entry| entry.action == "backup_written")
        .count();
    assert_eq!(written, 1);

    // Sabotage: the directory becomes a plain file, so the next backup fails.
    let moved = media.path().join("moved");
    std::fs::rename(&dir, &moved).unwrap();
    std::fs::write(&dir, b"x").unwrap();
    controller.backup_now(session_id).await;
    let failed = store
        .audit_entries()
        .await
        .unwrap()
        .into_iter()
        .filter(|entry| entry.action == "backup_failed")
        .collect::<Vec<_>>();
    assert_eq!(failed.len(), 1);
    assert!(failed[0].detail.contains("reason=io"));
    let status = controller.startup_status().await.unwrap();
    assert!(!status.backup_present);
    assert_eq!(
        status.blocker(),
        Some(crate::startup::GateRefusal::BackupMissing)
    );

    // The directory is writable again, but the failure flag still stands:
    // the gate stays closed until a backup actually succeeds.
    std::fs::remove_file(&dir).unwrap();
    std::fs::rename(&moved, &dir).unwrap();
    let status = controller.startup_status().await.unwrap();
    assert!(!status.backup_present);
    assert_eq!(
        status.blocker(),
        Some(crate::startup::GateRefusal::BackupMissing)
    );
    controller.backup_now(session_id).await;
    let status = controller.startup_status().await.unwrap();
    assert!(status.backup_present);
    assert_eq!(status.blocker(), None);
    assert_eq!(backup_files(&dir).len(), 2);

    // The typed override remains available at any time.
    controller
        .override_backup("admin", "rehearsal")
        .await
        .unwrap();
}
