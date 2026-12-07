//! Kelytra (`exchange.kelytradevs.near`), an internal-balance exchange (trading-plan §1.10), in
//! ONE execute (one signature):
//!
//! ```text
//! execute (setup = a first trade): storage_deposit on the launch token (beside) +
//!          exchange.register_balance{wNEAR} + register_balance{launch token}   (planned calls)
//!   -> on_kelytra_registered: failed -> failed swap (deposits back); else the deposit step
//! execute (no setup): the deposit step                                       (planned calls)
//!   deposit step: buy  = wrap batch [near_deposit{amount}, ft_transfer_call{exchange, "deposit"}]
//!                 sell = token.ft_transfer_call{exchange, amount, "deposit"}
//!   -> on_kelytra_deposited: deposited = what the token's resolve reports used (<= amount)
//!        0 / failed -> settled as a failed swap (the deposit was refunded; a buy's NEAR stays
//!        wrapped as wNEAR)
//!        else exchange.swap_curve{launch_id, buy, max_input: deposited, min_out, deadline}
//!   -> on_kelytra_swapped:
//!        failed (slippage, deadline, curve complete) -> withdraw{token_in, deposited} (refund,
//!        as wNEAR for a buy)
//!        ok -> withdraw{token_out, amount_out}      (amount_out as swap_curve returned it)
//!   -> on_kelytra_done: withdraw delivered = its result is `true` (resolve_withdraw)
//!        refund path -> failed swap: no fee, spend returned
//!        buy  -> used = amount_in (min(reported, deposited)), fee pro rata on it (NEAR leg = input)
//!        sell -> fee = min(fee_bps x amount_out, the reserved fee = bps of the min_out bound),
//!                only if the withdraw reports delivered (AUDIT-K1: both are the exchange's word)
//! ```
//! A buy takes native NEAR (wrapped inside the chain, so a first trade needs no NearDeposit op);
//! a sell pays out wNEAR. Anything that could not be withdrawn (unregistered output, a
//! curve-completing buy's unused input) stays in THIS account's internal balance and is logged
//! `kelytra_held`; it is recovered with `CurveClaim{KelytraWithdraw}` (pays this account only).
//!
//! Gas (sandbox, real mainnet wasm 4jqrRK3f + token GnQgLK9T): deposit (wrap ft_transfer_call)
//! burns ~6 TGas in total; swap_curve 3.3 TGas (30 attached is enough); withdraw refuses less than
//! 65 TGas attached ("attach at least 65 Tgas") and burns ~7.4; register_balance ~2.2. A setup buy
//! needs 250 TGas of op gas (1.6.0 225; WP5b Q-E raised on_kelytra_registered's own term 5 -> 10, W12
//! on_kelytra_deposited's and on_kelytra_swapped's 5 -> 9 each, W33 at max inputs 14 / 13 / 13), a plain buy 191, a
//! plain sell 181 (1.6.0 175 / 165): each within MAX_CURVE_GAS 250 (venues/mod.rs), the setup exactly at it
//! (`SETUP_GAS`, asserted at compile time). A 1.7.0 client attaches up to MAX_TX_GAS_TGAS 1,000; each shape's
//! need and whether it fits 300 is src/tests/v170_gas_fit.rs's `EDGE` row (the setup buy with a StorageDeposit and a
//! builder no longer fits 300 after W12).
//!
//! Registration: `setup` registers both exchange balances (0.02 N each, the exchange refunds what
//! it doesn't use; a repeat refunds all) and the launch-token storage. The client sets it when
//! `get_balance{account_id, token_id}` is `null` for either token. Without it, a deposit from an
//! unregistered balance is refunded by the exchange (used 0 -> clean failed swap).
use super::*;
use crate::{
    env, near, serde_json, Gas, NearToken, Promise, PromiseError, SettleArgs, TradingAccount, U128,
};

