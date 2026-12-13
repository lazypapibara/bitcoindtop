//! The plain-text summary printed when the output isn't a terminal, of the simulated node
//! under `--demo` or of the real node.
//!
//! It reads the node only through [`Rpc`], so the same code summarises both, and every number goes
//! through the model and the formatting the screens use. It opens no socket of its own.

use crate::model::{chain, fees, miner, peers, projected};
use crate::price::Currency;
use crate::rpc::types::{
    EstimateSmartFee, GetBlock, GetBlockHash, GetBlockHeader, GetBlockStats, GetBlockTemplate, GetBlockchainInfo,
    GetMempoolFeeRateDiagram, GetMempoolInfo, GetNetTotals, GetPeerInfo, Uptime,
};
use crate::rpc::{Rpc, RpcError};
use crate::{format, sanitize};

/// The price shown in the demo, which never fetches one.
const DEMO_PRICE_USD: f64 = 97_000.0;

/// A summary of what `rpc` reports at `now` (seconds since 1970). With `demo`, the currency asked
/// for, it ends with the demo's fixed price; the real price is fetched only by the dashboard.
pub fn summary<R: Rpc>(rpc: &R, now: u64, demo: Option<Currency>) -> Result<String, RpcError> {
    let chain_info = rpc.request(&GetBlockchainInfo)?;
    let height = chain_info.blocks;
    let mut out = String::new();
    // The node's own text (the chain's name, peers' clients and connection types) is shown escaped,
    // as on the screens: printed to a terminal, an escape sequence in it would act.
    let mut line = |label: &str, text: String| {
        out.push_str(&format!("{label:<11}{}\n", sanitize::for_screen(&text)));
    };

    line(
        "Chain",
        format!(
            "{}, block {} (headers {}), last block {} ago",
            chain_info.chain,
            format::count(height),
            format::count(chain_info.headers),
            format::time_since_block(now.saturating_sub(chain_info.time))
        ),
    );
    let epoch_start = height - height % chain::EPOCH_BLOCKS;
    let start_hash = rpc.request(&GetBlockHash { height: epoch_start })?;
    let start_time = rpc.request(&GetBlockHeader { hash: start_hash.0 })?.time;
    let epoch = chain::epoch(height, start_time, chain_info.time);
    let change = epoch.change.map_or_else(|| "not yet known".to_owned(), |c| format!("{:+.1} %", c * 100.0));
    line(
        "Difficulty",
        format!(
            "{:.3e}; epoch {}/{}, {change} at the retarget around {}",
            chain_info.difficulty,
            epoch.blocks_done,
            chain::EPOCH_BLOCKS,
            crate::time::date(epoch.retarget_at)
        ),
    );
    let halving = chain::next_halving(height, now).map_or_else(
        || "no next halving".to_owned(),
        |h| {
            format!(
                "next halving in {} blocks, around {}",
                format::count(h.blocks_left),
                crate::time::date(h.expected_at)
            )
        },
    );
    line("Subsidy", format!("{} BTC; {halving}", chain::subsidy(height) as f64 / 1e8));

    let mempool = rpc.request(&GetMempoolInfo)?;
    line(
        "Mempool",
        format!(
            "{} tx, {} ({} of {} memory); min fee {:.2} sat/vB",
            format::count(mempool.size),
            format::bytes(mempool.bytes as f64, 1),
            format::bytes(mempool.usage as f64, 0),
            format::bytes(mempool.maxmempool as f64, 0),
            mempool.mempoolminfee * 100_000.0
        ),
    );
    let bands = projected::bands(&rpc.request(&GetMempoolFeeRateDiagram)?.0);
    let bands: Vec<String> = (0..fees::FEE_BANDS.len())
        .rev()
        .filter_map(|i| {
            bands
                .get(i)
                .filter(|&&v| v > 0)
                .map(|&v| format!("{} {}", fees::FeeBuckets::label(i), format::bytes(v as f64, 0)))
        })
        .collect();
    line("Fee bands", format!("{} (from the fee-rate diagram)", bands.join(", ")));
    let estimates: Vec<String> = rpc
        .request_batch(&fees::ESTIMATE_TARGETS.map(|target| EstimateSmartFee { target }))?
        .into_iter()
        .zip(fees::ESTIMATE_TARGETS)
        .map(|(estimate, target)| match estimate.ok().as_ref().and_then(fees::estimate_sats_per_vbyte) {
            Some(rate) => format!("{target} blocks {rate:.1}"),
            None => format!("{target} blocks ?"),
        })
        .collect();
    line("Estimates", format!("{} sat/vB", estimates.join(", ")));
    let template = rpc.request(&GetBlockTemplate)?;
    let next = fees::project_from_template(&template);
    // An empty template, as right after a block, has no fee range.
    let range = next
        .transactions
        .iter()
        .map(|tx| tx.fee_rate)
        .fold(None, |range: Option<(f64, f64)>, rate| {
            Some(range.map_or((rate, rate), |(low, high)| (low.min(rate), high.max(rate))))
        })
        .map(|(low, high)| format!(", {low:.1}–{high:.1} sat/vB"))
        .unwrap_or_default();
    line(
        "Next block",
        format!(
            "{} tx, {}{range} (from the template)",
            format::count(next.transactions.len() as u64),
            format::bytes(next.vbytes as f64, 0)
        ),
    );

    let peer_info = rpc.request(&GetPeerInfo)?.0;
    let summary = peers::summarize(&peer_info);
    let types: Vec<String> = summary.outbound_types.iter().map(|(kind, n)| format!("{kind} {n}")).collect();
    let totals = rpc.request(&GetNetTotals)?;
    let uptime = rpc.request(&Uptime)?.max(1);
    line(
        "Network",
        format!(
            "{} peers ({}), v2 {}; on average ↓ {} ↑ {}",
            peer_info.len(),
            types.join(", "),
            summary.v2,
            format::rate(totals.totalbytesrecv as f64 / uptime as f64),
            format::rate(totals.totalbytessent as f64 / uptime as f64)
        ),
    );
    let clients: Vec<String> = summary.clients.iter().take(3).map(|(client, n)| format!("{client} ×{n}")).collect();
    line("Clients", clients.join(", "));

    let block = rpc.request(&GetBlock { hash: chain_info.bestblockhash.clone() })?;
    let stats = rpc.request(&GetBlockStats { height })?;
    let pool = block.coinbase_tx.as_ref().map_or_else(|| "?".to_owned(), |tx| miner::miner(&tx.coinbase));
    line(
        "Last block",
        format!(
            "{} by {pool}, {} tx, {}, fees {:.4} BTC, median {} sat/vB",
            format::count(height),
            format::count(stats.txs),
            format::bytes(stats.total_size as f64, 1),
            stats.totalfee as f64 / 1e8,
            stats.feerate_percentiles[2]
        ),
    );
    if let Some(currency) = demo {
        line(
            "Price",
            format!("{} (demo value; --demo never connects anywhere)", format::fiat(DEMO_PRICE_USD, Currency::Usd, 0)),
        );
        if currency != Currency::Usd {
            line("", format!("--currency {currency} applies to the real price only"));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::rpc::sim::SimulatedNode;
    use crate::rpc::types::Call;

    /// The simulated node, with escape sequences in the chain's name, the peers' clients and their
    /// connection types, as a forged node could send them; the methods called, counted.
    struct Forged {
        node: SimulatedNode,
        calls: std::cell::RefCell<Vec<&'static str>>,
        /// Whether the block template comes with no transactions.
        empty_template: bool,
    }

    impl Rpc for Forged {
        fn request<C: Call>(&self, call: &C) -> Result<C::Response, RpcError> {
            self.calls.borrow_mut().push(C::METHOD);
            let mut value = self.node.answer(C::METHOD, &call.params())?;
            let hostile = "x\u{1b}]0;title\u{7}\u{1b}[2Jy";
            if C::METHOD == "getblockchaininfo" {
                value["chain"] = Value::from(format!("main{hostile}"));
            }
            if self.empty_template && C::METHOD == "getblocktemplate" {
                value["transactions"] = Value::Array(Vec::new());
            }
            if let Some(peers) = value.as_array_mut().filter(|_| C::METHOD == "getpeerinfo") {
                for peer in peers {
                    peer["subver"] = Value::from(format!("/Satoshi:31.0.0/{hostile}"));
                    peer["connection_type"] = Value::from("feeler\u{1b}[2J\u{1b}[31m");
                }
            }
            crate::rpc::decode::<C>(value)
        }

        fn request_batch<C: Call>(&self, calls: &[C]) -> Result<Vec<Result<C::Response, RpcError>>, RpcError> {
            Ok(calls.iter().map(|call| self.request(call)).collect())
        }
    }

    /// The node's text reaches the summary escaped, and the summary of a real node calls only the
    /// methods a screen calls, none of [`crate::rpc::NOT_CALLED_YET`].
    #[test]
    fn forged_text_escaped() {
        let forged =
            Forged { node: SimulatedNode::at(5 * 3600), calls: std::cell::RefCell::default(), empty_template: false };
        let text = summary(&forged, 1_780_000_000 + 5 * 3600, None).unwrap();
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'), "{text:?}");
        assert!(text.contains("main"), "{text}");
        for method in forged.calls.borrow().iter() {
            assert!(!crate::rpc::NOT_CALLED_YET.contains(method), "{method}");
        }
    }

    /// An empty template, as right after a block, gives the next block without a fee range.
    #[test]
    fn empty_template() {
        let forged =
            Forged { node: SimulatedNode::at(5 * 3600), calls: std::cell::RefCell::default(), empty_template: true };
        let text = summary(&forged, 1_780_000_000 + 5 * 3600, None).unwrap();
        let next = text.lines().find(|line| line.starts_with("Next block")).unwrap();
        assert!(next.ends_with("0 tx, 0 B (from the template)"), "{next}");
    }

    /// The summary covers every part, from the simulated node.
    #[test]
    fn summarises_the_simulated_node() {
        let node = SimulatedNode::at(5 * 3600);
        let now = 1_780_000_000 + 5 * 3600;
        let text = summary(&node, now, Some(Currency::Usd)).unwrap();
        for label in [
            "Chain",
            "Difficulty",
            "Subsidy",
            "Mempool",
            "Fee bands",
            "Estimates",
            "Next block",
            "Network",
            "Clients",
            "Last block",
            "Price",
        ] {
            assert!(text.lines().any(|line| line.starts_with(label)), "{label} missing:\n{text}");
        }
        assert!(text.contains("3.125 BTC"), "{text}");
        assert!(!text.contains('\u{1b}'));
        let real = summary(&node, now, None).unwrap();
        assert!(real.lines().any(|line| line.starts_with("Last block")), "{real}");
        assert!(!real.contains("Price"), "{real}");
    }
}
