//! C70-41 unit tests (docs/money-flows/intents-convert.md): C-1 rows 1-40 and C-2 rows C2-1..C2-10.
use super::intents::{device_ctx, fmt_iso, intents_account, obj, owner_ctx, pk_str, sign, stable, test_sk};
use super::*;
use crate::chain::exec::IntentsPull;
use crate::chain::store::{new_cont, save_route, Route, RouteKind, RouteState};
use crate::intents::{
    self as ix, MAX_QUOTE_AGE_NS, MAX_SIGNED_QUOTE_LEN, MAX_USED_QUOTES, MIN_DEADLINE_LEAD_NS,
    QUOTE_FUTURE_SKEW_NS,
};
use ed25519_dalek::SigningKey;
use near_sdk::mock::MockAction;
use near_sdk::serde_json::{self, json, Map, Value};
use near_sdk::test_utils::{get_created_receipts, get_logs, VMContextBuilder};
use near_sdk::testing_env;

const OMFT: &str = "base-0x8335.omft.near";
const NEP141_OMFT: &str = "nep141:base-0x8335.omft.near";
const NEP245_TON: &str = "nep245:v2_1.omni.hot.tg:1117_3tsdf";
const ACTIVE: u64 = T0 + 3_600 * NS_PER_SEC;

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

fn floor_tgas() -> u64 {
    GAS_OVERHEAD / TGAS + GAS_PER_ACTION + GAS_MT_TRANSFER
}

fn device_ctx_at(now: u64, want_liquid: u128, tgas: u64) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .attached_deposit(NearToken::from_yoctonear(0))
        .storage_usage(STORAGE_BYTES)
        .account_balance(NearToken::from_yoctonear(LOCKED + want_liquid))
        .block_timestamp(now)
        .prepaid_gas(Gas::from_tgas(tgas));
    testing_env!(b.build());
}

fn owner_ctx_at(now: u64, want_liquid: u128) {
    // MockedBlockchain adds the 1-yocto attached deposit to env::account_balance().
    ctx("owner.near", 1, LOCKED + want_liquid.saturating_sub(1), now);
}

fn base_convert_quote(origin: &str, amount: u128, addr: &str, now: u64) -> Map<String, Value> {
    let mut m = obj(&super::intents::vectors()
        .into_iter()
        .find(|v| v.name == "convert-live-base-usdc")
        .unwrap()
        .signed_quote);
    m["originAsset"] = json!(origin);
    m["destinationAsset"] = json!("nep141:wrap.near");
    m["recipient"] = json!(me().to_string());
    m["recipientType"] = json!("DESTINATION_CHAIN");
    m["refundTo"] = json!(me().to_string());
    m["refundType"] = json!("INTENTS");
    m["amount"] = json!(amount.to_string());
    m["amountIn"] = json!(amount.to_string());
    m["depositAddress"] = json!(addr);
    m["timestamp"] = json!(fmt_iso(now));
    m["deadline"] = json!(fmt_iso(now + 72 * 3_600 * NS_PER_SEC));
    m
}

fn sign_convert(
    sk: &SigningKey,
    origin: &str,
    amount: u128,
    addr: &str,
    now: u64,
    mut edit: impl FnMut(&mut Map<String, Value>),
) -> (String, String) {
    let mut m = base_convert_quote(origin, amount, addr, now);
    edit(&mut m);
    let s = stable(&Value::Object(m));
    let sig = sign(sk, &s);
    (s, sig)
}

fn convert_op(token_id: &str, amount: u128, q: (String, String)) -> Op {
    Op::IntentsConvert { token_id: token_id.into(), amount: U128(amount), signed_quote: q.0, signature: q.1 }
}

fn exec_one(c: &mut TradingAccount, op: Op, id: &str, now: u64) {
    c.execute(vec![op], id.into(), U64(now + 60 * NS_PER_SEC), U128(0));
}

