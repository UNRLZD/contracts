//! Rhea DCL against the REAL DCL wasm as deployed on mainnet now (`mainnet_code` reads the live
//! code hash each run and records it in tests/.cache/ran.log; 2.4.2 3G34Nhjm at block 223,213,312,
//! rpc.mainnet.near.org view_account). 1.7.0, DCL240-1 and DCL240-2 (plan
//! docs/contracts/ta-final-plan.md:1908-1909, inventory C70-01/C70-02): DCL 2.4.x has no
//! `storage_withdraw` and no `storage_unregister`, so the account never registers on DCL (not at
//! `init`, not before a trade), `DexStorageDeposit` is refused `E_BAD_OP` and the reclaim door
//! `E_BAD_DEX`. A swap needs no DCL storage: a buy and a sell from an unregistered account settle.
//! RED on 1.6.0/a3e9ad30c code: init's lean registration batch fails on the live DCL (a failed
//! receipt in every create, `get_init_registration` DCL `ok:false`) and both doors send.
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{AccessKey, Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId};
use serde_json::{json, Value};

/// DCL240-1: `init` sends nothing to DCL; the create has no failed receipt; wNEAR alone is reported.
#[tokio::test]
async fn init_registers_nothing_on_dcl() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let owner = sub(&env.root, "dclu", 25 * NEAR).await?;
    let r = owner
        .call(env.factory.id(), "create_account")
        .args_json(json!({"device_public_key": SecretKey::from_random(KeyType::ED25519).public_key(),
            "caps": caps_json((NEAR, 2 * NEAR))}))
        .deposit(NearToken::from_near(3))
        .gas(CREATE_GAS)
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    let failed: Vec<String> = r.receipt_failures().iter().map(|o| format!("{o:?}")).collect();
    assert!(failed.is_empty(), "no failed receipt at create: {failed:?}");
    assert!(r.receipt_outcomes().iter().all(|o| o.executor_id != *env.dcl.id()), "no DCL receipt at init");
    let acc = env.account_for(owner.id()).await?;
    let reg: Value = env.worker.view(&acc, "get_init_registration").await?.json()?;
    assert_eq!(reg, json!([{"target": env.wrap.id(), "ok": true}]));
    assert!(env.dcl_storage(&acc).await?.is_null(), "not registered on DCL");
    Ok(())
}

