//! Typed requests and responses for every allowlisted method.
//!
//! Each request type implements [`Call`]: its method name, its parameters and the type its answer is
//! read into. Responses declare only the fields bitcoindtop shows or derives values from; every
//! other field is ignored, so a new field in a later Core release changes nothing.
//! Types are checked as they are read: a count can't be negative, a flag must be a boolean, and a
//! response of the wrong shape is an error naming the method. Amounts are in BTC as Core sends
//! them, except where Core sends satoshis (`getblockstats`, `getblocktemplate`).
//!
//! Text in these types (user agents, addresses, warnings) comes from the network and is sanitised
//! where it is shown, never here.
//!
//! Checked against the release notes from Core 31.0 to the current release: fields removed
//! since (`startingheight`, `fullrbf`, `bip125-replaceable`) aren't read; new fields such as
//! `backgroundvalidation`, `estimator` and `asmap_version` are ignored until a screen needs them.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// Reads a block height, refusing one no chain can reach for millennia, so a broken or hostile node
/// can't feed the model numbers that overflow its arithmetic.
fn height<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let value = u64::deserialize(deserializer)?;
    if value > crate::limits::MAX_HEIGHT {
        return Err(serde::de::Error::custom(format!("block height {value} is beyond any real chain")));
    }
    Ok(value)
}

/// Reads a block hash: exactly 64 lowercase hexadecimal digits, so a broken or hostile node can't
/// make bitcoindtop hold megabytes of text in the 144 blocks it keeps, nor draw anything but hex.
fn hash<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
    if is_hash(&text) {
        Ok(text.into_owned())
    } else {
        Err(serde::de::Error::custom("a block hash isn't 64 hexadecimal digits"))
    }
}

/// [`hash`] for a hash that may be missing, such as the genesis block's parent.
fn optional_hash<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    /// A present hash, read by [`hash`].
    struct Present(#[serde(deserialize_with = "hash")] String);
    Ok(Option::<Present>::deserialize(deserializer)?.map(|Present(text)| text))
}

/// Whether `text` is 64 lowercase hexadecimal digits.
pub fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Text of at most `N` bytes, so a broken or hostile node can't make bitcoindtop hold megabytes of
/// it in every peer it lists and every event it keeps.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Short<const N: usize>(pub String);

impl<'de, const N: usize> Deserialize<'de> for Short<N> {
    /// A string of at most `N` bytes.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        if text.len() > N {
            return Err(serde::de::Error::custom(format!("a text of {} bytes is longer than {N}", text.len())));
        }
        Ok(Self(text.into_owned()))
    }
}

/// [`Short`] for a field, as a plain string.
fn short<'de, D: serde::Deserializer<'de>, const N: usize>(deserializer: D) -> Result<String, D::Error> {
    Short::<N>::deserialize(deserializer).map(|Short(text)| text)
}

/// [`short`] for a field that may be missing.
fn optional_short<'de, D: serde::Deserializer<'de>, const N: usize>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<Short<N>>::deserialize(deserializer)?.map(|Short(text)| text))
}

/// Hexadecimal digits, at most `N` of them, or nothing.
fn hex<'de, D: serde::Deserializer<'de>, const N: usize>(deserializer: D) -> Result<String, D::Error> {
    let text = short::<D, N>(deserializer)?;
    if text.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(text)
    } else {
        Err(serde::de::Error::custom("not hexadecimal"))
    }
}

/// A list of at most `N` items; a longer one is refused as soon as its item `N + 1` is reached, before
/// the rest is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limited<T, const N: usize>(pub Vec<T>);

impl<T, const N: usize> Default for Limited<T, N> {
    /// An empty list.
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for Limited<T, N> {
    /// A JSON array of at most `N` items.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// Reads the items one by one.
        struct Items<T, const N: usize>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const N: usize> serde::de::Visitor<'de> for Items<T, N> {
            type Value = Limited<T, N>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "a list of at most {N} items")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    if items.len() >= N {
                        return Err(serde::de::Error::custom(format!("more than {N} items")));
                    }
                    items.push(item);
                }
                Ok(Limited(items))
            }
        }
        deserializer.deserialize_seq(Items(std::marker::PhantomData))
    }
}

/// A map of at most `N` entries, each key at most [`crate::limits::NAME_BYTES`] long; a larger one is
/// refused as soon as its entry `N + 1` is reached.
#[derive(Clone, Debug, PartialEq)]
pub struct LimitedMap<V, const N: usize>(pub BTreeMap<String, V>);

impl<'de, V: Deserialize<'de>, const N: usize> Deserialize<'de> for LimitedMap<V, N> {
    /// A JSON object of at most `N` entries with short keys.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// Reads the entries one by one.
        struct Entries<V, const N: usize>(std::marker::PhantomData<V>);
        impl<'de, V: Deserialize<'de>, const N: usize> serde::de::Visitor<'de> for Entries<V, N> {
            type Value = LimitedMap<V, N>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "a map of at most {N} entries")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = BTreeMap::new();
                while let Some((Short(key), value)) = map.next_entry::<Short<{ crate::limits::NAME_BYTES }>, V>()? {
                    if entries.len() >= N {
                        return Err(serde::de::Error::custom(format!("more than {N} entries")));
                    }
                    entries.insert(key, value);
                }
                Ok(LimitedMap(entries))
            }
        }
        deserializer.deserialize_map(Entries(std::marker::PhantomData))
    }
}

/// At most [`crate::limits::WARNINGS_READ`] warnings of at most [`crate::limits::WARNING_BYTES`]
/// each.
fn warnings<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let Limited(warnings) =
        Limited::<Short<{ crate::limits::WARNING_BYTES }>, { crate::limits::WARNINGS_READ }>::deserialize(
            deserializer,
        )?;
    Ok(warnings.into_iter().map(|Short(text)| text).collect())
}