fn hex_addr(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

fn funded_route(rid: &str, kind: RouteKind, q: &str, deadline_ns: u64) -> Route {
    let r = Route {
        kind,
        q: a(q),
        origin: if kind == RouteKind::IntentsBuy { a("wrap.near") } else { a(q) },
        deposit_address: hex_addr(99),
        funded: U128(NEAR),
        quote_amount: U128(NEAR),
        q_min: U128(990),
        q_quoted: U128(1_000),
        slippage_bps: 100,
        fee_escrow: U128(if kind == RouteKind::IntentsBuy { NEAR / 100 } else { 0 }),
        cont: (kind == RouteKind::IntentsBuy).then(|| crate::chain::ContTerms {
            token_out: a("fees.near"),
            dexes: vec![a("v2.ref-finance.near")],
            min_final: U128(1),
        }),
        cont_deadline_ns: U64(deadline_ns),
        quote_deadline_ns: U64(deadline_ns),
        credited: U128(0),
        spent: U128(0),
        state: RouteState::Funded,
        cont_id: U64(new_cont(rid)),
        pending: false,
        pending_height: U64(0),
    };
    save_route(rid, &r).unwrap();
    if r.fee_escrow.0 > 0 {
        crate::chain::store::escrow_add(r.fee_escrow.0);
    }
    r
}

#[test]
fn c1_row1_2_6_7_8_happy_paths_and_events() {
    let mut c = intents_account();
    let fl = floor_tgas();
    assert!(fl <= 45, "Rule 8 floor {fl} > 45 TGas");

    // Row 1: nep141 omft at exact floor
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q = sign_convert(&test_sk(), NEP141_OMFT, 1_000_000, &hex_addr(1), ACTIVE, |_| {});
    exec_one(&mut c, convert_op(NEP141_OMFT, 1_000_000, q), "cv-1", ACTIVE);
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 1, "detached mt_transfer only");
    assert_eq!(rs[0].receiver_id, a("intents.near"));
    match &rs[0].actions[0] {
        MockAction::FunctionCallWeight { method_name, args, attached_deposit, prepaid_gas, .. } => {
            assert_eq!(method_name, b"mt_transfer");
            assert_eq!(attached_deposit.as_yoctonear(), 1);
            assert_eq!(prepaid_gas.as_gas(), GAS_MT_TRANSFER * TGAS);
            let v: Value = serde_json::from_slice(args).unwrap();
            assert_eq!(
                v,
                json!({
                    "receiver_id": hex_addr(1),
                    "token_id": NEP141_OMFT,
                    "amount": "1000000"
                })
            );
        }
        x => panic!("{x:?}"),
    }
    assert!(ix::is_quote_used(&hex_addr(1), ACTIVE));
    let expected_min_out: u128 = base_convert_quote(NEP141_OMFT, 1_000_000, &hex_addr(1), ACTIVE)["minAmountOut"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        c.get_withdraw_day().spent_yocto.0,
        expected_min_out + u128::from(fl * TGAS) * GAS_PRICE_BOUND
    );
    assert_eq!(c.get_day().spent_yocto.0, 0, "trading daily window unchanged");
    let logs = get_logs();
    let ev: Value = logs
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|s| serde_json::from_str::<Value>(s).ok())
        .find(|v| v["event"] == "intents_convert")
        .expect("intents_convert event");
    assert_eq!(
        ev["data"],
        json!({
            "client_order_id": "cv-1",
            "token_id": NEP141_OMFT,
            "amount": "1000000",
            "deposit_address": hex_addr(1),
        })
    );

    // Row 2: nep245 token passes even while a live route reserves OMFT
    funded_route("r-omft", RouteKind::IntentsBuy, OMFT, ACTIVE + 600 * NS_PER_SEC);
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q2 = sign_convert(&test_sk(), NEP245_TON, 500_000, &hex_addr(2), ACTIVE, |_| {});
    exec_one(&mut c, convert_op(NEP245_TON, 500_000, q2), "cv-2", ACTIVE);
    let rs2 = get_created_receipts();
    match &rs2[0].actions[0] {
        MockAction::FunctionCallWeight { method_name, args, .. } => {
            assert_eq!(method_name, b"mt_transfer");
            let v: Value = serde_json::from_slice(args).unwrap();
            assert_eq!(v["token_id"], json!(NEP245_TON));
        }
        x => panic!("{x:?}"),
    }

    // Row 6: BTC alias (caller passes nep141:btc.omft.near, quote has 1cs_v1:btc:native:coin -> mt_transfer uses caller id!)
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q6 = sign_convert(&test_sk(), "1cs_v1:btc:native:coin", 2_000, &hex_addr(6), ACTIVE, |_| {});
    exec_one(&mut c, convert_op("nep141:btc.omft.near", 2_000, q6), "cv-6", ACTIVE);
    match &get_created_receipts()[0].actions[0] {
        MockAction::FunctionCallWeight { args, .. } => {
            let v: Value = serde_json::from_slice(args).unwrap();
            assert_eq!(v["token_id"], json!("nep141:btc.omft.near"));
        }
        x => panic!("{x:?}"),
    }

    // Row 8: amount = 1 dust passes with valid USD values, and fails E_QUOTE_LOSS when amountInUsd == "0"
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q8 = sign_convert(&test_sk(), NEP245_TON, 1, &hex_addr(8), ACTIVE, |_| {});
    exec_one(&mut c, convert_op(NEP245_TON, 1, q8), "cv-8", ACTIVE);
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q8_zero = sign_convert(&test_sk(), NEP245_TON, 1, &hex_addr(9), ACTIVE, |m| {
        m["amountInUsd"] = json!("0");
        m["amountOutUsd"] = json!("0");
    });
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP245_TON, 1, q8_zero), "cv-8z", ACTIVE)),
        "E_QUOTE_LOSS"
    );
}

