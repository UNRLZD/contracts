//! TA 1.7.0 WP5b (docs/contracts/ta-170-wp5b-layout.md §8; card queue-contract task W3): the measurement and safety
//! rows in the sandbox, on this build or on NT_ACCOUNT_WASM (an older build, for the "before" column):
//! - `wp5b_flatness`: `execute_order`, `execute` (1Click funding) and each config-reading callback burn the same
//!   within 0.5 TGas on a fresh account, at the Typical shape and at the Q4 ceiling (g7_common); prints the Q-E
//!   table (each call's fresh burn, its Typical and ceiling burn, its budget, the 2x verdict). No budget is raised.
//! - `wp5b_forced_failure_unreadable_record`: each config-reading callback with the record it reads made unreadable
//!   (an unknown version byte) between its fire and itself: it refuses its send, the settle runs, nothing is held.
//! - `wp5b_forced_failure_static_gas_at_ceiling`: each such callback at its static gas on the Q4 ceiling: it runs,
//!   its send step and settle run, nothing is held.
//! - `wp5b_migration_from_160`: a 1.6.0 account upgraded to this build and synced holds the per-key layout and lists
//!   the same effective venues as a fresh account of this build; `wp5b_migrate_refuses_a_later_state_version`.
//! - `wp5b_owner_upgrade_flat_in_listed_routes` (C70-78, Q-B), `wp5b_continuation_in_flight_refuses_upgrade`.
//! - `wp5b_qc_wildcard_at_256_venues_{fire,update}` (Q-C conditions 1 and 2), `wp5b_qc_wildcard_update_at_the_ceiling`.
//! - `wp5b_cb_on_chain_settled_at_max_inputs`, `wp5b_cb_on_cont_pulled_at_max_inputs` (the two thin callback margins,
//!   CTO 25 Nov 10:29Z): each callback's exits at the max-input fill (g7_common `fill_max`), its budget asserted equal
//!   to its rule's number on the worst.
//! - `wp5b_cb_on_chain_{measured,funded}_at_max_inputs`, `wp5b_cb_on_cont_swapped_at_max_inputs` (CTO 25 Nov 11:50Z):
//!   the same, the 1Click funding at the admitting fill (`ADMIT_*`) and both `route_done` exits;
//!   `wp5b_cb_on_swap_settled_at_max_inputs`: a buy fill and a builder fill at 1,023 pending, held to GAS_CALLBACK / 2.
//! - card queue-contract W19: every max-input row runs at `max_trigger_meta` 1,024 and `sweep_batch` 64 (`cb_run`);
//!   one equality per fixed budget: `wp5b_cb_gas_tax_gate_cb_at_max_inputs` (on_tax_gate + on_tax_gate_chain),
//!   `wp5b_cb_nearrr_at_max_inputs` (on_nearrr_tax's and on_nearrr_before's own terms), `wp5b_cb_gas_callback_at_max_inputs`
//!   (on_swap_settled, on_route_funded, on_nearrr_settled), and on_cont_refund_check in the GAS_CHAIN_CB fold.
//! - `w20_continuation_fire_at_64_expired_routes` (W20, CTO 25 Nov 13:38Z): a relayer continuation at its exact attach
//!   lands with 64 expired routes listed and closes none; `sweep_routes` closes them on its own gas, fees once; prints
//!   the per-close and closing-write gas (ROUTE_CLOSE_GAS, SWEEP_TAIL_GAS).
//! - `wp5b_entry_gas_overhead_at_max_inputs` (W22, CTO 25 Nov 13:38Z): GAS_OVERHEAD equal to ceil(2 x the worst
//!   no-close door, `execute_order` and `execute`, at max inputs and its exact attach); the full-index funding execute
//!   with its room's close within GAS_OVERHEAD.
//!
//!   cargo test --test v170_wp5b_rows -- --nocapture    [NT_ACCOUNT_WASM=<older build>]
mod g7_common;
mod venues_common;
use g7_common::{Fill, Inject, Out, Shape, Step};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, AccountId};
use serde_json::{json, Value};

/// The flatness bar (ta-170-wp5b-layout.md §8): a config reader burns the same within this on every shape.
const FLAT_TGAS: f64 = 0.5;

/// The callbacks that read the config (WP5b §2 census, read at this build: each `send_ok` caller among the
/// account's callbacks; `on_chain_start` and `on_chain_mid` run only for a 1.6.0-shaped receipt).
const CONFIG_CALLBACKS: [&str; 6] = [
    "on_nearrr_before",
    "on_kelytra_registered",
    "on_tax_gate",
    "on_tax_gate_chain",
    "on_cont_pulled",
    "on_chain_measured",
];

/// A row the flatness bar holds: every `execute_order`, the 1Click funding's `execute`, each config-reading callback.
fn flat_held(what: &str, method: &str) -> bool {
    method == "execute_order"
        || (what == "1click funding" && method == "execute")
        || CONFIG_CALLBACKS.contains(&method)
}

/// `(what, method, nth)` -> burn at 2.0 MB.
fn keyed(o: &Out) -> Vec<((String, String, usize), f64)> {
    let mut seen: std::collections::BTreeMap<(String, String), usize> = Default::default();
    o.rows
        .iter()
        .map(|r| {
            let n = seen.entry((r.what.clone(), r.method.clone())).or_default();
            *n += 1;
            ((r.what.clone(), r.method.clone(), *n), r.at_2mb)
        })
        .collect()
}

/// Flatness (WP5b §8): the same fire set on a fresh account, at Typical and at the Q4 ceiling (three sandboxes at
/// once). Every held row burns within FLAT_TGAS of its fresh burn at both shapes. Prints one table per Q-E: each
/// call's fresh, Typical and ceiling burn (2.0 MB loading), its budget and the 2x verdict at its worst shape.
#[tokio::test]
async fn wp5b_flatness() -> anyhow::Result<()> {
    let (f, t, c) = tokio::try_join!(
        g7_common::run(Shape::Fresh),
        g7_common::run(Shape::Typical),
        g7_common::run(Shape::Ceiling)
    )?;
    let (kf, kt, kc) = (keyed(&f), keyed(&t), keyed(&c));
    let at = |k: &[((String, String, usize), f64)], key: &(String, String, usize)| {
        k.iter().find(|(x, _)| x == key).map(|(_, v)| *v)
    };
    let mut over = vec![];
    for (shape, o) in [("fresh", &f), ("Typical", &t), ("ceiling", &c)] {
        for m in o.misses.iter().filter(|m| m.contains("never ran") || m.contains("the shape is")) {
            over.push(format!("{shape}: {m}"));
        }
    }
    println!("Q-E | step | call | fresh | Typical | ceiling | spread | old budget | half | 2x at the worst");
    for (key, fresh) in &kf {
        let (what, m, _) = key;
        let (ty, ce) = (at(&kt, key), at(&kc, key));
        let worst = [Some(*fresh), ty, ce].into_iter().flatten().fold(f64::MIN, f64::max);
        let spread = [ty, ce].into_iter().flatten().map(|x| (x - fresh).abs()).fold(0.0, f64::max);
        let (budget, half) = match g7_common::g7_budget(m) {
            Some((b, _, true)) => (
                format!("{b:.3}"),
                format!("{:.3} {}", b / 2.0, if worst <= b / 2.0 { "PASS" } else { "FAIL" }),
            ),
            Some((b, _, false)) => (format!("{b:.3}"), "not held to 2x".into()),
            None => ("-".into(), "-".into()),
        };
        let f3 = |x: Option<f64>| x.map_or("not run".to_string(), |v| format!("{v:.3}"));
        println!(
            "Q-E | {what} | {m} | {fresh:.3} | {} | {} | {spread:.3} | {budget} | {half}",
            f3(ty),
            f3(ce)
        );
        if flat_held(what, m) {
            match (ty, ce) {
                (Some(_), Some(_)) if spread <= FLAT_TGAS => {}
                (Some(_), Some(_)) => over.push(format!(
                    "{what}: {m} not flat: fresh {fresh:.3}, Typical {}, ceiling {} (spread {spread:.3} > {FLAT_TGAS})",
                    f3(ty),
                    f3(ce)
                )),
                _ => over.push(format!("{what}: {m} did not run at every shape (Typical {}, ceiling {})", f3(ty), f3(ce))),
            }
        }
    }
    for cb in CONFIG_CALLBACKS {
        if !kf.iter().any(|((_, m, _), _)| m == cb) {
            over.push(format!("{cb}: not measured on the fresh account"));
        }
    }
    println!("FLAT misses ({}):", over.len());
    for o in &over {
        println!("FLAT MISS {o}");
    }
    assert!(over.is_empty(), "flatness: {} misses: {over:#?}", over.len());
    // on_nearrr_tax's own term (GAS_CB_NEARRR_TAX_OWN, W12) is asserted at its max inputs in
    // `wp5b_cb_nearrr_at_max_inputs` (card queue-contract W19: an order fire at the fill, both exits); the Kelytra
    // pair's in venues_kelytra.rs
    Ok(())
}

/// The record each config-reading callback reads, as this build lays it out (read from the code: every callback's
/// send step is `send_ok`, lib.rs, which reads `pc`, `px` and `po` tolerantly and then the row of the venue it
/// re-checks, `vr<id>`, platform/dispatch.rs `row_val`): (step, the record, the callback).
fn injections() -> Vec<(Step, Inject)> {
    let vr = |id: &str| [b"vr".as_slice(), id.as_bytes()].concat();
    let i = |key: Vec<u8>, cb: &'static str| Inject { key, cb, step: cb };
    // the sandbox's venue ids: Env names them under its root (`dcl.<root>`); the base Rhea classic is mainnet's id
    vec![
        (Step::TaxGate, i(vr("v2.ref-finance.near"), "on_tax_gate")),
        (Step::TaxGate, i(b"pc".to_vec(), "on_tax_gate")),
        (Step::TaxGate, i(b"px".to_vec(), "on_tax_gate")),
        (Step::TaxGate, i(b"po".to_vec(), "on_tax_gate")),
        (Step::TaxChain, i(Vec::new(), "on_tax_gate_chain")),
        (Step::Nearrr, i(vr(g7_common::NEARRR), "on_nearrr_before")),
        (Step::Kelytra, i(vr(g7_common::KEL), "on_kelytra_registered")),
        (Step::OneClick, i(Vec::new(), "on_cont_pulled")),
        // chain_mid, run by on_chain_measured, logs its refusal as `on_chain_mid`
        (Step::ChainBuy, Inject { key: Vec::new(), cb: "on_chain_measured", step: "on_chain_mid" }),
    ]
}

/// Forced failure (a) (WP5b §8, end state 3): for each config-reading callback, a fresh account fires the step and
/// the record the callback reads is made unreadable (version byte 0xfe) once the fire's own receipt has run (its fire
/// mark is on the account) and before the callback does. The callback reads it, refuses its send (`send_refused`
/// with its own step: nothing is sent), and the settle runs in it: no receipt of the account fails, no fire mark or
/// Q lock is left, no order is pending. An empty key above = the DCL row (`vr` + the sandbox's DCL id).
#[tokio::test]
async fn wp5b_forced_failure_unreadable_record() -> anyhow::Result<()> {
    let c = g7_common::ctx().await?;
    let mut over = vec![];
    for (n, (s, mut inj)) in injections().into_iter().enumerate() {
        if inj.key.is_empty() {
            inj.key = [b"vr".as_slice(), c.env.dcl.id().as_bytes()].concat();
        }
        let u = g7_common::user(&c, &format!("ff{n}")).await?;
        let relayer = g7_common::prep(&c, &u).await?;
        let mut out = Out::default();
        g7_common::step(&c, &u, &relayer, s, Some(&inj), &mut out).await?;
        let key = String::from_utf8_lossy(&inj.key).to_string();
        println!("FF {s:?} [{key} unreadable at {}]: inject {:?}, end {:?}", inj.cb, out.inject, out.end);
        over.extend(out.inject.into_iter().chain(out.end).map(|m| format!("{s:?} [{key}]: {m}")));
    }
    println!("FF misses ({}):", over.len());
    for o in &over {
        println!("FF MISS {o}");
    }
    assert!(over.is_empty(), "forced failure (a): {} misses: {over:#?}", over.len());
    Ok(())
}

/// Forced failure (b) (WP5b §8, end state 3): the Q4 ceiling shape, then every step, each callback given exactly the
/// static gas its fire attaches to it (none of them takes leftover gas). Each callback runs, its send step and settle
/// run (the step after it), no receipt of the account fails, and no fire mark, Q lock or pending order is left.
/// Red at 83cd43dd5: six callbacks ran out of gas at the ceiling and their settles never ran (§1). The gas bars are
/// `g7_fire_callbacks_at_q4_ceiling`'s.
#[tokio::test]
async fn wp5b_forced_failure_static_gas_at_ceiling() -> anyhow::Result<()> {
    let out = g7_common::run(Shape::Ceiling).await?;
    let mut over: Vec<String> = out
        .misses
        .iter()
        .filter(|m| {
            m.contains("never ran")
                || m.contains("failed")
                || m.contains("send_refused")
                || m.contains("the shape is")
        })
        .cloned()
        .collect();
    over.extend(out.end);
    for cb in CONFIG_CALLBACKS {
        if !out.rows.iter().any(|r| r.method == cb) {
            over.push(format!("{cb}: never ran at the ceiling"));
        }
    }
    println!("FF ceiling misses ({}):", over.len());
    for o in &over {
        println!("FF MISS {o}");
    }
    assert!(over.is_empty(), "forced failure (b): {} misses: {over:#?}", over.len());
    Ok(())
}

