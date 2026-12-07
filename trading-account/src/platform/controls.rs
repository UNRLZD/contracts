//! The owner and device controls of the platform config (WP5 5c; plan §3.2 "Who can change what",
//! §3.3 "Owner and device controls" and "Owner consent that rides in a signature"; checklist
//! docs/money-flows/config-sync-restrictions.md rows F1-F20, C5-C9). Co-signing has no control here:
//! it is the platform's one switch (`cosign.relayer.on`, C70-26).
//!
//! Each body here runs from both owner doors (the predecessor `owner_*` methods below, owner + 1
//! yocto, and the matching `OwnerOp` in `owner_signed`), and the restrict-only ones also from the
//! device's `execute` (the R2-03 path: charged, never refused by the daily cap). Records are read
//! with `try_load` (a record this code can't read is E_STATE) and written with `save` (only what
//! changed).
use super::effective::Effective;
use super::model::*;
use super::records::*;
use super::{consent_bytes, event, save, start_sync, try_load_light, MIN_SYNC_GAS, OVR_NAMES};
use crate::*;
use near_sdk::serde_json;

/// `request_allocation`'s call to the factory's `allocate_config`: static gas, plus all leftover
/// (the factory forwards the payment to `receive_allocation` from it).
const GAS_ALLOCATE_CONFIG: u64 = 20;

/// Who acted, as events name it.
pub const BY_OWNER: &str = "owner";
pub const BY_DEVICE: &str = "device";

fn load() -> Records {
    try_load_light().unwrap_or_else(|_| fail("E_STATE"))
}

/// The identity of a follow-section item from the name the views and events give it
/// (`model::item_name`): `venues:<id>`, `taxed:<suffix>:<kind>`, `limits:<name>`,
/// `features:<NAME>`, `fee:fee_bps`, `fee:recipient`, `fee:key:<ed25519>`, `relayer:<key>`,
/// `cosign:relayer:<ed25519>`, `cosign:relayer:k`, `cosign:relayer:on`, `cosign:max_age`. Owner-accept
/// sections never pend, so they have no vetoable identity. Keys are taken in their canonical form.
pub fn item_key(name: &str) -> Option<ItemKey> {
    let (section, rest) = name.split_once(':')?;
    let account = |s: &str| s.parse::<AccountId>().ok().map(String::from);
    match section {
        "venues" => Some(ItemKey::new(S_VENUES, 0, &account(rest)?)),
        "taxed" => {
            let (suffix, kind) = rest.rsplit_once(':')?;
            let k = (0..4u8).find(|k| tax_kind_name(*k) == kind)?;
            (suffix.len() <= 64).then_some(())?;
            Some(ItemKey::new(S_TAXED, k, &account(suffix)?))
        }
        "limits" => Some(ItemKey::new(S_LIMITS, limit_index(rest)? as u8, "")),
        "features" => Some(ItemKey::new(S_FEATURES, FEATURES.iter().position(|f| *f == rest)? as u8, "")),
        "fee" => match rest {
            "fee_bps" => Some(ItemKey::new(S_FEE, FEE_BPS, "")),
            "recipient" => Some(ItemKey::new(S_FEE, FEE_RECIPIENT, "")),
            r => Some(ItemKey::new(S_FEE, FEE_KEY, &ed25519_str(&ed25519_bytes(r.strip_prefix("key:")?)?))),
        },
        "relayer" => {
            let pk: PublicKey = rest.parse().ok()?;
            matches!(pk.curve_type(), near_sdk::CurveType::ED25519 | near_sdk::CurveType::SECP256K1)
                .then(|| ItemKey::new(S_RELAYER, RELAYER_ADD, &String::from(&pk)))
        }
        "cosign" => match rest {
            "relayer:k" => Some(ItemKey::new(S_COSIGN, COSIGN_K, "")),
            "relayer:on" => Some(ItemKey::new(S_COSIGN, COSIGN_ON, "")),
            "max_age" => Some(ItemKey::new(S_COSIGN, COSIGN_MAX_AGE, "")),
            r => {
                let canon = cosign_key_canon(r.strip_prefix("relayer:")?)?;
                Some(ItemKey::new(S_COSIGN, COSIGN_KEY, &canon))
            }
        },
        _ => None,
    }
}

/// `items` (by name) or `all` (`all_of`): exactly one. E_CONFIG_ITEMS otherwise, E_CONFIG_ITEM for
/// a name that isn't an identity.
fn targets(
    items: Option<Vec<String>>,
    all: Option<bool>,
    all_of: impl FnOnce() -> Vec<ItemKey>,
) -> Vec<ItemKey> {
    match (items, all) {
        (None, Some(true)) => all_of(),
        (Some(v), None | Some(false)) if !v.is_empty() => {
            v.iter().map(|n| item_key(n).unwrap_or_else(|| fail("E_CONFIG_ITEM"))).collect()
        }
        _ => fail("E_CONFIG_ITEMS"),
    }
}

