//! The 1.7.0 platform records (plan §3.3 table), each a versioned borsh value under its own raw
//! key: `pc` applied config, `pq` pending widening items, `pv` vetoes, `px` the restriction
//! overlay (fixed 1,280 B), `po` owner options and overrides, `oa` owner consents, `ps` the
//! highest factory `seq` seen. An absent key is its compiled default.
use super::model::*;
use near_sdk::near;
use std::collections::BTreeMap;

pub const K_PC: &[u8] = b"pc";
pub const K_PQ: &[u8] = b"pq";
pub const K_PV: &[u8] = b"pv";
pub const K_PX: &[u8] = b"px";
pub const K_PO: &[u8] = b"po";
pub const K_OA: &[u8] = b"oa";
pub const K_PS: &[u8] = b"ps";
pub const RECORD_V1: u8 = 1;
/// v1.7 (WP5b, docs/contracts/ta-170-wp5b-layout.md §3): the per-key config records. Every key is built by `rkey`.
pub const K_VROW: &[u8] = b"vr";
pub const K_VIDX: &[u8] = b"vi";
pub const K_VFLAG: &[u8] = b"vp";
pub const K_RPAGE: &[u8] = b"vk";
pub const K_SPAGE: &[u8] = b"vs";
/// v1.7 (WP5b W2, §4): the live Plach overlay indices of the current generation (`PlachBits`; absent = none).
pub const K_VPLACH: &[u8] = b"vl";
/// v1.7 (W2c, §12): the venue generation transition in flight (`Vt`; absent = none).
pub const K_VT: &[u8] = b"vt";
/// v1.7 (UNR-E-17): compact per-generation list of unmoved overlay IDs left behind after a
/// completed venue-generation bump (`vg` + gen_le), purged by paged `clear_for_close_page`.
pub const K_VGONE: &[u8] = b"vg";
/// The page index of the base patches (beside the 8 overlay page indices, 0..8).
pub const BASE_IDX: u8 = N_OVERLAY_PAGES as u8;

/// A per-key record's identity (WP5b, Q-D: a venue's records are keyed by its id, no hashing).
pub enum Rk<'a> {
    /// A venue's row: a base entry's patch, an overlay entry or a recovery row.
    Row(&'a str),
    /// The ids at an overlay page's indices (`0..8`) in a generation (W2c: one record per generation, so a transition's
    /// two spaces never share one), or of the base patches (`BASE_IDX`, the generation ignored).
    Index(u8, u32),
    /// The venue generation transition in flight (one fixed record).
    Vt,
    /// Unmoved overlay venue IDs from a completed generation (UNR-E-17; read only by close cleanup).
    Gone(u32),
    /// "An exact overlay row one label under this parent was applied" (never cleared).
    Flag(&'a str),
    /// A relayer page's applied additions (`0..N_RELAYER_PAGES`).
    Relayer(u8),
    /// An unpaged section's applied atoms (`PAGED_SECTIONS`).
    Section(u8),
    /// The live Plach overlay indices of the current generation (one fixed record).
    Plach,
}

/// The one function every WP5b key is built by.
pub fn rkey(k: Rk) -> Vec<u8> {
    let gen_idx;
    let gen_le;
    let (p, s): (&[u8], &[u8]) = match &k {
        Rk::Row(id) => (K_VROW, id.as_bytes()),
        Rk::Index(i, _) if *i == BASE_IDX => (K_VIDX, std::slice::from_ref(i)),
        Rk::Index(i, gen) => {
            gen_idx = [&[*i][..], &gen.to_le_bytes()].concat();
            (K_VIDX, &gen_idx)
        }
        Rk::Vt => (K_VT, &[]),
        Rk::Gone(gen) => {
            gen_le = gen.to_le_bytes();
            (K_VGONE, &gen_le)
        }
        Rk::Flag(id) => (K_VFLAG, id.as_bytes()),
        Rk::Relayer(i) => (K_RPAGE, std::slice::from_ref(i)),
        Rk::Section(i) => (K_SPAGE, std::slice::from_ref(i)),
        Rk::Plach => (K_VPLACH, &[]),
    };
    [p, s].concat()
}

/// Compact per-generation record of unmoved overlay IDs (`Rk::Gone`, UNR-E-17).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoneIds {
    pub v: u8,
    pub ids: Vec<String>,
}

/// The sections stored as one page record each: every section but venues, limits, features (in `pc`) and relayer.
pub const PAGED_SECTIONS: [u8; 5] = [S_TAXED, S_FEE, S_ONECLICK, S_HOME, S_COSIGN];

/// Plan §3.3 bounds. WP5b (Q-G, CTO 24 Nov 03:39Z): `pc` is fixed, so the account keeps no byte bound on it; what
/// bounds the live entries is the factory's `E_PC_SIZE` (32 KiB of published atoms) and the page bounds.
pub const MAX_PQ_BYTES: usize = 4 * 1_024;
pub const PX_BYTES: usize = 1_280;
pub const MAX_PO_BYTES: usize = 1_024;
/// The veto set is bounded by the registry (F15; ta-170-config-pages.md §3.5): 32 base patches + 224 overlay
/// venues, 16 taxed x 4 kinds, the 15 limits, the 7 feature bits, 2 fee settings + 4 keys, 223 relayer
/// additions, 16 co-signer keys + 2 co-signer settings: 589.
pub const MAX_VETOES: usize = 600;
pub const MAX_BOUND: usize = 16;

// ---------------------------------------------------------------- pc

/// `pc`: the applied platform config. The atoms that differ from the compiled defaults
/// (sparse), plus the fixed slots a destructive restriction edits in place: the fee, `oneclick`
/// and `home` (plan §3.3 step 3).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct Pc {
    pub v: u8,
    /// The factory `seq` of the read that last changed this record.
    pub seq: u64,
    pub fee_bps: u16,
    pub oneclick: OneClickSlot,
    pub home: HomeSlot,
    /// Overlay indices whose entry was removed: never reused (V3, bit positions never move) within the
    /// generation `venue_gen` (a new generation clears them, C70-44).
    pub venue_tombstones: [u8; 28],
    /// The platform relayer key slots (0..255) whose addition this account ever applied in the generation
    /// `relayer_gen`: the "was listed" memory (plan §3.5 `relayer`), fixed size (review m5). Within a generation a
    /// slot means one key: the factory's index is append-only there; a new generation re-marks it (C70-44).
    pub relayer_was: [u8; KEY_BITS_BYTES],
    /// C70-44 (ta-170-config-pages.md §3.3): the generation of the overlay venue index and of the relayer slots
    /// this record's index-keyed state is in.
    pub venue_gen: u32,
    pub relayer_gen: u32,
    /// C70-77 (§2.1): per compiled page (`PAGES`), the factory `seq` of the read that last applied it (0 = never).
    /// Page `p` lags the factory iff `read[p]` < the factory's `changed` for it. Fixed, written in place.
    pub read: [u64; N_PAGES],
    pub atoms: Vec<(ItemKey, Val)>,
}

