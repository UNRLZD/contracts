//! v1.6.1 (owner decision 2026-10-03): the compiled-in 1Click config used while the owner has set
//! none (was E_ONECLICK_UNSET on every account the app created), the effective-config view, and
//! R4: an unwrap-only device execute below RESERVE (docs/audit/v161-oneclick-default-delta.md).
//! Owner decision 2026-10-14: a sell's fee comes out of its proceeds (no up-front native hold;
//! the fee hop, lib.rs `finish_settle`).
use super::intents::{
    device_ctx, owner_ctx, pk_str, sign, signed, stable, synthetic, test_sk, vectors, wcc, ACTIVE, SOL,
    SOL_RCPT,
};
use super::*;
use crate::intents::{self as ix, Expect, OneClickConfig};
use near_sdk::serde_json::Value;

/// The key the signer (`apps/signer/src/intents.ts` ONECLICK_KEYS) and the engine
/// (`services/engine/src/intents/signature.ts` ONECLICK_MANAGER_KEY) pin. A change here must
/// change all three.
const APP_ONECLICK_KEY: &str = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";

/// Account with one active SOL destination (id 0) and NO 1Click config.
fn unset_account() -> TradingAccount {
    let mut c = new_account();
    owner_ctx(T0);
    c.owner_add_withdraw_destination("sol".into(), SOL.into(), SOL_RCPT.into(), "DESTINATION_CHAIN".into());
    c
}

fn live(name: &str) -> (String, String) {
    let v = vectors().into_iter().find(|v| v.name == name).unwrap();
    (v.signed_quote, v.signature)
}

#[test]
fn v161_default_is_the_apps_1click_config() {
    let d = ix::default_oneclick();
    assert_eq!(
        d,
        OneClickConfig {
            keys: vec![APP_ONECLICK_KEY.into()],
            max_slippage_bps: 100,
            intents: a("intents.near"),
            max_loss_bps: 50,
        }
    );
    assert_eq!(ix::ONECLICK_MANAGER_KEY, APP_ONECLICK_KEY);
    // the default would pass the owner setter's own validation
    assert_eq!(ix::check_config(&d), Ok(()));
}

#[test]
fn v161_unset_view_is_null_and_effective_is_the_default() {
    let c = unset_account();
    assert_eq!(c.get_oneclick_config(), None, "the stored value is still reported as is");
    let e = c.get_effective_oneclick_config();
    assert!(!e.owner_set);
    // v1.7 (Q20): the platform's compiled slot: 1.6.1's default with a 150 bps loss bound
    let mut d = ix::default_oneclick();
    d.max_loss_bps = crate::platform::model::ONECLICK_DEFAULT_LOSS_BPS;
    assert_eq!(e.config, d);
    // every recorded LIVE 1Click quote verifies against the effective (default) keys
    for v in vectors() {
        assert_eq!(ix::verify_quote_sig(&v.signed_quote, &v.signature, &e.config.keys), Ok(()), "{}", v.name);
    }
}

/// Red on 1.6.0 (E_ONECLICK_UNSET): with no owner config a real 1Click-signed quote now passes the
/// signature step (3) with the compiled-in key and reaches the quote checks (4). The recorded live
/// quote refunds to alice.near via INTENTS, so step 4 refuses it: E_QUOTE_MISMATCH proves step 3
/// passed. A quote signed by any other key is E_QUOTE_SIG; changed bytes are E_QUOTE_SIG.
#[test]
fn v161_unset_withdraw_checks_the_default_key() {
    let (lq, lsig) = live("quote-live-wd-intents");
    let run = |q: (String, String)| {
        let mut c = unset_account();
        device_ctx(ACTIVE);
        panics(move || wcc(&mut c, "w", 0, "wrap.near", NEAR, &q))
    };
    assert_eq!(run((lq.clone(), lsig.clone())), "E_QUOTE_MISMATCH");
    // the same payload signed by a non-1Click key
    assert_eq!(run((lq.clone(), sign(&test_sk(), &lq))), "E_QUOTE_SIG");
    // a valid test-key quote for this account (passes every other check under an override)
    assert_eq!(run(signed(NEAR, ACTIVE, |_| {})), "E_QUOTE_SIG");
    // the real 1Click signature over different bytes
    assert_eq!(run((lq.replace(SOL_RCPT, "Attacker"), lsig)), "E_QUOTE_SIG");
}

#[derive(near_sdk::serde::Deserialize)]
#[serde(crate = "near_sdk::serde")]
struct LiveWd {
    ta: String,
    signed_quote: String,
    signature: String,
}

/// `tests/fixtures/oneclick_live_v161.json`: a LIVE 1Click withdraw quote (dry: false, never
/// funded) recorded 2026-10-03 for the canary trading account (wNEAR -> Solana USDC).
fn live_wd() -> LiveWd {
    near_sdk::serde_json::from_str(include_str!("../../tests/fixtures/oneclick_live_v161.json")).unwrap()
}

fn at_ta(ta: &str, pred: &str, deposit: u128, now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(a(ta))
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
}

/// The whole device path with the REAL 1Click key and no owner config: a live quote, bound to this
/// account, passes every check and is funded at intents.near. Red on 1.6.0 (E_ONECLICK_UNSET).
#[test]
fn v161_unset_live_1click_quote_is_funded_with_the_default() {
    let w = live_wd();
    let ta = w.ta.as_str();
    let issued = ix::parse_iso_ns(ix::parse_quote(&w.signed_quote).unwrap().timestamp).unwrap();
    let t_dest = issued - 2 * 3_600 * NS_PER_SEC;
    at_ta(ta, "tt.near", 0, t_dest);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    at_ta(ta, "tt.near", 0, t_dest);
    let mut c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        vec![Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic }],
        a("wrap.near"),
        None,
        None,
        None,
    );
    at_ta(ta, "owner.near", 1, t_dest);
    c.owner_add_withdraw_destination("sol".into(), SOL.into(), SOL_RCPT.into(), "DESTINATION_CHAIN".into());
    assert_eq!(c.get_oneclick_config(), None);
    let now = issued + 60 * NS_PER_SEC;
    at_ta(ta, ta, 0, now);
    let (q, sig) = (w.signed_quote.clone(), w.signature.clone());
    c.withdraw_cross_chain(
        0,
        a("wrap.near"),
        U128(NEAR),
        q.clone(),
        sig.clone(),
        "live".into(),
        U64(now + 60 * NS_PER_SEC),
    );
    let rs = get_created_receipts();
    assert_eq!(rs[0].receiver_id, a("wrap.near"));
    match &rs[0].actions[0] {
        MockAction::FunctionCallWeight { method_name, args, .. } => {
            assert_eq!(method_name, b"ft_transfer_call");
            let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
            let addr = ix::parse_quote(&q).unwrap().deposit_address.unwrap().to_string();
            assert_eq!(
                (v["receiver_id"].as_str(), v["msg"].as_str()),
                (Some("intents.near"), Some(addr.as_str()))
            );
            assert_eq!(v["amount"], NEAR.to_string());
        }
        x => panic!("{x:?}"),
    }
    // exactly once
    at_ta(ta, ta, 0, now + 1);
    assert_eq!(
        panics(move || c.withdraw_cross_chain(
            0,
            a("wrap.near"),
            U128(NEAR),
            q,
            sig,
            "live2".into(),
            U64(now + 60 * NS_PER_SEC)
        )),
        "E_QUOTE_REPLAY"
    );
}

