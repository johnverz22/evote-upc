//! Operator credentials: Argon2id password hashing and TOTP.
//!
//! See `docs/software-plan.md` section 2.1. Both primitives come from
//! established crates; nothing here implements cryptography.

use anyhow::{Context, anyhow, ensure};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use totp_rs::{Builder, Secret, Totp};

/// Shortest accepted operator password, in characters.
pub const MIN_PASSWORD_CHARS: usize = 12;
const TOTP_SECRET_BYTES: usize = 20;
const TOTP_ISSUER: &str = "eVote UPC";

/// A new operator account, ready to store and to show once to the operator.
#[derive(Debug)]
pub struct NewOperator {
    pub username: String,
    /// Argon2id PHC string.
    pub password_hash: String,
    /// Raw TOTP secret as stored in `operator.totp_secret`.
    pub totp_secret: Vec<u8>,
    /// The secret in base32, for typing into an authenticator.
    pub totp_base32: String,
    /// The `otpauth://` URI for an authenticator that scans or imports it.
    pub totp_url: String,
}

impl NewOperator {
    /// Validates the username and password and generates the account's TOTP secret.
    ///
    /// # Errors
    ///
    /// Fails on an empty username, a username containing `:`, a short password,
    /// or when the random source or the hasher fails.
    pub fn generate(username: &str, password: &str) -> anyhow::Result<Self> {
        let username = username.trim();
        ensure!(!username.is_empty(), "the username is empty");
        ensure!(!username.contains(':'), "the username cannot contain ':'");
        ensure!(
            password.chars().count() >= MIN_PASSWORD_CHARS,
            "the password needs at least {MIN_PASSWORD_CHARS} characters"
        );
        let mut secret = vec![0u8; TOTP_SECRET_BYTES];
        getrandom::fill(&mut secret).map_err(|error| anyhow!("no random source: {error}"))?;
        let totp = build_totp(&secret, username)?;
        Ok(Self {
            username: username.to_owned(),
            password_hash: hash_password(password)?,
            totp_base32: Secret::from(secret.clone()).to_base32(),
            totp_url: totp
                .to_url()
                .map_err(|error| anyhow!("cannot build the otpauth URI: {error}"))?,
            totp_secret: secret,
        })
    }
}

/// Hashes a password with Argon2id and a random salt.
///
/// # Errors
///
/// Fails when the random source or the hasher fails.
pub fn hash_password(password: &str) -> anyhow::Result<String> {
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|error| anyhow!("cannot hash the password: {error}"))?;
    Ok(hash.to_string())
}

/// Checks a password against a stored PHC string. A malformed hash never matches.
#[must_use]
pub fn verify_password(password: &str, stored_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn build_totp(secret: &[u8], username: &str) -> anyhow::Result<Totp> {
    Builder::new()
        .with_secret(secret.to_vec())
        .with_account_name(username)
        .with_issuer(Some(TOTP_ISSUER))
        .build()
        .map_err(|error| anyhow!("invalid TOTP settings: {error}"))
        .context("cannot build the TOTP")
}

/// Checks a six-digit code at `unix_time` (seconds) and returns the matched
/// 30-second time step. The caller must remember the step and refuse it a
/// second time, because a code is valid once.
#[must_use]
pub fn check_totp(secret: &[u8], username: &str, code: &str, unix_time: u64) -> Option<u64> {
    build_totp(secret, username).ok()?.check(code, unix_time)
}

#[cfg(test)]
pub(crate) fn generate_totp(secret: &[u8], username: &str, unix_time: u64) -> String {
    build_totp(secret, username)
        .expect("valid test TOTP")
        .generate(unix_time)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{NewOperator, build_totp, check_totp, hash_password, verify_password};

    #[test]
    fn password_round_trip_and_wrong_password() {
        let hash = hash_password("correct horse battery").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password("correct horse battery", &hash));
        assert!(!verify_password("correct horse batterz", &hash));
        assert!(!verify_password("anything", "not a hash"));
    }

    #[test]
    fn same_password_gets_different_salts() {
        let a = hash_password("correct horse battery").unwrap();
        let b = hash_password("correct horse battery").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn new_operator_validates_input() {
        assert!(NewOperator::generate("", "long enough password").is_err());
        assert!(NewOperator::generate("a:b", "long enough password").is_err());
        assert!(NewOperator::generate("admin", "short").is_err());
    }

    #[test]
    fn new_operator_has_matching_secret_and_uri() {
        let operator = NewOperator::generate(" admin ", "long enough password").unwrap();
        assert_eq!(operator.username, "admin");
        assert_eq!(operator.totp_secret.len(), 20);
        assert!(operator.totp_url.starts_with("otpauth://totp/"));
        assert!(operator.totp_url.contains(&operator.totp_base32));
        assert!(verify_password(
            "long enough password",
            &operator.password_hash
        ));
    }

    #[test]
    fn totp_accepts_the_current_code_once_per_step_and_returns_the_step() {
        let secret = [7u8; 20];
        let totp = build_totp(&secret, "admin").unwrap();
        let now = 1_700_000_000;
        let code = totp.generate(now).to_string();
        let step = check_totp(&secret, "admin", &code, now).unwrap();
        assert_eq!(step, now / 30);
        assert_eq!(check_totp(&secret, "admin", &code, now + 300), None);
        assert_eq!(check_totp(&secret, "admin", "000000", now), None);
        assert_eq!(check_totp(&secret, "admin", "abc", now), None);
    }
}
