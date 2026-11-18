//! Consensus arithmetic: subsidy, halvings and the difficulty epoch, the first two ported
//! from the original's `chain.py`.

/// Blocks between halvings.
pub const HALVING_INTERVAL: u64 = 210_000;
/// Blocks in a difficulty epoch.
pub const EPOCH_BLOCKS: u64 = 2016;
/// The target time between blocks, seconds.
pub const BLOCK_SECONDS: u64 = 600;
/// The first subsidy, satoshis.
const INITIAL_SUBSIDY_SATS: u64 = 50 * 100_000_000;

/// The block subsidy at `height`, satoshis: 50 BTC halved every 210,000 blocks, zero after 64 halvings.
pub fn subsidy(height: u64) -> u64 {
    let halvings = height / HALVING_INTERVAL;
    if halvings >= 64 { 0 } else { INITIAL_SUBSIDY_SATS >> halvings }
}

/// The next halving after `height`: how many blocks away, and when it is expected at ten minutes a
/// block from `now` (seconds since 1970).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Halving {
    /// Its height.
    pub height: u64,
    /// Blocks to go.
    pub blocks_left: u64,
    /// Its expected time, seconds since 1970.
    pub expected_at: u64,
}

/// The next halving after `height`; `None` if it would be past the largest height there is, which
/// only a broken or hostile node could report (heights are also refused above
/// [`crate::limits::MAX_HEIGHT`] when read).
pub fn next_halving(height: u64, now: u64) -> Option<Halving> {
    let next = (height / HALVING_INTERVAL).checked_add(1)?.checked_mul(HALVING_INTERVAL)?;
    let blocks_left = next.checked_sub(height)?;
    Some(Halving {
        height: next,
        blocks_left,
        expected_at: now.saturating_add(blocks_left.saturating_mul(BLOCK_SECONDS)),
    })
}

/// Where the chain is in its difficulty epoch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Epoch {
    /// Height of the epoch's first block.
    pub start: u64,
    /// Blocks of the epoch found so far.
    pub blocks_done: u64,
    /// Blocks left until the retarget.
    pub blocks_left: u64,
    /// The expected change of difficulty at the retarget, as a fraction (+0.05 is 5 % harder), from
    /// the pace so far; `None` until the epoch has a block and some time.
    pub change: Option<f64>,
    /// The expected retarget time at the pace so far, seconds since 1970.
    pub retarget_at: u64,
}

/// The epoch of the block at `height` found at `tip_time`, whose first block was found at `start_time`.
///
/// The change follows Bitcoin's rule: the ratio of expected to actual time, clamped to a factor of 4.
pub fn epoch(height: u64, start_time: u64, tip_time: u64) -> Epoch {
    let start = height - height % EPOCH_BLOCKS;
    let blocks_done = height - start;
    let blocks_left = EPOCH_BLOCKS - blocks_done;
    let elapsed = tip_time.saturating_sub(start_time);
    let (change, pace) = if blocks_done > 0 && elapsed > 0 {
        let expected = (blocks_done * BLOCK_SECONDS) as f64;
        let ratio = (expected / elapsed as f64).clamp(0.25, 4.0);
        (Some(ratio - 1.0), elapsed / blocks_done)
    } else {
        (None, BLOCK_SECONDS)
    };
    Epoch {
        start,
        blocks_done,
        blocks_left,
        change,
        retarget_at: tip_time.saturating_add(blocks_left.saturating_mul(pace)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time;

    /// The original's `test_subsidy_halves_every_210000_blocks`, in satoshis, and the end of the subsidy.
    #[test]
    fn subsidies() {
        for (height, sats) in [
            (0, 5_000_000_000),
            (209_999, 5_000_000_000),
            (210_000, 2_500_000_000),
            (630_000, 625_000_000),
            (840_000, 312_500_000),
            (1_049_999, 312_500_000),
            (1_050_000, 156_250_000),
        ] {
            assert_eq!(subsidy(height), sats, "{height}");
        }
        assert_eq!(subsidy(64 * HALVING_INTERVAL), 0);
        assert_eq!(subsidy(u64::MAX), 0);
    }

    /// Heights in the last interval of u64 give no halving instead of overflowing.
    #[test]
    fn halving_at_the_top() {
        assert_eq!(next_halving(u64::MAX, 0), None);
        let last_start = u64::MAX - u64::MAX % HALVING_INTERVAL;
        assert_eq!(next_halving(last_start, 0), None);
        assert!(next_halving(last_start - 1, u64::MAX).is_some_and(|h| h.expected_at == u64::MAX));
        assert!(next_halving(crate::limits::MAX_HEIGHT, 0).is_some());
    }

    /// The original's `test_blocks_until_next_halving` and `test_estimated_date_assumes_ten_minute_blocks`.
    #[test]
    fn halvings() {
        let new_year_2026 = 1_767_225_600;
        assert_eq!(next_halving(840_000, new_year_2026).unwrap().blocks_left, 210_000);
        assert_eq!(next_halving(1_049_999, new_year_2026).unwrap().blocks_left, 1);
        let halving = next_halving(1_050_000 - 1440, new_year_2026).unwrap();
        assert_eq!(time::date(halving.expected_at), "2026-01-11");
    }

    /// The epoch's position, and the expected change at the pace so far.
    #[test]
    fn epochs() {
        // Halfway through, on schedule: no change.
        let on_time = epoch(2016 * 400 + 1008, 0, 1008 * 600);
        assert_eq!((on_time.start, on_time.blocks_done, on_time.blocks_left), (2016 * 400, 1008, 1008));
        assert!(on_time.change.unwrap().abs() < 1e-9);
        assert_eq!(on_time.retarget_at, 2016 * 600);
        // Blocks every 9 minutes: about 11 % harder.
        let fast = epoch(1008, 0, 1008 * 540);
        assert!((fast.change.unwrap() - (600.0 / 540.0 - 1.0)).abs() < 1e-9);
        // The first block of an epoch: no estimate yet.
        assert_eq!(epoch(2016, 100, 100).change, None);
        // Clamped to a factor of 4.
        assert!((epoch(10, 0, 1).change.unwrap() - 3.0).abs() < 1e-9);
    }
}