/// `Op::VetoConfig` and `owner_veto_config` (plan §3.3; F9, F10, F15): a veto by item identity,
/// never by content hash, so a re-publication with a trivial change can't re-arm it. A vetoed
/// pending item is dropped at once. The set stays until the owner lifts a veto and is bounded by
/// the registry size (MAX_VETOES); nothing is ever evicted.
/// - The device vetoes only identities pending on the account now (review Minor 3 a): the names it
///   gives that don't pend are skipped and listed, so a stolen device can't fill the set with junk
///   identities; a veto ahead of publication is the owner's.
/// - A device veto that would overflow the set fails closed (review Minor 3 b): follow turns off
///   instead (every pending item moves to available, nothing widens without the owner), with a
///   `config_veto_overflow{refused, by}` event, and the device's call succeeds. The owner's is
///   refused whole (E_VETOES_FULL).
pub(crate) fn veto(items: Option<Vec<String>>, all: Option<bool>, by: &str) {
    crate::close::assert_not_closing();
    let old = load();
    let mut new = old.clone();
    let device = by == BY_DEVICE;
    let keys = targets(items, all, || old.pq.items.iter().map(|p| p.key.clone()).collect());
    let pends = |k: &ItemKey| old.pq.items.iter().any(|p| p.key == *k);
    let (keys, skipped): (Vec<ItemKey>, Vec<ItemKey>) = keys.into_iter().partition(|k| !device || pends(k));
    let mut added = vec![];
    for k in keys {
        if !new.pv.items.contains(&k) {
            added.push(item_name(&k));
            new.pv.items.push(k);
        }
    }
    if new.pv.items.len() > MAX_VETOES {
        if !device {
            fail("E_VETOES_FULL");
        }
        // the identities it couldn't add are named `refused` (never read as applied vetoes)
        #[derive(Serialize)]
        #[serde(crate = "near_sdk::serde")]
        struct OverflowEv<'a> {
            refused: &'a [String],
            by: &'a str,
        }
        let s = serde_json::to_string(&OverflowEv { refused: &added, by }).unwrap_or_else(|_| fail("E_JSON"));
        event("config_veto_overflow", &s);
        return set_follow(false, by);
    }
    let dropped: Vec<String> =
        new.pq.items.iter().filter(|p| new.pv.vetoed(&p.key)).map(|p| item_name(&p.key)).collect();
    new.pq.items.retain(|p| !new.pv.vetoed(&p.key));
    save(&old, &new);
    #[derive(Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct VetoedEv<'a> {
        items: &'a [String],
        dropped: &'a [String],
        by: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        skipped: Option<Vec<String>>,
    }
    let skipped = device.then(|| skipped.iter().map(item_name).collect());
    let s = serde_json::to_string(&VetoedEv { items: &added, dropped: &dropped, by, skipped })
        .unwrap_or_else(|_| fail("E_JSON"));
    event("config_vetoed", &s);
}

/// `owner_lift_veto` (owner only, F12, F13): the item can pend again, with a fresh 72 h at the
/// next sync that reads it published.
pub(crate) fn lift_veto(items: Option<Vec<String>>, all: Option<bool>) {
    crate::close::assert_not_closing();
    let old = load();
    let mut new = old.clone();
    let keys = targets(items, all, || old.pv.items.clone());
    let lifted: Vec<String> = new.pv.items.iter().filter(|k| keys.contains(k)).map(item_name).collect();
    new.pv.items.retain(|k| !keys.contains(k));
    save(&old, &new);
    #[derive(Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct LiftedEv<'a> {
        items: &'a [String],
    }
    let s = serde_json::to_string(&LiftedEv { items: &lifted }).unwrap_or_else(|_| fail("E_JSON"));
    event("config_veto_lifted", &s);
}

/// An owner consent as an owner door takes it (plan §3.3 `oa`, §7.1 F7): the section and the
/// sha256 of its published text, matched by section and content hash (never the global `seq`).
/// `clear_oneclick` (oneclick only): the 2026-10-03 signers' consent also clears their own `1c`,
/// keeping the stricter bounds of the two.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct Accept {
    pub section: String,
    pub hash: Base58CryptoHash,
    #[serde(default)]
    pub clear_oneclick: bool,
}

impl Accept {
    pub fn summary(&self) -> String {
        let clear = if self.clear_oneclick { " clear_oneclick" } else { "" };
        format!("accept {} {}{clear}", self.section, String::from(&self.hash))
    }
    pub fn json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| fail("E_JSON"))
    }
}

/// The consent an `accept` names. A carried one counts only for the consent-carried sections
/// (oneclick, home, relayer, cosign; review m7); an explicit one may name any section.
/// C70-77 (Q9): `section` names a page (the unpaged sections keep their names).
fn consent_of(a: &Accept, explicit: bool) -> Result<Consent, &'static str> {
    let page = page_code(&a.section).ok_or("unknown_section")?;
    if a.clear_oneclick && page != PG_ONECLICK {
        return Err("clear_not_oneclick");
    }
    if !explicit && !consent_carried(page_section(page)) {
        return Err("not_carried");
    }
    Ok(Consent { section: page, hash: a.hash.into(), explicit, clear_oneclick: a.clear_oneclick })
}

