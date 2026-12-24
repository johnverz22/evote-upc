//! Voter enrollment tickets, PIN hashing, device credentials, and voter sessions.
//!
//! See `docs/software-plan.md` section 5 and `docs/implementation-tasks.md` M4.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::http::{HeaderMap, HeaderValue, header};
use election_core::{audit::sha256_hex, domain::CivilDate};
use store::{DeviceRecord, PinAttemptResult, StagedCorrection, Store, StoreError};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

use crate::{limits::RateLimiters, web};

/// Cookie carrying the single-use enrollment ticket.
pub(crate) const ENROLL_COOKIE: &str = "evote_enroll";
/// Cookie carrying the persistent device credential secret.
pub(crate) const DEVICE_COOKIE: &str = "evote_device";
/// Cookie carrying the unlocked voting session token.
pub(crate) const VOTER_COOKIE: &str = "evote_voter";

/// Idle timeout for an enrollment ticket and an unlocked voter session: 15 minutes.
pub(crate) const IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Maximum lifetime of a device credential: 14 days from `enrolled_at`.
pub(crate) const DEVICE_MAX_AGE_SECS: i64 = 14 * 24 * 60 * 60;
/// Maximum wait time for a PIN hashing/verification slot before shedding load.
pub(crate) const PIN_HASH_WAIT: Duration = Duration::from_secs(3);
/// `Retry-After` seconds sent on 503 load shedding.
pub(crate) const PIN_BUSY_RETRY_AFTER: &str = "5";

/// Derives a coarse device label (at most 40 chars) from User-Agent without
/// ever storing the raw header.
pub(crate) fn device_label(user_agent: Option<&str>) -> String {
    let ua = user_agent.unwrap_or("");
    let label = if ua.contains("iPhone") {
        if ua.contains("CriOS") {
            "iPhone, Chrome"
        } else if ua.contains("FxiOS") {
            "iPhone, Firefox"
        } else {
            "iPhone, Safari"
        }
    } else if ua.contains("iPad") {
        "iPad, Safari"
    } else if ua.contains("Android") {
        if ua.contains("Firefox") {
            "Android, Firefox"
        } else {
            "Android, Chrome"
        }
    } else if ua.contains("Macintosh") {
        if ua.contains("Chrome") {
            "Mac, Chrome"
        } else if ua.contains("Firefox") {
            "Mac, Firefox"
        } else {
            "Mac, Safari"
        }
    } else if ua.contains("Windows") {
        if ua.contains("Edg") {
            "Windows, Edge"
        } else if ua.contains("Firefox") {
            "Windows, Firefox"
        } else {
            "Windows, Chrome"
        }
    } else if ua.contains("Linux") {
        "Linux, Browser"
    } else {
        "Other"
    };
    label.chars().take(40).collect()
}

// ---------------------------------------------------------------------------
// Enrollment tickets (in-memory, 15 min idle, single use, lost on restart)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct EnrollmentTicket {
    pub(crate) election_id: i64,
    pub(crate) voter_id: i64,
    pub(crate) birth_date: CivilDate,
    pub(crate) staged_corrections: Vec<StagedCorrection>,
    last_seen: Instant,
}

#[derive(Clone, Default)]
pub(crate) struct EnrollmentTicketStore {
    tickets: Arc<RwLock<HashMap<String, EnrollmentTicket>>>,
}

