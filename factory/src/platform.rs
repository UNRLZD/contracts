//! Factory 1.4.0 (WP8, plan §3.6; config pages C70-77 + C70-44, docs/contracts/ta-170-config-pages.md): the
//! platform config publisher and the restrict channel.
//!
//! - `set_platform_config(pages)` (admin, 1 yocto): the named pages replaced (text) or removed (null), the
//!   others kept, one `seq` bump (doc §1.1). Each page is a JSON text the factory reads only for the
//!   identities below.
//! - `restrict_platform(items, supersede?)` (admin, 1 yocto): adds narrowing items to the active restriction
//!   set at once, bounded by R alone (never crowded out by pages, A1); `lift_restriction(seq)` drops one
//!   restriction's items.
//! - `get_platform_pages(pages)`: `{seq, restrict, pages}` from one state; `pages: []` is the restrictions
//!   read. `get_platform_index(table, from_index?, limit?)`: the factory's tables, paged, off-chain only.
//! - One `seq`, bumped by every set, restriction and lift (S10).
//!
//! The pages trading-account 1.7.0 reads (doc §1.3, CTO ruling Q10): `venues` (base patches), `venues:0` ..
//! `venues:7` (overlay `idx` 28k..28k+28), `taxed`, `limits`, `features`, `fee`, `oneclick`, `home`, `cosign`
//! and `relayer:0` .. `relayer:3` (slots 32+56k .. min(32+56(k+1), 255)): 20 pages. Any other name in the
//! grammar is stored and never read by 1.7.0. The two index families (overlay venues, relayer additions) carry
//! a `gen` (C70-44): within one the index is append-only; a new one restarts it (doc §3.1).
//!
//! What the factory checks (plan §3.3 "Duties it hands on: WP8"): each page's shape and bound P; the narrowing
//! pages' sum (N_INIT); the append-only indices per `gen` (relayer keys, overlay venues) and for life (1Click
//! keys, co-signer keys), relayer and fee keys never listed again once dropped; overlay ids sane and never
//! overlapping a base row, another entry or one ever listed; the account's applied-config bound over the
//! published pages' atoms (recovery rows are the account's own, doc §3.4); in the restrict channel, only
//! sections and bodies trading-account 1.7.0 reads (no unknown field, no widening form), within the overlay's
//! capacities and R. New state is in raw keys only (`g…`): the `Factory` layout is unchanged.
use crate::{event, read, write, Dex, DexKind, Factory, FactoryExt, MAX_FEE_BPS};
use near_sdk::borsh::{BorshDeserialize, BorshSerialize};
use near_sdk::json_types::{U128, U64};
use near_sdk::serde::Deserialize;
use near_sdk::serde_json::{self, json, Map, Value};
use near_sdk::{env, near, AccountId, PublicKey};
use owner_auth::OwnerKind;
use std::collections::{BTreeMap, BTreeSet};

// ---- the bounds (doc §0 decision 2, §4 lead's rules). Estimates: the sandbox rows of doc §5.2 replace each.
/// R: the active restriction set, serialized as `get_platform_pages` emits its `restrict` array. Estimate
/// (doc §5.1; rows G2 and G1).
pub const MAX_RESTRICT_BYTES: usize = 16 * 1_024;
/// P: one page, serialized as `get_platform_pages` emits it (its escaped JSON string, quotes included).
/// Estimate (doc §5.1; rows G1 and G3).
pub const MAX_PAGE_BYTES: usize = 12 * 1_024;
/// N_INIT: the 8 narrowing pages' serialized sum (each as P counts it), so `init` always carries them whole.
/// Estimate (doc §4 lead's rules; row G4).
pub const N_INIT: usize = 8 * 1_024;
/// The init read's text past R, N_INIT and the carried additive page, at most: `{"seq":"<u64>","restrict":…,
/// "pages":{…}}` with the 8 narrowing names and the 11 additive names before the carried one, each `null`, and the
/// carried page's name (354 B at `relayer:3`; `tests_v140::c77_init_envelope` pins it).
pub const INIT_ENVELOPE: usize = 384;
/// K_INIT: the published additive pages `init` carries (doc §A.2 a, CTO ruling 18 Nov 09:28Z). The factory bounds
/// `init`'s content, not only its bytes, so its gas has a measured worst (`BURN_INIT_PLATFORM`): an overlay entry costs
/// `init` about 0.48 TGas, and 49 of them were already past its bound. The pages after it reach the account by the
/// executor's sync on `config_allocated.unread` (Q2 = B).
pub const K_INIT: usize = 1;
/// INIT_BYTES: the init read's text at most (`PlatformInit.config`): the restrictions (R), the narrowing pages
/// (N_INIT), K_INIT additive page (P) and the envelope always fit together.
pub const INIT_BYTES: usize = MAX_RESTRICT_BYTES + N_INIT + K_INIT * MAX_PAGE_BYTES + INIT_ENVELOPE;
/// The most page names one `get_platform_pages` takes: the 20 compiled pages.
pub const N_PAGES: usize = 20;
/// An event's item list past this is replaced by its count and `"truncated": true` (trading-account
/// `MAX_EVENT_LIST_BYTES`), so a call's logs stay under the protocol's 16 KiB.
pub const MAX_EVENT_LIST_BYTES: usize = 8 * 1_024;
/// The most rows one `get_platform_index` returns.
pub const MAX_INDEX_PAGE: u32 = 256;

/// The section names trading-account 1.7.0 (the oldest code that reads the config) knows, plus the
/// off-chain `fire_terms`: the only ones a restriction may name (K1: a misspelled name can't be
/// told from a future one by the account, so the factory refuses it here).
pub const RESTRICT_SECTIONS: [&str; 10] =
    ["venues", "taxed", "limits", "features", "fee", "relayer", "oneclick", "home", "cosign", "fire_terms"];
pub const MAX_SECTION_NAME: usize = 32;
/// The pages that can narrow an account (doc §4): `init` always carries them, bounded as a group by N_INIT.
pub const NARROWING_PAGES: [&str; 8] =
    ["venues", "taxed", "limits", "features", "fee", "oneclick", "home", "cosign"];

// ---- trading-account 1.7.0 bounds, mirrored (pinned against the TA by `tests_v140::ta_mirror_*`)
/// Overlay venue indices per `gen` (`OVERLAY_SLOTS`): 8 pages of 28.
pub const OVERLAY_SLOTS: usize = 224;
pub const OVERLAY_PAGES: usize = 8;
pub const OVERLAY_PAGE_SLOTS: usize = 28;
/// The platform relayer key slots (`KEY_SLOTS`): 0..32 compiled, 32..255 additions per `gen` (223, CTO
/// ruling Q1; `rl`'s `NO_SLOT` 255 stays out of range), 4 pages of 56 (the last holds 55).
pub const KEY_SLOTS: usize = 255;
pub const COMPILED_KEY_SLOTS: usize = 32;
pub const MAX_RELAYER_ADDS: usize = KEY_SLOTS - COMPILED_KEY_SLOTS;
pub const RELAYER_PAGES: usize = 4;
pub const RELAYER_PAGE_SLOTS: usize = 56;
const _: () = assert!(OVERLAY_PAGES * OVERLAY_PAGE_SLOTS == OVERLAY_SLOTS);
const _: () = assert!(COMPILED_KEY_SLOTS + (RELAYER_PAGES - 1) * RELAYER_PAGE_SLOTS < KEY_SLOTS);
const _: () = assert!(COMPILED_KEY_SLOTS + RELAYER_PAGES * RELAYER_PAGE_SLOTS >= KEY_SLOTS);
const _: () = assert!(KEY_SLOTS <= u8::MAX as usize);
const _: () = assert!(NARROWING_PAGES.len() + OVERLAY_PAGES + RELAYER_PAGES == N_PAGES);
/// Co-signer key indices per role (`COSIGN_KEY_SLOTS`).
pub const COSIGN_KEY_SLOTS: usize = 64;
/// The 1Click key index (a 256-bit tombstone set on the account; `u8` indices).
pub const ONECLICK_KEY_SLOTS: usize = 256;
/// Mirror of trading-account `intents::ONECLICK_MANAGER_KEY` (reserves 1Click index `0`).
pub const ONECLICK_MANAGER_KEY: &str = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
/// Mirror of trading-account `platform::model::COMPILED_COSIGN_KEYS` (reserves relayer cosign
/// indices `0..COMPILED_COSIGN_KEYS.len()`; filled from the freeze census at release).
#[cfg(feature = "release")]
pub const COMPILED_COSIGN_KEYS: [&str; 4] = [
    "ed25519:DayuX6U7jjhhQfpivsPnngsNa4CyTPb1zaFSXGZneXxh",
    "ed25519:AbFtHXAwzjApaetK3YSfabDv6pJJ2WtJCNmCb4z7NqvV",
    "ed25519:DPijWzBJESb5Kzi3aRQyTxnQ1UbG5UcuuoooBZw6zHwG",
    "ed25519:7JA8eMDQMUPMGPrasNL6yPdcskXH7NtWNrfsyZwd6Qrr",
];
#[cfg(not(feature = "release"))]
pub const COMPILED_COSIGN_KEYS: [&str; 0] = [];
const _: () = assert!(COMPILED_COSIGN_KEYS.len() <= MAX_COSIGN_KEYS as usize);
#[cfg(feature = "release")]
const _: () = assert!(
    !COMPILED_COSIGN_KEYS.is_empty(),
    "release build: fill COMPILED_COSIGN_KEYS from the freeze census"
);
/// `px` capacities (`N_PATCHES`, `N_PROGRAMS_OFF`, `N_TAXED_ADDED`, `N_FEE_KEYS_OFF`).
pub const N_PATCHES: usize = 16;
pub const N_PROGRAMS_OFF: usize = 8;
pub const N_TAXED_ADDED: usize = 4;
pub const N_FEE_KEYS_OFF: usize = 4;
/// `MAX_PC_BYTES`: the applied config's bound (doc §3.4, CTO ruling Q3: G7's measured number; Q6, 18 Nov: kept at
/// 32 KiB). It bounds both index families together: 224 overlay venues, or fewer venues and more relayer additions,
/// within 32 KiB of atoms (the worst real read lists 111 relayer additions beside 224 venues; `E_PC_SIZE`).
pub const MAX_PC_BYTES: usize = 32 * 1_024;
/// borsh(`Pc::compiled`): the record with no atoms (its fixed slots): 472 + the two `gen`s (8 B) + the 20
/// pages' `read` seqs (160 B) + `relayer_was` at 255 key slots (32 B, was 28) (doc §3.5 at 20 pages). Mirror:
/// trading-account `tests::v170_config::allocation_is_fixed_and_once` pins the same 644.
pub const PC_FIXED_BYTES: usize = 644;
/// Removal atoms an account writes for compiled entries a published list leaves out: up to 16
/// compiled co-signer keys (each bounded by its longest form). The compiled taxed templates' are
/// counted exactly with the taxed page (`other_atoms`).
pub const PC_COMPILED_RESERVE: usize = 16 * (9 + 60);
/// trading-account `venues::tax::TAXED_FACTORIES` (suffix, view kind): a published taxed list that
/// leaves one out makes the account store its removal atom (`Taxed(None)`: 8 B + the suffix).
pub const COMPILED_TAXED: [(&str, &str); 4] = [
    ("nearlytrade.near", "Nearly"),
    ("nearpaid.near", "NearPaid"),
    ("nucleusbroker.near", "Nucleus"),
    ("nearrr-fun.near", "Nearrr"),
];
/// `TAX_VIEW_GAS_MIN` / `_MAX`, `ONECLICK_SLIPPAGE_MIN`, `ONECLICK_LOSS_MIN`, `COSIGN_MAX_AGE_MIN` /
/// `_MAX`, `MAX_COSIGN_KEYS` (= `COSIGN_K_MAX`), `MAX_PROGRAM_LEN`, `MAX_HOME_LEN`.
pub const TAX_GAS: (u8, u8) = (5, 20);
pub const ONECLICK_SLIPPAGE_MIN: u16 = 50;
pub const ONECLICK_LOSS_MIN: u16 = 30;
pub const COSIGN_MAX_AGE: (u32, u32) = (5, 300);
pub const MAX_COSIGN_KEYS: u8 = 16;
pub const MAX_PROGRAM_LEN: usize = 64;
pub const MAX_HOME_LEN: usize = 16;
/// trading-account `PLACH_PROGRAM_SEED`: a Plach entry with no `programs` holds the seed.
pub const PLACH_PROGRAM_SEED: &str = "slimedragon.near/xyk";
/// `LIMITS` (name, floor, ceiling) a restriction may lower: slots 1 (WP6, T15) and 9 (`max_gas_fund`, queue-contract
/// Q9) are retired, never a name.
const OFF: u128 = u32::MAX as u128;
const ONE_NEAR: u128 = 1_000_000_000_000_000_000_000_000;
pub const LIMITS: [(&str, u128, u128); 13] = [
    ("max_open_orders", 64, 1_024), // C70-29: the account ceiling (was 256)
    ("max_trigger_meta", 256, 1_024),
    ("max_listed_routes", 48, 64),
    ("sweep_batch", 16, 64),
    ("max_unproven_reopens", 3, OFF),
    ("order_fires_per_day", 1_500, OFF),
    ("max_automation_allowance", ONE_NEAR, 5 * ONE_NEAR),
    ("gas_key_nonces", 3, 16),
    ("max_quote_deadline_h", 75, 168),
    ("cont_noop_per_day", 100, 1_000),
    ("side_deposits_per_target", 2, 8),
    // C70-40: the builder fee on top (tenths of a bp; ceiling 1%) and the approval count
    ("builder_max_fee", 0, 1_000),
    ("max_builders", 10, 64),
];

