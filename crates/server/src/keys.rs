//! Offline key generation (`server keygen`) and `age` passphrase encryption
//! (docs/software-plan.md section 9.1).

use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use age::secrecy::SecretString;
use anyhow::{Context, bail};
use ed25519_dalek::SigningKey;
use election_core::audit::sha256_hex;
use zeroize::Zeroizing;

/// Documented scrypt log2 work factor (`N = 2^18`) for `signing.key.age`.
pub const AGE_SCRYPT_WORK_FACTOR: u8 = 18;

/// Summary of generated key files written to the offline output directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneratedKeySummary {
    pub signing_fingerprint: String,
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

/// Generates an Ed25519 signing key pair, writing the encrypted private key and
/// plain public key and fingerprint files to `output_dir`. Ballot keys are not
/// made here: the server makes one per position session.
pub fn generate_and_write_keys(
    output_dir: &Path,
    passphrase: &str,
) -> anyhow::Result<GeneratedKeySummary> {
    if passphrase.chars().count() < 12 {
        bail!("passphrase must be at least 12 characters");
    }
    fs::create_dir_all(output_dir)
        .with_context(|| format!("cannot create {}", output_dir.display()))?;

    let names = ["signing.key.age", "signing.pub", "signing.fingerprint"];
    for name in names {
        let path = output_dir.join(name);
        if path.exists() {
            bail!("refusing to overwrite existing key file {}", path.display());
        }
    }

    let mut signing_seed = [0u8; 32];
    getrandom::fill(&mut signing_seed).context("failed to generate signing key randomness")?;

    write_key_bundle(output_dir, passphrase, signing_seed)
}

/// Public key file name `generate_and_write_keys` writes next to the
/// encrypted private key.
pub const SIGNING_PUB_FILE: &str = "signing.pub";

/// Imports `signing.pub` from `key_dir` for `election_id` if it is not already
/// stored. Only the public file is read; the encrypted private key is never
/// touched.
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
}

pub(crate) fn write_key_bundle(
    output_dir: &Path,
    passphrase: &str,
    signing_seed: [u8; 32],
) -> anyhow::Result<GeneratedKeySummary> {
    let signing_key = SigningKey::from_bytes(&signing_seed);
    let signing_pub = signing_key.verifying_key();
    let signing_pub_bytes = signing_pub.as_bytes();
    let signing_fingerprint = sha256_hex(signing_pub_bytes);

    let signing_age = encrypt_with_passphrase(&signing_seed, passphrase)?;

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
        signing_fingerprint,
    })
}

/// Parses a 64-character hex public key (as stored in `signing.pub`).
pub fn parse_public_key_hex(raw: &str) -> anyhow::Result<[u8; 32]> {
    let trimmed = raw.trim();
    let bytes = hex::decode(trimmed).context("public key must be valid hex")?;
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("public key must be 32 bytes (64 hex characters)"))?;
    Ok(array)
}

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
    fn fixture_round_trip_decrypts_the_invented_key() {
        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let signing_age = fs::read(fixture_dir.join("signing.key.age")).unwrap();
        let signing_pub_hex = fs::read_to_string(fixture_dir.join("signing.pub")).unwrap();
        let signing_fp = fs::read_to_string(fixture_dir.join("signing.fingerprint")).unwrap();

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
        let signing_age = fs::read(fixture_dir.join("signing.key.age")).unwrap();
        assert!(decrypt_with_passphrase(&signing_age, "wrong-passphrase").is_err());
    }

    #[test]
    fn keygen_writes_the_signing_files_only() {
        let usb_dir = tempfile::tempdir().unwrap();
        generate_and_write_keys(usb_dir.path(), "invented-usb-passphrase").unwrap();
        let mut names: Vec<String> = fs::read_dir(usb_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["signing.fingerprint", "signing.key.age", "signing.pub"]
        );
    }

    #[tokio::test]
    async fn signing_key_imports_from_the_key_files() {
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
        assert!(store.signing_public_key_hex(eid).await.unwrap().is_none());

        // An empty dir: still nothing.
        let empty = tempfile::tempdir().unwrap();
        auto_import_public_keys(&store, eid, Some(empty.path())).await;
        assert!(store.signing_public_key_hex(eid).await.unwrap().is_none());

        // The generated key file imports the public value.
        auto_import_public_keys(&store, eid, Some(usb_dir.path())).await;
        let imported = store.signing_public_key_hex(eid).await.unwrap().unwrap();

        // A second run is a no-op and does not fail.
        auto_import_public_keys(&store, eid, Some(usb_dir.path())).await;
        assert_eq!(
            store.signing_public_key_hex(eid).await.unwrap(),
            Some(imported.clone())
        );
        assert_eq!(
            sha256_hex(&hex::decode(imported).unwrap()),
            summary.signing_fingerprint
        );
    }

    const FIXTURE_DIR: &str = "tests/fixtures";

    fn fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_DIR)
    }

    #[test]
    fn the_loader_returns_the_key_behind_the_fixture_public_key() {
        let dir = fixture_dir();
        let signing = load_signing_key(&dir, FIXTURE_PASSPHRASE).unwrap();
        let signing_pub =
            parse_public_key_hex(&fs::read_to_string(dir.join("signing.pub")).unwrap()).unwrap();
        assert_eq!(signing.verifying_key().to_bytes(), signing_pub);
    }

    #[test]
    fn the_loader_refuses_a_wrong_passphrase_without_echoing_it() {
        let wrong = "wrong-invented-passphrase";
        let error = load_signing_key(&fixture_dir(), wrong).err().unwrap();
        assert_eq!(error, KeyLoadError::Decrypt);
        assert!(!error.to_string().contains(wrong));
        assert!(!format!("{error:?}").contains(wrong));
        assert_eq!(error.reason(), "bad_passphrase");
    }

    #[test]
    fn the_loader_names_a_missing_key_file_and_a_short_key() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            load_signing_key(empty.path(), FIXTURE_PASSPHRASE)
                .err()
                .unwrap(),
            KeyLoadError::FileUnreadable(SIGNING_KEY_FILE)
        );

        let short = tempfile::tempdir().unwrap();
        let encrypted = encrypt_with_passphrase(&[9_u8; 31], FIXTURE_PASSPHRASE).unwrap();
        fs::write(short.path().join(SIGNING_KEY_FILE), encrypted).unwrap();
        assert_eq!(
            load_signing_key(short.path(), FIXTURE_PASSPHRASE)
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
