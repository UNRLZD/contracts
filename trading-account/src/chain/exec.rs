//! Promise chains of `Chain`, `IntentsSwap` and the continuation (routing C.1, C.2.4). Every
//! callback is `#[private]` (no new device / relayer method). Every terminal path unlocks Q and
//! ends in `finish_settle` (execute paths) or a route state change (continuations).
use super::quote::{self, Checked};
use super::*;
use crate::policy::{bps, check_reserve, mul_div};
use crate::venues::Frozen;
use crate::{
    batch_for, fail, liquid_balance, ok, SettleArgs, TradingAccount, TradingAccountExt, GAS_CALLBACK,
};
use near_sdk::{env, near, Gas, GasWeight, NearToken, Promise, PromiseError};

/// Funding / pulling on the verifier (`ft_transfer_call` / `ft_withdraw`), as GAS_INTENTS_TRANSFER.
pub const GAS_VERIFIER: u64 = 50;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(crate = "near_sdk::serde")]
pub struct ChainSt {
    pub settle: SettleArgs,
    pub chain: Chain,
    pub rid: String,
    #[serde(default)]
    pub before: Option<U128>,
    /// liquid balance right after leg 1 was scheduled (a payable curve leg 1's refund)
    #[serde(default)]
    pub liquid: Option<U128>,
    /// leg 1: amount used and the NEAR-leg fee earned (buys)
    #[serde(default)]
    pub used1: Option<U128>,
    #[serde(default)]
    pub charged: Option<U128>,
    #[serde(default)]
    pub credited: Option<U128>,
    /// V16-09 (F1): the execute receipt's gas allowance (`venues::settle::gas_allowance`, per key kind
    /// since 1.7.0, X-19), the most this tx's gas
    /// refunds can add to the balance; never counted as a payable leg 1's refund.
    #[serde(default)]
    pub allowance: Option<U128>,
    /// v1.7 (WP5 5e, plan §3.3): the legs' venue rows as the dispatch resolved them (leg 1, then
    /// leg 2 unless it funds 1Click). Every step plans only against these; a 1.6.0 receipt has
    /// none and reads the base table in STATE, which never changes (I7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub venues: Option<Vec<Frozen>>,
    /// v1.7 (WP1, MS6): the receivers of the legs' planned storage pre-calls that a relayer fire
    /// dropped (past `side_deposits_per_target`); a leg is sent without them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<Vec<AccountId>>,
    /// v1.7 (A-04): Q's whole measured delta (after - before), written when Q's after-balance is read;
    /// an order fire holds and rebases the whole of it minus what leg 2 used (absent: a 1.6.0-shaped
    /// receipt, or Q's balance unreadable)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<U128>,
    /// v1.7 (O-04): an order's stored floor on leg 2's own input (`rr`), read at the dispatch
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<super::ChainRate>,
    /// v1.7 (WP3, receipt depth): leg 1's input token, locked from the execute until leg 1 has run (the
    /// lean Chain sends leg 1 from the execute, so the R2-05 send-time re-check is a lock instead);
    /// never wNEAR (no route or proof ever locks it)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_in: Option<String>,
    /// v1.7 (C70-40): leg 1's builder charge (buys), by the rule of `charged` (absent: no builder, or a
    /// 1.6.0 receipt)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bcharged: Option<U128>,
}

/// v1.7 (C70-42 slice B, B2; spec §2.6): a one-layer route's settle state, as `dispatch_route` writes it for
/// `on_route_settled` (B3 adds the per-middle and per-layer fields).
#[derive(near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Clone, Debug)]
#[cfg_attr(test, derive(near_sdk::serde::Serialize, near_sdk::serde::Deserialize))]
#[cfg_attr(test, serde(crate = "near_sdk::serde"))]
#[borsh(crate = "near_sdk::borsh")]
pub struct RouteSt {
    pub settle: SettleArgs,
    pub route: super::route::RouteOp,
    pub rid: String,
    /// liquid balance right after the legs were scheduled (a measured payable leg's refund)
    pub liquid: Option<U128>,
    /// the execute receipt's gas allowance (`ChainSt::allowance`)
    pub allowance: Option<U128>,
    /// the legs' venue rows as the dispatch resolved them, one per distinct venue
    pub venues: Option<Vec<Frozen>>,
    /// MS6: the storage pre-calls a relayer fire dropped
    pub skip: Option<Vec<AccountId>>,
    /// token_in, locked from the execute until the legs have run (never wNEAR)
    pub lock_in: Option<String>,
    /// a sell's fee base (min_final, or an order's floor when lower): what the reserved fee is earned against
    pub base: U128,
    /// B3 (spec §2.6): the layer whose results this callback reads (0-based)
    pub k: u8,
    /// per middle: its balance read at the execute (None: unreadable), what it credited once measured, and whether
    /// its branch is dead (held, or nothing sent to it: its consumers never run)
    pub before: Vec<Option<U128>>,
    pub credited: Vec<U128>,
    pub dead: Vec<bool>,
    /// per leg, in route order: the input it was sent (0: not sent), what it used once read, its gas (`LegInfo::gas`,
    /// what each callback's attach is summed from: `route::gas_after`)
    pub sent: Vec<U128>,
    pub used: Vec<U128>,
    pub lg: Vec<u64>,
    /// layer 1's totals: token_in used, our fee charged, the builder's, the unused input of the legs that spent
    /// wNEAR (the U1 cap); and Σ ⌈min_ℓ × used_ℓ / amount_ℓ⌉ over the legs that paid token_out so far
    pub used1: U128,
    pub charged: U128,
    pub bcharged: U128,
    pub unused_w: U128,
    pub out: U128,
    /// U1's unwrap gas, carried to the settle (`run`'s `u1_gas`); B4: + a measured route's tail (`MEASURE_CB_TGAS`)
    pub u1: u64,
    /// B4 (C70-35's rule): a measured route's wNEAR before its credit, read beside layer 1 (the execute's last
    /// result); None: unread, or unreadable (nothing is measured: the proceeds stay wNEAR)
    pub wbefore: Option<U128>,
    /// Slice C/D: per middle measured delta, whether before/after was unreadable, accumulated held amount
    /// & reason (excluding excess_mid), and layer-producer flow fraction phi_mid; plus per-leg stored rate floors
    /// and order-fire rebase count (`0` for device executes).
    #[cfg_attr(test, serde(default))]
    pub delta: Vec<U128>,
    #[cfg_attr(test, serde(default))]
    pub unreadable: Vec<bool>,
    #[cfg_attr(test, serde(default))]
    pub held: Vec<U128>,
    #[cfg_attr(test, serde(default))]
    pub held_reason: Vec<Option<String>>,
    #[cfg_attr(test, serde(default))]
    pub phi_mid: Vec<U128>,
    #[cfg_attr(test, serde(default))]
    pub rates: Vec<Option<ChainRate>>,
    #[cfg_attr(test, serde(default))]
    pub rebases: u64,
}

/// v1.7 (WP5 5e, plan §3.3 "Callbacks never re-plan from the effective table"): what a callback
/// plans against: the rows its dispatch froze, else (a 1.6.0 receipt, I7) the base table in STATE;
/// the fee its dispatch read, else STATE's. Review n5: `fee_bps` here only feeds the planning env
/// and `curve_fee`'s modes that don't read it; every charge comes from the settle's own `fee_bps`.
pub(crate) struct Fz<'a> {
    rows: venues::Rows<'a>,
    pub fee_bps: u16,
}

impl<'a> Fz<'a> {
    pub fn of(c: &'a TradingAccount, venues: Option<&[Frozen]>, fee_bps: Option<u16>) -> Self {
        let fee_bps = fee_bps.unwrap_or(c.fee.fee_bps);
        match venues {
            Some(v) => Fz {
                rows: venues::Rows {
                    allow: std::borrow::Cow::Owned(venues::allow_of(v)),
                    rules: std::borrow::Cow::Owned(v.to_vec()),
                },
                fee_bps,
            },
            None => Fz {
                rows: venues::Rows {
                    allow: std::borrow::Cow::Borrowed(&c.dex_allowlist),
                    rules: std::borrow::Cow::Borrowed(&[]),
                },
                fee_bps,
            },
        }
    }

    pub fn env<'b>(&'b self, c: &'b TradingAccount, me: &'b AccountId, now: u64) -> Env<'b> {
        Env {
            me,
            wrap: &c.wrap,
            allow: &self.rows,
            referrer: &c.fee.fee_recipient,
            fee_bps: self.fee_bps,
            now_ns: now,
        }
    }
}

fn tg(t: u64) -> Gas {
    Gas::from_tgas(t)
}

fn u128_result(max_len: usize) -> Result<Option<u128>, ()> {
    u128_result_at(0, max_len)
}

/// Result `i` of a joint promise: Err = Failed, Ok(None) = not a U128.
fn u128_result_at(i: u64, max_len: usize) -> Result<Option<u128>, ()> {
    match env::promise_result_checked(i, max_len) {
        Err(PromiseError::Failed) => Err(()),
        Ok(b) => Ok(near_sdk::serde_json::from_slice::<U128>(&b).ok().map(|x| x.0)),
        Err(_) => Ok(None),
    }
}

fn view_balance(q: &AccountId) -> near_sdk::PromiseIndex {
    let me = env::current_account_id();
    env::promise_create(
        q.clone(),
        "ft_balance_of",
        format!("{{\"account_id\":\"{me}\"}}").as_bytes(),
        NearToken::from_yoctonear(0),
        tg(GAS_CHAIN_VIEW),
    )
}

fn then_self(idx: near_sdk::PromiseIndex, method: &str, args: &str, gas: u64) -> near_sdk::PromiseIndex {
    env::promise_then(
        idx,
        env::current_account_id(),
        method,
        args.as_bytes(),
        NearToken::from_yoctonear(0),
        tg(gas),
    )
}

fn st_json(st: &ChainSt) -> String {
    near_sdk::serde_json::to_string(st).unwrap_or_else(|_| fail("E_JSON"))
}

/// The JSON object `obj` with one more field `key` = `v`, when there is one (a frozen entry rides
/// in a callback's args only where the dispatch resolved one; serialised once, as text).
pub(crate) fn with_field<T: Serialize>(mut obj: String, key: &str, v: Option<&T>) -> String {
    if let Some(v) = v {
        let j = near_sdk::serde_json::to_string(v).unwrap_or_else(|_| fail("E_JSON"));
        obj.pop();
        obj.push_str(&format!(",\"{key}\":{j}}}"));
    }
    obj
}

impl TradingAccount {
    /// TGas a leg attaches when scheduled (`leg_promise`). A curve leg attaches its whole plan:
    /// the trade call(s) at the op's gas, any registration the venue plans before them (an
    /// Aidols-family storage_deposit, GAS_VENUE_STORAGE) and an action fee per extra call
    /// (`curve_leg_gas`, as `run` budgets a curve op), not only the op's `gas`.
    /// v1.7 (WP5 5e): `e` = the rows the caller plans against (the dispatch's table, or a callback's
    /// frozen rows; never the live table from a callback).
    fn leg_gas(&self, e: &Env, l: &ChainLeg) -> u64 {
        match l {
            ChainLeg::FtTransferCall { gas, .. } | ChainLeg::PlachDepositNear { gas, .. } => gas.0 / TGAS,
            ChainLeg::CurveBuy(t) | ChainLeg::CurveSell(t) => {
                // leg 2 / a continuation swap is planned with a placeholder amount, as leg_info
                let tr = CurveTrade { amount: U128(t.amount.0.max(1)), ..t.clone() };
                venues::plan(e.allow, matches!(l, ChainLeg::CurveBuy(_)), &tr, &ctx(e))
                    .map_or(t.gas.0, |p| curve_leg_gas(&p, t.gas.0))
                    / TGAS
            }
            ChainLeg::IntentsFund { .. } => GAS_VERIFIER + GAS_CHAIN_CB + GAS_ACTION,
            ChainLeg::ShardsSell { gas, .. } => gas.0 / TGAS + GAS_SHARDS_Q_WITHDRAW,
            ChainLeg::ShardsBuy { gas, .. }
            | ChainLeg::PlachSwap { gas, .. }
            | ChainLeg::RheaSwap { gas, .. }
            | ChainLeg::DclSwap { gas, .. }
            | ChainLeg::AdapterSwap { gas, .. } => gas.0 / TGAS,
        }
    }

    /// Gas budgets (TGas). `.0`: what a Chain's dispatch schedules (v1.7, the lean Chain: Q's view,
    /// leg 1, Q's view after it, `on_chain_measured` with leg 2 and the settle, and their four action
    /// fees), the budget `run` and the tax gate attach for it. `.1` / `.2`: the 1.6.0 step callbacks'
    /// (`on_chain_leg1`, `on_chain_mid`), for a 1.6.0-shaped receipt that started on `on_chain_start`.
    /// `hop` = the settle's fee hop TGas (v1.6.1 FeeHop, C70-21), on top of `on_chain_settled` in both.
    pub(crate) fn budgets(&self, e: &Env, c: &Chain, hop: u64) -> (u64, u64, u64) {
        let l2 = self.leg_gas(e, &c.leg2);
        // a 1.6.0-shaped receipt holds 1.6.0's step budgets: GAS_CHAIN_CB_160, never this code's GAS_CHAIN_CB
        let mid = GAS_CHAIN_CB_160 + l2 + GAS_CHAIN_CB_160 + hop + 2 * GAS_ACTION;
        let leg1 = GAS_CHAIN_CB_160 + GAS_CHAIN_VIEW + mid + 2 * GAS_ACTION;
        let lean = 2 * GAS_CHAIN_VIEW + self.leg_gas(e, &c.leg1) + measured_gas(l2) + hop + 4 * GAS_ACTION;
        (lean, leg1, mid)
    }

    /// What a leg used of `amount`: ft_transfer_call legs report it (resolve), other calls are
    /// all-or-nothing (a failed receipt is caught before this: every caller maps it to 0).
    /// v1.7 (C70-42 slice B L2): one arm per leg kind, no wildcard, so a new kind must say which it is.
    fn leg_used(&self, e: &Env, l: &ChainLeg, amount: u128, r: Option<u128>) -> u128 {
        let reports = match l {
            // the token's ft_resolve_transfer: a Plach nep141 leg's ft_on_transfer keeps all (unused 0) and a
            // refusal refunds (used 0); typed Rhea classic / DCL legs are sent the same way
            ChainLeg::FtTransferCall { .. }
            | ChainLeg::ShardsBuy { .. }
            | ChainLeg::PlachSwap { .. }
            | ChainLeg::RheaSwap { .. }
            | ChainLeg::DclSwap { .. }
            | ChainLeg::AdapterSwap { .. } => true,
            ChainLeg::CurveBuy(t) | ChainLeg::CurveSell(t) => {
                let tr = CurveTrade { amount: U128(amount.max(1)), ..t.clone() };
                venues::plan(e.allow, matches!(l, ChainLeg::CurveBuy(_)), &tr, &ctx(e))
                    .is_ok_and(|p| matches!(p.settle, venues::Settle::Wrap | venues::Settle::Token))
            }
            // deposit_near returns () (None: the whole amount); a Shards sell reverts its batch when refused; a
            // 1Click fund is the whole quote or a failed receipt
            ChainLeg::PlachDepositNear { .. }
            | ChainLeg::ShardsSell { .. }
            | ChainLeg::IntentsFund { .. } => false,
        };
        if reports {
            r.map_or(amount, |u| u.min(amount))
        } else {
            amount
        }
    }

