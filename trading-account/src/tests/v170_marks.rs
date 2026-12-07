//! v1.7 (C70-58, T7/T8): the in-flight marks end at the settle. A mark's window is only the fallback for a callback that
//! never runs (it ran and failed). Every row drives the real entry point and delivers the callbacks the code itself
//! scheduled (`deliver`), so a path that drops or repeats its clear shows here. Rows for a Chain, a route, a fee hop,
//! U1 and a venue top-up sit beside their helpers (v170_chains, v170_routes, v161, v170_wp6).
use super::v170_deliver::deliver;
use super::v170_frozen::*;
use super::v170_frozen::{SHARDS_F, SHARDS_T};
use super::*;
use crate::upgrade::{in_flight, SETTLE_WINDOW_BLOCKS};
use near_sdk::serde_json::{json, Value};
use std::collections::BTreeMap;

const H: u64 = 1_000;

/// A device context at block `height`.
fn dev_at(height: u64, now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .block_height(height)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
        .build());
}

/// A callback context at block `height` with the promise `result`.
fn cb_at(result: PromiseResult, height: u64, now: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(now)
            .block_height(height)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result]
    );
}

/// A device buy at `height`; returns its settle callback.
fn fire(c: &mut TradingAccount, id: &str, height: u64) -> (String, Value) {
    dev_at(height, T0 + height);
    exec(c, buy(NEAR / 10), id, NEAR);
    scheduled()
}

/// Delivers a callback at `height` with `result`.
fn land(c: &mut TradingAccount, m: &(String, Value), result: PromiseResult, height: u64) {
    cb_at(result, height, T0 + height);
    deliver(c, &m.0, &m.1);
}

/// The doors' condition in a context of block `height`.
fn live_at(height: u64) -> bool {
    dev_at(height, T0 + height);
    in_flight()
}

fn events_named(name: &str) -> usize {
    get_logs().iter().filter(|l| l.contains(&format!("\"event\":\"{name}\""))).count()
}

/// T7: a settled swap holds nothing: the block after its settle the doors are open. Red at bd70765ce: in flight for
/// the rest of the 100 blocks.
#[test]
fn c70_58_a_settled_swap_holds_nothing() {
    let mut c = account_with(&[]);
    let m = fire(&mut c, "a", H);
    assert_eq!(m.0, "on_swap_settled");
    assert!(live_at(H + 1), "live until its settle runs");
    land(&mut c, &m, ok_str(NEAR / 10), H + 2);
    assert!(!in_flight(), "the settle ended it");
    assert!(!live_at(H + 3));
}

/// A failed swap's settle ends it too (nothing used, spend back).
#[test]
fn c70_58_a_failed_swap_settle_ends_it() {
    let mut c = account_with(&[]);
    let m = fire(&mut c, "a", H);
    land(&mut c, &m, PromiseResult::Failed, H + 2);
    assert!(!in_flight());
}

/// Overlapping fires: one settling never clears another still in flight, in either order.
#[test]
fn c70_58_one_settle_never_clears_another_fire() {
    let mut c = account_with(&[]);
    let (x, y) = (fire(&mut c, "a", H), fire(&mut c, "b", H + 1));
    land(&mut c, &y, ok_str(NEAR / 10), H + 2);
    assert!(in_flight(), "a is still live");
    land(&mut c, &x, ok_str(NEAR / 10), H + 3);
    assert!(!in_flight(), "both settled");
    // the other order, three of them
    let (x, y, z) = (fire(&mut c, "c", H + 4), fire(&mut c, "d", H + 4), fire(&mut c, "e", H + 5));
    land(&mut c, &x, ok_str(NEAR / 10), H + 6);
    assert!(in_flight());
    land(&mut c, &y, ok_str(NEAR / 10), H + 6);
    assert!(in_flight());
    land(&mut c, &z, ok_str(NEAR / 10), H + 7);
    assert!(!in_flight());
}

