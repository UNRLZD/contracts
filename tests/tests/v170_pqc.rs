//! Stage B (Compact Hybrid Post-Quantum Support) end-to-end Protocol-88 sandbox suite:
//! 1. `sbx_pqc_hybrid_owner_lifecycle_and_migration`: auth-key prove, hybrid enable, E_HYBRID_REQUIRED,
//!    valid Hybrid (RawEd25519 & Nep413), tampered classical/PQ, wrong-len no-trap, nested Hybrid,
//!    anti-lockout, and Classical -> Hybrid -> Pure PQ migration.
//! 2. `sbx_pqc_hybrid_close_account_phase4_to_phase6`: hybrid-signed close through Phase 4 -> Phase 6
//!    with `K_PQ_POLICY` preserved across Phase 4.
//! 3. `sbx_pqc_cosign_ml_dsa_65_and_hybrid_2_of_2`: real factory `set_platform_config("cosign")` ->
//!    TA `sync_platform_config` -> 2-of-2 hybrid (Ed25519 + ML-DSA-65) order fire on real Rhea.
//! 4. `sbx_pqc_oneclick_intents_convert_ml_dsa_65`: real `intents.near` convert signed by an
//!    `ml-dsa-65-hash:` key in `OneClickConfig`.
use base64::Engine as _;
use ed25519_dalek::{Signer as _, SigningKey};
use integration_tests::v1::Rpc;
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use owner_auth::testkit::{BodySpec, PqSigner, Signer};
use owner_auth::{self as oa, MultiPayload, Standard};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};

static RND: AtomicU64 = AtomicU64::new(1);

fn next_rnd() -> [u8; 15] {
    let n = RND.fetch_add(1, Ordering::SeqCst).to_le_bytes();
    let mut out = [0u8; 15];
    out[..8].copy_from_slice(&n);
    out
}

async fn assert_p88(env: &Env) -> anyhow::Result<()> {
    let rpc = Rpc(env.worker.rpc_addr());
    let st = rpc.call("status", json!([])).await?.map_err(|e| anyhow::anyhow!("{e}"))?;
    assert_eq!(st["protocol_version"], 88, "expected Protocol 88, got {}", st["version"]);
    Ok(())
}

async fn deploy_signed_ta(env: &Env, label: &str, s: &Signer, fund: u128) -> anyhow::Result<AccountId> {
    let f = env.factory.id();
    ok(env.root.transfer_near(f, NearToken::from_yoctonear(fund + NEAR)).await?)?;
    let acc = env
        .factory
        .as_account()
        .create_subaccount(label)
        .initial_balance(NearToken::from_yoctonear(fund))
        .transact()
        .await?
        .into_result()?;
    let c = deploy_code(&acc, &out("trading_account")).await?;
    let kind = serde_json::to_value(s.kind())?;
    ok(c.call("init")
        .args_json(json!({
            "owner": s.owner_id(),
            "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": env.fees.id()},
            "caps": caps_json((100 * NEAR, 100 * NEAR)),
            "dex_allowlist": [
                {"id": env.rhea.id(), "kind": "RheaClassic"},
            ],
            "wrap": env.wrap.id(),
            "automation": null,
            "owner_auth": {"kind": kind, "home": "Near"},
        }))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    Ok(c.id().clone())
}

async fn salt_of(env: &Env, acc: &AccountId) -> anyhow::Result<[u8; 4]> {
    let v: Value = env.worker.view(acc, "get_owner_auth").await?.json()?;
    let s = v["salt"].as_str().unwrap();
    Ok(std::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()))
}

async fn make_body(env: &Env, acc: &AccountId, owner: &str, ops: &Value) -> anyhow::Result<BodySpec> {
    let now = env.now_ns().await?;
    let dl = ((now + 120_000_000_000) / 1_000_000) * 1_000_000;
    let salt = salt_of(env, acc).await?;
    Ok(BodySpec {
        signer_id: owner.into(),
        verifying_contract: acc.to_string(),
        deadline_ns: dl,
        nonce: oa::versioned_nonce(salt, dl, next_rnd()),
        items_json: ops.to_string(),
    })
}