#[test]
fn c1_row3_4_5_7_11_token_and_amount_validation() {
    let mut c = intents_account();
    let fl = floor_tgas();
    let over_256 = format!("nep245:{}", "a".repeat(250)); // 7 + 250 = 257 B
    let bad_ids = vec![
        "".to_string(),
        OMFT.to_string(),
        "btc".to_string(),
        "nep999:foo.near".to_string(),
        "nep171:nft.near".to_string(),
        "nep141".to_string(),
        "nep245".to_string(),
        "nep141:".to_string(),
        "nep245:".to_string(),
        over_256,
        "nep141:NOT_VALID".to_string(),
        "nep141:a..b.near".to_string(),
        "nep141:a.near:sub".to_string(),
        "nep245:bad\"quote".to_string(),
        "nep245:bad\\slash".to_string(),
        "nep245:bad\nnewline".to_string(),
        "nep245:bad\rreturn".to_string(),
        "nep245:bad\0nul".to_string(),
        "nep245:bad\x7fdel".to_string(),
        "nep245:has space".to_string(),
        // Row 4 & 5: self and wrap.near
        format!("nep141:{}", me()),
        "nep141:wrap.near".to_string(),
        // Row 11: JSON injection attempt
        "nep245:x\",\"receiver_id\":\"evil.near".to_string(),
    ];
    for (i, bad) in bad_ids.iter().enumerate() {
        device_ctx_at(ACTIVE, 10 * NEAR, fl);
        let q = sign_convert(&test_sk(), NEP245_TON, 1_000, &hex_addr((i + 1) as u8), ACTIVE, |_| {});
        assert_eq!(
            outcome(|| exec_one(&mut c, convert_op(bad, 1_000, q), &format!("b-{i}"), ACTIVE)),
            "E_BAD_OP",
            "expected E_BAD_OP for {bad:?}"
        );
    }

    // Exact 256-byte nep245 id is accepted by shape check (proceeds to check_quote -> matches)
    let exact_256 = format!("nep245:{}", "a".repeat(249));
    assert_eq!(exact_256.len(), 256);
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q256 = sign_convert(&test_sk(), &exact_256, 1_000, &hex_addr(40), ACTIVE, |_| {});
    exec_one(&mut c, convert_op(&exact_256, 1_000, q256), "ok-256", ACTIVE);

    // Row 7: amount 0 -> E_BAD_OP
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q0 = sign_convert(&test_sk(), NEP141_OMFT, 0, &hex_addr(41), ACTIVE, |_| {});
    assert_eq!(outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 0, q0), "amt0", ACTIVE)), "E_BAD_OP");
}

