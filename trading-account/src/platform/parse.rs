//! Parsing the factory's `get_platform_pages({pages})` result (factory 1.4.0; C70-77, C70-44:
//! docs/contracts/ta-170-config-pages.md §1.5). This is the shape the TA reads; the factory treats page contents
//! as opaque (plan §3.6).
//!
//! ```text
//! { "seq": "42",                                  // U64: bumped on every set, restriction and lift (S10)
//!   "restrict": [ { "at": "12", "<section>": {..} }, ... ],  // the active restriction set, in every read
//!   "pages": { "<page>": "<JSON text>" | null, ... } }       // only the pages asked; null = no such page
//! ```
//! The restrictions are parsed first, so a page that is too large or bad never stops them (decision 5). A page
//! is a JSON *string* whose sha256 is the content hash an owner accepts (`accept: {section: <page>, hash}`). A
//! `null` page is its compiled default (an absent section, as before). A page asked and refused whole (over
//! `MAX_PAGE_BYTES`, bad JSON, a wrong top shape, `missing` from the read, a family's generations mixed) and a
//! page not asked are **unread** (decision 4): their applied atoms, pending items, consent and slot stay as they
//! are. Page texts:
//! - `venues`: `[{"id", "family"?, "programs"?, "orderable"?, "chain_leg"?, "relayer"?, "enabled"?,
//!   "max_gas_tgas"?, "leg2_min_gas_tgas"?, "storage_top_up_op"?, "code_hash"?}]`: patches of the account's
//!   base table only (no `idx`, `quote` or `token_rule`; `family` absent or the base one).
//! - `venues:0` .. `venues:7`: `{"gen", "entries": [{"id", "idx", "family", "quote"?, "token_rule"?:
//!   {"under","exact"}, ...as above}]}`: overlay entries with `idx` in `[28k, 28k + 28)` of generation `gen`.
//! - `taxed`: `[{"suffix", "kind", "view_gas_tgas"}]` (<= 16; a compiled template left out is
//!   removed).
//! - `limits`: `{"<limit name>": "<U128>", ...}`; `features`: `{"off": [bit, ...]}`.
//! - `fee`: `{"fee_bps"?, "fee_keys"?: ["ed25519:.."]}` (a `recipient` is refused, `unsupported`:
//!   every fee goes to STATE's recipient; 5e review M3).
//! - `relayer:0` .. `relayer:3`: `{"gen", "keys": [{"idx", "key"}]}`: additions to the compiled set at slots
//!   `[32 + 56k, min(32 + 56(k + 1), 255))` of generation `gen`.
//! - `oneclick`: `{"keys": [{"idx", "key"}], "max_slippage_bps", "max_loss_bps"}`;
//!   `home`: `{"chains": ["eth", ...]}`.
//! - `cosign`: `{"relayer"?: {"keys": [{"idx": 0..63, "key"}], "k", "on"?}, "max_age"?}` (the full set;
//!   `on`: the platform's co-signing switch, absent = off, C70-26).
//!
//! Restriction bodies (each element carries `at`, its stable `restricted_at_seq`, and exactly one
//! known section key; any other key, and any unknown field of a body or of its `key` object, is
//! ignored and named in one `config_fields_ignored` event: a restriction only narrows, so its
//! readable part applied without an unknown qualifier is at least as narrow):
//! - `venues`: `{"id", "enabled"?, "orderable"?, "chain_leg"?, "relayer"?, "max_gas_tgas"?,
//!   "leg2_min_gas_tgas"?, "storage_top_up_op"?, "programs_removed"?}`
//! - `taxed`: `{"suffix", "kind", "view_gas_tgas", "removed"?}`; `limits`: `{"name", "value"}`;
//!   `features`: `{"bit", "on"}`; `fee`: `{"fee_bps"}` | `{"key", "removed"}` | `{"recipient"}`;
//!   `relayer`: `{"key", "idx", "refused", "gen"?}` (`idx`: the key's slot in the factory's index of
//!   generation `gen`, absent = 0; used only when `gen` is the account's own, C70-44); `oneclick`: `{"key": {"idx", "key"}, "removed"}` |
//!   `{"max_slippage_bps"?, "max_loss_bps"?}`; `home`: `{"chain", "removed"}`;
//!   `cosign`: `{"role"?, "key"?: {"idx", "key"}, "removed"?, "k"?, "max_age"?}`.
//!
//! Anything unknown or invalid is refused one item at a time (`config_item_refused{reason}`); the
//! rest still applies (S11, S12, K1). Only a top level that isn't this shape refuses the sync.
//! A restriction refused for an unreadable or out-of-bounds body keeps its section's applied
//! overlay this sync (`restrict_keep`): the active set is a full set, so a refusal would otherwise
//! read as a lift. A widening form (`not_narrowing`) and a section or role this code doesn't know
//! (K1, K4) never had an effect here, so they keep nothing.
//! A refused item changes nothing (S12): in a full-set list (venues, taxed, fee keys, relayer and
//! cosign keys) absence means removal, so an item whose identity can't be read (no id, an id or
//! key that doesn't parse, an unreadable kind or role) keeps every atom of its section that the
//! read leaves out at its applied value this sync (`keep_absent`, review M2).
use super::model::*;
use crate::json as raw_json;
use crate::msg::DexKind;
use crate::venues::tax::TaxKind;
use near_sdk::json_types::U128;
use near_sdk::{AccountId, PublicKey};
use std::collections::{BTreeMap, BTreeSet};

/// R: the restriction set as the view serializes it (decision 2). 16 KiB is an estimate (today's whole-config
/// budget); sandbox row G2 measures it.
pub const MAX_RESTRICT_BYTES: usize = 16 * 1_024;
/// P: one page as the view serializes it (its escaped JSON string, quotes included; decision 2). 12 KiB is an
/// estimate; rows G1 and G3 measure it.
pub const MAX_PAGE_BYTES: usize = 12 * 1_024;
/// The read's envelope beside R and the pages: `{"seq":"<u64>","restrict":,"pages":{}}` is at most 53 B, 96 with
/// `get_platform_pages_gen`'s `,"venue_gen":<u32>,"relayer_gen":<u32>` (W2c / UNR-D-43), and
/// each page adds its quoted name, a colon and a comma (at most 13 B, `"venues:7":,`). The view's JSON is
/// compact (no whitespace).
pub const ENVELOPE_BYTES: usize = 128;
pub const ENVELOPE_PAGE_BYTES: usize = 16;

/// The most a read of `n` pages can be (§1.4: R + n x P + envelope): every read of factory-accepted pages fits.
pub fn max_read_bytes(n: usize) -> usize {
    MAX_RESTRICT_BYTES + n * (MAX_PAGE_BYTES + ENVELOPE_PAGE_BYTES) + ENVELOPE_BYTES
}