/// A callback that never runs (it ran and failed): the window is the fallback, SETTLE_WINDOW_BLOCKS after the last fire
/// of that window, the last block included; the next fire after it holds only itself.
#[test]
fn c70_58_a_dead_callback_falls_back_to_the_window() {
    let mut c = account_with(&[]);
    let _dead = fire(&mut c, "a", H);
    assert!(live_at(H + SETTLE_WINDOW_BLOCKS - 1), "last block of the fallback");
    assert!(!live_at(H + SETTLE_WINDOW_BLOCKS), "the fallback is over");
    let m = fire(&mut c, "b", H + SETTLE_WINDOW_BLOCKS + 1);
    land(&mut c, &m, ok_str(NEAR / 10), H + SETTLE_WINDOW_BLOCKS + 2);
    assert!(!in_flight(), "a dead fire of an older window holds nothing");
}

/// A dead fire inside a window keeps that window to its fallback: another fire's settle can't end it (it might not be
/// dead), so the doors stay shut, at most to the fallback, as at bd70765ce.
#[test]
fn c70_58_a_dead_fire_holds_its_window_past_another_settle() {
    let mut c = account_with(&[]);
    let _dead = fire(&mut c, "a", H);
    let m = fire(&mut c, "b", H + 10);
    land(&mut c, &m, ok_str(NEAR / 10), H + 11);
    assert!(in_flight(), "a has not run");
    assert!(live_at(H + 10 + SETTLE_WINDOW_BLOCKS - 1));
    assert!(!live_at(H + 10 + SETTLE_WINDOW_BLOCKS));
}

/// A callback landing after its window (congestion) never clears a newer fire: the extra decrement that would bring
/// back R2-09. The late settle still settles; the newer fire holds until its own.
#[test]
fn c70_58_a_late_callback_never_clears_a_newer_fire() {
    let mut c = account_with(&[]);
    let late = fire(&mut c, "a", H);
    let newer = fire(&mut c, "b", H + SETTLE_WINDOW_BLOCKS + 5);
    land(&mut c, &late, ok_str(NEAR / 10), H + SETTLE_WINDOW_BLOCKS + 6);
    assert_eq!(events_named("settled"), 1, "a settled all the same");
    assert!(in_flight(), "b is live: a's late settle must not end it");
    land(&mut c, &newer, ok_str(NEAR / 10), H + SETTLE_WINDOW_BLOCKS + 7);
    assert!(!in_flight());
}

/// A Nearrr buy: live through its three callbacks (its output lock's 300-block fallback), over at the settle. T8.
#[test]
fn c70_58_a_nearrr_buy_ends_at_its_settle() {
    let mut c = account_with(&[(NEARRR, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr))]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "nb", 2 * NEAR);
    let (m, v) = scheduled();
    assert_eq!(m, "on_nearrr_tax");
    assert!(in_flight());
    cb(PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec()), 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &v);
    assert!(in_flight());
    let (m, v) = scheduled();
    assert_eq!(m, "on_nearrr_before");
    cb(ok_str(0), 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    assert!(in_flight());
    let (m, v) = scheduled();
    assert_eq!(m, "on_nearrr_settled");
    cb(ok_str(5_000), 10 * NEAR, T0 + 4);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "the settle ended it, lock and mark");
    assert!(c.get_q_lock(a(&format!("tok.{NEARRR}"))).is_none());
}

/// A Nearrr buy refused at each early step settles a clean failed swap: over at once.
#[test]
fn c70_58_a_refused_nearrr_buy_ends_there() {
    let mut c = account_with(&[(NEARRR, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr))]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "n1", 2 * NEAR);
    let (m, v) = scheduled();
    // a tax above the max: on_nearrr_tax's refusal
    cb(PromiseResult::Successful(br#"{"mode":"Tax","buy_tax_bps":9999}"#.to_vec()), 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "refused in on_nearrr_tax");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 3);
    exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "n2", 2 * NEAR);
    let (m, v) = scheduled();
    cb(PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec()), 10 * NEAR, T0 + 4);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_nearrr_before");
    // the before-balance unreadable: on_nearrr_before's refusal
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 5);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "refused in on_nearrr_before");
}

fn kelytra_sell(setup: bool) -> crate::venues::CurveTrade {
    crate::venues::CurveTrade {
        venue: a(KELYTRA),
        market: Some("0".into()),
        quote: None,
        amount: U128(1_000),
        min_out: U128(NEAR / 10),
        max_out: None,
        gas: U64(crate::tests::KEL_SELL_TGAS * TGAS),
        setup,
    }
}

