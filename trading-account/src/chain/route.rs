//! v1.7 (C70-42, docs/contracts/ta-170-route-op.md): `Op::Route`, one signature for a layered graph of typed legs.
//! Layers run in sequence, the legs of a layer in parallel; each layer declares the middles it produces, every middle
//! is consumed whole by the legs of exactly one later layer (§1.1). This slice: the op's types, the typed Rhea bodies
//! (§1.3), `check_route` (§3) and the pure math of §2.4 (`split`, the flow fractions φ, the scaled bounds). Slice B,
//! B2: rule 15 (§5.1) and the one-layer dispatch (chain/exec.rs `dispatch_route`, `on_route_settled`); B3: routes with
//! middles (`on_route_layer`: the befores and afters, holds, renewal; `gas_after`); B4: a leg paying token_out in
//! wNEAR its venue forces (a RevShare curve sell, `wnear_out`), in the last layer, measured under `K_MEASURE` and
//! unwrapped at the settle (C70-35's rule). `run` refuses what is not built (`built`: such a leg in an earlier layer)
//! with `E_ROUTE_NOT_BUILT`; route orders are a later slice.
use super::{
    chain_venue_ok, dex_kind, leg_info, plach_leg_msg, plach_swap_info, ChainLeg, ChainRate, Env, LegInfo,
    RheaPathHop, E_CHAIN_LEG, E_CHAIN_MID, E_CHAIN_MIN, E_CHAIN_OVERLAP, E_CHAIN_SAME_DEX, GAS_ACTION,
    GAS_CHAIN_VIEW, MAX_CHAIN_GAS, TGAS,
};
use crate::msg::DexKind;
use crate::policy::mul_div;
use crate::venues::{self, CurveTrade};
use near_sdk::json_types::U128;
use near_sdk::serde::{Deserialize, Serialize};
use near_sdk::AccountId;

pub const E_ROUTE_SHAPE: &str = "E_ROUTE_SHAPE";
pub const E_ROUTE_SHARE: &str = "E_ROUTE_SHARE";
pub const E_ROUTE_AMOUNT: &str = "E_ROUTE_AMOUNT";
/// What `run` refuses because its dispatch is not built: a leg paying token_out in forced wNEAR outside the last layer
/// (`built`).
pub const E_ROUTE_NOT_BUILT: &str = "E_ROUTE_NOT_BUILT";
/// Legs per route, a compiled sanity bound (sweep R9: gas binds first); so at most 15 middles.
pub const MAX_ROUTE_LEGS: usize = 16;
/// The flow fractions' fixed point (§2.4).
pub const ONE: u128 = 1_000_000_000_000_000_000;
const BPS: u128 = 10_000;

#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Deserialize, Clone, Debug, PartialEq,
)]
#[cfg_attr(test, derive(Serialize))]
#[borsh(crate = "near_sdk::borsh")]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct RouteOp {
    /// wrap.near for a NEAR buy (the execute's NearDeposit wraps), else a token.
    pub token_in: AccountId,
    /// = the sum of layer 1's Exact amounts (A-11).
    pub amount: U128,
    /// wrap.near for a sell to NEAR (a leg may pay wNEAR or native NEAR).
    pub token_out: AccountId,
    /// The one final minimum, for the whole `amount`.
    pub min_final: U128,
    pub layers: Vec<RouteLayer>,
}

#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Deserialize, Clone, Debug, PartialEq,
)]
#[cfg_attr(test, derive(Serialize))]
#[borsh(crate = "near_sdk::borsh")]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct RouteLayer {
    pub legs: Vec<RouteLeg>,
    /// The middles this layer produces, numbered 1, 2, ... across the layers in order; empty on the last layer.
    #[serde(default)]
    pub mids: Vec<RouteMid>,
}

#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Serialize, Deserialize, Clone, Debug, PartialEq, Eq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct RouteMid {
    pub token: AccountId,
    /// For the whole `amount`; scaled by the flow that still runs (§2.4).
    pub min_mid: U128,
    /// This fire's own ceiling on what the route trades of the middle.
    pub max_mid: U128,
}

#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Serialize, Deserialize, Clone, Debug, PartialEq, Eq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct RouteEdge {
    pub layer: u8,
    pub from: u8,
    pub to: u8,
    pub venues: Vec<AccountId>,
    #[serde(default)]
    pub rate: Option<ChainRate>,
}

#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Serialize, Deserialize, Clone, Debug, PartialEq, Eq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct RouteClassIn {
    pub mids: Vec<Vec<RouteMid>>,
    pub edges: Vec<RouteEdge>,
}

#[derive(near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Clone, Debug, PartialEq, Eq)]
#[borsh(crate = "near_sdk::borsh")]
pub struct StoredEdge {
    pub layer: u8,
    pub from: u8,
    pub to: u8,
    /// Bitmask over `Order.dexes` (at most `MAX_ORDER_DEXES` = 8).
    pub venues: u8,
    pub rate: Option<ChainRate>,
}

#[derive(near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Clone, Debug, PartialEq, Eq)]
#[borsh(crate = "near_sdk::borsh")]
pub struct RouteClassV1 {
    pub mids: Vec<Vec<RouteMid>>,
    pub edges: Vec<StoredEdge>,
}

#[derive(near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Clone, Debug, PartialEq, Eq)]
#[borsh(crate = "near_sdk::borsh")]
pub enum RouteClass {
    V1(RouteClassV1),
}

impl RouteClass {
    pub fn v1(&self) -> &RouteClassV1 {
        match self {
            Self::V1(v) => v,
        }
    }

    pub fn v1_mut(&mut self) -> &mut RouteClassV1 {
        match self {
            Self::V1(v) => v,
        }
    }

    pub fn mid_tokens(&self) -> Vec<AccountId> {
        self.v1().mids.iter().flat_map(|l| l.iter().map(|m| m.token.clone())).collect()
    }

    pub fn from_checked(rc: &RouteClassIn, dexes: &[AccountId]) -> Self {
        let edges = rc
            .edges
            .iter()
            .map(|e| {
                let mut mask = 0u8;
                for v in &e.venues {
                    if let Some(i) = dexes.iter().position(|d| d == v) {
                        mask |= 1u8 << i;
                    }
                }
                StoredEdge { layer: e.layer, from: e.from, to: e.to, venues: mask, rate: e.rate }
            })
            .collect();
        Self::V1(RouteClassV1 { mids: rc.mids.clone(), edges })
    }

    pub fn to_view(&self, dexes: &[AccountId]) -> RouteClassIn {
        let v = self.v1();
        let edges = v
            .edges
            .iter()
            .map(|e| {
                let venues = dexes
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i < 8 && (e.venues & (1u8 << *i)) != 0)
                    .map(|(_, d)| d.clone())
                    .collect();
                RouteEdge { layer: e.layer, from: e.from, to: e.to, venues, rate: e.rate }
            })
            .collect();
        RouteClassIn { mids: v.mids.clone(), edges }
    }
}

