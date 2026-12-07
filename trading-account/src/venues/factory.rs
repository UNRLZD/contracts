//! Factory-held curves (trading-plan §1.4, 1.7, 1.8, 1.9, 1.10 dragonpad):
//!
//! | pad | buy | sell |
//! |---|---|---|
//! | Vista launch | `F.buy{token_id, min_out}`, deposit amount + 0.00125 N | `t.ft_transfer_call{F, {"sell":{"min_out"}}}`, native payout |
//! | Vista DEX | `F.swap_near_for_token{token_id, min_out}`, payable | `t.ft_transfer_call{F, {"swap_to_near":{"min_out"}}}` |
//! | Nearrr | `F.buy{token_id, min_out}`, payable | `t.ft_transfer_call{F, {"sell":{"min_out"}}}` |
//! | Nira | `F.buy{launch_id, min_tokens_out, deadline_ms}`, amount (+ 0.02 N on the first buy of a launch: `setup`); Q: `Q.ft_transfer_call{F, {"buy":{..}}}` | `F.sell{launch_id, token_in, min_out, deadline_ms}`, 1 yocto |
//! | meme.cooking | `wrap.ft_transfer_call{F, {"Deposit":{"meme_id"}}}` | none (CurveClaim withdraw) |
//! | dragonpad | `F.buy{token_id, min_tokens_out}`, payable, NEAR only | `t.ft_transfer_call{F, {"sell":{"min_quote_out"}}}` |
//!
//! Every token id must be `<label>.<F>` (Nearrr/dragonpad tokens are created by the factory); Vista
//! tokens (both stages) are `<label>.launch.vistadev.near` or `vista.vistadev.near` (`vista_token`).
//! Nira balances live in the factory until graduation: the order identity of a Nira position is
//! the synthetic `<launch_id>.<F>` (nothing is sent to it).
use super::*;
use crate::{SettleArgs, TradingAccount};
use near_sdk::{env, serde_json, Gas, NearToken, Promise};

fn near_only(t: &CurveTrade) -> Result<(), &'static str> {
    if t.quote.is_some() {
        return Err(E_QUOTE);
    }
    Ok(())
}

fn factory_token(t: &CurveTrade) -> Result<AccountId, &'static str> {
    let token = market_token(&t.market)?;
    if !one_label_under(&t.venue, &token) {
        return Err(E_MARKET);
    }
    Ok(token)
}

/// Vista's launch factory: every Vista token is `<label>.launch.vistadev.near` (C: get_launches),
/// and the DEX (`dex.vistadev.near`) also pools the house token `vista.vistadev.near` (C:
/// get_pools). Graduated tokens stay under the LAUNCH factory, never under the DEX. Mainnet ids,
/// hardcoded on purpose: they are the only Vista deployment.
pub const VISTA_LAUNCH: &str = "launch.vistadev.near";
pub const VISTA_TOKEN: &str = "vista.vistadev.near";

/// The token of a Vista trade (launch curve or DEX pool): one label under VISTA_LAUNCH, or the
/// exact VISTA_TOKEN. v1.7 (WP5 5e): an overlay entry's `token_rule` replaces it (V-03).
fn vista_token(t: &CurveTrade, c: &Ctx) -> Result<AccountId, &'static str> {
    let token = market_token(&t.market)?;
    if token_ok(c.rule(&t.venue).as_ref(), &token, || is_vista_token(&token)) {
        return Ok(token);
    }
    Err(E_MARKET)
}

/// v1.7 (WP5 5e): a dragonpad token: one label under the factory, or its overlay `token_rule`.
fn dragon_token(t: &CurveTrade, c: &Ctx) -> Result<AccountId, &'static str> {
    let token = market_token(&t.market)?;
    if !token_ok(c.rule(&t.venue).as_ref(), &token, || one_label_under(&t.venue, &token)) {
        return Err(E_MARKET);
    }
    Ok(token)
}

