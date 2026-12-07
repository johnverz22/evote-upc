//! In-memory sliding-window rate limiters with cool-off.
//!
//! See `docs/implementation-tasks.md` M4 decisions 3 and 4, and
//! `docs/software-plan.md` section 5.2.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Maximum number of distinct keys tracked by any single limiter.
pub(crate) const MAX_KEYS: usize = 20_000;

/// Match, per IP: 10 failures in 10 min, cool-off 10 min.
pub(crate) const MATCH_IP_MAX: usize = 10;
pub(crate) const MATCH_IP_WINDOW: Duration = Duration::from_secs(10 * 60);
pub(crate) const MATCH_IP_COOL_OFF: Duration = Duration::from_secs(10 * 60);

/// Match, per license number (SHA-256 of normalized input): 5 in 15 min, cool-off 15 min.
pub(crate) const MATCH_LICENSE_MAX: usize = 5;
pub(crate) const MATCH_LICENSE_WINDOW: Duration = Duration::from_secs(15 * 60);
pub(crate) const MATCH_LICENSE_COOL_OFF: Duration = Duration::from_secs(15 * 60);

/// Match, global: 100 in 60 s, cool-off 60 s.
pub(crate) const MATCH_GLOBAL_MAX: usize = 100;
pub(crate) const MATCH_GLOBAL_WINDOW: Duration = Duration::from_secs(60);
pub(crate) const MATCH_GLOBAL_COOL_OFF: Duration = Duration::from_secs(60);

/// PIN, per voter: 10 in 15 min, cool-off 15 min.
pub(crate) const PIN_VOTER_MAX: usize = 10;
pub(crate) const PIN_VOTER_WINDOW: Duration = Duration::from_secs(15 * 60);
pub(crate) const PIN_VOTER_COOL_OFF: Duration = Duration::from_secs(15 * 60);

/// PIN, per IP: 20 in 10 min, cool-off 10 min.
pub(crate) const PIN_IP_MAX: usize = 20;
pub(crate) const PIN_IP_WINDOW: Duration = Duration::from_secs(10 * 60);
pub(crate) const PIN_IP_COOL_OFF: Duration = Duration::from_secs(10 * 60);

/// PIN, global: 200 in 60 s, cool-off 60 s.
pub(crate) const PIN_GLOBAL_MAX: usize = 200;
pub(crate) const PIN_GLOBAL_WINDOW: Duration = Duration::from_secs(60);
pub(crate) const PIN_GLOBAL_COOL_OFF: Duration = Duration::from_secs(60);

#[derive(Default)]
struct KeyState {
    failures: VecDeque<Instant>,
    blocked_until: Option<Instant>,
}

impl KeyState {
    fn prune(&mut self, window: Duration, now: Instant) {
        while let Some(&front) = self.failures.front() {
            if now.saturating_duration_since(front) >= window {
                self.failures.pop_front();
            } else {
                break;
            }
        }
        if let Some(until) = self.blocked_until
            && now >= until
        {
            self.blocked_until = None;
        }
    }

    fn is_expired(&mut self, window: Duration, now: Instant) -> bool {
        self.prune(window, now);
        self.blocked_until.is_none() && self.failures.is_empty()
    }
}

/// Sliding-window failure counter with cool-off and a bounded key table.
#[derive(Clone)]
pub struct SlidingWindowLimiter {
    max_failures: usize,
    window: Duration,
    cool_off: Duration,
    max_keys: usize,
    state: Arc<Mutex<HashMap<String, KeyState>>>,
}

impl SlidingWindowLimiter {
    pub(crate) fn new(max_failures: usize, window: Duration, cool_off: Duration) -> Self {
        Self::with_capacity(max_failures, window, cool_off, MAX_KEYS)
    }

