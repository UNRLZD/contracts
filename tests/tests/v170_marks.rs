//! TA 1.7.0 C70-58 (R2-09, time rules T7, T8, D4): a mark ends at its own callback; the height is only the fallback for a
//! callback that never runs. Every caller of `in_flight()` has a row with a callback live (refused: the mock token holds
//! the swap's result in a yield, so the settle has not run) and one where it already ran (allowed in the next call, where
//! 1.6.0's height made it wait). The Chain and the lock rows are in v170_chains.rs, the signed door's in ta_owner_signed.rs.
//!
//!   cargo test --test v170_marks -- --nocapture                    # this build (contracts/out/)
//!   NT_ACCOUNT_WASM=<parent wasm> cargo test --test v170_marks     # red on the parent
use integration_tests::v1::*;
use integration_tests::*;
use near_crypto::{KeyType as CKeyType, SecretKey as CSecretKey};
use near_workspaces::operations::TransactionStatus;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{AccessKey, Gas, KeyType, NearToken, SecretKey};
use near_workspaces::Account;
use serde_json::{json, Value};

const K_IN_FLIGHT: &[u8] = b"if";

async fn owner(u: &User, method: &str, args: Value) -> anyhow::Result<ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

fn events(r: &ExecutionFinalResult, event: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == event)
        .map(|v| v["data"].clone())
        .collect()
}

