//! v1.7 (C70-40, partner-api.md P4): the builder fee on top, on a real chain (real wrap.near + Rhea): the approval
//! door, a fire and a trade paying the builder, an approval lowered or revoked after placing, a request past the
//! approval, nothing charged on a failed swap, the same fee rule on a partial fill and a fee hop, the below-RESERVE
//! skip, a key that can't approve, and the factory's one approval at creation. Each settle's gas is printed as
//! `GAS <shape>` and held to its budget: `settle_gas_row`.
//!
//! RED at bd70765ce (NT_ACCOUNT_WASM, NT_FACTORY_WASM): no `owner_approve_builder`, `get_builders` or `builder` there.
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId};
use serde_json::{json, Value};

/// ~90 N at the sandbox pool (1000 N : 1M MEME).
const MEME_IN: u128 = 100_000 * 1_000_000_000_000_000_000;
/// One N of wNEAR bought through Rhea.
const BUY: u128 = NEAR;
/// The builder's rate in the rows: 0.5% (tenths of a basis point).
const F: u32 = 500;

fn fee_of(base: u128, f: u32) -> u128 {
    base / 100_000 * u128::from(f) + base % 100_000 * u128::from(f) / 100_000
}

fn builder(b: &Account, f: u32) -> Value {
    json!({"b": b.id(), "f": f})
}

async fn approve(u: &User, b: &AccountId, max_fee: u32) -> anyhow::Result<ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, "owner_approve_builder")
        .args_json(json!({"builder": b, "max_fee": max_fee}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)
}

async fn get_builders(env: &Env, u: &User) -> anyhow::Result<Vec<Value>> {
    Ok(env.worker.view(&u.account, "get_builders").await?.json()?)
}

async fn max_builder_fee(env: &Env, u: &User, b: &AccountId) -> anyhow::Result<u32> {
    Ok(env.worker.view(&u.account, "max_builder_fee").args_json(json!({"builder": b})).await?.json()?)
}

fn event(r: &ExecutionFinalResult, name: &str) -> Option<Value> {
    let tag = format!("\"event\":\"{name}\"");
    r.logs()
        .iter()
        .find(|l| l.contains(&tag))
        .map(|l| serde_json::from_str::<Value>(l.trim_start_matches("EVENT_JSON:")).unwrap()["data"].clone())
}

fn no_failures(r: &ExecutionFinalResult) {
    assert!(r.receipt_failures().is_empty() && r.is_success(), "{:?}", r.receipt_failures());
}

async fn relayer(env: &Env, u: &User) -> anyhow::Result<Account> {
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": (5 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    Ok(Account::from_secret_key(u.account.clone(), sk, &env.worker))
}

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
    Ok(u)
}

async fn place_buy(env: &Env, u: &User, b: Option<Value>) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let mut a = json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": BUY.to_string(),
        "min_out": "1", "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(),
        "dexes": [env.rhea.id()]});
    if let Some(b) = b {
        a["builder"] = b;
    }
    let r = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(a)
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    Ok(r.json::<String>()?.parse()?)
}

async fn fire(
    by: &Account,
    u: &User,
    id: u64,
    ops: Value,
    extra: Option<Value>,
) -> anyhow::Result<ExecutionFinalResult> {
    let mut a = json!({"order_id": id.to_string(), "ops": ops, "revision": "0"});
    if let Some(b) = extra {
        a["builder"] = b;
    }
    Ok(by.call(&u.account, "execute_order").args_json(a).gas(Gas::from_tgas(300)).transact().await?)
}

// ======================= the approval door =======================

