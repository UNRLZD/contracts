//! TA 1.7.0 C70-50 (`owner_close_account`, signed `OwnerOp::Close`, `E_CLOSING`, 6 phases,
//! shell end §5, abort Q5): docs/money-flows/close-account.md.
use near_sdk::borsh::{BorshDeserialize, BorshSerialize};
use near_sdk::json_types::U128;
use near_sdk::serde::{Deserialize, Serialize};
use near_sdk::{
    env, near, AccountId, Gas, GasWeight, NearToken, Promise, PromiseError, PromiseIndex, PublicKey,
};

use crate::json::{de_u128, Obj};
use crate::msg::DexKind;
use crate::{
    chain, fail, intents, jstr, key_removed_event, landed, liquid_balance, lock_and_spend, lock_keep,
    order_event, platform, relayer_keys_or_empty, unwrap, upgrade, verifier, withdraw_ft_item,
    TradingAccount, TradingAccountExt, GAS_CALLBACK, GAS_DCL_WITHDRAW, GAS_FT_SEND, GAS_FT_STORAGE,
    GAS_INTENTS_TRANSFER, GAS_MT_TRANSFER, GAS_NEAR_DEPOSIT, GAS_NEAR_WITHDRAW, GAS_PER_ACTION,
    GAS_PLACH_WITHDRAW, GAS_STORAGE_DEPOSIT, MAX_STORAGE_DEPOSIT, TGAS,
};

pub const K_CLOSE: &[u8] = b"cz";
/// UNR-G-01: TTL-bounded in-flight venue-scan lock & monotonic sequence `(seq: u64, until_height: u64)`
/// preventing overlapping `owner_close_account` resumes from skipping Plach pages or venues.
pub const K_CLOSE_VENUES: &[u8] = b"cv";
const CLOSE_VENUES_TTL_BLOCKS: u64 = 30;
/// UNR-F-02: post-Phase-4 Q5 abort lock stored as a 1-byte `[0]` sentinel under `K_CLOSE`
/// (distinct from `CloseState` whose first Borsh byte is `CLOSE_RECORD_V1 = 1`), keeping the
/// hot path to a single `storage_has_key(K_CLOSE)` check on normal accounts.
const CLOSE_ABORT_LOCK: [u8; 1] = [0];
const CLOSE_RECORD_V1: u8 = 1;

fn load_venues_lock() -> (u64, u64) {
    env::storage_read(K_CLOSE_VENUES)
        .filter(|b| b.len() == 16)
        .map_or((0, 0), |b| {
            let seq = u64::from_le_bytes(b[..8].try_into().unwrap_or([0; 8]));
            let until = u64::from_le_bytes(b[8..16].try_into().unwrap_or([0; 8]));
            (seq, until)
        })
}

fn save_venues_lock(seq: u64, until: u64) {
    let mut buf = [0u8; 16];
    buf[..8].copy_from_slice(&seq.to_le_bytes());
    buf[8..16].copy_from_slice(&until.to_le_bytes());
    env::storage_write(K_CLOSE_VENUES, &buf);
}

/// Clears only the TTL while keeping `seq` monotonic so stale in-flight callbacks remain ignored.
fn clear_venues_ttl() {
    let (seq, until) = load_venues_lock();
    if until > 0 {
        save_venues_lock(seq, 0);
    }
}

/// Max orders removed per Settle call (keeps receipt log count <= 80 < 100 NEAR cap).
pub const CLOSE_ORDERS_PAGE: usize = 80;
/// Max keys deleted per Settle call.
pub const CLOSE_KEYS_PAGE: usize = 10;
/// Max FT tokens moved + unregistered + re-read per Assets call (Named: 2; signer-kind intents: 1, UNR-E-10/04).
pub const CLOSE_FT_PAGE: usize = 2;
pub const CLOSE_FT_PAGE_INTENTS: usize = 1;
/// Max DCL token withdrawals per Assets venue call (UNR-E-11/04: fits 300 TGas with callbacks).
const CLOSE_DCL_PAGE: usize = 2;
/// Page size for paginated Plach `registered_assets_of` queries (UNR-F-01: cursor-driven via
/// `cz.state_stage` / `cz.state_cursor` while `!cz.venues_done`, keeping replies well under 16 KiB).
const PLACH_ASSETS_PAGE: usize = 15;
/// Max direct MT tokens moved + re-read per Assets call.
pub const CLOSE_MT_PAGE: usize = 3;
/// Max NEAR Intents balances pulled/transferred + re-read per Assets call.
pub const CLOSE_INTENTS_PAGE: usize = 2;
/// Max order IDs scrubbed per loop chunk and per receipt in Phase 4 (`State`) so every receipt
/// stays well below Near's 4.0 MB recorded trie storage proof limit.
const CLOSE_STATE_ORDERS_CHUNK: u64 = 50;
const CLOSE_STATE_ORDERS_PER_CALL: usize = 150;
/// Gas reserve kept in Phase 4 while paging synchronous storage removals.
const STATE_GAS_KEEP: u64 = 70 * TGAS;
/// Storage headroom (bytes) retained on shell sweep so later Q5 abort (`rl`/`ar`/fail-closed
/// `wc`/`wu`/`ra`/`1c`/`po`/`cz=[0]`, UNR-F-02) or signer-kind resume (`owner_signed` `un` nonce +
/// `beneficiary`) never hits `LackBalanceForState`. Returned in full on subsequent `DeleteAccount`.
const SHELL_HEADROOM_BYTES: u128 = 1_000;
/// F1 (`DeleteAccountWithLargeState`: 10,000 B protocol limit minus 1,000 B margin).
pub const CLOSE_STATE_LIMIT: u64 = 9_000;
/// Q6 settle-window backstop (blocks after `last_move_height` before `DeleteAccount` may run).
pub const CLOSE_SETTLE_BLOCKS: u64 = 10;

const GAS_CLOSE_CB: u64 = GAS_CALLBACK;
const GAS_VIEW: u64 = 5;
/// UNR-F-01: dedicated gas for Plach `registered_assets_of(limit: PLACH_ASSETS_PAGE)` views so
/// `GAS_VIEW = 5` stays untouched across all other Phase 3/6 handlers.
const GAS_PLACH_VIEW: u64 = 12;
const GAS_UNREGISTER: u64 = 12;
const GAS_PLACH_STORAGE: u64 = 20;
const GAS_FACTORY_CLOSE: u64 = 30;
const GAS_MIN_ENTRY: u64 = 40;
const GAS_MIN_PHASE: u64 = 80;
const GAS_PROBE_MIN: u64 = 45;
const CLOSE_STATE_MARGIN_RESERVE_GAS: u64 = 50;

#[derive(BorshSerialize, BorshDeserialize, Serialize, Clone, Debug, PartialEq, Eq)]
#[borsh(crate = "near_sdk::borsh")]
#[serde(crate = "near_sdk::serde")]
pub enum CloseAsset {
    #[serde(rename = "ft")]
    Ft(AccountId),
    #[serde(rename = "mt")]
    Mt { contract: AccountId, token_id: String },
    #[serde(rename = "intents")]
    Intents(String),
}

impl CloseAsset {
    pub fn summary(&self) -> String {
        match self {
            CloseAsset::Ft(t) => format!("ft:{t}"),
            CloseAsset::Mt { contract, token_id } => format!("mt:{contract}:{token_id}"),
            CloseAsset::Intents(id) => format!("intents:{id}"),
        }
    }
}

/// Custom visitor keeps enum decoding tiny (no `serde::__private::de::Content` bloat).
impl<'de> Deserialize<'de> for CloseAsset {
    fn deserialize<D: near_sdk::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use near_sdk::serde::de::{self, MapAccess, Visitor};

        #[derive(Deserialize)]
        #[serde(crate = "near_sdk::serde", deny_unknown_fields)]
        struct MtRaw {
            contract: AccountId,
            token_id: String,
        }

        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = CloseAsset;
            fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                f.write_str("a CloseAsset object ({ft}, {mt}, or {intents})")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let k: String = map
                    .next_key()?
                    .ok_or_else(|| de::Error::custom("empty CloseAsset"))?;
                let val = match k.as_str() {
                    "ft" => CloseAsset::Ft(map.next_value()?),
                    "mt" => {
                        let m: MtRaw = map.next_value()?;
                        CloseAsset::Mt { contract: m.contract, token_id: m.token_id }
                    }
                    "intents" => CloseAsset::Intents(map.next_value()?),
                    other => return Err(de::Error::unknown_field(other, &["ft", "mt", "intents"])),
                };
                if let Some(extra) = map.next_key::<String>()? {
                    return Err(de::Error::unknown_field(&extra, &[]));
                }
                Ok(val)
            }
        }
        d.deserialize_map(V)
    }
}

crate::impl_json_arg!(Vec<CloseAsset>);

#[derive(BorshSerialize, BorshDeserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[borsh(crate = "near_sdk::borsh")]
#[serde(crate = "near_sdk::serde")]
pub enum ClosePhase {
    Settle,
    Assets,
    State,
    Factory,
    Leave,
}

impl ClosePhase {
    fn as_str(self) -> &'static str {
        match self {
            ClosePhase::Settle => "settle",
            ClosePhase::Assets => "assets",
            ClosePhase::State => "state",
            ClosePhase::Factory => "factory",
            ClosePhase::Leave => "leave",
        }
    }
}

#[derive(BorshSerialize, BorshDeserialize, Clone, Debug, PartialEq, Eq)]
#[borsh(crate = "near_sdk::borsh")]
pub struct CloseState {
    pub v: u8,
    pub beneficiary: Option<AccountId>,
    pub phase: ClosePhase,
    pub assets: Vec<CloseAsset>,
    pub spec_assets: Vec<CloseAsset>,
    pub keys: Vec<PublicKey>,
    pub spec_keys: Vec<PublicKey>,
    pub settled_orders: bool,
    pub venues_done: bool,
    pub wnear_done: bool,
    pub state_stage: u8,
    pub state_cursor: u64,
    pub undeletable: bool,
    pub undeletable_relayers: Vec<PublicKey>,
    /// UNR-E-09: gas-key lane counts for undeletable (>1 N) gas keys so Q5 abort restores `K_GAS_KEYS`.
    pub undeletable_gas_lanes: Vec<(PublicKey, u32)>,
    pub shell_done: bool,
    pub withdraw_pending_until_ns: u64,
    pub last_move_height: u64,
    /// UNR-F-02: sticky flag carried across a fresh close started while abort-locked (`K_CLOSE = [0]`)
    /// so an early Settle/Assets abort can never drop the abort lock without re-syncing.
    pub resync_required: bool,
}

pub fn is_closing() -> bool {
    env::storage_has_key(K_CLOSE)
        && env::storage_read(K_CLOSE).is_some_and(|b| b.as_slice() != CLOSE_ABORT_LOCK)
}

pub fn is_abort_locked() -> bool {
    env::storage_has_key(K_CLOSE)
        && env::storage_read(K_CLOSE).is_some_and(|b| b.as_slice() == CLOSE_ABORT_LOCK)
}

pub fn assert_not_closing_or_abort_locked() {
    if env::storage_has_key(K_CLOSE) {
        if env::storage_read(K_CLOSE).is_some_and(|b| b.as_slice() == CLOSE_ABORT_LOCK) {
            fail("E_SYNC_REQUIRED");
        }
        fail("E_CLOSING");
    }
}

pub(crate) fn clear_abort_lock() {
    if is_abort_locked() {
        env::storage_remove(K_CLOSE);
    }
}

/// UNR-E-02 / UNR-E-12: true while Phase 5 `on_account_closed` is in flight (`state_stage == 4`).
pub(crate) fn factory_in_flight() -> bool {
    load_close().is_some_and(|cz| cz.phase == ClosePhase::Factory && cz.state_stage == 4)
}

/// UNR-E-02: true once Phase 4 stage 2 has started wiping platform storage (`state_stage == 2 &&
/// state_cursor > 0`, `state_stage > 2`, or `ClosePhase::Factory`), even while `K_PC` is still present.
pub(crate) fn platform_clearing_started() -> bool {
    load_close().is_some_and(|cz| {
        (cz.phase == ClosePhase::State
            && (cz.state_stage > 2 || (cz.state_stage == 2 && cz.state_cursor > 0)))
            || cz.phase == ClosePhase::Factory
    })
}

/// UNR-E-02 / UNR-E-12: Q5 abort is refused once Phase 4 stage 2 has started wiping platform storage
/// (while `K_PX` remains unsettled or `on_account_closed` is in flight) or while Q7 markers are live.
fn abort_blocked(cz: &CloseState) -> bool {
    let px_unsettled = ((cz.phase == ClosePhase::State
        && (cz.state_stage > 2 || (cz.state_stage == 2 && cz.state_cursor > 0)))
        || cz.phase == ClosePhase::Factory)
        && (env::storage_has_key(platform::records::K_PX)
            || (cz.phase == ClosePhase::Factory && cz.state_stage == 4));
    let q7_live = cz.withdraw_pending_until_ns > 0 && cz.withdraw_pending_until_ns >= env::block_timestamp();
    px_unsettled || q7_live
}

fn shell_headroom(cz: Option<&CloseState>) -> u128 {
    let n_undel = cz.map_or(0, |c| c.undeletable_relayers.len() as u128);
    SHELL_HEADROOM_BYTES
        .saturating_add(n_undel.saturating_mul(140))
        .saturating_mul(env::storage_byte_cost().as_yoctonear())
}

pub fn assert_not_closing() {
    if is_closing() {
        fail("E_CLOSING");
    }
}

pub fn load_close() -> Option<CloseState> {
    env::storage_read(K_CLOSE)
        .filter(|b| b.as_slice() != CLOSE_ABORT_LOCK)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
}

fn save_close(cz: &CloseState) {
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(cz).unwrap_or_else(|_| fail("E_STATE")));
}

fn close_event(name: &str, data: &str) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{data}}}"
    ));
}

fn close_stopped(phase: &str, reason: &str, extra: &str) {
    close_event("close_stopped", &format!("{{\"phase\":\"{phase}\",\"reason\":\"{reason}\"{extra}}}"));
}

fn close_asset_event(asset: &str, ok: bool, unregistered: bool) {
    close_event(
        "close_asset",
        &format!("{{\"asset\":{},\"ok\":{ok},\"unregistered\":{unregistered}}}", jstr(asset)),
    );
}

fn valid_id_str(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && !s.chars().any(|c| c == '"' || c == '\\' || c.is_control() || c.is_whitespace())
}

fn push_unique_asset(out: &mut Vec<CloseAsset>, a: CloseAsset) {
    if !out.contains(&a) {
        out.push(a);
    }
}