#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Deserialize, Clone, Debug, PartialEq,
)]
#[cfg_attr(test, derive(Serialize))]
#[borsh(crate = "near_sdk::borsh")]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct RouteLeg {
    /// A typed body (§1.3); its own amount and minimum fields are 0 (`input` is the one source of truth).
    pub leg: ChainLeg,
    /// 0 = token_in (layer 1 only); i >= 1 = middle i, an earlier layer's.
    pub from: u8,
    /// 0 = token_out; i >= 1 = middle i, this layer's own.
    pub to: u8,
    pub input: LegIn,
}

#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Deserialize, Clone, Debug, PartialEq,
)]
#[cfg_attr(test, derive(Serialize))]
#[borsh(crate = "near_sdk::borsh")]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub enum LegIn {
    /// Layer 1 only: exactly `amount` of token_in, at least `min_out` of `to`.
    Exact { amount: U128, min_out: U128 },
    /// Layers 2..n only: `bps` of middle `from`'s credited amount; minimum = `rate.min_for(amount)`.
    Share { bps: u16, rate: ChainRate },
}

/// A checked route: each leg's parsed probe (layers in order, legs in order), its planned floor minimum (§2.4) and the
/// route's gas (§5.1, rule 15).
#[derive(Clone, Debug, PartialEq)]
pub struct RoutePlan {
    pub legs: Vec<LegInfo>,
    pub min0: Vec<u128>,
    pub gas: u64,
}

/// B5: `on_route_settled`'s own, keyed on the last layer's legs (each read, each a possible `leg_failed` hold), by the
/// 2x rule (every budget at least 2x its max-input worst burn), measured by tests/tests/v170_route_gas.rs at 2.0 MB on a
/// full Held listing and a full seen-id table (a device route reads no order record). Per leg the worst is a failed
/// leg that holds its middle: 1.42 TGas a leg when each hold is a new record pushing the oldest off the listing, the
/// one pushed off freed (B5 Held door: loaded, its q and amount logged, removed; `rs38_fan_widest_layer_and_settle_holds`:
/// 7.813 at 1 leg, 13.514 at 5, the widest fan rule 15 admits, 13.610 at its need), 0.97 when they share one middle's
/// record (`rs38_one_middle_widest_last_layer`: 21.475 at 15 legs at its need), 0.15 a filled leg
/// (`gf_r13_one_layer_widest`: 6.653 at 2, 7.876 at 10), so 2 a leg (2x 1.42 = 2.84 against 2 + the base's share
/// for the at most 5 a fan holds); the base 14 holds the smallest (2x 7.813 = 15.63 <= 2.179 + 14 + 2 + 2 = 20.18)
/// and the widest (2x 13.610 = 27.22 <= 28.18) fan, and the widest last layer (2x 21.475 = 42.95 <= 48.18). 13 held
/// before the door (2x 12.585 <= 27.18; 13.610 at its need is past 13's half 13.589). 22 + 1 a leg were §5.3's
/// starting estimates: at 1 a leg the rule breaks once a last layer's failed legs pass about 13 (0.97 each against
/// half of 1).
pub const BURN_ROUTE_SETTLED: u64 = 14 * TGAS;
pub const BURN_ROUTE_PER_LEG: u64 = 2 * TGAS;
/// B3: `on_route_layer`'s own, keyed on what it reads (layer k's legs and the middles it measures, each a possible
/// hold) and the most it can send (any later layer's legs and middles: it may skip to one). Measured by
/// tests/tests/v170_route_mids.rs at 2.0 MB (the 2x rule, every budget at least 2x its max-input worst burn):
/// `route_holds_push_older_off_the_listing` MAX, 5 legs read + 5 middles measured + 5 legs sent on a full Held
/// listing, 13.449 TGas at (10, 5) (2x = 26.9, minus loading 2.179 and CB_MARGIN 2: 22.72 <= 10 + 10 x 2 + 5 = 35);
/// its kill-heavy LIST rows (5 reads, 5 holds, nothing sent) 10.944 at most; the smallest shapes 5.959 (RS7) to 8.375
/// (RS13, (3, 1): 12.57 <= 17). Per leg 2: one read leg + one middle + one sent leg cost 1.87 between RS9 (7.825 at
/// (4, 2)) and MAX, so 2x is 3.75 against 2 + 2 + 1 = 5 at any size. B5 (tests/tests/v170_route_gas.rs, a full Held
/// listing and seen-id table): a SENT leg alone costs 1.21 TGas (`rs38_one_middle_widest_last_layer`, one leg read,
/// one middle, n legs sent: 9.431 at n = 2, 16.680 at n = 8, past half its (1 + n, 1) budget at per leg 2), so 3 a leg
/// (2x 1.21 = 2.42); the widest fan (10, 5) burns 15.640 (`rs38_fan_widest_layer_and_settle_holds`).
pub const BURN_ROUTE_LAYER_BASE: u64 = 10 * TGAS;
pub const BURN_ROUTE_LAYER_PER_LEG: u64 = 3 * TGAS;
pub const BURN_ROUTE_PER_MID: u64 = TGAS;
/// The plan's §3 delta (CTO ruling, slice B): `GAS_ROUTE_EXEC(ℓ, μ)` = 2x what a route's execute burns past the door
/// `GAS_OVERHEAD` covers (its probe and re-parse per leg, its id reads, locks and sends), so `GAS_OVERHEAD`, the 940
/// ceiling and the Chain entry stay as they are. Per leg: measured by tests/tests/v170_route_op.rs
/// `wp5b_entry_route_at_max_inputs` (a full seen-id table, 2.0 MB): 2x the execute past a plain one-swap execute is
/// 3.579 TGas at 2 legs (1.789 a leg, the worst), 15.940 at 10, 25.138 at 16, so 2 a leg. Per middle (B3):
/// tests/tests/v170_route_mids.rs `wp5b_entry_route_at_max_inputs` (lines of 1 to 9 middles at MIN_SWAP_GAS, a full
/// seen-id table, 2.0 MB; 9 is the widest that lands, 10 is refused E_GAS by rule 15, plan finding F1): 2x the execute
/// past a plain one-swap execute, less 2 a leg, is 2.557 TGas a middle at 1 (the worst), 1.627 at 4, 1.459 at 9 (2x
/// 33.134 <= GAS_ROUTE_EXEC 47), each middle's C70-85 StorageDeposit op included, so 3 a middle.
pub const ROUTE_EXEC_PER_LEG: u64 = 2 * TGAS;
pub const ROUTE_EXEC_PER_MID: u64 = 3 * TGAS;
/// Slice D (§5.3 / CEILING): per-middle rebase burn in `on_route_settled` on order fires (1,024 orders,
/// 32 held, 256 seen, 2.0 MB). Measured and pinned in `contracts/ta-chain-gas.json`.
pub const BURN_ROUTE_REBASE: u64 = 13 * TGAS;

/// `GAS_ROUTE_EXEC(ℓ, μ)`: the route's execute's own term in `G_route` (gas).
pub const fn gas_route_exec(legs: u64, mids: u64) -> u64 {
    legs * ROUTE_EXEC_PER_LEG + mids * ROUTE_EXEC_PER_MID
}

/// `on_route_settled`'s budget (gas): loading at `WASM_MAX_BYTES` + its burn for `legs` legs + the margin.
pub const fn gas_route_settled_cb(legs: u64) -> u64 {
    gas_route_settled_order_cb(legs, 0)
}