/// A published owner-accept section: absent (= compiled default), valid, or refused.
#[derive(Clone, Debug, PartialEq)]
pub enum Owned<T> {
    Absent,
    Valid(T),
    Invalid,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OneClickPub {
    pub keys: Vec<(u8, [u8; 32], bool)>,
    pub max_slippage_bps: u16,
    pub max_loss_bps: u16,
}

/// One accepted restriction effect.
#[derive(Clone, Debug, PartialEq)]
pub enum RItem {
    /// `off[VF_*]` = switch that flag off.
    Venue {
        id: String,
        off: [bool; 4],
        max_gas: Option<u32>,
        leg2_min: Option<u32>,
        topup_op: Option<u128>,
        programs_removed: Vec<String>,
    },
    TaxedAdded {
        suffix: String,
        kind: u8,
        gas: u8,
    },
    Limit {
        i: usize,
        v: u128,
    },
    FeatureOff(u8),
    FeeBps(u16),
    FeeKeyRemoved([u8; 32]),
    /// A refused key and its platform slot as published in the factory's index of generation `gen` (absent =
    /// 0): the slot binds only in the account's own generation (C70-44, V5).
    RelayerRefused {
        key: String,
        idx: u8,
        gen: u32,
    },
    OneclickKeyRemoved {
        idx: u8,
        key: [u8; 32],
        pq: bool,
    },
    OneclickBounds {
        slippage: Option<u16>,
        loss: Option<u16>,
    },
    HomeRemoved(String),
    /// A watcher key removed, with its published index (the account's own index wins).
    CosignKeyRemoved {
        idx: u8,
        key: String,
    },
    CosignK(u8),
    CosignMaxAge(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Restrict {
    pub at: u64,
    pub name: String,
    pub item: RItem,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Published {
    pub seq: u64,
    /// The pages this read applies (bit per page, `PAGES`): asked, carried and parsed. Every other page is
    /// unread (decision 4).
    pub read: u32,
    /// sha256 of each page read (the owner consent's `hash`; None for a `null` or unread page).
    pub hashes: [Option<[u8; 32]>; N_PAGES],
    /// The generation each family's pages carried (overlay venues, relayer additions): None = no page of the
    /// family with text was read.
    pub gens: [Option<u32>; 2],
    /// W2c: the factory's current venue generation, as `get_platform_pages_gen` names it (None: a read without it,
    /// `init`'s).
    pub venue_gen: Option<u32>,
    /// UNR-D-43: the factory's current relayer generation, if the read includes top-level `"relayer_gen"`.
    pub relayer_gen: Option<u32>,
    /// W2c: the venue generation the sync asked the overlay pages at (`get_platform_pages_gen`'s `venue_gen`; None:
    /// the current one). Set by the caller, never by the read.
    pub asked_gen: Option<u32>,
    /// The follow-section atoms of every page read (an absent atom = its default).
    pub atoms: BTreeMap<ItemKey, Val>,
    /// Refused items whose identity is known: they change nothing this sync.
    pub skip: BTreeSet<ItemKey>,
    /// Pages with an item whose identity couldn't be read (bit per page): an atom of that page the read
    /// leaves out keeps its applied value (it may be the unreadable item), never "removed".
    pub keep_absent: u32,
    pub oneclick: Owned<OneClickPub>,
    pub home: Owned<Vec<String>>,
    pub restrict: Vec<Restrict>,
    pub refused: Vec<(String, &'static str)>,
    /// Sections with a restriction refused for an unreadable or out-of-bounds body (bit per
    /// section): the sync keeps that section's applied overlay, so the refusal never reads as a
    /// lift of the restriction it may be.
    pub restrict_keep: u16,
    /// Per section, the lowest readable `at` of a restriction kept that way (`u64::MAX` = none):
    /// an owner allow never binds at or past it (5c re-check Nit 2, `Px::kept_at`). A kept item
    /// whose `at` can't be read is counted in `restrict_keep_unread_at` instead (5d nit a).
    pub restrict_keep_at: [u64; N_SECTIONS],
    /// Per section, the highest `at` kept that way (the read's `seq` for an unreadable `at`; 0 =
    /// none): part of `Px::restricted_max_at` (5c third pass Minor).
    pub restrict_keep_max_at: [u64; N_SECTIONS],
    /// Sections (bit per section) with a kept restriction whose `at` couldn't be read: the sync
    /// holds the seq it first saw one there (`Px::kept_unread_at`, 5d nit a).
    pub restrict_keep_unread_at: u16,
    /// Accepted restrictions with fields this code doesn't know, ignored: (item, field paths).
    pub ignored: Vec<(String, Vec<String>)>,
}

#[inline(never)]
fn parse_key_ref(b: &[u8], strict: bool) -> Option<(u8, String)> {
    let o = raw_json::Obj::open(b, strict.then_some(&["idx", "key"][..]))?;
    Some((o.req_u8("idx")?, o.req_str("key")?))
}

#[inline(never)]
fn opt_key_ref(o: &raw_json::Obj<'_>) -> Option<Option<(u8, String)>> {
    match o.raw("key") {
        None => Some(None),
        Some(v) if raw_json::trim(v) == b"null" => Some(None),
        Some(v) => parse_key_ref(v, false).map(Some),
    }
}

/// The canonical `ed25519:<b58>` of a key string, None if it isn't one.
fn ed25519(k: &str) -> Option<[u8; 32]> {
    ed25519_bytes(k)
}

/// A classical relayer key string (`ed25519:` / `secp256k1:`), in canonical form.
fn any_key(k: &str) -> Option<String> {
    let pk = k.parse::<PublicKey>().ok()?;
    matches!(pk.curve_type(), near_sdk::CurveType::ED25519 | near_sdk::CurveType::SECP256K1)
        .then(|| String::from(&pk))
}

fn account(s: &str) -> Option<AccountId> {
    s.parse().ok()
}

struct P<'a> {
    f: &'a Facts<'a>,
    /// The page being parsed.
    pg: u8,
    out: Published,
    /// The current restriction's ignored fields, recorded when it is accepted.
    ign: Vec<String>,
}

/// Every section: an element whose section can't be told keeps the whole overlay.
const ALL_SECTIONS: u16 = (1 << N_SECTIONS) - 1;

/// The fields each section's restriction body knows (the rest are ignored, reported).
const R_FIELDS: [&[&str]; N_SECTIONS] = [
    &[
        "id",
        "enabled",
        "orderable",
        "chain_leg",
        "relayer",
        "max_gas_tgas",
        "leg2_min_gas_tgas",
        "storage_top_up_op",
        "programs_removed",
    ],
    &["suffix", "kind", "view_gas_tgas", "removed"],
    &["name", "value"],
    &["bit", "on"],
    &["fee_bps", "key", "removed", "recipient"],
    &["key", "idx", "refused", "gen"],
    &["key", "removed", "max_slippage_bps", "max_loss_bps"],
    &["chain", "removed"],
    &["role", "key", "removed", "k", "max_age"],
];

/// The keys of an object `v` not in `known`, as `prefix` + key.
fn unknown_keys(v: &[u8], known: &[&str], prefix: &str) -> Vec<String> {
    raw_json::object_entries(v)
        .map(|m| {
            m.into_iter()
                .filter(|(k, _)| !known.contains(&k.as_ref()))
                .map(|(k, _)| format!("{prefix}{k}"))
                .collect()
        })
        .unwrap_or_default()
}

impl P<'_> {
    fn refuse(&mut self, name: String, why: &'static str) {
        self.out.refused.push((name, why));
    }
    fn refuse_key(&mut self, k: ItemKey, why: &'static str) {
        self.out.refused.push((item_name(&k), why));
        self.out.skip.insert(k);
    }
    /// A page refused whole, by name: unread (decision 4), never applied as absent.
    fn unread(&mut self, pg: u8, why: &'static str) {
        self.out.refused.push((PAGES[pg as usize].to_string(), why));
        self.out.read &= !(1 << pg);
        self.out.hashes[pg as usize] = None;
    }
    /// The page being parsed, refused whole for its top shape: unread.
    fn skip_section(&mut self, why: &'static str) {
        self.unread(self.pg, why);
    }
    /// An item of a full-set list whose identity can't be read (M2): refused, and the page's
    /// absent atoms keep their applied values.
    fn unreadable(&mut self, name: String, why: &'static str) {
        self.out.refused.push((name, why));
        self.out.keep_absent |= 1 << self.pg;
    }
    fn keeps_absent(&self) -> bool {
        self.out.keep_absent & (1 << self.pg) != 0
    }
    fn put(&mut self, k: ItemKey, v: Val) {
        self.out.atoms.insert(k, v);
    }
    /// A refused restriction: unless it is a widening form or names a section or role this code
    /// doesn't know, its section(s) keep their applied overlay this sync, and the lowest `at` kept
    /// per section is recorded (`at`: None when it can't be read, then the read's `seq`).
    fn refuse_r(&mut self, sections: u16, name: String, why: &'static str, at: Option<u64>) {
        self.out.refused.push((name, why));
        if !matches!(why, "not_narrowing" | "unknown_section" | "unknown_role") {
            self.out.restrict_keep |= sections;
            if at.is_none() {
                self.out.restrict_keep_unread_at |= sections;
            }
            for s in 0..N_SECTIONS {
                if sections & (1 << s) != 0 {
                    // an unreadable `at` never folds the read's seq into the readable minimum: the
                    // sync holds its own first-seen seq for it (5d nit a)
                    if let Some(at) = at {
                        self.out.restrict_keep_at[s] = self.out.restrict_keep_at[s].min(at);
                    }
                    let hi = at.unwrap_or(self.out.seq);
                    self.out.restrict_keep_max_at[s] = self.out.restrict_keep_max_at[s].max(hi);
                }
            }
        }
    }
}

/// Parses the factory read of the pages `asked` (bit per page; None: `init`'s read, whose pages are the ones it
/// carries). Err = the read as a whole can't be used (FR1: the sync then changes nothing): over
/// `max_read_bytes`, not the documented shape, or carrying a page that wasn't asked (`bad_read`).
pub fn parse(raw: &[u8], asked: Option<u32>, facts: &Facts) -> Result<Published, &'static str> {
    let n = asked.map_or(N_PAGES, |m| m.count_ones() as usize);
    if raw.len() > max_read_bytes(n) {
        return Err("too_large");
    }
    if !raw_json::syntax_ok(raw) {
        return Err("bad_json");
    }
    let top = raw_json::Obj::open(raw, None).ok_or("bad_json")?;
    let seq = top.req_u64_str("seq").ok_or("bad_json")?;
    let venue_gen = top.opt_u32("venue_gen").ok_or("bad_json")?;
    let relayer_gen = top.opt_u32("relayer_gen").ok_or("bad_json")?;
    let restrict_bytes = top.raw("restrict").ok_or("bad_json")?;
    let pages_bytes = top.raw("pages").ok_or("bad_json")?;
    let restrict_items = raw_json::array_items(restrict_bytes).ok_or("bad_json")?;
    let pages_entries = raw_json::Obj::open(pages_bytes, None).ok_or("bad_json")?.0;
    let mut carried = 0u32;
    for (name, _) in &pages_entries {
        carried |= 1 << page_code(name).ok_or("bad_read")?;
    }
    let asked = asked.unwrap_or(carried);
    if carried & !asked != 0 {
        return Err("bad_read");
    }
    let mut p = P {
        f: facts,
        pg: 0,
        out: Published {
            seq,
            read: 0,
            hashes: [None; N_PAGES],
            gens: [None; 2],
            venue_gen,
            relayer_gen,
            asked_gen: None,
            atoms: BTreeMap::new(),
            skip: BTreeSet::new(),
            keep_absent: 0,
            oneclick: Owned::Absent,
            home: Owned::Absent,
            restrict: vec![],
            refused: vec![],
            restrict_keep: 0,
            restrict_keep_at: [u64::MAX; N_SECTIONS],
            restrict_keep_unread_at: 0,
            restrict_keep_max_at: [0; N_SECTIONS],
            ignored: vec![],
        },
        ign: vec![],
    };
    // (1) the restrictions, first and alone (decision 5)
    for (n, r) in restrict_items.iter().enumerate() {
        p.restriction(n, r);
    }
    // (2) each page asked, in the compiled order: null = its compiled default; a page refused whole is unread
    let mut bodies: Vec<(u8, String)> = vec![];
    for pg in (0..N_PAGES as u8).filter(|pg| asked & (1 << pg) != 0) {
        match pages_entries.iter().find(|(k, _)| k.as_ref() == PAGES[pg as usize]).map(|(_, v)| *v) {
            None => p.unread(pg, "missing"),
            Some(v) if raw_json::trim(v) == b"null" => p.out.read |= 1 << pg,
            Some(v) if raw_json::trim(v).starts_with(b"\"") => {
                let Some(text) = raw_json::de_str(v) else {
                    p.unread(pg, "invalid");
                    continue;
                };
                // the unescaped text is never longer than the serialized string the factory bounded
                if text.len() > MAX_PAGE_BYTES {
                    p.unread(pg, "too_large");
                    continue;
                }
                if !raw_json::syntax_ok(text.as_bytes()) {
                    p.unread(pg, "bad_json");
                    continue;
                }
                p.out.read |= 1 << pg;
                p.out.hashes[pg as usize] = Some(near_sdk::env::sha256_array(text.as_bytes()));
                bodies.push((pg, text));
            }
            Some(_) => p.unread(pg, "invalid"),
        }
    }
    // a family's pages are one generation's: a page whose top shape can't be read is unread; pages carrying
    // different generations leave every page of the family unread (`gen_mixed`)
    let mut fam: Vec<(u8, u32)> = vec![];
    let mut fam_items: Vec<(u8, Vec<&[u8]>)> = vec![];
    for (pg, body) in bodies.iter().filter(|(pg, _)| (OVERLAY_PAGES | RELAYER_PAGES) & (1 << pg) != 0) {
        let venues = page_section(*pg) == S_VENUES;
        let parsed = raw_json::Obj::open(body.as_bytes(), Some(&["gen", "entries", "keys"])).and_then(|o| {
            let g = o.req_u32("gen")?;
            let (a_key, other_key) = if venues { ("entries", "keys") } else { ("keys", "entries") };
            if o.raw_opt(other_key).is_some() {
                return None;
            }
            let arr = o.raw(a_key).and_then(raw_json::array_items)?;
            Some((g, arr))
        });
        match parsed {
            Some((g, arr)) => {
                fam.push((*pg, g));
                fam_items.push((*pg, arr));
            }
            None => p.unread(*pg, "invalid"),
        }
    }
    for (f, mask) in [OVERLAY_PAGES, RELAYER_PAGES].into_iter().enumerate() {
        let of = |pg: &u8| mask & (1 << pg) != 0;
        let mut gens = fam.iter().filter(|(pg, _)| of(pg)).map(|(_, g)| *g);
        let Some(g) = gens.next() else { continue };
        if gens.any(|x| x != g) {
            for (pg, _) in fam.iter().filter(|(pg, _)| of(pg)) {
                p.unread(*pg, "gen_mixed");
            }
        } else {
            p.out.gens[f] = Some(g);
        }
    }
    for (pg, body) in bodies.iter() {
        if p.out.read & (1 << pg) == 0 {
            continue;
        }
        p.pg = *pg;
        let b = body.as_bytes();
        match page_section(*pg) {
            S_VENUES if *pg == PG_VENUES => match raw_json::array_items(b) {
                Some(a) => p.venues(&a),
                None => p.skip_section("invalid"),
            },
            S_VENUES => {
                let items =
                    fam_items.iter().find(|(id, _)| id == pg).map(|(_, a)| a.as_slice()).unwrap_or(&[]);
                p.venues(items);
            }
            S_RELAYER => {
                let items =
                    fam_items.iter().find(|(id, _)| id == pg).map(|(_, a)| a.as_slice()).unwrap_or(&[]);
                p.relayer(items);
            }
            S_TAXED => p.taxed(b),
            S_LIMITS => p.limits(b),
            S_FEATURES => p.features(b),
            S_FEE => p.fee(b),
            S_ONECLICK => p.out.oneclick = p.oneclick(b),
            S_HOME => p.out.home = p.home(b),
            _ => p.cosign(b),
        }
    }
    Ok(p.out)
}

// ---------------------------------------------------------------- sections

impl P<'_> {
    /// The base page (`venues`: base patches only) or an overlay page (`venues:k`: overlay entries with `idx` in
    /// the page's range). No item count: a page is bounded by its bytes (P) and an overlay page by its range.
    fn venues(&mut self, items: &[&[u8]]) {
        let base_page = self.pg == PG_VENUES;
        let range = page_range(self.pg);
        let page = PAGES[self.pg as usize];
        let mut seen_idx: Vec<u8> = vec![];
        const ALLOWED_VENUE_FIELDS: &[&str] = &[
            "id",
            "idx",
            "family",
            "quote",
            "token_rule",
            "programs",
            "orderable",
            "chain_leg",
            "relayer",
            "enabled",
            "max_gas_tgas",
            "leg2_min_gas_tgas",
            "storage_top_up_op",
            "code_hash",
        ];
        for (n, v) in items.iter().enumerate() {
            let Some(o) = raw_json::Obj::open(v, None) else {
                self.unreadable(format!("{page}:#{n}"), "invalid");
                continue;
            };
            let Some(id) = o.req_str("id") else {
                self.unreadable(format!("{page}:#{n}"), "invalid");
                continue;
            };
            let key = ItemKey::new(S_VENUES, 0, &id);
            if account(&id).is_none() {
                self.unreadable(format!("{page}:#{n}"), "bad_id");
                continue;
            }
            if self.out.atoms.contains_key(&key) || self.out.skip.contains(&key) {
                self.refuse(format!("{page}:#{n}"), "duplicate");
                continue;
            }
            // a base patch only on the base page, an overlay entry only on an overlay page
            if self.f.base_index(&id).is_some() != base_page {
                self.refuse_key(key, "invalid");
                continue;
            }
            let parsed = (!o.0.iter().any(|(k, _)| !ALLOWED_VENUE_FIELDS.contains(&k.as_ref())))
                .then_some(())
                .and_then(|()| {
                    // Advisory only (plan §3.4): never read on chain, still type-checked.
                    let _ = o.opt_str("code_hash")?;
                    Some((
                        o.opt_u8("idx")?,
                        o.opt::<DexKind>("family")?,
                        o.opt_account("quote")?,
                        o.opt::<TokenRule>("token_rule")?,
                        o.opt_vec_str("programs")?,
                        o.opt_bool("orderable")?,
                        o.opt_bool("chain_leg")?,
                        o.opt_bool("relayer")?,
                        o.opt_bool("enabled")?,
                        o.opt_u32("max_gas_tgas")?,
                        o.opt_u32("leg2_min_gas_tgas")?,
                        o.opt_u128("storage_top_up_op")?.map(U128),
                    ))
                });
            let Some((
                idx,
                family,
                quote,
                token_rule,
                programs,
                orderable,
                chain_leg,
                relayer,
                enabled,
                max_gas_tgas,
                leg2_min_gas_tgas,
                storage_top_up_op,
            )) = parsed
            else {
                self.refuse_key(key, "invalid");
                continue;
            };
            let spec = match self.f.base_index(&id) {
                // a base entry: a patch of STATE's immutable entry (its identity never changes)
                Some(i) => {
                    let kind = self.f.base[i].kind;
                    if family.is_some_and(|fam| fam != kind) {
                        self.refuse_key(key, "family_mismatch");
                        continue;
                    }
                    if idx.is_some() || quote.is_some() || token_rule.is_some() {
                        self.refuse_key(key, "invalid");
                        continue;
                    }
                    VenueSpec::default_for(kind, None)
                }
                None => match (idx, family) {
                    (Some(i), Some(fam)) => {
                        if !range.contains(&(i as usize)) {
                            self.refuse_key(key, "bad_index");
                            continue;
                        }
                        if seen_idx.contains(&i) {
                            self.refuse_key(key, "duplicate_index");
                            continue;
                        }
                        seen_idx.push(i);
                        let mut s = VenueSpec::default_for(fam, Some(i));
                        s.quote = quote;
                        s.token_rule = token_rule;
                        s
                    }
                    _ => {
                        self.refuse_key(key, "invalid");
                        continue;
                    }
                },
            };
            let mut s = spec;
            if let Some(p) = programs {
                s.programs = p;
            }
            s.orderable = orderable.unwrap_or(s.orderable);
            s.chain_leg = chain_leg.unwrap_or(s.chain_leg);
            s.relayer = relayer.unwrap_or(s.relayer);
            s.enabled = enabled.unwrap_or(s.enabled);
            s.max_gas_tgas = max_gas_tgas.unwrap_or(s.max_gas_tgas);
            s.leg2_min_gas_tgas = leg2_min_gas_tgas.unwrap_or(s.leg2_min_gas_tgas);
            s.storage_top_up_op = storage_top_up_op.unwrap_or(s.storage_top_up_op);
            if let Err(why) = s.check() {
                self.refuse_key(key, why);
                continue;
            }
            self.put(key, Val::Venue(Some(Box::new(s))));
        }
    }

