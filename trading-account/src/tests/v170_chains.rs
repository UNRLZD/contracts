//! v1.7.0 WP3, Chains (docs/contracts/ta-final-plan.md §2.1 A-04, A-07, §2.6 O-04, §5.6; checklist
//! docs/money-flows/order-rebase-reduce.md §2a-§2b; C3 / the owner's "Plach as Chain leg 2" of 2026-10-08; the
//! coordinator's receipt-depth order of 2026-10-08): the lean Chain's dispatch and its one measuring callback, the
//! rebase of an order fire that ends holding Q, the leg-2 rate, the shared callback reserve rule, the typed Plach leg
//! and the gas-fit table, through the real entry points and callbacks. Rows that turn on a promise, gas or receipt
//! order have their sandbox test too (contracts/tests/tests/v170_chains.rs;
//! contracts/audit-evidence/v170/wp3/0-checklist-map.txt).
use super::v170_config::events;
use super::v170_deliver::deliver;
use super::v170_frozen::*;
use super::v170_frozen::{SHARDS_F, SHARDS_T};
use super::*;
use crate::chain::exec::*;
use crate::chain::TGAS;
use crate::chain::*;
use crate::platform::model::*;
use crate::platform::records::*;
use near_sdk::serde_json::{self, json, Value};

const MEME: &str = "meme.near";
const BIG: u128 = 10 * NEAR;

// ======================= helpers =======================

fn dev(now: u64) {
    ctx_gas(me().as_str(), 0, BIG, now, MOCK_PREPAID_TGAS);
}

fn rel(now: u64) {
    ctx_pk_gas(me().as_str(), Some(auto_pk()), 0, now, MOCK_PREPAID_TGAS);
}

/// The mocked storage figure of these callbacks (orders and routes written in earlier contexts are removed here,
/// and the mock refuses a usage below 0); its stake (1 N) is added to every balance given.
const CB_STORAGE: u64 = 100_000;
const CB_LOCKED: u128 = CB_STORAGE as u128 * 10_000_000_000_000_000_000;

/// A callback context with several promise results (a joint promise).
fn cbs(results: Vec<PromiseResult>, balance: u128, now: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(balance + CB_LOCKED))
            .block_timestamp(now)
            .storage_usage(CB_STORAGE)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results
    );
}

fn st(v: &Value) -> ChainSt {
    serde_json::from_value(v["st"].clone()).unwrap()
}

/// A Chain sell: `amount` MEME -> Q on DCL (leg 1 bound `min_mid`), Q -> NEAR on Rhea classic (`min_final`).
fn chain_sell(amount: u128, min_mid: u128, max_mid: u128, min_final: u128) -> Chain {
    Chain {
        leg1: ChainLeg::FtTransferCall {
            token: a(MEME),
            receiver_id: a(DCL),
            amount: U128(amount),
            msg: dcl_msg(&format!("{MEME}|{Q}|2000"), Q, min_mid),
            gas: U64(80 * TGAS),
        },
        leg2: ChainLeg::FtTransferCall {
            token: a(Q),
            receiver_id: a(RHEA),
            amount: U128(0),
            msg: classic_msg(Q, "wrap.near", None, min_final),
            gas: U64(80 * TGAS),
        },
        q: a(Q),
        min_mid: U128(min_mid),
        max_mid: U128(max_mid),
        min_final: U128(min_final),
    }
}

/// `place_order` with the JSON args (a `via` and its optional `rate` ride in the same args).
fn place(c: &mut TradingAccount, args: Value, now: u64) -> String {
    let mut vc = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(BIG))
        .block_timestamp(now)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
        .build();
    vc.input = serde_json::to_vec(&args).unwrap().into();
    testing_env!(vc);
    outcome(|| {
        let g = |k: &str| args[k].clone();
        c.place_order(
            serde_json::from_value(g("token_in")).unwrap(),
            serde_json::from_value(g("token_out")).unwrap(),
            serde_json::from_value(g("amount_in")).unwrap(),
            serde_json::from_value(g("min_out")).unwrap(),
            g("trigger_meta").as_str().unwrap().to_string(),
            serde_json::from_value(g("expires_at_ns")).unwrap(),
            serde_json::from_value(g("dexes")).unwrap(),
        );
    })
}

fn order_args(tin: &str, tout: &str, amount: u128, min_out: u128, via: Value) -> Value {
    json!({"token_in": tin, "token_out": tout, "amount_in": amount.to_string(), "min_out": min_out.to_string(),
        "trigger_meta": "{}", "expires_at_ns": (T0 + DAY).to_string(), "dexes": [via["leg1_dex"], via["leg2_dex"]], "via": via})
}

const DAY: u64 = 86_400 * NS_PER_SEC;

fn via_json(l1: &str, l2: &str, min_mid: u128, max_mid: u128) -> Value {
    json!({"q": Q, "leg1_dex": l1, "leg2_dex": l2, "min_mid": min_mid.to_string(), "max_mid": max_mid.to_string()})
}

/// The order id `place` stored last.
fn last_id(c: &TradingAccount) -> u64 {
    c.get_orders().iter().map(|o| o.id.0).max().unwrap()
}

/// A Chain sell order (MEME -> Q -> NEAR) placed: (account, order id). `rate` = O-04's, if any.
fn sell_order(rate: Option<Value>) -> (TradingAccount, u64) {
    let mut c = account_with(&[]);
    let mut via = via_json(DCL, RHEA, 100, 200);
    if let Some(r) = rate {
        via["rate"] = r;
    }
    assert_eq!(place(&mut c, order_args(MEME, "wrap.near", 1_000, 50, via), T0 + 1), "ok");
    let id = last_id(&c);
    (c, id)
}

/// A Chain buy order (NEAR -> Q -> OUT) placed.
fn buy_order() -> (TradingAccount, u64) {
    let mut c = account_with(&[]);
    assert_eq!(
        place(&mut c, order_args("wrap.near", OUT, NEAR, 50, via_json(RHEA, DCL, 100, 110)), T0 + 1),
        "ok"
    );
    let id = last_id(&c);
    (c, id)
}

/// Fires order `id` with `ch` (by the relayer or the device); returns `on_chain_measured`'s args.
fn fire(c: &mut TradingAccount, id: u64, ops: Vec<Op>, relayer: bool, now: u64) -> Value {
    if relayer {
        rel(now)
    } else {
        dev(now)
    }
    c.execute_order(U64(id), crate::tests::out_regs(c, Some(id), ops), None, crate::tests::rev(U64(id)));
    let (mut m, mut v) = scheduled();
    if m == "on_dcl_storage_checked" {
        let n = super::v170_deliver::dcl_n_checks(&v) as usize;
        let rs = (0..n).map(|_| PromiseResult::Successful(br#"{"total":"1"}"#.to_vec())).collect();
        cbs(rs, BIG, now);
        deliver(c, &m, &v);
        (m, v) = scheduled();
    }
    assert_eq!(m, "on_chain_measured");
    v
}

fn sell_ops(min_mid: u128, max_mid: u128, min_final: u128) -> Vec<Op> {
    vec![Op::Chain(Box::new(chain_sell(1_000, min_mid, max_mid, min_final)))]
}

fn buy_ops(max_mid: u128) -> Vec<Op> {
    let mut ch = chain_buy(RHEA, DCL);
    ch.max_mid = U128(max_mid);
    vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))]
}

/// `on_chain_measured` with Q before = 7, leg 1's result `leg1`, Q after = 7 + `delta`; returns the next
/// scheduled callback's args (on_chain_settled), if any.
fn measured(c: &mut TradingAccount, v: &Value, leg1: PromiseResult, delta: u128, now: u64) -> Option<Value> {
    cbs(vec![ok_str(7), leg1, ok_str(7 + delta)], BIG, now);
    c.on_chain_measured(st(v));
    self_calls().into_iter().rev().find(|(m, _)| m == "on_chain_settled").map(|(_, v)| v)
}

fn settled2(c: &mut TradingAccount, v: &Value, r: PromiseResult, now: u64) {
    cbs(vec![r], BIG, now);
    c.on_chain_settled(st(v));
}

fn order(c: &TradingAccount, id: u64) -> Option<OrderView> {
    c.get_orders().into_iter().find(|o| o.id.0 == id)
}

fn ev1(name: &str) -> Value {
    let e = events(name);
    assert_eq!(e.len(), 1, "{name}: {e:?}");
    e[0].clone()
}

// ======================= receipt depth: the lean dispatch =======================

/// D3: one execute schedules Q's view, leg 1 (waiting for the view and the execute's own wrap batch), Q's view
/// after leg 1, and `on_chain_measured` on the three; no 1.6.0 step callback. Red on the parent: `on_chain_start`.
#[test]
fn lean_dispatch_shape() {
    let mut c = account_with(&[]);
    dev(T0 + 1);
    exec(&mut c, buy_ops(110), "d1", 2 * NEAR);
    // (receiver, method, the mock's receipt index, its dependencies)
    let rs: Vec<(String, String, u64, Vec<u64>)> = get_created_receipts()
        .iter()
        .flat_map(|r| {
            r.actions.iter().filter_map(move |x| match x {
                MockAction::FunctionCallWeight { method_name, receipt_index, .. } => Some((
                    r.receiver_id.to_string(),
                    String::from_utf8_lossy(method_name).to_string(),
                    *receipt_index,
                    r.receipt_indices.clone(),
                )),
                _ => None,
            })
        })
        .collect();
    let find = |rcv: &str, m: &str, deps: bool| {
        rs.iter()
            .find(|x| x.0 == rcv && x.1 == m && x.3.is_empty() != deps)
            .unwrap_or_else(|| panic!("{rcv} {m} in {rs:?}"))
            .clone()
    };
    let wrap_dep = find("wrap.near", "near_deposit", false);
    let view = find(Q, "ft_balance_of", false);
    let leg1 = find("wrap.near", "ft_transfer_call", true);
    let after = find(Q, "ft_balance_of", true);
    let cbk = find(me().as_str(), "on_chain_measured", true);
    assert_eq!(leg1.3, vec![view.2], "leg 1 waits for Q's view");
    assert!(wrap_dep.2 < leg1.2, "the wrap leaves before leg 1 (same receiver, creation order)");
    assert_eq!(after.3, vec![leg1.2]);
    assert_eq!(cbk.3, vec![view.2, leg1.2, after.2]);
    for m in ["on_chain_start", "on_chain_leg1", "on_chain_mid"] {
        assert!(!rs.iter().any(|x| x.1 == m), "{m} scheduled");
    }
    assert_eq!(c.get_q_lock(a(Q)).map(|x| x.0), Some("d1".into()));
}