/// Writes the consent into `oa` when the account can pay its storage from liquid NEAR now (a
/// carried one rides in any owner call, after its body, so it must never make that call fail for
/// storage).
fn store_paid(c: Consent) -> Result<(), &'static str> {
    let b = consent_bytes(c).ok_or("explicit_kept")?;
    let old = env::storage_read(K_OA).map(|v| v.len() as u64);
    let growth = match old {
        Some(n) => (b.len() as u64).saturating_sub(n),
        None => (K_OA.len() + b.len() + 40) as u64,
    };
    // v1.7 (C70-42 B5b): escrowed route fees never pay a consent record (`free_liquid`)
    if (growth as u128).saturating_mul(env::storage_byte_cost().as_yoctonear()) > crate::free_liquid() {
        return Err("storage");
    }
    env::storage_write(K_OA, &b);
    Ok(())
}

fn consent_event(c: &Consent) {
    let d = format!(
        "{{\"section\":\"{}\",\"hash\":\"{}\",\"explicit\":{},\"clear_oneclick\":{}}}",
        PAGES[c.section as usize],
        near_sdk::bs58::encode(c.hash).into_string(),
        c.explicit,
        c.clear_oneclick
    );
    event("config_consent_stored", &d);
}

fn consent_refused(section: Option<&str>, why: &str) {
    let sec = section.map_or_else(|| "null".to_string(), crate::jstr);
    event("config_consent_refused", &format!("{{\"section\":{sec},\"reason\":{}}}", crate::jstr(why)));
}

/// The carried consent of an owner door (plan §3.3 `oa`; checklist F8, C8), stored in `oa`
/// synchronously; the next sync is the fresh read that applies it only if the published hash
/// still matches. It never makes the owner's call fail: a consent that isn't stored is named in
/// `config_consent_refused{section, reason}` (unknown_section, not_carried, clear_not_oneclick,
/// explicit_kept, storage, invalid).
pub(crate) fn carry(a: Accept) {
    carry_beside(a, false)
}

/// `carry`, for a call that also sets the owner's own 1Click config (`sets_own_1c`): a
/// `clear_oneclick` consent there would make the next sync undo that same call, so it is ignored
/// and named (`conflict`, 5c review N6).
pub(crate) fn carry_beside(a: Accept, sets_own_1c: bool) {
    crate::close::assert_not_closing();
    if sets_own_1c && a.clear_oneclick {
        return consent_refused(Some(&a.section), "conflict");
    }
    match consent_of(&a, false).and_then(|c| store_paid(c.clone()).map(|_| c)) {
        Ok(c) => consent_event(&c),
        Err(why) => consent_refused(Some(&a.section), why),
    }
}

/// The predecessor door's carried consent: the optional `accept` argument next to the method's
/// own (near-sdk's typed arguments ignore fields they don't name, so every `owner_*` method takes
/// it). Called last by every predecessor owner door, after its body (5c review N2): the consent's
/// storage is paid from the liquid NEAR the body left, so a body that spends it all still
/// succeeds and the consent is refused (`storage`). A door's own argument is never named `accept`
/// (checked mechanically by a unit test).
pub(crate) fn carry_from_input() {
    carry_from_input_beside(false)
}

/// `carry_from_input` for `owner_set_oneclick_config` (5c review N6, `carry_beside`).
pub(crate) fn carry_from_input_beside_own_oneclick() {
    carry_from_input_beside(true)
}

fn has_accept_key(input: &[u8]) -> bool {
    use near_sdk::serde::de::{IgnoredAny, MapAccess, Visitor};
    use near_sdk::serde::{Deserialize, Deserializer};

    struct Probe(bool);
    impl<'de> Deserialize<'de> for Probe {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Probe;
                fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                    f.write_str("object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Probe, A::Error> {
                    let mut found = false;
                    while let Some(k) = map.next_key::<String>()? {
                        if k == "accept" {
                            found = true;
                        }
                        let _: IgnoredAny = map.next_value()?;
                    }
                    Ok(Probe(found))
                }
            }
            d.deserialize_map(V)
        }
    }
    serde_json::from_slice::<Probe>(input)
        .map(|p| p.0)
        .unwrap_or_else(|_| input.windows(8).any(|w| w == b"\"accept\""))
}

fn carry_from_input_beside(sets_own_1c: bool) {
    #[derive(Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Args {
        #[serde(default)]
        accept: Option<Accept>,
    }
    let Some(input) = env::input() else { return };
    match serde_json::from_slice::<Args>(&input) {
        Ok(Args { accept: None }) => {}
        Ok(Args { accept: Some(a) }) => carry_beside(a, sets_own_1c),
        // arguments whose `accept` can't be read (a duplicate key, review N1): named, never silent
        Err(_) if has_accept_key(&input) => consent_refused(None, "invalid"),
        Err(_) => {}
    }
}

