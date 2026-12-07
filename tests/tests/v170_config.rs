//! v1.7.0 WP5 5b (docs/contracts/ta-final-plan.md §3.3, §5.6; checklist
//! docs/money-flows/config-sync-restrictions.md rows S14, S15, S17, A1): `sync_platform_config`
//! against the real factory (no `get_platform_pages` before 1.4.0) and against a mock factory that
//! answers each ask with a fixed read, measuring the callback's gas with every item kind and with the
//! restrictions at R.
//!
//! The mock factory is `integration_tests::pages` (C70-77, docs/contracts/ta-170-config-pages.md §1): a
//! hand-assembled module whose `get_platform_pages` returns the read stored under the ask's arguments.
//!
//! WP5 5c (plan §3.2, §3.3 "Owner and device controls" and `oa`, §5.15 configuration 4; checklist
//! §4c rows F1-F20, R2, R3, C5-C9): the owner and device controls on a real chain, each row's
//! named test, and the gas of every new method.
use integration_tests::ceiling::{self, rec_key};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, AccountId};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::{MultiPayload, Standard};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
/// Plan §5.6: the callback's budget target.
const CALLBACK_TARGET_TGAS: u64 = 100;
/// trading-account `records::MAX_VETOES` (C70-77 §3.5: the registry bound, 589 identities).
const MAX_VETOES: usize = 600;

/// `px` as `allocate` writes it: the fixed allocation the factory's `allocate_config` makes (WP8), so
/// restrictions write in place.
fn empty_px() -> Vec<u8> {
    pages::empty_px()
}

fn key(i: u8) -> String {
    format!("ed25519:{}", bs58::encode([i.max(1); 32]).into_string())
}

/// A read with every item kind (C70-77: paged, the overlay venues on `venues:0..`).
fn full_config(seq: u64, overlay_venues: usize) -> Read {
    let mut venues = vec![
        json!({"id": "dclv2.ref-labs.near", "max_gas_tgas": 200, "leg2_min_gas_tgas": 20}),
        json!({"id": "dex.intear.near", "programs": ["slimedragon.near/xyk", "other.near/clmm"]}),
    ];
    for i in 0..overlay_venues {
        venues.push(json!({"id": format!("venue{i:02}.near"), "idx": i, "family": "RheaDcl",
            "max_gas_tgas": 200, "orderable": i % 2 == 0, "token_rule": {"under": ["tkn.near"], "exact": []}}));
    }
    let taxed: Vec<Value> = (0..16)
        .map(|i| json!({"suffix": format!("pad{i:02}.near"), "kind": "Nearly", "view_gas_tgas": 5 + i % 10}))
        .collect();
    let keys = |n: u8, from: u8| -> Vec<Value> {
        (0..n).map(|i| json!({"idx": from + i, "key": key(from + i)})).collect()
    };
    let sections = json!({
        "venues": venues,
        "taxed": taxed,
        "limits": {"max_open_orders": "200", "sweep_batch": "20", "builder_max_fee": "500",
                   "order_fires_per_day": "2000", "cont_noop_per_day": "300"},
        "features": {"off": [1, 4, 40]},
        "fee": {"fee_bps": 80, "recipient": "vault.near", "fee_keys": [key(200), key(201), key(202), key(203)]},
        "relayer": {"keys": keys(24, 32)},
        "oneclick": {"keys": keys(3, 100), "max_slippage_bps": 120, "max_loss_bps": 40},
        "home": {"chains": ["eth", "base", "arb", "gnosis", "bera", "pol", "bsc", "op", "avax", "sonic"]},
        "cosign": {"relayer": {"keys": keys(8, 1), "k": 2}, "max_age": 30},
    });
    let mut restrict = vec![
        json!({"at": "1", "venues": {"id": "v2.ref-finance.near", "enabled": false}}),
        json!({"at": "1", "venues": {"id": "dex.intear.near", "programs_removed": ["other.near/clmm"]}}),
        json!({"at": "2", "fee": {"fee_bps": 60}}),
        json!({"at": "2", "oneclick": {"key": {"idx": 100, "key": key(100)}, "removed": true}}),
        json!({"at": "2", "home": {"chain": "sonic", "removed": true}}),
        json!({"at": "3", "cosign": {"max_age": 15}}),
    ];
    for i in 0..10 {
        restrict
            .push(json!({"at": "3", "limits": {"name": "max_open_orders", "value": (100 + i).to_string()}}));
        restrict.push(json!({"at": "3", "relayer": {"key": key(32 + i), "idx": 32 + i, "refused": true}}));
    }
    read(seq, sections, Value::Array(restrict))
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

/// The gas burnt by the sync callback (the receipt that logged the config event).
fn callback_tgas(r: &ExecutionFinalResult) -> f64 {
    let o = r
        .receipt_outcomes()
        .iter()
        .find(|o| o.logs.iter().any(|l| l.contains("\"event\":\"config_sync")))
        .unwrap_or_else(|| {
            panic!("the callback ran: no config_sync event; failures {:?}", r.receipt_failures())
        });
    o.gas_burnt.as_gas() as f64 / 1e12
}

async fn sync(
    stranger: &near_workspaces::Account,
    u: &User,
    deposit: u128,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(stranger
        .call(&u.account, "sync_platform_config")
        .deposit(NearToken::from_yoctonear(deposit))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?)
}

/// mainnet trade.unrlzd.near = factory 1.3.0 (deploy/contracts/mainnet.expected.json `factory_code_hash`; live at
/// block 223110234, 2026-11-05)
const FACTORY_130_HASH: &str = "4Ui31XRhDrQQafyETqbhcbxTPkCdx6e4UT7ntrSpaMnC";

/// The live factory 1.3.0 code deployed over the sandbox factory (`out/factory.wasm` is 1.4.0 since WP8, which has
/// `get_platform_pages` and `allocate_config`), its state kept: accounts are created first, by `Env`.
async fn factory_130(env: &Env) -> anyhow::Result<()> {
    // named `factory_130`: the staged-harness scan (harness_staged.rs) allows exactly this pinned code
    let factory_130 = mainnet_code("trade.unrlzd.near").await?;
    assert_eq!(code_hash(&factory_130), FACTORY_130_HASH, "not the pinned mainnet factory 1.3.0");
    env.factory.as_account().deploy(&factory_130).await?.into_result()?;
    Ok(())
}

/// S14 / U12 + A1 + T1: against the factory before 1.4.0 (no `get_platform_pages`) a stranger's
/// sync refuses `factory_unreadable` and the defaults stay; below 150 TGas it is refused before the
/// read; the account's NEAR never pays for it: its balance never goes down and its storage use is
/// unchanged (storage staking locks NEAR without moving the balance, review m9).
#[tokio::test]
async fn sync_against_real_factory_130_wasm() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let u = env.user("syncer", 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    factory_130(&env).await?;
    let stranger = sub(&env.root, "stranger", 10 * NEAR).await?;
    let before = env.near_balance(&u.account).await?;
    let usage = env.worker.view_account(&u.account).await?.storage_usage;
    let r = sync(&stranger, &u, 0).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(events(&r, "config_sync_refused"), vec![json!({"reason": "factory_unreadable"})]);
    assert!(env.near_balance(&u.account).await? >= before, "only gas rewards can reach the account");
    assert_eq!(env.worker.view_account(&u.account).await?.storage_usage, usage, "no storage staked");
    let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    assert_eq!((st["seq"].as_str(), st["follow"].as_bool()), (Some("0"), Some(true)));
    let state = env.worker.view_state(&u.account).await?;
    for k in ["pc", "pq", "pv", "px", "po", "oa", "ps"] {
        assert!(!state.contains_key(k.as_bytes()), "{k}");
    }
    let low = stranger.call(&u.account, "sync_platform_config").gas(Gas::from_tgas(149)).transact().await?;
    fails_with(&low, "E_SYNC_GAS");
    Ok(())
}

/// S17 / S15: a read of every page with every item kind (C70-77: the 1.6-era 16 KiB whole-read bound is gone; R
/// and P bound each part, and the ceiling itself is v170_pages.rs `worst_read_all_pages`). The callback stays within
/// its budget in the worst path (a deposit short of everything: all three modes evaluated), the full path and the
/// steady state; a stranger pays, and writes happen only at the end.
#[tokio::test]
async fn sync_gas_at_16kib() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let u = env.user("gas16", 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "stranger", 10 * NEAR).await?;
    env.worker.patch_state(&u.account, b"px", &empty_px()).await?;
    let n = 60;
    let cfg = full_config(4, n);
    let raw = pages::read_text(cfg.seq, &cfg.pages, &cfg.restrict, &pages::PAGES);
    println!("read: {} B, {} overlay venues", raw.len(), n);
    publish(&env, &cfg).await?;
    let view: Value = env
        .worker
        .view(env.factory.id(), "get_platform_pages")
        .args(pages::ask(&pages::PAGES))
        .await?
        .json()?;
    assert_eq!(view["seq"], "4", "the mock answers");

    // worst path: no deposit, `ps` not yet allocated: full, narrow_only and restrict_only are each
    // evaluated, then the sync is refused whole
    let usage = env.worker.view_account(&u.account).await?.storage_usage;
    let r = sync(&stranger, &u, 0).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let worst = callback_tgas(&r);
    assert_eq!(events(&r, "config_sync_refused"), vec![json!({"reason": "deposit"})]);
    assert!(!env.worker.view_state(&u.account).await?.contains_key(b"ps".as_slice()), "nothing written");
    assert_eq!(env.worker.view_account(&u.account).await?.storage_usage, usage, "no storage staked");

    // the full path with the measured need attached
    let r = sync(&stranger, &u, NEAR / 5).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let full = callback_tgas(&r);
    println!("full-path callback: {full:.1} TGas (worst path {worst:.1})");
    let d = &events(&r, "config_synced")[0];
    assert_eq!(d["mode"], "full", "{d}");
    let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    assert_eq!(st["fee_bps"], 60, "the fee restriction in pc's fixed slot");
    assert_eq!(st["restrictions"]["keys_refused"].as_array().unwrap().len(), 10);
    // C70-22: the widenings apply in this sync (pc <= MAX_PC_BYTES, 32 KiB since C70-44; was 6 KiB, the rest refused
    // `size`); the read's one fee item is a lowering, so nothing pends
    let pending = st["pending"].as_array().unwrap().len();
    // past 8 KiB the event's lists are counts (E1)
    let truncated = d["truncated"] == json!(true);
    let applied = if truncated {
        d["applied"].as_u64().unwrap_or(0)
    } else {
        d["applied"].as_array().unwrap().len() as u64
    };
    println!(
        "{applied} items applied, {pending} pend; event truncated: {truncated}; refused: {}",
        d["refused"]
    );
    assert!(applied > 0 && pending == 0, "{d}");
    let usage_pc = env.worker.view_state(&u.account).await?.get(b"pc".as_slice()).map_or(0, |v| v.len());
    assert!(usage_pc <= pages::MAX_PC_BYTES, "pc {usage_pc} B");
    let venues: Vec<Value> = env.worker.view(&u.account, "get_venues").await?.json()?;
    assert_eq!(
        venues.iter().filter(|v| v["id"].as_str().unwrap().starts_with("venue")).count(),
        n,
        "every overlay"
    );
    let limits: Vec<Value> = env.worker.view(&u.account, "get_limits").await?.json()?;
    assert_eq!(limits[0]["value"], "100", "composed by min");

    // steady state: the same read again
    let r = sync(&stranger, &u, 0).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let steady = callback_tgas(&r);
    println!(
        "sync callback gas at {} B: worst {worst:.1} TGas, full {full:.1}, steady {steady:.1}",
        raw.len()
    );
    for g in [worst, full, steady] {
        assert!(g <= CALLBACK_TARGET_TGAS as f64, "{g} TGas over the {CALLBACK_TARGET_TGAS} TGas target");
    }
    Ok(())
}

/// S17 (the reviewer's probe), C70-77 G2: a read whose restriction set is at R (16 KiB as the view serializes
/// it: a KMS generation retired, relayer refusals by slot in the account's own generation, each with a field this
/// code doesn't know) plus 16 venue caps with unknown fields and a relayer page of 32 additions. The callback stays
/// within its budget with and without a deposit, every refusal applies, and the receipt's logs (config_synced plus
/// the truncated config_fields_ignored) stay under NEAR's 16 KiB per receipt.
#[tokio::test]
async fn sync_gas_restriction_heavy_read() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let u = env.user("gasr", 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "stranger", 10 * NEAR).await?;
    env.worker.patch_state(&u.account, b"px", &empty_px()).await?;
    let keys: Vec<Value> = (0..32u8).map(|i| json!({"idx": 32 + i, "key": key(32 + i)})).collect();
    let s = json!({"relayer": {"keys": keys}});
    let mut restrict: Vec<Value> = vec![];
    for i in 0..16 {
        restrict.push(json!({"at": "2", "venues": {"id": "v2.ref-finance.near", "max_gas_tgas": 240 - i,
                                                   "note": "x", "by": "dao"}}));
    }
    // the refusals bind by published slot in the account's generation (the relayer page's 1, adopted at this read);
    // `kms` is the field this code doesn't know (1.6-era reads used `gen`, a real field since C70-44)
    let mut n = 0u8;
    let r = loop {
        let mut r = restrict.clone();
        for i in 0..n {
            r.push(json!({"at": (3 + i as u64).to_string(),
                          "relayer": {"key": key(64 + i), "idx": 64 + i, "refused": true, "gen": 1, "kms": 2}}));
        }
        if Value::Array(r.clone()).to_string().len() > pages::MAX_RESTRICT_BYTES || n == 191 {
            break r[..r.len() - 1].to_vec();
        }
        n += 1;
    };
    let refusals = n as usize - 1;
    let cfg = read(300, s, Value::Array(r));
    let raw = pages::read_text(cfg.seq, &cfg.pages, &cfg.restrict, &pages::PAGES);
    println!(
        "read: {} B (restrict {} B), {refusals} relayer refusals",
        raw.len(),
        cfg.restrict.to_string().len()
    );
    publish(&env, &cfg).await?;
    let log_bytes = |r: &ExecutionFinalResult| {
        r.receipt_outcomes()
            .iter()
            .find(|o| o.logs.iter().any(|l| l.contains("\"event\":\"config_sync")))
            .map(|o| o.logs.iter().map(|l| l.len()).sum::<usize>())
            .unwrap_or(0)
    };
    let r = sync(&stranger, &u, 0).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let worst = callback_tgas(&r);
    let r = sync(&stranger, &u, NEAR / 5).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let full = callback_tgas(&r);
    let logs = log_bytes(&r);
    let d = &events(&r, "config_synced")[0];
    assert_eq!(d["mode"], "full", "{d}");
    assert!(!events(&r, "config_fields_ignored").is_empty());
    let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    assert_eq!(st["restrictions"]["keys_refused"].as_array().unwrap().len(), refusals);
    let venues: Vec<Value> = env.worker.view(&u.account, "get_venues").await?.json()?;
    let rhea = venues.iter().find(|v| v["id"] == "v2.ref-finance.near").unwrap();
    assert_eq!(st["restrictions"]["venue_patches"], 1, "16 caps composed by min into one slot");
    assert_eq!(rhea["max_gas_tgas"], 200, "caps above the applied 200: min(200, 225)");
    println!("restriction-heavy read: callback worst {worst:.1} TGas, full {full:.1}; logs {logs} B");
    assert!(logs < 16 * 1_024, "{logs} B of logs");
    for g in [worst, full] {
        assert!(g <= CALLBACK_TARGET_TGAS as f64, "{g} TGas over the {CALLBACK_TARGET_TGAS} TGas target");
    }
    Ok(())
}

// ======================= 5c: owner and device controls =======================

const MANAGER: &str = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
/// What the factory attaches (factory `ALLOCATION_BYTES` 2,678 x the byte cost; C70-44 grew it from 2,000 B worth).
const ALLOCATION: u128 = 2_678 * 10u128.pow(19);

/// A factory read: `seq`, the 20 pages (C70-77: a config in the section shape, paged by `pages::pages_of` at
/// generation 1; a page it doesn't hold is `null`) and the restriction set.
struct Read {
    seq: u64,
    pages: BTreeMap<String, Option<String>>,
    restrict: Value,
}

fn read(seq: u64, sections: Value, restrict: Value) -> Read {
    Read { seq, pages: pages::pages_of(&sections, 1), restrict }
}

/// The consent hash of an unpaged section's page: the sha256 of its text.
fn sec_hash(v: &Value) -> String {
    bs58::encode(Sha256::digest(v.to_string().as_bytes())).into_string()
}

/// The consent hash of `relayer:0` holding the additions `rel` (`{"keys": [...]}`, slots 32..88): its paged text.
fn rel_hash(rel: &Value) -> String {
    let p = pages::pages_of(&json!({ "relayer": rel }), 1);
    bs58::encode(Sha256::digest(p["relayer:0"].as_deref().expect("relayer:0").as_bytes())).into_string()
}

/// The factory answers every ask with `r` from now on (its other methods are gone: create accounts first).
async fn publish(env: &Env, r: &Read) -> anyhow::Result<()> {
    pages::publish(&env.worker, env.factory.as_account(), r.seq, &r.pages, &r.restrict, &[]).await
}

/// These tests drive a 1.7.0 account that holds no allocation yet: the state of every account
/// upgraded from 1.6.0, and of one created while the factory sat below its allocation floor
/// (`allocation_deferred`). Env sets mainnet's kind (platform, not lazy: review M2), under which the
/// factory allocates at create, so here the hash is set with no kind (the legacy kind) and Env's
/// accounts come out unallocated. The platform-kind create path is v170_platform_create.rs.
async fn unallocated_env() -> anyhow::Result<Env> {
    let env = Env::new().await?;
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": env.code_hash}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    Ok(env)
}

/// The factory's payment of the fixed allocation (what its `allocate_config` sends, WP8).
async fn allocate(env: &Env, acc: &AccountId) -> anyhow::Result<ExecutionFinalResult> {
    Ok(env
        .factory
        .as_account()
        .call(acc, "receive_allocation")
        .deposit(NearToken::from_yoctonear(ALLOCATION))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)
}

async fn sync_acc(
    stranger: &Account,
    acc: &AccountId,
    deposit: u128,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(stranger
        .call(acc, "sync_platform_config")
        .deposit(NearToken::from_yoctonear(deposit))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?)
}

/// A predecessor owner call (1 yocto).
async fn owner_do(u: &User, method: &str, args: Value, tgas: u64) -> anyhow::Result<ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

/// A device `execute` of controls.
async fn dev_do(env: &Env, u: &User, ops: Value) -> anyhow::Result<ExecutionFinalResult> {
    let id = format!("c{}", env.now_ns().await?);
    env.exec(&u.device, &u.account, ops, &id, 0).await
}

async fn pstate(env: &Env, acc: &AccountId) -> anyhow::Result<Value> {
    Ok(env.worker.view(acc, "get_platform_state").await?.json()?)
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().map(|x| x.as_str().unwrap_or("").to_string()).collect()).unwrap_or_default()
}

fn pending_names(st: &Value) -> Vec<String> {
    st["pending"].as_array().unwrap().iter().map(|p| p["item"].as_str().unwrap().to_string()).collect()
}

fn tgas_total(r: &ExecutionFinalResult) -> f64 {
    r.total_gas_burnt.as_gas() as f64 / 1e12
}

/// A user whose account holds the factory-paid allocation; the stranger who syncs it.
async fn allocated_user(env: &Env, name: &str) -> anyhow::Result<(User, Account)> {
    let u = env.user(name, 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    ok(allocate(env, &u.account).await?)?;
    let stranger = sub(&env.root, &format!("{name}-s"), 10 * NEAR).await?;
    Ok((u, stranger))
}

/// A trading account for a signer-kind owner at `<label>.<factory>`, initialised as factory 1.3.0
/// would (`owner_auth`), with the factory-paid allocation.
async fn signer_ta(env: &Env, label: &str, s: &Signer) -> anyhow::Result<AccountId> {
    let f = env.factory.id();
    assert!(env.root.transfer_near(f, NearToken::from_near(31)).await?.is_success());
    let acc = env
        .factory
        .as_account()
        .create_subaccount(label)
        .initial_balance(NearToken::from_near(30))
        .transact()
        .await?
        .into_result()?;
    // NT_ACCOUNT_WASM swaps in another build (red runs), as for Env's accounts
    let code = std::env::var("NT_ACCOUNT_WASM").ok().map(std::fs::read).transpose()?;
    let c = deploy_code(&acc, &code.unwrap_or_else(|| out("trading_account"))).await?;
    let kind = serde_json::to_value(s.kind())?;
    ok(c.call("init")
        .args_json(json!({
            "owner": s.owner_id(),
            "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": env.fees.id()},
            "caps": caps_json((100 * NEAR, 100 * NEAR)),
            "dex_allowlist": [
                {"id": env.rhea.id(), "kind": "RheaClassic"},
                {"id": env.dcl.id(), "kind": "RheaDcl"},
                {"id": env.plach.id(), "kind": "Plach"},
            ],
            "wrap": env.wrap.id(),
            "automation": null,
            "owner_auth": {"kind": kind, "home": "Near"},
        }))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    ok(allocate(env, c.id()).await?)?;
    Ok(c.id().clone())
}

static RND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// `ops` signed by `s` for `acc` with a fresh nonce (Erc191 for a secp256k1 owner).
async fn sign(env: &Env, s: &Signer, acc: &AccountId, ops: &Value) -> anyhow::Result<MultiPayload> {
    sign_as(env, s, Standard::Erc191, acc, &s.owner_id(), ops).await
}

/// `ops` signed by `s` with `std` for `acc` as `signer_id` (a Named owner's backup key signs as the owner account).
async fn sign_as(
    env: &Env,
    s: &Signer,
    std: Standard,
    acc: &AccountId,
    signer_id: &str,
    ops: &Value,
) -> anyhow::Result<MultiPayload> {
    let now = env.now_ns().await?;
    let dl = (now + 600 * 1_000_000_000) / 1_000_000 * 1_000_000;
    let r = RND.fetch_add(1, std::sync::atomic::Ordering::SeqCst).to_le_bytes();
    let mut rnd = [0u8; 15];
    rnd[..8].copy_from_slice(&r);
    let auth: Value = env.worker.view(acc, "get_owner_auth").await?.json()?;
    let hex = auth["salt"].as_str().unwrap();
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap());
    Ok(s.sign_ops(
        std,
        &BodySpec {
            signer_id: signer_id.into(),
            verifying_contract: acc.to_string(),
            deadline_ns: dl,
            nonce: owner_auth::versioned_nonce(salt, dl, rnd),
            items_json: ops.to_string(),
        },
    ))
}

