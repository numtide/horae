//! Harvest's request limits per account, shared by every client in the
//! process (research R-1): 100 general requests per 15 seconds and 100 Reports
//! API requests per 15 minutes. Each bucket keeps a margin of ten for a person
//! using Harvest's own API tools at the same time.
//!
//! A 429 makes the whole account wait for its `Retry-After`, so the requests
//! of other jobs do not run into the same refusal; [`wait_until`] tells the
//! status page how long that wait lasts.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

/// Which of Harvest's two limits a request counts against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    General,
    Reports,
}

impl Bucket {
    /// The Reports API lives under `/v2/reports/`.
    pub fn of(path: &str) -> Self {
        if path.contains("/reports/") {
            Self::Reports
        } else {
            Self::General
        }
    }
}

/// One sliding window: at most `capacity` requests in any `window`.
struct Window {
    capacity: usize,
    window: Duration,
    sent: VecDeque<Instant>,
}

impl Window {
    fn new(capacity: usize, window: Duration) -> Self {
        Self {
            capacity,
            window,
            sent: VecDeque::with_capacity(capacity),
        }
    }

    /// How long until another request fits, zero when one fits now.
    fn delay(&mut self, now: Instant) -> Duration {
        while self
            .sent
            .front()
            .is_some_and(|sent| now.duration_since(*sent) >= self.window)
        {
            self.sent.pop_front();
        }
        match self.sent.front() {
            Some(oldest) if self.sent.len() >= self.capacity => {
                self.window.saturating_sub(now.duration_since(*oldest))
            }
            _ => Duration::ZERO,
        }
    }
}

struct State {
    general: Window,
    reports: Window,
    /// Set by a 429: no request of the account goes out before it.
    paused_until: Option<Instant>,
    /// Harvest's clock minus ours, from the last response's `Date` header.
    skew_secs: Option<i64>,
}

/// The limits of one Harvest account.
pub struct Limiter {
    state: Mutex<State>,
}

impl Limiter {
    pub fn new(general: (usize, Duration), reports: (usize, Duration)) -> Self {
        Self {
            state: Mutex::new(State {
                general: Window::new(general.0, general.1),
                reports: Window::new(reports.0, reports.1),
                paused_until: None,
                skew_secs: None,
            }),
        }
    }

    /// Harvest's limits less the margin.
    pub fn harvest() -> Self {
        Self::new(
            (90, Duration::from_secs(15)),
            (90, Duration::from_secs(15 * 60)),
        )
    }

    /// Takes a slot in `bucket`, waiting for one in steps of at most 100 ms so
    /// a cancellation is noticed. The slot is taken before the request goes
    /// out, so two threads never both see the last one free.
    pub fn acquire(&self, bucket: Bucket, cancelled: &impl Fn() -> bool) -> anyhow::Result<()> {
        loop {
            anyhow::ensure!(!cancelled(), "Harvest import cancelled");
            let delay = {
                let mut state = self.lock();
                let now = Instant::now();
                let paused = state
                    .paused_until
                    .map_or(Duration::ZERO, |until| until.saturating_duration_since(now));
                let window = match bucket {
                    Bucket::General => &mut state.general,
                    Bucket::Reports => &mut state.reports,
                };
                let delay = paused.max(window.delay(now));
                if delay.is_zero() {
                    window.sent.push_back(now);
                    return Ok(());
                }
                delay
            };
            std::thread::sleep(delay.min(Duration::from_millis(100)));
        }
    }

    /// Holds every request of the account back for `delay` (a 429's
    /// `Retry-After`), or longer if an earlier pause ends later.
    pub fn pause(&self, delay: Duration) {
        let until = Instant::now() + delay;
        let mut state = self.lock();
        state.paused_until = Some(state.paused_until.map_or(until, |old| old.max(until)));
    }

    /// When the current pause ends, if one is running.
    pub fn paused_until(&self) -> Option<DateTime<Utc>> {
        let until = self.lock().paused_until?;
        let remaining = until.checked_duration_since(Instant::now())?;
        Some(Utc::now() + chrono::Duration::from_std(remaining).ok()?)
    }

    /// Notes the `Date` header of a response.
    pub fn note_date(&self, header: Option<&str>) {
        if let Some(date) = header.and_then(|value| DateTime::parse_from_rfc2822(value).ok()) {
            self.lock().skew_secs = Some((date.with_timezone(&Utc) - Utc::now()).num_seconds());
        }
    }