    /// Schedules one leg with input `amount` (`q` = the route's quote token, `rid` its id);
    /// returns its last promise. `e` = the callback's frozen rows (WP5 5e). v1.7 (the lean Chain):
    /// `after` = the leg's receipts wait for that promise (Q's balance read before leg 1); None = now.
    /// v1.7 (WP1, MS6): `skip` = storage pre-calls (by receiver) the fire dropped.
    #[allow(clippy::too_many_arguments)]
    fn leg_promise(
        &self,
        e: &Env,
        l: &ChainLeg,
        amount: u128,
        q: &AccountId,
        rid: &str,
        skip: &[AccountId],
        after: Option<near_sdk::PromiseIndex>,
    ) -> near_sdk::PromiseIndex {
        let now = env::block_timestamp();
        let call = |rcv: AccountId, method: &str, args: String, deposit: u128, gas: Gas| match after {
            Some(j) => {
                env::promise_then(j, rcv, method, args.as_bytes(), NearToken::from_yoctonear(deposit), gas)
            }
            None => {
                env::promise_create(rcv, method, args.as_bytes(), NearToken::from_yoctonear(deposit), gas)
            }
        };
        let batch = |batches: &mut Vec<(AccountId, near_sdk::PromiseIndex)>, rcv: AccountId| match after {
            None => batch_for(batches, rcv),
            Some(j) => match batches.iter().find(|(a, _)| a == &rcv) {
                Some((_, i)) => *i,
                None => {
                    let i = env::promise_batch_then(j, &rcv);
                    batches.push((rcv, i));
                    i
                }
            },
        };
        match l {
            ChainLeg::FtTransferCall { token, receiver_id, msg: m, gas, .. } => call(
                token.clone(),
                "ft_transfer_call",
                format!(
                    "{{\"receiver_id\":\"{}\",\"amount\":\"{}\",\"msg\":{}}}",
                    receiver_id,
                    amount,
                    crate::jstr(m)
                ),
                1,
                Gas::from_gas(gas.0),
            ),
            // v1.7 (C3, NL-03): the operations built for exactly `amount` (never patched)
            ChainLeg::PlachSwap { dex, swaps, min_out, gas } => {
                let token = super::plach_leg_input(swaps).unwrap_or_else(|| fail(crate::msg::E_BAD_MSG));
                call(
                    token,
                    "ft_transfer_call",
                    format!(
                        "{{\"receiver_id\":\"{dex}\",\"amount\":\"{amount}\",\"msg\":{}}}",
                        crate::jstr(&super::plach_leg_msg(swaps, amount, min_out.0))
                    ),
                    1,
                    Gas::from_gas(gas.0),
                )
            }
            ChainLeg::CurveBuy(t) | ChainLeg::CurveSell(t) => {
                let tr = CurveTrade { amount: U128(amount), ..t.clone() };
                let p = ok(venues::plan(e.allow, matches!(l, ChainLeg::CurveBuy(_)), &tr, &ctx(e)));
                let mut batches = vec![];
                let mut last = None;
                let trade = p.calls.last().map(|c| c.receiver.clone());
                for c in &p.calls {
                    if c.method == "storage_deposit"
                        && Some(&c.receiver) != trade.as_ref()
                        && skip.contains(&c.receiver)
                    {
                        continue;
                    }
                    let idx = batch(&mut batches, c.receiver.clone());
                    env::promise_batch_action_function_call_weight(
                        idx,
                        c.method,
                        c.args.as_bytes(),
                        NearToken::from_yoctonear(c.deposit),
                        Gas::from_gas(c.gas),
                        GasWeight(0),
                    );
                    last = Some(idx);
                }
                last.unwrap_or_else(|| fail("E_BAD_OP"))
            }
            ChainLeg::PlachDepositNear { dex, msg: m, gas, .. } => call(
                dex.clone(),
                "deposit_near",
                format!("{{\"operations\":{m}}}"),
                amount,
                Gas::from_gas(gas.0),
            ),
            ChainLeg::ShardsSell { token, min_out, gas, .. } => {
                let idx = batch(&mut vec![], token.clone());
                let sell = format!(
                    "{{\"amount\":\"{amount}\",\"min_amount_out\":\"{}\",\"max_total_fee_bps\":{},\"deadline_ns\":\"{}\"}}",
                    min_out.0,
                    crate::SHARDS_MAX_TOTAL_FEE_BPS,
                    crate::shards_deadline(now)
                );
                for (m, a, g) in [
                    ("sell_exact_in", sell, Gas::from_gas(gas.0)),
                    ("withdraw_quote", "{}".to_string(), tg(GAS_SHARDS_Q_WITHDRAW)),
                ] {
                    env::promise_batch_action_function_call_weight(
                        idx,
                        m,
                        a.as_bytes(),
                        NearToken::from_yoctonear(1),
                        g,
                        GasWeight(0),
                    );
                }
                idx
            }
            ChainLeg::ShardsBuy { token, min_out, gas, .. } => {
                let m = format!(
                    "{{\"v\":1,\"action\":\"buy\",\"order_id\":{},\"min_amount_out\":\"{}\",\"max_total_fee_bps\":{},\"deadline_ns\":\"{}\"}}",
                    crate::jstr(rid),
                    min_out.0,
                    crate::SHARDS_MAX_TOTAL_FEE_BPS,
                    crate::shards_deadline(now)
                );
                call(
                    q.clone(),
                    "ft_transfer_call",
                    format!(
                        "{{\"receiver_id\":\"{token}\",\"amount\":\"{amount}\",\"msg\":{}}}",
                        crate::jstr(&m)
                    ),
                    1,
                    Gas::from_gas(gas.0),
                )
            }
            // v1.7 (C70-42): a route's typed Rhea legs are never a Chain's (`leg_info`); their send is the route
            // dispatch's (a later slice), and `run` refuses `Op::Route` until it is built
            ChainLeg::IntentsFund { .. }
            | ChainLeg::RheaSwap { .. }
            | ChainLeg::DclSwap { .. }
            | ChainLeg::AdapterSwap { .. } => fail(E_CHAIN_LEG),
        }
    }

    /// NEAR fee transfer (skipped, and logged, if it would dip below RESERVE, as finish_settle).
    fn pay_fee(&self, rid: &str, x: u128) {
        if x == 0 {
            return;
        }
        // UNR-G-05: enforce `free_liquid()` (deducting pending_key_hold alongside escrow_total)
        if check_reserve(crate::free_liquid(), x).is_err() {
            route_event(
                "fee_skipped",
                &format!(
                    "{{\"client_order_id\":{},\"fee\":\"{x}\",\"reason\":\"reserve\"}}",
                    crate::jstr(rid)
                ),
            );
            return;
        }
        Promise::new(self.fee.fee_recipient.clone()).transfer(NearToken::from_yoctonear(x)).detach();
        // v1.7 (X-12): every route fee payment is an event ("Fees paid", referral accrual)
        route_event("fee_paid", &format!("{{\"id\":{},\"amount\":\"{x}\"}}", crate::jstr(rid)));
    }

    /// v1.7 (A-02): the bounded sweep every door that carries its caller's gas runs (`sweep_batch`, a live limit read
    /// tolerantly: recovery never depends on the config). queue-contract WP5b W20 (CTO 25 Nov 13:38Z): it closes only
    /// on gas beyond `keep`, what the rest of its door needs (the ops' or calls' gas it schedules and its own budget),
    /// and reads nothing, the limit included, when there is none (`sweep_fits`). No op depends on it: a route it
    /// leaves is closed by a later call with the same fee (`expire_routes`). Returns how many it closed.
    pub(crate) fn sweep(&self, keep: u64) -> usize {
        self.sweep_room(keep, 0, keep)
    }

    /// W20: `sweep`, its first `need` closes allowed down to `need_keep`: a new route's room (`listing_need`), the
    /// op's own closes (`close_expired`).
    pub(crate) fn sweep_room(&self, keep: u64, need: usize, need_keep: u64) -> usize {
        if !sweep_fits(if need > 0 { need_keep } else { keep }) {
            return 0;
        }
        let batch = self.route_limit(crate::platform::model::L_SWEEP_BATCH);
        close_expired(
            &self.fee.fee_recipient,
            usize::try_from(batch).unwrap_or(usize::MAX),
            keep,
            need,
            need_keep,
        )
    }

    /// v1.7 (WP2): a limit of the effective config, read tolerantly (its default when a record
    /// can't be read).
    pub(crate) fn route_limit(&self, i: usize) -> u128 {
        crate::platform::dispatch::limit_tolerant(
            i,
            &self.dex_allowlist,
            self.fee.fee_bps,
            &self.fee.fee_recipient,
        )
    }

    /// v1.7 (WP2): a feature bit of the effective config, read tolerantly (off when a record can't
    /// be read: 1.6.0's behaviour).
    pub(crate) fn route_feature(&self, bit: u8) -> bool {
        crate::platform::dispatch::feature_tolerant(
            bit,
            &self.dex_allowlist,
            self.fee.fee_bps,
            &self.fee.fee_recipient,
        )
    }

    /// v1.7 (A-02): `max_listed_routes` (grandfathered: checked when a new intents route is
    /// listed, never for one already listed).
    pub(crate) fn listing_ok(&self) -> bool {
        listing_room(
            usize::try_from(self.route_limit(crate::platform::model::L_MAX_LISTED_ROUTES))
                .unwrap_or(usize::MAX),
        )
    }

    /// W20: how many routes a new listing needs closed for room under `max_listed_routes` (0: it has room).
    pub(crate) fn listing_need(&self) -> usize {
        let max = usize::try_from(self.route_limit(crate::platform::model::L_MAX_LISTED_ROUTES))
            .unwrap_or(usize::MAX);
        (route_index().len() + 1).saturating_sub(max)
    }

    /// `run` step 7 for `Op::Chain` (validated by check_chain): lock Q, read its balance, go.
    /// `venues` = the legs' rows the dispatch resolved (None: a 1.6.0 gated fire, the base table).
    /// v1.7 (WP1, MS6): `skip` = the legs' storage pre-calls the fire dropped.
    ///
    /// v1.7 (WP3, receipt depth; docs/audit/trade-kpi-baseline.md §1.1): the lean Chain. The dispatch itself
    /// schedules every step up to leg 2: Q's balance view, then leg 1 (its receipts wait for the view), then Q's
    /// view again once leg 1 has resolved, and `on_chain_measured` on all three results, which sends leg 2.
    /// 1.6.0 spent three callbacks and a view between the legs (`on_chain_start`, `on_chain_leg1`,
    /// `on_chain_mid`); this spends one. The execute's pre-ops (the wrap, registrations) leave before leg 1 in
    /// the same outgoing order as 1.6.0's: leg 1's receipts are this receipt's too, created after them, and
    /// wait for the view (a wrap's `near_deposit` and leg 1's `ft_transfer_call` travel to wrap.near in creation
    /// order). Leg 1's native NEAR leaves in this receipt, under its reserve check (A-07 by construction), and
    /// leg 1's input token (unless wNEAR) is locked until it has run (R2-05 by a lock: no other route or Nearrr
    /// proof may read it while it moves). Q stays locked to the settle, as 1.6.0.
    pub(crate) fn dispatch_chain(
        &mut self,
        c: Chain,
        settle: &str,
        rid: &str,
        venues: Option<Vec<Frozen>>,
        skip: Vec<AccountId>,
    ) {
        let settle: SettleArgs =
            near_sdk::serde_json::from_slice(settle.as_bytes()).unwrap_or_else(|_| fail("E_JSON"));
        self.dispatch_chain_settle(c, settle, rid, venues, skip);
    }

    pub(crate) fn dispatch_chain_settle(
        &mut self,
        c: Chain,
        settle: SettleArgs,
        rid: &str,
        venues: Option<Vec<Frozen>>,
        skip: Vec<AccountId>,
    ) {
        lock(c.q.as_str(), rid);
        // A1 (R2-09), C70-58: the Chain's settle ends this fire's mark; until then its fallback is its locks' TTL
        crate::upgrade::extend_in_flight(settle.mark, LOCK_TTL_BLOCKS);
        let me = env::current_account_id();
        let fz = Fz::of(self, venues.as_deref(), settle.fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        let l1 = ok(leg_info(&e, &c.leg1, false));
        let l2gas = self.leg_gas(&e, &c.leg2);
        let amount = leg1_amount(&c.leg1);
        let lock_in = (l1.token_in != self.wrap.as_str()).then(|| l1.token_in.clone());
        if let Some(t) = &lock_in {
            lock(t, rid);
        }
        // O-04: an order's floor on leg 2's own input, frozen for this fire
        let rate = settle.order_id.and_then(|id| super::load_rate(id.0));
        let q = c.q.clone();
        let mut st = ChainSt {
            settle,
            chain: c,
            rid: rid.to_string(),
            before: None,
            liquid: None,
            used1: None,
            charged: None,
            credited: None,
            allowance: Some(U128(venues::settle::gas_allowance())),
            venues: None,
            skip: (!skip.is_empty()).then_some(skip),
            delta: None,
            rate,
            lock_in,
            bcharged: None,
        };
        let v = view_balance(&q);
        let skip = st.skip.clone().unwrap_or_default();
        let l1p = self.leg_promise(&e, &st.chain.leg1, amount, &q, rid, &skip, Some(v));
        // a payable leg 1's refund is measured from here (its deposit has left this receipt)
        st.liquid = Some(U128(liquid_balance()));
        st.venues = venues;
        let after = env::promise_then(
            l1p,
            q,
            "ft_balance_of",
            format!("{{\"account_id\":\"{me}\"}}").as_bytes(),
            NearToken::from_yoctonear(0),
            tg(GAS_CHAIN_VIEW),
        );
        let all = env::promise_and(&[v, l1p, after]);
        env::promise_then(
            all,
            me,
            "on_chain_measured",
            format!("{{\"st\":{}}}", st_json(&st)).as_bytes(),
            NearToken::from_yoctonear(0),
            Gas::from_gas((measured_gas(l2gas) + st.settle.hop_tgas()) * TGAS),
        );
    }

    /// v1.7 (C70-42 slice B, B2 + B3; spec §2.2): `run` step 7 for a device `Op::Route`. Locks token_in (unless wNEAR,
    /// as the lean Chain's `lock_in`) and every middle (each held to the callback that has read its consumers), reads
    /// one before per middle, sends layer 1's legs (each lowered for its own amount and minimum, `route::lower`, the
    /// builder rule 9 re-parsed) after the befores, one after-view per middle layer 1 produces, then the callback
    /// reading layer 1 (`on_route_layer`; `on_route_settled` for a one-layer route, which has no middles and sends from
    /// this receipt as B2 did) with its whole attach (`route::gas_after`), the settle's hop / builder tail and `u1`
    /// (U1's unwrap gas, `run`'s `u1_gas`: 0 when the execute had no room). `rows` = the legs' venue rows the dispatch
    /// froze; `base` = a sell's fee base; `lg` = each leg's gas (`LegInfo::gas` from `check_route`, route order).
    pub(crate) fn dispatch_route(
        &mut self,
        r: route::RouteOp,
        settle: &str,
        rid: &str,
        rows: Vec<Frozen>,
        skip: Vec<AccountId>,
        (base, u1, lg, rates, rebases): (u128, u64, Vec<u64>, Vec<Option<ChainRate>>, u64),
    ) {
        let settle: SettleArgs =
            near_sdk::serde_json::from_slice(settle.as_bytes()).unwrap_or_else(|_| fail("E_JSON"));
        // C70-58: the route's settle ends this fire's mark; until then its fallback is its locks' TTL (each layer
        // callback extends it as it renews them)
        crate::upgrade::extend_in_flight(settle.mark, LOCK_TTL_BLOCKS);
        let me = env::current_account_id();
        let fz = Fz::of(self, Some(&rows), settle.fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        let lock_in = (r.token_in != self.wrap).then(|| r.token_in.to_string());
        if let Some(t) = &lock_in {
            lock(t, rid);
        }
        let mids: Vec<AccountId> = route::mids_of(&r).iter().map(|(_, m)| m.token.clone()).collect();
        for t in &mids {
            lock(t.as_str(), rid);
        }
        let befores: Vec<near_sdk::PromiseIndex> = mids.iter().map(view_balance).collect();
        let after = (!befores.is_empty()).then(|| joint(&befores));
        let legs = &r.layers[0].legs;
        let mut sent = vec![U128(0); lg.len()];
        let idx: Vec<near_sdk::PromiseIndex> = legs
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let route::LegIn::Exact { amount, min_out } = &l.input else { fail(route::E_ROUTE_SHAPE) };
                let tout = match l.to {
                    0 => r.token_out.clone(),
                    m => mids[usize::from(m) - 1].clone(),
                };
                let body = ok(route::lower(&e, &l.leg, true, &r.token_in, &tout, amount.0, min_out.0));
                sent[i] = *amount;
                self.leg_promise(&e, &body, amount.0, &r.token_in, rid, &skip, after)
            })
            .collect();
        // a measured payable leg's refund is measured from here (its deposit has left this receipt)
        let liquid = liquid_balance();
        let afters: Vec<near_sdk::PromiseIndex> = if r.layers[0].mids.is_empty() {
            vec![]
        } else {
            let legs_done = joint(&idx);
            r.layers[0].mids.iter().map(|m| balance_after(legs_done, &m.token)).collect()
        };
        let gas = ok_gas(route::gas_after_at(&r, &lg, 0, rebases)) + settle.hop_tgas() * TGAS + u1;
        let (m, n) = (mids.len(), lg.len());
        let one = r.layers.len() == 1;
        let st = RouteSt {
            settle,
            rid: rid.to_string(),
            liquid: Some(U128(liquid)),
            allowance: Some(U128(venues::settle::gas_allowance())),
            venues: Some(rows),
            skip: (!skip.is_empty()).then_some(skip),
            lock_in,
            base: U128(base),
            k: 0,
            before: vec![None; m],
            credited: vec![U128(0); m],
            dead: vec![false; m],
            // a one-layer route keeps B2's state (its settle reads its results by position)
            sent: if one { vec![] } else { sent },
            used: if one { vec![] } else { vec![U128(0); n] },
            lg: if one { vec![] } else { lg },
            used1: U128(0),
            charged: U128(0),
            bcharged: U128(0),
            unused_w: U128(0),
            out: U128(0),
            u1: if one { 0 } else { u1 },
            wbefore: None,
            delta: if one { vec![] } else { vec![U128(0); m] },
            unreadable: if one { vec![] } else { vec![false; m] },
            held: if one { vec![] } else { vec![U128(0); m] },
            held_reason: if one { vec![] } else { vec![None; m] },
            phi_mid: if one { vec![] } else { vec![U128(0); m] },
            rates: if one { vec![] } else { rates },
            rebases,
            route: r,
        };
        // B4: a measured route (`unwrap_out`: a wNEAR-forced token_out leg, AUTO_UNWRAP on; `run` took K_MEASURE)
        // reads wNEAR beside layer 1, as C70-35's sell does beside the sell, the last result of this callback
        let wbefore = st.settle.unwrap_out.is_some().then(|| view_balance(&self.wrap));
        let all: Vec<near_sdk::PromiseIndex> =
            befores.into_iter().chain(idx).chain(afters).chain(wbefore).collect();
        let method = if one { "on_route_settled" } else { "on_route_layer" };
        let args = near_sdk::borsh::to_vec(&st).unwrap_or_else(|_| fail("E_STATE"));
        env::promise_then(joint(&all), me, method, &args, NearToken::from_yoctonear(0), Gas::from_gas(gas));
    }

