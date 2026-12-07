//! v1.6 future-proofing (docs/audit/v160-future-proofing.md F-01, F-02, F-03, F-19; spec §6.1):
//! opt-in auto-upgrade to factory-approved code (v1.7, WP4: at once; 1.6.0 waited 72 h), the
//! state-version key, and the owner's rescue of assets no other flow can move.
use crate::*;

/// `au`: the owner's auto-upgrade setting and its pending / vetoed hashes (borsh).
pub const K_AUTO_UPGRADE: &[u8] = b"au";
/// `ch`: the code hash the last signed / auto upgrade installed (written by the new code itself,
/// in the upgrade batch). Absent = unknown (an account created with its code, or upgraded by the
/// predecessor door).
pub const K_CODE_HASH: &[u8] = b"ch";
/// `sv`: state version (u32 LE). 160 = TA 1.6.0 layout, 170 = TA 1.7.0; `migrate` dispatches on
/// it. v1.7 (plan §5.12, M15): no upgrade door removes it any more, and every installable code
/// (>= 1.6.0, the old-code guard) writes it in `migrate`, so at `migrate` entry: absent or < 170 =
/// a hop from <= 1.6.0 code; 170 = a same-version reinstall (nothing foreign ran); > 170 = a
/// downgrade from later code, refused (`E_STATE_VERSION`, Q-F).
pub const K_STATE_VERSION: &[u8] = b"sv";
pub const STATE_VERSION: u32 = 170;
/// C70-66 (D11, forward only): the published account code of every earlier release, (version, code hash), as
/// docs/contract-report.md records each reproducible build (mainnet ran 1.5.0 and 1.6.0). The factory approves one
/// hash, so a rollback that re-approved one of these would pull accounts down: the permissionless auto-apply, its
/// schedule and the signed `upgrade` op never install one (`earlier_release`), on every account, whatever it records
/// as installed. The owner's own predecessor door `owner_upgrade` still does (the owner's risk; `migrate` keeps
/// reading a later `sv`). A rollback is `approved = []`. Each release adds the code it replaces: the unit check
/// `c70_66_earlier_releases_match_the_published_record` (tests/v170_owner.rs) fails until it does.
pub const EARLIER_RELEASES: [(&str, &str); 5] = [
    ("1.6.0", "53kXHafSbLaYp8ZNbmgwDnWXrz8DtrpEvvQAHzNmY6Fu"),
    ("1.5.0", "G2Rfp2PCJrLNSnsknmT2npcMZYje5Zg8fAUL4DPzgmCD"),
    ("1.4.8", "F42ovtTDyMNt1oZTbpxiijajTBdbMU26WKLxoSBj2t7r"),
    ("1.4.7", "BGL5djpSQjLeAcxRSemA4QY6jRaV9JVe8fPHpS6HeQy9"),
    ("1.4.6", "8izy9cwgboerCGnzXjmVC2mCr7HqWStWhhpmSqomb8oQ"),
];

/// C70-66: `h` is the published code of an earlier release.
pub fn earlier_release(h: &[u8; 32]) -> bool {
    let s = b58(h);
    EARLIER_RELEASES.iter().any(|(_, e)| *e == s)
}

/// C70-66: the factory's approved hashes without the earlier releases, and the first one left out (named in the
/// refusal when nothing else is left), so a re-approved earlier release is never picked and never blocks a later one.
fn later_only(approved: Vec<[u8; 32]>) -> (Vec<[u8; 32]>, Option<[u8; 32]>) {
    let (earlier, later): (Vec<[u8; 32]>, Vec<[u8; 32]>) = approved.into_iter().partition(earlier_release);
    (later, earlier.first().copied())
}

fn drop_reason(p: &[u8; 32]) -> &'static str {
    if earlier_release(p) {
        "earlier_release"
    } else {
        "not_approved"
    }
}

