//! Fee-rate bands and the next block's projection, ported from the original's `fees.py`.

use crate::rpc::types::{BlockTemplate, SmartFee};

/// Lower bounds of the fee-rate bands, sat/vB. A rate equal to a bound belongs to its band.
pub const FEE_BANDS: [u64; 10] = [1, 2, 3, 5, 10, 20, 50, 100, 500, 1000];

/// Confirmation targets for `estimatesmartfee`, in blocks; Core's shortest is 2.
pub const ESTIMATE_TARGETS: [u16; 4] = [2, 3, 6, 144];

/// A block's room for transactions, in virtual bytes.
pub const BLOCK_CAPACITY_VBYTES: u64 = 1_000_000;

/// Size of the stand-in transactions drawn when only the bands are known.
pub const SYNTHETIC_TX_VBYTES: u64 = 250;

/// Satoshis in one bitcoin.
const SATS_PER_BTC: f64 = 100_000_000.0;

/// Virtual bytes per fee band, lowest band first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeeBuckets(pub [u64; FEE_BANDS.len()]);

impl FeeBuckets {
    /// Adds a transaction of `vbytes` paying `fee_sats`.
    pub fn add(&mut self, fee_sats: u64, vbytes: u64) {
        let rate = fee_sats as f64 / vbytes.max(1) as f64;
        if let Some(slot) = self.0.get_mut(band_index(rate)) {
            *slot = slot.saturating_add(vbytes);
        }
    }

    /// The label of band `index`: `< 2 sat/vB` for the lowest, then `2+ sat/vB` and so on.
    pub fn label(index: usize) -> String {
        match (index, FEE_BANDS.get(index)) {
            (0, _) => format!("< {} sat/vB", FEE_BANDS[1]),
            (_, Some(bound)) => format!("{bound}+ sat/vB"),
            (_, None) => String::new(),
        }
    }

    /// The rate that stands for band `index`: its lower bound, 1 sat/vB for the lowest.
    pub fn representative_rate(index: usize) -> f64 {
        FEE_BANDS.get(index).copied().unwrap_or(1) as f64
    }
}

/// The band a rate of `rate` sat/vB belongs to.
pub fn band_index(rate: f64) -> usize {
    FEE_BANDS.iter().rposition(|&bound| rate >= bound as f64).unwrap_or(0)
}

/// An amount in BTC as whole satoshis, rounded: `0.00000059 * 1e8` is `58.999…`, which must count as 59.
pub fn btc_to_sats(btc: f64) -> u64 {
    let sats = (btc * SATS_PER_BTC).round();
    if sats.is_finite() && sats > 0.0 {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked finite and positive; saturates"
        )]
        let whole = sats as u64;
        whole
    } else {
        0
    }
}

/// An `estimatesmartfee` result in sat/vB, or `None` when it has no estimate, or none that can be a
/// fee rate (BTC/kvB × 10⁵).
pub fn estimate_sats_per_vbyte(estimate: &SmartFee) -> Option<f64> {
    if !estimate.errors.0.is_empty() {
        return None;
    }
    estimate.feerate.map(|rate| rate * 100_000.0).filter(|rate| rate.is_finite() && *rate >= 0.0)
}

/// One transaction of a projected block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedTx {
    /// Its fee rate, sat/vB.
    pub fee_rate: f64,
    /// Its size.
    pub vbytes: u64,
}

/// The next block as far as it can be known.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockProjection {
    /// Its transactions, real or stand-ins, highest fee rate first, as the Mempool screen fills its
    /// grid; ordered once here rather than at every frame.
    pub transactions: Vec<ProjectedTx>,
    /// Its total size.
    pub vbytes: u64,
    /// Its vbytes per fee band.
    pub buckets: FeeBuckets,
}