// ---- storage (raw keys; checked against every `g…` / `f…` key in lib.rs: none is a prefix of another's
// space). `restrict_platform` reads only `gs`, `gx`, `gir`, `gio` and `gic`.
const KEY_SEQ: &[u8] = b"gs";
const KEY_RESTRICT: &[u8] = b"gx";
/// `gp<name>`: a page's record (its text, None once removed, and the `seq` that last changed it).
const PREFIX_PAGE: &[u8] = b"gp";
/// `gb<name>`: a compiled page's atoms on an account, at most (u32 LE; absent = 0).
const PREFIX_PAGE_ATOMS: &[u8] = b"gb";
/// `gn`: how many page names were ever stored (u32 LE); `gn<i>` (i u32 LE): the i-th.
const KEY_PAGE_NAMES: &[u8] = b"gn";
/// The overlay venue index of the current `gen`, and the relayer key slots of the current `gen`.
const KEY_VENUE_TABLE: &[u8] = b"giv";
const KEY_RELAYER_TABLE: &[u8] = b"gir";
/// Relayer and fee keys a page dropped: never listed again, at any `gen`.
const KEY_RETIRED: &[u8] = b"gik";
const KEY_ONECLICK: &[u8] = b"gio";
const KEY_COSIGN: &[u8] = b"gic";
/// Every base allowlist row the factory has had (1.4.0 on): accounts keep their base table.
const KEY_BASE_EVER: &[u8] = b"gie";
/// `gw<id>`: an overlay id ever listed (its recovery row's bytes, the family it was last listed with).
/// (Not the doc's `go<id>`: `go` is lib.rs's owed-NEAR key, and `go<id>` / `gop<parent>` alias.)
const PREFIX_OVERLAY_ROW: &[u8] = b"gw";
/// `gh<id>`: marker written once an overlay id has ever been listed under a label family (sticky).
const PREFIX_OVERLAY_LABEL_EVER: &[u8] = b"gh";
/// `gq<parent>`: an overlay id one label under `parent` was ever listed.
const PREFIX_OVERLAY_PARENT: &[u8] = b"gq";
/// `gl`: how many overlay ids were ever listed (u32 LE); `gl<i>`: the i-th.
const KEY_OVERLAY_IDS: &[u8] = b"gl";
/// `gf<gen u32 LE><name>`: an overlay page's record as generation `gen` left it (W2c, CTO ruling 24 Nov 21:14Z): written
/// once, by the set that starts `gen + 1`, never changed or pruned (an account mid-transition can sit at `gen` for
/// years), and served by `get_platform_pages_gen` to an account still landing `gen`.
const PREFIX_FROZEN: &[u8] = b"gf";

/// One active restriction item: its stable `restricted_at_seq` and its section's body (canonical
/// JSON text, the factory's idx filled in).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct Restriction {
    pub at: u64,
    pub section: String,
    pub body: String,
}

/// A stored page: its text (None once a set removed it: the record keeps `changed`, so a removal is a
/// change an account's per-page `read` can lag behind, doc §2.1).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub text: Option<String>,
    pub changed: u64,
}

/// An index family's table for its current `gen` (C70-44): an index names one identity, an identity one
/// index, until the next `gen` restarts it.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct GenTable {
    pub gen: u32,
    pub slots: Vec<(u8, String)>,
}

impl Default for GenTable {
    fn default() -> Self {
        GenTable { gen: 1, slots: vec![] }
    }
}

#[near(serializers = [borsh])]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Retired {
    pub relayer: Vec<String>,
    pub fee: Vec<String>,
}

/// An overlay id ever listed: its recovery row's bytes and the family it was last listed with.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayRow {
    pub row: u32,
    pub family: Option<DexKind>,
}

fn fail(code: &str) -> ! {
    env::panic_str(code)
}

fn cat(prefix: &[u8], s: &[u8]) -> Vec<u8> {
    [prefix, s].concat()
}

fn rd<T: BorshDeserialize + Default>(key: &[u8]) -> T {
    read(key).unwrap_or_default()
}

fn read_u32(key: &[u8]) -> u32 {
    env::storage_read(key).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).unwrap_or(0)
}

/// Appends `s` to the list kept as a count at `key` and its items at `key<i>`.
fn push_listed(key: &[u8], s: &str) {
    let n = read_u32(key);
    env::storage_write(&cat(key, &n.to_le_bytes()), s.as_bytes());
    env::storage_write(key, &(n + 1).to_le_bytes());
}

/// Items `from..from+limit` of such a list, and its length.
fn listed(key: &[u8], from: u32, limit: u32) -> (u32, Vec<String>) {
    let n = read_u32(key);
    let items = (from..n.min(from.saturating_add(limit)))
        .filter_map(|i| env::storage_read(&cat(key, &i.to_le_bytes())))
        .map(|b| String::from_utf8(b).unwrap_or_default())
        .collect();
    (n, items)
}

pub fn seq() -> u64 {
    env::storage_read(KEY_SEQ).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).unwrap_or(0)
}

fn set_seq(s: u64) {
    env::storage_write(KEY_SEQ, &s.to_le_bytes());
}

pub fn restrictions() -> Vec<Restriction> {
    rd(KEY_RESTRICT)
}

pub fn page(name: &str) -> Option<Page> {
    read(&cat(PREFIX_PAGE, name.as_bytes()))
}

pub fn page_text(name: &str) -> Option<String> {
    page(name).and_then(|p| p.text)
}

/// A compiled page's atoms on an account, at most (0 when not published).
pub fn page_atoms(name: &str) -> usize {
    read_u32(&cat(PREFIX_PAGE_ATOMS, name.as_bytes())) as usize
}

pub fn venue_table() -> GenTable {
    rd(KEY_VENUE_TABLE)
}

pub fn relayer_table() -> GenTable {
    rd(KEY_RELAYER_TABLE)
}

/// First 4 bytes of `GenTable` (borsh `gen: u32`) without decoding all entries.
fn table_gen(key: &[u8]) -> u32 {
    env::storage_read(key)
        .and_then(|b| b.get(..4).and_then(|s| s.try_into().ok()).map(u32::from_le_bytes))
        .unwrap_or(1)
}

pub fn relayer_gen() -> u32 {
    table_gen(KEY_RELAYER_TABLE)
}

pub fn venue_gen() -> u32 {
    table_gen(KEY_VENUE_TABLE)
}

pub fn overlay_row(id: &str) -> Option<OverlayRow> {
    read(&cat(PREFIX_OVERLAY_ROW, id.as_bytes()))
}

/// A page's serialized form, as P and N_INIT count it: its escaped JSON string, quotes included.
pub fn page_bytes(text: &str) -> usize {
    Value::String(text.to_string()).to_string().len()
}

