//! v1.6 taxed tokens (venues/tax.rs): a 24/7 order fire whose output token taxes transfers after
//! the DEX's min_out check is gated on the token's REAL tax view (mainnet code + state of
//! jensen.nearrr-fun.near, Tax mode 50 = 150 bps delivered short; measured in tax_probe).
//! The DEX is an allowlisted account without code: a passing gate forwards the swap (it fails there
//! and wrap refunds), a refusing gate never sends it. Both reopen the order; only the refusal logs
//! `tax_gate_refused`.
mod venues_common;
use anyhow::{anyhow, Result};
use integration_tests::*;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::AccountId;
use serde_json::{json, Value};
use venues_common::*;

const TOK: &str = "jensen.nearrr-fun.near";

/// venues/tax.rs GAS_TAX_GATE_CB of the TA under test, TGas: ta-chain-gas.json's 1.7.0 GATE_EXTRA_TGAS (pinned to tax.rs
/// by the TA crate's chain_gas_file.rs) less the tax view 5 and two action fees (WP5b Q-E: 30 - 15 = 15, was 10);
/// NT_TAX_GATE_CB for another build's wasm (a red run on 35336a92c sets 8).
fn tax_gate_cb() -> f64 {
    std::env::var("NT_TAX_GATE_CB").map_or_else(
        |_| {
            let f: Value =
                serde_json::from_str(include_str!("../../ta-chain-gas.json")).expect("ta-chain-gas.json");
            (f["1.7.0"]["GATE_EXTRA_TGAS"].as_u64().expect("1.7.0 GATE_EXTRA_TGAS") - 5 - 2 * 5) as f64
        },
        |v| v.parse().expect("NT_TAX_GATE_CB"),
    )
}

async fn install_taxed(e: &VEnv) -> Result<AccountId> {
    use base64::Engine;
    let path = format!("{}/fixtures/venues/{TOK}.state.json", env!("CARGO_MANIFEST_DIR"));
    let v: Value = match std::fs::read(&path) {
        Ok(b) => serde_json::from_slice(&b)?,
        Err(_) => {
            let body = json!({"jsonrpc": "2.0", "id": 1, "method": "query", "params": {"request_type": "view_state",
                "finality": "final", "account_id": TOK, "prefix_base64": ""}});
            let v: Value = reqwest::Client::new()
                .post("https://free.rpc.fastnear.com")
                .json(&body)
                .send()
                .await?
                .json()
                .await?;
            let r = v.get("result").cloned().ok_or_else(|| anyhow!("view_state: {v}"))?;
            std::fs::write(&path, serde_json::to_vec(&r)?)?;
            r
        }
    };
    let c = install_code(&e.worker, TOK, &mainnet_code(TOK).await?).await?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut p = e.worker.patch(c.id());
    for kv in v["values"].as_array().ok_or_else(|| anyhow!("bad state"))? {
        p = p.state(
            &b64.decode(kv["key"].as_str().unwrap_or(""))?,
            &b64.decode(kv["value"].as_str().unwrap_or(""))?,
        );
    }
    p.transact().await?;
    Ok(c.id().clone())
}

fn rhea_msg(wrap: &AccountId, out: &AccountId, amount: u128, min_out: u128) -> String {
    json!({"force": 0, "actions": [{"pool_id": 1, "token_in": wrap, "token_out": out,
        "amount_in": amount.to_string(), "amount_out": "0", "min_amount_out": min_out.to_string()}],
        "skip_unwrap_near": true})
    .to_string()
}