/// `on_route_settled`'s budget (gas) for an order fire (`rebases` = middle count) or device route (`0`).
pub const fn gas_route_settled_order_cb(legs: u64, rebases: u64) -> u64 {
    crate::cb_gas(
        BURN_ROUTE_SETTLED + legs * BURN_ROUTE_PER_LEG + rebases * BURN_ROUTE_REBASE + crate::CB_MARGIN,
    )
}

/// `on_route_layer`'s budget (gas) for `legs` legs and `mids` middles, the ones it reads plus the most it sends
/// (`gas_after`).
pub const fn gas_route_layer_cb(legs: u64, mids: u64) -> u64 {
    crate::cb_gas(
        BURN_ROUTE_LAYER_BASE
            + legs * BURN_ROUTE_LAYER_PER_LEG
            + mids * BURN_ROUTE_PER_MID
            + crate::CB_MARGIN,
    )
}

/// §5.1 `G_route` (gas) from each leg's declared gas (`LegInfo::gas`, what `leg_promise` attaches): the legs and their
/// actions, the befores and afters, each later layer's callback, the settle and `GAS_ROUTE_EXEC`. The fee hop, the
/// builder and U1 are `run`'s (its `check_gas`), as for a Chain. None on overflow.
pub fn route_gas(r: &RouteOp, legs: &[LegInfo]) -> Option<u64> {
    route_gas_at(r, legs, 0)
}

pub fn route_gas_at(r: &RouteOp, legs: &[LegInfo], rebases: u64) -> Option<u64> {
    let lg: Vec<u64> = legs.iter().map(|l| l.gas).collect();
    let m = mids_of(r).len() as u64;
    // the execute's sends: layer 1's legs and afters, one before per middle, the first callback's action
    gas_sends(r, &lg, 0)?
        .checked_add(m.checked_mul((GAS_CHAIN_VIEW + GAS_ACTION) * TGAS)?)?
        .checked_add(GAS_ACTION * TGAS)?
        .checked_add(gas_after_at(r, &lg, 0, rebases)?)?
        .checked_add(gas_route_exec(legs.len() as u64, m))
}

/// What sending layer `j` attaches (gas): each leg's own gas (`lg`, `LegInfo::gas` in route order) and action, and one
/// after-view and action per middle the layer produces.
pub fn gas_sends(r: &RouteOp, lg: &[u64], j: usize) -> Option<u64> {
    let a = GAS_ACTION * TGAS;
    let first: usize = r.layers[..j].iter().map(|l| l.legs.len()).sum();
    let l = &r.layers[j];
    let legs = lg
        .get(first..first + l.legs.len())?
        .iter()
        .try_fold(0u64, |s, g| s.checked_add(*g)?.checked_add(a))?;
    legs.checked_add((l.mids.len() as u64).checked_mul((GAS_CHAIN_VIEW + GAS_ACTION) * TGAS)?)
}

/// B3 (§5.1): what the callback reading layer `j`'s results is attached (gas, before the settle's hop and U1): the
/// last layer's is `on_route_settled`'s budget; an earlier one is `on_route_layer`'s own (`gas_route_layer_cb` for
/// layer j's legs and middles, which it reads, plus the most legs and middles of any later layer, which it may send)
/// and what it sends: layer j + 1 (its legs, its afters and the next callback with its own whole attach). A callback
/// that skips to a later layer (every leg of j + 1 dropped) sends less than this covers: `gas_after(j + 1)` holds
/// every later layer's sends. None on overflow.
pub fn gas_after(r: &RouteOp, lg: &[u64], j: usize) -> Option<u64> {
    gas_after_at(r, lg, j, 0)
}

pub fn gas_after_at(r: &RouteOp, lg: &[u64], j: usize, rebases: u64) -> Option<u64> {
    let n = r.layers.len();
    if j + 1 >= n {
        return Some(gas_route_settled_order_cb(
            r.layers.last().map_or(0, |l| l.legs.len() as u64),
            rebases,
        ));
    }
    let (now, later) = (&r.layers[j], &r.layers[j + 1..]);
    let legs = now.legs.len() + later.iter().map(|l| l.legs.len()).max().unwrap_or(0);
    let mids = now.mids.len() + later.iter().map(|l| l.mids.len()).max().unwrap_or(0);
    gas_route_layer_cb(legs as u64, mids as u64)
        .checked_add(gas_sends(r, lg, j + 1)?)?
        .checked_add(GAS_ACTION * TGAS)?
        .checked_add(gas_after_at(r, lg, j + 1, rebases)?)
}

/// B2: whether a layer 1 leg spends `token_in` by `ft_transfer_call` (its refund is that token's resolve: wrap.near's
/// for a NEAR route). A native Plach deposit, a Shards sell and a measured curve trade do not. `curve_proof`: a curve
/// leg's plan proof (`LegInfo::proof`).
pub fn ft_spend(l: &ChainLeg, curve_proof: Option<&str>) -> bool {
    match l {
        ChainLeg::RheaSwap { .. }
        | ChainLeg::DclSwap { .. }
        | ChainLeg::AdapterSwap { .. }
        | ChainLeg::ShardsBuy { .. } => true,
        ChainLeg::PlachSwap { swaps, .. } => swaps.first().is_some_and(|h| h.asset_in != "near"),
        ChainLeg::CurveBuy(_) | ChainLeg::CurveSell(_) => matches!(curve_proof, Some("wrap" | "token")),
        ChainLeg::FtTransferCall { .. }
        | ChainLeg::PlachDepositNear { .. }
        | ChainLeg::ShardsSell { .. }
        | ChainLeg::IntentsFund { .. } => false,
    }
}

/// What the dispatch runs (slice B, B4): every route but one with a leg paying `token_out` in wNEAR its venue forces
/// (`wnear_out`) outside its last layer. A last layer's such leg is measured from the execute to the settle under
/// `K_MEASURE` (the plan's §2.4: a lost lock stops the route before that leg runs, so no unmeasured credit is ever
/// settled); an earlier layer's would credit before a later lock could be lost. `run` refuses it `E_ROUTE_NOT_BUILT`.
pub fn built(e: &Env, r: &RouteOp) -> bool {
    let last = r.layers.len().saturating_sub(1);
    !legs_of(r).iter().any(|(k, l)| *k < last && wnear_out(e, l))
}

/// B4: whether leg `l` pays in wNEAR its venue forces (a RevShare curve sell, C70-35's `Settle::pays_wnear_out`),
/// planned as it is sent (layer 1: its Exact amount and minimum; a share leg: a probe of 1 and 1). Rule 4 refuses
/// wNEAR as a middle, so such a leg always pays `token_out`.
pub fn wnear_out(e: &Env, l: &RouteLeg) -> bool {
    let ChainLeg::CurveSell(t) = &l.leg else { return false };
    let (amount, min_out) = match &l.input {
        LegIn::Exact { amount, min_out } => (*amount, *min_out),
        LegIn::Share { .. } => (U128(1), U128(1)),
    };
    venues::plan(e.allow, false, &CurveTrade { amount, min_out, ..t.clone() }, &super::ctx(e))
        .is_ok_and(|p| p.pays_wnear)
}

