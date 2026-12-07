//! G7 (C70-44, ta-170-config-pages.md §A, WP5b ta-170-wp5b-layout.md §8): the account shapes and the fire set, shared
//! by v170_frozen.rs (`g7_fire_callbacks_at_*`: every step at most half its budget) and v170_wp5b_rows.rs (flatness,
//! forced failure). Each test binary declares `mod venues_common; mod g7_common;`.
//!
//! The shapes are fixed targets, never "until the account refuses": a sync that runs short of gas while a shape is
//! built is retried with fewer entries and then the rest, and a shape that can't reach its target is a miss.
//! - `Fresh`: the allocation only (no overlay entry, no recovery row).
//! - `Typical`: 224 live overlay entries + 50 recovery rows (an older generation's).
//! - `Ceiling` (Q4, CTO 17 Nov "the ceiling filled with recovery rows"): 1,344 recovery rows over 6 generations
//!   (224 each) and the last layer listed: 165 live entries at generation 7, so the table is the 1,514 rows §1
//!   measured at 83cd43dd5 (5 base rows + 1,344 + 165).
//!
//! Every fire runs with an account wasm from NT_ACCOUNT_WASM (else this build), so the same rows give the "before"
//! column on an older build.
#![allow(dead_code)]
use crate::venues_common;
use integration_tests::*;
use near_workspaces::network::Sandbox;
use near_workspaces::operations::CallTransaction;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, AccountId, Contract, Worker};
use serde_json::{json, Value};

pub const H: u64 = 3_600 * 1_000_000_000;
pub const NEARRR: &str = "nearrr-fun.near";
pub const NEARRR_TOKEN: &str = "arcova-m6ez.nearrr-fun.near";
/// A Nearrr token in Tax mode (50 bps + the pad's 100: 150 bps delivered short), as venues_tax.rs.
pub const TAXED: &str = "jensen.nearrr-fun.near";
pub const KEL: &str = "exchange.kelytradevs.near";

pub const TYPICAL_LIVE: u64 = 224;
pub const TYPICAL_GONE: u64 = 50;
pub const CEILING_GENS: u32 = 6;
pub const CEILING_LAST: u64 = 165;

/// The wasm the env publishes for accounts: NT_ACCOUNT_WASM, else this build.
pub fn account_code() -> Vec<u8> {
    match std::env::var("NT_ACCOUNT_WASM") {
        Ok(p) => std::fs::read(&p).unwrap_or_else(|_| panic!("NT_ACCOUNT_WASM {p}")),
        Err(_) => out("trading_account"),
    }
}

// ------------------------------------------------------------------------------------------------ venues

/// A second mock NEP-141 `q` with pools wNEAR/Q (Rhea classic) and Q/MEME (DCL), as venues_chain.rs.
pub async fn q_pools(env: &Env) -> anyhow::Result<(Contract, u64, String)> {
    q_pools_as(env, "q").await
}

/// `q_pools` with Q at `<name>.<root>` (its LP `<name>lp`): G7 gives each Q-locking step its own Q, so a step
/// that strands its lock at the ceiling doesn't refuse the next one E_Q_BUSY.
pub async fn q_pools_as(env: &Env, name: &str) -> anyhow::Result<(Contract, u64, String)> {
    let q = sub(&env.root, name, 50 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(q.call("new").transact().await?)?;
    let lp = sub(&env.root, &format!("{name}lp"), 400 * NEAR).await?;
    let big = 1_000_000 * NEAR;
    for acc in [env.rhea.id(), lp.id(), env.dcl.id()] {
        ok(q.call("mint").args_json(json!({"account_id": acc, "amount": "0"})).transact().await?)?;
    }
    for t in [&q, &env.meme] {
        ok(t.call("mint")
            .args_json(json!({"account_id": lp.id(), "amount": big.to_string()}))
            .transact()
            .await?)?;
    }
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

/// The real Nearrr factory (mainnet code + state), its 1% tax token, and the accounts a buy pays
/// (venues_factory.rs venues_nearrr).
pub async fn nearrr_pad(w: &Worker<Sandbox>) -> anyhow::Result<()> {
    venues_common::import_mainnet(w, NEARRR, Some("48oZBxXPg6SyW9HwMbyXYNQnEEWUSCRxNte9DtYyTdCr")).await?;
    venues_common::import_mainnet(w, NEARRR_TOKEN, None).await?;
    for x in
        ["grandpalace7442.near", "leftcity7777.near", "locker2.nearrr-fun.near", "lpvault.nearrr-fun.near"]
    {
        let aid: AccountId = x.parse()?;
        if w.view_account(&aid).await.is_err() {
            w.patch(&aid)
                .account(
                    near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(1)),
                )
                .transact()
                .await?;
        }
    }
    Ok(())
}

/// TAXED with its mainnet code and the committed state (fixtures/venues, as venues_tax.rs `install_taxed`).
pub async fn install_taxed(w: &Worker<Sandbox>) -> anyhow::Result<AccountId> {
    use base64::Engine;
    let path = format!("{}/fixtures/venues/{TAXED}.state.json", env!("CARGO_MANIFEST_DIR"));
    let v: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let c = install_code(w, TAXED, &mainnet_code(TAXED).await?).await?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut p = w.patch(c.id());
    for kv in v["values"].as_array().ok_or_else(|| anyhow::anyhow!("{path}: no values"))? {
        let (k, x) = (kv["key"].as_str(), kv["value"].as_str());
        let (Some(k), Some(x)) = (k, x) else { anyhow::bail!("{path}: bad entry {kv}") };
        p = p.state(&b64.decode(k)?, &b64.decode(x)?);
    }
    p.transact().await?;
    Ok(c.id().clone())
}

/// intents.near's mainnet code with wNEAR set, registered on wNEAR (venues_chain.rs `install_intents`).
pub async fn install_intents(env: &Env) -> anyhow::Result<AccountId> {
    let c = install_mainnet(&env.worker, "intents.near").await?;
    ok(c.call("new")
        .args_json(json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()}, "roles": {}}}))
        .gas(Gas::from_tgas(100))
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

/// A 1Click quote as the account verifies it (venues_chain.rs): keys sorted, the test key's ed25519 signature of
/// the base58 sha256 of that text.
pub fn oneclick_key() -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[11u8; 32])
}

pub fn oneclick_signed(quote: &Value) -> (String, String) {
    use ed25519_dalek::Signer;
    use sha2::Digest;
    let m = quote.as_object().expect("a quote object");
    let mut ks: Vec<&String> = m.keys().collect();
    ks.sort();
    let body: Vec<String> = ks.iter().map(|k| format!("{}:{}", json!(k), m[*k])).collect();
    let s = format!("{{{}}}", body.join(","));
    let msg = bs58::encode(sha2::Sha256::digest(s.as_bytes())).into_string();
    let sig =
        format!("ed25519:{}", bs58::encode(oneclick_key().sign(msg.as_bytes()).to_bytes()).into_string());
    (s, sig)
}

/// `ns` as the ISO time 1Click writes (venues_chain.rs `iso`).
pub fn iso(ns: u64) -> String {
    let s = ns / 1_000_000_000;
    let z = (s / 86_400) as i64 + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let r = s % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", r / 3600, r / 60 % 60, r % 60)
}

/// A Rhea classic swap msg through pool `pool`.
pub fn classic(pool: u64, tin: &AccountId, tout: &str, amount: u128, min: u128) -> String {
    json!({"force": 0, "actions": [{"pool_id": pool, "token_in": tin, "token_out": tout, "amount_in": amount.to_string(),
        "amount_out": "0", "min_amount_out": min.to_string()}], "skip_unwrap_near": true})
    .to_string()
}