/// One door: the owner's wallet at 1 yocto; 1% at most; 0 revokes; at most 10 approvals (a revoke frees a slot, a
/// change of one held never counts); the views read what the door wrote.
#[tokio::test]
async fn approval_door_cap_revoke_ten_max() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("door", 3 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    let r = okr(approve(&u, p.id(), 700).await?)?;
    let e = event(&r, "builder_approved").expect("event");
    assert_eq!(e, json!({"builder": p.id(), "max_fee": 700, "old_max_fee": 0}));
    assert_eq!(get_builders(&env, &u).await?, vec![json!({"builder": p.id(), "max_fee": 700})]);
    assert_eq!(max_builder_fee(&env, &u, p.id()).await?, 700);
    fails_with(&approve(&u, p.id(), 1_001).await?, "E_BUILDER_FEE");
    assert_eq!(max_builder_fee(&env, &u, p.id()).await?, 700, "a refused raise changes nothing");
    fails_with(&approve(&u, &u.account, 10).await?, "E_BUILDER");
    let no_yocto = u
        .owner
        .call(&u.account, "owner_approve_builder")
        .args_json(json!({"builder": p.id(), "max_fee": 1}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?;
    assert!(no_yocto.is_failure(), "1 yocto is the wallet's confirmation");
    let stranger = sub(&env.root, "stranger", NEAR).await?;
    let by_stranger = stranger
        .call(&u.account, "owner_approve_builder")
        .args_json(json!({"builder": p.id(), "max_fee": 1000}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?;
    assert!(by_stranger.is_failure());
    // nine more fill the ten; the eleventh is refused; a change of one held and a revoke are not
    for i in 1..10 {
        ok(approve(&u, &format!("b{i}.near").parse()?, 10).await?)?;
    }
    fails_with(&approve(&u, &"b11.near".parse()?, 10).await?, "E_BUILDERS_FULL");
    ok(approve(&u, &"b1.near".parse()?, 20).await?)?;
    ok(approve(&u, p.id(), 0).await?)?;
    assert_eq!(max_builder_fee(&env, &u, p.id()).await?, 0);
    assert_eq!(get_builders(&env, &u).await?.len(), 9);
    ok(approve(&u, &"b11.near".parse()?, 10).await?)?;
    assert_eq!(get_builders(&env, &u).await?.len(), 10);
    Ok(())
}

/// A device key has no way to approve or raise: the door isn't on its key, and `Op` has no such op
/// (deny_unknown_fields). Nor can a device pass the door by calling itself.
#[tokio::test]
async fn device_cannot_approve() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("dev", 3 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    let r = u
        .device
        .call(&u.account, "owner_approve_builder")
        .args_json(json!({"builder": p.id(), "max_fee": 1000}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await;
    assert!(r.is_err() || r.unwrap().is_failure(), "the device key can't call the door");
    let ops = json!([{"ApproveBuilder": {"builder": p.id(), "max_fee": 1000}}]);
    assert!(env.exec(&u.device, &u.account, ops, "a1", 0).await?.is_failure(), "no such Op");
    assert!(get_builders(&env, &u).await?.is_empty());
    Ok(())
}

// ======================= trades =======================

/// A buy pays the builder `f` of our fee's base (the input), next to our fee, in the settle; the day's spend counts
/// both. Printed: the settle's gas.
#[tokio::test]
async fn buy_pays_the_builder() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("buy", 3 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    ok(approve(&u, p.id(), F).await?)?;
    let (p0, f0) = (env.near_balance(p.id()).await?, env.near_balance(env.fees.id()).await?);
    let (ours, theirs) = (fee(BUY), fee_of(BUY, F));
    let r = env
        .exec_b(&u, env.buy_ops(BUY, 1, true), "b1", BUY + 2 * STORAGE + ours + theirs, builder(&p, F))
        .await?;
    no_failures(&r);
    assert_eq!(env.near_balance(p.id()).await? - p0, theirs, "the builder is paid");
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, ours, "ours is unchanged");
    let e = event(&r, "execute").expect("execute");
    assert_eq!(
        (e["fee"].as_str(), e["builder_fee"].as_str()),
        (Some(ours.to_string().as_str()), Some(theirs.to_string().as_str()))
    );
    let s = event(&r, "settled").expect("settled");
    assert_eq!(s["fee"], json!(ours.to_string()));
    assert_eq!(s["builder"], json!(p.id()));
    assert_eq!(s["builder_fee"], json!(theirs.to_string()));
    assert_eq!(s["spend_returned"], json!("0"));
    settle_gas_row("classic buy (on_swap_settled)", &r, "settled", 11.0, 2);
    // the same trade without a builder: no field, no transfer
    let r = env.exec(&u.device, &u.account, env.buy_ops(BUY / 10, 1, false), "b2", BUY).await?;
    no_failures(&r);
    let s = event(&r, "settled").expect("settled");
    assert!(s.get("builder").is_none(), "{s}");
    settle_gas_row("classic buy, no builder (on_swap_settled)", &r, "settled", 10.0, 1);
    Ok(())
}

/// Requested above the approval: the approval. Not approved, or revoked: nothing charged and the trade still runs.
/// `f` past the compiled 1%: refused before anything moves. `f` 0: as no builder.
#[tokio::test]
async fn charge_is_the_lower_of_the_request_and_the_approval() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("low", 9 * NEAR, (3 * NEAR, 30 * NEAR)).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    let max_in = 2 * BUY;
    // not approved
    let p0 = env.near_balance(p.id()).await?;
    let r = env.exec_b(&u, env.buy_ops(BUY, 1, true), "l1", max_in, builder(&p, F)).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(p.id()).await?, p0, "not approved: nothing");
    assert!(event(&r, "settled").unwrap().get("builder").is_none());
    assert!(env.ft_balance(env.meme.id(), &u.account).await? > 0, "the trade ran");
    // approved lower than asked
    ok(approve(&u, p.id(), 100).await?)?;
    let r = env.exec_b(&u, env.buy_ops(BUY, 1, false), "l2", max_in, builder(&p, F)).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(p.id()).await? - p0, fee_of(BUY, 100), "the approval bounds it");
    // asked lower than approved
    let p1 = env.near_balance(p.id()).await?;
    let r = env.exec_b(&u, env.buy_ops(BUY, 1, false), "l3", max_in, builder(&p, 7)).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(p.id()).await? - p1, fee_of(BUY, 7), "the request bounds it");
    // revoked
    ok(approve(&u, p.id(), 0).await?)?;
    let p2 = env.near_balance(p.id()).await?;
    let r = env.exec_b(&u, env.buy_ops(BUY, 1, false), "l4", max_in, builder(&p, F)).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(p.id()).await?, p2, "revoked: nothing");
    // refused
    let r = env.exec_b(&u, env.buy_ops(BUY, 1, false), "l5", max_in, builder(&p, 1_001)).await?;
    fails_with(&r, "E_BUILDER_FEE");
    let r = env
        .exec_b(&u, env.buy_ops(BUY, 1, false), "l6", max_in, json!({"b": p.id(), "f": 1, "x": 1}))
        .await?;
    fails_with(&r, "E_BUILDER");
    let r = env.exec_b(&u, env.buy_ops(BUY, 1, false), "l7", max_in, json!({"b": p.id(), "f": 0})).await?;
    no_failures(&r);
    assert!(event(&r, "settled").unwrap().get("builder").is_none());
    Ok(())
}

