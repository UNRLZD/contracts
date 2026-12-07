//! v1.7 (C70-40, partner-api.md P4): the builder fee on top. `builder: {b, f}` (f in tenths of a basis point) on
//! `execute` / `place_order`, the owner's approval door (`owner_approve_builder`, the signed `approve_builder`,
//! factory 1.4.0's `create_account` through `init`), the two limits (`builder_max_fee`, `max_builders`), and the
//! builder's charge on every execute-path settle shape by our fee's own rule. Red at bd70765ce: none of this
//! exists there (the module doesn't compile; the sandbox rows in tests/tests/v170_builder.rs are the behavioural
//! red against the 1.7.0 base wasm).
use super::*;
use crate::builder::{self as bd, Builder, SettleBuilder};
use crate::platform::model::{LIMITS, L_BUILDER_MAX_FEE, L_MAX_BUILDERS, N_LIMITS};
use near_sdk::serde_json::{json, Value};

const B: &str = "partner.near";
/// 95 N: the min_out of the sells below.
const MIN: u128 = 95 * NEAR;

/// A context whose raw arguments are `input` (what `builder::from_input` / `init_from_input` read).
fn with_input(pred: &str, deposit: u128, balance: u128, now: u64, input: Value) {
    let mut vc = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(balance))
        .block_timestamp(now)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build();
    vc.input = input.to_string().into_bytes().into();
    testing_env!(vc);
}

fn approve(c: &mut TradingAccount, b: &str, max_fee: u32) {
    ctx("owner.near", 1, 10 * NEAR, T0);
    c.owner_approve_builder(a(b), max_fee);
}

fn approved(max_fee: u32) -> TradingAccount {
    let mut c = new_account();
    approve(&mut c, B, max_fee);
    c
}

/// A device execute carrying `builder: {b: B, f}`.
fn exec_b(c: &mut TradingAccount, ops: Vec<Op>, id: &str, max_in: u128, balance: u128, f: u32) {
    with_input(me().as_str(), 0, balance, T0 + 1, json!({"builder": {"b": B, "f": f}}));
    exec(c, ops, id, max_in);
}

