//! 247-chain-bounds §6.2 (docs/money-flows/247-chain-bounds.md): the contract mirror check. Every
//! fire the model accepts also passes the Rust rules (`check_chain_order`, `on_chain_mid`) in the
//! sandbox, with REAL wrap.near, Rhea classic and Rhea DCL code, for three recorded cases:
//! - a stop after a 30% fall (MEME -> Q on DCL -> NEAR on classic);
//! - a TP 3× above its level (same legs);
//! - a limit buy after Q +20% against NEAR (NEAR -> Q on classic -> MEME on DCL).
//!
//! The order is placed by the device WITH `via`, the automation key is installed, and the relayer
//! fires it with the one Chain op the executor model signs at its ladder step (stop-fill §2a,
//! 247-chain-bounds §2c): leg-1 bound max(`via.min_mid`, ⌈E1 × (1 − s_k)⌉) (= `via.min_mid` at a
//! floor step), `max_mid` = min(`via.max_mid`, ⌈E1 × (1 + s_mid)⌉), leg 2 quoted on leg 1's bound
//! and signed at max(`min_out`, ⌈E2 × (1 − s_k)⌉); no send when E1 or E2 is under its floor.
//!
//! Bounds: packages/trade `planChainExitOrders` / `planChainLimitOrder` (= `chainBounds`, checked
//! equal), after `pnpm -F @nt/trade build`, with Q = q.test.near (18 decimals), MEME 18 decimals,
//! band W 30%, Q's NEAR price at placement 0.0101 and 0.01 (H, H − 1). `quoteMoved` is false for
//! each case at its fire price. Each case names its inputs.
//!
//! Run: `cd contracts && ./build.sh && cd tests && cargo test --test chain_bounds_mirror -- --test-threads 2`.
use anyhow::Result;
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};

async fn account_env() -> Result<Env> {
    let wasm = std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"));
    Env::new_with(wasm, None).await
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

/// Rhea classic's own swap log on `dex`: "Swapped <in> <token_in> for <out> <token_out>".
fn swapped(
    r: &ExecutionFinalResult,
    dex: &AccountId,
    tin: &AccountId,
    tout: &AccountId,
) -> Option<(u128, u128)> {
    r.receipt_outcomes().iter().filter(|o| &o.executor_id == dex).flat_map(|o| o.logs.iter()).find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            ["Swapped", a, t1, "for", b, t2] if *t1 == tin.as_str() && *t2 == tout.as_str() => {
                Some((a.parse().ok()?, b.parse().ok()?))
            }
            _ => None,
        }
    })
}