/// A user holding MEME (a buy that settled).
async fn trader(env: &Env, name: &str) -> anyhow::Result<User> {
    let u = env.user(name, 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    ok(env.exec(&u.device, &u.account, env.buy_ops(NEAR / 2, 1, true), "buy", NEAR).await?)?;
    Ok(u)
}

async fn held(env: &Env) -> anyhow::Result<u32> {
    Ok(env.meme.view("held").await?.json()?)
}

/// A sell whose settle is live: the token holds the swap's result until `settled`.
async fn live_sell(env: &Env, u: &User, id: &str) -> anyhow::Result<TransactionStatus> {
    let before = held(env).await?;
    ok(env.meme.call("hold_next").transact().await?)?;
    let amount = env.ft_balance(env.meme.id(), &u.account).await? / 8;
    let exp = env.now_ns().await? + 60_000_000_000;
    let tx = u
        .device
        .call(&u.account, "execute")
        .args_json(json!({"ops": env.sell_ops(amount, 1, false), "client_order_id": id,
            "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    for _ in 0..1000 {
        if held(env).await? > before {
            return Ok(tx);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    anyhow::bail!("the sell never reached the hold")
}

/// The oldest held swap goes on; its settle has run when this returns.
async fn settled(env: &Env, tx: TransactionStatus) -> anyhow::Result<()> {
    ok(env.meme.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    ok(logged_event(&tx, "settled").await?)?;
    Ok(())
}

fn upgrade_test() -> Vec<u8> {
    out("trading_account_upgrade_test")
}

/// owner_upgrade: live refused, code unchanged; the next call after the settle installs. 1.6.0 waited 100 blocks.
#[tokio::test]
async fn c70_58_owner_upgrade() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = trader(&env, "uo").await?;
    let v2 = env.deploy_global(upgrade_test()).await?;
    let tx = live_sell(&env, &u, "s").await?;
    fails_with(&owner(&u, "owner_upgrade", json!({"code_hash": v2})).await?, "E_IN_FLIGHT");
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    settled(&env, tx).await?;
    ok(owner(&u, "owner_upgrade", json!({"code_hash": v2})).await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "upgrade-test");
    Ok(())
}

/// The permissionless apply: live `auto_upgrade_refused{in_flight}`; the next call after the settle installs.
#[tokio::test]
async fn c70_58_apply_auto_upgrade() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = trader(&env, "ua").await?;
    let v2 = env.deploy_global(upgrade_test()).await?;
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": v2, "signed_code": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    ok(owner(&u, "owner_set_auto_upgrade", json!({"enabled": true})).await?)?;
    let stranger = sub(&env.root, "anyone", 5 * NEAR).await?;
    let apply = || {
        stranger
            .call(&u.account, "apply_auto_upgrade")
            .args_json(json!({}))
            .gas(Gas::from_tgas(300))
            .transact()
    };
    let tx = live_sell(&env, &u, "s").await?;
    let r = okr(apply().await?)?;
    assert_eq!(events(&r, "auto_upgrade_refused")[0]["reason"], "in_flight", "{:?}", r.logs());
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    settled(&env, tx).await?;
    let r = okr(apply().await?)?;
    assert!(events(&r, "auto_upgrade_refused").is_empty(), "{:?}", r.logs());
    assert_eq!(env.config(&u.account).await?["version"], "upgrade-test");
    Ok(())
}

/// `migrate` (F3), called by the account itself: the doors never let a batch start under a live callback, so a full-access
/// key patched in reaches it directly.
#[tokio::test]
async fn c70_58_migrate() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = trader(&env, "um").await?;
    let k = SecretKey::from_random(KeyType::ED25519);
    env.worker.patch(&u.account).access_key(k.public_key(), AccessKey::full_access()).transact().await?;
    let me = Account::from_secret_key(u.account.clone(), k, &env.worker);
    let migrate = || me.call(&u.account, "migrate").args_json(json!({})).gas(Gas::from_tgas(300)).transact();
    let tx = live_sell(&env, &u, "s").await?;
    fails_with(&migrate().await?, "E_IN_FLIGHT");
    settled(&env, tx).await?;
    ok(migrate().await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    Ok(())
}

async fn install_gas(env: &Env, u: &User) -> anyhow::Result<CSecretKey> {
    let g = CSecretKey::from_random(CKeyType::ED25519);
    ok(owner(
        u,
        "owner_set_automation_key",
        json!({"public_key": wk(&g), "allowance": "0", "gas_key": true, "lanes": 4}),
    )
    .await?)?;
    // queue-contract Q9 (automation-gas.md R2): the platform's float, from outside; no TA door funds a gas key
    let hot = sub(&u.owner, "hot", NEAR).await?;
    Rpc(env.worker.rpc_addr()).top_up(&hot, u.account.as_str(), &g.public_key(), NEAR / 2).await?;
    Ok(g)
}

async fn retry(env: &Env, u: &User) -> anyhow::Result<ExecutionFinalResult> {
    okr(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)
}

/// `sweep_keys` (automation.rs): a retired gas key's refunds land on it, so its DeleteKey waits on `in_flight()`. Live: the
/// rotation and `retry_dead_keys` keep it. Settled: the next `retry_dead_keys` deletes it. 1.6.0's height held it 100 blocks
/// after any swap and 300 after a lock, whether or not the callback had run.
#[tokio::test]
async fn c70_58_a_retired_gas_keys_delete() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let u = trader(&env, "uk").await?;
    let g = install_gas(&env, &u).await?;
    let gk = g.public_key().to_string();
    let tx = live_sell(&env, &u, "s").await?;
    let next = SecretKey::from_random(KeyType::ED25519);
    ok(owner(
        &u,
        "owner_set_automation_key",
        json!({"public_key": next.public_key(), "allowance": NEAR.to_string()}),
    )
    .await?)?;
    let r = retry(&env, &u).await?;
    assert!(events(&r, "relayer_key_deleted").is_empty(), "held under a live callback: {:?}", r.logs());
    assert!(rpc.key(u.account.as_str(), &gk).await?.is_ok(), "kept while the settle is live");
    settled(&env, tx).await?;
    let r = retry(&env, &u).await?;
    assert_eq!(
        events(&r, "relayer_key_deleted"),
        vec![json!({"public_key": gk, "ok": true})],
        "{:?}",
        r.logs()
    );
    assert!(rpc.key(u.account.as_str(), &gk).await?.is_err(), "deleted right after the settle");
    Ok(())
}

/// `revoke` (automation.rs): a gas key's DeleteKey in the revoke itself unless a callback is live. A live one: retired, then
/// deleted by the first `retry_dead_keys` after the settle. A settled one: deleted by the revoke at once.
#[tokio::test]
async fn c70_58_a_gas_keys_revoke() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let revoke = |u: &User| {
        let (d, a) = (u.device.clone(), u.account.clone());
        async move { okr(d.call(&a, "revoke_automation").gas(Gas::from_tgas(30)).transact().await?) }
    };
    let u = trader(&env, "ur").await?;
    let g = install_gas(&env, &u).await?;
    let gk = g.public_key().to_string();
    let tx = live_sell(&env, &u, "s").await?;
    let r = revoke(&u).await?;
    assert!(events(&r, "relayer_key_deleted").is_empty(), "live: {:?}", r.logs());
    assert!(rpc.key(u.account.as_str(), &gk).await?.is_ok(), "live: kept");
    settled(&env, tx).await?;
    let r = retry(&env, &u).await?;
    assert_eq!(
        events(&r, "relayer_key_deleted"),
        vec![json!({"public_key": gk, "ok": true})],
        "{:?}",
        r.logs()
    );

    let u = trader(&env, "us").await?;
    let g = install_gas(&env, &u).await?;
    let gk = g.public_key().to_string();
    ok(env.exec(&u.device, &u.account, env.buy_ops(NEAR / 10, 1, false), "settled", NEAR).await?)?;
    let r = revoke(&u).await?;
    assert_eq!(
        events(&r, "relayer_key_deleted"),
        vec![json!({"public_key": gk, "ok": true})],
        "{:?}",
        r.logs()
    );
    assert!(rpc.key(u.account.as_str(), &gk).await?.is_err(), "settled: deleted by the revoke");
    Ok(())
}

/// `unwrap_pending`: live `E_IN_FLIGHT`; the next call after the settle runs.
#[tokio::test]
async fn c70_58_unwrap_pending() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = trader(&env, "uu").await?;
    env.worker.patch_state(&u.account, b"uw", &1u128.to_le_bytes()).await?;
    let stranger = sub(&env.root, "anyone", 5 * NEAR).await?;
    let call = || stranger.call(&u.account, "unwrap_pending").gas(Gas::from_tgas(100)).transact();
    let tx = live_sell(&env, &u, "s").await?;
    fails_with(&call().await?, "E_IN_FLIGHT");
    settled(&env, tx).await?;
    let r = okr(call().await?)?;
    assert_eq!(events(&r, "unwrap_pending").len(), 1, "{:?}", r.logs());
    Ok(())
}

/// Overlapping fires: one settling never ends the other. Idle again, the account holds no record of either.
#[tokio::test]
async fn c70_58_overlapping_fires() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = trader(&env, "uv").await?;
    let idle = env.worker.view_account(&u.account).await?.storage_usage;
    let a = live_sell(&env, &u, "a").await?;
    let b = live_sell(&env, &u, "b").await?;
    let state = env.worker.view_state(&u.account).await?;
    println!("`if` while two fires are live: {} bytes", state.get(K_IN_FLIGHT).map_or(0, Vec::len));
    assert_eq!(state.get(K_IN_FLIGHT).map(Vec::len), Some(20), "one record, whatever the fires");
    let again = || owner(&u, "owner_upgrade", json!({"code_hash": env.code_hash}));
    settled(&env, a).await?;
    fails_with(&again().await?, "E_IN_FLIGHT");
    settled(&env, b).await?;
    assert!(!env.worker.view_state(&u.account).await?.contains_key(K_IN_FLIGHT), "nothing stored when idle");
    println!(
        "storage: idle {idle} B, after two fires {} B",
        env.worker.view_account(&u.account).await?.storage_usage
    );
    ok(again().await?)?;
    Ok(())
}

