//! Encrypted session backups (S10, `docs/implementation-tasks.md` M7.7).
//!
//! One backup is a tar of `manifest.json`, `main.db` and `ballots.db`,
//! encrypted to the election's backup recipient with `age`. The manifest
//! pins the audit head and the SHA-256 of each member so a restore can
//! prove it got the same bytes the backup saw.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::keys;
use store::Store;

/// The only manifest format this build writes and reads.
pub const MANIFEST_FORMAT: u64 = 1;

/// What a backup attests to. Serialized with fixed key order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u64,
    pub election_id: i64,
    pub session_id: i64,
    /// Hash of the last audit entry when the snapshot was taken.
    pub audit_head_hash: String,
    /// Number of audit entries at snapshot time.
    pub audit_entries: u64,
    pub main_sha256: String,
    pub ballots_sha256: String,
    /// `binary_hash` of the running build, so a restore notes what made it.
    pub binary_sha256: String,
    /// RFC 3339 timestamp from the server clock.
    pub created_at: String,
}

impl Manifest {
    /// Canonical JSON bytes (compact, struct field order).
    #[must_use]
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("manifest always serializes")
    }

    /// Parses manifest bytes; refuses anything but format 1.
    ///
    /// # Errors
    ///
    /// [`ManifestError::Json`] when the bytes are not JSON,
    /// [`ManifestError::Version`] for any other format number.
    pub fn from_json(bytes: &[u8]) -> Result<Self, ManifestError> {
        let manifest: Self = serde_json::from_slice(bytes)?;
        if manifest.format != MANIFEST_FORMAT {
            return Err(ManifestError::Version(manifest.format));
        }
        Ok(manifest)
    }
}

/// Why a manifest was refused.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// The bytes were not a JSON manifest.
    #[error("manifest is not JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// The `format` field is not [`MANIFEST_FORMAT`].
    #[error("unsupported manifest format {0}")]
    Version(u64),
}

/// Why a backup run failed.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// The store refused or failed.
    #[error("store: {0}")]
    Store(#[from] store::StoreError),
    /// Filesystem failure.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The snapshot or pack step failed.
    #[error("backup step failed: {0}")]
    Step(String),
    /// No backup recipient is imported for the election.
    #[error("no backup recipient is imported for this election")]
    NoRecipient,
}

/// The three member names of a backup tar, in order.
const MEMBERS: [&str; 3] = ["manifest.json", "main.db", "ballots.db"];

/// C1. Packs the manifest and the two snapshot databases into a tar. The
/// members are exactly [`MEMBERS`] in that order, each mode 0600 and mtime 0
/// so the same inputs give the same bytes.
///
/// # Errors
///
/// An I/O error reading a member or writing the tar.
pub fn pack(
    manifest: &Manifest,
    main_path: &Path,
    ballots_path: &Path,
) -> std::io::Result<Vec<u8>> {
    let mut builder = tar::Builder::new(Vec::new());
    append_bytes(&mut builder, MEMBERS[0], &manifest.to_json())?;
    append_file(&mut builder, MEMBERS[1], main_path)?;
    append_file(&mut builder, MEMBERS[2], ballots_path)?;
    builder.into_inner()
}

fn append_bytes(
    builder: &mut tar::Builder<Vec<u8>>,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_mode(0o600);
    header.set_mtime(0);
    header.set_size(bytes.len() as u64);
    header.set_cksum();
    builder.append_data(&mut header, name, bytes)
}

fn append_file(
    builder: &mut tar::Builder<Vec<u8>>,
    name: &str,
    path: &Path,
) -> std::io::Result<()> {
    let file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_mode(0o600);
    header.set_mtime(0);
    header.set_size(size);
    header.set_cksum();
    builder.append_data(&mut header, name, file)
}

/// C2. Encrypts `bytes` to an `age` recipient. `recipient` is the stored
/// recipient text, re-validated with [`keys::parse_backup_recipient`].
///
/// # Errors
///
/// Fails when the recipient text is not an age recipient or encryption fails.
pub fn encrypt(bytes: &[u8], recipient: &str) -> anyhow::Result<Vec<u8>> {
    let recipient = keys::parse_backup_recipient(recipient)?;
    let recipient: age::x25519::Recipient = recipient
        .parse()
        .map_err(|error| anyhow::anyhow!("invalid age recipient: {error}"))?;
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))?;
    let mut encrypted = Vec::new();
    let mut writer = encryptor.wrap_output(&mut encrypted)?;
    writer.write_all(bytes)?;
    writer.finish()?;
    Ok(encrypted)
}

