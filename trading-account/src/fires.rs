//! v1.7 (WP1, docs/contracts/ta-final-plan.md §4 WP1, §5.12, §5.14, §5.15, §5.16 item 1): order fires.
//!
//! - **The co-signature** (§5.15 "What the co-signature binds", X-31). A relayer fire, while the platform's
//!   co-signing switch is on (`cosign.relayer.on`, off by default, C70-26), carries `cosig: {h, fields, sigs}`:
//!   k ed25519 signatures from distinct keys of the account's effective `cosign` set over the borsh of
//!   `CoSigMsg{tag, account, role, order_id, revision, h, fields}`, at most `max_age` blocks old, whose
//!   `revision` is the order's stored one (C70-26; a continuation's is 0), `nonce` is the fire's own (a
//!   per-order counter, a continuation's own slot), and whose minimum,
//!   path and Chain bounds equal the op's. `step` / `width_bps` must be one of the order's own signed
//!   ladder steps (`trigger_meta` `l`, §5.16 item 1) or the floor. A device fire never needs one; a
//!   co-signature it carries is verified the same way.
//! - **The per-order fire record** (`rf` + id): that nonce, the day's non-filling relayer fires (the
//!   `order_fires_per_day` lever), the unproven reopens (the `max_unproven_reopens` lever) and the
//!   side deposits per target (MS6, `side_deposits_per_target`). A continuation's record holds its
//!   nonce and the day's no-op relayer pulls (`cont_noop_per_day`, m14).
//! - **The account's relayer fire count** (`fb`): an alarm only (`relayer_fire_rate_high` at 500 a
//!   day), it refuses nothing.
//! - **The order revision** (`rv` + id, C70-28): +1 at every change of an order's terms; a stored
//!   order's fire names the revision it was decided on, else `E_ORDER_CHANGED`.
use crate::chain::{ChainLeg, Env};
use crate::msg::{self, DexKind};
use crate::platform::dispatch::CosignPolicy;
use crate::platform::model::ROLE_RELAYER;
use crate::venues::{self, CurveTrade};
use crate::{fail, Op, TradingAccount, TradingAccountExt};
use near_sdk::borsh::BorshSerialize;
use near_sdk::json_types::{Base64VecU8, U128, U64};
use near_sdk::serde::{Deserialize, Serialize};
use near_sdk::{env, near, AccountId};

/// The order id of the gateway's nonce kill (§5.15 interim 2, CS18): `execute_order` refuses it
/// first (`E_NONCE_ADVANCE`), so a relayer transaction at a high nonce burns the lane's earlier
/// signatures and moves nothing. On 1.6.0 the same id is an unknown continuation (`E_NO_ORDER`).
pub const NONCE_ADVANCE_ID: u64 = u64::MAX;
/// The signed message's domain tag (versions the format).
pub const COSIG_TAG: &str = "nttrade-fireterms-v2";
/// Slice D (§6.4): domain tag for route co-signatures (separate struct, leaving `COSIG_TAG` unchanged).
pub const COSIG_ROUTE_TAG: &str = "nttrade-fireterms-route-v1";
/// `relayer_fire_rate_high` past this many relayer fires on the account in a UTC day (§5.12).
pub const FIRE_RATE_ALARM: u32 = 500;
/// At most this many side-deposit targets per order; a fire past it sends no more (fail closed).
pub const MAX_SIDE_TARGETS: usize = 8;
/// The measured-term cap of a non-protective order without `lm`, and the V1 ladder (§5.16 item 1).
pub const DEFAULT_WIDTH_BPS: u32 = 400;
/// L-1: Measured Protocol-88 front-receipt gas per ML-DSA-65 co-signature (~1.20 TGas/sig: base64
/// decode of 5.2 KB pk+sig + sha3_256 + `env::ml_dsa_verify`), kept at 2.5x margin (3 TGas/sig).
/// Added to `GAS_OVERHEAD` on `execute_order` / `fire_continuation` so even k=16 PQ co-signers
/// (29.36 TGas at 2.0 MB > 26 TGas `GAS_OVERHEAD`) never starve the front receipt; Ed25519 = 0.
pub const GAS_PER_PQ_COSIG: u64 = 3 * crate::TGAS;

/// Extra front-receipt gas required by any ML-DSA-65 co-signatures carried on a fire.
pub fn pq_cosig_gas(c: Option<&CoSig>) -> u64 {
    let n = c.map_or(0, |c| c.sigs.iter().filter(|s| s.pk.is_some()).count() as u64);
    n.saturating_mul(GAS_PER_PQ_COSIG)
}
const K_RF: &[u8] = b"rf";
pub(crate) const K_FB: &[u8] = b"fb";
const K_RV: &[u8] = b"rv";
const RF_V1: u8 = 1;
/// Card queue-contract WP5b (end state 3): the layout with `fired`. A V1 record still reads, `fired` 0.
const RF_V2: u8 = 2;

pub const E_COSIG: &str = "E_COSIG";
pub const E_COSIG_STALE: &str = "E_COSIG_STALE";
pub const E_COSIG_MISMATCH: &str = "E_COSIG_MISMATCH";
pub const E_COSIG_MISSING: &str = "E_COSIG_MISSING";
pub const E_NONCE_ADVANCE: &str = "E_NONCE_ADVANCE";
pub const E_RELAYER_BUDGET: &str = "E_RELAYER_BUDGET";
pub const E_ORDER_UNPROVEN: &str = "E_ORDER_UNPROVEN";
pub const E_CONT_BUDGET: &str = "E_CONT_BUDGET";
/// C70-85: a relayer fire with a non-wNEAR output, or an execute holding a Chain, without the StorageDeposit
/// of its output (and a Chain's Q) (lib.rs `run`).
pub const E_OUTPUT_STORAGE: &str = "E_OUTPUT_STORAGE";

fn event(name: &str, data: &str) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{data}}}"
    ));
}

// ---------------------------------------------------------------- the fire record

/// `rf` + id: an order's (or a continuation's) fire record (plan §5.7 "New side records").
#[derive(
    near_sdk::borsh::BorshSerialize,
    near_sdk::borsh::BorshDeserialize,
    Serialize,
    Clone,
    Debug,
    Default,
    PartialEq,
    Eq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct Rf {
    /// The co-signature nonce the next fire must carry; +1 at every fire that passes its first
    /// receipt (relayer or device, co-signed or not).
    pub nonce: u64,
    /// The UTC day `fires` counts in.
    pub day: u64,
    /// An order: its relayer fires that day that ended without a fill or a reduce (given back by
    /// one). A continuation: its no-op relayer pulls that day (`route_pull_failed`,
    /// `route_refund_refused`).
    pub fires: u32,
    /// Relayer reopens after a trade call that sent native NEAR outside wrap.near; reset by a fill, a
    /// reduce, a device fire or `UpdateOrder`.
    pub unproven: u32,
    /// Side deposits sent per target (a registration, a venue's planned storage pre-call, a Kelytra
    /// setup), for the order's life.
    pub side: Vec<(AccountId, u8)>,
    /// WP5b (3): an order's last fire's block height (`on_order_fire`, the block its order went pending in), read
    /// by `fires::order_stranded`. 0 = unknown: a V1 record, a continuation's (its route has `pending_height`).
    pub fired: u64,
}