/// `owner_clear_oneclick_config` (B-04): drops the owner's own 1Click config (`1c`, readable or
/// not), so the account follows the default again and a 1Click key rotation never needs code.
/// Event `oneclick_config_cleared{old}` (null when none was set or it can't be read).
/// UNR-D-04: true when custom (non-default) intents verifier is configured in `1c` and any intents route
/// is currently live (Funded/Pulled and unexpired).
pub(crate) fn custom_intents_busy() -> bool {
    let custom_intents = env::storage_read(crate::intents::K_ONECLICK)
        .and_then(|b| near_sdk::borsh::from_slice::<crate::intents::OneClickConfig>(&b).ok())
        .is_some_and(|c| c.intents.as_str() != crate::intents::DEFAULT_INTENTS);
    custom_intents && (crate::chain::intents_routes_live() || crate::upgrade::in_flight())
}

pub(crate) fn clear_oneclick_config() {
    // UNR-F-02: after a post-Phase-4 Q5 abort, clearing 1c must wait until
    // `sync_platform_config` restores `K_PC` (never silently revert to compiled `ONECLICK_MANAGER_KEY`).
    crate::close::assert_not_closing_or_abort_locked();
    if custom_intents_busy() {
        fail("E_Q_BUSY");
    }
    #[derive(near_sdk::serde::Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct ClearOcEv {
        old: Option<crate::intents::OneClickConfig>,
    }
    let old: Option<crate::intents::OneClickConfig> =
        env::storage_read(crate::intents::K_ONECLICK).and_then(|b| near_sdk::borsh::from_slice(&b).ok());
    env::storage_remove(crate::intents::K_ONECLICK);
    let data = serde_json::to_string(&ClearOcEv { old }).unwrap_or_else(|_| fail("E_JSON"));
    event("oneclick_config_cleared", &data);
}

/// A sync started inside an owner call fits in the gas this call has left (prepaid - used, review
/// Minor 2): earlier ops of a signed envelope may have attached most of it, and a sync that
/// doesn't fit must be skipped, never fail the owner's call.
fn sync_fits() -> bool {
    env::prepaid_gas().saturating_sub(env::used_gas()) >= Gas::from_tgas(MIN_SYNC_GAS)
}

/// `po` back into the records: kept once it exists, absent while it is all defaults.
fn put_po(old: &Records, new: &mut Records, po: Po) {
    new.po = if old.po.is_some() || po != Po::default() { Some(po) } else { None };
}

/// `owner_set_follow` and the device's `SetFollow{on:false}` (plan §3.2, §3.8; F1-F4). A change
/// either way drops every pending item: turning follow off moves them to available (nothing
/// applies without the owner, F3); turning it on re-pends what is published with a fresh 72 h
/// at the next sync (F2), never an old eta.
pub(crate) fn set_follow(on: bool, by: &str) {
    if on {
        crate::close::assert_not_closing_or_abort_locked();
    } else {
        crate::close::assert_not_closing();
    }
    let old = load();
    let mut new = old.clone();
    let mut po = old.po.clone().unwrap_or_default();
    let mut dropped = vec![];
    if po.follow != on {
        po.follow = on;
        dropped = new.pq.items.drain(..).map(|p| item_name(&p.key)).collect();
        put_po(&old, &mut new, po);
        save(&old, &new);
    }
    #[derive(Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct FollowEv<'a> {
        on: bool,
        by: &'a str,
        dropped: &'a [String],
    }
    let s = serde_json::to_string(&FollowEv { on, by, dropped: &dropped }).unwrap_or_else(|_| fail("E_JSON"));
    event("follow_set", &s);
}

/// An owner override (plan §3.3 `owner_venue_override(id, state)`, `owner_feature_override(bit,
/// state)`; checklist rule 5, C5): back to the platform's state, allowed, or switched off.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(crate = "near_sdk::serde")]
pub enum OverrideState {
    Platform,
    Enabled,
    Disabled,
}

impl OverrideState {
    pub fn name(&self) -> &'static str {
        match self {
            OverrideState::Platform => "platform",
            OverrideState::Enabled => "enabled",
            OverrideState::Disabled => "disabled",
        }
    }
}

