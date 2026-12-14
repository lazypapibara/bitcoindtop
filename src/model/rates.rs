//! Rates from successive readings: initial sync speed and ETA, and network traffic.
//! Ported from the original's `sync.py` and `network.py`.
//!
//! Both keep samples over a rolling window, start over when a counter goes backwards (the node
//! restarted or reindexed, or the clock jumped) and hold at most 1024 samples, whatever the
//! window, so their memory is bounded. Time is passed in as seconds, so tests use made-up times.

use std::collections::VecDeque;

/// The most samples either keeps.
const MAX_SAMPLES: usize = 1024;

/// Initial sync speed and the time to completion.
///
/// The ETA extrapolates the verification progress, which Core estimates from transaction counts,
/// rather than block height: early blocks are tiny and recent ones full, so a block-based estimate
/// would be far too optimistic.
#[derive(Clone, Debug)]
pub struct SyncRate {
    /// Seconds of samples kept.
    window: f64,
    /// The shortest span a rate is computed over.
    min_span: f64,
    /// `(time, height, progress)`, oldest first.
    samples: VecDeque<(f64, u64, f64)>,
}

impl Default for SyncRate {
    /// A two-minute window, rates from five seconds of samples.
    fn default() -> Self {
        Self::new(120.0, 5.0)
    }
}

impl SyncRate {
    /// A rate over `window` seconds, computed once samples span `min_span` seconds.
    pub fn new(window: f64, min_span: f64) -> Self {
        Self { window, min_span, samples: VecDeque::new() }
    }

    /// Adds a reading at `now` of `height` and `progress` (0 to 1).
    pub fn add(&mut self, now: f64, height: u64, progress: f64) {
        if self.samples.back().is_some_and(|&(t, h, _)| height < h || now <= t) {
            self.samples.clear();
        }
        self.samples.push_back((now, height, progress));
        while self.samples.len() > 2
            && (self.samples.len() > MAX_SAMPLES
                || self.samples.get(1).is_some_and(|&(t, _, _)| now - t >= self.window))
        {
            self.samples.pop_front();
        }
    }

    /// `(seconds, blocks, progress)` between the oldest and newest sample, once long enough.
    fn span(&self) -> Option<(f64, f64, f64)> {
        let (&(t0, h0, p0), &(t1, h1, p1)) = (self.samples.front()?, self.samples.back()?);
        (t1 - t0 >= self.min_span && self.samples.len() >= 2).then(|| (t1 - t0, h1.saturating_sub(h0) as f64, p1 - p0))
    }

    /// Blocks per second, once there is enough to tell.
    pub fn blocks_per_second(&self) -> Option<f64> {
        self.span().map(|(seconds, blocks, _)| blocks / seconds)
    }

    /// Seconds to completion, while progress is moving.
    pub fn eta_seconds(&self) -> Option<f64> {
        let (seconds, _, progress) = self.span()?;
        if progress <= 0.0 {
            return None;
        }
        let latest = self.samples.back()?.2;
        Some((1.0 - latest).max(0.0) * seconds / progress)
    }
}

/// Receive and send rates from `getnettotals` counters over a short window.
#[derive(Clone, Debug)]
pub struct TrafficRate {
    /// Seconds of samples kept.
    window: f64,
    /// `(time, received, sent)`, oldest first.
    samples: VecDeque<(f64, u64, u64)>,
}

impl Default for TrafficRate {
    /// A ten-second window.
    fn default() -> Self {
        Self::new(10.0)
    }
}

impl TrafficRate {
    /// A rate over `window` seconds.
    pub fn new(window: f64) -> Self {
        Self { window, samples: VecDeque::new() }
    }

    /// Adds a reading at `now` of the total bytes received and sent. Either total going down means
    /// the counters restarted, with the node: the window starts over.
    pub fn add(&mut self, now: f64, received: u64, sent: u64) {
        if self.samples.back().is_some_and(|&(t, r, s)| received < r || sent < s || now <= t) {
            self.samples.clear();
        }
        self.samples.push_back((now, received, sent));
        while self.samples.len() > 2
            && (self.samples.len() > MAX_SAMPLES
                || self.samples.get(1).is_some_and(|&(t, _, _)| now - t >= self.window))
        {
            self.samples.pop_front();
        }
    }

