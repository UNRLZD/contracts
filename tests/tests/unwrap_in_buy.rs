//! Unwrap inside a wNEAR-paid buy (sandbox, mainnet-imported wrap.near + Rhea): one device
//! `execute` whose ops are `NearWithdraw{X}` (+ the buy's StorageDeposit) + the Rhea classic
//! `FtTransferCall` that pays from the account's wNEAR (the `env.buy_ops` shape without
//! NearDeposit). NearWithdraw and the swap both go to wrap, so `run` puts them in ONE receipt
//! batch (near_withdraw, then ft_transfer_call); the settle callback sees the batch's result.
//! Gas: the clients' attach for the ops (`ceiling::client_tgas`: the run check_gas counts + GAS_OVERHEAD + 10, from
//! contracts/ta-chain-gas.json); the unwrap adds 15 TGas to the run (GAS_NEAR_WITHDRAW 10 + GAS_PER_ACTION 5).
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::AccountId;
use serde_json::{json, Value};

/// env.buy_ops swap gas (Rhea classic)
const SWAP_TGAS: u64 = 150;
const MILLI: u128 = NEAR / 1_000;

/// The account's wrap of `amount` and the clients' attach for it.
fn wrap_op(amount: u128) -> (Value, u64) {
    let ops = json!([{"NearDeposit": {"amount": amount.to_string()}}]);
    let tgas = ceiling::client_tgas(&ops);
    (ops, tgas)
}

fn swap_op(env: &Env, amount: u128, min_out: u128) -> Value {
    json!({"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": amount.to_string(),
        "msg": env.rhea_msg(env.wrap.id(), env.meme.id(), amount, min_out, false), "gas": (SWAP_TGAS * TGAS).to_string()}})
}
fn unwrap_op(x: u128) -> Value {
    json!({"NearWithdraw": {"amount": x.to_string()}})
}
fn storage_op(env: &Env) -> Value {
    json!({"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}})
}

/// `execute` from the device key with an explicit attached gas.
async fn exec_g(
    env: &Env,
    u: &User,
    ops: &Value,
    id: &str,
    max_in: u128,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    let exp = env.now_ns().await? + 60_000_000_000;
    Ok(u.device
        .call(&u.account, "execute")
        .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(), "max_in_yocto": max_in.to_string()}))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

/// The contract's `liquid_balance()`: amount − storage stake (1e19 yocto a byte).
async fn liquid(env: &Env, id: &AccountId) -> anyhow::Result<u128> {
    let a = env.worker.view_account(id).await?;
    Ok(a.balance.as_yoctonear() - a.storage_usage as u128 * 10u128.pow(19))
}

async fn rpc(env: &Env, method: &str, params: Value) -> anyhow::Result<Value> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let v: Value =
        reqwest::Client::new().post(env.worker.rpc_addr()).json(&body).send().await?.json().await?;
    v.get("result").cloned().ok_or_else(|| anyhow::anyhow!("bad rpc: {v}"))
}

/// (gas price, purchase price = max(gas price, runtime_config.min_gas_purchase_price)).
async fn prices(env: &Env) -> anyhow::Result<(u128, u128)> {
    let gp: u128 = rpc(env, "gas_price", json!([null])).await?["gas_price"].as_str().unwrap().parse()?;
    let cfg = rpc(env, "EXPERIMENTAL_protocol_config", json!({"finality": "final"})).await?;
    let minp = &cfg["runtime_config"]["min_gas_purchase_price"];
    let mp: u128 = match minp {
        Value::String(s) => s.parse()?,
        Value::Number(n) => n.as_u64().unwrap() as u128,
        _ => 0,
    };
    println!("sandbox gas_price {gp}, min_gas_purchase_price {minp}");
    Ok((gp, gp.max(mp)))
}

/// Client up front for a tx attaching `tgas` (packages/trade limits.ts ownerCallUpFront).
fn upfront(tgas: u64, gp: u128, purchase: u128) -> u128 {
    (tgas as u128 + 1) * TGAS as u128 * purchase + TGAS as u128 * gp
}