/// D4: leg 1 failed: a clean failed swap, Q unlocked, an order reopens with nothing held.
#[test]
fn lean_leg1_failed_is_a_failed_swap() {
    let (mut c, id) = buy_order();
    let v = fire(&mut c, id, buy_ops(110), true, T0 + 2);
    assert!(measured(&mut c, &v, PromiseResult::Failed, 100, T0 + 3).is_none());
    assert_eq!(settled_used().as_deref(), Some("0"));
    assert!(c.get_q_lock(a(Q)).is_none());
    assert!(!order(&c, id).unwrap().order.pending, "reopened");
    assert!(events("route_held").is_empty());
}

/// D5 / R8: Q unreadable before leg 1: nothing measured; held 0, the order's rebase skipped `q_unreadable`, the
/// order consumed (leg 1 traded).
#[test]
fn lean_q_unreadable_before() {
    let (mut c, id) = buy_order();
    let v = fire(&mut c, id, buy_ops(110), true, T0 + 2);
    cbs(vec![PromiseResult::Failed, ok_str(NEAR), ok_str(100)], BIG, T0 + 3);
    c.on_chain_measured(st(&v));
    assert_eq!(ev1("order_rebase_skipped")["reason"], "q_unreadable");
    assert_eq!(ev1("route_held")["reason"], "not_delivered");
    assert!(order(&c, id).is_none());
    assert!(c.get_q_lock(a(Q)).is_none());
}

/// D6: leg 1's input (not wNEAR) is locked from the execute until `on_chain_measured`; a plain sell of it is
/// refused meanwhile; a buy never locks wNEAR.
#[test]
fn lean_leg1_input_locked() {
    let mut c = account_with(&[]);
    dev(T0 + 1);
    exec(&mut c, sell_ops(100, 200, 50), "s1", 2 * NEAR);
    let (_, v) = scheduled();
    assert_eq!(c.get_q_lock(a(MEME)).map(|x| x.0), Some("s1".into()));
    dev(T0 + 2);
    let sell = vec![Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(RHEA),
        amount: U128(10),
        msg: classic_msg(MEME, "wrap.near", None, 1),
        gas: U64(80 * TGAS),
    }];
    assert_eq!(outcome(|| exec(&mut c, sell.clone(), "s2", 2 * NEAR)), E_Q_BUSY);
    let _ = measured(&mut c, &v, ok_str(1_000), 150, T0 + 3);
    assert!(c.get_q_lock(a(MEME)).is_none(), "free once leg 1 ran");
    // a buy: wNEAR never locked
    let mut c = account_with(&[]);
    dev(T0 + 1);
    exec(&mut c, buy_ops(110), "b1", 2 * NEAR);
    assert!(c.get_q_lock(a("wrap.near")).is_none());
}

/// D7 / A-07: two same-block payable Chains (a Plach `deposit_near` leg 1) when the account holds one: the lean
/// dispatch sends leg 1's NEAR from the execute, so the second is refused at its own execute (E_RESERVE), never
/// a stuck fire. Red on the parent: both pass, the second's `on_chain_start` attaches NEAR it no longer has.
#[test]
fn a07_two_same_block_chain_fires() {
    let mut c = account_with(&[]);
    let plach_leg1 = |q: &str| {
        ChainLeg::PlachDepositNear {
        dex: a(PLACH),
        amount: U128(NEAR),
        msg: json!({"operations": [
            {"SwapSimple": {"dex_id": PLACH_PROGRAM_SEED, "message": "AQAAAA==", "asset_in": "near",
                "asset_out": format!("nep141:{q}"), "amount": {"Amount": {"ExactIn": NEAR.to_string()}}, "constraint": "100"}},
            {"Withdraw": {"asset_id": format!("nep141:{q}"), "amount": {"Full": {"at_least": "100"}}, "to": null, "rescue_address": null}}]})
        .to_string(),
        gas: U64(80 * TGAS),
    }
    };
    let ch = |q: &str| {
        let mut ch = chain_buy(RHEA, DCL);
        ch.leg1 = plach_leg1(q);
        ch.leg2 = ChainLeg::FtTransferCall {
            token: a(q),
            receiver_id: a(DCL),
            amount: U128(0),
            msg: dcl_msg(&format!("{q}|{OUT}|2000"), OUT, 50),
            gas: U64(80 * TGAS),
        };
        ch.q = a(q);
        Op::Chain(Box::new(ch))
    };
    // 1.5 N liquid: one 1 N Chain (+ its 0.01 N fee) leaves RESERVE, two don't
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(LOCKED + 3 * NEAR / 2))
        .block_timestamp(T0 + 1)
        .storage_usage(STORAGE_BYTES)
        // both executes in one context (one block): the mock counts their gas together
        .prepaid_gas(Gas::from_tgas(1_000))
        .build());
    assert_eq!(outcome(|| exec(&mut c, vec![ch(Q)], "p1", 2 * NEAR)), "ok");
    assert!(liquid_balance() < NEAR / 2 + NEAR / 100, "leg 1's 1 N left in the execute");
    assert_eq!(outcome(|| exec(&mut c, vec![ch("usdc.near")], "p2", 2 * NEAR)), "E_RESERVE");
}

/// D8 (I7): a 1.6.0-shaped Chain receipt still runs `on_chain_start` -> `on_chain_leg1` -> `on_chain_mid` ->
/// `on_chain_settled` on 1.7.0 and settles.
#[test]
fn v160_chain_receipt_still_settles() {
    let mut c = account_with(&[]);
    dev(T0 + 1);
    exec(&mut c, buy_ops(110), "o1", 2 * NEAR);
    let (_, v) = scheduled();
    let mut v = as_160(&v);
    for k in ["lock_in", "rate", "delta"] {
        v["st"].as_object_mut().unwrap().remove(k);
    }
    cb(ok_str(7), BIG, T0 + 2);
    deliver(&mut c, "on_chain_start", &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_chain_leg1");
    cb(ok_str(NEAR), BIG, T0 + 3);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_chain_mid");
    cb(ok_str(7 + 105), BIG, T0 + 4);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_chain_settled");
    cb(ok_str(105), BIG, T0 + 5);
    deliver(&mut c, &m, &v);
    assert_eq!(events("route_done").len(), 1);
    assert!(c.get_q_lock(a(Q)).is_none());
}

/// D9: a gated (taxed output) Chain fire dispatches the lean Chain from the gate callback, its input lock
/// re-checked there (taken since the execute: refused, the order reopens).
#[test]
fn lean_gated_chain() {
    let mut c = account_with(&[]);
    let ch = chain_sell(1_000, 100, 200, 50);
    // the gate callback with leg 1's input locked by another route since the execute
    dev(T0 + 1);
    crate::chain::lock(MEME, "other");
    let settle: SettleArgs = serde_json::from_value(json!({"client_order_id": "order:1", "amount": "1000",
        "counted": "0", "fee": "0", "day_start": "0", "proof": "token"}))
    .unwrap();
    let gate = crate::venues::tax::Gate {
        token: a(MEME),
        dex: RHEA.into(),
        kind: crate::venues::tax::TaxKind::NearPaid,
        floor: U128(50),
        min_out: U128(50),
        native_out: U128(1),
        view_gas_tgas: 5,
        any_pair: false,
    };
    cb(PromiseResult::Successful(br#"{"buy_bps":0,"sell_bps":0}"#.to_vec()), BIG, T0 + 2);
    let r = outcome(|| {
        c.on_tax_gate_chain(settle.clone(), gate.clone(), ch.clone(), "order:1".into(), None, None)
    });
    assert_eq!(r, "ok");
    assert!(self_calls().iter().all(|(m, _)| m != "on_chain_measured"), "refused: no Chain");
    assert_eq!(settled_used().as_deref(), Some("0"));
}

// ======================= A-04: rebase =======================

/// R2 / R14 / R16: a Chain buy order fire whose leg 2 fails is rebased in place: Q -> OUT, H = the whole delta,
/// dexes [leg 2's DCL], min_out pro rata (here the whole), `via` gone, `rb`; the Held route stays under the
/// order's route id; the leg-1 fee is charged once; then the relayer fires the Q -> OUT order (C70-57: as any
/// order). Red on the parent: the order is consumed (`order_filled`).
#[test]
fn rebase_buy_leg2_failed_in_place() {
    let (mut c, id) = buy_order();
    let v = fire(&mut c, id, buy_ops(110), true, T0 + 2);
    let s = measured(&mut c, &v, ok_str(NEAR), 105, T0 + 3).expect("leg 2 sent");
    assert_eq!(crate::tests::pending_record_exact(), vec![id], "C70-29: the fire lists it");
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 4);
    assert!(crate::tests::pending_record_exact().is_empty(), "C70-29: a rebase in place unlists it");
    let o = order(&c, id).expect("the order lives on");
    assert_eq!(o.order.token_in, a(Q));
    assert_eq!(o.order.amount_in, U128(105));
    assert_eq!(o.order.min_out, U128(50));
    assert_eq!(o.order.dexes, vec![a(DCL)]);
    assert!(!o.order.pending && o.via.is_none());
    assert_eq!(o.revision, U64(1), "C70-28: new terms under the same id are a new revision");
    let rb = o.rebased.unwrap();
    assert_eq!(
        (rb.reason.as_str(), rb.held_rid.as_str(), rb.from),
        ("leg2_failed", format!("order:{id}").as_str(), U64(id))
    );
    let r = c.get_route(format!("order:{id}")).unwrap();
    assert_eq!((r.state, r.credited.0), (RouteState::Held, 105));
    assert_eq!(ev1("order_rebased")["amount_in"], "105");
    assert!(events("order_filled").is_empty());
    assert_eq!(ev1("settled")["fee"], (NEAR / 100).to_string(), "the NEAR leg's fee, once");
    // the relayer fires the rebased Q -> OUT plain order
    rel(T0 + 5);
    let op = Op::FtTransferCall {
        token: a(Q),
        receiver_id: a(DCL),
        amount: U128(105),
        msg: dcl_msg(&format!("{Q}|{OUT}|2000"), OUT, 50),
        gas: U64(80 * TGAS),
    };
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), vec![op.clone()]),
            None,
            crate::tests::rev(U64(id))
        )),
        "ok"
    );
    assert!(order(&c, id).unwrap().order.pending);
    // the rebased fire charges no fee (no NEAR leg) and spends nothing of the day
    assert_eq!(events("execute")[0]["fee"], "0");
}

