//! v1.7.0 WP3, Chains, in the sandbox with REAL wrap.near, Rhea classic (v2.ref-finance.near) and Rhea DCL
//! (dclv2.ref-labs.near) mainnet code, a real Shards template, and the mock Plach (mocks/mock-plach, which runs the
//! operations the account builds) (docs/contracts/ta-final-plan.md A-04, A-07, O-04, §5.6; C3 "Plach as Chain leg
//! 2"; the coordinator's receipt-depth order of 2026-10-08; contracts/audit-evidence/v170/wp3/0-checklist-map.txt):
//! - depth: a Chain buy and a Chain sell, the block of every receipt counted from the transaction's (N+k), the fill
//!   (leg 2's swap) and the settle;
//! - A-04: a Chain sell order's forced leg-2 failure rebases it in place, and the rebased order fills; O-04's rate;
//! - a Shards-Q leg 2's rebase fired as the plain `ShardsBuy{pay}`;
//! - Plach as Chain leg 2: a fill, and a refused leg 2 (Q back, held, the order rebased onto a plain Plach op);
//! - the lean callbacks' burns against their budgets.
//!
//! Account wasm: NT_ACCOUNT_WASM (the red runs swap in the parent's wasm and the 1.6.0 fixture).
use anyhow::Result;
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};

async fn account_env(extra: Vec<Value>) -> Result<Env> {
    let wasm = std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"));
    Env::new_with_dexes(wasm, None, extra).await
}

/// A mock NEP-141 `q` with pools wNEAR/Q (Rhea classic, 100 N : 100 Q) and Q/MEME (DCL); (q, classic pool, DCL pool).
async fn q_pools(env: &Env, q: Contract) -> Result<(Contract, u64, String)> {
    let lp = sub(&env.root, "qlp", 400 * NEAR).await?;
    let big = 1_000_000 * NEAR;
    for acc in [env.rhea.id(), lp.id(), env.dcl.id()] {
        ok(q.call("mint").args_json(json!({"account_id": acc, "amount": "0"})).transact().await?)?;
    }
    ok(q.call("mint")
        .args_json(json!({"account_id": lp.id(), "amount": big.to_string()}))
        .transact()
        .await?)?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": lp.id(), "amount": big.to_string()}))
        .transact()
        .await?)?;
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
    ok(lp.call(dcl, "add_liquidity").args_json(json!({"pool_id": dpid, "left_point": -8000, "right_point": 8000,
        "amount_x": (90 * NEAR).to_string(), "amount_y": (90 * NEAR).to_string(), "min_amount_x": "0", "min_amount_y": "0"}))
        .gas(Gas::from_tgas(200)).transact().await?)?;
    Ok((q, pool, dpid))
}

async fn new_q(env: &Env, id: Option<&str>) -> Result<Contract> {
    let q = match id {
        Some(id) => install_code(&env.worker, id, &out("mock_ft")).await?,
        None => sub(&env.root, "q", 50 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?,
    };
    ok(q.call("new").transact().await?)?;
    Ok(q)
}

fn classic(
    pool: u64,
    tin: &AccountId,
    tout: &AccountId,
    amount_in: Option<u128>,
    min: u128,
    unwrap: bool,
) -> String {
    let mut a = json!({"pool_id": pool, "token_in": tin, "token_out": tout, "amount_out": "0", "min_amount_out": min.to_string()});
    if let Some(x) = amount_in {
        a["amount_in"] = json!(x.to_string());
    }
    json!({"force": 0, "actions": [a], "skip_unwrap_near": !unwrap}).to_string()
}

fn dcl(pool: &str, out: &AccountId, min: u128) -> String {
    json!({"Swap": {"pool_ids": [pool], "output_token": out, "min_output_amount": min.to_string()}})
        .to_string()
}

fn events(r: &ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|s| serde_json::from_str::<Value>(s).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

/// Every receipt's block counted from the transaction's (N): (k, executor, burnt TGas, first log).
async fn depth(env: &Env, r: &ExecutionFinalResult) -> Result<Vec<(u64, String, f64, String)>> {
    let h = |b: near_workspaces::CryptoHash| {
        let w = env.worker.clone();
        async move { Ok::<u64, anyhow::Error>(w.view_block().block_hash(b).await?.height()) }
    };
    let n = h(r.outcome().block_hash).await?;
    let mut out = vec![];
    for o in r.receipt_outcomes() {
        let k = h(o.block_hash).await? - n;
        out.push((k, o.executor_id.to_string(), o.gas_burnt.as_gas() as f64 / 1e12, o.logs.join(" | ")));
    }
    Ok(out)
}

/// (fill block, settled block): the first receipt on the leg-2 DEX that logs (its swap), the account's `settled`.
fn fill_and_settle(d: &[(u64, String, f64, String)], dex: &AccountId, ta: &AccountId) -> (u64, u64) {
    let fill =
        d.iter().filter(|x| x.1 == dex.as_str() && !x.3.is_empty()).map(|x| x.0).min().expect("leg 2 swap");
    let settled = d
        .iter()
        .filter(|x| x.1 == ta.as_str() && x.3.contains("\"settled\""))
        .map(|x| x.0)
        .max()
        .unwrap_or(0);
    (fill, settled)
}

fn print_depth(what: &str, d: &[(u64, String, f64, String)]) {
    println!("=== depth: {what}");
    for (k, ex, g, l) in d {
        println!("  N+{k:<2} {ex:<34} {g:>6.2} TGas  {}", l.chars().take(110).collect::<String>());
    }
}

/// The burn of each of this account's receipts named by its first event (the lean callbacks): on_chain_measured
/// logs nothing of its own on the done path, so it is the account's receipt that schedules leg 2.
fn ta_burns(d: &[(u64, String, f64, String)], ta: &AccountId) -> Vec<(u64, f64)> {
    d.iter().filter(|x| x.1 == ta.as_str()).map(|x| (x.0, x.2)).collect()
}

/// Loading at the built size (35,445,963 + 1,089,295 gas a byte), TGas.
fn loading_tgas() -> f64 {
    let path = std::env::var("NT_ACCOUNT_WASM")
        .unwrap_or_else(|_| format!("{}/../out/trading_account.wasm", env!("CARGO_MANIFEST_DIR")));
    let n = std::fs::metadata(path).map(|m| m.len()).unwrap_or(2_000_000);
    (35_445_963.0 + 1_089_295.0 * n as f64) / 1e12
}

/// D1 / D2 (the coordinator's order): a Chain buy (NEAR -> Q on classic -> MEME on DCL) and a Chain sell (MEME ->
/// Q on DCL -> native NEAR on classic). Prints every receipt's N+k; the fill (leg 2's swap) lands at N+8 at most and
/// the settle at N+10 at most (1.6.0: N+10 and N+12, trade-kpi-baseline §1.1). Red on the parent and on 1.6.0.
/// D10: the account's lean callbacks burn below their budgets' BURN at the built size.
#[tokio::test]
async fn depth_chain_buy_and_sell() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, dpid) = q_pools(&env, q).await?;
    let u = env.user("dp", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    }
    let amount = NEAR;
    let mid: u128 = env
        .rhea
        .view("get_return")
        .args_json(json!({"pool_id": pool, "token_in": env.wrap.id(), "amount_in": amount.to_string(), "token_out": q.id()}))
        .await?
        .json::<String>()?
        .parse()?;
    let leg1 = json!({"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": amount.to_string(),
        "msg": classic(pool, env.wrap.id(), q.id(), Some(amount), mid * 99 / 100, false), "gas": (80 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": "0",
        "msg": dcl(&dpid, env.meme.id(), 1), "gas": (80 * TGAS).to_string()}});
    // C70-85: a Chain carries Q's deposit and its output's (wNEAR needs none)
    let ops = json!([{"NearDeposit": {"amount": amount.to_string()}},
        {"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}, {"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(),
        "min_mid": (mid * 99 / 100).to_string(), "max_mid": (mid * 101 / 100).to_string(), "min_final": "1"}}]);
    let r = chain_exec(&env, &u.device, &ta, ops, "buy").await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    let d = depth(&env, &r).await?;
    print_depth("Chain buy NEAR -> Q (classic) -> MEME (DCL)", &d);
    let (fill, settled) = fill_and_settle(&d, env.dcl.id(), &ta);
    println!("DEPTH buy: fill N+{fill}, settled N+{settled}");
    let burns_buy = ta_burns(&d, &ta);
    // the sell: MEME -> Q (DCL) -> native NEAR (classic unwraps)
    let meme = env.ft_balance(env.meme.id(), &ta).await?;
    assert!(meme > 0);
    let leg1 = json!({"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(), "amount": meme.to_string(),
        "msg": dcl(&dpid, q.id(), 1), "gas": (80 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": "0",
        "msg": classic(pool, q.id(), env.wrap.id(), None, 1, true), "gas": (80 * TGAS).to_string()}});
    let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(), "min_mid": "1",
        "max_mid": (meme * 2).to_string(), "min_final": "1"}}]);
    let n0 = env.near_balance(&ta).await?;
    // its run, 293, is past 300 - GAS_OVERHEAD 28 (W24): the clients' attach
    let r = client_exec(&env, &u.device, &ta, ops, "sell").await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    assert!(env.near_balance(&ta).await? > n0, "native NEAR out");
    let d = depth(&env, &r).await?;
    print_depth("Chain sell MEME -> Q (DCL) -> NEAR (classic, unwrapped)", &d);
    let (sfill, ssettled) = fill_and_settle(&d, env.rhea.id(), &ta);
    println!("DEPTH sell: fill N+{sfill}, settled N+{ssettled}");
    // burns of the account's own receipts (loading at the built size included in what the runtime reports)
    let load = loading_tgas();
    println!(
        "loading at the built size {load:.2} TGas; account receipts (N+k, TGas) buy {burns_buy:?} sell {:?}",
        ta_burns(&d, &ta)
    );
    for (k, g) in burns_buy.iter().chain(ta_burns(&d, &ta).iter()).filter(|(k, g)| *k > 0 && *g > 0.5) {
        // each lean callback's burn (loading + its own + the send fees of what it schedules) within its budget's
        // BURN (8 TGas, on_chain_measured's; on_chain_settled's is 6) + two action fees
        println!("  account callback N+{k}: own burn {:.2} TGas", g - load);
        assert!(*g <= load + 8.0 + 10.0, "N+{k}: {g:.2} TGas");
    }
    assert!(fill <= 8 && sfill <= 8, "fill N+{fill} / N+{sfill}");
    assert!(settled <= 10 && ssettled <= 10, "settled N+{settled} / N+{ssettled}");
    Ok(())
}