/// TGas budgets (see module doc).
pub const GAS_DEPOSIT: u64 = 40;
pub const GAS_SWAP: u64 = 30;
pub const GAS_WITHDRAW: u64 = 65;
pub const GAS_REGISTER: u64 = 10;
/// near_deposit on wrap (burns ~2.5).
pub const GAS_NEAR_DEPOSIT: u64 = 10;
/// on_kelytra_done: finish_settle (+ fee transfer), the settle `GAS_CALLBACK` is sized for (card queue-contract,
/// gas-fit: it was a literal 10, the old value).
pub const GAS_CB_DONE: u64 = crate::GAS_CALLBACK;
/// on_kelytra_swapped's own work. Card queue-contract WP5b W33 (CTO 25 Nov 13:38Z, one rule: every fixed budget at
/// least 2x its max-input worst burn): 9 -> 13, 2x its 6.414 TGas with loading at 2.0 MB at max inputs
/// (tests/tests/venues_kelytra.rs `wp5b_cb_kelytra_at_max_inputs`, its CBMAX print: a setup buy + StorageDeposit +
/// builder, a 64-byte id, seen_orders full at 256 x 64 B), up to the next whole TGas. W12's 9 (5 -> 9, CTO 25 Nov
/// 10:59Z) was 2x 4.246 from tests/tests/v170_wp5b_rows.rs `wp5b_flatness` (the Kelytra first buy), which varies
/// orders and routes but never the seen ids. What grew is STATE: each Kelytra callback is `&mut self`, so it reads and
/// writes STATE whole, and a full seen_orders makes STATE ~19.5 KB larger, the same ~2 TGas on every callback of the
/// trip (on_kelytra_done too); the 64-byte id and the builder in the args add under 0.01.
pub const GAS_CB_SWAPPED_OWN: u64 = 13;
/// on_kelytra_swapped: itself + withdraw + on_kelytra_done + 2 action fees.
pub const GAS_CB_SWAPPED: u64 = GAS_CB_SWAPPED_OWN + GAS_WITHDRAW + GAS_CB_DONE + 2 * 5;
/// on_kelytra_deposited's own work. W33, the same rule, row and cause: 9 -> 13, 2x its 6.401 TGas at max inputs, up
/// to the next whole TGas (W12's 9 was 2x 4.233 from `wp5b_flatness`, the seen ids not varied).
pub const GAS_CB_DEPOSITED_OWN: u64 = 13;
/// on_kelytra_deposited: itself + swap_curve + on_kelytra_swapped + 2 action fees.
pub const GAS_CB_DEPOSITED: u64 = GAS_CB_DEPOSITED_OWN + GAS_SWAP + GAS_CB_SWAPPED + 2 * 5;
/// on_kelytra_registered's own work (`#[lazy_state]` skips unchanged `STATE` rewrite on the happy path:
/// 5.410 TGas at 2.0 MB max inputs -> rule 11, giving 3 TGas headroom below `MAX_CURVE_GAS = 250`).
/// `wp5b_cb_kelytra_at_max_inputs` asserts all three own terms equal their rule.
pub const GAS_CB_REGISTERED_OWN: u64 = 11;
/// on_kelytra_registered (setup): itself + the buy deposit step (near_deposit + ft_transfer_call)
/// + on_kelytra_deposited + 3 action fees.
pub const GAS_CB_REGISTERED: u64 =
    GAS_CB_REGISTERED_OWN + GAS_NEAR_DEPOSIT + GAS_DEPOSIT + GAS_CB_DEPOSITED + 3 * 5;
/// A setup trade's op gas, the gas file's KELYTRA_SETUP_TGAS (contracts/ta-chain-gas.json, pinned by
/// tests/chain_gas_file.rs): the planned storage_deposit + 2 x register_balance + GAS_CB_REGISTERED beyond the
/// GAS_CALLBACK `run` attaches. 250 since W33: exactly MAX_CURVE_GAS, the most a curve trade declares (venues/mod.rs
/// `check_gas`), so a setup sits at the cap; the assert below fails the build if a raise passes it.
pub const SETUP_GAS: u64 = GAS_VENUE_STORAGE + 2 * GAS_REGISTER + GAS_CB_REGISTERED - crate::GAS_CALLBACK;
const _: () = assert!(SETUP_GAS <= MAX_CURVE_GAS, "a Kelytra setup's op gas is past MAX_CURVE_GAS");

/// Output token of launch `n`: `t<n>.<exchange>` (C: launch 0 = t0.exchange.kelytradevs.near).
pub fn launch_token(n: u64, ex: &AccountId) -> Result<AccountId, &'static str> {
    format!("t{n}.{ex}").parse().map_err(|_| E_MARKET)
}

