//! Card queue-contract, TA 1.7.0 C70-42 slice B, B3: routes with middles (`Op::Route` over several layers) end to end
//! on a device, in the sandbox (docs/contracts/ta-170-route-op.md §2.2-§2.5, §4.2, §8.2 S3-S13, S14-S33's device rows,
//! S34, S35, S37; the B3 plan row and the CTO's rulings of 26 Nov). Venues:
//! - REAL wrap.near, Rhea classic (v2.ref-finance.near) and Rhea DCL (dclv2.ref-labs.near's live code) where a row
//!   names them (RS5, RS10, RS37), and the REAL Shards template (RS7);
//! - mock-venue contracts registered as Rhea classic venues (`v<i>.test.near`): the trading account sends them the
//!   same typed `RheaSwap` legs (lowered to `ft_transfer_call` with the built Rhea message) and each pays a set amount
//!   of its output token, reports a set unused part, or holds its resolve for a set number of blocks (`delay`);
//! - mock-venue at env.plach (the Plach entry) for a Plach last layer (§10 Q2: a Plach leg never pays a middle).
//!
//! Middles and token_out are mock_ft tokens (`q`, `r`, `s`, `t`) or MEME. Each row asserts what the account holds
//! after, its events, its fee, that no receipt of the account failed, and that every `on_route_layer` burns at most half
//! its budget at 2.0 MB (`gas_route_layer_cb`, constants read from chain/route.rs).
//!
//! Account wasm: NT_ACCOUNT_WASM, else out/trading_account.wasm (`./build.sh` first).
//!
//!   cargo test --test v170_route_mids -- --test-threads 4 --nocapture
use anyhow::Result;
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{AccountId, Contract};
use serde_json::{json, Value};

/// A unit of a mock token (18 decimals).
const U: u128 = 1_000_000_000_000_000_000;
/// A mock venue leg's gas (its `ft_on_transfer` attaches 40 TGas to its payout), and a delayed one's.
const LEG: u64 = 80;
const SLOW: u64 = 150;
const XYK: &str = "slimedragon.near/xyk";

fn account_wasm() -> Option<Vec<u8>> {
    std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"))
}

fn vid(name: &str) -> String {
    format!("{name}.test.near")
}

/// The env with mock venues `venues` registered as Rhea classic venues (they are deployed by `venue`).
async fn mids_env(venues: &[&str], wasm: Option<Vec<u8>>) -> Result<Env> {
    let extra = venues.iter().map(|v| json!({"id": vid(v), "kind": "RheaClassic"})).collect();
    let env = Env::new_with_dexes(wasm.or_else(account_wasm), None, extra).await?;
    assert_eq!(env.root.id().as_str(), "test.near", "the venues' ids are under the sandbox root");
    Ok(env)
}

async fn token(env: &Env, name: &str) -> Result<Contract> {
    let t = sub(&env.root, name, 20 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(t.call("new").transact().await?)?;
    Ok(t)
}

async fn mint(t: &Contract, to: &AccountId, amount: u128) -> Result<()> {
    ok(t.call("mint").args_json(json!({"account_id": to, "amount": amount.to_string()})).transact().await?)
}

/// A mock venue `name`, registered on wNEAR and on every token of `tokens`.
async fn venue(env: &Env, name: &str, tokens: &[&Contract]) -> Result<Contract> {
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
        mint(t, v.id(), 0).await?;
    }
    mint(&env.meme, v.id(), 0).await?;
    Ok(v)
}

/// mock-venue at env.plach (the Plach entry), registered on `tokens`.
async fn plach_venue(env: &Env, tokens: &[&Contract]) -> Result<Contract> {
    env.root.transfer_near(env.plach.id(), NearToken::from_near(20)).await?.into_result()?;
    let v = env.plach.deploy(&out("mock_venue")).await?.into_result()?;
    ok(v.call("new").transact().await?)?;
    for t in tokens {
        mint(t, v.id(), 0).await?;
    }
    mint(&env.meme, v.id(), 0).await?;
    Ok(v)
}

/// The venue pays `pay` of `out` (minted to it here) for whatever it is sent, reporting `unused` of it unused;
/// `blocks` > 0: mode `delay` (the resolve held that many blocks).
async fn pays(v: &Contract, out: &Contract, pay: u128, unused: u128, blocks: u64) -> Result<()> {
    mint(out, v.id(), pay).await?;
    let mode = if blocks > 0 { "delay" } else { "transfer" };
    ok(v.call("set")
        .args_json(
            json!({"mode": mode, "out": out.id(), "pay": pay.to_string(), "unused": unused.to_string(),
            "refund": "0", "blocks": blocks.to_string()}),
        )
        .transact()
        .await?)
}

/// A typed Rhea classic body on venue `v` (pool `pool`), paying `tout`.
fn rhea(v: &AccountId, pool: u64, tout: &AccountId, tgas: u64) -> Value {
    json!({"RheaSwap": {"dex": v, "hops": [{"pool_id": pool, "token_out": tout}], "gas": (tgas * TGAS).to_string()}})
}

/// A typed Plach body (one xyk swap) on env.plach.
fn plach(env: &Env, tin: &AccountId, tout: &AccountId, tgas: u64) -> Value {
    json!({"PlachSwap": {"dex": env.plach.id(), "swaps": [{"dex_id": XYK, "message": "AQAAAA==",
        "asset_in": format!("nep141:{tin}"), "asset_out": format!("nep141:{tout}")}], "min_out": "0",
        "gas": (tgas * TGAS).to_string()}})
}

fn ex(body: Value, to: u8, amount: u128, min: u128) -> Value {
    json!({"leg": body, "from": 0, "to": to, "input": {"Exact": {"amount": amount.to_string(), "min_out": min.to_string()}}})
}

/// A share leg: `bps` of middle `from`, at least `out` per `per` of what it is sent.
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
    tout: &AccountId,
    min_final: u128,
    layers: Vec<(Vec<Value>, Vec<Value>)>,
) -> Value {
    let layers: Vec<Value> =
        layers.into_iter().map(|(legs, mids)| json!({"legs": legs, "mids": mids})).collect();
    json!({"Route": {"token_in": tin, "amount": amount.to_string(), "token_out": tout,
        "min_final": min_final.to_string(), "layers": layers}})
}

/// A NEAR buy's ops: `near` wrapped, each of `regs` registered (C70-85: every middle and token_out), the route.
fn buy(near: u128, regs: &[&AccountId], op: Value) -> Value {
    let mut ops = vec![json!({"NearDeposit": {"amount": near.to_string()}})];
    for t in regs {
        ops.push(json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}}));
    }
    ops.push(op);
    Value::Array(ops)
}

async fn exec(env: &Env, u: &User, ops: Value, id: &str, tgas: u64) -> Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    env.exec_tgas(&u.device, &u.account, ops, id, 60 * NEAR, exp, tgas).await
}

/// The execute sent and left running (a delayed venue holds it): its status, to poll.
async fn exec_async(
    env: &Env,
    u: &User,
    ops: Value,
    id: &str,
) -> Result<near_workspaces::operations::TransactionStatus> {
    let exp = env.now_ns().await? + 60_000_000_000;
    Ok(u.device
        .call(&u.account, "execute")
        .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(),
            "max_in_yocto": (60 * NEAR).to_string()}))
        .gas(Gas::from_tgas(1000))
        .transact_async()
        .await?)
}

/// Waits until the delayed venue `v`'s loop runs (its `delay_until` is set); a failed execute ends the wait.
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

