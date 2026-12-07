//! v1.7.0 WP5 5e (docs/contracts/ta-final-plan.md §3.3 "Callbacks never re-plan from the effective
//! table" and "The base table never changes", §3.4, §3.5 `fee`; checklist
//! docs/money-flows/config-sync-restrictions.md rows V2-V9, V12, RI2/RI3): frozen venue specs in
//! every callback, the send-step re-checks, 1.6.0 receipts on 1.7.0, the dispatch fee in every
//! settle, and overlay venues dispatchable. Every callback runs through `deliver` with the args the
//! code scheduled (or those args in their 1.6.0 shape: `as_160`).
use super::v170_config::{allocated, events, sync_ctx, with_records};
use super::v170_deliver::deliver;
use super::*;
use crate::platform::model::*;
use crate::platform::records::*;
use near_sdk::serde_json::{self, json, Value};

pub(super) const RHEA: &str = "v2.ref-finance.near";
pub(super) const DCL: &str = "dclv2.ref-labs.near";
pub(super) const PLACH: &str = "dex.intear.near";
pub(super) const MEME: &str = "meme.near";
pub(super) const Q: &str = "zec.omft.near";
pub(super) const OUT: &str = "jensen.near";
pub(super) const SHARDS_F: &str = "factory.shardsmarket.near";
pub(super) const SHARDS_T: &str = "l000143.factory.shardsmarket.near";
pub(super) const KELYTRA: &str = "exchange.kelytradevs.near";
pub(super) const NEARRR: &str = "nearrr-fun.near";
pub(super) const NIRA: &str = "nira-launch.near";
pub(super) const REVSHARE: &str = "revshare.near";
const DAY: u64 = 86_400 * NS_PER_SEC;

// ======================= helpers =======================

/// "ok", or the panic code.
pub(super) fn outcome<F: FnOnce()>(f: F) -> String {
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

/// Rhea, DCL and Plach (indices 0-2), then `extra` (3..), the automation key installed and the
/// fixed allocation made. The creation fee (STATE) is 100 bps.
pub(super) fn account_with(extra: &[(&str, DexKind)]) -> TradingAccount {
    ctx("tt.near", 0, 10 * NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    // init registers on wrap and on every DCL entry (0.5 N each)
    ctx("tt.near", 0, 10 * NEAR, T0);
    let mut dexes = vec![
        Dex { id: a(RHEA), kind: DexKind::RheaClassic },
        Dex { id: a(DCL), kind: DexKind::RheaDcl },
        Dex { id: a(PLACH), kind: DexKind::Plach },
    ];
    dexes.extend(extra.iter().map(|(id, kind)| Dex { id: a(id), kind: *kind }));
    let mut c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        dexes,
        a("wrap.near"),
        None,
        None,
        None,
    );
    ctx("owner.near", 1, 10 * NEAR, T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    allocated();
    c
}

/// Writes the platform records in a context of their own (the mocked VM checks storage
/// accounting), as a sync's receipt does: take every scheduled callback's args first.
pub(super) fn records(f: impl FnOnce(&mut Records)) {
    sync_ctx(T0);
    with_records(f);
}

/// The applied fee (`pc.fee_bps`: what a fee restriction writes; a dispatch's effective fee).
pub(super) fn set_fee(bps: u16) {
    records(|r| r.pc.get_or_insert_with(|| Pc::compiled(100)).fee_bps = bps);
}

/// A platform restriction in force: venue `index`'s `flag` off (what a sync writes in `px`).
pub(super) fn restrict(index: usize, flag: usize) {
    records(|r| r.px.get_or_insert_with(|| Px::empty(0)).set_venue_off(index, flag));
}

/// An overlay entry `id` at overlay index `idx` (venue index 32 + idx), as an applied sync writes it.
pub(super) fn overlay(id: &str, idx: u8, f: impl FnOnce(&mut VenueSpec)) {
    records(|r| {
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        let mut s = VenueSpec::default_for(DexKind::RheaClassic, Some(idx));
        f(&mut s);
        pc.atoms.retain(|(k, _)| !(k.section == S_VENUES && k.key == id));
        pc.atoms.push((ItemKey::new(S_VENUES, 0, id), Val::Venue(Some(Box::new(s)))));
    });
}

/// An overlay entry of `family` (its defaults).
pub(super) fn overlay_of(id: &str, idx: u8, family: DexKind) {
    overlay(id, idx, |s| *s = VenueSpec::default_for(family, Some(idx)));
}

/// The overlay entry `id` de-listed (the publication no longer has it).
pub(super) fn delist(id: &str) {
    records(|r| {
        if let Some(pc) = r.pc.as_mut() {
            pc.atoms.retain(|(k, _)| !(k.section == S_VENUES && k.key == id));
        }
    });
}

/// A callback context: the promise `result`, the balance, the time.
pub(super) fn cb(result: PromiseResult, balance: u128, now: u64) {
    cbs(vec![result], balance, now);
}

/// A callback context with joined promise `results` (`promise_and`), the balance, the time.
pub(super) fn cbs(results: Vec<PromiseResult>, balance: u128, now: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(balance))
            .block_timestamp(now)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results
    );
}

pub(super) fn ok_str(v: u128) -> PromiseResult {
    PromiseResult::Successful(format!("\"{v}\"").into_bytes())
}

/// Every callback this account scheduled to itself in the current context: (method, args).
pub(super) fn self_calls() -> Vec<(String, Value)> {
    get_created_receipts()
        .into_iter()
        .filter(|r| r.receiver_id == me())
        .flat_map(|r| r.actions.into_iter())
        .filter_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, .. } => Some((
                String::from_utf8(method_name).unwrap(),
                serde_json::from_slice(&args).unwrap_or_else(|_| super::v170_deliver::raw_or_json(&args)),
            )),
            _ => None,
        })
        .collect()
}

/// The callback scheduled last.
pub(super) fn scheduled() -> (String, Value) {
    self_calls().pop().expect("a scheduled callback")
}

/// A function call to `receiver` was created in the current context (`method`, or any).
pub(super) fn sent(receiver: &str, method: Option<&str>) -> bool {
    calls().iter().any(|c| c.0.as_str() == receiver && method.is_none_or(|m| c.1 == m))
}

fn strip_settle(s: &mut Value) {
    match s {
        Value::Object(m) => {
            // v1.7: the dispatch fee (WP5 5e), WP1's native-trade and no-reduce flags, WP6's U1 fields,
            // C70-83's fire gas, C70-58's mark, C70-35's wNEAR-paid sell unwrap
            for k in [
                "fee_bps",
                "native_trade",
                "no_reduce",
                "wrapped",
                "wrap_separate",
                "fire_gas",
                "mark",
                "unwrap_out",
                "auto_unwrap",
            ] {
                m.remove(k);
            }
        }
        Value::String(t) => {
            let mut x: Value = serde_json::from_str(t).unwrap();
            for k in [
                "fee_bps",
                "native_trade",
                "no_reduce",
                "wrapped",
                "wrap_separate",
                "fire_gas",
                "mark",
                "unwrap_out",
                "auto_unwrap",
            ] {
                x.as_object_mut().unwrap().remove(k);
            }
            *t = x.to_string();
        }
        _ => {}
    }
}

/// Callback args in their 1.6.0 shape: without what 1.7.0 adds (the frozen venues, an overlay
/// exchange or factory, the dispatch fee, 5d's tax view gas). Checked against the 1.6.0 structs'
/// field lists in `replay_every_160_callback`.
pub(super) fn as_160(v: &Value) -> Value {
    let mut v = v.clone();
    let o = v.as_object_mut().unwrap();
    // v1.7 (WP2): a continuation's fire charge and its frozen AUTO_UNWRAP bit
    for k in ["venues", "factory", "venue", "fc", "uw"] {
        o.remove(k);
    }
    if let Some(s) = o.get_mut("settle") {
        strip_settle(s);
    }
    if let Some(st) = o.get_mut("st").and_then(|x| x.as_object_mut()) {
        // v1.7: WP1's dropped pre-calls; WP3's measured delta, the order's rate and the leg-1 input lock
        for k in ["venues", "skip", "delta", "rate", "lock_in"] {
            st.remove(k);
        }
        if let Some(s) = st.get_mut("settle") {
            strip_settle(s);
        }
    }
    if let Some(k) = o.get_mut("k").and_then(|x| x.as_object_mut()) {
        k.remove("ex");
    }
    if let Some(g) = o.get_mut("gate").and_then(|x| x.as_object_mut()) {
        g.remove("view_gas_tgas");
    }
    // a 1.6.0 on_swap_settled is the flat settle object
    for k in ["fee_bps", "native_trade", "no_reduce", "fire_gas", "mark"] {
        o.remove(k);
    }
    v
}

/// The args as delivered: 1.7.0's own, or their 1.6.0 shape.
pub(super) fn shape(v: Value, v160: bool) -> Value {
    if v160 {
        as_160(&v)
    } else {
        v
    }
}

pub(super) fn send_refused() -> Vec<Value> {
    events("send_refused")
}

pub(super) fn settled_used() -> Option<String> {
    events("settled").first().map(|d| d["used"].as_str().unwrap_or("").to_string())
}

pub(super) fn dcl_msg(pool: &str, out: &str, min: u128) -> String {
    json!({"Swap": {"pool_ids": [pool], "output_token": out, "min_output_amount": min.to_string()}})
        .to_string()
}

pub(super) fn classic_msg(tin: &str, tout: &str, amount_in: Option<u128>, min: u128) -> String {
    let mut act = json!({"pool_id": 7, "token_in": tin, "token_out": tout, "amount_out": "0",
        "min_amount_out": min.to_string()});
    if let Some(x) = amount_in {
        act["amount_in"] = json!(x.to_string());
    }
    json!({"force": 0, "actions": [act], "skip_unwrap_near": true}).to_string()
}

/// A Chain buy: 1 N of wNEAR -> Q on `leg1_dex` (Rhea classic), Q -> OUT on `leg2_dex` (DCL).
pub(super) fn chain_buy(leg1_dex: &str, leg2_dex: &str) -> chain::Chain {
    chain::Chain {
        leg1: chain::ChainLeg::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a(leg1_dex),
            amount: U128(NEAR),
            msg: classic_msg("wrap.near", Q, Some(NEAR), 100),
            gas: U64(80 * TGAS),
        },
        leg2: chain::ChainLeg::FtTransferCall {
            token: a(Q),
            receiver_id: a(leg2_dex),
            amount: U128(0),
            msg: dcl_msg(&format!("{Q}|{OUT}|2000"), OUT, 50),
            gas: U64(80 * TGAS),
        },
        q: a(Q),
        min_mid: U128(100),
        max_mid: U128(110),
        min_final: U128(50),
    }
}

/// A device Chain buy dispatched: the scheduled `on_chain_start`.
pub(super) fn dispatch_chain_buy(c: &mut TradingAccount, ch: chain::Chain, rid: &str) -> Value {
    ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, MOCK_PREPAID_TGAS);
    exec(c, vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))], rid, 2 * NEAR);
    let (m, v) = scheduled();
    // v1.7 (WP3): the lean dispatch; the same `ChainSt` drives the 1.6.0 step callbacks (I7)
    assert!(m == "on_chain_start" || m == "on_chain_measured", "{m}");
    v
}

/// Runs a Chain buy from `on_chain_start` to the step named `upto` (not delivered), with leg 1
/// using all its input and Q arriving `credited`. Returns that step's args.
pub(super) fn chain_to(
    c: &mut TradingAccount,
    start: Value,
    upto: &str,
    credited: u128,
    v160: bool,
) -> Value {
    let mut cur = ("on_chain_start".to_string(), start);
    let script = [
        ("on_chain_start", ok_str(7)),
        ("on_chain_leg1", ok_str(NEAR)),
        ("on_chain_mid", ok_str(7 + credited)),
    ];
    for (i, (m, r)) in script.into_iter().enumerate() {
        if m == upto {
            return cur.1;
        }
        assert_eq!(cur.0, m, "step {i}");
        cb(r, 10 * NEAR, T0 + 10 + i as u64);
        deliver(c, m, &shape(cur.1.clone(), v160));
        cur = scheduled();
    }
    assert_eq!(cur.0, upto);
    cur.1
}

// ======================= item 4: the dispatch fee in every settle =======================

/// 5d duty (plan §3.5 `fee`): a Shards sell's settle charges the fee its dispatch read (here a fee
/// restriction's 50 bps), not STATE's 100 bps and not the live fee at settle time (80 bps). A
/// 1.6.0 receipt (no frozen fee) charges STATE's, as 1.6.0.
#[test]
fn e5_fee_shards_sell_settles_at_the_dispatch_fee() {
    for (v160, want) in [(false, 50), (true, 100)] {
        let mut c = account_with(&[(SHARDS_F, DexKind::ShardsToken)]);
        set_fee(50);
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        exec(&mut c, vec![shards_sell_op(SHARDS_T, 10u128.pow(24), NEAR)], "s1", 2 * NEAR);
        let (m, v) = scheduled();
        set_fee(80);
        cb(ok_str(3 * NEAR), 10 * NEAR, T0 + 2);
        deliver(&mut c, &m, &shape(v, v160));
        let (m, v) = scheduled();
        assert_eq!(m, "on_shards_settled");
        cb(PromiseResult::Successful(vec![]), 13 * NEAR, T0 + 3);
        deliver(&mut c, &m, &shape(v, v160));
        assert_eq!(fee_paid(), bps(3 * NEAR, want), "1.6.0 receipt: {v160}");
    }
}