/// Vetoed hashes remembered (R2-10: 16, oldest evicted first).
pub const MAX_VETOED: usize = 16;
/// R2-01: `apply_auto_upgrade` and its callback need this much prepaid gas, so `migrate` always
/// gets a large budget (a starved apply can't make the batch fail).
pub const MIN_APPLY_GAS: u64 = 250;
/// R2-01: the callback must still hold this much when it schedules the batch.
pub const MIN_APPLY_CB_GAS: u64 = 200;
/// `ap`: an apply in flight (hash, block height after which it is considered failed): a second
/// apply waits; `on_code_installed` clears it together with the pending entry.
pub const K_APPLYING: &[u8] = b"ap";
const APPLY_TTL_BLOCKS: u64 = 50;
/// `if`: the callbacks of this account that may still land (`Marks`, borsh), absent when none may. A 1.6.0
/// value is the bare height (u64 LE): `migrate` refuses under it (F3), so it is always past once this code runs.
pub const K_IN_FLIGHT: &[u8] = b"if";
/// Blocks a scheduled swap settle may take (every settle chain lands within a few blocks). C70-58: the
/// fallback for a callback that never runs; one that runs ends its mark at once.
pub const SETTLE_WINDOW_BLOCKS: u64 = 100;
const GAS_FACTORY_VIEW: u64 = 5;
/// The check callbacks: static gas + all leftover (weight 1), so `migrate` gets what remains.
const GAS_AUTO_CB: u64 = 30;
/// `migrate` static gas in every upgrade batch; it also gets all leftover gas (F-02).
pub const GAS_MIGRATE_MIN: u64 = 20;
/// The old-code guard + installed-hash record at the end of an upgrade batch.
/// v1.7 B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table: 5 -> 25. At 1,024 orders and 256 seen ids the apply's batch ran out of
/// its 5 at `on_code_installed` (the batch reverted); its burn shares one receipt with UseGlobalContract and migrate,
/// so the rule is held on that whole receipt (12.146 TGas at 2.0 MB, an upper bound): ceil(2 x 12.146). It comes out
/// of migrate's leftover (MIN_APPLY_CB_GAS 200 at the scheduling callback).
pub const GAS_CODE_INSTALLED: u64 = 25;
/// F-19: rescue transfer gas.
/// (a `*_transfer_call` runs the receiver's on_transfer and the resolve)
const GAS_RESCUE: u64 = 50;

#[near(serializers = [borsh])]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AutoUpgrade {
    pub enabled: bool,
    /// (code hash, earliest apply time)
    pub pending: Option<([u8; 32], u64)>,
    pub vetoed: Vec<[u8; 32]>,
}

pub fn auto_upgrade() -> AutoUpgrade {
    env::storage_read(K_AUTO_UPGRADE)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
        .unwrap_or_default()
}

fn save_auto(a: &AutoUpgrade) {
    env::storage_write(K_AUTO_UPGRADE, &near_sdk::borsh::to_vec(a).unwrap_or_else(|_| fail("E_STATE")));
}

/// C70-58 (R2-09, T7, T8): one fixed-size record, never one per fire. A fire joins the open window (`live` + 1,
/// `until` the later of the two) or opens a new one, named by the block it opened in (`start`: a callback runs in
/// a later block than its fire, so a window can't close in the block it opened and no two windows share a name).
/// The fire's last callback leaves the window it carries the name of; the last one out removes the key. A callback
/// that never runs stays counted, so its window holds until `until` and no longer: that is the only use of a height.
/// A window past `until` holds nothing; a late callback from it can't touch a newer window (`clear_in_flight`).
#[near(serializers = [borsh])]
#[derive(Clone, Copy)]
struct Marks {
    until: u64,
    start: u64,
    live: u32,
}

fn marks() -> Option<Marks> {
    env::storage_read(K_IN_FLIGHT).map(|b| match <[u8; 8]>::try_from(b.as_slice()) {
        // 1.6.0's height: one fire of no window (`start` 0 is no fire's name: no account fires at block 0)
        Ok(h) => Marks { until: u64::from_le_bytes(h), start: 0, live: 1 },
        Err(_) => near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")),
    })
}

fn open_marks() -> Option<Marks> {
    marks().filter(|m| env::block_height() < m.until)
}

fn save_marks(m: &Marks) {
    env::storage_write(K_IN_FLIGHT, &near_sdk::borsh::to_vec(m).unwrap_or_else(|_| fail("E_STATE")));
}

/// R2-09: a callback of this account may land, for at most `blocks` if it never runs. Returns the name of its
/// window, which that callback's chain carries to `clear_in_flight`.
pub fn mark_in_flight(blocks: u64) -> u64 {
    let now = env::block_height();
    let until = now.saturating_add(blocks);
    let m = match open_marks() {
        Some(m) => Marks { until: m.until.max(until), start: m.start, live: m.live.saturating_add(1) },
        None => Marks { until, start: now, live: 1 },
    };
    save_marks(&m);
    m.start
}