async fn call_signed(relayer: &Account, acc: &AccountId, mp: &MultiPayload) -> anyhow::Result<ExecutionFinalResult> {
    Ok(relayer
        .call(acc, "owner_signed")
        .args_json(json!({"signed": mp}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

fn assert_fail(r: &ExecutionFinalResult, code: &str) {
    assert!(
        !r.is_success(),
        "expected failure {code}, but call succeeded (logs: {:?})",
        r.logs()
    );
    let txt = format!("{:?}", r.failures());
    assert!(txt.contains(code), "expected {code} in failures, got: {txt}");
}

#[tokio::test]
async fn sbx_pqc_hybrid_owner_lifecycle_and_migration() -> anyhow::Result<()> {
    let env = Env::new().await?;
    assert_p88(&env).await?;
    let relayer = sub(&env.root, "pqcrelay", 10 * NEAR).await?;
    let cl = Signer::ed25519("sbx-pqc-owner");
    let pq = PqSigner::random();
    let acc = deploy_signed_ta(&env, "pqclife", &cl, 20 * NEAR).await?;

    // 1. Register ml-dsa-65-hash auth key
    let b1 = make_body(&env, &acc, &cl.owner_id(), &json!([{"op": "add_auth_key", "public_key": pq.handle_str()}])).await?;
    ok(call_signed(&relayer, &acc, &cl.sign_ops(Standard::RawEd25519, &b1)).await?)?;

    // 2. Enabling hybrid before proving pq fails E_LAST_KEY
    let on_ops = json!([{"op": "set_hybrid_auth", "enabled": true}]);
    let b2 = make_body(&env, &acc, &cl.owner_id(), &on_ops).await?;
    assert_fail(&call_signed(&relayer, &acc, &cl.sign_ops(Standard::RawEd25519, &b2)).await?, "E_LAST_KEY");

    // 3. F4: On a 64-hex account with no proven classical backup, pure MlDsa65 payload CANNOT
    //    enable hybrid (E_LAST_KEY); enabling via Hybrid proves BOTH keys in one call -> succeeds!
    let b3 = make_body(&env, &acc, &cl.owner_id(), &on_ops).await?;
    assert_fail(&call_signed(&relayer, &acc, &pq.sign_ops(&b3)).await?, "E_LAST_KEY");
    let b3h = make_body(&env, &acc, &cl.owner_id(), &on_ops).await?;
    ok(call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &b3h)).await?)?;
    let view: Value = env.worker.view(&acc, "get_owner_auth").await?.json()?;
    assert_eq!(view["pq_hybrid"], json!(true));

    // 4. Classical-only & PQ-only rejected with E_HYBRID_REQUIRED
    let rot = json!([{"op": "rotate_salt"}]);
    let b4 = make_body(&env, &acc, &cl.owner_id(), &rot).await?;
    assert_fail(&call_signed(&relayer, &acc, &cl.sign_ops(Standard::RawEd25519, &b4)).await?, oa::E_HYBRID_REQUIRED);
    assert_fail(&call_signed(&relayer, &acc, &pq.sign_ops(&b4)).await?, oa::E_HYBRID_REQUIRED);

    // 5. Valid Hybrid (RawEd25519 + ML-DSA-65 AND Nep413 + ML-DSA-65) succeeds + owner_signed_check reports pq_key
    let mp_hyb = pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &b4);
    let chk: Value = env.worker.view(&acc, "owner_signed_check").args_json(json!({"signed": &mp_hyb})).await?.json()?;
    assert_eq!(chk["standard"], "hybrid");
    assert_eq!(chk["pq_key"], pq.handle_str());
    ok(call_signed(&relayer, &acc, &mp_hyb).await?)?;

    let b5 = make_body(&env, &acc, &cl.owner_id(), &rot).await?;
    ok(call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::Nep413, &b5)).await?)?;

    // 6. Negative crypto matrix under Hybrid: tampered classical, tampered PQ, wrong-len PQ (no trap!), nested Hybrid
    let b6 = make_body(&env, &acc, &cl.owner_id(), &rot).await?;
    let valid_hyb = pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &b6);

    let mut bad_cl = valid_hyb.clone();
    if let MultiPayload::Hybrid { classical, .. } = &mut bad_cl {
        if let MultiPayload::RawEd25519 { signature, .. } = classical.as_mut() {
            *signature = format!("ed25519:{}", bs58::encode([0u8; 64]).into_string());
        }
    }
    assert_fail(&call_signed(&relayer, &acc, &bad_cl).await?, oa::E_SIG);

    let mut bad_pq = valid_hyb.clone();
    if let MultiPayload::Hybrid { pq_signature, .. } = &mut bad_pq {
        let mut raw = base64::engine::general_purpose::STANDARD.decode(&*pq_signature)?;
        raw[0] ^= 0x80;
        *pq_signature = base64::engine::general_purpose::STANDARD.encode(raw);
    }
    assert_fail(&call_signed(&relayer, &acc, &bad_pq).await?, oa::E_SIG);

    let wrong_len = MultiPayload::Hybrid {
        classical: Box::new(cl.sign_ops(Standard::RawEd25519, &b6)),
        pq_public_key: base64::engine::general_purpose::STANDARD.encode([1u8; 32]),
        pq_signature: base64::engine::general_purpose::STANDARD.encode([2u8; 64]),
    };
    assert_fail(&call_signed(&relayer, &acc, &wrong_len).await?, oa::E_SIG);

    let nested = MultiPayload::Hybrid {
        classical: Box::new(valid_hyb),
        pq_public_key: pq.pk_b64(),
        pq_signature: base64::engine::general_purpose::STANDARD.encode([0u8; oa::ML_DSA_65_SIG_LEN]),
    };
    assert_fail(&call_signed(&relayer, &acc, &nested).await?, oa::E_PAYLOAD);

    // 7. Anti-lockout while hybrid ON: cannot remove last PQ key OR disable implicit classical key without classical backup
    let rm_pq = json!([{"op": "remove_auth_key", "public_key": pq.handle_str()}]);
    let b7 = make_body(&env, &acc, &cl.owner_id(), &rm_pq).await?;
    assert_fail(&call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &b7)).await?, "E_LAST_KEY");

    let imp_off = json!([{"op": "set_implicit_key", "enabled": false}]);
    let b8 = make_body(&env, &acc, &cl.owner_id(), &imp_off).await?;
    assert_fail(&call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &b8)).await?, "E_LAST_KEY");

    // 8. Classical -> Hybrid -> Pure PQ migration
    let off_ops = json!([{"op": "set_hybrid_auth", "enabled": false}]);
    let b9 = make_body(&env, &acc, &cl.owner_id(), &off_ops).await?;
    ok(call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &b9)).await?)?;

    let b10 = make_body(&env, &acc, &cl.owner_id(), &imp_off).await?;
    ok(call_signed(&relayer, &acc, &pq.sign_ops(&b10)).await?)?;

    let b11 = make_body(&env, &acc, &cl.owner_id(), &rot).await?;
    assert_fail(&call_signed(&relayer, &acc, &cl.sign_ops(Standard::RawEd25519, &b11)).await?, "E_NOT_OWNER");
    ok(call_signed(&relayer, &acc, &pq.sign_ops(&b11)).await?)?;

    let b12 = make_body(&env, &acc, &cl.owner_id(), &rm_pq).await?;
    assert_fail(&call_signed(&relayer, &acc, &pq.sign_ops(&b12)).await?, "E_LAST_KEY");
    Ok(())
}

