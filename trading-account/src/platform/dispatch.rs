//! The effective config at dispatch time (WP5 5d; plan §3.3-§3.5, §5.15 CS-I5). One read of `pc`,
//! `px` and `po` per call, and every check placement, trades and fires make against it. Callbacks
//! never plan from it: they keep the rows frozen at dispatch (5e); their send steps only re-check
//! a row's `enabled` (`live_enabled`).
//!
//! The venue table here is the one `get_effective_venues()` returns, row for row: the fire path
//! looks a venue up in it and checks the row's flags, and the view prints the same rows (plan
//! §5.15 CS-I5: the off-chain term function searches `dexes ∩ these venues` at the fire's block).
//! 5e: the table holds every base entry and every overlay entry this code can dispatch
//! (`overlay_dispatchable`); the planning code resolves venues against exactly these rows
//! (`Dispatch::allow`), and the callbacks keep the rows their dispatch resolved (`Frozen`). An
//! overlay entry left out is in no row and resolves as an unknown venue (`E_BAD_DEX`). 5e review
//! M2: a removed overlay entry stays as a recovery-only row (every flag off), so recovery resolves
//! it and every use that needs a flag is refused by name (`E_VENUE_OFF`).
use super::effective::Effective;
use super::model::*;
use super::records::*;
use crate::msg::DexKind;
use crate::venues::{FactoryPad, Frozen};
use crate::Dex;
use near_sdk::{AccountId, PublicKey};
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;

/// v1.7 (WP5b, Q-H): two overlay rows both claim the venue (`E_VENUE_OVERLAP:<venue>`); a swap through it fails
/// closed and nothing moves. A tolerant reader reads it as the venue off.
pub const E_VENUE_OVERLAP: &str = "E_VENUE_OVERLAP";

#[cfg(test)]
thread_local! {
    /// W5 (test only): the work a call does, `[resolve calls, resolve runs, venue row reads, parent flag reads]`.
    static COUNTS: std::cell::Cell<[u32; 4]> = const { std::cell::Cell::new([0; 4]) };
}

#[cfg(test)]
fn count(i: usize) {
    COUNTS.with(|c| {
        let mut a = c.get();
        a[i] += 1;
        c.set(a)
    })
}

/// W5 (test only): the counts since the last take, reset.
#[cfg(test)]
pub fn take_counts() -> [u32; 4] {
    COUNTS.with(|c| c.replace([0; 4]))
}

/// Q-H: two overlay rows claim the venue (`Dispatch::resolve`), carrying the claimants, older first by `age` (the
/// first is the row 2094835c2's `table` kept, where it kept one; a label row a base exact row sits under is never a
/// claimant: base wins). Recovery reads them all (`Lenient`), and each op takes the first of its own kind.
#[derive(Clone, Debug, PartialEq)]
pub struct Overlap(pub Vec<DVenue>);

/// What a dispatch puts a venue to (plan §3.4: `enabled` for any use, `orderable` for a new order,
/// `chain_leg` for a Chain or continuation leg, `relayer` for a relayer fire through it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Use {
    pub relayer: bool,
    pub chain_leg: bool,
    pub new_order: bool,
}

impl Use {
    pub const TRADE: Use = Use { relayer: false, chain_leg: false, new_order: false };
    pub fn fire(relayer: bool) -> Use {
        Use { relayer, ..Use::TRADE }
    }
    pub fn leg(relayer: bool) -> Use {
        Use { relayer, chain_leg: true, new_order: false }
    }
    pub fn order(chain_leg: bool) -> Use {
        Use { relayer: false, chain_leg, new_order: true }
    }
}

/// One row of the dispatch venue table: a table entry, its family and its effective spec (patches,
/// the overlay and the owner and device overrides applied).
#[derive(Clone, Debug, PartialEq)]
pub struct DVenue {
    pub id: String,
    pub index: usize,
    pub spec: VenueSpec,
    /// 5e review M2: a removed overlay entry's recovery-only row.
    pub gone: bool,
}

impl DVenue {
    /// Factory entries (Shards, token-held curves) name the factory; their venue is any token one
    /// label under it. Every other family names the venue itself.
    pub fn by_label(&self) -> bool {
        label_family(self.spec.family)
    }

    /// `venue` is this row's: its id (exact families) or a token one label under it (label
    /// families).
    pub fn matches(&self, venue: &str) -> bool {
        if self.by_label() {
            one_label_under(&self.id, venue)
        } else {
            self.id == venue
        }
    }

    /// v1.7 (WP5 5e): the row as a callback keeps it (plan §3.3): the entry, its family and an
    /// overlay entry's planning data.
    pub fn frozen(&self) -> Option<Frozen> {
        Some(Frozen {
            id: self.id.parse().ok()?,
            family: self.spec.family,
            quote: self.spec.quote.clone(),
            token_rule: self.spec.token_rule.clone(),
        })
    }

    /// An overlay entry (index >= 32): its callbacks name it by id, never by index (plan §3.3).
    pub fn overlay(&self) -> bool {
        self.index >= BASE_SLOTS
    }

    /// The first flag a use needs that this row has off, in the order the error names it.
    pub fn off_for(&self, u: Use) -> Option<&'static str> {
        let s = &self.spec;
        if !s.enabled {
            Some("enabled")
        } else if u.new_order && !s.orderable {
            Some("orderable")
        } else if u.chain_leg && !s.chain_leg {
            Some("chain_leg")
        } else if u.relayer && !s.relayer {
            Some("relayer")
        } else {
            None
        }
    }
}

/// The refusal a dispatch logs and panics with when a venue is off for its use (requirement B):
/// `E_VENUE_OFF:<venue>:<flag>`, `venue` as the op names it (the account in the order's `dexes`),
/// `flag` one of `enabled`, `orderable`, `chain_leg`, `relayer`. A venue a factory row matches by
/// label (a Shards token, a token-held curve) adds the row: `E_VENUE_OFF:<token>:<flag>:<row>`,
/// the id `config_synced.venues_off` names (review nit 4). Stable: the executor and the engine
/// match it to tell the user (E8, V13) or route through another of the order's venues.
pub fn venue_off(venue: &str, flag: &str, r: &DVenue) -> String {
    if r.by_label() {
        format!("E_VENUE_OFF:{venue}:{flag}:{}", r.id)
    } else {
        format!("E_VENUE_OFF:{venue}:{flag}")
    }
}

