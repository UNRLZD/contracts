//! TA 1.7.0 WP4 on a real chain (plan §4 WP4, §5.4; docs/money-flows/owner-call.md): the owner escape call
//! through the predecessor door (one detached call: what the receiver keeps, refunds, a missing receiver, a
//! panicking method, a receiver calling back into the account, the factory as receiver), the role matrix of the
//! new owner methods (`owner_call`, `owner_add_auth_key`, `owner_remove_auth_key`: owner, device key, relayer
//! key, stranger, the factory, NEP-366 delegates by the owner and by a device key) and A-14's off-curve auth key
//! refused at the argument. The signed-door rows (every standard, the nonce of a refused call, X-04's Named
//! owner, A-12, A-14's proof by use) are in ta_owner_signed.rs. RED on the parent and on 1.6.0: the methods are
//! new (MethodNotFound), the off-curve key is accepted.
//!   NT_ACCOUNT_WASM=<parent or 1.6.0 wasm> cargo test --test v170_owner
use base64::Engine;
use integration_tests::*;
use near_primitives::action::delegate::{DelegateAction, NonDelegateAction, SignedDelegateAction};
use near_primitives::action::{Action, FunctionCallAction};
use near_primitives::transaction::{SignedTransaction, Transaction, TransactionV0};
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};

async fn rpc(env: &Env, method: &str, params: Value) -> anyhow::Result<Value> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let r: Value =
        reqwest::Client::new().post(env.worker.rpc_addr()).json(&body).send().await?.json().await?;
    if let Some(e) = r.get("error") {
        anyhow::bail!("{method}: {e}");
    }
    Ok(r["result"].clone())
}

/// The account's NEAR balance (amount, not counting storage stake) as the chain reports it.
async fn amount(env: &Env, id: &AccountId) -> anyhow::Result<u128> {
    let v = rpc(env, "query", json!({"request_type": "view_account", "finality": "final", "account_id": id}))
        .await?;
    Ok(v["amount"].as_str().unwrap().parse()?)
}

/// A contract's reward for the gas its own receipts burn (30%) stays far under this in these tests.
const REWARD: u128 = NEAR / 1_000;

/// The account's NEAR is back to `a0`: not below it, and above it by at most its own receipts' reward.
async fn back(env: &Env, ta: &AccountId, a0: u128) -> anyhow::Result<bool> {
    let now = amount(env, ta).await?;
    if !(now >= a0 && now < a0 + REWARD) {
        println!("back: {ta} amount {now}, was {a0} (delta {})", now as i128 - a0 as i128);
    }
    Ok(now >= a0 && now < a0 + REWARD)
}

async fn owner_call(
    u: &User,
    receiver: &str,
    method: &str,
    args: &Value,
    deposit: u128,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, "owner_call")
        .args_json(json!({"receiver": receiver, "method": method, "args": args.to_string(),
            "deposit": deposit.to_string(), "gas": (tgas * TGAS).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas + 30))
        .transact()
        .await?)
}

fn logs_have(r: &ExecutionFinalResult, needle: &str) -> bool {
    r.logs().iter().any(|l| l.contains(needle))
}

/// Every receipt's failure text of a tx (a detached call's failure doesn't fail the tx).
fn failures(r: &ExecutionFinalResult) -> Vec<String> {
    r.receipt_failures().iter().map(|f| format!("{f:?}")).collect()
}

/// Lets the detached receipts and their refunds land.
async fn settle(env: &Env) -> anyhow::Result<()> {
    env.worker.fast_forward(4).await?;
    Ok(())
}

async fn mock_venue(env: &Env, name: &str) -> anyhow::Result<Contract> {
    let acc = env
        .root
        .create_subaccount(name)
        .initial_balance(NearToken::from_near(10))
        .transact()
        .await?
        .into_result()?;
    let c = acc.deploy(&out("mock_venue")).await?.into_result()?;
    ok(c.call("new").transact().await?)?;
    Ok(c)
}