/// The deposit step: a buy wraps the NEAR and deposits it in ONE wrap batch
/// (`near_deposit` + `ft_transfer_call`); a sell deposits the launch token.
fn deposit_calls(buy: bool, token_in: &AccountId, ex: &AccountId, amount: u128) -> Vec<Call> {
    let dep = ft_call(token_in, ex, amount, "deposit", GAS_DEPOSIT * TGAS);
    if buy {
        vec![fcall(token_in, "near_deposit", "{}".into(), amount, GAS_NEAR_DEPOSIT * TGAS), dep]
    } else {
        vec![dep]
    }
}

/// `setup` calls: storage on the launch token, then both exchange balance registrations.
fn setup_calls(token: &AccountId, wrap: &AccountId, ex: &AccountId, me: &AccountId) -> Vec<Call> {
    let reg = |t: &AccountId| {
        let args = format!("{{\"token_id\":\"{t}\",\"account_id\":\"{me}\"}}");
        fcall(ex, "register_balance", args, KELYTRA_REGISTER, GAS_REGISTER * TGAS)
    };
    vec![storage_call(token, me), reg(wrap), reg(token)]
}

/// v1.7 (WP1, MS6, X-25): the side deposits of a `setup` trade at a Kelytra venue, one entry per
/// deposit: the launch token's storage, then the exchange twice (its two `register_balance`, review
/// m4). None: not a Kelytra venue, or no launch token can be named (the plan refuses it anyway).
pub fn setup_targets(allow: &dyn super::Table, t: &CurveTrade) -> Option<Vec<AccountId>> {
    if resolve(allow, &t.venue) != Some(Venue::Kelytra) {
        return None;
    }
    let token = launch_token(market_u64(&t.market).ok()?, &t.venue).ok()?;
    Some(vec![token, t.venue.clone(), t.venue.clone()])
}

pub fn plan(buy: bool, t: &CurveTrade, c: &Ctx, dex: u16) -> Result<Plan, &'static str> {
    // curve quote is wNEAR only (`configure_curve_quote` has only wrap.near, trading-plan §1.10)
    if t.quote.is_some() || t.max_out.is_some() {
        return Err(E_QUOTE);
    }
    let n = market_u64(&t.market)?;
    let ex = &t.venue;
    let token = launch_token(n, ex)?;
    let settle = Settle::Kelytra { buy, launch: n, min_out: t.min_out.0, dex, setup: t.setup };
    let token_in = if buy { c.wrap.clone() } else { token.clone() };
    let amount = t.amount.0;
    let deposit = deposit_calls(buy, &token_in, ex, amount);
    let sum = |v: &[Call], f: fn(&Call) -> u128| v.iter().fold(0u128, |a, x| a.saturating_add(f(x)));
    let dep_native = sum(&deposit, |x| x.deposit);
    // setup: the planned calls register; the deposit step runs in on_kelytra_registered
    let (calls, later_native, first_cb) = if t.setup {
        (setup_calls(&token, c.wrap, ex, c.me), dep_native, u128::from(GAS_CB_REGISTERED))
    } else {
        (deposit, 0, u128::from(GAS_CB_DEPOSITED))
    };
    let setup_spend = if t.setup { sum(&calls, |x| x.deposit) } else { 0 };
    let calls_gas = calls.iter().map(|x| x.gas).sum::<u64>();
    let mut p = if buy {
        buy_plan(
            t,
            c,
            BuyShape {
                calls,
                settle,
                extra: 0,
                out: token.clone(),
                order_dex: ex.clone(),
                storage: vec![token],
                orderable: true,
            },
        )
    } else {
        sell_plan(t, c, SellShape { calls, settle, token_in, order_dex: ex.clone(), storage: vec![token] })
    };
    // every NEAR that leaves (planned deposits + the deposit step's, which runs in a callback)
    // is in native_out, so run's reserve check sees it; registrations/storage count as spend
    p.native_out = p.native_out.saturating_add(later_native);
    if buy {
        // NEAR in (wrapped inside the chain): counted spend + reserved fee
        p.spend = amount.saturating_add(setup_spend);
        p.counted = amount;
        p.fee = bps(amount, c.fee_bps);
        p.fee_base = amount;
    } else {
        p.spend = setup_spend;
    }
    // the op's gas covers the whole round trip: run attaches GAS_CALLBACK for the first
    // callback, the rest is on top
    p.gas = calls_gas.saturating_add((first_cb as u64 - crate::GAS_CALLBACK) * TGAS);
    // the op must declare (and so budget in run's E_GAS check) the whole round trip
    if p.gas > t.gas.0 {
        return Err(E_GAS);
    }
    Ok(p)
}

