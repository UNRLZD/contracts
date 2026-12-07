//! v1.6 Kelytra (`exchange.kelytradevs.near`, internal balances) with the REAL mainnet exchange
//! wasm (BqBdcCAo…) and its launch-token global code (GnQgLK9T…), both fetched read-only via
//! view_code and pinned by hash. The sandbox exchange is initialised exactly as mainnet was
//! (`new{owner, treasury}` → `admit_token(wrap, quote)` → `configure_curve_quote` →
//! `set_creation_fee` → `launch_curve_token_with_metadata`, txs 217401665…217782564).
mod venues_common;
use anyhow::Result;
use integration_tests::*;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};
use venues_common::*;

const EX: &str = "exchange.kelytradevs.near";
const VQ: &str = "862166287209043987756113807";

pub struct Kel {
    pub ex: Contract,
    pub admin: Account,
    pub t0: AccountId,
}

/// A top-level mainnet-named account with a full-access key (state patch).
async fn named(e: &VEnv, id: &str, near: u128) -> Result<Account> {
    let aid: AccountId = id.parse()?;
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    e.worker
        .patch(&aid)
        .account(near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(near)))
        .access_key(sk.public_key(), near_workspaces::AccessKey::full_access())
        .transact()
        .await?;
    Ok(Account::from_secret_key(aid, sk, &e.worker))
}

fn kel_dex() -> Value {
    json!({"id": EX, "kind": "Kelytra"})
}

/// Mainnet-identical exchange + one launch (t0) on the sandbox.
pub async fn kelytra(e: &VEnv) -> Result<Kel> {
    kelytra_at(e, Some(KELYTRA_EXCHANGE_HASH)).await
}

