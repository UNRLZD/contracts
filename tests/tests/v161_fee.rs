//! v1.6.1 (owner decision 2026-10-14): a sell's fee comes out of its proceeds, never out of
//! native NEAR held up front. Real wrap.near + Rhea (mainnet wasm, `modify_wnear_id` set as on
//! mainnet, so `skip_unwrap_near: false` pays native NEAR with a detached transfer).
//! RED on 1.6.0 (NT_ACCOUNT_WASM=tests/fixtures/trading_account_v1_6_0.wasm): every low-native
//! sell below is refused with E_RESERVE. GREEN on this build.
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId};
use serde_json::{json, Value};

/// ~90 N at the sandbox pool (1000 N : 1M MEME): its 1% fee (~0.9 N) is above FREE.
const MEME_IN: u128 = 100_000 * 1_000_000_000_000_000_000;
/// Liquid NEAR the account keeps: the gas prepay and RESERVE fit, RESERVE + the fee does not.
const FREE: u128 = 6 * NEAR / 10;

async fn liquid(env: &Env, id: &AccountId) -> anyhow::Result<u128> {
    let a = env.worker.view_account(id).await?;
    Ok(a.balance.as_yoctonear() - u128::from(a.storage_usage) * 10_000_000_000_000_000_000)
}

/// A trading account holding MEME_IN MEME and `free` liquid NEAR (the owner withdrew the rest).
async fn holder(env: &Env, name: &str, free: u128) -> anyhow::Result<User> {
    let u = env.user(name, 3 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": u.account, "amount": MEME_IN.to_string()}))
        .transact()
        .await?)?;
    let l = liquid(env, &u.account).await?;
    ok(u.owner
        .call(&u.account, "owner_withdraw")
        .args_json(json!({"token": null, "amount": (l - free).to_string(), "to": u.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let l = liquid(env, &u.account).await?;
    assert!(l <= free + NEAR / 100 && l + NEAR / 100 >= free, "liquid {l}");
    Ok(u)
}

/// The account methods this tx called (EXPERIMENTAL_tx_status receipts), in order. With
/// NT_TX_DUMP_DIR set, the tx status is also written there as `<name>.json` (the client's
/// outcome fixtures: packages/trade/fixtures/sandbox/).
async fn self_calls(
    env: &Env,
    r: &ExecutionFinalResult,
    account: &AccountId,
    name: &str,
) -> anyhow::Result<Vec<String>> {
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), account).await?;
    if let Ok(dir) = std::env::var("NT_TX_DUMP_DIR") {
        std::fs::write(format!("{dir}/{name}.json"), serde_json::to_string_pretty(&st)?)?;
    }
    let mut out = vec![];
    for rc in st["receipts"].as_array().cloned().unwrap_or_default() {
        if rc["receiver_id"] != json!(account) {
            continue;
        }
        for a in rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default() {
            if let Some(m) = a["FunctionCall"]["method_name"].as_str() {
                out.push(m.to_string());
            }
        }
    }
    Ok(out)
}

fn settled_fee(r: &ExecutionFinalResult) -> Option<u128> {
    r.logs().iter().find(|l| l.contains("\"event\":\"settled\"")).and_then(|l| {
        let v: Value = serde_json::from_str(l.strip_prefix("EVENT_JSON:")?).ok()?;
        v["data"]["fee"].as_str()?.parse().ok()
    })
}

fn no_failures(r: &ExecutionFinalResult) {
    assert!(r.is_success(), "{:?}", r.failures());
    assert!(r.receipt_failures().is_empty(), "failed receipts: {:?}", r.receipt_failures());
    for (who, tgas) in gas_by_receipt(r) {
        println!("  {who}: {tgas:.2} TGas");
    }
}

/// The owner's exit (Rhea unwrap): the DEX pays native NEAR after the settle callback; the settle
/// hops (wrap.ft_balance_of -> on_sell_fee) and pays the fee from those proceeds.
#[tokio::test]
async fn v161_low_native_sell_fee_from_native_proceeds() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "lo1", FREE).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    assert!(fee(min) + RESERVE > FREE, "premise: 1.6.0 would hold {} N", (fee(min) + RESERVE) / NEAR);
    let (f0, l0) = (env.near_balance(env.fees.id()).await?, liquid(&env, &u.account).await?);
    let r = env.exec(&u.device, &u.account, env.sell_ops(MEME_IN, min, true), "exit-1", fee(min) + 1).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "fee paid");
    assert_eq!(settled_fee(&r), Some(fee(min)));
    let calls = self_calls(&env, &r, &u.account, "v161_hop_native").await?;
    println!("self calls: {calls:?}");
    assert!(calls.iter().any(|m| m == "on_sell_fee"), "the hop ran: {calls:?}");
    // the sandbox's one shard ran Rhea's payout before on_sell_fee (same block): paid at the first
    // look, nothing unwrapped (mainnet's shards may order them the other way: the late look, unit
    // test v161_fee_hop_late_look)
    assert!(!calls.iter().any(|m| m == "on_sell_fee_final"), "paid at the first look: {calls:?}");
    assert_eq!(env.ft_balance(env.meme.id(), &u.account).await?, 0);
    assert_eq!(env.ft_balance(env.wrap.id(), &u.account).await?, 0, "Rhea paid native NEAR");
    let l1 = liquid(&env, &u.account).await?;
    assert!(l1 + fee(min) >= l0 + min - NEAR / 100, "proceeds - fee - gas arrived: {l0} -> {l1}");
    Ok(())
}