async fn submit(
    relayer: &Account,
    acc: &AccountId,
    mp: &MultiPayload,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(relayer
        .call(acc, "owner_signed")
        .args_json(json!({"signed": mp}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

fn oneclick_sec(extra: &str) -> Value {
    json!({"keys": [{"idx": 0, "key": MANAGER}, {"idx": 1, "key": extra}], "max_slippage_bps": 120, "max_loss_bps": 40})
}

/// F1: follow off (the device's opt-out): restrictions still apply, widening items are available
/// only (nothing pends), and a fee raise never pends.
#[tokio::test]
async fn follow_off_semantics() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "f1").await?;
    ok(dev_do(&env, &u, json!([{"SetFollow": {"on": false}}])).await?)?;
    let rhea = env.rhea.id().to_string();
    let r1 =
        json!([{"at": "1", "venues": {"id": rhea, "enabled": false}}, {"at": "1", "fee": {"fee_bps": 80}}]);
    publish(&env, &read(1, json!({"limits": {"sweep_batch": "64"}}), r1)).await?;
    ok(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
    let st = pstate(&env, &u.account).await?;
    assert_eq!(st["follow"], false);
    assert!(pending_names(&st).is_empty(), "available only: {st}");
    assert_eq!(st["fee_bps"], 80, "a restriction applies whatever the follow setting");
    assert!(st["restrictions"]["venues_off"].to_string().contains("0:enabled"));
    // the fee restriction lifted, the published fee back at 100: with follow off no raise pends
    let r2 = json!([{"at": "1", "venues": {"id": rhea, "enabled": false}}]);
    publish(&env, &read(2, json!({"limits": {"sweep_batch": "64"}, "fee": {"fee_bps": 100}}), r2)).await?;
    ok(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
    let st = pstate(&env, &u.account).await?;
    assert!(pending_names(&st).is_empty() && st["fee_bps"] == 80, "{st}");
    let limits: Vec<Value> = env.worker.view(&u.account, "get_limits").await?.json()?;
    assert_eq!(limits[4]["value"], "32", "sweep_batch never applied");
    Ok(())
}

/// F5: `owner_accept_config(section, hash)` stores the consent and starts the sync in the same
/// transaction (carrying the call's 1 yocto): the section applies at once, minus nothing here; an
/// unrelated restriction published meanwhile doesn't refuse it; the consent is consumed.
#[tokio::test]
async fn owner_accept_by_section_hash() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, _) = allocated_user(&env, "f5").await?;
    let oc = oneclick_sec(&key(7));
    let r = json!([{"at": "3", "venues": {"id": env.rhea.id(), "enabled": false}}]);
    publish(&env, &read(3, json!({"oneclick": oc}), r)).await?;
    let res =
        okr(owner_do(&u, "owner_accept_config", json!({"section": "oneclick", "hash": sec_hash(&oc)}), 200)
            .await?)?;
    assert!(res.logs().iter().any(|l| l.contains("\"consents_applied\":[\"oneclick\"]")), "{:?}", res.logs());
    let st = pstate(&env, &u.account).await?;
    assert_eq!(strs(&st["oneclick"]["keys"]), vec![MANAGER.to_string(), key(7)]);
    assert_eq!((st["oneclick"]["max_slippage_bps"].clone(), st["consents"].clone()), (json!(120), json!([])));
    println!("owner_accept_config + its sync: {:.1} TGas", tgas_total(&res));
    Ok(())
}

/// F5b: a consent is consumed when it applies: a later restriction of a home chain and its lift
/// never re-apply the chain without a new owner signature.
#[tokio::test]
async fn lift_never_reapplies_consumed_consent() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "f5b").await?;
    let home = json!({"chains": ["eth", "base", "sonic"]});
    publish(&env, &read(1, json!({"home": home}), json!([]))).await?;
    ok(owner_do(&u, "owner_accept_config", json!({"section": "home", "hash": sec_hash(&home)}), 200).await?)?;
    assert_eq!(strs(&pstate(&env, &u.account).await?["home"]), vec!["eth", "base", "sonic"]);
    let r = json!([{"at": "2", "home": {"chain": "sonic", "removed": true}}]);
    publish(&env, &read(2, json!({"home": home}), r)).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    publish(&env, &read(3, json!({"home": home}), json!([]))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    assert_eq!(strs(&pstate(&env, &u.account).await?["home"]), vec!["eth", "base"]);
    Ok(())
}

/// F5d: the owner re-sets a restricted 1Click key in its own config; later syncs of the same
/// restriction never strip it, a newer restriction of the key does.
#[tokio::test]
async fn owner_reset_survives_same_restriction() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "f5d").await?;
    let removed =
        |at: &str| json!({"at": at, "oneclick": {"key": {"idx": 0, "key": MANAGER}, "removed": true}});
    publish(&env, &read(5, json!({}), json!([removed("5")]))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    let own = json!({"keys": [MANAGER], "max_slippage_bps": 100, "intents": null, "max_loss_bps": 50});
    ok(owner_do(&u, "owner_set_oneclick_config", own, 30).await?)?;
    publish(&env, &read(6, json!({}), json!([removed("5")]))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    let mine: Value = env.worker.view(&u.account, "get_oneclick_config").await?.json()?;
    assert_eq!(strs(&mine["keys"]), vec![MANAGER.to_string()], "the owner's re-set survives");
    publish(&env, &read(7, json!({}), json!([removed("5"), removed("7")]))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    let mine: Value = env.worker.view(&u.account, "get_oneclick_config").await?.json()?;
    assert!(strs(&mine["keys"]).is_empty(), "a newer restriction strips it: {mine}");
    Ok(())
}

/// F6, F8c: a consent (explicit or carried) whose section is no longer published with the signed
/// hash is dropped at the sync (`config_consent_dropped`), nothing applied.
#[tokio::test]
async fn owner_accept_refuses_changed_section() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, _) = allocated_user(&env, "f6").await?;
    let signed_for = json!({"chains": ["eth", "sonic"]});
    publish(&env, &read(1, json!({"home": {"chains": ["eth", "zora"]}}), json!([]))).await?;
    let r = okr(owner_do(
        &u,
        "owner_accept_config",
        json!({"section": "home", "hash": sec_hash(&signed_for)}),
        200,
    )
    .await?)?;
    assert!(r.logs().iter().any(|l| l.contains("config_consent_dropped")), "{:?}", r.logs());
    let st = pstate(&env, &u.account).await?;
    assert!(!strs(&st["home"]).contains(&"zora".to_string()) && st["consents"] == json!([]));
    Ok(())
}

/// F8c: a carried consent for an item the DAO then changed is dropped, nothing applied.
#[tokio::test]
async fn carried_accept_withdrawn_dropped() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "f8c").await?;
    let oc = oneclick_sec(&key(7));
    let accept = json!({"section": "oneclick", "hash": sec_hash(&oc)});
    ok(owner_do(&u, "owner_set_follow", json!({"on": true, "accept": accept}), 30).await?)?;
    assert_eq!(pstate(&env, &u.account).await?["consents"][0]["section"], "oneclick");
    publish(&env, &read(1, json!({"oneclick": oneclick_sec(&key(8))}), json!([]))).await?;
    let r = okr(sync_acc(&stranger, &u.account, 0).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("config_consent_dropped")));
    let st = pstate(&env, &u.account).await?;
    assert_eq!(
        (strs(&st["oneclick"]["keys"]), st["consents"].clone()),
        (vec![MANAGER.to_string()], json!([]))
    );
    Ok(())
}

/// F7: owner-accept sections never apply by follow (nothing pends); their narrowing (a key
/// removed) applies to every account at once, follow on or off: fail closed.
#[tokio::test]
async fn oneclick_never_applies_by_follow() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "f7").await?;
    publish(
        &env,
        &read(1, json!({"oneclick": oneclick_sec(&key(7)), "home": {"chains": ["eth", "zora"]}}), json!([])),
    )
    .await?;
    ok(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
    let st = pstate(&env, &u.account).await?;
    assert!(pending_names(&st).is_empty(), "{st}");
    assert_eq!(strs(&st["oneclick"]["keys"]), vec![MANAGER.to_string()]);
    assert!(!strs(&st["home"]).contains(&"zora".to_string()));
    Ok(())
}

#[tokio::test]
async fn oneclick_key_removal_fails_closed() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (on, stranger) = allocated_user(&env, "f7on").await?;
    let (off, _) = allocated_user(&env, "f7off").await?;
    ok(dev_do(&env, &off, json!([{"SetFollow": {"on": false}}])).await?)?;
    let r = json!([{"at": "1", "oneclick": {"key": {"idx": 0, "key": MANAGER}, "removed": true}}]);
    publish(&env, &read(1, json!({}), r)).await?;
    for u in [&on, &off] {
        ok(sync_acc(&stranger, &u.account, 0).await?)?;
        let st = pstate(&env, &u.account).await?;
        assert!(strs(&st["oneclick"]["keys"]).is_empty(), "{st}");
        assert_eq!(st["oneclick_tombstones"], 1);
    }
    Ok(())
}

/// F8 (1Click key rotation): the DAO publishes the new key as an addition; the owner's consent
/// rides in its next owner signature (any op, here through owner_signed); the next sync applies it.
#[tokio::test]
async fn carried_accept_applies_on_next_sync() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let s = Signer::secp256k1("f8-k1");
    let acc = signer_ta(&env, "f8", &s).await?;
    let relayer = sub(&env.root, "relayer", 10 * NEAR).await?;
    let oc = oneclick_sec(&key(7));
    publish(&env, &read(1, json!({"oneclick": oc}), json!([]))).await?;
    let ops = json!([{"op": "set_follow", "on": true}, {"op": "accept", "section": "oneclick", "hash": sec_hash(&oc)}]);
    let r = okr(submit(&relayer, &acc, &sign(&env, &s, &acc, &ops).await?).await?)?;
    let signed_ev =
        r.logs().into_iter().find(|l| l.contains("\"event\":\"owner_signed\"")).unwrap().to_string();
    let ev: Value = serde_json::from_str(signed_ev.strip_prefix("EVENT_JSON:").unwrap())?;
    assert_eq!(ev["data"]["accept"]["section"], "oneclick");
    assert_eq!(pstate(&env, &acc).await?["consents"][0]["explicit"], false);
    ok(sync_acc(&relayer, &acc, 0).await?)?;
    let st = pstate(&env, &acc).await?;
    assert_eq!(
        (strs(&st["oneclick"]["keys"]), st["consents"].clone()),
        (vec![MANAGER.to_string(), key(7)], json!([]))
    );
    Ok(())
}

/// F8a: a NEAR-wallet owner's predecessor call carries the consent as an optional argument next
/// to its own (here a 1.6.0 method, owner_set_caps); stored at once, applied at the next sync.
#[tokio::test]
async fn carried_accept_predecessor_door() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "f8a").await?;
    let home = json!({"chains": ["eth", "zora"]});
    let args = json!({"caps": caps_json((2 * NEAR, 5 * NEAR)), "accept": {"section": "home", "hash": sec_hash(&home)}});
    let r = okr(owner_do(&u, "owner_set_caps", args, 30).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("config_consent_stored")));
    assert_eq!(pstate(&env, &u.account).await?["consents"][0]["section"], "home");
    publish(&env, &read(1, json!({"home": home}), json!([]))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    assert_eq!(strs(&pstate(&env, &u.account).await?["home"]), vec!["eth", "zora"]);
    Ok(())
}

/// F8b: the carried accept rides with a signed `Upgrade` (which still stands alone: the accept is
/// not an op); the factory-approved upgrade runs, `migrate` keeps the consent, the next sync
/// applies it.
#[tokio::test]
async fn carried_accept_with_signed_upgrade() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let s = Signer::secp256k1("f8b-k1");
    let acc = signer_ta(&env, "f8b", &s).await?;
    let relayer = sub(&env.root, "relayer", 10 * NEAR).await?;
    let v2 = env.deploy_global(out("trading_account_upgrade_test")).await?;
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": v2, "signed_code": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let oc = oneclick_sec(&key(7));
    let ops = json!([{"op": "upgrade", "code_hash": v2}, {"op": "accept", "section": "oneclick", "hash": sec_hash(&oc)}]);
    ok(submit(&relayer, &acc, &sign(&env, &s, &acc, &ops).await?).await?)?;
    assert_eq!(env.config(&acc).await?["version"], "upgrade-test");
    assert_eq!(pstate(&env, &acc).await?["consents"][0]["section"], "oneclick", "kept by migrate");
    publish(&env, &read(1, json!({"oneclick": oc}), json!([]))).await?;
    ok(sync_acc(&relayer, &acc, 0).await?)?;
    assert_eq!(strs(&pstate(&env, &acc).await?["oneclick"]["keys"]), vec![MANAGER.to_string(), key(7)]);
    Ok(())
}

/// F8e: an owner who stored its own 1Click config (the 2026-10-03 signers) carries the consent
/// with `clear_oneclick: true`: the sync drops `1c` and keeps the stricter bounds of the two.
#[tokio::test]
async fn carried_accept_clears_override() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "f8e").await?;
    let own = json!({"keys": [MANAGER], "max_slippage_bps": 90, "intents": null, "max_loss_bps": 45});
    ok(owner_do(&u, "owner_set_oneclick_config", own, 30).await?)?;
    let oc = oneclick_sec(&key(7));
    let accept = json!({"section": "oneclick", "hash": sec_hash(&oc), "clear_oneclick": true});
    ok(owner_do(&u, "owner_set_follow", json!({"on": true, "accept": accept}), 30).await?)?;
    publish(&env, &read(1, json!({"oneclick": oc}), json!([]))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    let mine: Value = env.worker.view(&u.account, "get_oneclick_config").await?.json()?;
    assert_eq!(mine, Value::Null, "1c cleared");
    let st = pstate(&env, &u.account).await?;
    assert_eq!(strs(&st["oneclick"]["keys"]), vec![MANAGER.to_string(), key(7)]);
    assert_eq!(
        (st["oneclick"]["max_slippage_bps"].clone(), st["oneclick"]["max_loss_bps"].clone()),
        (json!(90), json!(40))
    );
    Ok(())
}

/// F11: a veto by identity survives a re-publication with a trivial change. C70-22 (no waits): a
/// widening the account follows applies at the sync that reads it (the limit here), so the item a
/// device veto stops is the one that still pends, a fee raise (T3's 30-day notice).
#[tokio::test]
async fn veto_survives_trivial_republication() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "f11").await?;
    publish(&env, &read(1, json!({"fee": {"fee_bps": 50}}), json!([]))).await?;
    ok(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
    publish(&env, &read(2, json!({"limits": {"sweep_batch": "64"}, "fee": {"fee_bps": 80}}), json!([])))
        .await?;
    ok(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
    let st = pstate(&env, &u.account).await?;
    assert_eq!(
        (pending_names(&st), st["fee_bps"].clone()),
        (vec!["fee:fee_bps".to_string()], json!(50)),
        "{st}"
    );
    let limits: Vec<Value> = env.worker.view(&u.account, "get_limits").await?.json()?;
    assert_eq!(limits[4]["value"], "64", "the limit applied at once");
    let r = okr(dev_do(&env, &u, json!([{"VetoConfig": {"items": ["fee:fee_bps"]}}])).await?)?;
    println!("device VetoConfig: {:.1} TGas", tgas_total(&r));
    publish(&env, &read(3, json!({"limits": {"sweep_batch": "64"}, "fee": {"fee_bps": 79}}), json!([])))
        .await?;
    ok(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
    let st = pstate(&env, &u.account).await?;
    assert!(pending_names(&st).is_empty() && st["fee_bps"] == 50, "{st}");
    assert_eq!(strs(&st["vetoes"]), vec!["fee:fee_bps"]);
    Ok(())
}

/// F17 (and F16 through the device): the owner enables a venue the platform switched off, for
/// its own account (bound to that restriction at the account's read); the device switches a
/// venue off and back to Platform, never lifting the platform's switch-off.
#[tokio::test]
async fn owner_enables_platform_off_venue() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "f17").await?;
    let dcl = env.dcl.id().to_string();
    publish(&env, &read(4, json!({}), json!([{"at": "4", "venues": {"id": dcl, "enabled": false}}]))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    let ids = |v: &Vec<Value>| v.iter().map(|x| x["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let v: Vec<Value> = env.worker.view(&u.account, "get_venues").await?.json()?;
    assert!(!ids(&v).contains(&dcl));
    let r = okr(dev_do(&env, &u, json!([{"DisableVenue": {"id": dcl, "off": false}}])).await?)?;
    println!("device DisableVenue: {:.1} TGas", tgas_total(&r));
    let v: Vec<Value> = env.worker.view(&u.account, "get_venues").await?.json()?;
    assert!(!ids(&v).contains(&dcl), "back to Platform enables nothing");
    ok(owner_do(&u, "owner_venue_override", json!({"id": dcl, "state": "Enabled", "seq": "4"}), 30).await?)?;
    let v: Vec<Value> = env.worker.view(&u.account, "get_venues").await?.json()?;
    assert!(ids(&v).contains(&dcl));
    let st = pstate(&env, &u.account).await?;
    assert_eq!(
        (st["overrides"][0]["state"].clone(), st["overrides"][0]["bound_seq"].clone()),
        (json!("owner_on"), json!("4"))
    );
    Ok(())
}

/// R2 (C5): the owner overrides a feature switch-off for its own account.
#[tokio::test]
async fn owner_feature_override() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "c5").await?;
    publish(&env, &read(2, json!({}), json!([{"at": "2", "features": {"bit": 1, "on": false}}]))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    assert!(!strs(&pstate(&env, &u.account).await?["features_on"]).contains(&"CHAIN_ORDERS".to_string()));
    ok(owner_do(&u, "owner_feature_override", json!({"bit": 1, "state": "Enabled", "seq": "2"}), 30).await?)?;
    assert!(strs(&pstate(&env, &u.account).await?["features_on"]).contains(&"CHAIN_ORDERS".to_string()));
    fails_with(
        &owner_do(&u, "owner_feature_override", json!({"bit": 9, "state": "Enabled", "seq": "2"}), 30)
            .await?,
        "E_FEATURE",
    );
    Ok(())
}

/// R3: a relayer key the account applied (here through an explicit accept of the relayer
/// section: an explicit accept may name any section) and the platform then refused: the owner
/// allows it for its own account, bound to the refusal; contract-side only, the key is kept.
#[tokio::test]
async fn owner_relayer_override_allows() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "r3").await?;
    let rel = json!({"keys": [{"idx": 40, "key": key(1)}]});
    publish(&env, &read(1, json!({"relayer": rel}), json!([]))).await?;
    ok(owner_do(&u, "owner_accept_config", json!({"section": "relayer:0", "hash": rel_hash(&rel)}), 200)
        .await?)?;
    // the 1-yocto sync can't pay the addition's growth (the consent's freed bytes are no credit,
    // review N3): the consent waits for a paid sync
    assert_eq!(pstate(&env, &u.account).await?["consents"][0]["section"], "relayer:0");
    ok(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
    assert_eq!(pstate(&env, &u.account).await?["consents"], json!([]));
    let r = json!([{"at": "2", "relayer": {"key": key(1), "idx": 40, "refused": true}}]);
    publish(&env, &read(2, json!({"relayer": rel}), r)).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    assert_eq!(pstate(&env, &u.account).await?["restrictions"]["keys_refused"], json!([40]));
    ok(owner_do(&u, "owner_relayer_override", json!({"public_key": key(1), "allow": true, "seq": "2"}), 30)
        .await?)?;
    let st = pstate(&env, &u.account).await?;
    let o = &st["overrides"][0];
    assert_eq!(
        (o["target"].clone(), o["state"].clone(), o["bound_seq"].clone()),
        (json!("relayer:40"), json!("owner_on"), json!("2"))
    );
    Ok(())
}

/// The ops of F19: (signed op, predecessor method, its args).
fn config_ops(dcl: &str) -> Vec<(Value, &'static str, Value)> {
    let home = json!({"chains": ["eth", "zora"]});
    vec![
        (json!({"op": "set_follow", "on": false}), "owner_set_follow", json!({"on": false})),
        (
            json!({"op": "veto_config", "items": ["limits:sweep_batch"]}),
            "owner_veto_config",
            json!({"items": ["limits:sweep_batch"]}),
        ),
        (
            json!({"op": "venue_override", "id": dcl, "state": "Enabled", "seq": "2"}),
            "owner_venue_override",
            json!({"id": dcl, "state": "Enabled", "seq": "2"}),
        ),
        (
            json!({"op": "feature_override", "bit": 2, "state": "Disabled"}),
            "owner_feature_override",
            json!({"bit": 2, "state": "Disabled"}),
        ),
        (json!({"op": "clear_oneclick_config"}), "owner_clear_oneclick_config", json!({})),
        (
            json!({"op": "accept_config", "section": "home", "hash": sec_hash(&home)}),
            "owner_accept_config",
            json!({"section": "home", "hash": sec_hash(&home)}),
        ),
        (json!({"op": "lift_veto", "all": true}), "owner_lift_veto", json!({"all": true})),
        (json!({"op": "set_follow", "on": true}), "owner_set_follow", json!({"on": true})),
    ]
}

/// F19: every new owner op runs on both owner doors on a real chain with the same result (a
/// NEAR-wallet owner through the predecessor methods, a signer-kind owner through owner_signed),
/// and the predecessor door's gas per method.
#[tokio::test]
async fn config_owner_ops_both_doors() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, _) = allocated_user(&env, "f19").await?;
    let s = Signer::secp256k1("f19-k1");
    let acc = signer_ta(&env, "f19s", &s).await?;
    let relayer = sub(&env.root, "relayer", 10 * NEAR).await?;
    let dcl = env.dcl.id().to_string();
    let r = json!([{"at": "2", "venues": {"id": dcl, "enabled": false}}]);
    publish(&env, &read(2, json!({"home": {"chains": ["eth", "zora"]}}), r)).await?;
    for a in [&u.account, &acc] {
        ok(sync_acc(&relayer, a, 0).await?)?;
    }
    let comparable = |st: &Value| {
        let mut st = st.clone();
        st.as_object_mut().unwrap().remove("platform_paid");
        st
    };
    for (op, method, args) in config_ops(&dcl) {
        let p = okr(owner_do(&u, method, args, 200).await?)?;
        ok(submit(&relayer, &acc, &sign(&env, &s, &acc, &json!([op])).await?).await?)?;
        println!("{method}: {:.1} TGas (predecessor door, tx total)", tgas_total(&p));
        assert_eq!(
            comparable(&pstate(&env, &u.account).await?),
            comparable(&pstate(&env, &acc).await?),
            "{method}"
        );
    }
    let st = pstate(&env, &acc).await?;
    assert_eq!((st["follow"].clone(), st["cosign"].clone()), (json!(true), json!(false)));
    assert_eq!(strs(&st["home"]), vec!["eth", "zora"]);
    Ok(())
}