/// DCL240-1/-2: an unregistered account buys and sells on DCL; `DexStorageDeposit` is refused
/// `E_BAD_OP` and the reclaim door `E_BAD_DEX` (owner-only and 1 yocto still checked first), nothing
/// sent to DCL; `DexWithdraw` on DCL (CA4, `withdraw_asset` for an inner balance) still goes out.
#[tokio::test]
async fn dcl_trades_unregistered_doors_refused() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let pid = env.dcl_pool().await?;
    let u = env.user("dcls", 3 * NEAR, (NEAR, 3 * NEAR)).await?;
    let (d, acc) = (&u.device, &u.account);
    assert!(env.dcl_storage(acc).await?.is_null());

    // 1. buy through the live DCL, fee on success
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = okr(env
        .exec(d, acc, env.dcl_buy_ops(&pid, NEAR / 2, 1, true), "b1", NEAR / 2 + fee(NEAR / 2) + STORAGE)
        .await?)?;
    assert!(r
        .logs()
        .iter()
        .any(|l| l.contains("\"settled\"") && l.contains("\"used\":\"500000000000000000000000\"")));
    let got = env.ft_balance(env.meme.id(), acc).await?;
    assert!(got > 0);
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(NEAR / 2));

    // 2. sell it all back through the live DCL
    let w0 = env.ft_balance(env.wrap.id(), acc).await?;
    let n0 = env.near_balance(acc).await?;
    let msg = json!({"Swap": {"pool_ids": [pid], "output_token": env.wrap.id(), "min_output_amount": "1",
        "skip_unwrap_near": true}})
    .to_string();
    let sell = json!([{"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(),
        "amount": got.to_string(), "msg": msg, "gas": (100 * TGAS).to_string()}}]);
    let r = okr(env.exec(d, acc, sell, "s1", NEAR).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("\"settled\"")), "{:?}", r.logs());
    assert_eq!(env.ft_balance(env.meme.id(), acc).await?, 0);
    let w1 = env.ft_balance(env.wrap.id(), acc).await?;
    let n1 = env.near_balance(acc).await?;
    assert!(w1 + n1 > w0 + n0 + NEAR / 4, "the sell paid out: wNEAR {w0}->{w1}, NEAR {n0}->{n1}");
    assert!(env.dcl_storage(acc).await?.is_null(), "still not registered on DCL");

    // 3. DexStorageDeposit refused on every venue, nothing sent
    for dex in [env.dcl.id(), env.rhea.id()] {
        let r = env.exec(d, acc, json!([{"DexStorageDeposit": {"dex": dex}}]), "x", NEAR).await?;
        fails_with(&r, "E_BAD_OP");
        assert!(r.receipt_outcomes().iter().all(|o| o.executor_id != *env.dcl.id()));
    }

    // 4. the reclaim door: owner only, 1 yocto, then E_BAD_DEX for DCL and classic alike
    let s = format!(
        "{:?}",
        d.call(acc, "owner_reclaim_dex_storage").args_json(json!({"dex": env.dcl.id()})).transact().await
    );
    assert!(s.contains("MethodNameMismatch"));
    fails_with(
        &u.owner
            .call(acc, "owner_reclaim_dex_storage")
            .args_json(json!({"dex": env.dcl.id()}))
            .transact()
            .await?,
        "E_ONE_YOCTO",
    );
    for dex in [env.dcl.id(), env.rhea.id()] {
        let r = u
            .owner
            .call(acc, "owner_reclaim_dex_storage")
            .args_json(json!({"dex": dex}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(50))
            .transact()
            .await?;
        fails_with(&r, "E_BAD_DEX");
        assert!(r.receipt_outcomes().iter().all(|o| o.executor_id != *env.dcl.id()));
    }

    // 5. DexWithdraw on DCL still reaches the venue (an inner balance, CA4)
    let r = env
        .exec(
            d,
            acc,
            json!([{"DexWithdraw": {"dex": env.dcl.id(), "token": env.meme.id(), "amount": null}}]),
            "w",
            0,
        )
        .await?;
    assert!(r.receipt_outcomes().iter().any(|o| o.executor_id == *env.dcl.id()), "withdraw_asset sent");
    Ok(())
}

/// Every receipt of `r` on stderr (the outcome-table evidence: who ran it, ok or failed, its logs).
fn dump(tag: &str, r: &ExecutionFinalResult) {
    eprintln!("== {tag}: tx {}", if r.is_success() { "ok" } else { "FAILED" });
    for o in r.receipt_outcomes() {
        eprintln!("  {} {} {:?}", o.executor_id, if o.is_success() { "ok" } else { "FAILED" }, o.logs);
    }
    for f in r.receipt_failures() {
        eprintln!("  failure: {:?}", f.clone().into_result().err());
    }
}

async fn dcl_view(env: &Env, method: &str, args: Value) -> anyhow::Result<Value> {
    Ok(env.worker.view(env.dcl.id(), method).args_json(args).await?.json()?)
}

async fn view(env: &Env, acc: &AccountId, method: &str) -> anyhow::Result<Value> {
    Ok(env.worker.view(acc, method).await?.json()?)
}

/// Sandbox only: a full-access key patched onto `acc`, so a test can sign as the account itself what
/// an account made before DCL 2.4 did (its own DCL registration). The caller deletes it again.
async fn full_key(env: &Env, acc: &AccountId) -> anyhow::Result<(Account, SecretKey)> {
    let sk = SecretKey::from_random(KeyType::ED25519);
    env.worker.patch(acc).access_key(sk.public_key(), AccessKey::full_access()).transact().await?;
    Ok((Account::from_secret_key(acc.clone(), sk.clone(), &env.worker), sk))
}

