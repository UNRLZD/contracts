//! v1.6 routes: every validation code of routing C.1 / C.2.2 / C.2.4, the per-Q lock, the route
//! table bound and the owner rule "the relayer can never fund 1Click" (mocked chain).
use super::exec::*;
use super::quote::{self, Rules};
use super::*;
use crate::policy::NS_PER_SEC;
use crate::{Caps, Dex, FeeConfig, Order, TradingAccount};
use ed25519_dalek::{Signer, SigningKey};
use near_sdk::mock::MockAction;
use near_sdk::serde_json::{json, Map, Value};
use near_sdk::test_utils::{get_created_receipts, get_logs, VMContextBuilder};
use near_sdk::{env, testing_env, Gas, NearToken, PromiseResult, PublicKey};

const NEAR: u128 = 1_000_000_000_000_000_000_000_000;
const T0: u64 = 1_800_000_000_000_000_000;
/// A gated fire's gate at the largest view gas a template may carry (venues/tax.rs gate_extra at
/// TAX_VIEW_GAS_MAX): what the executor attaches on every 1.7.0 gated fire (CTO ruling B, card queue-contract W27)
const GATE_MAX_TGAS: u64 = crate::platform::model::TAX_VIEW_GAS_MAX as u64
    + venues::tax::GAS_TAX_GATE_CB
    + 2 * crate::GAS_PER_ACTION;
/// A 1.7.0 Nearrr buy's op gas: what nearrr_buy_plan declares (E_GAS below it; 235 since the Nearrr own terms
/// 18 / 17, CTO 25 Nov 13:38Z; 221 before)
const NEARRR_BUY_GAS: u64 =
    (venues::factory::GAS_TAX_VIEW + venues::factory::GAS_CB_NEARRR - crate::GAS_CALLBACK) * TGAS;
const ADDR: &str = "1f2e3d4c5b6a79881f2e3d4c5b6a79881f2e3d4c5b6a79881f2e3d4c5b6a7988";

fn a(s: &str) -> AccountId {
    s.parse().unwrap()
}
fn me() -> AccountId {
    a("abcd.tt.near")
}
fn wrap() -> AccountId {
    a("wrap.near")
}
fn q() -> AccountId {
    a("zec.omft.near")
}

fn allow() -> Vec<Dex> {
    vec![
        Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic },
        Dex { id: a("dclv2.ref-labs.near"), kind: DexKind::RheaDcl },
        Dex { id: a("dex.intear.near"), kind: DexKind::Plach },
        Dex { id: a("nearrr-fun.near"), kind: DexKind::FactoryCurve(venues::FactoryPad::Nearrr) },
        Dex { id: a("umbrafun.near"), kind: DexKind::TokenCurve(venues::TokenPad::Umbra) },
        Dex { id: a("factory.shardsmarket.near"), kind: DexKind::ShardsToken },
    ]
}

fn env_at<'a>(
    m: &'a AccountId,
    w: &'a AccountId,
    al: &'a dyn crate::venues::Table,
    r: &'a AccountId,
    now: u64,
) -> Env<'a> {
    Env { me: m, wrap: w, allow: al, referrer: r, fee_bps: 100, now_ns: now }
}

fn classic(pool: u64, tin: &str, tout: &str, amount_in: Option<u128>, min: u128) -> String {
    let mut act = json!({"pool_id": pool, "token_in": tin, "token_out": tout, "amount_out": "0",
        "min_amount_out": min.to_string()});
    if let Some(x) = amount_in {
        act["amount_in"] = json!(x.to_string());
    }
    json!({"force": 0, "actions": [act], "skip_unwrap_near": true}).to_string()
}

fn dcl(pools: &[&str], out: &str, min: u128) -> String {
    json!({"Swap": {"pool_ids": pools, "output_token": out, "min_output_amount": min.to_string()}})
        .to_string()
}

fn leg1(amount: u128, min: u128) -> ChainLeg {
    ChainLeg::FtTransferCall {
        token: wrap(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(amount),
        msg: classic(6065, "wrap.near", "zec.omft.near", Some(amount), min),
        gas: U64(80 * TGAS),
    }
}

fn leg2(min: u128) -> ChainLeg {
    ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(0),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", min),
        gas: U64(80 * TGAS),
    }
}

fn chain(min_mid: u128, max_mid: u128, min_final: u128) -> Chain {
    Chain {
        leg1: leg1(NEAR, min_mid),
        leg2: leg2(min_final),
        q: q(),
        min_mid: U128(min_mid),
        max_mid: U128(max_mid),
        min_final: U128(min_final),
    }
}

fn check(c: &Chain) -> Result<ChainPlan, &'static str> {
    let (m, w, al, r) = (me(), wrap(), allow(), a("fees.near"));
    check_chain(&env_at(&m, &w, &al, &r, T0), c, false, None)
}

// ======================= C.1 validation =======================

#[test]
fn chain_happy_path_plan() {
    let p = check(&chain(100, 110, 50)).unwrap();
    assert_eq!(p.token_in, "wrap.near");
    assert_eq!(p.token_out, "jensen.near");
    assert_eq!(p.counted, NEAR, "the NEAR leg is leg 1's input");
    assert_eq!(p.fee, NEAR / 100);
    assert_eq!(p.gas, (160 + CHAIN_OVERHEAD_TGAS) * TGAS);
    assert!(p.l2.is_some() && p.fund.is_none());
}

#[test]
fn chain_rule_codes() {
    // min bounds
    assert_eq!(check(&chain(0, 110, 50)), Err(E_CHAIN_MIN));
    assert_eq!(check(&chain(100, 110, 0)), Err(E_CHAIN_MIN));
    assert_eq!(check(&chain(111, 110, 50)), Err(E_CHAIN_MID), "min_mid > max_mid");
    // leg 1 bound below min_mid
    let mut c = chain(100, 200, 50);
    c.leg1 = leg1(NEAR, 99);
    assert_eq!(check(&c), Err(E_CHAIN_MID));
    // leg 2 bound below min_final
    let mut c = chain(100, 110, 50);
    c.leg2 = leg2(49);
    assert_eq!(check(&c), Err(E_CHAIN_MIN));
    // leg 1 output is not q
    let mut c = chain(100, 110, 50);
    c.q = a("usdc.near");
    assert_eq!(check(&c), Err(E_CHAIN_LEG));
    // leg 2 input is not q
    let mut c = chain(100, 110, 50);
    c.leg2 = ChainLeg::FtTransferCall {
        token: a("usdc.near"),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(0),
        msg: dcl(&["usdc.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    assert_eq!(check(&c), Err(E_CHAIN_LEG));
    // IntentsFund as leg 1; Plach NEAR buy as leg 2
    let mut c = chain(100, 110, 50);
    c.leg1 = ChainLeg::IntentsFund { signed_quote: "{}".into(), signature: "x".into() };
    assert_eq!(check(&c), Err(E_CHAIN_LEG));
    let mut c = chain(100, 110, 50);
    c.leg2 = ChainLeg::PlachDepositNear {
        dex: a("dex.intear.near"),
        amount: U128(0),
        msg: "{}".into(),
        gas: U64(80 * TGAS),
    };
    assert_eq!(check(&c), Err(E_CHAIN_LEG));
}

#[test]
fn chain_same_dex_refused() {
    let mut c = chain(100, 110, 50);
    c.leg2 = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(0),
        msg: classic(7000, "zec.omft.near", "jensen.near", None, 50),
        gas: U64(80 * TGAS),
    };
    assert_eq!(check(&c), Err(E_CHAIN_SAME_DEX));
}

#[test]
fn chain_leg2_amount_is_the_contracts() {
    // op amount must be "0"
    let mut c = chain(100, 110, 50);
    if let ChainLeg::FtTransferCall { amount, .. } = &mut c.leg2 {
        *amount = U128(5);
    }
    assert_eq!(check(&c), Err(E_CHAIN_LEG2_AMOUNT));
    // a classic leg 2 fixing amount_in in its first action
    let mut c = chain(100, 110, 50);
    c.leg1 = ChainLeg::FtTransferCall {
        token: wrap(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(NEAR),
        msg: dcl(&["wrap.near|zec.omft.near|2000"], "zec.omft.near", 100),
        gas: U64(80 * TGAS),
    };
    c.leg2 = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(0),
        msg: classic(7000, "zec.omft.near", "jensen.near", Some(5), 50),
        gas: U64(80 * TGAS),
    };
    assert_eq!(check(&c), Err(E_CHAIN_LEG2_AMOUNT));
    // leg 1 amount 0
    let mut c = chain(100, 110, 50);
    c.leg1 = leg1(0, 100);
    assert_eq!(check(&c), Err("E_BAD_OP"));
    // curve leg 2 with a nonzero op amount
    let mut c = chain(100, 110, 50);
    c.leg2 = ChainLeg::CurveBuy(venues::CurveTrade {
        venue: a("apple.umbrafun.near"),
        market: None,
        quote: Some(q()),
        amount: U128(7),
        min_out: U128(50),
        max_out: None,
        gas: U64(80 * TGAS),
        setup: false,
    });
    assert_eq!(check(&c), Err(E_CHAIN_LEG2_AMOUNT));
}

#[test]
fn chain_curve_leg2_ok() {
    let mut c = chain(100, 110, 50);
    c.leg2 = ChainLeg::CurveBuy(venues::CurveTrade {
        venue: a("apple.umbrafun.near"),
        market: None,
        quote: Some(q()),
        amount: U128(0),
        min_out: U128(50),
        max_out: None,
        gas: U64(80 * TGAS),
        setup: false,
    });
    let p = check(&c).unwrap();
    assert_eq!(p.token_out, "apple.umbrafun.near");
    assert_eq!(p.l2.unwrap().dex, a("apple.umbrafun.near"));
}

#[test]
fn chain_overlap_refused() {
    // leg 1's DCL pool passes through token_out
    let mut c = chain(100, 110, 50);
    c.leg1 = ChainLeg::FtTransferCall {
        token: wrap(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(NEAR),
        msg: dcl(&["wrap.near|jensen.near|2000", "jensen.near|zec.omft.near|2000"], "zec.omft.near", 100),
        gas: U64(80 * TGAS),
    };
    c.leg2 = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(0),
        msg: classic(7000, "zec.omft.near", "jensen.near", None, 50),
        gas: U64(80 * TGAS),
    };
    assert_eq!(check(&c), Err(E_CHAIN_OVERLAP));
}

#[test]
#[allow(clippy::assertions_on_constants)]
fn chain_gas_budget() {
    // v1.7 (WP3, C3): 1.6.0 refused 200 + 150 + 80 > 265; the Chain is now bounded by the protocol's
    // 1,000 TGas (MAX_CHAIN_GAS) and each leg by its family ceiling (Rhea / DCL 250)
    let mut c = chain(100, 110, 50);
    if let ChainLeg::FtTransferCall { gas, .. } = &mut c.leg1 {
        *gas = U64(250 * TGAS);
    }
    if let ChainLeg::FtTransferCall { gas, .. } = &mut c.leg2 {
        *gas = U64(250 * TGAS);
    }
    assert_eq!(check(&c).unwrap().gas, (500 + CHAIN_OVERHEAD_TGAS) * TGAS);
    assert!(500 + CHAIN_OVERHEAD_TGAS <= MAX_CHAIN_GAS);
    // a leg past its family ceiling: E_GAS
    if let ChainLeg::FtTransferCall { gas, .. } = &mut c.leg2 {
        *gas = U64(251 * TGAS);
    }
    assert_eq!(check(&c).err(), Some("E_GAS"));
}

#[test]
fn chain_order_fire_cannot_fund_1click() {
    let (m, w, al, r) = (me(), wrap(), allow(), a("fees.near"));
    let mut c = chain(100, 110, 50);
    c.leg2 = ChainLeg::IntentsFund { signed_quote: "{}".into(), signature: "ed25519:x".into() };
    assert_eq!(check_chain(&env_at(&m, &w, &al, &r, T0), &c, true, Some(50)), Err(E_ORDER_OPS));
}

fn order(min_out: u128) -> Order {
    Order {
        token_in: wrap(),
        token_out: a("jensen.near"),
        amount_in: U128(NEAR),
        min_out: U128(min_out),
        trigger_meta: String::new(),
        expires_at_ns: U64(T0 + 1),
        dexes: vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")],
        pending: false,
    }
}

fn via() -> OrderVia {
    OrderVia {
        q: q(),
        leg1_dex: a("v2.ref-finance.near"),
        leg2_dex: a("dclv2.ref-labs.near"),
        min_mid: U128(100),
        max_mid: U128(110),
    }
}

#[test]
fn chain_order_checked_against_stored_legs() {
    let c = chain(100, 110, 50);
    let p = check(&c).unwrap();
    assert_eq!(check_chain_order(&order(50), Some(&via()), &c, &p), Ok(()));
    assert_eq!(check_chain_order(&order(50), None, &c, &p), Err(E_ORDER_MISMATCH));
    assert_eq!(check_chain_order(&order(51), Some(&via()), &c, &p), Err("E_ORDER_MIN_OUT"));
    let mut v = via();
    v.q = a("usdc.near");
    assert_eq!(check_chain_order(&order(50), Some(&v), &c, &p), Err(E_ORDER_MISMATCH));
    let mut v = via();
    v.leg2_dex = a("dex.intear.near");
    assert_eq!(check_chain_order(&order(50), Some(&v), &c, &p), Err(E_ORDER_MISMATCH));
    let mut o = order(50);
    o.amount_in = U128(NEAR - 1);
    assert_eq!(check_chain_order(&o, Some(&via()), &c, &p), Err(E_ORDER_MISMATCH));
    let mut o = order(50);
    o.token_out = a("other.near");
    assert_eq!(check_chain_order(&o, Some(&via()), &c, &p), Err(E_ORDER_MISMATCH));
    // kind: a Chain order only fires a Chain, a plain order never one
    assert_eq!(check_order_kind(true, false, &[Op::Chain(Box::new(c.clone()))]), Ok(()));
    assert_eq!(check_order_kind(false, false, &[Op::Chain(Box::new(c))]), Err(E_ORDER_OPS));
    assert_eq!(check_order_kind(true, false, &[Op::NearDeposit { amount: U128(1) }]), Err(E_ORDER_OPS));
}

#[test]
fn via_rules() {
    let d = vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")];
    assert_eq!(check_via(&via(), &wrap(), &a("jensen.near"), &d, &me()), Ok(()));
    let mut v = via();
    v.leg2_dex = v.leg1_dex.clone();
    assert_eq!(check_via(&v, &wrap(), &a("jensen.near"), &d, &me()), Err(E_CHAIN_SAME_DEX));
    assert_eq!(check_via(&via(), &q(), &a("jensen.near"), &d, &me()), Err("E_BAD_ORDER"));
    assert_eq!(check_via(&via(), &wrap(), &a("jensen.near"), &d[..1], &me()), Err("E_BAD_ORDER"));
}

// ======================= C.2.2 trade quotes =======================

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn iso(ns: u64) -> String {
    let s = ns / NS_PER_SEC;
    let (y, m, d) = civil_from_days((s / 86_400) as i64);
    let r = s % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", r / 3600, r % 3600 / 60, r % 60)
}

fn stable(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut ks: Vec<&String> = m.keys().collect();
            ks.sort();
            let body: Vec<String> = ks
                .iter()
                .map(|k| format!("{}:{}", near_sdk::serde_json::to_string(k).unwrap(), stable(&m[*k])))
                .collect();
            format!("{{{}}}", body.join(","))
        }
        x => near_sdk::serde_json::to_string(x).unwrap(),
    }
}

/// A trade quote NEAR -> Q (buy) as 1Click signs it, `now` = its issue time.
fn buy_quote(amount: u128, now: u64) -> Map<String, Value> {
    json!({
        "dry": false, "swapType": "EXACT_INPUT", "depositType": "INTENTS",
        "originAsset": "nep141:wrap.near", "destinationAsset": "nep141:zec.omft.near",
        "amount": amount.to_string(), "amountIn": amount.to_string(),
        "refundTo": "abcd.tt.near", "refundType": "INTENTS",
        "recipient": "abcd.tt.near", "recipientType": "INTENTS",
        "slippageTolerance": 100, "minAmountOut": "990", "amountOut": "1000",
        "amountInUsd": "5.00", "amountOutUsd": "4.97",
        "deadline": iso(now + 600 * NS_PER_SEC), "timestamp": iso(now),
        "depositAddress": ADDR, "depositMemo": null, "customRecipientMsg": null,
        "timeEstimate": 10, "amountInFormatted": "1.0"
    })
    .as_object()
    .unwrap()
    .clone()
}

fn fields(m: &Map<String, Value>, flex: bool, now: u64) -> Result<quote::Checked, &'static str> {
    let s = stable(&Value::Object(m.clone()));
    let (o, d) = if flex { ("zec.omft.near", "wrap.near") } else { ("wrap.near", "zec.omft.near") };
    let max_age_ns = quote::TRADE_QUOTE_MAX_AGE_NS;
    quote::check_fields(&s, &Rules { me: "abcd.tt.near", origin: o, dest: d, flex, now_ns: now, max_age_ns })
}

#[test]
fn trade_quote_happy_and_every_row_negative() {
    let now = T0;
    let c = fields(&buy_quote(NEAR, now), false, now).unwrap();
    assert_eq!((c.amount, c.min_amount_out, c.amount_out, c.slippage_bps), (NEAR, 990, 1000, 100));
    assert_eq!(c.deposit_address, ADDR);
    let bad = |f: &dyn Fn(&mut Map<String, Value>)| {
        let mut m = buy_quote(NEAR, now);
        f(&mut m);
        fields(&m, false, now).err().unwrap_or("OK")
    };
    let m = "E_QUOTE_MISMATCH";
    assert_eq!(
        bad(&|q| {
            q["dry"] = json!(true);
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["swapType"] = json!("FLEX_INPUT");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["depositType"] = json!("ORIGIN_CHAIN");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["originAsset"] = json!("nep141:usdc.near");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["destinationAsset"] = json!("nep141:usdc.near");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["amountIn"] = json!("5");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["recipient"] = json!("evil.near");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["recipientType"] = json!("DESTINATION_CHAIN");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["refundTo"] = json!("evil.near");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["refundType"] = json!("ORIGIN_CHAIN");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["customRecipientMsg"] = json!("x");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["depositMemo"] = json!("x");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["depositAddress"] = json!("ABC");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["slippageTolerance"] = json!(5001);
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["slippageTolerance"] = json!(5000);
            q["amountOutUsd"] = json!("4.00");
        }),
        "OK"
    );
    assert_eq!(
        bad(&|q| {
            q["minAmountOut"] = json!("0");
        }),
        m
    );
    assert_eq!(
        bad(&|q| {
            q["amountOut"] = json!("989");
        }),
        m,
        "amountOut < minAmountOut"
    );
    assert_eq!(
        bad(&|q| {
            q.remove("amountOut");
        }),
        m
    );
    // freshness: 60 s, not 1 h
    assert_eq!(
        bad(&|q| {
            q["timestamp"] = json!(iso(now - 61 * NS_PER_SEC));
        }),
        "E_QUOTE_DEADLINE"
    );
    assert_eq!(
        bad(&|q| {
            q["timestamp"] = json!(iso(now - 60 * NS_PER_SEC));
        }),
        "OK"
    );
    assert_eq!(
        bad(&|q| {
            q["timestamp"] = json!(iso(now + 301 * NS_PER_SEC));
        }),
        "E_QUOTE_DEADLINE"
    );
    assert_eq!(
        bad(&|q| {
            q["deadline"] = json!(iso(now + 60 * NS_PER_SEC));
        }),
        "E_QUOTE_EXPIRED"
    );
    // loss bound = the quote's slippage (100 bps): 4.95 ok, 4.94 not
    assert_eq!(
        bad(&|q| {
            q["amountOutUsd"] = json!("4.95");
        }),
        "OK"
    );
    assert_eq!(
        bad(&|q| {
            q["amountOutUsd"] = json!("4.94");
        }),
        "E_QUOTE_LOSS"
    );
    // FLEX sells need minAmountIn in (0, amount]
    let mut s = buy_quote(NEAR, now);
    s["swapType"] = json!("FLEX_INPUT");
    s["originAsset"] = json!("nep141:zec.omft.near");
    s["destinationAsset"] = json!("nep141:wrap.near");
    assert_eq!(fields(&s, true, now).err(), Some(m));
    s.insert("minAmountIn".into(), json!("500"));
    assert_eq!(fields(&s, true, now).unwrap().min_amount_in, 500);
    s["minAmountIn"] = json!((NEAR + 1).to_string());
    assert_eq!(fields(&s, true, now).err(), Some(m));
}

// ======================= C.2.4 continuation bounds =======================

fn route(kind: RouteKind) -> Route {
    Route {
        kind,
        q: q(),
        origin: if kind == RouteKind::IntentsBuy { wrap() } else { q() },
        deposit_address: ADDR.into(),
        funded: U128(NEAR),
        quote_amount: U128(NEAR),
        q_min: U128(990),
        q_quoted: U128(1000),
        slippage_bps: 100,
        fee_escrow: U128(NEAR / 100),
        cont: Some(ContTerms {
            token_out: a("jensen.near"),
            dexes: vec![a("dclv2.ref-labs.near")],
            min_final: U128(50),
        }),
        cont_deadline_ns: U64(T0 + 600 * NS_PER_SEC),
        quote_deadline_ns: U64(T0 + 900 * NS_PER_SEC),
        credited: U128(0),
        spent: U128(0),
        state: RouteState::Funded,
        cont_id: U64(CONT_BASE),
        pending: false,
        pending_height: U64(0),
    }
}

fn pull(t: AccountId, x: u128) -> IntentsPull {
    IntentsPull { token: t, amount: U128(x) }
}

#[test]
fn continuation_amount_and_deadline_edges() {
    let r = route(RouteKind::IntentsBuy);
    let w = wrap();
    let dl = r.cont_deadline_ns.0;
    // q_min .. q_quoted x (1 + 1%) = 990 ..= 1010
    assert_eq!(cont_step(&r, &pull(q(), 989), true, T0, &w), Err("E_CONT_AMOUNT"));
    assert_eq!(cont_step(&r, &pull(q(), 990), true, T0, &w), Ok(ContStep::PullSwap));
    assert_eq!(cont_step(&r, &pull(q(), 1010), true, T0, &w), Ok(ContStep::PullSwap));
    assert_eq!(cont_step(&r, &pull(q(), 1011), true, T0, &w), Err("E_CONT_AMOUNT"));
    // deadline edge: <= deadline pull+swap only; after it pull-to-hold only
    assert_eq!(cont_step(&r, &pull(q(), 1000), true, dl, &w), Ok(ContStep::PullSwap));
    assert_eq!(cont_step(&r, &pull(q(), 1000), false, dl, &w), Err(E_ORDER_OPS));
    assert_eq!(cont_step(&r, &pull(q(), 1000), true, dl + 1, &w), Err(E_ORDER_OPS));
    assert_eq!(cont_step(&r, &pull(q(), 1000), false, dl + 1, &w), Ok(ContStep::PullHold));
    // refund: only after the quote deadline, <= funded, never with a swap
    let qd = r.quote_deadline_ns.0;
    assert_eq!(cont_step(&r, &pull(w.clone(), NEAR), false, qd, &w), Err(E_ORDER_OPS));
    assert_eq!(cont_step(&r, &pull(w.clone(), NEAR), false, qd + 1, &w), Ok(ContStep::PullRefund));
    assert_eq!(cont_step(&r, &pull(w.clone(), NEAR + 1), false, qd + 1, &w), Err(E_ORDER_OPS));
    assert_eq!(cont_step(&r, &pull(w.clone(), NEAR), true, qd + 1, &w), Err(E_ORDER_OPS));
    // other tokens / zero / states
    assert_eq!(cont_step(&r, &pull(a("usdc.near"), 1000), true, T0, &w), Err(E_ORDER_OPS));
    assert_eq!(cont_step(&r, &pull(q(), 0), true, T0, &w), Err("E_BAD_OP"));
    for st in [RouteState::Pulled, RouteState::Done, RouteState::Held, RouteState::Refunded] {
        let mut r2 = r.clone();
        r2.state = st;
        assert_eq!(cont_step(&r2, &pull(q(), 1000), true, T0, &w), Err("E_NO_ORDER"));
    }
    // sell: pull wNEAR within [q_min, q_quoted x (1+slip)], never a swap
    let s = route(RouteKind::IntentsSell);
    assert_eq!(cont_step(&s, &pull(w.clone(), 990), false, T0, &w), Ok(ContStep::PullSell));
    assert_eq!(cont_step(&s, &pull(w.clone(), 989), false, T0, &w), Err("E_CONT_AMOUNT"));
    assert_eq!(cont_step(&s, &pull(w.clone(), 1011), false, T0, &w), Err("E_CONT_AMOUNT"));
    assert_eq!(cont_step(&s, &pull(w.clone(), 1000), true, T0, &w), Err(E_ORDER_OPS));
    assert_eq!(cont_step(&s, &pull(q(), NEAR), false, qd + 1, &w), Ok(ContStep::PullRefund));
}

// ======================= mocked contract: lock, routes, relayer rule =======================

const STORAGE_BYTES: u64 = 1_000;

fn ctx_at(pred: &str, pk: Option<PublicKey>, now: u64, height: u64) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .block_height(height)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    testing_env!(b.build());
}

fn cb_ctx(results: Vec<PromiseResult>, height: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 10)
            .block_height(height)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results
    );
}

fn account() -> TradingAccount {
    ctx_at("tt.near", None, T0, 100);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx_at("tt.near", None, T0, 100);
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(3 * NEAR), daily_cap_yocto: U128(9 * NEAR) },
        allow(),
        wrap(),
        None,
        None,
        None,
    )
}

fn panics<F: FnOnce() + std::panic::UnwindSafe>(f: F) -> String {
    let e = std::panic::catch_unwind(f).expect_err("expected panic");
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

fn exec(c: &mut TradingAccount, ops: Vec<Op>, id: &str) {
    c.execute(
        crate::tests::out_regs(c, None, ops),
        id.into(),
        U64(env::block_timestamp() + 60 * NS_PER_SEC),
        U128(3 * NEAR),
    );
}

fn chain_ops() -> Vec<Op> {
    vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(chain(100, 110, 50)))]
}

fn st_of(rid: &str) -> ChainSt {
    // the chain state the execute scheduled (on_chain_start's args)
    let rs = get_created_receipts();
    let r = rs.iter().rev().find(|r| r.receiver_id == me()).expect("callback receipt");
    match &r.actions[0] {
        MockAction::FunctionCallWeight { method_name, args, .. } => {
            // v1.7 (WP3): the execute dispatches the lean `on_chain_measured`; its args are a `ChainSt` the 1.6.0
            // step callbacks (still callable, I7) take too
            assert!(method_name == b"on_chain_start" || method_name == b"on_chain_measured");
            let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
            let st: ChainSt = near_sdk::serde_json::from_value(v["st"].clone()).unwrap();
            assert_eq!(st.rid, rid);
            st
        }
        x => panic!("{x:?}"),
    }
}

fn ok_u(v: u128) -> PromiseResult {
    PromiseResult::Successful(format!("\"{v}\"").into_bytes())
}

#[test]
fn chain_execute_takes_lock_and_q_busy_refuses_other_trades() {
    let mut c = account();
    ctx_at(me().as_str(), None, T0 + 1, 100);
    exec(&mut c, chain_ops(), "r1");
    assert_eq!(c.get_q_lock(q()).map(|x| x.0), Some("r1".to_string()));
    let rs = get_created_receipts();
    // view on q, then on_chain_start
    assert!(rs.iter().any(|r| r.receiver_id == q()));
    let _ = st_of("r1");
    // a second Chain on the same q, and a plain swap touching q: E_Q_BUSY, nothing moved
    ctx_at(me().as_str(), None, T0 + 2, 101);
    let mut c2 = c;
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c2, chain_ops(), "r2"))), E_Q_BUSY);
    let sell_q = vec![Op::FtTransferCall {
        token: q(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(10),
        msg: classic(6065, "zec.omft.near", "wrap.near", None, 5),
        gas: U64(80 * TGAS),
    }];
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c2, sell_q.clone(), "r3"))), E_Q_BUSY);
    // the lock expires after LOCK_TTL_BLOCKS
    ctx_at(me().as_str(), None, T0 + 3, 100 + LOCK_TTL_BLOCKS);
    exec(&mut c2, sell_q, "r4");
    assert!(c2.get_q_lock(q()).is_none());
}

fn run_to_start() -> (TradingAccount, ChainSt) {
    let mut c = account();
    ctx_at(me().as_str(), None, T0 + 1, 100);
    exec(&mut c, chain_ops(), "r1");
    let st = st_of("r1");
    (c, st)
}

/// WP5b Q-E: a 1.6.0-shaped Chain receipt (`on_chain_start`, started by 1.6.0 code with 1.6.0's budgets) is asked for
/// exactly 1.6.0's step budgets by this code, GAS_CHAIN_CB_160 10 per step callback (cca18512 chain/exec.rs:101-105:
/// leg1 = 10 + view 5 + mid + 2 actions, mid = 10 + leg 2 + 10 + 2 actions), never the raised GAS_CHAIN_CB: more
/// than the receipt holds would fail the promise mid-Chain.
#[test]
fn a_160_shaped_chain_receipt_keeps_160_step_budgets() {
    assert_eq!((GAS_CHAIN_CB_160, GAS_CHAIN_CB), (10, 21));
    let l2 = 80;
    let mid = 10 + l2 + 10 + 2 * GAS_ACTION;
    let leg1 = 10 + GAS_CHAIN_VIEW + mid + 2 * GAS_ACTION;
    let (mut c, st) = run_to_start();
    cb_ctx(vec![ok_u(7)], 101);
    c.on_chain_start(st);
    assert_eq!(cb_gas_of("on_chain_leg1"), leg1 * TGAS, "on_chain_leg1 gets 1.6.0's {leg1} TGas");
    let st = next_st("on_chain_leg1");
    cb_ctx(vec![ok_u(NEAR)], 102);
    c.on_chain_leg1(st);
    assert_eq!(cb_gas_of("on_chain_mid"), mid * TGAS, "on_chain_mid gets 1.6.0's {mid} TGas");
}