/// `kelytra` on the exchange code pinned to `ex_hash`, or (None) on whatever mainnet runs now (its
/// hash in tests/.cache/ran.log).
pub async fn kelytra_at(e: &VEnv, ex_hash: Option<&str>) -> Result<Kel> {
    let token_code = pinned("t0.exchange.kelytradevs.near", Some(KELYTRA_TOKEN_HASH)).await?;
    let deployer =
        sub(&e.root, "gdeploy", 50 * NEAR).await?.deploy(&out("global_deployer")).await?.into_result()?;
    publish_global(&deployer, &token_code).await?;
    let ex = install_code(&e.worker, EX, &pinned(EX, ex_hash).await?).await?;
    // the exchange hardcodes its developer wallet ("developer wallet only")
    let admin = named(e, "kelytradevs.near", 100).await?;
    // as on mainnet, the exchange holds a wNEAR storage registration
    ok(admin
        .call(e.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": EX, "registration_only": true}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    ok(ex
        .call("new")
        .args_json(json!({"owner": admin.id(), "treasury": admin.id()}))
        .gas(Gas::from_tgas(80))
        .transact()
        .await?)?;
    for (m, args, dep) in [
        ("admit_token", json!({"token_id": e.wrap.id(), "decimals": 24, "quote": true}), NEAR / 100),
        ("configure_curve_quote", json!({"quote_id": e.wrap.id(), "virtual_quote": VQ}), NEAR / 100),
        ("set_creation_fee", json!({"amount": NEAR.to_string()}), 1),
    ] {
        let r = admin
            .call(ex.id(), m)
            .args_json(args)
            .deposit(NearToken::from_yoctonear(dep))
            .gas(Gas::from_tgas(40))
            .transact()
            .await?;
        let _ = okr(r).map_err(|x| anyhow::anyhow!("{m}: {x}"))?;
    }
    let dl = e.worker.view_block().await?.timestamp() + 600_000_000_000;
    let r = admin
        .call(ex.id(), "launch_curve_token_with_metadata")
        .args_json(json!({"name": "Kelytra Test", "symbol": "KTEST", "quote_id": e.wrap.id(),
            "expected_virtual_quote": VQ, "tax": {"extra_bps": 50, "destination": "developer"},
            "expected_creation_fee": NEAR.to_string(),
            "project": {"image": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
                "description": "sandbox", "website": null, "x": null, "telegram": null},
            "deadline": dl.to_string()}))
        .deposit(NearToken::from_yoctonear(1_414_970_000_000_000_000_000_000))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    let _ = okr(r).map_err(|x| anyhow::anyhow!("launch: {x}"))?;
    Ok(Kel { ex, admin, t0: format!("t0.{EX}").parse()? })
}

async fn bal(e: &VEnv, k: &Kel, tok: &AccountId, who: &AccountId) -> Result<u128> {
    let v: Value = e
        .worker
        .view(k.ex.id(), "get_balance")
        .args_json(json!({"account_id": who, "token_id": tok}))
        .await?
        .json()?;
    Ok(v["available"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0))
}

/// Probe: plain account deposit / register / swap_curve / withdraw, measured gas per receipt.
#[tokio::test]
#[ignore = "measurement probe: cargo test --test venues_kelytra kelytra_probe -- --ignored --nocapture"]
async fn kelytra_probe() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let u = sub(&e.root, "trader", 50 * NEAR).await?;
    let launch: Value =
        e.worker.view(k.ex.id(), "get_launch").args_json(json!({"launch_id": "0"})).await?.json()?;
    println!("launch: {launch}");
    for tok in [e.wrap.id().clone(), k.t0.clone()] {
        let r = u
            .call(k.ex.id(), "register_balance")
            .args_json(json!({"token_id": tok, "account_id": u.id()}))
            .deposit(NearToken::from_yoctonear(NEAR / 50))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?;
        println!("register {tok}: ok={} {:?}", r.is_success(), gas_by_receipt(&r));
    }
    ok(u.call(e.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(10))
        .transact()
        .await?)?;
    ok(u.call(e.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)
    .ok();
    let r = u
        .call(e.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": EX, "amount": NEAR.to_string(), "msg": "deposit"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    println!(
        "deposit: ok={} ret={:?} {:?} {:?}",
        r.is_success(),
        r.clone().json::<String>().ok(),
        gas_by_receipt(&r),
        r.clone()
            .into_result()
            .err()
            .map(|x| format!("{x:?}"))
            .map(|s| s[s.len().saturating_sub(400)..].to_string())
    );
    println!("bal wrap {}", bal(&e, &k, e.wrap.id(), u.id()).await?);
    let q: Value = e
        .worker
        .view(k.ex.id(), "quote_curve_swap")
        .args_json(json!({"launch_id": "0", "buy": true, "max_input": NEAR.to_string()}))
        .await?
        .json()?;
    println!("quote {q}");
    let dl = e.worker.view_block().await?.timestamp() + 600_000_000_000;
    for g in [30u64, 60, 100, 150] {
        let r = u.call(k.ex.id(), "swap_curve").args_json(json!({"launch_id": "0", "buy": true, "max_input": (NEAR/10).to_string(), "min_out": "1", "deadline": dl.to_string()}))
            .deposit(NearToken::from_yoctonear(1)).gas(Gas::from_tgas(g)).transact().await?;
        println!(
            "swap_curve buy gas {g}: ok={} ret={:?} burnt={:.1} {:?}",
            r.is_success(),
            r.clone().json::<Value>().ok(),
            r.total_gas_burnt.as_gas() as f64 / 1e12,
            gas_by_receipt(&r)
        );
    }
    let tb = bal(&e, &k, &k.t0, u.id()).await?;
    println!("bal t0 {tb}");
    for g in [30u64, 65, 100] {
        let r = u
            .call(k.ex.id(), "withdraw")
            .args_json(json!({"token_id": k.t0, "amount": (tb/10).to_string()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(g))
            .transact()
            .await?;
        println!(
            "withdraw t0 gas {g}: ok={} burnt={:.1} {:?} {:?}",
            r.is_success(),
            r.total_gas_burnt.as_gas() as f64 / 1e12,
            gas_by_receipt(&r),
            r.receipt_failures().first().map(|f| {
                let s = format!("{f:?}");
                s[s.find("status").unwrap_or(0)..].chars().take(300).collect::<String>()
            })
        );
    }
    println!("ft t0 {}", e.ft(&k.t0, u.id()).await.unwrap_or(0));
    let r = u.call(k.ex.id(), "swap_curve").args_json(json!({"launch_id": "0", "buy": false, "max_input": (tb/2).to_string(), "min_out": "1", "deadline": dl.to_string()}))
        .deposit(NearToken::from_yoctonear(1)).gas(Gas::from_tgas(100)).transact().await?;
    println!(
        "swap_curve sell: ok={} ret={:?} burnt={:.1}",
        r.is_success(),
        r.clone().json::<Value>().ok(),
        r.total_gas_burnt.as_gas() as f64 / 1e12
    );
    // slippage fail
    let r = u.call(k.ex.id(), "swap_curve").args_json(json!({"launch_id": "0", "buy": true, "max_input": (NEAR/10).to_string(), "min_out": "999999999999999999", "deadline": dl.to_string()}))
        .deposit(NearToken::from_yoctonear(1)).gas(Gas::from_tgas(100)).transact().await?;
    println!(
        "swap_curve slippage: ok={} {:?}",
        r.is_success(),
        r.clone().into_result().err().map(|x| format!("{x:?}")).map(|s| s[..s.len().min(300)].to_string())
    );
    // deposit from an unregistered account
    let v = sub(&e.root, "unreg", 20 * NEAR).await?;
    ok(v.call(e.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(2))
        .transact()
        .await?)?;
    let r = v
        .call(e.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": EX, "amount": NEAR.to_string(), "msg": "deposit"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    println!(
        "unregistered deposit: ok={} ret={:?} wnear left {}",
        r.is_success(),
        r.clone().json::<String>().ok(),
        e.ft(e.wrap.id(), v.id()).await?
    );
    Ok(())
}

// ---------------- trading account (v1.6) against the real exchange ----------------

const FEE_BPS_T: u128 = 100;
fn bps(x: u128) -> u128 {
    x / 10_000 * FEE_BPS_T + x % 10_000 * FEE_BPS_T / 10_000
}

async fn quote(e: &VEnv, buy: bool, amount: u128) -> Result<Value> {
    Ok(e.worker
        .view(&EX.parse()?, "quote_curve_swap")
        .args_json(json!({"launch_id": "0", "buy": buy, "max_input": amount.to_string()}))
        .await?
        .json()?)
}

fn u(v: &Value) -> u128 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0)
}

fn trade(buy: bool, amount: u128, min_out: u128) -> Value {
    trade_s(buy, amount, min_out, false)
}

/// `setup` = a first trade (registrations inside the same execute). A setup sends two
/// `register_balance` to the exchange: a device execute is not limited, but at the default
/// `side_deposits_per_target` (2) one relayer setup fire uses both of the exchange's slots
/// (wp0_kelytra_relayer_setup_at_the_default_limit).
fn trade_s(buy: bool, amount: u128, min_out: u128, setup: bool) -> Value {
    // a setup declares its version's KELYTRA_SETUP_TGAS (1.7.0 250 since W33, 238 at W12; pinned to kelytra.rs by the
    // TA crate's tests/chain_gas_file.rs), as the clients do (packages/trade ops.ts mapCurveRoute)
    let g = if setup { ceiling::entry_tgas("KELYTRA_SETUP_TGAS") } else { 200 };
    let body = json!({"venue": EX, "market": "0", "amount": amount.to_string(), "min_out": min_out.to_string(),
        "gas": (g * TGAS).to_string(), "setup": setup});
    if buy {
        json!({"CurveBuy": body})
    } else {
        json!({"CurveSell": body})
    }
}

/// TGas a 1.7.0 client attaches to a device execute (or the executor to an execute_order) of a StorageDeposit + a
/// Kelytra setup buy declaring KELYTRA_SETUP_TGAS: the mapped budget (packages/trade ops.ts mapCurveRoute: the op's
/// gas + its action + one action per extra planned call (2: lib.rs:1485, counted from 1.7.0 since W12); the StorageDeposit
/// 10 + an action; the swap callback GAS_CALLBACK + an action, lib.rs:1729) + the entry's executeMargin (GAS_OVERHEAD +
/// 10; services/executor chain.ts executeOrderGas), at most MAX_TX_GAS_TGAS: 345 at GAS_OVERHEAD 28 and W33's own
/// terms (KELYTRA_SETUP_TGAS 250; 333 at 238, W24; 324 at 19 and GAS_CALLBACK 22, CTO 25 Nov 13:38Z; 316 at 14), the
/// signer's `derived` bound too (apps/signer/src/policy.ts, venues.ts Kelytra `planGas`). No client counts a builder's
/// GAS_BUILDER 1 (lib.rs:1747): it rides in the 10 (run needs 335, 336 with a builder). Since W12 (own terms 5 -> 9) the
/// shape needs more than 300
/// (CTO 25 Nov 11:12Z / 11:56Z: a named crossing on the 1,000 TGas transaction).
fn kel_setup_attach() -> u64 {
    let (act, cb) = (ceiling::entry_tgas("GAS_PER_ACTION"), ceiling::entry_tgas("GAS_CALLBACK"));
    let run = ceiling::entry_tgas("KELYTRA_SETUP_TGAS") + 3 * act + 10 + act + cb + act;
    (run + ceiling::gas_overhead() + 10).min(ceiling::entry_tgas("MAX_TX_GAS_TGAS"))
}

/// `kel_setup_attach` for a Kelytra setup trade alone (no StorageDeposit): run 292, attach 330 at GAS_OVERHEAD 28 and
/// KELYTRA_SETUP_TGAS 250 (W33; 280 / 318 at 238). W24
/// (CTO 25 Nov 13:38Z, the one rule): the run passes 300 - 28 = 272 (it fit 281 at 19), a named crossing.
fn kel_setup_alone_attach() -> u64 {
    ceiling::client_tgas_calls(&json!([trade_s(true, 1, 1, true)]), 2)
}

/// The failures of `r` that ran out of gas, and any receipt of `ta` that failed (a venue's own refusal, such as the
/// exchange's "minimum output not met" on an impossible minimum, is the row's outcome, not a gas failure).
fn gas_or_own_failures(r: &near_workspaces::result::ExecutionFinalResult, ta: &AccountId) -> Vec<String> {
    r.receipt_failures()
        .into_iter()
        .filter(|o| {
            let e = format!("{:?}", (*o).clone().into_result().err());
            &o.executor_id == ta || e.contains("GasExceeded") || e.contains("Exceeded the prepaid gas")
        })
        .map(|o| format!("{}: {:?}", o.executor_id, o.clone().into_result().err()))
        .collect()
}

fn register(tok: &AccountId) -> Value {
    json!({"CurveClaim": {"venue": EX, "action": "KelytraRegister", "token": tok}})
}

fn events(r: &near_workspaces::result::ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|s| serde_json::from_str::<Value>(s).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

async fn t0_storage(e: &VEnv, k: &Kel) -> Result<u128> {
    let b: Value = e.worker.view(&k.t0, "storage_balance_bounds").await?.json()?;
    Ok(u(&b["min"]))
}

async fn registered(e: &VEnv, tok: &AccountId, who: &AccountId) -> Result<bool> {
    let v: Value = e
        .worker
        .view(&EX.parse()?, "get_balance")
        .args_json(json!({"account_id": who, "token_id": tok}))
        .await?
        .json()?;
    Ok(!v.is_null())
}

/// FRESH account holding NEAR only (nothing registered, no wNEAR): the first buy is ONE execute
/// with ONE op (`setup`: storage + both registrations + wrap + deposit + swap + withdraw), the
/// sell is one execute, a second buy (no setup) is one execute; fee exact on each; gas < 300 TGas.
#[tokio::test]
async fn kelytra_fresh_account_one_click() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let t = e.ta("kta", 20 * NEAR, (5 * NEAR, 20 * NEAR), vec![kel_dex()]).await?;
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, 0, "no wNEAR");
    assert!(!registered(&e, e.wrap.id(), &t.id).await? && !registered(&e, &k.t0, &t.id).await?);
    let amount = NEAR;
    let q = quote(&e, true, amount).await?;
    let fees0 = e.near(e.fees.id()).await?;
    let r = e
        .exec_tgas(
            &t,
            json!([trade_s(true, amount, u(&q["amount_out"]) * 99 / 100, true)]),
            "kb1",
            2 * NEAR,
            kel_setup_alone_attach(),
        )
        .await?;
    println!("setup buy burnt {:.1} TGas", r.total_gas_burnt.as_gas() as f64 / 1e12);
    let r = okr(r)?;
    let got = e.ft(&k.t0, &t.id).await?;
    assert_eq!(got, u(&q["amount_out"]), "delivered exactly the quoted output");
    assert_eq!(e.near(e.fees.id()).await? - fees0, bps(amount), "fee = 1% of the NEAR input, exact");
    assert_eq!(u(&VEnv::settled(&r).expect("settled")["fee"]), bps(amount));
    assert!(events(&r, "kelytra_held").is_empty());
    assert!(registered(&e, e.wrap.id(), &t.id).await? && registered(&e, &k.t0, &t.id).await?);
    assert_eq!(bal(&e, &k, &k.t0, &t.id).await?, 0, "nothing left inside");
    assert_eq!(bal(&e, &k, e.wrap.id(), &t.id).await?, 0);
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, 0, "all wrapped NEAR went in");
    // sell half back: one execute, wNEAR out
    let sell = got / 2;
    let qs = quote(&e, false, sell).await?;
    let fees1 = e.near(e.fees.id()).await?;
    let min_s = u(&qs["amount_out"]) * 99 / 100;
    let r = okr(e.exec(&t, json!([trade(false, sell, min_s)]), "ks1", NEAR).await?)?;
    // C70-35 (W39, owner Q9): the delivered wNEAR (= quoted) is unwrapped in the settle: native NEAR, no wNEAR left
    let out = u(&qs["amount_out"]);
    assert_eq!(unwrapped(&r), vec![(out, true)], "the delivered amount unwrapped: {:?}", r.logs());
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, 0, "no wNEAR left from the sell");
    // AUDIT-K1: the delivered amount is the exchange's report: the fee never exceeds the one
    // reserved on the min_out bound
    assert_eq!(e.near(e.fees.id()).await? - fees1, bps(out).min(bps(min_s)), "fee = 1% of min(out, min_out)");
    assert_eq!(e.ft(&k.t0, &t.id).await?, got - sell);
    assert!(events(&r, "kelytra_held").is_empty());
    // a second buy needs no setup
    let q2 = quote(&e, true, NEAR / 2).await?;
    let fees2 = e.near(e.fees.id()).await?;
    ok(e.exec(&t, json!([trade(true, NEAR / 2, u(&q2["amount_out"]) * 99 / 100)]), "kb2", NEAR).await?)?;
    assert_eq!(e.ft(&k.t0, &t.id).await?, got - sell + u(&q2["amount_out"]));
    assert_eq!(e.near(e.fees.id()).await? - fees2, bps(NEAR / 2));
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, 0, "the buy took native NEAR, none wrapped left");
    Ok(())
}