/// The effective config as one call reads it. WP5b (docs/contracts/ta-170-wp5b-layout.md §3): `load` reads `pc`
/// (fixed), `px`, `po` and `rl`; a venue's rows are read when a call names it (`resolve`, memoized per call), and the
/// relayer set, the co-signing policy and the taxed list on first use, each from its own record.
pub struct Dispatch {
    /// `pc` (fixed, with its limit and feature atoms), `px`, `po`.
    pub eff: Effective,
    /// The base table (STATE's allowlist, its first `BASE_SLOTS` rows), in memory.
    base: Vec<Dex>,
    creation_fee: u16,
    recipient: AccountId,
    /// The 15 limits (v1.7 C70-40: 13 + builder_max_fee, max_builders): applied, lowered by the overlay (plan §3.5).
    pub limits: [u128; N_LIMITS],
    /// The feature bits on (bit = `F_*`): applied AND not restricted, the owner's override winning.
    pub features: u32,
    /// `rl`: the slots of the relayer keys this account installed (the 5c duty).
    pub rl: super::roles::Rl,
    pub now: u64,
    /// A tolerant reader (Q-H): a record this code can't read, or a venue two overlay rows claim, reads as the venue
    /// off (a base row with every flag off, an overlay row absent), never a panic.
    tolerant: bool,
    /// `snapshot`'s table (`update_order(["*"])`, W2c ruling 6): the parent row of a venue with an exact overlay row
    /// and the parent flag of a label row are not read (invariants I1, I2: `resolve_now`, `flag`), so its gas does not
    /// grow with the live rows. Every other reader reads them (the fire path stays exact).
    snap: bool,
    rows: RefCell<BTreeMap<String, Result<Option<Val>, ()>>>,
    /// W2c: the venue generation transition (`Rk::Vt`), read once, when a row of an older generation is read (its
    /// entries in flight are live there) or the table is enumerated; `eff.vt` holds it once read.
    vt: OnceCell<Option<Vt>>,
    flags: RefCell<BTreeMap<String, bool>>,
    /// `resolve`'s answer per venue (W5): a pure function of `base`, `eff` and the memoized rows and flags, so one
    /// run a venue a call, whichever check asks (`update_order`'s `["*"]` asks four per venue).
    resolved: RefCell<BTreeMap<String, Result<Vec<DVenue>, Overlap>>>,
    sections: RefCell<BTreeMap<u8, Vec<(ItemKey, Val)>>>,
    /// The ids each overlay page index lists in this generation (`enumerate`), read once per call.
    pages: OnceCell<Vec<Vec<String>>>,
    taxed: OnceCell<Vec<(String, u8, u8)>>,
    relayer: OnceCell<Vec<(u8, String)>>,
    cosign: OnceCell<CosignPolicy>,
    /// W2b tripwire (tests): the platform saves before this dispatch loaded (`fresh`).
    #[cfg(test)]
    saves: u64,
}

/// The effective co-signing policy of the relayer role, for WP1's check (CS1-CS5, CS23-CS24):
/// `on` = the platform's switch (`cosign.relayer.on`, off by default; C70-26: no owner or device door); the watcher keys
/// `(index, ed25519 key)` with the overlay's removals applied, the threshold `k` (raised by a
/// restriction, never lowered by one) and `max_age` in blocks. Fewer than `k` keys = every relayer
/// fire fails closed (k is never lowered automatically). No check reads it in 5d.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CosignPolicy {
    pub on: bool,
    pub keys: Vec<(u8, String)>,
    pub k: u128,
    pub max_age: u128,
}

/// `pc` (fixed), `px` and `po` as an `Effective` (absent = the compiled defaults).
fn eff_of(pc: Option<Pc>, px: Option<Px>, po: Option<Po>, creation_fee: u16) -> Effective {
    Effective {
        pc: pc.unwrap_or_else(|| Pc::compiled(creation_fee)),
        allocated: px.is_some(),
        px: px.unwrap_or_else(|| Px::empty(0)),
        po: po.unwrap_or_default(),
        vt: None,
    }
}

impl Dispatch {
    /// Reads `pc`, `px`, `po` and `rl` (absent = the compiled defaults). A record this code can't read
    /// (a later layout after a downgrade) fails closed: `E_STATE`, and nothing is dispatched.
    pub fn load(base: &[Dex], creation_fee: u16, creation_recipient: &AccountId, now: u64) -> Self {
        fn get<T>(r: Result<T, &'static str>) -> T {
            r.unwrap_or_else(|_| crate::fail("E_STATE"))
        }
        let eff = eff_of(get(super::read_pc()), get(super::read(K_PX)), get(super::read(K_PO)), creation_fee);
        Self::of(eff, base, creation_fee, creation_recipient, now, super::roles::load_rl(), false)
    }

    /// `load` for a tolerant reader (Q-H; `run`'s recovery-only table, `key_refused`): None when `pc`, `px` or `po`
    /// can't be read.
    pub fn load_tolerant(base: &[Dex], creation_fee: u16, recipient: &AccountId, now: u64) -> Option<Self> {
        let eff =
            eff_of(super::read_pc().ok()?, super::read(K_PX).ok()?, super::read(K_PO).ok()?, creation_fee);
        Some(Self::of(eff, base, creation_fee, recipient, now, super::roles::load_rl(), true))
    }

    /// Lightweight tolerant load for `send_ok` / `live_enabled`: only resolves venue rows, so it skips the unused
    /// `rl` storage read and limit/feature array materialization.
    pub fn load_tolerant_venues(base: &[Dex], creation_fee: u16, recipient: &AccountId, now: u64) -> Option<Self> {
        let eff =
            eff_of(super::read_pc().ok()?, super::read(K_PX).ok()?, super::read(K_PO).ok()?, creation_fee);
        let base: Vec<Dex> = base.iter().take(BASE_SLOTS).cloned().collect();
        Some(Dispatch {
            eff,
            base,
            creation_fee,
            recipient: recipient.clone(),
            limits: [0; N_LIMITS],
            features: 0,
            rl: super::roles::Rl::default(),
            now,
            tolerant: true,
            snap: false,
            rows: RefCell::default(),
            vt: OnceCell::new(),
            flags: RefCell::default(),
            resolved: RefCell::default(),
            sections: RefCell::default(),
            pages: OnceCell::new(),
            taxed: OnceCell::new(),
            relayer: OnceCell::new(),
            cosign: OnceCell::new(),
            #[cfg(test)]
            saves: super::saves(),
        })
    }

    fn of(
        eff: Effective,
        base: &[Dex],
        creation_fee: u16,
        recipient: &AccountId,
        now: u64,
        rl: super::roles::Rl,
        tolerant: bool,
    ) -> Self {
        let base: Vec<Dex> = base.iter().take(BASE_SLOTS).cloned().collect();
        let f = Facts { base: &base, creation_fee, creation_recipient: recipient };
        let limits = core::array::from_fn(|i| eff.limit(i, &f));
        let features =
            (0..FEATURES.len() as u8).filter(|b| eff.feature_on(*b, &f)).fold(0, |m, b| m | 1 << b);
        Dispatch {
            eff,
            base,
            creation_fee,
            recipient: recipient.clone(),
            limits,
            features,
            rl,
            now,
            tolerant,
            snap: false,
            rows: RefCell::default(),
            vt: OnceCell::new(),
            flags: RefCell::default(),
            resolved: RefCell::default(),
            sections: RefCell::default(),
            pages: OnceCell::new(),
            taxed: OnceCell::new(),
            relayer: OnceCell::new(),
            cosign: OnceCell::new(),
            #[cfg(test)]
            saves: super::saves(),
        }
    }

