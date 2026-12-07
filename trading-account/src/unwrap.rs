//! v1.7 (WP6, W-01 "U1"; plan §2.5 W-01, §5.3, §5.5 FR4, §5.6, §10 m5;
//! docs/money-flows/wnear-unwrap-u1-u3.md §2a, §4 W1-W2): a buy that wrapped NEAR in its own
//! execute and got some of it back as wNEAR (a refused, failed or partial swap) turns that refund
//! back into NEAR in its settle.
//! - `SettleArgs.wrapped` = Σ `NearDeposit` of the execute when the swap's input is wNEAR (its
//!   proof is `wrap`) and `AUTO_UNWRAP` is on at the entry (frozen: a switch-off reaches new
//!   entries only). wNEAR the account held before is never converted (min with `wrapped`).
//! - `SettleArgs.wrap_separate`: the wrap landed in an earlier receipt than the swap (a tax-gated
//!   fire, a Chain's leg 1, an IntentsSwap's funding), so a Failed swap still leaves the wrapped
//!   NEAR as wNEAR. Otherwise the wrap and the swap are one batch on wrap.near and a Failed swap
//!   reverted the wrap with it: nothing to unwrap.
//! - The refund: Failed -> min(amount, wrapped) when separate, else 0; otherwise
//!   min(amount - used, wrapped). It is the last thing a settle schedules (after its fee).
//! - Inline when the settle has the gas (`U1_NEED` left): `wrap.near_withdraw` (1 yocto), then
//!   `on_refund_unwrapped` logs `refund_unwrapped{client_order_id, amount, ok}` (FR4: a failed
//!   unwrap leaves the wNEAR, `ok: false`). Otherwise (no room in that shape's budget) the refund is
//!   recorded in `uw` (`refund_unwrap_pending{client_order_id, amount, pending}`) and the
//!   permissionless `unwrap_pending()` finishes it (W1).
//! - Neither needs RESERVE: 1 yocto out, NEAR in (the R4 reasoning).
//! - A 1.6.0-shaped settle (no `wrapped`) unwraps nothing (I7).
//!
//! v1.7 (C70-35, owner Q9 "sells pay native NEAR"; checklist docs/money-flows/wnear-unwrap-u1-u3.md §2e): the same
//! end for a sell whose venue pays wNEAR (`Settle::pays_wnear_out`: a RevShare curve sell, a Kelytra sell). One rule:
//! the settle unwraps the wNEAR this sell credited, last, inline or into `uw`, exactly as a U1 refund.
//! - `SettleArgs.unwrap_out`: set by `run` (0) when `AUTO_UNWRAP` is on at the entry; the venue's payout callback
//!   writes the credit: Kelytra the delivered `withdraw` (its `amount`, the exchange's word as the fee is,
//!   AUDIT-K1), RevShare the measured delta (`wrap.ft_balance_of` beside the sell and after it; the pad's
//!   `ft_transfer` lands in the sell's own chain, before the settle). A fee hop that unwrapped the fee from that
//!   wNEAR takes it off (`on_sell_fee`). wNEAR the account held before the sell is never converted.
//! - The gas is part of the sell's need (`run` refuses E_GAS without it, nothing moved): `SELL_UNWRAP_TGAS` for
//!   both, `MEASURE_TGAS` more for RevShare. Each callback of the settle carries it (`SettleArgs::hop_tgas`).
//! - RevShare's measure window is held by the `K_MEASURE` lock: a second measured sell is refused E_Q_BUSY at
//!   `run` while one is in flight (two windows would count each other's credit).
//! - Absent (a 1.6.0 receipt, `AUTO_UNWRAP` off, every other shape): nothing unwrapped, the proceeds stay wNEAR.
use crate::*;

