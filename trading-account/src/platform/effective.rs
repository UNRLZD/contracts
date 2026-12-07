//! The effective config: `pc` (or the compiled defaults) with the overlay `px` composed on top and
//! the owner and device overrides `po` over both (plan §3.3, §3.4). Read-only; nothing here is wired
//! into order placement, fires or callbacks yet (WP5 5d/5e).
use super::model::*;
use super::records::*;
use crate::intents::OneClickConfig;

#[derive(Clone)]
pub struct Effective {
    pub pc: Pc,
    pub px: Px,
    pub allocated: bool,
    pub po: Po,
    /// W2c: the venue generation transition in flight (its entries' flags), when one is.
    pub vt: Option<Vt>,
}

impl Effective {
    pub fn new(r: &Records, creation_fee: u16) -> Self {
        Effective {
            pc: r.pc.clone().unwrap_or_else(|| Pc::compiled(creation_fee)),
            px: r.px.clone().unwrap_or_else(|| Px::empty(0)),
            allocated: r.px.is_some(),
            po: r.po.clone().unwrap_or_default(),
            vt: r.vt.clone(),
        }
    }

    /// W2c: the `px` / `po` slot of a table index: a base or current overlay index is its own, an entry of the
    /// generation in flight is `OLD_SLOT0 + idx` (None: no slot, an older generation's recovery row).
    pub fn slot(&self, index: usize) -> Option<usize> {
        slot_in(self.vt.as_ref(), index)
    }

    /// A venue flag switched off by the overlay at table index `index` (`px`, or the transition's `off` for an entry
    /// of the generation in flight).
    pub fn venue_off(&self, index: usize, flag: usize) -> bool {
        self.venue_off_in(self.vt.as_ref(), index, flag)
    }

    fn venue_off_in(&self, vt: Option<&Vt>, index: usize, flag: usize) -> bool {
        match (vt, slot_in(vt, index)) {
            (Some(t), Some(s)) if s >= OLD_SLOT0 => t.venue_off(s - OLD_SLOT0, flag),
            _ => self.px.venue_off(index, flag),
        }
    }

    /// The applied value of an atom (pc's, else its compiled default).
    pub fn applied(&self, k: &ItemKey, f: &Facts) -> Val {
        if k.section == S_FEE && k.field == FEE_BPS {
            return Val::Num(self.pc.fee_bps as u128);
        }
        self.pc
            .atoms
            .iter()
            .find(|(x, _)| x == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| default_val(k, f))
    }

    /// A limit: the applied value lowered by the overlay (composed by min).
    pub fn limit(&self, i: usize, f: &Facts) -> u128 {
        let v = match self.applied(&ItemKey::new(S_LIMITS, i as u8, ""), f) {
            Val::Num(v) => v,
            _ => LIMITS[i].default,
        };
        v.min(self.px.limits[i])
    }

    /// A feature bit: the owner's override wins; else applied AND not restricted. Unknown bits are
    /// off (no code path).
    pub fn feature_on(&self, bit: u8, f: &Facts) -> bool {
        if !feature_known(bit as u32) {
            return false;
        }
        match self.po.feature(bit) {
            OVR_OWNER_ON => true,
            OVR_OWNER_OFF | OVR_DEVICE_OFF => false,
            _ => {
                self.applied(&ItemKey::new(S_FEATURES, bit, ""), f) == Val::Flag(true)
                    && !self.px.feature_off(bit)
            }
        }
    }

    /// A venue's spec with the overlay and the overrides applied. An owner's allow-override answers
    /// every switch-off of the venue (§7.1 F6, C5; review m1): `enabled`, `orderable`, `chain_leg`
    /// and `relayer`, whether the overlay or the applied section switched it off, at the owner's
    /// own risk (the compiled family rules still apply). Caps and program removals still apply.
    pub(super) fn compose(&self, index: usize, s: VenueSpec) -> VenueSpec {
        self.compose_in(self.vt.as_ref(), index, s)
    }