    /// WP5b W2b (CTO 24 Nov 16:33Z): this dispatch's table for `update_order(["*"])`, from the 9 page indices alone:
    /// each listed id's row is the one its index carries (`Snap`), and a base entry the base index doesn't list has
    /// none (every stored base row is listed there, `Records::encoded`). Any other id (an order's token, a parent no
    /// index lists: an older generation's recovery row) is read by its id as ever, and `px`, `po` and the parent flags
    /// are this dispatch's. Its rows carry only what that rule reads (`Snap::val`): it is never planned against.
    pub(crate) fn snapshot(&self) -> Dispatch {
        let gen = self.eff.pc.venue_gen;
        let mut rows: BTreeMap<String, Result<Option<Val>, ()>> =
            self.base.iter().map(|d| (d.id.to_string(), Ok(None))).collect();
        let mut pages = vec![];
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..=BASE_IDX {
            let listed = super::read_index_rows(i, gen).unwrap_or_else(|_| crate::fail("E_STATE"));
            let ids: Vec<String> = listed.iter().map(|(id, _)| id.clone()).collect();
            seen.extend(ids.iter().cloned());
            rows.extend(listed.into_iter().map(|(id, s)| (id, Ok(Some(s.val(gen))))));
            if i < BASE_IDX {
                pages.push(ids);
            }
        }
        // W2c: the generation in flight's rows, from its own page indices (its entries live there: `Val::Old`).
        // UNR-D-25: skip any id already listed in current-gen rows so an old-gen Gone row never overwrites it.
        if let Some(t) = self.vt() {
            let listed: Vec<_> = super::read_old_lists(t)
                .unwrap_or_else(|_| crate::fail("E_STATE"))
                .into_iter()
                .filter(|(id, _)| !seen.contains(id))
                .collect();
            pages.push(listed.iter().map(|(id, _)| id.clone()).collect());
            rows.extend(listed.into_iter().map(|(id, s)| (id, Ok(Some(s.old_val(t.from))))));
        }
        Dispatch {
            eff: self.eff.clone(),
            base: self.base.clone(),
            creation_fee: self.creation_fee,
            recipient: self.recipient.clone(),
            limits: self.limits,
            features: self.features,
            rl: self.rl.clone(),
            now: self.now,
            tolerant: self.tolerant,
            snap: true,
            rows: RefCell::new(rows),
            vt: OnceCell::from(self.vt().cloned()),
            flags: RefCell::new(self.flags.borrow().clone()),
            resolved: RefCell::default(),
            sections: RefCell::default(),
            pages: OnceCell::from(pages),
            taxed: OnceCell::new(),
            relayer: OnceCell::new(),
            cosign: OnceCell::new(),
            #[cfg(test)]
            saves: self.saves,
        }
    }

