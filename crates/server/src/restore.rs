//! `server restore` (S10, `docs/implementation-tasks.md` M7.7-E,
//! decision 16): opens one encrypted backup into an empty data directory
//! and proves the result before reporting success.

use std::path::PathBuf;

use store::{SpoolState, Store, StoreError};

use crate::backup;
use crate::keys;

/// The parsed `server restore` command line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoreArgs {
    /// The `.tar.age` backup file.
    pub from: PathBuf,
    /// Directory holding `backup.key.age`.
    pub key_dir: PathBuf,
    /// Empty (or absent) directory to restore into.
    pub data_dir: PathBuf,
}

/// Parses `["restore", "--from", F, "--key-dir", D, "--data-dir", D]`.
///
/// # Errors
///
/// A fixed usage string on a missing flag, an unknown flag or a missing
/// value. The passphrase is never an argument.
pub fn parse_restore_args(argv: &[String]) -> Result<RestoreArgs, String> {
    const USAGE: &str =
        "usage: server restore --from <backup.tar.age> --key-dir <dir> --data-dir <dir>";
    let mut from = None;
    let mut key_dir = None;
    let mut data_dir = None;
    let mut args = argv.iter();
    if args.next().map(String::as_str) != Some("restore") {
        return Err(USAGE.to_owned());
    }
    while let Some(flag) = args.next() {
        let slot = match flag.as_str() {
            "--from" => &mut from,
            "--key-dir" => &mut key_dir,
            "--data-dir" => &mut data_dir,
            _ => return Err(USAGE.to_owned()),
        };
        let value = args.next().ok_or_else(|| USAGE.to_owned())?;
        *slot = Some(PathBuf::from(value));
    }
    match (from, key_dir, data_dir) {
        (Some(from), Some(key_dir), Some(data_dir)) => Ok(RestoreArgs {
            from,
            key_dir,
            data_dir,
        }),
        _ => Err(USAGE.to_owned()),
    }
}

