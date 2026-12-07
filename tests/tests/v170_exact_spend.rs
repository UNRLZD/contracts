//! TA 1.7.0 C70-13 (docs/contracts/1.7.0-inventory.md; UNR-C-16 + C1-I4, rows A-11 and P-03 of
//! contracts/audit-evidence/v170/wp1/0-checklist-map.txt): exact spend on a real chain, against real Rhea
//! classic (v2.ref-finance.near code) and the Plach mock (`mocks/mock-plach`, which takes any transfer).
//! The unit twins are `a11_p03_exact_spend_rules` and `a11_device_buy_fee_on_the_split_and_fires_exact`
//! (trading-account/src/tests/v170_fires.rs). Red on the parent build (NT_ACCOUNT_WASM = cf584adff's wasm),
//! which dispatches a short split and `EntireBalanceIn`.
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId};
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

/// The settle's charged fee (the one `settled` event of a single-swap execute).
fn settled_fee(r: &ExecutionFinalResult) -> u128 {
    let s = events(r, "settled");
    assert_eq!(s.len(), 1, "{:?}", r.logs());
    s[0]["fee"].as_str().unwrap().parse().unwrap()
}

/// A plain automation key (co-signing off, the default: C70-26).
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

async fn place(
    env: &Env,
    u: &User,
    tin: &AccountId,
    tout: &AccountId,
    amount: u128,
    min_out: u128,
    dex: &AccountId,
) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let r = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": tin, "token_out": tout, "amount_in": amount.to_string(),
            "min_out": min_out.to_string(), "trigger_meta": "{\"v\":2,\"k\":\"sl\",\"l\":[400,1000,2000]}",
            "expires_at_ns": exp.to_string(), "dexes": [dex]}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let s: String = r.json()?;
    Ok(s.parse()?)
}