/// The pending U1 refund (a u128, little-endian): written only by a settle that had no gas for the
/// unwrap; cleared by `unwrap_pending`.
pub(crate) const K_UNWRAP_PENDING: &[u8] = b"uw";
/// `on_refund_unwrapped`'s own burn (loading excluded), measured in the sandbox
/// (tests/tests/v170_unwrap.rs asserts it stays below), and its budget.
/// v1.7 (C70-42 slice B, B2): set by the WP5b 2x rule from its worst measured state, a full seen-id table at 2.0 MB:
/// 5.683 TGas burnt in all (tests/tests/v170_route_op.rs u1_report_at_full_seen_ids), so 2 x 5.683 - the 2.0 MB load
/// 2.178 - CB_MARGIN 2 = 7.19, rounded up (3 before: half its budget was 3.589)
pub(crate) const BURN_U1_CB: u64 = 8 * TGAS;
pub(crate) const GAS_U1_CB: u64 = cb_gas(BURN_U1_CB + CB_MARGIN);
/// What scheduling the unwrap takes from the settle that runs it: `near_withdraw`'s gas, the
/// report's budget and both actions' fees (GAS_PER_ACTION each, over-reserved: A12).
pub(crate) const U1_SCHEDULE: u64 = (GAS_NEAR_WITHDRAW + 2 * GAS_PER_ACTION) * TGAS + GAS_U1_CB;
/// The gas a settle must have left to unwrap inline: the schedule + 1 TGas for its last log.
pub(crate) const U1_NEED: u64 = U1_SCHEDULE + TGAS;
/// What `run` adds to a wrapping buy's settle budget when the execute's prepaid gas has room:
/// the need + the margin over the settle's own measured burn (CB_MARGIN).
pub(crate) const U1_GAS: u64 = U1_NEED + CB_MARGIN;
/// `on_unwrap_pending`'s own burn (loading excluded), measured as above, and its budget (it
/// schedules the unwrap and its report). v1.7 B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table: 3 -> 8 from 6.599 TGas at 2.0 MB, 5.983 net of
/// the two calls U1_SCHEDULE's action fees reserve (tests/tests/v170_route_op.rs u1_report_at_full_seen_ids).
pub(crate) const BURN_UNWRAP_PENDING_CB: u64 = 8 * TGAS;
pub(crate) const GAS_UNWRAP_PENDING_CB: u64 = cb_gas(BURN_UNWRAP_PENDING_CB + CB_MARGIN) + U1_SCHEDULE;
/// The wNEAR balance view of `unwrap_pending` and of a RevShare sell's measure.
pub(crate) const GAS_BALANCE_VIEW: u64 = 5 * TGAS;
/// v1.7 (C70-35): what a wNEAR-paid sell's settle carries for its unwrap, in whole TGas (the hop's unit): U1's
/// budget, rounded up.
pub const SELL_UNWRAP_TGAS: u64 = U1_GAS.div_ceil(TGAS);
/// v1.7 (C70-35): what `on_curve_settled` schedules for a RevShare sell's measure beyond its own budget: the after
/// view, `on_wnear_credited`'s own budget (a settle's, `GAS_CALLBACK`) and both actions.
pub const MEASURE_CB_TGAS: u64 = GAS_BALANCE_VIEW / TGAS + GAS_CALLBACK + 2 * GAS_PER_ACTION;
/// v1.7 (C70-35): what `run` adds for a RevShare sell's measure: the before view + its action + `MEASURE_CB_TGAS`.
pub const MEASURE_TGAS: u64 = GAS_BALANCE_VIEW / TGAS + GAS_PER_ACTION + MEASURE_CB_TGAS;
/// v1.7 (C70-35): the lock a RevShare sell's measure window holds (a pseudo key: `#` is in no account id, so no
/// token is ever locked by it; never "wrap.near", which would block every wNEAR trade).
pub(crate) const K_MEASURE: &str = "#wnear_out";

/// The refund a settle unwraps (module doc): `failed` / `used` as `finish_settle` got them.
pub fn refund(amount: u128, used: u128, failed: bool, wrapped: u128, separate: bool) -> u128 {
    let back = if failed {
        if separate {
            amount
        } else {
            0
        }
    } else {
        amount.saturating_sub(used)
    };
    back.min(wrapped)
}