/// Why a restore failed. Fixed words only: no passphrase, key or content.
#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    /// A required input is missing or the target is not empty.
    #[error("{0}")]
    Refused(&'static str),
    /// The backup file or its members were rejected.
    #[error("backup: {0}")]
    Backup(#[from] backup::OpenError),
    /// The key file could not be decrypted into an identity.
    #[error("key: {0}")]
    Key(#[from] keys::KeyLoadError),
    /// Filesystem failure.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The store could not be opened or queried.
    #[error("store: {0}")]
    Store(#[from] StoreError),
    /// The restored chain does not match the manifest or fails R1 to R3.
    #[error("verification failed: {0}")]
    Verify(&'static str),
}

/// Runs the restore with an already-obtained passphrase. The interactive
/// command prompts first and calls this; tests call it directly.
///
/// On any failure everything written into `data_dir` is removed again.
///
/// # Errors
///
/// [`RestoreError`] describing the first failed step.
pub async fn run_with_passphrase(args: &RestoreArgs, passphrase: &str) -> Result<(), RestoreError> {
    // The target must be empty or absent.
    if args.data_dir.exists() {
        let mut entries = std::fs::read_dir(&args.data_dir)?;
        if entries.next().is_some() {
            return Err(RestoreError::Refused("data directory is not empty"));
        }
    }
    let created_dir = !args.data_dir.exists();
    let result = restore_inner(args, passphrase).await;
    if result.is_err() {
        // Remove everything the attempt wrote; the directory itself only
        // when this run created it.
        let _ = std::fs::remove_dir_all(&args.data_dir);
        if !created_dir {
            let _ = std::fs::create_dir(&args.data_dir);
        }
    }
    result
}

async fn restore_inner(args: &RestoreArgs, passphrase: &str) -> Result<(), RestoreError> {
    // The identity comes from backup.key.age, decrypted with the passphrase.
    let key_bytes = std::fs::read(args.key_dir.join("backup.key.age"))
        .map_err(|_| RestoreError::Key(keys::KeyLoadError::FileUnreadable("backup.key.age")))?;
    let secret = keys::decrypt_with_passphrase(&key_bytes, passphrase)
        .map_err(|_| RestoreError::Key(keys::KeyLoadError::Decrypt))?;
    let identity: age::x25519::Identity = std::str::from_utf8(&secret)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .ok_or(RestoreError::Key(keys::KeyLoadError::BadLength))?;
    drop(secret);

    let (manifest, main, ballots) = backup::open_backup(&args.from, &identity)?;

    std::fs::create_dir_all(&args.data_dir)?;
    std::fs::write(args.data_dir.join(store::MAIN_DB), &main)?;
    std::fs::write(args.data_dir.join(store::BALLOTS_DB), &ballots)?;

    // open_checked re-proves integrity on both files and the audit chain.
    let (store, _report) = Store::open_checked(&args.data_dir).await?;
    let entries = store.audit_entries().await?;
    let head = entries
        .last()
        .map(|entry| entry.hash.as_str())
        .unwrap_or(election_core::audit::GENESIS_HASH);
    if entries.len() as u64 != manifest.audit_entries || head != manifest.audit_head_hash {
        return Err(RestoreError::Verify("audit head"));
    }

    // R1 to R3 on the latest closed session of the manifest's election.
    let positions = store.positions(manifest.election_id).await?;
    let mut latest = None;
    for position in positions {
        if let Some(session) = store.latest_closed_session(position.id).await? {
            latest = Some(latest.map_or(session, |best: i64| best.max(session)));
        }
    }
    if let Some(session_id) = latest {
        let report = store
            .reconciliation_report(session_id, SpoolState::EMPTY)
            .await?;
        if !report.result.integrity_ok() {
            return Err(RestoreError::Verify("reconciliation"));
        }
    }

    // One `restore` entry naming the head the backup attested to.
    store
        .append_audit(
            "operator",
            "restore",
            &format!("head={}", manifest.audit_head_hash),
        )
        .await?;
    tracing::info!(
        election = manifest.election_id,
        session = manifest.session_id,
        "backup restored"
    );
    Ok(())
}

/// The interactive command: prompts for the passphrase, never takes it as
/// an argument, and exits non-zero on failure.
///
/// # Errors
///
/// Argument, prompt or restore failure.
pub async fn command(argv: &[String]) -> anyhow::Result<()> {
    let args = parse_restore_args(argv).map_err(anyhow::Error::msg)?;
    let passphrase = rpassword::prompt_password("Backup passphrase: ")?;
    run_with_passphrase(&args, &passphrase)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use election_core::ballot::Choice;
    use election_core::reconcile::{R1, R2, R3};

    use super::*;
    use crate::test_fixtures::closed_voted_session_backed;

    const PASSPHRASE: &str = "invented-backup-passphrase-123";

    /// The `.tar.age` files in `dir`, sorted by name.
    fn backup_files(dir: &Path) -> Vec<PathBuf> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "age"))
            .collect();
        files.sort();
        files
    }

    /// A key directory whose `backup.key.age` opens `identity`.
    fn key_dir_for(dir: &Path, identity: &age::x25519::Identity) -> PathBuf {
        use age::secrecy::ExposeSecret;
        std::fs::create_dir_all(dir).unwrap();
        let secret = identity.to_string();
        let encrypted =
            keys::encrypt_with_passphrase(secret.expose_secret().as_bytes(), PASSPHRASE).unwrap();
        std::fs::write(dir.join("backup.key.age"), encrypted).unwrap();
        dir.to_path_buf()
    }

    fn args(from: &Path, key_dir: &Path, data_dir: &Path) -> RestoreArgs {
        RestoreArgs {
            from: from.to_path_buf(),
            key_dir: key_dir.to_path_buf(),
            data_dir: data_dir.to_path_buf(),
        }
    }

    #[test]
    fn parse_restore_args_accepts_the_three_flags() {
        let argv: Vec<String> = [
            "restore",
            "--from",
            "b.tar.age",
            "--key-dir",
            "keys",
            "--data-dir",
            "data",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let parsed = parse_restore_args(&argv).unwrap();
        assert_eq!(parsed.from, PathBuf::from("b.tar.age"));
        assert_eq!(parsed.key_dir, PathBuf::from("keys"));
        assert_eq!(parsed.data_dir, PathBuf::from("data"));
    }

    #[test]
    fn parse_restore_args_refuses_bad_lines() {
        let bad: Vec<Vec<String>> = [
            vec!["keygen".into()],
            vec!["restore".into()],
            vec!["restore".into(), "--from".into()],
            vec![
                "restore".into(),
                "--bogus".into(),
                "x".into(),
                "--from".into(),
                "f".into(),
                "--key-dir".into(),
                "k".into(),
                "--data-dir".into(),
                "d".into(),
            ],
            vec![
                "restore".into(),
                "--from".into(),
                "f".into(),
                "--key-dir".into(),
                "k".into(),
            ],
        ]
        .to_vec();
        for argv in bad {
            assert!(parse_restore_args(&argv).is_err(), "{argv:?}");
        }
    }

    #[tokio::test]
    async fn a_backup_restores_into_an_empty_directory_and_reverifies() {
        let backup_dir = tempfile::tempdir().unwrap();
        let voted = closed_voted_session_backed(
            &[Choice::Nominee(1), Choice::Nominee(2)],
            backup_dir.path(),
        )
        .await;
        let files = backup_files(backup_dir.path());
        assert_eq!(files.len(), 1);
        let identity = voted.backup_identity.as_ref().unwrap();
        let key_dir = tempfile::tempdir().unwrap();
        let key_dir = key_dir_for(key_dir.path(), identity);
        let data_dir = tempfile::tempdir().unwrap().path().join("restored");

        let live_participation = voted
            .store
            .participation_count(voted.session_id)
            .await
            .unwrap();
        let live_ballots = voted.store.ballot_count(voted.session_id).await.unwrap();

        run_with_passphrase(&args(&files[0], &key_dir, &data_dir), PASSPHRASE)
            .await
            .unwrap();

        let restored = Store::open_checked(&data_dir).await.unwrap().0;
        // Equal counts.
        assert_eq!(
            restored
                .participation_count(voted.session_id)
                .await
                .unwrap(),
            live_participation
        );
        assert_eq!(
            restored.ballot_count(voted.session_id).await.unwrap(),
            live_ballots
        );
        // The audit chain verifies; it is the backup's chain plus the single
        // `restore` entry naming the backup's head (the live store's last
        // entry is its own `backup_written`, so the lengths match).
        let entries = restored.audit_entries().await.unwrap();
        let live_entries = voted.store.audit_entries().await.unwrap();
        assert_eq!(entries.len(), live_entries.len());
        let restore_entry = entries.last().unwrap();
        assert_eq!(restore_entry.action, "restore");
        assert!(restore_entry.detail.starts_with("head="));
        assert_eq!(
            restore_entry.detail.trim_start_matches("head="),
            live_entries.last().unwrap().prev_hash
        );
        // R1 to R3 pass on the restored latest closed session.
        let report = restored
            .reconciliation_report(voted.session_id, SpoolState::EMPTY)
            .await
            .unwrap();
        assert_eq!(report.result.r1, R1::Pass);
        assert_eq!(report.result.r2, R2::Pass);
        assert_eq!(report.result.r3, R3::Pass);
    }

    #[tokio::test]
    async fn wrong_inputs_are_refused_and_write_nothing() {
        let backup_dir = tempfile::tempdir().unwrap();
        let voted = closed_voted_session_backed(&[Choice::Nominee(1)], backup_dir.path()).await;
        let files = backup_files(backup_dir.path());
        let identity = voted.backup_identity.as_ref().unwrap();
        let key_dir = tempfile::tempdir().unwrap();
        let key_dir = key_dir_for(key_dir.path(), identity);

        // A wrong passphrase.
        let data = tempfile::tempdir().unwrap().path().join("wrong-pass");
        assert!(
            run_with_passphrase(&args(&files[0], &key_dir, &data), "wrong-passphrase")
                .await
                .is_err()
        );
        assert!(!data.join(store::MAIN_DB).exists());

        // A flipped byte in the backup file.
        let flipped_dir = tempfile::tempdir().unwrap();
        let flipped = flipped_dir.path().join("flipped.tar.age");
        let mut bytes = std::fs::read(&files[0]).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xFF;
        std::fs::write(&flipped, &bytes).unwrap();
        let data = tempfile::tempdir().unwrap().path().join("flipped");
        assert!(
            run_with_passphrase(&args(&flipped, &key_dir, &data), PASSPHRASE)
                .await
                .is_err()
        );
        assert!(!data.join(store::MAIN_DB).exists());

        // A non-empty target directory.
        let busy = tempfile::tempdir().unwrap();
        std::fs::write(busy.path().join("keep"), b"x").unwrap();
        assert!(
            run_with_passphrase(&args(&files[0], &key_dir, busy.path()), PASSPHRASE)
                .await
                .is_err()
        );
        assert!(busy.path().join("keep").exists());
        assert!(!busy.path().join(store::MAIN_DB).exists());
    }

    #[tokio::test]
    async fn the_backup_file_holds_no_plaintext() {
        let backup_dir = tempfile::tempdir().unwrap();
        let voted = closed_voted_session_backed(
            &[Choice::Nominee(1), Choice::Nominee(2)],
            backup_dir.path(),
        )
        .await;
        let files = backup_files(backup_dir.path());
        let bytes = std::fs::read(&files[0]).unwrap();
        // The invented nominee names, voter names and both passphrases must
        // not appear anywhere in the encrypted file.
        for needle in [
            "Fixture One",
            "Fixture Two",
            "Fixture Voter",
            "LIC-F",
            PASSPHRASE,
            "test-invented-passphrase",
        ] {
            assert!(
                !bytes
                    .windows(needle.len())
                    .any(|window| window == needle.as_bytes()),
                "plaintext {needle:?} found in the backup file"
            );
        }
        // And the tar itself holds exactly the three fixed members: no
        // -wal sidecar and no spool segment can be inside.
        let identity = voted.backup_identity.as_ref().unwrap();
        let decryptor = age::Decryptor::new(&bytes[..]).unwrap();
        let mut reader = decryptor
            .decrypt(std::iter::once(identity as &dyn age::Identity))
            .unwrap();
        let mut packed = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut packed).unwrap();
        let mut archive = tar::Archive::new(&packed[..]);
        let names: Vec<String> = archive
            .entries()
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .path()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["manifest.json", "main.db", "ballots.db"]);
    }
}