    fn facts(&self) -> Facts<'_> {
        Facts { base: &self.base, creation_fee: self.creation_fee, creation_recipient: &self.recipient }
    }

    /// A section's applied atoms (`records::PAGED_SECTIONS` or the relayer pages), read once per call.
    fn section(&self, s: u8) -> Vec<(ItemKey, Val)> {
        if let Some(a) = self.sections.borrow().get(&s) {
            return a.clone();
        }
        let a = match super::read_section(s) {
            Ok(a) => a,
            Err(_) if self.tolerant => vec![],
            Err(_) => crate::fail("E_STATE"),
        };
        self.sections.borrow_mut().insert(s, a.clone());
        a
    }

    /// The effective config with `ss`'s atoms read.
    fn with(&self, ss: &[u8]) -> Effective {
        let mut e = self.eff.clone();
        for s in ss {
            e.pc.atoms.extend(self.section(*s));
        }
        e
    }

    /// The taxed templates `(suffix, view kind, view gas)`: compiled + applied + the overlay's additions, view gas the
    /// max where they overlap (plan §3.5 `taxed`).
    pub fn taxed(&self) -> &[(String, u8, u8)] {
        self.taxed.get_or_init(|| self.with(&[S_TAXED]).taxed(&self.facts()))
    }

    /// A relayer key's platform slot: the one `rl` recorded when this account installed it, else
    /// its slot in the platform's list now (compiled or an applied addition). None = a key the owner
    /// chose outside the list (no platform refusal reaches it, as 1.6.0).
    pub fn key_slot(&self, key: &PublicKey) -> Option<u8> {
        self.rl
            .slot(super::roles::ROLE_RELAYER_ID, key)
            .or_else(|| super::roles::listed_slot(&self.section(S_RELAYER), &String::from(key)))
    }

    /// A relayer fire's key is refused: the platform refused its slot and the owner didn't allow it,
    /// or the owner or a device switched it off (plan §3.5 `relayer`, R3). Contract-side only:
    /// nothing is deleted, and after a lift the same key fires again.
    pub fn key_refused(&self, key: &PublicKey) -> bool {
        self.key_slot(key).is_some_and(|s| self.eff.key_refused(s as usize))
    }

    /// O-09's "from was listed" for RotateAutomation (WP6), by slot: a compiled key, or one whose
    /// addition this account ever applied (the append-only memory in `pc`).
    pub fn was_listed(&self, key: &PublicKey) -> bool {
        self.key_slot(key).is_some_and(|s| self.eff.relayer_slot_was_listed(s))
    }

    /// The relayer key set approved now (WP6's RotateAutomation "to" reads it).
    /// The relayer key set approved now: compiled + applied additions, minus refusals, the owner's relayer override
    /// winning (plan §3.5 `relayer`): `(slot, key)`.
    pub fn relayer_set(&self) -> Vec<(u8, String)> {
        self.relayer.get_or_init(|| self.relayer_set_with(&COMPILED_RELAYER_KEYS)).clone()
    }

    pub(crate) fn relayer_set_with(&self, compiled: &[&str]) -> Vec<(u8, String)> {
        let mut relayer: Vec<(u8, String)> =
            compiled.iter().enumerate().map(|(i, k)| (i as u8, k.to_string())).collect();
        relayer.extend(self.section(S_RELAYER).into_iter().filter_map(|(k, v)| match v {
            Val::Key(Some(i)) if k.field == RELAYER_ADD => Some((i, k.key)),
            _ => None,
        }));
        relayer.retain(|(i, _)| !self.eff.key_refused(*i as usize));
        relayer
    }

    /// The co-signing policy WP1's check reads (the relayer role's, plan §5.15 "Configuration, no lock-in").
    pub fn cosign_policy(&self) -> CosignPolicy {
        self.cosign
            .get_or_init(|| {
                let (e, f) = (self.with(&[S_COSIGN]), self.facts());
                let (keys, k, max_age) = e.cosign(&f);
                CosignPolicy { on: e.cosign_on(&f), keys, k, max_age }
            })
            .clone()
    }

    /// The tax gate of an order fire whose output `out` is under an effective taxed template, at
    /// that template's view gas (venues/tax.rs). A token two view kinds name would need both
    /// checks: refused `E_TAX_AMBIGUOUS:<token>` (fails closed; the callback reads one view, 5e).
    pub fn tax_gate(
        &self,
        out: &str,
        dex: &str,
        floor: u128,
        min_out: u128,
    ) -> Option<crate::venues::tax::Gate> {
        crate::venues::tax::gate_in(out, dex, floor, min_out, self.taxed())
            .unwrap_or_else(|e| crate::fail(&format!("{e}:{out}")))
    }

    /// The fee a dispatch reserves and computes (plan §3.5 `fee`): the applied fee (a fee
    /// restriction writes the lowered fee there; a raise waits 30 days) lowered by every live
    /// per-account fee record until its `until_ns`. Default: the creation fee (1.6.0).
    pub fn fee_bps(&self) -> u16 {
        self.eff.fee_bps(self.now)
    }

    /// A feature bit (plan §3.5 `features`; `F_*`) is on. Unknown bits are never asked (K2).
    pub fn feature(&self, bit: u8) -> bool {
        self.features & (1 << bit) != 0
    }

    /// A new entry on a feature's code path (a feature off gates only new entries: continuations,
    /// refund pulls, settles and recovery never ask): `E_FEATURE_OFF:<NAME>` when it is off, so the
    /// executor tells the user once (E8, C5) and the owner can override it.
    pub fn require(&self, bit: u8) {
        if !self.feature(bit) {
            crate::fail(&format!("E_FEATURE_OFF:{}", FEATURES[bit as usize]));
        }
    }

    /// A limit (plan §3.5): the applied value (else its default) lowered by the overlay. The one
    /// accessor every limit check reads, grandfathered (placement or entry) and live (every fire).
    pub fn limit(&self, i: usize) -> u128 {
        self.limits[i]
    }

    /// `max_open_orders` (grandfathered): O-08 / C70-29, default 256, floor 64 (1.6.0), ceiling 1,024.
    pub fn max_open_orders(&self) -> usize {
        usize::try_from(self.limit(L_MAX_OPEN_ORDERS)).unwrap_or(usize::MAX)
    }

    /// `max_trigger_meta` in bytes (grandfathered): O-07, default 512, floor 256 (1.6.0), ceiling
    /// 1,024.
    pub fn max_trigger_meta(&self) -> usize {
        usize::try_from(self.limit(L_MAX_TRIGGER_META)).unwrap_or(usize::MAX)
    }

    /// A venue's row as this account holds it (`records::live_val`), read once per call (`Err` = unreadable: a strict
    /// reader fails closed `E_STATE`).
    fn row_val(&self, id: &str) -> Result<Option<Val>, ()> {
        if let Some(v) = self.rows.borrow().get(id) {
            return v.clone();
        }
        #[cfg(test)]
        count(2);
        let v = match super::read_vrow(id) {
            Ok(r) => Ok(r.map(|r| live_val(r, self.eff.pc.venue_gen, || self.vt().cloned()))),
            Err(_) if self.tolerant => Err(()),
            Err(_) => crate::fail("E_STATE"),
        };
        self.rows.borrow_mut().insert(id.to_string(), v.clone());
        v
    }

    /// W2c: the venue generation transition in flight, read once (an unreadable one: a strict reader fails closed, a
    /// tolerant one reads none, so an entry in flight reads as its recovery row there).
    fn vt(&self) -> Option<&Vt> {
        self.vt
            .get_or_init(|| match super::read::<Vt>(K_VT) {
                Ok(t) => t,
                Err(_) if self.tolerant => None,
                Err(_) => crate::fail("E_STATE"),
            })
            .as_ref()
    }

    /// A parent's flag (`records::Rk::Flag`): an exact overlay row one label under it was applied.
    fn flag(&self, parent: &str) -> bool {
        if let Some(b) = self.flags.borrow().get(parent) {
            return *b;
        }
        // I2 (W2c ruling 6): every caller asks for a label row's own id, and a label row never sits under its id's
        // flag: a label entry over a set flag is refused (`machine::overlaps_older`), and an exact entry under an
        // applied label row (a recovery row included) is refused, so the flag is never set below one. `snapshot`
        // reads it as unset; an injected state that breaks it is refused at fire time by the exact readers
        if self.snap {
            return false;
        }
        #[cfg(test)]
        count(3);
        let b = near_sdk::env::storage_has_key(&rkey(Rk::Flag(parent)));
        self.flags.borrow_mut().insert(parent.to_string(), b);
        b
    }

    /// A base entry's row (a row that can't be read, in a tolerant reader: every flag off).
    fn base_row(&self, i: usize, d: &Dex) -> DVenue {
        let f = self.facts();
        let spec = match self.row_val(d.id.as_str()) {
            Ok(v) => self.eff.base_spec(i, d, v, &f),
            Err(()) => {
                let mut s = VenueSpec::default_for(d.kind, None);
                (s.enabled, s.orderable, s.chain_leg, s.relayer) = (false, false, false, false);
                s
            }
        };
        DVenue { id: d.id.to_string(), index: i, spec, gone: false }
    }

    /// The overlay row at `id` this code plans (`overlay_plannable`), if any (one that can't be read, in a tolerant
    /// reader: none).
    fn overlay(&self, id: &str) -> Option<DVenue> {
        if self.base.iter().any(|d| d.id.as_str() == id) {
            return None;
        }
        let v = self.row_val(id).ok()??;
        let vt = if matches!(v, Val::Old(_)) { self.vt() } else { None };
        let (index, spec, gone) = self.eff.overlay_row_in(vt, &v)?;
        overlay_plannable(id, &spec).then(|| DVenue { id: id.to_string(), index, spec, gone })
    }

    /// The rows `venue` resolves to, in table order: the base rows it matches, then the one overlay row that claims
    /// it (WP5b §3 lookup rule: its exact row, its one-label parent's row, that parent's flag). Base rows win, as
    /// 1.6.0: an overlay exact row under a base label row, and an overlay label row over a base exact row under it,
    /// are no rows. `Err` (Q-H): two overlay rows claim the venue (its exact row and its parent's label row, or the
    /// label row and an exact row under it, `flag`), carrying the venue's claimants (its exact row, its parent's label
    /// row), older first (no base row matches such a venue: a base exact row at it, or a base label row over it,
    /// leaves no overlay claimant to overlap).
    pub fn resolve(&self, venue: &str) -> Result<Vec<DVenue>, Overlap> {
        #[cfg(test)]
        count(0);
        #[cfg(test)]
        self.fresh();
        if let Some(r) = self.resolved.borrow().get(venue) {
            return r.clone();
        }
        let r = self.resolve_now(venue);
        self.resolved.borrow_mut().insert(venue.to_string(), r.clone());
        r
    }

    /// W2b tripwire (CTO 24 Nov 16:33Z, review point c): this dispatch's memos (rows, flags, `resolve`'s answers, the
    /// page indices) and its `eff` are a call's reads, so no platform save may come between its load and a read of it.
    /// No path does (every writer, `save`'s callers, holds no dispatch across it); a future one fails every test that
    /// runs it.
    #[cfg(test)]
    fn fresh(&self) {
        assert_eq!(
            self.saves,
            super::saves(),
            "W2b tripwire: a dispatch read after a platform save (a stale memo)"
        );
    }

    /// `resolve`'s rules, run once a venue a call.
    fn resolve_now(&self, venue: &str) -> Result<Vec<DVenue>, Overlap> {
        self.resolve_with(venue, self.overlay(venue))
    }

    /// `resolve_now` with `own`, the venue's own overlay row (`overlay(venue)`), read by the caller.
    fn resolve_with(&self, venue: &str, own: Option<DVenue>) -> Result<Vec<DVenue>, Overlap> {
        #[cfg(test)]
        count(1);
        let mut out: Vec<DVenue> = vec![];
        for (i, d) in self.base.iter().enumerate() {
            let m = if label_family(d.kind) { one_label_under(d.id.as_str(), venue) } else { d.id == venue };
            if m {
                out.push(self.base_row(i, d));
            }
        }
        let parent = label_parent(venue);
        let base_label = |p: &str| self.base.iter().any(|d| label_family(d.kind) && d.id == p);
        let base_under = |p: &str| {
            self.base.iter().any(|d| !label_family(d.kind) && label_parent(d.id.as_str()) == Some(p))
        };
        let e = own.filter(|r| !label_family(r.spec.family) && !parent.is_some_and(base_label));
        // W2b: the parent's row is read only where it can change the answer: a top-level parent holds no label row this
        // code plans (`overlay_plannable`), and with no exact overlay row and a base exact row under the parent, a label
        // row there is base-won and the answer is the base rows either way (the last arm)
        // I1 (W2c ruling 6): an exact overlay row never sits under a label row (live or recovery): an exact entry
        // under one is refused (`machine::overlaps_older` reads the parent by id), a label entry over an applied
        // exact row is refused by its flag. So `snapshot` doesn't read the parent of a venue with an exact row (the
        // answer is that row either way); an injected state that breaks it is refused at fire time by the exact readers
        let l = parent
            .filter(|_| !(self.snap && e.is_some()))
            .filter(|&p| p.contains('.') && (e.is_some() || !base_under(p)))
            .and_then(|p| self.overlay(p))
            .filter(|r| label_family(r.spec.family));
        let base_wins = l.as_ref().is_some_and(|r| base_under(&r.id));
        match (e, l) {
            (Some(e), Some(_)) if base_wins => Err(Overlap(vec![e])),
            (Some(e), Some(l)) if age(&e) < age(&l) => Err(Overlap(vec![e, l])),
            (Some(e), Some(l)) => Err(Overlap(vec![l, e])),
            (None, Some(l)) if !base_wins && self.flag(&l.id) => Err(Overlap(vec![l])),
            (None, Some(l)) if !base_wins => {
                out.push(l);
                Ok(out)
            }
            (e, _) => {
                out.extend(e);
                Ok(out)
            }
        }
    }

    /// `resolve`, a strict reader refusing an overlap by name (`E_VENUE_OVERLAP:<venue>`, swap paths), a tolerant one
    /// reading it as no row (the venue off).
    fn rows_of(&self, venue: &str) -> Vec<DVenue> {
        match self.resolve(venue) {
            Ok(r) => r,
            Err(_) if self.tolerant => vec![],
            Err(_) => crate::fail(&format!("{E_VENUE_OVERLAP}:{venue}")),
        }
    }

    /// The row a venue account resolves to: an exact entry first (as `dex_kind` resolves), else a factory entry it
    /// is one label under. None = not in the table (the planning code has already refused it `E_BAD_DEX`).
    pub fn row(&self, venue: &str) -> Option<DVenue> {
        venue.parse::<AccountId>().ok()?;
        let rows = self.rows_of(venue);
        let exact = rows.iter().position(|r| !r.by_label() && r.id == venue);
        let i = exact.or_else(|| rows.iter().position(|r| r.matches(venue)))?;
        rows.into_iter().nth(i)
    }

    /// v1.7 (WP5 5e): the row `venue` resolves to, as its callbacks keep it.
    pub fn frozen(&self, venue: &str) -> Option<Frozen> {
        self.row(venue).and_then(|r| r.frozen())
    }

    /// The dispatch-time venue check (plan §3.4): the venue's row has every flag `u` needs.
    pub fn check(&self, venue: &str, u: Use) -> Result<DVenue, String> {
        let r = self.row(venue).ok_or_else(|| "E_BAD_DEX".to_string())?;
        match r.off_for(u) {
            Some(flag) => Err(venue_off(venue, flag, &r)),
            None => Ok(r),
        }
    }

    /// `check`, panicking with the named refusal.
    pub fn venue(&self, venue: &str, u: Use) -> DVenue {
        self.check(venue, u).unwrap_or_else(|e| crate::fail(&e))
    }

    /// The overlay row at `id` as a row of the table (`get_effective_venues`, `update_order`'s `["*"]`): a label row
    /// when no base exact row and no exact overlay row sits under it, an exact row when its venue resolves to it.
    pub fn kept(&self, id: &str) -> Option<DVenue> {
        let r = self.overlay(id)?;
        if label_family(r.spec.family) {
            let under =
                self.base.iter().any(|d| !label_family(d.kind) && label_parent(d.id.as_str()) == Some(id));
            return (!under && !self.flag(id)).then_some(r);
        }
        // W2c ruling 6 (the `["*"]` gas, I1): in `snapshot` `resolve_with` reads no label row over an exact row, so its
        // answer at `id` is the row itself unless a base label row over it wins (its `e`); answered here, with no
        // walk of the base rows per row
        if self.snap {
            let won =
                label_parent(id).is_some_and(|p| self.base.iter().any(|d| label_family(d.kind) && d.id == p));
            return (!won).then_some(r);
        }
        let i = r.index;
        let find = |rows: Vec<DVenue>| rows.into_iter().find(|x| x.id == id && x.index == i);
        if let Some(rows) = self.resolved.borrow().get(id) {
            return find(rows.clone().ok()?);
        }
        // W2c ruling 6 (the `["*"]` gas): `resolve`'s run on the row just read, not memoized (`update::wildcard`
        // answers an exact row of the table from that row), so its row isn't composed and copied again
        #[cfg(test)]
        {
            count(0);
            self.fresh();
        }
        find(self.resolve_with(id, Some(r)).ok()?)
    }

    /// The table this account enumerates (`get_effective_venues`): every base row, then the current generation's
    /// overlay rows that are rows of the table, by overlay page. An older generation's recovery row resolves by its
    /// id only (WP5b §3).
    pub fn enumerate(&self) -> Vec<DVenue> {
        #[cfg(test)]
        self.fresh();
        let mut out: Vec<DVenue> = self.base.iter().enumerate().map(|(i, d)| self.base_row(i, d)).collect();
        let pages = self.pages.get_or_init(|| {
            let mut pages: Vec<Vec<String>> = (0..N_OVERLAY_PAGES as u8)
                .map(|p| {
                    super::read_index(p, self.eff.pc.venue_gen).unwrap_or_else(|_| crate::fail("E_STATE"))
                })
                .collect();
            // W2c: then the generation in flight's live rows (its own page indices, the moved entries left out).
            // UNR-D-25: skip any id already present in current-gen pages/base so enumerate never duplicates it.
            if let Some(t) = self.vt() {
                let seen: std::collections::BTreeSet<&str> = pages
                    .iter()
                    .flatten()
                    .map(String::as_str)
                    .chain(self.base.iter().map(|d| d.id.as_str()))
                    .collect();
                let old = super::read_old_lists(t).unwrap_or_else(|_| crate::fail("E_STATE"));
                pages.push(
                    old.into_iter().map(|(id, _)| id).filter(|id| !seen.contains(id.as_str())).collect(),
                );
            }
            pages
        });
        for ids in pages {
            out.extend(ids.iter().filter_map(|id| self.kept(id)));
        }
        out
    }

    /// The ids of the table's rows, in table order (the tests' reference for `update::wildcard`'s walk).
    #[cfg(test)]
    pub fn listed_ids(&self) -> Vec<AccountId> {
        self.enumerate().iter().filter_map(|r| r.id.parse().ok()).collect()
    }

    /// A swap's declared gas against its venue's effective `max_gas_tgas` (a patch only lowers it;
    /// the default is 1.6.0's per-kind cap). `op_cap`: a tighter compiled cap of this op on the
    /// family (a Shards sell's 100 TGas).
    pub fn gas_ok(r: &DVenue, gas: u64, op_cap: Option<u64>) -> bool {
        let cap = u64::from(r.spec.max_gas_tgas).min(op_cap.unwrap_or(u64::MAX));
        gas <= cap.saturating_mul(crate::TGAS)
    }

    /// Every `SwapSimple` of a Plach msg (an `ft_transfer_call` msg or `deposit_near`'s
    /// operations) names a program of the venue's effective `programs` that no restriction removed
    /// (`E_PROGRAM_OFF:<dex_id>`), with a message of that program's kind (`E_BAD_MSG`: for `xyk`,
    /// one pool below `u32::MAX`). v1.7 (WP6, P-02): the pin, on every path that sends into Plach
    /// (a swap, `deposit_near`, a Chain leg, a continuation's swap).
    pub fn programs(&self, r: &DVenue, msg: &str) {
        for (p, m) in crate::msg::plach_swaps(msg) {
            if self.program_off(r, &p) {
                crate::fail(&format!("E_PROGRAM_OFF:{p}"));
            }
            if !crate::msg::program_message_ok(&p, &m) {
                crate::fail(crate::msg::E_BAD_MSG);
            }
        }
    }

    /// One leg of a Chain (`leg2`: the second) or a continuation's swap at dispatch: its venue on
    /// for a leg (and a relayer fire), its declared gas within the venue's effective
    /// `max_gas_tgas`, a Plach leg's programs, and a relayer's leg 2 at or above its venue's
    /// `leg2_min_gas_tgas` (the C-03 floor; 0 = the compiled rule only).
    pub fn leg(&self, leg: &crate::chain::ChainLeg, venue: &str, relayer: bool, leg2: bool) {
        use crate::chain::ChainLeg as L;
        let r = &self.venue(venue, Use::leg(relayer));
        let (gas, cap, plach) = match leg {
            L::FtTransferCall { msg, gas, .. } => {
                (gas.0, None, (r.spec.family == DexKind::Plach).then_some(msg))
            }
            L::PlachDepositNear { msg, gas, .. } => (gas.0, None, Some(msg)),
            L::CurveBuy(t) | L::CurveSell(t) => (t.gas.0, None, None),
            L::ShardsSell { gas, .. } => (gas.0, Some(crate::MAX_SWAP_GAS_SHARDS_SELL), None),
            L::ShardsBuy { gas, .. }
            | L::RheaSwap { gas, .. }
            | L::DclSwap { gas, .. }
            | L::AdapterSwap { gas, .. } => (gas.0, None, None),
            L::IntentsFund { .. } => return,
            // v1.7 (C3): a typed Plach leg 2: its programs are read from the body it sends
            L::PlachSwap { swaps, min_out, gas, .. } => {
                self.programs(r, &crate::chain::plach_leg_msg(swaps, 1, min_out.0));
                (gas.0, None, None)
            }
        };
        if !Self::gas_ok(r, gas, cap) {
            crate::fail("E_GAS");
        }
        if let Some(m) = plach {
            self.programs(r, m);
        }
        if leg2 && relayer && gas < u64::from(r.spec.leg2_min_gas_tgas).saturating_mul(crate::TGAS) {
            crate::fail("E_LEG2_GAS");
        }
    }

    /// Both legs of a validated Chain (`p` from `check_chain`; an IntentsFund leg 2 has no venue).
    pub fn chain_legs(&self, c: &crate::chain::Chain, p: &crate::chain::ChainPlan, relayer: bool) {
        self.leg(&c.leg1, p.l1.dex.as_str(), relayer, false);
        if let Some(l2) = p.l2.as_ref() {
            self.leg(&c.leg2, l2.dex.as_str(), relayer, true);
        }
    }

    /// v1.7 (C70-42 slice B, B2 + B3; spec §2.1 step 1): every leg of a checked route as it is sent (`sent`, each
    /// lowered by `chain::route::lower`, a later layer's at its probe; `p` from `check_route`, its legs in order), as
    /// `chain_legs` does a Chain's: on for a leg, within its venue's effective gas, its Plach programs allowed (a native
    /// Plach leg's are read from the `deposit_near` operations it sends); a leg after layer 1 (`first` = layer 1's
    /// count) is a relayer's leg 2 (at or above its venue's leg-2 floor).
    pub fn route_legs(
        &self,
        sent: &[crate::chain::ChainLeg],
        p: &crate::chain::route::RoutePlan,
        relayer: bool,
        first: usize,
    ) {
        for (i, (g, li)) in sent.iter().zip(&p.legs).enumerate() {
            self.leg(g, li.dex.as_str(), relayer, i >= first);
        }
    }

    /// A Plach program (`SwapSimple.dex_id`) this venue doesn't run for the account: one its
    /// effective entry doesn't list (P-02, WP6: the compiled seed `["slimedragon.near/xyk"]` when no
    /// record changed it), or one a restriction removed (`px`).
    pub fn program_off(&self, r: &DVenue, program: &str) -> bool {
        self.eff.px.program_off(program) || !r.spec.programs.iter().any(|p| p == program)
    }
}

