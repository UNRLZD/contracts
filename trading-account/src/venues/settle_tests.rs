//! F1 (gas refunds are not pad refunds) + `Settle::NearInFull`: the pure fee math and the native
//! `on_curve_settled` path with a mocked promise result and balance.
use super::settle::{self, curve_fee};
use super::*;
use crate::policy::{bps, utc_day_start};
use crate::{Caps, FeeConfig, Order, SettleArgs, TradingAccount};
use near_sdk::mock::MockAction;
use near_sdk::test_utils::{get_created_receipts, get_logs, VMContextBuilder};
use near_sdk::{testing_env, Gas, NearToken, PromiseResult};

const NEAR: u128 = 1_000_000_000_000_000_000_000_000;
const T0: u64 = 1_800_000_000_000_000_000;
const STORAGE_BYTES: u64 = 1_000;
const LOCKED: u128 = STORAGE_BYTES as u128 * 10_000_000_000_000_000_000;
const F: u128 = NEAR / 100; // reserved fee on a 1 N buy at 100 bps

fn a(s: &str) -> AccountId {
    s.parse().unwrap()
}

fn builder(balance: u128, prepaid_tgas: u64) -> VMContextBuilder {
    let mut b = VMContextBuilder::new();
    b.current_account_id(a("user.tt.near"))
        .predecessor_account_id(a("user.tt.near"))
        .signer_account_id(a("user.tt.near"))
        .account_balance(NearToken::from_yoctonear(balance))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(prepaid_tgas));
    b
}

fn account() -> TradingAccount {
    testing_env!(builder(10 * NEAR, 300).build());
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    testing_env!(builder(10 * NEAR, 300).build());
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![Dex { id: a("nearrr-fun.near"), kind: DexKind::FactoryCurve(FactoryPad::Nearrr) }],
        a("wrap.near"),
        None,
        None,
        None,
    )
}

fn settle_args(order_id: Option<u64>) -> SettleArgs {
    SettleArgs {
        client_order_id: "c1".into(),
        amount: U128(NEAR),
        counted: U128(NEAR),
        fee: U128(F),
        day_start: U64(utc_day_start(T0)),
        order_id: order_id.map(U64),
        relayer_week: None,
        relayer_counted: None,
        proof: Some("curve_near".into()),
        relayer_gas: None,
        fee_bps: None,
        native_trade: None,
        no_reduce: None,
        wrapped: None,
        wrap_separate: None,
        fee_hop: None,
        fire_gas: None,
        mark: None,
        builder: None,
        unwrap_out: None,
        route: None,
        auto_unwrap: None,
    }
}

/// Runs `on_curve_settled` with the balance showing `arrived` more than at the end of `run`.
fn settle_with(
    c: &mut TradingAccount,
    mode: &str,
    arrived: u128,
    allowance: Option<u128>,
    order: Option<u64>,
) {
    let before = 5 * NEAR;
    testing_env!(
        builder(LOCKED + before + arrived, 10).build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(b"\"7\"".to_vec())],
    );
    c.on_curve_settled(settle_args(order), U128(before), mode.into(), U128(NEAR / 2), allowance.map(U128));
}

fn fee_paid() -> u128 {
    get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a("fees.near"))
        .flat_map(|r| r.actions.iter())
        .map(|x| match x {
            MockAction::Transfer { deposit, .. } => deposit.as_yoctonear(),
            _ => 0,
        })
        .sum()
}

/// v1.7 (WP1, X-19): 300 TGas at the purchase price (1e9) = 0.3 N, a plain key's (1.6.0: 2e8, 0.06 N).
const ALLOW: u128 = 300 * 1_000_000_000_000 * settle::GAS_PURCHASE_PRICE;

#[test]
fn callback_carries_the_gas_allowance() {
    testing_env!(builder(10 * NEAR, 300).build());
    assert_eq!(settle::gas_allowance(), ALLOW);
    let (m, args, _) = settle::callback(Settle::NearInFull, "{}", 1, 2);
    assert_eq!(m, "on_curve_settled");
    let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_str(&args).unwrap();
    assert_eq!(v["gas_allowance"], ALLOW.to_string());
    assert_eq!(v["mode"], "near_in_full");
    assert_eq!(Settle::NearInFull.proof(), "curve_near");
    assert!(Settle::NearInFull.measured());
}

/// V16-02: NearInFull never reads a delta: any inflow is a fill with the full fee.
#[test]
fn near_in_full_math_ignores_any_inflow() {
    for delta in [0, NEAR / 2, NEAR - NEAR / 100, NEAR, 3 * NEAR] {
        assert_eq!(curve_fee("near_in_full", NEAR, F, 100, delta, 0), (NEAR, F), "{delta}");
    }
}

/// Gas refunds only (delta = the allowance): NearIn charges the full fee, a native sell charges 0.
#[test]
fn gas_refund_only_is_not_a_refund_or_payout() {
    let mut c = account();
    settle_with(&mut c, "near_in", ALLOW, Some(ALLOW), None);
    assert_eq!(fee_paid(), F, "near_in: no pad refund -> full fee");
    let mut c = account();
    settle_with(&mut c, "near_out", ALLOW, Some(ALLOW), None);
    assert_eq!(fee_paid(), 0, "near_out: nothing arrived beyond gas refunds -> no fee");
    // pre-F1 in-flight callback (no allowance): the old measurement
    let mut c = account();
    settle_with(&mut c, "near_in", ALLOW, None, None);
    assert_eq!(fee_paid(), crate::policy::mul_div(F, NEAR - ALLOW, NEAR));
}

#[test]
fn near_in_real_refund_and_payout_exact() {
    // a real 0.25 N refund on top of the gas refunds
    let mut c = account();
    settle_with(&mut c, "near_in", ALLOW + NEAR / 4, Some(ALLOW), None);
    assert_eq!(fee_paid(), F * 3 / 4);
    // a 0.3 N native payout (cap = 0.5 N min_out bound)
    let mut c = account();
    settle_with(&mut c, "near_out", ALLOW + 3 * NEAR / 10, Some(ALLOW), None);
    assert_eq!(fee_paid(), bps(3 * NEAR / 10, 100));
}

/// V16-02: a NearInFull buy (dragonpad, Nira, Vista DEX) whose settle sees a big inflow (an unwrap in
/// the same execute, a concurrent sell payout) is still a fill: full fee, spend kept, the order
/// consumed. Only a failed receipt reopens it.
#[test]
fn near_in_full_inflow_never_returns_spend() {
    let order = |pending| Order {
        token_in: a("wrap.near"),
        token_out: a("ember.dragonpad.near"),
        amount_in: U128(NEAR),
        min_out: U128(5),
        trigger_meta: String::new(),
        expires_at_ns: U64(T0 + 1_000_000_000_000),
        dexes: vec![a("dragonpad.near")],
        pending,
    };
    let mut c = account();
    crate::save_order(7, &order(true));
    c.day.spent_yocto = NEAR + F;
    settle_with(&mut c, "near_in_full", ALLOW + NEAR + NEAR / 10, Some(ALLOW), Some(7));
    assert_eq!(fee_paid(), F);
    assert!(c.get_order(U64(7)).is_none(), "consumed, not reopened");
    assert!(!get_logs().iter().any(|l| l.contains("order_reopened")));
    assert_eq!(c.day.spent_yocto, NEAR + F, "spend kept");
}

/// Mocked callback context: `results` in, liquid balance `liquid`.
fn cb(liquid: u128, results: Vec<PromiseResult>) {
    testing_env!(
        // the mock charges more for its own work than the real callbacks (sandbox-measured)
        builder(LOCKED + liquid, 300).build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results,
    );
}

fn calls_to(receiver: &str) -> Vec<(u128, String)> {
    get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a(receiver))
        .flat_map(|r| r.actions.iter())
        .filter_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, attached_deposit, .. } => Some((
                attached_deposit.as_yoctonear(),
                format!("{}:{}", String::from_utf8_lossy(method_name), String::from_utf8_lossy(args)),
            )),
            _ => None,
        })
        .collect()
}

const TOK: &str = "arcova-m6ez.nearrr-fun.near";