/// The V1 layout (1.7.0 builds before WP5b (3)): `Rf` without `fired`.
#[derive(near_sdk::borsh::BorshDeserialize)]
#[borsh(crate = "near_sdk::borsh")]
struct RfV1 {
    nonce: u64,
    day: u64,
    fires: u32,
    unproven: u32,
    side: Vec<(AccountId, u8)>,
}

fn rf_key(id: u64) -> Vec<u8> {
    [K_RF, &id.to_le_bytes()].concat()
}

// ---------------------------------------------------------------- the order revision

fn rv_key(id: u64) -> Vec<u8> {
    [K_RV, &id.to_le_bytes()].concat()
}

/// `rv` + id (C70-28, C70-67): the order's revision, +1 at every change of its terms under its id
/// (`UpdateOrder`, an O-03 reduce, an A-04 rebase in place). Absent = 0: a new order, and an order
/// placed under 1.6.0. Each fire names the revision it was decided on (`execute_order`'s `revision`).
pub fn revision(id: u64) -> u64 {
    env::storage_read(&rv_key(id)).map_or(0, |b| crate::u64_from(&b))
}

pub fn revise(id: u64) {
    env::storage_write(&rv_key(id), &revision(id).saturating_add(1).to_le_bytes());
}

pub fn remove_revision(id: u64) {
    env::storage_remove(&rv_key(id));
}

impl Rf {
    /// A stored record, V2 or V1 (`fired` 0); None if it doesn't decode.
    fn decode(b: &[u8]) -> Option<Rf> {
        match b.split_first() {
            Some((&RF_V2, rest)) => near_sdk::borsh::from_slice(rest).ok(),
            Some((&RF_V1, rest)) => near_sdk::borsh::from_slice::<RfV1>(rest).ok().map(|o| Rf {
                nonce: o.nonce,
                day: o.day,
                fires: o.fires,
                unproven: o.unproven,
                side: o.side,
                fired: 0,
            }),
            _ => None,
        }
    }

    /// The record (absent = all zero). One this code can't read fails closed (`E_STATE`).
    pub fn load(id: u64) -> Rf {
        match env::storage_read(&rf_key(id)) {
            None => Rf::default(),
            Some(b) => Rf::decode(&b).unwrap_or_else(|| fail("E_STATE")),
        }
    }

    /// The record as a view reads it (never a panic).
    pub fn view(id: u64) -> Option<Rf> {
        Rf::decode(&env::storage_read(&rf_key(id))?)
    }

    pub fn save(&self, id: u64) {
        let mut v = vec![RF_V2];
        v.extend(near_sdk::borsh::to_vec(self).unwrap_or_else(|_| fail("E_STATE")));
        env::storage_write(&rf_key(id), &v);
    }

    pub fn remove(id: u64) {
        env::storage_remove(&rf_key(id));
    }

    /// `fires` in the day of `now` (a new day starts at 0).
    pub fn fires_on(&mut self, now: u64) -> &mut u32 {
        let today = crate::policy::utc_day_start(now);
        if self.day != today {
            self.day = today;
            self.fires = 0;
        }
        &mut self.fires
    }

    /// MS6: the order may still send a side deposit to `target` (fewer than `limit` sent there, and a
    /// new target fits the record).
    pub fn side_left(&self, target: &AccountId, limit: u128) -> bool {
        match self.side.iter().find(|(t, _)| t == target) {
            Some((_, n)) => u128::from(*n) < limit,
            None => self.side.len() < MAX_SIDE_TARGETS && limit > 0,
        }
    }

    /// MS6: one more side deposit to `target`, if the order has sent fewer than `limit` there.
    pub fn take_side(&mut self, target: &AccountId, limit: u128) -> bool {
        if !self.side_left(target, limit) {
            return false;
        }
        match self.side.iter_mut().find(|(t, _)| t == target) {
            Some((_, n)) => *n += 1,
            None => self.side.push((target.clone(), 1)),
        }
        true
    }
}

/// MS6 (review m4): every deposit in `targets` (a target listed twice = two deposits there) fits the
/// record together; takes them all into `rf` when they do. On false `rf` is partly taken: pass a copy.
pub fn takes_all(rf: &mut Rf, targets: &[AccountId], limit: u128) -> bool {
    targets.iter().all(|x| rf.take_side(x, limit))
}

/// `side_deposit_skipped{order_id, target}` (MS-T9): a relayer fire's side deposit past its target's
/// limit is dropped, the fire goes on without it.
pub fn side_skipped(order_id: u64, target: &AccountId) {
    event("side_deposit_skipped", &format!("{{\"order_id\":\"{order_id}\",\"target\":\"{target}\"}}"));
}

/// The levers (§5.14 design 10; both off by default: `u32::MAX`) and the counters of an order fire,
/// before the order goes pending. A relayer fire: refused past `order_fires_per_day` non-filling fires
/// today (`E_RELAYER_BUDGET`; `relayer_fire_budget_exhausted` on the fire that reaches it) or past
/// `max_unproven_reopens` (`E_ORDER_UNPROVEN`, until a device action); counted. A device fire resets
/// the unproven count. Every fire takes the next nonce. Returns the nonce this fire carries.
pub fn on_order_fire(
    id: u64,
    rf: &mut Rf,
    relayer: bool,
    fires_per_day: u128,
    unproven: u128,
    now: u64,
) -> u64 {
    let nonce = rf.nonce;
    rf.nonce = rf.nonce.saturating_add(1);
    // WP5b (3): the block this fire's order goes pending in (`fires::order_stranded`)
    rf.fired = env::block_height();
    if relayer {
        if u128::from(rf.unproven) >= unproven {
            fail(E_ORDER_UNPROVEN);
        }
        let f = rf.fires_on(now);
        if u128::from(*f) >= fires_per_day {
            fail(E_RELAYER_BUDGET);
        }
        *f += 1;
        if u128::from(*f) == fires_per_day {
            event(
                "relayer_fire_budget_exhausted",
                &format!("{{\"order_id\":\"{id}\",\"limit\":{fires_per_day}}}"),
            );
        }
        fire_rate(now);
    } else {
        rf.unproven = 0;
    }
    nonce
}

/// Card queue-contract WP5b (end state 3): pending order `id`'s fire is stranded, pending `chain::STRAND_BLOCKS` after
/// it (`Rf::fired`): its settle (on_swap_settled, on_chain_settled, a fee hop's) never ran and never will, so it no
/// longer holds the upgrade doors (`upgrade::in_flight`). The order stays cancel-only: a refire is still refused
/// (E_ORDER_PENDING), as its swap may have filled with nothing on chain to tell (its day spend stays counted, and no
/// seen id guards an order fire), so a refire could trade it twice. A fire of unknown height (`fired` 0, a V1 record,
/// or a record this code can't read) holds the doors until it settles or the order is cancelled, as before.
pub fn order_stranded(id: u64) -> bool {
    let fired = Rf::view(id).map_or(0, |r| r.fired);
    fired != 0 && env::block_height() >= fired.saturating_add(crate::chain::STRAND_BLOCKS)
}

