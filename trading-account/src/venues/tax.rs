//! v1.6 taxed tokens on DEXes (V-TAX, measured on the real mainnet code + state, 2026-10-01).
//!
//! Some launchpad templates tax token TRANSFERS, and the tax is taken AFTER the DEX has checked
//! its `min_amount_out`, so a DEX buy delivers `min_out x (1 - tax)`. Measured with the DEX
//! account paying out by `ft_transfer` (what a swap payout is):
//! - nearly.trade taxed template (`*.nearlytrade.near`, `get_tax`): -100 bps (ribbit-2);
//! - NearPaid (`*.nearpaid.near`, `tax_info`): -100 bps (pkat-3e6b47);
//! - Nucleus Broker (`*.nucleusbroker.near`, `get_tax` = [bps, pair, ..]): -699 bps
//!   (nucleus-e27af8); its SELL side charges the sender +7% on top instead;
//! - Nearrr graduated tokens (`*.nearrr-fun.near`, `tax_state`): -149 bps for Tax 50 (50 + 100
//!   platform); `Standard` -50.
//!
//! A 24/7 order fire whose output is one of these tokens is GATED: the token's own tax view is
//! read on chain first (a view + `on_tax_gate`, inside the same execute_order transaction), and the
//! swap is sent only if its guaranteed output covers the stored floor after the tax:
//! `parsed min_out >= ceil(order.min_out x 10000 / (10000 - tax))`. Otherwise (or on an unknown
//! shape, a view result over 16 KiB (R2-06), or a tax above 11%) the fire settles as a failed swap: nothing moved, the order reopens
//! (`tax_gate_refused` event). Device `execute` is not gated (the client sizes the msg from the
//! tax; DR-1), and neither are sells: their NEAR output is untaxed and checked by the DEX.
//!
//! The rate applied is the token's buy-side rate on the DEX the fire uses: nearly.trade and nucleus
//! tax only transfers with their listed pair(s) (0 on another DEX, as the client's `readTokenTax`
//! scopes it, 7aa6f199); NearPaid and Nearrr tax every transfer.
use crate::*;
use near_sdk::serde_json;

/// Max total tax a gated fire accepts (the Nearrr bound; nearly / NearPaid / nucleus seen <= 7%).
pub const MAX_TAX_BPS: u128 = 1_100;
pub const GAS_TAX_VIEW: u64 = 5;
/// Static gas of `on_tax_gate` itself (parse + schedule), on top of what it forwards. Card queue-contract, gas-fit:
/// the 30% rule at the ceiling (1,024 orders, 256 seen ids, loading at 2 MB): its own burn there was 6.721 TGas
/// (6.721 / 0.7 = 9.6 -> 10; it was 8, 16% unburnt). WP5b Q-E (a budget below 2x its measured burn is raised,
/// docs/contracts/ta-170-config-pages.md:508-509): 10 -> 15, 2x `on_tax_gate_chain`'s 7.049 TGas with loading at
/// 2.0 MB (tests/tests/v170_wp5b_rows.rs `wp5b_flatness`, the tax-gated Chain fire, 24 Nov 2026; `on_tax_gate` 4.778;
/// the same fresh, at Typical and at the Q4 ceiling). WP5b max inputs (CTO 25 Nov 13:38Z, the max-input worst at most
/// half the budget): 15 -> 19, 2x `on_tax_gate_chain`'s 9.111 TGas at 2.0 MB with 1,024 orders, 1,023 pending.
pub const GAS_TAX_GATE_CB: u64 = 19;
/// What a gate adds to an op's gas budget: the view, the gate callback, and two action fees.
pub const GATE_EXTRA_TGAS: u64 = GAS_TAX_VIEW + GAS_TAX_GATE_CB + 2 * GAS_PER_ACTION;

#[near(serializers = [borsh, json])]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaxKind {
    /// `*.nearlytrade.near`: `get_tax` -> {"tax":{"buy_bps","sell_bps","pairs",..}}; the untaxed
    /// templates have no `get_tax` (MethodNotFound): a failed view reads as 0 (R2-06: accepted
    /// risk, docs/venues-hooks.md "Taxed tokens").
    Nearly,
    /// `*.nearpaid.near`: `tax_info` -> {"buy_bps","sell_bps",..}; null = refused, a failed view = 0 (R2-06).
    NearPaid,
    /// `*.nucleusbroker.near`: `get_tax` -> [bps, pair, [[recipient, share]]].
    Nucleus,
    /// `*.nearrr-fun.near`: `tax_state` -> {"mode","buy_tax_bps",..} (venues/factory.rs); the
    /// untaxed first template has no `tax_state`: a failed view reads as 0 (R2-06: accepted risk).
    Nearrr,
}

/// Taxed-template factories (mainnet ids). A token is taxed-template when it is exactly one label
/// under one of them (only the factory can create such an account).
pub const TAXED_FACTORIES: [(&str, TaxKind); 4] = [
    ("nearlytrade.near", TaxKind::Nearly),
    ("nearpaid.near", TaxKind::NearPaid),
    ("nucleusbroker.near", TaxKind::Nucleus),
    ("nearrr-fun.near", TaxKind::Nearrr),
];

pub fn taxed_kind(token: &str) -> Option<TaxKind> {
    // any depth under the factory (as the client's readTokenTax): a deeper account can only be
    // made by a token, and is checked rather than trusted
    let t: AccountId = token.parse().ok()?;
    TAXED_FACTORIES.iter().find_map(|(f, k)| t.as_str().strip_suffix(f)?.ends_with('.').then_some(*k))
}

/// v1.7 (WP5 5d): `token`'s template in an effective taxed list `(suffix, view kind code, view gas
/// TGas)` (plan §3.5 `taxed`: compiled + applied + the overlay's additions, view gas the max where
/// they overlap), matched at any depth as `taxed_kind`. Ok(None) = untaxed; Err(E_TAX_AMBIGUOUS) =
/// templates of two view kinds name it (both checks would be needed, checklist rule 15).
pub const E_TAX_AMBIGUOUS: &str = "E_TAX_AMBIGUOUS";