#[test]
fn chain_unlocks_on_every_terminal_path() {
    // 1: view failed -> failed swap, spend back
    let (mut c, st) = run_to_start();
    cb_ctx(vec![PromiseResult::Failed], 101);
    c.on_chain_start(st);
    assert!(c.get_q_lock(q()).is_none());
    assert!(get_logs().iter().any(|l| l.contains("\"settled\"") && l.contains("\"used\":\"0\"")));

    // 2: leg 1 failed
    let (mut c, st) = run_to_start();
    cb_ctx(vec![ok_u(7)], 101);
    c.on_chain_start(st);
    let st = next_st("on_chain_leg1");
    cb_ctx(vec![PromiseResult::Failed], 102);
    c.on_chain_leg1(st);
    assert!(c.get_q_lock(q()).is_none());

    // 3: leg 1 ok, delta below min_mid -> held (route stored), unlocked, leg-1 fee earned
    let (mut c, st) = run_to_start();
    cb_ctx(vec![ok_u(7)], 101);
    c.on_chain_start(st);
    let st = next_st("on_chain_leg1");
    cb_ctx(vec![ok_u(NEAR)], 102);
    c.on_chain_leg1(st);
    let st = next_st("on_chain_mid");
    cb_ctx(vec![ok_u(7 + 99)], 103);
    c.on_chain_mid(st);
    assert!(c.get_q_lock(q()).is_none());
    let r = c.get_route("r1".into()).unwrap();
    assert_eq!((r.state, r.credited.0), (RouteState::Held, 99));
    assert!(get_logs().iter().any(|l| l.contains("route_held") && l.contains("below_mid")));
    assert!(get_logs()
        .iter()
        .any(|l| l.contains("\"settled\"") && l.contains(&format!("\"fee\":\"{}\"", NEAR / 100))));

    // 4: delta above max_mid is capped (a third-party transfer mid-route is never spent)
    let (mut c, st) = run_to_start();
    cb_ctx(vec![ok_u(7)], 101);
    c.on_chain_start(st);
    let st = next_st("on_chain_leg1");
    cb_ctx(vec![ok_u(NEAR)], 102);
    c.on_chain_leg1(st);
    let st = next_st("on_chain_mid");
    cb_ctx(vec![ok_u(7 + 5_000)], 103);
    c.on_chain_mid(st);
    let rs = get_created_receipts();
    let leg2 = rs.iter().find(|r| r.receiver_id == q()).unwrap();
    match &leg2.actions[0] {
        MockAction::FunctionCallWeight { args, .. } => {
            let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
            assert_eq!(v["amount"], "110", "credited = min(delta, max_mid)");
            assert_eq!(v["receiver_id"], "dclv2.ref-labs.near");
        }
        x => panic!("{x:?}"),
    }
    let st = next_st("on_chain_settled");
    assert_eq!(c.get_q_lock(q()).map(|x| x.0), Some("r1".into()), "held through leg 2");
    // 5: leg 2 failed -> held(leg2_failed), unlocked
    cb_ctx(vec![PromiseResult::Failed], 104);
    let mut c5 = c;
    c5.on_chain_settled(st.clone());
    assert!(c5.get_q_lock(q()).is_none());
    assert_eq!(c5.get_route("r1".into()).unwrap().credited.0, 110);
    assert!(get_logs().iter().any(|l| l.contains("leg2_failed")));
}

#[test]
fn chain_done_path_unlocks_and_charges_leg1_fee() {
    let (mut c, st) = run_to_start();
    cb_ctx(vec![ok_u(0)], 101);
    c.on_chain_start(st);
    let st = next_st("on_chain_leg1");
    cb_ctx(vec![ok_u(NEAR / 2)], 102);
    c.on_chain_leg1(st);
    let st = next_st("on_chain_mid");
    cb_ctx(vec![ok_u(105)], 103);
    c.on_chain_mid(st);
    let st = next_st("on_chain_settled");
    cb_ctx(vec![ok_u(105)], 104);
    c.on_chain_settled(st);
    assert!(c.get_q_lock(q()).is_none());
    assert!(c.get_route("r1".into()).is_none(), "a finished chain stores no route");
    // leg 1 used half: fee pro rata
    assert!(get_logs()
        .iter()
        .any(|l| l.contains("\"settled\"") && l.contains(&format!("\"fee\":\"{}\"", NEAR / 200))));
    assert!(get_logs().iter().any(|l| l.contains("route_done")));
}

fn next_st(method: &str) -> ChainSt {
    let rs = get_created_receipts();
    let r = rs
        .iter()
        .rev()
        .find(|r| r.receiver_id == me() && matches!(&r.actions[0], MockAction::FunctionCallWeight { method_name, .. } if method_name == method.as_bytes()))
        .unwrap_or_else(|| panic!("no {method} in {rs:?}"));
    match &r.actions[0] {
        MockAction::FunctionCallWeight { args, .. } => {
            let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
            near_sdk::serde_json::from_value(v["st"].clone()).unwrap()
        }
        _ => unreachable!(),
    }
}

#[test]
fn routes_table_bounded_at_16() {
    let _c = account();
    for i in 0..MAX_OPEN_ROUTES {
        save_route(&format!("r{i}"), &route(RouteKind::IntentsBuy)).unwrap();
    }
    assert_eq!(save_route("r16", &route(RouteKind::IntentsBuy)), Err("E_ROUTES_FULL"));
    // a finished route frees its slot
    let mut done = route(RouteKind::IntentsBuy);
    done.state = RouteState::Done;
    save_route("r0", &done).unwrap();
    save_route("r16", &route(RouteKind::IntentsBuy)).unwrap();
    assert_eq!(route_index().len(), MAX_OPEN_ROUTES);
}

fn relayer_pk() -> PublicKey {
    "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap()
}

fn with_relayer() -> TradingAccount {
    let mut c = account();
    ctx_at("owner.near", None, T0, 100);
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .build());
    c.owner_set_automation_key(relayer_pk(), U128(NEAR), None, None);
    cb_ctx(vec![PromiseResult::Successful(vec![])], 100);
    c.on_automation_set(relayer_pk(), None, None, None, None);
    c
}

fn intents_swap() -> IntentsSwap {
    IntentsSwap {
        signed_quote: stable(&Value::Object(buy_quote(NEAR, T0))),
        signature: "ed25519:1111111111111111111111111111111111111111111111111111111111111111".into(),
        q: q(),
        cont: ContTerms {
            token_out: a("jensen.near"),
            dexes: vec![a("dclv2.ref-labs.near")],
            min_final: U128(50),
        },
        cont_deadline_ns: U64(T0 + 600 * NS_PER_SEC),
    }
}

#[test]
fn relayer_can_never_fund_1click() {
    let mut c = with_relayer();
    // a plain buy order the relayer may fire
    ctx_at(me().as_str(), None, T0 + 1, 100);
    let id = c.place_order(
        wrap(),
        a("jensen.near"),
        U128(NEAR),
        U128(50),
        String::new(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a("dclv2.ref-labs.near")],
    );
    // IntentsSwap in an order fire: E_ORDER_OPS (before any quote check)
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 2, 100);
    let mut c2 = c;
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c2.execute_order(
            id,
            crate::tests::out_regs(
                &c2,
                Some(id.0),
                vec![Op::NearDeposit { amount: U128(NEAR) }, Op::IntentsSwap(intents_swap())]
            ),
            None,
            crate::tests::rev(id)
        ))),
        E_ORDER_OPS
    );
    // from a device fire too (a fresh order: a mocked panic doesn't revert `pending`)
    ctx_at(me().as_str(), None, T0 + 3, 100);
    let id2 = c2.place_order(
        wrap(),
        a("jensen.near"),
        U128(NEAR),
        U128(50),
        String::new(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a("dclv2.ref-labs.near")],
    );
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c2.execute_order(
            id2,
            crate::tests::out_regs(&c2, Some(id2.0), vec![Op::IntentsSwap(intents_swap())]),
            None,
            crate::tests::rev(id2)
        ))),
        E_ORDER_OPS
    );
    // a continuation can't carry one either
    let rid = "cont-route";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    let cid = new_cont(rid);
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 4, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c2.execute_order(
            U64(cid),
            crate::tests::out_regs(&c2, Some(cid), vec![Op::IntentsSwap(intents_swap())]),
            None,
            crate::tests::rev(U64(cid))
        ))),
        E_ORDER_OPS
    );
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c2.execute_order(
            U64(cid),
            crate::tests::out_regs(
                &c2,
                Some(cid),
                vec![Op::IntentsPull(pull(q(), 1000)), Op::IntentsSwap(intents_swap())]
            ),
            None,
            crate::tests::rev(U64(cid))
        ))),
        E_ORDER_OPS
    );
    // IntentsPull is continuation-only
    ctx_at(me().as_str(), None, T0 + 5, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(&mut c2, vec![Op::IntentsPull(pull(q(), 1))], "p"))),
        "E_BAD_OP"
    );
}

/// C70-83 guard (not a red: passes on 4d1b41f15 too): a continuation leaves no remainder for the dust floor to
/// measure. Its leg 2 filling part (used 400 of the 1,000 Q pulled) ends the route Held (`route_held{reason:
/// leg2_failed}`), its continuation's fire record goes with it, and the next fire finds no order (E_NO_ORDER):
/// nothing stays orderable, so nothing can loop. The only reduce site is an order settle's (lib.rs settle_fee).
#[test]
fn c70_83_continuation_partial_ends_held_no_remainder() {
    let mut c = with_relayer();
    let rid = "buy-dust";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont(rid);
    let swap = Op::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    let fire = |c: &mut TradingAccount| {
        c.execute_order(
            U64(cid),
            crate::tests::out_regs(c, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), swap.clone()]),
            None,
            crate::tests::rev(U64(cid)),
        )
    };
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 1, 100);
    fire(&mut c);
    assert_ne!(crate::fires::Rf::load(cid), crate::fires::Rf::default(), "the relayer fire is recorded");
    cb_ctx(vec![ok_u(1000)], 101);
    let leg = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    c.on_cont_pulled(rid.into(), pull(q(), 1000), Some(leg.clone()), None, None, None, None);
    // leg 2 used 400 of 1,000: a partial
    cb_ctx(vec![ok_u(400)], 102);
    c.on_cont_swapped(rid.into(), U128(1000), leg, None, None);
    let r = c.get_route(rid.into()).unwrap();
    assert_eq!((r.state, r.spent.0), (RouteState::Held, 400));
    assert_eq!(
        crate::fires::Rf::load(cid),
        crate::fires::Rf::default(),
        "the fire record goes with the route"
    );
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 3, 103);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| fire(&mut c))), "E_NO_ORDER");
}

#[test]
fn continuation_relayer_pull_swap_then_pending_then_done() {
    let c = with_relayer();
    let rid = "buy-1";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont(rid);
    assert!(cid >= CONT_BASE);
    let swap = Op::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    // outside the stored terms: another DEX, another output, a lower bound, another amount
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 1, 100);
    let bad_dex = Op::FtTransferCall {
        token: q(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(1000),
        msg: classic(7000, "zec.omft.near", "jensen.near", None, 50),
        gas: U64(80 * TGAS),
    };
    let mut c1 = c;
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c1.execute_order(
            U64(cid),
            crate::tests::out_regs(&c1, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), bad_dex.clone()]),
            None,
            crate::tests::rev(U64(cid))
        ))),
        E_ORDER_MISMATCH
    );
    let low = Op::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 49),
        gas: U64(80 * TGAS),
    };
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c1.execute_order(
            U64(cid),
            crate::tests::out_regs(&c1, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), low.clone()]),
            None,
            crate::tests::rev(U64(cid))
        ))),
        "E_ORDER_MIN_OUT"
    );
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c1.execute_order(
            U64(cid),
            crate::tests::out_regs(&c1, Some(cid), vec![Op::IntentsPull(pull(q(), 999)), swap.clone()]),
            None,
            crate::tests::rev(U64(cid))
        ))),
        E_ORDER_MISMATCH
    );
    // the stored terms: pull + swap
    c1.execute_order(
        U64(cid),
        crate::tests::out_regs(&c1, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), swap.clone()]),
        None,
        crate::tests::rev(U64(cid)),
    );
    let rs = get_created_receipts();
    assert!(rs.iter().any(|r| r.receiver_id == a("intents.near")));
    assert_eq!(c1.get_q_lock(q()).map(|x| x.0), Some(rid.to_string()));
    // a second fire while in flight
    ctx_at(me().as_str(), None, T0 + 2, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c1.execute_order(
            U64(cid),
            crate::tests::out_regs(&c1, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), swap.clone()]),
            None,
            crate::tests::rev(U64(cid))
        ))),
        "E_ORDER_PENDING"
    );
    // pull ok (intents returns the amount withdrawn) -> escrowed fee paid, swap scheduled
    cb_ctx(vec![ok_u(1000)], 101);
    let leg = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    c1.on_cont_pulled(rid.into(), pull(q(), 1000), Some(leg.clone()), None, None, None, None);
    assert_eq!(escrow_total(), 0);
    assert!(get_created_receipts().iter().any(|r| r.receiver_id == a("fees.near")));
    // swap ok -> Done, unlocked
    cb_ctx(vec![ok_u(1000)], 102);
    c1.on_cont_swapped(rid.into(), U128(1000), leg, None, None);
    let r = c1.get_route(rid.into()).unwrap();
    assert_eq!((r.state, r.credited.0, r.spent.0), (RouteState::Done, 1000, 1000));
    assert!(c1.get_q_lock(q()).is_none());
    // Done routes can't be fired again
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 3, 102);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c1.execute_order(
            U64(cid),
            crate::tests::out_regs(&c1, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), swap.clone()]),
            None,
            crate::tests::rev(U64(cid))
        ))),
        "E_NO_ORDER"
    );
}

#[test]
fn continuation_failed_pull_keeps_route_and_unlocks() {
    let mut c = with_relayer();
    let rid = "buy-2";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    let cid = new_cont(rid);
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 1, 100);
    let swap = Op::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), swap]),
        None,
        crate::tests::rev(U64(cid)),
    );
    cb_ctx(vec![PromiseResult::Failed], 101);
    c.on_cont_pulled(rid.into(), pull(q(), 1000), None, None, None, None, None);
    let r = c.get_route(rid.into()).unwrap();
    assert_eq!((r.state, r.pending, r.credited.0), (RouteState::Funded, false, 0));
    assert!(c.get_q_lock(q()).is_none());
    // after the deadline: pull-to-hold only
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 601 * NS_PER_SEC, 102);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(q(), 1000))]),
        None,
        crate::tests::rev(U64(cid)),
    );
    cb_ctx(vec![ok_u(1000)], 103);
    c.on_cont_pulled(rid.into(), pull(q(), 1000), None, None, None, None, None);
    let r = c.get_route(rid.into()).unwrap();
    assert_eq!((r.state, r.credited.0), (RouteState::Held, 1000));
    assert!(c.get_q_lock(q()).is_none());
}

#[test]
fn intents_swap_device_execute_funds_and_escrows() {
    let mut c = account();
    // unsigned by a configured key -> E_QUOTE_SIG, nothing written (v1.6.1: with no owner config
    // the compiled-in 1Click key is checked, was E_ONECLICK_UNSET)
    ctx_at(me().as_str(), None, T0 + 1, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![Op::IntentsSwap(intents_swap())], "i0"))),
        "E_QUOTE_SIG"
    );
    let sk = SigningKey::from_bytes(&[7u8; 32]);
    let pk = format!("ed25519:{}", near_sdk::bs58::encode(sk.verifying_key().to_bytes()).into_string());
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .build());
    c.owner_set_oneclick_config(vec![pk], 300, None, None);
    let mut s = intents_swap();
    let msg = crate::intents::signed_message(s.signed_quote.as_bytes());
    s.signature =
        format!("ed25519:{}", near_sdk::bs58::encode(sk.sign(msg.as_bytes()).to_bytes()).into_string());
    // a bad signature
    let mut bad = s.clone();
    bad.signature = "ed25519:1111111111111111111111111111111111111111111111111111111111111111".into();
    ctx_at(me().as_str(), None, T0 + 1, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![Op::IntentsSwap(bad.clone())], "i1"))),
        "E_QUOTE_SIG"
    );
    // cont rules
    let mut b2 = s.clone();
    b2.cont_deadline_ns = U64(T0 + CONT_MAX_NS + 2);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![Op::IntentsSwap(b2.clone())], "i2"))),
        "E_BAD_OP"
    );
    let mut b3 = s.clone();
    b3.cont.dexes = vec![a("unknown.near")];
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![Op::IntentsSwap(b3.clone())], "i3"))),
        "E_BAD_DEX"
    );
    // good: counts toward trade caps (not the withdraw window), escrows the fee, funds the address
    exec(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, Op::IntentsSwap(s.clone())], "i4");
    assert_eq!(escrow_total(), NEAR / 100);
    assert_eq!(c.get_day().spent_yocto.0, NEAR + NEAR / 100, "a trade: the funded wNEAR + the escrowed fee");
    let r = c.get_route("i4".into()).unwrap();
    assert_eq!(
        (r.kind, r.state, r.q_min.0, r.q_quoted.0),
        (RouteKind::IntentsBuy, RouteState::Funded, 990, 1000)
    );
    assert!(r.cont_id.0 >= CONT_BASE);
    let rs = get_created_receipts();
    let f = rs.iter().find(|r| r.receiver_id == wrap() && matches!(&r.actions[0], MockAction::FunctionCallWeight{method_name,..} if method_name == b"ft_transfer_call")).unwrap();
    match &f.actions[0] {
        MockAction::FunctionCallWeight { args, .. } => {
            let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
            assert_eq!((v["receiver_id"].as_str(), v["msg"].as_str()), (Some("intents.near"), Some(ADDR)));
        }
        _ => unreachable!(),
    }
    assert_eq!(c.get_withdraw_day().spent_yocto.0, 0, "not the withdraw window");
    // replay of the same quote
    ctx_at(me().as_str(), None, T0 + 2, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![Op::IntentsSwap(s.clone())], "i5"))),
        "E_QUOTE_REPLAY"
    );
    // funding failed -> refunded, escrow released
    cb_ctx(vec![PromiseResult::Failed], 101);
    let settle: crate::SettleArgs =
        near_sdk::serde_json::from_value(json!({"client_order_id": "i4", "amount": NEAR.to_string(),
        "counted": NEAR.to_string(), "fee": (NEAR / 100).to_string(), "day_start": "0", "proof": "wrap"}))
        .unwrap();
    c.on_route_funded("i4".into(), settle);
    assert_eq!(escrow_total(), 0);
    assert_eq!(c.get_route("i4".into()).unwrap().state, RouteState::Refunded);
}

#[test]
fn chain_order_place_with_via_and_fire() {
    let mut c = with_relayer();
    // place_order{..., via} (the optional arg rides in the same JSON args)
    let args = json!({"token_in": "wrap.near", "token_out": "jensen.near", "amount_in": NEAR.to_string(),
        "min_out": "50", "trigger_meta": "", "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
        "dexes": ["v2.ref-finance.near", "dclv2.ref-labs.near"],
        "via": {"q": "zec.omft.near", "leg1_dex": "v2.ref-finance.near", "leg2_dex": "dclv2.ref-labs.near", "min_mid": "100", "max_mid": "110"}});
    input_ctx(&args, T0 + 1);
    let id = c.place_order(
        wrap(),
        a("jensen.near"),
        U128(NEAR),
        U128(50),
        String::new(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")],
    );
    assert_eq!(c.get_order_via(id), Some(via()));
    // a plain swap can't fire a Chain order
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 2, 100);
    let plain = vec![Op::FtTransferCall {
        token: wrap(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(NEAR),
        msg: classic(1, "wrap.near", "jensen.near", None, 50),
        gas: U64(80 * TGAS),
    }];
    let mut c2 = c;
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c2.execute_order(
            id,
            crate::tests::out_regs(&c2, Some(id.0), plain.clone()),
            None,
            crate::tests::rev(id)
        ))),
        E_ORDER_OPS
    );
    // min_final below the order's floor
    let mut low = chain(100, 110, 50);
    low.min_final = U128(49);
    low.leg2 = leg2(49);
    // (order floor 50) -> E_ORDER_MIN_OUT; the stored legs fire
    let r = panics(std::panic::AssertUnwindSafe(|| {
        c2.execute_order(
            id,
            crate::tests::out_regs(
                &c2,
                Some(id.0),
                vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(low.clone()))],
            ),
            None,
            crate::tests::rev(id),
        )
    }));
    assert_eq!(r, "E_ORDER_MIN_OUT");
    // (a mocked panic keeps `pending`: a fresh order for the good fire)
    ctx_at(me().as_str(), None, T0 + 3, 100);
    input_ctx(&args, T0 + 3);
    let id2 = c2.place_order(
        wrap(),
        a("jensen.near"),
        U128(NEAR),
        U128(50),
        String::new(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")],
    );
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 4, 100);
    // v1.7 (WP1, X-25): a relayer Chain fire may register its Q
    c2.execute_order(
        id2,
        crate::tests::out_regs(
            &c2,
            Some(id2.0),
            vec![
                Op::StorageDeposit { token: q(), amount: U128(1_250_000_000_000_000_000_000) },
                Op::NearDeposit { amount: U128(NEAR) },
                Op::Chain(Box::new(chain(100, 110, 50))),
            ],
        ),
        None,
        crate::tests::rev(id2),
    );
    let (n_checks, gate): (u64, crate::DclGate) = get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == me())
        .flat_map(|r| r.actions.iter())
        .find_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, .. }
                if method_name == b"on_dcl_storage_checked" =>
            {
                near_sdk::borsh::from_slice(args).ok()
            }
            _ => None,
        })
        .expect("DCL storage check scheduled");
    cb_ctx(vec![PromiseResult::Successful(br#"{"total":"1"}"#.to_vec())], 101);
    c2.on_dcl_storage_checked(n_checks, gate);
    assert_eq!(c2.get_q_lock(q()).map(|x| x.0), Some(format!("order:{}", id2.0)));
    // cancel removes the stored legs
    ctx_at(me().as_str(), None, T0 + 5, 100);
    c2.cancel_order(id);
    assert_eq!(c2.get_order_via(id), None);
}

fn input_ctx(args: &Value, now: u64) {
    let mut vc = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
        .build();
    vc.input = args.to_string().into_bytes().into();
    testing_env!(vc);
}

// ======================= rev 2: Shards legs (tokens paired with a non-NEAR quote) =======================

const SH: &str = "l000105.factory.shardsmarket.near";

fn shards_buy_leg(amount: u128, min: u128, gas: u64) -> ChainLeg {
    ChainLeg::ShardsBuy { token: a(SH), amount: U128(amount), min_out: U128(min), gas: U64(gas * TGAS) }
}

fn shards_sell_leg(amount: u128, min: u128, gas: u64) -> ChainLeg {
    ChainLeg::ShardsSell { token: a(SH), amount: U128(amount), min_out: U128(min), gas: U64(gas * TGAS) }
}

fn q_to_wrap(min: u128) -> ChainLeg {
    ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(0),
        msg: classic(6065, "zec.omft.near", "wrap.near", None, min),
        gas: U64(80 * TGAS),
    }
}

#[test]
fn shards_legs_plan_both_ways() {
    // NEAR -> Q (Rhea) -> Shards token (paid in Q)
    let mut c = chain(100, 110, 50);
    c.leg2 = shards_buy_leg(0, 50, 50);
    let p = check(&c).unwrap();
    assert_eq!((p.token_in.as_str(), p.token_out.as_str()), ("wrap.near", SH));
    let l2 = p.l2.unwrap();
    assert_eq!((l2.dex.as_str(), l2.token_in.as_str()), (SH, "zec.omft.near"));
    assert_eq!((p.counted, p.fee), (NEAR, NEAR / 100), "fee on the NEAR leg");
    // Shards token -> Q (sell + withdraw_quote batch) -> NEAR (Rhea)
    let c = Chain {
        leg1: shards_sell_leg(1_000, 100, 40),
        leg2: q_to_wrap(50),
        q: q(),
        min_mid: U128(100),
        max_mid: U128(200),
        min_final: U128(50),
    };
    let p = check(&c).unwrap();
    assert_eq!((p.token_in.as_str(), p.token_out.as_str()), (SH, "wrap.near"));
    assert_eq!(p.l1.out, "zec.omft.near");
    assert_eq!(p.l1.gas, (40 + GAS_SHARDS_Q_WITHDRAW) * TGAS, "the withdraw is budgeted");
    assert_eq!((p.counted, p.fee), (0, 0), "sell fee: bps x min_final (50 x 1% = 0)");
}

#[test]
fn shards_legs_rules() {
    // wrong side
    let mut c = chain(100, 110, 50);
    c.leg1 = shards_buy_leg(NEAR, 100, 50);
    assert_eq!(check(&c), Err(E_CHAIN_LEG), "ShardsBuy is leg 2 only");
    let mut c = chain(100, 110, 50);
    c.leg2 = shards_sell_leg(0, 50, 40);
    assert_eq!(check(&c), Err(E_CHAIN_LEG), "ShardsSell is leg 1 only");
    // leg 2 amount is the contract's
    let mut c = chain(100, 110, 50);
    c.leg2 = shards_buy_leg(1, 50, 50);
    assert_eq!(check(&c), Err(E_CHAIN_LEG2_AMOUNT));
    // not under an allowlisted ShardsToken factory
    let mut c = chain(100, 110, 50);
    c.leg2 = ChainLeg::ShardsBuy {
        token: a("l1.factory-shardsmarket.near"),
        amount: U128(0),
        min_out: U128(50),
        gas: U64(50 * TGAS),
    };
    assert_eq!(check(&c), Err("E_BAD_DEX"));
    let mut c = chain(100, 110, 50);
    c.leg2 = ChainLeg::ShardsBuy {
        token: a("a.b.factory.shardsmarket.near"),
        amount: U128(0),
        min_out: U128(50),
        gas: U64(50 * TGAS),
    };
    assert_eq!(check(&c), Err("E_BAD_DEX"), "one label only");
    // bounds
    let mut c = chain(100, 110, 50);
    c.leg2 = shards_buy_leg(0, 0, 50);
    assert_eq!(check(&c), Err("E_BAD_OP"));
    let mut c = chain(100, 110, 50);
    // v1.7 (WP3): the family ceiling (250) in the Chain; the venue's setting binds at the dispatch
    c.leg2 = shards_buy_leg(0, 50, 251);
    assert_eq!(check(&c), Err("E_GAS"));
    let mut c = chain(100, 110, 50);
    c.leg2 = shards_buy_leg(0, 50, crate::MIN_SWAP_GAS - 1);
    assert_eq!(check(&c), Err("E_GAS"));
    let sell = |amount: u128, min: u128, gas: u64| Chain {
        leg1: shards_sell_leg(amount, min, gas),
        leg2: q_to_wrap(50),
        q: q(),
        min_mid: U128(100),
        max_mid: U128(200),
        min_final: U128(50),
    };
    assert_eq!(check(&sell(0, 100, 40)), Err("E_BAD_OP"));
    assert_eq!(check(&sell(1_000, 99, 40)), Err(E_CHAIN_MID), "sell bound below min_mid");
    assert_eq!(check(&sell(1_000, 100, crate::MAX_SWAP_GAS_SHARDS_SELL + 1)), Err("E_GAS"));
    // the same token on both legs (sell it for Q, buy it back): same venue
    let mut c = sell(1_000, 100, 40);
    c.leg2 = shards_buy_leg(0, 50, 50);
    assert_eq!(check(&c), Err(E_CHAIN_SAME_DEX));
}

#[test]
fn shards_sell_leg_is_one_batch_to_the_token() {
    let mut c = account();
    ctx_at(me().as_str(), None, T0 + 1, 100);
    let ch = Chain {
        leg1: shards_sell_leg(1_000, 100, 40),
        leg2: q_to_wrap(50),
        q: q(),
        min_mid: U128(100),
        max_mid: U128(200),
        min_final: U128(50),
    };
    exec(&mut c, vec![Op::Chain(Box::new(ch))], "sx");
    let st = st_of("sx");
    cb_ctx(vec![ok_u(0)], 101);
    c.on_chain_start(st);
    let rs = get_created_receipts();
    let r = rs.iter().find(|r| r.receiver_id == a(SH)).expect("a receipt to the token");
    let names: Vec<String> = r
        .actions
        .iter()
        .map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, attached_deposit, .. } => {
                assert_eq!(attached_deposit.as_yoctonear(), 1);
                let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
                assert!(v.get("recipient_id").is_none(), "never a recipient");
                String::from_utf8(method_name.clone()).unwrap()
            }
            x => panic!("{x:?}"),
        })
        .collect();
    assert_eq!(names, ["sell_exact_in", "withdraw_quote"]);
}

#[test]
fn chain_and_intents_swap_tokens_are_storage_targets() {
    // rev 2: a StorageDeposit for the Chain's output / the IntentsSwap continuation's output
    let mut c = account();
    ctx_at(me().as_str(), None, T0 + 1, 100);
    let mut ch = chain(100, 110, 50);
    ch.leg2 = shards_buy_leg(0, 50, 50);
    let reg = |t: &str| Op::StorageDeposit { token: a(t), amount: U128(1_250_000_000_000_000_000_000) };
    exec(
        &mut c,
        vec![
            reg(SH),
            reg("zec.omft.near"),
            Op::NearDeposit { amount: U128(NEAR) },
            Op::Chain(Box::new(ch.clone())),
        ],
        "st1",
    );
    ctx_at(me().as_str(), None, T0 + 2, 100 + LOCK_TTL_BLOCKS);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(
            &mut c,
            vec![reg("other.near"), Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch.clone()))],
            "st2"
        ))),
        "E_STORAGE_TARGET"
    );
}

