//! Card queue-contract, TA 1.7.0 C70-42 slice B, B5: route gas and storage rows (docs/contracts/c70-42-slice-b-plan.md
//! §3, the B5 row, B3 ruling 4). Venues: REAL wrap.near; mock-venue contracts registered as Rhea classic venues
//! (`v<i>.test.near`), each paying a set amount of its output token. Middles are mock_ft tokens; token_out is MEME.
//!
//! Account wasm: NT_ACCOUNT_WASM, else out/trading_account.wasm (`./build.sh` first).
//!
//!   cargo test --test v170_route_gas -- --test-threads 4 --nocapture
use anyhow::Result;
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas as NearGas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};

const U: u128 = 1_000_000_000_000_000_000;
const LEG: u64 = 80;

fn account_wasm() -> Option<Vec<u8>> {
    std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"))
}

fn vid(name: &str) -> String {
    format!("{name}.test.near")
}

async fn token(env: &Env, name: &str) -> Result<Contract> {
    let t = sub(&env.root, name, 20 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(t.call("new").transact().await?)?;
    Ok(t)
}

async fn mint(t: &Contract, to: &AccountId, amount: u128) -> Result<()> {
    ok(t.call("mint").args_json(json!({"account_id": to, "amount": amount.to_string()})).transact().await?)
}

/// A mock venue `name`, registered on wNEAR, MEME and every token of `tokens`.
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

/// The venue pays `pay` of `out` (minted to it) for what it is sent.
async fn pays(v: &Contract, out: &Contract, pay: u128) -> Result<()> {
    mint(out, v.id(), pay).await?;
    ok(v.call("set")
        .args_json(
            json!({"mode": "transfer", "out": out.id(), "pay": pay.to_string(), "unused": "0", "refund": "0",
            "blocks": "0"}),
        )
        .transact()
        .await?)
}

fn rhea(v: &AccountId, pool: u64, tout: &AccountId, tgas: u64) -> Value {
    json!({"RheaSwap": {"dex": v, "hops": [{"pool_id": pool, "token_out": tout}], "gas": (tgas * TGAS).to_string()}})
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

fn landed(r: &ExecutionFinalResult, ta: &AccountId) {
    assert!(r.is_success(), "{:?} {:?}", r.failures(), r.logs());
    let own: Vec<_> = r.receipt_failures().into_iter().filter(|f| f.executor_id == *ta).collect();
    assert!(own.is_empty(), "a receipt of the account failed: {own:?} {:?}", r.logs());
}

async fn usage(env: &Env, ta: &AccountId) -> Result<u64> {
    Ok(env.worker.view_account(ta).await?.storage_usage)
}

type State = std::collections::BTreeMap<Vec<u8>, usize>;

/// The account's records: key -> value length.
async fn state(env: &Env, ta: &AccountId) -> Result<State> {
    Ok(env.worker.view_state(ta).await?.into_iter().map(|(k, v)| (k, v.len())).collect())
}

/// A changed record: its key, its value's length before and after (None: absent).
type Change = (String, Option<usize>, Option<usize>);

/// Each record `after` added, removed or resized from `before`, and the protocol's storage bytes (key + value + 40 a
/// record) they changed, summed.
fn state_diff(before: &State, after: &State) -> (Vec<Change>, i64) {
    let cost = |k: &[u8], v: Option<&usize>| v.map_or(0, |v| (k.len() + v + 40) as i64);
    let mut rows = vec![];
    let mut sum = 0;
    for k in before.keys().chain(after.keys().filter(|k| !before.contains_key(*k))) {
        let (b, a) = (before.get(k), after.get(k));
        if b != a {
            sum += cost(k, a) - cost(k, b);
            rows.push((String::from_utf8_lossy(k).into_owned(), b.copied(), a.copied()));
        }
    }
    (rows, sum)
}

/// B3 ruling 4 (open for B5): the storage one Held record keeps. A route NEAR -> {Q1, Q2, Q3} (v1-v3, layer 1) -> MEME
/// (w1-w3, layer 2), run three times on one account with ids of one length: every middle in its bounds (no hold), one
/// middle below its min_mid (one Held record, `below_mid`), all three below (three). The account's storage_usage
/// grows by what each run keeps; the difference between runs is the Held records' own bytes (the record under
/// `rt<id>:<m>`, its id in the route index `ri` and the Held listing `rh` while listed), read record by record from the
/// account's state. Printed for the hand-back and
/// bounded here by the record's borsh layout (chain/store.rs `Route`).
#[tokio::test]
async fn held_record_storage() -> Result<()> {
    let names = ["v1", "v2", "v3", "w1", "w2", "w3"];
    let extra = names.iter().map(|v| json!({"id": vid(v), "kind": "RheaClassic"})).collect();
    let env = Env::new_with_dexes(account_wasm(), None, extra).await?;
    let qs = [token(&env, "q1").await?, token(&env, "q2").await?, token(&env, "q3").await?];
    let refs: Vec<&Contract> = qs.iter().collect();
    let mut v = vec![];
    for n in names {
        v.push(venue(&env, n, &refs).await?);
    }
    let u = env.user("hs", 20 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    let (wrap, meme) = (env.wrap.id().clone(), env.meme.id().clone());
    let a = NEAR / 100;
    let op = || {
        let l1: Vec<Value> = (0..3)
            .map(|i| {
                json!({"leg": rhea(v[i].id(), i as u64 + 1, qs[i].id(), LEG), "from": 0, "to": i + 1,
                "input": {"Exact": {"amount": a.to_string(), "min_out": (90 * U).to_string()}}})
            })
            .collect();
        let mids: Vec<Value> = (0..3)
            .map(|i| json!({"token": qs[i].id(), "min_mid": (90 * U).to_string(), "max_mid": (110 * U).to_string()}))
            .collect();
        let l2: Vec<Value> = (0..3)
            .map(|i| {
                json!({"leg": rhea(v[3 + i].id(), i as u64 + 4, &meme, LEG), "from": i + 1, "to": 0,
                "input": {"Share": {"bps": 10_000, "rate": {"out": "1", "per": "2"}}}})
            })
            .collect();
        let mut ops: Vec<Value> = vec![json!({"NearDeposit": {"amount": (3 * a).to_string()}})];
        for t in qs.iter().map(|q| q.id()).chain([&meme]) {
            ops.push(json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}}));
        }
        ops.push(json!({"Route": {"token_in": wrap, "amount": (3 * a).to_string(), "token_out": meme,
            "min_final": (135 * U).to_string(), "layers": [{"legs": l1, "mids": mids}, {"legs": l2, "mids": []}]}}));
        Value::Array(ops)
    };
    let run = |id: &'static str, below: usize| {
        let (env, u, v, qs, op) = (&env, &u, &v, &qs, &op);
        async move {
            for i in 0..3 {
                pays(&v[i], &qs[i], if i < below { 50 * U } else { 100 * U }).await?;
                pays(&v[3 + i], &env.meme, 50 * U).await?;
            }
            let before = usage(env, &u.account).await?;
            let st0 = state(env, &u.account).await?;
            let exp = env.now_ns().await? + 60_000_000_000;
            let r = env.exec_tgas(&u.device, &u.account, op(), id, 60 * NEAR, exp, 1000).await?;
            landed(&r, &u.account);
            let held = events(&r, "route_held");
            assert_eq!(held.len(), below, "{:?}", r.logs());
            assert!(held.iter().all(|h| h["reason"] == "below_mid"), "{held:?}");
            let (rows, sum) = state_diff(&st0, &state(env, &u.account).await?);
            println!("HELD {id} ({below} held): records changed {rows:?}, {sum} B by their sizes");
            anyhow::Ok(usage(env, &u.account).await? as i64 - before as i64)
        }
    };
    // a first run registers the tokens (the StorageDeposits' records), so each measured run starts from the same state
    run("hs-000", 0).await?;
    let d0 = run("hs-001", 0).await?;
    let d1 = run("hs-002", 1).await?;
    let d3 = run("hs-003", 3).await?;
    // each run is a new route id: what it keeps past the seen id (`d0`, STATE's entry) is its own records
    let one = d1 - d0;
    let each = (d3 - d0) / 3;
    assert_eq!((d3 - d0) % 3, 0, "three records of one size");
    println!(
        "HELD storage: a route keeping none {d0} B (its seen id), one Held record +{one} B (the first: `ri` and `rh` \
         created), three +{} B ({each} each); id length {} (\"hs-00N:m\"), q {} B, origin {} B",
        d3 - d0,
        "hs-002:1".len(),
        qs[0].id().as_str().len(),
        wrap.as_str().len()
    );
    // the record's borsh layout (chain/store.rs `Route`): 162 fixed bytes (the three strings' length prefixes in) +
    // q + origin, under `rt` + its id, the protocol's 40 B a record; its id (4 + len) in `ri` and in `rh` while listed;
    // the first Held route also creates `ri` and `rh` (40 + 2 + 4 each)
    let id = "hs-002:1".len() as i64;
    let q = qs[0].id().as_str().len() as i64;
    let layout = 40 + 2 + id + 162 + q + wrap.as_str().len() as i64 + 2 * (4 + id);
    let worst = 40 + 2 + 67 + 162 + 64 + 64 + 2 * (4 + 67);
    println!(
        "HELD layout: {layout} B a listed record at these ids; at the longest (a 64-byte route id + \":15\", q and \
         origin 64 B) {worst} B listed, {} B unlisted",
        worst - 2 * (4 + 67)
    );
    assert_eq!(each, layout, "a Held record keeps what its layout says");
    assert_eq!(one, layout + 2 * (40 + 2 + 4), "the first also creates `ri` and `rh`");
    Ok(())
}

// ======================================================================================================== gas rows

fn ex(body: Value, to: usize, amount: u128, min: u128) -> Value {
    json!({"leg": body, "from": 0, "to": to, "input": {"Exact": {"amount": amount.to_string(), "min_out": min.to_string()}}})
}

