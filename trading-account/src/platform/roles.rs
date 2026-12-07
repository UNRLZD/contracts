//! `rl`, the role registry (plan §3.3, §3.7; raw key reserved by WP9 as Fixed(2)): account-local
//! role state that never lives in `px` (fourth pass n6). WP5 5d writes one thing in it: an entry
//! for each relayer key this account installs, with its platform key slot (the 5c duty), so "from
//! was listed" (RotateAutomation, WP6), a refusal by published index, and the owner's relayer
//! override still resolve a key after the platform removed its addition. The slot is taken at the
//! install (compiled, applied or pending) or learned at the first sync that names the key (review
//! M1: an addition only available on a follow-off account), in place. WP10 extends the same record
//! (every role key, the `flags` byte: `deleting`, kept, dead) without a layout change.
use super::model::*;
use super::records::*;
use near_sdk::{env, near, PublicKey};

pub const K_RL: &[u8] = b"rl";
/// The relayer role (the only role with powers in 1.7.0; a copy-trade role gets its own id).
pub const ROLE_RELAYER_ID: u8 = 0;

/// `RoleKey::slot` of a key with no platform slot known: one the owner chose outside the platform
/// list, or a platform key this account hasn't learned the index of yet (an "available" addition
/// on a follow-off account, review M1). Never a slot (`KEY_SLOTS` <= 0xFF).
pub const NO_SLOT: u8 = u8::MAX;
const _: () = assert!(KEY_SLOTS <= NO_SLOT as usize);

/// One key of a role: its platform slot (`NO_SLOT` = none known) and flags reserved for WP10.
/// Fixed width per key (review M1): a sync that learns a slot rewrites the entry in place, so it
/// never grows storage (a deposit-short sync writes it too).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleKey {
    pub key: PublicKey,
    pub slot: u8,
    pub flags: u8,
}

#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleKeys {
    pub role: u8,
    pub keys: Vec<RoleKey>,
}

#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rl {
    pub v: u8,
    pub roles: Vec<RoleKeys>,
}

impl Default for Rl {
    fn default() -> Self {
        Rl { v: RECORD_V1, roles: vec![] }
    }
}

impl Rl {
    /// The slot this account recorded for a key of `role`.
    pub fn slot(&self, role: u8, key: &PublicKey) -> Option<u8> {
        let k = self.roles.iter().find(|r| r.role == role)?.keys.iter().find(|k| k.key == *key)?;
        (k.slot != NO_SLOT).then_some(k.slot)
    }

    /// The key of `role` that holds `slot` here, by its string form.
    pub fn holder(&self, role: u8, slot: u8) -> Option<String> {
        let r = self.roles.iter().find(|r| r.role == role)?;
        r.keys.iter().find(|k| k.slot == slot && slot != NO_SLOT).map(|k| String::from(&k.key))
    }

    /// `role` has an entry for the key (any slot, `NO_SLOT` included), by its string form.
    pub fn has(&self, role: u8, key: &str) -> bool {
        self.roles.iter().any(|r| r.role == role && r.keys.iter().any(|k| String::from(&k.key) == key))
    }

    /// `slot` by the key's string form (as config items name it).
    pub fn slot_of(&self, role: u8, key: &str) -> Option<u8> {
        let k =
            self.roles.iter().find(|r| r.role == role)?.keys.iter().find(|k| String::from(&k.key) == key)?;
        (k.slot != NO_SLOT).then_some(k.slot)
    }
}

/// `rl` as one read finds it: the stored bytes and the record this code decodes from them. `rl` =
/// None: bytes this code can't read (a later layout, or v1 bytes that don't decode); a seed
/// never rewrites those. The allocation and a sync read it once and hand it to `seed` and `learn`.
pub struct Stored {
    raw: Option<Vec<u8>>,
    rl: Option<Rl>,
}

pub fn stored() -> Stored {
    let raw = env::storage_read(K_RL);
    let rl = match &raw {
        None => Some(Rl::default()),
        Some(b) if b.first() == Some(&RECORD_V1) => near_sdk::borsh::from_slice(b).ok(),
        Some(_) => None,
    };
    Stored { raw, rl }
}

/// Empty `Stored` for `init`, where `K_RL` has not been written yet.
pub fn empty_stored() -> Stored {
    Stored { raw: None, rl: Some(Rl::default()) }
}