// ======================= v1.6.0 internal review (docs/audit/v160-internal-review.md) =======================
// Each test is the review's PoC (docs/audit/v160-internal-review-pocs/review-pocs.patch) with its
// assertion flipped to the fixed behaviour: it fails on 020c6cd1 and passes with the fix.
mod review_v160 {
    use super::*;

    fn cb_at(results: Vec<PromiseResult>, height: u64, now: u64, balance: u128) {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .account_balance(NearToken::from_yoctonear(balance))
                .block_timestamp(now)
                .block_height(height)
                .storage_usage(STORAGE_BYTES)
                .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            results
        );
    }

    fn fee_paid() -> bool {
        get_created_receipts().iter().any(|r| r.receiver_id == a("fees.near"))
    }

    fn place_chain_order(c: &mut TradingAccount, via: Value, now: u64) -> U64 {
        let args = json!({"token_in": "wrap.near", "token_out": "jensen.near", "amount_in": NEAR.to_string(),
            "min_out": "50", "trigger_meta": "", "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
            "dexes": ["v2.ref-finance.near", "dclv2.ref-labs.near"], "via": via});
        input_ctx(&args, now);
        c.place_order(
            wrap(),
            a("jensen.near"),
            U128(NEAR),
            U128(50),
            String::new(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")],
        )
    }

    fn via_json(min_mid: u128, max_mid: u128) -> Value {
        json!({"q": "zec.omft.near", "leg1_dex": "v2.ref-finance.near", "leg2_dex": "dclv2.ref-labs.near",
            "min_mid": min_mid.to_string(), "max_mid": max_mid.to_string()})
    }

    /// V16-01 (High): the relayer can't pick the leg-1 bound of a Chain order. min_mid below the
    /// stored one, a leg-1 msg bound below it, or max_mid above the stored one = E_ORDER_MID, and
    /// the order stays open. A fire within the stored terms runs.
    #[test]
    fn r01_relayer_chain_order_leg1_bound_is_stored() {
        let mut c = with_relayer();
        // (a mocked panic doesn't revert `pending`: one order per refused fire)
        let fire = |c: &mut TradingAccount, ch: Chain| {
            let id = place_chain_order(c, via_json(100, 110), T0 + 1);
            ctx_at(me().as_str(), Some(relayer_pk()), T0 + 2, 100);
            panics(std::panic::AssertUnwindSafe(|| {
                c.execute_order(
                    id,
                    crate::tests::out_regs(
                        c,
                        Some(id.0),
                        vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))],
                    ),
                    None,
                    crate::tests::rev(id),
                )
            }))
        };
        // the PoC fire: min_mid = 1, leg-1 bound 1, max_mid = u128::MAX / 2
        let poc = Chain {
            leg1: leg1(NEAR, 1),
            leg2: leg2(50),
            q: q(),
            min_mid: U128(1),
            max_mid: U128(u128::MAX / 2),
            min_final: U128(50),
        };
        assert_eq!(fire(&mut c, poc), E_ORDER_MID);
        let mut high = chain(100, 111, 50);
        high.max_mid = U128(111);
        assert_eq!(fire(&mut c, high), E_ORDER_MID, "max_mid above the stored bound");
        assert_eq!(c.get_orders().len(), 2, "the orders stay open");
        // the stored terms fire
        let id = place_chain_order(&mut c, via_json(100, 110), T0 + 1);
        ctx_at(me().as_str(), Some(relayer_pk()), T0 + 3, 100);
        c.execute_order(
            id,
            crate::tests::out_regs(
                &c,
                Some(id.0),
                vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(chain(100, 110, 50)))],
            ),
            None,
            crate::tests::rev(id),
        );
        let (n_checks, gate): (u64, crate::DclGate) = get_created_receipts()
            .iter()
            .filter(|r| r.receiver_id == me())
            .flat_map(|r| r.actions.iter())
            .find_map(|x| match x {
                MockAction::FunctionCallWeight { method_name, args, .. }
                    if method_name == b"on_dcl_storage_checked" =>
                {
                    near_sdk::borsh::from_slice(args).ok()
                }
                _ => None,
            })
            .expect("DCL storage check scheduled");
        cb_ctx(vec![PromiseResult::Successful(br#"{"total":"1"}"#.to_vec())], 101);
        c.on_dcl_storage_checked(n_checks, gate);
        assert_eq!(c.get_q_lock(q()).map(|x| x.0), Some(format!("order:{}", id.0)));
    }

    #[test]
    fn r01_via_needs_the_leg1_bound() {
        let mut c = with_relayer();
        for bad in [via_json(0, 110), via_json(100, 99)] {
            let r = panics(std::panic::AssertUnwindSafe(|| {
                place_chain_order(&mut c, bad.clone(), T0 + 1);
            }));
            assert_eq!(r, "E_BAD_ORDER", "{bad}");
        }
        // an old-shape via (no bound) is refused as malformed JSON
        let old = json!({"q": "zec.omft.near", "leg1_dex": "v2.ref-finance.near", "leg2_dex": "dclv2.ref-labs.near"});
        let r = panics(std::panic::AssertUnwindSafe(|| {
            place_chain_order(&mut c, old.clone(), T0 + 1);
        }));
        assert_eq!(r, "E_BAD_ORDER");
    }

    fn curve_chain(quote: Option<AccountId>) -> Chain {
        let tok = "abc.umbrafun.near";
        Chain {
            leg1: ChainLeg::CurveBuy(venues::CurveTrade {
                venue: a(tok),
                market: None,
                quote,
                amount: U128(NEAR),
                min_out: U128(100),
                max_out: None,
                gas: U64(80 * TGAS),
                setup: false,
            }),
            leg2: ChainLeg::FtTransferCall {
                token: a(tok),
                receiver_id: a("dclv2.ref-labs.near"),
                amount: U128(0),
                msg: dcl(&[&format!("{tok}|jensen.near|10000")], "jensen.near", 50),
                gas: U64(80 * TGAS),
            },
            q: a(tok),
            min_mid: U128(100),
            max_mid: U128(110),
            min_final: U128(50),
        }
    }

    /// Runs a Chain to on_chain_mid; `refund(allowance)` = liquid NEAR that came back after leg 1.
    fn leg1_charged(ch: Chain, id: &str, refund: impl Fn(u128) -> u128) -> Option<u128> {
        let mut c = account();
        ctx_at(me().as_str(), None, T0 + 1, 100);
        exec(&mut c, vec![Op::Chain(Box::new(ch))], id);
        let st = st_of(id);
        cb_ctx(vec![ok_u(0)], 101);
        c.on_chain_start(st);
        let st = next_st("on_chain_leg1");
        let liquid = st.liquid.unwrap().0;
        let allowance = st.allowance.expect("set at dispatch").0;
        assert!(allowance > 0);
        let locked = u128::from(STORAGE_BYTES) * env::storage_byte_cost().as_yoctonear();
        cb_at(vec![PromiseResult::Successful(vec![])], 102, T0 + 10, liquid + locked + refund(allowance));
        c.on_chain_leg1(st);
        let st = next_st("on_chain_mid");
        st.charged.map(|x| x.0)
    }

    /// V16-04 (Medium): `quote: "wrap.near"` on a Chain curve buy is the same NEAR leg as
    /// `quote: None`: the fee is charged and the reserve check sees the whole deposit.
    #[test]
    fn r04_chain_curve_buy_quote_wrap_pays_fee_and_reserve() {
        let (m, w, al, r) = (me(), wrap(), allow(), a("fees.near"));
        let e = env_at(&m, &w, &al, &r, T0);
        let p = check_chain(&e, &curve_chain(Some(wrap())), false, None).unwrap();
        assert_eq!((p.counted, p.fee), (NEAR, NEAR / 100));
        assert_eq!(p.native_out, NEAR, "run's reserve check sees the planned deposit");
        assert_eq!(leg1_charged(curve_chain(Some(wrap())), "fw", |_| 0), Some(NEAR / 100), "fee charged");
        assert_eq!(leg1_charged(curve_chain(None), "fw0", |_| 0), Some(NEAR / 100), "control: quote None");
    }

    /// V16-09 (Low): the tx's own gas refunds (<= the allowance) no longer lower the leg-1 fee.
    #[test]
    fn r09_chain_leg1_gas_refunds_are_not_a_pad_refund() {
        // the PoC's 0.03 N, and the whole allowance: the fee is not lowered
        let gas_refund = 30_000_000_000_000_000_000_000;
        assert_eq!(leg1_charged(curve_chain(None), "g1", |_| gas_refund), Some(NEAR / 100));
        assert_eq!(leg1_charged(curve_chain(None), "g0", |a| a), Some(NEAR / 100));
        // a real pad refund on top of the allowance still lowers it pro rata
        assert_eq!(leg1_charged(curve_chain(None), "g2", |a| NEAR / 2 + a), Some(NEAR / 200));
    }

    /// V16-17 (Info): q = wNEAR Chains are refused (no NEAR leg; a payable leg 2 would attach
    /// native NEAR measured from a wNEAR delta).
    #[test]
    fn r17_q_wnear_chain_refused() {
        let mut ch = chain(100, 110, 50);
        ch.q = wrap();
        assert_eq!(check(&ch), Err(E_CHAIN_LEG));
    }

    fn held_chain(c: &mut TradingAccount, id: &str, h: u64) {
        ctx_at(me().as_str(), None, T0 + h, h);
        let mut ch = chain(100, 110, 50);
        ch.leg1 = leg1(NEAR / 10, 100);
        exec(c, vec![Op::NearDeposit { amount: U128(NEAR / 10) }, Op::Chain(Box::new(ch))], id);
        let st = st_of(id);
        cb_ctx(vec![ok_u(0)], h + 1);
        c.on_chain_start(st);
        let st = next_st("on_chain_leg1");
        cb_ctx(vec![ok_u(NEAR / 10)], h + 2);
        c.on_chain_leg1(st);
        let st = next_st("on_chain_mid");
        cb_ctx(vec![ok_u(99)], h + 3); // below min_mid -> held
        c.on_chain_mid(st);
    }

    fn signed_swap(c: &mut TradingAccount, now: u64) -> IntentsSwap {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = format!("ed25519:{}", near_sdk::bs58::encode(sk.verifying_key().to_bytes()).into_string());
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("owner.near"))
            .signer_account_id(a("owner.near"))
            .attached_deposit(NearToken::from_yoctonear(1))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(now)
            .storage_usage(STORAGE_BYTES)
            .build());
        c.owner_set_oneclick_config(vec![pk], 300, None, None);
        let mut s = intents_swap();
        s.signed_quote = stable(&Value::Object(buy_quote(NEAR, now)));
        s.cont_deadline_ns = U64(now + 600 * NS_PER_SEC);
        let msg = crate::intents::signed_message(s.signed_quote.as_bytes());
        s.signature =
            format!("ed25519:{}", near_sdk::bs58::encode(sk.sign(msg.as_bytes()).to_bytes()).into_string());
        s
    }

    /// V16-05 (Medium): held routes take no slot: after 16 (and more) held Chains an IntentsSwap
    /// still runs. The held listing is capped (oldest unlisted, its record freed).
    #[test]
    fn r05_held_routes_do_not_brick_intents_swap() {
        let mut c = account();
        for i in 0..(MAX_OPEN_ROUTES as u64 + 2) {
            held_chain(&mut c, &format!("h{i}"), 200 + i * 10);
        }
        assert!(c.get_routes().iter().all(|(_, r)| r.state == RouteState::Held));
        let now = T0 + 1_000;
        let s = signed_swap(&mut c, now);
        ctx_at(me().as_str(), None, now, 900);
        exec(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, Op::IntentsSwap(s)], "i-new");
        assert_eq!(c.get_route("i-new".into()).unwrap().state, RouteState::Funded);
    }

    #[test]
    fn r05_in_flight_slots_and_held_listing_cap() {
        let _c = account();
        for i in 0..MAX_OPEN_ROUTES {
            save_route(&format!("f{i}"), &route(RouteKind::IntentsBuy)).unwrap();
        }
        assert!(!route_slot_free());
        assert_eq!(save_route("f16", &route(RouteKind::IntentsBuy)), Err("E_ROUTES_FULL"));
        // held routes still fit, the listing keeps at most MAX_HELD_LISTED of them
        let mut held = route(RouteKind::Chain);
        held.state = RouteState::Held;
        for i in 0..(MAX_HELD_LISTED + 3) {
            save_route(&format!("held{i}"), &held).unwrap();
        }
        let idx = route_index();
        assert_eq!(idx.len(), MAX_OPEN_ROUTES + MAX_HELD_LISTED);
        assert!(!idx.contains(&"held0".to_string()), "oldest held unlisted");
        assert!(load_route("held0").is_none(), "its record is freed (B5, CTO ruling 2)");
        // an in-flight route that ends frees its slot
        let mut done = route(RouteKind::IntentsBuy);
        done.state = RouteState::Done;
        save_route("f0", &done).unwrap();
        assert!(route_slot_free());
    }

    fn buy_route_fired(c: &mut TradingAccount, rid: &str, ops: Vec<Op>, now: u64) -> u64 {
        save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
        escrow_add(NEAR / 100);
        crate::save_route_spend(rid, c.day.start_ns, NEAR, NEAR / 100);
        let cid = new_cont(rid);
        ctx_at(me().as_str(), None, now, 100);
        c.execute_order(
            U64(cid),
            crate::tests::out_regs(c, Some(cid), ops),
            None,
            crate::tests::rev(U64(cid)),
        );
        cid
    }

    /// V16-06 (Medium): ft_withdraw returning "0" (a failed transfer refunded inside intents) is
    /// not a delivery: route unchanged, escrow kept, no fee, no leg-2 spend.
    #[test]
    fn r06_ft_withdraw_zero_is_not_delivery() {
        let mut c = account();
        let swap = Op::FtTransferCall {
            token: q(),
            receiver_id: a("dclv2.ref-labs.near"),
            amount: U128(1000),
            msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
            gas: U64(80 * TGAS),
        };
        buy_route_fired(&mut c, "buy-zero", vec![Op::IntentsPull(pull(q(), 1000)), swap], T0 + 1);
        let leg = ChainLeg::FtTransferCall {
            token: q(),
            receiver_id: a("dclv2.ref-labs.near"),
            amount: U128(1000),
            msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
            gas: U64(80 * TGAS),
        };
        cb_ctx(vec![PromiseResult::Successful(b"\"0\"".to_vec())], 101);
        c.on_cont_pulled("buy-zero".into(), pull(q(), 1000), Some(leg), None, None, None, None);
        assert_eq!(escrow_total(), NEAR / 100, "escrow kept");
        assert!(!fee_paid());
        let r = c.get_route("buy-zero".into()).unwrap();
        assert_eq!((r.state, r.credited.0, r.pending), (RouteState::Funded, 0, false));
        assert!(c.get_q_lock(q()).is_none());
        assert!(get_created_receipts().iter().all(|x| x.receiver_id != q()), "no leg-2 spend");
        assert!(get_logs().iter().any(|l| l.contains("route_pull_failed")));
    }

    /// V16-06: a partial return pulls and swaps only what arrived.
    #[test]
    fn r06_partial_pull_uses_the_returned_amount() {
        let mut c = account();
        let swap = Op::FtTransferCall {
            token: q(),
            receiver_id: a("dclv2.ref-labs.near"),
            amount: U128(1000),
            msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
            gas: U64(80 * TGAS),
        };
        buy_route_fired(&mut c, "buy-part", vec![Op::IntentsPull(pull(q(), 1000)), swap], T0 + 1);
        let leg = ChainLeg::FtTransferCall {
            token: q(),
            receiver_id: a("dclv2.ref-labs.near"),
            amount: U128(1000),
            msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
            gas: U64(80 * TGAS),
        };
        cb_ctx(vec![ok_u(400)], 101);
        c.on_cont_pulled("buy-part".into(), pull(q(), 1000), Some(leg), None, None, None, None);
        assert_eq!(c.get_route("buy-part".into()).unwrap().credited.0, 400);
        let rs = get_created_receipts();
        let t = rs.iter().find(|x| x.receiver_id == q()).expect("leg 2");
        match &t.actions[0] {
            MockAction::FunctionCallWeight { args, .. } => {
                let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
                assert_eq!(v["amount"], "400");
            }
            x => panic!("{x:?}"),
        }
    }

    /// V16-07 (Medium): a 1-yocto (or any partial) refund pull is refused at fire time: it must
    /// bring back >= funded x (1 - slippage).
    #[test]
    fn r07_one_yocto_refund_pull_refused() {
        let mut c = account();
        let rid = "buy-dodge";
        save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
        escrow_add(NEAR / 100);
        crate::save_route_spend(rid, c.day.start_ns, NEAR, NEAR / 100);
        let cid = new_cont(rid);
        let after_quote = route(RouteKind::IntentsBuy).quote_deadline_ns.0 + 1;
        ctx_at(me().as_str(), None, after_quote, 100);
        let min = NEAR - NEAR / 100; // slippage 100 bps
        for x in [1, min - 1] {
            assert_eq!(
                panics(std::panic::AssertUnwindSafe(|| c.execute_order(
                    U64(cid),
                    crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(wrap(), x))]),
                    None,
                    crate::tests::rev(U64(cid))
                ))),
                E_ORDER_OPS
            );
        }
        assert_eq!(escrow_total(), NEAR / 100);
        assert!(!fee_paid());
        assert_eq!(c.get_route(rid.into()).unwrap().state, RouteState::Funded);
    }

    fn refund_setup(c: &mut TradingAccount, rid: &str) -> (u64, u64) {
        save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
        escrow_add(NEAR / 100);
        crate::save_route_spend(rid, c.day.start_ns, NEAR, NEAR / 100);
        let cid = new_cont(rid);
        let t = route(RouteKind::IntentsBuy).quote_deadline_ns.0 + 1;
        (cid, t)
    }

    /// V16-07: a full refund pull first checks the delivery (Q) is absent from the intents
    /// balance; Q there (>= q_min) = refused, the route unchanged.
    #[test]
    fn r07_refund_refused_while_delivery_present() {
        let mut c = account();
        let (cid, t) = refund_setup(&mut c, "rq");
        ctx_at(me().as_str(), None, t, 100);
        c.execute_order(
            U64(cid),
            crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(wrap(), NEAR))]),
            None,
            crate::tests::rev(U64(cid)),
        );
        let rs = get_created_receipts();
        let v = rs.iter().find(|x| x.receiver_id == a("intents.near")).unwrap();
        match &v.actions[0] {
            MockAction::FunctionCallWeight { method_name, args, .. } => {
                assert_eq!(method_name, b"mt_balance_of");
                let j: Value = near_sdk::serde_json::from_slice(args).unwrap();
                assert_eq!(j["token_id"], "nep141:zec.omft.near");
            }
            x => panic!("{x:?}"),
        }
        cb_at(vec![ok_u(990)], 101, t + 10, 10 * NEAR);
        c.on_cont_refund_check("rq".into(), pull(wrap(), NEAR), None, None, None);
        let r = c.get_route("rq".into()).unwrap();
        assert_eq!((r.state, r.pending), (RouteState::Funded, false));
        assert!(get_created_receipts().iter().all(|x| x.receiver_id != a("intents.near")), "no pull");
        assert!(get_logs().iter().any(|l| l.contains("route_refund_refused")));
        assert_eq!(escrow_total(), NEAR / 100);
    }

    /// V16-10 (Low): Kelytra (and Nearrr buys) can't be Chain / continuation / Chain-order legs.
    #[test]
    fn r10_callback_chain_venues_refused_as_legs() {
        let mut al = allow();
        al.push(Dex { id: a("exchange.kelytradevs.near"), kind: DexKind::Kelytra });
        let (m, w, r) = (me(), wrap(), a("fees.near"));
        let e = env_at(&m, &w, &al, &r, T0);
        let kel = venues::CurveTrade {
            venue: a("exchange.kelytradevs.near"),
            market: Some("0".into()),
            quote: None,
            amount: U128(1000),
            min_out: U128(100),
            max_out: None,
            gas: U64(crate::tests::KEL_SELL_TGAS * TGAS),
            setup: false,
        };
        // the PoC Chain (Kelytra sell, q = wNEAR)
        let poc = Chain {
            leg1: ChainLeg::CurveSell(kel.clone()),
            leg2: ChainLeg::FtTransferCall {
                token: wrap(),
                receiver_id: a("dclv2.ref-labs.near"),
                amount: U128(0),
                msg: dcl(&["wrap.near|jensen.near|2000"], "jensen.near", 50),
                gas: U64(20 * TGAS),
            },
            q: wrap(),
            min_mid: U128(100),
            max_mid: U128(110),
            min_final: U128(50),
        };
        assert_eq!(check_chain(&e, &poc, false, None).err(), Some(E_CHAIN_LEG));
        // the leg itself, whatever q
        assert_eq!(leg_info(&e, &ChainLeg::CurveSell(kel.clone()), false).err(), Some(E_CHAIN_LEG));
        let kel_buy = venues::CurveTrade { gas: U64(crate::tests::KEL_BUY_TGAS * TGAS), ..kel }; // Kelytra buy floor
        assert_eq!(leg_info(&e, &ChainLeg::CurveBuy(kel_buy), false).err(), Some(E_CHAIN_LEG));
        // a Nearrr buy (tax view -> buy chain)
        let nearrr = venues::CurveTrade {
            venue: a("nearrr-fun.near"),
            market: Some("tok.nearrr-fun.near".into()),
            quote: None,
            amount: U128(NEAR),
            min_out: U128(100),
            max_out: None,
            gas: U64(NEARRR_BUY_GAS), // V16-02: the chain declares 216; 1.7.0 its plan (E_GAS first)
            setup: false,
        };
        assert_eq!(leg_info(&e, &ChainLeg::CurveBuy(nearrr), false).err(), Some(E_CHAIN_LEG));
        // Chain orders and continuation terms
        let d = vec![a("exchange.kelytradevs.near"), a("dclv2.ref-labs.near")];
        let v = OrderVia {
            q: q(),
            leg1_dex: a("exchange.kelytradevs.near"),
            leg2_dex: a("dclv2.ref-labs.near"),
            min_mid: U128(100),
            max_mid: U128(110),
        };
        assert_eq!(check_via(&v, &wrap(), &a("jensen.near"), &d, &me()), Ok(()));
        assert_eq!(check_via_venues(&v, &al), Err(E_CHAIN_LEG));
        let mut s = intents_swap();
        s.cont.dexes = vec![a("exchange.kelytradevs.near")];
        assert_eq!(
            super::super::exec::check_intents_swap(&e, &s, false, 75 * 3_600 * 1_000_000_000).err(),
            Some(E_CHAIN_LEG)
        );
    }

    // V16-07 / V16-08: need the lib.rs review-fix hunks (docs/venues-hooks.md "Review fixes (V16-xx)")
    /// V16-07: a proven refund releases fee and spend pro rata to what came back (the part
    /// 1Click kept is paid).
    #[test]
    fn r07_proven_refund_releases_pro_rata() {
        let mut c = account();
        c.day.spent_yocto = 5 * NEAR;
        let (cid, t) = refund_setup(&mut c, "rp");
        ctx_at(me().as_str(), None, t, 100);
        c.execute_order(
            U64(cid),
            crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(wrap(), NEAR))]),
            None,
            crate::tests::rev(U64(cid)),
        );
        cb_at(vec![ok_u(0)], 101, t + 10, 10 * NEAR);
        c.on_cont_refund_check("rp".into(), pull(wrap(), NEAR), None, None, None);
        assert!(get_created_receipts().iter().any(|x| x.receiver_id == a("intents.near")), "pull sent");
        // intents returns 99.5% of the funded amount
        let back = NEAR - NEAR / 200;
        cb_at(vec![ok_u(back)], 102, t + 20, 10 * NEAR);
        let spent = c.day.spent_yocto;
        c.on_cont_pulled("rp".into(), pull(wrap(), NEAR), None, None, None, None, None);
        assert_eq!(c.get_route("rp".into()).unwrap().state, RouteState::Refunded);
        assert_eq!(escrow_total(), 0);
        let kept_fee = NEAR / 100 - crate::policy::mul_div(NEAR / 100, back, NEAR);
        let paid: u128 = get_created_receipts()
            .iter()
            .filter(|r| r.receiver_id == a("fees.near"))
            .flat_map(|r| r.actions.iter())
            .map(|x| match x {
                MockAction::Transfer { deposit, .. } => deposit.as_yoctonear(),
                _ => 0,
            })
            .sum();
        assert_eq!(paid, kept_fee, "the unrefunded part of the fee is paid");
        let released = crate::policy::mul_div(NEAR + NEAR / 100, back, NEAR);
        assert_eq!(spent - c.day.spent_yocto, released, "spend back pro rata");
    }

    /// V16-07: while a buy route is Funded, the device can't move its tokens out of intents.
    #[test]
    fn r07_withdraw_from_intents_blocked_for_route_tokens() {
        let mut c = account();
        save_route("live", &route(RouteKind::IntentsBuy)).unwrap();
        ctx_at(me().as_str(), None, T0 + 1, 100);
        for t in [q(), wrap()] {
            assert_eq!(
                panics(std::panic::AssertUnwindSafe(|| c.withdraw_from_intents(t.clone(), U128(1)))),
                "E_Q_BUSY"
            );
        }
        c.withdraw_from_intents(a("usdc.near"), U128(1));
    }

    /// V16-08 (Low): a live route's id can't be reused (its escrow would be orphaned), and a
    /// device execute can't take the `order:` id space.
    #[test]
    fn r08_route_id_reuse_refused() {
        let mut c = account();
        save_route("x", &route(RouteKind::IntentsBuy)).unwrap();
        escrow_add(NEAR / 100);
        ctx_at(me().as_str(), None, T0 + 200 * NS_PER_SEC, 300);
        assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, chain_ops(), "x"))), "E_ROUTE_EXISTS");
        assert_eq!(c.get_route("x".into()).unwrap().kind, RouteKind::IntentsBuy, "not overwritten");
        ctx_at(me().as_str(), None, T0 + 201 * NS_PER_SEC, 301);
        assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, chain_ops(), "order:7"))), "E_BAD_OP");
        // a finished route's id may be reused
        let mut done = route(RouteKind::IntentsBuy);
        done.state = RouteState::Done;
        save_route("y", &done).unwrap();
        ctx_at(me().as_str(), None, T0 + 202 * NS_PER_SEC, 302);
        exec(&mut c, chain_ops(), "y");
    }
}

// ======================= queue-contract WP5b: the Held index `rh` =======================
// The Held cap reads the listed Held ids from `rh` and loads no route (1.6.0 and 83446f4d8 loaded every listed route,
// ~0.087 TGas each, inside on_chain_settled / on_cont_pulled). `rh` is read raw here, so these rows also run against
// that code: there `rh` is never written, and the equality with the full scan (the old count) fails.
mod wp5b_held_index {
    use super::*;

    fn rh() -> Vec<String> {
        env::storage_read(b"rh").map(|b| near_sdk::borsh::from_slice(&b).unwrap()).unwrap_or_default()
    }

    /// The oracle: the old cap's own count, every listed route loaded, in `ri` order.
    fn held_scan() -> Vec<String> {
        route_index()
            .into_iter()
            .filter(|id| load_route(id).is_some_and(|r| r.state == RouteState::Held))
            .collect()
    }

    fn check(step: &str) {
        assert_eq!(rh(), held_scan(), "{step}");
        assert!(rh().len() <= MAX_HELD_LISTED, "{step}");
    }

    fn held() -> Route {
        Route { state: RouteState::Held, ..route(RouteKind::Chain) }
    }

    fn unlisted() -> Vec<String> {
        get_logs().into_iter().filter(|l| l.contains("\"route_unlisted\"")).collect()
    }

    #[test]
    fn rh_equals_the_listed_held_routes_across_add_leave_cap_expire_migrate() {
        let _c = account();
        for i in 0..4 {
            save_route(&format!("f{i}"), &route(RouteKind::IntentsBuy)).unwrap();
        }
        check("funded only");
        save_route("h0", &held()).unwrap();
        check("add");
        // a route listed before goes Held at its `ri` place: before h0
        save_route("f1", &held()).unwrap();
        check("funded -> held");
        assert_eq!(rh(), vec!["f1".to_string(), "h0".to_string()]);
        save_route("h0", &held()).unwrap();
        check("held -> held");
        save_route("f1", &Route { state: RouteState::Pulled, ..route(RouteKind::Chain) }).unwrap();
        check("held -> pulled");
        save_route("h0", &Route { state: RouteState::Done, ..held() }).unwrap();
        check("held -> done (unlisted)");
        for i in 1..=(MAX_HELD_LISTED + 8) {
            save_route(&format!("h{i}"), &held()).unwrap();
            check(&format!("cap h{i}"));
        }
        assert_eq!(rh().len(), MAX_HELD_LISTED);
        // the oldest listed route goes Held at the full cap: it stays, the oldest other one is unlisted
        save_route("f1", &held()).unwrap();
        check("cap, an older route");
        assert_eq!(rh()[0], "f1");
        // an unlisted Held route that ends: nothing to drop
        save_route("h1", &Route { state: RouteState::Refunded, ..held() }).unwrap();
        check("unlisted held -> refunded");
        // expiry closes the Funded routes (f0, f2, f3) only
        ctx_at("tt.near", None, T0 + 900 * NS_PER_SEC + 25 * 3_600 * NS_PER_SEC, 200);
        expire_routes(&a("fees.near"), 32, 0);
        check("expire");
        assert_eq!(route_index(), held_scan(), "only Held left listed");
        // a 1.6.0 account keeps no `rh`: migrate builds it from the listed routes, in `ri` order
        let want = held_scan();
        env::storage_remove(b"rh");
        migrate_routes();
        check("migrate");
        assert_eq!(rh(), want);
        // a stale `rh` (a reinstall) is rebuilt exactly
        env::storage_write(b"rh", &near_sdk::borsh::to_vec(&vec!["gone".to_string()]).unwrap());
        migrate_routes();
        check("migrate, stale");
        // none Held left: `rh` is removed
        for id in route_index() {
            save_route(&id, &Route { state: RouteState::Done, ..held() }).unwrap();
        }
        check("all done");
        assert!(!env::storage_has_key(b"rh"));
    }