/// A wNEAR payout (`skip_unwrap_near: true`): the hop unwraps exactly the fee from the proceeds and
/// pays it; the rest stays wNEAR.
#[tokio::test]
async fn v161_low_native_sell_fee_unwrapped_from_wnear_proceeds() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "lo2", FREE).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let f0 = env.near_balance(env.fees.id()).await?;
    // B2 (C70-42, CTO 26 Nov): at the worst state, 256 seen ids (this execute takes the expired slot)
    ceiling::seen_full(&env.worker, &u.account).await?;
    let r =
        env.exec(&u.device, &u.account, env.sell_ops(MEME_IN, min, false), "exit-2", fee(min) + 1).await?;
    no_failures(&r);
    // on_sell_fee's own term of GAS_SELL_FEE_CB (lib.rs: 12, 5 before C70-42 B2, + near_withdraw + on_sell_fee_final + 2 action fees),
    // net of its two calls' send fees (the 2 GAS_PER_ACTION reserve them)
    let (to_self, to_other) = ceiling::call_send_fees(&env).await?;
    let at = ceiling::cb_at_2mb(&env, &r, u.device.id(), &u.account, "on_sell_fee").await?;
    let short = ceiling::two_x_own(
        "on_sell_fee (256 seen ids)",
        (at, at - to_self - to_other),
        ceiling::src_own("GAS_SELL_FEE_CB"),
        "GAS_SELL_FEE_CB own",
    );
    assert!(short.is_none(), "short of the 2x rule: {short:?}");
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "fee paid");
    assert_eq!(settled_fee(&r), Some(fee(min)));
    let calls = self_calls(&env, &r, &u.account, "v161_hop_unwrap").await?;
    println!("self calls: {calls:?}");
    assert!(calls.iter().any(|m| m == "on_sell_fee_final"), "the fee was unwrapped: {calls:?}");
    let w = env.ft_balance(env.wrap.id(), &u.account).await?;
    assert_eq!(w, quote - fee(min), "wNEAR = proceeds - the fee");
    Ok(())
}

/// The 24/7 relayer fire of a stored sell (take-profit / stop-loss) from a low-native account.
#[tokio::test]
async fn v161_low_native_relayer_sell_fire() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "lo3", FREE).await?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(u.account.clone(), sk, &env.worker);
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let id: u64 = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.meme.id(), "token_out": env.wrap.id(), "amount_in": MEME_IN.to_string(),
            "min_out": min.to_string(), "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?
    .json::<String>()?
    .parse()?;
    // placing the order stored it (storage): keep the account low on liquid NEAR
    let l = liquid(&env, &u.account).await?;
    if l > FREE {
        ok(u.owner
            .call(&u.account, "owner_withdraw")
            .args_json(json!({"token": null, "amount": (l - FREE).to_string(), "to": u.owner.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(50))
            .transact()
            .await?)?;
    }
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = auto
        .call(&u.account, "execute_order")
        .args_json(
            json!({"order_id": id.to_string(), "ops": env.sell_ops(MEME_IN, min, true), "revision": "0"}),
        )
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    no_failures(&r);
    assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{:?}", r.logs());
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "fee paid");
    let calls = self_calls(&env, &r, &u.account, "v161_hop_relayer").await?;
    assert!(calls.iter().any(|m| m == "on_sell_fee"), "the hop ran: {calls:?}");
    Ok(())
}

/// Control: an account whose NEAR pays the fee settles as in 1.6.0 (no hop, fee in the settle).
#[tokio::test]
async fn v161_rich_sell_settles_without_hop() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "hi1", 2 * NEAR).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = env.exec(&u.device, &u.account, env.sell_ops(MEME_IN, min, true), "rich-1", fee(min) + 1).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min));
    let calls = self_calls(&env, &r, &u.account, "v161_rich_sell").await?;
    assert!(!calls.iter().any(|m| m.starts_with("on_sell_fee")), "{calls:?}");
    assert!(calls.iter().any(|m| m == "on_swap_settled"));
    Ok(())
}

// ---------------- fix round (docs/audit/v161-fee-hop-review.md P3-1 and the private callbacks) ----------------

fn stable(m: &serde_json::Map<String, Value>) -> String {
    let mut ks: Vec<&String> = m.keys().collect();
    ks.sort();
    let body: Vec<String> = ks
        .iter()
        .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), serde_json::to_string(&m[*k]).unwrap()))
        .collect();
    format!("{{{}}}", body.join(","))
}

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
    let s = ns / 1_000_000_000;
    let (y, m, d) = civil_from_days((s / 86_400) as i64);
    let r = s % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", r / 3600, r / 60 % 60, r % 60)
}

/// The test 1Click key (venues_chain.rs).
fn oneclick_key() -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[11u8; 32])
}

fn oneclick_sign(s: &str) -> String {
    use ed25519_dalek::Signer;
    use sha2::Digest;
    let msg = bs58::encode(sha2::Sha256::digest(s.as_bytes())).into_string();
    format!("ed25519:{}", bs58::encode(oneclick_key().sign(msg.as_bytes()).to_bytes()).into_string())
}