/// `me` registers itself on DCL with the venue's minimum (`storage_balance_bounds`), as a pre-2.4
/// account's storage_deposit did (2.4.x has no storage_withdraw: the whole minimum stays).
async fn dcl_register_self(env: &Env, me: &Account) -> anyhow::Result<()> {
    let b: Value = dcl_view(env, "storage_balance_bounds", json!({})).await?;
    let min: u128 = b["min"].as_str().unwrap().parse()?;
    ok(me
        .call(env.dcl.id(), "storage_deposit")
        .args_json(json!({"account_id": me.id(), "registration_only": true}))
        .deposit(NearToken::from_yoctonear(min))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)
}

/// WP1 outcome row "receipt failure": a DCL buy from an unregistered 1.7.0 account whose min_out the
/// pool can't meet. DCL refuses in `ft_on_transfer` (E204), wrap.near's resolve refunds the whole
/// input to the account as wNEAR, and the settle unwraps it (`refund_unwrapped`): the input is back
/// as NEAR. No fee, the spend returned, nothing pending, still unregistered on DCL.
/// RED on 1.6.0 (NT_ACCOUNT_WASM=tests/fixtures/trading_account_v1_6_0.wasm): no `refund_unwrapped`,
/// the refund stays wNEAR (C70-35 is 1.7.0's).
#[tokio::test]
async fn dcl_buy_min_out_unmet_refunds() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let pid = env.dcl_pool().await?;
    let u = env.user("dclr", 3 * NEAR, (NEAR, 3 * NEAR)).await?;
    let (d, acc) = (&u.device, &u.account);
    assert!(env.dcl_storage(acc).await?.is_null());
    let (n0, w0) = (env.near_balance(acc).await?, env.ft_balance(env.wrap.id(), acc).await?);
    let f0 = env.near_balance(env.fees.id()).await?;
    let ops = env.dcl_buy_ops(&pid, NEAR / 2, 1_000 * NEAR, true);
    let r = env.exec(d, acc, ops, "r1", NEAR / 2 + fee(NEAR / 2) + STORAGE).await?;
    dump("buy, min_out unmet", &r);
    let (n1, w1) = (env.near_balance(acc).await?, env.ft_balance(env.wrap.id(), acc).await?);
    eprintln!("NEAR {n0} -> {n1}, wNEAR {w0} -> {w1}");
    let why = format!("{:?}", r.receipt_failures());
    assert!(
        r.receipt_failures().iter().all(|f| f.executor_id == *env.dcl.id()) && why.contains("E204"),
        "{why}"
    );
    let logs = r.logs();
    assert!(
        logs.iter().any(|l| l.contains("\"settled\"") && l.contains("\"used\":\"0\",\"fee\":\"0\"")),
        "{logs:?}"
    );
    assert!(
        logs.iter().any(|l| l.contains("\"refund_unwrapped\"")
            && l.contains("\"amount\":\"500000000000000000000000\",\"ok\":true")),
        "the refund comes back as NEAR: {logs:?}"
    );
    assert_eq!(w1, w0, "no wNEAR left behind");
    // the input is back: only the MEME registration (the route's StorageDeposit) and gas are spent
    assert!(n1 + STORAGE + NEAR / 50 > n0, "NEAR {n0} -> {n1}");
    assert_eq!(env.near_balance(env.fees.id()).await?, f0, "no fee");
    assert_eq!(view(&env, acc, "get_unwrap_pending").await?, json!("0"));
    assert_eq!(view(&env, acc, "get_orders").await?, json!([]));
    assert_eq!(view(&env, acc, "get_routes").await?, json!([]));
    assert_eq!(env.ft_balance(env.meme.id(), acc).await?, 0);
    assert!(env.dcl_storage(acc).await?.is_null(), "still not registered on DCL");
    Ok(())
}