    /// B5 (CTO ruling 2, 27 Nov): the 33rd Held save unlists the oldest and frees its record; `route_unlisted`
    /// carries its q and amount (credited - spent, as its `route_held` said), so the event is where it is read.
    #[test]
    fn the_33rd_held_save_unlists_and_frees_the_oldest_with_its_q_and_amount() {
        let _c = account();
        save_route("h0", &Route { credited: U128(700), spent: U128(200), ..held() }).unwrap();
        for i in 1..MAX_HELD_LISTED {
            save_route(&format!("h{i}"), &held()).unwrap();
        }
        assert!(unlisted().is_empty());
        let rec = [b"rt".as_slice(), b"h0"].concat();
        let bytes = (rec.len() + env::storage_read(&rec).unwrap().len() + 40) as u64;
        let before = env::storage_usage();
        save_route(&format!("h{MAX_HELD_LISTED}"), &held()).unwrap();
        assert_eq!(
            unlisted(),
            vec![
                r#"EVENT_JSON:{"standard":"nttrade","version":"1","event":"route_unlisted","data":{"id":"h0","q":"zec.omft.near","amount":"500"}}"#
            ]
        );
        assert!(!route_index().contains(&"h0".to_string()));
        assert!(load_route("h0").is_none() && !env::storage_has_key(&rec), "its record is freed");
        // the new record (as big as h0's at these ids) in, h0's out: `ri` and `rh` the same length
        let new = [b"rt".as_slice(), format!("h{MAX_HELD_LISTED}").as_bytes()].concat();
        let added = (new.len() + env::storage_read(&new).unwrap().len() + 40) as u64;
        let id_gap = 2 * (format!("h{MAX_HELD_LISTED}").len() - 2) as u64;
        assert_eq!(env::storage_usage(), before + added + id_gap - bytes, "h0's bytes freed");
        assert_eq!(rh(), (1..=MAX_HELD_LISTED).map(|i| format!("h{i}")).collect::<Vec<_>>());
    }

    /// The max-input fill's 64 Funded routes listed, each record unreadable: loading any of them fails E_STATE
    /// (F2), so a Held save that completes (up to and past the cap) loaded none.
    #[test]
    fn a_held_save_with_64_funded_listed_loads_no_route() {
        let _c = account();
        let mut idx: Vec<String> = (0..64).map(|i| format!("f{i}")).collect();
        env::storage_write(b"ri", &near_sdk::borsh::to_vec(&idx).unwrap());
        for id in &idx {
            env::storage_write(&[b"rt".as_slice(), id.as_bytes()].concat(), &[0xff]);
        }
        for i in 0..=MAX_HELD_LISTED {
            save_route(&format!("h{i}"), &held()).unwrap();
        }
        idx.extend((1..=MAX_HELD_LISTED).map(|i| format!("h{i}")));
        assert_eq!(route_index(), idx);
        assert_eq!(rh(), (1..=MAX_HELD_LISTED).map(|i| format!("h{i}")).collect::<Vec<_>>());
        assert_eq!(unlisted().len(), 1);
    }
}

// ======================= queue-contract WP5b: the in-flight index `rp` =======================
// `in_flight_count` counts the 16 slots from `rp` (K_ROUTE_FLIGHT) and loads no route: at 1798301c9 it loaded every
// listed route (~0.087 TGas each, 96 at the code's bound) inside on_chain_measured (`route_slot_free`) and
// on_chain_funded (a new Funded route's `save_route`). Both indexes are read raw here (`rp` = borsh
// Vec<(String, u64, Option<u64>)>) and every other symbol exists at 1798301c9, so this row runs there too: `rp` is
// never written, and the first listed Funded / Pulled save fails `rp` against the scan (`rh` and the count hold).
mod wp5b_flight_index {
    use super::*;

    type Entry = (String, u64, Option<u64>);
    type Stats = [usize; 8];
    const STAT: [&str; 8] = [
        "E_ROUTES_FULL at 16 in flight",
        "a time-expiry close",
        "a strand close",
        "a Held-cap unlist",
        "a partial sweep batch",
        "a migrate of an old-layout record",
        "a pending set",
        "a time or height boundary",
    ];
    /// `listing_room`'s ceiling (`max_listed_routes` 64): a save that would take a 65th listed Funded / Pulled route
    /// is skipped, as the callers refuse a new route past it (E_ROUTES_FULL before `save_route`); Held routes are
    /// capped on their own (MAX_HELD_LISTED), so `ri` stays within the code's 64 + 32, under MIGRATE_ROUTE_READS.
    const LISTED: usize = 64;
    /// Expired as `abandon_reserving` saves it (the owner's force pull, chain/exec.rs:1673-1675)
    const STATES: [RouteState; 8] = [
        RouteState::Funded,
        RouteState::Funded,
        RouteState::Pulled,
        RouteState::Held,
        RouteState::Held,
        RouteState::Done,
        RouteState::Refunded,
        RouteState::Expired,
    ];
    const KINDS: [RouteKind; 3] = [RouteKind::IntentsBuy, RouteKind::IntentsSell, RouteKind::Chain];

    /// `ctx_at` with room in `storage_usage`: the mocked VM subtracts an overwritten value's length from it, and
    /// `ctx_at`'s 1,000 B is less than `rp` at 64 entries (~1.5 kB) or `ri` at 96.
    fn at(now: u64, height: u64) {
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("tt.near"))
            .signer_account_id(a("tt.near"))
            .account_balance(NearToken::from_yoctonear(1_000 * NEAR))
            .block_timestamp(now)
            .block_height(height)
            .storage_usage(1_000_000)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build());
    }

    fn raw(k: &[u8]) -> Option<Vec<u8>> {
        env::storage_read(k)
    }

    fn rp() -> Vec<Entry> {
        raw(b"rp").map(|b| near_sdk::borsh::from_slice(&b).unwrap()).unwrap_or_default()
    }

    fn rh() -> Vec<String> {
        raw(b"rh").map(|b| near_sdk::borsh::from_slice(&b).unwrap()).unwrap_or_default()
    }

    fn flying(r: &Route) -> bool {
        matches!(r.state, RouteState::Funded | RouteState::Pulled)
    }

    fn listed() -> Vec<(String, Route)> {
        route_index().into_iter().filter_map(|id| load_route(&id).map(|r| (id, r))).collect()
    }

    /// The oracle, a full scan of `ri` (every listed route loaded, as the old count did): the listed Held ids, the
    /// listed in-flight entries as the CTO's terms define them (until: `expires_at` for a Funded route not pending,
    /// u64::MAX while pending or Pulled; the fire's height while pending), and the old count,
    /// `in_flight(r.state) && !r.expired(now)`.
    fn scan() -> (Vec<String>, Vec<Entry>, usize) {
        let now = env::block_timestamp();
        let (mut held, mut fl, mut count) = (vec![], vec![], 0);
        for (id, r) in listed() {
            if r.state == RouteState::Held {
                held.push(id);
            } else if flying(&r) {
                let until =
                    if r.state == RouteState::Funded && !r.pending { r.expires_at() } else { u64::MAX };
                fl.push((id, until, r.pending.then_some(r.pending_height.0)));
                count += usize::from(!r.expired(now));
            }
        }
        (held, fl, count)
    }

    /// After every step: `rh` and `rp` equal the scan, `rp`'s entries still in flight (by the stored fields alone)
    /// number the old count, and so does `in_flight_count`.
    fn check(step: &str) {
        let (held, fl, count) = scan();
        let (got_h, got_f) = (rh(), rp());
        assert_eq!(got_h, held, "{step}: rh");
        assert_eq!(got_f, fl, "{step}: rp");
        let (now, height) = (env::block_timestamp(), env::block_height());
        let live = got_f
            .iter()
            .filter(|(_, until, ph)| match ph {
                Some(p) => height < p.saturating_add(STRAND_BLOCKS),
                None => now <= *until,
            })
            .count();
        assert_eq!(live, count, "{step}: rp's live entries");
        assert_eq!(in_flight_count(), count, "{step}: in_flight_count");
        assert!(got_h.len() <= MAX_HELD_LISTED, "{step}: rh past its cap");
        assert!(route_index().len() <= LISTED + MAX_HELD_LISTED, "{step}: ri past the code's bound");
    }

    /// `save_route` as its callers reach it, its outcome checked: E_ROUTES_FULL exactly when a route entering flight
    /// finds the old count at 16, and then nothing written.
    fn save(id: &str, r: Route, st: &mut Stats) {
        let now = env::block_timestamp();
        let is_listed = route_index().iter().any(|x| x == id);
        let old = if is_listed { load_route(id) } else { None };
        let was_flying = old.as_ref().is_some_and(flying);
        if flying(&r) && !was_flying && listed().iter().filter(|(_, o)| flying(o)).count() >= LISTED {
            return;
        }
        let was = old.is_some_and(|o| flying(&o) && !o.expired(now));
        let full = flying(&r) && !was && scan().2 >= MAX_OPEN_ROUTES;
        let before = [raw(b"ri"), raw(b"rh"), raw(b"rp")];
        let got = save_route(id, &r);
        if full {
            assert_eq!(got, Err("E_ROUTES_FULL"), "save {id}");
            assert_eq!(
                [raw(b"ri"), raw(b"rh"), raw(b"rp")],
                before,
                "save {id}: a refused save writes nothing"
            );
            st[0] += 1;
        } else {
            assert_eq!(got, Ok(()), "save {id} {:?}", r.state);
        }
        if get_logs().iter().any(|l| l.contains("\"route_unlisted\"")) {
            st[3] += 1;
        }
        check(&format!("save {id} {:?} pending {}", r.state, r.pending));
    }

    /// `expire_routes(batch)`: it closes the oldest `batch` of the routes the scan reads as expired.
    fn sweep(batch: usize, st: &mut Stats) {
        let now = env::block_timestamp();
        let expired: Vec<(String, bool)> =
            listed().into_iter().filter(|(_, r)| r.expired(now)).map(|(id, r)| (id, r.pending)).collect();
        expire_routes(&a("fees.near"), batch, 0);
        let after = route_index();
        let closed: Vec<&(String, bool)> = expired.iter().filter(|(id, _)| !after.contains(id)).collect();
        assert_eq!(closed.len(), expired.len().min(batch), "sweep {batch}");
        // W20: candidates from `rp`, oldest listed first: exactly the first of the scan's expired routes in `ri` order
        assert!(
            closed.iter().zip(&expired).all(|(c, e)| c.0 == e.0),
            "sweep {batch}: not the oldest listed first"
        );
        st[1] += usize::from(closed.iter().any(|(_, p)| !p));
        st[2] += usize::from(closed.iter().any(|(_, p)| *p));
        st[4] += usize::from(expired.len() > batch);
        check(&format!("sweep {batch}"));
    }

    /// `migrate_routes` on: 0 the indexes as kept; 1 none (a 1.6.0 account); 2 stale ones (a reinstall after a
    /// downgrade); 3 one listed record in the pre-9a0dd084 layout (no `pending_height`: rewritten, height 0).
    fn migrate(variant: u64, pick: u64, st: &mut Stats) {
        match variant {
            0 => {}
            1 => {
                env::storage_remove(b"rh");
                env::storage_remove(b"rp");
            }
            2 => {
                env::storage_write(b"rh", &near_sdk::borsh::to_vec(&vec!["gone".to_string()]).unwrap());
                let stale: Vec<Entry> = vec![("gone".into(), 0, None), ("r00".into(), u64::MAX, Some(1))];
                env::storage_write(b"rp", &near_sdk::borsh::to_vec(&stale).unwrap());
            }
            _ => {
                let idx = route_index();
                if !idx.is_empty() {
                    let id = &idx[(pick % idx.len() as u64) as usize];
                    let k = [b"rt".as_slice(), id.as_bytes()].concat();
                    let b = env::storage_read(&k).unwrap();
                    env::storage_write(&k, &b[..b.len() - 8]);
                    st[5] += 1;
                }
            }
        }
        migrate_routes();
        check(&format!("migrate {variant}"));
    }

    /// A route of any kind and state, its deadlines up to 4 h (continuation) and 200 h more (quote) ahead, so each
    /// expiry span (24 h, 168 h) binds sometimes; pending (in flight only) from a fire up to STRAND_BLOCKS + 50 blocks
    /// ago; a route not pending keeps a random old `pending_height` (a cleared one keeps its fire's).
    fn rand_route(next: &mut impl FnMut(u64) -> u64, now: u64, height: u64) -> Route {
        let state = STATES[next(STATES.len() as u64) as usize];
        let kind = KINDS[next(3) as usize];
        let pending = matches!(state, RouteState::Funded | RouteState::Pulled) && next(3) == 0;
        let cont = now + next(4 * 3_600) * NS_PER_SEC;
        Route {
            state,
            pending,
            pending_height: U64(height.saturating_sub(next(STRAND_BLOCKS + 50))),
            cont_deadline_ns: U64(cont),
            quote_deadline_ns: U64(cont + next(200 * 3_600) * NS_PER_SEC),
            fee_escrow: U128(0),
            ..route(kind)
        }
    }

    /// One seeded sequence of at least `steps` steps on a fresh account; `rh`, `rp` and the count checked after each.
    fn run(seed: u64, steps: usize, st: &mut Stats) {
        let _c = account();
        let (mut now, mut height) = (T0, 100u64);
        let mut x = seed | 1;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let ids: Vec<String> = (0..72).map(|i| format!("r{i:02}")).collect();
        let mut step = 0;
        while step < steps {
            step += 1;
            at(now, height);
            match next(100) {
                // a save of any id in any state (new, re-saved, any transition)
                0..=29 => {
                    let id = ids[next(72) as usize].clone();
                    let r = rand_route(&mut next, now, height);
                    st[6] += usize::from(r.pending);
                    save(&id, r, st);
                }
                // a listed in-flight route's `pending` set (a fire, at this height) or cleared (its callback)
                30..=41 => {
                    let f: Vec<(String, Route)> = listed().into_iter().filter(|(_, r)| flying(r)).collect();
                    if f.is_empty() {
                        continue;
                    }
                    let (id, mut r) = f[next(f.len() as u64) as usize].clone();
                    r.pending = !r.pending;
                    if r.pending {
                        r.pending_height = U64(height);
                        st[6] += 1;
                    }
                    save(&id, r, st);
                }
                // a listed Held route leaves Held (or is saved Held again)
                42..=51 => {
                    let h: Vec<(String, Route)> =
                        listed().into_iter().filter(|(_, r)| r.state == RouteState::Held).collect();
                    if h.is_empty() {
                        continue;
                    }
                    let (id, mut r) = h[next(h.len() as u64) as usize].clone();
                    r.state = [
                        RouteState::Done,
                        RouteState::Refunded,
                        RouteState::Pulled,
                        RouteState::Funded,
                        RouteState::Held,
                    ][next(5) as usize];
                    save(&id, r, st);
                }
                // time: a few minutes, up to 2 days, or onto a Funded route's `expires_at` (its last ns in flight)
                // or one past it
                52..=63 => {
                    match next(3) {
                        0 => now += next(600) * NS_PER_SEC,
                        1 => {
                            let e: Vec<u64> = listed()
                                .into_iter()
                                .filter(|(_, r)| r.state == RouteState::Funded && !r.pending)
                                .map(|(_, r)| r.expires_at())
                                .filter(|e| *e >= now)
                                .collect();
                            if e.is_empty() {
                                now += NS_PER_SEC;
                            } else {
                                now = e[next(e.len() as u64) as usize] + next(2);
                                st[7] += 1;
                            }
                        }
                        _ => now += next(48 * 3_600) * NS_PER_SEC,
                    }
                    at(now, height);
                    check("time");
                }
                // height: a few blocks, or onto a pending route's strand bound less one, or the bound
                64..=71 => {
                    let p: Vec<u64> = listed()
                        .into_iter()
                        .filter(|(_, r)| flying(r) && r.pending)
                        .map(|(_, r)| r.pending_height.0.saturating_add(STRAND_BLOCKS))
                        .filter(|b| *b > height)
                        .collect();
                    if next(3) == 0 && !p.is_empty() {
                        height = p[next(p.len() as u64) as usize] - 1 + next(2);
                        st[7] += 1;
                    } else {
                        height += 1 + next(20);
                    }
                    at(now, height);
                    check("height");
                }
                // the sweep, a random batch
                72..=85 => sweep([1, 2, 3, 5, 8, 32][next(6) as usize], st),
                // strand-close: past a pending route's bound, then the sweep
                86..=91 => {
                    let p: Vec<u64> = listed()
                        .into_iter()
                        .filter(|(_, r)| flying(r) && r.pending)
                        .map(|(_, r)| r.pending_height.0.saturating_add(STRAND_BLOCKS))
                        .collect();
                    height = if p.is_empty() {
                        height + STRAND_BLOCKS
                    } else {
                        height.max(p[next(p.len() as u64) as usize] + next(3))
                    };
                    at(now, height);
                    sweep(32, st);
                }
                92..=97 => migrate(next(4), next(1_000), st),
                // a burst of Held saves under new ids, past MAX_HELD_LISTED (the oldest listed Held unlisted)
                98 => {
                    for _ in 0..MAX_HELD_LISTED + 2 {
                        step += 1;
                        at(now, height);
                        let id = format!("h{step:05}");
                        let r =
                            Route { state: RouteState::Held, fee_escrow: U128(0), ..route(RouteKind::Chain) };
                        save(&id, r, st);
                    }
                }
                // a burst of new Funded routes, past MAX_OPEN_ROUTES
                _ => {
                    for _ in 0..MAX_OPEN_ROUTES + 2 {
                        step += 1;
                        at(now, height);
                        let id = ids[next(72) as usize].clone();
                        let r = Route {
                            fee_escrow: U128(0),
                            cont_deadline_ns: U64(now + 3_600 * NS_PER_SEC),
                            quote_deadline_ns: U64(now + 7_200 * NS_PER_SEC),
                            ..route(KINDS[next(3) as usize])
                        };
                        save(&id, r, st);
                    }
                }
            }
        }
    }

    /// queue-contract WP5b (CTO 25 Nov 11:50Z): after every step of 4 seeded sequences of 2,500+ random steps (saves in
    /// every state and transition, pending set and cleared, Held exits, time and height moves onto the expiry and
    /// strand bounds, sweeps of random batches, strand closes, migrates of kept / absent / stale indexes and of an
    /// old-layout record), `rh` and `rp` equal the full scan of `ri` and the slot count equals the old one. Each case
    /// above is reached (counted). Red at 1798301c9: `rp` is never written (the first listed Funded / Pulled save).
    #[test]
    fn rp_and_rh_equal_the_scan_after_random_sequences() {
        let mut st: Stats = [0; 8];
        for seed in [0x5eed_0000_0001_u64, 0xa5a5_1234_9876_0002, 0x0dd_ba11_c0ff_ee03, 0x7a17_0f1e_d5b0_0004]
        {
            run(seed, 2_500, &mut st);
        }
        println!(
            "WP5b rp oracle, 4 seeds x 2,500+ steps, cases reached: {:?}",
            STAT.iter().zip(st).collect::<Vec<_>>()
        );
        for (name, n) in STAT.iter().zip(st) {
            assert!(n > 0, "never reached: {name}");
        }
    }
}

// ======================= V16-02 regression (docs/audit/v160-internal-review.md) =======================
// The review PoC `r02_near_in_full_inflow_fakes_full_refund` flipped: an unwrap in the same execute
// (a NEAR inflow landing before the settle) must never turn a real buy into "refunded".
mod review_v16_02 {
    use super::*;

    fn cb_at(results: Vec<PromiseResult>, height: u64, balance: u128) {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .account_balance(NearToken::from_yoctonear(balance))
                .block_timestamp(T0 + 10)
                .block_height(height)
                .storage_usage(STORAGE_BYTES)
                .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            results
        );
    }

    fn fee_paid() -> bool {
        get_created_receipts().iter().any(|r| r.receiver_id == a("fees.near"))
    }

    fn self_call(method: &str) -> Value {
        let rs = get_created_receipts();
        let r = rs
            .iter()
            .rev()
            .find(|r| {
                r.receiver_id == me()
                    && matches!(&r.actions[0], MockAction::FunctionCallWeight { method_name, .. } if method_name == method.as_bytes())
            })
            .unwrap_or_else(|| panic!("no {method}"));
        match &r.actions[0] {
            MockAction::FunctionCallWeight { args, .. } => near_sdk::serde_json::from_slice(args).unwrap(),
            _ => unreachable!(),
        }
    }

    fn arg<T: near_sdk::serde::de::DeserializeOwned>(v: &Value, k: &str) -> T {
        near_sdk::serde_json::from_value(v[k].clone()).unwrap()
    }

    /// A device Nearrr buy of 1 N, preceded by NearWithdraw{`inflow`} whose NEAR lands before every
    /// callback. The pad fills (`received` tokens). Returns (settled log, day spent, fee paid).
    fn nearrr_buy_with_inflow(inflow: u128, received: u128) -> (String, u128, bool) {
        let mut c = account();
        ctx_at(me().as_str(), None, T0 + 1, 100);
        let buy = venues::CurveTrade {
            venue: a("nearrr-fun.near"),
            market: Some("tok.nearrr-fun.near".into()),
            quote: None,
            amount: U128(NEAR),
            min_out: U128(100),
            max_out: None,
            gas: U64(NEARRR_BUY_GAS),
            setup: false,
        };
        let mut ops = vec![];
        if inflow > 0 {
            ops.push(Op::NearWithdraw { amount: U128(inflow) });
        }
        ops.push(Op::CurveBuy(buy));
        exec(&mut c, ops, "nb");
        assert_eq!(c.get_day().spent_yocto.0, NEAR + NEAR / 100, "execute counted spend + fee");
        let rich = 10 * NEAR + inflow;
        let v = self_call("on_nearrr_tax");
        cb_at(vec![PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec())], 101, rich);
        c.on_nearrr_tax(arg(&v, "settle"), arg(&v, "min_out"), arg(&v, "dex"), arg(&v, "label"), None);
        let v = self_call("on_nearrr_before");
        cb_at(vec![PromiseResult::Successful(b"\"0\"".to_vec())], 102, rich);
        c.on_nearrr_before(
            arg(&v, "settle"),
            arg(&v, "token"),
            arg(&v, "pad_min"),
            arg(&v, "dex"),
            None,
            None,
        );
        let v = self_call("on_nearrr_settled");
        cb_at(vec![PromiseResult::Successful(format!("\"{received}\"").into_bytes())], 103, rich);
        c.on_nearrr_settled(arg(&v, "settle"), arg(&v, "before"), arg(&v, "token"), None);
        let log = get_logs().into_iter().find(|l| l.contains("\"settled\"")).unwrap();
        (log, c.get_day().spent_yocto.0, fee_paid())
    }

    #[test]
    fn v16_02_unwrap_in_the_same_execute_is_not_a_refund() {
        let (log, spent, fee) = nearrr_buy_with_inflow(NEAR + NEAR / 10, 5_000);
        assert!(log.contains(&format!("\"used\":\"{NEAR}\"")), "{log}");
        assert_eq!(spent, NEAR + NEAR / 100, "spend kept");
        assert!(fee, "fee charged");
    }

    #[test]
    fn v16_02_control_no_inflow() {
        let (log, spent, fee) = nearrr_buy_with_inflow(0, 5_000);
        assert!(log.contains(&format!("\"used\":\"{NEAR}\"")), "{log}");
        assert_eq!(spent, NEAR + NEAR / 100);
        assert!(fee);
    }

    /// The pad refunded (no tokens: the LOCKED output token is the proof, R2-05) while an unwrap
    /// landed: nothing used, no fee, spend back. The NEAR inflow is never read.
    #[test]
    fn v16_02_real_refund_proven_by_the_locked_token() {
        let (log, spent, fee) = nearrr_buy_with_inflow(NEAR + NEAR / 10, 0);
        assert!(log.contains("\"used\":\"0\"") && log.contains("\"fee\":\"0\""), "{log}");
        assert_eq!(spent, 0, "spend back");
        assert!(!fee);
    }

    /// The review-2 PoC `r2_05_nearrr_order_refund_reopens_the_order`, now green: a relayer fire
    /// the pad refunds (no token arrived) reopens the order (UNR-A-02); a fill consumes it.
    fn relayer_fire(received: u128) -> (TradingAccount, U64) {
        let mut c = with_relayer();
        ctx_at(me().as_str(), None, T0 + 1, 100);
        let id = c.place_order(
            wrap(),
            a("tok.nearrr-fun.near"),
            U128(NEAR),
            U128(100),
            String::new(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a("nearrr-fun.near")],
        );
        ctx_at(me().as_str(), Some(relayer_pk()), T0 + 2, 100);
        c.execute_order(
            id,
            crate::tests::out_regs(
                &c,
                Some(id.0),
                vec![Op::CurveBuy(venues::CurveTrade {
                    venue: a("nearrr-fun.near"),
                    market: Some("tok.nearrr-fun.near".into()),
                    quote: None,
                    amount: U128(NEAR),
                    min_out: U128(100),
                    max_out: None,
                    gas: U64(NEARRR_BUY_GAS),
                    setup: false,
                })],
            ),
            None,
            crate::tests::rev(id),
        );
        let v = self_call("on_nearrr_tax");
        cb_ctx(vec![PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec())], 101);
        c.on_nearrr_tax(arg(&v, "settle"), arg(&v, "min_out"), arg(&v, "dex"), arg(&v, "label"), None);
        let v = self_call("on_nearrr_before");
        cb_ctx(vec![PromiseResult::Successful(b"\"0\"".to_vec())], 102);
        c.on_nearrr_before(
            arg(&v, "settle"),
            arg(&v, "token"),
            arg(&v, "pad_min"),
            arg(&v, "dex"),
            None,
            None,
        );
        let v = self_call("on_nearrr_settled");
        cb_ctx(vec![PromiseResult::Successful(format!("\"{received}\"").into_bytes())], 103);
        c.on_nearrr_settled(arg(&v, "settle"), arg(&v, "before"), arg(&v, "token"), None);
        (c, id)
    }

    #[test]
    fn r2_05_nearrr_order_refund_reopens_the_order() {
        let (c, id) = relayer_fire(0);
        assert!(get_logs().iter().any(|l| l.contains("nearrr_refunded")));
        let o = c.get_order(id).expect("order kept");
        assert!(!o.pending, "reopened");
        assert!(get_logs().iter().any(|l| l.contains("order_reopened")));
        assert_eq!(c.get_day().spent_yocto.0, 0, "spend back");
        assert!(!fee_paid());
        assert!(lock_of("tok.nearrr-fun.near").is_none(), "unlocked");
    }

    #[test]
    fn r2_05_control_fill_consumes_the_order() {
        let (c, id) = relayer_fire(5_000);
        assert!(c.get_order(id).is_none(), "filled");
        assert!(fee_paid());
        assert!(lock_of("tok.nearrr-fun.near").is_none(), "unlocked");
    }

    /// While a Nearrr buy is in flight its output token is locked: a sell of it, a device
    /// withdraw and a cross-chain withdraw of it are refused (E_Q_BUSY), so the balance proof
    /// can't be faked; a second buy of it too. Other tokens are unaffected.
    #[test]
    fn r2_05_output_token_locked_until_settle() {
        let mut c = account();
        ctx_at(me().as_str(), None, T0 + 1, 100);
        let buy = |_id: &str| venues::CurveTrade {
            venue: a("nearrr-fun.near"),
            market: Some("tok.nearrr-fun.near".into()),
            quote: None,
            amount: U128(NEAR / 10),
            min_out: U128(100),
            max_out: None,
            gas: U64(NEARRR_BUY_GAS),
            setup: false,
        };
        exec(&mut c, vec![Op::CurveBuy(buy("b1"))], "b1");
        assert_eq!(lock_of("tok.nearrr-fun.near").map(|(h, _)| h), Some("nearrr:b1".to_string()));
        let v = self_call("on_nearrr_tax");
        let sell = venues::CurveTrade { amount: U128(5), min_out: U128(1), ..buy("s") };
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| {
                let c = &mut c;
                ctx_at(me().as_str(), None, T0 + 2, 100);
                exec(c, vec![Op::CurveSell(sell.clone())], "s1");
            })),
            "E_Q_BUSY"
        );
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| {
                let c = &mut c;
                ctx_at(me().as_str(), None, T0 + 2, 100);
                exec(c, vec![Op::CurveBuy(buy("b2"))], "b2");
            })),
            "E_Q_BUSY"
        );
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| {
                let c = &mut c;
                ctx_at(me().as_str(), None, T0 + 2, 100);
                c.withdraw_to_owner(Some(a("tok.nearrr-fun.near")), U128(5));
            })),
            "E_Q_BUSY"
        );
        // a refused view (unparsable; R2-06: a failed receipt now reads 0 and buys) releases it
        cb_ctx(vec![PromiseResult::Successful(b"not json".to_vec())], 101);
        c.on_nearrr_tax(arg(&v, "settle"), arg(&v, "min_out"), arg(&v, "dex"), arg(&v, "label"), None);
        assert!(lock_of("tok.nearrr-fun.near").is_none());
    }
}

// ======================= v1.6 taxed outputs (venues/tax.rs) =======================