/// C70-40: a Chain sell pays the builder on its NEAR leg (`f` of the min_final bound), earned when leg 2 delivered
/// NEAR, in `on_chain_settled`, on a device execute; a buy first to hold MEME.
#[tokio::test]
async fn c70_40_chain_sell_pays_the_builder() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, dpid) = q_pools(&env, q).await?;
    let u = env.user("dps", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    let p = sub(&env.root, "partner", NEAR).await?;
    ok(u.owner
        .call(&ta, "owner_approve_builder")
        .args_json(json!({"builder": p.id(), "max_fee": 500}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    }
    let amount = NEAR;
    let mid: u128 = env
        .rhea
        .view("get_return")
        .args_json(json!({"pool_id": pool, "token_in": env.wrap.id(), "amount_in": amount.to_string(), "token_out": q.id()}))
        .await?
        .json::<String>()?
        .parse()?;
    let leg1 = json!({"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": amount.to_string(),
        "msg": classic(pool, env.wrap.id(), q.id(), Some(amount), mid * 99 / 100, false), "gas": (80 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": "0",
        "msg": dcl(&dpid, env.meme.id(), 1), "gas": (80 * TGAS).to_string()}});
    let ops = json!([{"NearDeposit": {"amount": amount.to_string()}},
        {"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}, {"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(),
        "min_mid": (mid * 99 / 100).to_string(), "max_mid": (mid * 101 / 100).to_string(), "min_final": "1"}}]);
    ok(chain_exec(&env, &u.device, &ta, ops, "buy").await?)?;
    let meme = env.ft_balance(env.meme.id(), &ta).await?;
    let min_final = NEAR / 2;
    let leg1 = json!({"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(), "amount": meme.to_string(),
        "msg": dcl(&dpid, q.id(), 1), "gas": (80 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": "0",
        "msg": classic(pool, q.id(), env.wrap.id(), None, min_final, true), "gas": (80 * TGAS).to_string()}});
    let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(), "min_mid": "1",
        "max_mid": (meme * 2).to_string(), "min_final": min_final.to_string()}}]);
    let p0 = env.near_balance(p.id()).await?;
    // its run, 293 + GAS_BUILDER 1, is past 300 - GAS_OVERHEAD 28 (W24): the clients' attach (no client counts the
    // builder's 1: it rides in their margin's 10)
    let tgas = ceiling::client_tgas(&ops);
    let r = env.exec_b_tgas(&u, ops, "sell", NEAR, json!({"b": p.id(), "f": 500}), tgas).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    let want = min_final * 500 / 100_000;
    assert_eq!(env.near_balance(p.id()).await? - p0, want, "0.5% of min_final");
    let budget = (35_445_963.0 + 1_089_295.0 * 2_000_000.0) / 1e12 + 8.0 + 1.0;
    settle_gas_row("Chain sell, native (on_chain_settled)", &r, "settled", budget, 2);
    Ok(())
}

/// C70-85 (lead, 6 Nov): a stored Chain order (NEAR -> Q on Rhea classic -> MEME on DCL, both legs at 80 TGas,
/// packages/trade/src/chain.ts CHAIN_DEX_LEG_GAS) fired by the relayer with NearDeposit, StorageDeposit Q and
/// StorageDeposit MEME, the account registered on neither. `run` budgets these ops at 316 TGas + GAS_OVERHEAD 28 for
/// execute: 344 (W24; 335 at 19; trading-account src/tests/v170_chains.rs `c70_85_dex_chain_80_80_with_both_deposits_needs_its_run`;
/// CTO 25 Nov 13:38Z: CHAIN_OVERHEAD_TGAS 86, GAS_CALLBACK 22; 288 + 19 = 307 at 66 and 14, 282 + 15 = 297 before
/// GAS_CALLBACK 10 -> 14, 286 + 15 = 301 before WP5b Q-E), the clients' attach less their 10 (`ceiling::fire_tgas`,
/// read from contracts/ta-chain-gas.json): 1 TGas under it is E_GAS with nothing sent; at it it settles, MEME delivered
/// and the account registered on Q and MEME. Prints the gas burnt.
#[tokio::test]
async fn c70_85_relayer_dex_chain_80_80_at_its_need() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, dpid) = q_pools(&env, q).await?;
    let u = env.user("g8", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    let registered = |t: AccountId| {
        let (w, ta) = (env.worker.clone(), ta.clone());
        async move {
            let v: Option<Value> =
                w.view(&t, "storage_balance_of").args_json(json!({"account_id": ta})).await?.json()?;
            anyhow::Ok(v.is_some())
        }
    };
    let (qid, meme) = (q.id().clone(), env.meme.id().clone());
    assert!(!registered(qid.clone()).await? && !registered(meme.clone()).await?, "registered on neither");
    let rel = relayer(&env, &u).await?;
    let amount = NEAR;
    let mid: u128 = env
        .rhea
        .view("get_return")
        .args_json(json!({"pool_id": pool, "token_in": env.wrap.id(), "amount_in": amount.to_string(), "token_out": qid}))
        .await?
        .json::<String>()?
        .parse()?;
    let (min_mid, max_mid) = (mid * 99 / 100, mid * 101 / 100);
    let exp = env.now_ns().await? + 86_400_000_000_000;
    let id = place(
        &u,
        json!({"token_in": env.wrap.id(), "token_out": meme, "amount_in": amount.to_string(), "min_out": "1",
        "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id(), env.dcl.id()],
        "via": {"q": qid, "leg1_dex": env.rhea.id(), "leg2_dex": env.dcl.id(), "min_mid": min_mid.to_string(),
            "max_mid": max_mid.to_string()}}),
    )
    .await?;
    let leg1 = json!({"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": amount.to_string(),
        "msg": classic(pool, env.wrap.id(), &qid, Some(amount), min_mid, false), "gas": (80 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": qid, "receiver_id": env.dcl.id(), "amount": "0",
        "msg": dcl(&dpid, &meme, 1), "gas": (80 * TGAS).to_string()}});
    let ops = json!([{"NearDeposit": {"amount": amount.to_string()}},
        {"StorageDeposit": {"token": qid, "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": meme, "amount": STORAGE.to_string()}},
        {"Chain": {"leg1": leg1, "leg2": leg2, "q": qid, "min_mid": min_mid.to_string(),
            "max_mid": max_mid.to_string(), "min_final": "1"}}]);
    let at = |tgas: u64| {
        rel.call(&ta, "execute_order")
            .args_json(json!({"order_id": id.to_string(), "ops": ops, "revision": "0"}))
            .gas(Gas::from_tgas(tgas))
            .transact()
    };
    let need = ceiling::fire_tgas(&ops, false) - 10;
    let r = at(need - 1).await?;
    assert!(!r.is_success() && format!("{:?}", r.failures()).contains("E_GAS"), "{:?}", r.failures());
    assert!(r.receipt_outcomes().iter().all(|o| o.executor_id == ta), "nothing sent");
    let r = at(need).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    let got = env.ft_balance(&meme, &ta).await?;
    assert!(got > 0, "MEME delivered");
    assert!(registered(qid.clone()).await? && registered(meme.clone()).await?, "registered on Q and MEME");
    assert!(orders(&env, &ta).await?.is_empty(), "the order filled");
    println!(
        "C70-85 relayer Chain 80/80 + ND + SD(Q) + SD(MEME) at {need} TGas prepaid: {} TGas burnt in all (tx {:.2}), \
         MEME {got}",
        r.total_gas_burnt.as_gas() / TGAS,
        r.outcome().gas_burnt.as_gas() as f64 / TGAS as f64
    );
    Ok(())
}