/// A list of at most `COUNT` names, each at most [`crate::limits::NAME_BYTES`] long.
fn names<'de, D: serde::Deserializer<'de>, const COUNT: usize>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let Limited(names) = Limited::<Short<{ crate::limits::NAME_BYTES }>, COUNT>::deserialize(deserializer)?;
    Ok(names.into_iter().map(|Short(name)| name).collect())
}

/// A list of at most `N` items, as a plain vector.
fn limited<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    Limited::<T, N>::deserialize(deserializer).map(|Limited(items)| items)
}

/// A map of at most `N` entries, as a plain map.
fn limited_map<'de, D: serde::Deserializer<'de>, V: Deserialize<'de>, const N: usize>(
    deserializer: D,
) -> Result<BTreeMap<String, V>, D::Error> {
    LimitedMap::<V, N>::deserialize(deserializer).map(|LimitedMap(map)| map)
}

/// A block hash answered on its own, as by `getblockhash`, checked as every hash read: 64 lowercase
/// hexadecimal digits ([`is_hash`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockHash(pub String);

impl<'de> Deserialize<'de> for BlockHash {
    /// 64 lowercase hexadecimal digits.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        hash(deserializer).map(Self)
    }
}

/// A call to one allowlisted method.
pub trait Call {
    /// The method's name, which must be in [`super::ALLOWED_METHODS`].
    const METHOD: &'static str;
    /// What the answer is read into.
    type Response: DeserializeOwned;
    /// The parameters, as a JSON array.
    fn params(&self) -> Value {
        json!([])
    }
}

/// Declares a call without parameters.
macro_rules! simple_call {
    ($(#[$doc:meta])* $name:ident, $method:literal, $response:ty) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default)]
        pub struct $name;

        impl Call for $name {
            const METHOD: &'static str = $method;
            type Response = $response;
        }
    };
}

simple_call!(/// `getblockchaininfo`.
    GetBlockchainInfo, "getblockchaininfo", BlockchainInfo);
simple_call!(/// `getnetworkinfo`.
    GetNetworkInfo, "getnetworkinfo", NetworkInfo);
simple_call!(/// `getmempoolinfo`.
    GetMempoolInfo, "getmempoolinfo", MempoolInfo);
simple_call!(/// `getmininginfo`.
    GetMiningInfo, "getmininginfo", MiningInfo);
simple_call!(/// `getnettotals`.
    GetNetTotals, "getnettotals", NetTotals);
simple_call!(/// `getpeerinfo`: at most [`crate::limits::PEERS_READ`] peers.
    GetPeerInfo, "getpeerinfo", Limited<PeerInfo, { crate::limits::PEERS_READ }>);
simple_call!(/// `getaddrmaninfo`: counts per network, and `all_networks`.
    GetAddrmanInfo, "getaddrmaninfo", LimitedMap<AddrmanCounts, { crate::limits::NETWORKS_READ }>);
simple_call!(/// `listbanned`: at most [`crate::limits::BANS_READ`] bans.
    ListBanned, "listbanned", Limited<Banned, { crate::limits::BANS_READ }>);
simple_call!(/// `getindexinfo`: each index by name, at most [`crate::limits::NAMES_READ`].
    GetIndexInfo, "getindexinfo", LimitedMap<IndexInfo, { crate::limits::NAMES_READ }>);
simple_call!(/// `getrpcinfo`.
    GetRpcInfo, "getrpcinfo", RpcInfo);
simple_call!(/// `getprivatebroadcastinfo`: the transactions queued. A node without
    /// `-privatebroadcast` answers with an error instead.
    GetPrivateBroadcastInfo, "getprivatebroadcastinfo", PrivateBroadcastInfo);
simple_call!(/// `uptime`, in seconds.
    Uptime, "uptime", u64);
simple_call!(/// `getchaintips`: at most [`crate::limits::CHAIN_TIPS_READ`].
    GetChainTips, "getchaintips", Limited<ChainTip, { crate::limits::CHAIN_TIPS_READ }>);
simple_call!(/// `getbestblockhash`.
    GetBestBlockHash, "getbestblockhash", BlockHash);
simple_call!(/// `getmempoolfeeratediagram`: the cumulative fee against the cumulative weight of the
    /// mempool's chunks, best first.
    GetMempoolFeeRateDiagram, "getmempoolfeeratediagram", Limited<FeeRatePoint, { crate::limits::DIAGRAM_POINTS_READ }>);

/// `estimatesmartfee` for confirmation within `target` blocks.
#[derive(Clone, Copy, Debug)]
pub struct EstimateSmartFee {
    /// The confirmation target, in blocks.
    pub target: u16,
}

impl Call for EstimateSmartFee {
    const METHOD: &'static str = "estimatesmartfee";
    type Response = SmartFee;
    fn params(&self) -> Value {
        json!([self.target])
    }
}

/// `getblocktemplate` with the segwit rule, as Core requires.
#[derive(Clone, Copy, Debug, Default)]
pub struct GetBlockTemplate;

impl Call for GetBlockTemplate {
    const METHOD: &'static str = "getblocktemplate";
    type Response = BlockTemplate;
    fn params(&self) -> Value {
        json!([{"rules": ["segwit"]}])
    }
}

/// `getblockhash` at `height`.
#[derive(Clone, Copy, Debug)]
pub struct GetBlockHash {
    /// The height.
    pub height: u64,
}

impl Call for GetBlockHash {
    const METHOD: &'static str = "getblockhash";
    type Response = BlockHash;
    fn params(&self) -> Value {
        json!([self.height])
    }
}

/// `getblockheader` of the block `hash`.
#[derive(Clone, Debug)]
pub struct GetBlockHeader {
    /// The block's hash.
    pub hash: String,
}

impl Call for GetBlockHeader {
    const METHOD: &'static str = "getblockheader";
    type Response = BlockHeader;
    fn params(&self) -> Value {
        json!([self.hash, true])
    }
}

/// `getblock` of the block `hash`, with txids (verbosity 1).
#[derive(Clone, Debug)]
pub struct GetBlock {
    /// The block's hash.
    pub hash: String,
}

impl Call for GetBlock {
    const METHOD: &'static str = "getblock";
    type Response = Block;
    fn params(&self) -> Value {
        json!([self.hash, 1])
    }
}

/// `getblockstats` at `height`.
#[derive(Clone, Copy, Debug)]
pub struct GetBlockStats {
    /// The height.
    pub height: u64,
}

impl Call for GetBlockStats {
    const METHOD: &'static str = "getblockstats";
    type Response = BlockStats;
    fn params(&self) -> Value {
        json!([self.height])
    }
}

/// `getblockchaininfo`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BlockchainInfo {
    /// `main`, `test`, `testnet4`, `signet` or `regtest`.
    #[serde(deserialize_with = "short::<_, { crate::limits::NAME_BYTES }>")]
    pub chain: String,
    /// Height of the best validated block.
    #[serde(deserialize_with = "height")]
    pub blocks: u64,
    /// Height of the best known header.
    #[serde(deserialize_with = "height")]
    pub headers: u64,
    /// Hash of the best block.
    #[serde(deserialize_with = "hash")]
    pub bestblockhash: String,
    /// Current difficulty.
    pub difficulty: f64,
    /// Time of the best block, seconds since 1970.
    pub time: u64,
    /// Median time of the last 11 blocks.
    pub mediantime: u64,
    /// Estimated share of the chain verified, 0 to 1.
    pub verificationprogress: f64,
    /// Whether the node is in initial block download.
    pub initialblockdownload: bool,
    /// Size of the block and undo files.
    pub size_on_disk: u64,
    /// Whether the node prunes old blocks.
    pub pruned: bool,
    /// Warnings for the operator.
    #[serde(deserialize_with = "warnings")]
    pub warnings: Vec<String>,
}

