//! Projected blocks from the mempool's fee-rate diagram.
//!
//! `getmempoolfeeratediagram` gives the mempool as Core would mine it: cumulative weight against
//! cumulative fee, chunk by chunk, best fee rate first. Cutting that line every block's worth of
//! weight gives the blocks that would be mined next if nothing else arrived, which is what
//! mempool.space shows as projected blocks. The diagram is small, so this costs far less than
//! reading the whole mempool.

// The weights and fees come from the node: no arithmetic on them may overflow.
#![deny(clippy::arithmetic_side_effects)]

use super::fees::{self, FEE_BANDS};
use crate::rpc::types::FeeRatePoint;

/// The weight a block has for transactions: 4,000,000 less what Core keeps for the coinbase.
pub const BLOCK_WEIGHT: u64 = 3_996_000;

/// One projected block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Projected {
    /// The highest fee rate in it, sat/vB.
    pub max_rate: f64,
    /// The lowest fee rate in it, sat/vB.
    pub min_rate: f64,
    /// The fee rate at the middle of its weight, sat/vB.
    pub median_rate: f64,
    /// Its weight.
    pub weight: u64,
    /// Its fees, BTC.
    pub fees: f64,
    /// How many blocks' worth of weight it holds: one, or more for the last of a series, which
    /// holds the rest of the mempool, as mempool.space draws it.
    pub blocks: u64,
}

/// The segments of the diagram: fee rate in sat/vB and weight, best first, skipping empty ones.
fn segments(diagram: &[FeeRatePoint]) -> impl Iterator<Item = (f64, u64)> + '_ {
    diagram.windows(2).filter_map(|pair| {
        let (a, b) = (pair.first()?, pair.get(1)?);
        let weight = b.weight.checked_sub(a.weight).filter(|&w| w > 0)?;
        let fee = (b.fee - a.fee).max(0.0);
        // BTC per weight unit to sat/vB: × 10^8 sat, × 4 weight units per vbyte.
        let rate = fee * 4e8 / weight as f64;
        rate.is_finite().then_some((rate, weight))
    })
}

/// The first `count` blocks the diagram would make, the last of them holding the rest of the
/// mempool however many blocks' worth it is; fewer if the mempool doesn't fill them, the last one
/// possibly partly full.
pub fn blocks(diagram: &[FeeRatePoint], count: usize) -> Vec<Projected> {
    blocks_of(segments(diagram), count)
}

/// [`blocks`] from the diagram's segments.
fn blocks_of(segments: impl Iterator<Item = (f64, u64)>, count: usize) -> Vec<Projected> {
    // Each block's pieces of segments: rate and weight.
    let mut pieces: Vec<Vec<(f64, u64)>> = Vec::new();
    let mut room = 0_u64;
    if count == 0 {
        return Vec::new();
    }
    for (rate, mut weight) in segments {
        while weight > 0 {
            if room == 0 {
                if pieces.len() == count {
                    // The last block takes the rest.
                    room = u64::MAX;
                } else {
                    pieces.push(Vec::new());
                    room = BLOCK_WEIGHT;
                }
            }
            let take = weight.min(room);
            if let Some(block) = pieces.last_mut() {
                block.push((rate, take));
            }
            weight = weight.saturating_sub(take);
            room = room.saturating_sub(take);
        }
    }
    pieces.iter().map(|p| summarise(p)).collect()
}

/// Where each of the first `count` blocks starts in `segments`: the segment's index and the weight
/// of it already in the blocks before. Fewer when the mempool doesn't fill them.
fn block_starts(segments: &[(f64, u64)], count: usize) -> Vec<(usize, u64)> {
    let mut starts = Vec::with_capacity(count);
    let mut room = 0_u64;
    for (index, &(_, weight)) in segments.iter().enumerate() {
        let mut taken = 0_u64;
        while taken < weight {
            if room == 0 {
                if starts.len() == count {
                    return starts;
                }
                starts.push((index, taken));
                room = BLOCK_WEIGHT;
            }
            let take = weight.saturating_sub(taken).min(room);
            taken = taken.saturating_add(take);
            room = room.saturating_sub(take);
        }
    }
    starts
}

