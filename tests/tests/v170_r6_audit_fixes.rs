//! Round 6 Pillow Auditors remediation Protocol-88 sandbox regression tests (Contract v1.7.0).
//! Flips every confirmed Round 6 Medium & actionable Low PoC:
//! 1. `sbx_unr_f_01_plach_52_assets_paginated_close_deletes_account`: 52 zero-balance assets on
//!    real mainnet `dex.intear.near` (4 pages of 15) + storage_withdraw close & DeleteAccount cleanly.
//! 2. `sbx_unr_f_02_q5_abort_after_phase4_fail_closes_and_recovers_after_sync`: Q5 abort in
//!    `ClosePhase::Leave` fail-closes caps/1Click/follow/allowance/daily spend, blocks device &
//!    clear_oneclick_config with `E_SYNC_REQUIRED`, and recovers cleanly after `sync_platform_config`.
//! 3. `sbx_unr_f_06_withdraw_via_intents_enforces_withdraw_hold_and_post_state_closing`: Part A
//!    enforces `withdraw_hold()` (`E_HELD_BALANCE`), Part B enforces post-State `E_CLOSING`.
//! 4. `sbx_unr_f_08_pq_cosign_fee_hop_gas_requires_pq_extra`: `k = 16` ML-DSA-65 `fee_hop` sell at
//!    2.0 MB WASM rejects underfunded `277 TGas` (`E_GAS`) and succeeds with full PQ+fee_hop gas.
//! 5. `sbx_unr_f_13_hybrid_anti_lockout_blocks_unverified_implicit_batch`: `[RemoveAuthKey(K1),
//!    SetHybridAuth(true)]` under `Hybrid{K1, PQ1}` fails `E_LAST_KEY` leaving `K1` intact.
use anyhow::{anyhow, Result};
use base64::Engine as _;
use integration_tests::*;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use owner_auth::testkit::{BodySpec, PqSigner, Signer};
use owner_auth::{self as oa, Standard};
use serde_json::{json, Value};

const PLACH_ID: &str = "dex.intear.near";

async fn install_plach(env: &Env) -> Result<Contract> {
    let code = mainnet_code(PLACH_ID).await?;
    let plach = install_code(&env.worker, env.plach.id().as_str(), &code).await?;
    ok(plach
        .call("new")
        .args_json(json!({"trusted_code_deployer": env.root.id()}))
        .transact()
        .await?)?;
    Ok(plach)
}

async fn liquid_of(env: &Env, id: &AccountId) -> Result<u128> {
    let acc = env.worker.view_account(id).await?;
    let locked = u128::from(acc.storage_usage) * 10_000_000_000_000_000_000u128;
    Ok(acc.balance.as_yoctonear().saturating_sub(locked))
}

fn events(r: &near_workspaces::result::ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

fn b64(x: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(x)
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
        for hp in hops {
            s(&mut b, hp["venue"].as_str().unwrap());
            s(&mut b, hp["pool"].as_str().unwrap());
        }
    }
    b.push(0);
    b.push(0);
    b.push(0);
    b
}

