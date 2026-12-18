//! Offline key generation (`server keygen`) and `age` passphrase encryption
//! (docs/software-plan.md section 9.1).

use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use age::secrecy::SecretString;
use anyhow::{Context, bail};
use ed25519_dalek::SigningKey;
use election_core::audit::sha256_hex;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret};
use zeroize::Zeroizing;

/// Documented scrypt log2 work factor (`N = 2^18`) for `election.key.age` and
/// `signing.key.age`.
pub const AGE_SCRYPT_WORK_FACTOR: u8 = 18;

/// Summary of generated key files written to the offline output directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneratedKeySummary {
    pub election_fingerprint: String,
    pub signing_fingerprint: String,
    /// SHA-256 of the `age1...` backup recipient string.
    pub backup_fingerprint: String,
}

/// Encrypts `plaintext` with an `age` scrypt passphrase using
/// [`AGE_SCRYPT_WORK_FACTOR`].
pub fn encrypt_with_passphrase(plaintext: &[u8], passphrase: &str) -> anyhow::Result<Vec<u8>> {
    let mut recipient = age::scrypt::Recipient::new(SecretString::from(passphrase.to_owned()));
    recipient.set_work_factor(AGE_SCRYPT_WORK_FACTOR);
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .context("failed to initialize age encryptor")?;
    let mut encrypted = Vec::new();
    let mut writer = encryptor.wrap_output(&mut encrypted)?;
    writer.write_all(plaintext)?;
    writer.finish()?;
    Ok(encrypted)
}

/// Decrypts an `age` scrypt-encrypted payload using `passphrase`.
pub fn decrypt_with_passphrase(ciphertext: &[u8], passphrase: &str) -> anyhow::Result<Vec<u8>> {
    let decryptor = age::Decryptor::new(ciphertext).context("invalid age ciphertext")?;
    let mut identity = age::scrypt::Identity::new(SecretString::from(passphrase.to_owned()));
    identity.set_max_work_factor(AGE_SCRYPT_WORK_FACTOR);
    let mut reader = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .context("decryption failed (wrong passphrase or corrupted key file)")?;
    let mut decrypted = Vec::new();
    reader.read_to_end(&mut decrypted)?;
    Ok(decrypted)
}

/// Generates an X25519 election key pair and an Ed25519 signing key pair,
/// writing encrypted private keys and plain public key/fingerprint files to
/// `output_dir`.
pub fn generate_and_write_keys(
    output_dir: &Path,
    passphrase: &str,
) -> anyhow::Result<GeneratedKeySummary> {
    if passphrase.chars().count() < 12 {
        bail!("passphrase must be at least 12 characters");
    }
    fs::create_dir_all(output_dir)
        .with_context(|| format!("cannot create {}", output_dir.display()))?;

    let names = [
        "election.key.age",
        "election.pub",
        "election.fingerprint",
        "signing.key.age",
        "signing.pub",
        "signing.fingerprint",
        "backup.key.age",
        "backup.recipient",
    ];
    for name in names {
        let path = output_dir.join(name);
        if path.exists() {
            bail!("refusing to overwrite existing key file {}", path.display());
        }
    }

    let mut election_seed = [0u8; 32];
    getrandom::fill(&mut election_seed).context("failed to generate election key randomness")?;
    let mut signing_seed = [0u8; 32];
    getrandom::fill(&mut signing_seed).context("failed to generate signing key randomness")?;

    let mut summary = write_key_bundle(output_dir, passphrase, election_seed, signing_seed)?;
    summary.backup_fingerprint = write_backup_key(output_dir, passphrase)?;
    Ok(summary)
}