impl EnrollmentTicketStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn issue(&self, election_id: i64, voter_id: i64, birth_date: CivilDate) -> String {
        self.issue_at(election_id, voter_id, birth_date, Instant::now())
    }

    pub(crate) fn issue_at(
        &self,
        election_id: i64,
        voter_id: i64,
        birth_date: CivilDate,
        now: Instant,
    ) -> String {
        let token = web::new_token();
        let hash = sha256_hex(token.as_bytes());
        let mut map = self.tickets.write().expect("ticket lock poisoned");
        map.retain(|_, t| now.saturating_duration_since(t.last_seen) <= IDLE_TIMEOUT);
        map.insert(
            hash,
            EnrollmentTicket {
                election_id,
                voter_id,
                birth_date,
                staged_corrections: Vec::new(),
                last_seen: now,
            },
        );
        token
    }

    pub(crate) fn get(&self, token: &str) -> Option<EnrollmentTicket> {
        self.get_at(token, Instant::now())
    }

    pub(crate) fn get_at(&self, token: &str, now: Instant) -> Option<EnrollmentTicket> {
        if !web::is_valid_token(token) {
            return None;
        }
        let hash = sha256_hex(token.as_bytes());
        let mut map = self.tickets.write().expect("ticket lock poisoned");
        let ticket = map.get_mut(&hash)?;
        if now.saturating_duration_since(ticket.last_seen) > IDLE_TIMEOUT {
            map.remove(&hash);
            return None;
        }
        ticket.last_seen = now;
        Some(ticket.clone())
    }

    pub(crate) fn set_corrections(&self, token: &str, corrections: Vec<StagedCorrection>) -> bool {
        if !web::is_valid_token(token) {
            return false;
        }
        let hash = sha256_hex(token.as_bytes());
        let now = Instant::now();
        let mut map = self.tickets.write().expect("ticket lock poisoned");
        let Some(ticket) = map.get_mut(&hash) else {
            return false;
        };
        if now.saturating_duration_since(ticket.last_seen) > IDLE_TIMEOUT {
            map.remove(&hash);
            return false;
        }
        ticket.last_seen = now;
        ticket.staged_corrections = corrections;
        true
    }

    /// Consumes a ticket (single-use) and returns it if present and not expired.
    pub(crate) fn take(&self, token: &str) -> Option<EnrollmentTicket> {
        if !web::is_valid_token(token) {
            return None;
        }
        let hash = sha256_hex(token.as_bytes());
        let now = Instant::now();
        let mut map = self.tickets.write().expect("ticket lock poisoned");
        let ticket = map.remove(&hash)?;
        if now.saturating_duration_since(ticket.last_seen) > IDLE_TIMEOUT {
            return None;
        }
        Some(ticket)
    }
}

// ---------------------------------------------------------------------------
// PIN hashing (Argon2id + bounded concurrency semaphore with 3 s timeout)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PinHashBusy;

#[derive(Clone)]
pub(crate) struct PinHasher {
    semaphore: Arc<Semaphore>,
    wait_timeout: Duration,
}

impl Default for PinHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl PinHasher {
    pub(crate) fn new() -> Self {
        let permits = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(4);
        Self::with_permits(permits, PIN_HASH_WAIT)
    }

    pub(crate) fn with_permits(permits: usize, wait_timeout: Duration) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(permits.max(1))),
            wait_timeout,
        }
    }

    pub(crate) async fn hash_pin(&self, pin: &str) -> Result<String, PinHashBusy> {
        let permit =
            tokio::time::timeout(self.wait_timeout, self.semaphore.clone().acquire_owned())
                .await
                .map_err(|_| PinHashBusy)?
                .map_err(|_| PinHashBusy)?;

        let pin = pin.to_owned();
        let hashed = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            Argon2::default()
                .hash_password(pin.as_bytes())
                .map(|h| h.to_string())
                .map_err(|_| PinHashBusy)
        })
        .await
        .map_err(|_| PinHashBusy)??;
        Ok(hashed)
    }

    pub(crate) async fn verify_pin(
        &self,
        pin: &str,
        stored_hash: &str,
    ) -> Result<bool, PinHashBusy> {
        let permit =
            tokio::time::timeout(self.wait_timeout, self.semaphore.clone().acquire_owned())
                .await
                .map_err(|_| PinHashBusy)?
                .map_err(|_| PinHashBusy)?;

        let pin = pin.to_owned();
        let stored_hash = stored_hash.to_owned();
        let valid = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let Ok(parsed) = PasswordHash::new(&stored_hash) else {
                return false;
            };
            Argon2::default()
                .verify_password(pin.as_bytes(), &parsed)
                .is_ok()
        })
        .await
        .map_err(|_| PinHashBusy)?;
        Ok(valid)
    }
}