    #[inline(never)]
    fn taxed(&mut self, body: &[u8]) {
        let Some(items) = raw_json::array_items(body) else {
            return self.skip_section("invalid");
        };
        let mut listed = 0usize;
        for (n, v) in items.iter().enumerate() {
            let parsed = raw_json::Obj::open(v, Some(&["suffix", "kind", "view_gas_tgas"])).and_then(|o| {
                Some((o.req_str("suffix")?, o.req::<TaxKind>("kind")?, o.req_u8("view_gas_tgas")?))
            });
            let Some((suffix, kind, view_gas_tgas)) = parsed else {
                // L8: an unknown view kind (or any bad shape) is refused alone, and may be a
                // compiled template's item: no template is removed this sync (M2)
                self.unreadable(format!("taxed:#{n}"), "invalid");
                continue;
            };
            let key = ItemKey::new(S_TAXED, tax_kind_code(kind), &suffix);
            if account(&suffix).is_none() || suffix.len() > 64 {
                self.unreadable(format!("taxed:#{n}"), "bad_id");
                continue;
            }
            if self.out.atoms.contains_key(&key) || self.out.skip.contains(&key) {
                self.refuse(format!("taxed:#{n}"), "duplicate");
                continue;
            }
            if listed >= MAX_TAXED {
                self.refuse_key(key, "too_many");
                continue;
            }
            if view_gas_tgas > TAX_VIEW_GAS_MAX {
                self.refuse_key(key, "over_ceiling");
                continue;
            }
            if view_gas_tgas < TAX_VIEW_GAS_MIN {
                self.refuse_key(key, "under_floor");
                continue;
            }
            listed += 1;
            self.put(key, Val::Taxed(Some(view_gas_tgas)));
        }
        // a compiled template the published list leaves out is removed (unless an item of the list
        // couldn't be read: then it is kept, M2)
        for (suffix, kind) in crate::venues::tax::TAXED_FACTORIES.iter() {
            let key = ItemKey::new(S_TAXED, tax_kind_code(*kind), suffix);
            if !self.keeps_absent() && !self.out.atoms.contains_key(&key) && !self.out.skip.contains(&key) {
                self.put(key, Val::Taxed(None));
            }
        }
    }