/// `fb`: the account's relayer fires in the UTC day of `now`; `relayer_fire_rate_high{count}` once
/// when it reaches FIRE_RATE_ALARM. An alarm only: it refuses nothing (§5.12).
pub fn fire_rate(now: u64) {
    let today = crate::policy::utc_day_start(now);
    let (day, n) = match env::storage_read(K_FB) {
        Some(b) if b.len() == 12 => {
            (crate::u64_from(&b[..8]), u32::from_le_bytes([b[8], b[9], b[10], b[11]]))
        }
        _ => (0, 0),
    };
    let n = if day == today { n.saturating_add(1) } else { 1 };
    let mut v = today.to_le_bytes().to_vec();
    v.extend(n.to_le_bytes());
    env::storage_write(K_FB, &v);
    if n == FIRE_RATE_ALARM {
        event("relayer_fire_rate_high", &format!("{{\"count\":{n}}}"));
    }
}

/// The account's relayer fires today (the view of `fb`).
pub fn fires_today(now: u64) -> u32 {
    match env::storage_read(K_FB) {
        Some(b) if b.len() == 12 && crate::u64_from(&b[..8]) == crate::policy::utc_day_start(now) => {
            u32::from_le_bytes([b[8], b[9], b[10], b[11]])
        }
        _ => 0,
    }
}

/// A settled order fire (`finish_settle`): a reopen after a relayer trade call that sent native NEAR
/// outside wrap.near counts toward `max_unproven_reopens` (`order_unproven_reopen{order_id, count}`); a
/// fill or a reduce gives that fire's count back (`fires`, when it was counted today) and resets the
/// unproven count. `day_start` = the fire's UTC day.
pub fn on_settled(id: u64, reopened: bool, relayer: bool, native_trade: bool, day_start: u64) {
    if !relayer {
        return;
    }
    let mut rf = Rf::load(id);
    if reopened {
        if !native_trade {
            return;
        }
        rf.unproven = rf.unproven.saturating_add(1);
        event("order_unproven_reopen", &format!("{{\"order_id\":\"{id}\",\"count\":{}}}", rf.unproven));
    } else {
        if rf.day == day_start {
            rf.fires = rf.fires.saturating_sub(1);
        }
        rf.unproven = 0;
    }
    rf.save(id);
}

/// O-03 (Q10, plan §2.6; docs/money-flows/order-rebase-reduce.md §2c, P1): a partial fill of `used`
/// out of the order's `amount_in` reopens it on the rest: `amount_in − used`, `min_out` pro rata
/// rounded up (never 0); a Chain order's stored legs scale too, `min_mid` up and `max_mid` down (never
/// under `min_mid`), so neither user bound is ever loosened. `order_reduced{order_id, used, amount_in,
/// min_out}`. New terms: the revision goes +1 (C70-28).
///
/// v1.7 (C70-83, the dust floor): unless the rest can no longer pay its own fire. The floor is the gas the
/// fire needs (`fire_gas`: run's minimum budget for its ops, each within its venue's gas cap, + execute's
/// Canonical C70-83 fire-gas budget (in gas units) for dust-floor calculation, independent of
/// caller-chosen dummy prep ops, attached swap gas, U1 unwrap, or prepaid gas.
pub(crate) fn canonical_fire_gas(chain: bool, buy: bool) -> u64 {
    if chain {
        240 * crate::TGAS
    } else if buy {
        175 * crate::TGAS
    } else {
        160 * crate::TGAS
    }
}

/// The dust rule's reduce (C70-27, C70-83, plan §5.14): a partial fill's remainder leaves
/// `left = total - used` and `min_out = ceil(order.min_out * left / total).max(1)`. When
/// `fire_gas` is `Some` (every 1.7.0 settle), the floor uses the canonical fire-gas budget for the
/// order shape (`canonical_fire_gas`, independent of dummy prep ops or inflated swap gas) at
/// `GAS_PRICE_BOUND`. A buy (token_in wNEAR) measures the wNEAR left, a sell to wNEAR its reduced
/// `min_out`; under the floor the order completes (`order_filled{order_id, used, amount_in, min_out,
/// dust}`). An order with wNEAR on neither side keeps WP1's reduce, and a 1.6.0 receipt (`None`)
/// carries no fire gas (floor 0) and reduces as WP1 did. Returns whether the order lives on.
pub fn reduce(id: u64, o: &mut crate::Order, used: u128, fire_gas: Option<U64>, wrap: &AccountId) -> bool {
    let total = o.amount_in.0;
    let left = total - used;
    let min_out = mul_div_ceil(o.min_out.0, left, total).max(1);
    let chain = crate::chain::load_via(id).is_some() || crate::chain::load_order_route(id).is_some();
    let floor = fire_gas
        .map_or(0, |_| u128::from(canonical_fire_gas(chain, &o.token_in == wrap)) * crate::GAS_PRICE_BOUND);
    let near = if &o.token_in == wrap {
        left
    } else if &o.token_out == wrap {
        min_out
    } else {
        floor
    };
    let dust = near < floor;
    if dust {
        crate::remove_order(id);
    } else {
        o.amount_in = U128(left);
        o.min_out = U128(min_out);
        o.pending = false;
        crate::save_order(id, o);
        revise(id);
        if let Some(mut v) = crate::chain::load_via(id) {
            v.min_mid = U128(mul_div_ceil(v.min_mid.0, left, total).max(1));
            v.max_mid = U128(crate::policy::mul_div(v.max_mid.0, left, total).max(v.min_mid.0));
            crate::chain::save_via(id, &v);
        }
        if let Some(mut ro) = crate::chain::load_order_route(id) {
            for layer in &mut ro.v1_mut().mids {
                for m in layer {
                    m.min_mid = U128(mul_div_ceil(m.min_mid.0, left, total).max(1));
                    m.max_mid = U128(crate::policy::mul_div(m.max_mid.0, left, total).max(m.min_mid.0));
                }
            }
            crate::chain::save_order_route(id, &ro);
        }
    }
    let d = if dust { format!(",\"dust\":\"{floor}\"") } else { String::new() };
    event(
        if dust { "order_filled" } else { "order_reduced" },
        &format!("{{\"order_id\":\"{id}\",\"used\":\"{used}\",\"amount_in\":\"{left}\",\"min_out\":\"{min_out}\"{d}}}"),
    );
    !dust
}

/// ceil(a × b / c), exact over 256 bits, for b <= c (then <= a).
pub fn mul_div_ceil(a: u128, b: u128, c: u128) -> u128 {
    let q = crate::policy::mul_div(a, b, c);
    if wide(q, c) == wide(a, b) {
        q
    } else {
        q + 1
    }
}

/// a × b as (high, low) 128-bit halves.
fn wide(a: u128, b: u128) -> (u128, u128) {
    const M: u128 = u64::MAX as u128;
    let (a0, a1, b0, b1) = (a & M, a >> 64, b & M, b >> 64);
    let (p00, p01, p10, p11) = (a0 * b0, a0 * b1, a1 * b0, a1 * b1);
    let mid = (p00 >> 64) + (p01 & M) + (p10 & M);
    ((p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64)), (p00 & M) | (mid << 64))
}

/// m14: a continuation's no-op relayer pull (`route_pull_failed`, `route_refund_refused`) counts in its
/// day's budget; the first to reach `limit` logs `cont_noop_budget_exhausted{id}`.
pub fn cont_noop(cont_id: u64, limit: u128, now: u64) {
    if !crate::is_relayer(&env::signer_account_pk()) {
        return;
    }
    let mut rf = Rf::load(cont_id);
    let f = rf.fires_on(now);
    *f = f.saturating_add(1);
    if u128::from(*f) == limit {
        event("cont_noop_budget_exhausted", &format!("{{\"id\":\"{cont_id}\"}}"));
    }
    rf.save(cont_id);
}