    /// v1.7 (WP5 5e): the venues a Chain's legs send into (leg 1, and leg 2 unless it funds 1Click),
    /// planned against the rows its dispatch froze (else the base table, a 1.6.0 receipt).
    pub(crate) fn chain_leg_venues(
        &self,
        c: &Chain,
        venues: Option<&[Frozen]>,
        fee_bps: Option<u16>,
    ) -> Vec<String> {
        let me = env::current_account_id();
        let fz = Fz::of(self, venues, fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        [leg_info(&e, &c.leg1, false), leg_info(&e, &c.leg2, true)]
            .into_iter()
            .filter_map(|l| l.ok().map(|l| l.dex.to_string()))
            .collect()
    }

    /// Leg 1's input token (planned against the frozen rows), for the gate's lock re-check.
    pub(crate) fn chain_leg1_input(
        &self,
        c: &Chain,
        venues: Option<&[Frozen]>,
        fee_bps: Option<u16>,
    ) -> Option<String> {
        let me = env::current_account_id();
        let fz = Fz::of(self, venues, fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        leg_info(&e, &c.leg1, false).ok().map(|l| l.token_in)
    }

    /// Leg 1's input token is free again (the lean Chain locked it until leg 1 ran).
    fn release_in(st: &ChainSt) {
        if let Some(t) = &st.lock_in {
            unlock(t, &st.rid);
        }
    }

    /// A terminal failure before anything reached Q: settle as a failed swap, unlock.
    fn chain_failed(&mut self, st: ChainSt, used: u128) {
        unlock(st.chain.q.as_str(), &st.rid);
        Self::release_in(&st);
        let failed = used == 0;
        self.finish_settle(st.settle, failed, used, 0, 0);
    }

    /// Q stays in the wallet for this route (`route_held`); the NEAR leg's fee (buys) is earned.
    /// v1.7 (A-04): an order fire holds the whole measured delta minus what leg 2 used (`credited` + the Q
    /// above `max_mid`) and rebases its order onto it (`rebase_order`); a device Chain holds `credited`, as 1.6.0.
    fn chain_held(&mut self, st: ChainSt, credited: u128, reason: &str) {
        let q = st.chain.q.clone();
        unlock(q.as_str(), &st.rid);
        Self::release_in(&st);
        let order = st.settle.order_id.is_some();
        let held = if order {
            credited.saturating_add(st.delta.map_or(0, |d| d.0.saturating_sub(st.chain.max_mid.0)))
        } else {
            credited
        };
        let (rid, keep) = if order { self.rebase_order(&st, held, reason) } else { (st.rid.clone(), false) };
        if held > 0 {
            let r = Route {
                kind: RouteKind::Chain,
                q: q.clone(),
                origin: q.clone(),
                deposit_address: String::new(),
                funded: U128(0),
                quote_amount: U128(0),
                q_min: st.chain.min_mid,
                q_quoted: st.chain.max_mid,
                slippage_bps: 0,
                fee_escrow: U128(0),
                cont: None,
                cont_deadline_ns: U64(0),
                quote_deadline_ns: U64(0),
                credited: U128(held),
                spent: U128(0),
                state: RouteState::Held,
                cont_id: U64(0),
                pending: false,
                pending_height: U64(0),
            };
            // a full route table must not lose the settlement: log only
            if let Err(e) = save_route(&rid, &r) {
                route_event(
                    "route_not_stored",
                    &format!("{{\"id\":{},\"error\":\"{e}\"}}", crate::jstr(&rid)),
                );
            }
        }
        route_event(
            "route_held",
            &format!(
                "{{\"id\":{},\"q\":\"{q}\",\"amount\":\"{held}\",\"reason\":\"{reason}\"}}",
                crate::jstr(&rid)
            ),
        );
        let used1 = st.used1.map_or(st.settle.amount.0, |u| u.0);
        let charged = st.charged.map_or(0, |c| c.0);
        // v1.7 (C70-40): the builder's leg-1 charge (buys), earned as ours
        let bc = st.bcharged.map_or(0, |c| c.0);
        self.finish_settle_keep(st.settle, false, used1, charged, bc, keep);
    }

    /// v1.7 (A-04, checklist §2b): an order fire whose leg 2 used all of `credited` while Q arrived above it
    /// (`max_mid`): the rest is recorded Held (`excess_mid`) under the fire's route id + `:x`, added to a
    /// Held record already there, never left untracked.
    fn chain_excess(&mut self, st: &ChainSt, x: u128) {
        let rid = format!("{}:x", st.rid);
        let mut r = load_route(&rid).filter(|r| r.state == RouteState::Held).unwrap_or(Route {
            kind: RouteKind::Chain,
            q: st.chain.q.clone(),
            origin: st.chain.q.clone(),
            deposit_address: String::new(),
            funded: U128(0),
            quote_amount: U128(0),
            q_min: U128(0),
            q_quoted: U128(0),
            slippage_bps: 0,
            fee_escrow: U128(0),
            cont: None,
            cont_deadline_ns: U64(0),
            quote_deadline_ns: U64(0),
            credited: U128(0),
            spent: U128(0),
            state: RouteState::Held,
            cont_id: U64(0),
            pending: false,
            pending_height: U64(0),
        });
        r.credited = U128(r.credited.0.saturating_add(x));
        if let Err(e) = save_route(&rid, &r) {
            route_event("route_not_stored", &format!("{{\"id\":{},\"error\":\"{e}\"}}", crate::jstr(&rid)));
        }
        route_event(
            "route_held",
            &format!(
                "{{\"id\":{},\"q\":\"{}\",\"amount\":\"{x}\",\"reason\":\"excess_mid\"}}",
                crate::jstr(&rid),
                st.chain.q
            ),
        );
    }

    /// Leg 1's result `r` (resolve's used amount where the leg reports one): its use and the NEAR leg's fee
    /// (buys) into `st`. False: nothing reached Q (a failed leg; a pad that refunded the whole buy).
    fn leg1_done(&self, st: &mut ChainSt, r: Option<u128>) -> bool {
        let amount = st.settle.amount.0;
        let me = env::current_account_id();
        let fz = Fz::of(self, st.venues.as_deref(), st.settle.fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        let used = self.leg_used(&e, &st.chain.leg1, amount, r);
        if used == 0 {
            return false;
        }
        // the NEAR leg (buys), from the normalised plan (V16-04): a payable curve leg 1's refund
        // is a measured delta net of the gas allowance (V16-09), settled by the same rule as a
        // single-hop curve buy (`curve_fee`); a reporting leg charges pro rata on what it used
        let li = leg_info(&e, &st.chain.leg1, false).ok();
        let fee = st.settle.fee.0;
        // v1.7 (C70-40): the builder's charge by the same rule on its own reserve
        let b = st.settle.builder.as_ref();
        let (used, charged, bc) = match li.as_ref().and_then(|l| l.measured) {
            Some(mode) => {
                let delta = liquid_balance()
                    .saturating_sub(st.liquid.map_or(u128::MAX, |l| l.0))
                    .saturating_sub(st.allowance.map_or(0, |a| a.0));
                let (u, c) = venues::settle::curve_fee(mode, amount, fee, fz.fee_bps, delta, 0);
                let bc = crate::builder::charge(b, |f, reserved| {
                    venues::settle::curve_charge(mode, amount, reserved, delta, 0, |x| {
                        crate::builder::fee_of(x, f)
                    })
                    .1
                });
                (u.min(used), c, bc)
            }
            None if li.as_ref().is_some_and(|l| l.near_in) => (
                used,
                mul_div(fee, used, amount),
                crate::builder::charge(b, |_, reserved| mul_div(reserved, used, amount)),
            ),
            None => (used, 0, 0),
        };
        if used == 0 {
            // the pad refunded the whole buy (near_in_full): nothing reached Q
            return false;
        }
        st.used1 = Some(U128(used));
        st.charged = Some(U128(charged));
        st.bcharged = b.map(|_| U128(bc));
        true
    }

    /// Chain step "mid" (1.6.0's `on_chain_mid`, shared with `on_chain_measured`): Q's after-balance
    /// (None = unreadable) -> credited = min(delta, max_mid) -> leg 2 (or hold).
    fn chain_mid(&mut self, mut st: ChainSt, after: Option<u128>) {
        let Some(after) = after else {
            return self.chain_held(st, 0, "not_delivered");
        };
        let delta = after.saturating_sub(st.before.map_or(u128::MAX, |b| b.0));
        st.delta = Some(U128(delta));
        let credited = delta.min(st.chain.max_mid.0);
        if credited == 0 {
            return self.chain_held(st, 0, "not_delivered");
        }
        if credited < st.chain.min_mid.0 {
            return self.chain_held(st, credited, "below_mid");
        }
        // C70-58: the lock released by the owner or past its TTL: Q may be theirs now, nothing sends it
        if !holds(st.chain.q.as_str(), &st.rid) {
            return self.chain_held(st, credited, "lock_lost");
        }
        st.credited = Some(U128(credited));
        if let ChainLeg::IntentsFund { signed_quote, signature } = st.chain.leg2.clone() {
            // V16-05: never fund a quote whose route (and continuation id) can't be stored. v1.7
            // (A-02): nor one the listing cap refuses (no sweep in a callback: its execute swept)
            if !route_slot_free() || !self.listing_ok() {
                return self.chain_held(st, credited, "routes_full");
            }
            // re-check at funding time (the quote must still be valid and unused)
            let me = env::current_account_id();
            let now = env::block_timestamp();
            let fz = Fz::of(self, st.venues.as_deref(), st.settle.fee_bps);
            let e = fz.env(self, &me, now);
            let ch = match quote::check_sell(
                &e,
                &signed_quote,
                &signature,
                &st.chain.q,
                st.chain.min_mid.0,
                st.chain.min_final.0,
            ) {
                Ok(c) => c,
                Err(_) => return self.chain_held(st, credited, "quote_invalid"),
            };
            if credited < ch.min_amount_in
                || credited > ch.amount
                || quote::scaled(ch.min_amount_out, credited, ch.amount) < st.chain.min_final.0
            {
                return self.chain_held(st, credited, "below_mid");
            }
            // v1.7 (A-09): the marker lives about an hour (issue time), not to the signed deadline
            if crate::intents::mark_quote_used(
                &ch.deposit_address,
                quote::trade_marker_keep(ch.issued_ns),
                now,
            )
            .is_err()
            {
                return self.chain_held(st, credited, "quote_invalid");
            }
            let p = env::promise_create(
                st.chain.q.clone(),
                "ft_transfer_call",
                format!(
                    "{{\"receiver_id\":\"{}\",\"amount\":\"{}\",\"msg\":\"{}\"}}",
                    crate::verifier(),
                    credited,
                    ch.deposit_address
                )
                .as_bytes(),
                NearToken::from_yoctonear(1),
                tg(GAS_VERIFIER),
            );
            #[derive(near_sdk::serde::Serialize)]
            #[serde(crate = "near_sdk::serde")]
            struct ChainFundedArgs<'a> {
                st: &'a ChainSt,
                quote: QuoteRec,
            }
            let args =
                near_sdk::serde_json::to_string(&ChainFundedArgs { st: &st, quote: QuoteRec::from(&ch) })
                    .unwrap_or_else(|_| fail("E_JSON"));
            then_self(p, "on_chain_funded", &args, GAS_CHAIN_CB);
            return;
        }
        let me = env::current_account_id();
        let fz = Fz::of(self, st.venues.as_deref(), st.settle.fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        let l2 = leg_info(&e, &st.chain.leg2, true);
        // O-04: leg 2's own minimum covers the order's floor on what it receives, else hold (and rebase); the
        // signed message is never rewritten
        if let (Some(r), Ok(l)) = (st.rate, l2.as_ref()) {
            if l.min_out < r.min_for(credited) {
                return self.chain_held(st, credited, "below_rate");
            }
        }
        if let Ok(l) = l2.as_ref() {
            if crate::chain::busy(l.out.as_str()) {
                return self.chain_held(st, credited, "out_busy");
            }
        }
        // v1.7 (WP5 5e, plan §3.3-§3.4): leg 2 sends Q into its venue: re-checked against the live
        // table; off -> Q stays in the wallet for this route (held, `venue_off`)
        let l2dex = l2.as_ref().map(|l| l.dex.to_string()).unwrap_or_default();
        if !self.send_ok(&st.settle.client_order_id, &[l2dex.as_str()], "on_chain_mid") {
            return self.chain_held(st, credited, "venue_off");
        }
        // v1.7 (C3, NL-03): a typed Plach leg is built for exactly `credited` and read back by the Plach
        // parser before it is sent: its final asset and minimum must be what was checked at the execute
        if let (ChainLeg::PlachSwap { swaps, min_out, .. }, Ok(l)) = (&st.chain.leg2, l2.as_ref()) {
            let built = super::plach_leg_input(swaps).and_then(|t| {
                crate::msg::parse(
                    DexKind::Plach,
                    &super::plach_leg_msg(swaps, credited, min_out.0),
                    &crate::msg::Ctx {
                        self_id: &me,
                        wrap: &self.wrap,
                        token_in: &t,
                        referrer: &self.fee.fee_recipient,
                    },
                )
                .ok()
            });
            if built.is_none_or(|s| s.out != l.out || s.min_out != l.min_out) {
                return self.chain_held(st, credited, "leg2_invalid");
            }
        }
        let need = l2.as_ref().map_or(1, |l| l.native_out.max(1));
        if !reserve_ok_at(&st.rid, "chain_mid", need) {
            return self.chain_held(st, credited, "reserve");
        }
        let skip = st.skip.clone().unwrap_or_default();
        let idx = self.leg_promise(&e, &st.chain.leg2, credited, &st.chain.q, &st.rid, &skip, None);
        let g = GAS_CHAIN_SETTLED_CB + st.settle.hop_tgas() * TGAS;
        then_self_gas(idx, "on_chain_settled", &format!("{{\"st\":{}}}", st_json(&st)), g);
    }
}

/// Leg 1's input amount (the op's; leg 1 is never ShardsBuy / IntentsFund / PlachSwap: `check_chain`).
fn leg1_amount(l: &ChainLeg) -> u128 {
    match l {
        ChainLeg::FtTransferCall { amount, .. } | ChainLeg::PlachDepositNear { amount, .. } => amount.0,
        ChainLeg::CurveBuy(t) | ChainLeg::CurveSell(t) => t.amount.0,
        ChainLeg::ShardsSell { amount, .. } => amount.0,
        ChainLeg::IntentsFund { .. }
        | ChainLeg::ShardsBuy { .. }
        | ChainLeg::PlachSwap { .. }
        | ChainLeg::RheaSwap { .. }
        | ChainLeg::DclSwap { .. }
        | ChainLeg::AdapterSwap { .. } => fail(E_CHAIN_LEG),
    }
}

/// v1.7 (WP3): `on_chain_measured`'s own burn (loading excluded) and `on_chain_settled`'s (a rebase or an
/// excess record included), measured in the sandbox (tests/tests/v170_chains.rs asserts each stays below),
/// and their budgets: loading at `WASM_MAX_BYTES` + the burn + `CB_MARGIN` (the WP10 rule).
/// WP5b max inputs (CTO 25 Nov 11:02Z, 13:38Z: the budget at least 2x the max-input worst): 8 -> 14, from
/// `on_chain_measured`'s 8.857 TGas at 2.0 MB (ceil(2 x 8.857 - loading 2.179 - CB_MARGIN 2); tests/tests/
/// v170_wp5b_rows.rs `wp5b_cb_on_chain_measured_at_max_inputs` asserts the equality).
pub const BURN_CHAIN_MEASURED_CB: u64 = 14 * TGAS;
pub const GAS_CHAIN_MEASURED_CB: u64 = crate::cb_gas(BURN_CHAIN_MEASURED_CB + crate::CB_MARGIN);
/// Card queue-contract WP5b Q-E (a budget below 2x its measured burn is raised): 6 -> 8, so the budget at 2.0 MB is
/// 12.179 TGas (half 6.089), at least 2x the tax-gated Chain fire's `on_chain_settled` at 6.048 TGas with loading at 2.0 MB
/// (tests/tests/v170_wp5b_rows.rs `wp5b_flatness`, 24 Nov 2026; the same fresh, at Typical and at the Q4 ceiling).
/// WP5b max inputs (CTO 25 Nov 11:02Z, 13:38Z): 8 -> 22, from `on_chain_settled`'s 12.605 TGas at 2.0 MB, the excess
/// record at 1,024 orders, 1,023 pending (ceil(2 x 12.605 - 2.179 - 2); `wp5b_cb_on_chain_settled_at_max_inputs`).
pub const BURN_CHAIN_SETTLED_CB: u64 = 22 * TGAS;
pub const GAS_CHAIN_SETTLED_CB: u64 = crate::cb_gas(BURN_CHAIN_SETTLED_CB + crate::CB_MARGIN);

/// `on_chain_measured`'s whole budget (TGas): its own, leg 2 (`l2`), the settle and their two action fees.
pub fn measured_gas(l2: u64) -> u64 {
    GAS_CHAIN_MEASURED_CB.div_ceil(TGAS) + l2 + GAS_CHAIN_SETTLED_CB.div_ceil(TGAS) + 2 * GAS_ACTION
}

fn then_self_gas(idx: near_sdk::PromiseIndex, method: &str, args: &str, gas: u64) -> near_sdk::PromiseIndex {
    env::promise_then(
        idx,
        env::current_account_id(),
        method,
        args.as_bytes(),
        NearToken::from_yoctonear(0),
        Gas::from_gas(gas),
    )
}

/// One promise, or the joint promise of several (`promise_and` is for two or more).
fn joint(idx: &[near_sdk::PromiseIndex]) -> near_sdk::PromiseIndex {
    match idx {
        [one] => *one,
        _ => env::promise_and(idx),
    }
}

/// `q`'s balance of this account, read after promise `after`.
/// B4: a measured route's wNEAR before (`dispatch_route` joins it last to layer 1's results); None when the route
/// measures nothing or the view failed.
fn wnear_before(st: &RouteSt) -> Option<U128> {
    let n = env::promise_results_count();
    if st.settle.unwrap_out.is_none() || n == 0 {
        return None;
    }
    u128_result_at(n - 1, 64).ok().flatten().map(U128)
}

fn balance_after(after: near_sdk::PromiseIndex, q: &AccountId) -> near_sdk::PromiseIndex {
    let me = env::current_account_id();
    env::promise_then(
        after,
        q.clone(),
        "ft_balance_of",
        format!("{{\"account_id\":\"{me}\"}}").as_bytes(),
        NearToken::from_yoctonear(0),
        tg(GAS_CHAIN_VIEW),
    )
}

/// A route's gas (`route::gas_after`), whose overflow `check_route` already refused (rule 15).
fn ok_gas(g: Option<u64>) -> u64 {
    g.unwrap_or_else(|| fail("E_GAS"))
}

/// C70-42 slice B, B3 (spec §2.3, §4.2): middle `m` (0-based) of a route stays in the wallet under `<rid>:<m + 1>`:
/// `amount` added to the Held record there (created at 0, as `chain_excess` accumulates; `origin` = token_in, spec
/// §1.2; `q_min` = the bound it was checked against, `q_quoted` = its max_mid), never a panic; one `route_held` each
/// (at 0 no record: nothing came).
fn route_hold(st: &mut RouteSt, m: usize, amount: u128, q_min: u128, reason: &str) {
    let mids = route::mids_of(&st.route);
    let mid = mids[m].1;
    let id = format!("{}:{}", st.rid, m + 1);
    if st.held.len() > m {
        st.held[m] = U128(st.held[m].0.saturating_add(amount));
        if st.held_reason[m].is_none() || amount > 0 {
            st.held_reason[m] = Some(reason.to_string());
        }
    }
    if amount > 0 {
        let mut r = load_route(&id).filter(|r| r.state == RouteState::Held).unwrap_or(Route {
            kind: RouteKind::Chain,
            q: mid.token.clone(),
            origin: st.route.token_in.clone(),
            deposit_address: String::new(),
            funded: U128(0),
            quote_amount: U128(0),
            q_min: U128(q_min),
            q_quoted: mid.max_mid,
            slippage_bps: 0,
            fee_escrow: U128(0),
            cont: None,
            cont_deadline_ns: U64(0),
            quote_deadline_ns: U64(0),
            credited: U128(0),
            spent: U128(0),
            state: RouteState::Held,
            cont_id: U64(0),
            pending: false,
            pending_height: U64(0),
        });
        r.credited = U128(r.credited.0.saturating_add(amount));
        // a full route table must not lose the settlement: log only
        if let Err(e) = save_route(&id, &r) {
            route_event("route_not_stored", &format!("{{\"id\":{},\"error\":\"{e}\"}}", crate::jstr(&id)));
        }
    }
    route_event(
        "route_held",
        &format!(
            "{{\"id\":{},\"q\":\"{}\",\"amount\":\"{amount}\",\"reason\":\"{reason}\"}}",
            crate::jstr(&id),
            mid.token
        ),
    );
}

/// Slice C (§4.2 row 17): order fire's middle `delta` above `max_mid` goes to a Held record `<rid>:x<m+1>`.
fn route_excess(st: &RouteSt, m: usize, amount: u128) {
    if amount == 0 {
        return;
    }
    let mids = route::mids_of(&st.route);
    let mid = mids[m].1;
    let id = format!("{}:x{}", st.rid, m + 1);
    let r = Route {
        kind: RouteKind::Chain,
        q: mid.token.clone(),
        origin: st.route.token_in.clone(),
        deposit_address: String::new(),
        funded: U128(0),
        quote_amount: U128(0),
        q_min: U128(0),
        q_quoted: U128(0),
        slippage_bps: 0,
        fee_escrow: U128(0),
        cont: None,
        cont_deadline_ns: U64(0),
        quote_deadline_ns: U64(0),
        credited: U128(amount),
        spent: U128(0),
        state: RouteState::Held,
        cont_id: U64(0),
        pending: false,
        pending_height: U64(0),
    };
    if let Err(e) = save_route(&id, &r) {
        route_event("route_not_stored", &format!("{{\"id\":{},\"error\":\"{e}\"}}", crate::jstr(&id)));
    }
    route_event(
        "route_held",
        &format!(
            "{{\"id\":{},\"q\":\"{}\",\"amount\":\"{amount}\",\"reason\":\"excess_mid\"}}",
            crate::jstr(&id),
            mid.token
        ),
    );
}

/// Middle `m`'s branch ends here: `amount` of it held (`route_hold`), its consumers never run, its lock released.
fn route_kill(st: &mut RouteSt, m: usize, amount: u128, q_min: u128, reason: &str) {
    route_hold(st, m, amount, q_min, reason);
    st.dead[m] = true;
    unlock(route::mids_of(&st.route)[m].1.token.as_str(), &st.rid);
}

/// The flow fractions (§2.4) from what ran up to layer `k`: each sent leg's `(used, sent)`, the dead middles at 0.
fn route_flow(st: &RouteSt, min0: &[u128], k: usize) -> route::Flow {
    let ran: Vec<Option<(u128, u128)>> = route::legs_of(&st.route)
        .iter()
        .enumerate()
        .map(|(g, (lk, _))| (*lk <= k && st.sent[g].0 > 0).then(|| (st.used[g].0, st.sent[g].0)))
        .collect();
    route::flow(&st.route, min0, &ran, &st.dead)
}

/// The layer of the legs consuming middle `m` (0-based; every middle has one, `check_route` rule 5).
fn consumer_of(r: &route::RouteOp, m: usize) -> usize {
    route::legs_of(r).iter().find(|(_, l)| usize::from(l.from) == m + 1).map_or(0, |(k, _)| *k)
}

/// The legs before layer `j`.
fn first_leg(r: &route::RouteOp, j: usize) -> usize {
    r.layers[..j].iter().map(|l| l.legs.len()).sum()
}

/// A leg's tokens: its `from` (0 = token_in) and `to` (0 = token_out).
fn leg_tokens(r: &route::RouteOp, l: &route::RouteLeg) -> (AccountId, AccountId) {
    let mids = route::mids_of(r);
    let t =
        |i: u8, end: &AccountId| if i == 0 { end.clone() } else { mids[usize::from(i) - 1].1.token.clone() };
    (t(l.from, &r.token_in), t(l.to, &r.token_out))
}

/// `route_layer` (spec §2.3 step 12): the layer read (1-based), each middle measured there (credited, still live),
/// what its legs used and which of them failed (global leg indexes), and what the next layer sent (empty: the route
/// ends here).
fn layer_event(st: &RouteSt, k: usize, measured: &[usize], next: Option<usize>) {
    let r = &st.route;
    let first = first_leg(r, k);
    let n = r.layers[k].legs.len();
    let mids: Vec<String> = measured
        .iter()
        .map(|m| {
            format!("{{\"m\":{},\"credited\":\"{}\",\"live\":{}}}", m + 1, st.credited[*m].0, !st.dead[*m])
        })
        .collect();
    let used: Vec<String> = (first..first + n).map(|g| format!("\"{}\"", st.used[g].0)).collect();
    let failed: Vec<String> = (first..first + n)
        .filter(|g| st.sent[*g].0 > 0 && st.used[*g].0 == 0)
        .map(|g| g.to_string())
        .collect();
    let next: Vec<String> = next.map_or(vec![], |j| {
        let f = first_leg(r, j);
        (f..f + r.layers[j].legs.len()).map(|g| format!("\"{}\"", st.sent[g].0)).collect()
    });
    route_event(
        "route_layer",
        &format!(
            "{{\"id\":{},\"layer\":{},\"mids\":[{}],\"used\":[{}],\"failed\":[{}],\"next\":[{}]}}",
            crate::jstr(&st.rid),
            k + 1,
            mids.join(","),
            used.join(","),
            failed.join(","),
            next.join(",")
        ),
    );
}

impl TradingAccount {
    /// B2's layer 1 read, shared by both route callbacks: each layer 1 leg's result at `off + i` -> what it used
    /// (`st.used` when the route has middles), layer 1's totals into `st` (token_in used, the buy's fee and the
    /// builder's, the unused input of the legs that spent wNEAR: the U1 cap) and `out` for the legs paying token_out.
    /// A failed leg used 0; a measured payable leg by its liquid delta (`leg1_done`'s rule). Returns the next result.
    fn route_l1(&self, e: &Env, fee_bps: u16, st: &mut RouteSt, off: u64) -> u64 {
        let (amount, fee) = (st.settle.amount.0, st.settle.fee.0);
        let buy = st.settle.counted.0 > 0;
        let wnear_in = st.route.token_in == self.wrap;
        let b = st.settle.builder.clone();
        let b = b.as_ref();
        let r = st.route.clone();
        let (mut used, mut charged, mut bc, mut out, mut unused_w) = (0u128, 0u128, 0u128, 0u128, 0u128);
        for (i, l) in r.layers[0].legs.iter().enumerate() {
            let route::LegIn::Exact { amount: a, min_out } = &l.input else { continue };
            let (a, m) = (a.0, min_out.0);
            let (tin, tout) = leg_tokens(&r, l);
            let sent = route::lower(e, &l.leg, true, &tin, &tout, a, m);
            let curve = match &sent {
                Ok(s @ (ChainLeg::CurveBuy(_) | ChainLeg::CurveSell(_))) => leg_info(e, s, false).ok(),
                _ => None,
            };
            let mut u = match (u128_result_at(off + i as u64, 128), &sent) {
                (Ok(x), Ok(s)) => self.leg_used(e, s, a, x),
                _ => 0,
            };
            match curve.as_ref().and_then(|c| c.measured) {
                Some(mode) if buy && u > 0 => {
                    let delta = liquid_balance()
                        .saturating_sub(st.liquid.map_or(u128::MAX, |x| x.0))
                        .saturating_sub(st.allowance.map_or(0, |x| x.0));
                    let (uu, c) =
                        venues::settle::curve_fee(mode, a, mul_div(fee, a, amount), fee_bps, delta, 0);
                    bc = bc.saturating_add(crate::builder::charge(b, |f, reserved| {
                        venues::settle::curve_charge(mode, a, mul_div(reserved, a, amount), delta, 0, |x| {
                            crate::builder::fee_of(x, f)
                        })
                        .1
                    }));
                    u = uu.min(u);
                    charged = charged.saturating_add(c);
                }
                _ if buy => {
                    charged = charged.saturating_add(mul_div(fee, u, amount));
                    bc = bc.saturating_add(crate::builder::charge(b, |_, reserved| {
                        mul_div(reserved, u, amount)
                    }));
                }
                _ => {}
            }
            if wnear_in && route::ft_spend(&l.leg, curve.as_ref().map(|c| c.proof)) {
                unused_w = unused_w.saturating_add(a.saturating_sub(u));
            }
            if u > 0 && l.to == 0 {
                out = out.saturating_add(mul_div_ceil(m, u, a));
            }
            if let Some(x) = st.used.get_mut(i) {
                *x = U128(u);
            }
            used = used.saturating_add(u);
        }
        st.used1 = U128(used);
        st.charged = U128(charged);
        st.bcharged = U128(bc);
        st.unused_w = U128(unused_w);
        st.out = U128(out);
        off + r.layers[0].legs.len() as u64
    }

    /// Spec §2.3 step 2 for layer `k` >= 1: each leg sent there, in order, its result from `off` on: what it used; the
    /// part it left of its middle stays in the wallet (`leg_failed`, added to the middle's one Held record); a leg
    /// paying token_out adds ⌈min × used / sent⌉ to `out`. Returns the next result.
    fn route_read(&self, e: &Env, st: &mut RouteSt, k: usize, off: u64) -> u64 {
        let r = st.route.clone();
        let min0 = route::min0(&r);
        let fl = route_flow(st, &min0, k);
        let first = first_leg(&r, k);
        let mut at = off;
        for (i, l) in r.layers[k].legs.iter().enumerate() {
            let g = first + i;
            let a = st.sent[g].0;
            let route::LegIn::Share { rate, .. } = &l.input else { continue };
            if a == 0 {
                continue;
            }
            let min = rate.min_for(a);
            let (tin, tout) = leg_tokens(&r, l);
            let sent = route::lower(e, &l.leg, false, &tin, &tout, a, min);
            let u = match (u128_result_at(at, 128), &sent) {
                (Ok(x), Ok(s)) => self.leg_used(e, s, a, x),
                _ => 0,
            };
            at += 1;
            st.used[g] = U128(u);
            let m = usize::from(l.from) - 1;
            if u < a {
                let bound = route::scaled(route::mids_of(&r)[m].1.min_mid.0, fl.mids[m]);
                route_hold(st, m, a - u, bound, "leg_failed");
            }
            if l.to == 0 && u > 0 {
                st.out = U128(st.out.0.saturating_add(mul_div_ceil(min, u, a)));
            }
        }
        at
    }

    /// The route's end (spec §2.3, §4.1): every lock it took released; the fee: a buy's on layer 1's NEAR used (in
    /// `st`); a sell's reserved on `base`, earned on min(base, out) (the builder's by the same rule); token -> token,
    /// none. U1 unwraps at most layer 1's unused wNEAR. `route_done` with `out` = Σ the filled legs' minimums when any
    /// reached token_out; nothing used: a failed swap (row 2).
    fn route_end(&mut self, st: RouteSt) {
        let mut st = st;
        // v1.7 (B5, Ruling 4): the route's last callback; its stake (one only when it has middles) is gone
        if !route::mids_of(&st.route).is_empty() {
            crate::stake::release(&st.rid);
        }
        if let Some(t) = &st.lock_in {
            unlock(t, &st.rid);
        }
        for (_, m) in route::mids_of(&st.route) {
            unlock(m.token.as_str(), &st.rid);
        }
        let (fee, buy, out) = (st.settle.fee.0, st.settle.counted.0 > 0, st.out.0);
        let (mut charged, mut bc) = (st.charged.0, st.bcharged.0);
        if !buy && st.base.0 > 0 && (fee > 0 || st.settle.builder.is_some()) {
            let b = st.settle.builder.as_ref();
            let (base, earned) = (st.base.0, out.min(st.base.0));
            charged = mul_div(fee, earned, base);
            bc = crate::builder::charge(b, |_, reserved| mul_div(reserved, earned, base));
        }
        st.settle.wrapped = st.settle.wrapped.map(|w| U128(w.0.min(st.unused_w.0)));
        if out > 0 {
            route_event("route_done", &format!("{{\"id\":{},\"out\":\"{out}\"}}", crate::jstr(&st.rid)));
        }
        let used = st.used1.0;
        let keep = if st.settle.order_id.is_some() && used > 0 { self.rebase_route(&st) } else { false };
        if keep {
            if st.settle.unwrap_out.is_some() {
                unlock(crate::unwrap::K_MEASURE, &st.rid);
            }
            return self.finish_settle_keep(st.settle, used == 0, used, charged, bc, true);
        }
        // B4 (C70-35's rule): a measured route that used anything, its lock still held and its before read, reads
        // wNEAR once more (the wNEAR leg's credit is in: it ran inside its own chain) and settles with the difference
        // (`on_wnear_credited`, which frees the lock); else the lock is freed here and nothing is unwrapped
        let measured = st.settle.unwrap_out.is_some() && used > 0 && holds(crate::unwrap::K_MEASURE, &st.rid);
        if let (true, Some(before)) = (measured, st.wbefore) {
            let me = env::current_account_id();
            let g = GAS_CALLBACK + st.settle.hop_tgas();
            let args = crate::venues::settle::wnear_credited_args(&st.settle, used, charged, bc, before);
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
        if st.settle.unwrap_out.is_some() {
            unlock(crate::unwrap::K_MEASURE, &st.rid);
        }
        self.finish_settle_keep(st.settle, used == 0, used, charged, bc, false);
    }
}

/// v1.7 (A-07, UNR-C-06; UNR-F-03): the one rule every callback that attaches NEAR applies before it does:
/// liquid - escrowed route fees - pending key holds - what it attaches >= RESERVE. False (with `reserve_refused`):
/// the caller settles a clean failed swap, nothing sent.
pub(crate) fn reserve_ok_at(id: &str, step: &str, native_out: u128) -> bool {
    if check_reserve(crate::free_liquid(), native_out).is_ok() {
        return true;
    }
    route_event(
        "reserve_refused",
        &format!("{{\"id\":{},\"step\":\"{step}\",\"need\":\"{native_out}\"}}", crate::jstr(id)),
    );
    false
}

crate::near_json! {
    /// v1.7 (the lean Chain, `dispatch_chain_after`): Q's balance before leg 1 (result 0), leg 1's result
    /// (1), Q's balance after it (2). Leg 1 failed or used nothing: a failed swap. Q unreadable before leg 1:
    /// nothing measured (held, never a number). Else 1.6.0's `on_chain_mid` step.
    #[private]
    pub fn on_chain_measured(&mut self, st: ChainSt) {
        let mut st = st;
        // leg 1 has run (its result is here): its input is free again on every path
        Self::release_in(&st);
        st.lock_in = None;
        let r1 = match u128_result_at(1, 128) {
            Err(()) => return self.chain_failed(st, 0),
            Ok(r) => r,
        };
        if !self.leg1_done(&mut st, r1) {
            return self.chain_failed(st, 0);
        }
        match u128_result_at(0, 64) {
            Ok(Some(b)) => st.before = Some(U128(b)),
            _ => return self.chain_held(st, 0, "not_delivered"),
        }
        self.chain_mid(st, u128_result_at(2, 64).ok().flatten());
    }

    /// Chain step 1 (a 1.6.0-shaped receipt; 1.7.0 dispatches `on_chain_measured`): Q balance before -> leg 1.
    #[private]
    pub fn on_chain_start(&mut self, st: ChainSt) {
        let mut st = st;
        let me = env::current_account_id();
        let fz = Fz::of(self, st.venues.as_deref(), st.settle.fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        // R2-05: leg 1 sends its input only now; a lock taken on it since the execute (a Nearrr
        // buy's refund proof, another route's Q) refuses the Chain before anything moved
        // (a lock this route holds itself is no conflict)
        let l1 = leg_info(&e, &st.chain.leg1, false);
        if l1
            .as_ref()
            .is_ok_and(|l| lock_of(&l.token_in).is_some_and(|(h, _)| h != st.rid) && busy(&l.token_in))
        {
            return self.chain_failed(st, 0);
        }
        // v1.7 (WP5 5e, plan §3.3-§3.4): leg 1 sends new funds into its venue, and a Chain whose leg
        // 2 venue is off would only hold Q: both re-checked against the live table, refused
        // cleanly (a failed swap, nothing moved) when either is off. A leg its frozen rows don't
        // resolve reads as off (review m3: fail closed, as on_chain_mid), never as unchecked; a 1Click
        // funding leg 2 has no venue
        let mut legs = vec![l1.as_ref().map(|l| l.dex.to_string()).unwrap_or_default()];
        if !matches!(st.chain.leg2, ChainLeg::IntentsFund { .. }) {
            legs.push(leg_info(&e, &st.chain.leg2, true).map(|l| l.dex.to_string()).unwrap_or_default());
        }
        let legs: Vec<&str> = legs.iter().map(String::as_str).collect();
        if !self.send_ok(&st.settle.client_order_id, &legs, "on_chain_start") {
            return self.chain_failed(st, 0);
        }
        // v1.7 (A-07): the NEAR leg 1 attaches must still leave RESERVE (escrowed fees counted)
        let native = l1.as_ref().map_or(0, |l| l.native_out);
        if !reserve_ok_at(&st.settle.client_order_id, "on_chain_start", native) {
            return self.chain_failed(st, 0);
        }
        let before = match u128_result(64) {
            Ok(Some(b)) => b,
            // Q is not a readable NEP-141: nothing moved
            _ => return self.chain_failed(st, 0),
        };
        st.before = Some(U128(before));
        let (_, g1, _) = self.budgets(&e, &st.chain, st.settle.hop_tgas());
        let amount = leg1_amount(&st.chain.leg1);
        let skip = st.skip.clone().unwrap_or_default();
        let idx = self.leg_promise(&e, &st.chain.leg1, amount, &st.chain.q, &st.rid, &skip, None);
        st.liquid = Some(U128(liquid_balance()));
        then_self(idx, "on_chain_leg1", &format!("{{\"st\":{}}}", st_json(&st)), g1);
    }

    /// Chain step 2 (a 1.6.0-shaped receipt): leg 1's result -> Q balance after.
    #[private]
    pub fn on_chain_leg1(&mut self, st: ChainSt) {
        let mut st = st;
        let r = match u128_result(128) {
            Err(()) => return self.chain_failed(st, 0),
            Ok(r) => r,
        };
        if !self.leg1_done(&mut st, r) {
            return self.chain_failed(st, 0);
        }
        let me = env::current_account_id();
        let fz = Fz::of(self, st.venues.as_deref(), st.settle.fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        let (_, _, gm) = self.budgets(&e, &st.chain, st.settle.hop_tgas());
        let v = view_balance(&st.chain.q);
        then_self(v, "on_chain_mid", &format!("{{\"st\":{}}}", st_json(&st)), gm);
    }

    /// Chain step 3 (a 1.6.0-shaped receipt): credited = min(delta, max_mid) -> leg 2 (or hold).
    #[private]
    pub fn on_chain_mid(&mut self, st: ChainSt) {
        let after = match u128_result(64) {
            Ok(Some(a)) => Some(a),
            _ => None,
        };
        self.chain_mid(st, after);
    }

    /// Chain step 4: leg 2's result. Failed / nothing used -> held (an order rebases, A-04); else done.
    #[private]
    pub fn on_chain_settled(&mut self, st: ChainSt) {
        // card queue-contract WP5b (3): the strand-test build's settle never completes (Cargo.toml `strand-test`)
        if cfg!(feature = "strand-test") {
            env::panic_str("E_STRAND_TEST");
        }
        let credited = st.credited.map_or(0, |c| c.0);
        let me = env::current_account_id();
        let fz = Fz::of(self, st.venues.as_deref(), st.settle.fee_bps);
        let used2 = match u128_result(128) {
            Err(()) => 0,
            Ok(r) => self.leg_used(&fz.env(self, &me, env::block_timestamp()), &st.chain.leg2, credited, r),
        };
        if used2 < credited {
            return self.chain_held(st, credited - used2, "leg2_failed");
        }
        let q = st.chain.q.clone();
        unlock(q.as_str(), &st.rid);
        route_event(
            "route_done",
            &format!("{{\"id\":{},\"out\":\"{}\"}}", crate::jstr(&st.rid), st.chain.min_final.0),
        );
        // v1.7 (A-04): an order fire's Q above `credited` is recorded, never left untracked
        let excess = st.delta.map_or(0, |d| d.0.saturating_sub(credited));
        if st.settle.order_id.is_some() && excess > 0 {
            self.chain_excess(&st, excess);
        }
        let used1 = st.used1.map_or(st.settle.amount.0, |u| u.0);
        // sells: the reserved fee (bps of the min_final bound) is earned once leg 2 delivered NEAR
        let charged =
            st.charged.map_or(0, |c| c.0).max(if st.settle.counted.0 == 0 { st.settle.fee.0 } else { 0 });
        // v1.7 (C70-40): the builder's by the same rule (its reserve on the same min_final bound)
        let sell = st.settle.counted.0 == 0;
        let bc =
            st.bcharged.map_or(0, |c| c.0).max(crate::builder::charge(st.settle.builder.as_ref(), |_, r| {
                if sell {
                    r
                } else {
                    0
                }
            }));
        self.finish_settle(st.settle, false, used1, charged, bc);
    }
}

#[near]
impl TradingAccount {
    /// v1.7 (C70-42 slice B, B2): a one-layer route's legs' results, one per leg in order (spec §2.3 end, §4.1,
    /// §4.2 rows 2 and 4). token_in is free again. Each leg's use: its report (`leg_used`, the lowered leg), 0 when it
    /// failed; a measured payable leg's by its liquid delta (`leg1_done`'s rule). The fee:
    /// - a buy: pro rata on each leg's NEAR used (a measured leg by `curve_fee` on its own reserved share);
    /// - a sell: reserved on `base`, earned on min(base, Σ ⌈min_ℓ × used_ℓ / amount_ℓ⌉);
    /// - token -> token: none.
    /// U1 (CTO ruling 1, 26 Nov): the settle unwraps at most the unused input of the legs that spent wNEAR (a native
    /// leg's refund came back as NEAR). Nothing used: a failed swap (row 2); else `route_done` with `out` = Σ the filled
    /// legs' minimums (row 4).
    #[private]
    pub fn on_route_settled(&mut self, #[serializer(borsh)] st: RouteSt) {
        let mut st = st;
        let me = env::current_account_id();
        let fz = Fz::of(self, st.venues.as_deref(), st.settle.fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        if st.route.layers.len() == 1 {
            if let Some(t) = st.lock_in.take() {
                unlock(&t, &st.rid);
            }
            st.wbefore = wnear_before(&st);
            self.route_l1(&e, fz.fee_bps, &mut st, 0);
        } else {
            let k = usize::from(st.k);
            self.route_read(&e, &mut st, k, 0);
        }
        self.route_end(st);
    }

    /// v1.7 (C70-42 slice B, B3; spec §2.3 steps 1-12, §4.2): a route's layer `k` results, then the next layer that
    /// still has a leg to send.
    /// 1. Layer 1 (k = 0): token_in's lock released, each middle's before read, `route_l1` (nothing used: a failed swap,
    ///    row 2). A later layer: `route_read` (each leg's used; what it left of its middle held `leg_failed`).
    /// 2. The middles layer k consumed are released. Each middle layer k produced (one of its legs was sent) is
    ///    measured: credited = min(after - before, max_mid); a device leaves anything above as plain balance (row 17).
    ///    Unreadable or 0: `not_delivered` (no record); below min_mid scaled by its flow (§2.4): `below_mid`.
    /// 3. Every middle still needed by a later layer must still be held (C70-58): one lost (past LOCK_TTL_BLOCKS, or
    ///    the owner's release) ends the route with each measured one held `lock_lost`. Else each is renewed, so a
    ///    middle that waits through layers never reaches its TTL or the release window while the route works.
    /// 4. The next layer j: each live middle it consumes split across its legs (`split`; a share of 0: `dust`); per
    ///    destination the legs' minimums against its bound scaled to the share they carry (`below_final` /
    ///    `below_rate`); each leg re-parsed as it is sent (`leg_of`: `leg_invalid`) and its venue re-checked live
    ///    (`send_ok`: `venue_off`). A hold, never a panic. No leg left: layer j's middles are dead, on to j + 1.
    /// 5. Layer j sent, one after-view per middle it produces, then this callback again (`on_route_settled` after the
    ///    last layer) with its whole attach (`route::gas_after`), the hop and U1. `route_layer` logs what was read.
    #[private]
    pub fn on_route_layer(&mut self, #[serializer(borsh)] st: RouteSt) {
        // the strand-test build's layer callback never completes (Cargo.toml `strand-test`; §4.2 row 15)
        if cfg!(feature = "strand-test") {
            fail("E_STRAND_TEST");
        }
        // v1.7 (B5, Ruling 4): this layer's storage growth comes out of the route's stake (`stake::shrink`)
        let u0 = env::storage_usage();
        let mut st = st;
        let me = env::current_account_id();
        let fz = Fz::of(self, st.venues.as_deref(), st.settle.fee_bps);
        let e = fz.env(self, &me, env::block_timestamp());
        let r = st.route.clone();
        let mids = route::mids_of(&r);
        let legs = route::legs_of(&r);
        let rid = st.rid.clone();
        let k = usize::from(st.k);
        let mut at;
        if k == 0 {
            if let Some(t) = st.lock_in.take() {
                unlock(&t, &rid);
            }
            for m in 0..mids.len() {
                st.before[m] = u128_result_at(m as u64, 128).ok().flatten().map(U128);
            }
            st.wbefore = wnear_before(&st);
            at = self.route_l1(&e, fz.fee_bps, &mut st, mids.len() as u64);
            if st.used1.0 == 0 {
                return self.route_end(st);
            }
        } else {
            at = self.route_read(&e, &mut st, k, 0);
            for (_, l) in legs.iter().filter(|(lk, _)| *lk == k) {
                unlock(mids[usize::from(l.from) - 1].1.token.as_str(), &rid);
            }
        }
        let sent_into = |st: &RouteSt, m: usize| {
            legs.iter().enumerate().any(|(g, (_, l))| usize::from(l.to) == m + 1 && st.sent[g].0 > 0)
        };
        let measured: Vec<usize> =
            (0..mids.len()).filter(|m| mids[*m].0 == k && !st.dead[*m] && sent_into(&st, *m)).collect();
        for &m in &measured {
            let after = u128_result_at(at, 128).ok().flatten();
            at += 1;
            if st.unreadable.len() > m {
                st.unreadable[m] = st.before[m].is_none() || after.is_none();
            }
            let delta = after.map_or(0, |a| a.saturating_sub(st.before[m].map_or(u128::MAX, |b| b.0)));
            let cap = delta.min(mids[m].1.max_mid.0);
            if st.delta.len() > m {
                st.delta[m] = U128(delta);
            }
            st.credited[m] = U128(cap);
            if st.settle.order_id.is_some() && delta > cap {
                route_excess(&st, m, delta - cap);
            }
        }
        let min0 = route::min0(&r);
        let fl = route_flow(&st, &min0, k);
        for &m in &measured {
            if st.phi_mid.len() > m {
                st.phi_mid[m] = U128(fl.mids[m]);
            }
        }
        let bound = |fl: &route::Flow, m: usize| route::scaled(mids[m].1.min_mid.0, fl.mids[m]);
        for &m in &measured {
            let (c, b) = (st.credited[m].0, bound(&fl, m));
            if fl.mids[m] == 0 || c == 0 {
                route_kill(&mut st, m, 0, b, "not_delivered");
            } else if c < b {
                route_kill(&mut st, m, c, b, "below_mid");
            }
        }
        let need: Vec<usize> = (0..mids.len()).filter(|m| !st.dead[*m] && consumer_of(&r, *m) > k).collect();
        // B4: a measured route's window (K_MEASURE) is in the set: lost, the route stops before its wNEAR leg runs
        let measure = st.settle.unwrap_out.is_some();
        if need.iter().any(|m| !holds(mids[*m].1.token.as_str(), &rid))
            || (measure && !holds(crate::unwrap::K_MEASURE, &rid))
        {
            for m in need {
                if mids[m].0 <= k {
                    let c = st.credited[m].0;
                    route_kill(&mut st, m, c, bound(&fl, m), "lock_lost");
                } else {
                    st.dead[m] = true;
                    unlock(mids[m].1.token.as_str(), &rid);
                }
            }
            layer_event(&st, k, &measured, None);
            return self.route_end(st);
        }
        for m in &need {
            renew(mids[*m].1.token.as_str(), &rid);
        }
        if measure {
            renew(crate::unwrap::K_MEASURE, &rid);
        }
        crate::upgrade::extend_in_flight(st.settle.mark, LOCK_TTL_BLOCKS);
        let n = r.layers.len();
        let mut j = k + 1;
        while j < n {
            let fl = route_flow(&st, &min0, k);
            let first = first_leg(&r, j);
            let lj = &r.layers[j].legs;
            let src = |i: usize| usize::from(lj[i].from) - 1;
            let mut amt = vec![0u128; lj.len()];
            let consumed: Vec<usize> =
                (0..mids.len()).filter(|m| !st.dead[*m] && consumer_of(&r, *m) == j).collect();
            for m in consumed {
                let ix: Vec<usize> = (0..lj.len()).filter(|i| src(*i) == m).collect();
                let bps: Vec<u16> = ix
                    .iter()
                    .map(|i| match &lj[*i].input {
                        route::LegIn::Share { bps, .. } => *bps,
                        route::LegIn::Exact { .. } => 0,
                    })
                    .collect();
                match route::split(st.credited[m].0, &bps) {
                    Some(a) => ix.iter().zip(a).for_each(|(i, x)| amt[*i] = x),
                    None => {
                        let c = st.credited[m].0;
                        route_kill(&mut st, m, c, bound(&fl, m), "dust");
                    }
                }
            }
            let rate = |i: usize| match &lj[i].input {
                route::LegIn::Share { rate, .. } => *rate,
                route::LegIn::Exact { .. } => fail(route::E_ROUTE_SHAPE),
            };
            // the pre-check (§2.3 step 9): per destination, the minimums of the legs sent into it against its bound
            // scaled to the share of its planned weight they carry (Σ ⌈φ_source × min⁰ / Σ min⁰ of every producer⌉)
            let mut dests: Vec<u8> = vec![];
            for i in (0..lj.len()).filter(|i| !st.dead[src(*i)]) {
                if !dests.contains(&lj[i].to) {
                    dests.push(lj[i].to);
                }
            }
            let check_dests = |st: &mut RouteSt| -> bool {
                let mut killed = false;
                for &d in &dests {
                    let ix: Vec<usize> = (0..lj.len()).filter(|i| lj[*i].to == d && !st.dead[src(*i)]).collect();
                    if ix.is_empty() {
                        continue;
                    }
                    let sum = ix.iter().fold(0u128, |s, i| s.saturating_add(rate(*i).min_for(amt[*i])));
                    let total = legs
                        .iter()
                        .zip(&min0)
                        .filter(|((_, l), _)| l.to == d)
                        .fold(0u128, |s, (_, w)| s.saturating_add(*w));
                    let phi = ix
                        .iter()
                        .fold(0u128, |s, i| {
                            s.saturating_add(mul_div_ceil(fl.mids[src(*i)], min0[first + i], total))
                        })
                        .min(route::ONE);
                    let b = if d == 0 { r.min_final.0 } else { mids[usize::from(d) - 1].1.min_mid.0 };
                    if sum < route::scaled(b, phi) {
                        let reason = if d == 0 { "below_final" } else { "below_rate" };
                        for i in ix {
                            let m = src(i);
                            if !st.dead[m] {
                                let c = st.credited[m].0;
                                route_kill(st, m, c, bound(&fl, m), reason);
                                killed = true;
                            }
                        }
                    }
                }
                killed
            };
            let dead_before = st.dead.clone();
            let _ = check_dests(&mut st);
            // per-leg stored rate floor check before dispatch (defense-in-depth on order fires)
            for (i, &amt_i) in amt.iter().enumerate().take(lj.len()) {
                let m = src(i);
                if st.dead[m] {
                    continue;
                }
                if let Some(floor) = st.rates.get(first + i).and_then(|x| *x) {
                    if rate(i).min_for(amt_i) < floor.min_for(amt_i) {
                        let c = st.credited[m].0;
                        route_kill(&mut st, m, c, bound(&fl, m), "below_rate");
                    }
                }
            }
            // UNR-E-07: check output-token busy() lock once per layer when any leg delivers token_out.
            let out_busy = lj.iter().any(|l| l.to == 0) && crate::chain::busy(r.token_out.as_str());
            // each leg as it is sent: re-parsed to its plan (rule 9) and its venue on in the live table
            let mut go: Vec<(usize, ChainLeg, AccountId, u128)> = vec![];
            for i in 0..lj.len() {
                let m = src(i);
                if st.dead[m] {
                    continue;
                }
                let c = st.credited[m].0;
                if lj[i].to == 0 && out_busy {
                    route_kill(&mut st, m, c, bound(&fl, m), "out_busy");
                    continue;
                }
                let (tin, tout) = leg_tokens(&r, &lj[i]);
                match route::leg_of(&e, &lj[i].leg, false, &tin, &tout, amt[i], rate(i).min_for(amt[i])) {
                    Err(_) => route_kill(&mut st, m, c, bound(&fl, m), "leg_invalid"),
                    Ok((body, li)) => {
                        if self.send_ok(&rid, &[li.dex.as_str()], "on_route_layer") {
                            go.push((i, body, tin, li.native_out.max(1)));
                        } else {
                            route_kill(&mut st, m, c, bound(&fl, m), "venue_off");
                        }
                    }
                }
            }
            // UNR-E-01(d): if any middle died during pre-checks/leg validation, re-check surviving dests to fixpoint.
            if st.dead != dead_before {
                while check_dests(&mut st) {}
            }
            go.retain(|(i, ..)| !st.dead[src(*i)]);
            let total_dep = go.iter().fold(0u128, |s, (_, _, _, dep)| s.saturating_add(*dep));
            if !go.is_empty() && (crate::free_liquid() < total_dep || liquid_balance() < total_dep) {
                for &(i, ..) in &go {
                    let m = src(i);
                    if !st.dead[m] {
                        let c = st.credited[m].0;
                        route_kill(&mut st, m, c, bound(&fl, m), "reserve");
                    }
                }
                go.clear();
            }
            if go.is_empty() {
                // nothing feeds layer j's middles: dead, their consumers never run
                for m in (0..mids.len()).filter(|m| mids[*m].0 == j) {
                    st.dead[m] = true;
                    unlock(mids[m].1.token.as_str(), &rid);
                }
                j += 1;
                continue;
            }
            let skip = st.skip.clone().unwrap_or_default();
            let idx: Vec<near_sdk::PromiseIndex> = go
                .iter()
                .map(|(i, body, tin, _)| {
                    st.sent[first + i] = U128(amt[*i]);
                    self.leg_promise(&e, body, amt[*i], tin, &rid, &skip, None)
                })
                .collect();
            for m in (0..mids.len()).filter(|m| mids[*m].0 == j) {
                if !sent_into(&st, m) {
                    st.dead[m] = true;
                    unlock(mids[m].1.token.as_str(), &rid);
                }
            }
            let legs_done = joint(&idx);
            let afters: Vec<near_sdk::PromiseIndex> = (0..mids.len())
                .filter(|m| mids[*m].0 == j && !st.dead[*m])
                .map(|m| balance_after(legs_done, &mids[m].1.token))
                .collect();
            layer_event(&st, k, &measured, Some(j));
            st.k = j as u8;
            let gas = ok_gas(route::gas_after_at(&r, &st.lg, j, st.rebases)) + st.settle.hop_tgas() * TGAS + st.u1;
            let method = if j + 1 == n { "on_route_settled" } else { "on_route_layer" };
            let args = near_sdk::borsh::to_vec(&st).unwrap_or_else(|_| fail("E_STATE"));
            let all: Vec<near_sdk::PromiseIndex> = idx.into_iter().chain(afters).collect();
            env::promise_then(
                joint(&all),
                me,
                method,
                &args,
                NearToken::from_yoctonear(0),
                Gas::from_gas(gas),
            );
            crate::stake::shrink(&rid, u0);
            return;
        }
        layer_event(&st, k, &measured, None);
        self.route_end(st);
    }

    /// Chain sell through 1Click: the funding's result -> an IntentsSell route (continuation pull).
    #[private]
    pub fn on_chain_funded(&mut self, st: ChainSt, quote: QuoteRec) {
        let credited = st.credited.map_or(0, |c| c.0);
        let used = match u128_result(128) {
            Err(()) => 0,
            Ok(r) => r.map_or(credited, |u| u.min(credited)),
        };
        if used == 0 {
            return self.chain_held(st, credited, "fund_failed");
        }
        let now = env::block_timestamp();
        let cont_id = new_cont(&st.rid);
        let r = Route {
            kind: RouteKind::IntentsSell,
            q: st.chain.q.clone(),
            origin: st.chain.q.clone(),
            deposit_address: quote.deposit_address.clone(),
            funded: U128(used),
            quote_amount: U128(quote.amount),
            q_min: U128(quote::scaled(quote.min_amount_out, used, quote.amount)),
            q_quoted: U128(quote::scaled(quote.amount_out, used, quote.amount)),
            slippage_bps: quote.slippage_bps,
            fee_escrow: U128(0),
            cont: None,
            // v1.7 (T13): the owner's continuation span (default CONT_MAX_NS)
            cont_deadline_ns: U64(now.saturating_add(route_terms().1)),
            quote_deadline_ns: U64(quote.deadline_ns),
            credited: U128(0),
            spent: U128(0),
            state: RouteState::Funded,
            cont_id: U64(cont_id),
            pending: false,
            pending_height: U64(0),
        };
        match save_route(&st.rid, &r) {
            // v1.7 (WP5 5e): the dispatch's fee, charged on the wNEAR the pull brings (plan §3.5)
            Ok(()) => save_sell_fee(&st.rid, st.settle.fee_bps),
            Err(e) => route_event(
                "route_not_stored",
                &format!("{{\"id\":{},\"error\":\"{e}\"}}", crate::jstr(&st.rid)),
            ),
        }
        unlock(st.chain.q.as_str(), &st.rid);
        route_event(
            "route_started",
            &format!(
                "{{\"id\":{},\"kind\":\"IntentsSell\",\"q\":\"{}\",\"funded\":\"{used}\",\"q_min\":\"{}\",\"deposit_address\":\"{}\",\"cont_id\":\"{cont_id}\"}}",
                crate::jstr(&st.rid),
                st.chain.q,
                r.q_min.0,
                quote.deposit_address
            ),
        );
        let used1 = st.used1.map_or(st.settle.amount.0, |u| u.0);
        // the NEAR leg is the later pull: no fee here
        self.finish_settle(st.settle, false, used1, 0, 0);
    }
}

/// The quote fields a route keeps (JSON through the callback).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(crate = "near_sdk::serde")]
pub struct QuoteRec {
    pub deposit_address: String,
    pub deadline_ns: u64,
    #[serde(with = "u128s")]
    pub amount: u128,
    #[serde(with = "u128s")]
    pub min_amount_out: u128,
    #[serde(with = "u128s")]
    pub amount_out: u128,
    pub slippage_bps: u16,
}

impl From<&Checked> for QuoteRec {
    fn from(c: &Checked) -> Self {
        QuoteRec {
            deposit_address: c.deposit_address.clone(),
            deadline_ns: c.deadline_ns,
            amount: c.amount,
            min_amount_out: c.min_amount_out,
            amount_out: c.amount_out,
            slippage_bps: c.slippage_bps,
        }
    }
}

/// v1.7 (A-10, m14): what a continuation fire charged its day (`gas`, 0 for a gas-key fire) and
/// whether the relayer fired it; rides in the continuation's callbacks.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(crate = "near_sdk::serde")]
pub struct FireCharge {
    pub day: U64,
    pub gas: U64,
    pub relayer: bool,
}

/// v1.7 (U3): `on_cont_unwrapped`'s own burn (loading excluded), measured in the sandbox
/// (tests/tests/v170_routes.rs asserts it stays below), and its budget. (B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table): 3 -> 8 from
/// 6.046 TGas at 2.0 MB (tests/tests/venues_chain.rs intents_sell_fund_pull_and_refund); raised 8 -> 9 for UNR-F-05
/// `unlock(K_MEASURE)` (6.190 TGas at 2.0 MB), so GAS_CONT_UNWRAP 33 -> 34.
pub(crate) const BURN_CONT_UNWRAPPED_CB: u64 = 9 * TGAS;
pub(crate) const GAS_CONT_UNWRAPPED_CB: u64 = crate::cb_gas(BURN_CONT_UNWRAPPED_CB + crate::CB_MARGIN);
/// v1.7 (U3): what the unwrap adds to a continuation's callback (TGas): `near_withdraw`, its
/// callback and the two action fees (the plan's +25 TGas, measured).
pub const GAS_CONT_UNWRAP: u64 =
    crate::GAS_NEAR_WITHDRAW + GAS_CONT_UNWRAPPED_CB.div_ceil(TGAS) + 2 * GAS_ACTION;

mod u128s {
    use near_sdk::serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(x: &u128, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&x.to_string())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u128, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(near_sdk::serde::de::Error::custom)
    }
}

// ======================= IntentsSwap (buy) and the continuation =======================

/// A validated IntentsSwap (run step 4).
pub struct IntentsPlan {
    pub quote: Checked,
    pub fee: u128,
}

/// `Op::IntentsSwap` rules besides the quote (C.2.1). `order_fire` = refused (owner decision).
/// v1.7 (A-03): `cap_ns` = `max_quote_deadline_h` (`check_buy`).
pub fn check_intents_swap(
    e: &Env,
    s: &IntentsSwap,
    order_fire: bool,
    cap_ns: u64,
) -> Result<IntentsPlan, &'static str> {
    if order_fire {
        return Err(E_ORDER_OPS);
    }
    if &s.q == e.wrap || &s.q == e.me {
        return Err("E_BAD_OP");
    }
    let c = &s.cont;
    if c.min_final.0 == 0
        || c.dexes.is_empty()
        || c.dexes.len() > crate::MAX_ORDER_DEXES
        || c.token_out == s.q
        || &c.token_out == e.me
    {
        return Err("E_BAD_OP");
    }
    if c.dexes.iter().any(|d| dex_kind(e.allow, d).is_none() && venues::resolve(e.allow, d).is_none()) {
        return Err("E_BAD_DEX");
    }
    // V16-10: no continuation leg on a callback-chain venue
    if c.dexes.iter().any(|d| !chain_venue_ok(e.allow, d)) {
        return Err(E_CHAIN_LEG);
    }
    // v1.7 (T13): at most the owner's continuation span after funding (default CONT_MAX_NS, ceiling 6 h)
    if s.cont_deadline_ns.0 <= e.now_ns || s.cont_deadline_ns.0 > e.now_ns.saturating_add(route_terms().1) {
        return Err("E_BAD_OP");
    }
    let q = quote::check_buy(e, &s.signed_quote, &s.signature, &s.q, cap_ns)?;
    let fee = bps(q.amount, e.fee_bps);
    Ok(IntentsPlan { quote: q, fee })
}

impl TradingAccount {
    /// `run` step 7 for `Op::IntentsSwap`: write the route, then fund the deposit address.
    pub(crate) fn dispatch_intents(&mut self, s: IntentsSwap, p: IntentsPlan, settle: &str, rid: &str) {
        let now = env::block_timestamp();
        // v1.7 (A-09): the marker lives about an hour (issue time), not to the signed deadline
        ok(crate::intents::mark_quote_used(
            &p.quote.deposit_address,
            quote::trade_marker_keep(p.quote.issued_ns),
            now,
        ));
        let cont_id = new_cont(rid);
        let r = Route {
            kind: RouteKind::IntentsBuy,
            q: s.q.clone(),
            origin: self.wrap.clone(),
            deposit_address: p.quote.deposit_address.clone(),
            funded: U128(p.quote.amount),
            quote_amount: U128(p.quote.amount),
            q_min: U128(p.quote.min_amount_out),
            q_quoted: U128(p.quote.amount_out),
            slippage_bps: p.quote.slippage_bps,
            fee_escrow: U128(p.fee),
            cont: Some(s.cont.clone()),
            cont_deadline_ns: s.cont_deadline_ns,
            quote_deadline_ns: U64(p.quote.deadline_ns),
            credited: U128(0),
            spent: U128(0),
            state: RouteState::Funded,
            cont_id: U64(cont_id),
            pending: false,
            pending_height: U64(0),
        };
        ok(save_route(rid, &r));
        escrow_add(p.fee);
        route_event(
            "route_started",
            &format!(
                "{{\"id\":{},\"kind\":\"IntentsBuy\",\"q\":\"{}\",\"funded\":\"{}\",\"q_min\":\"{}\",\"deposit_address\":\"{}\",\"cont_id\":\"{cont_id}\"}}",
                crate::jstr(rid),
                s.q,
                p.quote.amount,
                p.quote.min_amount_out,
                p.quote.deposit_address
            ),
        );
        let f = env::promise_create(
            self.wrap.clone(),
            "ft_transfer_call",
            format!(
                "{{\"receiver_id\":\"{}\",\"amount\":\"{}\",\"msg\":\"{}\"}}",
                crate::verifier(),
                p.quote.amount,
                p.quote.deposit_address
            )
            .as_bytes(),
            NearToken::from_yoctonear(1),
            tg(GAS_VERIFIER),
        );
        then_self(
            f,
            "on_route_funded",
            &format!("{{\"rid\":{},\"settle\":{settle}}}", crate::jstr(rid)),
            GAS_CALLBACK,
        );
    }
}

/// `Op::IntentsPull` (continuations only): `verifier.ft_withdraw{token, receiver_id: self, amount}`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct IntentsPull {
    pub token: AccountId,
    pub amount: U128,
}

/// What a continuation fire may do (C.2.4). Pure: unit tested at every edge.
#[derive(Debug, PartialEq)]
pub enum ContStep {
    /// pull Q then swap it (buy, before the deadline)
    PullSwap,
    /// pull Q and hold it (buy, after the deadline)
    PullHold,
    /// pull wNEAR (sell)
    PullSell,
    /// pull the origin back (quote expired: refund)
    PullRefund,
}

pub fn cont_step(
    r: &Route,
    pull: &IntentsPull,
    has_swap: bool,
    now: u64,
    wrap: &AccountId,
) -> Result<ContStep, &'static str> {
    if r.state != RouteState::Funded {
        return Err("E_NO_ORDER");
    }
    if pull.amount.0 == 0 {
        return Err("E_BAD_OP");
    }
    // V16-07: a refund pull must bring back (nearly) the whole funded amount: the intents
    // balance is shared, so a small pull of the origin proves nothing about this route. The
    // delivery token is also checked absent before the pull (on_cont_refund_check).
    let refund_min = r.funded.0 - mul_div(r.funded.0, u128::from(r.slippage_bps), 10_000);
    let refund_ok = now > r.quote_deadline_ns.0
        && pull.token == r.origin
        && pull.amount.0 <= r.funded.0
        && pull.amount.0 >= refund_min.max(1);
    match r.kind {
        RouteKind::IntentsBuy if pull.token == r.q => {
            if pull.amount.0 < r.q_min.0 || pull.amount.0 > quote::with_slip(r.q_quoted.0, r.slippage_bps) {
                return Err("E_CONT_AMOUNT");
            }
            match (now <= r.cont_deadline_ns.0, has_swap) {
                (true, true) => Ok(ContStep::PullSwap),
                (false, false) => Ok(ContStep::PullHold),
                _ => Err(E_ORDER_OPS),
            }
        }
        RouteKind::IntentsSell if &pull.token == wrap && pull.token != r.origin => {
            if has_swap {
                return Err(E_ORDER_OPS);
            }
            // FLEX scaling was applied when the route was written (q_min / q_quoted = wNEAR bounds)
            if pull.amount.0 < r.q_min.0 || pull.amount.0 > quote::with_slip(r.q_quoted.0, r.slippage_bps) {
                return Err("E_CONT_AMOUNT");
            }
            Ok(ContStep::PullSell)
        }
        _ if refund_ok && !has_swap => Ok(ContStep::PullRefund),
        _ => Err(E_ORDER_OPS),
    }
}

impl TradingAccount {
    /// `execute_order(order_id >= CONT_BASE, ops)`: a continuation (relayer or device). Only
    /// `[IntentsPull]` or `[IntentsPull, <swap>]` within the stored terms; never an IntentsSwap.
    /// v1.7 (WP1, plan §5.15 CS15, §5.3 m14): a relayer swap step on a co-signing account carries a
    /// co-signature over the stored terms (the route's own nonce slot, `rf` + this id); a pull-only
    /// step brings the account's own funds home and needs none (one it carries is verified). A
    /// relayer fire is refused past `cont_noop_per_day` no-op pulls of this route today.
    pub(crate) fn fire_continuation(
        &mut self,
        cont_id: u64,
        ops: Vec<Op>,
        cosig: Option<crate::fires::CoSig>,
    ) {
        let now = env::block_timestamp();
        let rid = cont_route(cont_id).unwrap_or_else(|| fail("E_NO_ORDER"));
        let mut r = load_route(&rid).unwrap_or_else(|| fail("E_NO_ORDER"));
        // F1: an expired route's continuation finds no Funded route, as when the sweep closed it first (W20: the sweep
        // runs after this fire's gas check, below, and may leave it listed)
        if r.expired(now) {
            fail("E_NO_ORDER");
        }
        if r.pending {
            fail("E_ORDER_PENDING");
        }
        let mut it = ops.into_iter();
        let pull = match it.next() {
            Some(Op::IntentsPull(p)) => p,
            _ => fail(E_ORDER_OPS),
        };
        // v1.7 (C70-86): `[IntentsPull, StorageDeposit{the route's stored output}, swap]`: at most one
        // registration, only before a swap (a second one sits where the swap goes: E_ORDER_OPS)
        let (mut reg, swap) = match it.next() {
            Some(Op::StorageDeposit { token, amount }) => (Some((token, amount.0)), it.next()),
            other => (None, other),
        };
        if it.next().is_some() || (reg.is_some() && swap.is_none()) {
            fail(E_ORDER_OPS);
        }
        let step = ok(cont_step(&r, &pull, swap.is_some(), now, &self.wrap));
        let me = env::current_account_id();
        let relayer = crate::is_relayer(&env::signer_account_pk());
        // v1.7 (WP1, m14): the route's no-op relayer pulls today (the limit read tolerantly: a pull
        // never depends on a config record this code can read)
        let mut rf = crate::fires::Rf::load(cont_id);
        if relayer {
            let lim = self.route_limit(crate::platform::model::L_CONT_NOOP_PER_DAY);
            if u128::from(*rf.fires_on(now)) >= lim {
                fail(crate::fires::E_CONT_BUDGET);
            }
            crate::fires::fire_rate(now);
        }
        let nonce = rf.nonce;
        rf.nonce = rf.nonce.saturating_add(1);
        // the co-signature's binding: a swap step's leg (from the dispatch below), a pull's nothing
        let mut cs: Option<(crate::platform::dispatch::CosignPolicy, Option<crate::fires::Bound>)> = None;
        // AUDIT-S1: native NEAR the swap leg attaches (an Aidols-family storage_deposit)
        let mut leg_native: u128 = 1;
        // v1.7 (WP5 5e): the swap venue's row and its gas, as the swap's callbacks keep them
        let mut frozen: Option<Frozen> = None;
        let mut lg = 0;
        let mut dcl_check = false;
        // UNR-E-07 / N-7: check output / refund / sell-wNEAR token lock (including `#wnear_out`
        // measure lock for wNEAR inflows) BEFORE writing `rf` (cont_id nonce/fires).
        match &step {
            ContStep::PullSwap => {
                if let Some(c) = r.cont.as_ref() {
                    assert_free_in(c.token_out.as_str(), &self.wrap);
                }
            }
            ContStep::PullSell | ContStep::PullRefund => {
                assert_free_in(pull.token.as_str(), &self.wrap);
            }
            _ => {}
        }
        let leg = match (&step, swap) {
            (ContStep::PullSwap, Some(op)) => {
                let leg = match op {
                    Op::FtTransferCall { token, receiver_id, amount, msg, gas } => {
                        ChainLeg::FtTransferCall { token, receiver_id, amount, msg, gas }
                    }
                    Op::CurveBuy(t) => ChainLeg::CurveBuy(t),
                    Op::CurveSell(t) => ChainLeg::CurveSell(t),
                    _ => fail(E_ORDER_OPS),
                };
                let d = self.dispatch(now);
                let e = self.route_env(&me, now, d.fee_bps(), &d);
                let li = ok(leg_info(&e, &leg, false));
                let pk = env::signer_account_pk();
                if relayer && d.key_refused(&pk) {
                    fail("E_KEY_REFUSED");
                }
                let c = r.cont.as_ref().unwrap_or_else(|| fail(E_ORDER_OPS));
                let held = matches!(&leg, ChainLeg::CurveBuy(t)
                    if crate::venues::resolve(&d, &t.venue)
                        == Some(crate::venues::Venue::Factory(crate::venues::FactoryPad::Nira)));
                let required = c.token_out != self.wrap && !held;
                if let Some((t, a)) = reg.as_ref() {
                    if t != &c.token_out {
                        fail("E_STORAGE_TARGET");
                    }
                    if *a > crate::policy::MAX_STORAGE_DEPOSIT || (!required && *a == 0) {
                        fail("E_BAD_OP");
                    }
                }
                if relayer && reg.is_none() && required {
                    fail(crate::fires::E_OUTPUT_STORAGE);
                }
                cs = Some((
                    d.cosign_policy(),
                    crate::fires::cont_bound(&e, Some(&leg), pull.amount.0, reg.as_ref()),
                ));
                d.leg(&leg, li.dex.as_str(), relayer, false);
                frozen = d.frozen(li.dex.as_str());
                lg = self.leg_gas(&e, &leg);
                if li.token_in != r.q.as_str()
                    || li.amount != pull.amount.0
                    || !c.dexes.contains(&li.dex)
                    || li.out != c.token_out.as_str()
                {
                    fail(E_ORDER_MISMATCH);
                }
                if li.min_out < c.min_final.0 {
                    fail("E_ORDER_MIN_OUT");
                }
                if relayer {
                    let side_limit = self.route_limit(crate::platform::model::L_SIDE_DEPOSITS_PER_TARGET);
                    if let Some((t, a)) = reg.as_ref() {
                        if (!required || *a > 0) && !rf.take_side(t, side_limit) {
                            crate::fires::side_skipped(cont_id, t);
                            reg = None;
                        }
                    }
                    if let ChainLeg::CurveBuy(t) | ChainLeg::CurveSell(t) = &leg {
                        let vctx = crate::venues::Ctx {
                            me: &me,
                            wrap: &self.wrap,
                            fee_bps: d.fee_bps(),
                            now_ns: now,
                            order_min_out: None,
                            table: &d,
                        };
                        if let Ok(p) =
                            crate::venues::plan(&d, matches!(&leg, ChainLeg::CurveBuy(_)), t, &vctx)
                        {
                            let trade = p.calls.last().map(|c| c.receiver.clone());
                            for pre in p.calls.iter().filter(|c| {
                                c.method == "storage_deposit" && Some(&c.receiver) != trade.as_ref()
                            }) {
                                if !rf.take_side(&pre.receiver, side_limit) {
                                    fail(crate::fires::E_OUTPUT_STORAGE);
                                }
                            }
                        }
                    }
                    let reg_amt = reg.as_ref().map_or(0, |(_, a)| *a);
                    dcl_check = dex_kind(&d, &li.dex) == Some(DexKind::RheaDcl)
                        && li.out != self.wrap.as_str()
                        && reg_amt < crate::policy::MAX_STORAGE_DEPOSIT;
                }
                leg_native = li.native_out.max(1);
                Some(leg)
            }
            (_, None) => None,
            _ => fail(E_ORDER_OPS),
        };
        // v1.7 (WP1, CS15): a swap step's co-signature is required of a relayer on a co-signing
        // account; a pull's is checked only when it carries one (its policy read only then)
        if cs.is_none() && cosig.is_some() {
            let d = self.dispatch(now);
            let e = self.route_env(&me, now, d.fee_bps(), &d);
            cs = Some((d.cosign_policy(), crate::fires::cont_bound(&e, None, pull.amount.0, reg.as_ref())));
        }
        rf.save(cont_id);
        if let Some((p, b)) = cs.as_ref() {
            ok(crate::fires::check(
                cosig.as_ref(),
                p,
                relayer && leg.is_some(),
                cont_id,
                // C70-26: a continuation has no revision (its stored terms never change; its ids can't be an order's)
                0,
                nonce,
                b.as_ref(),
                None,
            ));
        }
        // v1.7 (W-02, U3; checklist wnear-unwrap-u1-u3.md §2b): a NEAR Intents sell's pull, and a
        // buy's refund pull of its wNEAR origin, unwrap what they pulled, when AUTO_UNWRAP is on at
        // this entry (read tolerantly: off when unreadable, 1.6.0's behaviour); frozen in the args
        let unwraps = match step {
            ContStep::PullSell => true,
            ContStep::PullRefund => r.kind == RouteKind::IntentsBuy && r.origin == self.wrap,
            _ => false,
        };
        let uw = unwraps && self.route_feature(crate::platform::model::F_AUTO_UNWRAP);
        let dcl_gas = if dcl_check { GAS_CHAIN_VIEW + GAS_CHAIN_CB + 2 * GAS_ACTION } else { 0 };
        let cb = GAS_CHAIN_CB
            // the swap's callback is on_cont_swapped, given GAS_CHAIN_CB (on_cont_pulled); GAS_CALLBACK
            // stood here and equalled it at 10 (card queue-contract, gas-fit)
            + if leg.is_some() { lg + GAS_CHAIN_CB + 2 * GAS_ACTION + dcl_gas } else { 0 }
            + if uw { GAS_CONT_UNWRAP } else { 0 };
        let refund_cb = GAS_CHAIN_CB + GAS_VERIFIER + cb + 2 * GAS_ACTION;
        // v1.7 (A-10, UNR-C-09): the prepaid gas must cover what this fire schedules (E_GAS, nothing
        // pulled), and only that much is charged to the day: more gas never charges more
        // C70-86: the output's registration is outside the op count (as C70-85), its gas is not
        let reg_gas = if reg.is_some() { crate::GAS_STORAGE_DEPOSIT + GAS_ACTION } else { 0 };
        let need = 2 * GAS_ACTION
            + reg_gas
            + if step == ContStep::PullRefund { GAS_CHAIN_VIEW + refund_cb } else { GAS_VERIFIER + cb };
        let prepaid = env::prepaid_gas().as_gas();
        let pq_extra = crate::fires::pq_cosig_gas(cosig.as_ref());
        ok(crate::policy::check_gas(
            1 + usize::from(leg.is_some()),
            (need * TGAS).saturating_add(pq_extra),
            prepaid,
        ));
        // F1, v1.7 (A-02): the bounded sweep. W20 (CTO 25 Nov 13:38Z): here, once this fire's gas is known, on the gas
        // beyond it and GAS_OVERHEAD only (an exact attach closes none); before the reserve read below, as before
        self.sweep((need * TGAS).saturating_add(crate::policy::GAS_OVERHEAD).saturating_add(pq_extra));
        let reg_amount = reg.as_ref().map_or(0, |(_, a)| *a);
        // the pull (and the swap) touch the wallet's Q: per-Q lock
        if matches!(step, ContStep::PullSwap | ContStep::PullHold) {
            lock(r.q.as_str(), &rid);
        }
        // UNR-F-05: coordinate ContStep::PullSell wNEAR pull/unwrap via K_MEASURE regardless of uw.
        // PullRefund acquires K_MEASURE after on_cont_refund_check so busy_in there never self-refuses.
        if step == ContStep::PullSell {
            lock(crate::unwrap::K_MEASURE, &rid);
        }
        // gas: the continuation's gas counts toward the day's gas tally (as a fire)
        crate::policy::roll_day(&mut self.day, now);
        // C70-86: the registration's NEAR counts toward the day, as a StorageDeposit op in `run`
        if reg_amount > 0 {
            ok(crate::policy::check_caps(&mut self.day, &self.caps, now, reg_amount, reg_amount));
        }
        // v1.7 (WP10): a gas key's fire charges no gas to the day (the key pays it), but still checks daily cap
        let pk = env::signer_account_pk();
        let bound_gas = (need * TGAS).saturating_add(crate::policy::GAS_OVERHEAD).saturating_add(pq_extra);
        let charged = if !(relayer && crate::automation::gas_lanes(&pk).is_some()) {
            self.charge_gas(prepaid.min(bound_gas));
            prepaid.min(bound_gas)
        } else {
            self.charge_gas(0);
            0
        };
        // v1.7 (A-10): a no-op outcome gives the charge back to this day, and counts against a
        // relayer's no-op budget (`FireCharge`)
        let fc = FireCharge { day: U64(self.day.start_ns), gas: U64(charged), relayer };
        // UNR-F-03: honor pending_key_hold() alongside escrow_total() before attaching continuation NEAR
        ok(check_reserve(crate::free_liquid(), leg_native.saturating_add(reg_amount)));
        // C70-78 (ta-170-wp5b-layout.md §5): the continuation is a fire mark, as every other fire, for the window
        // `pending_live` gives it; its chain carries the window's name to the callback that ends `pending`, so the
        // upgrade doors read the mark and no route (a callback that never runs is ended by the window, as before)
        let mark = U64(crate::upgrade::mark_in_flight(ROUTE_PENDING_TTL_BLOCKS));
        r.pending = true;
        r.pending_height = U64(env::block_height());
        ok(save_route(&rid, &r));
        if step == ContStep::PullRefund {
            // V16-07: first prove the delivery is absent: the route's delivery token must not be
            // in this account's intents balance (>= q_min) before a refund may be pulled
            let delivery = if r.kind == RouteKind::IntentsSell { self.wrap.clone() } else { r.q.clone() };
            let v = env::promise_create(
                crate::verifier(),
                "mt_balance_of",
                format!("{{\"account_id\":\"{me}\",\"token_id\":\"nep141:{delivery}\"}}").as_bytes(),
                NearToken::from_yoctonear(0),
                tg(GAS_CHAIN_VIEW),
            );
            #[derive(near_sdk::serde::Serialize)]
            #[serde(crate = "near_sdk::serde")]
            struct ContRefundArgs<'a> {
                rid: &'a str,
                pull: &'a IntentsPull,
                fc: FireCharge,
                uw: bool,
                mark: U64,
            }
            let args =
                near_sdk::serde_json::to_string(&ContRefundArgs { rid: &rid, pull: &pull, fc, uw, mark })
                    .unwrap_or_else(|_| fail("E_JSON"));
            then_self(v, "on_cont_refund_check", &args, refund_cb);
            return;
        }
        // C70-86: its own receipt, sent with the pull: it lands long before the swap's output (pull, then
        // on_cont_pulled, then the swap)
        if let Some((t, a)) = reg {
            env::promise_create(
                t,
                "storage_deposit",
                format!("{{\"account_id\":\"{me}\",\"registration_only\":true}}").as_bytes(),
                NearToken::from_yoctonear(a),
                tg(crate::GAS_STORAGE_DEPOSIT),
            );
        }
        set_cont_dcl_check(&rid, dcl_check);
        self.pull_then(&rid, &pull, leg, cb, frozen, Some(fc), uw, Some(mark));
    }

    /// `verifier.ft_withdraw{token, receiver_id: self, amount}` then `on_cont_pulled`. `venue` =
    /// the swap leg's row as the fire resolved it (WP5 5e); `mark` = the fire's window (C70-78).
    #[allow(clippy::too_many_arguments)]
    fn pull_then(
        &self,
        rid: &str,
        pull: &IntentsPull,
        leg: Option<ChainLeg>,
        cb: u64,
        venue: Option<Frozen>,
        fc: Option<FireCharge>,
        uw: bool,
        mark: Option<U64>,
    ) {
        let me = env::current_account_id();
        let p = env::promise_create(
            crate::verifier(),
            "ft_withdraw",
            format!(
                "{{\"token\":\"{}\",\"receiver_id\":\"{me}\",\"amount\":\"{}\"}}",
                pull.token, pull.amount.0
            )
            .as_bytes(),
            NearToken::from_yoctonear(1),
            tg(GAS_VERIFIER),
        );
        #[derive(near_sdk::serde::Serialize)]
        #[serde(crate = "near_sdk::serde")]
        struct ContPullArgs<'a> {
            rid: &'a str,
            pull: &'a IntentsPull,
            swap: Option<ChainLeg>,
            fc: Option<FireCharge>,
            uw: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            venue: Option<&'a Frozen>,
            #[serde(skip_serializing_if = "Option::is_none")]
            mark: Option<U64>,
        }
        let args = near_sdk::serde_json::to_string(&ContPullArgs {
            rid,
            pull,
            swap: leg,
            fc,
            uw,
            venue: venue.as_ref(),
            mark,
        })
        .unwrap_or_else(|_| fail("E_JSON"));
        then_self(p, "on_cont_pulled", &args, cb);
    }

    /// v1.7 (A-10, m14): a continuation that moved nothing (`route_pull_failed`,
    /// `route_refund_refused`): its gas charge (`fc`, WP2) goes back to the day it was charged in (a
    /// 1.6.0-shaped receipt has none), and a relayer fire counts once in the route's
    /// `cont_noop_per_day` budget (WP1: the continuation's `rf` record, which also holds its
    /// co-signature nonce).
    fn cont_noop(&mut self, cont_id: u64, fc: Option<FireCharge>) {
        if let Some(fc) = fc {
            crate::release_day_gas(fc.day.0, u128::from(fc.gas.0).saturating_mul(crate::GAS_PRICE_BOUND));
        }
        let lim = self.route_limit(crate::platform::model::L_CONT_NOOP_PER_DAY);
        crate::fires::cont_noop(cont_id, lim, env::block_timestamp());
    }

    /// UNR-F-05: hand K_MEASURE from `on_cont_pulled` to `on_cont_unwrapped` when unwrapping
    /// (`renew` if still held, else `lock` only if wNEAR / `K_MEASURE` are free). When not
    /// unwrapping (or when another route acquired `K_MEASURE` after TTL), releases any lock held
    /// by `rid` and returns `false` so `unwrap_then` is skipped.
    fn acquire_unwrap_measure(&self, rid: &str, uw: bool) -> bool {
        if !uw {
            unlock(crate::unwrap::K_MEASURE, rid);
            return false;
        }
        if renew(crate::unwrap::K_MEASURE, rid) {
            return true;
        }
        if !busy_in(self.wrap.as_str(), &self.wrap) {
            lock(crate::unwrap::K_MEASURE, rid);
            return true;
        }
        unlock(crate::unwrap::K_MEASURE, rid);
        false
    }

    /// v1.7 (U3): `wrap.near_withdraw(amount)` (1 yocto), then `on_cont_unwrapped` pays `fee` from
    /// the NEAR that arrived and logs `cont_unwrapped`. C70-58: the route has ended, so its `pending` no longer
    /// holds the door: the report is a mark of its own.
    fn unwrap_then(&self, rid: &str, amount: u128, fee: u128) {
        let mark = crate::upgrade::mark_in_flight(crate::upgrade::SETTLE_WINDOW_BLOCKS);
        let p = env::promise_create(
            self.wrap.clone(),
            "near_withdraw",
            format!("{{\"amount\":\"{amount}\"}}").as_bytes(),
            NearToken::from_yoctonear(1),
            tg(crate::GAS_NEAR_WITHDRAW),
        );
        let args = near_sdk::borsh::to_vec(&(rid, U128(amount), U128(fee), Some(U64(mark))))
            .unwrap_or_else(|_| crate::fail("E_STATE"));
        env::promise_then(
            p,
            env::current_account_id(),
            "on_cont_unwrapped",
            &args,
            NearToken::from_yoctonear(0),
            Gas::from_gas(GAS_CONT_UNWRAPPED_CB),
        );
    }

    /// V16-07: releases `returned / funded` of a buy route's escrowed fee unpaid (a proven
    /// refund) and pays the rest (the part 1Click kept was traded).
    fn settle_escrow_refund(&mut self, rid: &str, r: &mut Route, returned: u128) {
        let x = r.fee_escrow.0;
        if x == 0 {
            return;
        }
        escrow_sub(x);
        r.fee_escrow = U128(0);
        let released = mul_div(x, returned.min(r.funded.0), r.funded.0.max(1));
        self.pay_fee(rid, x - released);
    }

    /// `mark`: the window of the continuation this ends (C70-78), cleared with its `pending`; None for an end that
    /// is no continuation's (`on_route_funded`) or a 1.6.0-shaped receipt's.
    fn route_done(&mut self, rid: &str, mut r: Route, state: RouteState, reason: &str, mark: Option<U64>) {
        crate::upgrade::clear_in_flight(mark);
        r.state = state;
        r.pending = false;
        let _ = save_route(rid, &r);
        // v1.7 (WP1): nothing fires a route that ended: its continuation's fire record goes with it
        crate::fires::Rf::remove(r.cont_id.0);
        let name = match state {
            RouteState::Held => "route_held",
            RouteState::Refunded => "route_refunded",
            _ => "route_done",
        };
        route_event(
            name,
            &format!(
                "{{\"id\":{},\"q\":\"{}\",\"amount\":\"{}\",\"reason\":\"{reason}\"}}",
                crate::jstr(rid),
                r.q,
                r.credited.0.saturating_sub(r.spent.0)
            ),
        );
    }

    /// v1.7 (A-03, Q19, §7.1 L9; plan §5.5 FR18): the owner's `force` pull closes every route that
    /// reserves `token` before it pulls (`route_abandoned{id, kind, fee}`, unlisted as Expired). A
    /// buy pays its escrowed fee, as at expiry; a sell pays the fee its continuation would have
    /// charged, on its signed minimum (`q_min`, wNEAR) at its frozen fee, so a force never skips a
    /// fee. Refused (E_ROUTE_PENDING) while any of them has a continuation in flight, so nothing is
    /// pulled or charged twice. A later delivery or refund is plain intents balance.
    pub(crate) fn abandon_reserving(&mut self, token: &AccountId) {
        let routes = reserving(token, &self.wrap);
        if routes.iter().any(|(_, r)| r.pending_live()) {
            fail("E_ROUTE_PENDING");
        }
        let sell_fees =
            routes.iter().filter(|(_, r)| r.kind != RouteKind::IntentsBuy).fold(0u128, |s, (id, r)| {
                s.saturating_add(bps(r.q_min.0, sell_fee(id).unwrap_or(self.fee.fee_bps)))
            });
        ok(check_reserve(crate::free_liquid(), sell_fees));
        for (id, mut r) in routes {
            let fee = match r.kind {
                RouteKind::IntentsBuy => {
                    let x = r.fee_escrow.0;
                    escrow_sub(x);
                    r.fee_escrow = U128(0);
                    crate::drop_route_spend(&id);
                    x
                }
                _ => bps(r.q_min.0, take_sell_fee(&id).unwrap_or(self.fee.fee_bps)),
            };
            r.state = RouteState::Expired;
            r.pending = false;
            let _ = save_route(&id, &r);
            crate::fires::Rf::remove(r.cont_id.0);
            route_event(
                "route_abandoned",
                &format!(
                    "{{\"id\":{},\"kind\":\"{:?}\",\"q\":\"{}\",\"fee\":\"{fee}\"}}",
                    crate::jstr(&id),
                    r.kind,
                    r.q
                ),
            );
            self.pay_fee(&id, fee);
        }
    }

    /// Pays (delivery proven) or releases (refund) a buy route's escrowed fee, once.
    fn settle_escrow(&mut self, rid: &str, r: &mut Route, pay: bool) {
        let x = r.fee_escrow.0;
        if x == 0 {
            return;
        }
        escrow_sub(x);
        r.fee_escrow = U128(0);
        if pay {
            self.pay_fee(rid, x);
            crate::drop_route_spend(rid);
        }
    }
}

crate::near_json! {
    /// IntentsSwap funding result. Nothing funded -> Refunded (escrow released, spend returned).
    #[private]
    pub fn on_route_funded(&mut self, rid: String, settle: SettleArgs) {
        let mut settle = settle;
        let amount = settle.amount.0;
        let used = match u128_result(128) {
            Err(()) => 0,
            Ok(r) => r.map_or(amount, |u| u.min(amount)),
        };
        // the reserved fee stays counted as spend (it is escrowed, paid on delivery)
        settle.fee = U128(0);
        if let Some(mut r) = load_route(&rid) {
            if used == 0 {
                self.settle_escrow(&rid, &mut r, false);
                // A1: the escrowed fee leaves the daily window (the input came back via finish_settle)
                self.release_route_fee(&rid);
                r.credited = U128(0);
                self.route_done(&rid, r, RouteState::Refunded, "fund_failed", None);
            } else if used < r.funded.0 {
                // partly funded: 1Click refunds a short deposit into the intents balance (INTENTS
                // refund) -> the continuation's refund pull recovers it
                r.funded = U128(used);
                let _ = save_route(&rid, &r);
            }
        }
        self.finish_settle(settle, used == 0, used, 0, 0);
    }

    /// V16-07: a refund pull runs only when the route's delivery token is absent from this
    /// account's intents balance (below the route's q_min). Else refused: the route is unchanged.
    /// `mark` (C70-78): the fire's window, ended here when the refund is refused, else carried to the pull.
    #[private]
    pub fn on_cont_refund_check(
        &mut self,
        rid: String,
        pull: IntentsPull,
        fc: Option<FireCharge>,
        uw: Option<bool>,
        mark: Option<U64>,
    ) {
        // card queue-contract WP5b (3): a route closed while its fire was pending (`expire_routes` past STRAND_BLOCKS,
        // `abandon_reserving`) is over: a callback landing after it changes nothing (what arrived is plain balance)
        let Some(mut r) = load_route(&rid).filter(|r| r.state != RouteState::Expired) else {
            return crate::upgrade::clear_in_flight(mark);
        };
        let bal = match env::promise_result_checked(0, 64) {
            Ok(b) => near_sdk::serde_json::from_slice::<U128>(&b).ok().map(|x| x.0),
            Err(_) => None,
        };
        if bal.is_none_or(|b| b >= r.q_min.0) || busy_in(pull.token.as_str(), &self.wrap) {
            crate::upgrade::clear_in_flight(mark);
            r.pending = false;
            let _ = save_route(&rid, &r);
            self.cont_noop(r.cont_id.0, fc);
            route_event(
                "route_refund_refused",
                &format!(
                    "{{\"id\":{},\"delivered\":\"{}\"}}",
                    crate::jstr(&rid),
                    bal.map_or("unknown".to_string(), |b| b.to_string())
                ),
            );
            return;
        }
        // UNR-F-05: coordinate IntentsBuy wNEAR refunds via K_MEASURE across ft_withdraw -> on_cont_pulled
        // (and on_cont_unwrapped when uw is true), regardless of uw.
        if r.kind == RouteKind::IntentsBuy && r.origin == self.wrap {
            lock(crate::unwrap::K_MEASURE, &rid);
        }
        let uw = uw.unwrap_or(false);
        self.pull_then(
            &rid,
            &pull,
            None,
            GAS_CHAIN_CB + if uw { GAS_CONT_UNWRAP } else { 0 },
            None,
            fc,
            uw,
            mark,
        );
    }
}

#[near]
impl TradingAccount {
    /// Continuation: the pull's result. `venue` (v1.7, WP5 5e): the swap leg's row as the fire
    /// resolved it; absent in a 1.6.0 receipt (the base table). `mark` (C70-78): the fire's window,
    /// ended here unless the swap is scheduled (then `on_cont_swapped` ends it); absent in a 1.6.0 receipt.
    #[allow(clippy::too_many_arguments)]
    #[private]
    pub fn on_cont_pulled(
        &mut self,
        rid: String,
        pull: IntentsPull,
        swap: Option<ChainLeg>,
        venue: Option<Frozen>,
        fc: Option<FireCharge>,
        uw: Option<bool>,
        mark: Option<U64>,
    ) {
        // card queue-contract WP5b (3): the strand-test build's pull never completes (Cargo.toml `strand-test`)
        if cfg!(feature = "strand-test") {
            env::panic_str("E_STRAND_TEST");
        }
        // UNR-E-07: consume any pending DCL check marker before every early return (Expired / pulled == 0 / Held).
        let do_dcl = take_cont_dcl_check(&rid);
        // card queue-contract WP5b (3): a route closed while its fire was pending (`expire_routes` past STRAND_BLOCKS,
        // `abandon_reserving`) is over: a callback landing after it changes nothing (what arrived is plain balance)
        let Some(mut r) = load_route(&rid).filter(|r| r.state != RouteState::Expired) else {
            unlock(crate::unwrap::K_MEASURE, &rid);
            return crate::upgrade::clear_in_flight(mark);
        };
        let uw = uw.unwrap_or(false);
        // V16-06: intents.near's ft_withdraw reports a failed token transfer as a SUCCESSFUL "0"
        // (refunded inside intents): what arrived is the returned amount; 0 = not delivered
        let pulled = match env::promise_result_checked(0, 64) {
            Ok(b) => near_sdk::serde_json::from_slice::<U128>(&b).map_or(0, |x| x.0.min(pull.amount.0)),
            Err(_) => 0,
        };
        if pulled == 0 {
            // not arrived yet / intents paused: the route is unchanged, retry later
            crate::upgrade::clear_in_flight(mark);
            r.pending = false;
            let _ = save_route(&rid, &r);
            self.cont_noop(r.cont_id.0, fc);
            unlock(r.q.as_str(), &rid);
            unlock(crate::unwrap::K_MEASURE, &rid);
            route_event(
                "route_pull_failed",
                &format!("{{\"id\":{},\"token\":\"{}\"}}", crate::jstr(&rid), pull.token),
            );
            return;
        }
        let amount = pulled;
        route_event(
            "route_pulled",
            &format!("{{\"id\":{},\"token\":\"{}\",\"amount\":\"{amount}\"}}", crate::jstr(&rid), pull.token),
        );
        r.credited = U128(r.credited.0.saturating_add(amount));
        if pull.token == r.origin && r.kind == RouteKind::IntentsBuy {
            // V16-07: fee and spend released pro rata to what actually came back
            self.settle_escrow_refund(&rid, &mut r, amount);
            // A1: a proven refund returns its spend (fee + input pro rata) to the daily window
            self.release_route_spend(&rid, amount);
            self.route_done(&rid, r, RouteState::Refunded, "refund", mark);
            // v1.7 (U3, checklist §4 W3; UNR-F-05): the refunded wNEAR turns back into NEAR (no fee)
            // only while K_MEASURE is held/acquired; otherwise K_MEASURE is released.
            if self.acquire_unwrap_measure(&rid, uw) {
                self.unwrap_then(&rid, amount, 0);
            }
            return;
        }
        match r.kind {
            RouteKind::IntentsSell if pull.token == r.origin => {
                take_sell_fee(&rid);
                unlock(crate::unwrap::K_MEASURE, &rid);
                return self.route_done(&rid, r, RouteState::Refunded, "refund", mark);
            }
            RouteKind::IntentsSell => {
                // the NEAR leg: fee on the wNEAR pulled, at the Chain dispatch's fee (v1.7, WP5
                // 5e; a route a 1.6.0 dispatch funded has none: STATE's fee)
                let fee = bps(amount, take_sell_fee(&rid).unwrap_or(self.fee.fee_bps));
                // UNR-F-05: unwrap only while K_MEASURE is held/acquired; if skipped (or !uw),
                // release K_MEASURE and collect the sell protocol fee now.
                let do_unwrap = self.acquire_unwrap_measure(&rid, uw);
                // v1.7 (U3, checklist §2b, §4 W4): the route ends here (a lost later callback can't
                // leave it pending); the pulled wNEAR is unwrapped and the fee paid from the NEAR
                // that arrived (`on_cont_unwrapped`). AUTO_UNWRAP off (or unwrap skipped): 1.6.0's order
                if !do_unwrap {
                    self.pay_fee(&rid, fee);
                }
                self.route_done(&rid, r, RouteState::Done, "pulled", mark);
                if do_unwrap {
                    self.unwrap_then(&rid, amount, fee);
                }
                return;
            }
            _ => {}
        }
        // buy: delivery proven -> the escrowed fee is earned
        self.settle_escrow(&rid, &mut r, true);
        let q = r.q.clone();
        match swap {
            None => {
                unlock(q.as_str(), &rid);
                self.route_done(&rid, r, RouteState::Held, "deadline", mark);
            }
            Some(leg) => {
                // C70-58: as `chain_mid`: Q stays in the wallet, nothing sends it
                if !holds(q.as_str(), &rid) {
                    return self.route_done(&rid, r, RouteState::Held, "lock_lost", mark);
                }
                let me = env::current_account_id();
                let fz = Fz::of(self, venue.as_ref().map(std::slice::from_ref), None);
                let e = fz.env(self, &me, env::block_timestamp());
                // v1.7 (WP5 5e, plan §3.3-§3.4): the swap sends Q into its venue: re-checked against
                // the live table; off -> Q stays in the wallet for this route (held, `venue_off`)
                let li = leg_info(&e, &leg, false);
                let dex = li.as_ref().map(|l| l.dex.to_string()).unwrap_or_default();
                if !self.send_ok(&rid, &[dex.as_str()], "on_cont_pulled") {
                    unlock(q.as_str(), &rid);
                    return self.route_done(&rid, r, RouteState::Held, "venue_off", mark);
                }
                if li.as_ref().is_ok_and(|l| busy_in(l.out.as_str(), &self.wrap)) {
                    unlock(q.as_str(), &rid);
                    return self.route_done(&rid, r, RouteState::Held, "out_busy", mark);
                }
                let need = li.as_ref().map_or(1, |l| l.native_out.max(1));
                if !reserve_ok_at(&rid, "on_cont_pulled", need) {
                    unlock(q.as_str(), &rid);
                    return self.route_done(&rid, r, RouteState::Held, "reserve", mark);
                }
                if do_dcl {
                    if let Some(out) = li.as_ref().ok().and_then(|l| l.out.parse::<AccountId>().ok()) {
                        let args = near_sdk::borsh::to_vec(&(&rid, U128(amount), &leg, venue.as_ref(), mark))
                            .unwrap_or_else(|_| crate::fail("E_STATE"));
                        r.state = RouteState::Pulled;
                        let _ = save_route(&rid, &r);
                        let p = env::promise_create(
                            out,
                            "storage_balance_of",
                            format!("{{\"account_id\":\"{me}\"}}").as_bytes(),
                            NearToken::from_yoctonear(0),
                            tg(GAS_CHAIN_VIEW),
                        );
                        let cb_gas = GAS_CHAIN_CB + self.leg_gas(&e, &leg) + GAS_CHAIN_CB + 2 * GAS_ACTION;
                        env::promise_then(
                            p,
                            me,
                            "on_cont_dcl_checked",
                            &args,
                            NearToken::from_yoctonear(0),
                            tg(cb_gas),
                        );
                        return;
                    }
                }
                #[derive(near_sdk::serde::Serialize)]
                #[serde(crate = "near_sdk::serde")]
                struct ContNext<'a> {
                    rid: &'a str,
                    amount: U128,
                    leg: &'a ChainLeg,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    venue: Option<&'a Frozen>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    mark: Option<U64>,
                }
                let args = near_sdk::serde_json::to_string(&ContNext {
                    rid: &rid,
                    amount: U128(amount),
                    leg: &leg,
                    venue: venue.as_ref(),
                    mark,
                })
                .unwrap_or_else(|_| crate::fail("E_JSON"));
                r.state = RouteState::Pulled;
                let _ = save_route(&rid, &r);
                let idx = self.leg_promise(&e, &leg, amount, &q, &rid, &[], None);
                then_self(idx, "on_cont_swapped", &args, GAS_CHAIN_CB);
            }
        }
    }