pub fn taxed_in(token: &str, list: &[(String, u8, u8)]) -> Result<Option<(TaxKind, u64)>, &'static str> {
    let Ok(t) = token.parse::<AccountId>() else { return Ok(None) };
    let mut hit: Option<(u8, u8)> = None;
    for (suffix, kind, gas) in list.iter() {
        if !t.as_str().strip_suffix(suffix.as_str()).is_some_and(|x| x.ends_with('.')) {
            continue;
        }
        hit = match hit {
            None => Some((*kind, *gas)),
            Some((k, g)) if k == *kind => Some((k, g.max(*gas))),
            Some(_) => return Err(E_TAX_AMBIGUOUS),
        };
    }
    Ok(hit.and_then(|(k, g)| crate::platform::model::tax_kind_of(k).map(|kind| (kind, u64::from(g)))))
}

pub fn view_method(k: TaxKind) -> &'static str {
    match k {
        TaxKind::Nearly | TaxKind::Nucleus => "get_tax",
        TaxKind::NearPaid => "tax_info",
        TaxKind::Nearrr => "tax_state",
    }
}

/// The buy-side tax in bps on `dex` from the view result (`None` = the view failed). `None`
/// returned = refuse: unreadable, an unknown shape or mode, or the buy OR sell rate above
/// MAX_TAX_BPS (as the client's readTokenTax). Measured on the real code (venues_tax_probe):
/// every family takes the buy tax from the RECEIVER of the pool's payout (nucleus too: -699 bps;
/// its sells instead charge the sender on top), Nearrr `Standard` included (-50 bps on DCL).
pub fn tax_bps(k: TaxKind, view: Option<&[u8]>, dex: &str) -> Option<u128> {
    tax_bps_any(k, view, dex, false)
}

pub fn tax_bps_any(k: TaxKind, view: Option<&[u8]>, dex: &str, any_pair: bool) -> Option<u128> {
    let max = MAX_TAX_BPS;
    rates(k, view, dex, any_pair).filter(|(buy, sell)| *buy <= max && *sell <= max).map(|(buy, _)| buy)
}

/// v1.7 (WP1, X-13): the view's (buy, sell) rates on `dex` before the MAX_TAX_BPS check; None = the
/// view can't be read (an unknown shape or mode). When `any_pair` is true (UNR-E-13: Adapter venue
/// routing through an arbitrary downstream DEX), any non-exempt pair on `Nearly` or any non-empty
/// pair on `Nucleus` activates the buy tax.
fn rates(k: TaxKind, view: Option<&[u8]>, dex: &str, any_pair: bool) -> Option<(u128, u128)> {
    #[derive(near_sdk::serde::Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Rates {
        buy_bps: u16,
        sell_bps: u16,
    }
    #[derive(near_sdk::serde::Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct NearlyRates {
        buy_bps: u16,
        sell_bps: u16,
        pairs: Vec<String>,
        #[serde(default)]
        exempt: Vec<String>,
    }
    #[derive(near_sdk::serde::Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct NearlyTax {
        tax: Option<NearlyRates>,
    }
    Some(match (k, view) {
        // a failed view receipt = 0 for every family (owner rule 2026-10-01, = the client): the
        // untaxed nearly (5qScjXG9, B6EjqsNJ) and Nearrr (GtS8LEn8) templates export no tax view.
        // A contract can't tell that from a panic / out of gas; the taxed templates' views can't
        // fail (bounded, immutable: docs/venues-hooks.md "Taxed tokens" R2-06, accepted risk)
        (_, None) => (0, 0),
        (TaxKind::Nearly, Some(b)) => {
            // `tax: null` = untaxed (as the client, 718dabfd)
            let Some(t) = serde_json::from_slice::<NearlyTax>(b).ok()?.tax else {
                return Some((0, 0));
            };
            let on = if any_pair {
                t.pairs.iter().any(|p| !t.exempt.iter().any(|x| x == p))
            } else {
                t.pairs.iter().any(|p| p == dex) && !t.exempt.iter().any(|x| x == dex)
            };
            (if on { u128::from(t.buy_bps) } else { 0 }, u128::from(t.sell_bps))
        }
        (TaxKind::NearPaid, Some(b)) => {
            let r = serde_json::from_slice::<Rates>(b).ok()?;
            (r.buy_bps.into(), r.sell_bps.into())
        }
        (TaxKind::Nucleus, Some(b)) => {
            use near_sdk::serde::de::{IgnoredAny, SeqAccess, Visitor};
            use near_sdk::serde::{Deserialize, Deserializer};
            struct NucleusReply(u16, String);
            impl<'de> Deserialize<'de> for NucleusReply {
                fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                    struct V;
                    impl<'de> Visitor<'de> for V {
                        type Value = NucleusReply;
                        fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                            f.write_str("nucleus tax array")
                        }
                        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<NucleusReply, A::Error> {
                            let bps: u16 = seq
                                .next_element()?
                                .ok_or_else(|| near_sdk::serde::de::Error::invalid_length(0, &self))?;
                            let pair: String = seq
                                .next_element()?
                                .ok_or_else(|| near_sdk::serde::de::Error::invalid_length(1, &self))?;
                            while seq.next_element::<IgnoredAny>()?.is_some() {}
                            Ok(NucleusReply(bps, pair))
                        }
                    }
                    d.deserialize_seq(V)
                }
            }
            let NucleusReply(bps_u16, pair) = serde_json::from_slice::<NucleusReply>(b).ok()?;
            let bps = u128::from(bps_u16);
            let on = if any_pair { !pair.is_empty() } else { pair == dex };
            (if on { bps } else { 0 }, bps)
        }
        (TaxKind::Nearrr, Some(b)) => {
            #[derive(near_sdk::serde::Deserialize)]
            #[serde(crate = "near_sdk::serde")]
            struct St {
                mode: String,
                sell_tax_bps: u16,
            }
            let st = serde_json::from_slice::<St>(b).ok()?;
            let sell = match st.mode.as_str() {
                "Standard" => venues::factory::NEARRR_STANDARD_TAX_BPS,
                "Tax" => u128::from(st.sell_tax_bps) + venues::factory::NEARRR_PLATFORM_TAX_BPS,
                // an unknown mode can't be read (nearrr_tax_bps refuses it too)
                _ => return None,
            };
            // the buy side (and an unknown mode -> None) as the curve path reads it; a buy over the
            // pad's maximum reads as over MAX_TAX_BPS
            (venues::factory::nearrr_tax_bps(b).unwrap_or(u128::MAX), sell)
        }
    })
}

