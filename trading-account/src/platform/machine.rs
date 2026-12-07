//! The sync's state machine (plan §3.3 steps 1-7, checklist rules 2-6, 10-11), as one pure function
//! from the records read and a fresh factory read to the records to write and the one report the
//! sync logs. No env access except hashing, so every rule is unit tested natively.
//!
//! Order inside one sync: (0) a family read at a new index generation rebases its index-keyed state by
//! identity (C70-44), or its pages stay unread; (1) consents are matched by page hash; (2) the restriction set is
//! classified by form, never against the applied values (narrowing forms are kept, R5, review
//! M1); (3) every follow-section atom goes through same / narrowing / widening / split /
//! refused, pending items are kept, re-armed, applied at eta or dropped; (4) destructive restrictions edit `pc`'s fixed slots
//! (fee, 1Click keys with tombstones and bounds, home chains) and the owner's own `1c`; (5)
//! owner-accept sections narrow at once and widen only by a matching consent, minus restricted
//! and tombstoned items; (6) `px` is rebuilt from the active set (overflow fails closed); (7)
//! owner overrides answered by a lifted restriction are cleared, by a newer one superseded.
use super::effective::Effective;
use super::model::*;
use super::parse::*;
use super::records::*;
use std::collections::{BTreeMap, BTreeSet};

/// What a sync may write, from what its deposit covers (plan §3.3 storage rules, C1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Everything.
    Full,
    /// Narrowing items only: no new pending item and no widening applied (`reason` for them).
    NarrowOnly(&'static str),
    /// Restrictions only, in the fixed allocation: nothing else in `pc` changes.
    RestrictOnly(&'static str),
}

impl Mode {
    pub fn narrow_ok(&self) -> bool {
        !matches!(self, Mode::RestrictOnly(_))
    }
    pub fn name(&self) -> &'static str {
        match self {
            Mode::Full => "full",
            Mode::NarrowOnly(_) => "narrow_only",
            Mode::RestrictOnly(_) => "restrict_only",
        }
    }
    fn reason(&self) -> &'static str {
        match self {
            Mode::Full => "",
            Mode::NarrowOnly(r) | Mode::RestrictOnly(r) => r,
        }
    }
}

/// The one `config_synced` event's content (plan §5.9).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub seq: u64,
    pub mode: &'static str,
    pub applied: Vec<String>,
    pub pending: Vec<(String, u64)>,
    pub dropped: Vec<String>,
    pub refused: Vec<(String, &'static str)>,
    pub consents_applied: Vec<&'static str>,
    pub consents_dropped: Vec<&'static str>,
    pub superseded: Vec<String>,
    pub cleared: Vec<String>,
    /// 5d (requirement B): base venues whose effective flags this sync switched off, or back on,
    /// as `<id>:<flag>+<flag>` (set by the sync after the run, from the dispatch table).
    pub venues_off: Vec<String>,
    pub venues_on: Vec<String>,
    /// WP5b W2 (CTO rulings 24 Nov 15:42Z, 19:00Z): the venues on overlay pages the sync didn't load whose gate moved,
    /// by table index with no row read for them, as `<index>:<flag>=<gate>+<flag>=<gate>`: each flag whose gate moved,
    /// with its new gate (0 switched off, 1 the row's own flag decides, 2 the owner's allow-override forces it on;
    /// `gates`). A gate is not the venue's flag: only 0 says off, and 1 says nothing of the row, so the event never
    /// calls a venue off that its row keeps on.
    pub venues_gate_idx: Vec<String>,
    /// 5d review M1: `(key, slot)` of each relayer key this sync resolved a slot for (a published
    /// addition it read, a refusal it mapped), for `roles::learn` (not in the event).
    pub relayer_slots: Vec<(String, u8)>,
    /// 5d2 review 2 (m1): the relayer role keys still without an `rl` entry after this sync's
    /// seed (set by the sync after the run): not 0 = one paid sync writes them.
    pub rl_missing: u32,
    /// C70-44: the relayer generation this sync rebased to, as `(key, slot)` of every addition it lists, for
    /// `roles::rebase` (`rl` in place; not in the event).
    pub rl_rebase: Option<Vec<(String, u8)>>,
    /// The pages a full sync applied (bit per page; 0 for a short one, whose pages keep their `read` seq).
    pub read: u32,
}

pub struct Ctx<'a> {
    pub now: u64,
    pub facts: Facts<'a>,
    /// `rl`, the slots this account recorded for the relayer keys it installed (5d review M1):
    /// the account's own slot for a key wins over a published one.
    pub rl: super::roles::Rl,
    /// The relayer role set's keys, in the form config items name them (review 2 m3: a refusal
    /// this account can't bind to a key it holds says so).
    pub relayer_keys: Vec<String>,
    /// UNR-D-04: true when custom (non-default) intents verifier is configured and any intents route
    /// is currently live (Funded/Pulled and unexpired), blocking config clears of `1c`.
    pub custom_intents_busy: bool,
}

pub fn hash_val(v: &Val) -> [u8; 32] {
    near_sdk::env::sha256_array(near_sdk::borsh::to_vec(v).unwrap_or_default())
}

/// A classified, accepted restriction effect.
#[derive(Clone, Debug, PartialEq)]
enum Eff {
    VenueOff { index: usize, flag: usize },
    VenuePatch { index: usize, field: u8, value: u32 },
    ProgramOff { index: usize, hash: [u8; 32] },
    TaxedAdded { suffix: String, kind: u8, gas: u8 },
    Limit { i: usize, v: u128 },
    FeatureOff(u8),
    FeeKeyOff([u8; 32]),
    KeyRefused(usize),
    CosignKeyOff(u8),
    CosignK(u8),
    CosignMaxAge(u32),
    // destructive: edit `pc`'s fixed slots (and `1c`), never the overlay
    FeeBps(u16),
    OneclickKeyRemoved { idx: u8, key: [u8; 32], pq: bool },
    OneclickBounds { slippage: Option<u16>, loss: Option<u16> },
    HomeRemoved(String),
}

impl Eff {
    fn destructive(&self) -> bool {
        matches!(
            self,
            Eff::FeeBps(_)
                | Eff::OneclickKeyRemoved { .. }
                | Eff::OneclickBounds { .. }
                | Eff::HomeRemoved(_)
        )
    }
}

struct Run<'a> {
    cx: &'a Ctx<'a>,
    p: &'a Published,
    /// The records as the sync loaded them (WP5b W2): the venue rows, indices and flags read, nothing else.
    old: &'a Records,
    atoms: BTreeMap<ItemKey, Val>,
    rep: Report,
    /// Sections whose applied overlay is kept this sync (a restriction there was refused for its
    /// body, so the set can't be trusted complete): `Published::restrict_keep` + classify's.
    keep: u16,
    /// Per section, the lowest `at` kept (`Published::restrict_keep_at` + classify's).
    keep_at: [u64; N_SECTIONS],
    /// Per section, the highest `at` kept (`Published::restrict_keep_max_at` + classify's).
    keep_max_at: [u64; N_SECTIONS],
    /// `pc.relayer_was` as this sync found it: the relayer slots an addition applied here once.
    was: [u8; KEY_BITS_BYTES],
    /// The pages this sync applies (C70-77): the read's, minus a family a generation rule leaves unread.
    read: u32,
    /// The read's atoms on those pages (an unread page publishes nothing, decision 4).
    pub_atoms: BTreeMap<ItemKey, Val>,
    /// `rl` as this sync reads it: the stored one, rebased when the relayer generation moves (§3.3).
    rl: super::roles::Rl,
    /// The account's index generations after step (0).
    venue_gen: u32,
    relayer_gen: u32,
    /// W2c: the venue generation transition after step (0) (None: none in flight).
    vt: Option<Vt>,
    /// W2c: `Rk::Plach` as this sync composes it (a transition's start moves it into `vt`).
    plach: [u8; OVERLAY_BITS_BYTES],
    /// W2c: the transition this sync completed turned an entry no page moved into its recovery row.
    venues_dropped: bool,
}