impl Pc {
    pub fn compiled(creation_fee: u16) -> Self {
        Pc {
            v: RECORD_V1,
            seq: 0,
            fee_bps: creation_fee,
            oneclick: OneClickSlot::compiled(),
            home: HomeSlot::compiled(),
            venue_tombstones: [0; 28],
            relayer_was: [0; KEY_BITS_BYTES],
            venue_gen: 0,
            relayer_gen: 0,
            read: [0; N_PAGES],
            atoms: vec![],
        }
    }

    pub fn venue_tombstoned(&self, idx: u8) -> bool {
        (idx as usize) < OVERLAY_SLOTS && self.venue_tombstones[idx as usize / 8] & (1 << (idx % 8)) != 0
    }

    pub fn tombstone_venue(&mut self, idx: u8) {
        if (idx as usize) < OVERLAY_SLOTS {
            self.venue_tombstones[idx as usize / 8] |= 1 << (idx % 8);
        }
    }

    pub fn relayer_was(&self, slot: u8) -> bool {
        (slot as usize) < KEY_SLOTS && self.relayer_was[slot as usize / 8] & (1 << (slot % 8)) != 0
    }

    pub fn mark_relayer_was(&mut self, slot: u8) {
        if (slot as usize) < KEY_SLOTS {
            self.relayer_was[slot as usize / 8] |= 1 << (slot % 8);
        }
    }

    /// `pc` as stored (WP5b, docs/contracts/ta-170-wp5b-layout.md §3): the fixed part and the limit and feature atoms
    /// (at most one per limit and per feature bit), so every config reader reads one bounded record that never grows
    /// with the table. Every other section's atoms are in their own records (`Records::encoded`). Compiled, it is the
    /// 644 B the factory's allocation pays for (`PC_FIXED_BYTES`).
    pub fn fixed(&self) -> Pc {
        let mut p = self.clone();
        p.atoms.retain(|(k, _)| matches!(k.section, S_LIMITS | S_FEATURES));
        p
    }

    /// The applied atoms, the fee slot included when it differs from the creation fee.
    pub fn flatten(&self, creation_fee: u16) -> BTreeMap<ItemKey, Val> {
        let mut m: BTreeMap<ItemKey, Val> = self.atoms.iter().cloned().collect();
        if self.fee_bps != creation_fee {
            m.insert(ItemKey::new(S_FEE, FEE_BPS, ""), Val::Num(self.fee_bps as u128));
        }
        m
    }

    /// Stores `atoms` back, dropping the ones equal to their default (plan §3.5: only patches and
    /// additions are stored).
    pub fn set_atoms(&mut self, atoms: &BTreeMap<ItemKey, Val>, f: &Facts) {
        let fee_key = ItemKey::new(S_FEE, FEE_BPS, "");
        self.fee_bps = match atoms.get(&fee_key) {
            Some(Val::Num(v)) => (*v).min(f.creation_fee as u128) as u16,
            _ => f.creation_fee,
        };
        self.atoms = atoms
            .iter()
            .filter(|(k, v)| **k != fee_key && **v != default_val(k, f))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
    }
}

/// A venue row (`Rk::Row`). W2c: `gen` is the venue generation an overlay entry's `idx` is of (0 for any other row; a
/// recovery row carries its own). An entry of an older generation reads as that generation's row in flight
/// (`Val::Old`) while the transition from it hasn't moved it, else as its recovery row (`live_val`): no row is rewritten
/// by a generation bump.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct VRow {
    pub v: u8,
    pub gen: u32,
    pub val: Val,
}

/// The row a stored `VRow` is at venue generation `gen` with the transition `vt` (read only for an entry of an older
/// generation): an entry of `gen` as stored; one of the generation in flight that the transition hasn't moved, live in
/// that older space (`Val::Old`); one of any other older generation, or of the one in flight once completed, its
/// recovery row (C70-44: not listed again, so recovery-only).
pub fn live_val(r: VRow, gen: u32, vt: impl FnOnce() -> Option<Vt>) -> Val {
    match r.val {
        Val::Venue(Some(s)) if r.gen != gen && s.idx.is_some() => {
            let i = s.idx.unwrap_or_default();
            match vt() {
                Some(t) if t.from == r.gen && !t.moved(i) => Val::Old(s),
                _ => GoneVenue::of(&s, r.gen).map_or(Val::Venue(None), |g| Val::Gone(Box::new(g))),
            }
        }
        v => v,
    }
}

/// The table slots of the generation in flight (W2c): an entry at index `i` there is `px` / `po` slot `OLD_SLOT0 + i`
/// (`Po::venue`, `Px` patches and bounds; its four flags are `Vt::off`).
pub const OLD_SLOT0: usize = VENUE_SLOTS;

/// `Rk::Vt` (W2c, §12; CTO rulings 24 Nov 20:27Z, 21:14Z): the venue generation transition in flight, from generation
/// `from` to `pc.venue_gen`, one fixed record. `landed`: the overlay pages of `pc.venue_gen` this account has read (bit
/// per page); every one landed completes it (the record goes and an unmoved row of `from` reads as its recovery row).
/// `moved`: the indices of `from` whose entry a landed page moved. `off`: the four restriction flags of each index of
/// `from` (as `Px::venue_off` for the current one); `plach`: its live Plach entries (as `PlachBits`).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vt {
    pub v: u8,
    pub from: u32,
    pub landed: u8,
    pub moved: [u8; OVERLAY_BITS_BYTES],
    pub off: [u8; OVERLAY_SLOTS / 2],
    pub plach: [u8; OVERLAY_BITS_BYTES],
}