/// The args and TGas of the first scheduled call to `method`.
fn scheduled(method: &str) -> (Value, u64) {
    get_created_receipts()
        .iter()
        .flat_map(|r| r.actions.iter())
        .find_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, prepaid_gas, .. }
                if method_name == method.as_bytes() =>
            {
                Some((near_sdk::serde_json::from_slice(args).unwrap(), prepaid_gas.as_gas()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {method} in {:?}", get_created_receipts()))
}

fn fee_cb(method: &str) -> ((crate::SettleArgs, U128, U128, U128, Option<U128>), u64) {
    get_created_receipts()
        .iter()
        .flat_map(|r| r.actions.iter())
        .find_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, prepaid_gas, .. }
                if method_name == method.as_bytes() =>
            {
                Some((near_sdk::borsh::from_slice(args).unwrap(), prepaid_gas.as_gas()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {method} in {:?}", get_created_receipts()))
}

fn cb_env(balance: u128, prepaid_tgas: u64, results: Vec<PromiseResult>) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .storage_usage(STORAGE_BYTES)
            .account_balance(NearToken::from_yoctonear(balance))
            .block_timestamp(T0 + 5)
            .prepaid_gas(Gas::from_tgas(prepaid_tgas))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results,
    );
}

/// Runs `on_swap_settled` with the args `run` scheduled (the builder's included).
fn swap_settled(c: &mut TradingAccount, v: &Value) {
    let s = |k: &str| v[k].as_str().map(String::from);
    let u = |k: &str| s(k).map(|x| U128(x.parse().unwrap()));
    let n = |k: &str| s(k).map(|x| U64(x.parse().unwrap()));
    c.on_swap_settled(
        s("client_order_id").unwrap(),
        u("amount").unwrap(),
        u("counted").unwrap(),
        u("fee").unwrap(),
        n("day_start").unwrap(),
        n("order_id"),
        n("relayer_week"),
        u("relayer_counted"),
        s("proof"),
        u("relayer_gas"),
        v["native_trade"].as_bool(),
        v["no_reduce"].as_bool(),
        u("wrapped"),
        v["wrap_separate"].as_bool(),
        near_sdk::serde_json::from_value(v["fee_hop"].clone()).unwrap(),
        n("fire_gas"),
        n("mark"),
        near_sdk::serde_json::from_value(v["builder"].clone()).unwrap(),
    );
}

fn paid_to(who: &str) -> u128 {
    get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a(who))
        .flat_map(|r| r.actions.iter())
        .map(|x| match x {
            MockAction::Transfer { deposit, .. } => deposit.as_yoctonear(),
            _ => 0,
        })
        .sum()
}

fn log_of(event: &str) -> String {
    get_logs().into_iter().find(|l| l.contains(&format!(r#""event":"{event}""#))).unwrap_or_default()
}

/// A settle's args with the builder's reserve `bfee` at `f` (a callback test's input).
fn sa(amount: u128, counted: u128, fee: u128, f: u32, bfee: u128, proof: &str) -> SettleArgs {
    SettleArgs {
        client_order_id: "c1".into(),
        amount: U128(amount),
        counted: U128(counted),
        fee: U128(fee),
        day_start: U64(D0),
        order_id: None,
        relayer_week: None,
        relayer_counted: None,
        proof: Some(proof.into()),
        relayer_gas: None,
        fee_bps: None,
        native_trade: None,
        no_reduce: None,
        wrapped: None,
        wrap_separate: None,
        fee_hop: None,
        fire_gas: None,
        mark: None,
        builder: (bfee > 0).then(|| SettleBuilder { b: a(B), f, fee: U128(bfee) }),
        unwrap_out: None,
        route: None,
        auto_unwrap: None,
    }
}

// ======================= the limits =======================

/// The two rows are appended: every earlier index (and the factory's mirror, tests_v140) stays.
#[test]
fn limit_indices_pinned() {
    assert_eq!((L_BUILDER_MAX_FEE, L_MAX_BUILDERS, N_LIMITS), (13, 14, 15));
    let names: Vec<&str> = LIMITS.iter().map(|l| l.name).collect();
    assert_eq!(
        names,
        [
            "max_open_orders",
            "retired_max_order_ttl_days",
            "max_trigger_meta",
            "max_listed_routes",
            "sweep_batch",
            "max_unproven_reopens",
            "order_fires_per_day",
            "max_automation_allowance",
            "gas_key_nonces",
            "retired_max_gas_fund",
            "max_quote_deadline_h",
            "cont_noop_per_day",
            "side_deposits_per_target",
            "builder_max_fee",
            "max_builders",
        ]
    );
    let l = &LIMITS[L_BUILDER_MAX_FEE];
    assert_eq!((l.default, l.floor, l.ceiling, l.live), (1_000, 0, 1_000, true));
    let l = &LIMITS[L_MAX_BUILDERS];
    assert_eq!((l.default, l.floor, l.ceiling, l.live), (10, 10, 64, false));
    assert_eq!(u128::from(bd::MAX_BUILDER_FEE), LIMITS[L_BUILDER_MAX_FEE].ceiling);
}

// ======================= the approval door =======================

#[test]
fn approve_door_roles_and_bounds() {
    let mut c = new_account();
    // a device key (predecessor = the account itself), a stranger, the owner without 1 yocto
    ctx(me().as_str(), 1, 10 * NEAR, T0);
    let mut c1 = c;
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c1.owner_approve_builder(a(B), 10))), "E_NOT_OWNER");
    ctx("stranger.near", 1, 10 * NEAR, T0);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c1.owner_approve_builder(a(B), 10))), "E_NOT_OWNER");
    ctx("owner.near", 0, 10 * NEAR, T0);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c1.owner_approve_builder(a(B), 10))), "E_ONE_YOCTO");
    c = c1;
    assert!(c.get_builders().is_empty());
    // the account itself, past 1%
    ctx("owner.near", 1, 10 * NEAR, T0);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.owner_approve_builder(me(), 10))), bd::E_BUILDER);
    ctx("owner.near", 1, 10 * NEAR, T0);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.owner_approve_builder(a(B), 1_001))),
        bd::E_BUILDER_FEE
    );
    // approve, raise to the ceiling, lower, revoke
    approve(&mut c, B, 300);
    assert_eq!(
        log_of("builder_approved"),
        r#"EVENT_JSON:{"standard":"nttrade","version":"1","event":"builder_approved","data":{"builder":"partner.near","max_fee":300,"old_max_fee":0}}"#
    );
    assert_eq!(c.max_builder_fee(a(B)), 300);
    approve(&mut c, B, 1_000);
    assert_eq!(c.max_builder_fee(a(B)), 1_000);
    approve(&mut c, B, 5);
    assert_eq!(c.get_builders(), vec![bd::BuilderApproval { builder: a(B), max_fee: 5 }]);
    approve(&mut c, B, 0);
    assert!(log_of("builder_approved").contains(r#""max_fee":0,"old_max_fee":5"#));
    assert!(c.get_builders().is_empty());
    assert_eq!(c.max_builder_fee(a(B)), 0);
    assert!(env::storage_read(b"bd").is_none(), "the empty record is removed");
    // a revoke of a builder never approved is not refused
    approve(&mut c, "never.near", 0);
}

/// `max_builders` (10): the 11th is refused, a change or a revoke at 10 never is.
#[test]
fn approve_door_count_bound() {
    let mut c = new_account();
    for i in 0..10 {
        approve(&mut c, &format!("b{i}.near"), 100 + i);
    }
    ctx("owner.near", 1, 10 * NEAR, T0);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.owner_approve_builder(a("b10.near"), 10))),
        bd::E_BUILDERS_FULL
    );
    approve(&mut c, "b3.near", 7);
    approve(&mut c, "b0.near", 0);
    approve(&mut c, "b10.near", 10);
    let got: Vec<(String, u32)> =
        c.get_builders().into_iter().map(|x| (x.builder.to_string(), x.max_fee)).collect();
    assert_eq!(got.len(), 10);
    assert_eq!(got[2], ("b3.near".into(), 7));
    assert_eq!(got[9], ("b10.near".into(), 10));
}