/// Sets an owner override on `po` (plan §3.3, review M11; as built 8-9, the 5c duties and the 5c
/// review's Major 1). `Enabled` binds the restriction it answers when its target is restricted
/// now, at `min(seq, ps)`: `seq` is the `get_platform_state().seq` the owner's screen read. An
/// allow whose read is older than a restriction of its kind in force (`px.restricted_max_at`) is
/// refused (Err: that restriction's seq; 5c third pass Minor), so an escalation synced after the
/// read (a newer `restricted_at_seq`, `supersede` included) is never answered; the cap at `ps`
/// keeps a caller's `u64::MAX` from defeating M11. It is also
/// capped below a restriction of the same kind the account keeps in force without reading it
/// (`px.kept_at - 1`, 5c re-check Nit 2), so a readable re-publication of it supersedes the allow.
/// A bound of 0 is no bound. A target with no active restriction (a section switch-off) is
/// unbound: any restriction of it supersedes it.
/// At most MAX_BOUND bound overrides: a 17th is refused (E_OVERRIDE_BOUNDS_FULL) and none is
/// evicted, since an evicted bound would be silently cancelled at the next sync. Returns the bound.
fn owner_override(
    r: &mut Records,
    kind: u8,
    index: u16,
    state: OverrideState,
    restricted: bool,
    seq: u64,
) -> Result<Option<u64>, u64> {
    // a restriction of this kind newer than the owner's read is in force: the allow is stale and
    // nothing changes (5c third pass Minor; the caller names the refusal)
    let newest = r.px.as_ref().map(|px| px.restricted_max_at[kind as usize]).unwrap_or(0);
    if state == OverrideState::Enabled && restricted && seq < newest {
        return Err(newest);
    }
    // never past a restriction of this kind the account keeps in force unread (re-check Nit 2)
    let kept = r.px.as_ref().map(|px| px.kept_at[kind as usize]).unwrap_or(0);
    let cap = if kept > 0 { kept - 1 } else { u64::MAX };
    let at = seq.min(r.ps.unwrap_or(0)).min(cap);
    let mut po = r.po.clone().unwrap_or_default();
    let same = |b: &Bound| b.kind == kind && b.index == index;
    let bound = match state {
        OverrideState::Enabled => {
            let bind = restricted && at > 0;
            if bind && !po.bound.iter().any(same) && po.bound.len() >= MAX_BOUND {
                fail("E_OVERRIDE_BOUNDS_FULL");
            }
            po.set(kind, index, OVR_OWNER_ON);
            po.bound.retain(|b| !same(b));
            if bind {
                po.bound.push(Bound { kind, index, seq: at });
            }
            bind.then_some(at)
        }
        OverrideState::Disabled => {
            po.set(kind, index, OVR_OWNER_OFF);
            None
        }
        OverrideState::Platform => {
            po.set(kind, index, OVR_PLATFORM);
            None
        }
    };
    r.po = Some(po);
    Ok(bound)
}

/// The seq an allow answers: required on `Enabled` (E_OVERRIDE_SEQ), unused otherwise.
fn allow_seq(state: OverrideState, seq: Option<U64>) -> u64 {
    match (state, seq) {
        (OverrideState::Enabled, Some(s)) => s.0,
        (OverrideState::Enabled, None) => fail("E_OVERRIDE_SEQ"),
        _ => 0,
    }
}

/// The end of an owner call whose bodies wanted a sync (an explicit accept): at most one sync, started after every op and the carried consent (5c re-check
/// Minor: a sync started mid-envelope could starve the ops after it), and only if the gas left
/// then covers it; otherwise the next sync does the same. `deposit`: the predecessor door's 1
/// yocto, the signed door's 0 (it reads no deposit); neither pays a byte. Event
/// `config_owner_sync{started}`.
/// `pages`: the pages the accepts named (C70-77 §1.4: the sync reads only those).
pub(crate) fn finish_owner_sync(pages: u32, deposit: u128) {
    if pages == 0 {
        return;
    }
    let started = sync_fits();
    if started {
        start_sync(deposit, pages);
    }
    event("config_owner_sync", &format!("{{\"started\":{started}}}"));
}

/// An allow refused at the door: a restriction of its kind newer than the owner's read (`seen`) is
/// in force (`restricted_at`); nothing changed, the call goes on, the app re-reads and re-signs.
fn stale_allow(target: String, seen: u64, restricted_at: u64) {
    let data = format!(
        "{{\"target\":{},\"reason\":\"stale\",\"seen\":\"{seen}\",\"restricted_at\":\"{restricted_at}\"}}",
        crate::jstr(&target)
    );
    event("config_override_refused", &data);
}

fn override_event(target: String, index: usize, state: u8, by: &str, bound: Option<u64>) {
    let b = bound.map_or_else(|| "null".to_string(), |s| format!("\"{s}\""));
    let data = format!(
        "{{\"target\":{},\"index\":{index},\"state\":\"{}\",\"by\":{},\"bound_seq\":{b}}}",
        crate::jstr(&target),
        OVR_NAMES[state as usize & 3],
        crate::jstr(by),
    );
    event("config_override_set", &data);
}

/// W2c: the table index the views name a `px` / `po` slot by: an entry of the generation in flight is at `Vt::index`
/// (slot `OLD_SLOT0 + i`), any other slot is its own index.
fn table_index(r: &Records, slot: usize) -> usize {
    match (slot.checked_sub(OLD_SLOT0), r.vt.as_ref()) {
        (Some(i), Some(t)) => t.index(i as u8),
        _ => slot,
    }
}

impl TradingAccount {
    /// A venue's index in `px` / `po` (plan §3.3): its base position, else its applied overlay
    /// index. A venue the account doesn't hold (unknown, pending or removed) has none.
    fn venue_index(&self, r: &Records, id: &str) -> Option<usize> {
        let f = self.facts();
        if let Some(i) = f.base_index(id) {
            return Some(i);
        }
        // WP5b: the venue's own row, read by its id (a control's records read no venue row)
        let _ = r;
        match super::read_row(id).unwrap_or_else(|_| fail("E_STATE")) {
            Some(Val::Venue(Some(s))) => s.idx.map(|i| BASE_SLOTS + i as usize),
            // W2c: an entry of the generation in flight, at its own slot there
            Some(Val::Old(s)) => s.idx.map(|i| OLD_SLOT0 + i as usize),
            _ => None,
        }
    }