/// The automation key installed (co-signing off, the default: C70-26); the relayer as an Account.
async fn relayer(env: &Env, u: &User) -> Result<Account> {
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    Ok(Account::from_secret_key(u.account.clone(), sk, &env.worker))
}

async fn fire(signer: &Account, ta: &AccountId, id: u64, ops: Value) -> Result<ExecutionFinalResult> {
    fire_at(signer, ta, id, ops, 300).await
}

/// `fire` at the executor's attach for `ops` (`ceiling::fire_tgas`: the run + GAS_OVERHEAD + 10, from
/// contracts/ta-chain-gas.json): a 1.7.0 Chain fire's run is past 300 - GAS_OVERHEAD.
async fn fire_sized(signer: &Account, ta: &AccountId, id: u64, ops: Value) -> Result<ExecutionFinalResult> {
    let tgas = ceiling::fire_tgas(&ops, false);
    fire_at(signer, ta, id, ops, tgas).await
}

async fn fire_at(
    signer: &Account,
    ta: &AccountId,
    id: u64,
    ops: Value,
    tgas: u64,
) -> Result<ExecutionFinalResult> {
    // C70-28: a fire names the revision it read (a rebase in place is a new one)
    let revision = revision(signer, ta, &id.to_string()).await?;
    Ok(signer
        .call(ta, "execute_order")
        .args_json(json!({"order_id": id.to_string(), "ops": ops, "revision": revision}))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn orders(env: &Env, ta: &AccountId) -> Result<Vec<Value>> {
    Ok(env.worker.view(ta, "get_orders").args_json(json!({})).await?.json()?)
}

async fn place(u: &User, args: Value) -> Result<u64> {
    let r =
        u.device.call(&u.account, "place_order").args_json(args).gas(Gas::from_tgas(50)).transact().await?;
    let id: String = okr(r)?.json()?;
    Ok(id.parse()?)
}

/// R1 / R6 (A-04, O-04): a Chain sell ORDER (MEME -> Q -> NEAR) whose relayer fire's leg 2 is refused (a minimum the
/// pool can't meet) is rebased in place onto the Q it holds (H = the whole measured delta, dexes [classic], `rb`), and
/// the relayer then fills the rebased Q -> NEAR order: native NEAR arrives, the order is gone. With a rate, a leg 2
/// signed below ⌈credited × rate⌉ is held and rebased at the rate's floor. Red on the parent and 1.6.0: consumed.
#[tokio::test]
async fn rebase_sell_leg2_refused() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, dpid) = q_pools(&env, q).await?;
    let u = env.user("rb", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    }
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": ta, "amount": (3 * NEAR).to_string()}))
        .transact()
        .await?)?;
    let rel = relayer(&env, &u).await?;
    let exp = env.now_ns().await? + 86_400_000_000_000;
    let via = |rate: Option<Value>| {
        let mut v = json!({"q": q.id(), "leg1_dex": env.dcl.id(), "leg2_dex": env.rhea.id(), "min_mid": "1",
            "max_mid": (2 * NEAR).to_string()});
        if let Some(r) = rate {
            v["rate"] = r;
        }
        v
    };
    let args = |rate: Option<Value>| {
        json!({"token_in": env.meme.id(), "token_out": env.wrap.id(), "amount_in": NEAR.to_string(),
        "min_out": "1000", "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.dcl.id(), env.rhea.id()], "via": via(rate)})
    };
    let chain = |min_final: u128| {
        json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
            {"Chain": {"leg1": {"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(),
        "amount": NEAR.to_string(), "msg": dcl(&dpid, q.id(), 1), "gas": (80 * TGAS).to_string()}},
        "leg2": {"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": "0",
            "msg": classic(pool, q.id(), env.wrap.id(), None, min_final, true), "gas": (80 * TGAS).to_string()}},
        "q": q.id(), "min_mid": "1", "max_mid": (2 * NEAR).to_string(), "min_final": min_final.to_string()}}])
    };
    // ---- leg 2 refused (min_final far above the pool): rebased in place ----
    let id = place(&u, args(None)).await?;
    let r = fire_sized(&rel, &ta, id, chain(50 * NEAR)).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let held = events(&r, "route_held");
    assert_eq!(held.len(), 1, "{:?}", r.logs());
    assert_eq!(held[0]["reason"], "leg2_failed");
    let h: u128 = held[0]["amount"].as_str().unwrap().parse()?;
    assert_eq!(env.ft_balance(q.id(), &ta).await?, h, "H = the Q the account holds");
    let rb = &events(&r, "order_rebased")[0];
    assert_eq!(rb["order_id"], id.to_string());
    let o = orders(&env, &ta)
        .await?
        .into_iter()
        .find(|o| o["id"].as_str().and_then(|x| x.parse::<u64>().ok()) == Some(id))
        .expect("order lives on");
    assert_eq!(
        (o["token_in"].as_str(), o["amount_in"].as_str()),
        (Some(q.id().as_str()), Some(h.to_string().as_str()))
    );
    assert_eq!(o["dexes"], json!([env.rhea.id()]));
    assert!(o.get("via").is_none() && o["rebased"]["from"].as_str() == Some(id.to_string().as_str()), "{o}");
    assert_eq!(o["revision"], "1", "C70-28: new terms under the same id are a new revision");
    println!("REBASE sell: H {h}, order {o}");
    // D10: the settle that rebased (on_chain_settled, `order_rebased`) burns within its budget's BURN (6 TGas) +
    // loading at the built size
    let reb =
        r.receipt_outcomes().iter().find(|o| o.logs.iter().any(|l| l.contains("order_rebased"))).unwrap();
    let g = reb.gas_burnt.as_gas() as f64 / 1e12;
    println!("REBASE settle burn {g:.2} TGas (own {:.2})", g - loading_tgas());
    assert!(g <= loading_tgas() + 6.0, "{g}");
    // ---- the relayer fills the rebased Q -> NEAR order ----
    let n0 = env.near_balance(&ta).await?;
    let plain = json!([{"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": h.to_string(),
        "msg": classic(pool, q.id(), env.wrap.id(), None, 1000, true), "gas": (80 * TGAS).to_string()}}]);
    let r = fire(&rel, &ta, id, plain).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "order_filled").len(), 1, "{:?}", r.logs());
    assert!(env.near_balance(&ta).await? > n0, "native NEAR arrived");
    assert_eq!(env.ft_balance(q.id(), &ta).await?, 0);
    // ---- O-04: 1 wNEAR-unit per Q at least; the fire signs leg 2 at 1: below the rate -> held, rebased ----
    let id = place(&u, args(Some(json!({"out": "1", "per": "1"})))).await?;
    let r = fire_sized(&rel, &ta, id, chain(1000)).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(events(&r, "route_held")[0]["reason"], "below_rate", "{:?}", r.logs());
    // the measuring callback that held and rebased: within its budget's BURN (8 TGas) + loading
    let reb =
        r.receipt_outcomes().iter().find(|o| o.logs.iter().any(|l| l.contains("order_rebased"))).unwrap();
    let g = reb.gas_burnt.as_gas() as f64 / 1e12;
    println!("REBASE (measuring callback) burn {g:.2} TGas (own {:.2})", g - loading_tgas());
    assert!(g <= loading_tgas() + 8.0, "{g}");
    let o = orders(&env, &ta)
        .await?
        .into_iter()
        .find(|o| o["id"].as_str().and_then(|x| x.parse::<u64>().ok()) == Some(id))
        .unwrap();
    let h: u128 = o["amount_in"].as_str().unwrap().parse()?;
    assert_eq!(o["min_out"], h.to_string(), "min_out = ⌈rate × H⌉");
    Ok(())
}

/// Card queue-contract WP5b (end state 3): an order fire pending this many blocks after its fire is stranded
/// (`chain::STRAND_BLOCKS`: ROUTE_PENDING_TTL_BLOCKS 300 + 24 receipts x 400 blocks; written out so the row runs on
/// the base code).
const STRAND_BLOCKS: u64 = 300 + 24 * 400;