/// A Kelytra sell: live through its round trip, over at `on_kelytra_done`; each of its early ends too.
#[test]
fn c70_58_a_kelytra_trade_ends_at_its_settle() {
    let mut c = account_with(&[(KELYTRA, DexKind::Kelytra)]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveSell(kelytra_sell(false))], "k1", 2 * NEAR);
    let (m, v) = scheduled();
    assert_eq!(m, "on_kelytra_deposited");
    assert!(in_flight());
    cb(ok_str(1_000), 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &v);
    assert!(in_flight());
    let (m, v) = scheduled();
    let out = json!({"amount_in": "1000", "amount_out": "500"}).to_string();
    cb(PromiseResult::Successful(out.into_bytes()), 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    assert!(in_flight());
    let (m, v) = scheduled();
    assert_eq!(m, "on_kelytra_done");
    cb(PromiseResult::Successful(b"true".to_vec()), 10 * NEAR, T0 + 4);
    deliver(&mut c, &m, &v);
    // C70-35 (W39): the delivered wNEAR unwraps in the settle (U1): the fire ends at the unwrap's report
    assert!(in_flight(), "the proceeds' unwrap report is out (U1)");
    let (m, v) = scheduled();
    assert_eq!(m, "on_refund_unwrapped");
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 4);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "on_kelytra_done's unwrap ended it");
    // refunded by the token at the deposit: nothing moved
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 5);
    exec(&mut c, vec![Op::CurveSell(kelytra_sell(false))], "k2", 2 * NEAR);
    let (m, v) = scheduled();
    cb(ok_str(0), 10 * NEAR, T0 + 6);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "on_kelytra_deposited ended it");
    // swap_curve failed: the deposit comes back, then an undelivered refund (consumed, no fee)
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 7);
    exec(&mut c, vec![Op::CurveSell(kelytra_sell(false))], "k3", 2 * NEAR);
    let (m, v) = scheduled();
    cb(ok_str(1_000), 10 * NEAR, T0 + 8);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 9);
    deliver(&mut c, &m, &v);
    assert!(in_flight(), "the refund's withdraw is out");
    let (m, v) = scheduled();
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 10);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "an undelivered refund ended it");
}

/// A Kelytra trade with `setup` (first time on this launch): `on_kelytra_registered` ends a refused one.
#[test]
fn c70_58_a_kelytra_setup_refused_ends_there() {
    let mut c = account_with(&[(KELYTRA, DexKind::Kelytra)]);
    // a setup sell's run is 280 TGas, past 300 - GAS_OVERHEAD 28 (W24): the clients attach above 300 on 1.7.0
    ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, crate::tests::MOCK_PREPAID_TGAS);
    let mut t = kelytra_sell(true);
    use crate::venues::kelytra::{GAS_CB_REGISTERED, GAS_REGISTER};
    t.gas = U64((10 + 2 * GAS_REGISTER + GAS_CB_REGISTERED - crate::GAS_CALLBACK) * TGAS);
    exec(&mut c, vec![Op::CurveSell(t)], "k1", 2 * NEAR);
    let (m, v) = scheduled();
    assert_eq!(m, "on_kelytra_registered");
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &v);
    assert!(!in_flight());
}