    /// The device's `DisableVenue{id, off}` (plan §3.2, §7.1 F5; checklist F16, C7): restrict-only.
    /// `off` switches the venue off for this account (an owner's own switch-off is kept, never
    /// downgraded to the device's); `off: false` sets only the device's own switch-off back to
    /// `Platform`, so it never enables a venue the platform has off and never lifts or replaces an
    /// owner's override (E_OWNER_OVERRIDE).
    fn device_venue(&mut self, id: &AccountId, off: bool) {
        let old = load();
        let mut new = old.clone();
        let i = self.venue_index(&old, id.as_str()).unwrap_or_else(|| fail("E_UNKNOWN_VENUE"));
        let mut po = old.po.clone().unwrap_or_default();
        let next = match (off, po.venue(i)) {
            (true, OVR_OWNER_OFF) => OVR_OWNER_OFF,
            (true, _) => OVR_DEVICE_OFF,
            (false, OVR_DEVICE_OFF | OVR_PLATFORM) => OVR_PLATFORM,
            (false, _) => fail("E_OWNER_OVERRIDE"),
        };
        po.set(BOUND_VENUE, i as u16, next);
        put_po(&old, &mut new, po);
        save(&old, &new);
        override_event(format!("venue:{id}"), table_index(&old, i), next, BY_DEVICE, None);
    }

    pub(crate) fn venue_override(&mut self, id: AccountId, state: OverrideState, seq: Option<U64>) {
        crate::close::assert_not_closing();
        let seq = allow_seq(state, seq);
        let old = load();
        let mut new = old.clone();
        let i = self.venue_index(&old, id.as_str()).unwrap_or_else(|| fail("E_UNKNOWN_VENUE"));
        // any of the four flags switched off is a restriction an allow answers (as built 8)
        // W2c: an entry in flight's flags are the transition's (`Vt::off`, by its index there)
        let restricted = match (i.checked_sub(OLD_SLOT0), old.vt.as_ref()) {
            (Some(j), Some(t)) => (0..4).any(|fl| t.venue_off(j, fl)),
            _ => old.px.as_ref().is_some_and(|px| (0..4).any(|fl| px.venue_off(i, fl))),
        };
        let bound = match owner_override(&mut new, BOUND_VENUE, i as u16, state, restricted, seq) {
            Ok(b) => b,
            Err(newest) => return stale_allow(format!("venue:{id}"), seq, newest),
        };
        save(&old, &new);
        let v = new.po.as_ref().map(|p| p.venue(i)).unwrap_or(OVR_PLATFORM);
        override_event(format!("venue:{id}"), table_index(&old, i), v, BY_OWNER, bound);
    }

    pub(crate) fn feature_override(&mut self, bit: u8, state: OverrideState, seq: Option<U64>) {
        crate::close::assert_not_closing();
        if !feature_known(bit as u32) {
            fail("E_FEATURE");
        }
        let seq = allow_seq(state, seq);
        let old = load();
        let mut new = old.clone();
        let restricted = old.px.as_ref().is_some_and(|px| px.feature_off(bit));
        let bound = match owner_override(&mut new, BOUND_FEATURE, bit as u16, state, restricted, seq) {
            Ok(b) => b,
            Err(newest) => return stale_allow(format!("feature:{}", FEATURES[bit as usize]), seq, newest),
        };
        save(&old, &new);
        let v = new.po.as_ref().map(|p| p.feature(bit)).unwrap_or(OVR_PLATFORM);
        override_event(format!("feature:{}", FEATURES[bit as usize]), bit as usize, v, BY_OWNER, bound);
    }

    /// `owner_relayer_override(public_key, allow)` (plan §3.5 `relayer`): `allow` answers the
    /// platform's refusal of that key for this account (bound to it); `false` returns the key to
    /// the platform's state. The key's platform slot is the one this account knows it by
    /// (compiled, or an applied addition); any other key is E_UNKNOWN_KEY.
    pub(crate) fn relayer_override(&mut self, public_key: PublicKey, allow: bool, seq: Option<U64>) {
        crate::close::assert_not_closing();
        if public_key.curve_type() == near_sdk::CurveType::MLDSA65 {
            fail("E_BAD_KEYS");
        }
        let state = if allow { OverrideState::Enabled } else { OverrideState::Platform };
        let seq = allow_seq(state, seq);
        let old = load();
        let mut new = old.clone();
        let f = self.facts();
        let key = String::from(&public_key);
        // 5d (the 5c duty): the slot `rl` recorded at the key's install wins; else the platform's
        // list now (compiled or an applied addition)
        let slot = super::roles::load_rl()
            .slot(super::roles::ROLE_RELAYER_ID, &public_key)
            .or_else(|| Effective::new(&old, f.creation_fee).relayer_approved(&key, &f))
            .unwrap_or_else(|| fail("E_UNKNOWN_KEY")) as usize;
        let restricted = old.px.as_ref().is_some_and(|px| px.key_refused(slot));
        let bound = match owner_override(&mut new, BOUND_RELAYER, slot as u16, state, restricted, seq) {
            Ok(b) => b,
            Err(newest) => return stale_allow(format!("relayer:{key}"), seq, newest),
        };
        save(&old, &new);
        let v = new.po.as_ref().map(|p| p.relayer(slot)).unwrap_or(OVR_PLATFORM);
        override_event(format!("relayer:{key}"), slot, v, BY_OWNER, bound);
    }