fn settled(r: &ExecutionFinalResult) -> Option<Value> {
    r.logs().iter().find_map(|l| {
        l.strip_prefix("EVENT_JSON:")
            .and_then(|j| serde_json::from_str::<Value>(j).ok())
            .filter(|v| v["event"] == "settled")
            .map(|v| v["data"].clone())
    })
}

fn burnt(r: &ExecutionFinalResult) -> u128 {
    r.outcomes().iter().map(|o| o.tokens_burnt.as_yoctonear()).sum()
}

fn n(y: u128) -> String {
    format!("{:.6}", y as f64 / NEAR as f64)
}
fn sd(a: u128, b: u128) -> String {
    if a >= b {
        format!("+{}", n(a - b))
    } else {
        format!("-{}", n(b - a))
    }
}

/// Logs of every receipt executed on wrap (shows the near_withdraw + ft_transfer_call batch).
fn wrap_receipts(env: &Env, r: &ExecutionFinalResult) {
    for o in r.receipt_outcomes().iter().filter(|o| &o.executor_id == env.wrap.id()) {
        println!("  wrap receipt ok={} logs={:?}", o.is_success(), o.logs);
    }
}

struct Snap {
    native: u128,
    wnear: u128,
    meme: u128,
    fees: u128,
}
/// Gas refunds (bought at min_gas_purchase_price) land a few blocks after `transact` returns.
async fn settle(env: &Env) -> anyhow::Result<()> {
    env.worker.fast_forward(5).await?;
    Ok(())
}
async fn snap(env: &Env, u: &User) -> anyhow::Result<Snap> {
    settle(env).await?;
    Ok(Snap {
        native: liquid(env, &u.account).await?,
        wnear: env.ft_balance(env.wrap.id(), &u.account).await?,
        meme: env.ft_balance(env.meme.id(), &u.account).await?,
        fees: env.near_balance(env.fees.id()).await?,
    })
}

/// Runs one unwrap+buy, asserts the fill and the unwrap, prints the numbers.
#[allow(clippy::too_many_arguments)]
async fn unwrap_buy_fills(
    env: &Env,
    u: &User,
    ops: Value,
    id: &str,
    amount: u128,
    min_out: u128,
    x: u128,
    storage: u128,
    tgas: u64,
) -> anyhow::Result<()> {
    let s0 = snap(env, u).await?;
    let spent0 = env.day_spent(u).await?;
    println!("[{id}] ops {ops}\n[{id}] attached gas {tgas} TGas");
    let r = exec_g(env, u, &ops, id, amount + fee(amount) + storage, tgas).await?;
    wrap_receipts(env, &r);
    let r = okr(r)?;
    let s1 = snap(env, u).await?;
    let st = settled(&r).expect("settled event");
    let gas_cost = (s0.native + x).saturating_sub(fee(amount) + storage).saturating_sub(s1.native);
    println!(
        "[{id}] native {} -> {} ({})  wNEAR {} -> {} ({})  MEME got {} (min_out {})  fee {}  settled {}  gas burnt {:.2} TGas, tokens burnt {}  native shortfall vs X-fee-storage {}",
        n(s0.native), n(s1.native), sd(s1.native, s0.native),
        n(s0.wnear), n(s1.wnear), sd(s1.wnear, s0.wnear),
        s1.meme - s0.meme, min_out, n(s1.fees - s0.fees), st,
        r.total_gas_burnt.as_gas() as f64 / 1e12, n(burnt(&r)), n(gas_cost)
    );
    assert!(s1.meme - s0.meme >= min_out, "tokens >= min_out");
    assert_eq!(s0.wnear - s1.wnear, amount + x, "wNEAR: swap amount + unwrap left");
    assert_eq!(s1.fees - s0.fees, fee(amount), "fee charged as usual");
    assert_eq!(st["used"], json!(amount.to_string()));
    assert_eq!(st["fee"], json!(fee(amount).to_string()));
    // native rises by X minus the fee, the storage deposit and the tx's net gas
    assert!(s1.native > s0.native + x - fee(amount) - storage - 50 * MILLI, "native rose by ~X");
    assert!(s1.native < s0.native + x);
    assert!(gas_cost < 50 * MILLI);
    assert_eq!(env.day_spent(u).await? - spent0, amount + fee(amount) + storage, "unwrap is not spend");
    Ok(())
}