#[test]
fn c1_row10_12_to_21_quote_checks() {
    let mut c = intents_account();
    let fl = floor_tgas();
    let mut seq = 0u32;
    let mut run = |tid: &str, amount: u128, q: (String, String)| -> String {
        seq += 1;
        device_ctx_at(ACTIVE, 10 * NEAR, fl);
        outcome(|| exec_one(&mut c, convert_op(tid, amount, q), &format!("q-{seq}"), ACTIVE))
    };

    // Row 10: amount mismatch
    let q = sign_convert(&test_sk(), NEP141_OMFT, 1_000_000, &hex_addr(1), ACTIVE, |_| {});
    assert_eq!(run(NEP141_OMFT, 1_000_001, q), "E_QUOTE_MISMATCH");
    let q = sign_convert(&test_sk(), NEP141_OMFT, 1_000_000, &hex_addr(2), ACTIVE, |m| {
        m["amountIn"] = json!("999999");
    });
    assert_eq!(run(NEP141_OMFT, 1_000_000, q), "E_QUOTE_MISMATCH");

    // Row 12: freshness (MAX_QUOTE_AGE_NS past, QUOTE_FUTURE_SKEW_NS future; fmt_iso is ms resolution)
    let q_old = sign_convert(
        &test_sk(),
        NEP141_OMFT,
        1_000,
        &hex_addr(3),
        ACTIVE - MAX_QUOTE_AGE_NS - 1_000_000,
        |_| {},
    );
    assert_eq!(run(NEP141_OMFT, 1_000, q_old), "E_QUOTE_DEADLINE");
    let q_ok_age =
        sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(4), ACTIVE - MAX_QUOTE_AGE_NS, |_| {});
    assert_eq!(run(NEP141_OMFT, 1_000, q_ok_age), "ok");
    let q_fut = sign_convert(
        &test_sk(),
        NEP141_OMFT,
        1_000,
        &hex_addr(5),
        ACTIVE + QUOTE_FUTURE_SKEW_NS + 1_000_000,
        |_| {},
    );
    assert_eq!(run(NEP141_OMFT, 1_000, q_fut), "E_QUOTE_DEADLINE");

    // Row 13: deadline <= now + 60s
    let q_exp = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(6), ACTIVE, |m| {
        m["deadline"] = json!(fmt_iso(ACTIVE + MIN_DEADLINE_LEAD_NS));
    });
    assert_eq!(run(NEP141_OMFT, 1_000, q_exp), "E_QUOTE_EXPIRED");

    // Row 14: dry, swapType, depositType
    for edit in [
        Box::new(|m: &mut Map<String, Value>| {
            m["dry"] = json!(true);
        }) as Box<dyn FnMut(&mut Map<String, Value>)>,
        Box::new(|m| {
            m["swapType"] = json!("EXACT_OUTPUT");
        }),
        Box::new(|m| {
            m["depositType"] = json!("ORIGIN_CHAIN");
        }),
    ] {
        let q = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(7), ACTIVE, edit);
        assert_eq!(run(NEP141_OMFT, 1_000, q), "E_QUOTE_MISMATCH");
    }

    // Row 15: recipient & recipientType
    for edit in [
        Box::new(|m: &mut Map<String, Value>| {
            m["recipient"] = json!("other.near");
        }) as Box<dyn FnMut(&mut Map<String, Value>)>,
        Box::new(|m| {
            m["recipientType"] = json!("INTENTS");
        }),
    ] {
        let q = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(8), ACTIVE, edit);
        assert_eq!(run(NEP141_OMFT, 1_000, q), "E_QUOTE_MISMATCH");
    }

    // Row 16: refundTo & refundType
    for edit in [
        Box::new(|m: &mut Map<String, Value>| {
            m["refundTo"] = json!("other.near");
        }) as Box<dyn FnMut(&mut Map<String, Value>)>,
        Box::new(|m| {
            m["refundType"] = json!("ORIGIN_CHAIN");
        }),
    ] {
        let q = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(9), ACTIVE, edit);
        assert_eq!(run(NEP141_OMFT, 1_000, q), "E_QUOTE_MISMATCH");
    }

    // Row 17: origin != token_id, destination != nep141:wrap.near
    for edit in [
        Box::new(|m: &mut Map<String, Value>| {
            m["originAsset"] = json!("nep141:other.omft.near");
        }) as Box<dyn FnMut(&mut Map<String, Value>)>,
        Box::new(|m| {
            m["destinationAsset"] = json!("nep141:usdc.near");
        }),
    ] {
        let q = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(10), ACTIVE, edit);
        assert_eq!(run(NEP141_OMFT, 1_000, q), "E_QUOTE_MISMATCH");
    }

    // Row 18: customRecipientMsg, depositMemo, unknown field, nested object
    for edit in [
        Box::new(|m: &mut Map<String, Value>| {
            m.insert("customRecipientMsg".into(), json!("hi"));
        }) as Box<dyn FnMut(&mut Map<String, Value>)>,
        Box::new(|m| {
            m.insert("depositMemo".into(), json!("memo"));
        }),
        Box::new(|m| {
            m.insert("virtualChain".into(), json!("foo"));
        }),
        Box::new(|m| {
            m.insert("extra".into(), json!({"nested": 1}));
        }),
    ] {
        let q = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(11), ACTIVE, edit);
        assert_eq!(run(NEP141_OMFT, 1_000, q), "E_QUOTE_MISMATCH");
    }

    // Row 19: slippage over max_slippage_bps (300 in intents_account), minAmountOut 0
    let q_slip = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(12), ACTIVE, |m| {
        m["slippageTolerance"] = json!(301);
    });
    assert_eq!(run(NEP141_OMFT, 1_000, q_slip), "E_QUOTE_MISMATCH");
    let q_min0 = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(13), ACTIVE, |m| {
        m["minAmountOut"] = json!("0");
    });
    assert_eq!(run(NEP141_OMFT, 1_000, q_min0), "E_QUOTE_MISMATCH");

    // Row 20: loss > max_loss_bps (100 in intents_account), missing USD field
    let q_loss = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(14), ACTIVE, |m| {
        m["amountInUsd"] = json!("1.00");
        m["amountOutUsd"] = json!("0.98"); // 200 bps > 100
    });
    assert_eq!(run(NEP141_OMFT, 1_000, q_loss), "E_QUOTE_LOSS");
    let q_nousd = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(15), ACTIVE, |m| {
        m.remove("amountInUsd");
    });
    assert_eq!(run(NEP141_OMFT, 1_000, q_nousd), "E_QUOTE_MISMATCH");

    // Row 21: quote > 2048 B
    let pad = "x".repeat(MAX_SIGNED_QUOTE_LEN);
    let q_big = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(16), ACTIVE, |m| {
        m.insert("referral".into(), json!(pad));
    });
    assert!(q_big.0.len() > MAX_SIGNED_QUOTE_LEN);
    assert_eq!(run(NEP141_OMFT, 1_000, q_big), "E_QUOTE_MISMATCH");
}

