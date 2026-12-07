//! TA 1.7.0 C70-81 (plan D10, forward review A7, inventory X70-01): an existing door's name keeps its 1.6.0 meaning;
//! the pause is a new door. 1.6.0 (UNRLZD/contracts@fa50eb18 = monorepo cca18512, trading-account/src/lib.rs:1701,
//! :1895, :2795, :3281; owner.rs:484): the device `revoke_automation`, `owner_revoke_automation` (no arguments) and the
//! signed `revoke_automation` op vacate the automation key (`ak` removed), log `automation_revoked` with `data: {}`,
//! and delete the key (DeleteKey, then `on_relayer_key_deleted`, which logs `relayer_key_deleted{public_key, ok}` and
//! drops the key from the relayer role set once the DeleteKey landed). Every row reads the key on chain
//! (`view_access_key`). The signed door's rows are in ta_owner_signed.rs, the rotation (`next`) row in v170_config.rs.
//!
//!   cargo test --test v170_revoke -- --nocapture                    # this build (contracts/out/)
//!   NT_ACCOUNT_WASM=<parent wasm> cargo test --test v170_revoke     # red on the parent
use integration_tests::v1::*;
use integration_tests::*;
use near_crypto::{KeyType as CKeyType, SecretKey as CSecretKey};
use near_workspaces::operations::{Function, TransactionStatus};
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::Account;
use serde_json::{json, Value};