fn taxed_chain() -> Chain {
    let mut c = chain(100, 110, 50);
    c.leg2 = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(0),
        msg: dcl(&["zec.omft.near|jensen.nearrr-fun.near|10000"], "jensen.nearrr-fun.near", 50),
        gas: U64(80 * TGAS),
    };
    c
}

#[test]
fn gated_chain_fire_budgets_the_gate() {
    let (m, w, al, r) = (me(), wrap(), allow(), a("fees.near"));
    let e = env_at(&m, &w, &al, &r, T0);
    // v1.7 (WP3, C3): legs at their family ceilings: a device execute and a gated order fire both fit the
    // protocol-sized MAX_CHAIN_GAS with the gate (1.6.0: the gate pushed such a fire past 265)
    let mut c = taxed_chain();
    for l in [&mut c.leg1, &mut c.leg2] {
        if let ChainLeg::FtTransferCall { gas, .. } = l {
            *gas = U64(250 * TGAS);
        }
    }
    assert!(check_chain(&e, &c, false, None).is_ok());
    let p = check_chain(&e, &c, true, Some(50)).unwrap();
    assert!(p.gas + GATE_MAX_TGAS * TGAS <= MAX_CHAIN_GAS * TGAS);
    assert_eq!(p.gas, (500 + CHAIN_OVERHEAD_TGAS) * TGAS);
    // an untaxed output is never charged the gate
    let u = chain(100, 110, 50);
    assert!(check_chain(&e, &u, true, Some(50)).is_ok());
}

#[test]
fn gated_chain_orders_always_have_room() {
    // V16-10 refuses Kelytra / Nearrr legs at place_order; the heaviest remaining leg minimum
    // (a Shards sell: 20 + the Q withdraw 50) plus a 20 TGas leg 2 still fits a gated fire at the
    // largest view gas (GATE_MAX_TGAS, W27)
    let heaviest_min = crate::MIN_SWAP_GAS + GAS_SHARDS_Q_WITHDRAW;
    assert!(heaviest_min + crate::MIN_SWAP_GAS + CHAIN_OVERHEAD_TGAS + GATE_MAX_TGAS <= MAX_CHAIN_GAS);
    let al = allow();
    let heavy = OrderVia { leg1_dex: a("nearrr-fun.near"), ..via() };
    assert_eq!(check_via_venues(&heavy, &al), Err(E_CHAIN_LEG));
}

fn gate_chain_cb(native_out: u128) -> (TradingAccount, Vec<String>) {
    let mut c = account();
    cb_ctx(
        vec![PromiseResult::Successful(br#"{"mode":"Tax","buy_tax_bps":50,"sell_tax_bps":50}"#.to_vec())],
        101,
    );
    let settle: crate::SettleArgs = near_sdk::serde_json::from_value(json!({"client_order_id": "g1",
        "amount": NEAR.to_string(), "counted": NEAR.to_string(), "fee": "0", "day_start": "0", "proof": "wrap"}))
    .unwrap();
    let gate = venues::tax::Gate {
        token: a("jensen.nearrr-fun.near"),
        dex: "dclv2.ref-labs.near".into(),
        kind: venues::tax::TaxKind::Nearrr,
        floor: U128(100),
        min_out: U128(200),
        native_out: U128(native_out),
        view_gas_tgas: venues::tax::GAS_TAX_VIEW,
        any_pair: false,
    };
    c.on_tax_gate_chain(settle, gate, taxed_chain(), "g1".into(), None, None);
    let started =
        get_created_receipts().iter().filter(|r| r.receiver_id == q()).map(|_| "q".to_string()).collect();
    (c, started)
}

#[test]
fn gated_chain_rechecks_the_reserve_before_starting() {
    // the balance no longer covers leg 1's NEAR (+ reserve): refused, settled as failed, no lock
    let (_, started) = gate_chain_cb(10 * NEAR);
    assert!(started.is_empty(), "{started:?}");
    let logs = get_logs();
    assert!(logs.iter().any(|l| l.contains("tax_gate_refused")), "{logs:?}");
    assert!(logs.iter().any(|l| l.contains("\"settled\"") && l.contains("\"used\":\"0\"")), "{logs:?}");
    // covered: the Chain starts (v1.7 lean: Q's view before leg 1 and Q's view after it)
    let (_, started) = gate_chain_cb(NEAR);
    assert_eq!(started.len(), 2);
    assert!(!get_logs().iter().any(|l| l.contains("tax_gate_refused")));
}

// ======================= R2-06 regression (docs/audit/v160-internal-review-2.md) =======================
// The review PoC (review2-pocs.patch) as a regression test: a taxed view over the old 4 KiB read
// limit must be read (up to 16 KiB) or refused, never taken as "no view" (= untaxed).
mod review2_r2_06 {
    use super::*;

    fn gate_and_call() -> (crate::SettleArgs, venues::tax::Gate, venues::tax::GatedCall) {
        let settle: crate::SettleArgs = near_sdk::serde_json::from_value(json!({"client_order_id": "order:0",
            "amount": NEAR.to_string(), "counted": NEAR.to_string(), "fee": "0", "day_start": "0", "proof": "wrap"}))
        .unwrap();
        let gate = venues::tax::Gate {
            token: a("ribbit-2.nearlytrade.near"),
            dex: "dclv2.ref-labs.near".into(),
            kind: venues::tax::TaxKind::Nearly,
            floor: U128(1_000),
            min_out: U128(1_000), // the order's floor, pre-tax: 10% tax -> 900 delivered
            native_out: U128(0),
            view_gas_tgas: venues::tax::GAS_TAX_VIEW,
            any_pair: false,
        };
        let call = venues::tax::GatedCall {
            receiver: wrap(),
            method: "ft_transfer_call".into(),
            args: "{}".into(),
            deposit: U128(1),
            gas: U64(80 * TGAS),
        };
        (settle, gate, call)
    }

    fn view_with(exempt: usize) -> String {
        let exempt: Vec<String> = (0..exempt).map(|i| format!("exempt-account-number-{i:04}.near")).collect();
        json!({"tax": {"buy_bps": 1000, "sell_bps": 1000, "pairs": ["dclv2.ref-labs.near"],
            "admin": "nearlytrade.near", "exempt": exempt}, "pending": "0"})
        .to_string()
    }

    /// R2-06 (Low): a 10% taxed Nearly view padded past 4 KiB passed the gate as untaxed.
    #[test]
    fn r2_06_tax_gate_long_view_is_refused() {
        let mut c = account();
        let view = view_with(120);
        assert!(view.len() > 4_096);
        let (settle, gate, call) = gate_and_call();
        cb_ctx(vec![PromiseResult::Successful(view.into_bytes())], 101);
        c.on_tax_gate(settle, gate, call);
        let swapped = get_created_receipts().iter().any(|r| r.receiver_id == wrap());
        assert!(!swapped, "a 10% taxed token passed the gate as untaxed (view > 4 KiB)");
        assert!(get_logs().iter().any(|l| l.contains("tax_gate_refused")));
    }

    /// R2-06 (owner decision): a failed view receipt reads as 0 for any Nearly token (the untaxed
    /// templates have no get_tax): the swap goes out at the floor.
    #[test]
    fn r2_06_failed_view_reads_0_and_forwards_the_swap() {
        let mut c = account();
        let (settle, gate, call) = gate_and_call(); // ribbit-2, min_out == floor
        cb_ctx(vec![PromiseResult::Failed], 101);
        c.on_tax_gate(settle, gate, call);
        assert!(get_created_receipts().iter().any(|r| r.receiver_id == wrap()), "swap not sent");
        assert!(!get_logs().iter().any(|l| l.contains("tax_gate_refused")));
    }

    /// R2-06 on the Chain path (`on_tax_gate_chain`): an over-size view refuses before the Chain
    /// starts; a failed view reads as 0 and starts it.
    #[test]
    fn r2_06_gated_chain_view_rules() {
        let run = |token: &str, r: PromiseResult| {
            let mut c = account();
            cb_ctx(vec![r], 101);
            let settle: crate::SettleArgs = near_sdk::serde_json::from_value(json!({"client_order_id": "g1",
                "amount": NEAR.to_string(), "counted": NEAR.to_string(), "fee": "0", "day_start": "0", "proof": "wrap"}))
            .unwrap();
            let gate = venues::tax::Gate {
                token: a(token),
                dex: "dclv2.ref-labs.near".into(),
                kind: venues::tax::TaxKind::Nearrr,
                floor: U128(100),
                min_out: U128(200),
                native_out: U128(NEAR),
                view_gas_tgas: venues::tax::GAS_TAX_VIEW,
                any_pair: false,
            };
            c.on_tax_gate_chain(settle, gate, taxed_chain(), "g1".into(), None, None);
            let started = get_created_receipts().iter().any(|r| r.receiver_id == q());
            (started, get_logs().iter().any(|l| l.contains("tax_gate_refused")))
        };
        assert_eq!(run("jensen.nearrr-fun.near", PromiseResult::Failed), (true, false));
        let mut long = br#"{"mode":"Tax","buy_tax_bps":50,"sell_tax_bps":50}"#.to_vec();
        long.resize(venues::tax::MAX_VIEW_LEN + 1, b' ');
        assert_eq!(run("jensen.nearrr-fun.near", PromiseResult::Successful(long)), (false, true));
    }

    /// v1.7 (WP1, X-13): a gated Chain the reserve race or a busy Q stops names its reason, never a tax.
    #[test]
    fn x13_gated_chain_refusal_reasons() {
        let run = |native: u128, busy: bool| {
            let mut c = account();
            if busy {
                ctx_at(me().as_str(), None, T0, 100);
                crate::chain::lock(q().as_str(), "other-route");
            }
            cb_ctx(vec![PromiseResult::Failed], 101);
            let settle: crate::SettleArgs = near_sdk::serde_json::from_value(json!({"client_order_id": "g1",
                "amount": NEAR.to_string(), "counted": NEAR.to_string(), "fee": "0", "day_start": "0", "proof": "wrap"}))
            .unwrap();
            let gate = venues::tax::Gate {
                token: a("jensen.nearrr-fun.near"),
                dex: "dclv2.ref-labs.near".into(),
                kind: venues::tax::TaxKind::Nearrr,
                floor: U128(100),
                min_out: U128(200),
                native_out: U128(native),
                view_gas_tgas: venues::tax::GAS_TAX_VIEW,
                any_pair: false,
            };
            c.on_tax_gate_chain(settle, gate, taxed_chain(), "g1".into(), None, None);
            get_logs().into_iter().find(|l| l.contains("tax_gate_refused")).unwrap_or_default()
        };
        assert!(run(1_000 * NEAR, false).contains("\"reason\":\"reserve\""));
        assert!(run(NEAR, true).contains("\"reason\":\"q_busy\""));
    }

    /// Control for R2-06: the same 10% view under 4 KiB is refused.
    #[test]
    fn r2_06_control_short_view_is_refused() {
        let mut c = account();
        let (settle, gate, call) = gate_and_call();
        cb_ctx(vec![PromiseResult::Successful(view_with(0).into_bytes())], 101);
        c.on_tax_gate(settle, gate, call);
        assert!(!get_created_receipts().iter().any(|r| r.receiver_id == wrap()));
        assert!(get_logs().iter().any(|l| l.contains("tax_gate_refused")));
    }
}

// ======================= a curve leg's own storage call is budgeted =======================

fn patata() -> AccountId {
    a(venues::PATATA)
}

/// `allow()` + the PATATA-paired Aidols pad.
fn aidols_allow() -> Vec<Dex> {
    let mut al = allow();
    al.push(Dex { id: a("patata-monster.near"), kind: DexKind::AidolsCurve(venues::AidolsPad::Patata) });
    al
}

/// `account()` with the PATATA-paired Aidols pad allowlisted.
fn aidols_account() -> TradingAccount {
    ctx_at("tt.near", None, T0, 100);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx_at("tt.near", None, T0, 100);
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(3 * NEAR), daily_cap_yocto: U128(9 * NEAR) },
        aidols_allow(),
        wrap(),
        None,
        None,
        None,
    )
}

/// The static gas the last created self-call `method` was given.
fn cb_gas_of(method: &str) -> u64 {
    get_created_receipts()
        .iter()
        .flat_map(|r| r.actions.iter())
        .filter_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, prepaid_gas, .. }
                if method_name == method.as_bytes() =>
            {
                Some(prepaid_gas.as_gas())
            }
            _ => None,
        })
        .next_back()
        .unwrap_or_else(|| panic!("no {method}"))
}

/// What a scheduling callback needs by the contract's own budget rule (`budgets`, the
/// continuation's `cb`): itself (GAS_CHAIN_CB), all the gas it attaches, and GAS_ACTION per
/// function call it schedules. Plain legs meet it exactly. (The mocked runtime's fee schedule is
/// not mainnet's, so the static gas is checked against this rule, not by running out of it.)
fn needed_by_created() -> u64 {
    let fcs: Vec<u64> = get_created_receipts()
        .iter()
        .flat_map(|r| r.actions.iter())
        .filter_map(|x| match x {
            MockAction::FunctionCallWeight { prepaid_gas, .. } => Some(prepaid_gas.as_gas()),
            _ => None,
        })
        .collect();
    GAS_CHAIN_CB * TGAS + fcs.iter().sum::<u64>() + fcs.len() as u64 * GAS_ACTION * TGAS
}

/// A trade on the PATATA Aidols pad (the pad's only quote): a Q-paid buy or a sell for PATATA.
fn aidols_trade(amount: u128) -> venues::CurveTrade {
    venues::CurveTrade {
        venue: a("patata-monster.near"),
        market: Some("x.patata-monster.near".into()),
        quote: Some(patata()),
        amount: U128(amount),
        min_out: U128(50),
        max_out: None,
        gas: U64(60 * TGAS),
        setup: false,
    }
}

/// An Aidols-family trade plans a `storage_deposit` (GAS_VENUE_STORAGE) before its trade call
/// (the output token for a buy, the quote for a Q-paid sell), on top of the op's declared gas;
/// `run` budgets `Plan.gas`, which includes it, plus an action per extra call. A Chain's leg 1
/// (sent from on_chain_start) and a continuation's swap (from on_cont_pulled) are scheduled by a
/// callback whose static gas must cover the same: the storage call, the trade, its next callback
/// and an action fee each. Before the fix both budgeted only the op's gas (10 TGas + an action
/// short: on chain the callback runs out of gas while scheduling; a continuation then stays
/// `pending` with its pull delivered). An Aidols Q-buy can't be a leg 2 (its storage deposit makes
/// it payable, E_CHAIN_LEG).
#[test]
fn aidols_chain_leg1_storage_call_is_budgeted() {
    // Chain: x.patata-monster.near -> PATATA (Aidols sell, leg 1) -> NEAR (Rhea classic)
    let mut c = aidols_account();
    let ch = Chain {
        leg1: ChainLeg::CurveSell(aidols_trade(NEAR)),
        leg2: ChainLeg::FtTransferCall {
            token: patata(),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(0),
            msg: classic(6066, venues::PATATA, "wrap.near", None, 50),
            gas: U64(80 * TGAS),
        },
        q: patata(),
        min_mid: U128(50),
        max_mid: U128(110),
        min_final: U128(50),
    };
    let leg2 = Chain {
        leg1: ChainLeg::FtTransferCall {
            token: wrap(),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(NEAR),
            msg: classic(6066, "wrap.near", venues::PATATA, Some(NEAR), 100),
            gas: U64(80 * TGAS),
        },
        leg2: ChainLeg::CurveBuy(aidols_trade(0)),
        min_mid: U128(100),
        ..ch.clone()
    };
    let (m, w, al, rf) = (me(), wrap(), aidols_allow(), a("fees.near"));
    let e = env_at(&m, &w, &al, &rf, T0);
    assert!(check_chain(&e, &ch, false, None).is_ok());
    assert_eq!(check_chain(&e, &leg2, false, None).err(), Some(E_CHAIN_LEG), "a payable leg 2");
    let budget = check_chain(&e, &ch, false, None).unwrap().gas;
    ctx_at(me().as_str(), None, T0 + 1, 100);
    exec(&mut c, vec![Op::Chain(Box::new(ch))], "ap1");
    // v1.7 (WP3, the lean Chain): the execute schedules leg 1 itself; what it attaches for the Chain (its
    // views, the curve plan's storage call and sell, `on_chain_measured`) and their action fees fit the op's
    // budget (`check_chain`'s gas)
    let attached: Vec<u64> = get_created_receipts()
        .iter()
        .flat_map(|r| r.actions.iter())
        .filter_map(|x| match x {
            MockAction::FunctionCallWeight { prepaid_gas, .. } => Some(prepaid_gas.as_gas()),
            _ => None,
        })
        .collect();
    // C70-85: the Q deposit (`exec` adds it) is its own op, outside the Chain's budget
    let needed = attached.iter().sum::<u64>() + attached.len() as u64 * GAS_ACTION * TGAS
        - (crate::GAS_STORAGE_DEPOSIT + GAS_ACTION) * TGAS;
    assert!(budget >= needed, "the Chain op: {} < {}", budget / TGAS, needed / TGAS);
    let rs = get_created_receipts();
    assert!(rs.iter().any(|r| r.receiver_id == patata()), "storage call on the quote");
    assert!(rs.iter().any(|r| r.receiver_id == a("x.patata-monster.near")), "the sell");
    let _ = next_st("on_chain_measured");
}

/// v1.7 (WP1, MS6): a Chain's leg pre-call registrations the fire dropped past their target's limit
/// (`ChainSt.skip`) are never sent when the leg runs; the trade goes on.
#[test]
fn chain_dropped_pre_calls_are_never_sent() {
    let mut c = aidols_account();
    let ch = Chain {
        leg1: ChainLeg::CurveSell(aidols_trade(NEAR)),
        leg2: ChainLeg::FtTransferCall {
            token: patata(),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(0),
            msg: classic(6066, venues::PATATA, "wrap.near", None, 50),
            gas: U64(80 * TGAS),
        },
        q: patata(),
        min_mid: U128(50),
        max_mid: U128(110),
        min_final: U128(50),
    };
    ctx_at(me().as_str(), None, T0 + 1, 100);
    exec(&mut c, vec![Op::Chain(Box::new(ch))], "ap2");
    let mut st = st_of("ap2");
    st.skip = Some(vec![patata()]);
    cb_ctx(vec![ok_u(0)], 101);
    c.on_chain_start(st);
    let rs = get_created_receipts();
    assert!(!rs.iter().any(|r| r.receiver_id == patata()), "the dropped registration");
    assert!(rs.iter().any(|r| r.receiver_id == a("x.patata-monster.near")), "the sell goes on");
}

/// The continuation side of `aidols_chain_leg1_storage_call_is_budgeted`: pull PATATA, then an
/// Aidols Q-buy within the stored terms (scheduled by on_cont_pulled).
#[test]
fn aidols_continuation_swap_storage_call_is_budgeted() {
    let mut c = aidols_account();
    let rid = "ap2";
    let r = Route {
        q: patata(),
        cont: Some(ContTerms {
            token_out: a("x.patata-monster.near"),
            dexes: vec![a("patata-monster.near")],
            min_final: U128(50),
        }),
        ..route(RouteKind::IntentsBuy)
    };
    save_route(rid, &r).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont(rid);
    ctx_at(me().as_str(), None, T0 + 1, 100);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(
            &c,
            Some(cid),
            vec![Op::IntentsPull(pull(patata(), 1000)), Op::CurveBuy(aidols_trade(1000))],
        ),
        None,
        crate::tests::rev(U64(cid)),
    );
    let have = cb_gas_of("on_cont_pulled");
    cb_ctx(vec![ok_u(1000)], 101);
    c.on_cont_pulled(
        rid.into(),
        pull(patata(), 1000),
        Some(ChainLeg::CurveBuy(aidols_trade(1000))),
        None,
        None,
        None,
        None,
    );
    assert!(have >= needed_by_created(), "on_cont_pulled: {} < {}", have / TGAS, needed_by_created() / TGAS);
    let rs = get_created_receipts();
    assert!(rs.iter().any(|r| r.receiver_id == a("x.patata-monster.near")), "storage call");
    assert!(rs.iter().any(|r| r.receiver_id == patata()), "the Q-paid buy");
    assert_eq!(cb_gas_of("on_cont_swapped"), GAS_CHAIN_CB * TGAS);
}

/// Control: plain legs (a Rhea leg 1; a DCL continuation swap) meet the same rule exactly.
#[test]
fn plain_legs_meet_the_budget_rule_exactly() {
    // v1.7 (WP3, the lean Chain): `on_chain_measured` is given its own budget (loading + its burn + the
    // margin, rounded up to whole TGas), what it attaches and an action fee per call it schedules
    let (mut c, st) = run_to_start();
    let have = cb_gas_of("on_chain_measured");
    cb_ctx(vec![ok_u(0), ok_u(NEAR), ok_u(105)], 101);
    c.on_chain_measured(st);
    let need = needed_by_created() - GAS_CHAIN_CB * TGAS + GAS_CHAIN_MEASURED_CB;
    // the two budgets are each rounded up to a whole TGas in `measured_gas`
    assert!(have >= need && have - need < 2 * TGAS, "on_chain_measured: {have} vs {need}");
    assert_eq!(cb_gas_of("on_chain_settled"), GAS_CHAIN_SETTLED_CB, "the settle's own budget");
    let mut c = account();
    save_route("pl", &route(RouteKind::IntentsBuy)).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont("pl");
    let leg = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    let ChainLeg::FtTransferCall { token, receiver_id, amount, msg, gas } = leg.clone() else {
        unreachable!()
    };
    ctx_at(me().as_str(), None, T0 + 1, 100);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(
            &c,
            Some(cid),
            vec![
                Op::IntentsPull(pull(q(), 1000)),
                Op::FtTransferCall { token, receiver_id, amount, msg, gas },
            ],
        ),
        None,
        crate::tests::rev(U64(cid)),
    );
    let have = cb_gas_of("on_cont_pulled");
    cb_ctx(vec![ok_u(1000)], 101);
    c.on_cont_pulled("pl".into(), pull(q(), 1000), Some(leg), None, None, None, None);
    assert_eq!(have, needed_by_created(), "on_cont_pulled");
}

// ======================= R2-05 send-time lock re-check (external audit F-1, F-2) =======================
// A token `run` checked free at the execute may be locked by the time a CALLBACK sends it (a Chain's
// leg 1 in on_chain_start, a gated swap in on_tax_gate, a gated Chain's Q in on_tax_gate_chain).
// Each now settles as a failed swap (spend back, an order reopens) instead of moving a locked token
// (F-1: a Nearrr buy's fill then read as a refund, V16-02) or panicking (F-2: order stuck Pending).
mod review_r2_05_send_time {
    use super::*;

    const T: &str = "tok.nearrr-fun.near";

    fn self_call(method: &str) -> Value {
        let rs = get_created_receipts();
        let r = rs
            .iter()
            .rev()
            .find(|r| {
                r.receiver_id == me()
                    && matches!(&r.actions[0], MockAction::FunctionCallWeight { method_name, .. } if method_name == method.as_bytes())
            })
            .unwrap_or_else(|| panic!("no {method}"));
        match &r.actions[0] {
            MockAction::FunctionCallWeight { args, .. } => near_sdk::serde_json::from_slice(args).unwrap(),
            _ => unreachable!(),
        }
    }

    fn arg<X: near_sdk::serde::de::DeserializeOwned>(v: &Value, k: &str) -> X {
        near_sdk::serde_json::from_value(v[k].clone()).unwrap()
    }

    fn sends_token(token: &str) -> bool {
        get_created_receipts().iter().any(|r| {
            r.receiver_id == a(token)
                && r.actions.iter().any(|x| matches!(x, MockAction::FunctionCallWeight { method_name, .. } if method_name == b"ft_transfer_call"))
        })
    }

    fn settled(id: &str) -> String {
        get_logs()
            .into_iter()
            .find(|l| l.contains("\"settled\"") && l.contains(&format!("\"client_order_id\":\"{id}\"")))
            .unwrap_or_else(|| panic!("no settle for {id}: {:?}", get_logs()))
    }

    /// A device Chain selling `T` on Rhea for q (leg 1 sends T in on_chain_start).
    fn sell_t_chain(c: &mut TradingAccount, rid: &str) -> ChainSt {
        ctx_at(me().as_str(), None, T0 + 1, 100);
        let ch = Chain {
            leg1: ChainLeg::FtTransferCall {
                token: a(T),
                receiver_id: a("v2.ref-finance.near"),
                amount: U128(5_000),
                msg: classic(7001, T, "zec.omft.near", Some(5_000), 100),
                gas: U64(80 * TGAS),
            },
            leg2: leg2(50),
            q: q(),
            min_mid: U128(100),
            max_mid: U128(110),
            min_final: U128(50),
        };
        exec(c, vec![Op::Chain(Box::new(ch))], rid);
        st_of(rid)
    }

