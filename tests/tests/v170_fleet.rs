//! queue-contract C70-25 proof (docs/contracts/1.7.0-inventory.md C70-25, "migrate 160 → 170": "the gas-key conversion
//! must be tested at fleet scale"; gap hunt: "the test set gains 4+ same-block stops"). Proof only: no contract change.
//!
//! The fleet (read-only census of mainnet, tests/fixtures/fleet-160/records.json): all 206 accounts in
//! trade.unrlzd.near's created set run 1.6.0 (53kXHafS…, sv 160) at block 223,392,330. 205 hold `ak` = a plain
//! function-call key on chain (receiver self, `execute_order`, allowance 1 N or 0.98458-0.99895 N), `ar` = [ak];
//! 1 holds no automation (`ar` = [], no access key at all). None holds `ai`, `ra`, `rw`, `rl`, `ag`, a retired role
//! key, a stray automation key or a gas key. 1 has auto-upgrade on (`au`). Liquid NEAR: 127 at or above one 300 TGas
//! prepay, 60 below it, 1 between RESERVE and RESERVE + a 4-lane key's stake, 18 below RESERVE. 7 hold 18 armed
//! orders, none pending.
//!
//! - `fleet_real_records_hop`: each of the 18 distinct raw record sets, with its real access key, patched into a 1.6.0
//!   account: the hop keeps it as it was, a device rotation from the real key to a gas key lands, the gas key's fire
//!   fills and promotes it, `retry_dead_keys` deletes the real key.
//! - `fleet_shapes_hop_fire_rotate`: one account per shape the code branches on, with keys this test holds, so the
//!   plain key fires too.
//! - `same_block_stops`: 4+ stops fired in one block from a gas key, against a plain key (docs/money-flows/
//!   247-fire-gas.md:10-11, the r16c canary).
//!
//!   cargo test --test v170_fleet -- --nocapture
use base64::Engine;
use integration_tests::v1::*;
use integration_tests::*;
use near_crypto::{KeyType as CKeyType, SecretKey as CSecretKey};
use near_primitives::action::TransferToGasKeyAction;
use near_primitives::transaction::{
    Action, FunctionCallAction, NonceMode, SignedTransaction, Transaction, TransactionNonce, TransactionV0,
    TransactionV1,
};
use near_primitives::types::Balance;
use near_workspaces::types::{
    AccessKey, AccessKeyPermission, AccountDetailsPatch, FunctionCallPermission, Gas, NearToken,
};
use near_workspaces::{Account, AccountId};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// One 300 TGas prepay at the purchase price (1e9) plus the tx's fees (247-gas-key.md §1, measured 0.30092 N).
const PREPAY_300: u128 = 300_920_000_000_000_000_000_000;
/// automation.rs `install_bytes` for a 4-lane ed25519 gas key (189 + 83 x 4 + 400 B) at 1e19 a byte.
const STAKE_4: u128 = (189 + 83 * 4 + 400) * 10_000_000_000_000_000_000;
/// The float the top-up service keeps at most (247-gas-key.md decision 3; automation-gas.md R3, the per-key ceiling).
const FLOAT: u128 = 9 * NEAR / 10;
/// The gas a device `RotateAutomation` attaches in the shapes test (it burns about 11), and what the account pays for
/// it up front: the gas at 1e9 plus about 1 TGas of the tx's fees (300 TGas cost 0.30092 N, PREPAY_300).
const ROT_TGAS: u64 = 30;
const ROT_PREPAY: u128 = (ROT_TGAS as u128 + 1) * 1_000_000_000_000_000_000_000;
const MEME: u128 = 1_000_000_000_000_000_000;

// ---------------------------------------------------------------------------------------------------------------
// the platform's listing, answered by the paged mock factory (integration_tests::pages)

/// The platform lists `keys` as relayer additions (slots 40.., page `relayer:0` at generation 1): on mainnet the
/// release build compiles the fleet's shard keys in (model.rs COMPILED_RELAYER_KEYS, empty in this dev build) and the
/// new gas keys arrive as additions. The factory answers this read from now on (create every account first). Returns
/// the page's text (the owner's accept hashes it).
async fn list_relayers(env: &Env, keys: &[String]) -> anyhow::Result<String> {
    let rel = json!({"keys": keys.iter().enumerate().map(|(i, k)| json!({"idx": 40 + i, "key": k})).collect::<Vec<_>>()});
    let pages = pages::pages_of(&json!({"relayer": rel}), 1);
    pages::publish(&env.worker, env.factory.as_account(), 1, &pages, &json!([]), &[]).await?;
    Ok(pages["relayer:0"].clone().expect("the listing is on relayer:0"))
}

/// A device `RotateAutomation` to gas key `g` at ROT_TGAS: the outcome, or the RPC's refusal before inclusion.
async fn device_rotate(
    env: &Env,
    u: &User,
    g: &CSecretKey,
    id: &str,
) -> anyhow::Result<Result<near_workspaces::result::ExecutionFinalResult, String>> {
    let exp = env.now_ns().await? + 60_000_000_000;
    let ops = json!([{"RotateAutomation": {"public_key": wk(g), "gas_key": true, "allowance": "0"}}]);
    Ok(u.device
        .call(&u.account, "execute")
        .args_json(
            json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(), "max_in_yocto": "0"}),
        )
        .gas(Gas::from_tgas(ROT_TGAS))
        .transact()
        .await
        .map_err(|e| format!("{e:?}")))
}

/// The account takes the listing: self-allocates if needed, the owner's accept of the section, a sync.
async fn take_listing(env: &Env, u: &User, rel: &str, stranger: &Account) -> anyhow::Result<()> {
    let ps: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    if ps["allocated"] != true {
        ok(env
            .factory
            .as_account()
            .call(&u.account, "receive_allocation")
            .deposit(NearToken::from_yoctonear(2_678 * 10u128.pow(19)))
            .gas(Gas::from_tgas(30))
            .transact()
            .await?)?;
    }
    let hash = bs58::encode(Sha256::digest(rel.as_bytes())).into_string();
    ok(owner(u, "owner_accept_config", json!({"section": "relayer:0", "hash": hash}), 200).await?)?;
    ok(stranger
        .call(&u.account, "sync_platform_config")
        .deposit(NearToken::from_yoctonear(NEAR / 10))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?)
}

