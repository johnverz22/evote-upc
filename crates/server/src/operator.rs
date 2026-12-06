//! Operator credentials: Argon2id password hashing.
//!
//! See `docs/software-plan.md` section 2.1. The hash comes from an established
//! crate; nothing here implements cryptography. TOTP is deferred (plan section 2);
//! the account has no second factor for now.

use anyhow::{anyhow, ensure};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};

/// Shortest accepted operator password, in characters.
pub const MIN_PASSWORD_CHARS: usize = 12;

/// A new operator account, ready to store.
#[derive(Debug)]
pub struct NewOperator {
    pub username: String,
    /// Argon2id PHC string.
    pub password_hash: String,
}

impl NewOperator {
    /// Validates the username and password and hashes the password.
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
        Ok(Self {
            username: username.to_owned(),
            password_hash: hash_password(password)?,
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

#[cfg(test)]
mod tests {
    use super::{NewOperator, hash_password, verify_password};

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
    fn new_operator_trims_the_username_and_hashes_the_password() {
        let operator = NewOperator::generate(" admin ", "long enough password").unwrap();
        assert_eq!(operator.username, "admin");
        assert!(operator.password_hash.starts_with("$argon2id$"));
        assert!(verify_password(
            "long enough password",
            &operator.password_hash
        ));
    }
}