    /// `(received, sent)` in bytes per second, once there are two samples.
    pub fn rates(&self) -> Option<(f64, f64)> {
        if self.samples.len() < 2 {
            return None;
        }
        let (&(t0, r0, s0), &(t1, r1, s1)) = (self.samples.front()?, self.samples.back()?);
        let seconds = t1 - t0;
        Some((r1.saturating_sub(r0) as f64 / seconds, s1.saturating_sub(s0) as f64 / seconds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `test_no_estimate_until_samples_span_long_enough`.
    #[test]
    fn sync_needs_a_span() {
        let mut rate = SyncRate::new(120.0, 5.0);
        assert_eq!(rate.blocks_per_second(), None);
        rate.add(0.0, 100, 0.10);
        rate.add(4.0, 140, 0.11);
        assert_eq!((rate.blocks_per_second(), rate.eta_seconds()), (None, None));
        rate.add(5.0, 150, 0.12);
        assert_eq!(rate.blocks_per_second(), Some(10.0));
    }

    /// `test_eta_extrapolates_verification_progress_not_blocks`.
    #[test]
    fn sync_eta_from_progress() {
        let mut rate = SyncRate::default();
        rate.add(0.0, 100_000, 0.20);
        rate.add(100.0, 110_000, 0.30);
        assert_eq!(rate.blocks_per_second(), Some(100.0));
        assert!((rate.eta_seconds().unwrap() - 700.0).abs() < 1e-6);
    }

    /// `test_window_keeps_only_recent_samples`.
    #[test]
    fn sync_window() {
        let mut rate = SyncRate::new(60.0, 5.0);
        rate.add(0.0, 0, 0.0);
        rate.add(10.0, 10_000, 0.1);
        for t in (20..200_u32).step_by(10) {
            rate.add(f64::from(t), 10_000 + u64::from(t - 10) * 2, 0.1 + f64::from(t - 10) * 0.001);
        }
        assert!((rate.blocks_per_second().unwrap() - 2.0).abs() < 1e-9);
    }

    /// `test_stalled_progress_has_no_eta` and `test_height_going_backwards_starts_over`.
    #[test]
    fn sync_stalls_and_restarts() {
        let mut rate = SyncRate::default();
        rate.add(0.0, 100, 0.5);
        rate.add(60.0, 100, 0.5);
        assert_eq!((rate.blocks_per_second(), rate.eta_seconds()), (Some(0.0), None));

        let mut rate = SyncRate::default();
        rate.add(0.0, 100_000, 0.5);
        rate.add(60.0, 50, 0.0);
        assert_eq!(rate.blocks_per_second(), None);
        rate.add(120.0, 6_050, 0.01);
        assert_eq!(rate.blocks_per_second(), Some(100.0));
    }

    /// `test_needs_two_samples`, `test_rolling_window` and `test_counter_reset_starts_over`.
    #[test]
    fn traffic() {
        let mut rate = TrafficRate::default();
        assert_eq!(rate.rates(), None);
        rate.add(0.0, 1000, 500);
        assert_eq!(rate.rates(), None);
        rate.add(2.0, 5000, 700);
        assert_eq!(rate.rates(), Some((2000.0, 100.0)));

        let mut rate = TrafficRate::new(10.0);
        rate.add(0.0, 0, 0);
        rate.add(1.0, 1_000_000, 0);
        for t in 2..30_u64 {
            rate.add(t as f64, 1_000_000 + (t - 1) * 100, 0);
        }
        assert!((rate.rates().unwrap().0 - 100.0).abs() < 1e-9);

        let mut rate = TrafficRate::default();
        rate.add(0.0, 10_000, 10_000);
        rate.add(5.0, 50, 20);
        assert_eq!(rate.rates(), None);

        // Only the sent total went down: a restart all the same.
        let mut rate = TrafficRate::default();
        rate.add(0.0, 10_000, 10_000);
        rate.add(1.0, 20_000, 50);
        assert_eq!(rate.rates(), None);
        rate.add(2.0, 20_100, 150);
        assert_eq!(rate.rates(), Some((100.0, 100.0)));
    }

    /// Memory stays bounded however many samples arrive within the window.
    #[test]
    fn bounded() {
        let mut rate = TrafficRate::new(1e12);
        for t in 0..5000_u64 {
            rate.add(t as f64, t, t);
        }
        assert!(rate.samples.len() <= MAX_SAMPLES);
    }
}