/// The `restrict` array's text as every read carries it: `[{"at":"<u64>","<section>":<body>},…]`, assembled from
/// the stored bodies without parsing them (doc §A.2 c: re-parsing each body was most of the view's burn). A body is
/// stored only as `sorted(..).to_string()` (`restrict_platform`, `rebase_refusals`) and a section only from
/// RESTRICT_SECTIONS, so the text is byte-identical to the parsed set serialized (`restrict_value`, the oracle in
/// `tests_v140::restrict_text_is_the_parsed_form`).
pub fn restrict_text(set: &[Restriction]) -> String {
    use std::fmt::Write;
    let cap: usize = set.iter().map(|x| 24 + x.section.len() + x.body.len()).sum();
    let mut s = String::with_capacity(cap.max(2));
    s.push('[');
    for (i, x) in set.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let _ = write!(s, "{{\"at\":\"{}\",\"{}\":{}}}", x.at, x.section, x.body);
    }
    s.push(']');
    s
}

/// The `restrict` array parsed, as 1.4.0 built it before §A.2 c: the oracle `restrict_text` must equal.
#[cfg(test)]
pub fn restrict_value(set: &[Restriction]) -> Value {
    Value::Array(
        set.iter()
            .map(|x| {
                let mut m = Map::new();
                m.insert("at".into(), json!(U64(x.at)));
                m.insert(x.section.clone(), serde_json::from_str(&x.body).unwrap_or(Value::Null));
                Value::Object(m)
            })
            .collect(),
    )
}

/// A read's text: `{"seq":"<u64>","restrict":[…],"pages":{…},"relayer_gen":<u32>}`, the key order `json!` writes it in (serde_json's
/// preserve_order is on in this build); `pages` maps each name to its text or `null`.
pub fn read_text(pages: Map<String, Value>) -> String {
    format!(
        "{{\"seq\":\"{}\",\"restrict\":{},\"pages\":{},\"relayer_gen\":{}}}",
        seq(),
        restrict_text(&restrictions()),
        Value::Object(pages),
        relayer_gen()
    )
}

fn check_restrict_size(set: &[Restriction]) {
    if restrict_text(set).len() > MAX_RESTRICT_BYTES {
        fail("E_RESTRICT_SIZE");
    }
}

/// The 8 additive pages then the 4 relayer pages: the order `init` adds them in (doc §4).
pub fn additive_pages() -> Vec<String> {
    (0..OVERLAY_PAGES)
        .map(|k| format!("venues:{k}"))
        .chain((0..RELAYER_PAGES).map(|k| format!("relayer:{k}")))
        .collect()
}

/// The 20 pages trading-account 1.7.0 reads (doc §1.3 order).
pub fn compiled_pages() -> Vec<String> {
    let mut out = vec!["venues".to_string()];
    out.extend((0..OVERLAY_PAGES).map(|k| format!("venues:{k}")));
    out.extend(NARROWING_PAGES[1..].iter().map(|s| s.to_string()));
    out.extend((0..RELAYER_PAGES).map(|k| format!("relayer:{k}")));
    out
}

/// The init read (doc §4 lead's rules, §A.2 a): the text of a `get_platform_pages` value holding the whole
/// restriction set, all 8 narrowing pages (`null` when not published) and at most K_INIT published additive pages:
/// the additive pages in order, the null ones before it as `null`, up to the first with a text; none after it (all
/// 12 as `null` when none is published). Within INIT_BYTES by the factory's own bounds (R, N_INIT, P). Returns it and
/// the atoms of the pages it carries (what the factory pays for beyond the fixed allocation).
pub fn init_read() -> (String, usize) {
    let mut pages = Map::new();
    let mut atoms = 0;
    for n in NARROWING_PAGES {
        let t = page_text(n);
        if t.is_some() {
            atoms += page_atoms(n);
        }
        pages.insert(n.to_string(), t.map_or(Value::Null, Value::String));
    }
    let mut carried = 0;
    for n in additive_pages() {
        if carried == K_INIT {
            break;
        }
        let t = page_text(&n);
        if t.is_some() {
            atoms += page_atoms(&n);
            carried += 1;
        }
        pages.insert(n, t.map_or(Value::Null, Value::String));
    }
    (read_text(pages), atoms)
}

/// `get_platform_pages`' text: the names asked, each with its text or `null` (no such page). Refused: more than 20
/// names, a name asked twice (E_PAGES_ARG).
pub fn pages_read(names: Vec<String>) -> String {
    read_text(named_pages(names, page_text))
}

/// The names asked, each with `text(name)` or `null`; more than 20 names or a name asked twice is E_PAGES_ARG.
fn named_pages(names: Vec<String>, text: impl Fn(&str) -> Option<String>) -> Map<String, Value> {
    if names.len() > N_PAGES {
        fail("E_PAGES_ARG");
    }
    let mut m = Map::new();
    for n in names {
        if m.contains_key(&n) {
            fail("E_PAGES_ARG");
        }
        let t = text(&n);
        m.insert(n, t.map_or(Value::Null, Value::String));
    }
    m
}

fn frozen_key(gen: u32, name: &str) -> Vec<u8> {
    [PREFIX_FROZEN, &gen.to_le_bytes(), name.as_bytes()].concat()
}

/// An overlay page as generation `gen` left it (None: not published then, or `gen` never frozen).
pub fn frozen_text(gen: u32, name: &str) -> Option<String> {
    read::<Page>(&frozen_key(gen, name)).and_then(|p| p.text)
}

/// `get_platform_pages_gen`'s text (W2c, CTO ruling 24 Nov 21:14Z): `get_platform_pages`' read with the overlay pages
/// (`venues:0` .. `venues:7`) at venue generation `venue_gen` (absent: the current one), frozen as that generation left
/// them when it is past, and the current venue generation after the pages: `{"seq", "restrict", "pages",
/// "relayer_gen", "venue_gen"}`. Every other page is the current one. A generation not started yet is E_GEN.
pub fn pages_read_gen(names: Vec<String>, venue_gen_req: Option<u32>) -> String {
    let cur = venue_gen();
    let at = venue_gen_req.unwrap_or(cur);
    if at > cur {
        fail("E_GEN");
    }
    let overlay = |n: &str| (0..OVERLAY_PAGES).any(|k| n == format!("venues:{k}"));
    let m = named_pages(names, |n| if at < cur && overlay(n) { frozen_text(at, n) } else { page_text(n) });
    let t = read_text(m);
    format!("{},\"venue_gen\":{cur}}}", &t[..t.len() - 1])
}

fn sha_b58(b: &[u8]) -> near_sdk::json_types::Base58CryptoHash {
    env::sha256_array(b).into()
}

/// `{"<section>": body}` as the events show an item.
fn item_json(section: &str, body: &str) -> Value {
    let mut m = Map::new();
    m.insert(section.to_string(), serde_json::from_str(body).unwrap_or(Value::Null));
    Value::Object(m)
}

/// Puts `list` in the event `d` under `field`, or its count and `"truncated": true` past
/// MAX_EVENT_LIST_BYTES.
fn list_or_count(d: &mut Value, field: &str, list: Vec<Value>) {
    let n = list.len();
    let v = Value::Array(list);
    if v.to_string().len() > MAX_EVENT_LIST_BYTES {
        d[field] = json!(n);
        d["truncated"] = json!(true);
    } else {
        d[field] = v;
    }
}

// ---------------------------------------------------------------- page names

/// What a page name is to trading-account 1.7.0.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// `venues`: base patches only.
    Base,
    /// `venues:k`: overlay entries with `idx` in 28k..28k+28.
    Overlay(usize),
    /// `relayer:k`: additions at slots 32+56k..min(32+56(k+1), 255).
    Relayer(usize),
    /// One of the 7 unpaged sections.
    Section,
    /// Stored, never read by 1.7.0 (`fire_terms`, a future page).
    Other,
}

/// The page-name grammar `^[a-z0-9_]{1,32}(:[0-9]{1,2})?$` (E_SECTION_NAME), and its kind. A name of a
/// section trading-account 1.7.0 reads that isn't one of its 20 pages (`relayer`, `venues:8`, `fee:0`,
/// `venues:01`) is refused E_PAGE_RANGE: the account would never read it.
fn kind(name: &str) -> Kind {
    let (s, k) = match name.split_once(':') {
        Some((s, k)) => (s, Some(k)),
        None => (name, None),
    };
    let word = (1..=MAX_SECTION_NAME).contains(&s.len())
        && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_');
    let num = k.is_none_or(|k| (1..=2).contains(&k.len()) && k.bytes().all(|c| c.is_ascii_digit()));
    if !word || !num {
        fail("E_SECTION_NAME");
    }
    let page = k.and_then(|k| k.parse::<usize>().ok().filter(|n| n.to_string() == k));
    match (s, k, page) {
        ("venues", None, _) => Kind::Base,
        ("venues", Some(_), Some(n)) if n < OVERLAY_PAGES => Kind::Overlay(n),
        ("relayer", Some(_), Some(n)) if n < RELAYER_PAGES => Kind::Relayer(n),
        (s, None, _) if NARROWING_PAGES[1..].contains(&s) => Kind::Section,
        (s, _, _) if RESTRICT_SECTIONS[..9].contains(&s) => fail("E_PAGE_RANGE"),
        _ => Kind::Other,
    }
}

/// The relayer slots page `k` holds.
fn relayer_range(k: usize) -> std::ops::Range<usize> {
    let lo = COMPILED_KEY_SLOTS + k * RELAYER_PAGE_SLOTS;
    lo..(lo + RELAYER_PAGE_SLOTS).min(KEY_SLOTS)
}

/// An overlay or relayer page's text: exactly `{"gen": u32, "<list>": [...]}`.
fn family_page(name: &str, text: &str, list: &str) -> (u32, Vec<Value>) {
    let bad = || fail(&format!("E_SECTION:{name}"));
    let v = section_json(text, name);
    let Some(m) = v.as_object().filter(|m| m.len() == 2) else { bad() };
    let Some(gen) = m.get("gen").and_then(|g| g.as_u64()).and_then(|g| u32::try_from(g).ok()) else { bad() };
    let Some(items) = m.get(list).and_then(|l| l.as_array()) else { bad() };
    (gen, items.clone())
}

/// A family's `gen` after a call, Some when the call starts a new one (doc §3.1): the call's pages of the
/// family agree on one `gen`, the current one or the next; the next only when the call replaces every page
/// of the family with text. Anything else is E_GEN.
fn new_gen(gens: &BTreeSet<u32>, cur: u32, texts: usize, pages: usize) -> Option<u32> {
    let mut it = gens.iter();
    match (it.next(), it.next()) {
        (None, _) => None,
        (Some(g), None) if *g == cur => None,
        (Some(g), None) if Some(*g) == cur.checked_add(1) && texts == pages => Some(*g),
        _ => fail("E_GEN"),
    }
}