/// The curve `near_out` settle (a Nira native sell) and the `wnear_out` settle (a RevShare sell)
/// charge the dispatch's fee bps; a 1.6.0 receipt STATE's.
#[test]
fn e5_fee_curve_near_out_and_wnear_out_settle_at_the_dispatch_fee() {
    let nira = crate::venues::CurveTrade {
        venue: a(NIRA),
        market: Some("abc".into()),
        quote: None,
        amount: U128(1_000),
        min_out: U128(NEAR),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    };
    let rev = crate::venues::CurveTrade {
        venue: a(&format!("t1.{REVSHARE}")),
        market: None,
        quote: None,
        amount: U128(1_000),
        min_out: U128(NEAR),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    };
    for (t, mode) in [(nira, "near_out"), (rev, "wnear_out")] {
        for (v160, want) in [(false, 50), (true, 100)] {
            let mut c = account_with(&[
                (NIRA, DexKind::FactoryCurve(crate::venues::FactoryPad::Nira)),
                (REVSHARE, DexKind::TokenCurve(crate::venues::TokenPad::RevShare)),
            ]);
            set_fee(50);
            ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
            exec(&mut c, vec![Op::CurveSell(t.clone())], "c1", 2 * NEAR);
            let (m, v) = scheduled();
            set_fee(80);
            assert_eq!((m.as_str(), v["mode"].as_str()), ("on_curve_settled", Some(mode)));
            // 2 N + the gas allowance arrive: the fee base is the 1 N cap either way
            let before: u128 = v["liquid_before"].as_str().unwrap().parse().unwrap();
            let allowance: u128 = v["gas_allowance"].as_str().unwrap().parse().unwrap();
            let balance = LOCKED + before + allowance + 2 * NEAR;
            if mode == "wnear_out" && !v160 {
                // C70-35 (W39): a 1.7.0 RevShare sell joined a wNEAR view (`before`, 0) and settles after a second
                // one (`on_wnear_credited`, 2 N credited); a 1.6.0 receipt has no `unwrap_out` and settles here
                cbs(vec![PromiseResult::Successful(vec![]), ok_str(0)], balance, T0 + 2);
                deliver(&mut c, &m, &v);
                let (m, v) = scheduled();
                assert_eq!(m, "on_wnear_credited");
                cb(ok_str(2 * NEAR), balance, T0 + 3);
                deliver(&mut c, &m, &v);
            } else {
                cb(PromiseResult::Successful(vec![]), balance, T0 + 2);
                deliver(&mut c, &m, &shape(v, v160));
            }
            assert_eq!(fee_paid(), bps(NEAR, want), "{mode} 1.6.0 receipt: {v160}");
        }
    }
}

/// A Kelytra sell of 1000 launch tokens for at least 0.1 wNEAR, run to `on_kelytra_done` with the
/// exchange reporting `amount_out`. The dispatch reads `fee` bps.
fn kelytra_sell_done(fee: u16, amount_out: u128, v160: bool) -> u128 {
    let mut c = account_with(&[(KELYTRA, DexKind::Kelytra)]);
    set_fee(fee);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let t = crate::venues::CurveTrade {
        venue: a(KELYTRA),
        market: Some("0".into()),
        quote: None,
        amount: U128(1_000),
        min_out: U128(NEAR / 10),
        max_out: None,
        gas: U64(crate::tests::KEL_SELL_TGAS * TGAS),
        setup: false,
    };
    exec(&mut c, vec![Op::CurveSell(t)], "k1", 2 * NEAR);
    let (m, v) = scheduled();
    set_fee(80);
    assert_eq!(m, "on_kelytra_deposited");
    cb(ok_str(1_000), 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &shape(v, v160));
    let (m, v) = scheduled();
    let out = json!({"amount_in": "1000", "amount_out": amount_out.to_string()}).to_string();
    cb(PromiseResult::Successful(out.into_bytes()), 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &shape(v, v160));
    let (m, v) = scheduled();
    assert_eq!(m, "on_kelytra_done");
    cb(PromiseResult::Successful(b"true".to_vec()), 10 * NEAR, T0 + 4);
    deliver(&mut c, &m, &shape(v, v160));
    fee_paid()
}

/// A Kelytra sell stays capped by the fee reserved at dispatch (AUDIT-K1) and reads the dispatch's
/// fee bps: an exchange reporting less than min_out pays bps of that at 50, not at STATE's 100.
#[test]
fn e5_fee_kelytra_sell_reads_the_dispatch_fee() {
    let reported = NEAR / 20;
    assert_eq!(kelytra_sell_done(50, reported, false), bps(reported, 50));
    assert_eq!(kelytra_sell_done(50, reported, true), bps(reported, 100).min(bps(NEAR / 10, 50)));
    // the cap: an honest output pays at most the reserved fee
    assert_eq!(kelytra_sell_done(50, NEAR, false), bps(NEAR / 10, 50));
}

/// A Chain sell through 1Click: the funded route's pull charges the Chain dispatch's fee bps (frozen
/// with the route, `sf`); a route a 1.6.0 dispatch funded charges STATE's. The record goes with
/// the route.
#[test]
fn e5_fee_intents_sell_pull_charges_the_dispatch_fee() {
    for (v160, want) in [(false, 50), (true, 100)] {
        let mut c = account_with(&[]);
        set_fee(80);
        let st = json!({
            "settle": {"client_order_id": "is1", "amount": "1000", "counted": "0", "fee": "0",
                "day_start": D0.to_string(), "proof": "token", "fee_bps": 50},
            "chain": {"leg1": {"FtTransferCall": {"token": MEME, "receiver_id": DCL, "amount": "1000",
                    "msg": dcl_msg(&format!("{MEME}|{Q}|2000"), Q, 100), "gas": (80 * TGAS).to_string()}},
                "leg2": {"IntentsFund": {"signed_quote": "{}", "signature": "x"}},
                "q": Q, "min_mid": "100", "max_mid": "110", "min_final": "50"},
            "rid": "is1", "credited": "105", "used1": "1000"});
        let quote = json!({"deposit_address": "addr1", "deadline_ns": T0 + DAY, "amount": "105",
            "min_amount_out": NEAR.to_string(), "amount_out": NEAR.to_string(), "slippage_bps": 100});
        cb(ok_str(105), 10 * NEAR, T0 + 2);
        deliver(&mut c, "on_chain_funded", &shape(json!({"st": st, "quote": quote}), v160));
        let r = c.get_route("is1".into()).unwrap();
        assert_eq!(r.kind, crate::chain::RouteKind::IntentsSell);
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 3);
        c.execute_order(
            r.cont_id,
            crate::tests::out_regs(
                &c,
                Some((r.cont_id).0),
                vec![Op::IntentsPull(crate::chain::exec::IntentsPull {
                    token: a("wrap.near"),
                    amount: U128(NEAR),
                })],
            ),
            None,
            crate::tests::rev(r.cont_id),
        );
        let (m, v) = scheduled();
        cb(ok_str(NEAR), 10 * NEAR, T0 + 4);
        deliver(&mut c, &m, &v);
        // v1.7 (WP2, U3): with AUTO_UNWRAP the fee is paid once the pulled wNEAR is unwrapped
        if let Some((m, v)) = self_calls().pop().filter(|(m, _)| m == "on_cont_unwrapped") {
            cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 5);
            deliver(&mut c, &m, &v);
        }
        assert_eq!(fee_paid(), bps(NEAR, want), "1.6.0 receipt: {v160}");
        assert!(
            env::storage_read(&[b"sf".as_slice(), b"is1"].concat()).is_none(),
            "the route's record goes with it"
        );
    }
}

// ======================= item 2: the send-step re-checks =======================

/// RI2/RI3, V4/V5 (plan §3.3-§3.4): `on_chain_start` sends leg 1's input; a leg venue switched off
/// since the execute refuses the Chain cleanly (a failed swap: nothing moved, Q unlocked, spend
/// back, `send_refused`), never a panic. Leg 2's venue off refuses it too (it could only hold Q).
/// A 1.6.0 receipt (no frozen rows) re-checks the same, against the base table.
#[test]
fn e5_send_on_chain_start_refuses_a_switched_off_leg_venue() {
    for (index, venue) in [(0, RHEA), (1, DCL)] {
        for v160 in [false, true] {
            let mut c = account_with(&[]);
            let start = dispatch_chain_buy(&mut c, chain_buy(RHEA, DCL), "r1");
            restrict(index, VF_ENABLED);
            cb(ok_str(7), 10 * NEAR, T0 + 2);
            deliver(&mut c, "on_chain_start", &shape(start, v160));
            assert!(!sent("wrap.near", Some("ft_transfer_call")), "leg 1 not sent ({venue}, 1.6.0 {v160})");
            assert_eq!(settled_used().as_deref(), Some("0"));
            assert!(c.get_q_lock(a(Q)).is_none());
            let r = send_refused();
            assert_eq!(
                (r.len(), r[0]["venue"].as_str(), r[0]["step"].as_str()),
                (1, Some(venue), Some("on_chain_start"))
            );
        }
    }
}

/// `on_chain_mid` sends Q into leg 2's venue: switched off since, Q stays in the wallet for the
/// route (held, `venue_off`), leg 1's NEAR-side fee earned, nothing sent.
#[test]
fn e5_send_on_chain_mid_holds_q_when_leg2_is_off() {
    for v160 in [false, true] {
        let mut c = account_with(&[]);
        let start = dispatch_chain_buy(&mut c, chain_buy(RHEA, DCL), "r1");
        let mid = chain_to(&mut c, start, "on_chain_mid", 105, v160);
        restrict(1, VF_ENABLED);
        cb(ok_str(7 + 105), 10 * NEAR, T0 + 20);
        deliver(&mut c, "on_chain_mid", &shape(mid, v160));
        assert!(!sent(Q, None), "leg 2 not sent");
        let r = c.get_route("r1".into()).unwrap();
        assert_eq!((r.state, r.credited.0), (crate::chain::RouteState::Held, 105));
        assert!(events("route_held").iter().any(|d| d["reason"] == "venue_off"));
        assert!(c.get_q_lock(a(Q)).is_none());
        assert_eq!(fee_paid(), NEAR / 100, "leg 1's fee is earned");
        assert_eq!(send_refused()[0]["step"], "on_chain_mid");
    }
}

/// Plan §3.4 "Steps that bring funds back never re-check": `on_chain_settled` (leg 2's result) runs
/// on a venue switched off after leg 2 was sent.
#[test]
fn e5_returning_steps_never_recheck() {
    let mut c = account_with(&[]);
    let start = dispatch_chain_buy(&mut c, chain_buy(RHEA, DCL), "r1");
    let mid = chain_to(&mut c, start, "on_chain_mid", 105, false);
    cb(ok_str(7 + 105), 10 * NEAR, T0 + 20);
    deliver(&mut c, "on_chain_mid", &mid);
    let (m, v) = scheduled();
    assert_eq!(m, "on_chain_settled");
    restrict(0, VF_ENABLED);
    restrict(1, VF_ENABLED);
    cb(ok_str(105), 10 * NEAR, T0 + 21);
    deliver(&mut c, &m, &v);
    assert!(events("route_done").len() == 1 && send_refused().is_empty());
}

/// A continuation buy route whose swap venue is DCL, funded (`rid`).
fn funded_buy_route(rid: &str) -> u64 {
    funded_buy_route_on(rid, &[DCL, RHEA])
}

/// A funded continuation buy route whose swap may run on `dexes`.
pub(super) fn funded_buy_route_on(rid: &str, dexes: &[&str]) -> u64 {
    use crate::chain::*;
    let r = Route {
        kind: RouteKind::IntentsBuy,
        q: a(Q),
        origin: a("wrap.near"),
        deposit_address: "addr".into(),
        funded: U128(NEAR),
        quote_amount: U128(NEAR),
        q_min: U128(990),
        q_quoted: U128(1_000),
        slippage_bps: 100,
        fee_escrow: U128(NEAR / 100),
        cont: Some(ContTerms {
            token_out: a(OUT),
            dexes: dexes.iter().map(|d| a(d)).collect(),
            min_final: U128(50),
        }),
        cont_deadline_ns: U64(T0 + 1_000 * NS_PER_SEC),
        quote_deadline_ns: U64(T0 + 2_000 * NS_PER_SEC),
        credited: U128(0),
        spent: U128(0),
        state: RouteState::Funded,
        cont_id: U64(0),
        pending: false,
        pending_height: U64(0),
    };
    save_route(rid, &r).unwrap();
    escrow_add(NEAR / 100);
    new_cont(rid)
}