/// The fire `mark` names takes longer (a Chain took its locks): its fallback is `blocks` from now. Out of its window
/// (a gated fire's view that outlasted it; a receipt with no `mark`), a new mark no callback carries: it holds until
/// its height, never less than the callback needs.
pub(crate) fn extend_in_flight(mark: Option<U64>, blocks: u64) {
    match open_marks().filter(|m| mark.is_some_and(|x| x.0 == m.start)) {
        Some(m) => {
            let until = env::block_height().saturating_add(blocks).max(m.until);
            save_marks(&Marks { until, ..m });
        }
        None => {
            mark_in_flight(blocks);
        }
    }
}

/// The fire `mark` names is over: its last callback is running. `None` (a receipt with no `mark`) or another window's
/// name (the fire's window ended and a newer fire opened this one) leaves everything as it is: only a fire of this
/// window may take itself out of its count, so one settling never ends another still in flight.
pub(crate) fn clear_in_flight(mark: Option<U64>) {
    let Some(m) = mark.and_then(|x| marks().filter(|m| m.start == x.0)) else {
        return;
    };
    if m.live <= 1 {
        env::storage_remove(K_IN_FLIGHT);
    } else {
        save_marks(&Marks { live: m.live - 1, ..m });
    }
}

/// The marks' window (every fire: a swap's settle, a Chain's locks, a continuation, C70-78) and a pending order fire,
/// returning the latest expiry block height while any live mark or non-stranded pending fire exists.
pub(crate) fn in_flight_until() -> Option<u64> {
    let mut until = open_marks().map(|m| m.until);
    for id in crate::pending_order_ids() {
        if crate::load_order(id).is_some_and(|o| o.pending) && !crate::fires::order_stranded(id) {
            let fired = crate::fires::Rf::view(id).map_or(0, |r| r.fired);
            let u = if fired == 0 {
                env::block_height().saturating_add(crate::chain::STRAND_BLOCKS)
            } else {
                fired.saturating_add(crate::chain::STRAND_BLOCKS)
            };
            until = Some(until.map_or(u, |cur| cur.max(u)));
        }
    }
    until
}

/// The marks' window (every fire: a swap's settle, a Chain's locks, a continuation, C70-78) and a pending order fire.
/// O(1) in the routes: none is read (C70-78, ta-170-wp5b-layout.md §5). `migrate` also reads the routes once
/// (`chain::migrate_routes`) for a continuation 1.6.x fired, which opened no mark.
pub(crate) fn in_flight() -> bool {
    in_flight_until().is_some()
}

/// R2-09 on the owner doors: the predecessor `owner_upgrade` and the signed `upgrade` op refuse
/// (E_IN_FLIGHT) on the same `in_flight()` condition the permissionless apply waits on, so no
/// callback lands on different code mid-trade. Withdraws and recovery are never gated. The owner
/// waits for the callbacks to run, normally seconds (C70-58: each ends its own mark). For one that never
/// runs, at most: SETTLE_WINDOW_BLOCKS (100) after the last swap, LOCK_TTL_BLOCKS (300 blocks, about 3
/// minutes at ~0.59 s a block) after a Chain or Nearrr buy, ROUTE_PENDING_TTL_BLOCKS (300) after a
/// continuation fire, and for a pending order fire until its settle runs, which the owner (or a device) can
/// always end by `cancel_order`: cancel is never refused while the fire is pending, and a late settle then
/// finds no order; WP5b (3): one that never runs holds them chain::STRAND_BLOCKS (9,900) after its fire.
/// Each of those bounds runs from the last fire: a callback that died stays counted, and the account's
/// own fires inside its window keep it open, so an upgrade waits until they pause for one window (only they can do this).
pub(crate) fn assert_not_in_flight() {
    if in_flight() {
        fail("E_IN_FLIGHT");
    }
}

pub(crate) fn applying() -> Option<([u8; 32], u64)> {
    env::storage_read(K_APPLYING)
        .and_then(|b| near_sdk::borsh::from_slice::<([u8; 32], u64)>(&b).ok())
        .filter(|(_, until)| env::block_height() < *until)
}

pub fn installed_hash() -> Option<[u8; 32]> {
    env::storage_read(K_CODE_HASH).and_then(|b| b.try_into().ok())
}

pub fn write_state_version() {
    env::storage_write(K_STATE_VERSION, &STATE_VERSION.to_le_bytes());
}

/// The stored state version (None = absent: an account from before 1.6.0, or one whose 1.6.0
/// door removed it for the code being installed).
pub fn stored_state_version() -> Option<u32> {
    env::storage_read(K_STATE_VERSION).and_then(|b| b.try_into().ok().map(u32::from_le_bytes))
}

