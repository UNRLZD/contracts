//! TA 1.7.0 WP6, W-01 "U1" (docs/money-flows/wnear-unwrap-u1-u3.md §3 W1, W2, W19-W20, §4 W1; plan §2.5, §5.6, §10
//! m5) against the real mainnet wrap.near and Rhea classic: a refunded buy turns the NEAR it wrapped back into NEAR
//! in its settle, or records it for the permissionless `unwrap_pending`.
//!
//!   cargo test --test v170_unwrap -- --nocapture                       # this build (contracts/out/)
//!   NT_ACCOUNT_WASM=<1.6.0 or the parent wasm> cargo test --test v170_unwrap   # red
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::Account;
use serde_json::{json, Value};

/// unwrap.rs `BURN_U1_CB` and `BURN_UNWRAP_PENDING_CB` (TGas): the callbacks' own burn, loading excluded.
const BURN_U1_CB: f64 = 8.0;
const BURN_UNWRAP_PENDING_CB: f64 = 8.0;

fn events(r: &ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

fn own_burn(r: &ExecutionFinalResult, event: &str) -> f64 {
    let tag = format!("\"event\":\"{event}\"");
    let o =
        r.receipt_outcomes().iter().find(|o| o.logs.iter().any(|l| l.contains(&tag))).cloned().expect(event);
    let path = std::env::var("NT_ACCOUNT_WASM")
        .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../out/trading_account.wasm").into());
    let size = std::fs::metadata(path).unwrap().len();
    (o.gas_burnt.as_gas() as f64 - (35_445_963 + 1_089_295 * size) as f64) / 1e12
}

/// A buy of `amount` NEAR that Rhea refuses (a min_out no pool can meet): wrap.near's resolve refunds it whole.
fn refused_buy(env: &Env, amount: u128) -> Value {
    env.buy_ops(amount, 1_000_000 * NEAR, false)
}

async fn exec_gas(
    env: &Env,
    u: &User,
    ops: Value,
    id: &str,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    Ok(u.device
        .call(&u.account, "execute")
        .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(), "max_in_yocto": (2 * NEAR).to_string()}))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

/// W2 (red first): a device buy Rhea refuses, of most of the account's NEAR: the refund comes back as wNEAR and the
/// settle unwraps it at once (1 yocto out, NEAR in: the settle asks no RESERVE, W20 / B2 by construction). wNEAR ends where it started, `refund_unwrapped{ok: true}`, the account's NEAR is back but the gas.
/// The report's own burn stays under `BURN_U1_CB`. Red on 1.6.0: the wNEAR stays.
#[tokio::test]
async fn u1_device_buy_refused_unwraps() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("u1a", 3 * NEAR / 2, (2 * NEAR, 5 * NEAR)).await?;
    let w0 = env.ft_balance(env.wrap.id(), &u.account).await?;
    let n0 = env.near_balance(&u.account).await?;
    let liquid = n0 - env.worker.view_account(&u.account).await?.storage_usage as u128 * 10u128.pow(19);
    // the execute's own prepay (300 TGas, bought up front from this account: NEP-536) comes off first
    let amount = (liquid - RESERVE - NEAR / 2) * 100 / 101;
    let r = env.exec(&u.device, &u.account, refused_buy(&env, amount), "b1", 2 * NEAR).await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    assert_eq!(events(&r, "settled")[0]["used"], json!("0"));
    assert_eq!(
        events(&r, "refund_unwrapped"),
        vec![json!({"client_order_id": "b1", "amount": amount.to_string(), "ok": true})]
    );
    assert_eq!(env.ft_balance(env.wrap.id(), &u.account).await?, w0, "no wNEAR left over");
    let n1 = env.near_balance(&u.account).await?;
    assert!(n0 - n1 < NEAR / 20, "NEAR back but the gas: {}", n0 - n1);
    let burn = own_burn(&r, "refund_unwrapped");
    println!("own burn (TGas, loading excluded): on_refund_unwrapped {burn}");
    assert!(burn <= BURN_U1_CB, "raise unwrap.rs BURN_U1_CB: {burn}");
    // W5: a buy paid with held wNEAR (no NearDeposit) leaves it held
    ok(u.device
        .call(&u.account, "execute")
        .args_json(json!({"ops": [{"NearDeposit": {"amount": (NEAR / 10).to_string()}}], "client_order_id": "w0",
            "expires_at_ns": (env.now_ns().await? + 60_000_000_000).to_string(), "max_in_yocto": NEAR.to_string()}))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let held = env.ft_balance(env.wrap.id(), &u.account).await?;
    let ops = json!([refused_buy(&env, NEAR / 10)[1].clone()]);
    let r = env.exec(&u.device, &u.account, ops, "b2", 2 * NEAR).await?;
    assert!(r.is_success());
    assert!(events(&r, "refund_unwrapped").is_empty());
    assert_eq!(env.ft_balance(env.wrap.id(), &u.account).await?, held, "W5: held wNEAR stays");
    Ok(())
}

