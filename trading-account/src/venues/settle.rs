//! v1.6 settlement of measured curve trades (`Settle::NearIn` / `Settle::Out`). Runs after the
//! trade's receipt chain (the pad's returned promise, if any, included). Ends in the shared
//! `finish_settle` (fee transfer, daily window, order fate).
use super::Settle;
use crate::policy::{bps, mul_div};
use crate::*;

pub(crate) fn wnear_credited_args(
    settle: &SettleArgs,
    used: u128,
    charged: u128,
    bc: u128,
    before: U128,
) -> Vec<u8> {
    near_sdk::borsh::to_vec(&(settle, U128(used), U128(charged), U128(bc), before))
        .unwrap_or_else(|_| fail("E_STATE"))
}

/// Pure fee math of `on_curve_settled` (unit tested). Returns (used, charged).
///
/// `delta` = liquid balance now - liquid balance at the end of `run` - the gas allowance
/// (saturating). Every receipt of the tx refunds its unused gas to the signer = this account,
/// often before this callback runs; those refunds are bounded by the allowance (`gas_allowance`,
/// per key kind since 1.7.0, X-19), so they no longer pass as a pad refund or payout (F1). The cost: a real
/// refund below the allowance is not seen (fee over-charge <= fee_bps x allowance, only when a
/// refund happened), and a native payout is under-counted by <= the allowance.
/// - `near_in`: used for the order/spend = amount (spend is never returned on a measured delta,
///   so a concurrent inflow can't free cap room); charged = fee x (amount - min(delta, amount))
///   / amount.
/// - `near_in_full` (`Settle::NearInFull`): a successful receipt is a fill: (amount, fee). No
///   delta is read (V16-02: any inflow, e.g. an unwrap in the same execute, looked like a refund).
/// - `near_out[_reported]`: charged = bps x min(arrived, cap) (cap = reported NEAR or the
///   min_out bound): a pad can't raise the fee above what it paid; a concurrent inflow can't
///   raise it above the cap.
/// - `wnear_out`: charged = bps x cap (the min_out bound, as today's sells to wNEAR).
/// - `q_out`: no fee (not the NEAR leg).
pub fn curve_fee(mode: &str, amount: u128, fee: u128, fee_bps: u16, delta: u128, cap: u128) -> (u128, u128) {
    curve_charge(mode, amount, fee, delta, cap, |x| bps(x, fee_bps))
}

/// `curve_fee`'s rule for any rate: `fee` = the reserved maximum, `of(base)` = the fee of a measured
/// base. v1.7 (C70-40): a builder's charge is this rule with its own `f` (`builder::fee_of`).
pub fn curve_charge(
    mode: &str,
    amount: u128,
    fee: u128,
    delta: u128,
    cap: u128,
    of: impl Fn(u128) -> u128,
) -> (u128, u128) {
    match mode {
        "near_in" => {
            let refund = delta.min(amount);
            (amount, mul_div(fee, amount - refund, amount))
        }
        // V16-02: a success is a fill; only a failed receipt (handled before) is a refund
        "near_in_full" => (amount, fee),
        "near_out" | "near_out_reported" => (amount, of(delta.min(cap))),
        "wnear_out" => (amount, of(cap)),
        _ => (amount, 0),
    }
}

/// The callback `run` attaches for a measured settle: (method, args JSON, static TGas).
/// `settle_json` is the `SettleArgs` object; `liquid` = liquid balance after every promise of the
/// execute was created (deposits already deducted). Adds `gas_allowance` = this receipt's prepaid
/// gas at the purchase price, per key kind (`gas_allowance`, X-19): the most the tx's gas refunds can
/// add to the balance (F1).
pub fn callback(s: Settle, settle_json: &str, liquid: u128, cap: u128) -> (&'static str, String, u64) {
    callback_at(s, settle_json, liquid, cap, None)
}

/// `callback` for a venue a dispatch resolved: `entry` = an overlay entry's id, which a Kelytra or
/// Nearrr callback names instead of a base-table index (v1.7, WP5 5e, plan §3.3).
pub fn callback_at(
    s: Settle,
    settle_json: &str,
    liquid: u128,
    cap: u128,
    entry: Option<&AccountId>,
) -> (&'static str, String, u64) {
    // v1.6 Kelytra: the round trip continues from the deposit's result (kelytra.rs)
    if let Settle::Kelytra { buy, launch, min_out, dex, setup } = s {
        return super::kelytra::first_callback(settle_json, buy, launch, min_out, dex, setup, entry);
    }
    // v1.6 Nearrr: the buy continues from the token's tax view (factory.rs)
    if let Settle::NearrrTax { min_out, dex, label, len } = s {
        return super::factory::nearrr_first_callback(
            settle_json,
            min_out,
            dex,
            &label[..usize::from(len)],
            entry,
        );
    }
    (
        "on_curve_settled",
        format!(
            "{{\"settle\":{},\"liquid_before\":\"{}\",\"mode\":\"{}\",\"cap\":\"{}\",\"gas_allowance\":\"{}\"}}",
            settle_json,
            liquid,
            s.mode(),
            cap,
            gas_allowance()
        ),
        GAS_CALLBACK,
    )
}