fn b58(h: &[u8; 32]) -> String {
    near_sdk::bs58::encode(h).into_string()
}

fn hash32(h: &Base58CryptoHash) -> [u8; 32] {
    let c: near_sdk::CryptoHash = (*h).into();
    c
}

fn event(name: &str, data: &str) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{data}}}"
    ));
}

/// The factory = this account's parent (`<hex16>.<factory>`).
pub fn factory_id() -> AccountId {
    env::current_account_id()
        .as_str()
        .split_once('.')
        .and_then(|(_, f)| f.parse().ok())
        .unwrap_or_else(|| fail("E_NO_FACTORY"))
}

/// `get_approved_code_hashes()` result: the approved hashes, or None (failed / unreadable).
fn approved_result() -> Option<Vec<[u8; 32]>> {
    let v: Vec<Base58CryptoHash> =
        env::promise_result_checked(0, 4_096).ok().and_then(|b| serde_json::from_slice(&b).ok())?;
    Some(v.iter().map(hash32).collect())
}

/// `factory.get_approved_code_hashes()` then `self.<cb>(args)` (static + all leftover gas).
fn ask_factory(cb: &str, args: String) {
    let me = env::current_account_id();
    Promise::new(factory_id())
        .function_call(
            "get_approved_code_hashes",
            b"{}".to_vec(),
            NearToken::from_yoctonear(0),
            Gas::from_tgas(GAS_FACTORY_VIEW),
        )
        .then(Promise::new(me).function_call_weight(
            cb,
            args.into_bytes(),
            NearToken::from_yoctonear(0),
            Gas::from_tgas(GAS_AUTO_CB),
            GasWeight(1),
        ))
        .detach();
}

/// The upgrade batch of every checked path: UseGlobalContract, then migrate (all leftover gas,
/// F-02), then `on_code_installed(hash)`: the old-code guard (code without it reverts the whole
/// batch) that also records the installed hash.
pub fn guarded_upgrade_batch(code_hash: [u8; 32]) {
    let me = env::current_account_id();
    Promise::new(me)
        .use_global_contract(code_hash)
        .function_call_weight(
            "migrate",
            vec![],
            NearToken::from_yoctonear(0),
            Gas::from_tgas(GAS_MIGRATE_MIN),
            GasWeight(1),
        )
        .function_call_weight(
            "on_code_installed",
            format!("{{\"code_hash\":\"{}\"}}", b58(&code_hash)).into_bytes(),
            NearToken::from_yoctonear(0),
            Gas::from_tgas(GAS_CODE_INSTALLED),
            GasWeight(0),
        )
        .detach();
}