/// Review P3-1. Red on the 1.6.1 build before the fix (NT_ACCOUNT_WASM = ff2c693's wasm): the
/// settle paid the sell's fee at once out of the 1 N of route fees held in escrow for a pending
/// IntentsSwap buy (free NEAR < RESERVE + the fee <= free NEAR + the escrow), no hop. Now the
/// settle hops and the fee comes from the sell's own proceeds; the route and its escrow stay.
#[tokio::test]
async fn v161_escrowed_route_fee_is_never_the_sell_fee() -> anyhow::Result<()> {
    let env = Env::new().await?;
    // intents.near (mainnet code) and a mock quote token Q
    let ic = install_mainnet(&env.worker, "intents.near").await?;
    ok(ic
        .call("new")
        .args_json(json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()}, "roles": {}}}))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": ic.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    let q = sub(&env.root, "q", 50 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(q.call("new").transact().await?)?;
    let u = env.user("esc", 110 * NEAR, (200 * NEAR, 500 * NEAR)).await?;
    let ta = u.account.clone();
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": ta, "amount": MEME_IN.to_string()}))
        .transact()
        .await?)?;
    ok(u.owner
        .call(&ta, "owner_set_oneclick_config")
        .args_json(json!({"keys": [format!("ed25519:{}", bs58::encode(oneclick_key().verifying_key().to_bytes()).into_string())],
            "max_slippage_bps": 300, "intents": ic.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    // the pending buy: 100 N to a 1Click deposit address, its 1 N route fee held in escrow until
    // the continuation (the executor's 24/7 fire) settles it
    let amount = 100 * NEAR;
    let escrow = fee(amount);
    let now = env.now_ns().await?;
    let quote = json!({
        "dry": false, "swapType": "EXACT_INPUT", "depositType": "INTENTS",
        "originAsset": format!("nep141:{}", env.wrap.id()), "destinationAsset": format!("nep141:{}", q.id()),
        "amount": amount.to_string(), "amountIn": amount.to_string(),
        "refundTo": ta, "refundType": "INTENTS", "recipient": ta, "recipientType": "INTENTS",
        "slippageTolerance": 100, "minAmountOut": (amount / 2 * 99 / 100).to_string(), "amountOut": (amount / 2).to_string(),
        "amountInUsd": "500.00", "amountOutUsd": "497.00", "deadline": iso(now + 600_000_000_000), "timestamp": iso(now),
        "depositAddress": "cd".repeat(32), "depositMemo": null, "customRecipientMsg": null});
    let s = stable(quote.as_object().unwrap());
    let sig = oneclick_sign(&s);
    let reg = |t: &AccountId| json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}});
    let op = json!({"IntentsSwap": {"signed_quote": s, "signature": sig, "q": q.id(),
        "cont": {"token_out": env.meme.id(), "dexes": [env.rhea.id()], "min_final": "1"},
        "cont_deadline_ns": (now + 600_000_000_000).to_string()}});
    let r = env
        .exec(
            &u.device,
            &ta,
            json!([reg(q.id()), {"NearDeposit": {"amount": amount.to_string()}}, op]),
            "buy",
            amount + 2 * NEAR,
        )
        .await?;
    no_failures(&r);
    let route: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": "buy"})).await?.json()?;
    assert_eq!(
        (route["state"].as_str(), route["fee_escrow"].as_str()),
        (Some("Funded"), Some(escrow.to_string().as_str()))
    );
    // the owner withdrew the rest: escrow + FREE liquid
    let l = liquid(&env, &ta).await?;
    ok(u.owner
        .call(&ta, "owner_withdraw")
        .args_json(json!({"token": null, "amount": (l - escrow - FREE).to_string(), "to": u.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let quote_out = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote_out * 99 / 100;
    let l0 = liquid(&env, &ta).await?;
    assert!(
        l0 - escrow < RESERVE + fee(min) && RESERVE + fee(min) <= l0,
        "premise: free {} < RESERVE + fee {} <= free + escrow",
        l0 - escrow,
        RESERVE + fee(min)
    );
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = env.exec(&u.device, &ta, env.sell_ops(MEME_IN, min, true), "exit-esc", fee(min) + 1).await?;
    no_failures(&r);
    let calls = self_calls(&env, &r, &ta, "v161_hop_escrow").await?;
    println!("self calls: {calls:?}");
    assert!(calls.iter().any(|m| m == "on_sell_fee"), "the settle paid from the escrow, no hop: {calls:?}");
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "fee paid from the proceeds");
    assert_eq!(settled_fee(&r), Some(fee(min)));
    let route: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": "buy"})).await?.json()?;
    assert_eq!(
        (route["state"].as_str(), route["fee_escrow"].as_str()),
        (Some("Funded"), Some(escrow.to_string().as_str()))
    );
    assert!(liquid(&env, &ta).await? >= escrow + RESERVE, "the escrow is still there");
    Ok(())
}

/// Review: the fee hop's callbacks are `#[private]`. A direct call from the owner or anyone else
/// panics before reading its args (no fee can be paid or skipped from outside); the device key's
/// function-call allowance does not list them.
#[tokio::test]
async fn v161_fee_hop_callbacks_are_private() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "pv1", FREE).await?;
    let stranger = sub(&env.root, "stranger", 5 * NEAR).await?;
    let settle = json!({"client_order_id": "x", "amount": "1", "counted": "0", "fee": "1", "day_start": "0", "fee_hop": "Wnear"});
    let args = json!({"settle": settle, "used": "1", "charged": NEAR.to_string(), "liquid": "0"});
    let f0 = env.near_balance(env.fees.id()).await?;
    for m in ["on_sell_fee", "on_sell_fee_final"] {
        for who in [&u.owner, &stranger] {
            let r =
                who.call(&u.account, m).args_json(args.clone()).gas(Gas::from_tgas(100)).transact().await?;
            let e = format!("{:?}", r.into_result().err());
            assert!(e.contains(&format!("Method {m} is private")), "{m} from {}: {e}", who.id());
        }
        let s = format!("{:?}", u.device.call(&u.account, m).args_json(args.clone()).transact().await);
        assert!(s.contains("MethodNameMismatch"), "{m} from the device key: {}", &s[..s.len().min(300)]);
    }
    assert_eq!(env.near_balance(env.fees.id()).await?, f0, "no fee moved");
    Ok(())
}

// ---------------- WP0 outcome table (queue-contract, plan D1 / review M1) ----------------
//
// The account code under test is $NT_ACCOUNT_WASM (red runs: the 08cb2d148 build), else out/.
// A sell's op gas here: 150 (the FtTransferCall) + GAS_PER_ACTION 5 (lib.rs run, the op loop) +
// GAS_CALLBACK + GAS_PER_ACTION 5 (lib.rs run, the swap's callback); a sell that needs the fee hop
// needs GAS_FEE_HOP = 5 + GAS_SELL_FEE_CB (5 + 10 + GAS_CALLBACK + 2 x 5) + 10 more (lib.rs:94-101),
// and execute keeps GAS_OVERHEAD (ceiling::gas_overhead: 15 to 1.6.0, 19 on 1.7.0 WP5b Q-E): the least prepaid such a
// sell runs with (235 TGas at GAS_CALLBACK 10 and 15, 247 at 14 and 19, 263 at 22 and 19: CTO 25 Nov 13:38Z).
fn hop_sell_tgas() -> u64 {
    let cb = ceiling::gas_callback();
    // the hop: the entry's GAS_FEE_HOP (69 since C70-42 B2's on_sell_fee own term 12; 40 + GAS_CALLBACK before)
    150 + 5 + cb + 5 + ceiling::entry_tgas("GAS_FEE_HOP") + ceiling::gas_overhead()
}

fn build() -> Vec<u8> {
    std::env::var("NT_ACCOUNT_WASM")
        .map_or_else(|_| out("trading_account"), |p| std::fs::read(p).expect("NT_ACCOUNT_WASM"))
}

/// `execute` with `gas` prepaid (Env::exec always attaches 300 TGas).
async fn exec_gas(
    env: &Env,
    u: &User,
    ops: Value,
    id: &str,
    max_in: u128,
    gas: Gas,
) -> anyhow::Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    Ok(u.device
        .call(&u.account, "execute")
        .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(), "max_in_yocto": max_in.to_string()}))
        .gas(gas)
        .transact()
        .await?)
}