/// The fallback: a callback that hasn't run by its height no longer holds the door (the only thing a height still does),
/// and when it lands late it can't end a newer fire's mark.
#[tokio::test]
async fn c70_58_the_fallback_and_a_late_callback() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = trader(&env, "uf").await?;
    let again = || owner(&u, "owner_upgrade", json!({"code_hash": env.code_hash}));
    let old = live_sell(&env, &u, "old").await?;
    fails_with(&again().await?, "E_IN_FLIGHT");
    env.worker.fast_forward(101).await?;
    ok(again().await?)?;
    let new = live_sell(&env, &u, "new").await?;
    fails_with(&again().await?, "E_IN_FLIGHT");
    settled(&env, old).await?;
    fails_with(&again().await?, "E_IN_FLIGHT");
    settled(&env, new).await?;
    ok(again().await?)?;
    Ok(())
}

/// `owner_release_lock`: owner only, 1 yocto; no lock `E_NO_LOCK`.
#[tokio::test]
async fn c70_58_owner_release_lock_refusals() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("ul", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let args = json!({"token": env.meme.id()});
    fails_with(&owner(&u, "owner_release_lock", args.clone()).await?, "E_NO_LOCK");
    let d = u.device.call(&u.account, "owner_release_lock").args_json(args.clone()).transact().await;
    assert!(d.is_err(), "a device's key isn't let in: {d:?}");
    let stranger = sub(&env.root, "anyone", 5 * NEAR).await?;
    let r = stranger
        .call(&u.account, "owner_release_lock")
        .args_json(args.clone())
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?;
    fails_with(&r, "E_NOT_OWNER");
    let n = u.owner.call(&u.account, "owner_release_lock").args_json(args).transact().await?;
    fails_with(&n, "E_ONE_YOCTO");
    Ok(())
}