/// F-19: an asset no other flow moves. Always to the owner's home, never elsewhere.
#[derive(Deserialize, Clone, Debug)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub enum RescueAsset {
    /// Any NEP-141 (as withdraw_home: native owner account, or the owner's intents balance).
    Ft { contract: AccountId, amount: U128 },
    /// NEP-245 multi-token (e.g. HOT omni): `mt_transfer`.
    Mt { contract: AccountId, token_id: String, amount: U128 },
    /// NEP-171 NFT: `nft_transfer`.
    Nft { contract: AccountId, token_id: String },
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct PendingView {
    pub code_hash: String,
    pub eta_ns: U64,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct AutoUpgradeView {
    pub enabled: bool,
    pub pending: Option<PendingView>,
    pub vetoed: Vec<String>,
    pub installed: Option<String>,
    /// v1.7 (WP4): always 0 (an approved hash installs at once; 1.6.0: 72 h)
    pub delay_ns: U64,
    pub state_version: u32,
}

crate::near_json! {
    /// F-01: turn opt-in auto-upgrade on or off (owner, 1 yocto). Off clears a pending one.
    #[payable]
    pub fn owner_set_auto_upgrade(&mut self, enabled: bool) {
        self.assert_owner();
        self.set_auto_upgrade(enabled);
        crate::platform::controls::carry_from_input();
    }

    /// F-19: owner-only rescue to the owner's home (1 yocto).
    #[payable]
    pub fn owner_rescue(&mut self, asset: RescueAsset) {
        self.assert_owner();
        self.rescue(asset);
        crate::platform::controls::carry_from_input();
    }

    /// `code_hash`: named only by a callback older code scheduled (it installs only if it is still
    /// the hash chosen now).
    #[private]
    pub fn on_auto_apply_checked(&mut self, code_hash: Option<Base58CryptoHash>) {
        let mut a = auto_upgrade();
        let (approved, earlier) = match approved_result().map(later_only) {
            Some((v, e)) => (Some(v), e),
            None => (None, None),
        };
        let installed = installed_hash();
        // A-08 (UNR-C-07): a pending hash the factory stopped approving is dropped; C70-66: so is an earlier release
        if let (Some(v), Some((p, _))) = (&approved, a.pending) {
            if !v.contains(&p) {
                a.pending = None;
                save_auto(&a);
                event(
                    "auto_upgrade_dropped",
                    &format!("{{\"code_hash\":\"{}\",\"reason\":\"{}\"}}", b58(&p), drop_reason(&p)),
                );
            }
        }
        let pick = approved
            .as_ref()
            .and_then(|v| v.iter().find(|h| Some(**h) != installed && !a.vetoed.contains(h)).copied());
        let h = pick.unwrap_or_default();
        let reason = if crate::close::is_closing() {
            Some("closing")
        } else if !a.enabled {
            Some("off")
        } else if approved.is_none() {
            Some("factory_unreadable")
        } else if pick.is_none() && earlier.is_some() {
            // C70-66: the factory approves only earlier releases (a callback older code scheduled may name one)
            Some("earlier_release")
        } else if pick.is_none() || code_hash.is_some_and(|c| hash32(&c) != h) {
            Some("nothing_new")
        } else if env::storage_has_key(K_INSTALLING) {
            // one automation change at a time (an install in flight would be orphaned)
            Some("automation_busy")
        } else if in_flight() {
            // R2-09: never swap code under an in-flight settle, route or pending order fire
            Some("in_flight")
        } else if applying().is_some() {
            Some("applying")
        } else if env::prepaid_gas() < Gas::from_tgas(MIN_APPLY_CB_GAS) {
            Some("low_gas")
        } else {
            None
        };
        if let Some(r) = reason {
            let named = if r == "earlier_release" { earlier } else { pick };
            let named = named.map_or("null".to_string(), |h| format!("\"{}\"", b58(&h)));
            return event("auto_upgrade_refused", &format!("{{\"code_hash\":{named},\"reason\":\"{r}\"}}"));
        }
        // R2-01: the pending entry stays until the NEW code confirms the install
        // (on_code_installed); meanwhile a second apply waits (`ap`)
        a.pending = Some((h, env::block_timestamp()));
        save_auto(&a);
        env::storage_write(
            K_APPLYING,
            &near_sdk::borsh::to_vec(&(h, env::block_height().saturating_add(APPLY_TTL_BLOCKS)))
                .unwrap_or_else(|_| fail("E_STATE")),
        );
        guarded_upgrade_batch(h);
        event("auto_upgrade_started", &format!("{{\"code_hash\":\"{}\"}}", b58(&h)));
    }

    /// The last call of every checked upgrade batch, run by the NEW code: it exists from 1.6.0 on
    /// (older code reverts the batch) and records what was installed. Takes no `&mut self` (M-1) so
    /// it never deserializes/reserializes `STATE` (up to 256 `seen_orders`) inside live 1.6.0's
    /// fixed 5 TGas `on_code_installed` callback.
    #[private]
    pub fn on_code_installed(code_hash: Base58CryptoHash) {
        let h = hash32(&code_hash);
        env::storage_write(K_CODE_HASH, &h);
        write_state_version();
        env::storage_remove(K_APPLYING);
        let mut a = auto_upgrade();
        if a.pending.is_some_and(|(p, _)| p == h) {
            a.pending = None;
            save_auto(&a);
            event("auto_upgrade_applied", &format!("{{\"code_hash\":\"{}\"}}", b58(&h)));
        }
        // v1.7 (WP4, A-12): every checked install ends with this event, whichever door scheduled it
        // (`upgrade_started` keeps its meaning: the batch was scheduled)
        event("upgrade_applied", &format!("{{\"code_hash\":\"{}\"}}", b58(&h)));
    }
}

#[near]
impl TradingAccount {
    /// F-01 veto by the owner (1 yocto). Devices veto with the `CancelAutoUpgrade` execute op.
    #[payable]
    pub fn owner_cancel_auto_upgrade(&mut self) {
        self.assert_owner();
        veto("owner");
        crate::platform::controls::carry_from_input();
    }

    /// F-01, permissionless: with auto-upgrade on, read the factory's approved hashes and record
    /// the first one that is neither installed, vetoed nor an earlier release (C70-66) as pending. v1.7 (WP4; the owner's call of
    /// 2026-10-08: the DAO multisig is the upgrade authority, nothing waits): its eta is now.
    pub fn schedule_auto_upgrade(&mut self) {
        crate::close::assert_not_closing();
        if !auto_upgrade().enabled {
            fail("E_AUTO_OFF");
        }
        ask_factory("on_auto_scheduled", "{}".into());
    }

    #[private]
    pub fn on_auto_scheduled(&mut self) {
        if crate::close::is_closing() {
            return event("auto_upgrade_refused", "{\"reason\":\"closing\"}");
        }
        let mut a = auto_upgrade();
        if !a.enabled {
            return event("auto_upgrade_refused", "{\"reason\":\"off\"}");
        }
        let Some(approved) = approved_result() else {
            return event("auto_upgrade_refused", "{\"reason\":\"factory_unreadable\"}");
        };
        let (approved, earlier) = later_only(approved);
        let installed = installed_hash();
        // R2-04: a pending hash the factory no longer approves is dropped; C70-66: so is an earlier release
        if let Some((p, _)) = a.pending.filter(|(p, _)| !approved.contains(p)) {
            a.pending = None;
            save_auto(&a);
            event(
                "auto_upgrade_dropped",
                &format!("{{\"code_hash\":\"{}\",\"reason\":\"{}\"}}", b58(&p), drop_reason(&p)),
            );
        }
        let next = approved.into_iter().find(|h| Some(*h) != installed && !a.vetoed.contains(h));
        match (next, a.pending) {
            (None, _) => match earlier {
                Some(e) => event(
                    "auto_upgrade_refused",
                    &format!("{{\"code_hash\":\"{}\",\"reason\":\"earlier_release\"}}", b58(&e)),
                ),
                None => event("auto_upgrade_refused", "{\"reason\":\"nothing_new\"}"),
            },
            (Some(h), Some((p, _))) if p == h => {}
            (Some(h), _) => {
                let eta = env::block_timestamp();
                a.pending = Some((h, eta));
                save_auto(&a);
                event(
                    "auto_upgrade_scheduled",
                    &format!("{{\"code_hash\":\"{}\",\"eta_ns\":\"{eta}\"}}", b58(&h)),
                );
            }
        }
    }

    /// F-01, permissionless. v1.7 (WP4; the owner's call of 2026-10-08: the DAO multisig is the
    /// upgrade authority, nothing waits; 1.6.0 installed the pending hash 72 h after it was first
    /// seen): reads the factory's approved hashes and installs at once the first one that is neither
    /// installed, vetoed nor an earlier release (C70-66), under the same checks as before (approved now, auto-upgrade on, not in
    /// flight, no install or apply in flight, the gas floor, the old-code guard).
    pub fn apply_auto_upgrade(&mut self) {
        crate::close::assert_not_closing();
        let a = auto_upgrade();
        if !a.enabled {
            fail("E_AUTO_OFF");
        }
        // R2-01: enough gas that migrate can't be starved
        if env::prepaid_gas() < Gas::from_tgas(MIN_APPLY_GAS) {
            fail("E_APPLY_GAS");
        }
        if applying().is_some() {
            fail("E_AUTO_APPLYING");
        }
        ask_factory("on_auto_apply_checked", "{}".into());
    }

    pub fn get_auto_upgrade(&self) -> AutoUpgradeView {
        let a = auto_upgrade();
        AutoUpgradeView {
            enabled: a.enabled,
            pending: a.pending.map(|(h, eta)| PendingView { code_hash: b58(&h), eta_ns: U64(eta) }),
            vetoed: a.vetoed.iter().map(b58).collect(),
            installed: installed_hash().map(|h| b58(&h)),
            delay_ns: U64(0),
            state_version: stored_state_version().unwrap_or(0),
        }
    }
}

/// v1.7 (WP4, D1.13): `migrate` from older code drops a pending auto-upgrade (scheduled under the
/// 72 h rule; its eta would read as a wait that no longer exists); the next schedule or apply
/// re-reads the list. The hash the auto-apply of this very batch installs (`ap`, written by older
/// code's `on_auto_apply_checked`) stays pending, so `on_code_installed` confirms it
/// (`auto_upgrade_applied`) as older code would have.
pub(crate) fn drop_pending_at_migrate() {
    let mut a = auto_upgrade();
    let installing = env::storage_read(K_APPLYING)
        .and_then(|b| near_sdk::borsh::from_slice::<([u8; 32], u64)>(&b).ok())
        .map(|(h, _)| h);
    if let Some((h, _)) = a.pending.filter(|(h, _)| Some(*h) != installing) {
        a.pending = None;
        save_auto(&a);
        event("auto_upgrade_dropped", &format!("{{\"code_hash\":\"{}\",\"reason\":\"migrate\"}}", b58(&h)));
    }
}

/// Veto the pending auto-upgrade: its hash is never scheduled again (a new approved hash is).
pub(crate) fn veto(by: &str) {
    let mut a = auto_upgrade();
    let Some((h, _)) = a.pending.take() else {
        return event("auto_upgrade_vetoed", &format!("{{\"code_hash\":null,\"by\":\"{by}\"}}"));
    };
    a.vetoed.retain(|x| *x != h);
    if a.vetoed.len() >= MAX_VETOED {
        a.vetoed.remove(0);
    }
    a.vetoed.push(h);
    save_auto(&a);
    event("auto_upgrade_vetoed", &format!("{{\"code_hash\":\"{}\",\"by\":\"{by}\"}}", b58(&h)));
}

impl TradingAccount {
    pub(crate) fn set_auto_upgrade(&mut self, enabled: bool) {
        crate::close::assert_not_closing();
        let mut a = auto_upgrade();
        a.enabled = enabled;
        if !enabled {
            a.pending = None;
        }
        save_auto(&a);
        event("auto_upgrade_set", &format!("{{\"enabled\":{enabled}}}"));
    }

    /// F-19. To the owner's home only: its NEAR account, or (signed-path owners) its intents.near
    /// balance through the token's `*_transfer_call` with `msg = owner`. Never self, never the
    /// verifier or `intents.near` (intents balances have their own flows), never a token a live route holds.
    pub(crate) fn rescue(&mut self, asset: RescueAsset) {
        let me = env::current_account_id();
        let contract = match &asset {
            RescueAsset::Ft { contract, .. }
            | RescueAsset::Mt { contract, .. }
            | RescueAsset::Nft { contract, .. } => contract.clone(),
        };
        if contract == me || contract == verifier() || contract.as_str() == crate::intents::DEFAULT_INTENTS {
            fail("E_BAD_OP");
        }
        crate::chain::assert_free(contract.as_str());
        // F1: expired routes are closed first (they reserve nothing). W20: on the gas beyond the dearest call this
        // door schedules (a token's home send: registration, transfer, callback; else GAS_RESCUE) and GAS_OVERHEAD
        self.sweep(
            GAS_RESCUE.max(GAS_FT_STORAGE + GAS_INTENTS_TRANSFER + GAS_CALLBACK) * TGAS + GAS_OVERHEAD,
        );
        if crate::chain::intents_token_reserved(&contract, &self.wrap) {
            fail("E_Q_BUSY");
        }
        let home_intents = self.home_is_intents();
        let owner = self.owner.clone();
        let one = NearToken::from_yoctonear(1);
        let (method, args) = match asset {
            RescueAsset::Ft { amount, .. } => {
                if amount.0 == 0 {
                    fail("E_BAD_OP");
                }
                // withdraw_home's rules (registration from the liquid balance, RESERVE kept)
                ok(check_reserve(
                    liquid_balance().saturating_sub(self.owner_hold()),
                    MAX_STORAGE_DEPOSIT + 1,
                ));
                return if home_intents {
                    self.send_home(Some(contract), amount.0)
                } else {
                    self.send(Some(contract), amount.0, owner, true)
                };
            }
            RescueAsset::Mt { token_id, amount, .. } => {
                if amount.0 == 0 || token_id.is_empty() || token_id.len() > 256 {
                    fail("E_BAD_OP");
                }
                if home_intents {
                    (
                        "mt_transfer_call",
                        // NEP-245 single-token form (R2-02)
                        format!(
                            "{{\"receiver_id\":{},\"token_id\":{},\"amount\":\"{}\",\"approval\":null,\"memo\":null,\"msg\":{}}}",
                            jstr(verifier().as_str()),
                            jstr(&token_id),
                            amount.0,
                            jstr(owner.as_str())
                        ),
                    )
                } else {
                    (
                        "mt_transfer",
                        format!(
                            "{{\"receiver_id\":{},\"token_id\":{},\"amount\":\"{}\"}}",
                            jstr(owner.as_str()),
                            jstr(&token_id),
                            amount.0
                        ),
                    )
                }
            }
            RescueAsset::Nft { token_id, .. } => {
                if token_id.is_empty() || token_id.len() > 256 {
                    fail("E_BAD_OP");
                }
                if home_intents {
                    (
                        "nft_transfer_call",
                        format!(
                            "{{\"receiver_id\":{},\"token_id\":{},\"msg\":{}}}",
                            jstr(verifier().as_str()),
                            jstr(&token_id),
                            jstr(owner.as_str())
                        ),
                    )
                } else {
                    (
                        "nft_transfer",
                        format!(
                            "{{\"receiver_id\":{},\"token_id\":{}}}",
                            jstr(owner.as_str()),
                            jstr(&token_id)
                        ),
                    )
                }
            }
        };
        // UNR-F-07: guard 1-yoctoNEAR Mt/Nft rescue against factory_in_flight() and (on 0-deposit
        // owner_signed calls) owner_hold() / escrow RESERVE, matching owner_intents_to_self.
        if crate::close::factory_in_flight() {
            fail("E_HELD_BALANCE");
        }
        if env::attached_deposit().as_yoctonear() == 0 {
            let hold = self.owner_hold();
            let free = liquid_balance().saturating_sub(hold);
            if crate::chain::escrow_total() > 0 {
                ok(check_reserve(free, 1));
            } else if free < 1 {
                fail(if hold > 0 { "E_HELD_BALANCE" } else { "E_RESERVE" });
            }
        }
        Promise::new(contract.clone())
            .function_call(method, args.clone().into_bytes(), one, Gas::from_tgas(GAS_RESCUE))
            .detach();
        event(
            "owner_rescue",
            &format!("{{\"contract\":\"{contract}\",\"method\":\"{method}\",\"args\":{}}}", jstr(&args)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::testing_env;

    const NEAR: u128 = 1_000_000_000_000_000_000_000_000;
    const T0: u64 = 1_800_000_000_000_000_000;

    fn a(s: &str) -> AccountId {
        s.parse().unwrap()
    }

    fn setup(pred: &str, deposit: u128) {
        testing_env!(VMContextBuilder::new()
            .current_account_id(a("0123456789abcdef.tt.near"))
            .predecessor_account_id(a(pred))
            .signer_account_id(a(pred))
            .attached_deposit(NearToken::from_yoctonear(deposit))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0)
            .storage_usage(1_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
    }

    fn panic_code<F: FnOnce() + std::panic::UnwindSafe>(f: F) -> String {
        let e = std::panic::catch_unwind(f).expect_err("expected panic");
        let m = e
            .downcast_ref::<String>()
            .cloned()
            .or(e.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        match m.split_once("panic_msg: \"") {
            Some((_, rest)) => rest.split('"').next().unwrap_or_default().to_string(),
            None => m,
        }
    }

    #[test]
    fn unr_d_04_rescue_blocks_default_intents_even_when_verifier_overridden() {
        setup("tt.near", 0);
        near_sdk::mock::with_mocked_blockchain(|b| {
            b.take_storage();
        });
        setup("tt.near", 0);
        let mut c = TradingAccount::init(
            a("owner.near"),
            FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
            Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
            vec![Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic }],
            a("wrap.near"),
            None,
            None,
            None,
        );
        let key_str =
            String::from(&PublicKey::from_parts(near_sdk::CurveType::ED25519, vec![9u8; 32]).unwrap());
        setup("owner.near", 1);
        c.owner_set_oneclick_config(vec![key_str], 100, Some(a("evil-verifier.near")), None);

        // Rescuing DEFAULT_INTENTS ("intents.near") must still be rejected E_BAD_OP.
        setup("owner.near", 1);
        let err_default = panic_code(std::panic::AssertUnwindSafe(|| {
            c.owner_rescue(RescueAsset::Nft {
                contract: a(crate::intents::DEFAULT_INTENTS),
                token_id: "1".into(),
            });
        }));
        assert_eq!(err_default, "E_BAD_OP");

        // Rescuing the overridden verifier must also be rejected E_BAD_OP.
        setup("owner.near", 1);
        let err_verifier = panic_code(std::panic::AssertUnwindSafe(|| {
            c.owner_rescue(RescueAsset::Nft { contract: a("evil-verifier.near"), token_id: "1".into() });
        }));
        assert_eq!(err_verifier, "E_BAD_OP");
    }
}