// ------------------------------------------------------------------------------------------------ migration (Q-F)

async fn owner_do(u: &User, method: &str, args: Value, tgas: u64) -> anyhow::Result<ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn sync(by: &Account, acc: &AccountId, names: &[String]) -> anyhow::Result<ExecutionFinalResult> {
    Ok(by
        .call(acc, "sync_platform_config")
        .args_json(json!({ "pages": names }))
        .deposit(NearToken::from_near(2))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

/// Overlay page `k` at `gen` with entries `ids` (RheaDcl, orderable, at indices from 28k), as the admin publishes it.
fn overlay(k: u64, gen: u32, ids: &[String]) -> serde_json::Map<String, Value> {
    let es: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| json!({"id": id, "idx": 28 * k + i as u64, "family": "RheaDcl", "orderable": true}))
        .collect();
    let mut p = serde_json::Map::new();
    p.insert(format!("venues:{k}"), json!(json!({"gen": gen, "entries": es}).to_string()));
    p
}

/// Q-F (CTO's chain read, ta-170-wp5b-layout.md §9: every live account runs TA 1.6.0): a 1.6.0 account (the fixture)
/// upgraded to this build (NT_ACCOUNT_WASM to compare), given the factory's allocation, then synced with a config of
/// 30 overlay entries on two pages, 2 of them then removed (recovery rows). It holds the per-key layout: one `vr<id>`
/// row per overlay id, a page index `vi<page>` per overlay page, and `pc` the fixed 644 B form (no venue atom in it);
/// and `get_effective_venues` equals a fresh account's of this build synced with the same config.
#[tokio::test]
async fn wp5b_migration_from_160() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let old = env.user("mig160", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "mig-s", 20 * NEAR).await?;
    let hash = env.deploy_global(g7_common::account_code()).await?;
    ok(owner_do(&old, "owner_upgrade", json!({"code_hash": hash}), 300).await?)?;
    assert_eq!(env.config(&old.account).await?["version"], "1.7.0");
    let ps: Value = env.worker.view(&old.account, "get_platform_state").await?.json()?;
    assert_eq!((&ps["allocated"], &ps["platform_paid"]), (&json!(true), &json!("0")));
    // a fresh account of this build: the factory's code moves to it (platform kind, as mainnet's admin sets it)
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": hash, "code_kind": PLATFORM_KIND}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let fresh = env.user("mig170", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let ids: Vec<String> = (0..30).map(|i| format!("m{i:02}x.near")).collect();
    let names = vec!["venues:0".to_string(), "venues:1".to_string()];
    let set = |p: serde_json::Map<String, Value>| {
        env.admin
            .call(env.factory.id(), "set_platform_config")
            .args_json(json!({ "pages": p }))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(300))
            .transact()
    };
    let mut both = overlay(0, 1, &ids[..28]);
    both.extend(overlay(1, 1, &ids[28..]));
    ok(set(both).await?)?;
    for a in [&old.account, &fresh.account] {
        let r = okr(sync(&stranger, a, &names).await?)?;
        assert!(r.logs().iter().any(|l| l.contains("\"config_synced\"")), "{a}: {:?}", r.logs());
    }
    // two removed: recovery rows
    ok(set(overlay(1, 1, &[])).await?)?;
    for a in [&old.account, &fresh.account] {
        let _ = okr(sync(&stranger, a, &names[1..]).await?)?;
    }
    let mut got = vec![];
    for (who, a) in [("upgraded 1.6.0", &old.account), ("fresh", &fresh.account)] {
        let st = env.worker.view_state(a).await?;
        let vr = st.keys().filter(|k| k.starts_with(b"vr")).count();
        let vi: Vec<String> =
            st.keys().filter(|k| k.starts_with(b"vi")).map(|k| format!("vi{:?}", &k[2..])).collect();
        let pc = st.get(b"pc".as_slice()).map_or(0, |v| v.len());
        println!("MIG {who}: {vr} vr rows, page indices {vi:?}, pc {pc} B");
        got.push((who, vr, vi.len(), pc));
    }
    let ev = |a: AccountId| {
        let w = env.worker.clone();
        async move { anyhow::Ok(w.view(&a, "get_effective_venues").await?.json::<Value>()?) }
    };
    let (eo, ef) = (ev(old.account.clone()).await?, ev(fresh.account.clone()).await?);
    println!(
        "MIG get_effective_venues: upgraded {} rows, fresh {} rows",
        eo.as_array().map_or(0, |a| a.len()),
        ef.as_array().map_or(0, |a| a.len())
    );
    assert_eq!(eo, ef, "the upgraded account lists the fresh account's effective venues");
    for (who, vr, vi, pc) in got {
        assert_eq!(
            (vr, pc),
            (30, 644),
            "{who}: a vr row per overlay id (28 + 2 removed), pc the fixed 644 B"
        );
        assert!(vi >= 2, "{who}: a page index per overlay page read ({vi})");
    }
    Ok(())
}

/// Q-F (CTO 24 Nov): `migrate` refuses a stored state version above this code's `STATE_VERSION` (170):
/// `E_STATE_VERSION`, and the whole upgrade batch reverts (the code stays). The account's `sv` is patched to 171 (a
/// later layout, as after a downgrade), then its owner reinstalls this build. Red at 83cd43dd5 (its migrate reads no
/// later version: the batch installs).
#[tokio::test]
async fn wp5b_migrate_refuses_a_later_state_version() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("svx", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    env.worker.patch_state(&u.account, b"sv", &171u32.to_le_bytes()).await?;
    let r = owner_do(&u, "owner_upgrade", json!({"code_hash": env.code_hash}), 300).await?;
    let why = format!("{:?}", r.receipt_failures());
    println!("SV owner_upgrade at sv 171: {:?}; failures {why}", r.logs());
    assert!(why.contains("E_STATE_VERSION"), "migrate refuses sv 171: {why}");
    let sv = env.worker.view_state(&u.account).prefix(b"sv").await?;
    assert_eq!(
        sv.get(b"sv".as_slice()).map(|v| v.as_slice()),
        Some(171u32.to_le_bytes().as_slice()),
        "nothing rewrote it"
    );
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    Ok(())
}

// ------------------------------------------------------------------------------------------------ C70-78 (Q-B)

/// A borsh `Vec<String>` (the route index `ri`).
fn borsh_ids(ids: &[String]) -> Vec<u8> {
    let mut b = (ids.len() as u32).to_le_bytes().to_vec();
    for id in ids {
        b.extend((id.len() as u32).to_le_bytes());
        b.extend(id.as_bytes());
    }
    b
}

/// The account's own first receipt of `r` (the door), TGas.
fn door_tgas(r: &ExecutionFinalResult, acc: &AccountId) -> f64 {
    r.receipt_outcomes()
        .iter()
        .find(|o| o.executor_id == *acc)
        .map_or(0.0, |o| o.gas_burnt.as_gas() as f64 / 1e12)
}

/// The gas profile of `acc`'s door receipt of `r` (`EXPERIMENTAL_tx_status` metadata), one line per cost, with the
/// count of storage ops each storage line stands for: its gas over the fee nearcore charges for one (near-parameters
/// 0.37.4 `parameters.yaml:189-212`, `82.yaml` for the trie node). Returns `(cost, TGas)`.
async fn door_profile(
    env: &Env,
    what: &str,
    r: &ExecutionFinalResult,
    acc: &AccountId,
) -> anyhow::Result<Vec<(String, f64)>> {
    const FEES: [(&str, f64); 11] = [
        ("STORAGE_READ_BASE", 56_356_845_749.0),
        ("STORAGE_READ_KEY_BYTE", 30_952_533.0),
        ("STORAGE_READ_VALUE_BYTE", 5_611_004.0),
        ("STORAGE_HAS_KEY_BASE", 54_039_896_625.0),
        ("STORAGE_HAS_KEY_BYTE", 30_790_845.0),
        ("TOUCHING_TRIE_NODE", 2_280_000_000.0),
        ("READ_CACHED_TRIE_NODE", 2_280_000_000.0),
        ("STORAGE_WRITE_BASE", 64_196_736_000.0),
        ("STORAGE_WRITE_KEY_BYTE", 70_482_867.0),
        ("STORAGE_WRITE_VALUE_BYTE", 31_018_539.0),
        ("STORAGE_WRITE_EVICTED_BYTE", 32_117_307.0),
    ];
    let sender = &r.outcome().executor_id;
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), sender).await?;
    let g = |v: &Value| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0) as f64;
    let o = st["receipts_outcome"]
        .as_array()
        .and_then(|a| a.iter().find(|o| o["outcome"]["executor_id"] == acc.as_str()).cloned())
        .ok_or_else(|| anyhow::anyhow!("{what}: no receipt on {acc}"))?;
    let mut lines: Vec<(String, f64)> = o["outcome"]["metadata"]["gas_profile"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|p| (p["cost"].as_str().unwrap_or("").to_string(), g(&p["gas_used"])))
        .collect();
    lines.sort_by(|a, b| b.1.total_cmp(&a.1));
    println!("QC PROFILE {what}: burnt {:.3} TGas", g(&o["outcome"]["gas_burnt"]) / 1e12);
    for (c, gas) in &lines {
        let n = FEES.iter().find(|(k, _)| k == c).map(|(_, f)| format!(" = {:.1} x fee", gas / f));
        println!("QC PROFILE {what}:   {c} {:.4} TGas{}", gas / 1e12, n.unwrap_or_default());
    }
    Ok(lines.into_iter().map(|(c, gas)| (c, gas / 1e12)).collect())
}