/// The default's bounds (slippage 100, loss 50) are what step 4 applies while unset.
#[test]
fn v161_default_bounds_in_the_quote_check() {
    let d = ix::default_oneclick();
    let dest = ix::Dest {
        label: "sol".into(),
        asset: SOL.into(),
        recipient: SOL_RCPT.into(),
        recipient_type: "DESTINATION_CHAIN".into(),
        active_at_ns: U64(0),
    };
    let e = Expect {
        self_id: "abcd.tt.near",
        token: "wrap.near",
        origin: None,
        refund_type: "ORIGIN_CHAIN",
        amount: NEAR,
        dest: &dest,
        max_slippage_bps: d.max_slippage_bps,
        max_loss_bps: d.max_loss_bps,
        now_ns: T0,
    };
    let check = |f: &dyn Fn(&mut near_sdk::serde_json::Map<String, Value>)| {
        let mut m = synthetic(NEAR, T0 + 3_600 * NS_PER_SEC);
        f(&mut m);
        let s = stable(&Value::Object(m));
        let q = ix::parse_quote(&s).unwrap();
        ix::check_quote(&q, &e).map(|_| ())
    };
    assert_eq!(check(&|m| m["slippageTolerance"] = 100.into()), Ok(()));
    assert_eq!(check(&|m| m["slippageTolerance"] = 101.into()), Err("E_QUOTE_MISMATCH"));
    // loss: 50 bps of $100 in
    assert_eq!(
        check(&|m| {
            m["amountInUsd"] = "100".into();
            m["amountOutUsd"] = "99.5".into()
        }),
        Ok(())
    );
    assert_eq!(
        check(&|m| {
            m["amountInUsd"] = "100".into();
            m["amountOutUsd"] = "99.49".into()
        }),
        Err("E_QUOTE_LOSS")
    );
}

/// An owner-set config replaces the default (no merge): the test key's quote passes, the real
/// 1Click key no longer does, and the override's slippage bound applies.
#[test]
fn v161_owner_override_wins() {
    let mut c = unset_account();
    owner_ctx(T0);
    c.owner_set_oneclick_config(vec![pk_str(&test_sk())], 300, None, None);
    let e = c.get_effective_oneclick_config();
    assert!(e.owner_set);
    assert_eq!(Some(e.config.clone()), c.get_oneclick_config());
    assert_eq!(e.config.keys, vec![pk_str(&test_sk())]);
    // slippage 200 > default 100, within the override's 300
    device_ctx(ACTIVE);
    wcc(&mut c, "w1", 0, "wrap.near", NEAR, &signed(NEAR, ACTIVE, |m| m["slippageTolerance"] = 200.into()));
    assert_eq!(get_created_receipts()[0].receiver_id, a("wrap.near"));
    // the live 1Click signature is no longer accepted
    let (lq, lsig) = live("quote-live-wd-intents");
    device_ctx(ACTIVE + 1);
    assert_eq!(panics(move || wcc(&mut c, "w2", 0, "wrap.near", NEAR, &(lq, lsig))), "E_QUOTE_SIG");
}

/// The verifier of the owner path and the home path is the effective config's (intents.near when
/// unset, as before).
#[test]
fn v161_owner_path_verifier_unchanged_when_unset() {
    let mut c = unset_account();
    owner_ctx(T0);
    let addr = "ab".repeat(32);
    c.owner_withdraw_via_intents(a("wrap.near"), U128(NEAR), addr.clone());
    let r = &get_created_receipts()[0];
    assert_eq!(r.receiver_id, a("wrap.near"));
    match &r.actions[0] {
        MockAction::FunctionCallWeight { args, .. } => {
            let v: Value = near_sdk::serde_json::from_slice(args).unwrap();
            assert_eq!(
                (v["receiver_id"].as_str(), v["msg"].as_str()),
                (Some("intents.near"), Some(addr.as_str()))
            );
        }
        x => panic!("{x:?}"),
    }
}

// ---------------- R4: unwrap below RESERVE ----------------

/// Red on 1.6.0 (E_RESERVE): an account whose native NEAR is under RESERVE can turn its wNEAR back
/// into NEAR with an unwrap-only execute. Everything else keeps the reserve rule.
#[test]
fn v161_r4_unwrap_only_execute_below_reserve() {
    let low = LOCKED + GD_LOCK + RESERVE / 2;
    let mut c = new_account();
    ctx(me().as_str(), 0, low, T0 + 1);
    exec(&mut c, vec![Op::NearWithdraw { amount: U128(3 * NEAR) }], "u1", NEAR);
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 1, "{rs:?}");
    assert_eq!(rs[0].receiver_id, a("wrap.near"));
    // two unwraps in one execute: still only 1 yocto each
    ctx(me().as_str(), 0, low, T0 + 2);
    exec(
        &mut c,
        vec![Op::NearWithdraw { amount: U128(1) }, Op::NearWithdraw { amount: U128(2) }],
        "u2",
        NEAR,
    );
    // anything else under RESERVE is still refused
    for (id, ops) in [
        ("d", vec![Op::NearDeposit { amount: U128(1) }]),
        (
            "s",
            vec![
                Op::NearWithdraw { amount: U128(1) },
                Op::StorageDeposit { token: a("wrap.near"), amount: U128(1) },
            ],
        ),
        ("b", buy(NEAR / 100)),
    ] {
        let mut c = new_account();
        ctx(me().as_str(), 0, low, T0 + 1);
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| exec(&mut c, ops.clone(), id, NEAR))),
            "E_RESERVE",
            "{id}"
        );
    }
    // the 1 yocto itself must exist above the locked storage
    let mut c = new_account();
    ctx(me().as_str(), 0, LOCKED, T0 + 1);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(
            &mut c,
            vec![Op::NearWithdraw { amount: U128(1) }],
            "z",
            NEAR
        ))),
        "E_RESERVE"
    );
}