/// A share leg: `bps` of middle `from`, at least 1 per 1,000,000 of what it is sent.
fn sh(body: Value, from: usize, to: usize, bps: u64) -> Value {
    json!({"leg": body, "from": from, "to": to, "input": {"Share": {"bps": bps, "rate": {"out": "1", "per": "1000000"}}}})
}

/// A share leg at least 1 per 2 of what it is sent: a later middle's min_mid can be half the one before (rule 14).
fn half(body: Value, from: usize, to: usize, bps: u64) -> Value {
    json!({"leg": body, "from": from, "to": to, "input": {"Share": {"bps": bps, "rate": {"out": "1", "per": "2"}}}})
}

fn mid(t: &AccountId, min: u128, max: u128) -> Value {
    json!({"token": t, "min_mid": min.to_string(), "max_mid": max.to_string()})
}

type Layers = Vec<(Vec<Value>, Vec<Value>)>;

/// A NEAR buy: `near` wrapped, each of `regs` registered (C70-85), the route `layers` (legs, middles) from wNEAR to
/// MEME at `min_final`.
fn buy(env: &Env, near: u128, regs: &[&AccountId], layers: Layers, min_final: u128) -> Value {
    let mut ops = vec![json!({"NearDeposit": {"amount": near.to_string()}})];
    for t in regs {
        ops.push(json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}}));
    }
    let layers: Vec<Value> =
        layers.into_iter().map(|(legs, mids)| json!({"legs": legs, "mids": mids})).collect();
    ops.push(
        json!({"Route": {"token_in": env.wrap.id(), "amount": near.to_string(), "token_out": env.meme.id(),
        "min_final": min_final.to_string(), "layers": layers}}),
    );
    Value::Array(ops)
}

async fn exec(env: &Env, u: &User, ops: Value, id: &str, tgas: u64) -> Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    env.exec_tgas(&u.device, &u.account, ops, id, 60 * NEAR, exp, tgas).await
}

