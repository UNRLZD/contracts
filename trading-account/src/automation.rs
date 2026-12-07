//! v1.7 WP10 (plan §5.12, O-14, O-09; docs/money-flows/247-gas-key.md §2): the automation slot.
//!
//! The slot is the current key (`ak`), at most one `next` key (`F_NEXT` on its `rl` entry) and an
//! install in flight (`ai`). Every other key of the relayer role set (`ar`) is retired or dead.
//! - Only the current key and `next` fire, in `execute_order` and `fire_continuation`, and neither
//!   while the slot is paused: `E_AUTOMATION_RETIRED`. The first fire of `next` promotes it.
//! - C70-81 (plan D10, X70-01): an existing door's name keeps its 1.6.0 meaning. A revoke (the
//!   device's `revoke_automation`, `owner_revoke_automation`, the signed `revoke_automation`) vacates
//!   the slot and deletes its keys, as 1.6.0. The pause is its own door (the device's
//!   `PauseAutomation`, `owner_pause_automation`, the signed `pause_automation`): a refusal (the key
//!   is kept, nothing burns); a device pause is lifted by the device's `ResumeAutomation`, an owner
//!   pause only by the owner.
//! - A rotation or install always adds a NEW key (`E_KEY_IN_ROLE`, `E_SAME_KEY`), except the
//!   current plain key's same-key refill (one DeleteKey + AddKey batch). The old key is retired and
//!   deleted only when the account is not in flight, each DeleteKey in its own batch
//!   (`retry_dead_keys` and the automation doors; never inside a fire, whose gas is sized for its
//!   ops). A failed DeleteKey (a gas key above 1 N) leaves the key dead: refused, still a relayer.
//! - A gas key (NEP-611, `ag`) is written only by its AddKey's success callback; its fires charge
//!   no gas to the daily cap (the key pays it). `migrate` from code before 1.7.0 drops `ag`.
//! - The account never moves its own NEAR into a gas key: every AddKey here carries no funding, and the
//!   platform's top-up service funds the key from outside (docs/money-flows/automation-gas.md R1, queue-contract Q9).
use crate::platform::model::{LIMITS, L_GAS_KEY_NONCES, L_MAX_AUTOMATION_ALLOWANCE};
use crate::platform::roles::{self, ROLE_RELAYER_ID};
use crate::platform::roles::{F_DEAD, F_DELETING, F_NEXT, F_RETIRED, F_REVOKED, F_REV_DEVICE, F_REV_OWNER};
use crate::*;

/// Retired keys kept for deletion: past this, the oldest is deleted at once (plan §5.12).
pub const MAX_RETIRED: usize = 8;
/// `retry_dead_keys` and each automation door delete at most this many keys per call.
const MAX_DELETES: usize = 4;
/// What one DeleteKey costs the call that schedules it: its callback's budget and about 1.7 TGas of receipt fees
/// (the DeleteKey batch and the callback's receipt; protocol 86 fees, WP10 review B-1).
pub(crate) const DELETE_COST: u64 = GAS_RELAYER_DELETE_CB + 2 * TGAS;
/// The storage an install adds to the account's own records (`ar`, `rl` and `ag` entries, `ai` while it is in flight,
/// and the record keys they may create) for an ed25519 key: the bound the RESERVE check of a new key uses with the
/// key's own stake. Measured in the sandbox (A11): a 4-lane ed25519 gas key's install added 829 B, the key's 521 B
/// (step 0 fact 5) and 308 B of records; bounded at 400.
const INSTALL_RECORD_BYTES: u128 = 400;