/// The pinned Kelytra exchange (KELYTRA_EXCHANGE_HASH) with launch t0, as venues_kelytra.rs sets it up; its token
/// code published by `deployer` (a global_deployer).
pub async fn kelytra(w: &Worker<Sandbox>, wrap: &AccountId, deployer: &Contract) -> anyhow::Result<()> {
    use venues_common::*;
    let token_code = pinned("t0.exchange.kelytradevs.near", Some(KELYTRA_TOKEN_HASH)).await?;
    publish_global(deployer, &token_code).await?;
    let ex = install_code(w, KEL, &pinned(KEL, Some(KELYTRA_EXCHANGE_HASH)).await?).await?;
    let aid: AccountId = "kelytradevs.near".parse()?;
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    w.patch(&aid)
        .account(near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(100)))
        .access_key(sk.public_key(), near_workspaces::AccessKey::full_access())
        .transact()
        .await?;
    let admin = Account::from_secret_key(aid, sk, w);
    ok(admin
        .call(wrap, "storage_deposit")
        .args_json(json!({"account_id": KEL, "registration_only": true}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    ok(ex
        .call("new")
        .args_json(json!({"owner": admin.id(), "treasury": admin.id()}))
        .gas(Gas::from_tgas(80))
        .transact()
        .await?)?;
    let vq = "862166287209043987756113807";
    for (m, args, dep) in [
        ("admit_token", json!({"token_id": wrap, "decimals": 24, "quote": true}), NEAR / 100),
        ("configure_curve_quote", json!({"quote_id": wrap, "virtual_quote": vq}), NEAR / 100),
        ("set_creation_fee", json!({"amount": NEAR.to_string()}), 1),
    ] {
        let _ = okr(admin
            .call(ex.id(), m)
            .args_json(args)
            .deposit(NearToken::from_yoctonear(dep))
            .gas(Gas::from_tgas(40))
            .transact()
            .await?)?;
    }
    let dl = w.view_block().await?.timestamp() + 600_000_000_000;
    let _ = okr(admin
        .call(ex.id(), "launch_curve_token_with_metadata")
        .args_json(json!({"name": "Kelytra Test", "symbol": "KTEST", "quote_id": wrap,
            "expected_virtual_quote": vq, "tax": {"extra_bps": 50, "destination": "developer"},
            "expected_creation_fee": NEAR.to_string(),
            "project": {"image": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
                "description": "sandbox", "website": null, "x": null, "telegram": null},
            "deadline": dl.to_string()}))
        .deposit(NearToken::from_yoctonear(1_414_970_000_000_000_000_000_000))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    Ok(())
}

// ------------------------------------------------------------------------------------------------ the bar

/// The fixed budget (TGas) the account's code holds for one of its own receipts' own burn, by method, where the code
/// sets it, and whether G7 holds the receipt to 2x (ta-170-config-pages.md §5.2: its burn with loading at 2.0 MB at
/// most half the budget). `on_swap_settled` is reserved GAS_CALLBACK;
/// `on_chain_measured` / `on_chain_settled` get `cb_gas(BURN_CHAIN_*_CB + CB_MARGIN)` (loading at WASM_MAX_BYTES
/// plus 8 + 2, plus 8 + 2); `place_order` is the clients' 30; the five send steps' own term of their static gas (each
/// constant's other terms are the gas it forwards and action fees). `on_platform_pages` has no fixed budget (a
/// sync's callback gets every leftover TGas, §A.1): held to the plan §5.6 target (100) as before, its half printed.
/// Q-E (ta-170-wp5b-layout.md §9, W4 24 Nov 2026): the five raises below, each from this table's worst burn at 2.0 MB
/// (W3's rows at a4e15b05d): GAS_OVERHEAD 15 -> 19 (1Click funding execute 9.186), BURN_CHAIN_SETTLED_CB 6 -> 8
/// (tax-gated Chain on_chain_settled 6.048), GAS_CB_REGISTERED's own term 5 -> 10 (4.904), GAS_TAX_GATE_CB 10 -> 15
/// (on_tax_gate_chain 7.049), GAS_CHAIN_CB 10 -> 12 (on_cont_pulled 5.905). WP5b max inputs (CTO 25 Nov 13:38Z, one
/// rule: every fixed budget at least 2x its max-input worst; the `wp5b_cb_*` rows assert each equality): GAS_CALLBACK
/// 14 -> 22, BURN_CHAIN_MEASURED_CB 8 -> 14, BURN_CHAIN_SETTLED_CB 8 -> 22, GAS_TAX_GATE_CB 15 -> 19, GAS_CHAIN_CB
/// 12 -> 20, GAS_CB_NEARRR_BEFORE's own 12 -> 18, GAS_CB_NEARRR_TAX_OWN 9 -> 17, and W33 the Kelytra own terms
/// (registered / deposited / swapped) 10 / 9 / 9 -> 14 / 13 / 13. The constants
/// contracts/ta-chain-gas.json carries are read from it (`ceiling`): GAS_CALLBACK, GAS_CHAIN_CB.
/// `execute` / `execute_order` (GAS_OVERHEAD, policy.rs) have no bar here (card queue-contract W22, CTO 25 Nov 13:38Z):
/// at a fire set's attaches their sweeps may close expired routes on spare gas, which is not their own burn. Their
/// rule is v170_wp5b_rows.rs `wp5b_entry_gas_overhead_at_max_inputs`: each door at max inputs at its exact attach.
pub fn g7_budget(method: &str) -> Option<(f64, &'static str, bool)> {
    let cb = |own: f64| (35_445_963.0 + 1_089_295.0 * 2_000_000.0) / 1e12 + own;
    Some(match method {
        "on_swap_settled" => {
            (ceiling::gas_callback() as f64, "lib.rs GAS_CALLBACK (max inputs: 11.400)", true)
        }
        "on_chain_measured" => (cb(16.0), "chain/exec.rs GAS_CHAIN_MEASURED_CB (max inputs: 8.857)", true),
        "on_chain_settled" => (cb(24.0), "chain/exec.rs GAS_CHAIN_SETTLED_CB (max inputs: 12.605)", true),
        "place_order" => (30.0, "the clients' prepay", true),
        "on_nearrr_before" => {
            (18.0, "venues/factory.rs GAS_CB_NEARRR_BEFORE own term (max inputs: 8.535)", true)
        }
        // W33 (the one rule, CTO 25 Nov 13:38Z): the three Kelytra own terms 10 / 9 / 9 -> 14 / 13 / 13, 2x their max-input
        // burns (seen_orders full); each is asserted equal to its rule in venues_kelytra.rs wp5b_cb_kelytra_at_max_inputs
        "on_kelytra_registered" => {
            (11.0, "venues/kelytra.rs GAS_CB_REGISTERED_OWN (max inputs: 5.410)", true)
        }
        "on_kelytra_deposited" => (13.0, "venues/kelytra.rs GAS_CB_DEPOSITED_OWN (max inputs: 6.401)", true),
        "on_kelytra_swapped" => (13.0, "venues/kelytra.rs GAS_CB_SWAPPED_OWN (max inputs: 6.414)", true),
        "on_nearrr_tax" => (17.0, "venues/factory.rs GAS_CB_NEARRR_TAX_OWN (max inputs: 8.098)", true),
        "on_tax_gate" | "on_tax_gate_chain" => {
            (19.0, "venues/tax.rs GAS_TAX_GATE_CB (max inputs: 9.111)", true)
        }
        "on_cont_pulled" => (
            ceiling::entry_tgas("GAS_CHAIN_CB") as f64,
            "chain/mod.rs GAS_CHAIN_CB own term (max inputs: 9.680)",
            true,
        ),
        "on_platform_pages" => (100.0, "plan §5.6 target", false),
        _ => return None,
    })
}

/// One receipt of the account: the step, the method, its burn (TGas) and that burn with loading at 2.0 MB.
#[derive(Clone, Debug)]
pub struct Row {
    pub what: String,
    pub method: String,
    pub burnt: f64,
    pub at_2mb: f64,
    pub attached: f64,
}

/// The TGas a receipt of the account would pay more to load a 2.0 MB wasm (WASM_MAX_BYTES) than the one published.
pub fn load_gap() -> f64 {
    2_000_000u64.saturating_sub(account_code().len() as u64) as f64 * 1_089_295.0 / 1e12
}

/// Each receipt of transaction `hash` as `G7 <what>: <method> on <receiver>: burnt / attached TGas`; on the account's
/// own receipts with a budget, the burn with loading at WASM_MAX_BYTES (2.0 MB) against it. Every receipt of the
/// account goes to `rows`. Returns what G7 fails on: a receipt past its bar, a receipt of the account that failed, a
/// method of `ran` that never ran on the account (the step before it stopped early), a `send_refused`. A failed
/// receipt elsewhere (a venue refusing the swap) is printed only.
pub async fn g7_rows(
    env: &Env,
    what: &str,
    r: &ExecutionFinalResult,
    sender: &AccountId,
    acc: &AccountId,
    ran: &[&str],
    rows: &mut Vec<Row>,
) -> anyhow::Result<Vec<String>> {
    let gap = load_gap();
    let mut over = vec![];
    let mut on_acc = vec![];
    for (to, m, att, burnt) in pages::receipt_gas(env, r, sender).await? {
        if to == acc.as_str() {
            on_acc.push(m.clone());
            rows.push(Row {
                what: what.to_string(),
                method: m.clone(),
                burnt,
                at_2mb: burnt + gap,
                attached: att,
            });
        }
        match g7_budget(&m).filter(|_| to == acc.as_str()) {
            Some((b, cite, half)) => {
                let at_2mb = burnt + gap;
                let bar = if half { b / 2.0 } else { b };
                let pass = at_2mb <= bar;
                println!(
                    "G7 {what}: {m} on {to}: burnt {burnt:.3} TGas ({at_2mb:.3} at 2.0 MB) of budget {b:.3} [{cite}], half {:.3}: {} ({att:.3} attached)",
                    b / 2.0,
                    match (pass, half, at_2mb > b) {
                        (true, true, _) => "PASS 2x",
                        (true, false, _) => "PASS within (not held to 2x)",
                        (false, true, false) => "FAIL 2x (within the budget)",
                        // it ran on the constant's other terms (the gas it forwards, action fees)
                        (false, _, _) => "FAIL past the budget itself",
                    }
                );
                if !pass {
                    let past = if at_2mb > b { format!(", past {b:.3} itself") } else { String::new() };
                    over.push(format!("{what}: {m} {at_2mb:.3} > {bar:.3}{past} [{cite}]"));
                }
            }
            None => println!("G7 {what}: {m} on {to}: burnt {burnt:.3} of {att:.3} TGas attached"),
        }
    }
    for f in r.receipt_failures() {
        if f.executor_id == *acc {
            over.push(format!("{what}: a receipt of the account failed: {f:?}"));
        } else {
            println!("G7 {what}: failed on {} (not the account's)", f.executor_id);
        }
    }
    for m in ran.iter().filter(|m| !on_acc.iter().any(|x| x == **m)) {
        over.push(format!("{what}: {m} never ran (receipts on the account: {on_acc:?})"));
    }
    if let Some(l) = r.logs().iter().find(|l| l.contains("\"send_refused\"")) {
        over.push(format!("{what}: {l}"));
    }
    if !over.is_empty() {
        println!("G7 {what}: logs {:?}", r.logs());
    }
    Ok(over)
}

// ------------------------------------------------------------------------------------------------ the shapes

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    Fresh,
    Typical,
    Ceiling,
}

impl Shape {
    /// An overlay entry of this shape's last layer (`get_venues` ids).
    pub fn live(self, id: &str) -> bool {
        match self {
            Shape::Fresh => false,
            Shape::Typical => id.starts_with("vvvv"),
            Shape::Ceiling => id.len() == 3 && !id.contains('.'),
        }
    }

    /// (live overlay entries, recovery rows) the shape's end is.
    pub fn target(self) -> (u64, u64) {
        match self {
            Shape::Fresh => (0, 0),
            Shape::Typical => (TYPICAL_LIVE, TYPICAL_GONE),
            Shape::Ceiling => (CEILING_LAST, CEILING_GENS as u64 * 224),
        }
    }
}

/// The env, the venues every fire uses, and the stranger who syncs.
pub struct Ctx {
    pub env: Env,
    pub q: Contract,
    pub pool: u64,
    pub dpid: String,
    pub q1c: Contract,
    pub dpid1c: String,
    pub qgc: Contract,
    pub pool_gc: u64,
    pub taxed: AccountId,
    pub intents: AccountId,
    pub stranger: Account,
}

/// G7's env: the base table Rhea classic, DCL, Plach, the Nearrr pad and the Kelytra exchange (5 rows); the pools,
/// pads, the taxed token and intents.near every fire uses; a stranger with 1,000 N (every sync carries 2 N).
pub async fn ctx() -> anyhow::Result<Ctx> {
    let var = |k: &str| std::env::var(k).ok().map(|p| std::fs::read(p).expect(k));
    let env = Env::new_with_dexes_unbounded_views(
        var("NT_ACCOUNT_WASM"),
        var("NT_FACTORY_WASM"),
        vec![
            json!({"id": NEARRR, "kind": {"FactoryCurve": "Nearrr"}}),
            json!({"id": KEL, "kind": "Kelytra"}),
        ],
    )
    .await?;
    let (q, pool, dpid) = q_pools(&env).await?;
    // the 1Click route's Q and the gated Chain's Q
    let (q1c, _, dpid1c) = q_pools_as(&env, "q1c").await?;
    let (qgc, pool_gc, _) = q_pools_as(&env, "qgc").await?;
    nearrr_pad(&env.worker).await?;
    kelytra(&env.worker, env.wrap.id(), &env.deployer).await?;
    let taxed = install_taxed(&env.worker).await?;
    let intents = install_intents(&env).await?;
    ok(q1c.call("mint").args_json(json!({"account_id": &intents, "amount": "0"})).transact().await?)?;
    let stranger = sub(&env.root, "g7-s", 1_000 * NEAR).await?;
    Ok(Ctx { env, q, pool, dpid, q1c, dpid1c, qgc, pool_gc, taxed, intents, stranger })
}

/// A user for the fire set: allocated at create; 40 N.
pub async fn user(c: &Ctx, name: &str) -> anyhow::Result<User> {
    let u = c.env.user(name, 40 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let st: Value = c.env.worker.view(&u.account, "get_platform_state").await?.json()?;
    assert_eq!(st["allocated"], true, "allocated at create");
    Ok(u)
}

/// The admin's `set_platform_config` of `pages` on the real factory.
pub async fn g7_set(
    env: &Env,
    pages: serde_json::Map<String, Value>,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({ "pages": pages }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

/// G7's sync of `names` by `stranger` (2 N deposit, 300 TGas): its rows (misses), whether it applied (a
/// `config_synced` and no failed receipt of the account: a miss of the gas bar alone still applied), and the
/// widenings the account refused for room (`size`: a build with an account-side byte ceiling).
pub async fn g7_sync(
    env: &Env,
    what: &str,
    stranger: &Account,
    ta: &AccountId,
    names: &[String],
) -> anyhow::Result<(Vec<String>, bool, bool)> {
    let r = stranger
        .call(ta, "sync_platform_config")
        .args_json(json!({ "pages": names }))
        .deposit(NearToken::from_near(2))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    for l in r.logs().iter().filter(|l| l.contains("config_sync_refused") || l.contains("\"refused\":[{")) {
        println!("G7 {what}: {l}");
    }
    let mut over = g7_rows(env, what, &r, stranger.id(), ta, &["on_platform_pages"], &mut vec![]).await?;
    let synced = r.logs().iter().any(|l| l.contains("\"config_synced\""))
        && !r.receipt_failures().iter().any(|f| f.executor_id == *ta);
    if !synced {
        over.push(format!("{what}: not synced: {:?}", r.logs()));
    }
    let size = r.logs().iter().any(|l| l.contains("\"reason\":\"size\""));
    Ok((over, synced, size))
}

/// The account's applied config: overlay entries of the shape's last layer live (`get_venues`), recovery rows, the
/// table rows `get_effective_venues` lists, `pc` bytes. Recovery rows are counted on both layouts: a build that
/// keeps one row per venue key (`vr<id>`, WP5b) holds every overlay entry, live or removed, there (its view lists an
/// older generation's recovery row by id only); a build that keeps them in `pc` lists each one as `removed`.
pub async fn census(env: &Env, ta: &AccountId, shape: Shape) -> anyhow::Result<(usize, usize, usize, usize)> {
    // prefix reads: the sandbox refuses a whole-state view of an account past its size limit (the ceiling's is)
    let pc = env.worker.view_state(ta).prefix(b"pc").await?.get(b"pc".as_slice()).map_or(0, |v| v.len());
    let vr = env.worker.view_state(ta).prefix(b"vr").await?.len();
    let venues: Vec<Value> = env.worker.view(ta, "get_venues").await?.json()?;
    let live = venues.iter().filter(|v| shape.live(v["id"].as_str().unwrap_or(""))).count();
    let ev: Vec<Value> = env.worker.view(ta, "get_effective_venues").await?.json()?;
    let gone =
        if vr > 0 { vr.saturating_sub(live) } else { ev.iter().filter(|v| v["removed"] == true).count() };
    Ok((live, gone, ev.len(), pc))
}

/// `pages` with one overlay page `k` at `gen` holding `es`.
fn page_of(k: u64, gen: u32, es: &[Value]) -> serde_json::Map<String, Value> {
    let mut p = serde_json::Map::new();
    p.insert(format!("venues:{k}"), json!(json!({"gen": gen, "entries": es}).to_string()));
    p
}

/// Every overlay page at `gen`, empty (a gen bump: the entries listed so far become an older generation's
/// recovery rows).
fn bump(gen: u32) -> serde_json::Map<String, Value> {
    (0..8u64).flat_map(|k| page_of(k, gen, &[])).collect()
}

/// Lists `es` (one overlay page `k` at `gen`) on `ta`: the page is published whole and synced; a sync that runs out
/// of gas is retried with the first half of what is still unapplied, then grows back to the whole page. Returns the
/// misses, whether the whole page applied, and whether the account refused a widening for room.
async fn list_page(
    c: &Ctx,
    ta: &AccountId,
    k: u64,
    gen: u32,
    es: &[Value],
) -> anyhow::Result<(Vec<String>, bool, bool)> {
    let mut over = vec![];
    let (mut have, mut m) = (0usize, es.len());
    loop {
        ok(g7_set(&c.env, page_of(k, gen, &es[..m])).await?)?;
        let what = format!("gen {gen} venues:{k} ({m} entries)");
        let (miss, synced, size) = g7_sync(&c.env, &what, &c.stranger, ta, &[format!("venues:{k}")]).await?;
        if size {
            over.extend(miss);
            over.push(format!("{what}: a widening refused `size` (the shape stops short of its target)"));
            return Ok((over, false, true));
        }
        if synced {
            // a sync past its gas bar still applied: the miss is G7's, the fill goes on
            over.extend(miss);
            have = m;
            if m == es.len() {
                return Ok((over, true, false));
            }
            m = es.len();
            continue;
        }
        if m <= have + 1 {
            over.extend(miss);
            over.push(format!("{what}: can't apply one more entry"));
            return Ok((over, false, false));
        }
        println!("G7 {what}: not applied, retried with {} entries", have + (m - have) / 2);
        m = have + (m - have) / 2;
    }
}

/// Builds `shape` on `ta` through the real factory and the public sync. Returns the misses of every sync on the way
/// (each held to the `on_platform_pages` bar), and one if the shape's target isn't reached.
pub async fn build(c: &Ctx, ta: &AccountId, shape: Shape) -> anyhow::Result<Vec<String>> {
    let env = &c.env;
    let mut over: Vec<String> = vec![];
    let page = |k: u64| format!("venues:{k}");
    let all: Vec<String> = (0..8).map(page).collect();
    match shape {
        Shape::Fresh => {}
        Shape::Ceiling => {
            let sid = |n: u64| -> String {
                [n / 676, n / 26 % 26, n % 26].iter().map(|d| (b'a' + *d as u8) as char).collect()
            };
            'gens: for gen in 1..=CEILING_GENS + 1 {
                let count = if gen <= CEILING_GENS { 224 } else { CEILING_LAST };
                let n = 224 * (gen as u64 - 1);
                for k in 0..count.div_ceil(28) {
                    let es: Vec<Value> = (28 * k..(28 * k + 28).min(count))
                        .map(|i| json!({"id": sid(n + i), "idx": i, "family": "RheaDcl", "orderable": true}))
                        .collect();
                    let (miss, whole, _) = list_page(c, ta, k, gen, &es).await?;
                    over.extend(miss);
                    if !whole {
                        break 'gens;
                    }
                }
                let (live, gone, rows, pc) = census(env, ta, shape).await?;
                println!("G7 ceiling gen {gen}: {count} listed; {live} live, {gone} recovery rows, {rows} table rows, pc {pc} B");
                if gen <= CEILING_GENS {
                    ok(g7_set(env, bump(gen + 1)).await?)?;
                    let (miss, synced, _) =
                        g7_sync(env, &format!("ceiling gen bump to {}", gen + 1), &c.stranger, ta, &all)
                            .await?;
                    over.extend(miss);
                    if !synced {
                        break;
                    }
                }
            }
        }
        Shape::Typical => {
            // Q4: TYPICAL_GONE recovery rows (gen 1: listed, read, removed, read)
            let gone_pages = |listed: bool| -> serde_json::Map<String, Value> {
                (0..TYPICAL_GONE.div_ceil(28))
                    .map(|k| {
                        let es: Vec<Value> = (28 * k..(28 * k + 28).min(TYPICAL_GONE))
                            .filter(|_| listed)
                            .map(|i| json!({"id": format!("r{i:03}.near"), "idx": i, "family": "RheaDcl"}))
                            .collect();
                        (page(k), json!(json!({"gen": 1, "entries": es}).to_string()))
                    })
                    .collect()
            };
            let names: Vec<String> = gone_pages(true).keys().cloned().collect();
            ok(g7_set(env, gone_pages(true)).await?)?;
            over.extend(g7_sync(env, "recovery: list", &c.stranger, ta, &names).await?.0);
            ok(g7_set(env, gone_pages(false)).await?)?;
            over.extend(g7_sync(env, "recovery: delist", &c.stranger, ta, &names).await?.0);
            // the gen bump: every overlay page at gen 2 in one set, read whole in one sync
            ok(g7_set(env, bump(2)).await?)?;
            over.extend(g7_sync(env, "gen bump", &c.stranger, ta, &all).await?.0);
            // the 224 entries at gen 2: 64-char ids and a token rule (not dispatchable: `overlay_plannable`)
            let entry = |i: u64, l: usize| {
                json!({"id": format!("{}{i:03}.near", "v".repeat(56)), "idx": i, "family": "RheaDcl", "orderable": true,
                "token_rule": {"under": [format!("{}.near", "t".repeat(l - 5))], "exact": []}})
            };
            let mut pages = vec![];
            for k in 0..8u64 {
                // a 17-char rule id puts 224 atoms at 30,912 B (factory `venue_items`), within its E_PC_SIZE
                let mut l = 17;
                let es = loop {
                    let es: Vec<Value> = (28 * k..28 * k + 28).map(|i| entry(i, l)).collect();
                    let r = g7_set(env, page_of(k, 2, &es)).await?;
                    if r.is_success() {
                        break es;
                    }
                    let e = format!("{:?}", r.failures());
                    assert!(e.contains("E_PC_SIZE") && l > 6, "venues:{k} rule id {l}: {e}");
                    l -= 1;
                };
                println!("G7 venues:{k} published at gen 2, rule id {l} chars");
                pages.push(es);
            }
            'pairs: for p in 0..4u64 {
                let what = format!("sync venues:{}+{}", 2 * p, 2 * p + 1);
                let (miss, synced, size) =
                    g7_sync(env, &what, &c.stranger, ta, &[page(2 * p), page(2 * p + 1)]).await?;
                over.extend(miss);
                if size {
                    over.push(format!("{what}: a widening refused `size`"));
                    break;
                }
                if !synced {
                    // short of gas: each page alone, then fewer entries (the end is the fixed target)
                    println!("G7 {what}: not applied, retried a page at a time");
                    for k in [2 * p, 2 * p + 1] {
                        let (miss, whole, _) = list_page(c, ta, k, 2, &pages[k as usize]).await?;
                        over.extend(miss);
                        if !whole {
                            break 'pairs;
                        }
                    }
                }
            }
        }
    }
    let (live, gone, rows, pc) = census(env, ta, shape).await?;
    println!("G7 {shape:?}: {live} overlay entries live, {gone} recovery rows, {rows} table rows listed, pc {pc} B");
    let (tl, tg) = shape.target();
    if (live as u64, gone as u64) != (tl, tg) {
        over.push(format!(
            "{shape:?}: the shape is {live} live + {gone} recovery rows, not its target {tl} + {tg}"
        ));
    }
    Ok(over)
}

// ------------------------------------------------------------------------------------------------ the fires

/// A record a callback reads, made unreadable (an unknown version byte) once the fire's own receipt has run and
/// before the callback does (forced failure, WP5b §8): `key` on the account; `cb` the callback that re-checks it.
#[derive(Clone, Debug)]
pub struct Inject {
    pub key: Vec<u8>,
    pub cb: &'static str,
    /// the `step` its `send_refused` names (`chain_mid` logs `on_chain_mid` from `on_chain_measured`)
    pub step: &'static str,
}

/// The fire set's steps, each a fire whose send step re-reads the config.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// a device `place_order` (the clients' 30 TGas) and a relayer fire of it through Rhea classic
    RelayerFire,
    /// a device Chain buy: wNEAR -> Q on Rhea classic, Q -> MEME on DCL (`on_chain_measured` re-checks DCL)
    ChainBuy,
    /// a Nearrr buy on the real pad (`on_nearrr_before` re-checks the pad)
    Nearrr,
    /// a Kelytra first buy on the real exchange (`on_kelytra_registered` re-checks it)
    Kelytra,
    /// a relayer fire of an order into the taxed token whose gate passes (`on_tax_gate` re-checks Rhea)
    TaxGate,
    /// a 1Click route (`execute`) and its continuation's pull and swap (`on_cont_pulled` re-checks DCL)
    OneClick,
    /// a relayer fire of a Chain order into the taxed token (`on_tax_gate_chain` re-checks both legs)
    TaxChain,
    /// a relayer fire of a Chain order (wNEAR -> Q on Rhea classic, Q -> MEME on DCL) whose leg 1 brings Q above
    /// its `max_mid`: leg 2 fills `credited`, `on_chain_settled` records the rest Held (`chain_excess`) and the
    /// order is filled (`remove_order`). Not in STEPS: the max-input rows' (v170_wp5b_rows.rs `cb_*`) only.
    ChainExcess,
    /// a device Chain sell whose leg 2 funds a 1Click FLEX quote (venues_chain.rs `intents_sell_fund_pull_and_refund`):
    /// MEME -> Q on DCL, then Q into intents (`IntentsFund`): `on_chain_measured` runs `chain_mid`'s funding branch
    /// (`route_slot_free`, `listing_ok`, chain/exec.rs:711-716) and `on_chain_funded` saves the new Funded route
    /// (`save_route`'s `in_flight_count`, chain/store.rs:306). A device's: an order fire can never fund a 1Click quote
    /// (chain/mod.rs:12-14; `check_chain` refuses it, chain/mod.rs:670-674). Not in STEPS: the max-input rows'
    /// only.
    ChainFund,
    /// `OneClick` whose swap leg names a DCL pool that doesn't exist (its fee tier 10000 was never created): DCL refuses
    /// it, `on_cont_swapped` ends the route Held (`leg2_failed`, chain/exec.rs:1928-1929). The max-input rows' only.
    OneClickSwapRefused,
    /// `RelayerFire` of an order carrying a builder (the stranger, approved by the owner at 1%): its settle pays the
    /// builder's fee too (C70-40). The max-input rows' only.
    RelayerFireBuilder,
    /// A 1Click buy route (`OneClick`'s funding) past its quote's deadline, inside the 24 h grace (its two deadlines an
    /// hour back, as v170_routes.rs `Buy::age`, so the fire's sweep keeps it), 1Click's refund of the wNEAR back in
    /// the account's intents balance, then its continuation's refund pull (`ContStep::PullRefund`, chain/exec.rs:1306):
    /// `on_cont_refund_check` finds the delivery absent and schedules the pull (exec.rs:1772-1782), `on_cont_pulled`
    /// ends the route Refunded (exec.rs:1834-1844). No other step reaches `on_cont_refund_check` (`OneClick` pulls
    /// and swaps before the deadline). The max-input rows' only.
    OneClickRefund,
    /// `OneClickRefund` with 1Click's delivery in the account's intents balance instead (Q at the quoted amount, at
    /// least `q_min`): `on_cont_refund_check` refuses the refund (`route_refund_refused`), saves the route not pending
    /// and counts the no-op (exec.rs:1756-1769). The max-input rows' only.
    OneClickRefundRefused,
    /// A device 1Click buy (`IntentsSwap`, wNEAR -> Q) funded at the admitting fill, written BEFORE its execute (`fill`
    /// with `ADMIT_*`: the execute sweeps, lists the new route, then funds it): `on_route_funded` (chain/exec.rs:1709)
    /// sees the funding delivered whole (exec.rs:1714-1732, the route stays Funded). `OneClick` funds before its fill, so its
    /// `on_route_funded` row is not at max inputs. The max-input rows' only.
    OneClickFund,
    /// `OneClickFund` asking more wNEAR than the account holds, with no NearDeposit: wrap refuses the transfer, nothing
    /// is funded, `on_route_funded` ends the route Refunded (`fund_failed`, exec.rs:1719-1724). The max-input rows'
    /// only.
    OneClickFundFailed,
    /// A device `place_order` of a Nearrr buy (wNEAR -> the pad's token, on the real pad) and a relayer fire of it, the
    /// fill between: `on_nearrr_tax`, `on_nearrr_before` and `on_nearrr_settled` (venues/factory.rs:191, :240, :318)
    /// settle an ORDER (`Step::Nearrr` is a device execute: its settles touch no order). The pad delivers: a fill
    /// (`order_filled`, `remove_order`). The max-input rows' only.
    NearrrOrder,
    /// `NearrrOrder` whose min_out the pad can't meet (10^30): the pad refunds the NEAR inside a successful receipt
    /// (venues_factory.rs:131-139, :455-459), nothing arrives, `on_nearrr_settled` reopens the order
    /// (`nearrr_refunded`, factory.rs:341-347). The max-input rows' only.
    NearrrOrderRefunded,
    /// `NearrrOrder` whose min_out is past u128::MAX / 10,000: the pad's bound overflows (`nearrr_pad_min`,
    /// factory.rs:124-130), `on_nearrr_tax` refuses (`nearrr_tax_refused`) and reopens the order (factory.rs:207-208).
    /// The max-input rows' only.
    NearrrOrderTaxRefused,
}

pub const STEPS: [Step; 7] = [
    Step::RelayerFire,
    Step::ChainBuy,
    Step::Nearrr,
    Step::Kelytra,
    Step::TaxGate,
    Step::OneClick,
    Step::TaxChain,
];

/// What a fire set measured: every receipt of the account, the G7 misses, the end-state misses (forced failure:
/// a callback of the account left a mark or a lock behind, or an order pending), and the injections that the
/// callback never read.
#[derive(Default, Debug)]
pub struct Out {
    pub rows: Vec<Row>,
    pub misses: Vec<String>,
    pub end: Vec<String>,
    pub inject: Vec<String>,
}

/// The automation (relayer) key of `u`, installed by its owner.
pub async fn relayer_of(env: &Env, u: &User) -> anyhow::Result<Account> {
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    Ok(Account::from_secret_key(u.account.clone(), sk, &env.worker))
}

/// What every step needs on `u`: its relayer key, the Q tokens and MEME registered, 3 N of wNEAR, the 1Click config.
pub async fn prep(c: &Ctx, u: &User) -> anyhow::Result<Account> {
    let env = &c.env;
    let ta = &u.account;
    let relayer = relayer_of(env, u).await?;
    for t in [&c.q, &c.q1c, &c.qgc, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": ta, "amount": "0"})).transact().await?)?;
    }
    let wn = json!([{"NearDeposit": {"amount": (3 * NEAR).to_string()}}]);
    ok(env.exec(&u.device, ta, wn, "g7w", 3 * NEAR).await?)?;
    let ck = format!("ed25519:{}", bs58::encode(oneclick_key().verifying_key().to_bytes()).into_string());
    ok(u.owner
        .call(ta, "owner_set_oneclick_config")
        .args_json(json!({"keys": [ck], "max_slippage_bps": 300, "intents": &c.intents}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    Ok(relayer)
}

/// After a step: the account holds no fire mark (`if`: a callback still counted), no Q lock (`lk`), and `orders`
/// are not pending (end state 3: the settle ran, the funds are the account's, nothing is held).
pub async fn ended(env: &Env, ta: &AccountId, what: &str, orders: &[u64]) -> anyhow::Result<Vec<String>> {
    let mut out = vec![];
    if env.worker.view_state(ta).prefix(b"if").await?.contains_key(b"if".as_slice()) {
        out.push(format!("{what}: a fire mark is still open (`if`)"));
    }
    if let Some(k) = env.worker.view_state(ta).prefix(b"lk").await?.keys().next() {
        out.push(format!("{what}: a Q lock is held ({})", String::from_utf8_lossy(k)));
    }
    for id in orders {
        let o: Value =
            env.worker.view(ta, "get_order").args_json(json!({"order_id": id.to_string()})).await?.json()?;
        if o["pending"] == true {
            out.push(format!("{what}: order {id} is still pending"));
        }
    }
    Ok(out)
}

/// Sends `tx`; with `inj`, waits for the fire's own receipt to run (its fire mark appears on the account), makes
/// `inj.key` unreadable, then waits for the whole transaction (every receipt final). Returns the result and, with
/// `inj`, whether the callback read the record (a `send_refused` it logged).
async fn send(
    env: &Env,
    ta: &AccountId,
    tx: CallTransaction,
    inj: Option<&Inject>,
) -> anyhow::Result<(ExecutionFinalResult, Option<bool>)> {
    let Some(inj) = inj else {
        return Ok((tx.transact().await?, None));
    };
    let mark = || async {
        anyhow::Ok(env.worker.view_state(ta).prefix(b"if").await?.get(b"if".as_slice()).cloned())
    };
    let before = mark().await?;
    let st = tx.transact_async().await?;
    let mut seen = false;
    for _ in 0..600 {
        // the fire's own receipt opened (or joined) a fire mark: its callback is still to come
        if mark().await?.is_some_and(|m| Some(&m) != before.as_ref()) {
            seen = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    env.worker.patch_state(ta, &inj.key, &[0xfe, 0xfe, 0xfe, 0xfe]).await?;
    if !seen {
        println!("FF {}: no fire mark seen before the patch", inj.cb);
    }
    let r = st.await?;
    // every receipt final, the callbacks' included
    let full = env.tx_status(&r.outcome().transaction_hash.to_string(), &r.outcome().executor_id).await?;
    let read = full["receipts_outcome"].as_array().is_some_and(|os| {
        os.iter().any(|o| {
            o["outcome"]["logs"].as_array().is_some_and(|ls| {
                ls.iter().any(|l| {
                    l.as_str().is_some_and(|l| {
                        l.contains("\"send_refused\"") && l.contains(&format!("\"step\":\"{}\"", inj.step))
                    })
                })
            })
        })
    });
    Ok((r, Some(read)))
}

/// The receipts of the account in transaction `r` (from its final status, the callbacks' included): (method, failed).
async fn account_methods(
    env: &Env,
    r: &ExecutionFinalResult,
    ta: &AccountId,
) -> anyhow::Result<Vec<(String, bool)>> {
    let sender = r.outcome().executor_id.clone();
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), &sender).await?;
    let mut names = std::collections::BTreeMap::new();
    for rc in st["receipts"].as_array().cloned().unwrap_or_default() {
        for a in rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default() {
            if let Some(f) = a.get("FunctionCall") {
                names.insert(
                    rc["receipt_id"].as_str().unwrap_or_default().to_string(),
                    f["method_name"].as_str().unwrap_or_default().to_string(),
                );
            }
        }
    }
    let first =
        st["transaction_outcome"]["outcome"]["receipt_ids"][0].as_str().unwrap_or_default().to_string();
    if let Some(m) = st["transaction"]["actions"][0]["FunctionCall"]["method_name"].as_str() {
        names.entry(first).or_insert(m.to_string());
    }
    Ok(st["receipts_outcome"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|o| o["outcome"]["executor_id"].as_str() == Some(ta.as_str()))
        .filter_map(|o| {
            let m = names.get(o["id"].as_str()?)?.clone();
            Some((m, o["outcome"]["status"].get("Failure").is_some()))
        })
        .collect())
}

/// One fire of a step: measured (no `inj`: `g7_rows`, `ran` held), or forced (`inj`: the callback must have read the
/// unreadable record and refused its send, no receipt of the account failed, and the callback ran).
#[allow(clippy::too_many_arguments)]
async fn fire_one(
    c: &Ctx,
    out: &mut Out,
    what: &str,
    tx: CallTransaction,
    sender: &AccountId,
    ta: &AccountId,
    ran: &[&str],
    inj: Option<&Inject>,
) -> anyhow::Result<ExecutionFinalResult> {
    let (r, read) = send(&c.env, ta, tx, inj).await?;
    match (inj, read) {
        (Some(inj), Some(read)) => {
            // the receipts' burns, kept for the max-input rows (a Held exit reached by the refusal); this run's bar
            // is the forced one below, so the G7 misses (its `send_refused` among them) are not counted
            let _ = g7_rows(&c.env, what, &r, sender, ta, &[], &mut out.rows).await?;
            let ms = account_methods(&c.env, &r, ta).await?;
            println!(
                "FF {what} [{} unreadable at {}]: account receipts {ms:?}",
                String::from_utf8_lossy(&inj.key),
                inj.cb
            );
            if !read {
                out.inject.push(format!(
                    "{what}: {} never refused its send on the unreadable {} (the record is not what it reads, or the patch landed late)",
                    inj.cb,
                    String::from_utf8_lossy(&inj.key)
                ));
            }
            if !ms.iter().any(|(m, _)| m == inj.cb) {
                out.end.push(format!("{what}: {} never ran", inj.cb));
            }
            for (m, failed) in ms.iter().filter(|x| x.1) {
                out.end.push(format!("{what}: {m} failed: {failed}"));
            }
        }
        _ => {
            let mut miss = g7_rows(&c.env, what, &r, sender, ta, ran, &mut out.rows).await?;
            out.misses.append(&mut miss);
        }
    }
    Ok(r)
}

/// Runs `step` on `u` (prepared by `prep`), with `inj` made unreadable before its callback. Pushes its rows, its G7
/// misses and its end state into `out`.
pub async fn step(
    c: &Ctx,
    u: &User,
    relayer: &Account,
    s: Step,
    inj: Option<&Inject>,
    out: &mut Out,
) -> anyhow::Result<()> {
    step_with(c, u, relayer, s, inj, None, out).await
}

/// The listed routes a callback's Held save loaded up to 83446f4d8 (chain/store.rs `save_route` read each listed route
/// to count the Held ones; since WP5b it reads `rh`, the 32 listed Held ids, and loads none): the code's bound on 1.7.0's own index, 64 + 32 Held = 96 (store.rs:589-590):
/// MAX_HELD_LISTED 32 Held (store.rs:201), and 64 Funded for `max_listed_routes`' ceiling 64 (platform/model.rs
/// LIMITS; `listing_room`, store.rs:533-535: MAX_OPEN_ROUTES 16 in flight, store.rs:8, and expired Funded routes a
/// fire's bounded sweep left listed, `sweep`, exec.rs:382-385). The copies are not expired: the two callbacks only load
/// them, and neither counts the in-flight ones (a Held save, and the swap exit's Pulled save of a route already in
/// flight, store.rs:259-264). An upgraded 1.6.0 account can bring a longer index (`migrate_routes`, store.rs:602-608:
/// not read past MIGRATE_ROUTE_READS 128, not trimmed); that case is bounded by what prod holds, not by this fill.
pub const FILL_HELD: usize = 32;
pub const FILL_FUNDED: usize = 64;

/// The admitting fill (`Step::ChainFund`, the rows that list a NEW Funded route: card queue-contract WP5b, CTO 25 Nov
/// 11:50Z): the most listed routes with which a new 1Click route is still admitted at its callbacks. Both bounds bind:
/// at most 15 in flight (`route_slot_free`: `in_flight_count` < MAX_OPEN_ROUTES 16, chain/store.rs:8, :316-318;
/// `save_route`'s E_ROUTES_FULL, store.rs:366) and at most 63 listed (`listing_room`: the index < `max_listed_routes`,
/// default = ceiling 64, platform/model.rs:215, store.rs:679-681; checked at the execute, lib.rs:1515, :1592, and
/// again in `chain_mid`, chain/exec.rs:714). So 15 Funded in flight (the template counted), FILL_HELD 32 Held and 16
/// Funded past their expiry that no sweep closed yet. The execute sweeps first (its op lists a route, lib.rs:758),
/// closing at most `sweep_batch` (`sweep`, chain/exec.rs:382-385; `expire_routes`, store.rs:605), which the max-input
/// rows set at its ceiling 64 (platform/model.rs:216, a live limit; v170_wp5b_rows.rs `cb_run` publishes and syncs
/// it), so the fill writes 16 + SWEEP_BATCH = 80 expired ones: 127 listed at the execute (95 Funded + 32 Held), 63 at
/// the callbacks. The pre-sweep index is patched past the code's listing bound (96: at most 64 not Held, each listed
/// below `max_listed_routes`, store.rs:679-681, + MAX_HELD_LISTED 32, store.rs:252): with a 64 sweep a reachable
/// execute closes every expired route it holds (at most 64 - 15 = 49), so a reachable callback sees at most 47
/// listed. The fill keeps the 63 at the callbacks, a superset of every reachable shape there.
pub const SWEEP_BATCH: usize = 64;
pub const ADMIT_IN_FLIGHT: usize = 15;
/// `max_listed_routes`' ceiling (platform/model.rs:215, its default): a full index (`listing_room`, store.rs:728-730).
pub const MAX_LISTED: usize = 64;
pub const ADMIT_EXPIRED: usize = 16 + SWEEP_BATCH;

/// The max-input fill (card queue-contract WP5b, the two thin callback margins, CTO 25 Nov 10:29Z), written between
/// a step's placement (or funding) and its fire: `trigger` the fired order's `trigger_meta` (a Chain step's own
/// placement), at `max_trigger_meta`'s ceiling 1,024 B (platform/model.rs:214; the rows set the limit there before
/// any placement, it is checked only at placement, lib.rs:2749); `route_tpl` a Funded route of the account whose record is copied; `order_tpl` the order whose records
/// are copied (None: the step's own placed order); `funded` the Funded routes listed, the template counted
/// (FILL_FUNDED; ADMIT_IN_FLIGHT + ADMIT_EXPIRED for a step that lists a new one), the last `expired` of them past
/// their expiry (both deadlines 0: `Route::expires_at` is then the 24 h grace past the epoch, store.rs:181-186);
/// `held` the Held routes listed before them (FILL_HELD; 0 makes `rp` as long as the index). `exact` (the device
/// funding steps, `Step::OneClickFund` / `Step::ChainFund`; card queue-contract W22): the execute attaches its exact
/// need (`ceiling::exec_tgas`, no margin), so its sweep closes only the room its new route needs (`listing_need`:
/// one at a full index of MAX_LISTED, none below), checked from its `routes_expired` event; else it attaches the
/// roomy 300 / `chain_tgas_170` and the sweep closes `sweep_batch`.
pub struct Fill {
    pub trigger: String,
    pub route_tpl: String,
    pub order_tpl: Option<u64>,
    pub funded: usize,
    pub expired: usize,
    pub held: usize,
    pub exact: bool,
}

impl Fill {
    /// The expired routes a funding step's execute closes: `listing_need` at the exact attach, else `sweep_batch`'s
    /// SWEEP_BATCH of them.
    pub fn closes(&self) -> usize {
        if self.exact {
            (self.funded + self.held + 1).saturating_sub(MAX_LISTED)
        } else {
            self.expired.min(SWEEP_BATCH)
        }
    }
}

/// The count of the `routes_expired` event in `r`'s logs (0 without one).
fn routes_expired_count(r: &ExecutionFinalResult) -> usize {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .find(|v| v["event"] == "routes_expired")
        .and_then(|v| v["data"]["count"].as_u64())
        .unwrap_or(0) as usize
}

/// Writes the fill on `ta` (patch_state, each record's bytes staked by `ceiling::usage_room`):
/// - orders: `oi` at `ceiling::ORDERS` (1,024, `max_open_orders`' ceiling, platform/model.rs LIMITS) by copies of
///   `order_tpl`'s records expiring at `exp`, each pending (its fire in flight) and listed in `op` (the pending ids
///   `save_order` reads and rewrites, lib.rs:4898-4909);
/// - STATE's `seen_orders` at MAX_SEEN_ORDERS 256 ids of 64 B (`ceiling::seen_full`);
/// - routes: `ri` at `f.held` Held + `f.funded` Funded (the template counted, the last `f.expired` past their
///   expiry), copies of `route_tpl`'s record under 64-char ids (MAX_ORDER_ID_LEN, policy.rs:9), Held ones with its `state` byte set to Held (as
///   v170_wp5b_rows.rs `wp5b_owner_upgrade_flat_in_listed_routes`). The template must be the one listed route.
///
/// The FILL line prints the account's own `max_trigger_meta` and `sweep_batch` (`get_limits`) beside the shape.
pub async fn fill_max(c: &Ctx, ta: &AccountId, f: &Fill, order_tpl: u64, exp: u64) -> anyhow::Result<()> {
    let w = &c.env.worker;
    let mut recs = ceiling::order_records(w, ta, order_tpl).await?;
    for (p, v) in recs.iter_mut() {
        if p.as_slice() == b"o" {
            // Order's last borsh field is `pending` (lib.rs:405-415)
            *v.last_mut().expect("an order record") = 1;
        }
    }
    let have: Vec<(u64, u64)> = ceiling::raw_record(w, ta, b"oi")
        .await?
        .map(|b| borsh::from_slice::<Vec<(u64, u64)>>(&b))
        .transpose()?
        .unwrap_or_default();
    let next = ceiling::raw_record(w, ta, b"on")
        .await?
        .map_or(1, |b| u64::from_le_bytes(b[..8].try_into().expect("the order counter")));
    let n = ceiling::ORDERS.saturating_sub(have.len() as u64);
    ceiling::inject(w, ta, &recs, n, exp).await?;
    let mut op: Vec<u64> = ceiling::raw_record(w, ta, b"op")
        .await?
        .map(|b| borsh::from_slice::<Vec<u64>>(&b))
        .transpose()?
        .unwrap_or_default();
    op.extend(next..next + n);
    op.sort_unstable();
    op.dedup();
    ceiling::usage_room(w, ta, 8 * n).await?;
    w.patch_state(ta, b"op", &borsh::to_vec(&op)?).await?;
    ceiling::seen_full(w, ta).await?;
    let rt = |id: &str| [b"rt".as_slice(), id.as_bytes()].concat();
    let fr = ceiling::raw_record(w, ta, &rt(&f.route_tpl))
        .await?
        .ok_or_else(|| anyhow::anyhow!("fill: no route {}", f.route_tpl))?;
    let mut ri: Vec<String> = ceiling::raw_record(w, ta, b"ri")
        .await?
        .map(|b| borsh::from_slice::<Vec<String>>(&b))
        .transpose()?
        .unwrap_or_default();
    anyhow::ensure!(ri == vec![f.route_tpl.clone()], "fill: the template is the one listed route ({ri:?})");
    // Route's borsh ends with `state` (1), `cont_id` (8), `pending` (1), `pending_height` (8); RouteState: Funded,
    // Pulled, Done, Held, ... (chain/store.rs:97-105, :109-138)
    let at = fr.len() - 18;
    anyhow::ensure!(fr[at] == 0, "fill: the template route is Funded");
    let mut hr = fr.clone();
    hr[at] = 3;
    // before `credited` (16) and `spent` (16): `cont_deadline_ns` (8) and `quote_deadline_ns` (8), store.rs:146-151
    let mut er = fr.clone();
    er[at - 48..at - 32].fill(0);
    anyhow::ensure!(f.expired < f.funded, "fill: the template is never one of the expired ones");
    let mut kv: Vec<(Vec<u8>, Vec<u8>)> = vec![];
    let mut rh: Vec<String> = vec![];
    for i in 0..f.held {
        let id = format!("h{i:063}");
        kv.push((rt(&id), hr.clone()));
        ri.push(id.clone());
        rh.push(id);
    }
    // `rh`, the listed Held ids in `ri` order (chain/store.rs K_ROUTE_HELD), as save_route keeps it: the Held cap
    // reads it, so the Held exits pop at the full 32
    kv.push((b"rh".to_vec(), borsh::to_vec(&rh)?));
    // `rp`, the listed Funded / Pulled routes in `ri` order as (id, until, pending height) (chain/store.rs
    // K_ROUTE_FLIGHT), as save_route keeps it: the slot count reads it, so the fill counts as the routes it lists. Each
    // copy's entry is the template's (the same record bytes). A build without `rp` (NT_ACCOUNT_WASM before WP5b's
    // in-flight index) wrote none for the template: none is written
    let mut rp: Option<Vec<(String, u64, Option<u64>)>> = ceiling::raw_record(w, ta, b"rp")
        .await?
        .map(|b| borsh::from_slice::<Vec<(String, u64, Option<u64>)>>(&b))
        .transpose()?;
    if let Some(v) = &rp {
        anyhow::ensure!(v.len() == 1 && v[0].0 == f.route_tpl, "fill: rp lists the template only ({v:?})");
    }
    for i in 0..f.funded - 1 {
        let id = format!("f{i:063}");
        let expired = i >= f.funded - 1 - f.expired;
        kv.push((rt(&id), if expired { er.clone() } else { fr.clone() }));
        if let Some(v) = rp.as_mut() {
            let (_, until, ph) = v[0].clone();
            // an expired copy's deadlines are 0, so `expires_at` is ROUTE_EXPIRY_GRACE_NS (store.rs:51, :188-193)
            // unless the template is pending (u64::MAX, the pending height counts instead)
            let until = if expired && ph.is_none() { 24 * 3_600 * 1_000_000_000 } else { until };
            v.push((id.clone(), until, ph));
        }
        ri.push(id);
    }
    if let Some(v) = &rp {
        kv.push((b"rp".to_vec(), borsh::to_vec(v)?));
    }
    let bytes = kv.iter().map(|(k, v)| (k.len() + v.len() + 40) as u64).sum::<u64>() + 68 * kv.len() as u64;
    ceiling::usage_room(w, ta, bytes).await?;
    kv.push((b"ri".to_vec(), borsh::to_vec(&ri)?));
    for ch in kv.chunks(64) {
        w.patch(ta).states(ch.iter().map(|(k, v)| (k.as_slice(), v.as_slice()))).transact().await?;
    }
    let listed = ceiling::raw_record(w, ta, b"ri")
        .await?
        .map_or(0, |b| borsh::from_slice::<Vec<String>>(&b).map_or(0, |v| v.len()));
    let orders = ceiling::raw_record(w, ta, b"oi")
        .await?
        .map_or(0, |b| borsh::from_slice::<Vec<(u64, u64)>>(&b).map_or(0, |v| v.len()));
    let limits: Vec<Value> = w.view(ta, "get_limits").await?.json()?;
    let limit = |n: &str| {
        limits.iter().find(|l| l["name"] == n).and_then(|l| l["value"].as_str()).unwrap_or("?").to_string()
    };
    println!(
        "FILL {ta}: {orders} orders ({} pending), {listed} listed routes ({} Funded, {} of them expired; {} Held), 256 seen ids; trigger {} B (max_trigger_meta {}), sweep_batch {}",
        op.len(),
        f.funded,
        f.expired,
        f.held,
        f.trigger.len(),
        limit("max_trigger_meta"),
        limit("sweep_batch")
    );
    Ok(())
}

/// `step` with `fill` written between its placement (or funding) and its fire (TaxGate, TaxChain, ChainExcess,
/// OneClick, OneClickSwapRefused, ChainFund, RelayerFire, RelayerFireBuilder).
#[allow(clippy::too_many_arguments)]
pub async fn step_with(
    c: &Ctx,
    u: &User,
    relayer: &Account,
    s: Step,
    inj: Option<&Inject>,
    fill: Option<&Fill>,
    out: &mut Out,
) -> anyhow::Result<()> {
    let env = &c.env;
    let ta = &u.account;
    let before = balances(c, ta).await?;
    let exp_day = env.now_ns().await? + 24 * H;
    let reg_taxed = json!({"StorageDeposit": {"token": TAXED, "amount": "2210000000000000000000"}});
    let floor: u128 = 1_000_000_000_000_000_000_000;
    let need = (floor * 10_000).div_ceil(9_850);
    let trigger = fill.map_or(String::new(), |f| f.trigger.clone());
    let place_taxed = |dexes: Value, via: Option<Value>| {
        let mut args = json!({"token_in": env.wrap.id(), "token_out": &c.taxed, "amount_in": NEAR.to_string(),
            "min_out": floor.to_string(), "trigger_meta": &trigger, "expires_at_ns": exp_day.to_string(), "dexes": dexes});
        if let Some(v) = via {
            args["via"] = v;
        }
        // not a G7 row (place_order's is RelayerFire's): room for the ceiling shape's table
        u.device.call(ta, "place_order").args_json(args).gas(Gas::from_tgas(300)).transact()
    };
    // W4b: a relayer fire attaches what the executor attaches for it (ceiling::fire_tgas, executeOrderGas's rule
    // on the version entry): its run + GATE_EXTRA when `gated` + the margin, at most the transaction gas
    let fire_tx = |id: u64, ops: Value, gated: bool| {
        let tgas = ceiling::fire_tgas(&ops, gated);
        relayer
            .call(ta, "execute_order")
            .args_json(json!({"order_id": id.to_string(), "ops": ops, "revision": "0"}))
            .gas(Gas::from_tgas(tgas))
    };
    let exec_tx = |ops: Value, id: &str, max_in: u128, exp: u64, tgas: u64| {
        u.device
            .call(ta, "execute")
            .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(), "max_in_yocto": max_in.to_string()}))
            .gas(Gas::from_tgas(tgas))
    };
    let soon = env.now_ns().await? + 60_000_000_000;
    let mut orders = vec![];
    let what = match s {
        Step::RelayerFire | Step::RelayerFireBuilder => {
            let amount = NEAR / 10;
            // C70-40: the builder (the stranger) approved at 1% (max_fee and f in tenths of a basis point)
            let builder = (s == Step::RelayerFireBuilder).then(|| json!({"b": c.stranger.id(), "f": 1_000}));
            if builder.is_some() {
                ok(u.owner
                    .call(ta, "owner_approve_builder")
                    .args_json(json!({"builder": c.stranger.id(), "max_fee": 1_000}))
                    .deposit(NearToken::from_yoctonear(1))
                    .gas(Gas::from_tgas(50))
                    .transact()
                    .await?)?;
            }
            // the max-input rows' fired order carries the fill's 1,024 B trigger
            let meta = if fill.is_some() { trigger.clone() } else { "{\"kind\":\"limit\"}".to_string() };
            let place = |tgas: u64| {
                let mut args = json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": amount.to_string(),
                    "min_out": "1", "trigger_meta": &meta, "expires_at_ns": exp_day.to_string(), "dexes": [env.rhea.id()]});
                if let Some(b) = &builder {
                    args["builder"] = b.clone();
                }
                u.device.call(ta, "place_order").args_json(args).gas(Gas::from_tgas(tgas)).transact()
            };
            // the clients' 30 TGas; again at 300 when that runs out, so the fire still runs
            let mut r = place(30).await?;
            if inj.is_none() {
                out.misses.extend(
                    g7_rows(env, "place_order", &r, u.device.id(), ta, &["place_order"], &mut out.rows)
                        .await?,
                );
            }
            if !r.is_success() {
                r = place(300).await?;
                out.misses.extend(
                    g7_rows(env, "place_order at 300", &r, u.device.id(), ta, &["place_order"], &mut vec![])
                        .await?,
                );
            }
            let id: u64 = okr(r)?.json::<String>()?.parse()?;
            orders.push(id);
            if let Some(f) = fill {
                fill_max(c, ta, f, f.order_tpl.unwrap_or(id), exp_day).await?;
            }
            let what = if builder.is_some() { "relayer fire, builder fee" } else { "relayer fire" };
            let r = fire_one(
                c,
                out,
                what,
                fire_tx(id, env.buy_ops(amount, 1, true), false),
                relayer.id(),
                ta,
                &["on_swap_settled"],
                inj,
            )
            .await?;
            if inj.is_none() && !r.logs().iter().any(|l| l.contains("order_filled")) {
                out.misses.push(format!("{what}: not filled: {:?}", r.logs()));
            }
            if builder.is_some()
                && inj.is_none()
                && !r.logs().iter().any(|l| {
                    l.contains("\"event\":\"settled\"")
                        && l.contains("\"builder_fee\"")
                        && !l.contains("\"builder_fee\":\"0\"")
                })
            {
                // the settled event names the fee it sent the builder (lib.rs:2652-2662)
                out.misses
                    .push(format!("{what}: not filled with a builder fee in its settle: {:?}", r.logs()));
            }
            what
        }
        Step::ChainBuy => {
            let (q, pool, dpid) = (&c.q, c.pool, &c.dpid);
            let amount = NEAR;
            let mid: String = env
                .rhea
                .view("get_return")
                .args_json(json!({"pool_id": pool, "token_in": env.wrap.id(), "amount_in": amount.to_string(), "token_out": q.id()}))
                .await?
                .json()?;
            let mid: u128 = mid.parse()?;
            let leg1 = json!({"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": amount.to_string(),
                "msg": classic(pool, env.wrap.id(), q.id().as_str(), amount, mid * 99 / 100), "gas": (80 * TGAS).to_string()}});
            let leg2 = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": "0",
                "msg": json!({"Swap": {"pool_ids": [dpid], "output_token": env.meme.id(), "min_output_amount": (mid / 2).to_string()}}).to_string(),
                "gas": (80 * TGAS).to_string()}});
            let chain = json!({"Chain": {"leg1": leg1, "leg2": leg2, "q": q.id(), "min_mid": (mid * 99 / 100).to_string(),
                "max_mid": (mid * 101 / 100).to_string(), "min_final": (mid / 2).to_string()}});
            let ops = json!([{"NearDeposit": {"amount": amount.to_string()}},
                {"StorageDeposit": {"token": q.id(), "amount": STORAGE.to_string()}},
                {"StorageDeposit": {"token": env.meme.id(), "amount": STORAGE.to_string()}}, chain]);
            // a 1.7.0 Chain is sized past 300 TGas (`chain_tgas_170()`, as venues_chain.rs)
            let tx = exec_tx(ops, "g7c", 2 * NEAR, soon, chain_tgas_170());
            let _ = fire_one(
                c,
                out,
                "chain buy",
                tx,
                u.device.id(),
                ta,
                &["on_chain_measured", "on_chain_settled"],
                inj,
            )
            .await?;
            "chain buy"
        }
        Step::Nearrr => {
            let ops = json!([{"StorageDeposit": {"token": NEARRR_TOKEN, "amount": "2210000000000000000000"}},
                {"CurveBuy": {"venue": NEARRR, "market": NEARRR_TOKEN, "amount": (NEAR / 2).to_string(), "min_out": "1",
                    "gas": (NEARRR_BUY_TGAS_170 * TGAS).to_string()}}]);
            // past 300 on 1.7.0 beside its deposit (301): the clients' attach
            let tgas = ceiling::fire_tgas(&ops, false);
            let tx = exec_tx(ops, "g7n", NEAR, soon, tgas);
            let _ = fire_one(
                c,
                out,
                "nearrr buy",
                tx,
                u.device.id(),
                ta,
                &["on_nearrr_before", "on_nearrr_settled"],
                inj,
            )
            .await?;
            "nearrr buy"
        }
        Step::Kelytra => {
            let buy = json!([{"CurveBuy": {"venue": KEL, "market": "0", "amount": NEAR.to_string(), "min_out": "1",
                "gas": (ceiling::entry_tgas("KELYTRA_SETUP_TGAS") * TGAS).to_string(), "setup": true}}]);
            // W24: a setup trade runs 280 (its 2 extra planned calls counted), past 300 - GAS_OVERHEAD 28: the clients'
            // attach
            let tgas = ceiling::client_tgas_calls(&buy, 2);
            let tx = exec_tx(buy, "g7k", 2 * NEAR, soon, tgas);
            let _ = fire_one(
                c,
                out,
                "kelytra first buy",
                tx,
                u.device.id(),
                ta,
                &["on_kelytra_registered", "on_kelytra_deposited"],
                inj,
            )
            .await?;
            "kelytra first buy"
        }
        Step::TaxGate => {
            // msg min_out = ceil(floor / 0.985); pool 999 doesn't exist: Rhea refuses, wNEAR comes back
            let id: u64 = okr(place_taxed(json!([env.rhea.id()]), None).await?)?.json::<String>()?.parse()?;
            orders.push(id);
            if let Some(f) = fill {
                fill_max(c, ta, f, f.order_tpl.unwrap_or(id), exp_day).await?;
            }
            let ops = json!([reg_taxed, {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": NEAR.to_string(),
                "msg": classic(999, env.wrap.id(), c.taxed.as_str(), NEAR, need), "gas": (100 * TGAS).to_string()}}]);
            let r = fire_one(
                c,
                out,
                "tax-gated fire",
                fire_tx(id, ops, true),
                relayer.id(),
                ta,
                &["on_tax_gate", "on_swap_settled"],
                inj,
            )
            .await?;
            if inj.is_none()
                && (r.logs().iter().any(|l| l.contains("tax_gate_refused"))
                    || !r.receipt_outcomes().iter().any(|o| o.executor_id == *env.rhea.id()))
            {
                out.misses.push(format!("tax-gated fire: the gate didn't pass to Rhea: {:?}", r.logs()));
            }
            "tax-gated fire"
        }
        Step::OneClick | Step::OneClickSwapRefused => {
            // the step, before `s` below names the signed quote
            let refused = s == Step::OneClickSwapRefused;
            let (q, dpid) = (&c.q1c, &c.dpid1c);
            let now = env.now_ns().await?;
            let (amount, q_quoted) = (NEAR, NEAR / 2);
            let (s, sig) = oneclick_signed(&json!({
                "dry": false, "swapType": "EXACT_INPUT", "depositType": "INTENTS",
                "originAsset": format!("nep141:{}", env.wrap.id()), "destinationAsset": format!("nep141:{}", q.id()),
                "amount": amount.to_string(), "amountIn": amount.to_string(),
                "refundTo": ta, "refundType": "INTENTS", "recipient": ta, "recipientType": "INTENTS",
                "slippageTolerance": 100, "minAmountOut": (q_quoted * 99 / 100).to_string(), "amountOut": q_quoted.to_string(),
                "amountInUsd": "5.00", "amountOutUsd": "4.97", "deadline": iso(now + 600_000_000_000), "timestamp": iso(now),
                "depositAddress": "ab".repeat(32), "depositMemo": null, "customRecipientMsg": null}));
            let cont = json!({"token_out": env.meme.id(), "dexes": [env.dcl.id()], "min_final": "1"});
            let op = json!({"IntentsSwap": {"signed_quote": s, "signature": sig, "q": q.id(), "cont": cont,
                "cont_deadline_ns": (now + 600_000_000_000).to_string()}});
            let reg = |t: &AccountId| json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}});
            let ops =
                json!([reg(q.id()), reg(env.meme.id()), {"NearDeposit": {"amount": amount.to_string()}}, op]);
            let r = exec_tx(ops, "g7i", 3 * NEAR, soon, 300).transact().await?;
            if inj.is_none() {
                out.misses
                    .extend(g7_rows(env, "1click funding", &r, u.device.id(), ta, &[], &mut out.rows).await?);
            }
            let route: Option<Value> =
                env.worker.view(ta, "get_route").args_json(json!({"id": "g7i"})).await?.json()?;
            match route.as_ref().and_then(|r| r["cont_id"].as_str()) {
                None => out
                    .misses
                    .push(format!("1click funding: no continuation (route {route:?}): {:?}", r.logs())),
                Some(cont_id) => {
                    if let Some(f) = fill {
                        let tpl = f
                            .order_tpl
                            .ok_or_else(|| anyhow::anyhow!("a 1Click fill needs a template order"))?;
                        fill_max(c, ta, f, tpl, exp_day).await?;
                    }
                    let solver = sub(
                        &env.root,
                        &format!("{}-sv", u.owner.id().as_str().split('.').next().unwrap_or("u")),
                        5 * NEAR,
                    )
                    .await?;
                    ok(q.call("mint")
                        .args_json(json!({"account_id": solver.id(), "amount": NEAR.to_string()}))
                        .transact()
                        .await?)?;
                    ok(solver
                        .call(q.id(), "ft_transfer_call")
                        .args_json(json!({"receiver_id": &c.intents, "amount": q_quoted.to_string(), "msg": ta.to_string()}))
                        .deposit(NearToken::from_yoctonear(1))
                        .gas(Gas::from_tgas(100))
                        .transact()
                        .await?)?;
                    // OneClickSwapRefused: the same pair at a fee tier no pool was created at (a DCL pool id names
                    // its tokens sorted, as TaxChain's): DCL refuses it and the Q comes back
                    let pool = if refused {
                        let mut pair = [q.id().as_str(), env.meme.id().as_str()];
                        pair.sort();
                        format!("{}|{}|10000", pair[0], pair[1])
                    } else {
                        dpid.clone()
                    };
                    let swap = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": q_quoted.to_string(),
                        "msg": json!({"Swap": {"pool_ids": [pool], "output_token": env.meme.id(), "min_output_amount": "1"}}).to_string(),
                        "gas": (80 * TGAS).to_string()}});
                    // W4b: what the executor attaches to this continuation (ceiling::cont_pull_tgas)
                    let tgas = ceiling::cont_pull_tgas(&swap);
                    let tx = u
                        .device
                        .call(ta, "execute_order")
                        .args_json(json!({"order_id": cont_id, "ops": [{"IntentsPull": {"token": q.id(), "amount": q_quoted.to_string()}}, swap]}))
                        .gas(Gas::from_tgas(tgas));
                    let _ = fire_one(
                        c,
                        out,
                        "1click continuation",
                        tx,
                        u.device.id(),
                        ta,
                        &["on_cont_pulled", "on_cont_swapped"],
                        inj,
                    )
                    .await?;
                    let route: Value =
                        env.worker.view(ta, "get_route").args_json(json!({"id": "g7i"})).await?.json()?;
                    if route["pending"] == true {
                        out.end.push(format!("1click continuation: the route is still pending: {route}"));
                    }
                    // the max-input rows: the exit each measures (on_cont_swapped's route_done, chain/exec.rs:1928-1932)
                    let exit = if refused { "Held" } else { "Done" };
                    if fill.is_some() && inj.is_none() && route["state"] != exit {
                        out.misses
                            .push(format!("1click continuation: never reached its {exit} exit: {route}"));
                    }
                }
            }
            "1click continuation"
        }
        Step::OneClickRefund | Step::OneClickRefundRefused => {
            // the step, read first (nothing below names a quote `s`)
            let refused = s == Step::OneClickRefundRefused;
            let name = if refused { "1click refund, delivery present" } else { "1click refund" };
            let q = &c.q1c;
            let now = env.now_ns().await?;
            let (amount, q_quoted) = (NEAR, NEAR / 2);
            // OneClick's funding: the same quote and continuation terms
            let (sq, sig) = oneclick_signed(&json!({
                "dry": false, "swapType": "EXACT_INPUT", "depositType": "INTENTS",
                "originAsset": format!("nep141:{}", env.wrap.id()), "destinationAsset": format!("nep141:{}", q.id()),
                "amount": amount.to_string(), "amountIn": amount.to_string(),
                "refundTo": ta, "refundType": "INTENTS", "recipient": ta, "recipientType": "INTENTS",
                "slippageTolerance": 100, "minAmountOut": (q_quoted * 99 / 100).to_string(), "amountOut": q_quoted.to_string(),
                "amountInUsd": "5.00", "amountOutUsd": "4.97", "deadline": iso(now + 600_000_000_000), "timestamp": iso(now),
                "depositAddress": "ab".repeat(32), "depositMemo": null, "customRecipientMsg": null}));
            let cont = json!({"token_out": env.meme.id(), "dexes": [env.dcl.id()], "min_final": "1"});
            let op = json!({"IntentsSwap": {"signed_quote": sq, "signature": sig, "q": q.id(), "cont": cont,
                "cont_deadline_ns": (now + 600_000_000_000).to_string()}});
            let reg = |t: &AccountId| json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}});
            let ops =
                json!([reg(q.id()), reg(env.meme.id()), {"NearDeposit": {"amount": amount.to_string()}}, op]);
            let funding = exec_tx(ops, "g7i", 3 * NEAR, soon, 300).transact().await?;
            let route: Option<Value> =
                env.worker.view(ta, "get_route").args_json(json!({"id": "g7i"})).await?.json()?;
            match route.as_ref().and_then(|x| x["cont_id"].as_str()) {
                None => out
                    .misses
                    .push(format!("{name}: no continuation (route {route:?}): {:?}", funding.logs())),
                Some(cont_id) => {
                    // the route's `cont_deadline_ns` and `quote_deadline_ns` (Route's borsh ends with them, then
                    // `credited`, `spent`, `state`, `cont_id`, `pending`, `pending_height`: 66 B, chain/store.rs) an
                    // hour back: past the quote's deadline (`cont_step`'s refund_ok), 23 h inside the grace
                    let k = [b"rt".as_slice(), b"g7i".as_slice()].concat();
                    let mut raw = ceiling::raw_record(&env.worker, ta, &k)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("{name}: no route record"))?;
                    let at = raw.len() - 66;
                    for off in [at, at + 8] {
                        let v = u64::from_le_bytes(raw[off..off + 8].try_into()?) - 3_600_000_000_000;
                        raw[off..off + 8].copy_from_slice(&v.to_le_bytes());
                    }
                    env.worker.patch_state(ta, &k, &raw).await?;
                    if let Some(f) = fill {
                        let tpl = f
                            .order_tpl
                            .ok_or_else(|| anyhow::anyhow!("a 1Click fill needs a template order"))?;
                        fill_max(c, ta, f, tpl, exp_day).await?;
                    }
                    let solver = sub(
                        &env.root,
                        &format!("{}-sv", u.owner.id().as_str().split('.').next().unwrap_or("u")),
                        5 * NEAR,
                    )
                    .await?;
                    if refused {
                        // 1Click delivered: Q at the quoted amount (>= q_min) in the account's intents balance
                        ok(q.call("mint")
                            .args_json(json!({"account_id": solver.id(), "amount": NEAR.to_string()}))
                            .transact()
                            .await?)?;
                        ok(solver
                            .call(q.id(), "ft_transfer_call")
                            .args_json(json!({"receiver_id": &c.intents, "amount": q_quoted.to_string(), "msg": ta.to_string()}))
                            .deposit(NearToken::from_yoctonear(1))
                            .gas(Gas::from_tgas(100))
                            .transact()
                            .await?)?;
                    } else {
                        // 1Click refunded: the wNEAR back in the account's intents balance (v170_routes.rs
                        // `Buy::refund`; near_deposit registers the solver out of the deposit)
                        ok(solver
                            .call(env.wrap.id(), "near_deposit")
                            .args_json(json!({}))
                            .deposit(NearToken::from_yoctonear(amount + STORAGE))
                            .transact()
                            .await?)?;
                        ok(solver
                            .call(env.wrap.id(), "ft_transfer_call")
                            .args_json(json!({"receiver_id": &c.intents, "amount": amount.to_string(), "msg": ta.to_string()}))
                            .deposit(NearToken::from_yoctonear(1))
                            .gas(Gas::from_tgas(100))
                            .transact()
                            .await?)?;
                    }
                    // the refund pull of the whole origin (`cont_step`: wNEAR, within the slippage of `funded`), at
                    // what the executor attaches to it (W22: ceiling::cont_refund_tgas)
                    let tx = u
                        .device
                        .call(ta, "execute_order")
                        .args_json(json!({"order_id": cont_id, "ops": [{"IntentsPull": {"token": env.wrap.id(), "amount": amount.to_string()}}]}))
                        .gas(Gas::from_tgas(ceiling::cont_refund_tgas()));
                    let ran: &[&str] = if refused {
                        &["on_cont_refund_check"]
                    } else {
                        &["on_cont_refund_check", "on_cont_pulled"]
                    };
                    let r = fire_one(c, out, name, tx, u.device.id(), ta, ran, inj).await?;
                    let route: Value =
                        env.worker.view(ta, "get_route").args_json(json!({"id": "g7i"})).await?.json()?;
                    if route["pending"] == true {
                        out.end.push(format!("{name}: the route is still pending: {route}"));
                    }
                    // the exit each measures: refused, the route stays Funded; else the pull ends it Refunded
                    let exit = if refused { "Funded" } else { "Refunded" };
                    let logged = !refused || r.logs().iter().any(|l| l.contains("\"route_refund_refused\""));
                    if inj.is_none() && (route["state"] != exit || !logged) {
                        out.misses
                            .push(format!("{name}: never reached its {exit} exit: {route} {:?}", r.logs()));
                    }
                }
            }
            name
        }
        Step::OneClickFund | Step::OneClickFundFailed => {
            // the step, read first (nothing below names a quote `s`)
            let failed = s == Step::OneClickFundFailed;
            let name = if failed {
                "1click funding refused by wrap"
            } else {
                "1click funding at the admitting fill"
            };
            let q = &c.q1c;
            if let Some(f) = fill {
                let tpl = f
                    .order_tpl
                    .ok_or_else(|| anyhow::anyhow!("a 1Click fund fill needs a template order"))?;
                fill_max(c, ta, f, tpl, exp_day).await?;
            }
            // refused: more than the account's wNEAR, none wrapped first, so wrap's transfer fails whole
            let wnear: String = env
                .worker
                .view(env.wrap.id(), "ft_balance_of")
                .args_json(json!({"account_id": ta}))
                .await?
                .json()?;
            let amount = if failed { wnear.parse::<u128>()? + NEAR / 2 } else { NEAR };
            let q_quoted = amount / 2;
            // the quote and the execute's expiry after the fill (TRADE_QUOTE_MAX_AGE 60 s); a deposit address other
            // than the template route's (`mark_quote_used`); the id at MAX_ORDER_ID_LEN 64 (policy.rs:9)
            let now = env.now_ns().await?;
            let (sq, sig) = oneclick_signed(&json!({
                "dry": false, "swapType": "EXACT_INPUT", "depositType": "INTENTS",
                "originAsset": format!("nep141:{}", env.wrap.id()), "destinationAsset": format!("nep141:{}", q.id()),
                "amount": amount.to_string(), "amountIn": amount.to_string(),
                "refundTo": ta, "refundType": "INTENTS", "recipient": ta, "recipientType": "INTENTS",
                "slippageTolerance": 100, "minAmountOut": (q_quoted * 99 / 100).to_string(), "amountOut": q_quoted.to_string(),
                "amountInUsd": "5.00", "amountOutUsd": "4.97", "deadline": iso(now + 600_000_000_000), "timestamp": iso(now),
                "depositAddress": "ef".repeat(32), "depositMemo": null, "customRecipientMsg": null}));
            let cont = json!({"token_out": env.meme.id(), "dexes": [env.dcl.id()], "min_final": "1"});
            let op = json!({"IntentsSwap": {"signed_quote": sq, "signature": sig, "q": q.id(), "cont": cont,
                "cont_deadline_ns": (now + 600_000_000_000).to_string()}});
            let reg = |t: &AccountId| json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}});
            let mut ops = vec![reg(q.id()), reg(env.meme.id())];
            if !failed {
                ops.push(json!({"NearDeposit": {"amount": amount.to_string()}}));
            }
            ops.push(op);
            let rid = format!("{:x<64}", "cbo");
            let ops = Value::Array(ops);
            let tgas = if fill.is_some_and(|f| f.exact) { ceiling::exec_tgas(&ops) } else { 300 };
            // max_in: 2x the amount, at most the account's max_trade (check_caps, policy.rs:110: the refused shape's
            // amount, its wNEAR + 0.5 N, at 2x is past a 5 N cap: E_CAP_TRADE before wrap ever refuses)
            let cfg: Value = env.worker.view(ta, "get_config").await?.json()?;
            let max_trade: u128 = cfg["caps"]["max_trade_yocto"].as_str().unwrap_or("0").parse()?;
            anyhow::ensure!(amount <= max_trade, "{name}: amount {amount} past max_trade {max_trade}");
            let tx = exec_tx(ops, &rid, (2 * amount).min(max_trade), now + 60_000_000_000, tgas);
            let r = fire_one(c, out, name, tx, u.device.id(), ta, &["on_route_funded"], inj).await?;
            let route: Option<Value> =
                env.worker.view(ta, "get_route").args_json(json!({"id": &rid})).await?.json()?;
            // the exit each measures: delivered whole, the route Funded; refused, it ends Refunded
            let exit = if failed { "Refunded" } else { "Funded" };
            if inj.is_none() && route.as_ref().is_none_or(|x| x["state"] != exit) {
                out.misses
                    .push(format!("{name}: never reached its {exit} exit (route {route:?}): {:?}", r.logs()));
            }
            if let Some(f) = fill {
                // the shape at the callback: the execute's sweep closed `f.closes()`, the execute listed its own (a
                // Refunded route leaves the index again)
                let listed = ceiling::raw_record(&env.worker, ta, b"ri")
                    .await?
                    .map_or(0, |b| borsh::from_slice::<Vec<String>>(&b).map_or(0, |v| v.len()));
                let want = f.funded + f.held - f.closes() + usize::from(!failed);
                let closed = routes_expired_count(&r);
                println!("{name}: {listed} listed after it; the execute closed {closed}");
                if inj.is_none() && listed != want {
                    out.misses.push(format!("{name}: the shape is {listed} listed after it, not {want}"));
                }
                if inj.is_none() && f.exact && closed != f.closes() {
                    out.misses.push(format!(
                        "{name}: the shape is {closed} closed at the exact attach, not listing_need {}",
                        f.closes()
                    ));
                }
            }
            name
        }
        Step::NearrrOrder | Step::NearrrOrderRefunded | Step::NearrrOrderTaxRefused => {
            // the step's exit and min_out, read first
            let (name, min_out, event) = match s {
                Step::NearrrOrderRefunded => {
                    ("nearrr order, pad refunded", 10u128.pow(30), "nearrr_refunded")
                }
                Step::NearrrOrderTaxRefused => {
                    ("nearrr order, pad bound overflows", u128::MAX / 10_000 + 1, "nearrr_tax_refused")
                }
                _ => ("nearrr order fill", 1, "order_filled"),
            };
            let tax_refused = s == Step::NearrrOrderTaxRefused;
            let amount = NEAR / 2;
            let placed = u
                .device
                .call(ta, "place_order")
                .args_json(json!({"token_in": env.wrap.id(), "token_out": NEARRR_TOKEN, "amount_in": amount.to_string(),
                    "min_out": min_out.to_string(), "trigger_meta": &trigger, "expires_at_ns": exp_day.to_string(),
                    "dexes": [NEARRR]}))
                .gas(Gas::from_tgas(300))
                .transact()
                .await?;
            let id: u64 = okr(placed)?.json::<String>()?.parse()?;
            orders.push(id);
            if let Some(f) = fill {
                fill_max(c, ta, f, f.order_tpl.unwrap_or(id), exp_day).await?;
            }
            // a relayer fire registers its output (C70-85), as Step::Nearrr's device buy; the clients' 235 TGas leg
            let ops = json!([{"StorageDeposit": {"token": NEARRR_TOKEN, "amount": "2210000000000000000000"}},
                {"CurveBuy": {"venue": NEARRR, "market": NEARRR_TOKEN, "amount": amount.to_string(),
                    "min_out": min_out.to_string(), "gas": (NEARRR_BUY_TGAS_170 * TGAS).to_string()}}]);
            // past 300 on 1.7.0 beside its deposit (301): the executor's executeOrderGas
            let tgas = ceiling::fire_tgas(&ops, false);
            let tx = relayer
                .call(ta, "execute_order")
                .args_json(json!({"order_id": id.to_string(), "ops": ops, "revision": "0"}))
                .gas(Gas::from_tgas(tgas));
            let ran: &[&str] = if tax_refused {
                &["on_nearrr_tax"]
            } else {
                &["on_nearrr_tax", "on_nearrr_before", "on_nearrr_settled"]
            };
            let r = fire_one(c, out, name, tx, relayer.id(), ta, ran, inj).await?;
            if inj.is_none() && !r.logs().iter().any(|l| l.contains(&format!("\"{event}\""))) {
                out.misses.push(format!("{name}: never reached its exit ({event}): {:?}", r.logs()));
            }
            name
        }
        Step::TaxChain => {
            // wNEAR -> Q on Rhea classic, Q -> TAXED on DCL whose gate passes; leg 2's pool doesn't exist: DCL
            // refuses it, the route holds Q
            let (q, pool) = (&c.qgc, c.pool_gc);
            let mid: String = env
                .rhea
                .view("get_return")
                .args_json(json!({"pool_id": pool, "token_in": env.wrap.id(), "amount_in": NEAR.to_string(), "token_out": q.id()}))
                .await?
                .json()?;
            let mid: u128 = mid.parse()?;
            let (min_mid, max_mid) = (mid * 99 / 100, mid * 101 / 100);
            let via = json!({"q": q.id(), "leg1_dex": env.rhea.id(), "leg2_dex": env.dcl.id(), "min_mid": min_mid.to_string(),
                "max_mid": max_mid.to_string()});
            let id: u64 = okr(place_taxed(json!([env.rhea.id(), env.dcl.id()]), Some(via)).await?)?
                .json::<String>()?
                .parse()?;
            orders.push(id);
            if let Some(f) = fill {
                fill_max(c, ta, f, f.order_tpl.unwrap_or(id), exp_day).await?;
            }
            // a DCL pool id names its tokens sorted; no such pool exists
            let mut pair = [q.id().as_str(), c.taxed.as_str()];
            pair.sort();
            let leg2 = json!({"Swap": {"pool_ids": [format!("{}|{}|2000", pair[0], pair[1])], "output_token": &c.taxed,
                "min_output_amount": need.to_string()}});
            // a Chain also registers Q (C70-85; free when registered)
            let ops = json!([reg_taxed, {"StorageDeposit": {"token": q.id(), "amount": "0"}}, {"Chain": {
                "leg1": {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": NEAR.to_string(),
                    "msg": classic(pool, env.wrap.id(), q.id().as_str(), NEAR, min_mid), "gas": (80 * TGAS).to_string()}},
                "leg2": {"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": "0", "msg": leg2.to_string(),
                    "gas": (60 * TGAS).to_string()}},
                "q": q.id(), "min_mid": min_mid.to_string(), "max_mid": max_mid.to_string(), "min_final": need.to_string()}}]);
            let r = fire_one(
                c,
                out,
                "tax-gated Chain fire",
                fire_tx(id, ops, true),
                relayer.id(),
                ta,
                &["on_tax_gate_chain", "on_chain_measured"],
                inj,
            )
            .await?;
            if inj.is_none()
                && (r.logs().iter().any(|l| l.contains("tax_gate_refused"))
                    || !r.receipt_outcomes().iter().any(|o| o.executor_id == *env.dcl.id()))
            {
                out.misses.push(format!(
                    "tax-gated Chain fire: the gate refused or leg 2 never reached DCL: {:?}",
                    r.logs()
                ));
            }
            "tax-gated Chain fire"
        }
        Step::ChainExcess => {
            // leg 1's whole delta (`mid`) is above `max_mid` (97 %): credited = max_mid, the 3 % left is the excess
            let (q, pool, dpid) = (&c.q, c.pool, &c.dpid);
            let mid: String = env
                .rhea
                .view("get_return")
                .args_json(json!({"pool_id": pool, "token_in": env.wrap.id(), "amount_in": NEAR.to_string(), "token_out": q.id()}))
                .await?
                .json()?;
            let mid: u128 = mid.parse()?;
            let (min_mid, max_mid) = (mid * 90 / 100, mid * 97 / 100);
            let via = json!({"q": q.id(), "leg1_dex": env.rhea.id(), "leg2_dex": env.dcl.id(), "min_mid": min_mid.to_string(),
                "max_mid": max_mid.to_string()});
            let placed = u
                .device
                .call(ta, "place_order")
                .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": NEAR.to_string(),
                    "min_out": "1", "trigger_meta": &trigger, "expires_at_ns": exp_day.to_string(),
                    "dexes": [env.rhea.id(), env.dcl.id()], "via": via}))
                .gas(Gas::from_tgas(300))
                .transact()
                .await?;
            let id: u64 = okr(placed)?.json::<String>()?.parse()?;
            orders.push(id);
            if let Some(f) = fill {
                fill_max(c, ta, f, f.order_tpl.unwrap_or(id), exp_day).await?;
            }
            let leg2 = json!({"Swap": {"pool_ids": [dpid], "output_token": env.meme.id(), "min_output_amount": "1"}});
            let ops = json!([{"StorageDeposit": {"token": env.meme.id(), "amount": "0"}},
                {"StorageDeposit": {"token": q.id(), "amount": "0"}}, {"Chain": {
                "leg1": {"FtTransferCall": {"token": env.wrap.id(), "receiver_id": env.rhea.id(), "amount": NEAR.to_string(),
                    "msg": classic(pool, env.wrap.id(), q.id().as_str(), NEAR, min_mid), "gas": (80 * TGAS).to_string()}},
                "leg2": {"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": "0", "msg": leg2.to_string(),
                    "gas": (80 * TGAS).to_string()}},
                "q": q.id(), "min_mid": min_mid.to_string(), "max_mid": max_mid.to_string(), "min_final": "1"}}]);
            let r = fire_one(
                c,
                out,
                "Chain fire, excess over max_mid",
                fire_tx(id, ops, false),
                relayer.id(),
                ta,
                &["on_chain_measured", "on_chain_settled"],
                inj,
            )
            .await?;
            if inj.is_none()
                && !(r.logs().iter().any(|l| l.contains("excess_mid"))
                    && r.logs().iter().any(|l| l.contains("order_filled")))
            {
                out.misses.push(format!(
                    "Chain fire, excess: not filled with an excess_mid Held record: {:?}",
                    r.logs()
                ));
            }
            "Chain fire, excess over max_mid"
        }
        Step::ChainFund => {
            // MEME -> Q (`c.q`) on DCL, then Q funds a FLEX sell quote into intents (venues_chain.rs
            // `intents_sell_fund_pull_and_refund`, its amounts); intents registered on Q, the account given MEME
            let (q, dpid) = (&c.q, &c.dpid);
            ok(q.call("mint")
                .args_json(json!({"account_id": &c.intents, "amount": "0"}))
                .transact()
                .await?)?;
            ok(env
                .meme
                .call("mint")
                .args_json(json!({"account_id": ta, "amount": NEAR.to_string()}))
                .transact()
                .await?)?;
            if let Some(f) = fill {
                let tpl =
                    f.order_tpl.ok_or_else(|| anyhow::anyhow!("a Chain fund fill needs a template order"))?;
                fill_max(c, ta, f, tpl, exp_day).await?;
            }
            // the quote, the execute's expiry and its id after the fill (TRADE_QUOTE_MAX_AGE 60 s); a deposit address
            // other than the template route's (`mark_quote_used`); the id at MAX_ORDER_ID_LEN 64 (policy.rs:9)
            let now = env.now_ns().await?;
            let (sq, sig) = oneclick_signed(&json!({
                "dry": false, "swapType": "FLEX_INPUT", "depositType": "INTENTS",
                "originAsset": format!("nep141:{}", q.id()), "destinationAsset": format!("nep141:{}", env.wrap.id()),
                "amount": (2 * NEAR).to_string(), "amountIn": (2 * NEAR).to_string(), "minAmountIn": (NEAR / 10).to_string(),
                "refundTo": ta, "refundType": "INTENTS", "recipient": ta, "recipientType": "INTENTS",
                "slippageTolerance": 100, "minAmountOut": (NEAR * 99 / 100).to_string(), "amountOut": NEAR.to_string(),
                "amountInUsd": "5.00", "amountOutUsd": "4.97", "deadline": iso(now + 600_000_000_000), "timestamp": iso(now),
                "depositAddress": "cd".repeat(32), "depositMemo": null, "customRecipientMsg": null}));
            let leg1 = json!({"FtTransferCall": {"token": env.meme.id(), "receiver_id": env.dcl.id(), "amount": NEAR.to_string(),
                "msg": json!({"Swap": {"pool_ids": [dpid], "output_token": q.id(), "min_output_amount": (NEAR / 2).to_string()}}).to_string(),
                "gas": (80 * TGAS).to_string()}});
            let chain = json!({"Chain": {"leg1": leg1, "leg2": {"IntentsFund": {"signed_quote": sq, "signature": sig}},
                "q": q.id(), "min_mid": (NEAR / 2).to_string(), "max_mid": (2 * NEAR).to_string(),
                "min_final": (NEAR / 100).to_string()}});
            let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": "0"}}, chain]);
            let rid = format!("{:x<64}", "cbf");
            let tgas =
                if fill.is_some_and(|f| f.exact) { ceiling::exec_tgas(&ops) } else { chain_tgas_170() };
            let tx = exec_tx(ops, &rid, 2 * NEAR, now + 60_000_000_000, tgas);
            let r = fire_one(
                c,
                out,
                "chain fund",
                tx,
                u.device.id(),
                ta,
                &["on_chain_measured", "on_chain_funded"],
                inj,
            )
            .await?;
            let route: Option<Value> =
                env.worker.view(ta, "get_route").args_json(json!({"id": &rid})).await?.json()?;
            if inj.is_none() && route.as_ref().is_none_or(|x| x["state"] != "Funded") {
                out.misses.push(format!(
                    "chain fund: never reached a Funded route (route {route:?}): {:?}",
                    r.logs()
                ));
            }
            if let Some(f) = fill {
                // the shape at the callbacks: the execute's sweep closed `f.closes()`, on_chain_funded listed one
                let swept = r.logs().iter().find(|l| l.contains("\"routes_expired\"")).cloned();
                let listed = ceiling::raw_record(&env.worker, ta, b"ri")
                    .await?
                    .map_or(0, |b| borsh::from_slice::<Vec<String>>(&b).map_or(0, |v| v.len()));
                let want = f.funded + f.held - f.closes() + 1;
                let closed = routes_expired_count(&r);
                if inj.is_none() && f.exact && closed != f.closes() {
                    out.misses.push(format!(
                        "chain fund: the shape is {closed} closed at the exact attach, not listing_need {}",
                        f.closes()
                    ));
                }
                println!("chain fund: {listed} listed after it (its own counted); the sweep: {swept:?}");
                if inj.is_none() && listed != want {
                    out.misses.push(format!(
                        "chain fund: the shape is {listed} listed after it, not {want} ({} at its callbacks + its own)",
                        want - 1
                    ));
                }
            }
            "chain fund"
        }
    };
    out.end.extend(ended(env, ta, what, &orders).await?);
    let after = balances(c, ta).await?;
    let moved: Vec<String> = before
        .iter()
        .zip(&after)
        .filter(|((_, b), (_, a))| a != b)
        .map(|((t, b), (_, a))| format!("{t} {:+.4}", (*a as f64 - *b as f64) / 1e24))
        .collect();
    println!("FUNDS {what}{}: {moved:?}", inj.map_or(String::new(), |i| format!(" [{} refused]", i.step)));
    // a refused send (forced failure): nothing was sent, so no token left the account (what was pulled or bought
    // before the refusal lands in it); native NEAR pays the gas and any funding into 1Click
    if inj.is_some() {
        for ((t, b), (_, a)) in before.iter().zip(&after).skip(1).filter(|((_, b), (_, a))| a < b) {
            out.end.push(format!("{what}: {t} left the account on a refused send ({b} -> {a})"));
        }
    }
    Ok(())
}