/// B5b (CTO, 27 Nov 10:52Z): a new approval's storage leaves RESERVE of free liquid NEAR, escrowed route fees out:
/// with 0.01 N of slack over RESERVE the owner's approval is refused E_RESERVE while 0.01 N sits in escrow, and
/// lands once it is gone (another builder: the mocked VM keeps the refused call's write). Red before:
/// `approve_builder_door` read `liquid_balance()` alone.
#[test]
fn b5b_a_new_approval_keeps_escrow() {
    let mut c = new_account();
    let bal = u128::from(STORAGE_BYTES) * env::storage_byte_cost().as_yoctonear() + RESERVE + NEAR / 100;
    crate::chain::escrow_add(NEAR / 100);
    ctx("owner.near", 1, bal, T0);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.owner_approve_builder(a(B), 10))), "E_RESERVE");
    crate::chain::escrow_sub(NEAR / 100);
    ctx("owner.near", 1, bal, T0 + 1);
    c.owner_approve_builder(a("other.near"), 10);
    assert_eq!(c.max_builder_fee(a("other.near")), 10);
}

/// The effective rate is the lowest of the request, the approval and the live limit.
#[test]
fn effective_is_the_lowest() {
    let _c = approved(300);
    let req = Builder { b: a(B), f: 1_000 };
    assert_eq!(bd::effective(&req, 1_000), Some(Builder { b: a(B), f: 300 }));
    assert_eq!(bd::effective(&Builder { b: a(B), f: 40 }, 1_000).map(|b| b.f), Some(40));
    assert_eq!(bd::effective(&req, 200).map(|b| b.f), Some(200));
    assert_eq!(bd::effective(&req, 0), None, "a restriction to 0 switches builders off");
    assert_eq!(bd::effective(&Builder { b: a("other.near"), f: 10 }, 1_000), None, "not approved");
}

// ======================= the trade argument =======================

#[test]
fn malformed_builder_argument_refused() {
    let cases = [
        (json!({"builder": {"b": B}}), bd::E_BUILDER),
        (json!({"builder": {"b": B, "f": 5, "x": 1}}), bd::E_BUILDER),
        (json!({"builder": {"b": me().to_string(), "f": 5}}), bd::E_BUILDER),
        (json!({"builder": {"b": B, "f": 1_001}}), bd::E_BUILDER_FEE),
        (json!({"builder": {"b": B, "f": -1}}), bd::E_BUILDER),
    ];
    for (input, want) in cases {
        let mut c = approved(1_000);
        with_input(me().as_str(), 0, 10 * NEAR, T0 + 1, input.clone());
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| exec(&mut c, buy(NEAR), "o1", 2 * NEAR))),
            want,
            "{input}"
        );
    }
    // absent, null and f 0: no builder (the trade runs, 1.6.0's settle args)
    for input in [json!({}), json!({"builder": null}), json!({"builder": {"b": B, "f": 0}})] {
        let mut c = approved(1_000);
        with_input(me().as_str(), 0, 10 * NEAR, T0 + 1, input);
        exec(&mut c, buy(NEAR), "o1", 2 * NEAR);
        assert!(scheduled("on_swap_settled").0.get("builder").is_none());
    }
}

