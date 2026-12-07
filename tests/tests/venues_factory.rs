//! v1.6 factory-held curves (Nearrr, dragonpad, Vista launch + DEX, Nira, meme.cooking) through the
//! trading account on the REAL mainnet wasm.
//!
//! Pad state: `import_mainnet` (the factory's and one token's mainnet view_state, code pinned by
//! hash) wherever the public RPC serves the state (nearrr-fun.near, dragonpad.near,
//! launch/dex.vistadev.near and their tokens). Accounts the pads pay natively (treasury, creator)
//! are created empty so the payouts land. gra-fun.near, curve10.latedata9580.near (Nira) and
//! meme-cooking.near answer TOO_LARGE_CONTRACT_STATE on every public RPC: see the per-pad notes.
mod venues_common;
use anyhow::Result;
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::NearToken;
use near_workspaces::AccountId;
use serde_json::{json, Value};
use venues_common::*;

const G: u64 = 150 * TGAS;
/// A Nearrr buy's op gas: what the chain declares (V16-02 balance reads included; 1.7.0 WP5 5e review m1:
/// on_nearrr_before keeps 12 TGas of its own, 8 before, so 1.6.0 declared 216; W12: on_nearrr_tax's own 8 -> 9, 221;
/// CTO 25 Nov 13:38Z, both at max inputs: 18 and 17, `NEARRR_BUY_TGAS_170` 235). Beside a deposit it is past 300
/// (10 + 5 + 235 + 5 + 22 + 5 + GAS_OVERHEAD 19 = 301): those executes attach the clients' `ceiling::fire_tgas`.
const NEARRR_OP_GAS: u64 = NEARRR_BUY_TGAS_170 * TGAS;

async fn create(e: &VEnv, id: &str) -> Result<()> {
    let aid: AccountId = id.parse()?;
    if e.worker.view_account(&aid).await.is_ok() {
        return Ok(());
    }
    e.worker
        .patch(&aid)
        .account(near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(1)))
        .transact()
        .await?;
    Ok(())
}

fn errs(r: &ExecutionFinalResult) -> String {
    let s = format!("{:?} {:?}", r.clone().into_result().err(), r.receipt_failures());
    s.split("ExecutionError(")
        .skip(1)
        .map(|p| p.chars().take(200).collect::<String>())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn u(v: &Value) -> u128 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0)
}

/// The account's per-token lock (`get_q_lock`): null when free, [holder, expiry] when held.
async fn q_lock(e: &VEnv, t: &Ta, token: &str) -> Result<Value> {
    Ok(e.worker.view(&t.id, "get_q_lock").args_json(json!({"q": token})).await?.json()?)
}

fn curve_g(side: &str, f: &str, token: &str, amount: u128, min_out: u128, g: u64) -> Value {
    json!({side: {"venue": f, "market": token, "amount": amount.to_string(), "min_out": min_out.to_string(),
        "gas": g.to_string()}})
}

/// The shared payable-buy / ft-sell scenario of a NEAR-quoted factory curve. `quote_buy(a)` and
/// `quote_sell(s)` are the pad's own expected outputs (views or reserve math).
struct Pad<'a> {
    f: &'a str,
    fhash: &'a str,
    kind: Value,
    token: &'a str,
    thash: Option<&'a str>,
    payees: &'a [&'a str],
    /// storage registration op before the buy (the pad checks it / pays to an unregistered id)
    register: Option<u128>,
    a: u128,
    gas: u64,
    /// happy-buy min_out as bps of the pad's quote; the slippage buy uses `slip_bps`
    min_bps: u128,
    slip_bps: u128,
    /// the pad's own sell msg (key = its outer variant), as a raw FtTransferCall would carry it
    raw_sell: (Value, &'a str),
    /// Settle::NearInFull (the pad never refunds part of a successful buy): exact fee
    full: bool,
    /// slippage = a failed receipt (vs Nearrr's refund Transfer in a successful one)
    panics_on_slippage: bool,
}