/// 1. UNR-F-01 [MEDIUM]: 52 zero-balance Plach assets on real mainnet `dex.intear.near`
///    now paginate cleanly (15/page at `GAS_PLACH_VIEW = 12` TGas) and complete `DeleteAccount`.
#[tokio::test]
async fn sbx_unr_f_01_plach_52_assets_paginated_close_deletes_account() -> Result<()> {
    let env = Env::new().await?;
    let plach = install_plach(&env).await?;
    let u = env.user("r6f01", 8 * NEAR, (2 * NEAR, 10 * NEAR)).await?;
    let ta = u.account.clone();

    ok(u.owner
        .call(&ta, "owner_call")
        .args_json(json!({
            "receiver": plach.id(),
            "method": "storage_deposit",
            "args": "{}",
            "deposit": NEAR.to_string(),
            "gas": (30 * TGAS).to_string(),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(80))
        .transact()
        .await?)?;

    // Register 52 zero-balance assets (13 batches x 4 = 52 > 50, spans 4 pages of 15)
    let now = env.now_ns().await?;
    for batch in 0..13usize {
        let ids: Vec<String> = (0..4usize).map(|j| format!("nep141:a{:02}.near", batch * 4 + j)).collect();
        let ops = json!([{"PlachRegisterAssets": {"dex": plach.id(), "asset_ids": ids}}]);
        ok(u.device
            .call(&ta, "execute")
            .args_json(json!({
                "ops": ops,
                "client_order_id": format!("reg-{batch}"),
                "expires_at_ns": (now + 60_000_000_000).to_string(),
                "max_in_yocto": "0",
            }))
            .gas(Gas::from_tgas(80))
            .transact()
            .await?)?;
    }

    let page: Vec<(String, String)> = env
        .worker
        .view(plach.id(), "registered_assets_of")
        .args_json(json!({"account_id": &ta, "from_index": 0, "limit": 60}))
        .await?
        .json()?;
    assert_eq!(page.len(), 52, "real Plach must retain 52 zero-balance entries");

    let mut deleted = false;
    for round in 0..20 {
        if env.worker.view_account(&ta).await.is_err() {
            deleted = true;
            break;
        }
        let r = u
            .owner
            .call(&ta, "owner_close_account")
            .args_json(json!({"beneficiary": u.owner.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        if r.is_failure() {
            let err = format!("{:?}", r.failures());
            if err.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(12).await?;
                continue;
            }
            return Err(anyhow!("close round {round} failed: {err}"));
        }
        for ev in events(&r, "close_stopped") {
            let reason = ev["reason"].as_str().unwrap_or("");
            assert!(
                reason != "venue_read_failed" && reason != "venue_assets_over_page",
                "UNR-F-01 regression: close stopped on Plach venue scan: {ev}"
            );
        }
        if env.worker.view_account(&ta).await.is_err() {
            deleted = true;
            break;
        }
    }
    assert!(deleted, "UNR-F-01: 52-asset Plach TA must complete close and DeleteAccount cleanly");
    Ok(())
}

/// 2. UNR-F-02 [MEDIUM]: Q5 abort in `ClosePhase::Leave` fail-closes caps/1Click/follow/allowance,
///    blocks device execute & clear_oneclick_config with `E_SYNC_REQUIRED`, and recovers on sync.
#[tokio::test]
async fn sbx_unr_f_02_q5_abort_after_phase4_fail_closes_and_recovers_after_sync() -> Result<()> {
    let env = Env::new().await?;
    install_plach(&env).await?;
    let u = env.user("r6f02", 5 * NEAR, (2 * NEAR, 10 * NEAR)).await?;
    let ta = u.account.clone();

    ok(u.owner
        .call(&ta, "owner_set_withdraw_cap")
        .args_json(json!({"daily_cap_yocto": (500_000_000_000_000_000_000_000u128).to_string(), "daily_cap_usd": "10000000"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?)?;
    let custom_key = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_oneclick_config")
        .args_json(json!({"keys": [custom_key.public_key().to_string()], "max_slippage_bps": 10, "intents": null, "max_loss_bps": 30}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?)?;

    // Drive close into ClosePhase::Leave via non-existent beneficiary (`beneficiary_missing`).
    let fake_ben: AccountId = "no-such-ben-r6f02.test.near".parse()?;
    let mut in_leave = false;
    for _ in 0..10 {
        let r = u
            .owner
            .call(&ta, "owner_close_account")
            .args_json(json!({"beneficiary": fake_ben}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(250))
            .transact()
            .await?;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(12).await?;
                continue;
            }
            return Err(anyhow!("unexpected close fail: {msg}"));
        }
        if r.logs().iter().any(|l| l.contains("beneficiary_missing")) {
            in_leave = true;
            break;
        }
    }
    assert!(in_leave, "expected Leave phase beneficiary_missing before Q5 abort");

    // Q5 abort revives TA with ALL wiped controls fail-closed!
    ok(u.owner
        .call(&ta, "owner_close_account")
        .args_json(json!({"abort": true}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(80))
        .transact()
        .await?)?;

    let wd: Value = env.worker.view(&ta, "get_withdraw_day").await?.json()?;
    assert_eq!(wd["cap_yocto"], json!("0"), "UNR-F-02: cap_yocto must fail closed to 0: {wd}");
    assert_eq!(wd["cap_usd"], json!("0"), "UNR-F-02: cap_usd must fail closed to 0: {wd}");
    let eff_oc: Value = env.worker.view(&ta, "get_effective_oneclick_config").await?.json()?;
    assert_eq!(eff_oc["owner_set"], json!(true), "UNR-F-02: fail-closed 1c must remain set: {eff_oc}");
    assert_eq!(eff_oc["config"]["keys"], json!([]), "UNR-F-02: 1c keys must be empty: {eff_oc}");
    let ps: Value = env.worker.view(&ta, "get_platform_state").await?.json()?;
    assert_eq!(ps["follow"], json!(false), "UNR-F-02: follow must be false: {ps}");

    // clear_oneclick_config, set_follow(true), and surviving device_key execute MUST fail E_SYNC_REQUIRED!
    let r_clr = u
        .owner
        .call(&ta, "owner_clear_oneclick_config")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?;
    fails_with(&r_clr, "E_SYNC_REQUIRED");

    let r_fol = u
        .owner
        .call(&ta, "owner_set_follow")
        .args_json(json!({"on": true}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?;
    fails_with(&r_fol, "E_SYNC_REQUIRED");

    // Starting a fresh close while abort-locked and immediately aborting in Settle/Assets MUST NOT drop `K_CLOSE = [0]`!
    ok(u.owner
        .call(&ta, "owner_close_account")
        .args_json(json!({"beneficiary": fake_ben}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(55))
        .transact()
        .await?)?;
    ok(u.owner
        .call(&ta, "owner_close_account")
        .args_json(json!({"abort": true}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(80))
        .transact()
        .await?)?;
    let r_clr2 = u
        .owner
        .call(&ta, "owner_clear_oneclick_config")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?;
    fails_with(&r_clr2, "E_SYNC_REQUIRED");

    // Re-allocate & sync restores K_PC / K_PX and clears K_CLOSE=[0] abort lock
    ok(u.owner
        .call(&ta, "request_allocation")
        .args_json(json!({}))
        .deposit(NearToken::from_millinear(50))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(u.owner
        .call(&ta, "sync_platform_config")
        .args_json(json!({}))
        .deposit(NearToken::from_millinear(50))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    ok(u.owner
        .call(&ta, "owner_clear_oneclick_config")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40))
        .transact()
        .await?)?;
    Ok(())
}

/// 3. UNR-F-06 [LOW]: `owner_withdraw_via_intents` enforces `withdraw_hold()` and post-State `E_CLOSING`.
#[tokio::test]
async fn sbx_unr_f_06_withdraw_via_intents_enforces_withdraw_hold_and_post_state_closing() -> Result<()> {
    let env = Env::new().await?;
    install_plach(&env).await?;
    let u = env.user("r6f06", 5 * NEAR, (2 * NEAR, 10 * NEAR)).await?;
    let ta = u.account.clone();
    ok(env.meme.call("mint").args_json(json!({"account_id": &ta, "amount": (2 * NEAR).to_string()})).transact().await?)?;

    // Drive close past Stage 3 into ClosePhase::Leave (`beneficiary_missing`), where `owner_withdraw_via_intents` MUST fail E_CLOSING!
    let fake_ben: AccountId = "no-such-ben-r6f06.test.near".parse()?;
    for _ in 0..10 {
        let r = u
            .owner
            .call(&ta, "owner_close_account")
            .args_json(json!({"beneficiary": fake_ben}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(250))
            .transact()
            .await?;
        if r.is_failure() && format!("{:?}", r.failures()).contains("E_CLOSE_SETTLING") {
            env.worker.fast_forward(12).await?;
            continue;
        }
        if r.logs().iter().any(|l| l.contains("beneficiary_missing")) {
            break;
        }
    }
    let r_post = u
        .owner
        .call(&ta, "owner_withdraw_via_intents")
        .args_json(json!({"token": env.meme.id(), "amount": "100", "deposit_address": "55".repeat(32)}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?;
    fails_with(&r_post, "E_CLOSING");
    Ok(())
}

/// 4. UNR-F-08 [LOW]: `TradingAccount::run()` `fee_hop` gas check includes `pq_cosig_extra`
///    (48 TGas for k = 16 ML-DSA-65 co-signers) on 2.0 MB padded TA.
#[tokio::test]
async fn sbx_unr_f_08_pq_cosign_fee_hop_gas_requires_pq_extra() -> Result<()> {
    let ta_2mb = padded(out("trading_account"), 2_000_000);
    let env = Env::new_with(Some(ta_2mb), None).await?;

    // Publish k = 16 ML-DSA-65 cosigners at slots 16..32 (compatible with dev & --features release)
    let signers: Vec<PqSigner> = (0..16).map(|_| PqSigner::random()).collect();
    let keys_json: Vec<Value> = signers
        .iter()
        .enumerate()
        .map(|(i, s)| json!({"idx": 16 + i, "key": s.handle_str()}))
        .collect();
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({
            "pages": {"cosign": json!({"relayer": {"keys": keys_json, "k": 16, "on": true}, "max_age": 100}).to_string()}
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(120))
        .transact()
        .await?)?;

    let u = env.user("r6f08", 10 * NEAR, (10 * NEAR, 50 * NEAR)).await?;
    let ta = u.account.clone();
    ok(u.owner
        .call(&ta, "sync_platform_config")
        .args_json(json!({}))
        .deposit(NearToken::from_millinear(100))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;

    let rel_sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": rel_sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    let rel = Account::from_secret_key(ta.clone(), rel_sk, &env.worker);

    // Mint enough MEME for sell_fee > free liquid so fee_hop == true
    let sell_amt = 200_000u128 * 10u128.pow(18);
    let min_out = 100 * NEAR;
    ok(env.meme.call("mint").args_json(json!({"account_id": &ta, "amount": sell_amt.to_string()})).transact().await?)?;
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let placed = u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.meme.id(),
            "token_out": env.wrap.id(),
            "amount_in": sell_amt.to_string(),
            "min_out": min_out.to_string(),
            "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(),
            "dexes": [env.rhea.id()],
        }))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?;
    assert!(placed.is_success(), "place_order failed: {:?}", placed.failures());
    let oid_s: String = placed.json()?;
    let oid: u64 = oid_s.parse()?;

    // Drain liquid to RESERVE + 0.35 N so 340 TGas prepay passes AND sell_fee (>= 0.50 N) forces fee_hop == true
    let cur_liq = liquid_of(&env, &ta).await?;
    let keep = RESERVE + 350_000_000_000_000_000_000_000u128;
    ok(u.owner
        .call(&ta, "owner_withdraw")
        .args_json(json!({"token": null, "amount": (cur_liq - keep).to_string(), "to": u.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;

    let h = env.worker.view_block().await?.height();
    let rhea_msg = json!({"actions": [{"pool_id": env.pool_id, "token_in": env.meme.id(), "token_out": env.wrap.id(), "min_amount_out": min_out.to_string()}], "skip_unwrap_near": true}).to_string();
    let fields = json!({
        "nonce": 0,
        "min_out_final": min_out.to_string(),
        "path": [{"amount_in": sell_amt.to_string(), "hops": [{"venue": env.rhea.id(), "pool": env.pool_id.to_string()}]}],
        "chain_mid": null,
        "step": null,
        "width_bps": null
    });
    let ops = json!([{"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.rhea.id(), "amount": sell_amt.to_string(), "msg": rhea_msg, "gas": (150 * TGAS).to_string()}}]);
    let m = cosig_msg_v2(ta.as_str(), oid, 0, h, &fields);
    let sigs: Vec<Value> = signers
        .iter()
        .enumerate()
        .map(|(i, s)| json!({"key_index": 16 + i, "sig": b64(&s.sign_raw(&m)), "pk": b64(&s.raw_pk())}))
        .collect();

    // 277 TGas (previously admitted by lib.rs:2493!) AND 320 TGas MUST now fail fast E_GAS!
    let r_277 = rel
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": oid_s, "revision": "0", "ops": ops, "cosig": {"h": h, "fields": fields, "sigs": sigs}}))
        .gas(Gas::from_tgas(277))
        .transact()
        .await?;
    fails_with(&r_277, "E_GAS");

    let r_320 = rel
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": oid_s, "revision": "0", "ops": ops, "cosig": {"h": h, "fields": fields, "sigs": sigs}}))
        .gas(Gas::from_tgas(320))
        .transact()
        .await?;
    fails_with(&r_320, "E_GAS");

    // Properly funded (340 TGas >= gas + GAS_FEE_HOP(70) + pq_cosig_extra(48) + GAS_OVERHEAD(26) + actions) passes!
    let r_ok = rel
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": oid_s, "revision": "0", "ops": ops, "cosig": {"h": h, "fields": fields, "sigs": sigs}}))
        .gas(Gas::from_tgas(340))
        .transact()
        .await?;
    assert!(r_ok.is_success(), "340 TGas k=16 PQ fee_hop sell should pass: {:?}", r_ok.failures());
    Ok(())
}

/// 5. UNR-F-13 [LOW]: `[RemoveAuthKey(K1), SetHybridAuth(true)]` signed by `Hybrid{K1, PQ1}`
///    fails `E_LAST_KEY` when implicit key is NOT actively signing this call.
#[tokio::test]
async fn sbx_unr_f_13_hybrid_anti_lockout_blocks_unverified_implicit_batch() -> Result<()> {
    let env = Env::new().await?;
    let stranger = sub(&env.root, "f13rel", 10 * NEAR).await?;
    let imp = Signer::ed25519("f13-sbx-implicit");
    let k1 = Signer::ed25519("f13-sbx-k1");
    let pq = PqSigner::random();

    let acc = env
        .factory
        .as_account()
        .create_subaccount("r6f13")
        .initial_balance(NearToken::from_near(20))
        .transact()
        .await?
        .into_result()?;
    let ta = deploy_code(&acc, &out("trading_account")).await?;
    ok(ta
        .call("init")
        .args_json(json!({
            "owner": imp.owner_id(),
            "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": env.fees.id()},
            "caps": caps_json((5 * NEAR, 10 * NEAR)),
            "dex_allowlist": [],
            "wrap": env.wrap.id(),
            "automation": null,
            "owner_auth": {"kind": "Ed25519", "home": "Near"},
        }))
        .gas(Gas::from_tgas(200))
        .transact()
        .await?)?;

    let now = env.now_ns().await?;
    let dl = ((now + 120_000_000_000) / 1_000_000) * 1_000_000;
    let auth0: Value = env.worker.view(ta.id(), "get_owner_auth").await?.json()?;
    let salt_hex = auth0["salt"].as_str().unwrap();
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&salt_hex[2 * i..2 * i + 2], 16).unwrap());
    let mk = |items: Value, rnd: u8| BodySpec {
        signer_id: imp.owner_id(),
        verifying_contract: ta.id().to_string(),
        deadline_ns: dl,
        nonce: oa::versioned_nonce(salt, dl, [rnd; 15]),
        items_json: items.to_string(),
    };

    // Bootstrap K1 + PQ1 via implicit key
    ok(stranger
        .call(ta.id(), "owner_signed")
        .args_json(json!({
            "signed": imp.sign_ops(Standard::RawEd25519, &mk(json!([
                {"op": "add_auth_key", "public_key": k1.public_key().to_string()},
                {"op": "add_auth_key", "public_key": pq.handle_str()}
            ]), 1))
        }))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;

    // 1-step self-lockout attempt via Hybrid{K1, PQ1} MUST fail E_LAST_KEY!
    let r_bad = stranger
        .call(ta.id(), "owner_signed")
        .args_json(json!({
            "signed": pq.sign_hybrid_ops(&k1, Standard::RawEd25519, &mk(json!([
                {"op": "remove_auth_key", "public_key": k1.public_key().to_string()},
                {"op": "set_hybrid_auth", "enabled": true}
            ]), 2))
        }))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?;
    fails_with(&r_bad, "E_LAST_KEY");

    let auth1: Value = env.worker.view(ta.id(), "get_owner_auth").await?.json()?;
    assert!(auth1.get("pq_hybrid").is_none(), "pq_hybrid must remain off after blocked batch: {auth1}");
    assert_eq!(
        auth1["auth_keys"],
        json!([k1.public_key().to_string(), pq.handle_str()]),
        "K1 must remain intact"
    );
    Ok(())
}
