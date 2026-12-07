//! Card queue-contract, TA 1.7.0 C70-42 slice B, B2: one-layer routes (`Op::Route`) end to end on a device, in the
//! sandbox with REAL wrap.near, Rhea classic (v2.ref-finance.near) and Rhea DCL (dclv2.ref-labs.near's live code)
//! (docs/contracts/ta-170-route-op.md §8.2 S1, S2, S14-S33's one-layer rows, §5.4 GF-R1 / GF-R2; the B2 plan row and
//! the CTO's B2 rulings of 26 Nov 18:2xZ):
//! - RS1 (`rs1_split_buy_and_sell_to_near`): a classic + DCL split, a buy (NEAR in) and a sell to NEAR: native NEAR
//!   arrives, no wNEAR is left, the spec §4.1 fee on each; S-DEPTH-1 (every receipt's N+k, the settle against the
//!   Chain's N+10 anchor, `v170_chains.rs` `depth_chain_buy_and_sell`).
//! - RS2 (`rs2_dcl_two_paths`): one layer over two DCL pools of the same pair.
//! - §4.2 row 2 (`row2_every_leg_fails`): token_in back (the wNEAR unwrapped), no fee, the spend returned.
//! - §4.2 row 4 (`row4_one_leg_fails_buy_and_sell`): what the filled leg delivered, the failed input back, the fee on
//!   the used part (buy) and on the filled part (sell).
//! - §4.2 row 20 (`row20_fee_below_reserve_is_skipped`): the fee transfer would dip below RESERVE: kept, logged.
//! - `wp5b_entry_route_at_max_inputs` (CTO ruling 3): 2, 10 and 16 legs in one layer, each at the smallest attach
//!   accepted, landing whole; the execute's own burn past a plain execute's against GAS_ROUTE_EXEC (chain/route.rs
//!   `ROUTE_EXEC_PER_LEG`, read from the source), on_route_settled's against its budget.
//! - GF-R1 / GF-R2 (`gf_r1_r2_smallest_attach_lands`): the smallest attach accepted, found by search, lands whole.
//!
//! Account wasm: NT_ACCOUNT_WASM, else out/trading_account.wasm (`./build.sh` first).
//!
//!   cargo test --test v170_route_op -- --test-threads 4 --nocapture
use anyhow::Result;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use integration_tests::*;
use near_sdk::json_types::U128;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// One MEME (mock_ft, 18 decimals). Env's classic pool is 1,000 NEAR : 1,000,000 MEME, so 1 raw MEME = 1,000 raw
/// wNEAR, and the DCL pools sit at the same price (1.0001^69,080 ≈ 1,000 wNEAR per MEME, x = MEME).
const MEME: u128 = 1_000_000_000_000_000_000;
const POINT: i64 = 69_080;
/// The legs' gas: what the Chain rows attach to a Rhea leg.
const LEG_TGAS: u64 = 80;

fn account_wasm() -> Option<Vec<u8>> {
    std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"))
}

/// floor(a x b / c), exact past u128 (the contract's `mul_div`).
fn mul_div(a: u128, b: u128, c: u128) -> u128 {
    const M: u128 = u64::MAX as u128;
    let (a1, a0, b1, b0) = (a >> 64, a & M, b >> 64, b & M);
    let (p00, p01, p10, p11) = (a0 * b0, a0 * b1, a1 * b0, a1 * b1);
    let mid = (p00 >> 64) + (p01 & M) + (p10 & M);
    let (hi, lo) = (p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64), (p00 & M) | (mid << 64));
    assert!(c >> 127 == 0 && hi < c, "mul_div out of range");
    let (mut rem, mut q) = (0u128, 0u128);
    for i in (0..256).rev() {
        let bit = if i >= 128 { (hi >> (i - 128)) & 1 } else { (lo >> i) & 1 };
        rem = (rem << 1) | bit;
        if rem >= c {
            rem -= c;
            if i < 128 {
                q |= 1 << i;
            }
        }
    }
    q
}

fn fee_of(x: u128) -> u128 {
    (x / 10_000) * FEE_BPS + (x % 10_000) * FEE_BPS / 10_000
}