/// `getnetworkinfo`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct NetworkInfo {
    /// The version, such as 310000.
    pub version: u64,
    /// The user agent, such as `/Satoshi:31.0.0/`.
    #[serde(deserialize_with = "short::<_, { crate::limits::USER_AGENT_BYTES }>")]
    pub subversion: String,
    /// The P2P protocol version.
    pub protocolversion: u64,
    /// All connections.
    pub connections: u32,
    /// Inbound connections.
    pub connections_in: u32,
    /// Outbound connections.
    pub connections_out: u32,
    /// Whether P2P networking is on.
    pub networkactive: bool,
    /// Each network's reachability and proxy.
    #[serde(deserialize_with = "limited::<_, _, { crate::limits::NETWORKS_READ }>")]
    pub networks: Vec<NetworkReach>,
    /// The node's own addresses, such as its onion address.
    #[serde(deserialize_with = "limited::<_, _, { crate::limits::LOCAL_ADDRESSES_READ }>")]
    pub localaddresses: Vec<LocalAddress>,
    /// The services it offers, by name.
    #[serde(default, deserialize_with = "names::<_, { crate::limits::NAMES_READ }>")]
    pub localservicesnames: Vec<String>,
    /// Minimum relay fee rate, BTC/kvB.
    pub relayfee: f64,
    /// Incremental relay fee rate, BTC/kvB.
    pub incrementalfee: f64,
    /// Warnings for the operator.
    #[serde(deserialize_with = "warnings")]
    pub warnings: Vec<String>,
}

/// One network in `getnetworkinfo.networks`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct NetworkReach {
    /// `ipv4`, `ipv6`, `onion`, `i2p` or `cjdns`.
    #[serde(deserialize_with = "short::<_, { crate::limits::NAME_BYTES }>")]
    pub name: String,
    /// Whether the node is limited to other networks.
    pub limited: bool,
    /// Whether the network can be reached.
    pub reachable: bool,
    /// The proxy used for it, empty for none.
    #[serde(deserialize_with = "short::<_, { crate::limits::ADDRESS_BYTES }>")]
    pub proxy: String,
    /// Whether the proxy gets random credentials per connection.
    pub proxy_randomize_credentials: bool,
}

/// One of the node's own addresses.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct LocalAddress {
    /// The address.
    #[serde(deserialize_with = "short::<_, { crate::limits::ADDRESS_BYTES }>")]
    pub address: String,
    /// Its port.
    pub port: u16,
    /// How often peers reported it.
    pub score: u32,
}

/// `getmempoolinfo`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct MempoolInfo {
    /// Whether the mempool is fully loaded.
    pub loaded: bool,
    /// Transactions.
    pub size: u64,
    /// Sum of their virtual sizes.
    pub bytes: u64,
    /// Memory used.
    pub usage: u64,
    /// Sum of their fees, BTC.
    pub total_fee: f64,
    /// Memory limit.
    pub maxmempool: u64,
    /// The lowest fee rate accepted now, BTC/kvB.
    pub mempoolminfee: f64,
    /// The relay floor, BTC/kvB.
    pub minrelaytxfee: f64,
    /// Fee rate increment for replacements, BTC/kvB.
    pub incrementalrelayfee: f64,
    /// Transactions not yet seen by any peer.
    pub unbroadcastcount: u64,
    /// Largest data carrier output relayed.
    pub maxdatacarriersize: Option<u64>,
    /// Whether bare multisig is relayed.
    pub permitbaremultisig: Option<bool>,
}

/// `getmininginfo`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct MiningInfo {
    /// Height of the best block.
    #[serde(deserialize_with = "height")]
    pub blocks: u64,
    /// Current difficulty.
    pub difficulty: f64,
    /// Estimated network hash rate, hashes per second.
    pub networkhashps: f64,
    /// Transactions in the mempool.
    pub pooledtx: u64,
    /// Lowest fee rate for block templates, BTC/kvB.
    pub blockmintxfee: Option<f64>,
    /// The next block's difficulty and target.
    pub next: Option<NextBlock>,
}

/// `getmininginfo.next`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct NextBlock {
    /// Its height.
    #[serde(deserialize_with = "height")]
    pub height: u64,
    /// Its compact target.
    pub bits: String,
    /// Its difficulty.
    pub difficulty: f64,
    /// Its target, as hexadecimal.
    pub target: String,
}