impl Vt {
    pub fn moved(&self, i: u8) -> bool {
        (i as usize) < OVERLAY_SLOTS && self.moved[i as usize / 8] & (1 << (i % 8)) != 0
    }
    pub fn venue_off(&self, i: usize, flag: usize) -> bool {
        let b = i * 4 + flag;
        i < OVERLAY_SLOTS && self.off[b / 8] & (1 << (b % 8)) != 0
    }
    pub fn set_venue_off(&mut self, i: usize, flag: usize) {
        let b = i * 4 + flag;
        if i < OVERLAY_SLOTS {
            self.off[b / 8] |= 1 << (b % 8);
        }
    }
    pub fn plach(&self, i: usize) -> bool {
        i < OVERLAY_SLOTS && self.plach[i / 8] & (1 << (i % 8)) != 0
    }
    pub fn done(&self) -> bool {
        self.landed == u8::MAX
    }
    /// The table index of `from`'s entry at index `i` (`older_index`: past every slot, ordered by generation).
    pub fn index(&self, i: u8) -> usize {
        super::effective::older_index(&GoneVenue {
            idx: i,
            gen: self.from,
            family: crate::msg::DexKind::RheaDcl,
            quote: None,
            token_rule: None,
        })
    }
    /// The index of `from` a table index is, when it is one.
    pub fn idx_of(&self, index: usize) -> Option<u8> {
        index.checked_sub(self.index(0)).filter(|i| *i < OVERLAY_SLOTS).map(|i| i as u8)
    }
}

/// A page index (`Rk::Index`): the ids at its indices in generation `gen` (one of another generation is stale), each
/// with its row as `update_order(["*"])` reads it (WP5b W2b, CTO 24 Nov 16:33Z), written from the same atom as the
/// row (`Records::encoded`), so the index is the answer without a row read.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PIdx {
    pub v: u8,
    pub gen: u32,
    pub rows: Vec<(String, Snap)>,
}

/// What `["*"]`'s rule reads of a venue row (`Dispatch::snapshot`): the row's kind, family, own index, its four flags
/// and whether it carries a `token_rule` (`overlay_plannable`). The dynamic gates (`px` restrictions, `po` overrides,
/// the Plach record) are not here: the dispatch composes them live, so a switch-off and its lift change the answer
/// without an index write.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Snap {
    /// `Val::Venue(None)` (a base entry's patch that switches it off whole), or any row that isn't a venue spec.
    Off,
    /// `Val::Venue(Some)`: bits `SNAP_*`.
    Venue { family: crate::msg::DexKind, idx: Option<u8>, bits: u8 },
    /// `Val::Gone` of the index's generation (an older one's is in no index).
    Gone { family: crate::msg::DexKind, idx: u8, rule: bool },
}

const SNAP_ENABLED: u8 = 1;
const SNAP_ORDERABLE: u8 = 2;
const SNAP_CHAIN_LEG: u8 = 4;
const SNAP_RELAYER: u8 = 8;
const SNAP_RULE: u8 = 16;

impl Snap {
    pub fn of(v: &Val) -> Snap {
        match v {
            Val::Venue(Some(s)) => {
                let bit = |on: bool, b: u8| if on { b } else { 0 };
                let bits = bit(s.enabled, SNAP_ENABLED)
                    | bit(s.orderable, SNAP_ORDERABLE)
                    | bit(s.chain_leg, SNAP_CHAIN_LEG)
                    | bit(s.relayer, SNAP_RELAYER)
                    | bit(s.token_rule.is_some(), SNAP_RULE);
                Snap::Venue { family: s.family, idx: s.idx, bits }
            }
            Val::Gone(g) => Snap::Gone { family: g.family, idx: g.idx, rule: g.token_rule.is_some() },
            _ => Snap::Off,
        }
    }

    /// `val` for an index of the generation in flight `from` (W2c): an entry there is live in that space.
    pub fn old_val(&self, from: u32) -> Val {
        match self.val(from) {
            Val::Venue(Some(s)) if s.idx.is_some() => Val::Old(s),
            v => v,
        }
    }

    /// The row the rule reads, rebuilt (generation `gen`, the index's): its quote, programs, gas and top-up are the
    /// family's defaults and a `token_rule` is an empty one, which no step of the rule reads.
    pub fn val(&self, gen: u32) -> Val {
        let rule = |on: bool| on.then(|| TokenRule { under: vec![], exact: vec![] });
        match self {
            Snap::Off => Val::Venue(None),
            Snap::Venue { family, idx, bits } => {
                let mut s = VenueSpec::default_for(*family, *idx);
                s.enabled = bits & SNAP_ENABLED != 0;
                s.orderable = bits & SNAP_ORDERABLE != 0;
                s.chain_leg = bits & SNAP_CHAIN_LEG != 0;
                s.relayer = bits & SNAP_RELAYER != 0;
                s.token_rule = rule(bits & SNAP_RULE != 0);
                Val::Venue(Some(Box::new(s)))
            }
            Snap::Gone { family, idx, rule: r } => Val::Gone(Box::new(GoneVenue {
                idx: *idx,
                gen,
                family: *family,
                quote: None,
                token_rule: rule(*r),
            })),
        }
    }
}

/// `Rk::Plach`: bit `i` = the current generation's overlay entry at index `i` is a live Plach row (`Val::Venue(Some)`
/// of family Plach, switched off or not; never a recovery row). What a program removal that overflows switches off
/// on the pages a sync doesn't read (§4); the base Plach venues come from the base table in memory.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlachBits {
    pub v: u8,
    pub bits: [u8; OVERLAY_BITS_BYTES],
}

pub const OVERLAY_BITS_BYTES: usize = OVERLAY_SLOTS / 8;

/// The live Plach overlay indices after a change of `atoms`: the stored bits of every overlay page whose index wasn't
/// loaded (`idx_read`; its rows are not in `atoms` and nothing changed them), and on every loaded page the rows as
/// `atoms` holds them now. One rule for the machine's step (6) and the record `encoded` writes.
pub fn plach_bits<'a>(
    stored: &[u8; OVERLAY_BITS_BYTES],
    idx_read: u16,
    atoms: impl Iterator<Item = (&'a ItemKey, &'a Val)>,
) -> [u8; OVERLAY_BITS_BYTES] {
    let loaded = |i: u8| idx_read & (1 << (overlay_page(i) - PG_OVERLAY)) != 0;
    let mut bits = *stored;
    for i in (0..OVERLAY_SLOTS as u8).filter(|i| loaded(*i)) {
        bits[i as usize / 8] &= !(1 << (i % 8));
    }
    for (_, v) in atoms.filter(|(k, _)| k.section == S_VENUES) {
        if let Val::Venue(Some(s)) = v {
            if let (Some(i), crate::msg::DexKind::Plach) = (s.idx, s.family) {
                if (i as usize) < OVERLAY_SLOTS && loaded(i) {
                    bits[i as usize / 8] |= 1 << (i % 8);
                }
            }
        }
    }
    bits
}

/// A page of atoms (`Rk::Relayer`, `Rk::Section`), as in `pc.atoms`.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct Atoms {
    pub v: u8,
    pub atoms: Vec<(ItemKey, Val)>,
}