fn gated_fire(c: &mut TradingAccount, now: u64) -> (u64, String, Value) {
    let id = taxed_buy_order(c);
    ctx_pk(me().as_str(), Some(auto_pk()), 0, now);
    c.execute_order(
        U64(id),
        crate::tests::out_regs(c, Some(id), taxed_buy_ops()),
        None,
        crate::tests::rev(U64(id)),
    );
    let (mut m, mut v) = scheduled();
    if m == "on_dcl_storage_checked" {
        cb(PromiseResult::Successful(br#"{"total":"1"}"#.to_vec()), 10 * NEAR, now);
        deliver(c, &m, &v);
        (m, v) = scheduled();
    }
    assert_eq!(m, "on_tax_gate");
    (id, m, v)
}

/// A gated (taxed output) order fire: live through its gate and swap; a refused gate ends it, the swap's settle ends a
/// passed one.
#[test]
fn c70_58_a_gated_fire_ends_at_its_settle() {
    let mut c = account_with(&[]);
    let (id, m, v) = gated_fire(&mut c, T0 + 2);
    assert!(in_flight());
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_swap_settled", "the gate passed: the swap is out");
    assert!(in_flight());
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 4);
    deliver(&mut c, &m, &v);
    assert!(!c.get_order(U64(id)).unwrap().pending);
    assert!(in_flight(), "the refund's unwrap report is out (U1)");
    let (m, v) = scheduled();
    assert_eq!(m, "on_refund_unwrapped");
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 5);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "the swap's settle ended it");
    // refused at the gate (its DEX switched off since the fire)
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 6);
    c.execute_order(
        U64(id),
        crate::tests::out_regs(&c, Some(id), taxed_buy_ops()),
        None,
        crate::tests::rev(U64(id)),
    );
    let (mut m, mut v) = scheduled();
    if m == "on_dcl_storage_checked" {
        cb(PromiseResult::Successful(br#"{"total":"1"}"#.to_vec()), 10 * NEAR, T0 + 6);
        deliver(&mut c, &m, &v);
        (m, v) = scheduled();
    }
    assert_eq!(m, "on_tax_gate");
    restrict(1, crate::platform::records::VF_ENABLED);
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 7);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_refund_unwrapped", "the gate's refusal gave the wrap back");
    assert!(in_flight());
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 8);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "the gate's refusal ended it");
}

/// A measured curve trade: over at `on_curve_settled`, failed or filled.
#[test]
fn c70_58_a_curve_settle_ends_it() {
    let mut c = account_with(&[("umbrafun.near", DexKind::TokenCurve(crate::venues::TokenPad::Umbra))]);
    for (i, r) in [PromiseResult::Failed, PromiseResult::Successful(vec![])].into_iter().enumerate() {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1 + i as u64);
        let t = curve("apple.umbrafun.near", None, 1_000, NEAR / 10, 100);
        exec(&mut c, vec![Op::CurveSell(t)], &format!("c{i}"), 2 * NEAR);
        let (m, v) = scheduled();
        assert_eq!(m, "on_curve_settled");
        assert!(in_flight());
        cb(r, 10 * NEAR, T0 + 10 + i as u64);
        deliver(&mut c, &m, &v);
        assert!(!in_flight(), "row {i}");
    }
}

/// A Shards sell: live through its payout step, over at `on_shards_settled`; a failed sell and a sell with no readable
/// credit end at `on_shards_sold`.
#[test]
fn c70_58_a_shards_sell_ends_at_its_settle() {
    let mut c = account_with(&[(SHARDS_F, DexKind::ShardsToken)]);
    let sell = |c: &mut TradingAccount, id: &str| {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        exec(c, vec![shards_sell_op(SHARDS_T, 10u128.pow(24), NEAR)], id, 2 * NEAR);
        let m = scheduled();
        assert_eq!(m.0, "on_shards_sold");
        m
    };
    let (m, v) = sell(&mut c, "s1");
    assert!(in_flight());
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "a failed sell");
    let (m, v) = sell(&mut c, "s2");
    cb(ok_str(0), 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "no readable credit");
    let (m, v) = sell(&mut c, "s3");
    cb(ok_str(3 * NEAR), 10 * NEAR, T0 + 4);
    deliver(&mut c, &m, &v);
    assert!(in_flight(), "the payout is out");
    let (m, v) = scheduled();
    assert_eq!(m, "on_shards_settled");
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 5);
    deliver(&mut c, &m, &v);
    assert!(!in_flight(), "the payout's settle");
}