// ---------------------------------------------------------------- the co-signature

/// `cosig` of `execute_order`.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct CoSig {
    /// The block the checkers computed the fields at.
    pub h: u64,
    pub fields: CoSigFields,
    pub sigs: Vec<CoSigSig>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct CoSigSig {
    /// The key's index in the account's `cosign` set (`get_cosign_policy`).
    pub key_index: u8,
    /// Signature over the borsh of `CoSigMsg`: 64 B for `ed25519:`, 3,309 B for `ml-dsa-65-hash:`.
    pub sig: Base64VecU8,
    /// Stage B: raw 1,952-byte ML-DSA-65 public key when slot `key_index` is `ml-dsa-65-hash:...`
    /// (must be omitted for `ed25519:` slots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pk: Option<Base64VecU8>,
}

/// `fields = (nonce, min_out_final, path, chain_mid, step, width_bps)` (§5.15, 247-signed-min.md §3.9).
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct CoSigFields {
    pub nonce: u64,
    pub min_out_final: U128,
    pub path: Vec<Strand>,
    #[serde(default)]
    pub chain_mid: Option<ChainMid>,
    /// A ladder step 1..n, `"floor"`, or null (an exact minimum, or a non-protective order's term).
    #[serde(default)]
    pub step: Option<Step>,
    /// The step's width in bps (a non-protective order's measured term), or null.
    #[serde(default)]
    pub width_bps: Option<u32>,
    /// §6.4: route binding for `Op::Route` fires (while `path: []`, `chain_mid: null`).
    #[serde(default)]
    pub route: Option<RouteBind>,
}

/// One lowered leg bound in a `RouteBind` layer (§6.4).
#[derive(Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct BoundLeg {
    pub from: u8,
    pub to: u8,
    /// `amount` for layer 1 Exact legs, `bps` for Share legs.
    pub input: U128,
    /// `min_out` for layer 1 Exact legs, `rate.out` for Share legs.
    pub out: U128,
    /// `0` for layer 1 Exact legs, `rate.per` for Share legs.
    pub per: U128,
    pub hops: Vec<Hop>,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct RouteBind {
    pub layers: Vec<Vec<BoundLeg>>,
    pub mids: Vec<Vec<ChainMid>>,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, BorshSerialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
#[borsh(crate = "near_sdk::borsh")]
pub struct Hop {
    pub venue: String,
    pub pool: String,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct Strand {
    pub amount_in: U128,
    pub hops: Vec<Hop>,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct ChainMid {
    pub min_mid: U128,
    pub max_mid: U128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
#[cfg_attr(test, serde(crate = "near_sdk::serde", untagged))]
pub enum Step {
    N(u8),
    Floor(FloorTag),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
#[cfg_attr(test, serde(crate = "near_sdk::serde"))]
pub enum FloorTag {
    #[cfg_attr(test, serde(rename = "floor"))]
    Floor,
}

impl<'de> Deserialize<'de> for Step {
    fn deserialize<D: near_sdk::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use near_sdk::serde::de::{self, Unexpected, Visitor};
        struct V;
        impl Visitor<'_> for V {
            type Value = Step;
            fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                f.write_str("ladder step integer or \"floor\"")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Step, E> {
                u8::try_from(v).map(Step::N).map_err(|_| E::invalid_value(Unexpected::Unsigned(v), &self))
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Step, E> {
                if s == "floor" {
                    Ok(Step::Floor(FloorTag::Floor))
                } else {
                    Err(E::unknown_variant(s, &["floor"]))
                }
            }
        }
        d.deserialize_any(V)
    }
}

/// The borsh layout every checker signs (tag, account, role, order id, the order's revision, h, then the
/// fields in order; `Option` = 0 | 1 + value, `step` = None | Some(0 = N(u8) | 1 = Floor)).
#[derive(BorshSerialize)]
#[borsh(crate = "near_sdk::borsh")]
struct CoSigMsg<'a> {
    tag: &'a str,
    account: &'a str,
    role: &'a str,
    order_id: u64,
    revision: u64,
    h: u64,
    nonce: u64,
    min_out_final: u128,
    path: Vec<(u128, &'a [Hop])>,
    chain_mid: Option<(u128, u128)>,
    step: Option<StepB>,
    width_bps: Option<u32>,
}

type BoundLegB<'a> = (u8, u8, u128, u128, u128, &'a [Hop]);

#[derive(BorshSerialize)]
#[borsh(crate = "near_sdk::borsh")]
struct CoSigRouteMsg<'a> {
    tag: &'a str,
    account: &'a str,
    role: &'a str,
    order_id: u64,
    revision: u64,
    h: u64,
    nonce: u64,
    min_out_final: u128,
    path: Vec<(u128, &'a [Hop])>,
    layers: Vec<Vec<BoundLegB<'a>>>,
    mids: Vec<Vec<(u128, u128)>>,
    step: Option<StepB>,
    width_bps: Option<u32>,
}

#[derive(BorshSerialize)]
#[borsh(crate = "near_sdk::borsh")]
enum StepB {
    N(u8),
    Floor,
}

/// The bytes a checker signs for a fire of `order_id` at `revision` on `account` (unit-tested against a
/// golden vector).
pub fn cosig_msg(account: &str, order_id: u64, revision: u64, h: u64, f: &CoSigFields) -> Vec<u8> {
    let step = f.step.map(|s| match s {
        Step::N(n) => StepB::N(n),
        Step::Floor(_) => StepB::Floor,
    });
    if let Some(rb) = &f.route {
        let layers = rb
            .layers
            .iter()
            .map(|layer| {
                layer
                    .iter()
                    .map(|l| (l.from, l.to, l.input.0, l.out.0, l.per.0, l.hops.as_slice()))
                    .collect()
            })
            .collect();
        let mids = rb
            .mids
            .iter()
            .map(|layer| layer.iter().map(|m| (m.min_mid.0, m.max_mid.0)).collect())
            .collect();
        let m = CoSigRouteMsg {
            tag: COSIG_ROUTE_TAG,
            account,
            role: ROLE_RELAYER,
            order_id,
            revision,
            h,
            nonce: f.nonce,
            min_out_final: f.min_out_final.0,
            path: f.path.iter().map(|s| (s.amount_in.0, s.hops.as_slice())).collect(),
            layers,
            mids,
            step,
            width_bps: f.width_bps,
        };
        return near_sdk::borsh::to_vec(&m).unwrap_or_else(|_| fail("E_STATE"));
    }
    let m = CoSigMsg {
        tag: COSIG_TAG,
        account,
        role: ROLE_RELAYER,
        order_id,
        revision,
        h,
        nonce: f.nonce,
        min_out_final: f.min_out_final.0,
        path: f.path.iter().map(|s| (s.amount_in.0, s.hops.as_slice())).collect(),
        chain_mid: f.chain_mid.map(|c| (c.min_mid.0, c.max_mid.0)),
        step,
        width_bps: f.width_bps,
    };
    near_sdk::borsh::to_vec(&m).unwrap_or_else(|_| fail("E_STATE"))
}

/// An ed25519 key of the cosign set (`ed25519:<base58>`): its 32 bytes.
fn ed25519(key: &str) -> Option<[u8; 32]> {
    let pk: near_sdk::PublicKey = key.parse().ok()?;
    match pk.as_bytes().split_first() {
        Some((0, b)) => b.try_into().ok(),
        _ => None,
    }
}

/// CS1-CS5, CS23: the signatures. Every listed signature verifies under a distinct key of the account's
/// effective set, and at least `k` do; then the age (`h` at most `max_age` blocks before this block,
/// never after it) and the nonce (the fire's own: an older one is stale, a later one never was). The message
/// is built with the stored `revision` (C70-26): a signature over any other doesn't verify (`E_COSIG`).
pub fn verify(
    c: &CoSig,
    p: &CosignPolicy,
    order_id: u64,
    revision: u64,
    nonce: u64,
) -> Result<(), &'static str> {
    let me = env::current_account_id();
    let m = cosig_msg(me.as_str(), order_id, revision, c.h, &c.fields);
    let mut seen: Vec<u8> = vec![];
    for s in &c.sigs {
        if seen.contains(&s.key_index) {
            return Err(E_COSIG);
        }
        let (_, slot_key) = p.keys.iter().find(|(i, _)| *i == s.key_index).ok_or(E_COSIG)?;
        let ok_sig = if let Some(ed_pk) = ed25519(slot_key) {
            if s.pk.is_some() {
                return Err(E_COSIG);
            }
            let sig: &[u8; 64] = s.sig.0.as_slice().try_into().map_err(|_| E_COSIG)?;
            env::ed25519_verify(sig, &m, &ed_pk)
        } else if let Some(pq_hash) = owner_auth::parse_ml_dsa_65_hash(slot_key) {
            let pk_bytes = s.pk.as_ref().ok_or(E_COSIG)?;
            let pk: &[u8; owner_auth::ML_DSA_65_PK_LEN] =
                pk_bytes.0.as_slice().try_into().map_err(|_| E_COSIG)?;
            if owner_auth::ml_dsa_65_hash(pk) != pq_hash {
                return Err(E_COSIG);
            }
            let sig: &[u8; owner_auth::ML_DSA_65_SIG_LEN] =
                s.sig.0.as_slice().try_into().map_err(|_| E_COSIG)?;
            env::ml_dsa_verify(sig, &m, pk)
        } else {
            return Err(E_COSIG);
        };
        if !ok_sig {
            return Err(E_COSIG);
        }
        seen.push(s.key_index);
    }
    if (seen.len() as u128) < p.k.max(1) {
        return Err(E_COSIG);
    }
    let now = env::block_height();
    if c.h > now || c.fields.nonce > nonce {
        return Err(E_COSIG_MISMATCH);
    }
    if now - c.h > u64::try_from(p.max_age).unwrap_or(u64::MAX) || c.fields.nonce < nonce {
        return Err(E_COSIG_STALE);
    }
    Ok(())
}

/// What the op binds (§5.15): its minimum on the final token, its canonical path, a Chain's mid bounds,
/// or a Route's canonical per-layer legs and middle bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bound {
    pub min_out: u128,
    pub path: Vec<Strand>,
    pub chain_mid: Option<(u128, u128)>,
    pub route: Option<RouteBind>,
}

/// The order's signed ladder (§5.16 item 1): `k` (stop and trail are protective), `l` (step widths in
/// bps; absent or unreadable = V1 `[400]`), `lm` (a non-protective order's measured-term cap; absent =
/// 400). A meta that isn't a JSON object names no kind: either rule's steps are its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ladder {
    pub protective: Option<bool>,
    pub widths: Vec<u32>,
    pub cap: u32,
}