/// The parent whose flag an overlay row sets: an entry with its index, or a recovery row, of exact family, that
/// `dispatch::overlay_plannable` plans, one label under a parent (a label row there claims the same venue).
pub fn flag_parent(k: &ItemKey, v: &Val) -> Option<String> {
    let spec = match v {
        Val::Venue(Some(s)) | Val::Old(s) if s.idx.is_some() => (**s).clone(),
        Val::Gone(g) => g.spec(),
        _ => return None,
    };
    let p = super::dispatch::label_parent(&k.key)?;
    (!super::dispatch::label_family(spec.family) && super::dispatch::overlay_plannable(&k.key, &spec))
        .then(|| p.to_string())
}

/// The page index a venue atom is listed in: a base patch in `BASE_IDX`; an overlay entry, or a recovery row of the
/// current generation, in its overlay page; an older generation's recovery row in none (it is read by its id), and an
/// entry of the generation in flight in that generation's own index, which nothing rewrites (W2c).
fn index_of(v: &Val, gen: u32) -> Option<u8> {
    let idx = match v {
        Val::Venue(Some(s)) => s.idx,
        Val::Gone(g) if g.gen == gen => Some(g.idx),
        Val::Gone(_) | Val::Old(_) => return None,
        _ => None,
    };
    Some(idx.map_or(BASE_IDX, |i| overlay_page(i) - PG_OVERLAY))
}

/// The relayer page an atom of the relayer section is stored in: its slot's (a key with no slot in page 0).
pub fn relayer_page_of(v: &Val) -> u8 {
    match v {
        Val::Key(Some(slot)) => relayer_page(*slot) - PG_RELAYER,
        _ => 0,
    }
}

// ---------------------------------------------------------------- pq, pv

/// A pending widening item: its identity, the hash of the content seen, and when it applies.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub key: ItemKey,
    pub hash: [u8; 32],
    pub eta: u64,
}

#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pq {
    pub v: u8,
    pub items: Vec<Pending>,
}

/// `pv`: vetoed item identities (section + key + field), kept until the owner lifts them.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pv {
    pub v: u8,
    pub items: Vec<ItemKey>,
}

impl Default for Pq {
    fn default() -> Self {
        Pq { v: RECORD_V1, items: vec![] }
    }
}

impl Default for Pv {
    fn default() -> Self {
        Pv { v: RECORD_V1, items: vec![] }
    }
}

impl Default for Oa {
    fn default() -> Self {
        Oa { v: RECORD_V1, items: vec![] }
    }
}

impl Pv {
    pub fn vetoed(&self, k: &ItemKey) -> bool {
        self.items.contains(k)
    }
}

// ---------------------------------------------------------------- px

pub const N_PATCHES: usize = 16;
pub const N_PROGRAMS_OFF: usize = 8;
pub const N_TAXED_ADDED: usize = 4;
pub const N_FEE_KEYS_OFF: usize = 4;
pub const NO_LIMIT: u128 = u128::MAX;
pub const NO_PATCH: u16 = u16::MAX;
/// The venue flags in `px`, per venue index.
pub const VF_ENABLED: usize = 0;
pub const VF_ORDERABLE: usize = 1;
pub const VF_CHAIN_LEG: usize = 2;
pub const VF_RELAYER: usize = 3;
/// Venue patch fields: numbers lowered (min) or a floor raised (max).
pub const VP_MAX_GAS: u8 = 0;
pub const VP_LEG2_MIN: u8 = 1;
pub const VP_TOPUP_OP: u8 = 2;
// 3 was `VP_TOPUP_DAY` (the top-up window; WP6 removed it, P7): never written by this code.

#[near(serializers = [borsh])]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VPatch {
    pub venue: u16,
    pub field: u8,
    /// TGas, or 10 µN units for the storage top-ups.
    pub value: u32,
}

pub const EMPTY_PATCH: VPatch = VPatch { venue: NO_PATCH, field: 0, value: 0 };

#[near(serializers = [borsh])]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaxedSlot {
    pub len: u8,
    pub suffix: [u8; 64],
    pub kind: u8,
    pub gas: u8,
}

pub const EMPTY_TAXED: TaxedSlot = TaxedSlot { len: 0, suffix: [0; 64], kind: 0, gas: 0 };

impl TaxedSlot {
    pub fn suffix(&self) -> String {
        String::from_utf8_lossy(&self.suffix[..(self.len as usize).min(64)]).into_owned()
    }
}

/// `px`: the restriction overlay (plan §3.3, revisions 6-7). Platform-derived state only, rebuilt
/// from the published active restriction set at every sync and composed per kind: flags AND (a set
/// bit = off), numbers min, floors and tax-view gas max, lists union. Fixed size, stored at full
/// size, so writing any restriction set never grows storage. `platform_paid` is what the factory
/// attached for the allocation (returned to it on close, CA14).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Px {
    pub v: u8,
    pub platform_paid: u128,
    /// 256 venue indices x 4 flags (`VF_*`): bit `index * 4 + flag` set = off.
    pub venue_off: [u8; 128],
    pub features_off: u32,
    /// The 255 platform relayer key slots: set = refused (C70-44: 4 B more than 224 slots, from `reserved`).
    pub keys_refused: [u8; KEY_BITS_BYTES],
    /// The 15 limits lowered (`NO_LIMIT` = not restricted). v1.7 (C70-40): the 2 appended rows' 32 B come from
    /// `reserved`, so `px` stays 1,280 B.
    pub limits: [u128; N_LIMITS],
    pub patches: [VPatch; N_PATCHES],
    /// sha256 of each Plach program removed (on every Plach venue).
    pub n_programs: u8,
    pub programs_off: [[u8; 32]; N_PROGRAMS_OFF],
    pub n_taxed: u8,
    pub taxed: [TaxedSlot; N_TAXED_ADDED],
    pub n_fee_keys: u8,
    pub fee_keys_off: [[u8; 32]; N_FEE_KEYS_OFF],
    /// The relayer role's co-signer key slots removed (64), k raised, max_age lowered.
    pub cosign_keys_off: u64,
    pub cosign_k_min: u8,
    pub cosign_max_age: u32,
    /// Per override kind (`BOUND_VENUE`, `BOUND_FEATURE`, `BOUND_RELAYER`): the lowest
    /// `restricted_at_seq` of a restriction this account keeps in force without reading it (an
    /// unreadable body keeps its section's overlay): this sync's readable kept `at`s and
    /// `kept_unread_at`, cleared when nothing is kept; 0 = none. An owner allow of that kind binds below it
    /// (`kept_at - 1`), so a later readable restriction there supersedes it (5c re-check Nit 2).
    /// 24 B taken from the reserve; `px` stays 1,280 B.
    pub kept_at: [u64; 3],
    /// Per override kind, the highest `restricted_at_seq` of the restrictions in force on this
    /// account (readable ones and kept ones), rebuilt at every sync, 0 = none. An owner allow of a
    /// restricted target whose `seq` (the read the owner's screen showed) is below it is refused at
    /// the door: the account holds a restriction of that kind the owner never saw (5c third pass
    /// Minor). One per kind, not per target: a newer restriction of another target of the kind
    /// refuses it too (accepted over-refusal, fails closed). 24 B more from the reserve.
    pub restricted_max_at: [u64; 3],
    /// Per override kind, the seq of the sync that first kept a restriction of that kind whose
    /// `at` it couldn't read (the read's seq is the only bound on that `at`), held while one stays
    /// kept, 0 = none. `kept_at` is the lower of it and this sync's readable kept `at`s, so a
    /// readable kept item that is lifted never pins `kept_at` (5d nit a). 24 B from the reserve.
    pub kept_unread_at: [u64; 3],
    /// Bytes of platform storage added by later syncs (`sync_platform_config`) minus bytes freed by
    /// later syncs (floored at 0), returned alongside `platform_paid` on close (`C70-50` Q3).
    /// Taken from `reserved` at the fixed 1,280-B `Px` size (3 B left).
    pub sync_paid_bytes: u32,
    /// 3 B left for later fields at the same size (43 before C70-40's two limits took 32, 11 before C70-44's
    /// relayer slots took 4, 7 before C70-50's `sync_paid_bytes` took 4).
    pub reserved: [u8; 3],
}