/// The callback `run` attaches to the planned calls (via settle::callback). `ex` = an overlay
/// exchange's id (v1.7, WP5 5e: named by id, never by index; a base entry keeps its index).
pub fn first_callback(
    settle_json: &str,
    buy: bool,
    launch: u64,
    min_out: u128,
    dex: u16,
    setup: bool,
    ex: Option<&AccountId>,
) -> (&'static str, String, u64) {
    let (m, g) = if setup {
        ("on_kelytra_registered", GAS_CB_REGISTERED)
    } else {
        ("on_kelytra_deposited", GAS_CB_DEPOSITED)
    };
    let ex = ex.map_or(String::new(), |e| format!(",\"ex\":\"{e}\""));
    (
        m,
        format!(
            "{{\"settle\":{settle_json},\"k\":{{\"buy\":{buy},\"launch\":\"{launch}\",\"min_out\":\"{min_out}\",\"dex\":{dex}{ex}}}}}"
        ),
        g,
    )
}

#[near(serializers = [json])]
#[derive(Clone, Debug)]
pub struct KelArgs {
    pub buy: bool,
    pub launch: near_sdk::json_types::U64,
    pub min_out: U128,
    /// The exchange's index in the base table (1.6.0; plan §3.3 "The base table never changes").
    pub dex: u16,
    /// v1.7 (WP5 5e): an overlay exchange, frozen by id at dispatch (its `dex` is not read).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ex: Option<AccountId>,
}

fn held(token: &str, amount: u128, reason: &str) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"kelytra_held\",\"data\":{{\"token\":\"{token}\",\"amount\":\"{amount}\",\"reason\":\"{reason}\"}}}}"
    ));
}

impl TradingAccount {
    fn kel_ex(&self, k: &KelArgs) -> AccountId {
        k.ex.clone().unwrap_or_else(|| {
            self.dex_allowlist
                .get(k.dex as usize)
                .filter(|d| d.kind == DexKind::Kelytra)
                .map(|d| d.id.clone())
                .unwrap_or_else(|| env::panic_str("E_STATE"))
        })
    }

    /// (exchange, token_in) without constructing `launch_token` on a buy.
    fn kel_ids_in(&self, k: &KelArgs) -> (AccountId, AccountId) {
        let ex = self.kel_ex(k);
        let token_in = if k.buy {
            self.wrap.clone()
        } else {
            launch_token(k.launch.0, &ex).unwrap_or_else(|e| env::panic_str(e))
        };
        (ex, token_in)
    }

    /// `hop` = the settle's fee hop TGas (v1.6.1), passed down to on_kelytra_done.
    fn kel_withdraw_then(&self, ex: AccountId, token: &str, amount: u128, next: Vec<u8>, hop: u64) {
        Promise::new(ex)
            .function_call(
                "withdraw",
                format!("{{\"token_id\":\"{token}\",\"amount\":\"{amount}\"}}").into_bytes(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(GAS_WITHDRAW),
            )
            .then(Promise::new(env::current_account_id()).function_call(
                "on_kelytra_done",
                next,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_CB_DONE + hop),
            ))
            .detach();
    }
}