// ---------------------------------------------------------------------------------------------------------------
// shared helpers

async fn owner(
    u: &User,
    method: &str,
    args: Value,
    tgas: u64,
) -> anyhow::Result<near_workspaces::result::ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn automation(env: &Env, u: &User) -> anyhow::Result<Value> {
    Ok(env.worker.view(&u.account, "get_automation").await?.json()?)
}

async fn sorted_keys(env: &Env, id: &AccountId) -> anyhow::Result<Vec<String>> {
    let mut k: Vec<String> = env.access_keys(id).await?.iter().map(|x| x.to_string()).collect();
    k.sort();
    Ok(k)
}

async fn place(env: &Env, u: &User, tin: &AccountId, tout: &AccountId, amount: u128) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 30 * 24 * 3_600_000_000_000;
    let r = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": tin, "token_out": tout, "amount_in": amount.to_string(), "min_out": "1",
            "trigger_meta": "{\"kind\":\"stop\"}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    Ok(r.json::<String>()?.parse()?)
}

/// A sell stop: MEME to wNEAR on Rhea.
async fn place_sell(env: &Env, u: &User) -> anyhow::Result<u64> {
    place(env, u, env.meme.id(), env.wrap.id(), 100 * MEME).await
}

/// An `execute_order` of a sell with `inner` TGas on its `ft_transfer_call` and `attached` TGas on the call.
fn sell_fire(env: &Env, id: u64, revision: &str, attached: u64, inner: u64) -> Vec<Action> {
    let ops = json!([{"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.rhea.id(), "amount": (100 * MEME).to_string(),
        "msg": env.rhea_msg(env.meme.id(), env.wrap.id(), 100 * MEME, 1, false), "gas": (inner * TGAS).to_string()}}]);
    vec![Action::FunctionCall(Box::new(FunctionCallAction {
        method_name: "execute_order".into(),
        args: json!({"order_id": id.to_string(), "ops": ops, "revision": revision}).to_string().into_bytes(),
        gas: near_primitives::gas::Gas::from_gas(attached * TGAS),
        deposit: Balance::from_yoctonear(0),
    }))]
}

fn filled(r: &Value) -> bool {
    panic_code(r).is_none() && !logs(r, "order_filled").is_empty()
}

/// The TGas a final outcome burnt in all (the tx and every receipt).
fn burnt(r: &Value) -> f64 {
    let t = r["transaction_outcome"]["outcome"]["gas_burnt"].as_u64().unwrap_or(0) as f64;
    (t + gas_of(r).iter().map(|x| x.1 * 1e12).sum::<f64>()) / 1e12
}

/// The platform's top-up: a hot wallet's `TransferToGasKey` (V0, receiver the TA; 247-gas-key.md rule 15).
async fn top_up(
    rpc: &Rpc,
    hot: &Account,
    ta: &str,
    pk: &near_crypto::PublicKey,
    amount: u128,
) -> anyhow::Result<()> {
    let sk: CSecretKey = hot.secret_key().to_string().parse()?;
    let fund = Action::TransferToGasKey(Box::new(TransferToGasKeyAction {
        public_key: pk.clone(),
        deposit: Balance::from_yoctonear(amount),
    }));
    let r = rpc.send(hot.id().as_str(), &sk, false, ta, vec![fund]).await?;
    anyhow::ensure!(panic_code(&r).is_none() && r["status"].get("Failure").is_none(), "top-up failed: {r}");
    Ok(())
}

/// The account's raw storage keys (the hop must write no `rl` or `ag` for these shapes).
async fn has_key(env: &Env, id: &AccountId, k: &[u8]) -> anyhow::Result<bool> {
    Ok(env.worker.view_state(id).await?.contains_key(k))
}

async fn set_liquid(env: &Env, id: &AccountId, liquid: u128) -> anyhow::Result<()> {
    env.worker
        .patch(id)
        .account_from_current(move |a| {
            let used = a.storage_usage as u128;
            let mut p = AccountDetailsPatch::from(a);
            p.balance = Some(NearToken::from_yoctonear(used * 10u128.pow(19) + liquid));
            p
        })
        .transact()
        .await?;
    Ok(())
}

/// A plain automation key's access key as `owner_set_automation_key` adds it, with `allowance` and `nonce`.
fn plain_key(ta: &AccountId, allowance: u128, nonce: u64) -> AccessKey {
    AccessKey {
        nonce,
        permission: AccessKeyPermission::FunctionCall(FunctionCallPermission {
            allowance: Some(NearToken::from_yoctonear(allowance)),
            receiver_id: ta.to_string(),
            method_names: vec!["execute_order".into()],
        }),
    }
}

fn key_entry(a: &Value, pk: &str) -> Option<Value> {
    a["keys"].as_array().unwrap().iter().find(|k| k["public_key"] == pk).cloned()
}

// ---------------------------------------------------------------------------------------------------------------
// A. the real record sets

#[derive(serde::Deserialize)]
struct Records {
    block: u64,
    accounts: usize,
    tuples: Vec<Tuple>,
}

#[derive(serde::Deserialize)]
struct Tuple {
    accounts: usize,
    ak: Option<String>,
    ar: Option<String>,
    ai: Option<String>,
    ra: Option<String>,
    rw: Option<String>,
    rl: Option<String>,
    ag: Option<String>,
    au: Option<String>,
    key: Option<RealKey>,
}

#[derive(serde::Deserialize)]
struct RealKey {
    public_key: String,
    allowance: String,
    nonce: u64,
    receiver_is_self: bool,
}