/// The legs of `r` in order, with their layer (0-based).
pub(crate) fn legs_of(r: &RouteOp) -> Vec<(usize, &RouteLeg)> {
    r.layers.iter().enumerate().flat_map(|(k, l)| l.legs.iter().map(move |g| (k, g))).collect()
}

/// The middles of `r` in their numbering order (middle i is entry i - 1), with the layer that produces each.
pub(crate) fn mids_of(r: &RouteOp) -> Vec<(usize, &RouteMid)> {
    r.layers.iter().enumerate().flat_map(|(k, l)| l.mids.iter().map(move |m| (k, m))).collect()
}

/// A typed Rhea classic leg's message: the first action spends the whole transfer (no `amount_in`, `msg::spend`'s
/// one-action rule), each next one the previous output; only the last action carries the leg's minimum. `skip`:
/// `skip_unwrap_near` (false only for a leg paying token_out = wrap.near: native NEAR, end state 5).
pub fn rhea_leg_msg(
    input: &AccountId,
    hops: &[RheaPathHop],
    min: u128,
    referrer: &AccountId,
    skip: bool,
) -> String {
    let mut tin = input;
    #[derive(Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Action<'a> {
        pool_id: u64,
        token_in: &'a AccountId,
        token_out: &'a AccountId,
        min_amount_out: String,
    }
    #[derive(Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Msg<'a> {
        actions: Vec<Action<'a>>,
        referral_id: &'a AccountId,
        skip_unwrap_near: bool,
    }
    let n = hops.len();
    let actions: Vec<_> = hops
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let min = if i + 1 == n { min } else { 0 };
            let a = Action {
                pool_id: h.pool_id,
                token_in: tin,
                token_out: &h.token_out,
                min_amount_out: min.to_string(),
            };
            tin = &h.token_out;
            a
        })
        .collect();
    near_sdk::serde_json::to_string(&Msg { actions, referral_id: referrer, skip_unwrap_near: skip })
        .unwrap_or_default()
}

/// A typed Rhea DCL leg's message, paying `output` (the leg's destination token); `skip` as `rhea_leg_msg`.
pub fn dcl_leg_msg(
    pool_ids: &[String],
    output: &AccountId,
    min: u128,
    referrer: &AccountId,
    skip: bool,
) -> String {
    #[derive(Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct DclSwapBody<'a> {
        pool_ids: &'a [String],
        output_token: &'a AccountId,
        min_output_amount: String,
        skip_unwrap_near: bool,
        referral_id: &'a AccountId,
    }
    #[derive(Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Msg<'a> {
        #[serde(rename = "Swap")]
        swap: DclSwapBody<'a>,
    }
    near_sdk::serde_json::to_string(&Msg {
        swap: DclSwapBody {
            pool_ids,
            output_token: output,
            min_output_amount: min.to_string(),
            skip_unwrap_near: skip,
            referral_id: referrer,
        },
    })
    .unwrap_or_default()
}

/// A typed Adapter leg's envelope JSON, paying `output` to `me`; `skip` as `rhea_leg_msg`.
pub fn adapter_leg_msg(
    me: &AccountId,
    output: &AccountId,
    min: u128,
    referrer: &AccountId,
    skip: bool,
    route: &str,
) -> String {
    format!(
        "{{\"token_out\":\"{}\",\"min_out\":\"{}\",\"recipient\":\"{}\",\"skip_unwrap_near\":{},\"referrer\":\"{}\",\"route\":{}}}",
        output,
        min,
        me,
        skip,
        referrer,
        crate::jstr(route)
    )
}

/// §1.3 / §2.3 step 11 (B1): a route leg lowered to the sendable `ChainLeg` it is sent as, for `amount` of `tin`
/// paying `tout` at minimum `min` (layer 1: its Exact ones; a share leg: its share and `rate.min_for(share)`). The one
/// builder: rule 9 re-parses what this returns, and the dispatch sends it through `leg_promise`. Rule 8 first: a typed
/// body allowed in its layer, its own amount and minimum fields 0 (`input` is the one source of truth).
/// - RheaSwap / DclSwap: `tin.ft_transfer_call{dex, amount, msg}` (an `FtTransferCall` with the amount written, the
///   body built here). A leg paying wrap.near (only token_out can be: rule 4) has `skip_unwrap_near: false`.
/// - PlachSwap: a layer 1 `near` input is `deposit_near` with the NEAR attached (`PlachDepositNear`, its body built for
///   the amount); a `nep141:` input stays a `PlachSwap` with its minimum written (`leg_promise` builds it for the
///   amount).
/// - Curve and ShardsSell: the amount and minimum written. ShardsBuy: the minimum; its amount stays 0, since the buy is
///   paid by the transfer `leg_promise` sends and `leg_info` reads it as a measured buy.
pub fn lower(
    e: &Env,
    leg: &ChainLeg,
    layer1: bool,
    tin: &AccountId,
    tout: &AccountId,
    amount: u128,
    min: u128,
) -> Result<ChainLeg, &'static str> {
    let skip = tout != e.wrap;
    Ok(match leg {
        ChainLeg::FtTransferCall { .. }
        | ChainLeg::PlachDepositNear { .. }
        | ChainLeg::IntentsFund { .. } => return Err(E_ROUTE_SHAPE),
        ChainLeg::CurveBuy(t) | ChainLeg::CurveSell(t) => {
            if t.amount.0 != 0 || t.min_out.0 != 0 || t.max_out.is_some() || (t.setup && !layer1) {
                return Err(E_ROUTE_SHAPE);
            }
            let p = CurveTrade { amount: U128(amount), min_out: U128(min), ..t.clone() };
            if matches!(leg, ChainLeg::CurveBuy(_)) {
                ChainLeg::CurveBuy(p)
            } else {
                ChainLeg::CurveSell(p)
            }
        }
        ChainLeg::ShardsSell { token, amount: a, min_out, gas } => {
            if a.0 != 0 || min_out.0 != 0 {
                return Err(E_ROUTE_SHAPE);
            }
            ChainLeg::ShardsSell { token: token.clone(), amount: U128(amount), min_out: U128(min), gas: *gas }
        }
        ChainLeg::ShardsBuy { token, amount: a, min_out, gas } => {
            if a.0 != 0 || min_out.0 != 0 || layer1 {
                return Err(E_ROUTE_SHAPE);
            }
            ChainLeg::ShardsBuy { token: token.clone(), amount: U128(0), min_out: U128(min), gas: *gas }
        }
        ChainLeg::PlachSwap { dex, swaps, min_out, gas } => {
            if min_out.0 != 0 {
                return Err(E_ROUTE_SHAPE);
            }
            if layer1 && swaps.first().is_some_and(|h| h.asset_in == "near") {
                ChainLeg::PlachDepositNear {
                    dex: dex.clone(),
                    amount: U128(amount),
                    msg: plach_leg_msg(swaps, amount, min),
                    gas: *gas,
                }
            } else {
                ChainLeg::PlachSwap { dex: dex.clone(), swaps: swaps.clone(), min_out: U128(min), gas: *gas }
            }
        }
        ChainLeg::RheaSwap { dex, hops: h, gas } => {
            if h.is_empty() || h.len() > crate::msg::MAX_ROUTE_HOPS {
                return Err("E_BAD_OP");
            }
            ChainLeg::FtTransferCall {
                token: tin.clone(),
                receiver_id: dex.clone(),
                amount: U128(amount),
                msg: rhea_leg_msg(tin, h, min, e.referrer, skip),
                gas: *gas,
            }
        }
        ChainLeg::DclSwap { dex, pool_ids, gas } => {
            if pool_ids.is_empty() || pool_ids.len() > crate::msg::MAX_ROUTE_HOPS {
                return Err(crate::msg::E_BAD_MSG);
            }
            ChainLeg::FtTransferCall {
                token: tin.clone(),
                receiver_id: dex.clone(),
                amount: U128(amount),
                msg: dcl_leg_msg(pool_ids, tout, min, e.referrer, skip),
                gas: *gas,
            }
        }
        ChainLeg::AdapterSwap { dex, route, gas } => {
            if route.len() > crate::msg::MAX_ADAPTER_ROUTE {
                return Err(crate::msg::E_BAD_MSG);
            }
            ChainLeg::FtTransferCall {
                token: tin.clone(),
                receiver_id: dex.clone(),
                amount: U128(amount),
                msg: adapter_leg_msg(e.me, tout, min, e.referrer, skip, route),
                gas: *gas,
            }
        }
    })
}

