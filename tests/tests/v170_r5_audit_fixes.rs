//! Round 5 Pillow Auditors remediation sandbox regression tests (Contract v1.7.0).
//! Proves the real compiled WASMs (`trading_account.wasm`, `factory.wasm`, `mock_venue.wasm`)
//! block every Round 5 High/Medium exploit path end-to-end (including direct reproductions of
//! Pillow PoCs UNR-E-01 and UNR-E-02; UNR-E-03 is verified in `harness_staged.rs`).
use anyhow::Result;
use integration_tests::*;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, Contract};
use serde_json::{json, Value};

const PLACH_ID: &str = "dex.intear.near";

async fn install_plach(env: &Env) -> Result<Contract> {
    let code = mainnet_code(PLACH_ID).await?;
    let plach = install_code(&env.worker, env.plach.id().as_str(), &code).await?;
    ok(plach
        .call("new")
        .args_json(json!({"trusted_code_deployer": env.root.id()}))
        .transact()
        .await?)?;
    Ok(plach)
}

fn parse_seq(v: &Value) -> u64 {
    v["seq"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0)
}

async fn close_step_gas(
    owner: &Account,
    ta: &near_workspaces::AccountId,
    beneficiary: &near_workspaces::AccountId,
    tgas: u64,
) -> Result<near_workspaces::result::ExecutionFinalResult> {
    Ok(owner
        .call(ta, "owner_close_account")
        .args_json(json!({"beneficiary": beneficiary}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn finish_close(
    env: &Env,
    owner: &Account,
    ta: &near_workspaces::AccountId,
    beneficiary: &near_workspaces::AccountId,
) -> Result<()> {
    for _ in 0..16 {
        if env.worker.view_account(ta).await.is_err() {
            return Ok(());
        }
        let r = close_step_gas(owner, ta, beneficiary, 250).await?;
        if r.is_failure() {
            let msg = format!("{:?}", r.failures());
            if msg.contains("E_CLOSE_SETTLING") {
                env.worker.fast_forward(12).await?;
                continue;
            }
            anyhow::bail!("owner_close_account failed unexpectedly: {msg}");
        }
    }
    Ok(())
}

async fn deploy_mock_venue(root: &Account, name: &str) -> Result<Contract> {
    let c = root
        .create_subaccount(name)
        .initial_balance(NearToken::from_near(10))
        .transact()
        .await?
        .into_result()?
        .deploy(&out("mock_venue"))
        .await?
        .into_result()?;
    ok(c.call("new").args_json(json!({})).transact().await?)?;
    Ok(c)
}

/// UNR-E-01 (Round 5 High — Pillow PoC #1 killed):
/// 1. `place_order` with `route` layer-0 edge `rate: null` is rejected (`E_BAD_ORDER`).
/// 2. With a stored layer-0 rate floor (`1/2`), a compromised relayer's skewed parallel split
///    (`Leg A: 999_999 MEME -> min 1` + decoy `Leg B: 1 MEME -> min 499_999`) is rejected
///    (`E_ORDER_MID`) with 0 MEME spent and the order untouched.
/// 3. An honest split meeting the per-leg floor (`500_000 -> 250_000` each) succeeds and fills.
#[tokio::test]
async fn sbx_unr_e_01_route_order_per_leg_min_skew_blocked() -> Result<()> {
    let env = Env::new_with_dexes(
        None,
        None,
        vec![
            json!({"id": "mv1.test.near", "kind": "RheaClassic"}),
            json!({"id": "mv2.test.near", "kind": "RheaClassic"}),
        ],
    )
    .await?;
    let mv1 = deploy_mock_venue(&env.root, "mv1").await?;
    let mv2 = deploy_mock_venue(&env.root, "mv2").await?;

    let meme = env
        .root
        .create_subaccount("r5meme")
        .initial_balance(NearToken::from_near(10))
        .transact()
        .await?
        .into_result()?
        .deploy(&out("mock_ft"))
        .await?
        .into_result()?;
    ok(meme.call("new").args_json(json!({})).transact().await?)?;

    for a in [mv1.id(), mv2.id()] {
        ok(env
            .root
            .call(env.wrap.id(), "storage_deposit")
            .args_json(json!({"account_id": a}))
            .deposit(NearToken::from_millinear(10))
            .transact()
            .await?)?;
        ok(env
            .root
            .call(meme.id(), "storage_deposit")
            .args_json(json!({"account_id": a}))
            .deposit(NearToken::from_millinear(10))
            .transact()
            .await?)?;
    }
    // Fund mv1 (sandwiched pool pays 1 yocto) and mv2 (decoy pool refunds 1 yocto)
    ok(env
        .root
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(2))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer")
        .args_json(json!({"receiver_id": mv1.id(), "amount": "1000000"}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    ok(mv1
        .call("set")
        .args_json(json!({"mode": "transfer", "out": env.wrap.id(), "pay": "1", "unused": "0", "refund": "0", "blocks": "0"}))
        .transact()
        .await?)?;
    ok(mv2
        .call("set")
        .args_json(json!({"mode": "", "out": null, "pay": "0", "unused": "1", "refund": "0", "blocks": "0"}))
        .transact()
        .await?)?;

    let u = env.user("r5v1", 5 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let ta = u.account.clone();
    ok(env
        .root
        .call(meme.id(), "storage_deposit")
        .args_json(json!({"account_id": &ta}))
        .deposit(NearToken::from_millinear(10))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(meme.id(), "mint")
        .args_json(json!({"account_id": &ta, "amount": "1000000"}))
        .transact()
        .await?)?;

    let rel_sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": rel_sk.public_key(), "allowance": (5 * NEAR).to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    let rel = Account::from_secret_key(ta.clone(), rel_sk, &env.worker);

    let now_ns = env.now_ns().await? as u64;
    let exp = now_ns + 3_600 * 1_000_000_000;

    // 1) Layer-0 edge with rate: null MUST be rejected (E_BAD_ORDER)
    let bad_place = u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": meme.id(),
            "token_out": env.wrap.id(),
            "amount_in": "1000000",
            "min_out": "500000",
            "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(),
            "dexes": [mv1.id(), mv2.id()],
            "route": {
                "mids": [[]],
                "edges": [
                    {"layer": 0, "from": 0, "to": 0, "venues": [mv1.id(), mv2.id()], "rate": null}
                ]
            },
        }))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?;
    fails_with(&bad_place, "E_BAD_ORDER");

    // 2) Valid layer-0 rate floor (1/2) accepted
    let placed = okr(u
        .device
        .call(&ta, "place_order")
        .args_json(json!({
            "token_in": meme.id(),
            "token_out": env.wrap.id(),
            "amount_in": "1000000",
            "min_out": "500000",
            "trigger_meta": "{}",
            "expires_at_ns": exp.to_string(),
            "dexes": [mv1.id(), mv2.id()],
            "route": {
                "mids": [[]],
                "edges": [
                    {"layer": 0, "from": 0, "to": 0, "venues": [mv1.id(), mv2.id()], "rate": {"out": "1", "per": "2"}}
                ]
            },
        }))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    let order_id: u64 = placed.json::<String>()?.parse()?;

    let meme_before: u128 =
        meme.view("ft_balance_of").args_json(json!({"account_id": &ta})).await?.json::<String>()?.parse()?;
    let wnear_before: u128 = env
        .wrap
        .view("ft_balance_of")
        .args_json(json!({"account_id": &ta}))
        .await?
        .json::<String>()?
        .parse()?;

    // 3) Compromised relayer skewed split MUST fail E_ORDER_MID with 0 MEME spent
    let skewed_ops = json!([
        {"Route": {
            "token_in": meme.id(),
            "amount": "1000000",
            "token_out": env.wrap.id(),
            "min_final": "500000",
            "layers": [{
                "legs": [
                    {
                        "leg": {"RheaSwap": {"dex": mv1.id(), "hops": [{"pool_id": 1, "token_out": env.wrap.id()}], "gas": (75 * TGAS).to_string()}},
                        "from": 0, "to": 0,
                        "input": {"Exact": {"amount": "999999", "min_out": "1"}}
                    },
                    {
                        "leg": {"RheaSwap": {"dex": mv2.id(), "hops": [{"pool_id": 2, "token_out": env.wrap.id()}], "gas": (40 * TGAS).to_string()}},
                        "from": 0, "to": 0,
                        "input": {"Exact": {"amount": "1", "min_out": "499999"}}
                    }
                ],
                "mids": []
            }]
        }}
    ]);
    let attack = rel
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": order_id.to_string(), "ops": skewed_ops, "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    fails_with(&attack, "E_ORDER_MID");

    let meme_after: u128 =
        meme.view("ft_balance_of").args_json(json!({"account_id": &ta})).await?.json::<String>()?.parse()?;
    let wnear_after: u128 = env
        .wrap
        .view("ft_balance_of")
        .args_json(json!({"account_id": &ta}))
        .await?
        .json::<String>()?
        .parse()?;
    assert_eq!(meme_after, meme_before, "0 MEME may be spent on rejected skewed fire");
    assert_eq!(wnear_after, wnear_before);
    let order_still: Option<Value> = env
        .worker
        .view(&ta, "get_order")
        .args_json(json!({"order_id": order_id.to_string()}))
        .await?
        .json()?;
    assert!(order_still.is_some(), "order must remain open after rejected skewed fire");

    // 4) Honest split satisfying the per-leg rate floor succeeds
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer")
        .args_json(json!({"receiver_id": mv2.id(), "amount": "500000"}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    ok(mv1
        .call("set")
        .args_json(json!({"mode": "transfer", "out": env.wrap.id(), "pay": "250000", "unused": "0", "refund": "0", "blocks": "0"}))
        .transact()
        .await?)?;
    ok(mv2
        .call("set")
        .args_json(json!({"mode": "transfer", "out": env.wrap.id(), "pay": "250000", "unused": "0", "refund": "0", "blocks": "0"}))
        .transact()
        .await?)?;
    let fair_ops = json!([
        {"Route": {
            "token_in": meme.id(),
            "amount": "1000000",
            "token_out": env.wrap.id(),
            "min_final": "500000",
            "layers": [{
                "legs": [
                    {
                        "leg": {"RheaSwap": {"dex": mv1.id(), "hops": [{"pool_id": 1, "token_out": env.wrap.id()}], "gas": (75 * TGAS).to_string()}},
                        "from": 0, "to": 0,
                        "input": {"Exact": {"amount": "500000", "min_out": "250000"}}
                    },
                    {
                        "leg": {"RheaSwap": {"dex": mv2.id(), "hops": [{"pool_id": 2, "token_out": env.wrap.id()}], "gas": (75 * TGAS).to_string()}},
                        "from": 0, "to": 0,
                        "input": {"Exact": {"amount": "500000", "min_out": "250000"}}
                    }
                ],
                "mids": []
            }]
        }}
    ]);
    ok(rel
        .call(&ta, "execute_order")
        .args_json(json!({"order_id": order_id.to_string(), "ops": fair_ops, "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    let wnear_final: u128 = env
        .wrap
        .view("ft_balance_of")
        .args_json(json!({"account_id": &ta}))
        .await?
        .json::<String>()?
        .parse()?;
    assert!(wnear_final - wnear_before >= 490_000, "fair split must deliver full wNEAR proceeds");
    Ok(())
}

/// UNR-E-02 (Round 5 High — Pillow PoC #5 killed):
/// Syncer pays NEAR to sync `relayer:0` onto a TA; owner drains own liquid headroom, steps
/// `owner_close_account` through Phase 4 (`seq == 0`), then:
/// 1. `owner_withdraw` attempting to steal freed syncer-paid NEAR FAILS (`E_HELD_BALANCE`).
/// 2. Q5 `abort: true` after Phase 4 stage 2 FAILS (`E_CLOSING`) while `K_PX` is unsettled.
/// 3. Completing Phase 5 + Phase 6 repays the factory and deletes the account cleanly.
#[tokio::test]
async fn sbx_unr_e_02_close_phase4_blocks_platform_storage_drain_and_abort() -> Result<()> {
    let env = Env::new_with_dexes(None, None, vec![]).await?;
    install_plach(&env).await?;
    let syncer = sub(&env.root, "r5syncer", 20 * NEAR).await?;
    let u = env.user("r5c2", NEAR, (NEAR, 2 * NEAR)).await?;
    let ta = u.account.clone();

    // Publish >3,000 B of platform config AFTER TA creation so third-party syncer pays for it
    // and Phase 4 stage 2 frees >= 2,000 B (triggering the built-in stage-3 pause before Phase 5).
    let keys: Vec<Value> = (0..45)
        .map(|i| {
            let sk = SecretKey::from_random(KeyType::ED25519);
            json!({"idx": 32 + i, "key": sk.public_key().to_string()})
        })
        .collect();
    let rel_page = json!({"gen": 1, "keys": keys}).to_string();
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": {"relayer:0": rel_page}}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(200))
        .transact()
        .await?)?;

    ok(syncer
        .call(&ta, "sync_platform_config")
        .args_json(json!({"pages": ["relayer:0"]}))
        .deposit(NearToken::from_millinear(60))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    let ps_synced: Value = env.worker.view(&ta, "get_platform_state").await?.json()?;
    assert!(parse_seq(&ps_synced) > 0, "expected synced seq > 0, got {ps_synced}");

    // Drain owner's own liquid headroom down to ~0.005 N (owner_withdraw does not keep RESERVE)
    let ta_acc0 = env.worker.view_account(&ta).await?;
    let locked0 = (ta_acc0.storage_usage as u128) * 10_000_000_000_000_000_000u128;
    let pre_free = ta_acc0
        .balance
        .as_yoctonear()
        .saturating_sub(locked0)
        .saturating_sub(5_000_000_000_000_000_000_000u128);
    if pre_free > 1_000_000_000_000_000_000_000u128 {
        ok(u.owner
            .call(&ta, "owner_withdraw")
            .args_json(json!({"amount": pre_free.to_string(), "to": u.owner.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(60))
            .transact()
            .await?)?;
    }

    // Step owner_close_account with 250 TGas (> STATE_GAS_KEEP = 70); Phase 4 stage 2 wipes
    // >2,000 B of K_PC/K_PS (seq == 0) and pauses cleanly at state_stage == 3 BEFORE Phase 5.
    let mut wiped = false;
    for _ in 0..10 {
        let r = close_step_gas(&u.owner, &ta, u.owner.id(), 250).await?;
        anyhow::ensure!(r.is_success(), "close step failed: {:?}", r.failures());
        let ps_now: Value = env.worker.view(&ta, "get_platform_state").await?.json()?;
        if parse_seq(&ps_now) == 0 {
            wiped = true;
            break;
        }
    }
    assert!(wiped, "expected Phase 4 to wipe K_PC/K_PS before Phase 5");

    // 1) Stealing unlocked syncer-paid NEAR via owner_withdraw MUST fail E_HELD_BALANCE
    let ta_acc1 = env.worker.view_account(&ta).await?;
    let locked1 = (ta_acc1.storage_usage as u128) * 10_000_000_000_000_000_000u128;
    let stealable = ta_acc1
        .balance
        .as_yoctonear()
        .saturating_sub(locked1)
        .saturating_sub(1_000_000_000_000_000_000_000u128);
    assert!(stealable > 20_000_000_000_000_000_000_000u128, "expected >0.02 N freed by Phase 4");
    let steal = u
        .owner
        .call(&ta, "owner_withdraw")
        .args_json(json!({"amount": stealable.to_string(), "to": u.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?;
    fails_with(&steal, "E_HELD_BALANCE");

    // 2) Q5 abort after Phase 4 stage 2 MUST fail E_CLOSING while K_PX is unsettled
    let abort = u
        .owner
        .call(&ta, "owner_close_account")
        .args_json(json!({"abort": true}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?;
    fails_with(&abort, "E_CLOSING");

    // 3) Finishing Phase 5 + Phase 6 repays factory and deletes account cleanly
    let fac_before = env.worker.view_account(env.factory.id()).await?.balance.as_yoctonear();
    finish_close(&env, &u.owner, &ta, u.owner.id()).await?;
    let fac_after = env.worker.view_account(env.factory.id()).await?.balance.as_yoctonear();
    assert!(fac_after > fac_before + 10_000_000_000_000_000_000_000u128, "factory must be repaid sync_paid_bytes");
    assert!(env.worker.view_account(&ta).await.is_err(), "TA must be deleted after clean close");
    Ok(())
}

/// UNR-E-06 (Round 5 Medium): Same-batch `[owner_switch_keys(add keys), owner_withdraw(headroom)]`
/// with `owner_hold()` active (`signed_enabled = true`) is blocked on action 2 by `K_KEY_HOLD`
/// (`E_HELD_BALANCE`), preventing Block H+1 AddKey receipts from eroding `SIGNED_STATE_BYTES` / `RESERVE`.
#[tokio::test]
async fn sbx_unr_e_06_same_batch_switch_keys_and_withdraw_blocked() -> Result<()> {
    let env = Env::new_with_dexes(None, None, vec![]).await?;
    let u = env.user("r5k6", NEAR, (NEAR, 2 * NEAR)).await?;
    let ta = u.account.clone();

    // Enable owner signatures so owner_hold() >= SIGNED_STATE_BYTES * byte_cost (> 0)
    let auth_sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_add_auth_key")
        .args_json(json!({"public_key": auth_sk.public_key().to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    ok(u.owner
        .call(&ta, "owner_set_signed_enabled")
        .args_json(json!({"enabled": true}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;

    // Compute current free liquid above owner_hold (SIGNED_STATE_BYTES = 2048 B = 0.02048 N) + RESERVE (0.05 N)
    let acc = env.worker.view_account(&ta).await?;
    let locked = (acc.storage_usage as u128) * 10_000_000_000_000_000_000u128;
    let signed_hold = 2_048u128 * 10_000_000_000_000_000_000u128;
    let headroom = acc
        .balance
        .as_yoctonear()
        .saturating_sub(locked)
        .saturating_sub(signed_hold)
        .saturating_sub(RESERVE)
        .saturating_sub(5_000_000_000_000_000_000_000u128);
    assert!(headroom > 200_000_000_000_000_000_000_000u128, "need >0.2 N headroom for 16 keys");

    let new_keys: Vec<String> = (0..16)
        .map(|_| SecretKey::from_random(KeyType::ED25519).public_key().to_string())
        .collect();

    // Single 2-action batch tx: Action 1 adds 16 keys (~0.083 N stake); Action 2 tries to withdraw full headroom
    let batch = u
        .owner
        .batch(&ta)
        .call(
            near_workspaces::operations::Function::new("owner_switch_keys")
                .args_json(json!({"add": new_keys, "remove": []}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(150)),
        )
        .call(
            near_workspaces::operations::Function::new("owner_withdraw")
                .args_json(json!({"amount": headroom.to_string(), "to": u.owner.id()}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(80)),
        )
        .transact()
        .await?;
    fails_with(&batch, "E_HELD_BALANCE");
    Ok(())
}

/// UNR-E-17 (Round 5 Medium): Delisting overlay venues across a completed `venue_gen` bump writes
/// compact `vg<old_gen>` tombstones, and `owner_close_account` Phase 4 purges every orphaned
/// `vr`/`vp`/`vg` key so account closure completes cleanly without `state_too_large` or `low_native`.
#[tokio::test]
async fn sbx_unr_e_17_venue_gen_bump_vgone_cleaned_on_close() -> Result<()> {
    let env = Env::new_with_dexes(None, None, vec![]).await?;
    install_plach(&env).await?;
    let syncer = sub(&env.root, "r5sync17", 20 * NEAR).await?;
    let u = env.user("r5c17", NEAR, (NEAR, 2 * NEAR)).await?;
    let ta = u.account.clone();

    // Gen 1: publish 12 overlay venues across venues:0
    let gen1_venues: Vec<Value> = (0..12)
        .map(|i| json!({"id": format!("oldv{i}.near"), "idx": i, "family": "RheaClassic", "orderable": true}))
        .collect();
    let v0_gen1 = json!({"gen": 1, "entries": gen1_venues}).to_string();
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": {"venues:0": v0_gen1}}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(200))
        .transact()
        .await?)?;
    ok(syncer
        .call(&ta, "sync_platform_config")
        .args_json(json!({"pages": ["venues:0"]}))
        .deposit(NearToken::from_millinear(50))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;

    // Gen 2: bump venue_gen 1->2 delisting all 12 gen-1 venues
    let empty_gen2 = json!({"gen": 2, "entries": []}).to_string();
    let mut pages = serde_json::Map::new();
    for i in 0..8 {
        pages.insert(format!("venues:{i}"), json!(empty_gen2));
    }
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": pages}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    // Sync page-by-page (venues:0 first to start Vt, then venues:1..7 to complete_venues)
    // so the completed transition deletes vi<0..8><1> and writes compact `vg<1>`!
    ok(syncer
        .call(&ta, "sync_platform_config")
        .args_json(json!({"pages": ["venues:0"]}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    let rest_v: Vec<String> = (1..8).map(|i| format!("venues:{i}")).collect();
    ok(syncer
        .call(&ta, "sync_platform_config")
        .args_json(json!({"pages": rest_v}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;

    // Verify `vg<1>` exists and orphaned `vr` rows exist before close
    let state_before = env.worker.view_state(&ta).await?;
    let has_vg = state_before.keys().any(|k| k.starts_with(b"vg"));
    let has_vr = state_before.keys().any(|k| k.starts_with(b"vroldv"));
    assert!(has_vg, "completed venue_gen bump must write compact vg<gen> record");
    assert!(has_vr, "unmoved gen-1 vr rows remain in storage until close");

    // Close the account cleanly: Phase 4 purges all vg + vr + vp rows and DeleteAccount succeeds!
    finish_close(&env, &u.owner, &ta, u.owner.id()).await?;
    assert!(env.worker.view_account(&ta).await.is_err(), "TA must delete cleanly after purging orphaned vg/vr rows");
    Ok(())
}

/// UNR-E-02 (Blocker #1 — Stage-2 paging bypass killed):
/// Syncer pays NEAR for 136 gen-1 overlay venues (delisted on gen-2 -> `vg<1>`) + 45 relayer keys.
/// Owner drains own liquid headroom and steps `owner_close_account` into Phase 4 stage 2, which
/// deletes `relayer:0` + 136 `vg<1>` rows (`removed_rows >= 128`) and pages cleanly with
/// `state_stage == 2`, `state_cursor > 0`, and `K_PC` STILL PRESENT (`seq > 0`).
/// At that exact mid-stage-2 pause:
/// 1. `owner_withdraw` attempting to steal freed syncer-paid NEAR MUST FAIL (`E_HELD_BALANCE`).
/// 2. Q5 `owner_close_account(abort: true)` MUST FAIL (`E_CLOSING`).
/// 3. Finishing close repays the factory and deletes the TA cleanly.
#[tokio::test]
async fn sbx_unr_e_02_stage2_paging_blocks_withdraw_and_abort() -> Result<()> {
    let env = Env::new_unbounded().await?;
    install_plach(&env).await?;
    let syncer = sub(&env.root, "r5p2sync", 30 * NEAR).await?;
    let u = env.user("r5p2", NEAR, (NEAR, 2 * NEAR)).await?;
    let ta = u.account.clone();

    // 1) Publish 136 gen-1 overlay venues across venues:0..7 (17 per page) + 45 relayer keys
    let mut gen1_pages = serde_json::Map::new();
    for p in 0..8usize {
        let entries: Vec<Value> = (0..17usize)
            .map(|j| {
                let idx = (p as u64) * pages::OVERLAY_PAGE_IDX + (j as u64);
                json!({"id": format!("p2v{idx}.near"), "idx": idx, "family": "RheaClassic", "orderable": true})
            })
            .collect();
        gen1_pages.insert(format!("venues:{p}"), json!(json!({"gen": 1, "entries": entries}).to_string()));
    }
    let rel_keys: Vec<Value> = (0..45)
        .map(|i| {
            let sk = SecretKey::from_random(KeyType::ED25519);
            json!({"idx": 32 + i, "key": sk.public_key().to_string()})
        })
        .collect();
    gen1_pages.insert(
        "relayer:0".into(),
        json!(json!({"gen": 1, "keys": rel_keys}).to_string()),
    );
    for (k, v) in gen1_pages {
        ok(env
            .admin
            .call(env.factory.id(), "set_platform_config")
            .args_json(json!({"pages": { k: v }}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(250))
            .transact()
            .await?)?;
    }
    for p in 0..8usize {
        ok(syncer
            .call(&ta, "sync_platform_config")
            .args_json(json!({"pages": [format!("venues:{p}")]}))
            .deposit(NearToken::from_millinear(80))
            .gas(Gas::from_tgas(250))
            .transact()
            .await?)?;
    }
    ok(syncer
        .call(&ta, "sync_platform_config")
        .args_json(json!({"pages": ["relayer:0"]}))
        .deposit(NearToken::from_millinear(80))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;

    // 2) Bump venue_gen 1 -> 2 (1 venue on venues:0, empty venues:1..7) so max_gen == 2 and vg<1> holds 136 rows
    let v0_gen2 = json!({"gen": 2, "entries": [{"id": "live2.near", "idx": 0, "family": "RheaClassic", "orderable": true}]}).to_string();
    let empty_gen2 = json!({"gen": 2, "entries": []}).to_string();
    let mut gen2_pages = serde_json::Map::new();
    gen2_pages.insert("venues:0".into(), json!(v0_gen2));
    for p in 1..8usize {
        gen2_pages.insert(format!("venues:{p}"), json!(empty_gen2));
    }
    ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({"pages": gen2_pages}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    ok(syncer
        .call(&ta, "sync_platform_config")
        .args_json(json!({"pages": ["venues:0"]}))
        .deposit(NearToken::from_millinear(20))
        .gas(Gas::from_tgas(250))
        .transact()
        .await?)?;
    let rest_v: Vec<String> = (1..8).map(|i| format!("venues:{i}")).collect();
    ok(syncer
        .call(&ta, "sync_platform_config")
        .args_json(json!({"pages": rest_v}))
        .deposit(NearToken::from_millinear(20))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;

    // 3) Drain owner's own liquid headroom down to ~0.005 N
    let ta_acc0 = env.worker.view_account(&ta).await?;
    let locked0 = (ta_acc0.storage_usage as u128) * 10_000_000_000_000_000_000u128;
    let pre_free = ta_acc0
        .balance
        .as_yoctonear()
        .saturating_sub(locked0)
        .saturating_sub(5_000_000_000_000_000_000_000u128);
    if pre_free > 1_000_000_000_000_000_000_000u128 {
        ok(u.owner
            .call(&ta, "owner_withdraw")
            .args_json(json!({"amount": pre_free.to_string(), "to": u.owner.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(60))
            .transact()
            .await?)?;
    }
    let usage_before = env.worker.view_account(&ta).await?.storage_usage;

    // 4) Step owner_close_account until Phase 4 stage 2 pages (storage_usage dropped > 10 KB while K_PC is STILL present!)
    let mut paged_mid_stage2 = false;
    for _ in 0..8 {
        let r = close_step_gas(&u.owner, &ta, u.owner.id(), 250).await?;
        anyhow::ensure!(r.is_success(), "close step failed: {:?}", r.failures());
        let usage_now = env.worker.view_account(&ta).await?.storage_usage;
        let ps_now: Value = env.worker.view(&ta, "get_platform_state").await?.json()?;
        if usage_now + 10_000 < usage_before && parse_seq(&ps_now) > 0 {
            paged_mid_stage2 = true;
            break;
        }
    }
    assert!(
        paged_mid_stage2,
        "expected Phase 4 stage 2 to page with >10 KB freed while K_PC (seq > 0) is still present"
    );
    let state_mid = env.worker.view_state(&ta).await?;
    assert!(state_mid.contains_key(b"pc".as_slice()), "K_PC must still be present at mid-stage-2 pause");
    assert!(state_mid.contains_key(b"px".as_slice()), "K_PX must still be present at mid-stage-2 pause");

    // 5) Stealing freed syncer-paid NEAR mid-stage-2 MUST fail E_HELD_BALANCE
    let ta_acc1 = env.worker.view_account(&ta).await?;
    let locked1 = (ta_acc1.storage_usage as u128) * 10_000_000_000_000_000_000u128;
    let stealable = ta_acc1
        .balance
        .as_yoctonear()
        .saturating_sub(locked1)
        .saturating_sub(1_000_000_000_000_000_000_000u128);
    assert!(stealable > 50_000_000_000_000_000_000_000u128, "expected >0.05 N freed mid-stage-2");
    let steal = u
        .owner
        .call(&ta, "owner_withdraw")
        .args_json(json!({"amount": stealable.to_string(), "to": u.owner.id()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?;
    fails_with(&steal, "E_HELD_BALANCE");

    // 6) Q5 abort mid-stage-2 MUST fail E_CLOSING
    let abort = u
        .owner
        .call(&ta, "owner_close_account")
        .args_json(json!({"abort": true}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?;
    fails_with(&abort, "E_CLOSING");

    // 7) Finishing close repays factory and deletes account cleanly
    let fac_before = env.worker.view_account(env.factory.id()).await?.balance.as_yoctonear();
    finish_close(&env, &u.owner, &ta, u.owner.id()).await?;
    let fac_after = env.worker.view_account(env.factory.id()).await?.balance.as_yoctonear();
    assert!(
        fac_after > fac_before + 50_000_000_000_000_000_000_000u128,
        "factory must be repaid sync_paid_bytes after paged stage-2 close"
    );
    assert!(env.worker.view_account(&ta).await.is_err(), "TA must be deleted after clean close");
    Ok(())
}