/// C70-40: a Kelytra buy and sell charge the builder by our fee's rule (buy: pro rata on the input used; sell: `f` of
/// the delivered amount, never above its reserve), carrying its gas through the four-step round trip to
/// `on_kelytra_done`.
#[tokio::test]
async fn c70_40_kelytra_buy_and_sell_pay_the_builder() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let t = e.ta("ktb", 20 * NEAR, (5 * NEAR, 20 * NEAR), vec![kel_dex()]).await?;
    let p = e.approved_builder(&t, "partner", 1_000).await?;
    let amount = NEAR;
    let q = quote(&e, true, amount).await?;
    let (p0, f0) = (e.near(p.id()).await?, e.near(e.fees.id()).await?);
    let ops = json!([trade_s(true, amount, u(&q["amount_out"]) * 99 / 100, true)]);
    let r = okr(e.exec_b_tgas(&t, ops, "kb1", 2 * NEAR, &p, 1_000, kel_setup_alone_attach()).await?)?;
    assert_eq!(e.near(p.id()).await? - p0, bps(amount), "1% of the NEAR input");
    assert_eq!(e.near(e.fees.id()).await? - f0, bps(amount), "ours, the same");
    settle_gas_row("Kelytra buy, setup (on_kelytra_done)", &r, "settled", 11.0, 2);
    let got = e.ft(&k.t0, &t.id).await?;
    let sell = got / 2;
    let qs = quote(&e, false, sell).await?;
    let min_s = u(&qs["amount_out"]) * 99 / 100;
    let p1 = e.near(p.id()).await?;
    let r = okr(e.exec_b(&t, json!([trade(false, sell, min_s)]), "ks1", NEAR, &p, 1_000).await?)?;
    // C70-35: the delivered wNEAR (= quoted) is unwrapped in the settle
    let out = u(&qs["amount_out"]);
    assert_eq!(unwrapped(&r), vec![(out, true)], "{:?}", r.logs());
    assert_eq!(e.near(p.id()).await? - p1, bps(out).min(bps(min_s)), "1% of min(out, min_out), as ours");
    settle_gas_row("Kelytra sell (on_kelytra_done)", &r, "settled", 11.0, 2);
    Ok(())
}

/// Card queue-contract, the gas-fit pass (the 30% rule at the ceiling), Kelytra's settle: `on_kelytra_done` runs the
/// same `finish_settle` as `on_swap_settled`, so it keeps 30% of the gas it is given (own burn + loading at 2 MB +
/// both transfers' execution fees) on an order fill with a builder at 1,024 stored orders (copies of the order, its
/// builder record) and 256 seen ids of 64 B. Red at 35336a92c (kelytra.rs GAS_CB_DONE a literal 10: 11 TGas given
/// with the builder's 1); green at GAS_CB_DONE = GAS_CALLBACK.
#[tokio::test]
async fn gas_fit_kelytra_settle_at_the_ceiling() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let t = e.ta("kcf", 40 * NEAR, (5 * NEAR, 50 * NEAR), vec![kel_dex()]).await?;
    let p = e.approved_builder(&t, "partner", 1_000).await?;
    // the setup buy registers both balances (and is the seen id seen_full finds STATE's last field by)
    ok(e.exec_tgas(&t, json!([trade_s(true, NEAR / 10, 1, true)]), "warm", NEAR, kel_setup_alone_attach())
        .await?)?;
    let a = NEAR / 2;
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let id: String = okr(t
        .device
        .call(&t.id, "place_order")
        .args_json(
            json!({"token_in": e.wrap.id(), "token_out": k.t0, "amount_in": a.to_string(), "min_out": "1",
            "trigger_meta": "x".repeat(256), "expires_at_ns": exp.to_string(), "dexes": [EX],
            "builder": {"b": p.id(), "f": 1_000}}),
        )
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?
    .json()?;
    ceiling::orders_full(&e.worker, &t.id, id.parse()?, exp).await?;
    ceiling::seen_full(&e.worker, &t.id).await?;
    let p0 = e.near(p.id()).await?;
    let r = t
        .device
        .call(&t.id, "execute_order")
        .args_json(
            json!({"order_id": id, "ops": [{"StorageDeposit": {"token": k.t0, "amount": STORAGE.to_string()}},
            trade_s(true, a, 1, false)], "revision": "0"}),
        )
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(events(&r, "order_filled").len(), 1, "{:?}", r.logs());
    assert!(e.near(p.id()).await? > p0, "the builder was paid");
    let calls = ceiling::calls_on(&e.worker, &r, &t.id, &t.id).await?;
    let d = calls.iter().find(|c| c.method == "on_kelytra_done").unwrap_or_else(|| panic!("{calls:?}"));
    assert_eq!(d.settle_transfers(), 2, "ours and the builder's");
    let held = ceiling::row(
        &format!("on_kelytra_done (order fill, builder), given {:.2}", d.prepaid),
        "1,024 orders + 256 seen + 1 approval",
        d.at_2mb(d.settle_transfers()),
        d.prepaid,
    );
    assert!(held, "on_kelytra_done keeps 30% of the {:.2} TGas it is given at the ceiling", d.prepaid);
    Ok(())
}