pub(crate) fn pending() -> u128 {
    env::storage_read(K_UNWRAP_PENDING).and_then(|b| b.try_into().ok()).map(u128::from_le_bytes).unwrap_or(0)
}

fn event(name: &str, data: String) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{data}}}"
    ));
}

impl TradingAccount {
    /// The end of a settle that carries `wrapped` (module doc): unwrap the refund inline, or
    /// record it in `uw` when this receipt can't pay for the unwrap. True: the unwrap's report is
    /// to land and carries `mark` (C70-58).
    pub(crate) fn settle_unwrap(&self, client_order_id: &str, x: u128, mark: Option<U64>) -> bool {
        if x == 0 {
            return false;
        }
        let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
        if left >= U1_NEED && crate::free_liquid() >= 1 {
            self.unwrap_now(client_order_id, x, mark);
            return true;
        }
        let p = pending().saturating_add(x);
        env::storage_write(K_UNWRAP_PENDING, &p.to_le_bytes());
        event(
            "refund_unwrap_pending",
            format!(
                "{{\"client_order_id\":{},\"amount\":\"{x}\",\"pending\":\"{p}\"}}",
                jstr(client_order_id)
            ),
        );
        false
    }

    /// `wrap.near_withdraw{amount: x}` (1 yocto), then `on_refund_unwrapped`.
    fn unwrap_now(&self, id: &str, x: u128, mark: Option<U64>) {
        let me = env::current_account_id();
        let args = near_sdk::borsh::to_vec(&(id, U128(x), mark)).unwrap_or_else(|_| fail("E_JSON"));
        Promise::new(self.wrap.clone())
            .function_call(
                "near_withdraw",
                format!("{{\"amount\":\"{x}\"}}").into_bytes(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(GAS_NEAR_WITHDRAW),
            )
            .then(Promise::new(me).function_call(
                "on_refund_unwrapped",
                args,
                NearToken::from_yoctonear(0),
                Gas::from_gas(GAS_U1_CB),
            ))
            .detach();
    }

    /// Refused while closing (`E_CLOSING`, UNR-E-23), wNEAR is locked (`E_Q_BUSY`), or in flight (`E_IN_FLIGHT`).
    fn unwrap_pending_refusal(&self) -> Option<&'static str> {
        if crate::close::is_closing() {
            Some("E_CLOSING")
        } else if chain::busy(self.wrap.as_str()) {
            Some(chain::E_Q_BUSY)
        } else if upgrade::in_flight() {
            Some("E_IN_FLIGHT")
        } else if crate::free_liquid() < 1 {
            Some("E_RESERVE")
        } else {
            None
        }
    }
}

#[near]
impl TradingAccount {
    /// v1.7 (WP6, W-01): `refund_unwrapped{client_order_id, amount, ok}` after a U1 unwrap (`ok:
    /// false`: wrap.near refused it, e.g. the wNEAR was spent meanwhile; it stays wNEAR, FR4).
    #[private]
    pub fn on_refund_unwrapped(
        &mut self,
        #[serializer(borsh)] client_order_id: String,
        #[serializer(borsh)] amount: U128,
        #[serializer(borsh)] mark: Option<U64>,
    ) {
        upgrade::clear_in_flight(mark);
        let ok = near_sdk::is_promise_success();
        event(
            "refund_unwrapped",
            format!(
                "{{\"client_order_id\":{},\"amount\":\"{}\",\"ok\":{ok}}}",
                jstr(&client_order_id),
                amount.0
            ),
        );
    }