crate::near_json! {
    /// Kelytra step 1 of a `setup` trade: after the registration batch (storage on the launch
    /// token runs beside it). Failed = reverted, deposits back: a failed swap. Else the deposit
    /// step (a buy wraps its NEAR here) and the round trip continues as without setup.
    /// Uses `#[lazy_state]` so the happy path does not rewrite unchanged `STATE` (~1 TGas saved).
    #[private]
    #[lazy_state]
    pub fn on_kelytra_registered(&mut self, settle: SettleArgs, k: KelArgs) {
        if matches!(env::promise_result_checked(0, 0), Err(PromiseError::Failed)) {
            self.finish_settle(settle, true, 0, 0, 0);
            return true;
        }
        let (ex, token_in) = self.kel_ids_in(&k);
        if crate::chain::busy(token_in.as_str())
            || (k.buy && crate::chain::busy(&format!("t{}.{ex}", k.launch.0)))
        {
            self.finish_settle(settle, true, 0, 0, 0);
            return true;
        }
        let amount = settle.amount.0;
        // run reserved it (native_out); a concurrent execute may still have spent it. v1.7 (A-07): the one
        // callback rule (RESERVE kept, escrowed route fees counted out), not just "liquid covers it"
        let need = if k.buy { amount.saturating_add(1) } else { 1 };
        if !crate::chain::exec::reserve_ok_at(&settle.client_order_id, "on_kelytra_registered", need) {
            self.finish_settle(settle, true, 0, 0, 0);
            return true;
        }
        // v1.7 (WP5 5e, plan §3.3-§3.4): the deposit sends new funds into the exchange: re-checked
        // against the live table; off -> a clean failed swap (the registrations stay, nothing else)
        if !self.send_ok(&settle.client_order_id, &[ex.as_str()], "on_kelytra_registered") {
            self.finish_settle(settle, true, 0, 0, 0);
            return true;
        }
        let mut p = Promise::new(token_in);
        if k.buy {
            p = p.function_call(
                "near_deposit",
                b"{}".to_vec(),
                NearToken::from_yoctonear(amount),
                Gas::from_tgas(GAS_NEAR_DEPOSIT),
            );
        }
        p = p.function_call(
            "ft_transfer_call",
            format!("{{\"receiver_id\":\"{ex}\",\"amount\":\"{amount}\",\"msg\":\"deposit\"}}").into_bytes(),
            NearToken::from_yoctonear(1),
            Gas::from_tgas(GAS_DEPOSIT),
        );
        let hop = settle.hop_tgas();
        // `on_kelytra_deposited` takes the exact same `(settle, k)` JSON payload as this callback;
        // forwarding `env::input()` directly avoids full serde_json re-serialization on-chain.
        let next = env::input().filter(|b| !b.is_empty()).unwrap_or_else(|| {
            #[derive(near_sdk::serde::Serialize)]
            #[serde(crate = "near_sdk::serde")]
            struct KelNext<'a> {
                settle: &'a SettleArgs,
                k: &'a KelArgs,
            }
            near_sdk::serde_json::to_vec(&KelNext { settle: &settle, k: &k })
                .unwrap_or_else(|_| env::panic_str("E_JSON"))
        });
        p.then(Promise::new(env::current_account_id()).function_call(
            "on_kelytra_deposited",
            next,
            NearToken::from_yoctonear(0),
            Gas::from_tgas(GAS_CB_DEPOSITED + hop),
        ))
        .detach();
        false
    }

    /// Kelytra step 2: after the deposit's ft_transfer_call (its resolve reports what was used).
    #[private]
    pub fn on_kelytra_deposited(&mut self, settle: SettleArgs, k: KelArgs) {
        let used = match env::promise_result_checked(0, 64) {
            Err(PromiseError::Failed) => 0,
            Ok(b) => serde_json::from_slice::<U128>(&b).map_or(0, |u| u.0),
            Err(_) => 0,
        };
        let deposited = used.min(settle.amount.0);
        if deposited == 0 {
            // refunded by the token (unregistered, paused, ...): nothing moved
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        let (ex, token_in) = self.kel_ids_in(&k);
        if crate::free_liquid() < 1 {
            held(token_in.as_str(), deposited, "reserve");
            let amt = settle.amount.0;
            return self.finish_settle(settle, false, amt, 0, 0);
        }
        let hop = settle.hop_tgas();
        let deadline = env::block_timestamp().saturating_add(crate::policy::MAX_EXPIRY_AHEAD_NS);
        let args = format!(
            "{{\"launch_id\":\"{}\",\"buy\":{},\"max_input\":\"{}\",\"min_out\":\"{}\",\"deadline\":\"{}\"}}",
            k.launch.0, k.buy, deposited, k.min_out.0, deadline
        );
        #[derive(near_sdk::serde::Serialize)]
        #[serde(crate = "near_sdk::serde")]
        struct KelSwapped<'a> {
            settle: &'a SettleArgs,
            k: &'a KelArgs,
            deposited: U128,
        }
        let next =
            near_sdk::serde_json::to_vec(&KelSwapped { settle: &settle, k: &k, deposited: U128(deposited) })
                .unwrap_or_else(|_| env::panic_str("E_JSON"));
        Promise::new(ex)
            .function_call(
                "swap_curve",
                args.into_bytes(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(GAS_SWAP),
            )
            .then(Promise::new(env::current_account_id()).function_call(
                "on_kelytra_swapped",
                next,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_CB_SWAPPED + hop),
            ))
            .detach();
    }

    /// Kelytra step 4: after withdraw (its result = resolve_withdraw: true = delivered).
    #[private]
    pub fn on_kelytra_done(
        &mut self,
        settle: SettleArgs,
        k: KelArgs,
        token: AccountId,
        amount: U128,
        used: U128,
        refund: bool,
    ) {
        let delivered = matches!(env::promise_result_checked(0, 16), Ok(b) if b.as_slice() == b"true");
        if !delivered {
            held(token.as_str(), amount.0, if refund { "refund_undelivered" } else { "output_undelivered" });
        }
        // v1.7 (WP1, MS7, plan §5.14): an order never reopens on a refund this account didn't receive.
        // An undelivered refund stays in the exchange (`CurveClaim{KelytraWithdraw}` recovers it): the
        // order is consumed with no fee and its spend kept, as an expired Nearrr lock
        // (`kelytra_held{reason: "refund_undelivered"}` names it); a delivered one is a failed swap
        if refund && !delivered {
            let used = settle.amount.0;
            return self.finish_settle(settle, false, used, 0, 0);
        }
        if refund {
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        let (charged, used) = if k.buy {
            // input side is the NEAR leg: fee pro rata on the input the swap used
            (mul_div(settle.fee.0, used.0, settle.amount.0), used.0)
        } else if delivered {
            // `amount` is the exchange's own report (swap_curve's amount_out, resolve_withdraw
            // "true"): never charged above the fee reserved in run (AUDIT-K1)
            // v1.7 (WP5 5e): at the dispatch's fee bps (else STATE's, a 1.6.0 receipt)
            (bps(amount.0, settle.bps(self.fee.fee_bps)).min(settle.fee.0), settle.amount.0)
        } else {
            (0, settle.amount.0)
        };
        // v1.7 (C70-40): the builder's on the same base by the same rule
        let bc = crate::builder::charge(settle.builder.as_ref(), |f, reserved| {
            if k.buy {
                mul_div(reserved, used, settle.amount.0)
            } else if delivered {
                crate::builder::fee_of(amount.0, f).min(reserved)
            } else {
                0
            }
        });
        // v1.7 (C70-35): a sell's delivered wNEAR (the withdraw's `amount`, the exchange's word as the fee's base is,
        // AUDIT-K1) is the credit its settle unwraps; an undelivered one stays inside (`kelytra_held`): nothing
        let mut settle = settle;
        if !k.buy && delivered {
            settle.unwrap_out = settle.unwrap_out.map(|_| amount);
        }
        self.finish_settle(settle, false, used.max(1), charged, bc);
    }
}