/// F20: a signed config op replayed is refused by the owner-auth nonce store.
#[tokio::test]
async fn config_owner_op_replay_refused() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let s = Signer::secp256k1("f20-k1");
    let acc = signer_ta(&env, "f20", &s).await?;
    let relayer = sub(&env.root, "relayer", 10 * NEAR).await?;
    let mp = sign(&env, &s, &acc, &json!([{"op": "set_follow", "on": false}])).await?;
    ok(submit(&relayer, &acc, &mp).await?)?;
    let mp2 = sign(&env, &s, &acc, &json!([{"op": "set_follow", "on": true}])).await?;
    ok(submit(&relayer, &acc, &mp2).await?)?;
    fails_with(&submit(&relayer, &acc, &mp).await?, "E_NONCE_USED");
    assert_eq!(pstate(&env, &acc).await?["follow"], true, "the replay changed nothing");
    Ok(())
}

/// The TA side of the factory-paid allocation: `request_allocation` calls the factory's
/// `allocate_config` (factory 1.3.x has none: its receipt fails, nothing changes on the TA; the
/// round trip is WP8's); `receive_allocation` only from the factory, once, paid by its deposit.
#[tokio::test]
async fn allocation_requested_and_received() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let u = env.user("alloc", 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    factory_130(&env).await?;
    let stranger = sub(&env.root, "stranger", 10 * NEAR).await?;
    // UNR-D-01 (2A): funded unallocated accounts self-allocate directly inside `request_allocation`
    // (`platform_paid == "0"`) without calling factory 1.3.0's missing `allocate_config`.
    let r = okr(stranger.call(&u.account, "request_allocation").gas(Gas::from_tgas(50)).transact().await?)?;
    assert!(r.receipt_failures().is_empty(), "{:?}", r.receipt_failures());
    let st = pstate(&env, &u.account).await?;
    assert_eq!((st["allocated"].clone(), st["platform_paid"].clone()), (json!(true), json!("0")));
    fails_with(
        &stranger.call(&u.account, "request_allocation").gas(Gas::from_tgas(50)).transact().await?,
        "E_ALLOCATED",
    );
    fails_with(&allocate(&env, &u.account).await?, "E_ALLOCATED");

    // Low-balance account cannot self-allocate: `receive_allocation` remains gated to factory (`E_NOT_FACTORY`)
    // and succeeds when caller/factory provides ALLOCATION.
    let u_low = env.user("alloclow", NEAR, (NEAR / 10, NEAR / 5)).await?;
    let va = env.worker.view_account(&u_low.account).await?;
    let liq = va.balance.as_yoctonear().saturating_sub(u128::from(va.storage_usage) * 10u128.pow(19));
    let pull = liq.saturating_sub(RESERVE + NEAR / 1_000);
    ok(u_low
        .owner
        .call(&u_low.account, "owner_withdraw")
        .args_json(json!({"token": null, "amount": pull.to_string(), "to": u_low.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    // With ~0.001 NEAR surplus (< ALLOCATION), `request_allocation` routes to factory (`allocate_config`,
    // which is absent on factory 1.3.0), leaving the account unallocated for `receive_allocation`.
    let _ = stranger.call(&u_low.account, "request_allocation").gas(Gas::from_tgas(50)).transact().await?;
    assert_eq!(pstate(&env, &u_low.account).await?["allocated"], json!(false));
    let r = stranger
        .call(&u_low.account, "receive_allocation")
        .deposit(NearToken::from_yoctonear(ALLOCATION))
        .transact()
        .await?;
    fails_with(&r, "E_NOT_FACTORY");
    let usage = env.worker.view_account(&u_low.account).await?.storage_usage;
    let r = okr(allocate(&env, &u_low.account).await?)?;
    let added = env.worker.view_account(&u_low.account).await?.storage_usage - usage;
    println!("receive_allocation: {:.1} TGas; adds {added} B ({:.5} N)", tgas_total(&r), added as f64 / 1e5);
    let st = pstate(&env, &u_low.account).await?;
    assert_eq!(
        (st["allocated"].clone(), st["platform_paid"].clone()),
        (json!(true), json!(ALLOCATION.to_string()))
    );
    assert!((added as u128) * 10u128.pow(19) <= ALLOCATION);
    Ok(())
}

/// The worst gas of each new method, as the tx's total burnt gas: the largest veto set in one
/// call, lifting it all, follow off dropping pending items, every override, the device's four
/// controls in one execute. Printed for the report; each well under the 300 TGas a tx may attach.
#[tokio::test]
async fn controls_gas() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "gas5c").await?;
    let venues: Vec<Value> =
        (0..40).map(|i| json!({"id": format!("v{i:02}.near"), "idx": i, "family": "RheaDcl"})).collect();
    let r = json!([{"at": "2", "venues": {"id": env.dcl.id(), "enabled": false}},
                   {"at": "2", "features": {"bit": 1, "on": false}}]);
    publish(&env, &read(2, json!({"venues": venues, "limits": {"sweep_batch": "64"}}), r)).await?;
    ok(sync_acc(&stranger, &u.account, NEAR / 5).await?)?;
    let pending = pending_names(&pstate(&env, &u.account).await?).len();
    let mut rows: Vec<(String, f64)> = vec![];
    let mut row = |name: &str, r: &ExecutionFinalResult| rows.push((name.to_string(), tgas_total(r)));
    let r = okr(dev_do(
        &env,
        &u,
        json!([{"VetoConfig": {"all": true}}, {"SetFollow": {"on": false}},
                                        {"DisableVenue": {"id": env.rhea.id(), "off": true}}]),
    )
    .await?)?;
    row(&format!("execute: VetoConfig all ({pending} pending) + SetFollow off + DisableVenue"), &r);
    // MAX_VETOES is 600 since C70-77 (the registry bound, ta-170-config-pages.md §3.5; was 200): filled in calls of
    // at most 200
    let items: Vec<String> = (0..MAX_VETOES - pending).map(|i| format!("venues:w{i:03}.near")).collect();
    for (n, c) in items.chunks(200).enumerate() {
        let r = okr(owner_do(&u, "owner_veto_config", json!({"items": c}), 300).await?)?;
        row(
            &format!(
                "owner_veto_config, call {} of {} (to the {MAX_VETOES}-identity bound)",
                n + 1,
                items.len().div_ceil(200)
            ),
            &r,
        );
    }
    let r = okr(owner_do(&u, "owner_set_follow", json!({"on": true}), 30).await?)?;
    row("owner_set_follow", &r);
    // review N7: a sync over the 40-venue read with the veto set full (MAX_VETOES identities), follow on
    assert_eq!(strs(&pstate(&env, &u.account).await?["vetoes"]).len(), MAX_VETOES);
    let r = okr(sync_acc(&stranger, &u.account, NEAR / 5).await?)?;
    let cb = callback_tgas(&r);
    println!(
        "{cb:>7.1} TGas  sync callback with a full {MAX_VETOES}-identity veto set (40 venues published)"
    );
    assert!(cb <= CALLBACK_TARGET_TGAS as f64, "{cb}");
    row("sync_platform_config with a full veto set", &r);
    let r = okr(owner_do(&u, "owner_lift_veto", json!({"all": true}), 300).await?)?;
    row(&format!("owner_lift_veto all ({MAX_VETOES})"), &r);
    let r = okr(owner_do(
        &u,
        "owner_venue_override",
        json!({"id": env.dcl.id(), "state": "Enabled", "seq": "2"}),
        30,
    )
    .await?)?;
    row("owner_venue_override (bound)", &r);
    let r =
        okr(owner_do(&u, "owner_feature_override", json!({"bit": 1, "state": "Enabled", "seq": "2"}), 30)
            .await?)?;
    row("owner_feature_override (bound)", &r);
    // an allow that read an older seq than the account holds starts a sync in the same call
    // an allow that read an older seq than a restriction of its kind: refused at the door
    let r =
        okr(owner_do(&u, "owner_feature_override", json!({"bit": 1, "state": "Enabled", "seq": "1"}), 300)
            .await?)?;
    assert!(r.logs().iter().any(|l| l.contains("config_override_refused")));
    row("owner_feature_override (stale read: refused)", &r);
    let r =
        owner_do(&u, "owner_relayer_override", json!({"public_key": key(1), "allow": true, "seq": "2"}), 30)
            .await?;
    fails_with(&r, "E_UNKNOWN_KEY");
    row("owner_relayer_override (refused path)", &r);
    let r = okr(owner_do(&u, "owner_clear_oneclick_config", json!({}), 30).await?)?;
    row("owner_clear_oneclick_config", &r);
    let acc = json!({"section": "oneclick", "hash": bs58::encode([3u8; 32]).into_string()});
    let r = okr(owner_do(&u, "owner_set_follow", json!({"on": true, "accept": acc}), 30).await?)?;
    row("owner_set_follow + carried accept", &r);
    let r = okr(owner_do(
        &u,
        "owner_accept_config",
        json!({"section": "home", "hash": bs58::encode([4u8; 32]).into_string()}),
        300,
    )
    .await?)?;
    row("owner_accept_config (+ its sync over 40 venues)", &r);
    for (n, g) in &rows {
        println!("{g:>7.1} TGas  {n}");
        assert!(*g < 300.0, "{n}: {g}");
    }
    Ok(())
}

/// Review Major 1 / third pass Minor on a real chain: DCL paused at seq 10, the owner's screen
/// read 10; ops escalate with `supersede` at 12 and the account syncs before the owner's allow
/// lands. The account holds a venue restriction newer than that read, so the allow is refused at
/// the door (`config_override_refused{stale}`), nothing changes, no sync runs, the call succeeds.
#[tokio::test]
async fn review_m11_escalation_race_on_chain() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "m11").await?;
    let dcl = env.dcl.id().to_string();
    let off = |at: &str| json!([{"at": at, "venues": {"id": dcl, "enabled": false}}]);
    publish(&env, &read(10, json!({}), off("10"))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    publish(&env, &read(12, json!({}), off("12"))).await?;
    ok(sync_acc(&stranger, &u.account, 0).await?)?;
    for tgas in [30, 200] {
        let args = json!({"id": dcl, "state": "Enabled", "seq": "10"});
        let r = okr(owner_do(&u, "owner_venue_override", args, tgas).await?)?;
        assert!(r.logs().iter().any(|l| l.contains("\"reason\":\"stale\"")), "{:?}", r.logs());
        assert_eq!(r.receipt_outcomes().len(), 1, "no sync");
        println!(
            "owner_venue_override (stale read, {tgas} TGas attached: refused): {:.1} TGas",
            tgas_total(&r)
        );
    }
    let v: Vec<Value> = env.worker.view(&u.account, "get_venues").await?.json()?;
    assert!(!v.iter().any(|x| x["id"] == dcl), "still off");
    assert_eq!(pstate(&env, &u.account).await?["overrides"], json!([]));
    Ok(())
}

/// Review N2 on a real chain: an owner withdraw of every free yocto that carries a consent. The
/// consent is stored after the body, from what liquid NEAR is left, so the withdraw succeeds and
/// the consent is refused for storage (named); before, it was stored first and the withdraw failed
/// for its ~80 B (LackBalanceForState).
#[tokio::test]
async fn carried_accept_never_fails_a_full_withdraw() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let u = env.user("n2", 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let bob = sub(&env.root, "bob", NEAR).await?;
    let v = env.worker.view_account(&u.account).await?;
    let free = v.balance.as_yoctonear() - v.storage_usage as u128 * 10u128.pow(19);
    let accept = json!({"section": "oneclick", "hash": bs58::encode([1u8; 32]).into_string()});
    let args = json!({"token": null, "amount": free.to_string(), "to": bob.id(), "accept": accept});
    let r = okr(owner_do(&u, "owner_withdraw", args, 100).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("\"reason\":\"storage\"")), "{:?}", r.logs());
    assert_eq!(pstate(&env, &u.account).await?["consents"], json!([]));
    Ok(())
}

/// 5c re-check Minor on a real chain: an envelope of an explicit accept then three
/// withdraw_via_intents at 240-280 TGas. The one sync the accept wants starts only after every op,
/// if the gas left covers it, so owner_signed never fails GasExceeded.
#[tokio::test]
async fn signed_sync_starts_after_every_op_on_chain() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let s = Signer::secp256k1("rc-k1");
    let acc = signer_ta(&env, "rc", &s).await?;
    let relayer = sub(&env.root, "relayer", 10 * NEAR).await?;
    publish(&env, &read(12, json!({}), json!([]))).await?;
    for (n, tgas) in [240u64, 260, 280].into_iter().enumerate() {
        let w = |d: &str| {
            json!({"op": "withdraw_via_intents", "token": env.wrap.id(), "amount": "3",
                   "deposit_address": format!("{d}{n}").repeat(32)})
        };
        let accept =
            json!({"op": "accept_config", "section": "home", "hash": bs58::encode([3u8; 32]).into_string()});
        let ops = json!([accept, w("a"), w("c"), w("e")]);
        let mp = sign(&env, &s, &acc, &ops).await?;
        let r = relayer
            .call(&acc, "owner_signed")
            .args_json(json!({"signed": mp}))
            .gas(Gas::from_tgas(tgas))
            .transact()
            .await?;
        assert!(r.is_success(), "{tgas} TGas: {:?}", r.clone().into_result().err());
        let sync = r.logs().into_iter().find(|l| l.contains("config_owner_sync")).unwrap().to_string();
        println!("{tgas} TGas: owner_signed ok, {sync}");
    }
    Ok(())
}

// ======================= 5d: the effective config at dispatch =======================

/// The automation (relayer) key of `u`, installed by its owner.
async fn relayer_of(env: &Env, u: &User) -> anyhow::Result<Account> {
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    ok(owner_do(
        u,
        "owner_set_automation_key",
        json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}),
        50,
    )
    .await?)?;
    Ok(Account::from_secret_key(u.account.clone(), sk, &env.worker))
}

/// A buy order of `amount` wNEAR for MEME on `dexes`, placed by the device.
async fn place_buy(env: &Env, u: &User, amount: u128, dexes: Value) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let r = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": amount.to_string(),
            "min_out": "1", "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(), "dexes": dexes}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    Ok(r.json::<String>()?.parse()?)
}

async fn fire(by: &Account, u: &User, id: u64, ops: Value) -> anyhow::Result<ExecutionFinalResult> {
    Ok(by
        .call(&u.account, "execute_order")
        .args_json(json!({"order_id": id.to_string(), "ops": ops, "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

/// Requirement B and V13 on a real chain: the platform switches the DCL venue off; the sync's
/// event names it; an armed buy whose `dexes` list DCL and Rhea is refused through DCL by name
/// (`E_VENUE_OFF:<dcl>:enabled`) and fills through Rhea; `get_effective_venues` shows exactly that.
#[tokio::test]
async fn d5_switched_off_venue_refused_by_name_second_venue_fills() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) = allocated_user(&env, "d5b").await?;
    let relayer = relayer_of(&env, &u).await?;
    let dcl = env.dcl.id().to_string();
    let amount = NEAR / 10;
    let ids = [
        place_buy(&env, &u, amount, json!([dcl, env.rhea.id()])).await?,
        place_buy(&env, &u, amount, json!([dcl, env.rhea.id()])).await?,
    ];
    publish(&env, &read(2, json!({}), json!([{"at": "2", "venues": {"id": dcl, "enabled": false}}]))).await?;
    let r = okr(sync_acc(&stranger, &u.account, 0).await?)?;
    let synced = r.logs().into_iter().find(|l| l.contains("config_synced")).unwrap().to_string();
    assert!(synced.contains(&format!("\"venues_off\":[\"{dcl}:enabled\"]")), "{synced}");
    let v: Vec<Value> = env.worker.view(&u.account, "get_effective_venues").await?.json()?;
    let row = v.iter().find(|x| x["id"] == dcl.as_str()).unwrap();
    assert_eq!((row["enabled"].clone(), row["relayer"].clone()), (json!(false), json!(true)));
    let via_dcl = json!([{"NearDeposit": {"amount": amount.to_string()}},
        {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": dcl, "amount": amount.to_string(),
         "msg": json!({"Swap": {"pool_ids": [format!("{}|{}|2000", env.wrap.id(), env.meme.id())],
                "output_token": env.meme.id(), "min_output_amount": "1"}}).to_string(),
         "gas": (100 * TGAS).to_string()}}]);
    fails_with(&fire(&relayer, &u, ids[0], via_dcl).await?, &format!("E_VENUE_OFF:{dcl}:enabled"));
    let r = okr(fire(&relayer, &u, ids[1], env.buy_ops(amount, 1, true)).await?)?;
    println!("relayer fire through the second venue: {:.1} TGas", tgas_total(&r));
    assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{:?}", r.logs());
    Ok(())
}

/// The gas a dispatch pays for reading the effective config: a device buy, a placement and a
/// relayer buy fire, on a fresh account (no record) and after the factory's allocation and a synced
/// config v1 (the records every dispatch reads at their usual size). Run against another build with
/// NT_ACCOUNT_WASM to compare.
#[tokio::test]
async fn d5_dispatch_gas() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let (u, stranger) =
        (env.user("d5g", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?, sub(&env.root, "d5g-s", 10 * NEAR).await?);
    let relayer = relayer_of(&env, &u).await?;
    let amount = NEAR / 10;
    for (n, label) in ["fresh", "allocated + v1"].into_iter().enumerate() {
        if n == 1 {
            ok(allocate(&env, &u.account).await?)?;
            publish(&env, &read(1, json!({}), json!([]))).await?;
            ok(sync_acc(&stranger, &u.account, 0).await?)?;
        }
        let r = okr(env
            .exec(&u.device, &u.account, env.buy_ops(amount, 1, true), &format!("g{n}"), 2 * NEAR)
            .await?)?;
        let exec = r.receipt_outcomes().first().map(|o| o.gas_burnt.as_gas() as f64 / 1e12).unwrap_or(0.0);
        let p = okr(u
            .device
            .call(&u.account, "place_order")
            .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": amount.to_string(),
                "min_out": "1", "trigger_meta": "{\"kind\":\"limit\"}",
                "expires_at_ns": (env.now_ns().await? + 3_600_000_000_000).to_string(), "dexes": [env.rhea.id()]}))
            .gas(Gas::from_tgas(30))
            .transact()
            .await?)?;
        let place = p.receipt_outcomes().first().map(|o| o.gas_burnt.as_gas() as f64 / 1e12).unwrap_or(0.0);
        let id: u64 = p.json::<String>()?.parse()?;
        let f = okr(fire(&relayer, &u, id, env.buy_ops(amount, 1, true)).await?)?;
        let first = f.receipt_outcomes().first().map(|o| o.gas_burnt.as_gas() as f64 / 1e12).unwrap_or(0.0);
        println!(
            "dispatch gas ({label}): execute receipt {exec:.3} TGas, place_order receipt {place:.3} TGas, execute_order receipt {first:.3} TGas (fire total {:.2})",
            tgas_total(&f)
        );
    }
    Ok(())
}

/// A Chain order with a stored `max_out` (the worst case for every walk: `get_orders` and
/// `migrate` read its `via`, a prune removes three records) with a `meta`-byte trigger, expiring
/// at `exp`, placed by the device at `tgas` prepaid.
async fn place_walk_order(
    env: &Env,
    u: &User,
    meta: usize,
    exp: u64,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    let dcl = env.dcl.id().to_string();
    Ok(u.device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": "1000", "min_out": "1",
            "trigger_meta": "x".repeat(meta), "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id(), dcl], "max_out": "2",
            "via": {"q": "zec.omft.near", "leg1_dex": env.rhea.id(), "leg2_dex": dcl, "min_mid": "1", "max_mid": "2"}}))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

fn first_receipt_tgas(r: &ExecutionFinalResult) -> f64 {
    r.receipt_outcomes().first().map(|o| o.gas_burnt.as_gas() as f64 / 1e12).unwrap_or(0.0)
}

/// lib.rs `ORDERS_PAGE_MAX`: the most orders one `get_orders` page returns (C70-29).
const ORDERS_PAGE_MAX: u32 = 256;

fn row_id(o: &Value) -> u64 {
    o["id"].as_str().unwrap().parse().unwrap()
}

/// One `get_orders` page of `acc` (C70-29: ids >= `from`, at most `limit`).
async fn orders_page(env: &Env, acc: &AccountId, from: u64, limit: u32) -> anyhow::Result<Vec<Value>> {
    Ok(env
        .worker
        .view(acc, "get_orders")
        .args_json(json!({"from": from.to_string(), "limit": limit}))
        .await?
        .json()?)
}

/// Every stored order of `acc` (live and expired), page by page at `limit` from id 0, the walk an executor runs:
/// the next page starts at the last id + 1, a short page is the last. Stops after 2 pages more than 1,024 orders
/// need (code that ignores the page arguments returns the whole list on every page).
async fn orders_walk(env: &Env, acc: &AccountId, limit: u32) -> anyhow::Result<Vec<Value>> {
    let (mut all, mut from) = (vec![], 0u64);
    for _ in 0..1_024 / limit + 2 {
        let p = orders_page(env, acc, from, limit).await?;
        let short = p.len() < limit as usize;
        from = p.last().map_or(from, |o| row_id(o) + 1);
        all.extend(p);
        if short {
            break;
        }
    }
    Ok(all)
}

/// The ids of `u`'s stored orders (live and expired), every page.
async fn order_ids(env: &Env, u: &User) -> anyhow::Result<Vec<u64>> {
    Ok(orders_walk(env, &u.account, ORDERS_PAGE_MAX).await?.iter().map(row_id).collect())
}