/// `getnettotals`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct NetTotals {
    /// Bytes received since the node started.
    pub totalbytesrecv: u64,
    /// Bytes sent since the node started.
    pub totalbytessent: u64,
    /// When the counters were read, milliseconds since 1970.
    pub timemillis: u64,
}

/// One peer of `getpeerinfo`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct PeerInfo {
    /// The node's id for the connection.
    pub id: u64,
    /// The peer's address.
    #[serde(deserialize_with = "short::<_, { crate::limits::ADDRESS_BYTES }>")]
    pub addr: String,
    /// The local address of the connection.
    #[serde(default, deserialize_with = "optional_short::<_, { crate::limits::ADDRESS_BYTES }>")]
    pub addrbind: Option<String>,
    /// `ipv4`, `ipv6`, `onion`, `i2p`, `cjdns` or `not_publicly_routable`.
    #[serde(deserialize_with = "short::<_, { crate::limits::NAME_BYTES }>")]
    pub network: String,
    /// Whether the peer connected to us.
    pub inbound: bool,
    /// Such as `outbound-full-relay`, `block-relay-only` or `inbound`.
    #[serde(deserialize_with = "short::<_, { crate::limits::NAME_BYTES }>")]
    pub connection_type: String,
    /// `v1` or `v2` (BIP 324).
    #[serde(deserialize_with = "short::<_, { crate::limits::NAME_BYTES }>")]
    pub transport_protocol_type: String,
    /// The v2 session's id, as hexadecimal; empty on v1.
    #[serde(default, deserialize_with = "hex::<_, 64>")]
    pub session_id: String,
    /// The peer's user agent.
    #[serde(deserialize_with = "short::<_, { crate::limits::USER_AGENT_BYTES }>")]
    pub subver: String,
    /// The peer's protocol version.
    pub version: u32,
    /// Its service flags, as hexadecimal.
    #[serde(deserialize_with = "hex::<_, 16>")]
    pub services: String,
    /// Its service flags, by name.
    #[serde(deserialize_with = "names::<_, { crate::limits::NAMES_READ }>")]
    pub servicesnames: Vec<String>,
    /// Whether it relays transactions to us.
    pub relaytxes: bool,
    /// Last message sent, seconds since 1970.
    pub lastsend: u64,
    /// Last message received.
    pub lastrecv: u64,
    /// Last new transaction from it.
    pub last_transaction: u64,
    /// Last new block from it.
    pub last_block: u64,
    /// Bytes sent.
    pub bytessent: u64,
    /// Bytes received.
    pub bytesrecv: u64,
    /// When it connected.
    pub conntime: u64,
    /// Its clock's offset, seconds.
    pub timeoffset: i64,
    /// Last ping, seconds.
    pub pingtime: Option<f64>,
    /// Lowest ping, seconds.
    pub minping: Option<f64>,
    /// A ping in flight, seconds so far.
    pub pingwait: Option<f64>,
    /// Last header in common, -1 if none.
    pub synced_headers: i64,
    /// Last block in common, -1 if none.
    pub synced_blocks: i64,
    /// Headers presynced, -1 if none.
    pub presynced_headers: i64,
    /// Blocks requested from it.
    #[serde(deserialize_with = "limited::<_, _, { crate::limits::IN_FLIGHT_READ }>")]
    pub inflight: Vec<u64>,
    /// Whether we relay addresses to it.
    pub addr_relay_enabled: bool,
    /// Addresses it sent that were processed.
    pub addr_processed: u64,
    /// Addresses it sent that were dropped by rate limiting.
    pub addr_rate_limited: u64,
    /// Its permissions on this node.
    #[serde(deserialize_with = "names::<_, { crate::limits::NAMES_READ }>")]
    pub permissions: Vec<String>,
    /// The lowest fee rate it accepts, BTC/kvB.
    pub minfeefilter: f64,
    /// Whether we asked it for high-bandwidth compact blocks.
    pub bip152_hb_to: bool,
    /// Whether it asked us for them.
    pub bip152_hb_from: bool,
    /// Its autonomous system, with `-asmap`.
    pub mapped_as: Option<u32>,
    /// Bytes sent per message type.
    #[serde(deserialize_with = "limited_map::<_, _, { crate::limits::MESSAGE_TYPES_READ }>")]
    pub bytessent_per_msg: BTreeMap<String, u64>,
    /// Bytes received per message type.
    #[serde(deserialize_with = "limited_map::<_, _, { crate::limits::MESSAGE_TYPES_READ }>")]
    pub bytesrecv_per_msg: BTreeMap<String, u64>,
}

/// One network's counts in `getaddrmaninfo`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct AddrmanCounts {
    /// Addresses never connected to.
    pub new: u64,
    /// Addresses connected to before.
    pub tried: u64,
    /// Both.
    pub total: u64,
}

/// One entry of `listbanned`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Banned {
    /// The banned address or subnet.
    #[serde(deserialize_with = "short::<_, { crate::limits::ADDRESS_BYTES }>")]
    pub address: String,
    /// When the ban started.
    pub ban_created: u64,
    /// When it ends.
    pub banned_until: u64,
    /// Its length, seconds.
    pub ban_duration: u64,
    /// Seconds left.
    pub time_remaining: i64,
}

/// One index of `getindexinfo`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct IndexInfo {
    /// Whether it has caught up with the chain.
    pub synced: bool,
    /// The height it has reached.
    pub best_block_height: u64,
}

/// `getrpcinfo`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct RpcInfo {
    /// Where the node writes its log, at most [`crate::limits::PATH_BYTES`].
    #[serde(deserialize_with = "short::<_, { crate::limits::PATH_BYTES }>")]
    pub logpath: String,
}