    /// F-1 (the PoC): the Chain executes first (T free), then a Nearrr buy of T takes T's lock;
    /// when on_chain_start runs, T is locked: the Chain is refused (nothing sent, Q unlocked,
    /// settled as failed) and the buy's fill reads as the fill it is (used, fee). The same check
    /// closes the relayer-only variant (a stored Chain sell order fired next to a Nearrr buy
    /// order): on_chain_start doesn't care who fired it.
    #[test]
    fn r2_05_chain_leg1_input_locked_since_execute_is_refused() {
        let mut c = account();
        let st = sell_t_chain(&mut c, "sell");
        ctx_at(me().as_str(), None, T0 + 1, 100);
        let buy = venues::CurveTrade {
            venue: a("nearrr-fun.near"),
            market: Some(T.into()),
            quote: None,
            amount: U128(NEAR / 10),
            min_out: U128(100),
            max_out: None,
            gas: U64(NEARRR_BUY_GAS),
            setup: false,
        };
        // v1.7 (WP3, the lean Chain): leg 1 leaves with the execute and T stays locked until leg 1 ran, so
        // the buy is refused at its own execute: nothing can race leg 1
        assert_eq!(lock_of(T).map(|(h, _)| h), Some("sell".to_string()));
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![Op::CurveBuy(buy.clone())], "b0"))),
            E_Q_BUSY
        );
        // a 1.6.0-shaped receipt (its dispatch never locked T): the send-time re-check still refuses
        unlock(T, "sell");
        let mut st = st;
        st.lock_in = None;
        ctx_at(me().as_str(), None, T0 + 1, 100);
        exec(&mut c, vec![Op::CurveBuy(buy)], "b1");
        assert_eq!(lock_of(T).map(|(h, _)| h), Some("nearrr:b1".to_string()));
        let v = self_call("on_nearrr_tax");
        cb_ctx(vec![PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec())], 101);
        c.on_nearrr_tax(arg(&v, "settle"), arg(&v, "min_out"), arg(&v, "dex"), arg(&v, "label"), None);
        let vb = self_call("on_nearrr_before");
        cb_ctx(vec![ok_u(5_000)], 102);
        c.on_nearrr_before(
            arg(&vb, "settle"),
            arg(&vb, "token"),
            arg(&vb, "pad_min"),
            arg(&vb, "dex"),
            None,
            None,
        );
        let vs = self_call("on_nearrr_settled");
        // the Chain's step 1 while T is locked by the buy
        cb_ctx(vec![ok_u(7)], 103);
        c.on_chain_start(st);
        assert!(!sends_token(T), "T must not leave while locked");
        assert!(get_logs().iter().any(|l| l.contains("q_busy") && l.contains(T)));
        assert!(c.get_q_lock(q()).is_none(), "the Chain released Q");
        let s = settled("sell");
        assert!(s.contains("\"used\":\"0\"") && s.contains("\"fee\":\"0\""), "{s}");
        // the pad filled 5000 T and nothing else moved T: a fill, fee charged
        cb_ctx(vec![ok_u(10_000)], 104);
        c.on_nearrr_settled(arg(&vs, "settle"), arg(&vs, "before"), arg(&vs, "token"), None);
        let s = settled("b1");
        assert!(s.contains(&format!("\"used\":\"{}\"", NEAR / 10)), "{s}");
        assert!(!s.contains("\"fee\":\"0\""), "{s}");
    }

    /// Control: leg 1's input is free -> the Chain sends it as before.
    #[test]
    fn r2_05_control_chain_leg1_free_input_is_sent() {
        let mut c = account();
        let st = sell_t_chain(&mut c, "sell");
        cb_ctx(vec![ok_u(7)], 101);
        c.on_chain_start(st);
        assert!(sends_token(T));
        assert_eq!(c.get_q_lock(q()).map(|x| x.0), Some("sell".to_string()));
        assert!(!get_logs().iter().any(|l| l.contains("q_busy")));
    }

    fn gated_swap(locked: bool) -> bool {
        let mut c = account();
        if locked {
            ctx_at(me().as_str(), None, T0 + 1, 100);
            lock(T, "nearrr:b1");
        }
        cb_ctx(
            vec![PromiseResult::Successful(br#"{"mode":"Tax","buy_tax_bps":50,"sell_tax_bps":50}"#.to_vec())],
            101,
        );
        let settle: crate::SettleArgs = near_sdk::serde_json::from_value(json!({"client_order_id": "g1",
            "amount": "5000", "counted": "0", "fee": "0", "day_start": "0", "proof": "token"}))
        .unwrap();
        let gate = venues::tax::Gate {
            token: a("jensen.nearrr-fun.near"),
            dex: "dclv2.ref-labs.near".into(),
            kind: venues::tax::TaxKind::Nearrr,
            floor: U128(100),
            min_out: U128(200),
            native_out: U128(1),
            view_gas_tgas: venues::tax::GAS_TAX_VIEW,
            any_pair: false,
        };
        let call = venues::tax::GatedCall {
            receiver: a(T),
            method: "ft_transfer_call".into(),
            args: json!({"receiver_id": "dclv2.ref-labs.near", "amount": "5000",
                "msg": dcl(&[&format!("{T}|jensen.nearrr-fun.near|10000")], "jensen.nearrr-fun.near", 200)})
            .to_string(),
            deposit: U128(1),
            gas: U64(80 * TGAS),
        };
        c.on_tax_gate(settle, gate, call);
        let refused = get_logs().iter().any(|l| l.contains("tax_gate_refused"));
        assert_eq!(refused, locked);
        if locked {
            let s = settled("g1");
            assert!(s.contains("\"used\":\"0\""), "{s}");
        }
        sends_token(T)
    }

    /// F-1 on the gated swap path: the swap's input locked since the execute -> refused, nothing
    /// sent; free -> sent as before.
    #[test]
    fn r2_05_gated_swap_input_locked_since_execute_is_refused() {
        assert!(!gated_swap(true), "a locked input must not be sent");
        assert!(gated_swap(false), "control: a free input is sent");
    }

    /// A gated Chain order fire (taxed output) whose Q is taken between the execute and
    /// on_tax_gate_chain (here the device's own Chain on Q).
    fn gated_chain_fire(q_taken: bool) -> (TradingAccount, U64) {
        let mut c = with_relayer();
        let tout = "jensen.nearrr-fun.near";
        let via = json!({"q": "zec.omft.near", "leg1_dex": "v2.ref-finance.near", "leg2_dex": "dclv2.ref-labs.near",
            "min_mid": "100", "max_mid": "110"});
        let args = json!({"token_in": "wrap.near", "token_out": tout, "amount_in": NEAR.to_string(),
            "min_out": "50", "trigger_meta": "", "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
            "dexes": ["v2.ref-finance.near", "dclv2.ref-labs.near"], "via": via});
        input_ctx(&args, T0 + 1);
        let id = c.place_order(
            wrap(),
            a(tout),
            U128(NEAR),
            U128(50),
            String::new(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")],
        );
        let mut ch = taxed_chain();
        ch.leg2 = ChainLeg::FtTransferCall {
            token: q(),
            receiver_id: a("dclv2.ref-labs.near"),
            amount: U128(0),
            msg: dcl(&["zec.omft.near|jensen.nearrr-fun.near|10000"], "jensen.nearrr-fun.near", 60),
            gas: U64(40 * TGAS),
        };
        if let ChainLeg::FtTransferCall { gas, .. } = &mut ch.leg1 {
            *gas = U64(40 * TGAS);
        }
        ctx_at(me().as_str(), Some(relayer_pk()), T0 + 2, 100);
        c.execute_order(
            id,
            crate::tests::out_regs(
                &c,
                Some(id.0),
                vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))],
            ),
            None,
            crate::tests::rev(id),
        );
        if let Some((n_checks, gate)) = get_created_receipts()
            .iter()
            .filter(|r| r.receiver_id == me())
            .flat_map(|r| r.actions.iter())
            .find_map(|x| match x {
                MockAction::FunctionCallWeight { method_name, args, .. }
                    if method_name == b"on_dcl_storage_checked" =>
                {
                    near_sdk::borsh::from_slice::<(u64, crate::DclGate)>(args).ok()
                }
                _ => None,
            })
        {
            cb_ctx(vec![PromiseResult::Successful(br#"{"total":"1"}"#.to_vec())], 101);
            c.on_dcl_storage_checked(n_checks, gate);
        }
        assert!(c.get_q_lock(q()).is_none(), "a gated fire locks Q only in its callback");
        let g = self_call("on_tax_gate_chain");
        if q_taken {
            ctx_at(me().as_str(), None, T0 + 3, 101);
            exec(&mut c, chain_ops(), "dev");
        }
        // the tax view passes (0.5% tax, 60 x 0.995 >= 50)
        cb_ctx(
            vec![PromiseResult::Successful(br#"{"mode":"Tax","buy_tax_bps":50,"sell_tax_bps":50}"#.to_vec())],
            102,
        );
        c.on_tax_gate_chain(
            arg(&g, "settle"),
            arg(&g, "gate"),
            arg(&g, "chain"),
            arg(&g, "rid"),
            arg(&g, "venues"),
            None,
        );
        (c, id)
    }

    /// F-2 (the PoC): Q taken meanwhile -> refused like the reserve race: the order reopens, its
    /// spend comes back, Q stays with its holder. Before: E_Q_BUSY panic, order Pending for good.
    #[test]
    fn r2_05_gated_chain_q_taken_meanwhile_reopens_the_order() {
        let (c, id) = gated_chain_fire(true);
        assert!(get_logs().iter().any(|l| l.contains("tax_gate_refused")));
        assert!(get_logs().iter().any(|l| l.contains("order_reopened")));
        assert!(!c.get_order(id).unwrap().pending, "reopened, not Pending");
        let s = settled(&format!("order:{}", id.0));
        assert!(s.contains("\"used\":\"0\""), "{s}");
        assert_eq!(c.get_q_lock(q()).map(|x| x.0), Some("dev".to_string()), "Q stays with its holder");
        assert!(!get_created_receipts().iter().any(|r| r.receiver_id == q()), "the Chain never started");
    }

    /// Control: Q free -> the gated Chain starts (locks Q, reads its balance).
    #[test]
    fn r2_05_control_gated_chain_free_q_starts() {
        let (c, id) = gated_chain_fire(false);
        assert_eq!(c.get_q_lock(q()).map(|x| x.0), Some(format!("order:{}", id.0)));
        assert!(c.get_order(id).unwrap().pending);
        assert!(get_created_receipts().iter().any(|r| r.receiver_id == q()));
        assert!(!get_logs().iter().any(|l| l.contains("tax_gate_refused")));
    }

    // ---- CurveClaim{KelytraDeposit}: the one claim that sends its token (access/accounting
    // reviewer's PoCs `ext_kelytra_deposit_*`, ported) ----

    const KEL: &str = "exchange.kelytradevs.near";

    fn kel_deposit(token: &str, amount: u128) -> Op {
        Op::CurveClaim(venues::CurveClaim {
            venue: a(KEL),
            action: venues::ClaimAction::KelytraDeposit,
            market: None,
            token: Some(a(token)),
            amount: Some(U128(amount)),
        })
    }

    /// A relayer fire of a stored Nearrr buy order, up to the pad buy: T locked, `before` = 0 read.
    fn fire_until_pad_buy() -> (TradingAccount, U64) {
        let mut c = with_relayer();
        c.dex_allowlist.push(Dex { id: a(KEL), kind: DexKind::Kelytra });
        ctx_at(me().as_str(), None, T0 + 1, 100);
        let id = c.place_order(
            wrap(),
            a(T),
            U128(NEAR),
            U128(100),
            String::new(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a("nearrr-fun.near")],
        );
        ctx_at(me().as_str(), Some(relayer_pk()), T0 + 2, 100);
        c.execute_order(
            id,
            crate::tests::out_regs(
                &c,
                Some(id.0),
                vec![Op::CurveBuy(venues::CurveTrade {
                    venue: a("nearrr-fun.near"),
                    market: Some(T.into()),
                    quote: None,
                    amount: U128(NEAR),
                    min_out: U128(100),
                    max_out: None,
                    gas: U64(NEARRR_BUY_GAS),
                    setup: false,
                })],
            ),
            None,
            crate::tests::rev(id),
        );
        let v = self_call("on_nearrr_tax");
        cb_ctx(vec![PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec())], 101);
        c.on_nearrr_tax(arg(&v, "settle"), arg(&v, "min_out"), arg(&v, "dex"), arg(&v, "label"), None);
        let v = self_call("on_nearrr_before");
        cb_ctx(vec![ok_u(0)], 102);
        c.on_nearrr_before(
            arg(&v, "settle"),
            arg(&v, "token"),
            arg(&v, "pad_min"),
            arg(&v, "dex"),
            None,
            None,
        );
        assert_eq!(lock_of(T).map(|(h, _)| h), Some(format!("nearrr:order:{}", id.0)));
        (c, id)
    }

    /// A device KelytraDeposit of the locked token is E_Q_BUSY, like a plain sell of it.
    #[test]
    fn r2_05_kelytra_deposit_respects_the_lock() {
        let (mut c, _) = fire_until_pad_buy();
        ctx_at(me().as_str(), None, T0 + 3, 103);
        let sell = Op::FtTransferCall {
            token: a(T),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(5_000),
            msg: classic(1, T, "wrap.near", None, 1),
            gas: U64(150 * TGAS),
        };
        assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![sell], "s1"))), E_Q_BUSY);
        ctx_at(me().as_str(), None, T0 + 4, 104);
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![kel_deposit(T, 5_000)], "k1"))),
            E_Q_BUSY
        );
        assert!(!sends_token(T));
    }

    /// Consequence before the fix: the pad filled, the deposit took the tokens before the
    /// after-read, and the settle read "refunded" (no fee, the order reopened). Now refused: the
    /// fill settles as a fill.
    #[test]
    fn r2_05_kelytra_deposit_cannot_fake_a_nearrr_refund() {
        let (mut c, id) = fire_until_pad_buy();
        let v = self_call("on_nearrr_settled");
        ctx_at(me().as_str(), None, T0 + 4, 103);
        let deposited = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exec(&mut c, vec![kel_deposit(T, 5_000)], "k1")
        }))
        .is_ok();
        let after = if deposited { 0 } else { 5_000 };
        cb_ctx(vec![ok_u(after)], 104);
        c.on_nearrr_settled(arg(&v, "settle"), arg(&v, "before"), arg(&v, "token"), None);
        let fee = get_created_receipts().iter().any(|r| r.receiver_id == a("fees.near"));
        assert!(fee && c.get_order(id).is_none(), "a filled buy must settle as filled");
    }

    /// Control: a free token's KelytraDeposit is sent as before.
    #[test]
    fn r2_05_control_kelytra_deposit_free_token_is_sent() {
        let mut c = account();
        c.dex_allowlist.push(Dex { id: a(KEL), kind: DexKind::Kelytra });
        ctx_at(me().as_str(), None, T0 + 1, 100);
        exec(&mut c, vec![kel_deposit(T, 5_000)], "k1");
        assert!(sends_token(T));
    }
}
/// AUDIT-S1: a curve leg 1 whose plan attaches NEAR besides the trade input (an Aidols-family
/// `storage_deposit`, 0.0125 N; Vista launch's 0.00125 N buy extra) counts it as spend when it is
/// a single-hop CurveBuy (`Plan.spend`, 448fdc9a mirrors it in the signer), but a Chain counts
/// only `l1.amount` (`ChainPlan.counted`). The NEAR still leaves (it is in `native_out`).
/// Safe behaviour: the Chain counts at least what the same trade counts alone.
#[test]
fn audit_s1_chain_counts_the_curve_legs_storage_spend() {
    let (m, w, rf) = (me(), wrap(), a("fees.near"));
    let mut al = allow();
    al.push(Dex { id: a("aidols.near"), kind: DexKind::AidolsCurve(venues::AidolsPad::Near) });
    let buy = venues::CurveTrade {
        venue: a("aidols.near"),
        market: Some("x.aidols.near".into()),
        quote: None,
        amount: U128(NEAR),
        min_out: U128(100),
        max_out: None,
        gas: U64(60 * TGAS),
        setup: false,
    };
    let c = Chain {
        leg1: ChainLeg::CurveBuy(buy.clone()),
        leg2: ChainLeg::FtTransferCall {
            token: a("x.aidols.near"),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(0),
            msg: classic(9, "x.aidols.near", "jensen.near", None, 50),
            gas: U64(80 * TGAS),
        },
        q: a("x.aidols.near"),
        min_mid: U128(100),
        max_mid: U128(200),
        min_final: U128(50),
    };
    let e = env_at(&m, &w, &al, &rf, T0);
    let p = check_chain(&e, &c, false, None).unwrap();
    let alone = venues::plan(&al, true, &buy, &ctx(&e)).unwrap();
    // the input is wNEAR (counted); the storage deposit is native NEAR that leaves
    assert!(p.native_out >= venues::VENUE_STORAGE, "the storage NEAR leaves");
    assert_eq!(
        p.counted + p.extra_spend,
        alone.spend,
        "the Chain counts what the same buy counts alone (input + venue storage)"
    );
    // only the input is returned pro rata on a refund (as a single-hop curve op's `counted`)
    assert_eq!((p.counted, p.extra_spend), (NEAR, venues::VENUE_STORAGE));
    // and the execute charges it to the day
    ctx_at("tt.near", None, T0, 100);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx_at("tt.near", None, T0, 100);
    let mut c2 = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(3 * NEAR), daily_cap_yocto: U128(9 * NEAR) },
        al.clone(),
        wrap(),
        None,
        None,
        None,
    );
    ctx_at(me().as_str(), None, T0 + 1, 100);
    exec(&mut c2, vec![Op::Chain(Box::new(c))], "s1");
    let want = NEAR + venues::VENUE_STORAGE + NEAR / 100;
    assert!(
        get_logs()
            .iter()
            .any(|l| l.contains("\"event\":\"execute\"") && l.contains(&format!("\"spend\":\"{want}\""))),
        "execute spend = input + storage + max fee: {:?}",
        get_logs()
    );
}

/// AUDIT-S1: a continuation's swap leg that attaches native NEAR (an Aidols-family
/// `storage_deposit`, 0.0125 N) is reserve-checked before the fire, not only 1 yocto.
#[test]
fn audit_s1_continuation_reserve_checks_the_legs_native_out() {
    let mut c = aidols_account();
    let rid = "ap3";
    let r = Route {
        q: patata(),
        cont: Some(ContTerms {
            token_out: a("x.patata-monster.near"),
            dexes: vec![a("patata-monster.near")],
            min_final: U128(50),
        }),
        ..route(RouteKind::IntentsBuy)
    };
    save_route(rid, &r).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont(rid);
    // liquid = RESERVE + escrow + half the storage deposit
    let liquid = crate::policy::RESERVE + NEAR / 100 + venues::VENUE_STORAGE / 2;
    let locked = u128::from(STORAGE_BYTES) * env::storage_byte_cost().as_yoctonear();
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(locked + liquid))
        .block_timestamp(T0 + 1)
        .block_height(100)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
        .build());
    let ops = vec![Op::IntentsPull(pull(patata(), 1000)), Op::CurveBuy(aidols_trade(1000))];
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.execute_order(
            U64(cid),
            crate::tests::out_regs(&c, Some(cid), ops.clone()),
            None,
            crate::tests::rev(U64(cid))
        ))),
        "E_RESERVE"
    );
    assert!(!c.get_route(rid.into()).unwrap().pending, "nothing fired");
    // control: a plain (DCL) continuation swap still fires on the same balance
    let mut c = account();
    save_route("pl2", &route(RouteKind::IntentsBuy)).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont("pl2");
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(locked + liquid))
        .block_timestamp(T0 + 1)
        .block_height(100)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
        .build());
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(
            &c,
            Some(cid),
            vec![
                Op::IntentsPull(pull(q(), 1000)),
                Op::FtTransferCall {
                    token: q(),
                    receiver_id: a("dclv2.ref-labs.near"),
                    amount: U128(1000),
                    msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
                    gas: U64(80 * TGAS),
                },
            ],
        ),
        None,
        crate::tests::rev(U64(cid)),
    );
    assert!(c.get_route("pl2".into()).unwrap().pending);
}

// ======================= v1.7 WP5 5d: the effective venue table at dispatch =======================

/// A context with storage headroom for rewriting the 1,280 B `px` (the mocked VM resets
/// `storage_usage` per context while raw storage persists).
fn records_ctx() {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0)
        .storage_usage(1_000_000)
        .build());
}

/// A restriction in force (as a sync writes it): venue `index` (its position in `allow()`) has
/// `flag` off.
fn px_off(index: usize, flag: usize) {
    use crate::platform::records::Px;
    records_ctx();
    let old = crate::platform::load();
    let mut new = old.clone();
    new.px.get_or_insert_with(|| Px::empty(0)).set_venue_off(index, flag);
    crate::platform::save(&old, &new);
}

fn px_leg2_floor(index: usize, tgas: u32) {
    use crate::platform::records::{Px, VP_LEG2_MIN};
    records_ctx();
    let old = crate::platform::load();
    let mut new = old.clone();
    new.px.get_or_insert_with(|| Px::empty(0)).patch(index as u16, VP_LEG2_MIN, tgas);
    crate::platform::save(&old, &new);
}

fn venue_off(venue: &str, flag: &str) -> String {
    format!("E_VENUE_OFF:{venue}:{flag}")
}

/// Plan §3.4, §5.3 `Chain`: both legs need their venue on for a Chain leg (`chain_leg`), and on at
/// all (`enabled`); the same venue still trades as a plain swap with `chain_leg` off.
#[test]
fn d5_chain_legs_need_their_venues_on_for_a_leg() {
    use crate::platform::records::{VF_CHAIN_LEG, VF_ENABLED};
    let mut c = account();
    px_off(1, VF_CHAIN_LEG);
    ctx_at(me().as_str(), None, T0 + 1, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(&mut c, chain_ops(), "c1"))),
        venue_off("dclv2.ref-labs.near", "chain_leg")
    );
    // a plain swap on DCL still runs
    let plain = Op::FtTransferCall {
        token: a("jensen.near"),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["jensen.near|wrap.near|2000"], "wrap.near", 5),
        gas: U64(80 * TGAS),
    };
    ctx_at(me().as_str(), None, T0 + 2, 100);
    exec(&mut c, vec![plain], "p1");
    px_off(0, VF_ENABLED);
    ctx_at(me().as_str(), None, T0 + 3, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(&mut c, chain_ops(), "c2"))),
        venue_off("v2.ref-finance.near", "enabled")
    );
}

/// A Chain order's place and fire: its legs' venues on for a new order and a leg at placement; a
/// relayer fire needs both legs `relayer` and its leg 2 at or above the venue's `leg2_min_gas_tgas`
/// (the C-03 floor), which binds relayer fires only.
#[test]
fn d5_chain_order_legs_relayer_flag_and_leg2_floor() {
    use crate::platform::records::{VF_CHAIN_LEG, VF_RELAYER};
    let mut c = with_relayer();
    let args = json!({"token_in": "wrap.near", "token_out": "jensen.near", "amount_in": NEAR.to_string(),
        "min_out": "50", "trigger_meta": "", "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
        "dexes": ["v2.ref-finance.near", "dclv2.ref-labs.near"],
        "via": {"q": "zec.omft.near", "leg1_dex": "v2.ref-finance.near", "leg2_dex": "dclv2.ref-labs.near", "min_mid": "100", "max_mid": "110"}});
    let place = |c: &mut TradingAccount, now: u64| {
        input_ctx(&args, now);
        c.place_order(
            wrap(),
            a("jensen.near"),
            U128(NEAR),
            U128(50),
            String::new(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")],
        )
    };
    let ids: Vec<U64> = (0..3).map(|i| place(&mut c, T0 + 1 + i)).collect();
    let fire = |c: &mut TradingAccount, id: U64, relayer: bool, now: u64| {
        ctx_at(me().as_str(), relayer.then(relayer_pk), now, 100);
        panics(std::panic::AssertUnwindSafe(|| {
            c.execute_order(
                id,
                crate::tests::out_regs(
                    c,
                    Some(id.0),
                    vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(chain(100, 110, 50)))],
                ),
                None,
                crate::tests::rev(id),
            );
            near_sdk::env::panic_str("ok")
        }))
    };
    // leg 2 declares 80 TGas: a 100 TGas floor refuses the relayer, never the device
    px_leg2_floor(1, 100);
    assert_eq!(fire(&mut c, ids[0], true, T0 + 5), "E_LEG2_GAS");
    assert_eq!(fire(&mut c, ids[1], false, T0 + 6), "ok", "a device fire");
    px_leg2_floor(1, 0);
    px_off(1, VF_RELAYER);
    assert_eq!(fire(&mut c, ids[2], true, T0 + 7), venue_off("dclv2.ref-labs.near", "relayer"));
    // a new Chain order whose leg venue is off for a leg is refused at placement
    px_off(1, VF_CHAIN_LEG);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            place(&mut c, T0 + 8);
        })),
        venue_off("dclv2.ref-labs.near", "chain_leg")
    );
}

/// A continuation's swap is a route leg: refused (nothing pulled) through a venue off for a leg;
/// the pull-and-hold after the deadline still runs (plan §3.5 features: continuations always run).
#[test]
fn d5_continuation_swap_needs_its_venue_on_and_the_hold_still_runs() {
    use crate::platform::records::VF_ENABLED;
    let c = with_relayer();
    let rid = "buy-5d";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont(rid);
    let swap = Op::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    px_off(1, VF_ENABLED);
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 1, 100);
    let mut c1 = c;
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c1.execute_order(
            U64(cid),
            crate::tests::out_regs(&c1, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), swap.clone()]),
            None,
            crate::tests::rev(U64(cid))
        ))),
        venue_off("dclv2.ref-labs.near", "enabled")
    );
    assert!(!load_route(rid).unwrap().pending, "nothing pulled");
    // after the deadline: pull and hold, whatever the venue
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 601 * NS_PER_SEC, 100);
    c1.execute_order(
        U64(cid),
        crate::tests::out_regs(&c1, Some(cid), vec![Op::IntentsPull(pull(q(), 1000))]),
        None,
        crate::tests::rev(U64(cid)),
    );
    assert!(load_route(rid).unwrap().pending, "the hold's pull is in flight");
}

/// A new IntentsSwap route names continuation venues on for a leg (a new entry).
#[test]
fn d5_intents_swap_continuation_venues_on_for_a_leg() {
    use crate::platform::records::VF_CHAIN_LEG;
    let mut c = account();
    let sk = SigningKey::from_bytes(&[7u8; 32]);
    let pk = format!("ed25519:{}", near_sdk::bs58::encode(sk.verifying_key().to_bytes()).into_string());
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .build());
    c.owner_set_oneclick_config(vec![pk], 300, None, None);
    let mut s = intents_swap();
    let msg = crate::intents::signed_message(s.signed_quote.as_bytes());
    s.signature =
        format!("ed25519:{}", near_sdk::bs58::encode(sk.sign(msg.as_bytes()).to_bytes()).into_string());
    px_off(1, VF_CHAIN_LEG);
    ctx_at(me().as_str(), None, T0 + 1, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(
            &mut c,
            vec![Op::NearDeposit { amount: U128(NEAR) }, Op::IntentsSwap(s.clone())],
            "i5d"
        ))),
        venue_off("dclv2.ref-labs.near", "chain_leg")
    );
}

fn feature_off(bit: u8) {
    use crate::platform::records::Px;
    records_ctx();
    let old = crate::platform::load();
    let mut new = old.clone();
    new.px.get_or_insert_with(|| Px::empty(0)).features_off |= 1 << bit;
    crate::platform::save(&old, &new);
}

/// Plan §3.5 CHAIN_ORDERS: off refuses a new Chain order and the fire of an armed one (a new
/// entry; the executor tells the user once, E8); a device's own Chain trade is not an order.
#[test]
fn d5_chain_orders_off_gates_placement_and_fires() {
    use crate::platform::model::F_CHAIN_ORDERS;
    let mut c = with_relayer();
    let args = json!({"token_in": "wrap.near", "token_out": "jensen.near", "amount_in": NEAR.to_string(),
        "min_out": "50", "trigger_meta": "", "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
        "dexes": ["v2.ref-finance.near", "dclv2.ref-labs.near"],
        "via": {"q": "zec.omft.near", "leg1_dex": "v2.ref-finance.near", "leg2_dex": "dclv2.ref-labs.near", "min_mid": "100", "max_mid": "110"}});
    let place = |c: &mut TradingAccount, now: u64| {
        input_ctx(&args, now);
        c.place_order(
            wrap(),
            a("jensen.near"),
            U128(NEAR),
            U128(50),
            String::new(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")],
        )
    };
    let id = place(&mut c, T0 + 1);
    feature_off(F_CHAIN_ORDERS);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            place(&mut c, T0 + 2);
        })),
        "E_FEATURE_OFF:CHAIN_ORDERS"
    );
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 3, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.execute_order(
            id,
            crate::tests::out_regs(
                &c,
                Some(id.0),
                vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(chain(100, 110, 50)))]
            ),
            None,
            crate::tests::rev(id)
        ))),
        "E_FEATURE_OFF:CHAIN_ORDERS"
    );
    // a device Chain trade (no order) still runs
    ctx_at(me().as_str(), None, T0 + 4, 100);
    exec(&mut c, chain_ops(), "dev-chain");
}

/// Plan §3.5 INTENTS_ROUTES: off refuses a new IntentsSwap route (before any quote check); a
/// continuation of a route already funded always runs (`cont_step`, chain/exec.rs).
#[test]
fn d5_intents_routes_off_gates_new_routes_never_continuations() {
    use crate::platform::model::F_INTENTS_ROUTES;
    let mut c = with_relayer();
    let rid = "buy-feat";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont(rid);
    feature_off(F_INTENTS_ROUTES);
    ctx_at(me().as_str(), None, T0 + 1, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(
            &mut c,
            vec![Op::NearDeposit { amount: U128(NEAR) }, Op::IntentsSwap(intents_swap())],
            "i-feat"
        ))),
        "E_FEATURE_OFF:INTENTS_ROUTES"
    );
    let swap = Op::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 2, 100);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), swap]),
        None,
        crate::tests::rev(U64(cid)),
    );
    assert!(load_route(rid).unwrap().pending, "the continuation runs");
}

/// Plan §3.5 `fee` at dispatch for routes: a Chain's leg-1 NEAR fee and an IntentsSwap's escrowed
/// fee are reserved at the effective fee (here a fee restriction's 50 bps over the creation 100).
#[test]
fn d5_routes_reserve_the_effective_fee() {
    let mut c = account();
    records_ctx();
    let old = crate::platform::load();
    let mut new = old.clone();
    new.pc.get_or_insert_with(|| crate::platform::records::Pc::compiled(100)).fee_bps = 50;
    crate::platform::save(&old, &new);
    ctx_at(me().as_str(), None, T0 + 1, 100);
    exec(&mut c, chain_ops(), "fee-chain");
    let st = st_of("fee-chain");
    assert_eq!(st.settle.fee.0, NEAR / 200, "leg 1's NEAR at 50 bps");
}

// ======================= 5d review: m1, nits 1, 5 and 6 =======================

/// `relayer_pk()` listed as a platform key (slot 40, an applied addition) and refused there, as a
/// sync leaves a leaked key's refusal.
fn list_and_refuse_relayer() {
    use crate::platform::model::{ItemKey, Val, RELAYER_ADD, S_RELAYER};
    use crate::platform::records::{Pc, Px};
    records_ctx();
    let old = crate::platform::load();
    let mut new = old.clone();
    let pc = new.pc.get_or_insert_with(|| Pc::compiled(100));
    pc.atoms.push((ItemKey::new(S_RELAYER, RELAYER_ADD, &String::from(&relayer_pk())), Val::Key(Some(40))));
    new.px.get_or_insert_with(|| Px::empty(0)).refuse_key(40);
    crate::platform::save(&old, &new);
}

fn cont_swap() -> Op {
    Op::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    }
}

/// Review m1 (chain/exec.rs fire_continuation): a platform-refused relayer key fires no
/// continuation swap (nothing pulled); the device still continues the route.
#[test]
fn m1_refused_relayer_key_fires_no_continuation_swap() {
    let mut c = with_relayer();
    list_and_refuse_relayer();
    let rid = "buy-key";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont(rid);
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 1, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.execute_order(
            U64(cid),
            crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), cont_swap()]),
            None,
            crate::tests::rev(U64(cid))
        ))),
        "E_KEY_REFUSED"
    );
    assert!(!load_route(rid).unwrap().pending, "nothing pulled");
    ctx_at(me().as_str(), None, T0 + 2, 100);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), cont_swap()]),
        None,
        crate::tests::rev(U64(cid)),
    );
    assert!(load_route(rid).unwrap().pending, "the device continues it");
}

/// Review m1 (lib.rs Chain): a device Chain whose leg 2 funds a 1Click quote opens a new route:
/// INTENTS_ROUTES off refuses it.
#[test]
fn m1_device_chain_funding_1click_needs_intents_routes() {
    use crate::platform::model::F_INTENTS_ROUTES;
    let mut c = account();
    feature_off(F_INTENTS_ROUTES);
    let mut ch = chain(100, 110, 50);
    ch.leg2 = ChainLeg::IntentsFund { signed_quote: "{}".into(), signature: "ed25519:x".into() };
    ctx_at(me().as_str(), None, T0 + 1, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(
            &mut c,
            vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))],
            "fund-off"
        ))),
        "E_FEATURE_OFF:INTENTS_ROUTES"
    );
}

/// Review nit 1: a continuation reads the effective config once, for its swap step only. A
/// pull-only step (the deadline's pull and hold, a refund, a sell's pull) is recovery: it never
/// reads the config, so a record this code can't read (after a downgrade) never blocks it, and a
/// refused relayer key still brings the funds home. The swap step fails closed (E_STATE).
#[test]
fn nit1_pull_only_continuation_steps_never_read_the_config() {
    let mut c = with_relayer();
    list_and_refuse_relayer();
    let rid = "buy-hold";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont(rid);
    records_ctx();
    env::storage_write(b"pc", &[0xEE, 1, 2, 3]);
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 1, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.execute_order(
            U64(cid),
            crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), cont_swap()]),
            None,
            crate::tests::rev(U64(cid))
        ))),
        "E_STATE"
    );
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 601 * NS_PER_SEC, 100);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(q(), 1000))]),
        None,
        crate::tests::rev(U64(cid)),
    );
    assert!(load_route(rid).unwrap().pending, "the hold's pull is in flight");
}