/// Writes the `age` X25519 backup key pair (M7 decision 6): the identity
/// encrypted with the passphrase as `backup.key.age`, and the public
/// recipient as `backup.recipient`. Backups are encrypted to the recipient;
/// only the identity on the USB stick can open them. Refuses to overwrite.
/// Returns the SHA-256 fingerprint of the recipient string.
///
/// # Errors
///
/// Fails when a backup file exists, the passphrase is too short, or a file
/// cannot be written.
pub fn write_backup_key(output_dir: &Path, passphrase: &str) -> anyhow::Result<String> {
    use age::secrecy::ExposeSecret;

    if passphrase.chars().count() < 12 {
        bail!("passphrase must be at least 12 characters");
    }
    fs::create_dir_all(output_dir)
        .with_context(|| format!("cannot create {}", output_dir.display()))?;
    for name in ["backup.key.age", "backup.recipient"] {
        let path = output_dir.join(name);
        if path.exists() {
            bail!("refusing to overwrite existing key file {}", path.display());
        }
    }

    let identity = age::x25519::Identity::generate();
    let recipient = identity.to_public().to_string();
    let secret = identity.to_string();
    let encrypted = encrypt_with_passphrase(secret.expose_secret().as_bytes(), passphrase)?;

    fs::write(output_dir.join("backup.key.age"), encrypted)?;
    fs::write(
        output_dir.join("backup.recipient"),
        format!("{recipient}\n"),
    )?;
    Ok(sha256_hex(recipient.as_bytes()))
}

/// Reads and checks a `backup.recipient` file's contents: one `age1...`
/// X25519 recipient, parsed by the `age` crate.
///
/// # Errors
///
/// Fails when the text is not a valid recipient.
pub fn parse_backup_recipient(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    trimmed
        .parse::<age::x25519::Recipient>()
        .map_err(|error| anyhow::anyhow!("not a valid age recipient: {error}"))?;
    Ok(trimmed.to_owned())
}

/// Public key file names `generate_and_write_keys` writes next to the
/// encrypted private keys.
pub const ELECTION_PUB_FILE: &str = "election.pub";
/// See [`ELECTION_PUB_FILE`].
pub const SIGNING_PUB_FILE: &str = "signing.pub";
/// See [`ELECTION_PUB_FILE`].
pub const BACKUP_RECIPIENT_FILE: &str = "backup.recipient";

/// Imports the public key material in `key_dir` for `election_id` that is not
/// already stored: `election.pub`, `signing.pub` and `backup.recipient`. Only
/// the public files are read; the encrypted private keys are never touched.
/// A missing, unreadable or invalid file is skipped, so the manual import
/// forms remain the fallback. Values already imported are left alone, so this
/// can run on every launch-page render.
pub async fn auto_import_public_keys(
    store: &store::Store,
    election_id: i64,
    key_dir: Option<&Path>,
) {
    let Some(dir) = key_dir else {
        return;
    };
    if store
        .election_public_key(election_id)
        .await
        .ok()
        .flatten()
        .is_none()
        && let Ok(raw) = fs::read_to_string(dir.join(ELECTION_PUB_FILE))
        && let Ok(key) = parse_public_key_hex(&raw)
    {
        let _ = store.import_election_public_key(election_id, &key).await;
    }
    if store
        .signing_public_key_hex(election_id)
        .await
        .ok()
        .flatten()
        .is_none()
        && let Ok(raw) = fs::read_to_string(dir.join(SIGNING_PUB_FILE))
        && let Ok(key) = parse_public_key_hex(&raw)
    {
        let _ = store.import_signing_public_key(election_id, &key).await;
    }
    if store
        .backup_recipient(election_id)
        .await
        .ok()
        .flatten()
        .is_none()
        && let Ok(raw) = fs::read_to_string(dir.join(BACKUP_RECIPIENT_FILE))
        && let Ok(recipient) = parse_backup_recipient(&raw)
    {
        let _ = store.import_backup_recipient(election_id, &recipient).await;
    }
}