impl Ladder {
    pub fn of(meta: &str) -> Ladder {
        use near_sdk::serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
        use near_sdk::serde::{Deserialize, Deserializer};

        struct MaybeStr(Option<String>);
        impl<'de> Deserialize<'de> for MaybeStr {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = MaybeStr;
                    fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                        f.write_str("any")
                    }
                    fn visit_bool<E>(self, _: bool) -> Result<MaybeStr, E> {
                        Ok(MaybeStr(None))
                    }
                    fn visit_i64<E>(self, _: i64) -> Result<MaybeStr, E> {
                        Ok(MaybeStr(None))
                    }
                    fn visit_u64<E>(self, _: u64) -> Result<MaybeStr, E> {
                        Ok(MaybeStr(None))
                    }
                    fn visit_f64<E>(self, _: f64) -> Result<MaybeStr, E> {
                        Ok(MaybeStr(None))
                    }
                    fn visit_str<E>(self, s: &str) -> Result<MaybeStr, E> {
                        Ok(MaybeStr(Some(s.to_owned())))
                    }
                    fn visit_string<E>(self, s: String) -> Result<MaybeStr, E> {
                        Ok(MaybeStr(Some(s)))
                    }
                    fn visit_unit<E>(self) -> Result<MaybeStr, E> {
                        Ok(MaybeStr(None))
                    }
                    fn visit_none<E>(self) -> Result<MaybeStr, E> {
                        Ok(MaybeStr(None))
                    }
                    fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<MaybeStr, D2::Error> {
                        d.deserialize_any(V)
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<MaybeStr, A::Error> {
                        while seq.next_element::<IgnoredAny>()?.is_some() {}
                        Ok(MaybeStr(None))
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<MaybeStr, A::Error> {
                        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                        Ok(MaybeStr(None))
                    }
                }
                d.deserialize_any(V)
            }
        }