/// R1 (sell) / R4 / R3: delta above `max_mid` and leg 2 used part of `credited`: H = the whole delta - used2,
/// min_out = ⌈min_out × H / delta⌉; the excess is never stranded.
#[test]
fn rebase_on_full_delta_and_partial_leg2() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    let s = measured(&mut c, &v, ok_str(1_000), 300, T0 + 3).expect("leg 2 sent");
    assert_eq!(st(&s).credited, Some(U128(150)));
    settled2(&mut c, &s, ok_str(100), T0 + 4);
    let o = order(&c, id).unwrap();
    // H = 300 - 100 = 200; min_out ⌈50 × 200 / 300⌉ = 34
    assert_eq!((o.order.token_in.as_str(), o.order.amount_in.0, o.order.min_out.0), (Q, 200, 34));
    assert_eq!(o.order.token_out, a("wrap.near"));
    assert_eq!(o.order.dexes, vec![a(RHEA)]);
    assert_eq!(c.get_route(format!("order:{id}")).unwrap().credited.0, 200);
    assert_eq!(ev1("settled")["fee"], "0", "a failed sell leg pays no sell fee");
    assert!(o.rebased.is_some());
}

/// R5: leg 1 below `min_mid`: rebased with H = delta, min_out unchanged (the whole of it).
#[test]
fn rebase_below_mid() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    assert!(measured(&mut c, &v, ok_str(1_000), 60, T0 + 3).is_none(), "no leg 2");
    let o = order(&c, id).unwrap();
    assert_eq!((o.order.amount_in.0, o.order.min_out.0), (60, 50));
    assert_eq!(o.rebased.unwrap().reason, "below_mid");
}

/// R6 / O-04: leg 2's minimum below ⌈credited × rate⌉: held, rebased with min_out = max(pro rata, ⌈rate × H⌉).
/// Red on the parent: no `rate` (the order consumed).
#[test]
fn rate_floor_holds() {
    // at least 1 NEAR-unit per 2 Q
    let (mut c, id) = sell_order(Some(json!({"out": "1", "per": "2"})));
    assert_eq!(c.get_order_rate(U64(id)), Some(ChainRate { out: U128(1), per: U128(2) }));
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    // credited 150 needs a leg-2 minimum >= 75; the fire signed 50: held, nothing sent
    assert!(measured(&mut c, &v, ok_str(1_000), 150, T0 + 3).is_none());
    let o = order(&c, id).unwrap();
    assert_eq!(o.rebased.as_ref().unwrap().reason, "below_rate");
    // min_out = max(⌈50 × 150/150⌉, ⌈150 / 2⌉) = 75
    assert_eq!((o.order.amount_in.0, o.order.min_out.0), (150, 75));
    assert!(o.rate.is_none() && c.get_order_rate(U64(id)).is_none(), "rr dropped");
    // a leg-2 minimum at the rate passes
    let (mut c, id) = sell_order(Some(json!({"out": "1", "per": "2"})));
    let v = fire(&mut c, id, sell_ops(100, 150, 75), true, T0 + 2);
    assert!(measured(&mut c, &v, ok_str(1_000), 150, T0 + 3).is_some(), "leg 2 sent");
}

/// O1: the rate's placement rules: a zero part refused, a rate without legs refused, an unknown field refused.
#[test]
fn rate_placement() {
    for (r, want) in [
        (json!({"out": "0", "per": "2"}), "E_BAD_ORDER"),
        (json!({"out": "1", "per": "0"}), "E_BAD_ORDER"),
        (json!({"out": "1", "per": "2", "x": 1}), "E_BAD_ORDER"),
    ] {
        let mut c = account_with(&[]);
        let mut via = via_json(DCL, RHEA, 100, 200);
        via["rate"] = r;
        assert_eq!(place(&mut c, order_args(MEME, "wrap.near", 1_000, 50, via), T0 + 1), want);
    }
    // a plain order (the rate rides in `via`: no legs, no rate)
    let mut c = account_with(&[]);
    let mut args = order_args(MEME, "wrap.near", 1_000, 50, via_json(DCL, RHEA, 100, 200));
    args["via"] = Value::Null;
    args["dexes"] = json!([RHEA]);
    assert_eq!(place(&mut c, args.clone(), T0 + 1), "ok", "a plain order");
    assert!(c.get_order_rate(U64(last_id(&c))).is_none());
    // OrderVia's borsh layout is unchanged (the rate lives in `rr`)
    let (c, id) = sell_order(Some(json!({"out": "3", "per": "4"})));
    let raw = env::storage_read(&[b"ov".as_slice(), &id.to_le_bytes()].concat()).unwrap();
    let v: OrderVia = near_sdk::borsh::from_slice(&raw).unwrap();
    assert_eq!(v.leg2_dex, a(RHEA));
    assert_eq!(
        c.get_orders().iter().find(|o| o.id.0 == id).unwrap().rate,
        Some(ChainRate { out: U128(3), per: U128(4) })
    );
}

/// R7: nothing arrived (delta 0): no rebase, `order_rebase_skipped{no_delta}`, consumed as 1.6.0.
#[test]
fn rebase_skipped_no_delta() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    assert!(measured(&mut c, &v, ok_str(1_000), 0, T0 + 3).is_none());
    assert_eq!(ev1("order_rebase_skipped")["reason"], "no_delta");
    assert!(order(&c, id).is_none());
}

/// R11: an order cancelled while its fire was pending is never re-created; the Q is held as 1.6.0.
#[test]
fn rebase_never_recreates_a_cancelled_order() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    dev(T0 + 3);
    c.cancel_order(U64(id));
    let s = measured(&mut c, &v, ok_str(1_000), 150, T0 + 4).unwrap();
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 5);
    assert!(order(&c, id).is_none());
    assert!(events("order_rebased").is_empty());
    assert_eq!(c.get_route(format!("order:{id}")).unwrap().credited.0, 150);
}

/// R13 with C70-57: a token -> token Chain order (MEME -> Q -> OUT, wNEAR on neither side) is fired by the relayer
/// (its Q and output registered, C70-85), its owner-set week charged as a buy's (weekly-t2t: deposits + gas, at least
/// the floor); its leg 2 fails, it is rebased onto Q -> OUT, and the relayer fires the rebased order too, with no
/// second weekly charge (A-04). Red on bd70765ce: the relayer's first fire is E_RELAYER_SELL_ONLY; on 7dbc221aa the
/// week stays 0.
#[test]
fn c70_57_token_to_token_chain_and_its_rebase_fire_by_the_relayer() {
    let mut c = account_with(&[]);
    ctx("owner.near", 1, BIG, T0);
    c.owner_set_relayer_allowance(U128(10 * NEAR));
    let mut via = via_json(DCL, RHEA, 100, 200);
    via["leg2_dex"] = json!(RHEA);
    assert_eq!(place(&mut c, order_args(MEME, OUT, 1_000, 50, via), T0 + 1), "ok");
    let id = last_id(&c);
    let mut ch = chain_sell(1_000, 100, 150, 50);
    ch.leg2 = ChainLeg::FtTransferCall {
        token: a(Q),
        receiver_id: a(RHEA),
        amount: U128(0),
        msg: classic_msg(Q, OUT, None, 50),
        gas: U64(80 * TGAS),
    };
    rel(T0 + 2);
    let ops = crate::tests::out_regs(&c, Some(id), vec![Op::Chain(Box::new(ch))]);
    c.execute_order(U64(id), ops, None, crate::tests::rev(U64(id)));
    let e = events("execute")[0].clone();
    let (mut m, mut v) = scheduled();
    if m == "on_dcl_storage_checked" {
        let n = super::v170_deliver::dcl_n_checks(&v) as usize;
        let rs = (0..n).map(|_| PromiseResult::Successful(br#"{"total":"1"}"#.to_vec())).collect();
        cbs(rs, BIG, T0 + 2);
        deliver(&mut c, &m, &v);
        (m, v) = scheduled();
    }
    assert_eq!(m, "on_chain_measured");
    let n = |k: &str| e[k].as_str().unwrap().parse::<u128>().unwrap();
    let charge = (n("spend") + n("gas_spend")).max(10 * NEAR / crate::MAX_RELAYER_FIRES_PER_WEEK);
    assert!(charge > 0);
    assert_eq!(c.get_relayer_week().spent_yocto.0, charge, "the week charged as a buy");
    let s = measured(&mut c, &v, ok_str(1_000), 150, T0 + 3).unwrap();
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 4);
    let o = order(&c, id).unwrap();
    assert_eq!((o.order.token_in.as_str(), o.order.token_out.as_str()), (Q, OUT));
    assert!(o.rebased.is_some());
    rel(T0 + 5);
    let op = Op::FtTransferCall {
        token: a(Q),
        receiver_id: a(RHEA),
        amount: U128(150),
        msg: classic_msg(Q, OUT, None, 50),
        gas: U64(80 * TGAS),
    };
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), vec![op]),
            None,
            crate::tests::rev(U64(id))
        )),
        "ok"
    );
    assert!(order(&c, id).unwrap().order.pending);
    assert_eq!(c.get_relayer_week().spent_yocto.0, charge, "the rebased fire: no second weekly charge");
}