#[tokio::test]
async fn taxed_output_order_is_gated_on_the_real_tax_view() -> Result<()> {
    let e = venv().await?;
    let tok = install_taxed(&e).await?;
    let tax: Value = e.worker.view(&tok, "tax_state").await?.json()?;
    assert_eq!((tax["mode"].as_str(), tax["buy_tax_bps"].as_u64()), (Some("Tax"), Some(50)), "pinned state");
    let dex = sub(&e.root, "fakedex", NEAR).await?;
    // registered on wrap, so wrap forwards ft_on_transfer to it (which fails: no code)
    ok(dex
        .call(e.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    let t = e
        .ta("tx", 10 * NEAR, (5 * NEAR, 10 * NEAR), vec![json!({"id": dex.id(), "kind": "RheaClassic"})])
        .await?;
    e.wrap_for(&t, 2 * NEAR).await?;
    let floor: u128 = 1_000_000_000_000_000_000_000; // order.min_out (post-tax floor)
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let r = t
        .device
        .call(&t.id, "place_order")
        .args_json(json!({"token_in": e.wrap.id(), "token_out": tok, "amount_in": NEAR.to_string(),
            "min_out": floor.to_string(), "trigger_meta": "", "expires_at_ns": exp.to_string(), "dexes": [dex.id()]}))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?;
    let id: String = okr(r)?.json()?;
    let fire = |min_out: u128| {
        json!([{"FtTransferCall": {"token": e.wrap.id(), "receiver_id": dex.id(), "amount": NEAR.to_string(),
            "msg": rhea_msg(e.wrap.id(), &tok, NEAR, min_out), "gas": (100 * TGAS).to_string()}}])
    };
    let w0 = e.ft(e.wrap.id(), &t.id).await?;

    // A: msg min_out == the floor -> the TA would get floor x 0.985: refused before any swap
    let r = t
        .device
        .call(&t.id, "execute_order")
        .args_json(json!({"order_id": id, "ops": fire(floor), "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    let logs = r.logs().join("\n");
    assert!(logs.contains("\"tax_gate_refused\"") && logs.contains("\"tax_bps\":150"), "{logs}");
    // v1.7 (WP1, X-13): the refusal names its reason
    assert!(logs.contains("\"reason\":\"tax\""), "{logs}");
    assert!(logs.contains("\"order_reopened\""), "{logs}");
    assert!(!r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()), "swap must not be sent");
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, w0, "nothing moved");

    // B: msg min_out = ceil(floor / 0.985) - 1 -> still refused (edge)
    let need = (floor * 10_000).div_ceil(9_850);
    let r = t
        .device
        .call(&t.id, "execute_order")
        .args_json(json!({"order_id": id, "ops": fire(need - 1), "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(r.logs().join("\n").contains("\"tax_gate_refused\""));

    // C: msg min_out = ceil(floor / 0.985) -> the gate passes and forwards the swap to the DEX
    // (no code there: wrap refunds, the order reopens as a provable wrap refund)
    let r = t
        .device
        .call(&t.id, "execute_order")
        .args_json(json!({"order_id": id, "ops": fire(need), "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    let logs = r.logs().join("\n");
    assert!(!logs.contains("tax_gate_refused"), "{logs}");
    assert!(
        r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()),
        "the swap reached the DEX after the gate"
    );
    assert!(logs.contains("\"order_reopened\""), "{logs}");
    assert_eq!(e.ft(e.wrap.id(), &t.id).await?, w0, "refunded");

    // C2: a gated fire at the Rhea op maximum (200 TGas): op 200 + action 5 + settle callback GAS_CALLBACK 22 + 5 + gate
    // GATE_EXTRA_TGAS 34 (this template's view at 5) = 266, need 294; W24 + W27: the executor attaches 319 (fire_tgas,
    // gated: the gate at the max view gas, 49), past 300 (layout §11.1): the swap is forwarded
    let at_max = json!([{"FtTransferCall": {"token": e.wrap.id(), "receiver_id": dex.id(), "amount": NEAR.to_string(),
        "msg": rhea_msg(e.wrap.id(), &tok, NEAR, need), "gas": (200 * TGAS).to_string()}}]);
    let r = t
        .device
        .call(&t.id, "execute_order")
        .args_json(json!({"order_id": id, "ops": &at_max, "revision": "0"}))
        .gas(Gas::from_tgas(ceiling::fire_tgas(&at_max, true)))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    assert!(r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()), "forwarded at max op gas");
    println!("gated fire at 200 TGas op gas: burnt {:.1} TGas", r.total_gas_burnt.as_gas() as f64 / 1e12);

    // D: device execute is not gated (DR-1: the client sizes the msg)
    let r = e.exec(&t, fire(floor), "dev1", 2 * NEAR).await?;
    assert!(!r.logs().join("\n").contains("tax_gate_refused"));
    assert!(r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()));
    println!("gated fire gas burnt: {:.1} TGas", r.total_gas_burnt.as_gas() as f64 / 1e12);
    Ok(())
}

/// C70-40: a tax-gated order fire with a builder: refused by the gate, nothing charged; past the gate the swap is
/// forwarded and its settle (a refund here, the fake DEX) gets the builder's gas, nothing charged on a refund.
#[tokio::test]
async fn c70_40_gated_fire_with_a_builder() -> Result<()> {
    let e = venv().await?;
    let tok = install_taxed(&e).await?;
    let dex = sub(&e.root, "fakedex", NEAR).await?;
    ok(dex
        .call(e.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    let t = e
        .ta("txb", 10 * NEAR, (5 * NEAR, 10 * NEAR), vec![json!({"id": dex.id(), "kind": "RheaClassic"})])
        .await?;
    let p = e.approved_builder(&t, "partner", 1_000).await?;
    e.wrap_for(&t, 2 * NEAR).await?;
    let floor: u128 = 1_000_000_000_000_000_000_000;
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let r = t
        .device
        .call(&t.id, "place_order")
        .args_json(json!({"token_in": e.wrap.id(), "token_out": tok, "amount_in": NEAR.to_string(),
            "min_out": floor.to_string(), "trigger_meta": "", "expires_at_ns": exp.to_string(), "dexes": [dex.id()],
            "builder": {"b": p.id(), "f": 1_000}}))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?;
    let id: String = okr(r)?.json()?;
    let fire = |min_out: u128| {
        json!([{"FtTransferCall": {"token": e.wrap.id(), "receiver_id": dex.id(), "amount": NEAR.to_string(),
            "msg": rhea_msg(e.wrap.id(), &tok, NEAR, min_out), "gas": (100 * TGAS).to_string()}}])
    };
    let p0 = e.near(p.id()).await?;
    let r = t
        .device
        .call(&t.id, "execute_order")
        .args_json(json!({"order_id": id, "ops": fire(floor), "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    assert!(r.logs().join("\n").contains("\"tax_gate_refused\""));
    let need = (floor * 10_000).div_ceil(9_850);
    let r = t
        .device
        .call(&t.id, "execute_order")
        .args_json(json!({"order_id": id, "ops": fire(need), "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    assert!(r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()), "past the gate");
    assert!(
        r.receipt_failures().iter().all(|o| o.executor_id == *dex.id() || o.executor_id != t.id),
        "{:?}",
        r.receipt_failures()
    );
    assert!(r.logs().join("\n").contains("\"order_reopened\""));
    assert_eq!(e.near(p.id()).await?, p0, "a refund charges nothing");
    settle_gas_row("tax-gated fire, refund (on_swap_settled)", &r, "settled", 11.0, 0);
    Ok(())
}

/// Card queue-contract, the gas-fit pass (the 30% rule at the ceiling): the gated fire above with a builder, past
/// the gate, at 1,024 stored orders (copies of the gated order and its builder record) and 256 seen ids of 64 B.
/// `GASFIT` rows, each held to the rule: the settle the gate sends (tax.rs:476, `on_swap_settled`, budget
/// GAS_CALLBACK + GAS_BUILDER) and `on_tax_gate`'s own burn (its budget GAS_TAX_GATE_CB; red at 35336a92c, where
/// it was 8).
#[tokio::test]
async fn gas_fit_gated_settle_at_the_ceiling() -> Result<()> {
    let e = venv().await?;
    let tok = install_taxed(&e).await?;
    let dex = sub(&e.root, "fakedex", NEAR).await?;
    ok(dex
        .call(e.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    let t = e
        .ta("txc", 40 * NEAR, (5 * NEAR, 10 * NEAR), vec![json!({"id": dex.id(), "kind": "RheaClassic"})])
        .await?;
    let p = e.approved_builder(&t, "partner", 1_000).await?;
    e.wrap_for(&t, 2 * NEAR).await?;
    let floor: u128 = 1_000_000_000_000_000_000_000;
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let r = t
        .device
        .call(&t.id, "place_order")
        .args_json(json!({"token_in": e.wrap.id(), "token_out": tok, "amount_in": NEAR.to_string(),
            "min_out": floor.to_string(), "trigger_meta": "x".repeat(256), "expires_at_ns": exp.to_string(),
            "dexes": [dex.id()], "builder": {"b": p.id(), "f": 1_000}}))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?;
    let id: String = okr(r)?.json()?;
    let need = (floor * 10_000).div_ceil(9_850);
    let ops = json!([{"FtTransferCall": {"token": e.wrap.id(), "receiver_id": dex.id(), "amount": NEAR.to_string(),
        "msg": rhea_msg(e.wrap.id(), &tok, NEAR, need), "gas": (100 * TGAS).to_string()}}]);
    // one seen id for seen_full to find STATE's last field by, then the ceiling
    ok(e.exec(&t, json!([{"NearDeposit": {"amount": "1000"}}]), "warm", NEAR).await?)?;
    ceiling::orders_full(&e.worker, &t.id, id.parse()?, exp).await?;
    ceiling::seen_full(&e.worker, &t.id).await?;
    let r = t
        .device
        .call(&t.id, "execute_order")
        .args_json(json!({"order_id": id, "ops": ops, "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    assert!(r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()), "past the gate");
    assert!(r.logs().join("\n").contains("\"order_reopened\""));
    let calls = ceiling::calls_on(&e.worker, &r, &t.id, &t.id).await?;
    let state = "1,024 orders + 256 seen + 1 approval";
    let find = |m: &str| {
        calls.iter().find(|c| c.method == m).unwrap_or_else(|| panic!("no {m} in {calls:?}")).clone()
    };
    let s = find("on_swap_settled");
    let held = ceiling::row(
        &format!("on_swap_settled (tax-gated fire past the gate, refund, builder), given {:.2}", s.prepaid),
        state,
        s.at_2mb(s.settle_transfers()),
        ceiling::gas_callback() as f64 + 1.0,
    );
    assert!(s.at_2mb(0).1 <= s.prepaid);
    let g = find("on_tax_gate");
    let gate = ceiling::row(
        &format!("on_tax_gate (its own burn), given {:.2}", g.prepaid),
        state,
        g.at_2mb(0),
        tax_gate_cb(),
    );
    assert!(held, "the gated settle keeps 30% at the ceiling");
    assert!(gate, "on_tax_gate keeps 30% of GAS_TAX_GATE_CB ({}) at the ceiling", tax_gate_cb());
    Ok(())
}

/// R2-06: the gate reads a tax view up to 16 KiB (MAX_VIEW_LEN) and refuses a longer one. Real
/// code of ribbit-2.nearlytrade.near (nearly taxed template, 1uGuBEpx), with its stored tax
/// config (key "t") padded by `exempt` accounts to a get_tax result just under 16 KiB. Measures
/// that such a view fits GAS_TAX_VIEW (5 TGas) and that on_tax_gate parses it in its budget:
/// the 1% tax is read (refused at the floor, forwarded at the pre-tax min).
#[tokio::test]
async fn r2_06_near_16k_tax_view_fits_the_gate() -> Result<()> {
    const NTOK: &str = "ribbit-2.nearlytrade.near";
    const MAX_VIEW_LEN: usize = 16_384;
    let e = venv().await?;
    let tok = install_code(&e.worker, NTOK, &mainnet_code(NTOK).await?).await?;
    let dex = sub(&e.root, "fakedex", NEAR).await?;
    ok(dex
        .call(e.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    // the stored config, as on mainnet (2026-10-01) but with the fake DEX as the taxed pair and
    // `n` padding accounts in `exempt`
    let set_tax = |n: usize| {
        let mut exempt: Vec<String> = vec!["lock2.nearlytrade.near".into(), "feeswap.near".into()];
        exempt.extend((0..n).map(|i| format!("exempt-account-number-{i:05}.near")));
        let t = json!({"buy_bps": 100, "sell_bps": 100, "pairs": [dex.id()], "admin": "nearlytrade.near",
            "exempt": exempt});
        e.worker.patch(tok.id()).state(b"t", t.to_string().as_bytes()).transact()
    };
    // get_tax = {"tax":<t>,"pending":"<u128>"}
    let view_len =
        || async { Ok::<usize, anyhow::Error>(e.worker.view(tok.id(), "get_tax").await?.result.len()) };
    // the largest padding whose get_tax result is <= MAX_VIEW_LEN (each entry is 34 bytes + comma)
    set_tax(0).await?;
    let base = view_len().await?;
    let fit = (MAX_VIEW_LEN - base) / 35;
    set_tax(fit).await?;
    let near_max = view_len().await?;
    assert!(near_max <= MAX_VIEW_LEN && near_max > MAX_VIEW_LEN - 64, "view is {near_max} bytes");
    let tax: Value = e.worker.view(tok.id(), "get_tax").await?.json()?;
    assert_eq!(tax["tax"]["buy_bps"].as_u64(), Some(100), "{}", &tax.to_string()[..200]);

    let t = e
        .ta("tx", 10 * NEAR, (5 * NEAR, 10 * NEAR), vec![json!({"id": dex.id(), "kind": "RheaClassic"})])
        .await?;
    e.wrap_for(&t, 2 * NEAR).await?;
    let floor: u128 = 1_000_000_000_000_000_000_000;
    let need = (floor * 10_000).div_ceil(9_900);
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let r = t
        .device
        .call(&t.id, "place_order")
        .args_json(json!({"token_in": e.wrap.id(), "token_out": tok.id(), "amount_in": NEAR.to_string(),
            "min_out": floor.to_string(), "trigger_meta": "", "expires_at_ns": exp.to_string(), "dexes": [dex.id()]}))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?;
    let id: String = okr(r)?.json()?;
    let fire = |min_out: u128| {
        json!([{"FtTransferCall": {"token": e.wrap.id(), "receiver_id": dex.id(), "amount": NEAR.to_string(),
            "msg": rhea_msg(e.wrap.id(), tok.id(), NEAR, min_out), "gas": (100 * TGAS).to_string()}}])
    };
    let run = |min_out: u128| {
        t.device
            .call(&t.id, "execute_order")
            .args_json(json!({"order_id": id, "ops": fire(min_out), "revision": "0"}))
            .gas(Gas::from_tgas(300))
            .transact()
    };
    let view_gas = |r: &near_workspaces::result::ExecutionFinalResult| {
        let o = r
            .receipt_outcomes()
            .iter()
            .find(|o| o.executor_id == *tok.id())
            .expect("the tax view ran")
            .clone();
        assert!(o.is_success(), "the ~16 KiB view failed: {:?}", o);
        o.gas_burnt.as_gas() as f64 / 1e12
    };
    // on_tax_gate on a refusal: the receipt that logs tax_gate_refused (parse + settle)
    let gate_gas = |r: &near_workspaces::result::ExecutionFinalResult| {
        let o = r
            .receipt_outcomes()
            .iter()
            .find(|o| o.logs.iter().any(|l| l.contains("tax_gate_refused")))
            .unwrap();
        o.gas_burnt.as_gas() as f64 / 1e12
    };

    // A: min_out == floor: the 1% is read from the ~16 KiB view -> refused with tax_bps 100
    let r = run(floor).await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    let logs = r.logs().join("\n");
    assert!(logs.contains("\"tax_gate_refused\"") && logs.contains("\"tax_bps\":100"), "{logs}");
    assert!(!r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()), "swap must not be sent");
    let (vg, gg) = (view_gas(&r), gate_gas(&r));
    println!(
        "view of {near_max} B: view burnt {vg:.2} TGas (GAS_TAX_VIEW 5), on_tax_gate {gg:.2} TGas (static 10)"
    );
    assert!(vg < 5.0 && gg < 8.0);

    // B: min_out = the pre-tax min: the gate passes and forwards the swap
    let r = run(need).await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    let logs = r.logs().join("\n");
    assert!(!logs.contains("tax_gate_refused"), "{logs}");
    assert!(r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()), "forwarded after the gate");
    assert!(logs.contains("\"order_reopened\""), "{logs}");
    println!("pass: view burnt {:.2} TGas", view_gas(&r));

    // C: one entry more (> 16 KiB): refused as unreadable (tax_bps null), never read as untaxed
    set_tax(fit + 1).await?;
    let over = view_len().await?;
    assert!(over > MAX_VIEW_LEN, "{over}");
    let r = run(need).await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    let logs = r.logs().join("\n");
    assert!(logs.contains("\"tax_gate_refused\"") && logs.contains("\"tax_bps\":null"), "{logs}");
    // v1.7 (WP1, X-13): an unreadable view, never a tax
    assert!(logs.contains("\"reason\":\"unreadable\""), "{logs}");
    assert!(!r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()), "swap must not be sent");
    println!("over ({over} B): view burnt {:.2} TGas", view_gas(&r));
    Ok(())
}

/// R2-06 (owner decision): a failed tax view reads as 0. Real code of aaalex.nearlytrade.near
/// (B6EjqsNJ, nearly's current untaxed template, no get_tax): the view fails with MethodNotFound
/// and the gate forwards the swap at the plain floor.
#[tokio::test]
async fn r2_06_untaxed_template_failed_view_reads_0() -> Result<()> {
    const UTOK: &str = "aaalex.nearlytrade.near";
    let e = venv().await?;
    let tok = install_code(&e.worker, UTOK, &mainnet_code(UTOK).await?).await?;
    let dex = sub(&e.root, "fakedex", NEAR).await?;
    ok(dex
        .call(e.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    let t = e
        .ta("tx", 10 * NEAR, (5 * NEAR, 10 * NEAR), vec![json!({"id": dex.id(), "kind": "RheaClassic"})])
        .await?;
    e.wrap_for(&t, 2 * NEAR).await?;
    let floor: u128 = 1_000_000_000_000_000_000_000;
    let exp = e.worker.view_block().await?.timestamp() + 3_600_000_000_000;
    let r = t
        .device
        .call(&t.id, "place_order")
        .args_json(json!({"token_in": e.wrap.id(), "token_out": tok.id(), "amount_in": NEAR.to_string(),
            "min_out": floor.to_string(), "trigger_meta": "", "expires_at_ns": exp.to_string(), "dexes": [dex.id()]}))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?;
    let id: String = okr(r)?.json()?;
    let ops = json!([{"FtTransferCall": {"token": e.wrap.id(), "receiver_id": dex.id(), "amount": NEAR.to_string(),
        "msg": rhea_msg(e.wrap.id(), tok.id(), NEAR, floor), "gas": (100 * TGAS).to_string()}}]);
    let r = t
        .device
        .call(&t.id, "execute_order")
        .args_json(json!({"order_id": id, "ops": ops, "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    let view =
        r.receipt_outcomes().iter().find(|o| o.executor_id == *tok.id()).expect("the tax view ran").clone();
    assert!(view.is_failure(), "get_tax must not exist on the untaxed template");
    let logs = r.logs().join("\n");
    assert!(!logs.contains("tax_gate_refused"), "{logs}");
    assert!(r.receipt_outcomes().iter().any(|o| o.executor_id == *dex.id()), "forwarded at the floor");
    Ok(())
}