/// Card queue-contract WP5b (end state 3, "24/7 never strands a user"): a Chain sell ORDER (MEME -> Q -> NEAR) whose
/// relayer fire's settle really fails after leg 2 ran (the strand-test build, `out/trading_account_strand_test.wasm`:
/// `on_chain_settled` panics, Cargo.toml `strand-test`). The order stays pending: a refire is refused (E_ORDER_PENDING:
/// its legs may have filled, so it is cancel-only), and 400 blocks on, past the Q lock and the fire's mark, the owner's
/// upgrade door is still refused (E_IN_FLIGHT). Past STRAND_BLOCKS after the fire the door opens, the refire is still
/// refused, and the device's cancel removes the order. Red on the base (445270512 + this row and the hook): E_IN_FLIGHT
/// for good.
#[tokio::test]
async fn wp5b_a_stranded_chain_order_frees_the_doors_past_the_bound() -> Result<()> {
    let env = Env::new_with_dexes(Some(out("trading_account_strand_test")), None, vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, dpid) = q_pools(&env, q).await?;
    let u = env.user("st", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    }
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": ta, "amount": (3 * NEAR).to_string()}))
        .transact()
        .await?)?;
    let rel = relayer(&env, &u).await?;
    let exp = env.now_ns().await? + 86_400_000_000_000;
    let id = place(
        &u,
        json!({"token_in": env.meme.id(), "token_out": env.wrap.id(), "amount_in": NEAR.to_string(),
        "min_out": "1000", "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.dcl.id(), env.rhea.id()],
        "via": {"q": q.id(), "leg1_dex": env.dcl.id(), "leg2_dex": env.rhea.id(), "min_mid": "1",
            "max_mid": (2 * NEAR).to_string()}}),
    )
    .await?;
    let chain = json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"Chain": {"leg1": {"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(),
    "amount": NEAR.to_string(), "msg": dcl(&dpid, q.id(), 1), "gas": (80 * TGAS).to_string()}},
    "leg2": {"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": "0",
        "msg": classic(pool, q.id(), env.wrap.id(), None, 1000, true), "gas": (80 * TGAS).to_string()}},
    "q": q.id(), "min_mid": "1", "max_mid": (2 * NEAR).to_string(), "min_final": "1000"}}]);
    let r = fire_sized(&rel, &ta, id, chain.clone()).await?;
    assert!(
        r.receipt_failures().iter().any(|f| format!("{f:?}").contains("E_STRAND_TEST")),
        "the settle failed: {:?}",
        r.failures()
    );
    async fn order(env: &Env, ta: &AccountId, id: u64) -> Result<Option<Value>> {
        Ok(orders(env, ta)
            .await?
            .into_iter()
            .find(|o| o["id"].as_str().and_then(|x| x.parse::<u64>().ok()) == Some(id)))
    }
    assert_eq!(order(&env, &ta, id).await?.expect("the order")["pending"], true);
    fails_with(&fire_sized(&rel, &ta, id, chain.clone()).await?, "E_ORDER_PENDING");
    let up = || owner_one(&u, "owner_upgrade", json!({"code_hash": env.code_hash}));
    env.worker.fast_forward(400).await?;
    fails_with(&up().await?, "E_IN_FLIGHT");
    env.worker.fast_forward(STRAND_BLOCKS).await?;
    fails_with(&fire_sized(&rel, &ta, id, chain.clone()).await?, "E_ORDER_PENDING");
    ok(up().await?)?;
    ok(u.device
        .call(&ta, "cancel_order")
        .args_json(json!({"order_id": id.to_string()}))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    assert!(order(&env, &ta, id).await?.is_none(), "cancelled");
    Ok(())
}

/// R9 (A-04 P2): a Chain buy ORDER NEAR -> ZEC (classic) -> a ZEC-quoted Shards coin whose relayer fire's leg 2 is
/// refused (slippage: the coin refunds Q) is rebased onto ZEC -> coin, and the relayer fills it as the plain
/// `ShardsBuy{pay: ZEC}` on the real template. Red on the parent and 1.6.0 (consumed; `pay` unknown).
#[tokio::test]
async fn shards_q_rebase_and_pay() -> Result<()> {
    let env = account_env(vec![json!({"id": SHARDS_FACTORY, "kind": "ShardsToken"})]).await?;
    let factory = shards_factory(&env.worker).await?;
    let q = new_q(&env, Some("zec.omft.near")).await?;
    let (q, pool, _) = q_pools(&env, q).await?;
    let token = q_shards_token(&env, &factory, "l000105.factory.shardsmarket.near", "v0_2_0", &q).await?;
    let u = env.user("sq", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    ok(q.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    let rel = relayer(&env, &u).await?;
    let exp = env.now_ns().await? + 86_400_000_000_000;
    let id = place(&u, json!({"token_in": env.wrap.id(), "token_out": token.id(), "amount_in": NEAR.to_string(), "min_out": "1",
        "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id(), token.id()],
        "via": {"q": q.id(), "leg1_dex": env.rhea.id(), "leg2_dex": token.id(), "min_mid": "1", "max_mid": (2 * NEAR).to_string()}}))
    .await?;
    // the coin's registration rides in the fire (a Chain's output is a storage target)
    let ops = json!([{"StorageDeposit": {"token": token.id(), "amount": SHARDS_STORAGE.to_string()}},
        {"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"NearDeposit": {"amount": NEAR.to_string()}}, {"Chain": {
        "leg1": {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": NEAR.to_string(),
            "msg": classic(pool, env.wrap.id(), q.id(), Some(NEAR), 1, false), "gas": (80 * TGAS).to_string()}},
        "leg2": {"ShardsBuy": {"token": token.id(), "amount": "0", "min_out": (u128::MAX / 4).to_string(), "gas": (50 * TGAS).to_string()}},
        "q": q.id(), "min_mid": "1", "max_mid": (2 * NEAR).to_string(), "min_final": (u128::MAX / 4).to_string()}}]);
    let r = fire_sized(&rel, &ta, id, ops).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(events(&r, "route_held")[0]["reason"], "leg2_failed", "{:?}", r.logs());
    let o = orders(&env, &ta)
        .await?
        .into_iter()
        .find(|o| o["id"].as_str().and_then(|x| x.parse::<u64>().ok()) == Some(id))
        .expect("rebased");
    let h: String = o["amount_in"].as_str().unwrap().to_string();
    assert_eq!(o["token_in"], json!(q.id()));
    let r = fire(
        &rel,
        &ta,
        id,
        json!([{"StorageDeposit": {"token": token.id(), "amount": "0"}},
            {"ShardsBuy": {"token": token.id(), "amount": h, "min_out": "1",
        "gas": (50 * TGAS).to_string(), "pay": q.id()}}]),
    )
    .await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "order_filled").len(), 1, "{:?}", r.logs());
    assert!(env.ft_balance(token.id(), &ta).await? > 0, "coin bought with ZEC");
    assert_eq!(env.ft_balance(q.id(), &ta).await?, 0);
    Ok(())
}

async fn q_shards_token(env: &Env, factory: &Account, id: &str, t: &str, q: &Contract) -> Result<Contract> {
    let token = install_code(&env.worker, id, &shards_wasm(t).await?).await?;
    let config = json!({"schema_version": 2, "market_model": "VIRTUAL_CURVE_TO_LOCAL_AMM",
        "quote_asset_id": q.id(), "token_decimals": 18,
        "initial_supply": "1000000000000000000000000000", "sale_inventory": "750000000000000000000000000",
        "amm_inventory": "250000000000000000000000000", "virtual_token_reserve": "1125000000000000000000000000",
        "virtual_quote_reserve": "1000000000000000000000000000", "buy_tax_bps": 100, "sell_tax_bps": 200,
        "platform_share_of_tax_bps": 2000,
        "allocation": {"creator_bps": 10000, "buyback_burn_bps": 0, "dividends_bps": 0, "liquidity_bps": 0},
        "curve_lp_fee_bps": 0, "amm_lp_fee_bps": 100, "lp_fee_accounting": "SEGREGATED",
        "payout_asset_policy": "SAME_AS_QUOTE", "opening_surcharge": {"enabled": false},
        "cto_policy": "PLATFORM_ASSISTED_FUTURE_FEES", "core_upgrade_policy": "IMMUTABLE_AFTER_ACTIVATION",
        "creator_id": env.root.id(), "fee_recipient_id": env.root.id(), "public_lp_enabled": false,
        "metadata": {"name": "Sandbox", "symbol": "SBX", "image_ref": "ipfs://bafybeic54ldquk22pdjq6lq6mj7ipegalti3gv7ymlhhren3rbtk5rots4", "image_hash":
            "51c74f69a6f0455f4091f2c62042bd00bee139915101431a1fd4adf0a7be4138", "description": null,
            "website": null, "twitter": null, "telegram": null}});
    let args = json!({"config": config, "factory_id": factory.id(), "request_id": format!("req-{id}"),
        "terms": {"quote_asset_id": q.id(), "quote_decimals": 18, "quote_kind": "nep141",
            "quote_unit": "1000000000000000000000000", "min_buy": "1", "burner_id": "burn.shardsmarket.near"}});
    ok(factory.call(token.id(), "new").args_json(args).gas(Gas::from_tgas(100)).transact().await?)?;
    ok(q.call("mint").args_json(json!({"account_id": token.id(), "amount": "0"})).transact().await?)?;
    ok(factory.call(token.id(), "activate").args_json(json!({})).gas(Gas::from_tgas(30)).transact().await?)?;
    Ok(token)
}

