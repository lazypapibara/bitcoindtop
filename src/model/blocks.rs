//! The recent blocks the Blocks screen lists.
//!
//! Each block is read once, by height, and kept by hash (: at most two calls per new block).
//! The blocks are kept as a chain, newest first: each one's parent is the next one. A new tip that
//! doesn't follow the newest block held is a reorganisation, and the blocks it replaced are dropped,
//! to be read again; older blocks that don't link to the oldest held are refused, so a reorganisation
//! while they were being read never mixes two chains.

use crate::rpc::types::BlockStats;

/// How many recent blocks are kept: a day's worth, which the fee share over the last 144 blocks
/// needs, and more than the tallest table shows.
pub const RECENT: usize = 144;

/// A block as the screens show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// Its statistics, its hash among them.
    pub stats: BlockStats,
    /// Its miner, from the coinbase; empty when unknown.
    pub miner: String,
    /// Its parent's hash; `None` for the genesis block, or when it couldn't be read.
    pub previous: Option<String>,
}

/// The recent blocks, newest first, each the parent of the one before.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    /// Newest first.
    blocks: Vec<Summary>,
}

impl Recent {
    /// The blocks held, newest first.
    pub fn blocks(&self) -> &[Summary] {
        &self.blocks
    }

    /// Takes `block` as the new tip. Blocks at its height or above are replaced; if what is left
    /// isn't its parent, the chain has reorganised deeper than that and everything is dropped, to be
    /// read again.
    pub fn tip(&mut self, block: Summary) {
        let height = block.stats.height;
        let first = self.blocks.iter().position(|b| b.stats.height < height).unwrap_or(self.blocks.len());
        let mut kept = self.blocks.split_off(first);
        if kept.first().is_some_and(|parent| !links(&block, parent)) {
            kept.clear();
        }
        self.blocks = Vec::with_capacity(RECENT);
        self.blocks.push(block);
        self.blocks.extend(kept);
        self.blocks.truncate(RECENT);
    }

    /// The heights to read next, newest first: up to `count` below the oldest block held, until
    /// [`RECENT`] are held. None before the tip is known, nor below the genesis block.
    pub fn wanted(&self, count: usize) -> Vec<u64> {
        let Some(oldest) = self.blocks.last() else { return Vec::new() };
        let room = RECENT.saturating_sub(self.blocks.len()).min(count);
        let below = oldest.stats.height;
        (1..=u64::try_from(room).unwrap_or(0)).map_while(|step| below.checked_sub(step)).collect()
    }

    /// The heights between the newest block held and a new tip at `height`, oldest first, when more
    /// than the tip arrived at once and the older blocks are held to keep a chain: at most `count`;
    /// none when there is no gap, or a larger one, which a reorganisation or a long pause would make.
    pub fn missing_below(&self, height: u64, count: usize) -> Vec<u64> {
        let Some(newest) = self.blocks.first() else { return Vec::new() };
        if self.blocks.len() < 2 {
            return Vec::new();
        }
        let from = newest.stats.height.saturating_add(1);
        let gap = height.saturating_sub(from);
        if gap == 0 || gap > u64::try_from(count).unwrap_or(0) {
            return Vec::new();
        }
        (from..height).collect()
    }

    /// Adds `older` blocks, newest first, as read for [`Recent::wanted`]. Each must be the parent of
    /// the one before it; the first that isn't, and all after it, are refused. Returns how many were
    /// added.
    pub fn extend(&mut self, older: Vec<Summary>) -> usize {
        let mut added = 0;
        for block in older {
            if self.blocks.len() >= RECENT || !self.blocks.last().is_some_and(|child| links(child, &block)) {
                break;
            }
            self.blocks.push(block);
            added += 1;
        }
        added
    }
}

