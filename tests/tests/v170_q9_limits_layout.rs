//! queue-contract Q9 (docs/money-flows/automation-gas.md R1): retiring `max_gas_fund` in place moves no limit. The
//! row takes a real 1.6.0 account's state, puts it into a 1.6.0 account here, and hops it to 1.7.0.
//!
//! The state is the scripted canary `0fb5bdc4d3ee4230.trade.unrlzd.near` (not a user's account), read keyless
//! from mainnet with its access keys (tests/fixtures/q9-canary-160/: block, hash and RPC recorded there, ZAN
//! cross-checked). Its owner, the implicit account `fe66f97c…`, is created here with a key this test holds. The
//! factory derives the same `0fb5bdc4d3ee4230.` id from it, so the account here carries the canary's own id prefix.
//!
//! Every key is patched in byte for byte except `if`. A 1.6.0 `if` is a bare mainnet block height (upgrade.rs
//! K_IN_FLIGHT), long past on mainnet but in the future on this node, so `migrate` would refuse it (F3) for a reason
//! prod never has.
//!
//! After `owner_upgrade` to the 1.7.0 build:
//! - 1.6.0's config (owner, wrap, venues, fee, caps), relayer keys, orders, day and auto-upgrade read back unchanged;
//! - every limit in `get_limits` sits at its pinned index with its compiled default as its value, unrestricted;
//! - slot 9's retired name is not a settable item: the factory refuses it (E_RESTRICT_BODY) and so does the TA's
//!   `limit_index` (owner veto by identity: E_CONFIG_ITEM).
//!
//! The claim is that nothing moves, so this row cannot be red first. The parent build (3d860e1d5, slot 9 still
//! `max_gas_fund`) must pass it too, and it does by the slot-9 rule below:
//!
//!   cargo test --test v170_q9_limits_layout -- --nocapture                                  # this build
//!   NT_ACCOUNT_WASM=<parent TA> NT_FACTORY_WASM=<parent factory> cargo test --test v170_q9_limits_layout  # parent
use base64::Engine;
use integration_tests::*;
use near_workspaces::types::{
    AccessKey, AccessKeyPermission, FunctionCallPermission, Gas, KeyType, NearToken, SecretKey,
};
use near_workspaces::{Account, AccountId};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct Snapshot {
    account_id: String,
    block_height: u64,
    block_hash: String,
    access_keys: Vec<Key>,
    values: Vec<Kv>,
}

/// One access key as `view_access_key_list` gives it; the canary holds only function-call keys on itself.
#[derive(Deserialize)]
struct Key {
    public_key: String,
    access_key: KeyBody,
}

#[derive(Deserialize)]
struct KeyBody {
    nonce: u64,
    permission: Value,
}

#[derive(Deserialize)]
struct Kv {
    key: String,
    value: String,
}

const OFF: u128 = u32::MAX as u128;

/// name → index, with the compiled default, for the 14 slots Q9 does not touch. Every index is the same on the parent
/// (3d860e1d5 platform/model.rs LIMITS) and on this build.
const PINNED: [(usize, &str, u128); 14] = [
    (0, "max_open_orders", 256),
    (1, "retired_max_order_ttl_days", 0),
    (2, "max_trigger_meta", 512),
    (3, "max_listed_routes", 64),
    (4, "sweep_batch", 32),
    (5, "max_unproven_reopens", 5),
    (6, "order_fires_per_day", OFF),
    (7, "max_automation_allowance", NEAR),
    (8, "gas_key_nonces", 4),
    (10, "max_quote_deadline_h", 75),
    (11, "cont_noop_per_day", 200),
    (12, "side_deposits_per_target", 2),
    (13, "builder_max_fee", 1_000),
    (14, "max_builders", 10),
];

async fn views(env: &Env, ta: &AccountId) -> anyhow::Result<Vec<Value>> {
    let mut v = vec![];
    for m in ["get_relayer_keys", "get_orders", "get_day"] {
        v.push(env.worker.view(ta, m).await?.json::<Value>()?);
    }
    let a: Value = env.worker.view(ta, "get_auto_upgrade").await?.json()?;
    v.push(a["enabled"].clone());
    Ok(v)
}