/// P2 / P3 (C3, the owner's "Plach as Chain leg 2"): NEAR -> Q on Rhea classic, then Q -> MEME on Plach through the
/// typed leg the account builds (`ExactIn(credited)`, the Withdraw to itself at the signed minimum): the coin
/// arrives, leg 2 spent exactly what leg 1 delivered (between the signed `min_mid` and `max_mid`), RESERVE kept, one
/// fee on the NEAR leg. A leg 2 Plach refuses (its constraint): Q comes back by the token's resolve and is held;
/// as an ORDER fire it rebases onto a plain Plach `FtTransferCall` order, which then fills. Red on the parent and
/// 1.6.0: `PlachSwap` is unknown (and Plach is never a leg 2).
#[tokio::test]
async fn plach_leg2() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, _) = q_pools(&env, q).await?;
    ok(env.root.transfer_near(env.plach.id(), NearToken::from_near(3)).await?)?;
    let plach = env.plach.deploy(&out("mock_plach")).await?.into_result()?;
    ok(plach.call("new").transact().await?)?;
    let (qa, ma) = (format!("nep141:{}", q.id()), format!("nep141:{}", env.meme.id()));
    // 1 Q buys 2 MEME at the mock; it holds the MEME it pays out
    ok(plach
        .call("set_rate")
        .args_json(json!({"asset_in": qa, "asset_out": ma, "out": "2", "per": "1"}))
        .transact()
        .await?)?;
    for (t, who) in [(&env.meme, plach.id()), (&q, plach.id())] {
        ok(t.call("mint").args_json(json!({"account_id": who, "amount": "0"})).transact().await?)?;
    }
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": plach.id(), "amount": (1_000 * NEAR).to_string()}))
        .transact()
        .await?)?;
    let u = env.user("pl", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    }
    let mid: u128 = env
        .rhea
        .view("get_return")
        .args_json(json!({"pool_id": pool, "token_in": env.wrap.id(), "amount_in": NEAR.to_string(), "token_out": q.id()}))
        .await?
        .json::<String>()?
        .parse()?;
    let min_mid = mid * 99 / 100;
    // leg 1's bound `m1` (the pool moves with each buy: later Chains sign 1), leg 2's `min2`; leg 2 at 70 TGas (C70-85:
    // ND + Q's and MEME's deposits + 80 + 85 was E_GAS at 300 TGas). W24: the run, 306, is past 300 - GAS_OVERHEAD 28,
    // so the device and the relayer attach the clients' sizing (`client_exec`, `fire_sized`)
    let chain_at = |m1: u128, min2: u128| {
        json!({"Chain": {
        "leg1": {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": NEAR.to_string(),
            "msg": classic(pool, env.wrap.id(), q.id(), Some(NEAR), m1, false), "gas": (80 * TGAS).to_string()}},
        "leg2": {"PlachSwap": {"dex": plach.id(), "swaps": [{"dex_id": "slimedragon.near/xyk", "message": "8wAAAA==",
            "asset_in": qa, "asset_out": ma}], "min_out": min2.to_string(), "gas": (70 * TGAS).to_string()}},
        "q": q.id(), "min_mid": m1.to_string(), "max_mid": (2 * NEAR).to_string(), "min_final": min2.to_string()}})
    };
    let chain = |min2: u128| chain_at(min_mid, min2);
    // C70-85: every Chain here carries Q's deposit and MEME's
    let regs = || {
        [q.id(), env.meme.id()]
            .map(|t| json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}}))
    };
    let [rq, rm] = regs();
    // ---- device: fills; leg 2 got exactly what leg 1 delivered; the signed minimum computed at min_mid ----
    let fees0 = env.near_balance(env.fees.id()).await?;
    let r = client_exec(
        &env,
        &u.device,
        &ta,
        json!([{"NearDeposit": {"amount": NEAR.to_string()}}, rq.clone(), rm.clone(), chain(2 * min_mid)]),
        "p1",
    )
    .await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    let meme = env.ft_balance(env.meme.id(), &ta).await?;
    assert!(meme >= 2 * min_mid, "MEME {meme}");
    assert_eq!(env.ft_balance(q.id(), &ta).await?, 0, "leg 2 spent all of leg 1's Q");
    assert_eq!(env.near_balance(env.fees.id()).await? - fees0, NEAR / 100, "one fee, on the NEAR leg");
    assert!(env.near_balance(&ta).await? >= RESERVE);
    let d = depth(&env, &r).await?;
    print_depth("Chain buy NEAR -> Q (classic) -> MEME (Plach leg 2)", &d);
    // ---- device: Plach refuses (constraint above what 2 MEME/Q pays): Q back, held ----
    let r = client_exec(
        &env,
        &u.device,
        &ta,
        json!([{"NearDeposit": {"amount": NEAR.to_string()}}, rq.clone(), rm.clone(), chain_at(1, 10 * NEAR)]),
        "p2",
    )
    .await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let held = events(&r, "route_held");
    assert_eq!(held[0]["reason"], "leg2_failed", "{:?}", r.logs());
    let q_held = env.ft_balance(q.id(), &ta).await?;
    assert!(q_held > 0 && held[0]["amount"] == q_held.to_string(), "Q back by the resolve and held");
    // claim path: the held Q is the account's (a plain sell of it works; no lock)
    let lock: Value = env.worker.view(&ta, "get_q_lock").args_json(json!({"q": q.id()})).await?.json()?;
    assert!(lock.is_null());
    // ---- an ORDER: refused leg 2 rebases onto a plain Plach op, which fills ----
    let rel = relayer(&env, &u).await?;
    let exp = env.now_ns().await? + 86_400_000_000_000;
    let id = place(&u, json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": NEAR.to_string(), "min_out": "1",
        "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id(), plach.id()],
        "via": {"q": q.id(), "leg1_dex": env.rhea.id(), "leg2_dex": plach.id(), "min_mid": "1", "max_mid": (2 * NEAR).to_string()}}))
    .await?;
    let mut ch = chain_at(1, 10 * NEAR);
    ch["Chain"]["min_mid"] = json!("1");
    ch["Chain"]["max_mid"] = json!((2 * NEAR).to_string());
    let r = fire_sized(
        &rel,
        &ta,
        id,
        json!([{"NearDeposit": {"amount": NEAR.to_string()}}, rq.clone(), rm.clone(), ch]),
    )
    .await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let o = orders(&env, &ta)
        .await?
        .into_iter()
        .find(|o| o["id"].as_str().and_then(|x| x.parse::<u64>().ok()) == Some(id))
        .expect("rebased");
    assert_eq!(o["dexes"], json!([plach.id()]));
    let h: u128 = o["amount_in"].as_str().unwrap().parse()?;
    let m0 = env.ft_balance(env.meme.id(), &ta).await?;
    let msg = json!({"operations": [
        {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "8wAAAA==", "asset_in": qa, "asset_out": ma,
            "amount": {"Amount": {"ExactIn": h.to_string()}}, "constraint": "1"}},
        {"Withdraw": {"asset_id": ma, "amount": {"Full": {"at_least": "1"}}, "to": null, "rescue_address": null}}]});
    let r = fire(
        &rel,
        &ta,
        id,
        json!([rm, {"FtTransferCall": {"token": q.id(), "receiver_id": plach.id(), "amount": h.to_string(),
        "msg": msg.to_string(), "gas": (85 * TGAS).to_string()}}]),
    )
    .await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "order_filled").len(), 1, "{:?}", r.logs());
    assert_eq!(env.ft_balance(env.meme.id(), &ta).await? - m0, 2 * h);
    Ok(())
}