/// §3 rules 8 and 9 for one leg: `lower`ed with `amount` and `min` (the exact ones on layer 1, a probe of 1 and 1 for
/// a share), re-parsed, and its input, output and minimum compared with the planned ones. A typed Rhea leg names its
/// own family's DEX; a Plach leg is read by `plach_swap_info` (its path, field and hop checks, its pools for rule 13),
/// which builds the same body. Returns the body as sent and its parse (B3: the layer callback re-checks each leg it
/// sends this way, §2.3 step 11).
pub(crate) fn leg_of(
    e: &Env,
    leg: &ChainLeg,
    layer1: bool,
    tin: &AccountId,
    tout: &AccountId,
    amount: u128,
    min: u128,
) -> Result<(ChainLeg, LegInfo), &'static str> {
    let sent = lower(e, leg, layer1, tin, tout, amount, min)?;
    let li = match leg {
        ChainLeg::RheaSwap { dex, .. } | ChainLeg::DclSwap { dex, .. } => {
            let kind = if matches!(leg, ChainLeg::RheaSwap { .. }) {
                DexKind::RheaClassic
            } else {
                DexKind::RheaDcl
            };
            if dex_kind(e.allow, dex) != Some(kind) {
                return Err("E_BAD_DEX");
            }
            leg_info(e, &sent, false)?
        }
        ChainLeg::AdapterSwap { dex, .. } => {
            if dex_kind(e.allow, dex) != Some(DexKind::Adapter) {
                return Err("E_BAD_DEX");
            }
            leg_info(e, &sent, false)?
        }
        ChainLeg::PlachSwap { dex, swaps, gas, .. } => {
            plach_swap_info(e, dex, swaps, U128(min), *gas, amount, layer1)?
        }
        // the quote asset it pays is not readable on chain (as a Chain's leg 1, `check_chain`): the planned one
        ChainLeg::ShardsSell { .. } => LegInfo { out: tout.to_string(), ..leg_info(e, &sent, false)? },
        ChainLeg::ShardsBuy { .. } => LegInfo { token_in: tin.to_string(), ..leg_info(e, &sent, true)? },
        ChainLeg::CurveBuy(_) | ChainLeg::CurveSell(_) => leg_info(e, &sent, false)?,
        // refused by `lower`
        ChainLeg::FtTransferCall { .. }
        | ChainLeg::PlachDepositNear { .. }
        | ChainLeg::IntentsFund { .. } => return Err(E_ROUTE_SHAPE),
    };
    if li.token_in != tin.as_str() || li.out != tout.as_str() || li.min_out != min {
        return Err(E_CHAIN_LEG);
    }
    Ok((sent, li))
}

/// §10 Q2 (ruled 2026-11-09): until sandbox row S6 has shown on the real Plach wasm that a Plach payout lands before
/// the after-view, a Plach leg never pays a middle (it may pay `token_out`). Lifting it = deleting this check.
fn plach_pays_mid(l: &RouteLeg) -> bool {
    matches!(l.leg, ChainLeg::PlachSwap { .. }) && l.to != 0
}

/// Each leg's planned minimum at the floor (§2.4): layer 1 its `min_out`; a share leg
/// `rate.min_for(floor(min_mid_from × bps / 10,000))`. Deterministic, so a callback recomputes it. Call it on a route
/// `check_route` accepted (a share's `from` is a middle).
pub fn min0(r: &RouteOp) -> Vec<u128> {
    let mids = mids_of(r);
    legs_of(r)
        .into_iter()
        .map(|(_, l)| match &l.input {
            LegIn::Exact { min_out, .. } => min_out.0,
            LegIn::Share { bps, rate } => {
                let m = mids[usize::from(l.from) - 1].1.min_mid.0;
                rate.min_for(mul_div(m, u128::from(*bps), BPS))
            }
        })
        .collect()
}