impl Px {
    pub fn empty(platform_paid: u128) -> Self {
        Px {
            v: RECORD_V1,
            platform_paid,
            venue_off: [0; 128],
            features_off: 0,
            keys_refused: [0; KEY_BITS_BYTES],
            limits: [NO_LIMIT; N_LIMITS],
            patches: [EMPTY_PATCH; N_PATCHES],
            n_programs: 0,
            programs_off: [[0; 32]; N_PROGRAMS_OFF],
            n_taxed: 0,
            taxed: [EMPTY_TAXED; N_TAXED_ADDED],
            n_fee_keys: 0,
            fee_keys_off: [[0; 32]; N_FEE_KEYS_OFF],
            cosign_keys_off: 0,
            cosign_k_min: 0,
            cosign_max_age: u32::MAX,
            kept_at: [0; 3],
            restricted_max_at: [0; 3],
            kept_unread_at: [0; 3],
            sync_paid_bytes: 0,
            reserved: [0; 3],
        }
    }

    pub fn venue_off(&self, index: usize, flag: usize) -> bool {
        let b = index * 4 + flag;
        index < VENUE_SLOTS && self.venue_off[b / 8] & (1 << (b % 8)) != 0
    }

    pub fn set_venue_off(&mut self, index: usize, flag: usize) {
        let b = index * 4 + flag;
        if index < VENUE_SLOTS {
            self.venue_off[b / 8] |= 1 << (b % 8);
        }
    }

    pub fn key_refused(&self, slot: usize) -> bool {
        slot < KEY_SLOTS && self.keys_refused[slot / 8] & (1 << (slot % 8)) != 0
    }

    pub fn refuse_key(&mut self, slot: usize) {
        if slot < KEY_SLOTS {
            self.keys_refused[slot / 8] |= 1 << (slot % 8);
        }
    }

    pub fn feature_off(&self, bit: u8) -> bool {
        bit < 32 && self.features_off & (1 << bit) != 0
    }

    /// Composes a venue number: min for caps, max for `leg2_min` (a floor). false = no slot left.
    pub fn patch(&mut self, venue: u16, field: u8, value: u32) -> bool {
        let max = field == VP_LEG2_MIN;
        if let Some(p) = self.patches.iter_mut().find(|p| p.venue == venue && p.field == field) {
            p.value = if max { p.value.max(value) } else { p.value.min(value) };
            return true;
        }
        match self.patches.iter_mut().find(|p| p.venue == NO_PATCH) {
            Some(slot) => {
                *slot = VPatch { venue, field, value };
                true
            }
            None => false,
        }
    }

    pub fn patched(&self, venue: u16, field: u8) -> Option<u32> {
        self.patches.iter().find(|p| p.venue == venue && p.field == field).map(|p| p.value)
    }

    /// false = no slot left.
    pub fn remove_program(&mut self, h: [u8; 32]) -> bool {
        let n = (self.n_programs as usize).min(N_PROGRAMS_OFF);
        if self.programs_off[..n].contains(&h) {
            return true;
        }
        if n >= N_PROGRAMS_OFF {
            return false;
        }
        self.programs_off[n] = h;
        self.n_programs += 1;
        true
    }

    pub fn program_off(&self, p: &str) -> bool {
        let h = near_sdk::env::sha256_array(p.as_bytes());
        self.programs_off[..(self.n_programs as usize).min(N_PROGRAMS_OFF)].contains(&h)
    }

    /// A taxed template added; the same template twice keeps the max view gas. false = no slot.
    pub fn add_taxed(&mut self, suffix: &str, kind: u8, gas: u8) -> bool {
        let n = (self.n_taxed as usize).min(N_TAXED_ADDED);
        if let Some(t) = self.taxed[..n].iter_mut().find(|t| t.suffix() == suffix && t.kind == kind) {
            t.gas = t.gas.max(gas);
            return true;
        }
        if n >= N_TAXED_ADDED || suffix.len() > 64 {
            return false;
        }
        let mut t = EMPTY_TAXED;
        t.len = suffix.len() as u8;
        t.suffix[..suffix.len()].copy_from_slice(suffix.as_bytes());
        t.kind = kind;
        t.gas = gas;
        self.taxed[n] = t;
        self.n_taxed += 1;
        true
    }

    pub fn taxed_list(&self) -> Vec<(String, u8, u8)> {
        self.taxed[..(self.n_taxed as usize).min(N_TAXED_ADDED)]
            .iter()
            .map(|t| (t.suffix(), t.kind, t.gas))
            .collect()
    }

    /// false = no slot left.
    pub fn remove_fee_key(&mut self, k: [u8; 32]) -> bool {
        let n = (self.n_fee_keys as usize).min(N_FEE_KEYS_OFF);
        if self.fee_keys_off[..n].contains(&k) {
            return true;
        }
        if n >= N_FEE_KEYS_OFF {
            return false;
        }
        self.fee_keys_off[n] = k;
        self.n_fee_keys += 1;
        true
    }