/// C70-58: the rows of a Chain and its locks, with a real one (NEAR -> Q on Rhea classic -> MEME on DCL), the mock token
/// holding a leg's result. (user, the op list)
async fn q_chain(env: &Env, name: &str, q: &Contract, pool: u64, dpid: &str) -> Result<(User, Value)> {
    let u = env.user(name, 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    for t in [q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": u.account, "amount": "0"})).transact().await?)?;
    }
    let amount = NEAR;
    let mid: u128 = env
        .rhea
        .view("get_return")
        .args_json(json!({"pool_id": pool, "token_in": env.wrap.id(), "amount_in": amount.to_string(), "token_out": q.id()}))
        .await?
        .json::<String>()?
        .parse()?;
    let leg1 = json!({"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": amount.to_string(),
        "msg": classic(pool, env.wrap.id(), q.id(), Some(amount), mid * 99 / 100, false), "gas": (80 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": "0",
        "msg": dcl(dpid, env.meme.id(), 1), "gas": (80 * TGAS).to_string()}});
    let ops = json!([{"NearDeposit": {"amount": amount.to_string()}},
        {"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}, {"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(),
        "min_mid": (mid * 99 / 100).to_string(), "max_mid": (mid * 101 / 100).to_string(), "min_final": "1"}}]);
    Ok((u, ops))
}

/// A device `execute` at the clients' attach for `ops` (`ceiling::client_tgas`: the run + GAS_OVERHEAD + 10, from
/// contracts/ta-chain-gas.json), 2 NEAR `max_in`, a 60 s expiry.
async fn client_exec(
    env: &Env,
    by: &Account,
    acc: &AccountId,
    ops: Value,
    id: &str,
) -> Result<ExecutionFinalResult> {
    env.exec_client(by, acc, ops, id, 2 * NEAR).await
}

/// A device execute of a Chain at what the 1.7.0 clients attach to the 80/80 DEX Chain buy with its three deposits
/// (`chain_tgas_170()`: its run + the entry's executeMargin, read from contracts/ta-chain-gas.json; 354 at
/// GAS_OVERHEAD 28, 345 at 19; `c70_85_relayer_dex_chain_80_80_at_its_need` lands its 344), past 1.6.0's 300 cap (the
/// Chain's cap is the transaction's 1,000 on 1.7.0, TaChainGas maxTxGas).
async fn chain_exec(
    env: &Env,
    by: &Account,
    acc: &AccountId,
    ops: Value,
    id: &str,
) -> Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    env.exec_tgas(by, acc, ops, id, 2 * NEAR, exp, chain_tgas_170()).await
}

async fn async_exec(
    env: &Env,
    u: &User,
    ops: Value,
    id: &str,
) -> Result<near_workspaces::operations::TransactionStatus> {
    let exp = env.now_ns().await? + 60_000_000_000;
    Ok(u.device
        .call(&u.account, "execute")
        .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(), "max_in_yocto": (2 * NEAR).to_string()}))
        .gas(Gas::from_tgas(chain_tgas_170()))
        .transact_async()
        .await?)
}

/// `t` holds a result.
async fn wait_held(t: &Contract) -> Result<()> {
    for _ in 0..1000 {
        if t.view("held").await?.json::<u32>()? > 0 {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    anyhow::bail!("never reached the hold")
}

async fn owner_one(u: &User, method: &str, args: Value) -> Result<ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

/// R2-09 under a Chain: leg 2's settle live (Q locked): the door is refused, the lock can't be released young. Right after
/// the Chain settles, its lock is gone and the door opens: 1.6.0's lock mark held it 300 blocks.
#[tokio::test]
async fn c70_58_a_live_chain_holds_the_door_to_its_settle() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, dpid) = q_pools(&env, q).await?;
    let (u, ops) = q_chain(&env, "lc", &q, pool, &dpid).await?;
    ok(q.call("hold_next").transact().await?)?;
    let tx = async_exec(&env, &u, ops, "c").await?;
    wait_held(&q).await?;
    let lock: Value =
        env.worker.view(&u.account, "get_q_lock").args_json(json!({"q": q.id()})).await?.json()?;
    assert_eq!(lock[0], "c", "Q is locked by the Chain: {lock}");
    let up = || owner_one(&u, "owner_upgrade", json!({"code_hash": env.code_hash}));
    fails_with(&up().await?, "E_IN_FLIGHT");
    fails_with(&owner_one(&u, "owner_release_lock", json!({"token": q.id()})).await?, "E_LOCK_LIVE");
    ok(q.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    let r = logged_event(&tx, "route_done").await?;
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    ok(up().await?)?;
    Ok(())
}

/// D4: leg 2's result held past the door's age: the owner releases Q's lock: `lock_released{token, holder, by}`, the marks
/// untouched (the door stays shut until the fire's callback or its fallback), no funds moved. The late settle finds no
/// lock; its own mark ends there.
#[tokio::test]
async fn c70_58_the_owner_releases_a_lock() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, dpid) = q_pools(&env, q).await?;
    let (u, ops) = q_chain(&env, "rl", &q, pool, &dpid).await?;
    ok(q.call("hold_next").transact().await?)?;
    let tx = async_exec(&env, &u, ops, "c").await?;
    wait_held(&q).await?;
    env.worker.fast_forward(100).await?;
    let (n0, m0) = (env.near_balance(&u.account).await?, env.ft_balance(env.meme.id(), &u.account).await?);
    let q0 = env.ft_balance(q.id(), &u.account).await?;
    let r = okr(owner_one(&u, "owner_release_lock", json!({"token": q.id()})).await?)?;
    assert_eq!(
        events(&r, "lock_released"),
        vec![json!({"token": q.id(), "holder": "c", "by": "owner"})],
        "{:?}",
        r.logs()
    );
    let lock: Value =
        env.worker.view(&u.account, "get_q_lock").args_json(json!({"q": q.id()})).await?.json()?;
    assert!(lock.is_null(), "{lock}");
    assert!(env.near_balance(&u.account).await? >= n0, "no NEAR out");
    assert_eq!(
        (env.ft_balance(env.meme.id(), &u.account).await?, env.ft_balance(q.id(), &u.account).await?),
        (m0, q0),
        "no token moved"
    );
    let up = || owner_one(&u, "owner_upgrade", json!({"code_hash": env.code_hash}));
    fails_with(&up().await?, "E_IN_FLIGHT");
    ok(q.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    ok(logged_event(&tx, "settled").await?)?;
    ok(up().await?)?;
    Ok(())
}

/// D4.2, a Chain's holder landing after the release: leg 1's result held (a sell: MEME -> Q), the owner releases Q's lock,
/// and when leg 1's measure lands it never sends Q: held, `lock_lost`, Q in the wallet.
#[tokio::test]
async fn c70_58_a_chain_landing_after_the_release_never_sends_q() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, dpid) = q_pools(&env, q).await?;
    let (u, ops) = q_chain(&env, "ll", &q, pool, &dpid).await?;
    let r = chain_exec(&env, &u.device, &u.account, ops, "buy").await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?}", r.failures());
    let meme = env.ft_balance(env.meme.id(), &u.account).await?;
    let leg1 = json!({"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(), "amount": meme.to_string(),
        "msg": dcl(&dpid, q.id(), 1), "gas": (80 * TGAS).to_string()}});
    let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": "0",
        "msg": classic(pool, q.id(), env.wrap.id(), None, 1, true), "gas": (80 * TGAS).to_string()}});
    let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(), "min_mid": "1",
        "max_mid": (meme * 2).to_string(), "min_final": "1"}}]);
    ok(env.meme.call("hold_next").transact().await?)?;
    let tx = async_exec(&env, &u, ops, "s").await?;
    wait_held(&env.meme).await?;
    env.worker.fast_forward(100).await?;
    ok(owner_one(&u, "owner_release_lock", json!({"token": q.id()})).await?)?;
    ok(env.meme.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    let r = logged_event(&tx, "route_held").await?;
    let held = events(&r, "route_held");
    assert_eq!(held.len(), 1, "{:?}", r.logs());
    assert_eq!(held[0]["reason"], "lock_lost", "{held:?}");
    assert!(events(&r, "route_done").is_empty(), "{:?}", r.logs());
    assert!(env.ft_balance(q.id(), &u.account).await? > 0, "Q stays in the wallet");
    Ok(())
}

