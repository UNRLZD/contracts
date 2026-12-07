//! C70-77 gas needs (queue-contract, the G4 / view / callback class; docs/contracts/ta-170-config-pages.md §5.2):
//! what each step really needs, measured with gas above the need, and the gas profile behind it. Measurements:
//! they print every figure and assert nothing about budgets.
//! - `need_sandbox_fees`: the sandbox's protocol fee lines the sizing rests on (compare with mainnet's
//!   `EXPERIMENTAL_protocol_config`).
//! - `need_view_and_restrict_only`: the real factory's `get_platform_pages` per page count, as a call and inside a
//!   sync, and the restrict-only sync (`pages: []`) at R full on the real factory at 150 TGas.
//! - `need_init_direct`: trading-account `init` called directly at 300 TGas with the init read the factory builds,
//!   per content kind (overlay pages, the narrowing pages at N_INIT, the restriction set at R, relayer pages).
//! - `need_gen_bump_full_pc`: an 8-page overlay `gen` bump on an account whose `pc` is at the bound, R full.
//!
//!   cargo test --test v170_gas_needs -- --ignored --nocapture --test-threads 1
use integration_tests::pages::{self, Pages};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, AccountId};
use serde_json::{json, Value};
use std::collections::BTreeMap;

async fn admin(env: &Env, method: &str, args: Value) -> anyhow::Result<ExecutionFinalResult> {
    Ok(env
        .admin
        .call(env.factory.id(), method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

async fn sync_at(
    by: &Account,
    acc: &AccountId,
    deposit: u128,
    asked: Option<&[&str]>,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    let c = by.call(acc, "sync_platform_config");
    let c = match asked {
        Some(a) => c.args_json(json!({ "pages": a })),
        None => c,
    };
    Ok(c.deposit(NearToken::from_yoctonear(deposit)).gas(Gas::from_tgas(tgas)).transact().await?)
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

fn ed(i: u32) -> String {
    let mut b = [0x5au8; 32];
    b[..4].copy_from_slice(&i.to_le_bytes());
    format!("ed25519:{}", bs58::encode(b).into_string())
}

fn secp(i: u32) -> String {
    let mut b = [0x3cu8; 64];
    b[..4].copy_from_slice(&i.to_le_bytes());
    format!("secp256k1:{}", bs58::encode(b).into_string())
}

/// G7's entry: a 64-char id, RheaDcl, orderable, one `under` rule id of `l` chars.
fn typical(i: u64, l: usize) -> Value {
    json!({"id": format!("{}{i:03}.near", "v".repeat(56)), "idx": i, "family": "RheaDcl", "orderable": true,
        "token_rule": {"under": [format!("{}.near", "t".repeat(l - 5))], "exact": []}})
}

/// Every optional field an overlay entry may carry (no programs: those are Plach's), 2 + 2 rule ids.
fn rich(i: u64) -> Value {
    json!({"id": format!("{}{i:03}.near", "r".repeat(48)), "idx": i, "family": "RheaDcl",
        "quote": format!("{}{i:03}.near", "q".repeat(12)), "orderable": true, "chain_leg": true, "relayer": true,
        "enabled": true, "max_gas_tgas": 180, "leg2_min_gas_tgas": 60,
        "token_rule": {"under": [format!("{}{i:03}.near", "u".repeat(10)), format!("{}{i:03}.near", "w".repeat(10))],
            "exact": [format!("{}{i:03}.near", "x".repeat(10)), format!("{}{i:03}.near", "y".repeat(10))]}})
}

fn page_of(k: u64, gen: u32, f: &dyn Fn(u64) -> Value) -> String {
    let es: Vec<Value> = (28 * k..28 * k + 28).map(f).collect();
    json!({"gen": gen, "entries": es}).to_string()
}

/// A receipt's burn and its gas profile (lines of at least 0.05 TGas), by method; the transaction's own receipt
/// is its first.
async fn profile(env: &Env, what: &str, r: &ExecutionFinalResult, sender: &AccountId) -> anyhow::Result<()> {
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), sender).await?;
    let t =
        |g: &Value| g.as_u64().or_else(|| g.as_str().and_then(|s| s.parse().ok())).unwrap_or(0) as f64 / 1e12;
    let mut calls: BTreeMap<String, (String, f64)> = BTreeMap::new();
    for rc in st["receipts"].as_array().cloned().unwrap_or_default() {
        for a in rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default() {
            if let Some(f) = a.get("FunctionCall") {
                calls.insert(
                    rc["receipt_id"].as_str().unwrap_or_default().to_string(),
                    (f["method_name"].as_str().unwrap_or_default().to_string(), t(&f["gas"])),
                );
            }
        }
    }
    let first =
        st["transaction_outcome"]["outcome"]["receipt_ids"][0].as_str().unwrap_or_default().to_string();
    for a in st["transaction"]["actions"].as_array().cloned().unwrap_or_default() {
        if let Some(f) = a.get("FunctionCall") {
            calls
                .entry(first.clone())
                .or_insert((f["method_name"].as_str().unwrap_or_default().to_string(), t(&f["gas"])));
        }
    }
    for o in st["receipts_outcome"].as_array().cloned().unwrap_or_default() {
        let id = o["id"].as_str().unwrap_or_default();
        let (m, att) = calls.get(id).cloned().unwrap_or_else(|| ("(no call)".into(), 0.0));
        let burnt = t(&o["outcome"]["gas_burnt"]);
        let status = if o["outcome"]["status"].get("Failure").is_some() { "FAILED" } else { "ok" };
        println!(
            "PROFILE {what}: {m} on {}: burnt {burnt:.3} of {att:.3} attached, {status}",
            o["outcome"]["executor_id"].as_str().unwrap_or_default()
        );
        let mut lines: Vec<(String, f64)> = o["outcome"]["metadata"]["gas_profile"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|p| {
                (
                    format!(
                        "{}:{}",
                        p["cost_category"].as_str().unwrap_or(""),
                        p["cost"].as_str().unwrap_or("")
                    ),
                    t(&p["gas_used"]),
                )
            })
            .filter(|(_, g)| *g >= 0.05)
            .collect();
        lines.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (c, g) in lines {
            println!("PROFILE {what}:   {m} {c} {g:.3}");
        }
    }
    Ok(())
}

/// Restriction items for `restrict_platform`: relayer refusals at `slots`, the 16 venue patch slots on Rhea, then
/// feature switch-offs.
fn restrict_items(env: &Env, slots: std::ops::Range<u32>) -> Vec<Value> {
    (0..16u32)
        .map(|i| json!({"venues": {"id": env.rhea.id(), "max_gas_tgas": 240 - i}}))
        .chain(slots.map(|s| json!({"relayer": {"key": ed(1_000 + s), "idx": s, "refused": true}})))
        .chain((0..256u32).map(|b| json!({"features": {"bit": b, "on": false}})))
        .collect()
}

/// Adds `items` until the factory refuses E_RESTRICT_SIZE; returns how many it took and the set's bytes.
async fn restrict_to_r(env: &Env, items: &[Value]) -> anyhow::Result<(usize, usize)> {
    let mut added = 0;
    for c in items.chunks(40) {
        let r = admin(env, "restrict_platform", json!({ "items": c })).await?;
        if !r.is_success() {
            fails_with(&r, "E_RESTRICT_SIZE");
            for one in c {
                if !admin(env, "restrict_platform", json!({ "items": [one] })).await?.is_success() {
                    break;
                }
                added += 1;
            }
            break;
        }
        added += c.len();
    }
    let v: Value =
        env.worker.view(env.factory.id(), "get_platform_pages").args(pages::ask(&[])).await?.json()?;
    Ok((added, v["restrict"].to_string().len()))
}

/// The taxed page at N_INIT (the worst reads' narrowing fill).
fn taxed_at_n_init() -> String {
    let mut taxed: Vec<Value> = vec![];
    for i in 0.. {
        taxed.push(json!({"suffix": format!("tx{i:03}.near"), "kind": "Nearly", "view_gas_tgas": 5}));
        if pages::page_bytes(&Value::Array(taxed.clone()).to_string()) > pages::N_INIT {
            taxed.pop();
            break;
        }
    }
    Value::Array(taxed).to_string()
}

#[tokio::test]
#[ignore = "measurement: cargo test --test v170_gas_needs need_sandbox_fees -- --ignored --nocapture"]
async fn need_sandbox_fees() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_protocol_config", "params": {"finality": "final"}});
    let v: Value =
        reqwest::Client::new().post(env.worker.rpc_addr()).json(&body).send().await?.json().await?;
    let r = &v["result"];
    let path = std::env::var("NT_FEES_OUT").unwrap_or_else(|_| "/dev/null".into());
    std::fs::write(&path, r.to_string())?;
    println!(
        "FEES sandbox protocol {}: prepaid {} burnt {} data receipt per byte {} base {} regular_op {}",
        r["protocol_version"],
        r["runtime_config"]["wasm_config"]["limit_config"]["max_total_prepaid_gas"],
        r["runtime_config"]["wasm_config"]["limit_config"]["max_gas_burnt"],
        r["runtime_config"]["transaction_costs"]["data_receipt_creation_config"]["cost_per_byte"],
        r["runtime_config"]["transaction_costs"]["data_receipt_creation_config"]["base_cost"],
        r["runtime_config"]["wasm_config"]["regular_op_cost"]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "measurement: cargo test --test v170_gas_needs need_view_and_restrict_only -- --ignored --nocapture"]
async fn need_view_and_restrict_only() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("needv", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "needv-s", 50 * NEAR).await?;
    // restrict-only on a fresh account at R full, before any page is published
    let (added, bytes) = restrict_to_r(&env, &restrict_items(&env, 32..255)).await?;
    println!("NEED R: {added} restrictions, {bytes} B of R {}", pages::MAX_RESTRICT_BYTES);
    for tgas in [150u64, 300] {
        let r = sync_at(&stranger, &u.account, 0, Some(&[]), tgas).await?;
        println!(
            "NEED restrict-only, R full, pages unpublished, {tgas} TGas: synced {:?} refused {:?}",
            events(&r, "config_synced").first().map(|d| d["mode"].clone()),
            events(&r, "config_sync_refused")
        );
        profile(&env, &format!("restrict-only R full {tgas}"), &r, stranger.id()).await?;
    }
    // the pages: overlay pages near P (padded entries), taxed at N_INIT
    let mut p: Pages = BTreeMap::new();
    for k in 0..8u64 {
        let padded = |w: usize| {
            page_of(k, 1, &|i: u64| {
                let mut e = typical(i, 12);
                e["code_hash"] = json!("h".repeat(w));
                e
            })
        };
        let w = (pages::MAX_PAGE_BYTES - 64 - pages::page_bytes(&padded(0))) / 28;
        p.insert(format!("venues:{k}"), Some(padded(w)));
    }
    p.insert("taxed".into(), Some(taxed_at_n_init()));
    for (name, text) in p.iter() {
        let r = admin(&env, "set_platform_config", json!({"pages": { name.clone(): text }})).await?;
        if !r.is_success() {
            println!("NEED set {name}: {:?}", r.failures());
        }
    }
    let v: Value = env
        .worker
        .view(env.factory.id(), "get_platform_pages")
        .args(pages::ask(&pages::PAGES))
        .await?
        .json()?;
    let sizes: Vec<String> = pages::PAGES
        .iter()
        .map(|n| format!("{n}:{}", v["pages"][*n].as_str().map_or(0, pages::page_bytes)))
        .collect();
    println!("NEED pages {sizes:?}; read {} B", v.to_string().len());
    for n in [0usize, 1, 2, 9, 10, 20] {
        let names: Vec<&str> = pages::PAGES[..n].to_vec();
        let r = stranger
            .call(env.factory.id(), "get_platform_pages")
            .args(pages::ask(&names))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        profile(&env, &format!("view call {n} pages"), &r, stranger.id()).await?;
        let read: usize = r.raw_bytes().map(|b| b.len()).unwrap_or(0);
        println!("NEED view as a call, {n} pages: result {read} B");
    }
    for (what, asked, tgas) in [
        ("restrict-only R full, pages published", Some(vec![]), 150u64),
        ("one overlay page", Some(vec!["venues:0"]), 150),
        ("two overlay pages", Some(vec!["venues:0", "venues:1"]), 300),
        ("all 20", None, 300),
    ] {
        let r = sync_at(&stranger, &u.account, 0, asked.as_deref(), tgas).await?;
        println!(
            "NEED sync {what} at {tgas}: synced {:?} refused {:?}",
            events(&r, "config_synced").first().map(|d| d["mode"].clone()),
            events(&r, "config_sync_refused")
        );
        profile(&env, &format!("sync {what}"), &r, stranger.id()).await?;
    }
    Ok(())
}

/// `init` called directly on a fresh account running the 1.7.0 wasm, at 300 TGas, with `text` as its config.
async fn init_direct(env: &Env, n: &mut u32, what: &str, text: &str) -> anyhow::Result<()> {
    *n += 1;
    let acc = sub(&env.root, &format!("init{n}"), 30 * NEAR).await?;
    deploy_code(&acc, &out("trading_account")).await?;
    let cfg: Value = env.factory.view("get_config").await?.json()?;
    let args = json!({"owner": env.root.id(), "fee_config": cfg["fee_config"], "caps": caps_json((NEAR, 5 * NEAR)),
        "dex_allowlist": cfg["dex_allowlist"], "wrap": cfg["wrap"],
        "platform": {"config": text, "paid": (5 * NEAR).to_string()}});
    let r = acc.call(acc.id(), "init").args_json(args).gas(Gas::from_tgas(300)).transact().await?;
    let unread = events(&r, "config_allocated").first().map(|d| d["unread"].clone());
    println!("NEED init {what}: read {} B, unread {unread:?}, ok {}", text.len(), r.is_success());
    profile(env, &format!("init {what}"), &r, acc.id()).await?;
    Ok(())
}

async fn read_of(env: &Env, names: &[&str]) -> anyhow::Result<String> {
    let v: Value =
        env.worker.view(env.factory.id(), "get_platform_pages").args(pages::ask(names)).await?.json()?;
    Ok(v.to_string())
}

const NARROWING: [&str; 8] = ["venues", "taxed", "limits", "features", "fee", "oneclick", "home", "cosign"];

#[tokio::test]
#[ignore = "measurement: cargo test --test v170_gas_needs need_init_direct -- --ignored --nocapture"]
async fn need_init_direct() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let mut n = 0u32;
    init_direct(&env, &mut n, "empty config", &read_of(&env, &NARROWING).await?).await?;
    // typical overlay entries (G7 shape), 8 pages
    for k in 0..8u64 {
        let r = admin(
            &env,
            "set_platform_config",
            json!({"pages": { format!("venues:{k}"): page_of(k, 1, &|i| typical(i, 17)) }}),
        )
        .await?;
        assert!(r.is_success(), "venues:{k}: {:?}", r.failures());
    }
    for k in [1usize, 2, 3, 8] {
        let mut names = NARROWING.to_vec();
        names.extend(pages::PAGES[1..1 + k].iter());
        init_direct(
            &env,
            &mut n,
            &format!("{k} typical overlay pages ({} entries)", 28 * k),
            &read_of(&env, &names).await?,
        )
        .await?;
    }
    // room for the narrowing pages under E_PC_SIZE: keep venues:0 and venues:1 only
    let mut drop = serde_json::Map::new();
    for k in 2..8 {
        drop.insert(format!("venues:{k}"), Value::Null);
    }
    ok(admin(&env, "set_platform_config", json!({ "pages": drop })).await?)?;
    // the narrowing pages at N_INIT (taxed)
    ok(admin(&env, "set_platform_config", json!({"pages": {"taxed": taxed_at_n_init()}})).await?)?;
    init_direct(&env, &mut n, "N_INIT taxed", &read_of(&env, &NARROWING).await?).await?;
    let mut a = NARROWING.to_vec();
    a.extend(pages::PAGES[1..4].iter());
    init_direct(
        &env,
        &mut n,
        "N_INIT taxed + 3 typical overlay pages (config A shape)",
        &read_of(&env, &a).await?,
    )
    .await?;
    // rich entries on venues:0: a fresh factory (an index is append-only within a gen), taxed at N_INIT and
    // typical entries on venues:1 as before
    let env = Env::new().await?;
    ok(admin(&env, "set_platform_config", json!({"pages": {"taxed": taxed_at_n_init()}})).await?)?;
    ok(admin(
        &env,
        "set_platform_config",
        json!({"pages": {"venues:1": page_of(1, 1, &|i| typical(i, 17))}}),
    )
    .await?)?;
    ok(admin(&env, "set_platform_config", json!({"pages": {"venues:0": page_of(0, 1, &rich)}})).await?)?;
    let mut b = NARROWING.to_vec();
    b.push("venues:0");
    init_direct(&env, &mut n, "N_INIT taxed + 1 rich overlay page", &read_of(&env, &b).await?).await?;
    // a relayer page: 56 secp256k1 additions
    let keys: Vec<Value> = (0..56u32).map(|i| json!({"idx": 32 + i, "key": secp(i)})).collect();
    let r = admin(
        &env,
        "set_platform_config",
        json!({"pages": {"relayer:0": json!({"gen": 1, "keys": keys}).to_string()}}),
    )
    .await?;
    println!("NEED relayer:0 set ok {} {:?}", r.is_success(), r.failures());
    let mut c = NARROWING.to_vec();
    c.push("relayer:0");
    init_direct(&env, &mut n, "N_INIT taxed + relayer:0 (56 secp)", &read_of(&env, &c).await?).await?;
    // other narrowing kinds at N_INIT: oneclick keys, then cosign + home + features + fee keys
    let mut oc: Vec<Value> = vec![];
    for i in 1..256u32 {
        oc.push(json!({"idx": i, "key": ed(5_000 + i)}));
        let t = json!({"keys": oc, "max_slippage_bps": 100, "max_loss_bps": 100}).to_string();
        if pages::page_bytes(&t) > pages::N_INIT {
            oc.pop();
            break;
        }
    }
    let oc_text = json!({"keys": oc, "max_slippage_bps": 100, "max_loss_bps": 100}).to_string();
    let r =
        admin(&env, "set_platform_config", json!({"pages": {"taxed": null, "oneclick": oc_text}})).await?;
    println!("NEED oneclick {} keys set ok {} {:?}", oc.len(), r.is_success(), r.failures());
    init_direct(
        &env,
        &mut n,
        &format!("N_INIT oneclick ({} keys)", oc.len()),
        &read_of(&env, &NARROWING).await?,
    )
    .await?;
    let cs: Vec<Value> = (16..32u32).map(|i| json!({"idx": i, "key": ed(6_000 + i)})).collect();
    let mixed = json!({
        "oneclick": null,
        "cosign": json!({"relayer": {"keys": cs, "k": 2, "on": true}, "max_age": 60}).to_string(),
        "home": json!({"chains": ["eth", "base", "arb", "sol", "btc", "bsc", "pol", "op", "avax", "tron", "ton", "sui", "apt", "doge", "xrp", "zec"]}).to_string(),
        "features": json!({"off": (0..32).collect::<Vec<u32>>()}).to_string(),
        "fee": json!({"fee_bps": 30, "fee_keys": (0..32u32).map(|i| ed(7_000 + i)).collect::<Vec<_>>()}).to_string(),
    });
    let r = admin(&env, "set_platform_config", json!({ "pages": mixed })).await?;
    println!("NEED mixed narrowing set ok {} {:?}", r.is_success(), r.failures());
    init_direct(
        &env,
        &mut n,
        "mixed narrowing (cosign 16, home 16, features 32, fee 32 keys)",
        &read_of(&env, &NARROWING).await?,
    )
    .await?;
    let clear =
        json!({"cosign": null, "home": null, "features": null, "fee": null, "taxed": taxed_at_n_init()});
    ok(admin(&env, "set_platform_config", json!({ "pages": clear })).await?)?;
    // the restriction set at R (relayer refusals past the additions, venue patches, feature offs)
    let (added, bytes) = restrict_to_r(&env, &restrict_items(&env, 88..255)).await?;
    println!("NEED R: {added} restrictions, {bytes} B");
    init_direct(&env, &mut n, "R full + N_INIT taxed (config B shape)", &read_of(&env, &NARROWING).await?)
        .await?;
    init_direct(&env, &mut n, "R full + N_INIT taxed + 1 rich overlay page", &read_of(&env, &b).await?)
        .await?;
    init_direct(
        &env,
        &mut n,
        "R full + N_INIT taxed + 2 overlay pages (rich + typical)",
        &read_of(&env, &a[..10]).await?,
    )
    .await?;
    init_direct(&env, &mut n, "R full + N_INIT taxed + relayer:0", &read_of(&env, &c).await?).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "measurement: cargo test --test v170_gas_needs need_gen_bump_full_pc -- --ignored --nocapture"]