/// v1.7 (WP5b): planning resolves venues against the dispatch's table, reading only the rows a venue names.
impl crate::venues::Table for Dispatch {
    fn hits(&self, venue: &AccountId) -> Vec<crate::venues::Hit> {
        hits_of(self.rows_of(venue.as_str()))
    }
}

/// Q-H: the table as a recovery op reads it (a withdraw, a claim, a storage target), over the strict dispatch or the
/// tolerant one: a venue two overlay rows claim resolves to both claimants, older first (`Overlap`), and each recovery
/// op takes the first row of its own kind through its selector (`kind_in`, `assert_kind`, `assert_shards`,
/// `plan_claim`), so an overlap never takes recovery away; `E_VENUE_OVERLAP` is for swaps only.
pub struct Lenient<'a>(pub &'a Dispatch);

impl crate::venues::Table for Lenient<'_> {
    fn hits(&self, venue: &AccountId) -> Vec<crate::venues::Hit> {
        hits_of(match self.0.resolve(venue.as_str()) {
            Ok(rows) => rows,
            Err(Overlap(claimants)) => claimants,
        })
    }
}

/// W2c ruling 6: the table as planning reads a venue whose one row is an exact overlay row of the table
/// (`update::wildcard`): `Dispatch::hits` of its id is that row alone (`Dispatch::kept`: a base row at the id, or a
/// base or overlay label row over it, leaves it out of the table), so the rule reads it without resolving again.
pub struct One(Vec<crate::venues::Hit>);

