//! TA 1.7.0 C70-50 (`owner_close_account`, signed `OwnerOp::Close`, `Px.sync_paid_bytes`,
//! `Factory::on_account_closed`, 6 close phases, shell end §5, abort Q5, `UNR-D-29`):
//! end-to-end sandbox proofs across every ceiling and real external WASMs.
use integration_tests::v1::*;
use integration_tests::*;
use near_crypto::{KeyType as CKeyType, SecretKey as CSecretKey};
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::{MultiPayload, Standard};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

const INTENTS_HASH: &str = "HUJ89jxFhsXF17XS8L5kmxz7te8AKfdWw2xzrVYo7aoj";
const PLACH_ID: &str = "dex.intear.near";
static RND: AtomicU64 = AtomicU64::new(1);

async fn install_plach(env: &Env) -> anyhow::Result<Contract> {
    let code = mainnet_code(PLACH_ID).await?;
    let plach = install_code(&env.worker, env.plach.id().as_str(), &code).await?;
    ok(plach
        .call("new")
        .args_json(json!({"trusted_code_deployer": env.root.id()}))
        .transact()
        .await?)?;
    Ok(plach)
}

async fn enable_signed_code(env: &Env) -> anyhow::Result<()> {
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": env.code_hash, "signed_code": true, "code_kind": PLATFORM_KIND}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)
}

async fn sign_close(
    env: &Env,
    acc: &AccountId,
    signer: &Signer,
    std: Standard,
    owner: &str,
    ops: Value,
) -> anyhow::Result<MultiPayload> {
    let auth: Value = env.worker.view(acc, "get_owner_auth").await?.json()?;
    let s_hex = auth["salt"].as_str().unwrap();
    let s_arr: [u8; 4] =
        std::array::from_fn(|i| u8::from_str_radix(&s_hex[2 * i..2 * i + 2], 16).unwrap());
    let now = env.now_ns().await? as u64;
    let d = (now + 300_000_000_000) / 1_000_000 * 1_000_000;
    let mut rnd = [0u8; 15];
    rnd[..8].copy_from_slice(&RND.fetch_add(1, Ordering::SeqCst).to_le_bytes());
    Ok(signer.sign_ops(
        std,
        &BodySpec {
            signer_id: owner.to_string(),
            verifying_contract: acc.to_string(),
            deadline_ns: d,
            nonce: owner_auth::versioned_nonce(s_arr, d, rnd),
            items_json: ops.to_string(),
        },
    ))
}