/// Q1 + Q2 + Q4: accepted at the clients' attach for the ops (and E_GAS at the attach of the ops without the unwrap,
/// 5 under the need: the unwrap's 15 is past the margin's 10); the
/// swap fills (tokens >= min_out, settled, fee) and native NEAR rises by ~X. Orders:
/// [NearWithdraw, StorageDeposit, swap], [StorageDeposit, NearWithdraw, swap], [NearWithdraw, swap].
#[tokio::test]
async fn unwrap_in_wnear_buy_fills_and_lands_native() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (gp, purchase) = prices(&env).await?;
    println!("client up front at 225 TGas: {} NEAR", n(upfront(225, gp, purchase)));
    let (a, x) = (NEAR, NEAR / 2);
    let quote = env.expected_out(env.wrap.id(), a, env.meme.id()).await?;
    let min_out = quote * 99 / 100;
    for (name, storage_first) in [("uwa", false), ("uwb", true)] {
        let u = env.user(name, 10 * NEAR, (3 * NEAR, 20 * NEAR)).await?;
        let (wrap, wrap_tgas) = wrap_op(4 * NEAR);
        ok(exec_g(&env, &u, &wrap, "wrap", 0, wrap_tgas).await?)?;
        let ops = if storage_first {
            json!([storage_op(&env), unwrap_op(x), swap_op(&env, a, min_out)])
        } else {
            json!([unwrap_op(x), storage_op(&env), swap_op(&env, a, min_out)])
        };
        // the clients' attach for the buy alone (no unwrap): its run + 38 < the run + 15 + GAS_OVERHEAD 28
        let buy_only = json!([storage_op(&env), swap_op(&env, a, min_out)]);
        fails_with(
            &exec_g(
                &env,
                &u,
                &ops,
                &format!("{name}-g"),
                a + fee(a) + STORAGE,
                ceiling::client_tgas(&buy_only),
            )
            .await?,
            "E_GAS",
        );
        let quote_now = env.expected_out(env.wrap.id(), a, env.meme.id()).await?;
        let ops = if storage_first {
            json!([storage_op(&env), unwrap_op(x), swap_op(&env, a, quote_now * 99 / 100)])
        } else {
            json!([unwrap_op(x), storage_op(&env), swap_op(&env, a, quote_now * 99 / 100)])
        };
        let tgas = ceiling::client_tgas(&ops);
        unwrap_buy_fills(&env, &u, ops, &format!("{name}-buy"), a, quote_now * 99 / 100, x, STORAGE, tgas)
            .await?;
        if !storage_first {
            // already registered on MEME: no StorageDeposit, [NearWithdraw, swap]
            let q = env.expected_out(env.wrap.id(), a, env.meme.id()).await?;
            let ops = json!([unwrap_op(x / 2), swap_op(&env, a, q * 99 / 100)]);
            let tgas = ceiling::client_tgas(&ops);
            unwrap_buy_fills(&env, &u, ops, &format!("{name}-buy2"), a, q * 99 / 100, x / 2, 0, tgas).await?;
        }
    }
    Ok(())
}