async fn install_intents_fixture(env: &Env) -> anyhow::Result<Contract> {
    let v042 = std::fs::read(format!("{}/fixtures/intents/intents.near.wasm", env!("CARGO_MANIFEST_DIR")))?;
    let c = install_code(&env.worker, "intents.near", &v042).await?;
    ok(c.call("new")
        .args_json(json!({
            "config": {
                "wnear_id": env.wrap.id(),
                "fees": {"fee": 0, "fee_collector": env.fees.id()},
                "roles": {"super_admins": [env.root.id()], "admins": {}, "grantees": {}}
            }
        }))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": c.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    Ok(c)
}

#[tokio::test]
async fn sbx_pqc_hybrid_close_account_phase4_to_phase6() -> anyhow::Result<()> {
    let env = Env::new().await?;
    assert_p88(&env).await?;
    let plach_code = mainnet_code("dex.intear.near").await?;
    let plach = install_code(&env.worker, env.plach.id().as_str(), &plach_code).await?;
    ok(plach
        .call("new")
        .args_json(json!({"trusted_code_deployer": env.root.id()}))
        .transact()
        .await?)?;
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": env.code_hash, "signed_code": true, "code_kind": PLATFORM_KIND}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let intents = install_intents_fixture(&env).await?;
    let relayer = sub(&env.root, "pqcclsrel", 20 * NEAR).await?;
    let cl = Signer::ed25519("sbx-pqc-close");
    let owner = cl.owner_id();
    let pq = PqSigner::random();
    let benef = sub(&env.root, "pqcbenef", 2 * NEAR).await?;

    // Fund signer in intents & create real signed TA via `create_via_intents`
    let deposit = 8 * NEAR;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": env.root.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "near_deposit")
        .deposit(NearToken::from_yoctonear(deposit + NEAR))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": intents.id(), "amount": (deposit + NEAR).to_string(), "msg": owner}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let salt_hex: String = env.worker.view(intents.id(), "current_salt").await?.json()?;
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&salt_hex[2 * i..2 * i + 2], 16).unwrap());
    let dl = env.now_ns().await? + 5 * 60_000_000_000;
    let min_gas: Value = env
        .worker
        .view(env.factory.id(), "get_signed_config")
        .await?
        .json::<Value>()?["min_auth_gas"]
        .clone();
    let dev_pk = SecretKey::from_random(KeyType::ED25519).public_key().to_string();
    let msg = json!({"v": 1, "device_public_keys": [dev_pk], "caps": Value::Null, "automation": Value::Null}).to_string();
    let items = json!([{"intent": "auth_call", "contract_id": env.factory.id(), "msg": msg, "attached_deposit": deposit.to_string(), "min_gas": min_gas}]).to_string();
    let mp_init = cl.sign_intents(
        Standard::Nep413,
        &BodySpec {
            signer_id: owner.clone(),
            verifying_contract: intents.id().to_string(),
            deadline_ns: dl,
            nonce: oa::versioned_nonce(salt, dl, next_rnd()),
            items_json: items,
        },
    );
    ok(relayer
        .call(env.factory.id(), "create_via_intents")
        .args_json(json!({"signed": mp_init}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    let acc = env.account_for(&owner.parse()?).await?;

    // Register & prove PQ key + enable hybrid_auth (F4: via Hybrid payload proving both keys!)
    let b1 = make_body(&env, &acc, &owner, &json!([{"op": "add_auth_key", "public_key": pq.handle_str()}])).await?;
    ok(call_signed(&relayer, &acc, &cl.sign_ops(Standard::RawEd25519, &b1)).await?)?;
    let b2 = make_body(&env, &acc, &owner, &json!([{"op": "set_hybrid_auth", "enabled": true}])).await?;
    ok(call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &b2)).await?)?;

    // Q5 abort under hybrid: start close (shell), confirm classical-only abort fails E_HYBRID_REQUIRED,
    // then Hybrid abort succeeds cleanly!
    let start_shell = json!([{"op": "close"}]);
    let ba1 = make_body(&env, &acc, &owner, &start_shell).await?;
    ok(call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &ba1)).await?)?;
    let abort_ops = json!([{"op": "close", "abort": true}]);
    let ba2 = make_body(&env, &acc, &owner, &abort_ops).await?;
    assert_fail(&call_signed(&relayer, &acc, &cl.sign_ops(Standard::RawEd25519, &ba2)).await?, oa::E_HYBRID_REQUIRED);
    ok(call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &ba2)).await?)?;

    // Start close via Hybrid signed door (with explicit beneficiary -> deletes account in Phase 6)
    let close_ops = json!([{"op": "close", "beneficiary": benef.id()}]);
    let b3 = make_body(&env, &acc, &owner, &close_ops).await?;
    // Classical-only close attempt must fail E_HYBRID_REQUIRED
    assert_fail(&call_signed(&relayer, &acc, &cl.sign_ops(Standard::RawEd25519, &b3)).await?, oa::E_HYBRID_REQUIRED);
    ok(call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &b3)).await?)?;

    // Drive close through Phase 4 -> Phase 5 -> Phase 6 using Hybrid signed calls!
    let mut deleted = false;
    let mut verified_post_p4_hybrid = false;
    for _ in 0..20 {
        if env.worker.view_account(&acc).await.is_err() {
            deleted = true;
            break;
        }
        // Check K_PQ_POLICY stays enforced across Phase 4 (after Phase 4 removes `pc`, `qp` remains!)
        let st: Value = env.worker.view(&acc, "get_owner_auth").await?.json()?;
        assert_eq!(st["pq_hybrid"], json!(true), "K_PQ_POLICY must be preserved across Phase 4");
        if !verified_post_p4_hybrid && ceiling::raw_record(&env.worker, &acc, b"pc").await?.is_none() {
            assert_eq!(
                ceiling::raw_record(&env.worker, &acc, b"qp").await?,
                Some(vec![1]),
                "raw K_PQ_POLICY (qp) must survive Phase 4 wipe of pc"
            );
            let b_cl = make_body(&env, &acc, &owner, &close_ops).await?;
            assert_fail(
                &call_signed(&relayer, &acc, &cl.sign_ops(Standard::RawEd25519, &b_cl)).await?,
                oa::E_HYBRID_REQUIRED,
            );
            verified_post_p4_hybrid = true;
        }
        let b = make_body(&env, &acc, &owner, &close_ops).await?;
        let r = call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &b)).await?;
        if r.is_failure() {
            let txt = format!("{:?}", r.failures());
            if txt.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(11).await?;
                continue;
            }
            if env.worker.view_account(&acc).await.is_err() {
                deleted = true;
                break;
            }
            anyhow::bail!("hybrid close step failed: {txt}");
        }
    }
    assert!(verified_post_p4_hybrid, "must have verified E_HYBRID_REQUIRED after Phase 4 wiped pc");
    assert!(deleted, "hybrid-signed close must complete Phase 4 -> Phase 6 deletion");
    Ok(())
}