/// Card queue-contract WP5b W12 (CTO 25 Nov 10:59Z and 11:12Z), W33 (the one rule, CTO 25 Nov 13:38Z):
/// on_kelytra_registered, on_kelytra_deposited and on_kelytra_swapped at their max inputs, on the one shape their raise
/// takes past 300. W33's first run of it: 6.947 / 6.401 / 6.414 TGas at 2.0 MB, above W12's 4.904 / 4.233 / 4.246
/// from `wp5b_flatness`, which never fills seen_orders (the same ~2 TGas on on_kelytra_done: STATE's size), so the own
/// terms went 10 / 9 / 9 -> 14 / 13 / 13.
/// - What their own work reads (venues/kelytra.rs): STATE, read and written whole by every `&mut self` call, whose
///   last field `seen_orders` holds up to MAX_SEEN_ORDERS 256 ids of MAX_ORDER_ID_LEN 64 B (policy.rs); the promise
///   result (at most 64 B / 1,024 B); their args (the SettleArgs JSON: a builder, the client_order_id); `kel_ids` (the
///   base table in STATE, or the overlay id frozen in the args). Never an order, a route or a config record, so
///   orders and listed routes don't move them: the max is STATE at `seen_full`, a builder and a 64-char id.
/// - The shape: a device execute of a StorageDeposit + a Kelytra setup buy with a builder, at the clients' attach
///   (`kel_setup_attach`, 345: no client counts the builder's 1): no receipt fails, nothing is held, and the settle
///   runs.
/// - Each own term is its rule's number on this burn (2x the burn with loading at 2.0 MB, up to the next whole TGas,
///   docs/contracts/ta-170-config-pages.md:508-509), and the gas file's KELYTRA_SETUP_TGAS is built from them.
#[tokio::test]
async fn wp5b_cb_kelytra_at_max_inputs() -> Result<()> {
    // this crate runs the wasm and doesn't link the TA crate: the three own terms are read off the wasm's own
    // attachments below
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let t = e.ta("kcm", 40 * NEAR, (5 * NEAR, 50 * NEAR), vec![kel_dex()]).await?;
    let p = e.approved_builder(&t, "partner", 1_000).await?;
    // a first setup buy writes seen_orders (seen_full finds STATE's last field by it)
    ok(e.exec_tgas(&t, json!([trade_s(true, NEAR / 10, 1, true)]), "warm", NEAR, kel_setup_alone_attach())
        .await?)?;
    ceiling::seen_full(&e.worker, &t.id).await?;
    let attach = kel_setup_attach();
    let exp = e.worker.view_block().await?.timestamp() + 60_000_000_000;
    let ops = json!([{"StorageDeposit": {"token": k.t0, "amount": STORAGE.to_string()}},
        trade_s(true, NEAR / 2, 1, true)]);
    // W25 (layout §11.1, the landing term): E_GAS at the need - 1. The need is the clients' attach less the margin's 10
    // plus the builder's GAS_BUILDER 1 (lib.rs:1767-1768, counted when its fee is above 0; no client counts it):
    // 345 - 10 + 1 = 336; at 335 nothing is sent and nothing moves
    let need = attach - 10 + 1;
    assert_eq!((need, attach), (332, 341), "need / attach at GAS_OVERHEAD 26");
    let before = (e.ft(&k.t0, &t.id).await?, e.ft(e.wrap.id(), &t.id).await?, e.near(e.fees.id()).await?);
    let r = t
        .device
        .call(&t.id, "execute")
        .args_json(
            json!({"ops": ops, "client_order_id": format!("k{:063}", 2), "expires_at_ns": exp.to_string(),
            "max_in_yocto": (2 * NEAR).to_string(), "builder": {"b": p.id(), "f": 1_000}}),
        )
        .gas(Gas::from_tgas(need - 1))
        .transact()
        .await?;
    fails_with(&r, "E_GAS");
    let after = (e.ft(&k.t0, &t.id).await?, e.ft(e.wrap.id(), &t.id).await?, e.near(e.fees.id()).await?);
    assert_eq!(after, before, "nothing moved below the need");
    let r = t
        .device
        .call(&t.id, "execute")
        .args_json(
            json!({"ops": ops, "client_order_id": format!("k{:063}", 1), "expires_at_ns": exp.to_string(),
            "max_in_yocto": (2 * NEAR).to_string(), "builder": {"b": p.id(), "f": 1_000}}),
        )
        .gas(Gas::from_tgas(attach))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert!(r.receipt_failures().is_empty(), "a receipt failed at {attach} TGas: {:?}", r.receipt_failures());
    assert!(events(&r, "kelytra_held").is_empty(), "{:?}", r.logs());
    assert!(u(&VEnv::settled(&r).expect("settled")["used"]) > 0, "{:?}", r.logs());
    let calls = ceiling::calls_on(&e.worker, &r, &t.id, &t.id).await?;
    let call =
        |m: &str| calls.iter().find(|c| c.method == m).unwrap_or_else(|| panic!("{m} never ran: {calls:?}"));
    let at2 = |m: &str| {
        let c = call(m);
        let (burnt, at2) = c.at_2mb(0);
        println!(
            "CBMAX kelytra setup buy + StorageDeposit + builder, seen 256 x 64 B, id 64 B | {m} | burnt {burnt:.3} | \
             at 2.0 MB {at2:.3} | attached {:.2}",
            c.prepaid
        );
        at2
    };
    let _ = at2("execute");
    let reg = at2("on_kelytra_registered");
    let (dep, swp) = (at2("on_kelytra_deposited"), at2("on_kelytra_swapped"));
    let _ = at2("on_kelytra_done");
    println!(
        "CROSSING kelytra setup buy + StorageDeposit + builder (device, 1.7.0) | attached {attach} TGas | burnt {:.3} \
         TGas in all",
        r.total_gas_burnt.as_gas() as f64 / 1e12
    );
    // the own terms as the wasm attaches them (kelytra.rs): on_kelytra_deposited attaches GAS_CB_SWAPPED + hop (own +
    // withdraw 65 + GAS_CB_DONE + 2 actions + hop), on_kelytra_swapped GAS_CB_DONE + hop, on_kelytra_registered
    // GAS_CB_DEPOSITED + hop (own + swap 30 + GAS_CB_SWAPPED + 2 actions + hop): the hop cancels; the setup's execute
    // attaches on_kelytra_registered GAS_CB_REGISTERED + hop (own + near_deposit 10 + deposit 40 + GAS_CB_DEPOSITED + 3
    // actions + hop)
    let tg = |m: &str| call(m).prepaid.round() as u64;
    let swapped_own = tg("on_kelytra_swapped") - tg("on_kelytra_done") - 65 - 2 * 5;
    let deposited_own = tg("on_kelytra_deposited") - tg("on_kelytra_swapped") - 30 - 2 * 5;
    let registered_own = tg("on_kelytra_registered") - tg("on_kelytra_deposited") - 10 - 40 - 3 * 5;
    let rule = |w: f64| (2.0 * w).ceil() as u64;
    assert_eq!(
        registered_own,
        rule(reg),
        "GAS_CB_REGISTERED_OWN {registered_own} is not its rule's {} (2 x {reg:.3})",
        rule(reg)
    );
    assert_eq!(
        deposited_own,
        rule(dep),
        "GAS_CB_DEPOSITED_OWN {deposited_own} is not its rule's {} (2 x {dep:.3})",
        rule(dep)
    );
    assert_eq!(
        swapped_own,
        rule(swp),
        "GAS_CB_SWAPPED_OWN {swapped_own} is not its rule's {} (2 x {swp:.3})",
        rule(swp)
    );
    // kelytra.rs: setup = storage 10 + 2 x register 10 + GAS_CB_REGISTERED - GAS_CALLBACK, GAS_CB_REGISTERED = own +
    // near_deposit 10 + deposit 40 + GAS_CB_DEPOSITED + 3 actions, GAS_CB_DEPOSITED = own + swap 30 + GAS_CB_SWAPPED +
    // 2 actions, GAS_CB_SWAPPED = own + withdraw 65 + GAS_CB_DONE (GAS_CALLBACK) + 2 actions
    let cb = ceiling::entry_tgas("GAS_CALLBACK");
    let swapped = swapped_own + 65 + cb + 2 * 5;
    let deposited = deposited_own + 30 + swapped + 2 * 5;
    assert_eq!(
        ceiling::entry_tgas("KELYTRA_SETUP_TGAS"),
        10 + 2 * 10 + (registered_own + 10 + 40 + deposited + 3 * 5) - cb,
        "the gas file's KELYTRA_SETUP_TGAS is not built from these own terms"
    );
    Ok(())
}

/// W39 (C70-35): the settle's unwraps of the proceeds (`refund_unwrapped`: amount, ok).
fn unwrapped(r: &near_workspaces::result::ExecutionFinalResult) -> Vec<(u128, bool)> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["event"] == "refund_unwrapped")
        .map(|v| (u(&v["data"]["amount"]), v["data"]["ok"].as_bool() == Some(true)))
        .collect()
}

async fn liquid(e: &VEnv, id: &AccountId) -> Result<u128> {
    let a = e.worker.view_account(id).await?;
    Ok(a.balance.as_yoctonear() - u128::from(a.storage_usage) * STORAGE_PER_BYTE)
}

/// What a refused sell leaves as it was: the t0, the wNEAR, the fee recipient, the exchange registration.
async fn seller_state(e: &VEnv, k: &Kel, id: &AccountId) -> Result<(u128, u128, u128, bool)> {
    Ok((
        e.ft(&k.t0, id).await?,
        e.ft(e.wrap.id(), id).await?,
        e.near(e.fees.id()).await?,
        registered(e, &k.t0, id).await?,
    ))
}