    #[inline(never)]
    fn limits(&mut self, body: &[u8]) {
        let Some(m) = raw_json::object_entries(body) else {
            return self.skip_section("invalid");
        };
        for (name, v) in m.iter() {
            let Some(i) = limit_index(name) else {
                // a misspelled name may be one of the 13: the omitted ones keep their values
                self.unreadable(format!("limits:{name}"), "unknown_limit");
                continue;
            };
            let key = ItemKey::new(S_LIMITS, i as u8, "");
            let Some(x) = raw_json::de_u128(v) else {
                self.refuse_key(key, "invalid");
                continue;
            };
            if let Err(why) = check_limit(i, x) {
                self.refuse_key(key, why);
                continue;
            }
            self.put(key, Val::Num(x));
        }
    }

    #[inline(never)]
    fn features(&mut self, body: &[u8]) {
        let Some(off_bits) = raw_json::Obj::open(body, Some(&["off"])).and_then(|o| o.req_vec_u32("off"))
        else {
            return self.skip_section("invalid");
        };
        for bit in 0..FEATURES.len() as u8 {
            // K2: bits this wasm doesn't know are ignored
            let off = off_bits.contains(&(bit as u32));
            self.put(ItemKey::new(S_FEATURES, bit, ""), Val::Flag(!off));
        }
    }