/// A swap that fails (the pool can't meet the min_out): nothing charged, both reserves back.
#[tokio::test]
async fn failed_swap_charges_nothing() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("fail", 3 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    ok(approve(&u, p.id(), F).await?)?;
    let (p0, f0) = (env.near_balance(p.id()).await?, env.near_balance(env.fees.id()).await?);
    let r = env.exec_b(&u, env.buy_ops(BUY, u128::MAX / 2, true), "f1", 2 * BUY, builder(&p, F)).await?;
    let s = event(&r, "settled").expect("settled");
    assert_eq!(s["used"], json!("0"));
    assert_eq!(s["builder_fee"], json!("0"));
    assert_eq!(env.near_balance(p.id()).await?, p0);
    assert_eq!(env.near_balance(env.fees.id()).await?, f0);
    assert_eq!(s["spend_returned"], json!((BUY + fee(BUY) + fee_of(BUY, F)).to_string()));
    settle_gas_row("classic buy, failed swap (on_swap_settled)", &r, "settled", 11.0, 0);
    Ok(())
}

/// DCL and Plach buys settle in the same `on_swap_settled`, on the same base (DCL: the wNEAR input; Plach: the native
/// deposit, `SwapProof::PlachNear`).
#[tokio::test]
async fn dcl_and_plach_buys_pay_the_builder() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let pid = env.dcl_pool().await?;
    let u = env.user("dclb", 3 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    ok(approve(&u, p.id(), F).await?)?;
    let amt = BUY / 10;
    let p0 = env.near_balance(p.id()).await?;
    let r = env.exec_b(&u, env.dcl_buy_ops(&pid, amt, 1, true), "d1", 2 * BUY, builder(&p, F)).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(p.id()).await? - p0, fee_of(amt, F));
    settle_gas_row("DCL buy (on_swap_settled)", &r, "settled", 11.0, 2);
    // the venue is mocks/mock-plach at the allowlisted id: a deposit_near it takes
    ok(env.root.transfer_near(env.plach.id(), NearToken::from_near(3)).await?)?;
    let plach = env.plach.deploy(&out("mock_plach")).await?.into_result()?;
    ok(plach.call("new").transact().await?)?;
    let m = json!({"operations": [
        {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AQAAAA==", "asset_in": "near", "asset_out": format!("nep141:{}", env.meme.id()), "amount": {"Amount": {"ExactIn": amt.to_string()}}, "constraint": "5"}},
        {"Withdraw": {"asset_id": format!("nep141:{}", env.meme.id()), "amount": {"Full": {"at_least": "5"}}, "to": null, "rescue_address": null}}],
        "referrer": env.fees.id()}).to_string();
    let ops = json!([
        {"PlachRegisterAssets": {"dex": env.plach.id(), "asset_ids": ["near", format!("nep141:{}", env.meme.id())]}},
        {"PlachDepositNear": {"dex": env.plach.id(), "amount": amt.to_string(), "msg": m, "gas": (240 * TGAS).to_string()}}]);
    let p1 = env.near_balance(p.id()).await?;
    // W24: its run, 282 + GAS_BUILDER 1, is past 300 - GAS_OVERHEAD 28: the clients' attach (the builder's 1 rides
    // in their margin)
    let tgas = ceiling::client_tgas(&ops);
    let r = env.exec_b_tgas(&u, ops, "d2", 2 * BUY, builder(&p, F), tgas).await?;
    let s = event(&r, "settled").expect("settled");
    assert_eq!(s["builder_fee"], json!(fee_of(amt, F).to_string()), "{s}");
    assert_eq!(env.near_balance(p.id()).await? - p1, fee_of(amt, F));
    settle_gas_row("Plach buy (on_swap_settled)", &r, "settled", 11.0, 2);
    Ok(())
}

