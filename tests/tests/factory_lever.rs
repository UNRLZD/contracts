//! Factory 1.4.0, the upgrade lever (docs/contracts/factory-lever.md; 1.3.1 was never deployed, so its lever ships in
//! 1.4.0 with no timelock: docs/contracts/1.7.0-inventory.md C70-23), in the sandbox:
//! - the in-place 1.3.0 → 1.4.0 deploy on the REAL mainnet 1.3.0 code (trade.unrlzd.near, hash pinned) with state
//!   that code wrote: every 1.3.0 view identical but the two 1.4.0 changes (no timelock; `min_auth_gas`), then every
//!   former timelock door applies in the same block on that state (C70-22);
//! - a hop through the lever to a build whose version differs (`out/factory_lever_test.wasm`): propose, stage,
//!   apply at once, with the real deploy + `migrate_factory` batch (L12), and the views identical after it;
//! - a hop the new code refuses reverts the deploy (L16), a double apply lands once (L14), `migrate_factory` is
//!   private (L15), staging refunds the excess (L8), and the apply gas (L11).
use integration_tests::*;
use near_workspaces::network::Sandbox;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, Contract, Worker};
use serde_json::{json, Value};

/// mainnet trade.unrlzd.near = factory 1.3.0 (deploy/contracts/mainnet.expected.json `factory_code_hash`)
const FACTORY_130_HASH: &str = "4Ui31XRhDrQQafyETqbhcbxTPkCdx6e4UT7ntrSpaMnC";
/// The code timelock `new` asks for: 1.3.0's mainnet default (24 h), so a 1.3.0 proposal stays pending for the whole
/// test; 1.4.0 reads and ignores it (nothing waits).
const CODE_TIMELOCK_NS: u64 = 24 * 3_600 * 1_000_000_000;

struct Ctx {
    /// keeps the sandbox up for the test
    _worker: Worker<Sandbox>,
    factory: Contract,
    admin: Account,
    stranger: Account,
}

async fn setup(code: &[u8]) -> anyhow::Result<Ctx> {
    let worker = near_workspaces::sandbox().await?;
    let root = worker.root_account()?;
    let admin = sub(&root, "admin", 10 * NEAR).await?;
    let stranger = sub(&root, "stranger", 40 * NEAR).await?;
    let fees = sub(&root, "fees", NEAR).await?;
    let factory = sub(&root, "tt", 40 * NEAR).await?.deploy(code).await?.into_result()?;
    ok(factory
        .call("new")
        .args_json(json!({
            "admin": admin.id(),
            "code_hash": "11111111111111111111111111111111",
            "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": fees.id()},
            "dex_allowlist": [],
            "wrap": "wrap.near",
            "code_timelock_ns": CODE_TIMELOCK_NS.to_string(),
        }))
        .transact()
        .await?)?;
    Ok(Ctx { _worker: worker, factory, admin, stranger })
}

async fn view(c: &Ctx, m: &str) -> anyhow::Result<Value> {
    Ok(c.factory.view(m).args_json(json!({})).await?.json()?)
}

/// Every view a 1.3.0 client reads (the lever must change none of them).
async fn views(c: &Ctx) -> anyhow::Result<Value> {
    Ok(json!({
        "config": view(c, "get_config").await?,
        "admin": view(c, "get_admin_state").await?,
        "signed": view(c, "get_signed_config").await?,
        "approved": view(c, "get_approved_code_hashes").await?,
        "min_funding": view(c, "min_funding").await?,
    }))
}

async fn admin(c: &Ctx, m: &str, a: Value) -> anyhow::Result<near_workspaces::result::ExecutionFinalResult> {
    Ok(c.admin.call(c.factory.id(), m).args_json(a).deposit(NearToken::from_yoctonear(1)).transact().await?)
}

/// What staging `code` costs (1e-5 N per byte, L19) plus 1 N the factory refunds.
fn stage_deposit(code: &[u8]) -> NearToken {
    NearToken::from_yoctonear(code.len() as u128 * 10u128.pow(19) + NEAR)
}