/// A buy: the builder's fee is `f` of the same base as ours (the NEAR in), counted as spend, reserved, logged in
/// `execute`, carried in the settle args, its transfer's TGas on the settle callback; the settle pays it pro rata
/// on what the swap used (all, half, nothing).
#[test]
fn buy_reserves_and_charges_the_builder_on_our_base() {
    let bfee = NEAR * 500 / 100_000;
    let our = NEAR / 100;
    for (result, used) in [(ok_json(NEAR), NEAR), (ok_json(NEAR / 2), NEAR / 2), (PromiseResult::Failed, 0)] {
        let mut c = approved(1_000);
        exec_b(&mut c, buy(NEAR), "o1", 2 * NEAR, 10 * NEAR, 500);
        assert_eq!(c.get_day().spent_yocto.0, NEAR + our + bfee);
        assert!(log_of("execute").ends_with(&format!(
            r#""fee":"{our}","gas_spend":"{}","builder":"partner.near","builder_fee":"{bfee}"}}}}"#,
            (300 * TGAS) as u128 * GAS_PRICE_BOUND
        )));
        let (v, g) = scheduled("on_swap_settled");
        assert_eq!(v["builder"], json!({"b": B, "f": 500, "fee": bfee.to_string()}));
        assert_eq!(v["fee"], our.to_string(), "ours unchanged");
        assert_eq!(g, (GAS_CALLBACK + bd::GAS_BUILDER) * TGAS + crate::unwrap::U1_GAS);
        cb_env(10 * NEAR, 20, vec![result]);
        swap_settled(&mut c, &v);
        let pro = |x: u128| crate::policy::mul_div(x, used, NEAR);
        assert_eq!(paid_to("fees.near"), pro(our));
        assert_eq!(paid_to(B), pro(bfee));
        let l = log_of("settled");
        assert!(
            l.ends_with(&format!(r#""builder":"partner.near","builder_fee":"{}"}}}}"#, pro(bfee))),
            "{l}"
        );
        // what wasn't charged leaves the day's spend (the input too, on a refund)
        assert_eq!(c.get_day().spent_yocto.0, used + pro(our) + pro(bfee));
    }
}

/// The request above the approval charges the approval; no approval charges nothing and the trade runs exactly as
/// without a builder.
#[test]
fn approval_bounds_the_charge() {
    let mut c = approved(300);
    exec_b(&mut c, buy(NEAR), "o1", 2 * NEAR, 10 * NEAR, 1_000);
    assert_eq!(scheduled("on_swap_settled").0["builder"]["f"], 300);
    let mut c = new_account();
    exec_b(&mut c, buy(NEAR), "o1", 2 * NEAR, 10 * NEAR, 1_000);
    let (v, g) = scheduled("on_swap_settled");
    assert!(v.get("builder").is_none());
    assert_eq!(g, GAS_CALLBACK * TGAS + crate::unwrap::U1_GAS);
    assert_eq!(c.get_day().spent_yocto.0, NEAR + NEAR / 100);
    assert!(!log_of("execute").contains("builder"));
}

/// A sell to NEAR: the base is the min_out bound (ours'), the fees come out of the proceeds at the settle.
#[test]
fn sell_charges_on_the_min_out_bound() {
    let mut c = approved(1_000);
    exec_b(&mut c, sell(MIN), "s1", 2 * NEAR, 10 * NEAR, 250);
    let (v, _) = scheduled("on_swap_settled");
    let bfee = MIN * 250 / 100_000;
    assert_eq!(v["builder"]["fee"], bfee.to_string());
    assert_eq!(v["counted"], "0");
    assert_eq!(c.get_day().spent_yocto.0, MIN / 100 + bfee);
    cb_env(10 * NEAR, 20, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    assert_eq!((paid_to("fees.near"), paid_to(B)), (MIN / 100, bfee));
}

/// A sell whose fees the account can't pay yet: the fee hop collects both from the proceeds, with the builder's
/// transfer TGas on every hop callback.
#[test]
fn fee_hop_collects_both() {
    let low = LOCKED + GD_LOCK + NEAR / 2;
    let mut c = approved(1_000);
    let bfee = MIN * 1_000 / 100_000;
    exec_b(&mut c, sell(MIN), "s1", 2 * NEAR, low, 1_000);
    let (v, g) = scheduled("on_swap_settled");
    assert_eq!(v["fee_hop"], "Wnear");
    assert_eq!(g, (GAS_CALLBACK + GAS_FEE_HOP + bd::GAS_BUILDER) * TGAS);
    cb_env(low, g / TGAS, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    assert_eq!(paid_to(B), 0);
    let ((s, used, charged, liquid, bc_opt), hg) = fee_cb("on_sell_fee");
    assert_eq!(hg, (GAS_SELL_FEE_CB + bd::GAS_BUILDER) * TGAS);
    assert_eq!(bc_opt, Some(U128(bfee)));
    // the proceeds landed as native NEAR (the mocked runtime's fee schedule is not mainnet's, as v161's hop rows:
    // the static budgets are checked by their rule below and measured in the sandbox)
    cb_env(low + MIN, 300, vec![ok_json(0)]);
    c.on_sell_fee(s.clone(), used, charged, liquid, bc_opt);
    assert_eq!((paid_to("fees.near"), paid_to(B)), (MIN / 100, bfee));
    // wNEAR proceeds: one unwrap of both
    cb_env(low, 300, vec![ok_json(MIN)]);
    c.on_sell_fee(s, used, charged, liquid, bc_opt);
    let (w, _) = scheduled("near_withdraw");
    assert_eq!(w["amount"], (MIN / 100 + bfee).to_string());
    let ((_, _, _, _, bc_f), fg) = fee_cb("on_sell_fee_final");
    assert_eq!(fg, (GAS_CALLBACK + bd::GAS_BUILDER) * TGAS);
    // the hop's budget: itself + both calls + 2 action fees, the builder's TGas on both sides
    assert!(GAS_SELL_FEE_CB + bd::GAS_BUILDER >= 5 + GAS_NEAR_WITHDRAW + fg / TGAS + 2 * GAS_PER_ACTION);
    assert_eq!(bc_f, Some(U128(bfee)));
}

/// The builder's fee never takes the account below RESERVE: skipped and logged after ours, its spend returned.
#[test]
fn builder_fee_below_reserve_skipped_and_logged() {
    let (our, bfee) = (NEAR / 100, NEAR * 1_000 / 100_000);
    let mut c = approved(1_000);
    exec_b(&mut c, buy(NEAR), "o1", 2 * NEAR, 10 * NEAR, 1_000);
    let (v, _) = scheduled("on_swap_settled");
    // the balance at the settle: ours fits above RESERVE, ours + the builder's don't
    cb_env(10 * NEAR, 20, vec![]);
    let over = liquid_balance() - (crate::policy::RESERVE + our + bfee / 2);
    cb_env(10 * NEAR - over, 20, vec![ok_json(NEAR)]);
    swap_settled(&mut c, &v);
    assert_eq!((paid_to("fees.near"), paid_to(B)), (our, 0));
    assert_eq!(
        log_of("builder_fee_skipped"),
        format!(
            r#"EVENT_JSON:{{"standard":"nttrade","version":"1","event":"builder_fee_skipped","data":{{"client_order_id":"o1","builder":"partner.near","fee":"{bfee}","reason":"reserve"}}}}"#
        )
    );
    assert!(log_of("settled")
        .contains(&format!(r#""spend_returned":"{bfee}","builder":"partner.near","builder_fee":"0""#)));
}

/// 1Click routes escrow their fee in the fixed-layout Route record: a builder there is refused, never dropped.
#[test]
fn intents_routes_refuse_a_builder() {
    let swap = crate::chain::IntentsSwap {
        signed_quote: "{}".into(),
        signature: "ed25519:1".into(),
        q: a("q.near"),
        cont: crate::chain::ContTerms { token_out: a("meme.near"), dexes: vec![], min_final: U128(1) },
        cont_deadline_ns: U64(T0 + NS_PER_SEC),
    };
    let fund = crate::chain::Chain {
        leg1: crate::chain::ChainLeg::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(NEAR),
            msg: rhea_msg("wrap.near", "q.near", 5),
            gas: U64(80 * TGAS),
        },
        leg2: crate::chain::ChainLeg::IntentsFund {
            signed_quote: "{}".into(),
            signature: "ed25519:1".into(),
        },
        q: a("q.near"),
        min_mid: U128(5),
        max_mid: U128(10),
        min_final: U128(1),
    };
    for op in [Op::IntentsSwap(swap), Op::Chain(Box::new(fund))] {
        let mut c = approved(1_000);
        with_input(me().as_str(), 0, 10 * NEAR, T0 + 1, json!({"builder": {"b": B, "f": 10}}));
        let ops = vec![op.clone()];
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, ops, "r1", 2 * NEAR))),
            bd::E_BUILDER_ROUTE
        );
        // control: without a builder the same op gets past this check (refused later, for its own reasons)
        let mut c = approved(1_000);
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let ops = vec![op];
        assert_ne!(
            panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, ops, "r1", 2 * NEAR))),
            bd::E_BUILDER_ROUTE
        );
    }
}