/// What installing `key` adds to the account's storage, the AddKey's stake included (A11): the ed25519 figures above,
/// plus the bytes a longer key (secp256k1: 65 B in borsh, ed25519 33) adds to each record holding it: the access key
/// and one nonce record per lane on the protocol's side, `ar`, `rl`, `ag` and `ai` on ours (sandbox A11 measures both
/// key types).
pub(crate) fn install_bytes(key: &PublicKey, lanes: Option<u32>) -> u128 {
    let wire_extra = (key.as_bytes().len() as u128).saturating_sub(33);
    // NEAR Protocol 88 stores ML-DSA-65 access keys as 33-byte handles in the trie; contract
    // records (`ar`, `rl`, `ag`, `ai`) still store the full wire key (4 copies).
    let trie_extra = if key.curve_type() == near_sdk::CurveType::MLDSA65 { 0 } else { wire_extra };
    let n = lanes.unwrap_or(0) as u128;
    lanes.map_or(187, |_| 189 + 83 * n) + INSTALL_RECORD_BYTES + trie_extra * (1 + n) + wire_extra * 4
}
/// What a call keeps for its own work after a sweep (writing `rl`, the contract's state and its event).
pub(crate) const SWEEP_KEEP: u64 = 2 * TGAS;

/// How an install lands (its callback's `kind`): `now` = it becomes the current key and the old one
/// is retired (the owner door, `retire_now`, init); `next` = it becomes `next`; `refill` = the
/// current plain key re-added with a fresh allowance.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", rename_all = "snake_case")]
pub enum AutomationMode {
    Next,
    RetireNow,
}

#[near(serializers = [borsh])]
#[derive(Default)]
struct Ag {
    v: u8,
    /// (role, key, nonce lanes) of every gas key a successful AddKey installed.
    keys: Vec<(u8, PublicKey, u32)>,
}

fn ag() -> Ag {
    env::storage_read(K_GAS_KEYS)
        .and_then(|b| near_sdk::borsh::from_slice::<Ag>(&b).ok())
        .filter(|a| a.v == 1)
        .unwrap_or_default()
}

/// The nonce lanes of a gas key of the relayer role (None: a plain key, or one this code can't
/// tell is a gas key: the safe side, today's gas charge applies).
pub(crate) fn gas_lanes(pk: &PublicKey) -> Option<u32> {
    ag().keys.iter().find(|(r, k, _)| *r == ROLE_RELAYER_ID && k == pk).map(|x| x.2)
}

pub(crate) fn ag_set(pk: &PublicKey, lanes: Option<u32>) {
    let mut a = ag();
    let n = a.keys.len();
    a.keys.retain(|(r, k, _)| !(*r == ROLE_RELAYER_ID && k == pk));
    if lanes.is_none() && a.keys.len() == n {
        return;
    }
    a.keys.extend(lanes.map(|l| (ROLE_RELAYER_ID, pk.clone(), l)));
    a.v = 1;
    if a.keys.is_empty() {
        env::storage_remove(K_GAS_KEYS);
    } else {
        env::storage_write(K_GAS_KEYS, &near_sdk::borsh::to_vec(&a).unwrap_or_else(|_| fail("E_STATE")));
    }
}

fn installing() -> Option<PublicKey> {
    env::storage_read(K_INSTALLING).and_then(|b| near_sdk::borsh::from_slice(&b).ok())
}

fn set_current(pk: Option<&PublicKey>) {
    match pk {
        Some(k) => {
            env::storage_write(K_AUTOMATION, &near_sdk::borsh::to_vec(k).unwrap_or_else(|_| fail("E_STATE")))
        }
        None => env::storage_remove(K_AUTOMATION),
    };
}

fn event(name: &str, data: &str) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{data}}}"
    ));
}

fn key_event(name: &str, pk: &PublicKey, extra: &str) {
    event(name, &format!("{{\"public_key\":{}{extra}}}", jstr(&String::from(pk))));
}

fn retire(rl: &mut roles::Rl, pk: &PublicKey) {
    rl.set_flags(pk, |f| (f & !F_NEXT) | F_RETIRED);
}

/// The slot's keys: current, `next`, and an install in flight.
fn slot(rl: &roles::Rl, cur: &Option<PublicKey>) -> Vec<PublicKey> {
    let mut v: Vec<PublicKey> = cur.iter().cloned().collect();
    for k in rl.with(F_NEXT).into_iter().chain(installing()) {
        if !v.contains(&k) {
            v.push(k);
        }
    }
    v
}