/// The finished transaction (its `settled` logged).
async fn finished(tx: &near_workspaces::operations::TransactionStatus) -> Result<ExecutionFinalResult> {
    logged_event(tx, "settled").await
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

/// (id, amount, reason) of each `route_held`.
fn holds(r: &ExecutionFinalResult) -> Vec<(String, u128, String)> {
    events(r, "route_held")
        .iter()
        .map(|h| {
            (
                h["id"].as_str().unwrap().to_string(),
                h["amount"].as_str().unwrap().parse().unwrap(),
                h["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn fee_of(x: u128) -> u128 {
    (x / 10_000) * FEE_BPS + (x % 10_000) * FEE_BPS / 10_000
}

/// The execute landed and no receipt of the account failed (a venue's refusal is the venue's).
fn landed(r: &ExecutionFinalResult, ta: &AccountId) {
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    let own: Vec<_> = r.receipt_failures().into_iter().filter(|f| f.executor_id == *ta).collect();
    assert!(own.is_empty(), "a receipt of the account failed: {own:?} {:?}", r.logs());
}

async fn lock_of(env: &Env, ta: &AccountId, t: &AccountId) -> Result<Value> {
    Ok(env.worker.view(ta, "get_q_lock").args_json(json!({"q": t})).await?.json()?)
}

/// Every route lock of `tokens` free.
async fn all_free(env: &Env, ta: &AccountId, tokens: &[&AccountId]) -> Result<()> {
    for t in tokens {
        assert_eq!(lock_of(env, ta, t).await?, Value::Null, "{t} still locked");
    }
    Ok(())
}

async fn height(env: &Env) -> Result<u64> {
    Ok(env.worker.view_block().await?.height())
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

/// S-DEPTH-k: prints every receipt's N+k and returns the settle's (the account's receipt logging `settled`).
async fn s_depth(env: &Env, row: &str, what: &str, r: &ExecutionFinalResult, ta: &AccountId) -> Result<u64> {
    let d = depth(env, r).await?;
    println!("=== {row} {what}");
    for (k, ex, g, l) in &d {
        println!("  N+{k:<2} {ex:<34} {g:>6.2} TGas  {}", l.chars().take(110).collect::<String>());
    }
    let s = d.iter().filter(|x| x.1 == ta.as_str() && x.3.contains("\"settled\"")).map(|x| x.0).max();
    let s = s.unwrap_or_else(|| panic!("{what}: no settle"));
    println!("{row} {what}: settled N+{s} (the two-leg Chain's anchor: N+10, v170_chains.rs depth_chain_buy_and_sell)");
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

/// The account's receipts of `r`, in execution order: (method, attached TGas, burn TGas with loading at 2.0 MB).
async fn own_burns(env: &Env, r: &ExecutionFinalResult, ta: &AccountId) -> Result<Vec<(String, f64, f64)>> {
    let gap = load_gap();
    Ok(pages::receipt_gas(env, r, ta)
        .await?
        .into_iter()
        .filter(|(to, ..)| to == ta.as_str())
        .map(|(_, m, att, burnt)| (m, att, burnt + gap))
        .collect())
}

/// A trading-account constant `pub const <name>: u64 = <n> * TGAS;` (or `= TGAS;`) in chain/route.rs, in TGas.
fn route_const(name: &str) -> u64 {
    let p = format!("{}/../trading-account/src/chain/route.rs", env!("CARGO_MANIFEST_DIR"));
    let src = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let pre = format!("pub const {name}: u64 = ");
    let mut hits = src.lines().filter_map(|l| l.strip_prefix(&pre)?.strip_suffix(';'));
    let v = hits.next().unwrap_or_else(|| panic!("no `{pre}...;`"));
    assert!(hits.next().is_none(), "{name} twice");
    match v.strip_suffix(" * TGAS") {
        Some(n) => n.parse().unwrap_or_else(|_| panic!("{name} = {v}")),
        None if v == "TGAS" => 1,
        None => panic!("{name} = {v}: not <n> * TGAS"),
    }
}

/// `on_route_layer`'s budget for `legs` legs and `mids` middles (chain/route.rs `gas_route_layer_cb`: the ones it
/// reads plus the most any later layer sends): loading at 2.0 MB + BURN_ROUTE_LAYER_BASE + the per-leg and per-middle
/// terms + CB_MARGIN 2.
fn layer_budget(legs: u64, mids: u64) -> f64 {
    load_2mb()
        + (route_const("BURN_ROUTE_LAYER_BASE")
            + legs * route_const("BURN_ROUTE_LAYER_PER_LEG")
            + mids * route_const("BURN_ROUTE_PER_MID")) as f64
        + 2.0
}

fn settled_budget(legs: u64) -> f64 {
    load_2mb() + (route_const("BURN_ROUTE_SETTLED") + legs * route_const("BURN_ROUTE_PER_LEG")) as f64 + 2.0
}

/// Prints the account's receipts and asserts, at 2.0 MB, each `on_route_layer` within half its budget (`shape`: per
/// callback in order, the legs and middles of the layer it sends; a layer skipped or cut short sends fewer, so its
/// budget is never above the one asserted) and `on_route_settled` within half of its (`last`: its legs).
async fn burns_within(
    env: &Env,
    what: &str,
    r: &ExecutionFinalResult,
    ta: &AccountId,
    shape: &[(u64, u64)],
    last: u64,
) -> Result<()> {
    let rows = own_burns(env, r, ta).await?;
    let mut k = 0;
    let mut over = vec![];
    for (m, att, b) in &rows {
        println!("GF {what}: {m}: {b:.3} TGas at 2.0 MB of {att:.3} attached");
        let budget = match m.as_str() {
            "on_route_layer" => {
                let (l, mm) = shape[k];
                k += 1;
                layer_budget(l, mm)
            }
            "on_route_settled" => settled_budget(last),
            _ => continue,
        };
        println!("GF {what}: {m} {b:.3} TGas, budget {budget:.3}, half {:.3}", budget / 2.0);
        if *b > budget / 2.0 {
            over.push(format!("{m} {b:.3} > half its budget {budget:.3}"));
        }
    }
    assert!(over.is_empty(), "{what}: {over:?}");
    Ok(())
}

/// The smallest attach (TGas) in `lo..=hi` that `execute` accepts for `ops` (not refused E_GAS), by bisection; each
/// try that lands trades. Returns it with its landed result.
async fn smallest_attach(
    env: &Env,
    u: &User,
    ops: &dyn Fn() -> Value,
    tag: &str,
    (mut lo, mut hi): (u64, u64),
) -> Result<(u64, ExecutionFinalResult)> {
    let mut best = None;
    let mut i = 0;
    while lo <= hi {
        let m = (lo + hi) / 2;
        i += 1;
        let r = exec(env, u, ops(), &format!("{tag}{i}"), m).await?;
        println!("SEARCH {tag}{i} at {m} TGas: {}", if r.is_success() { "landed" } else { "refused" });
        if r.is_success() {
            best = Some((m, r));
            hi = m - 1;
        } else {
            let f = format!("{:?}", r.failures());
            assert!(f.contains("E_GAS"), "{tag} at {m} TGas: refused for another reason: {f}");
            lo = m + 1;
        }
    }
    Ok(best.unwrap_or_else(|| panic!("{tag}: no attach accepted up to the bound")))
}

/// B5 (CTO ruling 3, v170_route_gas.rs `at_the_need`): the smallest attach in `lo..=hi`, a full seen-id table at every
/// try, then one TGas under it refused E_GAS with nothing of `tokens` moved and no lock of theirs taken. Returns the
/// need and its landed result.
async fn at_the_need(
    env: &Env,
    u: &User,
    ops: &dyn Fn() -> Value,
    tag: &str,
    (mut lo, mut hi): (u64, u64),
    tokens: &[&AccountId],
) -> Result<(u64, ExecutionFinalResult)> {
    let ta = &u.account;
    let mut best = None;
    let mut i = 0;
    while lo <= hi {
        let m = (lo + hi) / 2;
        i += 1;
        ceiling::seen_full(&env.worker, ta).await?;
        let r = exec(env, u, ops(), &format!("{tag}{i}"), m).await?;
        if r.is_success() {
            best = Some((m, r));
            hi = m - 1;
        } else {
            let f = format!("{:?}", r.failures());
            assert!(f.contains("E_GAS"), "{tag} at {m} TGas: refused for another reason: {f}");
            lo = m + 1;
        }
    }
    let (need, r) = best.unwrap_or_else(|| panic!("{tag}: no attach accepted up to the bound"));
    let mut before = vec![];
    for t in tokens {
        before.push(env.ft_balance(t, ta).await?);
    }
    ceiling::seen_full(&env.worker, ta).await?;
    fails_with(&exec(env, u, ops(), &format!("{tag}-1"), need - 1).await?, "E_GAS");
    for (t, b) in tokens.iter().zip(before) {
        assert_eq!(env.ft_balance(t, ta).await?, b, "{tag}: {t} moved under the refused attach");
    }
    all_free(env, ta, tokens).await?;
    println!("NEED {tag}: lands at {need} TGas, {} refused E_GAS with nothing moved", need - 1);
    Ok((need, r))
}

/// A shape's need from contracts/ta-chain-gas.json (`route.shapes.<name>.need`, v170_route_gas.rs `file_need`).
fn file_need(name: &str) -> u64 {
    let p = format!("{}/../ta-chain-gas.json", env!("CARGO_MANIFEST_DIR"));
    let f: Value =
        serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"))).unwrap();
    f["1.7.0"]["route"]["shapes"][name]["need"]
        .as_u64()
        .unwrap_or_else(|| panic!("no route.shapes.{name}.need"))
}

// ======================================================================================================== shapes

/// RS3 (S3: three venues in sequence), at the smallest attach accepted: NEAR -> Q (v1) -> R (v2) -> MEME (Plach).
/// Each middle measured on its own balance (before at the execute, after its layer), locked from the execute and
/// free at the end; route_done, the buy's fee on the NEAR used; nothing left of Q or R.
#[tokio::test]
async fn rs3_three_venues_in_sequence() -> Result<()> {
    let env = mids_env(&["v1", "v2"], None).await?;
    let (q, r) = (token(&env, "q").await?, token(&env, "r").await?);
    let (v1, v2) = (venue(&env, "v1", &[&q, &r]).await?, venue(&env, "v2", &[&q, &r]).await?);
    let pl = plach_venue(&env, &[&q, &r]).await?;
    let u = env.user("rs3", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let a = NEAR / 10;
    let op = || {
        route(
            &wrap,
            a,
            &meme,
            72 * U,
            vec![
                (vec![ex(rhea(v1.id(), 1, q.id(), LEG), 1, a, 90 * U)], vec![mid(q.id(), 90 * U, 110 * U)]),
                (
                    vec![sh(rhea(v2.id(), 2, r.id(), LEG), 1, 2, 10_000, 9, 10)],
                    vec![mid(r.id(), 81 * U, 110 * U)],
                ),
                (vec![sh(plach(&env, r.id(), &meme, LEG), 2, 0, 10_000, 9, 10)], vec![]),
            ],
        )
    };
    let ops = || buy(a, &[q.id(), r.id(), &meme], op());
    // every try that lands trades: each venue paid enough for the search's tries
    pays(&v1, &q, 100 * U, 0, 0).await?;
    pays(&v2, &r, 95 * U, 0, 0).await?;
    pays(&pl, &env.meme, 90 * U, 0, 0).await?;
    for (v, t) in [(&v1, &q), (&v2, &r), (&pl, &env.meme)] {
        mint(t, v.id(), 1_000 * U).await?;
    }
    let m0 = env.ft_balance(&meme, &ta).await?;
    let (att, res) = smallest_attach(&env, &u, &ops, "rs3-", (300, 1000)).await?;
    landed(&res, &ta);
    println!("RS3: the smallest attach accepted: {att} TGas");
    // out = the last leg's minimum for the 95 R it was sent (9 / 10)
    assert_eq!(route_done(&res), Some(95 * U * 9 / 10), "{:?}", res.logs());
    assert_eq!(settled(&res), (a, fee_of(a), 0), "{:?}", res.logs());
    assert!(holds(&res).is_empty(), "{:?}", res.logs());
    assert!(env.ft_balance(&meme, &ta).await? >= m0 + 90 * U, "MEME delivered");
    // the venues keep their whole input (unused 0): no middle left in the wallet
    assert_eq!((env.ft_balance(q.id(), &ta).await?, env.ft_balance(r.id(), &ta).await?), (0, 0));
    let to_plach = env.ft_balance(r.id(), pl.id()).await?;
    assert!(to_plach > 0 && to_plach % (95 * U) == 0, "Plach got all of R on every landed try: {to_plach}");
    all_free(&env, &ta, &[q.id(), r.id()]).await?;
    s_depth(&env, "S-DEPTH-3", "NEAR -> Q -> R -> MEME", &res, &ta).await?;
    burns_within(&env, "RS3", &res, &ta, &[(2, 2), (2, 1)], 1).await?;
    Ok(())
}

/// RS4 (S4, GF-R6: a split in layer 1, then three in sequence: four venue contracts) and S-DEPTH-4: NEAR -> Q over v1
/// and v5, Q -> R (v2), R -> S (v3), S -> MEME (Plach). Q's two producers are joined in one measure.
#[tokio::test]
async fn rs4_split_then_sequence_four_layers() -> Result<()> {
    let env = mids_env(&["v1", "v2", "v3", "v5"], None).await?;
    let (q, r, s) = (token(&env, "q").await?, token(&env, "r").await?, token(&env, "s").await?);
    let ts = [&q, &r, &s];
    let (v1, v2, v3, v5) = (
        venue(&env, "v1", &ts).await?,
        venue(&env, "v2", &ts).await?,
        venue(&env, "v3", &ts).await?,
        venue(&env, "v5", &ts).await?,
    );
    let pl = plach_venue(&env, &ts).await?;
    let u = env.user("rs4", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let (a1, a2) = (NEAR / 10 * 6, NEAR / 10 * 4);
    pays(&v1, &q, 60 * U, 0, 0).await?;
    pays(&v5, &q, 40 * U, 0, 0).await?;
    pays(&v2, &r, 100 * U, 0, 0).await?;
    pays(&v3, &s, 100 * U, 0, 0).await?;
    pays(&pl, &env.meme, 100 * U, 0, 0).await?;
    let op = route(
        &wrap,
        a1 + a2,
        &meme,
        70 * U,
        vec![
            (
                vec![
                    ex(rhea(v1.id(), 1, q.id(), LEG), 1, a1, 55 * U),
                    ex(rhea(v5.id(), 5, q.id(), LEG), 1, a2, 35 * U),
                ],
                vec![mid(q.id(), 90 * U, 120 * U)],
            ),
            (
                vec![sh(rhea(v2.id(), 2, r.id(), LEG), 1, 2, 10_000, 9, 10)],
                vec![mid(r.id(), 81 * U, 120 * U)],
            ),
            (
                vec![sh(rhea(v3.id(), 3, s.id(), LEG), 2, 3, 10_000, 9, 10)],
                vec![mid(s.id(), 72 * U, 120 * U)],
            ),
            (vec![sh(plach(&env, s.id(), &meme, LEG), 3, 0, 10_000, 1, 1)], vec![]),
        ],
    );
    let res = exec(&env, &u, buy(a1 + a2, &[q.id(), r.id(), s.id(), &meme], op), "rs4", 1000).await?;
    landed(&res, &ta);
    assert_eq!(route_done(&res), Some(100 * U), "{:?}", res.logs());
    assert_eq!(settled(&res), (a1 + a2, fee_of(a1 + a2), 0));
    assert!(holds(&res).is_empty(), "{:?}", res.logs());
    assert_eq!(env.ft_balance(q.id(), v2.id()).await?, 100 * U, "Q's two producers' output, consumed whole");
    assert_eq!(env.ft_balance(&meme, &ta).await?, 100 * U);
    all_free(&env, &ta, &ts.map(|t| t.id())).await?;
    s_depth(&env, "S-DEPTH-4", "NEAR -> Q (2 legs) -> R -> S -> MEME", &res, &ta).await?;
    burns_within(&env, "RS4", &res, &ta, &[(3, 2), (2, 2), (2, 1)], 1).await?;
    Ok(())
}

/// RS5 (S5: Plach in layer 2 after a Q leg) and S-DEPTH-2: NEAR -> MEME on the REAL Rhea classic pool (the middle
/// measured on a real venue's payout), then MEME -> Q on Plach (token_out Q).
#[tokio::test]
async fn rs5_real_classic_then_plach_depth_2() -> Result<()> {
    let env = mids_env(&[], None).await?;
    let q = token(&env, "q").await?;
    let pl = plach_venue(&env, &[&q]).await?;
    let u = env.user("rs5", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let a = NEAR;
    let quote: String = env
        .rhea
        .view("get_return")
        .args_json(
            json!({"pool_id": env.pool_id, "token_in": wrap, "amount_in": a.to_string(), "token_out": meme}),
        )
        .await?
        .json()?;
    let quote: u128 = quote.parse()?;
    let min_mid = quote * 99 / 100;
    pays(&pl, &q, 500 * U, 0, 0).await?;
    let op = route(
        &wrap,
        a,
        q.id(),
        400 * U,
        vec![
            (
                vec![ex(rhea(env.rhea.id(), env.pool_id, &meme, LEG), 1, a, min_mid)],
                vec![mid(&meme, min_mid, quote * 101 / 100)],
            ),
            (vec![sh(plach(&env, &meme, q.id(), LEG), 1, 0, 10_000, 400 * U, min_mid)], vec![]),
        ],
    );
    let res = exec(&env, &u, buy(a, &[&meme, q.id()], op), "rs5", 1000).await?;
    landed(&res, &ta);
    assert_eq!(settled(&res), (a, fee_of(a), 0), "{:?}", res.logs());
    assert!(holds(&res).is_empty(), "{:?}", res.logs());
    assert!(route_done(&res).is_some_and(|o| o >= 400 * U), "{:?}", res.logs());
    assert_eq!(env.ft_balance(q.id(), &ta).await?, 500 * U);
    assert_eq!(env.ft_balance(&meme, &ta).await?, 0, "the real pool's MEME all went to Plach");
    assert!(env.ft_balance(&meme, pl.id()).await? >= min_mid);
    all_free(&env, &ta, &[&meme]).await?;
    let k = s_depth(&env, "S-DEPTH-2", "NEAR -> MEME (real classic) -> Q (Plach)", &res, &ta).await?;
    println!("S-DEPTH-2: a two-layer route settles at N+{k}; the lean Chain of the same shape at N+10");
    burns_within(&env, "RS5", &res, &ta, &[(2, 1)], 1).await?;
    // GF-R3 (B5, CTO ruling 3): the same shape at its searched need, 0.1 N a try, its bounds wide enough for the real
    // pool's price to move between tries: one TGas under it E_GAS with nothing moved, at it the callbacks within half
    mint(&q, pl.id(), 10_000 * U).await?;
    let a2 = NEAR / 10;
    let q2: String = env
        .rhea
        .view("get_return")
        .args_json(
            json!({"pool_id": env.pool_id, "token_in": wrap, "amount_in": a2.to_string(), "token_out": meme}),
        )
        .await?
        .json()?;
    let q2: u128 = q2.parse()?;
    let op2 = route(
        &wrap,
        a2,
        q.id(),
        1,
        vec![
            (
                vec![ex(rhea(env.rhea.id(), env.pool_id, &meme, LEG), 1, a2, q2 / 2)],
                vec![mid(&meme, q2 / 2, q2 * 2)],
            ),
            (vec![sh(plach(&env, &meme, q.id(), LEG), 1, 0, 10_000, 1, q2)], vec![]),
        ],
    );
    let ops = || buy(a2, &[&meme, q.id()], op2.clone());
    let (need, r) = at_the_need(&env, &u, &ops, "r3-", (200, 1000), &[&meme, q.id()]).await?;
    landed(&r, &ta);
    assert!(holds(&r).is_empty(), "{:?}", r.logs());
    burns_within(&env, &format!("GF-R3 at its need {need}"), &r, &ta, &[(2, 1)], 1).await?;
    assert_eq!(
        need,
        file_need("gf_r3_classic_then_plach"),
        "the file's need (ta-chain-gas.json route.shapes)"
    );
    Ok(())
}

/// RS9 (S9, GF-R9: two middles in one layer): NEAR -> Q (v1) and NEAR -> R (v2), then Q -> MEME (v3) and R -> MEME
/// (v4). Both measured, locked from the execute, released after layer 2.
#[tokio::test]
async fn rs9_two_middles_in_one_layer() -> Result<()> {
    let (env, u, set) = two_mids_env("rs9").await?;
    let ta = u.account.clone();
    set.pay(60 * U, 40 * U, 0).await?;
    let res = exec(&env, &u, set.ops(&env, 60 * U, 40 * U), "rs9", 1000).await?;
    landed(&res, &ta);
    assert_eq!(route_done(&res), Some(90 * U), "{:?}", res.logs());
    assert_eq!(settled(&res), (set.amount(), fee_of(set.amount()), 0));
    assert!(holds(&res).is_empty(), "{:?}", res.logs());
    assert_eq!(env.ft_balance(env.meme.id(), &ta).await?, 100 * U);
    all_free(&env, &ta, &[set.q.id(), set.r.id()]).await?;
    s_depth(&env, "S-DEPTH-2b", "two middles in one layer", &res, &ta).await?;
    burns_within(&env, "RS9", &res, &ta, &[(4, 2)], 2).await?;
    Ok(())
}

/// GF-R9's shape on mock venues: v1 pays Q and v2 pays R in layer 1; v3 (Q -> MEME) and v4 (R -> MEME) in layer 2.
struct TwoMids {
    q: Contract,
    r: Contract,
    v: Vec<Contract>,
}

impl TwoMids {
    fn amount(&self) -> u128 {
        NEAR / 10
    }

    /// Layer 1 pays `pq` of Q and `pr` of R (`slow`: v1 holds its resolve that many blocks); layer 2's venues pay 50
    /// MEME each and keep their whole input.
    async fn pay(&self, pq: u128, pr: u128, slow: u64) -> Result<()> {
        pays(&self.v[0], &self.q, pq, 0, slow).await?;
        pays(&self.v[1], &self.r, pr, 0, 0).await
    }

    async fn pay_l2(&self, env: &Env, unused3: u128, unused4: u128) -> Result<()> {
        pays(&self.v[2], &env.meme, 50 * U, unused3, 0).await?;
        pays(&self.v[3], &env.meme, 50 * U, unused4, 0).await
    }

    /// The route: Q at least `mq` (of 60 planned), R at least `mr` (of 40), each at most 1.5x; layer 2 at 0.9 MEME per
    /// unit (so min_final 90 at the floor).
    fn op(&self, env: &Env, mq: u128, mr: u128, slow: bool) -> Value {
        let (a1, a2) = (NEAR / 100 * 6, NEAR / 100 * 4);
        let g1 = if slow { SLOW } else { LEG };
        route(
            env.wrap.id(),
            a1 + a2,
            env.meme.id(),
            (mq + mr) * 9 / 10,
            vec![
                (
                    vec![
                        ex(rhea(self.v[0].id(), 1, self.q.id(), g1), 1, a1, mq),
                        ex(rhea(self.v[1].id(), 2, self.r.id(), LEG), 2, a2, mr),
                    ],
                    vec![mid(self.q.id(), mq, 90 * U), mid(self.r.id(), mr, 60 * U)],
                ),
                (
                    vec![
                        sh(rhea(self.v[2].id(), 3, env.meme.id(), LEG), 1, 0, 10_000, 9, 10),
                        sh(rhea(self.v[3].id(), 4, env.meme.id(), LEG), 2, 0, 10_000, 9, 10),
                    ],
                    vec![],
                ),
            ],
        )
    }

    fn ops(&self, env: &Env, mq: u128, mr: u128) -> Value {
        buy(self.amount(), &[self.q.id(), self.r.id(), env.meme.id()], self.op(env, mq, mr, false))
    }
}

async fn two_mids_env(name: &str) -> Result<(Env, User, TwoMids)> {
    let env = mids_env(&["v1", "v2", "v3", "v4"], None).await?;
    let (q, r) = (token(&env, "q").await?, token(&env, "r").await?);
    let mut v = vec![];
    for n in ["v1", "v2", "v3", "v4"] {
        v.push(venue(&env, n, &[&q, &r]).await?);
    }
    let u = env.user(name, 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let set = TwoMids { q, r, v };
    set.pay_l2(&env, 0, 0).await?;
    Ok((env, u, set))
}

/// RS10 (S10, GF-R10: a direct leg beside a two-layer branch): NEAR -> MEME on the REAL Rhea classic pool (`to: 0`)
/// beside NEAR -> Q (v1) -> MEME (v2); route_done's out counts both.
#[tokio::test]
async fn rs10_direct_leg_beside_a_branch() -> Result<()> {
    let env = mids_env(&["v1", "v2"], None).await?;
    let q = token(&env, "q").await?;
    let (v1, v2) = (venue(&env, "v1", &[&q]).await?, venue(&env, "v2", &[&q]).await?);
    let u = env.user("rs10", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let (a1, a2) = (NEAR / 2, NEAR / 10);
    let quote: String = env
        .rhea
        .view("get_return")
        .args_json(
            json!({"pool_id": env.pool_id, "token_in": wrap, "amount_in": a1.to_string(), "token_out": meme}),
        )
        .await?
        .json()?;
    let direct = quote.parse::<u128>()? * 99 / 100;
    pays(&v1, &q, 100 * U, 0, 0).await?;
    pays(&v2, &env.meme, 90 * U, 0, 0).await?;
    let op = route(
        &wrap,
        a1 + a2,
        &meme,
        direct + 72 * U,
        vec![
            (
                vec![
                    ex(rhea(env.rhea.id(), env.pool_id, &meme, LEG), 0, a1, direct),
                    ex(rhea(v1.id(), 1, q.id(), LEG), 1, a2, 90 * U),
                ],
                vec![mid(q.id(), 90 * U, 120 * U)],
            ),
            (vec![sh(rhea(v2.id(), 2, &meme, LEG), 1, 0, 10_000, 8, 10)], vec![]),
        ],
    );
    let m0 = env.ft_balance(&meme, &ta).await?;
    let res = exec(&env, &u, buy(a1 + a2, &[q.id(), &meme], op), "rs10", 1000).await?;
    landed(&res, &ta);
    assert_eq!(route_done(&res), Some(direct + 80 * U), "both branches' minimums: {:?}", res.logs());
    assert_eq!(settled(&res), (a1 + a2, fee_of(a1 + a2), 0));
    assert!(env.ft_balance(&meme, &ta).await? >= m0 + direct + 90 * U);
    all_free(&env, &ta, &[q.id()]).await?;
    burns_within(&env, "RS10", &res, &ta, &[(3, 1)], 1).await?;
    Ok(())
}

/// RS11 (S11, §4.2 rows 6 and 6b): R's venue pays below its `min_mid`: R Held `below_mid` (a record at what came),
/// Q's branch fills alone, min_final scaled by Q's weight; the buy's fee earned on all the NEAR used.
/// RS12 (S12, rows 5 and 6c): R's venue keeps its NEAR and pays nothing: `not_delivered` at 0 (no record).
#[tokio::test]
async fn rs11_rs12_one_middle_short_or_not_delivered() -> Result<()> {
    let (env, u, set) = two_mids_env("rs11").await?;
    let ta = u.account.clone();
    for (n, pr, reason) in [(0, 30 * U, "below_mid"), (1, 0, "not_delivered")] {
        set.pay(60 * U, pr, 0).await?;
        let id = format!("rs11-{n}");
        let r0 = env.ft_balance(set.r.id(), &ta).await?;
        let res = exec(&env, &u, set.ops(&env, 60 * U, 40 * U), &id, 1000).await?;
        landed(&res, &ta);
        assert_eq!(holds(&res), vec![(format!("{id}:2"), pr, reason.to_string())], "{:?}", res.logs());
        let rec: Value =
            env.worker.view(&ta, "get_route").args_json(json!({"id": format!("{id}:2")})).await?.json()?;
        if pr > 0 {
            assert_eq!(
                (rec["state"].as_str(), rec["credited"].as_str()),
                (Some("Held"), Some(pr.to_string().as_str())),
                "{rec}"
            );
        } else {
            assert_eq!(rec, Value::Null, "nothing came: no record");
        }
        assert_eq!(env.ft_balance(set.r.id(), &ta).await? - r0, pr, "R stays in the wallet");
        // Q's branch: its minimum 54 against min_final 90 scaled to Q's weight (54 / 90): 54
        assert_eq!(route_done(&res), Some(54 * U), "{:?}", res.logs());
        assert_eq!(settled(&res), (set.amount(), fee_of(set.amount()), 0));
        all_free(&env, &ta, &[set.q.id(), set.r.id()]).await?;
    }
    Ok(())
}

/// RS13 (S13, GF-R11: a skip-layer middle): R is produced in layer 1 and consumed in layer 3, beside
/// NEAR -> Q -> S -> MEME. R stays locked across layer 2 (read mid-route while layer 2's venue holds its resolve)
/// with its lock renewed at layer 1's callback, and is free at the end.
#[tokio::test]
async fn rs13_skip_layer_middle() -> Result<()> {
    let env = mids_env(&["v1", "v2", "v3", "v4", "v5"], None).await?;
    let (q, r, s) = (token(&env, "q").await?, token(&env, "r").await?, token(&env, "s").await?);
    let ts = [&q, &r, &s];
    let mut v = vec![];
    for n in ["v1", "v2", "v3", "v4", "v5"] {
        v.push(venue(&env, n, &ts).await?);
    }
    let u = env.user("rs13", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    pays(&v[0], &q, 50 * U, 0, 0).await?;
    pays(&v[1], &r, 50 * U, 0, 0).await?;
    pays(&v[2], &s, 50 * U, 0, 20).await?;
    pays(&v[3], &env.meme, 50 * U, 0, 0).await?;
    pays(&v[4], &env.meme, 50 * U, 0, 0).await?;
    let a = NEAR / 20;
    let op = route(
        &wrap,
        2 * a,
        &meme,
        80 * U,
        vec![
            (
                vec![
                    ex(rhea(v[0].id(), 1, q.id(), LEG), 1, a, 45 * U),
                    ex(rhea(v[1].id(), 2, r.id(), LEG), 2, a, 45 * U),
                ],
                vec![mid(q.id(), 45 * U, 60 * U), mid(r.id(), 45 * U, 60 * U)],
            ),
            (
                vec![sh(rhea(v[2].id(), 3, s.id(), SLOW), 1, 3, 10_000, 9, 10)],
                vec![mid(s.id(), 40 * U, 60 * U)],
            ),
            (
                vec![
                    sh(rhea(v[3].id(), 4, &meme, LEG), 3, 0, 10_000, 1, 1),
                    sh(rhea(v[4].id(), 5, &meme, LEG), 2, 0, 10_000, 1, 1),
                ],
                vec![],
            ),
        ],
    );
    let h0 = height(&env).await?;
    let tx = exec_async(&env, &u, buy(2 * a, &[q.id(), r.id(), s.id(), &meme], op), "rs13").await?;
    delayed(&v[2], &tx).await?;
    let lock = lock_of(&env, &ta, r.id()).await?;
    assert_eq!(lock[0], "rs13", "R held across layer 2: {lock}");
    let exp: u64 = lock[1].as_str().unwrap().parse()?;
    assert!(exp > h0 + 300, "R's lock renewed at layer 1's callback (taken at ~{h0}): expires {exp}");
    assert_eq!(lock_of(&env, &ta, q.id()).await?[0], "rs13", "Q locked until layer 2's results are read");
    let res = finished(&tx).await?;
    landed(&res, &ta);
    assert!(holds(&res).is_empty(), "{:?}", res.logs());
    assert_eq!(route_done(&res), Some(100 * U), "{:?}", res.logs());
    assert_eq!(env.ft_balance(r.id(), v[4].id()).await?, 50 * U, "R traded whole in layer 3");
    all_free(&env, &ta, &ts.map(|t| t.id())).await?;
    burns_within(&env, "RS13", &res, &ta, &[(4, 3), (3, 1)], 2).await?;
    Ok(())
}

// ======================================================================================================== §4.2 rows

/// §4.2 row 3 (S14-33): one layer 1 leg refunded (v2 reports its whole input unused): its wNEAR back and unwrapped
/// (U1, at most the refunded leg's input), R not delivered, Q's branch on with min_final scaled; route_layer lists the
/// failed leg; the fee on the NEAR used.
#[tokio::test]
async fn row3_a_layer1_leg_fails() -> Result<()> {
    let (env, u, set) = two_mids_env("rw3").await?;
    let ta = u.account.clone();
    pays(&set.v[0], &set.q, 60 * U, 0, 0).await?;
    ok(set.v[1]
        .call("set")
        .args_json(json!({"mode": "transfer", "out": null, "pay": "0", "unused": NEAR.to_string(),
        "refund": "0", "blocks": "0"}))
        .transact()
        .await?)?;
    let w0 = env.ft_balance(env.wrap.id(), &ta).await?;
    let res = exec(&env, &u, set.ops(&env, 60 * U, 40 * U), "rw3", 1000).await?;
    landed(&res, &ta);
    let a2 = NEAR / 100 * 4;
    let l = events(&res, "route_layer");
    assert_eq!(l[0]["failed"], json!([1]), "{l:?}");
    assert_eq!(holds(&res), vec![("rw3:2".to_string(), 0, "not_delivered".to_string())]);
    assert_eq!(route_done(&res), Some(54 * U));
    let (used, fee, back) = settled(&res);
    assert_eq!(
        (used, fee, back),
        (set.amount() - a2, fee_of(set.amount() - a2), a2 + fee_of(set.amount()) - fee_of(set.amount() - a2))
    );
    assert_eq!(
        env.ft_balance(env.wrap.id(), &ta).await?,
        w0,
        "the refunded wNEAR unwrapped: {:?}",
        res.logs()
    );
    Ok(())
}

/// §4.2 rows 11, 12 and 13 (S14-33): in layer 2, v3 (Q -> MEME, paying token_out) leaves 20 of its 60 Q unused and v4
/// (R -> MEME) fails whole: Q's 20 and R's 40 Held `leg_failed` (each its own record, added to as the legs report),
/// route_done for what v3 filled; the fee on all the NEAR.
#[tokio::test]
async fn row11_13_layer2_legs_fail() -> Result<()> {
    let (env, u, set) = two_mids_env("rw11").await?;
    let ta = u.account.clone();
    set.pay(60 * U, 40 * U, 0).await?;
    set.pay_l2(&env, 20 * U, 40 * U).await?;
    let res = exec(&env, &u, set.ops(&env, 60 * U, 40 * U), "rw11", 1000).await?;
    landed(&res, &ta);
    assert_eq!(
        holds(&res),
        vec![
            ("rw11:1".to_string(), 20 * U, "leg_failed".to_string()),
            ("rw11:2".to_string(), 40 * U, "leg_failed".to_string())
        ],
        "{:?}",
        res.logs()
    );
    // v3's minimum 54 for 60, pro rata on the 40 it used
    assert_eq!(route_done(&res), Some(36 * U));
    assert_eq!(settled(&res), (set.amount(), fee_of(set.amount()), 0));
    assert_eq!(
        (env.ft_balance(set.q.id(), &ta).await?, env.ft_balance(set.r.id(), &ta).await?),
        (20 * U, 40 * U)
    );
    all_free(&env, &ta, &[set.q.id(), set.r.id()]).await?;
    Ok(())
}

/// §4.2 row 8 (S14-33): a share of 0 (`dust`), reachable on a device only with part of a middle's flow gone (rule 14b
/// keeps a full flow's shares >= 1): Q is produced by two legs, one refunds, so Q's bound halves to 5 units and the 5
/// that came split 90% / 10% gives the 10% leg 0: Q Held `dust` whole, nothing sent from it.
#[tokio::test]
async fn row8_dust() -> Result<()> {
    let env = mids_env(&["v1", "v2", "v3", "v4"], None).await?;
    let q = token(&env, "q").await?;
    let mut v = vec![];
    for n in ["v1", "v2", "v3", "v4"] {
        v.push(venue(&env, n, &[&q]).await?);
    }
    let u = env.user("rw8", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    pays(&v[0], &q, 5, 0, 0).await?;
    ok(v[1]
        .call("set")
        .args_json(json!({"mode": "transfer", "out": null, "pay": "0", "unused": NEAR.to_string(),
        "refund": "0", "blocks": "0"}))
        .transact()
        .await?)?;
    let a = NEAR / 100;
    let op = route(
        &wrap,
        2 * a,
        &meme,
        10,
        vec![
            (
                vec![
                    ex(rhea(v[0].id(), 1, q.id(), LEG), 1, a, 5),
                    ex(rhea(v[1].id(), 2, q.id(), LEG), 1, a, 5),
                ],
                vec![mid(q.id(), 10, 100)],
            ),
            (
                vec![
                    sh(rhea(v[2].id(), 3, &meme, LEG), 1, 0, 9_000, 1, 1),
                    sh(rhea(v[3].id(), 4, &meme, LEG), 1, 0, 1_000, 1, 1),
                ],
                vec![],
            ),
        ],
    );
    let res = exec(&env, &u, buy(2 * a, &[q.id(), &meme], op), "rw8", 1000).await?;
    landed(&res, &ta);
    assert_eq!(holds(&res), vec![("rw8:1".to_string(), 5, "dust".to_string())], "{:?}", res.logs());
    assert_eq!(route_done(&res), None);
    assert_eq!(settled(&res).0, a, "v1's NEAR used, v2's back");
    assert_eq!(env.ft_balance(&q.id().clone(), &ta).await?, 5);
    all_free(&env, &ta, &[q.id()]).await?;
    Ok(())
}

/// §4.2 row 9 (S14-33): layer 2's venue switched off while layer 1 runs (the device's `DisableVenue` during v1's
/// delay): at layer 1's callback `send_ok` refuses (`send_refused`), Q is Held `venue_off` whole, R's branch goes on.
#[tokio::test]
async fn row9_venue_off_mid_route() -> Result<()> {
    let (env, u, set) = two_mids_env("rw9").await?;
    let ta = u.account.clone();
    set.pay(60 * U, 40 * U, 20).await?;
    let ops = buy(set.amount(), &[set.q.id(), set.r.id(), env.meme.id()], set.op(&env, 60 * U, 40 * U, true));
    let tx = exec_async(&env, &u, ops, "rw9").await?;
    delayed(&set.v[0], &tx).await?;
    let off =
        exec(&env, &u, json!([{"DisableVenue": {"id": set.v[2].id(), "off": true}}]), "off", 300).await?;
    assert!(off.is_success(), "{:?}", off.failures());
    let res = finished(&tx).await?;
    landed(&res, &ta);
    assert_eq!(events(&res, "send_refused").len(), 1, "{:?}", res.logs());
    assert_eq!(holds(&res), vec![("rw9:1".to_string(), 60 * U, "venue_off".to_string())], "{:?}", res.logs());
    assert_eq!(route_done(&res), Some(36 * U), "R's branch");
    assert_eq!(env.ft_balance(set.q.id(), &ta).await?, 60 * U);
    all_free(&env, &ta, &[set.q.id(), set.r.id()]).await?;
    Ok(())
}

/// §4.2 row 17 (a device, S14-33): Q's venue pays 100 against max_mid 90: the route trades 90, the 10 stay plain
/// balance (no Held record, no event).
#[tokio::test]
async fn row17_excess_stays_plain() -> Result<()> {
    let (env, u, set) = two_mids_env("rw17").await?;
    let ta = u.account.clone();
    set.pay(100 * U, 40 * U, 0).await?;
    let res = exec(&env, &u, set.ops(&env, 60 * U, 40 * U), "rw17", 1000).await?;
    landed(&res, &ta);
    assert!(holds(&res).is_empty(), "{:?}", res.logs());
    assert_eq!(env.ft_balance(set.q.id(), set.v[2].id()).await?, 90 * U, "max_mid traded");
    assert_eq!(env.ft_balance(set.q.id(), &ta).await?, 10 * U, "the excess stays plain");
    assert!(route_done(&res).is_some());
    Ok(())
}

/// §4.2 row 15 (S14-33) on the strand-test build, whose `on_route_layer` panics: its effects revert, Q sits in the
/// wallet untracked and stays locked; the owner's release is refused E_LOCK_LIVE until 100 blocks after the lock was
/// taken, then frees it, and Q can be sent again.
#[tokio::test]
async fn row15_layer_callback_dies() -> Result<()> {
    let env = mids_env(&["v1", "v2"], Some(out("trading_account_strand_test"))).await?;
    let q = token(&env, "q").await?;
    let (v1, v2) = (venue(&env, "v1", &[&q]).await?, venue(&env, "v2", &[&q]).await?);
    let u = env.user("rw15", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    pays(&v1, &q, 100 * U, 0, 0).await?;
    let a = NEAR / 10;
    let op = route(
        &wrap,
        a,
        &meme,
        80 * U,
        vec![
            (vec![ex(rhea(v1.id(), 1, q.id(), LEG), 1, a, 90 * U)], vec![mid(q.id(), 90 * U, 110 * U)]),
            (vec![sh(rhea(v2.id(), 2, &meme, LEG), 1, 0, 10_000, 9, 10)], vec![]),
        ],
    );
    let res = exec(&env, &u, buy(a, &[q.id(), &meme], op), "rw15", 1000).await?;
    let died: Vec<_> = res.receipt_failures().into_iter().filter(|f| f.executor_id == ta).collect();
    assert_eq!(died.len(), 1, "on_route_layer died: {:?}", res.logs());
    assert!(events(&res, "settled").is_empty() && holds(&res).is_empty());
    assert_eq!(env.ft_balance(q.id(), &ta).await?, 100 * U, "Q in the wallet, untracked");
    let lock = lock_of(&env, &ta, q.id()).await?;
    assert_eq!(lock[0], "rw15", "Q stays locked");
    let taken = lock[1].as_str().unwrap().parse::<u64>()? - 300;
    let release = || async {
        u.owner
            .call(&ta, "owner_release_lock")
            .args_json(json!({"token": q.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await
    };
    fails_with(&release().await?, "E_LOCK_LIVE");
    let now = height(&env).await?;
    env.worker.fast_forward((taken + 101).saturating_sub(now).max(1)).await?;
    let r = okr(release().await?)?;
    assert_eq!(events(&r, "lock_released").len(), 1, "{:?}", r.logs());
    assert_eq!(lock_of(&env, &ta, q.id()).await?, Value::Null);
    Ok(())
}

// ======================================================================================================== S34, S35

/// RS34 (S34, §4.2 rows 14-15, plan §2.3): a delayed layer, at 3 layers with 2 middles live.
/// 1. Layer 1's venue holds its resolve past LOCK_TTL_BLOCKS (300): at layer 1's callback the locks taken at the
///    execute are gone: Q and R (both measured) Held `lock_lost` at credited, nothing more sent.
/// 2. Layer 1 delayed 150 blocks, then layer 2 delayed 200: layer 2's callback runs ~360 blocks after the execute and
///    the route goes on, because layer 1's callback renewed every lock it still needed (R, consumed in layer 3).
/// 3. Layer 1 normal, layer 2 delayed 150: the owner's release of R is refused E_LOCK_LIVE before 100 blocks after
///    its renewal and allowed after; layer 2's callback then finds R's lock lost: R and S Held `lock_lost`.
#[tokio::test]
async fn rs34_delayed_layers_and_the_owners_release() -> Result<()> {
    let env = mids_env(&["v1", "v2", "v3", "v4", "v5"], None).await?;
    let (q, r, s) = (token(&env, "q").await?, token(&env, "r").await?, token(&env, "s").await?);
    let ts = [&q, &r, &s];
    let mut v = vec![];
    for n in ["v1", "v2", "v3", "v4", "v5"] {
        v.push(venue(&env, n, &ts).await?);
    }
    let u = env.user("rs34", 20 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let a = NEAR / 20;
    // L1: v1 -> Q (consumed in L2), v2 -> R (consumed in L3); L2: v3 Q -> S; L3: v4 S -> MEME, v5 R -> MEME
    let op = route(
        &wrap,
        2 * a,
        &meme,
        80 * U,
        vec![
            (
                vec![
                    ex(rhea(v[0].id(), 1, q.id(), SLOW), 1, a, 45 * U),
                    ex(rhea(v[1].id(), 2, r.id(), LEG), 2, a, 45 * U),
                ],
                vec![mid(q.id(), 45 * U, 60 * U), mid(r.id(), 45 * U, 60 * U)],
            ),
            (
                vec![sh(rhea(v[2].id(), 3, s.id(), SLOW), 1, 3, 10_000, 9, 10)],
                vec![mid(s.id(), 40 * U, 60 * U)],
            ),
            (
                vec![
                    sh(rhea(v[3].id(), 4, &meme, LEG), 3, 0, 10_000, 1, 1),
                    sh(rhea(v[4].id(), 5, &meme, LEG), 2, 0, 10_000, 1, 1),
                ],
                vec![],
            ),
        ],
    );
    let ops = || buy(2 * a, &[q.id(), r.id(), s.id(), &meme], op.clone());
    pays(&v[3], &env.meme, 50 * U, 0, 0).await?;
    pays(&v[4], &env.meme, 50 * U, 0, 0).await?;
    // 1. past 300
    pays(&v[0], &q, 50 * U, 0, 300).await?;
    pays(&v[1], &r, 50 * U, 0, 0).await?;
    pays(&v[2], &s, 50 * U, 0, 0).await?;
    let tx = exec_async(&env, &u, ops(), "p1").await?;
    delayed(&v[0], &tx).await?;
    env.worker.fast_forward(300).await?;
    let res = finished(&tx).await?;
    landed(&res, &ta);
    assert_eq!(
        holds(&res),
        vec![
            ("p1:1".to_string(), 50 * U, "lock_lost".to_string()),
            ("p1:2".to_string(), 50 * U, "lock_lost".to_string())
        ],
        "{:?}",
        res.logs()
    );
    assert_eq!(env.ft_balance(q.id(), v[2].id()).await?, 0, "nothing sent to layer 2");
    assert_eq!(settled(&res).0, 2 * a);
    all_free(&env, &ta, &ts.map(|t| t.id())).await?;
    // 2. 150 then 200: renewed, the route goes on
    pays(&v[0], &q, 50 * U, 0, 150).await?;
    pays(&v[1], &r, 50 * U, 0, 0).await?;
    pays(&v[2], &s, 50 * U, 0, 200).await?;
    let h0 = height(&env).await?;
    let tx = exec_async(&env, &u, ops(), "p2").await?;
    delayed(&v[0], &tx).await?;
    env.worker.fast_forward(150).await?;
    delayed(&v[2], &tx).await?;
    env.worker.fast_forward(200).await?;
    let res = finished(&tx).await?;
    landed(&res, &ta);
    assert!(height(&env).await? > h0 + 350);
    assert!(holds(&res).is_empty(), "renewed at layer 1's callback: {:?}", res.logs());
    assert_eq!(route_done(&res), Some(100 * U), "{:?}", res.logs());
    all_free(&env, &ta, &ts.map(|t| t.id())).await?;
    // 3. the owner's release between renewals
    pays(&v[0], &q, 50 * U, 0, 0).await?;
    pays(&v[1], &r, 50 * U, 0, 0).await?;
    pays(&v[2], &s, 50 * U, 0, 150).await?;
    let tx = exec_async(&env, &u, ops(), "p3").await?;
    delayed(&v[2], &tx).await?;
    let lock = lock_of(&env, &ta, r.id()).await?;
    let renewed: u64 = lock[1].as_str().unwrap().parse::<u64>()? - 300;
    let release = || async {
        u.owner
            .call(&ta, "owner_release_lock")
            .args_json(json!({"token": r.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await
    };
    fails_with(&release().await?, "E_LOCK_LIVE");
    let now = height(&env).await?;
    env.worker.fast_forward((renewed + 101).saturating_sub(now).max(1)).await?;
    let rel = okr(release().await?)?;
    assert_eq!(events(&rel, "lock_released").len(), 1, "{:?}", rel.logs());
    env.worker.fast_forward(60).await?;
    let res = finished(&tx).await?;
    landed(&res, &ta);
    assert_eq!(
        holds(&res),
        vec![
            ("p3:2".to_string(), 50 * U, "lock_lost".to_string()),
            ("p3:3".to_string(), 50 * U, "lock_lost".to_string())
        ],
        "{:?}",
        res.logs()
    );
    assert_eq!(route_done(&res), None);
    assert_eq!(env.ft_balance(r.id(), v[4].id()).await?, 50 * U, "only phase 2's R reached layer 3");
    all_free(&env, &ta, &ts.map(|t| t.id())).await?;
    Ok(())
}

/// RS35 (S35, spec §2.5): inflows during a route. While layer 1 runs, a stranger sends 30 Q: Q's delta is 80 against
/// max_mid 60, so the route trades 60 and 20 stay plain. While layer 2 runs, a stranger sends 25 R, R having been
/// measured at layer 1 (consumed in layer 3): layer 3 trades only R's credited 50, the 25 stay plain.
#[tokio::test]
async fn rs35_inflows_during_a_route() -> Result<()> {
    let env = mids_env(&["v1", "v2", "v3", "v4", "v5"], None).await?;
    let (q, r, s) = (token(&env, "q").await?, token(&env, "r").await?, token(&env, "s").await?);
    let ts = [&q, &r, &s];
    let mut v = vec![];
    for n in ["v1", "v2", "v3", "v4", "v5"] {
        v.push(venue(&env, n, &ts).await?);
    }
    let u = env.user("rs35", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let stranger = sub(&env.root, "stranger", 5 * NEAR).await?;
    mint(&q, stranger.id(), 100 * U).await?;
    mint(&r, stranger.id(), 100 * U).await?;
    pays(&v[0], &q, 50 * U, 0, 20).await?;
    pays(&v[1], &r, 50 * U, 0, 0).await?;
    pays(&v[2], &s, 50 * U, 0, 20).await?;
    pays(&v[3], &env.meme, 50 * U, 0, 0).await?;
    pays(&v[4], &env.meme, 50 * U, 0, 0).await?;
    let a = NEAR / 20;
    let op = route(
        &wrap,
        2 * a,
        &meme,
        80 * U,
        vec![
            (
                vec![
                    ex(rhea(v[0].id(), 1, q.id(), SLOW), 1, a, 45 * U),
                    ex(rhea(v[1].id(), 2, r.id(), LEG), 2, a, 45 * U),
                ],
                vec![mid(q.id(), 45 * U, 60 * U), mid(r.id(), 45 * U, 60 * U)],
            ),
            (
                vec![sh(rhea(v[2].id(), 3, s.id(), SLOW), 1, 3, 10_000, 9, 10)],
                vec![mid(s.id(), 40 * U, 60 * U)],
            ),
            (
                vec![
                    sh(rhea(v[3].id(), 4, &meme, LEG), 3, 0, 10_000, 1, 1),
                    sh(rhea(v[4].id(), 5, &meme, LEG), 2, 0, 10_000, 1, 1),
                ],
                vec![],
            ),
        ],
    );
    let send = |t: &Contract, amount: u128| {
        let (stranger, t, ta) = (stranger.clone(), t.id().clone(), ta.clone());
        async move {
            ok(stranger
                .call(&t, "ft_transfer")
                .args_json(json!({"receiver_id": ta, "amount": amount.to_string()}))
                .deposit(NearToken::from_yoctonear(1))
                .transact()
                .await?)
        }
    };
    let tx = exec_async(&env, &u, buy(2 * a, &[q.id(), r.id(), s.id(), &meme], op), "rs35").await?;
    delayed(&v[0], &tx).await?;
    send(&q, 30 * U).await?;
    delayed(&v[2], &tx).await?;
    send(&r, 25 * U).await?;
    let res = finished(&tx).await?;
    landed(&res, &ta);
    assert!(holds(&res).is_empty(), "a device: no Held record for an inflow: {:?}", res.logs());
    assert_eq!(env.ft_balance(q.id(), v[2].id()).await?, 60 * U, "Q traded at max_mid");
    assert_eq!(env.ft_balance(r.id(), v[4].id()).await?, 50 * U, "R traded at its credited amount");
    assert_eq!(env.ft_balance(q.id(), &ta).await?, 20 * U);
    assert_eq!(env.ft_balance(r.id(), &ta).await?, 25 * U, "the late inflow is not counted");
    assert!(route_done(&res).is_some());
    Ok(())
}

/// Plan §6 `route_pause_mid_continues`: the owner pauses automation while layer 1 runs (a device route is not an
/// automation fire, and callbacks run on): the route settles as it would.
#[tokio::test]
async fn route_pause_mid_continues() -> Result<()> {
    let (env, u, set) = two_mids_env("pause").await?;
    let ta = u.account.clone();
    set.pay(60 * U, 40 * U, 20).await?;
    let ops = buy(set.amount(), &[set.q.id(), set.r.id(), env.meme.id()], set.op(&env, 60 * U, 40 * U, true));
    let tx = exec_async(&env, &u, ops, "pause").await?;
    delayed(&set.v[0], &tx).await?;
    ok(u.owner
        .call(&ta, "owner_pause_automation")
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let res = finished(&tx).await?;
    landed(&res, &ta);
    assert!(holds(&res).is_empty(), "{:?}", res.logs());
    assert_eq!(route_done(&res), Some(90 * U));
    all_free(&env, &ta, &[set.q.id(), set.r.id()]).await?;
    Ok(())
}

// ======================================================================================================== RS7, RS37

/// A Q-paired Shards token `id` on the REAL template `t` (venues_chain.rs `q_shards_token`), Q registered for it.
async fn q_shards_token(
    env: &Env,
    factory: &near_workspaces::Account,
    id: &str,
    t: &str,
    q: &Contract,
) -> Result<Contract> {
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
    mint(q, token.id(), 0).await?;
    ok(factory.call(token.id(), "activate").args_json(json!({})).gas(Gas::from_tgas(30)).transact().await?)?;
    Ok(token)
}

/// RS7 (S7, first shape: a Shards sell -> Q -> a Shards buy) on the REAL Shards template: token A (Q-quoted) sold for
/// Q in layer 1 (`sell_exact_in` + `withdraw_quote`), Q measured, all of it buying token B (Q-quoted) in layer 2.
/// Token -> token: no fee. The second shape of S7 (a curve sell -> Q -> classic, on the REAL Q-paid Aidols-family pad
/// patata-monster.near) is v170_route_revshare.rs `rs7_curve_sell_q_classic`.
#[tokio::test]
async fn rs7_shards_sell_q_shards_buy() -> Result<()> {
    let env =
        Env::new_with_dexes(account_wasm(), None, vec![json!({"id": SHARDS_FACTORY, "kind": "ShardsToken"})])
            .await?;
    let factory = shards_factory(&env.worker).await?;
    let q = install_code(&env.worker, "zec.omft.near", &out("mock_ft")).await?;
    ok(q.call("new").transact().await?)?;
    let ta_ = q_shards_token(&env, &factory, "l000105.factory.shardsmarket.near", "v0_2_0", &q).await?;
    let tb = q_shards_token(&env, &factory, "l000112.factory.shardsmarket.near", "v0_2_0", &q).await?;
    let u = env.user("rs7", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    // the root buys A with Q and hands it to the account
    mint(&q, env.root.id(), 1_000 * U).await?;
    for (t, who) in [(&ta_, env.root.id().clone()), (&ta_, ta.clone())] {
        ok(env
            .root
            .call(t.id(), "storage_deposit")
            .args_json(json!({"account_id": who}))
            .deposit(NearToken::from_yoctonear(SHARDS_STORAGE))
            .transact()
            .await?)?;
    }
    let deadline = env.now_ns().await? + 60_000_000_000;
    ok(env
        .root
        .call(q.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": ta_.id(), "amount": (100 * U).to_string(), "msg": shards_buy_msg("seed", 1, deadline)}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let bought = env.ft_balance(ta_.id(), env.root.id()).await?;
    assert!(bought > 0);
    ok(env
        .root
        .call(ta_.id(), "ft_transfer")
        .args_json(json!({"receiver_id": ta, "amount": bought.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let sell = bought / 2;
    let quote: Value =
        ta_.view("quote_sell").args_json(json!({"amount_in": sell.to_string()})).await?.json()?;
    let q_out: u128 = quote["amount_out"].as_str().unwrap().parse()?;
    let min_q = q_out * 99 / 100;
    let op = route(
        ta_.id(),
        sell,
        tb.id(),
        1,
        vec![
            (
                vec![ex(
                    json!({"ShardsSell": {"token": ta_.id(), "amount": "0", "min_out": "0", "gas": (40 * TGAS).to_string()}}),
                    1,
                    sell,
                    min_q,
                )],
                vec![mid(q.id(), min_q, q_out * 2)],
            ),
            (
                vec![sh(
                    json!({"ShardsBuy": {"token": tb.id(), "amount": "0", "min_out": "0", "gas": (50 * TGAS).to_string()}}),
                    1,
                    0,
                    10_000,
                    1,
                    min_q,
                )],
                vec![],
            ),
        ],
    );
    let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": tb.id(), "amount": SHARDS_STORAGE.to_string()}}, op]);
    let f0 = env.near_balance(env.fees.id()).await?;
    let res = exec(&env, &u, ops, "rs7", 1000).await?;
    landed(&res, &ta);
    assert!(holds(&res).is_empty(), "{:?}", res.logs());
    assert!(route_done(&res).is_some_and(|o| o >= 1), "{:?}", res.logs());
    let (used, fee, _) = settled(&res);
    assert_eq!((used, fee), (sell, 0), "token -> token: no fee");
    assert_eq!(env.near_balance(env.fees.id()).await?, f0);
    assert_eq!(env.ft_balance(ta_.id(), &ta).await?, bought - sell);
    assert!(env.ft_balance(tb.id(), &ta).await? > 0, "B bought with the Q the sell paid");
    assert_eq!(env.ft_balance(q.id(), &ta).await?, 0, "all Q spent");
    all_free(&env, &ta, &[q.id(), ta_.id()]).await?;
    burns_within(&env, "RS7", &res, &ta, &[(2, 1)], 1).await?;
    // GF-R8 (B5, CTO ruling 3): the same shape at its searched need, 1/64 of what was bought a try, its bounds wide
    // enough for the curves to move between tries: one TGas under it E_GAS with nothing moved, at it the callbacks
    // within half their budgets
    let s = bought / 64;
    let quote: Value = ta_.view("quote_sell").args_json(json!({"amount_in": s.to_string()})).await?.json()?;
    let qs: u128 = quote["amount_out"].as_str().unwrap().parse()?;
    let op = route(
        ta_.id(),
        s,
        tb.id(),
        1,
        vec![
            (
                vec![ex(
                    json!({"ShardsSell": {"token": ta_.id(), "amount": "0", "min_out": "0", "gas": (40 * TGAS).to_string()}}),
                    1,
                    s,
                    qs / 2,
                )],
                vec![mid(q.id(), qs / 2, qs * 4)],
            ),
            (
                vec![sh(
                    json!({"ShardsBuy": {"token": tb.id(), "amount": "0", "min_out": "0", "gas": (50 * TGAS).to_string()}}),
                    1,
                    0,
                    10_000,
                    1,
                    qs,
                )],
                vec![],
            ),
        ],
    );
    let ops = || {
        json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
            {"StorageDeposit": {"token": tb.id(), "amount": SHARDS_STORAGE.to_string()}}, op.clone()])
    };
    let (need, r) = at_the_need(&env, &u, &ops, "r8-", (200, 1000), &[q.id(), ta_.id(), tb.id()]).await?;
    landed(&r, &ta);
    assert!(holds(&r).is_empty(), "{:?}", r.logs());
    burns_within(&env, &format!("GF-R8 at its need {need}"), &r, &ta, &[(2, 1)], 1).await?;
    assert_eq!(need, file_need("gf_r8_shards_q_shards"), "the file's need (ta-chain-gas.json route.shapes)");
    Ok(())
}

/// RS37 (S37, C70-85): a REAL DCL middle the account was never registered on (MEME): registered by the route's own
/// execute, it lands on the account (DCL's lostfound unchanged) and layer 2 (Plach) trades it. Without MEME's
/// StorageDeposit in the execute the route is refused E_OUTPUT_STORAGE before anything moves.
#[tokio::test]
async fn rs37_dcl_middle_registered_in_the_execute() -> Result<()> {
    let env = mids_env(&[], None).await?;
    let pid = env.dcl_pool().await?;
    let q = token(&env, "q").await?;
    let pl = plach_venue(&env, &[&q]).await?;
    let u = env.user("rs37", 10 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let a = NEAR / 10;
    let quote: Value = env
        .worker
        .view(env.dcl.id(), "quote")
        .args_json(json!({"pool_ids": [pid], "input_token": wrap, "output_token": meme, "input_amount": a.to_string()}))
        .await?
        .json()?;
    let quote: u128 = quote["amount"].as_str().unwrap().parse()?;
    let min_mid = quote * 99 / 100;
    pays(&pl, &q, 100 * U, 0, 0).await?;
    let lost = || async {
        Ok::<Value, anyhow::Error>(
            env.worker
                .view(env.dcl.id(), "get_lostfound")
                .args_json(json!({"token_id": meme}))
                .await?
                .json()?,
        )
    };
    let lf0 = lost().await?;
    let op = route(
        &wrap,
        a,
        q.id(),
        90 * U,
        vec![
            (
                vec![ex(
                    json!({"DclSwap": {"dex": env.dcl.id(), "pool_ids": [pid], "gas": (LEG * TGAS).to_string()}}),
                    1,
                    a,
                    min_mid,
                )],
                vec![mid(&meme, min_mid, quote * 101 / 100)],
            ),
            (vec![sh(plach(&env, &meme, q.id(), LEG), 1, 0, 10_000, 90 * U, min_mid)], vec![]),
        ],
    );
    let bare = buy(a, &[q.id()], op.clone());
    let r = exec(&env, &u, bare, "rs37a", 1000).await?;
    fails_with(&r, "E_OUTPUT_STORAGE");
    let res = exec(&env, &u, buy(a, &[&meme, q.id()], op), "rs37", 1000).await?;
    landed(&res, &ta);
    assert!(holds(&res).is_empty(), "{:?}", res.logs());
    assert!(route_done(&res).is_some(), "{:?}", res.logs());
    assert!(
        env.ft_balance(&meme, pl.id()).await? >= min_mid,
        "the DCL MEME landed on the account and went on"
    );
    assert_eq!(lost().await?, lf0, "DCL's lostfound unchanged");
    assert_eq!(env.ft_balance(q.id(), &ta).await?, 100 * U);
    Ok(())
}

// ======================================================================================================== listing, entry

/// CTO ruling (26 Nov 12:52Z, the 2.5 residual): one route's holds push older Held records off the listing (at most
/// MAX_HELD_LISTED 32): each pushed one emits `route_unlisted` with its q and amount, and its record is freed (B5, CTO
/// ruling 2: readable by id while listed, then by its `route_unlisted` event), its token free.
/// Seven routes of five middles each, every middle short (`below_mid`): 35 records, the oldest 3 unlisted.
#[tokio::test]
async fn route_holds_push_older_off_the_listing() -> Result<()> {
    let names: Vec<String> = (1..=10).map(|i| format!("v{i}")).collect();
    let env = mids_env(&names.iter().map(String::as_str).collect::<Vec<_>>(), None).await?;
    let mut ts = vec![];
    for t in ["q", "r", "s", "t", "w"] {
        ts.push(token(&env, t).await?);
    }
    let tr: Vec<&Contract> = ts.iter().collect();
    let mut v = vec![];
    for n in &names {
        v.push(venue(&env, n, &tr).await?);
    }
    let u = env.user("lst", 20 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let a = NEAR / 100;
    for i in 0..5 {
        pays(&v[i], &ts[i], 50 * U, 0, 0).await?;
        mint(&ts[i], v[i].id(), 1_000 * U).await?;
    }
    let l1 =
        (0..5).map(|i| ex(rhea(v[i].id(), i as u64 + 1, ts[i].id(), LEG), i as u8 + 1, a, 60 * U)).collect();
    let mids = ts.iter().map(|t| mid(t.id(), 60 * U, 100 * U)).collect();
    let l2 = (0..5)
        .map(|i| sh(rhea(v[i + 5].id(), i as u64 + 6, &meme, 30), i as u8 + 1, 0, 10_000, 1, 1))
        .collect();
    let op = route(&wrap, 5 * a, &meme, 300 * U, vec![(l1, mids), (l2, vec![])]);
    let mut regs: Vec<&AccountId> = ts.iter().map(|t| t.id()).collect();
    regs.push(&meme);
    let mut unlisted = vec![];
    for n in 0..7 {
        let res = exec(&env, &u, buy(5 * a, &regs, op.clone()), &format!("l{n}"), 1000).await?;
        landed(&res, &ta);
        // five reads, five measures, five holds (a full listing from l6 on), nothing sent
        burns_within(&env, &format!("LIST l{n}"), &res, &ta, &[(10, 5)], 5).await?;
        assert_eq!(holds(&res).len(), 5, "{:?}", res.logs());
        assert!(holds(&res).iter().all(|h| h.2 == "below_mid"));
        unlisted.extend(events(&res, "route_unlisted").into_iter().map(|e| {
            let f = |k: &str| e[k].as_str().unwrap().to_string();
            (f("id"), f("q"), f("amount"))
        }));
    }
    let want: Vec<(String, String, String)> =
        (0..3).map(|i| (format!("l0:{}", i + 1), ts[i].id().to_string(), (50 * U).to_string())).collect();
    assert_eq!(unlisted, want, "the oldest pushed off, one event each, with its q and amount");
    let listed: Value = env.worker.view(&ta, "get_routes").await?.json()?;
    assert_eq!(listed.as_array().map(|l| l.len()), Some(32), "{listed}");
    for (id, _, _) in &unlisted {
        let rec: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": id})).await?.json()?;
        assert_eq!(rec, Value::Null, "{id}: its record is freed");
    }
    all_free(&env, &ta, &regs[..5]).await?;
    assert_eq!(env.ft_balance(ts[0].id(), &ta).await?, 7 * 50 * U, "every held Q in the wallet, spendable");
    // the layer callbacks at max inputs (the 2x rule), on the full listing: `on_route_layer` reads 5 legs and measures
    // 5 middles and sends 5 legs; each of those fails (MIN_SWAP_GAS is below the token's ft_transfer_call), so
    // `on_route_settled` reads 5 legs and writes 5 `leg_failed` holds, each unlisting the oldest
    let g = route_const_lib("MIN_SWAP_GAS");
    let l1 =
        (0..5).map(|i| ex(rhea(v[i].id(), i as u64 + 1, ts[i].id(), LEG), i as u8 + 1, a, 40 * U)).collect();
    let mids = ts.iter().map(|t| mid(t.id(), 40 * U, 100 * U)).collect();
    let l2 = (0..5)
        .map(|i| sh(rhea(v[i + 5].id(), i as u64 + 6, &meme, g), i as u8 + 1, 0, 10_000, 1, 1))
        .collect();
    let op = route(&wrap, 5 * a, &meme, 200 * U, vec![(l1, mids), (l2, vec![])]);
    // layer 2's venues report their whole input unused (or run out of gas first): either way the leg fails
    for x in &v[5..] {
        ok(x.call("set")
            .args_json(json!({"mode": "transfer", "out": null, "pay": "0", "unused": (1_000 * U).to_string(),
                "refund": "0", "blocks": "0"}))
            .transact()
            .await?)?;
    }
    let res = exec(&env, &u, buy(5 * a, &regs, op), "max", 1000).await?;
    landed(&res, &ta);
    let h = holds(&res);
    assert_eq!(h.len(), 5, "{:?}", res.logs());
    assert!(h.iter().all(|x| x.1 == 50 * U && x.2 == "leg_failed"), "{h:?}");
    assert_eq!(events(&res, "route_unlisted").len(), 5);
    burns_within(&env, "MAX", &res, &ta, &[(10, 5)], 5).await?;
    all_free(&env, &ta, &regs[..5]).await?;
    Ok(())
}

/// The route's execute at the most middles that land (plan finding F1, CTO ruling 27 Nov: no new cap, rule 15's
/// G_route <= 940 decides; each middle also brings its C70-85 StorageDeposit): stepped m = 1, 2, .. until the first
/// refusal, so the widest m lands and m + 1 is refused E_GAS, on a line of legs at MIN_SWAP_GAS alternating two venues, at a full seen-id table: its own burn
/// past a plain one-swap execute's (read at the same seen-id table; each middle's C70-85 StorageDeposit op is in the
/// route's delta, so the per-middle slope is an upper bound on the route's own) against GAS_ROUTE_EXEC(l, m) (chain/route.rs, read from the source), at least 2x it at every size (the plan's §3
/// rule); the per-middle slope sets ROUTE_EXEC_PER_MID.
#[tokio::test]
async fn wp5b_entry_route_at_max_inputs() -> Result<()> {
    let env = mids_env(&["va", "vb"], None).await?;
    let mut ts = vec![];
    // MAX_ROUTE_LEGS 16: a line of 16 legs has 15 middles
    for i in 1..=15 {
        ts.push(token(&env, &format!("m{i}")).await?);
    }
    let tr: Vec<&Contract> = ts.iter().collect();
    let (va, vb) = (venue(&env, "va", &tr).await?, venue(&env, "vb", &tr).await?);
    let u = env.user("ent", 40 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let ta = u.account.clone();
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    ok(exec(&env, &u, env.buy_ops(NEAR / 10, 1, true), "first", 300).await?)?;
    ceiling::seen_full(&env.worker, &ta).await?;
    let g = route_const_lib("MIN_SWAP_GAS");
    let mut over = vec![];
    let (per_leg, per_mid) = (route_const("ROUTE_EXEC_PER_LEG"), route_const("ROUTE_EXEC_PER_MID"));
    let mut worst: f64 = 0.0;
    let mut landed_at = 0;
    let mut refused_at = None;
    for m in 1usize..=15 {
        let line = |m: usize| {
            let tok = |i: usize| {
                if i == 0 {
                    wrap.clone()
                } else if i == m + 1 {
                    meme.clone()
                } else {
                    ts[i - 1].id().clone()
                }
            };
            let layers = (0..=m)
                .map(|i| {
                    let body = rhea(if i % 2 == 0 { va.id() } else { vb.id() }, i as u64 + 1, &tok(i + 1), g);
                    let to = if i == m { 0 } else { i as u8 + 1 };
                    let leg = if i == 0 {
                        ex(body, to, NEAR / 100, 1)
                    } else {
                        sh(body, i as u8, to, 10_000, 1, 1_000_000)
                    };
                    let mids = if i == m { vec![] } else { vec![mid(&tok(i + 1), 1, U)] };
                    (vec![leg], mids)
                })
                .collect();
            let mut regs: Vec<&AccountId> = ts[..m].iter().map(|t| t.id()).collect();
            regs.push(&meme);
            buy(NEAR / 100, &regs, route(&wrap, NEAR / 100, &meme, 1, layers))
        };
        ceiling::seen_full(&env.worker, &ta).await?;
        let r = exec(&env, &u, env.buy_ops(NEAR / 10, 1, true), &format!("p{m}"), 300).await?;
        landed(&r, &ta);
        let plain = own_burns(&env, &r, &ta)
            .await?
            .iter()
            .filter(|x| x.0 == "execute")
            .map(|x| x.2)
            .fold(f64::NAN, f64::max);
        ceiling::seen_full(&env.worker, &ta).await?;
        let r = exec(&env, &u, line(m), &format!("e{m}"), 1000).await?;
        if !r.is_success() {
            println!("ENTRY {m} middles: refused {:?}", r.failures());
            assert!(format!("{:?}", r.failures()).contains("E_GAS"), "{m}: {:?}", r.failures());
            refused_at = Some(m);
            break;
        }
        landed(&r, &ta);
        landed_at = m;
        let e = own_burns(&env, &r, &ta)
            .await?
            .iter()
            .filter(|x| x.0 == "execute")
            .map(|x| x.2)
            .fold(f64::NAN, f64::max);
        let delta = e - plain;
        let term = ((m as u64 + 1) * per_leg + m as u64 * per_mid) as f64;
        // what 2x the burn asks of each middle past the per-leg term
        let slope = (2.0 * delta - (m as f64 + 1.0) * per_leg as f64) / m as f64;
        worst = worst.max(slope);
        println!(
            "ENTRY {m} middles ({} legs): execute {e:.3} TGas at 2.0 MB, plain {plain:.3}, delta {delta:.3}, 2x {:.3}, \
             GAS_ROUTE_EXEC {term:.0}; per middle past 2x a leg's {per_leg}: {slope:.3}",
            m + 1,
            2.0 * delta
        );
        if term < 2.0 * delta {
            over.push(format!(
                "{m} middles: GAS_ROUTE_EXEC {term} < 2x the route's own burn {:.3}",
                2.0 * delta
            ));
        }
    }
    assert!(over.is_empty(), "{over:?}");
    println!(
        "ENTRY: widest line {landed_at} middles lands, {refused_at:?} refused E_GAS; the worst per-middle term \
         {worst:.3} TGas (ROUTE_EXEC_PER_MID {per_mid})"
    );
    assert!(landed_at >= 1, "a line of middles lands");
    assert_eq!(refused_at, Some(landed_at + 1), "the widest line lands and one middle more is refused E_GAS");
    Ok(())
}

/// A lib.rs constant `pub const <name>: u64 = <n>;` (TGas).
fn route_const_lib(name: &str) -> u64 {
    let p = format!("{}/../trading-account/src/lib.rs", env!("CARGO_MANIFEST_DIR"));
    let src = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let pre = format!("pub const {name}: u64 = ");
    let v = src
        .lines()
        .find_map(|l| l.strip_prefix(&pre)?.strip_suffix(';'))
        .unwrap_or_else(|| panic!("no {name}"));
    v.parse().unwrap_or_else(|_| panic!("{name} = {v}"))
}