/// owner-call.md rows 1, 25-30 and 40: the call runs from the account with the owner's deposit and gas, as one
/// detached receipt (the tx succeeds whatever the receiver does); the account's NEAR moves only by what the
/// receiver keeps; nothing the receiver does gains it any power over the account.
#[tokio::test]
async fn wp4_owner_call_predecessor_door() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("oc", 6 * NEAR, (NEAR, 2 * NEAR)).await?;
    let ta = u.account.clone();
    let bob = sub(&env.root, "bob", NEAR).await?;

    // rows 1, 27, 28, 40: a NEP-145 storage_deposit (the shape a venue's storage top-up has) for bob, with more
    // than the minimum: the receiver keeps the minimum and sends the rest back to the account
    let reg: Option<Value> = env
        .worker
        .view(env.wrap.id(), "storage_balance_of")
        .args_json(json!({"account_id": bob.id()}))
        .await?
        .json()?;
    assert!(reg.is_none());
    let a0 = amount(&env, &ta).await?;
    let r = owner_call(
        &u,
        env.wrap.id().as_str(),
        "storage_deposit",
        &json!({"account_id": bob.id(), "registration_only": true}),
        NEAR / 100,
        10,
    )
    .await?;
    assert!(r.is_success(), "{:?}", failures(&r));
    let ev = format!(
        r#""event":"owner_call","data":{{"receiver":"{}","method":"storage_deposit","deposit":"{}","gas":"{}","args_sha256":""#,
        env.wrap.id(),
        NEAR / 100,
        10 * TGAS
    );
    assert!(logs_have(&r, &ev), "{:?}", r.logs());
    settle(&env).await?;
    let reg: Value = env
        .worker
        .view(env.wrap.id(), "storage_balance_of")
        .args_json(json!({"account_id": bob.id()}))
        .await?
        .json()?;
    let min: Value = env.worker.view(env.wrap.id(), "storage_balance_bounds").await?.json()?;
    let min: u128 = min["min"].as_str().unwrap().parse()?;
    assert_eq!(reg["total"], json!(min.to_string()), "bob registered");
    // the account's own receipt earns its contract reward (30% of its burnt gas, under 0.001 N): the drop is the
    // minimum less that, never the 0.01 N sent
    let paid = a0 - amount(&env, &ta).await?;
    assert!(paid <= min && paid + REWARD > min, "the account paid what the receiver kept: {paid} vs {min}");

    // row 25: a receiver that doesn't exist: the receipt fails, the deposit comes back
    let a0 = amount(&env, &ta).await?;
    let r = owner_call(&u, "nobody-here.test.near", "claim", &json!({}), NEAR / 10, 5).await?;
    assert!(r.is_success(), "the owner's tx succeeds: {:?}", failures(&r));
    settle(&env).await?;
    assert!(back(&env, &ta, a0).await?, "row 25: refunded, no gas from the account");

    // row 26: the receiver's method panics (MethodNotFound on a token): the deposit comes back, the burnt gas
    // was the owner's (the tx signer's), never the account's
    let a0 = amount(&env, &ta).await?;
    let r = owner_call(&u, env.meme.id().as_str(), "claim_airdrop", &json!({}), NEAR / 10, 5).await?;
    assert!(r.is_success());
    assert!(!failures(&r).is_empty(), "the call failed in its own receipt");
    settle(&env).await?;
    assert!(back(&env, &ta, a0).await?, "row 26: refunded");

    // row 30: the factory as receiver: blocked at the TA's own owner_call door (UNR-D-02: E_BAD_OP)
    let before: Value = env.factory.view("get_approved_code_hashes").args_json(json!({})).await?.json()?;
    let a0 = amount(&env, &ta).await?;
    let r = owner_call(
        &u,
        env.factory.id().as_str(),
        "set_code_hash",
        &json!({"code_hash": "3ya9mmnX9uNJ6NcJKWHMS1pv2Dnv8jEXCMLuTxCpCz1V", "signed_code": true}),
        1,
        10,
    )
    .await?;
    fails_with(&r, "E_BAD_OP");
    let after: Value = env.factory.view("get_approved_code_hashes").args_json(json!({})).await?.json()?;
    assert_eq!(before, after);
    assert!(back(&env, &ta, a0).await?, "row 30: refused at door");

    // row 29: a receiver that calls back into the account: a venue whose `buy` sends its token by
    // ft_transfer_call to the account. ft_on_transfer keeps it (a gift, plan A-06) and nothing else runs; a
    // private callback called by the receiver (or anyone) is refused.
    let v = mock_venue(&env, "cb").await?;
    ok(v.call("mint").args_json(json!({"account_id": v.id(), "amount": "1000"})).transact().await?)?;
    ok(v.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    ok(v.call("set")
        .args_json(json!({"mode": "call", "out": v.id(), "pay": "700", "unused": "0", "refund": "0"}))
        .transact()
        .await?)?;
    let r = owner_call(&u, v.id().as_str(), "buy", &json!({}), 0, 60).await?;
    assert!(r.is_success(), "{:?}", failures(&r));
    settle(&env).await?;
    assert_eq!(env.ft_balance(v.id(), &ta).await?, 700, "the token stays with the account");
    let r = v
        .as_account()
        .call(&ta, "on_code_installed")
        .args_json(json!({"code_hash": "3ya9mmnX9uNJ6NcJKWHMS1pv2Dnv8jEXCMLuTxCpCz1V"}))
        .transact()
        .await?;
    assert!(r.is_failure() && format!("{:?}", r.failures()).contains("private"), "{:?}", r.failures());
    // the account is still the owner's: its config unchanged and its owner door works
    assert_eq!(env.config(&ta).await?["owner"], json!(u.owner.id()));
    Ok(())
}