impl Stored {
    /// The record as every reader takes it: one this code can't read reads as empty (a slot it
    /// can't read is only a memory, and a key it doesn't find falls back to the platform's
    /// current list).
    pub fn rl(&self) -> Rl {
        self.rl.clone().unwrap_or_default()
    }
}

/// `rl` as stored (`Stored::rl`).
pub fn load_rl() -> Rl {
    stored().rl()
}

/// A relayer key's slot in the platform's list as the relayer atoms (WP5b: its 4 page records) hold it now: an
/// applied addition, else the compiled set's index.
pub fn listed_slot(relayer: &[(ItemKey, Val)], key: &str) -> Option<u8> {
    listed_slot_with(relayer, &COMPILED_RELAYER_KEYS, key)
}

pub(crate) fn listed_slot_with(relayer: &[(ItemKey, Val)], compiled: &[&str], key: &str) -> Option<u8> {
    let added = relayer.iter().find_map(|(k, v)| match v {
        Val::Key(i) if k.section == S_RELAYER && k.field == RELAYER_ADD && k.key == key => *i,
        _ => None,
    });
    added.or_else(|| compiled_key_index(compiled, key))
}

/// The hash `pq` keeps for a relayer addition of `key` pending there (follow on: published,
/// waiting for its delay): the hash of its value, `Val::Key(Some(idx))`.
fn pending_hash(pq: Option<&Pq>, key: &str) -> Option<[u8; 32]> {
    let k = ItemKey::new(S_RELAYER, RELAYER_ADD, key);
    pq?.items.iter().find(|e| e.key == k).map(|e| e.hash)
}

/// The value hash of addition slot `i` (one of the 192: `COMPILED_KEY_SLOTS..KEY_SLOTS`).
fn slot_hash(i: u8) -> [u8; 32] {
    super::machine::hash_val(&Val::Key(Some(i)))
}

/// `slot` unless another entry of the relayer role already holds it (5d2 nit 1: two keys never
/// share a slot here).
fn unheld(rl: &Rl, key: &str, slot: u8) -> u8 {
    if rl.holder(ROLE_RELAYER_ID, slot).is_some_and(|h| h != key) {
        NO_SLOT
    } else {
        slot
    }
}

/// The slot an install takes for `key`: the one `rl` holds for it, else a compiled key's, an
/// applied addition's, or an addition pending in `pq` (the index whose value hashes to the pending
/// item's: at most 192 sha256 of 3 bytes, stopping at the match); `NO_SLOT` when none is known or
/// another entry already holds it.
fn install_slot(rl: &Rl, key: &PublicKey) -> u8 {
    if let Some(s) = rl.slot(ROLE_RELAYER_ID, key) {
        return s;
    }
    let k = String::from(key);
    let relayer = super::read_relayer().unwrap_or_default();
    let pending = || {
        let pq: Option<Pq> = super::read(K_PQ).ok().flatten();
        let h = pending_hash(pq.as_ref(), &k)?;
        (COMPILED_KEY_SLOTS as u8..KEY_SLOTS as u8).find(|i| slot_hash(*i) == h)
    };
    unheld(rl, &k, listed_slot(&relayer, &k).or_else(pending).unwrap_or(NO_SLOT))
}

/// What a seed reads to give its keys their slots (the install rules), each read or computed at
/// most once for all of them (review 2 nit 4): `pc`, `pq`, and the 192 addition-slot hashes, built
/// only when one of its keys has an addition pending. One pass in the worst case, not one per key.
#[derive(Default)]
struct Lookup {
    relayer: Option<Vec<(ItemKey, Val)>>,
    pq: Option<Option<Pq>>,
    hashes: Option<Vec<[u8; 32]>>,
}

impl Lookup {
    fn slot(&mut self, rl: &Rl, key: &PublicKey, compiled: &[&str]) -> u8 {
        let k = String::from(key);
        let relayer = self.relayer.get_or_insert_with(|| super::read_relayer().unwrap_or_default());
        let listed = listed_slot_with(relayer, compiled, &k);
        unheld(rl, &k, listed.or_else(|| self.pending(&k)).unwrap_or(NO_SLOT))
    }