/// The continuation swap sends Q into its venue: switched off between the fire and the pull's
/// result, Q stays in the wallet for the route (held, `venue_off`), the delivery's escrowed fee is
/// paid (the delivery is proven), nothing is swapped.
#[test]
fn e5_send_continuation_swap_holds_when_its_venue_is_off() {
    for v160 in [false, true] {
        let mut c = account_with(&[]);
        let cid = funded_buy_route("cb1");
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let swap = Op::FtTransferCall {
            token: a(Q),
            receiver_id: a(DCL),
            amount: U128(1_000),
            msg: dcl_msg(&format!("{Q}|{OUT}|2000"), OUT, 50),
            gas: U64(80 * TGAS),
        };
        c.execute_order(
            U64(cid),
            crate::tests::out_regs(
                &c,
                Some(cid),
                vec![
                    Op::IntentsPull(crate::chain::exec::IntentsPull { token: a(Q), amount: U128(1_000) }),
                    swap,
                ],
            ),
            None,
            crate::tests::rev(U64(cid)),
        );
        let (m, v) = scheduled();
        assert_eq!(m, "on_cont_pulled");
        restrict(1, VF_ENABLED);
        cb(ok_str(1_000), 10 * NEAR, T0 + 2);
        deliver(&mut c, &m, &shape(v, v160));
        assert!(!sent(Q, None), "no swap");
        let r = c.get_route("cb1".into()).unwrap();
        assert_eq!((r.state, r.credited.0), (crate::chain::RouteState::Held, 1_000));
        assert!(events("route_held").iter().any(|d| d["reason"] == "venue_off"));
        assert!(c.get_q_lock(a(Q)).is_none());
        assert_eq!(fee_paid(), NEAR / 100, "the delivery's escrowed fee is earned");
    }
}

pub(super) fn nearrr_buy() -> crate::venues::CurveTrade {
    use crate::venues::factory::{GAS_CB_NEARRR, GAS_TAX_VIEW};
    crate::venues::CurveTrade {
        venue: a(NEARRR),
        market: Some(format!("tok.{NEARRR}")),
        quote: None,
        amount: U128(NEAR),
        min_out: U128(100),
        max_out: None,
        // nearrr_buy_plan's declared gas (235 since the Nearrr own terms 18 / 17, CTO 25 Nov 13:38Z)
        gas: U64((GAS_TAX_VIEW + GAS_CB_NEARRR - crate::GAS_CALLBACK) * TGAS),
        setup: false,
    }
}

/// `on_nearrr_before` sends the NEAR to the pad: switched off since the execute, a clean failed swap
/// (the output token unlocked, nothing sent). Review m2: it logs `send_refused` and no
/// `nearrr_tax_refused`, which today's executor and engine read as a tax refusal.
#[test]
fn e5_send_nearrr_before_refuses_when_the_pad_is_off() {
    for v160 in [false, true] {
        let mut c = account_with(&[(NEARRR, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr))]);
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "nb", 2 * NEAR);
        let (m, v) = scheduled();
        cb(PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec()), 10 * NEAR, T0 + 2);
        deliver(&mut c, &m, &shape(v, v160));
        let (m, v) = scheduled();
        assert_eq!(m, "on_nearrr_before");
        restrict(3, VF_ENABLED);
        cb(ok_str(0), 10 * NEAR, T0 + 3);
        deliver(&mut c, &m, &shape(v, v160));
        assert!(!sent(NEARRR, Some("buy")), "no buy sent");
        assert!(events("nearrr_tax_refused").is_empty(), "no tax event for a venue switched off");
        assert_eq!(send_refused()[0]["step"], "on_nearrr_before");
        assert_eq!(settled_used().as_deref(), Some("0"));
        assert!(c.get_q_lock(a(&format!("tok.{NEARRR}"))).is_none());
    }
}

/// `on_kelytra_registered` sends the deposit: switched off since the execute, a clean failed swap
/// (the registrations are the only thing that happened; no deposit).
#[test]
fn e5_send_kelytra_registered_refuses_when_the_exchange_is_off() {
    for v160 in [false, true] {
        let mut c = account_with(&[(KELYTRA, DexKind::Kelytra)]);
        // a setup buy's run is 280 TGas, past 300 - GAS_OVERHEAD 28 (W24): the clients attach above 300 on 1.7.0
        ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, crate::tests::MOCK_PREPAID_TGAS);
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
        restrict(3, VF_ENABLED);
        cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 2);
        deliver(&mut c, &m, &shape(v, v160));
        assert!(!sent("wrap.near", None), "no deposit");
        assert_eq!(settled_used().as_deref(), Some("0"));
        assert_eq!(send_refused()[0]["venue"], KELYTRA);
    }
}

pub(super) const TAXED: &str = "ribbit-2.nearlytrade.near";

/// A relayer buy order of 0.1 N of wNEAR for TAXED on DCL, and its fire's ops.
pub(super) fn taxed_buy_order(c: &mut TradingAccount) -> u64 {
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    c.place_order(
        a("wrap.near"),
        a(TAXED),
        U128(NEAR / 10),
        U128(1_000),
        "{}".into(),
        U64(T0 + DAY),
        vec![a(DCL)],
    )
    .0
}

pub(super) fn taxed_buy_ops() -> Vec<Op> {
    vec![
        Op::NearDeposit { amount: U128(NEAR / 10) },
        Op::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a(DCL),
            amount: U128(NEAR / 10),
            msg: dcl_msg(&format!("wrap.near|{TAXED}|2000"), TAXED, 2_000),
            gas: U64(100 * TGAS),
        },
    ]
}

/// `on_tax_gate` sends the gated swap: its DEX switched off since the fire, refused, a failed swap,
/// the order reopens; nothing sent. Review m2: `send_refused` only, no `tax_gate_refused` (the gate
/// passed; a reader takes that event for a tax refusal).
#[test]
fn e5_send_tax_gate_refuses_when_the_dex_is_off() {
    for v160 in [false, true] {
        let mut c = account_with(&[]);
        let id = taxed_buy_order(&mut c);
        ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 2);
        c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), taxed_buy_ops()),
            None,
            crate::tests::rev(U64(id)),
        );
        let (mut m, mut v) = scheduled();
        if m == "on_dcl_storage_checked" {
            cb(PromiseResult::Successful(br#"{"total":"1"}"#.to_vec()), 10 * NEAR, T0 + 2);
            deliver(&mut c, &m, &v);
            (m, v) = scheduled();
        }
        assert_eq!(m, "on_tax_gate");
        restrict(1, VF_ENABLED);
        cb(PromiseResult::Failed, 10 * NEAR, T0 + 3);
        deliver(&mut c, &m, &shape(v, v160));
        assert!(!sent("wrap.near", Some("ft_transfer_call")), "no swap");
        assert!(events("tax_gate_refused").is_empty());
        assert!(!c.get_order(U64(id)).unwrap().pending, "reopened");
        assert_eq!(send_refused()[0]["step"], "on_tax_gate");
    }
}

/// `on_tax_gate_chain` starts a gated Chain: a leg venue switched off since the fire refuses it
/// before anything is locked or sent (review m2: `send_refused` only, no `tax_gate_refused`).
#[test]
fn e5_send_tax_gate_chain_refuses_when_a_leg_is_off() {
    let ch = {
        let mut x = chain_buy(RHEA, DCL);
        if let chain::ChainLeg::FtTransferCall { msg, .. } = &mut x.leg2 {
            *msg = dcl_msg(&format!("{Q}|{TAXED}|2000"), TAXED, 2_000);
        }
        x.min_final = U128(1_000);
        x
    };
    let gate = json!({"token": TAXED, "dex": DCL, "kind": "Nearly", "floor": "1000", "min_out": "2000",
        "native_out": NEAR.to_string()});
    let settle = json!({"client_order_id": "order:1", "amount": NEAR.to_string(), "counted": NEAR.to_string(),
        "fee": (NEAR / 100).to_string(), "day_start": D0.to_string(), "proof": "wrap", "fee_bps": 100});
    let rows = json!([{"id": RHEA, "family": "RheaClassic"}, {"id": DCL, "family": "RheaDcl"}]);
    for (index, v160) in [(0, false), (1, false), (0, true), (1, true)] {
        let mut c = account_with(&[]);
        restrict(index, VF_ENABLED);
        let args = json!({"settle": settle, "gate": gate, "chain": ch, "rid": "order:1", "venues": rows});
        cb(PromiseResult::Failed, 10 * NEAR, T0 + 3);
        deliver(&mut c, "on_tax_gate_chain", &shape(args, v160));
        assert!(get_created_receipts().iter().all(|r| r.receiver_id != a(Q)), "no Q view");
        assert!(c.get_q_lock(a(Q)).is_none());
        assert!(events("tax_gate_refused").is_empty());
        assert_eq!(send_refused()[0]["step"], "on_tax_gate_chain");
    }
}

/// Plan §3.3 "never a panic": a record this code can't read (a later layout after a downgrade) at a
/// send step reads as off: refused cleanly, nothing sent, no panic.
#[test]
fn e5_send_unreadable_record_refuses_without_panic() {
    let mut c = account_with(&[]);
    let start = dispatch_chain_buy(&mut c, chain_buy(RHEA, DCL), "r1");
    sync_ctx(T0);
    env::storage_write(b"px", &[9, 9, 9]);
    cb(ok_str(7), 10 * NEAR, T0 + 2);
    assert_eq!(outcome(|| deliver(&mut c, "on_chain_start", &start)), "ok");
    // nothing sent into a venue (WP6: the refused buy's wrapped NEAR is unwrapped, U1 W11)
    assert!(!sent("wrap.near", Some("ft_transfer_call")));
    assert_eq!(settled_used().as_deref(), Some("0"));
}

// ======================= item 5: overlay venues dispatchable =======================

fn plach_sell(min: u128) -> String {
    json!({"operations": [
        {"SwapSimple": {"dex_id": PLACH_PROGRAM_SEED, "message": "AAAAAQ==", "asset_in": "nep141:meme.near",
            "asset_out": "nep141:wrap.near", "amount": {"Amount": {"ExactIn": "1000"}}, "constraint": min.to_string()}},
        {"Withdraw": {"asset_id": "nep141:wrap.near", "amount": {"Full": {"at_least": min.to_string()}},
            "to": null, "rescue_address": null}}
    ]})
    .to_string()
}

pub(super) fn sell_on(venue: &str, msg: String) -> Op {
    Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(venue),
        amount: U128(1000),
        msg,
        gas: U64(100 * TGAS),
    }
}

pub(super) fn curve(
    venue: &str,
    market: Option<&str>,
    amount: u128,
    min_out: u128,
    gas: u64,
) -> crate::venues::CurveTrade {
    crate::venues::CurveTrade {
        venue: a(venue),
        market: market.map(str::to_string),
        quote: None,
        amount: U128(amount),
        min_out: U128(min_out),
        max_out: None,
        gas: U64(gas * TGAS),
        setup: false,
    }
}

/// One fixture per family: (the table entry, its family, a device trade through it).
fn family_fixtures() -> Vec<(&'static str, DexKind, Vec<Op>)> {
    use crate::venues::{AidolsPad, FactoryPad, TokenPad};
    vec![
        (
            "rhea2.near",
            DexKind::RheaClassic,
            vec![sell_on("rhea2.near", classic_msg(MEME, "wrap.near", Some(1000), 5))],
        ),
        (
            "dcl2.near",
            DexKind::RheaDcl,
            vec![sell_on("dcl2.near", dcl_msg("meme.near|wrap.near|2000", "wrap.near", 5))],
        ),
        ("plach2.near", DexKind::Plach, vec![sell_on("plach2.near", plach_sell(5))]),
        (
            SHARDS_F,
            DexKind::ShardsToken,
            vec![Op::ShardsBuy {
                token: a(SHARDS_T),
                amount: U128(NEAR / 10),
                min_out: U128(5),
                gas: U64(100 * TGAS),
                pay: None,
            }],
        ),
        (
            "aidols.near",
            DexKind::AidolsCurve(AidolsPad::Near),
            vec![Op::CurveBuy(curve("aidols.near", Some("tok.aidols.near"), NEAR / 10, 5, 100))],
        ),
        (
            "launch.vistadev.near",
            DexKind::FactoryCurve(FactoryPad::VistaLaunch),
            vec![Op::CurveBuy(curve(
                "launch.vistadev.near",
                Some("x.launch.vistadev.near"),
                NEAR / 10,
                5,
                100,
            ))],
        ),
        (NEARRR, DexKind::FactoryCurve(FactoryPad::Nearrr), vec![Op::CurveBuy(nearrr_buy())]),
        (
            "dragonpad.near",
            DexKind::FactoryCurve(FactoryPad::Dragonpad),
            vec![Op::CurveBuy(curve("dragonpad.near", Some("t.dragonpad.near"), NEAR / 10, 5, 100))],
        ),
        (
            NIRA,
            DexKind::FactoryCurve(FactoryPad::Nira),
            vec![Op::CurveSell(curve(NIRA, Some("abc"), 1_000, NEAR, 100))],
        ),
        (
            "meme-cooking.near",
            DexKind::FactoryCurve(FactoryPad::MemeCooking),
            vec![Op::CurveBuy(curve("meme-cooking.near", Some("5"), NEAR / 10, 1, 100))],
        ),
        (
            "umbrafun.near",
            DexKind::TokenCurve(TokenPad::Umbra),
            vec![Op::CurveBuy(curve("apple.umbrafun.near", None, NEAR / 10, 5, 100))],
        ),
        (
            KELYTRA,
            DexKind::Kelytra,
            vec![Op::CurveBuy(curve(KELYTRA, Some("0"), NEAR / 10, 5, crate::tests::KEL_BUY_TGAS))],
        ),
    ]
}