fn evs(r: &ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

fn total_tgas(r: &ExecutionFinalResult) -> f64 {
    r.total_gas_burnt.as_gas() as f64 / 1e12
}

async fn owner_close_call(
    caller: &Account,
    ta: &AccountId,
    args: Value,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(caller
        .call(ta, "owner_close_account")
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn close_state(env: &Env, ta: &AccountId) -> anyhow::Result<Option<Vec<u8>>> {
    ceiling::raw_record(&env.worker, ta, b"cz").await
}

async fn px_sync_paid_bytes(env: &Env, ta: &AccountId) -> anyhow::Result<u128> {
    let px = ceiling::raw_record(&env.worker, ta, b"px").await?.expect("px present");
    anyhow::ensure!(px.len() == 1_280, "px must be 1280 B, got {}", px.len());
    Ok(u32::from_le_bytes(px[1273..1277].try_into().unwrap()).into())
}

async fn view_state_keys(env: &Env, ta: &AccountId) -> anyhow::Result<BTreeSet<String>> {
    let st = env.worker.view_state(ta).await?;
    Ok(st
        .keys()
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .collect())
}

async fn state_total_bytes(env: &Env, ta: &AccountId) -> anyhow::Result<usize> {
    let st = env.worker.view_state(ta).await?;
    Ok(st.iter().map(|(k, v)| k.len() + v.len() + 40).sum())
}

async fn user_final(env: &Env, name: &str, fund: u128, caps: (u128, u128)) -> anyhow::Result<User> {
    let owner = sub(&env.root, name, fund + 20 * NEAR).await?;
    let device_sk = SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    let r = owner
        .call(env.factory.id(), "create_account")
        .args_json(json!({"device_public_keys": [device_sk.public_key()], "caps": caps_json(caps)}))
        .deposit(NearToken::from_yoctonear(fund))
        .gas(CREATE_GAS)
        .transact()
        .await?;
    let st = env
        .tx_status(&r.outcome().transaction_hash.to_string(), owner.id())
        .await?;
    anyhow::ensure!(st["final_execution_status"] == "FINAL", "not final: {st}");
    ok(r)?;
    let account = env.account_for(owner.id()).await?;
    let device = Account::from_secret_key(account.clone(), device_sk.clone(), &env.worker);
    Ok(User { owner, account, device, device_sk })
}

async fn deploy_mock_ft(env: &Env, name: &str) -> anyhow::Result<Contract> {
    let ft = sub(&env.root, name, 20 * NEAR)
        .await?
        .deploy(&out("mock_ft"))
        .await?
        .into_result()?;
    ok(ft.call("new").transact().await?)?;
    Ok(ft)
}

async fn install_intents(env: &Env, id: &str) -> anyhow::Result<Contract> {
    let p = format!("{}/fixtures/intents/intents.near.wasm", env!("CARGO_MANIFEST_DIR"));
    let code = std::fs::read(&p)?;
    assert_eq!(code_hash(&code), INTENTS_HASH);
    let intents = install_code(&env.worker, id, &code).await?;
    ok(intents
        .call("new")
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
    for acc in [intents.id(), env.root.id(), env.factory.id()] {
        ok(env
            .root
            .call(env.wrap.id(), "storage_deposit")
            .args_json(json!({"account_id": acc}))
            .deposit(NearToken::from_millinear(125))
            .transact()
            .await?)?;
    }
    ok(env
        .root
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(100))
        .transact()
        .await?)?;
    Ok(intents)
}

fn secp_pk_str(i: u32) -> String {
    let mut b = [0u8; 64];
    b[0..4].copy_from_slice(&i.to_le_bytes());
    b[4] = 1;
    format!("secp256k1:{}", bs58::encode(b).into_string())
}

fn overlay_page_str(page: u64, gen: u32, max_bytes: usize) -> String {
    let entry = |idx: u64, pad: usize| {
        json!({
            "id": format!("ov{idx:03}.near"),
            "idx": idx,
            "family": "RheaClassic",
            "orderable": idx.is_multiple_of(2),
            "token_rule": {"under": ["tkn.near"], "exact": []},
            "code_hash": "h".repeat(pad)
        })
    };
    let build = |pad: usize| {
        let es: Vec<Value> = (page * pages::OVERLAY_PAGE_IDX..(page + 1) * pages::OVERLAY_PAGE_IDX)
            .map(|i| entry(i, pad))
            .collect();
        json!({"gen": gen, "entries": es}).to_string()
    };
    let base = pages::page_bytes(&build(0));
    build(max_bytes.saturating_sub(base) / pages::OVERLAY_PAGE_IDX as usize)
}

async fn step_until_done(
    env: &Env,
    caller: &Account,
    ta: &AccountId,
    args: Value,
) -> anyhow::Result<(usize, f64, Vec<ExecutionFinalResult>)> {
    let mut calls = 0usize;
    let mut max_burn = 0.0f64;
    let mut results = vec![];
    for _ in 0..64 {
        if env.worker.view_account(ta).await.is_err() {
            break;
        }
        let r = owner_close_call(caller, ta, args.clone(), 300).await?;
        let burn = total_tgas(&r);
        assert!(burn <= 300.0, "call burnt {burn:.3} TGas > 300");
        max_burn = max_burn.max(burn);
        calls += 1;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                results.push(r);
                env.worker.fast_forward(11).await?;
                continue;
            }
            return Err(anyhow::anyhow!("close failed unexpectedly on call {calls}: {msg}"));
        }
        let stopped = evs(&r, "close_stopped");
        let shell = evs(&r, "close_shell");
        results.push(r);
        if !stopped.is_empty() || !shell.is_empty() {
            break;
        }
    }
    Ok((calls, max_burn, results))
}

#[tokio::test]
async fn sbx_1024_orders_and_full_59857b_platform_config_close() -> anyhow::Result<()> {
    let env = Env::new_unbounded().await?;
    install_plach(&env).await?;
    let u = user_final(&env, "ceil", 25 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "ceilstr", 50 * NEAR).await?;
    let other = sub(&env.root, "ceilben", NEAR).await?;

    // 1. Publish max platform config across overlay pages, taxed N_INIT, and relayer pages up to E_PC_SIZE
    for k in 0..8u64 {
        let p = overlay_page_str(k, 1, pages::MAX_PAGE_BYTES - 64);
        ok(env
            .admin
            .call(env.factory.id(), "set_platform_config")
            .args_json(json!({"pages": { format!("venues:{k}"): p }}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?)?;
    }
    let mut taxed = vec![];
    for i in 0.. {
        taxed.push(json!({"suffix": format!("tx{i:03}.near"), "kind": "Nearly", "view_gas_tgas": 5}));
        if pages::page_bytes(&Value::Array(taxed.clone()).to_string()) > pages::N_INIT {
            taxed.pop();
            break;
        }
    }
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": { "taxed": Value::Array(taxed).to_string() }}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    let relayer_pages = |n: u32| -> serde_json::Map<String, Value> {
        let keys: Vec<Value> = (0..n).map(|i| json!({"idx": 32 + i, "key": secp_pk_str(i)})).collect();
        (0..4usize)
            .map(|k| {
                let chunk: Vec<Value> = keys.iter().skip(56 * k).take(56).cloned().collect();
                (format!("relayer:{k}"), json!(json!({"gen": 1, "keys": chunk}).to_string()))
            })
            .collect()
    };
    let (mut lo, mut hi) = (0u32, 224u32);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        let r = env
            .admin
            .call(env.factory.id(), "set_platform_config")
            .args_json(json!({"pages": relayer_pages(mid)}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        if r.is_success() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": relayer_pages(lo)}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    ok(stranger
        .call(&u.account, "sync_platform_config")
        .deposit(NearToken::from_near(5))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    let cfg_bytes = state_total_bytes(&env, &u.account).await?;
    println!("full platform config state: {cfg_bytes} B (relayer additions: {lo})");
    assert!(cfg_bytes >= 35_000, "expected large full config in state, got {cfg_bytes} B");

    // 2. Fill 1,024 orders + 256 seen_orders
    let exp = env.now_ns().await? + 3_600 * 1_000_000_000;
    let oid_s: String = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(),
            "token_out": env.meme.id(),
            "amount_in": (NEAR / 10).to_string(),
            "min_out": "1",
            "trigger_meta": "t",
            "expires_at_ns": exp.to_string(),
            "dexes": [env.rhea.id()]
        }))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?
    .json()?;
    ceiling::orders_full(&env.worker, &u.account, oid_s.parse()?, exp).await?;
    ceiling::seen_full(&env.worker, &u.account).await?;

    let pstate_before: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    let px_paid: u128 = pstate_before["platform_paid"].as_str().unwrap().parse()?;
    let sync_paid_bytes = px_sync_paid_bytes(&env, &u.account).await?;
    assert!(sync_paid_bytes > 0, "paid config sync should record sync_paid_bytes > 0");
    let expected_returned = px_paid + sync_paid_bytes * 10u128.pow(19);

    // 3. First target a missing named beneficiary so Phase 5 finishes and stops before DeleteAccount,
    // letting us assert exact `view_state` kept keys at the full ceiling and probe refund!
    let ghost: AccountId = "missingben.test.near".parse()?;
    let (calls, max_burn, stop_rs) =
        step_until_done(&env, &u.owner, &u.account, json!({"beneficiary": ghost})).await?;
    let stop_r = stop_rs.last().unwrap();
    let stopped = evs(stop_r, "close_stopped");
    assert_eq!(stopped[0]["reason"], "beneficiary_missing");
    println!("ceiling close: {calls} calls, max burn {max_burn:.3} TGas <= 300 TGas");
    assert!(max_burn <= 300.0);
    // Re-probing missing named beneficiary refunds probe transfer and leaves TA balance unchanged!
    let bal_before_reprobe = env.near_balance(&u.account).await?;
    let reprobe_r = owner_close_call(&u.owner, &u.account, json!({"beneficiary": ghost}), 200).await?;
    assert!(reprobe_r.is_success(), "{:?}", reprobe_r.failures());
    assert_eq!(evs(&reprobe_r, "close_stopped")[0]["reason"], "beneficiary_missing");
    env.worker.fast_forward(2).await?;
    let bal_after_reprobe = env.near_balance(&u.account).await?;
    assert!(
        bal_after_reprobe + NEAR / 1_000 >= bal_before_reprobe,
        "missing beneficiary probe must refund cleanly: before={bal_before_reprobe}, after={bal_after_reprobe}"
    );
    // While closing (`cz` open), mutating doors fail `E_CLOSING` even from device/stranger:
    fails_with(
        &stranger
            .call(&u.account, "sync_platform_config")
            .deposit(NearToken::from_near(1))
            .gas(Gas::from_tgas(150))
            .transact()
            .await?,
        "E_CLOSING",
    );
    fails_with(
        &u.device
            .call(&u.account, "place_order")
            .args_json(json!({
                "token_in": env.wrap.id(),
                "token_out": env.meme.id(),
                "amount_in": "1000",
                "min_out": "1",
                "trigger_meta": "t",
                "expires_at_ns": (exp + 1_000_000_000).to_string(),
                "dexes": [env.rhea.id()]
            }))
            .gas(Gas::from_tgas(50))
            .transact()
            .await?,
        "E_CLOSING",
    );

    // Every non-kept key cleared! ONLY {STATE, sv, ch, ow, un, uf, pa, cz} (or subset if uf/pa not written) remain!
    let kept: BTreeSet<&str> = ["STATE", "sv", "ch", "ow", "un", "uf", "pa", "cz"].into_iter().collect();
    let keys_left = view_state_keys(&env, &u.account).await?;
    for k in &keys_left {
        assert!(kept.contains(k.as_str()), "unexpected leftover raw storage key {k:?} in {keys_left:?}");
    }
    assert!(keys_left.contains("cz") && keys_left.contains("STATE"));
    assert!(!keys_left.contains("px"));

    // 4. Resume with existing beneficiary -> probe succeeds -> DeleteAccount removes account!
    let r = okr(owner_close_call(&u.owner, &u.account, json!({"beneficiary": other.id()}), 200).await?)?;
    assert!(!evs(&r, "account_closing").is_empty());
    let ac = evs(&r, "account_closed");
    if !ac.is_empty() {
        assert_eq!(ac[0]["returned"].as_str().unwrap().parse::<u128>()?, expected_returned);
    }
    assert!(env.worker.view_account(&u.account).await.is_err(), "account must be deleted");
    let after_other = env.near_balance(other.id()).await?;
    assert!(after_other > 10 * NEAR, "beneficiary received swept + storage-freed NEAR: {after_other}");
    Ok(())
}

#[tokio::test]
async fn sbx_wrap_and_ft_paging_and_failure_matrix() -> anyhow::Result<()> {
    let env = Env::new().await?;
    install_plach(&env).await?;
    let u = user_final(&env, "ftm", 10 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let t1 = deploy_mock_ft(&env, "ft1").await?;
    let t2 = deploy_mock_ft(&env, "ft2").await?;
    let t3 = deploy_mock_ft(&env, "ft3").await?;
    let t4 = deploy_mock_ft(&env, "ft4").await?;
    let unnamed = deploy_mock_ft(&env, "ftun").await?;
    let broken = sub(&env.root, "brokenft", 10 * NEAR)
        .await?
        .deploy(&out("gas_burner"))
        .await?
        .into_result()?;

    // Mint 4 FTs + unnamed FT + wrap some NEAR into wNEAR
    for ft in [&t1, &t2, &t3, &t4, &unnamed] {
        for acc in [&u.account, u.owner.id()] {
            ok(ft
                .call("mint")
                .args_json(json!({"account_id": acc, "amount": "0"}))
                .transact()
                .await?)?;
        }
        ok(ft
            .call("mint")
            .args_json(json!({"account_id": &u.account, "amount": "500000"}))
            .transact()
            .await?)?;
    }
    ok(env
        .exec(&u.device, &u.account, json!([{"NearDeposit": {"amount": NEAR.to_string()}}]), "w1", 2 * NEAR)
        .await?)?;
    assert_eq!(env.ft_balance(env.wrap.id(), &u.account).await?, NEAR);

    // Row 1.6: broken FT fails transfer cleanly and stops close without marking asset done
    let assets_with_broken = json!([
        {"ft": t1.id()},
        {"ft": broken.id()}
    ]);
    let (_, _, stop_rs) =
        step_until_done(&env, &u.owner, &u.account, json!({"assets": assets_with_broken})).await?;
    let stop_r = stop_rs.last().unwrap();
    let stopped = evs(stop_r, "close_stopped");
    assert_eq!(stopped[0]["reason"], "asset_failed", "broken FT should stop close: {stopped:?}");
    let mut seen_ft_evs: Vec<Value> = stop_rs.iter().flat_map(|r| evs(r, "close_asset")).collect();
    let mut wrap_unreg = seen_ft_evs
        .iter()
        .any(|ev| ev["asset"] == env.wrap.id().as_str() && ev["ok"] == true && ev["unregistered"] == true);
    let mut ft_unreg_count: usize = seen_ft_evs
        .iter()
        .filter(|ev| {
            [t1.id(), t2.id(), t3.id(), t4.id()]
                .iter()
                .any(|id| ev["asset"] == id.as_str() && ev["ok"] == true && ev["unregistered"] == true)
        })
        .count();

    // Re-specify valid 4 FTs (> 1 FT page since CLOSE_FT_PAGE = 3), omitting `unnamed` + `broken`
    let assets = json!([
        {"ft": t1.id()},
        {"ft": t2.id()},
        {"ft": t3.id()},
        {"ft": t4.id()}
    ]);
    for _ in 0..20 {
        if env.worker.view_account(&u.account).await.is_err() {
            break;
        }
        let r = owner_close_call(&u.owner, &u.account, json!({"assets": assets}), 300).await?;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(11).await?;
                continue;
            }
            return Err(anyhow::anyhow!("{msg}"));
        }
        for ev in evs(&r, "close_asset") {
            seen_ft_evs.push(ev.clone());
            if ev["asset"] == env.wrap.id().as_str() && ev["ok"] == true && ev["unregistered"] == true {
                wrap_unreg = true;
            }
            if [t1.id(), t2.id(), t3.id(), t4.id()]
                .iter()
                .any(|id| ev["asset"] == id.as_str() && ev["ok"] == true && ev["unregistered"] == true)
            {
                ft_unreg_count += 1;
            }
        }
    }
    assert!(wrap_unreg, "real wrap.near must unwrap & unregister");
    assert_eq!(ft_unreg_count, 4, "all 4 FTs across 2 pages must transfer & unregister: {seen_ft_evs:?}");
    for ft in [&t1, &t2, &t3, &t4] {
        assert_eq!(env.ft_balance(ft.id(), &u.account).await?, 0);
        assert_eq!(env.ft_balance(ft.id(), u.owner.id()).await?, 500_000);
        let reg: Value = env
            .worker
            .view(ft.id(), "storage_balance_of")
            .args_json(json!({"account_id": &u.account}))
            .await?
            .json()?;
        assert!(reg.is_null(), "FT {} still registered after close", ft.id());
    }
    // Deleted TA + wrap unregistered; unnamed FT still remains under TA's id on `unnamed`
    assert!(env.worker.view_account(&u.account).await.is_err());
    assert_eq!(env.ft_balance(unnamed.id(), &u.account).await?, 500_000);
    Ok(())
}