/// The automation (relayer) key with a 1 N weekly allowance.
async fn auto_key(env: &Env, u: &User) -> anyhow::Result<Account> {
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    Ok(Account::from_secret_key(u.account.clone(), sk, &env.worker))
}

/// Back to FREE liquid NEAR (the owner withdraws the rest).
async fn to_free(env: &Env, u: &User) -> anyhow::Result<()> {
    let l = liquid(env, &u.account).await?;
    if l > FREE {
        ok(u.owner
            .call(&u.account, "owner_withdraw")
            .args_json(json!({"token": null, "amount": (l - FREE).to_string(), "to": u.owner.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(50))
            .transact()
            .await?)?;
    }
    Ok(())
}

/// A stored MEME -> wNEAR sell of MEME_IN at `min`; the account then back at FREE.
async fn place_sell(env: &Env, u: &User, min: u128) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let id: u64 = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.meme.id(), "token_out": env.wrap.id(), "amount_in": MEME_IN.to_string(),
            "min_out": min.to_string(), "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?
    .json::<String>()?
    .parse()?;
    to_free(env, u).await?;
    Ok(id)
}

async fn fire_gas(
    auto: &Account,
    u: &User,
    id: u64,
    ops: Value,
    gas: Gas,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(auto
        .call(&u.account, "execute_order")
        .args_json(json!({"order_id": id.to_string(), "ops": ops, "revision": "0"}))
        .gas(gas)
        .transact()
        .await?)
}

/// What a refused sell leaves as it was: the MEME, the wNEAR, the fee recipient, the day's spend.
async fn untouched(env: &Env, u: &User) -> anyhow::Result<(u128, u128, u128, u128)> {
    Ok((
        env.ft_balance(env.meme.id(), &u.account).await?,
        env.ft_balance(env.wrap.id(), &u.account).await?,
        env.near_balance(env.fees.id()).await?,
        env.day_spent(u).await?,
    ))
}

async fn order_open(env: &Env, u: &User, id: u64) -> anyhow::Result<bool> {
    let o: Value = env
        .worker
        .view(&u.account, "get_order")
        .args_json(json!({"order_id": id.to_string()}))
        .await?
        .json()?;
    Ok(o.is_object() && o["pending"] == json!(false))
}

/// Gas short (M1, red at 08cb2d148): a low-native device sell whose fee needs the hop, signed with
/// prepaid gas that fits the sell but not the hop, is refused E_GAS before any promise: the MEME,
/// the fee recipient and the day's spend are as they were. 08cb2d148 sold it fee-free
/// (`fee_skipped` `no_hop`).
#[tokio::test]
async fn wp0_fee_hop_gas_short_is_refused() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "gs1", FREE).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let before = untouched(&env, &u).await?;
    let r = exec_gas(&env, &u, env.sell_ops(MEME_IN, min, true), "gs-1", fee(min) + 1, Gas::from_tgas(200))
        .await?;
    println!("logs: {:?}", r.logs());
    fails_with(&r, "E_GAS");
    assert_eq!(untouched(&env, &u).await?, before, "nothing moved");
    Ok(())
}

