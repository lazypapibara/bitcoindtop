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

/// The first `count` full blocks of `segments`, and the block the mempool ends in if that comes
/// first; nothing past them is read.
fn full_blocks(segments: &[(f64, u64)], count: usize) -> Vec<Projected> {
    let mut pieces: Vec<Vec<(f64, u64)>> = Vec::new();
    let mut room = 0_u64;
    'segments: for &(rate, mut weight) in segments {
        while weight > 0 {
            if room == 0 {
                if pieces.len() == count {
                    break 'segments;
                }
                pieces.push(Vec::new());
                room = BLOCK_WEIGHT;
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

/// Sums over the segments that make any block holding "everything from here on" one lookup: the
/// weight before each segment, and the fees from each segment to the end.
struct Sums {
    /// `before[i]`: the weight of the segments before `i`, exact in `u128`; one more entry than
    /// there are segments, the last the whole weight.
    before: Vec<u128>,
    /// `after[i]`: the fees of segment `i` and every one after it, BTC; one more entry, the last
    /// zero. Added from the end, so a tail's fees are never found by subtracting, which could
    /// cancel to a tiny negative amount when the tail is small next to what comes before it.
    after: Vec<f64>,
}

impl Sums {
    /// The sums of `segments`, one pass each way.
    fn of(segments: &[(f64, u64)]) -> Self {
        let mut before = Vec::with_capacity(segments.len().saturating_add(1));
        let mut weight = 0_u128;
        before.push(weight);
        for &(_, w) in segments {
            weight = weight.saturating_add(u128::from(w));
            before.push(weight);
        }
        let mut after = vec![0.0; segments.len().saturating_add(1)];
        let mut fees = 0.0;
        for (i, &(rate, w)) in segments.iter().enumerate().rev() {
            fees += rate * w as f64 / 4e8;
            if let Some(slot) = after.get_mut(i) {
                *slot = fees;
            }
        }
        Self { before, after }
    }

    /// The block that holds everything from `start` on, as [`summarise`] makes it, from the sums:
    /// no pass over the segments.
    fn rest(&self, segments: &[(f64, u64)], start: (usize, u64)) -> Projected {
        let (first, taken) = start;
        let Some(&(first_rate, first_weight)) = segments.get(first) else { return Projected::default() };
        let base = self.before.get(first).copied().unwrap_or(0).saturating_add(u128::from(taken));
        let total = self.before.last().copied().unwrap_or(0);
        let exact = total.saturating_sub(base);
        let weight = u64::try_from(exact).unwrap_or(u64::MAX);
        let first_part = first_weight.saturating_sub(taken);
        let fees =
            first_rate * first_part as f64 / 4e8 + self.after.get(first.saturating_add(1)).copied().unwrap_or(0.0);
        // The median: the first segment at which the weight from `start` reaches half the block's.
        let half = u128::from(weight).div_ceil(2);
        let reached = |end: &u128| end.saturating_sub(base) >= half;
        let ends = self.before.get(first.saturating_add(1)..).unwrap_or_default();
        let at = ends.partition_point(|end| !reached(end));
        let median_rate = segments.get(first.saturating_add(at)).map_or(0.0, |&(rate, _)| rate);
        Projected {
            max_rate: first_rate,
            min_rate: segments.last().map_or(0.0, |&(rate, _)| rate),
            median_rate,
            weight,
            fees,
            blocks: weight.div_ceil(BLOCK_WEIGHT).max(1),
        }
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
        // Each series is the first full blocks and a last one holding the rest: the full blocks
        // once, as many as the longest series has, and each rest from the sums, where it starts.
        let full = full_blocks(&segments, SERIES.saturating_sub(1));
        let starts = block_starts(&segments, SERIES);
        let sums = Sums::of(&segments);
        let series = (1..=SERIES)
            .map(|count| {
                let mut blocks: Vec<Projected> = full.iter().take(count.saturating_sub(1)).copied().collect();
                if let Some(&start) = starts.get(count.saturating_sub(1)) {
                    blocks.push(sums.rest(&segments, start));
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

    /// Whether two lists of blocks are the same, the fees within a relative 1e-9: they are added up
    /// in another order.
    fn same(a: &[Projected], b: &[Projected]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| {
                (x.max_rate, x.min_rate, x.median_rate, x.weight, x.blocks)
                    == (y.max_rate, y.min_rate, y.median_rate, y.weight, y.blocks)
                    && (x.fees - y.fees).abs() <= 1e-9 * x.fees.abs().max(y.fees.abs()).max(1e-12)
            })
    }

    /// Every series as the projection made it before the sums: the block holding the rest summed
    /// piece by piece, from the longest series' blocks.
    fn reference_series(diagram: &[FeeRatePoint]) -> Vec<Vec<Projected>> {
        let segments: Vec<(f64, u64)> = segments(diagram).collect();
        let rest = |(first, taken): (usize, u64)| {
            let tail = segments.get(first..).unwrap_or_default();
            let pieces: Vec<(f64, u64)> = tail
                .iter()
                .enumerate()
                .map(|(i, &(rate, weight))| (rate, if i == 0 { weight.saturating_sub(taken) } else { weight }))
                .filter(|&(_, w)| w > 0)
                .collect();
            summarise(&pieces)
        };
        let longest = blocks_of(segments.iter().copied(), SERIES);
        let starts = block_starts(&segments, SERIES);
        (1..=SERIES)
            .map(|count| {
                let mut blocks: Vec<Projected> = longest.iter().take(count - 1).copied().collect();
                if let Some(&start) = starts.get(count - 1) {
                    blocks.push(rest(start));
                }
                blocks
            })
            .collect()
    }

    /// Every series of the projection matches the one made piece by piece: for an empty mempool,
    /// one chunk, exactly one block, a few blocks, more than the longest series, a full mempool's
    /// 200,000 chunks, and weights near the limit of a `u64`.
    #[test]
    fn sums_match_pieces() {
        let point = |weight, fee| FeeRatePoint { weight, fee };
        let wide: Vec<(f64, u64)> =
            (0..200_000_u64).map(|i| (500.0 / (1.0 + i as f64 / 300.0) + 0.1, 61 + (i * 7919) % 2_000)).collect();
        let diagrams = [
            vec![],
            diagram(&[(5.0, 300)]),
            diagram(&[(5.0, BLOCK_WEIGHT / 4)]),
            diagram(&[(10.0, 499_500), (8.0, 499_500), (5.0, 999_000), (2.0, 999_000), (1.0, 1000)]),
            diagram(&(0..60_u64).map(|i| (100.0 - i as f64, 400_000)).collect::<Vec<_>>()),
            diagram(&wide),
            vec![point(0, 0.0), point(u64::MAX / 3, 1.0), point(2 * (u64::MAX / 3), 2.0), point(u64::MAX, 3.0)],
        ];
        for d in &diagrams {
            let projection = Projection::of(d);
            for (count, expected) in (1..=SERIES).zip(reference_series(d)) {
                assert!(same(projection.first(count), &expected), "{} points, {count}", d.len());
            }
        }
    }

    /// A tail far smaller than the blocks before it still has its own fees, never a negative or
    /// zero amount from subtracting.
    #[test]
    fn small_tail_fees() {
        let mut chunks: Vec<(f64, u64)> = (0..15).map(|_| (5_000.0, BLOCK_WEIGHT / 4)).collect();
        chunks.push((1.0, 1));
        let projection = Projection::of(&diagram(&chunks));
        let last = projection.first(SERIES).last().copied().unwrap();
        assert_eq!(last.weight, 4);
        // Within what the diagram's cumulative fees, near 750 BTC, can say about 1e-8 BTC.
        assert!(last.fees > 0.0 && (last.fees - 1e-8).abs() < 1e-13, "{}", last.fees);
    }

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
            assert!(same(projection.first(count), &blocks(&d, count)), "{count}");
        }
        assert!(same(projection.first(0), &blocks(&d, 1)));
        assert!(same(projection.first(100), &blocks(&d, SERIES)));
        assert_eq!(projection.bands, bands(&d));
        assert_eq!(projection.fine, bands_in(&d, &FINE_BANDS));
        let empty = Projection::of(&[]);
        assert!(empty.read && empty.is_empty() && empty.first(3).is_empty());
        assert!(!Projection::default().read);
    }

    /// A diagram the size of a full mempool's, 16,000 chunks and about 37 blocks of weight: the
    /// projection is still what `blocks` and the bands give.
    #[test]
    fn full_mempool() {
        let chunks: Vec<(f64, u64)> =
            (0..16_000_u64).map(|i| (300.0 / (1.0 + i as f64 / 40.0) + 1.0, 396 + (i * 7919) % 3_800)).collect();
        let d = diagram(&chunks);
        let projection = Projection::of(&d);
        let weight: u64 = projection.first(SERIES).iter().map(|b| b.weight).sum();
        assert_eq!(weight, chunks.iter().map(|&(_, vb)| vb * 4).sum::<u64>());
        for count in [1, 2, 7, SERIES] {
            assert!(same(projection.first(count), &blocks(&d, count)), "{count}");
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