/// Every distinct automation record set mainnet holds, each with its real access key (the lowest allowance among
/// its accounts), patched into a 1.6.0 account. Per set:
/// - the hop through 1.6.0's door succeeds; `get_automation` shows the real key current with no flags, no lanes (a
///   plain key: `ag` absent), no install; no `rl` or `ag` is written; the access keys and 1.6.0's views are unchanged;
/// - `retry_dead_keys` deletes nothing;
/// - a device `RotateAutomation` from the real key (listed, as the release build compiles it) to a gas key lands as
///   `next`; the platform funds it; its V1 fire fills and promotes it; the real key is retired and `retry_dead_keys`
///   deletes it (a DeleteKey needs no signature of the key).
///
/// The set with no automation (`ar` = []) hops the same, and its owner installs a gas key (no key to rotate from).
#[tokio::test]
async fn fleet_real_records_hop() -> anyhow::Result<()> {
    let recs: Records = serde_json::from_str(&std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/fleet-160/records.json"
    ))?)?;
    assert_eq!(
        recs.tuples.iter().map(|t| t.accounts).sum::<usize>(),
        recs.accounts,
        "every account in a set"
    );
    println!(
        "fleet census at block {}: {} accounts, {} distinct record sets",
        recs.block,
        recs.accounts,
        recs.tuples.len()
    );
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.decode(s).unwrap();
    let v170 = env.deploy_global(out("trading_account")).await?;
    let mut users = vec![];
    for (i, t) in recs.tuples.iter().enumerate() {
        let u = env.user(&format!("r{i}"), 6 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
        for (k, v) in [
            ("ak", &t.ak),
            ("ar", &t.ar),
            ("ai", &t.ai),
            ("ra", &t.ra),
            ("rw", &t.rw),
            ("rl", &t.rl),
            ("ag", &t.ag),
            ("au", &t.au),
        ] {
            if let Some(v) = v {
                env.worker.patch_state(&u.account, k.as_bytes(), &b64(v)).await?;
            }
        }
        if let Some(k) = &t.key {
            assert!(k.receiver_is_self);
            env.worker
                .patch(&u.account)
                .access_key(k.public_key.parse()?, plain_key(&u.account, k.allowance.parse()?, k.nonce))
                .transact()
                .await?;
        }
        let views = |u: &User| {
            let env = &env;
            let id = u.account.clone();
            async move {
                let mut v = vec![];
                for m in ["get_relayer_keys", "get_orders", "get_day"] {
                    v.push(env.worker.view(&id, m).await?.json::<Value>()?);
                }
                let a: Value = env.worker.view(&id, "get_auto_upgrade").await?.json()?;
                v.push(a["enabled"].clone());
                anyhow::Ok(v)
            }
        };
        let before = (views(&u).await?, sorted_keys(&env, &u.account).await?);
        let r = owner(&u, "owner_upgrade", json!({"code_hash": v170}), 300).await?;
        let hop_gas: Vec<f64> =
            gas_by_receipt(&r).into_iter().filter(|(w, _)| w == u.account.as_str()).map(|x| x.1).collect();
        ok(r)?;
        assert_eq!(env.config(&u.account).await?["version"], "1.7.0", "set {i}");
        let au: Value = env.worker.view(&u.account, "get_auto_upgrade").await?.json()?;
        assert_eq!(au["state_version"], 170, "set {i}");
        let a = automation(&env, &u).await?;
        let want = t.key.as_ref().map(|k| k.public_key.clone());
        assert_eq!(a["current"].as_str().map(String::from), want, "set {i}: {a}");
        let entries = a["keys"].as_array().unwrap().clone();
        match &want {
            Some(k) => {
                assert_eq!(entries, vec![json!({"public_key": k, "flags": 0, "lanes": null})], "set {i}: {a}")
            }
            None => assert!(entries.is_empty(), "set {i}: {a}"),
        }
        assert!(a["installing"].is_null(), "set {i}: {a}");
        assert!(!has_key(&env, &u.account, b"ag").await?, "set {i}");
        assert_eq!(
            (views(&u).await?, sorted_keys(&env, &u.account).await?),
            before,
            "set {i}: kept as it was"
        );
        // nothing retired: retry_dead_keys deletes nothing
        ok(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
        assert_eq!(
            sorted_keys(&env, &u.account).await?,
            before.1,
            "set {i}: retry_dead_keys deleted nothing"
        );
        println!(
            "set {i} ({} accounts, au {}): hop ok, migrate receipt {:.2} TGas",
            t.accounts,
            t.au.is_some(),
            hop_gas[1]
        );
        users.push(u);
    }
    // the platform lists each real shard key once (mainnet's auto-upgrade account shares set 5's key; the release
    // build compiles them, <= 32 slots) and one new gas shard key per shard key (a relayer section carries <= 32
    // additions, model.rs MAX_RELAYER_ADDS: 16 + 16 here); the set with no automation gets its own (owner door, unlisted)
    let mut shards: Vec<String> = vec![];
    for k in recs.tuples.iter().filter_map(|t| t.key.as_ref().map(|k| k.public_key.clone())) {
        if !shards.contains(&k) {
            shards.push(k);
        }
    }
    let gks: Vec<CSecretKey> =
        (0..=shards.len()).map(|_| CSecretKey::from_random(CKeyType::ED25519)).collect();
    let mut listed = shards.clone();
    listed.extend(gks[..shards.len()].iter().map(|g| g.public_key().to_string()));
    println!("{} distinct shard keys across the fleet; listed {} keys", shards.len(), listed.len());
    let rel = list_relayers(&env, &listed).await?;
    let stranger = sub(&env.root, "stranger", 50 * NEAR).await?;
    let hot = sub(&env.root, "hot", 50 * NEAR).await?;
    for (i, (t, u)) in recs.tuples.iter().zip(users.iter()).enumerate() {
        let ta = u.account.to_string();
        let g = &gks[t
            .key
            .as_ref()
            .map_or(shards.len(), |k| shards.iter().position(|s| *s == k.public_key).unwrap())];
        take_listing(&env, u, &rel, &stranger).await?;
        match &t.key {
            Some(_) => {
                let rot =
                    json!([{"RotateAutomation": {"public_key": wk(g), "gas_key": true, "allowance": "0"}}]);
                ok(env.exec(&u.device, &u.account, rot, &format!("rot{i}"), 0).await?)?;
                let a = automation(&env, u).await?;
                assert_eq!(
                    key_entry(&a, &g.public_key().to_string()).map(|e| e["flags"].clone()),
                    Some(json!(1)),
                    "set {i}: next {a}"
                );
            }
            None => {
                let r = owner(
                    u,
                    "owner_set_automation_key",
                    json!({"public_key": wk(g), "allowance": "0", "gas_key": true, "lanes": 4}),
                    100,
                )
                .await?;
                ok(r)?;
                assert_eq!(automation(&env, u).await?["current"], g.public_key().to_string(), "set {i}");
            }
        }
        top_up(&rpc, &hot, &ta, &g.public_key(), FLOAT).await?;
        let id = place(&env, u, env.wrap.id(), env.meme.id(), NEAR / 10).await?;
        let rev = revision(&env.root, &u.account, &id.to_string()).await?;
        let mut acts = fire(id, &env.buy_ops(NEAR / 10, 1, true));
        if let Action::FunctionCall(f) = &mut acts[0] {
            f.args =
                json!({"order_id": id.to_string(), "ops": env.buy_ops(NEAR / 10, 1, true), "revision": rev})
                    .to_string()
                    .into_bytes();
        }
        let r = rpc.send(&ta, g, true, &ta, acts).await?;
        assert!(filled(&r), "set {i}: the gas key's fire fills: {r}");
        let a = automation(&env, u).await?;
        assert_eq!(a["current"], g.public_key().to_string(), "set {i}: promoted {a}");
        if let Some(k) = &t.key {
            assert_eq!(
                key_entry(&a, &k.public_key).map(|e| e["flags"].as_u64().unwrap() & 2),
                Some(2),
                "set {i}: retired {a}"
            );
            env.worker.fast_forward(120).await?;
            ok(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
            assert!(rpc.key(&ta, &k.public_key).await?.is_err(), "set {i}: the real key deleted");
            let a = automation(&env, u).await?;
            assert_eq!(a["keys"].as_array().unwrap().len(), 1, "set {i}: only the gas key left {a}");
        }
        println!("set {i}: rotated to a gas key, its fire filled ({:.2} TGas), real key deleted", burnt(&r));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// A. the shapes, with keys this test holds

struct Shape {
    name: &'static str,
    /// the plain key's allowance (None: no automation: installed and revoked under 1.6.0, `ar` = [], no access key)
    allowance: Option<u128>,
    /// orders armed under 1.6.0 (a sell and a buy) that fire after the hop
    armed: bool,
    /// liquid NEAR set after the 1.6.0 setup
    liquid: Option<u128>,
    /// the auto-upgrade record of mainnet's one opted-in account (base64, records.json)
    au: Option<&'static str>,
}

/// One account per shape the 1.6.0 → 1.7.0 hop and the first rotation branch on (the census in the module doc):
/// 1. the hop through 1.6.0's door: migrate passes, the key, its allowance and the armed orders are kept;
/// 2. the plain key fires after the hop (a 1.6.0 order where armed): fills where liquid NEAR pays its prepay; below one
///    prepay the protocol refuses it before inclusion, as on 1.6.0 today (247-fire-gas.md §1);
/// 3. a device `RotateAutomation` to a gas key: lands as `next`; the account pays its prepay first, so below RESERVE +
///    the key's stake + that prepay it is refused (`E_RESERVE`, or before inclusion below the prepay), and A11's
///    transfer of the stake alone is not enough there: the top-up is RESERVE + stake + prepay - liquid;
/// 4. the platform funds the key; its V1 fire fills (whatever the account's liquid) and promotes it; the plain key is
///    retired and refused;
/// 5. `retry_dead_keys` deletes the plain key once the account settles; the gas key stays.
#[tokio::test]
async fn fleet_shapes_hop_fire_rotate() -> anyhow::Result<()> {
    let shapes = [
        Shape { name: "full", allowance: Some(NEAR), armed: false, liquid: None, au: None },
        Shape { name: "fullarmed", allowance: Some(NEAR), armed: true, liquid: None, au: None },
        Shape {
            name: "partarmed",
            allowance: Some(984_580_000_000_000_000_000_000),
            armed: true,
            liquid: None,
            au: None,
        },
        Shape { name: "ltprepay", allowance: Some(NEAR), armed: false, liquid: Some(NEAR / 5), au: None },
        Shape {
            name: "ltstake",
            allowance: Some(NEAR),
            armed: false,
            liquid: Some(RESERVE + 150_000_000_000_000_000_000),
            au: None,
        },
        Shape {
            name: "ltreserve",
            allowance: Some(NEAR),
            armed: false,
            liquid: Some(80_000_000_000_000_000_000),
            au: None,
        },
        Shape { name: "autoupg", allowance: Some(NEAR), armed: false, liquid: None, au: Some("AQAAAAAA") },
        Shape { name: "noauto", allowance: None, armed: false, liquid: None, au: None },
    ];
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let v170 = env.deploy_global(out("trading_account")).await?;
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.decode(s).unwrap();
    let plains: Vec<CSecretKey> = shapes.iter().map(|_| CSecretKey::from_random(CKeyType::ED25519)).collect();
    let gks: Vec<CSecretKey> = shapes.iter().map(|_| CSecretKey::from_random(CKeyType::ED25519)).collect();
    let mut users = vec![];
    // ---- 1.6.0 setup, the hop, the plain key's fire
    for (i, s) in shapes.iter().enumerate() {
        let u = env.user(s.name, 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
        let ta = u.account.to_string();
        let k = &plains[i];
        ok(owner(
            &u,
            "owner_set_automation_key",
            json!({"public_key": wk(k), "allowance": NEAR.to_string()}),
            100,
        )
        .await?)?;
        // MEME to sell (a device trade under 1.6.0)
        ok(env.exec(&u.device, &u.account, env.buy_ops(2 * NEAR, 1, true), "buy", 3 * NEAR).await?)?;
        let armed = if s.armed {
            Some((
                place_sell(&env, &u).await?,
                place(&env, &u, env.wrap.id(), env.meme.id(), NEAR / 10).await?,
            ))
        } else {
            None
        };
        match s.allowance {
            Some(a) if a != NEAR => {
                let n =
                    rpc.key(&ta, &k.public_key().to_string()).await?.map_err(|e| anyhow::anyhow!("{e}"))?
                        ["nonce"]
                        .as_u64()
                        .unwrap();
                env.worker
                    .patch(&u.account)
                    .access_key(wk(k), plain_key(&u.account, a, n))
                    .transact()
                    .await?;
            }
            Some(_) => {}
            None => {
                // mainnet's one account without automation: revoked under 1.6.0 (`ar` = []), every access key gone
                ok(owner(&u, "owner_revoke_automation", json!({"delete": true}), 100).await?)?;
                ok(owner(&u, "owner_remove_key", json!({"public_key": u.device_sk.public_key()}), 100)
                    .await?)?;
                assert!(env.access_keys(&u.account).await?.is_empty(), "{}: no access key", s.name);
                assert_eq!(
                    env.worker.view_state(&u.account).await?.get(b"ar".as_slice()).map(|v| v.to_vec()),
                    Some(vec![0, 0, 0, 0])
                );
            }
        }
        if let Some(au) = s.au {
            env.worker.patch_state(&u.account, b"au", &b64(au)).await?;
        }
        // a low-NEAR account's stop is armed while it still holds NEAR: placing an order stores it from liquid NEAR
        // with RESERVE kept (E_RESERVE below that, as on mainnet's 19 low accounts, none of which holds an order)
        let low = match s.liquid {
            Some(l) => {
                let id = place_sell(&env, &u).await?;
                set_liquid(&env, &u.account, l).await?;
                Some(id)
            }
            None => None,
        };
        // the 1.6.0 trade above holds the hop for its settle window (E_IN_FLIGHT, F3): settled first
        env.worker.fast_forward(120).await?;
        let keys0 = sorted_keys(&env, &u.account).await?;
        let orders0: Value = env.worker.view(&u.account, "get_orders").await?.json()?;
        let r = owner(&u, "owner_upgrade", json!({"code_hash": v170}), 300).await?;
        ok(r)?;
        assert_eq!(env.config(&u.account).await?["version"], "1.7.0", "{}", s.name);
        assert_eq!(sorted_keys(&env, &u.account).await?, keys0, "{}: the hop writes no key action", s.name);
        let mut orders1: Value = env.worker.view(&u.account, "get_orders").await?.json()?;
        for o in orders1.as_array_mut().unwrap() {
            o.as_object_mut().unwrap().remove("revision");
        }
        assert_eq!(orders1, orders0, "{}: armed orders kept", s.name);
        let a = automation(&env, &u).await?;
        match s.allowance {
            Some(_) => assert_eq!(
                (a["current"].clone(), a["keys"].clone()),
                (
                    json!(k.public_key().to_string()),
                    json!([{"public_key": k.public_key().to_string(), "flags": 0, "lanes": null}])
                ),
                "{}: {a}",
                s.name
            ),
            None => assert_eq!(
                (a["current"].clone(), a["keys"].clone()),
                (Value::Null, json!([])),
                "{}: {a}",
                s.name
            ),
        }
        if s.allowance.is_some() {
            let l = liquid(&rpc, &ta).await?;
            let (id, acts) = match armed {
                Some((sell, buy)) => {
                    // the 1.6.0 buy first (it needs liquid NEAR), then the 1.6.0 sell
                    let r = rpc.send(&ta, k, false, &ta, fire(buy, &env.buy_ops(NEAR / 10, 1, true))).await?;
                    assert!(filled(&r), "{}: the 1.6.0 buy fills after the hop: {r}", s.name);
                    (sell, sell_fire(&env, sell, "0", 300, 150))
                }
                None => {
                    let id = match low {
                        Some(id) => id,
                        None => place_sell(&env, &u).await?,
                    };
                    let rev = revision(&env.root, &u.account, &id.to_string()).await?;
                    (id, sell_fire(&env, id, &rev, 300, 150))
                }
            };
            match rpc.send(&ta, k, false, &ta, acts).await {
                Ok(r) => {
                    assert!(
                        l >= PREPAY_300,
                        "{}: a fire landed with liquid {l} below one prepay: {r}",
                        s.name
                    );
                    assert!(filled(&r), "{}: the plain key's fire fills after the hop: {r}", s.name);
                    println!("{}: plain fire of order {id} filled ({:.2} TGas)", s.name, burnt(&r));
                }
                Err(e) => {
                    assert!(l < PREPAY_300, "{}: refused with liquid {l}: {e}", s.name);
                    let e = e.to_string();
                    assert!(
                        e.contains("NotEnoughBalance") || e.contains("LackBalanceForState"),
                        "{}: {e}",
                        s.name
                    );
                    println!(
                        "{}: plain fire refused before inclusion (liquid {l} < one prepay): {e}",
                        s.name
                    );
                }
            }
        }
        users.push((u, low));
    }
    // ---- the platform lists the plain keys (the release build's compiled shard keys) and the new gas keys
    let mut listed: Vec<String> = plains.iter().map(|k| k.public_key().to_string()).collect();
    listed.extend(gks.iter().map(|g| g.public_key().to_string()));
    let rel = list_relayers(&env, &listed).await?;
    let stranger = sub(&env.root, "stranger", 50 * NEAR).await?;
    let hot = sub(&env.root, "hot", 50 * NEAR).await?;
    for (i, (s, (u, low))) in shapes.iter().zip(users.iter()).enumerate() {
        let ta = u.account.to_string();
        let (k, g) = (&plains[i], &gks[i]);
        if s.allowance.is_none() {
            // no device, no key to rotate from: the owner adds a device and installs a gas key (owner door)
            ok(owner(
                u,
                "owner_add_key",
                json!({"public_key": u.device_sk.public_key(), "kind": "FunctionCall"}),
                100,
            )
            .await?)?;
            ok(owner(
                u,
                "owner_set_automation_key",
                json!({"public_key": wk(g), "allowance": "0", "gas_key": true, "lanes": 4}),
                100,
            )
            .await?)?;
            assert_eq!(automation(&env, u).await?["current"], g.public_key().to_string(), "{}", s.name);
        } else {
            // the release build lists its shard keys in code, which costs the account nothing; this sandbox lists them
            // through the platform config, whose consent and sync the account pays for (E_CONSENT_STORAGE below
            // that): a low shape takes the listing with NEAR, then its liquid is set back before the rotation
            if s.liquid.is_some() {
                set_liquid(&env, &u.account, NEAR).await?;
            }
            take_listing(&env, u, &rel, &stranger).await?;
            if let Some(l) = s.liquid {
                set_liquid(&env, &u.account, l).await?;
            }
            // the account pays the device tx's prepay from liquid NEAR before the rotation's reserve check runs, so a
            // device rotation needs RESERVE + the key's stake + its own prepay (ROT_TGAS keeps that prepay small)
            let need = RESERVE + STAKE_4 + ROT_PREPAY;
            let refused = |r: Result<near_workspaces::result::ExecutionFinalResult, String>| match r {
                Ok(r) => fails_with(&r, "E_RESERVE"),
                Err(e) => assert!(
                    e.contains("NotEnoughBalance") || e.contains("LackBalanceForState"),
                    "{}: {e}",
                    s.name
                ),
            };
            let landed =
                |r: Result<near_workspaces::result::ExecutionFinalResult, String>| -> anyhow::Result<f64> {
                    let r = r.map_err(|e| anyhow::anyhow!("{}: {e}", s.name))?;
                    let t = r.total_gas_burnt.as_gas() as f64 / 1e12;
                    ok(r)?;
                    Ok(t)
                };
            let l = liquid(&rpc, &ta).await?;
            let r = device_rotate(&env, u, g, "rot0").await?;
            if l >= need {
                println!(
                    "{}: device rotation at {ROT_TGAS} TGas lands ({:.2} TGas burnt)",
                    s.name,
                    landed(r)?
                );
            } else {
                refused(r);
                // A11's transfer of the stake alone: enough only where liquid already held RESERVE + the prepay
                assert!(hot
                    .transfer_near(&u.account, NearToken::from_yoctonear(STAKE_4))
                    .await?
                    .is_success());
                let r = device_rotate(&env, u, g, "rot1").await?;
                if l + STAKE_4 >= need {
                    landed(r)?;
                    println!(
                        "{}: liquid {l}: refused, then the stake's transfer, then the rotation lands",
                        s.name
                    );
                } else {
                    refused(r);
                    // from liquid now: the refused attempts burnt some of it
                    let more = need - liquid(&rpc, &ta).await? + 10u128.pow(21);
                    assert!(hot
                        .transfer_near(&u.account, NearToken::from_yoctonear(more))
                        .await?
                        .is_success());
                    landed(device_rotate(&env, u, g, "rot2").await?)?;
                    println!(
                        "{}: liquid {l}: refused, and still refused after the stake's transfer; a top-up of {} (RESERVE + stake + the rotation's prepay - liquid, +0.001 N) lands it",
                        s.name,
                        more + STAKE_4
                    );
                }
            }
            let a = automation(&env, u).await?;
            assert_eq!(
                a["current"],
                k.public_key().to_string(),
                "{}: the plain key stays current until next fires {a}",
                s.name
            );
            assert_eq!(
                key_entry(&a, &g.public_key().to_string()).map(|e| (e["flags"].clone(), e["lanes"].clone())),
                Some((json!(1), json!(4))),
                "{}: {a}",
                s.name
            );
        }
        top_up(&rpc, &hot, &ta, &g.public_key(), FLOAT).await?;
        let (l0, k0) = (liquid(&rpc, &ta).await?, rpc.gas_key(&ta, &g.public_key()).await?.0);
        // a low-NEAR account fires the stop its plain key could not pay for
        let id = match low {
            Some(id) => *id,
            None => place_sell(&env, u).await?,
        };
        let rev = revision(&env.root, &u.account, &id.to_string()).await?;
        let r = rpc.send(&ta, g, true, &ta, sell_fire(&env, id, &rev, 300, 150)).await?;
        assert!(filled(&r), "{}: the gas key's fire fills: {r}", s.name);
        let k1 = rpc.gas_key(&ta, &g.public_key()).await?.0;
        let a = automation(&env, u).await?;
        assert_eq!(a["current"], g.public_key().to_string(), "{}: promoted {a}", s.name);
        println!(
            "{}: gas-key fire filled ({:.2} TGas), key paid {} yocto, account liquid before {l0}",
            s.name,
            burnt(&r),
            k0 - k1
        );
        if s.allowance.is_some() {
            assert_eq!(
                key_entry(&a, &k.public_key().to_string()).map(|e| e["flags"].as_u64().unwrap() & 2),
                Some(2),
                "{}: retired {a}",
                s.name
            );
            if liquid(&rpc, &ta).await? >= PREPAY_300 {
                let id = place_sell(&env, u).await?;
                let rev = revision(&env.root, &u.account, &id.to_string()).await?;
                let r = rpc.send(&ta, k, false, &ta, sell_fire(&env, id, &rev, 300, 150)).await?;
                assert_eq!(panic_code(&r).as_deref(), Some("E_AUTOMATION_RETIRED"), "{}: {r}", s.name);
            }
            env.worker.fast_forward(120).await?;
            ok(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
            assert!(
                rpc.key(&ta, &k.public_key().to_string()).await?.is_err(),
                "{}: the plain key deleted",
                s.name
            );
        }
        let a = automation(&env, u).await?;
        assert_eq!(
            a["keys"],
            json!([{"public_key": g.public_key().to_string(), "flags": 0, "lanes": 4}]),
            "{}: {a}",
            s.name
        );
        assert!(rpc.key(&ta, &g.public_key().to_string()).await?.is_ok(), "{}: the gas key stays", s.name);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// B. same-block stops

/// A signed tx (base64) and its hash: V1 on `lane` for a gas key, V0 otherwise, at an explicit nonce and block hash.
fn sign_at(
    signer: &str,
    sk: &CSecretKey,
    lane: Option<u16>,
    nonce: u64,
    receiver: &str,
    block_hash: near_primitives::hash::CryptoHash,
    actions: Vec<Action>,
) -> anyhow::Result<(String, String)> {
    let (signer_id, receiver_id) = (signer.parse()?, receiver.parse()?);
    let tx = match lane {
        Some(l) => Transaction::V1(TransactionV1 {
            signer_id,
            public_key: sk.public_key(),
            nonce: TransactionNonce::from_nonce_and_index(nonce, l),
            receiver_id,
            block_hash,
            actions,
            nonce_mode: NonceMode::Monotonic,
        }),
        None => Transaction::V0(TransactionV0 {
            signer_id,
            public_key: sk.public_key(),
            nonce,
            receiver_id,
            block_hash,
            actions,
        }),
    };
    let (h, _) = tx.get_hash_and_size();
    let stx = SignedTransaction::new(sk.sign(h.as_ref()), tx);
    Ok((base64::engine::general_purpose::STANDARD.encode(borsh::to_vec(&stx)?), h.to_string()))
}

/// A submitted tx's final outcome, or None when it never landed (polled for ~15 s: a tx past the key's balance or
/// the account's NEAR is dropped without an error, 247-gas-key.md §1 G2).
async fn landed(rpc: &Rpc, hash: &str, signer: &str) -> anyhow::Result<Option<Value>> {
    let q = |w: &str| json!({"tx_hash": hash, "sender_account_id": signer, "wait_until": w});
    // bounded by the chain, not a clock: a valid tx is included within a block or two; 20 blocks without it = dropped
    let h0 = head_height(rpc).await?;
    while head_height(rpc).await? <= h0 + 20 {
        let known = rpc.call("tx", q("NONE")).await?.is_ok_and(|v| v["final_execution_status"] != "NONE");
        if known {
            return Ok(Some(rpc.call("tx", q("FINAL")).await?.map_err(|e| anyhow::anyhow!("{e}"))?));
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    Ok(None)
}

async fn head_height(rpc: &Rpc) -> anyhow::Result<u64> {
    let b =
        rpc.call("block", json!({"finality": "optimistic"})).await?.map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(b["header"]["height"].as_u64().unwrap())
}

async fn height(rpc: &Rpc, block_hash: &Value) -> anyhow::Result<u64> {
    let b = rpc.call("block", json!({"block_id": block_hash})).await?.map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(b["header"]["height"].as_u64().unwrap())
}

/// `n` sell stops of `u` fired at once, each pre-signed at one head (`key`'s lanes round-robin for a gas key, its
/// next nonces for a plain key) and broadcast without waiting. Returns (landed and filled, inclusion heights, each
/// landed fire's TGas burnt, the broadcast replies that refused one).
#[allow(clippy::too_many_arguments)]
async fn burst(
    env: &Env,
    rpc: &Rpc,
    u: &User,
    key: &CSecretKey,
    lanes: Option<u16>,
    n: usize,
    attached: u64,
    inner: u64,
) -> anyhow::Result<(usize, Vec<u64>, Vec<f64>, Vec<String>)> {
    let ta = u.account.to_string();
    let mut ids = vec![];
    for _ in 0..n {
        let id = place_sell(env, u).await?;
        ids.push((id, revision(&env.root, &u.account, &id.to_string()).await?));
    }
    let head = rpc.head().await?;
    let mut nonces = match lanes {
        Some(_) => rpc.gas_key(&ta, &key.public_key()).await?.1,
        None => {
            vec![rpc.key(&ta, &key.public_key().to_string()).await?.map_err(|e| anyhow::anyhow!("{e}"))?
                ["nonce"]
                .as_u64()
                .unwrap()]
        }
    };
    let mut signed = vec![];
    for (i, (id, rev)) in ids.iter().enumerate() {
        let lane = lanes.map(|l| (i as u16) % l);
        let slot = lane.unwrap_or(0) as usize;
        nonces[slot] += 1;
        signed.push(sign_at(
            &ta,
            key,
            lane,
            nonces[slot],
            &ta,
            head,
            sell_fire(env, *id, rev, attached, inner),
        )?);
    }
    // start at a fresh block boundary and broadcast all pre-signed txs concurrently so a 4-lane burst of 6
    // never straddles a block tick between tx 0 and tx 1 (which pushed lane 1's second nonce into block +2)
    let h0 = head_height(rpc).await?;
    while head_height(rpc).await? == h0 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let mut set = tokio::task::JoinSet::new();
    for (b64, _) in signed.iter() {
        let url = rpc.0.clone();
        let b64 = b64.clone();
        set.spawn(async move { Rpc(url).call("broadcast_tx_async", json!([b64])).await });
    }
    let mut refused = vec![];
    while let Some(res) = set.join_next().await {
        if let Err(e) = res?? {
            refused.push(e.to_string());
        }
    }
    let (mut ok_n, mut heights, mut gas) = (0, vec![], vec![]);
    for (_, h) in signed.iter() {
        if let Some(r) = landed(rpc, h, &ta).await? {
            heights.push(height(rpc, &r["transaction_outcome"]["block_hash"]).await?);
            gas.push(burnt(&r));
            if filled(&r) {
                ok_n += 1;
            } else {
                println!(
                    "landed, not filled: {:?} {}",
                    panic_code(&r),
                    &r.to_string()[..r.to_string().len().min(400)]
                );
            }
        }
    }
    Ok((ok_n, heights, gas, refused))
}

/// B (inventory C70-25; 247-fire-gas.md:10-11): the r16c canary saw 2 of 3 same-block stops fail
/// `INVALID_TRANSACTION` on a plain key (the account's NEAR could not pay the second prepay). Here, on 1.7.0:
/// - a gas key (4 lanes) at the 0.9 N float, fires attaching 300 TGas (0.30092 N each): only what the float pays lands;
/// - the same float, fires attaching their measured gas: 6 stops pre-signed at one head, broadcast at once, all land in
///   one block (or the next) and all fill; the account's NEAR is untouched;
/// - a plain key whose account holds 0.35 N (one prepay): of 4 stops at 300 TGas one lands and the rest are dropped; the
///   one that lands is refused `E_RESERVE` (measured: its own prepay took the account's NEAR below RESERVE), so none fills;
/// - a plain key with ample NEAR: its 1 N allowance pays at most 3 prepays at once.
#[tokio::test]
async fn same_block_stops() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let hot = sub(&env.root, "hot", 50 * NEAR).await?;
    // ---- the gas key
    let u = env.user("sbg", 20 * NEAR, (10 * NEAR, 100 * NEAR)).await?;
    let ta = u.account.to_string();
    let g = CSecretKey::from_random(CKeyType::ED25519);
    ok(owner(
        &u,
        "owner_set_automation_key",
        json!({"public_key": wk(&g), "allowance": "0", "gas_key": true, "lanes": 4}),
        100,
    )
    .await?)?;
    ok(env.exec(&u.device, &u.account, env.buy_ops(5 * NEAR, 1, true), "buy", 6 * NEAR).await?)?;
    top_up(&rpc, &hot, &ta, &g.public_key(), FLOAT).await?;
    // one fire at 300 TGas: what it burns, what the key pays
    let k0 = rpc.gas_key(&ta, &g.public_key()).await?.0;
    let id = place_sell(&env, &u).await?;
    let rev = revision(&env.root, &u.account, &id.to_string()).await?;
    let r = rpc.send(&ta, &g, true, &ta, sell_fire(&env, id, &rev, 300, 150)).await?;
    assert!(filled(&r), "{r}");
    let k1 = rpc.gas_key(&ta, &g.public_key()).await?.0;
    println!(
        "one sell stop at 300 TGas: burnt {:.2} TGas {:?}; the key paid {} yocto",
        burnt(&r),
        gas_of(&r),
        k0 - k1
    );
    // the measured gas: the fire at 120 TGas attached, 60 on its ft_transfer_call
    let id = place_sell(&env, &u).await?;
    let rev = revision(&env.root, &u.account, &id.to_string()).await?;
    let r = rpc.send(&ta, &g, true, &ta, sell_fire(&env, id, &rev, 120, 60)).await?;
    assert!(filled(&r), "a sell stop at 120 TGas: {r}");
    println!("one sell stop at 120 TGas: burnt {:.2} TGas {:?}", burnt(&r), gas_of(&r));
    // 4 at 300 TGas on a 0.9 N float
    let k = rpc.gas_key(&ta, &g.public_key()).await?.0;
    top_up(&rpc, &hot, &ta, &g.public_key(), FLOAT - k).await?;
    let (l0, k0) = (liquid(&rpc, &ta).await?, rpc.gas_key(&ta, &g.public_key()).await?.0);
    let (n, h, gas, refused) = burst(&env, &rpc, &u, &g, Some(4), 4, 300, 150).await?;
    let k1 = rpc.gas_key(&ta, &g.public_key()).await?.0;
    println!("gas key, float {k0}: 4 stops at 300 TGas: {n} filled, heights {h:?}, TGas {gas:?}, refused at broadcast {refused:?}; key {k0} -> {k1}");
    assert_eq!(
        n as u128,
        FLOAT / PREPAY_300,
        "0.9 N pays two 300 TGas prepays at once, not three (3 x 0.30092 > 0.9)"
    );
    // 6 at the measured gas on the same float
    let k = rpc.gas_key(&ta, &g.public_key()).await?.0;
    top_up(&rpc, &hot, &ta, &g.public_key(), FLOAT - k).await?;
    let k0 = rpc.gas_key(&ta, &g.public_key()).await?.0;
    let (n, h, gas, refused) = burst(&env, &rpc, &u, &g, Some(4), 6, 120, 60).await?;
    let (l1, k1) = (liquid(&rpc, &ta).await?, rpc.gas_key(&ta, &g.public_key()).await?.0);
    println!(
        "gas key, float {k0}: 6 stops at 120 TGas: {n} filled, heights {h:?}, TGas {gas:?}, refused {refused:?}; key {k0} -> {k1} ({} yocto for 6 fires); account liquid {l0} -> {l1}",
        k0 - k1
    );
    assert_eq!(n, 6, "every same-block stop fills");
    assert!(h.iter().max().unwrap() - h.iter().min().unwrap() <= 1, "one block or adjacent ones: {h:?}");
    // ---- a plain key, the account holding one prepay (r16c: 0.29 N, 3 stops)
    let p = env.user("sbp", 20 * NEAR, (10 * NEAR, 100 * NEAR)).await?;
    let pk = CSecretKey::from_random(CKeyType::ED25519);
    ok(owner(
        &p,
        "owner_set_automation_key",
        json!({"public_key": wk(&pk), "allowance": NEAR.to_string()}),
        100,
    )
    .await?)?;
    ok(env.exec(&p.device, &p.account, env.buy_ops(5 * NEAR, 1, true), "buy", 6 * NEAR).await?)?;
    set_liquid(&env, &p.account, 35 * NEAR / 100).await?;
    let (n, h, gas, refused) = burst(&env, &rpc, &p, &pk, None, 4, 300, 150).await?;
    println!("plain key, liquid 0.35 N: 4 stops at 300 TGas: {n} filled, heights {h:?}, TGas {gas:?}, refused at broadcast {refused:?}");
    assert!(n < 4, "the plain key's same-block stops fail on the account's NEAR: {n} of 4 filled");
    // ---- a plain key, ample NEAR: the 1 N allowance
    set_liquid(&env, &p.account, 10 * NEAR).await?;
    let (n, h, gas, refused) = burst(&env, &rpc, &p, &pk, None, 4, 300, 150).await?;
    println!("plain key, liquid 10 N: 4 stops at 300 TGas: {n} filled, heights {h:?}, TGas {gas:?}, refused at broadcast {refused:?}");
    assert!(n < 4, "the 1 N allowance pays at most 3 prepays of 300 TGas at once: {n} of 4 filled");
    Ok(())
}