    /// `compose` with the transition `vt` (a dispatch reads it only when a row needs it).
    pub(super) fn compose_in(&self, vt: Option<&Vt>, index: usize, mut s: VenueSpec) -> VenueSpec {
        let off = |flag| self.venue_off_in(vt, index, flag);
        s.enabled &= !off(VF_ENABLED);
        s.orderable &= !off(VF_ORDERABLE);
        s.chain_leg &= !off(VF_CHAIN_LEG);
        s.relayer &= !off(VF_RELAYER);
        // W2c: an entry of the generation in flight reads its patches and override at its own slot
        let slot = slot_in(vt, index).unwrap_or(index);
        let v = slot as u16;
        if let Some(g) = self.px.patched(v, VP_MAX_GAS) {
            s.max_gas_tgas = s.max_gas_tgas.min(g);
        }
        if let Some(g) = self.px.patched(v, VP_LEG2_MIN) {
            s.leg2_min_gas_tgas = s.leg2_min_gas_tgas.max(g);
        }
        // 5d review nit 5: a floor composes under the cap (a restriction is never judged against
        // the applied value, so one lowering the cap below an earlier floor is kept): a relayer
        // leg 2 at the cap always meets it, and the view shows the floor the fire reads
        s.leg2_min_gas_tgas = s.leg2_min_gas_tgas.min(s.max_gas_tgas);
        if let Some(u) = self.px.patched(v, VP_TOPUP_OP) {
            s.storage_top_up_op.0 = s.storage_top_up_op.0.min(u as u128 * TOPUP_UNIT);
        }
        s.programs.retain(|p| !self.px.program_off(p));
        match self.po.venue(slot) {
            OVR_OWNER_ON => {
                s.enabled = true;
                s.orderable = true;
                s.chain_leg = true;
                s.relayer = true;
            }
            OVR_OWNER_OFF | OVR_DEVICE_OFF => s.enabled = false,
            _ => {}
        }
        s
    }

    /// Every entry of the table (base with its patches, then overlay entries), with its index and
    /// effective spec, disabled ones included. A base slot whose applied value is a removal (no
    /// parse produces one today) stays listed with its base spec and all four flags off, so an
    /// owner's override still answers it (§7.1 F6; 5c review, defensive). A removed overlay
    /// entry's recovery row (5e review M2) is listed with every flag off and no restriction or
    /// override composed: nothing switches it back on but the platform listing it again.
    pub fn all_venues(&self, f: &Facts) -> Vec<(String, usize, VenueSpec)> {
        let mut out = vec![];
        for (i, d) in f.base.iter().enumerate().take(BASE_SLOTS) {
            let row = self.pc.atoms.iter().find(|(k, _)| k.section == S_VENUES && k.key == d.id.as_str());
            out.push((d.id.to_string(), i, self.base_spec(i, d, row.map(|(_, v)| v.clone()), f)));
        }
        for (k, v) in self.pc.atoms.iter().filter(|(k, _)| k.section == S_VENUES) {
            if f.base_index(&k.key).is_some() {
                continue;
            }
            if let Some((i, s, _)) = self.overlay_row(v) {
                out.push((k.key.clone(), i, s));
            }
        }
        out
    }

    /// A base entry's effective spec from its row (None = no patch: the applied default).
    pub fn base_spec(&self, i: usize, d: &crate::Dex, row: Option<Val>, f: &Facts) -> VenueSpec {
        let v = row.unwrap_or_else(|| default_val(&ItemKey::new(S_VENUES, 0, d.id.as_str()), f));
        let s = match v {
            Val::Venue(Some(s)) => *s,
            _ => {
                let mut s = VenueSpec::default_for(d.kind, None);
                (s.enabled, s.orderable, s.chain_leg, s.relayer) = (false, false, false, false);
                s
            }
        };
        self.compose(i, s)
    }

    /// An overlay row's table index, effective spec and whether it is a recovery row: an entry with its index
    /// (composed), or a recovery row (every flag off, nothing composed). C70-44: an older generation's recovery row
    /// takes an index past `VENUE_SLOTS` (`older_index`), so it never shares a `px` bit or a `po` field with an entry
    /// of this generation.
    pub fn overlay_row(&self, v: &Val) -> Option<(usize, VenueSpec, bool)> {
        self.overlay_row_in(self.vt.as_ref(), v)
    }

    /// `overlay_row` with the transition `vt`.
    pub fn overlay_row_in(&self, vt: Option<&Vt>, v: &Val) -> Option<(usize, VenueSpec, bool)> {
        match v {
            Val::Venue(Some(s)) => s.idx.map(|idx| {
                let i = BASE_SLOTS + idx as usize;
                (i, self.compose_in(vt, i, (**s).clone()), false)
            }),
            // W2c: an entry of the generation in flight, live at its table index there (no transition: none)
            Val::Old(s) => {
                let i = vt?.index(s.idx?);
                Some((i, self.compose_in(vt, i, (**s).clone()), false))
            }
            Val::Gone(g) if g.gen == self.pc.venue_gen => Some((BASE_SLOTS + g.idx as usize, g.spec(), true)),
            Val::Gone(g) => Some((older_index(g), g.spec(), true)),
            _ => None,
        }
    }