    /// `owner_accept_config(section, hash)` (plan §3.3, revision 8; checklist F5, F6): stores the
    /// consent in `oa`, exactly as a carried one but explicit (any section; it replaces that
    /// section's entry), and wants a sync at the end of the call (`finish_owner_sync`: the call's
    /// 1 yocto on the predecessor door, so it applies fixed-slot sections only). One apply path,
    /// the `seq`-checked sync; the consent survives a stale, short, failed or missing sync, so the
    /// owner's call never fails because of it.
    /// Returns the accepted page (bit per page) for the sync.
    pub(crate) fn accept_config(&mut self, a: Accept) -> u32 {
        crate::close::assert_not_closing();
        let c = consent_of(&a, true).unwrap_or_else(|why| {
            fail(if why == "unknown_section" { "E_CONFIG_SECTION" } else { "E_CONFIG_CONSENT" })
        });
        if a.clear_oneclick && custom_intents_busy() {
            fail("E_Q_BUSY");
        }
        if store_paid(c.clone()).is_err() {
            fail("E_CONSENT_STORAGE");
        }
        consent_event(&c);
        1 << c.section
    }

    /// One restrict-only control of the device's `execute` (plan §3.2 device row).
    pub(crate) fn device_control(&mut self, op: Op) {
        match op {
            Op::CancelAutoUpgrade {} => crate::upgrade::veto(BY_DEVICE),
            Op::VetoConfig { items, all } => veto(items, all, BY_DEVICE),
            // turning follow off narrows; on stays owner-only (F4)
            Op::SetFollow { on: false } => set_follow(false, BY_DEVICE),
            Op::SetFollow { on: true } => fail("E_RESTRICT_ONLY"),
            Op::DisableVenue { id, off } => self.device_venue(&id, off),
            // v1.7 (C70-81): the device's pause of the automation slot
            Op::PauseAutomation {} => self.pause(false),
            _ => fail("E_BAD_OP"),
        }
    }
}

crate::near_json! {
    /// Plan §3.3: veto pending widening items by identity (`items`, as `get_platform_state` names
    /// them, or any identity ahead of its publication), or every pending one (`all`).
    #[payable]
    pub fn owner_veto_config(&mut self, items: Option<Vec<String>>, all: Option<bool>) {
        self.assert_owner();
        veto(items, all, BY_OWNER);
        carry_from_input();
    }

    /// Plan §3.3, §3.8: follow the platform's widening config (on) or not (off: widening items
    /// wait for `owner_accept_config`; restrictions still apply, fee raises never).
    #[payable]
    pub fn owner_set_follow(&mut self, on: bool) {
        self.assert_owner();
        set_follow(on, BY_OWNER);
        carry_from_input();
    }

    /// Plan §3.3, §7.1 F6: the owner's override of a venue for this account. `Enabled` answers
    /// every switch-off of the venue (enabled, orderable, chain_leg, relayer), the platform's
    /// restriction it answers now and any later section switch-off, at the owner's own risk; a
    /// later restriction of the venue supersedes it (M11). `Disabled` switches it off;
    /// `Platform` returns to the platform's state (a device's switch-off included).
    /// `seq` (required with `Enabled`): the `get_platform_state().seq` the owner's screen read. An
    /// allow of a restricted venue is refused (`config_override_refused{stale}`, nothing changed,
    /// the call goes on) when a venue restriction newer than that read is in force; otherwise it
    /// binds `min(seq, ps, kept_at - 1)`, and a newer restriction supersedes it at the next sync
    /// (review Major 1, third pass Minor).
    #[payable]
    pub fn owner_venue_override(&mut self, id: AccountId, state: OverrideState, seq: Option<U64>) {
        self.assert_owner();
        self.venue_override(id, state, seq);
        carry_from_input();
    }

    /// Plan §3.5 `features`, §7.1 F6 (checklist C5): the owner's override of a feature bit.
    /// `seq`: as for `owner_venue_override`.
    #[payable]
    pub fn owner_feature_override(&mut self, bit: u8, state: OverrideState, seq: Option<U64>) {
        self.assert_owner();
        self.feature_override(bit, state, seq);
        carry_from_input();
    }

    /// Plan §3.5 `relayer`: allow a platform-refused relayer key for this account (`true`), or
    /// return it to the platform's state (`false`).
    /// `seq` (required with `allow: true`): as for `owner_venue_override`.
    #[payable]
    pub fn owner_relayer_override(&mut self, public_key: PublicKey, allow: bool, seq: Option<U64>) {
        self.assert_owner();
        self.relayer_override(public_key, allow, seq);
        carry_from_input();
    }

    /// Plan §3.3: accept a section's available and pending items now (`hash`: the sha256 of the
    /// section text as published). Stores the consent and starts a sync with the call's 1 yocto
    /// when the gas left covers it;
    /// that sync applies the section's items if the published hash still equals `hash`, minus
    /// restricted and tombstoned items. `clear_oneclick`: also clear the owner's own 1Click config.
    #[payable]
    pub fn owner_accept_config(
        &mut self,
        section: String,
        hash: Base58CryptoHash,
        clear_oneclick: Option<bool>,
    ) {
        self.assert_owner();
        let a = Accept { section, hash, clear_oneclick: clear_oneclick.unwrap_or(false) };
        let sync = self.accept_config(a);
        finish_owner_sync(sync, env::attached_deposit().as_yoctonear());
        carry_from_input();
    }

    /// Plan §3.3: lift vetoes (`items` by name, or `all`). Owner only.
    #[payable]
    pub fn owner_lift_veto(&mut self, items: Option<Vec<String>>, all: Option<bool>) {
        self.assert_owner();
        lift_veto(items, all);
        carry_from_input();
    }
}

