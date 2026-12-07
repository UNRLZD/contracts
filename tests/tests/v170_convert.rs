//! C70-41 (docs/money-flows/intents-convert.md): sandbox proof against real `intents.near`
//! (pinned v0.4.2 fixture and mainnet v0.4.5), real `wrap.near`, `mock_ft`, and 1.6.0 compatibility.
use ed25519_dalek::{Signer as _, SigningKey};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{AccountId, Contract};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::Standard;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

const MANAGER: &str = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
const HOUR_NS: u64 = 3_600_000_000_000;
const RESERVE: u128 = 50_000_000_000_000_000_000_000;
const MAX_STORAGE_DEPOSIT: u128 = 12_500_000_000_000_000_000_000;
const GAS_PRICE_BOUND: u128 = 200_000_000;

fn chain_gas_mt_transfer() -> u64 {
    let v: Value = serde_json::from_str(include_str!("../../ta-chain-gas.json")).unwrap();
    v["1.7.0"]["GAS_MT_TRANSFER"].as_u64().unwrap_or(12)
}

fn convert_floor_tgas() -> u64 {
    ceiling::gas_overhead() + 5 + chain_gas_mt_transfer()
}

fn vectors() -> Vec<Value> {
    serde_json::from_str(include_str!("../../trading-account/tests/fixtures/oneclick_quotes.json")).unwrap()
}

fn live_signed_quote(name: &str) -> String {
    vectors().into_iter().find(|v| v["name"] == name).unwrap()["signed_quote"].as_str().unwrap().to_string()
}

fn stable(m: &Map<String, Value>) -> String {
    let mut ks: Vec<&String> = m.keys().collect();
    ks.sort();
    let body: Vec<String> = ks
        .iter()
        .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), serde_json::to_string(&m[*k]).unwrap()))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn iso(ns: u64) -> String {
    let s = ns / 1_000_000_000;
    let (y, m, d) = civil_from_days((s / 86_400) as i64);
    let r = s % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", r / 3600, r / 60 % 60, r % 60)
}

fn test_key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn pk_str(sk: &SigningKey) -> String {
    format!("ed25519:{}", bs58::encode(sk.verifying_key().to_bytes()).into_string())
}

fn sign(sk: &SigningKey, s: &str) -> String {
    let msg = bs58::encode(Sha256::digest(s.as_bytes())).into_string();
    format!("ed25519:{}", bs58::encode(sk.sign(msg.as_bytes()).to_bytes()).into_string())
}

fn addr(n: u8) -> String {
    format!("{:02x}", n).repeat(32)
}

fn convert_quote(
    ta: &AccountId,
    origin: &str,
    wrap: &AccountId,
    amount: u128,
    deposit: &str,
    now_ns: u64,
) -> Map<String, Value> {
    let mut m = serde_json::from_str::<Value>(&live_signed_quote("convert-live-base-usdc"))
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    m["originAsset"] = origin.into();
    m["destinationAsset"] = format!("nep141:{wrap}").into();
    m["recipient"] = ta.to_string().into();
    m["recipientType"] = "DESTINATION_CHAIN".into();
    m["refundTo"] = ta.to_string().into();
    m["refundType"] = "INTENTS".into();
    m["amount"] = amount.to_string().into();
    m["amountIn"] = amount.to_string().into();
    m["depositAddress"] = deposit.into();
    m["timestamp"] = iso(now_ns).into();
    m["deadline"] = iso(now_ns + 72 * HOUR_NS).into();
    m
}

fn swap_quote(
    ta: &AccountId,
    wrap: &AccountId,
    token_out: &AccountId,
    amount: u128,
    deposit: &str,
    now_ns: u64,
) -> Map<String, Value> {
    json!({
        "dry": false,
        "swapType": "EXACT_INPUT",
        "depositType": "INTENTS",
        "originAsset": format!("nep141:{wrap}"),
        "destinationAsset": format!("nep141:{token_out}"),
        "amount": amount.to_string(),
        "amountIn": amount.to_string(),
        "refundTo": ta,
        "refundType": "INTENTS",
        "recipient": ta,
        "recipientType": "INTENTS",
        "slippageTolerance": 100,
        "minAmountOut": (NEAR / 2 * 99 / 100).to_string(),
        "amountOut": (NEAR / 2).to_string(),
        "amountInUsd": "5.00",
        "amountOutUsd": "4.97",
        "deadline": iso(now_ns + HOUR_NS),
        "timestamp": iso(now_ns),
        "depositAddress": deposit,
        "depositMemo": null,
        "customRecipientMsg": null
    })
    .as_object()
    .unwrap()
    .clone()
}