async fn sorted_keys(env: &Env, id: &AccountId) -> anyhow::Result<Vec<String>> {
    let mut k: Vec<String> = env.access_keys(id).await?.iter().map(|x| x.to_string()).collect();
    k.sort();
    Ok(k)
}

async fn owner_call(
    owner: &Account,
    ta: &AccountId,
    method: &str,
    args: Value,
) -> anyhow::Result<Result<(), String>> {
    let r = owner
        .call(ta, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    Ok(if r.is_success() && r.receipt_failures().is_empty() { Ok(()) } else { Err(format!("{r:?}")) })
}

#[tokio::test]
async fn q9_a_real_160_state_keeps_every_limit_index() -> anyhow::Result<()> {
    let snap: Snapshot = serde_json::from_str(&std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/q9-canary-160/0fb5bdc4d3ee4230.trade.unrlzd.near.state.json"
    ))?)?;
    assert_eq!(snap.account_id, "0fb5bdc4d3ee4230.trade.unrlzd.near");
    println!("canary state at block {} ({}): {} keys", snap.block_height, snap.block_hash, snap.values.len());
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.decode(s).unwrap();
    let state: Vec<(Vec<u8>, Vec<u8>)> =
        snap.values.iter().map(|kv| (b64(&kv.key), b64(&kv.value))).collect();
    // STATE begins with the owner (borsh: u32 length, then the id)
    let st = &state.iter().find(|(k, _)| k.as_slice() == b"STATE").expect("STATE").1;
    let n = u32::from_le_bytes(st[..4].try_into()?) as usize;
    let owner_id: AccountId = std::str::from_utf8(&st[4..4 + n])?.parse()?;

    let var = |k: &str| std::env::var(k).ok().map(|p| std::fs::read(p).expect(k));
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), var("NT_FACTORY_WASM")).await?;
    let v170 = env.deploy_global(var("NT_ACCOUNT_WASM").unwrap_or_else(|| out("trading_account"))).await?;

    // the canary's owner, with a key held here; it creates its account through the factory (1.6.0 code)
    env.root.transfer_near(&owner_id, NearToken::from_near(40)).await?.into_result()?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    env.worker.patch(&owner_id).access_key(sk.public_key(), AccessKey::full_access()).transact().await?;
    let owner = Account::from_secret_key(owner_id.clone(), sk, &env.worker);
    let device = SecretKey::from_random(KeyType::ED25519);
    let r = owner
        .call(env.factory.id(), "create_account")
        .args_json(
            json!({"device_public_key": device.public_key(), "caps": caps_json((5 * NEAR, 50 * NEAR))}),
        )
        .deposit(NearToken::from_near(6))
        .gas(CREATE_GAS)
        .transact()
        .await?;
    env.created(r)?;
    let ta = env.account_for(&owner_id).await?;
    assert!(ta.as_str().starts_with("0fb5bdc4d3ee4230."), "the canary's id prefix: {ta}");

    for (k, v) in state.iter().filter(|(k, _)| k.as_slice() != b"if") {
        env.worker.patch_state(&ta, k, v).await?;
    }
    // its access keys too (receiver: the account's own id, as on mainnet)
    for k in &snap.access_keys {
        let fc = &k.access_key.permission["FunctionCall"];
        let allowance = fc["allowance"].as_str().map(|a| NearToken::from_yoctonear(a.parse().unwrap()));
        assert_eq!(fc["receiver_id"], snap.account_id, "{}", k.public_key);
        let key = AccessKey {
            nonce: k.access_key.nonce,
            permission: AccessKeyPermission::FunctionCall(FunctionCallPermission {
                allowance,
                receiver_id: ta.to_string(),
                method_names: serde_json::from_value(fc["method_names"].clone())?,
            }),
        };
        env.worker.patch(&ta).access_key(k.public_key.parse()?, key).transact().await?;
    }
    let here = env.worker.view_state(&ta).await?;
    for (k, v) in state.iter().filter(|(k, _)| k.as_slice() != b"if") {
        assert_eq!(here.get(k), Some(v), "{} patched byte for byte", String::from_utf8_lossy(k));
    }
    let extra: Vec<String> = here
        .keys()
        .filter(|k| !state.iter().any(|(s, _)| s == *k))
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .collect();
    println!("keys the account here holds beyond the canary's: {extra:?}");
    assert!(extra.is_empty(), "the account is the canary's state, nothing else: {extra:?}");

    let c160 = env.config(&ta).await?;
    assert_eq!(c160["owner"], owner_id.as_str(), "1.6.0 reads the canary's state: {c160}");
    assert_eq!(c160["version"], "1.6.0");
    let before = (views(&env, &ta).await?, sorted_keys(&env, &ta).await?);

    owner_call(&owner, &ta, "owner_upgrade", json!({"code_hash": v170}))
        .await?
        .map_err(anyhow::Error::msg)?;
    let c170 = env.config(&ta).await?;
    assert_eq!(c170["version"], "1.7.0");
    let au: Value = env.worker.view(&ta, "get_auto_upgrade").await?.json()?;
    assert_eq!(au["state_version"], 170);
    for f in ["owner", "wrap", "dex_allowlist", "fee_bps", "fee_recipient", "caps"] {
        assert_eq!(c170[f], c160[f], "{f} unchanged by migrate");
    }
    assert_eq!(
        (views(&env, &ta).await?, sorted_keys(&env, &ta).await?),
        before,
        "relayer keys, orders, day, auto-upgrade and access keys unchanged"
    );

    let limits: Vec<Value> = env.worker.view(&ta, "get_limits").await?.json()?;
    assert_eq!(limits.len(), 15, "N_LIMITS");
    for (i, name, default) in PINNED {
        let l = &limits[i];
        assert_eq!(l["name"], name, "slot {i}");
        let d = default.to_string();
        assert_eq!(
            (l["default"].as_str(), l["value"].as_str()),
            (Some(d.as_str()), Some(d.as_str())),
            "{name}"
        );
        assert_eq!(l["restricted"], false, "{name}");
    }
    // slot 9: this build's retired row (0, binds nothing), or the parent's `max_gas_fund` (0.9 N)
    let l9 = &limits[9];
    let want9 = match l9["name"].as_str() {
        Some("retired_max_gas_fund") => 0,
        Some("max_gas_fund") => 9 * NEAR / 10,
        n => panic!("slot 9 is {n:?}"),
    };
    let d = want9.to_string();
    assert_eq!((l9["default"].as_str(), l9["value"].as_str()), (Some(d.as_str()), Some(d.as_str())));
    assert_eq!(l9["restricted"], false);

    // the retired name is no item: the factory refuses a restriction naming it, the TA a veto naming it
    let r = env
        .admin
        .call(env.factory.id(), "restrict_platform")
        .args_json(json!({"items": [{"limits": {"name": "retired_max_gas_fund", "value": "0"}}]}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(format!("{:?}", r.into_result().expect_err("refused")).contains("E_RESTRICT_BODY"));
    let e = owner_call(&owner, &ta, "owner_veto_config", json!({"items": ["limits:retired_max_gas_fund"]}))
        .await?
        .expect_err("refused");
    assert!(e.contains("E_CONFIG_ITEM"), "{e}");
    // a live name passes both doors (the refusals above are about the name, not the door)
    owner_call(&owner, &ta, "owner_veto_config", json!({"items": ["limits:sweep_batch"]}))
        .await?
        .map_err(anyhow::Error::msg)?;
    ok(env
        .admin
        .call(env.factory.id(), "restrict_platform")
        .args_json(json!({"items": [{"limits": {"name": "sweep_batch", "value": "16"}}]}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    Ok(())
}