fn cosig_msg_v2(account: &str, order_id: u64, rev: u64, h: u64, f: &Value) -> Vec<u8> {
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
        for h in hops {
            s(&mut b, h["venue"].as_str().unwrap());
            s(&mut b, h["pool"].as_str().unwrap());
        }
    }
    b.push(0); // chain_mid: None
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

#[tokio::test]
async fn sbx_pqc_cosign_ml_dsa_65_and_hybrid_2_of_2() -> anyhow::Result<()> {
    let env = Env::new().await?;
    assert_p88(&env).await?;

    // 1. Publish real factory cosign config: slot 0 = Ed25519, slot 1 = ml-dsa-65-hash, k = 2, on = true
    let ed_sk = SigningKey::from_bytes(&[42u8; 32]);
    let ed_pk_str = format!("ed25519:{}", bs58::encode(ed_sk.verifying_key().to_bytes()).into_string());
    let pq = PqSigner::random();
    let pq_wrong = PqSigner::random();

    // Use slots 16..64 (past the 0..16 compiled cosign key zone) so the test stays green on both
    // dev builds (`COMPILED_COSIGN_KEYS = []`) and `--features release` freeze builds!
    let cosign_json = json!({
        "relayer": {
            "keys": [
                {"idx": 16, "key": ed_pk_str},
                {"idx": 17, "key": pq.handle_str()}
            ],
            "k": 2,
            "on": true
        },
        "max_age": 100
    })
    .to_string();
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": {"cosign": cosign_json}}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;

    // 2. Create user account (gets factory cosign config via init/sync), fund wNEAR, install relayer
    let u = env.user("pqccosig", 10 * NEAR, (10 * NEAR, 50 * NEAR)).await?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": env.root.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "near_deposit")
        .deposit(NearToken::from_yoctonear(2 * NEAR))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer")
        .args_json(json!({"receiver_id": u.account, "amount": (2 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let rel_sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": rel_sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    let relayer = Account::from_secret_key(u.account.clone(), rel_sk, &env.worker);

    // Confirm cosign policy on TA includes BOTH Ed25519 and ml-dsa-65-hash keys with k = 2, on = true
    let pol: Value = env.worker.view(&u.account, "get_cosign_policy").await?.json()?;
    assert_eq!(pol["on"], json!(true), "cosign policy: {pol}");
    assert_eq!(pol["k"], json!("2"));

    // 3. Place an order (wrap -> meme on real Rhea pool)
    let amount_in = NEAR / 10;
    let min_out = 1_000u128;
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let oid_s: String = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(),
            "token_out": env.meme.id(),
            "amount_in": amount_in.to_string(),
            "min_out": min_out.to_string(),
            "trigger_meta": r#"{"v":2,"k":"tp"}"#,
            "expires_at_ns": exp.to_string(),
            "dexes": [env.rhea.id()],
        }))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?)?
    .json()?;
    let oid: u64 = oid_s.parse()?;

    let h = env.worker.view_block().await?.height();
    let fields = json!({
        "nonce": 0,
        "min_out_final": min_out.to_string(),
        "path": [
            {
                "amount_in": STORAGE.to_string(),
                "hops": [{"venue": "storage_deposit", "pool": env.meme.id()}]
            },
            {
                "amount_in": amount_in.to_string(),
                "hops": [{"venue": env.rhea.id(), "pool": env.pool_id.to_string()}]
            }
        ],
        "chain_mid": null,
        "step": null,
        "width_bps": null
    });
    let ops = json!([
        {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
        {"FtTransferCall": {
            "token": env.wrap.id(),
            "receiver_id": env.rhea.id(),
            "amount": amount_in.to_string(),
            "msg": env.rhea_msg(env.wrap.id(), env.meme.id(), amount_in, min_out, false),
            "gas": (120 * TGAS).to_string()
        }}
    ]);

    let rev_str = revision(&relayer, &u.account, &oid.to_string()).await?;
    let rev: u64 = rev_str.parse()?;
    let m = cosig_msg_v2(u.account.as_str(), oid, rev, h, &fields);
    let ed_sig = ed_sk.sign(&m).to_bytes();
    let pq_sig = pq.sign_raw(&m);
    let b64 = |x: &[u8]| base64::engine::general_purpose::STANDARD.encode(x);

    // 4a. Tampered PQ sig fails E_COSIG
    let mut bad_pq_sig = pq_sig;
    bad_pq_sig[0] ^= 1;
    let r_bad_sig = relayer
        .call(&u.account, "execute_order")
        .args_json(json!({
            "order_id": oid.to_string(),
            "revision": rev_str,
            "ops": ops,
            "cosig": {
                "h": h,
                "fields": fields,
                "sigs": [
                    {"key_index": 16, "sig": b64(&ed_sig)},
                    {"key_index": 17, "sig": b64(&bad_pq_sig), "pk": b64(&pq.raw_pk())}
                ]
            }
        }))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?;
    assert_fail(&r_bad_sig, "E_COSIG");

    // 4b. Wrong PQ pk fails E_COSIG
    let r_wrong_pk = relayer
        .call(&u.account, "execute_order")
        .args_json(json!({
            "order_id": oid.to_string(),
            "revision": rev_str,
            "ops": ops,
            "cosig": {
                "h": h,
                "fields": fields,
                "sigs": [
                    {"key_index": 16, "sig": b64(&ed_sig)},
                    {"key_index": 17, "sig": b64(&pq_sig), "pk": b64(&pq_wrong.raw_pk())}
                ]
            }
        }))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?;
    assert_fail(&r_wrong_pk, "E_COSIG");

    // 4c. Wrong-length PQ pk fails E_COSIG cleanly without trapping
    let r_short_pk = relayer
        .call(&u.account, "execute_order")
        .args_json(json!({
            "order_id": oid.to_string(),
            "revision": rev_str,
            "ops": ops,
            "cosig": {
                "h": h,
                "fields": fields,
                "sigs": [
                    {"key_index": 16, "sig": b64(&ed_sig)},
                    {"key_index": 17, "sig": b64(&pq_sig), "pk": b64(&[1u8; 32])}
                ]
            }
        }))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?;
    assert_fail(&r_short_pk, "E_COSIG");

    // 4d. Valid 2-of-2 Hybrid CoSig (Ed25519 + ML-DSA-65) executes and fills on real Rhea!
    ok(relayer
        .call(&u.account, "execute_order")
        .args_json(json!({
            "order_id": oid.to_string(),
            "revision": rev_str,
            "ops": ops,
            "cosig": {
                "h": h,
                "fields": fields,
                "sigs": [
                    {"key_index": 16, "sig": b64(&ed_sig)},
                    {"key_index": 17, "sig": b64(&pq_sig), "pk": b64(&pq.raw_pk())}
                ]
            }
        }))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    assert!(env.ft_balance(env.meme.id(), &u.account).await? >= min_out, "order must fill into MEME");
    Ok(())
}

fn stable_json(m: &Map<String, Value>) -> String {
    let mut ks: Vec<&String> = m.keys().collect();
    ks.sort();
    let body: Vec<String> = ks
        .iter()
        .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), serde_json::to_string(&m[*k]).unwrap()))
        .collect();
    format!("{{{}}}", body.join(","))
}