fn holds(r: &ExecutionFinalResult) -> Vec<(String, String)> {
    events(r, "route_held")
        .iter()
        .map(|h| (h["id"].as_str().unwrap().to_string(), h["reason"].as_str().unwrap().to_string()))
        .collect()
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

/// A lib.rs constant `pub const <name>: u64 = <n>;` (TGas).
fn lib_const(name: &str) -> u64 {
    let p = format!("{}/../trading-account/src/lib.rs", env!("CARGO_MANIFEST_DIR"));
    let src = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
    let pre = format!("pub const {name}: u64 = ");
    let v = src
        .lines()
        .find_map(|l| l.strip_prefix(&pre)?.strip_suffix(';'))
        .unwrap_or_else(|| panic!("no {name}"));
    v.parse().unwrap_or_else(|_| panic!("{name} = {v}"))
}

/// `on_route_layer`'s budget (chain/route.rs `gas_route_layer_cb`) for `legs` legs and `mids` middles, TGas.
fn layer_budget(legs: u64, mids: u64) -> f64 {
    load_2mb()
        + (route_const("BURN_ROUTE_LAYER_BASE")
            + legs * route_const("BURN_ROUTE_LAYER_PER_LEG")
            + mids * route_const("BURN_ROUTE_PER_MID")) as f64
        + 2.0
}

/// `on_route_settled`'s (`gas_route_settled_cb`) for a last layer of `legs` legs, TGas.
fn settled_budget(legs: u64) -> f64 {
    load_2mb() + (route_const("BURN_ROUTE_SETTLED") + legs * route_const("BURN_ROUTE_PER_LEG")) as f64 + 2.0
}

/// RS38 (the 2x rule, plan §3 item 3): prints every receipt of the account in `r` at 2.0 MB loading and asserts each
/// `on_route_layer` (`shape`: per callback in order, the (legs, middles) `gas_after` keys it on) and the
/// `on_route_settled` (`last`: its legs) burn at most half their budget.
async fn burns_within(
    env: &Env,
    what: &str,
    r: &ExecutionFinalResult,
    ta: &AccountId,
    shape: &[(u64, u64)],
    last: u64,
) -> Result<()> {
    let gap = load_gap();
    let mut k = 0;
    let mut over = vec![];
    for (to, m, att, burnt) in pages::receipt_gas(env, r, ta).await? {
        if to != ta.as_str() {
            continue;
        }
        let b = burnt + gap;
        let budget = match m.as_str() {
            "on_route_layer" => {
                let (l, mm) = shape[k];
                k += 1;
                layer_budget(l, mm)
            }
            "on_route_settled" => settled_budget(last),
            _ => {
                println!("BURN {what}: {m} {b:.3} TGas at 2.0 MB of {att:.3} attached");
                continue;
            }
        };
        println!(
            "BURN {what}: {m} {b:.3} TGas at 2.0 MB of {att:.3} attached, budget {budget:.3}, half {:.3}",
            budget / 2.0
        );
        if b > budget / 2.0 {
            over.push(format!("{m} {b:.3} > half its budget {budget:.3}"));
        }
    }
    assert_eq!(k, shape.len(), "{what}: every layer callback ran");
    assert!(over.is_empty(), "{what}: {over:?}");
    Ok(())
}

/// The search (B3 ruling 1, plan §3): the smallest attach in `lo..=hi` that `execute` accepts (bisection, each try
/// that lands trades), then attach - 1 refused E_GAS with nothing moved: the account's wNEAR, MEME and `mids`
/// balances as before and every middle's lock free.
async fn at_the_need(
    env: &Env,
    u: &User,
    ops: &dyn Fn() -> Value,
    tag: &str,
    (mut lo, mut hi): (u64, u64),
    mids: &[&AccountId],
) -> Result<(u64, ExecutionFinalResult)> {
    let ta = &u.account;
    let mut best = None;
    let mut i = 0;
    while lo <= hi {
        let m = (lo + hi) / 2;
        i += 1;
        // a full seen-id table at every try (each landed execute adds an unexpired id: policy.rs SeenOrders::insert)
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
    let mut tokens: Vec<&AccountId> = vec![env.wrap.id(), env.meme.id()];
    tokens.extend(mids);
    let mut before = vec![];
    for t in &tokens {
        before.push(env.ft_balance(t, ta).await?);
    }
    ceiling::seen_full(&env.worker, ta).await?;
    let below = exec(env, u, ops(), &format!("{tag}-1"), need - 1).await?;
    assert!(
        format!("{:?}", below.failures()).contains("E_GAS"),
        "{tag} at {}: {:?}",
        need - 1,
        below.failures()
    );
    for (t, b) in tokens.iter().zip(before) {
        assert_eq!(env.ft_balance(t, ta).await?, b, "{tag}: {t} moved under the refused attach");
    }
    for t in mids {
        let l: Value = env.worker.view(ta, "get_q_lock").args_json(json!({"q": t})).await?.json()?;
        assert_eq!(l, Value::Null, "{tag}: {t} locked after the refused attach");
    }
    println!("NEED {tag}: lands at {need} TGas, {} refused E_GAS with nothing moved", need - 1);
    Ok((need, r))
}

/// An env with `ntok` middle tokens m1.., mock venues a1..a`na` (layer 1, a_i paying m_(i mod ntok) 100 at once) and
/// b1..b`nb` (later layers, each leaving its whole input unused: the leg fails and its middle is held), all
/// registered as Rhea classic venues, and a user.
struct Gas {
    env: Env,
    u: User,
    m: Vec<Contract>,
    a: Vec<Contract>,
    b: Vec<Contract>,
}

async fn gas_env(tag: &str, ntok: usize, na: usize, nb: usize) -> Result<Gas> {
    let names: Vec<String> =
        (1..=na).map(|i| format!("{tag}a{i}")).chain((1..=nb).map(|i| format!("{tag}b{i}"))).collect();
    let extra = names.iter().map(|v| json!({"id": vid(v), "kind": "RheaClassic"})).collect();
    let env = Env::new_with_dexes(account_wasm(), None, extra).await?;
    let mut m = vec![];
    for i in 1..=ntok {
        m.push(token(&env, &format!("m{i}")).await?);
    }
    let refs: Vec<&Contract> = m.iter().collect();
    let (mut a, mut b) = (vec![], vec![]);
    for (i, n) in names.iter().enumerate() {
        let v = venue(&env, n, &refs).await?;
        if i < na {
            let out = &m[i % ntok];
            mint(out, v.id(), 100_000 * U).await?;
            pays(&v, out, 100 * U).await?;
            a.push(v);
        } else {
            ok(v.call("set")
                .args_json(
                    json!({"mode": "transfer", "out": null, "pay": "0", "unused": (1_000_000 * U).to_string(),
                    "refund": "0", "blocks": "0"}),
                )
                .transact()
                .await?)?;
            b.push(v);
        }
    }
    let u = env.user(tag, 60 * NEAR, (60 * NEAR, 200 * NEAR)).await?;
    Ok(Gas { env, u, m, a, b })
}

/// The Held listing full (MAX_HELD_LISTED 32): routes of `k` middles each short of its min_mid (`below_mid`), until
/// `get_routes` lists 32.
async fn listing_full(g: &Gas, k: usize) -> Result<()> {
    let a = NEAR / 100;
    let l1: Vec<Value> =
        (0..k).map(|i| ex(rhea(g.a[i].id(), i as u64 + 1, g.m[i].id(), LEG), i + 1, a, 200 * U)).collect();
    let mids: Vec<Value> = (0..k).map(|i| mid(g.m[i].id(), 200 * U, 1_000 * U)).collect();
    let l2: Vec<Value> = (0..k)
        .map(|i| sh(rhea(g.b[i].id(), 100 + i as u64, g.env.meme.id(), 30), i + 1, 0, 10_000))
        .collect();
    let mut regs: Vec<&AccountId> = g.m[..k].iter().map(|t| t.id()).collect();
    regs.push(g.env.meme.id());
    for n in 0..64 {
        let listed: Value = g.env.worker.view(&g.u.account, "get_routes").await?.json()?;
        if listed.as_array().map_or(0, |l| l.len()) >= 32 {
            return Ok(());
        }
        let ops =
            buy(&g.env, k as u128 * a, &regs, vec![(l1.clone(), mids.clone()), (l2.clone(), vec![])], 1);
        let r = exec(&g.env, &g.u, ops, &format!("fill{n}"), 1000).await?;
        landed(&r, &g.u.account);
        assert_eq!(holds(&r).len(), k, "{:?}", r.logs());
    }
    anyhow::bail!("the Held listing never reached 32")
}

/// RS38 + GF-R12 (plan §3, B3 ruling 1: the widest shape rule 15 admits, found by search) for the layer callback and
/// the settle's holds: NEAR -> k middles (k legs at LEG, each filling its middle) -> MEME (k share legs at
/// MIN_SWAP_GAS, each failing, so the settle holds every middle `leg_failed`, each a new Held record that pushes the
/// oldest off a full listing), on a full Held listing and a full seen-id table. k = 1, 2, .. until the first E_GAS
/// (rule 15): every landed k within half its budgets, the widest at its searched attach (attach - 1 refused E_GAS,
/// nothing moved). The route's callbacks read no order record (the order index is read by place / fire / migrate
/// only, lib.rs `order_index`), so the 1,024-order state of spec §5.3 does not change their burn.
#[tokio::test]
async fn rs38_fan_widest_layer_and_settle_holds() -> Result<()> {
    let g = gas_env("f", 8, 8, 8).await?;
    let (env, u) = (&g.env, &g.u);
    let ta = u.account.clone();
    listing_full(&g, 4).await?;
    let gmin = lib_const("MIN_SWAP_GAS");
    let a = NEAR / 100;
    let shape = |k: usize| {
        let l1: Vec<Value> =
            (0..k).map(|i| ex(rhea(g.a[i].id(), i as u64 + 1, g.m[i].id(), LEG), i + 1, a, 1)).collect();
        let mids: Vec<Value> = (0..k).map(|i| mid(g.m[i].id(), 1, 1_000 * U)).collect();
        let l2: Vec<Value> = (0..k)
            .map(|i| sh(rhea(g.b[i].id(), 100 + i as u64, env.meme.id(), gmin), i + 1, 0, 10_000))
            .collect();
        let mut regs: Vec<&AccountId> = g.m[..k].iter().map(|t| t.id()).collect();
        regs.push(env.meme.id());
        buy(env, k as u128 * a, &regs, vec![(l1, mids), (l2, vec![])], 1)
    };
    let mut widest = 0;
    let mut refused = None;
    for k in 1..=8 {
        ceiling::seen_full(&env.worker, &ta).await?;
        let r = exec(env, u, shape(k), &format!("k{k}"), 1000).await?;
        if !r.is_success() {
            assert!(format!("{:?}", r.failures()).contains("E_GAS"), "{k}: {:?}", r.failures());
            refused = Some(k);
            break;
        }
        landed(&r, &ta);
        let h = holds(&r);
        assert_eq!(h.len(), k, "{:?}", r.logs());
        assert!(h.iter().all(|x| x.1 == "leg_failed"), "{h:?}");
        assert_eq!(events(&r, "route_unlisted").len(), k, "each hold pushes the oldest off the full listing");
        let s = [(2 * k as u64, k as u64)];
        burns_within(env, &format!("RS38 fan k={k}"), &r, &ta, &s, k as u64).await?;
        widest = k;
    }
    println!(
        "RS38 fan: widest k = {widest} ({} legs, {widest} middles) lands, {refused:?} refused E_GAS",
        2 * widest
    );
    // MAX_ROUTE_LEGS 16 bounds k at 8 when rule 15 does not
    assert!(
        refused == Some(widest + 1) || widest == 8,
        "the widest lands and one more middle is refused E_GAS"
    );
    let ops = || shape(widest);
    let mids: Vec<&AccountId> = g.m[..widest].iter().map(|t| t.id()).collect();
    ceiling::seen_full(&env.worker, &ta).await?;
    let (need, r) = at_the_need(env, u, &ops, "fan-need", (300, 1000), &mids).await?;
    landed(&r, &ta);
    let s = [(2 * widest as u64, widest as u64)];
    burns_within(env, &format!("RS38 fan k={widest} at its need {need}"), &r, &ta, &s, widest as u64).await?;
    assert_eq!(need, file_need("rs38_fan_widest"), "the file's need (ta-chain-gas.json route.shapes)");
    Ok(())
}

/// RS38 for the settle's reads: one middle and the widest last layer: NEAR -> Q (one leg at LEG) -> MEME (n share
/// legs of Q at MIN_SWAP_GAS, each failing: the settle reads n legs and holds Q's part n times into one record), on a
/// full Held listing and a full seen-id table. n = 2, 3, .. until the first E_GAS or MAX_ROUTE_LEGS 16 (15 here).
#[tokio::test]
async fn rs38_one_middle_widest_last_layer() -> Result<()> {
    let g = gas_env("w", 4, 4, 15).await?;
    let (env, u) = (&g.env, &g.u);
    let ta = u.account.clone();
    listing_full(&g, 4).await?;
    let gmin = lib_const("MIN_SWAP_GAS");
    let a = NEAR / 100;
    let shape = |n: usize| {
        // min_mid 1 U: each share leg's floor (its bps of min_mid at 1 per 1,000,000) at least 1 (E_CHAIN_MIN)
        let l1 = vec![ex(rhea(g.a[0].id(), 1, g.m[0].id(), LEG), 1, a, U)];
        let mids = vec![mid(g.m[0].id(), U, 1_000 * U)];
        let bps = 10_000 / n as u64;
        let l2: Vec<Value> = (0..n)
            .map(|j| {
                let b = if j == n - 1 { 10_000 - bps * (n as u64 - 1) } else { bps };
                sh(rhea(g.b[j].id(), 100 + j as u64, env.meme.id(), gmin), 1, 0, b)
            })
            .collect();
        buy(env, a, &[g.m[0].id(), env.meme.id()], vec![(l1, mids), (l2, vec![])], 1)
    };
    let mut widest = 0;
    let mut refused = None;
    for n in 2..=15 {
        ceiling::seen_full(&env.worker, &ta).await?;
        let r = exec(env, u, shape(n), &format!("n{n}"), 1000).await?;
        if !r.is_success() {
            assert!(format!("{:?}", r.failures()).contains("E_GAS"), "{n}: {:?}", r.failures());
            refused = Some(n);
            break;
        }
        landed(&r, &ta);
        assert!(holds(&r).iter().all(|x| x.1 == "leg_failed"), "{:?}", r.logs());
        burns_within(env, &format!("RS38 last n={n}"), &r, &ta, &[(1 + n as u64, 1)], n as u64).await?;
        widest = n;
    }
    println!("RS38 last layer: widest n = {widest} lands, {refused:?} refused E_GAS");
    assert!(
        refused == Some(widest + 1) || widest == 15,
        "the widest lands and one more leg is refused E_GAS"
    );
    let ops = || shape(widest);
    ceiling::seen_full(&env.worker, &ta).await?;
    let (need, r) = at_the_need(env, u, &ops, "last-need", (200, 1000), &[g.m[0].id()]).await?;
    landed(&r, &ta);
    let s = [(1 + widest as u64, 1)];
    burns_within(env, &format!("RS38 last n={widest} at its need {need}"), &r, &ta, &s, widest as u64)
        .await?;
    assert_eq!(
        need,
        file_need("rs38_one_middle_widest_last"),
        "the file's need (ta-chain-gas.json route.shapes)"
    );
    Ok(())
}

/// GF-R13 (spec §5.4): one layer of n legs (rule 3: at least 2), wNEAR -> MEME on n venues: at MIN_SWAP_GAS (every
/// leg refunded by wrap.near, B2 ruling 3's 16-leg row) up to MAX_ROUTE_LEGS 16, and filled at LEG until the first
/// E_GAS (B2 ruling 3: 10 legs at 80 the most under 940); the settle within half its budget at each, the widest
/// filled one at its searched attach.
#[tokio::test]
async fn gf_r13_one_layer_widest() -> Result<()> {
    let g = gas_env("o", 1, 16, 0).await?;
    let (env, u) = (&g.env, &g.u);
    let ta = u.account.clone();
    for v in &g.a {
        mint(&env.meme, v.id(), 100_000 * U).await?;
        pays(v, &env.meme, 50 * U).await?;
    }
    let gmin = lib_const("MIN_SWAP_GAS");
    let a = NEAR / 100;
    let shape = |n: usize, gas: u64| {
        let l: Vec<Value> =
            (0..n).map(|j| ex(rhea(g.a[j].id(), j as u64 + 1, env.meme.id(), gas), 0, a, 1)).collect();
        buy(env, n as u128 * a, &[env.meme.id()], vec![(l, vec![])], 1)
    };
    for n in [2, 8, 16] {
        ceiling::seen_full(&env.worker, &ta).await?;
        let r = exec(env, u, shape(n, gmin), &format!("r{n}"), 1000).await?;
        landed(&r, &ta);
        burns_within(env, &format!("GF-R13 {n} legs at MIN_SWAP_GAS"), &r, &ta, &[], n as u64).await?;
    }
    let mut widest = 0;
    let mut refused = None;
    for n in 2..=16 {
        ceiling::seen_full(&env.worker, &ta).await?;
        let r = exec(env, u, shape(n, LEG), &format!("f{n}"), 1000).await?;
        if !r.is_success() {
            assert!(format!("{:?}", r.failures()).contains("E_GAS"), "{n}: {:?}", r.failures());
            refused = Some(n);
            break;
        }
        landed(&r, &ta);
        burns_within(env, &format!("GF-R13 {n} legs at {LEG}"), &r, &ta, &[], n as u64).await?;
        widest = n;
    }
    println!("GF-R13: widest filled one layer {widest} legs at {LEG} lands, {refused:?} refused E_GAS");
    assert!(
        refused == Some(widest + 1) || widest == 16,
        "the widest lands and one more leg is refused E_GAS"
    );
    let ops = || shape(widest, LEG);
    ceiling::seen_full(&env.worker, &ta).await?;
    let (need, r) = at_the_need(env, u, &ops, "r13-need", (200, 1000), &[]).await?;
    landed(&r, &ta);
    burns_within(env, &format!("GF-R13 {widest} legs at its need {need}"), &r, &ta, &[], widest as u64)
        .await?;
    assert_eq!(
        need,
        file_need("gf_r13_one_layer_widest_filled"),
        "the file's need (ta-chain-gas.json route.shapes)"
    );
    Ok(())
}

/// What each `on_route_layer` is keyed on (chain/route.rs `gas_after`: layer j's legs and middles plus the most of
/// any later layer), from each layer's (legs, middles); and the last layer's legs (the settle's).
fn cb_shape(layers: &[(usize, usize)]) -> (Vec<(u64, u64)>, u64) {
    let n = layers.len();
    let s = (0..n - 1)
        .map(|j| {
            let later = &layers[j + 1..];
            let l = layers[j].0 + later.iter().map(|x| x.0).max().unwrap_or(0);
            let m = layers[j].1 + later.iter().map(|x| x.1).max().unwrap_or(0);
            (l as u64, m as u64)
        })
        .collect();
    (s, layers[n - 1].0 as u64)
}

/// A shape's need from contracts/ta-chain-gas.json (the 1.7.0 entry's `route.shapes.<name>.need`): the file a client
/// prices a route from, held to what the search finds.
fn file_need(name: &str) -> u64 {
    let p = format!("{}/../ta-chain-gas.json", env!("CARGO_MANIFEST_DIR"));
    let f: Value =
        serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"))).unwrap();
    f["1.7.0"]["route"]["shapes"][name]["need"]
        .as_u64()
        .unwrap_or_else(|| panic!("no route.shapes.{name}.need"))
}

/// GF-R5, R6, R7, R9, R10, R11 (spec §5.4, plan §3), each on mock classic venues at LEG (every leg filling), at its
/// searched attach: it lands with every route callback within half its budget, one less is refused E_GAS with
/// nothing moved, and the need is the file's (`route.shapes`). p_i pays m_(i mod 3), z_i pays MEME.
#[tokio::test]
async fn gf_rows_at_their_need() -> Result<()> {
    let g = gas_env("g", 3, 4, 4).await?;
    let (env, u) = (&g.env, &g.u);
    let ta = u.account.clone();
    for v in &g.b {
        mint(&env.meme, v.id(), 100_000 * U).await?;
        pays(v, &env.meme, 50 * U).await?;
    }
    let (p, z, m) = (&g.a, &g.b, &g.m);
    let meme = env.meme.id();
    let a = NEAR / 100;
    let big = 1_000_000 * U;
    // (name, its layers: legs and middles)
    type Shape = (&'static str, Layers);
    let rows: Vec<Shape> = vec![
        // GF-R5: 3 layers x 1 leg, NEAR -> m1 -> m2 -> MEME
        (
            "gf_r5_three_layers",
            vec![
                (vec![ex(rhea(p[0].id(), 1, m[0].id(), LEG), 1, a, U)], vec![mid(m[0].id(), U, big)]),
                (
                    vec![half(rhea(p[1].id(), 2, m[1].id(), LEG), 1, 2, 10_000)],
                    vec![mid(m[1].id(), U / 2, big)],
                ),
                (vec![half(rhea(z[0].id(), 3, meme, LEG), 2, 0, 10_000)], vec![]),
            ],
        ),
        // GF-R6: 4 layers, 5 legs, NEAR -(2 legs)-> m1 -> m2 -> m3 -> MEME
        (
            "gf_r6_four_layers_five_legs",
            vec![
                (
                    vec![
                        ex(rhea(p[0].id(), 1, m[0].id(), LEG), 1, a, U),
                        ex(rhea(p[3].id(), 2, m[0].id(), LEG), 1, a, U),
                    ],
                    vec![mid(m[0].id(), U, big)],
                ),
                (
                    vec![half(rhea(p[1].id(), 3, m[1].id(), LEG), 1, 2, 10_000)],
                    vec![mid(m[1].id(), U / 2, big)],
                ),
                (
                    vec![half(rhea(p[2].id(), 4, m[2].id(), LEG), 2, 3, 10_000)],
                    vec![mid(m[2].id(), U / 4, big)],
                ),
                (vec![half(rhea(z[0].id(), 5, meme, LEG), 3, 0, 10_000)], vec![]),
            ],
        ),
        // GF-R7: 2 layers, a 2-leg split in layer 2, NEAR -> m1 -> MEME (z1, z2)
        (
            "gf_r7_split_in_layer_two",
            vec![
                (vec![ex(rhea(p[0].id(), 1, m[0].id(), LEG), 1, a, U)], vec![mid(m[0].id(), U, big)]),
                (
                    vec![
                        half(rhea(z[0].id(), 2, meme, LEG), 1, 0, 5_000),
                        half(rhea(z[1].id(), 3, meme, LEG), 1, 0, 5_000),
                    ],
                    vec![],
                ),
            ],
        ),
        // GF-R9: 2 middles in one layer, then fan-in, NEAR -> {m1, m2} -> MEME
        (
            "gf_r9_two_middles_fan_in",
            vec![
                (
                    vec![
                        ex(rhea(p[0].id(), 1, m[0].id(), LEG), 1, a, U),
                        ex(rhea(p[1].id(), 2, m[1].id(), LEG), 2, a, U),
                    ],
                    vec![mid(m[0].id(), U, big), mid(m[1].id(), U, big)],
                ),
                (
                    vec![
                        half(rhea(z[0].id(), 3, meme, LEG), 1, 0, 10_000),
                        half(rhea(z[1].id(), 4, meme, LEG), 2, 0, 10_000),
                    ],
                    vec![],
                ),
            ],
        ),
        // GF-R10: a direct leg beside a 2-layer branch, NEAR -> MEME (z1) and NEAR -> m1 -> MEME (z2)
        (
            "gf_r10_direct_beside_branch",
            vec![
                (
                    vec![
                        ex(rhea(z[0].id(), 1, meme, LEG), 0, a, U),
                        ex(rhea(p[0].id(), 2, m[0].id(), LEG), 1, a, U),
                    ],
                    vec![mid(m[0].id(), U, big)],
                ),
                (vec![half(rhea(z[1].id(), 3, meme, LEG), 1, 0, 10_000)], vec![]),
            ],
        ),
        // GF-R11: a skip-layer middle beside a 3-layer branch, NEAR -> m1 -> m3 -> MEME and NEAR -> m2 -> (layer 3) MEME
        (
            "gf_r11_skip_layer_middle",
            vec![
                (
                    vec![
                        ex(rhea(p[0].id(), 1, m[0].id(), LEG), 1, a, U),
                        ex(rhea(p[1].id(), 2, m[1].id(), LEG), 2, a, U),
                    ],
                    vec![mid(m[0].id(), U, big), mid(m[1].id(), U, big)],
                ),
                (
                    vec![half(rhea(p[2].id(), 3, m[2].id(), LEG), 1, 3, 10_000)],
                    vec![mid(m[2].id(), U / 2, big)],
                ),
                (
                    vec![
                        half(rhea(z[0].id(), 4, meme, LEG), 3, 0, 10_000),
                        half(rhea(z[1].id(), 5, meme, LEG), 2, 0, 10_000),
                    ],
                    vec![],
                ),
            ],
        ),
    ];
    let mut found = vec![];
    for (name, layers) in rows {
        let near = layers[0].0.iter().filter(|l| l["input"].get("Exact").is_some()).count() as u128 * a;
        let counts: Vec<(usize, usize)> = layers.iter().map(|(l, m)| (l.len(), m.len())).collect();
        // C70-85: the StorageDeposits are exactly the route's middles and token_out (E_STORAGE_TARGET otherwise)
        let mids: Vec<&AccountId> = m
            .iter()
            .map(|t| t.id())
            .filter(|t| layers.iter().any(|(_, ms)| ms.iter().any(|x| x["token"] == t.as_str())))
            .collect();
        let mut regs = mids.clone();
        regs.push(meme);
        let ops = || buy(env, near, &regs, layers.clone(), 1);
        ceiling::seen_full(&env.worker, &ta).await?;
        let (need, r) = at_the_need(env, u, &ops, name, (200, 1000), &mids).await?;
        landed(&r, &ta);
        assert_eq!(events(&r, "route_held"), Vec::<Value>::new(), "{name}: every leg fills");
        let (s, last) = cb_shape(&counts);
        burns_within(env, &format!("{name} at its need {need}"), &r, &ta, &s, last).await?;
        found.push((name, need));
    }
    println!("GF needs: {found:?}");
    for (name, need) in found {
        assert_eq!(need, file_need(name), "{name}: the file's need (ta-chain-gas.json route.shapes)");
    }
    Ok(())
}

// ======================================================================================================== Held door

/// B5 (CTO ruling 2, 27 Nov): on a full Held listing a new hold pushes the oldest record off and frees it: the
/// account's state loses that record (state diff), and `route_unlisted` carries its q and amount as its record held
/// them (readable by id while listed, then by the event). The account's storage_usage moves by exactly the records
/// the diff shows.
#[tokio::test]
async fn held_door_frees_the_oldest_record() -> Result<()> {
    let g = gas_env("d", 4, 4, 4).await?;
    let (env, u) = (&g.env, &g.u);
    let ta = u.account.clone();
    listing_full(&g, 4).await?;
    let listed: Value = env.worker.view(&ta, "get_routes").await?.json()?;
    let oldest = listed[0][0].as_str().unwrap().to_string();
    let rec: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": oldest})).await?.json()?;
    assert_eq!(rec["state"], "Held", "{oldest}: {rec}");
    let amount = rec["credited"].as_str().unwrap().parse::<u128>()?
        - rec["spent"].as_str().unwrap().parse::<u128>()?;
    let a = NEAR / 100;
    let l1 = vec![ex(rhea(g.a[0].id(), 1, g.m[0].id(), LEG), 1, a, 200 * U)];
    let mids = vec![mid(g.m[0].id(), 200 * U, 1_000 * U)];
    let l2 = vec![sh(rhea(g.b[0].id(), 100, env.meme.id(), 30), 1, 0, 10_000)];
    let ops = buy(env, a, &[g.m[0].id(), env.meme.id()], vec![(l1, mids), (l2, vec![])], 1);
    let (st0, use0) = (state(env, &ta).await?, usage(env, &ta).await?);
    let r = exec(env, u, ops, "door", 1000).await?;
    landed(&r, &ta);
    assert_eq!(holds(&r), vec![("door:1".to_string(), "below_mid".to_string())], "{:?}", r.logs());
    let ev = events(&r, "route_unlisted");
    assert_eq!(
        ev,
        vec![json!({"id": oldest, "q": rec["q"], "amount": amount.to_string()})],
        "the oldest pushed off, with its q and amount"
    );
    let (rows, sum) = state_diff(&st0, &state(env, &ta).await?);
    println!("HELD door: records changed {rows:?}, {sum} B");
    let gone = format!("rt{oldest}");
    assert!(rows.iter().any(|(k, b, a)| *k == gone && b.is_some() && a.is_none()), "{gone} freed: {rows:?}");
    assert_eq!(
        usage(env, &ta).await? as i64 - use0 as i64,
        sum,
        "storage_usage moves by the records changed"
    );
    let after: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": oldest})).await?.json()?;
    assert_eq!(after, Value::Null, "{oldest}: read by its event now");
    Ok(())
}

/// The execute sent and left running (a delayed venue holds it).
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
        .gas(near_workspaces::types::Gas::from_tgas(1000))
        .transact_async()
        .await?)
}

/// Mode "delay" on venue `v`: it pays `pay` of `out` at once and holds its resolve `blocks` blocks.
async fn delay(v: &Contract, out: &Contract, pay: u128, blocks: u64) -> Result<()> {
    ok(v.call("set")
        .args_json(
            json!({"mode": "delay", "out": out.id(), "pay": pay.to_string(), "unused": "0", "refund": "0",
            "blocks": blocks.to_string()}),
        )
        .transact()
        .await?)
}

/// Waits until the delayed venue `v`'s loop runs; a failed execute ends the wait (v170_route_mids.rs `delayed`: the
/// status reads Ready once the execute's own receipt ran, the rest still running).
async fn delayed(v: &Contract, tx: &near_workspaces::operations::TransactionStatus) -> Result<()> {
    for _ in 0..1200 {
        if v.view("delay_until").await?.json::<Option<u64>>()?.is_some() {
            return Ok(());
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

/// The fan of `k` from middle `first` (rs38's shape: NEAR -> k middles at LEG -> MEME, layer 2 at MIN_SWAP_GAS).
fn fan(g: &Gas, k: usize, first: usize) -> Value {
    fan_at(g, k, first, LEG, None)
}

/// `fan` with its first layer 1 leg at `g0` TGas (and its first layer 2 leg at `h0`, else MIN_SWAP_GAS): a delayed
/// venue's wait loop is one receipt a block on the leg's gas (mock-venue `delay_wait`), so a leg at LEG buys only a
/// few seconds of sandbox blocks (B5 sandbox 27 Nov: the loops of the rv and tw rows ran out of gas before their next
/// step).
fn fan_at(g: &Gas, k: usize, first: usize, g0: u64, h0: Option<u64>) -> Value {
    let env = &g.env;
    let a = NEAR / 100;
    let gmin = lib_const("MIN_SWAP_GAS");
    let l1: Vec<Value> = (first..first + k)
        .map(|i| {
            let gl = if i == first { g0 } else { LEG };
            ex(rhea(g.a[i].id(), i as u64 + 1, g.m[i].id(), gl), i + 1 - first, a, 1)
        })
        .collect();
    let mids: Vec<Value> = (first..first + k).map(|i| mid(g.m[i].id(), 1, 1_000 * U)).collect();
    let l2: Vec<Value> = (first..first + k)
        .map(|i| {
            let gl = if i == first { h0.unwrap_or(gmin) } else { gmin };
            sh(rhea(g.b[i].id(), 100 + i as u64, env.meme.id(), gl), i + 1 - first, 0, 10_000)
        })
        .collect();
    let mut regs: Vec<&AccountId> = g.m[first..first + k].iter().map(|t| t.id()).collect();
    regs.push(env.meme.id());
    buy(env, k as u128 * a, &regs, vec![(l1, mids), (l2, vec![])], 1)
}

/// B5 (CTO ruling 2), the reserve row: the widest fan (k = 5, rs38: 6 is refused E_GAS) whose five layer 2 legs all
/// fail (rs38's shape), so its settle holds every middle at once (`leg_failed`, five new Held records in one callback).
/// Its first layer 1 leg is held 50 blocks (under LOCK_TTL_BLOCKS: the locks stay), and while it waits the account is
/// set to liquid NEAR of exactly RESERVE (balance = storage_usage x byte cost + RESERVE, the protocol's own rule for
/// what storage locks): every Held write lands, no receipt of the account fails, and the account's storage grows by the
/// five records. A single callback holds at most 5 (the widest fan; 8 by MAX_ROUTE_LEGS, 2 legs a held middle); a
/// route's life at most one record per middle (the execute door's bound, `chain::held_bytes`).
#[tokio::test]
async fn route_reserve_held_writes_land_at_reserve() -> Result<()> {
    held_writes_land_at("rv", RESERVE).await
}

/// B5 (CTO Ruling 4), the racing prepay row: a device tx sent while a route is in flight takes its prepay from liquid
/// NEAR before any contract code runs (300 TGas about 0.301 N), down to 0 above staked storage (nearcore 2.14.1
/// verifier.rs:354-385, external-facts A5d). The row sets that drained state directly, liquid 0 at every block height,
/// while layer 2's first venue holds its leg, before the fan's settle holds all five middles (`leg_failed`). The held
/// leg's loop never reaches its block (`blocks` far past it, no fast-forward): it burns its whole gas, one hop a block,
/// and fails, so it refunds no unburnt gas before the settle (a loop that reaches its block does, and the row passed at
/// 1e0472dcb so, 27 Nov 14:27Z). The route's `sk` stake is already storage, so the five Held writes land from it, and
/// `route_end` removes the stake in the same receipt (the settle's net change -446 B at the head, 15:22Z). Red at
/// 1e0472dcb (no stake): the settle's storage growth (+915 B, about 0.00915 N, 15:21Z) is past the account's balance
/// (LackBalanceForState).
#[tokio::test]
async fn route_stake_survives_a_racing_prepay() -> Result<()> {
    let g = gas_env("rp", 5, 5, 5).await?;
    let (env, u) = (&g.env, &g.u);
    let ta = u.account.clone();
    ok(g.b[0]
        .call("set")
        .args_json(json!({"mode": "delay", "out": null, "pay": "0", "unused": (1_000_000 * U).to_string(),
            "refund": "0", "blocks": "1000000"}))
        .transact()
        .await?)?;
    let use0 = usage(env, &ta).await?;
    // + 50 TGas on the held layer 2 leg (fan k = 5 needs 931 of the 1,000 attached): its hops outlast the wait below
    let tx = exec_async(env, u, fan_at(&g, 5, 0, LEG, Some(lib_const("MIN_SWAP_GAS") + 50)), "rp").await?;
    delayed(&g.b[0], &tx).await?;
    const BYTE: u128 = 10_000_000_000_000_000_000;
    let liquid = |v: &near_workspaces::types::AccountDetails| {
        v.balance.as_yoctonear() - u128::from(v.storage_usage) * BYTE
    };
    // (block height, liquid, storage) at each new height
    let who = &ta;
    let at = || async move {
        let h = env.worker.view_block().await?.height();
        let v = env.worker.view_account(who).await?;
        anyhow::Ok((h, liquid(&v), v.storage_usage))
    };
    // A5d's case whole: each device tx sent while the route waits takes its prepay out of liquid, so liquid is set to 0
    // at every block height until the route ends (the held leg's hops refund 0.00149 N a block, 27 Nov 15:21Z: set
    // once, liquid was past the settle's growth again within about 6 blocks). A set takes 3-4 blocks to land (15:36Z),
    // so a few hops' refunds land between sets. Each entry: (height, liquid before the set, storage then, the height
    // read after it, liquid then, storage then).
    let mut trail: Vec<(u64, u128, u64, u64, u128, u64)> = vec![];
    // the route's end: its settle logged `settled`, or a receipt of the account failed (the red). A transaction's
    // status is Ready before then (its final outcome does not wait for the route's callbacks: 27 Nov 15:27Z, Ready at
    // the first read while layer 2 still waited)
    let ended = |r: &ExecutionFinalResult| {
        !events(r, "settled").is_empty() || r.receipt_failures().iter().any(|f| f.executor_id == *who)
    };
    let r = loop {
        if let std::task::Poll::Ready(r) = tx.status().await? {
            if ended(&r) {
                break r;
            }
        }
        let now = at().await?;
        if trail.last().is_none_or(|t| t.0 != now.0) {
            env.worker
                .patch(&ta)
                .account_from_current(move |a| {
                    let at = NearToken::from_yoctonear(u128::from(a.storage_usage) * BYTE);
                    near_workspaces::types::AccountDetailsPatch::from(a).balance(at)
                })
                .transact()
                .await?;
            let set = at().await?;
            println!("rp row: liquid set to 0 at height {} (read {} at {})", now.0, set.1, set.0);
            trail.push((now.0, now.1, now.2, set.0, set.1, set.2));
        }
        assert!(trail.len() < 300, "the route never ended: {trail:?}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let end = at().await?;
    println!(
        "rp row: (height, liquid, storage) before each set, then after it: {trail:?}; at the end {end:?}"
    );
    for o in r.receipt_outcomes() {
        println!("rp row: receipt {} burnt {} success {}", o.executor_id, o.gas_burnt, o.is_success());
    }
    for f in r.receipt_failures().into_iter().filter(|f| f.executor_id == ta) {
        println!("rp row: the account's receipt failed: {f:?}");
    }
    // the row's premise: liquid was set while the route was in flight (the route had not ended at the first check),
    // and every read before the settle (the account's storage not yet moved by it) is under the settle's growth at
    // 1e0472dcb, +915 B (27 Nov 15:21Z, 3632 -> 4547 B), so no read saw liquid that could pay for the holds without
    // the stake
    assert!(!trail.is_empty(), "liquid set at least once while the route was in flight");
    let s0 = trail[0].2;
    const GROWTH: u128 = 915 * BYTE;
    let reads = trail.iter().skip(1).map(|t| (t.0, t.1, t.2)).chain(trail.iter().map(|t| (t.3, t.4, t.5)));
    let over: Vec<_> = reads.filter(|t| t.2 == s0 && t.1 >= GROWTH).collect();
    assert!(over.is_empty(), "liquid at or past the settle's growth before it: {over:?}");
    // the red (1e0472dcb, no stake): the settle receipt, which writes the five holds, fails LackBalanceForState
    let own: Vec<_> = r.receipt_failures().into_iter().filter(|f| f.executor_id == ta).collect();
    assert!(own.is_empty(), "the settle's holds were refused at drained liquid (no stake): {own:?}");
    landed(&r, &ta);
    let h = holds(&r);
    assert_eq!(h.len(), 5, "{:?}", r.logs());
    assert!(h.iter().all(|x| x.1 == "leg_failed"), "{h:?}");
    let v = env.worker.view_account(&ta).await?;
    println!(
        "rp row: 5 Held records written in the settle at liquid 0; storage +{} B, liquid after {} yocto",
        v.storage_usage as i64 - use0 as i64,
        liquid(&v)
    );
    let state = env.worker.view_state(&ta).await?;
    let sk: Vec<_> = state.keys().filter(|k| k.starts_with(b"sk")).collect();
    assert!(sk.is_empty(), "the stake is gone after the settle: {sk:?}");
    Ok(())
}

async fn held_writes_land_at(tag: &str, target: u128) -> Result<()> {
    let g = gas_env(tag, 5, 5, 5).await?;
    let (env, u) = (&g.env, &g.u);
    let ta = u.account.clone();
    delay(&g.a[0], &g.m[0], 100 * U, 50).await?;
    let use0 = usage(env, &ta).await?;
    // + 50 TGas on the delayed leg: fan k = 5 needs 931 of the 1,000 attached
    let tx = exec_async(env, u, fan_at(&g, 5, 0, LEG + 50, None), tag).await?;
    delayed(&g.a[0], &tx).await?;
    const BYTE: u128 = 10_000_000_000_000_000_000;
    let liquid = |v: &near_workspaces::types::AccountDetails| {
        v.balance.as_yoctonear() - u128::from(v.storage_usage) * BYTE
    };
    let before = liquid(&env.worker.view_account(&ta).await?);
    env.worker
        .patch(&ta)
        .account_from_current(move |a| {
            let at = NearToken::from_yoctonear(u128::from(a.storage_usage) * BYTE + target);
            near_workspaces::types::AccountDetailsPatch::from(a).balance(at)
        })
        .transact()
        .await?;
    let set = liquid(&env.worker.view_account(&ta).await?);
    println!(
        "{tag} row: liquid {before} -> {set} yocto (target {target}, RESERVE {RESERVE}) while layer 1 waits"
    );
    // a gas refund of the execute may land after the patch (27 Nov 11:09Z: 0.0015 N): 0.002 N at most on top
    assert!(set <= target + NEAR / 500, "liquid at the target (a gas refund at most on top)");
    // the holds are still to come: the route has not settled before the account was set (else the row proves nothing)
    if let std::task::Poll::Ready(r) = tx.status().await? {
        assert!(events(&r, "settled").is_empty(), "the route settled before liquid was set: {:?}", r.logs());
    }
    env.worker.fast_forward(60).await?;
    let r = logged_event(&tx, "settled").await?;
    landed(&r, &ta);
    let h = holds(&r);
    assert_eq!(h.len(), 5, "{:?}", r.logs());
    assert!(h.iter().all(|x| x.1 == "leg_failed"), "{h:?}");
    let v = env.worker.view_account(&ta).await?;
    let grew = v.storage_usage as i64 - use0 as i64;
    println!(
        "{tag} row: 5 Held records written in one callback at liquid {target}; storage +{grew} B, liquid after {} yocto",
        liquid(&v)
    );
    for i in 1..=5 {
        let rec: Value =
            env.worker.view(&ta, "get_route").args_json(json!({"id": format!("{tag}:{i}")})).await?.json()?;
        assert_eq!(rec["state"], "Held", "{tag}:{i}: {rec}");
    }
    // the settle removed the stake: no `sk` record left
    let state = env.worker.view_state(&ta).await?;
    let sk: Vec<_> = state.keys().filter(|k| k.starts_with(b"sk")).collect();
    assert!(sk.is_empty(), "the stake is gone after the settle: {sk:?}");
    Ok(())
}

/// B5 (CTO ruling 2), the code read's row: two device routes in flight on one account at once. Route A (m1, m2) waits
/// on its delayed layer 1 leg; route B (m3, m4: other middles, and wNEAR is never locked by a route) is admitted and
/// lands meanwhile; then A lands. Each execute stakes its own route's Held bytes (`sk` + rid) before its door reads liquid NEAR.
#[tokio::test]
async fn route_two_in_flight_at_once() -> Result<()> {
    let g = gas_env("tw", 4, 4, 4).await?;
    let (env, u) = (&g.env, &g.u);
    let ta = u.account.clone();
    delay(&g.a[0], &g.m[0], 100 * U, 100).await?;
    // A's delayed leg at a Rhea leg's most (MAX_SWAP_GAS_RHEA 200, lib.rs; 380 was refused E_GAS): its wait outlives
    // B's execute
    let tx_a = exec_async(env, u, fan_at(&g, 2, 0, lib_const("MAX_SWAP_GAS_RHEA"), None), "ra").await?;
    delayed(&g.a[0], &tx_a).await?;
    let b = exec(env, u, fan(&g, 2, 2), "rb", 1000).await?;
    landed(&b, &ta);
    assert_eq!(holds(&b).len(), 2, "{:?}", b.logs());
    let waiting: Option<u64> = g.a[0].view("delay_until").await?.json()?;
    assert!(waiting.is_some(), "route A's layer 1 leg still held when B landed");
    let a_settled = match tx_a.status().await? {
        std::task::Poll::Ready(r) => !events(&r, "settled").is_empty(),
        std::task::Poll::Pending => false,
    };
    assert!(!a_settled, "route A not settled when B landed");
    env.worker.fast_forward(100).await?;
    let a = logged_event(&tx_a, "settled").await?;
    landed(&a, &ta);
    assert_eq!(holds(&a).len(), 2, "{:?}", a.logs());
    Ok(())
}

/// Slice D (§5.3 / CEILING): `on_route_settled` rebasing `k = 1, 2, 3, 4` middles (EVERY middle rebasing as a 2-layer
/// route tail carrying a 64-byte builder: writes o, rb, ob, ro, rx, oi) AND `on_tax_gate_route` +
/// `get_orders`/`get_order_route` at full ceiling (1,024 orders, 256 seen, 32 held, 64 builders, 2.0 MB loading).
/// Measures per-rebase burn against the 2x rule (`BURN_ROUTE_REBASE`).
#[tokio::test]
async fn route_order_rebase_and_tax_gate_at_ceiling() -> Result<()> {
    use sha2::{Digest, Sha256};
    const B64: &str = "a-builder-account-of-sixty-four-bytes-the-account-id-limit1.near";
    let g = gas_env("rb", 8, 6, 6).await?;
    let (env, u) = (&g.env, &g.u);
    let ta = u.account.clone();
    let far = env.now_ns().await? + 30 * 24 * 3_600_000_000_000;

    // 1. Raise limits via mock_factory + approve 64 builders + fill 32 Held routes + 256 seen + 1,015 orders
    let lim = json!({"max_open_orders": "1024", "max_trigger_meta": "1024", "max_builders": "64"});
    pages::publish(
        &env.worker,
        env.factory.as_account(),
        2,
        &pages::pages_of(&json!({"limits": lim}), 1),
        &json!([]),
        &[],
    )
    .await?;
    let hash = bs58::encode(Sha256::digest(lim.to_string().as_bytes())).into_string();
    ok(u.owner
        .call(&ta, "owner_accept_config")
        .args_json(json!({"section": "limits", "hash": hash}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(NearGas::from_tgas(200))
        .transact()
        .await?)?;
    ok(env.root.call(&ta, "sync_platform_config").deposit(NearToken::from_near(1)).gas(NearGas::from_tgas(300)).transact().await?)?;

    for i in 0..64usize {
        let name = if i == 63 { B64.to_string() } else { format!("{i:02}{}", &B64[2..]) };
        ok(u.owner
            .call(&ta, "owner_approve_builder")
            .args_json(json!({"builder": name, "max_fee": 1_000}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(NearGas::from_tgas(50))
            .transact()
            .await?)?;
    }
    env.worker
        .patch(&B64.parse::<AccountId>()?)
        .account(near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(1)))
        .transact()
        .await?;
    listing_full(&g, 4).await?;

    // Inject Route orders to reach 1,015 total orders (room for our rebase runs + k new tails up to 1,024)
    let dcl = env.dcl.id().to_string();
    let mut tpl_edges = vec![
        json!({"layer": 0, "from": 0, "to": 1, "venues": [g.a[0].id()], "rate": {"out": "1", "per": "10000000000000000"}}),
        json!({"layer": 1, "from": 1, "to": 0, "venues": [g.b[0].id(), dcl], "rate": {"out": "1", "per": "1000000"}}),
    ];
    let _ = &mut tpl_edges;
    let tpl_r = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(), "token_out": env.meme.id(),
            "amount_in": "10000000000000000", "min_out": "1",
            "trigger_meta": "x".repeat(1_024), "expires_at_ns": far.to_string(),
            "dexes": [g.a[0].id(), g.b[0].id(), dcl],
            "route": {
                "mids": [[{"token": g.m[0].id(), "min_mid": (200 * U).to_string(), "max_mid": (1_000 * U).to_string()}], []],
                "edges": tpl_edges
            },
            "builder": {"b": B64, "f": 1_000}
        }))
        .gas(NearGas::from_tgas(50))
        .transact()
        .await?)?;
    let tpl_id: u64 = tpl_r.json::<String>()?.parse()?;
    let mut recs = ceiling::order_records(&env.worker, &ta, tpl_id).await?;
    if let Some(ro_raw) = ceiling::raw_record(&env.worker, &ta, &ceiling::rec_key(b"ro", tpl_id)).await? {
        recs.push((b"ro".to_vec(), ro_raw));
    }
    let rx_raw = ceiling::raw_record(&env.worker, &ta, b"rc").await?;
    ceiling::inject(&env.worker, &ta, &recs, 1_014, far).await?;
    if let Some(rx_b) = rx_raw {
        let mut rx: Vec<u64> = borsh::from_slice(&rx_b)?;
        let start = tpl_id + 1;
        rx.extend(start..start + 1_014);
        ceiling::usage_room(&env.worker, &ta, 8 * 1_014).await?;
        env.worker.patch(&ta).states([(b"rc".as_slice(), borsh::to_vec(&rx)?.as_slice())]).transact().await?;
    }

    // Verify 1,015 Route orders views at ceiling
    let pg: Vec<Value> = env
        .worker
        .view(&ta, "get_orders")
        .args_json(json!({"from": "1", "limit": 256}))
        .await?
        .json()?;
    assert_eq!(pg.len(), 256);
    assert!(pg.iter().all(|x| x.get("route").is_some()));

    // 2a. Measure `on_route_settled` rebasing k = 1, 2, 3 middles (`declared_mids = k`, worst case 1:1 with middles)
    // as NEW order ids at 1,015..1,024 ceiling (`wrap -> MEME` direct leg keeps `out > 0` so every failed middle in
    // layer 1 allocates a fresh order slot, writes o, rb, ob, op, oi, and emits `order_rebased{tail:"plain"}`).
    let auto_sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": auto_sk.public_key(), "allowance": (100 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(NearGas::from_tgas(60))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(ta.clone(), auto_sk, &env.worker);
    env.root.transfer_near(&ta, NearToken::from_near(30)).await?.into_result()?;

    let a = NEAR / 100;
    let mut max_rule = 0u64;
    let mut rebase_checks: Vec<(&str, usize, f64, f64)> = Vec::new();
    let rebase_burn = route_const("BURN_ROUTE_REBASE");
    let settled_base = route_const("BURN_ROUTE_SETTLED");
    let per_leg = route_const("BURN_ROUTE_PER_LEG");
    let gap = load_gap();

    for k in [1usize, 2, 3] {
        pays(&g.a[5], &env.meme, 250 * U).await?;
        for i in 0..k {
            pays(&g.a[i], &g.m[i], 250 * U).await?; // layer 0 succeeds -> layer 1 legs fail (`leg_failed`) in on_route_settled
        }
        let mut mids0 = vec![];
        let mut edges_spec = vec![json!({"layer": 0, "from": 0, "to": 0, "venues": [g.a[5].id()], "rate": {"out": "1", "per": a.to_string()}})];
        let mut dexes = vec![g.a[5].id().clone()];
        let mut l0 = vec![ex(rhea(g.a[5].id(), 90, env.meme.id(), LEG), 0, a, 1)];
        let mut l1 = vec![];
        let mut ops = vec![json!({"NearDeposit": {"amount": ((k as u128 + 1) * a).to_string()}})];
        for i in 0..k {
            dexes.push(g.a[i].id().clone());
            dexes.push(g.b[i].id().clone());
            ops.push(json!({"StorageDeposit": {"token": g.m[i].id(), "amount": STORAGE.to_string()}}));
            mids0.push(mid(g.m[i].id(), 200 * U, 1_000 * U));
            edges_spec.push(json!({"layer": 0, "from": 0, "to": i + 1, "venues": [g.a[i].id()], "rate": {"out": (200 * U).to_string(), "per": a.to_string()}}));
            edges_spec.push(json!({"layer": 1, "from": i + 1, "to": 0, "venues": [g.b[i].id()], "rate": {"out": "1", "per": "1000000"}}));
            l0.push(ex(rhea(g.a[i].id(), i as u64 + 1, g.m[i].id(), LEG), i + 1, a, 200 * U));
            l1.push(sh(rhea(g.b[i].id(), 100 + i as u64, env.meme.id(), 25), i + 1, 0, 10_000));
        }
        ops.push(json!({"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}));
        ops.push(json!({"Route": {
            "token_in": env.wrap.id(), "amount": ((k as u128 + 1) * a).to_string(),
            "token_out": env.meme.id(), "min_final": "1",
            "layers": [{"legs": l0, "mids": mids0.clone()}, {"legs": l1.clone(), "mids": []}]
        }}));
        dexes.sort();
        dexes.dedup();
        let oid: u64 = okr(u
            .device
            .call(&ta, "place_order")
            .args_json(json!({
                "token_in": env.wrap.id(), "token_out": env.meme.id(),
                "amount_in": ((k as u128 + 1) * a).to_string(), "min_out": "1",
                "trigger_meta": "x".repeat(1_024), "expires_at_ns": far.to_string(),
                "dexes": dexes,
                "route": {"mids": [mids0, []], "edges": edges_spec},
                "builder": {"b": B64, "f": 1_000}
            }))
            .gas(NearGas::from_tgas(50))
            .transact()
            .await?)?
            .json::<String>()?
            .parse()?;
        ceiling::seen_full(&env.worker, &ta).await?;
        let r = okr(auto
            .call(&ta, "execute_order")
            .args_json(json!({"order_id": oid.to_string(), "ops": ops, "revision": "0"}))
            .gas(NearGas::from_tgas(1000))
            .transact()
            .await?)?;
        landed(&r, &ta);
        let rebs = events(&r, "order_rebased");
        assert_eq!(rebs.len(), k, "expected {k} new-id rebases: {:?}", r.logs());
        let last_legs = l1.len() as u64;
        let burn = pages::receipt_gas(env, &r, &ta)
            .await?
            .into_iter()
            .filter(|(to, m, ..)| to == ta.as_str() && m == "on_route_settled")
            .map(|(_, _, _, b)| b + gap)
            .fold(0.0f64, f64::max);
        assert!(burn > 0.0, "on_route_settled must execute: {:?}", r.logs());
        let budget = load_2mb()
            + (settled_base + last_legs * per_leg + k as u64 * rebase_burn) as f64
            + 2.0;
        let need_per = ((2.0 * burn - load_2mb() - (settled_base + last_legs * per_leg) as f64 - 2.0) / k as f64)
            .ceil()
            .max(0.0) as u64;
        println!(
            "REBASE_PLAIN_CEILING k={k} (rebased={k}, last_legs={last_legs}): on_route_settled {burn:.3} TGas at 2.0 MB | budget {budget:.3} (half {:.3}) | rule_per_mid {need_per} (pinned {rebase_burn})",
            budget / 2.0
        );
        max_rule = max_rule.max(need_per);
        rebase_checks.push(("plain", k, burn, budget));
        for ev in &rebs {
            if let Some(tid) = ev["order_id"].as_str() {
                ok(u.device.call(&ta, "cancel_order").args_json(json!({"order_id": tid})).gas(NearGas::from_tgas(30)).transact().await?)?;
            }
        }
    }

    // 2b. Measure `on_route_settled` rebasing k = 1, 2 middles as 2-layer ROUTE tails (writes ro + rx + o + rb + ob + oi):
    // a skip-layer live survivor (`wrap -> m[7] (layer 0) -> MEME (layer 2)`) carries execution through to
    // `on_route_settled` while `m[0..k]` fail `below_mid` in layer 0 (`declared_mids = 1 + 2*k`).
    for k in [1usize, 2] {
        pays(&g.a[5], &g.m[7], 250 * U).await?;
        pays(&g.b[5], &env.meme, 250 * U).await?;
        for i in 0..k {
            pays(&g.a[i], &g.m[i], 50 * U).await?; // all < min_mid (200 * U) -> all k rebase as route tails!
        }
        let mut mids0 = vec![mid(g.m[7].id(), 200 * U, 1_000 * U)];
        let mut mids1 = vec![];
        let mut edges_spec = vec![
            json!({"layer": 0, "from": 0, "to": 1, "venues": [g.a[5].id()], "rate": {"out": (200 * U).to_string(), "per": a.to_string()}}),
            json!({"layer": 2, "from": 1, "to": 0, "venues": [g.b[5].id()], "rate": {"out": "1", "per": "2"}}),
        ];
        let mut dexes = vec![g.a[5].id().clone(), g.b[5].id().clone()];
        let mut l0 = vec![ex(rhea(g.a[5].id(), 90, g.m[7].id(), LEG), 1, a, 200 * U)];
        let mut l1 = vec![];
        let mut l2 = vec![half(rhea(g.b[5].id(), 91, env.meme.id(), LEG), 1, 0, 10_000)];
        let mut ops = vec![
            json!({"NearDeposit": {"amount": ((k as u128 + 1) * a).to_string()}}),
            json!({"StorageDeposit": {"token": g.m[7].id(), "amount": STORAGE.to_string()}}),
        ];
        for i in 0..k {
            let m_dead = i + 2; // 1 = m[7] (survivor), 2..=k+1 = dead layer-0 middles
            let m_sub = k + i + 2; // k+2..=2k+1 = downstream layer-1 middles
            dexes.push(g.a[i].id().clone());
            dexes.push(g.b[i].id().clone());
            ops.push(json!({"StorageDeposit": {"token": g.m[i].id(), "amount": STORAGE.to_string()}}));
            ops.push(json!({"StorageDeposit": {"token": g.m[k + i].id(), "amount": STORAGE.to_string()}}));
            mids0.push(mid(g.m[i].id(), 200 * U, 1_000 * U));
            mids1.push(mid(g.m[k + i].id(), 2, 1_000 * U));
            edges_spec.push(json!({"layer": 0, "from": 0, "to": m_dead, "venues": [g.a[i].id()], "rate": {"out": (200 * U).to_string(), "per": a.to_string()}}));
            edges_spec.push(json!({"layer": 1, "from": m_dead, "to": m_sub, "venues": [g.b[i].id()], "rate": {"out": "1", "per": "1000000"}}));
            edges_spec.push(json!({"layer": 2, "from": m_sub, "to": 0, "venues": [g.a[i].id()], "rate": {"out": "1", "per": "2"}}));
            l0.push(ex(rhea(g.a[i].id(), i as u64 + 1, g.m[i].id(), LEG), m_dead, a, 200 * U));
            l1.push(sh(rhea(g.b[i].id(), 100 + i as u64, g.m[k + i].id(), 20), m_dead, m_sub, 10_000));
            l2.push(half(rhea(g.a[i].id(), 300 + i as u64, env.meme.id(), 20), m_sub, 0, 10_000));
        }
        ops.push(json!({"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}));
        ops.push(json!({"Route": {
            "token_in": env.wrap.id(), "amount": ((k as u128 + 1) * a).to_string(),
            "token_out": env.meme.id(), "min_final": "1",
            "layers": [{"legs": l0, "mids": mids0.clone()}, {"legs": l1, "mids": mids1.clone()}, {"legs": l2.clone(), "mids": []}]
        }}));
        dexes.sort();
        dexes.dedup();

        let oid: u64 = okr(u
            .device
            .call(&ta, "place_order")
            .args_json(json!({
                "token_in": env.wrap.id(), "token_out": env.meme.id(),
                "amount_in": ((k as u128 + 1) * a).to_string(), "min_out": "1",
                "trigger_meta": "x".repeat(1_024), "expires_at_ns": far.to_string(),
                "dexes": dexes,
                "route": {"mids": [mids0, mids1, []], "edges": edges_spec},
                "builder": {"b": B64, "f": 1_000}
            }))
            .gas(NearGas::from_tgas(50))
            .transact()
            .await?)?
            .json::<String>()?
            .parse()?;

        ceiling::seen_full(&env.worker, &ta).await?;
        let r = okr(auto
            .call(&ta, "execute_order")
            .args_json(json!({"order_id": oid.to_string(), "ops": ops, "revision": "0"}))
            .gas(NearGas::from_tgas(1000))
            .transact()
            .await?)?;
        landed(&r, &ta);
        let rebs = events(&r, "order_rebased");
        assert_eq!(rebs.len(), k, "expected {k} route-tail rebases: {:?}", r.logs());
        assert!(rebs.iter().all(|x| x["tail"] == "route"), "{rebs:?}");
        let last_legs = l2.len() as u64;
        let declared_mids = (1 + 2 * k) as u64;
        let burn = pages::receipt_gas(env, &r, &ta)
            .await?
            .into_iter()
            .filter(|(to, m, ..)| to == ta.as_str() && m == "on_route_settled")
            .map(|(_, _, _, b)| b + gap)
            .fold(0.0f64, f64::max);
        assert!(burn > 0.0, "on_route_settled must have executed: {:?}", r.logs());
        let budget = load_2mb()
            + (settled_base + last_legs * per_leg + declared_mids * rebase_burn) as f64
            + 2.0;
        let need_per = ((2.0 * burn - load_2mb() - (settled_base + last_legs * per_leg) as f64 - 2.0) / declared_mids as f64)
            .ceil()
            .max(0.0) as u64;
        println!(
            "REBASE_ROUTE_CEILING k={k} (rebased={}, declared_mids={declared_mids}, last_legs={last_legs}): on_route_settled {burn:.3} TGas at 2.0 MB | budget {budget:.3} (half {:.3}) | rule_per_mid {need_per} (pinned {rebase_burn})",
            rebs.len(),
            budget / 2.0
        );
        max_rule = max_rule.max(need_per);
        rebase_checks.push(("route", k, burn, budget));
        for ev in &rebs {
            if let Some(tid) = ev["order_id"].as_str() {
                ok(u.device.call(&ta, "cancel_order").args_json(json!({"order_id": tid})).gas(NearGas::from_tgas(30)).transact().await?)?;
            }
        }
    }
    println!("REBASE_CEILING summary: max rule_per_rebase={max_rule}, pinned BURN_ROUTE_REBASE={rebase_burn}");

    // 3. Measure `on_tax_gate_route` at 1,024 ceiling
    let taxed = install_code(&env.worker, "rbtax.nearrr-fun.near", &out("mock_venue")).await?;
    ok(taxed.call("new").transact().await?)?;
    ok(taxed.call("set_tax_state").args_json(json!({"state": "{\"mode\":\"Tax\",\"buy_tax_bps\":50,\"sell_tax_bps\":50}"})).transact().await?)?;
    ok(taxed.call("mint").args_json(json!({"account_id": &ta, "amount": "0"})).transact().await?)?;
    let tg_oid: u64 = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": env.wrap.id(), "token_out": taxed.id(),
            "amount_in": (NEAR / 100).to_string(), "min_out": "100",
            "trigger_meta": "x".repeat(1_024), "expires_at_ns": far.to_string(),
            "dexes": [g.a[0].id(), g.b[0].id()],
            "route": {
                "mids": [[{"token": g.m[0].id(), "min_mid": "300", "max_mid": (1_000 * U).to_string()}], []],
                "edges": [
                    {"layer": 0, "from": 0, "to": 1, "venues": [g.a[0].id()], "rate": {"out": "300", "per": (NEAR / 100).to_string()}},
                    {"layer": 1, "from": 1, "to": 0, "venues": [g.b[0].id()], "rate": {"out": "1", "per": "2"}}
                ]
            },
            "builder": {"b": B64, "f": 1_000}
        }))
        .gas(NearGas::from_tgas(50))
        .transact()
        .await?)?
        .json::<String>()?
        .parse()?;
    let tg_ops = json!([
        {"NearDeposit": {"amount": (NEAR / 100).to_string()}},
        {"StorageDeposit": {"token": g.m[0].id(), "amount": STORAGE.to_string()}},
        {"StorageDeposit": {"token": taxed.id(), "amount": STORAGE.to_string()}},
        {"Route": {
            "token_in": env.wrap.id(), "amount": (NEAR / 100).to_string(),
            "token_out": taxed.id(), "min_final": "102",
            "layers": [
                {"legs": [ex(rhea(g.a[0].id(), 1, g.m[0].id(), LEG), 1, NEAR / 100, 300)],
                 "mids": [mid(g.m[0].id(), 300, 1_000 * U)]},
                {"legs": [half(rhea(g.b[0].id(), 100, taxed.id(), LEG), 1, 0, 10_000)], "mids": []}
            ]
        }}
    ]);
    pays(&g.a[0], &g.m[0], 500).await?;
    pays(&g.b[0], &taxed, 500).await?;
    ceiling::seen_full(&env.worker, &ta).await?;
    let r_tg = okr(auto
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": tg_oid.to_string(), "ops": tg_ops, "revision": "0"}))
        .gas(NearGas::from_tgas(1000))
        .transact()
        .await?)?;
    let tg_burn = pages::receipt_gas(env, &r_tg, &ta)
        .await?
        .into_iter()
        .filter(|(to, m, ..)| to == ta.as_str() && m == "on_tax_gate_route")
        .map(|(_, _, _, b)| b + gap)
        .fold(0.0f64, f64::max);
    let tg_budget = ceiling::src_tgas("venues/tax.rs", "pub", "GAS_TAX_GATE_CB") as f64;
    println!("TAX_GATE_ROUTE_CEILING: on_tax_gate_route {tg_burn:.3} TGas at 2.0 MB | budget {tg_budget:.1} (half {:.1})", tg_budget / 2.0);
    assert!(tg_burn <= tg_budget / 2.0, "on_tax_gate_route {tg_burn:.3} > half {tg_budget}");
    for (kind, k, burn, budget) in rebase_checks {
        assert!(burn <= budget / 2.0, "{kind} rebase k={k}: {burn:.3} > half {:.3}", budget / 2.0);
    }
    assert_eq!(rebase_burn, max_rule.max(1), "BURN_ROUTE_REBASE must match 2x rule ceiling measurement");
    Ok(())
}