#[test]
fn c1_row22_to_26_signatures_replay_and_markers() {
    let mut c = intents_account();
    let fl = floor_tgas();
    let other_sk = SigningKey::from_bytes(&[99u8; 32]);

    // Row 22: wrong key, flipped byte, bad format
    let q_wrong = sign_convert(&other_sk, NEP141_OMFT, 1_000, &hex_addr(1), ACTIVE, |_| {});
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_wrong.clone()), "s1", ACTIVE)),
        "E_QUOTE_SIG"
    );
    let q_good = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(1), ACTIVE, |_| {});
    let mut bad_sig = q_good.1.clone();
    bad_sig.pop();
    bad_sig.push('A');
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    assert_eq!(
        outcome(|| exec_one(
            &mut c,
            convert_op(NEP141_OMFT, 1_000, (q_good.0.clone(), bad_sig)),
            "s2",
            ACTIVE
        )),
        "E_QUOTE_SIG"
    );
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    assert_eq!(
        outcome(|| exec_one(
            &mut c,
            convert_op(NEP141_OMFT, 1_000, (q_good.0.clone(), "bad".into())),
            "s3",
            ACTIVE
        )),
        "E_QUOTE_SIG"
    );

    // Row 23: rotated key listed -> passes
    owner_ctx(ACTIVE);
    c.owner_set_oneclick_config(vec![pk_str(&test_sk()), pk_str(&other_sk)], 300, None, None);
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_wrong), "s4", ACTIVE);

    // Row 24: empty keys (platform slot with no keys and no owner config) -> E_QUOTE_SIG
    let mut c_empty = new_account();
    env::storage_write(crate::platform::records::K_PC, &[9, 9, 9]);
    assert!(ix::effective_oneclick().keys.is_empty());
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    assert_eq!(
        outcome(|| exec_one(&mut c_empty, convert_op(NEP141_OMFT, 1_000, q_good), "nokey", ACTIVE)),
        "E_QUOTE_SIG"
    );

    // Row 25: replay same quote (already marked in qs by s4) -> E_QUOTE_REPLAY
    let mut c = intents_account();
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q_rep = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(10), ACTIVE, |_| {});
    exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_rep.clone()), "r1", ACTIVE);
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_rep), "r2", ACTIVE)),
        "E_QUOTE_REPLAY"
    );

    // Row 25 (qo): depositAddress already marked by owner path -> E_QUOTE_REPLAY
    owner_ctx(ACTIVE);
    c.owner_withdraw_via_intents(a("wrap.near"), U128(100), hex_addr(11));
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q_qo = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(11), ACTIVE, |_| {});
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_qo), "r3", ACTIVE)),
        "E_QUOTE_REPLAY"
    );

    // Row 26: 128 live device markers -> 129th E_QUOTES_FULL
    let mut c = intents_account();
    for i in 0..MAX_USED_QUOTES {
        let addr = format!("{i:064x}");
        ix::mark_quote_used(&addr, ACTIVE + 7_200 * NS_PER_SEC, ACTIVE).unwrap();
    }
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q_full = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(250), ACTIVE, |_| {});
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_full), "full", ACTIVE)),
        "E_QUOTES_FULL"
    );
}