/// The next block as `getblocktemplate` proposes it.
pub fn project_from_template(template: &BlockTemplate) -> BlockProjection {
    let mut projection = BlockProjection::default();
    for tx in &template.transactions.0 {
        let vbytes = tx.weight / 4;
        projection.transactions.push(ProjectedTx { fee_rate: tx.fee as f64 / vbytes.max(1) as f64, vbytes });
        projection.vbytes = projection.vbytes.saturating_add(vbytes);
        projection.buckets.add(tx.fee, vbytes);
    }
    // Stable: transactions at the same rate keep the template's order.
    projection.transactions.sort_by(|a, b| b.fee_rate.total_cmp(&a.fee_rate));
    projection
}

/// The next block estimated from the mempool's bands alone, filled from the highest band down, when
/// no template is available (initial download, no peers). Drawn with stand-in transactions, which
/// come highest rate first as the bands are taken.
pub fn project_from_buckets(buckets: &FeeBuckets, capacity: u64) -> BlockProjection {
    let mut projection = BlockProjection::default();
    for (index, &vbytes) in buckets.0.iter().enumerate().rev() {
        let room = capacity.saturating_sub(projection.vbytes);
        let take = vbytes.min(room);
        if take == 0 {
            continue;
        }
        if let Some(slot) = projection.buckets.0.get_mut(index) {
            *slot = take;
        }
        let rate = FeeBuckets::representative_rate(index);
        // As many whole stand-ins as fit, at least one; a remainder smaller than one isn't drawn.
        let mut remaining = take;
        for _ in 0..(take / SYNTHETIC_TX_VBYTES).max(1) {
            projection.transactions.push(ProjectedTx { fee_rate: rate, vbytes: remaining.min(SYNTHETIC_TX_VBYTES) });
            remaining = remaining.saturating_sub(SYNTHETIC_TX_VBYTES);
            if remaining == 0 {
                break;
            }
        }
        projection.vbytes += take;
    }
    projection
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// An estimate that can't be a fee rate, negative or too large to be finite in sat/vB, is none.
    #[test]
    fn impossible_estimates() {
        let estimate = |feerate: f64| SmartFee { feerate: Some(feerate), blocks: 2, errors: Default::default() };
        assert_eq!(estimate_sats_per_vbyte(&estimate(0.0001)), Some(10.0));
        for feerate in [-1.0, 1e308, f64::NAN] {
            assert_eq!(estimate_sats_per_vbyte(&estimate(feerate)), None, "{feerate}");
        }
    }

    /// The band of a single transaction paying `fee_sats` for `vbytes`.
    fn band_of(fee_sats: u64, vbytes: u64) -> String {
        let mut buckets = FeeBuckets::default();
        buckets.add(fee_sats, vbytes);
        FeeBuckets::label(buckets.0.iter().position(|&v| v > 0).unwrap())
    }

    /// Labels and their rates (`test_every_generated_label_parses`; the label parsing of
    /// `test_parses_bucket_labels_with_variable_whitespace` isn't needed: bands are indices here).
    #[test]
    fn labels_and_rates() {
        let rates: Vec<f64> = (0..FEE_BANDS.len()).map(FeeBuckets::representative_rate).collect();
        assert_eq!(rates, [1.0, 2.0, 3.0, 5.0, 10.0, 20.0, 50.0, 100.0, 500.0, 1000.0]);
        assert_eq!(FeeBuckets::label(0), "< 2 sat/vB");
        assert_eq!(FeeBuckets::label(9), "1000+ sat/vB");
    }

    /// A rate on a band's bound belongs to it; just below stays in the band under
    /// (`test_rate_on_band_boundary_belongs_to_that_band`, `test_rate_just_below_boundary_stays_in_lower_band`).
    #[test]
    fn boundaries() {
        for (rate, expected) in
            [(1, "< 2 sat/vB"), (2, "2+ sat/vB"), (5, "5+ sat/vB"), (100, "100+ sat/vB"), (1000, "1000+ sat/vB")]
        {
            assert_eq!(band_of(rate * 100, 100), expected);
        }
        assert_eq!(band_of(199, 100), "< 2 sat/vB");
        assert_eq!(band_of(1999, 100), "10+ sat/vB");
    }

    /// 59 sat in BTC doesn't lose a satoshi (`test_btc_float_conversion_does_not_lose_a_satoshi`).
    #[test]
    fn conversions() {
        assert_eq!(btc_to_sats(0.000_000_59), 59);
        assert_eq!(btc_to_sats(-1.0), 0);
    }

    /// BTC/kvB to sat/vB, and no estimate (`test_btc_per_kvb_to_sat_per_vbyte`, `test_insufficient_data_is_none`).
    #[test]
    fn estimates() {
        let estimate = |value| serde_json::from_value::<SmartFee>(value).unwrap();
        assert!(
            (estimate_sats_per_vbyte(&estimate(json!({"feerate": 0.00001012, "blocks": 2}))).unwrap() - 1.012).abs()
                < 1e-9
        );
        assert!(
            (estimate_sats_per_vbyte(&estimate(json!({"feerate": 0.00025, "blocks": 6}))).unwrap() - 25.0).abs() < 1e-9
        );
        assert_eq!(estimate_sats_per_vbyte(&estimate(json!({"errors": ["Insufficient data"], "blocks": 0}))), None);
    }

    /// The template's transactions, sizes and rates (`test_template_projection_counts_vbytes_and_rates`).
    #[test]
    fn template_projection() {
        let template: BlockTemplate =
            serde_json::from_value(json!({"height": 1, "previousblockhash": "0".repeat(64), "curtime": 1,
            "bits": "b", "coinbasevalue": 1, "weightlimit": 4_000_000,
            "transactions": [{"txid": "a".repeat(64), "fee": 1250, "weight": 1000, "depends": []}]}))
            .unwrap();
        let projection = project_from_template(&template);
        assert_eq!((projection.transactions.len(), projection.vbytes), (1, 250));
        assert!((projection.transactions[0].fee_rate - 5.0).abs() < f64::EPSILON);
        // Several, in the template's order: highest rate first, equal rates as they came.
        let tx = |fee: u64, weight: u64| json!({"txid": "a".repeat(64), "fee": fee, "weight": weight, "depends": []});
        let template: BlockTemplate =
            serde_json::from_value(json!({"height": 1, "previousblockhash": "0".repeat(64), "curtime": 1,
            "bits": "b", "coinbasevalue": 1, "weightlimit": 4_000_000,
            "transactions": [tx(400, 400), tx(2000, 400), tx(800, 800), tx(4000, 800), tx(400, 400)]}))
            .unwrap();
        let sizes: Vec<(f64, u64)> =
            project_from_template(&template).transactions.iter().map(|t| (t.fee_rate, t.vbytes)).collect();
        assert_eq!(sizes, [(20.0, 100), (20.0, 200), (4.0, 100), (4.0, 200), (4.0, 100)]);
    }

    /// Stand-in transactions, and the capacity (`test_bucket_projection_draws_whole_synthetic_transactions`,
    /// `test_bucket_projection_respects_capacity`).
    #[test]
    fn bucket_projection() {
        let mut buckets = FeeBuckets::default();
        buckets.0[3] = 600;
        let projection = project_from_buckets(&buckets, BLOCK_CAPACITY_VBYTES);
        assert_eq!(projection.transactions.iter().map(|t| t.vbytes).collect::<Vec<_>>(), [250, 250]);
        assert_eq!(projection.vbytes, 600);

        let mut buckets = FeeBuckets::default();
        buckets.0[1] = 800;
        buckets.0[4] = 800;
        let projection = project_from_buckets(&buckets, 1000);
        assert_eq!((projection.buckets.0[4], projection.buckets.0[1]), (800, 200));
        assert_eq!(projection.vbytes, 1000);
        assert!(projection.transactions.is_sorted_by(|a, b| a.fee_rate >= b.fee_rate));
    }
}
