//! Sandbox E2E tests for `DexKind::Adapter` onboarding purely via Factory 1.4.0 overlay config
//! (`venues:0` + TA `sync_platform_config`) without redeploying TA, plus instant `FtTransferCall`,
//! `Op::Chain`, `Op::Route` (`ChainLeg::AdapterSwap`), and 24/7 co-signed limit order execution.
//!
//! Run:
//!   cargo test --manifest-path contracts/tests/Cargo.toml --test v170_adapter -- --test-threads=4
use anyhow::Result;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use integration_tests::*;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const MEME: u128 = 1_000_000_000_000_000_000;

fn events(r: &near_workspaces::result::ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

fn sha256_hex(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    let mut out = String::with_capacity(64);
    for b in d {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn cosig_msg(account: &str, order_id: u64, rev: u64, h: u64, f: &Value) -> Vec<u8> {
    let mut b = vec![];
    let s = |b: &mut Vec<u8>, x: &str| {
        b.extend((x.len() as u32).to_le_bytes());
        b.extend(x.as_bytes());
    };
    let u = |x: &Value| x.as_str().unwrap().parse::<u128>().unwrap();
    s(&mut b, "nttrade-fireterms-v2");
    s(&mut b, account);
    s(&mut b, "relayer");
    b.extend(order_id.to_le_bytes());
    b.extend(rev.to_le_bytes());
    b.extend(h.to_le_bytes());
    b.extend(f["nonce"].as_u64().unwrap().to_le_bytes());
    b.extend(u(&f["min_out_final"]).to_le_bytes());
    let path = f["path"].as_array().unwrap();
    b.extend((path.len() as u32).to_le_bytes());
    for st in path {
        b.extend(u(&st["amount_in"]).to_le_bytes());
        let hops = st["hops"].as_array().unwrap();
        b.extend((hops.len() as u32).to_le_bytes());
        for hop in hops {
            s(&mut b, hop["venue"].as_str().unwrap());
            s(&mut b, hop["pool"].as_str().unwrap());
        }
    }
    match f.get("chain_mid").filter(|m| !m.is_null()) {
        Some(m) => {
            b.push(1);
            b.extend(u(&m["min_mid"]).to_le_bytes());
            b.extend(u(&m["max_mid"]).to_le_bytes());
        }
        None => b.push(0),
    }
    match f.get("step") {
        Some(Value::Number(n)) => b.extend([1, 0, n.as_u64().unwrap() as u8]),
        Some(Value::String(_)) => b.extend([1, 1]),
        _ => b.push(0),
    }
    match f.get("width_bps").and_then(|w| w.as_u64()) {
        Some(w) => {
            b.push(1);
            b.extend((w as u32).to_le_bytes());
        }
        None => b.push(0),
    }
    b
}

fn cosig(sk: &SigningKey, ta: &AccountId, order_id: u64, rev: u64, h: u64, f: Value) -> Value {
    let sig = sk.sign(&cosig_msg(ta.as_str(), order_id, rev, h, &f)).to_bytes();
    json!({
        "h": h,
        "fields": f,
        "sigs": [{"key_index": 16, "sig": base64::engine::general_purpose::STANDARD.encode(sig)}]
    })
}

async fn deploy_ft(root: &Account, name: &str) -> Result<Contract> {
    let acc = sub(root, name, 20 * NEAR).await?;
    let c = acc.deploy(&out("mock_ft")).await?.into_result()?;
    ok(c.call("new").transact().await?)?;
    Ok(c)
}

async fn exec(
    env: &Env,
    u: &User,
    ops: Value,
    id: &str,
    tgas: u64,
) -> Result<near_workspaces::result::ExecutionFinalResult> {
    let exp = env.now_ns().await? + 120_000_000_000;
    env.exec_tgas(&u.device, &u.account, ops, id, 10 * NEAR, exp, tgas).await
}

#[tokio::test]
async fn adapter_overlay_onboarding_and_all_flows_e2e() -> Result<()> {
    let env = Env::new().await?;

    // Create user BEFORE mock-adapter is onboarded (proves zero TA redeploy needed).
    let u = env.user("adpuser", 30 * NEAR, (20 * NEAR, 100 * NEAR)).await?;
    let ta = u.account.clone();
    let venues_before: Vec<Value> = env.worker.view(&ta, "get_effective_venues").await?.json()?;

    // Deploy mock-adapter and a second FT ("usdc") for multi-hop Chain tests.
    let adapter_acc = sub(&env.root, "adapter", 50 * NEAR).await?;
    let adapter = adapter_acc.deploy(&out("mock_adapter")).await?.into_result()?;
    ok(adapter.call("new").args_json(json!({"wrap": env.wrap.id()})).transact().await?)?;
    let usdc = deploy_ft(&env.root, "usdc").await?;

    assert!(
        !venues_before.iter().any(|v| v["id"] == json!(adapter.id())),
        "adapter must not be in initial base venues: {venues_before:?}"
    );

    // Fund mock-adapter and Rhea pool [wrap, usdc] for Chain leg tests.
    let lp = sub(&env.root, "adplp", 100 * NEAR).await?;
    for who in [adapter.id(), lp.id(), env.rhea.id()] {
        ok(lp
            .call(env.wrap.id(), "storage_deposit")
            .args_json(json!({"account_id": who}))
            .deposit(NearToken::from_yoctonear(STORAGE))
            .transact()
            .await?)?;
        ok(env
            .meme
            .call("mint")
            .args_json(json!({"account_id": who, "amount": (100_000 * MEME).to_string()}))
            .transact()
            .await?)?;
        ok(usdc
            .call("mint")
            .args_json(json!({"account_id": who, "amount": (100_000 * MEME).to_string()}))
            .transact()
            .await?)?;
    }
    ok(lp
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(50))
        .transact()
        .await?)?;
    ok(adapter_acc
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(10))
        .transact()
        .await?)?;
    // Reuse existing env.pool_id (wrap <-> MEME) as Q = MEME bridge for two-leg Chain tests.

    // Onboard mock-adapter purely via Factory 1.4.0 overlay (`venues:0`) + cosign key, then sync TA without redeploy.
    let sk = SigningKey::from_bytes(&[11; 32]);
    let cosign_pk = format!("ed25519:{}", bs58::encode(sk.verifying_key().to_bytes()).into_string());
    let overlay_v0 = json!({
        "gen": 1,
        "entries": [{
            "id": adapter.id(),
            "idx": 0,
            "family": "Adapter",
            "orderable": true,
            "chain_leg": true,
            "relayer": true,
            "enabled": true,
            "max_gas_tgas": 250
        }]
    })
    .to_string();
    let cosign_cfg = json!({
        "relayer": {"keys": [{"idx": 16, "key": cosign_pk}], "k": 1, "on": true},
        "max_age": 30
    })
    .to_string();
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": {"venues:0": overlay_v0, "cosign": cosign_cfg}}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;

    // Stranger syncs TA (no TA redeploy!).
    let sync_r = lp
        .call(&ta, "sync_platform_config")
        .deposit(NearToken::from_near(2))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    ok(sync_r.clone())?;
    let sync_ev = events(&sync_r, "config_synced");
    assert_eq!(sync_ev.len(), 1);
    assert_eq!(sync_ev[0]["refused"], json!([]), "sync must accept Adapter overlay: {}", sync_ev[0]);
    let venues_after: Vec<Value> = env.worker.view(&ta, "get_effective_venues").await?.json()?;
    let adp_v =
        venues_after.iter().find(|v| v["id"] == json!(adapter.id())).expect("adapter present after sync");
    assert_eq!(adp_v["family"], json!("Adapter"));
    assert_eq!(adp_v["orderable"], json!(true));
    assert_eq!(adp_v["chain_leg"], json!(true));
    assert_eq!(adp_v["relayer"], json!(true));
    assert_eq!(adp_v["enabled"], json!(true));
    assert_eq!(adp_v["max_gas_tgas"], json!(250));

    // (a) Instant swap via Op::FtTransferCall (buy NEAR -> MEME, then sell MEME -> native NEAR).
    let meme_out = 1000 * MEME;
    let buy_msg = json!({
        "token_out": env.meme.id(),
        "min_out": meme_out.to_string(),
        "recipient": ta,
        "skip_unwrap_near": true,
        "referrer": env.fees.id(),
        "route": "instant-buy-v1"
    })
    .to_string();
    let r = exec(
        &env,
        &u,
        json!([
            {"NearDeposit": {"amount": (2 * NEAR).to_string()}},
            {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
            {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": adapter.id(), "amount": (2 * NEAR).to_string(), "msg": buy_msg, "gas": (120 * TGAS).to_string()}}
        ]),
        "adp-instant-buy",
        300,
    )
    .await?;
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(env.ft_balance(env.meme.id(), &ta).await?, meme_out);

    let near_before = env.near_balance(&ta).await?;
    let sell_msg = json!({
        "token_out": env.wrap.id(),
        "min_out": NEAR.to_string(),
        "recipient": ta,
        "skip_unwrap_near": false,
        "referrer": env.fees.id(),
        "route": "instant-sell-native"
    })
    .to_string();
    let r = exec(
        &env,
        &u,
        json!([
            {"FtTransferCall": {"token": env.meme.id(), "receiver_id": adapter.id(), "amount": (200 * MEME).to_string(), "msg": sell_msg, "gas": (120 * TGAS).to_string()}}
        ]),
        "adp-instant-sell",
        300,
    )
    .await?;
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    assert!(env.near_balance(&ta).await? + NEAR / 10 > near_before + NEAR * 99 / 100);

    // (b) Op::Chain: Adapter as leg 2 (Rhea NEAR -> MEME -> Adapter MEME -> USDC) AND Adapter as leg 1 (Adapter USDC -> MEME -> Rhea MEME -> NEAR).
    let usdc_out = 100 * MEME;
    let chain_buy_msg = json!({
        "token_out": usdc.id(),
        "min_out": usdc_out.to_string(),
        "recipient": ta,
        "skip_unwrap_near": true,
        "referrer": env.fees.id(),
        "route": "chain-l2"
    })
    .to_string();
    let q_buy = env.expected_out(env.wrap.id(), NEAR, env.meme.id()).await?;
    let min_mid_buy = q_buy * 95 / 100;
    let max_mid_buy = q_buy * 110 / 100;
    let r = exec(
        &env,
        &u,
        json!([
            {"StorageDeposit": {"token": env.meme.id(), "amount": "0"}},
            {"StorageDeposit": {"token": usdc.id(), "amount": STORAGE.to_string()}},
            {"NearDeposit": {"amount": NEAR.to_string()}},
            {"Chain": {
                "q": env.meme.id(),
                "min_mid": min_mid_buy.to_string(),
                "max_mid": max_mid_buy.to_string(),
                "min_final": usdc_out.to_string(),
                "leg1": {
                    "FtTransferCall": {
                        "token": env.wrap.id(),
                        "receiver_id": env.rhea.id(),
                        "amount": NEAR.to_string(),
                        "msg": env.rhea_msg(env.wrap.id(), env.meme.id(), NEAR, min_mid_buy, false),
                        "gas": (80 * TGAS).to_string()
                    }
                },
                "leg2": {
                    "FtTransferCall": {
                        "token": env.meme.id(),
                        "receiver_id": adapter.id(),
                        "amount": "0",
                        "msg": chain_buy_msg,
                        "gas": (120 * TGAS).to_string()
                    }
                }
            }}
        ]),
        "adp-chain-l2",
        450,
    )
    .await?;
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(env.ft_balance(usdc.id(), &ta).await?, usdc_out);

    let meme_mid = 150 * MEME;
    let min_near_chain = env.expected_out(env.meme.id(), meme_mid, env.wrap.id()).await? * 95 / 100;
    let chain_l1_msg = json!({
        "token_out": env.meme.id(),
        "min_out": meme_mid.to_string(),
        "recipient": ta,
        "skip_unwrap_near": true,
        "referrer": env.fees.id(),
        "route": "chain-l1"
    })
    .to_string();
    let rhea_l2_msg = json!({
        "actions": [{
            "pool_id": env.pool_id,
            "token_in": env.meme.id(),
            "token_out": env.wrap.id(),
            "min_amount_out": min_near_chain.to_string()
        }],
        "skip_unwrap_near": true
    })
    .to_string();
    let r = exec(
        &env,
        &u,
        json!([
            {"StorageDeposit": {"token": env.meme.id(), "amount": "0"}},
            {
            "Chain": {
                "q": env.meme.id(),
                "min_mid": meme_mid.to_string(),
                "max_mid": (meme_mid * 2).to_string(),
                "min_final": min_near_chain.to_string(),
                "leg1": {
                    "FtTransferCall": {
                        "token": usdc.id(),
                        "receiver_id": adapter.id(),
                        "amount": usdc_out.to_string(),
                        "msg": chain_l1_msg,
                        "gas": (120 * TGAS).to_string()
                    }
                },
                "leg2": {
                    "FtTransferCall": {
                        "token": env.meme.id(),
                        "receiver_id": env.rhea.id(),
                        "amount": "0",
                        "msg": rhea_l2_msg,
                        "gas": (80 * TGAS).to_string()
                    }
                }
            }
        }]),
        "adp-chain-l1",
        450,
    )
    .await?;
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(env.ft_balance(usdc.id(), &ta).await?, 0);

    // Also verify Op::Chain refuses AdapterSwap with E_CHAIN_LEG.
    let bad_chain = exec(
        &env,
        &u,
        json!([
            {"StorageDeposit": {"token": env.meme.id(), "amount": "0"}},
            {
            "Chain": {
                "q": env.meme.id(),
                "min_mid": "10",
                "max_mid": "100",
                "min_final": "10",
                "leg1": {"AdapterSwap": {"dex": adapter.id(), "route": "r", "gas": (120 * TGAS).to_string()}},
                "leg2": {
                    "FtTransferCall": {
                        "token": env.meme.id(),
                        "receiver_id": env.rhea.id(),
                        "amount": "0",
                        "msg": rhea_l2_msg,
                        "gas": (80 * TGAS).to_string()
                    }
                }
            }
        }]),
        "adp-chain-bad",
        300,
    )
    .await?;
    fails_with(&bad_chain, "E_CHAIN_LEG");

    // (c) Op::Route with ChainLeg::AdapterSwap + RheaSwap split selling MEME -> native NEAR.
    let rhea_part = 100 * MEME;
    let adp_part = 100 * MEME;
    let rhea_min = env.expected_out(env.meme.id(), rhea_part, env.wrap.id()).await? * 95 / 100;
    let adp_min = NEAR / 2;
    let route_op = json!({
        "Route": {
            "token_in": env.meme.id(),
            "amount": (rhea_part + adp_part).to_string(),
            "token_out": env.wrap.id(),
            "min_final": (rhea_min + adp_min).to_string(),
            "layers": [{
                "legs": [
                    {
                        "leg": {"AdapterSwap": {"dex": adapter.id(), "route": "route-split-adp", "gas": (120 * TGAS).to_string()}},
                        "from": 0,
                        "to": 0,
                        "input": {"Exact": {"amount": adp_part.to_string(), "min_out": adp_min.to_string()}}
                    },
                    {
                        "leg": {"RheaSwap": {"dex": env.rhea.id(), "hops": [{"pool_id": env.pool_id, "token_out": env.wrap.id()}], "gas": (80 * TGAS).to_string()}},
                        "from": 0,
                        "to": 0,
                        "input": {"Exact": {"amount": rhea_part.to_string(), "min_out": rhea_min.to_string()}}
                    }
                ],
                "mids": []
            }]
        }
    });
    let w_before = env.ft_balance(env.wrap.id(), &ta).await?;
    let r = exec(&env, &u, json!([route_op]), "adp-route-sell", 450).await?;
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    let done = events(&r, "route_done");
    assert_eq!(done.len(), 1, "{:?}", r.logs());
    assert_eq!(
        env.ft_balance(env.wrap.id(), &ta).await?,
        w_before,
        "sell Route delivers native NEAR, no wNEAR left"
    );

    // (d) 24/7 co-signed limit order on Adapter.
    let auto_sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": auto_sk.public_key(), "allowance": (10 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(ta.clone(), auto_sk, &env.worker);

    let order_amt = 100 * MEME;
    let order_min = NEAR / 4;
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let place_r = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.meme.id(),
            "token_out": env.wrap.id(),
            "amount_in": order_amt.to_string(),
            "min_out": order_min.to_string(),
            "trigger_meta": "{\"v\":2,\"k\":\"sl\",\"l\":[400,1000,2000]}",
            "expires_at_ns": exp.to_string(),
            "dexes": [adapter.id()]
        }))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?)?;
    let oid: u64 = place_r.json::<String>()?.parse()?;
    let order_route = "cosigned-limit-order-v1";
    let order_msg = json!({
        "token_out": env.wrap.id(),
        "min_out": order_min.to_string(),
        "recipient": ta,
        "skip_unwrap_near": true,
        "referrer": env.fees.id(),
        "route": order_route
    })
    .to_string();
    let ops = json!([{
        "FtTransferCall": {
            "token": env.meme.id(),
            "receiver_id": adapter.id(),
            "amount": order_amt.to_string(),
            "msg": order_msg,
            "gas": (150 * TGAS).to_string()
        }
    }]);
    let pool_bind = format!("{}|{}", env.wrap.id(), sha256_hex(order_route));
    let head = env.worker.view_block().await?.height();
    let bad_fields = json!({
        "nonce": 0,
        "min_out_final": order_min.to_string(),
        "path": [{"amount_in": order_amt.to_string(), "hops": [{"venue": adapter.id(), "pool": format!("{}|{}", env.wrap.id(), "00".repeat(32))}]}],
        "step": 1,
        "width_bps": 400
    });
    let bad_fire = auto
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": oid.to_string(), "ops": ops, "revision": "0", "cosig": cosig(&sk, &ta, oid, 0, head, bad_fields)}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    fails_with(&bad_fire, "E_COSIG_MISMATCH");

    let good_fields = json!({
        "nonce": 0,
        "min_out_final": order_min.to_string(),
        "path": [{"amount_in": order_amt.to_string(), "hops": [{"venue": adapter.id(), "pool": pool_bind}]}],
        "step": 1,
        "width_bps": 400
    });
    let good_fire = auto
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": oid.to_string(), "ops": ops, "revision": "0", "cosig": cosig(&sk, &ta, oid, 0, head, good_fields)}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(good_fire.is_success(), "{:?} {:?}", good_fire.failures(), good_fire.logs());
    assert!(!events(&good_fire, "order_filled").is_empty(), "order must fill: {:?}", good_fire.logs());
    Ok(())
}