/// The block that holds everything from `start` on, as [`summarise`] makes it, without gathering
/// its pieces.
fn rest(segments: &[(f64, u64)], start: (usize, u64)) -> Projected {
    let (first, taken) = start;
    let tail = segments.get(first..).unwrap_or_default();
    let piece =
        |i: usize, &(rate, weight): &(f64, u64)| (rate, if i == 0 { weight.saturating_sub(taken) } else { weight });
    let pieces = || tail.iter().enumerate().map(|(i, segment)| piece(i, segment)).filter(|&(_, w)| w > 0);
    let weight = pieces().fold(0_u64, |sum, (_, w)| sum.saturating_add(w));
    let fees = pieces().map(|(rate, w)| rate * w as f64 / 4e8).sum();
    let half = u128::from(weight).div_ceil(2);
    let mut seen = 0_u128;
    let median_rate = pieces()
        .find(|&(_, w)| {
            seen = seen.saturating_add(u128::from(w));
            seen >= half
        })
        .map_or(0.0, |(rate, _)| rate);
    Projected {
        max_rate: pieces().next().map_or(0.0, |(rate, _)| rate),
        min_rate: pieces().next_back().map_or(0.0, |(rate, _)| rate),
        median_rate,
        weight,
        fees,
        blocks: weight.div_ceil(BLOCK_WEIGHT).max(1),
    }
}

/// A block from its pieces. The weights come from the node and may add up past `u64::MAX`, so
/// they are added saturating and halved in `u128`.
fn summarise(pieces: &[(f64, u64)]) -> Projected {
    let weight = pieces.iter().fold(0_u64, |sum, &(_, w)| sum.saturating_add(w));
    let fees = pieces.iter().map(|&(rate, w)| rate * w as f64 / 4e8).sum();
    let half = u128::from(weight).div_ceil(2);
    let mut seen = 0_u128;
    let median_rate = pieces
        .iter()
        .find(|&&(_, w)| {
            seen = seen.saturating_add(u128::from(w));
            seen >= half
        })
        .map_or(0.0, |&(rate, _)| rate);
    Projected {
        max_rate: pieces.first().map_or(0.0, |&(rate, _)| rate),
        min_rate: pieces.last().map_or(0.0, |&(rate, _)| rate),
        median_rate,
        weight,
        fees,
        blocks: weight.div_ceil(BLOCK_WEIGHT).max(1),
    }
}

/// The most projected blocks a screen shows in a row or a list, the last holding the rest of the
/// mempool; wider windows show no more.
pub const SERIES: usize = 16;

/// What the screens draw from a fee-rate diagram, worked out once when the diagram is read rather
/// than at every frame: the diagram of a full mempool has tens of thousands of points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projection {
    /// Whether a diagram has been read, empty or not.
    pub read: bool,
    /// The projected blocks in series of 1 to [`SERIES`], each series' last block holding the rest
    /// of the mempool: `series[n - 1]` has `n` blocks or fewer.
    series: Vec<Vec<Projected>>,
    /// The vbytes in each band of [`FEE_BANDS`].
    pub bands: [u64; FEE_BANDS.len()],
    /// The vbytes in each band of [`FINE_BANDS`].
    pub fine: Vec<u64>,
    /// The vbytes in each band of [`NARROW_BANDS`].
    pub narrow: Vec<u64>,
}