#[tokio::test]
async fn sbx_real_dcl_and_plach_assets_close() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let plach = install_plach(&env).await?;
    let pid = env.dcl_pool().await?;
    let u = user_final(&env, "dplach", 15 * NEAR, (2 * NEAR, 5 * NEAR)).await?;

    // 1. Seed DCL inner balance (`list_user_assets` has MEME): register TA on DCL, buy MEME without MEME storage
    // so DCL parks the output into TA's inner balance!
    ok(u.owner
        .call(env.dcl.id(), "storage_deposit")
        .args_json(json!({"account_id": &u.account}))
        .deposit(NearToken::from_near(1))
        .transact()
        .await?)?;
    let dcl_r = env
        .exec(&u.device, &u.account, env.dcl_buy_ops(&pid, NEAR / 2, 1, false), "dcl_buy", NEAR)
        .await?;
    assert!(dcl_r.is_success(), "{:?}", dcl_r.failures());
    let dcl_assets: Value = env
        .worker
        .view(env.dcl.id(), "list_user_assets")
        .args_json(json!({"account_id": &u.account}))
        .await?
        .json()?;
    let dcl_meme: u128 = dcl_assets[env.meme.id().as_str()].as_str().expect("dcl inner meme").parse()?;
    assert!(dcl_meme > 0);

    // 2. Mint 3 N MEME to TA & deposit into real Plach (leaving mostly unused Plach `available` storage!)
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": &u.account, "amount": (3 * NEAR).to_string()}))
        .transact()
        .await?)?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": u.owner.id(), "amount": "0"}))
        .transact()
        .await?)?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": plach.id(), "amount": "0"}))
        .transact()
        .await?)?;
    let nep_meme = format!("nep141:{}", env.meme.id());
    ok(u.owner
        .call(&u.account, "owner_call")
        .args_json(json!({
            "receiver": plach.id(),
            "method": "storage_deposit",
            "args": "{}",
            "deposit": (NEAR / 2).to_string(),
            "gas": (20 * TGAS).to_string()
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    ok(u.owner
        .call(&u.account, "owner_call")
        .args_json(json!({
            "receiver": plach.id(),
            "method": "register_assets",
            "args": json!({"asset_ids": ["near", nep_meme.clone()]}).to_string(),
            "deposit": "1",
            "gas": (20 * TGAS).to_string()
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    ok(u.owner
        .call(&u.account, "owner_call")
        .args_json(json!({
            "receiver": env.meme.id(),
            "method": "ft_transfer_call",
            "args": json!({"receiver_id": plach.id(), "amount": (3 * NEAR).to_string(), "msg": ""}).to_string(),
            "deposit": "1",
            "gas": (100 * TGAS).to_string()
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?)?;

    // Close with EMPTY initial `assets`: Phase 3 discovers DCL & Plach venues, withdraws MEME + Plach unused storage,
    // and appends pulled MEME FT automatically so MEME ends in owner's wallet!
    let mut plach_logged = false;
    for _ in 0..20 {
        if env.worker.view_account(&u.account).await.is_err() {
            break;
        }
        let r = owner_close_call(&u.owner, &u.account, json!({}), 300).await?;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(11).await?;
                continue;
            }
            return Err(anyhow::anyhow!("{msg}"));
        }
        for ev in evs(&r, "close_asset") {
            if ev["asset"].as_str().is_some_and(|s| s.starts_with("plach_storage:")) && ev["ok"] == true {
                plach_logged = true;
            }
        }
    }
    assert!(plach_logged, "expected plach_storage event");
    assert!(env.worker.view_account(&u.account).await.is_err(), "TA deleted cleanly");
    let owner_meme = env.ft_balance(env.meme.id(), u.owner.id()).await?;
    assert_eq!(owner_meme, dcl_meme + 3 * NEAR, "owner must receive DCL + Plach MEME");
    Ok(())
}

#[tokio::test]
async fn sbx_intents_and_direct_mt_both_owner_kinds() -> anyhow::Result<()> {
    let env = Env::new().await?;
    install_plach(&env).await?;
    enable_signed_code(&env).await?;
    let intents = install_intents(&env, "intents.near").await?;
    let mt = install_intents(&env, "mt.test.near").await?;
    let bad_mt = sub(&env.root, "badmt", 10 * NEAR)
        .await?
        .deploy(&out("gas_burner"))
        .await?
        .into_result()?;
    let u = user_final(&env, "intnear", 12 * NEAR, (2 * NEAR, 5 * NEAR)).await?;

    // Mint MEME into intents for TA + onto TA itself for owner_withdraw_via_intents (`oq` marker),
    // plus direct MT wNEAR balance on mt.test.near.
    for acc in [env.root.id(), intents.id(), u.owner.id(), &u.account] {
        ok(env
            .meme
            .call("mint")
            .args_json(json!({"account_id": acc, "amount": "0"}))
            .transact()
            .await?)?;
    }
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": env.root.id(), "amount": (8 * NEAR).to_string()}))
        .transact()
        .await?)?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": &u.account, "amount": NEAR.to_string()}))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.meme.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": intents.id(), "amount": (2 * NEAR).to_string(), "msg": &u.account}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    // Direct MT on mt.test.near (via wNEAR into mt.test.near)
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": mt.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": mt.id(), "amount": (4 * NEAR).to_string(), "msg": &u.account}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(u.owner
        .call(&u.account, "owner_withdraw_via_intents")
        .args_json(json!({
            "token": env.meme.id(),
            "amount": NEAR.to_string(),
            "deposit_address": "11".repeat(32)
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;

    let w_tid = format!("nep141:{}", env.wrap.id());
    let m_tid = format!("nep141:{}", env.meme.id());
    // Failing MT stops without marking asset done (`asset_read_failed` when mt_balance_of fails)
    let bad_assets = json!([{"mt": {"contract": bad_mt.id(), "token_id": "x"}}]);
    let (_, _, r_bads) =
        step_until_done(&env, &u.owner, &u.account, json!({"assets": bad_assets})).await?;
    let r_bad = r_bads.last().unwrap();
    assert_eq!(evs(r_bad, "close_stopped")[0]["reason"], "asset_read_failed");

    let assets = json!([
        {"intents": m_tid},
        {"mt": {"contract": mt.id(), "token_id": w_tid}}
    ]);
    let mut hit_withdraw_pending = false;
    for _ in 0..12 {
        let r = owner_close_call(&u.owner, &u.account, json!({"assets": assets}), 300).await?;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(11).await?;
                continue;
            }
            if msg.contains("E_CLOSE_WITHDRAW_PENDING") {
                hit_withdraw_pending = true;
                break;
            }
            return Err(anyhow::anyhow!("{msg}"));
        }
    }
    assert!(hit_withdraw_pending, "live oq marker must block phase 5 with E_CLOSE_WITHDRAW_PENDING");
    // Phase 3 still sent Intents nep141 MEME and direct MT wNEAR home cleanly before Phase 5 stopped!
    assert_eq!(env.ft_balance(env.meme.id(), u.owner.id()).await?, 2 * NEAR);
    let mt_owner: String = env
        .worker
        .view(mt.id(), "mt_balance_of")
        .args_json(json!({"account_id": u.owner.id(), "token_id": w_tid}))
        .await?
        .json()?;
    assert_eq!(mt_owner, (4 * NEAR).to_string(), "direct MT must transfer to NEAR owner");

    // Signer-kind Intents (`nep141` + `nep245`) + direct MT -> `intents.near`: tested cleanly on dedicated TA:
    let relayer = sub(&env.root, "relmt", 30 * NEAR).await?;
    let evm = Signer::secp256k1("close_evm_mt");
    let evm_owner = evm.owner_id();
    let other_ben = sub(&env.root, "mtben", NEAR).await?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": intents.id(), "amount": (7 * NEAR).to_string(), "msg": &evm_owner}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let salt_hex: String = env.worker.view(intents.id(), "current_salt").await?.json()?;
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&salt_hex[2 * i..2 * i + 2], 16).unwrap());
    let dl = env.now_ns().await? + 5 * 60_000_000_000;
    let min_gas: Value = env.worker.view(env.factory.id(), "get_signed_config").await?.json::<Value>()?["min_auth_gas"].clone();
    let msg = json!({"v": 1, "device_public_keys": [pk_str(&SecretKey::from_random(near_workspaces::types::KeyType::ED25519).public_key())], "caps": Value::Null, "automation": Value::Null}).to_string();
    let items = json!([{"intent": "auth_call", "contract_id": env.factory.id(), "msg": msg, "attached_deposit": (6 * NEAR).to_string(), "min_gas": min_gas}]).to_string();
    let mp_init = evm.sign_intents(
        Standard::Erc191,
        &BodySpec {
            signer_id: evm_owner.clone(),
            verifying_contract: intents.id().to_string(),
            deadline_ns: dl,
            nonce: owner_auth::versioned_nonce(salt, dl, [3u8; 15]),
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
    let evm_aid: AccountId = evm_owner.parse()?;
    let evm_ta = env.account_for(&evm_aid).await?;
    // Seed Intents nep141:meme + direct MT on mt.test.near + Intents nep245 for `evm_ta`
    ok(env
        .root
        .call(env.meme.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": intents.id(), "amount": (2 * NEAR).to_string(), "msg": &evm_ta}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": mt.id(), "amount": (2 * NEAR).to_string(), "msg": &evm_ta}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    // Close `evm_ta` with explicit `assets` (nep141 intents + mt) and named beneficiary `other_ben`:
    let evm_assets = json!([{"intents": m_tid}, {"mt": {"contract": mt.id(), "token_id": w_tid}}]);
    let nep245_w_tid = format!("nep245:{}:{w_tid}", mt.id());
    for step in 0..16 {
        if env.worker.view_account(&evm_ta).await.is_err() {
            break;
        }
        let mp = sign_close(
            &env,
            &evm_ta,
            &evm,
            Standard::Erc191,
            &evm_owner,
            json!([{"op": "close", "beneficiary": other_ben.id(), "assets": evm_assets}]),
        )
        .await?;
        let r = relayer
            .call(&evm_ta, "owner_signed")
            .args_json(json!({"signed": mp}))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(11).await?;
                continue;
            }
            return Err(anyhow::anyhow!("{msg}"));
        }
        let stops = evs(&r, "close_stopped");
        if !stops.is_empty() {
            return Err(anyhow::anyhow!("evm_ta close_stopped at step {step}: {stops:?}"));
        }
    }
    assert!(env.worker.view_account(&evm_ta).await.is_err(), "signer-kind TA must delete to other_ben");

    // Deterministic sandbox proof of `E_CLOSE_SETTLING`: immediate Leave after `close_factory_done`
    // (no extra `view` RPC gaps) fails `E_CLOSE_SETTLING`, then deletes cleanly after +11 blocks.
    let u_set = user_final(&env, "settlewin", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    for _ in 0..8 {
        let r = owner_close_call(&u_set.owner, &u_set.account, json!({}), 300).await?;
        assert!(r.is_success(), "{:?}", r.failures());
        if !evs(&r, "close_factory_done").is_empty() {
            let immediate = owner_close_call(&u_set.owner, &u_set.account, json!({}), 300).await?;
            fails_with(&immediate, "E_CLOSE_SETTLING");
            break;
        }
    }
    env.worker.fast_forward(11).await?;
    ok(owner_close_call(&u_set.owner, &u_set.account, json!({}), 300).await?)?;
    assert!(env.worker.view_account(&u_set.account).await.is_err(), "deleted after settle window");
    let got_m: String = env
        .worker
        .view(intents.id(), "mt_balance_of")
        .args_json(json!({"account_id": &evm_owner, "token_id": m_tid}))
        .await?
        .json()?;
    assert_eq!(got_m, (2 * NEAR).to_string(), "intents nep141 must mt_transfer to signer home");
    let got_mt: String = env
        .worker
        .view(intents.id(), "mt_balance_of")
        .args_json(json!({"account_id": &evm_owner, "token_id": nep245_w_tid}))
        .await?
        .json()?;
    assert_eq!(got_mt, (2 * NEAR).to_string(), "direct MT must mt_transfer_call into intents signer home");
    Ok(())
}

#[tokio::test]
async fn sbx_factory_130_hook_failure_and_px_restore() -> anyhow::Result<()> {
    let env = Env::new_with(None, Some(out("factory_v1_4_4"))).await?;
    install_plach(&env).await?;
    let u = user_final(&env, "f130", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "f130str", 5 * NEAR).await?;

    // Self-allocate px cleanly on factory 1.3.x
    ok(stranger
        .call(&u.account, "request_allocation")
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let px_before = ceiling::raw_record(&env.worker, &u.account, b"px")
        .await?
        .expect("px present before close");

    let (_, _, stop_rs) = step_until_done(&env, &u.owner, &u.account, json!({})).await?;
    let stop_r = stop_rs.last().unwrap();
    let stopped = evs(stop_r, "close_stopped");
    assert_eq!(stopped[0]["phase"], "factory");
    assert_eq!(stopped[0]["reason"], "factory_failed");
    // `px` MUST be restored byte-for-byte after factory hook fails!
    let px_after = ceiling::raw_record(&env.worker, &u.account, b"px")
        .await?
        .expect("px restored when factory 1.3.0 on_account_closed fails");
    assert_eq!(px_after, px_before);
    // Keep set of storage keys strictly within kept set
    let kept: BTreeSet<&str> = ["STATE", "sv", "ch", "ow", "un", "uf", "pa", "cz", "px"]
        .into_iter()
        .collect();
    for k in view_state_keys(&env, &u.account).await? {
        assert!(kept.contains(k.as_str()), "unexpected leftover {k:?}");
    }
    Ok(())
}

#[tokio::test]
async fn sbx_gas_key_over_1n_undeletable_shell_and_abort_q5() -> anyhow::Result<()> {
    let env = Env::new().await?;
    install_plach(&env).await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let u = user_final(&env, "gksh", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let ta = u.account.to_string();
    let g = CSecretKey::from_random(CKeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": wk(&g), "allowance": "0", "gas_key": true, "lanes": 4}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let hot = sub(&env.root, "gkhot", 5 * NEAR).await?;
    rpc.top_up(&hot, &ta, &g.public_key(), 2 * NEAR).await?;
    assert_eq!(rpc.gas_key(&ta, &g.public_key()).await?.0, 2 * NEAR);

    // Step 1: DeleteKey hits > 1 N gas key -> `undeletable` (`DeleteKey` receipt intentionally fails `GasKeyBalanceTooHigh`)
    let r = owner_close_call(&u.owner, &u.account, json!({}), 300).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(evs(&r, "close_stopped")[0]["reason"], "undeletable");

    // Step 2: Finish Assets -> State -> Factory -> Leave shell sweep!
    let mut shell_events = vec![];
    for _ in 0..8 {
        let r = owner_close_call(&u.owner, &u.account, json!({}), 300).await?;
        assert!(r.is_success(), "{:?}", r.failures());
        shell_events.extend(evs(&r, "close_shell"));
        if !shell_events.is_empty() {
            break;
        }
    }
    assert!(!shell_events.is_empty(), "expected close_shell sweep");
    assert_eq!(shell_events[0]["undeletable"], true);
    assert!(env.worker.view_account(&u.account).await.is_ok(), "shell account remains open");
    // Only kept keys remain (`px` removed on Factory success!)
    let kept: BTreeSet<&str> = ["STATE", "sv", "ch", "ow", "un", "uf", "pa", "cz"].into_iter().collect();
    for k in view_state_keys(&env, &u.account).await? {
        assert!(kept.contains(k.as_str()), "unexpected shell key {k:?}");
    }
    // `RESERVE` & `owner_hold` waived: liquid balance dropped close to 0
    env.worker.fast_forward(2).await?;
    let liq_left = liquid(&rpc, &ta).await?;
    assert!(liq_left < NEAR / 50, "shell should waive RESERVE/hold, liquid left: {liq_left}");

    // Q5 Abort restores undeletable gas key as F_DEAD | F_RETIRED so it remains blocked even after abort,
    // and (UNR-F-02) writes the 1-byte `[0]` abort-lock sentinel into `b"cz"` until `sync_platform_config`.
    ok(owner_close_call(&u.owner, &u.account, json!({"abort": true}), 100).await?)?;
    assert_eq!(close_state(&env, &u.account).await?, Some(vec![0]));
    let auto: Value = env.worker.view(&u.account, "get_automation").await?.json()?;
    assert!(auto["current"].is_null());
    Ok(())
}

#[tokio::test]
async fn sbx_signer_kind_default_shell_sweep_replay_and_resume_delete() -> anyhow::Result<()> {
    let env = Env::new().await?;
    install_plach(&env).await?;
    enable_signed_code(&env).await?;
    let intents = install_intents(&env, "intents.near").await?;
    let relayer = sub(&env.root, "relsig", 30 * NEAR).await?;
    let signer = Signer::ed25519("close_sig_1");
    let owner = signer.owner_id();
    let other = sub(&env.root, "sigben", NEAR).await?;

    // Fund signer in intents & create via `create_via_intents` -> `on_auth`
    let deposit = 8 * NEAR;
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
    let msg = json!({"v": 1, "device_public_keys": [pk_str(&SecretKey::from_random(near_workspaces::types::KeyType::ED25519).public_key())], "caps": Value::Null, "automation": Value::Null}).to_string();
    let items = json!([{"intent": "auth_call", "contract_id": env.factory.id(), "msg": msg, "attached_deposit": deposit.to_string(), "min_gas": min_gas}]).to_string();
    let mp_init = signer.sign_intents(
        Standard::Nep413,
        &BodySpec {
            signer_id: owner.clone(),
            verifying_contract: intents.id().to_string(),
            deadline_ns: dl,
            nonce: owner_auth::versioned_nonce(salt, dl, [9u8; 15]),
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
    let owner_aid: AccountId = owner.parse()?;
    let acc = env.account_for(&owner_aid).await?;

    // 1. Default signer-kind signed Close -> sweeps NEAR to Intents (RESERVE & hold waived!), leaves shell
    let mp_shell = sign_close(&env, &acc, &signer, Standard::Nep413, &owner, json!([{"op": "close"}])).await?;
    let mut shell_hit = false;
    for k in 0..8 {
        let payload = if k == 0 {
            mp_shell.clone()
        } else {
            sign_close(&env, &acc, &signer, Standard::Nep413, &owner, json!([{"op": "close"}])).await?
        };
        let r = okr(relayer
            .call(&acc, "owner_signed")
            .args_json(json!({"signed": payload}))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?)?;
        if !evs(&r, "close_shell").is_empty() {
            shell_hit = true;
            break;
        }
    }
    assert!(shell_hit, "signer-kind default must hit close_shell");
    env.worker.fast_forward(2).await?;
    let va_shell = env.worker.view_account(&acc).await?;
    println!(
        "after shell_hit: balance={} storage={}B",
        va_shell.balance, va_shell.storage_usage
    );
    let int_wnear: String = env
        .worker
        .view(intents.id(), "mt_balance_of")
        .args_json(json!({"account_id": &owner, "token_id": format!("nep141:{}", env.wrap.id())}))
        .await?
        .json()?;
    let int_amt: u128 = int_wnear.parse()?;
    assert!(int_amt > 6 * NEAR, "expected >6 N swept to intents home, got {int_amt}");

    // 2. Replaying mp_shell refuses `E_NONCE_USED`
    fails_with(
        &relayer
            .call(&acc, "owner_signed")
            .args_json(json!({"signed": mp_shell}))
            .gas(Gas::from_tgas(200))
            .transact()
            .await?,
        "E_NONCE_USED",
    );

    // 3. Resume shell with named beneficiary -> re-unregisters wrap & DeleteAccount deletes TA!
    for i in 0..10 {
        if env.worker.view_account(&acc).await.is_err() {
            break;
        }
        let mp_del = sign_close(
            &env,
            &acc,
            &signer,
            Standard::Nep413,
            &owner,
            json!([{"op": "close", "beneficiary": other.id()}]),
        )
        .await?;
        let r = relayer
            .call(&acc, "owner_signed")
            .args_json(json!({"signed": mp_del}))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(11).await?;
                continue;
            }
            return Err(anyhow::anyhow!("step3 iter {i}: {msg}"));
        }
    }
    assert!(env.worker.view_account(&acc).await.is_err(), "resumed shell must delete");
    Ok(())
}

async fn close_and_assert_returned(
    env: &Env,
    owner: &Account,
    ta: &AccountId,
    expected_returned: u128,
) -> anyhow::Result<()> {
    let f_before = env.near_balance(env.factory.id()).await?;
    let mut returned_ev = None;
    for _ in 0..16 {
        if env.worker.view_account(ta).await.is_err() {
            break;
        }
        let r = owner_close_call(owner, ta, json!({}), 300).await?;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(11).await?;
                continue;
            }
            return Err(anyhow::anyhow!("{msg}"));
        }
        for ev in evs(&r, "account_closed") {
            returned_ev = Some(ev);
        }
    }
    let ac = returned_ev.expect("factory account_closed event");
    assert_eq!(ac["returned"].as_str().unwrap().parse::<u128>()?, expected_returned);
    assert!(env.worker.view_account(ta).await.is_err());
    env.worker.fast_forward(2).await?;
    let f_after = env.near_balance(env.factory.id()).await?;
    assert!(
        f_after >= f_before + expected_returned,
        "factory balance gain {} < expected {}",
        f_after.saturating_sub(f_before),
        expected_returned
    );
    Ok(())
}

#[tokio::test]
async fn sbx_close_recreate_unr_d_29_and_all_allocation_origins() -> anyhow::Result<()> {
    const ALLOCATION: u128 = 2_678 * 10u128.pow(19);
    let env = Env::new().await?;
    install_plach(&env).await?;
    enable_signed_code(&env).await?;
    let intents = install_intents(&env, "intents.near").await?;
    let stranger = sub(&env.root, "recstr", 50 * NEAR).await?;
    let thief = sub(&env.root, "recthief", 10 * NEAR).await?;
    let relayer = sub(&env.root, "recrel", 30 * NEAR).await?;
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({
            "pages": {
                "venues:0": overlay_page_str(0, 1, pages::MAX_PAGE_BYTES - 64),
                "venues:1": overlay_page_str(1, 1, pages::MAX_PAGE_BYTES - 64)
            }
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;

    // 1. Origin A (created with platform kind) without sync -> `returned == 0` (`UNR-D-29` recreate + unnamed FT recovery)
    let u_a = user_final(&env, "origa", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let unnamed = deploy_mock_ft(&env, "recft").await?;
    ok(unnamed
        .call("mint")
        .args_json(json!({"account_id": &u_a.account, "amount": "777"}))
        .transact()
        .await?)?;
    close_and_assert_returned(&env, &u_a.owner, &u_a.account, 0).await?;

    // Same owner recreates (`UNR-D-29`), recovers unnamed FT, then close WITH paid sync (`venues:1`, left out by init)!
    let dsk2 = SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    ok(u_a
        .owner
        .call(env.factory.id(), "create_account")
        .args_json(json!({"device_public_keys": [dsk2.public_key()], "caps": caps_json((NEAR, 2 * NEAR))}))
        .deposit(NearToken::from_near(5))
        .gas(CREATE_GAS)
        .transact()
        .await?)?;
    assert_eq!(env.ft_balance(unnamed.id(), &u_a.account).await?, 777);
    // Different caller spoofing `on_account_closed` / closed_key refused
    fails_with(
        &thief
            .call(env.factory.id(), "on_account_closed")
            .args_json(json!({"owner": u_a.owner.id()}))
            .transact()
            .await?,
        "E_NOT_ACCOUNT",
    );
    ok(stranger
        .call(&u_a.account, "sync_platform_config")
        .args_json(json!({"pages": ["venues:1"]}))
        .deposit(NearToken::from_near(2))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    let sync_a = px_sync_paid_bytes(&env, &u_a.account).await?;
    assert!(sync_a > 0);
    close_and_assert_returned(&env, &u_a.owner, &u_a.account, sync_a * 10u128.pow(19)).await?;

    // 2. Old-life signed payload rejected on recreated signer-kind account (`salt` rotated)
    let signer = Signer::ed25519("rec_sig_salt");
    let sig_owner = signer.owner_id();
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": intents.id(), "amount": (16 * NEAR).to_string(), "msg": &sig_owner}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let min_gas: Value = env.worker.view(env.factory.id(), "get_signed_config").await?.json::<Value>()?["min_auth_gas"].clone();
    let salt_hex: String = env.worker.view(intents.id(), "current_salt").await?.json()?;
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&salt_hex[2 * i..2 * i + 2], 16).unwrap());
    let dl = env.now_ns().await? + 5 * 60_000_000_000;
    let create_via_sig = |nonce_tail: [u8; 15]| -> anyhow::Result<MultiPayload> {
        let msg = json!({"v": 1, "device_public_keys": [pk_str(&SecretKey::from_random(near_workspaces::types::KeyType::ED25519).public_key())], "caps": Value::Null, "automation": Value::Null}).to_string();
        let items = json!([{"intent": "auth_call", "contract_id": env.factory.id(), "msg": msg, "attached_deposit": (6 * NEAR).to_string(), "min_gas": min_gas}]).to_string();
        Ok(signer.sign_intents(
            Standard::Nep413,
            &BodySpec {
                signer_id: sig_owner.clone(),
                verifying_contract: intents.id().to_string(),
                deadline_ns: dl,
                nonce: owner_auth::versioned_nonce(salt, dl, nonce_tail),
                items_json: items,
            },
        ))
    };
    ok(relayer
        .call(env.factory.id(), "create_via_intents")
        .args_json(json!({"signed": create_via_sig([11u8; 15])?}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    let sig_aid: AccountId = sig_owner.parse()?;
    let sig_acc = env.account_for(&sig_aid).await?;
    let old_life_mp = sign_close(
        &env,
        &sig_acc,
        &signer,
        Standard::Nep413,
        &sig_owner,
        json!([{"op": "close", "beneficiary": thief.id()}]),
    )
    .await?;
    for _ in 0..8 {
        if env.worker.view_account(&sig_acc).await.is_err() {
            break;
        }
        let mp = sign_close(
            &env,
            &sig_acc,
            &signer,
            Standard::Nep413,
            &sig_owner,
            json!([{"op": "close", "beneficiary": stranger.id()}]),
        )
        .await?;
        let r = relayer.call(&sig_acc, "owner_signed").args_json(json!({"signed": mp})).gas(Gas::from_tgas(300)).transact().await?;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(11).await?;
                continue;
            }
            return Err(anyhow::anyhow!("{msg}"));
        }
    }
    assert!(env.worker.view_account(&sig_acc).await.is_err());
    // Recreate same signer-kind account -> old_life_mp fails (`E_BAD_SALT` / signature salt mismatch!)
    ok(relayer
        .call(env.factory.id(), "create_via_intents")
        .args_json(json!({"signed": create_via_sig([12u8; 15])?}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    let old_r = relayer
        .call(&sig_acc, "owner_signed")
        .args_json(json!({"signed": old_life_mp}))
        .gas(Gas::from_tgas(200))
        .transact()
        .await?;
    assert!(old_r.clone().into_result().is_err(), "old-life signed payload must fail against fresh salt");

    // 3. Origin B (deferred/unallocated -> self-allocated via `request_allocation`, `platform_paid == 0`) & Origin C (`receive_allocation(ALLOCATION)`, `platform_paid == ALLOCATION`), both with & without sync!
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": env.code_hash}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let u_b0 = user_final(&env, "origb0", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    ok(stranger.call(&u_b0.account, "request_allocation").gas(Gas::from_tgas(50)).transact().await?)?;
    close_and_assert_returned(&env, &u_b0.owner, &u_b0.account, 0).await?;

    let u_b1 = user_final(&env, "origb1", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    ok(stranger.call(&u_b1.account, "request_allocation").gas(Gas::from_tgas(50)).transact().await?)?;
    ok(stranger
        .call(&u_b1.account, "sync_platform_config")
        .args_json(json!({"pages": ["venues:1"]}))
        .deposit(NearToken::from_near(2))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    let sync_b1 = px_sync_paid_bytes(&env, &u_b1.account).await?;
    assert!(sync_b1 > 0);
    close_and_assert_returned(&env, &u_b1.owner, &u_b1.account, sync_b1 * 10u128.pow(19)).await?;

    let u_c0 = user_final(&env, "origc0", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    ok(env
        .factory
        .as_account()
        .call(&u_c0.account, "receive_allocation")
        .deposit(NearToken::from_yoctonear(ALLOCATION))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    close_and_assert_returned(&env, &u_c0.owner, &u_c0.account, ALLOCATION).await?;

    let u_c1 = user_final(&env, "origc1", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    ok(env
        .factory
        .as_account()
        .call(&u_c1.account, "receive_allocation")
        .deposit(NearToken::from_yoctonear(ALLOCATION))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    ok(stranger
        .call(&u_c1.account, "sync_platform_config")
        .args_json(json!({"pages": ["venues:1"]}))
        .deposit(NearToken::from_near(2))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    let sync_c1 = px_sync_paid_bytes(&env, &u_c1.account).await?;
    assert!(sync_c1 > 0);
    close_and_assert_returned(
        &env,
        &u_c1.owner,
        &u_c1.account,
        ALLOCATION + sync_c1 * 10u128.pow(19),
    )
    .await?;
    Ok(())
}

/// L-2: Prove `run_close_factory` gas guard rejects starved calls with `E_GAS` (leaving `K_PX` and
/// `cz.state_stage` untouched) and that AT the exact minimum TGas passing the guard, `on_close_factory`
/// NEVER runs out of gas and NEVER traps the account in `state_stage == 4` — on BOTH the heavier
/// failing-factory path (`K_PX` restored) and the succeeding-factory path.
#[tokio::test]
async fn sbx_l2_close_factory_min_gas_never_starves_cb() -> anyhow::Result<()> {
    // --- Case A: Failing factory (factory 1.4.4 has no on_account_closed -> heaviest on_close_factory restoring K_PX) ---
    {
        let env = Env::new_with(None, Some(out("factory_v1_4_4"))).await?;
        install_plach(&env).await?;
        let u = user_final(&env, "l2fail", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
        let stranger = sub(&env.root, "l2fstr", 5 * NEAR).await?;
        ok(stranger
            .call(&u.account, "request_allocation")
            .gas(Gas::from_tgas(50))
            .transact()
            .await?)?;
        let px_before = ceiling::raw_record(&env.worker, &u.account, b"px").await?.expect("px");

        // Advance cleanly to Phase 5 (`ClosePhase::Factory`, stage 3) via first close_stopped(factory_failed)
        let (_, _, _) = step_until_done(&env, &u.owner, &u.account, json!({})).await?;
        assert_eq!(
            ceiling::raw_record(&env.worker, &u.account, b"px").await?.as_deref(),
            Some(px_before.as_slice()),
            "px restored at stage 3"
        );

        // 1. Below guard (65 TGas) MUST fail E_GAS with K_PX intact and NOT trapped in state_stage == 4
        let r_low = owner_close_call(&u.owner, &u.account, json!({}), 65).await?;
        assert!(r_low.is_failure(), "65 TGas must fail E_GAS");
        assert!(format!("{:?}", r_low.failures()).contains("E_GAS"), "{:?}", r_low.failures());
        assert_eq!(
            ceiling::raw_record(&env.worker, &u.account, b"px").await?.as_deref(),
            Some(px_before.as_slice())
        );

        // 2. Find exact minimum integer TGas passing the `run_close_factory` guard (72 TGas left)
        let mut min_pass = None;
        for g in 73..=95u64 {
            let r = owner_close_call(&u.owner, &u.account, json!({}), g).await?;
            let fail_s = format!("{:?}", r.failures());
            if fail_s.contains("E_GAS") {
                continue;
            }
            // Must NOT OOG in on_close_factory; must emit close_stopped{factory, factory_failed}, restore K_PX, and leave state_stage == 3!
            let stopped = evs(&r, "close_stopped");
            assert!(
                stopped.iter().any(|e| e["phase"] == "factory" && e["reason"] == "factory_failed"),
                "at min gas {g} TGas, on_close_factory must finish cleanly without OOG: logs={:?}, failures={fail_s}",
                r.logs()
            );
            assert_eq!(
                ceiling::raw_record(&env.worker, &u.account, b"px").await?.as_deref(),
                Some(px_before.as_slice()),
                "K_PX must be restored at min gas {g}"
            );
            let cb_burn = ceiling::cb_at_2mb(&env, &r, u.owner.id(), &u.account, "on_close_factory").await?;
            let raw_cb = pages::receipt_gas(&env, &r, u.owner.id())
                .await?
                .into_iter()
                .filter(|(to, m, ..)| to == u.account.as_str() && m == "on_close_factory")
                .map(|x| x.3)
                .fold(0.0f64, f64::max);
            println!(
                "L-2 failing-factory path: min_pass_tgas={g}, on_close_factory={raw_cb:.3} TGas (at 2.0 MB={cb_burn:.3} TGas vs GAS_CLOSE_CB=23.000 TGas)"
            );
            min_pass = Some(g);
            break;
        }
        assert!(min_pass.is_some(), "expected a passing gas in 73..=95 TGas");

        // Verify NOT trapped in state_stage == 4: retrying at 120 TGas runs factory phase again (not E_CLOSING)
        let r_retry = owner_close_call(&u.owner, &u.account, json!({}), 120).await?;
        assert!(
            evs(&r_retry, "close_stopped").iter().any(|e| e["reason"] == "factory_failed"),
            "account must not be trapped in state_stage == 4: {:?}",
            r_retry.logs()
        );
    }

    // --- Case B: Succeeding factory (1.4.0 auto-allocates K_PX in init) at exact minimum passing gas ---
    {
        let env = Env::new().await?;
        install_plach(&env).await?;
        let u = user_final(&env, "l2ok", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
        // Step 1 (Settle, 300 TGas) -> async on_close_keys -> Assets; Step 2 (Assets, 300 TGas) -> async -> State
        ok(owner_close_call(&u.owner, &u.account, json!({}), 300).await?)?;
        ok(owner_close_call(&u.owner, &u.account, json!({}), 300).await?)?;
        // Step 3 (State, 82 TGas): burns ~5 TGas, leaving ~77 TGas < GAS_MIN_PHASE (80), so State finishes
        // cleanly (`close_state_done`) and pauses right at Phase 5 (`ClosePhase::Factory`, K_PX intact)!
        let r_st = owner_close_call(&u.owner, &u.account, json!({}), 82).await?;
        ok(r_st.clone())?;
        assert!(!evs(&r_st, "close_state_done").is_empty(), "expected close_state_done: {:?}", r_st.logs());
        assert!(
            evs(&r_st, "close_factory_done").is_empty(),
            "82 TGas state call should pause before factory phase: {:?}",
            r_st.logs()
        );
        assert!(ceiling::raw_record(&env.worker, &u.account, b"px").await?.is_some());
        let r_low = owner_close_call(&u.owner, &u.account, json!({}), 65).await?;
        assert!(format!("{:?}", r_low.failures()).contains("E_GAS"));

        let mut ok_min = None;
        for g in 73..=95u64 {
            let r = owner_close_call(&u.owner, &u.account, json!({}), g).await?;
            let fail_s = format!("{:?}", r.failures());
            if fail_s.contains("E_GAS") {
                continue;
            }
            ok(r.clone())?;
            assert!(
                !evs(&r, "close_factory_done").is_empty(),
                "at min gas {g} TGas, succeeding on_close_factory must emit close_factory_done: {:?}",
                r.logs()
            );
            let cb_burn = ceiling::cb_at_2mb(&env, &r, u.owner.id(), &u.account, "on_close_factory").await?;
            let raw_cb = pages::receipt_gas(&env, &r, u.owner.id())
                .await?
                .into_iter()
                .filter(|(to, m, ..)| to == u.account.as_str() && m == "on_close_factory")
                .map(|x| x.3)
                .fold(0.0f64, f64::max);
            println!(
                "L-2 succeeding-factory path: min_pass_tgas={g}, on_close_factory={raw_cb:.3} TGas (at 2.0 MB={cb_burn:.3} TGas vs GAS_CLOSE_CB=23.000 TGas)"
            );
            ok_min = Some(g);
            break;
        }
        assert!(ok_min.is_some(), "expected a passing gas in 73..=95 TGas");
    }
    Ok(())
}