async fn stage(c: &Ctx, code: &[u8]) -> anyhow::Result<near_workspaces::result::ExecutionFinalResult> {
    Ok(c.stranger
        .call(c.factory.id(), "stage_factory_code")
        .args(code.to_vec())
        .deposit(stage_deposit(code))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

async fn propose_stage(c: &Ctx, code: &[u8]) -> anyhow::Result<()> {
    ok(admin(c, "propose_factory_code", json!({"code_hash": code_hash(code)})).await?)?;
    ok(stage(c, code).await?)?;
    Ok(())
}

fn has_event(r: &near_workspaces::result::ExecutionFinalResult, ev: &str) -> bool {
    r.logs().iter().any(|l| l.contains(&format!("\"event\":\"{ev}\"")))
}

// L12 + L8 + L11 + L15: a full hop through the lever on 1.4.0 code, applied as soon as it is staged
#[tokio::test]
async fn lever_hop_applies() -> anyhow::Result<()> {
    let c = setup(&out("factory")).await?;
    let before = views(&c).await?;
    let st = view(&c, "get_factory_code_state").await?;
    assert_eq!(st["version"], "1.4.0");
    assert_eq!(st["lever_timelock_ns"], "0", "1.4.0: the lever waits for nothing");

    let next = out("factory_lever_test");
    ok(admin(&c, "propose_factory_code", json!({"code_hash": code_hash(&next)})).await?)?;
    // nothing to apply before the bytes are staged (anyone may call it: the admin here, so the stranger's balance
    // below sees no gas refund of this call landing late)
    fails_with(
        &c.admin.call(c.factory.id(), "apply_factory_code").gas(Gas::from_tgas(300)).transact().await?,
        "E_NOT_STAGED",
    );
    // staging refunds what the storage doesn't need (L8)
    let bal0 = c.stranger.view_account().await?.balance.as_yoctonear();
    let r = stage(&c, &next).await?;
    assert!(has_event(&r, "factory_code_staged"), "{:?}", r.clone().into_result().err());
    let spent = bal0 - c.stranger.view_account().await?.balance.as_yoctonear();
    let storage = next.len() as u128 * 10u128.pow(19);
    assert!(spent >= storage && spent < storage + NEAR / 10, "stage spent {spent}, storage {storage}");

    // L15: nobody but the factory can call migrate_factory
    let r = c
        .stranger
        .call(c.factory.id(), "migrate_factory")
        .args_json(json!({"from": "1.4.0", "code_hash": code_hash(&next)}))
        .transact()
        .await?;
    assert!(format!("{:?}", r.into_result().err()).contains("is private"));
    // L11: too little gas is refused before anything is scheduled
    fails_with(
        &c.stranger.call(c.factory.id(), "apply_factory_code").gas(Gas::from_tgas(150)).transact().await?,
        "E_GAS",
    );
    // the real batch, at once (no eta to wait for)
    let r = c.stranger.call(c.factory.id(), "apply_factory_code").gas(Gas::from_tgas(200)).transact().await?;
    let burnt: u64 = r.outcomes().iter().map(|o| o.gas_burnt.as_gas()).sum();
    println!("apply at 200 TGas: success={} burnt {:.1} TGas", r.is_success(), burnt as f64 / 1e12);
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    assert!(has_event(&r, "factory_code_applied"));

    let st = view(&c, "get_factory_code_state").await?;
    assert_eq!(st["version"], "1.4.0-lever-test");
    assert_eq!(st["pending"], Value::Null);
    assert_eq!(st["staged"], false);
    assert_eq!(views(&c).await?, before, "the lever changed a view");
    Ok(())
}

// L16: the new code refuses this `from`: the deploy reverts with it (lever-test → 1.4.0 is not accepted)
#[tokio::test]
async fn unaccepted_from_reverts() -> anyhow::Result<()> {
    let c = setup(&out("factory_lever_test")).await?;
    let back = out("factory");
    propose_stage(&c, &back).await?;
    let r = c.stranger.call(c.factory.id(), "apply_factory_code").gas(Gas::from_tgas(300)).transact().await?;
    assert!(format!("{:?}", r.receipt_failures()).contains("E_MIGRATE_FROM"), "{:?}", r.receipt_failures());
    let st = view(&c, "get_factory_code_state").await?;
    assert_eq!(st["version"], "1.4.0-lever-test", "the deploy must revert with the refused migrate");
    assert_eq!(st["staged"], true, "nothing cleared: the admin can cancel or re-propose");
    Ok(())
}

// L14: two applies in one block land once
#[tokio::test]
async fn double_apply_once() -> anyhow::Result<()> {
    let c = setup(&out("factory")).await?;
    let next = out("factory_lever_test");
    propose_stage(&c, &next).await?;
    let a = c
        .stranger
        .call(c.factory.id(), "apply_factory_code")
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    let b =
        c.admin.call(c.factory.id(), "apply_factory_code").gas(Gas::from_tgas(300)).transact_async().await?;
    let (ra, rb) = (a.await?, b.await?);
    let applied: Vec<_> = [&ra, &rb].into_iter().filter(|r| has_event(r, "factory_code_applied")).collect();
    assert_eq!(applied.len(), 1, "exactly one hand-over");
    // the other one failed with E_NO_PENDING: at apply (it ran after the hand-over) or inside its batch (its
    // migrate_factory found the proposal gone, and its deploy reverted with it)
    let other = if has_event(&ra, "factory_code_applied") { &rb } else { &ra };
    assert!(format!("{:?}", other.failures()).contains("E_NO_PENDING"), "{:?}", other.failures());
    assert_eq!(view(&c, "get_factory_code_state").await?["version"], "1.4.0-lever-test");
    Ok(())
}

// L4 in the sandbox: a cancel drops the bytes and frees their storage into the factory
#[tokio::test]
async fn cancel_frees_staged_storage() -> anyhow::Result<()> {
    let c = setup(&out("factory")).await?;
    let usage0 = c.factory.view_account().await?.storage_usage;
    propose_stage(&c, &out("factory_lever_test")).await?;
    assert!(c.factory.view_account().await?.storage_usage > usage0 + 300_000);
    ok(admin(&c, "cancel_factory_code", json!({})).await?)?;
    assert!(c.factory.view_account().await?.storage_usage < usage0 + 1_000);
    fails_with(
        &c.stranger.call(c.factory.id(), "apply_factory_code").gas(Gas::from_tgas(300)).transact().await?,
        "E_NO_PENDING",
    );
    Ok(())
}

// L17 + L12 on the real mainnet 1.3.0 code (C70-23 "sandboxed from the live wasm"): 1.3.0 writes the state (a
// pending code proposal, a pause, a pending admin), the owner's full-access key deploys 1.4.0 in place (no migrate
// call: the `Factory` layout is 1.2.0's, new state is in raw keys only), every 1.3.0 view is identical but the two
// 1.4.0 changes, the lever hops to a new version with every view still identical, and then every former timelock
// door applies in the same block on that state (C70-22).
#[tokio::test]
async fn lever_on_mainnet_130() -> anyhow::Result<()> {
    let live = mainnet_code("trade.unrlzd.near").await?;
    assert_eq!(code_hash(&live), FACTORY_130_HASH, "not the pinned mainnet factory 1.3.0");
    let c = setup(&live).await?;
    ok(admin(
        &c,
        "set_code_hash",
        json!({"code_hash": code_hash(b"next account code"), "signed_code": true}),
    )
    .await?)?;
    ok(admin(&c, "propose_admin", json!({"new_admin": c.stranger.id()})).await?)?;
    ok(admin(&c, "pause_creation", json!({})).await?)?;
    let before = views(&c).await?;
    assert!(before["admin"]["pending_code"].is_object(), "1.3.0 keeps the proposal pending 24 h");
    assert_eq!(before["admin"]["code_timelock_ns"], CODE_TIMELOCK_NS.to_string());

    // the in-place deploy, as the owner does it with the keychain key: DeployContract only
    c.factory.as_account().deploy(&out("factory")).await?.into_result()?;
    assert_eq!(view(&c, "get_factory_code_state").await?["version"], "1.4.0");
    let deployed = views(&c).await?;
    // 1.4.0's only view changes: nothing waits, and the signed creation's gas is named
    let mut expect = before.clone();
    expect["admin"]["code_timelock_ns"] = json!("0");
    assert!(deployed["signed"]["min_auth_gas"].is_string(), "{}", deployed["signed"]);
    expect["signed"]["min_auth_gas"] = deployed["signed"]["min_auth_gas"].clone();
    assert_eq!(deployed, expect, "1.4.0 in place changed a 1.3.0 view");

    // the lever hops at once; every view survives it (the pending admin, the 1.3.0 proposal, the pause)
    let next = out("factory_lever_test");
    propose_stage(&c, &next).await?;
    let r = c.stranger.call(c.factory.id(), "apply_factory_code").gas(Gas::from_tgas(300)).transact().await?;
    assert!(r.is_success() && has_event(&r, "factory_code_applied"), "{:?}", r.receipt_failures());
    assert_eq!(view(&c, "get_factory_code_state").await?["version"], "1.4.0-lever-test");
    assert_eq!(views(&c).await?, deployed, "the lever hop changed a view");

    // every former timelock door, on the 1.3.0 state, in force in the same block (C70-22)
    let h = code_hash(b"account code 1.7.0");
    ok(admin(&c, "set_code_hash", json!({"code_hash": h, "signed_code": true})).await?)?;
    let fees = c.admin.id();
    ok(admin(&c, "set_fee_config", json!({"fee_config": {"fee_bps": 50, "fee_recipient": fees}})).await?)?;
    let list = json!([{"id": "v2.ref-finance.near", "kind": "RheaClassic"}]);
    ok(admin(&c, "set_dex_allowlist", json!({"dex_allowlist": list})).await?)?;
    ok(admin(&c, "resume_creation", json!({})).await?)?;
    ok(c.stranger
        .call(c.factory.id(), "accept_admin")
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let v = views(&c).await?;
    assert_eq!(v["approved"], json!([h]), "the code hash approved at once, the 1.3.0 proposal replaced");
    assert_eq!(v["config"]["code_hash"], json!(h));
    assert_eq!(
        (v["config"]["fee_config"]["fee_bps"].clone(), v["config"]["dex_allowlist"].clone()),
        (json!(50), list)
    );
    assert_eq!(v["config"]["admin"], json!(c.stranger.id()));
    for k in ["pending_code", "pending_admin", "pending_dex_allowlist", "pending_fee_config", "resume_eta_ns"]
    {
        assert_eq!(v["admin"][k], Value::Null, "{k}: {}", v["admin"]);
    }
    assert_eq!(v["admin"]["creation_paused"], false, "resumed at once");
    Ok(())
}