// ---------------- the sell fee comes out of the proceeds (owner 2026-10-14) ----------------

/// A sell's fee at 100 bps of a 95 N min_out: 0.95 N, more than the 0.5 N of free NEAR below.
const MIN95: u128 = 95 * NEAR;
const FEE95: u128 = MIN95 / 100;
/// Free NEAR 0.5 N: above the gas and RESERVE, below RESERVE + the fee (1.6.0 refused the sell).
const LOW: u128 = LOCKED + GD_LOCK + NEAR / 2;

fn scheduled(method: &str) -> (Value, u64) {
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

fn calls_to(rcv: &str) -> Vec<(String, Value, u128, u64)> {
    get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a(rcv))
        .flat_map(|r| r.actions.iter())
        .filter_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, attached_deposit, prepaid_gas, .. } => {
                Some((
                    String::from_utf8(method_name.clone()).unwrap(),
                    near_sdk::serde_json::from_slice(args).unwrap(),
                    attached_deposit.as_yoctonear(),
                    prepaid_gas.as_gas() / TGAS,
                ))
            }
            _ => None,
        })
        .collect()
}

/// A callback receipt of this account: `balance`, `prepaid` TGas, the promise results.
fn cb_env(balance: u128, prepaid: u64, results: Vec<PromiseResult>) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .storage_usage(STORAGE_BYTES)
            .account_balance(NearToken::from_yoctonear(balance))
            .block_timestamp(T0 + 5)
            .prepaid_gas(Gas::from_tgas(prepaid))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results,
    );
}

/// Runs `on_swap_settled` with the args `run` scheduled.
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
        None,
        n("mark"),
        None,
    );
}