/// A sell: the same base as ours (the min_out bound), at the settle, with the account's NEAR paying (no hop).
#[tokio::test]
async fn sell_pays_the_builder() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = holder(&env, "sell", 2 * NEAR).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    ok(approve(&u, p.id(), F).await?)?;
    let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let (p0, f0) = (env.near_balance(p.id()).await?, env.near_balance(env.fees.id()).await?);
    let r =
        env.exec_b(&u, env.sell_ops(MEME_IN / 100, min / 100, false), "s1", fee(min), builder(&p, F)).await?;
    no_failures(&r);
    assert_eq!(env.near_balance(p.id()).await? - p0, fee_of(min / 100, F));
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min / 100));
    settle_gas_row("classic sell to wNEAR (on_swap_settled)", &r, "settled", 11.0, 2);
    Ok(())
}

/// A low-native sell: the account's NEAR can't pay the two fees now; the hop collects both from the proceeds, native
/// and wNEAR. Partial: pro rata on what filled, as ours.
#[tokio::test]
async fn fee_hop_collects_both() -> anyhow::Result<()> {
    for (i, unwrap) in [true, false].into_iter().enumerate() {
        let env = Env::new().await?;
        let u = holder(&env, &format!("hop{i}"), 6 * NEAR / 10).await?;
        let p = sub(&env.root, "partner", NEAR).await?;
        ok(approve(&u, p.id(), F).await?)?;
        let quote = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
        let min = quote * 99 / 100;
        let (p0, f0) = (env.near_balance(p.id()).await?, env.near_balance(env.fees.id()).await?);
        let r = env
            .exec_b(
                &u,
                env.sell_ops(MEME_IN, min, unwrap),
                "h1",
                fee(min) + fee_of(min, F) + 1,
                builder(&p, F),
            )
            .await?;
        no_failures(&r);
        assert_eq!(env.near_balance(p.id()).await? - p0, fee_of(min, F), "builder paid");
        assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee(min), "ours paid");
        settle_gas_row(
            &format!("sell, fee hop, native {unwrap} (settling callback)"),
            &r,
            "settled",
            11.0,
            2,
        );
    }
    // partial: half the input filled
    let env = Env::new().await?;
    let u = holder(&env, "hopp", 4 * NEAR / 10).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    ok(approve(&u, p.id(), F).await?)?;
    let half = MEME_IN / 2;
    let quote = env.expected_out(env.meme.id(), half, env.wrap.id()).await?;
    let min = quote * 99 / 100;
    let ops = json!([{"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.rhea.id(), "amount": MEME_IN.to_string(),
        "msg": env.rhea_msg(env.meme.id(), env.wrap.id(), half, min, true), "gas": (150 * TGAS).to_string()}}]);
    let p0 = env.near_balance(p.id()).await?;
    let r = env.exec_b(&u, ops, "h2", fee(min) + fee_of(min, F) + 1, builder(&p, F)).await?;
    no_failures(&r);
    let s = event(&r, "settled").expect("settled");
    let (ours, theirs) =
        (s["fee"].as_str().unwrap().parse::<u128>()?, s["builder_fee"].as_str().unwrap().parse::<u128>()?);
    assert!(theirs > 0 && theirs <= fee_of(min, F), "the half's min_out bounds it: {s}");
    assert!((theirs * 2).abs_diff(ours) <= 1, "one base, half our rate: {s}");
    assert_eq!(env.near_balance(p.id()).await? - p0, theirs);
    Ok(())
}