/// C3. Writes `bytes` to `dir/name` atomically: a `name.tmp` file is
/// written, fsynced, renamed over the target, and the directory fsynced.
///
/// # Errors
///
/// An I/O error at any step; on failure `name.tmp` may remain but `name`
/// is never left half-written.
pub fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let tmp = dir.join(format!("{name}.tmp"));
    let target = dir.join(name);
    {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, &target)?;
    std::fs::File::open(dir)?.sync_all()?;
    Ok(target)
}

/// C4. Runs one backup: snapshot both databases, hash them into a manifest,
/// pack, encrypt to the election's backup recipient and write the file
/// atomically into `backup_dir`. The snapshot directory is removed on every
/// exit path.
///
/// The file is named `evote-<election>-s<session>-<audit head first 12>.tar.age`.
///
/// # Errors
///
/// [`BackupError::Store`] when the store refuses (for example an unfinished
/// session) or a read fails; [`BackupError::NoRecipient`] when the election
/// has no imported backup recipient; [`BackupError::Io`] on filesystem
/// failure.
pub async fn run(
    store: &Store,
    backup_dir: &Path,
    election_id: i64,
    session_id: i64,
    binary_hash: &str,
) -> Result<PathBuf, BackupError> {
    std::fs::create_dir_all(backup_dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let snap_dir = backup_dir.join(format!(".snapshot-{session_id}-{stamp}"));
    let result = run_inner(
        store,
        backup_dir,
        &snap_dir,
        election_id,
        session_id,
        binary_hash,
    )
    .await;
    let _ = std::fs::remove_dir_all(&snap_dir);
    result
}

async fn run_inner(
    store: &Store,
    backup_dir: &Path,
    snap_dir: &Path,
    election_id: i64,
    session_id: i64,
    binary_hash: &str,
) -> Result<PathBuf, BackupError> {
    let files = store.snapshot_to(snap_dir).await?;
    let entries = store.audit_entries().await?;
    let head = entries.last().map_or_else(
        || election_core::audit::GENESIS_HASH.to_owned(),
        |e| e.hash.clone(),
    );
    let created_at = entries.last().map_or_else(String::new, |e| e.at.clone());
    let main_bytes = std::fs::read(&files.main_path)?;
    let ballots_bytes = std::fs::read(&files.ballots_path)?;
    let manifest = Manifest {
        format: MANIFEST_FORMAT,
        election_id,
        session_id,
        audit_head_hash: head.clone(),
        audit_entries: entries.len() as u64,
        main_sha256: election_core::audit::sha256_hex(&main_bytes),
        ballots_sha256: election_core::audit::sha256_hex(&ballots_bytes),
        binary_sha256: binary_hash.to_owned(),
        created_at,
    };
    let packed = pack(&manifest, &files.main_path, &files.ballots_path)
        .map_err(|e| BackupError::Step(format!("pack: {e}")))?;
    let recipient = store
        .backup_recipient(election_id)
        .await?
        .ok_or(BackupError::NoRecipient)?;
    let encrypted =
        encrypt(&packed, &recipient).map_err(|e| BackupError::Step(format!("encrypt: {e}")))?;
    let name = format!(
        "evote-{election_id}-s{session_id}-{}.tar.age",
        &head[..12.min(head.len())]
    );
    write_atomic(backup_dir, &name, &encrypted).map_err(BackupError::Io)
}

/// Largest member a backup tar may hold (2 GiB).
const MAX_MEMBER_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Why a backup file could not be opened (M7.7-E).
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The file could not be read.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The `age` layer rejected the file or the identity.
    #[error("decryption failed")]
    Decrypt,
    /// A member name outside the three fixed names.
    #[error("unexpected member {0:?}")]
    Member(String),
    /// A member over [`MAX_MEMBER_BYTES`].
    #[error("member {0:?} is too large")]
    TooLarge(String),
    /// A required member is absent or repeated.
    #[error("member {0} is missing or repeated")]
    Missing(&'static str),
    /// The manifest does not match its member bytes.
    #[error("manifest hash mismatch for {0}")]
    HashMismatch(&'static str),
    /// The manifest itself was refused.
    #[error("manifest: {0}")]
    Manifest(#[from] ManifestError),
}

/// E2. Opens a backup file: `age`-decrypts it with `identity`, untars it
/// accepting only the three fixed member names, enforces the per-member size
/// limit, and checks the manifest hashes against the member bytes.
///
/// # Errors
///
/// [`OpenError`] on any deviation; nothing partial is returned.
pub fn open_backup(
    file: &Path,
    identity: &age::x25519::Identity,
) -> Result<(Manifest, Vec<u8>, Vec<u8>), OpenError> {
    let encrypted = std::fs::read(file)?;
    let decryptor = age::Decryptor::new(&encrypted[..]).map_err(|_| OpenError::Decrypt)?;
    let mut reader = decryptor
        .decrypt(std::iter::once(identity as &dyn age::Identity))
        .map_err(|_| OpenError::Decrypt)?;
    let mut packed = Vec::new();
    reader
        .read_to_end(&mut packed)
        .map_err(|_| OpenError::Decrypt)?;

    let mut members: std::collections::BTreeMap<&'static str, Vec<u8>> =
        std::collections::BTreeMap::new();
    let mut archive = tar::Archive::new(&packed[..]);
    let entries = archive.entries()?;
    for entry in entries {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let name = MEMBERS
            .iter()
            .copied()
            .find(|member| path.as_os_str() == *member)
            .ok_or_else(|| OpenError::Member(path.display().to_string()))?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            return Err(OpenError::Member(name.to_owned()));
        }
        let size = entry.header().size()?;
        if size > MAX_MEMBER_BYTES {
            return Err(OpenError::TooLarge(name.to_owned()));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        entry.read_to_end(&mut bytes)?;
        if members.insert(name, bytes).is_some() {
            return Err(OpenError::Missing(name));
        }
    }
    let manifest_bytes = members
        .remove("manifest.json")
        .ok_or(OpenError::Missing("manifest.json"))?;
    let main = members
        .remove("main.db")
        .ok_or(OpenError::Missing("main.db"))?;
    let ballots = members
        .remove("ballots.db")
        .ok_or(OpenError::Missing("ballots.db"))?;
    if !members.is_empty() {
        return Err(OpenError::Member("extra".to_owned()));
    }
    let manifest = Manifest::from_json(&manifest_bytes)?;
    if election_core::audit::sha256_hex(&main) != manifest.main_sha256 {
        return Err(OpenError::HashMismatch("main.db"));
    }
    if election_core::audit::sha256_hex(&ballots) != manifest.ballots_sha256 {
        return Err(OpenError::HashMismatch("ballots.db"));
    }
    Ok((manifest, main, ballots))
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            format: MANIFEST_FORMAT,
            election_id: 7,
            session_id: 42,
            audit_head_hash: "ab".repeat(32),
            audit_entries: 123,
            main_sha256: "cd".repeat(32),
            ballots_sha256: "ef".repeat(32),
            binary_sha256: "01".repeat(32),
            created_at: "2026-01-02T03:04:05Z".to_owned(),
        }
    }

    #[test]
    fn a_manifest_round_trips_through_json() {
        let original = manifest();
        let bytes = original.to_json();
        let parsed = Manifest::from_json(&bytes).unwrap();
        assert_eq!(parsed, original);
        // Fixed key order: the JSON text lists fields in declaration order.
        let text = String::from_utf8(bytes).unwrap();
        let order = [
            "\"format\"",
            "\"election_id\"",
            "\"session_id\"",
            "\"audit_head_hash\"",
            "\"audit_entries\"",
            "\"main_sha256\"",
            "\"ballots_sha256\"",
            "\"binary_sha256\"",
            "\"created_at\"",
        ];
        let mut at = 0;
        for key in order {
            let found = text[at..].find(key).map(|i| at + i).unwrap();
            assert!(found >= at);
            at = found + key.len();
        }
    }

    #[test]
    fn a_changed_field_changes_the_json() {
        let mut changed = manifest();
        changed.audit_entries += 1;
        assert_ne!(manifest().to_json(), changed.to_json());
    }

    #[test]
    fn an_unknown_format_version_is_refused() {
        let mut old = manifest();
        old.format = 2;
        let bytes = old.to_json();
        assert!(matches!(
            Manifest::from_json(&bytes),
            Err(ManifestError::Version(2))
        ));
        assert!(Manifest::from_json(b"not json").is_err());
    }

    fn member_names(packed: &[u8]) -> Vec<String> {
        let mut archive = tar::Archive::new(packed);
        archive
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
            .collect()
    }

    #[test]
    fn pack_writes_the_three_members_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.db");
        let ballots = dir.path().join("ballots.db");
        std::fs::write(&main, b"invented main").unwrap();
        std::fs::write(&ballots, b"invented ballots").unwrap();
        let packed = pack(&manifest(), &main, &ballots).unwrap();
        assert_eq!(member_names(&packed), MEMBERS);
        // Reproducible: same inputs give the same bytes.
        assert_eq!(packed, pack(&manifest(), &main, &ballots).unwrap());
        // Members carry mode 0600 and mtime 0.
        let mut archive = tar::Archive::new(&packed[..]);
        for entry in archive.entries().unwrap() {
            let entry = entry.unwrap();
            let header = entry.header();
            assert_eq!(header.mode().unwrap(), 0o600);
            assert_eq!(header.mtime().unwrap(), 0);
        }
    }

    #[test]
    fn encrypt_round_trips_to_the_invented_identity() {
        let identity = age::x25519::Identity::generate();
        let recipient = identity.to_public().to_string();
        let encrypted = encrypt(b"invented backup bytes", &recipient).unwrap();
        let decryptor = age::Decryptor::new(&encrypted[..]).unwrap();
        let mut reader = decryptor
            .decrypt(std::iter::once(&identity as &dyn age::Identity))
            .unwrap();
        let mut decrypted = Vec::new();
        reader.read_to_end(&mut decrypted).unwrap();
        assert_eq!(decrypted, b"invented backup bytes");
        // A different identity cannot open it.
        let wrong = age::x25519::Identity::generate();
        let decryptor = age::Decryptor::new(&encrypted[..]).unwrap();
        assert!(
            decryptor
                .decrypt(std::iter::once(&wrong as &dyn age::Identity))
                .is_err()
        );
        assert!(encrypt(b"x", "not-a-recipient").is_err());
    }

    /// Builds a crafted tar of `members` (name, bytes), encrypts it to
    /// `identity` and writes it as `backup.tar.age` in a fresh tempdir.
    /// Returns the tempdir (keep it alive) and the file path.
    fn crafted_backup(
        members: &[(&str, &[u8])],
        identity: &age::x25519::Identity,
    ) -> (tempfile::TempDir, PathBuf) {
        let mut packed = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut packed);
            for (name, bytes) in members {
                let mut header = tar::Header::new_gnu();
                header.set_size(u64::try_from(bytes.len()).unwrap());
                header.set_mode(0o600);
                header.set_mtime(0);
                header.set_cksum();
                builder.append_data(&mut header, name, *bytes).unwrap();
            }
            builder.finish().unwrap();
        }
        let recipient = identity.to_public().to_string();
        let encrypted = encrypt(&packed, &recipient).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backup.tar.age");
        std::fs::write(&path, &encrypted).unwrap();
        (dir, path)
    }

    /// The three members of a valid backup for `manifest`.
    fn good_members(manifest: &Manifest) -> Vec<(String, Vec<u8>)> {
        vec![
            ("manifest.json".to_owned(), manifest.to_json()),
            ("main.db".to_owned(), b"invented main".to_vec()),
            ("ballots.db".to_owned(), b"invented ballots".to_vec()),
        ]
    }

    fn as_refs(members: &[(String, Vec<u8>)]) -> Vec<(&str, &[u8])> {
        members
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect()
    }

    /// Rewrites the name field of the member called `from` to `to` and
    /// fixes the header checksum, producing a tar `tar::Builder` itself
    /// would refuse to write (e.g. a `..` path).
    fn swap_member_name(packed: &[u8], from: &str, to: &str) -> Vec<u8> {
        assert!(to.len() < 100 && !to.contains('\0'));
        let mut out = packed.to_vec();
        let mut swapped = false;
        for block in out.chunks_exact_mut(512) {
            let name_end = block[..100].iter().position(|b| *b == 0).unwrap_or(100);
            if &block[..name_end] == from.as_bytes() {
                block[..100].fill(0);
                block[..to.len()].copy_from_slice(to.as_bytes());
                block[148..156].fill(b' ');
                let sum: u64 = block.iter().map(|b| u64::from(*b)).sum();
                let chksum = format!("{sum:06o}\0 ");
                block[148..156].copy_from_slice(chksum.as_bytes());
                swapped = true;
            }
        }
        assert!(swapped, "member {from:?} not found");
        out
    }

    #[test]
    fn open_backup_round_trips_a_valid_file() {
        let identity = age::x25519::Identity::generate();
        // Hashes must match the member bytes.
        let mut manifest = manifest();
        manifest.main_sha256 = election_core::audit::sha256_hex(b"invented main");
        manifest.ballots_sha256 = election_core::audit::sha256_hex(b"invented ballots");
        let members = good_members(&manifest);
        let (_dir, path) = crafted_backup(&as_refs(&members), &identity);
        let (opened, main, ballots) = open_backup(&path, &identity).unwrap();
        assert_eq!(opened, manifest);
        assert_eq!(main, b"invented main");
        assert_eq!(ballots, b"invented ballots");
    }

    #[test]
    fn open_backup_refuses_a_renamed_or_traversing_member() {
        let identity = age::x25519::Identity::generate();
        let mut manifest = manifest();
        manifest.main_sha256 = election_core::audit::sha256_hex(b"invented main");
        manifest.ballots_sha256 = election_core::audit::sha256_hex(b"invented ballots");
        let members = good_members(&manifest);
        let refs = as_refs(&members);

        // A renamed member.
        let renamed: Vec<(&str, &[u8])> = refs
            .iter()
            .map(|(name, bytes)| {
                if *name == "main.db" {
                    ("main.db.bak", *bytes)
                } else {
                    (*name, *bytes)
                }
            })
            .collect();
        let (_dir, path) = crafted_backup(&renamed, &identity);
        assert!(matches!(
            open_backup(&path, &identity),
            Err(OpenError::Member(_))
        ));

        // A path-traversal name (crafted by patching the header, since
        // `tar::Builder` refuses to write one).
        let (_dir, good) = crafted_backup(&refs, &identity);
        let packed = {
            let encrypted = std::fs::read(&good).unwrap();
            let decryptor = age::Decryptor::new(&encrypted[..]).unwrap();
            let mut reader = decryptor
                .decrypt(std::iter::once(&identity as &dyn age::Identity))
                .unwrap();
            let mut packed = Vec::new();
            reader.read_to_end(&mut packed).unwrap();
            packed
        };
        let tampered = swap_member_name(&packed, "main.db", "../main.db");
        let (_dir, path) = {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("backup.tar.age");
            let recipient = identity.to_public().to_string();
            std::fs::write(&path, encrypt(&tampered, &recipient).unwrap()).unwrap();
            (dir, path)
        };
        assert!(matches!(
            open_backup(&path, &identity),
            Err(OpenError::Member(_))
        ));

        // A missing member.
        let missing: Vec<(&str, &[u8])> = refs
            .iter()
            .copied()
            .filter(|(name, _)| *name != "ballots.db")
            .collect();
        let (_dir, path) = crafted_backup(&missing, &identity);
        assert!(matches!(
            open_backup(&path, &identity),
            Err(OpenError::Missing("ballots.db"))
        ));
    }

    #[test]
    fn open_backup_refuses_a_changed_manifest_hash_and_a_flipped_byte() {
        let identity = age::x25519::Identity::generate();
        let mut manifest = manifest();
        manifest.main_sha256 = election_core::audit::sha256_hex(b"invented main");
        manifest.ballots_sha256 = election_core::audit::sha256_hex(b"invented ballots");
        let members = good_members(&manifest);

        // A manifest whose main hash does not match the member bytes.
        let mut tampered = manifest.clone();
        tampered.main_sha256 = "00".repeat(32);
        let tampered_members = vec![
            ("manifest.json".to_owned(), tampered.to_json()),
            ("main.db".to_owned(), b"invented main".to_vec()),
            ("ballots.db".to_owned(), b"invented ballots".to_vec()),
        ];
        let (_dir, path) = crafted_backup(&as_refs(&tampered_members), &identity);
        assert!(matches!(
            open_backup(&path, &identity),
            Err(OpenError::HashMismatch("main.db"))
        ));

        // A flipped byte anywhere in the encrypted file fails at age.
        let (_dir, path) = crafted_backup(&as_refs(&members), &identity);
        let mut bytes = std::fs::read(&path).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xFF;
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches!(
            open_backup(&path, &identity),
            Err(OpenError::Decrypt)
        ));
    }

    #[test]
    fn write_atomic_leaves_no_tmp_and_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_atomic(dir.path(), "backup.tar.age", b"bytes").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"bytes");
        assert!(!dir.path().join("backup.tar.age.tmp").exists());
        // A target that is not a directory fails and leaves nothing behind.
        let file = dir.path().join("a-file");
        std::fs::write(&file, b"x").unwrap();
        assert!(write_atomic(&file, "backup.tar.age", b"bytes").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
    }

    /// A store with one election and an imported backup recipient. Returns
    /// the store, the election id and the age identity that opens backups.
    async fn store_with_recipient() -> (tempfile::TempDir, Store, i64, age::x25519::Identity) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        store.create_district("North").await.unwrap();
        store.create_section("North", "Alpha").await.unwrap();
        let department = store.create_department("Board").await.unwrap();
        let election = store
            .create_election("Backup Test", "2026-12-06", store::ElectionScope::National)
            .await
            .unwrap();
        store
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
        let identity = age::x25519::Identity::generate();
        let recipient = identity.to_public().to_string();
        store
            .import_backup_recipient(election, &recipient)
            .await
            .unwrap();
        (dir, store, election, identity)
    }

    #[tokio::test]
    async fn run_writes_a_decryptable_backup_with_matching_hashes() {
        let (_data, store, election, identity) = store_with_recipient().await;
        let backup_dir = tempfile::tempdir().unwrap();
        let path = run(&store, backup_dir.path(), election, 1, &"b1".repeat(32))
            .await
            .unwrap();
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with(&format!("evote-{election}-s1-")));
        assert!(name.ends_with(".tar.age"));
        // The snapshot directory is gone; only the backup file remains.
        let leftovers: Vec<_> = std::fs::read_dir(backup_dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1);

        // Decrypt and untar: the manifest's hashes match the member bytes.
        let encrypted = std::fs::read(&path).unwrap();
        let decryptor = age::Decryptor::new(&encrypted[..]).unwrap();
        let mut reader = decryptor
            .decrypt(std::iter::once(&identity as &dyn age::Identity))
            .unwrap();
        let mut packed = Vec::new();
        reader.read_to_end(&mut packed).unwrap();
        assert_eq!(member_names(&packed), MEMBERS);
        let mut members: std::collections::BTreeMap<String, Vec<u8>> =
            std::collections::BTreeMap::new();
        let mut archive = tar::Archive::new(&packed[..]);
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            members.insert(entry.path().unwrap().to_string_lossy().into_owned(), bytes);
        }
        let manifest = Manifest::from_json(&members["manifest.json"]).unwrap();
        assert_eq!(manifest.election_id, election);
        assert_eq!(manifest.session_id, 1);
        assert_eq!(manifest.binary_sha256, "b1".repeat(32));
        assert_eq!(
            manifest.main_sha256,
            election_core::audit::sha256_hex(&members["main.db"])
        );
        assert_eq!(
            manifest.ballots_sha256,
            election_core::audit::sha256_hex(&members["ballots.db"])
        );
        // The audit head named is the live head.
        let head = store
            .audit_entries()
            .await
            .unwrap()
            .last()
            .unwrap()
            .hash
            .clone();
        assert_eq!(manifest.audit_head_hash, head);
        assert_eq!(
            manifest.audit_entries,
            store.audit_entries().await.unwrap().len() as u64
        );
    }
}