/// R15: with an owner-set weekly allowance, the rebased order's relayer fire takes no second weekly charge.
#[test]
fn rebase_no_second_week_charge() {
    let (mut c, id) = sell_order(None);
    ctx("owner.near", 1, BIG, T0 + 1);
    c.owner_set_relayer_allowance(U128(10 * NEAR));
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    let spent =
        || env::storage_read(b"rw").map(|b| near_sdk::borsh::from_slice::<Day>(&b).unwrap().spent_yocto);
    let s0 = spent();
    let s = measured(&mut c, &v, ok_str(1_000), 150, T0 + 3).unwrap();
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 4);
    rel(T0 + 5);
    let op = Op::FtTransferCall {
        token: a(Q),
        receiver_id: a(RHEA),
        amount: U128(150),
        msg: classic_msg(Q, "wrap.near", None, 50),
        gas: U64(80 * TGAS),
    };
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), vec![op]),
            None,
            crate::tests::rev(U64(id))
        )),
        "ok"
    );
    assert_eq!(spent(), s0, "no second weekly charge");
}

/// R20 / R21: the rebase drops `ov`, `rr` and `om`.
#[test]
fn rebase_drops_om_via_rate() {
    let (mut c, id) = sell_order(Some(json!({"out": "1", "per": "100"})));
    crate::venues::order_terms::save(id, U128(999));
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    let s = measured(&mut c, &v, ok_str(1_000), 150, T0 + 3).unwrap();
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 4);
    assert!(c.get_order_via(U64(id)).is_none());
    assert!(c.get_order_rate(U64(id)).is_none());
    assert!(c.get_order_max_out(U64(id)).is_none());
    assert!(c.get_order_rebase(U64(id)).is_some());
    // and a cancel drops `rb`
    dev(T0 + 5);
    c.cancel_order(U64(id));
    assert!(c.get_order_rebase(U64(id)).is_none());
}

/// R26: leg 2's venue switched off at the mid step: held `venue_off`, rebased onto it (the order waits for it).
#[test]
fn rebase_venue_off() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    restrict(0, VF_ENABLED);
    assert!(measured(&mut c, &v, ok_str(1_000), 150, T0 + 3).is_none());
    let o = order(&c, id).unwrap();
    assert_eq!((o.rebased.unwrap().reason.as_str(), o.order.dexes.clone()), ("venue_off", vec![a(RHEA)]));
}

/// R28: a 1.6.0-shaped `on_chain_settled` (no `delta`) rebases on credited - used2.
#[test]
fn rebase_160_receipt() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    let s = measured(&mut c, &v, ok_str(1_000), 300, T0 + 3).unwrap();
    let mut s = as_160(&s);
    for k in ["delta", "rate", "lock_in"] {
        s["st"].as_object_mut().unwrap().remove(k);
    }
    cb(ok_str(100), BIG, T0 + 4);
    deliver(&mut c, "on_chain_settled", &s);
    let o = order(&c, id).unwrap();
    // H = credited 150 - used2 100; min_out ⌈50 × 50 / 150⌉
    assert_eq!((o.order.amount_in.0, o.order.min_out.0), (50, 17));
}

/// R34 / R35: a successful fire with delta above `max_mid` records the excess Held (`excess_mid`), dust too,
/// added up per order under its own id (never blocking the order's next Chain fire).
#[test]
fn excess_mid_recorded() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    let s = measured(&mut c, &v, ok_str(1_000), 151, T0 + 3).unwrap();
    settled2(&mut c, &s, ok_str(150), T0 + 4);
    let r = c.get_route(format!("order:{id}:x")).unwrap();
    assert_eq!((r.state, r.credited.0), (RouteState::Held, 1));
    assert_eq!(ev1("route_held")["reason"], "excess_mid");
    assert!(c.get_route(format!("order:{id}")).is_none(), "the fire's own route id stays free");
    // a Held excess already there (an earlier fire of the order) is added to, never replaced
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    let mut r = c.get_route(format!("order:{id}:x")).unwrap_or(Route {
        kind: RouteKind::Chain,
        q: a(Q),
        origin: a(Q),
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
        credited: U128(5),
        spent: U128(0),
        state: RouteState::Held,
        cont_id: U64(0),
        pending: false,
        pending_height: U64(0),
    });
    r.credited = U128(5);
    save_route(&format!("order:{id}:x"), &r).unwrap();
    let s = measured(&mut c, &v, ok_str(1_000), 152, T0 + 3).unwrap();
    settled2(&mut c, &s, ok_str(150), T0 + 4);
    assert_eq!(c.get_route(format!("order:{id}:x")).unwrap().credited.0, 7);
    // a device Chain records none (1.6.0)
    let mut c = account_with(&[]);
    dev(T0 + 1);
    exec(&mut c, sell_ops(100, 150, 50), "dv", 2 * NEAR);
    let (_, v) = scheduled();
    let s = measured(&mut c, &v, ok_str(1_000), 400, T0 + 3).unwrap();
    settled2(&mut c, &s, ok_str(150), T0 + 4);
    assert!(c.get_route("dv:x".into()).is_none());
}

/// FR17 / O-03: a leg-1 partial whose leg 2 failed rebases the Q into a NEW order id (its Held route under that
/// id); the original id's fate is the settle's (consumed here; WP1 reduces it). The table full: held, skipped.
#[test]
fn rebase_partial_leg1_new_id() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    let s = measured(&mut c, &v, ok_str(400), 150, T0 + 3).unwrap();
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 4);
    let e = ev1("order_rebased");
    let nid: u64 = e["order_id"].as_str().unwrap().parse().unwrap();
    assert_ne!(nid, id);
    assert_eq!(e["from"], id.to_string());
    let o = order(&c, nid).unwrap();
    assert_eq!((o.order.token_in.as_str(), o.order.amount_in.0), (Q, 150));
    assert_eq!(o.rebased.unwrap().held_rid, format!("order:{nid}"));
    assert_eq!(c.get_route(format!("order:{nid}")).unwrap().credited.0, 150);
    // the table full: no new id
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    // exactly the default `max_open_orders` (C70-29: 256) live: full
    let full = crate::platform::model::LIMITS[crate::platform::model::L_MAX_OPEN_ORDERS].default as u64;
    let mut idx: Vec<(u64, u64)> = (1_000..1_000 + full - 1).map(|i| (i, T0 + DAY)).collect();
    idx.push((id, T0 + DAY));
    env::storage_write(b"oi", &near_sdk::borsh::to_vec(&idx).unwrap());
    let s = measured(&mut c, &v, ok_str(400), 150, T0 + 3).unwrap();
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 4);
    assert_eq!(ev1("order_rebase_skipped")["reason"], "orders_full");
    assert!(events("order_rebased").is_empty());
    let held_rid = ev1("route_held")["id"].as_str().unwrap().to_string();
    assert!(held_rid.starts_with(&format!("order:{id}:h")), "{held_rid}");
    assert_eq!(c.get_route(held_rid).unwrap().credited.0, 150, "held");
}

/// R37: a rebased order is plain: its fire can't be a Chain, so it never rebases again.
#[test]
fn rebased_never_rebases() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    let s = measured(&mut c, &v, ok_str(1_000), 150, T0 + 3).unwrap();
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 4);
    rel(T0 + 5);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), sell_ops(100, 150, 50)),
            None,
            crate::tests::rev(U64(id))
        )),
        E_ORDER_OPS
    );
}

/// R30 (property): whatever arrives besides the user's own Q, the rebased floor never drops below the pro-rata
/// floor of the user's bound, and never exceeds it on its own Q; with a rate, never below ⌈rate × H⌉.
#[test]
fn rebase_floor_property() {
    for (o_min, h, delta) in [
        (50u128, 200u128, 300u128),
        (1, 1, 10u128.pow(30)),
        (10u128.pow(30), 10u128.pow(28), 10u128.pow(29)),
        (7, 3, 3),
    ] {
        let m = rebased_min(o_min, h, delta, None);
        assert!(m >= 1 && m <= o_min);
        assert!(m.saturating_mul(delta) >= o_min.saturating_mul(h), "{o_min} {h} {delta}");
        let r = ChainRate { out: U128(3), per: U128(7) };
        assert!(rebased_min(o_min, h, delta, Some(r)) >= r.min_for(h).max(m));
    }
    assert_eq!(mul_div_ceil(7, 3, 2), 11);
    assert_eq!(mul_div_ceil(u128::MAX, u128::MAX, 1), u128::MAX, "never truncated");
    assert_eq!(mul_div_ceil(10u128.pow(30), 10u128.pow(30), 10u128.pow(30)), 10u128.pow(30));
}