/// A venue that reports part of its input unused (`mocks/mock-venue` at a Rhea classic id): the builder pays on what
/// filled, as ours. Buy: `f` of the wNEAR used. Sell: `f` of the min_out scaled to what was used.
#[tokio::test]
async fn partial_fill_charges_on_what_filled() -> anyhow::Result<()> {
    let wasm = std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"));
    let env = Env::new_with_dexes(
        wasm,
        None,
        vec![json!({"id": format!("rc.{}", "test.near"), "kind": "RheaClassic"})],
    )
    .await?;
    let rc = sub(&env.root, "rc", 12 * NEAR).await?;
    let c = rc.deploy(&out("mock_venue")).await?.into_result()?;
    ok(c.call("new").transact().await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": rc.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    ok(env.meme.call("mint").args_json(json!({"account_id": rc.id(), "amount": "0"})).transact().await?)?;
    let u = env.user("part", 8 * NEAR, (3 * NEAR, 30 * NEAR)).await?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": u.account, "amount": MEME_IN.to_string()}))
        .transact()
        .await?)?;
    let p = sub(&env.root, "partner", NEAR).await?;
    ok(approve(&u, p.id(), F).await?)?;
    let set = |unused: u128| {
        c.call("set")
            .args_json(
                json!({"mode": "", "out": null, "pay": "0", "unused": unused.to_string(), "refund": "0"}),
            )
            .transact()
    };
    // a buy: 40% unused
    ok(set(BUY * 4 / 10).await?)?;
    let ops = json!([{"NearDeposit": {"amount": BUY.to_string()}},
        {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": rc.id(), "amount": BUY.to_string(),
        "msg": env.rhea_msg(env.wrap.id(), env.meme.id(), BUY, 1, false), "gas": (100 * TGAS).to_string()}}]);
    let p0 = env.near_balance(p.id()).await?;
    let r = env.exec_b(&u, ops, "b1", 2 * BUY, builder(&p, F)).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let s = event(&r, "settled").expect("settled");
    assert_eq!(s["used"], json!((BUY * 6 / 10).to_string()), "{s}");
    assert_eq!(s["builder_fee"], json!(fee_of(BUY * 6 / 10, F).to_string()), "{s}");
    assert_eq!(s["fee"], json!(fee(BUY * 6 / 10).to_string()), "{s}");
    assert_eq!(env.near_balance(p.id()).await? - p0, fee_of(BUY * 6 / 10, F));
    settle_gas_row("classic buy, 60% filled (on_swap_settled)", &r, "settled", 11.0, 2);
    // a sell: 40% unused
    let (amt, min) = (10u128.pow(21), BUY);
    ok(set(amt * 4 / 10).await?)?;
    let ops = json!([{"FtTransferCall": {"token": env.meme.id(), "receiver_id": rc.id(), "amount": amt.to_string(),
        "msg": env.rhea_msg(env.meme.id(), env.wrap.id(), amt, min, false), "gas": (100 * TGAS).to_string()}}]);
    let p1 = env.near_balance(p.id()).await?;
    let r = env.exec_b(&u, ops, "s1", BUY, builder(&p, F)).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let s = event(&r, "settled").expect("settled");
    assert_eq!(s["used"], json!((amt * 6 / 10).to_string()), "{s}");
    assert_eq!(s["builder_fee"], json!(fee_of(min * 6 / 10, F).to_string()), "{s}");
    assert_eq!(s["fee"], json!(fee(min * 6 / 10).to_string()), "{s}");
    assert_eq!(env.near_balance(p.id()).await? - p1, fee_of(min * 6 / 10, F));
    settle_gas_row("classic sell, 60% filled (on_swap_settled)", &r, "settled", 11.0, 2);
    Ok(())
}