/// Whether `parent` is the block before `child`: one height below and, when the child's parent is
/// known, by hash. A child whose parent couldn't be read links by height alone, so after a
/// reorganisation in which that read failed, a few blocks of the old chain may stay below until
/// they leave the 144: only their intervals and miners are then out of date.
fn links(child: &Summary, parent: &Summary) -> bool {
    child.stats.height.checked_sub(1) == Some(parent.stats.height)
        && child.previous.as_ref().is_none_or(|hash| *hash == parent.stats.blockhash)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The block at `height` on chain `fork`, whose parent is on chain `parent_fork`.
    fn block(height: u64, fork: char, parent_fork: char) -> Summary {
        let hash = |h: u64, f: char| format!("{f}{h:063}");
        let stats: BlockStats = serde_json::from_value(serde_json::json!({
            "blockhash": hash(height, fork), "height": height, "time": 1_800_000_000 + height * 600,
            "mediantime": 0, "txs": 1, "total_size": 0, "total_weight": 0, "totalfee": 0, "subsidy": 0,
            "feerate_percentiles": [0, 0, 0, 0, 0], "minfeerate": 0, "maxfeerate": 0, "avgfeerate": 0,
            "swtxs": 0, "ins": 0, "outs": 0, "utxo_increase": 0
        }))
        .unwrap();
        Summary { stats, miner: String::new(), previous: height.checked_sub(1).map(|h| hash(h, parent_fork)) }
    }

    /// The heights held, newest first.
    fn heights(recent: &Recent) -> Vec<u64> {
        recent.blocks().iter().map(|b| b.stats.height).collect()
    }

    /// Tips stack up newest first, older blocks fill in below, and no more than [`RECENT`] are kept.
    #[test]
    fn fills_and_follows() {
        let mut recent = Recent::default();
        assert!(recent.wanted(24).is_empty());
        recent.tip(block(1000, 'a', 'a'));
        assert_eq!(recent.wanted(3), [999, 998, 997]);
        assert_eq!(recent.extend((997..=999).rev().map(|h| block(h, 'a', 'a')).collect()), 3);
        recent.tip(block(1001, 'a', 'a'));
        assert_eq!(heights(&recent), [1001, 1000, 999, 998, 997]);
        let older: Vec<Summary> = (700..=996).rev().map(|h| block(h, 'a', 'a')).collect();
        assert_eq!(recent.extend(older), RECENT - 5);
        assert_eq!(recent.blocks().len(), RECENT);
        assert!(recent.wanted(24).is_empty());
        recent.tip(block(1002, 'a', 'a'));
        assert_eq!(recent.blocks().len(), RECENT);
        assert_eq!(recent.blocks()[0].stats.height, 1002);
    }

    /// A new block at a height already held replaces it and what was above; one whose parent isn't
    /// held drops everything; older blocks of another chain are refused.
    #[test]
    fn reorganisations() {
        let mut recent = Recent::default();
        recent.tip(block(1000, 'a', 'a'));
        recent.extend((990..=999).rev().map(|h| block(h, 'a', 'a')).collect());
        recent.tip(block(1001, 'a', 'a'));
        // One block replaced: b at 1001 on top of a at 1000.
        recent.tip(block(1001, 'b', 'a'));
        assert_eq!(heights(&recent)[..2], [1001, 1000]);
        assert!(recent.blocks()[0].stats.blockhash.starts_with('b'));
        // Two replaced: c at 1000 on top of a at 999, then c at 1001.
        recent.tip(block(1000, 'c', 'a'));
        recent.tip(block(1001, 'c', 'c'));
        assert_eq!(heights(&recent)[..3], [1001, 1000, 999]);
        // A tip whose parent isn't held: deeper than the blocks held know; start again from it.
        recent.tip(block(1002, 'd', 'd'));
        assert_eq!(heights(&recent), [1002]);
        // Older blocks of another chain are refused from the first that doesn't link.
        let mixed = vec![block(1001, 'd', 'd'), block(1000, 'd', 'e'), block(999, 'f', 'f')];
        assert_eq!(recent.extend(mixed), 2);
        assert_eq!(heights(&recent), [1002, 1001, 1000]);
    }

    /// Blocks that came together are asked for between the newest held and the new tip, oldest
    /// first; no gap, a gap too large, or only the tip held, ask for nothing.
    #[test]
    fn gaps() {
        let mut recent = Recent::default();
        recent.tip(block(1000, 'a', 'a'));
        assert!(recent.missing_below(1003, 12).is_empty());
        recent.extend(vec![block(999, 'a', 'a')]);
        assert_eq!(recent.missing_below(1003, 12), [1001, 1002]);
        assert!(recent.missing_below(1001, 12).is_empty() && recent.missing_below(1000, 12).is_empty());
        assert!(recent.missing_below(1020, 12).is_empty());
        for h in recent.missing_below(1003, 12) {
            recent.tip(block(h, 'a', 'a'));
        }
        recent.tip(block(1003, 'a', 'a'));
        assert_eq!(heights(&recent), [1003, 1002, 1001, 1000, 999]);
    }

    /// Nothing is wanted below the genesis block, and a block whose parent couldn't be read links by
    /// height alone.
    #[test]
    fn edges() {
        let mut recent = Recent::default();
        recent.tip(block(2, 'a', 'a'));
        assert_eq!(recent.wanted(24), [1, 0]);
        let mut unknown = block(1, 'a', 'a');
        unknown.previous = None;
        recent.blocks.last_mut().unwrap().previous = None;
        assert_eq!(recent.extend(vec![unknown, block(0, 'a', 'a')]), 2);
        assert!(recent.wanted(24).is_empty());
    }
}