/// `check_route` (§3): the refusals in order, the first that applies is the error. Rule 16 (route orders) is a later
/// slice; each leg's own gas bounds are checked by rule 9 (`leg_info`), the route's total by rule 15 (§5.1).
pub fn check_route(e: &Env, r: &RouteOp) -> Result<RoutePlan, &'static str> {
    // 1
    if r.amount.0 == 0
        || r.min_final.0 == 0
        || r.token_in == r.token_out
        || &r.token_in == e.me
        || &r.token_out == e.me
    {
        return Err("E_BAD_OP");
    }
    // 2: one leg in all is a plain swap (one encoding per trade)
    let legs = legs_of(r);
    if r.layers.is_empty()
        || r.layers.iter().any(|l| l.legs.is_empty())
        || legs.len() > MAX_ROUTE_LEGS
        || legs.len() == 1
    {
        return Err(E_ROUTE_SHAPE);
    }
    // 3: at most 15 middles (each needs a producer and a consumer among the 16 legs; a u8 numbers them)
    let mids = mids_of(r);
    let n = mids.len();
    if r.layers.last().is_some_and(|l| !l.mids.is_empty())
        || n >= MAX_ROUTE_LEGS
        || legs.iter().any(|(_, l)| usize::from(l.from) > n || usize::from(l.to) > n)
    {
        return Err(E_ROUTE_SHAPE);
    }
    // 4
    for (i, (_, m)) in mids.iter().enumerate() {
        if &m.token == e.wrap {
            return Err(E_CHAIN_LEG);
        }
        if &m.token == e.me
            || m.token == r.token_in
            || m.token == r.token_out
            || mids[..i].iter().any(|(_, o)| o.token == m.token)
            || m.min_mid.0 == 0
            || m.min_mid.0 > m.max_mid.0
        {
            return Err(E_CHAIN_MID);
        }
    }
    // 5: the graph (§1.1)
    let layer_of = |i: u8| mids[usize::from(i) - 1].0;
    let mut produced = vec![false; n];
    let mut consumer: Vec<Option<usize>> = vec![None; n];
    for (k, l) in &legs {
        let from_ok = if *k == 0 { l.from == 0 } else { l.from != 0 && layer_of(l.from) < *k };
        if !from_ok || (l.to != 0 && layer_of(l.to) != *k) {
            return Err(E_ROUTE_SHAPE);
        }
        if l.to != 0 {
            produced[usize::from(l.to) - 1] = true;
        }
        if l.from != 0 {
            let c = &mut consumer[usize::from(l.from) - 1];
            if c.is_some_and(|c| c != *k) {
                return Err(E_ROUTE_SHAPE);
            }
            *c = Some(*k);
        }
    }
    if produced.contains(&false) || consumer.contains(&None) {
        return Err(E_ROUTE_SHAPE);
    }
    // 6
    let mut shares = vec![0u32; n];
    for (k, l) in &legs {
        match (&l.input, *k == 0) {
            (LegIn::Exact { .. }, true) => {}
            (LegIn::Share { bps, rate }, false) if *bps > 0 && rate.valid() => {
                shares[usize::from(l.from) - 1] += u32::from(*bps);
            }
            _ => return Err(E_ROUTE_SHARE),
        }
    }
    if shares.iter().any(|s| u128::from(*s) != BPS) {
        return Err(E_ROUTE_SHARE);
    }
    // 7
    let sum = legs.iter().try_fold(0u128, |s, (_, l)| match &l.input {
        LegIn::Exact { amount, .. } if amount.0 > 0 => s.checked_add(amount.0),
        LegIn::Exact { .. } => None,
        LegIn::Share { .. } => Some(s),
    });
    if sum != Some(r.amount.0) {
        return Err(E_ROUTE_AMOUNT);
    }
    // 8 - 11, leg by leg
    let tok = |i: u8, end: &'_ AccountId| {
        if i == 0 {
            end.clone()
        } else {
            mids[usize::from(i) - 1].1.token.clone()
        }
    };
    let mut infos: Vec<LegInfo> = Vec::with_capacity(legs.len());
    let wrap_asset = format!("nep141:{}", e.wrap);
    for (k, l) in &legs {
        if plach_pays_mid(l) {
            return Err(E_CHAIN_LEG);
        }
        if l.to == 0 {
            if let ChainLeg::PlachSwap { swaps, .. } = &l.leg {
                if swaps.last().is_some_and(|h| h.asset_out == wrap_asset) {
                    return Err(E_ROUTE_SHAPE);
                }
            }
        }
        let (amount, min) = match &l.input {
            LegIn::Exact { amount, min_out } => (amount.0, min_out.0),
            LegIn::Share { .. } => (1, 1),
        };
        let (_, li) =
            leg_of(e, &l.leg, *k == 0, &tok(l.from, &r.token_in), &tok(l.to, &r.token_out), amount, min)?;
        // 10 (V16-10): Kelytra and Nearrr trade through callback chains a route never runs
        // 11: only layer 1 attaches native NEAR (NL-08)
        if !chain_venue_ok(e.allow, &li.dex) || (*k > 0 && li.native_out > 1) {
            return Err(E_CHAIN_LEG);
        }
        infos.push(li);
    }
    // 11: at most one layer 1 leg settles on the measured liquid delta, and then no other leg attaches NEAR (a failed
    // deposit's refund would land in the same delta)
    let first = legs.iter().zip(&infos).filter(|((k, _), _)| *k == 0).map(|(_, li)| li);
    let measured = first.clone().filter(|li| li.measured.is_some()).count();
    let payable = first.filter(|li| li.measured.is_none() && li.native_out > 1).count();
    if measured > 1 || (measured == 1 && payable > 0) {
        return Err(E_ROUTE_SHAPE);
    }
    // 12 (NL-06 on the graph): a leg and a leg that consumes its output middle are never on one DEX contract
    for m in 1..=n as u8 {
        let on = |f: fn(&RouteLeg) -> u8| {
            legs.iter().zip(&infos).filter(move |((_, l), _)| f(l) == m).map(|(_, li)| &li.dex)
        };
        if on(|l| l.to).any(|p| on(|l| l.from).any(|c| c == p)) {
            return Err(E_CHAIN_SAME_DEX);
        }
    }
    // 13: every pool at most once; a leg passes through token_in, token_out or a middle only as its own from and to
    let ends: Vec<String> = [&r.token_in, &r.token_out]
        .into_iter()
        .chain(mids.iter().map(|(_, m)| &m.token))
        .map(|t| t.to_string())
        .collect();
    let mut pools: Vec<&String> = vec![];
    for ((_, l), li) in legs.iter().zip(&infos) {
        let own = [tok(l.from, &r.token_in).to_string(), tok(l.to, &r.token_out).to_string()];
        if li.hop_tokens.iter().any(|t| ends.contains(t) && !own.contains(t)) {
            return Err(E_CHAIN_OVERLAP);
        }
        // one pool at a time, so a pool twice inside one leg counts too
        for p in &li.pools {
            if pools.contains(&p) {
                return Err(E_CHAIN_OVERLAP);
            }
            pools.push(p);
        }
    }
    // 14: the signed numbers meet their own bounds at their own floor
    let min0 = min0(r);
    let into = |d: u8| {
        legs.iter().zip(&min0).filter(|((_, l), _)| l.to == d).fold(0u128, |s, (_, m)| s.saturating_add(*m))
    };
    for (i, (_, m)) in mids.iter().enumerate() {
        if into(i as u8 + 1) < m.min_mid.0 {
            return Err(E_CHAIN_MID);
        }
    }
    if into(0) < r.min_final.0 {
        return Err(E_CHAIN_MIN);
    }
    // 14b (C70-42 slice B L1, CTO ruling Q2): every leg plans a minimum of at least 1. A share leg's min⁰ is 0 when
    // min_mid × bps < 10,000; it would weigh 0 in `join`, and its flow alone would scale the route's bound to 0.
    if min0.contains(&0) {
        return Err(E_ROUTE_SHARE);
    }
    // 15 (B2): the route's total within the Chain's ceiling (the legs' own bounds: `leg_info`, rule 9)
    let gas = route_gas(r, &infos).filter(|g| *g <= MAX_CHAIN_GAS * TGAS).ok_or("E_GAS")?;
    Ok(RoutePlan { legs: infos, min0, gas })
}

/// §2.3 step 8: `credited` of a middle across its consumers' `bps` (summing to 10,000): each gets
/// floor(credited × bps / 10,000) and the remainder goes to the largest bps, the first such on a tie, so the amounts
/// sum to `credited` exactly. None when an amount is 0: the middle is held as `dust`.
pub fn split(credited: u128, bps: &[u16]) -> Option<Vec<u128>> {
    let mut out: Vec<u128> = bps.iter().map(|b| mul_div(credited, u128::from(*b), BPS)).collect();
    let big = (0..bps.len()).reduce(|m, i| if bps[i] > bps[m] { i } else { m })?;
    let rest = credited.saturating_sub(out.iter().fold(0u128, |s, x| s.saturating_add(*x)));
    out[big] = out[big].saturating_add(rest);
    (!out.contains(&0)).then_some(out)
}