// ---------------------------------------------------------------------------
// CredentialStore trait and cookie implementation
// ---------------------------------------------------------------------------

/// Abstraction over where the 256-bit device secret lives on the client.
pub(crate) trait CredentialStore: Send + Sync {
    fn read(&self, headers: &HeaderMap) -> Option<String>;
    fn issue(&self, secret: &str) -> Option<HeaderValue>;
    fn clear(&self) -> Option<HeaderValue>;
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CookieCredentialStore;

impl CredentialStore for CookieCredentialStore {
    fn read(&self, headers: &HeaderMap) -> Option<String> {
        web::cookie_value(headers, DEVICE_COOKIE).filter(|t| web::is_valid_token(t))
    }

    fn issue(&self, secret: &str) -> Option<HeaderValue> {
        web::set_cookie_header(DEVICE_COOKIE, secret)
    }

    fn clear(&self) -> Option<HeaderValue> {
        web::clear_cookie_header(DEVICE_COOKIE)
    }
}

pub(crate) fn set_cookie(headers: &mut HeaderMap, value: Option<HeaderValue>) {
    if let Some(val) = value {
        headers.append(header::SET_COOKIE, val);
    }
}

// ---------------------------------------------------------------------------
// Device authentication (sealed outcome, 14-day cap, election binding)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DeviceAuthOutcome {
    Valid(DeviceRecord),
    PendingApproval(DeviceRecord),
    Locked(DeviceRecord),
    Revoked,
    Expired,
    WrongElection,
    Unknown,
}

pub(crate) fn now_unix_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    )
    .unwrap_or(0)
}