// ---------------------------------------------------------------- identities

/// A classical relayer key string in canonical form (ed25519 / secp256k1), None otherwise.
fn canon_key(k: &str) -> Option<String> {
    let pk = k.parse::<PublicKey>().ok()?;
    matches!(pk.curve_type(), near_sdk::CurveType::ED25519 | near_sdk::CurveType::SECP256K1)
        .then(|| String::from(&pk))
}

/// An ed25519 key in canonical form.
fn canon_ed25519(k: &str) -> Option<String> {
    let pk = k.parse::<PublicKey>().ok()?;
    (pk.curve_type() == near_sdk::CurveType::ED25519).then(|| String::from(&pk))
}

/// A cosign key in canonical form: `ed25519:<bs58(32)>` or `ml-dsa-65-hash:<bs58(32)>` (Stage B).
pub(crate) fn canon_cosign_key(k: &str) -> Option<String> {
    canon_ed25519(k)
        .or_else(|| owner_auth::parse_ml_dsa_65_hash(k).map(|h| owner_auth::ml_dsa_65_hash_str(&h)))
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde")]
struct KeyRef {
    idx: u16,
    key: String,
}

fn key_refs(v: Option<&Value>, what: &str) -> Vec<KeyRef> {
    match v {
        None => vec![],
        Some(v) => serde_json::from_value(v.clone()).unwrap_or_else(|_| fail(&format!("E_SECTION:{what}"))),
    }
}

/// A relayer page's additions (slot, canonical key), each in the page's range (E_PAGE_RANGE).
fn relayer_keys(name: &str, k: usize, text: &str) -> (u32, Vec<(u8, String)>) {
    let (gen, items) = family_page(name, text, "keys");
    let keys = key_refs(Some(&Value::Array(items)), name)
        .into_iter()
        .map(|r| {
            if !relayer_range(k).contains(&(r.idx as usize)) {
                fail("E_PAGE_RANGE");
            }
            (r.idx as u8, canon_key(&r.key).unwrap_or_else(|| fail(&format!("E_SECTION:{name}"))))
        })
        .collect();
    (gen, keys)
}

/// One published overlay or patch entry, as far as the factory reads it.
pub struct VenueEntry {
    pub id: String,
    pub idx: Option<u8>,
    /// None: absent (a base patch) or a family this code doesn't know (overlap reads it as a
    /// label family, the wider reading).
    pub family: Option<DexKind>,
    /// The entry's atom bytes on the account (borsh `(ItemKey, Val::Venue)`).
    pub atom: usize,
    /// Its recovery row's bytes (borsh `(ItemKey, Val::Gone)`), overlay entries only.
    pub row: usize,
}

/// borsh of a `Vec<AccountId>` given as a JSON array of strings (None if it isn't one).
fn id_list_len(v: Option<&Value>) -> Option<usize> {
    match v {
        None | Some(Value::Null) => Some(4),
        Some(Value::Array(a)) => {
            a.iter().map(|x| x.as_str().map(|s| 4 + s.len())).sum::<Option<usize>>().map(|n| 4 + n)
        }
        _ => None,
    }
}

/// Reads the `venues` base page: an array of entries (`venue_items`).
pub fn venue_entries(text: &str) -> Vec<VenueEntry> {
    let v: Value = serde_json::from_str(text).unwrap_or_else(|_| fail("E_SECTION:venues"));
    let Some(items) = v.as_array() else { fail("E_SECTION:venues") };
    venue_items(items, "venues")
}

/// Reads a `venues:k` page: its `gen` and its entries, each with an `idx` in the page's range
/// (E_PAGE_RANGE).
pub fn overlay_entries(name: &str, k: usize, text: &str) -> (u32, Vec<VenueEntry>) {
    let (gen, items) = family_page(name, text, "entries");
    let entries = venue_items(&items, name);
    let range = k * OVERLAY_PAGE_SLOTS..(k + 1) * OVERLAY_PAGE_SLOTS;
    if entries.iter().any(|e| !e.idx.is_some_and(|i| range.contains(&(i as usize)))) {
        fail("E_PAGE_RANGE");
    }
    (gen, entries)
}

/// Venue entries: each with an `id`, an optional `idx` < 224, no `storage_top_up_day` (WP6 removed it
/// from `VenueSpec`), unique ids and indices.
fn venue_items(items: &[Value], name: &str) -> Vec<VenueEntry> {
    let bad = || fail(&format!("E_SECTION:{name}"));
    let mut out: Vec<VenueEntry> = vec![];
    for it in items {
        let Some(m) = it.as_object() else { bad() };
        let Some(id) = m.get("id").and_then(|x| x.as_str()) else { bad() };
        if m.contains_key("storage_top_up_day") {
            fail("E_VENUE_FIELD:storage_top_up_day");
        }
        let idx = match m.get("idx") {
            None | Some(Value::Null) => None,
            Some(x) => match x.as_u64() {
                Some(i) if (i as usize) < OVERLAY_SLOTS => Some(i as u8),
                _ => fail("E_VENUE_IDX"),
            },
        };
        let family_v = m.get("family").filter(|f| !f.is_null());
        let family = family_v.and_then(|f| serde_json::from_value::<DexKind>(f.clone()).ok());
        // borsh sizes (trading-account `VenueSpec`, `GoneVenue`, `ItemKey`): DexKind 1 B, 2 B with
        // a pad (an unknown family counts 2)
        let fam = match &family {
            Some(k) if !k.has_pad() => 1,
            _ => 2,
        };
        let quote = match m.get("quote") {
            None | Some(Value::Null) => 1,
            Some(q) => 1 + 4 + q.as_str().unwrap_or_else(|| bad()).len(),
        };
        let rule = match m.get("token_rule") {
            None | Some(Value::Null) => 1,
            Some(r) => match (id_list_len(r.get("under")), id_list_len(r.get("exact"))) {
                (Some(u), Some(e)) => 1 + u + e,
                _ => bad(),
            },
        };
        let programs = match m.get("programs") {
            None | Some(Value::Null) if matches!(family, Some(DexKind::Plach)) => {
                4 + 4 + PLACH_PROGRAM_SEED.len()
            }
            None | Some(Value::Null) => 4,
            Some(p) => id_list_len(Some(p)).unwrap_or_else(|| bad()),
        };
        let key = 6 + id.len();
        // idx Option<u8> + family + quote + token_rule + programs + 4 bools + 2 u32 + U128
        let spec = (if idx.is_some() { 2 } else { 1 }) + fam + quote + rule + programs + 4 + 8 + 16;
        // Val::Venue tag + Option tag + the spec
        let atom = key + 2 + spec;
        // Val::Gone tag + idx + gen (u32, C70-44) + family + quote + token_rule
        let row = key + 1 + 1 + 4 + fam + quote + rule;
        if out.iter().any(|e| e.id == id) || idx.is_some_and(|i| out.iter().any(|e| e.idx == Some(i))) {
            fail("E_VENUE_DUPLICATE");
        }
        out.push(VenueEntry { id: id.to_string(), idx, family, atom, row });
    }
    out
}

/// trading-account `dispatch::one_label_under`.
pub fn one_label_under(parent: &str, child: &str) -> bool {
    child
        .strip_suffix(parent)
        .and_then(|l| l.strip_suffix('.'))
        .is_some_and(|l| !l.is_empty() && !l.contains('.'))
}

/// trading-account `dispatch::label_family`; a family this code can't read counts as one.
fn label(f: Option<&DexKind>) -> bool {
    f.is_none_or(|k| k.label_family())
}

/// trading-account `dispatch::ids_overlap`, with an unknown family read both ways.
pub fn overlap(a: (&str, Option<&DexKind>), b: (&str, Option<&DexKind>)) -> bool {
    a.0 == b.0 || (label(b.1) && one_label_under(b.0, a.0)) || (label(a.1) && one_label_under(a.0, b.0))
}

/// A set's overlay entries before they are stored: id -> family, and the ids one label above them.
#[derive(Default)]
struct Listing<'a> {
    family: BTreeMap<&'a str, Option<&'a DexKind>>,
    parents: BTreeSet<&'a str>,
}

fn overlay_ever_label(id: &str) -> bool {
    env::storage_has_key(&cat(PREFIX_OVERLAY_LABEL_EVER, id.as_bytes()))
        || overlay_row(id).is_some_and(|r| label(r.family.as_ref()))
}

/// `overlap` of `(id, family)` with every overlay id ever listed and every entry of `now` but `id` itself,
/// by lookup (doc §3.2; UNR-D-28 sticky label history): `id` one label under a label-family id (or one ever
/// listed under a label family), or a label family over an id one label under it.
fn overlaps_listed(id: &str, family: Option<&DexKind>, now: &Listing) -> bool {
    let parent_label = id
        .split_once('.')
        .is_some_and(|(_, p)| now.family.get(p).is_some_and(|f| label(*f)) || overlay_ever_label(p));
    parent_label
        || (label(family)
            && (now.parents.contains(id) || env::storage_has_key(&cat(PREFIX_OVERLAY_PARENT, id.as_bytes()))))
}

/// Records an overlay entry as listed: its row (the family it is listed with now), its sticky
/// label-family marker if applicable, and its parent's marker.
fn list_overlay(e: &VenueEntry) {
    let k = cat(PREFIX_OVERLAY_ROW, e.id.as_bytes());
    if !env::storage_has_key(&k) {
        push_listed(KEY_OVERLAY_IDS, &e.id);
    }
    write(&k, &OverlayRow { row: e.row as u32, family: e.family.clone() });
    if label(e.family.as_ref()) {
        env::storage_write(&cat(PREFIX_OVERLAY_LABEL_EVER, e.id.as_bytes()), &[]);
    }
    if let Some((_, p)) = e.id.split_once('.') {
        env::storage_write(&cat(PREFIX_OVERLAY_PARENT, p.as_bytes()), &[]);
    }
}

/// The id checks `check_allowlist` makes on base rows (5e review n2): not this factory or an
/// account under it, not `wrap`, not the verifier, not a key-derived id.
pub fn bad_id(id: &str, wrap: &AccountId, verifier: &AccountId) -> bool {
    let me = env::current_account_id();
    id.parse::<AccountId>().is_err()
        || id == me.as_str()
        || id.ends_with(&format!(".{me}"))
        || id == wrap.as_str()
        || id == verifier.as_str()
        || OwnerKind::from_id(id) != OwnerKind::Named
}