impl One {
    /// `hits_of([r])` for `r`'s id already parsed (`id`): the same hit, its id not parsed again.
    pub fn of(r: &DVenue, id: &AccountId) -> Self {
        let s = &r.spec;
        let entry = (s.quote.is_some() || s.token_rule.is_some()).then(|| Frozen {
            id: id.clone(),
            family: s.family,
            quote: s.quote.clone(),
            token_rule: s.token_rule.clone(),
        });
        One(vec![crate::venues::Hit { dex: Dex { id: id.clone(), kind: s.family }, pos: r.index, entry }])
    }
}

impl crate::venues::Table for One {
    fn hits(&self, _: &AccountId) -> Vec<crate::venues::Hit> {
        self.0.clone()
    }
}

/// Rows as planning reads them (a base row at its base position, an overlay row at its table index).
fn hits_of(rows: Vec<DVenue>) -> Vec<crate::venues::Hit> {
    rows.into_iter()
        .filter_map(|r| {
            let fz = r.frozen()?;
            let entry = (fz.quote.is_some() || fz.token_rule.is_some()).then(|| fz.clone());
            Some(crate::venues::Hit { dex: fz.dex(), pos: r.index, entry })
        })
        .collect()
}

/// `child` is `<label>.<parent>` with exactly one non-empty label (msg::shards_token_of, on
/// strings: no AccountId parse per row).
pub fn one_label_under(parent: &str, child: &str) -> bool {
    child
        .strip_suffix(parent)
        .and_then(|l| l.strip_suffix('.'))
        .is_some_and(|l| !l.is_empty() && !l.contains('.'))
}