fn pcall(target: &AccountId, method: &str, args: &[u8], deposit: u128, gas_tgas: u64) -> PromiseIndex {
    env::promise_create(
        target.clone(),
        method,
        args,
        NearToken::from_yoctonear(deposit),
        Gas::from_tgas(gas_tgas),
    )
}

fn joint(idx: &[PromiseIndex]) -> PromiseIndex {
    match idx {
        [one] => *one,
        _ => env::promise_and(idx),
    }
}

fn gas_left_tgas() -> u64 {
    env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas()) / TGAS
}

fn join_and_then(ps: Vec<PromiseIndex>, method: &str, args: Vec<u8>, min_cb_tgas: u64) {
    let cb = env::promise_batch_then(joint(&ps), &env::current_account_id());
    env::promise_batch_action_function_call_weight(
        cb,
        method,
        &args,
        NearToken::from_yoctonear(0),
        Gas::from_tgas(min_cb_tgas),
        GasWeight(1),
    );
}

crate::near_json! {
    /// C70-50 (`docs/money-flows/close-account.md`): owner-only close state machine (`1` yocto on
    /// predecessor door; standalone `OwnerOp::Close` on signed door).
    #[payable]
    pub fn owner_close_account(
        &mut self,
        beneficiary: Option<AccountId>,
        assets: Option<Vec<CloseAsset>>,
        keys: Option<Vec<PublicKey>>,
        abort: Option<bool>,
    ) {
        self.assert_owner();
        self.close_account_entry(beneficiary, assets, keys, abort);
        // Never allow carried platform consents once closing begins.
        if !is_closing() {
            crate::platform::controls::carry_from_input();
        }
    }
}

impl TradingAccount {
    fn check_beneficiary(&self, b: &AccountId) {
        let me = env::current_account_id();
        if *b == me
            || *b == self.wrap
            || *b == verifier()
            || b.as_str() == intents::DEFAULT_INTENTS
            || *b == upgrade::factory_id()
            || (self.home_is_intents() && *b == self.owner)
        {
            fail("E_BAD_OP");
        }
    }

    fn normalize_assets(&self, raw: Vec<CloseAsset>) -> Vec<CloseAsset> {
        let me = env::current_account_id();
        let ver = verifier();
        let mut out = Vec::with_capacity(raw.len());
        for a in raw {
            match &a {
                CloseAsset::Ft(t) => {
                    if *t == me || *t == ver || t.as_str() == intents::DEFAULT_INTENTS {
                        fail("E_BAD_OP");
                    }
                    // Row 1.17: wNEAR named as an FT takes Phase 3's dedicated wNEAR unwrap+unregister.
                    if *t == self.wrap {
                        continue;
                    }
                }
                CloseAsset::Mt { contract, token_id } => {
                    if *contract == me
                        || *contract == ver
                        || contract.as_str() == intents::DEFAULT_INTENTS
                        || !valid_id_str(token_id)
                    {
                        fail("E_BAD_OP");
                    }
                }
                CloseAsset::Intents(id) => {
                    if !valid_id_str(id) {
                        fail("E_BAD_OP");
                    }
                    if let Some(acct) = id.strip_prefix("nep141:") {
                        let acct: AccountId = acct.parse().unwrap_or_else(|_| fail("E_BAD_OP"));
                        if acct == me {
                            fail("E_BAD_OP");
                        }
                    } else if let Some(rest) = id.strip_prefix("nep245:") {
                        let Some((contract, inner)) = rest.split_once(':') else {
                            fail("E_BAD_OP");
                        };
                        let c: AccountId = contract.parse().unwrap_or_else(|_| fail("E_BAD_OP"));
                        if c == me || inner.is_empty() {
                            fail("E_BAD_OP");
                        }
                    } else {
                        fail("E_BAD_OP");
                    }
                }
            }
            push_unique_asset(&mut out, a);
        }
        out
    }

    fn normalize_keys(&self, raw: Vec<PublicKey>) -> Vec<PublicKey> {
        let rel = relayer_keys_or_empty();
        let mut out = Vec::with_capacity(raw.len());
        for k in raw {
            if k.curve_type() == near_sdk::CurveType::MLDSA65 {
                fail("E_BAD_KEYS");
            }
            if rel.contains(&k) || self.automation_key().as_ref() == Some(&k) {
                continue;
            }
            if !out.contains(&k) {
                out.push(k);
            }
        }
        out
    }