impl Run<'_> {
    fn f(&self) -> &Facts<'_> {
        &self.cx.facts
    }
    fn applied(&self, k: &ItemKey) -> Val {
        self.get(k).cloned().unwrap_or_else(|| default_val(k, self.f()))
    }

    /// An atom as this sync holds it. WP5b W2: a venue row is in `atoms` only when the sync loaded it, so a venue row
    /// read here for an id outside the loaded set would read as absent: in tests that is a panic (the tripwire).
    fn get(&self, k: &ItemKey) -> Option<&Val> {
        #[cfg(test)]
        if k.section == S_VENUES {
            let base = self.f().base_index(&k.key).is_some() && self.old.idx_read & (1 << BASE_IDX) != 0;
            let read = self.old.venues_read.as_ref().is_some_and(|r| r.contains(&k.key));
            assert!(base || read, "WP5b tripwire: venue row {} read outside the loaded set", k.key);
        }
        self.atoms.get(k)
    }

    /// "An exact overlay row one label under `parent` was applied" (`Rk::Flag`, never cleared), as the sync read it.
    /// A flag this sync didn't read is a panic in tests and reads as set otherwise (an `overlap` refusal, never an
    /// overlap let through).
    fn flag(&self, parent: &str) -> bool {
        let f = self.old.flags.get(parent).copied();
        #[cfg(test)]
        assert!(f.is_some(), "WP5b tripwire: parent flag {parent} read outside the loaded set");
        f.unwrap_or(true)
    }
    fn refuse(&mut self, name: &str, why: &'static str) {
        self.rep.refused.push((name.to_string(), why));
    }

    /// The venue a restriction names: its index and the spec it is compared with (the applied
    /// one, else the published one: a restriction may name a venue still pending).
    fn venue_ref(&self, id: &str) -> Option<(usize, VenueSpec)> {
        let k = ItemKey::new(S_VENUES, 0, id);
        let spec_of = |v: Option<&Val>| match v {
            Some(Val::Venue(Some(s))) => Some((**s).clone()),
            _ => None,
        };
        if let Some(i) = self.f().base_index(id) {
            let s = spec_of(Some(&self.applied(&k)))?;
            return Some((i, s));
        }
        // W2c: an entry of the generation in flight, at its table index there
        if let (Some(Val::Old(s)), Some(t)) = (self.get(&k), self.vt.as_ref()) {
            return Some((t.index(s.idx?), (**s).clone()));
        }
        let s = spec_of(self.get(&k)).or_else(|| spec_of(self.pub_atoms.get(&k)))?;
        Some((BASE_SLOTS + s.idx? as usize, s))
    }

    /// The index this account knows for a watcher key: explicitly applied slot, permanent compiled
    /// slot (immutable even if removed via `Val::Key(None)` so restrictions never target a spoofed
    /// index), or published slot.
    fn cosign_index(&self, key: &str) -> Option<u8> {
        self.cosign_index_with(key, &COMPILED_COSIGN_KEYS)
    }

    fn cosign_index_with(&self, key: &str, compiled: &[&str]) -> Option<u8> {
        let k = ItemKey::new(S_COSIGN, COSIGN_KEY, key);
        if let Some(Val::Key(Some(i))) = self.atoms.get(&k) {
            return Some(*i);
        }
        if let Some(i) = compiled_key_index(compiled, key) {
            return Some(i);
        }
        match self.pub_atoms.get(&k) {
            Some(Val::Key(Some(i))) => Some(*i),
            _ => None,
        }
    }

    /// The slot this account knows for a relayer key: compiled, the one `rl` recorded at its
    /// install or learned since (as `Dispatch::key_slot` reads it first), listed now or published.
    fn relayer_slot(&self, key: &str) -> Option<usize> {
        if let Some(i) = compiled_key_index(&COMPILED_RELAYER_KEYS, key) {
            return Some(i as usize);
        }
        if let Some(i) = self.rl.slot_of(super::roles::ROLE_RELAYER_ID, key) {
            return Some(i as usize);
        }
        let k = ItemKey::new(S_RELAYER, RELAYER_ADD, key);
        match (self.atoms.get(&k), self.pub_atoms.get(&k)) {
            (Some(Val::Key(Some(i))), _) => Some(*i as usize),
            // a published index another key holds here is never this key's (5d2 nit 1)
            (_, Some(Val::Key(Some(i)))) if !self.relayer_taken(key, *i) => Some(*i as usize),
            _ => None,
        }
    }

    /// 5d2 nit 1: relayer slot `i` belongs to a key other than `key` on this account now: a
    /// compiled key, an applied addition, or the slot `rl` recorded for another installed key.
    fn relayer_taken(&self, key: &str, i: u8) -> bool {
        COMPILED_RELAYER_KEYS.get(i as usize).is_some_and(|c| *c != key)
            || self
                .atoms
                .iter()
                .any(|(k2, v)| k2.section == S_RELAYER && k2.key != key && *v == Val::Key(Some(i)))
            || self.rl.holder(super::roles::ROLE_RELAYER_ID, i).is_some_and(|h| h != key)
    }

    /// 5d2 nit 1, the reuse rule for a published relayer addition at `i`: taken by another key now,
    /// or held once (`relayer_was`: an addition applied here) by a key this account can't show to
    /// be `key` (neither its applied atom nor its `rl` entry names `i`). So for a key removed and
    /// listed again at its own index: an account that holds the key accepts it there; an account
    /// that applied the index once and doesn't hold the key refuses the re-listing for good (its
    /// memory is a bit per slot and can't tell keys apart). WP8 never lists a removed relayer key
    /// again (a returning shard gets a new key at a new index), and never moves a key to another
    /// slot.
    fn relayer_reused(&self, key: &str, i: u8) -> bool {
        let own = self.atoms.get(&ItemKey::new(S_RELAYER, RELAYER_ADD, key)) == Some(&Val::Key(Some(i)))
            || self.rl.slot_of(super::roles::ROLE_RELAYER_ID, key) == Some(i);
        let was = (i as usize) < KEY_SLOTS && self.was[i as usize / 8] & (1 << (i % 8)) != 0;
        self.relayer_taken(key, i) || (was && !own)
    }

    /// 5e review M2: overlay entry `s` (id `k.key`, not a base id) overlaps an older row: a base
    /// row, another applied entry (a recovery row included), or another published entry with a
    /// lower index (two newcomers at once: the one published first stays). Only rows the table can
    /// hold count, on both sides (`overlay_plannable`, the table's own rule; fix-only re-check N2):
    /// an entry that is never dispatchable never blocks one, and is never blocked.
    /// WP5b W2 (§3 lookup rule, CTO 04:54Z): the applied rows an entry can overlap are its one-label parent's row
    /// (an exact entry; read by id) and, for a label entry, every exact row one label under it, which its parent flag
    /// answers (set at each such row's write, never cleared, so an older generation's recovery row there counts).
    /// The rows this sync loaded are checked as well: the flag and the parent's row cover them.
    fn overlaps_older(&self, k: &ItemKey, s: &VenueSpec) -> bool {
        use super::dispatch::{ids_overlap, label_family, label_parent, overlay_plannable};
        if !overlay_plannable(&k.key, s) {
            return false;
        }
        if label_family(s.family) && self.flag(&k.key) {
            return true;
        }
        if let Some(parent) = label_parent(&k.key).filter(|_| !label_family(s.family)) {
            // read by id (the loader loads it); the walk below checks it
            let _ = self.get(&ItemKey::new(S_VENUES, 0, parent));
        }
        let me = (k.key.as_str(), s.family);
        let other =
            |k2: &ItemKey| k2.section == S_VENUES && k2 != k && self.f().base_index(&k2.key).is_none();
        let base = self.f().base.iter().take(BASE_SLOTS).map(|d| (d.id.as_str(), d.kind));
        let applied = self.atoms.iter().filter(|(k2, _)| other(k2)).filter_map(|(k2, v)| match v {
            Val::Venue(Some(x)) | Val::Old(x) if overlay_plannable(&k2.key, x) => {
                Some((k2.key.as_str(), x.family))
            }
            Val::Gone(g) if overlay_plannable(&k2.key, &g.spec()) => Some((k2.key.as_str(), g.family)),
            _ => None,
        });
        let older = self.pub_atoms.iter().filter(|(k2, _)| other(k2)).filter_map(|(k2, v)| match v {
            Val::Venue(Some(x)) if x.idx < s.idx && overlay_plannable(&k2.key, x) => {
                Some((k2.key.as_str(), x.family))
            }
            _ => None,
        });
        base.chain(applied).chain(older).any(|b| ids_overlap(me, b))
    }

    /// The pages value `v` of atom `k` sits on (C70-77): a base venue on `venues`, an overlay venue by its index,
    /// a relayer addition by its slot, any other atom on its section's page. Some(0): on no page of this
    /// generation (an older generation's recovery row, a compiled key). None: no index known.
    fn val_pages(&self, k: &ItemKey, v: Option<&Val>) -> Option<u32> {
        match k.section {
            S_VENUES if self.f().base_index(&k.key).is_none() => match v? {
                Val::Venue(Some(s)) => s.idx.map(|i| 1 << overlay_page(i)),
                Val::Gone(g) if g.gen == self.venue_gen => Some(1 << overlay_page(g.idx)),
                // an older generation's recovery row, or an entry of the one in flight (W2c): on no page of this one
                Val::Gone(_) | Val::Old(_) => Some(0),
                _ => None,
            },
            S_RELAYER => match v? {
                Val::Key(Some(i)) if *i as usize >= COMPILED_KEY_SLOTS => Some(1 << relayer_page(*i)),
                Val::Key(Some(_)) => Some(0),
                _ => None,
            },
            s => Some(1 << section_page(s)),
        }
    }

    /// Every page atom `k` sits on, applied or in the read; a paged atom with no index known (a pending item
    /// alone) counts on every page of its family.
    fn pages_of(&self, k: &ItemKey) -> u32 {
        match (self.val_pages(k, self.get(k)), self.val_pages(k, self.p.atoms.get(k))) {
            (None, None) if k.section == S_RELAYER => RELAYER_PAGES,
            (None, None) => OVERLAY_PAGES,
            (a, b) => a.unwrap_or(0) | b.unwrap_or(0),
        }
    }

    /// Decision 4: an atom on a page this sync doesn't read keeps its applied value and its pending item.
    fn unread(&self, k: &ItemKey) -> bool {
        self.pages_of(k) & !self.read != 0
    }

    /// The atom changes nothing this sync: refused by name, on an unread page, or left out of a page with an
    /// item whose identity couldn't be read (M2: it may be that item).
    fn skipped(&self, k: &ItemKey) -> bool {
        self.p.skip.contains(k)
            || self.unread(k)
            || (self.p.keep_absent & self.pages_of(k) != 0 && !self.pub_atoms.contains_key(k))
    }

    /// The page whose consent a widening of `k` reads (Q9): the published value's page.
    fn consent_page(&self, k: &ItemKey) -> usize {
        let m =
            self.val_pages(k, self.pub_atoms.get(k)).filter(|m| *m != 0).unwrap_or_else(|| self.pages_of(k));
        if m.count_ones() == 1 {
            m.trailing_zeros() as usize
        } else {
            N_PAGES
        }
    }

    /// Plan §3.6 / R5: the TA keeps only the items whose form is narrowing (a flag off, a cap, a
    /// floor, a template added, a key removed or refused). The value is never judged against the
    /// applied one (review M1): a cap above the applied value, or a floor below it, is kept, and
    /// composition (min for caps, max for floors) makes it harmless until a later widening of the
    /// applied value would cross it. Only widening forms are refused (`not_narrowing`, in parse).
    fn classify(&mut self) -> Vec<(u64, String, Eff)> {
        let mut out = vec![];
        for r in self.p.restrict.iter() {
            let (at, name) = (r.at, r.name.as_str());
            let mut push = |e: Eff| out.push((at, name.to_string(), e));
            match &r.item {
                RItem::Venue { id, off, max_gas, leg2_min, topup_op, programs_removed } => {
                    let Some((index, spec)) = self.venue_ref(id) else {
                        self.refuse(name, "unknown_venue");
                        continue;
                    };
                    for (flag, o) in off.iter().enumerate() {
                        if *o {
                            push(Eff::VenueOff { index, flag });
                        }
                    }
                    let g = gas_bounds(spec.family);
                    let mut why: Option<&'static str> = None;
                    if let Some(v) = *max_gas {
                        match v {
                            v if v < g.floor => why = Some("under_floor"),
                            v if v > g.ceiling => why = Some("over_ceiling"),
                            v => push(Eff::VenuePatch { index, field: VP_MAX_GAS, value: v }),
                        }
                    }
                    if let Some(v) = *leg2_min {
                        match v {
                            v if v > LEG2_MIN_CEILING => why = Some("over_ceiling"),
                            v => push(Eff::VenuePatch { index, field: VP_LEG2_MIN, value: v }),
                        }
                    }
                    for (field, v, floor, ceiling) in [(VP_TOPUP_OP, *topup_op, 0, TOPUP_OP_CEILING)] {
                        match v {
                            None => {}
                            Some(v) if v < floor => why = Some("under_floor"),
                            Some(v) if v > ceiling => why = Some("over_ceiling"),
                            Some(v) if !v.is_multiple_of(TOPUP_UNIT) => why = Some("invalid"),
                            Some(v) => push(Eff::VenuePatch { index, field, value: (v / TOPUP_UNIT) as u32 }),
                        }
                    }
                    if !programs_removed.is_empty() && spec.family != crate::msg::DexKind::Plach {
                        why = Some("invalid");
                    } else {
                        for prog in programs_removed {
                            push(Eff::ProgramOff {
                                index,
                                hash: near_sdk::env::sha256_array(prog.as_bytes()),
                            });
                        }
                    }
                    if let Some(w) = why {
                        self.refuse(name, w);
                        self.keep |= 1 << S_VENUES;
                        self.keep_at[S_VENUES as usize] = self.keep_at[S_VENUES as usize].min(at);
                        self.keep_max_at[S_VENUES as usize] = self.keep_max_at[S_VENUES as usize].max(at);
                    }
                }
                // a lower view gas than pc's composes by max (lowering it would fail open)
                RItem::TaxedAdded { suffix, kind, gas } => {
                    push(Eff::TaxedAdded { suffix: suffix.clone(), kind: *kind, gas: *gas })
                }
                RItem::Limit { i, v } => push(Eff::Limit { i: *i, v: *v }),
                RItem::FeatureOff(bit) => push(Eff::FeatureOff(*bit)),
                // step (4) writes min(applied, b); any active one also stops a raise pending (R9)
                RItem::FeeBps(b) => push(Eff::FeeBps(*b)),
                RItem::FeeKeyRemoved(k) => push(Eff::FeeKeyOff(*k)),
                // a refusal is recorded by slot (m8 b): the account's own slot for the key wins; a key
                // it doesn't know by name (removed since, or never seen) is refused at the
                // published slot, which can't name a compiled one
                // C70-44 (V5): the published slot is the factory's index of generation `gen`; it binds only in
                // the account's own generation
                RItem::RelayerRefused { key, idx, gen } => match self.relayer_slot(key) {
                    Some(s) => {
                        push(Eff::KeyRefused(s));
                        self.rep.relayer_slots.push((key.clone(), s as u8));
                    }
                    None if *gen == self.relayer_gen
                        && (*idx as usize) >= COMPILED_KEY_SLOTS
                        && !self.relayer_taken(key, *idx) =>
                    {
                        push(Eff::KeyRefused(*idx as usize));
                        self.rep.relayer_slots.push((key.clone(), *idx));
                    }
                    // a published index this key doesn't hold here and another key does: refusing
                    // that slot would stop the other key (5d2 nit 1); kept, fails closed
                    // review 2 m3: when this account holds the named key (an `rl` entry, any slot,
                    // or the role set), the refusal it can't bind is `held_key_unbound`: the key
                    // still fires here
                    None => {
                        let held = self.rl.has(super::roles::ROLE_RELAYER_ID, key)
                            || self.cx.relayer_keys.iter().any(|k| k == key);
                        let why =
                            match (*gen == self.relayer_gen, (*idx as usize) >= COMPILED_KEY_SLOTS, held) {
                                (false, _, _) => "other_gen",
                                (true, false, _) => "bad_index",
                                (true, true, true) => "held_key_unbound",
                                (true, true, false) => "index_reused",
                            };
                        self.refuse(name, why);
                        self.keep |= 1 << S_RELAYER;
                        self.keep_at[S_RELAYER as usize] = self.keep_at[S_RELAYER as usize].min(at);
                        self.keep_max_at[S_RELAYER as usize] = self.keep_max_at[S_RELAYER as usize].max(at);
                    }
                },
                RItem::OneclickKeyRemoved { idx, key, pq } => {
                    push(Eff::OneclickKeyRemoved { idx: *idx, key: *key, pq: *pq })
                }
                RItem::OneclickBounds { slippage, loss } => {
                    push(Eff::OneclickBounds { slippage: *slippage, loss: *loss })
                }
                RItem::HomeRemoved(c) => push(Eff::HomeRemoved(c.clone())),
                // by key: the account's own index for it wins over the published idx (nit); a
                // watcher key slot past the overlay's 64 fails closed: no relayer fire (k > n)
                RItem::CosignKeyRemoved { idx, key } => match self.cosign_index(key).unwrap_or(*idx) {
                    i if (i as usize) < COSIGN_KEY_SLOTS => push(Eff::CosignKeyOff(i)),
                    _ => push(Eff::CosignK(u8::MAX)),
                },
                RItem::CosignK(k) => push(Eff::CosignK(*k)),
                RItem::CosignMaxAge(a) => push(Eff::CosignMaxAge(*a)),
            }
        }
        out
    }
}