        struct MaybeBps(Option<u32>);
        impl<'de> Deserialize<'de> for MaybeBps {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = MaybeBps;
                    fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                        f.write_str("any")
                    }
                    fn visit_u64<E>(self, v: u64) -> Result<MaybeBps, E> {
                        Ok(MaybeBps((1..10_000).contains(&v).then_some(v as u32)))
                    }
                    fn visit_bool<E>(self, _: bool) -> Result<MaybeBps, E> {
                        Ok(MaybeBps(None))
                    }
                    fn visit_i64<E>(self, _: i64) -> Result<MaybeBps, E> {
                        Ok(MaybeBps(None))
                    }
                    fn visit_f64<E>(self, _: f64) -> Result<MaybeBps, E> {
                        Ok(MaybeBps(None))
                    }
                    fn visit_str<E>(self, _: &str) -> Result<MaybeBps, E> {
                        Ok(MaybeBps(None))
                    }
                    fn visit_unit<E>(self) -> Result<MaybeBps, E> {
                        Ok(MaybeBps(None))
                    }
                    fn visit_none<E>(self) -> Result<MaybeBps, E> {
                        Ok(MaybeBps(None))
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<MaybeBps, A::Error> {
                        while seq.next_element::<IgnoredAny>()?.is_some() {}
                        Ok(MaybeBps(None))
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<MaybeBps, A::Error> {
                        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                        Ok(MaybeBps(None))
                    }
                }
                d.deserialize_any(V)
            }
        }

        struct MaybeWidths(Option<Vec<u32>>);
        impl<'de> Deserialize<'de> for MaybeWidths {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = MaybeWidths;
                    fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                        f.write_str("any")
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<MaybeWidths, A::Error> {
                        let mut out = Some(vec![]);
                        while let Some(x) = seq.next_element::<MaybeBps>()? {
                            match (x.0, out.as_mut()) {
                                (Some(w), Some(v)) => v.push(w),
                                _ => out = None,
                            }
                        }
                        Ok(MaybeWidths(out))
                    }
                    fn visit_bool<E>(self, _: bool) -> Result<MaybeWidths, E> {
                        Ok(MaybeWidths(None))
                    }
                    fn visit_i64<E>(self, _: i64) -> Result<MaybeWidths, E> {
                        Ok(MaybeWidths(None))
                    }
                    fn visit_u64<E>(self, _: u64) -> Result<MaybeWidths, E> {
                        Ok(MaybeWidths(None))
                    }
                    fn visit_f64<E>(self, _: f64) -> Result<MaybeWidths, E> {
                        Ok(MaybeWidths(None))
                    }
                    fn visit_str<E>(self, _: &str) -> Result<MaybeWidths, E> {
                        Ok(MaybeWidths(None))
                    }
                    fn visit_unit<E>(self) -> Result<MaybeWidths, E> {
                        Ok(MaybeWidths(None))
                    }
                    fn visit_none<E>(self) -> Result<MaybeWidths, E> {
                        Ok(MaybeWidths(None))
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<MaybeWidths, A::Error> {
                        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                        Ok(MaybeWidths(None))
                    }
                }
                d.deserialize_any(V)
            }
        }

        #[derive(Default)]
        struct Parsed {
            k: Option<String>,
            l: Option<Vec<u32>>,
            lm: Option<u32>,
        }
        impl<'de> Deserialize<'de> for Parsed {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = Parsed;
                    fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                        f.write_str("meta")
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Parsed, A::Error> {
                        let mut p = Parsed::default();
                        while let Some(k) = map.next_key::<String>()? {
                            match k.as_str() {
                                "k" => p.k = map.next_value::<MaybeStr>()?.0,
                                "l" => p.l = map.next_value::<MaybeWidths>()?.0,
                                "lm" => p.lm = map.next_value::<MaybeBps>()?.0,
                                _ => {
                                    let _: IgnoredAny = map.next_value()?;
                                }
                            }
                        }
                        Ok(p)
                    }
                    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Parsed, E> {
                        Ok(Parsed::default())
                    }
                    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Parsed, E> {
                        Ok(Parsed::default())
                    }
                    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Parsed, E> {
                        Ok(Parsed::default())
                    }
                    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Parsed, E> {
                        Ok(Parsed::default())
                    }
                    fn visit_str<E: de::Error>(self, _: &str) -> Result<Parsed, E> {
                        Ok(Parsed::default())
                    }
                    fn visit_unit<E: de::Error>(self) -> Result<Parsed, E> {
                        Ok(Parsed::default())
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> Result<Parsed, A::Error> {
                        while s.next_element::<IgnoredAny>()?.is_some() {}
                        Ok(Parsed::default())
                    }
                }
                d.deserialize_any(V)
            }
        }

        let p: Parsed = near_sdk::serde_json::from_slice(meta.as_bytes()).unwrap_or_default();
        let protective = match p.k.as_deref() {
            Some("sl" | "tr") => Some(true),
            Some(_) => Some(false),
            None if meta.trim().is_empty() || meta.trim() == "{}" => Some(false),
            None => None,
        };
        Ladder {
            protective,
            widths: p.l.filter(|w| !w.is_empty() && w.len() <= 64).unwrap_or_else(|| vec![DEFAULT_WIDTH_BPS]),
            cap: p.lm.unwrap_or(DEFAULT_WIDTH_BPS),
        }
    }

    /// The co-signed `(step, width_bps)` is one of the order's own: the floor (no width), a ladder step
    /// with its width (protective), or no step with no width or a width up to the cap (non-protective).
    pub fn admits(&self, step: Option<Step>, width: Option<u32>) -> bool {
        let ladder = || matches!(step, Some(Step::N(n)) if n >= 1 && self.widths.get(n as usize - 1).copied() == width && width.is_some());
        let term = || step.is_none() && width.is_none_or(|w| w <= self.cap);
        match (step, width) {
            (Some(Step::Floor(_)), None) => true,
            _ => match self.protective {
                Some(true) => ladder(),
                Some(false) => term(),
                None => ladder() || term(),
            },
        }
    }
}

/// The fields equal the op's (CS3, CS37): its minimum, its canonical path and a Chain's bounds; and the
/// step is the order's own (`ladder`; a continuation has no ladder: only no step or the floor, no width).
pub fn bind(f: &CoSigFields, b: &Bound, ladder: Option<&Ladder>) -> Result<(), &'static str> {
    let mid = f.chain_mid.map(|c| (c.min_mid.0, c.max_mid.0));
    let step_ok = match ladder {
        Some(l) => l.admits(f.step, f.width_bps),
        None => f.width_bps.is_none() && matches!(f.step, None | Some(Step::Floor(_))),
    };
    if f.min_out_final.0 != b.min_out
        || f.path != b.path
        || mid != b.chain_mid
        || f.route != b.route
        || !step_ok
    {
        return Err(E_COSIG_MISMATCH);
    }
    Ok(())
}

/// A relayer fire while the platform's switch is on must carry a co-signature (CS4); any fire that
/// carries one has it verified and bound (CS1-CS5, CS37), whoever signed the transaction. `bound` =
/// the op's binding (None: an op no binding can be derived from, a mismatch). `revision` = the
/// order's stored one (a continuation's: 0).
#[allow(clippy::too_many_arguments)]
pub fn check(
    c: Option<&CoSig>,
    p: &CosignPolicy,
    relayer: bool,
    order_id: u64,
    revision: u64,
    nonce: u64,
    bound: Option<&Bound>,
    ladder: Option<&Ladder>,
) -> Result<(), &'static str> {
    let Some(c) = c else {
        return if relayer && p.on { Err(E_COSIG_MISSING) } else { Ok(()) };
    };
    verify(c, p, order_id, revision, nonce)?;
    bind(&c.fields, bound.ok_or(E_COSIG_MISMATCH)?, ladder)
}

// ---------------------------------------------------------------- the canonical path

/// 247-signed-min.md §3.9's canonical order: strands sorted by their hop lists, hop by hop as
/// (venue, pool) in byte order, a prefix first (`Vec<Hop>`'s derived order is exactly that).
pub fn canonical(mut p: Vec<Strand>) -> Vec<Strand> {
    p.sort_by(|a, b| a.hops.cmp(&b.hops).then_with(|| a.amount_in.0.cmp(&b.amount_in.0)));
    p
}

fn hop(venue: &str, pool: impl Into<String>) -> Hop {
    Hop { venue: venue.to_string(), pool: pool.into() }
}