    /// Pre-validation shared with `owner_signed_check` (non-mutating when possible).
    pub(crate) fn check_close_op(
        &self,
        beneficiary: Option<&AccountId>,
        assets: Option<&[CloseAsset]>,
        keys: Option<&[PublicKey]>,
        abort: Option<bool>,
    ) {
        if abort.unwrap_or(false) {
            if beneficiary.is_some() || assets.is_some() || keys.is_some() {
                fail("E_BAD_OP");
            }
            let Some(cz) = load_close() else {
                fail("E_NOT_CLOSING");
            };
            if abort_blocked(&cz) {
                fail("E_CLOSING");
            }
            return;
        }
        if let Some(b) = beneficiary {
            self.check_beneficiary(b);
        }
        if let Some(a) = assets {
            let _ = self.normalize_assets(a.to_vec());
        }
        if keys.is_some_and(|ks| ks.iter().any(|k| k.curve_type() == near_sdk::CurveType::MLDSA65)) {
            fail("E_BAD_KEYS");
        }
        if !is_closing() {
            if upgrade::in_flight() {
                fail("E_IN_FLIGHT");
            }
            if upgrade::applying().is_some() {
                fail("E_AUTO_APPLYING");
            }
            if env::storage_has_key(crate::K_INSTALLING) {
                fail("E_AUTOMATION_BUSY");
            }
            if chain::in_flight_count() > 0 || chain::intents_routes_live() || chain::escrow_total() > 0 {
                fail("E_Q_BUSY");
            }
            if chain::lock_of(unwrap::K_MEASURE).is_some() || chain::lock_of(self.wrap.as_str()).is_some() {
                fail("E_Q_BUSY");
            }
            if let Some(a) = assets {
                for item in a {
                    match item {
                        CloseAsset::Ft(t) if chain::lock_of(t.as_str()).is_some() => fail("E_Q_BUSY"),
                        CloseAsset::Intents(id) => {
                            if let Some(t) = id.strip_prefix("nep141:") {
                                if chain::lock_of(t).is_some() {
                                    fail("E_Q_BUSY");
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    pub(crate) fn close_account_entry(
        &mut self,
        beneficiary: Option<AccountId>,
        assets: Option<Vec<CloseAsset>>,
        keys: Option<Vec<PublicKey>>,
        abort: Option<bool>,
    ) {
        if abort.unwrap_or(false) {
            if beneficiary.is_some() || assets.is_some() || keys.is_some() {
                fail("E_BAD_OP");
            }
            let Some(cz) = load_close() else {
                fail("E_NOT_CLOSING");
            };
            if abort_blocked(&cz) {
                fail("E_CLOSING");
            }
            // If an undeletable (>1 N) gas key (or retained failed non-gas key) remained after Phase 4
            // wiped `ar`/`rl`/`ag`, restore it to `ar`/`rl` (F_DEAD | F_RETIRED) and `ag` (UNR-E-09).
            if !cz.undeletable_relayers.is_empty() {
                let mut cur = relayer_keys_or_empty();
                let mut rl = platform::roles::load_rl();
                for pk in &cz.undeletable_relayers {
                    if !cur.contains(pk) {
                        cur.push(pk.clone());
                    }
                    rl.set_flags(
                        pk,
                        |f| f | platform::roles::F_RETIRED | platform::roles::F_DEAD,
                    );
                }
                crate::save_relayer_keys(&cur);
                platform::roles::save(&rl);
            }
            for (pk, lanes) in &cz.undeletable_gas_lanes {
                crate::automation::ag_set(pk, Some(*lanes));
            }
            // UNR-F-02 (+ S1 shell-resume): if Phase 4 stage 2+ already began wiping platform/security storage
            // (including shell-done accounts resuming through Assets for wNEAR re-check), fail-close caps,
            // relayer allowance, 1Click override, daily spend, `follow`, and device/relayer doors until
            // platform config is re-synced and limits restored.
            let wiped = cz.resync_required
                || cz.shell_done
                || cz.phase > ClosePhase::State
                || (cz.phase == ClosePhase::State
                    && (cz.state_stage > 2 || (cz.state_stage == 2 && cz.state_cursor > 0)));
            // UNR-G-01 (+ Fable 5.2): clear TTL on abort while keeping `seq` monotonic so an
            // immediate re-close cannot reuse `(seq, stage, cursor)` while aborted callbacks run.
            let (v_seq, _) = load_venues_lock();
            if v_seq > 0 {
                save_venues_lock(v_seq.saturating_add(1), 0);
            }
            if wiped {
                // UNR-G-02 (+ Fable 5.2): clear K_PC on wiped-abort too so a mid-Stage-2 abort
                // cannot leave stale `pc.read[p] > 0` stamps for a `pages: []` sync to lift K_CLOSE.
                env::storage_remove(platform::records::K_PC);
                intents::save_withdraw_cap(0);
                intents::save_withdraw_cap_usd(0);
                env::storage_write(crate::K_RELAYER_ALLOWANCE, &0u128.to_le_bytes());
                intents::save_oneclick(&intents::OneClickConfig {
                    keys: vec![],
                    max_slippage_bps: 0,
                    intents: intents::DEFAULT_INTENTS.parse().unwrap_or_else(|_| fail("E_STATE")),
                    max_loss_bps: intents::MIN_MAX_LOSS_BPS,
                });
                let po = platform::records::Po { follow: false, ..platform::records::Po::default() };
                env::storage_write(
                    platform::records::K_PO,
                    &near_sdk::borsh::to_vec(&po).unwrap_or_else(|_| fail("E_STATE")),
                );
                self.day.start_ns = crate::policy::utc_day_start(env::block_timestamp());
                self.day.spent_yocto = self.caps.daily_cap_yocto.0;
                env::storage_write(K_CLOSE, &CLOSE_ABORT_LOCK);
            } else {
                env::storage_remove(K_CLOSE);
            }
            close_event("close_aborted", &format!("{{\"phase\":\"{}\"}}", cz.phase.as_str()));
            return;
        }

        // UNR-E-04: enforce prepaid gas floor on both initial entry and resume calls.
        if env::prepaid_gas() < Gas::from_tgas(GAS_MIN_ENTRY) {
            fail("E_GAS");
        }

        let mut cz = match load_close() {
            Some(mut existing) => {
                if let Some(b) = beneficiary {
                    self.check_beneficiary(&b);
                    existing.beneficiary = Some(b);
                    // Resuming a shell account into Phase 6 delete re-checks wNEAR in case shell sweep
                    // re-registered wrap.near for a signer-kind owner (State & Factory already ran).
                    // N-2: enforce Q6 settle window after any shell sweep send before resuming.
                    if existing.shell_done && !existing.undeletable && self.home_is_intents() {
                        if env::block_height() < existing.last_move_height.saturating_add(CLOSE_SETTLE_BLOCKS)
                        {
                            fail("E_CLOSE_SETTLING");
                        }
                        existing.wnear_done = false;
                        existing.resync_required = true;
                        existing.phase = ClosePhase::Assets;
                    }
                }
                if let Some(a) = assets {
                    if existing.phase <= ClosePhase::Assets {
                        let norm = self.normalize_assets(a);
                        if norm != existing.spec_assets {
                            // N-3: preserve close-discovered assets (DCL/Plach/Intents pulls not in old spec_assets).
                            let mut merged = norm.clone();
                            for item in &existing.assets {
                                if !existing.spec_assets.contains(item) {
                                    push_unique_asset(&mut merged, item.clone());
                                }
                            }
                            existing.spec_assets = norm;
                            existing.assets = merged;
                        }
                    }
                }
                if let Some(k) = keys {
                    if existing.phase == ClosePhase::Settle {
                        let norm = self.normalize_keys(k);
                        if norm != existing.spec_keys {
                            existing.spec_keys = norm.clone();
                            existing.keys = norm;
                        }
                    }
                }
                save_close(&existing);
                existing
            }
            None => {
                let eff_beneficiary = match beneficiary {
                    Some(b) => {
                        self.check_beneficiary(&b);
                        Some(b)
                    }
                    None if !self.home_is_intents() => Some(self.owner.clone()),
                    None => None,
                };
                let norm_assets = self.normalize_assets(assets.unwrap_or_default());
                let norm_keys = self.normalize_keys(keys.unwrap_or_default());

                if env::prepaid_gas() < Gas::from_tgas(GAS_MIN_ENTRY) {
                    fail("E_GAS");
                }
                // Rule 3: settle expired routes first, then verify zero live work or locks.
                if chain::in_flight_count() > 0 || chain::escrow_total() > 0 {
                    self.sweep(GAS_MIN_ENTRY * TGAS);
                }
                if upgrade::in_flight() {
                    fail("E_IN_FLIGHT");
                }
                if upgrade::applying().is_some() {
                    fail("E_AUTO_APPLYING");
                }
                if env::storage_has_key(crate::K_INSTALLING) {
                    fail("E_AUTOMATION_BUSY");
                }
                if chain::in_flight_count() > 0 || chain::intents_routes_live() || chain::escrow_total() > 0
                {
                    fail("E_Q_BUSY");
                }
                if chain::lock_of(unwrap::K_MEASURE).is_some()
                    || chain::lock_of(self.wrap.as_str()).is_some()
                {
                    fail("E_Q_BUSY");
                }
                for item in &norm_assets {
                    match item {
                        CloseAsset::Ft(t) if chain::lock_of(t.as_str()).is_some() => fail("E_Q_BUSY"),
                        CloseAsset::Intents(id) => {
                            if let Some(t) = id.strip_prefix("nep141:") {
                                if chain::lock_of(t).is_some() {
                                    fail("E_Q_BUSY");
                                }
                            }
                        }
                        _ => {}
                    }
                }

                let init_cz = CloseState {
                    v: CLOSE_RECORD_V1,
                    beneficiary: eff_beneficiary.clone(),
                    phase: ClosePhase::Settle,
                    assets: norm_assets.clone(),
                    spec_assets: norm_assets,
                    keys: norm_keys.clone(),
                    spec_keys: norm_keys,
                    settled_orders: false,
                    venues_done: false,
                    wnear_done: false,
                    state_stage: 0,
                    state_cursor: 0,
                    undeletable: false,
                    undeletable_relayers: vec![],
                    undeletable_gas_lanes: vec![],
                    shell_done: false,
                    withdraw_pending_until_ns: 0,
                    last_move_height: env::block_height(),
                    resync_required: is_abort_locked(),
                };
                save_close(&init_cz);
                let b_json =
                    eff_beneficiary.as_ref().map_or("null".to_string(), |b| jstr(b.as_str()));
                close_event(
                    "close_started",
                    &format!("{{\"beneficiary\":{b_json},\"assets\":{}}}", init_cz.assets.len()),
                );
                init_cz
            }
        };

        match cz.phase {
            ClosePhase::Settle => self.run_close_settle(&mut cz),
            ClosePhase::Assets => self.run_close_assets(&mut cz),
            ClosePhase::State => self.run_close_state(&mut cz),
            ClosePhase::Factory => self.run_close_factory(&mut cz),
            ClosePhase::Leave => self.run_close_leave(&mut cz),
        }
    }

    // ---------------- Phase 2: Settle (orders + keys) ----------------

    fn run_close_settle(&mut self, cz: &mut CloseState) {
        if !cz.settled_orders {
            let mut idx = crate::order_index();
            if !idx.is_empty() {
                let take = idx.len().min(CLOSE_ORDERS_PAGE);
                let batch: Vec<u64> = idx.drain(..take).map(|(id, _)| id).collect();
                crate::drop_orders(&batch, true);
                crate::set_order_index(&idx);
                for id in batch {
                    order_event("order_cancelled", id);
                }
                cz.last_move_height = env::block_height();
                if !idx.is_empty() {
                    save_close(cz);
                    return;
                }
            }
            cz.settled_orders = true;
            save_close(cz);
        }

        // Vacate automation slot cleanly (`ak` + `F_NEXT` retired into `ar`/`rl`).
        self.revoke_for_close();

        let rel_pending: Vec<PublicKey> = relayer_keys_or_empty()
            .into_iter()
            .filter(|k| !cz.undeletable_relayers.contains(k))
            .collect();
        if rel_pending.is_empty() && cz.keys.is_empty() {
            cz.phase = ClosePhase::Assets;
            save_close(cz);
            let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
            if left >= GAS_MIN_PHASE * TGAS {
                self.run_close_assets(cz);
            }
            return;
        }

        let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
        if left < GAS_MIN_ENTRY * TGAS {
            save_close(cz);
            return;
        }

        let rel_batch: Vec<PublicKey> = rel_pending.into_iter().take(CLOSE_KEYS_PAGE).collect();
        let dev_cap = CLOSE_KEYS_PAGE.saturating_sub(rel_batch.len());
        let dev_batch: Vec<PublicKey> = cz.keys.iter().take(dev_cap).cloned().collect();
        // UNR-E-23: mark relayer keys F_DELETING in `rl` before scheduling DeleteKey batches.
        if !rel_batch.is_empty() {
            let mut rl = platform::roles::load_rl();
            for k in &rel_batch {
                rl.set_flags(k, |f| f | platform::roles::F_DELETING);
            }
            platform::roles::save(&rl);
        }
        let me = env::current_account_id();
        let mut ps: Vec<PromiseIndex> = Vec::with_capacity(rel_batch.len() + dev_batch.len());
        for k in rel_batch.iter().chain(dev_batch.iter()) {
            let p = env::promise_batch_create(&me);
            env::promise_batch_action_delete_key(p, k);
            ps.push(p);
        }
        let args = near_sdk::borsh::to_vec(&(rel_batch, dev_batch)).unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(ps, "on_close_keys", args, GAS_CLOSE_CB);
    }

    // ---------------- Phase 3: Assets (Venues -> Intents -> wNEAR -> FT -> MT) ----------------

    fn finish_assets_if_done(cz: &mut CloseState) {
        if cz.phase == ClosePhase::Assets && cz.venues_done {
            cz.state_stage = 0;
            cz.state_cursor = 0;
        }
        if cz.venues_done && cz.wnear_done && cz.assets.is_empty() {
            // UNR-E-11(c): clear any residual FT/intents locks before clearing `spec_assets`.
            for a in &cz.spec_assets {
                match a {
                    CloseAsset::Ft(t) => chain::store::clear_lock(t.as_str()),
                    CloseAsset::Intents(id) => {
                        if let Some(t) = id.strip_prefix("nep141:") {
                            chain::store::clear_lock(t);
                        }
                    }
                    CloseAsset::Mt { .. } => {}
                }
            }
            cz.spec_assets.clear();
            cz.spec_keys.clear();
            if cz.shell_done {
                cz.shell_done = false;
                cz.phase = ClosePhase::Leave;
            } else {
                cz.phase = ClosePhase::State;
            }
        }
        save_close(cz);
    }

    fn run_close_assets(&mut self, cz: &mut CloseState) {
        if !cz.venues_done {
            return self.start_close_venues(cz, false);
        }
        if cz.assets.iter().any(|a| matches!(a, CloseAsset::Intents(_))) {
            return self.start_close_intents(cz);
        }
        if !cz.wnear_done {
            return self.start_close_wnear();
        }
        if cz.assets.iter().any(|a| matches!(a, CloseAsset::Ft(_))) {
            return self.start_close_ft(cz);
        }
        if cz.assets.iter().any(|a| matches!(a, CloseAsset::Mt { .. })) {
            return self.start_close_mt(cz);
        }
        Self::finish_assets_if_done(cz);
        let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
        if left >= GAS_MIN_PHASE * TGAS {
            match cz.phase {
                ClosePhase::State => self.run_close_state(cz),
                ClosePhase::Leave => self.run_close_leave(cz),
                _ => {}
            }
        }
    }

    fn venues_scan_gas(dcl_len: usize, has_plach: bool) -> u64 {
        15 + (dcl_len as u64) * (GAS_VIEW + GAS_PER_ACTION)
            + if has_plach { (GAS_VIEW + GAS_PER_ACTION) + (GAS_PLACH_VIEW + GAS_PER_ACTION) } else { 0 }
            + GAS_PER_ACTION
            + GAS_CLOSE_CB
    }

    fn start_close_venues(&mut self, cz: &mut CloseState, internal_chain: bool) {
        let mut dcl_venues: Vec<AccountId> = vec![];
        let mut plach_venues: Vec<AccountId> = vec![];
        if let Some(d) = self.dispatch_tolerant() {
            for r in d.enumerate() {
                if let Ok(id) = r.id.parse::<AccountId>() {
                    match r.spec.family {
                        DexKind::RheaDcl if !dcl_venues.contains(&id) => dcl_venues.push(id),
                        DexKind::Plach if !plach_venues.contains(&id) => plach_venues.push(id),
                        _ => {}
                    }
                }
            }
        } else {
            for dex in &self.dex_allowlist {
                match dex.kind {
                    DexKind::RheaDcl if !dcl_venues.contains(&dex.id) => dcl_venues.push(dex.id.clone()),
                    DexKind::Plach if !plach_venues.contains(&dex.id) => plach_venues.push(dex.id.clone()),
                    _ => {}
                }
            }
        }
        if dcl_venues.is_empty() && plach_venues.is_empty() {
            clear_venues_ttl();
            cz.venues_done = true;
            cz.state_stage = 0;
            cz.state_cursor = 0;
            Self::finish_assets_if_done(cz);
            return;
        }
        // UNR-G-01: enforce TTL-bounded in-flight lock on top-level resumes and bind a monotonic
        // `(seq, v_idx, from_index)` tuple into the callback Borsh args so overlapping resumes
        // cannot observe transient-0 Plach balances or skip pages/venues.
        let (cur_seq, until) = load_venues_lock();
        let now_h = env::block_height();
        if !internal_chain && now_h < until {
            fail("E_CLOSING");
        }
        let req_seq = cur_seq.saturating_add(1);
        save_venues_lock(req_seq, now_h.saturating_add(CLOSE_VENUES_TTL_BLOCKS));

        // UNR-F-01: scan one Plach venue per step using `cz.state_stage` (venue idx) and
        // `cz.state_cursor` (`from_index`), with dedicated `GAS_PLACH_VIEW = 12` TGas.
        let v_idx = cz.state_stage as usize;
        let active_plach = plach_venues.get(v_idx);
        let from_index = if active_plach.is_some() { cz.state_cursor } else { 0 };
        let me = env::current_account_id();
        let me_args = format!("{{\"account_id\":\"{me}\"}}").into_bytes();
        let mut ps: Vec<PromiseIndex> = Vec::with_capacity(dcl_venues.len() + if active_plach.is_some() { 2 } else { 0 });
        for v in &dcl_venues {
            ps.push(pcall(v, "list_user_assets", &me_args, 0, GAS_VIEW));
        }
        if let Some(v) = active_plach {
            let reg_args = format!(
                "{{\"account_id\":\"{me}\",\"from_index\":{from_index},\"limit\":{PLACH_ASSETS_PAGE}}}"
            )
            .into_bytes();
            ps.push(pcall(v, "storage_balance_of", &me_args, 0, GAS_VIEW));
            ps.push(pcall(v, "registered_assets_of", &reg_args, 0, GAS_PLACH_VIEW));
        }
        let args = near_sdk::borsh::to_vec(&(
            dcl_venues,
            plach_venues,
            req_seq,
            cz.state_stage,
            from_index,
        ))
        .unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(ps, "on_close_venues_read", args, GAS_CLOSE_CB);
    }

    fn start_close_intents(&self, cz: &CloseState) {
        let ids: Vec<String> = cz
            .assets
            .iter()
            .filter_map(|a| match a {
                CloseAsset::Intents(id) => Some(id.clone()),
                _ => None,
            })
            .take(CLOSE_INTENTS_PAGE)
            .collect();
        let me = env::current_account_id();
        let ver = verifier();
        let ps: Vec<PromiseIndex> = ids
            .iter()
            .map(|id| {
                pcall(
                    &ver,
                    "mt_balance_of",
                    format!("{{\"account_id\":\"{me}\",\"token_id\":{}}}", jstr(id)).as_bytes(),
                    0,
                    GAS_VIEW,
                )
            })
            .collect();
        let args = near_sdk::borsh::to_vec(&ids).unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(ps, "on_close_intents_balances", args, GAS_CLOSE_CB);
    }

    fn start_close_wnear(&self) {
        let me = env::current_account_id();
        let a = format!("{{\"account_id\":\"{me}\"}}").into_bytes();
        let ps = vec![
            pcall(&self.wrap, "ft_balance_of", &a, 0, GAS_VIEW),
            pcall(&self.wrap, "storage_balance_of", &a, 0, GAS_VIEW),
        ];
        join_and_then(ps, "on_close_wnear_read", vec![], GAS_CLOSE_CB);
    }

    fn start_close_ft(&self, cz: &CloseState) {
        let page = if self.home_is_intents() { CLOSE_FT_PAGE_INTENTS } else { CLOSE_FT_PAGE };
        let tokens: Vec<AccountId> = cz
            .assets
            .iter()
            .filter_map(|a| match a {
                CloseAsset::Ft(t) => Some(t.clone()),
                _ => None,
            })
            .take(page)
            .collect();
        let me = env::current_account_id();
        let target = if self.home_is_intents() { verifier() } else { self.owner.clone() };
        let me_args = format!("{{\"account_id\":\"{me}\"}}").into_bytes();
        let target_args = format!("{{\"account_id\":\"{target}\"}}").into_bytes();
        let mut ps: Vec<PromiseIndex> = Vec::with_capacity(tokens.len() * 3);
        for t in &tokens {
            ps.push(pcall(t, "ft_balance_of", &me_args, 0, GAS_VIEW));
        }
        for t in &tokens {
            ps.push(pcall(t, "storage_balance_of", &target_args, 0, GAS_VIEW));
        }
        for t in &tokens {
            ps.push(pcall(t, "storage_balance_of", &me_args, 0, GAS_VIEW));
        }
        let args = near_sdk::borsh::to_vec(&tokens).unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(ps, "on_close_ft_balances", args, GAS_CLOSE_CB);
    }

    fn start_close_mt(&self, cz: &CloseState) {
        let items: Vec<(AccountId, String)> = cz
            .assets
            .iter()
            .filter_map(|a| match a {
                CloseAsset::Mt { contract, token_id } => Some((contract.clone(), token_id.clone())),
                _ => None,
            })
            .take(CLOSE_MT_PAGE)
            .collect();
        let me = env::current_account_id();
        let ps: Vec<PromiseIndex> = items
            .iter()
            .map(|(c, tid)| {
                pcall(
                    c,
                    "mt_balance_of",
                    format!("{{\"account_id\":\"{me}\",\"token_id\":{}}}", jstr(tid)).as_bytes(),
                    0,
                    GAS_VIEW,
                )
            })
            .collect();
        let args = near_sdk::borsh::to_vec(&items).unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(ps, "on_close_mt_balances", args, GAS_CLOSE_CB);
    }

    // ---------------- Phase 4: State (paged key removal + F1 check) ----------------

    fn run_close_state(&mut self, cz: &mut CloseState) {
        let gas_left = || env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
        let mut orders_done = 0usize;
        if cz.state_stage == 0 {
            // UNR-G-03: read seen_ids non-destructively in Stage 0 so aborting before Stage 3 never
            // wipes `seen_orders`, `day.spent_yocto`, or `K_ROUTE_TERMS` (deferred to Stage 3).
            let seen_ids: Vec<String> = if cz.state_cursor == 0 {
                self.seen_orders.0.iter().map(|(id, _)| id.clone()).collect()
            } else {
                vec![]
            };
            let done = chain::store::clear_state_for_close_page(&seen_ids, &mut cz.state_cursor, STATE_GAS_KEEP);
            if !done {
                save_close(cz);
                return;
            }
            cz.state_stage = 1;
            cz.state_cursor = 1;
            if seen_ids.len() >= 64 || gas_left() < STATE_GAS_KEEP {
                save_close(cz);
                return;
            }
        }
        if cz.state_stage == 1 {
            let next_order = env::storage_read(crate::K_ORDER_NEXT)
                .map_or(1, |b| crate::u64_from(&b));
            while cz.state_cursor < next_order {
                if orders_done >= CLOSE_STATE_ORDERS_PER_CALL || gas_left() < STATE_GAS_KEEP {
                    save_close(cz);
                    return;
                }
                let end = (cz.state_cursor + CLOSE_STATE_ORDERS_CHUNK).min(next_order);
                let batch: Vec<u64> = (cz.state_cursor..end).collect();
                for &id in &batch {
                    if let Some(o) = crate::load_order(id) {
                        chain::store::clear_lock(o.token_in.as_str());
                        chain::store::clear_lock(o.token_out.as_str());
                    }
                    if let Some(ro) = chain::load_order_route(id) {
                        for m in ro.mid_tokens() {
                            chain::store::clear_lock(m.as_str());
                        }
                    }
                    env::storage_remove(&[b"ro".as_slice(), &id.to_le_bytes()].concat());
                    // UNR-E-16 defense-in-depth: release any orphaned `sk+order:<id>` stake.
                    crate::stake::release(&format!("order:{id}"));
                }
                orders_done += batch.len();
                crate::drop_orders(&batch, true);
                cz.state_cursor = end;
            }
            env::storage_remove(crate::K_ORDER_NEXT);
            env::storage_remove(crate::K_ORDER_INDEX);
            env::storage_remove(crate::K_ORDERS_PENDING);
            cz.state_stage = 2;
            cz.state_cursor = 0;
            if orders_done >= CLOSE_STATE_ORDERS_CHUNK as usize {
                save_close(cz);
                return;
            }
        }
        if cz.state_stage == 2 {
            if gas_left() < STATE_GAS_KEEP {
                save_close(cz);
                return;
            }
            let before_p = env::storage_usage();
            let allowlist_ids: Vec<String> =
                self.dex_allowlist.iter().map(|d| d.id.to_string()).collect();
            let done = platform::clear_for_close_page(&allowlist_ids, &mut cz.state_cursor, STATE_GAS_KEEP);
            if !done {
                save_close(cz);
                return;
            }
            cz.state_stage = 3;
            cz.state_cursor = 0;
            if before_p.saturating_sub(env::storage_usage()) >= 2_000 {
                save_close(cz);
                return;
            }
        }
        if cz.state_stage == 3 {
            if gas_left() < CLOSE_STATE_MARGIN_RESERVE_GAS * TGAS {
                save_close(cz);
                return;
            }
            // UNR-G-03 (+ Fable 5.2): drain `seen_orders` & `day.spent_yocto` only at Stage 3
            // (where `wiped` is guaranteed true on any subsequent Q5 abort). Because `STATE` is
            // re-serialized after this call returns, subtract the drained `seen_orders` bytes when
            // checking `CLOSE_STATE_LIMIT` so active accounts do not hit a spurious `state_too_large`.
            let seen_bytes: u64 = self
                .seen_orders
                .0
                .iter()
                .map(|(id, _)| 4 + id.len() as u64 + 8)
                .sum();
            self.clear_for_close();
            let now = env::block_timestamp();
            let max_q = intents::used_quotes()
                .into_iter()
                .chain(intents::owner_quotes())
                .filter(|(_, t)| *t >= now)
                .map(|(_, t)| t)
                .max()
                .unwrap_or(0);
            cz.withdraw_pending_until_ns = cz.withdraw_pending_until_ns.max(max_q);
            for k in [
                crate::K_DAY_GAS,
                crate::K_AUTOMATION,
                crate::K_GAS_KEYS,
                crate::K_PENDING_CAPS,
                crate::K_INSTALLING,
                crate::K_PENDING_BASE,
                crate::K_INIT_REG,
                crate::K_RELAYER_WEEK,
                crate::K_RELAYER_ALLOWANCE,
                crate::K_RELAYER_KEYS,
                crate::K_KEY_HOLD,
                K_CLOSE_VENUES,
                chain::store::K_ROUTE_TERMS,
                unwrap::K_UNWRAP_PENDING,
                upgrade::K_AUTO_UPGRADE,
                upgrade::K_APPLYING,
                upgrade::K_IN_FLIGHT,
                intents::K_DESTS,
                intents::K_ONECLICK,
                intents::K_WITHDRAW_CAP,
                intents::K_WITHDRAW_DAY,
                intents::K_WITHDRAW_CAP_USD,
                intents::K_USED_QUOTES,
                intents::K_OWNER_QUOTES,
                crate::builder::K_BUILDERS,
                crate::fires::K_FB,
                b"gf",
            ] {
                env::storage_remove(k);
            }
            chain::store::clear_lock(unwrap::K_MEASURE);
            chain::store::clear_lock(self.wrap.as_str());
            save_close(cz);
            let px_bytes = if env::storage_has_key(platform::records::K_PX) {
                (platform::records::K_PX.len() + platform::records::PX_BYTES + 40) as u64
            } else {
                0
            };
            let post_px = env::storage_usage()
                .saturating_sub(px_bytes)
                .saturating_sub(seen_bytes);
            if post_px > CLOSE_STATE_LIMIT {
                close_stopped(
                    "state",
                    "state_too_large",
                    &format!(",\"bytes\":\"{post_px}\""),
                );
                return;
            }
            cz.phase = ClosePhase::Factory;
            save_close(cz);
            close_event("close_state_done", &format!("{{\"bytes\":\"{post_px}\"}}"));
            if gas_left() >= GAS_MIN_PHASE * TGAS {
                self.run_close_factory(cz);
            }
        }
    }

    // ---------------- Phase 5: Factory (`on_account_closed` + `px` swap) ----------------

    fn run_close_factory(&mut self, cz: &mut CloseState) {
        // UNR-E-02 / UNR-E-12: refuse re-entry while `on_account_closed` is already in flight.
        if cz.state_stage == 4 {
            fail("E_CLOSING");
        }
        // UNR-E-02 / UNR-E-04: guarantee enough remaining gas for `on_account_closed` + `on_close_factory`
        // BEFORE removing `K_PX` and flipping `state_stage = 4`.
        if gas_left_tgas() < GAS_FACTORY_CLOSE + GAS_CLOSE_CB + 2 * GAS_PER_ACTION + 10 {
            fail("E_GAS");
        }
        let raw_px = env::storage_read(platform::records::K_PX);
        let byte_cost = env::storage_byte_cost().as_yoctonear();
        let attach = match &raw_px {
            Some(b) => {
                let px: platform::records::Px =
                    near_sdk::borsh::from_slice(b).unwrap_or_else(|_| fail("E_STATE"));
                px.platform_paid
                    .saturating_add(u128::from(px.sync_paid_bytes).saturating_mul(byte_cost))
            }
            None => 0,
        };
        // N-4 & NV-05: check `liquid_balance() < attach` while `K_PX` stays in storage, and keep `K_PX`
        // intact across the cross-contract call. `on_close_factory` removes `K_PX` only on `ok == true`,
        // so the failure path performs zero storage-growing writes (making `LackBalanceForState` in
        // `on_close_factory` impossible).
        if liquid_balance() < attach {
            close_stopped("factory", "low_native", &format!(",\"needed\":\"{attach}\""));
            return;
        }
        cz.last_move_height = env::block_height();
        cz.state_stage = 4;
        save_close(cz);
        let me = env::current_account_id();
        let factory = upgrade::factory_id();
        let cb_args =
            near_sdk::borsh::to_vec(&(raw_px, U128(attach))).unwrap_or_else(|_| fail("E_STATE"));
        Promise::new(factory)
            .function_call(
                "on_account_closed",
                format!("{{\"owner\":\"{}\"}}", self.owner).into_bytes(),
                NearToken::from_yoctonear(attach),
                Gas::from_tgas(GAS_FACTORY_CLOSE),
            )
            .then(Promise::new(me).function_call_weight(
                "on_close_factory",
                cb_args,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_CLOSE_CB),
                GasWeight(1),
            ))
            .detach();
    }

    // ---------------- Phase 6: Leave (probe -> DeleteAccount, or shell sweep §5) ----------------

    fn run_close_leave(&mut self, cz: &mut CloseState) {
        if let (Some(b), false) = (cz.beneficiary.clone(), cz.undeletable) {
            let now = env::block_timestamp();
            if cz.withdraw_pending_until_ns >= now || intents::has_live_markers(now) {
                fail("E_CLOSE_WITHDRAW_PENDING");
            }
            if env::block_height() < cz.last_move_height.saturating_add(CLOSE_SETTLE_BLOCKS) {
                fail("E_CLOSE_SETTLING");
            }
            let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
            if left < GAS_PROBE_MIN * TGAS {
                fail("E_GAS");
            }
            // Rule 13: RESERVE and owner_hold waived in the final sweep.
            let liq = liquid_balance();
            let cb_args = near_sdk::borsh::to_vec(&(b.clone(), U128(liq)))
                .unwrap_or_else(|_| fail("E_STATE"));
            Promise::new(b)
                .transfer(NearToken::from_yoctonear(liq))
                .then(Promise::new(env::current_account_id()).function_call_weight(
                    "on_close_probe",
                    cb_args,
                    NearToken::from_yoctonear(0),
                    Gas::from_tgas(GAS_CLOSE_CB),
                    GasWeight(1),
                ))
                .detach();
            return;
        }

        // Shell end (§5): sweep liquid NEAR home with RESERVE and owner_hold waived, keeping only `cz`
        // plus minimal state headroom so later Q5 abort or resume-to-delete remains executable.
        cz.shell_done = true;
        let headroom = shell_headroom(Some(cz));
        let liq = liquid_balance();
        if !self.home_is_intents() {
            let amt = liq.saturating_sub(headroom);
            if amt > 0 {
                // N-2: stamp last_move_height whenever shell sweep sends.
                cz.last_move_height = env::block_height();
                save_close(cz);
                Promise::new(self.owner.clone()).transfer(NearToken::from_yoctonear(amt)).detach();
            } else {
                save_close(cz);
            }
            close_event(
                "close_shell",
                &format!(
                    "{{\"home\":\"{}\",\"amount\":\"{amt}\",\"undeletable\":{}}}",
                    self.owner, cz.undeletable
                ),
            );
            return;
        }
        // N-2: stamp last_move_height as signer-kind shell sweep starts.
        cz.last_move_height = env::block_height();
        save_close(cz);
        // Signer-kind shell: ensure wrap.near is registered before near_deposit + ft_transfer_call.
        // UNR-E-04: reserve 117 TGas for on_close_shell_wrap (12 + 10 + 5 + 85 + 5).
        let me = env::current_account_id();
        Promise::new(self.wrap.clone())
            .function_call(
                "storage_balance_of",
                format!("{{\"account_id\":\"{me}\"}}").into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_VIEW),
            )
            .then(Promise::new(me).function_call_weight(
                "on_close_shell_wrap",
                vec![],
                NearToken::from_yoctonear(0),
                Gas::from_tgas(117),
                GasWeight(1),
            ))
            .detach();
    }
}

#[near]
impl TradingAccount {
    #[private]
    pub fn on_close_keys(
        &mut self,
        #[serializer(borsh)] relayer_keys: Vec<PublicKey>,
        #[serializer(borsh)] device_keys: Vec<PublicKey>,
    ) {
        // N-1: always clear `F_DELETING` / update `ar` & `rl` first even if close was aborted while
        // the `DeleteKey` batch was in flight (matches `on_close_factory`).
        let mut rel_outcomes: Vec<(bool, Option<u32>)> = Vec::with_capacity(relayer_keys.len());
        for (i, pk) in relayer_keys.iter().enumerate() {
            let ok = landed(i);
            let gas_lanes = crate::automation::gas_lanes(pk);
            self.key_deleted(pk, ok);
            close_event(
                "relayer_key_deleted",
                &format!("{{\"public_key\":{},\"ok\":{ok}}}", jstr(&String::from(pk))),
            );
            rel_outcomes.push((ok, gas_lanes));
        }
        let n_rel = relayer_keys.len();
        for (j, pk) in device_keys.iter().enumerate() {
            key_removed_event(pk, landed(n_rel + j));
        }
        let Some(mut cz) = load_close() else {
            return;
        };
        let mut deleted = 0u32;
        let mut undeletable = 0u32;
        for (pk, (ok, gas_lanes)) in relayer_keys.iter().zip(rel_outcomes) {
            if ok {
                deleted += 1;
            } else if let Some(lanes) = gas_lanes {
                undeletable += 1;
                cz.undeletable = true;
                if !cz.undeletable_relayers.contains(pk) {
                    cz.undeletable_relayers.push(pk.clone());
                }
                if !cz.undeletable_gas_lanes.iter().any(|(k, _)| k == pk) {
                    cz.undeletable_gas_lanes.push((pk.clone(), lanes));
                }
            } else {
                // UNR-E-09: a failed non-gas DeleteKey is retained in `ar` by `key_deleted`
                // (`F_DEAD`); record it in `undeletable_relayers` without setting `cz.undeletable`
                // so Phase 2 advances instead of looping forever while still permitting DeleteAccount.
                if relayer_keys_or_empty().contains(pk) && !cz.undeletable_relayers.contains(pk) {
                    cz.undeletable_relayers.push(pk.clone());
                }
                deleted += 1;
            }
        }
        for pk in &device_keys {
            cz.keys.retain(|x| x != pk);
            deleted += 1;
        }
        cz.last_move_height = env::block_height();
        let more_rel = relayer_keys_or_empty().iter().any(|k| !cz.undeletable_relayers.contains(k));
        if !more_rel && cz.keys.is_empty() {
            cz.phase = ClosePhase::Assets;
        }
        save_close(&cz);
        close_event("close_keys_done", &format!("{{\"deleted\":{deleted},\"undeletable\":{undeletable}}}"));
        if undeletable > 0 {
            close_stopped("settle", "undeletable", "");
        }
    }

    #[private]
    pub fn on_close_venues_read(
        &mut self,
        #[serializer(borsh)] dcl_venues: Vec<AccountId>,
        #[serializer(borsh)] plach_venues: Vec<AccountId>,
        #[serializer(borsh)] req_seq: u64,
        #[serializer(borsh)] req_v_idx: u8,
        #[serializer(borsh)] req_from_index: u64,
    ) {
        let Some(mut cz) = load_close() else {
            return;
        };
        // UNR-G-01: ignore stale/mis-bound callbacks whose `(seq, v_idx, from_index)` does not match live state.
        let (active_seq, _) = load_venues_lock();
        if cz.phase != ClosePhase::Assets
            || cz.venues_done
            || req_seq != active_seq
            || req_v_idx != cz.state_stage
            || req_from_index != cz.state_cursor
        {
            return;
        }
        let me = env::current_account_id();
        let v_idx = req_v_idx as usize;
        let active_plach = plach_venues.get(v_idx).cloned();
        let from_index = if active_plach.is_some() { req_from_index } else { 0 };
        let plach_total = plach_venues.len() as u8;

        // Phase 1: strictly parse all read results before scheduling any promise (UNR-E-04 / UNR-E-11 / UNR-F-12).
        let mut dcl_items: Vec<(AccountId, AccountId)> = vec![];
        for (i, dcl) in dcl_venues.iter().enumerate() {
            let Ok(b) = env::promise_result_checked(i as u64, 16_384) else {
                clear_venues_ttl();
                close_stopped("assets", "venue_read_failed", &format!(",\"venue\":\"{dcl}\""));
                return;
            };
            let Some(obj) = Obj::open(&b, None) else {
                clear_venues_ttl();
                close_stopped("assets", "venue_read_failed", &format!(",\"venue\":\"{dcl}\""));
                return;
            };
            for (tok_s, raw_val) in obj.fields() {
                let Some(amt) = de_u128(raw_val) else {
                    clear_venues_ttl();
                    close_stopped("assets", "venue_read_failed", &format!(",\"venue\":\"{dcl}\""));
                    return;
                };
                let Ok(tok) = tok_s.parse::<AccountId>() else {
                    clear_venues_ttl();
                    close_stopped("assets", "venue_read_failed", &format!(",\"venue\":\"{dcl}\""));
                    return;
                };
                if amt == 0 {
                    continue;
                }
                dcl_items.push((dcl.clone(), tok));
            }
        }

        let base = dcl_venues.len();
        let mut had_storage = false;
        let mut page_full = false;
        let mut plach_plan: Option<(AccountId, Vec<String>, u128)> = None;
        if let Some(ref plach) = active_plach {
            let sb = env::promise_result_checked(base as u64, 512);
            let reg_res = env::promise_result_checked((base + 1) as u64, 16_384);
            let (registered, avail) = match sb {
                Ok(ref b) => {
                    let t = crate::json::trim(b);
                    if t.is_empty() || t == b"null" {
                        (false, 0u128)
                    } else {
                        let Some(avail) = Obj::open(t, None).and_then(|o| o.req_u128("available")) else {
                            clear_venues_ttl();
                            close_stopped("assets", "venue_read_failed", &format!(",\"venue\":\"{plach}\""));
                            return;
                        };
                        (true, avail)
                    }
                }
                Err(_) => {
                    clear_venues_ttl();
                    close_stopped("assets", "venue_read_failed", &format!(",\"venue\":\"{plach}\""));
                    return;
                }
            };
            had_storage = registered;
            let mut aids: Vec<String> = vec![];
            if let Ok(rb) = reg_res {
                let Ok(pairs) = near_sdk::serde_json::from_slice::<Vec<(String, String)>>(&rb) else {
                    clear_venues_ttl();
                    close_stopped("assets", "venue_read_failed", &format!(",\"venue\":\"{plach}\""));
                    return;
                };
                // UNR-F-01: full page advances cursor instead of failing closed.
                page_full = pairs.len() >= PLACH_ASSETS_PAGE;
                for (aid, amt_s) in pairs {
                    let Ok(amt) = amt_s.parse::<u128>() else {
                        clear_venues_ttl();
                        close_stopped("assets", "venue_read_failed", &format!(",\"venue\":\"{plach}\""));
                        return;
                    };
                    if amt > 0 {
                        aids.push(aid);
                    }
                }
            } else if registered {
                clear_venues_ttl();
                close_stopped("assets", "venue_read_failed", &format!(",\"venue\":\"{plach}\""));
                return;
            }
            plach_plan = Some((plach.clone(), aids, avail));
        }

        // Phase 2: persist discovered candidate pulled assets into `cz` BEFORE reading `budget`
        // and detaching move promises so `save_close(&cz)` can never fail with `LackBalanceForState`
        // after `budget` is spent down to zero (UNR-E-04 / UNR-E-11).
        let cb_need = 12
            + (dcl_venues.len() as u64) * (GAS_VIEW + GAS_PER_ACTION)
            + u64::from(plach_plan.is_some()) * (GAS_PLACH_VIEW + GAS_PER_ACTION)
            + GAS_PER_ACTION
            + GAS_CLOSE_CB;
        let avail_gas = gas_left_tgas().saturating_sub(cb_need + 15);
        {
            let mut cz_changed = false;
            let mut est_gas = 0u64;
            for (_, tok) in dcl_items.iter().take(CLOSE_DCL_PAGE) {
                let min_item = GAS_DCL_WITHDRAW + GAS_PER_ACTION;
                if est_gas + min_item > avail_gas {
                    break;
                }
                est_gas += min_item;
                if *tok == self.wrap {
                    if cz.wnear_done {
                        cz.wnear_done = false;
                        cz_changed = true;
                    }
                } else {
                    let before = cz.assets.len();
                    push_unique_asset(&mut cz.assets, CloseAsset::Ft(tok.clone()));
                    if cz.assets.len() != before {
                        cz_changed = true;
                    }
                }
            }
            if let Some((_, ref aids, _)) = plach_plan {
                for aid in aids {
                    let min_item = GAS_PLACH_WITHDRAW + GAS_PER_ACTION;
                    if est_gas + min_item > avail_gas {
                        break;
                    }
                    est_gas += min_item;
                    if let Some(tok) = aid.strip_prefix("nep141:").and_then(|s| s.parse::<AccountId>().ok()) {
                        if tok == self.wrap {
                            if cz.wnear_done {
                                cz.wnear_done = false;
                                cz_changed = true;
                            }
                        } else {
                            let before = cz.assets.len();
                            push_unique_asset(&mut cz.assets, CloseAsset::Ft(tok));
                            if cz.assets.len() != before {
                                cz_changed = true;
                            }
                        }
                    }
                }
            }
            if cz_changed {
                save_close(&cz);
            }
        }

        let mut spent_gas = 0u64;
        let mut moves: Vec<PromiseIndex> = vec![];
        let mut pulled_fts: Vec<AccountId> = vec![];
        let mut more_pending = false;
        let mut budget = liquid_balance().saturating_sub(self.owner_hold());
        let dcl_empty_initial = dcl_items.is_empty();

        for (dcl_count, (dcl, tok)) in dcl_items.into_iter().enumerate() {
            let need_reg = tok != self.wrap && budget >= MAX_STORAGE_DEPOSIT;
            let item_gas = if need_reg {
                GAS_FT_STORAGE + GAS_DCL_WITHDRAW + 2 * GAS_PER_ACTION
            } else {
                GAS_DCL_WITHDRAW + GAS_PER_ACTION
            };
            if dcl_count >= CLOSE_DCL_PAGE || spent_gas + item_gas > avail_gas {
                more_pending = true;
                break;
            }
            spent_gas += item_gas;
            let wd_args = format!("{{\"token_id\":\"{tok}\"}}").into_bytes();
            let p = if need_reg {
                budget -= MAX_STORAGE_DEPOSIT;
                let reg = pcall(
                    &tok,
                    "storage_deposit",
                    format!("{{\"account_id\":\"{me}\",\"registration_only\":true}}").as_bytes(),
                    MAX_STORAGE_DEPOSIT,
                    GAS_FT_STORAGE,
                );
                env::promise_then(
                    reg,
                    dcl,
                    "withdraw_asset",
                    &wd_args,
                    NearToken::from_yoctonear(0),
                    Gas::from_tgas(GAS_DCL_WITHDRAW),
                )
            } else {
                pcall(&dcl, "withdraw_asset", &wd_args, 0, GAS_DCL_WITHDRAW)
            };
            moves.push(p);
            if tok != self.wrap && !pulled_fts.contains(&tok) {
                pulled_fts.push(tok);
            }
        }

        let mut stopped_low_native: Option<AccountId> = None;
        if let Some((plach, aids, avail)) = plach_plan {
            let mut plach_moves: Vec<PromiseIndex> = vec![];
            let mut all_aids_fit = true;
            for aid in aids {
                if budget == 0 {
                    stopped_low_native = Some(plach.clone());
                    all_aids_fit = false;
                    more_pending = true;
                    break;
                }
                let nep_tok = aid.strip_prefix("nep141:").and_then(|s| s.parse::<AccountId>().ok());
                let need_reg = nep_tok
                    .as_ref()
                    .is_some_and(|t| *t != self.wrap && budget > MAX_STORAGE_DEPOSIT);
                let item_gas = if need_reg {
                    GAS_FT_STORAGE + GAS_PLACH_WITHDRAW + 2 * GAS_PER_ACTION
                } else {
                    GAS_PLACH_WITHDRAW + GAS_PER_ACTION
                };
                if spent_gas + item_gas > avail_gas {
                    all_aids_fit = false;
                    more_pending = true;
                    break;
                }
                spent_gas += item_gas;
                budget -= 1;
                let wd_args = format!(
                    "{{\"asset_id\":{},\"amount\":{{\"Full\":{{\"at_least\":null}}}}}}",
                    jstr(&aid)
                )
                .into_bytes();
                if let Some(tok) = nep_tok {
                    let p = if need_reg {
                        budget -= MAX_STORAGE_DEPOSIT;
                        let reg = pcall(
                            &tok,
                            "storage_deposit",
                            format!("{{\"account_id\":\"{me}\",\"registration_only\":true}}").as_bytes(),
                            MAX_STORAGE_DEPOSIT,
                            GAS_FT_STORAGE,
                        );
                        env::promise_then(
                            reg,
                            plach.clone(),
                            "withdraw",
                            &wd_args,
                            NearToken::from_yoctonear(1),
                            Gas::from_tgas(GAS_PLACH_WITHDRAW),
                        )
                    } else {
                        pcall(&plach, "withdraw", &wd_args, 1, GAS_PLACH_WITHDRAW)
                    };
                    plach_moves.push(p);
                    if tok != self.wrap && !pulled_fts.contains(&tok) {
                        pulled_fts.push(tok);
                    }
                } else {
                    plach_moves.push(pcall(&plach, "withdraw", &wd_args, 1, GAS_PLACH_WITHDRAW));
                }
            }
            // UNR-F-01: defer Plach `storage_withdraw` until `!page_full && all_aids_fit` on final page.
            if avail > 0 && all_aids_fit && !page_full {
                let sw_gas = GAS_PLACH_STORAGE + GAS_PER_ACTION;
                if budget == 0 {
                    stopped_low_native = Some(plach.clone());
                    more_pending = true;
                    moves.extend(plach_moves);
                } else if spent_gas + sw_gas > avail_gas {
                    more_pending = true;
                    moves.extend(plach_moves);
                } else {
                    let sw = if plach_moves.is_empty() {
                        pcall(&plach, "storage_withdraw", b"{\"amount\":null}", 1, GAS_PLACH_STORAGE)
                    } else {
                        env::promise_then(
                            joint(&plach_moves),
                            plach.clone(),
                            "storage_withdraw",
                            b"{\"amount\":null}",
                            NearToken::from_yoctonear(1),
                            Gas::from_tgas(GAS_PLACH_STORAGE),
                        )
                    };
                    moves.push(sw);
                }
            } else {
                if avail > 0 && !page_full {
                    more_pending = true;
                }
                moves.extend(plach_moves);
            }
        }

        if moves.is_empty() {
            if let Some(plach) = stopped_low_native {
                clear_venues_ttl();
                close_stopped("assets", "low_native", &format!(",\"venue\":\"{plach}\""));
                return;
            }
            if more_pending {
                fail("E_GAS");
            }
            if dcl_empty_initial && active_plach.is_some() && page_full {
                cz.state_stage = v_idx as u8;
                cz.state_cursor = from_index.saturating_add(PLACH_ASSETS_PAGE as u64);
                save_close(&cz);
                if gas_left_tgas() >= Self::venues_scan_gas(dcl_venues.len(), true) {
                    self.start_close_venues(&mut cz, true);
                } else {
                    clear_venues_ttl();
                }
                return;
            }
            if let Some(ref plach) = active_plach {
                if had_storage {
                    close_asset_event(&format!("plach_storage:{plach}"), true, false);
                }
                if dcl_empty_initial && v_idx + 1 < plach_venues.len() {
                    cz.state_stage = (v_idx + 1) as u8;
                    cz.state_cursor = 0;
                    save_close(&cz);
                    if gas_left_tgas() >= Self::venues_scan_gas(dcl_venues.len(), true) {
                        self.start_close_venues(&mut cz, true);
                    } else {
                        clear_venues_ttl();
                    }
                    return;
                }
            }
            clear_venues_ttl();
            cz.venues_done = true;
            cz.state_stage = 0;
            cz.state_cursor = 0;
            Self::finish_assets_if_done(&mut cz);
            return;
        }
        if let Some(plach) = stopped_low_native {
            close_stopped("assets", "low_native", &format!(",\"venue\":\"{plach}\""));
        }
        save_venues_lock(req_seq, env::block_height().saturating_add(CLOSE_VENUES_TTL_BLOCKS));
        let args = near_sdk::borsh::to_vec(&(
            dcl_venues,
            active_plach,
            pulled_fts,
            had_storage,
            more_pending,
            v_idx as u8,
            plach_total,
            from_index,
            page_full,
            req_seq,
        ))
        .unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(moves, "on_close_venues_moved", args, cb_need);
    }

    #[private]
    #[allow(clippy::too_many_arguments)]
    pub fn on_close_venues_moved(
        &mut self,
        #[serializer(borsh)] dcl_venues: Vec<AccountId>,
        #[serializer(borsh)] active_plach: Option<AccountId>,
        #[serializer(borsh)] pulled_fts: Vec<AccountId>,
        #[serializer(borsh)] had_storage: bool,
        #[serializer(borsh)] more_pending: bool,
        #[serializer(borsh)] v_idx: u8,
        #[serializer(borsh)] plach_total: u8,
        #[serializer(borsh)] from_index: u64,
        #[serializer(borsh)] page_full: bool,
        #[serializer(borsh)] req_seq: u64,
    ) {
        let Some(mut cz) = load_close() else {
            return;
        };
        let (active_seq, _) = load_venues_lock();
        if cz.phase != ClosePhase::Assets
            || cz.venues_done
            || req_seq != active_seq
            || v_idx != cz.state_stage
            || from_index != cz.state_cursor
        {
            return;
        }
        cz.last_move_height = env::block_height();
        let n = env::promise_results_count();
        let move_ok = (0..n).all(|i| !matches!(env::promise_result_checked(i, 0), Err(PromiseError::Failed)));
        if let Some(ref v) = active_plach {
            if had_storage && !more_pending && !page_full {
                close_asset_event(&format!("plach_storage:{v}"), move_ok, false);
            }
        }
        save_close(&cz);
        save_venues_lock(req_seq, env::block_height().saturating_add(CLOSE_VENUES_TTL_BLOCKS));

        let me = env::current_account_id();
        let me_args = format!("{{\"account_id\":\"{me}\"}}").into_bytes();
        let mut views: Vec<PromiseIndex> =
            Vec::with_capacity(dcl_venues.len() + usize::from(active_plach.is_some()));
        for v in &dcl_venues {
            views.push(pcall(v, "list_user_assets", &me_args, 0, GAS_VIEW));
        }
        if let Some(ref v) = active_plach {
            let reg_args = format!(
                "{{\"account_id\":\"{me}\",\"from_index\":{from_index},\"limit\":{PLACH_ASSETS_PAGE}}}"
            )
            .into_bytes();
            views.push(pcall(v, "registered_assets_of", &reg_args, 0, GAS_PLACH_VIEW));
        }
        let args = near_sdk::borsh::to_vec(&(
            move_ok,
            pulled_fts,
            more_pending,
            dcl_venues.len() as u8,
            active_plach.is_some(),
            v_idx,
            plach_total,
            from_index,
            page_full,
            req_seq,
        ))
        .unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(views, "on_close_venues_verified", args, GAS_CLOSE_CB);
    }

    #[private]
    #[allow(clippy::too_many_arguments)]
    pub fn on_close_venues_verified(
        &mut self,
        #[serializer(borsh)] move_ok: bool,
        #[serializer(borsh)] pulled_fts: Vec<AccountId>,
        #[serializer(borsh)] more_pending: bool,
        #[serializer(borsh)] dcl_len: u8,
        #[serializer(borsh)] has_plach: bool,
        #[serializer(borsh)] v_idx: u8,
        #[serializer(borsh)] plach_total: u8,
        #[serializer(borsh)] from_index: u64,
        #[serializer(borsh)] page_full: bool,
        #[serializer(borsh)] req_seq: u64,
    ) {
        let Some(mut cz) = load_close() else {
            return;
        };
        let (active_seq, _) = load_venues_lock();
        if cz.phase != ClosePhase::Assets
            || cz.venues_done
            || req_seq != active_seq
            || v_idx != cz.state_stage
            || from_index != cz.state_cursor
        {
            return;
        }
        let dcl_count = dcl_len as u64;
        let expected_n = dcl_count + u64::from(has_plach);
        let n = env::promise_results_count();
        let dcl_empty = n == expected_n
            && (0..dcl_count).all(|i| match env::promise_result_checked(i, 16_384) {
                Ok(b) if b.as_slice() == b"{}" => true,
                Ok(b) => Obj::open(&b, None)
                    .is_some_and(|o| o.fields().iter().all(|(_, v)| de_u128(v).unwrap_or(1) == 0)),
                Err(_) => false,
            });
        let plach_page_empty = if !has_plach {
            true
        } else if n != expected_n {
            false
        } else {
            match env::promise_result_checked(dcl_count, 16_384) {
                Ok(b) if b.as_slice() == b"[]" => true,
                Ok(b) => near_sdk::serde_json::from_slice::<Vec<(String, String)>>(&b)
                    .is_ok_and(|pairs| pairs.iter().all(|(_, a)| a.parse::<u128>().unwrap_or(1) == 0)),
                Err(_) => false,
            }
        };
        for tok in pulled_fts {
            push_unique_asset(&mut cz.assets, CloseAsset::Ft(tok));
        }
        clear_venues_ttl();
        if move_ok && dcl_empty && plach_page_empty && !more_pending {
            if has_plach && page_full {
                cz.state_stage = v_idx;
                cz.state_cursor = from_index.saturating_add(PLACH_ASSETS_PAGE as u64);
                save_close(&cz);
            } else if has_plach && (v_idx as usize) + 1 < (plach_total as usize) {
                cz.state_stage = v_idx + 1;
                cz.state_cursor = 0;
                save_close(&cz);
            } else {
                cz.venues_done = true;
                cz.state_stage = 0;
                cz.state_cursor = 0;
                Self::finish_assets_if_done(&mut cz);
            }
        } else if move_ok && more_pending {
            save_close(&cz);
        } else {
            save_close(&cz);
            close_stopped("assets", "venue_withdraw_failed", "");
        }
    }

    #[private]
    pub fn on_close_intents_balances(&mut self, #[serializer(borsh)] ids: Vec<String>) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        let mut parsed: Vec<(String, u128)> = Vec::with_capacity(ids.len());
        let mut zero_ids: Vec<String> = vec![];
        for (i, id) in ids.iter().enumerate() {
            let Some(bal) = env::promise_result_checked(i as u64, 64)
                .ok()
                .and_then(|b| near_sdk::serde_json::from_slice::<U128>(&b).ok())
                .map(|v| v.0)
            else {
                close_stopped("assets", "asset_read_failed", &format!(",\"asset\":{}", jstr(id)));
                return;
            };
            if bal == 0 {
                zero_ids.push(id.clone());
            } else {
                parsed.push((id.clone(), bal));
            }
        }
        for z in zero_ids {
            cz.assets.retain(|a| !matches!(a, CloseAsset::Intents(id) if id == &z));
            close_asset_event(&format!("intents:{z}"), true, false);
        }
        if parsed.is_empty() {
            Self::finish_assets_if_done(&mut cz);
            return;
        }

        let home_intents = self.home_is_intents();
        // Persist newly discovered pulled FT/MT/wNEAR assets (plus zero_ids removals) into `cz`
        // BEFORE reading `budget` and scheduling move promises so `save_close(&cz)` cannot OOB
        // storage after `budget` is spent (UNR-E-04 / UNR-E-11).
        if !home_intents {
            for (id, _) in &parsed {
                if let Some(tok_s) = id.strip_prefix("nep141:") {
                    if let Ok(tok) = tok_s.parse::<AccountId>() {
                        if tok == self.wrap {
                            cz.wnear_done = false;
                        } else {
                            push_unique_asset(&mut cz.assets, CloseAsset::Ft(tok));
                        }
                    }
                } else if let Some(rest) = id.strip_prefix("nep245:") {
                    if let Some((c_s, inner)) = rest.split_once(':') {
                        if let Ok(c) = c_s.parse::<AccountId>() {
                            push_unique_asset(
                                &mut cz.assets,
                                CloseAsset::Mt { contract: c, token_id: inner.to_string() },
                            );
                        }
                    }
                }
            }
        }
        save_close(&cz);

        let mut moves: Vec<PromiseIndex> = vec![];
        let mut moved_ids: Vec<String> = vec![];
        let mut pulled_toks: Vec<Option<AccountId>> = vec![];
        let mut pulled_mts: Vec<Option<(AccountId, String)>> = vec![];
        let mut budget = liquid_balance().saturating_sub(self.owner_hold());
        let me = env::current_account_id();
        let ver = verifier();
        let total_avail = gas_left_tgas();
        let mut spent_gas = 0u64;
        let mut skipped_gas = false;
        let mut low_native_id: Option<String> = None;

        for (id, bal) in parsed {
            let next_k = (moves.len() + 1) as u64;
            let cb_need = 12 + next_k * (GAS_VIEW + GAS_PER_ACTION) + GAS_PER_ACTION + GAS_CLOSE_CB;
            if home_intents {
                let item_gas = GAS_MT_TRANSFER + GAS_PER_ACTION;
                if spent_gas + item_gas + cb_need + 15 > total_avail {
                    skipped_gas = true;
                    break;
                }
                if budget == 0 {
                    low_native_id = Some(id);
                    break;
                }
                spent_gas += item_gas;
                budget -= 1;
                moves.push(pcall(
                    &ver,
                    "mt_transfer",
                    format!(
                        "{{\"receiver_id\":{},\"token_id\":{},\"amount\":\"{bal}\"}}",
                        jstr(self.owner.as_str()),
                        jstr(&id)
                    )
                    .as_bytes(),
                    1,
                    GAS_MT_TRANSFER,
                ));
                moved_ids.push(id);
                pulled_toks.push(None);
                pulled_mts.push(None);
            } else if let Some(tok_s) = id.strip_prefix("nep141:") {
                let tok: AccountId = tok_s.parse().unwrap_or_else(|_| fail("E_BAD_OP"));
                let need_reg = tok != self.wrap;
                let item_gas = if need_reg {
                    GAS_FT_STORAGE + GAS_INTENTS_TRANSFER + 2 * GAS_PER_ACTION
                } else {
                    GAS_INTENTS_TRANSFER + GAS_PER_ACTION
                };
                if spent_gas + item_gas + cb_need + 15 > total_avail {
                    skipped_gas = true;
                    break;
                }
                let reg_need = if need_reg { MAX_STORAGE_DEPOSIT } else { 0 };
                if budget < reg_need + 1 {
                    low_native_id = Some(id);
                    break;
                }
                spent_gas += item_gas;
                budget -= reg_need + 1;
                let pull_args =
                    format!("{{\"token\":\"{tok}\",\"receiver_id\":\"{me}\",\"amount\":\"{bal}\"}}")
                        .into_bytes();
                let p = if need_reg {
                    let reg = pcall(
                        &tok,
                        "storage_deposit",
                        format!("{{\"account_id\":\"{me}\",\"registration_only\":true}}").as_bytes(),
                        MAX_STORAGE_DEPOSIT,
                        GAS_FT_STORAGE,
                    );
                    env::promise_then(
                        reg,
                        ver.clone(),
                        "ft_withdraw",
                        &pull_args,
                        NearToken::from_yoctonear(1),
                        Gas::from_tgas(GAS_INTENTS_TRANSFER),
                    )
                } else {
                    pcall(&ver, "ft_withdraw", &pull_args, 1, GAS_INTENTS_TRANSFER)
                };
                moves.push(p);
                moved_ids.push(id);
                pulled_toks.push(Some(tok));
                pulled_mts.push(None);
            } else if let Some(rest) = id.strip_prefix("nep245:") {
                let (c_s, inner) = rest.split_once(':').unwrap_or_else(|| fail("E_BAD_OP"));
                let c: AccountId = c_s.parse().unwrap_or_else(|_| fail("E_BAD_OP"));
                let item_gas = GAS_INTENTS_TRANSFER + GAS_PER_ACTION;
                if spent_gas + item_gas + cb_need + 15 > total_avail {
                    skipped_gas = true;
                    break;
                }
                if budget == 0 {
                    low_native_id = Some(id);
                    break;
                }
                spent_gas += item_gas;
                budget -= 1;
                moves.push(pcall(
                    &ver,
                    "mt_withdraw",
                    format!(
                        "{{\"token\":\"{c}\",\"receiver_id\":\"{me}\",\"token_ids\":[{}],\"amounts\":[\"{bal}\"]}}",
                        jstr(inner)
                    )
                    .as_bytes(),
                    1,
                    GAS_INTENTS_TRANSFER,
                ));
                let inner_s = inner.to_string();
                moved_ids.push(id);
                pulled_toks.push(None);
                pulled_mts.push(Some((c, inner_s)));
            }
        }
        if moves.is_empty() {
            if let Some(id) = low_native_id {
                close_stopped("assets", "low_native", &format!(",\"asset\":{}", jstr(&id)));
                return;
            }
            if skipped_gas {
                fail("E_GAS");
            }
            Self::finish_assets_if_done(&mut cz);
            return;
        }
        if let Some(id) = low_native_id {
            close_stopped("assets", "low_native", &format!(",\"asset\":{}", jstr(&id)));
        }
        let cb_need = 12 + (moves.len() as u64) * (GAS_VIEW + GAS_PER_ACTION) + GAS_PER_ACTION + GAS_CLOSE_CB;
        let args = near_sdk::borsh::to_vec(&(moved_ids, pulled_toks, pulled_mts))
            .unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(moves, "on_close_intents_moved", args, cb_need);
    }

    #[private]
    pub fn on_close_intents_moved(
        &mut self,
        #[serializer(borsh)] ids: Vec<String>,
        #[serializer(borsh)] pulled_toks: Vec<Option<AccountId>>,
        #[serializer(borsh)] pulled_mts: Vec<Option<(AccountId, String)>>,
    ) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        cz.last_move_height = env::block_height();
        save_close(&cz);

        let move_ok: Vec<bool> = (0..ids.len()).map(landed).collect();
        let me = env::current_account_id();
        let ver = verifier();
        let views: Vec<PromiseIndex> = ids
            .iter()
            .map(|id| {
                pcall(
                    &ver,
                    "mt_balance_of",
                    format!("{{\"account_id\":\"{me}\",\"token_id\":{}}}", jstr(id)).as_bytes(),
                    0,
                    GAS_VIEW,
                )
            })
            .collect();
        let args = near_sdk::borsh::to_vec(&(ids, move_ok, pulled_toks, pulled_mts))
            .unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(views, "on_close_intents_verified", args, GAS_CLOSE_CB);
    }

    #[private]
    pub fn on_close_intents_verified(
        &mut self,
        #[serializer(borsh)] ids: Vec<String>,
        #[serializer(borsh)] move_ok: Vec<bool>,
        #[serializer(borsh)] pulled_toks: Vec<Option<AccountId>>,
        #[serializer(borsh)] pulled_mts: Vec<Option<(AccountId, String)>>,
    ) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        let mut stopped = false;
        for (i, id) in ids.iter().enumerate() {
            let bal = env::promise_result_checked(i as u64, 64)
                .ok()
                .and_then(|b| near_sdk::serde_json::from_slice::<U128>(&b).ok())
                .map(|v| v.0);
            let ok = move_ok.get(i).copied().unwrap_or(false) && bal == Some(0);
            close_asset_event(&format!("intents:{id}"), ok, false);
            if ok {
                cz.assets.retain(|a| !matches!(a, CloseAsset::Intents(x) if x == id));
                if let Some(Some(tok)) = pulled_toks.get(i) {
                    if *tok == self.wrap {
                        cz.wnear_done = false;
                    } else {
                        push_unique_asset(&mut cz.assets, CloseAsset::Ft(tok.clone()));
                    }
                }
                if let Some(Some((c, inner))) = pulled_mts.get(i) {
                    push_unique_asset(
                        &mut cz.assets,
                        CloseAsset::Mt { contract: c.clone(), token_id: inner.clone() },
                    );
                }
            } else if !stopped {
                stopped = true;
                let reason = if bal.is_some_and(|v| v > 0) {
                    "asset_balance_remaining"
                } else {
                    "asset_failed"
                };
                close_stopped("assets", reason, &format!(",\"asset\":{}", jstr(id)));
            }
        }
        Self::finish_assets_if_done(&mut cz);
    }

    #[private]
    pub fn on_close_wnear_read(&mut self) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        let Some(w) = env::promise_result_checked(0, 64)
            .ok()
            .and_then(|b| near_sdk::serde_json::from_slice::<U128>(&b).ok())
            .map(|v| v.0)
        else {
            close_stopped("assets", "asset_read_failed", &format!(",\"asset\":\"{}\"", self.wrap));
            return;
        };
        // UNR-G-06: fail closed on wrap.near storage_balance_of PromiseError/TooLong or malformed JSON
        let reg = match env::promise_result_checked(1, 512) {
            Ok(ref b) => {
                let t = crate::json::trim(b);
                if t.is_empty() || t == b"null" {
                    false
                } else if Obj::open(t, None).is_some() {
                    true
                } else {
                    close_stopped("assets", "asset_read_failed", &format!(",\"asset\":\"{}\"", self.wrap));
                    return;
                }
            }
            Err(_) => {
                close_stopped("assets", "asset_read_failed", &format!(",\"asset\":\"{}\"", self.wrap));
                return;
            }
        };
        if chain::lock_of(self.wrap.as_str()).is_some() || chain::lock_of(unwrap::K_MEASURE).is_some() {
            close_stopped("assets", "locked", &format!(",\"asset\":\"{}\"", self.wrap));
            return;
        }
        let need = u128::from(w > 0) + u128::from(reg);
        let budget = if cz.shell_done {
            liquid_balance()
        } else {
            liquid_balance().saturating_sub(self.owner_hold())
        };
        if budget < need {
            close_stopped("assets", "low_native", &format!(",\"asset\":\"{}\"", self.wrap));
            return;
        }
        if w == 0 && !reg {
            env::storage_remove(unwrap::K_UNWRAP_PENDING);
            cz.wnear_done = true;
            close_asset_event(self.wrap.as_str(), true, false);
            Self::finish_assets_if_done(&mut cz);
            return;
        }
        let move_gas = match (w > 0, reg) {
            (true, true) => GAS_NEAR_WITHDRAW + GAS_UNREGISTER + 2 * GAS_PER_ACTION,
            (true, false) => GAS_NEAR_WITHDRAW + GAS_PER_ACTION,
            (false, true) => GAS_UNREGISTER + GAS_PER_ACTION,
            (false, false) => unreachable!(),
        };
        // UNR-E-04: reserve 49 TGas for on_close_wnear_moved -> ft_balance_of -> on_close_wnear_verified.
        let cb_need = 12 + GAS_VIEW + GAS_PER_ACTION + GAS_CLOSE_CB + GAS_PER_ACTION + 7;
        if gas_left_tgas() < move_gas + cb_need + 10 {
            fail("E_GAS");
        }
        let p = match (w > 0, reg) {
            (true, true) => Promise::new(self.wrap.clone())
                .function_call(
                    "near_withdraw",
                    format!("{{\"amount\":\"{w}\"}}").into_bytes(),
                    NearToken::from_yoctonear(1),
                    Gas::from_tgas(GAS_NEAR_WITHDRAW),
                )
                .then(Promise::new(self.wrap.clone()).function_call(
                    "storage_unregister",
                    b"{\"force\":false}".to_vec(),
                    NearToken::from_yoctonear(1),
                    Gas::from_tgas(GAS_UNREGISTER),
                )),
            (true, false) => Promise::new(self.wrap.clone()).function_call(
                "near_withdraw",
                format!("{{\"amount\":\"{w}\"}}").into_bytes(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(GAS_NEAR_WITHDRAW),
            ),
            (false, true) => Promise::new(self.wrap.clone()).function_call(
                "storage_unregister",
                b"{\"force\":false}".to_vec(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(GAS_UNREGISTER),
            ),
            (false, false) => unreachable!(),
        };
        let args = near_sdk::borsh::to_vec(&(w > 0, reg)).unwrap_or_else(|_| fail("E_STATE"));
        p.then(Promise::new(env::current_account_id()).function_call_weight(
            "on_close_wnear_moved",
            args,
            NearToken::from_yoctonear(0),
            Gas::from_tgas(cb_need),
            GasWeight(1),
        ))
        .detach();
    }

    #[private]
    pub fn on_close_wnear_moved(
        &mut self,
        #[serializer(borsh)] move_attempted: bool,
        #[serializer(borsh)] unreg_attempted: bool,
    ) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        cz.last_move_height = env::block_height();
        save_close(&cz);

        let (move_ok, unreg_ok) = if unreg_attempted {
            match env::promise_result_checked(0, 16) {
                Ok(b) => (true, b.as_slice() == b"true"),
                Err(_) => (true, false), // Either unregister panicked (no method / balance > 0) or move failed; re-read resolves it.
            }
        } else {
            (landed(0), false)
        };
        let me = env::current_account_id();
        let args = near_sdk::borsh::to_vec(&(move_ok || !move_attempted, unreg_attempted, unreg_ok))
            .unwrap_or_else(|_| fail("E_STATE"));
        Promise::new(self.wrap.clone())
            .function_call(
                "ft_balance_of",
                format!("{{\"account_id\":\"{me}\"}}").into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_VIEW),
            )
            .then(Promise::new(me).function_call_weight(
                "on_close_wnear_verified",
                args,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_CLOSE_CB),
                GasWeight(1),
            ))
            .detach();
    }

    #[private]
    pub fn on_close_wnear_verified(
        &mut self,
        #[serializer(borsh)] move_ok: bool,
        #[serializer(borsh)] unreg_attempted: bool,
        #[serializer(borsh)] unreg_ok: bool,
    ) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        let bal = env::promise_result_checked(0, 64)
            .ok()
            .and_then(|b| near_sdk::serde_json::from_slice::<U128>(&b).ok())
            .map(|v| v.0);
        if move_ok && bal == Some(0) {
            env::storage_remove(unwrap::K_UNWRAP_PENDING);
            cz.wnear_done = true;
            close_asset_event(self.wrap.as_str(), true, unreg_attempted && unreg_ok);
            Self::finish_assets_if_done(&mut cz);
        } else {
            close_asset_event(self.wrap.as_str(), false, false);
            close_stopped(
                "assets",
                if bal.is_some_and(|v| v > 0) { "asset_balance_remaining" } else { "asset_failed" },
                &format!(",\"asset\":\"{}\"", self.wrap),
            );
        }
    }

    #[private]
    pub fn on_close_ft_balances(&mut self, #[serializer(borsh)] tokens: Vec<AccountId>) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        let n = tokens.len();
        let home_intents = self.home_is_intents();
        let ver = verifier();
        let mut budget = liquid_balance().saturating_sub(self.owner_hold());
        let holder = format!("cl:{}", owner_auth::hex(&env::random_seed_array()[..8]));
        let me = env::current_account_id();

        // Phase 1: parse all read results before acquiring any `cl:` lock or creating promises.
        let mut parsed: Vec<(AccountId, u128, bool, bool)> = Vec::with_capacity(n);
        for (i, t) in tokens.iter().enumerate() {
            let Some(bal) = env::promise_result_checked(i as u64, 64)
                .ok()
                .and_then(|b| near_sdk::serde_json::from_slice::<U128>(&b).ok())
                .map(|v| v.0)
            else {
                close_stopped("assets", "asset_read_failed", &format!(",\"asset\":\"{t}\""));
                return;
            };
            let target_reg = matches!(
                env::promise_result_checked((n + i) as u64, 512),
                Ok(b) if !b.is_empty() && b.as_slice() != b"null"
            );
            let self_reg = matches!(
                env::promise_result_checked((2 * n + i) as u64, 512),
                Ok(b) if !b.is_empty() && b.as_slice() != b"null"
            );
            parsed.push((t.clone(), bal, target_reg, self_reg));
        }

        let ft_moved_need = |k: u64, unreg: u64| -> u64 {
            let ft_unreg = 12 + k * (GAS_VIEW + GAS_PER_ACTION) + GAS_PER_ACTION + GAS_CLOSE_CB;
            12 + unreg * (GAS_UNREGISTER + GAS_PER_ACTION)
                + k.saturating_sub(unreg) * (GAS_VIEW + GAS_PER_ACTION)
                + GAS_PER_ACTION
                + ft_unreg
        };

        let mut moved_toks: Vec<AccountId> = vec![];
        let mut moved_regs: Vec<bool> = vec![];
        let mut moved_transfers: Vec<bool> = vec![];
        let mut move_ps: Vec<PromiseIndex> = vec![];
        let mut unreg_count = 0u64;
        let total_avail = gas_left_tgas();
        let mut spent_gas = 0u64;
        let mut skipped_gas = false;
        let mut stopped = false;

        for (t, bal, target_reg, self_reg) in parsed {
            if bal == 0 && !self_reg {
                cz.assets.retain(|a| !matches!(a, CloseAsset::Ft(x) if x == &t));
                close_asset_event(t.as_str(), true, false);
                continue;
            }
            let item_gas = if bal == 0 {
                GAS_VIEW + GAS_PER_ACTION
            } else if !home_intents {
                (if !target_reg { GAS_FT_STORAGE + GAS_PER_ACTION } else { 0 })
                    + GAS_FT_SEND
                    + GAS_PER_ACTION
            } else {
                (if !target_reg { GAS_FT_STORAGE + GAS_PER_ACTION } else { 0 })
                    + GAS_INTENTS_TRANSFER
                    + GAS_PER_ACTION
            };
            let next_k = (moved_toks.len() + 1) as u64;
            let next_unreg = unreg_count + u64::from(self_reg);
            if spent_gas + item_gas + ft_moved_need(next_k, next_unreg) + 15 > total_avail {
                skipped_gas = true;
                continue;
            }
            if bal == 0 {
                if budget >= 1 {
                    budget -= 1;
                    spent_gas += item_gas;
                    unreg_count = next_unreg;
                    moved_toks.push(t.clone());
                    moved_regs.push(true);
                    moved_transfers.push(false);
                    move_ps.push(pcall(
                        &t,
                        "ft_balance_of",
                        format!("{{\"account_id\":\"{me}\"}}").as_bytes(),
                        0,
                        GAS_VIEW,
                    ));
                } else if !stopped {
                    stopped = true;
                    close_stopped("assets", "low_native", &format!(",\"asset\":\"{t}\""));
                }
                continue;
            }

            let unreg_cost = u128::from(self_reg);
            let mut sub_budget = budget.saturating_sub(unreg_cost);
            let mut dummy_keep = 0u128;

            if !home_intents {
                if let Some(p_idx) = withdraw_ft_item(
                    &t,
                    bal,
                    &self.owner,
                    !target_reg,
                    &holder,
                    &mut sub_budget,
                    &mut dummy_keep,
                ) {
                    budget = sub_budget;
                    spent_gas += item_gas;
                    unreg_count = next_unreg;
                    moved_toks.push(t);
                    moved_regs.push(self_reg);
                    moved_transfers.push(true);
                    move_ps.push(p_idx);
                } else if !stopped {
                    stopped = true;
                    let reason = if chain::lock_of(t.as_str()).is_some() { "locked" } else { "low_native" };
                    close_stopped("assets", reason, &format!(",\"asset\":\"{t}\""));
                }
            } else {
                let cost = if !target_reg { MAX_STORAGE_DEPOSIT + 1 } else { 1 };
                if chain::lock_of(t.as_str()).is_some() {
                    if !stopped {
                        stopped = true;
                        close_stopped("assets", "locked", &format!(",\"asset\":\"{t}\""));
                    }
                } else if lock_and_spend(t.as_str(), &holder, cost, &mut sub_budget) {
                    let _ = lock_keep(t.as_str());
                    budget = sub_budget;
                    spent_gas += item_gas;
                    unreg_count = next_unreg;
                    let call = format!(
                        "{{\"receiver_id\":\"{ver}\",\"amount\":\"{bal}\",\"msg\":{}}}",
                        jstr(self.owner.as_str())
                    );
                    let p = if !target_reg {
                        let reg = pcall(
                            &t,
                            "storage_deposit",
                            format!("{{\"account_id\":\"{ver}\",\"registration_only\":true}}").as_bytes(),
                            MAX_STORAGE_DEPOSIT,
                            GAS_FT_STORAGE,
                        );
                        env::promise_then(
                            reg,
                            t.clone(),
                            "ft_transfer_call",
                            call.as_bytes(),
                            NearToken::from_yoctonear(1),
                            Gas::from_tgas(GAS_INTENTS_TRANSFER),
                        )
                    } else {
                        pcall(&t, "ft_transfer_call", call.as_bytes(), 1, GAS_INTENTS_TRANSFER)
                    };
                    moved_toks.push(t);
                    moved_regs.push(self_reg);
                    moved_transfers.push(true);
                    move_ps.push(p);
                } else if !stopped {
                    stopped = true;
                    close_stopped("assets", "low_native", &format!(",\"asset\":\"{t}\""));
                }
            }
        }

        if move_ps.is_empty() {
            if skipped_gas && !stopped {
                fail("E_GAS");
            }
            Self::finish_assets_if_done(&mut cz);
            return;
        }
        save_close(&cz);
        let cb_need = ft_moved_need(moved_toks.len() as u64, unreg_count);
        let args = near_sdk::borsh::to_vec(&(moved_toks, moved_regs, moved_transfers, holder))
            .unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(move_ps, "on_close_ft_moved", args, cb_need);
    }

    #[private]
    pub fn on_close_ft_moved(
        &mut self,
        #[serializer(borsh)] tokens: Vec<AccountId>,
        #[serializer(borsh)] self_regs: Vec<bool>,
        #[serializer(borsh)] was_transfers: Vec<bool>,
        #[serializer(borsh)] holder: String,
    ) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        cz.last_move_height = env::block_height();
        save_close(&cz);

        let mut move_ok = Vec::with_capacity(tokens.len());
        let mut unreg_attempted = Vec::with_capacity(tokens.len());
        let mut ps: Vec<PromiseIndex> = Vec::with_capacity(tokens.len());
        let me = env::current_account_id();

        for (i, t) in tokens.iter().enumerate() {
            chain::unlock(t.as_str(), &holder);
            let is_transfer = was_transfers.get(i).copied().unwrap_or(true);
            // For `ft_transfer_call` (home_is_intents), 0 used counts as failure; for zero-balance
            // probes (`!is_transfer`), a non-zero balance means tokens arrived concurrently so we
            // skip unregister and let the next retry sweep the new balance.
            let raw_ok = match env::promise_result_checked(i as u64, 64) {
                Err(PromiseError::Failed) => false,
                Err(_) => is_transfer,
                Ok(b) if is_transfer && self.home_is_intents() => {
                    !near_sdk::serde_json::from_slice::<U128>(&b).is_ok_and(|u| u.0 == 0)
                }
                Ok(b) if !is_transfer => {
                    near_sdk::serde_json::from_slice::<U128>(&b).is_ok_and(|u| u.0 == 0)
                }
                Ok(_) => true,
            };
            move_ok.push(raw_ok);
            let want_unreg = raw_ok && self_regs.get(i).copied().unwrap_or(false);
            unreg_attempted.push(want_unreg);
            if want_unreg {
                ps.push(pcall(t, "storage_unregister", b"{\"force\":false}", 1, GAS_UNREGISTER));
            } else {
                ps.push(pcall(
                    t,
                    "ft_balance_of",
                    format!("{{\"account_id\":\"{me}\"}}").as_bytes(),
                    0,
                    GAS_VIEW,
                ));
            }
        }
        let cb_need = 12 + (tokens.len() as u64) * (GAS_VIEW + GAS_PER_ACTION) + GAS_PER_ACTION + GAS_CLOSE_CB;
        let args = near_sdk::borsh::to_vec(&(tokens, unreg_attempted, move_ok))
            .unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(ps, "on_close_ft_unreg", args, cb_need);
    }