/// O-08's bounded prune (the contracts lane, 2026-10-05), red on 07fb1046 (NT_ACCOUNT_WASM): 128
/// expired orders of the config v1 worst case (Chain orders with max_out, 512 B triggers), then one
/// placement at the client's 30 TGas prepay. 07fb1046 (as 1.6.0) removes every expired order and
/// runs out of gas (~38 TGas); the bounded prune removes exactly 32, the oldest expiry first, ties
/// by order id (here all 128 share one expiry: ids 1..=32).
#[tokio::test]
async fn o08_a_30_tgas_placement_at_128_expired_prunes_exactly_32() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let p = env.user("prune32", 20 * NEAR, (2 * NEAR, 100 * NEAR)).await?;
    ok(allocate(&env, &p.account).await?)?;
    let soon = env.now_ns().await? + 600_000_000_000;
    for _ in 0..128 {
        ok(place_walk_order(&env, &p, 512, soon, 30).await?)?;
    }
    while env.now_ns().await? <= soon {
        env.worker.fast_forward(200).await?;
    }
    let far = env.now_ns().await? + 30 * 24 * 3_600_000_000_000;
    let r = place_walk_order(&env, &p, 512, far, 30).await?;
    println!("a 30 TGas placement at 128 expired orders burns {:.2} TGas", first_receipt_tgas(&r));
    ok(r)?;
    let mut want: Vec<u64> = (33..=128).collect();
    want.push(129);
    assert_eq!(order_ids(&env, &p).await?, want, "exactly 32 pruned, ids 1..=32");
    Ok(())
}

/// Publishes `lim` as the limits section (seq `seq`), applied on `u` by its owner's explicit accept
/// and a sync; then the real factory back (owner_upgrade reads it).
async fn apply_limits(env: &Env, u: &User, stranger: &Account, seq: u64, lim: Value) -> anyhow::Result<()> {
    publish(env, &read(seq, json!({"limits": lim}), json!([]))).await?;
    ok(owner_do(u, "owner_accept_config", json!({"section": "limits", "hash": sec_hash(&lim)}), 200).await?)?;
    ok(sync_acc(stranger, &u.account, NEAR).await?)?;
    env.factory.as_account().deploy(&out("factory")).await?.into_result()?;
    Ok(())
}

// ======================= C70-29: 1,024 open orders =======================

const DAY_NS: u64 = 24 * 3_600_000_000_000;

/// The records of the worst-case order (`place_worst`): the order, its legs, its max_out and its leg-2 rate.
const WORST_RECS: [&[u8]; 4] = [b"o", b"ov", b"om", b"rr"];

/// The worst-case order for every walk (C70-29): a Chain order with its legs, a stored `max_out` and a leg-2
/// `rate` (`get_orders` reads each, `migrate` its legs, a prune removes each), with a `meta`-byte trigger, expiring
/// at `exp`, placed by the device at `tgas` prepaid.
async fn place_worst(
    env: &Env,
    u: &User,
    meta: usize,
    exp: u64,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    let dcl = env.dcl.id().to_string();
    Ok(u.device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": "1000", "min_out": "1",
            "trigger_meta": "x".repeat(meta), "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id(), dcl], "max_out": "2",
            "via": {"q": "zec.omft.near", "leg1_dex": env.rhea.id(), "leg2_dex": dcl, "min_mid": "1", "max_mid": "2",
                "rate": {"out": "1", "per": "1"}}}))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

/// Order `id`'s `WORST_RECS`, each read by its own key (a state view over 50 kB is refused).
async fn order_records(env: &Env, acc: &AccountId, id: u64) -> anyhow::Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut out = vec![];
    for p in WORST_RECS {
        let k = rec_key(p, id);
        let st = env.worker.view_state(acc).prefix(&k).await?;
        let v = st.get(&k).cloned().ok_or_else(|| anyhow::anyhow!("order {id}: no {p:?} record"))?;
        out.push((p.to_vec(), v));
    }
    Ok(out)
}

async fn raw_record(env: &Env, acc: &AccountId, k: &[u8]) -> anyhow::Result<Option<Vec<u8>>> {
    ceiling::raw_record(&env.worker, acc, k).await
}

async fn usage_room(env: &Env, acc: &AccountId, bytes: u64) -> anyhow::Result<()> {
    ceiling::usage_room(&env.worker, acc, bytes).await
}

async fn inject(env: &Env, u: &User, recs: &[(Vec<u8>, Vec<u8>)], n: u64, exp: u64) -> anyhow::Result<()> {
    ceiling::inject(&env.worker, &u.account, recs, n, exp).await
}

async fn seen_full(env: &Env, u: &User) -> anyhow::Result<()> {
    ceiling::seen_full(&env.worker, &u.account).await
}

/// The TGas burnt by the receipt that logged `event`, contract loading at this build's size excluded (35,445,963
/// gas + 1,089,295 gas per byte, protocol 86): what a fixed callback budget's `BURN_*` covers (v170_gas_key.rs).
fn own_burn(r: &ExecutionFinalResult, event: &str) -> f64 {
    let tag = format!("\"event\":\"{event}\"");
    let o =
        r.receipt_outcomes().iter().find(|o| o.logs.iter().any(|l| l.contains(&tag))).cloned().expect(event);
    let path = std::env::var("NT_ACCOUNT_WASM")
        .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../out/trading_account.wasm").into());
    let size = std::fs::metadata(path).unwrap().len();
    (o.gas_burnt.as_gas() as f64 - (35_445_963 + 1_089_295 * size) as f64) / 1e12
}

/// The TGas of the receipt that logged `event` (loading included).
fn event_tgas(r: &ExecutionFinalResult, event: &str) -> f64 {
    let tag = format!("\"event\":\"{event}\"");
    r.receipt_outcomes()
        .iter()
        .find(|o| o.logs.iter().any(|l| l.contains(&tag)))
        .map(|o| o.gas_burnt.as_gas() as f64 / 1e12)
        .expect(event)
}

/// C70-29 red test (sandbox half): an account holding 1,024 orders (the worst-case order, copies of order 1's
/// records) walked by `get_orders(from, limit)` pages: at 100 (a page that doesn't divide 1,024) and at the 256
/// maximum, every order exactly once, in id order; no arguments = the first 256 (every 1.6.0 caller); a limit past
/// the maximum is refused (`E_BAD_PAGE`). Red at 1cab637f3: the arguments are ignored, every page is the whole list.
#[tokio::test]
async fn c70_29_get_orders_pages_1024_orders_exactly_once() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let u = env.user("pg1024", 40 * NEAR, (2 * NEAR, 100 * NEAR)).await?;
    ok(allocate(&env, &u.account).await?)?;
    let far = env.now_ns().await? + 30 * DAY_NS;
    ok(place_worst(&env, &u, 512, far, 30).await?)?;
    let recs = order_records(&env, &u.account, 1).await?;
    inject(&env, &u, &recs, 1_023, far).await?;
    let want: Vec<u64> = (1..=1_024).collect();
    for limit in [100, ORDERS_PAGE_MAX] {
        let ids: Vec<u64> = orders_walk(&env, &u.account, limit).await?.iter().map(row_id).collect();
        assert_eq!(ids, want, "pages of {limit}");
    }
    let first: Vec<Value> = env.worker.view(&u.account, "get_orders").await?.json()?;
    let first: Vec<u64> = first.iter().map(row_id).collect();
    assert_eq!(first, (1..=256).collect::<Vec<u64>>(), "no arguments: the first page");
    let over =
        env.worker.view(&u.account, "get_orders").args_json(json!({"limit": ORDERS_PAGE_MAX + 1})).await;
    assert!(format!("{over:?}").contains("E_BAD_PAGE"), "{over:?}");
    Ok(())
}

/// The 1.7.0 clients' place_order prepay, TGas (CTO ruling 8 Nov, X70-38): the worst prune (32 orders holding builder
/// records, `c70_40_builder_at_every_ceiling`) needs, at 2 MB, the need / 0.7 rounded up. Its worst shape is a Chain
/// order naming MAX_ORDER_DEXES overlay label venues, its legs on two of them, each venue read as the dispatch reads
/// one (WP5b W1 records): 34.79; 34.79 / 0.7 -> 50 (W7b, 25 Nov; was 47 on 32.78, two base venues before W1's `vr`
/// reads)
const PLACE_ORDER_TGAS_170: u64 = 50;
/// lib.rs `MAX_ORDER_DEXES`: the most venues one order names.
const MAX_ORDER_DEXES: usize = 8;

/// C70-40, measured at every ceiling at once: 1,024 live worst-case orders, each with a builder record of a 64 B
/// account (`ob`; at dc8a88645 also 1,024 ids in `obi`), 256 seen ids of 64 B, `max_builders` at its 64 approvals of 64 B accounts.
/// Each door against the budget it runs in: placement (client's 30 TGas, with and without a 32-record prune), cancel
/// (20 TGas), the `get_builders` view, and the settle callback paying a builder (10 + GAS_BUILDER) against the same
/// settle without one (10). Red at bd70765ce: no `max_builders` limit, no `builder`.
#[tokio::test]
async fn c70_40_builder_at_every_ceiling() -> anyhow::Result<()> {
    const B64: &str = "a-builder-account-of-sixty-four-bytes-the-account-id-limit1.near";
    let env = unallocated_env().await?;
    let u = env.user("bld", 60 * NEAR, (2 * NEAR, 1_000 * NEAR)).await?;
    let stranger = sub(&env.root, "bld-s", 10 * NEAR).await?;
    let partner = sub(&env.root, "partner", NEAR).await?;
    ok(allocate(&env, &u.account).await?)?;
    apply_limits(
        &env,
        &u,
        &stranger,
        2,
        json!({"max_open_orders": "1024", "max_trigger_meta": "1024", "max_builders": "64"}),
    )
    .await?;
    let relayer = relayer_of(&env, &u).await?;
    let far = env.now_ns().await? + 30 * DAY_NS;
    let row = |door: &str, tgas: f64, budget: f64| {
        println!("row: {door} | {tgas:.2} | {budget} | margin {:.0}%", (1.0 - tgas / budget) * 100.0);
        assert!(tgas <= budget, "{door}: {tgas:.2} of {budget}");
    };
    let appr =
        |b: &str, f: u32| owner_do(&u, "owner_approve_builder", json!({"builder": b, "max_fee": f}), 50);
    // 64 approvals: 63 of the longest length + the partner's, written once by the door then patched (the door's own
    // row at the count is the last one)
    let r = okr(appr(partner.id().as_str(), 1_000).await?)?;
    row("owner_approve_builder, the first", first_receipt_tgas(&r), 50.0);
    for i in 0..62 {
        let name = format!("{i:02}{}", &B64[2..]);
        ok(appr(&name, 1_000).await?)?;
    }
    let r = okr(appr(B64, 1_000).await?)?;
    row("owner_approve_builder, the 64th", first_receipt_tgas(&r), 50.0);
    fails_with(&appr("one-more.near", 1).await?, "E_BUILDERS_FULL");
    let g = okr(stranger.call(&u.account, "get_builders").gas(Gas::from_tgas(300)).transact().await?)?;
    assert_eq!(g.clone().json::<Vec<Value>>()?.len(), 64);
    row("get_builders, 64 approvals", first_receipt_tgas(&g), 300.0);

    let b = json!({"b": B64, "f": 1_000});
    let place_b = |meta: usize, exp: u64, tgas: u64| {
        let dcl = env.dcl.id().to_string();
        let b = b.clone();
        let (wrap, meme, rhea) = (env.wrap.id().clone(), env.meme.id().clone(), env.rhea.id().clone());
        let (dev, acc) = (u.device.clone(), u.account.clone());
        async move {
            dev.call(&acc, "place_order")
                .args_json(json!({"token_in": wrap, "token_out": meme, "amount_in": "1000", "min_out": "1",
                    "trigger_meta": "x".repeat(meta), "expires_at_ns": exp.to_string(), "dexes": [rhea.clone(), dcl.clone()], "max_out": "2",
                    "via": {"q": "zec.omft.near", "leg1_dex": rhea, "leg2_dex": dcl, "min_mid": "1", "max_mid": "2",
                        "rate": {"out": "1", "per": "1"}},
                    "builder": b}))
                .gas(Gas::from_tgas(tgas))
                .transact()
                .await
        }
    };
    ok(place_b(1_024, far, 30).await?)?;
    assert_eq!(order_ids(&env, &u).await?, vec![1]);
    let mut recs = order_records(&env, &u.account, 1).await?;
    let side = rec_key(b"ob", 1);
    let sv = env.worker.view_state(&u.account).prefix(&side).await?.get(&side).cloned().expect("ob record");
    recs.push((b"ob".to_vec(), sv));
    // a buy with this builder keeps its slot for the fire; the rest are copies, each with its own `ob` record
    let buy: u64 = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": (NEAR / 10).to_string(),
            "min_out": "1", "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": (far + 1).to_string(), "dexes": [env.rhea.id()],
            "builder": {"b": partner.id(), "f": 1_000}}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?
    .json::<String>()?
    .parse()?;
    assert_eq!(buy, 2);
    let plain = place_buy(&env, &u, NEAR / 10, json!([env.rhea.id()])).await?;
    assert_eq!(plain, 3);
    inject(&env, &u, &recs, 1_020, far).await?;
    assert_eq!(order_ids(&env, &u).await?.len(), 1_023);

    let r = okr(place_b(1_024, far, 30).await?)?;
    row("place_order with a builder, 1,023 -> 1,024 live, 1,023 ids", first_receipt_tgas(&r), 30.0);
    let v: Value =
        env.worker.view(&u.account, "get_order").args_json(json!({"order_id": "1000"})).await?.json()?;
    assert_eq!(v["builder"], b, "a copy reads as placed");

    // the settle paying the builder, at 1,024 orders, 1,024 ids, 64 approvals; the fire removes this order's record
    seen_full(&env, &u).await?;
    let (p0, f) = (env.near_balance(partner.id()).await?, NEAR / 10 / 100);
    let fired = okr(fire(&relayer, &u, buy, env.buy_ops(NEAR / 10, 1, true)).await?)?;
    assert_eq!(env.near_balance(partner.id()).await? - p0, f, "1% of 0.1 N");
    row("execute_order with a builder at 1,024 + 256 seen + 64 approvals", first_receipt_tgas(&fired), 300.0);
    let burnt = event_tgas(&fired, "order_filled");
    let load = (2_000_000u64.saturating_sub(
        std::fs::metadata(concat!(env!("CARGO_MANIFEST_DIR"), "/../out/trading_account.wasm"))?.len(),
    )) as f64
        * 1_089_295.0
        / 1e12;
    println!("relayer fire with a builder, receipts {:?}", gas_by_receipt(&fired));
    // the settle's budget: GAS_CALLBACK + GAS_BUILDER (1); card queue-contract gas-fit: what it uses at 2 MB with
    // both transfers' execution fees keeps 30% of it unburnt
    let (cb, cbb) = (ceiling::gas_callback() as f64, ceiling::gas_callback() as f64 + 1.0);
    row("  its settle, burnt", burnt, cbb);
    row("  its settle at 2 MB", burnt + load, cbb);
    row("  its settle at 2 MB + both transfers' execution fees", burnt + load + 2.0 * 0.2232, cbb);
    row("  the same, 30% kept", burnt + load + 2.0 * 0.2232, 0.7 * cbb);
    // the same settle without a builder (no ob record for it); a relayer fire carries its output's StorageDeposit
    // (C70-85)
    let bare = okr(fire(&relayer, &u, plain, env.buy_ops(NEAR / 10, 1, true)).await?)?;
    let burnt0 = event_tgas(&bare, "order_filled");
    row("  no builder, at 1,023 orders: settle burnt", burnt0, cb);
    row("  no builder, at 2 MB + our transfer's execution fee", burnt0 + load + 0.2232, cb);
    row("  the same, 30% kept", burnt0 + load + 0.2232, 0.7 * cb);
    println!("no-builder fire, receipts {:?}", gas_by_receipt(&bare));

    // cancel at 1,022 + a record; a prune of 32 records, each with a builder
    let live = *order_ids(&env, &u).await?.first().unwrap();
    let c = okr(u
        .device
        .call(&u.account, "cancel_order")
        .args_json(json!({"order_id": live.to_string()}))
        .gas(Gas::from_tgas(20))
        .transact()
        .await?)?;
    row("cancel_order of a builder order at 1,022", first_receipt_tgas(&c), 20.0);
    // 1,021 live + 32 expired copies, each with its `ob` record; a worst-case placement prunes the 32
    let next = raw_record(&env, &u.account, b"on")
        .await?
        .map_or(1, |b| u64::from_le_bytes(b[..8].try_into().unwrap()));
    inject(&env, &u, &recs, 32, 1).await?;
    let ids0 = order_ids(&env, &u).await?;
    let before = ids0.len();
    let obs = || async {
        let mut v = vec![];
        for id in next..next + 32 {
            v.push(raw_record(&env, &u.account, &rec_key(b"ob", id)).await?);
        }
        anyhow::Ok(v)
    };
    let ob0 = obs().await?;
    assert!(ob0.iter().all(|r| r.is_some()), "the 32 expired copies hold their builder records");
    // the old-client edge (CTO ruling 8 Nov, stated, not hidden): at the 30 TGas a pre-1.7.0 client attaches, this
    // prune runs out of gas; the tx fails and writes nothing (the same orders, the same builder records)
    let old = place_b(1_024, far, 30).await?;
    assert!(
        !old.is_success() && format!("{:?}", old.failures()).contains("Exceeded the prepaid gas"),
        "{:?}",
        old.failures()
    );
    assert_eq!(order_ids(&env, &u).await?, ids0, "at 30: the same orders");
    assert_eq!(obs().await?, ob0, "at 30: the same builder records");
    println!("row: place_order with a builder pruning 32 builder orders at 30 TGas | fails, nothing written");
    // at the 1.7.0 clients' prepay (X70-38, CTO ruling 8 Nov; 50 since W7b, the 8-venue row below): the 30% rule at 2 MB
    let r = okr(place_b(1_024, far, PLACE_ORDER_TGAS_170).await?)?;
    let at2 = first_receipt_tgas(&r) + ceiling::load_to_2mb();
    println!(
        "NEED place_order with a builder (prune of 32 builder orders) at 2 MB: {at2:.2} TGas; by the 30% rule {:.2}",
        at2 / 0.7
    );
    let p = PLACE_ORDER_TGAS_170 as f64;
    row("place_order with a builder pruning 32 builder orders", first_receipt_tgas(&r), p);
    row("place_order with a builder pruning 32 builder orders, at 2 MB", at2, p);
    row("  the same, 30% kept", at2, 0.7 * p);
    assert_eq!(order_ids(&env, &u).await?.len(), before - 32 + 1, "32 pruned, one placed");
    for id in next..next + 32 {
        assert!(
            raw_record(&env, &u.account, &rec_key(b"ob", id)).await?.is_none(),
            "{id}: its record went too"
        );
    }
    let r = okr(place_worst(&env, &u, 1_024, far, 30).await?)?;
    row("place_order without a builder, at 1,024", first_receipt_tgas(&r), 30.0);

    // W7b (card queue-contract, CTO 25 Nov): the same prune naming MAX_ORDER_DEXES (lib.rs:65) venues, each read as
    // dearly as the dispatch reads one (WP5b W1 per-key records, fe08607c1; every read in `Dispatch::resolve_now`,
    // platform/dispatch.rs:531-569, memoized per venue a call). A base venue costs one read: `base_row` reads its
    // `vr<id>` (:475; a hit when the base id holds an overlay row, as here, so its value bytes too), and `overlay`
    // and the parent's row skip it (:489, a base id; :552, a base exact row under its parent). An overlay venue
    // `<label>.<parent>` claimed by its parent's label row costs three: its own `vr` (:546-547, a miss), the parent's
    // `vr` (:551-554, a hit: the parent is not top-level and has no base row under it) and the parent's flag
    // (:560, `storage_has_key` of `vp<parent>`). No other venue shape reads more (an exact overlay row reads its
    // parent only to find no label row: 2; a token under a base label row: its own `vr` + the base row's, memoized
    // per base row: 2). A label row's value is its family's alone: one holding a `token_rule` is not planned
    // (`overlay_plannable`, :833-846; `overlay` gives none, :493), nor a quote or programs (model.rs `check`). A
    // Chain leg may be any venue the order names but Kelytra and Nearrr (chain/mod.rs:834, :880-893), so an overlay
    // one. Ids at the 64-byte account limit, so every key is as long as it can be. Three shapes: a Chain order on
    // base Rhea and DCL legs (2 base + 6 overlay venues, with its `ov` and `rr` records), no legs (8 overlay venues)
    // and a Chain order on 8 overlay venues with its legs on two of them. Measured at W7b, at 2 MB: 34.44 (25 reads,
    // 6 has_key), 34.48 (27 reads, 8 has_key), 34.79 (27 reads, 8 has_key, the Chain records), the worst, which sets
    // PLACE_ORDER_TGAS_170 (34.79 / 0.7 -> 50); red at 47 (32.9 kept).
    let parents: Vec<String> = (0..MAX_ORDER_DEXES).map(|i| format!("p{i}{}.near", "x".repeat(55))).collect();
    let venues_of = |n: usize| parents[..n].iter().map(|p| format!("a.{p}")).collect::<Vec<String>>();
    let mut vs: Vec<Value> = vec![
        json!({"id": env.rhea.id(), "max_gas_tgas": 200}),
        json!({"id": env.dcl.id(), "max_gas_tgas": 150}),
    ];
    for (i, p) in parents.iter().enumerate() {
        assert_eq!(p.len() + 2, 64, "{p}");
        vs.push(json!({"id": p, "idx": i, "family": {"TokenCurve": "NearFun"}}));
    }
    let lim = json!({"max_open_orders": "1024", "max_trigger_meta": "1024", "max_builders": "64"});
    publish(&env, &read(3, json!({"limits": lim, "venues": vs}), json!([]))).await?;
    ok(sync_acc(&stranger, &u.account, NEAR).await?)?;
    env.factory.as_account().deploy(&out("factory")).await?.into_result()?;
    let ev: Vec<Value> = env.worker.view(&u.account, "get_effective_venues").await?.json()?;
    for p in &parents {
        assert!(ev.iter().any(|x| x["id"] == p.as_str() && x["enabled"] == true), "{p} applied: {ev:?}");
    }
    let place_n = |dexes: Vec<String>, legs: Option<(String, String)>, tgas: u64| {
        let b = b.clone();
        let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
        let (dev, acc) = (u.device.clone(), u.account.clone());
        async move {
            let mut a = json!({"token_in": wrap, "token_out": meme, "amount_in": "1000", "min_out": "1",
                "trigger_meta": "x".repeat(1_024), "expires_at_ns": far.to_string(), "dexes": dexes, "max_out": "2",
                "builder": b});
            if let Some((leg1, leg2)) = legs {
                a["via"] = json!({"q": "zec.omft.near", "leg1_dex": leg1, "leg2_dex": leg2, "min_mid": "1",
                    "max_mid": "2", "rate": {"out": "1", "per": "1"}});
            }
            dev.call(&acc, "place_order").args_json(a).gas(Gas::from_tgas(tgas)).transact().await
        }
    };
    let chain_dexes =
        [vec![env.rhea.id().to_string(), env.dcl.id().to_string()], venues_of(MAX_ORDER_DEXES - 2)].concat();
    let base_legs = Some((env.rhea.id().to_string(), env.dcl.id().to_string()));
    let overlay_legs = Some((venues_of(2)[0].clone(), venues_of(2)[1].clone()));
    let mut needs = vec![];
    for (name, dexes, legs) in [
        ("a Chain order: base Rhea + DCL (its legs) + 6 overlay label venues", chain_dexes, base_legs),
        ("8 overlay label venues, no legs", venues_of(MAX_ORDER_DEXES), None),
        (
            "a Chain order: 8 overlay label venues, its legs on two of them",
            venues_of(MAX_ORDER_DEXES),
            overlay_legs,
        ),
    ] {
        assert_eq!(dexes.len(), MAX_ORDER_DEXES);
        // room for one more live order, then 32 expired copies holding their builder records to prune
        if order_ids(&env, &u).await?.len() >= 1_024 {
            let live = *order_ids(&env, &u).await?.first().unwrap();
            ok(u.device
                .call(&u.account, "cancel_order")
                .args_json(json!({"order_id": live.to_string()}))
                .gas(Gas::from_tgas(20))
                .transact()
                .await?)?;
        }
        inject(&env, &u, &recs, 32, 1).await?;
        let before = order_ids(&env, &u).await?.len();
        let r = okr(place_n(dexes, legs, 300).await?)?;
        assert_eq!(order_ids(&env, &u).await?.len(), before - 32 + 1, "{name}: 32 pruned, one placed");
        print_profile(&env, &r, u.device.id(), name).await?;
        let at2 = first_receipt_tgas(&r) + ceiling::load_to_2mb();
        println!(
            "NEED place_order with a builder, {name}, pruning 32 builder orders, at 2 MB: {at2:.2} TGas; by the 30% rule {:.2}",
            at2 / 0.7
        );
        needs.push((name, at2));
    }
    let p = PLACE_ORDER_TGAS_170 as f64;
    let worst = needs.iter().map(|(_, at2)| *at2).fold(0.0, f64::max);
    for (name, at2) in needs {
        row(&format!("place_order with a builder, {name}, pruning 32 builder orders, at 2 MB"), at2, p);
        row("  the same, 30% kept", at2, 0.7 * p);
    }
    // the prepay is its rule's own number (CTO 25 Nov 02:40Z: never carried over): the worst need at 2 MB / 0.7, up to
    // the next whole TGas, so a re-measure that moves the worst either way moves PLACE_ORDER_TGAS_170 with it
    let rule = (worst / 0.7).ceil() as u64;
    assert_eq!(
        PLACE_ORDER_TGAS_170, rule,
        "PLACE_ORDER_TGAS_170 is not its rule's {rule} (worst {worst:.2} / 0.7)"
    );
    Ok(())
}