/// Q3: native NEAR at the edge. The reserve check runs BEFORE dispatch with native_out =
/// 1 (NearWithdraw) + 1 (ft_transfer_call) + storage + fee, so the unwrap's incoming NEAR does not
/// count: just below RESERVE + up front + native_out the buy is E_RESERVE (unwrap or not); just
/// above, it passes and native ends ~X higher.
#[tokio::test]
async fn unwrap_in_buy_with_native_at_reserve() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (gp, purchase) = prices(&env).await?;
    let u = env.user("low", 3 * NEAR, (3 * NEAR, 20 * NEAR)).await?;
    let (a, x) = (NEAR, NEAR / 2);
    // the clients' attach for the unwrap + buy (the quote's min_out moves no gas)
    let tgas = ceiling::client_tgas(&json!([unwrap_op(x), storage_op(&env), swap_op(&env, a, 1)]));
    let native_out = 2 + STORAGE + fee(a);
    // wrap all but ~RESERVE + 5 milliNEAR (the wrap's own attach bought up front)
    settle(&env).await?;
    let l0 = liquid(&env, &u.account).await?;
    let wrap_tgas = wrap_op(0).1;
    let d = l0 - upfront(wrap_tgas, gp, purchase) - RESERVE - 5 * MILLI;
    ok(exec_g(&env, &u, &wrap_op(d).0, "wrap", 0, wrap_tgas).await?)?;
    settle(&env).await?;
    let l1 = liquid(&env, &u.account).await?;
    println!("after wrap: native {} wNEAR {}", n(l1), n(env.ft_balance(env.wrap.id(), &u.account).await?));

    // just below: RESERVE + native_out + the attached gas at the purchase price − 5 milliNEAR
    let fail_at = RESERVE + native_out + tgas as u128 * TGAS as u128 * purchase - 5 * MILLI;
    assert!(l1 < fail_at, "setup: {} < {}", n(l1), n(fail_at));
    ok(u.owner.transfer_near(&u.account, NearToken::from_yoctonear(fail_at - l1)).await?)?;
    assert_eq!(liquid(&env, &u.account).await?, fail_at);
    let q = env.expected_out(env.wrap.id(), a, env.meme.id()).await?;
    let ops = json!([unwrap_op(x), storage_op(&env), swap_op(&env, a, q * 99 / 100)]);
    let w0 = env.ft_balance(env.wrap.id(), &u.account).await?;
    let r = exec_g(&env, &u, &ops, "low-fail", a + fee(a) + STORAGE, tgas).await?;
    println!(
        "[low-fail] native before {} (RESERVE {} + native_out {} + gas-at-purchase {} - 0.005): {:?}",
        n(fail_at),
        n(RESERVE),
        n(native_out),
        n(tgas as u128 * TGAS as u128 * purchase),
        r.clone().into_result().err().map(|e| format!("{e:?}").chars().take(300).collect::<String>())
    );
    fails_with(&r, "E_RESERVE");
    assert_eq!(env.ft_balance(env.wrap.id(), &u.account).await?, w0, "nothing moved");

    // just above: RESERVE + native_out + the client's up front + 5 milliNEAR
    let pass_at = RESERVE + native_out + upfront(tgas, gp, purchase) + 5 * MILLI;
    settle(&env).await?;
    let l2 = liquid(&env, &u.account).await?;
    assert!(l2 < pass_at);
    ok(u.owner.transfer_near(&u.account, NearToken::from_yoctonear(pass_at - l2)).await?)?;
    assert_eq!(liquid(&env, &u.account).await?, pass_at);
    println!(
        "[low-pass] native before {} = RESERVE {} + native_out {} + client up front {} + 0.005",
        n(pass_at),
        n(RESERVE),
        n(native_out),
        n(upfront(tgas, gp, purchase))
    );
    let q = env.expected_out(env.wrap.id(), a, env.meme.id()).await?;
    let ops = json!([unwrap_op(x), storage_op(&env), swap_op(&env, a, q * 99 / 100)]);
    unwrap_buy_fills(&env, &u, ops, "low-pass", a, q * 99 / 100, x, STORAGE, tgas).await?;
    settle(&env).await?;
    let after = liquid(&env, &u.account).await?;
    println!("[low-pass] native after {} = before {} {}", n(after), n(pass_at), sd(after, pass_at));
    Ok(())
}