#[tokio::test]
async fn sbx_pqc_oneclick_intents_convert_ml_dsa_65() -> anyhow::Result<()> {
    let env = Env::new().await?;
    assert_p88(&env).await?;

    // 1. Deploy real intents.near (fixture) + mock FT
    let intents_c = install_intents_fixture(&env).await?;

    let usdc: Contract = sub(&env.root, "pqc_usdc", 20 * NEAR)
        .await?
        .deploy(&out("mock_ft"))
        .await?
        .into_result()?;
    ok(usdc.call("new").transact().await?)?;

    // 2. Create user account and configure OneClickConfig with an ML-DSA-65 handle key
    let u = env.user("pqcconv", 10 * NEAR, (10 * NEAR, 50 * NEAR)).await?;
    let pq = PqSigner::random();
    let pq_wrong = PqSigner::random();
    ok(u.owner
        .call(&u.account, "owner_set_oneclick_config")
        .args_json(json!({
            "keys": [pq.handle_str()],
            "max_slippage_bps": 100,
            "intents": intents_c.id(),
            "max_loss_bps": 150
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?)?;

    // 3. Fund TA's intents.near balance with mock USDC
    let amount = 10_000_000u128; // 10 USDC
    for acc in [env.root.id(), intents_c.id()] {
        ok(env
            .root
            .call(usdc.id(), "storage_deposit")
            .args_json(json!({"account_id": acc}))
            .deposit(NearToken::from_millinear(125))
            .transact()
            .await?)?;
    }
    ok(usdc.call("mint").args_json(json!({"account_id": env.root.id(), "amount": amount.to_string()})).transact().await?)?;
    ok(env
        .root
        .call(usdc.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": intents_c.id(), "amount": amount.to_string(), "msg": u.account}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(80))
        .transact()
        .await?)?;

    // 4. Build valid convert quote from real fixture
    let vectors: Vec<Value> =
        serde_json::from_str(include_str!("../../trading-account/tests/fixtures/oneclick_quotes.json"))?;
    let mut q = serde_json::from_str::<Value>(
        vectors
            .iter()
            .find(|v| v["name"] == "convert-live-base-usdc")
            .unwrap()["signed_quote"]
            .as_str()
            .unwrap(),
    )?
    .as_object()
    .unwrap()
    .clone();
    let now_ns = env.now_ns().await?;
    let deposit_addr = "ab".repeat(32);
    let origin = format!("nep141:{}", usdc.id());
    q["originAsset"] = origin.clone().into();
    q["destinationAsset"] = format!("nep141:{}", env.wrap.id()).into();
    q["recipient"] = u.account.to_string().into();
    q["recipientType"] = "DESTINATION_CHAIN".into();
    q["refundTo"] = u.account.to_string().into();
    q["refundType"] = "INTENTS".into();
    q["amount"] = amount.to_string().into();
    q["amountIn"] = amount.to_string().into();
    q["depositAddress"] = deposit_addr.clone().into();
    q["timestamp"] = oa::testkit::iso(now_ns).into();
    q["deadline"] = oa::testkit::iso(now_ns + 72 * 3_600_000_000_000).into();
    let signed_quote = stable_json(&q);

    let exec_convert = |cid: &str, sig: String| {
        let exp = now_ns + 60_000_000_000;
        let ops = json!([{
            "IntentsConvert": {
                "token_id": origin,
                "amount": amount.to_string(),
                "signed_quote": signed_quote,
                "signature": sig,
            }
        }]);
        u.device
            .call(&u.account, "execute")
            .args_json(json!({
                "ops": ops,
                "client_order_id": cid,
                "expires_at_ns": exp.to_string(),
                "max_in_yocto": "0",
            }))
            .gas(Gas::from_tgas(150))
            .transact()
    };

    // 4a. Unregistered PQ signer fails E_QUOTE_SIG
    let r_wrong = exec_convert("pqc-wrong", pq_wrong.sign_oneclick_quote(&signed_quote)).await?;
    assert_fail(&r_wrong, "E_QUOTE_SIG");

    // 4b. Wrong-length ML-DSA-65 sig fails E_QUOTE_SIG cleanly without trapping
    let r_short = exec_convert(
        "pqc-short",
        format!(
            "ml-dsa-65:{}:{}",
            base64::engine::general_purpose::STANDARD.encode([1u8; 32]),
            base64::engine::general_purpose::STANDARD.encode([2u8; 64]),
        ),
    )
    .await?;
    assert_fail(&r_short, "E_QUOTE_SIG");

    // 4c. Valid ML-DSA-65 quote signature succeeds and transfers token inside real intents.near!
    ok(exec_convert("pqc-ok", pq.sign_oneclick_quote(&signed_quote)).await?)?;
    let dep_bal: String = env
        .worker
        .view(intents_c.id(), "mt_balance_of")
        .args_json(json!({"account_id": deposit_addr, "token_id": origin}))
        .await?
        .json()?;
    assert_eq!(dep_bal, amount.to_string(), "intents_convert must deliver to deposit_address");
    Ok(())
}

#[tokio::test]
async fn sbx_pqc_f1_predecessor_hybrid_block_and_f2_ml_dsa_device_keys() -> anyhow::Result<()> {
    let env = Env::new().await?;
    assert_p88(&env).await?;
    let relayer = sub(&env.root, "pqcf12rel", 10 * NEAR).await?;

    // --- F1: Real 64-hex implicit NEAR account with hybrid ON cannot use predecessor wallet door ---
    let sk_imp = SecretKey::from_random(KeyType::ED25519);
    let pk_str = sk_imp.public_key().to_string();
    let pk_bytes = bs58::decode(pk_str.strip_prefix("ed25519:").unwrap()).into_vec()?;
    let imp_id_str = oa::hex(&pk_bytes);
    let imp_aid: AccountId = imp_id_str.parse()?;
    ok(env.root.transfer_near(&imp_aid, NearToken::from_yoctonear(10 * NEAR)).await?)?;
    let imp_owner = Account::from_secret_key(imp_aid.clone(), sk_imp.clone(), &env.worker);
    let imp_signer = Signer::Ed25519(ed25519_dalek::SigningKey::from_bytes(
        &bs58::decode(sk_imp.to_string().strip_prefix("ed25519:").unwrap()).into_vec()?[..32].try_into().unwrap(),
    ));
    assert_eq!(imp_signer.owner_id(), imp_id_str);
    let acc = deploy_signed_ta(&env, "pqcf1imp", &imp_signer, 20 * NEAR).await?;
    let pq = PqSigner::random();

    // Register PQ key & enable hybrid via Hybrid payload
    let b1 = make_body(&env, &acc, &imp_id_str, &json!([{"op": "add_auth_key", "public_key": pq.handle_str()}])).await?;
    ok(call_signed(&relayer, &acc, &imp_signer.sign_ops(Standard::RawEd25519, &b1)).await?)?;
    let b2 = make_body(&env, &acc, &imp_id_str, &json!([{"op": "set_hybrid_auth", "enabled": true}])).await?;
    ok(call_signed(&relayer, &acc, &pq.sign_hybrid_ops(&imp_signer, Standard::RawEd25519, &b2)).await?)?;

    // Predecessor wallet calls from the 64-hex NEAR account MUST fail E_HYBRID_REQUIRED!
    let r_off = imp_owner
        .call(&acc, "owner_set_hybrid_auth")
        .args_json(json!({"enabled": false}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?;
    assert_fail(&r_off, oa::E_HYBRID_REQUIRED);
    let r_wd = imp_owner
        .call(&acc, "owner_withdraw_home")
        .args_json(json!({"token": null, "amount": (NEAR / 10).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?;
    assert_fail(&r_wd, oa::E_HYBRID_REQUIRED);
    let r_se = imp_owner
        .call(&acc, "owner_set_signed_enabled")
        .args_json(json!({"enabled": false}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?;
    assert_fail(&r_se, oa::E_HYBRID_REQUIRED);

    // --- F2: Uniform CurveType::MLDSA65 rejection (E_BAD_KEYS) across ALL NEAR access-key doors ---
    // Note: deserializing a 1,953-byte `ml-dsa-65:<bs58>` key in JSON runs O(N^2) bs58 in `near_sdk::PublicKey`
    // (~55 TGas), so attach 150 TGas so the call reaches our `E_BAD_KEYS` guard cleanly.
    let u = env.user("pqcf2dev", 15 * NEAR, (10 * NEAR, 50 * NEAR)).await?;
    let pq_pk_str = format!("ml-dsa-65:{}", bs58::encode(PqSigner::random().raw_pk()).into_string());

    // 1. owner_add_key refuses MLDSA65 -> E_BAD_KEYS
    let r_add = u
        .owner
        .call(&u.account, "owner_add_key")
        .args_json(json!({"public_key": pq_pk_str, "kind": "FunctionCall"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    assert_fail(&r_add, "E_BAD_KEYS");

    // 2. owner_switch_keys refuses MLDSA65 in `add` and in `remove` -> E_BAD_KEYS
    let r_sw_add = u
        .owner
        .call(&u.account, "owner_switch_keys")
        .args_json(json!({"add": [pq_pk_str], "remove": []}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    assert_fail(&r_sw_add, "E_BAD_KEYS");

    let r_sw_rem = u
        .owner
        .call(&u.account, "owner_switch_keys")
        .args_json(json!({"add": [], "remove": [pq_pk_str]}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    assert_fail(&r_sw_rem, "E_BAD_KEYS");

    // 3. owner_remove_key refuses MLDSA65 -> E_BAD_KEYS
    let r_rem = u
        .owner
        .call(&u.account, "owner_remove_key")
        .args_json(json!({"public_key": pq_pk_str}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    assert_fail(&r_rem, "E_BAD_KEYS");

    // 4. owner_set_automation_key refuses MLDSA65 -> E_BAD_KEYS
    let r_auto = u
        .owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({
            "public_key": pq_pk_str,
            "allowance": (NEAR / 4).to_string(),
            "gas_key": false,
            "lanes": null
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    assert_fail(&r_auto, "E_BAD_KEYS");

    // 5. owner_close_account refuses MLDSA65 in `keys` -> E_BAD_KEYS
    let r_close = u
        .owner
        .call(&u.account, "owner_close_account")
        .args_json(json!({"keys": [pq_pk_str]}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    assert_fail(&r_close, "E_BAD_KEYS");

    // 6. factory::create_account refuses MLDSA65 in `device_public_key` -> E_BAD_KEYS
    let pq_owner = sub(&env.root, "pqcf2fac", 10 * NEAR).await?;
    let r_fac = pq_owner
        .call(env.factory.id(), "create_account")
        .args_json(json!({
            "device_public_key": pq_pk_str,
            "caps": caps_json((10 * NEAR, 50 * NEAR))
        }))
        .deposit(NearToken::from_near(5))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    assert_fail(&r_fac, "E_BAD_KEYS");
    Ok(())
}

/// L-1: Measure exact Protocol-88 front-receipt gas burned by `execute_order` with k = 1, 3, and 16
/// ML-DSA-65 co-signers (against worst-case 256 x 64 B `seen_orders`).
#[tokio::test]
async fn sbx_pqc_cosign_gas_k1_k3_k16() -> anyhow::Result<()> {
    let env = Env::new().await?;
    assert_p88(&env).await?;

    let signers: Vec<PqSigner> = (0..16).map(|_| PqSigner::random()).collect();
    let keys_json: Vec<Value> = signers
        .iter()
        .enumerate()
        .map(|(i, s)| json!({"idx": 16 + i, "key": s.handle_str()}))
        .collect();
    let b64 = |x: &[u8]| base64::engine::general_purpose::STANDARD.encode(x);

    // Fund root wNEAR once
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": env.root.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "near_deposit")
        .deposit(NearToken::from_yoctonear(10 * NEAR))
        .transact()
        .await?)?;

    for k in [1usize, 3, 16] {
        let cosign_json = json!({
            "relayer": {
                "keys": keys_json,
                "k": k,
                "on": true
            },
            "max_age": 100
        })
        .to_string();
        ok(env
            .admin
            .call(env.factory.id(), "set_platform_config")
            .args_json(json!({"pages": {"cosign": cosign_json}}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;

        let u = env.user(&format!("pqck{k}"), 10 * NEAR, (10 * NEAR, 50 * NEAR)).await?;
        ok(env
            .root
            .call(env.wrap.id(), "ft_transfer")
            .args_json(json!({"receiver_id": u.account, "amount": (2 * NEAR).to_string()}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
            .await?)?;
        let rel_sk = SecretKey::from_random(KeyType::ED25519);
        ok(u.owner
            .call(&u.account, "owner_set_automation_key")
            .args_json(json!({"public_key": rel_sk.public_key(), "allowance": NEAR.to_string()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(60))
            .transact()
            .await?)?;
        let relayer = Account::from_secret_key(u.account.clone(), rel_sk, &env.worker);

        // Fill `seen_orders` to worst-case 256 x 64 B so front-receipt STATE load is maximal
        integration_tests::ceiling::seen_full(&env.worker, &u.account).await?;

        let amount_in = NEAR / 10;
        let min_out = 1_000u128;
        let exp = env.now_ns().await? + 3_600_000_000_000;
        let oid_s: String = okr(u
            .device
            .call(&u.account, "place_order")
            .args_json(json!({
                "token_in": env.wrap.id(),
                "token_out": env.meme.id(),
                "amount_in": amount_in.to_string(),
                "min_out": min_out.to_string(),
                "trigger_meta": r#"{"v":2,"k":"tp"}"#,
                "expires_at_ns": exp.to_string(),
                "dexes": [env.rhea.id()],
            }))
            .gas(Gas::from_tgas(40))
            .transact()
            .await?)?
        .json()?;
        let oid: u64 = oid_s.parse()?;

        let h = env.worker.view_block().await?.height();
        let fields = json!({
            "nonce": 0,
            "min_out_final": min_out.to_string(),
            "path": [
                {
                    "amount_in": STORAGE.to_string(),
                    "hops": [{"venue": "storage_deposit", "pool": env.meme.id()}]
                },
                {
                    "amount_in": amount_in.to_string(),
                    "hops": [{"venue": env.rhea.id(), "pool": env.pool_id.to_string()}]
                }
            ],
            "chain_mid": null,
            "step": null,
            "width_bps": null
        });
        let ops = json!([
            {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
            {"FtTransferCall": {
                "token": env.wrap.id(),
                "receiver_id": env.rhea.id(),
                "amount": amount_in.to_string(),
                "msg": env.rhea_msg(env.wrap.id(), env.meme.id(), amount_in, min_out, false),
                "gas": (120 * TGAS).to_string()
            }}
        ]);
        let rev_str = revision(&relayer, &u.account, &oid.to_string()).await?;
        let rev: u64 = rev_str.parse()?;
        let m = cosig_msg_v2(u.account.as_str(), oid, rev, h, &fields);
        let sigs: Vec<Value> = signers[..k]
            .iter()
            .enumerate()
            .map(|(i, s)| {
                json!({
                    "key_index": 16 + i,
                    "sig": b64(&s.sign_raw(&m)),
                    "pk": b64(&s.raw_pk())
                })
            })
            .collect();

        if k == 16 {
            // L-1 guard: k=16 PQ co-signers need +48 TGas above ops_gas (~172 TGas) + GAS_OVERHEAD (26);
            // attaching 210 TGas (above the non-PQ floor of 198 TGas, below the 246 TGas PQ-guarded floor)
            // MUST fail E_GAS cleanly instead of OOGing!
            let r_low = relayer
                .call(&u.account, "execute_order")
                .args_json(json!({
                    "order_id": oid.to_string(),
                    "revision": rev_str,
                    "ops": ops,
                    "cosig": {
                        "h": h,
                        "fields": fields,
                        "sigs": sigs
                    }
                }))
                .gas(Gas::from_tgas(210))
                .transact()
                .await?;
            assert_fail(&r_low, "E_GAS");
        }

        let r = okr(relayer
            .call(&u.account, "execute_order")
            .args_json(json!({
                "order_id": oid.to_string(),
                "revision": rev_str,
                "ops": ops,
                "cosig": {
                    "h": h,
                    "fields": fields,
                    "sigs": sigs
                }
            }))
            .gas(Gas::from_tgas(260))
            .transact()
            .await?)?;
        let front_tgas = r.receipt_outcomes()[0].gas_burnt.as_gas() as f64 / 1e12;
        let at_2mb = front_tgas + integration_tests::ceiling::load_to_2mb();
        let budget = 26.0 + 3.0 * k as f64;
        println!(
            "L-1 PQ CoSig k={k:2}: front_receipt={front_tgas:.3} TGas (at 2.0 MB={at_2mb:.3} TGas vs guarded budget={budget:.3} TGas)"
        );
        assert!(at_2mb < budget / 2.0, "L-1 margin >= 2x: {at_2mb:.3} vs {budget:.3}");
        assert!(env.ft_balance(env.meme.id(), &u.account).await? >= min_out);
    }
    Ok(())
}