/// C70-57 (NL-11): the relayer fires stored token -> token orders on real Rhea DCL (MEME -> Q, one pool) and real Rhea
/// classic (MEME -> wNEAR -> Q, two hops in one op), each filled: Q delivered, the order gone, the owner-set week
/// charged Q's deposit + the fire's gas (as a relayer buy is; tests below `c70_57_token_to_token_fire_charges_the_week`),
/// no fee. The settle callback's own burn on a token -> token fill is printed and held to
/// its budget (GAS_CALLBACK 10 TGas, loading at 2,000,000 B and the 2 TGas margin). Then every relayer check on the
/// new path refuses on chain, the order untouched each time: E_ORDER_CHANGED, E_ORDER_OPS (a NearDeposit),
/// E_EXACT_SPEND, E_ORDER_MISMATCH (another amount), E_ORDER_MIN_OUT, E_RECIPIENT, E_BAD_DEX, E_GAS (over Rhea's 200 TGas),
/// E_OUTPUT_STORAGE (no deposit of Q), E_STORAGE_TARGET (a deposit on wNEAR), E_EXPIRED. Red on bd70765ce: the
/// relayer's fills are E_RELAYER_SELL_ONLY.
#[tokio::test]
async fn c70_57_relayer_fires_token_to_token() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, pool, dpid) = q_pools(&env, q).await?;
    let u = env.user("t2t", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": ta, "amount": (10 * NEAR).to_string()}))
        .transact()
        .await?)?;
    let rel = relayer(&env, &u).await?;
    ok(u.owner
        .call(&ta, "owner_set_relayer_allowance")
        .args_json(json!({"weekly_yocto": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let (meme, qid, wrap) = (env.meme.id().clone(), q.id().clone(), env.wrap.id().clone());
    let place_t2t = |dex: &AccountId, exp: u64| {
        json!({"token_in": meme, "token_out": qid, "amount_in": NEAR.to_string(), "min_out": "1000",
            "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [dex]})
    };
    let sd = |t: &AccountId| json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}});
    let swap = |dex: &AccountId, amount: u128, msg: String, tgas: u64| {
        json!({"FtTransferCall": {"token": meme, "receiver_id": dex, "amount": amount.to_string(), "msg": msg,
            "gas": (tgas * TGAS).to_string()}})
    };
    let two_hops = |min: u128, recipient: Option<&str>| {
        let mut m = json!({"force": 0, "actions": [
            {"pool_id": env.pool_id, "token_in": meme, "token_out": wrap, "amount_in": NEAR.to_string(), "amount_out": "0", "min_amount_out": "1"},
            {"pool_id": pool, "token_in": wrap, "token_out": qid, "amount_out": "0", "min_amount_out": min.to_string()}]});
        if let Some(r) = recipient {
            m["swap_out_recipient"] = json!(r);
        }
        m.to_string()
    };
    let week = || async {
        let w: Value = env.worker.view(&ta, "get_relayer_week").await?.json()?;
        anyhow::Ok(w["spent_yocto"].as_str().unwrap().parse::<u128>()?)
    };
    let day = 86_400_000_000_000;
    let budget_load = (35_445_963.0 + 1_089_295.0 * 2_000_000.0) / 1e12;
    let mut charged = 0;
    for (what, dex, msg) in [
        ("DCL MEME -> Q", env.dcl.id().clone(), dcl(&dpid, &qid, 1000)),
        ("Rhea classic MEME -> wNEAR -> Q", env.rhea.id().clone(), two_hops(1000, None)),
    ] {
        let id = place(&u, place_t2t(&dex, env.now_ns().await? + day)).await?;
        let q0 = env.ft_balance(&qid, &ta).await?;
        let r = fire(&rel, &ta, id, json!([sd(&qid), swap(&dex, NEAR, msg, 150)])).await?;
        assert!(
            r.is_success() && r.receipt_failures().is_empty(),
            "{what}: {:?} {:?}",
            r.failures(),
            r.logs()
        );
        assert_eq!(events(&r, "order_filled").len(), 1, "{what}: {:?}", r.logs());
        assert_eq!(events(&r, "execute")[0]["fee"], "0", "{what}: no NEAR leg, no fee");
        let got = env.ft_balance(&qid, &ta).await? - q0;
        assert!(got >= 1000, "{what}: Q delivered ({got})");
        assert!(orders(&env, &ta).await?.is_empty(), "{what}: the order filled");
        charged += STORAGE + FIRE_GAS_YOCTO;
        assert_eq!(week().await?, charged, "{what}: the week charged deposit + gas");
        let cb = r
            .receipt_outcomes()
            .iter()
            .find(|o| o.logs.iter().any(|l| l.contains("\"order_filled\"")))
            .expect("the settle")
            .gas_burnt
            .as_gas() as f64
            / 1e12;
        let own = cb - loading_tgas();
        println!(
            "GAS C70-57 {what}: settle callback {cb:.2} TGas burnt, own {own:.2} (+ {budget_load:.2} loading at 2 MB + 2 \
             margin = {:.2} <= 10, GAS_CALLBACK); fire {} TGas in all, Q {got}",
            own + budget_load + 2.0,
            r.total_gas_burnt.as_gas() / TGAS
        );
        assert!(own + budget_load + 2.0 <= 10.0, "{what}: the settle's own burn {own:.2} TGas");
    }
    // ---- every relayer check on the new path, on chain; the order untouched each time ----
    let rhea = env.rhea.id().clone();
    let id = place(&u, place_t2t(&rhea, env.now_ns().await? + day)).await?;
    let good = || swap(&rhea, NEAR, two_hops(1000, None), 150);
    let untouched = |what: &'static str| {
        let (env, ta) = (&env, &ta);
        async move {
            let o = orders(env, ta).await?;
            assert!(o.len() == 1 && o[0]["pending"] == false, "{what}: the order untouched {o:?}");
            anyhow::Ok(())
        }
    };
    let r = rel
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": id.to_string(), "ops": [sd(&qid), good()], "revision": "7"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    fails_with(&r, "E_ORDER_CHANGED");
    untouched("revision").await?;
    let rows: Vec<(&'static str, Value, &str)> = vec![
        ("a NearDeposit", json!([{"NearDeposit": {"amount": "1"}}, sd(&qid), good()]), "E_ORDER_OPS"),
        (
            "a transfer that doesn't match its actions",
            json!([sd(&qid), swap(&rhea, NEAR - 1, two_hops(1000, None), 150)]),
            "E_EXACT_SPEND",
        ),
        (
            "another amount",
            json!([
                sd(&qid),
                swap(
                    &rhea,
                    NEAR - 1,
                    two_hops(1000, None).replace(&NEAR.to_string(), &(NEAR - 1).to_string()),
                    150
                )
            ]),
            "E_ORDER_MISMATCH",
        ),
        (
            "min_out under the order's",
            json!([sd(&qid), swap(&rhea, NEAR, two_hops(999, None), 150)]),
            "E_ORDER_MIN_OUT",
        ),
        (
            "output to another account",
            json!([sd(&qid), swap(&rhea, NEAR, two_hops(1000, Some("evil.test.near")), 150)]),
            "E_RECIPIENT",
        ),
        (
            "a DEX off the allowlist",
            json!([sd(&qid), swap(&id_of("evil.test.near"), NEAR, two_hops(1000, None), 150)]),
            "E_BAD_DEX",
        ),
        ("over Rhea's gas cap", json!([sd(&qid), swap(&rhea, NEAR, two_hops(1000, None), 201)]), "E_GAS"),
        ("Q unregistered", json!([good()]), "E_OUTPUT_STORAGE"),
        ("a deposit on wNEAR", json!([sd(&wrap), sd(&qid), good()]), "E_STORAGE_TARGET"),
    ];
    for (what, ops, code) in rows {
        let r = fire(&rel, &ta, id, ops).await?;
        fails_with(&r, code);
        untouched(what).await?;
    }
    // expiry: an order that expires in 2 s, fired after
    let short = place(&u, place_t2t(&rhea, env.now_ns().await? + 2_000_000_000)).await?;
    env.worker.fast_forward(100).await?;
    let r = fire(&rel, &ta, short, json!([sd(&qid), good()])).await?;
    fails_with(&r, "E_EXPIRED");
    // and the valid fire of the first order fills
    let r = fire(&rel, &ta, id, json!([sd(&qid), good()])).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "order_filled").len(), 1, "{:?}", r.logs());
    assert_eq!(week().await?, charged + STORAGE + FIRE_GAS_YOCTO, "the week charged deposit + gas");
    Ok(())
}