/// Q3 failures: the unwrap and the swap's ft_transfer_call are one wrap receipt, so a failing
/// unwrap (or a swap that can't be paid after it) reverts the whole batch: no unwrap, no wNEAR
/// moved, settled used=0, no fee, the swap's spend returned. A swap the DEX refuses AFTER a
/// successful batch keeps the unwrap (native +X) and refunds the swap's wNEAR (used=0, no fee).
#[tokio::test]
async fn unwrap_failure_reverts_the_wrap_batch() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("uwf", 5 * NEAR, (3 * NEAR, 20 * NEAR)).await?;
    let w = 3 * NEAR / 2;
    let (wrap, wrap_tgas) = wrap_op(w);
    ok(exec_g(&env, &u, &wrap, "wrap", 0, wrap_tgas).await?)?;
    let a = NEAR;
    let q = env.expected_out(env.wrap.id(), a, env.meme.id()).await?;
    // (id, ops, storage, X, expect unwrap kept)
    let cases = [
        // X <= wNEAR but X + amount > wNEAR: near_withdraw runs, then ft_transfer_call can't pay
        (
            "x-then-short",
            json!([unwrap_op(NEAR), storage_op(&env), swap_op(&env, a, q * 99 / 100)]),
            STORAGE,
            NEAR,
            false,
        ),
        // X > wNEAR: near_withdraw itself panics, ft_transfer_call never runs
        ("x-over-balance", json!([unwrap_op(2 * NEAR), swap_op(&env, a, q * 99 / 100)]), 0, 2 * NEAR, false),
        // the batch succeeds, Rhea refuses the swap (min_out 2x quote): wrap refunds the swap
        ("swap-refused", json!([unwrap_op(4 * NEAR / 10), swap_op(&env, a, q * 2)]), 0, 4 * NEAR / 10, true),
    ];
    for (id, ops, storage, x, kept) in cases {
        let tgas = ceiling::client_tgas(&ops);
        let s0 = snap(&env, &u).await?;
        let spent0 = env.day_spent(&u).await?;
        println!("[{id}] ops {ops}\n[{id}] attached gas {tgas} TGas");
        let r = exec_g(&env, &u, &ops, id, a + fee(a) + storage, tgas).await?;
        wrap_receipts(&env, &r);
        let fails = format!("{:?}", r.receipt_failures());
        let s1 = snap(&env, &u).await?;
        let st = settled(&r).expect("settled event");
        println!(
            "[{id}] execute ok={} native {} -> {} ({})  wNEAR {} -> {} ({})  MEME {}  fee {}  settled {}  gas burnt {:.2} TGas, tokens burnt {}\n[{id}] receipt failures: {}",
            r.is_success(), n(s0.native), n(s1.native), sd(s1.native, s0.native),
            n(s0.wnear), n(s1.wnear), sd(s1.wnear, s0.wnear), s1.meme - s0.meme, n(s1.fees - s0.fees), st,
            r.total_gas_burnt.as_gas() as f64 / 1e12, n(burnt(&r)),
            fails.chars().take(700).collect::<String>()
        );
        assert!(r.is_success(), "execute itself succeeded");
        assert_eq!(st["used"], json!("0"));
        assert_eq!(st["fee"], json!("0"));
        assert_eq!(s1.fees, s0.fees, "no fee");
        assert_eq!(s1.meme, s0.meme, "no tokens");
        assert_eq!(env.day_spent(&u).await? - spent0, storage, "swap spend returned");
        if kept {
            assert!(fails.contains("E68: slippage error"), "{fails}");
            assert_eq!(s0.wnear - s1.wnear, x, "only the unwrap left wNEAR; the swap was refunded");
            assert!(s1.native > s0.native + x - 50 * MILLI && s1.native < s0.native + x, "unwrap kept");
        } else {
            assert!(fails.contains("enough balance"), "{fails}");
            assert_eq!(s1.wnear, s0.wnear, "batch reverted: no wNEAR moved");
            assert!(s1.native < s0.native, "no unwrap NEAR arrived (only gas + storage left)");
            assert!(s0.native - s1.native < storage + 50 * MILLI);
        }
    }
    Ok(())
}