/// R9 (Shards Q leg 2) and the plain `ShardsBuy{pay}` form (A-04 P2): a device's Q-paid buy sends
/// `pay.ft_transfer_call` with the contract's message, counts no NEAR spend and no fee; a rebased Shards-Q order
/// fires as it. Red on the parent: `pay` is an unknown field.
#[test]
fn shards_buy_pay_form() {
    let mut c = account_with(&[(SHARDS_F, DexKind::ShardsToken)]);
    dev(T0 + 1);
    let op = Op::ShardsBuy {
        token: a(SHARDS_T),
        amount: U128(500),
        min_out: U128(9),
        gas: U64(80 * TGAS),
        pay: Some(a(Q)),
    };
    exec(&mut c, vec![op], "sp", 2 * NEAR);
    assert!(sent(Q, Some("ft_transfer_call")) && !sent("wrap.near", None));
    let e = ev1("execute");
    assert_eq!((e["spend"].as_str(), e["fee"].as_str()), (Some("0"), Some("0")));
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), v["proof"].as_str()), ("on_swap_settled", Some("token")));
    // refused: the token pays itself, or the account
    for pay in [SHARDS_T, me().as_str()] {
        dev(T0 + 2);
        let op = Op::ShardsBuy {
            token: a(SHARDS_T),
            amount: U128(500),
            min_out: U128(9),
            gas: U64(80 * TGAS),
            pay: Some(a(pay)),
        };
        assert_eq!(outcome(|| exec(&mut c, vec![op], &format!("x{pay}"), 2 * NEAR)), "E_BAD_OP");
    }
    // a Chain buy order whose Shards-Q leg 2 failed: rebased, fired as the plain Q-paid form by the relayer
    let mut c = account_with(&[(SHARDS_F, DexKind::ShardsToken)]);
    assert_eq!(
        place(&mut c, order_args("wrap.near", SHARDS_T, NEAR, 9, via_json(RHEA, SHARDS_T, 100, 110)), T0 + 1),
        "ok"
    );
    let id = last_id(&c);
    let mut ch = chain_buy(RHEA, DCL);
    ch.leg2 =
        ChainLeg::ShardsBuy { token: a(SHARDS_T), amount: U128(0), min_out: U128(9), gas: U64(80 * TGAS) };
    ch.min_final = U128(9);
    let v =
        fire(&mut c, id, vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))], true, T0 + 2);
    let s = measured(&mut c, &v, ok_str(NEAR), 105, T0 + 3).unwrap();
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 4);
    let o = order(&c, id).unwrap();
    assert_eq!((o.order.token_in.as_str(), o.order.dexes.clone()), (Q, vec![a(SHARDS_T)]));
    rel(T0 + 5);
    let op = Op::ShardsBuy {
        token: a(SHARDS_T),
        amount: U128(105),
        min_out: U128(9),
        gas: U64(80 * TGAS),
        pay: Some(a(Q)),
    };
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), vec![op]),
            None,
            crate::tests::rev(U64(id))
        )),
        "ok"
    );
}

/// get_orders shows `rebased` and `rate`; a plain order shows neither.
#[test]
fn rebase_views() {
    let (c, id) = sell_order(Some(json!({"out": "1", "per": "2"})));
    let j = serde_json::to_value(c.get_orders()).unwrap();
    let o = j
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"].as_str().and_then(|x| x.parse::<u64>().ok()) == Some(id))
        .unwrap()
        .clone();
    assert_eq!(o["rate"], json!({"out": "1", "per": "2"}));
    assert!(o.get("rebased").is_none());
}

// ======================= A-07: the shared callback reserve rule =======================

/// A1: `on_nearrr_before` counts escrowed route fees out: liquid - escrow - the buy < RESERVE is a clean failed
/// swap (`reserve_refused`), never a deposit of escrowed NEAR. Red on the parent: the escrow is ignored.
#[test]
fn a07_nearrr_escrow() {
    let mut c = account_with(&[(NEARRR, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr))]);
    dev(T0 + 1);
    exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "nb", 2 * NEAR);
    let (m, v) = scheduled();
    cb(PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec()), BIG, T0 + 2);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_nearrr_before");
    // 1.2 N liquid, 0.2 N of it escrowed for a route's fee: the 1 N buy would spend escrow
    cb(ok_str(0), 1_200_000_000_000_000_000_000_000 + LOCKED, T0 + 3);
    escrow_add(NEAR / 5);
    deliver(&mut c, &m, &v);
    assert!(!sent(NEARRR, Some("buy")));
    assert_eq!(ev1("reserve_refused")["step"], "on_nearrr_before");
    assert_eq!(settled_used().as_deref(), Some("0"));
}

/// A2: `on_kelytra_registered` applies the same rule (red on the parent: only liquid >= need).
#[test]
fn a07_kelytra_escrow() {
    let mut c = account_with(&[(KELYTRA, DexKind::Kelytra)]);
    dev(T0 + 1);
    let t = crate::venues::CurveTrade {
        venue: a(KELYTRA),
        market: Some("0".into()),
        quote: None,
        amount: U128(NEAR / 10),
        min_out: U128(1_000),
        max_out: None,
        gas: U64(crate::venues::kelytra::SETUP_GAS * TGAS),
        setup: true,
    };
    exec(&mut c, vec![Op::CurveBuy(t)], "kb", 2 * NEAR);
    let (m, v) = scheduled();
    assert_eq!(m, "on_kelytra_registered");
    // 0.14 N liquid: covers the 0.1 N deposit, not RESERVE besides it
    cb(PromiseResult::Successful(vec![]), 140_000_000_000_000_000_000_000 + LOCKED, T0 + 2);
    deliver(&mut c, &m, &v);
    assert!(!sent("wrap.near", None), "no deposit");
    assert_eq!(ev1("reserve_refused")["step"], "on_kelytra_registered");
}

/// A3: a 1.6.0-shaped `on_chain_start` (its leg 1 attaching NEAR after the execute) applies the rule too.
#[test]
fn a07_chain_start() {
    let mut c = account_with(&[]);
    dev(T0 + 1);
    exec(&mut c, buy_ops(110), "o1", 2 * NEAR);
    let (_, v) = scheduled();
    let mut v = as_160(&v);
    let mut ch = chain_buy(RHEA, DCL);
    ch.leg1 = ChainLeg::PlachDepositNear {
        dex: a(PLACH),
        amount: U128(NEAR),
        msg: json!({"operations": [
            {"SwapSimple": {"dex_id": PLACH_PROGRAM_SEED, "message": "AQAAAA==", "asset_in": "near",
                "asset_out": format!("nep141:{Q}"), "amount": {"Amount": {"ExactIn": NEAR.to_string()}}, "constraint": "100"}},
            {"Withdraw": {"asset_id": format!("nep141:{Q}"), "amount": {"Full": {"at_least": "100"}}, "to": null, "rescue_address": null}}]})
        .to_string(),
        gas: U64(80 * TGAS),
    };
    v["st"]["chain"] = serde_json::to_value(&ch).unwrap();
    escrow_add(NEAR / 5);
    cb(ok_str(7), NEAR + NEAR / 10 + LOCKED, T0 + 2);
    deliver(&mut c, "on_chain_start", &v);
    assert!(!sent(PLACH, None));
    assert_eq!(ev1("reserve_refused")["step"], "on_chain_start");
}

// ======================= Plach as Chain leg 2 (C3) =======================

fn hop(ain: &str, aout: &str, pool: &str) -> PlachHop {
    PlachHop {
        dex_id: PLACH_PROGRAM_SEED.into(),
        message: pool.into(),
        asset_in: ain.into(),
        asset_out: aout.into(),
    }
}

fn plach_leg2(swaps: Vec<PlachHop>, min: u128) -> ChainLeg {
    ChainLeg::PlachSwap { dex: a(PLACH), swaps, min_out: U128(min), gas: U64(85 * TGAS) }
}

fn plach_chain(leg2: ChainLeg, min_final: u128) -> Chain {
    let mut ch = chain_buy(RHEA, DCL);
    ch.leg2 = leg2;
    ch.min_final = U128(min_final);
    ch
}

fn plan(ch: &Chain) -> Result<ChainPlan, &'static str> {
    let (m, w, r) = (me(), a("wrap.near"), a("fees.near"));
    let al = vec![
        Dex { id: a(RHEA), kind: DexKind::RheaClassic },
        Dex { id: a(DCL), kind: DexKind::RheaDcl },
        Dex { id: a(PLACH), kind: DexKind::Plach },
    ];
    let e = Env { me: &m, wrap: &w, allow: &al, referrer: &r, fee_bps: 100, now_ns: T0 };
    check_chain(&e, ch, false, None)
}