/// The gas profile of a transaction's first receipt (its lines by cost), for the gas rows.
async fn print_profile(
    env: &Env,
    r: &ExecutionFinalResult,
    sender: &AccountId,
    what: &str,
) -> anyhow::Result<()> {
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), sender).await?;
    let first = st["transaction_outcome"]["outcome"]["receipt_ids"][0].clone();
    for o in st["receipts_outcome"].as_array().cloned().unwrap_or_default() {
        if o["id"] != first {
            continue;
        }
        println!("PROFILE {what}: burnt {}", o["outcome"]["gas_burnt"]);
        for p in o["outcome"]["metadata"]["gas_profile"].as_array().cloned().unwrap_or_default() {
            println!(
                "PROFILE {what}: {} {}",
                p["cost"].as_str().unwrap_or(""),
                p["gas_used"].as_str().unwrap_or("")
            );
        }
    }
    Ok(())
}

/// C70-29 / C70-25 n2, measured: every door and callback that walks an account's orders, on an account holding
/// 1,024 live worst-case orders (`place_worst`, 1,024 B triggers, the limits applied at their ceilings) and, for the
/// WP10 callbacks, the fire settle and the upgrade, 256 seen ids of 64 B. Each row is checked against the budget it
/// runs in (the client's prepay, a fixed callback budget, the 300 TGas of a transaction or a view). The 1,021 bulk
/// orders are copies of order 1's records (patch_state); the rest are placed.
#[tokio::test]
async fn c70_29_order_walks_at_1024() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let u = env.user("walk", 60 * NEAR, (2 * NEAR, 1_000 * NEAR)).await?;
    let stranger = sub(&env.root, "walk-s", 10 * NEAR).await?;
    ok(allocate(&env, &u.account).await?)?;
    apply_limits(&env, &u, &stranger, 2, json!({"max_open_orders": "1024", "max_trigger_meta": "1024"}))
        .await?;
    let l: Vec<Value> = env.worker.view(&u.account, "get_limits").await?.json()?;
    assert_eq!((l[0]["value"].as_str(), l[2]["value"].as_str()), (Some("1024"), Some("1024")), "{l:?}");
    let relayer = relayer_of(&env, &u).await?;
    let far = env.now_ns().await? + 30 * DAY_NS;
    // (door, TGas, the budget it runs in)
    let mut rows: Vec<(String, f64, f64)> = vec![];
    let mut row = |door: &str, tgas: f64, budget: f64| {
        println!("row: {door} | {tgas:.2} | {budget}");
        rows.push((door.to_string(), tgas, budget))
    };
    // C70-29 (F2): the doors that once walked every order for in_flight (about 100 TGas at 1,024): each must leave
    // at least half of the 100 TGas its callers attach (all receipts of an upgrade: half of its 300)
    let mut walks: Vec<(&str, f64)> = vec![];

    ok(place_worst(&env, &u, 1_024, far, 30).await?)?;
    let recs = order_records(&env, &u.account, 1).await?;
    let buy = place_buy(&env, &u, NEAR / 10, json!([env.rhea.id()])).await?;
    assert_eq!(buy, 2);
    inject(&env, &u, &recs, 1_020, far).await?;
    ok(place_worst(&env, &u, 1_024, far, 30).await?)?;
    let last = okr(place_worst(&env, &u, 1_024, far, 30).await?)?;
    row("place_order, 1,023 live -> 1,024 (no prune)", first_receipt_tgas(&last), 30.0);
    let refused = place_worst(&env, &u, 1_024, far, 30).await?;
    fails_with(&refused, "E_ORDER_LIMIT");
    row("place_order at 1,024 live (refused, E_ORDER_LIMIT)", first_receipt_tgas(&refused), 30.0);
    assert_eq!(order_ids(&env, &u).await?, (1..=1_024).collect::<Vec<u64>>());

    // the views, each as a call (its burn on chain; a view's budget is the same 300 TGas)
    for (from, limit) in [(0u64, ORDERS_PAGE_MAX), (769, ORDERS_PAGE_MAX), (0, 100)] {
        let g = okr(stranger
            .call(&u.account, "get_orders")
            .args_json(json!({"from": from.to_string(), "limit": limit}))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?)?;
        let n = g.clone().json::<Vec<Value>>()?.len();
        let bytes = g.clone().raw_bytes()?.len();
        row(
            &format!("get_orders(from {from}, limit {limit}): {n} orders, {bytes} B"),
            first_receipt_tgas(&g),
            300.0,
        );
    }
    let g = okr(stranger.call(&u.account, "get_orders").gas(Gas::from_tgas(300)).transact().await?)?;
    assert_eq!(g.clone().json::<Vec<Value>>()?.len(), ORDERS_PAGE_MAX as usize);
    row("get_orders() (no arguments: the first page)", first_receipt_tgas(&g), 300.0);
    let g = okr(stranger
        .call(&u.account, "get_order")
        .args_json(json!({"order_id": "1"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    row("get_order", first_receipt_tgas(&g), 300.0);

    // cancel, UpdateOrder (a new expiry rewrites the index; a new trigger reads the limits), a relayer fire
    let c = okr(u
        .device
        .call(&u.account, "cancel_order")
        .args_json(json!({"order_id": "3"}))
        .gas(Gas::from_tgas(20))
        .transact()
        .await?)?;
    row("cancel_order at 1,024", first_receipt_tgas(&c), 20.0);
    let upd = json!([{"UpdateOrder": {"order_id": "1", "amount_in": "1000", "expires_at_ns": (far + 1).to_string(),
        "trigger_meta": "y".repeat(1_024)}}]);
    let up = okr(env.exec(&u.device, &u.account, upd, "upd1", 0).await?)?;
    row("UpdateOrder (execute) at 1,023", first_receipt_tgas(&up), 300.0);
    let f = okr(fire(&relayer, &u, buy, env.buy_ops(NEAR / 10, 1, true)).await?)?;
    row("execute_order (relayer buy) at 1,023", first_receipt_tgas(&f), 300.0);
    row("  its settle (on_swap_settled, order_filled)", event_tgas(&f, "order_filled"), 10.0);
    println!("relayer fire at 1,023 receipts {:?}", gas_by_receipt(&f));
    assert_eq!(order_ids(&env, &u).await?.len(), 1_022);

    // the bounded prune at the live limit: 1,024 live + 32 expired
    for _ in 0..2 {
        ok(place_worst(&env, &u, 1_024, far, 30).await?)?;
    }
    inject(&env, &u, &recs, 32, 1).await?;
    assert_eq!(order_ids(&env, &u).await?.len(), 1_056);
    let r = place_worst(&env, &u, 1_024, far, 30).await?;
    fails_with(&r, "E_ORDER_LIMIT");
    row("place_order pruning 32 at 1,024 live (refused, the prune reverts)", first_receipt_tgas(&r), 30.0);
    assert_eq!(order_ids(&env, &u).await?.len(), 1_056, "a refused placement prunes nothing");
    let live = *order_ids(&env, &u).await?.first().unwrap();
    ok(u.device
        .call(&u.account, "cancel_order")
        .args_json(json!({"order_id": live.to_string()}))
        .gas(Gas::from_tgas(20))
        .transact()
        .await?)?;
    let r = okr(place_worst(&env, &u, 1_024, far, 30).await?)?;
    row("place_order pruning 32 at 1,023 live (admitted)", first_receipt_tgas(&r), 30.0);
    // card queue-contract gas-fit (CTO ruling 8 Nov): place_order's worst need at the 2 MB loading size without
    // builder records, held to the 30% rule at the 1.7.0 clients' prepay (X70-38; the builder-record prune is
    // c70_40's)
    let at2 = first_receipt_tgas(&r) + ceiling::load_to_2mb();
    println!(
        "NEED place_order (prune of 32 at 1,023 live) at 2 MB: {at2:.2} TGas; by the 30% rule {:.2}",
        at2 / 0.7
    );
    row("place_order pruning 32 at 1,023 live (admitted), at 2 MB", at2, 30.0);
    row("  the same, 30% of the 1.7.0 prepay kept", at2, 0.7 * PLACE_ORDER_TGAS_170 as f64);
    assert_eq!(order_ids(&env, &u).await?.len(), 1_024, "32 pruned, one placed");

    // WP10 n2: 256 seen ids of 64 B from here on
    seen_full(&env, &u).await?;
    let key = || near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    let rotate = |pk: near_workspaces::types::PublicKey| {
        owner_do(
            &u,
            "owner_set_automation_key",
            json!({"public_key": pk, "allowance": NEAR.to_string()}),
            300,
        )
    };
    let (mut cb, mut del) = (vec![], vec![]);
    // B2 (card queue-contract C70-42, CTO 26 Nov): each callback's worst burn at 2.0 MB from here on (`cb_table`)
    let mut worst: BTreeMap<String, f64> = BTreeMap::new();
    let k2 = key();
    let r = okr(rotate(k2.public_key()).await?)?;
    row("owner_set_automation_key (rotate)", first_receipt_tgas(&r), 300.0);
    cb.push(own_burn(&r, "automation_set"));
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    // a fire by the new key and its settle at 1,024 orders and 256 seen ids: a worst-case order gives its slot to a
    // buy
    let live = *order_ids(&env, &u).await?.first().unwrap();
    ok(u.device
        .call(&u.account, "cancel_order")
        .args_json(json!({"order_id": live.to_string()}))
        .gas(Gas::from_tgas(20))
        .transact()
        .await?)?;
    let id = place_buy(&env, &u, NEAR / 10, json!([env.rhea.id()])).await?;
    assert_eq!(order_ids(&env, &u).await?.len(), 1_024);
    let r2 = Account::from_secret_key(u.account.clone(), k2.clone(), &env.worker);
    let f = okr(fire(&r2, &u, id, env.buy_ops(NEAR / 10, 1, true)).await?)?;
    row("execute_order (relayer buy) at 1,024 + 256 seen", first_receipt_tgas(&f), 300.0);
    row("  its settle (on_swap_settled, order_filled)", event_tgas(&f, "order_filled"), 10.0);
    // C70-57: a token -> token fire's settle at the same ceiling, a 1,024 B trigger on three venues: a fill and a
    // reduce (the mock venue at the Plach id reports what it leaves unused)
    env.root.transfer_near(env.plach.id(), NearToken::from_near(5)).await?.into_result()?;
    let venue = env.plach.deploy(&out("mock_venue")).await?.into_result()?;
    ok(venue.call("new").transact().await?)?;
    let q = env.root.create_subaccount("q-t2t").initial_balance(NearToken::from_near(5)).transact().await?;
    let q = q.into_result()?.deploy(&out("mock_venue")).await?.into_result()?;
    ok(q.call("new").transact().await?)?;
    for who in [venue.id(), &u.account] {
        ok(env
            .meme
            .call("mint")
            .args_json(json!({"account_id": who, "amount": (10 * NEAR).to_string()}))
            .transact()
            .await?)?;
    }
    let mut seat = 0;
    for (mode, unused, event) in [("a fill", 0u128, "order_filled"), ("a reduce", 400, "order_reduced")] {
        ok(venue
            .call("set")
            .args_json(
                json!({"mode": "", "out": null, "pay": "0", "unused": unused.to_string(), "refund": "0"}),
            )
            .transact()
            .await?)?;
        let placed = u
            .device
            .call(&u.account, "place_order")
            .args_json(
                json!({"token_in": env.meme.id(), "token_out": q.id(), "amount_in": "1000", "min_out": "1",
                "trigger_meta": "x".repeat(1_024), "expires_at_ns": far.to_string(),
                "dexes": [venue.id(), env.rhea.id(), env.dcl.id()]}),
            )
            .gas(Gas::from_tgas(30))
            .transact()
            .await?;
        let t2t: u64 = okr(placed)?.json::<String>()?.parse()?;
        assert_eq!(order_ids(&env, &u).await?.len(), 1_024, "{mode}");
        let msg = json!({"operations": [
            {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AAAAAQ==", "asset_in": format!("nep141:{}", env.meme.id()),
                "asset_out": format!("nep141:{}", q.id()), "amount": {"Amount": {"ExactIn": "1000"}}, "constraint": "1"}},
            {"Withdraw": {"asset_id": format!("nep141:{}", q.id()), "amount": {"Full": {"at_least": "1"}}, "to": null,
                "rescue_address": null}}]});
        let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": "1250000000000000000000"}},
            {"FtTransferCall": {"token": env.meme.id(), "receiver_id": venue.id(), "amount": "1000",
            "msg": msg.to_string(), "gas": (100 * TGAS).to_string()}}]);
        let f = okr(fire(&r2, &u, t2t, ops).await?)?;
        row(
            &format!("execute_order (relayer token -> token, {mode}) at 1,024 + 256 seen"),
            first_receipt_tgas(&f),
            300.0,
        );
        let tg = event_tgas(&f, event);
        row(&format!("  its settle (on_swap_settled, {event})"), tg, 10.0);
        println!(
            "GAS C70-57 {mode} at 1,024 + 256 seen: settle {tg:.2} TGas, own {:.2}",
            own_burn(&f, event)
        );
        seat = t2t;
    }
    // the reduced order gives its slot back, as the buy above left one
    ok(u.device
        .call(&u.account, "cancel_order")
        .args_json(json!({"order_id": seat.to_string()}))
        .gas(Gas::from_tgas(20))
        .transact()
        .await?)?;
    assert_eq!(order_ids(&env, &u).await?.len(), 1_023);
    env.worker.fast_forward(120).await?; // past the settle window: the sweeps may delete
    let k3 = key();
    let r = okr(rotate(k3.public_key()).await?)?;
    row(
        "owner_set_automation_key (rotate; sweeps a retired key, the in_flight walk)",
        first_receipt_tgas(&r),
        300.0,
    );
    walks.push(("rotate with a sweep", first_receipt_tgas(&r)));
    cb.push(own_burn(&r, "automation_set"));
    del.push(own_burn(&r, "relayer_key_deleted"));
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    let r = okr(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(300)).transact().await?)?;
    row("retry_dead_keys (1 retired key, the in_flight walk)", first_receipt_tgas(&r), 300.0);
    walks.push(("retry_dead_keys", first_receipt_tgas(&r)));
    del.push(own_burn(&r, "relayer_key_deleted"));
    cb_burns(&env, &r, env.root.id(), &u.account, &mut worst).await?;
    let r = okr(owner_do(&u, "owner_revoke_automation", json!({}), 300).await?)?;
    row("owner_revoke_automation (plain key; its sweep's in_flight walk)", first_receipt_tgas(&r), 300.0);
    walks.push(("owner_revoke_automation", first_receipt_tgas(&r)));
    del.push(own_burn(&r, "relayer_key_deleted"));
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    // B2 (CTO review 1): each direct door's own receipt (the door's outcome gas_burnt, not its callbacks), loading at
    // 2.0 MB: (door, own TGas, attach)
    let mut doors: Vec<(String, f64, u64)> = vec![];
    let mut door = |d: &str, r: &ExecutionFinalResult, att: u64| {
        let own = first_receipt_tgas(r) + ceiling::load_to_2mb();
        println!("B2 DOOR {d} | own {own:.3} TGas at 2.0 MB | attach {att}");
        doors.push((d.to_string(), own, att));
    };
    let k = key();
    // B2: at the terminal's attach (DOOR_ADD_KEY, @nt/trade ownerDoorGasTgas), the replace below included
    let add = || {
        owner_do(
            &u,
            "owner_add_key",
            json!({"public_key": k.public_key(), "kind": "FunctionCall"}),
            DOOR_ADD_KEY,
        )
    };
    let r = okr(add().await?)?;
    door("owner_add_key", &r, DOOR_ADD_KEY);
    let mut keycb = vec![own_burn(&r, "device_key_added")];
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    // B2: the same key again: AddKey fails, on_key_added replaces it, on_key_replaced reports (the AddKey receipt fails by design)
    let r = add().await?;
    assert!(r.logs().iter().any(|l| l.contains("device_key_added")), "replaced: {:?}", r.logs());
    door("owner_add_key (the key exists: its replace)", &r, DOOR_ADD_KEY);
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    // B2: a device key's removal at the rekey's attach (DOOR_REMOVE_DEVICE_KEY)
    let r =
        okr(owner_do(&u, "owner_remove_key", json!({"public_key": k.public_key()}), DOOR_REMOVE_DEVICE_KEY)
            .await?)?;
    door("owner_remove_key (a device key)", &r, DOOR_REMOVE_DEVICE_KEY);
    keycb.push(own_burn(&r, "device_key_removed"));
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    // B2 (CTO 26 Nov): the other key doors at the terminal's attaches (DOOR_*), at this ceiling: owner_remove_key
    // (buildOwnerRemoveKeyTx), a rotation (owner_set_automation_key), its revoke; each lands with no failed receipt
    let k3 = key();
    let _added = okr(owner_do(
        &u,
        "owner_add_key",
        json!({"public_key": k3.public_key(), "kind": "FunctionCall"}),
        DOOR_ADD_KEY,
    )
    .await?)?;
    let r = okr(
        owner_do(&u, "owner_remove_key", json!({"public_key": k3.public_key()}), DOOR_REMOVE_KEY).await?
    )?;
    door("owner_remove_key (a key not the automation key, at the unknown-kind attach)", &r, DOOR_REMOVE_KEY);
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    let a = key();
    let args = json!({"public_key": a.public_key(), "allowance": NEAR.to_string()});
    let r = okr(owner_do(&u, "owner_set_automation_key", args, DOOR_SET_AUTOMATION_KEY).await?)?;
    door("owner_set_automation_key", &r, DOOR_SET_AUTOMATION_KEY);
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    let r = okr(owner_do(&u, "owner_revoke_automation", json!({}), DOOR_REVOKE_AUTOMATION).await?)?;
    door("owner_revoke_automation", &r, DOOR_REVOKE_AUTOMATION);
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    // B2 (CTO review 4b): owner_clear_relayer_key at its door on this account: a retired key A (a rotation to a gas
    // key B leaves A in the role set, as v170_owner_gas named_slot), cleared; then B through owner_remove_key, the
    // automation key's path (revoke) at the unknown-kind attach
    let (ka, kb) = (key(), key());
    ok(rotate(ka.public_key()).await?)?;
    let gk = json!({"public_key": kb.public_key(), "allowance": "0", "gas_key": true, "lanes": 4});
    ok(owner_do(&u, "owner_set_automation_key", gk, 300).await?)?;
    // queue-contract Q9: B's float from outside (the platform's top-up; no TA door funds a gas key)
    integration_tests::v1::Rpc(env.worker.rpc_addr())
        .top_up(
            &sub(&u.owner, "hot", NEAR).await?,
            u.account.as_str(),
            &kb.public_key().to_string().parse()?,
            NEAR / 2,
        )
        .await?;
    let r = okr(owner_do(
        &u,
        "owner_clear_relayer_key",
        json!({"public_key": ka.public_key()}),
        DOOR_CLEAR_RELAYER_KEY,
    )
    .await?)?;
    assert!(r.logs().iter().any(|l| l.contains("relayer_key_cleared")), "cleared: {:?}", r.logs());
    door("owner_clear_relayer_key (a retired key)", &r, DOOR_CLEAR_RELAYER_KEY);
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    let r = okr(
        owner_do(&u, "owner_remove_key", json!({"public_key": kb.public_key()}), DOOR_REMOVE_KEY).await?
    )?;
    door("owner_remove_key (the automation key: its revoke)", &r, DOOR_REMOVE_KEY);
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    println!(
        "B2 DOORS at the ceiling: add {DOOR_ADD_KEY}, remove (device) {DOOR_REMOVE_DEVICE_KEY}, remove \
         {DOOR_REMOVE_KEY}, set_automation_key {DOOR_SET_AUTOMATION_KEY}, revoke {DOOR_REVOKE_AUTOMATION}, clear \
         {DOOR_CLEAR_RELAYER_KEY}: all landed"
    );
    let worst_door = doors.iter().map(|d| d.1).fold(0.0, f64::max);
    for (d, own, att) in &doors {
        println!("B2 DOORTABLE {d} | {own:.3} | 2x {} | attach {att}", (2.0 * own).ceil());
    }
    println!("B2 DOORTABLE worst own {worst_door:.3} TGas, 2x rule {}", (2.0 * worst_door).ceil());
    // B2: an owner withdraw of a token (on_withdraw_one) and a withdraw-all (on_withdraw_all_balances, its report);
    // the account's NEAR comes back from the root after it
    let r = owner_do(
        &u,
        "owner_withdraw",
        json!({"token": env.meme.id(), "amount": "1", "to": u.owner.id()}),
        100,
    )
    .await?;
    println!("B2 owner_withdraw logs {:?} failures {:?}", r.logs(), r.receipt_failures());
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    let r = owner_do(&u, "owner_withdraw_all", json!({"to": u.owner.id(), "tokens": [env.meme.id()]}), 300)
        .await?;
    println!("B2 owner_withdraw_all logs {:?} failures {:?}", r.logs(), r.receipt_failures());
    cb_burns(&env, &r, u.owner.id(), &u.account, &mut worst).await?;
    env.root.transfer_near(&u.account, NearToken::from_near(40)).await?.into_result()?;

    // unwrap_pending (permissionless) and its fixed-budget callback, both of which run the in_flight walk: 1 yocto
    // recorded, the door at 300 TGas
    env.worker.fast_forward(120).await?;
    usage_room(&env, &u.account, 60).await?;
    env.worker.patch_state(&u.account, b"uw", &1u128.to_le_bytes()).await?;
    let r = stranger.call(&u.account, "unwrap_pending").gas(Gas::from_tgas(300)).transact().await?;
    println!("unwrap_pending receipts {:?}; failures {:?}", gas_by_receipt(&r), r.receipt_failures());
    let ta: Vec<f64> = r
        .receipt_outcomes()
        .iter()
        .filter(|o| o.executor_id == u.account)
        .map(|o| o.gas_burnt.as_gas() as f64 / 1e12)
        .collect();
    let failed = r.receipt_failures().iter().any(|f| f.executor_id == u.account);
    row("unwrap_pending (permissionless door; in_flight)", ta[0], 300.0);
    // GAS_UNWRAP_PENDING_CB, fixed: cb_gas(BURN_UNWRAP_PENDING_CB + 2) + U1_SCHEDULE
    row("  on_unwrap_pending (fixed budget)", ta.get(1).copied().unwrap_or(f64::NAN), 300.0);
    walks.push(("unwrap_pending door", ta[0]));
    let unwrap_failures = format!("{:?}", r.receipt_failures());
    cb_burns(&env, &r, stranger.id(), &u.account, &mut worst).await?;
    env.worker.patch_state(&u.account, b"uw", &0u128.to_le_bytes()).await?;

    // migrate: a same-code reinstall through owner_upgrade at 300 TGas (the door's in_flight, then the
    // UseGlobalContract + migrate receipt)
    let up = owner_do(&u, "owner_upgrade", json!({"code_hash": env.code_hash}), 300).await?;
    let ta: Vec<f64> =
        gas_by_receipt(&up).into_iter().filter(|(w, _)| w == u.account.as_str()).map(|x| x.1).collect();
    println!("owner_upgrade receipts on the account {ta:?}; failures {:?}", up.receipt_failures());
    row("owner_upgrade (door; in_flight)", ta[0], 300.0);
    row("  its migrate (reinstall; in_flight)", ta[1], 300.0 - ta[0]);
    walks.push(("owner_upgrade, all receipts", ta.iter().sum::<f64>()));
    println!("walk: owner_upgrade, all receipts | {:.2}", ta.iter().sum::<f64>());
    cb_burns(&env, &up, u.owner.id(), &u.account, &mut worst).await?;
    ok(up)?;
    assert_eq!(order_ids(&env, &u).await?.len(), 1_023, "a reinstall removes no order");

    // B2 (CTO review 4a): on_upgrade_checked at this state: the signed door's upgrade of this build (flagged signed
    // at the factory), signed by a backup key the Named owner adds and relayed by a stranger at 300
    let bk = Signer::p256("c7029-bk");
    ok(owner_do(&u, "owner_add_auth_key", json!({"public_key": bk.public_key().to_string()}), 30).await?)?;
    ok(owner_do(&u, "owner_set_signed_enabled", json!({"enabled": true}), 30).await?)?;
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": env.code_hash, "signed_code": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let ops = json!([{"op": "upgrade", "code_hash": env.code_hash}]);
    let mp = sign_as(&env, &bk, Standard::WebAuthn, &u.account, u.owner.id().as_str(), &ops).await?;
    let su = submit(&stranger, &u.account, &mp).await?;
    println!(
        "B2 signed upgrade at the ceiling: receipts {:?}; failures {:?}; logs {:?}",
        gas_by_receipt(&su),
        su.receipt_failures(),
        su.logs()
    );
    cb_burns(&env, &su, stranger.id(), &u.account, &mut worst).await?;
    let applied = su.logs().iter().any(|l| l.contains("\"event\":\"upgrade_applied\""));
    ok(su)?;
    assert!(applied, "the signed upgrade installs at this state");
    assert_eq!(order_ids(&env, &u).await?.len(), 1_023, "a signed reinstall removes no order");

    // the permissionless apply of a newly approved code (R2-01: the door needs MIN_APPLY_GAS 250, its callback holds
    // MIN_APPLY_CB_GAS 200 when it schedules the batch): an auto-upgrade to the upgrade-test build
    let v2 = env.deploy_global(out("trading_account_upgrade_test")).await?;
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": v2, "signed_code": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    ok(owner_do(&u, "owner_set_auto_upgrade", json!({"enabled": true}), 30).await?)?;
    let ap = stranger
        .call(&u.account, "apply_auto_upgrade")
        .args_json(json!({}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    let ta: Vec<f64> =
        gas_by_receipt(&ap).into_iter().filter(|(w, _)| w == u.account.as_str()).map(|x| x.1).collect();
    println!(
        "apply_auto_upgrade receipts on the account {ta:?}; failures {:?}; logs {:?}",
        ap.receipt_failures(),
        ap.logs()
    );
    for (i, t) in ta.iter().enumerate() {
        row(&format!("apply_auto_upgrade receipt {i} on the account"), *t, 300.0);
    }
    walks.push(("apply_auto_upgrade, all receipts", ta.iter().sum::<f64>()));
    // B2: the apply's check runs this build; what it installs (the upgrade-test build) is not measured
    let mut applied_rows = BTreeMap::new();
    cb_burns(&env, &ap, stranger.id(), &u.account, &mut applied_rows).await?;
    if let Some(b) = applied_rows.get("on_auto_apply_checked") {
        worst.insert("on_auto_apply_checked".into(), *b);
    }
    let applied = ap.logs().iter().any(|l| l.contains("\"event\":\"upgrade_applied\""));
    ok(ap)?;
    assert!(applied, "the apply installs at 1,024 orders");
    assert_eq!(env.global_hash(&u.account).await?, Some(v2));

    println!("C70-29 at 1,024 live worst-case orders (1,024 B triggers):");
    println!("door | TGas | budget");
    for (d, t, b) in &rows {
        println!("{d} | {t:.2} | {b}");
    }
    // the fixed callback budgets: cb_gas(BURN + CB_MARGIN), so the own burn may reach BURN + 2 TGas
    println!(
        "own burn (TGas, loading excluded) at 1,024 orders + 256 seen ids: on_automation_set {cb:?} (BURN 5 + 2), \
         on_relayer_key_deleted {del:?} (BURN 4 + 2), on_key_added/removed {keycb:?} (BURN 4 + 2)"
    );
    for (d, t, b) in &rows {
        assert!(t <= b, "{d}: {t:.2} TGas > {b}");
    }
    for (d, t) in &walks {
        let half = if d.contains("all receipts") { 150.0 } else { 50.0 };
        assert!(*t <= half, "{d}: {t:.2} TGas, past {half} (C70-29 F2: the order walk)");
    }
    // C70-25 n2: each callback's own burn stays within its BURN constant (5 / 4 / 4 TGas), CB_MARGIN on top
    let src = |n: &str| ceiling::src_tgas("lib.rs", "", n) as f64;
    assert!(
        cb.iter().all(|x| *x <= src("BURN_AUTOMATION_CB")),
        "on_automation_set past BURN_AUTOMATION_CB: {cb:?}"
    );
    let delb = src("BURN_RELAYER_DELETE_CB");
    assert!(del.iter().all(|x| *x <= delb), "on_relayer_key_deleted past BURN_RELAYER_DELETE_CB: {del:?}");
    let keyb = src("BURN_KEY_CB");
    assert!(keycb.iter().all(|x| *x <= keyb), "on_key_added / on_key_removed past BURN_KEY_CB: {keycb:?}");
    assert!(!failed, "on_unwrap_pending at 1,024 orders: {unwrap_failures}");
    cb_table(&env, &worst).await
}

/// B2: every callback receipt of the account in `r` (`on_*`), its burn with loading at 2.0 MB; the worst kept.
async fn cb_burns(
    env: &Env,
    r: &ExecutionFinalResult,
    sender: &AccountId,
    acc: &AccountId,
    worst: &mut BTreeMap<String, f64>,
) -> anyhow::Result<()> {
    let gap = ceiling::load_to_2mb();
    // B2 round 2 item 4: a receipt of several actions is its batch (pages::receipt_gas_named), never its last call
    for (to, m, att, burnt, n) in pages::receipt_gas_named(env, r, sender).await? {
        if n > 1 {
            println!(
                "B2 BATCH {m} on {to}: {n} actions, {:.3} TGas at 2.0 MB ({burnt:.3} burnt, the whole batch's) of \
                 {att:.3} attached",
                burnt + gap
            );
        }
        if to == acc.as_str() && (m.starts_with("on_") || m.starts_with("batch[")) {
            println!(
                "B2 receipt {m}: {:.3} TGas at 2.0 MB ({burnt:.3} burnt) of {att:.3} attached",
                burnt + gap
            );
            let w = worst.entry(m).or_insert(0.0);
            *w = w.max(burnt + gap);
        }
    }
    Ok(())
}

/// B2 (card queue-contract C70-42, CTO 26 Nov): every callback with a fixed budget held to the WP5b rule at this
/// suite's worst state (1,024 worst-case orders, 256 seen ids, loading at 2.0 MB): its burn, net of the send fees of
/// the promises it schedules whose fees another constant reserves (U1_SCHEDULE's two GAS_PER_ACTION for
/// on_unwrap_pending's near_withdraw + on_refund_unwrapped; read from the node's EXPERIMENTAL_protocol_config), at
/// most half its own budget. A `BURN_*_CB` budget is cb_gas(BURN + CB_MARGIN) = loading at 2.0 MB + BURN + 2, its
/// rule's BURN ceil(2 x net - loading - 2); a flat budget (static TGas, loading inside) less the gas it forwards
/// statically is its own part, its rule ceil(2 x net) + the forwarded. Prints each row; fails on every row short.
async fn cb_table(env: &Env, worst: &BTreeMap<String, f64>) -> anyhow::Result<()> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_protocol_config", "params": {"finality": "final"}});
    let v: Value =
        reqwest::Client::new().post(env.worker.rpc_addr()).json(&body).send().await?.json().await?;
    let tc = &v["result"]["runtime_config"]["transaction_costs"];
    let fee = |x: &Value| x.as_u64().unwrap_or_else(|| panic!("fee {x}")) as f64 / 1e12;
    let (rc, fc) =
        (&tc["action_receipt_creation_config"], &tc["action_creation_config"]["function_call_cost"]);
    // near_withdraw to wrap.near (not to self) + on_refund_unwrapped (to self): receipt creation + the call's base
    let u1_sends =
        fee(&rc["send_not_sir"]) + fee(&fc["send_not_sir"]) + fee(&rc["send_sir"]) + fee(&fc["send_sir"]);
    println!("B2 send fees (TGas): on_unwrap_pending's two scheduled calls {u1_sends:.4}; config {rc} {fc}");
    let load = (35_445_963.0 + 1_089_295.0 * 2_000_000.0) / 1e12;
    let near_withdraw = ceiling::src_tgas("lib.rs", "pub(crate)", "GAS_NEAR_WITHDRAW");
    let wall_fwd = near_withdraw
        + (ceiling::src_tgas("lib.rs", "pub(crate)", "GAS_FT_STORAGE")
            + ceiling::src_tgas("lib.rs", "pub(crate)", "GAS_FT_SEND"))
        + ceiling::src_tgas("lib.rs", "", "GAS_REPORT_CB");
    let wall_per = ceiling::src_tgas("lib.rs", "", "GAS_WITHDRAW_ALL_PER_TOKEN");
    // (callback, constant, file, vis, BURN-shaped, forwarded TGas, netted send fees)
    let spec: [(&str, &str, &str, &str, bool, u64, f64); 15] = [
        ("on_automation_set", "BURN_AUTOMATION_CB", "lib.rs", "", true, 0, 0.0),
        ("on_relayer_key_deleted", "BURN_RELAYER_DELETE_CB", "lib.rs", "", true, 0, 0.0),
        // lib.rs clear_relayer_key schedules it with GAS_RELAYER_DELETE_CB (CTO review 4b)
        ("on_relayer_key_cleared", "BURN_RELAYER_DELETE_CB", "lib.rs", "", true, 0, 0.0),
        ("on_key_added", "BURN_KEY_CB", "lib.rs", "", true, 0, 0.0),
        ("on_key_removed", "BURN_KEY_CB", "lib.rs", "", true, 0, 0.0),
        ("on_unwrap_pending", "BURN_UNWRAP_PENDING_CB", "unwrap.rs", "pub(crate)", true, 0, u1_sends),
        ("on_refund_unwrapped", "BURN_U1_CB", "unwrap.rs", "pub(crate)", true, 0, 0.0),
        ("on_withdraw_one", "GAS_WITHDRAW_CB", "lib.rs", "", false, 0, 0.0),
        ("on_withdraw_all_report", "GAS_REPORT_CB", "lib.rs", "", false, 0, 0.0),
        // C70-52: line 2197 calls owner_withdraw_all with 1 token: budget = BASE + PER_TOKEN, fwd = near_withdraw + 1x(storage + send) + report
        ("on_withdraw_all_balances", "GAS_WITHDRAW_ALL_BASE+1", "lib.rs", "", false, wall_fwd, 0.0),
        ("on_upgrade_checked", "GAS_UPGRADE_CB", "owner.rs", "", false, 0, 0.0),
        ("on_auto_apply_checked", "GAS_AUTO_CB", "upgrade.rs", "", false, 0, 0.0),
        ("on_code_installed", "GAS_CODE_INSTALLED", "upgrade.rs", "pub", false, 0, 0.0),
        // lib.rs on_key_added schedules it with GAS_KEY_CB (C70-42 B2; 1 TGas + leftover before)
        ("on_key_replaced", "BURN_KEY_CB", "lib.rs", "", true, 0, 0.0),
        ("on_tax_gate_route", "GAS_TAX_GATE_CB", "venues/tax.rs", "pub", false, 0, 0.0),
    ];
    println!("B2 TABLE callback | burn at 2.0 MB | net | budget | constant now | by the 2x rule | meets");
    let mut short = vec![];
    // a callback that only ever ran last in a batch receipt: its row rests on the batch's burn, and says so
    let batch_of =
        |m: &str| worst.keys().find(|k| k.starts_with("batch[") && k.ends_with(&format!(" + {m}]"))).cloned();
    for (m, name, file, vis, burn_shaped, fwd, net_of) in spec {
        let (b, label) = match (worst.get(m).copied(), batch_of(m)) {
            (Some(b), _) => (b, m.to_string()),
            (None, Some(k)) => (worst[&k], format!("{m} (the batch's burn: {k})")),
            (None, None) => {
                println!("B2 TABLE {m} | not run in this suite");
                continue;
            }
        };
        let m = label.as_str();
        let net = b - net_of;
        let now = if name.is_empty() {
            1
        } else if name == "GAS_WITHDRAW_ALL_BASE+1" {
            ceiling::src_tgas(file, vis, "GAS_WITHDRAW_ALL_BASE") + wall_per
        } else {
            ceiling::src_tgas(file, vis, name)
        };
        let (budget, own, rule) = if burn_shaped {
            (load + (now + 2) as f64, load + (now + 2) as f64, (2.0 * net - load - 2.0).ceil() as u64)
        } else {
            (now as f64, (now - fwd.min(now)) as f64, (2.0 * net).ceil() as u64 + fwd)
        };
        let meets = net <= own / 2.0;
        println!(
            "B2 TABLE {m} | {b:.3} | {net:.3} | {budget:.3} (own {own:.3}, half {:.3}) | {} {now} | {rule} | {}",
            own / 2.0,
            if name.is_empty() { "static" } else { name },
            if meets { "yes" } else { "NO" }
        );
        if !meets {
            short.push(format!("{m}: {net:.3} > half of {own:.3} ({name} {now}, its rule {rule})"));
        }
    }
    for m in worst
        .keys()
        .filter(|m| !spec.iter().any(|s| s.0 == m.as_str() || m.ends_with(&format!(" + {}]", s.0))))
    {
        println!("B2 TABLE {m} | {:.3} | (its budget held elsewhere)", worst[m]);
    }
    assert!(short.is_empty(), "short of the 2x rule: {short:#?}");
    Ok(())
}