async fn owner(u: &User, method: &str, args: Value) -> anyhow::Result<ExecutionFinalResult> {
    let tgas = match method {
        "owner_set_automation_key" => DOOR_SET_AUTOMATION_KEY,
        "owner_revoke_automation" => DOOR_REVOKE_AUTOMATION,
        _ => 30,
    };
    Ok(u.owner
        .call(&u.account, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

/// `execute` from the device at `tgas` (a door's own gas, measured at what the terminal attaches).
async fn device_exec(
    env: &Env,
    u: &User,
    ops: Value,
    id: &str,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    Ok(u.device
        .call(&u.account, "execute")
        .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

/// The device's revoke at the terminal's 1.7.0 30 TGas (packages/trade/src/limits.ts `DEVICE_GAS_BY_TA["1.7.0"]`):
/// one DeleteKey fits (C70-42 B2 DELETE_COST 15.18 TGas + SWEEP_KEEP 2 TGas).
async fn device_revoke(u: &User) -> anyhow::Result<ExecutionFinalResult> {
    Ok(u.device.call(&u.account, "revoke_automation").gas(Gas::from_tgas(30)).transact().await?)
}

/// The `data` of every `event` the transaction logged, in order.
fn events(r: &ExecutionFinalResult, event: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == event && v["standard"] == "nttrade" && v["version"] == "1")
        .map(|v| v["data"].clone())
        .collect()
}

async fn on_chain(rpc: &Rpc, u: &User, pk: &str) -> anyhow::Result<bool> {
    Ok(rpc.key(u.account.as_str(), pk).await?.is_ok())
}

async fn automation(env: &Env, u: &User) -> anyhow::Result<Value> {
    Ok(env.worker.view(&u.account, "get_automation").await?.json()?)
}

fn flags(a: &Value, pk: &str) -> Option<u64> {
    a["keys"].as_array().unwrap().iter().find(|k| k["public_key"] == pk).map(|k| k["flags"].as_u64().unwrap())
}

async fn place_buy(env: &Env, u: &User) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let r = okr(u.device.call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": (NEAR / 10).to_string(), "min_out": "1",
            "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30)).transact().await?)?;
    let id: String = r.json()?;
    Ok(id.parse()?)
}

/// A V0 fire of order `id` signed by the plain automation key `k`.
async fn fire_plain(env: &Env, u: &User, k: &SecretKey, id: u64) -> anyhow::Result<ExecutionFinalResult> {
    Ok(Account::from_secret_key(u.account.clone(), k.clone(), &env.worker)
        .call(&u.account, "execute_order")
        .args_json(
            json!({"order_id": id.to_string(), "ops": env.buy_ops(NEAR / 10, 1, true), "revision": "0"}),
        )
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)
}

async fn install_plain(u: &User) -> anyhow::Result<SecretKey> {
    let k = SecretKey::from_random(KeyType::ED25519);
    ok(owner(
        u,
        "owner_set_automation_key",
        json!({"public_key": k.public_key(), "allowance": NEAR.to_string()}),
    )
    .await?)?;
    Ok(k)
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

/// The slot after a revoke: vacated, nothing installing, no relayer key left once each DeleteKey landed.
async fn vacated(env: &Env, u: &User) -> anyhow::Result<()> {
    let a = automation(env, u).await?;
    assert!(a["current"].is_null() && a["installing"].is_null(), "vacated: {a}");
    assert_eq!(a["keys"], json!([]), "every key out of the role set: {a}");
    let keys: Vec<Value> = env.worker.view(&u.account, "get_relayer_keys").await?.json()?;
    assert!(keys.is_empty(), "{keys:?}");
    Ok(())
}

/// 1.6.0's revoke on the device door and the owner's predecessor door: the key is deleted on chain, the slot
/// vacated, `automation_revoked{}` then `relayer_key_deleted{public_key, ok: true}` (1.6.0's names and shapes). As
/// on 1.6.0, the owner installs again afterwards and the new key fires: nothing of the revoke carries over.
#[tokio::test]
async fn revoke_deletes_the_key_on_both_doors() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    for door in ["device", "owner"] {
        let u = env.user(&format!("rv{door}"), 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
        let k = install_plain(&u).await?;
        let pk = k.public_key().to_string();
        assert!(on_chain(&rpc, &u, &pk).await?);
        let r = if door == "device" {
            device_revoke(&u).await?
        } else {
            // a stray argument (the unreleased 1.7 `delete`) is ignored, as 1.6.0 ignores it: one meaning
            owner(&u, "owner_revoke_automation", json!({"delete": false})).await?
        };
        println!("GAS {door} revoke_automation (plain key): {:?}", gas_by_receipt(&r));
        let r = okr(r)?;
        assert_eq!(events(&r, "automation_revoked"), vec![json!({})], "{door}: 1.6.0's event");
        assert_eq!(
            events(&r, "relayer_key_deleted"),
            vec![json!({"public_key": pk, "ok": true})],
            "{door}: the DeleteKey landed"
        );
        assert!(events(&r, "automation_paused").is_empty());
        assert!(!on_chain(&rpc, &u, &pk).await?, "{door}: the key is deleted on chain");
        vacated(&env, &u).await?;
        // a second revoke of an empty slot is a no-op, as on 1.6.0 (no event, no receipt beyond its own)
        let r = okr(device_revoke(&u).await?)?;
        assert!(events(&r, "automation_revoked").is_empty(), "{door}: nothing to revoke");
        // revoke then install: the new key is current, unpaused, and fires
        let k2 = install_plain(&u).await?;
        let a = automation(&env, &u).await?;
        assert_eq!(
            (a["current"].as_str(), flags(&a, &k2.public_key().to_string())),
            (Some(&*k2.public_key().to_string()), Some(0)),
            "{a}"
        );
        let id = place_buy(&env, &u).await?;
        let r = okr(fire_plain(&env, &u, &k2, id).await?)?;
        assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{door}: the new key fires");
    }
    Ok(())
}

/// The pause is a new door: the device's `Op::PauseAutomation` and `owner_pause_automation` keep the key (on chain,
/// still current) and refuse its fires (`E_AUTOMATION_RETIRED`); `automation_paused{by}`, never `automation_revoked`.
/// The device lifts its own pause (`ResumeAutomation`), never the owner's; the owner lifts both.
#[tokio::test]
async fn pause_doors_keep_the_key_and_resume_lifts_them() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let u = env.user("pz", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let k = install_plain(&u).await?;
    let pk = k.public_key().to_string();
    let id = place_buy(&env, &u).await?;
    // the device's pause
    let r = device_exec(&env, &u, json!([{"PauseAutomation": {}}]), "p1", 30).await?;
    println!("GAS device PauseAutomation: {:?}", gas_by_receipt(&r));
    let r = okr(r)?;
    assert_eq!(events(&r, "automation_paused"), vec![json!({"by": "device"})]);
    assert!(events(&r, "automation_revoked").is_empty(), "a pause is not 1.6.0's revoke");
    assert!(on_chain(&rpc, &u, &pk).await?, "the key is kept");
    assert_eq!(automation(&env, &u).await?["current"], pk);
    fails_with(&fire_plain(&env, &u, &k, id).await?, "E_AUTOMATION_RETIRED");
    ok(device_exec(&env, &u, json!([{"ResumeAutomation": {}}]), "u1", 30).await?)?;
    let r = okr(fire_plain(&env, &u, &k, id).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("order_filled")), "resumed: it fires");
    // the owner's pause (predecessor door)
    let id = place_buy(&env, &u).await?;
    let r = owner(&u, "owner_pause_automation", json!({})).await?;
    println!("GAS owner_pause_automation: {:?}", gas_by_receipt(&r));
    let r = okr(r)?;
    assert_eq!(events(&r, "automation_paused"), vec![json!({"by": "owner"})]);
    assert!(on_chain(&rpc, &u, &pk).await?, "the key is kept");
    fails_with(&fire_plain(&env, &u, &k, id).await?, "E_AUTOMATION_RETIRED");
    fails_with(&device_exec(&env, &u, json!([{"ResumeAutomation": {}}]), "u2", 30).await?, "E_OWNER_REVOKED");
    ok(owner(&u, "owner_resume_automation", json!({})).await?)?;
    let r = okr(fire_plain(&env, &u, &k, id).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("order_filled")), "the owner lifted it: it fires");
    // a paused slot still revokes with 1.6.0's meaning (the device's revoke over the owner's pause)
    ok(owner(&u, "owner_pause_automation", json!({})).await?)?;
    let r = okr(device_revoke(&u).await?)?;
    assert_eq!(events(&r, "automation_revoked"), vec![json!({})]);
    assert!(!on_chain(&rpc, &u, &pk).await?, "deleted");
    vacated(&env, &u).await?;
    Ok(())
}

/// A revoke while an install is in flight (an owner transaction [set(G), revoke], so the revoke runs before G's AddKey
/// lands): the current plain key is deleted at once, G lands but is never current (retired: refused) and the next
/// sweep deletes it. 1.6.0 let such a G land current: the revoke now vacates the whole slot.
#[tokio::test]
async fn revoke_during_a_pending_install() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let u = env.user("ri", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let p = install_plain(&u).await?.public_key().to_string();
    let g = CSecretKey::from_random(CKeyType::ED25519);
    let set = Function::new("owner_set_automation_key")
        .args_json(json!({"public_key": wk(&g), "allowance": "0", "gas_key": true}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60));
    let revoke = Function::new("owner_revoke_automation")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60));
    let r = okr(u.owner.batch(&u.account).call(set).call(revoke).transact().await?)?;
    println!("GAS [set, owner_revoke_automation]: {:?}", gas_by_receipt(&r));
    assert_eq!(events(&r, "automation_revoked"), vec![json!({})]);
    assert!(!on_chain(&rpc, &u, &p).await?, "the current key is deleted at once");
    let gk = g.public_key().to_string();
    assert!(on_chain(&rpc, &u, &gk).await?, "G's AddKey landed after the revoke");
    let a = automation(&env, &u).await?;
    assert!(a["current"].is_null(), "never current: {a}");
    assert_eq!(flags(&a, &gk).map(|f| f & 2), Some(2), "retired: {a}");
    // and unfunded (queue-contract Q9: no TA door funds a gas key; the platform never funds a retired one, R2), G
    // cannot even pay for a transaction: the protocol refuses its fire
    assert_eq!(rpc.gas_key(u.account.as_str(), &g.public_key()).await?.0, 0);
    let id = place_buy(&env, &u).await?;
    let r = rpc
        .send(u.account.as_str(), &g, true, u.account.as_str(), fire(id, &env.buy_ops(NEAR / 10, 1, true)))
        .await;
    let e = format!("{:?}", r.err());
    assert!(e.contains("NotEnoughGasKeyBalance"), "{e}");
    env.worker.fast_forward(120).await?;
    ok(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
    assert!(!on_chain(&rpc, &u, &gk).await?, "the sweep deleted it");
    vacated(&env, &u).await?;
    Ok(())
}

/// A gas key's revoke: deleted at once when the account is not in flight (its float, <= 1 N, burns with it). In
/// flight (a swap's settle still to run: the mock token holds it) its refunds still land on it (247-gas-key.md rule 6),
/// so it is retired at once (refused, out of the slot) and deleted by `retry_dead_keys` right after the settle.
#[tokio::test]
async fn revoke_of_a_gas_key() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    for in_flight in [false, true] {
        let u = env.user(if in_flight { "rgf" } else { "rgs" }, 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
        let g = install_gas(&env, &u).await?;
        let gk = g.public_key().to_string();
        assert_eq!(rpc.gas_key(u.account.as_str(), &g.public_key()).await?.0, NEAR / 2);
        ok(env.exec(&u.device, &u.account, env.buy_ops(NEAR / 10, 1, true), "buy", NEAR).await?)?;
        let live = if in_flight {
            ok(env.meme.call("hold_next").transact().await?)?;
            let amount = env.ft_balance(env.meme.id(), &u.account).await? / 2;
            let exp = env.now_ns().await? + 60_000_000_000;
            let tx = u
                .device
                .call(&u.account, "execute")
                .args_json(json!({"ops": env.sell_ops(amount, 1, false), "client_order_id": "swap",
                    "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
                .gas(Gas::from_tgas(300))
                .transact_async()
                .await?;
            while env.meme.view("held").await?.json::<u32>()? == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Some(tx)
        } else {
            None
        };
        let r = device_revoke(&u).await?;
        println!("GAS device revoke_automation (gas key, in flight {in_flight}): {:?}", gas_by_receipt(&r));
        let r = okr(r)?;
        assert_eq!(events(&r, "automation_revoked"), vec![json!({})]);
        let a = automation(&env, &u).await?;
        assert!(a["current"].is_null(), "{a}");
        if in_flight {
            assert!(events(&r, "relayer_key_deleted").is_empty(), "no DeleteKey while in flight");
            assert!(on_chain(&rpc, &u, &gk).await?, "kept until the account settles");
            assert_eq!(flags(&a, &gk).map(|f| f & 2), Some(2), "retired: {a}");
            let id = place_buy(&env, &u).await?;
            let f = rpc
                .send(
                    u.account.as_str(),
                    &g,
                    true,
                    u.account.as_str(),
                    fire(id, &env.buy_ops(NEAR / 10, 1, true)),
                )
                .await?;
            assert_eq!(panic_code(&f).as_deref(), Some("E_AUTOMATION_RETIRED"), "refused at once: {f}");
            ok(env.meme.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
            let tx = live.expect("the held sell");
            ok(logged_event(&tx, "settled").await?)?;
            let r = okr(env
                .root
                .call(&u.account, "retry_dead_keys")
                .gas(Gas::from_tgas(100))
                .transact()
                .await?)?;
            assert_eq!(events(&r, "relayer_key_deleted"), vec![json!({"public_key": gk, "ok": true})]);
        } else {
            assert_eq!(events(&r, "relayer_key_deleted"), vec![json!({"public_key": gk, "ok": true})]);
        }
        assert!(!on_chain(&rpc, &u, &gk).await?, "in flight {in_flight}: deleted on chain");
        vacated(&env, &u).await?;
    }
    Ok(())
}

/// What the protocol pays the account for `tx`'s contract execution: its `burnt_gas_reward` of each receipt's WASM gas
/// (`metadata.gas_profile`), at the price that receipt's burn was charged.
fn contract_reward(tx: &Value, reward: (u128, u128)) -> u128 {
    let mut total = 0u128;
    for o in tx["receipts_outcome"].as_array().unwrap() {
        let out = &o["outcome"];
        let burnt = out["gas_burnt"].as_u64().unwrap() as u128;
        if burnt == 0 {
            continue;
        }
        let price = out["tokens_burnt"].as_str().unwrap().parse::<u128>().unwrap() / burnt;
        let wasm: u128 = out["metadata"]["gas_profile"]
            .as_array()
            .map(|p| {
                p.iter()
                    .filter(|e| e["cost_category"] == "WASM_HOST_COST")
                    .map(|e| e["gas_used"].as_str().unwrap().parse::<u128>().unwrap())
                    .sum()
            })
            .unwrap_or(0);
        total += wasm * reward.0 / reward.1 * price;
    }
    total
}

/// C70-81 (CTO review point b): what a retired key not yet deleted can burn. A swap holds the DeleteKey (in flight), so
/// the rotated-out plain key and the revoked gas key stay on chain, refused.
/// - plain: each refused fire burns its first receipt's gas from the account, inside the key's own allowance, so the
///   bound is what is left of that allowance, nothing else moves.
/// - gas key: a refused fire burns from the key's own float, the account's balance doesn't move (the float burns on the
///   DeleteKey anyway).
/// - a refused fire reverts, so it never extends the in-flight mark: `retry_dead_keys` deletes the key once the swap's
///   window ends, and does nothing before.
#[tokio::test]
async fn a_retired_keys_refused_fires_burn_is_bounded() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let balance = |id: near_workspaces::AccountId| {
        let w = env.worker.clone();
        async move { anyhow::Ok(w.view_account(&id).await?.balance.as_yoctonear()) }
    };

    let cfg = rpc
        .call("EXPERIMENTAL_protocol_config", json!({"finality": "final"}))
        .await?
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let r = &cfg["runtime_config"]["transaction_costs"]["burnt_gas_reward"];
    let reward = (r[0].as_u64().unwrap() as u128, r[1].as_u64().unwrap() as u128);
    println!("REWARD the protocol's burnt_gas_reward: {} / {}", reward.0, reward.1);

    // plain
    let u = env.user("rbp", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let k = install_plain(&u).await?;
    let pk = k.public_key().to_string();
    let live = held_sell(&env, &u).await?;
    let k2 = SecretKey::from_random(KeyType::ED25519);
    ok(owner(
        &u,
        "owner_set_automation_key",
        json!({"public_key": k2.public_key(), "allowance": NEAR.to_string()}),
    )
    .await?)?;
    assert!(on_chain(&rpc, &u, &pk).await?, "in flight: the DeleteKey waits");
    assert_eq!(flags(&automation(&env, &u).await?, &pk).map(|f| f & 2), Some(2), "retired");
    let id = place_buy(&env, &u).await?;
    let allowance = |v: Value| -> u128 {
        v["permission"]["FunctionCall"]["allowance"].as_str().unwrap().parse().unwrap()
    };
    // a refund lands blocks after the outcome: each read below has every refund landed
    env.worker.fast_forward(5).await?;
    let a0 = allowance(rpc.key(u.account.as_str(), &pk).await?.map_err(|e| anyhow::anyhow!("{e}"))?);
    let b0 = balance(u.account.clone()).await?;
    const FIRES: u128 = 3;
    let mut burnt = 0u128;
    let mut paid = 0u128;
    for _ in 0..FIRES {
        let f = fire_plain(&env, &u, &k, id).await?;
        fails_with(&f, "E_AUTOMATION_RETIRED");
        let hash = f.outcome().transaction_hash.to_string();
        paid += contract_reward(&rpc.outcome(&hash, u.account.as_str(), "FINAL").await?, reward);
        println!("GAS a retired plain key's refused fire: {:?} (attached 250 TGas)", gas_by_receipt(&f));
        burnt += f.total_gas_burnt.as_gas() as u128;
    }
    env.worker.fast_forward(5).await?;
    let a1 = allowance(rpc.key(u.account.as_str(), &pk).await?.map_err(|e| anyhow::anyhow!("{e}"))?);
    let b1 = balance(u.account.clone()).await?;
    println!(
        "BURN plain: {FIRES} refused fires, {:.3} TGas burnt, allowance -{} yN, account -{} yN (allowance left {} yN)",
        burnt as f64 / 1e12,
        a0 - a1,
        b0 - b1,
        a1
    );
    assert!(a1 < a0, "the allowance pays the burn");
    println!("REWARD plain: traced {paid} yN, allowance loss - account loss = {} yN", (a0 - a1) - (b0 - b1));
    assert_eq!((a0 - a1) - (b0 - b1), paid, "the account's loss is the burn less the contract reward");
    let r = okr(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
    assert!(events(&r, "relayer_key_deleted").is_empty(), "still in flight: nothing deleted");
    println!(
        "KEEPER a retry in flight, nothing deleted: {:.3} TGas burnt {:?}",
        r.total_gas_burnt.as_gas() as f64 / 1e12,
        gas_by_receipt(&r)
    );
    release_held_sell(&env, &live).await?;
    let r = okr(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
    println!(
        "KEEPER a retry that deletes one key: {:.3} TGas burnt {:?}",
        r.total_gas_burnt.as_gas() as f64 / 1e12,
        gas_by_receipt(&r)
    );
    assert_eq!(events(&r, "relayer_key_deleted"), vec![json!({"public_key": pk, "ok": true})]);
    assert!(!on_chain(&rpc, &u, &pk).await?, "deleted: nothing more can burn");

    // gas key
    let u = env.user("rbg", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let g = install_gas(&env, &u).await?;
    let gk = g.public_key().to_string();
    let live = held_sell(&env, &u).await?;
    ok(device_revoke(&u).await?)?;
    assert!(on_chain(&rpc, &u, &gk).await?, "in flight: the DeleteKey waits");
    let id = place_buy(&env, &u).await?;
    env.worker.fast_forward(5).await?;
    let f0 = rpc.gas_key(u.account.as_str(), &g.public_key()).await?.0;
    let b0 = balance(u.account.clone()).await?;
    let mut paid = 0u128;
    for _ in 0..FIRES {
        let f = rpc
            .send(
                u.account.as_str(),
                &g,
                true,
                u.account.as_str(),
                fire(id, &env.buy_ops(NEAR / 10, 1, true)),
            )
            .await?;
        assert_eq!(panic_code(&f).as_deref(), Some("E_AUTOMATION_RETIRED"), "{f}");
        paid += contract_reward(&f, reward);
    }
    env.worker.fast_forward(5).await?;
    let f1 = rpc.gas_key(u.account.as_str(), &g.public_key()).await?.0;
    let b1 = balance(u.account.clone()).await?;
    println!(
        "BURN gas key: {FIRES} refused fires, float -{} yN, account {:+} yN (float left {f1} yN)",
        f0 - f1,
        b1 as i128 - b0 as i128
    );
    assert!(f1 < f0, "the float pays the burn");
    println!("REWARD gas key: traced {paid} yN, account gain {} yN", b1 - b0);
    assert_eq!(b1 - b0, paid, "the account's only change is the contract reward: it pays nothing");
    release_held_sell(&env, &live).await?;
    let r = okr(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
    assert_eq!(events(&r, "relayer_key_deleted"), vec![json!({"public_key": gk, "ok": true})]);
    Ok(())
}

/// A buy that settled, then a sell whose settle stays live: the token holds the swap's result until `release_held_sell`.
async fn held_sell(env: &Env, u: &User) -> anyhow::Result<TransactionStatus> {
    ok(env.exec(&u.device, &u.account, env.buy_ops(NEAR / 10, 1, true), "buy", NEAR).await?)?;
    ok(env.meme.call("hold_next").transact().await?)?;
    let amount = env.ft_balance(env.meme.id(), &u.account).await? / 2;
    let exp = env.now_ns().await? + 60_000_000_000;
    let tx = u
        .device
        .call(&u.account, "execute")
        .args_json(json!({"ops": env.sell_ops(amount, 1, false), "client_order_id": "swap",
            "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    while env.meme.view("held").await?.json::<u32>()? == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(tx)
}

async fn release_held_sell(env: &Env, tx: &TransactionStatus) -> anyhow::Result<()> {
    ok(env.meme.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    ok(logged_event(tx, "settled").await?)
}

/// The block height of each receipt of a final outcome, in its order.
async fn heights(rpc: &Rpc, o: &Value) -> anyhow::Result<Vec<u64>> {
    let mut v = vec![];
    for r in o["receipts_outcome"].as_array().unwrap() {
        let b = rpc
            .call("block", json!({"block_id": r["block_hash"]}))
            .await?
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        v.push(b["header"]["height"].as_u64().unwrap());
    }
    Ok(v)
}

/// A revoke while a fire of the plain key is in flight: the fire and the device's revoke are submitted back to back,
/// so the revoke runs while the fire's swap receipts are still running (checked: the revoke's block is before the
/// block of the fire's settle). As 1.6.0, the key's DeleteKey goes at once (a plain key's refunds land on the account
/// whether or not the key exists); the fire settles normally and the key is gone.
#[tokio::test]
async fn revoke_while_a_fire_is_in_flight() -> anyhow::Result<()> {
    use near_primitives::transaction::{Action, FunctionCallAction};
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let u = env.user("rf", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let ta = u.account.to_string();
    let k = install_plain(&u).await?;
    let pk = k.public_key().to_string();
    let sk: CSecretKey = k.to_string().parse()?;
    let dsk: CSecretKey = u.device_sk.to_string().parse()?;
    let id = place_buy(&env, &u).await?;
    let revoke = vec![Action::FunctionCall(Box::new(FunctionCallAction {
        method_name: "revoke_automation".into(),
        args: b"{}".to_vec(),
        gas: near_primitives::gas::Gas::from_gas(30 * TGAS), // the terminal's 1.7.0 (limits.ts DEVICE_GAS_BY_TA)
        deposit: near_primitives::types::Balance::from_yoctonear(0),
    }))];
    let hf = rpc.submit(&ta, &sk, false, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
    let hr = rpc.submit(&ta, &dsk, false, &ta, revoke).await?;
    let (f, r) = (rpc.outcome(&hf, &ta, "FINAL").await?, rpc.outcome(&hr, &ta, "FINAL").await?);
    assert_eq!((panic_code(&f), panic_code(&r)), (None, None), "{f} {r}");
    let (fh, rh) = (heights(&rpc, &f).await?, heights(&rpc, &r).await?);
    let settle = f["receipts_outcome"]
        .as_array()
        .unwrap()
        .iter()
        .position(|o| {
            o["outcome"]["logs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l.as_str().unwrap().contains("order_filled"))
        })
        .expect("the fire settled");
    println!("fire receipts at blocks {fh:?} (settle {}), revoke at {rh:?}", fh[settle]);
    assert!(rh[0] < fh[settle], "the revoke ran while the fire was in flight: {rh:?} vs {fh:?}");
    assert_eq!(logs(&r, "automation_revoked"), vec![json!({})]);
    assert_eq!(
        logs(&r, "relayer_key_deleted"),
        vec![json!({"public_key": pk, "ok": true})],
        "deleted at once"
    );
    let o: Value = env
        .worker
        .view(&u.account, "get_order")
        .args_json(json!({"order_id": id.to_string()}))
        .await?
        .json()?;
    assert!(o.is_null(), "filled, nothing left pending: {o}");
    assert!(!on_chain(&rpc, &u, &pk).await?, "the key is deleted on chain");
    vacated(&env, &u).await?;
    Ok(())
}