/// P1: the typed Plach leg 2: the body built (ExactIn(credited) first, OutputOfLastIn after, the last
/// constraint and a Withdraw Full{at_least} of the final asset to this account, no referrer) and read back by
/// the Plach parser; every refusal. Red on the parent: no `PlachSwap` (and Plach never a leg 2).
#[test]
fn plach_leg2_shape_and_refusals() {
    let q = format!("nep141:{Q}");
    let tear = "nep141:tear.intear.near";
    let tok = format!("nep141:{OUT}");
    let p = plan(&plach_chain(plach_leg2(vec![hop(&q, &tok, "8wAAAA==")], 50), 50)).unwrap();
    let l2 = p.l2.unwrap();
    assert_eq!((l2.dex.as_str(), l2.token_in.as_str(), l2.out.as_str(), l2.min_out), (PLACH, Q, OUT, 50));
    let body: Value = serde_json::from_str(&plach_leg_msg(
        &[hop(&q, tear, "AQAAAA=="), hop(tear, &tok, "+wAAAA==")],
        123,
        50,
    ))
    .unwrap();
    assert_eq!(
        body,
        json!({"operations": [
        {"SwapSimple": {"dex_id": PLACH_PROGRAM_SEED, "message": "AQAAAA==", "asset_in": q, "asset_out": tear,
            "amount": {"Amount": {"ExactIn": "123"}}, "constraint": null}},
        {"SwapSimple": {"dex_id": PLACH_PROGRAM_SEED, "message": "+wAAAA==", "asset_in": tear, "asset_out": tok,
            "amount": "OutputOfLastIn", "constraint": "50"}},
        {"Withdraw": {"asset_id": tok, "amount": {"Full": {"at_least": "50"}}, "to": null, "rescue_address": null}}]})
    );
    // two hops through TEAR (a TEAR-quoted LaunchV2 pool after a NEAR pool): accepted
    assert!(plan(&plach_chain(
        plach_leg2(vec![hop(&q, tear, "AQAAAA=="), hop(tear, &tok, "+wAAAA==")], 50),
        50
    ))
    .is_ok());
    let refuse =
        |leg2: ChainLeg, want: &str| assert_eq!(plan(&plach_chain(leg2, 50)).err(), Some(want), "{want}");
    refuse(plach_leg2(vec![], 50), "E_BAD_OP");
    refuse(plach_leg2(vec![hop(&q, &tok, "x"); 9], 50), "E_BAD_OP");
    refuse(plach_leg2(vec![hop(&q, &tok, "x")], 0), "E_BAD_OP");
    refuse(plach_leg2(vec![hop(&q, tear, "x"), hop(&q, &tok, "x")], 50), msg::E_BAD_MSG); // broken path
    refuse(plach_leg2(vec![hop(&q, &tok, &"x".repeat(65))], 50), msg::E_BAD_MSG);
    refuse(plach_leg2(vec![hop(&q, &tok, "")], 50), msg::E_BAD_MSG);
    let mut long = hop(&q, &tok, "x");
    long.dex_id = "p".repeat(65);
    refuse(plach_leg2(vec![long], 50), msg::E_BAD_MSG);
    refuse(plach_leg2(vec![hop(&format!("nep141:{}", me()), &tok, "x")], 50), "E_BAD_OP"); // the account itself
                                                                                           // 8 swaps (the sanity bound) accepted
    let mut eight: Vec<PlachHop> = (0..7)
        .map(|i| {
            hop(
                &if i == 0 { q.clone() } else { format!("nep141:t{i}.near") },
                &format!("nep141:t{}.near", i + 1),
                "x",
            )
        })
        .collect();
    eight.push(hop("nep141:t7.near", &tok, "x"));
    assert!(plan(&plach_chain(plach_leg2(eight, 50), 50)).is_ok(), "8 swaps");
    refuse(plach_leg2(vec![hop("near", &tok, "x")], 50), msg::E_BAD_MSG); // input not a NEP-141
    refuse(plach_leg2(vec![hop("nep141:usdc.near", &tok, "x")], 50), E_CHAIN_LEG); // input not Q
    refuse(plach_leg2(vec![hop(&q, &tok, "x")], 49), E_CHAIN_MIN); // below min_final
    refuse(plach_leg2(vec![hop(&q, "near", "x"), hop("near", &tok, "y")], 50), E_CHAIN_OVERLAP); // through wNEAR
    refuse(
        ChainLeg::PlachSwap {
            dex: a(DCL),
            swaps: vec![hop(&q, &tok, "x")],
            min_out: U128(50),
            gas: U64(85 * TGAS),
        },
        "E_BAD_DEX",
    );
    refuse(
        ChainLeg::PlachSwap {
            dex: a(PLACH),
            swaps: vec![hop(&q, &tok, "x")],
            min_out: U128(50),
            gas: U64(266 * TGAS),
        },
        "E_GAS",
    );
    refuse(
        ChainLeg::PlachSwap {
            dex: a(PLACH),
            swaps: vec![hop(&q, &tok, "x")],
            min_out: U128(50),
            gas: U64(19 * TGAS),
        },
        "E_GAS",
    );
    // never leg 1; never on the same DEX as leg 1
    let mut ch = plach_chain(plach_leg2(vec![hop(&q, &tok, "x")], 50), 50);
    ch.leg1 = plach_leg2(vec![hop("nep141:wrap.near", &q, "x")], 100);
    assert_eq!(plan(&ch).err(), Some(E_CHAIN_LEG));
}

/// P2 / P4 (unit half): a Chain buy with a Plach leg 2 dispatches leg 2 as `Q.ft_transfer_call` to Plach with the
/// body built for exactly `credited` (here capped at max_mid), and settles; a leg-2 venue program removed is held.
#[test]
fn plach_leg2_dispatch_and_settle() {
    let q = format!("nep141:{Q}");
    let tok = format!("nep141:{OUT}");
    let mut c = account_with(&[]);
    dev(T0 + 1);
    let ch = plach_chain(plach_leg2(vec![hop(&q, &tok, "8wAAAA==")], 50), 50);
    exec(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))], "pl", 2 * NEAR);
    let (_, v) = scheduled();
    let s = measured(&mut c, &v, ok_str(NEAR), 500, T0 + 3).expect("leg 2 sent");
    let rs = get_created_receipts();
    let r = rs.iter().find(|r| r.receiver_id == a(Q)).expect("leg 2 on Q");
    let args: Value = match &r.actions[0] {
        MockAction::FunctionCallWeight { method_name, args, attached_deposit, .. } => {
            assert_eq!(
                (method_name.as_slice(), attached_deposit.as_yoctonear()),
                (b"ft_transfer_call".as_slice(), 1)
            );
            serde_json::from_slice(args).unwrap()
        }
        x => panic!("{x:?}"),
    };
    assert_eq!((args["receiver_id"].as_str(), args["amount"].as_str()), (Some(PLACH), Some("110")));
    let body: Value = serde_json::from_str(args["msg"].as_str().unwrap()).unwrap();
    assert_eq!(body["operations"][0]["SwapSimple"]["amount"], json!({"Amount": {"ExactIn": "110"}}));
    assert_eq!(body["operations"][1]["Withdraw"]["amount"], json!({"Full": {"at_least": "50"}}));
    cb(ok_str(110), BIG, T0 + 4);
    c.on_chain_settled(st(&s.clone()));
    assert_eq!(events("route_done").len(), 1);
    // Plach refused (the token's resolve reports 0 used: the Q came back): held, never read as done
    let mut c = account_with(&[]);
    dev(T0 + 1);
    let ch = plach_chain(plach_leg2(vec![hop(&q, &tok, "8wAAAA==")], 50), 50);
    exec(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))], "pl2", 2 * NEAR);
    let (_, v) = scheduled();
    let s = measured(&mut c, &v, ok_str(NEAR), 105, T0 + 3).unwrap();
    cb(ok_str(0), BIG, T0 + 4);
    c.on_chain_settled(st(&s));
    assert_eq!(ev1("route_held")["reason"], "leg2_failed");
}

/// P5: NEAR -> TEAR -> token inside ONE Plach op (the shape Plach's own message allows for a TEAR- or
/// USDC-quoted LaunchV2 pool): accepted for a device execute and a 24/7 fire of a plain Plach order.
#[test]
fn plach_two_swap_single_op() {
    let tear = "nep141:tear.intear.near";
    let tok = format!("nep141:{OUT}");
    let m = json!({"operations": [
        {"SwapSimple": {"dex_id": PLACH_PROGRAM_SEED, "message": "AQAAAA==", "asset_in": "near", "asset_out": tear,
            "amount": {"Amount": {"ExactIn": NEAR.to_string()}}, "constraint": null}},
        {"SwapSimple": {"dex_id": PLACH_PROGRAM_SEED, "message": "+wAAAA==", "asset_in": tear, "asset_out": tok,
            "amount": "OutputOfLastIn", "constraint": "50"}},
        {"Withdraw": {"asset_id": tok, "amount": {"Full": {"at_least": "50"}}, "to": null, "rescue_address": null}}]})
    .to_string();
    let op = Op::PlachDepositNear { dex: a(PLACH), amount: U128(NEAR), msg: m, gas: U64(110 * TGAS) };
    let mut c = account_with(&[]);
    dev(T0 + 1);
    assert_eq!(outcome(|| exec(&mut c, vec![op.clone()], "t1", 2 * NEAR)), "ok");
    assert!(sent(PLACH, Some("deposit_near")));
    let mut c = account_with(&[]);
    let args = json!({"token_in": "wrap.near", "token_out": OUT, "amount_in": NEAR.to_string(), "min_out": "50",
        "trigger_meta": "{}", "expires_at_ns": (T0 + DAY).to_string(), "dexes": [PLACH]});
    assert_eq!(place(&mut c, args, T0 + 1), "ok");
    let id = last_id(&c);
    rel(T0 + 2);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), vec![op]),
            None,
            crate::tests::rev(U64(id))
        )),
        "ok"
    );
}

/// P6: the Plach venue's programs bind the built body (a program removed: E_PROGRAM_OFF at the execute).
#[test]
fn plach_leg2_programs() {
    let q = format!("nep141:{Q}");
    let tok = format!("nep141:{OUT}");
    let mut c = account_with(&[]);
    dev(T0 + 1);
    let mut h = hop(&q, &tok, "8wAAAA==");
    h.dex_id = "someone.near/xyk".into();
    let ch = plach_chain(plach_leg2(vec![h], 50), 50);
    // a program outside the seed is refused at the dispatch: WP6's P-02 pin, merged before this in WP0
    // (as saved, this WIP test said it passes, the pin not yet built); the seed's checked
    assert!(
        outcome(|| exec(&mut c, vec![Op::Chain(Box::new(ch))], "pp", 2 * NEAR)).starts_with("E_PROGRAM_OFF")
    );
    let ch = plach_chain(plach_leg2(vec![hop(&q, &tok, "8wAAAA==")], 50), 50);
    records(|r| {
        let h = env::sha256_array(PLACH_PROGRAM_SEED.as_bytes());
        assert!(r.px.get_or_insert_with(|| crate::platform::records::Px::empty(0)).remove_program(h));
    });
    dev(T0 + 2);
    assert!(
        outcome(|| exec(&mut c, vec![Op::Chain(Box::new(ch))], "pq", 2 * NEAR)).starts_with("E_PROGRAM_OFF")
    );
}

// ======================= the gas-fit table (§5.6, C3) =======================