fn section_json(text: &str, name: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| fail(&format!("E_SECTION:{name}")))
}

/// The atoms a non-venue page adds to an account's applied config, at most (borsh `(ItemKey, Val)`:
/// the key 6 B + its string; Flag 2, Num 17, Key(Some) 3, Taxed(Some) 3). `name` is the section (a
/// relayer page counts as `relayer`).
pub fn other_atoms(name: &str, text: &str) -> usize {
    let v = section_json(text, name);
    let arr = |x: Option<&Value>| x.and_then(|a| a.as_array()).cloned().unwrap_or_default();
    let key_len = |k: &Value| k.get("key").and_then(|s| s.as_str()).map_or(0, str::len);
    match name {
        "taxed" => {
            let l = arr(Some(&v));
            let str_of = |t: &Value, f: &str| t.get(f).and_then(|s| s.as_str()).map(str::to_string);
            let listed = |s: &str, k: &str| {
                l.iter().any(|t| {
                    str_of(t, "suffix").as_deref() == Some(s) && str_of(t, "kind").as_deref() == Some(k)
                })
            };
            l.iter().map(|t| 9 + str_of(t, "suffix").map_or(64, |s| s.len())).sum::<usize>()
                + COMPILED_TAXED
                    .iter()
                    .filter(|(s, k)| !listed(s, k))
                    .map(|(s, _)| 8 + s.len())
                    .sum::<usize>()
        }
        "limits" => 23 * v.as_object().map_or(0, |m| m.len()),
        "features" => 8 * 7,
        "fee" => {
            23 * usize::from(v.get("fee_bps").is_some())
                + arr(v.get("fee_keys")).iter().map(|k| 8 + k.as_str().map_or(0, str::len)).sum::<usize>()
        }
        "relayer" => arr(v.get("keys")).iter().map(|k| 9 + key_len(k)).sum(),
        "cosign" => v.as_object().map_or(0, |m| {
            m.values().map(|r| 46 + arr(r.get("keys")).iter().map(|k| 9 + key_len(k)).sum::<usize>()).sum()
        }),
        _ => 0,
    }
}