fn events(r: &ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

fn receipt_burn_tgas(r: &ExecutionFinalResult, receiver: &AccountId) -> f64 {
    r.receipt_outcomes()
        .iter()
        .filter(|o| &o.executor_id == receiver)
        .map(|o| o.gas_burnt.as_gas() as f64 / 1e12)
        .fold(0.0, f64::max)
}

async fn install_intents_code(env: &Env, id: &str, code: &[u8]) -> anyhow::Result<Contract> {
    let c = install_code(&env.worker, id, code).await?;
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

async fn deploy_mock_ft(env: &Env, name: &str) -> anyhow::Result<Contract> {
    let ft = sub(&env.root, name, 20 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(ft.call("new").transact().await?)?;
    Ok(ft)
}

async fn fund_ft_intents(
    env: &Env,
    ft: &Contract,
    intents: &AccountId,
    receiver: &AccountId,
    amount: u128,
) -> anyhow::Result<()> {
    for acc in [env.root.id(), intents] {
        ok(env
            .root
            .call(ft.id(), "storage_deposit")
            .args_json(json!({"account_id": acc}))
            .deposit(NearToken::from_millinear(125))
            .transact()
            .await?)?;
    }
    ok(ft
        .call("mint")
        .args_json(json!({"account_id": env.root.id(), "amount": amount.to_string()}))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(ft.id(), "ft_transfer_call")
        .args_json(json!({
            "receiver_id": intents,
            "amount": amount.to_string(),
            "msg": receiver.to_string(),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    Ok(())
}

async fn mt_balance(
    env: &Env,
    intents: &AccountId,
    account_id: &str,
    token_id: &str,
) -> anyhow::Result<u128> {
    let v: String = env
        .worker
        .view(intents, "mt_balance_of")
        .args_json(json!({"account_id": account_id, "token_id": token_id}))
        .await?
        .json()?;
    Ok(v.parse()?)
}

async fn exec_convert(
    env: &Env,
    u: &User,
    token_id: &str,
    amount: u128,
    (quote, sig): (&str, &str),
    cid: &str,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    let ops = json!([{
        "IntentsConvert": {
            "token_id": token_id,
            "amount": amount.to_string(),
            "signed_quote": quote,
            "signature": sig,
        }
    }]);
    Ok(u.device
        .call(&u.account, "execute")
        .args_json(json!({
            "ops": ops,
            "client_order_id": cid,
            "expires_at_ns": exp.to_string(),
            "max_in_yocto": "0",
        }))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

/// C-1 end-to-end against pinned intents.near v0.4.2 + Rule 8 gas check + replay, key rotation,
/// mismatch, failed mt_transfer, low gas (`E_GAS` before any write), and RESERVE-only account.
#[tokio::test]
async fn c1_intents_convert_and_rule8_gas_v042() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let v042 = std::fs::read(format!("{}/fixtures/intents/intents.near.wasm", env!("CARGO_MANIFEST_DIR")))?;
    let intents = install_intents_code(&env, "intents.near", &v042).await?;
    let u = env.user("cv1", 5 * NEAR, (100 * NEAR, 100 * NEAR)).await?;
    let omft = deploy_mock_ft(&env, "omft").await?;
    let tid = format!("nep141:{}", omft.id());
    let sk = test_key(7);
    let sk_new = test_key(9);

    ok(u.owner
        .call(&u.account, "owner_set_oneclick_config")
        .args_json(json!({
            "keys": [MANAGER, pk_str(&sk)],
            "max_slippage_bps": 100,
            "intents": intents.id(),
            "max_loss_bps": 150,
        }))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;

    // New account has NO storage on omft (Row 40) and holds 1_000_000 in intents.near.
    fund_ft_intents(&env, &omft, intents.id(), &u.account, 1_000_000).await?;

    let floor = convert_floor_tgas();
    assert!(floor <= 45, "Rule 8 floor {floor} exceeds 45 TGas");

    // Row 34: floor - 1 TGas fails E_GAS before writing withdraw_day or used_quotes.
    let now = env.now_ns().await?;
    let q1 = convert_quote(&u.account, &tid, env.wrap.id(), 1_000_000, &addr(1), now);
    let s1 = stable(&q1);
    let sig1 = sign(&sk, &s1);
    let r_low = exec_convert(&env, &u, &tid, 1_000_000, (&s1, &sig1), "cv-low", floor - 1).await?;
    fails_with(&r_low, "E_GAS");
    let day_before: Value = env.worker.view(&u.account, "get_withdraw_day").await?.json()?;
    assert_eq!(day_before["spent_yocto"], json!("0"), "no window write on E_GAS");

    // Row 1 & Row 40: same quote succeeds at exact floor (<= 45 TGas).
    let r1 = exec_convert(&env, &u, &tid, 1_000_000, (&s1, &sig1), "cv-ok1", floor).await?;
    assert!(r1.is_success() && r1.receipt_failures().is_empty(), "{:?}", r1.failures());
    assert_eq!(mt_balance(&env, intents.id(), u.account.as_str(), &tid).await?, 0);
    assert_eq!(mt_balance(&env, intents.id(), &addr(1), &tid).await?, 1_000_000);
    let evs = events(&r1, "intents_convert");
    assert_eq!(evs.len(), 1, "{:?}", r1.logs());
    assert_eq!(evs[0]["client_order_id"], json!("cv-ok1"));
    assert_eq!(evs[0]["token_id"], json!(tid));
    assert_eq!(evs[0]["amount"], json!("1000000"));
    assert_eq!(evs[0]["deposit_address"], json!(addr(1)));

    let mt_burn = receipt_burn_tgas(&r1, intents.id());
    let ta_burn = r1.receipt_outcomes().first().map_or(0.0, |o| o.gas_burnt.as_gas() as f64 / 1e12);
    println!("Rule8 v0.4.2 convert: floor={floor} TGas, ta_burn={ta_burn:.3} TGas, mt_transfer_burn={mt_burn:.3} TGas");
    assert!(mt_burn <= 6.0, "Rule 8 stop: v0.4.2 mt_transfer burn {mt_burn:.3} > 6 TGas");
    assert!(ta_burn <= 14.0, "Rule 8 stop: TA receipt burn {ta_burn:.3} > 14 TGas");

    let day_after: Value = env.worker.view(&u.account, "get_withdraw_day").await?.json()?;
    let expected_min_out: u128 = q1["minAmountOut"].as_str().unwrap().parse().unwrap();
    let expected_gas_cost = u128::from(floor) * 1_000_000_000_000 * GAS_PRICE_BOUND;
    assert_eq!(day_after["spent_yocto"], json!((expected_min_out + expected_gas_cost).to_string()));

    // Row 25: replay same quote -> E_QUOTE_REPLAY
    let r_rep = exec_convert(&env, &u, &tid, 1_000_000, (&s1, &sig1), "cv-rep", floor).await?;
    fails_with(&r_rep, "E_QUOTE_REPLAY");

    // Row 22 & Row 23: unlisted rotated key -> E_QUOTE_SIG; after listing -> lands.
    fund_ft_intents(&env, &omft, intents.id(), &u.account, 500_000).await?;
    let q2 = convert_quote(&u.account, &tid, env.wrap.id(), 500_000, &addr(2), env.now_ns().await?);
    let s2 = stable(&q2);
    let sig2_new = sign(&sk_new, &s2);
    fails_with(
        &exec_convert(&env, &u, &tid, 500_000, (&s2, &sig2_new), "cv-rot0", floor).await?,
        "E_QUOTE_SIG",
    );
    let mut bad_sig = sig2_new.clone();
    bad_sig.pop();
    bad_sig.push(if sig2_new.ends_with('a') { 'b' } else { 'a' });
    fails_with(
        &exec_convert(&env, &u, &tid, 500_000, (&s2, &bad_sig), "cv-badsig", floor).await?,
        "E_QUOTE_SIG",
    );
    ok(u.owner
        .call(&u.account, "owner_set_oneclick_config")
        .args_json(json!({
            "keys": [pk_str(&sk), pk_str(&sk_new)],
            "max_slippage_bps": 100,
            "intents": intents.id(),
            "max_loss_bps": 150,
        }))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    ok(exec_convert(&env, &u, &tid, 500_000, (&s2, &sig2_new), "cv-rot1", floor).await?)?;
    assert_eq!(mt_balance(&env, intents.id(), &addr(2), &tid).await?, 500_000);

    // Row 15/16/17: wrong recipient, wrong recipientType, wrong refundType, wrong destinationAsset
    let now = env.now_ns().await?;
    for (i, mut m) in [
        {
            let mut q = convert_quote(&u.account, &tid, env.wrap.id(), 100, &addr(10), now);
            q["recipient"] = json!("stranger.near");
            q
        },
        {
            let mut q = convert_quote(&u.account, &tid, env.wrap.id(), 100, &addr(11), now);
            q["recipientType"] = json!("INTENTS");
            q
        },
        {
            let mut q = convert_quote(&u.account, &tid, env.wrap.id(), 100, &addr(12), now);
            q["refundType"] = json!("ORIGIN_CHAIN");
            q
        },
        {
            let mut q = convert_quote(&u.account, &tid, env.wrap.id(), 100, &addr(13), now);
            q["destinationAsset"] = json!(tid);
            q
        },
    ]
    .into_iter()
    .enumerate()
    {
        m["amount"] = json!("100");
        let s = stable(&m);
        let sig = sign(&sk, &s);
        fails_with(
            &exec_convert(&env, &u, &tid, 100, (&s, &sig), &format!("cv-mm-{i}"), floor).await?,
            "E_QUOTE_MISMATCH",
        );
    }

    // Row 9 & 31: over balance -> execute succeeds, mt_transfer fails, nothing moves, replay refused, fresh retry lands.
    fund_ft_intents(&env, &omft, intents.id(), &u.account, 400_000).await?;
    let q_over = convert_quote(&u.account, &tid, env.wrap.id(), 999_999, &addr(20), env.now_ns().await?);
    let s_over = stable(&q_over);
    let sig_over = sign(&sk, &s_over);
    let r_over = exec_convert(&env, &u, &tid, 999_999, (&s_over, &sig_over), "cv-over", floor).await?;
    assert!(!r_over.receipt_failures().is_empty(), "mt_transfer must fail when over balance");
    assert_eq!(mt_balance(&env, intents.id(), u.account.as_str(), &tid).await?, 400_000);
    assert_eq!(mt_balance(&env, intents.id(), &addr(20), &tid).await?, 0);
    fails_with(
        &exec_convert(&env, &u, &tid, 999_999, (&s_over, &sig_over), "cv-over-rep", floor).await?,
        "E_QUOTE_REPLAY",
    );
    let q_retry = convert_quote(&u.account, &tid, env.wrap.id(), 400_000, &addr(21), env.now_ns().await?);
    let s_retry = stable(&q_retry);
    let sig_retry = sign(&sk, &s_retry);
    ok(exec_convert(&env, &u, &tid, 400_000, (&s_retry, &sig_retry), "cv-retry", floor).await?)?;
    assert_eq!(mt_balance(&env, intents.id(), &addr(21), &tid).await?, 400_000);

    // Row 33: RESERVE-only account (liquid balance down to RESERVE) still lands at <= 45 TGas!
    let info = env.worker.view_account(&u.account).await?;
    let byte_cost = 10_000_000_000_000_000_000u128; // 1e19 yocto/byte
    let locked = u128::from(info.storage_usage) * byte_cost;
    let liquid = info.balance.as_yoctonear().saturating_sub(locked);
    let drain = liquid.saturating_sub(RESERVE); // pure RESERVE-only: after 45 TGas prepaid, liquid drops below RESERVE
    if drain > 0 {
        ok(u.owner
            .call(&u.account, "owner_withdraw")
            .args_json(json!({"token": null, "amount": drain.to_string(), "to": u.owner.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
            .await?)?;
    }
    fund_ft_intents(&env, &omft, intents.id(), &u.account, 100_000).await?;
    let q_res = convert_quote(&u.account, &tid, env.wrap.id(), 100_000, &addr(22), env.now_ns().await?);
    let s_res = stable(&q_res);
    let sig_res = sign(&sk, &s_res);
    let r_res = exec_convert(&env, &u, &tid, 100_000, (&s_res, &sig_res), "cv-res", floor).await?;
    assert!(r_res.is_success() && r_res.receipt_failures().is_empty(), "{:?}", r_res.failures());
    assert_eq!(mt_balance(&env, intents.id(), &addr(22), &tid).await?, 100_000);
    Ok(())
}

/// Row 2 (nep245 via second intents instance), Row 27 (E_Q_BUSY for live route on nep141, allowed for nep245),
/// and Row 37 (1.6.0 wasm rejects IntentsConvert without moving funds).
#[tokio::test]
async fn c1_nep245_held_route_and_160_compat() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let v042 = std::fs::read(format!("{}/fixtures/intents/intents.near.wasm", env!("CARGO_MANIFEST_DIR")))?;
    let intents = install_intents_code(&env, "intents.near", &v042).await?;
    let mt = install_intents_code(&env, &format!("mt.{}", env.root.id()), &v042).await?;
    let u = env.user("cv2", 5 * NEAR, (100 * NEAR, 100 * NEAR)).await?;
    let omft = deploy_mock_ft(&env, "omft").await?;
    let sk = test_key(7);
    ok(u.owner
        .call(&u.account, "owner_set_oneclick_config")
        .args_json(json!({
            "keys": [MANAGER, pk_str(&sk)],
            "max_slippage_bps": 100,
            "intents": intents.id(),
            "max_loss_bps": 150,
        }))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;

    // Deposit nep245:<mt>:nep141:wrap.near into `intents` for `u.account`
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
        .args_json(json!({}))
        .deposit(NearToken::from_near(2))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": mt.id(), "amount": "900000", "msg": env.root.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let inner_tid = format!("nep141:{}", env.wrap.id());
    ok(env
        .root
        .call(mt.id(), "mt_transfer_call")
        .args_json(json!({
            "receiver_id": intents.id(),
            "token_id": inner_tid,
            "amount": "900000",
            "approval": null,
            "memo": null,
            "msg": u.account.to_string(),
        }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(120))
        .transact()
        .await?)?;
    let nep245_tid = format!("nep245:{}:{inner_tid}", mt.id());
    assert_eq!(mt_balance(&env, intents.id(), u.account.as_str(), &nep245_tid).await?, 900_000);

    // Row 27: fund a live IntentsSwap route reserving `omft`.
    ok(env
        .root
        .call(omft.id(), "storage_deposit")
        .args_json(json!({"account_id": &u.account}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    fund_ft_intents(&env, &omft, intents.id(), &u.account, 500_000).await?;
    let now = env.now_ns().await?;
    let qs = swap_quote(&u.account, env.wrap.id(), omft.id(), NEAR / 2, &addr(30), now);
    let ss = stable(&qs);
    let sig_s = sign(&sk, &ss);
    let swap_ops = json!([
        {"NearDeposit": {"amount": (NEAR / 2).to_string()}},
        {"IntentsSwap": {
            "signed_quote": ss,
            "signature": sig_s,
            "q": omft.id(),
            "cont": {"token_out": env.fees.id(), "dexes": [env.rhea.id()], "min_final": "1"},
            "cont_deadline_ns": (now + 600_000_000_000u64).to_string(),
        }}
    ]);
    ok(env.exec(&u.device, &u.account, swap_ops, "cv-route-hold", 2 * NEAR).await?)?;

    // nep141:<omft> is refused E_Q_BUSY while route is Funded; nep245:... STILL succeeds!
    let floor = convert_floor_tgas();
    let omft_tid = format!("nep141:{}", omft.id());
    let q_busy = convert_quote(&u.account, &omft_tid, env.wrap.id(), 500_000, &addr(31), env.now_ns().await?);
    let s_busy = stable(&q_busy);
    fails_with(
        &exec_convert(&env, &u, &omft_tid, 500_000, (&s_busy, &sign(&sk, &s_busy)), "cv-busy", floor).await?,
        "E_Q_BUSY",
    );

    // Row 2: nep245 succeeds even with omft route live
    let q_245 =
        convert_quote(&u.account, &nep245_tid, env.wrap.id(), 900_000, &addr(32), env.now_ns().await?);
    let s_245 = stable(&q_245);
    let r_245 =
        exec_convert(&env, &u, &nep245_tid, 900_000, (&s_245, &sign(&sk, &s_245)), "cv-245", floor).await?;
    assert!(r_245.is_success() && r_245.receipt_failures().is_empty(), "{:?}", r_245.failures());
    assert_eq!(mt_balance(&env, intents.id(), u.account.as_str(), &nep245_tid).await?, 0);
    assert_eq!(mt_balance(&env, intents.id(), &addr(32), &nep245_tid).await?, 900_000);

    // Row 37: 1.6.0 contract rejects IntentsConvert as unknown variant, nothing moves.
    let env160 = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let intents160 = install_intents_code(&env160, "intents.near", &v042).await?;
    let u160 = env160.user("old160", 5 * NEAR, (100 * NEAR, 100 * NEAR)).await?;
    let omft160 = deploy_mock_ft(&env160, "omft").await?;
    fund_ft_intents(&env160, &omft160, intents160.id(), &u160.account, 100_000).await?;
    let tid160 = format!("nep141:{}", omft160.id());
    let q160 =
        convert_quote(&u160.account, &tid160, env160.wrap.id(), 100_000, &addr(33), env160.now_ns().await?);
    let s160 = stable(&q160);
    let r160 =
        exec_convert(&env160, &u160, &tid160, 100_000, (&s160, &sign(&sk, &s160)), "cv-160", 45).await?;
    assert!(!r160.is_success(), "1.6.0 must reject IntentsConvert");
    let err160 = format!("{:?}", r160.failures());
    assert!(
        err160.contains("unknown variant")
            || err160.contains("IntentsConvert")
            || err160.contains("Deserialize"),
        "unexpected 1.6.0 error: {err160}"
    );
    assert_eq!(mt_balance(&env160, intents160.id(), u160.account.as_str(), &tid160).await?, 100_000);
    Ok(())
}

/// Rule 8 measurement on BOTH 2.0 MB padded TA AND mainnet intents.near v0.4.5.
#[tokio::test]
async fn c1_rule8_gas_2mb_and_v045() -> anyhow::Result<()> {
    let ta_2mb = padded(out("trading_account"), 2_000_000);
    let env = Env::new_with(Some(ta_2mb), None).await?;
    let v045 = mainnet_code("intents.near").await?;
    let intents = install_intents_code(&env, "intents.near", &v045).await?;
    let u = env.user("cv45", 5 * NEAR, (100 * NEAR, 100 * NEAR)).await?;
    let omft = deploy_mock_ft(&env, "omft").await?;
    let tid = format!("nep141:{}", omft.id());
    let sk = test_key(7);
    ok(u.owner
        .call(&u.account, "owner_set_oneclick_config")
        .args_json(json!({
            "keys": [MANAGER, pk_str(&sk)],
            "max_slippage_bps": 100,
            "intents": intents.id(),
            "max_loss_bps": 150,
        }))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    fund_ft_intents(&env, &omft, intents.id(), &u.account, 1_000_000).await?;

    let floor = convert_floor_tgas();
    assert!(floor <= 45, "Rule 8 floor {floor} exceeds 45 TGas");
    let now = env.now_ns().await?;
    let q = convert_quote(&u.account, &tid, env.wrap.id(), 1_000_000, &addr(40), now);
    let s = stable(&q);
    let sig = sign(&sk, &s);
    let r = exec_convert(&env, &u, &tid, 1_000_000, (&s, &sig), "cv-v045", floor).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?}", r.failures());
    assert_eq!(mt_balance(&env, intents.id(), &addr(40), &tid).await?, 1_000_000);

    let mt_burn = receipt_burn_tgas(&r, intents.id());
    let ta_burn = r.receipt_outcomes().first().map_or(0.0, |o| o.gas_burnt.as_gas() as f64 / 1e12);
    println!(
        "Rule8 v0.4.5 + 2MB TA convert: floor={floor} TGas, ta_burn={ta_burn:.3} TGas, mt_transfer_burn={mt_burn:.3} TGas"
    );
    assert!(mt_burn <= 6.0, "Rule 8 stop: v0.4.5 mt_transfer burn {mt_burn:.3} > 6 TGas");
    assert!(ta_burn <= 14.0, "Rule 8 stop: 2MB TA receipt burn {ta_burn:.3} > 14 TGas");
    Ok(())
}

/// C-2 pull registers first (owner doors): unregistered mock_ft (C2-1), already-registered refund (C2-2),
/// broken/missing storage_deposit refunds & keeps funds in intents (C2-4), low liquid fallback (C2-5),
/// signed OwnerOp::WithdrawFromIntents at 15 + 68 = 83 TGas (C2-8).
#[tokio::test]
async fn c2_owner_pull_registers_first() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let v042 = std::fs::read(format!("{}/fixtures/intents/intents.near.wasm", env!("CARGO_MANIFEST_DIR")))?;
    let intents = install_intents_code(&env, "intents.near", &v042).await?;
    let u = env.user("c2u", 5 * NEAR, (100 * NEAR, 100 * NEAR)).await?;
    let ft1 = deploy_mock_ft(&env, "c2ft1").await?;
    let ft2 = deploy_mock_ft(&env, "c2ft2").await?;
    let ft_bad = deploy_mock_ft(&env, "c2bad").await?;

    // C2-1: Unregistered mock_ft -> owner_withdraw_from_intents registers first, then pulls!
    let sb_before: Value = env
        .worker
        .view(ft1.id(), "storage_balance_of")
        .args_json(json!({"account_id": &u.account}))
        .await?
        .json()?;
    assert!(sb_before.is_null(), "must start unregistered");
    fund_ft_intents(&env, &ft1, intents.id(), &u.account, 50_000).await?;
    let r1 = u
        .owner
        .call(&u.account, "owner_withdraw_from_intents")
        .args_json(json!({"token": ft1.id(), "amount": "50000"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(90))
        .transact()
        .await?;
    assert!(r1.is_success() && r1.receipt_failures().is_empty(), "{:?}", r1.failures());
    assert_eq!(env.ft_balance(ft1.id(), &u.account).await?, 50_000);
    assert_eq!(mt_balance(&env, intents.id(), u.account.as_str(), &format!("nep141:{}", ft1.id())).await?, 0);

    // C2-2: Already registered -> registration_only refunds full 0.0125 N and pull still lands!
    fund_ft_intents(&env, &ft1, intents.id(), &u.account, 25_000).await?;
    let ta_bal_before = env.near_balance(&u.account).await?;
    let r2 = u
        .owner
        .call(&u.account, "owner_withdraw_from_intents")
        .args_json(json!({"token": ft1.id(), "amount": "25000"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(90))
        .transact()
        .await?;
    assert!(r2.is_success() && r2.receipt_failures().is_empty(), "{:?}", r2.failures());
    assert_eq!(env.ft_balance(ft1.id(), &u.account).await?, 75_000);
    let ta_bal_after = env.near_balance(&u.account).await?;
    // Full MAX_STORAGE_DEPOSIT refunded (no 0.00125 N lost on second registration; balance drops < 0.005 N for gas only)
    assert!(
        ta_bal_before.saturating_sub(ta_bal_after) < MAX_STORAGE_DEPOSIT / 2,
        "registration_only did not refund full deposit: lost {}",
        ta_bal_before.saturating_sub(ta_bal_after)
    );

    // C2-4: Token without storage_deposit -> registration fails & refunds 0.0125 N; ft_withdraw runs & refunds into intents.
    fund_ft_intents(&env, &ft_bad, intents.id(), &u.account, 40_000).await?;
    ft_bad.as_account().deploy(&out("global_deployer")).await?.into_result()?;
    let bad_before = env.near_balance(&u.account).await?;
    let r_bad = u
        .owner
        .call(&u.account, "owner_withdraw_from_intents")
        .args_json(json!({"token": ft_bad.id(), "amount": "40000"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(90))
        .transact()
        .await?;
    assert!(r_bad.is_success(), "outer tx succeeds");
    // Both failed storage_deposit and failed ft_transfer ran, refunded 0.0125 N + kept 40_000 in intents!
    assert!(
        r_bad.receipt_outcomes().iter().any(|o| &o.executor_id == intents.id()),
        "ft_withdraw must still run via .then when storage_deposit fails"
    );
    assert_eq!(
        mt_balance(&env, intents.id(), u.account.as_str(), &format!("nep141:{}", ft_bad.id())).await?,
        40_000
    );
    let bad_after = env.near_balance(&u.account).await?;
    assert!(
        bad_before.saturating_sub(bad_after) < MAX_STORAGE_DEPOSIT / 2,
        "failed storage_deposit did not refund 0.0125 N"
    );

    // C2-8: Signed OwnerOp::WithdrawFromIntents on unregistered ft2 at exact 15 + 68 = 83 TGas!
    let s = Signer::ed25519("c2-signed");
    let ta_s = deploy_signed_ta(&env, &s).await?;
    fund_ft_intents(&env, &ft2, intents.id(), &ta_s, 33_000).await?;
    let v: Value = env.worker.view(&ta_s, "get_owner_auth").await?.json()?;
    let salt_hex = v["salt"].as_str().unwrap();
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&salt_hex[2 * i..2 * i + 2], 16).unwrap());
    let dl = (env.now_ns().await? + 600_000_000_000) / 1_000_000 * 1_000_000;
    let ops = json!([{"op": "withdraw_from_intents", "token": ft2.id(), "amount": "33000"}]);
    let mp = s.sign_ops(
        Standard::RawEd25519,
        &BodySpec {
            signer_id: s.owner_id(),
            verifying_contract: ta_s.to_string(),
            deadline_ns: dl,
            nonce: owner_auth::versioned_nonce(salt, dl, [1u8; 15]),
            items_json: ops.to_string(),
        },
    );
    let relayer = sub(&env.root, "c2relayer", 10 * NEAR).await?;
    let r_signed = relayer
        .call(&ta_s, "owner_signed")
        .args_json(json!({"signed": mp}))
        .gas(Gas::from_tgas(15 + 68))
        .transact()
        .await?;
    assert!(r_signed.is_success() && r_signed.receipt_failures().is_empty(), "{:?}", r_signed.failures());
    assert_eq!(env.ft_balance(ft2.id(), &ta_s).await?, 33_000);
    assert_eq!(mt_balance(&env, intents.id(), ta_s.as_str(), &format!("nep141:{}", ft2.id())).await?, 0);
    Ok(())
}

async fn deploy_signed_ta(env: &Env, s: &Signer) -> anyhow::Result<AccountId> {
    ok(env.root.transfer_near(env.factory.id(), NearToken::from_near(35)).await?)?;
    let acc = env
        .factory
        .as_account()
        .create_subaccount("c2signedta")
        .initial_balance(NearToken::from_near(30))
        .transact()
        .await?
        .into_result()?;
    let c = deploy_code(&acc, &out("trading_account")).await?;
    ok(c.call("init")
        .args_json(json!({
            "owner": s.owner_id(),
            "fee_config": {"fee_bps": 100, "fee_recipient": env.fees.id()},
            "caps": caps_json((100 * NEAR, 100 * NEAR)),
            "dex_allowlist": [{"id": env.rhea.id(), "kind": "RheaClassic"}],
            "wrap": env.wrap.id(),
            "automation": null,
            "owner_auth": {"kind": serde_json::to_value(s.kind())?, "home": "Near"},
        }))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    Ok(c.id().clone())
}
