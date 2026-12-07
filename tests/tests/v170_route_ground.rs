//! Card queue-contract, C70-42's sandbox ground (docs/contracts/ta-170-route-op.md §8.2 S6 and S34, §10 Q2): two
//! rows today's lean Chain (`Op::Chain`, chain/exec.rs `dispatch_chain`: Q's view, leg 1, Q's view, then
//! `on_chain_measured`) runs, before the route op reuses its before/after `ft_balance_of`.
//!
//! - S6 (`s6_plach_leg1_output_before_the_after_view`): a Plach leg 1 on the REAL engine, dex.intear.near's mainnet
//!   wasm `PLACH_CODE` with the xyk program `XYK_CODE` it ran (both read once on archival RPC at
//!   `PLACH_CODE_LAST_BLOCK`, cached in tests/.cache, hashes pinned), in both directions: token -> Q
//!   (`ft_transfer_call`) and native NEAR -> Q (`deposit_near`). Each prints and asserts the receipt order from the
//!   sandbox's EXPERIMENTAL_tx_status: which receipt carries Plach's payout `ft_transfer`, whether the swap receipt
//!   returns it (attached) or a plain value (detached), what the after-view's input waits on, the blocks, and whether
//!   the after-view's delta equals the payout.
//! - S34 (`s34_delayed_mock_past_300_blocks_loses_the_lock`): mock-venue's `delay` mode (a self-call loop that holds
//!   the venue's resolve until `blocks` blocks have passed) proved on today's Chain: a leg 1 resolving past
//!   LOCK_TTL_BLOCKS (300, chain/store.rs) ends `lock_lost`, Q held in the wallet, nothing sent to leg 2's venue
//!   (chain/exec.rs `chain_mid`). The loop's burn per hop is measured on real blocks first.
//!
//!   cargo test --test v170_route_ground -- --nocapture
use anyhow::Result;
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};

const PLACH: &str = "dex.intear.near";
/// The engine code that runs in this sandbox (near-sandbox 0.3.16): the live codes after it import host functions
/// newer than its protocol (v170_venue_storage.rs `PLACH_SAME_STORAGE`). Its Withdraw is detached exactly as on the
/// live code: INTEARnear/dex beb64c65 src/internal_operations.rs:965, :990 (this code's NEP-330 commit) and
/// 83ef74ce5 (live `GB88xVGT…`) :1036, :1061; `ft_on_transfer` returns `Value(0)` and `deposit_near` returns `()`
/// on both (src/asset_deposit.rs).
const PLACH_CODE: &str = "5Yvcfm3cH7V83bcHdxyx4U1cGP7LUJCRoGxyL7JH8rio";
const PLACH_CODE_LAST_BLOCK: u64 = 223_602_374;
const XYK: &str = "slimedragon.near/xyk";
/// `dex_code("slimedragon.near/xyk")` from 223,274,369 (docs/facts/external-facts.md E1): the program the engine
/// above ran.
const XYK_CODE: &str = "2nvazDYHfR2FhuxQDkiqtKViMdiPFVnT7RTryFVH5RmU";
const ARCHIVAL: &str = "https://archival-rpc.mainnet.fastnear.com";
const OP_MAX: u128 = NEAR / 80;