pub fn is_vista_token(token: &AccountId) -> bool {
    VISTA_LAUNCH.parse::<AccountId>().is_ok_and(|l| one_label_under(&l, token))
        || token.as_str() == VISTA_TOKEN
}

/// Nearrr buys: the pad checks `min_out` against its curve output BEFORE the token's transfer
/// tax, which the token then takes (memo "tax"). Measured on the real wasm (sandbox, 0.5 N buys,
/// ft_transfer events): `Standard` tokens keep 0.5%; `Tax` tokens keep `buy_tax_bps` + 1%
/// (0 -> 1.0%, 50 -> 1.5%, 100 -> 2.0%, 300 -> 4.0%, 450 -> 5.5%, 500 -> 6.0%). The token wasm
/// (AV2tF8CM) refuses "tax > 10%", so the total is at most 1100 bps.
pub const NEARRR_MAX_TAX_BPS: u128 = 1_100;
/// `Standard` mode's transfer cut (C, measured).
pub const NEARRR_STANDARD_TAX_BPS: u128 = 50;
/// `Tax` mode's platform cut on top of the token's `buy_tax_bps` (C, measured).
pub const NEARRR_PLATFORM_TAX_BPS: u128 = 100;
/// Step 1 (the planned call): the token's `tax_state` view.
pub const GAS_TAX_VIEW: u64 = 5;
/// The pad refuses a buy with less than 180 TGas attached (real wasm: "attach at least 180 TGas").
pub const GAS_NEARRR_BUY: u64 = 185;
/// This account's balance of the output token, read before and after the buy (V16-02).
pub const GAS_BALANCE_VIEW: u64 = 5;
/// `on_nearrr_settled`: reads the after-balance, settles.
pub const GAS_CB_NEARRR_SETTLED: u64 = crate::GAS_CALLBACK;
/// `on_nearrr_before`: its own work + the buy + the after-balance view + the settle callback.
/// v1.7 (WP5 5e review m1): its own work is 12 TGas (8 before). The send step's re-check reads the
/// whole venue table, and the review measured 5.65 TGas burnt with the config at its ceiling (47
/// overlay entries, 71 rows; sandbox, the merged wasm, docs/audit/v170-wp5e-review.md E-2): 12 keeps
/// 2x. A Nearrr buy declared 220 TGas (W12, on_nearrr_tax's own 9 below: 221, what the clients send,
/// packages/trade/src/venues/pads.ts `g(216, 221)`). WP5b max inputs (CTO 25 Nov 13:38Z, one rule: every fixed budget
/// at least 2x its max-input worst): its own work 12 -> 18, 2x 8.535 TGas at 2.0 MB with 1,024 orders, 1,023 pending,
/// 1,024 B triggers (tests/tests/v170_wp5b_rows.rs `wp5b_cb_nearrr_at_max_inputs` asserts the equality).
pub const GAS_CB_NEARRR_BEFORE: u64 = 18 + GAS_NEARRR_BUY + GAS_BALANCE_VIEW + GAS_CB_NEARRR_SETTLED;
/// on_nearrr_tax's own work. Card queue-contract WP5b W12 (CTO 25 Nov 10:59Z; a budget below 2x its measured burn is
/// raised, docs/contracts/ta-170-config-pages.md:508-509): 8 -> 9, 2x its 4.215 TGas with loading at 2.0 MB
/// (tests/tests/v170_wp5b_rows.rs `wp5b_flatness`, the Nearrr buy, at 5ac71a983), up to the next whole TGas. Held
/// to the rule because running out strands: no NEAR has left yet, but no settle runs, so an order stays pending until
/// a cancel (lib.rs `execute_order`, E_ORDER_PENDING), the output lock holds to its TTL and the day spend is not
/// given back (`settle_fee`). WP5b max inputs (CTO 25 Nov 13:38Z): 9 -> 17, 2x 8.098 TGas at 2.0 MB with 1,024 orders,
/// 1,023 pending, 1,024 B triggers (`wp5b_cb_nearrr_at_max_inputs`).
pub const GAS_CB_NEARRR_TAX_OWN: u64 = 17;
/// `on_nearrr_tax`: its own work + the before-balance view + everything after it.
pub const GAS_CB_NEARRR: u64 = GAS_CB_NEARRR_TAX_OWN + GAS_BALANCE_VIEW + GAS_CB_NEARRR_BEFORE;