    #[private]
    pub fn on_close_ft_unreg(
        &mut self,
        #[serializer(borsh)] tokens: Vec<AccountId>,
        #[serializer(borsh)] unreg_attempted: Vec<bool>,
        #[serializer(borsh)] move_ok: Vec<bool>,
    ) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        cz.last_move_height = env::block_height();
        save_close(&cz);

        let me = env::current_account_id();
        let me_args = format!("{{\"account_id\":\"{me}\"}}").into_bytes();
        let mut unreg_ok = Vec::with_capacity(tokens.len());
        let mut ps: Vec<PromiseIndex> = Vec::with_capacity(tokens.len());
        for (i, t) in tokens.iter().enumerate() {
            let u = if unreg_attempted.get(i).copied().unwrap_or(false) {
                matches!(env::promise_result_checked(i as u64, 16), Ok(b) if b.as_slice() == b"true")
            } else {
                false
            };
            unreg_ok.push(u);
            ps.push(pcall(t, "ft_balance_of", &me_args, 0, GAS_VIEW));
        }
        let args = near_sdk::borsh::to_vec(&(tokens, unreg_ok, move_ok))
            .unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(ps, "on_close_ft_verified", args, GAS_CLOSE_CB);
    }

    #[private]
    pub fn on_close_ft_verified(
        &mut self,
        #[serializer(borsh)] tokens: Vec<AccountId>,
        #[serializer(borsh)] unreg_ok: Vec<bool>,
        #[serializer(borsh)] move_ok: Vec<bool>,
    ) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        let mut stopped = false;
        for (i, t) in tokens.iter().enumerate() {
            let bal = env::promise_result_checked(i as u64, 64)
                .ok()
                .and_then(|b| near_sdk::serde_json::from_slice::<U128>(&b).ok())
                .map(|v| v.0);
            let m_ok = move_ok.get(i).copied().unwrap_or(false);
            let u_ok = unreg_ok.get(i).copied().unwrap_or(false);
            let ok = m_ok && bal == Some(0);
            close_asset_event(t.as_str(), ok, u_ok);
            if ok {
                cz.assets.retain(|a| !matches!(a, CloseAsset::Ft(x) if x == t));
            } else if !stopped {
                stopped = true;
                let reason = if !m_ok {
                    "asset_failed"
                } else if bal.is_some_and(|v| v > 0) {
                    "asset_balance_remaining"
                } else {
                    "asset_read_failed"
                };
                close_stopped("assets", reason, &format!(",\"asset\":\"{t}\""));
            }
        }
        Self::finish_assets_if_done(&mut cz);
    }

    #[private]
    pub fn on_close_mt_balances(&mut self, #[serializer(borsh)] items: Vec<(AccountId, String)>) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        let mut parsed: Vec<(AccountId, String, u128)> = Vec::with_capacity(items.len());
        let mut zero: Vec<(AccountId, String)> = vec![];
        for (i, (c, tid)) in items.iter().enumerate() {
            let Some(bal) = env::promise_result_checked(i as u64, 64)
                .ok()
                .and_then(|b| near_sdk::serde_json::from_slice::<U128>(&b).ok())
                .map(|v| v.0)
            else {
                close_stopped("assets", "asset_read_failed", &format!(",\"asset\":\"{c}\""));
                return;
            };
            if bal == 0 {
                zero.push((c.clone(), tid.clone()));
            } else {
                parsed.push((c.clone(), tid.clone(), bal));
            }
        }
        for (c, tid) in zero {
            cz.assets.retain(|a| !matches!(a, CloseAsset::Mt { contract, token_id } if contract == &c && token_id == &tid));
            close_asset_event(&format!("mt:{c}:{tid}"), true, false);
        }
        if parsed.is_empty() {
            Self::finish_assets_if_done(&mut cz);
            return;
        }

        let mut moved: Vec<(AccountId, String)> = vec![];
        let mut ps: Vec<PromiseIndex> = vec![];
        let mut budget = liquid_balance().saturating_sub(self.owner_hold());
        let home_intents = self.home_is_intents();
        let ver = verifier();
        let total_avail = gas_left_tgas();
        let mut spent_gas = 0u64;
        let mut skipped_gas = false;
        let mut low_native_c: Option<AccountId> = None;

        for (c, tid, bal) in parsed {
            let call_gas = if home_intents { GAS_INTENTS_TRANSFER } else { GAS_MT_TRANSFER };
            let item_gas = call_gas + GAS_PER_ACTION;
            let next_k = (ps.len() + 1) as u64;
            let cb_need = 12 + next_k * (GAS_VIEW + GAS_PER_ACTION) + GAS_PER_ACTION + GAS_CLOSE_CB;
            if spent_gas + item_gas + cb_need + 15 > total_avail {
                skipped_gas = true;
                break;
            }
            if budget == 0 {
                low_native_c = Some(c);
                break;
            }
            spent_gas += item_gas;
            budget -= 1;
            let (method, args) = if home_intents {
                (
                    "mt_transfer_call",
                    format!(
                        "{{\"receiver_id\":{},\"token_id\":{},\"amount\":\"{bal}\",\"approval\":null,\"memo\":null,\"msg\":{}}}",
                        jstr(ver.as_str()),
                        jstr(&tid),
                        jstr(self.owner.as_str())
                    ),
                )
            } else {
                (
                    "mt_transfer",
                    format!(
                        "{{\"receiver_id\":{},\"token_id\":{},\"amount\":\"{bal}\"}}",
                        jstr(self.owner.as_str()),
                        jstr(&tid)
                    ),
                )
            };
            ps.push(pcall(&c, method, args.as_bytes(), 1, call_gas));
            moved.push((c, tid));
        }
        save_close(&cz);
        if ps.is_empty() {
            if let Some(c) = low_native_c {
                close_stopped("assets", "low_native", &format!(",\"asset\":\"{c}\""));
                return;
            }
            if skipped_gas {
                fail("E_GAS");
            }
            Self::finish_assets_if_done(&mut cz);
            return;
        }
        if let Some(c) = low_native_c {
            close_stopped("assets", "low_native", &format!(",\"asset\":\"{c}\""));
        }
        let cb_need = 12 + (ps.len() as u64) * (GAS_VIEW + GAS_PER_ACTION) + GAS_PER_ACTION + GAS_CLOSE_CB;
        let args = near_sdk::borsh::to_vec(&moved).unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(ps, "on_close_mt_moved", args, cb_need);
    }

    #[private]
    pub fn on_close_mt_moved(&mut self, #[serializer(borsh)] items: Vec<(AccountId, String)>) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        cz.last_move_height = env::block_height();
        save_close(&cz);

        let move_ok: Vec<bool> = (0..items.len()).map(landed).collect();
        let me = env::current_account_id();
        let views: Vec<PromiseIndex> = items
            .iter()
            .map(|(c, tid)| {
                pcall(
                    c,
                    "mt_balance_of",
                    format!("{{\"account_id\":\"{me}\",\"token_id\":{}}}", jstr(tid)).as_bytes(),
                    0,
                    GAS_VIEW,
                )
            })
            .collect();
        let args = near_sdk::borsh::to_vec(&(items, move_ok)).unwrap_or_else(|_| fail("E_STATE"));
        join_and_then(views, "on_close_mt_verified", args, GAS_CLOSE_CB);
    }

    #[private]
    pub fn on_close_mt_verified(
        &mut self,
        #[serializer(borsh)] items: Vec<(AccountId, String)>,
        #[serializer(borsh)] move_ok: Vec<bool>,
    ) {
        let mut cz = load_close().unwrap_or_else(|| fail("E_STATE"));
        let mut stopped = false;
        for (i, (c, tid)) in items.iter().enumerate() {
            let bal = env::promise_result_checked(i as u64, 64)
                .ok()
                .and_then(|b| near_sdk::serde_json::from_slice::<U128>(&b).ok())
                .map(|v| v.0);
            let ok = move_ok.get(i).copied().unwrap_or(false) && bal == Some(0);
            close_asset_event(&format!("mt:{c}:{tid}"), ok, false);
            if ok {
                cz.assets.retain(|a| !matches!(a, CloseAsset::Mt { contract, token_id } if contract == c && token_id == tid));
            } else if !stopped {
                stopped = true;
                close_stopped(
                    "assets",
                    if bal.is_some_and(|v| v > 0) { "asset_balance_remaining" } else { "asset_failed" },
                    &format!(",\"asset\":\"{c}\""),
                );
            }
        }
        Self::finish_assets_if_done(&mut cz);
    }

    #[private]
    pub fn on_close_factory(
        &mut self,
        #[serializer(borsh)] raw_px: Option<Vec<u8>>,
        #[serializer(borsh)] attach: U128,
    ) {
        let _ = raw_px; // NV-05: retained in Borsh signature; K_PX stayed intact across the call
        let ok = near_sdk::is_promise_success();
        if ok {
            // NV-05: remove K_PX only on success (before early return if K_CLOSE was cleared),
            // so the failure path performs zero storage-growing writes.
            env::storage_remove(platform::records::K_PX);
        }
        let Some(mut cz) = load_close() else {
            return;
        };
        cz.last_move_height = env::block_height();
        if ok {
            cz.state_stage = 0;
            cz.phase = ClosePhase::Leave;
            save_close(&cz);
            close_event("close_factory_done", &format!("{{\"returned\":\"{}\"}}", attach.0));
        } else {
            cz.state_stage = 3;
            save_close(&cz);
            close_stopped("factory", "factory_failed", "");
        }
    }

    #[private]
    pub fn on_close_probe(
        &mut self,
        #[serializer(borsh)] beneficiary: AccountId,
        #[serializer(borsh)] sent: U128,
    ) {
        if !near_sdk::is_promise_success() {
            close_stopped("leave", "beneficiary_missing", &format!(",\"beneficiary\":\"{beneficiary}\""));
            return;
        }
        // Check close record was not aborted while the probe transfer was in flight (Q5).
        if !is_closing() {
            return;
        }
        let total = sent.0.saturating_add(env::account_balance().as_yoctonear());
        close_event(
            "account_closing",
            &format!("{{\"beneficiary\":\"{beneficiary}\",\"amount\":\"{total}\"}}"),
        );
        // F5/F10: DeleteAccount must be the account's own sole action in its own batch.
        Promise::new(env::current_account_id()).delete_account(beneficiary).detach();
    }

    #[private]
    pub fn on_close_shell_wrap(&mut self) {
        let Some(mut cz) = load_close() else {
            return;
        };
        // UNR-G-06: strict parse on self.wrap storage_balance_of in shell sweep
        let registered = match env::promise_result_checked(0, 512) {
            Ok(ref b) => {
                let t = crate::json::trim(b);
                if t.is_empty() || t == b"null" {
                    false
                } else if Obj::open(t, None).is_some() {
                    true
                } else {
                    close_stopped("leave", "asset_read_failed", &format!(",\"asset\":\"{}\"", self.wrap));
                    return;
                }
            }
            Err(_) => {
                close_stopped("leave", "asset_read_failed", &format!(",\"asset\":\"{}\"", self.wrap));
                return;
            }
        };
        let liq = liquid_balance();
        let ver = verifier();
        let call = |amt: u128| {
            format!(
                "{{\"receiver_id\":\"{ver}\",\"amount\":\"{amt}\",\"msg\":{}}}",
                jstr(self.owner.as_str())
            )
            .into_bytes()
        };
        let headroom = shell_headroom(Some(&cz));
        if registered {
            let amt = liq.saturating_sub(headroom + 1);
            if amt == 0 {
                close_event(
                    "close_shell",
                    &format!("{{\"home\":\"{}\",\"amount\":\"0\",\"undeletable\":{}}}", self.owner, cz.undeletable),
                );
                return;
            }
            // N-2: stamp last_move_height when shell sweep sends.
            cz.last_move_height = env::block_height();
            save_close(&cz);
            Promise::new(self.wrap.clone())
                .function_call(
                    "near_deposit",
                    b"{}".to_vec(),
                    NearToken::from_yoctonear(amt),
                    Gas::from_tgas(GAS_NEAR_DEPOSIT),
                )
                .function_call(
                    "ft_transfer_call",
                    call(amt),
                    NearToken::from_yoctonear(1),
                    Gas::from_tgas(GAS_INTENTS_TRANSFER),
                )
                .detach();
            close_event(
                "close_shell",
                &format!("{{\"home\":\"{}\",\"amount\":\"{amt}\",\"undeletable\":{}}}", self.owner, cz.undeletable),
            );
            return;
        }
        let avail = liq.saturating_sub(headroom);
        if avail <= 1 {
            close_event(
                "close_shell",
                &format!("{{\"home\":\"{}\",\"amount\":\"0\",\"undeletable\":{}}}", self.owner, cz.undeletable),
            );
            return;
        }
        // N-2: stamp last_move_height when shell sweep schedules storage_deposit -> on_close_shell_deposit.
        cz.last_move_height = env::block_height();
        save_close(&cz);
        let me = env::current_account_id();
        Promise::new(self.wrap.clone())
            .function_call(
                "storage_deposit",
                format!("{{\"account_id\":\"{me}\",\"registration_only\":true}}").into_bytes(),
                NearToken::from_yoctonear(avail.min(MAX_STORAGE_DEPOSIT)),
                Gas::from_tgas(GAS_STORAGE_DEPOSIT),
            )
            .then(Promise::new(me).function_call_weight(
                "on_close_shell_deposit",
                vec![],
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_CLOSE_CB + GAS_NEAR_DEPOSIT + GAS_INTENTS_TRANSFER + 2 * GAS_PER_ACTION),
                GasWeight(1),
            ))
            .detach();
    }

    #[private]
    pub fn on_close_shell_deposit(&mut self) {
        let Some(mut cz) = load_close() else {
            return;
        };
        let reg_ok = near_sdk::is_promise_success();
        let cz_undel = cz.undeletable;
        if !reg_ok {
            close_event(
                "close_shell",
                &format!("{{\"home\":\"{}\",\"amount\":\"0\",\"undeletable\":{cz_undel}}}", self.owner),
            );
            return;
        }
        let headroom = shell_headroom(Some(&cz));
        let amt = liquid_balance().saturating_sub(headroom + 1);
        if amt == 0 {
            close_event(
                "close_shell",
                &format!("{{\"home\":\"{}\",\"amount\":\"0\",\"undeletable\":{cz_undel}}}", self.owner),
            );
            return;
        }
        // N-2: stamp last_move_height when shell sweep sends.
        cz.last_move_height = env::block_height();
        save_close(&cz);
        let ver = verifier();
        Promise::new(self.wrap.clone())
            .function_call(
                "near_deposit",
                b"{}".to_vec(),
                NearToken::from_yoctonear(amt),
                Gas::from_tgas(GAS_NEAR_DEPOSIT),
            )
            .function_call(
                "ft_transfer_call",
                format!(
                    "{{\"receiver_id\":\"{ver}\",\"amount\":\"{amt}\",\"msg\":{}}}",
                    jstr(self.owner.as_str())
                )
                .into_bytes(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(GAS_INTENTS_TRANSFER),
            )
            .detach();
        close_event(
            "close_shell",
            &format!("{{\"home\":\"{}\",\"amount\":\"{amt}\",\"undeletable\":{cz_undel}}}", self.owner),
        );
    }
}