pub(crate) fn write_key_bundle(
    output_dir: &Path,
    passphrase: &str,
    election_seed: [u8; 32],
    signing_seed: [u8; 32],
) -> anyhow::Result<GeneratedKeySummary> {
    let election_secret = StaticSecret::from(election_seed);
    let election_pub = X25519PublicKey::from(&election_secret);
    let election_pub_bytes = election_pub.as_bytes();
    let election_fingerprint = sha256_hex(election_pub_bytes);

    let signing_key = SigningKey::from_bytes(&signing_seed);
    let signing_pub = signing_key.verifying_key();
    let signing_pub_bytes = signing_pub.as_bytes();
    let signing_fingerprint = sha256_hex(signing_pub_bytes);

    let election_age = encrypt_with_passphrase(&election_seed, passphrase)?;
    let signing_age = encrypt_with_passphrase(&signing_seed, passphrase)?;

    fs::write(output_dir.join("election.key.age"), election_age)?;
    fs::write(
        output_dir.join("election.pub"),
        format!("{}\n", hex::encode(election_pub_bytes)),
    )?;
    fs::write(
        output_dir.join("election.fingerprint"),
        format!("{election_fingerprint}\n"),
    )?;

    fs::write(output_dir.join("signing.key.age"), signing_age)?;
    fs::write(
        output_dir.join("signing.pub"),
        format!("{}\n", hex::encode(signing_pub_bytes)),
    )?;
    fs::write(
        output_dir.join("signing.fingerprint"),
        format!("{signing_fingerprint}\n"),
    )?;

    Ok(GeneratedKeySummary {
        election_fingerprint,
        signing_fingerprint,
        backup_fingerprint: String::new(),
    })
}

/// Parses a 64-character hex public key (as stored in `election.pub`).
pub fn parse_public_key_hex(raw: &str) -> anyhow::Result<[u8; 32]> {
    let trimmed = raw.trim();
    let bytes = hex::decode(trimmed).context("public key must be valid hex")?;
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("public key must be 32 bytes (64 hex characters)"))?;
    Ok(array)
}

/// File name of the encrypted election private key on the USB stick.
pub const ELECTION_KEY_FILE: &str = "election.key.age";
/// File name of the encrypted signing private key on the USB stick.
pub const SIGNING_KEY_FILE: &str = "signing.key.age";

/// Why a private key could not be loaded from the key directory (M7
/// decision 3). No variant carries the passphrase, key bytes or an `age`
/// error text, so it is safe to show and to audit by [`KeyLoadError::reason`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum KeyLoadError {
    /// The key file is missing or cannot be read (no USB stick, wrong path).
    #[error("the key file {0} is missing or cannot be read")]
    FileUnreadable(&'static str),
    /// Wrong passphrase, or the file is not a valid `age` file.
    #[error("wrong passphrase, or the key file is damaged")]
    Decrypt,
    /// The decrypted content is not a 32-byte key seed.
    #[error("the key file does not hold a 32-byte key")]
    BadLength,
}

impl KeyLoadError {
    /// A fixed word for the counts-only audit entry.
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::FileUnreadable(_) => "key_file_unreadable",
            Self::Decrypt => "bad_passphrase",
            Self::BadLength => "key_bad_length",
        }
    }
}

/// Reads one `age`-encrypted 32-byte seed from `key_dir`. Every buffer that
/// holds plaintext key material is a `Zeroizing` value, dropped on every
/// exit path.
fn read_seed(
    key_dir: &Path,
    file: &'static str,
    passphrase: &str,
) -> Result<Zeroizing<[u8; 32]>, KeyLoadError> {
    let ciphertext =
        fs::read(key_dir.join(file)).map_err(|_| KeyLoadError::FileUnreadable(file))?;
    let plaintext = Zeroizing::new(
        decrypt_with_passphrase(&ciphertext, passphrase).map_err(|_| KeyLoadError::Decrypt)?,
    );
    if plaintext.len() != 32 {
        return Err(KeyLoadError::BadLength);
    }
    let mut seed = Zeroizing::new([0_u8; 32]);
    seed.copy_from_slice(&plaintext);
    Ok(seed)
}

/// Loads the election private key (`election.key.age`) into memory. The
/// caller drops it as soon as the count is done; it is never stored.
///
/// # Errors
///
/// See [`KeyLoadError`].
pub fn load_election_secret(
    key_dir: &Path,
    passphrase: &str,
) -> Result<crypto_box::SecretKey, KeyLoadError> {
    let seed = read_seed(key_dir, ELECTION_KEY_FILE, passphrase)?;
    Ok(crypto_box::SecretKey::from_bytes(*seed))
}