/// G2-G5: every Chain shape with each leg at its family's ceiling fits the protocol's 1,000 TGas with execute's
/// overhead, the swap callback, a wrap, registrations and the tax gate; the overhead is its callbacks' budgets (86 at
/// the CTO's 25 Nov 13:38Z budgets, past 1.6.0's 80, yet every 1.6.0 Chain's legs still fit MAX_CHAIN_GAS); a
/// leg's family ceiling binds in a Chain (1.6.0 compiled the default caps: a DCL leg at 250 was refused); the
/// leg-2 floor's ceiling is the largest family ceiling.
#[test]
#[allow(clippy::assertions_on_constants)]
fn gas_fit_table() {
    // 2 views + on_chain_measured's and on_chain_settled's budgets (19, 27) + 6 action fees
    assert_eq!(CHAIN_OVERHEAD_TGAS, 86, "overhead {CHAIN_OVERHEAD_TGAS}");
    // 1.6.0's widest Chain's legs (265 less its 80 overhead) with this overhead
    assert!(265 - 80 + CHAIN_OVERHEAD_TGAS <= MAX_CHAIN_GAS);
    // execute keeps GAS_OVERHEAD 26 (Phase 3 re-pin; 28 at W24; 19 at WP5b Q-E: 949; 15 before: 961)
    let own = crate::policy::GAS_OVERHEAD / TGAS;
    assert_eq!((own, MAX_CHAIN_GAS), (26, 1_000 - 26 - 23 - 2 * 5), "at GAS_CALLBACK 23");
    assert_eq!(MAX_CHAIN_GAS, 941);
    let ceil = |k| u64::from(gas_bounds(k).ceiling);
    let families = [DexKind::RheaClassic, DexKind::RheaDcl, DexKind::Plach, DexKind::ShardsToken];
    let mut worst = 0;
    for l1 in families {
        for l2 in families {
            // + a wrap (3), two registrations (10 each), the tax gate (25) and execute's per-op fees
            let total = ceil(l1)
                + ceil(l2)
                + CHAIN_OVERHEAD_TGAS
                + 3
                + 2 * 10
                + venues::tax::GATE_CHAIN_EXTRA_TGAS
                + 4 * 5;
            assert!(
                total + own + crate::GAS_CALLBACK + GAS_ACTION <= MAX_TX_GAS_TGAS,
                "{l1:?} + {l2:?}: {total}"
            );
            worst = worst.max(total);
        }
    }
    println!(
        "gas-fit: worst Chain shape {worst} TGas (+{own} execute, +{} swap callback) of {MAX_TX_GAS_TGAS}",
        crate::GAS_CALLBACK + GAS_ACTION
    );
    assert_eq!(LEG2_MIN_CEILING, 265);
    // a DCL leg 2 at its 250 ceiling: the Chain accepts it (the venue's setting binds at the dispatch)
    let mut ch = chain_buy(RHEA, DCL);
    if let ChainLeg::FtTransferCall { gas, .. } = &mut ch.leg2 {
        *gas = U64(250 * TGAS);
    }
    assert!(plan(&ch).is_ok());
    // a Shards-Q buy leg 2 at the family's 250 ceiling (1.6.0: 150)
    let (m, w, r) = (me(), a("wrap.near"), a("fees.near"));
    let al = vec![
        Dex { id: a(RHEA), kind: DexKind::RheaClassic },
        Dex { id: a(SHARDS_F), kind: DexKind::ShardsToken },
    ];
    let e = Env { me: &m, wrap: &w, allow: &al, referrer: &r, fee_bps: 100, now_ns: T0 };
    let mut sh = chain_buy(RHEA, DCL);
    sh.leg2 =
        ChainLeg::ShardsBuy { token: a(SHARDS_T), amount: U128(0), min_out: U128(50), gas: U64(250 * TGAS) };
    assert!(check_chain(&e, &sh, false, None).is_ok());
    let mut c = account_with(&[]);
    dev(T0 + 1);
    assert_eq!(
        outcome(|| exec(
            &mut c,
            vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch.clone()))],
            "g1",
            2 * NEAR
        )),
        "E_GAS",
        "the default setting (150) binds"
    );
    // X-20: a tax-gated Chain buy with a wrap fits (1.6.0: 283 + 8 > 285)
    let gated = 80 + 80 + CHAIN_OVERHEAD_TGAS + venues::tax::GATE_CHAIN_EXTRA_TGAS + 3;
    assert!(gated <= MAX_CHAIN_GAS);
    // 1.6.0's widest accepted Chain (265 at 300 TGas) still fits
    assert!(265 <= MAX_CHAIN_GAS);
}

/// D10 (unit half): the lean callbacks' budgets pay loading at `WASM_MAX_BYTES` + the measured burn + the
/// margin (the sandbox asserts each burn stays below its BURN_*).
#[test]
fn budgets_cover_loading() {
    let load = 35_445_963 + 1_089_295 * crate::WASM_MAX_BYTES;
    for (g, burn) in
        [(GAS_CHAIN_MEASURED_CB, BURN_CHAIN_MEASURED_CB), (GAS_CHAIN_SETTLED_CB, BURN_CHAIN_SETTLED_CB)]
    {
        assert_eq!(g, load + burn + crate::CB_MARGIN);
    }
    // what a dispatch attaches covers what it schedules
    assert_eq!(
        measured_gas(80),
        GAS_CHAIN_MEASURED_CB.div_ceil(TGAS) + 80 + GAS_CHAIN_SETTLED_CB.div_ceil(TGAS) + 10
    );
}

/// R33: a Chain buy order whose leg 2 is a Q-quoted curve buy (Umbra, quoted in Q) is rebased onto a plain
/// `CurveBuy` order (Q -> the coin, dexes [the coin]), which the relayer fires as the typed curve op.
#[test]
fn rebase_curve_leg2() {
    const COIN: &str = "apple.umbrafun.near";
    let mut c = account_with(&[("umbrafun.near", DexKind::TokenCurve(crate::venues::TokenPad::Umbra))]);
    assert_eq!(
        place(&mut c, order_args("wrap.near", COIN, NEAR, 50, via_json(RHEA, COIN, 100, 110)), T0 + 1),
        "ok"
    );
    let id = last_id(&c);
    let trade = |amount: u128| crate::venues::CurveTrade {
        venue: a(COIN),
        market: None,
        quote: Some(a(Q)),
        amount: U128(amount),
        min_out: U128(50),
        max_out: None,
        gas: U64(80 * TGAS),
        setup: false,
    };
    let mut ch = chain_buy(RHEA, DCL);
    ch.leg2 = ChainLeg::CurveBuy(trade(0));
    let v =
        fire(&mut c, id, vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))], true, T0 + 2);
    let s = measured(&mut c, &v, ok_str(NEAR), 105, T0 + 3).unwrap();
    settled2(&mut c, &s, PromiseResult::Failed, T0 + 4);
    let o = order(&c, id).expect("rebased");
    assert_eq!(
        (o.order.token_in.as_str(), o.order.dexes.clone(), o.order.amount_in.0),
        (Q, vec![a(COIN)], 105)
    );
    rel(T0 + 5);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), vec![Op::CurveBuy(trade(105))]),
            None,
            crate::tests::rev(U64(id))
        )),
        "ok"
    );
    assert!(order(&c, id).unwrap().order.pending);
}

// ======================= C70-85: a Chain registers Q and its output =======================

fn sd(t: &str) -> Op {
    Op::StorageDeposit { token: a(t), amount: U128(1_250_000_000_000_000_000_000) }
}

/// The buy Chain (Q on Rhea classic, then OUT on DCL, both legs at 80 TGas).
fn dex_buy() -> Op {
    Op::Chain(Box::new(chain_buy(RHEA, DCL)))
}

/// C70-85 rule 2, device: an execute holding a Chain carries a StorageDeposit of Q and of the Chain's final
/// output when that is not wNEAR; missing either is `E_OUTPUT_STORAGE`, found before any promise. Red on
/// 9c152d720: every one of them dispatches.
#[test]
fn c70_85_device_chain_registers_q_and_its_output() {
    let nd = || Op::NearDeposit { amount: U128(NEAR) };
    let ch = dex_buy;
    for (i, (what, ops)) in [
        ("neither", vec![nd(), ch()]),
        ("no output", vec![nd(), sd(Q), ch()]),
        ("no Q", vec![nd(), sd(OUT), ch()]),
        ("wNEAR is not the output", vec![nd(), sd(Q), sd("wrap.near"), ch()]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut c = account_with(&[]);
        dev(T0 + 1);
        assert_eq!(
            outcome(|| exec_raw(&mut c, ops, &format!("x{i}"), 2 * NEAR)),
            "E_OUTPUT_STORAGE",
            "{what}"
        );
        assert!(get_created_receipts().is_empty(), "{what}: no promise");
    }
    let mut c = account_with(&[]);
    dev(T0 + 1);
    assert_eq!(outcome(|| exec(&mut c, vec![nd(), sd(OUT), sd(Q), ch()], "ok1", 2 * NEAR)), "ok");
    assert_eq!(scheduled().0, "on_chain_measured");
}

/// C70-85 rule 2: a Chain sell paying NEAR has wNEAR as its final output, so it needs Q's deposit only (device
/// and relayer); without it, `E_OUTPUT_STORAGE`.
#[test]
fn c70_85_chain_sell_to_near_needs_q_only() {
    let mut c = account_with(&[]);
    dev(T0 + 1);
    assert_eq!(outcome(|| exec_raw(&mut c, sell_ops(100, 200, 50), "s0", 2 * NEAR)), "E_OUTPUT_STORAGE");
    assert!(get_created_receipts().is_empty());
    dev(T0 + 2);
    let mut ops = vec![sd(Q)];
    ops.extend(sell_ops(100, 200, 50));
    assert_eq!(outcome(|| exec(&mut c, ops.clone(), "s1", 2 * NEAR)), "ok");
    let (mut c, id) = sell_order(None);
    rel(T0 + 2);
    assert_eq!(
        outcome(|| c.execute_order(U64(id), sell_ops(100, 200, 50), None, crate::tests::rev(U64(id)))),
        "E_OUTPUT_STORAGE"
    );
    assert!(get_created_receipts().is_empty());
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, ops, true, T0 + 2);
    assert_eq!(st(&v).chain.q, a(Q));
}

/// C70-85 rule 2, relayer: a Chain order's fire carries Q's deposit and its token_out's; missing either is
/// `E_OUTPUT_STORAGE` before any promise.
#[test]
fn c70_85_relayer_chain_registers_q_and_its_output() {
    let nd = || Op::NearDeposit { amount: U128(NEAR) };
    let ch = dex_buy;
    for (what, ops) in [("no output", vec![nd(), sd(Q), ch()]), ("no Q", vec![nd(), sd(OUT), ch()])] {
        let (mut c, id) = buy_order();
        rel(T0 + 2);
        assert_eq!(
            outcome(|| c.execute_order(U64(id), ops, None, crate::tests::rev(U64(id)))),
            "E_OUTPUT_STORAGE",
            "{what}"
        );
        assert!(get_created_receipts().is_empty(), "{what}: no promise");
    }
    let (mut c, id) = buy_order();
    let v = fire(&mut c, id, vec![nd(), sd(Q), sd(OUT), ch()], true, T0 + 2);
    assert_eq!(st(&v).chain.q, a(Q));
}