    /// 5e review M2: `id` is a removed overlay entry's recovery-only row.
    pub fn gone(&self, id: &str) -> bool {
        self.pc.atoms.iter().any(|(k, v)| k.section == S_VENUES && k.key == id && matches!(v, Val::Gone(_)))
    }

    /// Plan §3.4: the effective table = base with patches + overlay entries - disabled entries.
    pub fn venues(&self, f: &Facts) -> Vec<(String, usize, VenueSpec)> {
        self.all_venues(f).into_iter().filter(|(_, _, s)| s.enabled).collect()
    }

    pub fn venue(&self, f: &Facts, id: &str) -> Option<(usize, VenueSpec)> {
        self.venues(f).into_iter().find(|(x, _, _)| x == id).map(|(_, i, s)| (i, s))
    }

    /// The taxed list: the applied templates with the overlay's additions (view gas = the max of
    /// the two where both name a template).
    pub fn taxed(&self, f: &Facts) -> Vec<(String, u8, u8)> {
        let mut out: Vec<(String, u8, u8)> = vec![];
        for (suffix, kind) in crate::venues::tax::TAXED_FACTORIES.iter() {
            let k = ItemKey::new(S_TAXED, tax_kind_code(*kind), suffix);
            if let Val::Taxed(Some(g)) = self.applied(&k, f) {
                out.push((suffix.to_string(), tax_kind_code(*kind), g));
            }
        }
        for (k, v) in self.pc.atoms.iter().filter(|(k, _)| k.section == S_TAXED) {
            if let (Val::Taxed(Some(g)), false) = (v, compiled_taxed(&k.key, k.field)) {
                out.push((k.key.clone(), k.field, *g));
            }
        }
        for (suffix, kind, gas) in self.px.taxed_list() {
            match out.iter_mut().find(|(s, k, _)| *s == suffix && *k == kind) {
                Some(t) => t.2 = t.2.max(gas),
                None => out.push((suffix, kind, gas)),
            }
        }
        out
    }

    /// The fee: the applied fee lowered by every live fee record.
    pub fn fee_bps(&self, now: u64) -> u16 {
        self.po.fee.effective(self.pc.fee_bps, now)
    }

    /// The fee keys that may sign fee records: applied, minus the overlay's removals.
    pub fn fee_keys(&self) -> Vec<[u8; 32]> {
        self.pc
            .atoms
            .iter()
            .filter(|(k, v)| k.section == S_FEE && k.field == FEE_KEY && *v == Val::Flag(true))
            .filter_map(|(k, _)| ed25519_bytes(&k.key))
            .filter(|b| !self.px.fee_key_off(b))
            .collect()
    }

    /// A relayer key's platform slot if it is approved now (compiled, or an applied addition).
    pub fn relayer_approved(&self, key: &str, f: &Facts) -> Option<u8> {
        match self.applied(&ItemKey::new(S_RELAYER, RELAYER_ADD, key), f) {
            Val::Key(i) => i,
            _ => None,
        }
    }

    /// A platform key slot that is or was listed on this account (O-09's "from"): a compiled slot,
    /// or one whose addition the account applied (the append-only memory, review m5). The caller
    /// names the slot: `relayer_approved` for a key listed now; for a key since removed, the slot
    /// the role record (`rl`, 5d) stored when the key was installed.
    pub fn relayer_slot_was_listed(&self, slot: u8) -> bool {
        self.relayer_slot_was_listed_with(slot, COMPILED_RELAYER_KEYS.len())
    }

    pub(crate) fn relayer_slot_was_listed_with(&self, slot: u8, compiled_len: usize) -> bool {
        (slot as usize) < compiled_len || self.pc.relayer_was(slot)
    }

    /// A platform relayer key slot: refused by the platform and not allowed by the owner, or
    /// switched off by the owner or a device.
    pub fn key_refused(&self, slot: usize) -> bool {
        match self.po.relayer(slot) {
            OVR_OWNER_ON => false,
            OVR_OWNER_OFF | OVR_DEVICE_OFF => true,
            _ => self.px.key_refused(slot),
        }
    }

    /// The relayer role's co-signer set `(index, key)`, k and max_age, with the overlay applied.
    pub fn cosign(&self, f: &Facts) -> (Vec<(u8, String)>, u128, u128) {
        self.cosign_with(f, &COMPILED_COSIGN_KEYS)
    }