/// Loads the Ed25519 signing key (`signing.key.age`) into memory.
///
/// # Errors
///
/// See [`KeyLoadError`].
pub fn load_signing_key(key_dir: &Path, passphrase: &str) -> Result<SigningKey, KeyLoadError> {
    let seed = read_seed(key_dir, SIGNING_KEY_FILE, passphrase)?;
    Ok(SigningKey::from_bytes(&seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE_PASSPHRASE: &str = "test-invented-passphrase";

    #[test]
    fn fixture_round_trip_decrypts_invented_keys() {
        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let election_age = fs::read(fixture_dir.join("election.key.age")).unwrap();
        let election_pub_hex = fs::read_to_string(fixture_dir.join("election.pub")).unwrap();
        let election_fp = fs::read_to_string(fixture_dir.join("election.fingerprint")).unwrap();

        let signing_age = fs::read(fixture_dir.join("signing.key.age")).unwrap();
        let signing_pub_hex = fs::read_to_string(fixture_dir.join("signing.pub")).unwrap();
        let signing_fp = fs::read_to_string(fixture_dir.join("signing.fingerprint")).unwrap();

        let dec_election = decrypt_with_passphrase(&election_age, FIXTURE_PASSPHRASE).unwrap();
        let election_seed: [u8; 32] = dec_election.try_into().unwrap();
        let derived_election_pub = X25519PublicKey::from(&StaticSecret::from(election_seed));
        assert_eq!(
            derived_election_pub.as_bytes(),
            &parse_public_key_hex(&election_pub_hex).unwrap()
        );
        assert_eq!(
            sha256_hex(derived_election_pub.as_bytes()),
            election_fp.trim()
        );

        let dec_signing = decrypt_with_passphrase(&signing_age, FIXTURE_PASSPHRASE).unwrap();
        let signing_seed: [u8; 32] = dec_signing.try_into().unwrap();
        let derived_signing_pub = SigningKey::from_bytes(&signing_seed).verifying_key();
        assert_eq!(
            derived_signing_pub.as_bytes(),
            &parse_public_key_hex(&signing_pub_hex).unwrap()
        );
        assert_eq!(
            sha256_hex(derived_signing_pub.as_bytes()),
            signing_fp.trim()
        );
    }

    #[test]
    fn wrong_passphrase_is_refused() {
        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let election_age = fs::read(fixture_dir.join("election.key.age")).unwrap();
        assert!(decrypt_with_passphrase(&election_age, "wrong-passphrase").is_err());
    }

    #[tokio::test]
    async fn generate_and_import_writes_no_private_key_to_data_dir() {
        let usb_dir = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();

        let summary = generate_and_write_keys(usb_dir.path(), "invented-usb-passphrase").unwrap();
        let pub_hex = fs::read_to_string(usb_dir.path().join("election.pub")).unwrap();
        let pub_bytes = parse_public_key_hex(&pub_hex).unwrap();
        assert_eq!(sha256_hex(&pub_bytes), summary.election_fingerprint);

        let store = store::Store::open(data_dir.path()).await.unwrap();
        let eid = store
            .create_election("Keyed Event", "2026-11-01", store::ElectionScope::National)
            .await
            .unwrap();
        let fp = store
            .import_election_public_key(eid, &pub_bytes)
            .await
            .unwrap();
        assert_eq!(fp, summary.election_fingerprint);
        assert!(store.elections().await.unwrap()[0].has_public_key);

        // Verify no private key files exist anywhere under data_dir.
        for entry in fs::read_dir(data_dir.path()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(
                !name.contains(".key"),
                "unexpected key file {name} in data_dir"
            );
            assert!(
                !name.ends_with(".age"),
                "unexpected age file {name} in data_dir"
            );
        }
    }

    #[test]
    fn backup_key_round_trip_and_checks() {
        let dir = tempfile::tempdir().unwrap();
        let passphrase = "invented-usb-passphrase";
        let summary = generate_and_write_keys(dir.path(), passphrase).unwrap();
        let recipient_text = fs::read_to_string(dir.path().join("backup.recipient")).unwrap();
        assert_eq!(
            sha256_hex(recipient_text.trim().as_bytes()),
            summary.backup_fingerprint
        );
        assert_eq!(
            parse_backup_recipient(&recipient_text).unwrap(),
            recipient_text.trim()
        );

        let secret = decrypt_with_passphrase(
            &fs::read(dir.path().join("backup.key.age")).unwrap(),
            passphrase,
        )
        .unwrap();
        let identity: age::x25519::Identity = std::str::from_utf8(&secret)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let recipient: age::x25519::Recipient = recipient_text.trim().parse().unwrap();
        assert_eq!(identity.to_public().to_string(), recipient.to_string());

        // A file encrypted to the recipient opens with the stored identity.
        let encryptor =
            age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                .unwrap();
        let mut encrypted = Vec::new();
        let mut writer = encryptor.wrap_output(&mut encrypted).unwrap();
        writer.write_all(b"invented backup bytes").unwrap();
        writer.finish().unwrap();
        let decryptor = age::Decryptor::new(&encrypted[..]).unwrap();
        let mut reader = decryptor
            .decrypt(std::iter::once(&identity as &dyn age::Identity))
            .unwrap();
        let mut decrypted = Vec::new();
        reader.read_to_end(&mut decrypted).unwrap();
        assert_eq!(decrypted, b"invented backup bytes");

        // The wrong passphrase does not open the identity file.
        assert!(
            decrypt_with_passphrase(
                &fs::read(dir.path().join("backup.key.age")).unwrap(),
                "wrong-passphrase"
            )
            .is_err()
        );

        // No overwrite, no short passphrase, no malformed recipient.
        assert!(write_backup_key(dir.path(), passphrase).is_err());
        let other = tempfile::tempdir().unwrap();
        assert!(write_backup_key(other.path(), "short").is_err());
        assert!(parse_backup_recipient("not-a-recipient").is_err());
        assert!(parse_backup_recipient("").is_err());
    }

    #[test]
    fn backup_key_can_be_added_to_an_existing_key_set() {
        let dir = tempfile::tempdir().unwrap();
        let (election_seed, signing_seed) = ([1_u8; 32], [2_u8; 32]);
        write_key_bundle(
            dir.path(),
            "invented-usb-passphrase",
            election_seed,
            signing_seed,
        )
        .unwrap();
        assert!(!dir.path().join("backup.recipient").exists());
        let fingerprint = write_backup_key(dir.path(), "invented-usb-passphrase").unwrap();
        let recipient = fs::read_to_string(dir.path().join("backup.recipient")).unwrap();
        assert_eq!(sha256_hex(recipient.trim().as_bytes()), fingerprint);
    }

    #[tokio::test]
    async fn signing_key_and_backup_recipient_import_from_the_key_files() {
        let usb_dir = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        let summary = generate_and_write_keys(usb_dir.path(), "invented-usb-passphrase").unwrap();

        let store = store::Store::open(data_dir.path()).await.unwrap();
        let eid = store
            .create_election("Keyed Event", "2026-11-01", store::ElectionScope::National)
            .await
            .unwrap();
        let signing_hex = fs::read_to_string(usb_dir.path().join("signing.pub")).unwrap();
        let signing = parse_public_key_hex(&signing_hex).unwrap();
        let signing_fp = store
            .import_signing_public_key(eid, &signing)
            .await
            .unwrap();
        assert_eq!(signing_fp, summary.signing_fingerprint);

        let recipient_text = fs::read_to_string(usb_dir.path().join("backup.recipient")).unwrap();
        let recipient = parse_backup_recipient(&recipient_text).unwrap();
        let backup_fp = store
            .import_backup_recipient(eid, &recipient)
            .await
            .unwrap();
        assert_eq!(backup_fp, summary.backup_fingerprint);
        assert_eq!(store.backup_recipient(eid).await.unwrap(), Some(recipient));
    }

    #[tokio::test]
    async fn auto_import_reads_the_public_files_from_the_key_dir() {
        let usb_dir = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        let summary = generate_and_write_keys(usb_dir.path(), "invented-usb-passphrase").unwrap();

        let store = store::Store::open(data_dir.path()).await.unwrap();
        let eid = store
            .create_election("Keyed Event", "2026-11-01", store::ElectionScope::National)
            .await
            .unwrap();

        // No key dir: nothing is imported.
        auto_import_public_keys(&store, eid, None).await;
        assert!(store.election_public_key(eid).await.unwrap().is_none());

        // An empty dir: still nothing.
        let empty = tempfile::tempdir().unwrap();
        auto_import_public_keys(&store, eid, Some(empty.path())).await;
        assert!(store.election_public_key(eid).await.unwrap().is_none());

        // The generated key files import all three public values.
        auto_import_public_keys(&store, eid, Some(usb_dir.path())).await;
        assert!(store.elections().await.unwrap()[0].has_public_key);
        assert!(store.signing_public_key_hex(eid).await.unwrap().is_some());
        assert!(store.backup_recipient(eid).await.unwrap().is_some());

        // A second run is a no-op and does not fail.
        auto_import_public_keys(&store, eid, Some(usb_dir.path())).await;
        assert_eq!(
            store.backup_recipient(eid).await.unwrap().as_deref(),
            Some(
                fs::read_to_string(usb_dir.path().join(BACKUP_RECIPIENT_FILE))
                    .unwrap()
                    .trim()
            )
        );
        assert_eq!(
            sha256_hex(&store.election_public_key(eid).await.unwrap().unwrap()),
            summary.election_fingerprint
        );
    }

    const FIXTURE_DIR: &str = "tests/fixtures";

    fn fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_DIR)
    }

    #[test]
    fn loaders_return_the_keys_behind_the_fixture_public_keys() {
        let dir = fixture_dir();
        let election = load_election_secret(&dir, FIXTURE_PASSPHRASE).unwrap();
        let election_pub =
            parse_public_key_hex(&fs::read_to_string(dir.join("election.pub")).unwrap()).unwrap();
        assert_eq!(election.public_key().as_bytes(), &election_pub);

        let signing = load_signing_key(&dir, FIXTURE_PASSPHRASE).unwrap();
        let signing_pub =
            parse_public_key_hex(&fs::read_to_string(dir.join("signing.pub")).unwrap()).unwrap();
        assert_eq!(signing.verifying_key().to_bytes(), signing_pub);
    }

    #[test]
    fn loaders_refuse_a_wrong_passphrase_without_echoing_it() {
        let dir = fixture_dir();
        let wrong = "wrong-invented-passphrase";
        let election = load_election_secret(&dir, wrong).err().unwrap();
        let signing = load_signing_key(&dir, wrong).err().unwrap();
        assert_eq!(election, KeyLoadError::Decrypt);
        assert_eq!(signing, KeyLoadError::Decrypt);
        for error in [election, signing] {
            assert!(!error.to_string().contains(wrong));
            assert!(!format!("{error:?}").contains(wrong));
            assert_eq!(error.reason(), "bad_passphrase");
        }
    }

    #[test]
    fn loaders_name_a_missing_key_file_and_a_short_key() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            load_election_secret(empty.path(), FIXTURE_PASSPHRASE)
                .err()
                .unwrap(),
            KeyLoadError::FileUnreadable(ELECTION_KEY_FILE)
        );
        assert_eq!(
            load_signing_key(empty.path(), FIXTURE_PASSPHRASE)
                .err()
                .unwrap(),
            KeyLoadError::FileUnreadable(SIGNING_KEY_FILE)
        );

        let short = tempfile::tempdir().unwrap();
        let encrypted = encrypt_with_passphrase(&[9_u8; 31], FIXTURE_PASSPHRASE).unwrap();
        fs::write(short.path().join(ELECTION_KEY_FILE), encrypted).unwrap();
        assert_eq!(
            load_election_secret(short.path(), FIXTURE_PASSPHRASE)
                .err()
                .unwrap(),
            KeyLoadError::BadLength
        );

        let garbage = tempfile::tempdir().unwrap();
        fs::write(garbage.path().join(SIGNING_KEY_FILE), b"not an age file").unwrap();
        assert_eq!(
            load_signing_key(garbage.path(), FIXTURE_PASSPHRASE)
                .err()
                .unwrap(),
            KeyLoadError::Decrypt
        );
    }
}