/// D4.1, D4.6: a young lock is refused up to the block before its age; an old one goes with its event, and only its record:
/// the mark stays. No lock (none, or one past its TTL) is `E_NO_LOCK`.
#[test]
fn c70_58_release_lock_rule() {
    let _ = account_with(&[]);
    dev_at(H, T0);
    let m = crate::upgrade::mark_in_flight(crate::chain::LOCK_TTL_BLOCKS);
    crate::chain::lock("q.near", "rid");
    dev_at(H + SETTLE_WINDOW_BLOCKS - 1, T0);
    let young = std::panic::catch_unwind(|| crate::chain::release_lock("q.near"));
    assert!(young.is_err(), "E_LOCK_LIVE");
    assert_eq!(crate::chain::lock_of("q.near").map(|l| l.0).as_deref(), Some("rid"));
    dev_at(H + SETTLE_WINDOW_BLOCKS, T0);
    crate::chain::release_lock("q.near");
    assert_eq!(events_named("lock_released"), 1);
    assert!(get_logs()
        .iter()
        .any(|l| l.contains(r#""data":{"token":"q.near","holder":"rid","by":"owner"}"#)));
    assert!(crate::chain::lock_of("q.near").is_none());
    assert!(in_flight(), "the mark is the callback's: a release never ends it");
    crate::upgrade::clear_in_flight(Some(U64(m)));
    assert!(!in_flight());
    let none = std::panic::catch_unwind(|| crate::chain::release_lock("q.near"));
    assert!(none.is_err(), "E_NO_LOCK");
    dev_at(H, T0);
    crate::chain::lock("q2.near", "rid");
    dev_at(H + crate::chain::LOCK_TTL_BLOCKS, T0);
    assert!(
        std::panic::catch_unwind(|| crate::chain::release_lock("q2.near")).is_err(),
        "past its TTL: E_NO_LOCK"
    );
}

/// D4.2: a Nearrr buy landing after the release: no proof either way, consumed with no fee (`nearrr_unproven`, the existing
/// path), its mark over. The door's age is what keeps this from being a way around the fee: a release can't run in a buy's
/// normal life.
#[test]
fn c70_58_a_nearrr_buy_landing_after_the_release() {
    let mut c = account_with(&[(NEARRR, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr))]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "nr", 2 * NEAR);
    let (m, v) = scheduled();
    cb(PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec()), 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    cb(ok_str(0), 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    let token = format!("tok.{NEARRR}");
    let (_, exp) = crate::chain::lock_of(&token).expect("the buy's output lock");
    dev_at(exp - crate::chain::LOCK_TTL_BLOCKS + SETTLE_WINDOW_BLOCKS, T0 + 4);
    crate::chain::release_lock(&token);
    cb_at(ok_str(5_000), exp - crate::chain::LOCK_TTL_BLOCKS + SETTLE_WINDOW_BLOCKS + 1, T0 + 5);
    deliver(&mut c, &m, &v);
    assert_eq!(events_named("nearrr_unproven"), 1, "{:?}", get_logs());
    assert!(get_logs().iter().any(|l| l.contains(r#""reason":"lock_expired""#)));
    assert!(get_logs().iter().any(|l| l.contains(r#""event":"settled""#) && l.contains(r#""fee":"0""#)));
    assert!(!in_flight());
}

/// C70-15: the signed summary names the op and the token (one arm per op, no fallback).
#[test]
fn c70_58_release_lock_is_a_named_op() {
    let op: crate::owner::OwnerOp =
        near_sdk::serde_json::from_value(json!({"op": "release_lock", "token": "q.near"})).unwrap();
    assert_eq!(op.name(), "release_lock");
    assert_eq!(op.summary(), "release_lock q.near");
}

/// A 1.6.0 value (the bare height): read as one mark with no window: it holds to its height, no settle can end it early,
/// and a new fire past it starts clean.
#[test]
fn c70_58_a_1_6_0_mark() {
    let _ = account_with(&[]);
    dev_at(H, T0);
    env::storage_write(crate::upgrade::K_IN_FLIGHT, &(H + 50).to_le_bytes());
    assert!(in_flight());
    crate::upgrade::clear_in_flight(None);
    crate::upgrade::clear_in_flight(Some(U64(H)));
    assert!(in_flight(), "nothing ends it but its height");
    dev_at(H + 50, T0);
    assert!(!in_flight());
    let m = crate::upgrade::mark_in_flight(SETTLE_WINDOW_BLOCKS);
    assert_eq!(m, H + 50);
    dev_at(H + 51, T0);
    crate::upgrade::clear_in_flight(Some(U64(m)));
    assert!(!env::storage_has_key(crate::upgrade::K_IN_FLIGHT), "idle: nothing stored");
}

/// An orphan (a Chain extended out of its window: a new mark no callback carries) counts in the window it opened, and
/// the fires that join that window push its height: once every callback ran, the orphan holds the doors to the
/// window's shared height (H + 499), not to its own (H + 400). The proptest's seed in
/// proptest-regressions/tests/v170_marks.txt, step by step.
#[test]
fn c70_58_an_orphan_holds_to_its_shared_window() {
    use crate::chain::LOCK_TTL_BLOCKS;
    use crate::upgrade::{clear_in_flight, extend_in_flight, mark_in_flight};
    let _ = account_with(&[]);
    dev_at(H, T0);
    env::storage_remove(crate::upgrade::K_IN_FLIGHT);
    let a = mark_in_flight(SETTLE_WINDOW_BLOCKS);
    assert_eq!(a, H);
    dev_at(H + 100, T0);
    assert!(!in_flight(), "a's window ended at its height");
    // a's window is over: the orphan opens H + 100, to H + 400
    extend_in_flight(Some(U64(a)), LOCK_TTL_BLOCKS);
    let b = mark_in_flight(SETTLE_WINDOW_BLOCKS);
    dev_at(H + 398, T0);
    let c = mark_in_flight(SETTLE_WINDOW_BLOCKS);
    let d = mark_in_flight(SETTLE_WINDOW_BLOCKS);
    clear_in_flight(Some(U64(a)));
    dev_at(H + 399, T0);
    clear_in_flight(Some(U64(d)));
    clear_in_flight(Some(U64(b)));
    let e = mark_in_flight(SETTLE_WINDOW_BLOCKS);
    assert_eq!([b, c, d, e], [H + 100; 4], "every later fire joins the orphan's window");
    dev_at(H + 400, T0);
    clear_in_flight(Some(U64(e)));
    clear_in_flight(Some(U64(c)));
    assert!(in_flight(), "every callback ran: the orphan holds past its own height");
    dev_at(H + 498, T0);
    assert!(in_flight(), "held to the window's shared height");
    dev_at(H + 499, T0);
    assert!(!in_flight(), "never past it");
}

#[derive(Debug, Clone)]
enum Act {
    Fire(bool),
    Extend(usize),
    Land(usize),
    Advance(u64),
    Lock(usize),
    Unlock(usize),
    Release(usize),
}

#[derive(Debug, Clone)]
struct ModelFire {
    /// The window it joined: the name `mark_in_flight` returned, which its callback carries.
    mark: u64,
    block: u64,
    until: u64,
    ran: bool,
    locked: Option<u64>,
}

/// The window open at `h`, as upgrade.rs keeps its one record: the newest window (`wins`: name to shared height, the
/// later of every fire's and orphan's in it), while its height is ahead and a fire that hasn't run or an orphan still
/// counts in it.
fn open_window(wins: &BTreeMap<u64, u64>, fires: &[ModelFire], orphans: &[u64], h: u64) -> Option<u64> {
    let (&w, &until) = wins.last_key_value()?;
    let counted = fires.iter().any(|f| f.mark == w && !f.ran) || orphans.contains(&w);
    (h < until && counted).then_some(w)
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        any::<bool>().prop_map(Act::Fire),
        (0usize..12).prop_map(Act::Extend),
        (0usize..12).prop_map(Act::Land),
        (0usize..12).prop_map(Act::Land),
        prop_oneof![0u64..4, 90u64..110, 290u64..310].prop_map(Act::Advance),
        (0usize..12).prop_map(Act::Lock),
        (0usize..12).prop_map(Act::Unlock),
        (0usize..12).prop_map(Act::Release),
    ]
}

proptest! {
    // with_cases replaces the config's default, which reads PROPTEST_CASES: read it here so a longer run is one variable
    #![proptest_config(ProptestConfig::with_cases(
        std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(64)
    ))]

    /// Sequences of fires, a Chain's extension, callbacks, callbacks that never come, time, locks, unlocks and releases.
    /// The doors' condition against what the sequence says about the callbacks: never open while a callback that hasn't
    /// run is within its own height (R2-09); never shut once every callback ran (T7, T8), but while an orphan (a Chain
    /// extended out of its window) counts in a window whose shared height is ahead; never shut past every height. A lock
    /// on its own never holds or opens it. The model names each window as upgrade.rs does and checks every name a fire
    /// gets.
    #[test]
    fn c70_58_in_flight_is_some_callback_live(acts in proptest::collection::vec(act(), 1..48)) {
        let _ = account_with(&[]);
        let mut h = H;
        dev_at(h, T0);
        env::storage_remove(crate::upgrade::K_IN_FLIGHT);
        let mut fires: Vec<ModelFire> = vec![];
        // window name to its shared height; the window each orphan's +1 counts in
        let mut wins = BTreeMap::<u64, u64>::new();
        let mut orphans: Vec<u64> = vec![];
        let q = |i: usize| format!("q{i}.near");
        for a in acts {
            match a {
                Act::Fire(long) => {
                    let blocks = if long { crate::chain::LOCK_TTL_BLOCKS } else { SETTLE_WINDOW_BLOCKS };
                    dev_at(h, T0);
                    let w = open_window(&wins, &fires, &orphans, h).unwrap_or(h);
                    let mark = crate::upgrade::mark_in_flight(blocks);
                    prop_assert_eq!(mark, w, "a fire's window at {}: {:?}", h, fires);
                    let until = wins.entry(w).or_default();
                    *until = (*until).max(h + blocks);
                    fires.push(ModelFire { mark, block: h, until: h + blocks, ran: false, locked: None });
                }
                Act::Extend(i) if !fires.is_empty() => {
                    let open = open_window(&wins, &fires, &orphans, h);
                    let n = fires.len();
                    let f = &mut fires[i % n];
                    if !f.ran {
                        dev_at(h, T0);
                        let to = h + crate::chain::LOCK_TTL_BLOCKS;
                        // in its own open window it pushes that window's height; out of it, an orphan joins the open
                        // window or opens one named `h`
                        let w = if open == Some(f.mark) { f.mark } else { open.unwrap_or(h) };
                        if w != f.mark {
                            orphans.push(w);
                        }
                        crate::upgrade::extend_in_flight(Some(U64(f.mark)), crate::chain::LOCK_TTL_BLOCKS);
                        let until = wins.entry(w).or_default();
                        *until = (*until).max(to);
                        f.until = f.until.max(to);
                    }
                }
                Act::Land(i) if !fires.is_empty() => {
                    let n = fires.len();
                    let f = &mut fires[i % n];
                    if !f.ran {
                        // a callback runs in a later block than its fire
                        h = h.max(f.block + 1);
                        dev_at(h, T0);
                        crate::upgrade::clear_in_flight(Some(U64(f.mark)));
                        f.ran = true;
                    }
                }
                Act::Advance(n) => h += n,
                Act::Lock(i) if !fires.is_empty() => {
                    let n = fires.len();
                    let f = &mut fires[i % n];
                    dev_at(h, T0);
                    if crate::chain::lock_of(&q(i % n)).is_none() {
                        crate::chain::lock(&q(i % n), "rid");
                        f.locked = Some(h);
                    }
                }
                Act::Unlock(i) if !fires.is_empty() => {
                    dev_at(h, T0);
                    crate::chain::unlock(&q(i % fires.len()), "rid");
                }
                Act::Release(i) if !fires.is_empty() => {
                    let n = i % fires.len();
                    dev_at(h, T0);
                    if crate::chain::lock_of(&q(n)).is_some()
                        && fires[n].locked.is_some_and(|t| h >= t + SETTLE_WINDOW_BLOCKS)
                    {
                        crate::chain::release_lock(&q(n));
                    }
                }
                _ => {}
            }
            dev_at(h, T0);
            let live = in_flight();
            let unrun_in_bound = fires.iter().any(|f| !f.ran && h < f.until);
            prop_assert!(!unrun_in_bound || live, "open under a live callback at {h}: {fires:?}");
            let held = fires.iter().any(|f| !f.ran) || orphans.iter().any(|w| h < wins[w]);
            prop_assert!(held || !live, "shut with every callback run at {h}: {fires:?} {wins:?} {orphans:?}");
            prop_assert!(fires.iter().any(|f| h < f.until) || !live, "shut past every height at {h}: {fires:?}");
            if fires.iter().all(|f| f.ran) && orphans.is_empty() {
                prop_assert!(!env::storage_has_key(crate::upgrade::K_IN_FLIGHT), "idle holds a record: {fires:?}");
            }
        }
    }
}