    /// v1.7 (WP6, W-01, plan §10 m5; permissionless): unwraps the refunds recorded in `uw` to the
    /// account itself: min(`uw`, the wNEAR balance), and clears `uw` either way. Refused while
    /// wNEAR is locked (`E_Q_BUSY`) or the account is in flight (`E_IN_FLIGHT`), and with nothing
    /// pending (`E_NOTHING_PENDING`). Any caller pays its gas; nothing else moves.
    pub fn unwrap_pending(&mut self) {
        if pending() == 0 {
            fail("E_NOTHING_PENDING");
        }
        if let Some(e) = self.unwrap_pending_refusal() {
            fail(e);
        }
        let need = GAS_BALANCE_VIEW + GAS_UNWRAP_PENDING_CB + 2 * GAS_PER_ACTION * TGAS;
        if env::prepaid_gas().as_gas() < need.saturating_add(env::used_gas().as_gas()) {
            fail("E_GAS");
        }
        let me = env::current_account_id();
        Promise::new(self.wrap.clone())
            .function_call(
                "ft_balance_of",
                format!("{{\"account_id\":\"{me}\"}}").into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_gas(GAS_BALANCE_VIEW),
            )
            .then(Promise::new(me).function_call(
                "on_unwrap_pending",
                b"{}".to_vec(),
                NearToken::from_yoctonear(0),
                Gas::from_gas(GAS_UNWRAP_PENDING_CB),
            ))
            .detach();
    }

    /// v1.7 (WP6): `unwrap_pending`'s second step, after the wNEAR balance read. Re-checks the
    /// refusals (an execute may have started since); then unwraps min(`uw`, balance), clears `uw`,
    /// `unwrap_pending{pending, amount}`. A refusal or an unreadable balance keeps `uw` and moves
    /// nothing (`unwrap_pending_refused{reason}`).
    #[private]
    pub fn on_unwrap_pending(&mut self) {
        let bal = match env::promise_result_checked(0, 64) {
            Ok(b) => near_sdk::serde_json::from_slice::<U128>(&b).ok().map(|x| x.0),
            Err(_) => None,
        };
        let refused = self.unwrap_pending_refusal().or(bal.is_none().then_some("E_BALANCE"));
        if let Some(r) = refused {
            return event("unwrap_pending_refused", format!("{{\"reason\":\"{r}\"}}"));
        }
        let p = pending();
        let x = p.min(bal.unwrap_or(0));
        env::storage_remove(K_UNWRAP_PENDING);
        event("unwrap_pending", format!("{{\"pending\":\"{p}\",\"amount\":\"{x}\"}}"));
        if x > 0 {
            // C70-58: no fire of its own: `unwrap_pending` runs only with nothing in flight
            self.unwrap_now("unwrap_pending", x, None);
        }
    }

    /// v1.7 (C70-35): a RevShare sell's measure, after `wrap.ft_balance_of(self)` (the sell's chain, the pad's wNEAR
    /// credit included, is done): the credit = the balance now − `before` (saturating; unreadable: 0, the proceeds
    /// stay wNEAR); frees the measure lock; then the settle as `on_curve_settled` would have run it, which unwraps the
    /// credit last (`settle_unwrap`).
    #[private]
    pub fn on_wnear_credited(
        &mut self,
        #[serializer(borsh)] settle: SettleArgs,
        #[serializer(borsh)] used: U128,
        #[serializer(borsh)] charged: U128,
        #[serializer(borsh)] bc: U128,
        #[serializer(borsh)] before: U128,
    ) {
        let after = match env::promise_result_checked(0, 64) {
            Ok(b) => near_sdk::serde_json::from_slice::<U128>(&b).ok().map(|x| x.0),
            Err(_) => None,
        };
        chain::unlock(K_MEASURE, &settle.client_order_id);
        let mut settle = settle;
        settle.unwrap_out = Some(U128(after.map_or(0, |a| a.saturating_sub(before.0))));
        self.finish_settle(settle, false, used.0, charged.0, bc.0);
    }

    /// v1.7 (WP6, W-01): the U1 refunds waiting for `unwrap_pending` (yocto wNEAR; 0 = none).
    pub fn get_unwrap_pending(&self) -> U128 {
        U128(pending())
    }
}