/// The dispatch table: every base entry with its effective spec, in the base table's order, then
/// every dispatchable overlay entry (5e), switched-off ones and removed entries' recovery rows
/// included, so the view and the error can name them and recovery resolves them.
/// Two rows some venue resolves to both keep only the older (5e review M2): a base row always, else
/// the lower overlay index (the factory's index is append-only, so the entry published first). The
/// sync refuses such a newcomer by name (`overlap`); this rule keeps every resolver on one row
/// whatever the records hold. C70-44: an older generation's recovery row (index past `VENUE_SLOTS`)
/// counts as older than every overlay entry of this generation (`age`).
///
/// C70-44 (§3.4): one sorted lookup per row instead of a scan of every row (the fire path builds this
/// table at every dispatch): the oldest plannable row per exact id, per label id, and per parent of a
/// one-label exact id (`ids_overlap`'s three cases).
pub fn table(eff: &Effective, f: &Facts) -> Vec<DVenue> {
    let rows: Vec<DVenue> = eff
        .all_venues(f)
        .into_iter()
        .map(|(id, index, spec)| DVenue { gone: eff.gone(&id), id, index, spec })
        .collect();
    let plannable = |r: &DVenue| r.index < BASE_SLOTS || overlay_plannable(&r.id, &r.spec);
    let mut exact: BTreeMap<&str, (bool, usize)> = BTreeMap::new();
    let mut label: BTreeMap<&str, (bool, usize)> = BTreeMap::new();
    let mut under: BTreeMap<&str, (bool, usize)> = BTreeMap::new();
    fn oldest<'a>(m: &mut BTreeMap<&'a str, (bool, usize)>, k: &'a str, a: (bool, usize)) {
        let e = m.entry(k).or_insert(a);
        *e = (*e).min(a);
    }
    for r in rows.iter().filter(|r| plannable(r)) {
        if label_family(r.spec.family) {
            oldest(&mut label, r.id.as_str(), age(r));
        } else {
            oldest(&mut exact, r.id.as_str(), age(r));
            if let Some(p) = label_parent(&r.id) {
                oldest(&mut under, p, age(r));
            }
        }
    }
    let older = |m: &BTreeMap<&str, (bool, usize)>, k: &str, a| m.get(k).is_some_and(|o| *o < a);
    rows.iter()
        .filter(|r| {
            let a = age(r);
            let overlapped = if label_family(r.spec.family) {
                older(&label, &r.id, a) || older(&under, &r.id, a)
            } else {
                older(&exact, &r.id, a) || label_parent(&r.id).is_some_and(|p| older(&label, p, a))
            };
            r.index < BASE_SLOTS || (plannable(r) && !overlapped)
        })
        .cloned()
        .collect()
}

/// A row's age in the table: base rows, then older generations' recovery rows, then this generation's
/// overlay rows, each by index (lower = older).
fn age(r: &DVenue) -> (bool, usize) {
    ((BASE_SLOTS..VENUE_SLOTS).contains(&r.index), r.index)
}

/// The parent a one-label id sits under (`one_label_under(parent, id)`): what follows its first label.
pub fn label_parent(id: &str) -> Option<&str> {
    id.split_once('.').filter(|(l, _)| !l.is_empty()).map(|(_, p)| p)
}