    pub(crate) fn with_capacity(
        max_failures: usize,
        window: Duration,
        cool_off: Duration,
        max_keys: usize,
    ) -> Self {
        Self {
            max_failures,
            window,
            cool_off,
            max_keys,
            state: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns `Ok(())` if `key` is allowed, or `Err(retry_after)` if blocked or
    /// if the table is at capacity with no expired keys to evict (fail closed).
    pub(crate) fn check_at(&self, key: &str, now: Instant) -> Result<(), Duration> {
        let mut map = self.state.lock().expect("rate limiter lock poisoned");
        if let Some(entry) = map.get_mut(key) {
            entry.prune(self.window, now);
            if let Some(until) = entry.blocked_until {
                return Err(until.saturating_duration_since(now));
            }
            return Ok(());
        }
        if map.len() >= self.max_keys {
            map.retain(|_, entry| !entry.is_expired(self.window, now));
            if map.len() >= self.max_keys {
                return Err(self.cool_off);
            }
        }
        Ok(())
    }

    /// Records a failed attempt for `key`. Successes never call this and never
    /// clear existing counters.
    pub(crate) fn record_failure_at(&self, key: &str, now: Instant) {
        let mut map = self.state.lock().expect("rate limiter lock poisoned");
        if !map.contains_key(key) && map.len() >= self.max_keys {
            map.retain(|_, entry| !entry.is_expired(self.window, now));
            if map.len() >= self.max_keys {
                return;
            }
        }
        let entry = map.entry(key.to_owned()).or_default();
        entry.prune(self.window, now);
        entry.failures.push_back(now);
        if entry.failures.len() >= self.max_failures {
            entry.blocked_until = Some(now + self.cool_off);
            entry.failures.clear();
        }
    }
}

/// All in-memory rate limiters for enrollment match and PIN verification.
#[derive(Clone)]
pub(crate) struct RateLimiters {
    pub(crate) match_ip: SlidingWindowLimiter,
    pub(crate) match_license: SlidingWindowLimiter,
    pub(crate) match_global: SlidingWindowLimiter,
    pub(crate) pin_voter: SlidingWindowLimiter,
    pub(crate) pin_ip: SlidingWindowLimiter,
    pub(crate) pin_global: SlidingWindowLimiter,
}

impl Default for RateLimiters {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimiters {
    pub(crate) fn new() -> Self {
        Self {
            match_ip: SlidingWindowLimiter::new(MATCH_IP_MAX, MATCH_IP_WINDOW, MATCH_IP_COOL_OFF),
            match_license: SlidingWindowLimiter::new(
                MATCH_LICENSE_MAX,
                MATCH_LICENSE_WINDOW,
                MATCH_LICENSE_COOL_OFF,
            ),
            match_global: SlidingWindowLimiter::with_capacity(
                MATCH_GLOBAL_MAX,
                MATCH_GLOBAL_WINDOW,
                MATCH_GLOBAL_COOL_OFF,
                1,
            ),
            pin_voter: SlidingWindowLimiter::new(
                PIN_VOTER_MAX,
                PIN_VOTER_WINDOW,
                PIN_VOTER_COOL_OFF,
            ),
            pin_ip: SlidingWindowLimiter::new(PIN_IP_MAX, PIN_IP_WINDOW, PIN_IP_COOL_OFF),
            pin_global: SlidingWindowLimiter::with_capacity(
                PIN_GLOBAL_MAX,
                PIN_GLOBAL_WINDOW,
                PIN_GLOBAL_COOL_OFF,
                1,
            ),
        }
    }

    pub(crate) fn check_match_at(
        &self,
        ip: &str,
        license_hash: &str,
        now: Instant,
    ) -> Result<(), Duration> {
        let mut retry: Option<Duration> = None;
        for res in [
            self.match_global.check_at("global", now),
            self.match_ip.check_at(ip, now),
            self.match_license.check_at(license_hash, now),
        ] {
            if let Err(d) = res {
                retry = Some(retry.map_or(d, |cur| cur.max(d)));
            }
        }
        match retry {
            Some(d) => Err(d),
            None => Ok(()),
        }
    }

    pub(crate) fn record_match_failure_at(&self, ip: &str, license_hash: &str, now: Instant) {
        self.match_ip.record_failure_at(ip, now);
        self.match_license.record_failure_at(license_hash, now);
        self.match_global.record_failure_at("global", now);
    }

    pub(crate) fn check_pin_at(
        &self,
        voter_key: &str,
        ip: &str,
        now: Instant,
    ) -> Result<(), Duration> {
        let mut retry: Option<Duration> = None;
        for res in [
            self.pin_global.check_at("global", now),
            self.pin_ip.check_at(ip, now),
            self.pin_voter.check_at(voter_key, now),
        ] {
            if let Err(d) = res {
                retry = Some(retry.map_or(d, |cur| cur.max(d)));
            }
        }
        match retry {
            Some(d) => Err(d),
            None => Ok(()),
        }
    }

    pub(crate) fn record_pin_failure_at(&self, voter_key: &str, ip: &str, now: Instant) {
        self.pin_voter.record_failure_at(voter_key, now);
        self.pin_ip.record_failure_at(ip, now);
        self.pin_global.record_failure_at("global", now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_cool_off_and_window_aging() {
        let limiter =
            SlidingWindowLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        let t0 = Instant::now();

        assert!(limiter.check_at("k", t0).is_ok());
        limiter.record_failure_at("k", t0);
        limiter.record_failure_at("k", t0 + Duration::from_secs(10));
        assert!(limiter.check_at("k", t0 + Duration::from_secs(20)).is_ok());

        // Third failure within window triggers cool-off.
        limiter.record_failure_at("k", t0 + Duration::from_secs(20));
        let err = limiter
            .check_at("k", t0 + Duration::from_secs(20))
            .unwrap_err();
        assert_eq!(err, Duration::from_secs(120));

        // Still blocked before cool-off ends.
        assert!(
            limiter
                .check_at("k", t0 + Duration::from_secs(139))
                .is_err()
        );

        // Cool-off ends on time.
        assert!(limiter.check_at("k", t0 + Duration::from_secs(140)).is_ok());

        // Window aging: two failures spaced more than 60s apart do not trip 3-in-60s.
        let t1 = t0 + Duration::from_secs(200);
        limiter.record_failure_at("k", t1);
        limiter.record_failure_at("k", t1 + Duration::from_secs(30));
        limiter.record_failure_at("k", t1 + Duration::from_secs(65));
        assert!(limiter.check_at("k", t1 + Duration::from_secs(65)).is_ok());
    }

    #[test]
    fn memory_cap_evicts_expired_and_fails_closed_when_full() {
        let limiter = SlidingWindowLimiter::with_capacity(
            5,
            Duration::from_secs(60),
            Duration::from_secs(30),
            2,
        );
        let t0 = Instant::now();

        limiter.record_failure_at("a", t0);
        limiter.record_failure_at("b", t0);

        // At capacity with active keys: new key fails closed.
        assert_eq!(
            limiter.check_at("c", t0 + Duration::from_secs(10)),
            Err(Duration::from_secs(30))
        );

        // Once window expires, old keys are evicted and new key is allowed.
        assert!(limiter.check_at("c", t0 + Duration::from_secs(61)).is_ok());
    }
}

/// Receipt-check requests allowed per window, shared by the inclusion-code
/// and receipt-stamp lookups (M7 decision 14): one budget, so neither lookup
/// can be used to probe faster than the other.
pub(crate) const RECEIPT_CHECK_MAX: usize = 120;
pub(crate) const RECEIPT_CHECK_WINDOW: Duration = Duration::from_secs(60);

/// A sliding-window request counter for endpoints that must be cheap to
/// refuse: every call counts, whether it matched or not.
#[derive(Clone)]
pub(crate) struct RequestLimiter {
    max: usize,
    window: Duration,
    hits: Arc<Mutex<VecDeque<Instant>>>,
}

impl RequestLimiter {
    pub(crate) fn new(max: usize, window: Duration) -> Self {
        Self {
            max,
            window,
            hits: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// Counts one request. `Ok(())` while under the limit; `Err(wait)` when
    /// the window is full, `wait` until the oldest hit leaves it.
    pub(crate) fn hit(&self, now: Instant) -> Result<(), Duration> {
        let mut hits = self.hits.lock().expect("rate limiter lock poisoned");
        while hits
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= self.window)
        {
            hits.pop_front();
        }
        if hits.len() >= self.max {
            let oldest = *hits.front().expect("a full window has a front");
            return Err(self.window.saturating_sub(now.duration_since(oldest)));
        }
        hits.push_back(now);
        Ok(())
    }
}

#[cfg(test)]
mod request_limiter_tests {
    use super::*;

    #[test]
    fn the_121st_request_in_a_minute_is_refused() {
        let limiter = RequestLimiter::new(RECEIPT_CHECK_MAX, RECEIPT_CHECK_WINDOW);
        let t0 = Instant::now();
        for _ in 0..RECEIPT_CHECK_MAX {
            assert!(limiter.hit(t0).is_ok());
        }
        assert!(limiter.hit(t0 + Duration::from_secs(1)).is_err());
        // A minute later every hit has left the window.
        assert!(limiter.hit(t0 + Duration::from_secs(61)).is_ok());
    }

    #[test]
    fn a_small_window_admits_again_quickly() {
        let limiter = RequestLimiter::new(2, Duration::from_millis(50));
        let t0 = Instant::now();
        assert!(limiter.hit(t0).is_ok());
        assert!(limiter.hit(t0).is_ok());
        assert!(limiter.hit(t0).is_err());
        std::thread::sleep(Duration::from_millis(60));
        assert!(limiter.hit(Instant::now()).is_ok());
    }
}
