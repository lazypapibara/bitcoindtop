//! What the Node screen shows beyond the overview's reads: the node's
//! uptime, indexes, chain tips by status and private broadcast, and the RPC latency.

use std::collections::VecDeque;

use crate::rpc::types::{ChainTip, IndexInfo};

/// How many RPC timings the latency is taken over: about two minutes at the default interval.
pub const LATENCY_SAMPLES: usize = 60;

/// The statuses of `getchaintips`, in the order shown; any other is listed after them.
pub const TIP_STATUSES: [&str; 5] = ["active", "valid-fork", "valid-headers", "headers-only", "invalid"];

/// The chain tips of one status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tips {
    /// The status, such as `valid-fork`.
    pub status: String,
    /// How many tips have it.
    pub count: usize,
    /// The highest of them.
    pub highest: Option<u64>,
}

/// The chain tips by status: every one of [`TIP_STATUSES`] but `invalid`, even with none, then
/// `invalid` and any other status the node reports, when it does. One pass over the tips, whatever
/// their number and statuses.
pub fn tips(all: &[ChainTip]) -> Vec<Tips> {
    let mut statuses: Vec<Tips> =
        TIP_STATUSES.iter().take(4).map(|s| Tips { status: (*s).to_owned(), ..Tips::default() }).collect();
    let mut index: std::collections::HashMap<&str, usize> =
        TIP_STATUSES.iter().take(4).enumerate().map(|(i, s)| (*s, i)).collect();
    for tip in all {
        let i = *index.entry(tip.status.as_str()).or_insert_with(|| {
            statuses.push(Tips { status: tip.status.clone(), ..Tips::default() });
            statuses.len() - 1
        });
        if let Some(entry) = statuses.get_mut(i) {
            entry.count += 1;
            entry.highest = entry.highest.max(Some(tip.height));
        }
    }
    statuses
}

/// Whether the node broadcasts transactions privately, and how many are queued.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrivateBroadcast {
    /// Not read yet, or the read failed.
    #[default]
    Unknown,
    /// The node runs without `-privatebroadcast`.
    Off,
    /// On, with this many transactions being broadcast.
    Queued(usize),
}

/// What the Node screen reads, each part as last read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    /// `uptime`: seconds since the node started.
    pub uptime: Option<u64>,
    /// `getindexinfo`: each index by name.
    pub indexes: Option<Vec<(String, IndexInfo)>>,
    /// `getchaintips`, by status.
    pub tips: Option<Vec<Tips>>,
    /// `getprivatebroadcastinfo`.
    pub private_broadcast: PrivateBroadcast,
}

/// The time the node takes to answer, over the last [`LATENCY_SAMPLES`] calls timed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Latency {
    /// Milliseconds, oldest first.
    samples: VecDeque<u32>,
}

impl Latency {
    /// Adds a call that took `milliseconds`.
    pub fn push(&mut self, milliseconds: u32) {
        if self.samples.len() == LATENCY_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(milliseconds);
    }

    /// The median and the longest, once a call has been timed.
    pub fn median_and_max(&self) -> Option<(u32, u32)> {
        let mut sorted: Vec<u32> = self.samples.iter().copied().collect();
        sorted.sort_unstable();
        Some((*sorted.get(sorted.len() / 2)?, *sorted.last()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tip at `height` with `status`.
    fn tip(height: u64, status: &str) -> ChainTip {
        ChainTip { height, hash: String::new(), branchlen: 1, status: status.to_owned() }
    }

    /// The usual statuses always, others when present, each with its count and highest tip.
    #[test]
    fn tips_by_status() {
        let all = [tip(900, "active"), tip(890, "valid-fork"), tip(870, "valid-fork"), tip(800, "invalid")];
        let shown: Vec<(String, usize, Option<u64>)> =
            tips(&all).into_iter().map(|t| (t.status, t.count, t.highest)).collect();
        assert_eq!(
            shown,
            [
                ("active".to_owned(), 1, Some(900)),
                ("valid-fork".to_owned(), 2, Some(890)),
                ("valid-headers".to_owned(), 0, None),
                ("headers-only".to_owned(), 0, None),
                ("invalid".to_owned(), 1, Some(800)),
            ]
        );
    }

    /// The median and the longest of the last calls only.
    #[test]
    fn latency() {
        let mut latency = Latency::default();
        assert_eq!(latency.median_and_max(), None);
        for ms in [4, 3, 31, 5, 4] {
            latency.push(ms);
        }
        assert_eq!(latency.median_and_max(), Some((4, 31)));
        for _ in 0..LATENCY_SAMPLES {
            latency.push(2);
        }
        assert_eq!(latency.median_and_max(), Some((2, 2)));
    }
}