/// A function call: (receiver, method, args, deposit).
type Call = (String, String, Value, u128);

/// What a dispatch did: every function call (a self callback's args without the overlay's own
/// `ex` / `factory`), and the execute event.
fn dispatched() -> (Vec<Call>, Vec<Value>) {
    let cs = calls()
        .into_iter()
        .map(|(r, m, mut v, d, ..)| {
            if r == me() {
                if let Some(o) = v.as_object_mut() {
                    o.remove("factory");
                    o.remove("dex");
                    if let Some(k) = o.get_mut("k").and_then(|k| k.as_object_mut()) {
                        k.remove("ex");
                        k.remove("dex");
                    }
                }
            }
            (r.to_string(), m, v, d)
        })
        .collect();
    (cs, events("execute"))
}

/// V2, V-04 (plan §3.4, accounts created before 1.6 keep their base venues forever): an overlay
/// entry of every family dispatches exactly as a base entry of that family does (the same calls,
/// deposits, gas and settle callback; Kelytra and Nearrr callbacks name the overlay entry by id);
/// `get_venues` marks it dispatchable and `get_effective_venues` lists it at its index (32 + idx).
#[test]
fn e5_overlay_entries_of_every_family_dispatch_as_base_entries() {
    for (id, family, ops) in family_fixtures() {
        let mut base = account_with(&[(id, family)]);
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        assert_eq!(outcome(|| exec(&mut base, ops.clone(), "f1", 2 * NEAR)), "ok", "{id} as a base entry");
        let want = dispatched();
        let mut c = account_with(&[]);
        overlay_of(id, 4, family);
        let row = c.get_venues().into_iter().find(|v| v.id.as_str() == id).expect("listed");
        assert!(row.dispatchable, "{id}");
        let eff = c.get_effective_venues();
        let r = eff
            .iter()
            .find(|v| v.id.as_str() == id)
            .unwrap_or_else(|| panic!("{id} in get_effective_venues"));
        assert_eq!((r.index, r.family), (36, family));
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        assert_eq!(outcome(|| exec(&mut c, ops, "f1", 2 * NEAR)), "ok", "{id}");
        // WP5b: an overlay entry's callback position is its table index (32 + idx), never a base table position
        // (its callbacks name it by id; a base entry's carry its base index, compared above with the rest)
        for (r, _, v, ..) in calls() {
            if r == me() {
                for d in [&v["dex"], &v["k"]["dex"]].into_iter().filter(|d| !d.is_null()) {
                    assert_eq!(*d, 36, "{id}");
                }
            }
        }
        assert_eq!(dispatched(), want, "{id}");
        if matches!(family, DexKind::Kelytra) {
            assert_eq!(scheduled().1["k"]["ex"], KELYTRA, "named by id");
        }
        if family == DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr) {
            assert_eq!(scheduled().1["factory"], NEARRR, "named by id");
        }
    }
}

/// The overlay Kelytra round trip runs on the exchange its dispatch froze by id: a de-listing after
/// the deposit doesn't stop it (the swap and the withdraw bring funds back, never re-checked; no
/// E_STATE from an index into the base table); a de-listing before the deposit refuses the deposit
/// cleanly (no row: off).
#[test]
fn e5_overlay_kelytra_round_trip_runs_on_the_frozen_exchange() {
    for delist_before_deposit in [false, true] {
        let mut c = account_with(&[]);
        overlay_of(KELYTRA, 5, DexKind::Kelytra);
        // a setup buy's run, 280 TGas, is past 300 - GAS_OVERHEAD 28 (W24): the clients attach above 300
        ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, crate::tests::MOCK_PREPAID_TGAS);
        let mut t = curve(KELYTRA, Some("0"), NEAR / 10, 1_000, crate::venues::kelytra::SETUP_GAS);
        t.setup = true;
        exec(&mut c, vec![Op::CurveBuy(t)], "kb", 2 * NEAR);
        let (m, v) = scheduled();
        assert_eq!((m.as_str(), &v["k"]["ex"]), ("on_kelytra_registered", &json!(KELYTRA)));
        if delist_before_deposit {
            delist(KELYTRA);
        }
        cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 2);
        deliver(&mut c, &m, &v);
        if delist_before_deposit {
            assert!(!sent("wrap.near", None), "no deposit");
            assert_eq!(settled_used().as_deref(), Some("0"));
            continue;
        }
        assert!(calls().iter().any(|x| x.1 == "ft_transfer_call" && x.2["receiver_id"] == KELYTRA));
        let (m, v) = scheduled();
        delist(KELYTRA);
        cb(ok_str(NEAR / 10), 10 * NEAR, T0 + 3);
        deliver(&mut c, &m, &v);
        assert!(sent(KELYTRA, Some("swap_curve")));
        let (m, v) = scheduled();
        cb(
            PromiseResult::Successful(
                br#"{"amount_in":"100000000000000000000000","amount_out":"5000"}"#.to_vec(),
            ),
            10 * NEAR,
            T0 + 4,
        );
        deliver(&mut c, &m, &v);
        assert!(sent(KELYTRA, Some("withdraw")));
        let (m, v) = scheduled();
        cb(PromiseResult::Successful(b"true".to_vec()), 10 * NEAR, T0 + 5);
        deliver(&mut c, &m, &v);
        assert_eq!(settled_used().as_deref(), Some((NEAR / 10).to_string().as_str()));
    }
}

/// The overlay Nearrr buy names its factory by id through every step: the pad buy goes to the
/// overlay factory, and the token is `<label>.<that factory>`.
#[test]
fn e5_overlay_nearrr_buy_runs_on_the_frozen_factory() {
    let mut c = account_with(&[]);
    overlay_of(NEARRR, 2, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr));
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "nb", 2 * NEAR);
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), &v["factory"]), ("on_nearrr_tax", &json!(NEARRR)));
    cb(PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec()), 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(
        (m.as_str(), &v["factory"], &v["token"]),
        ("on_nearrr_before", &json!(NEARRR), &json!(format!("tok.{NEARRR}")))
    );
    cb(ok_str(0), 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    assert!(sent(NEARRR, Some("buy")));
    let (m, v) = scheduled();
    cb(ok_str(5_000), 10 * NEAR, T0 + 4);
    deliver(&mut c, &m, &v);
    assert_eq!(settled_used().as_deref(), Some(NEAR.to_string().as_str()));
}

pub(super) const PAD: &str = "pad.near";

/// A Chain sell: TOK (an Aidols-family token quoted in Q at the overlay PAD) -> Q -> wNEAR on DCL.
fn pad_chain() -> chain::Chain {
    let mut t = curve(PAD, Some("tok.pad.near"), 1_000, 100, 60);
    t.quote = Some(a(Q));
    chain::Chain {
        leg1: chain::ChainLeg::CurveSell(t),
        leg2: chain::ChainLeg::FtTransferCall {
            token: a(Q),
            receiver_id: a(DCL),
            amount: U128(0),
            msg: dcl_msg(&format!("{Q}|wrap.near|2000"), "wrap.near", 50),
            gas: U64(60 * TGAS),
        },
        q: a(Q),
        min_mid: U128(100),
        max_mid: U128(110),
        min_final: U128(50),
    }
}

pub(super) fn pad_overlay(idx: u8, quote: &str) {
    overlay(PAD, idx, |s| {
        *s = VenueSpec::default_for(DexKind::AidolsCurve(crate::venues::AidolsPad::Near), Some(idx));
        s.quote = Some(a(quote));
    });
}

/// RI2 / V4 (plan §3.3 "Callbacks never re-plan from the effective table"): a Chain whose leg 1 is
/// on an overlay entry keeps the entry its dispatch resolved. The platform replaces the entry
/// (same id, a new quote: remove + add) between the execute and leg 1: the leg is still planned
/// from the frozen entry (a live re-plan would refuse the op's quote) and the Chain completes; the
/// legs' rows ride in every step. A de-listing before leg 1 refuses the Chain cleanly instead.
#[test]
fn e5_overlay_chain_legs_plan_on_the_frozen_rows() {
    for delisted in [false, true] {
        let mut c = account_with(&[]);
        pad_overlay(3, Q);
        let start = dispatch_chain_buy(&mut c, pad_chain(), "p1");
        let rows: Vec<String> = start["st"]["venues"]
            .as_array()
            .expect("frozen rows")
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(rows, vec![PAD.to_string(), DCL.to_string()]);
        assert_eq!(start["st"]["venues"][0]["quote"], Q);
        if delisted {
            delist(PAD);
        } else {
            pad_overlay(9, "other.near");
        }
        cb(ok_str(7), 10 * NEAR, T0 + 2);
        deliver(&mut c, "on_chain_start", &start);
        if delisted {
            assert!(!sent("tok.pad.near", None));
            assert_eq!(send_refused()[0]["venue"], PAD);
            continue;
        }
        let leg1 = calls().into_iter().find(|x| x.0.as_str() == "tok.pad.near").expect("leg 1 sent");
        assert_eq!((leg1.1.as_str(), &leg1.2["receiver_id"]), ("ft_transfer_call", &json!(PAD)));
        let (m, v) = scheduled();
        assert_eq!(v["st"]["venues"][0]["quote"], Q, "the rows ride along");
        cb(ok_str(1_000), 10 * NEAR, T0 + 3);
        deliver(&mut c, &m, &v);
        let (m, v) = scheduled();
        cb(ok_str(7 + 105), 10 * NEAR, T0 + 4);
        deliver(&mut c, &m, &v);
        assert!(calls().iter().any(|x| x.0.as_str() == Q && x.2["receiver_id"] == DCL), "leg 2 sent");
        let (m, v) = scheduled();
        cb(ok_str(105), 10 * NEAR, T0 + 5);
        deliver(&mut c, &m, &v);
        assert_eq!(events("route_done").len(), 1);
    }
}

/// A context whose call input is `args` (place_order reads `via` from it).
pub(super) fn input_ctx(args: &Value, now: u64) {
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

pub(super) fn pull_swap(venue: &str) -> Vec<Op> {
    vec![
        Op::IntentsPull(crate::chain::exec::IntentsPull { token: a(Q), amount: U128(1_000) }),
        Op::FtTransferCall {
            token: a(Q),
            receiver_id: a(venue),
            amount: U128(1_000),
            msg: dcl_msg(&format!("{Q}|{OUT}|2000"), OUT, 50),
            gas: U64(80 * TGAS),
        },
    ]
}

/// A Chain order whose legs are overlay venues is placed, and the relayer's fire runs every step
/// on the frozen rows to `route_done`; a continuation whose stored venue is an overlay entry
/// pulls and swaps on it, the entry riding in `on_cont_pulled` and `on_cont_swapped`.
#[test]
fn e5_overlay_chain_order_and_continuation() {
    let (r2, d2) = ("rhea2.near", "dcl2.near");
    let mut c = account_with(&[]);
    overlay_of(r2, 0, DexKind::RheaClassic);
    overlay_of(d2, 1, DexKind::RheaDcl);
    let via = json!({"q": Q, "leg1_dex": r2, "leg2_dex": d2, "min_mid": "100", "max_mid": "110"});
    input_ctx(&json!({"via": via}), T0 + 1);
    let id = c
        .place_order(
            a("wrap.near"),
            a(OUT),
            U128(NEAR),
            U128(50),
            "{}".into(),
            U64(T0 + DAY),
            vec![a(r2), a(d2)],
        )
        .0;
    ctx_pk_gas(me().as_str(), Some(auto_pk()), 0, T0 + 2, MOCK_PREPAID_TGAS);
    c.execute_order(
        U64(id),
        crate::tests::out_regs(
            &c,
            Some(id),
            vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(chain_buy(r2, d2)))],
        ),
        None,
        crate::tests::rev(U64(id)),
    );
    let (mut m, mut v) = scheduled();
    if m == "on_dcl_storage_checked" {
        cb(PromiseResult::Successful(br#"{"total":"1"}"#.to_vec()), 10 * NEAR, T0 + 2);
        deliver(&mut c, &m, &v);
        (m, v) = scheduled();
    }
    // v1.7 (WP3): the lean Chain: one measuring callback on [Q before, leg 1, Q after], then the settle
    assert_eq!(m, "on_chain_measured");
    assert_eq!(
        v["st"]["venues"],
        json!([{"id": r2, "family": "RheaClassic"}, {"id": d2, "family": "RheaDcl"}])
    );
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 10)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![ok_str(7), ok_str(NEAR), ok_str(112)]
    );
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_chain_settled");
    assert_eq!(v["st"]["venues"][1]["id"], d2);
    cb(ok_str(105), 10 * NEAR, T0 + 11);
    deliver(&mut c, &m, &v);
    assert_eq!(events("route_done").len(), 1);
    assert!(c.get_order(U64(id)).is_none(), "filled");
    // a continuation on the overlay DCL entry
    let cid = funded_buy_route_on("co1", &[d2]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 30);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), pull_swap(d2)),
        None,
        crate::tests::rev(U64(cid)),
    );
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), &v["venue"]), ("on_cont_pulled", &json!({"id": d2, "family": "RheaDcl"})));
    cb(ok_str(1_000), 10 * NEAR, T0 + 31);
    deliver(&mut c, &m, &v);
    assert!(
        calls().iter().any(|x| x.0.as_str() == Q && x.2["receiver_id"] == d2),
        "the swap goes to the overlay venue"
    );
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), &v["venue"]["id"]), ("on_cont_swapped", &json!(d2)));
    cb(ok_str(1_000), 10 * NEAR, T0 + 32);
    deliver(&mut c, &m, &v);
    assert_eq!(c.get_route("co1".into()).unwrap().state, crate::chain::RouteState::Done);
}