    #[inline(never)]
    fn fee(&mut self, body: &[u8]) {
        let parsed = raw_json::Obj::open(body, Some(&["fee_bps", "recipient", "fee_keys"])).and_then(|o| {
            Some((o.opt_u16("fee_bps")?, o.opt_account("recipient")?, o.opt_vec_str("fee_keys")?))
        });
        let Some((fee_bps, recipient, fee_keys)) = parsed else {
            return self.skip_section("invalid");
        };
        let bps = ItemKey::new(S_FEE, FEE_BPS, "");
        match fee_bps {
            // P3: never above the account's creation fee
            Some(b) if b > self.f.creation_fee => self.refuse_key(bps, "over_ceiling"),
            Some(b) => self.put(bps, Val::Num(b as u128)),
            None => {}
        }
        // F-01 as built (5e review M3): the platform config never names who is paid. Every fee goes
        // to STATE's recipient, the only DEX referrer a msg may name; a published `recipient` is
        // refused alone (never stored or pending), and the rest of the section applies. A recipient
        // contract can change behind the same account id without a config item (plan §2.8).
        if recipient.is_some() {
            self.refuse_key(ItemKey::new(S_FEE, FEE_RECIPIENT, ""), "unsupported");
        }
        for (n, k) in fee_keys.unwrap_or_default().iter().enumerate() {
            let Some(b) = ed25519(k) else {
                self.unreadable(format!("fee:key:#{n}"), "bad_key");
                continue;
            };
            let key = ItemKey::new(S_FEE, FEE_KEY, &ed25519_str(&b));
            if n >= MAX_FEE_KEYS {
                self.refuse_key(key, "too_many");
                continue;
            }
            self.put(key, Val::Flag(true));
        }
    }