/// The account's own balances a step can move: native NEAR and every token of the fire set (units of 1e24).
async fn balances(c: &Ctx, ta: &AccountId) -> anyhow::Result<Vec<(String, u128)>> {
    let env = &c.env;
    let mut out = vec![("NEAR".to_string(), env.worker.view_account(ta).await?.balance.as_yoctonear())];
    let tokens: Vec<AccountId> = [env.wrap.id(), c.q.id(), c.q1c.id(), c.qgc.id(), env.meme.id(), &c.taxed]
        .into_iter()
        .cloned()
        .chain([NEARRR_TOKEN.parse()?])
        .collect();
    for t in tokens {
        let b: String =
            env.worker.view(&t, "ft_balance_of").args_json(json!({"account_id": ta})).await?.json()?;
        out.push((t.to_string(), b.parse()?));
    }
    Ok(out)
}

/// Every step on `u`, measured.
pub async fn fires(c: &Ctx, u: &User) -> anyhow::Result<Out> {
    let relayer = prep(c, u).await?;
    let mut out = Out::default();
    for s in STEPS {
        step(c, u, &relayer, s, None, &mut out).await?;
    }
    Ok(out)
}

/// One G7 run: `shape` built on a fresh user, then every step fired on it. The shape's misses are in `misses`.
pub async fn run(shape: Shape) -> anyhow::Result<Out> {
    let c = ctx().await?;
    let u = user(&c, "g7").await?;
    let built = build(&c, &u.account, shape).await?;
    let mut out = fires(&c, &u).await?;
    out.misses.splice(0..0, built);
    Ok(out)
}