/// V-05 (plan §3.4 `quote`): an Aidols-family overlay entry trades its own quote token (a new fork
/// as data); the pad's compiled quote is refused there. Without a `quote`, the compiled one.
#[test]
fn e5_overlay_aidols_quote_is_planned() {
    let mut c = account_with(&[]);
    pad_overlay(1, "q2.near");
    let mut t = curve(PAD, Some("tok.pad.near"), 1_000, 5, 100);
    t.quote = Some(a("q2.near"));
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveBuy(t.clone())], "a1", 2 * NEAR);
    let buy = calls().into_iter().find(|x| x.1 == "ft_transfer_call").unwrap();
    assert_eq!((buy.0.as_str(), &buy.2["receiver_id"]), ("q2.near", &json!(PAD)));
    t.quote = None;
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    assert_eq!(outcome(|| exec(&mut c, vec![Op::CurveBuy(t.clone())], "a2", 2 * NEAR)), "E_CURVE_QUOTE");
    // a raw msg through the same entry: never (A-01, WP1: a curve venue takes only the typed ops)
    let raw = Op::FtTransferCall {
        token: a("q2.near"),
        receiver_id: a(PAD),
        amount: U128(1_000),
        msg: crate::venues::aidols::msg(Some(&a("tok.pad.near")), 5),
        gas: U64(100 * TGAS),
    };
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 3);
    assert_eq!(outcome(|| exec(&mut c, vec![raw], "a3", 2 * NEAR)), "E_RAW_TRANSFER");
}

pub(super) fn rule(under: &[&str], exact: &[&str]) -> TokenRule {
    TokenRule { under: under.iter().map(|x| a(x)).collect(), exact: exact.iter().map(|x| a(x)).collect() }
}

/// V-03 (plan §3.4 `token_rule`, "the Vista rule as data"): an overlay entry of a family whose trades
/// name a token at an exact venue (Aidols, Vista launch / DEX, dragonpad) trades the tokens its rule
/// admits, and only those, on every path (typed ops, a raw msg, a claim).
#[test]
fn e5_overlay_token_rule_is_planned() {
    use crate::venues::{ClaimAction, CurveClaim, FactoryPad};
    let mut c = account_with(&[]);
    overlay("launch2.near", 2, |s| {
        *s = VenueSpec::default_for(DexKind::FactoryCurve(FactoryPad::VistaLaunch), Some(2));
        s.token_rule = Some(rule(&["l2.near"], &["v2t.near"]));
    });
    let buy = |m: &str| vec![Op::CurveBuy(curve("launch2.near", Some(m), NEAR / 10, 5, 100))];
    for (market, want) in [
        ("a.l2.near", "ok"),
        ("v2t.near", "ok"),
        ("a.launch.vistadev.near", "E_CURVE_MARKET"),
        ("a.launch2.near", "E_CURVE_MARKET"),
    ] {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        assert_eq!(outcome(|| exec(&mut c, buy(market), &format!("v1{market}"), 2 * NEAR)), want, "{market}");
    }
    let sell = |t: &str| {
        vec![Op::FtTransferCall {
            token: a(t),
            receiver_id: a("launch2.near"),
            amount: U128(1_000),
            msg: json!({"sell": {"min_out": "5"}}).to_string(),
            gas: U64(100 * TGAS),
        }]
    };
    // v1.7 (WP1, A-01): the raw form is refused whatever the token rule admits
    for (t, want) in [("a.l2.near", "E_RAW_TRANSFER"), ("a.launch.vistadev.near", "E_RAW_TRANSFER")] {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
        assert_eq!(outcome(|| exec(&mut c, sell(t), &format!("v2{t}"), 2 * NEAR)), want, "raw sell {t}");
    }
    let claim = |m: &str| {
        vec![Op::CurveClaim(CurveClaim {
            venue: a("launch2.near"),
            action: ClaimAction::VistaClaimPending,
            market: Some(m.into()),
            token: None,
            amount: None,
        })]
    };
    for (m, want) in [("a.l2.near", "ok"), ("a.launch.vistadev.near", "E_CURVE_MARKET")] {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 3);
        assert_eq!(outcome(|| exec(&mut c, claim(m), &format!("v3{m}"), 2 * NEAR)), want, "claim {m}");
    }
    // Aidols: the rule replaces "one label under the factory"
    overlay(PAD, 3, |s| {
        *s = VenueSpec::default_for(DexKind::AidolsCurve(crate::venues::AidolsPad::Near), Some(3));
        s.token_rule = Some(rule(&["tkn.near"], &[]));
    });
    for (m, want) in [("x.tkn.near", "ok"), ("tok.pad.near", "E_CURVE_MARKET")] {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 4);
        let ops = vec![Op::CurveBuy(curve(PAD, Some(m), NEAR / 10, 5, 100))];
        assert_eq!(outcome(|| exec(&mut c, ops, &format!("a1{m}"), 2 * NEAR)), want, "aidols {m}");
    }
    // dragonpad
    overlay("dragon2.near", 4, |s| {
        *s = VenueSpec::default_for(DexKind::FactoryCurve(FactoryPad::Dragonpad), Some(4));
        s.token_rule = Some(rule(&[], &["dt.near"]));
    });
    for (m, want) in [("dt.near", "ok"), ("t.dragon2.near", "E_CURVE_MARKET")] {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 5);
        let ops = vec![Op::CurveBuy(curve("dragon2.near", Some(m), NEAR / 10, 5, 100))];
        assert_eq!(outcome(|| exec(&mut c, ops, &format!("d1{m}"), 2 * NEAR)), want, "dragonpad {m}");
    }
}

/// Fail closed (plan §3.4; 5e): an overlay entry this code can't plan as data is not dispatchable:
/// a `token_rule` on a label family (it would change which tokens are venues) or on a family that
/// names no token at an exact venue (Nearrr's inline label, Nira, meme.cooking, Kelytra, the DEXes);
/// an overlay entry whose venues overlap an older row's (one venue, two rows: review M2, the row
/// with the lower index wins, a base row always; the sync refuses such a newcomer by name, this
/// test writes the records by hand); a label family on a top-level account. Listed
/// `dispatchable: false`, absent from `get_effective_venues`, a trade through it E_BAD_DEX.
#[test]
fn e5_overlay_entries_this_code_cant_plan_are_not_dispatchable() {
    use crate::venues::{FactoryPad, TokenPad};
    let mut c = account_with(&[("umbrafun.near", DexKind::TokenCurve(TokenPad::Umbra))]);
    let r = rule(&["any.near"], &[]);
    overlay("npad.near", 0, |s| {
        *s = VenueSpec::default_for(DexKind::TokenCurve(TokenPad::Npad), Some(0));
        s.token_rule = Some(r.clone());
    });
    overlay("nearrr2.near", 1, |s| {
        *s = VenueSpec::default_for(DexKind::FactoryCurve(FactoryPad::Nearrr), Some(1));
        s.token_rule = Some(r.clone());
    });
    overlay("rhea3.near", 2, |s| s.token_rule = Some(r.clone()));
    // overlaps: an exact entry one label under a base label row; a label entry over an exact row
    overlay_of("a.umbrafun.near", 3, DexKind::AidolsCurve(crate::venues::AidolsPad::Near));
    overlay_of("x.near", 4, DexKind::TokenCurve(TokenPad::NearFun));
    overlay_of("b.x.near", 5, DexKind::RheaClassic);
    // a label family on a top-level account: every `<x>.tld` would be a venue
    overlay_of("tld", 7, DexKind::ShardsToken);
    // and a plannable one beside them
    overlay_of("rhea2.near", 6, DexKind::RheaClassic);
    let rows: Vec<(String, bool)> = c
        .get_venues()
        .into_iter()
        .filter(|v| v.index >= 32)
        .map(|v| (v.id.to_string(), v.dispatchable))
        .collect();
    // WP5b: listed in id order (the order every applied record set holds them: `Pc::set_atoms` writes a sorted map)
    let want = [
        ("a.umbrafun.near", false),
        ("b.x.near", false),
        ("nearrr2.near", false),
        ("npad.near", false),
        ("rhea2.near", true),
        ("rhea3.near", false),
        ("tld", false),
        // WP5b (Q-H): the label entry x.near and the exact entry b.x.near under it both claim b.x.near: neither is
        // a row (today the older, x.near, was)
        ("x.near", false),
    ];
    assert_eq!(rows, want.iter().map(|(i, d)| (i.to_string(), *d)).collect::<Vec<_>>());
    let eff: Vec<String> =
        c.get_effective_venues().into_iter().filter(|v| v.index >= 32).map(|v| v.id.to_string()).collect();
    assert_eq!(eff, vec!["rhea2.near".to_string()]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let ops = vec![sell_on("rhea3.near", classic_msg(MEME, "wrap.near", Some(1000), 5))];
    assert_eq!(outcome(|| exec(&mut c, ops, "n1", 2 * NEAR)), "E_BAD_DEX");
    // WP5b (Q-H): b.x.near, claimed by the x.near curve and the exact Rhea row, fails closed on every swap path
    // (today it was a token of the older x.near curve); so does any token of x.near (its parent flag is set)
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let ops = vec![sell_on("b.x.near", classic_msg(MEME, "wrap.near", Some(1000), 5))];
    assert_eq!(outcome(|| exec(&mut c, ops, "n2", 2 * NEAR)), "E_VENUE_OVERLAP:b.x.near");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let ops = vec![Op::CurveBuy(curve("b.x.near", None, NEAR / 10, 5, 100))];
    assert_eq!(outcome(|| exec(&mut c, ops, "n3", 2 * NEAR)), "E_VENUE_OVERLAP:b.x.near");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let ops = vec![Op::CurveBuy(curve("c.x.near", None, NEAR / 10, 5, 100))];
    assert_eq!(outcome(|| exec(&mut c, ops, "n4", 2 * NEAR)), "E_VENUE_OVERLAP:c.x.near");
    // a.umbrafun.near still resolves to the base Umbra row (a token-held curve), as 1.6.0
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    exec(&mut c, vec![Op::CurveBuy(curve("a.umbrafun.near", None, NEAR / 10, 5, 100))], "u1", 2 * NEAR);
    assert!(sent("a.umbrafun.near", Some("buy")));
}

/// V9 + V12 and the order paths on an overlay entry: a 24/7 order names it and a relayer fires
/// through it; storage registers on it; recovery runs on it switched off (DexWithdraw,
/// PlachWithdraw, ShardsWithdrawQuote, a Kelytra withdraw), also with a record this code can't read
/// for base venues (read tolerantly); a removed Plach program is refused on it.
#[test]
fn e5_overlay_orders_storage_and_recovery() {
    let mut c = account_with(&[]);
    overlay_of("rhea2.near", 0, DexKind::RheaClassic);
    overlay_of("dcl2.near", 1, DexKind::RheaDcl);
    overlay_of("plach2.near", 2, DexKind::Plach);
    overlay_of(SHARDS_F, 3, DexKind::ShardsToken);
    overlay_of(KELYTRA, 4, DexKind::Kelytra);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let id = c
        .place_order(
            a(MEME),
            a("wrap.near"),
            U128(1000),
            U128(5),
            "{}".into(),
            U64(T0 + DAY),
            vec![a("rhea2.near")],
        )
        .0;
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 2);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(
                &c,
                Some(id),
                vec![sell_on("rhea2.near", classic_msg(MEME, "wrap.near", Some(1000), 5))]
            ),
            None,
            crate::tests::rev(U64(id))
        )),
        "ok"
    );
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 3);
    let reg = vec![Op::StorageDeposit { token: a("dcl2.near"), amount: U128(NEAR / 100) }];
    assert_eq!(outcome(|| exec(&mut c, reg, "s1", 2 * NEAR)), "ok", "an overlay venue is a storage target");
    for i in 32..37 {
        restrict(i, VF_ENABLED);
    }
    let rec = vec![
        Op::DexWithdraw { dex: a("rhea2.near"), token: a(MEME), amount: None },
        Op::DexWithdraw { dex: a("dcl2.near"), token: a(MEME), amount: Some(U128(5)) },
        Op::PlachWithdraw { dex: a("plach2.near"), asset_id: "nep141:meme.near".into(), amount: None },
    ];
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 4);
    assert_eq!(
        outcome(|| exec(&mut c, rec, "r1", 2 * NEAR)),
        "ok",
        "recovery on switched-off overlay venues"
    );
    assert!(sent("rhea2.near", Some("claim_lostfound")) && sent("dcl2.near", Some("withdraw_asset")));
    assert!(sent("plach2.near", Some("withdraw")));
    let rec = vec![
        Op::ShardsWithdrawQuote { token: a(SHARDS_T) },
        Op::CurveClaim(crate::venues::CurveClaim {
            venue: a(KELYTRA),
            action: crate::venues::ClaimAction::KelytraWithdraw,
            market: None,
            token: Some(a("wrap.near")),
            amount: Some(U128(5)),
        }),
    ];
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 4);
    assert_eq!(outcome(|| exec(&mut c, rec, "r1b", 2 * NEAR)), "ok");
    assert!(sent(SHARDS_T, Some("withdraw_quote")) && sent(KELYTRA, Some("withdraw")));
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 5);
    let dcl_reg = vec![Op::DexStorageDeposit { dex: a("dcl2.near") }];
    // (DCL240-1: the DCL registration op is gone on every venue, on or off)
    assert_eq!(outcome(|| exec(&mut c, dcl_reg, "r2", 2 * NEAR)), "E_BAD_OP");
    // V12 on the overlay Plach entry (back on): a removed program is refused
    records(|r| {
        let px = r.px.as_mut().unwrap();
        *px = Px::empty(0);
        px.remove_program(env::sha256_array(PLACH_PROGRAM_SEED.as_bytes()));
    });
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 6);
    let code = format!("E_PROGRAM_OFF:{PLACH_PROGRAM_SEED}");
    assert_eq!(outcome(|| exec(&mut c, vec![sell_on("plach2.near", plach_sell(5))], "p1", 2 * NEAR)), code);
    // a record this code can't read: recovery on a base venue still runs; an overlay one is unknown
    sync_ctx(T0);
    env::storage_write(b"pc", &[9, 9]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 7);
    let base_rec = vec![Op::DexWithdraw { dex: a(RHEA), token: a(MEME), amount: None }];
    assert_eq!(outcome(|| exec(&mut c, base_rec, "r3", 2 * NEAR)), "ok");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 8);
    let ov_rec = vec![Op::DexWithdraw { dex: a("rhea2.near"), token: a(MEME), amount: None }];
    assert_eq!(outcome(|| exec(&mut c, ov_rec, "r4", 2 * NEAR)), "E_BAD_DEX");
}

