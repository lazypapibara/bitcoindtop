//! Any fee-rate diagram, whatever its weights and fees: projected blocks and fee bands without a
//! crash.

#![no_main]

use bitcoindtop::model::projected::{self, FINE_BANDS, NARROW_BANDS};
use bitcoindtop::rpc::types::FeeRatePoint;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Sixteen bytes a point: its weight, then its fee as the bits of an f64.
    let diagram: Vec<FeeRatePoint> = data
        .chunks_exact(16)
        .map(|chunk| {
            let (weight, fee) = chunk.split_at(8);
            FeeRatePoint {
                weight: u64::from_le_bytes(weight.try_into().unwrap_or_default()),
                fee: f64::from_bits(u64::from_le_bytes(fee.try_into().unwrap_or_default())),
            }
        })
        .collect();
    for count in [1, 2, 8] {
        for block in projected::blocks(&diagram, count) {
            assert!(block.blocks >= 1);
        }
    }
    // The projection worked out once holds what the blocks and bands give when worked out
    // directly; fees may differ in their last bits, summed in another order. Among subnormal
    // numbers one step is a large fraction of the value, so a difference that small passes too.
    let projection = projected::Projection::of(&diagram);
    for count in 1..=projected::SERIES {
        let (kept, direct) = (projection.first(count), projected::blocks(&diagram, count));
        assert_eq!(kept.len(), direct.len());
        for (a, b) in kept.iter().zip(&direct) {
            let close = |x: f64, y: f64| {
                x == y
                    || (x - y).abs() <= 1e-12 * x.abs().max(y.abs())
                    || (x - y).abs() <= 1e-300
                    || (x.is_nan() && y.is_nan())
            };
            assert!(close(a.fees, b.fees), "{a:?} {b:?}");
            assert_eq!((a.weight, a.blocks), (b.weight, b.blocks));
            assert!(
                close(a.max_rate, b.max_rate) && close(a.min_rate, b.min_rate) && close(a.median_rate, b.median_rate)
            );
        }
    }
    assert!(projection.first(0).len() <= 1 && projection.first(100).len() <= projected::SERIES);
    assert_eq!(projection.bands, projected::bands(&diagram));
    assert_eq!(projection.fine, projected::bands_in(&diagram, &FINE_BANDS));
    assert_eq!(projection.narrow, projected::bands_in(&diagram, &NARROW_BANDS));
});