/// Gas short on the 24/7 fire (M1, red at 08cb2d148): the relayer fire of a stored sell from a
/// low-native account at 200 TGas is refused E_GAS; nothing moved and the order is still stored and
/// open. The same order then fires at 300 TGas and fills, the fee paid from the proceeds (the hop).
#[tokio::test]
async fn wp0_fee_hop_relayer_gas_short_keeps_the_order() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "gs2", FREE).await?;
    let auto = auto_key(&env, &u).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let id = place_sell(&env, &u, min).await?;
    let before = untouched(&env, &u).await?;
    let r = fire_gas(&auto, &u, id, env.sell_ops(MEME_IN, min, true), Gas::from_tgas(200)).await?;
    println!("logs: {:?}", r.logs());
    fails_with(&r, "E_GAS");
    assert_eq!(untouched(&env, &u).await?, before, "nothing moved");
    assert!(order_open(&env, &u, id).await?, "the order is still stored and open");
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = fire_gas(&auto, &u, id, env.sell_ops(MEME_IN, min, true), Gas::from_tgas(300)).await?;
    no_failures(&r);
    assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{:?}", r.logs());
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "fee paid");
    let calls = self_calls(&env, &r, &u.account, "wp0_hop_relayer_after_e_gas").await?;
    assert!(calls.iter().any(|m| m == "on_sell_fee"), "the hop ran: {calls:?}");
    Ok(())
}

/// Ceiling (M1, red at 08cb2d148): prepaid gas exactly at the hop sell's need (`hop_sell_tgas`) runs
/// the sell and the hop pays the fee; 1 gas less is E_GAS with nothing moved (08cb2d148: sold
/// fee-free).
#[tokio::test]
async fn wp0_fee_hop_gas_at_the_exact_need() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "gs3", FREE).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let need = Gas::from_tgas(hop_sell_tgas());
    let before = untouched(&env, &u).await?;
    let short = Gas::from_gas(need.as_gas() - 1);
    let r = exec_gas(&env, &u, env.sell_ops(MEME_IN, min, true), "gx-1", fee(min) + 1, short).await?;
    println!("logs: {:?}", r.logs());
    fails_with(&r, "E_GAS");
    assert_eq!(untouched(&env, &u).await?, before, "nothing moved");
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = exec_gas(&env, &u, env.sell_ops(MEME_IN, min, true), "gx-2", fee(min) + 1, need).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "fee paid");
    assert_eq!(settled_fee(&r), Some(fee(min)));
    let calls = self_calls(&env, &r, &u.account, "wp0_hop_exact_gas").await?;
    assert!(calls.iter().any(|m| m == "on_sell_fee"), "the hop ran: {calls:?}");
    assert_eq!(env.ft_balance(env.meme.id(), &u.account).await?, 0);
    Ok(())
}

/// Receipt failure (unchanged by this round: green at both): a low-native sell whose swap the real
/// Rhea refuses (min_out above its quote) pays no fee and never hops; the MEME is back in full and
/// the day's spend is as it was.
#[tokio::test]
async fn wp0_fee_hop_swap_fails_no_fee_tokens_back() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "rf1", FREE).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 2;
    let before = untouched(&env, &u).await?;
    let r = env.exec(&u.device, &u.account, env.sell_ops(MEME_IN, min, true), "rf-1", fee(min) + 1).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let rhea_failed = r.receipt_failures().iter().any(|f| f.executor_id == *env.rhea.id());
    assert!(rhea_failed, "the swap failed at Rhea: {:?}", r.receipt_failures());
    assert_eq!(settled_fee(&r), Some(0));
    let calls = self_calls(&env, &r, &u.account, "wp0_hop_swap_failed").await?;
    assert!(!calls.iter().any(|m| m.starts_with("on_sell_fee")), "no hop: {calls:?}");
    assert_eq!(untouched(&env, &u).await?, before, "MEME back, no fee, spend as it was");
    Ok(())
}