/// The owner's DCL storage reclaim on an overlay DCL entry: refused like every other (DCL240-2,
/// DCL 2.4.x has no storage_unregister), nothing sent.
#[test]
fn e5_owner_reclaims_overlay_dcl_storage() {
    let mut c = account_with(&[]);
    overlay_of("dcl2.near", 1, DexKind::RheaDcl);
    restrict(33, VF_ENABLED);
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    assert_eq!(outcome(|| c.owner_reclaim_dex_storage(a("dcl2.near"))), "E_BAD_DEX");
    assert!(!sent("dcl2.near", None));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Requirement A (5d) with overlay rows (5e): for random overlay entries (flags, restrictions,
    /// overrides), a relayer fire through an overlay venue is admitted exactly when
    /// `get_effective_venues` shows it `enabled` and `relayer`, and refused naming that flag.
    #[test]
    fn e5_a_fire_path_admits_exactly_the_view_for_overlay_rows(
        states in proptest::collection::vec((0u8..16, 0u8..16), 3)
    ) {
        let ids = ["rhea2.near", "rhea3.near", "rhea4.near"];
        let mut c = account_with(&[]);
        for (i, (spec, _)) in states.iter().enumerate() {
            let s = *spec;
            overlay(ids[i], i as u8, move |v| {
                (v.enabled, v.orderable, v.chain_leg, v.relayer) = (s & 1 == 0, s & 2 == 0, s & 4 == 0, s & 8 == 0);
            });
        }
        let orders: Vec<u64> = ids
            .iter()
            .enumerate()
            .map(|(i, v)| {
                // placed while the entry is fully on, as an order placed before a switch-off
                let s = states[i].0;
                overlay(v, i as u8, |_| {});
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1 + i as u64);
                let id = c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), U64(T0 + DAY), vec![a(v)]).0;
                overlay(v, i as u8, move |x| {
                    (x.enabled, x.orderable, x.chain_leg, x.relayer) = (s & 1 == 0, s & 2 == 0, s & 4 == 0, s & 8 == 0);
                });
                id
            })
            .collect();
        for (i, (_, px)) in states.iter().enumerate() {
            for flag in 0..4 {
                if px & (1 << flag) != 0 {
                    restrict(32 + i, flag);
                }
            }
        }
        let view = c.get_effective_venues();
        for (i, v) in ids.iter().enumerate() {
            let row = view.iter().find(|r| r.id.as_str() == *v).expect("a row per plannable overlay entry");
            let want = match (row.enabled, row.relayer) {
                (true, true) => "ok".to_string(),
                (false, _) => format!("E_VENUE_OFF:{v}:enabled"),
                (true, false) => format!("E_VENUE_OFF:{v}:relayer"),
            };
            ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 10 + i as u64);
            let ops = vec![sell_on(v, classic_msg(MEME, "wrap.near", Some(1000), 5))];
            let got = outcome(|| c.execute_order(U64(orders[i]), crate::tests::out_regs(&c, Some(orders[i]), ops), None, crate::tests::rev(U64(orders[i]))));
            prop_assert_eq!(got, want, "{} {:?}", v, states[i]);
        }
    }
}

// ======================= item 3: 1.6.0 callbacks on 1.7.0 (V7, V8) =======================

/// A scripted promise result: Some(bytes) = success, None = failed.
type R = Option<Vec<u8>>;

fn res(r: &R) -> PromiseResult {
    match r {
        Some(b) => PromiseResult::Successful(b.clone()),
        None => PromiseResult::Failed,
    }
}

/// The callback context for step `m` with the scripted result `r`. v1.7 (WP3): the lean Chain's
/// `on_chain_measured` takes three (Q before 7, leg 1's `r`, Q after 112), as the 1.6.0 steps took them.
fn step_ctx(m: &str, r: &R, now: u64) {
    if m != "on_chain_measured" {
        return cb(res(r), 10 * NEAR, now);
    }
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(now)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![ok_str(7), res(r), ok_str(112)]
    );
}

fn s_(v: u128) -> R {
    Some(format!("\"{v}\"").into_bytes())
}

fn raw(b: &[u8]) -> R {
    Some(b.to_vec())
}

const SETTLE_160: [&str; 10] = [
    "client_order_id",
    "amount",
    "counted",
    "fee",
    "day_start",
    "order_id",
    "relayer_week",
    "relayer_counted",
    "proof",
    "relayer_gas",
];
const CHAINST_160: [&str; 9] =
    ["settle", "chain", "rid", "before", "liquid", "used1", "charged", "credited", "allowance"];
const KEL_160: [&str; 4] = ["buy", "launch", "min_out", "dex"];
const GATE_160: [&str; 6] = ["token", "dex", "kind", "floor", "min_out", "native_out"];

/// The 1.6.0 callbacks and their params (tests/fixtures/private_callbacks_v1_6_0.txt).
fn fixture_160() -> std::collections::BTreeMap<String, Vec<String>> {
    include_str!("../../tests/fixtures/private_callbacks_v1_6_0.txt")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let (name, rest) = l.split_once('(').unwrap();
            let ps = rest
                .trim_end_matches(')')
                .split(", ")
                .filter(|p| !p.is_empty())
                .map(|p| p.split_once(':').unwrap().0.to_string())
                .collect();
            (name.to_string(), ps)
        })
        .collect()
}

fn keys_within(v: &Value, allowed: &[&str], what: &str) {
    let obj = match v {
        Value::String(s) => serde_json::from_str::<Value>(s).unwrap(),
        x => x.clone(),
    };
    for k in obj.as_object().unwrap_or_else(|| panic!("{what}: {obj}")).keys() {
        assert!(allowed.contains(&k.as_str()), "{what}: {k} is not a 1.6.0 field ({obj})");
    }
}

/// The receipt is exactly what 1.6.0 code could have scheduled: its params and every nested
/// struct's fields are 1.6.0's.
fn assert_160_shape(method: &str, v: &Value, fx: &std::collections::BTreeMap<String, Vec<String>>) {
    let params = fx.get(method).unwrap_or_else(|| panic!("{method} is not a 1.6.0 callback"));
    let p: Vec<&str> = params.iter().map(|s| s.as_str()).collect();
    keys_within(v, &p, method);
    if let Some(s) = v.get("settle") {
        keys_within(s, &SETTLE_160, "settle");
    }
    if let Some(st) = v.get("st") {
        keys_within(st, &CHAINST_160, "st");
        keys_within(&st["settle"], &SETTLE_160, "st.settle");
    }
    if let Some(k) = v.get("k") {
        keys_within(k, &KEL_160, "k");
    }
    if let Some(g) = v.get("gate") {
        keys_within(g, &GATE_160, "gate");
    }
}

/// Runs a callback chain from `first`, each receipt delivered in its 1.6.0 shape with the next
/// scripted result; records what it delivered. Every delivery must parse and run (no panic).
fn run_160(
    c: &mut TradingAccount,
    first: (String, Value),
    script: &[R],
    seen: &mut std::collections::BTreeSet<String>,
    fx: &std::collections::BTreeMap<String, Vec<String>>,
) {
    let mut cur = Some(first);
    for (i, r) in script.iter().enumerate() {
        let (m, v) = cur.take().unwrap_or_else(|| panic!("no callback for step {i}"));
        let mut v = as_160(&v);
        // v1.7 (WP1): the Nearrr steps carry the op's min_out for the fill threshold (on_nearrr_tax's
        // own `min_out` is 1.6.0's)
        if m == "on_nearrr_before" || m == "on_nearrr_settled" {
            v.as_object_mut().unwrap().remove("min_out");
        }
        assert_160_shape(&m, &v, fx);
        cb(res(r), 10 * NEAR, T0 + 100 + i as u64);
        assert_eq!(outcome(|| deliver(c, &m, &v)), "ok", "{m} (1.6.0 receipt)");
        seen.insert(m);
        cur = self_calls().pop();
    }
}