fn venue_index_of(k: &ItemKey, v: &Val, f: &Facts) -> Option<usize> {
    if let Some(i) = f.base_index(&k.key) {
        return Some(i);
    }
    match v {
        Val::Venue(Some(s)) => s.idx.map(|i| BASE_SLOTS + i as usize),
        _ => None,
    }
}

/// 5e review M2: an overlay entry that leaves the applied table (the publication dropped it, or the
/// remove half of an identity change) stays as a recovery-only row.
fn kept_row(f: &Facts<'_>, k: &ItemKey, o: &Val, v: Val, gen: u32) -> Val {
    match (v, o) {
        (Val::Venue(None), Val::Venue(Some(x))) if f.base_index(&k.key).is_none() => {
            GoneVenue::of(x, gen).map_or(Val::Venue(None), |g| Val::Gone(Box::new(g)))
        }
        (v, _) => v,
    }
}

/// C70-44 (§3.3): the family holds index-keyed state a new generation would have to move (an applied entry
/// or addition, a recovery row or tombstone of this generation, a slot `rl` or an override names, a refused
/// slot). Without any, a new generation is adopted from any read.
/// WP5b W2: the rows a sync didn't load are answered by which overlay indices list a row of this generation
/// (`Records::idx_live`, read by the loader when the read carries a new generation); the loaded rows are checked too.
fn venue_state(run: &Run, pc: &Pc) -> bool {
    let f = &run.cx.facts;
    #[cfg(test)]
    assert!(run.old.idx_live.is_some(), "WP5b tripwire: the overlay indices' state wasn't read");
    pc.venue_tombstones != [0; 28]
        || run.old.idx_live.is_none_or(|m| m != 0)
        || run.atoms.iter().any(|(k, v)| {
            k.section == S_VENUES
                && f.base_index(&k.key).is_none()
                && match v {
                    Val::Venue(Some(_)) => true,
                    Val::Gone(g) => g.gen == run.venue_gen,
                    _ => false,
                }
        })
}

fn relayer_state(run: &Run, pc: &Pc, po: &Po, px: Option<&Px>) -> bool {
    let adds = COMPILED_KEY_SLOTS..KEY_SLOTS;
    pc.relayer_was != [0; KEY_BITS_BYTES]
        || run.atoms.iter().any(|(k, v)| {
            k.section == S_RELAYER && matches!(v, Val::Key(Some(i)) if adds.contains(&(*i as usize)))
        })
        || run.rl.roles.iter().any(|r| {
            r.role == super::roles::ROLE_RELAYER_ID
                && r.keys.iter().any(|e| adds.contains(&(e.slot as usize)))
        })
        || adds.clone().any(|s| po.relayer(s) != OVR_PLATFORM || px.is_some_and(|x| x.key_refused(s)))
        || po.bound.iter().any(|b| b.kind == BOUND_RELAYER)
}

/// Bounds of `kind` moved by the index map `moved` (old index -> new); one past the compiled part with no new
/// index goes, as at a removal.
fn moved_bounds(bound: &[Bound], kind: u8, first: usize, moved: &[(usize, usize)]) -> Vec<Bound> {
    bound
        .iter()
        .filter_map(|b| {
            if b.kind != kind || (b.index as usize) < first {
                return Some(*b);
            }
            let to = moved.iter().find(|(a, _)| *a == b.index as usize)?;
            Some(Bound { index: to.1 as u16, ..*b })
        })
        .collect()
}

/// C70-44 (§3.3): the overlay family read whole at generation `g`. An applied entry the new generation lists
/// takes its new index (before `direction`, so it is no identity change); one it doesn't list becomes a
/// recovery row of the old generation. Tombstones restart; overrides, their bounds and the kept overlay move
/// by id (an id not listed loses its override, as at a removal).
fn rebase_venues(run: &mut Run, pc: &mut Pc, po: &mut Po, px: Option<&mut Px>, g: u32) {
    let (cx, p) = (run.cx, run.p);
    let f = &cx.facts;
    let overlay = |k: &ItemKey| k.section == S_VENUES && f.base_index(&k.key).is_none();
    let listed: BTreeMap<&str, u8> = p
        .atoms
        .iter()
        .filter(|(k, _)| overlay(k))
        .filter_map(|(k, v)| match v {
            Val::Venue(Some(s)) => s.idx.map(|i| (k.key.as_str(), i)),
            _ => None,
        })
        .collect();
    let old_gen = run.venue_gen;
    let mut moved: Vec<(usize, usize)> = vec![];
    for (k, v) in run.atoms.iter_mut().filter(|(k, _)| overlay(k)) {
        let Val::Venue(Some(s)) = v else { continue };
        let Some(i) = s.idx else { continue };
        match listed.get(k.key.as_str()) {
            Some(j) => {
                moved.push((BASE_SLOTS + i as usize, BASE_SLOTS + *j as usize));
                s.idx = Some(*j);
            }
            None => {
                let row = GoneVenue::of(s, old_gen).map_or(Val::Venue(None), |x| Val::Gone(Box::new(x)));
                *v = row;
                run.rep.applied.push(item_name(k));
            }
        }
    }
    pc.venue_tombstones = [0; 28];
    let was = po.clone();
    for i in BASE_SLOTS..VENUE_SLOTS {
        po.set_venue(i, OVR_PLATFORM);
    }
    for (a, b) in moved.iter() {
        po.set_venue(*b, was.venue(*a));
    }
    po.bound = moved_bounds(&was.bound, BOUND_VENUE, BASE_SLOTS, &moved);
    if let Some(px) = px {
        let o = px.clone();
        px.venue_off[BASE_SLOTS * 4 / 8..].fill(0);
        for (a, b) in moved.iter() {
            for fl in (0..4).filter(|fl| o.venue_off(*a, *fl)) {
                px.set_venue_off(*b, fl);
            }
        }
        for q in px.patches.iter_mut().filter(|q| q.venue != NO_PATCH && q.venue as usize >= BASE_SLOTS) {
            q.venue = moved.iter().find(|(a, _)| *a == q.venue as usize).map_or(NO_PATCH, |(_, b)| *b as u16);
        }
    }
    (run.venue_gen, pc.venue_gen) = (g, g);
}