/// WP1 outcome row "1.6.0 caller": an account on the frozen 1.6.0 code, registered on DCL from the
/// account itself (as every account before DCL 2.4 was) and holding an inner DCL balance, hops to
/// this build through `owner_upgrade` (the v170_upgrade.rs path). Before the hop the 1.6.0 doors
/// reach DCL and fail there (the red state); after it a DCL buy and sell settle, the reclaim door is
/// `E_BAD_DEX` with nothing sent, `DexStorageDeposit` `E_BAD_OP`, and `DexWithdraw` (withdraw_asset)
/// still returns the inner balance.
#[tokio::test]
async fn v160_dcl_registered_account_after_upgrade() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let pid = env.dcl_pool().await?;
    let u = env.user("dclold", 6 * NEAR, (NEAR, 3 * NEAR)).await?;
    let (d, acc, dcl, meme) = (&u.device, &u.account, env.dcl.id(), env.meme.id());
    assert_eq!(env.config(acc).await?["version"], "1.6.0");
    assert!(env.dcl_storage(acc).await?.is_null(), "1.6.0's init registration fails on DCL 2.4.x");

    // a pre-2.4 registration and an inner balance, made from the account itself: a full-access key
    // patched on in the sandbox only, removed again before the hop
    let (me, sk) = full_key(&env, acc).await?;
    dcl_register_self(&env, &me).await?;
    dcl_register_tokens(&me, dcl, &[meme]).await?;
    let inner: u128 = 7 * NEAR;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": acc, "amount": inner.to_string()}))
        .transact()
        .await?)?;
    ok(me
        .call(meme, "ft_transfer_call")
        .args_json(json!({"receiver_id": dcl, "amount": inner.to_string(), "msg": "\"Deposit\""}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(me.batch(acc).delete_key(sk.public_key()).transact().await?)?;
    let storage0 = env.dcl_storage(acc).await?;
    assert!(!storage0.is_null(), "registered on DCL");
    let assets = dcl_view(&env, "list_user_assets", json!({"account_id": acc})).await?;
    eprintln!("1.6.0: DCL storage {storage0}, inner {assets}");
    assert_eq!(assets[meme.as_str()], inner.to_string());
    assert_eq!(env.ft_balance(meme, acc).await?, 0);

    // red state, on 1.6.0: both DCL doors still send to DCL, which refuses (no storage_unregister,
    // no storage_withdraw on 2.4.x)
    let reclaim = |yocto| {
        u.owner
            .call(acc, "owner_reclaim_dex_storage")
            .args_json(json!({"dex": dcl}))
            .deposit(NearToken::from_yoctonear(yocto))
            .gas(Gas::from_tgas(50))
            .transact()
    };
    let r = reclaim(1).await?;
    dump("1.6.0 reclaim", &r);
    assert!(r.receipt_failures().iter().any(|f| f.executor_id == *dcl), "1.6.0 sends storage_unregister");
    let r = env.exec(d, acc, json!([{"DexStorageDeposit": {"dex": dcl}}]), "x0", NEAR).await?;
    dump("1.6.0 DexStorageDeposit", &r);
    assert!(r.receipt_failures().iter().any(|f| f.executor_id == *dcl), "1.6.0 sends the DCL batch");

    // the hop to this build
    let v170 = env.deploy_global(out("trading_account")).await?;
    ok(u.owner
        .call(acc, "owner_upgrade")
        .args_json(json!({"code_hash": v170}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    assert_eq!(env.config(acc).await?["version"], "1.7.0");

    // buy and sell through the live DCL settle (the account holds MEME storage from the mint)
    let r = okr(env
        .exec(d, acc, env.dcl_buy_ops(&pid, NEAR / 2, 1, false), "b1", NEAR / 2 + fee(NEAR / 2))
        .await?)?;
    dump("1.7.0 buy", &r);
    assert!(r
        .logs()
        .iter()
        .any(|l| l.contains("\"settled\"") && l.contains("\"used\":\"500000000000000000000000\"")));
    let got = env.ft_balance(meme, acc).await?;
    assert!(got > 0);
    let msg = json!({"Swap": {"pool_ids": [pid], "output_token": env.wrap.id(), "min_output_amount": "1",
        "skip_unwrap_near": true}})
    .to_string();
    let sell = json!([{"FtTransferCall": {"token": meme, "receiver_id": dcl, "amount": got.to_string(), "msg": msg,
        "gas": (100 * TGAS).to_string()}}]);
    let r = okr(env.exec(d, acc, sell, "s1", NEAR).await?)?;
    dump("1.7.0 sell", &r);
    assert!(r.logs().iter().any(|l| l.contains("\"settled\"")));
    assert_eq!(env.ft_balance(meme, acc).await?, 0);

    // the reclaim door: E_BAD_DEX, nothing sent, the 1.6.0 registration untouched
    let r = reclaim(1).await?;
    fails_with(&r, "E_BAD_DEX");
    assert!(r.receipt_outcomes().iter().all(|o| o.executor_id != *dcl), "nothing sent to DCL");
    let r = env.exec(d, acc, json!([{"DexStorageDeposit": {"dex": dcl}}]), "x1", NEAR).await?;
    fails_with(&r, "E_BAD_OP");
    assert!(r.receipt_outcomes().iter().all(|o| o.executor_id != *dcl), "nothing sent to DCL");
    assert_eq!(env.dcl_storage(acc).await?, storage0);

    // DexWithdraw returns the inner balance (withdraw_asset)
    let r = env
        .exec(d, acc, json!([{"DexWithdraw": {"dex": dcl, "token": meme, "amount": null}}]), "w1", 0)
        .await?;
    dump("1.7.0 DexWithdraw", &r);
    assert_eq!(env.ft_balance(meme, acc).await?, inner, "the inner balance came back");
    assert_eq!(dcl_view(&env, "list_user_assets", json!({"account_id": acc})).await?, json!({}));
    Ok(())
}

/// The amount out of the DCL `swap` event in `r`'s logs.
fn swap_out(r: &ExecutionFinalResult) -> u128 {
    let l = r
        .logs()
        .into_iter()
        .find(|l| l.contains("\"standard\":\"dcl.ref\"") && l.contains("\"swap\""))
        .unwrap();
    let v: Value = serde_json::from_str(l.trim_start_matches("EVENT_JSON:")).unwrap();
    v["data"][0]["amount_out"].as_str().unwrap().parse().unwrap()
}

/// WP1 outcome row "storage short on the output token" (a measurement on the live DCL code; nothing
/// in the account changed): a DCL buy into a token the account is NOT registered on, with no
/// StorageDeposit op. DCL swaps, its ft_transfer of the output fails ("not registered"), and the
/// output goes to DCL's lostfound (not the account's inner balance: it has none, being unregistered).
/// The account settles it as a fill (used = the input, the fee charged) and can't get it back:
/// `DexWithdraw` (withdraw_asset) is E100 "account not registered" and `withdraw_lostfound` is the DCL
/// owner's only (E002). The contrast: the same buy from an account registered on DCL (as 1.6.0's
/// were) parks the output in its inner balance, and `DexWithdraw` returns it.
#[tokio::test]
async fn dcl_buy_output_unregistered_measured() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let pid = env.dcl_pool().await?;
    let u = env.user("dclq", 3 * NEAR, (NEAR, 3 * NEAR)).await?;
    let (d, acc, dcl, meme) = (&u.device, &u.account, env.dcl.id(), env.meme.id());
    let meme_reg = || async {
        let v: Value = env
            .worker
            .view(meme, "storage_balance_of")
            .args_json(json!({"account_id": acc}))
            .await?
            .json()?;
        anyhow::Ok(!v.is_null())
    };
    assert!(!meme_reg().await?, "the account is not registered on the output token");
    assert!(env.dcl_storage(acc).await?.is_null());
    let (n0, w0) = (env.near_balance(acc).await?, env.ft_balance(env.wrap.id(), acc).await?);
    let f0 = env.near_balance(env.fees.id()).await?;
    let r =
        env.exec(d, acc, env.dcl_buy_ops(&pid, NEAR / 2, 1, false), "q1", NEAR / 2 + fee(NEAR / 2)).await?;
    dump("buy, output unregistered", &r);
    let (n1, w1) = (env.near_balance(acc).await?, env.ft_balance(env.wrap.id(), acc).await?);
    eprintln!("NEAR {n0} -> {n1}, wNEAR {w0} -> {w1}, fee {}", env.near_balance(env.fees.id()).await? - f0);
    for (m, a) in [
        ("list_user_assets", json!({"account_id": acc})),
        ("get_lostfound", json!({"token_id": meme})),
        ("list_lostfound", json!({})),
        ("get_lostfound_count", json!({})),
    ] {
        eprintln!("dcl {m} {:?}", dcl_view(&env, m, a).await);
    }
    let out = swap_out(&r);
    let why = format!("{:?}", r.receipt_failures());
    assert!(why.contains("is not registered"), "the output transfer failed: {why}");
    assert!(r.logs().iter().any(|l| l.contains("\"settled\"")
        && l.contains(&format!("\"used\":\"{}\",\"fee\":\"{}\"", NEAR / 2, fee(NEAR / 2)))));
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(NEAR / 2), "the fee is charged");
    assert_eq!(env.ft_balance(meme, acc).await?, 0, "nothing delivered");
    assert_eq!(dcl_view(&env, "list_user_assets", json!({"account_id": acc})).await?, json!({}));
    assert_eq!(dcl_view(&env, "get_lostfound", json!({"token_id": meme})).await?, json!(out.to_string()));
    assert_eq!(dcl_view(&env, "list_lostfound", json!({})).await?, json!({meme.as_str(): out.to_string()}));

    // the account can't get it back: withdraw_asset needs a DCL registration (E100), registered on
    // MEME or not (registered here from outside: a StorageDeposit op alone is E_STORAGE_TARGET, only
    // a swap's tokens are targets), and withdraw_lostfound is the DCL owner's (E002)
    let wd = json!([{"DexWithdraw": {"dex": dcl, "token": meme, "amount": null}}]);
    let r = env.exec(d, acc, wd.clone(), "q2", 0).await?;
    dump("DexWithdraw, not registered on MEME", &r);
    assert!(format!("{:?}", r.receipt_failures()).contains("E100: account not registered"));
    let s = json!([{"StorageDeposit": {"token": meme, "amount": STORAGE.to_string()}}]);
    fails_with(&env.exec(d, acc, s, "q3", STORAGE).await?, "E_STORAGE_TARGET");
    ok(env.meme.call("mint").args_json(json!({"account_id": acc, "amount": "0"})).transact().await?)?;
    assert!(meme_reg().await?);
    let r = env.exec(d, acc, wd.clone(), "q4", 0).await?;
    dump("DexWithdraw, registered on MEME", &r);
    assert!(format!("{:?}", r.receipt_failures()).contains("E100: account not registered"));
    let o = u
        .owner
        .call(dcl, "withdraw_lostfound")
        .args_json(json!({"token_id": meme}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?;
    dump("withdraw_lostfound signed by the account's owner wallet", &o);
    fails_with(&o, "E002");
    assert_eq!(env.ft_balance(meme, acc).await?, 0, "still nothing back");
    assert_eq!(dcl_view(&env, "get_lostfound", json!({"token_id": meme})).await?, json!(out.to_string()));

    // contrast: a second account, registered on DCL as a pre-2.4 account was, makes the same buy
    let v = env.user("dclv", 3 * NEAR, (NEAR, 3 * NEAR)).await?;
    let (me, sk) = full_key(&env, &v.account).await?;
    dcl_register_self(&env, &me).await?;
    ok(me.batch(&v.account).delete_key(sk.public_key()).transact().await?)?;
    // (the output's ft_transfer to the account still fails: it is not registered on MEME)
    let r = env
        .exec(
            &v.device,
            &v.account,
            env.dcl_buy_ops(&pid, NEAR / 2, 1, false),
            "v1",
            NEAR / 2 + fee(NEAR / 2),
        )
        .await?;
    dump("buy, output unregistered, account registered on DCL", &r);
    assert!(r.is_success());
    let out2 = swap_out(&r);
    let inner = dcl_view(&env, "list_user_assets", json!({"account_id": v.account})).await?;
    eprintln!(
        "registered account: inner {inner}, lostfound {:?}",
        dcl_view(&env, "list_lostfound", json!({})).await
    );
    assert_eq!(inner, json!({meme.as_str(): out2.to_string()}), "parked in its inner balance");
    assert_eq!(dcl_view(&env, "get_lostfound", json!({"token_id": meme})).await?, json!(out.to_string()));
    ok(env.meme.call("mint").args_json(json!({"account_id": v.account, "amount": "0"})).transact().await?)?;
    let r = env.exec(&v.device, &v.account, wd, "v2", 0).await?;
    dump("DexWithdraw, account registered on DCL", &r);
    assert_eq!(env.ft_balance(meme, &v.account).await?, out2, "withdraw_asset returns it");
    Ok(())
}
