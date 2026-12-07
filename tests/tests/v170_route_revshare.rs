//! Card queue-contract, TA 1.7.0 C70-42 slice B, B4: a route whose last layer has a leg paying token_out in wNEAR its
//! venue forces (a RevShare curve sell), end to end on a device, in the sandbox (plan c70-42-slice-b-plan.md §2.4, the
//! B4 row and the CTO's Q6 ruling; C70-35's rule, docs/money-flows/wnear-unwrap-u1-u3.md §2e). Venues:
//! - the REAL RevShare token l0.revshare-launch.near (its mainnet wasm, pinned, and its mainnet state, the fixture
//!   venues_token.rs reads; its wNEAR reserve seeded in the sandbox wrap), and a second copy of it at
//!   l1.revshare-launch.near (the same code and state) where a row needs two measured routes on distinct tokens;
//! - REAL wrap.near and Rhea classic (v2.ref-finance.near, its wNEAR/MEME pool) for the native leg of a mixed last
//!   layer (`skip_unwrap_near: false`: Rhea pays native NEAR);
//! - mock-venue contracts registered as Rhea classic venues for layer 1 (they pay l0 / l1 / MEME, or hold their resolve
//!   for a set number of blocks).
//!
//! Each row asserts what the account holds after (wNEAR above all: the credit unwrapped, wNEAR held before never
//! moved), its events and that no receipt of the account failed.
//!
//! Account wasm: NT_ACCOUNT_WASM, else out/trading_account.wasm (`./build.sh` first).
//!
//!   cargo test --test v170_route_revshare -- --test-threads 4 --nocapture
mod venues_common;
use anyhow::{anyhow, Result};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{AccountId, Contract};
use serde_json::{json, Value};

const U: u128 = 1_000_000_000_000_000_000;
const LEG: u64 = 80;
/// The real Rhea leg's gas (a mock_ft ft_transfer_call into Rhea, a native payout).
const RHEA: u64 = 100;
/// The clients' RevShare sell gas (packages/trade venues/pads.ts, W39).
const RS_SELL: u64 = 95;
const RS_TOK: &str = "l0.revshare-launch.near";
const RS_TOK2: &str = "l1.revshare-launch.near";
const RS_HASH: &str = "9gNvjBnKKuvujP6LwynYjqhDJ92fRkN2ozjZvzFjVapX";
/// The account's route attach.
const ATTACH: u64 = 1000;
/// A delayed mock venue's leg gas (its loop runs a receipt a block; v170_route_mids.rs SLOW).
const SLOW: u64 = 150;

fn account_wasm() -> Option<Vec<u8>> {
    std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"))
}

fn vid(name: &str) -> String {
    format!("{name}.test.near")
}

/// l0's mainnet state: the committed fixture venues_token.rs imports (a plain view_state result; venues_common's
/// `mainnet_state` reads only snapshots that name their account, else the live state).
fn rs_state() -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    use base64::Engine;
    let path = format!("{}/fixtures/venues/{RS_TOK}.state.json", env!("CARGO_MANIFEST_DIR"));
    let v: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let b64 = base64::engine::general_purpose::STANDARD;
    v["values"]
        .as_array()
        .ok_or_else(|| anyhow!("bad state"))?
        .iter()
        .map(|kv| {
            Ok((
                b64.decode(kv["key"].as_str().unwrap_or(""))?,
                b64.decode(kv["value"].as_str().unwrap_or(""))?,
            ))
        })
        .collect()
}

/// The RevShare token's code and l0's state at `id` (l0's own id in it renamed to `id`, the same length), every account
/// its state names created, its wNEAR reserve seeded.
async fn import_rs(env: &Env, id: &str) -> Result<Contract> {
    let code = venues_common::pinned(RS_TOK, Some(RS_HASH)).await?;
    let c = install_code(&env.worker, id, &code).await?;
    assert_eq!(id.len(), RS_TOK.len());
    let swap = |b: &Vec<u8>| -> Vec<u8> {
        let mut b = b.clone();
        let (from, to) = (RS_TOK.as_bytes(), id.as_bytes());
        let mut i = 0;
        while i + from.len() <= b.len() {
            if &b[i..i + from.len()] == from {
                b[i..i + from.len()].copy_from_slice(to);
                i += from.len();
            } else {
                i += 1;
            }
        }
        b
    };
    let st: Vec<(Vec<u8>, Vec<u8>)> = rs_state()?.iter().map(|(k, v)| (swap(k), swap(v))).collect();
    let total: usize = st.iter().map(|(k, v)| k.len() + v.len() + 40).sum();
    let mut p = env.worker.patch(c.id()).account(
        near_workspaces::types::AccountDetailsPatch::default()
            .balance(NearToken::from_near(100_000))
            .storage_usage((code.len() + total + 1_000) as u64),
    );
    p = p.code(&code);
    for (k, v) in &st {
        p = p.state(k, v);
    }
    p.transact().await?;
    let bytes: Vec<u8> = st.iter().flat_map(|(_, v)| v.clone()).collect();
    let s = String::from_utf8_lossy(&bytes).to_string();
    let mut seen = std::collections::BTreeSet::new();
    for w in s.split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))) {
        let ok_id =
            (w.ends_with(".near") || w.ends_with(".tg")) && w.len() > 5 && w.parse::<AccountId>().is_ok();
        let hex = w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit());
        if (ok_id || hex) && ![RS_TOK, RS_TOK2, "wrap.near"].contains(&w) {
            seen.insert(w.to_string());
        }
    }
    for w in seen {
        let aid: AccountId = w.parse()?;
        if env.worker.view_account(&aid).await.is_err() {
            env.worker
                .patch(&aid)
                .account(
                    near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(1)),
                )
                .transact()
                .await?;
        }
    }
    let launch: Value = c.view("get_launch").args_json(json!({})).await?.json()?;
    let reserve: u128 = launch["curve_quote"].as_str().ok_or_else(|| anyhow!("{launch}"))?.parse()?;
    ok(c.as_account()
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": c.id()}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    ok(c.as_account()
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(reserve))
        .transact()
        .await?)?;
    Ok(c)
}

async fn reg_min(env: &Env, t: &AccountId) -> Result<u128> {
    let v: Value = env.worker.view(t, "storage_balance_bounds").args_json(json!({})).await?.json()?;
    Ok(v["min"].as_str().ok_or_else(|| anyhow!("{v}"))?.parse()?)
}

/// `who` registered on token `t` (paid by `payer`).
async fn register(env: &Env, payer: &near_workspaces::Account, t: &AccountId, who: &AccountId) -> Result<()> {
    let m = reg_min(env, t).await?;
    ok(payer
        .call(t, "storage_deposit")
        .args_json(json!({"account_id": who, "registration_only": true}))
        .deposit(NearToken::from_yoctonear(m))
        .transact()
        .await?)
}