    /// DCL output registration view gate for relayer continuations (`C70-86`): verifies `me` is
    /// registered on `leg`'s output token before scheduling the DCL swap, else holds safely.
    #[private]
    pub fn on_cont_dcl_checked(
        &mut self,
        #[serializer(borsh)] rid: String,
        #[serializer(borsh)] amount: U128,
        #[serializer(borsh)] leg: ChainLeg,
        #[serializer(borsh)] venue: Option<Frozen>,
        #[serializer(borsh)] mark: Option<U64>,
    ) {
        let Some(r) = load_route(&rid).filter(|r| r.state != RouteState::Expired) else {
            return crate::upgrade::clear_in_flight(mark);
        };
        let q = r.q.clone();
        if !holds(q.as_str(), &rid) {
            return self.route_done(&rid, r, RouteState::Held, "lock_lost", mark);
        }
        if !crate::is_storage_registered(env::promise_result_checked(0, 512)) {
            unlock(q.as_str(), &rid);
            return self.route_done(&rid, r, RouteState::Held, "output_unregistered", mark);
        }
        let me = env::current_account_id();
        let fz = Fz::of(self, venue.as_ref().map(std::slice::from_ref), None);
        let e = fz.env(self, &me, env::block_timestamp());
        let li = leg_info(&e, &leg, false);
        let dex = li.as_ref().map(|l| l.dex.to_string()).unwrap_or_default();
        if !self.send_ok(&rid, &[dex.as_str()], "on_cont_dcl_checked") {
            unlock(q.as_str(), &rid);
            return self.route_done(&rid, r, RouteState::Held, "venue_off", mark);
        }
        if li.as_ref().is_ok_and(|l| busy_in(l.out.as_str(), &self.wrap)) {
            unlock(q.as_str(), &rid);
            return self.route_done(&rid, r, RouteState::Held, "out_busy", mark);
        }
        let need = li.as_ref().map_or(1, |l| l.native_out.max(1));
        if !reserve_ok_at(&rid, "on_cont_dcl_checked", need) {
            unlock(q.as_str(), &rid);
            return self.route_done(&rid, r, RouteState::Held, "reserve", mark);
        }
        let idx = self.leg_promise(&e, &leg, amount.0, &q, &rid, &[], None);
        #[derive(near_sdk::serde::Serialize)]
        #[serde(crate = "near_sdk::serde")]
        struct ContSwappedArgs<'a> {
            rid: &'a str,
            amount: U128,
            leg: &'a ChainLeg,
            #[serde(skip_serializing_if = "Option::is_none")]
            venue: Option<&'a Frozen>,
            #[serde(skip_serializing_if = "Option::is_none")]
            mark: Option<U64>,
        }
        let args = near_sdk::serde_json::to_string(&ContSwappedArgs {
            rid: &rid,
            amount,
            leg: &leg,
            venue: venue.as_ref(),
            mark,
        })
        .unwrap_or_else(|_| crate::fail("E_JSON"));
        then_self(idx, "on_cont_swapped", &args, GAS_CHAIN_CB);
    }

    /// v1.7 (U3, checklist §2b; FR5): the unwrap of a continuation's pulled wNEAR. The fee (a sell's
    /// bps of what was pulled, 0 for a buy's refund) is paid either way, from native NEAR under the
    /// reserve rule (`pay_fee`); a failed unwrap leaves the wNEAR. Event `cont_unwrapped{id, amount, ok}`.
    #[private]
    pub fn on_cont_unwrapped(
        &mut self,
        #[serializer(borsh)] rid: String,
        #[serializer(borsh)] amount: U128,
        #[serializer(borsh)] fee: U128,
        #[serializer(borsh)] mark: Option<U64>,
    ) {
        crate::upgrade::clear_in_flight(mark);
        crate::chain::unlock(crate::unwrap::K_MEASURE, &rid);
        let ok = !matches!(env::promise_result_checked(0, 0), Err(PromiseError::Failed));
        route_event(
            "cont_unwrapped",
            &format!("{{\"id\":{},\"amount\":\"{}\",\"ok\":{ok}}}", crate::jstr(&rid), amount.0),
        );
        self.pay_fee(&rid, fee.0);
    }

    /// v1.7 (A-02): anyone may run the bounded sweep, paying its gas: it closes only routes past
    /// their expiry, as every door does first (`routes_expired`). Moves nothing else.
    /// W20: the closes run on its caller's gas beyond GAS_OVERHEAD (its own budget: the state write); the door that
    /// closes expired routes when no other door has gas to spare (the owner, the executor's account, anyone).
    pub fn sweep_routes(&mut self) {
        self.sweep(crate::policy::GAS_OVERHEAD);
    }

    pub fn get_routes(&self) -> Vec<(String, Route)> {
        route_index().into_iter().filter_map(|id| load_route(&id).map(|r| (id, r))).collect()
    }
}

