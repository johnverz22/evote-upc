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

/// Documented scrypt log2 work factor (`N = 2^18`) for `election.key.age` and
/// `signing.key.age`.
pub const AGE_SCRYPT_WORK_FACTOR: u8 = 18;

/// Summary of generated key files written to the offline output directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneratedKeySummary {
    pub election_fingerprint: String,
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

    write_key_bundle(output_dir, passphrase, election_seed, signing_seed)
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
}