/// owner-call.md rows 15-16 and 22-24 on chain: refused in the owner's own receipt, before any promise (no
/// receipt follows, the account's NEAR unchanged).
#[tokio::test]
async fn wp4_owner_call_refusals_on_chain() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("ocr", 4 * NEAR, (NEAR, 2 * NEAR)).await?;
    let ta = u.account.clone();
    // the setup's own device txs (bought by the account) get their gas refunds a few blocks later:
    // let them land before the baseline (measured, WP0: +0.40 N after it otherwise)
    settle(&env).await?;
    let a0 = amount(&env, &ta).await?;
    for (receiver, method, deposit, tgas, code) in [
        (ta.as_str(), "migrate", 0, 5, "E_BAD_OP"),
        ("intents.near", "add_public_key", 0, 5, "E_BAD_OP"),
        (env.wrap.id().as_str(), "", 0, 5, "E_BAD_OP"),
        (env.wrap.id().as_str(), "near_deposit", 10 * NEAR, 5, "E_RESERVE"),
    ] {
        let r = owner_call(&u, receiver, method, &json!({}), deposit, tgas).await?;
        fails_with(&r, code);
        assert!(!logs_have(&r, "owner_call"));
        if receiver != ta.as_str() {
            assert!(
                !r.receipt_outcomes().iter().any(|o| o.executor_id.as_str() == receiver),
                "{receiver} {method}: a receipt reached the receiver after the refusal"
            );
        }
    }
    // gas above what the receipt can pass on (attached 30 TGas, asked 30)
    let r = u
        .owner
        .call(&ta, "owner_call")
        .args_json(json!({"receiver": env.wrap.id(), "method": "near_deposit", "args": "{}", "deposit": "1",
            "gas": (30 * TGAS).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?;
    fails_with(&r, "E_GAS");
    settle(&env).await?;
    // the refused calls moved nothing (the owner's wallet paid their gas)
    assert!(back(&env, &ta, a0).await?);
    Ok(())
}

// ------------------------------------------------------------------ the role matrix (plan §5.4)

#[allow(clippy::too_many_arguments)]
/// `method(args)` on `ta`, authorised by `key` of `sender` (an access key of that account) inside a NEP-366
/// Delegate action with `deposit`, in a transaction signed and paid by `outer` with its own key (tests/v149.rs).
async fn delegate(
    env: &Env,
    sender: &AccountId,
    key: &SecretKey,
    ta: &AccountId,
    outer: &Account,
    method: &str,
    args: Value,
    deposit: u128,
) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let key_view = |acc: String, pk: String| async move {
        rpc(env, "query", json!({"request_type": "view_access_key", "finality": "optimistic", "account_id": acc, "public_key": pk}))
            .await
    };
    let sender_p: near_primitives::types::AccountId = sender.as_str().parse()?;
    let ta_p: near_primitives::types::AccountId = ta.as_str().parse()?;
    let sk: near_crypto::SecretKey = key.to_string().parse()?;
    let nonce = key_view(sender.to_string(), sk.public_key().to_string()).await?["nonce"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("no access key"))?;
    let head = rpc(env, "block", json!({"finality": "final"})).await?;
    let height = head["header"]["height"].as_u64().unwrap();
    let block_hash: near_primitives::hash::CryptoHash =
        head["header"]["hash"].as_str().unwrap().parse().unwrap();
    let inner = Action::FunctionCall(Box::new(FunctionCallAction {
        method_name: method.into(),
        args: serde_json::to_vec(&args)?,
        gas: near_primitives::gas::Gas::from_gas(100 * TGAS),
        deposit: NearToken::from_yoctonear(deposit),
    }));
    let da = DelegateAction {
        sender_id: sender_p.clone(),
        receiver_id: ta_p.clone(),
        actions: vec![NonDelegateAction::try_from(inner).map_err(|_| anyhow::anyhow!("nested delegate"))?],
        nonce: nonce + 1,
        max_block_height: height + 100,
        public_key: sk.public_key(),
    };
    let sda =
        SignedDelegateAction::sign(&near_crypto::InMemorySigner::from_secret_key(sender_p.clone(), sk), da);
    let out_sk: near_crypto::SecretKey = outer.secret_key().to_string().parse()?;
    let out_id: near_primitives::types::AccountId = outer.id().as_str().parse()?;
    let out_nonce = key_view(outer.id().to_string(), out_sk.public_key().to_string()).await?["nonce"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("no outer key"))?;
    let tx = Transaction::V0(TransactionV0 {
        signer_id: out_id.clone(),
        public_key: out_sk.public_key(),
        nonce: out_nonce + 1,
        receiver_id: sender_p,
        block_hash,
        actions: vec![Action::Delegate(Box::new(sda))],
    });
    let (h, _) = tx.get_hash_and_size();
    let stx = SignedTransaction::new(
        near_crypto::InMemorySigner::from_secret_key(out_id, out_sk).sign(h.as_ref()),
        tx,
    );
    let b64 = base64::engine::general_purpose::STANDARD.encode(borsh::to_vec(&stx)?);
    let res = rpc(env, "send_tx", json!({"signed_tx_base64": b64, "wait_until": "FINAL"})).await?;
    let (mut logs, mut fails) = (vec![], vec![]);
    if res["status"].get("Failure").is_some() {
        fails.push(res["status"].to_string());
    }
    for ro in res["receipts_outcome"].as_array().unwrap() {
        for l in ro["outcome"]["logs"].as_array().unwrap() {
            logs.push(l.as_str().unwrap().to_string());
        }
        if ro["outcome"]["status"].get("Failure").is_some() {
            fails.push(ro["outcome"]["status"].to_string());
        }
    }
    Ok((logs, fails))
}

/// Plan §5.4, owner-call.md rows 8-14: each new owner method against every role. Only the owner (and the
/// owner's own NEP-366 delegate) gets through; a device or relayer key can't name the method (its access key
/// lists only DEVICE_METHODS / AUTOMATION_METHODS, unchanged); a stranger and the factory get `E_NOT_OWNER`; a
/// delegate signed by the account's device key never runs it.
#[tokio::test]
async fn wp4_new_owner_methods_role_matrix() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("orm", 4 * NEAR, (NEAR, 2 * NEAR)).await?;
    let ta = u.account.clone();
    let ak = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": ak.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    env.worker.fast_forward(3).await?;
    let relayer = Account::from_secret_key(ta.clone(), ak.clone(), &env.worker);
    let stranger = sub(&env.root, "mallory", 2 * NEAR).await?;
    let bk = owner_auth::testkit::Signer::p256("orm-bk").public_key().to_string();
    let calls: [(&str, Value); 3] = [
        (
            "owner_call",
            // 1 yocto: wrap.near's near_deposit refuses a zero deposit ("Requires positive attached
            // deposit"), which failed the owner's own run below on the receiver, not the door
            json!({"receiver": env.wrap.id(), "method": "near_deposit", "args": "{}", "deposit": "1",
            "gas": (5 * TGAS).to_string()}),
        ),
        ("owner_add_auth_key", json!({"public_key": bk})),
        ("owner_remove_auth_key", json!({"public_key": bk})),
    ];
    let auth = || async {
        let v: Value = env.worker.view(&ta, "get_owner_auth").await?.json()?;
        anyhow::Ok(v["auth_keys"].clone())
    };
    for (m, args) in calls.iter() {
        // device and relayer keys: the runtime refuses the method name
        for (who, acc) in [("device", &u.device), ("relayer", &relayer)] {
            let r = acc.call(&ta, m).args_json(args).gas(Gas::from_tgas(30)).transact().await;
            assert!(format!("{r:?}").contains("MethodNameMismatch"), "{m} by the {who} key: {r:?}");
        }
        // a stranger and the factory: E_NOT_OWNER
        for (who, acc) in [("stranger", &stranger), ("factory", env.factory.as_account())] {
            let r = acc
                .call(&ta, m)
                .args_json(args)
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(30))
                .transact()
                .await?;
            assert!(
                format!("{:?}", r.failures()).contains("E_NOT_OWNER"),
                "{m} by the {who}: {:?}",
                r.failures()
            );
        }
        // a delegate signed by the account's device key: never runs (inner predecessor = the account, and the
        // key can't name the method nor attach a deposit)
        let (logs, fails) = delegate(&env, &ta, &u.device_sk, &ta, &stranger, m, args.clone(), 1).await?;
        assert!(!fails.is_empty(), "{m}: device delegate ran");
        assert!(!logs.iter().any(|l| l.contains("owner_call") || l.contains("auth_key_")), "{m}: {logs:?}");
    }
    assert_eq!(auth().await?, json!([]), "nothing added by any role");
    // the owner's own delegate (its full-access key, 1 yocto, relayed by a stranger): runs, as the owner
    let owner_sk = u.owner.secret_key().clone();
    for (m, args) in calls.iter() {
        let (logs, fails) =
            delegate(&env, u.owner.id(), &owner_sk, &ta, &stranger, m, args.clone(), 1).await?;
        assert!(fails.is_empty(), "{m} by the owner's delegate: {fails:?}");
        let want = if *m == "owner_call" { "\"event\":\"owner_call\"" } else { "\"event\":\"auth_key_" };
        assert!(logs.iter().any(|l| l.contains(want)), "{m}: {logs:?}");
    }
    assert_eq!(auth().await?, json!([]), "added then removed by the owner");
    Ok(())
}