/// The total bps a buy of this token loses after the pad's check, from its `tax_state` JSON
/// (`{"mode": "Standard" | "Tax" | .., "buy_tax_bps": n, ..}`). None = unreadable, an unknown
/// mode or above NEARRR_MAX_TAX_BPS: the buy is refused (clean refund).
pub fn nearrr_tax_bps(state: &[u8]) -> Option<u128> {
    #[derive(near_sdk::serde::Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct TaxState {
        mode: String,
        buy_tax_bps: u16,
    }
    let st: TaxState = near_sdk::serde_json::from_slice(state).ok()?;
    let total = match st.mode.as_str() {
        "Standard" => NEARRR_STANDARD_TAX_BPS,
        "Tax" => u128::from(st.buy_tax_bps) + NEARRR_PLATFORM_TAX_BPS,
        _ => return None,
    };
    (total <= NEARRR_MAX_TAX_BPS).then_some(total)
}

/// The bound sent to the Nearrr pad so that the post-tax delivery is >= the user's `min_out`:
/// ceil(min_out x 10_000 / (10_000 - tax_bps)). Fail-closed: the pad refunds the whole buy when it
/// can't meet it. Sells are not affected: the pad checks the NEAR it pays out natively (untaxed).
pub fn nearrr_pad_min(min_out: u128, tax_bps: u128) -> Result<u128, &'static str> {
    if tax_bps > NEARRR_MAX_TAX_BPS {
        return Err(E_BAD_OP);
    }
    let n = min_out.checked_mul(10_000).ok_or(E_BAD_OP)?;
    Ok(n.div_ceil(10_000 - tax_bps))
}

fn nearrr_buy_plan(t: &CurveTrade, c: &Ctx, token: AccountId, dex: u16) -> Result<Plan, &'static str> {
    let f = &t.venue;
    let label = token.as_str().strip_suffix(&format!(".{f}")).ok_or(E_MARKET)?.as_bytes();
    let mut buf = [0u8; 48];
    buf.get_mut(..label.len()).ok_or(E_MARKET)?.copy_from_slice(label);
    let len = u8::try_from(label.len()).map_err(|_| E_MARKET)?;
    let view = fcall(&token, "tax_state", "{}".to_string(), 0, GAS_TAX_VIEW * TGAS);
    let mut p = buy_plan(
        t,
        c,
        BuyShape {
            calls: vec![view],
            settle: Settle::NearrrTax { min_out: t.min_out.0, dex, label: buf, len },
            extra: 0,
            out: token.clone(),
            order_dex: f.clone(),
            storage: vec![token],
            orderable: true,
        },
    );
    // the NEAR leaves in the callback's buy: counted here so run's reserve check sees it
    p.native_out = p.native_out.saturating_add(t.amount.0);
    // the op declares (and run budgets) the whole chain: view + callback (buy + settle inside)
    p.gas = (GAS_TAX_VIEW + GAS_CB_NEARRR - crate::GAS_CALLBACK) * TGAS;
    if p.gas > t.gas.0 {
        return Err(E_GAS);
    }
    Ok(p)
}

/// The callback `run` attaches to the tax view (via settle::callback). `factory` = an overlay
/// factory's id (v1.7, WP5 5e: named by id, never by index; a base entry keeps its index).
pub fn nearrr_first_callback(
    settle_json: &str,
    min_out: u128,
    dex: u16,
    label: &[u8],
    factory: Option<&AccountId>,
) -> (&'static str, String, u64) {
    let label = String::from_utf8_lossy(label);
    let f = factory.map_or(String::new(), |f| format!(",\"factory\":\"{f}\""));
    (
        "on_nearrr_tax",
        format!(
            "{{\"settle\":{settle_json},\"min_out\":\"{min_out}\",\"dex\":{dex},\"label\":\"{label}\"{f}}}"
        ),
        GAS_CB_NEARRR,
    )
}