    pub(crate) fn cosign_with(&self, f: &Facts, compiled: &[&str]) -> (Vec<(u8, String)>, u128, u128) {
        let mut keys: Vec<(u8, String)> = vec![];
        for (i, k) in compiled.iter().enumerate() {
            let atom = self
                .pc
                .atoms
                .iter()
                .find(|(ak, _)| ak.section == S_COSIGN && ak.field == COSIGN_KEY && ak.key == *k)
                .map(|(_, v)| v.clone())
                .unwrap_or(Val::Key(Some(i as u8)));
            if let Val::Key(Some(slot)) = atom {
                keys.push((slot, k.to_string()));
            }
        }
        for (k, v) in self.pc.atoms.iter().filter(|(k, _)| k.section == S_COSIGN && k.field == COSIGN_KEY) {
            if let (Val::Key(Some(i)), None) = (v, compiled_key_index(compiled, &k.key)) {
                keys.push((*i, k.key.clone()));
            }
        }
        keys.retain(|(i, _)| (*i as usize) < COSIGN_KEY_SLOTS && self.px.cosign_keys_off & (1 << i) == 0);
        let num = |field| match self.applied(&ItemKey::new(S_COSIGN, field, ""), f) {
            Val::Num(v) => v,
            _ => 0,
        };
        let k = num(COSIGN_K).max(self.px.cosign_k_min as u128);
        let age = num(COSIGN_MAX_AGE).min(self.px.cosign_max_age as u128);
        (keys, k, age)
    }

    /// C70-26: the platform's co-signing switch for the relayer role (`cosign.relayer.on`; absent = off).
    pub fn cosign_on(&self, f: &Facts) -> bool {
        self.applied(&ItemKey::new(S_COSIGN, COSIGN_ON, ""), f) == Val::Flag(true)
    }

    pub fn oneclick(&self) -> OneClickConfig {
        self.pc.oneclick.config()
    }
}

/// W2c: the `px` / `po` slot of table index `index` with the transition `vt` (`Effective::slot`).
pub fn slot_in(vt: Option<&Vt>, index: usize) -> Option<usize> {
    match vt.and_then(|t| t.idx_of(index)) {
        Some(i) => Some(OLD_SLOT0 + i as usize),
        None => (index < VENUE_SLOTS).then_some(index),
    }
}

/// C70-44, WP5b: an older generation's recovery row's table index: past `VENUE_SLOTS`, fixed by its generation and
/// its index there (unique: an index is never reused within a generation), so a lookup by id needs no walk.
pub fn older_index(g: &GoneVenue) -> usize {
    VENUE_SLOTS.saturating_add((g.gen as usize).saturating_mul(OVERLAY_SLOTS)).saturating_add(g.idx as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unr_f_09_cosign_with_admits_non_compiled_slot_without_duplication() {
        let recipient: near_sdk::AccountId = "fees.near".parse().unwrap();
        let facts = Facts { base: &[], creation_fee: 75, creation_recipient: &recipient };
        let k0 = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp";
        let k1 = "ed25519:CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8";
        let compiled = [k0];

        // Compiled key stored in pc.atoms at a non-compiled slot (e.g. 17) must be admitted once
        // at slot 17 alongside non-compiled keys, and filtered by bit 17 of px.cosign_keys_off.
        let mut pc = Pc::compiled(75);
        pc.atoms.push((ItemKey::new(S_COSIGN, COSIGN_KEY, k0), Val::Key(Some(17))));
        pc.atoms.push((ItemKey::new(S_COSIGN, COSIGN_KEY, k1), Val::Key(Some(16))));
        let mut eff = Effective { pc, px: Px::empty(0), allocated: true, po: Po::default(), vt: None };

        let (keys, _, _) = eff.cosign_with(&facts, &compiled);
        assert_eq!(keys, vec![(17, k0.to_string()), (16, k1.to_string())]);

        // Revoking slot 17 removes k0 (not slot 0).
        eff.px.cosign_keys_off = 1 << 0;
        let (keys_after_0, _, _) = eff.cosign_with(&facts, &compiled);
        assert_eq!(keys_after_0, vec![(17, k0.to_string()), (16, k1.to_string())]);

        eff.px.cosign_keys_off = 1 << 17;
        let (keys_after_17, _, _) = eff.cosign_with(&facts, &compiled);
        assert_eq!(keys_after_17, vec![(16, k1.to_string())]);
    }
}