/// v1.7 (WP5 5e, plan §3.4): an overlay entry this code plans exactly as a base entry of its
/// family. A `quote` is the Aidols family's (`VenueSpec::check`) and is planned there; a
/// `token_rule` is planned for the families whose trades name a token at an exact venue (Aidols,
/// Vista launch and DEX, dragonpad). Any other family with a `token_rule` is not dispatchable in
/// 5e (it would change venue resolution for the label families, and Nearrr, Nira, meme.cooking
/// and Kelytra name their tokens by launch id or label): fail closed, listed `dispatchable: false`.
/// A label family's entry (Shards, token-held curves) names a factory under which every one-label
/// account is a venue: never a top-level account (`near`: every `<x>.near` would be one).
pub fn overlay_plannable(id: &str, s: &VenueSpec) -> bool {
    let label = matches!(s.family, DexKind::ShardsToken | DexKind::TokenCurve(_));
    if label && !id.contains('.') {
        return false;
    }
    s.token_rule.is_none()
        || matches!(
            s.family,
            DexKind::AidolsCurve(_)
                | DexKind::FactoryCurve(
                    FactoryPad::VistaLaunch | FactoryPad::VistaDex | FactoryPad::Dragonpad
                )
        )
}

/// Two rows some venue account resolves to both: the same id, or an exact row one label under a
/// label row. Of two overlapping rows only the older is in the table (`table`), so every resolver
/// (`row_in`, `venues::resolve`, `dex_kind`) reads one row per venue, whatever its order.
pub fn overlaps(a: &DVenue, b: &DVenue) -> bool {
    ids_overlap((&a.id, a.spec.family), (&b.id, b.spec.family))
}

/// A family whose entry names a factory (its venues: every account one label under it).
pub fn label_family(f: DexKind) -> bool {
    matches!(f, DexKind::ShardsToken | DexKind::TokenCurve(_))
}

/// `overlaps` on (entry id, family) pairs (the sync's `overlap` refusal reads it too).
pub fn ids_overlap(a: (&str, DexKind), b: (&str, DexKind)) -> bool {
    match (label_family(a.1), label_family(b.1)) {
        (false, true) => one_label_under(b.0, a.0),
        (true, false) => one_label_under(a.0, b.0),
        _ => a.0 == b.0,
    }
}

fn eff_tolerant(creation_fee: u16) -> Option<Effective> {
    Some(eff_of(super::read_pc().ok()?, super::read(K_PX).ok()?, super::read(K_PO).ok()?, creation_fee))
}

/// v1.7 (WP2): a limit and a feature bit of the effective config read tolerantly, for the route steps that never
/// read the config strictly (the bounded sweep at every door, a continuation's pull steps): a record this code can't
/// read gives the limit's default and the bit off (1.6.0's behaviour), never a refusal.
pub fn limit_tolerant(i: usize, base: &[Dex], creation_fee: u16, recipient: &AccountId) -> u128 {
    eff_tolerant(creation_fee).map_or(LIMITS[i].default, |e| {
        e.limit(i, &Facts { base, creation_fee, creation_recipient: recipient })
    })
}

pub fn feature_tolerant(bit: u8, base: &[Dex], creation_fee: u16, recipient: &AccountId) -> bool {
    eff_tolerant(creation_fee)
        .is_some_and(|e| e.feature_on(bit, &Facts { base, creation_fee, creation_recipient: recipient }))
}

/// v1.7 (WP5 5e, plan §3.3-§3.4; WP5b Q-H): a send step's re-check against the live table: `venue`'s row is
/// `enabled`. Never panics: an unreadable record, a removed entry's recovery row (every flag off), a venue two overlay
/// rows claim, or a venue no longer in the table reads as off.
pub fn live_enabled(d: Option<&Dispatch>, venue: &str) -> bool {
    d.and_then(|d| d.row(venue)).is_some_and(|r| r.spec.enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::{env, testing_env};

    #[test]
    fn unr_d_25_snapshot_and_enumerate_skip_relisted_ids_from_old_lists() {
        testing_env!(VMContextBuilder::new().current_account_id("acct.near".parse().unwrap()).build());
        let enc = |v: &dyn Fn() -> Vec<u8>| v();
        let _ = enc;
        let mut pc = Pc::compiled(100);
        pc.venue_gen = 1;
        env::storage_write(K_PC, &near_sdk::borsh::to_vec(&pc.fixed()).unwrap());
        let vt = Vt {
            v: RECORD_V1,
            from: 0,
            landed: 1,
            moved: [0; OVERLAY_BITS_BYTES],
            off: [0; OVERLAY_SLOTS / 2],
            plach: [0; OVERLAY_BITS_BYTES],
        };
        env::storage_write(&rkey(Rk::Vt), &near_sdk::borsh::to_vec(&vt).unwrap());

        let relist_spec = VenueSpec::default_for(DexKind::RheaClassic, Some(0));
        let relist_val = Val::Venue(Some(Box::new(relist_spec)));
        env::storage_write(
            &rkey(Rk::Row("relist.near")),
            &near_sdk::borsh::to_vec(&VRow { v: RECORD_V1, gen: 1, val: relist_val.clone() }).unwrap(),
        );
        env::storage_write(
            &rkey(Rk::Index(0, 1)),
            &near_sdk::borsh::to_vec(&PIdx {
                v: RECORD_V1,
                gen: 1,
                rows: vec![("relist.near".into(), Snap::of(&relist_val))],
            })
            .unwrap(),
        );

        let still_old_spec = VenueSpec::default_for(DexKind::RheaClassic, Some(2));
        let still_old_val = Val::Venue(Some(Box::new(still_old_spec)));
        env::storage_write(
            &rkey(Rk::Row("still_old.near")),
            &near_sdk::borsh::to_vec(&VRow { v: RECORD_V1, gen: 0, val: still_old_val.clone() }).unwrap(),
        );
        env::storage_write(
            &rkey(Rk::Index(0, 0)),
            &near_sdk::borsh::to_vec(&PIdx {
                v: RECORD_V1,
                gen: 0,
                rows: vec![
                    ("relist.near".into(), Snap::Gone { family: DexKind::RheaClassic, idx: 0, rule: false }),
                    ("still_old.near".into(), Snap::of(&still_old_val)),
                ],
            })
            .unwrap(),
        );

        let d = Dispatch::load(&[], 100, &"fees.near".parse().unwrap(), 0);
        let snap = d.snapshot();
        let row = snap.row("relist.near").expect("relist.near must exist in snapshot");
        assert!(!row.gone && row.spec.enabled, "Snap::Gone from old gen must not overwrite relist.near");
        let enumerated: Vec<_> = d.enumerate();
        assert_eq!(
            enumerated.iter().filter(|v| v.id == "relist.near").count(),
            1,
            "enumerate must not duplicate relist.near: {:?}",
            enumerated.iter().map(|v| &v.id).collect::<Vec<_>>()
        );
        assert!(enumerated.iter().any(|v| v.id == "still_old.near"));
    }
}