/// Computes `SettleArgs::hop_tgas()` directly from the raw JSON slice of `settle`, avoiding full
/// `serde_json` deserialization of `SettleArgs` on `on_kelytra_swapped`'s happy path.
fn hop_tgas_raw(raw_settle: &[u8]) -> u64 {
    let mut fee_hop = false;
    let mut builder = false;
    let mut unwrap_out = false;
    let mut auto_unwrap = true;
    for (k, v) in crate::json::object_entries(raw_settle).unwrap_or_else(|| env::panic_str("E_JSON")) {
        let non_null = crate::json::trim(v) != b"null";
        match k.as_ref() {
            "fee_hop" => fee_hop = non_null,
            "builder" => builder = non_null,
            "unwrap_out" => unwrap_out = non_null,
            "auto_unwrap" if non_null => auto_unwrap = crate::json::trim(v) != b"false",
            _ => {}
        }
    }
    (if fee_hop { crate::GAS_FEE_HOP } else { 0 })
        + (if builder { crate::builder::GAS_BUILDER } else { 0 })
        + (if unwrap_out && auto_unwrap { crate::unwrap::SELL_UNWRAP_TGAS } else { 0 })
}

enum SwappedPayload {
    #[cfg(not(test))]
    Raw { input: Vec<u8>, settle: (usize, usize) },
    #[cfg(test)]
    Test { settle: SettleArgs, k: KelArgs },
}