#[test]
fn c1_row27_29_30_33_34_35_36_state_gas_and_ways_in() {
    let fl = floor_tgas();

    // Row 27: live IntentsBuy reserves OMFT -> E_Q_BUSY; unrelated nep141 passes; expired route passes without sweep
    let mut c = intents_account();
    funded_route("r1", RouteKind::IntentsBuy, OMFT, ACTIVE + 600 * NS_PER_SEC);
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(1), ACTIVE, |_| {});
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q.clone()), "b1", ACTIVE)),
        "E_Q_BUSY"
    );
    // Unrelated nep141 passes
    let other_tid = "nep141:sol.omft.near";
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q_other = sign_convert(&test_sk(), other_tid, 1_000, &hex_addr(2), ACTIVE, |_| {});
    exec_one(&mut c, convert_op(other_tid, 1_000, q_other), "b2", ACTIVE);
    // Live IntentsSell also reserves q
    funded_route("r2", RouteKind::IntentsSell, "sol.omft.near", ACTIVE + 600 * NS_PER_SEC);
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q_sell = sign_convert(&test_sk(), other_tid, 1_000, &hex_addr(3), ACTIVE, |_| {});
    assert_eq!(outcome(|| exec_one(&mut c, convert_op(other_tid, 1_000, q_sell), "b3", ACTIVE)), "E_Q_BUSY");
    // Expired route reserves nothing (no sweep needed)
    let past = ACTIVE + 600 * NS_PER_SEC + crate::chain::ROUTE_EXPIRY_GRACE_NS + 1;
    device_ctx_at(past, 10 * NEAR, fl);
    let q_exp_rt = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(4), past, |_| {});
    exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_exp_rt), "b4", past);

    // Row 29: expiry too far / in past
    let mut c = intents_account();
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q_exp = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(5), ACTIVE, |_| {});
    assert_eq!(
        outcome(|| c.execute(
            vec![convert_op(NEP141_OMFT, 1_000, q_exp.clone())],
            "e1".into(),
            U64(ACTIVE + 121 * NS_PER_SEC),
            U128(0)
        )),
        "E_EXPIRY_TOO_FAR"
    );
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    assert_eq!(
        outcome(|| c.execute(
            vec![convert_op(NEP141_OMFT, 1_000, q_exp)],
            "e2".into(),
            U64(ACTIVE - 1),
            U128(0)
        )),
        "E_EXPIRED"
    );

    // Row 30: duplicate / bad / full client_order_id
    let mut c = intents_account();
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q_dup = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(6), ACTIVE, |_| {});
    exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_dup.clone()), "dup-1", ACTIVE);
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_dup.clone()), "dup-1", ACTIVE)),
        "E_DUPLICATE"
    );
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_dup.clone()), "", ACTIVE)),
        "E_BAD_ORDER_ID"
    );
    for i in 1..MAX_SEEN_ORDERS {
        c.seen_orders.0.push((format!("fill-{i}"), ACTIVE + 60 * NS_PER_SEC));
    }
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_dup), "full-id", ACTIVE)),
        "E_ORDERS_FULL"
    );

    // Row 33: RESERVE-only account passes (no check_reserve!)
    let mut c = intents_account();
    device_ctx_at(ACTIVE, RESERVE, fl);
    let q_res = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(7), ACTIVE, |_| {});
    exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_res), "res-only", ACTIVE);

    // Row 34: floor - 1 TGas -> E_GAS BEFORE any write (seen_orders, withdraw_day, used_quotes all empty)
    let mut c = intents_account();
    device_ctx_at(ACTIVE, 10 * NEAR, fl - 1);
    let q_gas = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(8), ACTIVE, |_| {});
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_gas.clone()), "low-gas", ACTIVE)),
        "E_GAS"
    );
    assert!(c.seen_orders.0.is_empty(), "seen_orders untouched on E_GAS");
    assert_eq!(c.get_withdraw_day().spent_yocto.0, 0, "withdraw_day untouched on E_GAS");
    assert!(!ix::is_quote_used(&hex_addr(8), ACTIVE), "used_quotes untouched on E_GAS");
    // Now lands at floor with same client_order_id and quote
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_gas), "low-gas", ACTIVE);

    // Row 35: owner-set withdraw cap + shared withdraw window accounting (UNR-E-14: includes min_amount_out)
    let mut c = intents_account();
    let cap_min_out: u128 = base_convert_quote(NEP141_OMFT, 1_000, &hex_addr(9), ACTIVE)["minAmountOut"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let one_cost = cap_min_out + u128::from(fl * TGAS) * GAS_PRICE_BOUND;
    owner_ctx(ACTIVE);
    c.owner_set_withdraw_cap(Some(U128(one_cost + 300 * TGAS as u128 * GAS_PRICE_BOUND)), None);
    // First call via withdraw_from_intents eats 300 TGas worth of withdraw window
    ctx(me().as_str(), 0, 10 * NEAR, ACTIVE);
    c.withdraw_from_intents(a(OMFT), U128(100));
    // Next IntentsConvert consumes remaining exact cap -> ok
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q_cap1 = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(9), ACTIVE, |_| {});
    exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_cap1), "cap-1", ACTIVE);
    // Second IntentsConvert exceeds cap -> E_WITHDRAW_CAP
    device_ctx_at(ACTIVE, 10 * NEAR, fl);
    let q_cap2 = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(10), ACTIVE, |_| {});
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q_cap2), "cap-2", ACTIVE)),
        "E_WITHDRAW_CAP"
    );

    // Row 36: relayer key -> E_AUTOMATION_KEY; order fire -> E_ORDER_OPS; continuation -> E_ORDER_OPS; mixed ops -> E_BAD_OP
    let mut c = intents_account();
    let relayer_pk: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();
    owner_ctx(ACTIVE);
    c.owner_set_automation_key(relayer_pk.clone(), U128(NEAR), Some(false), None);
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .signer_account_pk(relayer_pk.clone())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(ACTIVE)
        .prepaid_gas(Gas::from_tgas(100));
    testing_env!(b.build());
    let q36 = sign_convert(&test_sk(), NEP141_OMFT, 1_000, &hex_addr(11), ACTIVE, |_| {});
    assert_eq!(
        outcome(|| exec_one(&mut c, convert_op(NEP141_OMFT, 1_000, q36.clone()), "rel", ACTIVE)),
        "E_AUTOMATION_KEY"
    );

    // Limit order fire -> E_ORDER_OPS
    let oid = 1u64;
    let ord = Order {
        token_in: a("wrap.near"),
        token_out: a(OMFT),
        amount_in: U128(NEAR),
        min_out: U128(1),
        trigger_meta: String::new(),
        expires_at_ns: U64(ACTIVE + 600 * NS_PER_SEC),
        dexes: vec![a("v2.ref-finance.near")],
        pending: false,
    };
    crate::save_order(oid, &ord);
    device_ctx_at(ACTIVE, 10 * NEAR, 200);
    let rev = crate::fires::revision(oid);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(oid),
            vec![convert_op(NEP141_OMFT, 1_000, q36.clone())],
            None,
            Some(U64(rev))
        )),
        "E_ORDER_OPS"
    );

    // Continuation -> E_ORDER_OPS (alone or after IntentsPull)
    let r = funded_route("r-cont", RouteKind::IntentsBuy, OMFT, ACTIVE + 600 * NS_PER_SEC);
    device_ctx_at(ACTIVE, 10 * NEAR, 200);
    assert_eq!(
        outcome(|| c.execute_order(r.cont_id, vec![convert_op(NEP141_OMFT, 1_000, q36.clone())], None, None)),
        "E_ORDER_OPS"
    );
    device_ctx_at(ACTIVE, 10 * NEAR, 200);
    assert_eq!(
        outcome(|| c.execute_order(
            r.cont_id,
            vec![
                Op::IntentsPull(IntentsPull { token: a(OMFT), amount: U128(1_000) }),
                convert_op(NEP141_OMFT, 1_000, q36.clone())
            ],
            None,
            None
        )),
        "E_ORDER_OPS"
    );

    // Mixed ops in execute -> E_BAD_OP (either position)
    device_ctx_at(ACTIVE, 10 * NEAR, 100);
    assert_eq!(
        outcome(|| c.execute(
            vec![convert_op(NEP141_OMFT, 1_000, q36.clone()), Op::NearDeposit { amount: U128(10) }],
            "mix-1".into(),
            U64(ACTIVE + 60 * NS_PER_SEC),
            U128(0)
        )),
        "E_BAD_OP"
    );
    device_ctx_at(ACTIVE, 10 * NEAR, 100);
    assert_eq!(
        outcome(|| c.execute(
            vec![Op::NearDeposit { amount: U128(10) }, convert_op(NEP141_OMFT, 1_000, q36)],
            "mix-2".into(),
            U64(ACTIVE + 60 * NS_PER_SEC),
            U128(0)
        )),
        "E_BAD_OP"
    );
}