/// Parses `YYYY-MM-DDTHH:MM:SS(.fff)Z` into Unix epoch seconds.
pub(crate) fn parse_iso_utc_unix_secs(iso: &str) -> Option<i64> {
    let (date_part, time_part) = iso.strip_suffix('Z')?.split_once('T')?;
    let mut d = date_part.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() {
        return None;
    }
    let time_no_frac = time_part.split('.').next()?;
    let mut t = time_no_frac.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next()?.parse().ok()?;
    if t.next().is_some() || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    CivilDate::new(
        u16::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    )?;

    // Howard Hinnant's civil-from-days inverse (days since 1970-01-01).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

pub(crate) async fn authenticate_device(
    store: &Store,
    live_election_id: Option<i64>,
    secret: Option<&str>,
    now_secs: i64,
) -> Result<DeviceAuthOutcome, StoreError> {
    let Some(secret) = secret.filter(|s| web::is_valid_token(s)) else {
        return Ok(DeviceAuthOutcome::Unknown);
    };
    let hash = sha256_hex(secret.as_bytes());
    let Some(device) = store.device_by_token_hash(&hash).await? else {
        return Ok(DeviceAuthOutcome::Unknown);
    };
    let Some(live_id) = live_election_id else {
        return Ok(DeviceAuthOutcome::WrongElection);
    };
    if device.election_id != live_id {
        return Ok(DeviceAuthOutcome::WrongElection);
    }
    if device.status == "revoked" {
        return Ok(DeviceAuthOutcome::Revoked);
    }
    let Some(enrolled_secs) = parse_iso_utc_unix_secs(&device.enrolled_at) else {
        return Ok(DeviceAuthOutcome::Expired);
    };
    if now_secs.saturating_sub(enrolled_secs) > DEVICE_MAX_AGE_SECS {
        return Ok(DeviceAuthOutcome::Expired);
    }
    if device.status == "pending_approval" {
        return Ok(DeviceAuthOutcome::PendingApproval(device));
    }
    if device.locked_at.is_some() {
        return Ok(DeviceAuthOutcome::Locked(device));
    }
    if device.status != "active" {
        return Ok(DeviceAuthOutcome::Unknown);
    }
    Ok(DeviceAuthOutcome::Valid(device))
}

// ---------------------------------------------------------------------------
// Per-device single-flight lock + unlock_attempt service function
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub(crate) struct PerDeviceLocks {
    locks: Arc<Mutex<HashMap<i64, Arc<AsyncMutex<()>>>>>,
}

impl PerDeviceLocks {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn lock_for(&self, device_id: i64) -> Arc<AsyncMutex<()>> {
        let mut map = self.locks.lock().expect("device lock map poisoned");
        map.entry(device_id)
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum UnlockOutcome {
    Unlocked,
    WrongPin { failed_attempts: i64, locked: bool },
    Locked,
    NotActive,
    Revoked,
    RateLimited(Duration),
    Busy,
}

/// Serializes PIN verification per device, refuses locked/non-active devices
/// before touching the Argon2id hasher, applies PIN rate limits, and records
/// the attempt in the store.
pub(crate) async fn unlock_attempt(
    store: &Store,
    hasher: &PinHasher,
    limits: &RateLimiters,
    device_locks: &PerDeviceLocks,
    device_id: i64,
    client_ip: &str,
    pin: &str,
) -> Result<UnlockOutcome, StoreError> {
    let lock = device_locks.lock_for(device_id);
    let _guard = lock.lock().await;

    let Some(device) = store.device_by_id(device_id).await? else {
        return Ok(UnlockOutcome::NotActive);
    };
    if device.status == "revoked" {
        return Ok(UnlockOutcome::Revoked);
    }
    if device.status != "active" {
        return Ok(UnlockOutcome::NotActive);
    }
    if device.locked_at.is_some() {
        return Ok(UnlockOutcome::Locked);
    }

    let voter_key = device.voter_id.to_string();
    let now = Instant::now();
    if let Err(retry_after) = limits.check_pin_at(&voter_key, client_ip, now) {
        return Ok(UnlockOutcome::RateLimited(retry_after));
    }

    let valid = match hasher.verify_pin(pin, &device.pin_hash).await {
        Ok(v) => v,
        Err(PinHashBusy) => return Ok(UnlockOutcome::Busy),
    };

    if !valid {
        limits.record_pin_failure_at(&voter_key, client_ip, now);
    }

    match store.record_pin_attempt(device.id, valid).await {
        Ok(PinAttemptResult::Unlocked) => Ok(UnlockOutcome::Unlocked),
        Ok(PinAttemptResult::WrongPin {
            failed_attempts,
            locked,
        }) => Ok(UnlockOutcome::WrongPin {
            failed_attempts,
            locked,
        }),
        Err(StoreError::DeviceLocked) => Ok(UnlockOutcome::Locked),
        Err(StoreError::DeviceRevoked) => Ok(UnlockOutcome::Revoked),
        Err(StoreError::DeviceState | StoreError::DeviceNotFound) => Ok(UnlockOutcome::NotActive),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// VoterSessionStore (unlocked voting session, 15 min idle, bound to device)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct VoterSession {
    pub(crate) device_id: i64,
    #[allow(dead_code)]
    pub(crate) voter_id: i64,
    #[allow(dead_code)]
    pub(crate) election_id: i64,
    /// The position session this unlock is bound to (M5 decision 15).
    pub(crate) position_session_id: i64,
    last_seen: Instant,
}

#[derive(Clone, Default)]
pub(crate) struct VoterSessionStore {
    sessions: Arc<RwLock<HashMap<String, VoterSession>>>,
}

impl VoterSessionStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn create(
        &self,
        device_id: i64,
        voter_id: i64,
        election_id: i64,
        position_session_id: i64,
        previous_token: Option<&str>,
    ) -> String {
        self.create_at(
            device_id,
            voter_id,
            election_id,
            position_session_id,
            previous_token,
            Instant::now(),
        )
    }

    pub(crate) fn create_at(
        &self,
        device_id: i64,
        voter_id: i64,
        election_id: i64,
        position_session_id: i64,
        previous_token: Option<&str>,
        now: Instant,
    ) -> String {
        let token = web::new_token();
        let hash = sha256_hex(token.as_bytes());
        let mut map = self.sessions.write().expect("voter session lock poisoned");
        map.retain(|_, s| now.saturating_duration_since(s.last_seen) <= IDLE_TIMEOUT);
        if let Some(prev) = previous_token.filter(|t| web::is_valid_token(t)) {
            map.remove(&sha256_hex(prev.as_bytes()));
        }
        map.insert(
            hash,
            VoterSession {
                device_id,
                voter_id,
                election_id,
                position_session_id,
                last_seen: now,
            },
        );
        token
    }

    pub(crate) fn authenticate(&self, token: &str, device_id: i64) -> Option<VoterSession> {
        self.authenticate_at(token, device_id, Instant::now())
    }

    pub(crate) fn authenticate_at(
        &self,
        token: &str,
        device_id: i64,
        now: Instant,
    ) -> Option<VoterSession> {
        if !web::is_valid_token(token) {
            return None;
        }
        let hash = sha256_hex(token.as_bytes());
        let mut map = self.sessions.write().expect("voter session lock poisoned");
        let session = map.get_mut(&hash)?;
        if now.saturating_duration_since(session.last_seen) > IDLE_TIMEOUT
            || session.device_id != device_id
        {
            if now.saturating_duration_since(session.last_seen) > IDLE_TIMEOUT {
                map.remove(&hash);
            }
            return None;
        }
        session.last_seen = now;
        Some(session.clone())
    }

    /// Like [`Self::authenticate`], without counting as activity, so that a
    /// page polling its status cannot keep an unlock alive.
    pub(crate) fn peek(&self, token: &str, device_id: i64) -> Option<VoterSession> {
        if !web::is_valid_token(token) {
            return None;
        }
        let map = self.sessions.read().expect("voter session lock poisoned");
        map.get(&sha256_hex(token.as_bytes()))
            .filter(|s| s.device_id == device_id && s.last_seen.elapsed() <= IDLE_TIMEOUT)
            .cloned()
    }

    pub(crate) fn remove(&self, token: &str) {
        if !web::is_valid_token(token) {
            return;
        }
        let mut map = self.sessions.write().expect("voter session lock poisoned");
        map.remove(&sha256_hex(token.as_bytes()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_label_strips_raw_user_agent() {
        assert_eq!(
            device_label(Some(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1"
            )),
            "iPhone, Safari"
        );
        assert_eq!(
            device_label(Some(
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/120.0.0.0 Mobile Safari/537.36"
            )),
            "Android, Chrome"
        );
        assert_eq!(device_label(Some("curl/8.0")), "Other");
        assert_eq!(device_label(None), "Other");
    }

    #[tokio::test]
    async fn pin_hasher_round_trip_and_load_shedding() {
        let hasher = PinHasher::new();
        let hash = hasher.hash_pin("4829").await.unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(hasher.verify_pin("4829", &hash).await.unwrap());
        assert!(!hasher.verify_pin("9051", &hash).await.unwrap());
        assert!(!hasher.verify_pin("4829", "not-a-phc-string").await.unwrap());

        // Load shedding when semaphore permits are held past wait_timeout.
        let tight = PinHasher::with_permits(1, Duration::from_millis(20));
        let _held = tight.semaphore.clone().acquire_owned().await.unwrap();
        assert_eq!(tight.hash_pin("4829").await, Err(PinHashBusy));
    }

    #[test]
    fn voter_session_idle_expiry_rotation_and_device_binding() {
        let store = VoterSessionStore::new();
        let t0 = Instant::now();
        let tok1 = store.create_at(10, 100, 1, 7, None, t0);
        assert!(store.authenticate_at(&tok1, 10, t0).is_some());
        // Session never works with another device.
        assert!(store.authenticate_at(&tok1, 11, t0).is_none());

        // Rotation invalidates tok1.
        let tok2 = store.create_at(10, 100, 1, 7, Some(&tok1), t0);
        assert_ne!(tok1, tok2);
        assert!(store.authenticate_at(&tok1, 10, t0).is_none());
        assert!(store.authenticate_at(&tok2, 10, t0).is_some());

        // Idle expiry after 15 minutes.
        assert!(
            store
                .authenticate_at(&tok2, 10, t0 + IDLE_TIMEOUT + Duration::from_secs(1))
                .is_none()
        );
    }
}