/// A 1Click route on `u` funded through intents (route id `rid`), Q = `q`: returns its continuation id.
async fn funded_route(
    env: &Env,
    u: &User,
    intents: &AccountId,
    q: &AccountId,
    rid: &str,
) -> anyhow::Result<String> {
    let ck = format!(
        "ed25519:{}",
        bs58::encode(g7_common::oneclick_key().verifying_key().to_bytes()).into_string()
    );
    ok(u.owner
        .call(&u.account, "owner_set_oneclick_config")
        .args_json(json!({"keys": [ck], "max_slippage_bps": 300, "intents": intents}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let ta = &u.account;
    let now = env.now_ns().await?;
    let (amount, q_quoted) = (NEAR, NEAR / 2);
    let (s, sig) = g7_common::oneclick_signed(&json!({
        "dry": false, "swapType": "EXACT_INPUT", "depositType": "INTENTS",
        "originAsset": format!("nep141:{}", env.wrap.id()), "destinationAsset": format!("nep141:{q}"),
        "amount": amount.to_string(), "amountIn": amount.to_string(),
        "refundTo": ta, "refundType": "INTENTS", "recipient": ta, "recipientType": "INTENTS",
        "slippageTolerance": 100, "minAmountOut": (q_quoted * 99 / 100).to_string(), "amountOut": q_quoted.to_string(),
        "amountInUsd": "5.00", "amountOutUsd": "4.97", "deadline": g7_common::iso(now + 600_000_000_000),
        "timestamp": g7_common::iso(now), "depositAddress": "ab".repeat(32), "depositMemo": null, "customRecipientMsg": null}));
    let cont = json!({"token_out": env.meme.id(), "dexes": [env.dcl.id()], "min_final": "1"});
    let op = json!({"IntentsSwap": {"signed_quote": s, "signature": sig, "q": q, "cont": cont,
        "cont_deadline_ns": (now + 600_000_000_000).to_string()}});
    let reg = |t: &AccountId| json!({"StorageDeposit": {"token": t, "amount": STORAGE.to_string()}});
    let ops = json!([reg(q), reg(env.meme.id()), {"NearDeposit": {"amount": amount.to_string()}}, op]);
    let r = env.exec(&u.device, ta, ops, rid, 3 * NEAR).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?}", r.failures());
    let route: Value = env.worker.view(ta, "get_route").args_json(json!({"id": rid})).await?.json()?;
    Ok(route["cont_id"].as_str().expect("a continuation").to_string())
}

/// C70-78 on chain (Q-B: the index lists at most MAX_OPEN_ROUTES 16 in flight + MAX_HELD_LISTED 32 held): the owner's
/// `owner_upgrade` door burns the same (within 0.5 TGas) on an account with no route and on one whose index lists 48
/// (16 Funded + 32 Held: a real funded 1Click route's record, and that record with its `state` byte set to Held, each copied to that
/// many ids, the index rewritten to list them). The door is the account's first receipt; the batch's `migrate`
/// (which reads the routes once, for a continuation 1.6.x fired, §5) is printed. Red at 83cd43dd5: its door walked
/// and loaded every listed route.
#[tokio::test]
async fn wp5b_owner_upgrade_flat_in_listed_routes() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (q, _pool, _dpid) = g7_common::q_pools(&env).await?;
    let intents = g7_common::install_intents(&env).await?;
    ok(q.call("mint").args_json(json!({"account_id": &intents, "amount": "0"})).transact().await?)?;
    let a = env.user("r0", 20 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let b = env.user("r48", 20 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": &b.account, "amount": "0"})).transact().await?)?;
    }
    // a Funded route, for real; a Held one: its record with `state` = Held (the route's borsh ends with `state` (1),
    // `cont_id` (8), `pending` (1), `pending_height` (8); RouteState: Funded, Pulled, Done, Held, ...)
    funded_route(&env, &b, &intents, q.id(), "f").await?;
    let st = env.worker.view_state(&b.account).await?;
    let fr = st[b"rtf".as_slice()].clone();
    let mut hr = fr.clone();
    let n = hr.len();
    assert_eq!(hr[n - 18], 0, "Funded");
    hr[n - 18] = 3;
    let mut ids = vec![];
    let mut p = env.worker.patch(&b.account);
    for i in 0..48 {
        let (id, rec) = if i < 32 { (format!("h{i:02}"), &hr) } else { (format!("f{i:02}"), &fr) };
        p = p.state(&[b"rt".as_slice(), id.as_bytes()].concat(), rec);
        ids.push(id);
    }
    p.state(b"ri", &borsh_ids(&ids)).transact().await?;
    let h: Value = env.worker.view(&b.account, "get_route").args_json(json!({"id": "h00"})).await?.json()?;
    assert_eq!(h["state"], "Held", "{h}");
    // the settle windows of the fires above pass first: only the routes are left
    env.worker.fast_forward(310).await?;
    let v2 = env.deploy_global(out("trading_account_upgrade_test")).await?;
    let mut doors = vec![];
    for (n, u) in [(0, &a), (48, &b)] {
        let r = okr(owner_do(u, "owner_upgrade", json!({"code_hash": v2}), 300).await?)?;
        let d = door_tgas(&r, &u.account);
        println!(
            "C70-78 owner_upgrade with {n} listed routes: door {d:.3} TGas; receipts {:?}",
            gas_by_receipt(&r)
        );
        assert_eq!(env.config(&u.account).await?["version"], "upgrade-test");
        doors.push(d);
    }
    assert!(
        (doors[1] - doors[0]).abs() <= 0.5,
        "the door is flat in the routes: 0 {:.3}, 48 {:.3}",
        doors[0],
        doors[1]
    );
    Ok(())
}

/// C70-78 guard on chain: a continuation in flight refuses the owner's upgrade (`E_IN_FLIGHT`) until it ends. A real
/// 1Click route; its continuation's swap leg (Q -> MEME on DCL) is held by the mock Q (`hold_next`), so the pull
/// has run and the swap's settle is live; released, `route_done`, and the upgrade installs. Green at 83cd43dd5 too
/// (the route's `pending`) and here (the continuation's fire mark).
#[tokio::test]
async fn wp5b_continuation_in_flight_refuses_upgrade() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (q, _pool, dpid) = g7_common::q_pools(&env).await?;
    let intents = g7_common::install_intents(&env).await?;
    ok(q.call("mint").args_json(json!({"account_id": &intents, "amount": "0"})).transact().await?)?;
    let u = env.user("cif", 20 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": &u.account, "amount": "0"})).transact().await?)?;
    }
    let cont_id = funded_route(&env, &u, &intents, q.id(), "c").await?;
    let q_quoted = NEAR / 2;
    let solver = sub(&env.root, "solver", 5 * NEAR).await?;
    ok(q.call("mint")
        .args_json(json!({"account_id": solver.id(), "amount": NEAR.to_string()}))
        .transact()
        .await?)?;
    ok(solver
        .call(q.id(), "ft_transfer_call")
        .args_json(
            json!({"receiver_id": &intents, "amount": q_quoted.to_string(), "msg": u.account.to_string()}),
        )
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    env.worker.fast_forward(110).await?;
    let v2 = env.deploy_global(out("trading_account_upgrade_test")).await?;
    let up = || owner_do(&u, "owner_upgrade", json!({"code_hash": v2}), 300);
    let held = || async { anyhow::Ok(q.view("held").await?.json::<u32>()?) };
    let before = held().await?;
    ok(q.call("hold_next").transact().await?)?;
    let swap = json!({"FtTransferCall": {"token": q.id(), "receiver_id": env.dcl.id(), "amount": q_quoted.to_string(),
        "msg": json!({"Swap": {"pool_ids": [dpid], "output_token": env.meme.id(), "min_output_amount": "1"}}).to_string(),
        "gas": (80 * TGAS).to_string()}});
    let tx = u
        .device
        .call(&u.account, "execute_order")
        .args_json(json!({"order_id": cont_id, "ops": [{"IntentsPull": {"token": q.id(), "amount": q_quoted.to_string()}}, swap]}))
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    let mut waited = 0;
    while held().await? == before {
        waited += 1;
        assert!(waited < 1_000, "the continuation's swap never reached the hold");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    fails_with(&up().await?, "E_IN_FLIGHT");
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    ok(q.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    let r = logged_event(&tx, "route_done").await?;
    println!("CIF continuation: {:?}", r.logs());
    ok(up().await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "upgrade-test");
    Ok(())
}

// ------------------------------------------------------------------------------------------------ W20 (the sweep)

/// `(count, fee_paid_total)` of the `routes_expired` event `acc`'s receipts of `r` logged, `(0, 0)` without one.
fn routes_expired(r: &ExecutionFinalResult, acc: &AccountId) -> (u64, u128) {
    r.receipt_outcomes()
        .iter()
        .filter(|o| o.executor_id == *acc)
        .flat_map(|o| o.logs.iter())
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .find(|v| v["event"] == "routes_expired")
        .map_or((0, 0), |v| {
            let paid = v["data"]["fee_paid_total"].as_str().and_then(|s| s.parse().ok());
            (v["data"]["count"].as_u64().unwrap_or(0), paid.unwrap_or(0))
        })
}

/// Card queue-contract WP5b W20 (CTO 25 Nov 13:38Z), rows 1, 2 and 4 on chain. A real funded 1Click route `f` listed
/// after 64 stranded copies of its record (each its own continuation id, `pending` since height 0: `Route::expired`
/// past STRAND_BLOCKS 9,900), `ri`, `rp` and `fe` written to match (the sweep reads `rp`).
/// 1. The relayer fires `f`'s pull-to-hold (its continuation deadline passed) attached exactly as the executor sizes
///    it: its need (2 x GAS_ACTION + GAS_VERIFIER + GAS_CHAIN_CB, chain/exec.rs `need`) + GAS_OVERHEAD, each read from
///    contracts/ta-chain-gas.json (W22: a literal of older constants stood here, short once GAS_CHAIN_CB rose). The door
///    lands and closes none. Red at the base: its sweep ran first and closed the batch (32, ~0.42 TGas each) past the
///    overhead (the CTO ruling: 19.170 TGas at 96 listed before any close), so the door ran out of gas.
/// 2. `sweep_routes` (the owner's account at 34 TGas, at 300, then a stranger's) closes the 64 on its own gas: the fees
///    paid sum to their 64 escrows and `fe` ends at `f`'s alone, as one call closing them all would leave it.
/// 4. That door is the liveness path when no other door has gas to spare (anyone, its caller's gas).
/// Prints each call's door burn and closes, and the per-close and closing-write gas they imply: ROUTE_CLOSE_GAS and
/// SWEEP_TAIL_GAS (chain/store.rs) are set from these.
#[tokio::test]
async fn w20_continuation_fire_at_64_expired_routes() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let (q, _pool, _dpid) = g7_common::q_pools(&env).await?;
    let intents = g7_common::install_intents(&env).await?;
    ok(q.call("mint").args_json(json!({"account_id": &intents, "amount": "0"})).transact().await?)?;
    let u = env.user("w20", 20 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    for t in [&q, &env.meme] {
        ok(t.call("mint").args_json(json!({"account_id": &u.account, "amount": "0"})).transact().await?)?;
    }
    let relayer = g7_common::relayer_of(&env, &u).await?;
    let cont_id = funded_route(&env, &u, &intents, q.id(), "f").await?;
    let f: Value = env.worker.view(&u.account, "get_route").args_json(json!({"id": "f"})).await?.json()?;
    let escrow: u128 = f["fee_escrow"].as_str().unwrap_or("0").parse()?;
    assert!(escrow > 0, "a 1Click buy escrows its fee: {f}");
    let st = env.worker.view_state(&u.account).await?;
    let fr = st[b"rtf".as_slice()].clone();
    let n = fr.len();
    assert_eq!((fr[n - 18], fr[n - 9]), (0, 0), "Funded, not pending");
    let fe0 = st.get(b"fe".as_slice()).map_or(0, |b| u128::from_le_bytes(b[..16].try_into().unwrap()));
    let rp0 = st[b"rp".as_slice()].clone();
    assert_eq!(u32::from_le_bytes(rp0[..4].try_into()?), 1, "f's own entry");
    let ids: Vec<String> = (0..64).map(|i| format!("x{i:02}")).collect();
    let mut p = env.worker.patch(&u.account);
    let mut rp = 65u32.to_le_bytes().to_vec();
    for (i, id) in ids.iter().enumerate() {
        // the route's borsh ends with `state` (1), `cont_id` (8), `pending` (1), `pending_height` (8)
        let mut rec = fr.clone();
        rec[n - 17..n - 9].copy_from_slice(&((1u64 << 63) + 1_000 + i as u64).to_le_bytes());
        rec[n - 9] = 1;
        rec[n - 8..].copy_from_slice(&0u64.to_le_bytes());
        p = p.state(&[b"rt".as_slice(), id.as_bytes()].concat(), &rec);
        // its `rp` entry, borsh (String, u64, Option<u64>): in flight, pending since height 0
        rp.extend((id.len() as u32).to_le_bytes());
        rp.extend(id.as_bytes());
        rp.extend(u64::MAX.to_le_bytes());
        rp.push(1);
        rp.extend(0u64.to_le_bytes());
    }
    rp.extend(&rp0[4..]);
    let mut ri = ids.clone();
    ri.push("f".into());
    // `f` past its continuation deadline (a pull-to-hold): its two deadlines an hour back, as v170_routes.rs `age`
    // (the borsh before `credited` (16), `spent` (16) and the tail above: `cont_deadline_ns`, `quote_deadline_ns`)
    let mut f_rec = fr.clone();
    for off in [n - 66, n - 58] {
        let v = u64::from_le_bytes(f_rec[off..off + 8].try_into()?) - 3_600_000_000_000;
        f_rec[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    p.state(b"rtf", &f_rec)
        .state(b"ri", &borsh_ids(&ri))
        .state(b"rp", &rp)
        .state(b"fe", &(fe0 + 64 * escrow).to_le_bytes())
        .transact()
        .await?;
    // past STRAND_BLOCKS from height 0: the copies are stranded; `f` (its 24 h grace) is not expired
    env.worker.fast_forward(10_000).await?;
    let routes: Value = env.worker.view(&u.account, "get_routes").await?.json()?;
    assert_eq!(routes.as_array().map(Vec::len), Some(65));
    // 1: chain/exec.rs `need` for a pull-to-hold (2 x GAS_ACTION + GAS_VERIFIER + GAS_CHAIN_CB) + GAS_OVERHEAD, from
    // ta-chain-gas.json (GAS_VERIFIER = GAS_FUND - GAS_CHAIN_CB - GAS_ACTION, its `_doc`); the executor's attach
    // (continuationGasTgas "pull" + executeMargin, GAS_OVERHEAD + 10) is the same number
    let (cb, act) = (ceiling::entry_tgas("GAS_CHAIN_CB"), ceiling::entry_tgas("GAS_ACTION"));
    let exact = 2 * act + (ceiling::entry_tgas("GAS_FUND") - cb - act) + cb + ceiling::gas_overhead();
    let pull = json!([{"IntentsPull": {"token": q.id(), "amount": (NEAR / 2).to_string()}}]);
    let r = relayer
        .call(&u.account, "execute_order")
        .args_json(json!({"order_id": cont_id, "ops": pull}))
        .gas(Gas::from_tgas(exact))
        .transact()
        .await?;
    let door = r.receipt_outcomes().iter().find(|o| o.executor_id == u.account).expect("the door");
    println!(
        "W20 ROW 1 execute_order (pull-to-hold) at {exact} TGas, 64 stranded listed: door {:.3} TGas, ok {}, closed {}",
        door_tgas(&r, &u.account),
        door.is_success(),
        routes_expired(&r, &u.account).0
    );
    assert!(door.is_success(), "the exact fire lands: {:?}", r.failures());
    assert_eq!(routes_expired(&r, &u.account).0, 0, "it closed none");
    let fe_of = |st: &std::collections::HashMap<Vec<u8>, Vec<u8>>| {
        st.get(b"fe".as_slice()).map_or(0, |b| u128::from_le_bytes(b[..16].try_into().unwrap()))
    };
    let fe1 = fe_of(&env.worker.view_state(&u.account).await?);
    assert_eq!(fe1, fe0 + 64 * escrow, "the fire moved no escrow");
    // 2 and 4
    let stranger = sub(&env.root, "w20s", 5 * NEAR).await?;
    let (mut rows, mut paid) = (vec![], 0u128);
    for (who, tgas) in [(&u.owner, 34), (&u.owner, 300), (&stranger, 300), (&stranger, 300)] {
        let r = okr(who.call(&u.account, "sweep_routes").gas(Gas::from_tgas(tgas)).transact().await?)?;
        let (k, fee) = routes_expired(&r, &u.account);
        let d = door_tgas(&r, &u.account);
        println!("W20 ROW 2 sweep_routes by {} at {tgas} TGas: closed {k}, door {d:.3} TGas", who.id());
        rows.push((k, d));
        paid += fee;
    }
    assert_eq!(rows.iter().map(|x| x.0).sum::<u64>(), 64, "every copy closed once: {rows:?}");
    assert_eq!(rows[3].0, 0, "none left");
    assert_eq!(paid, 64 * escrow, "each escrow paid once");
    assert_eq!(
        fe_of(&env.worker.view_state(&u.account).await?),
        fe1 - 64 * escrow,
        "the 64 escrows left, `f`'s stays"
    );
    // the measured bounds: a close from the two closing calls' difference, the writes from the first less the no-op
    let ((k1, d1), (k2, d2), (_, d0)) = (rows[0], rows[1], rows[3]);
    if k2 > k1 {
        let close = (d2 - d1) / (k2 - k1) as f64;
        println!(
            "W20 BOUNDS a close {close:.3} TGas (ROUTE_CLOSE_GAS 1), closing writes {:.3} TGas (SWEEP_TAIL_GAS 4), \
             a call closing none {d0:.3} TGas",
            d1 - d0 - k1 as f64 * close
        );
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------------ Q-C

/// Q-C (CTO 24 Nov 15:42Z, W5): a `["*"]` fire at 256 venues costs at most this over the 1-venue control (its measured
/// cost accepted: the snapshot's record read, decode and rewrite, and the `o.dexes` scan).
const QC_FIRE_TGAS: f64 = 0.65;
/// Q-C (CTO 24 Nov 15:42Z, W5): `UpdateOrder ["*"]` at 256 live venues no worse than at 83cd43dd5 (one whole-`pc` read).
const QC_UPDATE_TGAS: f64 = 19.166;

/// Q-C conditions 1 and 2 (CTO 24 Nov 04:37Z, ruled S): at 256 live venues (32 base rows: the env's 3 and 29 Rhea
/// classic rows of ids that hold no contract; 224 RheaDcl overlay entries listed at generation 1, synced two pages a
/// sync), on chain: the `UpdateOrder` execute that sets `["*"]` and the same update to `[rhea]` (the control), then a
/// relayer `execute_order` of each order (both through Rhea classic, on the same pool, after an unmeasured warm-up
/// fire), so the two fires differ only in the snapshot's length. Prints each one's burn and gas profile and the
/// snapshot's length. Returns (the `["*"]` update, the `[rhea]` update, the `["*"]` fire minus the 1-venue fire), TGas
/// at 2.0 MB. `parents` (CTO 24 Nov 20:27Z point 4, W2c): each overlay entry is `x.<sid>.near`, one label under its own
/// dotted parent no index lists, so at W2b `["*"]` read 224 parents' rows by id (the unit row
/// `qc_wildcard_update_reads_only_the_tokens_rows`: 226 reads at W2b, the two tokens' after W2c). `b_pages` (CTO 24 Nov 21:14Z point 6, W2c: the
/// two-space worst case): then generation 2 lists 224 other ids (`y.<sid>.near` with `parents`) and the account lands
/// its first `b_pages` pages (at most 7: the 8th completes the transition), so every row of generation 1 is live in
/// flight beside 28 x `b_pages` rows of generation 2.
async fn qc_at_256_venues(parents: bool, b_pages: u64) -> anyhow::Result<(f64, f64, f64)> {
    let extra: Vec<Value> =
        (0..29).map(|i| json!({"id": format!("b{i:02}.near"), "kind": "RheaClassic"})).collect();
    let var = |k: &str| std::env::var(k).ok().map(|p| std::fs::read(p).expect(k));
    let env = Env::new_with_dexes(var("NT_ACCOUNT_WASM"), var("NT_FACTORY_WASM"), extra).await?;
    let u = env.user("qc", 30 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let stranger = sub(&env.root, "qc-s", 100 * NEAR).await?;
    let sid = |n: u64| -> String {
        [n / 676, n / 26 % 26, n % 26].iter().map(|d| (b'a' + *d as u8) as char).collect()
    };
    for k in 0..8u64 {
        let ids: Vec<String> = (28 * k..28 * k + 28)
            .map(|n| if parents { format!("x.{}.near", sid(n)) } else { sid(n) })
            .collect();
        ok(g7_common::g7_set(&env, overlay(k, 1, &ids)).await?)?;
    }
    for p in 0..4u64 {
        let names = vec![format!("venues:{}", 2 * p), format!("venues:{}", 2 * p + 1)];
        let r = okr(sync(&stranger, &u.account, &names).await?)?;
        assert!(r.logs().iter().any(|l| l.contains("\"config_synced\"")), "{:?}", r.logs());
    }
    if b_pages > 0 {
        let mut b = serde_json::Map::new();
        for k in 0..8u64 {
            let ids: Vec<String> = (28 * k..28 * k + 28)
                .map(|n| if parents { format!("y.{}.near", sid(n)) } else { sid(n + 224) })
                .collect();
            b.extend(overlay(k, 2, &ids));
        }
        ok(g7_common::g7_set(&env, b).await?)?;
        for k in 0..b_pages {
            let r = okr(sync(&stranger, &u.account, &[format!("venues:{k}")]).await?)?;
            assert!(r.logs().iter().any(|l| l.contains("\"config_synced\"")), "{:?}", r.logs());
        }
    }
    let ev: Vec<Value> = env.worker.view(&u.account, "get_effective_venues").await?.json()?;
    let live = ev.iter().filter(|v| v["enabled"] == true && v["removed"] != true).count();
    println!("QC table: {} rows, {live} live", ev.len());
    assert_eq!(
        live,
        256 + 28 * b_pages as usize,
        "32 base + 224 overlay live (+ generation 2's landed pages)"
    );
    let relayer = g7_common::relayer_of(&env, &u).await?;
    let exp = env.now_ns().await? + 24 * g7_common::H;
    let amount = NEAR / 10;
    let place = || {
        u.device
            .call(&u.account, "place_order")
            .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": amount.to_string(),
                "min_out": "1", "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
            .gas(Gas::from_tgas(300))
            .transact()
    };
    let fire = |id: u64, rev: String| {
        relayer
            .call(&u.account, "execute_order")
            .args_json(
                json!({"order_id": id.to_string(), "ops": env.buy_ops(amount, 1, true), "revision": rev}),
            )
            .gas(Gas::from_tgas(300))
            .transact()
    };
    // the account's first fire pays one-time costs (registrations, first writes): fired first, not measured
    let warm: u64 = okr(place().await?)?.json::<String>()?.parse()?;
    let one: u64 = okr(place().await?)?.json::<String>()?.parse()?;
    let any: u64 = okr(place().await?)?.json::<String>()?.parse()?;
    // the control: the same update, to the one venue, so the two fires differ only in the snapshot's length
    let mut updates = vec![];
    for (id, dexes, tag) in [(one, json!([env.rhea.id()]), "qc1"), (any, json!(["*"]), "qcu")] {
        let upd = json!([{"UpdateOrder": {"order_id": id.to_string(), "amount_in": amount.to_string(), "dexes": dexes}}]);
        let r = okr(env.exec(&u.device, &u.account, upd, tag, 0).await?)?;
        door_profile(&env, &format!("UpdateOrder {dexes}"), &r, &u.account).await?;
        updates.push(door_tgas(&r, &u.account) + g7_common::load_gap());
    }
    let update = updates[1];
    let o: Value = env
        .worker
        .view(&u.account, "get_order")
        .args_json(json!({"order_id": any.to_string()}))
        .await?
        .json()?;
    let snap = o["dexes"].as_array().map_or(0, |a| a.len());
    let mut burns = vec![];
    for (what, id) in [("warm-up", warm), ("1-venue order", one), ("[\"*\"] order", any)] {
        let rev = revision(&relayer, &u.account, &id.to_string()).await?;
        let r = okr(fire(id, rev).await?)?;
        assert!(r.logs().iter().any(|l| l.contains("order_filled")), "{what}: {:?}", r.logs());
        let b = door_tgas(&r, &u.account) + g7_common::load_gap();
        println!("QC execute_order of the {what}: {b:.3} TGas at 2.0 MB; receipts {:?}", gas_by_receipt(&r));
        door_profile(&env, &format!("execute_order {what}"), &r, &u.account).await?;
        burns.push(b);
    }
    let spread = burns[2] - burns[1];
    println!(
        "QC UpdateOrder at 256 live: [rhea] {:.3}, [\"*\"] {update:.3} TGas at 2.0 MB; snapshot {snap} ids; fire spread {spread:.3}",
        updates[0]
    );
    Ok((update, updates[0], spread))
}

/// Q-C condition 1 (CTO 24 Nov 15:42Z, W5: the `["*"]` fire accepted at its measured cost, pinned): at 256 live venues
/// the `["*"]` fire burns at most QC_FIRE_TGAS over the 1-venue control (`qc_at_256_venues`).
#[tokio::test]
async fn wp5b_qc_wildcard_at_256_venues_fire() -> anyhow::Result<()> {
    let (_, _, spread) = qc_at_256_venues(false, 0).await?;
    assert!(
        spread <= QC_FIRE_TGAS,
        "the [\"*\"] fire {spread:.3} TGas over the 1-venue fire: past {QC_FIRE_TGAS}"
    );
    Ok(())
}

/// Q-C condition 2 (CTO 24 Nov 15:42Z, W5): `UpdateOrder ["*"]` at 256 live venues burns at most QC_UPDATE_TGAS
/// (`qc_at_256_venues`). Red at W5: one storage read per listed venue puts its floor above the bar; the miss goes to
/// the CTO with the profile, never to a relaxed bar.
#[tokio::test]
async fn wp5b_qc_wildcard_at_256_venues_update() -> anyhow::Result<()> {
    let (update, _, _) = qc_at_256_venues(false, 0).await?;
    assert!(
        update <= QC_UPDATE_TGAS,
        "UpdateOrder [\"*\"] {update:.3} TGas > {QC_UPDATE_TGAS} (83cd43dd5's)"
    );
    Ok(())
}

/// Q-C condition 2 at its worst parent shape (CTO 24 Nov 20:27Z point 4, W2c): 256 live venues whose 224 overlay
/// entries each sit one label under a distinct dotted parent no index lists (`x.<sid>.near`), so `["*"]` reads each
/// parent's row by id (an older generation's recovery row there is a Q-H claimant). Burns at most QC_UPDATE_TGAS.
/// W2b's estimate: about 12.6 TGas over the 256-live bar row (0.056 a read).
#[tokio::test]
async fn wp5b_qc_wildcard_update_at_224_parents() -> anyhow::Result<()> {
    let (update, control, _) = qc_at_256_venues(true, 0).await?;
    println!(
        "QC 224 parents: UpdateOrder [\"*\"] {update:.3} TGas, [rhea] {control:.3}, bar {QC_UPDATE_TGAS}"
    );
    assert!(
        update <= QC_UPDATE_TGAS,
        "UpdateOrder [\"*\"] at 224 distinct parents {update:.3} TGas > {QC_UPDATE_TGAS}"
    );
    Ok(())
}

/// CTO 24 Nov 21:14Z point 6 (W2c): `UpdateOrder ["*"]`'s gas does not grow with the live rows. At the two-space worst
/// case (every row of generation 1 live in flight, each under its own dotted parent, beside 7 landed pages of a
/// generation 2 listing of 224 other ids, also each under its own parent: 32 base + 224 + 196 live), it burns at most
/// QC_UPDATE_TGAS. Before (5dc2858ee): 35.994 TGas at 224 parents alone (one parent row read per row).
#[tokio::test]
async fn w2c_qc_wildcard_update_at_two_spaces_and_parents() -> anyhow::Result<()> {
    let (update, control, _) = qc_at_256_venues(true, 7).await?;
    println!("QC two spaces (224 + 196 under 420 parents): UpdateOrder [\"*\"] {update:.3} TGas, [rhea] {control:.3}");
    assert!(
        update <= QC_UPDATE_TGAS,
        "UpdateOrder [\"*\"] at two spaces {update:.3} TGas > {QC_UPDATE_TGAS}"
    );
    Ok(())
}

/// Q-C (CTO 24 Nov 15:42Z, W5: "well inside one call's gas at the Q4 ceiling too", measured there): `UpdateOrder
/// ["*"]` at the Q4 ceiling (g7_common's `Ceiling`: 1,344 recovery rows over 6 generations, 165 live entries at
/// generation 7, 5 base rows). A measurement row: it prints the burn and the gas profile (the snapshot reads the
/// current generation's page indices and rows, never an older generation's recovery row) and asserts only that the
/// snapshot lists every row of the table; the ruling names no number here.
#[tokio::test]
async fn wp5b_qc_wildcard_update_at_the_ceiling() -> anyhow::Result<()> {
    let c = g7_common::ctx().await?;
    let env = &c.env;
    let u = g7_common::user(&c, "qcc").await?;
    let misses = g7_common::build(&c, &u.account, Shape::Ceiling).await?;
    println!("QC ceiling build: {} sync misses (printed above; not this row's bar)", misses.len());
    let (live, gone, rows, _) = g7_common::census(env, &u.account, Shape::Ceiling).await?;
    assert_eq!((live as u64, gone as u64), Shape::Ceiling.target(), "the ceiling reached");
    let exp = env.now_ns().await? + 24 * g7_common::H;
    let amount = (NEAR / 10).to_string();
    let placed = u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": &amount,
            "min_out": "1", "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    let id: u64 = okr(placed)?.json::<String>()?.parse()?;
    let upd = json!([{"UpdateOrder": {"order_id": id.to_string(), "amount_in": &amount, "dexes": ["*"]}}]);
    let r = okr(env.exec(&u.device, &u.account, upd, "qcc", 0).await?)?;
    door_profile(env, "UpdateOrder [\"*\"] at the ceiling", &r, &u.account).await?;
    let update = door_tgas(&r, &u.account) + g7_common::load_gap();
    let o: Value = env
        .worker
        .view(&u.account, "get_order")
        .args_json(json!({"order_id": id.to_string()}))
        .await?
        .json()?;
    let snap = o["dexes"].as_array().map_or(0, |a| a.len());
    println!(
        "QC UpdateOrder [\"*\"] at the ceiling ({rows} table rows listed, {live} live overlay, {gone} recovery rows): \
         {update:.3} TGas at 2.0 MB; snapshot {snap} ids"
    );
    assert_eq!(snap, rows, "the snapshot lists every row of the table");
    Ok(())
}

// ------------------------------------------------------------------------------------------------ the thin margins

/// `key` of contracts/ta-chain-gas.json's "1.7.0" `callback_inputs` (pinned to chain/exec.rs and lib.rs by the TA
/// crate's tests/chain_gas_file.rs), or NT_<key> for another build's wasm (NT_ACCOUNT_WASM).
fn cb_input(key: &str) -> f64 {
    if let Ok(v) = std::env::var(format!("NT_{key}")) {
        return v.parse().unwrap_or_else(|_| panic!("NT_{key}"));
    }
    let f: Value = serde_json::from_str(include_str!("../../ta-chain-gas.json")).expect("ta-chain-gas.json");
    f["1.7.0"]["callback_inputs"][key].as_f64().unwrap_or_else(|| panic!("1.7.0 callback_inputs {key}"))
}

/// One max-input run (card queue-contract WP5b, the two thin callback margins, CTO 25 Nov 10:29Z): a g7 env (its
/// unbounded state views), a user whose owner id is 64 chars less the 1Click step's `-sv` solver suffix, `shape`
/// built, `s` fired once with g7_common `fill_max` written between its placement (or funding) and its fire, `inj`
/// (an empty key = the DCL row `vr<dcl>`) made unreadable before its callback. The two platform limits the fill
/// reads run at their code ceilings (card queue-contract W19), set the way every account follows them: published on
/// the real factory (`set_platform_config`, the `limits` page) and synced by the stranger (`sync_platform_config`),
/// after the shape and before any placement; a widening applies at the sync that reads it (platform/model.rs:758-762,
/// v170_config.rs `veto_survives_trivial_republication`), asserted here by name in `get_limits`:
/// - `max_trigger_meta` 1,024 B (platform/model.rs:214; grandfathered, checked only at placement, lib.rs:2749): the
///   fired order and the copied one carry a 1,024 B trigger;
/// - `sweep_batch` 64 (platform/model.rs:216; live, read at every sweep, chain/exec.rs:382-385): g7_common
///   SWEEP_BATCH, whose admitting fill follows (ADMIT_EXPIRED = 16 + SWEEP_BATCH).
///
/// The route copied: a Chain step's own funded 1Click route `tpl`; the 1Click step's own `g7i`.
async fn cb_run(s: Step, shape: Shape, inj: Option<Inject>) -> anyhow::Result<Out> {
    cb_run_at(s, shape, inj, None).await
}

/// `cb_run`; with `listed` (a device funding step, `Step::OneClickFund` / `Step::ChainFund`; card queue-contract W22)
/// its execute attaches its exact need (g7_common `Fill::exact`) at `listed` routes listed, all Funded (no Held: `rp`,
/// which the execute reads and rewrites, as long as the index), ADMIT_IN_FLIGHT 15 of them live (the template counted:
/// the most that admit the new route, `route_slot_free`) and the rest past their expiry. At MAX_LISTED (a full index)
/// it closes one for its room (`listing_need`), below it none.
async fn cb_run_at(s: Step, shape: Shape, inj: Option<Inject>, listed: Option<usize>) -> anyhow::Result<Out> {
    let c = g7_common::ctx().await?;
    let n = 64 - 1 - c.env.root.id().as_str().len() - 3;
    let name = format!("{:x<n$}", "cbm");
    let u = c.env.user(&name, 60 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let mut built = g7_common::build(&c, &u.account, shape).await?;
    let (meta_max, sweep) = (1_024usize, g7_common::SWEEP_BATCH);
    let limits = json!({"max_trigger_meta": meta_max.to_string(), "sweep_batch": sweep.to_string()});
    let mut page = serde_json::Map::new();
    page.insert("limits".to_string(), Value::String(limits.to_string()));
    ok(g7_common::g7_set(&c.env, page).await?)?;
    let (miss, synced, _) = g7_common::g7_sync(
        &c.env,
        "limits at their ceilings",
        &c.stranger,
        &u.account,
        &["limits".to_string()],
    )
    .await?;
    anyhow::ensure!(synced, "the limits page never applied: {miss:?}");
    built.extend(miss);
    let applied: Vec<Value> = c.env.worker.view(&u.account, "get_limits").await?.json()?;
    let limit = |n: &str| applied.iter().find(|l| l["name"] == n).map(|l| l["value"].clone());
    anyhow::ensure!(
        limit("max_trigger_meta") == Some(json!(meta_max.to_string()))
            && limit("sweep_batch") == Some(json!(sweep.to_string())),
        "the limits are not at their ceilings: {applied:?}"
    );
    let relayer = g7_common::prep(&c, &u).await?;
    let trigger = "x".repeat(meta_max);
    // a resting order whose records the fill copies (a step that places none of its own)
    let place_tpl = || async {
        let exp = c.env.now_ns().await? + 24 * g7_common::H;
        let placed = u
            .device
            .call(&u.account, "place_order")
            .args_json(json!({"token_in": c.env.wrap.id(), "token_out": c.env.meme.id(), "amount_in": (NEAR / 10).to_string(),
                "min_out": "1", "trigger_meta": &trigger, "expires_at_ns": exp.to_string(), "dexes": [c.env.rhea.id()]}))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        anyhow::Ok(okr(placed)?.json::<String>()?.parse::<u64>()?)
    };
    let (funded, expired, held) = (g7_common::FILL_FUNDED, 0, g7_common::FILL_HELD);
    anyhow::ensure!(
        listed.is_none() || matches!(s, Step::ChainFund | Step::OneClickFund),
        "{s:?}: an exact execute at a listed shape is a device funding step's"
    );
    let fill = match s {
        Step::OneClick | Step::OneClickSwapRefused | Step::OneClickRefund | Step::OneClickRefundRefused => {
            let id = place_tpl().await?;
            Fill {
                trigger: trigger.clone(),
                route_tpl: "g7i".into(),
                order_tpl: Some(id),
                funded,
                expired,
                held,
                exact: false,
            }
        }
        Step::ChainFund | Step::OneClickFund | Step::OneClickFundFailed => {
            funded_route(&c.env, &u, &c.intents, c.q1c.id(), "tpl").await?;
            let id = place_tpl().await?;
            let (funded, expired, held, exact) = match listed {
                Some(n) => (n, n - g7_common::ADMIT_IN_FLIGHT, 0, true),
                None => (
                    g7_common::ADMIT_IN_FLIGHT + g7_common::ADMIT_EXPIRED,
                    g7_common::ADMIT_EXPIRED,
                    held,
                    false,
                ),
            };
            Fill {
                trigger: trigger.clone(),
                route_tpl: "tpl".into(),
                order_tpl: Some(id),
                funded,
                expired,
                held,
                exact,
            }
        }
        _ => {
            funded_route(&c.env, &u, &c.intents, c.q1c.id(), "tpl").await?;
            Fill {
                trigger: trigger.clone(),
                route_tpl: "tpl".into(),
                order_tpl: None,
                funded,
                expired,
                held,
                exact: false,
            }
        }
    };
    let mut inj = inj;
    if let Some(i) = inj.as_mut().filter(|i| i.key.is_empty()) {
        i.key = [b"vr".as_slice(), c.env.dcl.id().as_bytes()].concat();
    }
    let mut out = Out::default();
    g7_common::step_with(&c, &u, &relayer, s, inj.as_ref(), Some(&fill), &mut out).await?;
    out.misses.splice(0..0, built);
    Ok(out)
}

/// `method`'s worst burn at 2.0 MB over `runs` (each row printed), and what says a run did not reach its exit: the
/// method never ran, a receipt of the account failed (a callback short of gas among them: its burn is then only a
/// floor), a step's own check, the shape short of its target, the end state (a mark, a lock or a pending order left),
/// an injection the callback never read. Every other G7 miss is printed only (another receipt's bar).
fn cb_worst(method: &str, runs: &[(&str, &Out)]) -> (f64, Vec<String>) {
    let (mut worst, mut over) = (f64::MIN, vec![]);
    let broke = |m: &String| {
        [
            "failed",
            "never ran",
            "the shape is",
            "not filled",
            "didn't pass",
            "never reached",
            "no continuation",
        ]
        .iter()
        .any(|k| m.contains(k))
    };
    for (name, o) in runs {
        let rows: Vec<_> = o.rows.iter().filter(|r| r.method == method).collect();
        if rows.is_empty() {
            over.push(format!("{name}: {method} never ran"));
        }
        for r in rows {
            println!(
                "CBMAX {name} | {} | {method} | burnt {:.3} | at 2.0 MB {:.3} | attached {:.3}",
                r.what, r.burnt, r.at_2mb, r.attached
            );
            worst = worst.max(r.at_2mb);
        }
        for m in &o.misses {
            if broke(m) {
                over.push(format!("{name}: {m}"));
            } else {
                println!("CBMAX {name}: another bar (printed only): {m}");
            }
        }
        over.extend(o.end.iter().chain(&o.inject).map(|m| format!("{name}: {m}")));
    }
    (worst, over)
}

/// The thin margin of `on_chain_settled` (Q-E table on 5ac71a983: 6.048 TGas at 2.0 MB against half 6.089, the
/// tax-gated Chain fire, about one listed route and a handful of orders), at the max-input fill (g7_common
/// `fill_max`: 1,024 orders, 1,023 of them pending, 256 seen ids, 64 listed routes) on both of its exits that write:
/// leg 2 refused (the tax-gated Chain fire: `chain_held`, the order rebased in place, a Held save that loads every
/// listed route, chain/store.rs:279-283) and leg 2 filled with Q above `max_mid` (`chain_excess`'s Held save, then
/// `remove_order` rewriting the 1,024-entry index). The rule (chain/exec.rs:827-829, its doc: "a budget below 2x its
/// measured burn is raised", docs/contracts/ta-170-config-pages.md:508-509): BURN_CHAIN_SETTLED_CB is the least
/// whole TGas whose budget, loading at WASM_MAX_BYTES + it + CB_MARGIN (`cb_gas`, lib.rs:121-124), is at least 2x the
/// worst at 2.0 MB: ceil(2 x worst - loading - CB_MARGIN). At Q-E's 6.048 that is 8, today's constant.
#[tokio::test]
async fn wp5b_cb_on_chain_settled_at_max_inputs() -> anyhow::Result<()> {
    let (held, excess) = tokio::try_join!(
        cb_run(Step::TaxChain, Shape::Fresh, None),
        cb_run(Step::ChainExcess, Shape::Fresh, None)
    )?;
    let (worst, over) = cb_worst(
        "on_chain_settled",
        &[("leg 2 refused, rebased in place", &held), ("leg 2 filled, excess over max_mid", &excess)],
    );
    let load = (cb_input("contract_loading_base_gas")
        + cb_input("contract_loading_byte_gas") * cb_input("WASM_MAX_BYTES"))
        / 1e12;
    let (burn, margin) = (cb_input("BURN_CHAIN_SETTLED_CB"), cb_input("CB_MARGIN"));
    let budget = load + burn + margin;
    let rule = (2.0 * worst - load - margin).ceil() as u64;
    println!(
        "CBMAX on_chain_settled: worst {worst:.3} TGas at 2.0 MB; budget {budget:.3}, half {:.3}; BURN_CHAIN_SETTLED_CB {burn} -> its rule's {rule}",
        budget / 2.0
    );
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "on_chain_settled at max inputs: {} misses: {over:#?}", over.len());
    assert_eq!(
        burn as u64, rule,
        "BURN_CHAIN_SETTLED_CB {burn} is not its rule's {rule} (ceil(2 x worst {worst:.3} - loading {load:.3} - CB_MARGIN {margin}))"
    );
    Ok(())
}

/// The thin margin of `on_cont_pulled` (Q-E table on 5ac71a983: 5.848 TGas at 2.0 MB against half 6.000, the 1Click
/// continuation, one listed route), at the Q4 ceiling (its swap exit re-checks the venue, `send_ok`) with the
/// max-input fill (g7_common `fill_max`: 64 listed routes, the route's own among the 32 Funded; 1,024 orders,
/// 256 seen ids), on its swap exit (the route saved Pulled, the swap scheduled) and its Held exit (the DCL row made
/// unreadable before it: `venue_off`, `route_done` Held, a Held save that loads every listed route,
/// chain/store.rs:279-283; the pull-to-hold after the deadline and `lock_lost` end in the same save). The rule
/// (chain/mod.rs:52-55, its doc: "a budget below 2x its measured burn is raised", 10 -> 12 on 5.905): GAS_CHAIN_CB
/// is the least whole TGas at least 2x the worst at 2.0 MB: ceil(2 x worst). At Q-E's 5.905 that is 12, today's
/// constant.
/// One of GAS_CHAIN_CB's three users; `wp5b_cb_gas_chain_cb_at_max_inputs` sets the constant from the max of them.
async fn cb_on_cont_pulled_worst() -> anyhow::Result<f64> {
    let off = Inject { key: Vec::new(), cb: "on_cont_pulled", step: "on_cont_pulled" };
    let (swap, held) = tokio::try_join!(
        cb_run(Step::OneClick, Shape::Ceiling, None),
        cb_run(Step::OneClick, Shape::Ceiling, Some(off))
    )?;
    let (worst, over) = cb_worst("on_cont_pulled", &[("swap exit", &swap), ("Held exit (venue_off)", &held)]);
    println!("CBMAX on_cont_pulled: worst {worst:.3} TGas at 2.0 MB");
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "on_cont_pulled at max inputs: {} misses: {over:#?}", over.len());
    Ok(worst)
}

/// Loading at WASM_MAX_BYTES (`cb_gas`'s first two terms, lib.rs:121-124), TGas.
fn cb_loading() -> f64 {
    (cb_input("contract_loading_base_gas")
        + cb_input("contract_loading_byte_gas") * cb_input("WASM_MAX_BYTES"))
        / 1e12
}

/// The 1Click funding of a Chain at the admitting max-input fill, both of its callbacks measured (the two rows below):
/// g7_common `Step::ChainFund`, a device `execute` Chain sell (MEME -> Q on DCL, then Q funds a 1Click FLEX quote,
/// leg 2 `IntentsFund`). The nearest admitted shape: an order fire can never fund a 1Click quote (owner decision
/// 2026-10-01, chain/mod.rs:12-14; `check_chain` refuses an order's IntentsFund leg 2, chain/mod.rs:670-674), so the
/// order index is only the fill's (1,024 orders, 1,023 pending; 256 seen ids; the fired id 64 chars). At the Q4
/// ceiling: `on_chain_measured` reads the config (CONFIG_CALLBACKS; here `listing_ok`'s limit, chain/exec.rs:409-416).
/// The routes (g7_common SWEEP_BATCH, ADMIT_*): the most that still admit the new route at its callbacks, both bounds
/// hit: 63 listed (`listing_room`, store.rs:679-681, `max_listed_routes` 64, platform/model.rs:215) of which 15 in
/// flight (`route_slot_free`, store.rs:316-318, MAX_OPEN_ROUTES 16), plus 32 Held and 16 expired-unswept Funded (127
/// at the execute, past the code's 96-entry bound: g7_common SWEEP_BATCH's doc; the execute's sweep closes
/// `sweep_batch` 64, lib.rs:758, platform/model.rs:216). The step itself checks the route was funded and 64 are listed
/// after it (63 + its own).
async fn cb_fund() -> anyhow::Result<Out> {
    cb_run(Step::ChainFund, Shape::Ceiling, None).await
}

/// `on_chain_measured` at max inputs, on its 1Click funding exit (`chain_mid`, chain/exec.rs:711-764: `route_slot_free`
/// loads every listed route, `in_flight_count`, store.rs:253-259; `listing_ok` reads the index; the quote re-checked
/// and marked used; the funding scheduled), at the admitting fill (`cb_fund`). The rule (its budget,
/// chain/exec.rs:822-826: loading at WASM_MAX_BYTES + BURN_CHAIN_MEASURED_CB + CB_MARGIN, `cb_gas` lib.rs:121-124; "a
/// budget below 2x its measured burn is raised", docs/contracts/ta-170-config-pages.md:508-509, layout §11):
/// BURN_CHAIN_MEASURED_CB is the least whole TGas whose budget is at least 2x the worst at 2.0 MB:
/// ceil(2 x worst - loading - CB_MARGIN).
#[tokio::test]
async fn wp5b_cb_on_chain_measured_at_max_inputs() -> anyhow::Result<()> {
    let fund = cb_fund().await?;
    let (worst, over) =
        cb_worst("on_chain_measured", &[("1Click funding exit, 63 listed, 15 in flight", &fund)]);
    let load = cb_loading();
    let (burn, margin) = (cb_input("BURN_CHAIN_MEASURED_CB"), cb_input("CB_MARGIN"));
    let budget = load + burn + margin;
    let rule = (2.0 * worst - load - margin).ceil() as u64;
    println!(
        "CBMAX on_chain_measured: worst {worst:.3} TGas at 2.0 MB; budget {budget:.3}, half {:.3}; BURN_CHAIN_MEASURED_CB {burn} -> its rule's {rule}",
        budget / 2.0
    );
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "on_chain_measured at max inputs: {} misses: {over:#?}", over.len());
    assert_eq!(
        burn as u64, rule,
        "BURN_CHAIN_MEASURED_CB {burn} is not its rule's {rule} (ceil(2 x worst {worst:.3} - loading {load:.3} - CB_MARGIN {margin}))"
    );
    Ok(())
}

/// `on_chain_funded` at max inputs: the funding's callback saving the NEW Funded route (chain/exec.rs:1013-1068;
/// `save_route`, store.rs:299-350: a new in-flight route runs `in_flight_count`, loading every listed route, then the
/// index is rewritten one longer), at the admitting fill (`cb_fund`: 63 listed, 15 in flight at it, the most that
/// admit it). The rule (GAS_CHAIN_CB, chain/mod.rs:52-56, a plain TGas budget, its doc: "a budget below 2x its
/// measured burn is raised", docs/contracts/ta-170-config-pages.md:508-509): GAS_CHAIN_CB is the least whole TGas at
/// least 2x the worst at 2.0 MB: ceil(2 x worst). GAS_CHAIN_CB is also on_cont_pulled's and on_cont_swapped's budget
/// (ta-chain-gas.json `_doc`): one constant, three rows.
/// One of GAS_CHAIN_CB's three users; `wp5b_cb_gas_chain_cb_at_max_inputs` sets the constant from the max of them.
async fn cb_on_chain_funded_worst() -> anyhow::Result<f64> {
    let fund = cb_fund().await?;
    let (worst, over) =
        cb_worst("on_chain_funded", &[("new Funded route saved, 63 listed, 15 in flight", &fund)]);
    println!("CBMAX on_chain_funded: worst {worst:.3} TGas at 2.0 MB");
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "on_chain_funded at max inputs: {} misses: {over:#?}", over.len());
    Ok(worst)
}

/// `on_cont_swapped` at max inputs (chain/exec.rs:1906-1933), on both exits of its `route_done` (exec.rs:1628-1649):
/// the swap delivered (Done: the route leaves the 96-entry index) and the swap refused (g7_common
/// `Step::OneClickSwapRefused`, a DCL pool that doesn't exist: Held, `leg2_failed`, a Held save at the full `rh`
/// that unlists the oldest Held route, store.rs:329-346). The 1Click continuation with the max-input fill (g7_common
/// `fill_max`: 96 listed routes, 64 Funded with the route's own + 32 Held, `rh` seeded; 1,024 orders, 1,023 pending;
/// 256 seen ids). Fresh: it reads no config (no `send_ok`; `Fz::of` plans on the venue its fire froze,
/// exec.rs:76-95). The rule (GAS_CHAIN_CB, chain/mod.rs:52-56, plain TGas, "a budget below 2x its measured burn is
/// raised", docs/contracts/ta-170-config-pages.md:508-509): ceil(2 x worst).
/// One of GAS_CHAIN_CB's three users; `wp5b_cb_gas_chain_cb_at_max_inputs` sets the constant from the max of them.
async fn cb_on_cont_swapped_worst() -> anyhow::Result<f64> {
    let (done, held) = tokio::try_join!(
        cb_run(Step::OneClick, Shape::Fresh, None),
        cb_run(Step::OneClickSwapRefused, Shape::Fresh, None)
    )?;
    let (worst, over) =
        cb_worst("on_cont_swapped", &[("Done exit (swapped)", &done), ("Held exit (leg 2 refused)", &held)]);
    println!("CBMAX on_cont_swapped: worst {worst:.3} TGas at 2.0 MB");
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "on_cont_swapped at max inputs: {} misses: {over:#?}", over.len());
    Ok(worst)
}

/// `on_swap_settled` at max inputs: a relayer buy fill and one with a builder fee (C70-40) of an order at 1,024 orders,
/// 1,023 of them pending (g7_common `fill_max`; the filled order leaves through `remove_order`, lib.rs:4934-4939,
/// whose `drop_orders` rewrites the 1,024-id `op` and the index `oi`), 256 seen ids, its 1,024 B trigger, 96 listed
/// routes. Not `gas_fit_settles_at_the_ceiling`'s state (v170_config.rs:2170): that row holds 1,024 orders and 256
/// seen ids (`ceiling::orders_full` + `seen_full`, :2311-2316) but its copies are not pending (`op` holds the fired id
/// alone) and it lists no route; so this row adds the 1,023-pending `op`. The routes cost this callback nothing
/// beyond one record (`free_liquid` reads the escrow total `fe`, lib.rs:4840-4842; no route is loaded). Fresh: the
/// flatness row measures it at the three shapes. The bar, one rule for every fixed budget (CTO 25 Nov 13:38Z): G7's half (ta-170-config-pages.md §5.2, g7_common
/// `g7_budget`): the worst <= GAS_CALLBACK / 2 at 2.0 MB, for both fills (the builder fill's own budget is
/// GAS_CALLBACK + builder::GAS_BUILDER, builder.rs:28-30; held here to the same half).
#[tokio::test]
async fn wp5b_cb_on_swap_settled_at_max_inputs() -> anyhow::Result<()> {
    let (plain, bld) = tokio::try_join!(
        cb_run(Step::RelayerFire, Shape::Fresh, None),
        cb_run(Step::RelayerFireBuilder, Shape::Fresh, None)
    )?;
    let (worst, over) =
        cb_worst("on_swap_settled", &[("relayer buy fill", &plain), ("relayer buy fill, builder fee", &bld)]);
    let cb = ceiling::gas_callback() as f64;
    println!(
        "CBMAX on_swap_settled: worst {worst:.3} TGas at 2.0 MB; GAS_CALLBACK {cb}, half {:.3}; worst / GAS_CALLBACK {:.1}%",
        cb / 2.0,
        100.0 * worst / cb
    );
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "on_swap_settled at max inputs: {} misses: {over:#?}", over.len());
    assert!(
        worst <= cb / 2.0,
        "on_swap_settled worst {worst:.3} TGas at 2.0 MB > GAS_CALLBACK / 2 = {:.3}",
        cb / 2.0
    );
    Ok(())
}

/// `on_cont_refund_check` at max inputs (chain/exec.rs:1739-1783): a 1Click buy route's refund pull past its quote's
/// deadline (g7_common `Step::OneClickRefund`, `OneClickRefundRefused`; no other step reaches it). Its budget
/// (exec.rs:1468, `refund_cb`): GAS_CHAIN_CB its own term + what it forwards to the pull (GAS_VERIFIER, on_cont_pulled's
/// `cb`, two actions), so its rule is GAS_CHAIN_CB's (a fourth user). What grows in it: STATE, loaded by every exit
/// (`seen_orders` at most MAX_SEEN_ORDERS 256, policy.rs:10); the route's record is one, fixed. Its exits:
/// - refused, the delivery in the account's intents balance at `q_min` or more (exec.rs:1756-1769): the route saved
///   not pending (`save_route`, chain/store.rs:355-433: it reads and rewrites the route index `ri`, at most 96 = 64
///   listed under `max_listed_routes`, store.rs:679-681, platform/model.rs:215, + MAX_HELD_LISTED 32, store.rs:252,
///   and the in-flight index `rp`, at most the listed Funded / Pulled ones) and the no-op counted (`cont_noop`,
///   exec.rs:1579-1585: the day's gas record and the route's `rf`, one record each);
/// - the delivery absent (exec.rs:1772-1782): `pull_then` schedules the pull (exec.rs:1545-1572), nothing written;
/// - the route gone or Expired (exec.rs:1749-1750): the mark cleared, nothing else (not driven: it needs the route
///   closed while its fire is pending; its work is the route's read, which both exits above do too).
///
/// At the max-input fill (Fresh: a pull-only step reads no config, exec.rs:1380-1386): 96 listed routes, the route's
/// own among the 64 Funded, 32 Held, `rh` and `rp` seeded; 1,024 orders, 1,023 pending; 256 seen ids. The same run's
/// `on_cont_pulled` ends the route Refunded (exec.rs:1834-1844: `route_done`, the route leaving the 96-entry index), an
/// exit of GAS_CHAIN_CB's no other row drives: its worst is returned too (the fold takes the max).
async fn cb_on_cont_refund_check_worst() -> anyhow::Result<(f64, f64)> {
    let (pull, refused) = tokio::try_join!(
        cb_run(Step::OneClickRefund, Shape::Fresh, None),
        cb_run(Step::OneClickRefundRefused, Shape::Fresh, None)
    )?;
    let (worst, over) = cb_worst(
        "on_cont_refund_check",
        &[
            ("delivery absent, the pull scheduled", &pull),
            ("delivery present, refused (route saved)", &refused),
        ],
    );
    let (pulled, over_pulled) = cb_worst("on_cont_pulled", &[("refund pulled, route Refunded", &pull)]);
    println!(
        "CBMAX on_cont_refund_check: worst {worst:.3} TGas at 2.0 MB; GAS_CHAIN_CB {} -> its rule's {} (this user alone)",
        ceiling::entry_tgas("GAS_CHAIN_CB"),
        (2.0 * worst).ceil() as u64
    );
    println!("CBMAX on_cont_pulled (refund exit): worst {pulled:.3} TGas at 2.0 MB");
    for o in over.iter().chain(&over_pulled) {
        println!("CBMAX MISS {o}");
    }
    assert!(
        over.is_empty() && over_pulled.is_empty(),
        "on_cont_refund_check at max inputs: {} misses: {over:#?} {over_pulled:#?}",
        over.len() + over_pulled.len()
    );
    Ok((worst, pulled))
}

/// GAS_CHAIN_CB (chain/mod.rs:52-56) is one own term for four callbacks: `on_cont_pulled`, `on_chain_funded`,
/// `on_cont_swapped` (ta-chain-gas.json `_doc`) and `on_cont_refund_check` (its `refund_cb`, chain/exec.rs:1468). Its
/// rule ("a budget below 2x its measured burn is raised", docs/contracts/ta-170-config-pages.md:508-509; layout §11,
/// the state rule) is applied to the worst of the four at their max inputs (the runs above, every exit driven, with
/// on_cont_pulled's refund exit from the refund run): GAS_CHAIN_CB = ceil(2 x the worst), asserted equal here, once.
#[tokio::test]
async fn wp5b_cb_gas_chain_cb_at_max_inputs() -> anyhow::Result<()> {
    let (pulled, funded, swapped, (refund_check, pulled_refund)) = tokio::try_join!(
        cb_on_cont_pulled_worst(),
        cb_on_chain_funded_worst(),
        cb_on_cont_swapped_worst(),
        cb_on_cont_refund_check_worst()
    )?;
    let pulled = pulled.max(pulled_refund);
    let worst = pulled.max(funded).max(swapped).max(refund_check);
    let budget = ceiling::entry_tgas("GAS_CHAIN_CB");
    let rule = (2.0 * worst).ceil() as u64;
    println!(
        "CBMAX GAS_CHAIN_CB: worst {worst:.3} TGas at 2.0 MB (on_cont_pulled {pulled:.3}, on_chain_funded {funded:.3}, \
         on_cont_swapped {swapped:.3}, on_cont_refund_check {refund_check:.3}); GAS_CHAIN_CB {budget} -> its rule's {rule}"
    );
    assert_eq!(
        budget, rule,
        "GAS_CHAIN_CB {budget} is not its rule's {rule} (ceil(2 x the worst of its four, {worst:.3}))"
    );
    Ok(())
}

// ------------------------------------------------------------------------------------------------ GAS_TAX_GATE_CB

/// venues/tax.rs:30 GAS_TAX_VIEW (not in ta-chain-gas.json): a hand mirror, to read GAS_TAX_GATE_CB out of
/// GATE_EXTRA_TGAS (tax.rs:38).
const TAX_VIEW_TGAS: u64 = 5;

/// The tax-gate rows' refusal: the venue's row (`vr<id>`) made unreadable before the callback (`injections()`'s),
/// so its `send_ok` refuses (an empty key = DCL's, `cb_run`).
fn tax_gate_off(key: Vec<u8>, cb: &'static str) -> Inject {
    Inject { key, cb, step: cb }
}

/// `on_tax_gate` at max inputs (venues/tax.rs:438-503), a relayer fire of an order into the taxed token at the Q4
/// ceiling (it re-checks Rhea classic, `send_ok`) with the max-input fill. Both of its tails: the gate passes and the
/// swap is scheduled with its settle (tax.rs:466-501; g7_common `Step::TaxGate`, Rhea refusing a pool that doesn't
/// exist after it), and the refusal into `finish_settle(.., true, ..)` with the order reopened (Rhea's row made
/// unreadable: `send_ok`'s refusal, tax.rs:463-464, the one that runs the most before it).
async fn cb_on_tax_gate_worst() -> anyhow::Result<f64> {
    let rhea = [b"vr".as_slice(), b"v2.ref-finance.near".as_slice()].concat();
    let (pass, off) = tokio::try_join!(
        cb_run(Step::TaxGate, Shape::Ceiling, None),
        cb_run(Step::TaxGate, Shape::Ceiling, Some(tax_gate_off(rhea, "on_tax_gate")))
    )?;
    let (worst, over) = cb_worst(
        "on_tax_gate",
        &[
            ("gate passed, swap scheduled", &pass),
            ("send refused (Rhea's row unreadable), order reopened", &off),
        ],
    );
    println!("CBMAX on_tax_gate: worst {worst:.3} TGas at 2.0 MB");
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "on_tax_gate at max inputs: {} misses: {over:#?}", over.len());
    Ok(worst)
}

/// `on_tax_gate_chain` at max inputs (venues/tax.rs:383-432), a relayer fire of a Chain order into the taxed token
/// at the Q4 ceiling (it re-checks both legs, `send_ok`) with the max-input fill. Both of its tails: the gate passes
/// and the Chain starts (`dispatch_chain`, chain/exec.rs:432: Q locked, its views scheduled; g7_common
/// `Step::TaxChain`), and the refusal into `finish_settle(.., true, ..)` with the order reopened (DCL's row made
/// unreadable: `send_ok`'s refusal, tax.rs:427-428, the one that runs the most before it).
async fn cb_on_tax_gate_chain_worst() -> anyhow::Result<f64> {
    let (pass, off) = tokio::try_join!(
        cb_run(Step::TaxChain, Shape::Ceiling, None),
        cb_run(Step::TaxChain, Shape::Ceiling, Some(tax_gate_off(Vec::new(), "on_tax_gate_chain")))
    )?;
    let (worst, over) = cb_worst(
        "on_tax_gate_chain",
        &[
            ("gate passed, Chain started", &pass),
            ("send refused (DCL's row unreadable), order reopened", &off),
        ],
    );
    println!("CBMAX on_tax_gate_chain: worst {worst:.3} TGas at 2.0 MB");
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "on_tax_gate_chain at max inputs: {} misses: {over:#?}", over.len());
    Ok(worst)
}

/// GAS_TAX_GATE_CB (venues/tax.rs:36) is one own term for two callbacks: `on_tax_gate` (attached GAS_TAX_GATE_CB + the
/// swap it forwards + GAS_CALLBACK + two actions, tax.rs:303) and `on_tax_gate_chain` (the Chain's start +
/// GAS_CHAIN_VIEW + GAS_TAX_GATE_CB + two actions, tax.rs:347). Its rule (its doc, tax.rs:31-35: "a budget below 2x
/// its measured burn is raised", docs/contracts/ta-170-config-pages.md:508-509; layout §11): a plain TGas budget at
/// least 2x the worst burn at 2.0 MB of both: ceil(2 x the worst), asserted equal here, once.
///
/// What grows in them (state; their arguments are the fire's): every exit loads STATE (`seen_orders` at most
/// MAX_SEEN_ORDERS 256, policy.rs:10). The pass tails run `send_ok` (tax.rs:427, :463), the config re-check, bounded by
/// the config's own caps (the Q4 ceiling shape, g7_common `Shape::Ceiling`); then a swap or a Chain is scheduled (Q
/// and leg 1's input locked: one record each). Every refusal (the tax, the reserve, a busy input or Q, `send_ok`;
/// tax.rs:396-428, :442-464) ends in `finish_settle(.., true, ..)`: the order reopens (lib.rs `settle_fee`): its
/// record loaded and saved with its `trigger_meta` (at most `max_trigger_meta` 1,024 B, platform/model.rs:214) and the
/// pending ids `op` read and rewritten (`save_order`, lib.rs:4898-4909; at most `max_open_orders` 1,024,
/// platform/model.rs:212); the rest is one record each (`rf`, the relayer week, the day's gas, `fe`). The fill holds
/// each at its cap: 1,024 orders, 1,023 pending, each with a 1,024 B trigger; 256 seen ids; 96 listed routes. The
/// refusal driven is `send_ok`'s: the view parsed, the reserve and busy checks and the config read all run before it;
/// the tax, reserve and busy refusals return into the same `finish_settle` earlier (not driven separately: the
/// sandbox's taxed token passes the gate, and the reserve and lock races need a concurrent fire).
#[tokio::test]
async fn wp5b_cb_gas_tax_gate_cb_at_max_inputs() -> anyhow::Result<()> {
    let (gate, chain) = tokio::try_join!(cb_on_tax_gate_worst(), cb_on_tax_gate_chain_worst())?;
    let worst = gate.max(chain);
    // GATE_EXTRA_TGAS = GAS_TAX_VIEW + GAS_TAX_GATE_CB + 2 x GAS_PER_ACTION (venues/tax.rs:38); GATE_EXTRA_TGAS and
    // GAS_PER_ACTION are ta-chain-gas.json's (pinned to the TA by its tests/chain_gas_file.rs)
    let own =
        ceiling::entry_tgas("GATE_EXTRA_TGAS") - TAX_VIEW_TGAS - 2 * ceiling::entry_tgas("GAS_PER_ACTION");
    let rule = (2.0 * worst).ceil() as u64;
    println!(
        "CBMAX GAS_TAX_GATE_CB: worst {worst:.3} TGas at 2.0 MB (on_tax_gate {gate:.3}, on_tax_gate_chain {chain:.3}); \
         GAS_TAX_GATE_CB {own} -> its rule's {rule}"
    );
    assert_eq!(
        own, rule,
        "GAS_TAX_GATE_CB {own} is not its rule's {rule} (ceil(2 x the worst of its two, {worst:.3}))"
    );
    Ok(())
}

// ------------------------------------------------------------------------------------------------ the Nearrr own terms

/// The Nearrr buy's callbacks at max inputs, an ORDER fire (g7_common `Step::NearrrOrder*`: a device `place_order` of
/// a Nearrr buy on the real pad and a relayer fire of it, the max-input fill between; `Step::Nearrr` is a device
/// execute, whose settles touch no order). Two own terms, each by the rule its doc states (venues/factory.rs:81-99:
/// "a budget below 2x its measured burn is raised", docs/contracts/ta-170-config-pages.md:508-509; layout §11): the
/// least whole TGas at least 2x the worst burn at 2.0 MB, ceil(2 x the worst), one equality each:
/// - `on_nearrr_tax` (factory.rs:191-234), GAS_CB_NEARRR_TAX_OWN (factory.rs:96; its whole budget GAS_CB_NEARRR,
///   :100, forwards the rest). Its exits: the pad's bound computed and the before-balance view scheduled with
///   `on_nearrr_before` (:209-233; the fill run); the bound refused (:207-208, `nearrr_refused`, :396-404: the token's
///   lock released, then `finish_settle(.., true, ..)` reopens the order; `Step::NearrrOrderTaxRefused`, a min_out whose
///   bound overflows: the sandbox's token reads a valid tax, so an unreadable, unknown or too-high one is not driven:
///   it ends in the same `nearrr_refused`).
/// - `on_nearrr_before` (factory.rs:240-302), its own 12 inside GAS_CB_NEARRR_BEFORE (factory.rs:91; g7_common
///   `g7_budget`, a hand mirror). Its exits: the buy scheduled with the after-balance view and `on_nearrr_settled`
///   (:270-301; the fill run, at the Q4 ceiling: it re-checks the pad, `send_ok`, :266); `send_ok`'s refusal (:266-268:
///   the lock released, `finish_settle(.., true, ..)` reopens the order; the pad's row `vr<pad>` made unreadable, as
///   `injections()`); the unfunded or unreadable before-balance (:259-261, `nearrr_refused`: the same tail, before
///   `send_ok`; not driven).
///
/// What grows in them: STATE (`seen_orders` at most MAX_SEEN_ORDERS 256, policy.rs:10), every exit; a pass exit's
/// config read (`send_ok`, the Q4 ceiling); every refusal's reopen (lib.rs `settle_fee`): the order's record with its
/// `trigger_meta` (at most 1,024 B, platform/model.rs:214) and `op`, the pending ids (`save_order`, lib.rs:4898-4909;
/// at most 1,024, platform/model.rs:212); the token's lock, `rf`, the relayer week and the day's gas, one record each.
/// The fill: 1,024 orders, 1,023 pending, each with a 1,024 B trigger; 256 seen ids; 96 listed routes.
/// `on_nearrr_settled`'s budget is GAS_CALLBACK (GAS_CB_NEARRR_SETTLED, factory.rs:84): its row is
/// `wp5b_cb_gas_callback_at_max_inputs`.
#[tokio::test]
async fn wp5b_cb_nearrr_at_max_inputs() -> anyhow::Result<()> {
    let pad_off = Inject {
        key: [b"vr".as_slice(), g7_common::NEARRR.as_bytes()].concat(),
        cb: "on_nearrr_before",
        step: "on_nearrr_before",
    };
    let (fill, off, bound) = tokio::try_join!(
        cb_run(Step::NearrrOrder, Shape::Ceiling, None),
        cb_run(Step::NearrrOrder, Shape::Ceiling, Some(pad_off)),
        cb_run(Step::NearrrOrderTaxRefused, Shape::Fresh, None)
    )?;
    let (tax, over_tax) = cb_worst(
        "on_nearrr_tax",
        &[
            ("bound computed, before-balance scheduled", &fill),
            ("bound overflows, refused, order reopened", &bound),
        ],
    );
    let (before, over_before) = cb_worst(
        "on_nearrr_before",
        &[("buy scheduled", &fill), ("send refused (the pad's row unreadable), order reopened", &off)],
    );
    let own =
        |m: &str| g7_common::g7_budget(m).map(|b| b.0 as u64).unwrap_or_else(|| panic!("{m}'s own term"));
    let (tax_own, before_own) = (own("on_nearrr_tax"), own("on_nearrr_before"));
    let (tax_rule, before_rule) = ((2.0 * tax).ceil() as u64, (2.0 * before).ceil() as u64);
    println!(
        "CBMAX on_nearrr_tax: worst {tax:.3} TGas at 2.0 MB; GAS_CB_NEARRR_TAX_OWN {tax_own} -> its rule's {tax_rule}"
    );
    println!(
        "CBMAX on_nearrr_before: worst {before:.3} TGas at 2.0 MB; GAS_CB_NEARRR_BEFORE's own {before_own} -> its rule's \
         {before_rule}"
    );
    let over: Vec<&String> = over_tax.iter().chain(&over_before).collect();
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "the Nearrr callbacks at max inputs: {} misses: {over:#?}", over.len());
    assert_eq!(
        tax_own, tax_rule,
        "GAS_CB_NEARRR_TAX_OWN {tax_own} is not its rule's {tax_rule} (ceil(2 x worst {tax:.3}))"
    );
    assert_eq!(
        before_own, before_rule,
        "GAS_CB_NEARRR_BEFORE's own {before_own} is not its rule's {before_rule} (ceil(2 x worst {before:.3}))"
    );
    Ok(())
}

// ------------------------------------------------------------------------------------------------ GAS_CALLBACK

/// builder.rs:30 GAS_BUILDER (not in ta-chain-gas.json): what a settle with a builder adds to its budget, a hand mirror
/// (as v170_config.rs's).
const BUILDER_TGAS: u64 = 1;

/// A transfer's execution fee (TGas) the 30% rule counts on top of a settle's burn (tests/src/lib.rs
/// `ceiling::Call::at_2mb`).
const TRANSFER_EXEC_TGAS: f64 = 0.2232;

/// GAS_CALLBACK (lib.rs:50-54) at max inputs, over the users the max-input rows reach, every exit driven:
/// - `on_swap_settled` (lib.rs:2191): a relayer buy fill and one with a builder fee (C70-40; budget GAS_CALLBACK +
///   GAS_BUILDER), at 1,024 orders, 1,023 pending (`remove_order` rewrites `op` and `oi`), 256 seen ids, a 1,024 B
///   trigger (`wp5b_cb_on_swap_settled_at_max_inputs`'s runs);
/// - `on_route_funded` (chain/exec.rs:1709-1733; budget GAS_CALLBACK, exec.rs:1233-1238), a device 1Click buy funded
///   at the admitting fill (g7_common `Step::OneClickFund*`: 64 listed at it, its own counted, 15 + 1 in flight):
///   delivered whole (the route read, then `finish_settle`, no order: an IntentsSwap is a device's only,
///   `check_intents_swap`, exec.rs:1137-1146) and refused by wrap (`fund_failed`: the escrow released, the route
///   spend record dropped, `route_done` Refunded: `save_route` reads and rewrites `ri`, at most 96, chain/store.rs:
///   679-681 + :252, and `rp`). A part funded (exec.rs:1725-1729, one `save_route`) is not driven: intents.near keeps
///   a deposit whole; its work is a subset of the refusal's.
/// - `on_nearrr_settled` (venues/factory.rs:318-358; budget GAS_CB_NEARRR_SETTLED = GAS_CALLBACK, factory.rs:84), an
///   order fire at the fill (g7_common `Step::NearrrOrder`, `NearrrOrderRefunded`): the fill (`finish_settle` with the
///   fee: `remove_order`) and the pad's refund (`nearrr_refunded`: the order reopened, `save_order` rewrites `op`). An
///   unproven settle (the lock lost or the after-balance unreadable, :349-356: consumed, no fee) is not driven: the
///   fill's tail without its fee.
///
/// Its rule (CTO 25 Nov 13:38Z, one rule for every fixed budget; lib.rs GAS_CALLBACK's doc): the least whole TGas at
/// least 2x each user's worst burn at 2.0 MB: max(ceil(2 x worst)), less GAS_BUILDER for the builder fill (its budget
/// is GAS_CALLBACK + GAS_BUILDER). The transfers' execution fees are printed beside it, not in the rule. Every user of GAS_CALLBACK here, all Fresh (none of
/// them reads the config). Not covered: GAS_CALLBACK's other users (owner.rs:1099, lib.rs:4136, venues/settle.rs:95,
/// venues/kelytra.rs:59 GAS_CB_DONE, and the budgets built on it, lib.rs:95, :100). This row owns GAS_CALLBACK's
/// equality; `wp5b_cb_on_swap_settled_at_max_inputs` and v170_config.rs `gas_fit_settles_at_the_ceiling` hold the half.
#[tokio::test]
async fn wp5b_cb_gas_callback_at_max_inputs() -> anyhow::Result<()> {
    let (plain, bld, funded, refused, filled, refunded) = tokio::try_join!(
        cb_run(Step::RelayerFire, Shape::Fresh, None),
        cb_run(Step::RelayerFireBuilder, Shape::Fresh, None),
        cb_run(Step::OneClickFund, Shape::Fresh, None),
        cb_run(Step::OneClickFundFailed, Shape::Fresh, None),
        cb_run(Step::NearrrOrder, Shape::Fresh, None),
        cb_run(Step::NearrrOrderRefunded, Shape::Fresh, None)
    )?;
    // (callback, run, its exit, the transfers its settle sends, the budget's part beyond GAS_CALLBACK); the transfers by
    // hand (`Row` keeps no logs): a fill sends our fee, a builder fill the builder's too (v170_config.rs reads them from
    // the `settled` event, `settle_transfers`); a route funding, a refusal and a refund send none
    let users: [(&str, &Out, &str, u32, u64); 6] = [
        ("on_swap_settled", &plain, "relayer buy fill (fee)", 1, 0),
        ("on_swap_settled", &bld, "relayer buy fill, builder fee (fee + builder's)", 2, BUILDER_TGAS),
        ("on_route_funded", &funded, "delivered whole, 64 listed", 0, 0),
        ("on_route_funded", &refused, "refused by wrap, route Refunded", 0, 0),
        ("on_nearrr_settled", &filled, "order filled (fee)", 1, 0),
        ("on_nearrr_settled", &refunded, "pad refunded, order reopened", 0, 0),
    ];
    let (mut rule, mut over) = (0u64, vec![]);
    // per callback: (its worst used at 2.0 MB, its own rule with the budget's part beyond GAS_CALLBACK taken off)
    let mut worst: std::collections::BTreeMap<&str, (f64, u64)> = Default::default();
    for (m, o, exit, transfers, extra) in users {
        let (at_2mb, miss) = cb_worst(m, &[(exit, o)]);
        over.extend(miss);
        let used = at_2mb + f64::from(transfers) * TRANSFER_EXEC_TGAS;
        let own = ((2.0 * at_2mb).ceil() as u64).saturating_sub(extra);
        println!("CBMAX {m} | {exit} | used at 2.0 MB {used:.3} (+ {transfers} transfers) -> {own}");
        let w = worst.entry(m).or_insert((f64::MIN, 0));
        *w = (w.0.max(used), w.1.max(own));
        rule = rule.max(own);
    }
    let cb = ceiling::gas_callback();
    for (m, (w, own)) in &worst {
        println!(
            "CBMAX {m}: worst {w:.3} TGas at 2.0 MB; GAS_CALLBACK {cb} -> its rule's {own} (this user alone)"
        );
    }
    println!("CBMAX GAS_CALLBACK: GAS_CALLBACK {cb} -> its rule's {rule} (the worst of its users above)");
    for o in &over {
        println!("CBMAX MISS {o}");
    }
    assert!(over.is_empty(), "GAS_CALLBACK's users at max inputs: {} misses: {over:#?}", over.len());
    assert_eq!(
        cb, rule,
        "GAS_CALLBACK {cb} is not its rule's {rule} (2x the worst of its users at max inputs)"
    );
    Ok(())
}

// ------------------------------------------------------------------------------------------------ GAS_OVERHEAD

/// GAS_OVERHEAD (policy.rs, what `execute` and `execute_order` keep for themselves, `check_gas`) at max inputs (card
/// queue-contract W22; the rule, CTO 25 Nov 13:38Z): GAS_OVERHEAD = ceil(2 x the worst NO-CLOSE own burn of a door at
/// max inputs, at 2.0 MB loading). W20 closes a sweep's routes only on gas beyond its door's keep, so each door here
/// attaches exactly what its client sizes, at which it closes none:
/// - the relayer fires, `ceiling::fire_tgas` (the executor's executeOrderGas: the run check_gas counts + GAS_OVERHEAD
///   + 10; an order fire never sweeps, lib.rs `run`'s `sweeps`): a buy fill, one with a builder fee, a tax-gated fire,
///   a tax-gated Chain fire, a Chain whose leg 1 brings Q above its `max_mid`, a Nearrr order fire;
/// - the 1Click continuations, the executor's continuationGasTgas + executeOrderGas, equal to chain/exec.rs `need` +
///   GAS_OVERHEAD: the pull + swap (`ceiling::cont_pull_tgas`) and the refund pull of a wNEAR origin
///   (`ceiling::cont_refund_tgas`; equal with AUTO_UNWRAP on, else GAS_CONT_UNWRAP above the need). Their sweep (on
///   gas beyond `need` + GAS_OVERHEAD) has no expired route to close: the fill lists none;
/// - the device funding `execute`s (a 1Click buy's IntentsSwap and a Chain sell's IntentsFund leg 2, the two ops that
///   list a new route), `ceiling::exec_tgas` (the ops' gas + GAS_OVERHEAD, no margin) at MAX_LISTED - 1 listed (63):
///   no room needed, no close (`cb_run_at`).
///
/// The exception (lib.rs `run` step 6): a new route at a full index (MAX_LISTED 64) closes the expired routes its room
/// needs (`listing_need`, one) on GAS_OVERHEAD's upper half: the same two executes at 64 listed, their burn with that
/// close at most GAS_OVERHEAD (the whole receipt's own burn).
///
/// Every door at the Q4 ceiling (each builds the dispatch) with the max-input fill (g7_common `fill_max`: 1,024
/// orders, 1,023 pending, a 1,024 B trigger, 256 seen ids; the fires and continuations 64 Funded + 32 Held listed;
/// the executes all Funded, 15 live in flight) and the limits at their ceilings (`cb_run`). Each fire lands (every
/// receipt of the account, the step's own exit); a funding execute closes exactly `listing_need` (its step's check).
/// Prints each door's attach and own burn. Not driven here: a sell fire with the fee hop, Kelytra, Plach, Shards and
/// Nira fires, a migrated 1.6.0 index past 64.
#[tokio::test]
async fn wp5b_entry_gas_overhead_at_max_inputs() -> anyhow::Result<()> {
    let (top, ceil) = (g7_common::MAX_LISTED, Shape::Ceiling);
    let (buy, bld, gate, gchain) = tokio::try_join!(
        cb_run(Step::RelayerFire, ceil, None),
        cb_run(Step::RelayerFireBuilder, ceil, None),
        cb_run(Step::TaxGate, ceil, None),
        cb_run(Step::TaxChain, ceil, None)
    )?;
    let (excess, nearrr, cont, refund) = tokio::try_join!(
        cb_run(Step::ChainExcess, ceil, None),
        cb_run(Step::NearrrOrder, ceil, None),
        cb_run(Step::OneClick, ceil, None),
        cb_run(Step::OneClickRefund, ceil, None)
    )?;
    let (fund, cfund, fund_full, cfund_full) = tokio::try_join!(
        cb_run_at(Step::OneClickFund, ceil, None, Some(top - 1)),
        cb_run_at(Step::ChainFund, ceil, None, Some(top - 1)),
        cb_run_at(Step::OneClickFund, ceil, None, Some(top)),
        cb_run_at(Step::ChainFund, ceil, None, Some(top))
    )?;
    // (door, its run, the door's method, whether it closes its room's routes: the full-index executes)
    let doors: [(&str, &Out, &str, bool); 12] = [
        ("relayer buy fill", &buy, "execute_order", false),
        ("relayer buy fill, builder fee", &bld, "execute_order", false),
        ("tax-gated fire", &gate, "execute_order", false),
        ("tax-gated Chain fire", &gchain, "execute_order", false),
        ("Chain fire, excess over max_mid", &excess, "execute_order", false),
        ("Nearrr order fire", &nearrr, "execute_order", false),
        ("1Click continuation (pull + swap)", &cont, "execute_order", false),
        ("1Click refund pull", &refund, "execute_order", false),
        ("1Click funding execute, 63 listed", &fund, "execute", false),
        ("Chain fund execute, 63 listed", &cfund, "execute", false),
        ("1Click funding execute, full index", &fund_full, "execute", true),
        ("Chain fund execute, full index", &cfund_full, "execute", true),
    ];
    let (mut worst, mut full, mut over) = (f64::MIN, f64::MIN, vec![]);
    for (door, o, m, closes) in doors {
        let (burn, miss) = cb_worst(m, &[(door, o)]);
        for x in miss {
            // the RelayerFire steps' place_order at the clients' 30 (retried at 300): not a door of this row
            if x.contains(": place_order") {
                println!("GASOH {door}: the place_order probe (printed only): {x}");
            } else {
                over.push(x);
            }
        }
        let att = o.rows.iter().filter(|r| r.method == m).map(|r| r.attached).fold(0.0, f64::max);
        let what = if closes { "its room's close (listing_need 1) included" } else { "no close" };
        println!(
            "GASOH | {door} | {m} | attached {att:.0} TGas | own burn {burn:.3} TGas at 2.0 MB | {what}"
        );
        if closes {
            full = full.max(burn);
        } else {
            worst = worst.max(burn);
        }
    }
    let g = ceiling::gas_overhead();
    let rule = (2.0 * worst).ceil() as u64;
    println!(
        "GASOH GAS_OVERHEAD: worst no-close door {worst:.3} TGas at 2.0 MB; the full-index execute with its close \
         {full:.3}; GAS_OVERHEAD {g} -> its rule's {rule}"
    );
    for o in &over {
        println!("GASOH MISS {o}");
    }
    assert!(over.is_empty(), "the doors at max inputs: {} misses: {over:#?}", over.len());
    assert!(
        full <= g as f64,
        "the full-index execute with its room's close {full:.3} TGas at 2.0 MB > GAS_OVERHEAD {g}"
    );
    assert_eq!(
        g, rule,
        "GAS_OVERHEAD {g} is not its rule's {rule} (ceil(2 x the worst no-close door, {worst:.3}))"
    );
    Ok(())
}