/// v1.7 (WP1, X-19): the purchase price of prepaid gas: max(gas price, `min_gas_purchase_price`)
/// since protocol 85, refunded at that price (docs/facts/external-facts.md A5, A7, VERIFIED). The
/// contract can't read the gas price, so this is a compiled bound: 1e9, exact while the gas price
/// is at or below it (its floor is 1e8, A4); above it a refund can exceed the allowance, which only
/// lowers a measured curve fee (platform revenue, never a fate or the user's funds; plan §5.14).
pub const GAS_PURCHASE_PRICE: u128 = 1_000_000_000;

/// v1.7 (WP1, X-19, plan §5.14 design 3): the most this tx's gas can add to the account's balance
/// while a measured settle runs, per the key that signed it (the receipt that runs `run`'s prepaid
/// gas at the purchase price):
/// - a plain key (a device key, or an automation key `ag` doesn't name): its refunds land on the
///   account: unused gas plus the burnt gas's price surplus, at most prepaid x the purchase price,
///   which also covers protocol 86's `burnt_gas_reward` (the reward is 3/10 of the burn at the gas
///   price, never above what the burn left unrefunded);
/// - a gas key `ag` names: its refunds land on the key (step 0 fact 8); only the reward reaches the
///   account, at most 3/10 of prepaid x the purchase price (always assumed: the contract can't read
///   the protocol version; protocol 87 removes it, external-facts A13).
///
/// 1.6.0 used prepaid x GAS_PRICE_BOUND (2e8), which predates protocol 85: a plain key's refunds
/// passed it and read as a pad refund (a `near_in` fee under-charged).
pub fn gas_allowance() -> u128 {
    let at_price = u128::from(env::prepaid_gas().as_gas()).saturating_mul(GAS_PURCHASE_PRICE);
    let pk = env::signer_account_pk();
    if crate::is_relayer(&pk) && crate::automation::gas_lanes(&pk).is_some() {
        at_price / 10 * 3
    } else {
        at_price
    }
}

crate::near_json! {
    /// v1.6: settles a measured curve trade. Failed = reverted (a payable call's deposit comes
    /// back with the failed receipt): no fee, spend returned, an order reopens.
    #[private]
    pub fn on_curve_settled(
        &mut self,
        settle: SettleArgs,
        liquid_before: U128,
        mode: String,
        cap: U128,
        gas_allowance: Option<U128>,
    ) {
        let failed = matches!(env::promise_result_checked(0, 0), Err(PromiseError::Failed));
        // v1.7 (C70-35): a RevShare sell measured its wNEAR credit: `run` joined a wNEAR view to the sell (the second
        // result) and holds the measure lock until its settle
        let measured = settle.unwrap_out.is_some()
            && mode == "wnear_out"
            && crate::chain::holds(crate::unwrap::K_MEASURE, &settle.client_order_id);
        if measured && failed {
            crate::chain::unlock(crate::unwrap::K_MEASURE, &settle.client_order_id);
        }
        if failed {
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        // F1: gas refunds of the tx (to the signer = this account) are not pad refunds / payouts
        let allowance = gas_allowance.map_or(0, |g| g.0);
        let delta = liquid_balance().saturating_sub(liquid_before.0).saturating_sub(allowance);
        // a reported NEAR payout (token0 `sell` returns it) replaces the min_out cap when readable
        let cap = if mode == "near_out_reported" {
            match env::promise_result_checked(0, 64) {
                Ok(b) => serde_json::from_slice::<U128>(&b).map_or(cap.0, |r| {
                    if settle.order_id.is_some() {
                        r.0.min(cap.0)
                    } else {
                        r.0
                    }
                }),
                Err(_) => cap.0,
            }
        } else {
            cap.0
        };
        // v1.7 (WP5 5e): a NEAR / wNEAR payout's fee at the dispatch's fee bps (a fee record or
        // restriction then), else STATE's (a 1.6.0 receipt)
        let bps = settle.bps(self.fee.fee_bps);
        let (used, charged) = curve_fee(&mode, settle.amount.0, settle.fee.0, bps, delta, cap);
        // v1.7 (C70-40): the builder's by the same mode on the same measured base
        let bc = crate::builder::charge(settle.builder.as_ref(), |f, reserved| {
            curve_charge(&mode, settle.amount.0, reserved, delta, cap, |x| crate::builder::fee_of(x, f)).1
        });
        if measured {
            let before = match env::promise_result_checked(1, 64) {
                Ok(b) => serde_json::from_slice::<U128>(&b).ok(),
                Err(_) => None,
            };
            // the pad's credit is in (its `ft_transfer` ran inside the sell's chain): read the balance once more, then
            // settle with the difference (`on_wnear_credited`). An unreadable `before`: no measure, the proceeds stay
            // wNEAR, the settle runs here
            if let Some(before) = before {
                let me = env::current_account_id();
                let g = GAS_CALLBACK + settle.hop_tgas();
                let args = wnear_credited_args(&settle, used, charged, bc, before);
                Promise::new(self.wrap.clone())
                    .function_call(
                        "ft_balance_of",
                        format!("{{\"account_id\":\"{me}\"}}").into_bytes(),
                        NearToken::from_yoctonear(0),
                        Gas::from_gas(crate::unwrap::GAS_BALANCE_VIEW),
                    )
                    .then(Promise::new(me).function_call(
                        "on_wnear_credited",
                        args,
                        NearToken::from_yoctonear(0),
                        Gas::from_tgas(g),
                    ))
                    .detach();
                return;
            }
            crate::chain::unlock(crate::unwrap::K_MEASURE, &settle.client_order_id);
        }
        self.finish_settle(settle, false, used, charged, bc);
    }
}