    pub fn fee_key_off(&self, k: &[u8; 32]) -> bool {
        self.fee_keys_off[..(self.n_fee_keys as usize).min(N_FEE_KEYS_OFF)].contains(k)
    }
}

// ---------------------------------------------------------------- po, oa

/// A 2-bit override state (plan §3.3 `po`; checklist C9).
pub const OVR_PLATFORM: u8 = 0;
pub const OVR_OWNER_ON: u8 = 1;
pub const OVR_OWNER_OFF: u8 = 2;
/// A device switch-off: the device may set its own override back to `Platform` (C7).
pub const OVR_DEVICE_OFF: u8 = 3;
pub const BOUND_VENUE: u8 = 0;
pub const BOUND_FEATURE: u8 = 1;
pub const BOUND_RELAYER: u8 = 2;

/// The restriction `restricted_at_seq` an owner's allow-override answered (M11): a later
/// restriction of the same target with a higher one supersedes it; a lift clears it.
#[near(serializers = [borsh])]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bound {
    pub kind: u8,
    pub index: u16,
    pub seq: u64,
}

/// `po`: owner options (follow), the owner and device overrides as 2-bit fields over
/// the fixed venue and feature indices and the platform key slots, and the fee records.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Po {
    pub v: u8,
    pub follow: bool,
    pub venue_ovr: [u8; 64],
    /// W2c: the overrides of the generation in flight, by its index (`Po::venue`'s slots `OLD_SLOT0..`): all
    /// `Platform` when no transition is in flight.
    pub venue_ovr_old: [u8; OVERLAY_SLOTS / 4],
    pub feature_ovr: u64,
    pub relayer_ovr: [u8; KEY_OVR_BYTES],
    pub bound: Vec<Bound>,
    pub fee: FeeRecords,
}

impl Default for Po {
    /// Follow absent = on (U1, Q3).
    fn default() -> Self {
        Po {
            v: RECORD_V1,
            follow: true,
            venue_ovr: [0; 64],
            venue_ovr_old: [0; OVERLAY_SLOTS / 4],
            feature_ovr: 0,
            relayer_ovr: [0; KEY_OVR_BYTES],
            bound: vec![],
            fee: FeeRecords::default(),
        }
    }
}

fn get2(bits: &[u8], i: usize) -> u8 {
    bits.get(i / 4).map(|b| (b >> ((i % 4) * 2)) & 3).unwrap_or(OVR_PLATFORM)
}

fn set2(bits: &mut [u8], i: usize, v: u8) {
    if let Some(b) = bits.get_mut(i / 4) {
        let s = (i % 4) * 2;
        *b = (*b & !(3 << s)) | ((v & 3) << s);
    }
}

impl Po {
    /// A venue slot's override: a table index (`< VENUE_SLOTS`), or `OLD_SLOT0 + i` for the generation in flight's
    /// index `i` (W2c).
    pub fn venue(&self, index: usize) -> u8 {
        match index.checked_sub(OLD_SLOT0) {
            Some(i) => get2(&self.venue_ovr_old, i),
            None => get2(&self.venue_ovr, index),
        }
    }
    pub fn set_venue(&mut self, index: usize, v: u8) {
        match index.checked_sub(OLD_SLOT0) {
            Some(i) => set2(&mut self.venue_ovr_old, i, v),
            None => set2(&mut self.venue_ovr, index, v),
        }
    }
    pub fn feature(&self, bit: u8) -> u8 {
        if bit < 32 {
            ((self.feature_ovr >> (bit as u64 * 2)) & 3) as u8
        } else {
            OVR_PLATFORM
        }
    }
    pub fn set_feature(&mut self, bit: u8, v: u8) {
        if bit < 32 {
            let s = bit as u64 * 2;
            self.feature_ovr = (self.feature_ovr & !(3 << s)) | (((v & 3) as u64) << s);
        }
    }
    pub fn relayer(&self, slot: usize) -> u8 {
        get2(&self.relayer_ovr, slot)
    }
    pub fn set_relayer(&mut self, slot: usize, v: u8) {
        set2(&mut self.relayer_ovr, slot, v)
    }
    pub fn get(&self, kind: u8, index: u16) -> u8 {
        match kind {
            BOUND_VENUE => self.venue(index as usize),
            BOUND_FEATURE => self.feature(index as u8),
            _ => self.relayer(index as usize),
        }
    }
    pub fn set(&mut self, kind: u8, index: u16, v: u8) {
        match kind {
            BOUND_VENUE => self.set_venue(index as usize, v),
            BOUND_FEATURE => self.set_feature(index as u8, v),
            _ => self.set_relayer(index as usize, v),
        }
        if v != OVR_OWNER_ON {
            self.bound.retain(|b| !(b.kind == kind && b.index == index));
        }
    }
}

/// An owner consent `accept: {section, hash}` (plan §3.3 `oa`), keyed by page (C70-77, Q9: `section` names a
/// page and `hash` is the sha256 of that page's text).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consent {
    /// The page code (`PAGES`).
    pub section: u8,
    pub hash: [u8; 32],
    /// An explicit `owner_accept_config` (a carried one never replaces it).
    pub explicit: bool,
    /// The 2026-10-03 signers: the accept also clears the owner's own `1c`, keeping the stricter
    /// bounds of the two (m3).
    pub clear_oneclick: bool,
}

#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Oa {
    pub v: u8,
    pub items: Vec<Consent>,
}

impl Oa {
    /// One entry per page: an explicit accept replaces that page's entry; a carried one
    /// replaces a carried one but never an explicit one (seventh pass n3, eighth pass m3). A
    /// carried one is taken only for the consent-carried sections' pages (m7). At most one entry per
    /// compiled page: 20 x 35 B + 5 B = 705 B.
    pub fn store(&mut self, c: Consent) -> bool {
        if c.section as usize >= N_PAGES || (!c.explicit && !consent_carried(page_section(c.section))) {
            return false;
        }
        match self.items.iter_mut().find(|e| e.section == c.section) {
            Some(e) if e.explicit && !c.explicit => false,
            Some(e) => {
                *e = c;
                true
            }
            None => {
                self.items.push(c);
                true
            }
        }
    }
}

// ---------------------------------------------------------------- all records

/// Raw records: each key with its bytes as stored (None = absent).
pub type RawRecords = Vec<(Vec<u8>, Option<Vec<u8>>)>;