    fn pending(&mut self, key: &str) -> Option<u8> {
        let pq = self.pq.get_or_insert_with(|| super::read(K_PQ).ok().flatten());
        let h = pending_hash(pq.as_ref(), key)?;
        let first = COMPILED_KEY_SLOTS as u8;
        let table = self.hashes.get_or_insert_with(|| (first..KEY_SLOTS as u8).map(slot_hash).collect());
        table.iter().position(|x| *x == h).map(|p| first + p as u8)
    }
}

/// Writes `rl`; an encoding that fails writes nothing (never empty bytes over a record). The
/// bytes written.
fn write_rl(rl: &Rl) -> Option<Vec<u8>> {
    let b = near_sdk::borsh::to_vec(rl).ok()?;
    env::storage_write(K_RL, &b);
    Some(b)
}

/// The final judge of a paid write (review 2 nit 1): writes `new` over `old` (None = no record),
/// measures what the account's storage grew by, and puts `old` back when that costs more than
/// `budget`. True = written. It measures, so it stays right whatever the protocol charges per
/// record.
pub(crate) fn write_within(old: Option<&[u8]>, new: &[u8], budget: u128) -> bool {
    let before = env::storage_usage();
    env::storage_write(K_RL, new);
    let cost = u128::from(env::storage_usage().saturating_sub(before))
        .saturating_mul(env::storage_byte_cost().as_yoctonear());
    if cost > budget {
        match old {
            Some(b) => env::storage_write(K_RL, b),
            None => env::storage_remove(K_RL),
        };
        return false;
    }
    true
}

/// At the install of relayer key `key` (`schedule_automation_install`, every door): writes its
/// entry, with its platform slot when this account knows one (`install_slot`), else `NO_SLOT`: a
/// fixed-width entry for every installed relayer key, so a later sync can fill the slot in place
/// (review M1). An "available" addition (follow off) is stored nowhere: its slot is learned at the
/// next sync that names the key (`learn`). Keeps entries only for keys still in the relayer role
/// set (`members`), so `rl` stays bounded by the role cap.
pub fn remember_install(key: &PublicKey, members: &[PublicKey]) {
    let mut rl = load_rl();
    let slot = install_slot(&rl, key);
    let before = rl.clone();
    let i = match rl.roles.iter().position(|r| r.role == ROLE_RELAYER_ID) {
        Some(i) => i,
        None => {
            rl.roles.push(RoleKeys { role: ROLE_RELAYER_ID, keys: vec![] });
            rl.roles.len() - 1
        }
    };
    let keys = &mut rl.roles[i].keys;
    keys.retain(|x| x.key != *key && members.contains(&x.key));
    keys.push(RoleKey { key: key.clone(), slot, flags: 0 });
    if rl != before {
        write_rl(&rl);
    }
}

/// Fast path for `TradingAccount::init`: `K_RL` is empty and any relayer slot came either from
/// `init_slots` or the compiled relayer list.
pub fn remember_init_install(key: &PublicKey, init_slots: &[(String, u8)]) {
    let k = String::from(key);
    let slot = init_slots
        .iter()
        .find(|(sk, _)| *sk == k)
        .map(|(_, s)| *s)
        .or_else(|| compiled_key_index(&COMPILED_RELAYER_KEYS, &k))
        .unwrap_or(NO_SLOT);
    let rl = Rl {
        v: RECORD_V1,
        roles: vec![RoleKeys {
            role: ROLE_RELAYER_ID,
            keys: vec![RoleKey { key: key.clone(), slot, flags: 0 }],
        }],
    };
    write_rl(&rl);
}

/// 5d2 (review Minor): the entries of relayer keys installed by code before 1.7.0 (it wrote none).
/// Every key of the relayer role set (`members`) without an entry gets one by the install rules
/// (`Lookup`), all or nothing, when `budget` (yocto) pays for the bytes it adds; otherwise nothing
/// is written (`rl` never grows unpaid). Called by `receive_allocation` (the factory's payment
/// beyond the fixed allocation) and by every sync (its deposit beyond the records' own growth).
///
/// Returns the role keys still without an entry afterwards (`rl_missing` in `config_allocated`
/// and `config_synced`, so the executor sends one paid sync): 0 when written or none was missing,
/// and 0 for an `rl` this code can't read (nothing a paid sync could add).
///
/// The bytes (mocked VM, pinned in `rl_sizes_are_pinned_for_wp8`): an entry is 39 B (ed25519) or
/// 71 B (secp256k1), the record 52 B + its entries: 91 B for a first ed25519 key, 620 B for 8
/// secp256k1 keys.
pub fn seed(st: &mut Stored, members: &[PublicKey], budget: u128) -> u32 {
    seed_with(st, members, budget, &COMPILED_RELAYER_KEYS)
}