async fn need_gen_bump_full_pc() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("needg", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "needg-s", 80 * NEAR).await?;
    let mut ls = vec![];
    for k in 0..8u64 {
        let mut l = 17;
        loop {
            let r = admin(
                &env,
                "set_platform_config",
                json!({"pages": { format!("venues:{k}"): page_of(k, 1, &|i| typical(i, l)) }}),
            )
            .await?;
            if r.is_success() {
                break;
            }
            assert!(format!("{:?}", r.failures()).contains("E_PC_SIZE") && l > 6, "venues:{k}");
            l -= 1;
        }
        ls.push(l);
    }
    for p in 0..4usize {
        let names = [pages::PAGES[1 + 2 * p], pages::PAGES[2 + 2 * p]];
        let r = sync_at(&stranger, &u.account, 2 * NEAR, Some(&names), 300).await?;
        println!(
            "NEED fill {names:?}: synced {:?} failures {}",
            events(&r, "config_synced").first().map(|d| d["mode"].clone()),
            r.receipt_failures().len()
        );
    }
    let pc = env.worker.view_state(&u.account).await?.get(b"pc".as_slice()).map_or(0, |v| v.len());
    println!("NEED pc {pc} B of MAX_PC_BYTES {}", pages::MAX_PC_BYTES);
    let (added, bytes) = restrict_to_r(&env, &restrict_items(&env, 32..255)).await?;
    println!("NEED R: {added} restrictions, {bytes} B");
    let r = sync_at(&stranger, &u.account, 0, Some(&[]), 150).await?;
    println!(
        "NEED restrict-only on full pc at 150: synced {:?} refused {:?}",
        events(&r, "config_synced").first().map(|d| d["mode"].clone()),
        events(&r, "config_sync_refused")
    );
    profile(&env, "restrict-only full pc", &r, stranger.id()).await?;
    // the gen bump: all 8 overlay pages at gen 2 in one set
    let mut q = serde_json::Map::new();
    for k in 0..8u64 {
        let l = ls[k as usize];
        q.insert(format!("venues:{k}"), json!(page_of(k, 2, &|i| typical(i, l))));
    }
    let r = admin(&env, "set_platform_config", json!({ "pages": q })).await?;
    println!(
        "NEED gen-2 set: ok {} burnt {:.3} TGas {:?}",
        r.is_success(),
        r.total_gas_burnt.as_gas() as f64 / 1e12,
        r.failures()
    );
    let overlay: Vec<&str> = pages::PAGES[1..9].to_vec();
    // the real factory's gen-2 read served by the paged mock, so the account's callback is measured whatever the
    // view's gas (the view itself is measured in need_view_and_restrict_only)
    let v: Value = env
        .worker
        .view(env.factory.id(), "get_platform_pages")
        .args(pages::ask(&pages::PAGES))
        .await?
        .json()?;
    let served: Pages =
        pages::PAGES.iter().map(|n| (n.to_string(), v["pages"][*n].as_str().map(String::from))).collect();
    let seq: u64 = v["seq"].as_str().unwrap_or("0").parse()?;
    println!("NEED gen-2 read {} B", v.to_string().len());
    pages::publish(
        &env.worker,
        env.factory.as_account(),
        seq,
        &served,
        &v["restrict"],
        std::slice::from_ref(&overlay),
    )
    .await?;
    for (dep, tgas) in [(0u128, 300u64), (2 * NEAR, 300), (0, 600), (2 * NEAR, 600)] {
        let r = sync_at(&stranger, &u.account, dep, Some(&overlay), tgas).await?;
        println!(
            "NEED gen bump 8 pages deposit {} at {tgas}: synced {:?} refused {:?}",
            dep / NEAR,
            events(&r, "config_synced").first().map(|d| d["mode"].clone()),
            events(&r, "config_sync_refused")
        );
        profile(&env, &format!("gen bump dep {} {tgas}", dep / NEAR), &r, stranger.id()).await?;
        if events(&r, "config_synced").first().is_some_and(|d| d["mode"] == "full") {
            break;
        }
    }
    let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    println!("NEED after: venue gen {:?}", st.get("gens").or(st.get("gen")));
    Ok(())
}