/// W1: a relayer buy fire Rhea refuses: the order reopens, the wrapped NEAR is unwrapped in the settle.
#[tokio::test]
async fn u1_relayer_buy_fire_refused_unwraps() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("u1b", 5 * NEAR, (2 * NEAR, 10 * NEAR)).await?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(u.account.clone(), sk, &env.worker);
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let min_out = 1_000_000 * NEAR;
    let r = okr(u.device.call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": NEAR.to_string(), "min_out": min_out.to_string(),
            "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30)).transact().await?)?;
    let id: String = r.json()?;
    let w0 = env.ft_balance(env.wrap.id(), &u.account).await?;
    let r = auto
        .call(&u.account, "execute_order")
        .args_json(json!({"order_id": id, "ops": env.buy_ops(NEAR, min_out, true), "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    assert_eq!(events(&r, "order_reopened").len(), 1, "a provable refund reopens");
    assert_eq!(
        events(&r, "refund_unwrapped"),
        vec![json!({"client_order_id": format!("order:{id}"), "amount": NEAR.to_string(), "ok": true})]
    );
    assert_eq!(env.ft_balance(env.wrap.id(), &u.account).await?, w0);
    Ok(())
}

/// W-01 §4 W1 and m5: a buy whose prepaid gas has no room for the unwrap is never refused (W24); its settle records
/// the refund (`refund_unwrap_pending`) and `unwrap_pending` (any caller, here a stranger) finishes it once the
/// account is not in flight (a live settle's `E_IN_FLIGHT`: v170_marks.rs), then min(`uw`, wNEAR) unwrapped and
/// `uw` cleared. Both callbacks' own burns stay under their budgets.
#[tokio::test]
async fn u1_no_room_then_unwrap_pending() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("u1c", 3 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let w0 = env.ft_balance(env.wrap.id(), &u.account).await?;
    // run's budget without U1: GAS_OVERHEAD + wrap 3 + 5 + swap 150 + 5 + settle GAS_CALLBACK + 5 (201 TGas at 19 and
    // 14; WP5b Q-E raised the overhead 15 -> 19)
    let budget = ceiling::gas_overhead() + 3 + 5 + 150 + 5 + ceiling::gas_callback() + 5;
    let r = exec_gas(&env, &u, refused_buy(&env, NEAR / 2), "c1", budget).await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    assert!(events(&r, "refund_unwrapped").is_empty());
    assert_eq!(
        events(&r, "refund_unwrap_pending"),
        vec![
            json!({"client_order_id": "c1", "amount": (NEAR / 2).to_string(), "pending": (NEAR / 2).to_string()})
        ]
    );
    let p: String = env.worker.view(&u.account, "get_unwrap_pending").await?.json()?;
    assert_eq!(p, (NEAR / 2).to_string());
    assert_eq!(env.ft_balance(env.wrap.id(), &u.account).await?, w0 + NEAR / 2);
    let stranger = sub(&env.root, "anyone", 5 * NEAR).await?;
    let call = || stranger.call(&u.account, "unwrap_pending").gas(Gas::from_tgas(100)).transact();
    let n0 = env.near_balance(&u.account).await?;
    let r = okr(call().await?)?;
    assert_eq!(
        events(&r, "unwrap_pending"),
        vec![json!({"pending": (NEAR / 2).to_string(), "amount": (NEAR / 2).to_string()})]
    );
    assert_eq!(
        events(&r, "refund_unwrapped"),
        vec![json!({"client_order_id": "unwrap_pending", "amount": (NEAR / 2).to_string(), "ok": true})]
    );
    assert_eq!(env.ft_balance(env.wrap.id(), &u.account).await?, w0);
    assert!(
        env.near_balance(&u.account).await? >= n0 + NEAR / 2 - NEAR / 1_000,
        "the NEAR came in (gas paid by the caller)"
    );
    let p: String = env.worker.view(&u.account, "get_unwrap_pending").await?.json()?;
    assert_eq!(p, "0");
    fails_with(&call().await?, "E_NOTHING_PENDING");
    let b = [own_burn(&r, "unwrap_pending"), own_burn(&r, "refund_unwrapped")];
    println!("own burn (TGas, loading excluded): on_unwrap_pending {}, on_refund_unwrapped {}", b[0], b[1]);
    assert!(b[0] <= BURN_UNWRAP_PENDING_CB, "raise unwrap.rs BURN_UNWRAP_PENDING_CB: {b:?}");
    assert!(b[1] <= BURN_U1_CB, "raise unwrap.rs BURN_U1_CB: {b:?}");
    Ok(())
}

/// Plan §5.4 for WP6's entry points: `VenueStorageDeposit` and `UpdateOrder` ride the device's `execute` (the
/// owner, a stranger and the factory as callers: `E_NOT_SELF`; the automation key's method list has no `execute`);
/// `unwrap_pending` is any caller's but no account key's (an FC key's list lacks it); the three new callbacks are
/// private. (The NEP-366 delegate row of `execute`: v149.rs v149_delegated_device_calls_refused.)
#[tokio::test]
async fn wp6_role_matrix() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("rm", 3 * NEAR, (NEAR, 5 * NEAR)).await?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(u.account.clone(), sk, &env.worker);
    let stranger = sub(&env.root, "stranger", 5 * NEAR).await?;
    let ops = [
        json!([{"VenueStorageDeposit": {"venue": env.plach.id(), "amount": (NEAR / 100).to_string()}}]),
        json!([{"UpdateOrder": {"order_id": "1", "amount_in": "1", "min_out": "2"}}]),
    ];
    let exp = (env.now_ns().await? + 60_000_000_000).to_string();
    for o in &ops {
        let args =
            json!({"ops": o, "client_order_id": "x", "expires_at_ns": exp, "max_in_yocto": NEAR.to_string()});
        for who in [&u.owner, &stranger, env.factory.as_account()] {
            let r = who
                .call(&u.account, "execute")
                .args_json(args.clone())
                .gas(Gas::from_tgas(100))
                .transact()
                .await?;
            fails_with(&r, "E_NOT_SELF");
        }
        let r = auto
            .call(&u.account, "execute")
            .args_json(args.clone())
            .gas(Gas::from_tgas(100))
            .transact()
            .await;
        assert!(format!("{r:?}").contains("MethodNameMismatch"), "the automation key reached execute: {r:?}");
    }
    let r = u.device.call(&u.account, "unwrap_pending").gas(Gas::from_tgas(100)).transact().await;
    assert!(format!("{r:?}").contains("MethodNameMismatch"), "the device key reached unwrap_pending: {r:?}");
    for (m, args) in [
        (
            "on_venue_storage",
            json!({"venue": env.plach.id(), "amount": "1", "window": "0", "day_start": "0"}),
        ),
        ("on_refund_unwrapped", json!({"client_order_id": "x", "amount": "1"})),
        ("on_unwrap_pending", json!({})),
    ] {
        let r = stranger.call(&u.account, m).args_json(args).gas(Gas::from_tgas(50)).transact().await?;
        assert!(format!("{:?}", r.into_result().err()).contains("is private"), "{m} reachable by a stranger");
    }
    Ok(())
}