async fn fire(by: &Account, u: &User, order: u64, ops: Value) -> anyhow::Result<ExecutionFinalResult> {
    Ok(by
        .call(&u.account, "execute_order")
        .args_json(json!({"order_id": order.to_string(), "ops": ops, "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

async fn order(env: &Env, u: &User, oid: u64) -> anyhow::Result<Value> {
    Ok(env
        .worker
        .view(&u.account, "get_order")
        .args_json(json!({"order_id": oid.to_string()}))
        .await?
        .json()?)
}

async fn mint(env: &Env, to: &AccountId, amount: u128) -> anyhow::Result<()> {
    ok(env
        .root
        .call(env.meme.id(), "mint")
        .args_json(json!({"account_id": to, "amount": amount.to_string()}))
        .transact()
        .await?)
}

/// A Rhea classic split on the one sandbox pool: one action per `tenths` of `whole`, each fixing its
/// `amount_in` (the router's split shape), their `min_amount_out` adding up to `min` in proportion (each
/// action's bound as loose as the whole's); no unwrap, so input Rhea leaves comes back as the token.
fn split(env: &Env, tin: &AccountId, tout: &AccountId, whole: u128, tenths: &[u128], min: u128) -> String {
    let total: u128 = tenths.iter().sum();
    let mut left = min;
    let actions: Vec<Value> = tenths
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let m = if i + 1 == tenths.len() { left } else { min / total * t };
            left -= m;
            json!({"pool_id": env.pool_id, "token_in": tin, "token_out": tout, "amount_in": (whole / 10 * t).to_string(),
                "amount_out": "0", "min_amount_out": m.to_string()})
        })
        .collect();
    json!({"force": 0, "actions": actions, "skip_unwrap_near": true}).to_string()
}

/// The transfer of `amount` of `tin` into Rhea carrying `msg` (a buy wraps the NEAR first).
fn rhea_ops(env: &Env, tin: &AccountId, amount: u128, msg: String) -> Value {
    let call = json!({"FtTransferCall": {"token": tin, "receiver_id": env.rhea.id(), "amount": amount.to_string(),
        "msg": msg, "gas": (150 * TGAS).to_string()}});
    if tin == env.wrap.id() {
        json!([{"NearDeposit": {"amount": amount.to_string()}}, call])
    } else {
        json!([call])
    }
}

/// A Plach message whose one swap takes `EntireBalanceIn` of `asset_in` (C1-I4: it sweeps the account's
/// whole inner balance, more than the transfer).
fn entire_balance_in(env: &Env, asset_in: &str, out: &AccountId) -> String {
    json!({"operations": [
        {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AAAAAQ==", "asset_in": asset_in,
            "asset_out": format!("nep141:{out}"), "amount": "EntireBalanceIn", "constraint": "5"}},
        {"Withdraw": {"asset_id": format!("nep141:{out}"), "amount": {"Full": {"at_least": "5"}}, "to": null, "rescue_address": null}}],
        "referrer": env.fees.id()})
    .to_string()
}

/// A user with 1e24 MEME, a plain relayer key, co-signing off.
async fn trader(name: &str) -> anyhow::Result<(Env, User, Account)> {
    let env = Env::new().await?;
    let u = env.user(name, 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    mint(&env, &u.account, 10u128.pow(24)).await?;
    Ok((env, u, auto))
}

/// (MEME, wNEAR) of the account and the fee recipient's NEAR.
async fn balances(env: &Env, u: &User) -> anyhow::Result<(u128, u128, u128)> {
    Ok((
        env.ft_balance(env.meme.id(), &u.account).await?,
        env.ft_balance(env.wrap.id(), &u.account).await?,
        env.near_balance(env.fees.id()).await?,
    ))
}

const AMT: u128 = 1_000_000_000_000_000_000_000; // 1,000 MEME (1e18 decimals)

/// 1. A-11 / UNR-C-16 on a relayer fire (Spend::Exact): a stored sell whose Rhea split's `amount_in` add up
/// to 90% of the order (60% + 30%) is `E_EXACT_SPEND`: no MEME, wNEAR or fee moves and the order stays
/// stored and armed. The same order fired with a split adding up exactly (60% + 40%) then fills. Red on
/// the parent: it fills the short split (Rhea swaps 900 of the 1,000 MEME and sends 100 back, the settle
/// reads `used` 1,000 and charges the whole fee, the order is consumed).
#[tokio::test]
async fn c70_13_1_fire_short_split_refused() -> anyhow::Result<()> {
    let (env, u, auto) = trader("xs").await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    // a floor 90% of the input meets, so the parent's short fire fills
    let min = env.expected_out(&meme, AMT, &wrap).await? * 8 / 10;
    let sell = place(&env, &u, &meme, &wrap, AMT, min, env.rhea.id()).await?;
    let before = balances(&env, &u).await?;
    let short = split(&env, &meme, &wrap, AMT, &[6, 3], min);
    let r = fire(&auto, &u, sell, rhea_ops(&env, &meme, AMT, short)).await?;
    let now = balances(&env, &u).await?;
    println!(
        "short split fire: success {}, filled {}, settled {:?}, MEME spent {}, fee paid {}",
        r.is_success(),
        !events(&r, "order_filled").is_empty(),
        events(&r, "settled"),
        before.0 - now.0,
        now.2 - before.2
    );
    fails_with(&r, "E_EXACT_SPEND");
    assert_eq!(balances(&env, &u).await?, before, "nothing transferred, no fee");
    let o = order(&env, &u, sell).await?;
    assert_eq!(
        (o["amount_in"].clone(), o["pending"].clone()),
        (json!(AMT.to_string()), json!(false)),
        "the order stays stored and armed"
    );
    let exact = split(&env, &meme, &wrap, AMT, &[6, 4], min);
    let r = fire(&auto, &u, sell, rhea_ops(&env, &meme, AMT, exact)).await?;
    assert!(r.is_success() && !events(&r, "order_filled").is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(balances(&env, &u).await?.0, before.0 - AMT, "the same order filled on the exact split");
    Ok(())
}

/// 2. A-11 on a relayer fire, the exact split: a sell order fired with a split adding up to its amount
/// fills, spends all of its MEME (none left over) and the settle charges the sell's fee (1% of the stored
/// min_out) on that whole spend, paid to the fee recipient; a buy order fired with an exact split pays 1%
/// of the wNEAR it spends and leaves no wNEAR over (as the unit `a11_device_buy_fee_on_the_split_and_
/// fires_exact`'s fire). May pass on the parent.
#[tokio::test]
async fn c70_13_2_fire_exact_split_fills_fee_on_spend() -> anyhow::Result<()> {
    let (env, u, auto) = trader("xe").await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    let min = env.expected_out(&meme, AMT, &wrap).await? * 8 / 10;
    let sell = place(&env, &u, &meme, &wrap, AMT, min, env.rhea.id()).await?;
    let before = balances(&env, &u).await?;
    let exact = split(&env, &meme, &wrap, AMT, &[6, 4], min);
    let r = fire(&auto, &u, sell, rhea_ops(&env, &meme, AMT, exact)).await?;
    assert!(r.is_success() && !events(&r, "order_filled").is_empty(), "{:?} {:?}", r.failures(), r.logs());
    let after = balances(&env, &u).await?;
    let fee = settled_fee(&r);
    println!(
        "exact split sell: MEME spent {} of {AMT}, wNEAR in {}, fee {fee} (1% of min_out {min})",
        before.0 - after.0,
        after.1 - before.1
    );
    assert_eq!(before.0 - after.0, AMT, "all of the order's MEME spent, none left over");
    assert!(after.1 - before.1 >= min, "proceeds at least the order's min_out");
    assert_eq!(fee, min / 100, "the sell's fee: 1% of the stored min_out, on the whole spend");
    assert_eq!(after.2 - before.2, fee, "the fee paid");
    assert_eq!(order(&env, &u, sell).await?, Value::Null, "filled");
    let q = NEAR / 10;
    let bmin = env.expected_out(&wrap, q, &meme).await? * 8 / 10;
    let buy = place(&env, &u, &wrap, &meme, q, bmin, env.rhea.id()).await?;
    let before = balances(&env, &u).await?;
    let exact = split(&env, &wrap, &meme, q, &[6, 4], bmin);
    let mut ops = rhea_ops(&env, &wrap, q, exact);
    // C70-85: a relayer buy registers its output
    ops.as_array_mut()
        .unwrap()
        .insert(0, json!({"StorageDeposit": {"token": meme, "amount": STORAGE.to_string()}}));
    let r = fire(&auto, &u, buy, ops).await?;
    assert!(r.is_success() && !events(&r, "order_filled").is_empty(), "{:?} {:?}", r.failures(), r.logs());
    let after = balances(&env, &u).await?;
    let fee = settled_fee(&r);
    println!("exact split buy: wNEAR spent {q}, MEME in {}, fee {fee}", after.0 - before.0);
    assert_eq!(fee, q / 100, "1% of the {q} wNEAR spent");
    assert_eq!(after.2 - before.2, fee, "the fee paid");
    assert_eq!(after.1, before.1, "no wNEAR left over");
    assert!(after.0 - before.0 >= bmin);
    Ok(())
}

/// 3. A-11 on a device execute (Spend::AtMost): a sell whose Rhea split adds up to more than the transfer
/// (60% + 50%) is `E_EXACT_SPEND` and nothing moves. Red on the parent: it dispatches it.
#[tokio::test]
async fn c70_13_3_device_split_over_the_transfer_refused() -> anyhow::Result<()> {
    let (env, u, _) = trader("xo").await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    let before = balances(&env, &u).await?;
    let over = split(&env, &meme, &wrap, AMT, &[6, 5], 2);
    let r = env.exec(&u.device, &u.account, rhea_ops(&env, &meme, AMT, over), "o1", NEAR).await?;
    println!("device over-split sell: success {} logs {:?}", r.is_success(), r.logs());
    fails_with(&r, "E_EXACT_SPEND");
    assert_eq!(balances(&env, &u).await?, before, "nothing transferred, no fee");
    Ok(())
}

/// A-11 on a device execute (Spend::AtMost), the other side of case 3: a buy whose one action takes 60%
/// of the transfer goes through with its fee on that 60% (the execute's reserved fee and the settle's
/// charge), and Rhea sends the other 40% back as wNEAR (the unit `a11_device_buy_fee_on_the_split_and_
/// fires_exact`'s execute: "1% of the 600,000 swapped, not of 1,000,000"). Red on the parent: 1% of the
/// whole transfer.
#[tokio::test]
async fn c70_13_device_short_split_fee_on_what_it_spends() -> anyhow::Result<()> {
    let (env, u, _) = trader("xd").await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    let q = NEAR / 10;
    let part = q * 6 / 10;
    let before = balances(&env, &u).await?;
    let under = split(&env, &wrap, &meme, q, &[6], 1);
    let r = env.exec(&u.device, &u.account, rhea_ops(&env, &wrap, q, under), "u1", NEAR).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let fee = settled_fee(&r);
    println!("device short-split buy: execute fee {} settled fee {fee}", events(&r, "execute")[0]["fee"]);
    assert_eq!(events(&r, "execute")[0]["fee"], json!((part / 100).to_string()));
    assert_eq!(fee, part / 100, "1% of the {part} swapped, not of {q}");
    let after = balances(&env, &u).await?;
    assert_eq!(after.2 - before.2, fee, "the fee paid");
    assert_eq!(after.1 - before.1, q - part, "Rhea sent the unswapped wNEAR back");
    Ok(())
}

/// 4. P-03 / C1-I4: Plach `EntireBalanceIn` is `E_EXACT_SPEND` on every way into Plach: a device
/// execute's MEME transfer, a device NEAR deposit (`PlachDepositNear`) and a relayer fire of a stored
/// Plach sell; nothing moves and the order stays stored. The venue is `mocks/mock-plach` at the
/// allowlisted Plach id: it takes every transfer and deposit, so on the parent (red) the MEME and NEAR
/// leave the account.
#[tokio::test]
async fn c70_13_4_plach_entire_balance_in_refused() -> anyhow::Result<()> {
    let (env, u, auto) = trader("xp").await?;
    ok(env.root.transfer_near(env.plach.id(), NearToken::from_near(3)).await?)?;
    let plach = env.plach.deploy(&out("mock_plach")).await?.into_result()?;
    ok(plach.call("new").transact().await?)?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    mint(&env, plach.id(), 0).await?;
    let amt = AMT;
    let asset = format!("nep141:{meme}");
    let transfer = json!([{"FtTransferCall": {"token": meme, "receiver_id": plach.id(), "amount": amt.to_string(),
        "msg": entire_balance_in(&env, &asset, &wrap), "gas": (150 * TGAS).to_string()}}]);
    let m0 = env.ft_balance(&meme, &u.account).await?;
    // a device execute: the MEME transfer
    let r = env.exec(&u.device, &u.account, transfer.clone(), "p1", NEAR).await?;
    println!("device EntireBalanceIn transfer: success {} logs {:?}", r.is_success(), r.logs());
    fails_with(&r, "E_EXACT_SPEND");
    assert_eq!(env.ft_balance(&meme, &u.account).await?, m0, "no MEME to Plach");
    // a device execute: the NEAR deposit
    let q = NEAR / 10;
    let near_in = json!([{"PlachDepositNear": {"dex": plach.id(), "amount": q.to_string(),
        "msg": entire_balance_in(&env, "near", &meme), "gas": (100 * TGAS).to_string()}}]);
    let n0 = env.near_balance(plach.id()).await?;
    let r = env.exec(&u.device, &u.account, near_in, "p2", NEAR).await?;
    println!("device EntireBalanceIn NEAR deposit: success {} logs {:?}", r.is_success(), r.logs());
    fails_with(&r, "E_EXACT_SPEND");
    assert_eq!(env.near_balance(plach.id()).await?, n0, "no NEAR deposited");
    // a relayer fire of a stored Plach sell
    let sell = place(&env, &u, &meme, &wrap, amt, 5, plach.id()).await?;
    let r = fire(&auto, &u, sell, transfer).await?;
    println!("relayer EntireBalanceIn fire: success {} logs {:?}", r.is_success(), r.logs());
    fails_with(&r, "E_EXACT_SPEND");
    assert_eq!(env.ft_balance(&meme, &u.account).await?, m0, "no MEME to Plach");
    let o = order(&env, &u, sell).await?;
    assert_eq!((o["amount_in"].clone(), o["pending"].clone()), (json!(amt.to_string()), json!(false)));
    Ok(())
}