impl Projection {
    /// Everything the screens draw from `diagram`.
    pub fn of(diagram: &[FeeRatePoint]) -> Self {
        // The segments once, each series and band from them.
        let segments: Vec<(f64, u64)> = segments(diagram).collect();
        let each = || segments.iter().copied();
        // The longest series once; each shorter one is its first blocks and a last one holding
        // the rest, summed from where that block starts.
        let longest = blocks_of(each(), SERIES);
        let starts = block_starts(&segments, SERIES);
        let series = (1..=SERIES)
            .map(|count| {
                let mut blocks: Vec<Projected> = longest.iter().take(count.saturating_sub(1)).copied().collect();
                if let Some(&start) = starts.get(count.saturating_sub(1)) {
                    blocks.push(rest(&segments, start));
                }
                blocks
            })
            .collect();
        Self {
            read: true,
            series,
            bands: bands_of(each()),
            fine: bands_in_of(each(), &FINE_BANDS),
            narrow: bands_in_of(each(), &NARROW_BANDS),
        }
    }

    /// The first `count` projected blocks, at most [`SERIES`], the last holding the rest of the
    /// mempool; none before a diagram is read or when the mempool is empty.
    pub fn first(&self, count: usize) -> &[Projected] {
        let count = count.clamp(1, SERIES);
        self.series.get(count.saturating_sub(1)).map_or(&[], Vec::as_slice)
    }

    /// Whether the mempool holds nothing to project.
    pub fn is_empty(&self) -> bool {
        self.series.first().is_none_or(Vec::is_empty)
    }
}

/// The fine fee bands of the Mempool screen (3b), lower bounds in sat/vB: twelve at 160 columns.
pub const FINE_BANDS: [u64; 12] = [1, 2, 3, 4, 5, 7, 10, 15, 20, 50, 100, 1000];

/// The fee bands of the Mempool screen in narrower windows (3a): ten, without 15+ and 1000+.
pub const NARROW_BANDS: [u64; 10] = [1, 2, 3, 4, 5, 7, 10, 20, 50, 100];

/// The mempool's vbytes in each band whose lower bounds are `bounds`, lowest first, from the
/// diagram. A rate equal to a bound belongs to its band; rates below the first bound count in the
/// first band.
pub fn bands_in(diagram: &[FeeRatePoint], bounds: &[u64]) -> Vec<u64> {
    bands_in_of(segments(diagram), bounds)
}

/// [`bands_in`] from the diagram's segments.
fn bands_in_of(segments: impl Iterator<Item = (f64, u64)>, bounds: &[u64]) -> Vec<u64> {
    let mut bands = vec![0_u64; bounds.len()];
    for (rate, weight) in segments {
        let index = bounds.iter().rposition(|&bound| rate >= bound as f64).unwrap_or(0);
        if let Some(slot) = bands.get_mut(index) {
            *slot = slot.saturating_add(weight / 4);
        }
    }
    bands
}

/// The mempool's vbytes in each fee band of [`FEE_BANDS`], from the diagram.
pub fn bands(diagram: &[FeeRatePoint]) -> [u64; FEE_BANDS.len()] {
    bands_of(segments(diagram))
}

/// [`bands`] from the diagram's segments.
fn bands_of(segments: impl Iterator<Item = (f64, u64)>) -> [u64; FEE_BANDS.len()] {
    let mut bands = [0_u64; FEE_BANDS.len()];
    for (rate, weight) in segments {
        if let Some(slot) = bands.get_mut(fees::band_index(rate)) {
            *slot = slot.saturating_add(weight / 4);
        }
    }
    bands
}

#[cfg(test)]
#[expect(clippy::missing_asserts_for_indexing, reason = "tests index the blocks they just checked")]
#[expect(clippy::arithmetic_side_effects, reason = "test diagrams are small and known")]
mod tests {
    use super::*;

    /// A diagram from (sat/vB, vbytes) chunks.
    fn diagram(chunks: &[(f64, u64)]) -> Vec<FeeRatePoint> {
        let mut points = vec![FeeRatePoint { weight: 0, fee: 0.0 }];
        let (mut weight, mut fee) = (0, 0.0);
        for &(rate, vbytes) in chunks {
            weight += vbytes * 4;
            fee += rate * vbytes as f64 / 1e8;
            points.push(FeeRatePoint { weight, fee });
        }
        points
    }