/// The env with wNEAR/MEME DCL pools at `dcl_fees` (each 100 NEAR + 100,000 MEME around POINT) and `classic` more
/// wNEAR/MEME classic pools (each 10 NEAR : 10,000 MEME). Returns (env, DCL pool ids, the extra classic pool ids).
async fn route_env(dcl_fees: &[u32], classic: usize) -> Result<(Env, Vec<String>, Vec<u64>)> {
    let env = Env::new_with_dexes(account_wasm(), None, vec![]).await?;
    let lp = sub(&env.root, "rlp", (120 * dcl_fees.len() as u128 + 12 * classic as u128 + 20) * NEAR).await?;
    let (wrap, meme, dcl, rhea) = (env.wrap.id(), env.meme.id(), env.dcl.id(), env.rhea.id());
    let wn = (100 * dcl_fees.len() as u128 + 10 * classic as u128) * NEAR;
    let mm = (100_000 * dcl_fees.len() as u128 + 10_000 * classic as u128) * MEME;
    for who in [lp.id(), dcl] {
        ok(lp
            .call(wrap, "storage_deposit")
            .args_json(json!({"account_id": who}))
            .deposit(NearToken::from_yoctonear(STORAGE))
            .transact()
            .await?)?;
    }
    ok(env.meme.call("mint").args_json(json!({"account_id": dcl, "amount": "0"})).transact().await?)?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": lp.id(), "amount": mm.to_string()}))
        .transact()
        .await?)?;
    ok(lp
        .call(wrap, "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(wn))
        .transact()
        .await?)?;
    let mut pids = vec![];
    if !dcl_fees.is_empty() {
        ok(lp
            .call(dcl, "storage_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_near(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;
        dcl_register_tokens(&lp, dcl, &[wrap, meme]).await?;
        let n = dcl_fees.len() as u128;
        for (t, a) in [(wrap, 100 * NEAR * n), (meme, 100_000 * MEME * n)] {
            ok(lp
                .call(t, "ft_transfer_call")
                .args_json(json!({"receiver_id": dcl, "amount": a.to_string(), "msg": "\"Deposit\""}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(100))
                .transact()
                .await?)?;
        }
        for fee in dcl_fees {
            let r = lp
                .call(dcl, "create_pool")
                .args_json(json!({"token_a": wrap, "token_b": meme, "fee": fee, "init_point": POINT}))
                .deposit(NearToken::from_near(1))
                .gas(Gas::from_tgas(100))
                .transact()
                .await?;
            let pid: String = okr(r)?.json()?;
            ok(lp
                .call(dcl, "add_liquidity")
                .args_json(json!({"pool_id": pid, "left_point": POINT - 8000, "right_point": POINT + 8000,
                    "amount_x": (100_000 * MEME).to_string(), "amount_y": (100 * NEAR).to_string(),
                    "min_amount_x": "0", "min_amount_y": "0"}))
                .gas(Gas::from_tgas(200))
                .transact()
                .await?)?;
            let p: Value =
                env.worker.view(dcl, "get_pool").args_json(json!({"pool_id": pid})).await?.json()?;
            assert_eq!(p["token_x"], meme.as_str(), "x = MEME: 1.0001^point is wNEAR per MEME: {p}");
            assert_eq!(p["current_point"], POINT, "{p}");
            pids.push(pid);
        }
    }
    let mut cpools = vec![];
    if classic > 0 {
        ok(lp
            .call(rhea, "storage_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_near(5))
            .transact()
            .await?)?;
        ok(lp
            .call(rhea, "register_tokens")
            .args_json(json!({"token_ids": [wrap, meme]}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
            .await?)?;
        for (t, a) in [(wrap, 10 * NEAR * classic as u128), (meme, 10_000 * MEME * classic as u128)] {
            ok(lp
                .call(t, "ft_transfer_call")
                .args_json(json!({"receiver_id": rhea, "amount": a.to_string(), "msg": ""}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(100))
                .transact()
                .await?)?;
        }
        for _ in 0..classic {
            let r = lp
                .call(rhea, "add_simple_pool")
                .args_json(json!({"tokens": [wrap, meme], "fee": 25}))
                .deposit(NearToken::from_millinear(100))
                .transact()
                .await?;
            let pool: u64 = okr(r)?.json()?;
            ok(lp
                .call(rhea, "add_liquidity")
                .args_json(json!({"pool_id": pool, "amounts": [(10 * NEAR).to_string(), (10_000 * MEME).to_string()]}))
                .deposit(NearToken::from_millinear(10))
                .gas(Gas::from_tgas(100))
                .transact()
                .await?)?;
            cpools.push(pool);
        }
    }
    Ok((env, pids, cpools))
}

async fn classic_return(
    env: &Env,
    pool: u64,
    tin: &AccountId,
    tout: &AccountId,
    amount: u128,
) -> Result<u128> {
    let v: String = env
        .rhea
        .view("get_return")
        .args_json(
            json!({"pool_id": pool, "token_in": tin, "amount_in": amount.to_string(), "token_out": tout}),
        )
        .await?
        .json()?;
    Ok(v.parse()?)
}

async fn dcl_quote(env: &Env, pid: &str, tin: &AccountId, tout: &AccountId, amount: u128) -> Result<u128> {
    let v: Value = env
        .worker
        .view(env.dcl.id(), "quote")
        .args_json(json!({"pool_ids": [pid], "input_token": tin, "output_token": tout, "input_amount": amount.to_string()}))
        .await?
        .json()?;
    Ok(v["amount"].as_str().unwrap_or("0").parse()?)
}

/// A venue a leg trades on, its pool and the leg's gas.
#[derive(Clone)]
enum Via {
    Classic(u64),
    Dcl(String),
}

/// One layer 1 leg: `amount` of token_in on `via`, at least `min`; its typed body (spec §1.3, amounts 0).
fn leg(env: &Env, via: &Via, tout: &AccountId, tgas: u64, amount: u128, min: u128) -> Value {
    let body = match via {
        Via::Classic(p) => {
            json!({"RheaSwap": {"dex": env.rhea.id(), "hops": [{"pool_id": p, "token_out": tout}],
            "gas": (tgas * TGAS).to_string()}})
        }
        Via::Dcl(p) => {
            json!({"DclSwap": {"dex": env.dcl.id(), "pool_ids": [p], "gas": (tgas * TGAS).to_string()}})
        }
    };
    json!({"leg": body, "from": 0, "to": 0, "input": {"Exact": {"amount": amount.to_string(), "min_out": min.to_string()}}})
}

/// The quote of `amount` of `tin` on `via`.
async fn quote(env: &Env, via: &Via, tin: &AccountId, tout: &AccountId, amount: u128) -> Result<u128> {
    match via {
        Via::Classic(p) => classic_return(env, *p, tin, tout, amount).await,
        Via::Dcl(p) => dcl_quote(env, p, tin, tout, amount).await,
    }
}

/// A one-layer route of `tin` to `tout`: each (venue, amount) leg at 99% of its quote times `scale` (a scale past
/// 100/99 makes the leg unfillable); min_final = the legs' minimums. Returns (the Route op, each leg's min).
async fn route(
    env: &Env,
    tin: &AccountId,
    tout: &AccountId,
    legs: &[(Via, u128, u128)],
    tgas: u64,
) -> Result<(Value, Vec<u128>)> {
    let mut out = vec![];
    let mut mins = vec![];
    for (via, amount, scale) in legs {
        let q = quote(env, via, tin, tout, *amount).await?;
        assert!(q > 0, "no quote on the leg");
        let min = q * 99 / 100 * scale / 100;
        mins.push(min);
        out.push(leg(env, via, tout, tgas, *amount, min));
    }
    let amount: u128 = legs.iter().map(|l| l.1).sum();
    let op = json!({"Route": {"token_in": tin, "amount": amount.to_string(), "token_out": tout,
        "min_final": mins.iter().sum::<u128>().to_string(), "layers": [{"legs": out}]}});
    Ok((op, mins))
}

/// A buy's ops: the NEAR wrapped, MEME's storage (C70-85), the route.
fn buy_ops(env: &Env, amount: u128, op: Value) -> Value {
    json!([{"NearDeposit": {"amount": amount.to_string()}},
        {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}, op])
}

async fn exec(env: &Env, u: &User, ops: Value, id: &str, tgas: u64) -> Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    env.exec_tgas(&u.device, &u.account, ops, id, 60 * NEAR, exp, tgas).await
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

/// The one `settled` event: (used, fee, spend_returned).
fn settled(r: &ExecutionFinalResult) -> (u128, u128, u128) {
    let s = events(r, "settled");
    assert_eq!(s.len(), 1, "{:?} {:?}", r.logs(), r.receipt_failures());
    let n = |k: &str| s[0][k].as_str().unwrap_or_else(|| panic!("{k}: {}", s[0])).parse::<u128>().unwrap();
    (n("used"), n("fee"), n("spend_returned"))
}

fn route_done(r: &ExecutionFinalResult) -> Option<u128> {
    let d = events(r, "route_done");
    assert!(d.len() <= 1, "{:?}", r.logs());
    d.first().map(|d| d["out"].as_str().unwrap().parse().unwrap())
}

/// The execute landed and no receipt of the account failed (a venue's refusal is the venue's).
fn landed(r: &ExecutionFinalResult, ta: &AccountId) {
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    let own: Vec<_> = r.receipt_failures().into_iter().filter(|f| f.executor_id == *ta).collect();
    assert!(own.is_empty(), "a receipt of the account failed: {own:?} {:?}", r.logs());
}

/// Every receipt's block counted from the transaction's (N): (k, executor, burnt TGas, logs).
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

/// S-DEPTH-1: prints every receipt's N+k and returns the settle's (the account's receipt logging `settled`).
async fn s_depth(env: &Env, what: &str, r: &ExecutionFinalResult, ta: &AccountId) -> Result<u64> {
    let d = depth(env, r).await?;
    println!("=== S-DEPTH-1 {what}");
    for (k, ex, g, l) in &d {
        println!("  N+{k:<2} {ex:<34} {g:>6.2} TGas  {}", l.chars().take(110).collect::<String>());
    }
    let s = d.iter().filter(|x| x.1 == ta.as_str() && x.3.contains("\"settled\"")).map(|x| x.0).max();
    let s = s.unwrap_or_else(|| panic!("{what}: no settle"));
    println!("S-DEPTH-1 {what}: settled N+{s} (the two-leg Chain's anchor: N+10)");
    Ok(s)
}

/// Loading a 2.0 MB wasm (WASM_MAX_BYTES), TGas: `cb_gas`'s loading term.
fn load_2mb() -> f64 {
    (35_445_963.0 + 1_089_295.0 * 2_000_000.0) / 1e12
}

/// What a receipt of the account would pay more to load 2.0 MB than the wasm under test.
fn load_gap() -> f64 {
    let path = std::env::var("NT_ACCOUNT_WASM")
        .unwrap_or_else(|_| format!("{}/../out/trading_account.wasm", env!("CARGO_MANIFEST_DIR")));
    let n = std::fs::metadata(path).map(|m| m.len()).expect("the account wasm");
    2_000_000u64.saturating_sub(n) as f64 * 1_089_295.0 / 1e12
}

/// The account's receipts of `r`: (method, attached TGas, burn TGas with loading at 2.0 MB).
async fn own_burns(env: &Env, r: &ExecutionFinalResult, ta: &AccountId) -> Result<Vec<(String, f64, f64)>> {
    let gap = load_gap();
    Ok(pages::receipt_gas(env, r, ta)
        .await?
        .into_iter()
        .filter(|(to, ..)| to == ta.as_str())
        .map(|(_, m, att, burnt)| (m, att, burnt + gap))
        .collect())
}

/// `on_route_settled`'s budget for `legs` legs (chain/route.rs `gas_route_settled_cb`, its constants read from the
/// source): loading at 2.0 MB + BURN_ROUTE_SETTLED + BURN_ROUTE_PER_LEG a leg + CB_MARGIN 2 (lib.rs). Held to the WP5b
/// rule: the burn at 2.0 MB at most half of it (g7_common `g7_budget`).
fn settled_budget(legs: u64) -> f64 {
    load_2mb() + (route_const("BURN_ROUTE_SETTLED") + legs * route_const("BURN_ROUTE_PER_LEG")) as f64 + 2.0
}

fn burn_of(rows: &[(String, f64, f64)], m: &str) -> f64 {
    rows.iter().filter(|r| r.0 == m).map(|r| r.2).fold(f64::NAN, f64::max)
}

/// Prints the account's receipts and asserts on_route_settled's burn at 2.0 MB within half its budget.
fn settled_within(what: &str, rows: &[(String, f64, f64)], legs: u64) {
    for (m, att, b) in rows {
        println!("GF {what}: {m}: {b:.3} TGas at 2.0 MB of {att:.3} attached");
    }
    let b = burn_of(rows, "on_route_settled");
    let budget = settled_budget(legs);
    println!(
        "GF {what}: on_route_settled {b:.3} TGas at 2.0 MB, budget {budget:.3}, half {:.3}",
        budget / 2.0
    );
    assert!(b <= budget / 2.0, "{what}: on_route_settled {b:.3} > half its budget {budget:.3}");
}

/// RS1 + S-DEPTH-1: NEAR -> MEME over Rhea classic and DCL in one layer, then MEME -> NEAR over the same two.
#[tokio::test]
async fn rs1_split_buy_and_sell_to_near() -> Result<()> {
    let (env, dcl, _) = route_env(&[2000], 0).await?;
    let u = env.user("rs1", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let (c, d) = (Via::Classic(env.pool_id), Via::Dcl(dcl[0].clone()));
    // the buy
    let (a1, a2) = (6 * NEAR / 5, 4 * NEAR / 5);
    let (op, mins) =
        route(&env, &wrap, &meme, &[(c.clone(), a1, 100), (d.clone(), a2, 100)], LEG_TGAS).await?;
    let (w0, f0) = (env.ft_balance(&wrap, &ta).await?, env.near_balance(env.fees.id()).await?);
    let r = exec(&env, &u, buy_ops(&env, a1 + a2, op), "rs1b", 300).await?;
    landed(&r, &ta);
    assert_eq!(route_done(&r), Some(mins.iter().sum()), "out = the filled legs' minimums: {:?}", r.logs());
    let (used, fee, back) = settled(&r);
    assert_eq!((used, fee, back), (a1 + a2, fee_of(a1 + a2), 0), "{:?}", r.logs());
    assert!(env.ft_balance(&meme, &ta).await? >= mins.iter().sum(), "MEME delivered");
    assert_eq!(env.ft_balance(&wrap, &ta).await?, w0, "the wrapped NEAR all spent, no wNEAR left");
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee, "the fee arrived");
    let sb = s_depth(&env, "route buy NEAR -> MEME (classic + DCL, one layer)", &r, &ta).await?;
    settled_within("RS1 buy", &own_burns(&env, &r, &ta).await?, 2);
    // the sell to NEAR: native NEAR arrives (each leg unwraps), no wNEAR left
    let m = env.ft_balance(&meme, &ta).await?;
    let (s1, s2) = (m * 6 / 10, m - m * 6 / 10);
    let (op, mins) = route(&env, &meme, &wrap, &[(c, s1, 100), (d, s2, 100)], LEG_TGAS).await?;
    let min_final: u128 = mins.iter().sum();
    let (n0, w0, f0) = (
        env.near_balance(&ta).await?,
        env.ft_balance(&wrap, &ta).await?,
        env.near_balance(env.fees.id()).await?,
    );
    let r = exec(&env, &u, json!([op]), "rs1s", 300).await?;
    landed(&r, &ta);
    assert_eq!(route_done(&r), Some(min_final), "{:?}", r.logs());
    let (used, fee, back) = settled(&r);
    assert_eq!(
        (used, fee, back),
        (m, fee_of(min_final), 0),
        "the sell fee on min_final, all filled: {:?}",
        r.logs()
    );
    assert_eq!(env.ft_balance(&meme, &ta).await?, 0, "all MEME sold");
    assert_eq!(env.ft_balance(&wrap, &ta).await?, w0, "no wNEAR left: the legs paid native NEAR");
    let n1 = env.near_balance(&ta).await?;
    // the account signs (its device key), so its NEAR also paid this transaction's gas: < 0.05 N at 300 TGas
    assert!(
        n1 + NEAR / 20 >= n0 + min_final - fee,
        "native NEAR arrived: {n0} -> {n1}, min_final {min_final}"
    );
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee, "the sell fee arrived");
    let ss = s_depth(&env, "route sell MEME -> NEAR (classic + DCL, unwrapped)", &r, &ta).await?;
    settled_within("RS1 sell", &own_burns(&env, &r, &ta).await?, 2);
    assert!(sb <= 10 && ss <= 10, "one layer settles no deeper than the two-leg Chain: N+{sb} / N+{ss}");
    Ok(())
}

/// RS2: NEAR -> MEME over two DCL pools of the pair (fee 2000 and 400) in one layer.
#[tokio::test]
async fn rs2_dcl_two_paths() -> Result<()> {
    let (env, dcl, _) = route_env(&[2000, 400], 0).await?;
    let u = env.user("rs2", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let (a1, a2) = (NEAR, NEAR / 2);
    let legs = [(Via::Dcl(dcl[0].clone()), a1, 100), (Via::Dcl(dcl[1].clone()), a2, 100)];
    let (op, mins) = route(&env, &wrap, &meme, &legs, LEG_TGAS).await?;
    let w0 = env.ft_balance(&wrap, &ta).await?;
    let r = exec(&env, &u, buy_ops(&env, a1 + a2, op), "rs2", 300).await?;
    landed(&r, &ta);
    assert_eq!(route_done(&r), Some(mins.iter().sum()), "{:?}", r.logs());
    assert_eq!(settled(&r), (a1 + a2, fee_of(a1 + a2), 0), "{:?}", r.logs());
    assert!(env.ft_balance(&meme, &ta).await? >= mins.iter().sum());
    assert_eq!(env.ft_balance(&wrap, &ta).await?, w0, "no wNEAR left");
    s_depth(&env, "route buy over two DCL paths", &r, &ta).await?;
    settled_within("RS2", &own_burns(&env, &r, &ta).await?, 2);
    Ok(())
}

/// §4.2 row 2: every layer 1 leg fails (each minimum past what its pool pays): the wNEAR comes back and is unwrapped
/// (U1, the wrap this execute made), no fee, the spend returned to the day, no route_done.
#[tokio::test]
async fn row2_every_leg_fails() -> Result<()> {
    let (env, dcl, _) = route_env(&[2000], 0).await?;
    let u = env.user("rw2", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let (a1, a2) = (NEAR, NEAR);
    let legs = [(Via::Classic(env.pool_id), a1, 200), (Via::Dcl(dcl[0].clone()), a2, 200)];
    let (op, _) = route(&env, &wrap, &meme, &legs, LEG_TGAS).await?;
    let (n0, w0, f0, d0) = (
        env.near_balance(&ta).await?,
        env.ft_balance(&wrap, &ta).await?,
        env.near_balance(env.fees.id()).await?,
        env.day_spent(&u).await?,
    );
    // with room for U1 (GF-R1 lands at 291; U1_GAS joins only when the prepaid has room): the unwrap runs in the settle
    let r = exec(&env, &u, buy_ops(&env, a1 + a2, op), "rw2", 350).await?;
    landed(&r, &ta);
    assert_eq!(route_done(&r), None, "nothing filled: {:?}", r.logs());
    let (used, fee, back) = settled(&r);
    assert_eq!((used, fee), (0, 0), "{:?}", r.logs());
    assert_eq!(back, a1 + a2 + fee_of(a1 + a2), "the spend and its fee reserve returned: {:?}", r.logs());
    assert_eq!(env.day_spent(&u).await?, d0 + STORAGE, "the day window back, but for MEME's storage deposit");
    assert_eq!(env.ft_balance(&wrap, &ta).await?, w0, "the refunded wNEAR unwrapped: {:?}", r.logs());
    assert_eq!(env.ft_balance(&meme, &ta).await?, 0);
    let n1 = env.near_balance(&ta).await?;
    // back to NEAR, less this transaction's gas and MEME's storage deposit
    assert!(n1 + NEAR / 10 + STORAGE >= n0, "token_in back as NEAR: {n0} -> {n1}");
    assert_eq!(env.near_balance(env.fees.id()).await?, f0, "no fee");
    // without room for U1 (300 TGas: GF-R1's 291 + U1_GAS is past it): the refund is recorded in `uw`, and the
    // permissionless `unwrap_pending` (refused while the account is in flight) unwraps it
    let (op, _) = route(&env, &wrap, &meme, &legs, LEG_TGAS).await?;
    let r = exec(&env, &u, buy_ops(&env, a1 + a2, op), "rw2b", 300).await?;
    landed(&r, &ta);
    assert_eq!(settled(&r).0, 0, "{:?}", r.logs());
    let p = events(&r, "refund_unwrap_pending");
    assert_eq!(p.len(), 1, "{:?}", r.logs());
    assert_eq!(p[0]["amount"], json!((a1 + a2).to_string()), "{}", p[0]);
    let uw: U128 = env.worker.view(&ta, "get_unwrap_pending").await?.json()?;
    assert_eq!(uw.0, a1 + a2);
    assert_eq!(env.ft_balance(&wrap, &ta).await?, w0 + a1 + a2, "the refund held as wNEAR until the unwrap");
    let stranger = sub(&env.root, "stranger", 5 * NEAR).await?;
    ok(stranger.call(&ta, "unwrap_pending").gas(Gas::from_tgas(100)).transact().await?)?;
    let uw: U128 = env.worker.view(&ta, "get_unwrap_pending").await?.json()?;
    assert_eq!((uw.0, env.ft_balance(&wrap, &ta).await?), (0, w0), "unwrapped by anyone, nothing pending");
    Ok(())
}

/// §4.2 row 4: a one-layer route whose DCL leg fails while the classic leg fills. A buy: MEME from the classic leg,
/// the DCL leg's wNEAR back and unwrapped, the fee on the NEAR used. A sell to NEAR: NEAR from the classic leg, the
/// DCL leg's MEME back, the fee on the filled part of min_final (spec §4.1).
#[tokio::test]
async fn row4_one_leg_fails_buy_and_sell() -> Result<()> {
    let (env, dcl, _) = route_env(&[2000], 0).await?;
    let u = env.user("rw4", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let (c, d) = (Via::Classic(env.pool_id), Via::Dcl(dcl[0].clone()));
    let (a1, a2) = (3 * NEAR / 2, NEAR / 2);
    let (op, mins) =
        route(&env, &wrap, &meme, &[(c.clone(), a1, 100), (d.clone(), a2, 200)], LEG_TGAS).await?;
    let (w0, f0) = (env.ft_balance(&wrap, &ta).await?, env.near_balance(env.fees.id()).await?);
    // with room for U1, as row 2
    let r = exec(&env, &u, buy_ops(&env, a1 + a2, op), "rw4b", 350).await?;
    landed(&r, &ta);
    assert_eq!(route_done(&r), Some(mins[0]), "out = the filled leg's minimum: {:?}", r.logs());
    let reserved = fee_of(a1 + a2);
    let fee = mul_div(reserved, a1, a1 + a2);
    assert_eq!(settled(&r), (a1, fee, a2 + reserved - fee), "the fee on the NEAR used: {:?}", r.logs());
    assert_eq!(env.ft_balance(&wrap, &ta).await?, w0, "the failed leg's wNEAR unwrapped: {:?}", r.logs());
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee);
    let m = env.ft_balance(&meme, &ta).await?;
    assert!(m >= mins[0]);
    // the sell: the DCL leg fails again
    let (s1, s2) = (m * 7 / 10, m - m * 7 / 10);
    let (op, mins) = route(&env, &meme, &wrap, &[(c, s1, 100), (d, s2, 200)], LEG_TGAS).await?;
    let min_final: u128 = mins.iter().sum();
    let (n0, w0, f0) = (
        env.near_balance(&ta).await?,
        env.ft_balance(&wrap, &ta).await?,
        env.near_balance(env.fees.id()).await?,
    );
    let r = exec(&env, &u, json!([op]), "rw4s", 300).await?;
    landed(&r, &ta);
    assert_eq!(route_done(&r), Some(mins[0]), "{:?}", r.logs());
    let fee = mul_div(fee_of(min_final), mins[0], min_final);
    let (used, got_fee, _) = settled(&r);
    assert_eq!((used, got_fee), (s1, fee), "the sell fee on the filled part: {:?}", r.logs());
    assert_eq!(env.ft_balance(&meme, &ta).await?, s2, "the failed leg's MEME back");
    assert_eq!(env.ft_balance(&wrap, &ta).await?, w0, "no wNEAR left");
    assert!(
        env.near_balance(&ta).await? + NEAR / 20 >= n0 + mins[0] - fee,
        "native NEAR from the filled leg"
    );
    assert_eq!(env.near_balance(env.fees.id()).await? - f0, fee);
    Ok(())
}

/// §4.2 row 20: below RESERVE at the settle (the owner withdrew while the route ran, the accepted race of
/// v170_builder.rs `below_reserve_skips_and_logs`): the fee is skipped and logged, the trade stands, the fee's reserve
/// goes back to the day. 50 N at 1%: the fee (0.5 N) is past the 0.3 N left above RESERVE.
#[tokio::test]
async fn row20_fee_below_reserve_is_skipped() -> Result<()> {
    let (env, dcl, _) = route_env(&[2000], 0).await?;
    let u = env.user("rw20", 55 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let (a1, a2) = (40 * NEAR, 10 * NEAR);
    let legs = [(Via::Classic(env.pool_id), a1, 100), (Via::Dcl(dcl[0].clone()), a2, 100)];
    let (op, mins) = route(&env, &wrap, &meme, &legs, LEG_TGAS).await?;
    let amount = a1 + a2;
    let f0 = env.near_balance(env.fees.id()).await?;
    let a = env.worker.view_account(&ta).await?;
    let l = a.balance.as_yoctonear() - u128::from(a.storage_usage) * 10_000_000_000_000_000_000;
    let leave = RESERVE + 3 * NEAR / 10;
    let exp = env.now_ns().await? + 60_000_000_000;
    let tx = u
        .device
        .call(&ta, "execute")
        .args_json(json!({"ops": buy_ops(&env, amount, op), "client_order_id": "rw20", "expires_at_ns": exp.to_string(),
            "max_in_yocto": (amount + NEAR).to_string()}))
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    let w = u
        .owner
        .call(&ta, "owner_withdraw")
        .args_json(
            json!({"token": null, "amount": (l - amount - STORAGE - leave).to_string(), "to": u.owner.id()}),
        )
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact_async()
        .await?;
    let (mut r, mut w_done) = (None, None);
    for _ in 0..600 {
        if let std::task::Poll::Ready(x) = tx.status().await? {
            if !events(&x, "settled").is_empty() || x.is_failure() {
                r = Some(x);
            }
        }
        if let std::task::Poll::Ready(x) = w.status().await? {
            w_done = Some(x);
        }
        if r.is_some() && w_done.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let (r, w) = (r.expect("the execute settled"), w_done.expect("the withdraw finished"));
    assert!(w.is_success(), "{:?}", w.failures());
    landed(&r, &ta);
    assert_eq!(route_done(&r), Some(mins.iter().sum()), "the trade stands: {:?}", r.logs());
    let f = events(&r, "fee_skipped");
    assert_eq!(f.len(), 1, "the race reaches the settle: {:?}", r.logs());
    assert_eq!(f[0]["reason"], json!("reserve"), "{}", f[0]);
    assert_eq!(settled(&r), (amount, 0, fee_of(amount)), "{:?}", r.logs());
    assert_eq!(env.near_balance(env.fees.id()).await?, f0, "no fee sent");
    assert!(env.ft_balance(&meme, &ta).await? >= mins.iter().sum());
    Ok(())
}

/// A chain/route.rs constant `pub const <name>: u64 = <n> * TGAS;` (or `= TGAS;`), in TGas, read from the source this
/// suite runs against.
fn route_const(name: &str) -> u64 {
    src_const("chain/route.rs", "pub", name)
}

/// A trading-account constant `<vis> const <name>: u64 = <n> * TGAS;` (or `= TGAS;`) in `file` (under src/), in TGas.
fn src_const(file: &str, vis: &str, name: &str) -> u64 {
    let p = format!("{}/../trading-account/src/{file}", env!("CARGO_MANIFEST_DIR"));
    let src = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let pre = format!("{vis} const {name}: u64 = ");
    let mut hits = src.lines().filter_map(|l| l.strip_prefix(&pre)?.strip_suffix(';'));
    let v = hits.next().unwrap_or_else(|| panic!("no `{pre}...;`"));
    assert!(hits.next().is_none(), "{name} twice");
    match v.strip_suffix(" * TGAS") {
        Some(n) => n.parse().unwrap_or_else(|_| panic!("{name} = {v}")),
        None if v == "TGAS" => 1,
        None => panic!("{name} = {v}: not <n> * TGAS"),
    }
}

/// The smallest attach (TGas) in `lo..=hi` that `execute` accepts for `ops` (not refused E_GAS), found by bisection;
/// each try that lands trades; `full`: each try at a full seen-id table (`ceiling::seen_full`). Returns it with its
/// landed result.
async fn smallest_attach(
    env: &Env,
    u: &User,
    ops: &dyn Fn() -> Value,
    tag: &str,
    (mut lo, mut hi): (u64, u64),
    full: bool,
) -> Result<(u64, ExecutionFinalResult)> {
    let mut best = None;
    let mut i = 0;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        i += 1;
        if full {
            ceiling::seen_full(&env.worker, &u.account).await?;
        }
        let n0 = env.near_balance(&u.account).await? as i128;
        let r = exec(env, u, ops(), &format!("{tag}{i}"), mid).await?;
        let burnt: u128 = r.outcomes().iter().map(|o| o.tokens_burnt.as_yoctonear()).sum();
        println!(
            "SEARCH {tag}{i} at {mid} TGas: {} NEAR delta {} yocto, tokens burnt {burnt}",
            if r.is_success() { "landed" } else { "refused" },
            env.near_balance(&u.account).await? as i128 - n0
        );
        if r.is_success() {
            best = Some((mid, r));
            hi = mid - 1;
        } else {
            let f = format!("{:?}", r.failures());
            assert!(f.contains("E_GAS"), "{tag} at {mid} TGas: refused for another reason: {f}");
            lo = mid + 1;
        }
    }
    Ok(best.unwrap_or_else(|| panic!("{tag}: no attach accepted up to the bound")))
}

/// CTO ruling 3 (26 Nov): the route's execute at 16 legs in one layer (MAX_ROUTE_LEGS), each on its own classic pool.
/// A classic leg fills at 80 TGas and not at 45 (Rhea refunds: its ft_on_transfer runs out under wrap.near's
/// ft_transfer_call reserve), and 16 legs at 80 are past rule 15's 940, so the 16-leg route runs at 45 with every leg
/// refunded (the refund path), and the fill path is measured at 10 legs of 80 (the most that fit 940) and at 2. Each
/// route runs at the smallest attach `check_gas` accepts (found by search), at a full seen-id table (256, its
/// dedupe's max), and lands whole: route_done with every leg filled at 2 and 10, every leg's wNEAR back and unwrapped at
/// 16 (no wNEAR left): rule 15 never lets a route strand its funds on gas (plan §8 risk 3). Measured at 2.0 MB, then
/// asserted:
/// - the execute's own burn past a plain one-swap execute's (env.buy_ops) at the same state: GAS_ROUTE_EXEC(l, 0)
///   (chain/route.rs, read from the source) at least 2x it at 2, 10 and 16 legs (the plan's §3 rule);
/// - on_route_settled: the fill path's per-leg slope 2 x (s10 - s2) / 8 within BURN_ROUTE_PER_LEG, and each burn
///   within half its budget (`gas_route_settled_cb`).
///
/// The rest of the door's max-input fill (g7_common `fill_max`: the order table, listed routes, live in-flight marks)
/// is not applied: the route's own term is a delta over a plain execute at the same state, and GAS_OVERHEAD covers
/// the state's (`wp5b_entry_gas_overhead_at_max_inputs`).
#[tokio::test]
async fn wp5b_entry_route_at_max_inputs() -> Result<()> {
    // C70-42 B5: this row's fill and refund gas are the file's Rhea classic row (ta-chain-gas.json route.fills)
    let p = format!("{}/../ta-chain-gas.json", env!("CARGO_MANIFEST_DIR"));
    let f: Value = serde_json::from_str(&std::fs::read_to_string(&p)?)?;
    let row = &f["1.7.0"]["route"]["fills"]["rhea_classic"];
    assert_eq!((row["fills_at"].as_u64(), row["refunds_at"].as_u64()), (Some(LEG_TGAS), Some(45)), "{row}");
    let (env, _, pools) = route_env(&[], 16).await?;
    let u = env.user("r16", 40 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    // the plain door: one swap execute, at a full seen-id table (`ceiling::seen_full` needs the id the first writes)
    ok(exec(&env, &u, env.buy_ops(NEAR / 10, 1, true), "first", 300).await?)?;
    ceiling::seen_full(&env.worker, &ta).await?;
    let r = exec(&env, &u, env.buy_ops(NEAR / 10, 1, true), "plain", 300).await?;
    landed(&r, &ta);
    let plain = burn_of(&own_burns(&env, &r, &ta).await?, "execute");
    let each = NEAR / 20;
    let mut runs = vec![];
    for (n, g, range) in [(2usize, LEG_TGAS, (150, 500)), (10, LEG_TGAS, (500, 1000)), (16, 45, (500, 1000))]
    {
        let ops = || {
            let legs: Vec<Value> =
                pools[..n].iter().map(|p| leg(&env, &Via::Classic(*p), &meme, g, each, 1)).collect();
            buy_ops(
                &env,
                each * n as u128,
                json!({"Route": {"token_in": wrap, "amount": (each * n as u128).to_string(),
                "token_out": meme, "min_final": n.to_string(), "layers": [{"legs": legs}]}}),
            )
        };
        let (w0, n0, m0) = (
            env.ft_balance(&wrap, &ta).await?,
            env.near_balance(&ta).await?,
            env.ft_balance(&meme, &ta).await?,
        );
        let (att, r) = smallest_attach(&env, &u, &ops, &format!("r{n}-"), range, true).await?;
        if n == 16 {
            // the CTO's hand-back ask (26 Nov): the refund lines and the balances after the 16-leg route
            for l in r
                .logs()
                .iter()
                .filter(|l| l.starts_with("Refund ") || l.contains("unwrap") || l.contains("\"settled\""))
            {
                println!("R16 log: {l}");
            }
            let (w1, n1, m1) = (
                env.ft_balance(&wrap, &ta).await?,
                env.near_balance(&ta).await?,
                env.ft_balance(&meme, &ta).await?,
            );
            let lock: Value =
                env.worker.view(&ta, "get_q_lock").args_json(json!({"q": wrap})).await?.json()?;
            println!(
                "R16 balances, before the search -> after the landed try: wNEAR {w0} -> {w1}, NEAR {n0} -> {n1}, MEME \
                 {m0} -> {m1}; wNEAR lock {lock}"
            );
        }
        let rows = own_burns(&env, &r, &ta).await?;
        for (m, a, b) in &rows {
            println!(
                "GASROUTE {n} legs at {g} TGas, attach {att}: {m}: {b:.3} TGas at 2.0 MB of {a:.3} attached"
            );
        }
        landed(&r, &ta);
        let (used, ..) = settled(&r);
        if n == 16 {
            // one more at the found attach, its balances read around it alone: every leg refunded, the wNEAR
            // unwrapped, nothing pending in `uw`, no route record; the NEAR it costs is its gas. A refused try's unused
            // prepaid comes back blocks after its result, so the balances are read with every earlier refund landed.
            // The seen-id table full again first (B5: a search whose last try lands leaves 256 unexpired ids, and
            // the next execute is refused E_ORDERS_FULL)
            ceiling::seen_full(&env.worker, &ta).await?;
            env.worker.fast_forward(5).await?;
            let (w0, n0, m0) = (
                env.ft_balance(&wrap, &ta).await?,
                env.near_balance(&ta).await?,
                env.ft_balance(&meme, &ta).await?,
            );
            let r = exec(&env, &u, ops(), "r16-at", att).await?;
            landed(&r, &ta);
            env.worker.fast_forward(5).await?;
            let burnt: u128 = r.outcomes().iter().map(|o| o.tokens_burnt.as_yoctonear()).sum();
            let (w1, n1, m1) = (
                env.ft_balance(&wrap, &ta).await?,
                env.near_balance(&ta).await?,
                env.ft_balance(&meme, &ta).await?,
            );
            let uw: U128 = env.worker.view(&ta, "get_unwrap_pending").await?.json()?;
            let routes: Value = env.worker.view(&ta, "get_routes").await?.json()?;
            for l in r
                .logs()
                .iter()
                .filter(|l| l.starts_with("Refund ") || l.contains("unwrap") || l.contains("\"settled\""))
            {
                println!("R16 at {att} log: {l}");
            }
            println!(
                "R16 at {att}: wNEAR {w0} -> {w1}, NEAR {n0} -> {n1} (delta {}; tokens burnt {burnt}), MEME {m0} -> {m1}, \
                 uw {}, routes {routes}",
                n1 as i128 - n0 as i128,
                uw.0
            );
            assert_eq!((settled(&r).0, w1, m1, uw.0), (0, w0, m0, 0), "16 legs: all back, nothing pending");
            assert_eq!(routes, json!([]), "no route record");
            // gas only (its burn plus the protocol's refund rules): never the 0.8 N wrapped and refunded
            assert!(
                n0 < n1 + NEAR / 20,
                "the NEAR the route cost {n0} -> {n1} is past its gas (burnt {burnt})"
            );
        }
        if n == 16 {
            assert_eq!(
                (route_done(&r), used),
                (None, 0),
                "16 legs at 45 TGas: every leg refunded: {:?}",
                r.logs()
            );
        } else {
            assert!(route_done(&r).is_some(), "{n} legs at {att} TGas: {:?}", r.logs());
            assert_eq!(used, each * n as u128, "{n} legs: every leg filled at {att} TGas: {:?}", r.logs());
        }
        assert_eq!(env.ft_balance(&wrap, &ta).await?, w0, "{n} legs: no wNEAR left");
        println!("GF {n} legs at {g} TGas: smallest attach accepted {att} TGas, landed whole (used {used})");
        runs.push((n as u64, burn_of(&rows, "execute"), burn_of(&rows, "on_route_settled")));
    }
    let exec_per = route_const("ROUTE_EXEC_PER_LEG");
    let (base, per) = (route_const("BURN_ROUTE_SETTLED"), route_const("BURN_ROUTE_PER_LEG"));
    let budget = |n: u64| load_2mb() + (base + n * per) as f64 + 2.0;
    let (s2, s10) = (runs[0].2, runs[1].2);
    let sslope = 2.0 * (s10 - s2) / 8.0;
    println!("GASROUTE plain one-swap execute {plain:.3} TGas at 2.0 MB");
    for (n, x, st) in &runs {
        println!(
            "GASROUTE {n} legs: execute {x:.3} (2x past the plain {:.3}, a leg {:.3}; GAS_ROUTE_EXEC {}), \
             on_route_settled {st:.3} (budget {:.3}, half {:.3})",
            2.0 * (x - plain),
            2.0 * (x - plain) / *n as f64,
            n * exec_per,
            budget(*n),
            budget(*n) / 2.0
        );
    }
    println!("GASROUTE on_route_settled fill path 2x slope {sslope:.3} a leg (BURN_ROUTE_PER_LEG {per})");
    for (n, x, st) in &runs {
        let need = 2.0 * (x - plain);
        assert!(
            (n * exec_per) as f64 >= need,
            "GAS_ROUTE_EXEC({n}, 0) {} < 2x the execute past the plain {need:.3}",
            n * exec_per
        );
        assert!(
            *st <= budget(*n) / 2.0,
            "on_route_settled at {n} legs {st:.3} > half its budget {:.3}",
            budget(*n)
        );
    }
    assert!(sslope <= per as f64, "on_route_settled 2x slope {sslope:.3} > BURN_ROUTE_PER_LEG {per}");
    // one rule, pinned both ways as GAS_OVERHEAD's is: ROUTE_EXEC_PER_LEG = ceil(the worst 2x per-leg burn)
    let rule = runs.iter().map(|(n, x, _)| 2.0 * (x - plain) / *n as f64).fold(0.0, f64::max).ceil() as u64;
    assert_eq!(exec_per, rule, "ROUTE_EXEC_PER_LEG {exec_per} is not its rule's {rule}");
    Ok(())
}

/// GF-R1 (classic + DCL) and GF-R2 (two DCL paths): the smallest attach `execute` accepts, found by search, and the
/// route at it lands whole (route_done, both legs filled); each receipt's burn printed.
#[tokio::test]
async fn gf_r1_r2_smallest_attach_lands() -> Result<()> {
    let (env, dcl, _) = route_env(&[2000, 400], 0).await?;
    let u = env.user("gf", 20 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let a = NEAR / 20;
    for (row, legs) in [
        ("GF-R1", [Via::Classic(env.pool_id), Via::Dcl(dcl[0].clone())]),
        ("GF-R2", [Via::Dcl(dcl[0].clone()), Via::Dcl(dcl[1].clone())]),
    ] {
        let ops = || {
            let l: Vec<Value> = legs.iter().map(|v| leg(&env, v, &meme, LEG_TGAS, a, 1)).collect();
            buy_ops(
                &env,
                2 * a,
                json!({"Route": {"token_in": wrap, "amount": (2 * a).to_string(), "token_out": meme,
                "min_final": "2", "layers": [{"legs": l}]}}),
            )
        };
        let (att, r) = smallest_attach(&env, &u, &ops, row, (150, 400), false).await?;
        landed(&r, &ta);
        assert!(route_done(&r).is_some(), "{row} at {att} TGas: {:?}", r.logs());
        assert_eq!(settled(&r).0, 2 * a, "{row}: both legs filled at {att} TGas: {:?}", r.logs());
        println!(
            "{row}: smallest attach accepted {att} TGas (spec §5.4 estimate ~220, plan §3 271), landed whole"
        );
        settled_within(row, &own_burns(&env, &r, &ta).await?, 2);
    }
    Ok(())
}

/// on_refund_unwrapped (U1's report, unwrap.rs `GAS_U1_CB` = cb_gas(BURN_U1_CB + CB_MARGIN)) at its worst state, a full
/// seen-id table (256, the dedupe's max; its STATE read grows with it) and loading at 2.0 MB, held to the WP5b rule
/// (the burn at most half the budget), on both paths a refund takes into it: a one-swap buy the venue refuses and a
/// route buy whose legs all fail (each at an attach with room for U1, so the unwrap runs in the settle), and the
/// permissionless `unwrap_pending`'s unwrap. BURN_U1_CB is read from the source; on_unwrap_pending's own part is printed
/// against its budget (cb_gas(BURN_UNWRAP_PENDING_CB + CB_MARGIN)).
#[tokio::test]
async fn u1_report_at_full_seen_ids() -> Result<()> {
    let (env, dcl, _) = route_env(&[2000], 0).await?;
    let u = env.user("u1w", 20 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    ok(exec(&env, &u, env.buy_ops(NEAR / 10, 1, true), "first", 300).await?)?;
    let report = |rows: &[(String, f64, f64)]| burn_of(rows, "on_refund_unwrapped");
    let mut seen = vec![];
    // a one-swap buy the venue refuses (its minimum past the pool): the wNEAR comes back, U1 unwraps it
    ceiling::seen_full(&env.worker, &ta).await?;
    let r = exec(&env, &u, env.buy_ops(NEAR, 10_000_000 * MEME, true), "u1s", 350).await?;
    landed(&r, &ta);
    assert_eq!(events(&r, "refund_unwrapped").len(), 1, "{:?}", r.logs());
    seen.push(("one-swap buy refused", report(&own_burns(&env, &r, &ta).await?)));
    // a route buy whose legs all fail
    let legs = [(Via::Classic(env.pool_id), NEAR, 200), (Via::Dcl(dcl[0].clone()), NEAR, 200)];
    let (op, _) = route(&env, &wrap, &meme, &legs, LEG_TGAS).await?;
    ceiling::seen_full(&env.worker, &ta).await?;
    let r = exec(&env, &u, buy_ops(&env, 2 * NEAR, op), "u1r", 350).await?;
    landed(&r, &ta);
    assert_eq!(events(&r, "refund_unwrapped").len(), 1, "{:?}", r.logs());
    seen.push(("route buy, every leg failed", report(&own_burns(&env, &r, &ta).await?)));
    // no room: into `uw`, then anyone's unwrap_pending
    let (op, _) = route(&env, &wrap, &meme, &legs, LEG_TGAS).await?;
    // (a full table refuses a new id, E_ORDERS_FULL: `seen_full` leaves one expired slot each time)
    ceiling::seen_full(&env.worker, &ta).await?;
    let r = exec(&env, &u, buy_ops(&env, 2 * NEAR, op), "u1p", 300).await?;
    landed(&r, &ta);
    assert_eq!(events(&r, "refund_unwrap_pending").len(), 1, "{:?}", r.logs());
    let stranger = sub(&env.root, "stranger", 5 * NEAR).await?;
    ceiling::seen_full(&env.worker, &ta).await?;
    let r = stranger.call(&ta, "unwrap_pending").gas(Gas::from_tgas(100)).transact().await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let gap = load_gap();
    let rows: Vec<(String, f64)> = pages::receipt_gas(&env, &r, stranger.id())
        .await?
        .into_iter()
        .filter(|(to, ..)| to == ta.as_str())
        .map(|(_, m, _, b)| (m, b + gap))
        .collect();
    let of = |m: &str| rows.iter().filter(|r| r.0 == m).map(|r| r.1).fold(f64::NAN, f64::max);
    seen.push(("unwrap_pending's unwrap", of("on_refund_unwrapped")));
    let b = src_const("unwrap.rs", "pub(crate)", "BURN_U1_CB");
    let budget = load_2mb() + (b + 2) as f64;
    let bp = src_const("unwrap.rs", "pub(crate)", "BURN_UNWRAP_PENDING_CB");
    let pbudget = load_2mb() + (bp + 2) as f64;
    println!(
        "U1 on_unwrap_pending at 2.0 MB, a full seen-id table: {:.3} TGas of its own budget {pbudget:.3} (half {:.3}; \
         BURN_UNWRAP_PENDING_CB {bp})",
        of("on_unwrap_pending"),
        pbudget / 2.0
    );
    let worst = seen.iter().map(|x| x.1).fold(f64::MIN, f64::max);
    for (what, x) in &seen {
        println!("U1 on_refund_unwrapped ({what}) at 2.0 MB, a full seen-id table: {x:.3} TGas");
    }
    let rule = (2.0 * worst - load_2mb() - 2.0).ceil() as u64;
    println!(
        "U1 on_refund_unwrapped worst {worst:.3} TGas; budget GAS_U1_CB {budget:.3} (BURN_U1_CB {b}), half {:.3}; the \
         2x rule's BURN_U1_CB: {rule}",
        budget / 2.0
    );
    assert!(
        worst <= budget / 2.0,
        "on_refund_unwrapped {worst:.3} > half its budget {budget:.3} (BURN_U1_CB {b})"
    );
    assert_eq!(b, rule, "BURN_U1_CB {b} is not its rule's {rule}");
    Ok(())
}

// ======================= Slices C & D: route orders, UpdateOrder, tax gate, AdapterSwap, RS36 =======================

fn cosig_route_msg(account: &str, order_id: u64, rev: u64, h: u64, f: &Value) -> Vec<u8> {
    let mut b = vec![];
    let s = |b: &mut Vec<u8>, x: &str| {
        b.extend((x.len() as u32).to_le_bytes());
        b.extend(x.as_bytes());
    };
    let u = |x: &Value| x.as_str().unwrap().parse::<u128>().unwrap();
    let rb = &f["route"];
    s(&mut b, "nttrade-fireterms-route-v1");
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
        for hop in hops {
            s(&mut b, hop["venue"].as_str().unwrap());
            s(&mut b, hop["pool"].as_str().unwrap());
        }
    }
    let layers = rb["layers"].as_array().unwrap();
    b.extend((layers.len() as u32).to_le_bytes());
    for layer in layers {
        let legs = layer.as_array().unwrap();
        b.extend((legs.len() as u32).to_le_bytes());
        for lg in legs {
            b.push(lg["from"].as_u64().unwrap() as u8);
            b.push(lg["to"].as_u64().unwrap() as u8);
            b.extend(u(&lg["input"]).to_le_bytes());
            b.extend(u(&lg["out"]).to_le_bytes());
            b.extend(u(&lg["per"]).to_le_bytes());
            let hops = lg["hops"].as_array().unwrap();
            b.extend((hops.len() as u32).to_le_bytes());
            for hop in hops {
                s(&mut b, hop["venue"].as_str().unwrap());
                s(&mut b, hop["pool"].as_str().unwrap());
            }
        }
    }
    let mids = rb["mids"].as_array().unwrap();
    b.extend((mids.len() as u32).to_le_bytes());
    for layer_mids in mids {
        let ms = layer_mids.as_array().unwrap();
        b.extend((ms.len() as u32).to_le_bytes());
        for m in ms {
            b.extend(u(&m["min_mid"]).to_le_bytes());
            b.extend(u(&m["max_mid"]).to_le_bytes());
        }
    }
    match f.get("step") {
        Some(Value::Number(n)) => b.extend([1, 0, n.as_u64().unwrap() as u8]),
        Some(Value::String(_)) => b.extend([1, 1]),
        _ => b.push(0),
    }
    match f.get("width_bps").and_then(|w| w.as_u64()) {
        Some(w) => {
            b.push(1);
            b.extend((w as u32).to_le_bytes());
        }
        None => b.push(0),
    }
    b
}

fn sd_path(tokens: &[(&AccountId, u128)]) -> Value {
    let mut v: Vec<(String, u128)> = tokens.iter().map(|(t, a)| (t.to_string(), *a)).collect();
    v.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Value::Array(
        v.into_iter()
            .map(|(t, a)| json!({"amount_in": a.to_string(), "hops": [{"venue": "storage_deposit", "pool": t}]}))
            .collect(),
    )
}

fn cosig_route(sk: &SigningKey, ta: &AccountId, order_id: u64, rev: u64, h: u64, f: Value) -> Value {
    let sig = sk.sign(&cosig_route_msg(ta.as_str(), order_id, rev, h, &f)).to_bytes();
    json!({
        "h": h,
        "fields": f,
        "sigs": [{"key_index": 16, "sig": base64::engine::general_purpose::STANDARD.encode(sig)}]
    })
}

async fn setup_mock_ft(root: &Account, name: &str) -> Result<Contract> {
    let c = sub(root, name, 20 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(c.call("new").transact().await?)?;
    Ok(c)
}

async fn setup_mock_venue(env: &Env, name: &str, tokens: &[&Contract]) -> Result<Contract> {
    let v = sub(&env.root, name, 30 * NEAR).await?.deploy(&out("mock_venue")).await?.into_result()?;
    ok(v.call("new").transact().await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": v.id()}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    for t in tokens {
        ok(t.call("mint").args_json(json!({"account_id": v.id(), "amount": "0"})).transact().await?)?;
    }
    ok(env.meme.call("mint").args_json(json!({"account_id": v.id(), "amount": "0"})).transact().await?)?;
    Ok(v)
}

async fn venue_pays(v: &Contract, out: &Contract, pay: u128, unused: u128) -> Result<()> {
    ok(out.call("mint").args_json(json!({"account_id": v.id(), "amount": pay.to_string()})).transact().await?)?;
    ok(v.call("set")
        .args_json(json!({
            "mode": "transfer", "out": out.id(), "pay": pay.to_string(),
            "unused": unused.to_string(), "refund": "0", "blocks": "0"
        }))
        .transact()
        .await?)
}

fn sha256_hex_s(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    let mut out = String::with_capacity(64);
    for b in d {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[tokio::test]
async fn cd_route_order_place_update_view_cancel() -> Result<()> {
    let env = Env::new_with_dexes(
        account_wasm(),
        None,
        vec![
            json!({"id": "mv1.test.near", "kind": "RheaClassic"}),
            json!({"id": "mv2.test.near", "kind": "RheaClassic"}),
        ],
    )
    .await?;
    let m1 = setup_mock_ft(&env.root, "cdm1").await?;
    let u = env.user("cdu1", 30 * NEAR, (20 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let exp = env.now_ns().await? + 3_600 * 1_000_000_000;
    let route_spec = json!({
        "mids": [[{"token": m1.id(), "min_mid": "100", "max_mid": "300"}], []],
        "edges": [
            {"layer": 0, "from": 0, "to": 1, "venues": ["mv1.test.near"], "rate": {"out": "1", "per": "10"}},
            {"layer": 1, "from": 1, "to": 0, "venues": ["mv2.test.near"], "rate": {"out": "1", "per": "2"}}
        ]
    });

    // via + route mutually exclusive
    let both = u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(), "token_out": env.meme.id(),
            "amount_in": "1000", "min_out": "50", "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(), "dexes": ["mv1.test.near", "mv2.test.near"],
            "via": {"q": m1.id(), "leg1_dex": "mv1.test.near", "leg2_dex": "mv2.test.near", "min_mid": "100", "max_mid": "300"},
            "route": route_spec
        }))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?;
    fails_with(&both, "E_BAD_ORDER");

    // Place Route order cleanly
    let placed = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(), "token_out": env.meme.id(),
            "amount_in": "1000", "min_out": "50", "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(), "dexes": ["mv1.test.near", "mv2.test.near"],
            "route": route_spec
        }))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let id: u64 = placed.json::<String>()?.parse()?;
    let ov: Value = env.worker.view(&ta, "get_order").args_json(json!({"order_id": id.to_string()})).await?.json()?;
    assert!(ov.get("route").is_some_and(|r| !r.is_null()), "get_order carries route: {ov}");
    assert!(ov.get("via").is_none());
    let gor: Option<Value> =
        env.worker.view(&ta, "get_order_route").args_json(json!({"order_id": id.to_string()})).await?.json()?;
    assert!(gor.is_some(), "get_order_route must return Some");
    let list: Vec<Value> = env.worker.view(&ta, "get_orders").await?.json()?;
    let id_s = id.to_string();
    assert!(list.iter().any(|x| x["id"].as_str() == Some(&id_s) && x.get("route").is_some()));

    // Plain dexes update refused on Route order; route_mids + route_edges update ro, dexes union, and revision
    let bad_upd = env
        .exec(
            &u.device,
            &ta,
            json!([{"UpdateOrder": {"order_id": id.to_string(), "amount_in": "1000", "dexes": ["mv1.test.near"]}}]),
            "badupd",
            0,
        )
        .await?;
    fails_with(&bad_upd, "E_BAD_ORDER");

    ok(env
        .exec(
            &u.device,
            &ta,
            json!([{
                "UpdateOrder": {
                    "order_id": id.to_string(),
                    "amount_in": "1000",
                    "min_out": "60",
                    "route_mids": [[{"min_mid": "120", "max_mid": "350"}], []],
                    "route_edges": [
                        {"layer": 0, "from": 0, "to": 1, "venues": ["mv1.test.near", env.rhea.id()], "rate": {"out": "1", "per": "10"}},
                        {"layer": 1, "from": 1, "to": 0, "venues": ["mv2.test.near", env.dcl.id()], "rate": {"out": "3", "per": "4"}}
                    ]
                }
            }]),
            "upd1",
            0,
        )
        .await?)?;
    // Wildcard `["*"]` on edge 0 works when union != singleton overlap; forced same-DEX refused `E_CHAIN_SAME_DEX`
    ok(env
        .exec(
            &u.device,
            &ta,
            json!([{
                "UpdateOrder": {
                    "order_id": id.to_string(),
                    "amount_in": "1000",
                    "route_edges": [
                        {"layer": 0, "from": 0, "to": 1, "venues": ["*"], "rate": {"out": "1", "per": "10"}},
                        {"layer": 1, "from": 1, "to": 0, "venues": ["mv2.test.near"], "rate": {"out": "3", "per": "4"}}
                    ]
                }
            }]),
            "updwc2",
            0,
        )
        .await?)?;
    let same_dex = env
        .exec(
            &u.device,
            &ta,
            json!([{
                "UpdateOrder": {
                    "order_id": id.to_string(),
                    "amount_in": "1000",
                    "route_edges": [
                        {"layer": 0, "from": 0, "to": 1, "venues": ["mv2.test.near"], "rate": {"out": "1", "per": "10"}},
                        {"layer": 1, "from": 1, "to": 0, "venues": ["mv2.test.near"], "rate": {"out": "3", "per": "4"}}
                    ]
                }
            }]),
            "updwc",
            0,
        )
        .await?;
    fails_with(&same_dex, "E_CHAIN_SAME_DEX");
    let ov2: Value = env.worker.view(&ta, "get_order").args_json(json!({"order_id": id.to_string()})).await?.json()?;
    assert_eq!(ov2["revision"], json!("2"));
    assert_eq!(ov2["min_out"], json!("60"));
    assert_eq!(ov2["route"]["mids"][0][0]["min_mid"], json!("120"));
    let gor2: Value = env
        .worker
        .view(&ta, "get_order_route")
        .args_json(json!({"order_id": id.to_string()}))
        .await?
        .json::<Option<Value>>()?
        .unwrap();
    assert_eq!(gor2["edges"][1]["rate"], json!({"out": "3", "per": "4"}));
    assert!(ov2["dexes"].as_array().unwrap().len() >= 2, "wildcard expanded dexes union: {ov2}");

    // F_ROUTE_ORDERS off restriction (bit 7) blocks new route placement, owner override restores it
    let stranger = sub(&env.root, "cdstr", 5 * NEAR).await?;
    pages::publish(
        &env.worker,
        env.factory.as_account(),
        2,
        &pages::pages_of(&json!({}), 1),
        &json!([{"at": "2", "features": {"bit": 7, "on": false}}]),
        &[],
    )
    .await?;
    ok(stranger.call(&ta, "sync_platform_config").gas(Gas::from_tgas(150)).transact().await?)?;
    let off_place = u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(), "token_out": env.meme.id(),
            "amount_in": "1000", "min_out": "50", "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(), "dexes": ["mv1.test.near"],
            "route": route_spec
        }))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?;
    fails_with(&off_place, "E_FEATURE_OFF:ROUTE_ORDERS");
    ok(u.owner
        .call(&ta, "owner_feature_override")
        .args_json(json!({"bit": 7, "state": "Enabled", "seq": "2"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;

    // Cancel removes ro & clears get_order_route & rx
    ok(u.device
        .call(&ta, "cancel_order")
        .args_json(json!({"order_id": id.to_string()}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let gor3: Option<Value> =
        env.worker.view(&ta, "get_order_route").args_json(json!({"order_id": id.to_string()})).await?.json()?;
    assert!(gor3.is_none());
    let st = env.worker.view_state(&ta).await?;
    assert!(!st.keys().any(|k| k == b"rc" || k.starts_with(b"ro")), "rc & ro cleaned up");
    Ok(())
}

#[tokio::test]
async fn rs36_cd_route_order_cosigned_reduce_rebase_and_t2t() -> Result<()> {
    let names = ["ra1", "ra2", "rb1", "rb2"];
    let extra = names.iter().map(|n| json!({"id": format!("{n}.test.near"), "kind": "RheaClassic"})).collect();
    let env = Env::new_with_dexes(account_wasm(), None, extra).await?;
    let m1 = setup_mock_ft(&env.root, "rm1").await?;
    let m2 = setup_mock_ft(&env.root, "rm2").await?;
    let q_t2t = setup_mock_ft(&env.root, "rqt2t").await?;
    let ra1 = setup_mock_venue(&env, "ra1", &[&m1, &m2, &q_t2t]).await?;
    let ra2 = setup_mock_venue(&env, "ra2", &[&m1, &m2, &q_t2t]).await?;
    let rb1 = setup_mock_venue(&env, "rb1", &[&m1, &m2, &q_t2t]).await?;
    let rb2 = setup_mock_venue(&env, "rb2", &[&m1, &m2, &q_t2t]).await?;

    let u = env.user("rs36u", 40 * NEAR, (20 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let builder_acc = sub(&env.root, "rs36bld", 5 * NEAR).await?;

    // Set automation key + approve builder + install cosign key via Factory overlay sync
    let auto_sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": auto_sk.public_key(), "allowance": (10 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(ta.clone(), auto_sk, &env.worker);
    ok(u.owner
        .call(&ta, "owner_approve_builder")
        .args_json(json!({"builder": builder_acc.id(), "max_fee": 500}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let cs_sk = SigningKey::from_bytes(&[77; 32]);
    let cs_pk = format!("ed25519:{}", bs58::encode(cs_sk.verifying_key().to_bytes()).into_string());
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": {"cosign": json!({"relayer": {"keys": [{"idx": 16, "key": cs_pk}], "k": 1, "on": true}, "max_age": 30}).to_string()}}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    ok(env.root.call(&ta, "sync_platform_config").deposit(NearToken::from_near(1)).gas(Gas::from_tgas(300)).transact().await?)?;

    // Pre-register m1, m2, q_t2t, MEME on ta + mint balances for swaps & t2t
    for t in [&m1, &m2, &q_t2t, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": &ta, "amount": (1_000_000 * MEME).to_string()})).transact().await?)?;
    }
    u.owner.transfer_near(&ta, NearToken::from_near(10)).await?.into_result()?;

    let exp = env.now_ns().await? + 3_600 * 1_000_000_000;
    let route_2m = json!({
        "mids": [
            [{"token": m1.id(), "min_mid": "200", "max_mid": "300"}, {"token": m2.id(), "min_mid": "200", "max_mid": "300"}],
            []
        ],
        "edges": [
            {"layer": 0, "from": 0, "to": 1, "venues": [ra1.id()], "rate": {"out": "2", "per": "5"}},
            {"layer": 0, "from": 0, "to": 2, "venues": [ra2.id()], "rate": {"out": "2", "per": "5"}},
            {"layer": 1, "from": 1, "to": 0, "venues": [rb1.id()], "rate": {"out": "1", "per": "2"}},
            {"layer": 1, "from": 2, "to": 0, "venues": [rb2.id()], "rate": {"out": "1", "per": "2"}}
        ]
    });

    // RS36 (part 1): 2-middle co-signed route order fire + every field tampering refused + builder fee
    let o1: u64 = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(), "token_out": env.meme.id(),
            "amount_in": "1000", "min_out": "200", "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(), "dexes": [ra1.id(), ra2.id(), rb1.id(), rb2.id()],
            "route": route_2m,
            "builder": {"b": builder_acc.id(), "f": 200}
        }))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?
        .json::<String>()?
        .parse()?;

    venue_pays(&ra1, &m1, 250, 0).await?;
    venue_pays(&ra2, &m2, 250, 0).await?;
    venue_pays(&rb1, &env.meme, 150, 0).await?;
    venue_pays(&rb2, &env.meme, 150, 0).await?;

    let ops1 = json!([
        {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": m1.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": m2.id(), "amount": STORAGE.to_string()}},
        {"NearDeposit": {"amount": "1000"}},
        {"Route": {
            "token_in": env.wrap.id(), "amount": "1000", "token_out": env.meme.id(), "min_final": "200",
            "layers": [
                {
                    "legs": [
                        {"leg": {"RheaSwap": {"dex": ra1.id(), "hops": [{"pool_id": 1, "token_out": m1.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 0, "to": 1, "input": {"Exact": {"amount": "500", "min_out": "200"}}},
                        {"leg": {"RheaSwap": {"dex": ra2.id(), "hops": [{"pool_id": 2, "token_out": m2.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 0, "to": 2, "input": {"Exact": {"amount": "500", "min_out": "200"}}}
                    ],
                    "mids": [
                        {"token": m1.id(), "min_mid": "200", "max_mid": "300"},
                        {"token": m2.id(), "min_mid": "200", "max_mid": "300"}
                    ]
                },
                {
                    "legs": [
                        {"leg": {"RheaSwap": {"dex": rb1.id(), "hops": [{"pool_id": 3, "token_out": env.meme.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 1, "to": 0, "input": {"Share": {"bps": 10000, "rate": {"out": "1", "per": "2"}}}},
                        {"leg": {"RheaSwap": {"dex": rb2.id(), "hops": [{"pool_id": 4, "token_out": env.meme.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 2, "to": 0, "input": {"Share": {"bps": 10000, "rate": {"out": "1", "per": "2"}}}}
                    ],
                    "mids": []
                }
            ]
        }}
    ]);

    fails_with(
        &auto
            .call(&ta, "execute_order")
            .args_json(json!({"order_id": o1.to_string(), "ops": ops1, "revision": "0"}))
            .gas(Gas::from_tgas(650))
            .transact()
            .await?,
        "E_COSIG_MISSING",
    );

    let good_fields = json!({
        "nonce": 0,
        "min_out_final": "200",
        "path": sd_path(&[(env.meme.id(), STORAGE), (m1.id(), STORAGE), (m2.id(), STORAGE)]),
        "route": {
            "layers": [
                [
                    {"from": 0, "to": 1, "input": "500", "out": "200", "per": "0", "hops": [{"venue": ra1.id(), "pool": "1"}]},
                    {"from": 0, "to": 2, "input": "500", "out": "200", "per": "0", "hops": [{"venue": ra2.id(), "pool": "2"}]}
                ],
                [
                    {"from": 1, "to": 0, "input": "10000", "out": "1", "per": "2", "hops": [{"venue": rb1.id(), "pool": "3"}]},
                    {"from": 2, "to": 0, "input": "10000", "out": "1", "per": "2", "hops": [{"venue": rb2.id(), "pool": "4"}]}
                ]
            ],
            "mids": [
                [{"min_mid": "200", "max_mid": "300"}, {"min_mid": "200", "max_mid": "300"}],
                []
            ]
        }
    });
    let h = env.worker.view_block().await?.height();
    for mut bad in [
        { let mut x = good_fields.clone(); x["route"]["layers"][0][0]["from"] = json!(9); x },
        { let mut x = good_fields.clone(); x["route"]["layers"][0][0]["to"] = json!(2); x },
        { let mut x = good_fields.clone(); x["route"]["layers"][0][0]["input"] = json!("501"); x },
        { let mut x = good_fields.clone(); x["route"]["layers"][0][0]["out"] = json!("101"); x },
        { let mut x = good_fields.clone(); x["route"]["layers"][1][0]["per"] = json!("3"); x },
        { let mut x = good_fields.clone(); x["route"]["layers"][1][0]["hops"][0]["pool"] = json!("99"); x },
        { let mut x = good_fields.clone(); x["route"]["mids"][0][0]["min_mid"] = json!("99"); x },
        { let mut x = good_fields.clone(); x["min_out_final"] = json!("201"); x },
        { let mut x = good_fields.clone(); x["path"] = json!([]); x },
    ] {
        let _ = &mut bad;
        fails_with(
            &auto
                .call(&ta, "execute_order")
                .args_json(json!({"order_id": o1.to_string(), "ops": ops1, "revision": "0", "cosig": cosig_route(&cs_sk, &ta, o1, 0, h, bad)}))
                .gas(Gas::from_tgas(650))
                .transact()
                .await?,
            "E_COSIG_MISMATCH",
        );
    }

    let r1 = okr(auto
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": o1.to_string(), "ops": ops1, "revision": "0", "cosig": cosig_route(&cs_sk, &ta, o1, 0, h, good_fields.clone())}))
        .gas(Gas::from_tgas(650))
        .transact()
        .await?)?;
    landed(&r1, &ta);
    assert!(route_done(&r1).is_some(), "{:?}", r1.logs());
    assert!(!events(&r1, "order_filled").is_empty(), "{:?}", r1.logs());
    assert!(!events(&r1, "settled").is_empty(), "{:?}", r1.logs());
    assert!(env.worker.view(&ta, "get_order_route").args_json(json!({"order_id": o1.to_string()})).await?.json::<Option<Value>>()?.is_none());

    // Part 2: Partial fill reduces Route order & scales RouteClass bounds (`order_reduced`)
    let o_red_amt = NEAR / 4; // 0.25 NEAR; unused 0.125 NEAR leaves remainder > dust floor (~0.048 NEAR)
    let o_red_half = o_red_amt / 2;
    let o_red: u64 = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(), "token_out": env.meme.id(),
            "amount_in": o_red_amt.to_string(), "min_out": "100", "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(), "dexes": [ra1.id(), rb1.id()],
            "route": {
                "mids": [[{"token": m1.id(), "min_mid": "200", "max_mid": "400"}], []],
                "edges": [
                    {"layer": 0, "from": 0, "to": 1, "venues": [ra1.id()], "rate": {"out": "200", "per": o_red_amt.to_string()}},
                    {"layer": 1, "from": 1, "to": 0, "venues": [rb1.id()], "rate": {"out": "1", "per": "2"}}
                ]
            }
        }))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?
        .json::<String>()?
        .parse()?;
    // ra1 refunds half -> used = o_red_half and delivers 100 m1 (= ceil(200 * 0.5)); rb1 fills m1 -> meme
    venue_pays(&ra1, &m1, 100, o_red_half).await?;
    venue_pays(&rb1, &env.meme, 100, 0).await?;
    let ops_red = json!([
        {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": m1.id(), "amount": STORAGE.to_string()}},
        {"NearDeposit": {"amount": o_red_amt.to_string()}},
        {"Route": {
            "token_in": env.wrap.id(), "amount": o_red_amt.to_string(), "token_out": env.meme.id(), "min_final": "100",
            "layers": [
                {"legs": [{"leg": {"RheaSwap": {"dex": ra1.id(), "hops": [{"pool_id": 1, "token_out": m1.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 0, "to": 1, "input": {"Exact": {"amount": o_red_amt.to_string(), "min_out": "200"}}}],
                 "mids": [{"token": m1.id(), "min_mid": "200", "max_mid": "400"}]},
                {"legs": [{"leg": {"RheaSwap": {"dex": rb1.id(), "hops": [{"pool_id": 3, "token_out": env.meme.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 1, "to": 0, "input": {"Share": {"bps": 10000, "rate": {"out": "1", "per": "2"}}}}],
                 "mids": []}
            ]
        }}
    ]);
    let f_red = json!({
        "nonce": 0, "min_out_final": "100", "path": sd_path(&[(env.meme.id(), STORAGE), (m1.id(), STORAGE)]),
        "route": {
            "layers": [
                [{"from": 0, "to": 1, "input": o_red_amt.to_string(), "out": "200", "per": "0", "hops": [{"venue": ra1.id(), "pool": "1"}]}],
                [{"from": 1, "to": 0, "input": "10000", "out": "1", "per": "2", "hops": [{"venue": rb1.id(), "pool": "3"}]}]
            ],
            "mids": [[{"min_mid": "200", "max_mid": "400"}], []]
        }
    });
    let h = env.worker.view_block().await?.height();
    let r_red = okr(auto
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": o_red.to_string(), "ops": ops_red, "revision": "0", "cosig": cosig_route(&cs_sk, &ta, o_red, 0, h, f_red)}))
        .gas(Gas::from_tgas(650))
        .transact()
        .await?)?;
    landed(&r_red, &ta);
    assert!(!events(&r_red, "order_reduced").is_empty(), "{:?}", r_red.logs());
    let gor_red: Value = env
        .worker
        .view(&ta, "get_order_route")
        .args_json(json!({"order_id": o_red.to_string()}))
        .await?
        .json::<Option<Value>>()?
        .unwrap();
    assert_eq!(gor_red["mids"][0][0]["min_mid"], json!("100"), "RouteClass min_mid scaled to half");
    assert_eq!(gor_red["mids"][0][0]["max_mid"], json!("200"), "RouteClass max_mid scaled to half");

    // Part 3: Rebase produces plain tail (m1 -> MEME, in place, leg_failed) + route tail (m2 -> m3 -> MEME, new id, below_mid) with builder carry-over
    let m3 = &q_t2t;
    let o_reb: u64 = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(), "token_out": env.meme.id(),
            "amount_in": "1000", "min_out": "200", "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(), "dexes": [ra1.id(), ra2.id(), rb1.id(), rb2.id()],
            "route": {
                "mids": [
                    [{"token": m1.id(), "min_mid": "100", "max_mid": "300"}, {"token": m2.id(), "min_mid": "100", "max_mid": "300"}],
                    [{"token": m3.id(), "min_mid": "100", "max_mid": "300"}],
                    []
                ],
                "edges": [
                    {"layer": 0, "from": 0, "to": 1, "venues": [ra1.id()], "rate": {"out": "1", "per": "5"}},
                    {"layer": 0, "from": 0, "to": 2, "venues": [ra2.id()], "rate": {"out": "1", "per": "5"}},
                    {"layer": 1, "from": 1, "to": 0, "venues": [rb1.id()], "rate": {"out": "1", "per": "1"}},
                    {"layer": 1, "from": 2, "to": 3, "venues": [rb2.id()], "rate": {"out": "1", "per": "1"}},
                    {"layer": 2, "from": 3, "to": 0, "venues": [ra2.id()], "rate": {"out": "1", "per": "1"}}
                ]
            },
            "builder": {"b": builder_acc.id(), "f": 200}
        }))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?
        .json::<String>()?
        .parse()?;
    venue_pays(&ra1, &m1, 150, 0).await?;
    venue_pays(&ra2, &m2, 50, 0).await?; // below_mid (< 100) -> Held + rebased as 2-layer route tail (`m2 -> m3 -> MEME`)!
    ok(rb1.call("set").args_json(json!({"mode": "", "out": null, "pay": "0", "unused": "150", "refund": "0", "blocks": "0"})).transact().await?)?; // rb1 fails -> m1 Held (`leg_failed`) + rebased in place as plain tail!
    let ops_reb = json!([
        {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": m1.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": m2.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": m3.id(), "amount": STORAGE.to_string()}},
        {"NearDeposit": {"amount": "1000"}},
        {"Route": {
            "token_in": env.wrap.id(), "amount": "1000", "token_out": env.meme.id(), "min_final": "200",
            "layers": [
                {
                    "legs": [
                        {"leg": {"RheaSwap": {"dex": ra1.id(), "hops": [{"pool_id": 1, "token_out": m1.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 0, "to": 1, "input": {"Exact": {"amount": "500", "min_out": "100"}}},
                        {"leg": {"RheaSwap": {"dex": ra2.id(), "hops": [{"pool_id": 2, "token_out": m2.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 0, "to": 2, "input": {"Exact": {"amount": "500", "min_out": "100"}}}
                    ],
                    "mids": [
                        {"token": m1.id(), "min_mid": "100", "max_mid": "300"},
                        {"token": m2.id(), "min_mid": "100", "max_mid": "300"}
                    ]
                },
                {
                    "legs": [
                        {"leg": {"RheaSwap": {"dex": rb1.id(), "hops": [{"pool_id": 3, "token_out": env.meme.id()}], "gas": (25 * TGAS).to_string()}}, "from": 1, "to": 0, "input": {"Share": {"bps": 10000, "rate": {"out": "1", "per": "1"}}}},
                        {"leg": {"RheaSwap": {"dex": rb2.id(), "hops": [{"pool_id": 4, "token_out": m3.id()}], "gas": (25 * TGAS).to_string()}}, "from": 2, "to": 3, "input": {"Share": {"bps": 10000, "rate": {"out": "1", "per": "1"}}}}
                    ],
                    "mids": [
                        {"token": m3.id(), "min_mid": "100", "max_mid": "300"}
                    ]
                },
                {
                    "legs": [
                        {"leg": {"RheaSwap": {"dex": ra2.id(), "hops": [{"pool_id": 5, "token_out": env.meme.id()}], "gas": (25 * TGAS).to_string()}}, "from": 3, "to": 0, "input": {"Share": {"bps": 10000, "rate": {"out": "1", "per": "1"}}}}
                    ],
                    "mids": []
                }
            ]
        }}
    ]);
    let f_reb = json!({
        "nonce": 0, "min_out_final": "200", "path": sd_path(&[(env.meme.id(), STORAGE), (m1.id(), STORAGE), (m2.id(), STORAGE), (m3.id(), STORAGE)]),
        "route": {
            "layers": [
                [
                    {"from": 0, "to": 1, "input": "500", "out": "100", "per": "0", "hops": [{"venue": ra1.id(), "pool": "1"}]},
                    {"from": 0, "to": 2, "input": "500", "out": "100", "per": "0", "hops": [{"venue": ra2.id(), "pool": "2"}]}
                ],
                [
                    {"from": 1, "to": 0, "input": "10000", "out": "1", "per": "1", "hops": [{"venue": rb1.id(), "pool": "3"}]},
                    {"from": 2, "to": 3, "input": "10000", "out": "1", "per": "1", "hops": [{"venue": rb2.id(), "pool": "4"}]}
                ],
                [
                    {"from": 3, "to": 0, "input": "10000", "out": "1", "per": "1", "hops": [{"venue": ra2.id(), "pool": "5"}]}
                ]
            ],
            "mids": [
                [{"min_mid": "100", "max_mid": "300"}, {"min_mid": "100", "max_mid": "300"}],
                [{"min_mid": "100", "max_mid": "300"}],
                []
            ]
        }
    });
    let h = env.worker.view_block().await?.height();
    let r_reb = okr(auto
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": o_reb.to_string(), "ops": ops_reb, "revision": "0", "cosig": cosig_route(&cs_sk, &ta, o_reb, 0, h, f_reb)}))
        .gas(Gas::from_tgas(850))
        .transact()
        .await?)?;
    landed(&r_reb, &ta);
    let rebs = events(&r_reb, "order_rebased");
    assert_eq!(rebs.len(), 2, "{:?}", r_reb.logs());
    assert!(rebs.iter().any(|x| x["tail"] == "plain" && x["mid"] == 1), "{rebs:?}");
    assert!(rebs.iter().any(|x| x["tail"] == "route" && x["mid"] == 2), "{rebs:?}");
    let new_route_id: u64 = rebs.iter().find(|x| x["tail"] == "route").unwrap()["order_id"].as_str().unwrap().parse()?;
    let rb_view: Value = env.worker.view(&ta, "get_order").args_json(json!({"order_id": new_route_id.to_string()})).await?.json()?;
    assert_eq!(rb_view["builder"]["b"], json!(builder_acc.id()), "builder carried over: {rb_view}");
    assert!(rb_view.get("route").is_some_and(|r| !r.is_null()), "route tail stored RouteClass: {rb_view}");

    // Part 4 (C70-57): token -> token Route order charges weekly allowance when opt-in weekly allowance is set
    ok(u.owner
        .call(&ta, "owner_set_relayer_allowance")
        .args_json(json!({"weekly_yocto": (5 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let wk0: Value = env.worker.view(&ta, "get_relayer_week").await?.json()?;
    let spent0: u128 = wk0["spent_yocto"].as_str().unwrap().parse()?;
    let o_t2t: u64 = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": m1.id(), "token_out": q_t2t.id(),
            "amount_in": "1000", "min_out": "100", "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(), "dexes": [ra1.id(), rb1.id()],
            "route": {
                "mids": [[{"token": m2.id(), "min_mid": "100", "max_mid": "300"}], []],
                "edges": [
                    {"layer": 0, "from": 0, "to": 1, "venues": [ra1.id()], "rate": {"out": "1", "per": "10"}},
                    {"layer": 1, "from": 1, "to": 0, "venues": [rb1.id()], "rate": {"out": "1", "per": "1"}}
                ]
            }
        }))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?
        .json::<String>()?
        .parse()?;
    venue_pays(&ra1, &m2, 150, 0).await?;
    venue_pays(&rb1, &q_t2t, 150, 0).await?;
    let ops_t2t = json!([
        {"StorageDeposit": {"token": q_t2t.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": m2.id(), "amount": STORAGE.to_string()}},
        {"Route": {
            "token_in": m1.id(), "amount": "1000", "token_out": q_t2t.id(), "min_final": "100",
            "layers": [
                {"legs": [{"leg": {"RheaSwap": {"dex": ra1.id(), "hops": [{"pool_id": 1, "token_out": m2.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 0, "to": 1, "input": {"Exact": {"amount": "1000", "min_out": "100"}}}],
                 "mids": [{"token": m2.id(), "min_mid": "100", "max_mid": "300"}]},
                {"legs": [{"leg": {"RheaSwap": {"dex": rb1.id(), "hops": [{"pool_id": 2, "token_out": q_t2t.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 1, "to": 0, "input": {"Share": {"bps": 10000, "rate": {"out": "1", "per": "1"}}}}],
                 "mids": []}
            ]
        }}
    ]);
    let f_t2t = json!({
        "nonce": 0, "min_out_final": "100", "path": sd_path(&[(q_t2t.id(), STORAGE), (m2.id(), STORAGE)]),
        "route": {
            "layers": [
                [{"from": 0, "to": 1, "input": "1000", "out": "100", "per": "0", "hops": [{"venue": ra1.id(), "pool": "1"}]}],
                [{"from": 1, "to": 0, "input": "10000", "out": "1", "per": "1", "hops": [{"venue": rb1.id(), "pool": "2"}]}]
            ],
            "mids": [[{"min_mid": "100", "max_mid": "300"}], []]
        }
    });
    let h = env.worker.view_block().await?.height();
    let r_t2t = okr(auto
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": o_t2t.to_string(), "ops": ops_t2t, "revision": "0", "cosig": cosig_route(&cs_sk, &ta, o_t2t, 0, h, f_t2t)}))
        .gas(Gas::from_tgas(650))
        .transact()
        .await?)?;
    landed(&r_t2t, &ta);
    let wk1: Value = env.worker.view(&ta, "get_relayer_week").await?.json()?;
    let spent1: u128 = wk1["spent_yocto"].as_str().unwrap().parse()?;
    assert!(spent1 > spent0, "t2t route order charged weekly gas allowance: {spent0} -> {spent1}");
    Ok(())
}

#[tokio::test]
async fn cd_route_order_tax_gate_and_adapter_swap() -> Result<()> {
    let env = Env::new_with_dexes(
        account_wasm(),
        None,
        vec![json!({"id": "tg1.test.near", "kind": "RheaClassic"})],
    )
    .await?;
    let m1 = setup_mock_ft(&env.root, "tgm1").await?;
    let tg1 = setup_mock_venue(&env, "tg1", &[&m1]).await?;
    let taxed = install_code(&env.worker, "taxed.nearrr-fun.near", &out("mock_venue")).await?;
    ok(taxed.call("new").transact().await?)?;
    ok(taxed
        .call("set_tax_state")
        .args_json(json!({"state": "{\"mode\":\"Tax\",\"buy_tax_bps\":50,\"sell_tax_bps\":50}"}))
        .transact()
        .await?)?;
    // Deploy mock-adapter and onboard it via Factory overlay sync alongside taxed suffix rule
    let adp_acc = sub(&env.root, "cdadp", 40 * NEAR).await?;
    let adp = adp_acc.deploy(&out("mock_adapter")).await?.into_result()?;
    ok(adp.call("new").args_json(json!({"wrap": env.wrap.id()})).transact().await?)?;
    ok(env.root.call(env.wrap.id(), "storage_deposit").args_json(json!({"account_id": adp.id()})).deposit(NearToken::from_yoctonear(STORAGE)).transact().await?)?;
    ok(m1.call("mint").args_json(json!({"account_id": adp.id(), "amount": (10_000 * MEME).to_string()})).transact().await?)?;
    ok(env.meme.call("mint").args_json(json!({"account_id": adp.id(), "amount": (10_000 * MEME).to_string()})).transact().await?)?;
    ok(taxed.call("mint").args_json(json!({"account_id": adp.id(), "amount": (10_000 * MEME).to_string()})).transact().await?)?;

    let u = env.user("cdtg", 40 * NEAR, (20 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let cs_sk = SigningKey::from_bytes(&[88; 32]);
    let cs_pk = format!("ed25519:{}", bs58::encode(cs_sk.verifying_key().to_bytes()).into_string());
    let overlay_v0 = json!({
        "gen": 1,
        "entries": [{
            "id": adp.id(), "idx": 0, "family": "Adapter",
            "orderable": true, "chain_leg": true, "relayer": true, "enabled": true, "max_gas_tgas": 200
        }]
    })
    .to_string();
    let cosign_cfg = json!({"relayer": {"keys": [{"idx": 16, "key": cs_pk}], "k": 1, "on": true}, "max_age": 30}).to_string();
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": {"venues:0": overlay_v0, "cosign": cosign_cfg}}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    ok(env.root.call(&ta, "sync_platform_config").deposit(NearToken::from_near(2)).gas(Gas::from_tgas(300)).transact().await?)?;

    let auto_sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": auto_sk.public_key(), "allowance": (10 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(ta.clone(), auto_sk, &env.worker);
    u.owner.transfer_near(&ta, NearToken::from_near(10)).await?.into_result()?;
    let exp = env.now_ns().await? + 3_600 * 1_000_000_000;

    // 1. Tax-gated Route order (`taxed.nearrr-fun.near`, 150 bps tax -> pre-tax min must be >= ceil(1000 / 0.985) = 1016)
    let ot: u64 = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(), "token_out": taxed.id(),
            "amount_in": "10000", "min_out": "1000", "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(), "dexes": [tg1.id(), adp.id()],
            "route": {
                "mids": [[{"token": m1.id(), "min_mid": "2032", "max_mid": "4000"}], []],
                "edges": [
                    {"layer": 0, "from": 0, "to": 1, "venues": [tg1.id()], "rate": {"out": "2032", "per": "10000"}},
                    {"layer": 1, "from": 1, "to": 0, "venues": [adp.id()], "rate": {"out": "1", "per": "2"}}
                ]
            }
        }))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?
        .json::<String>()?
        .parse()?;

    let mk_tax_fire = |min_final: u128, nonce: u64| {
        let adp_route = "tg-adp-route-v1";
        let ops = json!([
            {"StorageDeposit": {"token": taxed.id(), "amount": STORAGE.to_string()}},
            {"StorageDeposit": {"token": m1.id(), "amount": STORAGE.to_string()}},
            {"NearDeposit": {"amount": "10000"}},
            {"Route": {
                "token_in": env.wrap.id(), "amount": "10000", "token_out": taxed.id(), "min_final": min_final.to_string(),
                "layers": [
                    {"legs": [{"leg": {"RheaSwap": {"dex": tg1.id(), "hops": [{"pool_id": 1, "token_out": m1.id()}], "gas": (LEG_TGAS * TGAS).to_string()}}, "from": 0, "to": 1, "input": {"Exact": {"amount": "10000", "min_out": "2032"}}}],
                     "mids": [{"token": m1.id(), "min_mid": "2032", "max_mid": "4000"}]},
                    {"legs": [{"leg": {"AdapterSwap": {"dex": adp.id(), "route": adp_route, "gas": (100 * TGAS).to_string()}}, "from": 1, "to": 0, "input": {"Share": {"bps": 10000, "rate": {"out": "1", "per": "2"}}}}],
                     "mids": []}
                ]
            }}
        ]);
        let pool_adp = format!("{}|{}", taxed.id(), sha256_hex_s(adp_route));
        let fields = json!({
            "nonce": nonce, "min_out_final": min_final.to_string(), "path": sd_path(&[(taxed.id(), STORAGE), (m1.id(), STORAGE)]),
            "route": {
                "layers": [
                    [{"from": 0, "to": 1, "input": "10000", "out": "2032", "per": "0", "hops": [{"venue": tg1.id(), "pool": "1"}]}],
                    [{"from": 1, "to": 0, "input": "10000", "out": "1", "per": "2", "hops": [{"venue": adp.id(), "pool": pool_adp}]}]
                ],
                "mids": [[{"min_mid": "2032", "max_mid": "4000"}], []]
            }
        });
        (ops, fields)
    };

    // Unadjusted min_final (1015 < ceil(1000 / 0.985) = 1016): refused in on_tax_gate_route, tg1 never called
    let (ops_bad, f_bad) = mk_tax_fire(1015, 0);
    let h = env.worker.view_block().await?.height();
    let r_refused = okr(auto
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": ot.to_string(), "ops": ops_bad, "revision": "0", "cosig": cosig_route(&cs_sk, &ta, ot, 0, h, f_bad)}))
        .gas(Gas::from_tgas(650))
        .transact()
        .await?)?;
    assert!(!events(&r_refused, "tax_gate_refused").is_empty(), "{:?}", r_refused.logs());
    assert!(!r_refused.receipt_outcomes().iter().any(|o| o.executor_id == *tg1.id()));

    // Tax-adjusted min_final (1016): passes on_tax_gate_route and dispatches tg1 -> AdapterSwap -> taxed
    venue_pays(&tg1, &m1, 2500, 0).await?;
    let (ops_ok, f_ok) = mk_tax_fire(1016, 1);
    let h = env.worker.view_block().await?.height();
    let r_ok = okr(auto
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": ot.to_string(), "ops": ops_ok, "revision": "0", "cosig": cosig_route(&cs_sk, &ta, ot, 0, h, f_ok)}))
        .gas(Gas::from_tgas(650))
        .transact()
        .await?)?;
    landed(&r_ok, &ta);
    assert!(events(&r_ok, "tax_gate_refused").is_empty(), "{:?}", r_ok.logs());
    assert!(route_done(&r_ok).is_some(), "{:?}", r_ok.logs());
    assert!(!events(&r_ok, "order_filled").is_empty(), "{:?}", r_ok.logs());
    Ok(())
}
