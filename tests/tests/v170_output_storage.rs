//! C70-85 (queue-contract, TA 1.7.0): a relayer fire whose order pays out a token other than wNEAR, and any execute
//! holding a Chain (Q and its non-wNEAR final output), carries a StorageDeposit of that output or is refused
//! `E_OUTPUT_STORAGE` before any promise. Why: tests/dcl.rs `dcl_buy_output_unregistered_measured` (the REAL DCL 2.4.2
//! wasm parks an unregistered account's output in its owner-only lostfound and still charges the fee). The required
//! deposits (at most 2) don't count toward MAX_OPS (4), so each venue's largest fire still fits:
//! - `relayer_dcl_buy_without_output_deposit_refused`: the measured shape as a relayer fire of a stored order. Red on
//!   9c152d720 (NT_ACCOUNT_WASM = its wasm): accepted, the output parked in DCL's lostfound; green: refused, nothing
//!   sent, balances unchanged; then the same fire with the deposit fills.
//! - `largest_fire_*`: Rhea classic, DCL, Plach (mocks/mock-plach), Shards (the real EzdS template), a curve (a Nearrr
//!   pad, mocks/mock-venue) and a Chain (NEAR -> MEME on Rhea classic -> X on the mock Plach), each with the most ops it
//!   can carry plus its required deposit(s); each settles; the gas burnt is printed (`LARGEST <venue>`).
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};