/// The hops of a raw swap on `kind` at `venue` spending `input` (a token id; Plach: an asset id) and
/// its strands' amounts out of `amount` (§3.9 hop identity per family):
/// - Rhea classic: `(classic contract, pool id)`; a strand starts at each action on the input token (its
///   `amount_in`, else the whole amount) and continues through the following actions that fix no
///   amount, each taking the token the previous one delivered;
/// - DCL: `(DCL contract, pool id as the message names it)`, one strand of the whole amount;
/// - Plach: `(Plach contract, "<program dex_id>|<message>")` for each `SwapSimple` in order, one strand.
fn raw_hops(kind: DexKind, venue: &str, msg_: &str, input: &str, amount: u128) -> Option<Vec<Strand>> {
    match kind {
        DexKind::RheaClassic => {
            let mut out: Vec<Strand> = vec![];
            let mut last: Option<AccountId> = None;
            for a in msg::rhea_hops(msg_).ok()? {
                let h = hop(venue, a.pool_id.to_string());
                if a.token_in.as_str() == input {
                    out.push(Strand { amount_in: U128(a.amount_in.unwrap_or(amount)), hops: vec![h] });
                } else if a.amount_in.is_none() && last.as_ref() == Some(&a.token_in) {
                    out.last_mut()?.hops.push(h);
                } else {
                    return None;
                }
                last = Some(a.token_out);
            }
            Some(out)
        }
        DexKind::RheaDcl => Some(vec![Strand {
            amount_in: U128(amount),
            hops: msg::dcl_pools(msg_).ok()?.into_iter().map(|p| hop(venue, p)).collect(),
        }]),
        DexKind::Plach => Some(vec![Strand {
            amount_in: U128(amount),
            hops: msg::plach_hops(msg_)
                .ok()?
                .into_iter()
                .map(|(d, m, ..)| hop(venue, format!("{d}|{m}")))
                .collect(),
        }]),
        DexKind::Adapter => {
            let (token_out, route) = msg::adapter_info(msg_).ok()?;
            Some(vec![Strand {
                amount_in: U128(amount),
                hops: vec![hop(
                    venue,
                    format!("{token_out}|{}", owner_auth::hex(&env::sha256_array(route.as_bytes()))),
                )],
            }])
        }
        _ => None,
    }
}

/// A curve trade's hop: `(the pad's contract for the token, the token)`; with its minimum.
fn curve_hop(e: &Env, buy: bool, t: &CurveTrade) -> Option<(Hop, u128)> {
    let probe = CurveTrade { amount: U128(t.amount.0.max(1)), ..t.clone() };
    let c = venues::Ctx {
        me: e.me,
        wrap: e.wrap,
        fee_bps: e.fee_bps,
        now_ns: e.now_ns,
        order_min_out: None,
        table: e.allow,
    };
    let p = venues::plan(e.allow, buy, &probe, &c).ok()?;
    let token = if buy { p.swap.out.clone() } else { p.token_in.to_string() };
    Some((hop(p.order_dex.as_str(), token), t.min_out.0))
}

fn dex_kind(e: &Env, id: &AccountId) -> Option<DexKind> {
    e.allow
        .hits(id)
        .iter()
        .map(|h| &h.dex)
        .find(|d| &d.id == id && !venues::is_factory_entry(d.kind))
        .map(|d| d.kind)
}

/// A Chain leg's or a continuation swap's strands (from `amount`) and its minimum.
pub fn leg_strands(e: &Env, l: &ChainLeg, amount: u128) -> Option<(Vec<Strand>, u128)> {
    let one = |hops: Vec<Hop>| vec![Strand { amount_in: U128(amount), hops }];
    match l {
        ChainLeg::FtTransferCall { token, receiver_id, msg: m, .. } => {
            let kind = dex_kind(e, receiver_id)?;
            let input = if kind == DexKind::Plach { format!("nep141:{token}") } else { token.to_string() };
            let s = raw_hops(kind, receiver_id.as_str(), m, &input, amount)?;
            let ctx = msg::Ctx { self_id: e.me, wrap: e.wrap, token_in: token, referrer: e.referrer };
            Some((s, msg::parse(kind, m, &ctx).ok()?.min_out))
        }
        ChainLeg::PlachDepositNear { dex, msg: m, .. } => {
            let s = raw_hops(DexKind::Plach, dex.as_str(), m, "near", amount)?;
            Some((s, msg::parse_plach_near(m, e.me, e.wrap, e.referrer).ok()?.min_out))
        }
        ChainLeg::CurveBuy(t) | ChainLeg::CurveSell(t) => {
            let (h, min) = curve_hop(e, matches!(l, ChainLeg::CurveBuy(_)), t)?;
            Some((one(vec![h]), min))
        }
        ChainLeg::ShardsSell { token, min_out, .. } | ChainLeg::ShardsBuy { token, min_out, .. } => {
            Some((one(vec![hop(token.as_str(), "amm")]), min_out.0))
        }
        // v1.7 (WP3 C3): a typed Plach leg binds the swaps it is built from (WP0: the bound and the send
        // read the same `plach_leg_msg`)
        ChainLeg::PlachSwap { dex, swaps, min_out, .. } => {
            let m = crate::chain::plach_leg_msg(swaps, amount, min_out.0);
            Some((raw_hops(DexKind::Plach, dex.as_str(), &m, "", amount)?, min_out.0))
        }
        // v1.7 (C70-42): route legs only; the route binding is a later slice (§6.4), so none is derived here
        ChainLeg::IntentsFund { .. }
        | ChainLeg::RheaSwap { .. }
        | ChainLeg::DclSwap { .. }
        | ChainLeg::AdapterSwap { .. } => None,
    }
}