fn wasm() -> Option<Vec<u8>> {
    std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"))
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

/// `body` on archival RPC (keyless, 5 tries), the read cached at `tests/.cache/<name>` and kept only when its sha256
/// is `hash`; `pick` takes the code out of the result.
async fn archival_code(
    name: &str,
    hash: &str,
    body: Value,
    pick: fn(&Value) -> Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    let path = format!("{}/.cache/{name}", env!("CARGO_MANIFEST_DIR"));
    if let Ok(b) = std::fs::read(&path) {
        if code_hash(&b) == hash {
            return Ok(b);
        }
    }
    let mut last = String::new();
    for attempt in 0..5u64 {
        match reqwest::Client::new().post(ARCHIVAL).json(&body).send().await {
            Ok(r) => {
                let v: Value = r.json().await.unwrap_or_default();
                if let Some(code) = pick(&v) {
                    assert_eq!(code_hash(&code), hash, "{name}: the archival read hashes otherwise");
                    std::fs::create_dir_all(format!("{}/.cache", env!("CARGO_MANIFEST_DIR")))?;
                    std::fs::write(&path, &code)?;
                    return Ok(code);
                }
                last = v.to_string().chars().take(300).collect();
            }
            Err(e) => last = e.to_string(),
        }
        tokio::time::sleep(std::time::Duration::from_millis(1500 * (attempt + 1))).await;
    }
    anyhow::bail!("{ARCHIVAL}: no {name}: {last}")
}

fn b64(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

/// The engine's code and the xyk program's, at `PLACH_CODE_LAST_BLOCK`.
async fn plach_codes() -> Result<(Vec<u8>, Vec<u8>)> {
    let engine = archival_code(
        &format!("{PLACH}@{PLACH_CODE_LAST_BLOCK}.wasm"),
        PLACH_CODE,
        json!({"jsonrpc": "2.0", "id": 1, "method": "query", "params": {"request_type": "view_code",
            "block_id": PLACH_CODE_LAST_BLOCK, "account_id": PLACH}}),
        |v| b64(v["result"]["code_base64"].as_str()?),
    )
    .await?;
    let args = b64_of(json!({"dex_id": XYK}).to_string().as_bytes());
    let xyk = archival_code(
        &format!("xyk@{PLACH_CODE_LAST_BLOCK}.wasm"),
        XYK_CODE,
        json!({"jsonrpc": "2.0", "id": 1, "method": "query", "params": {"request_type": "call_function",
            "block_id": PLACH_CODE_LAST_BLOCK, "account_id": PLACH, "method_name": "dex_code", "args_base64": args}}),
        |v| {
            let bytes: Vec<u8> =
                v["result"]["result"].as_array()?.iter().map(|x| x.as_u64().map(|b| b as u8)).collect::<Option<_>>()?;
            b64(&serde_json::from_slice::<String>(&bytes).ok()?)
        },
    )
    .await?;
    Ok((engine, xyk))
}

fn b64_of(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// xyk's borsh `AssetId` (intear-dex-types: Near = 0, Nep141 = 1).
fn asset_borsh(a: &str) -> Vec<u8> {
    match a.strip_prefix("nep141:") {
        None => vec![0],
        Some(t) => [vec![1], (t.len() as u32).to_le_bytes().to_vec(), t.as_bytes().to_vec()].concat(),
    }
}

/// xyk `CreatePoolArgs` (dexes/xyk/types/src/lib.rs:533 at beb64c65): `assets`, no fee receivers, `PrivateLatest`
/// (0: anyone swaps, the owner adds liquidity), `initial_liquidity` Some, `creator_fee_payout_type` None.
fn create_pool_args(a0: &str, a1: &str, x0: u128, x1: u128) -> String {
    let b = [
        asset_borsh(a0),
        asset_borsh(a1),
        0u32.to_le_bytes().to_vec(),
        vec![0, 1],
        x0.to_le_bytes().to_vec(),
        x1.to_le_bytes().to_vec(),
        vec![0],
    ]
    .concat();
    b64_of(&b)
}

fn nep(t: &AccountId) -> String {
    format!("nep141:{t}")
}

/// A mock NEP-141 `q`, Rhea classic wNEAR/Q (100 N : 100 Q) and DCL Q/MEME, as v170_chains.rs `q_pools`; (q, the
/// classic pool, the DCL pool).
async fn q_pools(env: &Env) -> Result<(Contract, u64, String)> {
    let q = sub(&env.root, "q", 50 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(q.call("new").transact().await?)?;
    let lp = sub(&env.root, "qlp", 400 * NEAR).await?;
    let big = 1_000_000 * NEAR;
    for acc in [env.rhea.id(), lp.id(), env.dcl.id()] {
        ok(q.call("mint").args_json(json!({"account_id": acc, "amount": "0"})).transact().await?)?;
    }
    for t in [&q, &env.meme] {
        ok(t.call("mint")
            .args_json(json!({"account_id": lp.id(), "amount": big.to_string()}))
            .transact()
            .await?)?;
    }
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": env.dcl.id(), "amount": "0"}))
        .transact()
        .await?)?;
    ok(lp
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    ok(lp
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(200))
        .transact()
        .await?)?;
    ok(lp
        .call(env.rhea.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(1))
        .transact()
        .await?)?;
    ok(lp
        .call(env.rhea.id(), "register_tokens")
        .args_json(json!({"token_ids": [env.wrap.id(), q.id()]}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let pid = lp
        .call(env.rhea.id(), "add_simple_pool")
        .args_json(json!({"tokens": [env.wrap.id(), q.id()], "fee": 25}))
        .deposit(NearToken::from_millinear(100))
        .transact()
        .await?;
    let pool: u64 = okr(pid)?.json()?;
    for t in [env.wrap.id(), q.id()] {
        ok(lp
            .call(t, "ft_transfer_call")
            .args_json(json!({"receiver_id": env.rhea.id(), "amount": (100 * NEAR).to_string(), "msg": ""}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;
    }
    ok(lp
        .call(env.rhea.id(), "add_liquidity")
        .args_json(json!({"pool_id": pool, "amounts": [(100 * NEAR).to_string(), (100 * NEAR).to_string()]}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let dcl = env.dcl.id();
    let r = lp
        .call(dcl, "create_pool")
        .args_json(json!({"token_a": q.id(), "token_b": env.meme.id(), "fee": 2000, "init_point": 0}))
        .deposit(NearToken::from_near(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?;
    let dpid: String = okr(r)?.json()?;
    ok(lp
        .call(dcl, "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    dcl_register_tokens(&lp, dcl, &[q.id(), env.meme.id()]).await?;
    for t in [q.id(), env.meme.id()] {
        ok(lp
            .call(t, "ft_transfer_call")
            .args_json(json!({"receiver_id": dcl, "amount": (100 * NEAR).to_string(), "msg": "\"Deposit\""}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;
    }
    ok(lp
        .call(dcl, "add_liquidity")
        .args_json(json!({"pool_id": dpid, "left_point": -8000, "right_point": 8000,
            "amount_x": (90 * NEAR).to_string(), "amount_y": (90 * NEAR).to_string(), "min_amount_x": "0", "min_amount_y": "0"}))
        .gas(Gas::from_tgas(200))
        .transact()
        .await?)?;
    Ok((q, pool, dpid))
}

/// The real engine at dex.intear.near (a Plach entry of the allowlist), `new`-ed with slimedragon.near as its trusted
/// code deployer (as on mainnet), the real xyk program deployed by it at `XYK`, and two private xyk pools it seeds:
/// pool 0 NEAR/Q (50 N : 50 Q) and pool 1 MEME/Q (50 : 50).
async fn plach_env() -> Result<(Env, Contract, Contract, u64, String)> {
    let env = Env::new_with_dexes(wasm(), None, vec![json!({"id": PLACH, "kind": "Plach"})]).await?;
    let (engine_code, xyk_code) = plach_codes().await?;
    let plach = install_code(&env.worker, PLACH, &engine_code).await?;
    let (q, pool, dpid) = q_pools(&env).await?;
    let sd: AccountId = "slimedragon.near".parse()?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    env.worker
        .patch(&sd)
        .account(near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(500)))
        .access_key(sk.public_key(), near_workspaces::AccessKey::full_access())
        .transact()
        .await?;
    let lp = Account::from_secret_key(sd, sk, &env.worker);
    ok(plach.call("new").args_json(json!({"trusted_code_deployer": lp.id()})).transact().await?)?;
    for t in [&q, &env.meme] {
        for acc in [plach.id(), lp.id()] {
            ok(t.call("mint").args_json(json!({"account_id": acc, "amount": "0"})).transact().await?)?;
        }
        ok(t.call("mint")
            .args_json(json!({"account_id": lp.id(), "amount": (1000 * NEAR).to_string()}))
            .transact()
            .await?)?;
    }
    ok(lp
        .call(plach.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(1))
        .transact()
        .await?)?;
    let ids = ["near".to_string(), nep(q.id()), nep(env.meme.id())];
    ok(lp
        .call(plach.id(), "register_assets")
        .args_json(json!({"asset_ids": ids}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(lp
        .call(plach.id(), "dex_storage_deposit")
        .args_json(json!({"dex_id": XYK}))
        .deposit(NearToken::from_near(10))
        .transact()
        .await?)?;
    let r = lp
        .call(plach.id(), "deploy_dex_code")
        .args_json(json!({"last_part_of_id": "xyk", "code_base64": b64_of(&xyk_code)}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    let r = okr(r)?;
    assert!(r.logs().iter().any(|l| l.contains(XYK_CODE)), "dex_deployed names the xyk code: {:?}", r.logs());
    let dex_call = |method: &str, args: String, attached: Value| {
        lp.call(plach.id(), "dex_call")
            .args_json(json!({"dex_id": XYK, "method": method, "args": args, "attached_assets": attached}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(300))
    };
    ok(dex_call("new", String::new(), json!({})).transact().await?)?;
    // the program holds the pools' assets on the engine: registered for it, paid by the seed
    ok(lp
        .call(plach.id(), "register_assets")
        .args_json(json!({"asset_ids": ids, "for": {"Dex": XYK}}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    // the seed's balances on the engine: 52 NEAR, 50 Q per pool, 50 MEME
    ok(lp
        .call(plach.id(), "deposit_near")
        .args_json(json!({}))
        .deposit(NearToken::from_near(52))
        .transact()
        .await?)?;
    for (t, amt) in [(&q, 100 * NEAR), (&env.meme, 50 * NEAR)] {
        ok(lp
            .call(t.id(), "ft_transfer_call")
            .args_json(json!({"receiver_id": plach.id(), "amount": amt.to_string(), "msg": ""}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;
    }
    let (nq, mq) = ("near".to_string(), nep(q.id()));
    let x = 50 * NEAR;
    let r = dex_call(
        "create_pool",
        create_pool_args(&nq, &mq, x, x),
        json!({"near": (x + NEAR).to_string(), mq.clone(): x.to_string()}),
    )
    .transact()
    .await?;
    ok(r)?;
    let mm = nep(env.meme.id());
    let r = dex_call(
        "create_pool",
        create_pool_args(&mm, &mq, x, x),
        json!({"near": NEAR.to_string(), mm.clone(): x.to_string(), mq.clone(): x.to_string()}),
    )
    .transact()
    .await?;
    ok(r)?;
    let n: Value = env
        .worker
        .view(plach.id(), "dex_view")
        .args_json(json!({"dex_id": XYK, "method": "get_pool_count", "args": ""}))
        .await?
        .json()?;
    println!("xyk get_pool_count (borsh u32, base64): {n}");
    Ok((env, plach, q, pool, dpid))
}

/// One receipt of the sandbox's EXPERIMENTAL_tx_status: (id, parent, height, predecessor, executor, method, args,
/// input data ids, output data ids, status).
#[derive(Debug, Clone)]
struct Rc {
    id: String,
    parent: String,
    height: u64,
    pred: String,
    exec: String,
    method: String,
    args: Value,
    inputs: Vec<String>,
    outputs: Vec<String>,
    status: Value,
    /// TGas
    burnt: f64,
}

async fn receipts(env: &Env, r: &ExecutionFinalResult, sender: &AccountId) -> Result<Vec<Rc>> {
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), sender).await?;
    let mut parent = std::collections::HashMap::new();
    let tx_outcome = &st["transaction_outcome"];
    let all: Vec<&Value> =
        std::iter::once(tx_outcome).chain(st["receipts_outcome"].as_array().unwrap().iter()).collect();
    for o in &all {
        for c in o["outcome"]["receipt_ids"].as_array().unwrap() {
            parent.insert(c.as_str().unwrap().to_string(), o["id"].as_str().unwrap().to_string());
        }
    }
    let by_id: std::collections::HashMap<String, &Value> = st["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["receipt_id"].as_str().unwrap().to_string(), x))
        .collect();
    let mut out = vec![];
    for o in st["receipts_outcome"].as_array().unwrap() {
        let id = o["id"].as_str().unwrap().to_string();
        let h: near_workspaces::CryptoHash = o["block_hash"].as_str().unwrap().parse()?;
        let height = env.worker.view_block().block_hash(h).await?.height();
        let rc = by_id.get(&id).map(|x| &x["receipt"]["Action"]);
        let fc = rc
            .and_then(|a| a["actions"].as_array())
            .and_then(|a| a.iter().find_map(|x| x.get("FunctionCall")))
            .cloned()
            .unwrap_or_default();
        let args = fc["args"]
            .as_str()
            .and_then(b64)
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or_default();
        let ids = |k: &str, f: &str| -> Vec<String> {
            rc.and_then(|a| a[k].as_array())
                .map(|v| {
                    v.iter()
                        .filter_map(|x| if f.is_empty() { x.as_str() } else { x[f].as_str() })
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default()
        };
        out.push(Rc {
            parent: parent.get(&id).cloned().unwrap_or_default(),
            height,
            pred: by_id.get(&id).and_then(|x| x["predecessor_id"].as_str()).unwrap_or_default().to_string(),
            exec: o["outcome"]["executor_id"].as_str().unwrap().to_string(),
            method: fc["method_name"].as_str().unwrap_or("(data/refund)").to_string(),
            args,
            inputs: ids("input_data_ids", ""),
            outputs: ids("output_data_receivers", "data_id"),
            status: o["outcome"]["status"].clone(),
            burnt: o["outcome"]["gas_burnt"].as_u64().unwrap_or_default() as f64 / 1e12,
            id,
        });
    }
    Ok(out)
}

fn print_receipts(what: &str, n: u64, rs: &[Rc]) {
    println!("=== {what} (tx at block N = {n})");
    let mut v: Vec<&Rc> = rs.iter().collect();
    v.sort_by_key(|x| x.height);
    for x in v {
        let st = x.status.as_object().and_then(|o| o.keys().next().cloned()).unwrap_or_default();
        println!(
            "  N+{:<3} {:<8} parent {:<8} {:<34} {:<24} waits_on {} {st} {}",
            x.height - n,
            &x.id[..8],
            &x.parent.get(..8).unwrap_or("-"),
            x.exec,
            x.method,
            x.inputs.len(),
            x.args.to_string().chars().take(90).collect::<String>()
        );
    }
}

/// The receipt whose output feeds `rc`'s (single) input.
fn producer<'a>(rs: &'a [Rc], rc: &Rc) -> &'a Rc {
    assert_eq!(rc.inputs.len(), 1, "{rc:?}");
    rs.iter().find(|x| x.outputs.contains(&rc.inputs[0])).expect("the producer")
}

fn ancestors<'a>(rs: &'a [Rc], rc: &'a Rc) -> Vec<&'a str> {
    let mut out = vec![];
    let mut cur = rc;
    while let Some(p) = rs.iter().find(|x| x.id == cur.parent) {
        out.push(p.id.as_str());
        cur = p;
    }
    out
}

fn value_u128(st: &Value) -> u128 {
    let b = b64(st["SuccessValue"].as_str().expect("a value")).unwrap();
    serde_json::from_slice::<String>(&b).unwrap().parse().unwrap()
}

/// What one direction measured: (payout amount, after - before, leg 2's input, payout block - tx block, after-view
/// block - tx block).
fn measure(
    what: &str,
    n: u64,
    rs: &[Rc],
    ta: &AccountId,
    q: &AccountId,
    swap_method: &str,
) -> (u128, u128, u128, u64, u64) {
    print_receipts(what, n, rs);
    let swap = rs.iter().find(|x| x.exec == PLACH && x.method == swap_method).expect("the swap receipt");
    let payouts: Vec<&Rc> =
        rs.iter().filter(|x| x.exec == q.as_str() && x.method == "ft_transfer" && x.pred == PLACH).collect();
    assert_eq!(payouts.len(), 1, "one payout ft_transfer from Plach");
    let payout = payouts[0];
    assert_eq!(payout.args["receiver_id"], ta.as_str());
    let paid: u128 = payout.args["amount"].as_str().unwrap().parse().unwrap();
    // (1) structure: the payout is a child of the swap receipt, which returns a plain value (not the payout's chain)
    assert_eq!(payout.parent, swap.id, "the payout's parent is the swap receipt");
    assert!(
        swap.status.get("SuccessValue").is_some(),
        "the swap returns a value, not a receipt: {:?}",
        swap.status
    );
    let mut views: Vec<&Rc> = rs
        .iter()
        .filter(|x| x.exec == q.as_str() && x.method == "ft_balance_of" && x.pred == ta.as_str())
        .collect();
    views.sort_by_key(|x| x.height);
    assert_eq!(views.len(), 2, "Q's before- and after-view");
    let (before, after) = (views[0], views[1]);
    let feeds = producer(rs, after);
    let chain: Vec<&str> = std::iter::once(feeds.id.as_str()).chain(ancestors(rs, feeds)).collect();
    println!(
        "{what}: the after-view waits on {} `{}` (N+{}); the payout {} (N+{}) is in that chain: {}; the swap {} returned {:?}",
        &feeds.id[..8],
        feeds.method,
        feeds.height - n,
        &payout.id[..8],
        payout.height - n,
        chain.contains(&payout.id.as_str()),
        swap.method,
        swap.status
    );
    assert!(!chain.contains(&payout.id.as_str()), "the after-view never waits on the payout (detached)");
    let delta = value_u128(&after.status) - value_u128(&before.status);
    let leg2: Vec<&Rc> = rs
        .iter()
        .filter(|x| x.exec == q.as_str() && x.method == "ft_transfer_call" && x.pred == ta.as_str())
        .collect();
    let credited = leg2.first().map_or(0, |x| x.args["amount"].as_str().unwrap().parse().unwrap());
    (paid, delta, credited, payout.height - n, after.height - n)
}

/// S6 (§10 Q2, ruled 2026-11-09): does a Plach leg 1's output land before the lean Chain's after-view? On the real
/// engine + xyk program, both directions, Q = a NEP-141 whose leg 2 is Rhea classic (Q -> wNEAR) or DCL (Q -> MEME).
/// Verdict: DETACHED. The payout `ft_transfer` is a child of the swap receipt, which returns a plain value, and the
/// after-view's input never waits on the payout, in both directions (asserted). The after-view's delta equalling the
/// payout here is sandbox timing, not a dependency: one block of margin token -> Q (payout N+4, view N+5), the same
/// block NEAR -> Q (N+3, N+3), as on mainnet (`HKfQZsT9…`: payout and `on_swap_settled` both at 225,987,584). So
/// per §10 Q2 Plach stays a `token_out` leg only, never a middle's producer. Asserted too, as observed: delta = the
/// payout = leg 2's input, and the payout's block <= the after-view's.
#[tokio::test]
async fn s6_plach_leg1_output_before_the_after_view() -> Result<()> {
    let (env, _plach, q, pool, dpid) = plach_env().await?;
    let u = env.user("s6", 20 * NEAR, (10 * NEAR, 50 * NEAR)).await?;
    let ta = u.account.clone();
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    }
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": ta, "amount": (10 * NEAR).to_string()}))
        .transact()
        .await?)?;
    // the account on Plach: storage, then Q, MEME and NEAR registered (the Withdraw needs Q registered)
    let reg = json!([{"VenueStorageDeposit": {"venue": PLACH, "amount": OP_MAX.to_string()}},
        {"PlachRegisterAssets": {"dex": PLACH, "asset_ids": ["near", nep(q.id()), nep(env.meme.id())]}}]);
    ok(env.exec(&u.device, &ta, reg, "reg", NEAR).await?)?;
    let plach_msg = |ain: &str, pool_msg: &str, amount: u128| {
        json!({"operations": [
            {"SwapSimple": {"dex_id": XYK, "message": pool_msg, "asset_in": ain, "asset_out": nep(q.id()),
                "amount": {"Amount": {"ExactIn": amount.to_string()}}, "constraint": "1"}},
            {"Withdraw": {"asset_id": nep(q.id()), "amount": {"Full": {"at_least": "1"}}, "to": null, "rescue_address": null}}]})
        .to_string()
    };
    let max_mid = (1_000_000 * NEAR).to_string();
    let n_of = |r: &ExecutionFinalResult| r.outcome().block_hash;

    // token -> Q: MEME.ft_transfer_call(Plach) on xyk pool 1, then Q -> wNEAR on Rhea classic
    let amt = NEAR;
    let leg1 = json!({"FtTransferCall": {"token": env.meme.id(), "receiver_id": PLACH, "amount": amt.to_string(),
        "msg": plach_msg(&nep(env.meme.id()), "AQAAAA==", amt), "gas": (150 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": "0",
        "msg": json!({"force": 0, "actions": [{"pool_id": pool, "token_in": q.id(), "token_out": env.wrap.id(),
            "amount_out": "0", "min_amount_out": "1"}], "skip_unwrap_near": true}).to_string(), "gas": (80 * TGAS).to_string()}});
    let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(), "min_mid": "1", "max_mid": max_mid, "min_final": "1"}}]);
    let r = env.exec_client(&u.device, &ta, ops, "s6t", 2 * NEAR).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let n = env.worker.view_block().block_hash(n_of(&r)).await?.height();
    let rs = receipts(&env, &r, &ta).await?;
    let (paid, delta, credited, kp, ka) =
        measure("S6 token -> Q (ft_transfer_call)", n, &rs, &ta, q.id(), "ft_on_transfer");
    println!("S6 token -> Q: payout {paid}, after - before {delta}, leg 2 spent {credited}; payout N+{kp}, after-view N+{ka}");
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    assert_eq!((delta, credited), (paid, paid), "the after-view saw the whole payout and leg 2 spent it");
    assert!(kp <= ka, "the payout ran no later than the after-view");

    // NEAR -> Q: deposit_near on xyk pool 0, then Q -> MEME on DCL
    let leg1 = json!({"PlachDepositNear": {"dex": PLACH, "amount": amt.to_string(),
        "msg": plach_msg("near", "AAAAAA==", amt), "gas": (150 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": "0",
        "msg": json!({"Swap": {"pool_ids": [dpid], "output_token": env.meme.id(), "min_output_amount": "1"}}).to_string(),
        "gas": (80 * TGAS).to_string()}});
    let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
        {"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(), "min_mid": "1", "max_mid": max_mid, "min_final": "1"}}]);
    let r = env.exec_client(&u.device, &ta, ops, "s6n", 2 * NEAR).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let n = env.worker.view_block().block_hash(n_of(&r)).await?.height();
    let rs = receipts(&env, &r, &ta).await?;
    let (paid, delta, credited, kp, ka) =
        measure("S6 NEAR -> Q (deposit_near)", n, &rs, &ta, q.id(), "deposit_near");
    println!("S6 NEAR -> Q: payout {paid}, after - before {delta}, leg 2 spent {credited}; payout N+{kp}, after-view N+{ka}");
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    assert_eq!((delta, credited), (paid, paid), "the after-view saw the whole payout and leg 2 spent it");
    assert!(kp <= ka, "the payout ran no later than the after-view");
    Ok(())
}

// ---------------------------------------------------------------- S34

/// mock-venue `delay` mode at env.plach (a Plach entry): `pay` of `out` delivered up front, then the resolve held by
/// the self-call loop until `blocks` blocks have passed, reporting `unused`.
async fn delay_venue(
    env: &Env,
    token: Option<&AccountId>,
    pay: u128,
    unused: u128,
    blocks: u64,
) -> Result<Contract> {
    let acc = env.plach.clone();
    env.root.transfer_near(acc.id(), NearToken::from_near(5)).await?.into_result()?;
    let venue = acc.deploy(&out("mock_venue")).await?.into_result()?;
    ok(venue.call("new").transact().await?)?;
    set_delay(&venue, token, pay, unused, blocks).await?;
    Ok(venue)
}

async fn set_delay(
    venue: &Contract,
    token: Option<&AccountId>,
    pay: u128,
    unused: u128,
    blocks: u64,
) -> Result<()> {
    ok(venue
        .call("set")
        .args_json(
            json!({"mode": "delay", "out": token, "pay": pay.to_string(), "unused": unused.to_string(),
            "refund": "0", "blocks": blocks.to_string()}),
        )
        .transact()
        .await?)
}

fn plach_leg(token: &AccountId, venue: &AccountId, to: &AccountId, amount: u128, gas: u64) -> Value {
    let msg = json!({"operations": [
        {"SwapSimple": {"dex_id": XYK, "message": "AQAAAA==", "asset_in": nep(token), "asset_out": nep(to),
            "amount": {"Amount": {"ExactIn": amount.to_string()}}, "constraint": "1"}},
        {"Withdraw": {"asset_id": nep(to), "amount": {"Full": {"at_least": "1"}}, "to": null, "rescue_address": null}}]})
    .to_string();
    json!({"FtTransferCall": {"token": token, "receiver_id": venue, "amount": amount.to_string(), "msg": msg,
        "gas": (gas * TGAS).to_string()}})
}

/// S34's mock mode (docs/contracts/ta-170-route-op.md §8.2 S34): mock-venue `delay` holds the venue's resolve past
/// `blocks` blocks by a self-call loop (`delay_wait`, each hop forwarding its unused gas).
/// 1. Real blocks, no fast-forward: a 20-block delay on a leg 1 that reports its whole input unused (a failed swap,
///    nothing else moves): the token's resolve runs at least 20 blocks after the venue's `ft_on_transfer`; the burn of
///    a hop is measured, and with it how many real hops fit leg 1's 150 TGas.
/// 2. Past 300 blocks (LOCK_TTL_BLOCKS): leg 1 delivers Q up front, then its resolve waits; the sandbox is fast-forwarded
///    300 blocks while the loop runs. `on_chain_measured` lands at least 300 blocks after the execute: Q's lock is past
///    its TTL, the Chain holds the measured Q `lock_lost` and sends nothing (chain/exec.rs `chain_mid`), so no receipt
///    reaches leg 2's venue and Q stays in the wallet.
///
/// Red before the mode (the mock ignores "delay" and its `delay_until` view does not exist).
#[tokio::test]
async fn s34_delayed_mock_past_300_blocks_loses_the_lock() -> Result<()> {
    let env = Env::new_with_dexes(wasm(), None, vec![]).await?;
    let q = sub(&env.root, "q", 50 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(q.call("new").transact().await?)?;
    let u = env.user("s34", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let ta = u.account.clone();
    let venue = delay_venue(&env, None, 0, NEAR, 20).await?;
    for (t, to, amt) in
        [(&env.meme, &ta, 10 * NEAR), (&env.meme, venue.id(), 0), (&q, &ta, 0), (&q, venue.id(), 100 * NEAR)]
    {
        ok(t.call("mint")
            .args_json(json!({"account_id": to, "amount": amt.to_string()}))
            .transact()
            .await?)?;
    }
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": "0",
        "msg": json!({"force": 0, "actions": [{"pool_id": 999, "token_in": q.id(), "token_out": env.wrap.id(),
            "amount_out": "0", "min_amount_out": "1"}], "skip_unwrap_near": true}).to_string(), "gas": (80 * TGAS).to_string()}});
    let chain = |leg1: Value| {
        json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
            {"Chain": {"leg1": leg1, "leg2": leg2.clone(), "q": q.id(), "min_mid": "1",
                "max_mid": (1000 * NEAR).to_string(), "min_final": "1"}}])
    };

    // 1. 20 real blocks
    let ops = chain(plach_leg(env.meme.id(), venue.id(), q.id(), NEAR, 150));
    let r = env.exec_client(&u.device, &ta, ops, "d20", 2 * NEAR).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let n = env.worker.view_block().block_hash(r.outcome().block_hash).await?.height();
    let rs = receipts(&env, &r, &ta).await?;
    print_receipts("S34 phase 1: a 20-block delay on real blocks", n, &rs);
    let on_transfer = rs
        .iter()
        .find(|x| x.exec == venue.id().as_str() && x.method == "ft_on_transfer")
        .expect("ft_on_transfer");
    let resolve = rs
        .iter()
        .find(|x| x.exec == env.meme.id().as_str() && x.method == "ft_resolve_transfer")
        .expect("resolve");
    let loop_rs: Vec<&Rc> =
        rs.iter().filter(|x| x.exec == venue.id().as_str() && x.method == "delay_wait").collect();
    let hop_burns: Vec<f64> = loop_rs.iter().map(|x| x.burnt).collect();
    let per = hop_burns.iter().cloned().fold(0.0, f64::max);
    println!(
        "S34 phase 1: ft_on_transfer N+{}, resolve N+{} ({} blocks), {} loop hops, burn per hop max {per:.3} TGas, \
         all hops {:.3} TGas",
        on_transfer.height - n,
        resolve.height - n,
        resolve.height - on_transfer.height,
        loop_rs.len(),
        hop_burns.iter().sum::<f64>()
    );
    assert!(resolve.height - on_transfer.height >= 20, "the resolve waited 20 blocks");
    assert!(events(&r, "route_done").is_empty() && events(&r, "route_held").is_empty(), "{:?}", r.logs());

    // 2. past 300 blocks: Q delivered up front, then the resolve waits while the sandbox jumps 300 blocks
    let pay = NEAR / 2;
    set_delay(&venue, Some(q.id()), pay, 0, 300).await?;
    let ops = chain(plach_leg(env.meme.id(), venue.id(), q.id(), NEAR, 265));
    let exp = env.now_ns().await? + 60_000_000_000; // policy.rs MAX_EXPIRY_AHEAD_NS: at most 120 s ahead
    let tx = u
        .device
        .call(&ta, "execute")
        .args_json(json!({"ops": ops, "client_order_id": "d300", "expires_at_ns": exp.to_string(),
            "max_in_yocto": (2 * NEAR).to_string()}))
        .gas(Gas::from_tgas(ceiling::client_tgas(&ops)))
        .transact_async()
        .await?;
    let mut until = None;
    for _ in 0..600 {
        until = venue.view("delay_until").await?.json::<Option<u64>>()?;
        if until.is_some() {
            break;
        }
        // `status()` is Ready from the first receipts on (a live Chain looks done): only a failure ends the wait
        if let std::task::Poll::Ready(r) = tx.status().await? {
            assert!(
                r.failures().is_empty(),
                "the execute failed before the loop: {:?} {:?}",
                r.failures(),
                r.logs()
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let until = until.expect("the venue's loop started");
    env.worker.fast_forward(300).await?;
    let r = logged_event(&tx, "route_held").await?;
    let n = env.worker.view_block().block_hash(r.outcome().block_hash).await?.height();
    let rs = receipts(&env, &r, &ta).await?;
    print_receipts("S34 phase 2: a 300-block delay (fast-forwarded)", n, &rs);
    let held = events(&r, "route_held");
    assert_eq!(held.len(), 1, "{:?}", r.logs());
    assert_eq!(held[0]["reason"], "lock_lost", "{held:?}");
    assert_eq!(held[0]["amount"], pay.to_string(), "the measured Q is held");
    assert!(events(&r, "route_done").is_empty(), "{:?}", r.logs());
    assert!(rs.iter().all(|x| x.exec != env.rhea.id().as_str()), "nothing reached leg 2's venue");
    assert_eq!(env.ft_balance(q.id(), &ta).await?, pay, "Q stays in the wallet");
    let measured = rs
        .iter()
        .find(|x| x.exec == ta.as_str() && x.method == "on_chain_measured")
        .expect("on_chain_measured");
    let loop_n = rs.iter().filter(|x| x.exec == venue.id().as_str() && x.method == "delay_wait").count();
    println!(
        "S34 phase 2: loop until block {until}, {loop_n} hops; on_chain_measured at N+{} (route_held lock_lost)",
        measured.height - n
    );
    assert!(measured.height - n >= 300, "on_chain_measured ran past the lock's TTL");
    Ok(())
}