#[cfg(test)]
thread_local! {
    /// Tests only: a bump over index state rebases at once (`rebase_venues`, 8e2c2145a's rule for a whole read), the
    /// reference the page-by-page transition's end state is compared with.
    pub static ATOMIC_BUMP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn atomic_bump() -> bool {
    #[cfg(test)]
    return ATOMIC_BUMP.with(|c| c.get());
    #[cfg(not(test))]
    false
}

/// W2c: the venue generation a read's overlay pages are at: the one their texts carry, else (only `null` pages read)
/// the one they were served at (the generation asked, else the factory's current one). None: no overlay page read, or
/// a read that names no generation for its `null` pages (`init`'s, which no transition is in flight at).
pub fn pages_gen(p: &Published) -> Option<u32> {
    if p.read & OVERLAY_PAGES == 0 {
        return None;
    }
    p.gens[0].or(p.asked_gen).or(p.venue_gen)
}

/// W2c (§12; CTO rulings 24 Nov 20:27Z, 21:14Z): the start of the transition from the account's generation to `g`,
/// fixed-size only (no row read or written): the current overlay space's restriction flags, Plach bits and
/// overrides move to the generation-in-flight slots (`Vt`, `Po::venue_ovr_old`), its patches and override bounds are
/// re-keyed there, the tombstones restart, and every loaded entry of it is an entry in flight (`Val::Old`).
fn start_venues(run: &mut Run, pc: &mut Pc, po: &mut Po, px: Option<&mut Px>, g: u32) {
    let from = run.venue_gen;
    let mut t = Vt {
        v: RECORD_V1,
        from,
        landed: 0,
        moved: [0; OVERLAY_BITS_BYTES],
        off: [0; OVERLAY_SLOTS / 2],
        plach: run.plach,
    };
    let to_old = |i: usize| (OLD_SLOT0 + i - BASE_SLOTS) as u16;
    if let Some(px) = px {
        t.off.copy_from_slice(&px.venue_off[BASE_SLOTS / 2..]);
        px.venue_off[BASE_SLOTS / 2..].fill(0);
        for q in px.patches.iter_mut().filter(|q| (BASE_SLOTS..VENUE_SLOTS).contains(&(q.venue as usize))) {
            q.venue = to_old(q.venue as usize);
        }
    }
    po.venue_ovr_old.copy_from_slice(&po.venue_ovr[BASE_SLOTS / 4..]);
    po.venue_ovr[BASE_SLOTS / 4..].fill(OVR_PLATFORM);
    for b in po.bound.iter_mut().filter(|b| b.kind == BOUND_VENUE) {
        if (BASE_SLOTS..VENUE_SLOTS).contains(&(b.index as usize)) {
            b.index = to_old(b.index as usize);
        }
    }
    pc.venue_tombstones = [0; 28];
    run.plach = [0; OVERLAY_BITS_BYTES];
    let f = &run.cx.facts;
    for (_, v) in
        run.atoms.iter_mut().filter(|(k, _)| k.section == S_VENUES && f.base_index(&k.key).is_none())
    {
        if let Val::Venue(Some(s)) = v {
            if s.idx.is_some() {
                *v = Val::Old(s.clone());
            }
        }
    }
    (run.venue_gen, pc.venue_gen) = (g, g);
    run.vt = Some(t);
}

/// W2c: the overlay pages this sync reads land on the transition in flight. Each entry they publish whose row is an
/// entry in flight moves to its new index (before `direction`, so it is no identity change) with its overrides, bound,
/// restriction flags and patches; nothing else moves. The last page completes the transition (`complete_venues`).
fn land_venues(run: &mut Run, pc: &Pc, po: &mut Po, mut px: Option<&mut Px>) {
    let (p, f) = (run.p, &run.cx.facts);
    let Some(t) = run.vt.as_mut() else { return };
    let read = ((run.read & OVERLAY_PAGES) >> PG_OVERLAY) as u8;
    t.landed |= read;
    let on_read = |i: u8| read & (1 << (overlay_page(i) - PG_OVERLAY)) != 0;
    let mut refused = vec![];
    for (k, v) in p.atoms.iter().filter(|(k, _)| k.section == S_VENUES && f.base_index(&k.key).is_none()) {
        let Val::Venue(Some(n)) = v else { continue };
        let Some(j) = n.idx.filter(|j| on_read(*j)) else { continue };
        let Some(Val::Old(o)) = run.atoms.get(k) else { continue };
        let Some(i) = o.idx else { continue };
        // UNR-D-24: never move an entry into a slot tombstoned or already occupied in this generation
        let gen = run.venue_gen;
        let taken = pc.venue_tombstoned(j)
            || run.atoms.iter().any(|(k2, v2)| {
                k2 != k
                    && match v2 {
                        Val::Venue(Some(x)) => x.idx == Some(j),
                        Val::Gone(g) => g.idx == j && g.gen == gen,
                        _ => false,
                    }
            });
        if taken {
            refused.push(item_name(k));
            continue;
        }
        let (a, b) = (OLD_SLOT0 + i as usize, BASE_SLOTS + j as usize);
        po.set_venue(b, po.venue(a));
        po.set_venue(a, OVR_PLATFORM);
        for x in po.bound.iter_mut().filter(|x| x.kind == BOUND_VENUE && x.index as usize == a) {
            x.index = b as u16;
        }
        if let Some(px) = px.as_deref_mut() {
            for fl in (0..4).filter(|fl| t.venue_off(i as usize, *fl)) {
                px.set_venue_off(b, fl);
            }
            for q in px.patches.iter_mut().filter(|q| q.venue as usize == a) {
                q.venue = b as u16;
            }
        }
        let byte = i as usize / 8;
        t.moved[byte] |= 1 << (i % 8);
        t.plach[byte] &= !(1 << (i % 8));
        t.off[i as usize / 2] &= if i % 2 == 0 { 0xf0 } else { 0x0f };
        let mut m = o.clone();
        m.idx = Some(j);
        run.atoms.insert(k.clone(), Val::Venue(Some(m)));
        run.rep.applied.push(item_name(k));
    }
    for name in refused {
        run.refuse(&name, "index_reused");
    }
}

/// W2c: every page of the generation landed: the transition record goes, and each entry of `from` no page moved
/// reads as its recovery row from now on (`live_val`: no row is visited). The rows it turns into recovery rows are
/// named from `from`'s page indices (`Records::old_lists`, read for this sync), the ones loaded become recovery rows
/// here too, and the overrides, bounds and patches of the generation-in-flight slots are dropped (as at a removal).
fn complete_venues(run: &mut Run, po: &mut Po, px: Option<&mut Px>) -> Option<u32> {
    let t = run.vt.take_if(|t| t.done())?;
    #[cfg(test)]
    assert!(
        run.old.old_lists.is_some(),
        "W2c tripwire: a completing sync without the finished generation's lists"
    );
    for (id, snap) in run.old.old_lists.iter().flatten() {
        let k = ItemKey::new(S_VENUES, 0, id);
        let moved = matches!(run.atoms.get(&k), Some(Val::Venue(Some(_))));
        if matches!(snap, Snap::Venue { idx: Some(_), .. }) && !moved {
            run.rep.applied.push(item_name(&k));
            run.venues_dropped = true;
        }
    }
    let f = &run.cx.facts;
    for (_, v) in
        run.atoms.iter_mut().filter(|(k, _)| k.section == S_VENUES && f.base_index(&k.key).is_none())
    {
        if let Val::Old(s) = v {
            *v = GoneVenue::of(s, t.from).map_or(Val::Venue(None), |g| Val::Gone(Box::new(g)));
        }
    }
    po.venue_ovr_old = [OVR_PLATFORM; OVERLAY_SLOTS / 4];
    po.bound.retain(|b| !(b.kind == BOUND_VENUE && b.index as usize >= OLD_SLOT0));
    if let Some(px) = px {
        for q in px.patches.iter_mut().filter(|q| q.venue != NO_PATCH && q.venue as usize >= OLD_SLOT0) {
            *q = EMPTY_PATCH;
        }
    }
    Some(t.from)
}

/// C70-44 (§3.3): the relayer family read whole at generation `g`. An addition the new generation lists takes
/// its new slot; one it doesn't list is removed. `relayer_was` restarts (a retired key is never listed again);
/// overrides, bounds and the kept refusals move by key (the slot's key: its applied addition, else `rl`), so an
/// allow never lands on another key's slot; `rl` is rebased in place (`roles::rebased`).
fn rebase_relayer(run: &mut Run, pc: &mut Pc, po: &mut Po, px: Option<&mut Px>, g: u32) {
    let p = run.p;
    let first = COMPILED_KEY_SLOTS as u8;
    let listed: Vec<(String, u8)> = p
        .atoms
        .iter()
        .filter_map(|(k, v)| match v {
            Val::Key(Some(j)) if k.section == S_RELAYER && k.field == RELAYER_ADD => {
                Some((k.key.clone(), *j))
            }
            _ => None,
        })
        .collect();
    let slot_of = |key: &str| listed.iter().find(|(x, _)| x == key).map(|(_, s)| *s);
    let mut holder: BTreeMap<u8, String> = run
        .atoms
        .iter()
        .filter_map(|(k, v)| match v {
            Val::Key(Some(i)) if k.section == S_RELAYER && *i >= first => Some((*i, k.key.clone())),
            _ => None,
        })
        .collect();
    for r in run.rl.roles.iter().filter(|r| r.role == super::roles::ROLE_RELAYER_ID) {
        for e in r.keys.iter().filter(|e| e.slot >= first && (e.slot as usize) < KEY_SLOTS) {
            holder.entry(e.slot).or_insert_with(|| String::from(&e.key));
        }
    }
    let moved: Vec<(usize, usize)> =
        holder.iter().filter_map(|(i, k)| slot_of(k).map(|j| (*i as usize, j as usize))).collect();
    let adds: Vec<ItemKey> = run
        .atoms
        .iter()
        .filter(|(k, v)| k.section == S_RELAYER && matches!(v, Val::Key(Some(i)) if *i >= first))
        .map(|(k, _)| k.clone())
        .collect();
    for k in adds {
        match slot_of(&k.key) {
            Some(j) => {
                run.atoms.insert(k, Val::Key(Some(j)));
            }
            None => {
                run.rep.applied.push(item_name(&k));
                run.atoms.remove(&k);
            }
        }
    }
    pc.relayer_was = [0; KEY_BITS_BYTES];
    run.was = pc.relayer_was;
    let was = po.clone();
    for s in COMPILED_KEY_SLOTS..KEY_SLOTS {
        po.set_relayer(s, OVR_PLATFORM);
    }
    for (a, b) in moved.iter() {
        po.set_relayer(*b, was.relayer(*a));
    }
    po.bound = moved_bounds(&was.bound, BOUND_RELAYER, COMPILED_KEY_SLOTS, &moved);
    if let Some(px) = px {
        let o = px.clone();
        for s in COMPILED_KEY_SLOTS..KEY_SLOTS {
            px.keys_refused[s / 8] &= !(1 << (s % 8));
        }
        for (_, b) in moved.iter().filter(|(a, _)| o.key_refused(*a)) {
            px.refuse_key(*b);
        }
    }
    run.rl = super::roles::rebased(&run.rl, &listed);
    run.rep.rl_rebase = Some(listed);
    (run.relayer_gen, pc.relayer_gen) = (g, g);
}

/// Runs one sync over `old` with the fresh read `p`.
pub fn run(cx: &Ctx, old: &Records, p: &Published, mode: Mode) -> (Records, Report) {
    let f = &cx.facts;
    let full = mode == Mode::Full;
    let narrow_ok = mode.narrow_ok();
    let mut po = old.po.clone().unwrap_or_default();
    let pc_old = old.pc.clone().unwrap_or_else(|| Pc::compiled(f.creation_fee));
    let mut pc = pc_old.clone();
    // the overlay this sync composes a kept section from (moved by a rebase, step (0))
    let mut px_prev = old.px.clone();
    let mut run = Run {
        cx,
        p,
        old,
        atoms: pc.flatten(f.creation_fee),
        rep: Report { seq: p.seq, mode: mode.name(), ..Default::default() },
        keep: p.restrict_keep,
        keep_at: p.restrict_keep_at,
        keep_max_at: p.restrict_keep_max_at,
        was: pc.relayer_was,
        read: p.read,
        pub_atoms: BTreeMap::new(),
        rl: cx.rl.clone(),
        venue_gen: pc.venue_gen,
        relayer_gen: pc.relayer_gen,
        vt: old.vt.clone(),
        plach: old.plach,
        venues_dropped: false,
    };
    let mut new = old.clone();

    // (0) index generations (C70-44, §3.3, before anything reads an index): a family read at a new generation
    // rebases once, when the read carries every page of it; a family holding no index state adopts it from any
    // read. Otherwise its pages stay unread this sync: a lower generation (`gen_stale`), or a new one read in
    // part (`gen_partial`). The restrictions apply either way.
    // W2c (§12; CTO rulings 24 Nov 20:27Z, 21:14Z): the overlay venue family moves to a new generation a page at a
    // time. A read at a newer generation over index state starts a transition (fixed-size, `start_venues`); every
    // overlay page read at the transition's generation lands (`land_venues`), and the last one completes it
    // (`complete_venues`). While one is in flight the sync reads its own generation's pages (frozen at the factory once
    // it has started another), so a read at any other generation, or at none it can name, leaves them unread.
    let unread = |run: &mut Run, mask: u32, why: &'static str| {
        let read = run.read;
        for pg in (0..N_PAGES).filter(|pg| read & mask & (1 << pg) != 0) {
            run.refuse(PAGES[pg], why);
        }
        run.read &= !mask;
    };
    // UNR-D-43: adopt initial fixed-width relayer_gen in place even in Mode::RestrictOnly (0 storage growth),
    // before refusal classification and before any page transition, only when no relayer state exists.
    if run.relayer_gen == 0 && !relayer_state(&run, &pc, &po, px_prev.as_ref()) {
        let mut r_gens = p.restrict.iter().filter_map(|r| match r.item {
            RItem::RelayerRefused { gen, .. } => Some(gen),
            _ => None,
        });
        let uniform_restrict = r_gens.next().filter(|g| *g > 0 && r_gens.all(|x| x == *g));
        if let Some(g) = p.gens[1].or(p.relayer_gen).filter(|g| *g > 0).or(uniform_restrict) {
            (run.relayer_gen, pc.relayer_gen) = (g, g);
        }
    }
    let mut vt_done = None;
    if narrow_ok {
        let at = pages_gen(p);
        let cur = run.venue_gen;
        match (at, run.vt.is_some()) {
            (None, true) if run.read & OVERLAY_PAGES != 0 => unread(&mut run, OVERLAY_PAGES, "gen_unknown"),
            (Some(g), false) if g < cur => unread(&mut run, OVERLAY_PAGES, "gen_stale"),
            (Some(g), true) if g != cur => unread(&mut run, OVERLAY_PAGES, "gen_stale"),
            (Some(g), false) if g > cur && (!venue_state(&run, &pc) || atomic_bump()) => {
                rebase_venues(&mut run, &mut pc, &mut po, px_prev.as_mut(), g)
            }
            (Some(g), false) if g > cur => {
                start_venues(&mut run, &mut pc, &mut po, px_prev.as_mut(), g);
                land_venues(&mut run, &pc, &mut po, px_prev.as_mut());
                vt_done = complete_venues(&mut run, &mut po, px_prev.as_mut());
            }
            (Some(_), true) => {
                land_venues(&mut run, &pc, &mut po, px_prev.as_mut());
                vt_done = complete_venues(&mut run, &mut po, px_prev.as_mut());
            }
            _ => {}
        }
        if let Some(g) = p.gens[1].filter(|g| *g != run.relayer_gen) {
            let held = relayer_state(&run, &pc, &po, px_prev.as_ref());
            match (g < run.relayer_gen, held && run.read & RELAYER_PAGES != RELAYER_PAGES) {
                (true, _) => unread(&mut run, RELAYER_PAGES, "gen_stale"),
                (false, true) => unread(&mut run, RELAYER_PAGES, "gen_partial"),
                _ => rebase_relayer(&mut run, &mut pc, &mut po, px_prev.as_mut(), g),
            }
        }
    } else {
        // UNR-D-23: Mode::RestrictOnly must mutate only fixed allocation state (no venue/relayer transitions)
        run.read &= !(OVERLAY_PAGES | RELAYER_PAGES);
    }
    run.pub_atoms = p
        .atoms
        .iter()
        .filter(|(k, v)| run.val_pages(k, Some(v)).is_some_and(|m| m & !run.read == 0))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    // (1) consents, matched by the page's content hash (m3, Q9): a withdrawn or changed page drops
    // its consent (no stale copy, UNR-C-07); a page this sync doesn't read keeps it (decision 4)
    let mut consented: [Option<Consent>; N_PAGES] = Default::default();
    new.oa.items.clear();
    // W2c: an overlay page read frozen (at the transition's generation, the factory past it) is not the text an
    // owner's consent was given for: a consent there applies only when it matches, and is kept otherwise
    let frozen = p.asked_gen.is_some_and(|a| p.venue_gen.is_some_and(|c| a < c));
    for c in old.oa.items.iter() {
        let pg = c.section as usize;
        let kept_frozen =
            frozen && pg < N_PAGES && OVERLAY_PAGES & (1 << pg) != 0 && p.hashes[pg] != Some(c.hash);
        if pg < N_PAGES && (run.read & (1 << pg) == 0 || kept_frozen) {
            new.oa.items.push(c.clone());
            continue;
        }
        // a carried consent counts only for the consent-carried sections (m7): one for venues,
        // taxed, limits, features or fee would skip their 72 h veto window
        let taken = c.explicit || (pg < N_PAGES && consent_carried(page_section(pg as u8)));
        if pg < N_PAGES && taken && p.hashes[pg] == Some(c.hash) {
            consented[pg] = Some(c.clone());
        } else {
            run.rep.consents_dropped.push(PAGES.get(pg).copied().unwrap_or("?"));
        }
    }

    // (2) the active restriction set, by form (M1): every cap and floor is kept and composed
    let effs = run.classify();
    let keep = run.keep;
    let keep_at = run.keep_at;
    let keep_max_at = run.keep_max_at;
    let kept = |s: u8| keep & (1 << s) != 0;
    // a fee restriction refused for its body may be the active one: still no raise (R9)
    let fee_restricted = effs.iter().any(|(_, _, e)| matches!(e, Eff::FeeBps(_))) || kept(S_FEE);

    // (3) follow-section atoms
    let applied_before = run.atoms.clone();
    let pq_old: BTreeMap<ItemKey, Pending> =
        old.pq.items.iter().map(|e| (e.key.clone(), e.clone())).collect();
    let mut pq_new: Vec<Pending> = vec![];
    let keys: BTreeSet<ItemKey> = applied_before
        .keys()
        .chain(p.atoms.keys())
        .chain(pq_old.keys())
        .filter(|k| !is_owner_accept(k.section))
        .cloned()
        .collect();
    let vetoed = |k: &ItemKey| old.pv.vetoed(k);
    // Plan §3.3 bounds, degraded gracefully: a widening item that would take `pq` past 4 KiB is refused (`size`) and
    // comes in at a later sync as room frees; the entries already stored are reserved first. `pc` has no bound on the
    // account (WP5b, Q-G): its venue rows are each their own record, paid by the sync's deposit.
    let blen = |b: Result<Vec<u8>, std::io::Error>| b.map(|v| v.len()).unwrap_or(usize::MAX / 4);
    let mut pq_bytes = 5 + old.pq.items.iter().map(|e| blen(near_sdk::borsh::to_vec(e))).sum::<usize>();
    for k in keys.iter() {
        let pend = pq_old.get(k);
        // W2c: an entry of the generation in flight changes only by its page landing (step 0) or the completion
        if k.section == S_VENUES && matches!(run.atoms.get(k), Some(Val::Old(_))) {
            if let Some(e) = pend {
                pq_new.push(e.clone());
            }
            continue;
        }
        if run.skipped(k) {
            // a refused item changes nothing it names (FR2), but the drop rules that don't read the
            // published value still drop its pending entry (dropping never widens; at worst a
            // fresh delay): a veto, a fee raise under a fee restriction (R9), follow off without a
            // consent (F3), and an atom kept only because its page had an unreadable item (it
            // can't be confirmed as still published, S6). An unread page's item stays as it is
            // (decision 4)
            if let Some(e) = pend {
                if run.unread(k) {
                    pq_new.push(e.clone());
                    continue;
                }
                let fee_raise = k.section == S_FEE && k.field == FEE_BPS;
                let consent =
                    consented.get(run.consent_page(k)).is_some_and(Option::is_some) && full && !fee_raise;
                let absent_only = !p.skip.contains(k);
                if vetoed(k) || (fee_raise && fee_restricted) || (!po.follow && !consent) || absent_only {
                    run.rep.dropped.push(item_name(k));
                } else {
                    pq_new.push(e.clone());
                }
            }
            continue;
        }
        let name = item_name(k);
        let o = run.applied(k);
        let n = run.pub_atoms.get(k).cloned().unwrap_or_else(|| default_val(k, f));
        // an overlay index another entry holds, or one a removal tombstoned, is never reused (V3);
        // 5e review M2: the id whose recovery row holds a tombstoned index may take it back (an
        // identity corrected in place), never another id
        if let Val::Venue(Some(s)) = &n {
            // an older generation's recovery row holds no index of this one (C70-44)
            let gen = run.venue_gen;
            // WP5b W2: the index's page is read, so every row holding an index of it is loaded
            #[cfg(test)]
            if let Some(i) = s.idx {
                let pg = overlay_page(i) - PG_OVERLAY;
                assert!(old.idx_read & (1 << pg) != 0, "WP5b tripwire: index {i}'s page {pg} wasn't loaded");
            }
            let taken = s.idx.is_some_and(|i| {
                let own = matches!(&o, Val::Gone(g) if g.idx == i && g.gen == gen);
                (pc.venue_tombstoned(i) && !own)
                    || run.atoms.iter().any(|(k2, v)| {
                        k2 != k
                            && match v {
                                Val::Venue(Some(x)) => x.idx == Some(i),
                                Val::Gone(g) => g.idx == i && g.gen == gen,
                                _ => false,
                            }
                    })
            });
            if taken {
                run.refuse(&name, "index_reused");
                if pend.is_some() {
                    run.rep.dropped.push(name);
                }
                continue;
            }
            // 5e review M2: a new overlay entry (or a new identity) whose venues overlap a row
            // already there is refused by name; the older row stays (`dispatch::table`)
            let fresh = !matches!(&o, Val::Venue(Some(x)) if x.same_identity(s));
            if fresh && f.base_index(&k.key).is_none() && run.overlaps_older(k, s) {
                run.refuse(&name, "overlap");
                if pend.is_some() {
                    run.rep.dropped.push(name);
                }
                continue;
            }
        }
        // a key index (relayer or co-signer) held, now or once, by another key is never reused
        if let (Val::Key(Some(i)), true) = (&n, k.section == S_RELAYER || k.section == S_COSIGN) {
            // a relayer index also counts as held when `rl` gives it to another installed key or an
            // addition applied it here once (`relayer_was`; 5d2 nit 1)
            let held = if k.section == S_RELAYER {
                run.relayer_reused(&k.key, *i)
            } else {
                COMPILED_COSIGN_KEYS.get(*i as usize).is_some_and(|c| *c != k.key)
                    || compiled_key_index(&COMPILED_COSIGN_KEYS, &k.key).is_some_and(|ci| ci != *i)
                    || run
                        .atoms
                        .iter()
                        .any(|(k2, v)| k2.section == k.section && k2.key != k.key && *v == Val::Key(Some(*i)))
            };
            if held {
                run.refuse(&name, "index_reused");
                if pend.is_some() {
                    run.rep.dropped.push(name);
                }
                continue;
            }
            // 5d review M1: a relayer addition read here names its key's slot, whether it applies,
            // waits (follow on) or is only available (follow off)
            if k.section == S_RELAYER {
                run.rep.relayer_slots.push((k.key.clone(), *i));
            }
        }
        let (now_part, widen) = match direction(k, &o, &n) {
            Dir::Same => {
                if pend.is_some() {
                    run.rep.dropped.push(name);
                }
                continue;
            }
            Dir::Refuse(why) => {
                run.refuse(&name, why);
                if pend.is_some() {
                    run.rep.dropped.push(name);
                }
                continue;
            }
            Dir::Narrow => (Some(n.clone()), false),
            Dir::Widen => (None, true),
            Dir::Split(v) => (Some(v), true),
        };
        if let Some(v) = now_part.map(|v| kept_row(f, k, &o, v, run.venue_gen)) {
            // step 2: narrowing applies now; a pending item for the same key is dropped
            if narrow_ok {
                run.atoms.insert(k.clone(), v);
                run.rep.applied.push(name.clone());
            } else {
                run.refuse(&name, mode.reason());
            }
            if !widen {
                if pend.is_some() {
                    run.rep.dropped.push(name);
                }
                continue;
            }
        }
        // step 4: widening (never for a vetoed identity; a fee raise never under a fee
        // restriction, never with follow off, never early)
        let fee_raise = k.section == S_FEE && k.field == FEE_BPS;
        let consent = consented.get(run.consent_page(k)).is_some_and(Option::is_some) && full && !fee_raise;
        if (fee_raise && fee_restricted) || vetoed(k) || (!po.follow && !consent) {
            if fee_raise && fee_restricted {
                run.refuse(&name, "restricted");
            }
            if pend.is_some() {
                run.rep.dropped.push(name);
            }
            continue;
        }
        if consent {
            // an owner accept applies the section's available and pending items now
            run.atoms.insert(k.clone(), n);
            run.rep.applied.push(name);
            continue;
        }
        // the owner's real-time rule (time-rules, decisions part 3, T2): a widening the account follows applies at
        // the sync that reads it, with no wait; only a fee raise keeps its 30-day notice (T3) below. An item pending
        // from older code applies now too.
        if !fee_raise {
            if full {
                run.atoms.insert(k.clone(), n);
                run.rep.applied.push(name);
            } else {
                run.refuse(&name, mode.reason());
                if let Some(e) = pend {
                    pq_new.push(e.clone());
                }
            }
            continue;
        }
        let h = hash_val(&n);
        match pend {
            Some(e) if e.hash == h => {
                // step 6: past its eta, still published with the same content, not vetoed
                if e.eta <= cx.now && full {
                    run.atoms.insert(k.clone(), n);
                    run.rep.applied.push(name);
                } else {
                    if e.eta <= cx.now {
                        run.refuse(&name, mode.reason());
                    }
                    pq_new.push(e.clone());
                }
            }
            _ => {
                // step 5: content changed or new: (re)armed with a fresh delay
                if pend.is_some() {
                    run.rep.dropped.push(name.clone());
                }
                let e = Pending { key: k.clone(), hash: h, eta: cx.now.saturating_add(widen_delay(k)) };
                let len = blen(near_sdk::borsh::to_vec(&e));
                if full && pq_bytes + len <= MAX_PQ_BYTES {
                    pq_bytes += len;
                    run.rep.pending.push((name, e.eta));
                    pq_new.push(e);
                } else {
                    run.refuse(&name, if full { "size" } else { mode.reason() });
                }
            }
        }
    }
    for (pg, c) in consented.iter_mut().enumerate() {
        if c.is_some() && !is_owner_accept(page_section(pg as u8)) && full {
            run.rep.consents_applied.push(PAGES[pg]);
            *c = None;
        }
    }
    // every relayer addition ever applied stays in the memory (append-only, a fixed bit set per
    // slot in pc, so it is inside pc's bound and never grows it, m5)
    for (k, v) in run.atoms.iter() {
        if let (S_RELAYER, RELAYER_ADD, Val::Key(Some(i))) = (k.section, k.field, v) {
            pc.mark_relayer_was(*i);
        }
    }
    // an overlay entry that left the applied table: its index is tombstoned for good and the
    // overrides on it go with it
    for (k, v) in applied_before.iter().filter(|(k, _)| k.section == S_VENUES) {
        if let (Some(i), None) = (venue_index_of(k, v, f).filter(|i| *i >= BASE_SLOTS), f.base_index(&k.key))
        {
            let same = matches!((run.atoms.get(k), v), (Some(Val::Venue(Some(a))), Val::Venue(Some(b))) if a.idx == b.idx);
            if !same {
                pc.tombstone_venue((i - BASE_SLOTS) as u8);
                po.set_venue(i, OVR_PLATFORM);
            }
        }
    }

    // (4) destructive restrictions: `pc`'s fixed slots and the owner's `1c` (fourth pass m4-m5)
    let own_seq0 = pc.oneclick.own_seq;
    let mut own_seq = own_seq0;
    let mut removed_keys: Vec<([u8; 32], bool)> = vec![];
    let mut removed_home: Vec<String> = vec![];
    let (mut slip_cap, mut loss_cap) = (u16::MAX, u16::MAX);
    for (at, _, e) in effs.iter().filter(|(_, _, e)| e.destructive()) {
        match e {
            Eff::FeeBps(b) => {
                let fk = ItemKey::new(S_FEE, FEE_BPS, "");
                let cur = match run.applied(&fk) {
                    Val::Num(v) => v,
                    _ => f.creation_fee as u128,
                };
                run.atoms.insert(fk, Val::Num(cur.min(*b as u128)));
            }
            // tombstoned at the published idx and at the index pc holds for the key, so a wrong
            // published idx can't leave the key re-acceptable after a lift (nit)
            Eff::OneclickKeyRemoved { idx, key, pq } => {
                removed_keys.push((*key, *pq));
                let (gone, keep): (Vec<_>, Vec<_>) =
                    pc.oneclick.entries().into_iter().partition(|(_, b, is_pq)| b == key && is_pq == pq);
                pc.oneclick.set_entries(&keep);
                for i in gone.iter().map(|(i, _, _)| *i).chain([*idx]) {
                    pc.oneclick.tombstone(i);
                }
            }
            Eff::OneclickBounds { slippage, loss } => {
                slip_cap = slip_cap.min(slippage.unwrap_or(u16::MAX));
                loss_cap = loss_cap.min(loss.unwrap_or(u16::MAX));
            }
            Eff::HomeRemoved(c) => removed_home.push(c.clone()),
            _ => {}
        }
        // the owner's own 1Click config: once, and only by a newer restriction (m4, m3). The guard
        // seq records every applied 1Click restriction, with or without a `1c` (review m2), so an
        // owner who sets `1c` afterwards keeps it at every later sync of the same restriction
        if matches!(e, Eff::OneclickKeyRemoved { .. } | Eff::OneclickBounds { .. }) {
            own_seq = own_seq.max(*at);
        }
        if let (Some(c), true) = (new.own_1c.as_mut(), *at > own_seq0) {
            match e {
                Eff::OneclickKeyRemoved { key, pq, .. } => {
                    c.keys.retain(|k| parse_oneclick_key(k) != Some((*key, *pq)));
                }
                Eff::OneclickBounds { slippage, loss } => {
                    c.max_slippage_bps = c.max_slippage_bps.min(slippage.unwrap_or(u16::MAX));
                    c.max_loss_bps = c.max_loss_bps.min(loss.unwrap_or(u16::MAX));
                }
                _ => {}
            }
        }
    }
    pc.oneclick.own_seq = own_seq;
    pc.oneclick.max_slippage_bps = pc.oneclick.max_slippage_bps.min(slip_cap);
    pc.oneclick.max_loss_bps = pc.oneclick.max_loss_bps.min(loss_cap);
    let home_keep: Vec<String> = pc.home.list().into_iter().filter(|c| !removed_home.contains(c)).collect();
    pc.home = HomeSlot::from_list(&home_keep);

    // (5) owner-accept sections: narrowing applies at once (fail closed), widening only by a
    // consent whose hash still matches, minus restricted and tombstoned items; an unread page's
    // slot stays as it is (decision 4)
    let read = run.read;
    let page_read = |pg: u8| read & (1 << pg) != 0;
    if narrow_ok && page_read(PG_ONECLICK) {
        let published = match &p.oneclick {
            Owned::Absent => {
                let c = OneClickSlot::compiled();
                Some((c.entries(), c.max_slippage_bps, c.max_loss_bps))
            }
            Owned::Valid(o) => Some((o.keys.clone(), o.max_slippage_bps, o.max_loss_bps)),
            Owned::Invalid => None,
        };
        if let Some((keys, s, l)) = published {
            let before = pc.oneclick.clone();
            let keep: Vec<_> = pc
                .oneclick
                .entries()
                .into_iter()
                .filter(|(_, b, pq)| keys.iter().any(|(_, k, kpq)| k == b && kpq == pq))
                .collect();
            pc.oneclick.set_entries(&keep);
            pc.oneclick.max_slippage_bps = pc.oneclick.max_slippage_bps.min(s);
            pc.oneclick.max_loss_bps = pc.oneclick.max_loss_bps.min(l);
            if pc.oneclick != before {
                run.rep.applied.push("oneclick".into());
            }
        }
    }
    if narrow_ok && page_read(PG_HOME) {
        let published = match &p.home {
            Owned::Absent => Some(COMPILED_HOME.iter().map(|c| c.to_string()).collect::<Vec<_>>()),
            Owned::Valid(h) => Some(h.clone()),
            Owned::Invalid => None,
        };
        if let Some(chains) = published {
            let keep: Vec<String> = pc.home.list().into_iter().filter(|c| chains.contains(c)).collect();
            if keep.len() != pc.home.n as usize {
                pc.home = HomeSlot::from_list(&keep);
                run.rep.applied.push("home".into());
            }
        }
    }
    let pc_slots_ok = narrow_ok || old.pc.is_some();
    // an accept waits while a restriction of its section was refused for its body: the accept
    // must skip what the active set names, and that set isn't fully readable this sync
    for s in [S_ONECLICK, S_HOME].into_iter().filter(|s| kept(*s)) {
        if let Some(c) = consented[section_page(s) as usize].take() {
            new.oa.items.push(c);
        }
    }
    if let Some(c) = consented[PG_ONECLICK as usize].take() {
        match (&p.oneclick, pc_slots_ok) {
            (Owned::Valid(o), true) => {
                let keys: Vec<_> = o
                    .keys
                    .iter()
                    .filter(|(i, b, pq)| !pc.oneclick.tombstoned(*i) && !removed_keys.contains(&(*b, *pq)))
                    .cloned()
                    .collect();
                pc.oneclick.set_entries(&keys);
                pc.oneclick.max_slippage_bps = o.max_slippage_bps.min(slip_cap);
                pc.oneclick.max_loss_bps = o.max_loss_bps.min(loss_cap);
                if c.clear_oneclick && !run.cx.custom_intents_busy {
                    // an unreadable `1c` is cleared too, never reported cleared and left (Nit 4d)
                    new.own_1c_unreadable = None;
                    // the clear keeps the stricter bounds of the two (m3)
                    if let Some(own) = new.own_1c.take() {
                        pc.oneclick.max_slippage_bps = pc.oneclick.max_slippage_bps.min(own.max_slippage_bps);
                        pc.oneclick.max_loss_bps = pc.oneclick.max_loss_bps.min(own.max_loss_bps);
                    }
                }
                run.rep.consents_applied.push("oneclick");
            }
            (Owned::Valid(_), false) => new.oa.items.push(c),
            _ => run.rep.consents_dropped.push("oneclick"),
        }
    }
    if let Some(c) = consented[PG_HOME as usize].take() {
        match (&p.home, pc_slots_ok) {
            (Owned::Valid(h), true) => {
                let keep: Vec<String> = h.iter().filter(|x| !removed_home.contains(x)).cloned().collect();
                pc.home = HomeSlot::from_list(&keep);
                run.rep.consents_applied.push("home");
            }
            (Owned::Valid(_), false) => new.oa.items.push(c),
            _ => run.rep.consents_dropped.push("home"),
        }
    }
    // consents a short sync couldn't apply survive it (fifth pass m3)
    new.oa.items.extend(consented.iter().flatten().cloned());

    // (6) the overlay, rebuilt from the active set; written only into the fixed allocation
    let mut targets: BTreeMap<(u8, u16), u64> = BTreeMap::new();
    let mut hit = |t: (u8, u16), at: u64| {
        let e = targets.entry(t).or_insert(0);
        *e = (*e).max(at);
    };
    // every Plach venue of the table after step (3): a program removal applies on all of them. WP5b W2: the base ones
    // from the base table, the overlay ones from the live-Plach record (`Rk::Plach`) with this sync's loaded pages
    // as `atoms` holds them now (`plach_bits`), never a walk of the rows
    // UNR-D-23: only overlay pages loaded at `run.venue_gen` match `run.plach`
    let idx_read = if old.idx_gen.is_none_or(|g| g == run.venue_gen) { old.idx_read } else { 0 };
    let bits = plach_bits(&run.plach, idx_read, run.atoms.iter());
    // W2c: the generation in flight's live Plach entries too (`Vt::plach`), at their table indices there
    let old_plach: Vec<usize> = run
        .vt
        .iter()
        .flat_map(|t| (0..OVERLAY_SLOTS).filter(|i| t.plach(*i)).map(|i| t.index(i as u8)))
        .collect();
    let plach: Vec<usize> = f
        .base
        .iter()
        .take(BASE_SLOTS)
        .enumerate()
        .filter(|(_, d)| d.kind == crate::msg::DexKind::Plach)
        .map(|(i, _)| i)
        .chain((0..OVERLAY_SLOTS).filter(|i| bits[i / 8] & (1 << (i % 8)) != 0).map(|i| BASE_SLOTS + i))
        .chain(old_plach)
        .collect();
    // W2c: the transition's flags are rebuilt with `px` (`old_off`: as the sync found them, for a kept section)
    let old_off = run.vt.as_ref().map(|t| t.off);
    let mut vt_new = run.vt.clone().map(|mut t| {
        t.off = [0; OVERLAY_SLOTS / 2];
        t
    });
    if let Some(px_old) = px_prev.as_ref() {
        let mut px = Px::empty(px_old.platform_paid);
        px.sync_paid_bytes = px_old.sync_paid_bytes;
        // a table index's slot (an entry in flight: `OLD_SLOT0 + idx`), and a switch-off there
        let slot = |vt: &Option<Vt>, i: usize| {
            vt.as_ref().and_then(|t| t.idx_of(i)).map_or(i, |j| OLD_SLOT0 + j as usize)
        };
        let set_off = |px: &mut Px, vt: &mut Option<Vt>, i: usize, flag: usize| match vt
            .as_mut()
            .and_then(|t| t.idx_of(i).map(|j| (t, j)))
        {
            Some((t, j)) => t.set_venue_off(j as usize, flag),
            None => px.set_venue_off(i, flag),
        };
        for (at, _, e) in effs.iter().filter(|(_, _, e)| !e.destructive()) {
            match e {
                // any of the four flags is a switch-off an owner's override answers (m1)
                Eff::VenueOff { index, flag } => {
                    set_off(&mut px, &mut vt_new, *index, *flag);
                    hit((BOUND_VENUE, slot(&vt_new, *index) as u16), *at);
                }
                Eff::VenuePatch { index, field, value } => {
                    // overflow fails closed: the venue goes off (plan §3.6)
                    if !px.patch(slot(&vt_new, *index) as u16, *field, *value) {
                        set_off(&mut px, &mut vt_new, *index, VF_ENABLED);
                        hit((BOUND_VENUE, slot(&vt_new, *index) as u16), p.seq);
                    }
                }
                // removals are global (on every Plach venue), so one that doesn't fit switches
                // every Plach venue off, the named one included (review m4)
                Eff::ProgramOff { index, hash } => {
                    if !px.remove_program(*hash) {
                        for i in plach.iter().chain([index]) {
                            set_off(&mut px, &mut vt_new, *i, VF_ENABLED);
                            hit((BOUND_VENUE, slot(&vt_new, *i) as u16), p.seq);
                        }
                    }
                }
                Eff::TaxedAdded { suffix, kind, gas } => {
                    if !px.add_taxed(suffix, *kind, *gas) {
                        px.features_off |= 1 << F_RELAYER_BUYS;
                        hit((BOUND_FEATURE, F_RELAYER_BUYS as u16), p.seq);
                    }
                }
                Eff::Limit { i, v } => px.limits[*i] = px.limits[*i].min(*v),
                Eff::FeatureOff(b) => {
                    px.features_off |= 1 << b;
                    hit((BOUND_FEATURE, *b as u16), *at);
                }
                Eff::FeeKeyOff(k) => {
                    if !px.remove_fee_key(*k) {
                        px.features_off |= 1 << F_FEE_RECORDS;
                        hit((BOUND_FEATURE, F_FEE_RECORDS as u16), p.seq);
                    }
                }
                Eff::KeyRefused(s) => {
                    px.refuse_key(*s);
                    hit((BOUND_RELAYER, *s as u16), *at);
                }
                Eff::CosignKeyOff(i) => px.cosign_keys_off |= 1 << i,
                Eff::CosignK(k) => px.cosign_k_min = px.cosign_k_min.max(*k),
                Eff::CosignMaxAge(a) => px.cosign_max_age = px.cosign_max_age.min(*a),
                _ => {}
            }
        }
        // a section with a restriction refused for its body keeps the overlay it had applied,
        // composed with the readable set, so the refusal never reads as a lift (overflow fails
        // closed as above)
        let o = px_old;
        if kept(S_VENUES) {
            for (b, x) in px.venue_off.iter_mut().zip(o.venue_off) {
                *b |= x;
            }
            if let (Some(t), Some(x)) = (vt_new.as_mut(), old_off) {
                for (b, x) in t.off.iter_mut().zip(x) {
                    *b |= x;
                }
            }
            for q in o.patches.iter().filter(|q| q.venue != NO_PATCH) {
                if !px.patch(q.venue, q.field, q.value) {
                    // a patch's venue is a slot: an entry in flight's switches off in the transition's flags
                    let i = match (q.venue as usize).checked_sub(OLD_SLOT0) {
                        Some(j) => vt_new.as_ref().map_or(usize::MAX, |t| t.index(j as u8)),
                        None => q.venue as usize,
                    };
                    set_off(&mut px, &mut vt_new, i, VF_ENABLED);
                    hit((BOUND_VENUE, q.venue), p.seq);
                }
            }
            for h in o.programs_off[..(o.n_programs as usize).min(N_PROGRAMS_OFF)].iter() {
                if !px.remove_program(*h) {
                    for i in plach.iter() {
                        set_off(&mut px, &mut vt_new, *i, VF_ENABLED);
                        hit((BOUND_VENUE, slot(&vt_new, *i) as u16), p.seq);
                    }
                }
            }
        }
        if kept(S_TAXED) {
            px.features_off |= o.features_off & (1 << F_RELAYER_BUYS);
            for (suffix, kind, gas) in o.taxed_list() {
                if !px.add_taxed(&suffix, kind, gas) {
                    px.features_off |= 1 << F_RELAYER_BUYS;
                    hit((BOUND_FEATURE, F_RELAYER_BUYS as u16), p.seq);
                }
            }
        }
        if kept(S_LIMITS) {
            for (l, x) in px.limits.iter_mut().zip(o.limits) {
                *l = (*l).min(x);
            }
        }
        if kept(S_FEATURES) {
            px.features_off |= o.features_off;
        }
        if kept(S_FEE) {
            px.features_off |= o.features_off & (1 << F_FEE_RECORDS);
            for k in o.fee_keys_off[..(o.n_fee_keys as usize).min(N_FEE_KEYS_OFF)].iter() {
                if !px.remove_fee_key(*k) {
                    px.features_off |= 1 << F_FEE_RECORDS;
                    hit((BOUND_FEATURE, F_FEE_RECORDS as u16), p.seq);
                }
            }
        }
        if kept(S_RELAYER) {
            for (b, x) in px.keys_refused.iter_mut().zip(o.keys_refused) {
                *b |= x;
            }
        }
        if kept(S_COSIGN) {
            px.cosign_keys_off |= o.cosign_keys_off;
            px.cosign_k_min = px.cosign_k_min.max(o.cosign_k_min);
            px.cosign_max_age = px.cosign_max_age.min(o.cosign_max_age);
        }
        // per override kind, the lowest `at` this account keeps in force unread (5c re-check Nit 2):
        // the sections each kind's `held` reads, cleared when none is kept. Readable `at`s are
        // exact, this sync's lowest; a kept item whose `at` can't be read counts at the seq of the
        // sync that first kept one (`kept_unread_at`), held while one stays kept. So neither a
        // lifted readable item (5d nit a) nor a later read's seq (third pass Nit 1) moves it
        for kind in [BOUND_VENUE, BOUND_FEATURE, BOUND_RELAYER] {
            let sections: &[u8] = match kind {
                BOUND_VENUE => &[S_VENUES],
                BOUND_FEATURE => &[S_FEATURES, S_TAXED, S_FEE],
                _ => &[S_RELAYER],
            };
            let now = sections.iter().filter(|s| kept(**s)).map(|s| keep_at[*s as usize]).min();
            let readable = now.filter(|at| *at != u64::MAX).map(|at| at.max(1));
            let unread_at = sections.iter().any(|s| p.restrict_keep_unread_at & (1 << s) != 0);
            let first_unread = match (unread_at, o.kept_unread_at[kind as usize]) {
                (false, _) => 0,
                (true, 0) => p.seq.max(1),
                (true, was) => was,
            };
            px.kept_unread_at[kind as usize] = first_unread;
            px.kept_at[kind as usize] = match (readable, first_unread) {
                (None, 0) => 0,
                (Some(at), 0) => at,
                (None, u) => u,
                (Some(at), u) => at.min(u),
            };
            // the highest `restricted_at_seq` in force for the kind (5c third pass Minor): the
            // readable set's switch-offs of the kind, the kept items' `at`s, and, while a section
            // keeps its applied overlay, what that overlay held; 0 when none is active
            let readable = targets.iter().filter(|((k, _), _)| *k == kind).map(|(_, at)| *at).max();
            let kept_max = sections.iter().filter(|s| kept(**s)).map(|s| keep_max_at[*s as usize]).max();
            let held = now.map(|_| o.restricted_max_at[kind as usize]);
            px.restricted_max_at[kind as usize] =
                readable.into_iter().chain(kept_max).chain(held).max().unwrap_or(0);
        }
        new.px = Some(px);
        // (7) an owner's allow-override binds only the restriction it answered (M11); while a
        // section keeps its overlay, a target missing from the set is no lift (nothing cleared)
        let held = |kind: u8| match kind {
            BOUND_VENUE => kept(S_VENUES),
            BOUND_FEATURE => kept(S_FEATURES) || kept(S_TAXED) || kept(S_FEE),
            _ => kept(S_RELAYER),
        };
        for b in po.bound.clone() {
            let t = BOUND_KINDS[b.kind as usize % 3];
            let label = format!("{t}:{}", b.index);
            match targets.get(&(b.kind, b.index)) {
                None if b.seq > 0 && !held(b.kind) => {
                    po.set(b.kind, b.index, OVR_PLATFORM);
                    run.rep.cleared.push(label);
                }
                Some(m) if *m > b.seq => {
                    po.set(b.kind, b.index, OVR_PLATFORM);
                    run.rep.superseded.push(label);
                }
                _ => {}
            }
        }
        // an allow-override with no bound answered only a section switch-off (restricted_at_seq
        // 0): any restriction of its target supersedes it, so it can never outlive a later
        // emergency (Nit 4a); the owner can override again, bound to that restriction
        for (kind, index) in targets.keys() {
            let unbound = !po.bound.iter().any(|b| b.kind == *kind && b.index == *index);
            if unbound && po.get(*kind, *index) == OVR_OWNER_ON {
                po.set(*kind, *index, OVR_PLATFORM);
                run.rep.superseded.push(format!("{}:{index}", BOUND_KINDS[*kind as usize % 3]));
            }
        }
    } else {
        // R13: no allocation yet, so the overlay can't be written in place (nor the transition's flags rebuilt)
        vt_new = run.vt.clone();
        let mut seen = BTreeSet::new();
        for (_, name, _) in effs.iter().filter(|(_, _, e)| !e.destructive()) {
            if seen.insert(name.clone()) {
                run.refuse(name, "no_allocation");
            }
        }
    }

    // C70-26: co-signing turned on (a narrowing, applied above) only while the effective set this sync leaves (the
    // overlay's removals and k floor composed) holds at least k keys: else every relayer fire would be refused. It
    // stays off and is refused by name. A switch already on stays on whatever the set (fail closed).
    let on_key = ItemKey::new(S_COSIGN, COSIGN_ON, "");
    let flag_on = |a: &BTreeMap<ItemKey, Val>| a.get(&on_key) == Some(&Val::Flag(true));
    if flag_on(&run.atoms) && !flag_on(&applied_before) {
        let mut pc_after = pc.clone();
        pc_after.set_atoms(&run.atoms, f);
        let px = new.px.clone().unwrap_or_else(|| Px::empty(0));
        let eff = Effective { pc: pc_after, allocated: new.px.is_some(), px, po: po.clone(), vt: None };
        let (keys, k, _) = eff.cosign(f);
        if (keys.len() as u128) < k.max(1) {
            let name = item_name(&on_key);
            run.atoms.remove(&on_key);
            run.rep.applied.retain(|n| *n != name);
            run.refuse(&name, "keys_below_k");
        }
    }

    // write-back. A full sync records the `seq` of each page it read (§2.1: page p lags while `read[p]` is below
    // the factory's `changed[p]`); `pc.seq` moves only when the applied config does. An account with no `pc` yet
    // gets one only for a change of content (the generations and read seqs alone write nothing)
    pc.set_atoms(&run.atoms, f);
    if full {
        // W2c: an overlay page read frozen (§12 answer 5b) is not the factory's current text: its seq stays, so the
        // page still reads as lagging until the current generation's text lands
        let stamped = if frozen { run.read & !OVERLAY_PAGES } else { run.read };
        for pg in (0..N_PAGES).filter(|pg| stamped & (1 << pg) != 0) {
            pc.read[pg] = p.seq;
        }
    }
    (new.vt, new.vt_done, new.plach) = (vt_new, vt_done, run.plach);
    let pc_base = old.pc.clone().unwrap_or_else(|| Pc::compiled(f.creation_fee));
    let mut content = pc.clone();
    (content.read, content.venue_gen, content.relayer_gen) =
        (pc_base.read, pc_base.venue_gen, pc_base.relayer_gen);
    // W2c: an atom is compared as stored (`vrow`): a loaded entry a transition's start turns into an entry in flight
    // (`Val::Old`) is the same row, so which rows a sync loaded never moves `pc.seq`; a completion that turns an
    // unmoved entry into its recovery row changes the table whether or not its row was loaded (`venues_dropped`)
    let stored = |p: &Pc, gen: u32, vt: &Option<Vt>| -> Vec<(ItemKey, VRow)> {
        p.atoms.iter().map(|(k, v)| (k.clone(), vrow(v, gen, vt.as_ref().map(|t| t.from)))).collect()
    };
    let rows_moved = stored(&pc, run.venue_gen, &new.vt) != stored(&pc_base, pc_base.venue_gen, &old.vt);
    content.atoms = vec![];
    let changed = Pc { atoms: vec![], ..pc_base.clone() } != content || rows_moved || run.venues_dropped;
    if changed {
        pc.seq = p.seq;
    }
    if changed || (old.pc.is_some() && pc != pc_base) {
        new.pc = Some(pc);
    }
    new.pq = Pq { v: RECORD_V1, items: pq_new };
    new.po = if old.po.is_some() || po != Po::default() { Some(po) } else { None };
    new.ps = Some(old.ps.unwrap_or(0).max(p.seq));
    let mut rep = run.rep;
    rep.read = if full { run.read } else { 0 };
    rep.refused.splice(0..0, p.refused.iter().cloned());
    (new, rep)
}