// ======================= orders =======================

/// `place_order` stores `{b, f}`; each fire charges the lower of it and the approval at that fire; the record goes
/// with the order.
#[test]
fn order_stores_its_builder_and_each_fire_reads_the_approval_then() {
    let mut c = approved(1_000);
    with_input(me().as_str(), 0, 10 * NEAR, T0 + 1, json!({"builder": {"b": B, "f": 800}}));
    let id = c
        .place_order(
            a("wrap.near"),
            a("meme.near"),
            U128(NEAR),
            U128(5),
            String::new(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a("v2.ref-finance.near")],
        )
        .0;
    assert_eq!(c.get_order(U64(id)).unwrap().builder, Some(Builder { b: a(B), f: 800 }));
    approve(&mut c, B, 300);
    exec_order(&mut c, id, order_buy_ops(NEAR, 5));
    let (v, _) = scheduled("on_swap_settled");
    assert_eq!(v["builder"], json!({"b": B, "f": 300, "fee": (NEAR * 300 / 100_000).to_string()}));
    // revoked before a fire: nothing charged, the order still fires
    let mut c = approved(1_000);
    with_input(me().as_str(), 0, 10 * NEAR, T0 + 1, json!({"builder": {"b": B, "f": 800}}));
    let id = place_buy_raw(&mut c);
    approve(&mut c, B, 0);
    exec_order(&mut c, id, order_buy_ops(NEAR, 5));
    assert!(scheduled("on_swap_settled").0.get("builder").is_none());
    // cancelled: the side record is gone
    let mut c = approved(1_000);
    with_input(me().as_str(), 0, 10 * NEAR, T0 + 1, json!({"builder": {"b": B, "f": 800}}));
    let id = place_buy_raw(&mut c);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    c.cancel_order(U64(id));
    assert_eq!(bd::load_order(id), None);
    // an order without one has none
    let mut c = approved(1_000);
    let id = place_buy(&mut c, NEAR, 5);
    assert_eq!(c.get_order(U64(id)).unwrap().builder, None);
}