/// One entry of `getchaintips`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ChainTip {
    /// Its height.
    #[serde(deserialize_with = "height")]
    pub height: u64,
    /// Its hash.
    #[serde(deserialize_with = "hash")]
    pub hash: String,
    /// Length of the branch off the active chain; 0 for the active tip.
    pub branchlen: u64,
    /// Such as `active`, `valid-fork` or `invalid`.
    #[serde(deserialize_with = "short::<_, { crate::limits::NAME_BYTES }>")]
    pub status: String,
}

/// `getprivatebroadcastinfo`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PrivateBroadcastInfo {
    /// The transactions being broadcast, at most [`crate::limits::PRIVATE_TXS_READ`]; only their
    /// number is kept.
    pub transactions: Limited<PrivateTransaction, { crate::limits::PRIVATE_TXS_READ }>,
}

/// One transaction of `getprivatebroadcastinfo`, its fields not read: the screen shows how many
/// there are, not which.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct PrivateTransaction {}

/// One point of `getmempoolfeeratediagram`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct FeeRatePoint {
    /// Cumulative weight.
    pub weight: u64,
    /// Cumulative fee, BTC.
    pub fee: f64,
}

/// `estimatesmartfee`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SmartFee {
    /// The estimate, BTC/kvB; missing when there isn't enough data.
    pub feerate: Option<f64>,
    /// The target the estimate is for.
    pub blocks: u32,
    /// Why there is no estimate.
    #[serde(default)]
    pub errors: Limited<Short<{ crate::limits::WARNING_BYTES }>, { crate::limits::WARNINGS_READ }>,
}

/// `getblocktemplate`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BlockTemplate {
    /// The height of the block it builds.
    #[serde(deserialize_with = "height")]
    pub height: u64,
    /// The block it builds on.
    #[serde(deserialize_with = "hash")]
    pub previousblockhash: String,
    /// The template's time.
    pub curtime: u64,
    /// Compact target.
    pub bits: String,
    /// Subsidy plus fees, satoshis.
    pub coinbasevalue: u64,
    /// Maximum block weight.
    pub weightlimit: u64,
    /// Its transactions, in block order.
    pub transactions: Limited<TemplateTransaction, { crate::limits::TEMPLATE_TXS_READ }>,
}

/// One transaction of a block template.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TemplateTransaction {
    /// Its txid.
    #[serde(deserialize_with = "hash")]
    pub txid: String,
    /// Its fee, satoshis.
    pub fee: u64,
    /// Its weight.
    pub weight: u64,
    /// The template's earlier transactions it spends, 1-based.
    pub depends: Limited<u32, { crate::limits::TEMPLATE_TXS_READ }>,
}

/// `getblockheader`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BlockHeader {
    /// Its hash.
    #[serde(deserialize_with = "hash")]
    pub hash: String,
    /// Its height.
    #[serde(deserialize_with = "height")]
    pub height: u64,
    /// Its time.
    pub time: u64,
    /// Median time of the 11 blocks up to it.
    pub mediantime: u64,
    /// Compact target.
    pub bits: String,
    /// Difficulty.
    pub difficulty: f64,
    /// Transactions in the block.
    #[serde(rename = "nTx")]
    pub n_tx: u64,
    /// The block before, missing for the genesis block.
    #[serde(default, deserialize_with = "optional_hash")]
    pub previousblockhash: Option<String>,
    /// Confirmations; -1 if not on the active chain.
    pub confirmations: i64,
}

/// `getblock` at verbosity 1.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Block {
    /// Its hash.
    #[serde(deserialize_with = "hash")]
    pub hash: String,
    /// Its height.
    #[serde(deserialize_with = "height")]
    pub height: u64,
    /// Its time.
    pub time: u64,
    /// Median time of the 11 blocks up to it.
    pub mediantime: u64,
    /// Transactions in it.
    #[serde(rename = "nTx")]
    pub n_tx: u64,
    /// Its size.
    pub size: u64,
    /// Its weight.
    pub weight: u64,
    /// The block before it, missing for the genesis block. Its txids, which can be hundreds of
    /// kilobytes, are skipped while reading.
    #[serde(default, deserialize_with = "optional_hash")]
    pub previousblockhash: Option<String>,
    /// Its coinbase transaction, whose input script names the miner.
    pub coinbase_tx: Option<CoinbaseTx>,
}

/// `getblock.coinbase_tx`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct CoinbaseTx {
    /// The coinbase input script, as hexadecimal.
    #[serde(deserialize_with = "hex::<_, { crate::limits::COINBASE_HEX_BYTES }>")]
    pub coinbase: String,
}

/// `getblockstats`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BlockStats {
    /// The block's hash.
    #[serde(deserialize_with = "hash")]
    pub blockhash: String,
    /// Its height.
    #[serde(deserialize_with = "height")]
    pub height: u64,
    /// Its time.
    pub time: u64,
    /// Median time of the 11 blocks up to it.
    pub mediantime: u64,
    /// Transactions, the coinbase included.
    pub txs: u64,
    /// Size of its transactions.
    pub total_size: u64,
    /// Weight of its transactions.
    pub total_weight: u64,
    /// Fees, satoshis.
    pub totalfee: u64,
    /// Block subsidy, satoshis.
    pub subsidy: u64,
    /// Fee rates at the 10th, 25th, 50th, 75th and 90th percentiles of weight, sat/vB.
    pub feerate_percentiles: [u64; 5],
    /// Lowest fee rate, sat/vB.
    pub minfeerate: u64,
    /// Highest fee rate, sat/vB.
    pub maxfeerate: u64,
    /// Average fee rate, sat/vB.
    pub avgfeerate: u64,
    /// Segwit transactions.
    pub swtxs: u64,
    /// Inputs.
    pub ins: u64,
    /// Outputs.
    pub outs: u64,
    /// Change in the number of unspent outputs.
    pub utxo_increase: i64,
}