const BOUND_KINDS: [&str; 3] = ["venue", "feature", "relayer"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msg::DexKind;
    use crate::Dex;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::testing_env;

    fn test_facts<'a>(base: &'a [Dex], rec: &'a near_sdk::AccountId) -> Facts<'a> {
        Facts { base, creation_fee: 100, creation_recipient: rec }
    }

    fn base_published(seq: u64) -> Published {
        Published {
            seq,
            read: 0,
            hashes: [None; N_PAGES],
            gens: [None; 2],
            venue_gen: None,
            relayer_gen: None,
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
        }
    }

    #[test]
    fn unr_d_23_restrict_only_skips_gen_transitions_and_masks_plach_bits() {
        testing_env!(VMContextBuilder::new().build());
        let base = vec![
            Dex { id: "v2.ref-finance.near".parse().unwrap(), kind: DexKind::RheaClassic },
            Dex { id: "dex.intear.near".parse().unwrap(), kind: DexKind::Plach },
        ];
        let rec: near_sdk::AccountId = "fees.near".parse().unwrap();
        let facts = test_facts(&base, &rec);
        let mut old = Records {
            pc: Some(Pc::compiled(100)),
            pq: Pq::default(),
            pv: Pv::default(),
            px: Some(Px::empty(0)),
            po: Some({
                let mut po = Po::default();
                po.set_relayer(40, OVR_DEVICE_OFF);
                po
            }),
            oa: Oa::default(),
            ps: Some(0),
            own_1c: None,
            own_1c_unreadable: None,
            venues_read: Some(BTreeSet::new()),
            idx_read: (1 << BASE_IDX) | 1,
            idx_gen: Some(1),
            idx_live: Some(1),
            plach: {
                let mut b = [0; OVERLAY_BITS_BYTES];
                b[0] = 1;
                b
            },
            flags: BTreeMap::new(),
            vt: None,
            old_lists: None,
            old_idx: vec![],
            vt_done: None,
        };
        old.flags.insert("plx.near".into(), false);
        let mut p = base_published(2);
        p.read = 1 << PG_OVERLAY;
        p.gens = [Some(1), Some(1)];
        p.venue_gen = Some(1);
        p.restrict = vec![Restrict {
            at: 2,
            name: "restrict:venues:dex.intear.near@2".into(),
            item: RItem::Venue {
                id: "dex.intear.near".into(),
                off: [false; 4],
                max_gas: None,
                leg2_min: None,
                topup_op: None,
                programs_removed: (0..9).map(|i| format!("prog{i}")).collect(),
            },
        }];
        let cx = Ctx {
            now: 1_000,
            facts,
            rl: Default::default(),
            relayer_keys: vec![],
            custom_intents_busy: false,
        };
        let (new, _) = run(&cx, &old, &p, Mode::RestrictOnly("deposit"));
        let pc = new.pc.as_ref().unwrap();
        assert_eq!(pc.venue_gen, 0, "RestrictOnly must not start venue transition");
        assert!(new.vt.is_none(), "RestrictOnly must not create Vt");
        assert_eq!(pc.relayer_gen, 0, "RestrictOnly must not rebase held relayer_gen");
        assert_eq!(new.plach[0] & 1, 1, "mismatched idx_gen must not wipe gen-0 plach bit");
        assert!(
            new.px.as_ref().unwrap().venue_off(BASE_SLOTS, VF_ENABLED),
            "program overflow must still switch off gen-0 Plach overlay slot 0"
        );
    }

    #[test]
    fn unr_d_24_land_venues_refuses_tombstoned_or_occupied_slot() {
        testing_env!(VMContextBuilder::new().build());
        let rec: near_sdk::AccountId = "fees.near".parse().unwrap();
        let facts = test_facts(&[], &rec);
        let mut pc = Pc::compiled(100);
        pc.venue_gen = 1;
        pc.tombstone_venue(0);
        let other = VenueSpec::default_for(DexKind::RheaClassic, Some(1));
        let old0 = VenueSpec::default_for(DexKind::RheaClassic, Some(5));
        let old1 = VenueSpec::default_for(DexKind::RheaClassic, Some(6));
        pc.atoms = vec![
            (ItemKey::new(S_VENUES, 0, "other.near"), Val::Venue(Some(Box::new(other.clone())))),
            (ItemKey::new(S_VENUES, 0, "old0.near"), Val::Old(Box::new(old0.clone()))),
            (ItemKey::new(S_VENUES, 0, "old1.near"), Val::Old(Box::new(old1.clone()))),
        ];
        let old = Records {
            pc: Some(pc),
            pq: Pq::default(),
            pv: Pv::default(),
            px: Some(Px::empty(0)),
            po: None,
            oa: Oa::default(),
            ps: Some(1),
            own_1c: None,
            own_1c_unreadable: None,
            venues_read: Some(
                ["other.near", "old0.near", "old1.near"].into_iter().map(String::from).collect(),
            ),
            idx_read: (1 << BASE_IDX) | 1,
            idx_gen: Some(1),
            idx_live: None,
            plach: [0; OVERLAY_BITS_BYTES],
            flags: BTreeMap::new(),
            vt: Some(Vt {
                v: RECORD_V1,
                from: 0,
                landed: 0,
                moved: [0; OVERLAY_BITS_BYTES],
                off: [0; OVERLAY_SLOTS / 2],
                plach: [0; OVERLAY_BITS_BYTES],
            }),
            old_lists: None,
            old_idx: vec![],
            vt_done: None,
        };
        let mut p = base_published(2);
        p.read = 1 << PG_OVERLAY;
        p.gens = [Some(1), None];
        p.venue_gen = Some(1);
        p.atoms.insert(ItemKey::new(S_VENUES, 0, "other.near"), Val::Venue(Some(Box::new(other))));
        p.atoms.insert(
            ItemKey::new(S_VENUES, 0, "old0.near"),
            Val::Venue(Some(Box::new(VenueSpec::default_for(DexKind::RheaClassic, Some(0))))),
        );
        p.atoms.insert(
            ItemKey::new(S_VENUES, 0, "old1.near"),
            Val::Venue(Some(Box::new(VenueSpec::default_for(DexKind::RheaClassic, Some(1))))),
        );
        let cx = Ctx {
            now: 1_000,
            facts,
            rl: Default::default(),
            relayer_keys: vec![],
            custom_intents_busy: false,
        };
        let (new, rep) = run(&cx, &old, &p, Mode::Full);
        assert!(
            rep.refused.contains(&("venues:old0.near".into(), "index_reused")),
            "tombstoned slot must refuse: {:?}",
            rep.refused
        );
        assert!(
            rep.refused.contains(&("venues:old1.near".into(), "index_reused")),
            "occupied slot must refuse: {:?}",
            rep.refused
        );
        let vt = new.vt.as_ref().unwrap();
        assert!(!vt.moved(5) && !vt.moved(6), "refused entries must stay unmoved");
        let atoms: BTreeMap<_, _> = new.pc.unwrap().atoms.into_iter().collect();
        assert_eq!(atoms.get(&ItemKey::new(S_VENUES, 0, "old0.near")), Some(&Val::Old(Box::new(old0))));
        assert_eq!(atoms.get(&ItemKey::new(S_VENUES, 0, "old1.near")), Some(&Val::Old(Box::new(old1))));
    }

    #[test]
    fn unr_d_43_restrict_only_adopts_uniform_relayer_gen() {
        testing_env!(VMContextBuilder::new().build());
        let rec: near_sdk::AccountId = "fees.near".parse().unwrap();
        let facts = test_facts(&[], &rec);
        let old = Records {
            pc: Some(Pc::compiled(100)),
            pq: Pq::default(),
            pv: Pv::default(),
            px: Some(Px::empty(0)),
            po: None,
            oa: Oa::default(),
            ps: Some(0),
            own_1c: None,
            own_1c_unreadable: None,
            venues_read: None,
            idx_read: 0,
            idx_gen: None,
            idx_live: None,
            plach: [0; OVERLAY_BITS_BYTES],
            flags: BTreeMap::new(),
            vt: None,
            old_lists: None,
            old_idx: vec![],
            vt_done: None,
        };
        let k1 = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".to_string();
        let mut p = base_published(1);
        p.restrict = vec![Restrict {
            at: 1,
            name: "restrict:relayer@1".into(),
            item: RItem::RelayerRefused { key: k1.clone(), idx: 32, gen: 2 },
        }];
        let cx = Ctx {
            now: 1_000,
            facts,
            rl: Default::default(),
            relayer_keys: vec![],
            custom_intents_busy: false,
        };
        let (new, rep) = run(&cx, &old, &p, Mode::RestrictOnly("deposit"));
        assert!(rep.refused.is_empty(), "expected uniform gen adoption: {:?}", rep.refused);
        assert_eq!(new.pc.as_ref().unwrap().relayer_gen, 2);
        assert!(new.px.as_ref().unwrap().key_refused(32));
        assert_eq!(growth(&old, &new), 0, "in-place update must have zero storage growth");

        // Mixed gens without top-level relayer_gen must NOT adopt
        let k2 = "ed25519:CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8".to_string();
        let facts2 = test_facts(&[], &rec);
        let mut p_mixed = base_published(1);
        p_mixed.restrict = vec![
            Restrict {
                at: 1,
                name: "restrict:relayer@1".into(),
                item: RItem::RelayerRefused { key: k1, idx: 32, gen: 1 },
            },
            Restrict {
                at: 1,
                name: "restrict:relayer@1".into(),
                item: RItem::RelayerRefused { key: k2, idx: 33, gen: 2 },
            },
        ];
        let cx2 = Ctx {
            now: 1_000,
            facts: facts2,
            rl: Default::default(),
            relayer_keys: vec![],
            custom_intents_busy: false,
        };
        let (new2, rep2) = run(&cx2, &old, &p_mixed, Mode::RestrictOnly("deposit"));
        assert_eq!(new2.pc.as_ref().unwrap().relayer_gen, 0);
        assert_eq!(rep2.refused.len(), 2);
    }

    #[test]
    fn unr_f_09_cosign_index_precedence() {
        testing_env!(VMContextBuilder::new().build());
        let rec: near_sdk::AccountId = "fees.near".parse().unwrap();
        let facts = test_facts(&[], &rec);
        let old = Records {
            pc: Some(Pc::compiled(100)),
            pq: Pq::default(),
            pv: Pv::default(),
            px: Some(Px::empty(0)),
            po: None,
            oa: Oa::default(),
            ps: Some(0),
            own_1c: None,
            own_1c_unreadable: None,
            venues_read: None,
            idx_read: 0,
            idx_gen: None,
            idx_live: None,
            plach: [0; OVERLAY_BITS_BYTES],
            flags: BTreeMap::new(),
            vt: None,
            old_lists: None,
            old_idx: vec![],
            vt_done: None,
        };
        let p = base_published(1);
        let cx = Ctx {
            now: 1_000,
            facts,
            rl: Default::default(),
            relayer_keys: vec![],
            custom_intents_busy: false,
        };
        let k0 = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp";
        let k1 = "ed25519:CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8";
        let compiled = [k0];
        let mut r = Run {
            cx: &cx,
            p: &p,
            old: &old,
            atoms: BTreeMap::new(),
            rep: Report::default(),
            keep: 0,
            keep_at: [u64::MAX; N_SECTIONS],
            keep_max_at: [0; N_SECTIONS],
            was: [0; KEY_BITS_BYTES],
            read: 0,
            pub_atoms: BTreeMap::new(),
            rl: Default::default(),
            venue_gen: 0,
            relayer_gen: 0,
            vt: None,
            plach: [0; OVERLAY_BITS_BYTES],
            venues_dropped: false,
        };
        let ik0 = ItemKey::new(S_COSIGN, COSIGN_KEY, k0);
        let ik1 = ItemKey::new(S_COSIGN, COSIGN_KEY, k1);

        // 1. Default compiled key (absent from self.atoms) beats conflicting pub_atoms.
        r.pub_atoms.insert(ik0.clone(), Val::Key(Some(17)));
        assert_eq!(r.cosign_index_with(k0, &compiled), Some(0));

        // 2. Explicitly applied slot in self.atoms wins over compiled index and pub_atoms.
        r.atoms.insert(ik0.clone(), Val::Key(Some(17)));
        assert_eq!(r.cosign_index_with(k0, &compiled), Some(17));

        // 3. Explicitly removed compiled key (Val::Key(None)) STILL resolves to its permanent compiled slot
        //    so a later restriction carrying a spoofed idx can never target an unrelated key slot.
        r.atoms.insert(ik0.clone(), Val::Key(None));
        assert_eq!(r.cosign_index_with(k0, &compiled), Some(0));
        r.pub_atoms.remove(&ik0);
        assert_eq!(r.cosign_index_with(k0, &compiled), Some(0));

        // 4. Non-compiled key resolves via self.atoms then pub_atoms.
        r.pub_atoms.insert(ik1.clone(), Val::Key(Some(16)));
        assert_eq!(r.cosign_index_with(k1, &compiled), Some(16));
        r.atoms.insert(ik1.clone(), Val::Key(Some(18)));
        assert_eq!(r.cosign_index_with(k1, &compiled), Some(18));
    }
}