/// Card queue-contract, gas-fit: an order's builder record is its own key (`ob<id>`), never an id list. Placing,
/// firing, cancelling and pruning builder orders write no `obi` key, and each removal takes its record with it.
/// Red at dc8a88645: `save_order` listed every builder order in `obi`.
#[test]
fn builder_orders_keep_no_id_list() {
    let no_list = || assert!(!env::storage_has_key(b"obi"), "an `obi` key was written");
    let mut c = approved(1_000);
    let place = |c: &mut TradingAccount, now: u64| {
        with_input(me().as_str(), 0, 10 * NEAR, now, json!({"builder": {"b": B, "f": 800}}));
        c.place_order(
            a("wrap.near"),
            a("meme.near"),
            U128(NEAR),
            U128(5),
            String::new(),
            U64(now + 3_600 * NS_PER_SEC),
            vec![a("v2.ref-finance.near")],
        )
        .0
    };
    let (fired, cancelled, pruned) = (place(&mut c, T0 + 1), place(&mut c, T0 + 1), place(&mut c, T0 + 1));
    no_list();
    assert!([fired, cancelled, pruned].iter().all(|id| bd::load_order(*id).is_some()));
    exec_order(&mut c, fired, order_buy_ops(NEAR, 5));
    no_list();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    c.cancel_order(U64(cancelled));
    assert_eq!(bd::load_order(cancelled), None);
    no_list();
    // past the others' expiry: the next placement prunes them (the pending `fired` too once its settle is gone;
    // here it stays pending), its own record kept
    let later = place(&mut c, T0 + 2 * 3_600 * NS_PER_SEC);
    assert_eq!(bd::load_order(pruned), None, "pruned with its order");
    assert!(bd::load_order(later).is_some());
    no_list();
}