fn kelytra_swap_out() -> R {
    raw(br#"{"amount_in":"100000000000000000000000","amount_out":"5000"}"#)
}

/// The args of a gated Chain fire's `on_tax_gate_chain` (a buy of TAXED through RHEA then DCL), as
/// 1.7.0 schedules them.
fn gate_chain_args() -> Value {
    let mut ch = chain_buy(RHEA, DCL);
    if let chain::ChainLeg::FtTransferCall { msg, .. } = &mut ch.leg2 {
        *msg = dcl_msg(&format!("{Q}|{TAXED}|2000"), TAXED, 2_000);
    }
    ch.min_final = U128(1_000);
    json!({"settle": {"client_order_id": "order:1", "amount": NEAR.to_string(), "counted": NEAR.to_string(),
            "fee": (NEAR / 100).to_string(), "day_start": D0.to_string(), "proof": "wrap", "fee_bps": 100},
        "gate": {"token": TAXED, "dex": DCL, "kind": "Nearly", "floor": "1000", "min_out": "2000",
            "native_out": NEAR.to_string(), "view_gas_tgas": 5},
        "chain": ch, "rid": "order:1",
        "venues": [{"id": RHEA, "family": "RheaClassic"}, {"id": DCL, "family": "RheaDcl"}]})
}

/// V7 (plan §3.3, I7): every 1.6.0 venue and settle callback, landing on 1.7.0 as 1.6.0 code
/// scheduled it (no frozen rows, no dispatch fee: checked field by field against the 1.6.0 structs),
/// parses and runs to its end on the base table in STATE; its send steps still re-check `enabled`
/// (each refusal: the `e5_send_*` tests with `v160`). The other 17 callbacks of the I7 list read no
/// venue fact and no fee (`wp9_every_160_callback_still_parses` keeps their params).
#[test]
fn replay_every_160_callback() {
    use std::collections::BTreeSet;
    let fx = fixture_160();
    let mut seen = BTreeSet::new();
    let nearrr = DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr);
    let nira = DexKind::FactoryCurve(crate::venues::FactoryPad::Nira);
    // a Chain buy: start, leg 1, mid, settled
    let mut c = account_with(&[]);
    let start = dispatch_chain_buy(&mut c, chain_buy(RHEA, DCL), "r1");
    run_160(&mut c, ("on_chain_start".into(), start), &[s_(7), s_(NEAR), s_(112), s_(105)], &mut seen, &fx);
    assert_eq!(events("route_done").len(), 1);
    // a plain swap
    let mut c = account_with(&[]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![sell_on(DCL, dcl_msg("meme.near|wrap.near|2000", "wrap.near", 5))], "p1", 2 * NEAR);
    run_160(&mut c, scheduled(), &[s_(1_000)], &mut seen, &fx);
    // a Shards sell
    let mut c = account_with(&[(SHARDS_F, DexKind::ShardsToken)]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![shards_sell_op(SHARDS_T, 10u128.pow(24), NEAR)], "s1", 2 * NEAR);
    run_160(&mut c, scheduled(), &[s_(3 * NEAR), raw(b"")], &mut seen, &fx);
    // a Nearrr buy
    let mut c = account_with(&[(NEARRR, nearrr)]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "n1", 2 * NEAR);
    let view = raw(br#"{"mode":"Standard","buy_tax_bps":0}"#);
    run_160(&mut c, scheduled(), &[view, s_(0), s_(5_000)], &mut seen, &fx);
    assert!(events("settled").iter().any(|d| d["used"] == NEAR.to_string()));
    // a Kelytra first buy
    let mut c = account_with(&[(KELYTRA, DexKind::Kelytra)]);
    // a setup buy's run, 280 TGas, is past 300 - GAS_OVERHEAD 28 (W24): the clients attach above 300
    ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, crate::tests::MOCK_PREPAID_TGAS);
    let mut t = curve(KELYTRA, Some("0"), NEAR / 10, 1_000, crate::venues::kelytra::SETUP_GAS);
    t.setup = true;
    exec(&mut c, vec![Op::CurveBuy(t)], "k1", 2 * NEAR);
    run_160(
        &mut c,
        scheduled(),
        &[raw(b""), s_(NEAR / 10), kelytra_swap_out(), raw(b"true")],
        &mut seen,
        &fx,
    );
    // a measured curve sell
    let mut c = account_with(&[(NIRA, nira)]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveSell(curve(NIRA, Some("abc"), 1_000, NEAR, 100))], "c1", 2 * NEAR);
    run_160(&mut c, scheduled(), &[raw(b"")], &mut seen, &fx);
    // a gated order fire
    let mut c = account_with(&[]);
    let id = taxed_buy_order(&mut c);
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 2);
    let mut ops_160 =
        vec![Op::StorageDeposit { token: a(TAXED), amount: U128(crate::policy::MAX_STORAGE_DEPOSIT) }];
    ops_160.extend(taxed_buy_ops());
    c.execute_order(U64(id), ops_160, None, crate::tests::rev(U64(id)));
    run_160(&mut c, scheduled(), &[None, s_(NEAR / 10)], &mut seen, &fx);
    // a gated Chain fire
    let mut c = account_with(&[]);
    let first = ("on_tax_gate_chain".to_string(), gate_chain_args());
    // v1.7 (WP3): the 1.6.0 gate receipt dispatches the lean Chain, whose `on_chain_measured` is 1.7.0's own
    // receipt (the 1.6.0 step callbacks replay through the Chain buy above)
    run_160(&mut c, first, &[None], &mut seen, &fx);
    assert_eq!(self_calls().pop().map(|x| x.0).as_deref(), Some("on_chain_measured"));
    // a continuation's pull and swap, and a refund's delivery check and pull
    let mut c = account_with(&[]);
    let cid = funded_buy_route("cb1");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let swap = Op::FtTransferCall {
        token: a(Q),
        receiver_id: a(DCL),
        amount: U128(1_000),
        msg: dcl_msg(&format!("{Q}|{OUT}|2000"), OUT, 50),
        gas: U64(80 * TGAS),
    };
    let pull =
        |t: &str, x: u128| Op::IntentsPull(crate::chain::exec::IntentsPull { token: a(t), amount: U128(x) });
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), vec![pull(Q, 1_000), swap]),
        None,
        crate::tests::rev(U64(cid)),
    );
    run_160(&mut c, scheduled(), &[s_(1_000), s_(1_000)], &mut seen, &fx);
    let mut c = account_with(&[]);
    let cid = funded_buy_route("rf1");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2_001 * NS_PER_SEC);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), vec![pull("wrap.near", NEAR)]),
        None,
        crate::tests::rev(U64(cid)),
    );
    run_160(&mut c, scheduled(), &[s_(0), s_(NEAR)], &mut seen, &fx);
    assert_eq!(c.get_route("rf1".into()).unwrap().state, crate::chain::RouteState::Refunded);
    // a Chain sell's 1Click funding, and an IntentsSwap's funding
    let mut c = account_with(&[]);
    let st = json!({
        "settle": {"client_order_id": "is1", "amount": "1000", "counted": "0", "fee": "0",
            "day_start": D0.to_string(), "proof": "token", "fee_bps": 100},
        "chain": {"leg1": {"FtTransferCall": {"token": MEME, "receiver_id": DCL, "amount": "1000",
                "msg": dcl_msg(&format!("{MEME}|{Q}|2000"), Q, 100), "gas": (80 * TGAS).to_string()}},
            "leg2": {"IntentsFund": {"signed_quote": "{}", "signature": "x"}},
            "q": Q, "min_mid": "100", "max_mid": "110", "min_final": "50"},
        "rid": "is1", "credited": "105", "used1": "1000", "venues": [{"id": DCL, "family": "RheaDcl"}]});
    let quote = json!({"deposit_address": "addr1", "deadline_ns": T0 + DAY, "amount": "105",
        "min_amount_out": NEAR.to_string(), "amount_out": NEAR.to_string(), "slippage_bps": 100});
    run_160(
        &mut c,
        ("on_chain_funded".into(), json!({"st": st, "quote": quote})),
        &[s_(105)],
        &mut seen,
        &fx,
    );
    let _ = funded_buy_route("rb1");
    let settle = json!({"client_order_id": "rb1", "amount": NEAR.to_string(), "counted": NEAR.to_string(),
        "fee": (NEAR / 100).to_string(), "day_start": D0.to_string(), "proof": "wrap", "fee_bps": 100});
    run_160(
        &mut c,
        ("on_route_funded".into(), json!({"rid": "rb1", "settle": settle})),
        &[s_(NEAR)],
        &mut seen,
        &fx,
    );
    // every venue and settle callback of the I7 list, and the list partitioned
    let want: BTreeSet<String> = super::v170_deliver::VENUE_CALLBACKS.iter().map(|s| s.to_string()).collect();
    assert_eq!(seen, want);
    let others: BTreeSet<String> = fx.keys().filter(|k| !want.contains(*k)).cloned().collect();
    assert_eq!(others.len(), 17, "{others:?}");
    for m in &others {
        assert!(!m.contains("chain") && !m.contains("cont") && !m.contains("settle"), "{m}");
    }
}

/// V8 (plan §3.3 "The base table never changes"): a 1.6.0 Nearrr or Kelytra callback in flight
/// across the upgrade carries an index into STATE's allowlist. After the hop and a sync that adds
/// overlay Nearrr and Kelytra entries, patches the base entries and switches another venue off, the
/// index still resolves to the same base entry: the pad buy and the swap go to the base venues.
#[test]
fn nearrr_kelytra_index_resolves_after_upgrade() {
    let nearrr = DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr);
    let mut c = account_with(&[(NEARRR, nearrr), (KELYTRA, DexKind::Kelytra)]);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "n1", 2 * NEAR);
    let (mn, vn) = scheduled();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    exec(
        &mut c,
        vec![Op::CurveBuy(curve(KELYTRA, Some("0"), NEAR / 10, 5, crate::tests::KEL_BUY_TGAS))],
        "k1",
        2 * NEAR,
    );
    let (mk, vk) = scheduled();
    let (vn, vk) = (as_160(&vn), as_160(&vk));
    assert_eq!((vn["dex"].clone(), vk["k"]["dex"].clone()), (json!(3), json!(4)));
    // the hop from 1.6.0 (sv 160): migrate keeps STATE's allowlist
    env::state_write(&c);
    env::storage_write(crate::upgrade::K_STATE_VERSION, &160u32.to_le_bytes());
    // the hop lands once the settle window and the Nearrr lock have passed (R2-09); the callbacks
    // land later still
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 3)
        .block_height(10_000)
        .storage_usage(1_000_000)
        .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
        .build());
    let mut c = TradingAccount::migrate();
    overlay_of("nearrr2.near", 0, nearrr);
    overlay_of("kel2.near", 1, DexKind::Kelytra);
    records(|r| {
        let pc = r.pc.as_mut().unwrap();
        for (id, kind) in [(NEARRR, nearrr), (KELYTRA, DexKind::Kelytra)] {
            let mut s = VenueSpec::default_for(kind, None);
            s.relayer = false;
            pc.atoms.push((ItemKey::new(S_VENUES, 0, id), Val::Venue(Some(Box::new(s)))));
        }
    });
    restrict(1, VF_ENABLED);
    cb(PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec()), 10 * NEAR, T0 + 4);
    deliver(&mut c, &mn, &vn);
    let (m, v) = scheduled();
    assert_eq!(v["token"], format!("tok.{NEARRR}"));
    cb(ok_str(0), 10 * NEAR, T0 + 5);
    deliver(&mut c, &m, &as_160(&v));
    assert!(sent(NEARRR, Some("buy")) && !sent("nearrr2.near", None));
    cb(ok_str(NEAR / 10), 10 * NEAR, T0 + 6);
    deliver(&mut c, &mk, &vk);
    assert!(sent(KELYTRA, Some("swap_curve")) && !sent("kel2.near", None));
}

// ======================= f16: a sync, a disable or a restriction between every receipt pair =======================