/// C70-57: the relayer fills a stored token -> token Chain order (MEME -> Q on real DCL, Q -> OUT on the mock Plach's
/// typed leg 2), Q's and OUT's deposits carried: OUT delivered, the order gone, no fee, the owner-set week charged both
/// deposits + the fire's gas. The Chain's settle burn is printed. Red on bd70765ce: the fire is E_RELAYER_SELL_ONLY.
#[tokio::test]
async fn c70_57_relayer_fires_a_token_to_token_chain() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, _, dpid) = q_pools(&env, q).await?;
    let token_out = sub(&env.root, "tout", 10 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(token_out.call("new").transact().await?)?;
    ok(env.root.transfer_near(env.plach.id(), NearToken::from_near(3)).await?)?;
    let plach = env.plach.deploy(&out("mock_plach")).await?.into_result()?;
    ok(plach.call("new").transact().await?)?;
    let (qa, oa) = (format!("nep141:{}", q.id()), format!("nep141:{}", token_out.id()));
    ok(plach
        .call("set_rate")
        .args_json(json!({"asset_in": qa, "asset_out": oa, "out": "2", "per": "1"}))
        .transact()
        .await?)?;
    ok(q.call("mint").args_json(json!({"account_id": plach.id(), "amount": "0"})).transact().await?)?;
    ok(token_out
        .call("mint")
        .args_json(json!({"account_id": plach.id(), "amount": (1_000 * NEAR).to_string()}))
        .transact()
        .await?)?;
    let u = env.user("t2c", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": ta, "amount": (10 * NEAR).to_string()}))
        .transact()
        .await?)?;
    let rel = relayer(&env, &u).await?;
    ok(u.owner
        .call(&ta, "owner_set_relayer_allowance")
        .args_json(json!({"weekly_yocto": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let exp = env.now_ns().await? + 86_400_000_000_000;
    let id = place(&u, json!({"token_in": env.meme.id(), "token_out": token_out.id(), "amount_in": NEAR.to_string(),
        "min_out": "1000", "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.dcl.id(), plach.id()],
        "via": {"q": q.id(), "leg1_dex": env.dcl.id(), "leg2_dex": plach.id(), "min_mid": "1", "max_mid": (2 * NEAR).to_string()}}))
    .await?;
    let sd = |t: &AccountId| json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}});
    let chain = json!({"Chain": {
        "leg1": {"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(), "amount": NEAR.to_string(),
            "msg": dcl(&dpid, q.id(), 1), "gas": (80 * TGAS).to_string()}},
        "leg2": {"PlachSwap": {"dex": plach.id(), "swaps": [{"dex_id": "slimedragon.near/xyk", "message": "8wAAAA==",
            "asset_in": qa, "asset_out": oa}], "min_out": "1000", "gas": (70 * TGAS).to_string()}},
        "q": q.id(), "min_mid": "1", "max_mid": (2 * NEAR).to_string(), "min_final": "1000"}});
    let ops = json!([sd(q.id()), sd(token_out.id()), chain]);
    let tgas = ceiling::fire_tgas(&ops, false);
    let r = fire_at(&rel, &ta, id, ops, tgas).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    assert_eq!(events(&r, "execute")[0]["fee"], "0", "no NEAR leg, no fee");
    let got = env.ft_balance(token_out.id(), &ta).await?;
    assert!(got >= 1000, "OUT delivered ({got})");
    assert!(orders(&env, &ta).await?.is_empty(), "the order filled");
    let w: Value = env.worker.view(&ta, "get_relayer_week").await?.json()?;
    assert_eq!(
        w["spent_yocto"],
        (2 * STORAGE + fire_gas_yocto(tgas)).to_string(),
        "the week charged deposits + gas"
    );
    let d = depth(&env, &r).await?;
    print_depth("C70-57 Chain MEME -> Q (DCL) -> OUT (Plach)", &d);
    let load = loading_tgas();
    for (k, g) in ta_burns(&d, &ta).into_iter().filter(|(_, g)| *g > 0.5) {
        println!("GAS C70-57 Chain, account receipt N+{k}: {g:.2} TGas, own {:.2}", g - load);
    }
    Ok(())
}

/// What a relayer fire's gas costs the account at `tgas` prepaid: trading-account lib.rs `charge_gas`, the prepaid
/// gas x GAS_PRICE_BOUND (200,000,000 yocto per gas), the day's and (with an allowance) the week's charge.
const fn fire_gas_yocto(tgas: u64) -> u128 {
    tgas as u128 * TGAS as u128 * 200_000_000
}
/// `fire_gas_yocto` at `fire`'s 300 TGas.
const FIRE_GAS_YOCTO: u128 = fire_gas_yocto(300);

/// C70-57 follow-up (weekly-t2t): with an owner-set weekly allowance, a relayer token -> token fire (MEME -> Q on real
/// DCL, Q's required deposit carried) is charged to the week as a relayer buy is: its NEAR out (the output deposit) +
/// its gas, at least the floor (allowance / 20). A provably failed fire (DCL refuses a minimum the pool can't meet,
/// the order reopens) gives back what a buy's would beyond its kept part: here nothing, the deposit and gas stay
/// charged. A fire whose charge does not fit the week is refused E_RELAYER_WEEKLY, both in `run` (the full charge
/// past the room) and before the order goes Pending (the room under the floor), the order untouched; at exactly the
/// room it fills. Red on 7dbc221aa: no weekly charge at all (the week stays 0, both refusals fill).
#[tokio::test]
async fn c70_57_token_to_token_fire_charges_the_week() -> Result<()> {
    let env = account_env(vec![]).await?;
    let q = new_q(&env, None).await?;
    let (q, _, dpid) = q_pools(&env, q).await?;
    let u = env.user("t2w", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": ta, "amount": (10 * NEAR).to_string()}))
        .transact()
        .await?)?;
    let rel = relayer(&env, &u).await?;
    let allowance = |y: u128| {
        let (u, ta) = (&u, &ta);
        async move {
            ok(u.owner
                .call(ta, "owner_set_relayer_allowance")
                .args_json(json!({"weekly_yocto": y.to_string()}))
                .deposit(NearToken::from_yoctonear(1))
                .transact()
                .await?)
        }
    };
    allowance(NEAR).await?;
    let (meme, qid, dcl_id) = (env.meme.id().clone(), q.id().clone(), env.dcl.id().clone());
    let exp = env.now_ns().await? + 86_400_000_000_000;
    let t2t = json!({"token_in": meme, "token_out": qid, "amount_in": NEAR.to_string(), "min_out": "1000",
        "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [dcl_id]});
    let ops = |min: u128| {
        json!([{"StorageDeposit": {"token": qid, "amount": STORAGE.to_string()}},
            {"FtTransferCall": {"token": meme, "receiver_id": dcl_id, "amount": NEAR.to_string(),
                "msg": dcl(&dpid, &qid, min), "gas": (150 * TGAS).to_string()}}])
    };
    let week = || async {
        let w: Value = env.worker.view(&ta, "get_relayer_week").await?.json()?;
        anyhow::Ok(w["spent_yocto"].as_str().unwrap().parse::<u128>()?)
    };
    // the fire's NEAR out: Q's required deposit (C70-85) + its gas; over the floor (1 N / 20)
    let charge = STORAGE + FIRE_GAS_YOCTO;
    assert!(charge > NEAR / 20);
    // a fill: the week takes deposit + gas
    let id = place(&u, t2t.clone()).await?;
    let r = fire(&rel, &ta, id, ops(1000)).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "order_filled").len(), 1, "{:?}", r.logs());
    assert_eq!(week().await?, charge, "a fill: deposit + gas");
    println!("C70-57 weekly: a token -> token fill charged {charge} yocto (deposit {STORAGE} + gas {FIRE_GAS_YOCTO})");
    // a provable failure (a minimum the pool can't meet: DCL refuses, MEME comes back whole): the order reopens and
    // the week gives back nothing (a buy gets back its input and fee, which a token -> token fire has no NEAR of)
    let id = place(&u, t2t.clone()).await?;
    let r = fire(&rel, &ta, id, ops(1_000_000 * NEAR)).await?;
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "order_reopened").len(), 1, "{:?}", r.logs());
    let o = orders(&env, &ta).await?;
    assert!(o.len() == 1 && o[0]["pending"] == false, "reopened {o:?}");
    assert_eq!(week().await?, 2 * charge, "a failed fire: deposit and gas stay charged");
    // the room one yocto under the charge (over the floor): run refuses the full charge, the order untouched
    allowance(3 * charge - 1).await?;
    let r = fire(&rel, &ta, id, ops(1000)).await?;
    fails_with(&r, "E_RELAYER_WEEKLY");
    let o = orders(&env, &ta).await?;
    assert!(o.len() == 1 && o[0]["pending"] == false, "run's refusal: untouched {o:?}");
    // the room under the floor: refused before the order goes Pending
    allowance(2 * charge + 1000).await?;
    let r = fire(&rel, &ta, id, ops(1000)).await?;
    fails_with(&r, "E_RELAYER_WEEKLY");
    let o = orders(&env, &ta).await?;
    assert!(o.len() == 1 && o[0]["pending"] == false, "the early refusal: untouched {o:?}");
    assert_eq!(week().await?, 2 * charge, "refusals charge nothing");
    // the room exactly the charge: it fills and the week is full
    allowance(3 * charge).await?;
    let r = fire(&rel, &ta, id, ops(1000)).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "order_filled").len(), 1, "{:?}", r.logs());
    assert_eq!(week().await?, 3 * charge, "the week full");
    Ok(())
}

fn id_of(s: &str) -> AccountId {
    s.parse().unwrap()
}