async fn near_pad<Q, S, QF, SF>(p: Pad<'_>, quote_buy: QF, quote_sell: SF) -> Result<String>
where
    QF: Fn(VEnvRef, u128) -> Q,
    Q: std::future::Future<Output = Result<u128>>,
    SF: Fn(VEnvRef, u128) -> S,
    S: std::future::Future<Output = Result<u128>>,
{
    let e = std::sync::Arc::new(venv().await?);
    let _fac = import_mainnet(&e.worker, p.f, Some(p.fhash)).await?;
    let tok = import_mainnet(&e.worker, p.token, p.thash).await?;
    for x in p.payees {
        create(&e, x).await?;
    }
    let t = e.ta("u", 30 * NEAR, (10 * NEAR, 50 * NEAR), vec![json!({"id": p.f, "kind": p.kind})]).await?;
    let (f, token, a, g) = (p.f, p.token, p.a, p.gas);
    let curve = |side: &str, f: &str, token: &str, amount: u128, min_out: u128| {
        curve_g(side, f, token, amount, min_out, g)
    };
    let tid = tok.id().clone();
    let mut log = String::new();

    // slippage buy: nothing moves, no fee, spend back
    let q = quote_buy(e.clone(), a).await?;
    let fees0 = e.near(e.fees.id()).await?;
    let spent0 = e.day_spent(&t).await?;
    let mut ops = vec![];
    if let Some(sd) = p.register {
        ops.push(json!({"StorageDeposit": {"token": token, "amount": sd.to_string()}}));
    }
    // the registered pad (Nearrr) is past 300 on 1.7.0 beside its deposit: the clients' attach; the others keep 300
    let registered = p.register.is_some();
    let tgas = |ops: &Value| if registered { ceiling::fire_tgas(ops, false) } else { 300 };
    let mut slip = ops.clone();
    slip.push(curve("CurveBuy", f, token, a, q * p.slip_bps / 10_000));
    let n_before = e.near(&t.id).await?;
    let r = e.exec_tgas(&t, json!(slip), "slip", a + NEAR, tgas(&json!(slip))).await?;
    let n_after = e.near(&t.id).await?;
    let pad_ret: Vec<String> = r
        .receipt_outcomes()
        .iter()
        .filter(|o| o.executor_id.as_str() == f)
        .map(|o| format!("{:?}", o.clone().into_result()).chars().take(80).collect())
        .collect();
    log += &format!(
        "slippage buy: ok={} settled={:?} ta_native_delta={} pad_results={pad_ret:?} {}\n",
        r.is_success(),
        VEnv::settled(&r),
        n_after as i128 - n_before as i128,
        errs(&r)
    );
    let st = VEnv::settled(&r).expect("settled");
    // a pad that panics on slippage: failed receipt -> used 0, spend back. Nearrr REFUNDS by
    // Transfer inside a successful receipt: R2-05 proves it by the output token, which the buy
    // held locked from run to its settle (no token received) -> used 0, fee 0, spend back too.
    // A NEAR delta is never read (V16-02).
    assert_eq!((st["used"].as_str(), st["fee"].as_str()), (Some("0"), Some("0")), "{log}");
    // the trade input and its fee come back; per-kind storage extras / registrations stay counted
    assert!(e.day_spent(&t).await? <= spent0 + NEAR / 50, "spend returned\n{log}");
    if !p.panics_on_slippage {
        assert!(r.logs().iter().any(|l| l.contains("nearrr_refunded")), "{log}");
    }
    assert!(q_lock(&e, &t, token).await?.is_null(), "lock released after a refund");
    assert!(n_after + NEAR / 20 >= n_before, "the NEAR came back (minus gas)");
    assert_eq!(e.near(e.fees.id()).await?, fees0);
    assert_eq!(e.ft(&tid, &t.id).await.unwrap_or(0), 0);

    // happy buy
    let q = quote_buy(e.clone(), a).await?;
    let min_buy = q * p.min_bps / 10_000;
    ops.push(curve("CurveBuy", f, token, a, min_buy));
    let r = e.exec_tgas(&t, json!(ops), "buy1", a + NEAR, tgas(&json!(ops))).await?;
    let got = e.ft(&tid, &t.id).await?;
    let fee_paid = e.near(e.fees.id()).await? - fees0;
    log += &format!(
        "buy {a}: ok={} out={got} quote={q} fee={fee_paid} settled={:?} gas={:.1}T {}\n",
        r.is_success(),
        VEnv::settled(&r),
        r.total_gas_burnt.as_gas() as f64 / 1e12,
        errs(&r)
    );
    assert!(r.is_success() && got >= min_buy, "buy delivered {got} >= {min_buy}\n{log}");
    assert!(q_lock(&e, &t, token).await?.is_null(), "lock released after a fill");
    // NearIn: fee = 1% x (amount - measured refund). FINDING (fee exactness NOT met): the measured
    // liquid delta also sees the gas refunds of EVERY receipt of the tx (they go to the signer =
    // the account: dragonpad's chain returned ~0.29 N in the sandbox) and registration refunds, so
    // the fee is UNDER-charged by 1% x those refunds (user-favorable, bounded by the prepaid gas).
    // Asserted as the bound [1% x (a - 0.35 N), 1% x a]; the exact figure is logged.
    let transfers: Vec<String> = r
        .receipt_outcomes()
        .iter()
        .map(|o| {
            format!(
                "{}:{:.4}T:{}",
                o.executor_id,
                o.gas_burnt.as_gas() as f64 / 1e12,
                o.logs.join(";").chars().take(160).collect::<String>()
            )
        })
        .collect();
    if p.full {
        assert_eq!(fee_paid, fee_of(a), "NearInFull: the whole 1% on a successful buy\n{log}");
    }
    assert!(
        fee_paid <= fee_of(a) && fee_paid + fee_of(35 * NEAR / 100) >= fee_of(a),
        "fee {fee_paid} vs {}\n{log}\n{transfers:#?}",
        fee_of(a)
    );
    let _ = spent0;

    // sells: slippage (tokens back, no fee), then happy (native payout, fee = 1% x min_out)
    let s = got / 2;
    let qs = quote_sell(e.clone(), s).await?;
    let fees1 = e.near(e.fees.id()).await?;
    let r = e.exec(&t, json!([curve("CurveSell", f, token, s, qs * 3)]), "sslip", NEAR).await?;
    log += &format!("slippage sell: ok={} settled={:?}\n", r.is_success(), VEnv::settled(&r));
    assert_eq!(e.ft(&tid, &t.id).await?, got, "tokens back");
    assert_eq!(e.near(e.fees.id()).await?, fees1);
    let n0 = e.near(&t.id).await?;
    let min = qs * 97 / 100;
    let r = e.exec(&t, json!([curve("CurveSell", f, token, s, min)]), "sell1", NEAR).await?;
    let n1 = e.near(&t.id).await?;
    let fee_s = e.near(e.fees.id()).await? - fees1;
    log += &format!(
        "sell {s}: ok={} native_delta={} quote={qs} fee={fee_s} settled={:?} gas={:.1}T {}\n",
        r.is_success(),
        n1 as i128 - n0 as i128,
        VEnv::settled(&r),
        r.total_gas_burnt.as_gas() as f64 / 1e12,
        errs(&r)
    );
    assert!(r.is_success() && e.ft(&tid, &t.id).await? == got - s, "sold\n{log}");
    assert!(n1 + NEAR / 20 >= n0 + min, "payout arrived (minus gas)");
    // ft_transfer_call sell rule: 1% x min_out, pro rata on what the token's resolve reports used
    // (a Nearrr `Tax` token reports 98%: its 2% transfer tax is not "used" by the factory)
    let used = u(&VEnv::settled(&r).unwrap()["used"]);
    let expect = (fee_of(min) as f64 * (used as f64 / s as f64)) as u128;
    assert!(
        fee_s.abs_diff(expect) <= expect / 1_000_000_000,
        "sell fee {fee_s} = 1% x min_out x used/amount {expect}\n{log}"
    );

    // negatives
    fails_with(&e.exec(&t, json!([curve("CurveBuy", f, token, a, 0)]), "n1", a + NEAR).await?, "E_BAD_OP");
    fails_with(
        &e.exec(&t, json!([curve("CurveBuy", "not-allowlisted.near", token, a, 1)]), "n2", a + NEAR).await?,
        "E_BAD_DEX",
    );
    fails_with(
        &e.exec(&t, json!([curve("CurveBuy", f, "x.other.near", a, 1)]), "n3", a + NEAR).await?,
        "E_CURVE_MARKET",
    );
    let mut q = curve("CurveBuy", f, token, a, 1);
    q["CurveBuy"]["quote"] = json!("usdc.near");
    fails_with(&e.exec(&t, json!([q]), "n4", a + NEAR).await?, "E_CURVE_QUOTE");
    let mut rcp = curve("CurveBuy", f, token, a, 1);
    rcp["CurveBuy"]["recipient"] = json!("thief.near");
    let r = e.exec(&t, json!([rcp]), "n5", a + NEAR).await?;
    assert!(
        r.is_failure() && format!("{:?}", r.clone().into_result().err()).contains("unknown field"),
        "recipient field refused"
    );

    // v1.7 (WP1, A-01 / UNR-C-01): a raw FtTransferCall reaches no curve venue, from any key: the
    // pad's own good sell shape and the shapes with extras are all E_RAW_TRANSFER (the typed
    // CurveSell above is the only way in), and no token moves
    let (good, key) = p.raw_sell;
    let held = e.ft(&tid, &t.id).await?;
    let raw = json!([{"FtTransferCall": {"token": token, "receiver_id": f, "amount": (s / 10).to_string(),
        "msg": good.to_string(), "gas": g.to_string()}}]);
    let r = e.exec(&t, raw, "raw1", NEAR).await?;
    log += &format!("raw FtTransferCall sell: ok={} {}\n", r.is_success(), errs(&r));
    fails_with(&r, "E_RAW_TRANSFER");
    raw_sell_negatives(&e, &t, f, token, good, key).await?;
    assert_eq!(e.ft(&tid, &t.id).await?, held, "no raw transfer moved a token\n{log}");
    Ok(log)
}

type VEnvRef = std::sync::Arc<VEnv>;

/// Raw FtTransferCall sells with extras (a recipient inside the variant, a top-level receiver_id):
/// refused before any parser, E_RAW_TRANSFER (v1.7 WP1, A-01; 1.6.0's msg_venues parser refused
/// them E_BAD_MSG).
async fn raw_sell_negatives(e: &VEnv, t: &Ta, f: &str, token: &str, good: Value, key: &str) -> Result<()> {
    let op = |m: &Value| json!([{"FtTransferCall": {"token": token, "receiver_id": f, "amount": "1000", "msg": m.to_string(), "gas": G.to_string()}}]);
    let mut extra = good.clone();
    extra[key]["recipient"] = json!("thief.near");
    fails_with(&e.exec(t, op(&extra), "r1", NEAR).await?, "E_RAW_TRANSFER");
    let mut extra = good.clone();
    extra["receiver_id"] = json!("thief.near");
    fails_with(&e.exec(t, op(&extra), "r2", NEAR).await?, "E_RAW_TRANSFER");
    Ok(())
}

#[tokio::test]
async fn venues_nearrr() -> Result<()> {
    let token = "arcova-m6ez.nearrr-fun.near";
    let log = near_pad(
        Pad {
            f: "nearrr-fun.near",
            fhash: "48oZBxXPg6SyW9HwMbyXYNQnEEWUSCRxNte9DtYyTdCr",
            kind: json!({"FactoryCurve": "Nearrr"}),
            token,
            thash: None,
            payees: &[
                "grandpalace7442.near",
                "leftcity7777.near",
                "locker2.nearrr-fun.near",
                "lpvault.nearrr-fun.near",
            ],
            // token storage_balance_bounds = 0.00221 N; the pad checks registration first
            register: Some(2_210_000_000_000_000_000_000),
            a: NEAR / 2,
            // tax view 5 + balance 5 + buy 185 (the pad refuses < 180) + balance 5 + callbacks = 216
            gas: NEARRR_OP_GAS,
            // 1% tax token: the account reads tax_state (1% + 1% platform) and sends the pad
            // ceil(min_out / 0.98). A post-tax floor at 1% slippage (98% x 99% of the quote)
            // fills; 99% of the quote needs a pre-tax 101% and the pad refunds (slippage case).
            min_bps: 9_702,
            slip_bps: 9_900,
            raw_sell: (json!({"sell": {"min_out": "1"}}), "sell"),
            full: true,
            panics_on_slippage: false,
        },
        |e, a| async move {
            let v: Value = e
                .worker
                .view(&"nearrr-fun.near".parse()?, "quote_buy_view")
                .args_json(json!({"token_id": token, "quote_in": a.to_string()}))
                .await?
                .json()?;
            Ok(u(&v[0]))
        },
        |e, s| async move {
            let v: Value = e
                .worker
                .view(&"nearrr-fun.near".parse()?, "quote_sell_view")
                .args_json(json!({"token_id": token, "tokens_in": s.to_string()}))
                .await?
                .json()?;
            Ok(u(&v))
        },
    )
    .await?;
    println!("{log}");
    Ok(())
}

async fn launch_json(e: &VEnv, f: &str, m: &str, args: Value) -> Result<Value> {
    Ok(e.worker.view(&f.parse()?, m).args_json(args).await?.json()?)
}

#[tokio::test]
async fn venues_dragonpad() -> Result<()> {
    let token = "ember.dragonpad.near";
    // no quote view: constant product on get_launch reserves, 0.5% creator + 0.5% platform on NEAR
    let reserves = |e: VEnvRef| async move {
        let l = launch_json(&e, "dragonpad.near", "get_launch", json!({"token_id": token})).await?;
        Ok::<_, anyhow::Error>((u(&l["quote_reserve"]), u(&l["token_reserve"])))
    };
    let log = near_pad(
        Pad {
            f: "dragonpad.near",
            fhash: "3gqUU3rDaJ8xw61iBwHa65ygy1BnHKLHK3Wo3GcAgCUC",
            kind: json!({"FactoryCurve": "Dragonpad"}),
            token,
            // token code 8D1NEU2N (global), pinned through the factory's token_code_hash
            thash: None,
            payees: &["lp-burn.dragonpad.near"],
            // the pad storage_deposits the buyer itself (C 5CyjQJEA)
            register: None,
            a: NEAR / 2,
            gas: G,
            min_bps: 9_500,
            slip_bps: 30_000,
            raw_sell: (json!({"sell": {"min_quote_out": "1"}}), "sell"),
            full: true,
            panics_on_slippage: true,
        },
        move |e, a| async move {
            let (q, t) = reserves(e).await?;
            let a = (a * 99 / 100) as f64;
            Ok((t as f64 * a / (q as f64 + a)) as u128)
        },
        move |e, s| async move {
            let (q, t) = reserves(e).await?;
            Ok((q as f64 * s as f64 / (t as f64 + s as f64) * 0.99) as u128)
        },
    )
    .await?;
    println!("{log}");
    Ok(())
}

#[tokio::test]
async fn venues_vista_launch() -> Result<()> {
    let token = "vv-1.launch.vistadev.near";
    let log = near_pad(
        Pad {
            f: "launch.vistadev.near",
            fhash: "DjxyjbtXeVP3eapCZVgUG9dhPmvdAkZMfpFMT6gqunFi",
            kind: json!({"FactoryCurve": "VistaLaunch"}),
            token,
            thash: None,
            payees: &["vistadev.near", "faruni8562.near"],
            register: None,
            a: NEAR / 2,
            gas: G,
            min_bps: 9_900,
            slip_bps: 30_000,
            raw_sell: (json!({"sell": {"min_out": "1"}}), "sell"),
            full: false,
            panics_on_slippage: true,
        },
        move |e, a| async move {
            let v = launch_json(
                &e,
                "launch.vistadev.near",
                "quote_buy",
                json!({"token_id": token, "near_in": a.to_string()}),
            )
            .await?;
            Ok(u(&v["tokens_out"]))
        },
        move |e, s| async move {
            let v = launch_json(
                &e,
                "launch.vistadev.near",
                "quote_sell",
                json!({"token_id": token, "amount": s.to_string()}),
            )
            .await?;
            Ok(u(&v["near_out"]))
        },
    )
    .await?;
    println!("{log}");
    Ok(())
}

/// Credit / pending claims pay THIS account: the real pads accept the planned args and deposits
/// (an empty claim fails with the pad's own "nothing" message, not a deserialize/deposit error).
#[tokio::test]
async fn venues_factory_claims_shape() -> Result<()> {
    let e = venv().await?;
    import_mainnet(&e.worker, "dragonpad.near", Some("3gqUU3rDaJ8xw61iBwHa65ygy1BnHKLHK3Wo3GcAgCUC")).await?;
    import_mainnet(&e.worker, "launch.vistadev.near", Some("DjxyjbtXeVP3eapCZVgUG9dhPmvdAkZMfpFMT6gqunFi"))
        .await?;
    let t = e
        .ta(
            "u",
            5 * NEAR,
            (2 * NEAR, 4 * NEAR),
            vec![
                json!({"id": "dragonpad.near", "kind": {"FactoryCurve": "Dragonpad"}}),
                json!({"id": "launch.vistadev.near", "kind": {"FactoryCurve": "VistaLaunch"}}),
            ],
        )
        .await?;
    let claim = |venue: &str, action: &str, market: Option<&str>| json!([{"CurveClaim": {"venue": venue, "action": action, "market": market}}]);
    for (op, want) in [
        (claim("dragonpad.near", "DragonpadClaim", None), "Nothing to claim"),
        (claim("dragonpad.near", "DragonpadClaim", Some("ember.dragonpad.near")), "Nothing to claim"),
        (
            claim("launch.vistadev.near", "VistaClaimPending", Some("vv-1.launch.vistadev.near")),
            "nothing pending",
        ),
    ] {
        let r = e.exec(&t, op.clone(), &format!("c{}", want.len() + op.to_string().len()), NEAR).await?;
        let s = errs(&r);
        println!("{op}: {s}");
        assert!(s.contains(want), "{op}: {s}");
    }
    Ok(())
}

/// R2-05 (UNR-A-02): a 24/7 limit buy on Nearrr whose fire misses the pad's bound. The pad refunds
/// by Transfer inside a successful receipt; the buy held its output token locked from run to its
/// settle, so "no token received" proves the refund: the order REOPENS (fee 0, spend back, the NEAR
/// back in the account, `nearrr_refunded` + `order_reopened` logged). A second fire of the SAME
/// order at its floor fills with the whole fee.
#[tokio::test]
async fn venues_nearrr_order_refund_reopens() -> Result<()> {
    let e = venv().await?;
    let (f, token) = ("nearrr-fun.near", "arcova-m6ez.nearrr-fun.near");
    import_mainnet(&e.worker, f, Some("48oZBxXPg6SyW9HwMbyXYNQnEEWUSCRxNte9DtYyTdCr")).await?;
    import_mainnet(&e.worker, token, None).await?;
    for x in
        ["grandpalace7442.near", "leftcity7777.near", "locker2.nearrr-fun.near", "lpvault.nearrr-fun.near"]
    {
        create(&e, x).await?;
    }
    let t = e
        .ta(
            "u",
            30 * NEAR,
            (10 * NEAR, 50 * NEAR),
            vec![json!({"id": f, "kind": {"FactoryCurve": "Nearrr"}})],
        )
        .await?;
    let a = NEAR / 2;
    let q: Value = e
        .worker
        .view(&f.parse()?, "quote_buy_view")
        .args_json(json!({"token_id": token, "quote_in": a.to_string()}))
        .await?
        .json()?;
    let q = u(&q[0]);
    // the order's floor: the post-tax delivery at 1% slippage (98% x 99% of the quote)
    let floor = q * 9_702 / 10_000;
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let spent_pre = e.day_spent(&t).await?;
    let r = t.device.call(&t.id, "place_order")
        .args_json(json!({"token_in": e.wrap.id(), "token_out": token, "amount_in": a.to_string(), "min_out": floor.to_string(),
            "trigger_meta": "limit", "expires_at_ns": exp.to_string(), "dexes": [f]}))
        .gas(near_workspaces::types::Gas::from_tgas(100)).transact().await?;
    let id: String = okr(r)?.json()?;
    let fire = |min: u128| {
        json!([
            {"StorageDeposit": {"token": token, "amount": "2210000000000000000000"}},
            curve_g("CurveBuy", f, token, a, min, NEARRR_OP_GAS)
        ])
    };
    let exec_order = |ops: Value| {
        let (dev, tid, id) = (t.device.clone(), t.id.clone(), id.clone());
        let tgas = ceiling::fire_tgas(&ops, false);
        async move {
            dev.call(&tid, "execute_order")
                .args_json(json!({"order_id": id, "ops": ops, "revision": "0"}))
                .gas(near_workspaces::types::Gas::from_tgas(tgas))
                .transact()
                .await
        }
    };
    let fees0 = e.near(e.fees.id()).await?;
    // fire 1: a bound the pad can't meet (99% of the quote -> pre-tax 101%): refunded, REOPENED
    let n0 = e.near(&t.id).await?;
    let spent0 = e.day_spent(&t).await?;
    let r = exec_order(fire(q * 9_900 / 10_000)).await?;
    let logs = r.logs().join("\n");
    let st = VEnv::settled(&r).expect("settled");
    println!(
        "fire 1: ok={} settled={st} refunded={} reopened={} spent pre-order={spent_pre} before={spent0} after={}",
        r.is_success(),
        logs.contains("nearrr_refunded"),
        logs.contains("order_reopened"),
        e.day_spent(&t).await?
    );
    assert!(logs.contains("nearrr_refunded") && logs.contains("order_reopened"), "{logs}");
    assert!(!logs.contains("order_filled") && !logs.contains("order_consumed"), "{logs}");
    assert_eq!((st["used"].as_str(), st["fee"].as_str()), (Some("0"), Some("0")), "{logs}");
    assert_eq!(e.near(e.fees.id()).await?, fees0, "no fee on a refund");
    // the input and its reserved fee come back; the fire's gas charge and the token
    // registration (StorageDeposit) stay counted
    assert!(e.day_spent(&t).await? < spent0 + a / 10, "spend returned");
    e.worker.fast_forward(3).await?;
    assert!(e.near(&t.id).await? + NEAR / 50 >= n0, "the NEAR came back");
    assert_eq!(e.ft(&token.parse()?, &t.id).await.unwrap_or(0), 0, "no tokens");
    let o: Value = e.worker.view(&t.id, "get_order").args_json(json!({"order_id": id})).await?.json()?;
    assert!(!o.is_null() && o["pending"] == json!(false), "reopened, not pending: {o}");
    assert!(q_lock(&e, &t, token).await?.is_null(), "lock released after the refund");
    // fire 2: the same order at its own floor: fills, whole fee, order gone
    let r = exec_order(fire(floor)).await?;
    let logs = r.logs().join("\n");
    println!(
        "fire 2: ok={} settled={:?} filled={} {}",
        r.is_success(),
        VEnv::settled(&r),
        logs.contains("order_filled"),
        errs(&r)
    );
    assert!(logs.contains("order_filled"), "{logs}");
    assert!(e.ft(&token.parse()?, &t.id).await? >= floor);
    assert_eq!(e.near(e.fees.id()).await? - fees0, fee_of(a), "exact fee");
    let o: Value = e.worker.view(&t.id, "get_order").args_json(json!({"order_id": id})).await?.json()?;
    assert!(o.is_null(), "filled order removed");
    assert!(q_lock(&e, &t, token).await?.is_null(), "lock released after the fill");
    Ok(())
}

/// R2-05: while a Nearrr buy is in flight its output token is locked (holder `nearrr:<id>`), so no
/// device op can move that token and fake the settle's "no token received" proof: withdraw_to_owner,
/// withdraw_cross_chain, a sell of it and a second Nearrr buy of it are all E_Q_BUSY during the
/// settle. The in-flight buy still settles as the refund it is, the lock is released afterwards
/// (the same ops go through), and a buy whose pad call itself fails releases it too.
#[tokio::test]
async fn venues_nearrr_lock_refuses_concurrent_ops() -> Result<()> {
    let e = venv().await?;
    let (f, token) = ("nearrr-fun.near", "arcova-m6ez.nearrr-fun.near");
    import_mainnet(&e.worker, f, Some("48oZBxXPg6SyW9HwMbyXYNQnEEWUSCRxNte9DtYyTdCr")).await?;
    let tok = import_mainnet(&e.worker, token, None).await?;
    for x in
        ["grandpalace7442.near", "leftcity7777.near", "locker2.nearrr-fun.near", "lpvault.nearrr-fun.near"]
    {
        create(&e, x).await?;
    }
    let t = e
        .ta(
            "u",
            30 * NEAR,
            (10 * NEAR, 50 * NEAR),
            vec![json!({"id": f, "kind": {"FactoryCurve": "Nearrr"}})],
        )
        .await?;
    // one device key per concurrent tx (no shared nonce)
    let mut keys = vec![];
    for _ in 0..5 {
        let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
        e.worker
            .patch(&t.id)
            .access_key(
                sk.public_key(),
                near_workspaces::AccessKey::function_call_access(&t.id, &DEVICE_METHODS, None),
            )
            .transact()
            .await?;
        keys.push(near_workspaces::Account::from_secret_key(t.id.clone(), sk, &e.worker));
    }
    let a = NEAR / 2;
    let quote = || async {
        let v: Value = e
            .worker
            .view(&f.parse()?, "quote_buy_view")
            .args_json(json!({"token_id": token, "quote_in": a.to_string()}))
            .await?
            .json()?;
        anyhow::Ok(u(&v[0]))
    };
    let reg = json!({"StorageDeposit": {"token": token, "amount": "2210000000000000000000"}});
    // hold some tokens first (a real balance a concurrent debit could move)
    let q = quote().await?;
    let ops = json!([reg, curve_g("CurveBuy", f, token, a, q * 9_702 / 10_000, NEARRR_OP_GAS)]);
    let r = e.exec_tgas(&t, ops.clone(), "hold", a + NEAR, ceiling::fire_tgas(&ops, false)).await?;
    let held = e.ft(tok.id(), &t.id).await?;
    assert!(r.is_success() && held > 0, "setup buy {}", errs(&r));
    assert!(q_lock(&e, &t, token).await?.is_null());
    let exp = || async { anyhow::Ok(e.worker.view_block().await?.timestamp() + 60_000_000_000) };

    // the in-flight buy: a bound the pad can't meet (it refunds by Transfer)
    let q = quote().await?;
    let x = exp().await?;
    let buy = keys[0]
        .call(&t.id, "execute")
        .args_json(json!({"ops": [curve_g("CurveBuy", f, token, a, q * 9_900 / 10_000, NEARRR_OP_GAS)],
            "client_order_id": "inflight", "expires_at_ns": x.to_string(), "max_in_yocto": (a + NEAR).to_string()}))
        .gas(near_workspaces::types::Gas::from_tgas(300))
        .transact_async()
        .await?;
    let mut lock = Value::Null;
    for _ in 0..100 {
        lock = q_lock(&e, &t, token).await?;
        if !lock.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    println!("lock while in flight: {lock}");
    assert_eq!(lock[0].as_str(), Some("nearrr:inflight"), "the buy holds its output token: {lock}");

    // concurrent device ops on the locked token, all sent while it is held
    let x = exp().await?;
    let call = |k: &near_workspaces::Account, m: &str, args: Value| {
        k.call(&t.id, m).args_json(args).gas(near_workspaces::types::Gas::from_tgas(300)).transact_async()
    };
    let w1 = call(&keys[1], "withdraw_to_owner", json!({"token": token, "amount": "1"})).await?;
    let w2 = call(
        &keys[2],
        "withdraw_cross_chain",
        json!({"dest_id": 0, "token": token, "amount": "1", "signed_quote": "{}", "signature": "x",
            "client_order_id": "cc-inflight", "expires_at_ns": x.to_string()}),
    )
    .await?;
    let w3 = call(
        &keys[3],
        "execute",
        json!({"ops": [curve_g("CurveSell", f, token, held / 2, 1, NEARRR_OP_GAS)], "client_order_id": "sell-inflight",
            "expires_at_ns": x.to_string(), "max_in_yocto": NEAR.to_string()}),
    )
    .await?;
    let w4 = call(
        &keys[4],
        "execute",
        json!({"ops": [curve_g("CurveBuy", f, token, a, 1, NEARRR_OP_GAS)], "client_order_id": "buy2-inflight",
            "expires_at_ns": x.to_string(), "max_in_yocto": (a + NEAR).to_string()}),
    )
    .await?;
    let still = q_lock(&e, &t, token).await?;
    for (name, s) in
        [("withdraw_to_owner", w1), ("withdraw_cross_chain", w2), ("sell", w3), ("second buy", w4)]
    {
        let r = loop {
            if let std::task::Poll::Ready(r) = s.status().await? {
                break r;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        println!("{name} during the settle: ok={} {}", r.is_success(), errs(&r));
        fails_with(&r, "E_Q_BUSY");
    }
    // the detached Nearrr chain can outlive the first Ready status: wait for its settle (which
    // releases the lock, bounded by 60 blocks), then read the whole outcome
    for _ in 0..600 {
        if q_lock(&e, &t, token).await?.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    e.worker.fast_forward(2).await?;
    let r = loop {
        if let std::task::Poll::Ready(r) = buy.status().await? {
            if VEnv::settled(&r).is_some() {
                break r;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let st = VEnv::settled(&r).expect("settled");
    println!("in-flight buy: settled={st} lock after the concurrent sends={still} {}", errs(&r));
    assert!(r.logs().iter().any(|l| l.contains("nearrr_refunded")));
    assert_eq!((st["used"].as_str(), st["fee"].as_str()), (Some("0"), Some("0")), "refund, fee 0");
    assert_eq!(e.ft(tok.id(), &t.id).await?, held, "the token balance never moved");
    assert!(q_lock(&e, &t, token).await?.is_null(), "lock released after the settle");
    // nothing stays stuck: the same ops on the token go through now
    let r = call(&keys[1], "withdraw_to_owner", json!({"token": token, "amount": "1"})).await?;
    let r = loop {
        if let std::task::Poll::Ready(r) = r.status().await? {
            break r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(r.is_success(), "withdraw after the settle: {}", errs(&r));
    assert_eq!(e.ft(tok.id(), &t.owner.id().clone()).await.unwrap_or(0), 1);

    // edge buys: the real pad never panics (probed: 1 yocto, an absurd min_out both come back by
    // Transfer in a successful receipt); on_nearrr_settled only reads the after-balance, so a pad
    // failure runs this same no-token path. Refused / unfunded / unreadable exits: unit tests
    // (settle_tests) and venues_nearrr_tax_levels. Each settles and releases the lock
    for (k, (amt, min)) in [(1u128, 1u128), (a, 10u128.pow(33))].into_iter().enumerate() {
        let fees0 = e.near(e.fees.id()).await?;
        // W24: a bare Nearrr buy runs 267: need 295, the clients' attach 305, past 300 (layout §11.1)
        let ops = json!([curve_g("CurveBuy", f, token, amt, min, NEARRR_OP_GAS)]);
        let tgas = ceiling::fire_tgas(&ops, false);
        let r = e.exec_tgas(&t, ops, &format!("edge{k}"), a + NEAR, tgas).await?;
        let st = VEnv::settled(&r).expect("settled");
        println!("edge buy amount={amt} min_out={min}: settled={st} {}", errs(&r));
        assert_eq!((st["used"].as_str(), st["fee"].as_str()), (Some("0"), Some("0")));
        assert_eq!(e.near(e.fees.id()).await?, fees0);
        assert!(q_lock(&e, &t, token).await?.is_null(), "lock released");
    }
    // a run that fails at execute (op gas below the chain) never stores a lock
    fails_with(
        &e.exec(&t, json!([curve_g("CurveBuy", f, token, a, 1, 210 * TGAS)]), "low", a + NEAR).await?,
        "E_GAS",
    );
    assert!(q_lock(&e, &t, token).await?.is_null());
    Ok(())
}

/// R2-05 (owner doors): the owner can't move a Nearrr buy's locked output token mid-settle either
/// (that would make the fill read as the pad's refund, fee 0). owner_withdraw and
/// owner_withdraw_all of the token, sent while a fillable buy is in flight, are E_Q_BUSY; the buy
/// settles as a FILL with the exact 1% fee; after the settle the owner withdraw goes through.
/// v1.7 (WP4, X-05; owner-call.md rows 17 and 32): an `owner_call` to the locked token is E_Q_BUSY too,
/// and one that sends 0.3 N of the account's NEAR away during the measured settle (wrap.near
/// `near_deposit`) leaves the buy's fate and fee unchanged (decided by the output token alone, plan
/// §5.14). RED on the parent and on 1.6.0: `owner_call` is MethodNotFound.
#[tokio::test]
async fn venues_nearrr_lock_refuses_owner_withdraw() -> Result<()> {
    let e = venv().await?;
    let (f, token) = ("nearrr-fun.near", "arcova-m6ez.nearrr-fun.near");
    import_mainnet(&e.worker, f, Some("48oZBxXPg6SyW9HwMbyXYNQnEEWUSCRxNte9DtYyTdCr")).await?;
    let tok = import_mainnet(&e.worker, token, None).await?;
    for x in
        ["grandpalace7442.near", "leftcity7777.near", "locker2.nearrr-fun.near", "lpvault.nearrr-fun.near"]
    {
        create(&e, x).await?;
    }
    let t = e
        .ta(
            "u",
            30 * NEAR,
            (10 * NEAR, 50 * NEAR),
            vec![json!({"id": f, "kind": {"FactoryCurve": "Nearrr"}})],
        )
        .await?;
    let a = NEAR / 2;
    let quote = || async {
        let v: Value = e
            .worker
            .view(&f.parse()?, "quote_buy_view")
            .args_json(json!({"token_id": token, "quote_in": a.to_string()}))
            .await?
            .json()?;
        anyhow::Ok(u(&v[0]))
    };
    let reg = json!({"StorageDeposit": {"token": token, "amount": "2210000000000000000000"}});
    // hold some tokens first (a balance the owner could move out mid-settle)
    let q = quote().await?;
    let ops = json!([reg, curve_g("CurveBuy", f, token, a, q * 9_702 / 10_000, NEARRR_OP_GAS)]);
    let r = e.exec_tgas(&t, ops.clone(), "hold", a + NEAR, ceiling::fire_tgas(&ops, false)).await?;
    let held = e.ft(tok.id(), &t.id).await?;
    assert!(r.is_success() && held > 0, "setup buy {}", errs(&r));

    // the in-flight buy: a bound the pad meets (the post-tax delivery at 1% slippage) -> a fill
    let q = quote().await?;
    let x = e.worker.view_block().await?.timestamp() + 60_000_000_000;
    let fees0 = e.near(e.fees.id()).await?;
    let buy = t
        .device
        .call(&t.id, "execute")
        .args_json(json!({"ops": [curve_g("CurveBuy", f, token, a, q * 9_702 / 10_000, NEARRR_OP_GAS)],
            "client_order_id": "inflight", "expires_at_ns": x.to_string(), "max_in_yocto": (a + NEAR).to_string()}))
        .gas(near_workspaces::types::Gas::from_tgas(300))
        .transact_async()
        .await?;
    let mut lock = Value::Null;
    for _ in 0..100 {
        lock = q_lock(&e, &t, token).await?;
        if !lock.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(lock[0].as_str(), Some("nearrr:inflight"), "the buy holds its output token: {lock}");

    // the owner empties the token while it is held: both owner doors refused
    let owner = |m: &str, args: Value| {
        t.owner
            .call(&t.id, m)
            .args_json(args)
            .deposit(NearToken::from_yoctonear(1))
            .gas(near_workspaces::types::Gas::from_tgas(300))
            .transact_async()
    };
    let w1 = owner("owner_withdraw", json!({"token": token, "amount": held.to_string(), "to": t.owner.id()}))
        .await?;
    let w2 = owner("owner_withdraw_all", json!({"to": t.owner.id(), "tokens": [token]})).await?;
    let w3 = owner(
        "owner_call",
        json!({"receiver": token, "method": "ft_transfer", "deposit": "0", "gas": "10000000000000",
            "args": json!({"receiver_id": t.owner.id(), "amount": held.to_string()}).to_string()}),
    )
    .await?;
    let w4 = owner(
        "owner_call",
        json!({"receiver": e.wrap.id(), "method": "near_deposit", "args": "{}",
            "deposit": (3 * NEAR / 10).to_string(), "gas": "10000000000000"}),
    )
    .await?;
    let r = loop {
        if let std::task::Poll::Ready(r) = w4.status().await? {
            break r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(
        r.is_success() && r.logs().iter().any(|l| l.contains("\"event\":\"owner_call\"")),
        "{}",
        errs(&r)
    );
    for (name, s) in [("owner_withdraw", w1), ("owner_call", w3)] {
        let r = loop {
            if let std::task::Poll::Ready(r) = s.status().await? {
                break r;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        println!("{name} during the settle: ok={} {}", r.is_success(), errs(&r));
        fails_with(&r, "E_Q_BUSY");
    }
    let r_w2 = loop {
        if let std::task::Poll::Ready(r) = w2.status().await? {
            break r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    println!("owner_withdraw_all during the settle: ok={} {}", r_w2.is_success(), errs(&r_w2));
    assert!(r_w2.is_success(), "C70-52 WD1: withdraw_all skips held token cleanly: {}", errs(&r_w2));
    assert!(
        r_w2.logs().iter().any(
            |l| l.contains("\"event\":\"owner_withdraw_skipped\"") && l.contains("\"reason\":\"locked\"")
        ),
        "expected locked skip event: {:?}",
        r_w2.logs()
    );
    assert_eq!(e.ft(tok.id(), &t.id).await?, held, "held token stayed in account");
    for _ in 0..600 {
        if q_lock(&e, &t, token).await?.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    e.worker.fast_forward(2).await?;
    let r = loop {
        if let std::task::Poll::Ready(r) = buy.status().await? {
            if VEnv::settled(&r).is_some() {
                break r;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let st = VEnv::settled(&r).expect("settled");
    println!("in-flight buy: settled={st} {}", errs(&r));
    assert!(!r.logs().iter().any(|l| l.contains("nearrr_refunded")), "a fill, not a refund");
    let fee = fee_of(a).to_string();
    let used = a.to_string();
    assert_eq!(
        (st["used"].as_str(), st["fee"].as_str()),
        (Some(used.as_str()), Some(fee.as_str())),
        "fill, 1% fee"
    );
    e.worker.fast_forward(2).await?;
    assert_eq!(e.near(e.fees.id()).await? - fees0, fee_of(a), "exact fee paid");
    let now = e.ft(tok.id(), &t.id).await?;
    assert!(now > held, "the fill's tokens arrived and nothing left: {held} -> {now}");
    assert!(q_lock(&e, &t, token).await?.is_null(), "lock released after the settle");
    // after the settle the owner withdraw goes through
    let r = owner("owner_withdraw", json!({"token": token, "amount": "1", "to": t.owner.id()})).await?;
    let r = loop {
        if let std::task::Poll::Ready(r) = r.status().await? {
            break r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(r.is_success(), "owner withdraw after the settle: {}", errs(&r));
    // (the token transfer lands a few blocks after the call's own status)
    e.worker.fast_forward(2).await?;
    assert_eq!(e.ft(tok.id(), t.owner.id()).await.unwrap_or(0), 1);
    Ok(())
}

/// R2-09 (owner doors): the owner's `owner_upgrade`, sent while a Nearrr buy is in flight, is
/// refused (E_IN_FLIGHT) and the code is unchanged; the buy settles as a normal FILL with the exact
/// 1% fee on the code it started on. C70-58: right after the settle the same owner_upgrade installs
/// the new code (LOCK_TTL_BLOCKS is only the fallback for a callback that never runs).
#[tokio::test]
async fn venues_nearrr_owner_upgrade_waits_for_in_flight_buy() -> Result<()> {
    let e = venv().await?;
    let (f, token) = ("nearrr-fun.near", "arcova-m6ez.nearrr-fun.near");
    import_mainnet(&e.worker, f, Some("48oZBxXPg6SyW9HwMbyXYNQnEEWUSCRxNte9DtYyTdCr")).await?;
    let tok = import_mainnet(&e.worker, token, None).await?;
    for x in
        ["grandpalace7442.near", "leftcity7777.near", "locker2.nearrr-fun.near", "lpvault.nearrr-fun.near"]
    {
        create(&e, x).await?;
    }
    let t = e
        .ta(
            "u",
            30 * NEAR,
            (10 * NEAR, 50 * NEAR),
            vec![json!({"id": f, "kind": {"FactoryCurve": "Nearrr"}})],
        )
        .await?;
    // the upgrade target, as global code
    let v2_code = out("trading_account_upgrade_test");
    let deployer = e
        .root
        .create_subaccount("gd")
        .initial_balance(publish_global_balance(&v2_code))
        .transact()
        .await?
        .into_result()?
        .deploy(&out("global_deployer"))
        .await?
        .into_result()?;
    let v2 = publish_global(&deployer, &v2_code).await?;
    let version = || async {
        let v: Value = e.worker.view(&t.id, "get_config").await?.json()?;
        anyhow::Ok(v["version"].as_str().unwrap_or_default().to_string())
    };
    assert_eq!(version().await?, "1.7.0");
    let upgrade = || {
        t.owner
            .call(&t.id, "owner_upgrade")
            .args_json(json!({"code_hash": v2}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(near_workspaces::types::Gas::from_tgas(100))
            .transact_async()
    };
    let wait = |s: near_workspaces::operations::TransactionStatus| async move {
        loop {
            if let std::task::Poll::Ready(r) = s.status().await? {
                break anyhow::Ok(r);
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };

    // the in-flight buy: a bound the pad meets -> a fill
    let a = NEAR / 2;
    let v: Value = e
        .worker
        .view(&f.parse()?, "quote_buy_view")
        .args_json(json!({"token_id": token, "quote_in": a.to_string()}))
        .await?
        .json()?;
    let q = u(&v[0]);
    let reg = json!({"StorageDeposit": {"token": token, "amount": "2210000000000000000000"}});
    let x = e.worker.view_block().await?.timestamp() + 60_000_000_000;
    let fees0 = e.near(e.fees.id()).await?;
    let ops = json!([reg, curve_g("CurveBuy", f, token, a, q * 9_702 / 10_000, NEARRR_OP_GAS)]);
    let tgas = ceiling::fire_tgas(&ops, false);
    let buy = t
        .device
        .call(&t.id, "execute")
        .args_json(json!({"ops": ops,
            "client_order_id": "inflight", "expires_at_ns": x.to_string(), "max_in_yocto": (a + NEAR).to_string()}))
        .gas(near_workspaces::types::Gas::from_tgas(tgas))
        .transact_async()
        .await?;
    let mut lock = Value::Null;
    // up to ~50 s: with 6 sandboxes on a 2-core CI runner the buy's first receipt can start seconds late (100 polls saw null)
    for _ in 0..1000 {
        lock = q_lock(&e, &t, token).await?;
        if !lock.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(lock[0].as_str(), Some("nearrr:inflight"), "the buy is in flight: {lock}");

    // the owner upgrades mid-settle: refused, code unchanged
    let r = wait(upgrade().await?).await?;
    println!("owner_upgrade during the settle: ok={} {}", r.is_success(), errs(&r));
    fails_with(&r, "E_IN_FLIGHT");

    // the buy settles normally (a fill, exact 1% fee) on the code it started on
    let r = loop {
        if let std::task::Poll::Ready(r) = buy.status().await? {
            if VEnv::settled(&r).is_some() {
                break r;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let st = VEnv::settled(&r).expect("settled");
    println!("in-flight buy: settled={st} {}", errs(&r));
    assert!(!r.logs().iter().any(|l| l.contains("nearrr_refunded")), "a fill, not a refund");
    let (fee, used) = (fee_of(a).to_string(), a.to_string());
    assert_eq!((st["used"].as_str(), st["fee"].as_str()), (Some(used.as_str()), Some(fee.as_str())), "fill");
    e.worker.fast_forward(2).await?;
    assert_eq!(e.near(e.fees.id()).await? - fees0, fee_of(a), "exact fee paid");
    assert!(e.ft(tok.id(), &t.id).await? > 0, "the fill's tokens arrived");
    assert!(q_lock(&e, &t, token).await?.is_null(), "lock released after the settle");
    assert_eq!(version().await?, "1.7.0", "still the old code");

    // the settle ended the lock and the mark: the same owner_upgrade installs the new code at once
    let r = wait(upgrade().await?).await?;
    assert!(r.is_success(), "owner_upgrade right after the settle: {}", errs(&r));
    e.worker.fast_forward(2).await?;
    assert_eq!(version().await?, "upgrade-test");
    Ok(())
}

// ---------------- Nira (curve10.latedata9580.near) ----------------
// State is TOO_LARGE for view_state (1.5 MB), so the factory is REPLAYED: its real code (pinned),
// its mainnet `new` args (tx of latedata9580.near), the float fundings, the children's global
// code (vault 6AmerPRz, registration payer Dth9VoPf, fetched from live children), then a NEAR-pair
// `create_launch` shaped like the mainnet "nira" launch (no first buy), advanced to `active` with
// `resume_graduation` (5 keeper calls: vault_reconcile -> ... -> vault_verified), as on mainnet.
// Pair (Q) buys/sells use the same factory paths with `Q.ft_transfer_call` (unit-tested; the
// NIRA quote is itself a graduated Nira NEP-141, l4f66f4ddb7b874f72165b273.curve10...).

const NIRA: &str = "curve10.latedata9580.near";
const NIRA_HASH: &str = "8KDKBoNcebETnMXMmDWQ2fTB3nk2y6k4WbKJVXGv4PtU";

async fn nira_env() -> Result<(VEnv, near_workspaces::Account, String)> {
    nira_env_on(venv().await?).await
}

/// `nira_env` on the sandbox `e` (W34: also lib's `Env`, whose worker, root, wrap.near and fees it is given).
async fn nira_env_on(e: VEnv) -> Result<(VEnv, near_workspaces::Account, String)> {
    let code = pinned(NIRA, Some(NIRA_HASH)).await?;
    let fac = install_code(&e.worker, NIRA, &code).await?;
    for x in [
        "latedata9580.near",
        "buyback.latedata9580.near",
        "checkout8.latedata9580.near",
        "dclv2.ref-labs.near",
    ] {
        create(&e, x).await?;
    }
    // children's global code, deployed by hash as on mainnet (W34: "ngdeploy", lib's Env already holds "gdeploy")
    let dep =
        sub(&e.root, "ngdeploy", 200 * NEAR).await?.deploy(&out("global_deployer")).await?.into_result()?;
    for child in [
        "vl7802b721f9f55fb60d03c071.curve10.latedata9580.near",
        "rl7802b721f9f55fb60d03c071.curve10.latedata9580.near",
    ] {
        publish_global(&dep, &mainnet_code(child).await?).await?;
    }
    let new_args: Value = serde_json::from_str(
        &std::fs::read_to_string(format!("{}/tests/fixtures_nira_new.json", env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|_| NIRA_NEW.to_string()),
    )?;
    let r = fac
        .call("new")
        .args_json(new_args)
        .gas(near_workspaces::types::Gas::from_tgas(300))
        .transact()
        .await?;
    let mut log = format!("nira new: ok={} {}\n", r.is_success(), errs(&r));
    for (m, d) in [
        ("fund_ft_call_float", 50u128),
        ("fund_checkout_storage", 100),
        ("fund_payout_storage", 150),
        ("fund_ops_float", 400),
    ] {
        let r = fac
            .as_account()
            .call(fac.id(), m)
            .args_json(json!({}))
            .deposit(NearToken::from_millinear(d))
            .gas(near_workspaces::types::Gas::from_tgas(100))
            .transact()
            .await?;
        log += &format!("{m}: ok={} {}\n", r.is_success(), errs(&r));
    }
    Ok((e, fac.as_account().clone(), log))
}

/// `new` of curve10.latedata9580.near on mainnet (latedata9580.near's deploy tx).
const NIRA_NEW: &str = r#"{"protocol_fee_recipient_id":"buyback.latedata9580.near","checkout_adapter_id":"checkout8.latedata9580.near",
"economics_authority_id":"latedata9580.near","platform_share_bps":3000,"dcl_account_id":"dclv2.ref-labs.near",
"wnear_account_id":"wrap.near","dcl_storage_deposit":"500000000000000000000000","dcl_pool_creation_deposit":"100000000000000000000000",
"wnear_storage_deposit":"1250000000000000000000","taxed_venue_ids":["dclv2.ref-labs.near","v2.ref-finance.near"],
"protocol_token":{"creator_id":"latedata9580.near","treasury_id":"0x7add64b8d36f3f86ad11d5af87cfc0f3a2465592","symbol":"NIRA"}}"#;

/// Card queue-contract W34: a launch `launch` paired with the NEP-141 `q` on the real curve (nira_env), active. The
/// operator's two calls per pair as latedata9580.near made them on mainnet (FastNEAR tx API, signer
/// latedata9580.near, receiver curve10: 44 `register_factory_on_pair` + 44 `add_pair_asset`; for
/// base-0xacfe6019ed1a7dc6f7b508c02d1b04ec88cc21bf.omft.near, the pair of mainnet launch aaa-65c9e3b7 in
/// packages/trade/fixtures/venues/nira.json: 7BSyxPFDyxwngk1FUfwT1j8YhBcTMrjDUzbr7WncL2xz at 217,463,349,
/// `register_factory_on_pair {token_id}` 0.00125 N at 300 TGas, then HNMv4hhYPnqdfRiBN8KvC3KDMs5kbLvUmEeu8nq9h9yp at
/// 217,463,361, `add_pair_asset {asset}` at 50 TGas): the same calls with that asset's terms (VVV, 18 decimals, as
/// mocks/mock-ft has), only `token_id` and `symbol` changed. Then `create_launch` with `pair_asset_id` q (as
/// venues_nira_near's NEAR launch otherwise) and `resume_graduation` until `active`. Returns the setup log.
async fn nira_q_launch(
    e: &VEnv,
    fac: &near_workspaces::Account,
    q: &AccountId,
    launch: &str,
) -> Result<String> {
    let op_id: AccountId = "latedata9580.near".parse()?;
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    e.worker
        .patch(&op_id)
        .access_key(sk.public_key(), near_workspaces::AccessKey::full_access())
        .transact()
        .await?;
    let op = near_workspaces::Account::from_secret_key(op_id, sk, &e.worker);
    let tg = near_workspaces::types::Gas::from_tgas;
    let r = op
        .call(fac.id(), "register_factory_on_pair")
        .args_json(json!({"token_id": q}))
        .deposit(NearToken::from_yoctonear(1_250_000_000_000_000_000_000))
        .gas(tg(300))
        .transact()
        .await?;
    let mut log = format!("register_factory_on_pair: ok={} {}\n", r.is_success(), errs(&r));
    ok(r)?;
    let asset = json!({"decimals": 18, "enabled": true, "graduation_threshold": "325000000000000000000",
        "kind": "volatile", "min_trade": "3200000000000000", "pair_storage_deposit": "1250000000000000000000",
        "registration_fee": "3200000000000000", "revision": "1", "symbol": "Q", "token_id": q,
        "virtual_reserve": "130000000000000000000"});
    let r =
        op.call(fac.id(), "add_pair_asset").args_json(json!({"asset": asset})).gas(tg(50)).transact().await?;
    log += &format!("add_pair_asset: ok={} {}\n", r.is_success(), errs(&r));
    ok(r)?;
    let creator = sub(&e.root, &format!("cr-{launch}"), 50 * NEAR).await?;
    let args = json!({"launch_id": launch, "metadata": {"spec": "ft-1.0.0", "name": "Test", "symbol": "TSQ", "icon": "data:,",
        "reference": null, "reference_hash": null, "decimals": 6}, "max_supply": "1000000000000000",
        "buy_tax_bps": 300, "sell_tax_bps": 300, "split": {"creator_bps": 0, "dividends_bps": 10000, "buyback_bps": 0, "liquidity_bps": 0},
        "creator_funds_wallet_id": creator.id(), "expected_pair_revision": "1", "expected_platform_share_bps": 3000,
        "pair_asset_id": q});
    let qv = e.worker.view(fac.id(), "get_creation_quote").args_json(args.clone()).await;
    log += &format!(
        "creation quote: {:?}\n",
        qv.map(|r| String::from_utf8_lossy(&r.result).chars().take(300).collect::<String>())
    );
    let r = creator
        .call(fac.id(), "create_launch")
        .args_json(args)
        .deposit(NearToken::from_near(3))
        .gas(tg(300))
        .transact()
        .await?;
    log += &format!("create_launch: ok={} {}\n", r.is_success(), errs(&r));
    if !r.is_success() {
        return Err(anyhow::anyhow!("{log}"));
    }
    for i in 0..12 {
        let st: Value = e
            .worker
            .view(fac.id(), "get_graduation_state")
            .args_json(json!({"launch_id": launch}))
            .await?
            .json()?;
        if st["launch_status"] == "active" {
            log += &format!("active after {i} resume calls\n");
            return Ok(log);
        }
        let r = creator
            .call(fac.id(), "resume_graduation")
            .args_json(json!({"launch_id": launch}))
            .gas(tg(300))
            .transact()
            .await?;
        log += &format!(
            "resume {i}: stage={} err={} -> {}\n",
            st["stage"],
            st["last_error"],
            errs(&r).chars().take(200).collect::<String>()
        );
    }
    Err(anyhow::anyhow!("Q launch {launch} never became active: {log}"))
}

/// W34: every receipt of `r` (signed by `signer`) as one row each: executor, method, prepaid and burnt TGas, status
/// (EXPERIMENTAL_tx_status). A transaction an account sends to itself runs its first receipt locally (not in
/// `receipts`): that row's method is the transaction's.
async fn receipt_rows(
    e: &VEnv,
    r: &ExecutionFinalResult,
    signer: &AccountId,
) -> Result<Vec<(String, String, f64, f64, String)>> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_tx_status",
        "params": {"tx_hash": r.outcome().transaction_hash.to_string(), "sender_account_id": signer, "wait_until": "FINAL"}});
    let v: Value = reqwest::Client::new().post(e.worker.rpc_addr()).json(&body).send().await?.json().await?;
    let st = &v["result"];
    let rcs = st["receipts"].as_array().cloned().unwrap_or_default();
    let first = st["transaction_outcome"]["outcome"]["receipt_ids"][0].clone();
    let mut out = vec![];
    for o in st["receipts_outcome"].as_array().cloned().unwrap_or_default() {
        let fcs: Vec<Value> = match rcs.iter().find(|rc| rc["receipt_id"] == o["id"]) {
            Some(rc) => rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default(),
            None if o["id"] == first => st["transaction"]["actions"].as_array().cloned().unwrap_or_default(),
            None => vec![],
        }
        .into_iter()
        .filter_map(|a| a.get("FunctionCall").cloned())
        .collect();
        let method = fcs.iter().filter_map(|f| f["method_name"].as_str()).collect::<Vec<_>>().join("+");
        let prepaid: f64 = fcs
            .iter()
            .map(|f| f["gas"].as_u64().or_else(|| f["gas"].as_str()?.parse().ok()).unwrap_or(0) as f64)
            .sum::<f64>()
            / 1e12;
        let status =
            o["outcome"]["status"].as_object().and_then(|m| m.keys().next().cloned()).unwrap_or_default();
        let status = if status == "Failure" {
            format!(
                "Failure {}",
                o["outcome"]["status"]["Failure"].to_string().chars().take(160).collect::<String>()
            )
        } else {
            status
        };
        let burnt = o["outcome"]["gas_burnt"].as_u64().unwrap_or(0) as f64 / 1e12;
        out.push((
            o["outcome"]["executor_id"].as_str().unwrap_or("").to_string(),
            method,
            prepaid,
            burnt,
            status,
        ));
    }
    Ok(out)
}

/// W34: the rows as a table, with F's (the curve's) and Q's own burn summed.
fn burn_table(label: &str, rows: &[(String, String, f64, f64, String)], f: &str, q: &str) -> String {
    let mut s = format!("BURN {label}\n  executor | method | prepaid | burnt | status\n");
    for (x, m, p, b, st) in rows {
        s += &format!("  {x} | {m} | {p:.3} | {b:.3} | {st}\n");
    }
    let sum = |who: &str| rows.iter().filter(|r| r.0 == who).map(|r| r.3).sum::<f64>();
    let all: f64 = rows.iter().map(|r| r.3).sum();
    s += &format!("  F ({f}) burnt {:.3} | Q ({q}) burnt {:.3} | receipts in all {all:.3}\n", sum(f), sum(q));
    s
}

/// The storage part curve10 keeps from a buyer's FIRST buy of a launch (0.02 N; mainnet
/// get_storage_balance of 0fb5bdc4d3ee4230.trade.unrlzd.near on ncat-270cba21 at block 223,145,493:
/// total 0.02 = factory_storage_cost 0.00766 + child_registration_allowance 0.01234).
const NIRA_STORAGE: u128 = NEAR / 50;

/// The deposits the account attached to its `buy` calls at the curve in tx `r` (EXPERIMENTAL_tx_status).
async fn nira_deposits(e: &VEnv, r: &ExecutionFinalResult, ta: &AccountId) -> Result<Vec<u128>> {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_tx_status",
        "params": {"tx_hash": r.outcome().transaction_hash.to_string(), "sender_account_id": ta, "wait_until": "FINAL"}});
    let v: Value = reqwest::Client::new().post(e.worker.rpc_addr()).json(&body).send().await?.json().await?;
    Ok(v["result"]["receipts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|rc| rc["receiver_id"] == NIRA && rc["predecessor_id"] == json!(ta))
        .flat_map(|rc| rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default())
        .filter(|x| x["FunctionCall"]["method_name"] == "buy")
        .map(|x| u(&x["FunctionCall"]["deposit"]))
        .collect())
}

/// C70-86 Nira pin: the `ft_transfer` calls in tx `r` (any receiver) whose `receiver_id` is `ta`
/// (EXPERIMENTAL_tx_status, args base64-decoded).
async fn ft_transfers_to(e: &VEnv, r: &ExecutionFinalResult, ta: &AccountId) -> Result<usize> {
    use base64::Engine;
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_tx_status",
        "params": {"tx_hash": r.outcome().transaction_hash.to_string(), "sender_account_id": ta, "wait_until": "FINAL"}});
    let v: Value = reqwest::Client::new().post(e.worker.rpc_addr()).json(&body).send().await?.json().await?;
    let receipts = v["result"]["receipts"].as_array().cloned().unwrap_or_default();
    assert!(!receipts.is_empty(), "tx_status read: {v}");
    Ok(receipts
        .iter()
        .flat_map(|rc| rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default())
        .filter(|x| x["FunctionCall"]["method_name"] == "ft_transfer")
        .filter_map(|x| {
            base64::engine::general_purpose::STANDARD.decode(x["FunctionCall"]["args"].as_str()?).ok()
        })
        .filter_map(|b| serde_json::from_slice::<Value>(&b).ok())
        .filter(|a| a["receiver_id"] == json!(ta))
        .count())
}

/// The account's `buy` at the curve in tx `r`: its attached deposit (EXPERIMENTAL_tx_status) and the
/// curve's `nearpad trade` buy event's `amount_in` (the NEAR that traded; bare JSON or EVENT_JSON).
async fn nira_buy(e: &VEnv, r: &ExecutionFinalResult, ta: &AccountId) -> Result<(u128, u128)> {
    let deposits = nira_deposits(e, r, ta).await?;
    let amount_in: Vec<u128> = r
        .receipt_outcomes()
        .iter()
        .filter(|o| o.executor_id.as_str() == NIRA)
        .flat_map(|o| o.logs.iter())
        .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("EVENT_JSON:").unwrap_or(l)).ok())
        .filter(|ev| ev["standard"] == "nearpad" && ev["event"] == "trade")
        .flat_map(|ev| match &ev["data"] {
            Value::Array(d) => d.clone(),
            d => vec![d.clone()],
        })
        .filter(|d| d["side"] == "buy")
        .map(|d| d["amount_in"].as_u64().map_or_else(|| u(&d["amount_in"]), u128::from))
        .collect();
    match (deposits.as_slice(), amount_in.as_slice()) {
        ([d], [i]) => Ok((*d, *i)),
        _ => Err(anyhow::anyhow!(
            "one buy and one trade event expected: deposits {deposits:?} amount_in {amount_in:?}; {}; logs {:?}",
            errs(r),
            r.logs()
        )),
    }
}

#[tokio::test]
async fn venues_nira_near() -> Result<()> {
    let (e, fac, mut log) = nira_env().await?;
    let creator = sub(&e.root, "creator", 50 * NEAR).await?;
    let args = json!({"launch_id": "tst-1", "metadata": {"spec": "ft-1.0.0", "name": "Test", "symbol": "TST", "icon": "data:,",
        "reference": null, "reference_hash": null, "decimals": 6}, "max_supply": "1000000000000000",
        "buy_tax_bps": 300, "sell_tax_bps": 300, "split": {"creator_bps": 0, "dividends_bps": 10000, "buyback_bps": 0, "liquidity_bps": 0},
        "creator_funds_wallet_id": creator.id(), "expected_pair_revision": "1", "expected_platform_share_bps": 3000,
        "pair_asset_id": "near"});
    let q = e.worker.view(fac.id(), "get_creation_quote").args_json(args.clone()).await;
    log += &format!(
        "quote: {:?}\n",
        q.map(|r| String::from_utf8_lossy(&r.result).chars().take(400).collect::<String>())
    );
    let r = creator
        .call(fac.id(), "create_launch")
        .args_json(args)
        .deposit(NearToken::from_near(3))
        .gas(near_workspaces::types::Gas::from_tgas(300))
        .transact()
        .await?;
    log += &format!("create_launch: ok={} {}\n", r.is_success(), errs(&r));
    for o in r.receipt_outcomes() {
        log += &format!(
            "  {} {:.1}T {:?} {}\n",
            o.executor_id,
            o.gas_burnt.as_gas() as f64 / 1e12,
            format!("{:?}", o.clone().into_result()).chars().take(140).collect::<String>(),
            o.logs.join(";").chars().take(200).collect::<String>()
        );
    }
    let l = e.worker.view(fac.id(), "get_launch").args_json(json!({"launch_id": "tst-1"})).await;
    log += &format!(
        "launch: {:?}\n",
        l.map(|r| String::from_utf8_lossy(&r.result).chars().take(300).collect::<String>())
    );
    let st: Value = e
        .worker
        .view(fac.id(), "get_graduation_state")
        .args_json(json!({"launch_id": "tst-1"}))
        .await?
        .json()?;
    log += &format!("graduation_state: {}\n", st.to_string().chars().take(300).collect::<String>());
    // setup advances one stage per `resume_graduation` (a keeper call on mainnet, fixture tx)
    for i in 0..12 {
        let st: Value = e
            .worker
            .view(fac.id(), "get_graduation_state")
            .args_json(json!({"launch_id": "tst-1"}))
            .await?
            .json()?;
        if st["launch_status"] == "active" {
            log += &format!("active after {i} resume calls\n");
            break;
        }
        let r = creator
            .call(fac.id(), "resume_graduation")
            .args_json(json!({"launch_id": "tst-1"}))
            .gas(near_workspaces::types::Gas::from_tgas(300))
            .transact()
            .await?;
        log += &format!(
            "resume {i}: stage={} err={} -> {}\n",
            st["stage"],
            st["last_error"],
            errs(&r).chars().take(200).collect::<String>()
        );
    }
    println!("{log}");

    // trading through the account
    let t = e
        .ta(
            "u",
            30 * NEAR,
            (10 * NEAR, 50 * NEAR),
            vec![json!({"id": NIRA, "kind": {"FactoryCurve": "Nira"}})],
        )
        .await?;
    let bal = |who: near_workspaces::AccountId| {
        let (w, f) = (e.worker.clone(), fac.id().clone());
        async move {
            let v: Value = w
                .view(&f, "get_balance")
                .args_json(json!({"launch_id": "tst-1", "account_id": who}))
                .await?
                .json()?;
            Ok::<u128, anyhow::Error>(u(&v))
        }
    };
    let a = NEAR / 2;
    let q: Value = e
        .worker
        .view(fac.id(), "quote_buy")
        .args_json(json!({"launch_id": "tst-1", "amount_in": a.to_string()}))
        .await?
        .json()?;
    log += &format!("quote_buy: {q}\n");
    let qo = if q.is_object() { u(&q["tokens_out"]).max(u(&q["amount_out"])) } else { u(&q) };
    let buy = |min: u128, setup: bool| json!([{"CurveBuy": {"venue": NIRA, "market": "tst-1", "amount": a.to_string(), "min_out": min.to_string(), "gas": G.to_string(), "setup": setup}}]);
    // the client's read: no storage at the curve for this launch yet (get_storage_balance null) =
    // the first buy, signed with `setup`
    let storage = || {
        let (w, f, id) = (e.worker.clone(), fac.id().clone(), t.id.clone());
        async move {
            let v: Value = w
                .view(&f, "get_storage_balance")
                .args_json(json!({"account_id": id, "launch_id": "tst-1"}))
                .await?
                .json()?;
            Ok::<Value, anyhow::Error>(v)
        }
    };
    let st0 = storage().await?;
    log += &format!("get_storage_balance before the first buy: {st0}\n");
    assert!(st0.is_null(), "no storage before the first buy: {st0}");
    let fees0 = e.near(e.fees.id()).await?;
    let r = e.exec(&t, buy(qo * 3, true), "slip", a + NIRA_STORAGE + NEAR).await?;
    log += &format!("slippage buy: settled={:?} {}\n", VEnv::settled(&r), errs(&r));
    assert!(storage().await?.is_null(), "a refused buy keeps no storage");
    // first buy (setup): the curve keeps the 0.02 N storage part and trades the amount
    let r = e.exec(&t, buy(qo * 97 / 100, true), "buy1", a + NIRA_STORAGE + NEAR).await?;
    let got1 = bal(t.id.clone()).await?;
    let (dep1, in1) = nira_buy(&e, &r, &t.id).await?;
    let st1 = storage().await?;
    log += &format!(
        "buy1 (setup): ok={} deposit={dep1} amount_in={in1} internal_balance={got1} quote={qo} storage={st1} settled={:?} gas={:.1}T {}\n",
        r.is_success(),
        VEnv::settled(&r),
        r.total_gas_burnt.as_gas() as f64 / 1e12,
        errs(&r)
    );
    println!("{log}");
    assert_eq!((dep1, in1), (a + NIRA_STORAGE, a), "first buy: deposit = amount + 0.02 N, traded = amount");
    assert_eq!(u(&st1["total"]), NIRA_STORAGE, "the curve now holds the account's 0.02 N for this launch");
    assert!(got1 >= qo * 97 / 100 && got1 > 0, "Nira buy credited the internal balance");
    // a later buy of the launch (no setup): the curve trades the whole deposit = the amount
    let q2: Value = e
        .worker
        .view(fac.id(), "quote_buy")
        .args_json(json!({"launch_id": "tst-1", "amount_in": a.to_string()}))
        .await?
        .json()?;
    let qo2 = if q2.is_object() { u(&q2["tokens_out"]).max(u(&q2["amount_out"])) } else { u(&q2) };
    let r = e.exec(&t, buy(qo2 * 97 / 100, false), "buy2", a + NEAR).await?;
    let got = bal(t.id.clone()).await?;
    let (dep2, in2) = nira_buy(&e, &r, &t.id).await?;
    let fee_b = e.near(e.fees.id()).await? - fees0;
    println!(
        "buy2 (no setup): ok={} deposit={dep2} amount_in={in2} internal_balance={got} quote={qo2} fee={fee_b} settled={:?} {}",
        r.is_success(),
        VEnv::settled(&r),
        errs(&r)
    );
    assert_eq!((dep2, in2), (a, a), "later buy: deposit = traded = amount");
    assert!(got >= got1 + qo2 * 97 / 100, "the second buy credited the internal balance");
    assert_eq!(fee_b, 2 * fee_of(a), "NearInFull exact fee on the amount, twice");
    // sell half (native payout)
    let s_ = got / 2;
    let qs: Value = e
        .worker
        .view(fac.id(), "quote_sell")
        .args_json(json!({"launch_id": "tst-1", "token_in": s_.to_string()}))
        .await?
        .json()?;
    let qso = if qs.is_object() {
        u(&qs["amount_out"]).max(u(&qs["near_out"])).max(u(&qs["pair_out"]))
    } else {
        u(&qs)
    };
    let sell = |min: u128| json!([{"CurveSell": {"venue": NIRA, "market": "tst-1", "amount": s_.to_string(), "min_out": min.to_string(), "gas": G.to_string()}}]);
    let r = e.exec(&t, sell(qso * 3), "sslip", NEAR).await?;
    println!("quote_sell: {qs}\nslippage sell: settled={:?} {}", VEnv::settled(&r), errs(&r));
    assert_eq!(bal(t.id.clone()).await?, got, "internal balance kept");
    let fees1 = e.near(e.fees.id()).await?;
    let n0 = e.near(&t.id).await?;
    let r = e.exec(&t, sell(qso * 97 / 100), "sell1", NEAR).await?;
    let n1 = e.near(&t.id).await?;
    let fee_s = e.near(e.fees.id()).await? - fees1;
    println!(
        "sell: ok={} native_delta={} quote={qso} fee={fee_s} settled={:?} gas={:.1}T {}",
        r.is_success(),
        n1 as i128 - n0 as i128,
        VEnv::settled(&r),
        r.total_gas_burnt.as_gas() as f64 / 1e12,
        errs(&r)
    );
    assert_eq!(bal(t.id.clone()).await?, got - s_);
    assert!(n1 + NEAR / 20 >= n0 + qso * 97 / 100, "native payout arrived");
    assert!(fee_s <= fee_of(qso * 97 / 100) && fee_s > 0, "near_out fee = 1% x min(arrived, min_out)");
    // before graduation the claim is refused by the pad (args accepted)
    let r = e
        .exec(
            &t,
            json!([{"CurveClaim": {"venue": NIRA, "action": "NiraClaimGraduated", "market": "tst-1"}}]),
            "claim",
            NEAR,
        )
        .await?;
    println!("claim_graduated_balance before graduation: {}", errs(&r));
    assert!(
        !r.receipt_failures().is_empty() && errs(&r).contains("ERR_CONFIG_NOT_VERIFIED"),
        "claim args accepted by the pad"
    );
    // negatives: min_out 0; a pair-buy msg carrying any extra key (the pad's FtBuyMessage has 5
    // fields, 2 more than the account ever sends, e.g. a recipient): a raw FtTransferCall to the pad
    // is refused before any parser (v1.7 WP1, A-01: E_RAW_TRANSFER; 1.6.0's parser: E_BAD_MSG)
    let zero = json!([{"CurveBuy": {"venue": NIRA, "market": "tst-1", "amount": "1000", "min_out": "0", "gas": G.to_string()}}]);
    fails_with(&e.exec(&t, zero, "n1", NEAR).await?, "E_BAD_OP");
    let bad = json!({"buy": {"launch_id": "tst-1", "min_tokens_out": "1", "deadline_ms": "99999999999999", "recipient": "thief.near"}});
    let raw = json!([{"FtTransferCall": {"token": "usdt.tether-token.near", "receiver_id": NIRA, "amount": "1000", "msg": bad.to_string(), "gas": G.to_string()}}]);
    fails_with(&e.exec(&t, raw, "n2", NEAR).await?, "E_RAW_TRANSFER");
    let bad = json!([{"CurveBuy": {"venue": NIRA, "market": "Tst 1", "amount": "1000", "min_out": "1", "gas": G.to_string()}}]);
    fails_with(&e.exec(&t, bad, "n3", NEAR).await?, "E_CURVE_MARKET");
    Ok(())
}

// ---------------- WP0 outcome table: the Nira NEAR buy's setup (queue-contract, 28f630ee6) ----------------
//
// Every test runs the real curve10.latedata9580.near code (8KDKBoNc, nira_env) with launch "tst-1"
// set up as venues_nira_near does. Red at 7bb743faa (NT_VENUES_WASM = its build): `setup` on a Nira
// buy is E_BAD_OP there, and every Nira buy attaches amount + 0.02 N.

const LAUNCH: &str = "tst-1";

fn nira_dex() -> Value {
    json!({"id": NIRA, "kind": {"FactoryCurve": "Nira"}})
}

/// The Nira sandbox with launch "tst-1" active (create_launch, then resume_graduation until active).
async fn nira_launch() -> Result<(VEnv, near_workspaces::Account)> {
    let (e, fac, _) = nira_env().await?;
    let creator = sub(&e.root, "creator", 50 * NEAR).await?;
    let args = json!({"launch_id": LAUNCH, "metadata": {"spec": "ft-1.0.0", "name": "Test", "symbol": "TST", "icon": "data:,",
        "reference": null, "reference_hash": null, "decimals": 6}, "max_supply": "1000000000000000",
        "buy_tax_bps": 300, "sell_tax_bps": 300, "split": {"creator_bps": 0, "dividends_bps": 10000, "buyback_bps": 0, "liquidity_bps": 0},
        "creator_funds_wallet_id": creator.id(), "expected_pair_revision": "1", "expected_platform_share_bps": 3000,
        "pair_asset_id": "near"});
    ok(creator
        .call(fac.id(), "create_launch")
        .args_json(args)
        .deposit(NearToken::from_near(3))
        .gas(near_workspaces::types::Gas::from_tgas(300))
        .transact()
        .await?)?;
    for _ in 0..12 {
        let st: Value = e
            .worker
            .view(fac.id(), "get_graduation_state")
            .args_json(json!({"launch_id": LAUNCH}))
            .await?
            .json()?;
        if st["launch_status"] == "active" {
            return Ok((e, fac));
        }
        let _ = creator
            .call(fac.id(), "resume_graduation")
            .args_json(json!({"launch_id": LAUNCH}))
            .gas(near_workspaces::types::Gas::from_tgas(300))
            .transact()
            .await?;
    }
    Err(anyhow::anyhow!("launch {LAUNCH} never became active"))
}

async fn quote_buy(e: &VEnv, fac: &near_workspaces::Account, a: u128) -> Result<u128> {
    let q: Value = e
        .worker
        .view(fac.id(), "quote_buy")
        .args_json(json!({"launch_id": LAUNCH, "amount_in": a.to_string()}))
        .await?
        .json()?;
    Ok(if q.is_object() { u(&q["tokens_out"]).max(u(&q["amount_out"])) } else { u(&q) })
}

/// The curve's storage record of `who` for the launch (null before its first buy).
async fn nira_storage(e: &VEnv, fac: &near_workspaces::Account, who: &AccountId) -> Result<Value> {
    Ok(e.worker
        .view(fac.id(), "get_storage_balance")
        .args_json(json!({"account_id": who, "launch_id": LAUNCH}))
        .await?
        .json()?)
}

/// `who`'s internal balance of the launch token at the curve.
async fn nira_bal(e: &VEnv, fac: &near_workspaces::Account, who: &AccountId) -> Result<u128> {
    let v: Value = e
        .worker
        .view(fac.id(), "get_balance")
        .args_json(json!({"launch_id": LAUNCH, "account_id": who}))
        .await?
        .json()?;
    Ok(u(&v))
}

fn nbuy(a: u128, min: u128, setup: bool) -> Value {
    json!([{"CurveBuy": {"venue": NIRA, "market": LAUNCH, "amount": a.to_string(), "min_out": min.to_string(),
        "gas": G.to_string(), "setup": setup}}])
}

async fn liquid_of(e: &VEnv, id: &AccountId) -> Result<u128> {
    let a = e.worker.view_account(id).await?;
    Ok(a.balance.as_yoctonear() - u128::from(a.storage_usage) * STORAGE_PER_BYTE)
}

/// What a refused buy must leave as it was: the curve's storage record, the internal balance, the
/// fee recipient and the day's spend.
async fn nira_untouched(
    e: &VEnv,
    fac: &near_workspaces::Account,
    t: &Ta,
) -> Result<(Value, u128, u128, u128)> {
    Ok((
        nira_storage(e, fac, &t.id).await?,
        nira_bal(e, fac, &t.id).await?,
        e.near(e.fees.id()).await?,
        e.day_spent(t).await?,
    ))
}

/// Setup on a buy the account already registered (green at 6de32dff5, red at 7bb743faa: E_BAD_OP).
/// The curve keeps its 0.02 N only from the first buy of a launch (nira_buy_near_and_q), so a second
/// buy signed with `setup` attaches amount + 0.02 and the curve trades all of it; the whole deposit
/// counts as the day's spend and the fee stays on the amount.
#[tokio::test]
async fn wp0_nira_setup_on_a_registered_buy() -> Result<()> {
    let (e, fac) = nira_launch().await?;
    let t = e.ta("nr1", 10 * NEAR, (5 * NEAR, 50 * NEAR), vec![nira_dex()]).await?;
    let a = NEAR / 2;
    let q = quote_buy(&e, &fac, a).await?;
    ok(e.exec(&t, nbuy(a, q * 97 / 100, true), "first", 2 * NEAR).await?)?;
    assert_eq!(u(&nira_storage(&e, &fac, &t.id).await?["total"]), NIRA_STORAGE);
    let (day0, fees0, bal0) =
        (e.day_spent(&t).await?, e.near(e.fees.id()).await?, nira_bal(&e, &fac, &t.id).await?);
    let q = quote_buy(&e, &fac, a + NIRA_STORAGE).await?;
    let r = e.exec(&t, nbuy(a, q * 97 / 100, true), "again", 2 * NEAR).await?;
    let (dep, traded) = nira_buy(&e, &r, &t.id).await?;
    println!(
        "registered setup buy: deposit {dep} traded {traded} settled {:?} {}",
        VEnv::settled(&r),
        errs(&r)
    );
    assert_eq!((dep, traded), (a + NIRA_STORAGE, a + NIRA_STORAGE), "the 0.02 N is traded too");
    assert_eq!(u(&nira_storage(&e, &fac, &t.id).await?["total"]), NIRA_STORAGE, "storage unchanged");
    assert!(nira_bal(&e, &fac, &t.id).await? >= bal0 + q * 97 / 100);
    assert_eq!(e.near(e.fees.id()).await? - fees0, fee_of(a), "fee on the amount");
    assert_eq!(e.day_spent(&t).await? - day0, a + NIRA_STORAGE + fee_of(a), "spend = deposit + fee");
    Ok(())
}

/// A first buy without setup and a tight min_out (green at 6de32dff5, red at 7bb743faa, which
/// attached the 0.02 N anyway and filled): the curve keeps 0.02 N of the bare amount, the rest buys
/// less than min_out and the curve refuses; the whole deposit is back, no storage is kept, no fee.
#[tokio::test]
async fn wp0_nira_first_buy_without_setup_refused() -> Result<()> {
    let (e, fac) = nira_launch().await?;
    let t = e.ta("nr2", 10 * NEAR, (5 * NEAR, 50 * NEAR), vec![nira_dex()]).await?;
    let a = NEAR / 2;
    let q = quote_buy(&e, &fac, a).await?;
    let min = q * 99 / 100;
    let short = quote_buy(&e, &fac, a - NIRA_STORAGE).await?;
    assert!(short < min, "premise: {short} (what a - 0.02 buys) < min_out {min}");
    let before = nira_untouched(&e, &fac, &t).await?;
    let l0 = liquid_of(&e, &t.id).await?;
    let r = e.exec(&t, nbuy(a, min, false), "bare", 2 * NEAR).await?;
    let deps = nira_deposits(&e, &r, &t.id).await?;
    println!("bare first buy: deposits {deps:?} settled {:?} {}", VEnv::settled(&r), errs(&r));
    assert_eq!(deps, vec![a], "the bare amount was attached");
    assert!(!r.receipt_failures().is_empty(), "the curve refused the buy");
    assert_eq!(u(&VEnv::settled(&r).expect("settled")["used"]), 0);
    assert_eq!(nira_untouched(&e, &fac, &t).await?, before, "no storage, no tokens, no fee, spend back");
    assert!(liquid_of(&e, &t.id).await? + NEAR / 100 > l0, "the deposit is back (less gas)");
    Ok(())
}

/// Free NEAR below amount + 0.02 (green at 6de32dff5, red at 7bb743faa: E_BAD_OP): the setup buy is
/// refused E_RESERVE with nothing moved; the same buy without setup (amount only) passes the reserve
/// check at the same balance and trades.
#[tokio::test]
async fn wp0_nira_setup_reserve_short() -> Result<()> {
    let (e, fac) = nira_launch().await?;
    let t = e.ta("nr3", 10 * NEAR, (5 * NEAR, 50 * NEAR), vec![nira_dex()]).await?;
    let a = NEAR / 2;
    // during `execute` the account has already bought its 300 TGas at the purchase price (1e9,
    // GAS_ALLOWANCE; measured here: a refused execute's balance fell 0.30084 N before its refund
    // landed) plus the tx's conversion (< 0.001 N): the window is half the storage part either side
    let prepay = GAS_ALLOWANCE + NEAR / 1000;
    let target = RESERVE + a + fee_of(a) + prepay + NIRA_STORAGE / 2;
    let l = liquid_of(&e, &t.id).await?;
    ok(t.owner
        .call(&t.id, "owner_withdraw")
        .args_json(json!({"token": null, "amount": (l - target).to_string(), "to": t.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(near_workspaces::types::Gas::from_tgas(50))
        .transact()
        .await?)?;
    let before = nira_untouched(&e, &fac, &t).await?;
    let l0 = liquid_of(&e, &t.id).await?;
    println!("liquid {l0} (target {target})");
    let r = e.exec(&t, nbuy(a, 1, true), "short", 2 * NEAR).await?;
    fails_with(&r, "E_RESERVE");
    assert_eq!(nira_untouched(&e, &fac, &t).await?, before, "nothing moved");
    // the unused gas comes back in a later block's refund receipt
    e.worker.fast_forward(5).await?;
    let l1 = liquid_of(&e, &t.id).await?;
    println!("refused call: liquid {l0} -> {l1}, burnt {:?}", r.total_gas_burnt);
    assert!(l1 + NEAR / 100 > l0, "only the refused call's gas: {l0} -> {l1}");
    // control: the bare amount fits the same balance
    let r = e.exec(&t, nbuy(a, 1, false), "bare", 2 * NEAR).await?;
    assert_eq!(nira_deposits(&e, &r, &t.id).await?, vec![a], "{}", errs(&r));
    assert!(r.receipt_failures().is_empty(), "{}", errs(&r));
    assert_eq!(u(&nira_storage(&e, &fac, &t.id).await?["total"]), NIRA_STORAGE);
    Ok(())
}

/// Ceiling (green at 6de32dff5, red at 7bb743faa: E_BAD_OP): max_trade = amount + 0.02 N + the fee
/// exactly. The setup buy's spend is what it attaches plus the fee, so one more yocto of amount is
/// E_CAP_TRADE (nothing moved) and the buy at the cap fills.
#[tokio::test]
async fn wp0_nira_setup_at_the_cap() -> Result<()> {
    let (e, fac) = nira_launch().await?;
    let a = NEAR / 2;
    let cap = a + NIRA_STORAGE + fee_of(a);
    let t = e.ta("nr4", 10 * NEAR, (cap, 50 * NEAR), vec![nira_dex()]).await?;
    let q = quote_buy(&e, &fac, a).await?;
    let before = nira_untouched(&e, &fac, &t).await?;
    fails_with(&e.exec(&t, nbuy(a + 1, q * 97 / 100, true), "over", cap).await?, "E_CAP_TRADE");
    assert_eq!(nira_untouched(&e, &fac, &t).await?, before, "nothing moved");
    let r = e.exec(&t, nbuy(a, q * 97 / 100, true), "at", cap).await?;
    let (dep, traded) = nira_buy(&e, &r, &t.id).await?;
    assert_eq!((dep, traded), (a + NIRA_STORAGE, a));
    assert_eq!(e.day_spent(&t).await?, cap, "the whole cap spent");
    Ok(())
}

/// Relayer fires with setup (green at 6de32dff5, red at 7bb743faa: E_BAD_OP), past
/// `side_deposits_per_target` (default 2): three fires the curve refuses (min_out above its quote)
/// each attach amount + 0.02 N, skip nothing and reopen the order with the deposit back; the fourth
/// fills, the curve keeping 0.02 N. No side target is ever recorded.
/// C70-86 Nira pin (CTO): every fire carries no StorageDeposit (`nbuy` is the CurveBuy alone; a Nira position
/// is held at the curve, C70-85 `out_held`); the filling fire settles (`order_filled`), credits the position
/// (the curve's internal balance >= min_out) and sends no `ft_transfer` to the account.
#[tokio::test]
async fn wp0_nira_relayer_setup_fires() -> Result<()> {
    let (e, fac) = nira_launch().await?;
    let t = e.ta("nr5", 10 * NEAR, (5 * NEAR, 50 * NEAR), vec![nira_dex()]).await?;
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    ok(t.owner
        .call(&t.id, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(near_workspaces::types::Gas::from_tgas(50))
        .transact()
        .await?)?;
    let auto = near_workspaces::Account::from_secret_key(t.id.clone(), sk, &e.worker);
    let a = NEAR / 5;
    let q = quote_buy(&e, &fac, a).await?;
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let pos = format!("{LAUNCH}.{NIRA}");
    let id: u64 = okr(t
        .device
        .call(&t.id, "place_order")
        .args_json(json!({"token_in": e.wrap.id(), "token_out": pos, "amount_in": a.to_string(),
            "min_out": (q * 97 / 100).to_string(), "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [NIRA]}))
        .gas(near_workspaces::types::Gas::from_tgas(30))
        .transact()
        .await?)?
    .json::<String>()?
    .parse()?;
    let fire = |min: u128| {
        auto.call(&t.id, "execute_order")
            .args_json(json!({"order_id": id.to_string(), "ops": nbuy(a, min, true), "revision": "0"}))
            .gas(near_workspaces::types::Gas::from_tgas(300))
            .transact()
    };
    let skipped =
        |r: &ExecutionFinalResult| r.logs().iter().filter(|l| l.contains("side_deposit_skipped")).count();
    for i in 0..3 {
        let r = fire(q * 3).await?;
        assert!(r.is_success(), "fire {i}: {:?}", r.failures());
        let deps = nira_deposits(&e, &r, &t.id).await?;
        println!("fire {i}: deposits {deps:?} {}", errs(&r));
        assert_eq!(deps, vec![a + NIRA_STORAGE], "fire {i}");
        assert_eq!(skipped(&r), 0, "fire {i}");
        assert!(r.logs().iter().any(|l| l.contains("order_reopened")), "fire {i}: {:?}", r.logs());
        assert!(nira_storage(&e, &fac, &t.id).await?.is_null(), "fire {i}: a refused buy keeps nothing");
        assert_eq!(ft_transfers_to(&e, &r, &t.id).await?, 0, "fire {i}: no ft_transfer to the account");
    }
    assert_eq!(nira_bal(&e, &fac, &t.id).await?, 0);
    let r = fire(q * 97 / 100).await?;
    let (dep, traded) = nira_buy(&e, &r, &t.id).await?;
    assert_eq!((dep, traded), (a + NIRA_STORAGE, a), "{}", errs(&r));
    assert_eq!(skipped(&r), 0);
    assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{:?}", r.logs());
    assert!(nira_bal(&e, &fac, &t.id).await? >= q * 97 / 100, "the position is credited at the curve");
    assert_eq!(ft_transfers_to(&e, &r, &t.id).await?, 0, "no ft_transfer to the account");
    assert_eq!(u(&nira_storage(&e, &fac, &t.id).await?["total"]), NIRA_STORAGE);
    let st: Value =
        e.worker.view(&t.id, "get_fire_state").args_json(json!({"id": id.to_string()})).await?.json()?;
    assert_eq!(st["side"], json!([]), "no side target recorded");
    Ok(())
}

/// Caller in 1.6.0 state (green at 6de32dff5, red at 7bb743faa: E_BAD_OP): an account made by the
/// published 1.6.0 code (Nira on its allowlist) hops to the build under test; its first buy of the
/// launch, signed with setup, attaches amount + 0.02 N, trades the amount and leaves the curve
/// holding 0.02 N for it; its second, without setup, attaches and trades the amount.
#[tokio::test]
async fn wp0_nira_setup_on_a_1_6_0_account() -> Result<()> {
    let (e, fac) = nira_launch().await?;
    let t = e
        .ta_with("nr6", 10 * NEAR, (5 * NEAR, 50 * NEAR), vec![nira_dex()], &out("trading_account_v1_6_0"))
        .await?;
    let v: Value = e.worker.view(&t.id, "get_config").await?.json()?;
    assert_eq!(v["version"], "1.6.0");
    let dep =
        sub(&e.root, "gdeploy2", 300 * NEAR).await?.deploy(&out("global_deployer")).await?.into_result()?;
    let hash = publish_global(&dep, &account_wasm()).await?;
    ok(t.owner
        .call(&t.id, "owner_upgrade")
        .args_json(json!({"code_hash": hash}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(near_workspaces::types::Gas::from_tgas(300))
        .transact()
        .await?)?;
    let v: Value = e.worker.view(&t.id, "get_config").await?.json()?;
    assert_eq!(v["version"], "1.7.0");
    let a = NEAR / 2;
    let q = quote_buy(&e, &fac, a).await?;
    let r = e.exec(&t, nbuy(a, q * 97 / 100, true), "first", 2 * NEAR).await?;
    let (dep1, in1) = nira_buy(&e, &r, &t.id).await?;
    assert_eq!((dep1, in1), (a + NIRA_STORAGE, a), "{}", errs(&r));
    assert_eq!(u(&nira_storage(&e, &fac, &t.id).await?["total"]), NIRA_STORAGE);
    let q = quote_buy(&e, &fac, a).await?;
    let r = e.exec(&t, nbuy(a, q * 97 / 100, false), "second", 2 * NEAR).await?;
    assert_eq!(nira_buy(&e, &r, &t.id).await?, (a, a), "{}", errs(&r));
    Ok(())
}

/// Nearrr buys read the token's own `tax_state` on chain: at 1% slippage on the POST-tax floor,
/// Standard (0.5%), 1% and 4.5% tax tokens fill with delivered >= min_out and the exact fee; a
/// token whose tax view fails (no `tax_state`) reads 0 (R2-06 owner rule): the buy goes to the
/// pad, which doesn't deliver an unknown token, and settles as used 0 / fee 0 with its lock
/// released (R2-05).
#[tokio::test]
async fn venues_nearrr_tax_levels() -> Result<()> {
    let e = venv().await?;
    let f = "nearrr-fun.near";
    import_mainnet(&e.worker, f, Some("48oZBxXPg6SyW9HwMbyXYNQnEEWUSCRxNte9DtYyTdCr")).await?;
    for x in [
        "grandpalace7442.near",
        "locker.nearrr-fun.near",
        "locker2.nearrr-fun.near",
        "lpvault.nearrr-fun.near",
    ] {
        create(&e, x).await?;
    }
    let t = e
        .ta(
            "u",
            30 * NEAR,
            (10 * NEAR, 50 * NEAR),
            vec![json!({"id": f, "kind": {"FactoryCurve": "Nearrr"}})],
        )
        .await?;
    let a = NEAR / 2;
    // (token, total post-check cut in bps as measured: Standard 0.5%, Tax buy_tax + 1%)
    for (i, (tok, cut)) in [
        ("gay-izid.nearrr-fun.near", 50u128),
        ("arcova-m6ez.nearrr-fun.near", 200),
        ("jensen-i1vg.nearrr-fun.near", 550),
    ]
    .into_iter()
    .enumerate()
    {
        import_mainnet(&e.worker, tok, None).await?;
        let ts: Value = e.worker.view(&tok.parse()?, "tax_state").await?.json()?;
        create(&e, ts["creator"].as_str().unwrap_or("x.near")).await?;
        let sb: Value = e.worker.view(&tok.parse()?, "storage_balance_bounds").await?.json()?;
        let q: Value = e
            .worker
            .view(&f.parse()?, "quote_buy_view")
            .args_json(json!({"token_id": tok, "quote_in": a.to_string()}))
            .await?
            .json()?;
        let q = u(&q[0]);
        let min = q * (10_000 - cut) / 10_000 * 99 / 100;
        let ops = json!([{"StorageDeposit": {"token": tok, "amount": sb["min"]}}, curve_g("CurveBuy", f, tok, a, min, NEARRR_OP_GAS)]);
        let fees0 = e.near(e.fees.id()).await?;
        let tgas = ceiling::fire_tgas(&ops, false);
        let r = e.exec_tgas(&t, ops, &format!("tax{i}"), a + NEAR, tgas).await?;
        let got = e.ft(&tok.parse()?, &t.id).await?;
        let cb =
            r.receipt_outcomes().iter().find(|o| o.logs.iter().any(|l| l.contains("curve_buy"))).map(|_| ());
        let _ = cb;
        println!(
            "{tok} cut={cut} ok={} delivered={got} min={min} ratio={:.4} fee={} gas={:.1}T {}",
            r.is_success(),
            got as f64 / min as f64,
            e.near(e.fees.id()).await? - fees0,
            r.total_gas_burnt.as_gas() as f64 / 1e12,
            errs(&r)
        );
        assert!(got >= min, "{tok}: delivered {got} >= min_out {min}");
        assert_eq!(e.near(e.fees.id()).await? - fees0, fee_of(a), "{tok}: exact fee");
    }
    // a Nearrr-suffixed id without a tax view: 0 tax, the pad buy is sent (no token comes back)
    let fake = install_code(&e.worker, "nope-0000.nearrr-fun.near", &out("mock_ft")).await?;
    ok(fake.call("new").args_json(json!({})).transact().await?)?;
    let n0 = e.near(&t.id).await?;
    let fees0 = e.near(e.fees.id()).await?;
    let spent0 = e.day_spent(&t).await?;
    let r = e
        .exec(
            &t,
            json!([curve_g("CurveBuy", f, fake.id().as_str(), a, 1, NEARRR_OP_GAS)]),
            "noview",
            a + NEAR,
        )
        .await?;
    // the signer (= this account) gets the unused prepaid gas back in a later block
    e.worker.fast_forward(3).await?;
    let st = VEnv::settled(&r).expect("settled");
    println!(
        "no tax view: settled={st} logs={:?}",
        r.logs().iter().filter(|l| l.contains("nearrr_tax")).collect::<Vec<_>>()
    );
    assert_eq!((st["used"].as_str(), st["fee"].as_str()), (Some("0"), Some("0")));
    assert!(!r.logs().iter().any(|l| l.contains("nearrr_tax_refused")), "a failed view reads 0");
    assert!(r.receipt_outcomes().iter().any(|o| o.executor_id.as_str() == f), "the buy reached the pad");
    assert!(q_lock(&e, &t, fake.id().as_str()).await?.is_null(), "lock released on a refused buy");
    let n1 = e.near(&t.id).await?;
    assert!(n1 + NEAR / 50 >= n0, "the NEAR never left: {}", n0 as i128 - n1 as i128);
    assert_eq!(e.near(e.fees.id()).await?, fees0);
    assert_eq!(e.day_spent(&t).await?, spent0, "spend returned");
    // an op declaring less than the whole chain: refused at execute
    let low = json!([curve_g("CurveBuy", f, "arcova-m6ez.nearrr-fun.near", a, 1, 210 * TGAS)]);
    fails_with(&e.exec(&t, low, "low", a + NEAR).await?, "E_GAS");
    Ok(())
}

/// V16-02, sandbox: a dragonpad buy (NearInFull) with a NEAR inflow landing in the same execute
/// (an unwrap of 2 wNEAR before the buy) settles as a fill with the whole fee and the spend kept;
/// the same for a Nearrr buy, whose fee follows the tokens received.
#[tokio::test]
async fn venues_inflow_is_never_a_refund() -> Result<()> {
    let e = venv().await?;
    import_mainnet(&e.worker, "dragonpad.near", Some("3gqUU3rDaJ8xw61iBwHa65ygy1BnHKLHK3Wo3GcAgCUC")).await?;
    import_mainnet(&e.worker, "ember.dragonpad.near", None).await?;
    import_mainnet(&e.worker, "nearrr-fun.near", Some("48oZBxXPg6SyW9HwMbyXYNQnEEWUSCRxNte9DtYyTdCr"))
        .await?;
    import_mainnet(&e.worker, "arcova-m6ez.nearrr-fun.near", None).await?;
    for x in [
        "lp-burn.dragonpad.near",
        "grandpalace7442.near",
        "leftcity7777.near",
        "locker2.nearrr-fun.near",
        "lpvault.nearrr-fun.near",
    ] {
        create(&e, x).await?;
    }
    let t = e
        .ta(
            "u",
            30 * NEAR,
            (10 * NEAR, 50 * NEAR),
            vec![
                json!({"id": "dragonpad.near", "kind": {"FactoryCurve": "Dragonpad"}}),
                json!({"id": "nearrr-fun.near", "kind": {"FactoryCurve": "Nearrr"}}),
            ],
        )
        .await?;
    e.wrap_for(&t, 5 * NEAR).await?;
    let a = NEAR / 2;
    for (i, (f, tok, g, reg)) in [
        ("dragonpad.near", "ember.dragonpad.near", G, "1250000000000000000000"),
        ("nearrr-fun.near", "arcova-m6ez.nearrr-fun.near", NEARRR_OP_GAS, "2210000000000000000000"),
    ]
    .into_iter()
    .enumerate()
    {
        let (fees0, spent0) = (e.near(e.fees.id()).await?, e.day_spent(&t).await?);
        let ops = json!([
            {"NearWithdraw": {"amount": (2 * NEAR).to_string()}},
            {"StorageDeposit": {"token": tok, "amount": reg}},
            curve_g("CurveBuy", f, tok, a, 1, g)
        ]);
        let tgas = ceiling::fire_tgas(&ops, false);
        if f == "nearrr-fun.near" {
            // W25 (layout §11.1, the landing term): the Nearrr buy + NearWithdraw + StorageDeposit lands at the
            // clients' attach (`ceiling::fire_tgas`: gasBudget, packages/trade/src/ops.ts:447 + executeMargin 38,
            // fee-hop.ts:40), 335 at GAS_OVERHEAD 28; its need, 325 (the op counts its plan, factory.rs:158, which
            // equals the declared NEARRR_BUY_TGAS_170 235), less 1 is E_GAS with nothing sent: no unwrap, no token
            let need = tgas - 10;
            assert_eq!((need, tgas), (323, 333), "need / attach at GAS_OVERHEAD 26");
            let (w0, f0) = (e.ft(e.wrap.id(), &t.id).await?, e.near(e.fees.id()).await?);
            let r = e.exec_tgas(&t, ops.clone(), &format!("inflow{i}-short"), a + NEAR, need - 1).await?;
            fails_with(&r, "E_GAS");
            assert_eq!(e.ft(e.wrap.id(), &t.id).await?, w0, "no unwrap below the need");
            assert_eq!(e.ft(&tok.parse()?, &t.id).await?, 0, "no token below the need");
            assert_eq!(e.near(e.fees.id()).await?, f0, "no fee below the need");
        }
        let r = e.exec_tgas(&t, ops, &format!("inflow{i}"), a + NEAR, tgas).await?;
        let st = VEnv::settled(&r).expect("settled");
        println!("{f} with a 2 N unwrap: settled={st} {}", errs(&r));
        println!(
            "CROSSING {f} buy + NearWithdraw + StorageDeposit (device) | attached {tgas} TGas | burnt {:.3} TGas in all",
            r.total_gas_burnt.as_gas() as f64 / 1e12
        );
        assert_eq!(st["used"].as_str(), Some(a.to_string().as_str()), "{f}: used");
        assert_eq!(e.near(e.fees.id()).await? - fees0, fee_of(a), "{f}: whole fee");
        assert!(e.day_spent(&t).await? >= spent0 + a, "{f}: spend kept");
        assert!(e.ft(&tok.parse()?, &t.id).await? > 0, "{f}: tokens");
    }
    Ok(())
}

/// W25 (card queue-contract, layout §11.1 "the landing term per external-call sequence", CTO 26 Nov 17:53Z): a curve
/// trade at MAX_CURVE_GAS 250. The one pad a client declares it for is Nira (packages/trade/src/venues/pads.ts:231
/// `gasTgas: 250n`, no `gas` table, so `padGas` gives 250 for both sides and both quotes, pads.ts:461, used by
/// source.ts:326); every other pad declares 30-150, Kelytra's setup 238 and Nearrr's buy 235. Nira's plan is one call
/// at the declared gas (venues/factory.rs `plan`: `payable_buy` / the sell's `fcall`, g = t.gas): run 250 + 5 + 22 +
/// 5 = 282, need 310, attach 320 (ops.ts:447 gasBudget + executeMargin 38, fee-hop.ts:40; a Nira NEAR sell pays
/// native, so no hop, `nativeCurvePayout`). The NEAR-pair sequences on the real curve (launch "tst-1"): the buy F.buy
/// → on_curve_settled, the sell F.sell → on_curve_settled. Nira's Q-pair buy (q.ft_transfer_call(F)) and sell: the
/// W34 rows at this file's end (launch "tsq-1", `nira_q_launch`).
async fn w25_nira_at_250(buy: bool) -> Result<()> {
    let (e, fac) = nira_launch().await?;
    let t =
        e.ta(if buy { "w25nb" } else { "w25ns" }, 10 * NEAR, (5 * NEAR, 50 * NEAR), vec![nira_dex()]).await?;
    let a = NEAR / 2;
    let (ops, max_in) = if buy {
        let q = quote_buy(&e, &fac, a).await?;
        (
            json!([{"CurveBuy": {"venue": NIRA, "market": LAUNCH, "amount": a.to_string(),
                "min_out": (q * 97 / 100).to_string(), "gas": (250 * TGAS).to_string(), "setup": true}}]),
            2 * NEAR,
        )
    } else {
        let q = quote_buy(&e, &fac, a).await?;
        ok(e.exec(&t, nbuy(a, q * 97 / 100, true), "first", 2 * NEAR).await?)?;
        let held = nira_bal(&e, &fac, &t.id).await?;
        let qs: Value = e
            .worker
            .view(fac.id(), "quote_sell")
            .args_json(json!({"launch_id": LAUNCH, "token_in": held.to_string()}))
            .await?
            .json()?;
        let qso = if qs.is_object() {
            u(&qs["amount_out"]).max(u(&qs["near_out"])).max(u(&qs["pair_out"]))
        } else {
            u(&qs)
        };
        (
            json!([{"CurveSell": {"venue": NIRA, "market": LAUNCH, "amount": held.to_string(),
                "min_out": (qso * 97 / 100).to_string(), "gas": (250 * TGAS).to_string()}}]),
            NEAR,
        )
    };
    let (act, cb) = (ceiling::entry_tgas("GAS_PER_ACTION"), ceiling::gas_callback());
    let need = 250 + act + cb + act + ceiling::gas_overhead();
    let attach = need + 10;
    assert_eq!((need, attach), (308, 318), "need / attach at GAS_OVERHEAD 26");
    if buy {
        assert_eq!((ceiling::exec_tgas(&ops), ceiling::client_tgas(&ops)), (need, attach), "the priced buy");
    }
    let before = nira_untouched(&e, &fac, &t).await?;
    fails_with(&e.exec_tgas(&t, ops.clone(), "w25-short", max_in, need - 1).await?, "E_GAS");
    assert_eq!(nira_untouched(&e, &fac, &t).await?, before, "nothing moved below the need");
    let r = e.exec_tgas(&t, ops, "w25", max_in, attach).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {}", r.failures(), errs(&r));
    let st = VEnv::settled(&r).expect("settled");
    assert!(u(&st["used"]) > 0, "{st}");
    let bal = nira_bal(&e, &fac, &t.id).await?;
    if buy {
        assert!(bal > before.1, "the buy credited the internal balance");
    } else {
        assert_eq!(bal, 0, "all sold");
    }
    let own: Vec<String> =
        ceiling::calls_on(&e.worker, &r, &t.id, &t.id).await?.into_iter().map(|c| c.method).collect();
    assert!(own.iter().any(|m| m == "on_curve_settled"), "{own:?}");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    let side = if buy { "buy" } else { "sell" };
    println!("CROSSING w25 Nira NEAR {side} at 250 (device) | need {need} | attached {attach} TGas | burnt {burnt:.3} TGas in all");
    assert!(burnt < attach as f64, "burnt {burnt:.3} of {attach}");
    Ok(())
}

#[tokio::test]
async fn w25_curve_250_nira_near_buy() -> Result<()> {
    w25_nira_at_250(true).await
}

#[tokio::test]
async fn w25_curve_250_nira_near_sell() -> Result<()> {
    w25_nira_at_250(false).await
}

// ---------------- W34: the Nira Q pair on the REAL curve (card queue-contract, layout §11.1) ----------------
//
// Every row runs curve10.latedata9580.near's pinned code (8KDKBoNc, nira_env) with launch "tsq-1" paired with a
// sandbox NEP-141 Q (mocks/mock-ft, 18 decimals) through the operator's own pair calls (nira_q_launch). Each row: one
// TGas under the TA's need is E_GAS with nothing moved; at the client's / executor's attach it lands, and every
// receipt's burn is printed (`BURN`), F's (the curve's) and Q's own summed.

const QLAUNCH: &str = "tsq-1";
/// 1 Q (18 decimals): the mainnet VVV pair's scale (virtual reserve 130, graduation threshold 325, min trade 0.0032;
/// mainnet buys of launch aaa-65c9e3b7 paid 0.92 and 3.71 VVV, txs 6StRrXSE… and 9XokhQUv… at 217,553,115 / 217,552,696).
const QA: u128 = 1_000_000_000_000_000_000;

async fn q_quote_buy(e: &VEnv, fac: &near_workspaces::Account, a: u128) -> Result<u128> {
    let q: Value = e
        .worker
        .view(fac.id(), "quote_buy")
        .args_json(json!({"launch_id": QLAUNCH, "amount_in": a.to_string()}))
        .await?
        .json()?;
    Ok(if q.is_object() { u(&q["tokens_out"]).max(u(&q["amount_out"])) } else { u(&q) })
}

/// `who`'s internal balance of launch "tsq-1" at the curve.
async fn q_pos(e: &VEnv, fac: &near_workspaces::Account, who: &AccountId) -> Result<u128> {
    let v: Value = e
        .worker
        .view(fac.id(), "get_balance")
        .args_json(json!({"launch_id": QLAUNCH, "account_id": who}))
        .await?
        .json()?;
    Ok(u(&v))
}

fn q_buy(q: &AccountId, a: u128, min: u128) -> Value {
    json!({"CurveBuy": {"venue": NIRA, "market": QLAUNCH, "quote": q, "amount": a.to_string(),
        "min_out": min.to_string(), "gas": (250 * TGAS).to_string()}})
}

/// The Nira sandbox with Q (mocks/mock-ft) and launch "tsq-1" paired with it, active.
async fn nira_q() -> Result<(VEnv, near_workspaces::Account, near_workspaces::Contract)> {
    let (e, fac, mut log) = nira_env().await?;
    let q = sub(&e.root, "qft", 20 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(q.call("new").transact().await?)?;
    log += &nira_q_launch(&e, &fac, q.id(), QLAUNCH).await?;
    println!("{log}");
    Ok((e, fac, q))
}

/// What a refused Q-pair trade must leave as it was: the account's Q, the curve's Q, the position, the day's spend.
async fn q_moved(
    e: &VEnv,
    fac: &near_workspaces::Account,
    q: &AccountId,
    t: &Ta,
) -> Result<(u128, u128, u128, u128)> {
    Ok((e.ft(q, &t.id).await?, e.ft(q, fac.id()).await?, q_pos(e, fac, &t.id).await?, e.day_spent(t).await?))
}

/// Every receipt in `rows` that `who` ran succeeded.
fn all_ok(rows: &[(String, String, f64, f64, String)], who: &str) -> bool {
    rows.iter().filter(|r| r.0 == who).all(|r| !r.4.starts_with("Failure"))
}

/// W34 (c): a device Q-pair buy from a held Q, `CurveBuy{quote: Q}` = q.ft_transfer_call(F) → on_swap_settled
/// (venues/factory.rs:517-531, one call at the op's 250). A client signs it: a 1.7.0 account plans a Q-quoted token as
/// a Chain, and when the Chain refuses the pair (ChainUnavailable) the same legs run as two transactions
/// (packages/trade/src/two-leg.ts:897-926 `viaQ`, :553-566 the plain leg 2), whose step 2 is this execute
/// (two-leg.ts:1725-1736: `side: "buy", pairToken: Qt`, mapped to `CurveBuy{quote: Q}`, ops.ts:422-430). Need 250 + 5 +
/// 22 + 5 + GAS_OVERHEAD 28 = 310, attach 320 (no registration: a Nira position is the curve's). The account's first
/// buy of the launch (the curve takes its registration fee in Q).
#[tokio::test]
async fn w34_nira_q_pair_device_buy_from_held_q() -> Result<()> {
    let (e, fac, q) = nira_q().await?;
    let t = e.ta("w34qb", 10 * NEAR, (5 * NEAR, 50 * NEAR), vec![nira_dex()]).await?;
    ok(q.call("mint").args_json(json!({"account_id": &t.id, "amount": QA.to_string()})).transact().await?)?;
    let quoted = q_quote_buy(&e, &fac, QA).await?;
    let ops = json!([q_buy(q.id(), QA, quoted * 97 / 100)]);
    let (need, attach) = (ceiling::exec_tgas(&ops), ceiling::client_tgas(&ops));
    assert_eq!((need, attach), (308, 318), "need / attach at GAS_OVERHEAD 26");
    let before = q_moved(&e, &fac, q.id(), &t).await?;
    let r = e.exec_tgas(&t, ops.clone(), "w34qb-short", NEAR, need - 1).await?;
    fails_with(&r, "E_GAS");
    assert_eq!(q_moved(&e, &fac, q.id(), &t).await?, before, "nothing moved below the need");
    let r = e.exec_tgas(&t, ops, "w34qb", NEAR, attach).await?;
    let rows = receipt_rows(&e, &r, &t.id).await?;
    println!(
        "{}",
        burn_table(
            &format!("w34 (c) Q-pair device buy at the attach {attach}"),
            &rows,
            NIRA,
            q.id().as_str()
        )
    );
    assert!(all_ok(&rows, NIRA) && all_ok(&rows, q.id().as_str()), "a receipt failed inside the leg");
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {}", r.failures(), errs(&r));
    let st = VEnv::settled(&r).expect("settled");
    let got = q_pos(&e, &fac, &t.id).await?;
    assert!(got >= quoted * 97 / 100, "the position credited: {got} of {quoted}; {st}");
    assert_eq!(e.ft(q.id(), &t.id).await?, before.0 - u(&st["used"]), "Q left the account as used: {st}");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!("CROSSING w34 Nira Q-pair buy from held Q (device, real curve) | need {need} | attached {attach} TGas | burnt {burnt:.3} TGas in all");
    assert!(burnt < attach as f64);
    Ok(())
}

/// W34 (b): a device Q-pair sell, the intents sell's leg 1 (packages/trade/src/intents-plan.ts:109-125 `client.quote({side:
/// "sell", pairToken: Q})`). The client's op list (packages/trade/src/ops.ts mapCurveRoute :375-386): the leg's
/// storage, Q's NEP-145 minimum for a Q payout (venues/source.ts:247-262 `storageFor`), as a StorageDeposit unless the
/// account reads registered on Q; no output registration on a device execute (`outputStorageRequired` is a fire's /
/// Chain's); then `CurveSell{quote: Q}` at 250 (the TA's plan, venues/factory.rs:536-555: one call, F.sell, settled by
/// the Q balance it measures). Sequence: Q.storage_deposit; F.sell → on_curve_settled. Need 10 + 5 + 250 + 5 + 22 + 5 +
/// 28 = 325, attach 335. The account here holds Q (it bought with it), so Q refunds the deposit; the call runs the same.
#[tokio::test]
async fn w34_nira_q_pair_device_sell() -> Result<()> {
    let (e, fac, q) = nira_q().await?;
    let t = e.ta("w34qs", 10 * NEAR, (5 * NEAR, 50 * NEAR), vec![nira_dex()]).await?;
    ok(q.call("mint").args_json(json!({"account_id": &t.id, "amount": QA.to_string()})).transact().await?)?;
    let quoted = q_quote_buy(&e, &fac, QA).await?;
    let buy = json!([q_buy(q.id(), QA, quoted * 97 / 100)]);
    ok(e.exec_tgas(&t, buy.clone(), "w34qs-buy", NEAR, ceiling::client_tgas(&buy)).await?)?;
    let held = q_pos(&e, &fac, &t.id).await?;
    assert!(held > 0, "the position to sell");
    let qs: Value = e
        .worker
        .view(fac.id(), "quote_sell")
        .args_json(json!({"launch_id": QLAUNCH, "token_in": held.to_string()}))
        .await?
        .json()?;
    let qso = if qs.is_object() {
        u(&qs["amount_out"]).max(u(&qs["pair_out"])).max(u(&qs["near_out"]))
    } else {
        u(&qs)
    };
    assert!(qso > 0, "quote_sell: {qs}");
    let b: Value = e.worker.view(q.id(), "storage_balance_bounds").await?.json()?;
    let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": b["min"]}},
        {"CurveSell": {"venue": NIRA, "market": QLAUNCH, "quote": q.id(), "amount": held.to_string(),
        "min_out": (qso * 97 / 100).to_string(), "gas": (250 * TGAS).to_string()}}]);
    let (act, cb) = (ceiling::entry_tgas("GAS_PER_ACTION"), ceiling::gas_callback());
    let need = 10 + act + 250 + act + cb + act + ceiling::gas_overhead();
    let attach = need + 10;
    assert_eq!(
        (need, attach),
        (323, 333),
        "layout §11.1: the curve's 250 + Q's registration, at GAS_OVERHEAD 26"
    );
    let before = q_moved(&e, &fac, q.id(), &t).await?;
    let r = e.exec_tgas(&t, ops.clone(), "w34qs-short", NEAR, need - 1).await?;
    fails_with(&r, "E_GAS");
    assert_eq!(q_moved(&e, &fac, q.id(), &t).await?, before, "nothing moved below the need");
    let r = e.exec_tgas(&t, ops, "w34qs", NEAR, attach).await?;
    let rows = receipt_rows(&e, &r, &t.id).await?;
    println!(
        "{}",
        burn_table(
            &format!("w34 (b) Q-pair device sell at the attach {attach}"),
            &rows,
            NIRA,
            q.id().as_str()
        )
    );
    assert!(all_ok(&rows, NIRA) && all_ok(&rows, q.id().as_str()), "a receipt failed inside the leg");
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {}", r.failures(), errs(&r));
    let st = VEnv::settled(&r).expect("settled");
    assert_eq!(q_pos(&e, &fac, &t.id).await?, 0, "all sold: {st}");
    assert!(e.ft(q.id(), &t.id).await? >= before.0 + qso * 97 / 100, "the Q payout arrived: {st}");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!("CROSSING w34 Nira Q-pair sell + Q's StorageDeposit (device, real curve) | need {need} | attached {attach} TGas | burnt {burnt:.3} TGas in all");
    assert!(burnt < attach as f64);
    Ok(())
}

/// W34, the curve's largest Q-pair buy: the curve refuses any buy past the launch's graduation capacity (`quote_buy` of
/// 400 Q on a fresh launch: ERR_GRADUATION_CAPACITY, run 1), so the largest is `get_graduation_capacity`'s
/// `max_gross_input` (mainnet aaa-65c9e3b7, read 26 Nov: 330.41 VVV), the buy that fills the reserve to the
/// threshold, where F's own work could change most. The device form at the client's attach 320
/// (the same 250 leg as the continuation's): it must land with no receipt failed inside F or Q; every receipt is printed.
#[tokio::test]
async fn w34_nira_q_pair_buy_at_max_gross_input() -> Result<()> {
    let (e, fac, q) = nira_q().await?;
    let t = e.ta("w34qg", 10 * NEAR, (5 * NEAR, 50 * NEAR), vec![nira_dex()]).await?;
    let cap: Value = e
        .worker
        .view(fac.id(), "get_graduation_capacity")
        .args_json(json!({"launch_id": QLAUNCH}))
        .await?
        .json()?;
    println!("graduation capacity: {cap}");
    let a = u(&cap["max_gross_input"]);
    assert!(a > 300 * QA, "{cap}");
    ok(q.call("mint").args_json(json!({"account_id": &t.id, "amount": a.to_string()})).transact().await?)?;
    let quoted = q_quote_buy(&e, &fac, a).await?;
    println!("quote_buy {a}: {quoted}");
    let ops = json!([q_buy(q.id(), a, (quoted * 97 / 100).max(1))]);
    let attach = ceiling::client_tgas(&ops);
    let r = e.exec_tgas(&t, ops, "w34qg", NEAR, attach).await?;
    let rows = receipt_rows(&e, &r, &t.id).await?;
    println!(
        "{}",
        burn_table(
            &format!("w34 Q-pair buy at max_gross_input at the attach {attach}"),
            &rows,
            NIRA,
            q.id().as_str()
        )
    );
    let st: Value = e
        .worker
        .view(fac.id(), "get_graduation_state")
        .args_json(json!({"launch_id": QLAUNCH}))
        .await?
        .json()?;
    println!(
        "after: settled={:?} position={} Q left={} graduation={}",
        VEnv::settled(&r),
        q_pos(&e, &fac, &t.id).await?,
        e.ft(q.id(), &t.id).await?,
        st.to_string().chars().take(300).collect::<String>()
    );
    assert!(all_ok(&rows, NIRA) && all_ok(&rows, q.id().as_str()), "a receipt failed inside the leg");
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {}", r.failures(), errs(&r));
    Ok(())
}

/// The 1Click staging of tests/v170_routes.rs (`list_buy_cont` and what it uses), here because a test file is its
/// own crate: the test 1Click key, a signed EXACT_INPUT quote wNEAR -> Q (Env's MEME) delivering `qa`, funded into
/// intents.near as an IntentsSwap with the continuation terms `cont`.
mod w34_oneclick {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::Map;

    pub const H: u64 = 3_600_000_000_000;

    fn civil(z: i64) -> (i64, u32, u32) {
        let z = z + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        (yoe + era * 400 + i64::from(m <= 2), m, d)
    }

    fn iso(ns: u64) -> String {
        let s = ns / 1_000_000_000;
        let (y, m, d) = civil((s / 86_400) as i64);
        let r = s % 86_400;
        format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", r / 3600, r / 60 % 60, r % 60)
    }

    fn stable(m: &Map<String, Value>) -> String {
        let mut ks: Vec<&String> = m.keys().collect();
        ks.sort();
        let body: Vec<String> = ks
            .iter()
            .map(|k| {
                format!("{}:{}", serde_json::to_string(k).unwrap(), serde_json::to_string(&m[*k]).unwrap())
            })
            .collect();
        format!("{{{}}}", body.join(","))
    }

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[11u8; 32])
    }

    fn pk_str(sk: &SigningKey) -> String {
        format!("ed25519:{}", bs58::encode(sk.verifying_key().to_bytes()).into_string())
    }

    fn sign(sk: &SigningKey, s: &str) -> String {
        use sha2::Digest;
        let msg = bs58::encode(sha2::Sha256::digest(s.as_bytes())).into_string();
        format!("ed25519:{}", bs58::encode(sk.sign(msg.as_bytes()).to_bytes()).into_string())
    }

    pub async fn install_intents(env: &Env) -> Result<AccountId> {
        let c = install_mainnet(&env.worker, "intents.near").await?;
        ok(c.call("new")
            .args_json(json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()}, "roles": {}}}))
            .gas(near_workspaces::types::Gas::from_tgas(100))
            .transact()
            .await?)?;
        ok(env
            .root
            .call(env.wrap.id(), "storage_deposit")
            .args_json(json!({"account_id": c.id()}))
            .deposit(NearToken::from_millinear(125))
            .transact()
            .await?)?;
        Ok(c.id().clone())
    }

    pub async fn mt_balance(
        env: &Env,
        intents: &AccountId,
        who: &AccountId,
        token: &AccountId,
    ) -> Result<u128> {
        let v: String = env
            .worker
            .view(intents, "mt_balance_of")
            .args_json(json!({"account_id": who, "token_id": format!("nep141:{token}")}))
            .await?
            .json()?;
        Ok(v.parse()?)
    }

    pub async fn list_buy_cont(
        env: &Env,
        intents: &AccountId,
        u: &User,
        rid: &str,
        cont: Value,
        qa: u128,
    ) -> Result<String> {
        let ta = u.account.clone();
        for who in [&ta, intents] {
            ok(env
                .meme
                .call("mint")
                .args_json(json!({"account_id": who, "amount": "0"}))
                .transact()
                .await?)?;
        }
        ok(u.owner
            .call(&ta, "owner_set_oneclick_config")
            .args_json(json!({"keys": [pk_str(&key())], "max_slippage_bps": 300, "intents": intents}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
            .await?)?;
        let now = env.now_ns().await?;
        let quote = json!({
            "dry": false, "swapType": "EXACT_INPUT", "depositType": "INTENTS",
            "originAsset": format!("nep141:{}", env.wrap.id()), "destinationAsset": format!("nep141:{}", env.meme.id()),
            "amount": NEAR.to_string(), "amountIn": NEAR.to_string(),
            "refundTo": ta, "refundType": "INTENTS", "recipient": ta, "recipientType": "INTENTS",
            "slippageTolerance": 100, "minAmountOut": (qa * 99 / 100).to_string(), "amountOut": qa.to_string(),
            "amountInUsd": "5.00", "amountOutUsd": "4.97", "deadline": iso(now + 73 * H), "timestamp": iso(now),
            "depositAddress": "ab".repeat(32), "depositMemo": null, "customRecipientMsg": null});
        let s = stable(quote.as_object().unwrap());
        let sig = sign(&key(), &s);
        let op = json!({"IntentsSwap": {"signed_quote": s, "signature": sig, "q": env.meme.id(), "cont": cont,
            "cont_deadline_ns": (now + 600_000_000_000).to_string()}});
        let r = env
            .exec(&u.device, &ta, json!([{"NearDeposit": {"amount": NEAR.to_string()}}, op]), rid, 3 * NEAR)
            .await?;
        if !(r.is_success() && r.receipt_failures().is_empty()) {
            anyhow::bail!("the IntentsSwap failed: {:?}", r.failures());
        }
        let route: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": rid})).await?.json()?;
        assert_eq!(route["state"], "Funded");
        Ok(route["cont_id"].as_str().unwrap().to_string())
    }
}

/// W34 (a): the continuation Q-pair leg on the real curve: v170_routes.rs `w31_cont_nira_q_pair_leg_at_the_executor_attach`
/// with its mock F swapped for curve10 (launch "tsq-1" paired with Env's MEME as Q). A 1Click buy of a Q-quoted Nira
/// launch plans leg 2 as `client.quote(pairToken: Q)` (packages/trade/src/intents-plan.ts:192-197), `CurveBuy{quote:
/// Q}` (ops.ts:422-430), fired as [IntentsPull, CurveBuy]: intents.ft_withdraw → on_cont_pulled → q.ft_transfer_call(F)
/// → on_cont_swapped. The executor attaches continuationGasTgas(ta, "pull", swap, false) + executeMargin
/// (services/executor/src/continuation.ts:328, packages/trade/src/route-exec.ts:413-430): 138 + 250 = 388 at
/// GAS_OVERHEAD 28, the TA's need exactly. One TGas less is E_GAS with nothing pulled; at it the route is Done and the
/// account holds the position at the curve.
#[tokio::test]
async fn w34_cont_nira_q_pair_leg_real_curve_at_the_executor_attach() -> Result<()> {
    use near_workspaces::types::{Gas, KeyType, SecretKey};
    let wasm = std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"));
    let env = Env::new_with_dexes(wasm, None, vec![nira_dex()]).await?;
    let ve = VEnv {
        worker: env.worker.clone(),
        root: env.root.clone(),
        wrap: env.wrap.clone(),
        fees: env.fees.clone(),
    };
    let (ve, fac, mut log) = nira_env_on(ve).await?;
    let meme = env.meme.id().clone();
    log += &nira_q_launch(&ve, &fac, &meme, QLAUNCH).await?;
    println!("{log}");
    let intents = w34_oneclick::install_intents(&env).await?;
    let u = env.user("w34cn", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    let pos = format!("{QLAUNCH}.{NIRA}");
    let cont = json!({"token_out": &pos, "dexes": [NIRA], "min_final": "1"});
    let cont_id = w34_oneclick::list_buy_cont(&env, &intents, &u, "w34n", cont, QA).await?;
    // 1Click delivers the quoted Q into the account's intents balance
    let solver = sub(&env.root, "solver", 5 * NEAR).await?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": solver.id(), "amount": QA.to_string()}))
        .transact()
        .await?)?;
    ok(solver
        .call(&meme, "ft_transfer_call")
        .args_json(json!({"receiver_id": &intents, "amount": QA.to_string(), "msg": &ta}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let relayer = near_workspaces::Account::from_secret_key(ta.clone(), sk, &env.worker);
    let quoted = q_quote_buy(&ve, &fac, QA).await?;
    let ops = json!([{"IntentsPull": {"token": &meme, "amount": QA.to_string()}}, q_buy(&meme, QA, quoted * 97 / 100)]);
    let (cb, act) = (ceiling::entry_tgas("GAS_CHAIN_CB"), ceiling::entry_tgas("GAS_ACTION"));
    let verifier = ceiling::entry_tgas("GAS_FUND") - cb - act;
    let attach = verifier + cb + 250 + cb + 2 * act + ceiling::gas_overhead() + 10;
    assert_eq!(attach, 136 + 250, "the executor's attach is 136 + the leg at GAS_OVERHEAD 26");
    let fire = |tgas: u64| {
        relayer
            .call(&ta, "execute_order")
            .args_json(json!({"order_id": &cont_id, "ops": &ops}))
            .gas(Gas::from_tgas(tgas))
            .transact()
    };
    let r = fire(attach - 1).await?;
    fails_with(&r, "E_GAS");
    assert_eq!(env.ft_balance(&meme, &ta).await?, 0, "nothing pulled below the need");
    assert_eq!(w34_oneclick::mt_balance(&env, &intents, &ta, &meme).await?, QA, "the Q still in intents");
    assert_eq!(q_pos(&ve, &fac, &ta).await?, 0, "no position below the need");
    let curve_q0 = env.ft_balance(&meme, fac.id()).await?;
    let r = fire(attach).await?;
    let rows = receipt_rows(&ve, &r, &ta).await?;
    println!(
        "{}",
        burn_table(
            &format!("w34 (a) continuation Q-pair leg at the executor's attach {attach}"),
            &rows,
            NIRA,
            meme.as_str()
        )
    );
    assert!(all_ok(&rows, NIRA) && all_ok(&rows, meme.as_str()), "a receipt failed inside the leg");
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    let route: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": "w34n"})).await?.json()?;
    assert_eq!((route["state"].as_str(), route["pending"].as_bool()), (Some("Done"), Some(false)), "{route}");
    assert_eq!(env.ft_balance(&meme, fac.id()).await? - curve_q0, QA, "the curve took the whole Q");
    assert_eq!(env.ft_balance(&meme, &ta).await?, 0, "no Q left on the account");
    let got = q_pos(&ve, &fac, &ta).await?;
    assert!(got >= quoted * 97 / 100, "the position credited at the curve: {got} of {quoted}");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!("CROSSING w34 continuation pull + Nira Q-pair 250 (relayer, real curve) | need {attach} | attached {attach} TGas | burnt {burnt:.3} TGas in all");
    assert!(burnt < attach as f64, "burnt {burnt:.3} of {attach}");
    Ok(())
}