/// Every platform record of an account, as read (None / default = absent), plus the owner's own
/// 1Click config (`1c`), which a 1Click restriction or a `clear_oneclick` consent edits.
#[derive(Clone, Debug, PartialEq)]
pub struct Records {
    pub pc: Option<Pc>,
    pub pq: Pq,
    pub pv: Pv,
    pub px: Option<Px>,
    pub po: Option<Po>,
    pub oa: Oa,
    pub ps: Option<u64>,
    pub own_1c: Option<crate::intents::OneClickConfig>,
    /// The bytes of a `1c` this code can't decode (a v1.4.0 layout, RA5-2): left as they are,
    /// except that a `clear_oneclick` consent removes them (Nit 4d).
    pub own_1c_unreadable: Option<Vec<u8>>,
    /// WP5b: the ids whose venue row was read (present or absent). None = no venue row was read (`try_load_light`):
    /// `pc.atoms` then holds no venue atom, and `save` refuses to write one.
    pub venues_read: Option<std::collections::BTreeSet<String>>,
    /// WP5b W2 (§4): the page indices read with every row they list (bit `i` = overlay page index `i`, `BASE_IDX` the
    /// base patches). Only these are rewritten (`encoded`): an index not loaded is never rewritten or removed.
    pub idx_read: u16,
    /// W2c: the venue generation the overlay indices in `idx_read` are of (`load_for_sync`: the read's); None when
    /// every row they list at any generation this record set is written at is loaded (`try_load_with` loads every
    /// row). A sync starting a transition loads the new generation's, so the record set as loaded (still at the old
    /// one) holds none of its own: `encoded` lists those overlay indices, and clears their Plach bits, only there.
    pub idx_gen: Option<u32>,
    /// The overlay pages whose index lists a row of the current generation (bit per page), read when the sync's read
    /// carries a new venue generation (the machine's `venue_state`); None = not read.
    pub idx_live: Option<u8>,
    /// `Rk::Plach` as stored (absent = none).
    pub plach: [u8; OVERLAY_BITS_BYTES],
    /// The parent flags (`Rk::Flag`) read, by parent id: present or not.
    pub flags: BTreeMap<String, bool>,
    /// W2c: the venue generation transition in flight (`Rk::Vt`), read by every loader that reads a row.
    pub vt: Option<Vt>,
    /// W2c: the generation in flight's page indices, each id with its row as the index carries it, the moved ones
    /// left out; read only by the sync that lands its last page (it names the rows that turn into recovery rows) and
    /// by the table's enumerations (`try_load_with`).
    pub old_lists: Option<Vec<(String, Snap)>>,
    /// W2c: those page indices' keys and bytes as stored, read with `old_lists`: the sync that completes the
    /// transition removes them, and the growth it pays counts their bytes freed.
    pub old_idx: RawRecords,
    /// W2c: the generation whose transition this record set completed (its page indices are removed, `encoded`).
    pub vt_done: Option<u32>,
}

fn enc<T: near_sdk::borsh::BorshSerialize>(v: &T) -> Vec<u8> {
    near_sdk::borsh::to_vec(v).unwrap_or_default()
}

/// A venue atom's row as stored (W2c): an entry of the generation in flight (`Val::Old`) as the entry of `from` it was
/// written as, a recovery row at its own generation, an entry at the current one.
pub(crate) fn vrow(v: &Val, gen: u32, from: Option<u32>) -> VRow {
    match v {
        Val::Old(s) => VRow { v: RECORD_V1, gen: from.unwrap_or(gen), val: Val::Venue(Some(s.clone())) },
        Val::Gone(g) => VRow { v: RECORD_V1, gen: g.gen, val: v.clone() },
        Val::Venue(Some(s)) if s.idx.is_some() => VRow { v: RECORD_V1, gen, val: v.clone() },
        _ => VRow { v: RECORD_V1, gen: 0, val: v.clone() },
    }
}