#[test]
fn nearrr_tax_callback_reads_the_token_balance_first() {
    let mut c = account();
    cb(5 * NEAR, vec![PromiseResult::Successful(br#"{"mode":"Tax","buy_tax_bps":100}"#.to_vec())]);
    c.on_nearrr_tax(settle_args(None), U128(9_800), 0, "arcova-m6ez".into(), None);
    // nothing to the pad yet, no NEAR attached: the before-balance view on the token
    assert!(calls_to("nearrr-fun.near").is_empty());
    let v = calls_to(TOK);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].0, 0);
    assert!(v[0].1.starts_with("ft_balance_of:") && v[0].1.contains("user.tt.near"), "{}", v[0].1);
    // 1% tax + 1% platform: ceil(9_800 / 0.98) = 10_000 carried to the next step
    let next = calls_to("user.tt.near");
    assert!(
        next.iter().any(|(_, x)| x.starts_with("on_nearrr_before:") && x.contains(r#""pad_min":"10000""#)),
        "{next:?}"
    );
    // an unreadable tax view (unparsable): refused, nothing scheduled
    let mut c = account();
    cb(5 * NEAR, vec![PromiseResult::Successful(b"not json".to_vec())]);
    crate::chain::lock(TOK, &crate::venues::factory::lock_holder("c1"));
    c.on_nearrr_tax(settle_args(None), U128(9_800), 0, "arcova-m6ez".into(), None);
    assert!(calls_to(TOK).is_empty() && calls_to("nearrr-fun.near").is_empty());
    assert!(crate::chain::lock_of(TOK).is_none(), "R2-05: a refused buy releases its lock");
    assert!(get_logs().iter().any(|l| l.contains("\"settled\"") && l.contains("\"used\":\"0\"")));
}

/// R2-06 owner rule on the Nearrr CURVE path (= the order-fire gate, venues/tax.rs): a failed
/// `tax_state` receipt reads 0 (pad_min = min_out); a result up to 16 KiB is read (was 2 KiB); over
/// 16 KiB, unparsable / an unknown mode, or a total buy tax over 11% refuses (lock released).
#[test]
fn r2_06_nearrr_curve_tax_view_rules() {
    // (view result, Some(pad_min) = the buy goes on, None = refused)
    let pad = |r: PromiseResult| -> Option<String> {
        let mut c = account();
        cb(5 * NEAR, vec![r]);
        crate::chain::lock(TOK, &crate::venues::factory::lock_holder("c1"));
        c.on_nearrr_tax(settle_args(None), U128(9_800), 0, "arcova-m6ez".into(), None);
        let next = calls_to("user.tt.near");
        let go = next.iter().find(|(_, x)| x.starts_with("on_nearrr_before:")).map(|(_, x)| {
            let i = x.find("\"pad_min\":\"").unwrap() + 11;
            x[i..i + x[i..].find('"').unwrap()].to_string()
        });
        if go.is_none() {
            assert!(calls_to(TOK).is_empty() && calls_to("nearrr-fun.near").is_empty());
            assert!(crate::chain::lock_of(TOK).is_none(), "R2-05: a refused buy releases its lock");
            assert!(get_logs().iter().any(|l| l.contains("nearrr_tax_refused")));
        } else {
            assert_eq!(crate::chain::lock_of(TOK).map(|x| x.0), Some("nearrr:c1".to_string()), "lock kept");
        }
        go
    };
    let ok = |v: &[u8]| PromiseResult::Successful(v.to_vec());
    // a failed receipt (no tax_state, a panic, out of gas): 0 -> pad_min = min_out
    assert_eq!(pad(PromiseResult::Failed).as_deref(), Some("9800"));
    // a valid view between the old 2 KiB and 16 KiB is read: 1% + 1% platform -> 10_000
    let mut mid = br#"{"mode":"Tax","buy_tax_bps":100,"sell_tax_bps":100}"#.to_vec();
    mid.resize(4_096, b' ');
    assert_eq!(pad(ok(&mid)).as_deref(), Some("10000"));
    mid.resize(crate::venues::tax::MAX_VIEW_LEN, b' ');
    assert_eq!(pad(ok(&mid)).as_deref(), Some("10000"));
    // over 16 KiB: refused
    mid.push(b' ');
    assert_eq!(pad(ok(&mid)), None);
    // unparsable / an unknown mode: refused
    assert_eq!(pad(ok(b"not json")), None);
    assert_eq!(pad(ok(br#"{"mode":"Weird","buy_tax_bps":0}"#)), None);
    // over 11% in total (1001 + 100 platform): refused; 1000 + 100 = 11% exactly: read
    assert_eq!(pad(ok(br#"{"mode":"Tax","buy_tax_bps":1001}"#)), None);
    assert_eq!(pad(ok(br#"{"mode":"Tax","buy_tax_bps":1000}"#)).as_deref(), Some("11012"));
}

fn before_step(liquid: u128, before: Option<&str>) -> TradingAccount {
    before_step_lock(liquid, before, false)
}

/// `locked`: run's R2-05 hook took the output token's lock ("nearrr:c1"; its storage lowers liquid).
fn before_step_lock(liquid: u128, before: Option<&str>, locked: bool) -> TradingAccount {
    let mut c = account();
    let r = before.map_or(PromiseResult::Failed, |b| PromiseResult::Successful(b.as_bytes().to_vec()));
    cb(liquid, vec![r]);
    if locked {
        crate::chain::lock(TOK, &crate::venues::factory::lock_holder("c1"));
    }
    c.on_nearrr_before(settle_args(None), a(TOK), U128(10_000), 0, None, None);
    c
}

#[test]
fn nearrr_before_sends_the_buy_then_reads_again() {
    let _ = before_step(5 * NEAR, Some("\"123\""));
    let b = calls_to("nearrr-fun.near");
    assert_eq!(b.len(), 1);
    assert_eq!(b[0].0, NEAR);
    assert!(b[0].1.starts_with("buy:") && b[0].1.contains(r#""min_out":"10000""#), "{}", b[0].1);
    assert!(calls_to(TOK).iter().any(|(d, x)| *d == 0 && x.starts_with("ft_balance_of:")));
    assert!(calls_to("user.tt.near")
        .iter()
        .any(|(_, x)| x.starts_with("on_nearrr_settled:") && x.contains(r#""before":"123""#)));
}

#[test]
fn nearrr_before_refuses_when_unfunded_or_unreadable() {
    // a concurrent execute / withdraw left less than amount + RESERVE, or the balance view failed:
    // nothing is sent, the swap settles as failed (spend back, no fee)
    for (liquid, before) in
        [(NEAR / 2, Some("\"0\"")), (NEAR + crate::policy::RESERVE - 1, Some("\"0\"")), (5 * NEAR, None)]
    {
        let _ = before_step_lock(liquid, before, true);
        assert!(calls_to("nearrr-fun.near").is_empty(), "{liquid}");
        let logs = get_logs();
        assert!(logs.iter().any(|l| l.contains("nearrr_tax_refused")), "{logs:?}");
        assert!(logs.iter().any(|l| l.contains("\"settled\"") && l.contains("\"used\":\"0\"")), "{logs:?}");
        assert!(crate::chain::lock_of(TOK).is_none(), "R2-05: released ({liquid})");
    }
    let _ = before_step(NEAR + crate::policy::RESERVE, Some("\"0\""));
    assert_eq!(calls_to("nearrr-fun.near").len(), 1, "exactly amount + RESERVE: funded");
    // a funded buy is in flight: its lock stays until on_nearrr_settled
    let _ = before_step_lock(5 * NEAR, Some("\"0\""), true);
    assert_eq!(calls_to("nearrr-fun.near").len(), 1);
    assert_eq!(crate::chain::lock_of(TOK).map(|x| x.0), Some("nearrr:c1".to_string()));
}

/// Step 4 with `after` tokens read (None = the view failed); returns (fee paid, spent, order kept).
fn settled(before: u128, after: Option<u128>, order: bool) -> (u128, u128, bool) {
    settled_lock(before, after, order, true)
}

/// `locked`: run's R2-05 hook took the output token's lock for this buy ("nearrr:c1").
fn settled_lock(before: u128, after: Option<u128>, order: bool, locked: bool) -> (u128, u128, bool) {
    let mut c = account();
    if order {
        crate::save_order(
            9,
            &Order {
                token_in: a("wrap.near"),
                token_out: a(TOK),
                amount_in: U128(NEAR),
                min_out: U128(5),
                trigger_meta: String::new(),
                expires_at_ns: U64(T0 + 1_000_000_000_000),
                dexes: vec![a("nearrr-fun.near")],
                pending: true,
            },
        );
    }
    c.day.spent_yocto = NEAR + F;
    let r =
        after.map_or(PromiseResult::Failed, |x| PromiseResult::Successful(format!("\"{x}\"").into_bytes()));
    // a big NEAR inflow in the same window changes nothing (never read)
    cb(5 * NEAR + 3 * NEAR, vec![r]);
    if locked {
        crate::chain::lock(TOK, &crate::venues::factory::lock_holder("c1"));
    }
    c.on_nearrr_settled(settle_args(order.then_some(9)), U128(before), a(TOK), None);
    (fee_paid(), c.day.spent_yocto, c.get_order(U64(9)).is_some())
}

#[test]
fn nearrr_settle_follows_the_output_token_never_a_near_delta() {
    // tokens arrived: a fill, full fee, spend kept, order consumed
    assert_eq!(settled(100, Some(600), true), (F, NEAR + F, false));
    assert!(crate::chain::lock_of(TOK).is_none(), "released on a fill");
    // no tokens (the pad's slippage refund; the output token is locked, so nothing else moved it:
    // R2-05): nothing used, no fee, spend back, the order reopens
    assert_eq!(settled(100, Some(100), true), (0, 0, true));
    assert!(get_logs().iter().any(|l| l.contains("nearrr_refunded")));
    assert!(get_logs().iter().any(|l| l.contains("order_reopened")));
    assert!(crate::chain::lock_of(TOK).is_none(), "released");
    // no lock held (expired, or taken by someone else): no proof -> used, no fee, order consumed
    assert_eq!(settled_lock(100, Some(100), true, false), (0, NEAR, false));
    // the after-balance unreadable: no proof either way (v1.7 WP1, MS-T5): consumed, no fee, spend
    // kept (1.6.0 charged the fee)
    assert_eq!(settled(100, None, false), (0, NEAR, false));
    assert!(get_logs().iter().any(|l| l.contains("nearrr_unproven")));
    assert!(crate::chain::lock_of(TOK).is_none(), "released on an unreadable after-balance");
}

/// R2-05 (owner doors): while a Nearrr buy holds its output token's lock, no owner outflow can
/// move that token (both doors: the `owner_*` method and the same op in `owner_signed`), or the
/// owner could empty it mid-settle and make a fill read as the pad's refund (fee 0). Other
/// tokens and NEAR still move; the token moves again once the settle unlocks it or the lock
/// expires (LOCK_TTL_BLOCKS).
mod owner_outflows {
    use super::{a, FactoryPad, NEAR, T0, TOK};
    use crate::chain::{self, LOCK_TTL_BLOCKS};
    use crate::upgrade::RescueAsset;
    use crate::venues::factory::lock_holder;
    use crate::{Caps, Dex, DexKind, FeeConfig, TradingAccount};
    use near_sdk::json_types::U128;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::{testing_env, AccountId, Gas, NearToken, PromiseResult};
    use owner_auth::testkit::{BodySpec, Signer};
    use owner_auth::{self as oa, Home, OwnerAuthInit, Standard};

    const TA: &str = "0123456789abcdef.trade.unrlzd.near";
    const OTHER: &str = "other.near";
    const H0: u64 = 1_000;

    fn ctx(pred: &str, deposit: u128, height: u64) -> VMContextBuilder {
        let mut b = VMContextBuilder::new();
        b.current_account_id(a(TA))
            .predecessor_account_id(a(pred))
            .signer_account_id(a(pred))
            .attached_deposit(NearToken::from_yoctonear(deposit))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + height)
            .block_height(height)
            .storage_usage(100_000)
            .prepaid_gas(Gas::from_tgas(300));
        b
    }

    fn at(pred: &str, deposit: u128, height: u64) {
        testing_env!(ctx(pred, deposit, height).build());
    }

    /// A fresh TA owned by `owner` (`kind`: a signer-kind owner, home = its intents balance).
    fn ta(owner: &str, kind: Option<OwnerAuthInit>) -> TradingAccount {
        at("tt.near", 0, H0);
        near_sdk::mock::with_mocked_blockchain(|b| {
            b.take_storage();
        });
        at("tt.near", 0, H0);
        TradingAccount::init(
            a(owner),
            FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
            Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
            vec![Dex { id: a("nearrr-fun.near"), kind: DexKind::FactoryCurve(FactoryPad::Nearrr) }],
            a("wrap.near"),
            None,
            kind,
            None,
        )
    }

    fn k1() -> Signer {
        Signer::secp256k1("o-k1")
    }

    fn signer_ta() -> TradingAccount {
        let s = k1();
        ta(&s.owner_id(), Some(OwnerAuthInit { kind: s.kind(), home: Home::Near }))
    }

    /// run's R2-05 hook: the in-flight buy "c1" holds TOK from block H0.
    fn lock_tok() {
        at(TA, 0, H0);
        chain::lock(TOK, &lock_holder("c1"));
    }

    /// "ok", or the panic code.
    fn outcome<F: FnOnce()>(f: F) -> String {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
            Ok(()) => "ok".into(),
            Err(e) => {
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
        }
    }

    /// The op through the predecessor door (owner, 1 yocto).
    fn pred(c: &mut TradingAccount, owner: &str, op: &Door, token: &str, height: u64, i: u8) -> String {
        at(owner, 1, height);
        let t: AccountId = a(token);
        outcome(|| match op {
            Door::Withdraw => c.owner_withdraw(Some(t), U128(7), a("bob.near")),
            Door::WithdrawAll => c.owner_withdraw_all(a("bob.near"), vec![t]),
            Door::WithdrawHome => c.owner_withdraw_home(Some(t), U128(9)),
            Door::ViaIntents => c.owner_withdraw_via_intents(t, U128(3), addr(i)),
            Door::Rescue => c.owner_rescue(RescueAsset::Ft { contract: t, amount: U128(5) }),
        })
    }

    /// The same op signed by the owner, sent by a relayer through `owner_signed`.
    fn signed(c: &mut TradingAccount, op: &Door, token: &str, height: u64, i: u8) -> String {
        let s = k1();
        let j = match op {
            Door::Withdraw => {
                format!(r#"{{"op":"withdraw","token":"{token}","amount":"7","to":"bob.near"}}"#)
            }
            Door::WithdrawAll => format!(r#"{{"op":"withdraw_all","to":"bob.near","tokens":["{token}"]}}"#),
            Door::WithdrawHome => format!(r#"{{"op":"withdraw_home","token":"{token}","amount":"9"}}"#),
            Door::ViaIntents => format!(
                r#"{{"op":"withdraw_via_intents","token":"{token}","amount":"3","deposit_address":"{}"}}"#,
                addr(i)
            ),
            Door::Rescue => {
                format!(r#"{{"op":"rescue","asset":{{"Ft":{{"contract":"{token}","amount":"5"}}}}}}"#)
            }
        };
        at("relayer.near", 0, height);
        let salt = crate::owner::owner_auth(&a(&s.owner_id())).salt;
        let dl = (T0 + height + 60_000_000_000) / 1_000_000 * 1_000_000;
        let mp = s.sign_ops(
            Standard::Erc191,
            &BodySpec {
                signer_id: s.owner_id(),
                verifying_contract: TA.into(),
                deadline_ns: dl,
                nonce: oa::versioned_nonce(salt, dl, [i; 15]),
                items_json: format!("[{j}]"),
            },
        );
        outcome(|| c.owner_signed(mp))
    }

    fn addr(i: u8) -> String {
        format!("{i:02x}").repeat(32)
    }

    #[derive(Debug)]
    enum Door {
        Withdraw,
        WithdrawAll,
        WithdrawHome,
        ViaIntents,
        Rescue,
    }

    const DOORS: [Door; 5] =
        [Door::Withdraw, Door::WithdrawAll, Door::WithdrawHome, Door::ViaIntents, Door::Rescue];

    /// Every owner outflow, both doors: the locked token is refused; another token goes through
    /// while it is locked; the locked token goes through after the settle's unlock and after
    /// the lock expires.
    #[test]
    fn r2_05_owner_outflows_refuse_a_locked_token() {
        let owner = k1().owner_id();
        for (n, door) in DOORS.iter().enumerate() {
            let i = n as u8 * 8;
            for via_signed in [false, true] {
                let run = |c: &mut TradingAccount, token: &str, height: u64, k: u8| {
                    if via_signed {
                        signed(c, door, token, height, i + k)
                    } else {
                        pred(c, &owner, door, token, height, i + k)
                    }
                };
                let tag = format!("{door:?} signed={via_signed}");
                let is_wa = matches!(door, Door::WithdrawAll);
                // in flight: single-item doors panic E_Q_BUSY; withdraw_all skips the locked token per WD1
                let mut c = signer_ta();
                lock_tok();
                if is_wa {
                    assert_eq!(run(&mut c, TOK, H0 + 1, 1), "ok", "{tag}");
                    assert!(
                        near_sdk::test_utils::get_logs()
                            .iter()
                            .any(|l| l.contains("\"event\":\"owner_withdraw_skipped\"")
                                && l.contains("\"reason\":\"locked\"")),
                        "{tag}: expected locked skip"
                    );
                    assert!(
                        !near_sdk::test_utils::get_created_receipts().iter().any(|r| r.receiver_id == a(TOK)),
                        "{tag}: locked token must not query views"
                    );
                } else {
                    assert_eq!(run(&mut c, TOK, H0 + 1, 1), "E_Q_BUSY", "{tag}");
                }
                assert_eq!(run(&mut c, OTHER, H0 + 1, 2), "ok", "{tag}: other token");
                // the settle released it
                at(TA, 0, H0 + 2);
                chain::unlock(TOK, &lock_holder("c1"));
                assert_eq!(run(&mut c, TOK, H0 + 2, 3), "ok", "{tag}: after the settle");
                // a lock never released expires after LOCK_TTL_BLOCKS
                let mut c = signer_ta();
                lock_tok();
                if is_wa {
                    assert_eq!(run(&mut c, TOK, H0 + LOCK_TTL_BLOCKS - 1, 4), "ok", "{tag}: last block");
                    assert!(
                        near_sdk::test_utils::get_logs()
                            .iter()
                            .any(|l| l.contains("\"event\":\"owner_withdraw_skipped\"")
                                && l.contains("\"reason\":\"locked\"")),
                        "{tag}: last block should skip"
                    );
                } else {
                    assert_eq!(
                        run(&mut c, TOK, H0 + LOCK_TTL_BLOCKS - 1, 4),
                        "E_Q_BUSY",
                        "{tag}: last block"
                    );
                }
                assert_eq!(run(&mut c, TOK, H0 + LOCK_TTL_BLOCKS, 5), "ok", "{tag}: expired");
            }
        }
    }

    /// A NEAR-wallet owner (home = its NEAR account: withdraw_home goes through `send`), and
    /// native NEAR while a token is locked. Under C70-52 (`WD1`), `withdraw_all` skips locked
    /// items cleanly rather than panicking `E_Q_BUSY`, while single-item doors still panic `E_Q_BUSY`.
    #[test]
    fn r2_05_named_owner_and_native_near() {
        let mut c = ta("owner.near", None);
        lock_tok();
        for door in [Door::Withdraw, Door::WithdrawHome] {
            assert_eq!(pred(&mut c, "owner.near", &door, TOK, H0 + 1, 0), "E_Q_BUSY", "{door:?}");
            assert_eq!(pred(&mut c, "owner.near", &door, OTHER, H0 + 1, 0), "ok", "{door:?}");
        }
        // C70-52 WD1: withdraw_all skips locked `TOK` and still runs for `OTHER`
        assert_eq!(pred(&mut c, "owner.near", &Door::WithdrawAll, TOK, H0 + 1, 0), "ok");
        assert!(
            near_sdk::test_utils::get_logs()
                .iter()
                .any(|l| l.contains("\"event\":\"owner_withdraw_skipped\"")
                    && l.contains("\"reason\":\"locked\"")),
            "expected locked skip event: {:?}",
            near_sdk::test_utils::get_logs()
        );
        at("owner.near", 1, H0 + 1);
        assert_eq!(outcome(|| c.owner_withdraw(None, U128(NEAR), a("bob.near"))), "ok");
        at("owner.near", 1, H0 + 1);
        assert_eq!(outcome(|| c.owner_withdraw_home(None, U128(NEAR))), "ok");
        // withdraw_all skips wNEAR in phase 2 when locked, while entry still succeeds for OTHER
        at(TA, 0, H0 + 1);
        chain::lock("wrap.near", "r1");
        assert_eq!(pred(&mut c, "owner.near", &Door::WithdrawAll, OTHER, H0 + 1, 0), "ok");
    }

    /// owner_withdraw_all phase 2 (C70-52 B4 / WD1): a lock taken after phase 1 read balances skips
    /// only that item (`owner_withdraw_skipped{reason:"locked"}`), sending nothing for it and
    /// keeping registration budget for a retry.
    #[test]
    fn r2_05_withdraw_all_rechecks_in_its_callback() {
        let mut c = ta("owner.near", None);
        let cb = |c: &mut TradingAccount| {
            let bal = |x: &str| PromiseResult::Successful(format!("\"{x}\"").into_bytes());
            testing_env!(
                ctx(TA, 0, H0 + 1).build(),
                near_sdk::test_vm_config(),
                near_sdk::RuntimeFeesConfig::test(),
                Default::default(),
                vec![bal("0"), bal("50"), PromiseResult::Successful(b"null".to_vec())],
            );
            outcome(|| c.on_withdraw_all_balances(a("bob.near"), vec![a(TOK)], None, None))
        };
        assert_eq!(cb(&mut c), "ok");
        // Clear `wa:` dispatch lock acquired by the first callback before testing a concurrent lock on `TOK`
        at(TA, 0, H0 + 1);
        if let Some((h, _)) = chain::lock_of(TOK) {
            chain::unlock(TOK, &h);
        }
        lock_tok();
        assert_eq!(cb(&mut c), "ok");
        assert!(
            near_sdk::test_utils::get_logs()
                .iter()
                .any(|l| l.contains("\"event\":\"owner_withdraw_skipped\"")
                    && l.contains("\"reason\":\"locked\"")),
            "{:?}",
            near_sdk::test_utils::get_logs()
        );
        assert!(
            !near_sdk::test_utils::get_created_receipts().iter().any(|r| r.receiver_id == a(TOK)),
            "locked token must not dispatch ft_transfer"
        );
    }
}

/// AUDIT-K1: a Kelytra sell's fee is `bps x amount_out`, where `amount_out` is what the exchange's
/// `swap_curve` RETURNED and "delivered" is the exchange's own `resolve_withdraw` result. Nothing
/// bounds it by the reserved fee (bps of the min_out bound) or by wNEAR that actually arrived (cf.
/// Shards: min(credit, arrived)). A hostile / compromised exchange reporting a huge amount_out
/// makes `finish_settle` pay up to every liquid NEAR above RESERVE to the fee recipient.
/// Safe behaviour: charged <= the reserved fee.
#[test]
fn audit_k1_kelytra_sell_fee_is_bounded() {
    testing_env!(builder(10 * NEAR, 300).build());
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    testing_env!(builder(10 * NEAR, 300).build());
    let mut c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![Dex { id: a("exchange.kelytradevs.near"), kind: DexKind::Kelytra }],
        a("wrap.near"),
        None,
        None,
        None,
    );
    // a sell of 1000 launch tokens with min_out 0.1 wNEAR: reserved fee = 1% of 0.1 N
    let reserved = bps(NEAR / 10, 100);
    let settle = SettleArgs {
        amount: U128(1_000),
        counted: U128(0),
        fee: U128(reserved),
        proof: Some("curve_out".into()),
        ..settle_args(None)
    };
    testing_env!(
        builder(LOCKED + 10 * NEAR, 10).build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(b"true".to_vec())],
    );
    let k =
        super::kelytra::KelArgs { buy: false, launch: U64(0), min_out: U128(NEAR / 10), dex: 0, ex: None };
    // the exchange reported amount_out = 900 wNEAR (and "true" for its withdraw)
    c.on_kelytra_done(settle, k, a("wrap.near"), U128(900 * NEAR), U128(1_000), false);
    assert!(fee_paid() <= reserved, "fee paid {} yocto vs reserved {} yocto", fee_paid(), reserved);
}

// ---------------- v1.6.1: a sell's fee comes out of its proceeds (owner 2026-10-14) ----------------

/// 0.5 N of free NEAR: below RESERVE + the 0.95 N fee of a 95 N sell bound (1.6.0: E_RESERVE).
const LOW161: u128 = LOCKED + (2 + 24 + 40) * 10_000_000_000_000_000_000 + NEAR / 2;
const MIN95: u128 = 95 * NEAR;

fn sched(method: &str) -> (near_sdk::serde_json::Value, u64) {
    get_created_receipts()
        .iter()
        .flat_map(|r| r.actions.iter())
        .find_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, prepaid_gas, .. }
                if method_name == method.as_bytes() =>
            {
                Some((near_sdk::serde_json::from_slice(args).unwrap(), prepaid_gas.as_gas() / TGAS))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {method} in {:?}", get_created_receipts()))
}

fn sched_borsh<T: near_sdk::borsh::BorshDeserialize>(method: &str) -> (T, u64) {
    get_created_receipts()
        .iter()
        .flat_map(|r| r.actions.iter())
        .find_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, prepaid_gas, .. }
                if method_name == method.as_bytes() =>
            {
                Some((near_sdk::borsh::from_slice(args).unwrap(), prepaid_gas.as_gas() / TGAS))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {method} in {:?}", get_created_receipts()))
}

fn hops() -> bool {
    get_created_receipts().iter().any(|r| {
        r.receiver_id == a("wrap.near")
            && r.actions.iter().any(
                |x| matches!(x, MockAction::FunctionCallWeight { method_name, .. } if method_name == b"ft_balance_of"),
            )
    })
}

fn cb161(balance: u128, prepaid: u64, result: PromiseResult) {
    testing_env!(
        builder(balance, prepaid).build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
}

fn sell161_account() -> TradingAccount {
    testing_env!(builder(10 * NEAR, 300).build());
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    testing_env!(builder(10 * NEAR, 300).build());
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![
            Dex { id: a("revshare-launch.near"), kind: DexKind::TokenCurve(TokenPad::RevShare) },
            Dex { id: a("umbrafun.near"), kind: DexKind::TokenCurve(TokenPad::Umbra) },
            Dex { id: a("exchange.kelytradevs.near"), kind: DexKind::Kelytra },
        ],
        a("wrap.near"),
        None,
        None,
        None,
    )
}

fn curve_sell(c: &mut TradingAccount, venue: &str, market: Option<&str>, gas: u64) {
    curve_sell_at(c, venue, market, gas, LOW161, "s1");
}

/// `curve_sell` from an account of `balance`, as `id`.
fn curve_sell_at(
    c: &mut TradingAccount,
    venue: &str,
    market: Option<&str>,
    gas: u64,
    balance: u128,
    id: &str,
) {
    // the 1.7.0 ceiling (C70-85): W33's Kelytra sell with the fee hop runs 181 + 5 + 27 + 62 = 275, need 303, past 300
    testing_env!(builder(balance, crate::tests::MOCK_PREPAID_TGAS).build());
    let t = CurveTrade {
        venue: a(venue),
        market: market.map(String::from),
        quote: None,
        amount: U128(1_000),
        min_out: U128(MIN95),
        max_out: None,
        gas: U64(gas * TGAS),
        setup: false,
    };
    c.execute(vec![crate::Op::CurveSell(t)], id.into(), U64(T0 + 60_000_000_000), U128(NEAR));
}

/// v1.6.1: a wNEAR curve payout (RevShare) from a low-native account is accepted; run flags the
/// fee hop and adds its gas to on_curve_settled, which hops when it can't pay from NEAR. A native
/// payout (Umbra) is accepted too, never hops, and pays the fee from the NEAR that arrived.
#[test]
fn v161_curve_sells_wnear_hops_native_pays_from_arrival() {
    assert!(Settle::Out { native: false, reported: false, wnear: true }.fee_hop_ok());
    assert!(!Settle::Out { native: true, reported: false, wnear: false }.fee_hop_ok());
    assert!(!Settle::Out { native: true, reported: true, wnear: false }.fee_hop_ok());
    // RevShare: wNEAR by ft_transfer
    let mut c = sell161_account();
    curve_sell(&mut c, "l0.revshare-launch.near", None, 100);
    let (v, g) = sched("on_curve_settled");
    // a wNEAR payout: the hop may unwrap the fee from it
    assert_eq!((v["mode"].as_str(), v["settle"]["fee_hop"].as_str()), (Some("wnear_out"), Some("Wnear")));
    // v1.7 (C70-35): + the proceeds' unwrap and its measure
    assert_eq!(
        g,
        crate::GAS_CALLBACK
            + crate::GAS_FEE_HOP
            + crate::unwrap::SELL_UNWRAP_TGAS
            + crate::unwrap::MEASURE_CB_TGAS
    );
    let s: SettleArgs = near_sdk::serde_json::from_value(v["settle"].clone()).unwrap();
    let lb = U128(v["liquid_before"].as_str().unwrap().parse().unwrap());
    cbn(LOW161, g, vec![PromiseResult::Successful(b"true".to_vec()), ok_u128(7)]);
    c.on_curve_settled(s, lb, "wnear_out".into(), U128(MIN95), None);
    let ((s, used, charged, bc, before), g) =
        sched_borsh::<(SettleArgs, U128, U128, U128, U128)>("on_wnear_credited");
    cbn(LOW161, g, vec![ok_u128(7 + 96 * NEAR)]);
    c.on_wnear_credited(s, used, charged, bc, before);
    assert_eq!(fee_paid(), 0);
    assert!(scheduled("on_sell_fee"), "{:?}", get_created_receipts());
    // Umbra: native NEAR, measured as arrived in on_curve_settled
    let mut c = sell161_account();
    curve_sell(&mut c, "apple.umbrafun.near", None, 100);
    let (v, g) = sched("on_curve_settled");
    assert_eq!(v["mode"], "near_out");
    assert!(v["settle"].get("fee_hop").is_none());
    assert_eq!(g, crate::GAS_CALLBACK);
    let s: SettleArgs = near_sdk::serde_json::from_value(v["settle"].clone()).unwrap();
    let lb: u128 = v["liquid_before"].as_str().unwrap().parse().unwrap();
    cb161(LOCKED + lb + 96 * NEAR, g, PromiseResult::Successful(vec![]));
    c.on_curve_settled(s, U128(lb), "near_out".into(), U128(MIN95), Some(U128(0)));
    assert_eq!(fee_paid(), bps(MIN95, 100), "bps x min(arrived, cap)");
    assert!(!hops());
}

/// v1.6.1: Kelytra's sell round trip passes the fee hop's gas down every step to on_kelytra_done,
/// which hops when it can't pay from NEAR (the payout is wNEAR).
#[test]
fn v161_kelytra_sell_passes_the_hop_gas_down() {
    let mut c = sell161_account();
    curve_sell(&mut c, "exchange.kelytradevs.near", Some("0"), crate::tests::KEL_SELL_TGAS);
    let hop = crate::GAS_FEE_HOP;
    // v1.7 (C70-35): every step carries the proceeds' unwrap too
    let hop = hop + crate::unwrap::SELL_UNWRAP_TGAS;
    let (v, g) = sched("on_kelytra_deposited");
    assert_eq!(g, super::kelytra::GAS_CB_DEPOSITED + hop);
    assert_eq!(v["settle"]["fee_hop"], "Wnear", "Kelytra withdraws wNEAR");
    let s: SettleArgs = near_sdk::serde_json::from_value(v["settle"].clone()).unwrap();
    let k: super::kelytra::KelArgs = near_sdk::serde_json::from_value(v["k"].clone()).unwrap();
    // (the mocked runtime charges 2 x mainnet's function-call fees: the steps that schedule run
    // with 300 TGas; their static gas is pinned above)
    cb161(LOW161, 300, PromiseResult::Successful(b"\"1000\"".to_vec()));
    c.on_kelytra_deposited(s, k);
    let (v, g) = sched("on_kelytra_swapped");
    assert_eq!(g, super::kelytra::GAS_CB_SWAPPED + hop);
    let s: SettleArgs = near_sdk::serde_json::from_value(v["settle"].clone()).unwrap();
    let k: super::kelytra::KelArgs = near_sdk::serde_json::from_value(v["k"].clone()).unwrap();
    let out = format!(r#"{{"amount_in":"1000","amount_out":"{}"}}"#, 96 * NEAR);
    cb161(LOW161, 300, PromiseResult::Successful(out.into_bytes()));
    c.on_kelytra_swapped(s, k, U128(1_000));
    let (v, g) = sched("on_kelytra_done");
    assert_eq!(g, super::kelytra::GAS_CB_DONE + hop);
    let s: SettleArgs = near_sdk::serde_json::from_value(v["settle"].clone()).unwrap();
    let k: super::kelytra::KelArgs = near_sdk::serde_json::from_value(v["k"].clone()).unwrap();
    cb161(LOW161, g, PromiseResult::Successful(b"true".to_vec()));
    c.on_kelytra_done(s, k, a("wrap.near"), U128(96 * NEAR), U128(1_000), false);
    assert_eq!(fee_paid(), 0);
    assert!(hops(), "{:?}", get_created_receipts());
}

// ---------------- v1.7 (C70-35, W39): a wNEAR-paid sell ends as native NEAR (wnear-unwrap-u1-u3.md §2e) ----------------

/// 10 N: the fee of a 95 N sell bound is paid from NEAR (no hop).
const RICH161: u128 = 10 * NEAR;
const RS: &str = "l0.revshare-launch.near";
const KEL: &str = "exchange.kelytradevs.near";

fn cbn(balance: u128, prepaid: u64, results: Vec<PromiseResult>) {
    testing_env!(
        builder(balance, prepaid).build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results,
    );
}

fn ok_u128(x: u128) -> PromiseResult {
    PromiseResult::Successful(format!("\"{x}\"").into_bytes())
}

fn u(v: &near_sdk::serde_json::Value) -> U128 {
    U128(v.as_str().unwrap().parse().unwrap())
}

fn scheduled(method: &str) -> bool {
    get_created_receipts().iter().flat_map(|r| r.actions.iter()).any(
        |x| matches!(x, MockAction::FunctionCallWeight { method_name, .. } if method_name == method.as_bytes()),
    )
}

/// The `near_withdraw` amounts scheduled on wrap.near.
fn withdrawn() -> Vec<u128> {
    calls_to("wrap.near")
        .into_iter()
        .filter_map(|(_, m)| m.strip_prefix("near_withdraw:").map(String::from))
        .map(|a| {
            near_sdk::serde_json::from_str::<near_sdk::serde_json::Value>(&a).unwrap()["amount"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect()
}

fn measuring() -> bool {
    crate::chain::lock_of(crate::unwrap::K_MEASURE).is_some()
}

/// The RevShare sell's measured settle from the scheduled `on_curve_settled` (results: the sell's, the joined view's).
fn rs_settled(c: &mut TradingAccount, balance: u128, results: Vec<PromiseResult>) {
    let (v, g) = sched("on_curve_settled");
    let s: SettleArgs = near_sdk::serde_json::from_value(v["settle"].clone()).unwrap();
    cbn(balance, g.max(300), results);
    c.on_curve_settled(
        s,
        u(&v["liquid_before"]),
        "wnear_out".into(),
        u(&v["cap"]),
        Some(u(&v["gas_allowance"])),
    );
}

/// The scheduled `on_wnear_credited` run on the after view's `result`, at `tgas` prepaid.
fn rs_credited(c: &mut TradingAccount, balance: u128, tgas: u64, result: PromiseResult) {
    let ((s, used, charged, bc, before), _) =
        sched_borsh::<(SettleArgs, U128, U128, U128, U128)>("on_wnear_credited");
    cbn(balance, tgas, vec![result]);
    c.on_wnear_credited(s, used, charged, bc, before);
}

/// W39 (matrix S1, S2, S9, S10, S13): a RevShare sell (the pad pays wNEAR by `ft_transfer` and returns "true") carries
/// `unwrap_out` from `run`, joins a wNEAR view to the sell (`before`), holds the measure lock, reads the balance again
/// after the sell, and its settle unwraps after - before: the wNEAR held before (1,000 here) never moves. Another
/// RevShare sell while one measures: E_Q_BUSY. A failed sell, an unreadable `before` or `after`: nothing unwrapped,
/// the lock freed. Red at c6a00963c: no `unwrap_out`, no unwrap gas, nothing unwrapped.
#[test]
fn w39_revshare_sell_measures_and_unwraps() {
    use crate::unwrap::{MEASURE_CB_TGAS, SELL_UNWRAP_TGAS};
    let x = 96 * NEAR;
    let mut c = sell161_account();
    curve_sell_at(&mut c, RS, None, 100, RICH161, "s1");
    let (v, g) = sched("on_curve_settled");
    assert_eq!((v["mode"].as_str(), v["settle"]["unwrap_out"].as_str()), (Some("wnear_out"), Some("0")));
    assert!(v["settle"].get("fee_hop").is_none(), "the free NEAR pays the fee");
    assert_eq!(g, crate::GAS_CALLBACK + SELL_UNWRAP_TGAS + MEASURE_CB_TGAS);
    assert!(
        calls_to("wrap.near").iter().any(|(_, m)| m == r#"ft_balance_of:{"account_id":"user.tt.near"}"#),
        "the wNEAR view beside the sell: {:?}",
        get_created_receipts()
    );
    assert!(measuring());
    // S10: another RevShare sell while this one measures
    let second = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        curve_sell_at(&mut c, RS, None, 100, RICH161, "s2");
    }));
    let msg = second.err().and_then(|e| e.downcast_ref::<String>().cloned()).unwrap_or_default();
    assert!(msg.contains("E_Q_BUSY"), "{msg}");
    // a native payout takes no measure and is never refused by it
    curve_sell_at(&mut c, "apple.umbrafun.near", None, 100, RICH161, "u1");
    assert!(scheduled("on_curve_settled"));
    // a sell lands (a fresh account): "true" from the pad, 1,000 wNEAR held before it
    let mut c = sell161_account();
    curve_sell_at(&mut c, RS, None, 100, RICH161, "s1");
    rs_settled(&mut c, RICH161, vec![PromiseResult::Successful(b"true".to_vec()), ok_u128(1_000)]);
    let ((_, _, _, _, before), g) = sched_borsh::<(SettleArgs, U128, U128, U128, U128)>("on_wnear_credited");
    assert_eq!((before, g), (U128(1000), crate::GAS_CALLBACK + SELL_UNWRAP_TGAS));
    assert!(calls_to("wrap.near").iter().any(|(_, m)| m.starts_with("ft_balance_of:")), "the after view");
    assert_eq!((fee_paid(), withdrawn()), (0, vec![]), "nothing settles before the second read");
    rs_credited(&mut c, RICH161, 300, ok_u128(1_000 + x));
    assert_eq!(fee_paid(), bps(MIN95, 100), "the fee as today: bps x the min_out bound");
    assert_eq!(withdrawn(), vec![x], "the credit only, never the 1,000 held");
    let last = get_created_receipts().into_iter().flat_map(|r| r.actions).last();
    assert!(
        matches!(&last, Some(MockAction::FunctionCallWeight { method_name, .. }) if method_name == b"on_refund_unwrapped"),
        "the unwrap is scheduled last: {last:?}"
    );
    assert!(!measuring(), "the lock freed");
    // an unreadable after: nothing unwrapped, the fee still paid
    curve_sell_at(&mut c, RS, None, 100, RICH161, "s4");
    rs_settled(&mut c, RICH161, vec![PromiseResult::Successful(b"true".to_vec()), ok_u128(1_000)]);
    rs_credited(&mut c, RICH161, 300, PromiseResult::Failed);
    assert_eq!((fee_paid(), withdrawn(), measuring()), (bps(MIN95, 100), vec![], false));
    // S13: an unreadable before: no measure, the settle runs at once, the lock freed
    curve_sell_at(&mut c, RS, None, 100, RICH161, "s5");
    rs_settled(&mut c, RICH161, vec![PromiseResult::Successful(b"true".to_vec()), PromiseResult::Failed]);
    assert!(!scheduled("on_wnear_credited"));
    assert_eq!((fee_paid(), withdrawn(), measuring()), (bps(MIN95, 100), vec![], false));
    // S9: the sell failed: no fee, nothing unwrapped, the lock freed
    curve_sell_at(&mut c, RS, None, 100, RICH161, "s6");
    rs_settled(&mut c, RICH161, vec![PromiseResult::Failed, ok_u128(1_000)]);
    assert!(!scheduled("on_wnear_credited"));
    assert_eq!((fee_paid(), withdrawn(), measuring()), (0, vec![], false));
}

/// W39 (matrix S6): a settle left without the unwrap's gas (a callback that burnt past its budget) records the credit
/// in `uw` for the permissionless `unwrap_pending`, never drops it.
#[test]
fn w39_short_settle_records_the_credit() {
    let x = 96 * NEAR;
    let mut c = sell161_account();
    curve_sell_at(&mut c, RS, None, 100, RICH161, "s1");
    rs_settled(&mut c, RICH161, vec![PromiseResult::Successful(b"true".to_vec()), ok_u128(0)]);
    // the mocked runtime charges 2 x mainnet's fees: 20 TGas leaves no U1_NEED after the settle's own work
    rs_credited(&mut c, RICH161, 20, ok_u128(x));
    assert_eq!(withdrawn(), Vec::<u128>::new());
    assert_eq!(c.get_unwrap_pending().0, x);
    assert!(get_logs().iter().any(|l| l.contains("refund_unwrap_pending")), "{:?}", get_logs());
}

/// W39 (matrix S4): a Kelytra sell unwraps the withdraw's delivered `amount` (the exchange's word, the fee's base);
/// an undelivered withdraw (`kelytra_held`) or a refund (the token came back) unwraps nothing.
#[test]
fn w39_kelytra_sell_unwraps_the_delivered_amount() {
    let x = 96 * NEAR;
    for (what, delivered, refund, want) in [
        ("delivered", true, false, vec![x]),
        ("undelivered", false, false, vec![]),
        ("refunded", true, true, vec![]),
    ] {
        let mut c = sell161_account();
        curve_sell_at(&mut c, KEL, Some("0"), crate::tests::KEL_SELL_TGAS, RICH161, "k1");
        let (v, g) = sched("on_kelytra_deposited");
        assert_eq!(v["settle"]["unwrap_out"], "0", "{what}");
        assert_eq!(
            g,
            super::kelytra::GAS_CB_DEPOSITED + crate::unwrap::SELL_UNWRAP_TGAS,
            "{what}: no hop, the unwrap"
        );
        let s: SettleArgs = near_sdk::serde_json::from_value(v["settle"].clone()).unwrap();
        let k: super::kelytra::KelArgs = near_sdk::serde_json::from_value(v["k"].clone()).unwrap();
        cbn(RICH161, 300, vec![ok_u128(1_000)]);
        c.on_kelytra_deposited(s, k);
        let (v, _) = sched("on_kelytra_swapped");
        let s: SettleArgs = near_sdk::serde_json::from_value(v["settle"].clone()).unwrap();
        let k: super::kelytra::KelArgs = near_sdk::serde_json::from_value(v["k"].clone()).unwrap();
        let out = format!(r#"{{"amount_in":"1000","amount_out":"{x}"}}"#);
        cbn(RICH161, 300, vec![PromiseResult::Successful(out.into_bytes())]);
        c.on_kelytra_swapped(s, k, U128(1_000));
        let (v, _) = sched("on_kelytra_done");
        let s: SettleArgs = near_sdk::serde_json::from_value(v["settle"].clone()).unwrap();
        let k: super::kelytra::KelArgs = near_sdk::serde_json::from_value(v["k"].clone()).unwrap();
        let r = if delivered { b"true".to_vec() } else { b"false".to_vec() };
        cbn(RICH161, 300, vec![PromiseResult::Successful(r)]);
        c.on_kelytra_done(s, k, a("wrap.near"), U128(x), U128(1_000), refund);
        assert_eq!(withdrawn(), want, "{what}");
    }
}

/// W39 (matrix S3): with the fee hop (the free NEAR below the fee), the hop unwraps the fee out of the sell's wNEAR
/// and the settle the rest: the credit leaves as NEAR whole, the fee paid once.
#[test]
fn w39_fee_hop_takes_the_fee_off_the_credit() {
    let x = 96 * NEAR;
    let fee = bps(MIN95, 100);
    let mut c = sell161_account();
    curve_sell_at(&mut c, RS, None, 100, LOW161, "s1");
    rs_settled(&mut c, LOW161, vec![PromiseResult::Successful(b"true".to_vec()), ok_u128(0)]);
    rs_credited(&mut c, LOW161, 300, ok_u128(x));
    // the hop's view of the wNEAR, then on_sell_fee unwraps the fee from it
    let ((s, used, charged, liquid, bc), _) =
        sched_borsh::<(SettleArgs, U128, U128, U128, Option<U128>)>("on_sell_fee");
    assert_eq!(s.unwrap_out, Some(U128(x)));
    cbn(LOW161, 300, vec![ok_u128(x)]);
    c.on_sell_fee(s, used, charged, liquid, bc);
    assert_eq!(withdrawn(), vec![fee], "the hop unwraps the fee");
    let ((s, used, charged, liquid, bc), _) =
        sched_borsh::<(SettleArgs, U128, U128, U128, Option<U128>)>("on_sell_fee_final");
    assert_eq!(s.unwrap_out, Some(U128(x - fee)));
    // the fee's NEAR is in
    cbn(LOW161 + fee, 300, vec![PromiseResult::Successful(vec![])]);
    c.on_sell_fee_final(s, used, charged, liquid, bc);
    assert_eq!((fee_paid(), withdrawn()), (fee, vec![x - fee]), "the fee paid, the rest unwrapped");
}

/// W39 (matrix S12): AUTO_UNWRAP off at the entry, or a 1.6.0 receipt (no `unwrap_out`): no measure, nothing
/// unwrapped, the proceeds stay wNEAR, the settle as 1.6.x's.
#[test]
fn w39_a_160_or_bit_off_sell_unwraps_nothing() {
    use crate::platform::model::F_AUTO_UNWRAP;
    use crate::platform::records::Px;
    let mut c = sell161_account();
    // the platform's features page turns AUTO_UNWRAP off (as tests/v170_config.rs `with_records`)
    let old = crate::platform::load();
    let mut new = old.clone();
    new.px.get_or_insert_with(|| Px::empty(0)).features_off |= 1 << F_AUTO_UNWRAP;
    crate::platform::save(&old, &new);
    curve_sell_at(&mut c, RS, None, 100, RICH161, "s1");
    let (v, g) = sched("on_curve_settled");
    assert!(v["settle"].get("unwrap_out").is_none());
    assert_eq!(g, crate::GAS_CALLBACK);
    assert!(!measuring());
    assert!(
        !calls_to("wrap.near").iter().any(|(_, m)| m.starts_with("ft_balance_of:")),
        "no view beside the sell"
    );
    // a 1.6.0-shaped receipt: one result, no `unwrap_out`
    rs_settled(&mut c, RICH161, vec![PromiseResult::Successful(b"true".to_vec())]);
    assert!(!scheduled("on_wnear_credited"));
    assert_eq!((fee_paid(), withdrawn()), (bps(MIN95, 100), vec![]));
    curve_sell_at(&mut c, KEL, Some("0"), crate::tests::KEL_SELL_TGAS, RICH161, "k1");
    let (v, g) = sched("on_kelytra_deposited");
    assert!(v["settle"].get("unwrap_out").is_none());
    assert_eq!(g, super::kelytra::GAS_CB_DEPOSITED);
}

/// W39 (matrix S11, ACCEPTED): an exact credit `c` (a U1 refund, a Kelytra sell, a U3 pull, a wNEAR transfer in) lands
/// inside a RevShare measure window: the measure counts it, so the sell's unwrap is X + c. Nothing else reads the
/// measure: the fee, the builder's charge and the settled event equal the no-inflow case, the only wrap.near call is
/// the unwrap (wNEAR to the account's own NEAR, 1:1), nothing else leaves the account, and the lock is freed.
#[test]
fn w39_an_inflow_inside_the_measure_window_is_unwrapped_with_the_sell() {
    let x = 96 * NEAR;
    let run = |inflow: u128| {
        let mut c = sell161_account();
        curve_sell_at(&mut c, RS, None, 100, RICH161, "s1");
        rs_settled(&mut c, RICH161, vec![PromiseResult::Successful(b"true".to_vec()), ok_u128(1_000)]);
        let ((_, used, charged, bc, _), _) =
            sched_borsh::<(SettleArgs, U128, U128, U128, U128)>("on_wnear_credited");
        let charges = (used, charged, bc);
        rs_credited(&mut c, RICH161, 300, ok_u128(1_000 + x + inflow));
        let me = near_sdk::env::current_account_id();
        let out: Vec<(String, u128)> = get_created_receipts()
            .iter()
            .filter(|r| r.receiver_id != a("wrap.near") && r.receiver_id != me)
            .flat_map(|r| {
                r.actions.iter().map(move |x| match x {
                    MockAction::Transfer { deposit, .. } => {
                        (r.receiver_id.to_string(), deposit.as_yoctonear())
                    }
                    _ => (r.receiver_id.to_string(), 0),
                })
            })
            .collect();
        let settled: Vec<String> =
            get_logs().into_iter().filter(|l| l.contains("\"event\":\"settled\"")).collect();
        (charges, fee_paid(), settled, out, withdrawn(), calls_to("wrap.near").len(), measuring())
    };
    let c = 3 * NEAR;
    let (charges0, fee0, settled0, out0, w0, n0, lock0) = run(0);
    let (charges1, fee1, settled1, out1, w1, n1, lock1) = run(c);
    assert_eq!((w0, w1), (vec![x], vec![x + c]), "the unwrap is X + c");
    assert_eq!(charges1, charges0, "used, charged and the builder's charge never read the measure");
    assert_eq!((fee1, fee0), (bps(MIN95, 100), bps(MIN95, 100)), "the fee as with no inflow");
    assert!(!settled0.is_empty());
    assert_eq!(settled1, settled0, "the settled event never reads the measure");
    assert_eq!(out1, out0, "nothing more leaves the account");
    assert_eq!((n0, n1), (1, 1), "the only wrap.near call is the unwrap (to the account's own NEAR)");
    assert!(!lock0 && !lock1, "the lock freed");
}

/// W39 (Q3): wrap.near refuses the sell's unwrap (the wNEAR was spent between the after view and the
/// `near_withdraw`): `refund_unwrapped` reports ok:false, the fire's in-flight mark is cleared, nothing is recorded
/// in `uw`, no panic; the credit stays wNEAR (Convert).
#[test]
fn w39_a_refused_unwrap_reports_and_ends_the_fire() {
    let x = 96 * NEAR;
    let mut c = sell161_account();
    curve_sell_at(&mut c, RS, None, 100, RICH161, "s1");
    rs_settled(&mut c, RICH161, vec![PromiseResult::Successful(b"true".to_vec()), ok_u128(0)]);
    rs_credited(&mut c, RICH161, 300, ok_u128(x));
    assert_eq!(withdrawn(), vec![x]);
    assert!(crate::upgrade::in_flight(), "the unwrap's report is still to land");
    let ((cid, amt, mark), _) =
        sched_borsh::<(String, U128, Option<near_sdk::json_types::U64>)>("on_refund_unwrapped");
    cbn(RICH161, 300, vec![PromiseResult::Failed]);
    c.on_refund_unwrapped(cid, amt, mark);
    let logs = get_logs();
    assert!(
        logs.iter().any(|l| l.contains("\"event\":\"refund_unwrapped\"")
            && l.contains(&format!("\"amount\":\"{x}\""))
            && l.contains("\"ok\":false")),
        "{logs:?}"
    );
    assert!(!crate::upgrade::in_flight(), "the fire's mark cleared");
    assert_eq!(c.get_unwrap_pending().0, 0, "nothing recorded in uw");
    assert!(get_created_receipts().is_empty(), "nothing scheduled: {:?}", get_created_receipts());
}

/// UNR-D-12: When `F_AUTO_UNWRAP` is OFF, a wNEAR-measured `Op::Route` sell still takes `K_MEASURE`,
/// sets `unwrap_out: Some(0)` and `auto_unwrap: Some(false)`, budgets `MEASURE_CB_TGAS` without
/// `SELL_UNWRAP_TGAS`, pays the fee via `FeeHop::Wnear`, and leaves the remaining proceeds wrapped.
#[test]
fn unr_d_12_route_measure_auto_unwrap_off_keeps_proceeds_wrapped() {
    use crate::chain::route::{LegIn, RouteLayer, RouteLeg, RouteOp};
    use crate::chain::{ChainLeg, TGAS};
    use crate::platform::model::F_AUTO_UNWRAP;
    use crate::platform::records::{Px, K_PX};
    use crate::unwrap::{MEASURE_CB_TGAS, SELL_UNWRAP_TGAS};

    let mut c = sell161_account();
    c.dex_allowlist.push(Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic });
    testing_env!(builder(LOW161, crate::tests::MOCK_PREPAID_TGAS).build());
    let mut px = Px::empty(0);
    px.features_off = 1 << F_AUTO_UNWRAP;
    near_sdk::env::storage_write(K_PX, &near_sdk::borsh::to_vec(&px).unwrap());

    let rs_tok = a(RS);
    let r = RouteOp {
        token_in: rs_tok.clone(),
        amount: U128(1_000),
        token_out: a("wrap.near"),
        min_final: U128(MIN95),
        layers: vec![RouteLayer {
            legs: vec![
                RouteLeg {
                    leg: ChainLeg::CurveSell(crate::venues::CurveTrade {
                        venue: rs_tok,
                        market: None,
                        quote: None,
                        amount: U128(0),
                        min_out: U128(0),
                        max_out: None,
                        gas: U64(100 * TGAS),
                        setup: false,
                    }),
                    from: 0,
                    to: 0,
                    input: LegIn::Exact { amount: U128(500), min_out: U128(MIN95 / 2) },
                },
                RouteLeg {
                    leg: ChainLeg::RheaSwap {
                        dex: a("v2.ref-finance.near"),
                        hops: vec![crate::chain::RheaPathHop { pool_id: 1, token_out: a("wrap.near") }],
                        gas: U64(80 * TGAS),
                    },
                    from: 0,
                    to: 0,
                    input: LegIn::Exact { amount: U128(500), min_out: U128(MIN95 - MIN95 / 2) },
                },
            ],
            mids: vec![],
        }],
    };
    c.execute(vec![crate::Op::Route(Box::new(r))], "r-au-off".into(), U64(T0 + 60_000_000_000), U128(NEAR));
    assert!(measuring());
    let (st, g) = sched_borsh::<crate::chain::exec::RouteSt>("on_route_settled");
    assert_eq!(st.settle.unwrap_out, Some(U128(0)));
    assert_eq!(st.settle.auto_unwrap, Some(false));
    assert_eq!(
        g,
        crate::chain::route::gas_route_settled_cb(2) / TGAS + crate::GAS_FEE_HOP + MEASURE_CB_TGAS,
        "must omit SELL_UNWRAP_TGAS when F_AUTO_UNWRAP is off"
    );
    assert_ne!(
        g,
        crate::chain::route::gas_route_settled_cb(2) / TGAS
            + crate::GAS_FEE_HOP
            + SELL_UNWRAP_TGAS
            + MEASURE_CB_TGAS
    );
    // Route finishes -> schedules on_wnear_credited
    cbn(LOW161, 300, vec![PromiseResult::Successful(b"true".to_vec()), ok_u128(500), ok_u128(7)]);
    c.on_route_settled(st);
    let ((s, used, charged, bc, before), _) =
        sched_borsh::<(SettleArgs, U128, U128, U128, U128)>("on_wnear_credited");
    assert_eq!(s.auto_unwrap, Some(false));
    cbn(LOW161, 300, vec![ok_u128(7 + 96 * NEAR)]);
    c.on_wnear_credited(s, used, charged, bc, before);
    let ((sf_s, used, charged, liquid, bc), _) =
        sched_borsh::<(SettleArgs, U128, U128, U128, Option<U128>)>("on_sell_fee");
    cbn(LOW161, 300, vec![ok_u128(96 * NEAR)]);
    c.on_sell_fee(sf_s, used, charged, liquid, bc);
    let fee = bps(MIN95, 100);
    assert_eq!(withdrawn(), vec![fee], "only the fee is unwrapped; proceeds remain wNEAR");
    assert!(!measuring());
}

/// UNR-D-38: `near_out_reported` caps reported `cap` at `cap.0` when `order_id.is_some()` while
/// device trades still read `r.0`.
#[test]
fn unr_d_38_near_out_reported_caps_order_and_keeps_device() {
    for (ord, want_fee) in [(Some(1), bps(NEAR, 100)), (None, bps(10 * NEAR, 100))] {
        let mut c = account();
        let s = settle_args(ord);
        cb161(LOCKED + 20 * NEAR, 300, PromiseResult::Successful(format!("\"{}\"", 10 * NEAR).into_bytes()));
        c.on_curve_settled(s, U128(10 * NEAR), "near_out_reported".into(), U128(NEAR), None);
        assert_eq!(fee_paid(), want_fee, "ord={ord:?}");
    }
}

/// UNR-D-40: `on_curve_settled` in `wnear_out` requires `holds(K_MEASURE, &client_order_id)`.
#[test]
fn unr_d_40_on_curve_settled_requires_k_measure_lock() {
    let mut c = sell161_account();
    let mut s = settle_args(None);
    s.unwrap_out = Some(U128(0));
    cbn(RICH161, 300, vec![PromiseResult::Successful(b"true".to_vec()), ok_u128(100)]);
    c.on_curve_settled(s, U128(RICH161), "wnear_out".into(), U128(MIN95), None);
    assert!(!scheduled("on_wnear_credited"), "without K_MEASURE lock, must not enter wnear measurement");
    assert_eq!(fee_paid(), bps(MIN95, 100));
}
