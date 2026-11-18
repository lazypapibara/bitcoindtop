//! Session histories for the graphs: bounded rings of timed readings, never written to disk.
//!
//! Each reading keeps when it was made, on the session clock ([`crate::time::session`]). A graph
//! asks for its points at a step, the interval it is drawn at: readings are gathered by the
//! multiple of the step nearest their time, averaged where several share one and held where none
//! does. So a graph drawn at a new interval shows the same history on the new scale, however often
//! the interval changed and back, and readings made at an old interval keep their place in time.

use std::collections::VecDeque;

/// The most points a graph draws: two per cell of the widest supported window, 240 columns.
pub const SAMPLES: usize = 480;

/// How many readings a history keeps unless told otherwise: twice [`SAMPLES`], so a graph drawn at
/// a longer interval than its readings were made at still finds a good part of them.
pub const KEPT: usize = 2 * SAMPLES;

/// The last readings of something, oldest first, each with its time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    /// When each reading was made, seconds on the session clock, and its value; oldest first.
    readings: VecDeque<(f64, f64)>,
    /// How many readings it keeps; 0 for [`KEPT`].
    capacity: usize,
}

impl History {
    /// A history that keeps `capacity` readings.
    pub fn with_capacity(capacity: usize) -> Self {
        Self { readings: VecDeque::new(), capacity }
    }

    /// Adds `value`, read at `at` seconds on the session clock, dropping the oldest once full.
    /// Values that aren't finite are kept as 0; a time before the last reading's counts as that one.
    pub fn push(&mut self, at: f64, value: f64) {
        let capacity = if self.capacity == 0 { KEPT } else { self.capacity };
        while self.readings.len() >= capacity {
            self.readings.pop_front();
        }
        let last = self.readings.back().map_or(f64::NEG_INFINITY, |&(time, _)| time);
        let at = if at.is_finite() { at.max(last) } else { last.max(0.0) };
        self.readings.push_back((at, if value.is_finite() { value } else { 0.0 }));
    }

    /// Up to `count` points `step` seconds apart, oldest first, ending at the newest reading's
    /// step, or at `now`'s once no reading has come for two steps. Each point is the mean of the
    /// readings nearest its step, or the point before it when none is; points before the first
    /// reading are left out, so a short history gives fewer points.
    pub fn series(&self, step: f64, count: usize, now: f64) -> Vec<f64> {
        let Some(&(newest, _)) = self.readings.back() else { return Vec::new() };
        if count == 0 || step.is_nan() || step <= 0.0 || step.is_infinite() {
            return Vec::new();
        }
        let slot = |time: f64| (time / step).round();
        let end = if now > newest + 2.0 * step { slot(now) } else { slot(newest) };
        let first = end - (count as f64 - 1.0);
        // Sums and counts by point, and the value held from before the first point.
        let mut sums = vec![(0.0, 0_u32); count];
        let mut held: Option<f64> = None;
        for &(time, value) in &self.readings {
            let at = slot(time);
            if at < first {
                held = Some(value);
            } else if at <= end {
                let index = index_of(at - first);
                if let Some(sum) = sums.get_mut(index) {
                    sum.0 += value;
                    sum.1 = sum.1.saturating_add(1);
                }
            }
        }
        let mut points = Vec::with_capacity(count);
        for (sum, readings) in sums {
            let point = if readings > 0 { Some(sum / f64::from(readings)) } else { held };
            if let Some(value) = point {
                points.push(value);
                held = Some(value);
            }
        }
        points
    }

    /// The last value.
    pub fn last(&self) -> Option<f64> {
        self.readings.back().map(|&(_, value)| value)
    }

    /// How many readings it holds.
    pub fn len(&self) -> usize {
        self.readings.len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.readings.is_empty()
    }
}

/// A point's place in a series from a whole, non-negative number of steps.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a whole number of steps below the count")]
fn index_of(steps: f64) -> usize {
    steps.max(0.0) as usize
}

/// The largest of `points`, or 0.
pub fn peak(points: &[f64]) -> f64 {
    points.iter().copied().fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A history of `values` read every `every` seconds from 0.
    fn read(values: &[f64], every: f64) -> History {
        let mut history = History::default();
        for (i, &value) in values.iter().enumerate() {
            history.push(i as f64 * every, value);
        }
        history
    }

    /// The ring keeps the newest readings; values that aren't finite count as 0.
    #[test]
    fn bounded() {
        let mut history = History::default();
        assert!(history.is_empty());
        for i in 0..(KEPT + 10) {
            history.push(i as f64, i as f64);
        }
        assert_eq!(history.len(), KEPT);
        assert_eq!(history.last(), Some((KEPT + 9) as f64));
        history.push(f64::NAN, f64::NAN);
        assert_eq!(history.last(), Some(0.0));
        let mut small = History::with_capacity(3);
        for i in 0..10 {
            small.push(f64::from(i), f64::from(i));
        }
        assert_eq!(small.series(1.0, 10, 9.0), [7.0, 8.0, 9.0]);
    }

    /// At the interval the readings were made at, the points are the readings, the last `count`.
    #[test]
    fn same_step() {
        let history = read(&[1.0, 2.0, 3.0, 4.0, 5.0], 2.0);
        assert_eq!(history.series(2.0, 10, 8.0), [1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(history.series(2.0, 3, 8.0), [3.0, 4.0, 5.0]);
        // A reading arriving a little late keeps its place.
        let mut late = History::default();
        for i in 0..4 {
            late.push(f64::from(i) * 2.0 + 0.05, f64::from(i));
        }
        assert_eq!(late.series(2.0, 4, 6.05), [0.0, 1.0, 2.0, 3.0]);
    }

    /// A longer step averages the readings it covers; a shorter one holds each reading.
    #[test]
    fn other_steps() {
        let history = read(&[1.0, 3.0, 5.0, 7.0], 1.0);
        assert_eq!(history.series(2.0, 10, 3.0), [1.0, 4.0, 7.0]);
        let slow = read(&[1.0, 2.0], 4.0);
        assert_eq!(slow.series(2.0, 10, 4.0), [1.0, 1.0, 2.0]);
    }

    /// Changing the step and back gives the same points: they depend only on the readings.
    #[test]
    fn steps_and_back() {
        let mut history = History::default();
        let mut time = 0.0;
        for (every, n) in [(2.0, 30), (5.0, 10), (0.5, 40), (2.0, 20)] {
            for i in 0..n {
                history.push(time, f64::from(i % 7));
                time += every;
            }
        }
        let first = history.series(2.0, 100, time);
        for step in [2.5, 3.0, 10.0, 0.5] {
            assert!(!history.series(step, 100, time).is_empty());
        }
        assert_eq!(history.series(2.0, 100, time), first);
    }

    /// Without readings for two steps the series moves on with the clock, holding the last value.
    #[test]
    fn stalled() {
        let history = read(&[1.0, 2.0], 2.0);
        assert_eq!(history.series(2.0, 4, 2.5), [1.0, 2.0]);
        assert_eq!(history.series(2.0, 4, 10.0), [2.0; 4]);
        assert!(History::default().series(2.0, 4, 10.0).is_empty());
        assert!(history.series(0.0, 4, 10.0).is_empty());
        assert_eq!(peak(&[1.0, 4.0, 2.0]), 4.0);
    }
}
