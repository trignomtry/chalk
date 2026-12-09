//! Exponential backoff with jitter.

use std::time::Duration;

/// Shape of a backoff sequence.
#[derive(Debug, Clone)]
pub struct BackoffConfig {
    /// The first delay (before jitter).
    pub base: Duration,
    /// No delay is ever longer than this.
    pub cap: Duration,
}

impl BackoffConfig {
    /// Network and server trouble: 0.5 s growing to about 30 s.
    pub fn standard() -> Self {
        Self { base: Duration::from_millis(500), cap: Duration::from_secs(30) }
    }

    /// "Your account may not use this": check again in a minute, then every ten.
    pub fn long() -> Self {
        Self { base: Duration::from_secs(60), cap: Duration::from_secs(600) }
    }
}

impl Default for BackoffConfig {
    fn default() -> Self {
        Self::standard()
    }
}

/// A backoff sequence: each failure waits longer (doubling, capped), with *equal jitter* so a
/// crowd of agents does not come back at the same instant. [`reset`](Self::reset) after a success.
#[derive(Debug, Clone)]
pub struct Backoff {
    config: BackoffConfig,
    attempt: u32,
}

impl Backoff {
    pub fn new(config: BackoffConfig) -> Self {
        Self { config, attempt: 0 }
    }

    /// Failures since the last reset.
    pub fn attempts(&self) -> u32 {
        self.attempt
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    /// The range the next delay will fall in: `[max/2, max]` where `max = min(cap, base * 2^n)`.
    pub fn bounds(&self) -> (Duration, Duration) {
        bounds(&self.config, self.attempt)
    }

    /// The next delay, jittered; counts as one more failure.
    pub fn next_delay(&mut self) -> Duration {
        let unit = random_unit();
        self.next_delay_with(unit)
    }

    /// [`next_delay`](Self::next_delay) with the random fraction (`0.0..=1.0`) supplied, for tests.
    pub fn next_delay_with(&mut self, unit: f64) -> Duration {
        let (lo, hi) = bounds(&self.config, self.attempt);
        self.attempt = self.attempt.saturating_add(1);
        let unit = unit.clamp(0.0, 1.0);
        lo + hi.saturating_sub(lo).mul_f64(unit)
    }
}

fn bounds(config: &BackoffConfig, attempt: u32) -> (Duration, Duration) {
    let factor = 1u64.checked_shl(attempt.min(30)).unwrap_or(u64::MAX);
    let max = config
        .base
        .checked_mul(factor.min(u32::MAX as u64) as u32)
        .unwrap_or(config.cap)
        .min(config.cap);
    (max / 2, max)
}

fn random_unit() -> f64 {
    let mut buf = [0u8; 4];
    if getrandom::fill(&mut buf).is_err() {
        return 0.5;
    }
    f64::from(u32::from_le_bytes(buf)) / f64::from(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_double_up_to_the_cap_and_reset_on_success() {
        let mut b = Backoff::new(BackoffConfig { base: Duration::from_millis(100), cap: Duration::from_millis(1000) });
        // With the top of the jitter range the sequence is exactly base * 2^n, capped.
        let seq: Vec<u128> = (0..6).map(|_| b.next_delay_with(1.0).as_millis()).collect();
        assert_eq!(seq, vec![100, 200, 400, 800, 1000, 1000]);
        assert_eq!(b.attempts(), 6);
        b.reset();
        assert_eq!(b.next_delay_with(1.0).as_millis(), 100);
        // The bottom of the range is half of the maximum: never zero, never a hot loop.
        let mut b = Backoff::new(BackoffConfig { base: Duration::from_millis(100), cap: Duration::from_millis(1000) });
        assert_eq!(b.next_delay_with(0.0).as_millis(), 50);
    }

    #[test]
    fn random_delays_stay_inside_the_bounds() {
        let mut b = Backoff::new(BackoffConfig::standard());
        for _ in 0..40 {
            let (lo, hi) = b.bounds();
            let d = b.next_delay();
            assert!(d >= lo && d <= hi, "{d:?} not in {lo:?}..{hi:?}");
            assert!(d <= Duration::from_secs(30));
        }
    }
}