    /// Known diagrams cut into blocks of 3,996,000 weight units: ranges, medians, fees, and a
    /// chunk split across two blocks.
    #[test]
    fn slicing() {
        // 999,000 vB at 10, then 999,000 vB at 5 and 999,000 vB at 2, then a little at 1.
        let d = diagram(&[(10.0, 499_500), (8.0, 499_500), (5.0, 999_000), (2.0, 999_000), (1.0, 1000)]);
        let blocks = blocks(&d, 6);
        assert_eq!(blocks.len(), 4);
        let first = blocks[0];
        assert!((first.max_rate - 10.0).abs() < 1e-9 && (first.min_rate - 8.0).abs() < 1e-9);
        assert!((first.median_rate - 10.0).abs() < 1e-9);
        assert_eq!(first.weight, BLOCK_WEIGHT);
        assert!((first.fees - (499_500.0 * 10.0 + 499_500.0 * 8.0) / 1e8).abs() < 1e-9);
        assert!((blocks[1].median_rate - 5.0).abs() < 1e-9);
        assert_eq!(blocks[3].weight, 4000);
        assert!(blocks.iter().all(|b| b.blocks == 1));
        // Only as many as asked for, the last holding the rest: two blocks and a little.
        let two = super::blocks(&d, 2);
        assert_eq!(two.len(), 2);
        assert_eq!((two[1].weight, two[1].blocks), (2 * BLOCK_WEIGHT + 4000, 3));
        assert!((two[1].max_rate - 5.0).abs() < 1e-9 && (two[1].min_rate - 1.0).abs() < 1e-9);
        assert!((two[1].median_rate - 2.0).abs() < 1e-9);
        assert!(super::blocks(&d, 0).is_empty());
        // A chunk larger than a block fills several.
        let big = super::blocks(&diagram(&[(3.0, 2_500_000)]), 6);
        assert_eq!(big.len(), 3);
        assert_eq!(big[0].weight, BLOCK_WEIGHT);
        assert_eq!(big[2].weight, 2_500_000 * 4 - 2 * BLOCK_WEIGHT);
    }

    /// Weights near `u64::MAX`, adding up past it or going down between points, make blocks and
    /// bands without overflowing.
    #[test]
    fn huge_weights() {
        let point = |weight, fee| FeeRatePoint { weight, fee };
        let max = u64::MAX;
        let diagrams = [
            vec![point(0, 0.0), point(max, 1.0)],
            vec![point(0, 0.0), point(max, 1.0), point(0, 1.0), point(max, 2.0)],
            vec![point(0, 0.0), point(max / 2 + 10, 1.0), point(max, 2.0)],
            vec![point(0, 0.0), point(max / 3, 1.0), point(2 * (max / 3), 2.0), point(max, 3.0)],
        ];
        for diagram in &diagrams {
            for count in [1, 2, 8] {
                let made = blocks(diagram, count);
                assert!(!made.is_empty() && made.len() <= count);
                assert!(made.iter().all(|b| b.weight > 0 && b.blocks >= 1 && b.median_rate.is_finite()));
            }
            assert!(bands(diagram).iter().sum::<u64>() > 0);
            assert!(bands_in(diagram, &FINE_BANDS).iter().sum::<u64>() > 0);
        }
    }

    /// The projection holds what `blocks` and the bands give, for every count up to [`SERIES`].
    #[test]
    fn projection() {
        let d = diagram(&[(10.0, 499_500), (8.0, 499_500), (5.0, 999_000), (2.0, 999_000), (1.0, 1000)]);
        let projection = Projection::of(&d);
        assert!(projection.read && !projection.is_empty());
        for count in 1..=SERIES {
            assert_eq!(projection.first(count), blocks(&d, count).as_slice(), "{count}");
        }
        assert_eq!(projection.first(0), blocks(&d, 1).as_slice());
        assert_eq!(projection.first(100), blocks(&d, SERIES).as_slice());
        assert_eq!(projection.bands, bands(&d));
        assert_eq!(projection.fine, bands_in(&d, &FINE_BANDS));
        let empty = Projection::of(&[]);
        assert!(empty.read && empty.is_empty() && empty.first(3).is_empty());
        assert!(!Projection::default().read);
    }