async fn mock_token(env: &Env, name: &str) -> Result<Contract> {
    let t = sub(&env.root, name, 20 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(t.call("new").transact().await?)?;
    Ok(t)
}

async fn mint(t: &Contract, to: &AccountId, amount: u128) -> Result<()> {
    ok(t.call("mint").args_json(json!({"account_id": to, "amount": amount.to_string()})).transact().await?)
}

/// A mock venue `name` (a Rhea classic venue), registered on wNEAR, on each mock of `mocks` and each RevShare token.
async fn venue(
    env: &Env,
    name: &str,
    mocks: &[&Contract],
    rs: &[&AccountId],
    buyer: &near_workspaces::Account,
) -> Result<Contract> {
    let v = sub(&env.root, name, 30 * NEAR).await?.deploy(&out("mock_venue")).await?.into_result()?;
    ok(v.call("new").transact().await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": v.id()}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    for t in mocks {
        mint(t, v.id(), 0).await?;
    }
    mint(&env.meme, v.id(), 0).await?;
    for t in rs {
        register(env, buyer, t, v.id()).await?;
    }
    Ok(v)
}

/// The venue pays `pay` of `out` (already in its balance) for what it is sent; `blocks` > 0: mode `delay`.
async fn pays(v: &Contract, out: &AccountId, pay: u128, blocks: u64) -> Result<()> {
    let mode = if blocks > 0 { "delay" } else { "transfer" };
    ok(v.call("set")
        .args_json(json!({"mode": mode, "out": out, "pay": pay.to_string(), "unused": "0", "refund": "0",
            "blocks": blocks.to_string()}))
        .transact()
        .await?)
}

/// `buyer` buys `t` with `near` on its curve (wNEAR by ft_transfer_call, RevShare's buy).
async fn rs_buy(env: &Env, buyer: &near_workspaces::Account, t: &AccountId, near: u128) -> Result<u128> {
    ok(buyer
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(near))
        .transact()
        .await?)?;
    register(env, buyer, t, buyer.id()).await?;
    let dl = env.now_ns().await? + 60_000_000_000;
    let msg = json!({"buy": {"min_tokens_out": "1", "deadline_ns": dl.to_string()}}).to_string();
    ok(buyer
        .call(env.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": t, "amount": near.to_string(), "msg": msg}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    env.ft_balance(t, buyer.id()).await
}

async fn give(buyer: &near_workspaces::Account, t: &AccountId, to: &AccountId, amount: u128) -> Result<()> {
    ok(buyer
        .call(t, "ft_transfer")
        .args_json(json!({"receiver_id": to, "amount": amount.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)
}

async fn rs_quote(env: &Env, t: &AccountId, amount: u128) -> Result<u128> {
    let v: Value =
        env.worker.view(t, "quote_sell").args_json(json!({"amount": amount.to_string()})).await?.json()?;
    let x = v.as_str().map(String::from).or_else(|| v["amount_out"].as_str().map(String::from));
    x.or_else(|| v["quote_out"].as_str().map(String::from))
        .ok_or_else(|| anyhow!("quote_sell: {v}"))?
        .parse()
        .map_err(|e| anyhow!("quote_sell {v}: {e}"))
}

async fn rhea_quote(env: &Env, amount: u128) -> Result<u128> {
    let v: String = env
        .rhea
        .view("get_return")
        .args_json(json!({"pool_id": env.pool_id, "token_in": env.meme.id(), "amount_in": amount.to_string(),
            "token_out": env.wrap.id()}))
        .await?
        .json()?;
    Ok(v.parse()?)
}

fn rhea(v: &AccountId, pool: u64, tout: &AccountId, tgas: u64) -> Value {
    json!({"RheaSwap": {"dex": v, "hops": [{"pool_id": pool, "token_out": tout}], "gas": (tgas * TGAS).to_string()}})
}

fn rs_sell(t: &AccountId) -> Value {
    json!({"CurveSell": {"venue": t, "amount": "0", "min_out": "0", "gas": (RS_SELL * TGAS).to_string()}})
}

fn ex(body: Value, to: u8, amount: u128, min: u128) -> Value {
    json!({"leg": body, "from": 0, "to": to, "input": {"Exact": {"amount": amount.to_string(), "min_out": min.to_string()}}})
}

fn sh(body: Value, from: u8, to: u8, bps: u16, out: u128, per: u128) -> Value {
    json!({"leg": body, "from": from, "to": to,
        "input": {"Share": {"bps": bps, "rate": {"out": out.to_string(), "per": per.to_string()}}}})
}

fn mid(t: &AccountId, min: u128, max: u128) -> Value {
    json!({"token": t, "min_mid": min.to_string(), "max_mid": max.to_string()})
}

fn route(
    tin: &AccountId,
    amount: u128,
    min_final: u128,
    wrap: &AccountId,
    layers: Vec<(Vec<Value>, Vec<Value>)>,
) -> Value {
    let layers: Vec<Value> =
        layers.into_iter().map(|(legs, mids)| json!({"legs": legs, "mids": mids})).collect();
    json!({"Route": {"token_in": tin, "amount": amount.to_string(), "token_out": wrap,
        "min_final": min_final.to_string(), "layers": layers}})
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

fn num(v: &Value, k: &str) -> u128 {
    v[k].as_str().unwrap_or_else(|| panic!("{k}: {v}")).parse().unwrap()
}

fn landed(r: &ExecutionFinalResult, ta: &AccountId) {
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    let own: Vec<_> = r.receipt_failures().into_iter().filter(|f| f.executor_id == *ta).collect();
    assert!(own.is_empty(), "a receipt of the account failed: {own:?} {:?}", r.logs());
}

fn fee_of(x: u128) -> u128 {
    (x / 10_000) * FEE_BPS + (x % 10_000) * FEE_BPS / 10_000
}

/// The account's free liquid NEAR (balance less its storage stake).
async fn liquid(env: &Env, ta: &AccountId) -> Result<u128> {
    let a = env.worker.view_account(ta).await?;
    Ok(a.balance.as_yoctonear() - u128::from(a.storage_usage) * 10_000_000_000_000_000_000)
}

/// The measure lock (K_MEASURE, "#wnear_out", not an account id, so `get_q_lock` can't name it): its record in the
/// account's state (chain/store.rs `lock`: key b"lk" + q, borsh (holder, expiry height)), Null when absent or past its
/// height (`lock_of`), else the holder.
async fn measure_lock(env: &Env, ta: &AccountId) -> Result<Value> {
    let st = env.worker.view_state(ta).prefix(b"lk#wnear_out".as_slice()).await?;
    let Some(raw) = st.get(b"lk#wnear_out".as_slice()) else { return Ok(Value::Null) };
    let n = u32::from_le_bytes(raw[..4].try_into()?) as usize;
    let holder = String::from_utf8(raw[4..4 + n].to_vec())?;
    let exp = u64::from_le_bytes(raw[4 + n..12 + n].try_into()?);
    Ok(if env.worker.view_block().await?.height() < exp { json!(holder) } else { Value::Null })
}

/// Every route callback of the account in `r`, printed with its burn.
async fn print_calls(env: &Env, r: &ExecutionFinalResult, ta: &AccountId, row: &str) -> Result<Vec<String>> {
    let calls = ceiling::calls_on(&env.worker, r, ta, ta).await?;
    for c in &calls {
        println!("CBGAS {row} {} prepaid {:.3} burnt {:.3}", c.method, c.prepaid, c.burnt);
    }
    Ok(calls.into_iter().map(|c| c.method).collect())
}

struct Rs {
    env: Env,
    buyer: near_workspaces::Account,
    l0: AccountId,
    x: Contract,
    u: User,
    ta: AccountId,
}

/// The env: mock venues `venues` (Rhea classic) and the RevShare pad allowlisted, l0 imported, a buyer holding l0
/// bought with `buy` NEAR, a mock token X, a user account funded with `fund` NEAR holding 1,000 X.
async fn rs_env(venues: &[&str], buy: u128, fund: u128) -> Result<Rs> {
    let mut extra: Vec<Value> = venues.iter().map(|v| json!({"id": vid(v), "kind": "RheaClassic"})).collect();
    extra.push(json!({"id": "revshare-launch.near", "kind": {"TokenCurve": "RevShare"}}));
    let env = Env::new_with_dexes(account_wasm(), None, extra).await?;
    assert_eq!(env.root.id().as_str(), "test.near");
    let l0: AccountId = import_rs(&env, RS_TOK).await?.id().clone();
    let buyer = sub(&env.root, "buyer", 1_000 * NEAR).await?;
    ok(buyer
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    rs_buy(&env, &buyer, &l0, buy).await?;
    let x = mock_token(&env, "x").await?;
    let u = env.user("rsu", fund, (500 * NEAR, 2_000 * NEAR)).await?;
    let ta = u.account.clone();
    mint(&x, &ta, 1_000 * U).await?;
    Ok(Rs { env, buyer, l0, x, u, ta })
}

/// A device execute of `ops` on `u`'s account at ATTACH.
async fn exec_on(env: &Env, u: &User, ops: Value, id: &str) -> Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    env.exec_tgas(&u.device, &u.account, ops, id, 60 * NEAR, exp, ATTACH).await
}

async fn exec(rs: &Rs, ops: Value, id: &str, tgas: u64) -> Result<ExecutionFinalResult> {
    exec_at(&rs.env, &rs.u, ops, id, tgas).await
}

async fn exec_at(env: &Env, u: &User, ops: Value, id: &str, tgas: u64) -> Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    env.exec_tgas(&u.device, &u.account, ops, id, 60 * NEAR, exp, tgas).await
}

async fn exec_async(rs: &Rs, ops: Value, id: &str) -> Result<near_workspaces::operations::TransactionStatus> {
    let exp = rs.env.now_ns().await? + 60_000_000_000;
    Ok(rs
        .u
        .device
        .call(&rs.u.account, "execute")
        .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(),
            "max_in_yocto": (60 * NEAR).to_string()}))
        .gas(Gas::from_tgas(ATTACH))
        .transact_async()
        .await?)
}

async fn delayed(v: &Contract, tx: &near_workspaces::operations::TransactionStatus) -> Result<u64> {
    for _ in 0..1200 {
        if let Some(u) = v.view("delay_until").await?.json::<Option<u64>>()? {
            return Ok(u);
        }
        if let std::task::Poll::Ready(r) = tx.status().await? {
            assert!(
                r.failures().is_empty(),
                "the execute failed before the delay: {:?} {:?}",
                r.failures(),
                r.logs()
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    anyhow::bail!("{} never started its delay", v.id())
}

/// The ops of a route from X: each of `regs` registered (C70-85), the route.
async fn route_ops(env: &Env, regs: &[&AccountId], op: Value) -> Result<Value> {
    let mut ops = vec![];
    for t in regs {
        let m = reg_min(env, t).await?;
        ops.push(json!({"StorageDeposit": {"token": t, "amount": m.to_string()}}));
    }
    ops.push(op);
    Ok(Value::Array(ops))
}

/// Shape A: X -> l0 on `va` (layer 1, `p` l0 paid) -> wNEAR by the RevShare sell (the last layer), its minimum
/// `min_rs` for `p`; min_final `min_final`.
fn shape_a(rs: &Rs, va: &AccountId, g: u64, l0: &AccountId, p: u128, min_rs: u128, min_final: u128) -> Value {
    route(
        rs.x.id(),
        100 * U,
        min_final,
        rs.env.wrap.id(),
        vec![
            (vec![ex(rhea(va, 1, l0, g), 1, 100 * U, p * 9 / 10)], vec![mid(l0, p * 9 / 10, p * 11 / 10)]),
            (vec![sh(rs_sell(l0), 1, 0, 10_000, min_rs, p)], vec![]),
        ],
    )
}

/// The account's wNEAR: `held` wrapped from its own NEAR (an earlier trade's), what no route may convert.
async fn hold_wnear(rs: &Rs, held: u128) -> Result<u128> {
    ok(exec(rs, json!([{"NearDeposit": {"amount": held.to_string()}}]), "held", 100).await?)?;
    rs.env.ft_balance(rs.env.wrap.id(), &rs.ta).await
}

/// B4, plan §2.4 (C70-35's rule on a route): X -> l0 (layer 1) -> wNEAR by the REAL RevShare sell in the last layer.
/// The execute takes the measure lock and reads wNEAR beside layer 1; the settle reads it again once the pad's
/// `ft_transfer` credit is in and unwraps exactly that credit (the pad's quote at that state): the proceeds end as
/// native NEAR, the 0.01 N of wNEAR the account held before never moves, the lock is freed. Red before B4:
/// E_ROUTE_NOT_BUILT.
#[tokio::test]
async fn route_revshare_last_measured() -> Result<()> {
    let rs = rs_env(&["va"], 20 * NEAR, 40 * NEAR).await?;
    let (env, ta, l0) = (&rs.env, rs.ta.clone(), rs.l0.clone());
    let va = venue(env, "va", &[&rs.x], &[&l0], &rs.buyer).await?;
    let p = env.ft_balance(&l0, rs.buyer.id()).await? / 4;
    give(&rs.buyer, &l0, va.id(), p).await?;
    pays(&va, &l0, p, 0).await?;
    let held = hold_wnear(&rs, NEAR / 100).await?;
    let q = rs_quote(env, &l0, p).await?;
    println!("l0 paid {p}, quote_sell {q}");
    let op = shape_a(&rs, va.id(), LEG, &l0, p, q / 2, q / 4);
    let ops = route_ops(&rs.env, &[&l0], op).await?;
    let r = exec(&rs, ops, "rs1", ATTACH).await?;
    landed(&r, &ta);
    let names = print_calls(env, &r, &ta, "rs1").await?;
    for m in ["on_route_layer", "on_route_settled", "on_wnear_credited", "on_refund_unwrapped"] {
        assert!(names.contains(&m.to_string()), "{m} never ran: {names:?}");
    }
    let u = events(&r, "refund_unwrapped");
    assert_eq!(u.len(), 1, "{:?}", r.logs());
    assert_eq!((num(&u[0], "amount"), u[0]["ok"].as_bool()), (q, Some(true)), "exactly the pad's credit");
    assert_eq!(
        env.ft_balance(env.wrap.id(), &ta).await?,
        held,
        "no wNEAR left from the route; the held stays"
    );
    assert_eq!(env.ft_balance(&l0, &ta).await?, 0, "l0 sold");
    let s = &events(&r, "settled")[0];
    assert_eq!(num(s, "fee"), fee_of(q / 4), "the sell's fee on min_final (the route's out covers it)");
    assert_eq!(measure_lock(env, &ta).await?, Value::Null, "the measure lock freed");
    Ok(())
}

/// The mixed last layer: X -> {l0 on `va`, MEME on `vb`} -> {RevShare l0 -> wNEAR, real Rhea MEME -> native NEAR}.
/// `rs_min` / `rhea_min`: each last-layer leg's minimum for all of its middle (`rs_min` above the pad's quote: the pad
/// refuses the sell).
#[allow(clippy::too_many_arguments)]
async fn mixed(
    rs: &Rs,
    va: &AccountId,
    vb: &AccountId,
    p: u128,
    m: u128,
    rs_min: u128,
    rhea_min: u128,
    min_final: u128,
) -> Result<Value> {
    let (env, l0) = (&rs.env, &rs.l0);
    let meme = env.meme.id();
    let op = route(
        rs.x.id(),
        200 * U,
        min_final,
        env.wrap.id(),
        vec![
            (
                vec![
                    ex(rhea(va, 1, l0, LEG), 1, 100 * U, p * 9 / 10),
                    ex(rhea(vb, 2, meme, LEG), 2, 100 * U, m * 9 / 10),
                ],
                vec![mid(l0, p * 9 / 10, p * 11 / 10), mid(meme, m * 9 / 10, m * 11 / 10)],
            ),
            (
                vec![
                    sh(rs_sell(l0), 1, 0, 10_000, rs_min, p),
                    sh(rhea(env.rhea.id(), env.pool_id, env.wrap.id(), RHEA), 2, 0, 10_000, rhea_min, m),
                ],
                vec![],
            ),
        ],
    );
    route_ops(&rs.env, &[l0, meme], op).await
}

/// The account drained so its NEAR pays neither a fee of `fee` nor the hop's late look (W39's premise): free between
/// RESERVE + the prepaid gas and RESERVE + the fee, also once the gas refund is back.
async fn drain(rs: &Rs, fee: u128, attach: u64) -> Result<()> {
    let prepay = u128::from(attach) * NEAR / 1_000;
    assert!(prepay < fee, "premise: the fee {fee} is past the prepaid {prepay}");
    rs.env.worker.fast_forward(5).await?;
    let free = RESERVE + (prepay + fee) / 2;
    let l = liquid(&rs.env, &rs.ta).await?;
    ok(rs
        .u
        .owner
        .call(&rs.ta, "owner_withdraw")
        .args_json(json!({"token": null, "amount": (l - free).to_string(), "to": rs.u.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    rs.env.worker.fast_forward(5).await?;
    let free = liquid(&rs.env, &rs.ta).await?;
    assert!(free > RESERVE + prepay && free < RESERVE + fee, "premise: free {free}");
    Ok(())
}

/// B4, CTO Q6 (`pays_wnear` = the RevShare leg): a mixed last layer, both legs filling, the RevShare leg carrying
/// nearly all of it and the native leg 0.1 N, on an account whose NEAR (with that 0.1 N) can't pay the sell's fee, so
/// its settle hops: the hop finds the route's measured credit (unwrap_out) covers the fee and unwraps the fee from
/// wNEAR, the rest of the credit is unwrapped, and the 2 N of wNEAR the account held before never moves. At the smallest
/// attach accepted (found with the venues paying 1 unit, so no try trades: both middles killed), one TGas under it
/// E_GAS with nothing moved; `on_route_layer` and `on_route_settled` within half their budgets at 2.0 MB. Red before
/// B4: E_ROUTE_NOT_BUILT.
#[tokio::test]
async fn route_mixed_last_fee_hop() -> Result<()> {
    let rs = rs_env(&["va", "vb"], 400 * NEAR, 40 * NEAR).await?;
    let (env, ta, l0) = (&rs.env, rs.ta.clone(), rs.l0.clone());
    let va = venue(env, "va", &[&rs.x], &[&l0], &rs.buyer).await?;
    let vb = venue(env, "vb", &[&rs.x], &[&l0], &rs.buyer).await?;
    let p = env.ft_balance(&l0, rs.buyer.id()).await? * 9 / 10;
    give(&rs.buyer, &l0, va.id(), p + 1_000).await?;
    let m = 100 * U;
    mint(&env.meme, vb.id(), m + 1_000).await?;
    mint(&rs.x, &ta, 2_000 * U).await?;
    let held = hold_wnear(&rs, 2 * NEAR).await?;
    let (q, n) = (rs_quote(env, &l0, p).await?, rhea_quote(env, m).await?);
    let min_final = q * 8 / 10;
    let fee = fee_of(min_final);
    println!("mx1 l0 {p} -> {q} wNEAR; MEME {m} -> {n} NEAR; min_final {min_final} fee {fee}");
    drain(&rs, fee - n, ATTACH).await?;
    let ops = mixed(&rs, va.id(), vb.id(), p, m, q * 95 / 100, n * 3 / 4, min_final).await?;
    pays(&va, &l0, 1, 0).await?;
    pays(&vb, env.meme.id(), 1, 0).await?;
    let need = smallest_attach((&rs.env, &rs.u), &ops, "mx1", (300, ATTACH)).await?;
    assert_eq!(need, file_need("mixed_last_fee_hop"), "the file's need (ta-chain-gas.json route.shapes)");
    pays(&va, &l0, p, 0).await?;
    pays(&vb, env.meme.id(), m, 0).await?;
    let free = liquid(env, &ta).await?;
    assert!(free + n < RESERVE + fee, "premise: the settle hops (free {free})");
    assert!(u128::from(need) * NEAR / 1_000 < fee, "premise: the fee past the prepaid at {need}");
    assert_eq!(rs_quote(env, &l0, p).await?, q, "no try sold");
    let fees0 = env.near_balance(env.fees.id()).await?;
    let r = at_the_need((&rs.env, &rs.u), &ops, "mx1", need, &[rs.x.id(), &l0, env.meme.id(), env.wrap.id()])
        .await?;
    let names = print_calls(env, &r, &ta, "mx1").await?;
    for c in ["on_route_settled", "on_wnear_credited", "on_sell_fee", "on_sell_fee_final"] {
        assert!(names.contains(&c.to_string()), "{c} never ran: {names:?}");
    }
    assert!(r.logs().iter().all(|l| !l.contains("fee_skipped")), "the fee was paid: {:?}", r.logs());
    env.worker.fast_forward(5).await?;
    assert_eq!(env.near_balance(env.fees.id()).await? - fees0, fee, "the fee, from the proceeds");
    assert_eq!(
        env.ft_balance(env.wrap.id(), &ta).await?,
        held,
        "the route's wNEAR all unwrapped; the held stays"
    );
    let u = events(&r, "refund_unwrapped");
    assert_eq!(u.len(), 1, "{:?}", r.logs());
    assert_eq!(
        (num(&u[0], "amount"), u[0]["ok"].as_bool()),
        (q - fee, Some(true)),
        "the credit less the hop's fee"
    );
    assert_eq!(measure_lock(env, &ta).await?, Value::Null);
    burns_within((&rs.env, &rs.ta), "mixed last layer, fee hop", &r, &[(4, 2)], 2).await?;
    Ok(())
}

/// B4, CTO Q6's red row on the sandbox: the mixed last layer's RevShare leg refused (its minimum above the pad's quote:
/// nothing credited, its l0 held `leg_failed`), the native leg filling, on an account drained so its own NEAR can't pay
/// the fee, holding 2 N of wNEAR from before (more than the fee). That wNEAR never moves and the fee is paid in NEAR.
/// Found here (finding F of B4's hand-back): the native leg's NEAR (at least its minimum, which the fee is 1% of at
/// most) lands before the settle, so the settle pays the fee from it and never hops; the hop's own rule on this case
/// (the route's measured credit, never the account's wNEAR) is the unit row v161.rs
/// route_mixed_revshare_underfill_keeps_held_wnear. Red before B4: E_ROUTE_NOT_BUILT.
#[tokio::test]
async fn route_mixed_wnear_below_fee() -> Result<()> {
    let rs = rs_env(&["va", "vb"], 20 * NEAR, 40 * NEAR).await?;
    let (env, ta, l0) = (&rs.env, rs.ta.clone(), rs.l0.clone());
    let va = venue(env, "va", &[&rs.x], &[&l0], &rs.buyer).await?;
    let vb = venue(env, "vb", &[&rs.x], &[&l0], &rs.buyer).await?;
    let p = env.ft_balance(&l0, rs.buyer.id()).await? / 4;
    give(&rs.buyer, &l0, va.id(), p).await?;
    pays(&va, &l0, p, 0).await?;
    let m = 450_000 * U;
    mint(&env.meme, vb.id(), m).await?;
    pays(&vb, env.meme.id(), m, 0).await?;
    let held = hold_wnear(&rs, 2 * NEAR).await?;
    let (q, n) = (rs_quote(env, &l0, p).await?, rhea_quote(env, m).await?);
    let min_final = n / 2;
    assert!(held >= fee_of(min_final), "premise: the held wNEAR covers the fee");
    drain(&rs, fee_of(min_final), ATTACH).await?;
    let fees0 = env.near_balance(env.fees.id()).await?;
    let ops = mixed(&rs, va.id(), vb.id(), p, m, q * 2, n * 3 / 4, min_final).await?;
    let r = exec(&rs, ops, "mx2", ATTACH).await?;
    landed(&r, &ta);
    let names = print_calls(env, &r, &ta, "mx2").await?;
    assert!(
        !names.contains(&"on_sell_fee".to_string()),
        "the native leg's NEAR paid the fee at the settle: {names:?}"
    );
    let h = events(&r, "route_held");
    assert_eq!(h.len(), 1, "{:?}", r.logs());
    assert_eq!(
        (h[0]["reason"].as_str(), num(&h[0], "amount")),
        (Some("leg_failed"), p),
        "the refused sell's l0 held"
    );
    assert!(events(&r, "refund_unwrapped").is_empty(), "nothing unwrapped: {:?}", r.logs());
    env.worker.fast_forward(5).await?;
    assert_eq!(env.ft_balance(env.wrap.id(), &ta).await?, held, "the held wNEAR never moves");
    assert_eq!(env.ft_balance(&l0, &ta).await?, p, "the l0 is in the wallet");
    let paid = env.near_balance(env.fees.id()).await? - fees0;
    let skipped = r.logs().iter().any(|l| l.contains("fee_skipped"));
    println!("mx2 fee paid {paid} skipped {skipped}");
    assert!(paid == fee_of(min_final) || (paid == 0 && skipped), "the fee paid in NEAR, or skipped: {paid}");
    assert_eq!(measure_lock(env, &ta).await?, Value::Null);
    Ok(())
}

/// B4, U-S10's class (by design): a second measured route while one measures is refused E_Q_BUSY at its execute on the
/// measure lock itself (its own tokens free: l1 is a second RevShare token, Y a second input), nothing moved; once
/// the first has settled the same route runs. Red before B4: E_ROUTE_NOT_BUILT.
#[tokio::test]
async fn route_two_measured_e_q_busy() -> Result<()> {
    let rs = rs_env(&["va", "vc"], 20 * NEAR, 40 * NEAR).await?;
    let (env, ta, l0) = (&rs.env, rs.ta.clone(), rs.l0.clone());
    let l1: AccountId = import_rs(env, RS_TOK2).await?.id().clone();
    rs_buy(env, &rs.buyer, &l1, 20 * NEAR).await?;
    let y = mock_token(env, "y").await?;
    mint(&y, &ta, 1_000 * U).await?;
    let va = venue(env, "va", &[&rs.x], &[&l0], &rs.buyer).await?;
    let vc = venue(env, "vc", &[&y], &[&l1], &rs.buyer).await?;
    let p = env.ft_balance(&l0, rs.buyer.id()).await? / 4;
    give(&rs.buyer, &l0, va.id(), p).await?;
    let p1 = env.ft_balance(&l1, rs.buyer.id()).await? / 4;
    give(&rs.buyer, &l1, vc.id(), p1).await?;
    pays(&va, &l0, p, 20).await?;
    pays(&vc, &l1, p1, 0).await?;
    let (q, q1) = (rs_quote(env, &l0, p).await?, rs_quote(env, &l1, p1).await?);
    let first = route_ops(&rs.env, &[&l0], shape_a(&rs, va.id(), SLOW, &l0, p, q / 2, q / 4)).await?;
    let mut second = shape_a(&rs, vc.id(), LEG, &l1, p1, q1 / 2, q1 / 4);
    second["Route"]["token_in"] = json!(y.id());
    let second = route_ops(&rs.env, &[&l1], second).await?;
    let tx = exec_async(&rs, first, "b1").await?;
    delayed(&va, &tx).await?;
    assert_ne!(measure_lock(env, &ta).await?, Value::Null, "the first measures");
    let y0 = env.ft_balance(y.id(), &ta).await?;
    let r = exec(&rs, second.clone(), "b2", ATTACH).await?;
    let f = format!("{:?}", r.failures());
    assert!(f.contains("E_Q_BUSY"), "{f}");
    assert!(
        r.logs().iter().any(|l| l.contains(r##""q":"#wnear_out""##)),
        "refused on the measure lock: {:?}",
        r.logs()
    );
    assert_eq!(env.ft_balance(y.id(), &ta).await?, y0, "nothing moved");
    env.worker.fast_forward(25).await?;
    let done = logged_event(&tx, "settled").await?;
    landed(&done, &ta);
    assert_eq!(measure_lock(env, &ta).await?, Value::Null);
    let r = exec(&rs, second, "b3", ATTACH).await?;
    landed(&r, &ta);
    assert_eq!(events(&r, "refund_unwrapped").len(), 1, "{:?}", r.logs());
    Ok(())
}

/// B4 (plan §2.4, spec §2.3 step 7): the measure lock is in the route's lock set. Layer 1's venue holds its resolve past
/// LOCK_TTL_BLOCKS (300): at layer 1's callback the locks the execute took (l0 and the measure window) are gone, so
/// the route stops as for any lost lock: l0 held `lock_lost` at credited, the RevShare sell never sent, nothing
/// measured or unwrapped, wNEAR untouched. Red before B4: E_ROUTE_NOT_BUILT.
#[tokio::test]
async fn route_measure_lock_lost() -> Result<()> {
    let rs = rs_env(&["va"], 20 * NEAR, 40 * NEAR).await?;
    let (env, ta, l0) = (&rs.env, rs.ta.clone(), rs.l0.clone());
    let va = venue(env, "va", &[&rs.x], &[&l0], &rs.buyer).await?;
    let p = env.ft_balance(&l0, rs.buyer.id()).await? / 4;
    give(&rs.buyer, &l0, va.id(), p).await?;
    pays(&va, &l0, p, 300).await?;
    let held = hold_wnear(&rs, NEAR / 100).await?;
    let q = rs_quote(env, &l0, p).await?;
    let ops = route_ops(&rs.env, &[&l0], shape_a(&rs, va.id(), SLOW, &l0, p, q / 2, q / 4)).await?;
    let tx = exec_async(&rs, ops, "ll").await?;
    delayed(&va, &tx).await?;
    env.worker.fast_forward(300).await?;
    let r = logged_event(&tx, "settled").await?;
    landed(&r, &ta);
    let h = events(&r, "route_held");
    assert_eq!(h.len(), 1, "{:?}", r.logs());
    assert_eq!(
        (h[0]["id"].as_str(), num(&h[0], "amount"), h[0]["reason"].as_str()),
        (Some("ll:1"), p, Some("lock_lost"))
    );
    let names = print_calls(env, &r, &ta, "ll").await?;
    assert!(!names.contains(&"on_wnear_credited".to_string()), "nothing measured: {names:?}");
    assert!(events(&r, "refund_unwrapped").is_empty());
    assert_eq!(env.ft_balance(&l0, &ta).await?, p, "the l0 is in the wallet, never sold");
    assert_eq!(env.ft_balance(env.wrap.id(), &ta).await?, held);
    assert_eq!(measure_lock(env, &ta).await?, Value::Null);
    Ok(())
}

// ================================================================================================= RS7, second shape

const PATATA_PAD: &str = "patata-monster.near";
const PATATA_PAD_HASH: &str = "HKXkvQaFLw9F3d44c29w8WJAjbcGcr6iuSbXFsV16v9S";
const POOP: &str = "poop.patata-monster.near";
const PATATA: &str = "patata.gaypad.j1-racing.near";

/// RS7's second shape (S7, B3 ruling 5, carried to B4): a curve sell -> Q -> classic. The Q-paid curve is the REAL
/// Aidols-family pad patata-monster.near (its mainnet wasm pinned, its state and its token poop's and its quote
/// PATATA's from the committed snapshots, as venues_aidols.rs `venues_aidols_patata`), whose sell pays PATATA (Q) by
/// `ft_transfer`: layer 1 sells poop for Q (CurveSell, the same layer-1 arm RS7's first shape runs: an Exact leg into a
/// measured middle, Q's balance read before and after), layer 2 trades all the Q on a classic venue (a mock Rhea
/// classic venue) for MEME. Token -> token: no fee; every Q the sell paid traded on, nothing held, every lock freed.
#[tokio::test]
async fn rs7_curve_sell_q_classic() -> Result<()> {
    let extra = vec![
        json!({"id": vid("vq"), "kind": "RheaClassic"}),
        json!({"id": PATATA_PAD, "kind": {"AidolsCurve": "Patata"}}),
    ];
    let env = Env::new_with_dexes(account_wasm(), None, extra).await?;
    let fac = venues_common::import_mainnet(&env.worker, PATATA_PAD, Some(PATATA_PAD_HASH)).await?;
    venues_common::import_mainnet(&env.worker, POOP, None).await?;
    let q = venues_common::import_mainnet(&env.worker, PATATA, None).await?;
    let (poop, qid): (AccountId, AccountId) = (POOP.parse()?, q.id().clone());
    let u = env.user("rs7b", 20 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let reg = |who: AccountId, t: AccountId| {
        let root = env.root.clone();
        async move {
            ok(root
                .call(&t, "storage_deposit")
                .args_json(json!({"account_id": who, "registration_only": true}))
                .deposit(NearToken::from_millinear(13))
                .transact()
                .await?)
        }
    };
    reg(ta.clone(), qid.clone()).await?;
    let a = (500 * 10u128.pow(24)).min(env.ft_balance(&qid, fac.id()).await? / 10);
    ok(fac
        .as_account()
        .call(&qid, "ft_transfer")
        .args_json(json!({"receiver_id": ta, "amount": a.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let g = (150 * TGAS).to_string();
    let quote = |input: &AccountId, output: &AccountId, amount: u128| {
        let (w, f) = (env.worker.clone(), fac.id().clone());
        let (i, o) = (input.clone(), output.clone());
        async move {
            let v: Value = w
                .view(&f, "emulate_swap")
                .args_json(json!({"input_token": i, "output_token": o, "amount": amount.to_string()}))
                .await?
                .json()?;
            anyhow::Ok(v[0].as_str().ok_or_else(|| anyhow!("emulate_swap: {v}"))?.parse::<u128>()?)
        }
    };
    // the account buys poop with its Q (the pad's own CurveBuy), then routes it back to Q and on to MEME
    let qb = quote(&qid, &poop, a).await?;
    let buy = json!([{"StorageDeposit": {"token": POOP, "amount": "1250000000000000000000"}},
        {"CurveBuy": {"venue": PATATA_PAD, "market": POOP, "quote": PATATA, "amount": a.to_string(),
        "min_out": (qb * 99 / 100).to_string(), "gas": g}}]);
    ok(exec_on(&env, &u, buy, "rs7b-buy").await?)?;
    let got = env.ft_balance(&poop, &ta).await?;
    assert!(got >= qb * 99 / 100, "bought {got} of {qb}");
    let vq = sub(&env.root, "vq", 30 * NEAR).await?.deploy(&out("mock_venue")).await?.into_result()?;
    ok(vq.call("new").transact().await?)?;
    reg(vq.id().clone(), qid.clone()).await?;
    mint(&env.meme, vq.id(), 50 * U).await?;
    pays(&vq, env.meme.id(), 50 * U, 0).await?;
    let sell = got / 2;
    let q_out = quote(&poop, &qid, sell).await?;
    let min_q = q_out * 99 / 100;
    let op = route(
        &poop,
        sell,
        1,
        env.meme.id(),
        vec![
            (
                vec![ex(
                    json!({"CurveSell": {"venue": PATATA_PAD, "market": POOP, "quote": PATATA, "amount": "0",
                        "min_out": "0", "gas": g}}),
                    1,
                    sell,
                    min_q,
                )],
                vec![mid(&qid, min_q, q_out * 2)],
            ),
            (vec![sh(rhea(vq.id(), 1, env.meme.id(), LEG), 1, 0, 10_000, 1, min_q)], vec![]),
        ],
    );
    let m0 = env.ft_balance(env.meme.id(), &ta).await?;
    let f0 = env.near_balance(env.fees.id()).await?;
    let r = exec_on(&env, &u, route_ops(&env, &[&qid, env.meme.id()], op).await?, "rs7b").await?;
    landed(&r, &ta);
    print_calls(&env, &r, &ta, "rs7b").await?;
    assert!(events(&r, "route_held").is_empty(), "{:?}", r.logs());
    assert_eq!(events(&r, "route_done").len(), 1, "{:?}", r.logs());
    let s = &events(&r, "settled")[0];
    assert_eq!((num(s, "used"), num(s, "fee")), (sell, 0), "token -> token: no fee");
    assert_eq!(env.near_balance(env.fees.id()).await?, f0);
    assert_eq!(env.ft_balance(&poop, &ta).await?, got - sell);
    assert_eq!(env.ft_balance(&qid, &ta).await?, 0, "every Q the sell paid traded on");
    assert_eq!(env.ft_balance(env.meme.id(), &ta).await? - m0, 50 * U, "MEME bought with the Q");
    for t in [&qid, &poop] {
        let l: Value = env.worker.view(&ta, "get_q_lock").args_json(json!({"q": t})).await?.json()?;
        assert_eq!(l, Value::Null, "{t} still locked");
    }
    // GF-R8 (B5, CTO ruling 3): the same shape at its searched need, on a full seen-id table: one TGas under it E_GAS
    // with nothing moved, at it every route callback within half its budget at 2.0 MB. Each try that lands sells a
    // quarter of the first buy (the pad panics "Too small swap" on a sell worth at most its flat 30 PATATA fee, read
    // from mainnet emulate_swap on 27 Nov; 1/64 of the first buy was under it), from four more buys of the first's
    // size (one buy of 4x it is refused "Buy amount is not allowed", sandbox 27 Nov 13:27Z), its bounds wide enough
    // for the pad's price to move between tries
    mint(&env.meme, vq.id(), 1_000 * U).await?;
    ok(fac
        .as_account()
        .call(&qid, "ft_transfer")
        .args_json(json!({"receiver_id": ta, "amount": (4 * a).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    for i in 2..=5 {
        let qb = quote(&qid, &poop, a).await?;
        let buy = json!([{"CurveBuy": {"venue": PATATA_PAD, "market": POOP, "quote": PATATA,
            "amount": a.to_string(), "min_out": (qb * 99 / 100).to_string(), "gas": g}}]);
        ok(exec_on(&env, &u, buy, &format!("rs7b-buy{i}")).await?)?;
    }
    let s = got / 4;
    let qs = quote(&poop, &qid, s).await?;
    let op = route(
        &poop,
        s,
        1,
        env.meme.id(),
        vec![
            (
                vec![ex(
                    json!({"CurveSell": {"venue": PATATA_PAD, "market": POOP, "quote": PATATA, "amount": "0",
                        "min_out": "0", "gas": g}}),
                    1,
                    s,
                    qs / 2,
                )],
                vec![mid(&qid, qs / 2, qs * 4)],
            ),
            (vec![sh(rhea(vq.id(), 1, env.meme.id(), LEG), 1, 0, 10_000, 1, qs)], vec![]),
        ],
    );
    let ops = route_ops(&env, &[&qid, env.meme.id()], op).await?;
    let need = smallest_attach((&env, &u), &ops, "r8b", (200, ATTACH)).await?;
    let r = at_the_need((&env, &u), &ops, "r8b", need, &[&qid, &poop, env.meme.id()]).await?;
    assert!(events(&r, "route_held").is_empty(), "{:?}", r.logs());
    burns_within((&env, &ta), "GF-R8 curve sell -> Q -> classic", &r, &[(2, 1)], 1).await?;
    assert_eq!(
        need,
        file_need("gf_r8_curve_sell_q_classic"),
        "the file's need (ta-chain-gas.json route.shapes)"
    );
    Ok(())
}

// ============================================================================================ at the need, budgets

/// The smallest attach (TGas) in `lo..=hi` `execute` accepts for `ops` (not refused E_GAS), by bisection (v170_route_mids.rs
/// `smallest_attach`); each try that lands trades.
async fn smallest_attach(
    (env, u): (&Env, &User),
    ops: &Value,
    tag: &str,
    (mut lo, mut hi): (u64, u64),
) -> Result<u64> {
    let mut best = None;
    let mut i = 0;
    while lo <= hi {
        let m = (lo + hi) / 2;
        i += 1;
        // a full seen-id table at every try (B5: each landed execute adds an unexpired id)
        ceiling::seen_full(&env.worker, &u.account).await?;
        let r = exec_at(env, u, ops.clone(), &format!("{tag}-s{i}"), m).await?;
        println!("SEARCH {tag}{i} at {m} TGas: {}", if r.is_success() { "landed" } else { "refused" });
        if r.is_success() {
            landed(&r, &u.account);
            best = Some(m);
            hi = m - 1;
        } else {
            let f = format!("{:?}", r.failures());
            assert!(f.contains("E_GAS"), "{tag} at {m} TGas: refused for another reason: {f}");
            lo = m + 1;
        }
    }
    best.ok_or_else(|| anyhow!("{tag}: no attach accepted up to the bound"))
}

/// What the account holds of `tokens` and in NEAR (liquid).
async fn holdings((env, u): (&Env, &User), tokens: &[&AccountId]) -> Result<Vec<u128>> {
    let mut v = vec![liquid(env, &u.account).await?];
    for t in tokens {
        v.push(env.ft_balance(t, &u.account).await?);
    }
    Ok(v)
}

/// One TGas under the need (`need` = the smallest accepted attach) is E_GAS with nothing of `tokens` moved; at the need
/// the route lands with no receipt of the account failing (the W39 pattern). Returns the landed result.
async fn at_the_need(
    (env, u): (&Env, &User),
    ops: &Value,
    tag: &str,
    need: u64,
    tokens: &[&AccountId],
) -> Result<ExecutionFinalResult> {
    env.worker.fast_forward(3).await?;
    let before = holdings((env, u), tokens).await?;
    // B5: at a full seen-id table (the execute's worst; the callbacks read none)
    ceiling::seen_full(&env.worker, &u.account).await?;
    fails_with(&exec_at(env, u, ops.clone(), &format!("{tag}-short"), need - 1).await?, "E_GAS");
    env.worker.fast_forward(3).await?;
    let after = holdings((env, u), tokens).await?;
    assert_eq!(after[1..], before[1..], "{tag}: nothing moved below the need");
    ceiling::seen_full(&env.worker, &u.account).await?;
    let r = exec_at(env, u, ops.clone(), tag, need).await?;
    landed(&r, &u.account);
    println!(
        "NEED {tag}: {need} TGas (one under: E_GAS), burnt {:.3} TGas in all",
        r.total_gas_burnt.as_gas() as f64 / 1e12
    );
    Ok(r)
}

/// C70-42 B5: a shape's need from contracts/ta-chain-gas.json (the 1.7.0 entry's `route.shapes.<name>.need`), the
/// file a client prices a route from, held to what the search finds (v170_route_gas.rs `file_need`).
fn file_need(name: &str) -> u64 {
    let p = format!("{}/../ta-chain-gas.json", env!("CARGO_MANIFEST_DIR"));
    let f: Value =
        serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"))).unwrap();
    f["1.7.0"]["route"]["shapes"][name]["need"]
        .as_u64()
        .unwrap_or_else(|| panic!("no route.shapes.{name}.need"))
}

/// Loading a 2.0 MB wasm (WASM_MAX_BYTES), TGas (v170_route_mids.rs `load_2mb`).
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

/// A constant `pub const <name>: u64 = <n> * TGAS;` of chain/route.rs, in TGas.
fn route_const(name: &str) -> u64 {
    let p = format!("{}/../trading-account/src/chain/route.rs", env!("CARGO_MANIFEST_DIR"));
    let src = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let pre = format!("pub const {name}: u64 = ");
    let v = src
        .lines()
        .find_map(|l| l.strip_prefix(&pre)?.strip_suffix(';'))
        .unwrap_or_else(|| panic!("no {name}"));
    match v.strip_suffix(" * TGAS") {
        Some(n) => n.parse().unwrap_or_else(|_| panic!("{name} = {v}")),
        None if v == "TGAS" => 1,
        None => panic!("{name} = {v}: not <n> * TGAS"),
    }
}

/// B3's 2x rule on this row's route callbacks, with loading at 2.0 MB: each `on_route_layer` within half its budget
/// (chain/route.rs `gas_route_layer_cb`: BURN_ROUTE_LAYER_BASE + per leg (`shape`: the legs it reads + the most a later
/// layer sends) + per middle + CB_MARGIN 2), `on_route_settled` within half of its (BURN_ROUTE_SETTLED + per leg of
/// the last layer + 2), as v170_route_mids.rs `burns_within`.
async fn burns_within(
    (env, ta): (&Env, &AccountId),
    what: &str,
    r: &ExecutionFinalResult,
    shape: &[(u64, u64)],
    last: u64,
) -> Result<()> {
    let gap = load_gap();
    let mut k = 0;
    let mut over = vec![];
    for c in ceiling::calls_on(&env.worker, r, ta, ta).await? {
        let b = c.burnt + gap;
        let budget = match c.method.as_str() {
            "on_route_layer" => {
                let (l, m) = shape[k];
                k += 1;
                load_2mb()
                    + (route_const("BURN_ROUTE_LAYER_BASE")
                        + l * route_const("BURN_ROUTE_LAYER_PER_LEG")
                        + m * route_const("BURN_ROUTE_PER_MID")) as f64
                    + 2.0
            }
            "on_route_settled" => {
                load_2mb()
                    + (route_const("BURN_ROUTE_SETTLED") + last * route_const("BURN_ROUTE_PER_LEG")) as f64
                    + 2.0
            }
            // C70-42 B5: the route_end tail (a measured route's settle, chain/exec.rs `route_end`): its own budget is
            // a settle's, GAS_CALLBACK (the hop's gas rides beside it), loading included
            "on_wnear_credited" => ceiling::gas_callback() as f64,
            _ => continue,
        };
        println!(
            "GF {what}: {} {b:.3} TGas at 2.0 MB, budget {budget:.3}, half {:.3}",
            c.method,
            budget / 2.0
        );
        if b > budget / 2.0 {
            over.push(format!("{} {b:.3} > half its budget {budget:.3}", c.method));
        }
    }
    assert!(over.is_empty(), "{what}: {over:?}");
    Ok(())
}

/// B2 ruling 4 (its red row turns green) on the sandbox: the ONE-layer route whose leg pays token_out in forced wNEAR
/// (l0 -> wNEAR by the REAL RevShare sell, `on_route_settled`'s one-layer branch reading the wNEAR before as the
/// execute's last result), beside a classic leg selling as much l0 for wNEAR it pays by `ft_transfer` (the mock; a
/// route has two legs at least, rule 3). At the smallest attach accepted (one TGas under it E_GAS, nothing moved): both
/// credits measured and unwrapped once (the pad's quote at that state + the mock's 0.5 N), the account's 0.01 N of
/// wNEAR never moves, the measure lock freed, `on_route_settled` within half its budget at 2.0 MB. Red before B4:
/// E_ROUTE_NOT_BUILT.
#[tokio::test]
async fn route_revshare_one_layer_measured() -> Result<()> {
    let rs = rs_env(&["vw"], 20 * NEAR, 40 * NEAR).await?;
    let (env, ta, l0) = (&rs.env, rs.ta.clone(), rs.l0.clone());
    let vw = venue(env, "vw", &[&rs.x], &[&l0], &rs.buyer).await?;
    let w = NEAR / 2;
    ok(vw
        .as_account()
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(10 * w))
        .transact()
        .await?)?;
    pays(&vw, env.wrap.id(), w, 0).await?;
    register(env, &rs.buyer, &l0, &ta).await?;
    let p = env.ft_balance(&l0, rs.buyer.id()).await? / 32;
    give(&rs.buyer, &l0, &ta, 20 * p).await?;
    let held = hold_wnear(&rs, NEAR / 100).await?;
    let q0 = rs_quote(env, &l0, p).await?;
    let op = route(
        &l0,
        2 * p,
        q0 / 8 + w / 4,
        env.wrap.id(),
        vec![(
            vec![ex(rs_sell(&l0), 0, p, q0 / 4), ex(rhea(vw.id(), 1, env.wrap.id(), LEG), 0, p, w / 2)],
            vec![],
        )],
    );
    let ops = json!([op]);
    let need = smallest_attach((&rs.env, &rs.u), &ops, "one", (100, ATTACH)).await?;
    assert_eq!(need, file_need("revshare_one_layer"), "the file's need (ta-chain-gas.json route.shapes)");
    let q = rs_quote(env, &l0, p).await?;
    let l_before = env.ft_balance(&l0, &ta).await?;
    let r = at_the_need((&rs.env, &rs.u), &ops, "one", need, &[&l0, env.wrap.id()]).await?;
    let names = print_calls(env, &r, &ta, "one").await?;
    for m in ["on_route_settled", "on_wnear_credited", "on_refund_unwrapped"] {
        assert!(names.contains(&m.to_string()), "{m} never ran: {names:?}");
    }
    assert!(!names.contains(&"on_route_layer".to_string()), "one layer: {names:?}");
    let u = events(&r, "refund_unwrapped");
    assert_eq!(u.len(), 1, "{:?}", r.logs());
    assert_eq!((num(&u[0], "amount"), u[0]["ok"].as_bool()), (q + w, Some(true)), "both credits, once");
    assert_eq!(
        env.ft_balance(env.wrap.id(), &ta).await?,
        held,
        "no wNEAR left from the route; the held stays"
    );
    assert_eq!(l_before - env.ft_balance(&l0, &ta).await?, 2 * p, "2p of l0 sold");
    assert_eq!(measure_lock(env, &ta).await?, Value::Null, "the measure lock freed");
    burns_within((&rs.env, &rs.ta), "one-layer RevShare", &r, &[], 2).await?;
    Ok(())
}

/// B4 at the need: shape A (X -> l0 -> RevShare wNEAR) at the smallest attach accepted, one TGas under it E_GAS with
/// nothing moved; at it the credit is unwrapped exactly, the held wNEAR stays, and `on_route_layer` (which now also
/// checks and renews the measure lock) and `on_route_settled` (which now schedules the after view and
/// `on_wnear_credited`) are each within half their budgets at 2.0 MB.
#[tokio::test]
async fn route_revshare_last_at_the_need() -> Result<()> {
    let rs = rs_env(&["va"], 20 * NEAR, 40 * NEAR).await?;
    let (env, ta, l0) = (&rs.env, rs.ta.clone(), rs.l0.clone());
    let va = venue(env, "va", &[&rs.x], &[&l0], &rs.buyer).await?;
    let p = env.ft_balance(&l0, rs.buyer.id()).await? / 16;
    give(&rs.buyer, &l0, va.id(), 10 * p).await?;
    pays(&va, &l0, p, 0).await?;
    let held = hold_wnear(&rs, NEAR / 100).await?;
    let q0 = rs_quote(env, &l0, p).await?;
    let ops = route_ops(&rs.env, &[&l0], shape_a(&rs, va.id(), LEG, &l0, p, q0 / 4, q0 / 8)).await?;
    let need = smallest_attach((&rs.env, &rs.u), &ops, "need", (200, ATTACH)).await?;
    assert_eq!(need, file_need("revshare_last_shape_a"), "the file's need (ta-chain-gas.json route.shapes)");
    let q = rs_quote(env, &l0, p).await?;
    let r = at_the_need((&rs.env, &rs.u), &ops, "need", need, &[rs.x.id(), &l0, env.wrap.id()]).await?;
    let names = print_calls(env, &r, &ta, "need").await?;
    for m in ["on_route_layer", "on_route_settled", "on_wnear_credited", "on_refund_unwrapped"] {
        assert!(names.contains(&m.to_string()), "{m} never ran: {names:?}");
    }
    let u = events(&r, "refund_unwrapped");
    assert_eq!((u.len(), num(&u[0], "amount")), (1, q), "exactly the pad's credit: {:?}", r.logs());
    assert_eq!(env.ft_balance(env.wrap.id(), &ta).await?, held);
    assert_eq!(measure_lock(env, &ta).await?, Value::Null);
    burns_within((&rs.env, &rs.ta), "RevShare last layer", &r, &[(2, 1)], 1).await?;
    Ok(())
}

/// B4: a last layer with the RevShare leg and a second leg paying token_out in wNEAR by `ft_transfer` (a classic
/// venue that doesn't unwrap: the mock, 3 N of wNEAR for MEME). The measure window covers the whole route (the before
/// beside layer 1, the after at the settle), so the settle unwraps both credits, once, together; the 2 N of wNEAR the
/// account held before never moves.
#[tokio::test]
async fn route_mixed_two_wnear_legs() -> Result<()> {
    let rs = rs_env(&["va", "vb", "vw"], 20 * NEAR, 40 * NEAR).await?;
    let (env, ta, l0) = (&rs.env, rs.ta.clone(), rs.l0.clone());
    let meme = env.meme.id().clone();
    let va = venue(env, "va", &[&rs.x], &[&l0], &rs.buyer).await?;
    let vb = venue(env, "vb", &[&rs.x], &[&l0], &rs.buyer).await?;
    let vw = venue(env, "vw", &[&rs.x], &[&l0], &rs.buyer).await?;
    let p = env.ft_balance(&l0, rs.buyer.id()).await? / 4;
    give(&rs.buyer, &l0, va.id(), p).await?;
    pays(&va, &l0, p, 0).await?;
    let m = 1_000 * U;
    mint(&env.meme, vb.id(), m).await?;
    pays(&vb, &meme, m, 0).await?;
    let w = 3 * NEAR;
    ok(vw
        .as_account()
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(w))
        .transact()
        .await?)?;
    pays(&vw, env.wrap.id(), w, 0).await?;
    let held = hold_wnear(&rs, 2 * NEAR).await?;
    let q = rs_quote(env, &l0, p).await?;
    let op = route(
        rs.x.id(),
        200 * U,
        (q / 2 + w / 2) * 9 / 10,
        env.wrap.id(),
        vec![
            (
                vec![
                    ex(rhea(va.id(), 1, &l0, LEG), 1, 100 * U, p * 9 / 10),
                    ex(rhea(vb.id(), 2, &meme, LEG), 2, 100 * U, m * 9 / 10),
                ],
                vec![mid(&l0, p * 9 / 10, p * 11 / 10), mid(&meme, m * 9 / 10, m * 11 / 10)],
            ),
            (
                vec![
                    sh(rs_sell(&l0), 1, 0, 10_000, q / 2, p),
                    sh(rhea(vw.id(), 3, env.wrap.id(), LEG), 2, 0, 10_000, w / 2, m),
                ],
                vec![],
            ),
        ],
    );
    let ops = route_ops(&rs.env, &[&l0, &meme], op).await?;
    let r = exec(&rs, ops, "w2", ATTACH).await?;
    landed(&r, &ta);
    print_calls(env, &r, &ta, "w2").await?;
    assert!(events(&r, "route_held").is_empty(), "{:?}", r.logs());
    let u = events(&r, "refund_unwrapped");
    assert_eq!(u.len(), 1, "one unwrap: {:?}", r.logs());
    assert_eq!((num(&u[0], "amount"), u[0]["ok"].as_bool()), (q + w, Some(true)), "both credits, once");
    assert_eq!(env.ft_balance(env.wrap.id(), &ta).await?, held, "the held wNEAR never moves");
    assert_eq!(measure_lock(env, &ta).await?, Value::Null);
    Ok(())
}
