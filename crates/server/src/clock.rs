//! Injectable clocks, so tests can drive time.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// A clock that never goes backwards. Session deadlines use only this.
pub trait MonotonicClock: Send + Sync {
    /// Milliseconds since an arbitrary fixed origin.
    fn now_ms(&self) -> u64;
}

/// The host's UTC clock, used for display and sanity checks.
pub trait WallClock: Send + Sync {
    /// Milliseconds since the Unix epoch.
    fn unix_ms(&self) -> i64;
}

/// The clocks of the running host.
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MonotonicClock for SystemClock {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl WallClock for SystemClock {
    fn unix_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
            .unwrap_or(0)
    }
}

/// Clocks that move only when told to.
pub struct ManualClock {
    monotonic: AtomicU64,
    wall: AtomicI64,
}

impl ManualClock {
    /// Starts the wall clock one hour ahead of the host, so that audit entries
    /// written during a test are never later than it.
    #[must_use]
    pub fn new() -> Self {
        Self {
            monotonic: AtomicU64::new(0),
            wall: AtomicI64::new(SystemClock::new().unix_ms() + 3_600_000),
        }
    }

    /// Moves both clocks forward together.
    pub fn advance_ms(&self, ms: u64) {
        self.monotonic.fetch_add(ms, Ordering::SeqCst);
        self.wall
            .fetch_add(i64::try_from(ms).unwrap_or(i64::MAX), Ordering::SeqCst);
    }

    /// Sets the wall clock alone, as an operator or a time jump would.
    pub fn set_unix_ms(&self, unix_ms: i64) {
        self.wall.store(unix_ms, Ordering::SeqCst);
    }
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MonotonicClock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.monotonic.load(Ordering::SeqCst)
    }
}

impl WallClock for ManualClock {
    fn unix_ms(&self) -> i64 {
        self.wall.load(Ordering::SeqCst)
    }
}

/// The pair of clocks the server runs on.
#[derive(Clone)]
pub struct Clocks {
    pub monotonic: Arc<dyn MonotonicClock>,
    pub wall: Arc<dyn WallClock>,
}

impl Clocks {
    /// The host clocks.
    #[must_use]
    pub fn system() -> Self {
        let clock = Arc::new(SystemClock::new());
        Self {
            monotonic: clock.clone(),
            wall: clock,
        }
    }

    /// Clocks driven through the returned handle.
    #[must_use]
    pub fn manual() -> (Self, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::new());
        let clocks = Self {
            monotonic: clock.clone(),
            wall: clock.clone(),
        };
        (clocks, clock)
    }
}