#[cfg(test)]
#[expect(clippy::missing_asserts_for_indexing, reason = "tests index fixtures they just checked")]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::rpc::ALLOWED_METHODS;

    /// The `result` of a recorded fixture, after checking it was recorded for `method`.
    fn fixture(text: &str, method: &str) -> Value {
        let record: Value = serde_json::from_str(text).unwrap();
        assert_eq!(record["method"], method);
        record["result"].clone()
    }

    /// Reads a recorded fixture into the response type of `C`.
    fn read<C: Call>(text: &str) -> C::Response {
        let result = fixture(text, C::METHOD);
        serde_json::from_value(result).unwrap_or_else(|error| panic!("{}: {error}", C::METHOD))
    }

    /// Heights above [`crate::limits::MAX_HEIGHT`] are refused when read, at the limit accepted: one
    /// over the limit is the limit's test.
    #[test]
    fn heights_are_bounded() {
        let mut chain = fixture(include_str!("../../tests/fixtures/core/getblockchaininfo.json"), "getblockchaininfo");
        chain["blocks"] = serde_json::json!(crate::limits::MAX_HEIGHT);
        assert!(serde_json::from_value::<BlockchainInfo>(chain.clone()).is_ok());
        for field in ["blocks", "headers"] {
            let mut bad = chain.clone();
            bad[field] = serde_json::json!(crate::limits::MAX_HEIGHT + 1);
            assert!(serde_json::from_value::<BlockchainInfo>(bad).is_err(), "{field}");
        }
        let mut stats = fixture(include_str!("../../tests/fixtures/core/getblockstats.json"), "getblockstats");
        stats["height"] = serde_json::json!(u64::MAX);
        assert!(serde_json::from_value::<BlockStats>(stats).is_err());
    }

    /// Every recorded response reads into its type (anonymised responses from a real node).
    #[test]
    fn recorded_responses_parse() {
        let chain = read::<GetBlockchainInfo>(include_str!("../../tests/fixtures/core/getblockchaininfo.json"));
        assert_eq!(chain.chain, "main");
        assert!(!chain.initialblockdownload);
        let network = read::<GetNetworkInfo>(include_str!("../../tests/fixtures/core/getnetworkinfo.json"));
        assert_eq!(network.networks.len(), 5);
        read::<GetMempoolInfo>(include_str!("../../tests/fixtures/core/getmempoolinfo.json"));
        let mining = read::<GetMiningInfo>(include_str!("../../tests/fixtures/core/getmininginfo.json"));
        assert_eq!(mining.next.unwrap().height, mining.blocks + 1);
        read::<GetNetTotals>(include_str!("../../tests/fixtures/core/getnettotals.json"));
        let peers = read::<GetPeerInfo>(include_str!("../../tests/fixtures/core/getpeerinfo.json")).0;
        assert!(!peers.is_empty() && peers.iter().all(|p| !p.bytessent_per_msg.is_empty()));
        let addrman = read::<GetAddrmanInfo>(include_str!("../../tests/fixtures/core/getaddrmaninfo.json")).0;
        assert!(addrman.contains_key("all_networks"));
        read::<ListBanned>(include_str!("../../tests/fixtures/core/listbanned.json"));
        read::<GetIndexInfo>(include_str!("../../tests/fixtures/core/getindexinfo.json"));
        read::<GetRpcInfo>(include_str!("../../tests/fixtures/core/getrpcinfo.json"));
        read::<Uptime>(include_str!("../../tests/fixtures/core/uptime.json"));
        let tips = read::<GetChainTips>(include_str!("../../tests/fixtures/core/getchaintips.json"));
        assert!(tips.0.iter().any(|tip| tip.status == "active"));
        // Core 31's shape for a node with private broadcast on: only the number of transactions is
        // kept.
        let queued: PrivateBroadcastInfo = serde_json::from_value(serde_json::json!({"transactions": [
            {"txid": "aa", "wtxid": "bb", "peers": [{"address": "192.0.2.1:8333", "sent": 1, "received": 2}]},
            {"txid": "cc", "wtxid": "dd", "peers": []}
        ]}))
        .unwrap();
        assert_eq!(queued.transactions.0.len(), 2);
        let best = read::<GetBestBlockHash>(include_str!("../../tests/fixtures/core/getbestblockhash.json")).0;
        let diagram =
            read::<GetMempoolFeeRateDiagram>(include_str!("../../tests/fixtures/core/getmempoolfeeratediagram.json"));
        assert!(diagram.0.windows(2).all(|w| w[0].weight <= w[1].weight));
        // Lists and texts past their limits are refused: a fee estimate's errors, a template's
        // transactions and what each depends on, a txid that isn't one, a coinbase script.
        let errors =
            format!(r#"{{"blocks": 2, "errors": [{}]}}"#, vec![r#""e""#; crate::limits::WARNINGS_READ + 1].join(","));
        assert!(serde_json::from_str::<SmartFee>(&errors).is_err());
        let long_error = format!(r#"{{"blocks": 2, "errors": ["{}"]}}"#, "e".repeat(crate::limits::WARNING_BYTES + 1));
        assert!(serde_json::from_str::<SmartFee>(&long_error).is_err());
        let tx = |txid: &str, depends: usize| {
            format!(r#"{{"txid": "{txid}", "fee": 1, "weight": 400, "depends": [{}]}}"#, vec!["1"; depends].join(","))
        };
        let template = |txs: &str| {
            format!(
                r#"{{"height": 1, "previousblockhash": "{}", "curtime": 0, "bits": "1d00ffff", "coinbasevalue": 0,
                "weightlimit": 4000000, "transactions": [{txs}]}}"#,
                "0".repeat(64)
            )
        };
        let txid = "ab".repeat(32);
        assert!(serde_json::from_str::<BlockTemplate>(&template(&tx(&txid, crate::limits::TEMPLATE_TXS_READ))).is_ok());
        for bad in [tx(&txid, crate::limits::TEMPLATE_TXS_READ + 1), tx("x", 0), tx(&"ab".repeat(33), 0)] {
            assert!(serde_json::from_str::<BlockTemplate>(&template(&bad)).is_err(), "{bad:.80}");
        }
        let many = vec![tx(&txid, 0); crate::limits::TEMPLATE_TXS_READ + 1].join(",");
        assert!(serde_json::from_str::<BlockTemplate>(&template(&many)).is_err());
        let coinbase = |hex: String| serde_json::from_value::<CoinbaseTx>(json!({ "coinbase": hex }));
        assert!(coinbase("ab".repeat(crate::limits::COINBASE_HEX_BYTES / 2)).is_ok());
        assert!(coinbase("ab".repeat(crate::limits::COINBASE_HEX_BYTES / 2 + 1)).is_err());
        assert!(coinbase("zz".to_owned()).is_err());
        for text in [
            include_str!("../../tests/fixtures/core/estimatesmartfee-2.json"),
            include_str!("../../tests/fixtures/core/estimatesmartfee-6.json"),
            include_str!("../../tests/fixtures/core/estimatesmartfee-144.json"),
        ] {
            assert!(read::<EstimateSmartFee>(text).feerate.is_some());
        }
        let template = read::<GetBlockTemplate>(include_str!("../../tests/fixtures/core/getblocktemplate.json"));
        assert_eq!(template.height, chain.blocks + 1);
        let header = read::<GetBlockHeader>(include_str!("../../tests/fixtures/core/getblockheader.json"));
        assert_eq!(header.hash, best);
        let block = read::<GetBlock>(include_str!("../../tests/fixtures/core/getblock.json"));
        assert!(block.coinbase_tx.is_some());
        assert_eq!(read::<GetBlockHash>(include_str!("../../tests/fixtures/core/getblockhash.json")).0, best);
        let stats = read::<GetBlockStats>(include_str!("../../tests/fixtures/core/getblockstats.json"));
        assert_eq!(stats.blockhash, best);
    }

    /// A node without private broadcast answers with an error, recorded as such.
    #[test]
    fn private_broadcast_off_is_an_error() {
        let record: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/core/getprivatebroadcastinfo.json")).unwrap();
        assert!(record["error"].as_str().unwrap().contains("Private broadcast is not enabled"));
    }

    /// Every allowlisted method has a call type, and every call type is allowlisted.
    #[test]
    fn calls_cover_the_allowlist() {
        let calls: BTreeSet<&str> = [
            GetBlockchainInfo::METHOD,
            GetNetworkInfo::METHOD,
            GetMempoolInfo::METHOD,
            GetMiningInfo::METHOD,
            GetNetTotals::METHOD,
            GetPeerInfo::METHOD,
            GetAddrmanInfo::METHOD,
            ListBanned::METHOD,
            GetIndexInfo::METHOD,
            GetRpcInfo::METHOD,
            GetPrivateBroadcastInfo::METHOD,
            Uptime::METHOD,
            GetChainTips::METHOD,
            GetBestBlockHash::METHOD,
            GetMempoolFeeRateDiagram::METHOD,
            EstimateSmartFee::METHOD,
            GetBlockTemplate::METHOD,
            GetBlockHash::METHOD,
            GetBlockHeader::METHOD,
            GetBlock::METHOD,
            GetBlockStats::METHOD,
        ]
        .into_iter()
        .collect();
        let allowed: BTreeSet<&str> = ALLOWED_METHODS.into_iter().collect();
        assert_eq!(calls, allowed);
    }

    /// Every text, list and map in a peer, a ban or the address manager's counts is bounded when
    /// read, at the limit accepted and one past it refused, and so is the number of peers and bans:
    /// a node can't make bitcoindtop hold more than a few MiB of peers.
    #[test]
    fn peers_are_bounded() {
        use crate::limits::{
            ADDRESS_BYTES, IN_FLIGHT_READ, MESSAGE_TYPES_READ, NAME_BYTES, NAMES_READ, NETWORKS_READ, PEERS_READ,
            USER_AGENT_BYTES,
        };
        let fixture = fixture(include_str!("../../tests/fixtures/core/getpeerinfo.json"), GetPeerInfo::METHOD);
        let peer = fixture.get(0).unwrap().clone();
        let decodes = |field: &str, value: Value| {
            let mut changed = peer.clone();
            changed[field] = value;
            crate::rpc::decode::<GetPeerInfo>(json!([changed])).is_ok()
        };
        let text = |n: usize| json!("a".repeat(n));
        for (field, limit) in [
            ("addr", ADDRESS_BYTES),
            ("addrbind", ADDRESS_BYTES),
            ("network", NAME_BYTES),
            ("connection_type", NAME_BYTES),
            ("transport_protocol_type", NAME_BYTES),
            ("subver", USER_AGENT_BYTES),
            ("services", 16),
            ("session_id", 64),
        ] {
            assert!(decodes(field, text(limit)), "{field} at its limit");
            assert!(!decodes(field, text(limit + 1)), "{field} past its limit");
        }
        assert!(decodes("session_id", json!("")) && !decodes("session_id", json!("zz")));
        assert!(!decodes("services", json!("000000000000000g")));
        for field in ["servicesnames", "permissions"] {
            assert!(decodes(field, json!(vec!["NETWORK"; NAMES_READ])), "{field}");
            assert!(!decodes(field, json!(vec!["NETWORK"; NAMES_READ + 1])), "{field}");
            assert!(!decodes(field, json!(["a".repeat(NAME_BYTES + 1)])), "{field}");
        }
        assert!(decodes("inflight", json!(vec![1; IN_FLIGHT_READ])));
        assert!(!decodes("inflight", json!(vec![1; IN_FLIGHT_READ + 1])));
        let messages = |n: usize| Value::Object((0..n).map(|i| (format!("m{i}"), json!(1))).collect());
        for field in ["bytessent_per_msg", "bytesrecv_per_msg"] {
            assert!(decodes(field, messages(MESSAGE_TYPES_READ)), "{field}");
            assert!(!decodes(field, messages(MESSAGE_TYPES_READ + 1)), "{field}");
            assert!(!decodes(field, json!({"a".repeat(NAME_BYTES + 1): 1})), "{field}");
        }
        assert!(crate::rpc::decode::<GetPeerInfo>(Value::Array(vec![peer.clone(); PEERS_READ])).is_ok());
        assert!(crate::rpc::decode::<GetPeerInfo>(Value::Array(vec![peer; PEERS_READ + 1])).is_err());
        let ban = |address: String| {
            json!([{"address": address, "ban_created": 1, "banned_until": 2,
            "ban_duration": 1, "time_remaining": 1}])
        };
        assert!(crate::rpc::decode::<ListBanned>(ban("a".repeat(ADDRESS_BYTES))).is_ok());
        assert!(crate::rpc::decode::<ListBanned>(ban("a".repeat(ADDRESS_BYTES + 1))).is_err());
        let counts = json!({"new": 1, "tried": 1, "total": 2});
        let networks = |n: usize| Value::Object((0..n).map(|i| (format!("n{i}"), counts.clone())).collect());
        assert!(crate::rpc::decode::<GetAddrmanInfo>(networks(NETWORKS_READ)).is_ok());
        assert!(crate::rpc::decode::<GetAddrmanInfo>(networks(NETWORKS_READ + 1)).is_err());
    }

    /// The warnings, networks and local addresses of `getblockchaininfo` and `getnetworkinfo`, and
    /// their text, are bounded when read: a node answering 100,000 warnings is refused at once, before
    /// any screen draws them.
    #[test]
    fn node_lists_are_bounded() {
        use crate::limits::{ADDRESS_BYTES, LOCAL_ADDRESSES_READ, NETWORKS_READ, WARNING_BYTES, WARNINGS_READ};
        let chain = |warnings: Value| {
            let mut answer =
                fixture(include_str!("../../tests/fixtures/core/getblockchaininfo.json"), "getblockchaininfo");
            answer["warnings"] = warnings;
            crate::rpc::decode::<GetBlockchainInfo>(answer)
        };
        let warnings = |n: usize, bytes: usize| Value::Array(vec![json!("w".repeat(bytes)); n]);
        assert!(chain(warnings(WARNINGS_READ, WARNING_BYTES)).is_ok());
        assert!(chain(warnings(WARNINGS_READ + 1, 1)).is_err());
        assert!(chain(warnings(1, WARNING_BYTES + 1)).is_err());
        let start = std::time::Instant::now();
        assert!(chain(warnings(100_000, 16)).is_err());
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        let network = |field: &str, value: Value| {
            let mut answer = fixture(include_str!("../../tests/fixtures/core/getnetworkinfo.json"), "getnetworkinfo");
            answer[field] = value;
            crate::rpc::decode::<GetNetworkInfo>(answer)
        };
        let reach = json!({"name": "ipv4", "limited": false, "reachable": true, "proxy": "", "proxy_randomize_credentials": false});
        let local = json!({"address": "203.0.113.7", "port": 8333, "score": 1});
        assert!(network("networks", Value::Array(vec![reach.clone(); NETWORKS_READ])).is_ok());
        assert!(network("networks", Value::Array(vec![reach; NETWORKS_READ + 1])).is_err());
        assert!(network("localaddresses", Value::Array(vec![local.clone(); LOCAL_ADDRESSES_READ])).is_ok());
        assert!(network("localaddresses", Value::Array(vec![local; LOCAL_ADDRESSES_READ + 1])).is_err());
        assert!(network("warnings", warnings(WARNINGS_READ + 1, 1)).is_err());
        let long = json!({"address": "a".repeat(ADDRESS_BYTES + 1), "port": 8333, "score": 1});
        assert!(network("localaddresses", json!([long])).is_err());
        let proxy = json!({"name": "onion", "limited": false, "reachable": true, "proxy": "p".repeat(ADDRESS_BYTES + 1), "proxy_randomize_credentials": true});
        assert!(network("networks", json!([proxy])).is_err());
        assert!(network("subversion", json!("u".repeat(crate::limits::USER_AGENT_BYTES + 1))).is_err());
    }

    /// Block hashes are 64 lowercase hexadecimal digits, and nothing else is read as one: longer,
    /// shorter, uppercase or non-hex text is refused, so a node can't make bitcoindtop hold or draw
    /// anything else in their place.
    #[test]
    fn hashes_are_checked() {
        let good = "00000000000000000001a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f7";
        assert!(is_hash(good));
        for bad in [
            &format!("{good}0"),
            &good.chars().skip(1).collect::<String>(),
            &good.to_uppercase(),
            &good.replace('7', "g"),
            &format!("{}\u{1b}", good.chars().skip(1).collect::<String>()),
        ] {
            assert!(!is_hash(bad), "{bad}");
            assert!(serde_json::from_value::<BlockHash>(json!(bad)).is_err());
        }
        assert_eq!(serde_json::from_value::<BlockHash>(json!(good)).unwrap().0, good);
        let header = |previous: Value| {
            serde_json::from_value::<BlockHeader>(json!({"hash": good, "height": 1, "time": 1, "mediantime": 1,
                "bits": "1d00ffff", "difficulty": 1.0, "nTx": 1, "previousblockhash": previous, "confirmations": 1}))
        };
        assert!(header(json!(good)).is_ok() && header(Value::Null).unwrap().previousblockhash.is_none());
        assert!(header(json!("x".repeat(330_000))).is_err());
        let genesis = json!({"hash": good, "height": 0, "time": 1, "mediantime": 1, "bits": "1d00ffff",
            "difficulty": 1.0, "nTx": 1, "confirmations": 1});
        assert!(serde_json::from_value::<BlockHeader>(genesis).unwrap().previousblockhash.is_none());
    }

    /// Wrong shapes are refused: a negative count, a string for a number, a missing field.
    #[test]
    fn wrong_shapes_are_refused() {
        assert!(serde_json::from_value::<AddrmanCounts>(json!({"new": -1, "tried": 0, "total": 0})).is_err());
        assert!(serde_json::from_value::<IndexInfo>(json!({"synced": "yes", "best_block_height": 1})).is_err());
        assert!(serde_json::from_value::<ChainTip>(json!({"height": 1, "hash": "h", "status": "active"})).is_err());
    }
}