crate::near_json! {
    /// Continuation: leg 2's result -> Done, or Held (Q stays, per route). `venue`: as for
    /// `on_cont_pulled`; `mark` (C70-78): the fire's window, ended here.
    #[private]
    pub fn on_cont_swapped(
        &mut self,
        rid: String,
        amount: U128,
        leg: ChainLeg,
        venue: Option<Frozen>,
        mark: Option<U64>,
    ) {
        // card queue-contract WP5b (3): a route closed while its fire was pending (`expire_routes` past STRAND_BLOCKS,
        // `abandon_reserving`) is over: a callback landing after it changes nothing (what arrived is plain balance)
        let Some(mut r) = load_route(&rid).filter(|r| r.state != RouteState::Expired) else {
            return crate::upgrade::clear_in_flight(mark);
        };
        let me = env::current_account_id();
        let fz = Fz::of(self, venue.as_ref().map(std::slice::from_ref), None);
        let used = match u128_result(128) {
            Err(()) => 0,
            Ok(x) => self.leg_used(&fz.env(self, &me, env::block_timestamp()), &leg, amount.0, x),
        };
        unlock(r.q.as_str(), &rid);
        r.spent = U128(r.spent.0.saturating_add(used));
        r.state = RouteState::Funded; // route_done sets the final state
        if used < amount.0 {
            self.route_done(&rid, r, RouteState::Held, "leg2_failed", mark);
        } else {
            self.route_done(&rid, r, RouteState::Done, "swapped", mark);
        }
    }

    /// v1.6 views (routing C.4).
    pub fn get_route(&self, id: String) -> Option<Route> {
        // INDEP-5: an unlisted pre-9a0dd084 record reads as absent; a listed one fails closed
        super::store::load_route_by_id(&id)
    }

    /// C70-58 (time rules D4; owner, 1 yocto, also the signed `release_lock`): frees `token`'s lock when its
    /// holder can no longer release it (`release_lock`). `lock_released{token, holder, by: "owner"}`.
    #[payable]
    pub fn owner_release_lock(&mut self, token: AccountId) {
        self.assert_owner();
        release_lock(token.as_str());
        crate::platform::controls::carry_from_input();
    }

    pub fn get_q_lock(&self, q: AccountId) -> Option<(String, U64)> {
        lock_of(q.as_str()).map(|(h, e)| (h, U64(e)))
    }

    pub fn get_order_via(&self, order_id: U64) -> Option<OrderVia> {
        load_via(order_id.0)
    }

    pub fn get_order_route(&self, order_id: U64) -> Option<route::RouteClassIn> {
        let o = crate::load_order(order_id.0)?;
        load_order_route(order_id.0).map(|ro| ro.to_view(&o.dexes))
    }
}
