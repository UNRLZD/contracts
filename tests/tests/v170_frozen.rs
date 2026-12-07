//! v1.7.0 WP5 5e in the sandbox (docs/contracts/ta-final-plan.md §3.3-§3.5; checklist
//! docs/money-flows/config-sync-restrictions.md rows V2, V9, V12): an overlay venue becomes tradeable
//! at the sync that reads its publication (C70-22, no waits), and recovery runs on it switched off;
//! recovery runs on switched-off base venues; a removed Plach program refuses an armed order. Plus a
//! measurement (`--ignored --nocapture`): the gas of the callbacks whose arguments grew in 5e, per
//! receipt, on this build or on NT_ACCOUNT_WASM (the parent's, to compare).
//!
//! The mock factory is `integration_tests::pages` (C70-77: `get_platform_pages` answering each ask with a fixed
//! read), shared with v170_config.rs.
mod g7_common;
mod venues_common;
use g7_common::{kelytra, nearrr_pad, q_pools, KEL, NEARRR_TOKEN};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};

const SEED: &str = "slimedragon.near/xyk";
const H: u64 = 3_600 * 1_000_000_000;

/// A factory read: `seq`, the 20 pages (a config in the section shape, paged at generation 1: overlay entries on
/// `venues:{idx / 28}`) and the restrictions.
struct Read {
    seq: u64,
    pages: std::collections::BTreeMap<String, Option<String>>,
    restrict: Value,
}

fn read(seq: u64, sections: Value, restrict: Value) -> Read {
    Read { seq, pages: pages::pages_of(&sections, 1), restrict }
}

/// The factory answers every ask with `r` from now on (create accounts first).
async fn publish(env: &Env, r: &Read) -> anyhow::Result<()> {
    pages::publish(&env.worker, env.factory.as_account(), r.seq, &r.pages, &r.restrict, &[]).await
}

async fn sync_acc(
    stranger: &Account,
    acc: &AccountId,
    deposit: u128,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(stranger
        .call(acc, "sync_platform_config")
        .deposit(NearToken::from_yoctonear(deposit))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?)
}