/// §2.4: the fraction of a source at `src` (ONE for layer 1's `token_in`) that a leg carried on, having used `used` of
/// its `amount`: ⌈src × used / amount⌉, at most ONE (0 when the leg had no amount).
pub fn frac(src: u128, used: u128, amount: u128) -> u128 {
    super::mul_div_ceil(src, used.min(amount), amount).min(ONE)
}

/// §2.4: a destination's fraction from its producers `(φ_ℓ, min⁰_ℓ)`: Σ ⌈φ_ℓ × w_ℓ⌉ with w_ℓ = min⁰_ℓ / Σ min⁰, at
/// most ONE. Each term rounds up, so it is never below the exact share; the cap keeps a full flow's bound the user's.
/// Weights summing to 0 (rule 14b keeps a checked route off it) fail closed: ONE, the full bound, never 0 (L1).
pub fn join(parts: &[(u128, u128)]) -> u128 {
    let total = parts.iter().fold(0u128, |s, (_, w)| s.saturating_add(*w));
    if total == 0 {
        return ONE;
    }
    parts.iter().fold(0u128, |s, (phi, w)| s.saturating_add(super::mul_div_ceil(*phi, *w, total))).min(ONE)
}

/// §2.4: a user bound (`min_mid` or `min_final`, stated for the whole `amount`) scaled to the flow `phi`, rounded up.
pub fn scaled(bound: u128, phi: u128) -> u128 {
    super::mul_div_ceil(bound, phi, ONE)
}

/// The flow fractions of a route `check_route` accepted (§2.4).
#[derive(Clone, Debug, PartialEq)]
pub struct Flow {
    pub legs: Vec<u128>,
    pub mids: Vec<u128>,
    pub out: u128,
}

/// §2.4 over the whole graph, from what is known: `ran[ℓ]` = `(used, amount)` of each leg that ran (None: it did not,
/// φ 0), `held[m - 1]` = middle m is held (φ 0, so its consumers carry 0). `min0` = `min0(r)`, the planned weights.
pub fn flow(r: &RouteOp, min0: &[u128], ran: &[Option<(u128, u128)>], held: &[bool]) -> Flow {
    let legs = legs_of(r);
    let mut phi = vec![0u128; legs.len()];
    let mut mids = vec![0u128; held.len()];
    let into = |d: u8, phi: &[u128]| -> u128 {
        let parts: Vec<(u128, u128)> =
            legs.iter().enumerate().filter(|(_, (_, l))| l.to == d).map(|(i, _)| (phi[i], min0[i])).collect();
        join(&parts)
    };
    let into_l0_mid = |d: u8, phi: &[u128]| -> u128 {
        let phi_min0 = into(d, phi);
        let amt_parts: Vec<(u128, u128)> = legs
            .iter()
            .enumerate()
            .filter(|(_, (lk, l))| *lk == 0 && l.to == d)
            .map(|(i, (_, l))| {
                let w = match &l.input {
                    LegIn::Exact { amount, .. } => amount.0,
                    LegIn::Share { .. } => min0[i],
                };
                (phi[i], w)
            })
            .collect();
        if amt_parts.is_empty() {
            phi_min0
        } else {
            join(&amt_parts).max(phi_min0).min(ONE)
        }
    };
    let mut first = 0;
    for (k, layer) in r.layers.iter().enumerate() {
        for i in 0..layer.legs.len() {
            let (_, l) = legs[first + i];
            let src = if k == 0 { ONE } else { mids[usize::from(l.from) - 1] };
            phi[first + i] = ran[first + i].map_or(0, |(u, a)| frac(src, u, a));
        }
        first += layer.legs.len();
        for m in mids_of(r).iter().enumerate().filter(|(_, (lk, _))| *lk == k).map(|(m, _)| m) {
            mids[m] = if held[m] {
                0
            } else if k == 0 {
                into_l0_mid(m as u8 + 1, &phi)
            } else {
                into(m as u8 + 1, &phi)
            };
        }
    }
    let out = into(0, &phi);
    Flow { legs: phi, mids, out }
}

pub(crate) fn wide_ge(r: ChainRate, floor: ChainRate) -> bool {
    super::rebase::wide(r.out.0, floor.per.0) >= super::rebase::wide(floor.out.0, r.per.0)
}

/// Optional `route` field of `place_order`'s JSON arguments (mutually exclusive with `via`).
pub fn parse_route_in(b: &[u8]) -> Option<RouteClassIn> {
    if b == b"null" {
        return None;
    }
    Some(
        near_sdk::serde_json::from_slice::<RouteClassIn>(b)
            .unwrap_or_else(|_| near_sdk::env::panic_str("E_BAD_ORDER")),
    )
}

/// Hard cap on stored `RouteClass` edges (UNR-E-31: bounds storage staking & `get_orders` gas).
pub const MAX_ROUTE_EDGES: usize = MAX_ROUTE_LEGS * 2;