/// The market at fire: a mock Q (18 decimals) at `q.<root>` with its pinned wNEAR pool on Rhea
/// classic (`near` NEAR : `qs` whole Q, fee 25) and a MEME/Q DCL pool (fee 2000; x = MEME, so
/// 1.0001^point is Q per MEME) at `point`, liquidity on [point − 8000, point + 8000].
async fn market(env: &Env, near: u128, qs: u128, point: i64) -> Result<(Contract, u64, String)> {
    let qa = sub(&env.root, "q", 50 * NEAR).await?;
    let q = qa.deploy(&out("mock_ft")).await?.into_result()?;
    ok(q.call("new").transact().await?)?;
    assert_eq!(q.id().as_str(), "q.test.near", "the Q id the bounds were computed for");
    let lp = sub(&env.root, "qlp", (near + 50) * NEAR).await?;
    let big = 1_000_000_000 * NEAR;
    for acc in [env.rhea.id(), lp.id(), env.dcl.id()] {
        ok(q.call("mint").args_json(json!({"account_id": acc, "amount": "0"})).transact().await?)?;
    }
    ok(q.call("mint")
        .args_json(json!({"account_id": lp.id(), "amount": big.to_string()}))
        .transact()
        .await?)?;
    for (acc, amt) in [(lp.id(), big), (env.dcl.id(), 0)] {
        ok(env
            .meme
            .call("mint")
            .args_json(json!({"account_id": acc, "amount": amt.to_string()}))
            .transact()
            .await?)?;
    }
    ok(lp
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    ok(lp
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(near))
        .transact()
        .await?)?;
    // Q's pinned wNEAR pool (classic)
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
    let (rn, rq) = (near * NEAR, qs * 10u128.pow(18));
    for (t, amt) in [(env.wrap.id(), rn), (q.id(), rq)] {
        ok(lp
            .call(t, "ft_transfer_call")
            .args_json(json!({"receiver_id": env.rhea.id(), "amount": amt.to_string(), "msg": ""}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;
    }
    ok(lp
        .call(env.rhea.id(), "add_liquidity")
        .args_json(json!({"pool_id": pool, "amounts": [rn.to_string(), rq.to_string()]}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    // MEME/Q on DCL at `point`
    let dcl = env.dcl.id();
    let r = lp
        .call(dcl, "create_pool")
        .args_json(json!({"token_a": q.id(), "token_b": env.meme.id(), "fee": 2000, "init_point": point}))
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
        .args_json(json!({"pool_id": dpid, "left_point": point - 8000, "right_point": point + 8000,
            "amount_x": (90 * NEAR).to_string(), "amount_y": (90 * NEAR).to_string(), "min_amount_x": "0", "min_amount_y": "0"}))
        .gas(Gas::from_tgas(200))
        .transact()
        .await?)?;
    let p: Value = env.worker.view(dcl, "get_pool").args_json(json!({"pool_id": dpid})).await?.json()?;
    assert_eq!(p["token_x"], env.meme.id().as_str(), "x = MEME: 1.0001^point is Q per MEME");
    assert_eq!(p["current_point"], point, "{p}");
    Ok((q, pool, dpid))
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

async fn dcl_quote(env: &Env, dpid: &str, tin: &AccountId, tout: &AccountId, amount: u128) -> Result<u128> {
    let v: Value = env
        .worker
        .view(env.dcl.id(), "quote")
        .args_json(json!({"pool_ids": [dpid], "input_token": tin, "output_token": tout, "input_amount": amount.to_string()}))
        .await?
        .json()?;
    Ok(v["amount"].as_str().unwrap_or("0").parse()?)
}

/// The executor's ladder step (stop-fill §2a): Raise(s_k) signs max(F, ⌈E × (1 − s_k)⌉); Floor is
/// an F step (a deep stop's step 1, any stop's step 2): leg 1 at F, leg 2 at max(F, ⌈E × 50%⌉).
#[derive(Clone, Copy, Debug)]
enum Step {
    Raise(u128),
    Floor,
}

const fn ceil_bps(x: u128, keep_bps: u128) -> u128 {
    (x * keep_bps).div_ceil(10_000)
}

/// What the order stores (the model's placement, pasted from the trade package).
struct Order {
    sell: bool,
    amount_in: u128,
    min_out: u128,
    min_mid: u128,
    max_mid: u128,
    /// trigger_meta before its unit (`encodeMetaQ` appends `"u"` / `"ud"`)
    meta: &'static str,
}

/// The Chain the model signs, or None when it sends nothing (E1 or E2 under its floor).
struct Fire {
    e1: u128,
    e2: u128,
    leg1_min: u128,
    max_mid: u128,
    min_final: u128,
}

fn leg1_bounds(o: &Order, step: Step, s_mid_bps: u128, e1: u128) -> Option<(u128, u128)> {
    let m1 = match step {
        Step::Floor => o.min_mid,
        Step::Raise(s) => o.min_mid.max(ceil_bps(e1, 10_000 - s)),
    };
    if e1 < m1 {
        return None;
    }
    Some((m1, o.max_mid.min(ceil_bps(e1, 10_000 + s_mid_bps))))
}

fn leg2_bound(o: &Order, step: Step, e2: u128) -> Option<u128> {
    if e2 < o.min_out {
        return None;
    }
    let s = match step {
        Step::Floor => 5_000,
        Step::Raise(s) => s,
    };
    Some(o.min_out.max(ceil_bps(e2, 10_000 - s)))
}

/// Places `o` (device, WITH via), installs the automation key, models the fire on the sandbox
/// market and fires it as the relayer; asserts I1 (accepted, route done), I2 (Q credited ≥
/// via.min_mid, final ≥ min_out) and I3 (no Q left).
async fn mirror(
    name: &str,
    o: Order,
    step: Step,
    s_mid_bps: u128,
    near: u128,
    qs: u128,
    point: i64,
) -> Result<()> {
    let env = account_env().await?;
    let (q, pool, dpid) = market(&env, near, qs, point).await?;
    let u = env.user(name, 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = &u.account;
    ok(q.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    let meme0 = if o.sell { o.amount_in } else { 0 };
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": ta, "amount": meme0.to_string()}))
        .transact()
        .await?)?;
    let (leg1_dex, leg2_dex) =
        if o.sell { (env.dcl.id(), env.rhea.id()) } else { (env.rhea.id(), env.dcl.id()) };
    let (token_in, token_out) =
        if o.sell { (env.meme.id(), env.wrap.id()) } else { (env.wrap.id(), env.meme.id()) };

    // 1. the order, as the model places it
    let meta = format!("{},\"u\":\"{}\",\"ud\":18}}", o.meta, q.id());
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let r = okr(u
        .device
        .call(ta, "place_order")
        .args_json(json!({"token_in": token_in, "token_out": token_out, "amount_in": o.amount_in.to_string(),
            "min_out": o.min_out.to_string(), "trigger_meta": meta, "expires_at_ns": exp.to_string(),
            "dexes": [leg1_dex, leg2_dex],
            "via": {"q": q.id(), "leg1_dex": leg1_dex, "leg2_dex": leg2_dex,
                "min_mid": o.min_mid.to_string(), "max_mid": o.max_mid.to_string()}}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let id: String = r.json()?;

    // 2. the automation key (v1.4.8: the weekly allowance is opt-in)
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(ta, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": (2 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    ok(u.owner
        .call(ta, "owner_set_relayer_allowance")
        .args_json(json!({"weekly_yocto": (10 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let relayer = Account::from_secret_key(ta.clone(), sk, &env.worker);

    // 3. the model's fire on this market
    let e1 = if o.sell {
        dcl_quote(&env, &dpid, env.meme.id(), q.id(), o.amount_in).await?
    } else {
        classic_return(&env, pool, env.wrap.id(), q.id(), o.amount_in).await?
    };
    let (leg1_min, max_mid) = leg1_bounds(&o, step, s_mid_bps, e1).unwrap_or_else(|| {
        panic!("[{name}] the model sends nothing: E1 {e1} < leg-1 floor (via.min_mid {})", o.min_mid)
    });
    let e2 = if o.sell {
        classic_return(&env, pool, q.id(), env.wrap.id(), leg1_min).await?
    } else {
        dcl_quote(&env, &dpid, q.id(), env.meme.id(), leg1_min).await?
    };
    let min_final = leg2_bound(&o, step, e2)
        .unwrap_or_else(|| panic!("[{name}] the model sends nothing: E2 {e2} < min_out {}", o.min_out));
    let f = Fire { e1, e2, leg1_min, max_mid, min_final };
    println!(
        "[{name}] step {step:?}: E1 {} -> leg-1 bound {} (via.min_mid {}), max_mid {} (via {}); E2 {} -> min_final {} (min_out {})",
        f.e1, f.leg1_min, o.min_mid, f.max_mid, o.max_mid, f.e2, f.min_final, o.min_out
    );
    assert!(f.leg1_min >= o.min_mid && f.max_mid <= o.max_mid && f.min_final >= o.min_out);

    // 4. the relayer fires exactly that Chain
    let ops = |leg1_min: u128, max_mid: u128, min_final: u128| {
        let (leg1, leg2) = if o.sell {
            (
                json!({"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(), "amount": o.amount_in.to_string(),
                    "msg": json!({"Swap": {"pool_ids": [dpid], "output_token": q.id(), "min_output_amount": leg1_min.to_string()}}).to_string(),
                    "gas": (80 * TGAS).to_string()}}),
                // a sell's leg 2 pays native NEAR (the DEX unwraps), as the executor signs it
                json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": "0",
                    "msg": json!({"force": 0, "actions": [{"pool_id": pool, "token_in": q.id(), "token_out": env.wrap.id(),
                        "amount_out": "0", "min_amount_out": min_final.to_string()}], "skip_unwrap_near": false}).to_string(),
                    "gas": (80 * TGAS).to_string()}}),
            )
        } else {
            (
                json!({"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": o.amount_in.to_string(),
                    "msg": json!({"force": 0, "actions": [{"pool_id": pool, "token_in": env.wrap.id(), "token_out": q.id(),
                        "amount_in": o.amount_in.to_string(), "amount_out": "0", "min_amount_out": leg1_min.to_string()}],
                        "skip_unwrap_near": true}).to_string(),
                    "gas": (80 * TGAS).to_string()}}),
                json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": "0",
                    "msg": json!({"Swap": {"pool_ids": [dpid], "output_token": env.meme.id(), "min_output_amount": min_final.to_string()}}).to_string(),
                    "gas": (80 * TGAS).to_string()}}),
            )
        };
        let chain = json!({"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(), "min_mid": leg1_min.to_string(),
            "max_mid": max_mid.to_string(), "min_final": min_final.to_string()}});
        // a buy's wNEAR is wrapped before the Chain (the executor's fundWnear); C70-85: Q's deposit, and a buy's
        // output's (a sell pays NEAR)
        if o.sell {
            json!([{"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}}, chain])
        } else {
            json!([{"NearDeposit": {"amount": o.amount_in.to_string()}}, {"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}}, {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}, chain])
        }
    };
    let fire = |ops: Value| {
        let tgas = ceiling::fire_tgas(&ops, false);
        relayer
            .call(ta, "execute_order")
            .args_json(json!({"order_id": id, "ops": ops, "revision": "0"}))
            // UNR-D-18 / C70-85: a relayer DCL fire with StorageDeposit < MAX_STORAGE_DEPOSIT gates on
            // `storage_balance_of(me)` (+dcl_gate_tgas), matching `ceiling::fire_tgas`.
            .gas(Gas::from_tgas(tgas))
            .transact()
    };
    // control: the rules mirrored here are live: one unit past the stored terms is refused, the
    // order stays open
    for (bad, err) in [
        (ops(o.min_mid - 1, f.max_mid, f.min_final), "E_ORDER_MID"),
        (ops(f.leg1_min, o.max_mid + 1, f.min_final), "E_ORDER_MID"),
        (ops(f.leg1_min, f.max_mid, o.min_out - 1), "E_ORDER_MIN_OUT"),
    ] {
        let r = fire(bad).await?;
        assert!(
            r.is_failure() && format!("{:?}", r.failures()).contains(err),
            "[{name}] {err}: {:?}",
            r.failures()
        );
    }
    let n0 = env.near_balance(ta).await?;
    let w0 = env.ft_balance(env.wrap.id(), ta).await?;
    let r = fire(ops(f.leg1_min, f.max_mid, f.min_final)).await?;

    // I1: accepted, the route completes, the order is filled
    assert!(r.is_success(), "[{name}] the contract refused the model's fire: {:?}", r.failures());
    assert!(r.receipt_failures().is_empty(), "[{name}] {:?}", r.receipt_failures());
    assert!(events(&r, "route_held").is_empty(), "[{name}] held: {:?}", r.logs());
    assert_eq!(events(&r, "route_done").len(), 1, "[{name}] {:?}", r.logs());
    assert_eq!(events(&r, "order_filled").len(), 1, "[{name}] {:?}", r.logs());
    // I2: Q credited ≥ via.min_mid (all of it: leg 1 delivered ≤ max_mid), final ≥ min_out
    let (credited, out) = if o.sell {
        let (q_in, near_out) = swapped(&r, env.rhea.id(), q.id(), env.wrap.id()).expect("leg 2's swap log");
        assert_eq!(env.ft_balance(env.wrap.id(), ta).await?, w0, "[{name}] no wNEAR: the DEX unwrapped");
        assert!(env.near_balance(ta).await? > n0, "[{name}] native NEAR out");
        (q_in, near_out)
    } else {
        let (_, q_out) = swapped(&r, env.rhea.id(), env.wrap.id(), q.id()).expect("leg 1's swap log");
        (q_out, env.ft_balance(env.meme.id(), ta).await?)
    };
    println!(
        "[{name}] filled: Q credited {credited} (≥ via.min_mid {}), final {out} (≥ min_out {})",
        o.min_mid, o.min_out
    );
    assert!(credited >= o.min_mid && credited <= f.max_mid, "[{name}] Q credited {credited}");
    assert!(out >= f.min_final && out >= o.min_out, "[{name}] final {out}");
    if !o.sell {
        let (near_in, _) = swapped(&r, env.rhea.id(), env.wrap.id(), q.id()).expect("leg 1's swap log");
        assert_eq!(near_in, o.amount_in, "[{name}] leg 1 spent the order's amount");
    }
    // I3: no Q left in the account, the per-Q lock released
    assert_eq!(env.ft_balance(q.id(), ta).await?, 0, "[{name}] leg 2 spent every unit of Q");
    let lock: Value = env.worker.view(ta, "get_q_lock").args_json(json!({"q": q.id()})).await?.json()?;
    assert!(lock.is_null(), "[{name}] unlocked");
    Ok(())
}

/// A stop after a 30% fall: entry 1 Q per MEME, stop at −10% (levelQ 0.9), stop slippage 30%
/// (the owner's stop floor), sell 100 MEME (decimals 18). Placed with Q at 0.0101 / 0.01 NEAR.
/// The token then gaps to 0.6977 Q (DCL point −3600: 30.2% under the entry, 22% under the stop)
/// with Q unchanged (classic 1000 N : 100,000 Q = 0.01). Deep at both heights (≥ 4% past the
/// level), so the ladder's step 1 is the floor F: leg 1 at exactly `via.min_mid`, leg 2 at
/// `min_out`. (HEAD's market-copied via, 1 Q × (1 − 30%) = 70 Q, is above this fill: B1.)
#[tokio::test]
async fn mirror_stop_after_30pct_fall() -> Result<()> {
    // planChainExitOrders({legs: [sl −10%], entryQ: 1, balance: 100e18, stopSlippageBps: 3000,
    //   slippageBps: 500, chain: {q: q.test.near/18, nearPerQ: [0.0101, 0.01]}}) = chainBounds({kind:
    //   "sl", amountIn: 100e18, decimals: 18, levelQ: 0.9, slippageBps: 3000, bandBps: 3000})
    let o = Order {
        sell: true,
        amount_in: 100_000_000_000_000_000_000,
        min_out: 441_000_000_000_000_000_000_000,
        min_mid: 63_000_000_000_000_000_000,
        max_mid: 180_000_000_000_000_000_000,
        meta: r#"{"v":2,"k":"sl","p":"0.9","d":18,"g":"o1","t":0,"n":1"#,
    };
    mirror("sl", o, Step::Floor, 1_000, 1_000, 100_000, -3_600).await
}

/// A TP 3× above its level: entry 1 Q, TP +50% (levelQ 1.5), slippage 5%, sell 100 MEME. Placed
/// with Q at 0.0101 / 0.01 NEAR. The token gaps to 4.499 Q (DCL point 15040: 3.0× the level), Q
/// unchanged (0.01). TP fires at step 1 with s = 1% (247-chain-bounds §2c), s_mid 4%; leg 1 fills
/// ~3× the level's value, under `via.max_mid` (M = 4), so leg 2 spends all of it (I3, E7).
#[tokio::test]
async fn mirror_tp_3x_above() -> Result<()> {
    // planChainExitOrders({legs: [tp +50%, sell 100%], entryQ: 1, balance: 100e18, slippageBps: 500,
    //   chain: {q: q.test.near/18, nearPerQ: [0.0101, 0.01]}}) = chainBounds({kind: "tp",
    //   amountIn: 100e18, decimals: 18, levelQ: 1.5, slippageBps: 500, bandBps: 3000})
    let o = Order {
        sell: true,
        amount_in: 100_000_000_000_000_000_000,
        min_out: 997_500_000_000_000_000_000_000,
        min_mid: 142_500_000_000_000_000_000,
        max_mid: 600_000_000_000_000_000_000,
        meta: r#"{"v":2,"k":"tp","p":"1.5","d":18,"g":"o1","t":0,"n":1"#,
    };
    mirror("tp", o, Step::Raise(100), 400, 1_000, 100_000, 15_040).await
}

/// A limit buy after Q +20% against NEAR: 1 NEAR at 0.0125 NEAR per MEME, slippage 5%. Placed with
/// Q at 0.0101 / 0.01 NEAR (trigger 1.2376 Q per MEME). Q then rises to 0.012 NEAR (classic
/// 1200 N : 100,000 Q, +20% on the 0.01 read; 83.3 Q per NEAR, inside the band's 69.3) while MEME
/// is at 1 Q (DCL point 0): 0.012 NEAR per MEME, under the limit. Fires at step 1, s = 1%.
#[tokio::test]
async fn mirror_buy_after_q_up_20pct() -> Result<()> {
    // planChainLimitOrder({side: "buy", limitPriceNear: 0.0125, sizeNear: 1, slippageBps: 500,
    //   chain: {q: q.test.near/18, nearPerQ: [0.0101, 0.01]}}) = chainBounds({kind: "lim-buy",
    //   amountIn: 1e24, decimals: 18, limitNear: 0.0125, slippageBps: 500, bandBps: 3000})
    let o = Order {
        sell: false,
        amount_in: NEAR,
        min_out: 76_000_000_000_000_000_000,
        min_mid: 69_306_930_693_069_300_000,
        max_mid: 400_000_000_000_000_000_000,
        meta: r#"{"v":2,"k":"lim","p":"1.23762376238","d":18,"g":"o1""#,
    };
    mirror("buy", o, Step::Raise(100), 400, 1_200, 100_000, 0).await
}