/// ceil(floor x 10000 / (10000 - tax)): the least pre-tax output that delivers `floor`.
pub fn pre_tax_min(floor: u128, tax: u128) -> Option<u128> {
    if tax > MAX_TAX_BPS {
        return None;
    }
    let keep = 10_000 - tax;
    if floor > crate::policy::mul_div(u128::MAX, keep, 10_000) {
        return None;
    }
    let q = crate::policy::mul_div(floor, 10_000, keep);
    // (floor x 10000) mod keep, without overflow
    let rem = (floor % keep) * 10_000 % keep;
    if rem == 0 {
        Some(q)
    } else {
        q.checked_add(1)
    }
}

/// A gated fire: the output token, its kind, the stored floor and the swap's guaranteed output.
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq)]
pub struct Gate {
    pub token: AccountId,
    /// The DEX the fire swaps on (pair-scoped taxes).
    pub dex: String,
    pub kind: TaxKind,
    pub floor: U128,
    pub min_out: U128,
    /// A gated Chain's native outflow (leg 1's NEAR deposit), re-checked against the reserve
    /// before the Chain starts; 0 elsewhere (on_tax_gate re-checks its call's own deposit).
    #[serde(default)]
    pub native_out: U128,
    /// v1.7 (WP5 5d): the view's gas, the template's effective `view_gas_tgas` (absent = 1.6.0's
    /// GAS_TAX_VIEW); read only where the view is scheduled.
    #[serde(default = "default_view_gas")]
    pub view_gas_tgas: u64,
    /// v1.7 (UNR-E-13): true when an Adapter venue delivers the taxed output token, so pair-scoped
    /// buy taxes (`Nearly`, `Nucleus`) apply conservatively whenever any non-exempt pair is active.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub any_pair: bool,
}

fn default_view_gas() -> u64 {
    GAS_TAX_VIEW
}

/// What a gate adds to an op's gas budget: its view, the gate callback, and two action fees.
pub fn gate_extra(g: &Gate) -> u64 {
    g.view_gas_tgas + GAS_TAX_GATE_CB + 2 * GAS_PER_ACTION
}

/// For an order fire whose output `out` is a taxed-template token: its gate. None = not taxed.
pub fn gate_for(out: &str, dex: &str, floor: u128, min_out: u128) -> Option<Gate> {
    let kind = taxed_kind(out)?;
    gate_of(out, dex, floor, min_out, kind, GAS_TAX_VIEW)
}

/// v1.7 (WP5 5d): `gate_for` over the effective taxed list (`taxed_in`). Err: two view kinds.
pub fn gate_in(
    out: &str,
    dex: &str,
    floor: u128,
    min_out: u128,
    list: &[(String, u8, u8)],
) -> Result<Option<Gate>, &'static str> {
    Ok(taxed_in(out, list)?.and_then(|(kind, gas)| gate_of(out, dex, floor, min_out, kind, gas)))
}

fn gate_of(out: &str, dex: &str, floor: u128, min_out: u128, kind: TaxKind, view_gas: u64) -> Option<Gate> {
    Some(Gate {
        token: out.parse().ok()?,
        dex: dex.to_string(),
        kind,
        floor: U128(floor),
        min_out: U128(min_out),
        native_out: U128(0),
        view_gas_tgas: view_gas,
        any_pair: false,
    })
}

/// Max tax-view result read (R2-06): a longer result is refused, never read as "no view".
pub const MAX_VIEW_LEN: usize = 16_384;

/// The view's outcome (R2-06): `Ok(Some)` = a result, `Ok(None)` = the receipt failed (method
/// missing, a panic or out of gas), `Err(None)` = a result over MAX_VIEW_LEN: refused, as `passes`
/// refuses an unreadable view.
pub fn read_view() -> Result<Option<Vec<u8>>, Option<u128>> {
    match env::promise_result_checked(0, MAX_VIEW_LEN) {
        Ok(b) => Ok(Some(b)),
        Err(near_sdk::PromiseError::Failed) => Ok(None),
        Err(_) => Err(None),
    }
}

/// The gate passes: the swap's guaranteed output still covers the floor after the tax.
/// `view` None = the view receipt failed: 0 (R2-06).
pub fn passes(g: &Gate, view: Option<&[u8]>) -> Result<u128, Option<u128>> {
    let tax = tax_bps_any(g.kind, view, &g.dex, g.any_pair).ok_or(None)?;
    match pre_tax_min(g.floor.0, tax) {
        Some(need) if g.min_out.0 >= need => Ok(tax),
        _ => Err(Some(tax)),
    }
}

/// The swap call a gate forwards (what `run` would have scheduled).
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq)]
pub struct GatedCall {
    pub receiver: AccountId,
    pub method: String,
    pub args: String,
    pub deposit: U128,
    pub gas: U64,
}

/// Schedules the gate's view, after `after` (the swap receiver's earlier batch, e.g. a NearDeposit
/// on wrap, so the forwarded swap can't overtake it). Returns the view promise.
pub fn schedule_view(g: &Gate, after: Option<near_sdk::PromiseIndex>) -> near_sdk::PromiseIndex {
    let (m, gas) = (view_method(g.kind), Gas::from_tgas(g.view_gas_tgas));
    match after {
        Some(i) => env::promise_then(i, g.token.clone(), m, b"{}", NearToken::from_yoctonear(0), gas),
        None => env::promise_create(g.token.clone(), m, b"{}", NearToken::from_yoctonear(0), gas),
    }
}

/// The callback `run` attaches to the view: (method, args, static TGas).
pub fn callback(g: &Gate, call: &GatedCall, settle_json: &str) -> (&'static str, String, u64) {
    let args = format!(
        "{{\"settle\":{},\"gate\":{},\"call\":{}}}",
        settle_json,
        serde_json::to_string(g).unwrap_or_else(|_| env::panic_str("E_JSON")),
        serde_json::to_string(call).unwrap_or_else(|_| env::panic_str("E_JSON"))
    );
    let fwd = call.gas.0 / TGAS;
    ("on_tax_gate", args, GAS_TAX_GATE_CB + fwd + GAS_CALLBACK + 2 * GAS_PER_ACTION)
}