/// One route shape: its account and dispatch (the first callback), the scripted results of its
/// callbacks, and each venue its send steps use: (table index, id, the steps that send into it).
struct Shape {
    name: &'static str,
    setup: fn() -> (TradingAccount, (String, Value)),
    script: Vec<R>,
    venues: Vec<(usize, &'static str, &'static [&'static str])>,
    overlay: bool,
    /// v1.7 (WP3): starts on the lean Chain's `on_chain_measured` (no 1.6.0 receipt is that)
    lean: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Perturb {
    /// a platform restriction switches the venue off (RI2, R15)
    Restrict,
    /// the device's DisableVenue (RI3, V5)
    Device,
    /// the publication drops the (overlay) entry
    Delist,
    /// an unrelated sync: the fee, another overlay entry, a lower gas cap on the venue (U10)
    Sync,
}

/// What a run did, step by step: the calls each step made (receiver, method, the receiver_id it
/// names), then every settle (used, fee), route end and refusal.
#[derive(Debug, Default, PartialEq)]
struct Run {
    steps: Vec<Vec<(String, String, String)>>,
    settled: Vec<(String, String)>,
    routes: Vec<String>,
    refused: Vec<String>,
}

fn perturb(c: &mut TradingAccount, p: Perturb, index: usize, id: &str) {
    match p {
        Perturb::Restrict => restrict(index, VF_ENABLED),
        Perturb::Device => {
            ctx(me().as_str(), 0, 10 * NEAR, T0 + 50);
            c.execute(
                crate::tests::out_regs(c, None, vec![Op::DisableVenue { id: a(id), off: true }]),
                "dv".into(),
                U64(T0 + DAY),
                U128(0),
            );
        }
        Perturb::Delist => delist(id),
        Perturb::Sync => {
            set_fee(37);
            overlay_of("other.near", 30, DexKind::RheaClassic);
            records(|r| {
                r.px.as_mut().unwrap().patch(index as u16, VP_MAX_GAS, 20);
            });
        }
    }
}

fn run_shape(s: &Shape, at: Option<(usize, Perturb, usize, &str)>, v160: bool) -> Run {
    let (mut c, first) = (s.setup)();
    let mut cur = Some(first);
    let mut run = Run::default();
    for (i, r) in s.script.iter().enumerate() {
        let Some((m, v)) = cur.take() else { break };
        if let Some((k, p, index, id)) = at {
            if k == i {
                perturb(&mut c, p, index, id);
            }
        }
        step_ctx(&m, r, T0 + 100 + i as u64);
        let v = shape(v, v160);
        assert_eq!(
            outcome(|| deliver(&mut c, &m, &v)),
            "ok",
            "{} step {i} ({m}) {at:?} 1.6.0 {v160}",
            s.name
        );
        run.steps.push(
            calls()
                .into_iter()
                // WP6 (U1): a refused or refunded buy's unwrap of its own wrapped NEAR sends nothing into a venue
                .filter(|x| x.0 != me() && x.1 != "near_withdraw")
                .map(|(rcv, m, v, ..)| {
                    (rcv.to_string(), m, v["receiver_id"].as_str().unwrap_or("").to_string())
                })
                .collect(),
        );
        run.settled.extend(events("settled").iter().map(|d| (d["used"].to_string(), d["fee"].to_string())));
        for e in ["route_held", "route_done", "route_refunded"] {
            run.routes.extend(events(e).iter().map(|d| format!("{e}:{}", d["reason"])));
        }
        run.refused.extend(send_refused().iter().map(|d| format!("{}@{}", d["venue"], d["step"])));
        // WP6 (U1): the unwrap's report ends no shape's chain
        cur = self_calls().into_iter().rfind(|(m, _)| m != "on_refund_unwrapped");
    }
    assert!(c.get_q_lock(a(Q)).is_none(), "{}: Q left locked {at:?}", s.name);
    run
}

fn shapes() -> Vec<Shape> {
    const CHAIN: &[&str] = &["on_chain_start", "on_chain_mid"];
    const START: &[&str] = &["on_chain_start"];
    vec![
        Shape {
            name: "chain buy",
            setup: || {
                let mut c = account_with(&[]);
                let v = dispatch_chain_buy(&mut c, chain_buy(RHEA, DCL), "r1");
                (c, ("on_chain_start".into(), v))
            },
            script: vec![s_(7), s_(NEAR), s_(112), s_(105)],
            venues: vec![(0, RHEA, START), (1, DCL, CHAIN)],
            overlay: false,
            lean: false,
        },
        Shape {
            name: "chain buy, leg 2 on an overlay entry",
            setup: || {
                let mut c = account_with(&[]);
                overlay_of("dcl2.near", 1, DexKind::RheaDcl);
                let v = dispatch_chain_buy(&mut c, chain_buy(RHEA, "dcl2.near"), "r1");
                (c, ("on_chain_start".into(), v))
            },
            script: vec![s_(7), s_(NEAR), s_(112), s_(105)],
            venues: vec![(33, "dcl2.near", CHAIN)],
            overlay: true,
            lean: false,
        },
        // v1.7 (WP3): the lean Chain: leg 1 leaves with the execute (nothing can switch its venue off in
        // between), leg 2 from `on_chain_measured`
        Shape {
            name: "lean chain buy",
            setup: || {
                let mut c = account_with(&[]);
                let v = dispatch_chain_buy(&mut c, chain_buy(RHEA, DCL), "r1");
                (c, ("on_chain_measured".into(), v))
            },
            script: vec![s_(NEAR), s_(105)],
            venues: vec![(0, RHEA, &[]), (1, DCL, &["on_chain_measured"])],
            overlay: false,
            lean: true,
        },
        Shape {
            name: "lean chain buy, leg 2 on an overlay entry",
            setup: || {
                let mut c = account_with(&[]);
                overlay_of("dcl2.near", 1, DexKind::RheaDcl);
                let v = dispatch_chain_buy(&mut c, chain_buy(RHEA, "dcl2.near"), "r1");
                (c, ("on_chain_measured".into(), v))
            },
            script: vec![s_(NEAR), s_(105)],
            venues: vec![(33, "dcl2.near", &["on_chain_measured"])],
            overlay: true,
            lean: true,
        },
        Shape {
            name: "gated chain fire",
            setup: || (account_with(&[]), ("on_tax_gate_chain".into(), gate_chain_args())),
            script: vec![None, s_(NEAR), s_(105)],
            venues: vec![
                (0, RHEA, &["on_tax_gate_chain"]),
                (1, DCL, &["on_tax_gate_chain", "on_chain_measured"]),
            ],
            overlay: false,
            lean: false,
        },
        Shape {
            name: "nearrr buy",
            setup: || {
                let mut c =
                    account_with(&[(NEARRR, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr))]);
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "n1", 2 * NEAR);
                let f = scheduled();
                (c, f)
            },
            script: vec![raw(br#"{"mode":"Standard","buy_tax_bps":0}"#), s_(0), s_(5_000)],
            venues: vec![(3, NEARRR, &["on_nearrr_before"])],
            overlay: false,
            lean: false,
        },
        Shape {
            name: "overlay nearrr buy",
            setup: || {
                let mut c = account_with(&[]);
                overlay_of(NEARRR, 2, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr));
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "n1", 2 * NEAR);
                let f = scheduled();
                (c, f)
            },
            script: vec![raw(br#"{"mode":"Standard","buy_tax_bps":0}"#), s_(0), s_(5_000)],
            venues: vec![(34, NEARRR, &["on_nearrr_before"])],
            overlay: true,
            lean: false,
        },
        Shape {
            name: "kelytra first buy",
            setup: || {
                let mut c = account_with(&[(KELYTRA, DexKind::Kelytra)]);
                // a setup buy's run, 280 TGas, is past 300 - GAS_OVERHEAD 28 (W24): the clients attach above 300
                ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, crate::tests::MOCK_PREPAID_TGAS);
                let mut t = curve(KELYTRA, Some("0"), NEAR / 10, 1_000, crate::venues::kelytra::SETUP_GAS);
                t.setup = true;
                exec(&mut c, vec![Op::CurveBuy(t)], "k1", 2 * NEAR);
                let f = scheduled();
                (c, f)
            },
            script: vec![raw(b""), s_(NEAR / 10), kelytra_swap_out(), raw(b"true")],
            venues: vec![(3, KELYTRA, &["on_kelytra_registered"])],
            overlay: false,
            lean: false,
        },
        Shape {
            name: "overlay kelytra first buy",
            setup: || {
                let mut c = account_with(&[]);
                overlay_of(KELYTRA, 5, DexKind::Kelytra);
                // a setup buy's run, 280 TGas, is past 300 - GAS_OVERHEAD 28 (W24): the clients attach above 300
                ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, crate::tests::MOCK_PREPAID_TGAS);
                let mut t = curve(KELYTRA, Some("0"), NEAR / 10, 1_000, crate::venues::kelytra::SETUP_GAS);
                t.setup = true;
                exec(&mut c, vec![Op::CurveBuy(t)], "k1", 2 * NEAR);
                let f = scheduled();
                (c, f)
            },
            script: vec![raw(b""), s_(NEAR / 10), kelytra_swap_out(), raw(b"true")],
            venues: vec![(37, KELYTRA, &["on_kelytra_registered"])],
            overlay: true,
            lean: false,
        },
        Shape {
            name: "gated relayer buy",
            setup: || {
                let mut c = account_with(&[]);
                let id = taxed_buy_order(&mut c);
                ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 2);
                c.execute_order(
                    U64(id),
                    crate::tests::out_regs(&c, Some(id), taxed_buy_ops()),
                    None,
                    crate::tests::rev(U64(id)),
                );
                let (mut m, mut v) = scheduled();
                if m == "on_dcl_storage_checked" {
                    cb(PromiseResult::Successful(br#"{"total":"1"}"#.to_vec()), 10 * NEAR, T0 + 2);
                    deliver(&mut c, &m, &v);
                    (m, v) = scheduled();
                }
                (c, (m, v))
            },
            script: vec![None, s_(NEAR / 10)],
            venues: vec![(1, DCL, &["on_tax_gate"])],
            overlay: false,
            lean: false,
        },
        Shape {
            name: "continuation pull and swap",
            setup: || {
                let mut c = account_with(&[]);
                let cid = funded_buy_route("cb1");
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let swap = Op::FtTransferCall {
                    token: a(Q),
                    receiver_id: a(DCL),
                    amount: U128(1_000),
                    msg: dcl_msg(&format!("{Q}|{OUT}|2000"), OUT, 50),
                    gas: U64(80 * TGAS),
                };
                let pull =
                    Op::IntentsPull(crate::chain::exec::IntentsPull { token: a(Q), amount: U128(1_000) });
                c.execute_order(
                    U64(cid),
                    crate::tests::out_regs(&c, Some(cid), vec![pull, swap]),
                    None,
                    crate::tests::rev(U64(cid)),
                );
                let f = scheduled();
                (c, f)
            },
            script: vec![s_(1_000), s_(1_000)],
            venues: vec![(1, DCL, &["on_cont_pulled"])],
            overlay: false,
            lean: false,
        },
        Shape {
            name: "continuation pull and swap on an overlay entry",
            setup: || {
                let mut c = account_with(&[]);
                overlay_of("dcl2.near", 1, DexKind::RheaDcl);
                let cid = funded_buy_route_on("cb1", &["dcl2.near"]);
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                c.execute_order(
                    U64(cid),
                    crate::tests::out_regs(&c, Some(cid), pull_swap("dcl2.near")),
                    None,
                    crate::tests::rev(U64(cid)),
                );
                let f = scheduled();
                (c, f)
            },
            script: vec![s_(1_000), s_(1_000)],
            venues: vec![(33, "dcl2.near", &["on_cont_pulled"])],
            overlay: true,
            lean: false,
        },
        Shape {
            name: "shards sell",
            setup: || {
                let mut c = account_with(&[(SHARDS_F, DexKind::ShardsToken)]);
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(&mut c, vec![shards_sell_op(SHARDS_T, 10u128.pow(24), NEAR)], "s1", 2 * NEAR);
                let f = scheduled();
                (c, f)
            },
            script: vec![s_(3 * NEAR), raw(b"")],
            venues: vec![(3, SHARDS_F, &[])],
            overlay: false,
            lean: false,
        },
        Shape {
            name: "measured curve sell",
            setup: || {
                let mut c = account_with(&[(NIRA, DexKind::FactoryCurve(crate::venues::FactoryPad::Nira))]);
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(&mut c, vec![Op::CurveSell(curve(NIRA, Some("abc"), 1_000, NEAR, 100))], "c1", 2 * NEAR);
                let f = scheduled();
                (c, f)
            },
            script: vec![raw(b"")],
            venues: vec![(3, NIRA, &[])],
            overlay: false,
            lean: false,
        },
    ]
}

/// f16, V4/V5, RI2/RI3, R15, U10 (plan §3.3-§3.4): for every route shape, before every receipt, a
/// platform restriction, the device's DisableVenue, a de-listing (overlay entries) or an unrelated
/// sync (the fee, another entry, a lower gas cap). Never a panic, never a lock left. A switch-off
/// changes the run only at the first later step that sends new funds into that venue: up to it the
/// run is the unperturbed one, there it refuses cleanly (a failed swap or Q held, `send_refused`)
/// and nothing runs after. Anything else (an unrelated sync, a step that brings funds back) leaves
/// the run exactly as without it: the same calls, settle modes and fees (the frozen fee). The same
/// for 1.6.0 receipts on base venues (V7).
#[test]
fn f16_sync_disable_or_restriction_between_every_receipt_pair() {
    let mut cases = 0;
    for s in shapes() {
        for v160 in [false, true] {
            if v160 && (s.overlay || s.lean) {
                continue; // a 1.6.0 dispatch never resolved an overlay entry, nor scheduled the lean Chain
            }
            let base = run_shape(&s, None, v160);
            assert!(base.refused.is_empty(), "{}", s.name);
            for k in 0..s.script.len() {
                for &(index, id, sends) in s.venues.iter() {
                    let ps: &[Perturb] = if s.overlay {
                        &[Perturb::Restrict, Perturb::Device, Perturb::Delist, Perturb::Sync]
                    } else {
                        &[Perturb::Restrict, Perturb::Device, Perturb::Sync]
                    };
                    for &p in ps {
                        let got = run_shape(&s, Some((k, p, index, id)), v160);
                        cases += 1;
                        let what = format!("{} before step {k}, {p:?} {id}, 1.6.0 {v160}", s.name);
                        let refusing = (k..s.script.len())
                            .find(|j| base.steps.len() > *j && is_step(&s, *j, sends, v160))
                            .filter(|_| p != Perturb::Sync);
                        match refusing {
                            None => assert_eq!(got, base, "{what}"),
                            Some(j) => {
                                assert_eq!(got.steps.len(), j + 1, "{what}: nothing after the refusal");
                                assert_eq!(got.steps[..j], base.steps[..j], "{what}: the run up to it");
                                assert!(got.steps[j].is_empty(), "{what}: nothing sent at the refusal");
                                assert_eq!(got.refused.len(), 1, "{what}");
                                assert!(got.refused[0].contains(id), "{what}: {:?}", got.refused);
                                assert!(got.settled.len() <= 1, "{what}: one settle at most");
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(cases, 240, "every shape x step x venue x perturbation");
}

/// Step `j` of shape `s` is one of `sends` (the step names of an unperturbed run).
fn is_step(s: &Shape, j: usize, sends: &[&str], v160: bool) -> bool {
    let (mut c, first) = (s.setup)();
    let mut cur = Some(first);
    for (i, r) in s.script.iter().enumerate() {
        let Some((m, v)) = cur.take() else { return false };
        if i == j {
            return sends.contains(&m.as_str());
        }
        step_ctx(&m, r, T0 + 100 + i as u64);
        deliver(&mut c, &m, &shape(v, v160));
        cur = self_calls().pop();
    }
    false
}