/// Partial fill (unchanged by this round: green at both): a device sell may swap less than it
/// transfers (Spend::AtMost, msg.rs spend); here the real Rhea swaps half of MEME_IN. What it did
/// not swap is back with the account, and the fee is at most 1% of the half's min_out, taken by
/// the hop.
#[tokio::test]
async fn wp0_fee_hop_partial_sell() -> anyhow::Result<()> {
    let env = Env::new().await?;
    // RESERVE fits, RESERVE + the half's fee (~0.47 N) does not
    let u = holder(&env, "pf1", 4 * NEAR / 10).await?;
    let half = MEME_IN / 2;
    let quote = env.expected_out(env.meme.id(), half, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let ops = json!([{"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.rhea.id(), "amount": MEME_IN.to_string(),
        "msg": env.rhea_msg(env.meme.id(), env.wrap.id(), half, min, true), "gas": (150 * TGAS).to_string()}}]);
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = env.exec(&u.device, &u.account, ops, "pf-1", fee(min) + 1).await?;
    no_failures(&r);
    let paid = env.near_balance(env.fees.id()).await? - f0;
    let calls = self_calls(&env, &r, &u.account, "wp0_hop_partial").await?;
    let settled = r.logs().iter().find(|l| l.contains("\"event\":\"settled\"")).cloned();
    println!("partial: paid {paid} (fee(min) {}), calls {calls:?}, settled {settled:?}", fee(min));
    assert_eq!(
        env.ft_balance(env.meme.id(), &u.account).await?,
        MEME_IN - half,
        "the unswapped half is back"
    );
    assert!(paid > 0 && paid <= fee(min), "fee {paid} <= 1% of the half's min_out");
    assert_eq!(settled_fee(&r), Some(paid));
    assert!(calls.iter().any(|m| m == "on_sell_fee"), "the hop ran: {calls:?}");
    Ok(())
}

/// Caller in 1.6.0 state (M1, red at 08cb2d148): an account made by the published 1.6.0 code, with
/// its automation key and a stored sell placed under 1.6.0, hops to the build under test; then the
/// low-native device sell and the relayer fire at 200 TGas are each refused E_GAS (nothing moved,
/// the order kept), and the order fires at 300 TGas with the fee paid by the hop.
#[tokio::test]
async fn wp0_fee_hop_on_a_1_6_0_account() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let u = holder(&env, "v16", FREE).await?;
    assert_eq!(env.config(&u.account).await?["version"], "1.6.0");
    let auto = auto_key(&env, &u).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let id = place_sell(&env, &u, min).await?;
    let hash = env.deploy_global(build()).await?;
    ok(u.owner
        .call(&u.account, "owner_upgrade")
        .args_json(json!({"code_hash": hash}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    to_free(&env, &u).await?;
    let before = untouched(&env, &u).await?;
    let ops = || env.sell_ops(MEME_IN, min, true);
    fails_with(&exec_gas(&env, &u, ops(), "v16-1", fee(min) + 1, Gas::from_tgas(200)).await?, "E_GAS");
    fails_with(&fire_gas(&auto, &u, id, ops(), Gas::from_tgas(200)).await?, "E_GAS");
    assert_eq!(untouched(&env, &u).await?, before, "nothing moved");
    assert!(order_open(&env, &u, id).await?, "the 1.6.0 order is still stored and open");
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = fire_gas(&auto, &u, id, ops(), Gas::from_tgas(300)).await?;
    no_failures(&r);
    assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{:?}", r.logs());
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "fee paid");
    let calls = self_calls(&env, &r, &u.account, "wp0_hop_v160").await?;
    assert!(calls.iter().any(|m| m == "on_sell_fee"), "the hop ran: {calls:?}");
    Ok(())
}

/// W25 (card queue-contract, layout §11.1 "the landing term per external-call sequence", CTO 26 Nov 17:53Z): a hop
/// sell's need (`ceiling::exec_tgas` + GAS_FEE_HOP: check_gas, lib.rs:1889-1898) and the device attach, need + 10
/// (packages/trade/src/fee-hop.ts:48 `hop = cap(gasBudget + hopTgas + marginTgas)`, gasBudget from ops.ts:917, called
/// from client.ts:6571 `executeGasOf`). One TGas below the need is E_GAS with nothing moved; at the attach the sell
/// lands, the hop unwraps the fee from the wNEAR proceeds (`on_sell_fee`, `on_sell_fee_final`) and pays it.
#[allow(clippy::too_many_arguments)]
async fn w25_hop_sell_lands(
    env: &Env,
    u: &User,
    ops: Value,
    min: u128,
    free: u128,
    deposits: u128,
    want: (u64, u64),
    name: &str,
) -> anyhow::Result<()> {
    let need = ceiling::exec_tgas(&ops) + ceiling::entry_tgas("GAS_FEE_HOP");
    let attach = need + 10;
    assert_eq!((need, attach), want, "{name}: need / attach at GAS_OVERHEAD 26");
    assert!(attach <= 500, "{name}: past the 300-500 band: {attach}");
    // the account buys its prepaid gas before `execute` runs, at 1e9 yocto a gas (0.001 N a TGas; measured,
    // venues_factory.rs `wp0_nira_setup_reserve_short`): the reserve check (lib.rs:1889-1893) sees the free NEAR less
    // it. Both fires must take the hop: RESERVE holds without the fee, not with it, also once the execute's gas refund
    // is back (W33: it lands before the settle, whose `fee_fits` sees the free NEAR then, at most `free`)
    let prepay = |tgas: u64| u128::from(tgas) * NEAR / 1_000;
    assert!(
        free >= RESERVE + deposits + prepay(attach),
        "{name}: premise, the reserve holds without the fee"
    );
    assert!(free < RESERVE + fee(min), "{name}: premise, not with the fee, even with the refund back: a hop");
    let max_in = fee(min) + 3 * STORAGE;
    let before = untouched(env, u).await?;
    let r = exec_gas(env, u, ops.clone(), "w25-short", max_in, Gas::from_tgas(need - 1)).await?;
    fails_with(&r, "E_GAS");
    assert_eq!(untouched(env, u).await?, before, "{name}: nothing moved below the need");
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = exec_gas(env, u, ops, "w25", max_in, Gas::from_tgas(attach)).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "{name}: fee paid");
    assert_eq!(settled_fee(&r), Some(fee(min)), "{name}");
    let calls = self_calls(env, &r, &u.account, name).await?;
    for m in ["on_swap_settled", "on_sell_fee", "on_sell_fee_final"] {
        assert!(calls.iter().any(|c| c == m), "{name}: {m} never ran: {calls:?}");
    }
    assert!(env.ft_balance(env.wrap.id(), &u.account).await? > before.1, "{name}: the proceeds arrived");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!(
        "CROSSING {name} (device) | need {need} | attached {attach} TGas | burnt {burnt:.3} TGas in all"
    );
    assert!(burnt < attach as f64, "{name}: burnt {burnt:.3} of {attach}");
    Ok(())
}