/// Review nit 6: a new IntentsSwap route's continuation venues are checked as the relayer will
/// fire them (`relayer` too), so no route opens on a venue the relayer's continuation is refused.
#[test]
fn nit6_intents_swap_continuation_venues_on_for_the_relayer() {
    use crate::platform::records::VF_RELAYER;
    let mut c = account();
    let sk = SigningKey::from_bytes(&[7u8; 32]);
    let pk = format!("ed25519:{}", near_sdk::bs58::encode(sk.verifying_key().to_bytes()).into_string());
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .build());
    c.owner_set_oneclick_config(vec![pk], 300, None, None);
    let mut s = intents_swap();
    let msg = crate::intents::signed_message(s.signed_quote.as_bytes());
    s.signature =
        format!("ed25519:{}", near_sdk::bs58::encode(sk.sign(msg.as_bytes()).to_bytes()).into_string());
    px_off(1, VF_RELAYER);
    ctx_at(me().as_str(), None, T0 + 1, 100);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(
            &mut c,
            vec![Op::NearDeposit { amount: U128(NEAR) }, Op::IntentsSwap(s.clone())],
            "i-relayer"
        ))),
        venue_off("dclv2.ref-labs.near", "relayer")
    );
}

/// Review nit 5: the effective leg-2 floor is never above the venue's effective `max_gas_tgas`
/// (a restriction that lowers the cap below an earlier floor composes with it): the view shows
/// the floor the fire reads, and a relayer leg 2 at the cap passes.
#[test]
fn nit5_leg2_floor_composes_under_the_venues_max_gas() {
    use crate::platform::records::{Px, VP_MAX_GAS};
    let mut c = with_relayer();
    let args = json!({"token_in": "wrap.near", "token_out": "jensen.near", "amount_in": NEAR.to_string(),
        "min_out": "50", "trigger_meta": "", "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
        "dexes": ["v2.ref-finance.near", "dclv2.ref-labs.near"],
        "via": {"q": "zec.omft.near", "leg1_dex": "v2.ref-finance.near", "leg2_dex": "dclv2.ref-labs.near", "min_mid": "100", "max_mid": "110"}});
    input_ctx(&args, T0 + 1);
    let id = c.place_order(
        wrap(),
        a("jensen.near"),
        U128(NEAR),
        U128(50),
        String::new(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")],
    );
    px_leg2_floor(1, 100);
    records_ctx();
    let old = crate::platform::load();
    let mut new = old.clone();
    new.px.get_or_insert_with(|| Px::empty(0)).patch(1, VP_MAX_GAS, 80);
    crate::platform::save(&old, &new);
    let row = c.get_effective_venues().into_iter().find(|v| v.id.as_str() == "dclv2.ref-labs.near").unwrap();
    assert_eq!((row.max_gas_tgas, row.leg2_min_gas_tgas), (80, 80));
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 5, 100);
    let mut ch = chain(100, 110, 50);
    if let ChainLeg::FtTransferCall { gas, .. } = &mut ch.leg2 {
        *gas = U64(80 * TGAS);
    }
    c.execute_order(
        id,
        crate::tests::out_regs(
            &c,
            Some(id.0),
            vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))],
        ),
        None,
        crate::tests::rev(id),
    );
    assert!(c.get_order(id).unwrap().pending, "leg 2 at the 80 TGas cap meets the composed floor");
}

/// v1.7 (WP1, §5.14 design 10): a relayer Chain fire whose leg 1 pays native NEAR (a Plach
/// `deposit_near`) marks its settle `native_trade`; a wNEAR leg 1 never does.
#[test]
fn relayer_chain_native_leg1_marks_the_settle() {
    let native = |v: &Value| {
        v.to_string().contains("\"native_trade\":true")
            || v["gate"]["Chain"]["settle"].as_str().is_some_and(|s| s.contains("\"native_trade\":true"))
    };
    let scheduled = || -> Vec<Value> {
        get_created_receipts()
            .into_iter()
            .filter(|r| r.receiver_id == me())
            .flat_map(|r| r.actions.into_iter())
            .filter_map(|x| match x {
                MockAction::FunctionCallWeight { method_name, args, .. } => {
                    if method_name == b"on_dcl_storage_checked" {
                        let (_, gate): (u64, crate::DclGate) = near_sdk::borsh::from_slice(&args).ok()?;
                        let settle = match gate {
                            crate::DclGate::Ft { settle, .. }
                            | crate::DclGate::Chain { settle, .. }
                            | crate::DclGate::Route { settle, .. } => settle,
                        };
                        Some(json!({"gate": {"Chain": {"settle": settle}}}))
                    } else {
                        near_sdk::serde_json::from_slice(&args).ok()
                    }
                }
                _ => None,
            })
            .collect()
    };
    let mut c = with_relayer();
    let place = |c: &mut TradingAccount, leg1_dex: &str, now: u64| {
        let args = json!({"token_in": "wrap.near", "token_out": "jensen.near", "amount_in": NEAR.to_string(),
            "min_out": "50", "trigger_meta": "", "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
            "dexes": [leg1_dex, "dclv2.ref-labs.near"],
            "via": {"q": "zec.omft.near", "leg1_dex": leg1_dex, "leg2_dex": "dclv2.ref-labs.near", "min_mid": "100", "max_mid": "110"}});
        input_ctx(&args, now);
        c.place_order(
            wrap(),
            a("jensen.near"),
            U128(NEAR),
            U128(50),
            String::new(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a(leg1_dex), a("dclv2.ref-labs.near")],
        )
    };
    // a wNEAR leg 1 (Rhea): no flag
    let id = place(&mut c, "v2.ref-finance.near", T0 + 1);
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 2, 100);
    c.execute_order(
        id,
        crate::tests::out_regs(
            &c,
            Some(id.0),
            vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(chain(100, 110, 50)))],
        ),
        None,
        crate::tests::rev(id),
    );
    let s = scheduled();
    assert!(!s.is_empty() && !s.iter().any(native), "{s:?}");
    // a Plach deposit_near leg 1: flagged
    let id = place(&mut c, "dex.intear.near", T0 + 3);
    let mut ch = chain(100, 110, 50);
    ch.leg1 = ChainLeg::PlachDepositNear {
        dex: a("dex.intear.near"),
        amount: U128(NEAR),
        msg: json!({"operations": [
            {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "0AAAAA==", "asset_in": "near",
                "asset_out": "nep141:zec.omft.near", "amount": {"Amount": {"ExactIn": NEAR.to_string()}}, "constraint": "100"}},
            {"Withdraw": {"asset_id": "nep141:zec.omft.near", "amount": {"Full": {"at_least": "100"}},
                "to": null, "rescue_address": null}}], "referrer": "fees.near"})
        .to_string(),
        gas: U64(80 * TGAS),
    };
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 4, 100 + LOCK_TTL_BLOCKS);
    c.execute_order(
        id,
        crate::tests::out_regs(&c, Some(id.0), vec![Op::Chain(Box::new(ch))]),
        None,
        crate::tests::rev(id),
    );
    let s = scheduled();
    assert!(s.iter().any(native), "{s:?}");
}

/// v1.7 (WP1, A-11 / UNR-C-16): a Chain's leg 1 spends exactly its amount: a split that leaves part
/// of it unswapped is `E_EXACT_SPEND` (the fee and the caps count the whole leg).
#[test]
fn chain_leg1_spends_exactly() {
    let mut c = chain(100, 110, 50);
    c.leg1 = ChainLeg::FtTransferCall {
        token: wrap(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(NEAR),
        msg: classic(6065, "wrap.near", "zec.omft.near", Some(NEAR - 1), 100),
        gas: U64(80 * TGAS),
    };
    assert!(matches!(check(&c), Err(e) if e == crate::msg::E_EXACT_SPEND));
    assert!(check(&chain(100, 110, 50)).is_ok());
    // a Plach deposit_near leg 1: its ExactIn on `near` add up to the deposit
    let plach = |exact_in: u128| {
        ChainLeg::PlachDepositNear {
        dex: a("dex.intear.near"),
        amount: U128(NEAR),
        msg: json!({"operations": [
            {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AA==", "asset_in": "near",
                "asset_out": "nep141:zec.omft.near", "amount": {"Amount": {"ExactIn": exact_in.to_string()}}, "constraint": "100"}},
            {"Withdraw": {"asset_id": "nep141:zec.omft.near", "amount": {"Full": {"at_least": "100"}},
                "to": null, "rescue_address": null}}], "referrer": "fees.near"})
        .to_string(),
        gas: U64(80 * TGAS),
    }
    };
    let mut c = chain(100, 110, 50);
    c.leg1 = plach(NEAR - 1);
    assert!(matches!(check(&c), Err(e) if e == crate::msg::E_EXACT_SPEND));
    c.leg1 = plach(NEAR);
    assert!(check(&c).is_ok());
}

// ======================= v1.7 WP6 (W-01, U1): a Chain buy's leg-1 refund =======================

/// The amounts of every `wrap.near_withdraw` the last call scheduled (U1's unwraps).
fn u1_unwraps() -> Vec<u128> {
    get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == wrap())
        .flat_map(|r| r.actions.iter())
        .filter_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, .. } if method_name == b"near_withdraw" => {
                let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
                v["amount"].as_str().map(|s| s.parse().unwrap())
            }
            _ => None,
        })
        .collect()
}

/// W10-W12 (wnear-unwrap-u1-u3.md C-T5, §4 W2): a Chain buy's wrap lands before leg 1 (`run`'s
/// wrap.near batch, then the Q view), so its settle is `wrap_separate`: leg 1 resolved 0 (W10) or
/// Failed, or refused before it left (W11: the input busy), unwraps min(amount, wrapped); a partial
/// leg 1 (W12) unwraps amount - used1 from chain_held. Each inline: the Chain's unspent budget pays.
#[test]
fn u1_chain_buy_leg1_refunds_unwrap() {
    let mut c = account();
    ctx_at(me().as_str(), None, T0 + 1, 100);
    exec(&mut c, chain_ops(), "r1");
    let st = st_of("r1");
    assert_eq!((st.settle.wrapped, st.settle.wrap_separate), (Some(U128(NEAR)), Some(true)));
    cb_ctx(vec![ok_u(0)], 101);
    c.on_chain_leg1(st.clone());
    assert_eq!(u1_unwraps(), vec![NEAR], "W10: leg 1 resolved 0");
    cb_ctx(vec![PromiseResult::Failed], 102);
    c.on_chain_leg1(st.clone());
    assert_eq!(u1_unwraps(), vec![NEAR], "W11: leg 1 Failed (a separate receipt: the wrap stayed)");
    // W11: refused before leg 1 left (its input locked since the execute)
    ctx_at(me().as_str(), None, T0 + 2, 103);
    crate::chain::lock("wrap.near", "other");
    cb_ctx(vec![ok_u(0)], 103);
    c.on_chain_start(st.clone());
    assert_eq!(u1_unwraps(), vec![NEAR], "W11: on_chain_start refused");
    crate::chain::unlock("wrap.near", "other");
    // W12: leg 1 used 40%, Q never arrived: held with used1, the 60% refund unwrapped
    let mut s2 = st.clone();
    s2.used1 = Some(U128(NEAR * 2 / 5));
    s2.before = Some(U128(0));
    cb_ctx(vec![ok_u(0)], 104);
    c.on_chain_mid(s2);
    assert_eq!(u1_unwraps(), vec![NEAR * 3 / 5], "W12: amount - used1");
    // a 1.6.0-shaped Chain settle (no `wrapped`): nothing
    let mut s3 = st;
    s3.settle.wrapped = None;
    cb_ctx(vec![ok_u(0)], 105);
    c.on_chain_leg1(s3);
    assert!(u1_unwraps().is_empty(), "I7");
}

// ---------------- v1.6.1: a Chain sell's fee comes out of its proceeds ----------------

/// A callback (or execute) receipt of this account with `balance` and `prepaid` TGas.
fn ctx161(balance: u128, prepaid: u64, height: u64, results: Vec<PromiseResult>) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(balance))
            .block_timestamp(T0 + 10)
            .block_height(height)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(prepaid))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results
    );
}

/// meme -> Q (Rhea) -> NEAR (DCL), a 95 N bound: a 0.95 N sell fee.
fn chain_sell161() -> Chain {
    let min95 = 95 * NEAR;
    Chain {
        leg1: ChainLeg::FtTransferCall {
            token: a("meme.near"),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(5_000),
            msg: classic(7001, "meme.near", "zec.omft.near", Some(5_000), 100),
            gas: U64(40 * TGAS),
        },
        leg2: ChainLeg::FtTransferCall {
            token: q(),
            receiver_id: a("dclv2.ref-labs.near"),
            amount: U128(0),
            msg: dcl(&["zec.omft.near|wrap.near|10000"], "wrap.near", min95),
            gas: U64(40 * TGAS),
        },
        q: q(),
        min_mid: U128(100),
        max_mid: U128(110),
        min_final: U128(min95),
    }
}

/// Free NEAR 0.5 N: above RESERVE, below RESERVE + the 0.95 N fee.
const LOW161: u128 = STORAGE_BYTES as u128 * 10_000_000_000_000_000_000 + NEAR / 2;

/// Red on 1.6.0 and on main before this change (E_RESERVE): a Chain sell whose fee is more than
/// the account's free NEAR is accepted (no up-front hold of the sell fee). W24: with its output's deposit and the
/// fee hop its run passes 300 - GAS_OVERHEAD 28, so these executes take the mock's ceiling (MOCK_PREPAID_TGAS).
#[test]
fn v161_chain_sell_above_free_native_is_accepted() {
    let mut c = account();
    ctx161(LOW161, crate::tests::MOCK_PREPAID_TGAS, 100, vec![]);
    exec(&mut c, vec![Op::Chain(Box::new(chain_sell161()))], "cs1");
    let _ = st_of("cs1");
}

/// v1.6.1: the same Chain sell: every step budget carries the fee hop, on_chain_settled gets
/// GAS_CALLBACK + GAS_FEE_HOP, and the settle collects the fee from the proceeds.
#[test]
fn v161_chain_sell_fee_from_proceeds() {
    let low = LOW161;
    let min95 = 95 * NEAR;
    let mut c = account();
    let ch = chain_sell161();
    ctx161(low, crate::tests::MOCK_PREPAID_TGAS, 100, vec![]);
    exec(&mut c, vec![Op::Chain(Box::new(ch))], "cs1");
    let st = st_of("cs1");
    // a Chain's leg-2 payout is never taken as wNEAR: the hop collects native NEAR only
    assert_eq!(
        (st.settle.fee_hop, st.settle.fee.0, st.settle.counted.0),
        (Some(crate::FeeHop::Native), min95 / 100, 0)
    );
    let hop = crate::GAS_FEE_HOP;
    let fz = Fz::of(&c, st.venues.as_deref(), st.settle.fee_bps);
    let (m, now) = (me(), env::block_timestamp());
    let e = fz.env(&c, &m, now);
    assert_eq!(c.budgets(&e, &st.chain, hop).0, c.budgets(&e, &st.chain, 0).0 + hop);
    // v1.7 (WP3, the lean Chain; WP0 port): the execute schedules on_chain_measured, which carries the
    // hop down to the settle: hop TGas more than the same Chain sell from an account that pays its fee
    let have = cb_gas_of("on_chain_measured");
    let mut rich = account();
    ctx161(10 * NEAR, crate::tests::MOCK_PREPAID_TGAS, 100, vec![]);
    exec(&mut rich, vec![Op::Chain(Box::new(chain_sell161()))], "cs0");
    assert_eq!(st_of("cs0").settle.fee_hop, None, "premise: the rich sell pays its fee now");
    assert_eq!(have, cb_gas_of("on_chain_measured") + hop * TGAS);
    // both accounts share the mock's storage: the Q lock goes back to the sell under test
    unlock(q().as_str(), "cs0");
    lock(q().as_str(), "cs1");
    // its static gas covers what it schedules (the budget rule), the hop included: Q 7 before, leg 1
    // used 5,000, Q 7 + 105 after
    cb_ctx(vec![ok_u(7), ok_u(5_000), ok_u(7 + 105)], 101);
    c.on_chain_measured(st);
    // its own burn is GAS_CHAIN_MEASURED_CB (measured_gas's own term), not the step callbacks' GAS_CHAIN_CB that
    // needed_by_created() counts (20 > 18.18 since CTO 25 Nov 13:38Z), as plain_legs_meet_the_budget_rule_exactly
    let need = needed_by_created() - GAS_CHAIN_CB * TGAS + GAS_CHAIN_MEASURED_CB;
    assert!(have >= need, "on_chain_measured: {have} vs {need}");
    let st = next_st("on_chain_settled");
    let have = cb_gas_of("on_chain_settled");
    assert_eq!(have, GAS_CHAIN_SETTLED_CB + hop * TGAS);
    // leg 2 delivered; the DEX's native payout has not landed yet: the settle hops
    ctx161(low, have / TGAS, 104, vec![ok_u(105)]);
    c.on_chain_settled(st);
    assert!(get_logs().iter().any(|l| l.contains("route_done")));
    assert!(!get_logs().iter().any(|l| l.contains("\"settled\"")), "{:?}", get_logs());
    assert!(have >= needed_by_created(), "on_chain_settled: the hop fits its budget");
    let rs = get_created_receipts();
    assert!(rs.iter().all(|r| r.receiver_id != a("fees.near")));
    let r = rs.iter().find(|r| r.receiver_id == me()).expect("on_sell_fee");
    let (s, used, charged, liquid, bc): (crate::SettleArgs, U128, U128, U128, Option<U128>) =
        match &r.actions[0] {
            MockAction::FunctionCallWeight { method_name, args, .. } => {
                assert_eq!(method_name, b"on_sell_fee");
                near_sdk::borsh::from_slice(args).unwrap()
            }
            x => panic!("{x:?}"),
        };
    // the hop: 95 N landed
    ctx161(low + min95, crate::GAS_SELL_FEE_CB, 106, vec![ok_u(0)]);
    c.on_sell_fee(s, used, charged, liquid, bc);
    let paid: u128 = get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a("fees.near"))
        .flat_map(|r| r.actions.iter())
        .map(|x| match x {
            MockAction::Transfer { deposit, .. } => deposit.as_yoctonear(),
            _ => 0,
        })
        .sum();
    assert_eq!(paid, min95 / 100);
    assert!(get_logs()
        .iter()
        .any(|l| l.contains("\"settled\"") && l.contains(&format!("\"fee\":\"{}\"", min95 / 100))));
}

// ======================= C70-86: a continuation registers its output =======================

/// The buy route's swap step: its Q -> `out` on DCL.
fn swap_to(out: &str) -> Op {
    Op::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&[&format!("zec.omft.near|{out}|10000")], out, 50),
        gas: U64(80 * TGAS),
    }
}

fn cont_reg(t: &str, amount: u128) -> Op {
    Op::StorageDeposit { token: a(t), amount: U128(amount) }
}

const CONT_REG: u128 = 1_250_000_000_000_000_000_000;

/// Fires continuation `cid` signed by `pk` (None: the device) with `tgas` prepaid; "ok" when it went through.
fn cont_fire(c: &mut TradingAccount, cid: u64, pk: Option<PublicKey>, tgas: u64, ops: Vec<Op>) -> String {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 1)
        .block_height(100)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(tgas));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    testing_env!(b.build());
    panics(std::panic::AssertUnwindSafe(|| {
        c.execute_order(U64(cid), ops, None, crate::tests::rev(U64(cid)));
        env::panic_str("ok")
    }))
}

/// A funded buy route whose continuation swaps to `token_out`; its continuation id.
fn cont_route_with(rid: &str, token_out: AccountId) -> u64 {
    let mut r = route(RouteKind::IntentsBuy);
    if let Some(t) = r.cont.as_mut() {
        t.token_out = token_out;
    }
    save_route(rid, &r).unwrap();
    escrow_add(NEAR / 100);
    new_cont(rid)
}

/// C70-86: a relayer continuation's swap step whose stored output is not wNEAR carries one StorageDeposit of
/// that output after the pull (`[IntentsPull, StorageDeposit, swap]`); without it `E_OUTPUT_STORAGE` before any
/// promise. With it: the registration (registration_only, its own receipt to the output) and the pull. Red on
/// 14eeb261a: the bare fire goes through (the output can park in DCL's lostfound) and the 3-op fire is
/// E_ORDER_OPS.
#[test]
fn c70_86_relayer_continuation_registers_its_output() {
    let mut c = with_relayer();
    let cid = cont_route_with("c86-1", a("jensen.near"));
    let p = || Op::IntentsPull(pull(q(), 1000));
    let big = crate::tests::MOCK_PREPAID_TGAS;
    let swap = swap_to("jensen.near");
    let bare = cont_fire(&mut c, cid, Some(relayer_pk()), big, vec![p(), swap.clone()]);
    assert_eq!(bare, crate::fires::E_OUTPUT_STORAGE);
    assert!(get_created_receipts().is_empty(), "nothing sent");
    let ops = vec![p(), cont_reg("jensen.near", CONT_REG), swap];
    assert_eq!(cont_fire(&mut c, cid, Some(relayer_pk()), big, ops), "ok");
    let rs = get_created_receipts();
    let reg = rs.iter().find(|r| r.receiver_id == a("jensen.near")).expect("the registration");
    match &reg.actions[..] {
        [MockAction::FunctionCallWeight { method_name, args, attached_deposit, .. }] => {
            assert_eq!(
                (method_name.as_slice(), attached_deposit.as_yoctonear()),
                (b"storage_deposit".as_slice(), CONT_REG)
            );
            let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
            assert_eq!(v, json!({"account_id": me(), "registration_only": true}));
        }
        x => panic!("{x:?}"),
    }
    assert!(rs.iter().any(|r| r.receiver_id == a("intents.near")), "the pull");
}

/// C70-86: at most one registration, of the stored output only, within MAX_STORAGE_DEPOSIT, and only before a
/// swap; the device may carry it and needs none. Red on 14eeb261a: every 3-op shape is E_ORDER_OPS.
#[test]
fn c70_86_continuation_registration_at_most_one() {
    let mut c = with_relayer();
    let cid = cont_route_with("c86-2", a("jensen.near"));
    let p = || Op::IntentsPull(pull(q(), 1000));
    let big = crate::tests::MOCK_PREPAID_TGAS;
    let swap = swap_to("jensen.near");
    let reg = || cont_reg("jensen.near", CONT_REG);
    let rk = || Some(relayer_pk());
    assert_eq!(cont_fire(&mut c, cid, rk(), big, vec![p(), reg(), reg(), swap.clone()]), E_ORDER_OPS);
    assert_eq!(cont_fire(&mut c, cid, rk(), big, vec![p(), reg()]), E_ORDER_OPS, "no swap");
    let other = cont_reg("other.near", CONT_REG);
    assert_eq!(cont_fire(&mut c, cid, rk(), big, vec![p(), other, swap.clone()]), "E_STORAGE_TARGET");
    let over = cont_reg("jensen.near", crate::policy::MAX_STORAGE_DEPOSIT + 1);
    assert_eq!(cont_fire(&mut c, cid, rk(), big, vec![p(), over, swap.clone()]), "E_BAD_OP");
    assert!(get_created_receipts().is_empty(), "nothing sent");
    let dev = cont_route_with("c86-2d", a("jensen.near"));
    assert_eq!(cont_fire(&mut c, dev, None, big, vec![p(), reg(), swap.clone()]), "ok", "device, registered");
    // (a fresh account: the fire above holds Q's lock)
    let mut c = with_relayer();
    let bare = cont_route_with("c86-2b", a("jensen.near"));
    assert_eq!(cont_fire(&mut c, bare, None, big, vec![p(), swap]), "ok", "device, bare");
}

/// C70-86: a continuation whose stored output is wNEAR needs no registration (a relayer fire of the bare swap
/// goes through).
#[test]
fn c70_86_wnear_output_needs_no_registration() {
    let mut c = with_relayer();
    let cid = cont_route_with("c86-3", wrap());
    let ops = vec![Op::IntentsPull(pull(q(), 1000)), swap_to("wrap.near")];
    assert_eq!(cont_fire(&mut c, cid, Some(relayer_pk()), crate::tests::MOCK_PREPAID_TGAS, ops), "ok");
    assert!(get_created_receipts().iter().all(|r| r.receiver_id != wrap()), "no registration");
}

/// C70-86: the registration's gas counts (10 + one action fee) and it stays outside the op count. The swap
/// step needs 2 action fees + the pull (50) + its callback (GAS_CHAIN_CB 20 + the leg 80 + the swap's callback
/// GAS_CHAIN_CB 20 + 2 action fees) = 190 TGas, with the registration 205 (CTO 25 Nov 13:38Z: GAS_CHAIN_CB 12 -> 20, was
/// 174 / 189; WP5b Q-E: 10 -> 12, 170 / 185); check_gas keeps GAS_OVERHEAD 28 for the execute (W24; 19 before: 223 / 224 / 209): 232 TGas
/// prepaid is E_GAS, 233 passes it; without the registration 218 passes. Red on 14eeb261a: the 3-op step is E_ORDER_OPS at any gas.
#[test]
fn c70_86_continuation_registration_gas() {
    use crate::GAS_STORAGE_DEPOSIT;
    let need = 2 * GAS_ACTION + GAS_VERIFIER + GAS_CHAIN_CB + 80 + GAS_CHAIN_CB + 2 * GAS_ACTION;
    let with_reg = need + GAS_STORAGE_DEPOSIT + GAS_ACTION;
    let dcl_gate = GAS_CHAIN_VIEW + GAS_CHAIN_CB + 2 * GAS_ACTION;
    assert_eq!((need, with_reg, dcl_gate), (192, 207, 36));
    let own = crate::policy::GAS_OVERHEAD / TGAS;
    let mut c = with_relayer();
    let p = || Op::IntentsPull(pull(q(), 1000));
    let ops = || vec![p(), cont_reg("jensen.near", CONT_REG), swap_to("jensen.near")];
    let ops_max =
        || vec![p(), cont_reg("jensen.near", crate::policy::MAX_STORAGE_DEPOSIT), swap_to("jensen.near")];
    // past check_gas: dispatched, or the mocked VM out of gas on its own host costs (it charges far more than
    // the chain; the sandbox row fires this shape at 300)
    let passed = |s: &str| s == "ok" || s.contains("GasExceeded");
    let cid = cont_route_with("c86-4", a("jensen.near"));
    assert_eq!(cont_fire(&mut c, cid, Some(relayer_pk()), with_reg + dcl_gate + own - 1, ops()), "E_GAS");
    let at = cont_fire(&mut c, cid, Some(relayer_pk()), with_reg + dcl_gate + own, ops());
    assert!(passed(&at), "{at}");
    let mut c = with_relayer();
    let cid_full = cont_route_with("c86-4f", a("jensen.near"));
    assert_eq!(cont_fire(&mut c, cid_full, Some(relayer_pk()), with_reg + own - 1, ops_max()), "E_GAS");
    let at = cont_fire(&mut c, cid_full, Some(relayer_pk()), with_reg + own, ops_max());
    assert!(passed(&at), "{at}");
    // the bare step (the device's) budgets no registration
    let mut c = with_relayer();
    let dev = cont_route_with("c86-4d", a("jensen.near"));
    let bare = || vec![p(), swap_to("jensen.near")];
    assert_eq!(cont_fire(&mut c, dev, None, need + own - 1, bare()), "E_GAS");
    let at = cont_fire(&mut c, dev, None, need + own, bare());
    assert!(passed(&at), "{at}");
}

/// C70-58: a continuation fire is live through its route's `pending` (a lock is no mark). The owner releases its Q lock while
/// the pull's callback is out: when it lands it never sends Q: held, `lock_lost`, nothing in flight after.
#[test]
fn c70_58_a_continuation_landing_after_the_release_never_sends_q() {
    let mut c = with_relayer();
    let rid = "buy-rl";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    escrow_add(NEAR / 100);
    let cid = new_cont(rid);
    let msg = dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50);
    let swap = Op::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: msg.clone(),
        gas: U64(80 * TGAS),
    };
    ctx_at(me().as_str(), Some(relayer_pk()), T0 + 1, 100);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), vec![Op::IntentsPull(pull(q(), 1000)), swap]),
        None,
        crate::tests::rev(U64(cid)),
    );
    assert_eq!(lock_of(q().as_str()).map(|l| l.0).as_deref(), Some(rid));
    assert!(crate::upgrade::in_flight(), "the fire is live: its mark (C70-78)");
    // the window's name the fire gave on_cont_pulled (C70-78)
    let mark = get_created_receipts()
        .iter()
        .flat_map(|r| r.actions.iter())
        .find_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, .. } if method_name == b"on_cont_pulled" => {
                near_sdk::serde_json::from_slice::<Value>(args).ok()
            }
            _ => None,
        })
        .and_then(|v| near_sdk::serde_json::from_value::<U64>(v["mark"].clone()).ok());
    assert!(mark.is_some(), "the mark rides in the callback args");
    ctx_at(me().as_str(), None, T0 + 2, 200);
    release_lock(q().as_str());
    assert!(crate::upgrade::in_flight(), "a release never ends a live fire");
    cb_ctx(vec![ok_u(1000)], 201);
    let leg = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg,
        gas: U64(80 * TGAS),
    };
    c.on_cont_pulled(rid.into(), pull(q(), 1000), Some(leg), None, None, None, mark);
    assert!(
        near_sdk::test_utils::get_logs().iter().any(|l| l.contains("route_held") && l.contains("lock_lost")),
        "held for the lost lock"
    );
    assert!(
        near_sdk::test_utils::get_created_receipts().iter().all(|r| r.receiver_id != q()),
        "Q never sent"
    );
    let r = c.get_route(rid.into()).unwrap();
    assert_eq!((r.state, r.pending), (RouteState::Held, false));
    assert!(!crate::upgrade::in_flight(), "and it ended");
}

// ======================= C70-40: the builder fee on a Chain =======================

const B40: &str = "partner.near";