fn fee_keys(text: Option<&str>) -> Vec<String> {
    text.and_then(|t| section_json(t, "fee").get("fee_keys").cloned())
        .map(|v| {
            let l: Vec<String> = serde_json::from_value(v).unwrap_or_else(|_| fail("E_SECTION:fee"));
            l.iter().map(|k| canon_ed25519(k).unwrap_or_else(|| fail("E_SECTION:fee"))).collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------- the index tables

/// Binds `idx` to `key` in an append-only table: an index names one key, a key one index.
fn bind(t: &mut Vec<(u8, String)>, idx: u8, key: &str, code: &str) {
    match (t.iter().find(|(i, _)| *i == idx), t.iter().find(|(_, k)| k == key)) {
        (None, None) => t.push((idx, key.to_string())),
        (Some((_, k)), Some((i, _))) if k == key && *i == idx => {}
        _ => fail(code),
    }
}

/// Loads `KEY_ONECLICK` (`gio`), lazily pre-seeding compiled slot `0` when empty so zero-migration
/// 1.3.0 -> 1.4.0 upgrades and already-populated tables are preserved.
pub(crate) fn oneclick_table() -> Vec<String> {
    let mut t: Vec<String> = rd(KEY_ONECLICK);
    if t.is_empty() {
        t.push(ONECLICK_MANAGER_KEY.to_string());
    }
    t
}

/// Loads `KEY_COSIGN` (`gic`), lazily pre-seeding compiled relayer slots `0..compiled.len()` when
/// no `"relayer"` role entry is present yet so zero-migration 1.3.0 -> 1.4.0 upgrades and other roles
/// are preserved.
pub(crate) fn cosign_table_with(compiled: &[&str]) -> Vec<(String, u8, String)> {
    let mut t: Vec<(String, u8, String)> = rd(KEY_COSIGN);
    if !compiled.is_empty() && !t.iter().any(|(r, _, _)| r == "relayer") {
        for (i, k) in compiled.iter().enumerate() {
            t.push(("relayer".to_string(), i as u8, (*k).to_string()));
        }
    }
    t
}

pub(crate) fn cosign_table() -> Vec<(String, u8, String)> {
    cosign_table_with(&COMPILED_COSIGN_KEYS)
}

/// Persists pre-seeded compiled slots into unseeded `gio` / `gic` tables (no-op if already populated).
pub(crate) fn seed_compiled_tables() {
    if rd::<Vec<String>>(KEY_ONECLICK).is_empty() {
        write(KEY_ONECLICK, &oneclick_table());
    }
    if !COMPILED_COSIGN_KEYS.is_empty()
        && !rd::<Vec<(String, u8, String)>>(KEY_COSIGN).iter().any(|(r, _, _)| r == "relayer")
    {
        write(KEY_COSIGN, &cosign_table());
    }
}

fn bind_oneclick(t: &mut Vec<String>, idx: u16, key: &str) {
    let i = idx as usize;
    if (i == 0 && key != ONECLICK_MANAGER_KEY) || (key == ONECLICK_MANAGER_KEY && i != 0) {
        fail("E_ONECLICK_IDX");
    }
    match t.iter().position(|k| k == key) {
        Some(p) if p == i => {}
        Some(_) => fail("E_ONECLICK_IDX"),
        // a new key takes the next index, and only that one (no gaps, no 257th)
        None if i == t.len() && i < ONECLICK_KEY_SLOTS => t.push(key.to_string()),
        None => fail("E_ONECLICK_IDX"),
    }
}

fn bind_cosign(t: &mut Vec<(String, u8, String)>, role: &str, idx: u16, key: &str) {
    bind_cosign_with(t, role, idx, key, &COMPILED_COSIGN_KEYS);
}

pub(crate) fn bind_cosign_with(
    t: &mut Vec<(String, u8, String)>,
    role: &str,
    idx: u16,
    key: &str,
    compiled: &[&str],
) {
    if idx as usize >= COSIGN_KEY_SLOTS {
        fail("E_COSIGN_IDX");
    }
    if role == "relayer"
        && (compiled.iter().position(|k| *k == key).is_some_and(|ci| ci as u16 != idx)
            || compiled.get(idx as usize).is_some_and(|c| *c != key))
    {
        fail("E_COSIGN_IDX");
    }
    let mine: Vec<&(String, u8, String)> = t.iter().filter(|(r, _, _)| r == role).collect();
    match (mine.iter().find(|(_, i, _)| *i as u16 == idx), mine.iter().find(|(_, _, k)| k == key)) {
        (None, None) => t.push((role.to_string(), idx as u8, key.to_string())),
        (Some((_, _, k)), Some((_, i, _))) if k == key && *i as u16 == idx => {}
        _ => fail("E_COSIGN_IDX"),
    }
}

/// The three key tables a restriction body binds (doc §1.2): all `restrict_platform` reads besides `gs`
/// and `gx`.
struct KeyTables {
    relayer: GenTable,
    oneclick: Vec<String>,
    cosign: Vec<(String, u8, String)>,
}

impl KeyTables {
    fn load() -> Self {
        KeyTables { relayer: relayer_table(), oneclick: oneclick_table(), cosign: cosign_table() }
    }

    fn save(&self) {
        write(KEY_RELAYER_TABLE, &self.relayer);
        write(KEY_ONECLICK, &self.oneclick);
        write(KEY_COSIGN, &self.cosign);
    }
}

fn write_if<T: BorshSerialize + PartialEq>(key: &[u8], old: &T, new: &T) {
    if old != new {
        write(key, new);
    }
}

// ---------------------------------------------------------------- restriction bodies

/// trading-account 1.7.0's restriction body shapes (`parse.rs` `RVenue` .. `RCosign`, its
/// `R_FIELDS`): a body that doesn't read as its section's, names a field the account doesn't know
/// or is a widening form (refused there as `not_narrowing`) is refused here.
#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct RVenue {
    id: AccountId,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    orderable: Option<bool>,
    #[serde(default)]
    chain_leg: Option<bool>,
    #[serde(default)]
    relayer: Option<bool>,
    #[serde(default)]
    max_gas_tgas: Option<u32>,
    #[serde(default)]
    leg2_min_gas_tgas: Option<u32>,
    #[serde(default)]
    storage_top_up_op: Option<U128>,
    #[serde(default)]
    programs_removed: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde")]
enum TaxKind {
    Nearly,
    NearPaid,
    Nucleus,
    Nearrr,
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct RTaxed {
    suffix: AccountId,
    kind: TaxKind,
    view_gas_tgas: u8,
    #[serde(default)]
    removed: bool,
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct RLimit {
    name: String,
    value: U128,
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct RFeature {
    #[allow(dead_code)]
    bit: u32,
    on: bool,
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct RFee {
    #[serde(default)]
    fee_bps: Option<u16>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    removed: Option<bool>,
    #[serde(default)]
    recipient: Option<AccountId>,
}

/// The admin's relayer refusal: `idx` and `gen` are the factory's to fill.
#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct RRelayer {
    key: String,
    #[serde(default)]
    idx: Option<u16>,
    refused: bool,
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct RKey {
    idx: u16,
    key: String,
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct ROneclick {
    #[serde(default)]
    key: Option<RKey>,
    #[serde(default)]
    removed: Option<bool>,
    #[serde(default)]
    max_slippage_bps: Option<u16>,
    #[serde(default)]
    max_loss_bps: Option<u16>,
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct RHome {
    chain: String,
    removed: bool,
}

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct RCosign {
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    key: Option<RKey>,
    #[serde(default)]
    removed: Option<bool>,
    #[serde(default)]
    k: Option<u8>,
    #[serde(default)]
    max_age: Option<u32>,
}

/// `v` with every object's keys in order, so one body has one text (dedupe by text) whatever
/// order the caller wrote and whichever `serde_json` map the build links.
fn sorted(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut kv: Vec<(String, Value)> = m.into_iter().map(|(k, v)| (k, sorted(v))).collect();
            kv.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(kv.into_iter().collect())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(sorted).collect()),
        x => x,
    }
}

fn de<T: for<'d> Deserialize<'d>>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap_or_else(|_| fail("E_RESTRICT_BODY"))
}

/// trading-account `model::program_ok`.
fn program_ok(p: &str) -> bool {
    (1..=MAX_PROGRAM_LEN).contains(&p.len())
        && p.bytes().all(|c| c.is_ascii_graphic() && c != b'"' && c != b'\\')
}

/// trading-account `model::home_ok`.
fn home_ok(c: &str) -> bool {
    (1..=MAX_HOME_LEN).contains(&c.len())
        && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Checks one restriction body as trading-account 1.7.0 reads it, puts its keys in canonical form
/// and fills a relayer refusal's `idx` (and the `gen` it is an index of) from the factory's own table.
/// Returns the canonical body.
fn check_body(section: &str, mut body: Value, t: &mut KeyTables) -> Value {
    if !body.is_object() {
        fail("E_RESTRICT_BODY");
    }
    let bad = |c: bool| {
        if c {
            fail("E_RESTRICT_BODY")
        }
    };
    let ed = |k: &str| canon_ed25519(k).unwrap_or_else(|| fail("E_RESTRICT_BODY"));
    match section {
        "venues" => {
            let j: RVenue = de(&body);
            // a flag set true is a widening form; a body naming nothing besides `id` reads as "off"
            bad([j.enabled, j.orderable, j.chain_leg, j.relayer].contains(&Some(true)));
            bad(!j.programs_removed.unwrap_or_default().iter().all(|p| program_ok(p)));
            bad(body.as_object().is_some_and(|m| m.len() == 1));
            let _ = (j.id, j.max_gas_tgas, j.leg2_min_gas_tgas, j.storage_top_up_op);
        }
        "taxed" => {
            let j: RTaxed = de(&body);
            bad(j.removed || j.view_gas_tgas < TAX_GAS.0 || j.view_gas_tgas > TAX_GAS.1);
            bad(j.suffix.as_str().len() > 64);
            let _ = j.kind;
        }
        "limits" => {
            let j: RLimit = de(&body);
            let Some((_, lo, hi)) = LIMITS.iter().find(|(n, _, _)| *n == j.name) else {
                fail("E_RESTRICT_BODY")
            };
            bad(j.value.0 < *lo || j.value.0 > *hi);
        }
        "features" => {
            let j: RFeature = de(&body);
            bad(j.on);
        }
        "fee" => {
            let j: RFee = de(&body);
            match (j.fee_bps, j.key, j.removed, j.recipient) {
                (Some(b), None, None, None) => bad(b > MAX_FEE_BPS),
                (None, Some(k), Some(true), None) => body["key"] = json!(ed(&k)),
                _ => fail("E_RESTRICT_BODY"),
            }
        }
        "relayer" => {
            let j: RRelayer = de(&body);
            bad(!j.refused);
            let key = canon_key(&j.key).unwrap_or_else(|| fail("E_RESTRICT_BODY"));
            // the slot is the factory's (5d2), in the current `gen`: a known key's own; a key it never
            // indexed at the slot named (a compiled one's, or a free one), which must be free
            let r = &mut t.relayer;
            let idx = match (r.slots.iter().find(|(_, k)| *k == key).map(|(i, _)| *i as u16), j.idx) {
                (Some(i), None) => i,
                (Some(i), Some(g)) if g == i => i,
                (None, Some(g)) if (g as usize) < KEY_SLOTS => g,
                _ => fail("E_RELAYER_IDX"),
            };
            bind(&mut r.slots, idx as u8, &key, "E_RELAYER_IDX");
            body["idx"] = json!(idx);
            body["key"] = json!(key);
            body["gen"] = json!(r.gen);
        }
        "oneclick" => {
            let j: ROneclick = de(&body);
            match (j.key, j.removed, j.max_slippage_bps, j.max_loss_bps) {
                (Some(k), Some(true), None, None) => {
                    let key = canon_cosign_key(&k.key).unwrap_or_else(|| fail("E_RESTRICT_BODY"));
                    bind_oneclick(&mut t.oneclick, k.idx, &key);
                    body["key"]["key"] = json!(key);
                }
                (None, None, s, l) if s.is_some() || l.is_some() => {
                    bad(s.is_some_and(|s| s < ONECLICK_SLIPPAGE_MIN)
                        || l.is_some_and(|l| l < ONECLICK_LOSS_MIN));
                }
                _ => fail("E_RESTRICT_BODY"),
            }
        }
        "home" => {
            let j: RHome = de(&body);
            bad(!j.removed || !home_ok(&j.chain));
        }
        "cosign" => {
            let j: RCosign = de(&body);
            bad(j.role.as_deref().is_some_and(|r| r != "relayer"));
            match (j.key, j.removed, j.k, j.max_age) {
                (Some(k), Some(true), None, None) => {
                    let key = canon_cosign_key(&k.key).unwrap_or_else(|| fail("E_RESTRICT_BODY"));
                    bind_cosign(&mut t.cosign, "relayer", k.idx, &key);
                    body["key"]["key"] = json!(key);
                }
                (None, None, Some(k), None) => bad(k == 0 || k > MAX_COSIGN_KEYS),
                (None, None, None, Some(a)) => bad(a < COSIGN_MAX_AGE.0 || a > COSIGN_MAX_AGE.1),
                _ => fail("E_RESTRICT_BODY"),
            }
        }
        // the off-chain section: the checkers read it (plan §5.15 CS-I10)
        _ => {}
    }
    body
}

/// The overlay's capacities over the whole active set (plan §3.3 `px`): venue patches (one per
/// venue and field), Plach programs removed, taxed templates added, fee keys removed.
fn check_capacity(set: &[Restriction]) {
    let mut patches: BTreeSet<(String, &str)> = BTreeSet::new();
    let mut programs: BTreeSet<String> = BTreeSet::new();
    let mut taxed: BTreeSet<String> = BTreeSet::new();
    let mut fee_keys: BTreeSet<String> = BTreeSet::new();
    for r in set {
        let b: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
        let s = |f: &str| b.get(f).and_then(|x| x.as_str()).unwrap_or_default().to_string();
        match r.section.as_str() {
            "venues" => {
                for f in ["max_gas_tgas", "leg2_min_gas_tgas", "storage_top_up_op"] {
                    if b.get(f).is_some_and(|x| !x.is_null()) {
                        patches.insert((s("id"), f));
                    }
                }
                for p in b.get("programs_removed").and_then(|x| x.as_array()).into_iter().flatten() {
                    programs.insert(p.as_str().unwrap_or_default().to_string());
                }
            }
            "taxed" => {
                taxed.insert(format!("{}:{}", s("suffix"), s("kind")));
            }
            "fee" if b.get("key").is_some() => {
                fee_keys.insert(s("key"));
            }
            _ => {}
        }
    }
    for (n, cap, what) in [
        (patches.len(), N_PATCHES, "E_CAPACITY:patches"),
        (programs.len(), N_PROGRAMS_OFF, "E_CAPACITY:programs"),
        (taxed.len(), N_TAXED_ADDED, "E_CAPACITY:taxed"),
        (fee_keys.len(), N_FEE_KEYS_OFF, "E_CAPACITY:fee_keys"),
    ] {
        if n > cap {
            fail(what);
        }
    }
}

/// At a relayer `gen` bump, every active refusal names its key's slot in the new `gen`: the slot the new
/// `gen` lists it at (a compiled slot's never moves), else the lowest free addition slot, bound to the key
/// in the new table so no page of that `gen` can list another key there. An account rebased to the new
/// `gen` holds a key the new `gen` doesn't list at no slot, so a refusal left at its old `gen` would bind
/// nothing there (`other_gen`) and the held key would still fire (M7). No free slot: E_RELAYER_IDX. Within
/// R (E_RESTRICT_SIZE, V7). Returns the set to write.
fn rebase_refusals(table: &mut GenTable) -> Vec<Restriction> {
    let mut set = restrictions();
    for r in set.iter_mut().filter(|r| r.section == "relayer") {
        let mut b: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
        let key = b.get("key").and_then(|k| k.as_str()).unwrap_or_default().to_string();
        let idx = match table.slots.iter().find(|(_, k)| *k == key) {
            Some((i, _)) => *i,
            None => {
                let free = (COMPILED_KEY_SLOTS..KEY_SLOTS)
                    .map(|i| i as u8)
                    .find(|i| !table.slots.iter().any(|(s, _)| s == i))
                    .unwrap_or_else(|| fail("E_RELAYER_IDX"));
                table.slots.push((free, key));
                free
            }
        };
        b["idx"] = json!(idx);
        b["gen"] = json!(table.gen);
        r.body = sorted(b).to_string();
    }
    check_restrict_size(&set);
    set
}

// ---------------------------------------------------------------- the doors

/// A named page in a `set_platform_config` call.
struct Named<'a> {
    name: &'a str,
    kind: Kind,
    text: Option<&'a str>,
}

/// What a set does to the overlay venue family, checked and not yet written.
#[derive(Default)]
struct VenueSet {
    /// The `gen` it starts.
    gen: Option<u32>,
    /// The overlay ids it drops.
    delisted: Vec<String>,
    /// The index table and the entries to record as listed (None: no overlay page named).
    table: Option<GenTable>,
    entries: Vec<VenueEntry>,
}

/// What a set does to the relayer family, checked and not yet written.
#[derive(Default)]
struct RelayerSet {
    gen: Option<u32>,
    table: Option<GenTable>,
    /// The restriction set with its refusals rebased (a `gen` bump only).
    restrict: Option<Vec<Restriction>>,
}

impl Factory {
    /// The overlay pages of a set (and the base page's shape): the `gen` rule, the index table, the ids and
    /// overlaps by lookup. Writes nothing: the door writes once every check has passed.
    fn set_venue_pages(&self, named: &[Named], atoms: &mut BTreeMap<String, usize>) -> VenueSet {
        let mut entries: Vec<VenueEntry> = vec![];
        let mut gens = BTreeSet::new();
        let (mut texts, mut any) = (0, false);
        for p in named {
            match (p.kind, p.text) {
                (Kind::Base, t) => {
                    let es = t.map(venue_entries).unwrap_or_default();
                    if es.iter().any(|e| e.idx.is_some()) {
                        fail("E_PAGE_RANGE"); // the base page holds patches only
                    }
                    atoms.insert(p.name.to_string(), es.iter().map(|e| e.atom).sum());
                }
                (Kind::Overlay(k), t) => {
                    any = true;
                    let mut sum = 0;
                    if let Some(t) = t {
                        let (g, es) = overlay_entries(p.name, k, t);
                        gens.insert(g);
                        texts += 1;
                        sum = es.iter().map(|e| e.atom).sum();
                        entries.extend(es);
                    }
                    atoms.insert(p.name.to_string(), sum);
                }
                _ => {}
            }
        }
        if !any {
            return VenueSet::default();
        }
        let mut table = venue_table();
        let bump = new_gen(&gens, table.gen, texts, OVERLAY_PAGES);
        // the ids the named pages held (every overlay page at a bump: all are replaced); within a `gen` an
        // id stays on its index's page, so the named pages' old ids are all it can drop
        let old: Vec<String> = named
            .iter()
            .filter_map(|p| match p.kind {
                Kind::Overlay(k) => Some((p.name, k)),
                _ => None,
            })
            .flat_map(|(n, k)| page_text(n).map(|t| overlay_entries(n, k, &t).1).unwrap_or_default())
            .map(|e| e.id)
            .collect();
        if let Some(g) = bump {
            table = GenTable { gen: g, slots: vec![] };
        }
        let verifier = self.verifier();
        let base: Vec<(String, DexKind)> = rd::<Vec<(String, DexKind)>>(KEY_BASE_EVER)
            .into_iter()
            .chain(self.dexes().into_iter().map(|d| (d.id.to_string(), d.kind)))
            .collect();
        // this set's entries, so two newcomers that overlap are refused in either order
        let mut now = Listing::default();
        for e in entries.iter() {
            now.family.insert(&e.id, e.family.as_ref());
            if let Some((_, p)) = e.id.split_once('.') {
                now.parents.insert(p);
            }
        }
        for e in entries.iter() {
            if bad_id(&e.id, &self.wrap, &verifier) {
                fail("E_VENUE_ID");
            }
            if base.iter().any(|(b, _)| *b == e.id) {
                fail("E_VENUE_OVERLAP"); // a base id is a patch, never an overlay entry
            }
            bind(&mut table.slots, e.idx.unwrap_or_default(), &e.id, "E_VENUE_IDX");
            // every base row, every other entry and every id ever listed (its recovery row, with the
            // family it was last listed with, or its family in this set)
            if base.iter().any(|(b, k)| overlap((&e.id, e.family.as_ref()), (b, Some(k))))
                || overlaps_listed(&e.id, e.family.as_ref(), &now)
            {
                fail("E_VENUE_OVERLAP");
            }
        }
        let mut delisted: Vec<String> = vec![];
        for id in old {
            if !entries.iter().any(|e| e.id == id) && !delisted.contains(&id) {
                delisted.push(id);
            }
        }
        VenueSet { gen: bump, delisted, table: Some(table), entries }
    }

    /// The relayer pages of a set: the `gen` rule, the slot table, retired keys (into `retired`); at a bump,
    /// the active refusals' slots. Writes nothing.
    fn set_relayer_pages(
        named: &[Named],
        atoms: &mut BTreeMap<String, usize>,
        retired: &mut Retired,
    ) -> RelayerSet {
        let mut keys: Vec<(u8, String)> = vec![];
        let mut gens = BTreeSet::new();
        let (mut texts, mut any) = (0, false);
        for p in named {
            if let Kind::Relayer(k) = p.kind {
                any = true;
                let mut sum = 0;
                if let Some(t) = p.text {
                    let (g, ks) = relayer_keys(p.name, k, t);
                    gens.insert(g);
                    texts += 1;
                    sum = other_atoms("relayer", t);
                    keys.extend(ks);
                }
                atoms.insert(p.name.to_string(), sum);
            }
        }
        if !any {
            return RelayerSet::default();
        }
        let mut table = relayer_table();
        let bump = new_gen(&gens, table.gen, texts, RELAYER_PAGES);
        let old: Vec<String> = named
            .iter()
            .filter_map(|p| match p.kind {
                Kind::Relayer(k) => Some((p.name, k)),
                _ => None,
            })
            .flat_map(|(n, k)| page_text(n).map(|t| relayer_keys(n, k, &t).1).unwrap_or_default())
            .map(|(_, k)| k)
            .collect();
        if let Some(g) = bump {
            // a compiled slot never moves: its bindings (from refusals) carry over
            table.slots.retain(|(i, _)| (*i as usize) < COMPILED_KEY_SLOTS);
            table.gen = g;
        }
        for (idx, key) in keys.iter() {
            if retired.relayer.contains(key) {
                fail("E_KEY_RETIRED");
            }
            bind(&mut table.slots, *idx, key, "E_RELAYER_IDX");
        }
        for key in old {
            if !keys.iter().any(|(_, k)| *k == key) && !retired.relayer.contains(&key) {
                retired.relayer.push(key);
            }
        }
        let restrict = bump.map(|_| rebase_refusals(&mut table));
        RelayerSet { gen: bump, table: Some(table), restrict }
    }

    /// The unpaged sections' checks (today's `check_sections` per page): fee keys never listed again once
    /// dropped (into `retired`), the 1Click and co-signer key indices; and their atoms. Writes nothing:
    /// returns the 1Click and co-signer tables to write.
    #[allow(clippy::type_complexity)]
    fn set_section_pages(
        named: &[Named],
        atoms: &mut BTreeMap<String, usize>,
        retired: &mut Retired,
    ) -> (Option<Vec<String>>, Option<Vec<(String, u8, String)>>) {
        let (mut oneclick, mut cosign) = (None, None);
        for p in named.iter().filter(|p| p.kind == Kind::Section) {
            atoms.insert(p.name.to_string(), p.text.map_or(0, |t| other_atoms(p.name, t)));
            match (p.name, p.text) {
                ("fee", t) => {
                    let new_fee = fee_keys(t);
                    if new_fee.iter().any(|k| retired.fee.contains(k)) {
                        fail("E_KEY_RETIRED");
                    }
                    for k in fee_keys(page_text("fee").as_deref()) {
                        if !new_fee.contains(&k) && !retired.fee.contains(&k) {
                            retired.fee.push(k);
                        }
                    }
                }
                ("oneclick", Some(t)) => {
                    let mut ix = oneclick_table();
                    for k in key_refs(section_json(t, "oneclick").get("keys"), "oneclick") {
                        let key = canon_cosign_key(&k.key)
                            .unwrap_or_else(|| fail("E_SECTION:oneclick"));
                        bind_oneclick(&mut ix, k.idx, &key);
                    }
                    oneclick = Some(ix);
                }
                ("cosign", Some(t)) => {
                    let mut ix = cosign_table();
                    if let Some(m) = section_json(t, "cosign").as_object() {
                        for (role, r) in m.iter().filter(|(n, _)| n.as_str() != "max_age") {
                            for k in key_refs(r.get("keys"), "cosign") {
                                let key = canon_cosign_key(&k.key)
                                    .unwrap_or_else(|| fail("E_SECTION:cosign"));
                                bind_cosign(&mut ix, role, k.idx, &key);
                            }
                        }
                    }
                    cosign = Some(ix);
                }
                _ => {}
            }
        }
        (oneclick, cosign)
    }
}

#[near]
impl Factory {
    /// Doc §1.1 (1.4.0, admin, 1 yocto): the named pages replaced (a text) or removed (null), every other
    /// page kept; one `seq` bump. Refused: a name outside the grammar (E_SECTION_NAME) or one of a 1.7.0
    /// section that isn't one of its 20 pages (E_PAGE_RANGE); a page over P serialized (E_PAGE_SIZE); an
    /// entry outside its page's index range (E_PAGE_RANGE); a `gen` other than the family's, or its next on
    /// every page of the family (E_GEN); the narrowing pages past N_INIT (E_INIT_SIZE); a `gen` bump whose
    /// rewritten refusal bodies pass R (E_RESTRICT_SIZE); and every check `check_sections` made per section.
    /// Event `platform_config_set {seq, gen?: {family: gen}, pages: {name: sha256 | null}, delisted}`
    /// (`delisted`: the overlay ids the call drops, for the ops census; past 8 KiB their count and
    /// `"truncated": true`).
    #[payable]
    pub fn set_platform_config(&mut self, pages: BTreeMap<String, Option<String>>) {
        self.assert_admin();
        self.settle();
        let named: Vec<Named> = pages
            .iter()
            .map(|(n, t)| {
                let kind = kind(n);
                if let Some(t) = t {
                    if page_bytes(t) > MAX_PAGE_BYTES {
                        fail("E_PAGE_SIZE");
                    }
                    section_json(t, n);
                }
                Named { name: n, kind, text: t.as_deref() }
            })
            .collect();
        // the named compiled pages' atoms after the call
        let mut atoms: BTreeMap<String, usize> = BTreeMap::new();
        let mut retired: Retired = rd(KEY_RETIRED);
        let was = retired.clone();
        let venues = self.set_venue_pages(&named, &mut atoms);
        let relayer = Self::set_relayer_pages(&named, &mut atoms, &mut retired);
        let (oneclick, cosign) = Self::set_section_pages(&named, &mut atoms, &mut retired);
        // the applied-config bound on every account (5e re-check N1; doc §3.4): the fixed record, the
        // compiled removals and every published page's atoms. Recovery rows are each account's own. One bound for
        // both index families (Q6): 224 overlay venues, or fewer venues and more relayer additions, within 32 KiB
        // of atoms (the worst real read: 111 relayer additions beside 224 venues).
        let total: usize =
            compiled_pages().iter().map(|n| atoms.get(n).copied().unwrap_or_else(|| page_atoms(n))).sum();
        if PC_FIXED_BYTES + PC_COMPILED_RESERVE + total > MAX_PC_BYTES {
            fail("E_PC_SIZE");
        }
        let narrowing: usize = NARROWING_PAGES
            .iter()
            .map(|n| match pages.get(*n) {
                Some(t) => t.as_deref().map_or(0, page_bytes),
                None => page_text(n).as_deref().map_or(0, page_bytes),
            })
            .sum();
        if narrowing > N_INIT {
            fail("E_INIT_SIZE");
        }
        // every check passed: the writes
        if let Some(t) = &venues.table {
            write(KEY_VENUE_TABLE, t);
        }
        for e in venues.entries.iter() {
            list_overlay(e);
        }
        if let Some(t) = &relayer.table {
            write(KEY_RELAYER_TABLE, t);
        }
        if let Some(set) = &relayer.restrict {
            write(KEY_RESTRICT, set);
        }
        write_if(KEY_RETIRED, &was, &retired);
        if let Some(ix) = &oneclick {
            write(KEY_ONECLICK, ix);
        }
        if let Some(ix) = &cosign {
            write(KEY_COSIGN, ix);
        }
        let s = seq() + 1;
        set_seq(s);
        // W2c: a venue generation bump freezes the 8 overlay pages as the generation it ends left them (every one is
        // named and replaced below), so an account still landing that generation reads them whole
        if let Some(g) = venues.gen {
            for k in 0..OVERLAY_PAGES {
                let n = format!("venues:{k}");
                write(&frozen_key(g - 1, &n), &page(&n).unwrap_or_default());
            }
        }
        for p in named.iter() {
            let key = cat(PREFIX_PAGE, p.name.as_bytes());
            if !env::storage_has_key(&key) {
                push_listed(KEY_PAGE_NAMES, p.name);
            }
            write(&key, &Page { text: p.text.map(str::to_string), changed: s });
            let gb = cat(PREFIX_PAGE_ATOMS, p.name.as_bytes());
            match atoms.get(p.name) {
                Some(a) if *a > 0 => {
                    env::storage_write(&gb, &(*a as u32).to_le_bytes());
                }
                _ => {
                    env::storage_remove(&gb);
                }
            }
        }
        let hashes: Map<String, Value> = named
            .iter()
            .map(|p| (p.name.to_string(), p.text.map_or(Value::Null, |t| json!(sha_b58(t.as_bytes())))))
            .collect();
        let mut d = json!({ "seq": U64(s), "pages": hashes });
        if venues.gen.is_some() || relayer.gen.is_some() {
            let mut g = Map::new();
            if let Some(v) = venues.gen {
                g.insert("venues".into(), json!(v));
            }
            if let Some(r) = relayer.gen {
                g.insert("relayer".into(), json!(r));
            }
            d["gen"] = Value::Object(g);
        }
        list_or_count(&mut d, "delisted", venues.delisted.into_iter().map(Value::String).collect());
        event("platform_config_set", d);
    }

    /// Plan §3.6: adds items to the active restriction set at once (admin, 1 yocto). Each item is
    /// `{"<section>": {body}}`, one section the oldest live account code knows, a body it reads.
    /// Every item gets `at` = the new `seq`, except one identical to an active item, which keeps
    /// its `at` (re-publication never changes it) unless `supersede` gives it the new one (it then
    /// supersedes owners' overrides with no lift). Refused past an overlay capacity or past R bytes of
    /// the whole active set (E_RESTRICT_SIZE); pages never count (doc §1.2: it reads `seq`, the set and the
    /// three key tables only). Event `platform_restricted`: the items, past 8 KiB their count.
    #[payable]
    pub fn restrict_platform(&mut self, items: Vec<Value>, supersede: Option<bool>) {
        self.assert_admin();
        self.settle();
        if items.is_empty() {
            fail("E_RESTRICT_ITEMS");
        }
        let s = seq() + 1;
        let mut set = restrictions();
        let mut t = KeyTables::load();
        let mut named = vec![];
        for it in items {
            let Some((section, body)) = it.as_object().filter(|m| m.len() == 1).and_then(|m| m.iter().next())
            else {
                fail("E_RESTRICT_ITEM")
            };
            if !RESTRICT_SECTIONS.contains(&section.as_str()) {
                fail("E_RESTRICT_SECTION");
            }
            let body = sorted(check_body(section, body.clone(), &mut t)).to_string();
            match set.iter_mut().find(|r| r.section == *section && r.body == body) {
                Some(r) if supersede == Some(true) => r.at = s,
                Some(_) => {}
                None => set.push(Restriction { at: s, section: section.clone(), body: body.clone() }),
            }
            named.push(item_json(section, &body));
        }
        check_capacity(&set);
        check_restrict_size(&set);
        set_seq(s);
        write(KEY_RESTRICT, &set);
        t.save();
        let mut d = json!({ "seq": U64(s), "supersede": supersede == Some(true) });
        list_or_count(&mut d, "items", named);
        event("platform_restricted", d);
    }

    /// Plan §3.6: drops every active item restricted at `seq` (admin, 1 yocto), at once. Bumps
    /// `seq`. A follow-section item stops applying at each account's next sync; owner-accept items
    /// and the fee never come back by a lift (they edited the account's applied config). The event's
    /// items past 8 KiB are their count (a restriction of R bytes stays liftable under the 16 KiB log
    /// limit).
    #[payable]
    pub fn lift_restriction(&mut self, seq: U64) {
        self.assert_admin();
        self.settle();
        let mut set = restrictions();
        let lifted: Vec<Value> =
            set.iter().filter(|r| r.at == seq.0).map(|r| item_json(&r.section, &r.body)).collect();
        if lifted.is_empty() {
            fail("E_NO_RESTRICTION");
        }
        set.retain(|r| r.at != seq.0);
        let s = self::seq() + 1;
        set_seq(s);
        write(KEY_RESTRICT, &set);
        let mut d = json!({ "seq": U64(s), "lifted": seq });
        list_or_count(&mut d, "items", lifted);
        event("platform_restriction_lifted", d);
    }

    /// Doc §1.1, decision 1: `{seq, restrict, pages: {name: text | null}}` from one state, any caller.
    /// The active restriction set rides in every read; `pages` holds only the names asked (`null`: no such
    /// page). `pages: []` is the restrictions read. Refused: more than 20 names, a name asked twice
    /// (E_PAGES_ARG). At most R + n x P + the envelope (both bounds are on this serialized form). Returns the
    /// text itself (`pages_read`): the restrictions ride as their stored text, never parsed (doc §A.2 c).
    pub fn get_platform_pages(&self, pages: Vec<String>) {
        env::value_return(pages_read(pages).as_bytes());
    }

    /// W2c (CTO ruling 24 Nov 21:14Z), additive: `get_platform_pages` with the overlay pages at venue generation
    /// `venue_gen` (absent: the current one; a past one as it was frozen when the next started, never pruned) and
    /// `"venue_gen": <the current one>` after `pages`. What trading-account 1.7.0's sync reads, so an account mid-way
    /// through a generation's pages lands that generation's, whatever the factory has started since. Refused: as
    /// `get_platform_pages`, and a generation not started yet (E_GEN). At most R + n x P + the envelope + 24 B.
    pub fn get_platform_pages_gen(&self, pages: Vec<String>, venue_gen: Option<u32>) {
        env::value_return(pages_read_gen(pages, venue_gen).as_bytes());
    }

    /// The factory's tables, paged (off-chain only; the account never reads it): `venues` / `relayer` (the
    /// current `gen`'s index, `[idx, id]` / `[slot, key]`, with `gen`), `oneclick`, `cosign` (`[role, idx,
    /// key]`), `retired` (`{kind, key}`), `overlay_rows` (`[id, row bytes, family]`, every id ever listed)
    /// and `pages` (`{name, changed, sha256}` per page ever stored; `changed` = the `seq` of the set that
    /// last replaced or removed it, `sha256` null once removed). `{total, items}`, at most 256 rows a call.
    pub fn get_platform_index(&self, table: String, from_index: Option<u32>, limit: Option<u32>) -> Value {
        let from = from_index.unwrap_or(0);
        let limit = limit.unwrap_or(MAX_INDEX_PAGE).min(MAX_INDEX_PAGE);
        let slice = |all: Vec<Value>| {
            let total = all.len();
            let items: Vec<Value> = all.into_iter().skip(from as usize).take(limit as usize).collect();
            json!({ "total": total, "items": items })
        };
        let gen_table = |t: GenTable| {
            let mut v = slice(t.slots.iter().map(|(i, k)| json!([i, k])).collect());
            v["gen"] = json!(t.gen);
            v
        };
        match table.as_str() {
            "venues" => gen_table(venue_table()),
            "relayer" => gen_table(relayer_table()),
            "oneclick" => slice(oneclick_table().into_iter().map(Value::String).collect()),
            "cosign" => slice(cosign_table().iter().map(|c| json!(c)).collect()),
            "retired" => {
                let r: Retired = rd(KEY_RETIRED);
                let tag = |kind: &str, l: Vec<String>| {
                    l.into_iter().map(|k| json!({ "kind": kind, "key": k })).collect::<Vec<_>>()
                };
                slice([tag("relayer", r.relayer), tag("fee", r.fee)].concat())
            }
            "overlay_rows" => {
                let (total, ids) = listed(KEY_OVERLAY_IDS, from, limit);
                let items: Vec<Value> = ids
                    .into_iter()
                    .map(|id| {
                        let r = overlay_row(&id);
                        json!([id, r.as_ref().map(|r| r.row), r.and_then(|r| r.family)])
                    })
                    .collect();
                json!({ "total": total, "items": items })
            }
            "pages" => {
                let (total, names) = listed(KEY_PAGE_NAMES, from, limit);
                let items: Vec<Value> = names
                    .into_iter()
                    .map(|n| {
                        let p = page(&n).unwrap_or_default();
                        let sha = p.text.map_or(Value::Null, |t| json!(sha_b58(t.as_bytes())));
                        json!({ "name": n, "changed": U64(p.changed), "sha256": sha })
                    })
                    .collect();
                json!({ "total": total, "items": items })
            }
            _ => fail("E_TABLE"),
        }
    }
}

impl Factory {
    /// Records the base rows a new allowlist brings (accounts keep the base table they were
    /// created with, so an overlay entry must never overlap one).
    pub(crate) fn remember_base(&self, l: &[Dex]) {
        let mut ever: Vec<(String, DexKind)> = rd(KEY_BASE_EVER);
        let n = ever.len();
        for d in l {
            if !ever.iter().any(|(id, _)| id == d.id.as_str()) {
                ever.push((d.id.to_string(), d.kind.clone()));
            }
        }
        if ever.len() != n {
            write(KEY_BASE_EVER, &ever);
        }
    }
}

/// A new allowlist's rows never overlap an overlay venue the config ever listed (5e: the older row
/// wins on an account, so the base row would hide the overlay entry, or the reverse), by lookup.
pub fn check_base_rows(l: &[Dex]) {
    for d in l {
        if overlay_ever(d.id.as_str()) || overlaps_listed(d.id.as_str(), Some(&d.kind), &Listing::default()) {
            env::panic_str("E_BAD_ALLOWLIST");
        }
    }
}

/// Whether `id` is (or was) an overlay venue id.
pub fn overlay_ever(id: &str) -> bool {
    env::storage_has_key(&cat(PREFIX_OVERLAY_ROW, id.as_bytes()))
}