/// lib.rs `builder::GAS_BUILDER`: what a settle with a builder adds to its callback budget, TGas.
const GAS_BUILDER: f64 = 1.0;

/// Card queue-contract, the gas-fit pass (CTO ruling 7 Nov, the 30% rule: a callback budgeted on GAS_CALLBACK keeps
/// 30% of its budget unburnt at the 2 MB loading size, at the account's ceiling state). Every `on_swap_settled` shape
/// and the fee hop's callbacks, each fired at 1,024 stored orders (the worst-case order, each with a builder record,
/// at dc8a88645 all in `obi` too), 256 seen ids of 64 B and 64 builder approvals; the slot a fill frees is filled again before the next
/// fire, so every fire runs at 1,024. A `GASFIT` row per receipt (the burn at this build, loading moved to 2,000,000
/// B, the execution fees of the transfers it sends; tests/src/lib.rs `ceiling::row`), held to its budget (the gas
/// the receipt was given). Red/green: a plain fill's settle and a builder fill's keep 30% of GAS_CALLBACK (+
/// GAS_BUILDER) (contracts/ta-chain-gas.json, pinned to lib.rs). Red at dc8a88645 (GAS_CALLBACK 10).
#[tokio::test]
async fn gas_fit_settles_at_the_ceiling() -> anyhow::Result<()> {
    const B64: &str = "a-builder-account-of-sixty-four-bytes-the-account-id-limit1.near";
    let cb = ceiling::gas_callback() as f64;
    let env = unallocated_env().await?;
    let u = env.user("fit", 150 * NEAR, (2 * NEAR, 10_000 * NEAR)).await?;
    let stranger = sub(&env.root, "fit-s", 10 * NEAR).await?;
    let partner = sub(&env.root, "partner", NEAR).await?;
    ok(allocate(&env, &u.account).await?)?;
    apply_limits(
        &env,
        &u,
        &stranger,
        2,
        json!({"max_open_orders": "1024", "max_trigger_meta": "1024", "max_builders": "64"}),
    )
    .await?;
    let relayer = relayer_of(&env, &u).await?;
    let far = env.now_ns().await? + 30 * DAY_NS;
    // 64 approvals: the partner's, 62 of the longest length, B64's
    let appr = |b: String| owner_do(&u, "owner_approve_builder", json!({"builder": b, "max_fee": 1_000}), 50);
    ok(appr(partner.id().to_string()).await?)?;
    for i in 0..62 {
        ok(appr(format!("{i:02}{}", &B64[2..])).await?)?;
    }
    ok(appr(B64.to_string()).await?)?;
    let pb = json!({"b": partner.id(), "f": 1_000});
    let place = |args: Value| {
        let (dev, acc) = (u.device.clone(), u.account.clone());
        async move {
            let r = okr(dev
                .call(&acc, "place_order")
                .args_json(args)
                .gas(Gas::from_tgas(30))
                .transact()
                .await?)?;
            anyhow::Ok(r.json::<String>()?.parse::<u64>()?)
        }
    };
    let meta = "x".repeat(1_024);
    // order 1: the template every copy is made from (the worst-case order with a 64 B builder), never fired
    let dcl = env.dcl.id().to_string();
    let tpl = place(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": "1000", "min_out": "1",
        "trigger_meta": meta, "expires_at_ns": far.to_string(), "dexes": [env.rhea.id(), dcl], "max_out": "2",
        "via": {"q": "zec.omft.near", "leg1_dex": env.rhea.id(), "leg2_dex": dcl, "min_mid": "1", "max_mid": "2",
            "rate": {"out": "1", "per": "1"}},
        "builder": {"b": B64, "f": 1_000}}))
    .await?;
    assert_eq!(tpl, 1);
    let buy = |builder: Option<&Value>, min_out: u128| {
        let mut a = json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": (NEAR / 10).to_string(),
            "min_out": min_out.to_string(), "trigger_meta": meta, "expires_at_ns": far.to_string(), "dexes": [env.rhea.id()]});
        if let Some(b) = builder {
            a["builder"] = b.clone();
        }
        a
    };
    // MEME to sell: the sells at the pool's ~1 MEME = 1 mN, a hop's ~90 N (v161_fee.rs MEME_IN)
    const MEME_IN: u128 = 100_000 * 1_000_000_000_000_000_000;
    const SELL: u128 = MEME_IN / 10;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": u.account, "amount": (4 * MEME_IN).to_string()}))
        .transact()
        .await?)?;
    let sell = |amount: u128, min_out: u128, builder: Option<&Value>| {
        let mut a = json!({"token_in": env.meme.id(), "token_out": env.wrap.id(), "amount_in": amount.to_string(),
            "min_out": min_out.to_string(), "trigger_meta": meta, "expires_at_ns": far.to_string(), "dexes": [env.rhea.id()]});
        if let Some(b) = builder {
            a["builder"] = b.clone();
        }
        a
    };
    let min_of = |q: u128| q * 85 / 100;
    let q_sell = env.expected_out(env.meme.id(), SELL, env.wrap.id()).await?;
    let q_hop = env.expected_out(env.meme.id(), MEME_IN, env.wrap.id()).await?;
    let fill = place(buy(None, 1)).await?;
    let fill_b = place(buy(Some(&pb), 1)).await?;
    // the breakdown pair (fired last, `obi` cut to one id): what the 1,024-id `obi` costs a fill's settle
    let fill_o = place(buy(None, 1)).await?;
    let fill_bo = place(buy(Some(&pb), 1)).await?;
    let fail_b = place(buy(Some(&pb), 10 * NEAR * 1_000)).await?;
    let sell_p = place(sell(SELL, min_of(q_sell), None)).await?;
    let sell_b = place(sell(SELL, min_of(q_sell), Some(&pb))).await?;
    let hop_n = place(sell(MEME_IN, min_of(q_hop) / 2, Some(&pb))).await?;
    let hop_w = place(sell(MEME_IN, min_of(q_hop) / 2, Some(&pb))).await?;

    // a venue that reports what it leaves unused (the mock at the Plach id) and its output token: a token -> token
    // fill and reduce (C70-57), and a wNEAR buy reduced with a builder
    env.root.transfer_near(env.plach.id(), NearToken::from_near(5)).await?.into_result()?;
    let venue = env.plach.deploy(&out("mock_venue")).await?.into_result()?;
    ok(venue.call("new").transact().await?)?;
    // the venue takes wNEAR (the buy reduce): registered on wrap
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": venue.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    let q = env.root.create_subaccount("q-fit").initial_balance(NearToken::from_near(5)).transact().await?;
    let q = q.into_result()?.deploy(&out("mock_venue")).await?.into_result()?;
    ok(q.call("new").transact().await?)?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": venue.id(), "amount": (10 * NEAR).to_string()}))
        .transact()
        .await?)?;
    let at_venue = |token_in: &AccountId, amount: u128, builder: Option<&Value>| {
        let mut a = json!({"token_in": token_in, "token_out": q.id(), "amount_in": amount.to_string(), "min_out": "1",
            "trigger_meta": meta, "expires_at_ns": far.to_string(), "dexes": [venue.id(), env.rhea.id(), env.dcl.id()]});
        if let Some(b) = builder {
            a["builder"] = b.clone();
        }
        a
    };
    let venue_ops = |token_in: &AccountId, amount: u128| {
        let msg = json!({"operations": [
            {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AAAAAQ==", "asset_in": format!("nep141:{token_in}"),
                "asset_out": format!("nep141:{}", q.id()), "amount": {"Amount": {"ExactIn": amount.to_string()}}, "constraint": "1"}},
            {"Withdraw": {"asset_id": format!("nep141:{}", q.id()), "amount": {"Full": {"at_least": "1"}}, "to": null,
                "rescue_address": null}}]});
        let mut ops = vec![json!({"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}})];
        if token_in == env.wrap.id() {
            ops.push(json!({"NearDeposit": {"amount": amount.to_string()}}));
        }
        ops.push(json!({"FtTransferCall": {"token": token_in, "receiver_id": venue.id(), "amount": amount.to_string(),
            "msg": msg.to_string(), "gas": (100 * TGAS).to_string()}}));
        Value::Array(ops)
    };
    let t2t_fill = place(at_venue(env.meme.id(), 1_000, None)).await?;
    let t2t_red = place(at_venue(env.meme.id(), 1_000, None)).await?;
    let buy_red = place(at_venue(env.wrap.id(), NEAR / 2, Some(&pb))).await?;

    // the ceiling: 1,024 orders (copies of the template), 256 seen ids, before every fire
    let at_ceiling = || async {
        ceiling::orders_full(&env.worker, &u.account, tpl, far).await?;
        assert_eq!(order_ids(&env, &u).await?.len() as u64, ceiling::ORDERS);
        seen_full(&env, &u).await
    };
    let state = "1,024 orders (each with its builder record; dc8a88645: obi 1,024) + 256 seen + 64 approvals";
    // (site, row holds 30%), printed as measured; every receipt is held to the gas it was given
    let mut rows: Vec<(String, bool)> = vec![];
    let mut fits: Vec<(String, f64, f64)> = vec![];
    let mut measure = |what: &str, calls: &[ceiling::Call], method: &str, budget: f64| {
        let c = calls
            .iter()
            .find(|c| c.method == method)
            .unwrap_or_else(|| panic!("{what}: no {method} in {calls:?}"));
        let m = c.at_2mb(c.settle_transfers());
        let site = format!("{method} ({what}), given {:.2}", c.prepaid);
        rows.push((site.clone(), ceiling::row(&site, state, m, budget)));
        fits.push((site, m.1, c.prepaid));
    };
    let calls = |r: ExecutionFinalResult| {
        let (w, acc) = (env.worker.clone(), u.account.clone());
        async move {
            assert!(r.receipt_failures().iter().all(|f| f.executor_id != acc), "{:?}", r.receipt_failures());
            ceiling::calls_on(&w, &r, &acc, &acc).await
        }
    };

    // one seen id for seen_full to find STATE's last field by
    ok(env.exec(&u.device, &u.account, json!([{"NearDeposit": {"amount": "1000"}}]), "warm", NEAR).await?)?;
    at_ceiling().await?;
    let c = calls(okr(fire(&relayer, &u, fill, env.buy_ops(NEAR / 10, 1, true)).await?)?).await?;
    measure("relayer buy fill", &c, "on_swap_settled", cb);
    at_ceiling().await?;
    let c = calls(okr(fire(&relayer, &u, fill_b, env.buy_ops(NEAR / 10, 1, true)).await?)?).await?;
    measure("relayer buy fill, builder fee", &c, "on_swap_settled", cb + GAS_BUILDER);
    at_ceiling().await?;
    let ops = json!([{"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
        {"NearDeposit": {"amount": (NEAR / 10).to_string()}},
        {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": (NEAR / 10).to_string(),
            "msg": env.rhea_msg(env.wrap.id(), env.meme.id(), NEAR / 10, 10 * NEAR * 1_000, false), "gas": (150 * TGAS).to_string()}}]);
    // the pool's refusal fails its receipt (Rhea E68), never one of the account's (`calls` checks)
    let r = fire(&relayer, &u, fail_b, ops).await?;
    assert!(r.logs().iter().any(|l| l.contains("order_reopened")), "{:?}", r.logs());
    let c = calls(r).await?;
    measure("relayer buy refused by the pool, reopened, builder", &c, "on_swap_settled", cb + GAS_BUILDER);
    at_ceiling().await?;
    let c = calls(okr(fire(&relayer, &u, sell_p, env.sell_ops(SELL, min_of(q_sell), true)).await?)?).await?;
    measure("relayer sell fill, fee in the settle", &c, "on_swap_settled", cb);
    at_ceiling().await?;
    let c = calls(okr(fire(&relayer, &u, sell_b, env.sell_ops(SELL, min_of(q_sell), true)).await?)?).await?;
    measure("relayer sell fill, fee + builder fee in the settle", &c, "on_swap_settled", cb + GAS_BUILDER);

    // the fee hop: the account's free NEAR can't pay a ~1.6 N fee (v161_fee.rs FREE 0.6 N)
    let to_free = || async {
        let a = env.worker.view_account(&u.account).await?;
        let l = a.balance.as_yoctonear() - u128::from(a.storage_usage) * 10_000_000_000_000_000_000;
        ok(owner_do(
            &u,
            "owner_withdraw",
            json!({"token": null, "amount": (l - 6 * NEAR / 10).to_string(), "to": u.owner.id()}),
            50,
        )
        .await?)
    };
    for (id, unwrap, what) in [(hop_n, true, "native payout"), (hop_w, false, "wNEAR payout")] {
        at_ceiling().await?;
        to_free().await?;
        let r = okr(fire(&relayer, &u, id, env.sell_ops(MEME_IN, min_of(q_hop) / 2, unwrap)).await?)?;
        let c = calls(r).await?;
        println!(
            "hop ({what}) receipts on the account: {:?}",
            c.iter().map(|c| (&c.method, c.prepaid, c.burnt)).collect::<Vec<_>>()
        );
        assert!(c.iter().any(|c| c.method == "on_sell_fee"), "{what}: the hop ran");
        measure(
            &format!("relayer sell, fee hop step 1, {what}, builder"),
            &c,
            "on_swap_settled",
            cb + GAS_BUILDER,
        );
        let f = c.iter().find(|c| c.method == "on_sell_fee").unwrap();
        // on_sell_fee: GAS_SELL_FEE_CB + GAS_BUILDER, the whole settle when the proceeds already arrived
        measure(&format!("relayer sell, fee hop step 2, {what}, builder"), &c, "on_sell_fee", f.prepaid);
        if c.iter().any(|c| c.method == "on_sell_fee_final") {
            measure(
                &format!("relayer sell, fee hop step 3, {what}, builder"),
                &c,
                "on_sell_fee_final",
                cb + GAS_BUILDER,
            );
        }
        env.root.transfer_near(&u.account, NearToken::from_near(20)).await?.into_result()?;
    }

    for (id, unused, what) in
        [(t2t_fill, 0u128, "token -> token fill"), (t2t_red, 400, "token -> token reduce")]
    {
        ok(venue
            .call("set")
            .args_json(
                json!({"mode": "", "out": null, "pay": "0", "unused": unused.to_string(), "refund": "0"}),
            )
            .transact()
            .await?)?;
        at_ceiling().await?;
        let c = calls(okr(fire(&relayer, &u, id, venue_ops(env.meme.id(), 1_000)).await?)?).await?;
        measure(&format!("relayer {what}"), &c, "on_swap_settled", cb);
    }
    ok(venue
        .call("set")
        .args_json(
            json!({"mode": "", "out": null, "pay": "0", "unused": (NEAR / 4).to_string(), "refund": "0"}),
        )
        .transact()
        .await?)?;
    at_ceiling().await?;
    let r = okr(fire(&relayer, &u, buy_red, venue_ops(env.wrap.id(), NEAR / 2)).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("order_reduced")), "{:?}", r.logs());
    let c = calls(r).await?;
    measure("relayer buy reduce, builder fee", &c, "on_swap_settled", cb + GAS_BUILDER);

    // the device's trades (no order) on the same account, client ids of 64 B
    at_ceiling().await?;
    let id64 = |c: char| c.to_string().repeat(64);
    let c =
        calls(okr(env.exec_b(&u, env.buy_ops(NEAR / 10, 1, true), &id64('b'), NEAR, pb.clone()).await?)?)
            .await?;
    measure("device buy, builder fee", &c, "on_swap_settled", cb + GAS_BUILDER);
    at_ceiling().await?;
    let m = min_of(env.expected_out(env.meme.id(), SELL, env.wrap.id()).await?);
    let c =
        calls(okr(env.exec_b(&u, env.sell_ops(SELL, m, true), &id64('s'), NEAR, pb.clone()).await?)?).await?;
    measure("device sell, fee + builder fee", &c, "on_swap_settled", cb + GAS_BUILDER);
    // the breakdown: a device buy without the builder (against the device buy above: the builder's transfer and
    // its settle args, no order removed, no `obi` touched)
    at_ceiling().await?;
    let c = calls(okr(env
        .exec(&u.device, &u.account, env.buy_ops(NEAR / 10, 1, true), &id64('n'), NEAR)
        .await?)?)
    .await?;
    measure("device buy, no builder", &c, "on_swap_settled", cb);
    // ... and a plain and a builder fill with `obi` cut to the builder order's id alone (dc8a88645 only; this build reads no
    // `obi`, so its rows equal the fills above): what reading, and for the builder rewriting, the 1,024-id list costs
    for (id, b, what) in [
        (fill_o, 0.0, "relayer buy fill, obi of 1"),
        (fill_bo, GAS_BUILDER, "relayer buy fill, builder fee, obi of 1"),
    ] {
        at_ceiling().await?;
        env.worker.patch_state(&u.account, b"obi", &borsh::to_vec(&vec![fill_bo])?).await?;
        let c = calls(okr(fire(&relayer, &u, id, env.buy_ops(NEAR / 10, 1, true)).await?)?).await?;
        measure(what, &c, "on_swap_settled", cb + b);
    }

    for (site, given, prepaid) in &fits {
        assert!(given <= prepaid, "{site}: {given:.2} TGas used at 2 MB, given {prepaid:.2}");
    }
    // CTO 25 Nov 13:38Z: one rule for every fixed budget, the max-input worst at most half the budget; the equality is
    // asserted at max inputs (v170_wp5b_rows.rs `wp5b_cb_gas_callback_at_max_inputs`, 1,023 pending). This lighter
    // state (no pending order, no route) is held to the same half: at most
    for (site, given, _) in fits.iter().filter(|f| f.0.starts_with("on_swap_settled (relayer buy fill")) {
        let budget = cb + if site.contains("builder") { GAS_BUILDER } else { 0.0 };
        assert!(*given <= budget / 2.0, "{site}: {given:.3} TGas at 2 MB, past half its budget {budget}");
    }
    Ok(())
}