fn builder_paid() -> u128 {
    get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a(B40))
        .flat_map(|r| r.actions.iter())
        .map(|x| match x {
            MockAction::Transfer { deposit, .. } => deposit.as_yoctonear(),
            _ => 0,
        })
        .sum()
}

/// An account whose owner approved `partner.near` at 1%, and a device Chain from it with `builder: {b: B40, f}`
/// (f 0: no builder).
fn chain_with_builder(ops: Vec<Op>, f: u32) -> (TradingAccount, ChainSt) {
    let mut c = account();
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .build());
    c.owner_approve_builder(a(B40), 1_000);
    input_ctx(&json!({"builder": {"b": B40, "f": f}}), T0 + 1);
    exec(&mut c, ops, "r1");
    let st = st_of("r1");
    (c, st)
}

/// A Chain buy: the builder's reserve is `f` of leg 1's NEAR (our base), charged pro rata on what leg 1 used and
/// paid at the settle; its transfer's TGas rides every step (`hop_tgas`). A held Q (leg 2 failed) still pays the
/// leg-1 charge, as ours; a failed leg 1 pays nothing.
#[test]
fn c70_40_chain_buy_charges_the_builder_on_leg1() {
    let bfee = NEAR * 500 / 100_000;
    let _ = chain_with_builder(chain_ops(), 0);
    let plain = cb_gas_of("on_chain_measured");
    let (mut c, st) = chain_with_builder(chain_ops(), 500);
    assert_eq!(st.settle.builder.as_ref().map(|b| (b.f, b.fee.0)), Some((500, bfee)));
    assert_eq!(cb_gas_of("on_chain_measured"), plain + crate::builder::GAS_BUILDER * TGAS);
    // leg 1 used half of its NEAR
    cb_ctx(vec![ok_u(0), ok_u(NEAR / 2), ok_u(105)], 101);
    c.on_chain_measured(st);
    let st = next_st("on_chain_settled");
    assert_eq!(st.bcharged.map(|x| x.0), Some(bfee / 2));
    assert_eq!(cb_gas_of("on_chain_settled"), GAS_CHAIN_SETTLED_CB + crate::builder::GAS_BUILDER * TGAS);
    cb_ctx(vec![ok_u(105)], 104);
    c.on_chain_settled(st);
    assert_eq!(builder_paid(), bfee / 2);
    assert!(get_logs().iter().any(|l| l.contains("\"settled\"")
        && l.contains(&format!("\"builder\":\"{B40}\",\"builder_fee\":\"{}\"", bfee / 2))));
    // leg 2 failed: Q held, the leg-1 charge earned
    let (mut c, st) = chain_with_builder(chain_ops(), 500);
    cb_ctx(vec![ok_u(0), ok_u(NEAR), ok_u(105)], 101);
    c.on_chain_measured(st);
    let st = next_st("on_chain_settled");
    cb_ctx(vec![PromiseResult::Failed], 104);
    c.on_chain_settled(st);
    assert!(get_logs().iter().any(|l| l.contains("leg2_failed")));
    assert_eq!(builder_paid(), bfee);
    // leg 1 failed: nothing
    let (mut c, st) = chain_with_builder(chain_ops(), 500);
    cb_ctx(vec![ok_u(0), PromiseResult::Failed, ok_u(0)], 101);
    c.on_chain_measured(st);
    assert_eq!(builder_paid(), 0);
}

/// A Chain sell to NEAR: the builder's reserve is `f` of the min_final bound (our base), earned once leg 2
/// delivered NEAR, as ours.
#[test]
fn c70_40_chain_sell_charges_the_builder_on_min_final() {
    let (mut c, st) = chain_with_builder(vec![Op::Chain(Box::new(chain_sell161()))], 200);
    let bfee = 95 * NEAR * 200 / 100_000;
    assert_eq!(st.settle.builder.as_ref().map(|b| b.fee.0), Some(bfee));
    assert_eq!(st.settle.counted.0, 0);
    cb_ctx(vec![ok_u(7), ok_u(5_000), ok_u(7 + 105)], 101);
    c.on_chain_measured(st);
    let st = next_st("on_chain_settled");
    assert_eq!(st.bcharged.map(|x| x.0), Some(0), "nothing on leg 1 (not the NEAR leg)");
    cb_ctx(vec![ok_u(105)], 104);
    c.on_chain_settled(st);
    assert_eq!(builder_paid(), bfee);
}

// ======================= C70-42 slice B, B0 (L2): leg_used, one arm per leg kind =======================

/// `leg` run as a continuation's swap of 1,000 Q with `res` as its result: the route's (state, spent).
fn leg_swapped(leg: ChainLeg, res: PromiseResult) -> (RouteState, u128) {
    let mut c = with_relayer();
    let rid = "b0-leg-used";
    save_route(rid, &route(RouteKind::IntentsBuy)).unwrap();
    cb_ctx(vec![res], 102);
    c.on_cont_swapped(rid.into(), U128(1000), leg, None, None);
    let r = c.get_route(rid.into()).unwrap();
    (r.state, r.spent.0)
}

/// L2 (plan §0): a typed Rhea leg (classic or DCL) reports what it used (`ft_resolve_transfer`); a resolve of "0" is
/// used 0, never the leg's whole amount (the `_ => false` arm), so a refused leg is held, not counted as spent.
#[test]
fn leg_used_rhea_zero() {
    let rhea = ChainLeg::RheaSwap {
        dex: a("v2.ref-finance.near"),
        hops: vec![RheaPathHop { pool_id: 6065, token_out: a("jensen.near") }],
        gas: U64(80 * TGAS),
    };
    let dcl = ChainLeg::DclSwap {
        dex: a("dclv2.ref-labs.near"),
        pool_ids: vec!["zec.omft.near|jensen.near|10000".into()],
        gas: U64(80 * TGAS),
    };
    for leg in [rhea, dcl] {
        assert_eq!(leg_swapped(leg.clone(), ok_u(0)), (RouteState::Held, 0), "{leg:?}: resolve 0");
        assert_eq!(leg_swapped(leg.clone(), ok_u(400)), (RouteState::Held, 400), "{leg:?}: resolve 400");
        assert_eq!(leg_swapped(leg.clone(), ok_u(1000)), (RouteState::Done, 1000), "{leg:?}: resolve all");
    }
}

/// L2 (plan §0): a native Plach buy (`deposit_near`) returns `()`: a success is the full amount, a failed receipt 0.
/// A pin, green at the base too: every caller maps a failed result to 0 before `leg_used` (exec.rs on_chain_measured,
/// on_chain_settled, on_cont_swapped); the exhaustive arm keeps it all-or-nothing.
#[test]
fn leg_used_plach_near_err() {
    let leg = ChainLeg::PlachDepositNear {
        dex: a("dex.intear.near"),
        amount: U128(1000),
        msg: String::new(),
        gas: U64(80 * TGAS),
    };
    assert_eq!(leg_swapped(leg.clone(), PromiseResult::Failed), (RouteState::Held, 0));
    assert_eq!(leg_swapped(leg, PromiseResult::Successful(vec![])), (RouteState::Done, 1000));
}

/// UNR-D-18 (c): Relayer continuation targeting `RheaDcl` with `StorageDeposit` < `MAX_STORAGE_DEPOSIT`
/// gates `on_cont_pulled` through `out.storage_balance_of(me)` -> `on_cont_dcl_checked`.
#[test]
fn unr_d_18_dcl_continuation_storage_gate() {
    let mut c = with_relayer();
    let rid = "dcl-cont-gate";
    let cid = cont_route_with(rid, a("jensen.near"));
    let ops = vec![Op::IntentsPull(pull(q(), 1000)), cont_reg("jensen.near", 0), swap_to("jensen.near")];
    assert_eq!(cont_fire(&mut c, cid, Some(relayer_pk()), 300, ops), "ok");
    assert_ne!(load_route(rid).unwrap().state, RouteState::Expired);
    let leg = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("dclv2.ref-labs.near"),
        amount: U128(1000),
        msg: dcl(&["zec.omft.near|jensen.near|10000"], "jensen.near", 50),
        gas: U64(80 * TGAS),
    };
    cb_ctx(vec![ok_u(1000)], 101);
    c.on_cont_pulled(rid.into(), pull(q(), 1000), Some(leg.clone()), None, None, None, None);
    // Scheduled storage_balance_of -> on_cont_dcl_checked, NOT DCL swap yet
    let rs = get_created_receipts();
    assert!(rs.iter().any(|r| r.receiver_id == a("jensen.near")));
    assert!(!rs.iter().any(|r| r.receiver_id == q()));
    // Unregistered ("null") => Held("output_unregistered"), Q unlocked
    cb_ctx(vec![PromiseResult::Successful(b"null".to_vec())], 102);
    c.on_cont_dcl_checked(rid.into(), U128(1000), leg.clone(), None, None);
    let r = c.get_route(rid.into()).unwrap();
    assert_eq!(r.state, RouteState::Held);
    assert!(c.get_q_lock(q()).is_none());
    assert!(!get_created_receipts().iter().any(|r| r.receiver_id == q()));

    // Registered ("{...}") => schedules Q -> DCL ft_transfer_call + on_cont_swapped
    let rid2 = "dcl-cont-gate-ok";
    let cid2 = cont_route_with(rid2, a("jensen.near"));
    let ops2 = vec![Op::IntentsPull(pull(q(), 1000)), cont_reg("jensen.near", 0), swap_to("jensen.near")];
    assert_eq!(cont_fire(&mut c, cid2, Some(relayer_pk()), 300, ops2), "ok");
    cb_ctx(vec![ok_u(1000)], 103);
    c.on_cont_pulled(rid2.into(), pull(q(), 1000), Some(leg.clone()), None, None, None, None);
    cb_ctx(vec![PromiseResult::Successful(br#"{"total":"1","available":"0"}"#.to_vec())], 104);
    c.on_cont_dcl_checked(rid2.into(), U128(1000), leg, None, None);
    assert!(get_created_receipts().iter().any(|r| r.receiver_id == q()));
}

/// UNR-D-18 (d): Continuation rejects non-required zero `StorageDeposit`, persists MS6 side cap across
/// continuation fires (`rf.save` after `reg` checks), and drops excess positive `reg` cleanly to `None`.
#[test]
fn unr_d_18_cont_storage_validation_and_rf_persistence() {
    let mut c = with_relayer();
    let cid = cont_route_with("cont-ms6", wrap());
    // Non-required zero amount (wNEAR output needs no registration) -> E_BAD_OP
    let bad_zero = vec![Op::IntentsPull(pull(q(), 1000)), cont_reg("wrap.near", 0), swap_to("wrap.near")];
    assert_eq!(cont_fire(&mut c, cid, Some(relayer_pk()), 300, bad_zero), "E_BAD_OP");

    // Reset route for clean fires; positive reg persists in Rf and drops cleanly past limit 2
    let mut r = route(RouteKind::IntentsBuy);
    if let Some(t) = r.cont.as_mut() {
        t.token_out = a("jensen.near");
        t.dexes = vec![a("v2.ref-finance.near")];
    }
    save_route("cont-ms6-loop", &r).unwrap();
    let cid = new_cont("cont-ms6-loop");
    let rhea_msg = classic(1, "zec.omft.near", "jensen.near", None, 50);
    let rhea_swap = Op::FtTransferCall {
        token: q(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(1000),
        msg: rhea_msg.clone(),
        gas: U64(80 * TGAS),
    };
    let rhea_leg = ChainLeg::FtTransferCall {
        token: q(),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(1000),
        msg: rhea_msg,
        gas: U64(80 * TGAS),
    };
    for i in 0..3u64 {
        let res = cont_fire(
            &mut c,
            cid,
            Some(relayer_pk()),
            300,
            vec![
                Op::IntentsPull(pull(q(), 1000)),
                cont_reg("jensen.near", crate::MAX_STORAGE_DEPOSIT),
                rhea_swap.clone(),
            ],
        );
        assert_eq!(res, "ok", "fire {i}");
        let regs = get_created_receipts().iter().filter(|rc| rc.receiver_id == a("jensen.near")).count();
        assert_eq!(regs, usize::from(i < 2), "fire {i}: positive reg dropped past limit 2");
        if i == 2 {
            assert!(get_logs().iter().any(|l| l.contains("side_deposit_skipped")));
        }
        cb_ctx(vec![PromiseResult::Failed], 101 + i);
        c.on_cont_pulled(
            "cont-ms6-loop".into(),
            pull(q(), 1000),
            Some(rhea_leg.clone()),
            None,
            None,
            None,
            None,
        );
    }
    assert_eq!(crate::fires::Rf::load(cid).side, vec![(a("jensen.near"), 2)]);
}

/// UNR-D-12: `Op::Chain` with `leg2 = PlachSwap` paying `nep141:<wrap>` sets `FeeHop::Wnear`, and
/// `check_route` refuses `Op::Route` `PlachSwap` to `nep141:<wrap>` at `to == 0`.
#[test]
fn unr_d_12_chain_plach_wnear_and_route_plach_wnear_refused() {
    use crate::chain::route::{check_route, LegIn, RouteLayer, RouteLeg, RouteOp};
    let (m, w, al, r) = (me(), wrap(), allow(), a("fees.near"));
    let e = env_at(&m, &w, &al, &r, T0);
    let ro = RouteOp {
        token_in: q(),
        amount: U128(1000),
        token_out: wrap(),
        min_final: U128(50),
        layers: vec![RouteLayer {
            legs: vec![RouteLeg {
                leg: ChainLeg::PlachSwap {
                    dex: a("dex.intear.near"),
                    swaps: vec![PlachHop {
                        dex_id: "slimedragon.near/xyk".into(),
                        message: "AQAAAA==".into(),
                        asset_in: "nep141:zec.omft.near".into(),
                        asset_out: "nep141:wrap.near".into(),
                    }],
                    min_out: U128(0),
                    gas: U64(80 * TGAS),
                },
                from: 0,
                to: 0,
                input: LegIn::Exact { amount: U128(1000), min_out: U128(50) },
            }],
            mids: vec![],
        }],
    };
    assert_eq!(check_route(&e, &ro), Err(crate::chain::route::E_ROUTE_SHAPE));

    let mut c = account();
    let ch = Chain {
        leg1: ChainLeg::FtTransferCall {
            token: a("meme.near"),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(1000),
            msg: classic(1, "meme.near", "zec.omft.near", None, 100),
            gas: U64(80 * TGAS),
        },
        leg2: ChainLeg::PlachSwap {
            dex: a("dex.intear.near"),
            swaps: vec![PlachHop {
                dex_id: "slimedragon.near/xyk".into(),
                message: "AQAAAA==".into(),
                asset_in: "nep141:zec.omft.near".into(),
                asset_out: "nep141:wrap.near".into(),
            }],
            min_out: U128(95 * NEAR),
            gas: U64(80 * TGAS),
        },
        q: q(),
        min_mid: U128(100),
        max_mid: U128(200),
        min_final: U128(95 * NEAR),
    };
    ctx161(LOW161, crate::tests::MOCK_PREPAID_TGAS, 100, vec![]);
    c.execute(
        vec![Op::StorageDeposit { token: q(), amount: U128(0) }, Op::Chain(Box::new(ch))],
        "ch-plach-wnear".into(),
        U64(T0 + 60 * NS_PER_SEC),
        U128(NEAR),
    );
    let st = st_of("ch-plach-wnear");
    assert_eq!(st.settle.fee_hop, Some(crate::FeeHop::Wnear));
}

/// UNR-D-13: `on_route_layer` kills middle `m` when `fl.mids[m] == 0` even if `after - before > 0`.
#[test]
fn unr_d_13_on_route_layer_kills_zero_mid_even_with_credited() {
    use crate::chain::route::{LegIn, RouteLayer, RouteLeg, RouteMid, RouteOp};
    let mut c = account();
    let ro = RouteOp {
        token_in: wrap(),
        amount: U128(1000),
        token_out: a("jensen.near"),
        min_final: U128(75),
        layers: vec![
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: ChainLeg::DclSwap {
                            dex: a("dclv2.ref-labs.near"),
                            pool_ids: vec!["wrap.near|jensen.near|2000".into()],
                            gas: U64(80 * TGAS),
                        },
                        from: 0,
                        to: 0,
                        input: LegIn::Exact { amount: U128(500), min_out: U128(25) },
                    },
                    RouteLeg {
                        leg: ChainLeg::RheaSwap {
                            dex: a("v2.ref-finance.near"),
                            hops: vec![RheaPathHop { pool_id: 1, token_out: a("usdc.near") }],
                            gas: U64(80 * TGAS),
                        },
                        from: 0,
                        to: 1,
                        input: LegIn::Exact { amount: U128(500), min_out: U128(100) },
                    },
                ],
                mids: vec![RouteMid { token: a("usdc.near"), min_mid: U128(100), max_mid: U128(200) }],
            },
            RouteLayer {
                legs: vec![RouteLeg {
                    leg: ChainLeg::PlachSwap {
                        dex: a("dex.intear.near"),
                        swaps: vec![PlachHop {
                            dex_id: "slimedragon.near/xyk".into(),
                            message: "AQAAAA==".into(),
                            asset_in: "nep141:usdc.near".into(),
                            asset_out: "nep141:jensen.near".into(),
                        }],
                        min_out: U128(0),
                        gas: U64(80 * TGAS),
                    },
                    from: 1,
                    to: 0,
                    input: LegIn::Share {
                        bps: 10_000,
                        rate: crate::chain::ChainRate { out: U128(1), per: U128(2) },
                    },
                }],
                mids: vec![],
            },
        ],
    };
    ctx_at(me().as_str(), None, T0 + 1, 100);
    c.execute(
        vec![
            Op::NearDeposit { amount: U128(1000) },
            Op::StorageDeposit { token: a("usdc.near"), amount: U128(0) },
            Op::StorageDeposit { token: a("jensen.near"), amount: U128(0) },
            Op::Route(Box::new(ro)),
        ],
        "r-d13".into(),
        U64(T0 + 60 * NS_PER_SEC),
        U128(2 * NEAR),
    );
    let rs = get_created_receipts();
    let r = rs
        .iter()
        .find(|r| r.receiver_id == me() && matches!(&r.actions[0], MockAction::FunctionCallWeight { method_name, .. } if method_name == b"on_route_layer"))
        .unwrap();
    let st: crate::chain::exec::RouteSt = match &r.actions[0] {
        MockAction::FunctionCallWeight { args, .. } => near_sdk::borsh::from_slice(args).unwrap(),
        _ => unreachable!(),
    };
    // before=0, leg 0 (to=0) used=500, leg 1 (to=mid 1) failed (used=0 -> fl.mids[0] == 0), after=150 (unrelated inflow)
    cb_ctx(vec![ok_u(0), ok_u(500), PromiseResult::Failed, ok_u(150)], 101);
    c.on_route_layer(st);
    assert!(get_logs().iter().any(|l| l.contains("not_delivered")), "{:?}", get_logs());
    assert!(!get_created_receipts().iter().any(|r| r.receiver_id == a("usdc.near") && r.actions.iter().any(|x| matches!(x, MockAction::FunctionCallWeight { method_name, .. } if method_name == b"ft_transfer_call"))));
}

/// UNR-D-14: `!in_place` partial rebase scales `o_min` pro rata (`used1 / amount_in`), and
/// `orders_full` allocates a unique non-colliding `held_rid` leaving original order intact.
#[test]
fn unr_d_14_partial_rebase_and_orders_full_disambiguates_held_rid() {
    use crate::platform::model::L_MAX_OPEN_ORDERS;
    use crate::platform::records::{Px, K_PX};

    let mut c = with_relayer();
    let via_args = json!({
        "token_in": "wrap.near",
        "token_out": "jensen.near",
        "amount_in": NEAR.to_string(),
        "min_out": "100",
        "trigger_meta": "",
        "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
        "dexes": ["v2.ref-finance.near", "dclv2.ref-labs.near"],
        "via": {
            "q": "zec.omft.near",
            "leg1_dex": "v2.ref-finance.near",
            "leg2_dex": "dclv2.ref-labs.near",
            "min_mid": "100",
            "max_mid": "200"
        }
    });
    input_ctx(&via_args, T0 + 1);
    let id = c.place_order(
        wrap(),
        a("jensen.near"),
        U128(NEAR),
        U128(100),
        String::new(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a("v2.ref-finance.near"), a("dclv2.ref-labs.near")],
    );
    let ch = chain(100, 200, 100);
    let mut st = ChainSt {
        settle: crate::SettleArgs {
            client_order_id: format!("order:{}", id.0),
            amount: U128(NEAR),
            counted: U128(NEAR),
            fee: U128(NEAR / 100),
            day_start: U64(0),
            order_id: Some(id),
            relayer_week: None,
            relayer_counted: None,
            proof: Some("wrap".into()),
            relayer_gas: None,
            fee_bps: None,
            native_trade: Some(false),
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
        },
        chain: ch,
        rid: format!("order:{}", id.0),
        before: Some(U128(0)),
        liquid: None,
        allowance: None,
        venues: None,
        skip: None,
        rate: None,
        charged: None,
        used1: Some(U128(NEAR / 2)),
        credited: Some(U128(100)),
        delta: Some(U128(100)),
        lock_in: None,
        bcharged: None,
    };
    cb_ctx(vec![], 101);
    let (h1, in_place1) = c.rebase_order(&st, 100, "leg2_failed");
    assert!(!in_place1);
    assert_eq!(h1, format!("order:{}", id.0 + 1));
    assert_eq!(c.get_order(U64(id.0 + 1)).unwrap().order.min_out.0, 50, "scaled 100 * 0.5 / 1 = 50");

    // orders_full with tight limit=2 (id and id+1 already open): disambiguates held_rid
    let mut px = Px::empty(0);
    px.limits[L_MAX_OPEN_ORDERS] = 2;
    env::storage_write(K_PX, &near_sdk::borsh::to_vec(&px).unwrap());
    st.used1 = Some(U128(NEAR / 4));
    let (h_full, in_place2) = c.rebase_order(&st, 100, "leg2_failed");
    assert!(!in_place2);
    assert_eq!(h_full, format!("order:{}:h101", id.0));
    save_route(&h_full, &route(RouteKind::Chain)).unwrap();
    let (h_full2, in_place3) = c.rebase_order(&st, 100, "leg2_failed");
    assert!(!in_place3);
    assert_eq!(h_full2, format!("order:{}:h101:1", id.0));
}

/// UNR-D-15: `route_end` charges builder when `fee == 0 && builder.is_some()` on a sell route.
#[test]
fn unr_d_15_route_end_builder_when_fee_zero() {
    use crate::chain::route::{LegIn, RouteLayer, RouteLeg, RouteOp};
    let mut c = account();
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .build());
    c.owner_approve_builder(a(B40), 1_000);
    c.fee.fee_bps = 0;
    let ro = RouteOp {
        token_in: a("meme.near"),
        amount: U128(1000),
        token_out: wrap(),
        min_final: U128(10 * NEAR),
        layers: vec![RouteLayer {
            legs: vec![
                RouteLeg {
                    leg: ChainLeg::RheaSwap {
                        dex: a("v2.ref-finance.near"),
                        hops: vec![RheaPathHop { pool_id: 1, token_out: wrap() }],
                        gas: U64(80 * TGAS),
                    },
                    from: 0,
                    to: 0,
                    input: LegIn::Exact { amount: U128(500), min_out: U128(5 * NEAR) },
                },
                RouteLeg {
                    leg: ChainLeg::DclSwap {
                        dex: a("dclv2.ref-labs.near"),
                        pool_ids: vec!["meme.near|wrap.near|2000".into()],
                        gas: U64(80 * TGAS),
                    },
                    from: 0,
                    to: 0,
                    input: LegIn::Exact { amount: U128(500), min_out: U128(5 * NEAR) },
                },
            ],
            mids: vec![],
        }],
    };
    input_ctx(&json!({"builder": {"b": B40, "f": 500}}), T0 + 1);
    exec(&mut c, vec![Op::Route(Box::new(ro))], "r-b-zero");
    let rs = get_created_receipts();
    let r = rs
        .iter()
        .find(|r| r.receiver_id == me() && matches!(&r.actions[0], MockAction::FunctionCallWeight { method_name, .. } if method_name == b"on_route_settled"))
        .unwrap();
    let st: crate::chain::exec::RouteSt = match &r.actions[0] {
        MockAction::FunctionCallWeight { args, .. } => near_sdk::borsh::from_slice(args).unwrap(),
        _ => unreachable!(),
    };
    cb_ctx(vec![ok_u(500), ok_u(500)], 101);
    c.on_route_settled(st);
    assert_eq!(builder_paid(), 10 * NEAR * 500 / 100_000);
}

/// UNR-D-16: `SeenOrders::insert` rejects control chars and `close_expired` bounds escaped IDs <= 12,000 B.
#[test]
fn unr_d_16_seen_orders_control_chars_and_close_expired_bytes_bound() {
    let mut s = crate::policy::SeenOrders::default();
    assert_eq!(s.insert("bad\nid".into(), T0 + 100, T0), Err("E_BAD_ORDER_ID"));
    assert_eq!(s.insert("bad\x00id".into(), T0 + 100, T0), Err("E_BAD_ORDER_ID"));
    assert_eq!(s.insert("bad\x7fid".into(), T0 + 100, T0), Err("E_BAD_ORDER_ID"));
    assert_eq!(s.insert("ok-é-1".into(), T0 + 100, T0), Ok(()));

    let _c = account();
    ctx_at(me().as_str(), None, T0, 100);
    for i in 0..16usize {
        let mut r = route(RouteKind::IntentsBuy);
        r.fee_escrow = U128(0);
        r.cont_deadline_ns = U64(T0 + 1);
        r.quote_deadline_ns = U64(T0 + 1);
        let id = format!("r{i:01023}");
        save_route(&id, &r).unwrap();
    }
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + ROUTE_EXPIRY_GRACE_NS + 10)
        .block_height(101)
        .storage_usage(100_000)
        .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
        .build());
    let n = close_expired(&a("fees.near"), 1_000, 0, 0, 0);
    assert!(n > 0 && n < 16, "closed={n} must stop at 12,000 B bound");
    let ev = get_logs().into_iter().find(|l| l.contains("routes_expired")).unwrap();
    assert!(ev.len() < 16_000);
    assert!(!ev.contains("\"remaining\":0"));
}

/// UNR-D-19: `on_cont_pulled` holds `"reserve"` cleanly when free liquid < `native_out`.
#[test]
fn unr_d_19_cont_pulled_reserve_holds_cleanly() {
    let mut c = with_relayer();
    let rid = "d19-cont";
    let cid = cont_route_with(rid, a("jensen.near"));
    assert_eq!(
        cont_fire(
            &mut c,
            cid,
            Some(relayer_pk()),
            300,
            vec![
                Op::IntentsPull(pull(q(), 1000)),
                cont_reg("jensen.near", crate::policy::MAX_STORAGE_DEPOSIT),
                swap_to("jensen.near"),
            ],
        ),
        "ok"
    );
    let leg = ChainLeg::PlachDepositNear {
        dex: a("dex.intear.near"),
        amount: U128(5 * NEAR),
        msg: String::new(),
        gas: U64(80 * TGAS),
    };
    // Low liquid balance (< 5 NEAR + RESERVE)
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(
                STORAGE_BYTES as u128 * 10_000_000_000_000_000_000 + crate::RESERVE + 100_000
            ))
            .block_timestamp(T0 + 10)
            .block_height(101)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![ok_u(1000)],
    );
    c.on_cont_pulled(rid.into(), pull(q(), 1000), Some(leg), None, None, None, None);
    assert_eq!(c.get_route(rid.into()).unwrap().state, RouteState::Held);
    assert!(get_logs().iter().any(|l| l.contains("\"reason\":\"reserve\"")));
    assert!(c.get_q_lock(q()).is_none());
}

/// UNR-D-21: `on_kelytra_registered` with real `DexKind::Kelytra` entry and locked `token_in`
/// aborts cleanly without sending `ft_transfer_call` deposit.
#[test]
fn unr_d_21_kelytra_registered_aborts_if_token_in_busy() {
    ctx_at("tt.near", None, 0, 100);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("tt.near"))
        .signer_account_id(a("tt.near"))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .build());
    let mut c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![Dex { id: a("kel.near"), kind: DexKind::Kelytra }],
        wrap(),
        None,
        None,
        None,
    );
    ctx_at(me().as_str(), None, T0 + 1, 100);
    lock("t0.kel.near", "other-route");
    let settle = crate::SettleArgs {
        client_order_id: "kel-busy".into(),
        amount: U128(1000),
        counted: U128(0),
        fee: U128(0),
        day_start: U64(0),
        order_id: None,
        relayer_week: None,
        relayer_counted: None,
        proof: Some("token".into()),
        relayer_gas: None,
        fee_bps: None,
        native_trade: Some(false),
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
    };
    let k = crate::venues::kelytra::KelArgs {
        buy: false,
        launch: U64(0),
        min_out: U128(10),
        dex: 0,
        ex: Some(a("kel.near")),
    };
    cb_ctx(vec![PromiseResult::Successful(vec![])], 101);
    c.on_kelytra_registered(settle, k);
    assert!(get_created_receipts().is_empty(), "must abort before deposit when t0.kel.near locked");
}

/// UNR-D-31: `abandon_reserving` pre-checks sell-fee reserve before mutating route state or escrow.
#[test]
fn unr_d_31_abandon_reserving_reserve_precheck() {
    let mut c = account();
    let mut r = route(RouteKind::IntentsSell);
    r.q_min = U128(100 * NEAR);
    save_route("r-sell-res", &r).unwrap();
    save_sell_fee("r-sell-res", Some(100));
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(crate::RESERVE + 100))
        .block_timestamp(T0 + 10)
        .storage_usage(0)
        .build());
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.owner_withdraw_from_intents(q(), U128(1000), Some(true));
    }));
    assert_eq!(err, "E_RESERVE");
    assert_eq!(load_route("r-sell-res").unwrap().state, RouteState::Funded);
}
