//! In-memory operator session store.
//!
//! See `docs/software-plan.md` section 2.1:
//! - Random 256-bit session ID in an HttpOnly, SameSite=Strict cookie; only its
//!   SHA-256 hash is stored.
//! - Idle timeout 15 minutes, absolute cap 4 hours, measured on a monotonic clock.
//! - Session ID is rotated at sign-in. (The fresh-TOTP step-up and its rotation are
//!   deferred; plan section 2.)
//! - All operator sessions end on server restart.

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use election_core::audit::sha256_hex;

use crate::web;

/// Name of the operator session cookie.
pub(crate) const SESSION_COOKIE: &str = "evote_session";
/// Idle timeout for an operator session: 15 minutes.
pub(crate) const IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Absolute lifetime cap for an operator session: 4 hours.
pub(crate) const ABSOLUTE_CAP: Duration = Duration::from_secs(4 * 60 * 60);

#[derive(Clone, Debug)]
struct OperatorSession {
    username: String,
    created_at: Instant,
    last_seen: Instant,
}

impl OperatorSession {
    fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_seen) > IDLE_TIMEOUT
            || now.saturating_duration_since(self.created_at) > ABSOLUTE_CAP
    }
}

/// Authenticated operator context attached to requests that pass the guard.
#[derive(Clone, Debug)]
pub(crate) struct AuthenticatedOperator {
    pub(crate) username: String,
    pub(crate) token: String,
}

/// In-memory store of active operator sessions, keyed by the SHA-256 hash of
/// the 256-bit session token.
#[derive(Clone, Default)]
pub(crate) struct SessionStore {
    sessions: Arc<RwLock<HashMap<String, OperatorSession>>>,
}

impl SessionStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Creates a new session (rotating out `previous_token` if present) and
    /// returns the raw 256-bit token for the cookie.
    pub(crate) fn create(&self, username: &str, previous_token: Option<&str>) -> String {
        self.create_at(username, previous_token, Instant::now())
    }

    pub(crate) fn create_at(
        &self,
        username: &str,
        previous_token: Option<&str>,
        now: Instant,
    ) -> String {
        let token = web::new_token();
        let hash = hash_token(&token);
        let mut sessions = self.sessions.write().expect("session lock poisoned");
        sessions.retain(|_, session| !session.is_expired(now));
        if let Some(prev) = previous_token.filter(|t| web::is_valid_token(t)) {
            sessions.remove(&hash_token(prev));
        }
        sessions.insert(
            hash,
            OperatorSession {
                username: username.to_owned(),
                created_at: now,
                last_seen: now,
            },
        );
        token
    }

    /// Validates a token, enforces idle and absolute timeouts, updates
    /// `last_seen`, and returns the operator's username.
    pub(crate) fn authenticate(&self, token: &str) -> Option<String> {
        self.authenticate_at(token, Instant::now())
    }

    pub(crate) fn authenticate_at(&self, token: &str, now: Instant) -> Option<String> {
        if !web::is_valid_token(token) {
            return None;
        }
        let hash = hash_token(token);
        let mut sessions = self.sessions.write().expect("session lock poisoned");
        let session = sessions.get_mut(&hash)?;
        if session.is_expired(now) {
            sessions.remove(&hash);
            return None;
        }
        session.last_seen = now;
        Some(session.username.clone())
    }

    /// Removes a session on logout.
    pub(crate) fn remove(&self, token: &str) {
        if !web::is_valid_token(token) {
            return;
        }
        let mut sessions = self.sessions.write().expect("session lock poisoned");
        sessions.remove(&hash_token(token));
    }

    #[cfg(test)]
    pub(crate) fn contains_raw_token(&self, token: &str) -> bool {
        self.sessions
            .read()
            .expect("session lock poisoned")
            .contains_key(token)
    }
}

fn hash_token(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{ABSOLUTE_CAP, IDLE_TIMEOUT, SessionStore};

    #[test]
    fn session_is_keyed_by_hash_and_rotates_on_login() {
        let store = SessionStore::new();
        let now = Instant::now();
        let first = store.create_at("admin", None, now);
        assert!(!store.contains_raw_token(&first));
        assert_eq!(store.authenticate_at(&first, now).as_deref(), Some("admin"));

        let second = store.create_at("admin", Some(&first), now);
        assert_ne!(first, second);
        assert_eq!(store.authenticate_at(&first, now), None);
        assert_eq!(
            store.authenticate_at(&second, now).as_deref(),
            Some("admin")
        );
    }

    #[test]
    fn idle_timeout_and_absolute_cap_expire_session() {
        let store = SessionStore::new();
        let start = Instant::now();
        let token = store.create_at("admin", None, start);

        // Activity before 15 minutes keeps the session alive.
        let active = start + IDLE_TIMEOUT - Duration::from_secs(1);
        assert_eq!(
            store.authenticate_at(&token, active).as_deref(),
            Some("admin")
        );

        // 15 minutes + 1s of idle expires it.
        let idle_expired = active + IDLE_TIMEOUT + Duration::from_secs(1);
        assert_eq!(store.authenticate_at(&token, idle_expired), None);

        // Even with constant activity, 4 hours + 1s expires it.
        let token2 = store.create_at("admin", None, start);
        let mut cursor = start;
        while cursor - start < ABSOLUTE_CAP {
            cursor += Duration::from_secs(10 * 60);
            if cursor - start <= ABSOLUTE_CAP {
                assert_eq!(
                    store.authenticate_at(&token2, cursor).as_deref(),
                    Some("admin")
                );
            }
        }
        assert_eq!(
            store.authenticate_at(&token2, start + ABSOLUTE_CAP + Duration::from_secs(1)),
            None
        );
    }
}