    /// A diagram the size of a full mempool's, 16,000 chunks and about 37 blocks of weight: the
    /// projection is still exactly what `blocks` and the bands give.
    #[test]
    fn full_mempool() {
        let chunks: Vec<(f64, u64)> =
            (0..16_000_u64).map(|i| (300.0 / (1.0 + i as f64 / 40.0) + 1.0, 396 + (i * 7919) % 3_800)).collect();
        let d = diagram(&chunks);
        let projection = Projection::of(&d);
        let weight: u64 = projection.first(SERIES).iter().map(|b| b.weight).sum();
        assert_eq!(weight, chunks.iter().map(|&(_, vb)| vb * 4).sum::<u64>());
        for count in [1, 2, 7, SERIES] {
            assert_eq!(projection.first(count), blocks(&d, count).as_slice(), "{count}");
        }
        assert_eq!(projection.narrow, bands_in(&d, &NARROW_BANDS));
    }

    /// Empty and odd diagrams give nothing rather than nonsense.
    #[test]
    fn odd_diagrams() {
        assert!(blocks(&[], 6).is_empty());
        assert!(blocks(&[FeeRatePoint { weight: 0, fee: 0.0 }], 6).is_empty());
        let backwards = [FeeRatePoint { weight: 10, fee: 1.0 }, FeeRatePoint { weight: 5, fee: 2.0 }];
        assert!(blocks(&backwards, 6).is_empty());
        let nan = [FeeRatePoint { weight: 0, fee: 0.0 }, FeeRatePoint { weight: 4, fee: f64::NAN }];
        assert!(blocks(&nan, 6).iter().all(|b| b.max_rate.is_finite()));
    }

    /// Bands add up the vbytes at each rate.
    #[test]
    fn fee_bands() {
        let d = diagram(&[(12.0, 1000), (2.5, 3000), (1.0, 500)]);
        let bands = bands(&d);
        assert_eq!(bands.iter().sum::<u64>(), 4500);
        assert_eq!(bands[fees::band_index(12.0)], 1000);
        assert_eq!(bands[fees::band_index(1.0)], 500);
    }

    /// Fine bands split what the coarse ones hold, and add up to the same.
    #[test]
    fn fine_bands() {
        let d = diagram(&[(1500.0, 10), (16.0, 1000), (12.0, 200), (4.5, 3000), (0.5, 500)]);
        let fine = bands_in(&d, &FINE_BANDS);
        assert_eq!(fine.iter().sum::<u64>(), bands(&d).iter().sum::<u64>());
        assert_eq!((fine[0], fine[3], fine[6], fine[7], fine[11]), (500, 3000, 200, 1000, 10));
        let narrow = bands_in(&d, &NARROW_BANDS);
        assert_eq!((narrow[6], narrow[9]), (1200, 10));
        assert!(bands_in(&[], &FINE_BANDS).iter().all(|&b| b == 0));
    }

    /// The recorded diagram of a real node makes sensible blocks.
    #[test]
    fn recorded() {
        let text = include_str!("../../tests/fixtures/core/getmempoolfeeratediagram.json");
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        let points: Vec<FeeRatePoint> = serde_json::from_value(value["result"].clone()).unwrap();
        let blocks = blocks(&points, 6);
        assert!(!blocks.is_empty());
        for pair in blocks.windows(2) {
            assert!(pair[0].min_rate + 1e-9 >= pair[1].max_rate);
        }
    }
}