/// `tax_gate_refused{client_order_id, token, tax_bps, floor, min_out, reason}`. v1.7 (WP1, X-13):
/// `reason` = `tax` (the tax leaves the swap under the floor), `unreadable` (the view's result can't
/// be read), `reserve` (the native deposit no longer fits the reserve) or `q_busy` (the input is
/// locked by a route or a Nearrr buy), so a reserve race never reads as a tax refusal. WP0 (wp3's
/// Chain): `input_busy`, a gated Chain whose leg-1 input (not wNEAR) got locked since the execute;
/// `q_busy` stays its Q's.
fn refused(settle: &SettleArgs, g: &Gate, tax: Option<u128>, reason: &str) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"tax_gate_refused\",\"data\":{{\"client_order_id\":{},\"token\":\"{}\",\"tax_bps\":{},\"floor\":\"{}\",\"min_out\":\"{}\",\"reason\":\"{reason}\"}}}}",
        serde_json::to_string(&settle.client_order_id).unwrap_or_default(),
        g.token,
        tax.map_or("null".to_string(), |x| x.to_string()),
        g.floor.0,
        g.min_out.0
    ));
}

/// X-13: a failed gate's reason: `tax` (a rate that leaves the swap under the floor, or above
/// MAX_TAX_BPS), else `unreadable` (a result over the size bound, or a shape or mode it can't read).
fn gate_reason(g: &Gate, view: &Result<Option<Vec<u8>>, Option<u128>>, tax: Option<u128>) -> &'static str {
    match (tax, view) {
        (Some(_), _) => "tax",
        (None, Ok(v)) if rates(g.kind, v.as_deref(), &g.dex, g.any_pair).is_some() => "tax",
        _ => "unreadable",
    }
}

/// A gated Chain order fire: the output's tax view, then `on_tax_gate_chain` starts the Chain as
/// `run` would have (its own lock, views and callbacks). `start` = the Chain's start budget
/// (`TradingAccount::budgets`).
/// `venues` (v1.7, WP5 5e): the legs' rows the dispatch resolved, frozen for the Chain.
/// `skip` (v1.7, WP1, MS6): the legs' storage pre-calls the fire dropped, carried to the Chain.
pub fn gate_chain(
    g: &Gate,
    c: crate::chain::Chain,
    start: u64,
    settle_json: &str,
    rid: &str,
    venues: &[super::Frozen],
    skip: &[AccountId],
) {
    let gas = start + crate::chain::GAS_CHAIN_VIEW + GAS_TAX_GATE_CB + 2 * GAS_PER_ACTION;
    let args = format!(
        "{{\"settle\":{},\"gate\":{},\"chain\":{},\"rid\":{},\"venues\":{}}}",
        settle_json,
        serde_json::to_string(g).unwrap_or_else(|_| env::panic_str("E_JSON")),
        serde_json::to_string(&c).unwrap_or_else(|_| env::panic_str("E_JSON")),
        serde_json::to_string(rid).unwrap_or_else(|_| env::panic_str("E_JSON")),
        serde_json::to_string(venues).unwrap_or_else(|_| env::panic_str("E_JSON"))
    );
    let args = crate::chain::exec::with_field(args, "skip", (!skip.is_empty()).then_some(&skip));
    let v = schedule_view(g, None);
    env::promise_then(
        v,
        env::current_account_id(),
        "on_tax_gate_chain",
        args.as_bytes(),
        NearToken::from_yoctonear(0),
        Gas::from_tgas(gas),
    );
}

/// Budget of a gated Chain in `run` at the compiled view: what `gate_chain` adds on top of the Chain's own gas
/// (check_chain's rule 6, at the fire, for a compiled template; the binding check is `run`'s, lib.rs, at the
/// applied template's `gate_extra`).
pub const GATE_CHAIN_EXTRA_TGAS: u64 = GATE_EXTRA_TGAS;

// A gated Chain order can always fire: V16-10 (`chain::check_via_venues`) already refuses the
// heavy callback-chain venues (Kelytra, Nearrr) as legs at place_order, and every remaining leg
// kind declares >= 20 TGas (a Shards sell 20 + GAS_SHARDS_Q_WITHDRAW 50), so the smallest gated
// Chain at the largest view gas is at most 70 + 20 + CHAIN_OVERHEAD_TGAS 86 + 49 = 225 <= MAX_CHAIN_GAS 940
// (chain/tests.rs `gated_chain_orders_always_have_room`).
fn passes_multi(g: &Gate, extra: &[String], view: Option<&[u8]>) -> Result<u128, Option<u128>> {
    let mut tax = tax_bps_any(g.kind, view, &g.dex, g.any_pair).ok_or(None)?;
    for d in extra {
        tax = tax.max(tax_bps_any(g.kind, view, d, g.any_pair).ok_or(None)?);
    }
    match pre_tax_min(g.floor.0, tax) {
        Some(need) if g.min_out.0 >= need => Ok(tax),
        _ => Err(Some(tax)),
    }
}

fn gate_reason_multi(
    g: &Gate,
    extra: &[String],
    view: &Result<Option<Vec<u8>>, Option<u128>>,
    tax: Option<u128>,
) -> &'static str {
    match (tax, view) {
        (Some(_), _) => "tax",
        (None, Ok(v))
            if std::iter::once(g.dex.as_str())
                .chain(extra.iter().map(|s| s.as_str()))
                .all(|d| rates(g.kind, v.as_deref(), d, g.any_pair).is_some()) =>
        {
            "tax"
        }
        _ => "unreadable",
    }
}

/// A gated Route order fire (`RouteGateArgs` encoded as Borsh): reads the output's tax view, then
/// `on_tax_gate_route` starts `dispatch_route` if tax, reserve, locks, and live layer-0 venues pass.
#[near(serializers = [borsh])]
pub struct RouteGateArgs {
    pub settle: String,
    pub gate: Gate,
    pub extra_dexes: Vec<String>,
    pub route: crate::chain::route::RouteOp,
    pub rid: String,
    pub venues: Vec<super::Frozen>,
    pub skip: Vec<AccountId>,
    pub base: U128,
    pub u1_tail: U64,
    pub lg: Vec<u64>,
    pub rates: Vec<Option<crate::chain::ChainRate>>,
    pub rebases: u64,
    pub l0_dexes: Vec<String>,
}

pub fn gate_route(args: &RouteGateArgs, dispatch_gas: u64) {
    let cb_gas = (GAS_TAX_GATE_CB + 2 * GAS_PER_ACTION) * TGAS + dispatch_gas;
    let raw = near_sdk::borsh::to_vec(args).unwrap_or_else(|_| fail("E_STATE"));
    let v = schedule_view(&args.gate, None);
    env::promise_then(
        v,
        env::current_account_id(),
        "on_tax_gate_route",
        &raw,
        NearToken::from_yoctonear(0),
        Gas::from_gas(cb_gas),
    );
}