/// C70-85 rule 5: a Chain's two required deposits (Q, its output) never count toward MAX_OPS (4): 4 counted ops
/// and both deposits dispatch (6 ops); 5 counted ops are still `E_GAS`. Red on 9c152d720: the 6-op execute is
/// `E_GAS`.
#[test]
fn c70_85_chain_required_deposits_not_counted_toward_max_ops() {
    let lean = dex_buy;
    let half = || Op::NearDeposit { amount: U128(NEAR / 2) };
    let reg = Op::PlachRegisterAssets { dex: a(PLACH), asset_ids: vec!["near".into()] };
    let mut c = account_with(&[]);
    dev(T0 + 1);
    let five = vec![half(), half(), sd("wrap.near"), reg, sd(Q), sd(OUT), lean()];
    assert_eq!(outcome(|| exec(&mut c, five, "m5", 2 * NEAR)), "E_GAS");
    dev(T0 + 2);
    let four = vec![half(), half(), sd("wrap.near"), sd(Q), sd(OUT), lean()];
    assert_eq!(outcome(|| exec(&mut c, four, "m4", 2 * NEAR)), "ok");
    assert_eq!(scheduled().0, "on_chain_measured");
}

/// C70-85 (lead, 6 Nov): the DEX Chain at its real legs, 80 TGas each (packages/trade/src/chain.ts
/// CHAIN_DEX_LEG_GAS), with NearDeposit, StorageDeposit Q and StorageDeposit of its output, as `run` budgets it:
/// NearDeposit 3 + 5, each deposit 10 + 5, the Chain 80 + 80 + CHAIN_OVERHEAD_TGAS (86) + 5 and the swap's
/// callback GAS_CALLBACK (22) + 5: 316 TGas of ops (CTO 25 Nov 13:38Z; 288 at 66 and 14, 282 before GAS_CALLBACK 10 ->
/// 14, 286 before WP5b Q-E raised on_chain_settled's budget). check_gas keeps GAS_OVERHEAD (28, W24; 19 at WP5b Q-E: 335;
/// 15 before) for execute itself, so the shape needs 344 TGas prepaid (335 at 19, 307 before): 343 is E_GAS before any
/// promise; 344 passes check_gas and dispatches (at 307 the mocked VM ran out on its own host costs there; at 335 the raised
/// GAS_CALLBACK it reserves leaves the mock room; on chain execute burns about 8 TGas: tests/tests/v170_chains.rs
/// `c70_85_relayer_dex_chain_80_80_at_its_need` fills a relayer fire of this shape at its need). A 1.7.0 Chain is sized on the transaction's 1,000 TGas (8 Nov ruling),
/// not on 300.
#[test]
fn c70_85_dex_chain_80_80_with_both_deposits_needs_its_run() {
    use crate::{GAS_CALLBACK, GAS_NEAR_DEPOSIT, GAS_PER_ACTION, GAS_STORAGE_DEPOSIT};
    let need = GAS_NEAR_DEPOSIT
        + GAS_PER_ACTION
        + 2 * (GAS_STORAGE_DEPOSIT + GAS_PER_ACTION)
        + 80
        + 80
        + CHAIN_OVERHEAD_TGAS
        + GAS_PER_ACTION
        + GAS_CALLBACK
        + GAS_PER_ACTION;
    assert_eq!((CHAIN_OVERHEAD_TGAS, need), (86, 317));
    let own = crate::policy::GAS_OVERHEAD / TGAS;
    assert_eq!(need + own, 343);
    let ch = chain_buy(RHEA, DCL);
    for (prepaid, want) in [(need + own - 1, "E_GAS"), (need + own, "ok"), (1_000, "ok")] {
        let mut c = account_with(&[]);
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(BIG))
            .block_timestamp(T0 + 1)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(prepaid))
            .build());
        let ops =
            vec![Op::NearDeposit { amount: U128(NEAR) }, sd(Q), sd(OUT), Op::Chain(Box::new(ch.clone()))];
        assert_eq!(outcome(|| exec_raw(&mut c, ops, "g80", 2 * NEAR)), want, "{prepaid} TGas prepaid");
    }
    assert_eq!(scheduled().0, "on_chain_measured");
}

/// C70-86 Nira pin (CTO): a relayer fire of a Chain order NEAR -> Q (Rhea classic) -> a Nira position (leg 2 a
/// Q-quoted Nira `CurveBuy`) carries Q's StorageDeposit and none for the position (the curve keeps it; there is no
/// NEP-141 to register on): the contract dispatches it, leg 2 goes to the curve as `Q.ft_transfer_call{buy}`, the
/// settle fills the order, and no step sends an `ft_transfer` or a `storage_deposit` of the position. The sandbox
/// harness has only a NEAR-pair Nira launch, so this shape is unit-only (contracts/tests/tests/venues_factory.rs
/// `wp0_nira_relayer_setup_fires` is the relayer NEAR buy on the real curve).
#[test]
fn c70_86_nira_pin_relayer_chain_nira_leg2_needs_no_output_deposit() {
    use crate::venues::{CurveTrade, FactoryPad};
    const LAUNCH: &str = "tst-1";
    let pos = format!("{LAUNCH}.{NIRA}");
    let mut c = account_with(&[(NIRA, DexKind::FactoryCurve(FactoryPad::Nira))]);
    assert_eq!(
        place(&mut c, order_args("wrap.near", &pos, NEAR, 50, via_json(RHEA, NIRA, 100, 110)), T0 + 1),
        "ok"
    );
    let id = last_id(&c);
    let mut ch = chain_buy(RHEA, DCL);
    ch.leg2 = ChainLeg::CurveBuy(CurveTrade {
        venue: a(NIRA),
        market: Some(LAUNCH.into()),
        quote: Some(a(Q)),
        amount: U128(0),
        min_out: U128(50),
        max_out: None,
        gas: U64(80 * TGAS),
        setup: false,
    });
    // no ft_transfer to the account and no registration of the position, in every step
    let clean = |step: &str| {
        for r in get_created_receipts() {
            for x in &r.actions {
                if let MockAction::FunctionCallWeight { method_name, args, .. } = x {
                    let m = String::from_utf8_lossy(method_name).to_string();
                    let v: Value = serde_json::from_slice(args).unwrap_or(Value::Null);
                    assert!(
                        !(m == "ft_transfer" && v["receiver_id"] == me().as_str()),
                        "{step}: ft_transfer to me"
                    );
                    assert!(
                        !(m == "storage_deposit" && r.receiver_id.as_str() == pos),
                        "{step}: position registered"
                    );
                }
            }
        }
    };
    rel(T0 + 2);
    let ops = vec![Op::NearDeposit { amount: U128(NEAR) }, sd(Q), Op::Chain(Box::new(ch))];
    assert_eq!(outcome(|| c.execute_order(U64(id), ops, None, crate::tests::rev(U64(id)))), "ok");
    clean("fire");
    let (m, v) = scheduled();
    assert_eq!(m, "on_chain_measured");
    let s = measured(&mut c, &v, ok_str(NEAR), 105, T0 + 3).expect("leg 2 sent");
    clean("leg 2");
    assert!(sent(Q, Some("ft_transfer_call")), "leg 2: Q.ft_transfer_call to the curve");
    settled2(&mut c, &s, ok_str(105), T0 + 4);
    clean("settle");
    assert_eq!(ev1("order_filled")["order_id"], id.to_string(), "the order filled");
    assert!(order(&c, id).is_none(), "consumed");
}

// ======================= C70-58: the marks end at the settle =======================

/// C70-58 (T8): a Chain holds the doors through both legs, its Q lock with it, and every way it ends ends the mark: a
/// fill (`on_chain_settled`), leg 1 failed (`chain_failed`), held below the mid bound (`chain_held`), leg 2 failed.
/// Red at bd70765ce: in flight for 300 blocks after any of them.
#[test]
fn c70_58_a_chain_ends_at_its_settle() {
    let inflight = crate::upgrade::in_flight;
    // a fill
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    assert!(inflight());
    let n = measured(&mut c, &v, ok_str(1_000), 500, T0 + 3).expect("leg 2");
    assert!(inflight(), "leg 2 is out");
    settled2(&mut c, &n, ok_str(500), T0 + 4);
    assert!(!inflight(), "the fill ended it");
    // leg 1 failed
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    assert!(measured(&mut c, &v, PromiseResult::Failed, 0, T0 + 3).is_none());
    assert!(!inflight(), "chain_failed ended it");
    // held below the mid bound
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    assert!(measured(&mut c, &v, ok_str(1_000), 50, T0 + 3).is_none());
    assert!(!inflight(), "chain_held ended it");
    // leg 2 failed: held
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    let n = measured(&mut c, &v, ok_str(1_000), 500, T0 + 3).expect("leg 2");
    settled2(&mut c, &n, PromiseResult::Failed, T0 + 4);
    assert!(!inflight(), "leg 2's failure ended it");
}

/// C70-58: a Chain that has lost its Q lock (expired, or the owner released a dead holder's) never sends Q: leg 2 stays
/// unsent and Q is held for the route. A holder's callback landing late can't move the token.
/// Red at bd70765ce: leg 2 is sent.
#[test]
fn c70_58_a_chain_without_its_lock_never_sends_q() {
    let (mut c, id) = sell_order(None);
    let v = fire(&mut c, id, sell_ops(100, 150, 50), true, T0 + 2);
    assert!(c.get_q_lock(a(Q)).is_some());
    // the lock lost (what an expiry or a release leaves)
    near_sdk::env::storage_remove(&[crate::chain::store::K_LOCK, Q.as_bytes()].concat());
    assert!(c.get_q_lock(a(Q)).is_none());
    assert!(measured(&mut c, &v, ok_str(1_000), 500, T0 + 3).is_none(), "leg 2 not sent");
    assert_eq!(ev1("route_held")["reason"], "lock_lost");
    assert!(!crate::upgrade::in_flight(), "and it ended");
}