impl SwappedPayload {
    fn into_settle(self) -> SettleArgs {
        match self {
            #[cfg(not(test))]
            Self::Raw { input, settle } => serde_json::from_slice::<SettleArgs>(&input[settle.0..settle.1])
                .unwrap_or_else(|_| env::panic_str("E_JSON")),
            #[cfg(test)]
            Self::Test { settle, .. } => settle,
        }
    }

    fn into_done_args(self, token: &str, amount: u128, used: u128, refund: bool) -> Vec<u8> {
        match self {
            #[cfg(not(test))]
            Self::Raw { mut input, .. } => {
                while input.last().is_some_and(u8::is_ascii_whitespace) {
                    input.pop();
                }
                if input.last() != Some(&b'}') {
                    env::panic_str("E_JSON");
                }
                input.pop();
                let _ = std::io::Write::write_fmt(
                    &mut input,
                    format_args!(
                        ",\"token\":\"{token}\",\"amount\":\"{amount}\",\"used\":\"{used}\",\"refund\":{refund}}}"
                    ),
                );
                input
            }
            #[cfg(test)]
            Self::Test { settle, k } => {
                #[derive(near_sdk::serde::Serialize)]
                #[serde(crate = "near_sdk::serde")]
                struct KelDone<'a> {
                    settle: &'a SettleArgs,
                    k: &'a KelArgs,
                    token: &'a str,
                    amount: U128,
                    used: U128,
                    refund: bool,
                }
                near_sdk::serde_json::to_vec(&KelDone {
                    settle: &settle,
                    k: &k,
                    token,
                    amount: U128(amount),
                    used: U128(used),
                    refund,
                })
                .unwrap_or_else(|_| env::panic_str("E_JSON"))
            }
        }
    }
}

impl TradingAccount {
    fn on_kelytra_swapped_core(&mut self, k: KelArgs, deposited: u128, hop: u64, payload: SwappedPayload) {
        let ex = self.kel_ex(&k);
        let tok = format!("t{}.{ex}", k.launch.0);
        let (token_in, token_out): (&str, &str) =
            if k.buy { (self.wrap.as_str(), tok.as_str()) } else { (tok.as_str(), self.wrap.as_str()) };
        let out = env::promise_result_checked(0, 1024).ok().and_then(|b| {
            let (mut amount_in, mut amount_out) = (None, None);
            for (fk, fv) in crate::json::object_entries(&b)? {
                match fk.as_ref() {
                    "amount_in" => amount_in = crate::json::de_u128(fv),
                    "amount_out" => amount_out = crate::json::de_u128(fv),
                    _ => {}
                }
                if amount_in.is_some() && amount_out.is_some() {
                    break;
                }
            }
            Some((amount_in?, amount_out?))
        });
        let Some((rep_in, rep_out)) = out.filter(|(_, o)| *o > 0) else {
            let low = crate::free_liquid() < 1;
            if low || crate::chain::busy(token_in) {
                held(token_in, deposited, if low { "refund_undelivered" } else { "token_busy" });
                let settle = payload.into_settle();
                let amt = settle.amount.0;
                return self.finish_settle(settle, false, amt, 0, 0);
            }
            let next = payload.into_done_args(token_in, deposited, 0, true);
            return self.kel_withdraw_then(ex, token_in, deposited, next, hop);
        };
        let amount_in = rep_in.min(deposited);
        let unused = deposited - amount_in;
        if unused > 0 {
            // only at curve completion; kept inside, recoverable (CurveClaim KelytraWithdraw)
            held(token_in, unused, "unused_input");
        }
        let low = crate::free_liquid() < 1;
        if low || crate::chain::busy(token_out) {
            held(token_out, rep_out, if low { "output_undelivered" } else { "token_busy" });
            let settle = payload.into_settle();
            let used = amount_in.max(1);
            let charged = if k.buy { mul_div(settle.fee.0, amount_in, settle.amount.0) } else { 0 };
            let bc = crate::builder::charge(settle.builder.as_ref(), |_, reserved| {
                if k.buy { mul_div(reserved, amount_in, settle.amount.0) } else { 0 }
            });
            return self.finish_settle(settle, false, used, charged, bc);
        }
        let next = payload.into_done_args(token_out, rep_out, amount_in, false);
        self.kel_withdraw_then(ex, token_out, rep_out, next, hop);
    }
}