    pub fn clock_skew_secs(&self) -> Option<i64> {
        self.lock().skew_secs
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A panic while holding the lock leaves plain counters behind.
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// The process's limiters, one per Harvest account id.
#[derive(Clone, Default)]
pub struct Limiters(Arc<Mutex<HashMap<String, Arc<Limiter>>>>);

impl Limiters {
    /// The process-wide set every production client shares.
    pub fn shared() -> Self {
        static SHARED: OnceLock<Limiters> = OnceLock::new();
        SHARED.get_or_init(Self::default).clone()
    }

    pub fn account(&self, account: &str) -> Arc<Limiter> {
        let mut accounts = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        accounts
            .entry(account.to_owned())
            .or_insert_with(|| Arc::new(Limiter::harvest()))
            .clone()
    }

    #[cfg(test)]
    pub(super) fn insert(&self, account: &str, limiter: Arc<Limiter>) {
        let mut accounts = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        accounts.insert(account.to_owned(), limiter);
    }

    fn known(&self, account: &str) -> Option<Arc<Limiter>> {
        let accounts = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        accounts.get(account).cloned()
    }
}

/// When the account's current 429 pause ends, for the status page.
pub fn wait_until(account: &str) -> Option<DateTime<Utc>> {
    Limiters::shared().known(account)?.paused_until()
}

/// Harvest's clock minus Horae's, from the account's last response.
pub fn clock_skew_secs(account: &str) -> Option<i64> {
    Limiters::shared().known(account)?.clock_skew_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_window_waits_for_its_oldest_request_to_leave() {
        let limiter = Limiter::new(
            (3, Duration::from_millis(300)),
            (1, Duration::from_secs(60)),
        );
        let started = Instant::now();
        for _ in 0..3 {
            limiter.acquire(Bucket::General, &|| false).unwrap();
        }
        assert!(started.elapsed() < Duration::from_millis(100));
        limiter.acquire(Bucket::General, &|| false).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(300));
    }

    #[test]
    fn reports_count_against_their_own_window() {
        let limiter = Limiter::new((1, Duration::from_secs(60)), (1, Duration::from_secs(60)));
        limiter.acquire(Bucket::General, &|| false).unwrap();
        let started = Instant::now();
        limiter.acquire(Bucket::Reports, &|| false).unwrap();
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(Bucket::of("/v2/reports/time/clients"), Bucket::Reports);
        assert_eq!(Bucket::of("/v2/time_entries"), Bucket::General);
    }

    #[test]
    fn harvests_limits_keep_a_margin_of_ten() {
        let limiter = Limiter::harvest();
        let mut state = limiter.lock();
        assert_eq!(
            (state.general.capacity, state.general.window),
            (90, Duration::from_secs(15))
        );
        assert_eq!(
            (state.reports.capacity, state.reports.window),
            (90, Duration::from_secs(900))
        );
        assert!(state.general.delay(Instant::now()).is_zero());
    }

    #[test]
    fn a_pause_holds_every_bucket_and_reports_when_it_ends() {
        let limiter = Limiter::harvest();
        assert_eq!(limiter.paused_until(), None);
        limiter.pause(Duration::from_millis(300));
        let until = limiter.paused_until().unwrap();
        assert!(until > Utc::now() && until <= Utc::now() + chrono::Duration::seconds(1));
        let started = Instant::now();
        limiter.acquire(Bucket::Reports, &|| false).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(250));
        assert_eq!(limiter.paused_until(), None);
    }

    #[test]
    fn a_cancelled_wait_gives_up() {
        let limiter = Limiter::harvest();
        limiter.pause(Duration::from_secs(60));
        assert!(limiter.acquire(Bucket::General, &|| true).is_err());
    }

    #[test]
    fn the_date_header_gives_the_clock_skew() {
        let limiter = Limiter::harvest();
        let ahead = (Utc::now() + chrono::Duration::seconds(180)).to_rfc2822();
        limiter.note_date(Some(&ahead));
        assert!((179..=181).contains(&limiter.clock_skew_secs().unwrap()));
        limiter.note_date(Some("not a date"));
        assert!(limiter.clock_skew_secs().is_some());
    }
}