/// W25: a Rhea 200 sell (the op cap, packages/trade/src/ops.ts:895 `SWAP_GAS_CAP`; the own classic source declares
/// 150, ref-classic.ts:267-272, a router plan above 200 is sent as 200) with the fee hop and the output's
/// StorageDeposit: wrap.storage_deposit; meme.ft_transfer_call(rhea) → on_swap_settled + hop. Run 15 + 205 + 27 + 69
/// = 316, need 344, attach 354 (the hop 62 -> 69, C70-42 B2). Rides it: the same sell without the StorageDeposit
/// (329 / 339), and with a builder.
#[tokio::test]
async fn w25_rhea_200_sell_fee_hop_with_output_storage() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "w25r", FREE).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let ops = json!([{"StorageDeposit": {"token": env.wrap.id(), "amount": STORAGE.to_string()}},
        {"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.rhea.id(), "amount": MEME_IN.to_string(),
            "msg": env.rhea_msg(env.meme.id(), env.wrap.id(), MEME_IN, min, false), "gas": (200 * TGAS).to_string()}}]);
    let name = "w25_rhea_200_sell_fee_hop_with_output_storage";
    w25_hop_sell_lands(&env, &u, ops, min, FREE, STORAGE, (342, 352), name).await?;
    assert_eq!(env.ft_balance(env.meme.id(), &u.account).await?, 0);
    Ok(())
}

/// W25: a DCL 150 sell (packages/trade/src/dcl-paths.ts:24-28 DCL_GAS_BY_HOPS[3], the own source's largest; the op cap
/// 150) with the fee hop and 2 StorageDeposits: meme.storage_deposit, wrap.storage_deposit; meme.ft_transfer_call(dcl)
/// → on_swap_settled + hop. Run 2 x 15 + 155 + 27 + 69 = 281, need 309, attach 319 (the hop 62 -> 69, C70-42 B2). The real DCL code and its one
/// wNEAR/MEME pool (`Env::dcl_pool`; the gas declared is the 3-pool path's, the contract budgets what is declared).
/// The account keeps a free NEAR between the gas prepay (0.312 N at the attach) + the deposits + RESERVE and RESERVE +
/// the fee on the proceeds of 60 MEME. Not a client sequence (layout §11.1: mapRoute drops all three deposits and
/// unwraps the payout); W33 made its premise hold: the 40 MEME it sold were never the holder's (MEME_IN is 0.1 MEME:
/// "The account doesn't have enough balance"), and at their 0.35 N fee the refunded prepaid paid the fee, no hop.
#[tokio::test]
async fn w25_dcl_150_sell_fee_hop_with_2_storage_deposits() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let pid = env.dcl_pool().await?;
    let amount = 60 * NEAR;
    let q: Value = env
        .worker
        .view(env.dcl.id(), "quote")
        .args_json(json!({"pool_ids": [&pid], "input_token": env.meme.id(), "output_token": env.wrap.id(),
            "input_amount": amount.to_string()}))
        .await?
        .json()?;
    let quote: u128 = q["amount"].as_str().unwrap_or("0").parse()?;
    let min = quote * 99 / 100;
    let (prepay, deposits) = (312 * NEAR / 1_000, 2 * STORAGE);
    assert!(
        prepay + deposits < fee(min),
        "premise: the fee {} is past the prepaid and the deposits",
        fee(min)
    );
    let free = RESERVE + deposits + (prepay + fee(min)) / 2;
    let u = holder(&env, "w25d", free).await?;
    let free = liquid(&env, &u.account).await?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": u.account, "amount": amount.to_string()}))
        .transact()
        .await?)?;
    let msg = json!({"Swap": {"pool_ids": [&pid], "output_token": env.wrap.id(), "min_output_amount": min.to_string(),
        "skip_unwrap_near": true}})
    .to_string();
    let ops = json!([{"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": env.wrap.id(), "amount": STORAGE.to_string()}},
        {"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(), "amount": amount.to_string(),
            "msg": msg, "gas": (150 * TGAS).to_string()}}]);
    let name = "w25_dcl_150_sell_fee_hop_with_2_storage_deposits";
    w25_hop_sell_lands(&env, &u, ops, min, free, deposits, (307, 317), name).await?;
    assert_eq!(env.ft_balance(env.meme.id(), &u.account).await?, MEME_IN, "the sold MEME left");
    Ok(())
}