/// W25 (card queue-contract, layout §11.1 "the landing term per external-call sequence", CTO 26 Nov 17:53Z): the
/// largest `v170_gas_fit` shape, a Kelytra setup sell with the fee hop: t0.storage_deposit, ex.register_balance x2 →
/// on_kelytra_registered → t0.ft_transfer_call(ex) → on_kelytra_deposited → ex.swap_curve → on_kelytra_swapped →
/// ex.withdraw → on_kelytra_done + hop (wrap.ft_balance_of → on_sell_fee → wrap.near_withdraw → on_sell_fee_final).
/// Run: the setup's plan KELYTRA_SETUP_TGAS 250 (W33; 238 before: run 342, need 370, attach 380) (kelytra.rs `plan`:
/// the calls + GAS_CB_REGISTERED - GAS_CALLBACK, the same for both sides) + its action + 2 extra planned calls
/// (lib.rs:1497-1499) + the callback 22 + 5 + GAS_FEE_HOP 62 = 354; need 382; the device attaches 392: gasBudget 292
/// (packages/trade/src/ops.ts:412-417 the setup plan + 2
/// actions, :447) + the hop 62 + executeMargin 38 (packages/trade/src/fee-hop.ts:48, client.ts:6571 `executeGasOf`).
/// The seller holds t0 it never traded at the exchange (a buyer's setup buy, then its owner's `owner_withdraw` of the
/// t0 to the seller, which registers it on t0) and a free NEAR between the prepaid at the attach and the fee on the
/// ~79 N proceeds (W33: the execute's gas refund lands before the settle, so the settle's `fee_fits` sees the free NEAR
/// back up to the prepaid; at the 0.39 N fee of a 40 N buy that fit and no hop ran): the gas prepay, the setup's
/// deposits and RESERVE fit, RESERVE + the fee does not, so the settle hops. One TGas below the need is E_GAS with nothing
/// moved; at the attach the sell lands, the fee paid from the proceeds. Rides it: the setup sell without the hop
/// (+ builder).
#[tokio::test]
async fn w25_kelytra_setup_sell_with_the_fee_hop() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let b = e.ta("w25kb", 100 * NEAR, (100 * NEAR, 200 * NEAR), vec![kel_dex()]).await?;
    ok(e.exec_tgas(
        &b,
        json!([trade_s(true, 80 * NEAR, 1, true)]),
        "kb",
        81 * NEAR,
        kel_setup_alone_attach(),
    )
    .await?)?;
    let held = e.ft(&k.t0, &b.id).await?;
    let t = e.ta("w25ks", 0, (5 * NEAR, 20 * NEAR), vec![kel_dex()]).await?;
    ok(b.owner
        .call(&b.id, "owner_withdraw")
        .args_json(json!({"token": k.t0, "amount": held.to_string(), "to": t.id}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    assert_eq!(e.ft(&k.t0, &t.id).await?, held, "the seller holds the t0");
    assert!(
        !registered(&e, e.wrap.id(), &t.id).await? && !registered(&e, &k.t0, &t.id).await?,
        "never traded at the exchange: the sell is a setup"
    );
    let q = quote(&e, false, held).await?;
    let min = u(&q["amount_out"]) * 99 / 100;
    let ops = json!([trade_s(false, held, min, true)]);
    let (act, cb) = (ceiling::entry_tgas("GAS_PER_ACTION"), ceiling::gas_callback());
    // W39 (C70-35): + the proceeds' unwrap (SELL_UNWRAP_TGAS 36, 31 before C70-42 B2; 354 / 382 / 392 before W39);
    // the fee hop 69 (62 before C70-42 B2)
    let run = ceiling::entry_tgas("KELYTRA_SETUP_TGAS")
        + 3 * act
        + cb
        + act
        + ceiling::entry_tgas("GAS_FEE_HOP")
        + ceiling::entry_tgas("SELL_UNWRAP_TGAS");
    let need = run + ceiling::gas_overhead();
    let attach = need + 10;
    assert_eq!((run, need, attach), (396, 422, 432), "run / need / attach at GAS_OVERHEAD 26");
    assert!(attach <= 500, "past the 300-500 band: {attach}");
    // the account buys its prepaid gas first, at GAS_ALLOWANCE's price (1e9 yocto a gas): the reserve check sees the
    // free NEAR less it and less the setup's deposits (t0 storage + 2 x KELYTRA_REGISTER 0.02 N, under 0.1 N). Both
    // fires must take the hop: RESERVE holds without the fee, not with it, also once the gas refund is back (the
    // settle's `fee_fits` on the free NEAR then, at most `free`)
    let prepay = |tgas: u64| u128::from(tgas) * NEAR / 1_000;
    assert!(prepay(attach) + NEAR / 10 < bps(min), "premise: the fee is past the prepaid and the deposits");
    let free = RESERVE + NEAR / 10 + (prepay(attach) + bps(min)) / 2;
    let l = liquid(&e, &t.id).await?;
    ok(t.owner
        .call(&t.id, "owner_withdraw")
        .args_json(json!({"token": null, "amount": (l - free).to_string(), "to": t.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let free = liquid(&e, &t.id).await?;
    assert!(free >= RESERVE + NEAR / 10 + prepay(attach), "premise: the reserve holds without the fee");
    assert!(
        free < RESERVE + bps(min),
        "premise: not with the fee, even with the refund back: the settle hops"
    );
    // the spend check_caps holds to max_in counts the sell's fee (lib.rs:1800-1801, :1809): the setup's deposits (under
    // 0.1 N) + the fee on min_out
    let max_in = NEAR / 10 + bps(min);
    let before = seller_state(&e, &k, &t.id).await?;
    fails_with(&e.exec_tgas(&t, ops.clone(), "ks-short", max_in, need - 1).await?, "E_GAS");
    assert_eq!(seller_state(&e, &k, &t.id).await?, before, "nothing moved below the need");
    let r = e.exec_tgas(&t, ops, "ks", max_in, attach).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert!(gas_or_own_failures(&r, &t.id).is_empty(), "{:?}", gas_or_own_failures(&r, &t.id));
    assert!(events(&r, "kelytra_held").is_empty(), "{:?}", r.logs());
    let calls = ceiling::calls_on(&e.worker, &r, &t.id, &t.id).await?;
    for m in [
        "on_kelytra_registered",
        "on_kelytra_deposited",
        "on_kelytra_swapped",
        "on_kelytra_done",
        "on_sell_fee",
        "on_sell_fee_final",
        "on_refund_unwrapped",
    ] {
        assert!(
            calls.iter().any(|c| c.method == m),
            "{m} never ran: {:?}",
            calls.iter().map(|c| &c.method).collect::<Vec<_>>()
        );
    }
    assert_eq!(e.ft(&k.t0, &t.id).await?, 0, "the t0 sold");
    assert_eq!(e.near(e.fees.id()).await? - before.2, bps(min), "the fee, from the proceeds");
    // W39: the hop unwrapped the fee from the delivered wNEAR, the settle the rest: no wNEAR left
    let out = u(&q["amount_out"]);
    assert_eq!(unwrapped(&r), vec![(out - bps(min), true)], "{:?}", r.logs());
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, 0, "no wNEAR left from the sell");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!(
        "CROSSING w25 Kelytra setup sell + fee hop (device) | need {need} | attached {attach} TGas | burnt {burnt:.3} \
         TGas in all"
    );
    assert!(burnt < attach as f64, "burnt {burnt:.3} of {attach}");
    Ok(())
}

/// W37 (card queue-contract, layout §11.1, the 300-500 rule, CTO 25 Nov 11:56Z): a plain Kelytra sell (not a setup)
/// with the fee hop: t0.ft_transfer_call(ex) → on_kelytra_deposited → ex.swap_curve → on_kelytra_swapped →
/// ex.withdraw → on_kelytra_done + hop (wrap.ft_balance_of → on_sell_fee → wrap.near_withdraw → on_sell_fee_final:
/// Settle::Kelytra pays wNEAR, FeeHop::Wnear). Since W33 the plain sell declares 181 (kelytra.rs `plan`: the deposit
/// call + GAS_CB_DEPOSITED beyond the GAS_CALLBACK `run` attaches; apps/signer venues.ts KELYTRA_GAS, packages/trade
/// KELYTRA_PLAIN_GAS): run 181 + 5 + 22 + 5 + GAS_FEE_HOP 62 = 275 (no extra planned call: a plain sell plans one),
/// need 303, the device attaches 313 (fee-hop.ts:48: the budget + the hop + executeMargin 38). The seller did its own
/// setup buy (both exchange balances registered, the t0 held), then keeps a free NEAR between the gas prepay at the
/// attach + RESERVE and RESERVE + the 1% fee on the ~79 N proceeds (W33: the execute's gas refund lands before the
/// settle, so its `fee_fits` sees the free NEAR back up to the prepaid; each snapshot waits for the refunds). One TGas
/// below the need is E_GAS with nothing moved; at the attach the sell lands and the hop unwraps the fee from the wNEAR
/// proceeds. Its sequence is a strict subset of the W25 setup sell's; the + builder form (need 304) rides this attach.
#[tokio::test]
async fn w37_kelytra_plain_sell_with_the_fee_hop() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let t = e.ta("w37ks", 100 * NEAR, (100 * NEAR, 200 * NEAR), vec![kel_dex()]).await?;
    ok(e.exec_tgas(
        &t,
        json!([trade_s(true, 80 * NEAR, 1, true)]),
        "kb",
        81 * NEAR,
        kel_setup_alone_attach(),
    )
    .await?)?;
    let held = e.ft(&k.t0, &t.id).await?;
    assert!(held > 0, "the setup buy delivered t0");
    assert!(
        registered(&e, e.wrap.id(), &t.id).await? && registered(&e, &k.t0, &t.id).await?,
        "both exchange balances registered: the sell is plain"
    );
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, 0, "no wNEAR before the sell");
    // the plain sell's op gas as kelytra.rs `plan` builds it: GAS_DEPOSIT + GAS_CB_DEPOSITED - GAS_CALLBACK, where
    // GAS_CB_DEPOSITED = own + GAS_SWAP + GAS_CB_SWAPPED + 2 actions, GAS_CB_SWAPPED = own + GAS_WITHDRAW + GAS_CB_DONE
    // (= GAS_CALLBACK) + 2 actions; the wasm's own attachments are checked against it after the landing
    let src = include_str!("../../trading-account/src/venues/kelytra.rs");
    let kc = |name: &str| -> u64 {
        let at = format!("pub const {name}: u64 = ");
        let line =
            src.lines().find(|l| l.starts_with(&at)).unwrap_or_else(|| panic!("kelytra.rs: no {name}"));
        line[at.len()..].trim_end_matches(';').parse().unwrap_or_else(|_| panic!("kelytra.rs {name}: {line}"))
    };
    let (act, cb, hop) =
        (ceiling::entry_tgas("GAS_PER_ACTION"), ceiling::gas_callback(), ceiling::entry_tgas("GAS_FEE_HOP"));
    let op_gas = kc("GAS_DEPOSIT")
        + kc("GAS_CB_DEPOSITED_OWN")
        + kc("GAS_SWAP")
        + kc("GAS_CB_SWAPPED_OWN")
        + kc("GAS_WITHDRAW")
        + 4 * act;
    let q = quote(&e, false, held).await?;
    let min = u(&q["amount_out"]) * 99 / 100;
    let ops = json!([{"CurveSell": {"venue": EX, "market": "0", "amount": held.to_string(),
        "min_out": min.to_string(), "gas": (op_gas * TGAS).to_string(), "setup": false}}]);
    // `ceiling::exec_tgas` prices no CurveSell (its run_tgas panics on one): lib.rs `run` as W25's row counts it, the
    // op's gas + its action (no extra planned call) + the swap's callback + its action + the hop + (W39, C70-35) the
    // proceeds' unwrap (275 / 303 / 313 before; C70-42 B2: unwrap 31 -> 36 and the hop 62 -> 69, 306 / 334 / 344 before)
    let unwrap = ceiling::entry_tgas("SELL_UNWRAP_TGAS");
    let run = op_gas + act + cb + act + hop + unwrap;
    let need = run + ceiling::gas_overhead();
    let attach = need + 10;
    assert_eq!(
        (op_gas, run, need, attach),
        (181, 320, 346, 356),
        "op / run / need / attach at GAS_OVERHEAD 26"
    );
    assert!(attach <= 500, "past the 300-500 band: {attach}");
    // the device buys its prepaid gas first (0.001 N a TGas): the reserve check sees the free NEAR less it (a plain
    // sell has no side deposits). Both fires must take the hop: RESERVE holds without the fee, not with it, also once
    // the gas refund is back (the settle's `fee_fits` on at most `free`)
    let prepay = |tgas: u64| u128::from(tgas) * NEAR / 1_000;
    assert!(prepay(attach) < bps(min), "premise: the fee is past the prepaid");
    e.worker.fast_forward(5).await?;
    let free = RESERVE + (prepay(attach) + bps(min)) / 2;
    let l = liquid(&e, &t.id).await?;
    ok(t.owner
        .call(&t.id, "owner_withdraw")
        .args_json(json!({"token": null, "amount": (l - free).to_string(), "to": t.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    e.worker.fast_forward(5).await?;
    let free = liquid(&e, &t.id).await?;
    assert!(free > RESERVE + prepay(attach), "premise: the reserve holds without the fee");
    assert!(
        free < RESERVE + bps(min),
        "premise: not with the fee, even with the refund back: the settle hops"
    );
    // check_caps holds the spend to max_in: a sell's spend is its fee on min_out (lib.rs:1800-1801, :1809)
    let max_in = bps(min);
    let before = seller_state(&e, &k, &t.id).await?;
    fails_with(&e.exec_tgas(&t, ops.clone(), "w37-short", max_in, need - 1).await?, "E_GAS");
    e.worker.fast_forward(5).await?;
    assert_eq!(seller_state(&e, &k, &t.id).await?, before, "nothing moved below the need");
    assert!(liquid(&e, &t.id).await? + NEAR / 50 > free, "only gas left below the need");
    let r = e.exec_tgas(&t, ops, "w37", max_in, attach).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert!(gas_or_own_failures(&r, &t.id).is_empty(), "{:?}", gas_or_own_failures(&r, &t.id));
    assert!(events(&r, "kelytra_held").is_empty(), "{:?}", r.logs());
    assert!(events(&r, "fee_skipped").is_empty(), "the fee was paid: {:?}", r.logs());
    let calls = ceiling::calls_on(&e.worker, &r, &t.id, &t.id).await?;
    let names = calls.iter().map(|c| c.method.as_str()).collect::<Vec<_>>();
    for m in [
        "on_kelytra_deposited",
        "on_kelytra_swapped",
        "on_kelytra_done",
        "on_sell_fee",
        "on_sell_fee_final",
        "on_refund_unwrapped",
    ] {
        assert!(names.contains(&m), "{m} never ran: {names:?}");
    }
    assert!(!names.contains(&"on_kelytra_registered"), "a plain sell runs no setup: {names:?}");
    // the op's gas is what the wasm attaches: t0.ft_transfer_call + on_kelytra_deposited (GAS_CB_DEPOSITED + the hop +
    // the unwrap) less the GAS_CALLBACK `run` budgets apart, the hop and the unwrap
    let tg = |cs: &[ceiling::Call], m: &str| -> u64 {
        cs.iter().find(|c| c.method == m).unwrap_or_else(|| panic!("{m} never ran: {cs:?}")).prepaid.round()
            as u64
    };
    let dep = tg(&ceiling::calls_on(&e.worker, &r, &t.id, &k.t0).await?, "ft_transfer_call");
    let first_cb = tg(&calls, "on_kelytra_deposited");
    assert_eq!(
        dep + first_cb - cb - hop - unwrap,
        op_gas,
        "the plain sell's op gas, as the wasm attaches it"
    );
    e.worker.fast_forward(5).await?;
    assert_eq!(e.ft(&k.t0, &t.id).await?, 0, "the t0 sold");
    assert_eq!(u(&VEnv::settled(&r).expect("settled")["fee"]), bps(min), "{:?}", r.logs());
    assert_eq!(e.near(e.fees.id()).await? - before.2, bps(min), "the fee, from the proceeds");
    // W39 (C70-35): the hop unwrapped the fee from the delivered wNEAR, the settle the rest
    assert_eq!(unwrapped(&r), vec![(u(&q["amount_out"]) - bps(min), true)], "{:?}", r.logs());
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, 0, "no wNEAR left from the sell");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!(
        "CROSSING w37 Kelytra plain sell + fee hop (device) | need {need} | attached {attach} TGas | burnt {burnt:.3} \
         TGas in all"
    );
    assert!(burnt < attach as f64, "burnt {burnt:.3} of {attach}");
    Ok(())
}

/// Slippage on a fresh account's setup buy: the deposit is withdrawn back in the same execute
/// (as wNEAR); no fee, trade spend returned, nothing left inside.
#[tokio::test]
async fn kelytra_slippage_refunds() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let t = e.ta("kta", 20 * NEAR, (5 * NEAR, 20 * NEAR), vec![kel_dex()]).await?;
    let fees0 = e.near(e.fees.id()).await?;
    let day0 = e.day_spent(&t).await?;
    let q = quote(&e, true, NEAR).await?;
    let r = e
        .exec_tgas(
            &t,
            json!([trade_s(true, NEAR, u(&q["amount_out"]) * 2, true)]),
            "kslip",
            2 * NEAR,
            kel_setup_alone_attach(),
        )
        .await?;
    assert!(r.is_success());
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, NEAR, "the NEAR is back (wrapped)");
    assert_eq!(bal(&e, &k, e.wrap.id(), &t.id).await?, 0, "nothing stranded inside");
    assert_eq!(e.ft(&k.t0, &t.id).await?, 0);
    assert_eq!(e.near(e.fees.id()).await?, fees0, "no fee");
    assert_eq!(u(&VEnv::settled(&r).expect("settled")["used"]), 0);
    // only the registrations + storage and gas stay counted, not the trade input + max fee
    let day1 = e.day_spent(&t).await?;
    assert!(day1 - day0 < NEAR / 10, "spend returned: {day0} -> {day1}");
    Ok(())
}

/// Unregistered and no setup: the exchange refunds the deposit (used 0) -> clean failed swap
/// (the NEAR stays wrapped). A setup buy then works.
#[tokio::test]
async fn kelytra_unregistered_then_setup() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let t = e.ta("kta", 20 * NEAR, (5 * NEAR, 20 * NEAR), vec![kel_dex()]).await?;
    let fees0 = e.near(e.fees.id()).await?;
    let q = quote(&e, true, NEAR / 2).await?;
    let min_out = u(&q["amount_out"]) * 99 / 100;
    let r = e.exec(&t, json!([trade(true, NEAR / 2, min_out)]), "kun", NEAR).await?;
    assert!(r.is_success());
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, NEAR / 2, "deposit refunded (wrapped)");
    assert_eq!(e.near(e.fees.id()).await?, fees0, "no fee");
    assert_eq!(u(&VEnv::settled(&r).expect("settled")["used"]), 0);
    let q = quote(&e, true, NEAR / 2).await?;
    ok(e.exec_tgas(
        &t,
        json!([trade_s(true, NEAR / 2, u(&q["amount_out"]) * 99 / 100, true)]),
        "kreg",
        NEAR,
        kel_setup_alone_attach(),
    )
    .await?)?;
    assert_eq!(e.ft(&k.t0, &t.id).await?, u(&q["amount_out"]));
    assert_eq!(e.near(e.fees.id()).await? - fees0, bps(NEAR / 2));
    Ok(())
}

/// Output undelivered (exchange balances registered, but no storage on the launch token): the
/// swap happened, the output stays in this account's internal balance (kelytra_held), the fee on
/// the NEAR input is charged; CurveClaim KelytraWithdraw (after StorageDeposit) recovers it.
#[tokio::test]
async fn kelytra_output_held_then_claimed() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let t = e.ta("kta", 20 * NEAR, (5 * NEAR, 20 * NEAR), vec![kel_dex()]).await?;
    let st = t0_storage(&e, &k).await?;
    let fees0 = e.near(e.fees.id()).await?;
    let q = quote(&e, true, NEAR).await?;
    let ops =
        json!([register(e.wrap.id()), register(&k.t0), trade(true, NEAR, u(&q["amount_out"]) * 99 / 100)]);
    let r = e.exec(&t, ops, "kheld", 2 * NEAR).await?;
    assert!(r.is_success());
    let h = events(&r, "kelytra_held");
    assert_eq!(h.len(), 1, "{:?}", r.logs());
    assert_eq!(h[0]["reason"], "output_undelivered");
    let inside = bal(&e, &k, &k.t0, &t.id).await?;
    assert_eq!(inside, u(&q["amount_out"]));
    assert_eq!(e.near(e.fees.id()).await? - fees0, bps(NEAR));
    let ops = json!([{"StorageDeposit": {"token": k.t0, "amount": st.to_string()}},
        {"CurveClaim": {"venue": EX, "action": "KelytraWithdraw", "token": k.t0, "amount": inside.to_string()}}]);
    ok(e.exec(&t, ops, "kclaim", NEAR).await?)?;
    assert_eq!(e.ft(&k.t0, &t.id).await?, inside);
    assert_eq!(bal(&e, &k, &k.t0, &t.id).await?, 0);
    Ok(())
}

/// Negative: wrong venue (a Kelytra-shaped id not allowlisted), quote token, bad market, zero
/// min_out, recipient-free by construction.
#[tokio::test]
async fn kelytra_negative() -> Result<()> {
    let e = venv().await?;
    let t = e.ta("kta", 5 * NEAR, (2 * NEAR, 4 * NEAR), vec![kel_dex()]).await?;
    let bad = |v: Value| json!([{"CurveBuy": v}]);
    let base = json!({"venue": EX, "market": "0", "amount": NEAR.to_string(), "min_out": "1", "gas": (200 * TGAS).to_string()});
    let cases: Vec<(Value, &str)> = vec![
        (
            {
                let mut b = base.clone();
                b["venue"] = json!("exchange2.kelytradevs.near");
                b
            },
            "E_BAD_DEX",
        ),
        (
            {
                let mut b = base.clone();
                b["quote"] = json!("token.rhealab.near");
                b
            },
            "E_CURVE_QUOTE",
        ),
        (
            {
                let mut b = base.clone();
                b["market"] = json!("00");
                b
            },
            "E_CURVE_MARKET",
        ),
        (
            {
                let mut b = base.clone();
                b["market"] = json!(null);
                b
            },
            "E_CURVE_MARKET",
        ),
        (
            {
                let mut b = base.clone();
                b["min_out"] = json!("0");
                b
            },
            "E_BAD_OP",
        ),
        (
            {
                let mut b = base.clone();
                b["gas"] = json!((100 * TGAS).to_string());
                b
            },
            "E_GAS",
        ),
    ];
    // setup under-declares its larger budget
    let mut cases = cases;
    let mut b = base.clone();
    b["setup"] = json!(true);
    cases.push((b, "E_GAS"));
    for (i, (v, code)) in cases.into_iter().enumerate() {
        let r = e.exec(&t, bad(v), &format!("n{i}"), 2 * NEAR).await?;
        if std::env::var("KEL_DEBUG").is_ok() {
            let s = format!("{:?}", r.clone().into_result().err());
            println!("case {i}: {}", s.find("panicked").map_or("?".into(), |p| s[p..p + 60].to_string()));
        }
        fails_with(&r, code);
    }
    // an unknown field (e.g. a recipient) is refused by the op's deny_unknown_fields
    let mut b = base.clone();
    b["receiver_id"] = json!("thief.near");
    let r = e.exec(&t, bad(b), "nr", NEAR).await?;
    assert!(r.is_failure());
    Ok(())
}

#[tokio::test]
#[ignore = "probe: register_balance twice + get_balance of registered-empty"]
async fn kelytra_probe_register() -> Result<()> {
    let e = venv().await?;
    let k = kelytra(&e).await?;
    let u = sub(&e.root, "trader", 50 * NEAR).await?;
    let v: Value = e
        .worker
        .view(k.ex.id(), "get_balance")
        .args_json(json!({"account_id": u.id(), "token_id": e.wrap.id()}))
        .await?
        .json()?;
    println!("unregistered view: {v}");
    for i in 0..2 {
        let r = u
            .call(k.ex.id(), "register_balance")
            .args_json(json!({"token_id": e.wrap.id(), "account_id": u.id()}))
            .deposit(NearToken::from_yoctonear(NEAR / 50))
            .gas(Gas::from_tgas(10))
            .transact()
            .await?;
        let s = format!("{:?}", r.receipt_failures());
        println!(
            "register #{i}: ok={} ret={:?} near={} fail={}",
            r.is_success(),
            r.clone().json::<Value>().ok(),
            e.near(u.id()).await?,
            s.find("panicked").map_or(String::new(), |p| s[p..p + 80].to_string())
        );
        let v: Value = e
            .worker
            .view(k.ex.id(), "get_balance")
            .args_json(json!({"account_id": u.id(), "token_id": e.wrap.id()}))
            .await?
            .json()?;
        println!("  view: {v}");
    }
    Ok(())
}

// ---------------- WP0 outcome table: Kelytra relayer setup fire (queue-contract, review m4) ----------------

/// (receiver, method) of every function call the account sent in tx `r` (EXPERIMENTAL_tx_status).
async fn sent_calls(
    e: &VEnv,
    r: &near_workspaces::result::ExecutionFinalResult,
    ta: &AccountId,
) -> Result<Vec<(String, String)>> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_tx_status",
        "params": {"tx_hash": r.outcome().transaction_hash.to_string(), "sender_account_id": ta, "wait_until": "FINAL"}});
    let v: Value = reqwest::Client::new().post(e.worker.rpc_addr()).json(&body).send().await?.json().await?;
    let mut out = vec![];
    for rc in v["result"]["receipts"].as_array().cloned().unwrap_or_default() {
        if rc["predecessor_id"] != json!(ta) {
            continue;
        }
        for a in rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default() {
            if let Some(m) = a["FunctionCall"]["method_name"].as_str() {
                out.push((rc["receiver_id"].as_str().unwrap_or("").to_string(), m.to_string()));
            }
        }
    }
    Ok(out)
}