/// Card queue-contract, the gas-fit pass, task 5 (a measurement, run on each build with NT_ACCOUNT_WASM): what a
/// Rhea classic buy costs the account, by the device and by the relayer, on a small-state account (wNEAR wrapped and
/// MEME registered first, so the measured tx is the swap alone). Prepaid is the clients' formula
/// (packages/trade ops.ts `gasBudget` = swap gas + GAS_PER_ACTION + GAS_CALLBACK + GAS_PER_ACTION; fee-hop.ts
/// `executeGas` + the entry's executeMargin, GAS_OVERHEAD + 10: 29 on 1.7.0, WP5b Q-E); a relayer buy carries its output's
/// StorageDeposit (C70-85: + GAS_STORAGE_DEPOSIT 10 + GAS_PER_ACTION 5). Printed per tx: `COST who | prepaid |
/// gas_spend | burnt | account delta (refunds landed) | fee | delta less the fee`.
#[tokio::test]
#[ignore = "a measurement (queue-contract task 5): cargo test --test v170_config gas_fit_cost_rows -- --ignored --nocapture"]
async fn gas_fit_cost_rows() -> anyhow::Result<()> {
    // the build's GAS_CALLBACK: NT_GAS_CALLBACK for another build's run (NT_ACCOUNT_WASM), else this tree's
    let cb = ceiling::gas_callback();
    let swap = 150u64;
    let base = swap + 5 + cb + 5 + ceiling::gas_overhead() + 10;
    let env = Env::new().await?;
    let u = env.user("cost", 20 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let relayer = relayer_of(&env, &u).await?;
    let amount = NEAR / 10;
    ok(env.exec(&u.device, &u.account, env.buy_ops(4 * amount, 1, true), "setup", NEAR).await?)?;
    ok(env
        .exec(
            &u.device,
            &u.account,
            json!([{"NearDeposit": {"amount": (2 * amount).to_string()}}]),
            "wrap",
            NEAR,
        )
        .await?)?;
    let id = place_buy(&env, &u, amount, json!([env.rhea.id()])).await?;
    let swap_op = |sd: bool| {
        let mut ops = vec![];
        if sd {
            ops.push(json!({"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}));
        }
        ops.push(json!({"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": amount.to_string(),
            "msg": env.rhea_msg(env.wrap.id(), env.meme.id(), amount, 1, false), "gas": (swap * TGAS).to_string()}}));
        Value::Array(ops)
    };
    let balance = || async {
        env.worker.fast_forward(5).await?;
        env.near_balance(&u.account).await
    };
    let field = |r: &ExecutionFinalResult, event: &str, k: &str| -> u128 {
        r.logs()
            .iter()
            .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("EVENT_JSON:")?).ok())
            .find(|v| v["event"] == event)
            .and_then(|v| v["data"][k].as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(0)
    };
    let report = |who: &str, prepaid: u64, r: &ExecutionFinalResult, b0: u128, b1: u128| {
        let fee = field(r, "settled", "fee");
        let delta = b1 as i128 - b0 as i128;
        // A5: prepaid gas bought at max(price, 1e9) up front; A7: unused gas refunded at that price
        let net = -(delta + fee as i128);
        println!(
            "COST {who} | prepaid {prepaid} TGas | gas_spend {} yocto | burnt {:.3} TGas | account delta {delta} yocto | fee {fee} | net gas cost {net} | refund (prepaid x 1e9 - net) {}",
            field(r, "execute", "gas_spend"),
            tgas_total(r),
            i128::from(prepaid) * 1_000_000_000_000 * 1_000_000_000 - net
        );
    };
    let sell_amt = env.ft_balance(env.meme.id(), &u.account).await? / 4;
    let sell_op = || {
        json!([{"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.rhea.id(), "amount": sell_amt.to_string(),
            "msg": env.rhea_msg(env.meme.id(), env.wrap.id(), sell_amt, 1, false), "gas": (swap * TGAS).to_string()}}])
    };
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let sell_id: u64 = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(
            json!({"token_in": env.meme.id(), "token_out": env.wrap.id(), "amount_in": sell_amt.to_string(),
            "min_out": "1", "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(),
            "dexes": [env.rhea.id()]}),
        )
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?
    .json::<String>()?
    .parse()?;
    for (who, order, ops, prepaid) in [
        ("device buy", None, swap_op(false), base),
        ("relayer buy", Some(id), swap_op(true), base + 10 + 5),
        ("device sell (fee from NEAR)", None, sell_op(), base),
        ("relayer sell (fee from NEAR)", Some(sell_id), sell_op(), base),
    ] {
        let b0 = balance().await?;
        let call = match order {
            None => {
                let exp = env.now_ns().await? + 60_000_000_000;
                u.device
                    .call(&u.account, "execute")
                    .args_json(json!({"ops": ops, "client_order_id": who.split(' ').nth(1).unwrap_or("x"),
                    "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
            }
            Some(id) => relayer
                .call(&u.account, "execute_order")
                .args_json(json!({"order_id": id.to_string(), "ops": ops, "revision": "0"})),
        };
        let r = okr(call.gas(Gas::from_tgas(prepaid)).transact().await?)?;
        if order.is_some() {
            assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{who}: {:?}", r.logs());
        }
        let b1 = balance().await?;
        report(who, prepaid, &r, b0, b1);
    }
    Ok(())
}

/// 5d review M1, a measurement: the gas of an automation-key install with no pending relayer
/// addition, and with one pending at the last slot (223: the install's pq scan hashes all 192
/// addition slots), then of the sync that refuses that key (it learns the key's slot into `rl`).
/// Run against another build with NT_ACCOUNT_WASM to compare.
#[tokio::test]
#[ignore = "a measurement (5d review M1): cargo test --test v170_config d5_rl_install_and_sync_gas -- --ignored --nocapture"]
async fn d5_rl_install_and_sync_gas() -> anyhow::Result<()> {
    let env = unallocated_env().await?;
    let u = env.user("rlgas", 20 * NEAR, (2 * NEAR, 100 * NEAR)).await?;
    let stranger = sub(&env.root, "rlgas-s", 10 * NEAR).await?;
    ok(allocate(&env, &u.account).await?)?;
    let key = || near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    let install = |pk: String| {
        owner_do(&u, "owner_set_automation_key", json!({"public_key": pk, "allowance": NEAR.to_string()}), 50)
    };
    let plain = okr(install(key().public_key().to_string()).await?)?;
    let k2 = key().public_key().to_string();
    let listed = json!({"relayer": {"keys": [{"idx": 223, "key": k2}]}});
    publish(&env, &read(2, listed.clone(), json!([]))).await?;
    let s1 = okr(sync_acc(&stranger, &u.account, NEAR).await?)?;
    let pending = okr(install(k2.clone()).await?)?;
    let refusal = json!([{"at": "3", "relayer": {"key": k2, "idx": 223, "refused": true}}]);
    publish(&env, &read(3, listed, refusal)).await?;
    let s2 = okr(sync_acc(&stranger, &u.account, 0).await?)?;
    println!(
        "install, no pending addition {:.2} TGas; install, addition pending at slot 223 {:.2} TGas; sync publishing the addition {:?}; sync refusing the installed key {:?}",
        first_receipt_tgas(&plain),
        first_receipt_tgas(&pending),
        gas_by_receipt(&s1),
        gas_by_receipt(&s2)
    );
    Ok(())
}

/// Card queue-contract, gas-fit (the builder record per order): an account hopped from the published 1.6.0 code to
/// this build places builder orders, the relayer fires one, the device cancels one, a later placement prunes the
/// expired one; each view shows its builder while it lives, each removal takes its `ob` record, and no `obi` key
/// is ever written. Red at dc8a88645 (its `save_order` lists every builder order in `obi`).
#[tokio::test]
async fn gas_fit_builder_orders_after_the_hop_from_160() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let u = env.user("ob160", 20 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let partner = sub(&env.root, "partner", NEAR).await?;
    let target = match std::env::var("NT_ACCOUNT_WASM") {
        Ok(p) => std::fs::read(p)?,
        Err(_) => out("trading_account"),
    };
    let hash = env.deploy_global(target).await?;
    ok(owner_do(&u, "owner_upgrade", json!({"code_hash": hash}), 300).await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    assert_eq!(pstate(&env, &u.account).await?["allocated"], true);
    let relayer = relayer_of(&env, &u).await?;
    ok(owner_do(&u, "owner_approve_builder", json!({"builder": partner.id(), "max_fee": 1_000}), 50).await?)?;
    let place = |exp: u64| {
        let (dev, acc) = (u.device.clone(), u.account.clone());
        let args = json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": (NEAR / 10).to_string(),
            "min_out": "1", "trigger_meta": "", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()],
            "builder": {"b": partner.id(), "f": 1_000}});
        async move {
            let r = okr(dev
                .call(&acc, "place_order")
                .args_json(args)
                .gas(Gas::from_tgas(30))
                .transact()
                .await?)?;
            anyhow::Ok(r.json::<String>()?.parse::<u64>()?)
        }
    };
    let keys = || async {
        let s = env.worker.view_state(&u.account).await?;
        let ob: Vec<u64> = s
            .keys()
            .filter(|k| k.len() == 10 && k.starts_with(b"ob"))
            .map(|k| u64::from_le_bytes(k[2..].try_into().unwrap()))
            .collect();
        anyhow::Ok((s.contains_key(b"obi".as_slice()), ob))
    };
    let (worker, acc) = (&env.worker, &u.account);
    let builder_of = |id: u64| async move {
        let v: Value =
            worker.view(acc, "get_order").args_json(json!({"order_id": id.to_string()})).await?.json()?;
        anyhow::Ok(v["builder"].clone())
    };
    let far = env.now_ns().await? + 3_600_000_000_000;
    let soon = env.now_ns().await? + 20_000_000_000;
    let (fired, cancelled, pruned) = (place(far).await?, place(far).await?, place(soon).await?);
    let (obi, mut ob) = keys().await?;
    ob.sort_unstable();
    assert_eq!(
        (obi, ob),
        (false, vec![fired, cancelled, pruned]),
        "one `ob` record per builder order, no list"
    );
    assert_eq!(builder_of(fired).await?, json!({"b": partner.id(), "f": 1_000}));
    let r = okr(fire(&relayer, &u, fired, env.buy_ops(NEAR / 10, 1, true)).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{:?}", r.logs());
    let paid =
        r.logs().iter().any(|l| l.contains("\"event\":\"settled\"") && !l.contains("\"builder_fee\":\"0\""));
    assert!(paid, "the fire paid the builder: {:?}", r.logs());
    ok(u.device
        .call(&u.account, "cancel_order")
        .args_json(json!({"order_id": cancelled.to_string()}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    while env.now_ns().await? <= soon {
        env.worker.fast_forward(10).await?;
    }
    let later = place(far).await?;
    assert_eq!(builder_of(pruned).await?, Value::Null, "pruned");
    let (obi, ob) = keys().await?;
    assert_eq!((obi, ob), (false, vec![later]), "fired, cancelled and pruned took their records");
    Ok(())
}

/// 5d2 (review Minor), on a real hop from the published 1.6.0 code: a relayer key 1.6.0
/// installed has no `rl` entry; the update's allocation (`receive_allocation`, factory-paid)
/// writes it, so a refusal by name reaches the key. Red on c13316b1 (NT_ACCOUNT_WASM = the hop's
/// target). Prints the gas of the allocation and of both syncs (deposit 0).
#[tokio::test]
async fn d5_pre170_relayer_key_refused_after_the_hop() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let u = env.user("pre170", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "pre170-s", 10 * NEAR).await?;
    let relayer = relayer_of(&env, &u).await?;
    let target = match std::env::var("NT_ACCOUNT_WASM") {
        Ok(p) => std::fs::read(p)?,
        Err(_) => out("trading_account"),
    };
    let hash = env.deploy_global(target).await?;
    ok(owner_do(&u, "owner_upgrade", json!({"code_hash": hash}), 300).await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    let has_rl = |s: std::collections::HashMap<Vec<u8>, Vec<u8>>| s.contains_key(b"rl".as_slice());
    let mut got: Vec<(&str, String)> = vec![];
    // UNR-D-01 (2A): funded migrating accounts self-allocate K_PX and seed `rl` directly inside migrate().
    got.push((
        "rl after the hop",
        has_rl(env.worker.view_state(&u.account).prefix(b"rl").await?).to_string(),
    ));
    let k = relayer.secret_key().public_key().to_string();
    let listed = json!({"relayer": {"keys": [{"idx": 40, "key": k}]}});
    publish(&env, &read(1, listed.clone(), json!([]))).await?;
    let s1 = okr(sync_acc(&stranger, &u.account, 0).await?)?;
    let id = place_buy(&env, &u, NEAR / 10, json!([env.rhea.id()])).await?;
    let refusal = json!([{"at": "2", "relayer": {"key": k, "idx": 40, "refused": true}}]);
    publish(&env, &read(2, listed, refusal)).await?;
    let s2 = okr(sync_acc(&stranger, &u.account, 0).await?)?;
    let f = fire(&relayer, &u, id, env.buy_ops(NEAR / 10, 1, true)).await?;
    let fired = match f.clone().into_result() {
        Ok(_) => "ok".to_string(),
        Err(e) => format!("{e:?}")
            .split("Smart contract panicked: ")
            .nth(1)
            .unwrap_or("?")
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || *c == '_')
            .collect(),
    };
    got.push(("relayer fire after the refusal", fired));
    println!(
        "sync publishing the addition {:?}; sync refusing the key {:?}",
        gas_by_receipt(&s1),
        gas_by_receipt(&s2)
    );
    assert_eq!(
        got,
        vec![
            ("rl after the hop", "true".to_string()),
            ("relayer fire after the refusal", "E_KEY_REFUSED".to_string())
        ]
    );
    Ok(())
}

/// A secp256k1 public key (the 65 B kind): its config string, and its bytes as the contract
/// stores a `PublicKey` in borsh (a 4 B length, the curve byte, 64 B).
fn secp_key(i: u8) -> (String, Vec<u8>) {
    let raw = [i; 64];
    let mut b = 65u32.to_le_bytes().to_vec();
    b.push(1);
    b.extend(raw);
    (format!("secp256k1:{}", bs58::encode(raw).into_string()), b)
}

/// The factory's `receive_allocation` with `yocto` attached, at 100 TGas (a measurement's call).
async fn allocate_paying(env: &Env, acc: &AccountId, yocto: u128) -> anyhow::Result<ExecutionFinalResult> {
    Ok(env
        .factory
        .as_account()
        .call(acc, "receive_allocation")
        .deposit(NearToken::from_yoctonear(yocto))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)
}

/// `rl_missing` of the `event` a transaction logged.
fn rl_missing_of(r: &ExecutionFinalResult, event: &str) -> Option<u64> {
    let l = r.logs().into_iter().find(|l| l.contains(&format!("\"event\":\"{event}\"")))?.to_string();
    let v: Value = serde_json::from_str(l.strip_prefix("EVENT_JSON:")?).ok()?;
    v["data"]["rl_missing"].as_u64()
}

/// 5d2 review 2 (C), a measurement on real hops from the published 1.6.0 code: what the `rl` seed
/// costs. One key (installed by 1.6.0): a sync that can't pay for its entry (deposit 0), the
/// paid sync that writes it, and a sync with nothing missing, all three on the same empty
/// publication. The worst case: the role cap of 8 keys (secp256k1, no `rl`), each with an addition
/// pending in `pq` at the last slots, seeded in one call, by `receive_allocation` and by a sync.
/// Run against another build with NT_ACCOUNT_WASM (the hop's target) to compare.
#[tokio::test]
#[ignore = "a measurement (5d2 review 2): cargo test --test v170_config d5_rl_seed_gas -- --ignored --nocapture"]
async fn d5_rl_seed_gas() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let stranger = sub(&env.root, "seedgas-s", 30 * NEAR).await?;
    let target = match std::env::var("NT_ACCOUNT_WASM") {
        Ok(p) => std::fs::read(p)?,
        Err(_) => out("trading_account"),
    };
    let hash = env.deploy_global(target).await?;
    let (a, b, c) = (
        env.user("sga", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?,
        env.user("sgb", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?,
        env.user("sgc", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?,
    );
    relayer_of(&env, &c).await?;
    for u in [&a, &b, &c] {
        ok(owner_do(u, "owner_upgrade", json!({"code_hash": hash}), 300).await?)?;
    }
    let tgas = |r: &ExecutionFinalResult| {
        let all = gas_by_receipt(r);
        // the account's last receipt: the allocation itself, or a sync's callback
        all.iter().rfind(|(id, _)| id.ends_with(".tt.test.near")).map(|(_, g)| *g).unwrap_or(0.0)
    };
    // b: the fixed allocation alone; c: a payment that leaves its one key without an entry
    let alloc_b = okr(allocate_paying(&env, &b.account, ALLOCATION).await?)?;
    let alloc_c = okr(allocate_paying(&env, &c.account, 19 * NEAR / 1_000).await?)?;
    publish(&env, &read(1, json!({}), json!([]))).await?;
    let c_unpaid = okr(sync_acc(&stranger, &c.account, 0).await?)?;
    let c_paid = okr(sync_acc(&stranger, &c.account, NEAR).await?)?;
    let c_after = okr(sync_acc(&stranger, &c.account, 0).await?)?;
    println!(
        "1 key, an empty publication: allocation alone (no key) {:.2} TGas; allocation that can't pay for the entry {:.2} (rl_missing {:?}); sync callback, key missing, deposit 0: {:.2} (rl_missing {:?}); the paid sync that writes the entry {:.2} (rl_missing {:?}); sync callback, nothing missing {:.2} (rl_missing {:?})",
        tgas(&alloc_b),
        tgas(&alloc_c),
        rl_missing_of(&alloc_c, "config_allocated"),
        tgas(&c_unpaid),
        rl_missing_of(&c_unpaid, "config_synced"),
        tgas(&c_paid),
        rl_missing_of(&c_paid, "config_synced"),
        tgas(&c_after),
        rl_missing_of(&c_after, "config_synced")
    );
    // 8 secp256k1 additions at the last slots, pending on a and b (their role sets still empty)
    let keys: Vec<(String, Vec<u8>)> = (1..=8).map(secp_key).collect();
    let adds: Vec<Value> =
        keys.iter().enumerate().map(|(i, (s, _))| json!({"idx": 216 + i, "key": s})).collect();
    publish(&env, &read(2, json!({"relayer": {"keys": adds}}), json!([]))).await?;
    let pend_a = okr(sync_acc(&stranger, &a.account, NEAR).await?)?;
    let pend_b = okr(sync_acc(&stranger, &b.account, NEAR).await?)?;
    // the role sets as code before 1.7.0 could leave them at the cap: 8 keys, no rl
    let mut set = 8u32.to_le_bytes().to_vec();
    for (_, k) in &keys {
        set.extend(k);
    }
    for u in [&a, &b] {
        env.worker.patch_state(&u.account, b"ar", &set).await?;
    }
    let alloc_a = okr(allocate_paying(&env, &a.account, 3 * NEAR / 100).await?)?;
    let b_unpaid = okr(sync_acc(&stranger, &b.account, 0).await?)?;
    let b_paid = okr(sync_acc(&stranger, &b.account, NEAR).await?)?;
    println!(
        "8 secp256k1 keys, each with a pending addition: the syncs that stored the 8 pending items {:.2} / {:.2} TGas; receive_allocation seeding all 8: {:.2} (rl_missing {:?}); sync callback, 8 missing, deposit 0: {:.2} (rl_missing {:?}); sync callback seeding all 8: {:.2} (rl_missing {:?})",
        tgas(&pend_a),
        tgas(&pend_b),
        tgas(&alloc_a),
        rl_missing_of(&alloc_a, "config_allocated"),
        tgas(&b_unpaid),
        rl_missing_of(&b_unpaid, "config_synced"),
        tgas(&b_paid),
        rl_missing_of(&b_paid, "config_synced")
    );
    Ok(())
}

/// TA 1.7.0 WP10 (247-gas-key.md A4, A6, A14, A15, B13; plan O-09; review M1: rows that reach callbacks, access keys
/// and receipt order keep a sandbox test): a device rotates the automation key between platform-listed keys (here the
/// owner's accepted `relayer` additions at 40-43), each a NEP-611 gas key whose fires are V1 transactions.
/// - A15: a rotation lands as `next`; a second one replaces the unfired `next` (retired);
/// - B13: the platform's top-up funds the `next` key by name (queue-contract Q9: from outside, no TA door);
/// - A6: the current (plain) key keeps firing while a `next` waits; A4: `next`'s first fire promotes it, and the old
///   key is refused from then on;
/// - A14: `retire_now` makes the new key current when its AddKey lands.
#[tokio::test]
async fn wp10_device_rotation_between_listed_gas_keys() -> anyhow::Result<()> {
    use integration_tests::v1::{fire, panic_code, wk, Rpc};
    use near_crypto::{KeyType, SecretKey as CSecretKey};
    let env = unallocated_env().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let (u, stranger) = allocated_user(&env, "rot").await?;
    let ta = u.account.to_string();
    let ks: Vec<CSecretKey> = (0..4).map(|_| CSecretKey::from_random(KeyType::ED25519)).collect();
    let rel = json!({"keys": ks.iter().enumerate()
        .map(|(i, k)| json!({"idx": 40 + i, "key": k.public_key().to_string()})).collect::<Vec<_>>()});
    publish(&env, &read(1, json!({"relayer": rel}), json!([]))).await?;
    ok(owner_do(&u, "owner_accept_config", json!({"section": "relayer:0", "hash": rel_hash(&rel)}), 200)
        .await?)?;
    ok(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
    let pk = |i: usize| ks[i].public_key().to_string();
    let flags = |a: &Value, i: usize| {
        a["keys"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["public_key"] == pk(i))
            .map(|e| e["flags"].as_u64().unwrap())
    };
    let view = || async { anyhow::Ok(env.worker.view(&u.account, "get_automation").await?.json::<Value>()?) };
    // K0: the owner's plain key, listed at 40
    ok(owner_do(
        &u,
        "owner_set_automation_key",
        json!({"public_key": wk(&ks[0]), "allowance": NEAR.to_string()}),
        100,
    )
    .await?)?;
    let rotate = |i: usize, mode: Value| json!([{"RotateAutomation": {"public_key": wk(&ks[i]), "gas_key": true, "allowance": "0", "mode": mode}}]);
    // A15: K1 lands as next, then K2 replaces the unfired K1
    ok(dev_do(&env, &u, rotate(1, Value::Null)).await?)?;
    assert_eq!(flags(&view().await?, 1), Some(1), "K1 next");
    ok(dev_do(&env, &u, rotate(2, Value::Null)).await?)?;
    let a = view().await?;
    assert_eq!((flags(&a, 1).map(|f| f & 3), flags(&a, 2)), (Some(2), Some(1)), "K1 retired, K2 next: {a}");
    assert_eq!(a["current"], pk(0));
    // B13: the next key is funded by name, from outside (queue-contract Q9)
    rpc.top_up(&sub(&u.owner, "hot", NEAR).await?, &ta, &ks[2].public_key(), NEAR / 2).await?;
    assert_eq!(rpc.gas_key(&ta, &ks[2].public_key()).await?.0, NEAR / 2);
    // A6: the current plain key K0 still fires
    let k0 = Account::from_secret_key(u.account.clone(), ks[0].to_string().parse()?, &env.worker);
    let id = place_buy(&env, &u, NEAR / 10, json!([env.rhea.id()])).await?;
    ok(k0
        .call(&u.account, "execute_order")
        .args_json(
            json!({"order_id": id.to_string(), "ops": env.buy_ops(NEAR / 10, 1, true), "revision": "0"}),
        )
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    // A4: K2's first (V1) fire promotes it; K0 is refused from then on
    let id = place_buy(&env, &u, NEAR / 10, json!([env.rhea.id()])).await?;
    let r = rpc.send(&ta, &ks[2], true, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
    assert_eq!(panic_code(&r), None, "{r}");
    let a = view().await?;
    assert_eq!(a["current"], pk(2), "{a}");
    assert_eq!(flags(&a, 0).map(|f| f & 2), Some(2), "K0 retired: {a}");
    let id = place_buy(&env, &u, NEAR / 10, json!([env.rhea.id()])).await?;
    let r = k0
        .call(&u.account, "execute_order")
        .args_json(
            json!({"order_id": id.to_string(), "ops": env.buy_ops(NEAR / 10, 1, true), "revision": "0"}),
        )
        .gas(Gas::from_tgas(250))
        .transact()
        .await?;
    fails_with(&r, "E_AUTOMATION_RETIRED");
    // A14: retire_now to K3 makes it current when its AddKey lands; K2 retired
    ok(dev_do(&env, &u, rotate(3, json!("retire_now"))).await?)?;
    let a = view().await?;
    assert_eq!(a["current"], pk(3), "{a}");
    assert_eq!(flags(&a, 2).map(|f| f & 2), Some(2), "K2 retired: {a}");
    Ok(())
}

/// TA 1.7.0 C70-81 (plan D10, X70-01): a revoke after a rotation (`next` set) keeps 1.6.0's meaning for the whole
/// slot: the device's `revoke_automation` at the terminal's 1.7.0 30 TGas deletes the current plain key on chain
/// (`view_access_key`) and logs 1.6.0's `automation_revoked{}`; the unfired `next` gas key, whose DeleteKey does not
/// fit, is retired (refused, nothing left to promote) and `retry_dead_keys` deletes it on chain. The pause after a
/// rotation keeps both keys and `next` inherits it (its first fire refused). RED on a35bddc0d: the revoke paused.
#[tokio::test]
async fn c70_81_revoke_after_a_rotation_vacates_next_too() -> anyhow::Result<()> {
    use integration_tests::v1::{fire, panic_code, wk, Rpc};
    use near_crypto::{KeyType, SecretKey as CSecretKey};
    let env = unallocated_env().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    // both accounts before the publish (it swaps the factory's code for the config mock)
    let users = [(allocated_user(&env, "rvn").await?, false), (allocated_user(&env, "pzn").await?, true)];
    let ks: Vec<CSecretKey> = (0..4).map(|_| CSecretKey::from_random(KeyType::ED25519)).collect();
    let rel = json!({"keys": ks.iter().enumerate()
        .map(|(i, k)| json!({"idx": 40 + i, "key": k.public_key().to_string()})).collect::<Vec<_>>()});
    publish(&env, &read(1, json!({"relayer": rel}), json!([]))).await?;
    let pk = |i: usize| ks[i].public_key().to_string();
    let rotate = |i: usize| json!([{"RotateAutomation": {"public_key": wk(&ks[i]), "gas_key": true, "allowance": "0"}}]);
    for ((u, stranger), pause) in users {
        let ta = u.account.to_string();
        ok(owner_do(
            &u,
            "owner_accept_config",
            json!({"section": "relayer:0", "hash": rel_hash(&rel)}),
            200,
        )
        .await?)?;
        ok(sync_acc(&stranger, &u.account, NEAR / 10).await?)?;
        let (cur, next) = if pause { (2, 3) } else { (0, 1) };
        ok(owner_do(
            &u,
            "owner_set_automation_key",
            json!({"public_key": wk(&ks[cur]), "allowance": NEAR.to_string()}),
            100,
        )
        .await?)?;
        ok(dev_do(&env, &u, rotate(next)).await?)?;
        let a: Value = env.worker.view(&u.account, "get_automation").await?.json()?;
        assert_eq!(a["current"], pk(cur), "{a}");
        assert!(rpc.key(&ta, &pk(next)).await?.is_ok(), "next installed");
        if pause {
            let r = okr(dev_do(&env, &u, json!([{"PauseAutomation": {}}])).await?)?;
            assert!(r.logs().iter().any(|l| l.contains("\"event\":\"automation_paused\"")), "{:?}", r.logs());
            // queue-contract Q9: next's float from outside
            rpc.top_up(&sub(&u.owner, "hot", NEAR).await?, &ta, &ks[next].public_key(), NEAR / 2).await?;
            let id = place_buy(&env, &u, NEAR / 10, json!([env.rhea.id()])).await?;
            let f = rpc.send(&ta, &ks[next], true, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
            assert_eq!(
                panic_code(&f).as_deref(),
                Some("E_AUTOMATION_RETIRED"),
                "next inherits the pause: {f}"
            );
            for i in [cur, next] {
                assert!(rpc.key(&ta, &pk(i)).await?.is_ok(), "paused: K{i} kept");
            }
        } else {
            env.worker.fast_forward(120).await?; // not in flight: the gas key's DeleteKey goes at once too
                                                 // at the terminal's 1.7.0 30 TGas (limits.ts DEVICE_GAS_BY_TA) one DeleteKey fits: the current key's; `next` waits retired
            let r = u.device.call(&u.account, "revoke_automation").gas(Gas::from_tgas(30)).transact().await?;
            println!("GAS device revoke_automation (current + next, 30 TGas): {:?}", gas_by_receipt(&r));
            let r = okr(r)?;
            let revoked = "EVENT_JSON:{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"automation_revoked\",\"data\":{}}";
            assert_eq!(
                r.logs().iter().filter(|l| **l == revoked).count(),
                1,
                "1.6.0's event: {:?}",
                r.logs()
            );
            assert!(rpc.key(&ta, &pk(cur)).await?.is_err(), "K{cur} deleted on chain");
            assert!(rpc.key(&ta, &pk(next)).await?.is_ok(), "K{next}'s DeleteKey did not fit in 30 TGas");
            let a: Value = env.worker.view(&u.account, "get_automation").await?.json()?;
            assert!(a["current"].is_null(), "vacated: {a}");
            let held = a["keys"].as_array().unwrap().iter().find(|e| e["public_key"] == pk(next)).cloned();
            // F_RETIRED (2) without F_NEXT (1): refused, nothing left to promote
            assert_eq!(
                held.map(|e| e["flags"].as_u64().unwrap() & 3),
                Some(2),
                "K{next} retired, not next: {a}"
            );
            let r = stranger.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(50)).transact().await?;
            println!("GAS retry_dead_keys (the held next): {:?}", gas_by_receipt(&r));
            ok(r)?;
            assert!(rpc.key(&ta, &pk(next)).await?.is_err(), "K{next} deleted by retry_dead_keys");
            let a: Value = env.worker.view(&u.account, "get_automation").await?.json()?;
            assert!(a["current"].is_null() && a["keys"] == json!([]), "vacated: {a}");
        }
    }
    Ok(())
}