#[near]
impl TradingAccount {
    /// Plan §3.3 storage rules, §3.6 / UNR-D-01 (2A): permissionless and payable. Self-allocates from
    /// attached deposit + liquid surplus above `owner_hold() + RESERVE` without calling the factory; if that
    /// budget is too small, forwards `attached_deposit` to `factory.allocate_config(owner)`. Refused while
    /// the account holds an allocation.
    #[payable]
    pub fn request_allocation(&mut self) {
        crate::close::assert_not_closing();
        if try_load_light().map_err(|_| "E_STATE").map(|r| r.px.is_some()).unwrap_or_else(|e| fail(e)) {
            fail("E_ALLOCATED");
        }
        let deposit = env::attached_deposit().as_yoctonear();
        let pre_liquid = crate::liquid_balance().saturating_sub(deposit);
        let surplus = pre_liquid.saturating_sub(self.owner_hold()).saturating_sub(crate::policy::RESERVE);
        let budget = deposit.saturating_add(surplus);
        if super::self_allocate(self.fee.fee_bps, budget, &crate::relayer_keys_or_empty()) {
            return;
        }
        Promise::new(crate::upgrade::factory_id())
            .function_call_weight(
                "allocate_config",
                format!("{{\"owner\":\"{}\"}}", self.owner).into_bytes(),
                NearToken::from_yoctonear(deposit),
                Gas::from_tgas(GAS_ALLOCATE_CONFIG),
                GasWeight(1),
            )
            .detach();
    }

    /// The factory's payment of the fixed allocation (its `allocate_config`; plan §3.6): accepted
    /// only from the factory and only while the account holds none (E_ALLOCATED). Everything
    /// attached is recorded as `platform_paid` (a close returns exactly that, CA14), and it must
    /// cover the storage it adds (E_ALLOCATION_DEPOSIT), so the account's NEAR never pays for it.
    #[payable]
    pub fn receive_allocation(&mut self) {
        crate::close::assert_not_closing();
        if env::predecessor_account_id() != crate::upgrade::factory_id() {
            fail("E_NOT_FACTORY");
        }
        let paid = env::attached_deposit().as_yoctonear();
        let before = env::storage_usage();
        ok(super::allocate(self.fee.fee_bps, paid));
        let added = env::storage_usage().saturating_sub(before) as u128;
        let used = added.saturating_mul(env::storage_byte_cost().as_yoctonear());
        if used > paid {
            fail("E_ALLOCATION_DEPOSIT");
        }
        // 5d2 (review Minor): this runs once after the update, so the relayer keys installed by
        // code before 1.7.0 get their `rl` entries here, from what the payment leaves (else at
        // the first sync whose deposit pays for them). The bytes (pinned in
        // `rl_sizes_are_pinned_for_wp8`): the allocation 2,058 B; with a first ed25519 key 2,149 B;
        // with the role cap of 8 secp256k1 keys 2,678 B (0.02678 N)
        let rl_missing =
            super::roles::seed(&mut super::roles::stored(), &crate::relayer_keys_or_empty(), paid - used);
        // `rl_missing` (review 2 m1): role keys the payment left without an entry (0 = none)
        event("config_allocated", &format!("{{\"platform_paid\":\"{paid}\",\"rl_missing\":{rl_missing}}}"));
    }

    /// B-04 (plan §3.3): drop the owner's own 1Click config; the account follows the default.
    #[payable]
    pub fn owner_clear_oneclick_config(&mut self) {
        self.assert_owner();
        clear_oneclick_config();
        carry_from_input();
    }
}