fn place_buy_raw(c: &mut TradingAccount) -> u64 {
    c.place_order(
        a("wrap.near"),
        a("meme.near"),
        U128(NEAR),
        U128(5),
        String::new(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a("v2.ref-finance.near")],
    )
    .0
}

// ======================= init (factory 1.4.0) =======================

fn init_with(input: Value) -> TradingAccount {
    ctx("tt.near", 0, NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    with_input("tt.near", 0, NEAR, T0, input);
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        vec![Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic }],
        a("wrap.near"),
        None,
        None,
        None,
    )
}

#[test]
fn init_applies_the_creation_approval() {
    let c = init_with(json!({"approve_builder": {"builder": B, "max_fee": 700}}));
    assert_eq!(c.get_builders(), vec![bd::BuilderApproval { builder: a(B), max_fee: 700 }]);
    let c = init_with(json!({}));
    assert!(c.get_builders().is_empty());
    for (input, want) in [
        (json!({"approve_builder": {"builder": B, "max_fee": 1_001}}), bd::E_BUILDER_FEE),
        (json!({"approve_builder": {"builder": me().to_string(), "max_fee": 7}}), bd::E_BUILDER),
        (json!({"approve_builder": {"builder": B}}), "E_INIT_ARGS"),
    ] {
        assert_eq!(panics(move || drop(init_with(input))), want);
    }
}

// ======================= every settle shape =======================

/// One rule for both fees: `curve_fee` is `curve_charge` at our bps.
#[test]
fn curve_charge_is_curve_fee_at_any_rate() {
    for mode in ["near_in", "near_in_full", "near_out", "near_out_reported", "wnear_out", "q_out"] {
        for (delta, cap) in [(0, 7 * NEAR), (NEAR / 3, NEAR / 2), (3 * NEAR, NEAR)] {
            assert_eq!(
                venues::settle::curve_fee(mode, NEAR, NEAR / 100, 100, delta, cap),
                venues::settle::curve_charge(mode, NEAR, NEAR / 100, delta, cap, |x| crate::policy::bps(
                    x, 100
                )),
                "{mode}"
            );
        }
    }
    // the builder's at its own rate: near_out on min(arrived, cap)
    let b = venues::settle::curve_charge("near_out", NEAR, 0, 3 * NEAR, NEAR, |x| bd::fee_of(x, 1_000));
    assert_eq!(b.1, NEAR / 100);
}

/// A measured curve settle: near_in pro rata on the refund, near_out on what arrived (under the cap), failed nothing.
#[test]
fn curve_settles_charge_the_builder_by_the_mode() {
    let before = 5 * NEAR;
    let run = |mode: &str, arrived: u128, failed: bool, s: SettleArgs| {
        let mut c = new_account();
        cb_env(
            LOCKED + GD_LOCK + before + arrived,
            20,
            vec![if failed { PromiseResult::Failed } else { PromiseResult::Successful(b"\"7\"".to_vec()) }],
        );
        let l = liquid_balance();
        c.on_curve_settled(s, U128(l - arrived), mode.into(), U128(NEAR / 2), Some(U128(0)));
        (paid_to("fees.near"), paid_to(B))
    };
    let (f, bf) = (NEAR / 100, NEAR / 200);
    // a buy refunded a quarter
    assert_eq!(
        run("near_in", NEAR / 4, false, sa(NEAR, NEAR, f, 500, bf, "curve_near")),
        (f * 3 / 4, bf * 3 / 4)
    );
    assert_eq!(run("near_in_full", NEAR / 4, false, sa(NEAR, NEAR, f, 500, bf, "curve_near")), (f, bf));
    // a sell paid 0.3 N under a 0.5 N cap
    let cap_fee = NEAR / 2 * 500 / 100_000;
    let got = run("near_out", 3 * NEAR / 10, false, sa(NEAR, 0, NEAR / 200, 500, cap_fee, "token"));
    assert_eq!(got, (3 * NEAR / 10 / 100, 3 * NEAR / 10 * 500 / 100_000));
    assert_eq!(run("wnear_out", 0, false, sa(NEAR, 0, NEAR / 200, 500, cap_fee, "token")).1, cap_fee);
    assert_eq!(run("near_in", 0, true, sa(NEAR, NEAR, f, 500, bf, "curve_near")), (0, 0));
}