pub(crate) fn seed_with(
    st: &mut Stored,
    members: &[PublicKey],
    budget: u128,
    compiled: &[&str],
) -> u32 {
    let Some(rl0) = st.rl.as_ref() else {
        return 0;
    };
    let has = |k: &PublicKey| {
        rl0.roles.iter().any(|r| r.role == ROLE_RELAYER_ID && r.keys.iter().any(|e| e.key == *k))
    };
    let missing: Vec<&PublicKey> = members.iter().filter(|k| !has(k)).collect();
    let n = missing.len() as u32;
    // nothing to write, or nothing to pay with: no write, and none of the slot lookups
    if n == 0 || budget == 0 {
        return n;
    }
    let mut rl = rl0.clone();
    if !rl.roles.iter().any(|r| r.role == ROLE_RELAYER_ID) {
        rl.roles.push(RoleKeys { role: ROLE_RELAYER_ID, keys: vec![] });
    }
    let mut look = Lookup::default();
    for k in missing {
        let slot = look.slot(&rl, k, compiled);
        if let Some(r) = rl.roles.iter_mut().find(|r| r.role == ROLE_RELAYER_ID) {
            r.keys.push(RoleKey { key: k.clone(), slot, flags: 0 });
        }
    }
    let Ok(new) = near_sdk::borsh::to_vec(&rl) else {
        return n;
    };
    // a cheap exact lower bound before any write: the value bytes alone
    let grown = new.len().saturating_sub(st.raw.as_ref().map_or(0, |b| b.len())) as u128;
    if grown.saturating_mul(env::storage_byte_cost().as_yoctonear()) > budget {
        return n;
    }
    if !write_within(st.raw.as_deref(), &new, budget) {
        return n;
    }
    (st.raw, st.rl) = (Some(new), Some(rl));
    0
}

/// At a sync, after its records are saved (every mode; review M1): a relayer key whose entry has
/// no slot takes the one the sync resolved for it (its published addition, or a refusal naming
/// it). Rewrites entries in place only: never adds one, so it never grows storage.
pub fn learn(st: &mut Stored, slots: &[(String, u8)]) {
    if slots.is_empty() {
        return;
    }
    let mut rl = st.rl();
    let before = rl.clone();
    for (k, s) in slots {
        // a slot another entry holds is never given to a second key (5d2 nit 1)
        if rl.holder(ROLE_RELAYER_ID, *s).is_some_and(|h| h != *k) {
            continue;
        }
        for r in rl.roles.iter_mut().filter(|r| r.role == ROLE_RELAYER_ID) {
            if let Some(e) = r.keys.iter_mut().find(|e| e.slot == NO_SLOT && String::from(&e.key) == *k) {
                e.slot = *s;
            }
        }
    }
    if rl != before {
        if let Some(b) = write_rl(&rl) {
            (st.raw, st.rl) = (Some(b), Some(rl));
        }
    }
}

/// C70-44 (§3.3): `rl` at a new relayer generation: a key the generation lists (`slots`: key, slot) takes its
/// new slot; every other key past the compiled slots (or with none) becomes `NO_SLOT`. Compiled slots stay.
/// Fixed width, so it never grows.
pub fn rebased(rl: &Rl, slots: &[(String, u8)]) -> Rl {
    let mut rl = rl.clone();
    for r in rl.roles.iter_mut().filter(|r| r.role == ROLE_RELAYER_ID) {
        for e in r.keys.iter_mut().filter(|e| e.slot as usize >= COMPILED_KEY_SLOTS) {
            let k = String::from(&e.key);
            e.slot = slots.iter().find(|(x, _)| *x == k).map_or(NO_SLOT, |(_, s)| *s);
        }
    }
    rl
}