/// A retired gas key, the permissionless retry the keeper sends, and a user who keeps trading. Healthy: a settle ends its
/// mark, so a retry in flight deletes nothing and the next one after the settle deletes the key, however often the user
/// trades. A callback that died stays counted (`Marks.live`): one fire inside its window joins it and extends `until`,
/// so a user firing faster than SETTLE_WINDOW_BLOCKS holds the door until they pause for one window. A fire after the
/// window opens a new one and ends the hold. Prints each number. The past-8 cap in flight: d2b_past_eight_retired_keys
/// (v170_gas_key.rs). The `if` record is patched as a callback that died leaves it: no settle can be made to die here.
#[tokio::test]
async fn c70_58_worst_case_a_user_who_keeps_trading() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let height = || async { anyhow::Ok(env.worker.view_block().await?.height()) };
    // a retired gas key, kept: the callback died just before the rotation
    let died = |name: &'static str| {
        let env = &env;
        async move {
            let u = trader(env, name).await?;
            let g = install_gas(env, &u).await?;
            let h = env.worker.view_block().await?.height();
            let mut m = (h + 100).to_le_bytes().to_vec();
            m.extend(h.to_le_bytes());
            m.extend(1u32.to_le_bytes());
            env.worker.patch_state(&u.account, K_IN_FLIGHT, &m).await?;
            let next = SecretKey::from_random(KeyType::ED25519);
            ok(owner(
                &u,
                "owner_set_automation_key",
                json!({"public_key": next.public_key(), "allowance": NEAR.to_string()}),
            )
            .await?)?;
            anyhow::Ok((u, g.public_key().to_string()))
        }
    };
    let buy = |u: User, id: String| {
        let env = &env;
        async move {
            ok(env.exec(&u.device, &u.account, env.buy_ops(NEAR / 100, 1, true), &id, NEAR).await?)?;
            anyhow::Ok(u)
        }
    };

    // healthy: the blocks a fire is in flight (the keeper's odds of a wasted call); the retry itself is
    // c70_58_a_retired_gas_keys_delete
    let u = trader(&env, "wh").await?;
    let h0 = height().await?;
    let u = buy(u, "a".into()).await?;
    println!("WORST healthy: fire to settled {} blocks", height().await? - h0);
    assert!(!env.worker.view_state(&u.account).await?.contains_key(K_IN_FLIGHT), "the settle ended the mark");

    // a callback that died, a fire inside each window: the retry never gets through while the user keeps it up
    let (mut u, gk) = died("wd").await?;
    let start = height().await?;
    let mut fired = height().await?;
    for i in 0..6 {
        env.worker.fast_forward(80).await?;
        let now = height().await?;
        assert!(now - fired < 100, "inside the window: {} blocks", now - fired);
        fired = now;
        u = buy(u, format!("d{i}")).await?;
        let r = retry(&env, &u).await?;
        assert!(events(&r, "relayer_key_deleted").is_empty(), "{:?}", r.logs());
        assert!(rpc.key(u.account.as_str(), &gk).await?.is_ok(), "held");
    }
    println!(
        "WORST a dead callback, a fire every 80-99 blocks: key held {} blocks and counting; `if` {:?}",
        height().await? - start,
        env.worker.view_state(&u.account).await?.get(K_IN_FLIGHT)
    );
    // the user pauses for one window: the next retry deletes it
    env.worker.fast_forward(101).await?;
    let r = retry(&env, &u).await?;
    assert_eq!(
        events(&r, "relayer_key_deleted"),
        vec![json!({"public_key": gk, "ok": true})],
        "{:?}",
        r.logs()
    );

    // a callback that died, a fire each 102 blocks (one a minute at 0.59 s a block): the fire past the window ends it
    let (u, gk) = died("wm").await?;
    env.worker.fast_forward(102).await?;
    let u = buy(u, "m".into()).await?;
    assert!(
        !env.worker.view_state(&u.account).await?.contains_key(K_IN_FLIGHT),
        "a new window, ended by its settle"
    );
    let r = retry(&env, &u).await?;
    assert_eq!(
        events(&r, "relayer_key_deleted"),
        vec![json!({"public_key": gk, "ok": true})],
        "{:?}",
        r.logs()
    );
    println!("WORST a dead callback, one fire a minute: key deleted at the first retry after the first fire");
    Ok(())
}

/// Measurement: the doors' burn with nothing live, on this build or NT_ACCOUNT_WASM (the parent's, to compare: it waits out
/// its height, so this waits too).
#[tokio::test]
#[ignore = "measurement: cargo test --test v170_marks c70_58_doors_gas -- --ignored --nocapture [NT_ACCOUNT_WASM=<parent>]"]
async fn c70_58_doors_gas() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = trader(&env, "go").await?;
    let v2 = env.deploy_global(upgrade_test()).await?;
    env.worker.fast_forward(101).await?;
    let r = okr(owner(&u, "owner_upgrade", json!({"code_hash": v2})).await?)?;
    println!("DOORS owner_upgrade: {:.2} TGas", r.total_gas_burnt.as_gas() as f64 / 1e12);

    let u = trader(&env, "ga").await?;
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": v2, "signed_code": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    ok(owner(&u, "owner_set_auto_upgrade", json!({"enabled": true})).await?)?;
    env.worker.fast_forward(101).await?;
    let stranger = sub(&env.root, "anyone", 5 * NEAR).await?;
    let r = okr(stranger
        .call(&u.account, "apply_auto_upgrade")
        .args_json(json!({}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "upgrade-test", "{:?}", r.logs());
    println!("DOORS apply_auto_upgrade: {:.2} TGas", r.total_gas_burnt.as_gas() as f64 / 1e12);
    Ok(())
}