impl Records {
    /// Each raw key this record set knows, with its value bytes (None = absent: an empty pq/pv/oa or page is not
    /// stored). `pc` first and `pq` second (`apply_config`'s size check). Venue rows and page indices are listed only
    /// when the venue rows were read (`venues_read`); parent flags are add-only (`flags_missing`).
    pub fn encoded(&self) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
        let atoms: &[(ItemKey, Val)] = self.pc.as_ref().map_or(&[], |p| &p.atoms);
        let page = |pick: &dyn Fn(&ItemKey, &Val) -> bool| -> Option<Vec<u8>> {
            let a: Vec<(ItemKey, Val)> = atoms.iter().filter(|(k, v)| pick(k, v)).cloned().collect();
            (!a.is_empty()).then(|| enc(&Atoms { v: RECORD_V1, atoms: a }))
        };
        let mut out: Vec<(Vec<u8>, Option<Vec<u8>>)> = vec![
            (K_PC.to_vec(), self.pc.as_ref().map(|p| enc(&p.fixed()))),
            (K_PQ.to_vec(), (!self.pq.items.is_empty()).then(|| enc(&self.pq))),
            (K_PV.to_vec(), (!self.pv.items.is_empty()).then(|| enc(&self.pv))),
            (K_PX.to_vec(), self.px.as_ref().map(enc)),
            (K_PO.to_vec(), self.po.as_ref().map(enc)),
            (K_OA.to_vec(), (!self.oa.items.is_empty()).then(|| enc(&self.oa))),
            (K_PS.to_vec(), self.ps.map(|s| s.to_le_bytes().to_vec())),
            (
                crate::intents::K_ONECLICK.to_vec(),
                self.own_1c.as_ref().map(enc).or_else(|| self.own_1c_unreadable.clone()),
            ),
        ];
        for s in PAGED_SECTIONS {
            out.push((rkey(Rk::Section(s)), page(&|k, _| k.section == s)));
        }
        for p in 0..N_RELAYER_PAGES as u8 {
            out.push((rkey(Rk::Relayer(p)), page(&|k, v| k.section == S_RELAYER && relayer_page_of(v) == p)));
        }
        let Some(read) = &self.venues_read else {
            return out;
        };
        let gen = self.pc.as_ref().map_or(0, |p| p.venue_gen);
        let from = self.vt.as_ref().map(|t| t.from);
        let idx_read = match self.idx_gen {
            Some(g) if g != gen => self.idx_read & (1 << BASE_IDX),
            _ => self.idx_read,
        };
        let mut ids: std::collections::BTreeSet<&str> = read.iter().map(String::as_str).collect();
        let mut index: [Vec<(String, Snap)>; N_OVERLAY_PAGES + 1] = Default::default();
        // each id's first venue atom, by id (one lookup per row, never a scan of the atoms per row)
        let mut by_id: BTreeMap<&str, &Val> = BTreeMap::new();
        for (k, v) in atoms.iter().filter(|(k, _)| k.section == S_VENUES) {
            ids.insert(&k.key);
            by_id.entry(&k.key).or_insert(v);
            if let Some(i) = index_of(v, gen) {
                index[i as usize].push((k.key.clone(), Snap::of(v)));
            }
        }
        // W2c: the sync completing a transition visits no row: an entry of the finished generation it loaded reads as
        // its recovery row as stored (`live_val`), so it is left as stored, as every one it didn't load is
        let done = if self.vt.is_none() { self.vt_done } else { None };
        for id in ids {
            let v = by_id.get(id);
            if matches!(v, Some(Val::Gone(g)) if Some(g.gen) == done) {
                continue;
            }
            out.push((rkey(Rk::Row(id)), v.map(|val| enc(&vrow(val, gen, from)))));
        }
        // the finished generation's page indices as read (removed below by the sync completing it)
        out.extend(self.old_idx.iter().cloned());
        // WP5b W2: only a loaded index is rewritten (its rows are all in `atoms`); one not loaded stays as stored
        for (i, rows) in index.into_iter().enumerate().filter(|(i, _)| idx_read & (1 << i) != 0) {
            out.push((
                rkey(Rk::Index(i as u8, gen)),
                (!rows.is_empty()).then(|| enc(&PIdx { v: RECORD_V1, gen, rows })),
            ));
        }
        // W2c: the transition record; the sync that completes it removes the finished generation's 8 page indices
        // (no row: an unmoved entry of it reads as its recovery row from now on, `live_val`) and records only the
        // unmoved overlay IDs in compact `vg<f>` (UNR-E-17, strictly smaller than the deleted `vi<0..8><f>`).
        out.push((rkey(Rk::Vt), self.vt.as_ref().map(enc)));
        if let (None, Some(f)) = (&self.vt, self.vt_done) {
            if let Some(old_lists) = &self.old_lists {
                let mut gone_ids: Vec<String> = Vec::new();
                for (id, _) in old_lists {
                    let moved = atoms.iter().any(|(k, v)| {
                        k.section == S_VENUES && k.key == *id && index_of(v, gen).is_some()
                    });
                    if !moved && !gone_ids.contains(id) {
                        gone_ids.push(id.clone());
                    }
                }
                if !gone_ids.is_empty() {
                    out.push((rkey(Rk::Gone(f)), Some(enc(&GoneIds { v: RECORD_V1, ids: gone_ids }))));
                }
            }
            for i in 0..N_OVERLAY_PAGES as u8 {
                out.push((rkey(Rk::Index(i, f)), None));
            }
        }
        let bits = plach_bits(&self.plach, idx_read, atoms.iter().map(|(k, v)| (k, v)));
        out.push((
            rkey(Rk::Plach),
            (bits != [0; OVERLAY_BITS_BYTES]).then(|| enc(&PlachBits { v: RECORD_V1, bits })),
        ));
        out
    }

    /// The overlay page index (0..8) or `BASE_IDX` a venue row is listed in (None: an older generation's recovery row,
    /// read by its id only).
    pub fn index_of(&self, v: &Val) -> Option<u8> {
        index_of(v, self.pc.as_ref().map_or(0, |p| p.venue_gen))
    }

    /// The parent flags a write of `self` over `old` adds: one per new or changed overlay row that sets one
    /// (`flag_parent`) whose flag isn't stored yet. Flags are never cleared.
    pub fn flags_missing(&self, old: &Records) -> Vec<Vec<u8>> {
        let (Some(pc), Some(_)) = (self.pc.as_ref(), self.venues_read.as_ref()) else {
            return vec![];
        };
        let was: &[(ItemKey, Val)] = old.pc.as_ref().map_or(&[], |p| &p.atoms);
        let was: BTreeMap<&ItemKey, &Val> =
            was.iter().filter(|(k, _)| k.section == S_VENUES).map(|(k, v)| (k, v)).collect();
        let mut parents: std::collections::BTreeSet<String> = Default::default();
        for (k, v) in pc.atoms.iter().filter(|(k, _)| k.section == S_VENUES) {
            if was.get(k) == Some(&v) {
                continue;
            }
            parents.extend(flag_parent(k, v));
        }
        // one look per parent (WP5b W2: 28 rows under one parent are one read, whatever the flag holds)
        let out: Vec<Vec<u8>> = parents
            .iter()
            .map(|p| rkey(Rk::Flag(p)))
            .filter(|key| !near_sdk::env::storage_has_key(key))
            .collect();
        out
    }

    /// `encoded` as a map.
    pub fn keyed(&self) -> Keyed {
        self.encoded().into_iter().collect()
    }
}

/// A record set's encoding by key (`Records::keyed`).
pub type Keyed = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

/// NEAR's storage use of one record: key + value + 40 bytes (`storage_num_extra_bytes_record`).
pub fn record_bytes(key: &[u8], v: &Option<Vec<u8>>) -> i64 {
    v.as_ref().map(|v| (key.len() + v.len() + 40) as i64).unwrap_or(0)
}

/// The storage growth in bytes from `old` to `new` (negative = freed), over every key `new` knows (a key `old` didn't
/// read counts as absent there: never less than the real growth), plus the parent flags the write adds.
pub fn growth(old: &Records, new: &Records) -> i64 {
    growth_of(&old.keyed(), &new.encoded_over(old))
}

/// `growth` from `old`'s keyed encoding to a write's encoding (`encoded_over`).
pub fn growth_of(o: &Keyed, w: &Encoded) -> i64 {
    let g: i64 =
        w.keys.iter().map(|(k, n)| record_bytes(k, n) - o.get(k).map_or(0, |v| record_bytes(k, v))).sum();
    g + w.flags.iter().map(|k| (k.len() + 1 + 40) as i64).sum::<i64>()
}

/// A write of a record set over another, encoded once: each key with its bytes (`encoded`) and the parent flags it
/// adds (`flags_missing`). W2c: a sync's size check, deposit, cost and write all read the one encoding of the
/// candidate it saves (re-encoding both record sets at each of them was most of a gen-bump sync's gas).
pub struct Encoded {
    pub keys: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    pub flags: Vec<Vec<u8>>,
}

impl Records {
    /// `self`'s write over `old`, encoded (`Encoded`).
    pub fn encoded_over(&self, old: &Records) -> Encoded {
        Encoded { keys: self.encoded(), flags: self.flags_missing(old) }
    }
}