fn events(r: &ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

/// The automation key (allowance 1 N), co-signing off; the relayer as an Account.
async fn relayer(env: &Env, u: &User) -> anyhow::Result<Account> {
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

async fn place(env: &Env, u: &User, args: Value) -> anyhow::Result<u64> {
    let mut args = args;
    args["trigger_meta"] = json!("{}");
    args["expires_at_ns"] = json!((env.now_ns().await? + 3_600_000_000_000).to_string());
    let r = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(args)
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    Ok(r.json::<String>()?.parse()?)
}

async fn fire(by: &Account, u: &User, order: u64, ops: &Value) -> anyhow::Result<ExecutionFinalResult> {
    fire_at(by, u, order, ops, 300).await
}

/// `fire` at `tgas` (a 1.7.0 Chain past 1.6.0's 300: GAS_CALLBACK 22 and overhead 86, CTO 25 Nov 13:38Z).
async fn fire_at(
    by: &Account,
    u: &User,
    order: u64,
    ops: &Value,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(by
        .call(&u.account, "execute_order")
        .args_json(json!({"order_id": order.to_string(), "ops": ops, "revision": "0"}))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn mint(t: &AccountId, root: &Account, to: &AccountId, amount: u128) -> anyhow::Result<()> {
    ok(root
        .call(t, "mint")
        .args_json(json!({"account_id": to, "amount": amount.to_string()}))
        .transact()
        .await?)
}

async fn registered(env: &Env, t: &AccountId, who: &AccountId) -> anyhow::Result<bool> {
    let v: Value =
        env.worker.view(t, "storage_balance_of").args_json(json!({"account_id": who})).await?.json()?;
    Ok(!v.is_null())
}

fn sd(t: &AccountId, amount: u128) -> Value {
    json!({"StorageDeposit": {"token": t, "amount": amount.to_string()}})
}

fn nd(amount: u128) -> Value {
    json!({"NearDeposit": {"amount": amount.to_string()}})
}

/// A fire that settled with a fill: success, no failed receipt, `order_filled`; prints its gas.
fn filled(what: &str, ops: &Value, r: &ExecutionFinalResult) {
    assert!(r.is_success(), "{what}: {:?}", r.failures());
    assert!(r.receipt_failures().is_empty(), "{what}: {:?} {:?}", r.receipt_failures(), r.logs());
    assert_eq!(events(r, "order_filled").len(), 1, "{what}: {:?}", r.logs());
    let n = ops.as_array().map_or(0, Vec::len);
    let per: Vec<String> = r
        .receipt_outcomes()
        .iter()
        .map(|o| format!("{} {:.2}", o.executor_id, o.gas_burnt.as_gas() as f64 / 1e12))
        .collect();
    println!(
        "LARGEST {what}: {n} ops, {:.2} TGas burnt in all (tx {:.2}); receipts: {}",
        r.total_gas_burnt.as_gas() as f64 / 1e12,
        r.outcome().gas_burnt.as_gas() as f64 / 1e12,
        per.join(", ")
    );
}

async fn dcl_view(env: &Env, m: &str, args: Value) -> anyhow::Result<Value> {
    Ok(env.worker.view(env.dcl.id(), m).args_json(args).await?.json()?)
}

/// The dcl.rs `dcl_buy_output_unregistered_measured` shape (a wNEAR -> MEME buy on the real DCL 2.4.2, the account
/// not registered on MEME) fired by the relayer for a stored order, with no StorageDeposit of MEME. Red on 9c152d720:
/// accepted; DCL parks the output in its lostfound and the fee is charged. Green: `E_OUTPUT_STORAGE`, no receipt
/// beyond the account's own, wNEAR, MEME, the fee recipient, the day's spend and DCL's lostfound unchanged, NEAR down
/// by the transaction's gas only, the order not Pending. The same fire with the deposit then fills.
#[tokio::test]
async fn relayer_dcl_buy_without_output_deposit_refused() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let pid = env.dcl_pool().await?;
    let u = env.user("osd", 5 * NEAR, (NEAR, 3 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let (acc, dcl, meme, wrap) = (&u.account, env.dcl.id(), env.meme.id(), env.wrap.id());
    let amt = NEAR / 2;
    let o = place(
        &env,
        &u,
        json!({"token_in": wrap, "token_out": meme, "amount_in": amt.to_string(), "min_out": "1",
        "dexes": [dcl]}),
    )
    .await?;
    assert!(!registered(&env, meme, acc).await?, "the account is not registered on the output token");
    let snap = || async {
        anyhow::Ok((
            env.near_balance(acc).await?,
            env.ft_balance(wrap, acc).await?,
            env.ft_balance(meme, acc).await?,
            env.near_balance(env.fees.id()).await?,
            env.day_spent(&u).await?,
            dcl_view(&env, "list_lostfound", json!({})).await?,
        ))
    };
    let (n0, w0, m0, f0, d0, l0) = snap().await?;
    let ops = env.dcl_buy_ops(&pid, amt, 1, false);
    let r = fire(&auto, &u, o, &ops).await?;
    let (n1, w1, m1, f1, d1, l1) = snap().await?;
    println!(
        "FIRE without the output deposit: success {} failures {:?}\n  logs {:?}\n  executors {:?}\n  NEAR {n0} -> {n1}, \
         wNEAR {w0} -> {w1}, MEME {m0} -> {m1}, fees +{}, day {d0} -> {d1}, DCL lostfound {l0} -> {l1}",
        r.is_success(),
        r.failures(),
        r.logs(),
        r.receipt_outcomes().iter().map(|o| o.executor_id.to_string()).collect::<Vec<_>>(),
        f1.saturating_sub(f0),
    );
    fails_with(&r, "E_OUTPUT_STORAGE");
    assert!(r.receipt_outcomes().iter().all(|o| &o.executor_id == acc), "nothing sent");
    assert_eq!((w1, m1, f1, d1, l1.clone()), (w0, m0, f0, d0, l0.clone()), "balances unchanged");
    // the account's own key signed: it pays the transaction's gas only. The 300 TGas prepay is bought up front
    // (the drop to n1); the unused part comes back as a refund receipt, so 5 blocks later it is down 0.03 N at most
    // (here it is up: the earlier transactions' refunds land in the same window)
    env.worker.fast_forward(5).await?;
    let n2 = env.near_balance(acc).await?;
    println!("NEAR after the refusal: {n0} -> {n1}, 5 blocks later {n2}");
    assert!(n0.saturating_sub(n2) <= 3 * 10u128.pow(22), "NEAR {n0} -> {n2}");
    let ord: Value =
        env.worker.view(acc, "get_order").args_json(json!({"order_id": o.to_string()})).await?.json()?;
    assert_eq!(ord["pending"], json!(false), "the order is untouched: {ord}");
    // with the output's deposit the same fire fills, the output on the account
    let ops = env.dcl_buy_ops(&pid, amt, 1, true);
    let r = fire(&auto, &u, o, &ops).await?;
    filled("DCL (the measured shape + its output deposit)", &ops, &r);
    assert!(env.ft_balance(meme, acc).await? > 0, "MEME delivered");
    assert_eq!(dcl_view(&env, "list_lostfound", json!({})).await?, l0, "nothing parked");
    Ok(())
}

/// Rhea classic and DCL, a relayer buy order's largest fire: the output's deposit + 4 counted ops (NearDeposit x2,
/// StorageDeposit wNEAR, the swap), 5 ops.
#[tokio::test]
async fn largest_fire_rhea_classic_and_dcl() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let pid = env.dcl_pool().await?;
    let u = env.user("lgr", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    let amt = NEAR / 10;
    for (what, dex, swap) in [
        (
            "Rhea classic",
            env.rhea.id().clone(),
            json!({"FtTransferCall": {"token": wrap, "receiver_id": env.rhea.id(), "amount": amt.to_string(),
                "msg": env.rhea_msg(&wrap, &meme, amt, 1, false), "gas": (150 * TGAS).to_string()}}),
        ),
        (
            "DCL",
            env.dcl.id().clone(),
            json!({"FtTransferCall": {"token": wrap, "receiver_id": env.dcl.id(), "amount": amt.to_string(),
                "msg": json!({"Swap": {"pool_ids": [pid], "output_token": meme, "min_output_amount": "1",
                    "skip_unwrap_near": true}}).to_string(), "gas": (100 * TGAS).to_string()}}),
        ),
    ] {
        let o = place(
            &env,
            &u,
            json!({"token_in": wrap, "token_out": meme, "amount_in": amt.to_string(),
            "min_out": "1", "dexes": [dex]}),
        )
        .await?;
        let m0 = env.ft_balance(&meme, &u.account).await?;
        // past 4 counted ops: refused as today
        let five = json!([
            sd(&meme, STORAGE),
            nd(amt / 2),
            nd(amt / 2),
            sd(&wrap, STORAGE),
            sd(&wrap, STORAGE),
            swap
        ]);
        fails_with(&fire(&auto, &u, o, &five).await?, "E_GAS");
        let ops = json!([sd(&meme, STORAGE), nd(amt / 2), nd(amt / 2), sd(&wrap, STORAGE), swap]);
        let r = fire(&auto, &u, o, &ops).await?;
        filled(what, &ops, &r);
        assert!(env.ft_balance(&meme, &u.account).await? > m0, "{what}: MEME delivered");
    }
    Ok(())
}

/// The mock Plach at env.plach (mocks/mock-plach): `rate` of `ain -> aout`, holding 1,000 N of `pay`.
async fn plach(env: &Env, rate: (&str, &str), pay: &AccountId) -> anyhow::Result<Contract> {
    ok(env.root.transfer_near(env.plach.id(), NearToken::from_near(3)).await?)?;
    let p = env.plach.deploy(&out("mock_plach")).await?.into_result()?;
    ok(p.call("new").transact().await?)?;
    ok(p.call("set_rate")
        .args_json(json!({"asset_in": rate.0, "asset_out": rate.1, "out": "2", "per": "1"}))
        .transact()
        .await?)?;
    mint(pay, &env.root, p.id(), 1_000 * NEAR).await?;
    Ok(p)
}

/// Plach (the mock): a relayer wNEAR -> MEME order through `wrap.ft_transfer_call` to Plach; the largest fire is the
/// output's deposit + NearDeposit, PlachRegisterAssets (near, wNEAR, MEME), StorageDeposit wNEAR and the swap, 5 ops.
#[tokio::test]
async fn largest_fire_plach() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    let (wa, ma) = (format!("nep141:{wrap}"), format!("nep141:{meme}"));
    let p = plach(&env, (&wa, &ma), &meme).await?;
    ok(env
        .root
        .call(&wrap, "storage_deposit")
        .args_json(json!({"account_id": p.id()}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    let u = env.user("lgp", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let amt = NEAR / 10;
    let o = place(
        &env,
        &u,
        json!({"token_in": wrap, "token_out": meme, "amount_in": amt.to_string(), "min_out": "1",
        "dexes": [p.id()]}),
    )
    .await?;
    let msg = json!({"operations": [
        {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "8wAAAA==", "asset_in": wa, "asset_out": ma,
            "amount": {"Amount": {"ExactIn": amt.to_string()}}, "constraint": "1"}},
        {"Withdraw": {"asset_id": ma, "amount": {"Full": {"at_least": "1"}}, "to": null, "rescue_address": null}}]});
    let swap = json!({"FtTransferCall": {"token": wrap, "receiver_id": p.id(), "amount": amt.to_string(),
        "msg": msg.to_string(), "gas": (85 * TGAS).to_string()}});
    let reg = json!({"PlachRegisterAssets": {"dex": p.id(), "asset_ids": ["near", wa, ma]}});
    let ops = json!([sd(&meme, STORAGE), nd(amt), reg, sd(&wrap, STORAGE), swap]);
    let r = fire(&auto, &u, o, &ops).await?;
    filled("Plach", &ops, &r);
    assert_eq!(env.ft_balance(&meme, &u.account).await?, 2 * amt, "MEME delivered at the mock's rate");
    Ok(())
}

/// Shards (the real v2.5 EzdS template): a relayer buy order; the largest fire is the token's deposit + NearDeposit
/// x2, StorageDeposit wNEAR and the ShardsBuy, 5 ops.
#[tokio::test]
async fn largest_fire_shards() -> anyhow::Result<()> {
    let env = Env::new_shards().await?;
    let factory = shards_factory(&env.worker).await?;
    let tok =
        shards_token(&env, &factory, "l000001.factory.shardsmarket.near", "v0_2_0_EzdS", (100, 200)).await?;
    let tok = tok.id().clone();
    let wrap = env.wrap.id().clone();
    let u = env.user("lgs", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let amt = NEAR / 10;
    let q: Value =
        env.worker.view(&tok, "quote_buy").args_json(json!({"amount_in": amt.to_string()})).await?.json()?;
    let out: u128 = q["amount_out"].as_str().unwrap().parse()?;
    let o = place(
        &env,
        &u,
        json!({"token_in": wrap, "token_out": tok, "amount_in": amt.to_string(),
        "min_out": (out / 2).to_string(), "dexes": [tok]}),
    )
    .await?;
    let buy = json!({"ShardsBuy": {"token": tok, "amount": amt.to_string(), "min_out": out.to_string(),
        "gas": (100 * TGAS).to_string()}});
    fails_with(&fire(&auto, &u, o, &json!([nd(amt), buy])).await?, "E_OUTPUT_STORAGE");
    let ops = json!([sd(&tok, SHARDS_STORAGE), nd(amt / 2), nd(amt / 2), sd(&wrap, STORAGE), buy]);
    let r = fire(&auto, &u, o, &ops).await?;
    filled("Shards", &ops, &r);
    assert_eq!(env.ft_balance(&tok, &u.account).await?, out, "the token delivered");
    Ok(())
}

/// A curve (a Nearrr pad, mocks/mock-venue at nearrr.test.near, its token tok.nearrr.test.near): a relayer buy
/// order; the largest fire is the token's deposit + the CurveBuy at the curve's fixed 250 TGas (2 ops: nothing else
/// fits 300 TGas beside it).
#[tokio::test]
async fn largest_fire_curve() -> anyhow::Result<()> {
    let env = Env::new_with_dexes(
        None,
        None,
        vec![json!({"id": "nearrr.test.near", "kind": {"FactoryCurve": "Nearrr"}})],
    )
    .await?;
    let pad_acc = env
        .root
        .create_subaccount("nearrr")
        .initial_balance(NearToken::from_near(12))
        .transact()
        .await?
        .into_result()?;
    let pad = pad_acc.deploy(&out("mock_venue")).await?.into_result()?;
    ok(pad.call("new").transact().await?)?;
    let tok_acc = pad_acc
        .create_subaccount("tok")
        .initial_balance(NearToken::from_near(4))
        .transact()
        .await?
        .into_result()?;
    let tok = tok_acc.deploy(&out("mock_venue")).await?.into_result()?;
    ok(tok.call("new").transact().await?)?;
    // a mainnet Nearrr token answers `tax_state` (bean-ilgt.nearrr-fun.near, read 6 Nov: Standard, 0 bps); the
    // view rides in the batch with the output's registration, so a failing view would revert it
    let state = r#"{"mode":"Standard","buy_tax_bps":0,"sell_tax_bps":0,"platform_share_bps":0}"#;
    ok(tok.call("set_tax_state").args_json(json!({"state": state})).transact().await?)?;
    let tok = tok.id().clone();
    mint(&tok, &env.root, pad.id(), 10u128.pow(30)).await?;
    let wrap = env.wrap.id().clone();
    let u = env.user("lgc", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let (amt, min) = (NEAR / 10, 1_000_000u128);
    ok(pad
        .call("set")
        .args_json(
            json!({"mode": "transfer", "out": tok, "pay": min.to_string(), "unused": "0", "refund": "0"}),
        )
        .transact()
        .await?)?;
    let o = place(
        &env,
        &u,
        json!({"token_in": wrap, "token_out": tok, "amount_in": amt.to_string(),
        "min_out": min.to_string(), "dexes": [pad.id()]}),
    )
    .await?;
    // a curve's gas floor is its ceiling, 250 TGas (platform/model.rs gas_bounds); a Nearrr buy's plan holds 235 of
    // it. W24: with the deposit its run, 282, is past 300 - GAS_OVERHEAD 28, so the relayer attaches the executor's
    // sizing (`ceiling::fire_tgas`, which prices the declared 250); without the deposit the output check refuses first
    let buy = json!({"CurveBuy": {"venue": pad.id(), "market": tok, "amount": amt.to_string(),
        "min_out": min.to_string(), "gas": (250 * TGAS).to_string()}});
    fails_with(&fire(&auto, &u, o, &json!([buy])).await?, "E_OUTPUT_STORAGE");
    let ops = json!([sd(&tok, STORAGE), buy]);
    let r = fire_at(&auto, &u, o, &ops, ceiling::fire_tgas(&ops, false)).await?;
    filled("curve (Nearrr pad, CurveBuy at its 250 TGas)", &ops, &r);
    assert_eq!(env.ft_balance(&tok, &u.account).await?, min, "the token delivered");
    Ok(())
}

/// A Chain order (wNEAR -> MEME on Rhea classic -> X on the mock Plach as a typed `PlachSwap` leg 2) fired by the
/// relayer: NearDeposit + PlachRegisterAssets + StorageDeposit wNEAR (4 counted with the Chain) + StorageDeposit Q
/// (MEME) + StorageDeposit X, 6 ops; without Q's or X's deposit `E_OUTPUT_STORAGE`. The output X is delivered.
#[tokio::test]
async fn largest_fire_chain() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (meme, wrap, rhea) = (env.meme.id().clone(), env.wrap.id().clone(), env.rhea.id().clone());
    let x_acc = sub(&env.root, "xtok", 10 * NEAR).await?;
    let x = x_acc.deploy(&out("mock_ft")).await?.into_result()?;
    ok(x.call("new").transact().await?)?;
    let x = x.id().clone();
    let (ma, xa) = (format!("nep141:{meme}"), format!("nep141:{x}"));
    let p = plach(&env, (&ma, &xa), &x).await?;
    mint(&meme, &env.root, p.id(), 0).await?;
    let u = env.user("lgch", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let amt = NEAR / 10;
    let mid = env.expected_out(&wrap, amt, &meme).await?;
    let (min_mid, max_mid) = (mid * 99 / 100, mid * 101 / 100);
    let o = place(
        &env,
        &u,
        json!({"token_in": wrap, "token_out": x, "amount_in": amt.to_string(), "min_out": "1",
        "dexes": [rhea, p.id()], "via": {"q": meme, "leg1_dex": rhea, "leg2_dex": p.id(),
        "min_mid": min_mid.to_string(), "max_mid": max_mid.to_string()}}),
    )
    .await?;
    let chain = json!({"Chain": {
        "leg1": {"FtTransferCall": {"token": wrap, "receiver_id": rhea, "amount": amt.to_string(),
            "msg": env.rhea_msg(&wrap, &meme, amt, min_mid, false), "gas": (80 * TGAS).to_string()}},
        "leg2": {"PlachSwap": {"dex": p.id(), "swaps": [{"dex_id": "slimedragon.near/xyk", "message": "8wAAAA==",
            "asset_in": ma, "asset_out": xa}], "min_out": "1", "gas": (55 * TGAS).to_string()}},
        "q": meme, "min_mid": min_mid.to_string(), "max_mid": max_mid.to_string(), "min_final": "1"}});
    let reg = json!({"PlachRegisterAssets": {"dex": p.id(), "asset_ids": ["near", ma, xa]}});
    for (what, ops) in [
        ("no Q", json!([nd(amt), reg, sd(&wrap, STORAGE), sd(&x, STORAGE), chain])),
        ("no output", json!([nd(amt), reg, sd(&wrap, STORAGE), sd(&meme, STORAGE), chain])),
    ] {
        let r = fire(&auto, &u, o, &ops).await?;
        assert!(!r.is_success(), "{what}");
        fails_with(&r, "E_OUTPUT_STORAGE");
    }
    let ops = json!([nd(amt), reg, sd(&wrap, STORAGE), sd(&meme, STORAGE), sd(&x, STORAGE), chain]);
    // the 1.7.0 clients' Chain attach (`chain_tgas_170()`, read from ta-chain-gas.json): this fire needs above 300
    let r = fire_at(&auto, &u, o, &ops, chain_tgas_170()).await?;
    filled("Chain (Rhea classic -> mock Plach leg 2)", &ops, &r);
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    let got = env.ft_balance(&x, &u.account).await?;
    assert!(got >= 2 * min_mid, "X delivered: {got}");
    Ok(())
}

// ---------------- W25: the landing term per external-call sequence (layout §11.1, CTO 26 Nov 17:53Z) ----------------
// Each row: E_GAS at the need - 1 with nothing moved, lands at the attach the real client sends, burnt printed.
// Plach's gas: the mock's code is unmeasured, so the client declares the ceiling, min(room, 265)
// (packages/trade/src/ops.ts:883-886); a device attaches gasBudget (ops.ts:917) + executeMargin 38
// (packages/trade/src/fee-hop.ts:40, client.ts:6571 `executeGasOf`); the executor a gated fire's budget + the max gate
// 49 + 38 (services/executor/src/executor.ts:4639, tax.ts:36 gateExtraTgas = gateExtraMax, CTO ruling B, W27;
// `ceiling::fire_tgas(ops, true)`).

/// A Plach `{"operations": [SwapSimple ain -> aout, ExactIn amt, constraint min; Withdraw aout at_least min]}` (the
/// mock runs it, mocks/mock-plach), with `referrer` for a deposit_near (msg.rs parse_plach_near).
fn w25_plach_msg(ain: &str, aout: &str, amt: u128, min: u128, referrer: Option<&AccountId>) -> String {
    let mut m = json!({"operations": [
        {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "8wAAAA==", "asset_in": ain, "asset_out": aout,
            "amount": {"Amount": {"ExactIn": amt.to_string()}}, "constraint": min.to_string()}},
        {"Withdraw": {"asset_id": aout, "amount": {"Full": {"at_least": min.to_string()}}, "to": null,
            "rescue_address": null}}]});
    if let Some(r) = referrer {
        m["referrer"] = json!(r);
    }
    m.to_string()
}

/// The methods `acc` ran in `r` (signed by `signer`), in order: every action of each receipt (`ceiling::methods_on`).
async fn w25_methods(
    env: &Env,
    r: &ExecutionFinalResult,
    signer: &AccountId,
    acc: &AccountId,
) -> anyhow::Result<Vec<String>> {
    ceiling::methods_on(&env.worker, r, signer, acc).await
}

/// The gate's view gas (TGas) in `r`: the prepaid of the output token's `tax_state` call (20 once the template synced
/// at view gas 20, `w25_taxed_at_view_20`; 5 on the compiled list, GAS_TAX_VIEW).
async fn w25_view_gas(
    env: &Env,
    r: &ExecutionFinalResult,
    signer: &AccountId,
    tok: &AccountId,
) -> anyhow::Result<f64> {
    let c = ceiling::calls_on(&env.worker, r, signer, tok).await?;
    Ok(c.iter()
        .find(|c| c.method == "tax_state")
        .map(|c| c.prepaid)
        .unwrap_or_else(|| panic!("no tax_state: {r:?}")))
}

fn w25_crossing(what: &str, need: u64, attach: u64, r: &ExecutionFinalResult) {
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!("CROSSING {what} | need {need} | attached {attach} TGas | burnt {burnt:.3} TGas in all");
    assert!(burnt < attach as f64, "{what}: burnt {burnt:.3} of {attach}");
}

/// W25: a Nearrr-template token (mocks/mock-venue at w25t.nearrr-fun.near, `tax_state` Standard: a 50 bps buy tax,
/// venues/factory.rs NEARRR_STANDARD_TAX_BPS) and the Nearrr template at view gas 20 (TAX_VIEW_GAS_MAX,
/// platform/model.rs:492) on `u`: the platform publishes it (`pages::publish`, the mock factory) and a paid sync reads it;
/// the real factory back after. At view gas 20 the contract's gate is 20 + GAS_TAX_GATE_CB 19 + 2 x 5 = 49 (venues/tax.rs
/// `gate_extra`), what the executor sizes every gated fire at: the need and the attach meet there.
async fn w25_taxed_at_view_20(env: &Env, u: &User) -> anyhow::Result<AccountId> {
    let tok = install_code(&env.worker, "w25t.nearrr-fun.near", &out("mock_venue")).await?;
    ok(tok.call("new").transact().await?)?;
    let state = r#"{"mode":"Standard","buy_tax_bps":0,"sell_tax_bps":0,"platform_share_bps":0}"#;
    ok(tok.call("set_tax_state").args_json(json!({"state": state})).transact().await?)?;
    let taxed = json!({"taxed": [{"suffix": "nearrr-fun.near", "kind": "Nearrr", "view_gas_tgas": 20}]});
    pages::publish(&env.worker, env.factory.as_account(), 1, &pages::pages_of(&taxed, 1), &json!([]), &[])
        .await?;
    let s = sub(&env.root, "w25sync", 10 * NEAR).await?;
    ok(s.call(&u.account, "sync_platform_config")
        .deposit(NearToken::from_near(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?)?;
    env.factory.as_account().deploy(&out("factory")).await?.into_result()?;
    Ok(tok.id().clone())
}

/// W25: a Plach 265 ft_transfer_call (device; + builder rides it), both sequences: the buy wrap.ft_transfer_call(plach)
/// → on_swap_settled, and the sell meme.ft_transfer_call(plach) → on_swap_settled (v170_gas_fit's "Plach ft_transfer_call
/// at 265", trading-account/src/tests/v170_gas_fit.rs:157-163, on a rich account: no fee hop). Run 270 + 27 = 297,
/// need 325, attach 335.
async fn w25_plach_ftc(sell: bool) -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    let (wa, ma) = (format!("nep141:{wrap}"), format!("nep141:{meme}"));
    let u = env.user(if sell { "w25ps" } else { "w25p" }, 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let amt = NEAR / 10;
    let min = 2 * amt * 99 / 100;
    let (tin, tout) = if sell { (&meme, &wrap) } else { (&wrap, &meme) };
    let p = if sell {
        // the mock pays wNEAR out of its own: it wraps 1 N (near_deposit registers it out of the deposit)
        let p = plach(&env, (&ma, &wa), &meme).await?;
        ok(p.as_account()
            .call(&wrap, "near_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_yoctonear(NEAR + STORAGE))
            .transact()
            .await?)?;
        mint(&meme, &env.root, &u.account, amt).await?;
        p
    } else {
        let p = plach(&env, (&wa, &ma), &meme).await?;
        ok(env
            .root
            .call(&wrap, "storage_deposit")
            .args_json(json!({"account_id": p.id()}))
            .deposit(NearToken::from_yoctonear(STORAGE))
            .transact()
            .await?)?;
        ok(env.exec(&u.device, &u.account, json!([nd(amt)]), "wrap", amt).await?)?;
        mint(&meme, &env.root, &u.account, 0).await?;
        p
    };
    let (ain, aout) = if sell { (&ma, &wa) } else { (&wa, &ma) };
    let ops = json!([{"FtTransferCall": {"token": tin, "receiver_id": p.id(), "amount": amt.to_string(),
        "msg": w25_plach_msg(ain, aout, amt, min, None), "gas": (265 * TGAS).to_string()}}]);
    let (need, attach) = (ceiling::exec_tgas(&ops), ceiling::client_tgas(&ops));
    assert_eq!((need, attach), (323, 333), "need / attach at GAS_OVERHEAD 26");
    let exp = env.now_ns().await? + 60_000_000_000;
    let max_in = if sell { fee(min) + 1 } else { amt + fee(amt) };
    let r = env.exec_tgas(&u.device, &u.account, ops.clone(), "w25-short", max_in, exp, need - 1).await?;
    fails_with(&r, "E_GAS");
    assert_eq!(
        (env.ft_balance(tin, &u.account).await?, env.ft_balance(tout, &u.account).await?),
        (amt, 0),
        "nothing moved below the need"
    );
    let r = okr(env.exec_tgas(&u.device, &u.account, ops, "w25", max_in, exp, attach).await?)?;
    assert_eq!(env.ft_balance(tin, &u.account).await?, 0, "the input sent");
    assert!(env.ft_balance(tout, &u.account).await? >= min, "the output delivered at the mock's rate");
    let own = w25_methods(&env, &r, &u.account, &u.account).await?;
    assert!(own.iter().any(|m| m == "on_swap_settled"), "{own:?}");
    let at_in = w25_methods(&env, &r, &u.account, tin).await?;
    assert!(at_in.iter().any(|m| m == "ft_transfer_call"), "{tin}.ft_transfer_call never ran: {at_in:?}");
    let side = if sell { "sell meme.ft_transfer_call" } else { "buy wrap.ft_transfer_call" };
    w25_crossing(&format!("w25 Plach 265 {side} (device)"), need, attach, &r);
    Ok(())
}

#[tokio::test]
async fn w25_plach_265_ft_transfer_call() -> anyhow::Result<()> {
    w25_plach_ftc(false).await
}

#[tokio::test]
async fn w25_plach_265_sell_ft_transfer_call() -> anyhow::Result<()> {
    w25_plach_ftc(true).await
}

/// W25: a Plach 265 buy with native NEAR (device): meme.storage_deposit; plach.register_assets; plach.deposit_near →
/// on_swap_settled. Run 15 + 10 + 270 + 27 = 322, need 350, attach 360. The mock runs deposit_near's operations over
/// the attached NEAR once a `near` rate is set (mocks/mock-plach, W25). Rides it: deposit_near alone, + register_assets.
#[tokio::test]
async fn w25_plach_265_buy_register_deposit_near_with_output_storage() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let meme = env.meme.id().clone();
    let ma = format!("nep141:{meme}");
    let p = plach(&env, ("near", &ma), &meme).await?;
    let u = env.user("w25pb", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let amt = NEAR / 10;
    let m = w25_plach_msg("near", &ma, amt, 2 * amt * 99 / 100, Some(env.fees.id()));
    let ops = json!([sd(&meme, STORAGE),
        {"PlachRegisterAssets": {"dex": p.id(), "asset_ids": ["near", ma]}},
        {"PlachDepositNear": {"dex": p.id(), "amount": amt.to_string(), "msg": m, "gas": (265 * TGAS).to_string()}}]);
    let (need, attach) = (ceiling::exec_tgas(&ops), ceiling::client_tgas(&ops));
    assert_eq!((need, attach), (348, 358), "need / attach at GAS_OVERHEAD 26");
    let exp = env.now_ns().await? + 60_000_000_000;
    let max_in = amt + fee(amt) + STORAGE + 1;
    let (n0, f0) = (env.near_balance(p.id()).await?, env.near_balance(env.fees.id()).await?);
    let r = env.exec_tgas(&u.device, &u.account, ops.clone(), "w25-short", max_in, exp, need - 1).await?;
    fails_with(&r, "E_GAS");
    assert_eq!(env.ft_balance(&meme, &u.account).await?, 0, "no MEME below the need");
    assert_eq!(env.near_balance(env.fees.id()).await?, f0, "no fee below the need");
    let r = okr(env.exec_tgas(&u.device, &u.account, ops, "w25", max_in, exp, attach).await?)?;
    assert_eq!(env.ft_balance(&meme, &u.account).await?, 2 * amt, "MEME delivered at the mock's rate");
    assert!(env.near_balance(p.id()).await? >= n0 + amt, "the NEAR went to Plach");
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(amt), "fee paid");
    let at_plach = w25_methods(&env, &r, &u.account, p.id()).await?;
    for m in ["register_assets", "deposit_near"] {
        assert!(at_plach.iter().any(|c| c == m), "plach.{m} never ran: {at_plach:?}");
    }
    w25_crossing(
        "w25 Plach 265 buy: register_assets + deposit_near + StorageDeposit (device)",
        need,
        attach,
        &r,
    );
    Ok(())
}

/// W25: a tax-gated Rhea 200 order fire with the output's StorageDeposit, by the relayer: tok.storage_deposit;
/// tok.tax_state → on_tax_gate → wrap.ft_transfer_call(rhea) → on_swap_settled, on the real Rhea with a wNEAR/tok pool.
/// Run 15 + 205 + 27 + the gate at view gas 20, 49 = 296; need 324, attach 334. Rides it: the fire without the
/// StorageDeposit (`venues_tax.rs` C2 at 319, a codeless DEX).
#[tokio::test]
async fn w25_gated_rhea_200_fire_with_output_storage() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let wrap = env.wrap.id().clone();
    let u = env.user("w25g", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let tok = w25_taxed_at_view_20(&env, &u).await?;
    // a wNEAR/tok classic pool (100 : 100), as v170_chains.rs q_pools builds one
    let lp = sub(&env.root, "w25lp", 300 * NEAR).await?;
    for acc in [env.rhea.id(), lp.id()] {
        mint(&tok, &env.root, acc, 0).await?;
    }
    mint(&tok, &env.root, lp.id(), 100 * NEAR).await?;
    ok(lp
        .call(&wrap, "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    ok(lp
        .call(&wrap, "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(100))
        .transact()
        .await?)?;
    ok(lp
        .call(env.rhea.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(1))
        .transact()
        .await?)?;
    ok(lp
        .call(env.rhea.id(), "register_tokens")
        .args_json(json!({"token_ids": [&wrap, &tok]}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let pool: u64 = okr(lp
        .call(env.rhea.id(), "add_simple_pool")
        .args_json(json!({"tokens": [&wrap, &tok], "fee": 25}))
        .deposit(NearToken::from_millinear(100))
        .transact()
        .await?)?
    .json()?;
    for t in [&wrap, &tok] {
        ok(lp
            .call(t, "ft_transfer_call")
            .args_json(json!({"receiver_id": env.rhea.id(), "amount": (100 * NEAR).to_string(), "msg": ""}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;
    }
    ok(lp
        .call(env.rhea.id(), "add_liquidity")
        .args_json(json!({"pool_id": pool, "amounts": [(100 * NEAR).to_string(), (100 * NEAR).to_string()]}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let auto = relayer(&env, &u).await?;
    let amt = NEAR / 10;
    ok(env.exec(&u.device, &u.account, json!([nd(amt)]), "wrap", amt).await?)?;
    let out_q: String = env
        .rhea
        .view("get_return")
        .args_json(
            json!({"pool_id": pool, "token_in": &wrap, "amount_in": amt.to_string(), "token_out": &tok}),
        )
        .await?
        .json()?;
    let out_q: u128 = out_q.parse()?;
    // the order's floor is post-tax; the swap's min covers it at the Standard 50 bps (tax.rs pre_tax_min)
    let (floor, min) = (out_q * 9 / 10, out_q * 99 / 100);
    let o = place(
        &env,
        &u,
        json!({"token_in": wrap, "token_out": tok, "amount_in": amt.to_string(), "min_out": floor.to_string(),
        "dexes": [env.rhea.id()]}),
    )
    .await?;
    let msg = json!({"force": 0, "actions": [{"pool_id": pool, "token_in": &wrap, "token_out": &tok,
        "amount_in": amt.to_string(), "amount_out": "0", "min_amount_out": min.to_string()}], "skip_unwrap_near": true})
    .to_string();
    let ops = json!([sd(&tok, STORAGE), {"FtTransferCall": {"token": wrap, "receiver_id": env.rhea.id(),
        "amount": amt.to_string(), "msg": msg, "gas": (200 * TGAS).to_string()}}]);
    let attach = ceiling::fire_tgas(&ops, true);
    let need = attach - 10;
    assert_eq!((need, attach), (322, 332), "need / attach at GAS_OVERHEAD 26, the gate at view gas 20");
    assert!(attach <= 500, "past the 300-500 band: {attach}");
    fails_with(&fire_at(&auto, &u, o, &ops, need - 1).await?, "E_GAS");
    assert_eq!(
        (env.ft_balance(&wrap, &u.account).await?, env.ft_balance(&tok, &u.account).await?),
        (amt, 0),
        "nothing moved below the need"
    );
    let r = fire_at(&auto, &u, o, &ops, attach).await?;
    filled("w25 gated Rhea 200 + StorageDeposit", &ops, &r);
    assert!(!r.logs().join("\n").contains("tax_gate_refused"), "{:?}", r.logs());
    assert!(env.ft_balance(&tok, &u.account).await? >= min, "the token delivered");
    let at_tok = w25_methods(&env, &r, &u.account, &tok).await?;
    assert!(
        at_tok.iter().any(|m| m == "tax_state") && at_tok.iter().any(|m| m == "storage_deposit"),
        "{at_tok:?}"
    );
    let view = w25_view_gas(&env, &r, &u.account, &tok).await?;
    assert!((view - 20.0).abs() < 0.001, "the gate's view at 20 TGas: {view}");
    let own = w25_methods(&env, &r, &u.account, &u.account).await?;
    assert!(own.iter().any(|m| m == "on_tax_gate") && own.iter().any(|m| m == "on_swap_settled"), "{own:?}");
    w25_crossing("w25 gated Rhea 200 fire + StorageDeposit (relayer, view gas 20)", need, attach, &r);
    Ok(())
}

/// W25: the tax-gated Plach 265 fires with the output's StorageDeposit, by the relayer, the template at view gas 20
/// (the gate 49): `deposit_near` false, tok.storage_deposit; tok.tax_state → on_tax_gate → wrap.ft_transfer_call(plach)
/// → on_swap_settled, run 15 + 270 + 27 + 49 = 361, need 389, attach 399; `deposit_near` true, tok.storage_deposit;
/// plach.register_assets; tok.tax_state → on_tax_gate → plach.deposit_near → on_swap_settled, run 15 + 10 + 270 + 27 +
/// 49 = 371, need 399, attach 409 (the largest gated fire).
async fn w25_gated_plach(deposit_near: bool) -> anyhow::Result<()> {
    let env = Env::new().await?;
    let wrap = env.wrap.id().clone();
    let u = env.user(if deposit_near { "w25gn" } else { "w25gf" }, 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let tok = w25_taxed_at_view_20(&env, &u).await?;
    let (wa, ta) = (format!("nep141:{wrap}"), format!("nep141:{tok}"));
    let ain: &str = if deposit_near { "near" } else { wa.as_str() };
    let p = plach(&env, (ain, ta.as_str()), &tok).await?;
    let auto = relayer(&env, &u).await?;
    let amt = NEAR / 10;
    // the mock pays 2 per 1; the order's floor is post-tax, the swap's min covers it at the Standard 50 bps
    let (floor, min) = (amt, 2 * amt * 99 / 100);
    let o = place(
        &env,
        &u,
        json!({"token_in": wrap, "token_out": tok, "amount_in": amt.to_string(), "min_out": floor.to_string(),
        "dexes": [p.id()]}),
    )
    .await?;
    let (ops, want, what) = if deposit_near {
        let m = w25_plach_msg("near", &ta, amt, min, Some(env.fees.id()));
        (
            json!([sd(&tok, STORAGE), {"PlachRegisterAssets": {"dex": p.id(), "asset_ids": ["near", ta]}},
                {"PlachDepositNear": {"dex": p.id(), "amount": amt.to_string(), "msg": m,
                    "gas": (265 * TGAS).to_string()}}]),
            (397, 407),
            "w25 gated Plach 265 register_assets + deposit_near + StorageDeposit (relayer, view gas 20)",
        )
    } else {
        ok(env
            .root
            .call(&wrap, "storage_deposit")
            .args_json(json!({"account_id": p.id()}))
            .deposit(NearToken::from_yoctonear(STORAGE))
            .transact()
            .await?)?;
        ok(env.exec(&u.device, &u.account, json!([nd(amt)]), "wrap", amt).await?)?;
        (
            json!([sd(&tok, STORAGE), {"FtTransferCall": {"token": wrap, "receiver_id": p.id(),
                "amount": amt.to_string(), "msg": w25_plach_msg(&wa, &ta, amt, min, None),
                "gas": (265 * TGAS).to_string()}}]),
            (387, 397),
            "w25 gated Plach 265 ft_transfer_call + StorageDeposit (relayer, view gas 20)",
        )
    };
    let attach = ceiling::fire_tgas(&ops, true);
    let need = attach - 10;
    assert_eq!((need, attach), want, "{what}: need / attach at GAS_OVERHEAD 26, the gate at view gas 20");
    assert!(attach <= 500, "{what}: past the 300-500 band: {attach}");
    let before = (env.ft_balance(&wrap, &u.account).await?, env.near_balance(p.id()).await?);
    fails_with(&fire_at(&auto, &u, o, &ops, need - 1).await?, "E_GAS");
    assert_eq!(env.ft_balance(&tok, &u.account).await?, 0, "{what}: no token below the need");
    assert_eq!(
        (env.ft_balance(&wrap, &u.account).await?, env.near_balance(p.id()).await?),
        before,
        "{what}: nothing sent below the need"
    );
    let r = fire_at(&auto, &u, o, &ops, attach).await?;
    filled(what, &ops, &r);
    assert!(!r.logs().join("\n").contains("tax_gate_refused"), "{what}: {:?}", r.logs());
    assert_eq!(
        env.ft_balance(&tok, &u.account).await?,
        2 * amt,
        "{what}: the token delivered at the mock's rate"
    );
    let at_tok = w25_methods(&env, &r, &u.account, &tok).await?;
    assert!(at_tok.iter().any(|m| m == "tax_state"), "{what}: {at_tok:?}");
    let view = w25_view_gas(&env, &r, &u.account, &tok).await?;
    assert!((view - 20.0).abs() < 0.001, "{what}: the gate's view at 20 TGas: {view}");
    let own = w25_methods(&env, &r, &u.account, &u.account).await?;
    assert!(
        own.iter().any(|m| m == "on_tax_gate") && own.iter().any(|m| m == "on_swap_settled"),
        "{what}: {own:?}"
    );
    if deposit_near {
        let at_plach = w25_methods(&env, &r, &u.account, p.id()).await?;
        for m in ["register_assets", "deposit_near"] {
            assert!(at_plach.iter().any(|c| c == m), "{what}: plach.{m} never ran: {at_plach:?}");
        }
    }
    w25_crossing(what, need, attach, &r);
    Ok(())
}

#[tokio::test]
async fn w25_gated_plach_265_ft_transfer_call_with_output_storage() -> anyhow::Result<()> {
    w25_gated_plach(false).await
}

#[tokio::test]
async fn w25_gated_plach_265_register_deposit_near_with_output_storage() -> anyhow::Result<()> {
    w25_gated_plach(true).await
}

// W31 (card queue-contract, layout §11.1): the Plach rows W25 left. The sell's fee hop (`lib.rs:1260-1270` sets a sell
// fee for `out_is_near`, `msg.rs:428` reads it off a final `near` or wNEAR asset; `lib.rs:1889-1898` takes the hop when
// the free NEAR can't hold it) needs GAS_FEE_HOP 62 more than the sell: a device attaches the budget + 62 + 38
// (packages/trade/src/fee-hop.ts:48 `hop = cap(gasBudget + hopTgas + marginTgas)`, gasBudget ops.ts:917). The hop's
// own calls follow the payout (`msg::pays_wnear`, `msg.rs:118`): a wNEAR payout `wrap.ft_balance_of → on_sell_fee →
// wrap.near_withdraw → on_sell_fee_final`, a native one `wrap.ft_balance_of → on_sell_fee` (+ the late look,
// `wrap.ft_balance_of → on_sell_fee_final`, when the NEAR is not here yet: lib.rs `on_sell_fee`).

/// What the account's NEAR holds above its storage (tests/v161_fee.rs `liquid`).
async fn w31_liquid(env: &Env, id: &AccountId) -> anyhow::Result<u128> {
    let a = env.worker.view_account(id).await?;
    Ok(a.balance.as_yoctonear() - u128::from(a.storage_usage) * 10_000_000_000_000_000_000)
}

/// The fee the `settled` event logged (tests/v161_fee.rs `settled_fee`).
fn w31_settled_fee(r: &ExecutionFinalResult) -> Option<u128> {
    r.logs().iter().find(|l| l.contains("\"event\":\"settled\"")).and_then(|l| {
        let v: Value = serde_json::from_str(l.strip_prefix("EVENT_JSON:")?).ok()?;
        v["data"]["fee"].as_str()?.parse().ok()
    })
}

/// The Plach 265 sell forms W31 lands, each with the fee hop.
#[derive(Clone, Copy, PartialEq)]
enum W31Sell {
    /// The CTO's item 1 (W25's find): the sell paid in wNEAR (a final `nep141:wrap.near`), with wNEAR's
    /// StorageDeposit: wrap.storage_deposit; meme.ft_transfer_call(plach) → on_swap_settled + the wNEAR hop. Run 15 +
    /// 270 + 27 + 69 = 381 (B2 GAS_FEE_HOP 62 -> 69), need 409, attach 419. Rides it: the same sell without the deposit (394 / 404).
    Wnear,
    /// The sequence the router's Plach sells carry (packages/trade/fixtures/router/contract_plach_sell.json,
    /// contract_plach_launch_sell.json: `dex.intear.near storage_deposit`, `register_assets`, the input token's
    /// storage_deposit, which mapRoute drops for a held input, ops.ts:598 + client.ts:2500; the swap ends `SwapSimple
    /// -> near, Withdraw near`, which mapRoute never rewrites, ops.ts:695), the account's first Plach trade (its Plach
    /// storage unread as registered, client.ts:3772-3773): plach.storage_deposit; plach.register_assets;
    /// meme.ft_transfer_call(plach) → on_swap_settled + the native hop. Run 15 + 10 + 270 + 27 + 69 = 391, need 419,
    /// attach 429: the largest non-Chain attach (layout §11.1). Ride it: the same without the storage_deposit, without
    /// the register_assets, or without both (394 / 404, the client's sell on a registered account).
    /// Its settle never runs the hop's calls, on the mock as on real Plach: the CTO's archival RPC read of tx
    /// 2rBMqXsL... has Plach's native Transfer (0.05 N) in block 6o5YgP9c..., one block before the TA's on_swap_settled
    /// (81WYepUD...; the fee in CinFx8oN...), so the settle finds the proceeds and pays the fee there; `NativeLate` forces it.
    NativeFirstTrade,
    /// W35 (card queue-contract): `NativeFirstTrade`'s sequence and attach (need 419, attach 429) with the mock's native
    /// payout deferred behind W35_DELAY self-call receipts (mocks/mock-plach `set_native_delay`), so it lands after the
    /// settle and after `on_sell_fee`'s first look, as a slower payout would: the settle hops, `on_sell_fee` finds no
    /// proceeds and takes the late look, `on_sell_fee_final` pays the fee from them. The whole native hop at that
    /// attach: plach.storage_deposit; plach.register_assets; meme.ft_transfer_call(plach) → on_swap_settled →
    /// wrap.ft_balance_of → on_sell_fee → wrap.ft_balance_of → on_sell_fee_final. The order is read off the receipts'
    /// block heights, never assumed. Rides it: the hop paid by `on_sell_fee` (a payout between the settle and it), the
    /// same calls without the late look.
    NativeLate,
}

/// W35: the self-call receipts the mock defers a native payout behind in `W31Sell::NativeLate`. The TA's execute
/// (block H) sends meme.ft_transfer_call (H + 1) → plach.ft_on_transfer (H + 2) → meme.ft_resolve_transfer (H + 3) →
/// on_swap_settled (H + 4) → wrap.ft_balance_of → on_sell_fee (H + 6) → wrap.ft_balance_of → on_sell_fee_final
/// (H + 8); the mock's n-th self-call sends the transfer, landing at H + 3 + n: 4 lands it at H + 7, after the first look
/// and before the last. The row asserts each of those orders on the heights it reads.
const W35_DELAY: u8 = 4;

/// W35: a receipt of `r` as the node stored it: who ran it, for whom, its first call (or a Transfer's deposit), the
/// height of the block it ran in, its gas burnt (TGas), its logs.
struct W35Receipt {
    receiver: String,
    predecessor: String,
    method: Option<String>,
    transfer: Option<u128>,
    height: u64,
    burnt: f64,
    logs: Vec<String>,
}

/// W35: every stored receipt of `r` (signed by `signer`; the local first receipt the node never stores is not here),
/// with its block height (EXPERIMENTAL_tx_status, then each block by hash).
async fn w35_receipts(
    env: &Env,
    r: &ExecutionFinalResult,
    signer: &AccountId,
) -> anyhow::Result<Vec<W35Receipt>> {
    let rpc = |body: Value| async move {
        let v: Value =
            reqwest::Client::new().post(env.worker.rpc_addr()).json(&body).send().await?.json().await?;
        v.get("result").cloned().ok_or_else(|| anyhow::anyhow!("bad rpc: {v}"))
    };
    let st = rpc(json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_tx_status",
        "params": {"tx_hash": r.outcome().transaction_hash.to_string(), "sender_account_id": signer,
            "wait_until": "FINAL"}}))
    .await?;
    let outcomes = st["receipts_outcome"].as_array().cloned().unwrap_or_default();
    let mut heights: std::collections::HashMap<String, u64> = Default::default();
    let mut out = vec![];
    for rc in st["receipts"].as_array().cloned().unwrap_or_default() {
        let o = outcomes.iter().find(|o| o["id"] == rc["receipt_id"]).expect("its outcome");
        let hash = o["block_hash"].as_str().expect("a block hash").to_string();
        if !heights.contains_key(&hash) {
            let b = rpc(json!({"jsonrpc": "2.0", "id": 1, "method": "block", "params": {"block_id": hash}}))
                .await?;
            heights.insert(hash.clone(), b["header"]["height"].as_u64().expect("a height"));
        }
        let actions = rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default();
        out.push(W35Receipt {
            receiver: rc["receiver_id"].as_str().unwrap_or_default().to_string(),
            predecessor: rc["predecessor_id"].as_str().unwrap_or_default().to_string(),
            method: actions.iter().find_map(|a| a["FunctionCall"]["method_name"].as_str().map(String::from)),
            transfer: actions
                .iter()
                .find_map(|a| a["Transfer"]["deposit"].as_str().and_then(|d| d.parse().ok())),
            height: heights[&hash],
            burnt: o["outcome"]["gas_burnt"].as_u64().unwrap_or(0) as f64 / 1e12,
            logs: o["outcome"]["logs"]
                .as_array()
                .map(|l| l.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default(),
        });
    }
    Ok(out)
}

/// W31: a Plach 265 sell (device) whose fee its free NEAR can't hold: E_GAS at the need - 1 with nothing moved, lands
/// at the client's attach, the hop takes the fee from the proceeds. Plach's gas is the ceiling 265 for a code the
/// gas-fit table has not measured, or a router plan above it (ops.ts:883-886).
async fn w31_plach_sell_hop(form: W31Sell) -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    let (wa, ma) = (format!("nep141:{wrap}"), format!("nep141:{meme}"));
    let wnear = form == W31Sell::Wnear;
    let aout = if wnear { wa.as_str() } else { "near" };
    let p = plach(&env, (&ma, aout), &meme).await?;
    let late = form == W31Sell::NativeLate;
    if late {
        ok(p.call("set_native_delay").args_json(json!({"receipts": W35_DELAY})).transact().await?)?;
    }
    // 25 N of MEME pays 50 N at the mock's rate: its 1% fee (0.495 N on the min) is past the free NEAR's headroom
    let amt = 25 * NEAR;
    let min = 2 * amt * 99 / 100;
    ok(env.root.transfer_near(p.id(), NearToken::from_near(60)).await?)?;
    if wnear {
        // the mock pays wNEAR out of its own (near_deposit registers it out of the deposit)
        ok(p.as_account()
            .call(&wrap, "near_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_yoctonear(55 * NEAR + STORAGE))
            .transact()
            .await?)?;
    }
    let name = match form {
        W31Sell::Wnear => "w31pw",
        W31Sell::NativeFirstTrade => "w31pn",
        W31Sell::NativeLate => "w35pl",
    };
    let u = env.user(name, 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    mint(&meme, &env.root, &u.account, amt).await?;
    let swap = json!({"FtTransferCall": {"token": meme, "receiver_id": p.id(), "amount": amt.to_string(),
        "msg": w25_plach_msg(&ma, aout, amt, min, None), "gas": (265 * TGAS).to_string()}});
    let plach_storage = 5_000_000_000_000_000_000_000u128;
    let (ops, deposits, want, what) = if wnear {
        (
            json!([sd(&wrap, STORAGE), swap]),
            STORAGE,
            (407, 417),
            "w31 Plach 265 sell to wNEAR, fee hop + StorageDeposit",
        )
    } else {
        (
            json!([sd(p.id(), plach_storage), {"PlachRegisterAssets": {"dex": p.id(), "asset_ids": ["near", ma]}},
                swap]),
            plach_storage + 1,
            (417, 427),
            if late {
                "w35 Plach 265 sell to NEAR, the NEAR after the settle: native hop + plach.storage_deposit + register_assets"
            } else {
                "w31 Plach 265 sell to NEAR, fee hop + plach.storage_deposit + register_assets"
            },
        )
    };
    let need = ceiling::exec_tgas(&ops) + ceiling::entry_tgas("GAS_FEE_HOP");
    let attach = need + 10;
    assert_eq!((need, attach), want, "{what}: need / attach at GAS_OVERHEAD 26");
    assert!(attach <= 500, "{what}: past the 300-500 band: {attach}");
    // the prepaid gas is bought before `execute` runs (at most 0.001 N a TGas, the purchase price): the execute holds
    // the reserve with it bought; the settle (`finish_settle_keep`, `fee_fits` on the free NEAR then, which the
    // execute's gas refund may have raised by up to the prepaid) can't pay the fee without the proceeds: a hop. So the
    // account keeps the reserve + the deposits + a free NEAR between the prepaid at the attach and the fee
    let prepay = |tgas: u64| u128::from(tgas) * NEAR / 1_000;
    assert!(prepay(attach) < fee(min), "{what}: premise, the fee is past the prepaid");
    let free = RESERVE + deposits + (prepay(attach) + fee(min)) / 2;
    let l = w31_liquid(&env, &u.account).await?;
    ok(u.owner
        .call(&u.account, "owner_withdraw")
        .args_json(json!({"token": null, "amount": (l - free).to_string(), "to": u.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let left = w31_liquid(&env, &u.account).await?;
    assert!(
        left >= RESERVE + deposits + prepay(attach),
        "{what}: premise, the reserve holds without the fee"
    );
    assert!(left < RESERVE + deposits + fee(min), "{what}: premise, not with the fee: a hop");
    let max_in = fee(min) + deposits + 1;
    let exp = env.now_ns().await? + 60_000_000_000;
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = env.exec_tgas(&u.device, &u.account, ops.clone(), "w31-short", max_in, exp, need - 1).await?;
    fails_with(&r, "E_GAS");
    assert_eq!(env.ft_balance(&meme, &u.account).await?, amt, "{what}: no MEME left below the need");
    assert_eq!(env.near_balance(env.fees.id()).await?, f0, "{what}: no fee below the need");
    let w0 = env.ft_balance(&wrap, &u.account).await?;
    let r = okr(env.exec_tgas(&u.device, &u.account, ops, "w31", max_in, exp, attach).await?)?;
    assert!(r.receipt_failures().is_empty(), "{what}: {:?} {:?}", r.receipt_failures(), r.logs());
    assert_eq!(env.ft_balance(&meme, &u.account).await?, 0, "{what}: the MEME sold");
    assert_eq!(
        env.near_balance(env.fees.id()).await? - f0,
        fee(min),
        "{what}: the fee paid from the proceeds"
    );
    assert_eq!(w31_settled_fee(&r), Some(fee(min)), "{what}");
    let own = w25_methods(&env, &r, &u.account, &u.account).await?;
    assert!(own.iter().any(|c| c == "on_swap_settled"), "{what}: on_swap_settled never ran: {own:?}");
    let at_wrap = w25_methods(&env, &r, &u.account, &wrap).await?;
    // a wNEAR payout always hops; a native one hops only when its NEAR lands after the settle (the mock's detached
    // transfer lands before it, so its settle pays the fee from the proceeds: lib.rs `finish_settle_keep`); the attach
    // covers the hop either way (E_GAS at the need - 1 above)
    let hopped = own.iter().any(|c| c == "on_sell_fee");
    if wnear || late || hopped {
        assert!(hopped, "{what}: on_sell_fee never ran: {own:?}");
        assert!(at_wrap.iter().any(|m| m == "ft_balance_of"), "{what}: the hop's view: {at_wrap:?}");
    }
    println!("{what}: the hop ran at the settle: {hopped}");
    if wnear {
        assert!(own.iter().any(|c| c == "on_sell_fee_final"), "{what}: the fee unwrapped: {own:?}");
        assert!(at_wrap.iter().any(|m| m == "near_withdraw"), "{what}: {at_wrap:?}");
        assert!(at_wrap.iter().any(|m| m == "storage_deposit"), "{what}: {at_wrap:?}");
        assert_eq!(
            env.ft_balance(&wrap, &u.account).await? - w0,
            2 * amt - fee(min),
            "{what}: wNEAR = the proceeds - the fee"
        );
    } else {
        assert!(
            !at_wrap.iter().any(|m| m == "near_withdraw"),
            "{what}: a native payout unwraps nothing: {at_wrap:?}"
        );
        assert_eq!(env.ft_balance(&wrap, &u.account).await?, w0, "{what}: paid in native NEAR");
        assert!(
            w31_liquid(&env, &u.account).await? + fee(min) >= left + min - NEAR / 100,
            "{what}: the native proceeds arrived"
        );
        let at_plach = w25_methods(&env, &r, &u.account, p.id()).await?;
        for m in ["storage_deposit", "register_assets"] {
            assert!(at_plach.iter().any(|c| c == m), "{what}: plach.{m} never ran: {at_plach:?}");
        }
    }
    if late {
        let rs = w35_receipts(&env, &r, &u.account).await?;
        // the local first receipt (the TA's `execute`), which the node never stores: its outcome is the first
        let first = &r.receipt_outcomes()[0];
        println!(
            "RECEIPT {what}: {} execute | burnt {:.3} TGas",
            first.executor_id,
            first.gas_burnt.as_gas() as f64 / 1e12
        );
        for x in &rs {
            println!(
                "RECEIPT {what}: height {} | {} -> {} {} | burnt {:.3} TGas",
                x.height,
                x.predecessor,
                x.receiver,
                x.method.clone().unwrap_or_else(|| format!("Transfer {:?}", x.transfer)),
                x.burnt
            );
        }
        let acc = u.account.as_str();
        let at = |m: &str| {
            rs.iter()
                .find(|x| x.receiver == acc && x.method.as_deref() == Some(m))
                .map(|x| x.height)
                .unwrap_or_else(|| panic!("{what}: {m} never ran"))
        };
        let pay = rs
            .iter()
            .find(|x| x.receiver == acc && x.predecessor == p.id().as_str() && x.transfer.is_some())
            .expect("Plach's native payout to the account");
        assert!(pay.transfer.unwrap_or(0) >= min, "{what}: the payout is the proceeds: {:?}", pay.transfer);
        let (settle, first, last) = (at("on_swap_settled"), at("on_sell_fee"), at("on_sell_fee_final"));
        assert!(
            settle < first && first < pay.height && pay.height < last,
            "{what}: on_swap_settled {settle} < on_sell_fee {first} < the payout {} < on_sell_fee_final {last}",
            pay.height
        );
        let payer = rs
            .iter()
            .find(|x| x.logs.iter().any(|l| l.contains("\"event\":\"settled\"")))
            .expect("a settled event");
        assert_eq!(payer.method.as_deref(), Some("on_sell_fee_final"), "{what}: the late look pays the fee");
        assert!(!r.logs().join("\n").contains("fee_skipped"), "{what}: {:?}", r.logs());
        assert_eq!(
            at_wrap.iter().filter(|m| *m == "ft_balance_of").count(),
            2,
            "{what}: the hop's first look and the late look: {at_wrap:?}"
        );
    }
    w25_crossing(&format!("{what} (device)"), need, attach, &r);
    Ok(())
}

#[tokio::test]
async fn w31_plach_265_sell_to_wnear_fee_hop_with_output_storage() -> anyhow::Result<()> {
    w31_plach_sell_hop(W31Sell::Wnear).await
}

#[tokio::test]
async fn w31_plach_265_sell_fee_hop_with_plach_storage_and_register_assets() -> anyhow::Result<()> {
    w31_plach_sell_hop(W31Sell::NativeFirstTrade).await
}

#[tokio::test]
async fn w31_plach_265_sell_native_hop_when_the_near_lands_after_the_settle() -> anyhow::Result<()> {
    w31_plach_sell_hop(W31Sell::NativeLate).await
}

/// W31: a Plach 265 buy with native NEAR on the account's first Plach trade, as the router builds it
/// (packages/trade/fixtures/router/contract_plach_buy.json, contract_pbuy_blackdragon.json: `dex.intear.near
/// storage_deposit`, `register_assets`, the token's storage_deposit, `deposit_near`; ops.ts:593-606 keeps Plach's
/// deposit while its storage reads unregistered, client.ts:3772-3773): plach.storage_deposit; plach.register_assets;
/// meme.storage_deposit; plach.deposit_near → on_swap_settled. Run 15 + 10 + 15 + 270 + 27 = 337, need 365, attach
/// 375. Ride it: W25's `w25_plach_265_buy_register_deposit_near_with_output_storage` sequence (350 / 360, no Plach
/// storage) and its subsets.
#[tokio::test]
async fn w31_plach_265_buy_with_plach_storage_and_output_storage() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let meme = env.meme.id().clone();
    let ma = format!("nep141:{meme}");
    let p = plach(&env, ("near", &ma), &meme).await?;
    let u = env.user("w31pb", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let amt = NEAR / 10;
    let plach_storage = 5_000_000_000_000_000_000_000u128;
    let m = w25_plach_msg("near", &ma, amt, 2 * amt * 99 / 100, Some(env.fees.id()));
    let ops = json!([sd(p.id(), plach_storage),
        {"PlachRegisterAssets": {"dex": p.id(), "asset_ids": ["near", ma]}},
        sd(&meme, STORAGE),
        {"PlachDepositNear": {"dex": p.id(), "amount": amt.to_string(), "msg": m, "gas": (265 * TGAS).to_string()}}]);
    let (need, attach) = (ceiling::exec_tgas(&ops), ceiling::client_tgas(&ops));
    assert_eq!((need, attach), (363, 373), "need / attach at GAS_OVERHEAD 26");
    let exp = env.now_ns().await? + 60_000_000_000;
    let max_in = amt + fee(amt) + plach_storage + STORAGE + 1;
    let (n0, f0) = (env.near_balance(p.id()).await?, env.near_balance(env.fees.id()).await?);
    let r = env.exec_tgas(&u.device, &u.account, ops.clone(), "w31-short", max_in, exp, need - 1).await?;
    fails_with(&r, "E_GAS");
    assert_eq!(env.ft_balance(&meme, &u.account).await?, 0, "no MEME below the need");
    assert_eq!(env.near_balance(env.fees.id()).await?, f0, "no fee below the need");
    assert_eq!(env.near_balance(p.id()).await?, n0, "nothing sent to Plach below the need");
    let r = okr(env.exec_tgas(&u.device, &u.account, ops, "w31", max_in, exp, attach).await?)?;
    assert!(r.receipt_failures().is_empty(), "{:?} {:?}", r.receipt_failures(), r.logs());
    assert_eq!(env.ft_balance(&meme, &u.account).await?, 2 * amt, "MEME delivered at the mock's rate");
    assert!(
        env.near_balance(p.id()).await? >= n0 + amt + plach_storage,
        "the NEAR and the storage went to Plach"
    );
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(amt), "fee paid");
    let at_plach = w25_methods(&env, &r, &u.account, p.id()).await?;
    for m in ["storage_deposit", "register_assets", "deposit_near"] {
        assert!(at_plach.iter().any(|c| c == m), "plach.{m} never ran: {at_plach:?}");
    }
    let at_meme = w25_methods(&env, &r, &u.account, &meme).await?;
    assert!(at_meme.iter().any(|m| m == "storage_deposit"), "{at_meme:?}");
    w25_crossing(
        "w31 Plach 265 buy: plach.storage_deposit + register_assets + StorageDeposit + deposit_near (device)",
        need,
        attach,
        &r,
    );
    Ok(())
}