/// Below RESERVE at the settle (the owner withdrew while the swap ran, the accepted race): both fees are skipped and
/// logged, the trade stands, both reserves go back to the day. Order on the chain: the device's execute is a local
/// receipt (signer = receiver, its block), the owner's withdraw arrives a block later, and the settle is four receipts
/// after the execute, so both are sent at once with no wait to race. 50 N at 1% each: each fee (0.5 N) is past the
/// 0.3 N left above RESERVE. The execute's 300 TGas is bought up front at the pessimistic price (about 0.2 N, measured:
/// a 0.05 N margin overdrew the account), so 0.3 N stays a withdraw that fits and is at most what the refunds return.
#[tokio::test]
async fn below_reserve_skips_and_logs() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("res", 55 * NEAR, (60 * NEAR, 100 * NEAR)).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    ok(approve(&u, p.id(), 1_000).await?)?;
    let amount = 50 * NEAR;
    let (ours, theirs) = (fee(amount), fee_of(amount, 1_000));
    let (p0, f0) = (env.near_balance(p.id()).await?, env.near_balance(env.fees.id()).await?);
    let exp = env.now_ns().await? + 60_000_000_000;
    let l = liquid(&env, &u.account).await?;
    let leave = RESERVE + 3 * NEAR / 10;
    let tx = u
        .device
        .call(&u.account, "execute")
        .args_json(json!({"ops": env.buy_ops(amount, 1, true), "client_order_id": "r1", "expires_at_ns": exp.to_string(),
            "max_in_yocto": (amount + ours + theirs + NEAR / 10).to_string(), "builder": builder(&p, 1_000)}))
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    let w = u
        .owner
        .call(&u.account, "owner_withdraw")
        .args_json(json!({"token": null, "amount": (l - amount - leave).to_string(), "to": u.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact_async()
        .await?;
    // `status` turns Ready when the tx's value is known, before its later receipts ran: the settle is read off the
    // logs, so poll until it is there.
    let (mut r, mut w_done) = (None, None);
    for _ in 0..600 {
        if let std::task::Poll::Ready(x) = tx.status().await? {
            if event(&x, "settled").is_some() || x.is_failure() {
                r = Some(x);
            }
        }
        if let std::task::Poll::Ready(x) = w.status().await? {
            w_done = Some(x);
        }
        if r.is_some() && w_done.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let (r, w) = (r.expect("the execute settled"), w_done.expect("the withdraw finished"));
    assert!(w.is_success(), "{:?}", w.failures());
    assert!(r.is_success(), "{:?}", r.failures());
    let s = event(&r, "settled")
        .unwrap_or_else(|| panic!("no settle: {:?} {:?}", r.logs(), r.receipt_failures()));
    assert_eq!(s["used"], json!(amount.to_string()), "the trade stands: {s}");
    let b = event(&r, "builder_fee_skipped")
        .unwrap_or_else(|| panic!("the race reaches the settle: {:?}", r.logs()));
    assert_eq!(
        b,
        json!({"client_order_id": "r1", "builder": p.id(), "fee": theirs.to_string(), "reason": "reserve"})
    );
    assert_eq!(event(&r, "fee_skipped").expect("ours too")["reason"], json!("reserve"));
    assert_eq!((s["fee"].as_str(), s["builder_fee"].as_str()), (Some("0"), Some("0")));
    assert_eq!(s["spend_returned"], json!((ours + theirs).to_string()));
    assert_eq!((env.near_balance(p.id()).await?, env.near_balance(env.fees.id()).await?), (p0, f0));
    Ok(())
}

// ======================= orders =======================

/// An order stores its builder (the view shows it); each fire charges the lower of the stored `f` and the approval
/// then: as placed, lowered, revoked (the order still fires). A fire can't add one: `execute_order` reads the stored
/// record only. The side record goes with the order, on a fill and on a cancel.
#[tokio::test]
async fn order_fire_pays_by_the_approval_at_the_fire() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("ord", 8 * NEAR, (3 * NEAR, 30 * NEAR)).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    ok(approve(&u, p.id(), F).await?)?;
    let by = relayer(&env, &u).await?;
    let a = place_buy(&env, &u, Some(builder(&p, F))).await?;
    let v: Value = env
        .worker
        .view(&u.account, "get_order")
        .args_json(json!({"order_id": a.to_string()}))
        .await?
        .json()?;
    assert_eq!(v["builder"], builder(&p, F), "the view shows it");
    let b = place_buy(&env, &u, Some(builder(&p, F))).await?;
    let c = place_buy(&env, &u, Some(builder(&p, F))).await?;
    let d = place_buy(&env, &u, None).await?;
    let e = place_buy(&env, &u, Some(builder(&p, F))).await?;
    let plain: Value = env
        .worker
        .view(&u.account, "get_order")
        .args_json(json!({"order_id": d.to_string()}))
        .await?
        .json()?;
    assert!(plain.get("builder").is_none(), "{plain}");

    // as placed
    let p0 = env.near_balance(p.id()).await?;
    let r = okr(fire(&by, &u, a, env.buy_ops(BUY, 1, true), None).await?)?;
    assert_eq!(env.near_balance(p.id()).await? - p0, fee_of(BUY, F));
    let s = event(&r, "settled").unwrap();
    assert_eq!(s["builder_fee"], json!(fee_of(BUY, F).to_string()));
    settle_gas_row("order buy fire (on_swap_settled, order_filled)", &r, "settled", 11.0, 2);

    // lowered after placing
    ok(approve(&u, p.id(), 100).await?)?;
    let p1 = env.near_balance(p.id()).await?;
    ok(fire(&by, &u, b, env.buy_ops(BUY, 1, true), None).await?)?;
    assert_eq!(env.near_balance(p.id()).await? - p1, fee_of(BUY, 100), "the lower");

    // revoked: fires, nothing charged
    ok(approve(&u, p.id(), 0).await?)?;
    let p2 = env.near_balance(p.id()).await?;
    let r = okr(fire(&by, &u, c, env.buy_ops(BUY, 1, true), None).await?)?;
    assert_eq!(env.near_balance(p.id()).await?, p2);
    assert!(event(&r, "order_filled").is_some(), "it still fills");

    // a fire can't add a builder
    ok(approve(&u, p.id(), F).await?)?;
    let p3 = env.near_balance(p.id()).await?;
    ok(fire(&by, &u, d, env.buy_ops(BUY, 1, true), Some(builder(&p, F))).await?)?;
    assert_eq!(env.near_balance(p.id()).await?, p3, "the stored order had none");

    // the records go with the orders
    let side = |id: u64| [b"ob".as_slice(), &id.to_le_bytes()[..]].concat();
    assert!(env.worker.view_state(&u.account).prefix(&side(e)).await?.contains_key(&side(e)), "e is open");
    ok(u.device
        .call(&u.account, "cancel_order")
        .args_json(json!({"order_id": e.to_string()}))
        .gas(Gas::from_tgas(20))
        .transact()
        .await?)?;
    let st = env.worker.view_state(&u.account).prefix(b"ob").await?;
    assert!(st.is_empty(), "no builder record left: {:?}", st.keys().collect::<Vec<_>>());
    Ok(())
}

/// The storage each record costs the account (printed: the report's numbers), at 1e19 yocto per byte. The account pays:
/// the doors check RESERVE after it.
#[tokio::test]
async fn storage_per_approval_and_order() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("stor", 3 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    let before = env.worker.view_account(&u.account).await?.storage_usage;
    ok(approve(&u, p.id(), F).await?)?;
    let one = env.worker.view_account(&u.account).await?.storage_usage;
    println!("STORAGE first approval of `{}`: {} B", p.id(), one - before);
    ok(approve(&u, &"a-builder-account-of-sixty-four-bytes-the-account-id-limit1.near".parse()?, F).await?)?;
    let two = env.worker.view_account(&u.account).await?.storage_usage;
    println!("STORAGE a further approval, 64 B account: {} B", two - one);
    let x = place_buy(&env, &u, None).await?;
    let plain = env.worker.view_account(&u.account).await?.storage_usage;
    let y = place_buy(&env, &u, Some(builder(&p, F))).await?;
    let first = env.worker.view_account(&u.account).await?.storage_usage;
    let z = place_buy(&env, &u, Some(builder(&p, F))).await?;
    let next = env.worker.view_account(&u.account).await?.storage_usage;
    println!(
        "STORAGE a plain order {} B; with builder: first {} B over it, next {} B over it ({x} {y} {z})",
        plain - two,
        (first - plain) as i64 - (plain - two) as i64,
        (next - first) as i64 - (plain - two) as i64
    );
    Ok(())
}

// ======================= the factory =======================

/// Factory 1.4.0's `create_account` carries one approval, applied by the account's `init`; refused with the same
/// codes otherwise (`E_BUILDER_FEE` past 1%, `E_BUILDER` for the account itself).
#[tokio::test]
async fn factory_create_with_an_approval() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let p = sub(&env.root, "partner", NEAR).await?;
    let create = |owner: Account, a: Value| {
        let f = env.factory.id().clone();
        async move {
            let sk = SecretKey::from_random(KeyType::ED25519);
            owner
                .call(&f, "create_account")
                .args_json(json!({"device_public_key": sk.public_key(), "caps": caps_json((NEAR, 2 * NEAR)), "approve_builder": a}))
                .deposit(NearToken::from_near(3))
                .gas(CREATE_GAS)
                .transact()
                .await
        }
    };
    let o = sub(&env.root, "own1", 10 * NEAR).await?;
    let r = create(o.clone(), json!({"builder": p.id(), "max_fee": 250})).await?;
    env.created(r)?;
    let acc = env.account_for(o.id()).await?;
    let got: Vec<Value> = env.worker.view(&acc, "get_builders").await?.json()?;
    assert_eq!(got, vec![json!({"builder": p.id(), "max_fee": 250})]);
    let m: u32 =
        env.worker.view(&acc, "max_builder_fee").args_json(json!({"builder": p.id()})).await?.json()?;
    assert_eq!(m, 250);

    let o = sub(&env.root, "own2", 10 * NEAR).await?;
    let r = create(o.clone(), json!({"builder": p.id(), "max_fee": 1_001})).await?;
    fails_with(&r, "E_BUILDER_FEE");
    let o = sub(&env.root, "own3", 10 * NEAR).await?;
    let me = env.account_for(o.id()).await?;
    let r = create(o.clone(), json!({"builder": me, "max_fee": 1})).await?;
    fails_with(&r, "E_BUILDER");
    Ok(())
}