#[cfg(not(test))]
impl TradingAccount {
    fn on_kelytra_swapped_raw(&mut self) {
        let input = env::input().unwrap_or_else(|| env::panic_str("E_JSON"));
        let (settle_range, k, deposited, hop) = {
            let mut raw_settle: Option<(usize, usize)> = None;
            let mut k_val: Option<KelArgs> = None;
            let mut dep_val: Option<u128> = None;
            let base = input.as_ptr() as usize;
            for (fk, fv) in
                crate::json::object_entries(&input).unwrap_or_else(|| env::panic_str("E_JSON"))
            {
                match fk.as_ref() {
                    "settle" => {
                        let start = fv.as_ptr() as usize - base;
                        raw_settle = Some((start, start + fv.len()));
                    }
                    "k" => {
                        k_val = Some(
                            serde_json::from_slice::<KelArgs>(fv)
                                .unwrap_or_else(|_| env::panic_str("E_JSON")),
                        );
                    }
                    "deposited" => {
                        dep_val =
                            Some(crate::json::de_u128(fv).unwrap_or_else(|| env::panic_str("E_JSON")));
                    }
                    _ => {}
                }
            }
            let sr = raw_settle.unwrap_or_else(|| env::panic_str("E_JSON"));
            let hop = hop_tgas_raw(&input[sr.0..sr.1]);
            (
                sr,
                k_val.unwrap_or_else(|| env::panic_str("E_JSON")),
                dep_val.unwrap_or_else(|| env::panic_str("E_JSON")),
                hop,
            )
        };
        self.on_kelytra_swapped_core(k, deposited, hop, SwappedPayload::Raw { input, settle: settle_range });
    }
}

/// Declares `on_kelytra_swapped` with its exact 1.6.0 JSON wire signature `(settle, k, deposited)`
/// while routing the on-chain WASM entrypoint through `on_kelytra_swapped_raw` (single `env::input()`
/// pass, no `SettleArgs` serde round-trip on the happy path).
macro_rules! kelytra_swapped_entry {
    (#[private] pub fn $name:ident (&mut $slf:ident $(, $arg:ident : $ty:ty)*) $test_body:block) => {
        #[cfg(not(test))]
        const _: () = {
            #[allow(unused_imports)]
            use crate::{TradingAccount, TradingAccountExt};
            #[::near_sdk::near]
            impl TradingAccount {
                #[private] pub fn $name(&mut $slf) {
                    $slf.on_kelytra_swapped_raw();
                }
            }
        };
        #[cfg(test)]
        impl TradingAccount {
            pub fn $name(&mut $slf $(, $arg : $ty)*) $test_body
        }
    };
}

kelytra_swapped_entry! {
    #[private]
    pub fn on_kelytra_swapped(&mut self, settle: SettleArgs, k: KelArgs, deposited: U128) {
        let hop = settle.hop_tgas();
        let k_ser = k.clone();
        self.on_kelytra_swapped_core(k, deposited.0, hop, SwappedPayload::Test { settle, k: k_ser });
    }
}

use crate::policy::mul_div;

#[cfg(test)]
mod hop_raw_tests {
    use super::*;

    #[test]
    fn hop_tgas_raw_matches_settle_args_all_combinations() {
        for fee_hop in [serde_json::Value::Null, serde_json::json!("Native")] {
            for builder in [
                serde_json::Value::Null,
                serde_json::json!({"b": "b.near", "f": 10, "fee": "1"}),
            ] {
                for unwrap_out in [serde_json::Value::Null, serde_json::json!("1")] {
                    for auto_unwrap in [
                        serde_json::Value::Null,
                        serde_json::json!(true),
                        serde_json::json!(false),
                    ] {
                        let v = serde_json::json!({
                            "client_order_id": "id",
                            "counted": "0",
                            "amount": "10",
                            "fee": "1",
                            "day_start": "0",
                            "fee_hop": fee_hop,
                            "builder": builder,
                            "unwrap_out": unwrap_out,
                            "auto_unwrap": auto_unwrap,
                        });
                        let s: SettleArgs = serde_json::from_value(v).unwrap();
                        let raw = serde_json::to_vec(&s).unwrap();
                        assert_eq!(hop_tgas_raw(&raw), s.hop_tgas());
                    }
                }
            }
        }
    }
}