/// The args of a scheduled `on_sell_fee` / `on_sell_fee_final`.
fn fee_cb(method: &str) -> ((SettleArgs, U128, U128, U128, Option<U128>), u64) {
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

fn settled_log() -> String {
    get_logs().into_iter().find(|l| l.contains(r#""event":"settled""#)).unwrap_or_default()
}

/// A low-native device sell (execute) up to its settle callback: (callback args, its TGas). The
/// test msg (`rhea_msg`) says `skip_unwrap_near: true`: the DEX pays wNEAR.
fn low_sell(c: &mut TradingAccount, id: &str) -> (Value, u64) {
    ctx(me().as_str(), 0, LOW, T0 + 1);
    exec(c, sell(MIN95), id, NEAR);
    scheduled("on_swap_settled")
}

/// The sell the client signs to NEAR: `skip_unwrap_near: false`, the DEX pays native NEAR.
fn sell_native(min_out: u128) -> Vec<Op> {
    let mut ops = sell(min_out);
    if let Op::FtTransferCall { msg, .. } = &mut ops[0] {
        *msg = msg.replace(r#""skip_unwrap_near":true"#, r#""skip_unwrap_near":false"#);
    }
    ops
}

/// `low_sell` with a native payout, from `balance`.
fn low_sell_native(c: &mut TradingAccount, id: &str, balance: u128) -> (Value, u64) {
    ctx(me().as_str(), 0, balance, T0 + 1);
    exec(c, sell_native(MIN95), id, NEAR);
    scheduled("on_swap_settled")
}

fn skipped_log() -> String {
    get_logs().into_iter().find(|l| l.contains(r#""event":"fee_skipped""#)).unwrap_or_default()
}

/// Red on 1.6.0 and on main before this change (E_RESERVE): the owner's 100% exit. A sell whose
/// fee (0.95 N) is more than the account's free NEAR (0.5 N) is accepted: the fee is no longer held
/// in native NEAR up front, only the gas and the existing locks are (owner decision 2026-10-14).
#[test]
fn v161_fee_sell_above_free_native_is_accepted() {
    let mut c = new_account();
    ctx(me().as_str(), 0, LOW, T0 + 1);
    exec(&mut c, sell(MIN95), "s1", NEAR);
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 2, "the swap and its settle callback: {rs:?}");
    assert_eq!(rs[0].receiver_id, a("meme.near"));
}

/// Red before (E_RESERVE): the 24/7 relayer fire of a stored sell (take-profit / stop-loss) from
/// the same account.
#[test]
fn v161_fee_relayer_sell_above_free_native_is_accepted() {
    let mut c = with_automation();
    let id = place_sell(&mut c, 10u128.pow(30), MIN95);
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .signer_account_pk(auto_pk())
        .account_balance(NearToken::from_yoctonear(LOW))
        .block_timestamp(T0 + 2)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    c.execute_order(U64(id), order_sell_ops(10u128.pow(30), MIN95), None, crate::tests::rev(U64(id)));
    assert_eq!(get_created_receipts()[0].receiver_id, a("meme.near"));
}

/// Red before (E_RESERVE): a Shards sell from the same account.
#[test]
fn v161_fee_shards_sell_above_free_native_is_accepted() {
    let mut c = new_shards_account();
    ctx(me().as_str(), 0, LOW, T0 + 1);
    exec(&mut c, vec![shards_sell_op(SHARDS_T, 1_000, MIN95)], "sh1", NEAR);
    assert_eq!(get_created_receipts()[0].receiver_id, a(SHARDS_T));
}

/// The common case (Rhea / DCL unwrap, `skip_unwrap_near: false`): the DEX pays native NEAR with
/// a detached transfer that lands after the settle callback. The settle, short of NEAR, hops
/// (wrap.ft_balance_of -> on_sell_fee) and pays the fee from the proceeds that landed meanwhile:
/// one native Transfer to the fee recipient in the same receipt as `settled{fee}`, as before.
#[test]
fn v161_fee_hop_pays_from_native_proceeds() {
    let mut c = new_account();
    let (v, g) = low_sell_native(&mut c, "s1", LOW);
    assert_eq!(v["fee_hop"], "Native");
    assert_eq!(v["fee"], FEE95.to_string());
    assert_eq!(g, GAS_CALLBACK + GAS_FEE_HOP);
    let spent = c.day.spent_yocto;
    assert_eq!(spent, FEE95, "the fee still counts as spend");
    // the settle: swap done, the proceeds not landed yet
    cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    assert_eq!(fee_paid(), 0);
    assert!(settled_log().is_empty(), "settled waits for the fee: {:?}", get_logs());
    let view = calls_to("wrap.near");
    assert_eq!(view.len(), 1);
    assert_eq!((view[0].0.as_str(), view[0].2, view[0].3), ("ft_balance_of", 0, GAS_FEE_VIEW));
    assert_eq!(view[0].1["account_id"], me().to_string());
    let ((s, used, charged, liquid, _), hg) = fee_cb("on_sell_fee");
    assert_eq!(hg, GAS_SELL_FEE_CB);
    // the hop: 95 N landed as native NEAR, no wNEAR
    assert_eq!((used.0, charged.0), (10u128.pow(30), FEE95));
    assert!(liquid.0 < RESERVE + FEE95, "liquid at the settle: {}", liquid.0);
    cb_env(LOW + MIN95, GAS_SELL_FEE_CB, vec![ok_json(0)]);
    c.on_sell_fee(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), FEE95);
    let l = settled_log();
    assert!(l.contains(&format!(r#""fee":"{FEE95}""#)) && l.contains(r#""spend_returned":"0""#), "{l}");
    assert!(calls_to("wrap.near").is_empty(), "nothing unwrapped");
    assert_eq!(c.day.spent_yocto, spent);
}

/// A wNEAR payout (a DEX with `skip_unwrap_near: true`, a wNEAR curve payout, Kelytra): the hop
/// unwraps exactly the fee from the proceeds and pays it (the 1 yocto comes back with the NEAR).
#[test]
fn v161_fee_hop_unwraps_wnear_proceeds() {
    let mut c = new_account();
    let (v, g) = low_sell(&mut c, "s1");
    cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
    // native NEAR did not grow; 95 wNEAR arrived. (The mocked runtime's fee schedule is not
    // mainnet's (2 x its function-call fees): the static budget is checked by its rule below and
    // in the sandbox, not by running out of it here.)
    cb_env(LOW, 300, vec![ok_json(MIN95)]);
    c.on_sell_fee(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), 0);
    assert!(settled_log().is_empty());
    let w = calls_to("wrap.near");
    assert_eq!(w.len(), 1);
    assert_eq!((w[0].0.as_str(), w[0].2, w[0].3), ("near_withdraw", 1, GAS_NEAR_WITHDRAW));
    assert_eq!(w[0].1["amount"], FEE95.to_string());
    let ((s, used, charged, liquid, _), ug) = fee_cb("on_sell_fee_final");
    assert_eq!(ug, GAS_CALLBACK);
    // the budget: itself + both calls + 2 action fees
    assert!(GAS_SELL_FEE_CB >= 5 + w[0].3 + ug + 2 * GAS_PER_ACTION);
    cb_env(LOW + FEE95 + 1, GAS_CALLBACK, vec![PromiseResult::Successful(vec![])]);
    c.on_sell_fee_final(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), FEE95);
    assert!(settled_log().contains(&format!(r#""fee":"{FEE95}""#)));
    // a failed unwrap brought nothing in: skipped and logged, its spend returned
    let mut c = new_account();
    let (v, g) = low_sell(&mut c, "s2");
    cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
    cb_env(LOW, 300, vec![ok_json(MIN95)]);
    c.on_sell_fee(s, used, charged, liquid, None);
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee_final");
    cb_env(LOW, GAS_CALLBACK, vec![PromiseResult::Failed]);
    c.on_sell_fee_final(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), 0);
    assert!(get_logs()[0].contains(r#""event":"fee_skipped""#), "{:?}", get_logs());
    assert!(settled_log().contains(r#""fee":"0""#));
    assert_eq!(c.day.spent_yocto, 0, "the unpaid fee left the daily window");
}

/// C70-42 slice B, B4, CTO Q6 (red before B4): a route's settle (the `route` marker) whose last layer mixed a native
/// leg with a RevShare leg that underfilled: its measured credit (`unwrap_out`) is below the fee while the account
/// holds wNEAR from before (>= the fee). The hop never unwraps that held wNEAR: it takes the late look, so the fee is
/// paid in NEAR once the native leg's proceeds are there, or skipped (`on_sell_fee_final`). A credit that covers the
/// fee is unwrapped from as before; a lone wNEAR-paid sell (no marker) is unchanged (a pin).
#[test]
fn route_mixed_revshare_underfill_keeps_held_wnear() {
    let hop = |credit: Option<u128>, route: bool| {
        let mut c = new_account();
        let (v, g) = low_sell(&mut c, "s1");
        cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
        swap_settled(&mut c, &v);
        let ((mut s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
        if route {
            s.route = Some(true);
        }
        if let Some(x) = credit {
            s.unwrap_out = Some(U128(x));
        }
        // the account holds MIN95 wNEAR (>= the fee), most of it from before the route
        cb_env(LOW, 300, vec![ok_json(MIN95)]);
        c.on_sell_fee(s, used, charged, liquid, None);
        c
    };
    let withdraws = || calls_to("wrap.near").into_iter().filter(|w| w.0 == "near_withdraw").count();
    // the route's credit below the fee: no unwrap, the late look
    let mut c = hop(Some(FEE95 - 1), true);
    assert_eq!(withdraws(), 0, "the held wNEAR is never unwrapped: {:?}", calls_to("wrap.near"));
    assert!(calls_to("wrap.near").iter().any(|w| w.0 == "ft_balance_of"), "the late look");
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee_final");
    // the native leg's proceeds arrived: the fee paid in NEAR
    cb_env(LOW + FEE95 + NEAR, GAS_CALLBACK, vec![ok_json(MIN95)]);
    c.on_sell_fee_final(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), FEE95);
    // nothing arrived: skipped and logged, the held wNEAR untouched
    let mut c = hop(Some(FEE95 - 1), true);
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee_final");
    cb_env(LOW, GAS_CALLBACK, vec![ok_json(MIN95)]);
    c.on_sell_fee_final(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), 0);
    assert!(skipped_log().contains("fee_skipped"), "{:?}", get_logs());
    assert_eq!(withdraws(), 0);
    // the route's credit covers the fee: unwrapped from it, as a lone sell's
    hop(Some(FEE95), true);
    assert_eq!(withdraws(), 1);
    // a pin: a lone wNEAR-paid sell (no marker) unwraps as before, whatever its unwrap_out
    hop(Some(0), false);
    assert_eq!(withdraws(), 1);
    hop(None, false);
    assert_eq!(withdraws(), 1);
}

/// Nothing there at the hop (neither the native payout nor wNEAR): one late look two blocks later
/// (wrap.ft_balance_of -> on_sell_fee_final, inside on_sell_fee's budget). Rhea classic's native
/// payout lands in on_sell_fee's own block (both come two receipts after the settle; sandbox
/// v161_hop_native), and which of the two runs first depends on the shards: the late look pays the
/// fee from it. Still nothing then (a payout delayed by congestion, a payout the DEX kept): the fee
/// is skipped and logged exactly as 1.6.0's settle did; the user keeps it.
#[test]
fn v161_fee_hop_late_look() {
    // what must arrive by the late look: the fee less the free NEAR above RESERVE at the settle.
    // A failed view counts as no wNEAR.
    for (r, k) in [(ok_json(FEE95 - 1), 0), (PromiseResult::Failed, 1), (ok_json(0), 2), (ok_json(0), 3)] {
        let mut c = new_account();
        let (v, g) = low_sell(&mut c, "s1");
        cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
        swap_settled(&mut c, &v);
        let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
        let need = FEE95 + RESERVE - liquid.0;
        let late = [MIN95, need, need - 1, 0][k];
        cb_env(LOW, 300, vec![r]);
        c.on_sell_fee(s, used, charged, liquid, None);
        assert_eq!(fee_paid(), 0);
        assert!(settled_log().is_empty(), "the settle waits for the late look");
        let w = calls_to("wrap.near");
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!((w[0].0.as_str(), w[0].2, w[0].3), ("ft_balance_of", 0, GAS_FEE_VIEW));
        let ((s, used, charged, liquid, _), fg) = fee_cb("on_sell_fee_final");
        assert_eq!(fg, GAS_CALLBACK);
        // the budget: itself + both calls + 2 action fees
        assert!(GAS_SELL_FEE_CB >= 5 + w[0].3 + fg + 2 * GAS_PER_ACTION);
        cb_env(LOW + late, GAS_CALLBACK, vec![ok_json(0)]);
        c.on_sell_fee_final(s, used, charged, liquid, None);
        if late >= need {
            assert_eq!(fee_paid(), FEE95, "paid from the late payout");
            assert!(settled_log().contains(&format!(r#""fee":"{FEE95}""#)));
            assert_eq!(c.day.spent_yocto, FEE95);
        } else {
            assert_eq!(fee_paid(), 0);
            let logs = get_logs();
            assert!(
                logs[0].contains(r#""event":"fee_skipped""#)
                    && logs[0].contains(&FEE95.to_string())
                    && logs[0].contains(r#""reason":"hop""#),
                "{logs:?}"
            );
            assert!(settled_log().contains(r#""fee":"0""#) && settled_log().contains(&FEE95.to_string()));
            assert_eq!(c.day.spent_yocto, 0);
        }
        assert!(get_created_receipts().iter().all(|r| r.receiver_id != a("wrap.near")), "no second look");
    }
}

/// Below RESERVE already at the settle (R4 accounts): the fee is paid once the proceeds cover it
/// and the account is no lower than the settle found it; it is never paid out of the NEAR the
/// account already had.
#[test]
fn v161_fee_hop_floor_below_reserve() {
    let (s, used, charged) = {
        let mut c = new_account();
        let (v, g) = low_sell(&mut c, "s1");
        cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
        swap_settled(&mut c, &v);
        let ((s, used, charged, _, _), _) = fee_cb("on_sell_fee");
        (s, used, charged)
    };
    let under = RESERVE / 2;
    for (arrived, paid) in [(charged.0, true), (charged.0 - 1, false)] {
        let mut c = new_account();
        c.day.spent_yocto = FEE95;
        cb_env(LOCKED + under + arrived, GAS_SELL_FEE_CB, vec![ok_json(0)]);
        c.on_sell_fee(s.clone(), used, charged, U128(under), None);
        assert_eq!(fee_paid(), if paid { FEE95 } else { 0 }, "arrived {arrived}");
    }
}

/// A failed swap pays no fee and never hops; a partial fill pays pro rata through the hop.
#[test]
fn v161_fee_hop_failed_and_partial() {
    let mut c = new_account();
    let (v, g) = low_sell(&mut c, "s1");
    cb_env(LOW, g, vec![PromiseResult::Failed]);
    swap_settled(&mut c, &v);
    assert!(get_created_receipts().is_empty(), "no hop, no fee: {:?}", get_created_receipts());
    let l = settled_log();
    assert!(l.contains(r#""used":"0""#) && l.contains(r#""fee":"0""#), "{l}");
    assert_eq!(c.day.spent_yocto, 0);
    // the token's resolve reports 3/4 used: the fee pro rata (0.7125 N, still above free NEAR)
    let mut c = new_account();
    let (v, g) = low_sell(&mut c, "s2");
    cb_env(LOW, g, vec![ok_json(3 * 10u128.pow(30) / 4)]);
    swap_settled(&mut c, &v);
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
    assert_eq!((used.0, charged.0), (3 * 10u128.pow(30) / 4, 3 * FEE95 / 4));
    cb_env(LOW + 3 * MIN95 / 4, GAS_SELL_FEE_CB, vec![ok_json(0)]);
    c.on_sell_fee(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), 3 * FEE95 / 4);
    assert_eq!(c.day.spent_yocto, 3 * FEE95 / 4);
    // 1/4 used: the fee (0.2375 N) fits the free NEAR, paid in the settle as in 1.6.0 (no hop)
    let mut c = new_account();
    let (v, g) = low_sell(&mut c, "s3");
    cb_env(LOW, g, vec![ok_json(10u128.pow(30) / 4)]);
    swap_settled(&mut c, &v);
    assert_eq!(fee_paid(), FEE95 / 4);
    assert!(calls_to("wrap.near").is_empty());
}

/// Control: an account whose NEAR pays the fee settles exactly as in 1.6.0 (no fee_hop, the
/// GAS_CALLBACK budget, the fee paid in the settle receipt). So does a flagged sell whose
/// proceeds landed before its settle (Plach pays out inside its ft_on_transfer).
#[test]
fn v161_fee_rich_sell_unchanged() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, sell(MIN95), "s1", NEAR);
    let (v, g) = scheduled("on_swap_settled");
    assert!(v.get("fee_hop").is_none(), "{v}");
    assert_eq!(g, GAS_CALLBACK);
    cb_env(10 * NEAR, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    assert_eq!(fee_paid(), FEE95);
    assert!(calls_to("wrap.near").is_empty());
    // flagged, but the NEAR is there at the settle: paid at once
    let mut c = new_account();
    let (v, g) = low_sell(&mut c, "s2");
    cb_env(LOW + MIN95, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    assert_eq!(fee_paid(), FEE95);
    assert!(calls_to("wrap.near").is_empty());
}

/// v1.7 (plan D1, review M1): without room for the hop in the execute's gas the low-native sell is
/// refused E_GAS (1.6.1 let it through fee-free, `fee_skipped` `no_hop`). A flagged callback that
/// somehow lacks the gas still settles without failing a receipt.
#[test]
fn v161_fee_no_hop_without_gas_room() {
    let mut c = new_account();
    // 150 swap + 5 action + 15 callback = 170 TGas of op gas: fits 200 - 15, not 200 - 15 - 50
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(LOW))
        .block_timestamp(T0 + 1)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(200))
        .build());
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exec(&mut c, sell(MIN95), "s1", NEAR)));
    let e = r.expect_err("a sell whose fee needs the hop but lacks its gas must be refused");
    let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
    assert!(msg.as_deref().is_some_and(|m| m.contains("E_GAS")), "{msg:?}");
    assert!(get_created_receipts().is_empty(), "nothing sent on the refusal");
    // flagged, but only GAS_CALLBACK attached
    let mut c = new_account();
    let (v, _) = low_sell(&mut c, "s2");
    cb_env(LOW, GAS_CALLBACK, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    assert!(calls_to("wrap.near").is_empty());
    assert!(settled_log().contains(r#""fee":"0""#));
}

/// Buys keep the hold: their fee is paid from the NEAR they spend, so it stays in the up-front
/// native outflow (E_RESERVE as before).
#[test]
fn v161_fee_buy_keeps_the_hold() {
    let wnear_buy = vec![Op::FtTransferCall {
        token: a("wrap.near"),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(NEAR),
        msg: rhea_msg("wrap.near", "meme.near", 5),
        gas: U64(150 * TGAS),
    }];
    // free NEAR = RESERVE + half the 0.01 N fee + 1 yocto: refused
    let mut c = new_account();
    ctx(me().as_str(), 0, LOCKED + GD_LOCK + RESERVE + NEAR / 200 + 1, T0 + 1);
    let ops = wnear_buy.clone();
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, ops, "b1", 2 * NEAR))), "E_RESERVE");
    // RESERVE + the fee + 1 yocto: accepted, and a buy never carries a fee hop
    let mut c = new_account();
    ctx(me().as_str(), 0, LOCKED + GD_LOCK + RESERVE + NEAR / 100 + 1, T0 + 1);
    exec(&mut c, wnear_buy, "b2", 2 * NEAR);
    let (v, g) = scheduled("on_swap_settled");
    assert!(v.get("fee_hop").is_none());
    assert_eq!(g, GAS_CALLBACK);
}

/// The 24/7 relayer fire of a stored sell from a low-native account: the stored order's min_out
/// bounds the fee (UNR-A-01), the hop collects it from the proceeds, the order is filled.
#[test]
fn v161_fee_relayer_sell_fire_hops() {
    let mut c = with_automation();
    let id = place_sell(&mut c, 10u128.pow(30), MIN95);
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .signer_account_pk(auto_pk())
        .account_balance(NearToken::from_yoctonear(LOW))
        .block_timestamp(T0 + 2)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    // the firing key's msg bound is above the order's: the fee is on the order's 95 N
    c.execute_order(U64(id), order_sell_ops(10u128.pow(30), MIN95 + NEAR), None, crate::tests::rev(U64(id)));
    let (v, g) = scheduled("on_swap_settled");
    assert_eq!((v["fee_hop"].as_str(), v["fee"].as_str()), (Some("Wnear"), Some(FEE95.to_string().as_str())));
    assert_eq!(v["order_id"], id.to_string());
    cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    assert!(c.get_order(U64(id)).is_some_and(|o| o.pending), "the order waits for the hop");
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
    cb_env(LOW + MIN95, GAS_SELL_FEE_CB, vec![ok_json(0)]);
    c.on_sell_fee(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), FEE95);
    assert!(c.get_order(U64(id)).is_none());
    assert!(get_logs().iter().any(|l| l.contains("order_filled")));
}

/// A Shards sell settles on NEAR measured as arrived in its own chain (on_shards_settled): no
/// fee hop, the fee paid from the arrived NEAR.
#[test]
fn v161_fee_shards_sell_no_hold_no_hop() {
    let mut c = new_shards_account();
    ctx(me().as_str(), 0, LOW, T0 + 1);
    exec(&mut c, vec![shards_sell_op(SHARDS_T, 1_000, MIN95)], "sh1", NEAR);
    let (v, g) = scheduled("on_shards_sold");
    assert_eq!(g, GAS_SHARDS_SOLD_CB);
    let settle = v["settle"].as_str().unwrap().to_string();
    assert!(!settle.contains("fee_hop"), "{settle}");
    cb_env(LOW, 300, vec![ok_json(96 * NEAR)]);
    c.on_shards_sold(a(SHARDS_T), settle);
    let (w, _) = scheduled("on_shards_settled");
    let s: SettleArgs = near_sdk::serde_json::from_value(w["settle"].clone()).unwrap();
    let lb: u128 = w["liquid_before"].as_str().unwrap().parse().unwrap();
    cb_env(LOCKED + lb + 96 * NEAR, GAS_CALLBACK, vec![PromiseResult::Successful(vec![])]);
    c.on_shards_settled(s, U128(96 * NEAR), U128(lb));
    assert_eq!(fee_paid(), 96 * NEAR / 100);
    assert!(calls_to("wrap.near").is_empty());
}

// ---------------- fix round (docs/audit/v161-fee-hop-review.md P3-1, P3-3, M04, M26) ----------------

/// The route fees held in escrow for a pending 24/7 buy (an IntentsSwap route, routing C.2.2).
const ESCROW: u128 = NEAR;

/// Review P3-1. Red before the fix (the post-settle checks counted escrowed NEAR): a low-native
/// sell on an account holding route fees in escrow paid its fee at once out of the escrow
/// (free < RESERVE + fee <= free + escrow). Now the settle hops, the hop and the late look never
/// count the escrow, and the fee is paid only once the proceeds cover it; escrow is untouched.
#[test]
fn v161_fee_escrow_is_never_the_fee() {
    let mut c = new_account();
    ctx(me().as_str(), 0, LOW + ESCROW, T0);
    crate::chain::escrow_add(ESCROW);
    let (v, g) = low_sell_native(&mut c, "s1", LOW + ESCROW);
    assert_eq!(v["fee_hop"], "Native", "run already excluded the escrow");
    // the settle: liquid 1.5 N (0.5 N free + 1 N escrow), proceeds not landed
    cb_env(LOW + ESCROW, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    assert_eq!(fee_paid(), 0, "paid from the escrow: {:?}", get_logs());
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
    assert!(liquid.0 < NEAR, "the recorded liquid is free of the escrow: {}", liquid.0);
    // the hop: still nothing landed (a native payout, no wNEAR)
    cb_env(LOW + ESCROW, GAS_SELL_FEE_CB, vec![ok_json(0)]);
    c.on_sell_fee(s.clone(), used, charged, liquid, None);
    assert_eq!(fee_paid(), 0, "paid from the escrow at the hop");
    let ((s2, used2, charged2, liquid2, _), _) = fee_cb("on_sell_fee_final");
    // the late look: still nothing: skipped, never the escrow
    cb_env(LOW + ESCROW, GAS_CALLBACK, vec![ok_json(0)]);
    c.on_sell_fee_final(s2.clone(), used2, charged2, liquid2, None);
    assert_eq!(fee_paid(), 0, "paid from the escrow at the late look");
    assert!(skipped_log().contains(r#""reason":"hop""#), "{:?}", get_logs());
    assert_eq!(crate::chain::escrow_total(), ESCROW);
    // the same late look once the proceeds landed: paid from them
    cb_env(LOW + ESCROW + MIN95, GAS_CALLBACK, vec![ok_json(0)]);
    c.on_sell_fee_final(s2, used2, charged2, liquid2, None);
    assert_eq!(fee_paid(), FEE95);
    assert_eq!(crate::chain::escrow_total(), ESCROW);
    // a buy (its fee is held at the execute) whose fee only the escrow covers at its settle:
    // skipped, "reserve"
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, buy(NEAR), "b1", 2 * NEAR);
    let (v, g) = scheduled("on_swap_settled");
    crate::chain::escrow_add(ESCROW);
    cb_env(LOCKED + GD_LOCK + RESERVE + ESCROW + NEAR / 200, g, vec![ok_json(NEAR)]);
    swap_settled(&mut c, &v);
    assert_eq!(fee_paid(), 0, "a buy's fee from the escrow");
    assert!(skipped_log().contains(r#""reason":"reserve""#), "{:?}", get_logs());
    assert_eq!(crate::chain::escrow_total(), ESCROW);
}

/// Review P3-3. Red before the fix (the hop unwrapped any wNEAR >= the fee): a sell whose DEX pays
/// native NEAR (`skip_unwrap_near: false`) never unwraps wNEAR, even when this account holds
/// enough (a pending 24/7 buy may be funded from it). It looks again for the native payout.
#[test]
fn v161_fee_hop_never_unwraps_for_a_native_payout() {
    let mut c = new_account();
    let (v, g) = low_sell_native(&mut c, "s1", LOW);
    cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
    // the account already holds 95 wNEAR; the native payout has not landed yet
    cb_env(LOW, GAS_SELL_FEE_CB, vec![ok_json(MIN95)]);
    c.on_sell_fee(s, used, charged, liquid, None);
    let w = calls_to("wrap.near");
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0].0, "ft_balance_of", "never near_withdraw for a native payout");
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee_final");
    cb_env(LOW + MIN95, GAS_CALLBACK, vec![ok_json(MIN95)]);
    c.on_sell_fee_final(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), FEE95, "paid from the native payout");
}

/// Review P3-3: what the hop may unwrap is decided from the signed msg. wNEAR only when it says
/// so (Rhea classic / DCL `skip_unwrap_near: true`, a Plach route ending in wNEAR); a missing flag,
/// a native payout and every other venue are Native (no unwrap; the fee may be skipped).
#[test]
fn v161_pays_wnear_only_when_the_msg_says_so() {
    let w = a("wrap.near");
    let rhea = |f: &str| {
        format!(
            r#"{{"force":0,"actions":[{{"pool_id":1,"token_in":"meme.near","token_out":"wrap.near","amount_in":"1","amount_out":"0","min_amount_out":"5"}}]{f}}}"#
        )
    };
    let dcl = |f: &str| {
        format!(
            r#"{{"Swap":{{"pool_ids":["meme.near|wrap.near|2000"],"output_token":"wrap.near","min_output_amount":"5"{f}}}}}"#
        )
    };
    let plach = |out: &str| {
        format!(
            r#"{{"operations":[{{"SwapSimple":{{"dex_id":"d","message":"","asset_in":"nep141:meme.near","asset_out":"nep141:x.near","amount":{{"Amount":{{"ExactIn":"10"}}}},"constraint":"1"}}}},{{"SwapSimple":{{"dex_id":"d","message":"","asset_in":"nep141:x.near","asset_out":"{out}","amount":"OutputOfLastIn","constraint":"5"}}}}]}}"#
        )
    };
    for (kind, m, want) in [
        (DexKind::RheaClassic, rhea(r#","skip_unwrap_near":true"#), true),
        (DexKind::RheaClassic, rhea(r#","skip_unwrap_near":false"#), false),
        (DexKind::RheaClassic, rhea(""), false),
        (DexKind::RheaDcl, dcl(r#","skip_unwrap_near":true"#), true),
        (DexKind::RheaDcl, dcl(r#","skip_unwrap_near":false"#), false),
        (DexKind::RheaDcl, dcl(""), false),
        (DexKind::Plach, plach("nep141:wrap.near"), true),
        (DexKind::Plach, plach("near"), false),
        (DexKind::Plach, plach("nep141:wrap.near.evil"), false),
        (DexKind::RheaClassic, "not json".into(), false),
        (DexKind::ShardsToken, rhea(r#","skip_unwrap_near":true"#), false),
    ] {
        assert_eq!(msg::pays_wnear(kind, &m, &w), want, "{kind:?} {m}");
    }
    // in the run: a Rhea sell without the flag is a Native hop
    let mut c = new_account();
    let mut ops = sell(MIN95);
    if let Op::FtTransferCall { msg, .. } = &mut ops[0] {
        *msg = msg.replace(r#","skip_unwrap_near":true"#, "");
    }
    ctx(me().as_str(), 0, LOW, T0 + 1);
    exec(&mut c, ops, "s1", NEAR);
    assert_eq!(scheduled("on_swap_settled").0["fee_hop"], "Native");
}

/// Review M04 (mutant: on_sell_fee_final's floor = RESERVE survived). The late look on an account
/// that was below RESERVE at the settle pays the fee once the payout lands between the looks, and
/// leaves the account between where the settle found it and RESERVE.
#[test]
fn v161_fee_late_look_floor_below_reserve() {
    let (s, used, charged) = {
        let mut c = new_account();
        let (v, g) = low_sell(&mut c, "s1");
        cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
        swap_settled(&mut c, &v);
        let ((s, used, charged, _, _), _) = fee_cb("on_sell_fee");
        (s, used, charged)
    };
    let under = RESERVE / 2;
    for (arrived, paid) in [(charged.0, true), (charged.0 - 1, false)] {
        let mut c = new_account();
        c.day.spent_yocto = FEE95;
        // the first look: nothing yet (no native, no wNEAR)
        cb_env(LOCKED + under, GAS_SELL_FEE_CB, vec![ok_json(0)]);
        c.on_sell_fee(s.clone(), used, charged, U128(under), None);
        assert_eq!(fee_paid(), 0);
        let ((s2, used2, charged2, liquid2, _), _) = fee_cb("on_sell_fee_final");
        assert_eq!(liquid2.0, under);
        // the payout lands between the looks
        cb_env(LOCKED + under + arrived, GAS_CALLBACK, vec![ok_json(0)]);
        c.on_sell_fee_final(s2, used2, charged2, liquid2, None);
        assert_eq!(fee_paid(), if paid { FEE95 } else { 0 }, "arrived {arrived}");
        if !paid {
            assert!(skipped_log().contains(r#""reason":"hop""#));
        }
    }
}

/// Review M26 (mutant: on_sell_fee path (a)'s floor 0 survived). The common real case: a wNEAR
/// payout on an account whose free NEAR covers the fee but not RESERVE + the fee. The hop unwraps
/// the fee and pays it; it is not skipped.
#[test]
fn v161_fee_unwraps_when_free_near_covers_the_fee_not_the_reserve() {
    let mut c = new_account();
    let (v, g) = low_sell(&mut c, "s1");
    cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    let ((s, used, charged, _, _), _) = fee_cb("on_sell_fee");
    // free NEAR at the settle and now: the fee + RESERVE / 2 (>= the fee, < RESERVE + the fee)
    let free = FEE95 + RESERVE / 2;
    let mut c = new_account();
    c.day.spent_yocto = FEE95;
    // (300: the mocked runtime's fee schedule is not mainnet's, see v161_fee_hop_unwraps_wnear_proceeds)
    cb_env(LOCKED + free, 300, vec![ok_json(MIN95)]);
    c.on_sell_fee(s, used, charged, U128(free), None);
    assert_eq!(fee_paid(), 0);
    assert!(skipped_log().is_empty(), "skipped instead of unwrapped: {:?}", get_logs());
    let w = calls_to("wrap.near");
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(
        (w[0].0.as_str(), w[0].1["amount"].as_str()),
        ("near_withdraw", Some(FEE95.to_string().as_str()))
    );
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee_final");
    cb_env(LOCKED + free + FEE95 + 1, GAS_CALLBACK, vec![PromiseResult::Successful(vec![])]);
    c.on_sell_fee_final(s, used, charged, liquid, None);
    assert_eq!(fee_paid(), FEE95);
}

/// C70-58: a fee hop is part of the settle: the mark ends at the hop's last step, every way it goes (paid at
/// `on_sell_fee`, or a late look that ends at `on_sell_fee_final`).
#[test]
fn c70_58_a_fee_hop_ends_at_its_last_step() {
    let mut c = new_account();
    let (v, g) = low_sell_native(&mut c, "s1", LOW);
    cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    assert!(crate::upgrade::in_flight(), "the hop is out");
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
    cb_env(LOW + MIN95, GAS_SELL_FEE_CB, vec![ok_json(0)]);
    c.on_sell_fee(s, used, charged, liquid, None);
    assert!(!crate::upgrade::in_flight(), "paid at on_sell_fee");
    // the late look: the proceeds not here at on_sell_fee, a last step
    let (v, g) = low_sell_native(&mut c, "s2", LOW);
    cb_env(LOW, g, vec![ok_json(10u128.pow(30))]);
    swap_settled(&mut c, &v);
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee");
    cb_env(LOW, GAS_SELL_FEE_CB, vec![ok_json(0)]);
    c.on_sell_fee(s, used, charged, liquid, None);
    assert!(crate::upgrade::in_flight(), "the late look is out");
    let ((s, used, charged, liquid, _), _) = fee_cb("on_sell_fee_final");
    cb_env(LOW + MIN95, GAS_CALLBACK, vec![ok_json(0)]);
    c.on_sell_fee_final(s, used, charged, liquid, None);
    assert!(!crate::upgrade::in_flight(), "ended at on_sell_fee_final");
}