/// The binding of an order fire's swap op (§5.15, 247-signed-min.md §3.9). A Chain: each strand of leg
/// 1 (from the order's amount) continued by leg 2's one strand of hops (leg 2 takes the Q they deliver
/// together); its minimum is the Chain's `min_final`, its bounds `(min_mid, max_mid)`. None: no binding
/// can be derived (a mismatch).
pub fn bound_of(e: &Env, op: &Op) -> Option<Bound> {
    let plain = |l: ChainLeg, amount: u128| {
        let (s, min) = leg_strands(e, &l, amount)?;
        Some(Bound { min_out: min, path: canonical(s), chain_mid: None, route: None })
    };
    match op {
        Op::FtTransferCall { token, receiver_id, amount, msg: m, gas } => plain(
            ChainLeg::FtTransferCall {
                token: token.clone(),
                receiver_id: receiver_id.clone(),
                amount: *amount,
                msg: m.clone(),
                gas: *gas,
            },
            amount.0,
        ),
        Op::PlachDepositNear { dex, amount, msg: m, gas } => plain(
            ChainLeg::PlachDepositNear { dex: dex.clone(), amount: *amount, msg: m.clone(), gas: *gas },
            amount.0,
        ),
        // the paying token (WP3 A-04 P2) is the order's token_in, checked against the stored order
        Op::ShardsBuy { token, amount, min_out, gas, .. }
        | Op::ShardsSell { token, amount, min_out, gas } => plain(
            ChainLeg::ShardsSell { token: token.clone(), amount: *amount, min_out: *min_out, gas: *gas },
            amount.0,
        ),
        Op::CurveBuy(t) => plain(ChainLeg::CurveBuy(t.clone()), t.amount.0),
        Op::CurveSell(t) => plain(ChainLeg::CurveSell(t.clone()), t.amount.0),
        Op::Chain(c) => {
            let amount = match &c.leg1 {
                ChainLeg::FtTransferCall { amount, .. }
                | ChainLeg::PlachDepositNear { amount, .. }
                | ChainLeg::ShardsSell { amount, .. } => amount.0,
                ChainLeg::CurveBuy(t) | ChainLeg::CurveSell(t) => t.amount.0,
                _ => return None,
            };
            let (l1, min1) = leg_strands(e, &c.leg1, amount)?;
            let (l2, min2) = leg_strands(e, &c.leg2, 0)?;
            let [l2] = l2.as_slice() else { return None };
            // review m3: the bound names (min_mid, min_final), so each leg's own minimum must be
            // exactly those (check_chain bounds them only from below); else a co-signed fire could
            // set leg 2's minimum out of reach, hold the route and rebase the order onto Q
            if min1 != c.min_mid.0 || min2 != c.min_final.0 {
                return None;
            }
            let path = l1
                .into_iter()
                .map(|mut s| {
                    s.hops.extend(l2.hops.iter().cloned());
                    s
                })
                .collect();
            Some(Bound {
                min_out: c.min_final.0,
                path: canonical(path),
                chain_mid: Some((c.min_mid.0, c.max_mid.0)),
                route: None,
            })
        }
        Op::Route(r) => {
            let flat_mids: Vec<AccountId> =
                r.layers.iter().flat_map(|l| &l.mids).map(|m| m.token.clone()).collect();
            let tok = |i: u8, end: &AccountId| -> Option<AccountId> {
                if i == 0 {
                    Some(end.clone())
                } else {
                    flat_mids.get(usize::from(i) - 1).cloned()
                }
            };
            let mut layers = Vec::with_capacity(r.layers.len());
            let mut mids = Vec::with_capacity(r.layers.len());
            for (k, layer) in r.layers.iter().enumerate() {
                let mut bls = Vec::with_capacity(layer.legs.len());
                for l in &layer.legs {
                    let tin = tok(l.from, &r.token_in)?;
                    let tout = tok(l.to, &r.token_out)?;
                    let (input, out, per, amt, min) = match &l.input {
                        crate::chain::route::LegIn::Exact { amount, min_out } => {
                            (amount.0, min_out.0, 0, amount.0, min_out.0)
                        }
                        crate::chain::route::LegIn::Share { bps, rate } => {
                            (u128::from(*bps), rate.out.0, rate.per.0, 1, 1)
                        }
                    };
                    let built = crate::chain::route::lower(e, &l.leg, k == 0, &tin, &tout, amt, min).ok()?;
                    let (strands, parsed_min) = leg_strands(e, &built, amt)?;
                    if k == 0 && parsed_min != min {
                        return None;
                    }
                    let [strand] = strands.as_slice() else { return None };
                    if strand.hops.is_empty() {
                        return None;
                    }
                    bls.push(BoundLeg {
                        from: l.from,
                        to: l.to,
                        input: U128(input),
                        out: U128(out),
                        per: U128(per),
                        hops: strand.hops.clone(),
                    });
                }
                bls.sort_by(|a, b| {
                    a.from
                        .cmp(&b.from)
                        .then_with(|| a.to.cmp(&b.to))
                        .then_with(|| a.hops.cmp(&b.hops))
                        .then_with(|| a.input.0.cmp(&b.input.0))
                        .then_with(|| a.out.0.cmp(&b.out.0))
                        .then_with(|| a.per.0.cmp(&b.per.0))
                });
                layers.push(bls);
                mids.push(
                    layer
                        .mids
                        .iter()
                        .map(|m| ChainMid { min_mid: m.min_mid, max_mid: m.max_mid })
                        .collect(),
                );
            }
            Some(Bound {
                min_out: r.min_final.0,
                path: vec![],
                chain_mid: None,
                route: Some(RouteBind { layers, mids }),
            })
        }
        _ => None,
    }
}

/// The binding of a full `execute_order` op list: `bound_of` on the swap op plus every
/// `Op::StorageDeposit { token, amount }` target and amount, sorted into canonical order.
/// Applies uniformly to plain, Chain, and Route fires (UNR-D-18e).
pub fn bound_of_ops(e: &Env, ops: &[Op]) -> Option<Bound> {
    let mut b = bound_of(e, ops.last()?)?;
    for op in ops {
        if let Op::StorageDeposit { token, amount } = op {
            b.path.push(Strand { amount_in: *amount, hops: vec![hop("storage_deposit", token.as_str())] });
        }
    }
    b.path = canonical(b.path);
    Some(b)
}

/// The binding of a continuation fire: its swap's and optional `StorageDeposit` `(token, amount)`,
/// else only any deposit (empty path, no minimum when a pull-only step).
pub fn cont_bound(
    e: &Env,
    swap: Option<&ChainLeg>,
    pulled: u128,
    reg: Option<&(AccountId, u128)>,
) -> Option<Bound> {
    let mut b = match swap {
        None => Bound { min_out: 0, path: vec![], chain_mid: None, route: None },
        Some(l) => {
            let (s, min) = leg_strands(e, l, pulled)?;
            Bound { min_out: min, path: canonical(s), chain_mid: None, route: None }
        }
    };
    if let Some((token, amount)) = reg {
        b.path.push(Strand { amount_in: U128(*amount), hops: vec![hop("storage_deposit", token.as_str())] });
        b.path = canonical(b.path);
    }
    Some(b)
}

// ---------------------------------------------------------------- views

/// `get_fire_state(id)` (an order id, or a continuation's id): the fire record and the account's
/// relayer fires today.
#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct FireStateView {
    pub nonce: U64,
    pub day: U64,
    pub fires: u32,
    pub unproven: u32,
    pub side: Vec<(AccountId, u8)>,
    pub account_fires_today: u32,
}

/// `get_cosign_policy()`: the relayer role's effective co-signing policy (the watchers read it).
#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct CosignPolicyView {
    pub on: bool,
    pub keys: Vec<(u8, String)>,
    pub k: U64,
    pub max_age: U64,
}

crate::near_json! {
    pub fn get_fire_state(&self, id: U64) -> FireStateView {
        let r = Rf::view(id.0).unwrap_or_default();
        FireStateView {
            nonce: U64(r.nonce),
            day: U64(r.day),
            fires: r.fires,
            unproven: r.unproven,
            side: r.side,
            account_fires_today: fires_today(env::block_timestamp()),
        }
    }

    /// A-06 (plan §5.14 design 2): every NEP-141 inflow is permanent. Any token may call it; it keeps
    /// the tokens (`"0"` unused), writes no state and logs nothing, so a transfer-call can never lend
    /// tokens to this account for a block. This deliberately reverses the 1.6.0 "no `ft_on_transfer`"
    /// property (TI-5): no flow here depends on a bounce (pulls use `ft_withdraw` without `msg`,
    /// venues pay by `ft_transfer`). Not payable.
    pub fn ft_on_transfer(&self, sender_id: AccountId, amount: U128, msg: String) -> U128 {
        let _ = (sender_id, amount, msg);
        if env::attached_deposit().as_yoctonear() != 0 {
            fail("E_NOT_PAYABLE");
        }
        U128(0)
    }
}

#[near]
impl TradingAccount {
    pub fn get_cosign_policy(&self) -> CosignPolicyView {
        let p = self.dispatch(env::block_timestamp()).cosign_policy();
        let n = |x: u128| U64(u64::try_from(x).unwrap_or(u64::MAX));
        CosignPolicyView { on: p.on, keys: p.keys, k: n(p.k), max_age: n(p.max_age) }
    }
}