/// A user whose account holds the factory-paid allocation (paid at create: Env sets mainnet's kind,
/// platform and not lazy, review M2); the stranger who syncs it.
async fn allocated_user(env: &Env, n: &str) -> anyhow::Result<(User, Account)> {
    let u = env.user(n, 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let st: serde_json::Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    assert_eq!(st["allocated"], true, "allocated at create");
    let stranger = sub(&env.root, &format!("{n}-s"), 10 * NEAR).await?;
    Ok((u, stranger))
}

/// The automation (relayer) key of `u`, installed by its owner.
async fn relayer_of(env: &Env, u: &User) -> anyhow::Result<Account> {
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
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
    dexes: Value,
) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 24 * H;
    let r = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(
            json!({"token_in": tin, "token_out": tout, "amount_in": amount.to_string(), "min_out": "1",
            "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(), "dexes": dexes}),
        )
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    Ok(r.json::<String>()?.parse()?)
}

async fn fire(by: &Account, u: &User, id: u64, ops: Value) -> anyhow::Result<ExecutionFinalResult> {
    Ok(by
        .call(&u.account, "execute_order")
        .args_json(json!({"order_id": id.to_string(), "ops": ops, "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

/// Some receipt of `r` ran on `who` (succeeded or not: the call was made).
fn reached(r: &ExecutionFinalResult, who: &AccountId) -> bool {
    r.receipt_outcomes().iter().any(|o| o.executor_id == *who)
}

/// A second Rhea classic (the mainnet wasm) at `rhea2.<root>`, a venue no account's base table
/// has, with a wNEAR/MEME pool (1000 N : 1e24 MEME), set up as Env's own.
async fn rhea2(env: &Env) -> anyhow::Result<(Contract, u64)> {
    let code = mainnet_code("v2.ref-finance.near").await?;
    let rhea = install_code(&env.worker, &format!("rhea2.{}", env.root.id()), &code).await?;
    let owner = sub(&env.root, "rhea2owner", 3_000 * NEAR).await?;
    ok(rhea
        .call("new")
        .args_json(json!({"owner_id": owner.id(), "boost_farm_id": owner.id(), "burrowland_id": owner.id(), "exchange_fee": 4, "referral_fee": 1}))
        .transact()
        .await?)?;
    ok(owner
        .call(rhea.id(), "modify_wnear_id")
        .args_json(json!({"wnear_id": env.wrap.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let liq: u128 = 1_000_000 * 10u128.pow(18);
    for acc in [rhea.id(), owner.id()] {
        ok(owner
            .call(env.wrap.id(), "storage_deposit")
            .args_json(json!({"account_id": acc}))
            .deposit(NearToken::from_millinear(125))
            .transact()
            .await?)?;
        ok(env.meme.call("mint").args_json(json!({"account_id": acc, "amount": "0"})).transact().await?)?;
    }
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": owner.id(), "amount": liq.to_string()}))
        .transact()
        .await?)?;
    ok(owner
        .call(rhea.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(1))
        .transact()
        .await?)?;
    ok(owner
        .call(rhea.id(), "extend_whitelisted_tokens")
        .args_json(json!({"tokens": [env.wrap.id(), env.meme.id()]}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let pid = owner
        .call(rhea.id(), "add_simple_pool")
        .args_json(json!({"tokens": [env.wrap.id(), env.meme.id()], "fee": 25}))
        .deposit(NearToken::from_millinear(100))
        .transact()
        .await?;
    let pool: u64 = okr(pid)?.json()?;
    ok(owner
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(1000))
        .transact()
        .await?)?;
    for (tok, amt) in [(env.wrap.id(), 1000 * NEAR), (env.meme.id(), liq)] {
        ok(owner
            .call(tok, "ft_transfer_call")
            .args_json(json!({"receiver_id": rhea.id(), "amount": amt.to_string(), "msg": ""}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;
    }
    ok(owner
        .call(rhea.id(), "add_liquidity")
        .args_json(json!({"pool_id": pool, "amounts": [(1000 * NEAR).to_string(), liq.to_string()]}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    Ok((rhea, pool))
}

/// A device / relayer buy of MEME with `amount` NEAR through `venue`'s pool `pool`.
fn buy_on(env: &Env, venue: &AccountId, pool: u64, amount: u128) -> Value {
    json!([{"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
        {"NearDeposit": {"amount": amount.to_string()}},
        {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": venue, "amount": amount.to_string(),
            "msg": json!({"force": 0, "actions": [{"pool_id": pool, "token_in": env.wrap.id(), "token_out": env.meme.id(),
                "amount_in": amount.to_string(), "amount_out": "0", "min_amount_out": "1"}], "skip_unwrap_near": true}).to_string(),
            "gas": (150 * TGAS).to_string()}}])
}

/// V2 (plan §3.4, V-04: accounts created before 1.6 keep their base venues forever): the platform
/// publishes a venue no account's base table has (a second Rhea classic, `rhea2`). A trade through
/// it is refused (E_BAD_DEX) before the publication, and after it until the account syncs; C70-22
/// (no waits): the sync that reads it applies it, nothing pends, `get_venues` marks it dispatchable
/// and `get_effective_venues` lists it at index 32; a device trade and a relayer fire of an order on
/// it fill on the real pool. V9 on it: a restriction switches it off; a trade is refused by name and
/// recovery (`claim_lostfound`) runs. (The name is the checklist row's, from when it waited 72 h.)
#[tokio::test]
async fn overlay_venue_tradeable_after_72h() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (rhea2, pool2) = rhea2(&env).await?;
    let (u, stranger) = allocated_user(&env, "v2u").await?;
    let relayer = relayer_of(&env, &u).await?;
    let r2 = rhea2.id().to_string();
    let buy = |n: u128| buy_on(&env, rhea2.id(), pool2, n);
    fails_with(&env.exec(&u.device, &u.account, buy(NEAR / 10), "b0", NEAR).await?, "E_BAD_DEX");
    let sections = json!({"venues": [{"id": r2, "idx": 0, "family": "RheaClassic"}]});
    publish(&env, &read(2, sections.clone(), json!([]))).await?;
    // published, not yet read by the account: still refused
    fails_with(&env.exec(&u.device, &u.account, buy(NEAR / 10), "b1", NEAR).await?, "E_BAD_DEX");
    let r = okr(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("config_synced")), "{:?}", r.logs());
    let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    assert_eq!(st["pending"], json!([]), "applied at once, nothing pends: {st}");
    let v: Vec<Value> = env.worker.view(&u.account, "get_venues").await?.json()?;
    let row = v.iter().find(|x| x["id"] == r2.as_str()).expect("applied");
    assert_eq!((row["index"].clone(), row["dispatchable"].clone()), (json!(32), json!(true)));
    let ev: Vec<Value> = env.worker.view(&u.account, "get_effective_venues").await?.json()?;
    assert!(ev.iter().any(|x| x["id"] == r2.as_str() && x["index"] == 32 && x["enabled"] == true));
    let m0 = env.ft_balance(env.meme.id(), &u.account).await?;
    let r = okr(env.exec(&u.device, &u.account, buy(NEAR / 10), "b2", NEAR).await?)?;
    println!("device buy through the overlay venue: {:.1} TGas", r.total_gas_burnt.as_gas() as f64 / 1e12);
    assert!(env.ft_balance(env.meme.id(), &u.account).await? > m0, "filled on rhea2");
    let id = place(&env, &u, env.wrap.id(), env.meme.id(), NEAR / 10, json!([r2])).await?;
    let r = okr(fire(&relayer, &u, id, buy(NEAR / 10)).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{:?}", r.logs());
    // V9 on the overlay venue: switched off, refused by name; recovery runs
    let off = json!([{"at": "3", "venues": {"id": r2, "enabled": false}}]);
    publish(&env, &read(3, sections, off)).await?;
    let _ = okr(sync_acc(&stranger, &u.account, 0).await?)?;
    fails_with(
        &env.exec(&u.device, &u.account, buy(NEAR / 10), "b3", NEAR).await?,
        &format!("E_VENUE_OFF:{r2}:enabled"),
    );
    let rec = json!([{"DexWithdraw": {"dex": r2, "token": env.meme.id(), "amount": null}}]);
    let r = env.exec(&u.device, &u.account, rec, "w1", NEAR).await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    assert!(reached(&r, rhea2.id()), "claim_lostfound sent to the switched-off overlay venue");
    Ok(())
}

/// V9 (plan §3.4 "Recovery is never blocked by a disable"): every base venue switched off by a
/// restriction; DexWithdraw on Rhea and DCL and PlachWithdraw still go out (the venue may refuse:
/// nothing to claim), the armed order can be cancelled; a DCL registration (not recovery) and a trade
/// are refused by name.
#[tokio::test]
async fn recovery_runs_on_disabled_venue() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (u, stranger) = allocated_user(&env, "v9u").await?;
    let id = place(&env, &u, env.wrap.id(), env.meme.id(), NEAR / 10, json!([env.dcl.id()])).await?;
    let off: Vec<Value> = [env.rhea.id(), env.dcl.id(), env.plach.id()]
        .iter()
        .map(|d| json!({"at": "2", "venues": {"id": d, "enabled": false}}))
        .collect();
    publish(&env, &read(2, json!({}), Value::Array(off))).await?;
    let _ = okr(sync_acc(&stranger, &u.account, 0).await?)?;
    let rec = json!([
        {"DexWithdraw": {"dex": env.rhea.id(), "token": env.meme.id(), "amount": null}},
        {"DexWithdraw": {"dex": env.dcl.id(), "token": env.meme.id(), "amount": "5"}},
        {"PlachWithdraw": {"dex": env.plach.id(), "asset_id": format!("nep141:{}", env.meme.id()), "amount": null}}
    ]);
    let r = env.exec(&u.device, &u.account, rec, "w1", NEAR).await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    for v in [env.rhea.id(), env.dcl.id(), env.plach.id()] {
        assert!(reached(&r, v), "recovery sent to {v}");
    }
    let dcl = env.dcl.id().to_string();
    // (DCL240-1: the DCL registration op is gone on every venue, on or off)
    fails_with(
        &env.exec(&u.device, &u.account, json!([{"DexStorageDeposit": {"dex": dcl}}]), "s1", NEAR).await?,
        "E_BAD_OP",
    );
    fails_with(
        &env.exec(&u.device, &u.account, env.buy_ops(NEAR / 10, 1, false), "t1", NEAR).await?,
        &format!("E_VENUE_OFF:{}:enabled", env.rhea.id()),
    );
    let _ = okr(u
        .device
        .call(&u.account, "cancel_order")
        .args_json(json!({"order_id": id.to_string()}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    Ok(())
}

/// V12: a restriction removes the Plach program a stored sell order's route uses. The relayer's
/// fire and a device trade are refused (E_PROGRAM_OFF:<program>) before anything is sent; so is a
/// program the entry never listed (P-02, WP6); PlachWithdraw (recovery) still runs.
#[tokio::test]
async fn plach_program_removed_order_refused() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (u, stranger) = allocated_user(&env, "v12u").await?;
    let relayer = relayer_of(&env, &u).await?;
    let plach = env.plach.id().to_string();
    let id = place(&env, &u, env.meme.id(), env.wrap.id(), 1_000, json!([plach])).await?;
    let sell = |program: &str| {
        let ops = json!({"operations": [
            {"SwapSimple": {"dex_id": program, "message": "AAAAAQ==", "asset_in": format!("nep141:{}", env.meme.id()),
                "asset_out": format!("nep141:{}", env.wrap.id()), "amount": {"Amount": {"ExactIn": "1000"}}, "constraint": "5"}},
            {"Withdraw": {"asset_id": format!("nep141:{}", env.wrap.id()), "amount": {"Full": {"at_least": "5"}},
                "to": null, "rescue_address": null}}]});
        json!([{"FtTransferCall": {"token": env.meme.id(), "receiver_id": plach, "amount": "1000",
            "msg": ops.to_string(), "gas": (150 * TGAS).to_string()}}])
    };
    let r = json!([{"at": "2", "venues": {"id": plach, "programs_removed": [SEED]}}]);
    publish(&env, &read(2, json!({}), r)).await?;
    let _ = okr(sync_acc(&stranger, &u.account, 0).await?)?;
    let code = format!("E_PROGRAM_OFF:{SEED}");
    let f = fire(&relayer, &u, id, sell(SEED)).await?;
    fails_with(&f, &code);
    assert!(!reached(&f, env.meme.id()), "nothing sent");
    fails_with(&env.exec(&u.device, &u.account, sell(SEED), "p1", NEAR).await?, &code);
    // v1.7 (WP6, P-02): a program the entry doesn't list is refused too (the pin), nothing sent
    let r = env.exec(&u.device, &u.account, sell("other.near/xyk"), "p2", NEAR).await?;
    fails_with(&r, "E_PROGRAM_OFF:other.near/xyk");
    assert!(!reached(&r, env.meme.id()), "nothing sent");
    let rec = json!([{"PlachWithdraw": {"dex": plach, "asset_id": format!("nep141:{}", env.meme.id()), "amount": null}}]);
    let r = env.exec(&u.device, &u.account, rec, "w1", NEAR).await?;
    assert!(r.is_success() && reached(&r, env.plach.id()));
    Ok(())
}

// ======================= measurement: the gas of the callbacks whose arguments grew =======================

/// `(method label, TGas)` of the account's own receipts in `r`, labelled in order (gas-refund
/// receipts, 0.223 TGas each, left out).
fn account_receipts(r: &ExecutionFinalResult, acc: &AccountId, labels: &[&str]) -> Vec<String> {
    r.receipt_outcomes()
        .iter()
        .filter(|o| o.executor_id == *acc && o.gas_burnt.as_gas() > 300_000_000_000)
        .enumerate()
        .map(|(i, o)| {
            format!(
                "{} {:.3} TGas{}",
                labels.get(i).copied().unwrap_or("?"),
                o.gas_burnt.as_gas() as f64 / 1e12,
                if o.is_success() { "" } else { " FAILED" }
            )
        })
        .collect()
}

/// Measurement: per-receipt gas of the account's callbacks on this build (or NT_ACCOUNT_WASM): a
/// plain swap (`on_swap_settled`, the settle now carries `fee_bps`), a Chain buy (the four Chain
/// steps, `st` now carries the legs' rows and `fee_bps`; `on_chain_start` and `on_chain_mid` re-check
/// their venues), a Shards sell (`on_shards_sold`, `on_shards_settled`), each with an allocated,
/// synced account (the records a send step's re-check reads).
#[tokio::test]
#[ignore = "measurement: cargo test --test v170_frozen e5_callback_gas -- --ignored --nocapture [NT_ACCOUNT_WASM=<parent>]"]
async fn e5_callback_gas() -> anyhow::Result<()> {
    let wasm = std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"));
    let env =
        Env::new_with_dexes(wasm, None, vec![json!({"id": SHARDS_FACTORY, "kind": "ShardsToken"})]).await?;
    let (q, pool, dpid) = q_pools(&env).await?;
    let (u, stranger) = allocated_user(&env, "gas").await?;
    // config v1 synced (a v1.7.0 account at rest); a 1.6.0 build has no such method
    publish(&env, &read(1, json!({}), json!([]))).await?;
    let _ = sync_acc(&stranger, &u.account, NEAR / 10).await?;
    let ta = &u.account;
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    }
    let r = okr(env.exec(&u.device, ta, env.buy_ops(NEAR / 10, 1, false), "g1", NEAR).await?)?;
    println!("plain swap: {:?}", account_receipts(&r, ta, &["execute", "on_swap_settled"]));
    let amount = NEAR;
    let mid: String = env
        .rhea
        .view("get_return")
        .args_json(json!({"pool_id": pool, "token_in": env.wrap.id(), "amount_in": amount.to_string(), "token_out": q.id()}))
        .await?
        .json()?;
    let mid: u128 = mid.parse()?;
    let leg1 = json!({"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": amount.to_string(),
        "msg": json!({"force": 0, "actions": [{"pool_id": pool, "token_in": env.wrap.id(), "token_out": q.id(), "amount_in": amount.to_string(),
            "amount_out": "0", "min_amount_out": (mid * 99 / 100).to_string()}], "skip_unwrap_near": true}).to_string(),
        "gas": (80 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": "0",
        "msg": json!({"Swap": {"pool_ids": [dpid], "output_token": env.meme.id(), "min_output_amount": (mid / 2).to_string()}}).to_string(),
        "gas": (80 * TGAS).to_string()}});
    let chain = json!({"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(), "min_mid": (mid * 99 / 100).to_string(),
        "max_mid": (mid * 101 / 100).to_string(), "min_final": (mid / 2).to_string()}});
    let r = okr(env
        .exec(&u.device, ta, json!([{"NearDeposit": {"amount": amount.to_string()}}, {"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}}, {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}, chain]), "g2", 2 * NEAR)
        .await?)?;
    println!(
        "chain buy: {:?}",
        account_receipts(
            &r,
            ta,
            &["execute", "on_chain_start", "on_chain_leg1", "on_chain_mid", "on_chain_settled"]
        )
    );
    let f = shards_factory(&env.worker).await?;
    let tok = shards_token(&env, &f, &format!("l1.{SHARDS_FACTORY}"), "v0_2_0", (100, 100)).await;
    match tok {
        Ok(t) => {
            let buy = json!([{"StorageDeposit": {"token": t.id(), "amount": SHARDS_STORAGE.to_string()}},
                {"NearDeposit": {"amount": (NEAR / 2).to_string()}},
                {"ShardsBuy": {"token": t.id(), "amount": (NEAR / 2).to_string(), "min_out": "1", "gas": (100 * TGAS).to_string()}}]);
            let _ = okr(env.exec(&u.device, ta, buy, "g3", NEAR).await?)?;
            let bal = env.ft_balance(t.id(), ta).await?;
            let sell = json!([{"ShardsSell": {"token": t.id(), "amount": (bal / 2).to_string(), "min_out": "1", "gas": (50 * TGAS).to_string()}}]);
            let r = okr(env.exec(&u.device, ta, sell, "g4", NEAR).await?)?;
            println!(
                "shards sell: {:?}",
                account_receipts(&r, ta, &["execute", "on_shards_sold", "on_shards_settled"])
            );
        }
        Err(e) => println!("shards sell: skipped ({e})"),
    }
    Ok(())
}

// ======================= G7: every fixed-budget step at most half its budget (g7_common) =======================

/// G7 (C70-44, ta-170-config-pages.md §5.2 and §A; WP5b ta-170-wp5b-layout.md §8): every fixed-budget step of a fire
/// on an account at `shape` (g7_common: Typical = 224 live overlay entries + 50 recovery rows; Ceiling = 1,344
/// recovery rows over 6 generations + 165 live, the 1,514-row table of §1), each held to 2x (burn with loading at
/// 2.0 MB at most half its budget). The fires: a device `place_order` and a relayer fire of it (`execute_order` ->
/// `on_swap_settled`); a device Chain buy (`on_chain_measured`, `on_chain_settled`); and the five callbacks amendment
/// A.4 named, each run to its send step (the step after it must run, and no `send_refused`): a Nearrr buy on the real
/// pad (`on_nearrr_before` -> `on_nearrr_settled`), a Kelytra first buy on the real exchange (`on_kelytra_registered`
/// -> `on_kelytra_deposited`), a relayer fire into a taxed token whose gate passes (`on_tax_gate` ->
/// `on_swap_settled`) and of a Chain order into it (`on_tax_gate_chain` -> `on_chain_measured`), a 1Click route and
/// its continuation (`on_cont_pulled` -> `on_cont_swapped`). Every sync that builds the shape is held to the
/// `on_platform_pages` bar too. Every receipt is printed; every miss is asserted once at the end. Budgets are not
/// raised here (Q-E: the lead sets any raise from the merged numbers).
async fn g7(shape: g7_common::Shape) -> anyhow::Result<()> {
    let out = g7_common::run(shape).await?;
    let a4 =
        ["on_nearrr_before", "on_kelytra_registered", "on_tax_gate", "on_tax_gate_chain", "on_cont_pulled"];
    let mut over = out.misses;
    for m in a4 {
        if !out.rows.iter().any(|r| r.method == m) {
            over.push(format!("{m}: not measured (amendment A.4 names it)"));
        }
    }
    println!("G7 {shape:?} misses ({}):", over.len());
    for o in &over {
        println!("G7 MISS {o}");
    }
    assert!(over.is_empty(), "G7 {shape:?}: {} misses: {over:#?}", over.len());
    Ok(())
}

#[tokio::test]
async fn g7_fire_callbacks_at_max_pc() -> anyhow::Result<()> {
    g7(g7_common::Shape::Typical).await
}

#[tokio::test]
async fn g7_fire_callbacks_at_q4_ceiling() -> anyhow::Result<()> {
    g7(g7_common::Shape::Ceiling).await
}

/// `px` as the factory's allocation writes it (1,280 B, nothing restricted), so a send step's
/// re-check reads the records an allocated account holds (`integration_tests::pages::empty_px`).
fn empty_px() -> Vec<u8> {
    pages::empty_px()
}

/// Measurement (with `e5_callback_gas`): the callback chains with the tightest static budgets that
/// 5e added work to, on the pads' real wasm: a Nearrr buy (`on_nearrr_before` re-checks the pad;
/// static 8 TGas of its own) and a Kelytra first buy (`on_kelytra_registered` re-checks the
/// exchange; static 5 TGas of its own). Each account holds the allocated `px` the re-check reads.
/// Account wasm: NT_VENUES_WASM, else this build.
#[tokio::test]
#[ignore = "measurement: cargo test --test v170_frozen e5_venue_callback_gas -- --ignored --nocapture [NT_VENUES_WASM=<parent>]"]
async fn e5_venue_callback_gas() -> anyhow::Result<()> {
    use venues_common::*;
    let e = venv().await?;
    // Nearrr: the real factory and the 1% tax token (venues_factory.rs venues_nearrr)
    let token = NEARRR_TOKEN;
    nearrr_pad(&e.worker).await?;
    let t = e
        .ta(
            "u",
            30 * NEAR,
            (10 * NEAR, 50 * NEAR),
            vec![json!({"id": "nearrr-fun.near", "kind": {"FactoryCurve": "Nearrr"}})],
        )
        .await?;
    e.worker.patch_state(&t.id, b"px", &empty_px()).await?;
    let ops = json!([{"StorageDeposit": {"token": token, "amount": "2210000000000000000000"}},
        {"CurveBuy": {"venue": "nearrr-fun.near", "market": token, "amount": (NEAR / 2).to_string(), "min_out": "1",
            "gas": (NEARRR_BUY_TGAS_170 * TGAS).to_string()}}]);
    let r = okr(e.exec_tgas(&t, ops.clone(), "nb", NEAR, ceiling::fire_tgas(&ops, false)).await?)?;
    println!(
        "nearrr buy: {:?}",
        account_receipts(&r, &t.id, &["execute", "on_nearrr_tax", "on_nearrr_before", "on_nearrr_settled"])
    );
    // Kelytra: a fresh account's one-click first buy (setup)
    let deployer =
        sub(&e.root, "gdeploy", 50 * NEAR).await?.deploy(&out("global_deployer")).await?.into_result()?;
    kelytra(&e.worker, e.wrap.id(), &deployer).await?;
    let k =
        e.ta("kta", 20 * NEAR, (5 * NEAR, 20 * NEAR), vec![json!({"id": KEL, "kind": "Kelytra"})]).await?;
    e.worker.patch_state(&k.id, b"px", &empty_px()).await?;
    let buy = json!([{"CurveBuy": {"venue": KEL, "market": "0", "amount": NEAR.to_string(), "min_out": "1",
        "gas": (ceiling::entry_tgas("KELYTRA_SETUP_TGAS") * TGAS).to_string(), "setup": true}}]);
    // W24: a setup trade runs 280 (its 2 extra planned calls counted), past 300 - GAS_OVERHEAD 28: the clients' attach
    let tgas = ceiling::client_tgas_calls(&buy, 2);
    let r = okr(e.exec_tgas(&k, buy, "kb1", 2 * NEAR, tgas).await?)?;
    println!(
        "kelytra first buy: {:?}",
        account_receipts(
            &r,
            &k.id,
            &[
                "execute",
                "on_kelytra_registered",
                "on_kelytra_deposited",
                "on_kelytra_swapped",
                "on_kelytra_done"
            ]
        )
    );
    Ok(())
}