/// The sync's rebase written in place (after its records are saved, before `seed` and `learn`). An `rl` this
/// code can't read is left as it is (every reader takes it as empty).
pub fn rebase(st: &mut Stored, slots: &[(String, u8)]) {
    let Some(rl0) = st.rl.as_ref() else {
        return;
    };
    let rl = rebased(rl0, slots);
    if rl != *rl0 {
        if let Some(b) = write_rl(&rl) {
            (st.raw, st.rl) = (Some(b), Some(rl));
        }
    }
}

// ---------------------------------------------------------------- WP10: the automation slot's flags

/// WP10 (plan §5.12): the state of a relayer key, in its entry's `flags` (no layout change). The
/// slot is `ak` (the current key), the key flagged `F_NEXT` and `ai` (an install in flight); every
/// other key of the role set is retired or dead. Only the current key and `next` fire, and neither
/// while paused.
pub const F_NEXT: u8 = 1;
/// Refused; its DeleteKey waits until the account is not in flight (`retry_dead_keys`).
pub const F_RETIRED: u8 = 2;
/// Its DeleteKey failed (a gas key above 1 N): refused, kept in the role set (never a device).
pub const F_DEAD: u8 = 4;
/// A DeleteKey of it is in flight.
pub const F_DELETING: u8 = 8;
/// A device pause (the device's `ResumeAutomation` lifts it) and an owner pause (only the owner).
pub const F_REV_DEVICE: u8 = 16;
pub const F_REV_OWNER: u8 = 32;
pub const F_REVOKED: u8 = F_REV_DEVICE | F_REV_OWNER;

impl Rl {
    fn relayer(&mut self) -> &mut Vec<RoleKey> {
        if let Some(i) = self.roles.iter().position(|r| r.role == ROLE_RELAYER_ID) {
            return &mut self.roles[i].keys;
        }
        self.roles.push(RoleKeys { role: ROLE_RELAYER_ID, keys: vec![] });
        let n = self.roles.len() - 1;
        &mut self.roles[n].keys
    }

    /// A relayer key's flags (0 when it has no entry: a key installed before 1.7.0 and not seeded).
    pub fn flags(&self, key: &PublicKey) -> u8 {
        self.roles
            .iter()
            .filter(|r| r.role == ROLE_RELAYER_ID)
            .flat_map(|r| r.keys.iter())
            .find(|k| k.key == *key)
            .map_or(0, |k| k.flags)
    }

    /// Sets a relayer key's flags to `f(flags)`, adding its entry when missing.
    pub fn set_flags(&mut self, key: &PublicKey, f: impl FnOnce(u8) -> u8) {
        if let Some(k) = self.relayer().iter_mut().find(|k| k.key == *key) {
            k.flags = f(k.flags);
            return;
        }
        // a new entry takes its slot by the install rules, as `remember_install` and the seed do (WP10 review n1)
        let slot = install_slot(self, key);
        self.relayer().push(RoleKey { key: key.clone(), slot, flags: f(0) });
    }

    /// Drops a relayer key's entry (its DeleteKey succeeded, or its AddKey failed).
    pub fn remove(&mut self, key: &PublicKey) {
        self.relayer().retain(|k| k.key != *key);
    }

    /// The relayer keys carrying any of `mask`, in install order (the oldest first).
    pub fn with(&self, mask: u8) -> Vec<PublicKey> {
        self.roles
            .iter()
            .filter(|r| r.role == ROLE_RELAYER_ID)
            .flat_map(|r| r.keys.iter())
            .filter(|k| k.flags & mask != 0)
            .map(|k| k.key.clone())
            .collect()
    }
}

/// Writes `rl` (WP10's flag changes; an install's entry is `remember_install`'s).
pub fn save(rl: &Rl) {
    write_rl(rl);
}

/// `migrate` from code before 1.7.0 (plan §5.12, U4, G15): that code may have replaced, deleted or
/// re-installed keys without these flags, so they are cleared (slots kept), except a pause, which only
/// its owner lifts; the keys then fire by 1.7.0's rule from `ak` alone. Never fails.
pub fn clear_flags() {
    let st = stored();
    let Some(mut rl) = st.rl else { return };
    if rl.with(!F_REVOKED).is_empty() {
        return;
    }
    for r in rl.roles.iter_mut() {
        for k in r.keys.iter_mut() {
            // a pause survives a round trip through older code (WP10 review m4): never lifted by a downgrade
            k.flags &= F_REVOKED;
        }
    }
    write_rl(&rl);
}