crate::near_json! {
    /// Nearrr buy step 2: after the token's `tax_state`. Read as the order-fire gate reads it
    /// (R2-06 owner rule, venues/tax.rs): a failed view receipt = 0 (the untaxed template has no
    /// tax_state); a result over 16 KiB, unparsable, an unknown mode or above the max -> a clean
    /// failed swap (no NEAR left: no fee, spend back, an order reopens). Else the pad buy with the
    /// tax-adjusted bound, settled as NearInFull.
    /// `factory` (v1.7, WP5 5e): an overlay factory frozen by id; absent = the base entry at `dex`.
    #[private]
    pub fn on_nearrr_tax(
        &mut self,
        settle: SettleArgs,
        min_out: U128,
        dex: u16,
        label: String,
        factory: Option<AccountId>,
    ) {
        let tax = match super::tax::read_view() {
            Ok(Some(b)) => nearrr_tax_bps(&b),
            Ok(None) => Some(0),
            Err(_) => None,
        };
        let pad_min = tax.and_then(|x| nearrr_pad_min(min_out.0, x).ok());
        let token = format!("{label}.{}", self.nearrr_factory(dex, factory.as_ref()));
        let token: AccountId = token.parse().unwrap_or_else(|_| env::panic_str("E_STATE"));
        let Some(pad_min) = pad_min else {
            return self.nearrr_refused(settle, &token, tax.map_or("null".to_string(), |x| x.to_string()));
        };
        // step 3 needs this account's token balance BEFORE the buy (the refund proof, V16-02); v1.7
        // (WP1, A-06): the op's min_out rides along for the fill threshold
        // v1.7 (C70-40): the builder's transfer gas, passed down to on_nearrr_settled
        let bg = settle.builder_tgas();
        #[derive(near_sdk::serde::Serialize)]
        #[serde(crate = "near_sdk::serde")]
        struct NearrrBeforeArgs<'a> {
            settle: &'a SettleArgs,
            token: &'a AccountId,
            pad_min: U128,
            dex: u16,
            #[serde(skip_serializing_if = "Option::is_none")]
            factory: Option<&'a AccountId>,
            #[serde(skip_serializing_if = "Option::is_none")]
            min_out: Option<U128>,
        }
        let next = serde_json::to_vec(&NearrrBeforeArgs {
            settle: &settle,
            token: &token,
            pad_min: U128(pad_min),
            dex,
            factory: factory.as_ref(),
            min_out: Some(min_out),
        })
        .unwrap_or_else(|_| env::panic_str("E_JSON"));
        Promise::new(token.clone())
            .function_call(
                "ft_balance_of",
                format!("{{\"account_id\":\"{}\"}}", env::current_account_id()).into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_BALANCE_VIEW),
            )
            .then(Promise::new(env::current_account_id()).function_call(
                "on_nearrr_before",
                next,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_CB_NEARRR_BEFORE + bg),
            ))
            .detach();
    }

    /// Nearrr buy step 3: after the before-balance view. Sends the pad buy with the NEAR, then
    /// reads the balance again for `on_nearrr_settled`. Unreadable balance / no longer funded ->
    /// a clean failed swap (no NEAR left).
    /// `factory`: as for `on_nearrr_tax`.
    /// `min_out` (v1.7, WP1): the op's min_out, for `on_nearrr_settled`'s fill threshold; absent in
    /// a 1.6.0 receipt (threshold 1, as 1.6.0).
    #[private]
    pub fn on_nearrr_before(
        &mut self,
        settle: SettleArgs,
        token: AccountId,
        pad_min: U128,
        dex: u16,
        factory: Option<AccountId>,
        min_out: Option<U128>,
    ) {
        let before = match env::promise_result_checked(0, 64) {
            Ok(b) => serde_json::from_slice::<U128>(&b).ok(),
            Err(_) => None,
        };
        let amount = settle.amount.0;
        // run reserved it (native_out), but a concurrent execute / withdraw may have spent it since:
        // the same reserve rule as run, checked before the deposit is scheduled (a callback that
        // attached more than it holds would fail after the fact, with no settle). v1.7 (A-07): the one
        // callback rule, escrowed route fees counted out (`reserve_ok_at`)
        let funded = crate::chain::exec::reserve_ok_at(&settle.client_order_id, "on_nearrr_before", amount);
        let (Some(before), true) = (before, funded) else {
            return self.nearrr_refused(settle, &token, "\"unfunded_or_no_balance\"".to_string());
        };
        let f = self.nearrr_factory(dex, factory.as_ref());
        // v1.7 (WP5 5e, plan §3.3-§3.4): the buy sends the NEAR to the pad: re-checked against the
        // live table; off -> a clean failed swap, nothing sent, `send_refused` its only event (review
        // m2: a `nearrr_tax_refused` would read as a tax refusal to the executor and the engine)
        if !self.send_ok(&settle.client_order_id, &[f.as_str()], "on_nearrr_before") {
            crate::chain::unlock(token.as_str(), &lock_holder(&settle.client_order_id));
            return self.finish_settle(settle, true, 0, 0, 0);
        }
        let me = env::current_account_id();
        let bg = settle.builder_tgas();
        #[derive(near_sdk::serde::Serialize)]
        #[serde(crate = "near_sdk::serde")]
        struct NearrrSettledArgs<'a> {
            settle: &'a SettleArgs,
            before: U128,
            token: &'a AccountId,
            #[serde(skip_serializing_if = "Option::is_none")]
            min_out: Option<U128>,
        }
        let next = serde_json::to_vec(&NearrrSettledArgs { settle: &settle, before, token: &token, min_out })
            .unwrap_or_else(|_| env::panic_str("E_JSON"));
        Promise::new(f)
            .function_call(
                "buy",
                format!("{{\"token_id\":\"{token}\",\"min_out\":\"{}\"}}", pad_min.0).into_bytes(),
                NearToken::from_yoctonear(amount),
                Gas::from_tgas(GAS_NEARRR_BUY),
            )
            .then(Promise::new(token.clone()).function_call(
                "ft_balance_of",
                format!("{{\"account_id\":\"{me}\"}}").into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_BALANCE_VIEW),
            ))
            .then(Promise::new(me).function_call(
                "on_nearrr_settled",
                next,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_CB_NEARRR_SETTLED + bg),
            ))
            .detach();
    }

    /// Nearrr buy step 4. The pad's buy never panics on slippage: it refunds the whole NEAR by
    /// Transfer inside a successful receipt, and its result is the same ("") either way (sandbox,
    /// real wasm). The fate comes from the OUTPUT TOKEN alone, never from a NEAR delta (V16-02; v1.7
    /// WP1, A-06 / UNR-C-05, plan §5.14 design 1): run took this token's lock (`lock_output`) for the
    /// whole buy, so no swap, Chain, device withdraw or cross-chain withdraw of it can run meanwhile
    /// (E_Q_BUSY), and every NEP-141 inflow is permanent (`ft_on_transfer` keeps it), so nothing can
    /// lend tokens for the window. Under the lock, with the after-balance read:
    /// - received >= the threshold `max(1, ceil(min_out x (10,000 - NEARRR_MAX_TAX_BPS) / 10,000))`
    ///   (89% of min_out: a creator may raise the tax mid-fill, R16-2): a fill, the full fee (1.6.0's
    ///   `near_in_full`);
    /// - below it (dust or nothing): no fill, `nearrr_refunded{client_order_id, received, threshold}`,
    ///   no fee, spend back, an order REOPENS (R2-05, UNR-A-02); dust received stays the user's.
    ///
    /// The lock expired or re-taken, or the after-balance unreadable: no proof either way, so the
    /// order is consumed with no fee and its spend kept (`nearrr_unproven{client_order_id, reason,
    /// received}`; the user is told once). `min_out` absent (a 1.6.0 receipt): threshold 1.
    #[private]
    pub fn on_nearrr_settled(
        &mut self,
        settle: SettleArgs,
        before: U128,
        token: AccountId,
        min_out: Option<U128>,
    ) {
        let mut settle = settle;
        let holder = lock_holder(&settle.client_order_id);
        let locked = crate::chain::lock_of(token.as_str()).is_some_and(|(h, _)| h == holder);
        crate::chain::unlock(token.as_str(), &holder);
        let after = match env::promise_result_checked(0, 64) {
            Ok(b) => serde_json::from_slice::<U128>(&b).ok(),
            Err(_) => None,
        };
        let received = after.map(|a| a.0.saturating_sub(before.0));
        let threshold = nearrr_threshold(min_out.map_or(0, |m| m.0));
        let id = serde_json::to_string(&settle.client_order_id).unwrap_or_default();
        let (amount, fee) = (settle.amount.0, settle.fee.0);
        // v1.7 (C70-40): a fill charges the builder's whole reserve, as ours (near_in_full)
        let bc = crate::builder::charge(settle.builder.as_ref(), |_, reserved| reserved);
        match (received, locked) {
            (Some(r), true) if r >= threshold => self.finish_settle(settle, false, amount, fee, bc),
            (Some(r), true) => {
                env::log_str(&format!(
                    "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"nearrr_refunded\",\"data\":{{\"client_order_id\":{id},\"received\":\"{r}\",\"threshold\":\"{threshold}\"}}}}"
                ));
                // an honest venue reporting "0" (UNR-A-02): spend back, an order reopens
                settle.proof = Some("token".into());
                self.finish_settle(settle, false, 0, 0, 0)
            }
            (r, _) => {
                let reason = if locked { "unreadable" } else { "lock_expired" };
                let r = r.map_or("null".to_string(), |x| format!("\"{x}\""));
                env::log_str(&format!(
                    "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"nearrr_unproven\",\"data\":{{\"client_order_id\":{id},\"reason\":\"{reason}\",\"received\":{r}}}}}"
                ));
                self.finish_settle(settle, false, amount, 0, 0)
            }
        }
    }
}