/// A-14 (UNR-C-11, owner-auth 1.1.0) where the key enters: an auth key that isn't a point of its curve is refused
/// as an argument (nothing stored); a real key is taken. RED on the parent and on 1.6.0 (1.6.0 refuses every
/// auth key of a Named owner, so the parent's red is the signed `add_auth_key` of ta_owner_signed.rs; here the
/// method itself is new).
#[tokio::test]
async fn wp4_a14_off_curve_auth_key_refused() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("oak", 3 * NEAR, (NEAR, 2 * NEAR)).await?;
    let mut y2 = [0u8; 32];
    y2[0] = 2;
    for bad in [
        format!("ed25519:{}", bs58::encode(y2).into_string()),
        format!("secp256k1:{}", bs58::encode([0u8; 64]).into_string()),
    ] {
        let r = u
            .owner
            .call(&u.account, "owner_add_auth_key")
            .args_json(json!({"public_key": bad}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(30))
            .transact()
            .await?;
        assert!(r.is_failure(), "{bad} accepted");
        assert!(!format!("{:?}", r.failures()).contains("MethodNotFound"), "{:?}", r.failures());
    }
    let v: Value = env.worker.view(&u.account, "get_owner_auth").await?.json()?;
    assert_eq!(v["auth_keys"], json!([]));
    let good = owner_auth::testkit::Signer::ed25519("oak-bk").public_key().to_string();
    ok(u.owner
        .call(&u.account, "owner_add_auth_key")
        .args_json(json!({"public_key": good}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let v: Value = env.worker.view(&u.account, "get_owner_auth").await?.json()?;
    assert_eq!(v["auth_keys"], json!([good]));
    assert_eq!(v["proven_keys"], Value::Null, "added, not yet proven (left out of the view while none is)");
    Ok(())
}