#[near]
impl TradingAccount {
    /// v1.6 (taxed tokens): step 2 of a gated Chain order fire. Pass: the Chain starts. Refuse: a
    /// failed swap (nothing moved, the order reopens), `tax_gate_refused`. `venues` (v1.7, WP5 5e):
    /// the legs' rows the dispatch resolved; absent in a 1.6.0 receipt (the base table).
    #[private]
    pub fn on_tax_gate_chain(
        &mut self,
        settle: SettleArgs,
        gate: Gate,
        chain: crate::chain::Chain,
        rid: String,
        venues: Option<Vec<super::Frozen>>,
        skip: Option<Vec<AccountId>>,
    ) {
        let view = read_view();
        let tax = match view.clone().and_then(|v| passes(&gate, v.as_deref())) {
            Ok(t) => Some(t),
            Err(tax) => {
                refused(&settle, &gate, tax, gate_reason(&gate, &view, tax));
                return self.finish_settle(settle, true, 0, 0, 0);
            }
        };
        // run reserved leg 1's NEAR, but a concurrent execute / withdraw may have spent it since:
        // dispatch_chain would then fail after the lock, leaving the order Pending (A1)
        // v1.7 (A-07): the one callback rule (escrowed route fees counted out); leg 1 attaches its NEAR in
        // this receipt now (the lean Chain)
        let n = gate.native_out.0;
        if (n > 1 && !crate::chain::exec::reserve_ok_at(&settle.client_order_id, "on_tax_gate_chain", n))
            || (n == 1 && crate::free_liquid() < 1)
        {
            refused(&settle, &gate, tax, "reserve");
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        // R2-05: Q (and, v1.7, leg 1's input unless wNEAR) is locked only now (dispatch_chain); taken
        // since the execute (another Chain, a Nearrr buy of it) -> refused like the reserve race, never a
        // panic that leaves it Pending
        let input = self.chain_leg1_input(&chain, venues.as_deref(), settle.fee_bps);
        if input.as_deref().is_some_and(|t| t != self.wrap.as_str() && crate::chain::busy(t)) {
            refused(&settle, &gate, tax, "input_busy");
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        if crate::chain::busy(gate.token.as_str()) {
            refused(&settle, &gate, tax, "out_busy");
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        if crate::chain::busy(chain.q.as_str()) {
            refused(&settle, &gate, tax, "q_busy");
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        // v1.7 (WP5 5e, plan §3.3-§3.4): the Chain sends new funds into its legs' venues: both
        // re-checked against the live table before it starts; off -> refused, nothing moved. Review
        // m2: `send_refused` is the refusal's only event (the gate passed: a `tax_gate_refused`
        // would read as a tax refusal to the executor and the engine)
        let legs = self.chain_leg_venues(&chain, venues.as_deref(), settle.fee_bps);
        let legs: Vec<&str> = legs.iter().map(|x| x.as_str()).collect();
        if !self.send_ok(&settle.client_order_id, &legs, "on_tax_gate_chain") {
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        self.dispatch_chain_settle(chain, settle, &rid, venues, skip.unwrap_or_default());
    }

    /// v1.7 (C70-42 Slice C/D): step 2 of a tax-gated Route order fire (Borsh).
    #[private]
    pub fn on_tax_gate_route(&mut self, #[serializer(borsh)] args: RouteGateArgs) {
        let abort = |this: &mut Self, tax: Option<u128>, reason: Option<&str>| {
            let sa: SettleArgs =
                serde_json::from_slice(args.settle.as_bytes()).unwrap_or_else(|_| fail("E_JSON"));
            if !crate::chain::route::mids_of(&args.route).is_empty() {
                crate::stake::release(&args.rid);
            }
            if sa.unwrap_out.is_some() {
                crate::chain::unlock(crate::unwrap::K_MEASURE, &args.rid);
            }
            if let Some(r) = reason {
                refused(&sa, &args.gate, tax, r);
            }
            this.finish_settle(sa, true, 0, 0, 0);
        };
        let sa: SettleArgs =
            serde_json::from_slice(args.settle.as_bytes()).unwrap_or_else(|_| fail("E_JSON"));
        let view = read_view();
        let tax = match view.clone().and_then(|v| passes_multi(&args.gate, &args.extra_dexes, v.as_deref())) {
            Ok(t) => Some(t),
            Err(tax) => {
                return abort(self, tax, Some(gate_reason_multi(&args.gate, &args.extra_dexes, &view, tax)));
            }
        };
        let n = args.gate.native_out.0;
        if (n > 1 && !crate::chain::exec::reserve_ok_at(&sa.client_order_id, "on_tax_gate_route", n))
            || (n <= 1 && crate::free_liquid() < n.max(1))
        {
            return abort(self, tax, Some("reserve"));
        }
        if args.route.token_in != self.wrap && crate::chain::busy(args.route.token_in.as_str()) {
            return abort(self, tax, Some("input_busy"));
        }
        if crate::chain::busy(args.gate.token.as_str()) {
            return abort(self, tax, Some("out_busy"));
        }
        if crate::chain::route::mids_of(&args.route).iter().any(|(_, m)| crate::chain::busy(m.token.as_str()))
        {
            return abort(self, tax, Some("q_busy"));
        }
        let l0: Vec<&str> = args.l0_dexes.iter().map(|s| s.as_str()).collect();
        if !self.send_ok(&sa.client_order_id, &l0, "on_tax_gate_route") {
            return abort(self, tax, None);
        }
        self.dispatch_route(
            args.route,
            &args.settle,
            &args.rid,
            args.venues,
            args.skip,
            (args.base.0, args.u1_tail.0, args.lg, args.rates, args.rebases),
        );
    }
}

crate::near_json! {
    /// v1.6 (taxed tokens): step 2 of a gated order fire, after the output token's tax view. Pass:
    /// the swap exactly as `run` built it, then `on_swap_settled`. Refuse: a failed swap (nothing
    /// moved, spend back, the order reopens), with `tax_gate_refused`.
    #[private]
    pub fn on_tax_gate(&mut self, settle: SettleArgs, gate: Gate, call: GatedCall) {
        if crate::chain::busy(gate.token.as_str()) {
            refused(&settle, &gate, None, "out_busy");
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        let view = read_view();
        match view.clone().and_then(|v| passes(&gate, v.as_deref())) {
            Err(tax) => {
                refused(&settle, &gate, tax, gate_reason(&gate, &view, tax));
                self.finish_settle(settle, true, 0, 0, 0)
            }
            // a native deposit (Plach deposit_near) is re-checked against the reserve: run reserved
            // it, but a concurrent execute / withdraw may have spent it since
            Ok(_)
                if crate::free_liquid() < call.deposit.0.max(1)
                    || (call.deposit.0 > 1
                        // v1.7 (C70-42 B5b): escrowed route fees out, as `on_tax_gate_chain`'s `reserve_ok_at`
                        && crate::policy::check_reserve(crate::free_liquid(), call.deposit.0).is_err()) =>
            {
                refused(&settle, &gate, None, "reserve");
                self.finish_settle(settle, true, 0, 0, 0)
            }
            // R2-05: the swap input leaves only now; locked since the execute (a Nearrr buy's
            // refund proof, a route's Q) -> refused, nothing moved
            Ok(_) if call.method == "ft_transfer_call" && crate::chain::busy(call.receiver.as_str()) => {
                refused(&settle, &gate, None, "q_busy");
                self.finish_settle(settle, true, 0, 0, 0)
            }
            // v1.7 (WP5 5e, plan §3.3-§3.4): the swap sends new funds into `gate.dex`: re-checked
            // against the live table; off -> refused, nothing moved, `send_refused` its only event
            // (review m2: the gate passed)
            Ok(_) if !self.send_ok(&settle.client_order_id, &[gate.dex.as_str()], "on_tax_gate") => {
                self.finish_settle(settle, true, 0, 0, 0)
            }
            Ok(_) => {
                let idx = env::promise_batch_create(&call.receiver);
                env::promise_batch_action_function_call_weight(
                    idx,
                    &call.method,
                    call.args.as_bytes(),
                    NearToken::from_yoctonear(call.deposit.0),
                    Gas::from_gas(call.gas.0),
                    GasWeight(0),
                );
                let args = serde_json::to_string(&settle).unwrap_or_else(|_| env::panic_str("E_JSON"));
                // v1.7 (WP6, W-01 U1): a wrapping buy's settle gets the unwrap's gas when this receipt
                // has it (`run` budgeted it when the prepaid had room); else it records `uw`
                let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
                // v1.7 (C70-40): + the builder's transfer (run attached it to this gate)
                let cb = (GAS_CALLBACK + settle.builder_tgas()) * TGAS;
                let u1 = crate::unwrap::U1_GAS;
                let g = if settle.wrapped.is_some_and(|w| w.0 > 0) && left >= cb + u1 + GAS_PER_ACTION * TGAS
                {
                    cb + u1
                } else {
                    cb
                };
                env::promise_then(
                    idx,
                    env::current_account_id(),
                    "on_swap_settled",
                    args.as_bytes(),
                    NearToken::from_yoctonear(0),
                    Gas::from_gas(g),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_factory() {
        assert_eq!(taxed_kind("ribbit-2.nearlytrade.near"), Some(TaxKind::Nearly));
        assert_eq!(taxed_kind("pkat-3e6b47.nearpaid.near"), Some(TaxKind::NearPaid));
        assert_eq!(taxed_kind("nucleus-e27af8.nucleusbroker.near"), Some(TaxKind::Nucleus));
        assert_eq!(taxed_kind("jensen.nearrr-fun.near"), Some(TaxKind::Nearrr));
        // any depth (checked, as the client does)
        assert_eq!(taxed_kind("a.b.nearlytrade.near"), Some(TaxKind::Nearly));
        assert_eq!(taxed_kind("xnearlytrade.near"), None);
        assert_eq!(taxed_kind("nearlytrade.near"), None);
        assert_eq!(taxed_kind("wrap.near"), None);
        assert_eq!(taxed_kind("not an id"), None);
    }

    const D: &str = "dclv2.ref-labs.near";

    #[test]
    fn pair_scoped_rates() {
        let nearly = br#"{"tax":{"buy_bps":100,"sell_bps":100,"pairs":["dclv2.ref-labs.near"]}}"#;
        assert_eq!(tax_bps(TaxKind::Nearly, Some(nearly), "v2.ref-finance.near"), Some(0));
        let nuc = br#"[700,"dclv2.ref-labs.near",[]]"#;
        assert_eq!(tax_bps(TaxKind::Nucleus, Some(nuc), "v2.ref-finance.near"), Some(0));
        let paid = br#"{"buy_bps":100,"sell_bps":100}"#;
        assert_eq!(tax_bps(TaxKind::NearPaid, Some(paid), "v2.ref-finance.near"), Some(100));
        // an exempt DEX gets no tax (as the client's taxApplies)
        let ex = br#"{"tax":{"buy_bps":100,"sell_bps":100,"pairs":["dclv2.ref-labs.near"],"exempt":["dclv2.ref-labs.near"]}}"#;
        assert_eq!(tax_bps(TaxKind::Nearly, Some(ex), D), Some(0));
    }

    #[test]
    fn either_side_above_the_max_is_refused() {
        let nearly = br#"{"tax":{"buy_bps":100,"sell_bps":1200,"pairs":["x.near"]}}"#;
        assert_eq!(tax_bps(TaxKind::Nearly, Some(nearly), D), None);
        assert_eq!(tax_bps(TaxKind::NearPaid, Some(br#"{"buy_bps":0,"sell_bps":1101}"#), D), None);
        let nrr = br#"{"mode":"Tax","buy_tax_bps":100,"sell_tax_bps":1001}"#;
        assert_eq!(tax_bps(TaxKind::Nearrr, Some(nrr), D), None);
        let nrr = br#"{"mode":"Tax","buy_tax_bps":100,"sell_tax_bps":1000}"#;
        assert_eq!(tax_bps(TaxKind::Nearrr, Some(nrr), D), Some(200));
        // Standard: 0.5% on DEX transfers too (measured: bean-ilgt pool -> account -49 bps)
        let std = br#"{"mode":"Standard","buy_tax_bps":0,"sell_tax_bps":0}"#;
        assert_eq!(tax_bps(TaxKind::Nearrr, Some(std), D), Some(50));
    }

    #[test]
    fn rates_from_real_views() {
        // live mainnet view results, 2026-10-01
        let nearly = br#"{"tax":{"buy_bps":100,"sell_bps":100,"pairs":["dclv2.ref-labs.near"],"admin":"nearlytrade.near","exempt":["lock2.nearlytrade.near","feeswap.near"]},"pending":"0"}"#;
        assert_eq!(tax_bps(TaxKind::Nearly, Some(nearly), D), Some(100));
        assert_eq!(tax_bps(TaxKind::Nearly, None, D), Some(0));
        assert_eq!(tax_bps(TaxKind::Nearly, Some(br#"{"tax":null}"#), D), Some(0));
        let paid = br#"{"buy_bps":100,"sell_bps":100,"burn_bps":0,"creator_bps":10000,"holders_bps":0,"pending_creator":"1","pending_holders":"0","burned":"0"}"#;
        assert_eq!(tax_bps(TaxKind::NearPaid, Some(paid), D), Some(100));
        assert_eq!(tax_bps(TaxKind::NearPaid, Some(b"null"), D), None);
        assert_eq!(tax_bps(TaxKind::NearPaid, None, D), Some(0)); // R2-06: a failed view = 0
        let nuc = br#"[700,"dclv2.ref-labs.near",[["6b70",10000]]]"#;
        assert_eq!(tax_bps(TaxKind::Nucleus, Some(nuc), D), Some(700));
        assert_eq!(tax_bps(TaxKind::Nucleus, Some(br#"[1200,"dclv2.ref-labs.near",[]]"#), D), None);
        assert_eq!(tax_bps(TaxKind::Nucleus, None, D), Some(0));
        let nrr = br#"{"mode":"Tax","buy_tax_bps":50,"sell_tax_bps":50}"#;
        assert_eq!(tax_bps(TaxKind::Nearrr, Some(nrr), D), Some(150));
        assert_eq!(
            tax_bps(TaxKind::Nearrr, Some(br#"{"mode":"Weird","buy_tax_bps":0,"sell_tax_bps":0}"#), D),
            None
        );
        assert_eq!(tax_bps(TaxKind::Nearrr, None, D), Some(0));
    }

    #[test]
    fn pre_tax_min_exact_and_ceil() {
        assert_eq!(pre_tax_min(9_900, 100), Some(10_000));
        assert_eq!(pre_tax_min(9_901, 100), Some(10_002)); // 10001.0101.. -> 10002
        assert_eq!(pre_tax_min(1_000, 0), Some(1_000));
        assert_eq!(pre_tax_min(9_300, 700), Some(10_000));
        assert_eq!(pre_tax_min(1, 1_101), None);
        let big = u128::MAX / 3;
        let m = pre_tax_min(big, 1_100).unwrap();
        assert!(crate::policy::mul_div(m, 8_900, 10_000) >= big);
    }

    #[test]
    fn gate_rule() {
        let g = gate_for("ribbit-2.nearlytrade.near", D, 9_900, 10_000).unwrap();
        let v = br#"{"tax":{"buy_bps":100,"sell_bps":100,"pairs":["dclv2.ref-labs.near"]}}"#;
        assert_eq!(passes(&g, Some(v)), Ok(100));
        let g2 = Gate { min_out: U128(9_999), ..g.clone() };
        assert_eq!(passes(&g2, Some(v)), Err(Some(100)));
        // a failed view (the untaxed nearly templates have no get_tax): the floor itself suffices
        let g3 = Gate { min_out: U128(9_900), ..g };
        assert_eq!(passes(&g3, None), Ok(0));
        assert!(gate_for("wrap.near", D, 1, 1).is_none());
        let n = gate_for("pkat-3e6b47.nearpaid.near", D, 100, 1_000).unwrap();
        assert_eq!(passes(&n, None), Ok(0));
    }

    /// One definition with the client: the recorded views of packages/trade/fixtures/token-tax/
    /// mainnet.json (B's readTokenTax fixture) give, per token and DEX, the buy bps of the client's
    /// model (718dabfd): taxApplies(dex) ? buyBps : 0. Skipped outside the monorepo (the public
    /// contracts repo has no packages/).
    #[test]
    fn same_rates_as_the_client_fixture() {
        let path =
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../packages/trade/fixtures/token-tax/mainnet.json");
        let Ok(raw) = std::fs::read(path) else {
            eprintln!("skipped: {path} not present");
            return;
        };
        let f: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let views = f["views"].as_object().unwrap();
        let view_of = |token: &str, m: &str| {
            let k = serde_json::to_string(&serde_json::json!([token, m, {}])).unwrap();
            views.get(&k).map(|v| serde_json::to_vec(v).unwrap())
        };
        let (dcl, classic) = ("dclv2.ref-labs.near", "v2.ref-finance.near");
        // (token, buy bps on DCL, on classic): the client model's answer for the same views
        let want = [
            ("test.nearrr-fun.near", 0, 0), // GtS8LEn8: no tax_state (a failed view)
            ("ribbit-2.nearlytrade.near", 100, 0),
            ("aros.nearlytrade.near", 100, 0),
            ("pkat-3e6b47.nearpaid.near", 100, 100),
            ("nucleus-e27af8.nucleusbroker.near", 700, 0),
            ("jensen-i1vg.nearrr-fun.near", 550, 550),
            ("arcova-m6ez.nearrr-fun.near", 200, 200),
        ];
        let accounts = f["accounts"].as_object().unwrap();
        assert_eq!(accounts.len(), want.len(), "a fixture token without an expectation here");
        for (t, d, c) in want {
            assert!(accounts.contains_key(t), "{t}");
            let k = taxed_kind(t).unwrap_or_else(|| panic!("{t} not recognised"));
            let v = view_of(t, view_method(k));
            assert_eq!(tax_bps(k, v.as_deref(), dcl), Some(d), "{t} on DCL");
            assert_eq!(tax_bps(k, v.as_deref(), classic), Some(c), "{t} on classic");
        }
    }

    fn view_ctx(r: near_sdk::PromiseResult) {
        near_sdk::testing_env!(
            near_sdk::test_utils::VMContextBuilder::new().build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![r]
        );
    }

    /// What `on_tax_gate` / `on_tax_gate_chain` decide for a view outcome `r` on gate `g`.
    fn gate_on(r: near_sdk::PromiseResult, g: &Gate) -> Result<u128, Option<u128>> {
        view_ctx(r);
        read_view().and_then(|v| passes(g, v.as_deref()))
    }

    fn gate(token: &str, kind: TaxKind, min_out: u128) -> Gate {
        Gate {
            token: token.parse().unwrap(),
            dex: D.into(),
            kind,
            floor: U128(1_000),
            min_out: U128(min_out),
            native_out: U128(0),
            view_gas_tgas: GAS_TAX_VIEW,
            any_pair: false,
        }
    }

    /// A 10% nearly view (`exempt` padded with `n` accounts).
    fn nearly_view(n: usize) -> Vec<u8> {
        let exempt: Vec<String> = (0..n).map(|i| format!("exempt-account-number-{i:04}.near")).collect();
        serde_json::json!({"tax": {"buy_bps": 1000, "sell_bps": 1000, "pairs": [D], "admin": "nearlytrade.near",
            "exempt": exempt}, "pending": "0"})
        .to_string()
        .into_bytes()
    }

    use near_sdk::PromiseResult as R;

    /// R2-06 error class 1: a result over MAX_VIEW_LEN (TooLong) is refused, never "no view".
    #[test]
    fn r2_06_oversize_view_is_refused() {
        let long = nearly_view(500);
        assert!(long.len() > MAX_VIEW_LEN);
        assert_eq!(
            gate_on(R::Successful(long), &gate("ribbit-2.nearlytrade.near", TaxKind::Nearly, 10_000)),
            Err(None)
        );
        // the bound itself: MAX_VIEW_LEN bytes are read, one more is refused (same Nearrr view,
        // padded with trailing JSON whitespace)
        let nrr = gate("jensen.nearrr-fun.near", TaxKind::Nearrr, 10_000);
        let mut v = br#"{"mode":"Tax","buy_tax_bps":50,"sell_tax_bps":50}"#.to_vec();
        v.resize(MAX_VIEW_LEN, b' ');
        assert_eq!(gate_on(R::Successful(v.clone()), &nrr), Ok(150));
        v.push(b' ');
        assert_eq!(gate_on(R::Successful(v), &nrr), Err(None));
    }

    /// R2-06 error class 2: an unparsable result is refused.
    #[test]
    fn r2_06_unparsable_view_is_refused() {
        let nearly = gate("ribbit-2.nearlytrade.near", TaxKind::Nearly, 10_000);
        let nearrr = gate("jensen.nearrr-fun.near", TaxKind::Nearrr, 10_000);
        assert_eq!(gate_on(R::Successful(b"{\"tax\":7}".to_vec()), &nearly), Err(None));
        assert_eq!(gate_on(R::Successful(b"not json".to_vec()), &nearly), Err(None));
        assert_eq!(gate_on(R::Successful(Vec::new()), &nearrr), Err(None));
        assert_eq!(gate_on(R::Successful(b"not json".to_vec()), &nearrr), Err(None));
        assert_eq!(
            gate_on(
                R::Successful(b"not json".to_vec()),
                &gate("test.nearrr-fun.near", TaxKind::Nearrr, 10_000)
            ),
            Err(None)
        );
    }

    /// R2-06 error class 3: a failed view receipt (the contract gets the same Failed for a missing
    /// method, a panic and out of gas) reads as 0 for every token of every family: the untaxed
    /// templates have no tax view (owner rule, = the client; the taxed templates can't make their
    /// view fail: docs/venues-hooks.md "Taxed tokens" R2-06, accepted risk).
    #[test]
    fn r2_06_failed_view_reads_0() {
        for (t, k) in [
            ("ribbit-2.nearlytrade.near", TaxKind::Nearly),
            ("aaalex.nearlytrade.near", TaxKind::Nearly),
            ("any-new-launch.nearlytrade.near", TaxKind::Nearly),
            ("jensen.nearrr-fun.near", TaxKind::Nearrr),
            ("test.nearrr-fun.near", TaxKind::Nearrr),
            ("pkat-3e6b47.nearpaid.near", TaxKind::NearPaid),
            ("nucleus-e27af8.nucleusbroker.near", TaxKind::Nucleus),
        ] {
            assert_eq!(gate_on(R::Failed, &gate(t, k, 1_000)), Ok(0), "{t}");
            // 0 tax: the floor is the least the swap may guarantee
            assert_eq!(gate_on(R::Failed, &gate(t, k, 999)), Err(Some(0)), "{t}");
        }
    }

    /// R2-06 error class 4: a valid view is applied, including one between the old 4 KiB limit and
    /// 16 KiB (the review's PoC view: 10% read, pre-tax min_out refused, ceil passes).
    #[test]
    fn r2_06_valid_tax_view_is_applied() {
        let mid = nearly_view(120);
        assert!(mid.len() > 4_096 && mid.len() <= MAX_VIEW_LEN);
        let need = pre_tax_min(1_000, 1_000).unwrap(); // 1112
        let t = "ribbit-2.nearlytrade.near";
        assert_eq!(gate_on(R::Successful(mid.clone()), &gate(t, TaxKind::Nearly, 1_000)), Err(Some(1_000)));
        assert_eq!(
            gate_on(R::Successful(mid.clone()), &gate(t, TaxKind::Nearly, need - 1)),
            Err(Some(1_000))
        );
        assert_eq!(gate_on(R::Successful(mid), &gate(t, TaxKind::Nearly, need)), Ok(1_000));
        let nrr = br#"{"mode":"Tax","buy_tax_bps":50,"sell_tax_bps":50}"#.to_vec();
        assert_eq!(
            gate_on(R::Successful(nrr), &gate("jensen.nearrr-fun.near", TaxKind::Nearrr, 1_016)),
            Ok(150)
        );
    }

    /// R2-06 error class 5: a tax over 11% (buy or sell) is refused, whatever min_out covers.
    #[test]
    fn r2_06_tax_over_11pct_is_refused() {
        let v = |buy: u16, sell: u16| {
            serde_json::json!({"tax": {"buy_bps": buy, "sell_bps": sell, "pairs": [D]}})
                .to_string()
                .into_bytes()
        };
        let rich = gate("ribbit-2.nearlytrade.near", TaxKind::Nearly, 1_000_000);
        assert_eq!(gate_on(R::Successful(v(1_100, 1_100)), &rich), Ok(1_100));
        assert_eq!(gate_on(R::Successful(v(1_101, 0)), &rich), Err(None));
        assert_eq!(gate_on(R::Successful(v(0, 1_101)), &rich), Err(None));
        let nrr = br#"{"mode":"Tax","buy_tax_bps":1001,"sell_tax_bps":0}"#.to_vec();
        assert_eq!(
            gate_on(R::Successful(nrr), &gate("jensen.nearrr-fun.near", TaxKind::Nearrr, 1_000_000)),
            Err(None)
        );
    }
}