/// A-06: the output a Nearrr buy must deliver to count as a fill: 89% of `min_out` (rounded up), at
/// least 1 (plan §2.1 A-06).
pub fn nearrr_threshold(min_out: u128) -> u128 {
    crate::fires::mul_div_ceil(min_out, 10_000 - NEARRR_MAX_TAX_BPS, 10_000).max(1)
}

/// The holder id of a Nearrr buy's output-token lock.
pub fn lock_holder(client_order_id: &str) -> String {
    format!("nearrr:{client_order_id}")
}

/// v1.6 hook for `run` (R2-05): a Nearrr buy locks its output token from the execute until
/// `on_nearrr_settled`, so the token-balance proof of a refund can't be faked by another op on
/// the same token. E_Q_BUSY if a route or another Nearrr buy holds it.
pub fn lock_output(p: &Plan, client_order_id: &str) {
    if matches!(p.settle, Settle::NearrrTax { .. }) {
        crate::chain::lock(&p.swap.out, &lock_holder(client_order_id));
    }
}

impl TradingAccount {
    /// The pad of a Nearrr buy: the overlay factory the dispatch froze by id, else the base
    /// table's entry at `dex` (STATE's allowlist never changes, I7).
    fn nearrr_factory(&self, dex: u16, factory: Option<&AccountId>) -> AccountId {
        if let Some(f) = factory {
            return f.clone();
        }
        self.dex_allowlist
            .get(usize::from(dex))
            .filter(|d| d.kind == DexKind::FactoryCurve(FactoryPad::Nearrr))
            .map(|d| d.id.clone())
            .unwrap_or_else(|| env::panic_str("E_STATE"))
    }