/// `migrate` from code before 1.7.0, after `roles::clear_flags`: every relayer key but the current
/// one and an install in flight is a retirement of that code whose DeleteKey failed or is still in
/// flight; it is flagged retired, so `retry_dead_keys` deletes it (a raced DeleteKey: `key_deleted`).
pub(crate) fn seed_retired(cur: Option<PublicKey>) {
    let ai = installing();
    let mut rl = roles::load_rl();
    let old: Vec<PublicKey> = relayer_keys_or_empty()
        .into_iter()
        .filter(|k| Some(k) != cur.as_ref() && Some(k) != ai.as_ref())
        .collect();
    if !old.is_empty() {
        for k in old.iter() {
            retire(&mut rl, k);
        }
        roles::save(&rl);
    }
}

/// The install batch of every door: `to` joins the relayer role set before its AddKey can land
/// (C1-M1); a gas key (`lanes`) has no allowance (step 0 fact 1). `cur` = the current key.
pub(crate) fn install_init(to: PublicKey, allowance: u128, lanes: Option<u32>, init_slots: &[(String, u8)]) {
    save_relayer_keys(std::slice::from_ref(&to));
    roles::remember_init_install(&to, init_slots);
    install_promise(false, to, allowance, lanes, true, "now");
}

pub(crate) fn install(
    cur: Option<PublicKey>,
    to: PublicKey,
    allowance: u128,
    lanes: Option<u32>,
    kind: &str,
) {
    if env::storage_has_key(K_INSTALLING) {
        fail("E_AUTOMATION_BUSY");
    }
    let rl = roles::load_rl();
    let refill = cur.as_ref() == Some(&to);
    if refill {
        // never convert in place: the plain key's in-flight refund would land in the float
        if lanes.is_some() || gas_lanes(&to).is_some() {
            fail("E_SAME_KEY");
        }
        if rl.flags(&to) & F_DELETING != 0 {
            fail("E_KEY_IN_ROLE");
        }
    } else if is_relayer(&to) {
        fail("E_KEY_IN_ROLE");
    }
    let added = relayer_role_add(&to);
    if !refill {
        // v1.7 (WP5 5d): a platform key's slot is remembered in `rl` at its install
        roles::remember_install(&to, &relayer_keys());
    }
    install_promise(refill, to, allowance, lanes, added, kind);
}

fn install_promise(
    refill: bool,
    to: PublicKey,
    allowance: u128,
    lanes: Option<u32>,
    added: bool,
    kind: &str,
) {
    env::storage_write(K_INSTALLING, &near_sdk::borsh::to_vec(&to).unwrap_or_else(|_| fail("E_STATE")));
    let me = env::current_account_id();
    let mut p = Promise::new(me.clone());
    if refill {
        p = p.delete_key(to.clone());
    }
    p = match lanes {
        Some(n) => p.add_gas_key_allowance_function_call(
            to.clone(),
            n,
            near_sdk::Allowance::Unlimited,
            me.clone(),
            AUTOMATION_METHODS.into(),
        ),
        None => p.add_access_key_allowance(
            to.clone(),
            near_sdk::Allowance::limited(NearToken::from_yoctonear(allowance))
                .unwrap_or_else(|| fail("E_ALLOWANCE")),
            me.clone(),
            AUTOMATION_METHODS,
        ),
    };
    let kind = if refill { "refill" } else { kind };
    let lanes = lanes.map_or(String::new(), |n| format!(",\"lanes\":{n}"));
    p.then(
        Promise::new(me).function_call(
            "on_automation_set",
            format!(
                "{{\"public_key\":{},\"old\":null,\"added\":{added},\"kind\":\"{kind}\"{lanes}}}",
                jstr(&String::from(&to))
            )
            .into_bytes(),
            NearToken::from_yoctonear(0),
            Gas::from_gas(GAS_AUTOMATION_CB),
        ),
    )
    .detach();
}