/// `place_order(route)` & `update_order(route_*)`: validate middles, edge DAG shape, edge venue sets
/// (`Use::order(true)`, `chain_venue_ok`), same-DEX prevention, rates (valid & required on every edge,
/// UNR-E-01), edge count/duplicate caps (UNR-E-31), and compute the deduplicated union `<= MAX_ORDER_DEXES`
/// for `Order.dexes`.
pub fn check_route_class(
    rc: &RouteClassIn,
    token_in: &AccountId,
    token_out: &AccountId,
    dexes: &[AccountId],
    allow: &dyn venues::Table,
    wrap: &AccountId,
    me: &AccountId,
) -> Result<Vec<AccountId>, &'static str> {
    if token_in == token_out || token_in == me || token_out == me {
        return Err("E_BAD_ORDER");
    }
    if rc.mids.is_empty()
        || rc.mids.last().is_some_and(|l| !l.is_empty())
        || rc.edges.is_empty()
        || rc.edges.len() > MAX_ROUTE_EDGES
    {
        return Err(E_ROUTE_SHAPE);
    }
    let flat: Vec<(usize, &RouteMid)> =
        rc.mids.iter().enumerate().flat_map(|(k, ms)| ms.iter().map(move |m| (k, m))).collect();
    let n = flat.len();
    if n >= MAX_ROUTE_LEGS {
        return Err(E_ROUTE_SHAPE);
    }
    for (i, (_, m)) in flat.iter().enumerate() {
        if &m.token == wrap {
            return Err(E_CHAIN_LEG);
        }
        if &m.token == me
            || &m.token == token_in
            || &m.token == token_out
            || flat[..i].iter().any(|(_, o)| o.token == m.token)
            || m.min_mid.0 == 0
            || m.min_mid.0 > m.max_mid.0
        {
            return Err(E_CHAIN_MID);
        }
    }
    let layers = rc.mids.len();
    let layer_of = |i: u8| flat[usize::from(i) - 1].0;
    let mut produced = vec![false; n];
    let mut consumer: Vec<Option<usize>> = vec![None; n];
    let mut has_layer = vec![false; layers];
    let mut union: Vec<AccountId> = vec![];
    let mut seen_edges: Vec<(u8, u8, u8, u8, Option<ChainRate>)> = Vec::with_capacity(rc.edges.len());
    for e in &rc.edges {
        let k = usize::from(e.layer);
        if k >= layers || usize::from(e.from) > n || usize::from(e.to) > n {
            return Err(E_ROUTE_SHAPE);
        }
        has_layer[k] = true;
        let from_ok = if k == 0 { e.from == 0 } else { e.from != 0 && layer_of(e.from) < k };
        if !from_ok || (e.to != 0 && layer_of(e.to) != k) {
            return Err(E_ROUTE_SHAPE);
        }
        if e.venues.is_empty() {
            return Err("E_BAD_ORDER");
        }
        // UNR-E-01: every RouteEdge (including layer 0) must carry a valid per-unit rate floor.
        if !e.rate.is_some_and(|r| r.valid()) {
            return Err("E_BAD_ORDER");
        }
        let mut mask = 0u8;
        for v in &e.venues {
            if !dexes.contains(v) {
                return Err("E_BAD_ORDER");
            }
            if !chain_venue_ok(allow, v) {
                return Err(E_CHAIN_LEG);
            }
            let idx = match union.iter().position(|u| u == v) {
                Some(i) => i,
                None => {
                    if union.len() >= crate::MAX_ORDER_DEXES {
                        return Err("E_BAD_ORDER");
                    }
                    union.push(v.clone());
                    union.len() - 1
                }
            };
            mask |= 1u8 << idx;
        }
        // UNR-E-31: reject duplicate (layer, from, to, venues_mask, rate) edges.
        let key = (e.layer, e.from, e.to, mask, e.rate);
        if seen_edges.contains(&key) {
            return Err(E_ROUTE_SHAPE);
        }
        seen_edges.push(key);
        if e.to != 0 {
            produced[usize::from(e.to) - 1] = true;
        }
        if e.from != 0 {
            let c = &mut consumer[usize::from(e.from) - 1];
            if c.is_some_and(|prev| prev != k) {
                return Err(E_ROUTE_SHAPE);
            }
            *c = Some(k);
        }
    }
    if has_layer.contains(&false) || produced.contains(&false) || consumer.contains(&None) {
        return Err(E_ROUTE_SHAPE);
    }
    if union.is_empty() || union.len() > crate::MAX_ORDER_DEXES {
        return Err("E_BAD_ORDER");
    }
    // §6.2: no DEX forced on both ends of any middle (there must be at least one pair a != b across producer & consumer unions).
    for m in 1..=n as u8 {
        let prod: Vec<&AccountId> =
            rc.edges.iter().filter(|e| e.to == m).flat_map(|e| e.venues.iter()).collect();
        let cons: Vec<&AccountId> =
            rc.edges.iter().filter(|e| e.from == m).flat_map(|e| e.venues.iter()).collect();
        if !prod.iter().any(|p| cons.iter().any(|c| *p != *c)) {
            return Err(E_CHAIN_SAME_DEX);
        }
    }
    Ok(union)
}

/// §6.2: verify a fired `Op::Route` against its stored `RouteClass` (`ro` + id) and return each leg's
/// matched stored rate floor (for re-check before dispatch in `on_route_layer`).
pub fn check_route_order(
    o: &crate::Order,
    ro: Option<&RouteClass>,
    r: &RouteOp,
    p: &RoutePlan,
) -> Result<Vec<Option<ChainRate>>, &'static str> {
    let rc = ro.ok_or(super::E_ORDER_MISMATCH)?.v1();
    if r.token_in != o.token_in
        || r.amount != o.amount_in
        || r.token_out != o.token_out
        || r.layers.len() != rc.mids.len()
    {
        return Err(super::E_ORDER_MISMATCH);
    }
    if r.min_final.0 < o.min_out.0 {
        return Err("E_ORDER_MIN_OUT");
    }
    for (rl, sl) in r.layers.iter().zip(&rc.mids) {
        if rl.mids.len() != sl.len() {
            return Err(super::E_ORDER_MISMATCH);
        }
        for (rm, sm) in rl.mids.iter().zip(sl) {
            if rm.token != sm.token {
                return Err(super::E_ORDER_MISMATCH);
            }
            if rm.min_mid.0 < sm.min_mid.0 || rm.max_mid.0 > sm.max_mid.0 {
                return Err(super::E_ORDER_MID);
            }
        }
    }
    // V16-01: sum of layer-1 producers' minimums into each layer-1 middle >= stored min_mid.
    for (i, sm) in rc.mids[0].iter().enumerate() {
        let mid_id = (i + 1) as u8;
        let l1_sum = r.layers[0]
            .legs
            .iter()
            .filter(|l| l.to == mid_id)
            .fold(0u128, |s, l| match &l.input {
                LegIn::Exact { min_out, .. } => s.saturating_add(min_out.0),
                LegIn::Share { .. } => s,
            });
        if l1_sum < sm.min_mid.0 {
            return Err(super::E_ORDER_MID);
        }
    }
    let legs = legs_of(r);
    let mut rates = Vec::with_capacity(legs.len());
    for ((k, l), li) in legs.iter().zip(&p.legs) {
        let matching: Vec<&StoredEdge> = rc
            .edges
            .iter()
            .filter(|se| {
                usize::from(se.layer) == *k
                    && se.from == l.from
                    && se.to == l.to
                    && o.dexes
                        .iter()
                        .position(|d| d == &li.dex)
                        .is_some_and(|idx| idx < crate::MAX_ORDER_DEXES && (se.venues & (1u8 << idx)) != 0)
            })
            .collect();
        if matching.is_empty() {
            return Err(super::E_ORDER_MISMATCH);
        }
        // UNR-E-01: every fired leg (both Layer 0 Exact and Layer k>=1 Share) must match a stored
        // edge carrying a valid per-unit rate floor and satisfy that floor individually.
        match &l.input {
            LegIn::Exact { amount, min_out } => {
                let matched = matching
                    .iter()
                    .find(|se| se.rate.is_some_and(|f| min_out.0 >= f.min_for(amount.0)))
                    .ok_or(super::E_ORDER_MID)?;
                rates.push(matched.rate);
            }
            LegIn::Share { rate, .. } => {
                let matched = matching
                    .iter()
                    .find(|se| se.rate.is_some_and(|f| wide_ge(*rate, f)))
                    .ok_or(super::E_ORDER_MID)?;
                rates.push(matched.rate);
            }
        }
    }
    Ok(rates)
}

/// MS6: the targets of the storage pre-calls planned by any curve legs inside `r`.
pub fn route_pre_calls(e: &Env, r: &RouteOp) -> Vec<AccountId> {
    let mut out = vec![];
    for (_, l) in legs_of(r) {
        if let ChainLeg::CurveBuy(t) | ChainLeg::CurveSell(t) = &l.leg {
            let (amount, min_out) = match &l.input {
                LegIn::Exact { amount, min_out } => (*amount, *min_out),
                LegIn::Share { .. } => (U128(1), U128(1)),
            };
            let probe = CurveTrade { amount, min_out, ..t.clone() };
            if let Ok(p) = venues::plan(e.allow, matches!(l.leg, ChainLeg::CurveBuy(_)), &probe, &super::ctx(e)) {
                let trade = p.calls.last().map(|x| x.receiver.clone());
                out.extend(
                    p.calls
                        .into_iter()
                        .filter(|x| x.method == "storage_deposit" && Some(&x.receiver) != trade.as_ref())
                        .map(|x| x.receiver),
                );
            }
        }
    }
    out
}