    /// Nothing sent to the pad: a clean failed swap (no fee, spend back, an order reopens).
    fn nearrr_refused(&mut self, settle: SettleArgs, token: &AccountId, why: String) {
        crate::chain::unlock(token.as_str(), &lock_holder(&settle.client_order_id));
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"nearrr_tax_refused\",\"data\":{{\"client_order_id\":{},\"tax_bps\":{}}}}}",
            serde_json::to_string(&settle.client_order_id).unwrap_or_default(),
            why
        ));
        self.finish_settle(settle, true, 0, 0, 0);
    }
}

/// Deadline in ms (Nira).
fn deadline_ms(c: &Ctx) -> String {
    (c.deadline_ns() / 1_000_000).to_string()
}

pub fn nira_buy_msg(launch_id: &str, min_out: u128, deadline_ms: &str) -> String {
    format!(
        "{{\"buy\":{{\"launch_id\":{},\"min_tokens_out\":\"{min_out}\",\"deadline_ms\":{}}}}}",
        crate::jstr(launch_id),
        crate::jstr(deadline_ms)
    )
}

pub fn plan(pad: FactoryPad, buy: bool, t: &CurveTrade, c: &Ctx) -> Result<Plan, &'static str> {
    if t.max_out.is_some() {
        return Err(E_BAD_OP);
    }
    let f = &t.venue;
    let (a, m, g) = (t.amount.0, t.min_out.0, t.gas.0);
    let sell_ft = |token: AccountId, msg: String| -> Plan {
        let call = ft_call(&token, f, a, &msg, g);
        sell_plan(
            t,
            c,
            SellShape {
                calls: vec![call],
                settle: Settle::Token,
                token_in: token.clone(),
                order_dex: f.clone(),
                storage: vec![token],
            },
        )
    };
    // `full`: the pad never refunds part of a SUCCESSFUL buy (slippage panics, or refunds all of it
    // by Transfer as Nearrr does): Settle::NearInFull charges the whole fee on success (gas
    // refunds can't shave it) and treats a measured full refund as an honest "0". Otherwise
    // (Vista's curve-completion `refund`): Settle::NearIn, fee on amount - measured refund.
    let payable_buy =
        |method: &'static str, args: String, extra: u128, token: AccountId, full: bool| -> Plan {
            buy_plan(
                t,
                c,
                BuyShape {
                    calls: vec![fcall(f, method, args, a.saturating_add(extra), g)],
                    settle: if full { Settle::NearInFull } else { Settle::NearIn },
                    extra,
                    out: token.clone(),
                    order_dex: f.clone(),
                    storage: vec![token],
                    orderable: true,
                },
            )
        };
    Ok(match (pad, buy) {
        (FactoryPad::VistaLaunch, true) => {
            near_only(t)?;
            let token = vista_token(t, c)?;
            let args = format!("{{\"token_id\":\"{token}\",\"min_out\":\"{m}\"}}");
            payable_buy("buy", args, VISTA_BUY_STORAGE, token, false)
        }
        (FactoryPad::VistaLaunch, false) => {
            near_only(t)?;
            sell_ft(vista_token(t, c)?, format!("{{\"sell\":{{\"min_out\":\"{m}\"}}}}"))
        }
        (FactoryPad::VistaDex, true) => {
            near_only(t)?;
            let token = vista_token(t, c)?;
            let args = format!("{{\"token_id\":\"{token}\",\"min_out\":\"{m}\"}}");
            payable_buy("swap_near_for_token", args, 0, token, true)
        }
        (FactoryPad::VistaDex, false) => {
            near_only(t)?;
            sell_ft(vista_token(t, c)?, format!("{{\"swap_to_near\":{{\"min_out\":\"{m}\"}}}}"))
        }
        (FactoryPad::Nearrr, true) => {
            near_only(t)?;
            let token = factory_token(t)?;
            // `dex` is set by venues::plan (the allowlist index of this factory)
            nearrr_buy_plan(t, c, token, 0)?
        }
        (FactoryPad::Nearrr, false) => {
            near_only(t)?;
            sell_ft(factory_token(t)?, format!("{{\"sell\":{{\"min_out\":\"{m}\"}}}}"))
        }
        (FactoryPad::Dragonpad, true) => {
            // dragonpad buys are NEAR only (no ft_on_transfer buy variant, trading-plan §1.10)
            near_only(t)?;
            let token = dragon_token(t, c)?;
            let args = format!("{{\"token_id\":\"{token}\",\"min_tokens_out\":\"{m}\"}}");
            payable_buy("buy", args, 0, token, true)
        }
        (FactoryPad::Dragonpad, false) => {
            near_only(t)?;
            sell_ft(dragon_token(t, c)?, format!("{{\"sell\":{{\"min_quote_out\":\"{m}\"}}}}"))
        }
        (FactoryPad::Nira, true) => {
            let launch = market_str(&t.market)?;
            let pos = synthetic(launch, f)?;
            match &t.quote {
                None => {
                    let args = format!(
                        "{{\"launch_id\":{},\"min_tokens_out\":\"{m}\",\"deadline_ms\":{}}}",
                        crate::jstr(launch),
                        crate::jstr(&deadline_ms(c))
                    );
                    // the curve keeps NIRA_BUY_STORAGE from the account's first buy of a launch and
                    // trades the whole deposit on later ones: attached (and counted) only with `setup`
                    let extra = if t.setup { NIRA_BUY_STORAGE } else { 0 };
                    let mut p = payable_buy("buy", args, extra, pos, true);
                    // internal balance: nothing to register (the synthetic id is not an account)
                    p.storage = vec![];
                    p
                }
                Some(q) => {
                    let call = ft_call(q, f, a, &nira_buy_msg(launch, m, &deadline_ms(c)), g);
                    buy_plan(
                        t,
                        c,
                        BuyShape {
                            calls: vec![call],
                            settle: Settle::Token,
                            extra: 0,
                            out: pos,
                            order_dex: f.clone(),
                            storage: vec![],
                            orderable: true,
                        },
                    )
                }
            }
        }
        (FactoryPad::Nira, false) => {
            let launch = market_str(&t.market)?;
            let args = format!(
                "{{\"launch_id\":{},\"token_in\":\"{a}\",\"min_out\":\"{m}\",\"deadline_ms\":{}}}",
                crate::jstr(launch),
                crate::jstr(&deadline_ms(c))
            );
            let native = t.quote.is_none();
            let mut storage = vec![];
            if let Some(q) = &t.quote {
                storage.push(q.clone());
            }
            sell_plan(
                t,
                c,
                SellShape {
                    calls: vec![fcall(f, "sell", args, 1, g)],
                    settle: Settle::Out { native, reported: false, wnear: false },
                    token_in: synthetic(launch, f)?,
                    order_dex: f.clone(),
                    storage,
                },
            )
        }
        (FactoryPad::MemeCooking, true) => {
            // presale deposit (wNEAR); no price, refundable with CurveClaim withdraw; never an order
            near_only(t)?;
            let meme = super::market_u64(&t.market)?;
            let msg = format!("{{\"Deposit\":{{\"meme_id\":{meme}}}}}");
            let call = ft_call(c.wrap, f, a, &msg, g);
            let out = synthetic(&meme.to_string(), f)?;
            // v1.7 (WP1, X-18, Q17): a presale deposit is withdrawable or refunded if the auction
            // fails, so it carries no fee (its spend still counts); the fee is paid when the tokens
            // are traded
            let mut p = buy_plan(
                t,
                c,
                BuyShape {
                    calls: vec![call],
                    settle: Settle::Wrap,
                    extra: 0,
                    out,
                    order_dex: f.clone(),
                    storage: vec![],
                    orderable: false,
                },
            );
            p.fee = 0;
            p.fee_base = 0;
            p
        }
        (FactoryPad::MemeCooking, false) => return Err(E_BAD_OP),
    })
}