    /// Listed keys `[{idx, key}]` in canonical form, with idx in `range`; refusals one by one.
    #[inline(never)]
    fn keys(
        &mut self,
        section: u8,
        field: u8,
        items: &[&[u8]],
        range: std::ops::Range<u8>,
        max: usize,
        ed: bool,
    ) {
        let mut seen: Vec<u8> = vec![];
        let mut n_ok = 0usize;
        for (n, v) in items.iter().enumerate() {
            let label = format!("{}:#{n}", PAGES[self.pg as usize]);
            // the key first (its identity), as venues read `id`: an item whose key reads but whose
            // shape doesn't is refused alone (Nit 2)
            let Some(o) = raw_json::Obj::open(v, None) else {
                self.unreadable(label, "invalid");
                continue;
            };
            let Some(raw) = o.req_str("key") else {
                self.unreadable(label, "invalid");
                continue;
            };
            let canon = if ed { cosign_key_canon(&raw) } else { any_key(&raw) };
            let Some(canon) = canon else {
                self.unreadable(label, "bad_key");
                continue;
            };
            let key = ItemKey::new(section, field, &canon);
            let idx = (!o.0.iter().any(|(k, _)| !["idx", "key"].contains(&k.as_ref())))
                .then_some(())
                .and_then(|()| o.req_u8("idx"));
            let Some(idx) = idx else {
                self.refuse_key(key, "invalid");
                continue;
            };
            if section == S_RELAYER && compiled_key_index(&COMPILED_RELAYER_KEYS, &canon).is_some() {
                self.refuse_key(key, "compiled");
                continue;
            }
            if section == S_COSIGN
                && compiled_key_index(&COMPILED_COSIGN_KEYS, &canon).is_some_and(|ci| ci != idx)
            {
                self.refuse_key(key, "bad_index");
                continue;
            }
            if !range.contains(&idx) {
                self.refuse_key(key, "bad_index");
                continue;
            }
            if seen.contains(&idx) || self.out.atoms.contains_key(&key) {
                self.refuse_key(key, "duplicate");
                continue;
            }
            if n_ok >= max {
                self.refuse_key(key, "too_many");
                continue;
            }
            seen.push(idx);
            n_ok += 1;
            self.put(key, Val::Key(Some(idx)));
        }
    }

    /// A relayer page (`relayer:k`): additions at the page's slots.
    #[inline(never)]
    fn relayer(&mut self, keys: &[&[u8]]) {
        let r = page_range(self.pg);
        self.keys(S_RELAYER, RELAYER_ADD, keys, r.start as u8..r.end as u8, r.len(), false);
    }

    #[inline(never)]
    fn cosign(&mut self, body: &[u8]) {
        let Some(m) = raw_json::object_entries(body) else {
            return self.skip_section("invalid");
        };
        // no `relayer` role in a readable section (a misspelled role): its keys and k keep their
        // applied values; removing them all is `"relayer": {"keys": [], "k": 1}` (Minor 2)
        if !m.iter().any(|(k, _)| k.as_ref() == ROLE_RELAYER) {
            self.out.keep_absent |= 1 << self.pg;
        }
        for (name, v) in m.iter() {
            match name.as_ref() {
                ROLE_RELAYER => {
                    let parsed = raw_json::Obj::open(v, Some(&["keys", "k", "on"])).and_then(|o| {
                        let keys_items = raw_json::array_items(o.raw("keys")?)?;
                        Some((keys_items, o.req_u8("k")?, o.bool_or("on", false)?))
                    });
                    let Some((keys_items, role_k, role_on)) = parsed else {
                        // its keys and k are unreadable: none of them is removed or lowered (M2)
                        self.unreadable("cosign:relayer".into(), "invalid");
                        continue;
                    };
                    let before = self.out.atoms.len();
                    self.keys(
                        S_COSIGN,
                        COSIGN_KEY,
                        &keys_items,
                        0..COSIGN_KEY_SLOTS as u8,
                        MAX_COSIGN_KEYS,
                        true,
                    );
                    let n = (self.out.atoms.len() - before) as u128;
                    // the published list is the role's full set: a compiled key left out is removed
                    // (unless a key item couldn't be read, M2)
                    for k in COMPILED_COSIGN_KEYS.iter() {
                        let key = ItemKey::new(S_COSIGN, COSIGN_KEY, k);
                        if !self.keeps_absent()
                            && !self.out.atoms.contains_key(&key)
                            && !self.out.skip.contains(&key)
                        {
                            self.put(key, Val::Key(None));
                        }
                    }
                    let kk = ItemKey::new(S_COSIGN, COSIGN_K, "");
                    let k = role_k as u128;
                    if k == 0 {
                        self.refuse_key(kk, "under_floor");
                    } else if k > COSIGN_K_MAX || k > n.max(1) {
                        self.refuse_key(kk, "over_ceiling");
                    } else {
                        self.put(kk, Val::Num(k));
                    }
                    // C70-26: the switch; turning it on needs at least k keys in the effective set
                    // (checked once the sync has settled the set, `machine::run`)
                    self.put(ItemKey::new(S_COSIGN, COSIGN_ON, ""), Val::Flag(role_on));
                }
                "max_age" => {
                    let key = ItemKey::new(S_COSIGN, COSIGN_MAX_AGE, "");
                    match raw_json::de_u64(v).map(|x| x as u128) {
                        Some(a) if a < COSIGN_MAX_AGE_MIN => self.refuse_key(key, "under_floor"),
                        Some(a) if a > COSIGN_MAX_AGE_MAX => self.refuse_key(key, "over_ceiling"),
                        Some(a) => self.put(key, Val::Num(a)),
                        None => self.refuse_key(key, "invalid"),
                    }
                }
                // K4: another role's keys are never read as the relayer role's
                other => self.refuse(format!("cosign:{other}"), "unknown_role"),
            }
        }
    }

    #[inline(never)]
    fn oneclick(&mut self, body: &[u8]) -> Owned<OneClickPub> {
        let ok =
            raw_json::Obj::open(body, Some(&["keys", "max_slippage_bps", "max_loss_bps"])).and_then(|o| {
                let raw_keys = raw_json::array_items(o.raw("keys")?)?;
                let max_slippage_bps = o.req_u16("max_slippage_bps")?;
                let max_loss_bps = o.req_u16("max_loss_bps")?;
                let keys: Vec<(u8, [u8; 32], bool)> = raw_keys
                    .into_iter()
                    .map(|b| {
                        let (idx, key) = parse_key_ref(b, true)?;
                        parse_oneclick_key(&key).map(|(bytes, pq)| (idx, bytes, pq))
                    })
                    .collect::<Option<Vec<_>>>()?;
                let dup = (1..keys.len()).any(|i| {
                    keys[..i]
                        .iter()
                        .any(|(x, b, pq)| *x == keys[i].0 || (*b == keys[i].1 && *pq == keys[i].2))
                });
                let bounds = (ONECLICK_SLIPPAGE_MIN..=ONECLICK_SLIPPAGE_MAX).contains(&max_slippage_bps)
                    && (ONECLICK_LOSS_MIN..=ONECLICK_LOSS_MAX).contains(&max_loss_bps);
                (!keys.is_empty() && keys.len() <= MAX_ONECLICK_KEYS && !dup && bounds)
                    .then_some(OneClickPub { keys, max_slippage_bps, max_loss_bps })
            });
        ok.map(Owned::Valid).unwrap_or_else(|| {
            self.refuse("oneclick".into(), "invalid");
            Owned::Invalid
        })
    }