/// W31 (card queue-contract, layout §11.1, item 3): the Rhea 200 sell to NEAR as the client signs it. mapRoute sets
/// `skip_unwrap_near: false` on every Rhea / DCL sell to NEAR (packages/trade/src/ops.ts:695-696, `unwrapNearOut` at
/// client.ts:3786), so Rhea pays native NEAR and the hop is the native one: meme.ft_transfer_call(rhea) →
/// on_swap_settled → wrap.ft_balance_of → on_sell_fee (W25's rows above sign the wNEAR form). No client sell to NEAR
/// carries the output's StorageDeposit (wNEAR's is dropped, ops.ts:596; outputStorageMin returns none for it, :549) or
/// the input's (a held input reads registered, client.ts:2500, and mapRoute drops it, ops.ts:598); the one deposit
/// mapRoute keeps on a Rhea sell is an allowlisted DEX's that the route carries (ops.ts:805 `targets` holds every
/// venue; client.ts:2452-2456 never reads Rhea classic's registration): v2.ref-finance.near.storage_deposit; the
/// recorded router sells carry none (packages/trade/fixtures/router/contract_rhea_sell.json, live_sell_blackdragon.json).
/// Run 15 + 205 + 27 + 69 = 316, need 344, attach 354 (fee-hop.ts:48; the hop 62 -> 69, C70-42 B2). Rides it: the
/// client's plain native hop sell (329 / 339) and with a builder (its 1 rides the margin).
#[tokio::test]
async fn w31_rhea_200_sell_native_fee_hop_with_rhea_storage() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "w31r", FREE).await?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    // MAX_STORAGE_DEPOSIT (policy.rs:24): Rhea's registration_only keeps its minimum and refunds the rest
    let deposit = 10 * STORAGE;
    let ops = json!([{"StorageDeposit": {"token": env.rhea.id(), "amount": deposit.to_string()}},
        {"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.rhea.id(), "amount": MEME_IN.to_string(),
            "msg": env.rhea_msg(env.meme.id(), env.wrap.id(), MEME_IN, min, true), "gas": (200 * TGAS).to_string()}}]);
    let name = "w31_rhea_200_sell_native_fee_hop_with_rhea_storage";
    let need = ceiling::exec_tgas(&ops) + ceiling::entry_tgas("GAS_FEE_HOP");
    let attach = need + 10;
    assert_eq!((need, attach), (342, 352), "{name}: need / attach at GAS_OVERHEAD 26");
    let prepay = |tgas: u64| u128::from(tgas) * NEAR / 1_000;
    assert!(FREE >= RESERVE + deposit + prepay(attach), "{name}: premise, the reserve holds without the fee");
    assert!(
        FREE < RESERVE + deposit + prepay(need - 1) + fee(min),
        "{name}: premise, not with the fee: a hop"
    );
    let max_in = fee(min) + deposit;
    let before = untouched(&env, &u).await?;
    let r = exec_gas(&env, &u, ops.clone(), "w31-short", max_in, Gas::from_tgas(need - 1)).await?;
    fails_with(&r, "E_GAS");
    assert_eq!(untouched(&env, &u).await?, before, "{name}: nothing moved below the need");
    let (f0, l0) = (env.near_balance(env.fees.id()).await?, liquid(&env, &u.account).await?);
    let r = exec_gas(&env, &u, ops, "w31", max_in, Gas::from_tgas(attach)).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "{name}: fee paid");
    assert_eq!(settled_fee(&r), Some(fee(min)), "{name}");
    let calls = self_calls(&env, &r, &u.account, name).await?;
    for m in ["on_swap_settled", "on_sell_fee"] {
        assert!(calls.iter().any(|c| c == m), "{name}: {m} never ran: {calls:?}");
    }
    assert_eq!(env.ft_balance(env.meme.id(), &u.account).await?, 0, "{name}: the MEME sold");
    assert_eq!(env.ft_balance(env.wrap.id(), &u.account).await?, 0, "{name}: Rhea paid native NEAR");
    let l1 = liquid(&env, &u.account).await?;
    assert!(l1 + fee(min) + deposit >= l0 + min - NEAR / 100, "{name}: the proceeds arrived: {l0} -> {l1}");
    let reg: Value = env
        .worker
        .view(env.rhea.id(), "storage_balance_of")
        .args_json(json!({"account_id": u.account}))
        .await?
        .json()?;
    assert!(!reg.is_null(), "{name}: registered on Rhea");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!(
        "CROSSING {name} (device) | need {need} | attached {attach} TGas | burnt {burnt:.3} TGas in all"
    );
    assert!(burnt < attach as f64, "{name}: burnt {burnt:.3} of {attach}");
    Ok(())
}