#[test]
fn c2_pull_registers_first_unit_tests() {
    let mut c = intents_account();

    // C2-1/C2-2: owner_withdraw_from_intents (non-wNEAR) when free >= RESERVE + MAX_STORAGE_DEPOSIT
    // schedules storage_deposit{registration_only: true} BEFORE ft_withdraw.
    owner_ctx_at(ACTIVE, 10 * NEAR);
    c.owner_withdraw_from_intents(a(OMFT), U128(50_000), None);
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 2, "C-2 must schedule storage_deposit -> ft_withdraw");
    assert_eq!(rs[0].receiver_id, a(OMFT));
    match &rs[0].actions[0] {
        MockAction::FunctionCallWeight { method_name, args, attached_deposit, prepaid_gas, .. } => {
            assert_eq!(method_name, b"storage_deposit");
            assert_eq!(attached_deposit.as_yoctonear(), MAX_STORAGE_DEPOSIT);
            assert_eq!(prepaid_gas.as_gas(), GAS_FT_STORAGE * TGAS);
            let v: Value = serde_json::from_slice(args).unwrap();
            assert_eq!(v, json!({"account_id": me().to_string(), "registration_only": true}));
        }
        x => panic!("{x:?}"),
    }
    assert_eq!(rs[1].receiver_id, a("intents.near"));
    match &rs[1].actions[0] {
        MockAction::FunctionCallWeight { method_name, args, attached_deposit, prepaid_gas, .. } => {
            assert_eq!(method_name, b"ft_withdraw");
            assert_eq!(attached_deposit.as_yoctonear(), 1);
            assert_eq!(prepaid_gas.as_gas(), GAS_INTENTS_TRANSFER * TGAS);
            let v: Value = serde_json::from_slice(args).unwrap();
            assert_eq!(v, json!({"token": OMFT, "receiver_id": me().to_string(), "amount": "50000"}));
        }
        x => panic!("{x:?}"),
    }

    // C2-3: wNEAR skips registration (1 receipt only)
    owner_ctx_at(ACTIVE, 10 * NEAR);
    c.owner_withdraw_from_intents(a("wrap.near"), U128(50_000), None);
    let rs_wrap = get_created_receipts();
    assert_eq!(rs_wrap.len(), 1, "wNEAR stays pull-only");
    assert_eq!(rs_wrap[0].receiver_id, a("intents.near"));

    // C2-5 (UNR-E-26): free < RESERVE + MAX_STORAGE_DEPOSIT + 1 skips registration, pulls without refusal;
    // exact RESERVE + MAX_STORAGE_DEPOSIT + 1 DOES register (leaving full RESERVE after +1 yocto ft_withdraw).
    owner_ctx_at(ACTIVE, RESERVE + MAX_STORAGE_DEPOSIT);
    c.owner_withdraw_from_intents(a(OMFT), U128(50_000), None);
    assert_eq!(get_created_receipts().len(), 1, "at RESERVE + MAX_STORAGE_DEPOSIT (missing +1) skips register");
    owner_ctx_at(ACTIVE, RESERVE + MAX_STORAGE_DEPOSIT + 1);
    c.owner_withdraw_from_intents(a(OMFT), U128(50_000), None);
    assert_eq!(get_created_receipts().len(), 2, "at RESERVE + MAX_STORAGE_DEPOSIT + 1 registers");

    // owner_hold (e.g. route escrow) reducing free below threshold skips register cleanly
    funded_route("hold-r", RouteKind::IntentsBuy, "other.near", ACTIVE + 600 * NS_PER_SEC);
    owner_ctx_at(ACTIVE, RESERVE + MAX_STORAGE_DEPOSIT + (NEAR / 100));
    c.owner_withdraw_from_intents(a(OMFT), U128(50_000), None);
    assert_eq!(get_created_receipts().len(), 1, "escrow reduces free below threshold -> skip register");

    // Device withdraw_from_intents (non-wNEAR) is UNCHANGED (1 receipt, no registration)
    device_ctx(ACTIVE);
    c.withdraw_from_intents(a(OMFT), U128(50_000));
    let rs_dev = get_created_receipts();
    assert_eq!(rs_dev.len(), 1, "device withdraw_from_intents never registers");
    assert_eq!(rs_dev[0].receiver_id, a("intents.near"));

    // C2-8: signed OwnerOp::WithdrawFromIntents uses the same owner_intents_to_self path
    owner_ctx_at(ACTIVE, 10 * NEAR);
    c.owner_intents_to_self(a(OMFT), 25_000, false);
    assert_eq!(get_created_receipts().len(), 2);
}