/// A Shards sell: both on min(credit, arrived), at their own rates; a failed payout pays neither.
#[test]
fn shards_settle_charges_the_builder_on_what_arrived() {
    for (failed, arrived) in [(false, 2 * NEAR), (false, NEAR / 2), (true, 2 * NEAR)] {
        let mut c = new_account();
        let before = 5 * NEAR;
        cb_env(
            LOCKED + GD_LOCK + before + arrived,
            20,
            vec![if failed { PromiseResult::Failed } else { PromiseResult::Successful(vec![]) }],
        );
        let l = liquid_balance();
        let s = sa(10u128.pow(30), 0, NEAR / 100, 300, NEAR * 300 / 100_000, "token");
        c.on_shards_settled(s, U128(NEAR), U128(l - arrived));
        let base = if failed { 0 } else { arrived.min(NEAR) };
        assert_eq!((paid_to("fees.near"), paid_to(B)), (base / 100, base * 300 / 100_000), "{arrived}");
    }
}

/// Kelytra's last step: a buy pro rata on the input used, a sell on the exchange's report (under its reserve),
/// a refund nothing.
#[test]
fn kelytra_done_charges_the_builder_by_our_rule() {
    let k = |buy| venues::kelytra::KelArgs { buy, launch: U64(1), min_out: U128(1), dex: 0, ex: None };
    let run = |buy: bool, s: SettleArgs, amount: u128, used: u128, refund: bool| {
        let mut c = new_account();
        cb_env(10 * NEAR, 20, vec![PromiseResult::Successful(b"true".to_vec())]);
        c.on_kelytra_done(s, k(buy), a("tok.near"), U128(amount), U128(used), refund);
        (paid_to("fees.near"), paid_to(B))
    };
    let (f, bf) = (NEAR / 100, NEAR / 1_000);
    assert_eq!(run(true, sa(NEAR, NEAR, f, 100, bf, "wrap"), 77, NEAR / 2, false), (f / 2, bf / 2));
    let sell = sa(10, 0, NEAR / 100, 100, NEAR / 1_000, "token");
    assert_eq!(run(false, sell.clone(), NEAR / 2, 10, false), (NEAR / 200, NEAR / 2_000));
    assert_eq!(
        run(false, sell.clone(), 5 * NEAR, 10, false),
        (NEAR / 100, NEAR / 1_000),
        "under the reserve"
    );
    assert_eq!(run(false, sell, 0, 0, true), (0, 0));
}

/// Nearrr's settle: a fill charges both reserves in full; below the threshold neither.
#[test]
fn nearrr_settle_charges_the_builder_on_a_fill() {
    for (received, want) in [(100u128, (NEAR / 100, NEAR / 1_000)), (10, (0, 0))] {
        let mut c = new_account();
        let s = sa(NEAR, NEAR, NEAR / 100, 100, NEAR / 1_000, "curve_near");
        let tok = a("t.nearrr-fun.near");
        crate::chain::lock(tok.as_str(), &venues::factory::lock_holder("c1"));
        cb_env(10 * NEAR, 20, vec![ok_json(received)]);
        c.on_nearrr_settled(s, U128(0), tok, Some(U128(100)));
        assert_eq!((paid_to("fees.near"), paid_to(B)), want, "{received}");
    }
}

/// The settle callbacks that continue (Nearrr's steps, the tax gate) pass the builder's TGas down.
#[test]
fn continuing_callbacks_carry_the_builder_gas() {
    let s = sa(NEAR, NEAR, NEAR / 100, 100, NEAR / 1_000, "wrap");
    assert_eq!(s.builder_tgas(), bd::GAS_BUILDER);
    assert_eq!(s.hop_tgas(), bd::GAS_BUILDER);
    let none = sa(NEAR, NEAR, NEAR / 100, 100, 0, "wrap");
    assert_eq!((none.builder_tgas(), none.hop_tgas()), (0, 0));
}