    #[inline(never)]
    fn home(&mut self, body: &[u8]) -> Owned<Vec<String>> {
        let ok = raw_json::Obj::open(body, Some(&["chains"])).and_then(|o| o.req_vec_str("chains")).filter(
            |chains| {
                chains.len() <= MAX_HOME
                    && chains.iter().all(|c| home_ok(c))
                    && !(1..chains.len()).any(|i| chains[..i].contains(&chains[i]))
            },
        );
        ok.map(Owned::Valid).unwrap_or_else(|| {
            self.refuse("home".into(), "invalid");
            Owned::Invalid
        })
    }
}

// ---------------------------------------------------------------- restrictions

impl P<'_> {
    #[inline(never)]
    fn push(&mut self, at: u64, name: &str, item: RItem) {
        let ign = std::mem::take(&mut self.ign);
        if !ign.is_empty() {
            self.out.ignored.push((name.to_string(), ign));
        }
        self.out.restrict.push(Restrict { at, name: name.to_string(), item });
    }

    #[inline(never)]
    fn restriction(&mut self, n: usize, v: &[u8]) {
        let Some(m) = raw_json::object_entries(v) else {
            return self.refuse_r(ALL_SECTIONS, format!("restrict:#{n}"), "invalid", None);
        };
        let known: Vec<(&str, &[u8], u8)> =
            m.iter().filter_map(|(k, b)| section_code(k).map(|s| (k.as_ref(), *b, s))).collect();
        let mask = known.iter().fold(0u16, |a, (_, _, s)| a | 1 << s);
        let mask = if mask == 0 { ALL_SECTIONS } else { mask };
        let Some(at) = m.iter().find(|(k, _)| k.as_ref() == "at").and_then(|(_, b)| raw_json::de_u64_str(b))
        else {
            return self.refuse_r(mask, format!("restrict:#{n}"), "invalid", None);
        };
        // 5d nit b: a restriction's `restricted_at_seq` is never above the read that carries it
        // (WP8 refuses one; a TA reading one anyway fails closed at the read's seq, a value an
        // owner's read can reach, never past every read). Names keep the published `at`.
        let eff_at = at.min(self.out.seq);
        let (section, body, s) = match known.as_slice() {
            [(k, b, s)] => ((*k).to_string(), *b, *s),
            [] => {
                // K1: a future section's restriction is refused alone, keeping nothing
                let others: Vec<&str> =
                    m.iter().filter(|(k, _)| k.as_ref() != "at").map(|(k, _)| k.as_ref()).collect();
                return match others.as_slice() {
                    [] => self.refuse_r(ALL_SECTIONS, format!("restrict:#{n}@{at}"), "invalid", Some(eff_at)),
                    [one] => self.refuse(format!("restrict:{one}@{at}"), "unknown_section"),
                    _ => self.refuse(format!("restrict:#{n}@{at}"), "unknown_section"),
                };
            }
            _ => return self.refuse_r(mask, format!("restrict:#{n}@{at}"), "invalid", Some(eff_at)),
        };
        // the fields ignored: other top-level keys, then the body's and its key object's
        let mut ign: Vec<String> = m
            .iter()
            .filter(|(k, _)| k.as_ref() != "at" && k.as_ref() != section.as_str())
            .map(|(k, _)| k.to_string())
            .collect();
        ign.extend(unknown_keys(body, R_FIELDS[s as usize], &format!("{section}.")));
        if let Some(k) = raw_json::field(body, "key") {
            ign.extend(unknown_keys(k, &["idx", "key"], &format!("{section}.key.")));
        }
        self.ign = ign;
        let name = format!("restrict:{section}@{at}");
        // `push` records `ign` with the accepted item; a refused one leaves it for the next to replace
        let bad = |p: &mut Self, why: &'static str| p.refuse_r(1 << s, name.clone(), why, Some(eff_at));
        let Some(o) = raw_json::Obj::open(body, None) else {
            return bad(self, "invalid");
        };
        match section.as_str() {
            "venues" => {
                let parsed = (|| {
                    Some((
                        o.req_str("id")?,
                        o.opt_bool("enabled")?,
                        o.opt_bool("orderable")?,
                        o.opt_bool("chain_leg")?,
                        o.opt_bool("relayer")?,
                        o.opt_u32("max_gas_tgas")?,
                        o.opt_u32("leg2_min_gas_tgas")?,
                        o.opt_u128("storage_top_up_op")?,
                        o.opt_vec_str("programs_removed")?,
                    ))
                })();
                let Some((
                    id,
                    r_enabled,
                    r_orderable,
                    r_chain_leg,
                    r_relayer,
                    max_gas,
                    leg2_min,
                    topup_op,
                    programs_removed,
                )) = parsed
                else {
                    return bad(self, "invalid");
                };
                let name = format!("restrict:venues:{id}@{at}");
                let flags = [r_enabled, r_orderable, r_chain_leg, r_relayer];
                // a flag set true is not narrowing (R5): that field is refused, the rest applies
                if flags.contains(&Some(true)) {
                    self.refuse(name.clone(), "not_narrowing");
                }
                let progs = programs_removed.unwrap_or_default();
                if !progs.iter().all(|p| program_ok(p)) {
                    return self.refuse_r(1 << S_VENUES, name, "invalid", Some(eff_at));
                }
                let mut off = flags.map(|f| f == Some(false));
                // only fields this code doesn't know (none it knows besides `id`, a flag set either
                // way counting as named): fail closed, the venue off, as an overflow. A refused
                // widening form (a flag set true) names a known field: it changes nothing
                let named =
                    o.0.iter().any(|(k, _)| k != "id" && R_FIELDS[S_VENUES as usize].contains(&k.as_ref()));
                if !named && self.ign.iter().any(|f| f.starts_with("venues.")) {
                    off[super::records::VF_ENABLED] = true;
                }
                self.push(
                    eff_at,
                    &name,
                    RItem::Venue { id, off, max_gas, leg2_min, topup_op, programs_removed: progs },
                );
            }
            "taxed" => {
                let parsed = (|| {
                    Some((
                        o.req_str("suffix")?,
                        o.req::<TaxKind>("kind")?,
                        o.req_u8("view_gas_tgas")?,
                        o.bool_or("removed", false)?,
                    ))
                })();
                let Some((suffix, kind, view_gas_tgas, removed)) = parsed else {
                    return bad(self, "invalid");
                };
                if removed {
                    return bad(self, "not_narrowing");
                }
                if view_gas_tgas > TAX_VIEW_GAS_MAX {
                    return bad(self, "over_ceiling");
                }
                if view_gas_tgas < TAX_VIEW_GAS_MIN {
                    return bad(self, "under_floor");
                }
                if account(&suffix).is_none() || suffix.len() > 64 {
                    return bad(self, "bad_id");
                }
                let item = RItem::TaxedAdded { suffix, kind: tax_kind_code(kind), gas: view_gas_tgas };
                self.push(eff_at, &name, item);
            }
            "limits" => {
                let Some((lname, val)) = (|| Some((o.req_str("name")?, o.req_u128("value")?)))() else {
                    return bad(self, "invalid");
                };
                let Some(i) = limit_index(&lname) else { return bad(self, "unknown_limit") };
                if let Err(why) = check_limit(i, val) {
                    return bad(self, why);
                }
                self.push(eff_at, &name, RItem::Limit { i, v: val });
            }
            "features" => {
                let Some((bit, on)) = (|| Some((o.req_u32("bit")?, o.req_bool("on")?)))() else {
                    return bad(self, "invalid");
                };
                if on {
                    return bad(self, "not_narrowing");
                }
                // K2: an unknown bit is ignored
                if feature_known(bit) {
                    self.push(eff_at, &name, RItem::FeatureOff(bit as u8));
                }
            }
            "fee" => {
                let parsed = (|| {
                    Some((
                        o.opt_u16("fee_bps")?,
                        o.opt_str("key")?,
                        o.opt_bool("removed")?,
                        o.opt_account("recipient")?,
                    ))
                })();
                let Some((fee_bps, fkey, removed, recipient)) = parsed else {
                    return bad(self, "invalid");
                };
                match (fee_bps, fkey, removed, recipient) {
                    // UNR-D-42: fee cap restriction ceiling is MAX_FEE_BPS (100 bps), not self.f.creation_fee
                    (Some(b), None, None, None) if b > crate::policy::MAX_FEE_BPS => {
                        bad(self, "over_ceiling")
                    }
                    (Some(b), None, None, None) => self.push(eff_at, &name, RItem::FeeBps(b)),
                    (None, Some(k), Some(true), None) => match ed25519(&k) {
                        Some(b) => self.push(eff_at, &name, RItem::FeeKeyRemoved(b)),
                        None => bad(self, "bad_key"),
                    },
                    (None, Some(_), Some(false), None) | (None, None, None, Some(_)) => {
                        bad(self, "not_narrowing")
                    }
                    _ => bad(self, "invalid"),
                }
            }
            "relayer" => {
                let parsed = (|| {
                    Some((o.req_str("key")?, o.req_u8("idx")?, o.req_bool("refused")?, o.opt_u32("gen")?))
                })();
                let Some((rkey, idx, refused, gen)) = parsed else {
                    return bad(self, "invalid");
                };
                if !refused {
                    return bad(self, "not_narrowing");
                }
                if idx as usize >= KEY_SLOTS {
                    return bad(self, "bad_index");
                }
                match any_key(&rkey) {
                    Some(key) => {
                        self.push(eff_at, &name, RItem::RelayerRefused { key, idx, gen: gen.unwrap_or(0) })
                    }
                    None => bad(self, "bad_key"),
                }
            }
            "oneclick" => {
                let parsed = (|| {
                    Some((
                        opt_key_ref(&o)?,
                        o.opt_bool("removed")?,
                        o.opt_u16("max_slippage_bps")?,
                        o.opt_u16("max_loss_bps")?,
                    ))
                })();
                let Some((okey, removed, slippage, loss)) = parsed else {
                    return bad(self, "invalid");
                };
                match (okey, removed, slippage, loss) {
                    (Some((idx, k)), Some(true), None, None) => match parse_oneclick_key(&k) {
                        Some((b, pq)) => {
                            self.push(eff_at, &name, RItem::OneclickKeyRemoved { idx, key: b, pq })
                        }
                        None => bad(self, "bad_key"),
                    },
                    (Some(_), Some(false), None, None) => bad(self, "not_narrowing"),
                    (None, None, s, l) if s.is_some() || l.is_some() => {
                        if s.is_some_and(|s| s < ONECLICK_SLIPPAGE_MIN)
                            || l.is_some_and(|l| l < ONECLICK_LOSS_MIN)
                        {
                            return bad(self, "under_floor");
                        }
                        self.push(eff_at, &name, RItem::OneclickBounds { slippage: s, loss: l });
                    }
                    _ => bad(self, "invalid"),
                }
            }
            "home" => {
                let Some((chain, removed)) = (|| Some((o.req_str("chain")?, o.req_bool("removed")?)))()
                else {
                    return bad(self, "invalid");
                };
                if !removed {
                    return bad(self, "not_narrowing");
                }
                if !home_ok(&chain) {
                    return bad(self, "invalid");
                }
                self.push(eff_at, &name, RItem::HomeRemoved(chain));
            }
            "cosign" => {
                let parsed = (|| {
                    Some((
                        o.opt_str("role")?,
                        opt_key_ref(&o)?,
                        o.opt_bool("removed")?,
                        o.opt_u8("k")?,
                        o.opt_u32("max_age")?,
                    ))
                })();
                let Some((role, ckey, removed, ck, max_age)) = parsed else {
                    return bad(self, "invalid");
                };
                if role.as_deref().is_some_and(|r| r != ROLE_RELAYER) {
                    return bad(self, "unknown_role");
                }
                match (ckey, removed, ck, max_age) {
                    (Some((idx, k)), Some(true), None, None) => match cosign_key_canon(&k) {
                        Some(canon) => {
                            self.push(eff_at, &name, RItem::CosignKeyRemoved { idx, key: canon })
                        }
                        None => bad(self, "bad_key"),
                    },
                    (Some(_), Some(false), None, None) => bad(self, "not_narrowing"),
                    (None, None, Some(k), None) => {
                        if k == 0 {
                            return bad(self, "under_floor");
                        }
                        if k as u128 > COSIGN_K_MAX {
                            return bad(self, "over_ceiling");
                        }
                        self.push(eff_at, &name, RItem::CosignK(k));
                    }
                    (None, None, None, Some(a)) => {
                        if (a as u128) < COSIGN_MAX_AGE_MIN {
                            return bad(self, "under_floor");
                        }
                        if a as u128 > COSIGN_MAX_AGE_MAX {
                            return bad(self, "over_ceiling");
                        }
                        self.push(eff_at, &name, RItem::CosignMaxAge(a));
                    }
                    _ => bad(self, "invalid"),
                }
            }
            _ => bad(self, "unknown_section"),
        }
    }
}