impl TradingAccount {
    /// Every `execute_order` (orders and continuations) signed by a relayer key: only the current
    /// key or `next` fires, neither while paused (`E_AUTOMATION_RETIRED`); `next`'s first fire
    /// promotes it and retires the old key (`automation_promoted`). A panic later in the fire
    /// reverts the promotion with it.
    pub(crate) fn fire_key(&mut self, pk: &PublicKey) {
        let mut rl = roles::load_rl();
        let f = rl.flags(pk);
        let cur = self.automation_key();
        let current = cur.as_ref() == Some(pk);
        if f & (F_REVOKED | F_RETIRED | F_DEAD) != 0 || !(current || f & F_NEXT != 0) {
            fail("E_AUTOMATION_RETIRED");
        }
        if !current {
            // UNR-D-08: never let a refused F_NEXT key self-promote or retire a healthy current key
            if self.dispatch_tolerant().is_some_and(|d| d.key_refused(pk)) {
                return;
            }
            set_current(Some(pk));
            rl.set_flags(pk, |x| x & !F_NEXT);
            if let Some(o) = cur {
                retire(&mut rl, &o);
            }
            roles::save(&rl);
            key_event("automation_promoted", pk, "");
        }
    }

    /// Schedules the DeleteKey of retired keys (and, with `dead`, of dead ones after them, so a key that can never be
    /// deleted never starves a retired one; never a slot key) when the account is not in flight, so every refund of
    /// their fires has landed on them (step 0 fact 8); past `MAX_RETIRED` retired keys, of the oldest at once. At most
    /// `MAX_DELETES`, and only as many as the gas left beyond `keep` pays (the rest wait for `retry_dead_keys`).
    pub(crate) fn sweep_keys(&mut self, dead: bool, keep: u64) {
        let mut rl = roles::load_rl();
        let held = slot(&rl, &self.automation_key());
        let free = |k: &PublicKey| rl.flags(k) & F_DELETING == 0 && !held.contains(k);
        let retired: Vec<PublicKey> =
            rl.with(F_RETIRED).into_iter().filter(|k| rl.flags(k) & F_DEAD == 0).collect();
        let mut pick: Vec<PublicKey> = retired.iter().filter(|k| free(k)).cloned().collect();
        if dead {
            pick.extend(rl.with(F_DEAD).into_iter().filter(|k| free(k)));
        }
        // nothing to delete: no in-flight scan, nothing written (review m1)
        if pick.is_empty() {
            return;
        }
        if crate::upgrade::in_flight() {
            pick.retain(|k| rl.flags(k) & F_DEAD == 0);
            pick.truncate(retired.len().saturating_sub(MAX_RETIRED));
        }
        let room = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas()).saturating_sub(keep);
        let n = MAX_DELETES.min((room / DELETE_COST) as usize);
        if pick.is_empty() || n == 0 {
            return;
        }
        for k in pick.into_iter().take(n) {
            rl.set_flags(&k, |f| f | F_DELETING);
            retire_relayer_key(k);
        }
        roles::save(&rl);
    }

    /// The owner door (`owner_set_automation_key`, its signed op) and the device's
    /// `RotateAutomation`. `owner`: any key, `retire_now`; a device rotates only from a key that is
    /// or was platform-listed to an approved, unrefused one (O-09).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rotate(
        &mut self,
        to: PublicKey,
        allowance: u128,
        gas_key: bool,
        lanes: Option<u32>,
        mode: Option<AutomationMode>,
        owner: bool,
        max_in: u128,
    ) {
        crate::close::assert_not_closing();
        if to.curve_type() == near_sdk::CurveType::MLDSA65 {
            fail("E_BAD_KEYS");
        }
        let now = env::block_timestamp();
        let cur = self.automation_key();
        // the owner door never reads the config (a record this code can't read never blocks it):
        // its lanes default to the compiled default; a device's to the effective `gas_key_nonces`
        let d = (!owner).then(|| self.dispatch(now));
        let def = d.as_ref().map_or(LIMITS[L_GAS_KEY_NONCES].default, |d| d.limit(L_GAS_KEY_NONCES));
        let lanes = gas_key.then(|| lanes.unwrap_or(def as u32));
        if lanes.is_some_and(|n| n == 0 || n as u128 > LIMITS[L_GAS_KEY_NONCES].ceiling) {
            fail("E_LANES");
        }
        if !gas_key && allowance < MIN_AUTOMATION_ALLOWANCE {
            fail("E_ALLOWANCE");
        }
        let mode = match d {
            None => AutomationMode::RetireNow,
            Some(d) => {
                // a device: from a listed key (an owner-chosen key stays owner-only), to an approved one
                let from = cur.clone().unwrap_or_else(|| fail("E_NO_KEY"));
                if !d.was_listed(&from) {
                    fail("E_AUTOMATION_KEY");
                }
                if !d.relayer_set().iter().any(|(_, k)| *k == String::from(&to)) || d.key_refused(&to) {
                    fail("E_KEY_REFUSED");
                }
                if !gas_key {
                    // O-09: the granted allowance counts toward the day's spend (RD8-1)
                    if allowance > d.limit(L_MAX_AUTOMATION_ALLOWANCE) {
                        fail("E_ALLOWANCE");
                    }
                    ok(check_caps(&mut self.day, &self.caps, now, allowance, max_in));
                }
                mode.unwrap_or(AutomationMode::Next)
            }
        };
        let kind = if mode == AutomationMode::Next { "next" } else { "now" };
        // plan §5.12 rule 8 (A11) + UNR-E-06: the new key's storage stake and the account's own records of it come out
        // of liquid NEAR leaving owner_hold() + RESERVE (`install_bytes`), held in K_KEY_HOLD until `automation_set`.
        if cur.as_ref() != Some(&to) {
            let stake = install_bytes(&to, lanes).saturating_mul(env::storage_byte_cost().as_yoctonear());
            ok(check_reserve(liquid_balance().saturating_sub(self.owner_hold()), stake));
            crate::push_key_hold(crate::key_hold_tag(b"au", to.as_bytes()), stake);
        }
        // the install after the sweep keeps its own budget (its callback, fees and run)
        self.sweep_keys(false, GAS_AUTOMATION_CB + 5 * TGAS);
        if !owner {
            key_event("automation_rotated", &to, &format!(",\"mode\":\"{kind}\",\"gas_key\":{gas_key}"));
        }
        install(cur, to, allowance, lanes, kind);
    }

    /// Revoke, 1.6.0's meaning (cca18512 lib.rs `clear_automation`, :2795), on every door of that
    /// name and `owner_remove_key` of the current key: the slot (current, `next`, an install in
    /// flight) is vacated and its keys deleted, each a relayer until its DeleteKey is confirmed
    /// (C1-M1; `on_relayer_key_deleted` logs 1.6.0's `relayer_key_deleted{public_key, ok}`), and
    /// 1.6.0's `automation_revoked` with `data: {}` when the slot held a key (an empty slot: nothing,
    /// as 1.6.0). A plain key's DeleteKey goes now, as 1.6.0 (its refunds land on the account whether
    /// or not the key exists). A gas key's goes now unless the account is in flight: its refunds
    /// land on the key (247-gas-key.md rule 6), so it waits, retired (refused), for `retry_dead_keys`
    /// or the next automation door; its float burns at <= 1 N, else the key is dead. A key whose
    /// AddKey is still in flight is retired too, never current (every receipt kind, 1.6.0's too), and
    /// `F_DELETING` keeps it from a DeleteKey until its callback lands. The DeleteKeys go as the gas
    /// left pays (`DELETE_COST` each, as `sweep_keys`): a revoke never fails for gas (1.6.0's ran at
    /// near-workspaces' 10 TGas default; 1.7.0's callback budget is 8.2 TGas), and a key that does
    /// not fit waits retired (refused at once) for `retry_dead_keys` or the next automation door.
    pub(crate) fn revoke(&mut self) {
        let mut rl = roles::load_rl();
        let cur = self.automation_key();
        let keys = slot(&rl, &cur);
        if keys.is_empty() {
            return;
        }
        let ai = installing();
        if let Some(k) = &cur {
            // PROMISEORDER-001: a legacy (<= 1.4.1) set is materialized before `ak` goes, so the
            // key stays a relayer until its DeleteKey is confirmed
            relayer_role_ensure(k);
        }
        for k in keys.iter() {
            retire(&mut rl, k);
        }
        if let Some(k) = &ai {
            rl.set_flags(k, |f| f | F_DELETING);
        }
        set_current(None);
        env::storage_remove(K_INSTALLING);
        let landed: Vec<PublicKey> = keys.into_iter().filter(|k| Some(k) != ai.as_ref()).collect();
        // the in-flight read only when a gas key waits on it
        let hold = landed.iter().any(|k| gas_lanes(k).is_some()) && crate::upgrade::in_flight();
        let room =
            env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas()).saturating_sub(SWEEP_KEEP);
        let now: Vec<PublicKey> = landed
            .into_iter()
            .filter(|k| !(hold && gas_lanes(k).is_some()))
            .take((room / DELETE_COST) as usize)
            .collect();
        for k in now.iter() {
            rl.set_flags(k, |f| f | F_DELETING);
        }
        roles::save(&rl);
        for k in now {
            retire_relayer_key(k);
        }
        event("automation_revoked", "{}");
        self.sweep_keys(false, SWEEP_KEEP);
    }

    /// C70-50 (Phase 2): vacates the automation slot (setting `ak` and any `next` key to `F_RETIRED`
    /// in `ar`/`rl`, clearing `ak`/`ai`) without spawning `sweep_keys`, because Phase 2 itself runs the
    /// paged `DeleteKey` batches and tracks `undeletable` gas keys in `cz`.
    pub(crate) fn revoke_for_close(&mut self) {
        let mut rl = roles::load_rl();
        let cur = self.automation_key();
        let keys = slot(&rl, &cur);
        if keys.is_empty() {
            return;
        }
        if let Some(k) = &cur {
            relayer_role_ensure(k);
        }
        for k in keys.iter() {
            retire(&mut rl, k);
        }
        set_current(None);
        env::storage_remove(K_INSTALLING);
        roles::save(&rl);
        event("automation_revoked", "{}");
    }

    /// Pause (v1.7, C70-81: a new door; until then 1.7.0's revoke did this): a refusal of the whole
    /// slot (current, `next`, an install in flight), the keys kept, nothing burns. A rotation
    /// inherits it; `resume` lifts it. `automation_paused{by}`.
    pub(crate) fn pause(&mut self, owner: bool) {
        crate::close::assert_not_closing();
        let mut rl = roles::load_rl();
        let keys = slot(&rl, &self.automation_key());
        let bit = if owner { F_REV_OWNER } else { F_REV_DEVICE };
        for k in keys.iter() {
            rl.set_flags(k, |f| f | bit);
        }
        roles::save(&rl);
        event("automation_paused", &format!("{{\"by\":\"{}\"}}", if owner { "owner" } else { "device" }));
    }

    /// Lifts a pause: the device lifts only its own (never the owner's, `E_OWNER_REVOKED`, nor a
    /// platform refusal of the current key, `E_KEY_REFUSED`); the owner lifts both.
    pub(crate) fn resume(&mut self, owner: bool) {
        crate::close::assert_not_closing();
        let mut rl = roles::load_rl();
        let cur = self.automation_key();
        let keys = slot(&rl, &cur);
        if !owner {
            if keys.iter().any(|k| rl.flags(k) & F_REV_OWNER != 0) {
                fail("E_OWNER_REVOKED");
            }
            if cur.as_ref().is_some_and(|k| self.dispatch(env::block_timestamp()).key_refused(k)) {
                fail("E_KEY_REFUSED");
            }
        }
        let clear = if owner { F_REVOKED } else { F_REV_DEVICE };
        for k in keys.iter() {
            rl.set_flags(k, |f| f & !clear);
        }
        roles::save(&rl);
        event("automation_resumed", &format!("{{\"by\":\"{}\"}}", if owner { "owner" } else { "device" }));
    }

    /// `on_automation_set`'s body. `kind` None = a 1.6.0 receipt (DeleteKey(old) + AddKey(new) in
    /// one batch). A key whose AddKey lands after `ai` stopped naming it (a vacate, or a later
    /// install) is retired, never current (fourth pass m8). A rotation inherits the slot's pause.
    pub(crate) fn automation_set(
        &mut self,
        pk: PublicKey,
        old: Option<PublicKey>,
        added: Option<bool>,
        kind: Option<String>,
        lanes: Option<u32>,
    ) {
        crate::release_key_hold(crate::key_hold_tag(b"au", pk.as_bytes()));
        let mine = installing().as_ref() == Some(&pk);
        if mine {
            env::storage_remove(K_INSTALLING);
        }
        let mut rl = roles::load_rl();
        let cur = self.automation_key();
        // a key the owner retired while its AddKey was in flight (a revoke) never becomes
        // current; its DeleteKey may go from now on (a failed refill leaves it installed)
        let vacated = rl.flags(&pk) & F_RETIRED != 0;
        if vacated {
            rl.set_flags(&pk, |f| f & !F_DELETING);
        }
        if !near_sdk::is_promise_success() {
            // a failed AddKey proves the key was never installed: it leaves the set
            if added.unwrap_or(false) && cur.as_ref() != Some(&pk) {
                relayer_role_remove(&pk);
                rl.remove(&pk);
            }
            roles::save(&rl);
            return event("automation_set_failed", "{}");
        }
        let Some(kind) = kind else {
            // a 1.6.0 receipt: DeleteKey(old) + AddKey(pk) landed in one batch
            if let Some(o) = old {
                relayer_role_remove(&o);
                rl.remove(&o);
            }
            relayer_role_ensure(&pk);
            if !vacated {
                set_current(Some(&pk));
            }
            roles::save(&rl);
            return event("automation_set", "{}");
        };
        // every landed 1.7.0 AddKey writes the key's kind: a plain re-install of a key a stale `ag` entry names would
        // otherwise skip the gas charge (review m2)
        ag_set(&pk, lanes);
        let rev = cur.as_ref().map_or(0, |c| rl.flags(c) & F_REVOKED);
        match (mine && !vacated, kind.as_str()) {
            // the current key's own refill whose marker a migrate dropped (it reads `ai` = `ak` as stale) stays current
            (false, _) if cur.as_ref() == Some(&pk) && !vacated => {}
            (false, _) => retire(&mut rl, &pk),
            (true, "next") => {
                for n in rl.with(F_NEXT).iter().filter(|n| **n != pk) {
                    retire(&mut rl, n);
                }
                rl.set_flags(&pk, |f| f | F_NEXT | rev);
            }
            (true, "now") => {
                set_current(Some(&pk));
                rl.set_flags(&pk, |f| (f & !F_NEXT) | rev);
                // the old key, and an unfired `next` (it would otherwise promote over this one)
                for o in cur
                    .iter()
                    .chain(rl.with(F_NEXT).iter())
                    .filter(|o| **o != pk)
                    .cloned()
                    .collect::<Vec<_>>()
                {
                    retire(&mut rl, &o);
                }
            }
            _ => {}
        }
        roles::save(&rl);
        // plan §5.9: `automation_next_set` for a `next`, else `automation_set` (1.6.0's name)
        let name = if mine && !vacated && kind == "next" { "automation_next_set" } else { "automation_set" };
        let current = self.automation_key().as_ref() == Some(&pk);
        key_event(name, &pk, &format!(",\"kind\":\"{kind}\",\"current\":{current}"));
    }

    /// `on_relayer_key_deleted` / `on_relayer_key_cleared`: a key leaves the role set only on a
    /// successful DeleteKey (never a slot key); a failed one leaves it dead (a gas key above 1 N
    /// is still there: dropping it would make it a device, review M5).
    pub(crate) fn key_deleted(&mut self, pk: &PublicKey, ok: bool) {
        let mut rl = roles::load_rl();
        let held = slot(&rl, &self.automation_key()).contains(pk);
        if held {
            // a slot key is never removed or marked dead here (RA4-1): it is still the slot's
            rl.set_flags(pk, |f| f & !F_DELETING);
        } else if ok || !is_relayer(pk) {
            // deleted, or already out of the set (two DeleteKeys raced: the other one landed)
            relayer_role_remove(pk);
            rl.remove(pk);
            ag_set(pk, None);
        } else {
            rl.set_flags(pk, |f| (f & !F_DELETING) | F_DEAD);
            key_event("relayer_key_dead", pk, "");
        }
        roles::save(&rl);
    }
}