/// Review m4 (MS6), red at 08cb2d148, on the exchange code mainnet runs now: a Kelytra setup sends
/// three side deposits (storage on the launch token, two `register_balance` at the exchange), counted
/// per deposit, all or none. At the default `side_deposits_per_target` (2) the first relayer fire
/// takes all three (side: t0 1, exchange 2); every later fire trades without setup (no storage, no
/// registration sent, the launch token's room unused) and logs one `side_deposit_skipped`, for the
/// exchange. Each fire's swap is refused (min_out past the supply), so the order reopens.
/// C70-85: every relayer fire also carries the launch token's required StorageDeposit (sent each time, never
/// counted, never skipped), so the token gets one storage call more per fire than the setup's.
/// 08cb2d148 counted the exchange once per fire: fire 2 took the setup again (two more registrations).
#[tokio::test]
async fn wp0_kelytra_relayer_setup_at_the_default_limit() -> Result<()> {
    let e = venv().await?;
    let k = kelytra_at(&e, None).await?;
    let t = e.ta("kr1", 20 * NEAR, (5 * NEAR, 50 * NEAR), vec![kel_dex()]).await?;
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    ok(t.owner
        .call(&t.id, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(t.id.clone(), sk, &e.worker);
    let a = NEAR / 2;
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let id: u64 = okr(t
        .device
        .call(&t.id, "place_order")
        .args_json(
            json!({"token_in": e.wrap.id(), "token_out": k.t0, "amount_in": a.to_string(), "min_out": "1",
            "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [EX]}),
        )
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?
    .json::<String>()?
    .parse()?;
    let impossible = 10u128.pow(30);
    for i in 0..3 {
        let r = auto
            .call(&t.id, "execute_order")
            .args_json(json!({"order_id": id.to_string(), "ops": [{"StorageDeposit": {"token": k.t0, "amount": STORAGE.to_string()}}, trade_s(true, a, impossible, true)], "revision": "0"}))
            .gas(Gas::from_tgas(kel_setup_attach()))
            .transact()
            .await?;
        assert!(r.is_success(), "fire {i}: {:?}", r.failures());
        // W12: at the executor's attach (316 since the own terms 9) no receipt runs out of gas
        let f = gas_or_own_failures(&r, &t.id);
        assert!(f.is_empty(), "fire {i} at {} TGas: {f:?}", kel_setup_attach());
        println!(
            "W12 relayer setup fire {i}: attach {} TGas, burnt {:.3}",
            kel_setup_attach(),
            r.total_gas_burnt.as_gas() as f64 / 1e12
        );
        let calls = sent_calls(&e, &r, &t.id).await?;
        let n = |rcv: &str, m: &str| calls.iter().filter(|(x, y)| x == rcv && y == m).count();
        let (regs, st) = (n(EX, "register_balance"), n(k.t0.as_str(), "storage_deposit"));
        let skipped = events(&r, "side_deposit_skipped");
        let side: Value =
            e.worker.view(&t.id, "get_fire_state").args_json(json!({"id": id.to_string()})).await?.json()?;
        println!(
            "fire {i}: register_balance {regs}, t0 storage {st}, skipped {skipped:?}, side {}",
            side["side"]
        );
        assert!(events(&r, "order_reopened").len() == 1, "fire {i}: {:?}", r.logs());
        assert_eq!(side["side"], json!([[k.t0, 2], [EX, 2]]), "fire {i}");
        if i == 0 {
            assert_eq!((regs, st), (2, 2), "fire 1 takes the whole setup (+ the required deposit)");
            assert!(skipped.is_empty());
        } else {
            assert_eq!((regs, st), (0, 0), "fire {}: positive STORAGE skipped once 2/2 exhausted", i + 1);
            assert_eq!(
                skipped,
                vec![
                    json!({"order_id": id.to_string(), "target": k.t0}),
                    json!({"order_id": id.to_string(), "target": k.t0}),
                    json!({"order_id": id.to_string(), "target": EX})
                ],
                "fire {}",
                i + 1
            );
        }
    }
    // the registrations fire 1 made stand: a zero-amount required deposit passes non-blockingly and fills
    let r = auto
        .call(&t.id, "execute_order")
        .args_json(json!({"order_id": id.to_string(), "ops": [{"StorageDeposit": {"token": k.t0, "amount": "0"}}, trade_s(true, a, 1, true)], "revision": "0"}))
        .gas(Gas::from_tgas(kel_setup_attach()))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert!(r.failures().is_empty(), "fill at {} TGas: {:?}", kel_setup_attach(), r.failures());
    println!("fill: settled {:?} logs {:?}", VEnv::settled(&r), r.logs());
    assert_eq!(events(&r, "order_filled").len(), 1, "{:?}", r.logs());
    assert!(e.ft(&k.t0, &t.id).await? > 0, "t0 delivered");
    assert!(events(&r, "kelytra_held").is_empty());
    Ok(())
}

/// Review m4 on a caller in 1.6.0 state (red at 08cb2d148): an account made by the published 1.6.0
/// code with a Kelytra buy order stored under 1.6.0 (no fire record) hops to the build under test;
/// its first relayer setup fire takes all three side deposits, the second trades without setup and
/// logs one `side_deposit_skipped` for the exchange.
#[tokio::test]
async fn wp0_kelytra_relayer_setup_on_a_1_6_0_account() -> Result<()> {
    let e = venv().await?;
    let k = kelytra_at(&e, None).await?;
    let t = e
        .ta_with("kr2", 20 * NEAR, (5 * NEAR, 50 * NEAR), vec![kel_dex()], &out("trading_account_v1_6_0"))
        .await?;
    let v: Value = e.worker.view(&t.id, "get_config").await?.json()?;
    assert_eq!(v["version"], "1.6.0");
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    ok(t.owner
        .call(&t.id, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let a = NEAR / 2;
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let id: u64 = okr(t
        .device
        .call(&t.id, "place_order")
        .args_json(
            json!({"token_in": e.wrap.id(), "token_out": k.t0, "amount_in": a.to_string(), "min_out": "1",
            "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [EX]}),
        )
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?
    .json::<String>()?
    .parse()?;
    let dep =
        sub(&e.root, "gdeploy2", 300 * NEAR).await?.deploy(&out("global_deployer")).await?.into_result()?;
    let hash = publish_global(&dep, &account_wasm()).await?;
    ok(t.owner
        .call(&t.id, "owner_upgrade")
        .args_json(json!({"code_hash": hash}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    let v: Value = e.worker.view(&t.id, "get_config").await?.json()?;
    assert_eq!(v["version"], "1.7.0");
    let auto = Account::from_secret_key(t.id.clone(), sk, &e.worker);
    for i in 0..2 {
        let r = auto
            .call(&t.id, "execute_order")
            .args_json(json!({"order_id": id.to_string(), "ops": [{"StorageDeposit": {"token": k.t0, "amount": STORAGE.to_string()}}, trade_s(true, a, 10u128.pow(30), true)], "revision": "0"}))
            .gas(Gas::from_tgas(kel_setup_attach()))
            .transact()
            .await?;
        assert!(r.is_success(), "fire {i}: {:?}", r.failures());
        let f = gas_or_own_failures(&r, &t.id);
        assert!(f.is_empty(), "fire {i} at {} TGas: {f:?}", kel_setup_attach());
        let calls = sent_calls(&e, &r, &t.id).await?;
        let regs = calls.iter().filter(|(x, y)| x == EX && y == "register_balance").count();
        let skipped = events(&r, "side_deposit_skipped");
        println!("fire {i}: register_balance {regs}, skipped {skipped:?}");
        assert_eq!(events(&r, "order_reopened").len(), 1, "fire {i}: {:?}", r.logs());
        assert_eq!(regs, if i == 0 { 2 } else { 0 }, "fire {i}");
        assert_eq!(skipped.len(), if i == 0 { 0 } else { 3 }, "fire {i}");
        let side: Value =
            e.worker.view(&t.id, "get_fire_state").args_json(json!({"id": id.to_string()})).await?.json()?;
        assert_eq!(side["side"], json!([[k.t0, 2], [EX, 2]]), "fire {i}");
    }
    Ok(())
}
