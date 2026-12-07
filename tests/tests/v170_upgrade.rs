//! v1.7.0 WP9 (docs/contracts/ta-final-plan.md §5.1 U3/U4/U15, §5.12 M15, A-15 / UNR-C-12): an
//! account on the published mainnet 1.6.0 code hops to this build, then exercises every door rule
//! that the state version `sv` decides on.
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{AccountDetailsPatch, Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::{MultiPayload, Standard};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

/// The gas our callers attach to each 1.6.0 upgrade door. The bar of the WP7 ceiling rows: the hop succeeds at it.
/// - `owner_upgrade`: the terminal's 300 (apps/terminal/src/trading/owner/upgrade.ts:225, `ownerCall(.., 300n)`); the
///   wallet bridge passes a call's gas through, checking only that it is set and under its cap
///   (apps/wallet/src/scope.ts:487-489).
const OWNER_DOOR_TGAS: u64 = 300;
/// - `owner_signed{upgrade}`: the engine relay's 300 on TA 1.6.0 (services/engine/src/owner/relay-call.ts `opsGas`
///   :69-90: at least the solo floor, packages/trade/src/owner-gas.ts:44 OWNER_SIGNED_SOLO_TGAS; pinned by
///   services/engine/test/owner-relay-gas.test.ts:80).
const SIGNED_DOOR_TGAS: u64 = 300;
/// - `apply_auto_upgrade`: the executor's 300 (services/executor/src/auto-upgrade.ts:30 AUTO_UPGRADE_GAS).
const AUTO_DOOR_TGAS: u64 = 300;

async fn owner_upgrade_at(u: &User, hash: &str, tgas: u64) -> anyhow::Result<ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, "owner_upgrade")
        .args_json(json!({"code_hash": hash}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn owner_upgrade(u: &User, hash: &str) -> anyhow::Result<ExecutionFinalResult> {
    owner_upgrade_at(u, hash, OWNER_DOOR_TGAS).await
}

async fn auto(env: &Env, u: &User) -> anyhow::Result<Value> {
    Ok(env.worker.view(&u.account, "get_auto_upgrade").await?.json()?)
}

async fn has_ag(env: &Env, u: &User) -> anyhow::Result<bool> {
    Ok(env.worker.view_state(&u.account).await?.contains_key(b"ag".as_slice()))
}

/// The views every hop must keep (minus the version and the fields the hop itself writes).
async fn snap(env: &Env, u: &User) -> anyhow::Result<Vec<Value>> {
    let mut out = vec![];
    for m in ["get_orders", "get_day", "get_relayer_keys", "get_owner_auth", "get_withdraw_destinations"] {
        out.push(env.worker.view(&u.account, m).await?.json::<Value>()?);
    }
    // C70-28: 1.7.0 adds `revision` to each order row (1.6.0 shows none); an order placed under 1.6.0 reads at
    // 0 after the hop (no term here changes), the rest of the row as before
    for o in out[0].as_array_mut().unwrap() {
        if let Some(r) = o.as_object_mut().unwrap().remove("revision") {
            assert_eq!(r, "0", "a 1.6.0 order starts at revision 0");
        }
    }
    let mut cfg = env.config(&u.account).await?;
    cfg.as_object_mut().unwrap().remove("version");
    out.push(cfg);
    out.push(json!(env.ft_balance(env.wrap.id(), &u.account).await?.to_string()));
    Ok(out)
}

#[tokio::test]
async fn wp9_hop_guard_reinstall_downgrade_and_back() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let v160 = code_hash(&out("trading_account_v1_6_0"));
    let u = env.user("hop", 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    assert_eq!(env.config(&u.account).await?["version"], "1.6.0");
    // state the hops must keep: an open order and a pending withdraw destination
    let exp = env.now_ns().await? + 30 * 24 * 3_600_000_000_000;
    ok(u.device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": "1000", "min_out": "1",
            "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let a = auto(&env, &u).await?;
    assert_eq!(a["state_version"], 160);
    assert_eq!(a["installed"], v160.as_str(), "R2-11: init records the account's own code");
    let before = snap(&env, &u).await?;
    let keys = |v: Vec<Value>| {
        let mut k: Vec<String> = v.iter().map(|x| x.to_string()).collect();
        k.sort();
        k
    };
    let keys0 = keys(env.access_keys(&u.account).await?);

    // 1. the hop through 1.6.0's predecessor door (it removes `sv`, so 1.7.0's migrate reads a hop
    //    from <= 1.6.0 and drops a stale `ag`). `ag` is planted to stand for a 1.7.0 record left
    //    from an earlier round trip.
    env.worker.patch_state(&u.account, b"ag", b"stale gas-key record").await?;
    let v170 = env.deploy_global(out("trading_account")).await?;
    ok(owner_upgrade(&u, &v170).await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    let a = auto(&env, &u).await?;
    assert_eq!(a["state_version"], 170);
    assert_eq!(a["installed"], v160.as_str(), "A-15 residual: 1.6.0's door records nothing");
    assert!(!has_ag(&env, &u).await?, "ag dropped on the hop from 1.6.0");
    assert_eq!(snap(&env, &u).await?, before, "state kept");
    // WP10 E1: the hop's migrate writes no key action
    assert_eq!(keys(env.access_keys(&u.account).await?), keys0, "access keys unchanged by the hop");

    // 2. the old-code guard: 1.7.0's predecessor door refuses code without on_code_installed
    //    (1.4.4): the whole batch reverts, code and state included (U15, F-04 / V16-16)
    let v144 = env.deploy_global(out("trading_account_v1_4_4")).await?;
    let r = owner_upgrade(&u, &v144).await?;
    let why = format!("{:?}", r.receipt_failures());
    assert!(why.contains("MethodNotFound"), "the guard call is what fails: {why}");
    assert_eq!(env.global_hash(&u.account).await?.as_deref(), Some(v170.as_str()));
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    assert_eq!(auto(&env, &u).await?["state_version"], 170, "sv untouched (M15)");

    // 3. a same-code reinstall through 1.7.0's door keeps `sv` and `ag`, and now records `ch`
    env.worker.patch_state(&u.account, b"ag", b"live gas-key record").await?;
    ok(owner_upgrade(&u, &v170).await?)?;
    let a = auto(&env, &u).await?;
    assert_eq!(a["state_version"], 170);
    assert_eq!(a["installed"], v170.as_str(), "A-15: ch recorded by the guarded door");
    assert!(has_ag(&env, &u).await?, "a reinstall keeps ag");
    assert_eq!(snap(&env, &u).await?, before);

    // 4. C70-66: with the factory approving 1.6.0 again the guarded doors refuse it (`earlier_release`); the owner's
    //    own door (U15, the owner's risk) still installs it: 1.6.0 has on_code_installed, so it passes
    auto_on(&u).await?;
    refuses_on_auto(&env, &u, &v160, "1.7.0", "wp9 account").await?;
    ok(owner_upgrade(&u, &v160).await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.6.0");
    let a = auto(&env, &u).await?;
    assert_eq!(a["state_version"], 160, "1.6.0's migrate writes 160");
    assert_eq!(a["installed"], v160.as_str());
    assert_eq!(snap(&env, &u).await?, before);

    // 5. back to 1.7.0 through 1.6.0's door: `ag` from step 3 is dropped (1.6.0 may have
    //    replaced the key it describes)
    ok(owner_upgrade(&u, &v170).await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    assert_eq!(auto(&env, &u).await?["state_version"], 170);
    assert!(!has_ag(&env, &u).await?);
    assert_eq!(snap(&env, &u).await?, before);
    Ok(())
}

/// C70-29 (F2): the hop from 1.6.0 builds the pending-order record (`op`) with one walk of the orders in its migrate
/// (1.6.0 holds at most 64 open orders: measured at 256, four times that). Every order is kept and the walk's receipt
/// leaves more than half of the door's 300 TGas (the record's content: the unit test
/// c70_29_pending_record_follows_every_path).
#[tokio::test]
async fn c70_29_hop_walk_at_256_orders() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let u = env.user("hop256", 20 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let exp = env.now_ns().await? + 30 * 24 * 3_600_000_000_000;
    ok(u.device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": "1000", "min_out": "1",
            "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    // 255 more: copies of order 1's record under ids 2..=256, listed in `oi`, the counter past them
    let key = |id: u64| [b"o".as_slice(), &id.to_le_bytes()].concat();
    let state = env.worker.view_state(&u.account).await?;
    let rec = state.get(key(1).as_slice()).expect("order 1").clone();
    let oi: Vec<(u64, u64)> = (1..=256).map(|id| (id, exp)).collect();
    let mut kv: Vec<(Vec<u8>, Vec<u8>)> = (2..=256).map(|id| (key(id), rec.clone())).collect();
    let bytes = kv.iter().map(|(k, v)| (k.len() + v.len() + 40) as u64).sum::<u64>() + 16 * 255;
    kv.push((b"oi".to_vec(), borsh::to_vec(&oi)?));
    kv.push((b"on".to_vec(), 257u64.to_le_bytes().to_vec()));
    env.worker
        .patch(&u.account)
        .account_from_current(move |a| {
            let used = a.storage_usage;
            let mut p = AccountDetailsPatch::from(a);
            p.storage_usage = Some(used + bytes);
            p
        })
        .transact()
        .await?;
    for c in kv.chunks(128) {
        env.worker
            .patch(&u.account)
            .states(c.iter().map(|(k, v)| (k.as_slice(), v.as_slice())))
            .transact()
            .await?;
    }
    let v170 = env.deploy_global(out("trading_account")).await?;
    let r = owner_upgrade(&u, &v170).await?;
    let ta: Vec<f64> =
        gas_by_receipt(&r).into_iter().filter(|(w, _)| w == u.account.as_str()).map(|x| x.1).collect();
    println!(
        "hop at 256 orders: receipts on the account {ta:?} (the 1.6.0 door, then the migrate); failures {:?}",
        r.receipt_failures()
    );
    ok(r)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    assert!(ta[1] <= 150.0, "the hop's migrate at 256 orders: {:.2} TGas", ta[1]);
    let mut ids = vec![];
    let mut from = 0u64;
    loop {
        let page: Vec<Value> = env
            .worker
            .view(&u.account, "get_orders")
            .args_json(json!({"from": from.to_string(), "limit": 100}))
            .await?
            .json()?;
        ids.extend(page.iter().map(|o| o["id"].as_str().unwrap().parse::<u64>().unwrap()));
        if page.len() < 100 {
            break;
        }
        from = *ids.last().unwrap() + 1;
    }
    assert_eq!(ids, (1..=256).collect::<Vec<u64>>(), "every order kept");
    Ok(())
}

// ------------------------------------------------------------------ C70-66 (D11: forward only)

/// mainnet's published 1.6.0 account code (deploy/contracts/mainnet.expected.json `account_code_hash`): the
/// `tests/fixtures/trading_account_v1_6_0.wasm` these rows publish again.
const MAINNET_160: &str = "53kXHafSbLaYp8ZNbmgwDnWXrz8DtrpEvvQAHzNmY6Fu";
/// the 1.5.0 account code mainnet ran before it (`_previous` there): `tests/fixtures/trading_account_v1_5_0.wasm`.
const MAINNET_150: &str = "G2Rfp2PCJrLNSnsknmT2npcMZYje5Zg8fAUL4DPzgmCD";

async fn publish_160(env: &Env) -> anyhow::Result<String> {
    let v160 = env.deploy_global(out("trading_account_v1_6_0")).await?;
    assert_eq!(v160, MAINNET_160, "the fixture is mainnet's published 1.6.0");
    Ok(v160)
}

/// The factory approves `h` (flagged signed: `get_approved_code_hashes` = [h]); no timelock in the sandbox.
async fn approve(env: &Env, h: &str) -> anyhow::Result<()> {
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": h, "signed_code": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)
}

async fn auto_on(u: &User) -> anyhow::Result<()> {
    ok(u.owner
        .call(&u.account, "owner_set_auto_upgrade")
        .args_json(json!({"enabled": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)
}

/// A permissionless call by a stranger, with the executor's apply gas (AUTO_DOOR_TGAS).
async fn poke(env: &Env, u: &User, m: &str) -> anyhow::Result<ExecutionFinalResult> {
    Ok(env
        .root
        .call(&u.account, m)
        .args_json(json!({}))
        .gas(Gas::from_tgas(AUTO_DOOR_TGAS))
        .transact()
        .await?)
}

fn logs_have(r: &ExecutionFinalResult, needle: &str) -> bool {
    r.logs().iter().any(|l| l.contains(needle))
}

/// The factory approves `earlier`, a published earlier release, again; the schedule and the permissionless apply run.
/// Prints what they did and the apply's gas per receipt on the account, then asserts the refusal: nothing scheduled,
/// nothing installed (the account still runs `version`), `auto_upgrade_refused{code_hash, reason: earlier_release}`
/// from both.
async fn refuses_on_auto(
    env: &Env,
    u: &User,
    earlier: &str,
    version: &str,
    kind: &str,
) -> anyhow::Result<()> {
    approve(env, earlier).await?;
    let s = okr(poke(env, u, "schedule_auto_upgrade").await?)?;
    let pending = auto(env, u).await?["pending"].clone();
    let r = poke(env, u, "apply_auto_upgrade").await?;
    let gas: Vec<f64> =
        gas_by_receipt(&r).into_iter().filter(|(w, _)| w == u.account.as_str()).map(|x| x.1).collect();
    let after = env.config(&u.account).await?["version"].clone();
    println!(
        "C70-66 {kind}: schedule logs {:?}; pending after it {pending}; apply receipts on the account {gas:?} TGas; \
         failures {:?}; logs {:?}; version after {after}",
        s.logs(),
        r.receipt_failures(),
        r.logs()
    );
    assert_eq!(
        after, version,
        "C70-66 {kind}: apply_auto_upgrade installed {after} (the published {earlier})"
    );
    let r = okr(r)?;
    assert_ne!(env.global_hash(&u.account).await?.as_deref(), Some(earlier));
    let want = format!("{{\"code_hash\":\"{earlier}\",\"reason\":\"earlier_release\"}}");
    assert!(logs_have(&s, &want), "{kind}: the schedule names the refusal: {:?}", s.logs());
    assert!(logs_have(&r, &want), "{kind}: the apply names the refusal: {:?}", r.logs());
    assert!(!logs_have(&r, "auto_upgrade_started"));
    assert_eq!(pending, Value::Null, "{kind}: an earlier release is never pending");
    assert_eq!(auto(env, u).await?["pending"], Value::Null);
    Ok(())
}

/// C70-66 (ii) an account created at 1.7.0 (it never ran 1.6.0): the factory re-approves 1.6.0, then 1.5.0, and the
/// guarded auto doors refuse each (`earlier_release`); a later approved release still installs through the same door
/// (the refused hash is never pending and blocks nothing), and that later code refuses them too. RED on
/// contracts/v170-final bd70765ce (NT_ACCOUNT_WASM): the apply installs 1.6.0.
#[tokio::test]
async fn c70_66_fresh_170_account_refuses_160_on_auto() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("fresh", 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    auto_on(&u).await?;
    let v160 = publish_160(&env).await?;
    refuses_on_auto(&env, &u, &v160, "1.7.0", "created at 1.7.0, target 1.6.0").await?;
    let v150 = env.deploy_global(out("trading_account_v1_5_0")).await?;
    assert_eq!(v150, MAINNET_150, "the fixture is mainnet's published 1.5.0");
    refuses_on_auto(&env, &u, &v150, "1.7.0", "created at 1.7.0, target 1.5.0").await?;
    let next = env.deploy_global(out("trading_account_upgrade_test")).await?;
    approve(&env, &next).await?;
    let r = okr(poke(&env, &u, "apply_auto_upgrade").await?)?;
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "{:?}", r.logs());
    assert_eq!(env.config(&u.account).await?["version"], "upgrade-test");
    refuses_on_auto(&env, &u, &v160, "upgrade-test", "on later code, target 1.6.0").await?;
    Ok(())
}

/// C70-66 (i) accounts that hopped 1.6.0 -> 1.7.0 through 1.6.0's predecessor door, in both shapes that hop leaves:
/// `launch`, an auto-upgrade account whose 1.7.0 apply reinstalled 1.7.0 once the factory approved it (launch day:
/// `ch` = 1.7.0), and `stale`, whose `ch` still names 1.6.0 (1.6.0's door records nothing, A-15 residual). The
/// factory then re-approves 1.6.0: both refuse it (`earlier_release`). RED on contracts/v170-final bd70765ce
/// (NT_ACCOUNT_WASM): the `launch` account installs 1.6.0 (the `stale` one says `nothing_new`, by its stale record only).
#[tokio::test]
async fn c70_66_hopped_accounts_refuse_160_on_auto() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let v160 = code_hash(&out("trading_account_v1_6_0"));
    assert_eq!(v160, MAINNET_160);
    let this_build =
        std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"));
    let v170 = env.deploy_global(this_build.unwrap_or_else(|| out("trading_account"))).await?;
    let mut users = vec![];
    for name in ["launch", "stale"] {
        let u = env.user(name, 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
        assert_eq!(env.config(&u.account).await?["version"], "1.6.0");
        auto_on(&u).await?;
        ok(owner_upgrade(&u, &v170).await?)?;
        assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
        assert_eq!(auto(&env, &u).await?["installed"], MAINNET_160, "1.6.0's door records nothing");
        users.push(u);
    }
    // launch day: the factory approves 1.7.0; the apply reinstalls it on the account whose `ch` is stale
    approve(&env, &v170).await?;
    let r = okr(poke(&env, &users[0], "apply_auto_upgrade").await?)?;
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "{:?}", r.logs());
    assert_eq!(auto(&env, &users[0]).await?["installed"], v170.as_str());
    refuses_on_auto(&env, &users[0], &v160, "1.7.0", "hopped, ch = 1.7.0").await?;
    refuses_on_auto(&env, &users[1], &v160, "1.7.0", "hopped, ch = 1.6.0").await?;
    Ok(())
}

/// C70-66, coverage: every older release we hold the bytes of, on an account that hopped from mainnet's 1.6.0.
/// `owner_upgrade`, which the release list doesn't bind: the old-code guard reverts the whole batch, the account's state
/// byte for byte as before. The auto doors, the factory approving each in turn: a release on the list is refused by
/// name, any other runs the batch and the guard reverts it. After all of them the account still trades on 1.7.0 and a
/// later release installs. Prints the outcome per hash. NT_OLD_WASM_DIR adds code fetched by hash.
#[tokio::test]
async fn c70_66_no_door_installs_an_older_release() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let u = env.user("old", 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let v170 = env.deploy_global(out("trading_account")).await?;
    ok(owner_upgrade(&u, &v170).await?)?;
    auto_on(&u).await?;
    for (name, code) in older_releases() {
        let h = env.deploy_global(code).await?;
        let before = env.worker.view_state(&u.account).await?;
        let r = owner_upgrade(&u, &h).await?;
        println!("C70-66 owner_upgrade, {name} {h}: failures {:?}", r.receipt_failures());
        assert!(
            format!("{:?}", r.receipt_failures()).contains("MethodNotFound"),
            "{name}: the guard is what reverts"
        );
        assert_eq!(env.config(&u.account).await?["version"], "1.7.0", "{name}");
        assert_eq!(env.global_hash(&u.account).await?.as_deref(), Some(v170.as_str()), "{name}");
        assert_eq!(env.worker.view_state(&u.account).await?, before, "{name}: state untouched");

        approve(&env, &h).await?;
        ok(poke(&env, &u, "schedule_auto_upgrade").await?)?;
        let r = poke(&env, &u, "apply_auto_upgrade").await?;
        println!(
            "C70-66 auto apply, {name} {h}: failures {:?}; logs {:?}; pending after {}",
            r.receipt_failures(),
            r.logs(),
            auto(&env, &u).await?["pending"]
        );
        assert!(
            logs_have(&r, "earlier_release")
                || format!("{:?}", r.receipt_failures()).contains("MethodNotFound"),
            "{name}: refused by name or reverted by the guard"
        );
        assert_eq!(env.config(&u.account).await?["version"], "1.7.0", "{name}");
        assert_eq!(env.global_hash(&u.account).await?.as_deref(), Some(v170.as_str()), "{name}");
        // a reverted batch holds the next apply for APPLY_TTL_BLOCKS, no longer
        env.worker.fast_forward(51).await?;
    }
    let exp = env.now_ns().await? + 30 * 24 * 3_600_000_000_000;
    ok(u.device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": "1000", "min_out": "1",
            "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let next = env.deploy_global(out("trading_account_upgrade_test")).await?;
    approve(&env, &next).await?;
    let r = okr(poke(&env, &u, "apply_auto_upgrade").await?)?;
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "{:?}", r.logs());
    assert_eq!(env.config(&u.account).await?["version"], "upgrade-test");
    assert_eq!(auto(&env, &u).await?["pending"], Value::Null, "the older hash left nothing pending");
    Ok(())
}

// ------------------------------------------------------------------ WP7: migrate 160 -> 170 (U4, U5)
//
// docs/contracts/1.7.0-inventory.md §3 "migrate 160 → 170" and "What can't change"; plan WP7. Every row starts on
// mainnet's published 1.6.0 account code (the fixture, MAINNET_160) and hops to this build, or to NT_ACCOUNT_WASM (a
// red run on another build of it).
//
//   cargo test --test v170_upgrade wp7_ -- --nocapture

/// The hop's target: this build, or NT_ACCOUNT_WASM.
fn target_wasm() -> Vec<u8> {
    std::env::var("NT_ACCOUNT_WASM")
        .ok()
        .map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"))
        .unwrap_or_else(|| out("trading_account"))
}

const MIN_NS: u64 = 60_000_000_000;
/// chain/store.rs CONT_BASE: continuation ids.
const CONT_BASE: u64 = 1 << 63;
const SOL: &str = "nep141:sol-5ce3bf3a31af18be40ba30f721101b4341690186.omft.near";
const SOL_RCPT: &str = "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM";
const MANAGER: &str = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
static NONCE: AtomicU64 = AtomicU64::new(1);

/// A 1.6.0 account (the factory, on the published global code) whose owner is an ed25519 implicit account: owner kind
/// Ed25519, so it holds auth keys and signs (owner_auth::OwnerKind::is_signer), and its wallet key calls the
/// `owner_*` doors.
async fn signer_user(
    env: &Env,
    label: &str,
    fund: u128,
    caps: (u128, u128),
) -> anyhow::Result<(User, Signer)> {
    let s = Signer::ed25519(label);
    let Signer::Ed25519(k) = &s else { unreachable!() };
    let sk: SecretKey = format!("ed25519:{}", bs58::encode(k.to_keypair_bytes()).into_string()).parse()?;
    let id: AccountId = s.owner_id().parse()?;
    ok(env.root.transfer_near(&id, NearToken::from_yoctonear(fund + 20 * NEAR)).await?)?;
    let owner = Account::from_secret_key(id, sk, &env.worker);
    let device_sk = SecretKey::from_random(KeyType::ED25519);
    let r = owner
        .call(env.factory.id(), "create_account")
        .args_json(json!({"device_public_key": device_sk.public_key(), "caps": caps_json(caps)}))
        .deposit(NearToken::from_yoctonear(fund))
        .gas(CREATE_GAS)
        .transact()
        .await?;
    env.created(r)?;
    let account = env.account_for(owner.id()).await?;
    let device = Account::from_secret_key(account.clone(), device_sk.clone(), &env.worker);
    Ok((User { owner, account, device, device_sk }, s))
}

/// `ops` signed by the owner's implicit key (raw_ed25519), a fresh nonce, a 10 minute deadline.
async fn sign(env: &Env, s: &Signer, acc: &AccountId, ops: Value) -> anyhow::Result<MultiPayload> {
    let a: Value = env.worker.view(acc, "get_owner_auth").await?.json()?;
    let h = a["salt"].as_str().unwrap().to_string();
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap());
    let dl = (env.now_ns().await? + 10 * MIN_NS) / 1_000_000 * 1_000_000;
    let mut rnd = [0u8; 15];
    rnd[..8].copy_from_slice(&NONCE.fetch_add(1, Ordering::SeqCst).to_le_bytes());
    Ok(s.sign_ops(
        Standard::RawEd25519,
        &BodySpec {
            signer_id: s.owner_id(),
            verifying_contract: acc.to_string(),
            deadline_ns: dl,
            nonce: owner_auth::versioned_nonce(salt, dl, rnd),
            items_json: ops.to_string(),
        },
    ))
}

/// The signed door's relay at the engine's gas for an upgrade (SIGNED_DOOR_TGAS, inventory §3 door 2).
async fn relay(env: &Env, acc: &AccountId, mp: &MultiPayload) -> anyhow::Result<ExecutionFinalResult> {
    relay_at(env, acc, mp, SIGNED_DOOR_TGAS).await
}

async fn relay_at(
    env: &Env,
    acc: &AccountId,
    mp: &MultiPayload,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(env
        .root
        .call(acc, "owner_signed")
        .args_json(json!({"signed": mp}))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn owner_call(u: &User, m: &str, args: Value) -> anyhow::Result<ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, m)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)
}

fn dest(label: &str) -> Value {
    json!({"label": label, "asset": SOL, "recipient": SOL_RCPT, "recipient_type": "INTENTS"})
}

async fn place(u: &User, args: Value) -> anyhow::Result<()> {
    ok(u.device.call(&u.account, "place_order").args_json(args).gas(Gas::from_tgas(30)).transact().await?)
}

/// Raw records onto `acc`, its storage_usage raised by what they take (a state patch writes no usage).
async fn plant(env: &Env, acc: &AccountId, kv: Vec<(Vec<u8>, Vec<u8>)>) -> anyhow::Result<()> {
    let extra: u64 = kv.iter().map(|(k, v)| (k.len() + v.len() + 40) as u64).sum();
    env.worker
        .patch(acc)
        .account_from_current(move |a| {
            let used = a.storage_usage;
            let mut p = AccountDetailsPatch::from(a);
            p.storage_usage = Some(used + extra);
            p
        })
        .transact()
        .await?;
    for c in kv.chunks(200) {
        env.worker.patch(acc).states(c.iter().map(|(k, v)| (k.as_slice(), v.as_slice()))).transact().await?;
    }
    Ok(())
}

/// Liquid NEAR (balance above the storage stake, as `liquid_balance` reads it) set to `liquid`.
async fn set_liquid(env: &Env, id: &AccountId, liquid: u128) -> anyhow::Result<()> {
    env.worker
        .patch(id)
        .account_from_current(move |a| {
            let used = a.storage_usage as u128;
            let mut p = AccountDetailsPatch::from(a);
            p.balance = Some(NearToken::from_yoctonear(used * 10u128.pow(19) + liquid));
            p
        })
        .transact()
        .await?;
    Ok(())
}

// the 1.6.0 = 1.7.0 Route layout (chain/store.rs at cca18512 and now; tests/v170_routes.rs RouteB)
#[derive(borsh::BorshSerialize, borsh::BorshDeserialize)]
struct ContB {
    token_out: String,
    dexes: Vec<String>,
    min_final: u128,
}

#[derive(borsh::BorshSerialize, borsh::BorshDeserialize)]
struct RouteB {
    kind: u8,
    q: String,
    origin: String,
    deposit_address: String,
    funded: u128,
    quote_amount: u128,
    q_min: u128,
    q_quoted: u128,
    slippage_bps: u16,
    fee_escrow: u128,
    cont: Option<ContB>,
    cont_deadline_ns: u64,
    quote_deadline_ns: u64,
    credited: u128,
    spent: u128,
    state: u8,
    cont_id: u64,
    pending: bool,
    pending_height: u64,
}

// intents.rs Dests / Dest (the same layout in 1.6.0 and now)
#[derive(borsh::BorshSerialize, borsh::BorshDeserialize)]
struct DestB {
    label: String,
    asset: String,
    recipient: String,
    recipient_type: String,
    active_at_ns: u64,
}

#[derive(borsh::BorshSerialize, borsh::BorshDeserialize)]
struct DestsB {
    next_id: u32,
    list: Vec<(u32, DestB)>,
}

/// One receipt of a transaction: its function calls, block height, burnt TGas, the TGas its function calls were given
/// (static + their weight's share of the unused gas; 0 for the transaction's own receipt when `receipts` omits it) and
/// whether it succeeded (from EXPERIMENTAL_tx_status). The transaction's own receipt is first.
struct Rcpt {
    methods: Vec<String>,
    height: u64,
    tgas: f64,
    prepaid: f64,
    ok: bool,
}

async fn receipts(env: &Env, r: &ExecutionFinalResult, signer: &AccountId) -> anyhow::Result<Vec<Rcpt>> {
    let rpc = integration_tests::v1::Rpc(env.worker.rpc_addr());
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), signer).await?;
    let first =
        st["transaction_outcome"]["outcome"]["receipt_ids"][0].as_str().unwrap_or_default().to_string();
    let mut methods: HashMap<String, Vec<String>> = HashMap::new();
    let mut prepaid: HashMap<String, f64> = HashMap::new();
    for x in st["receipts"].as_array().unwrap() {
        let acts = x["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default();
        let m =
            acts.iter().filter_map(|a| a["FunctionCall"]["method_name"].as_str().map(String::from)).collect();
        let g: f64 = acts
            .iter()
            .filter_map(|a| {
                let g = &a["FunctionCall"]["gas"];
                g.as_u64().or_else(|| g.as_str().and_then(|s| s.parse().ok()))
            })
            .map(|g| g as f64 / 1e12)
            .sum();
        let id = x["receipt_id"].as_str().unwrap().to_string();
        prepaid.insert(id.clone(), g);
        methods.insert(id, m);
    }
    let mut out = vec![];
    for o in st["receipts_outcome"].as_array().unwrap() {
        let id = o["id"].as_str().unwrap().to_string();
        let b = rpc
            .call("block", json!({"block_id": o["block_hash"]}))
            .await?
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let m = methods.remove(&id).unwrap_or_default();
        out.push(Rcpt {
            // (the transaction's own receipt may be missing from `receipts`)
            methods: if id == first && m.is_empty() { vec!["<tx>".into()] } else { m },
            height: b["header"]["height"].as_u64().unwrap(),
            tgas: o["outcome"]["gas_burnt"].as_u64().unwrap() as f64 / 1e12,
            prepaid: prepaid.remove(&id).unwrap_or(0.0),
            ok: o["outcome"]["status"].get("Failure").is_none(),
        });
    }
    Ok(out)
}

/// The upgrade batch's receipt (UseGlobalContract + migrate [+ on_code_installed]): (burnt, given) TGas.
async fn batch_tgas(env: &Env, r: &ExecutionFinalResult, signer: &AccountId) -> anyhow::Result<(f64, f64)> {
    let rs = receipts(env, r, signer).await?;
    rs.iter()
        .find(|x| x.methods.iter().any(|m| m == "migrate"))
        .map(|x| (x.tgas, x.prepaid))
        .ok_or_else(|| anyhow::anyhow!("no migrate receipt"))
}

/// What the 1.6.0 views with arguments are asked about.
struct Probe {
    orders: Vec<u64>,
    routes: Vec<String>,
    qs: Vec<String>,
    deposits: Vec<String>,
    seen: Vec<String>,
    check: MultiPayload,
}

/// Every view mainnet's 1.6.0 exports (each `pub fn ..(&self` of contracts/trading-account/src at cca18512, its
/// source): 23 methods, those with arguments once per `p` entry. Keyed `method` or `method(arg)`.
async fn views_160(env: &Env, acc: &AccountId, p: &Probe) -> anyhow::Result<BTreeMap<String, Value>> {
    let mut calls: Vec<(String, &str, Value)> = [
        "get_init_registration",
        "get_pending_caps",
        "get_intents_reserved",
        "get_withdraw_destinations",
        "get_oneclick_config",
        "get_withdraw_day",
        "get_config",
        "get_day",
        "get_relayer_week",
        "get_orders",
        "get_automation_key",
        "get_relayer_keys",
        "get_auto_upgrade",
        "get_owner_auth",
        "get_routes",
    ]
    .iter()
    .map(|m| (m.to_string(), *m, json!({})))
    .collect();
    for id in &p.orders {
        for m in ["get_order", "get_order_via", "get_order_max_out"] {
            calls.push((format!("{m}({id})"), m, json!({"order_id": id.to_string()})));
        }
    }
    for id in &p.routes {
        calls.push((format!("get_route({id})"), "get_route", json!({"id": id})));
    }
    for q in &p.qs {
        calls.push((format!("get_q_lock({q})"), "get_q_lock", json!({"q": q})));
    }
    for d in &p.deposits {
        calls.push((
            format!("is_deposit_address_used({d})"),
            "is_deposit_address_used",
            json!({"deposit_address": d}),
        ));
    }
    for s in &p.seen {
        calls.push((format!("is_order_seen({s})"), "is_order_seen", json!({"id": s})));
    }
    calls.push(("owner_signed_check".into(), "owner_signed_check", json!({"signed": p.check})));
    let mut out = BTreeMap::new();
    for (k, m, a) in calls {
        let v: Value =
            env.worker.view(acc, m).args_json(a).await.map_err(|e| anyhow::anyhow!("{k}: {e}"))?.json()?;
        out.insert(k, v);
    }
    Ok(out)
}

/// Every place `b` differs from `a`: "<view>.<path> changed|added|removed", array indices folded to `[]`.
fn diffs(a: &BTreeMap<String, Value>, b: &BTreeMap<String, Value>) -> BTreeSet<String> {
    fn walk(p: String, a: &Value, b: &Value, out: &mut BTreeSet<String>) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                for k in x.keys().chain(y.keys()).collect::<BTreeSet<_>>() {
                    match (x.get(k), y.get(k)) {
                        (Some(v), Some(w)) => walk(format!("{p}.{k}"), v, w, out),
                        (Some(_), None) => {
                            out.insert(format!("{p}.{k} removed"));
                        }
                        (None, _) => {
                            out.insert(format!("{p}.{k} added"));
                        }
                    }
                }
            }
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
                for (v, w) in x.iter().zip(y) {
                    walk(format!("{p}[]"), v, w, out);
                }
            }
            _ if a != b => {
                out.insert(format!("{p} changed"));
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    for (k, v) in a {
        walk(k.clone(), v, &b[k], &mut out);
    }
    out
}

/// A 1.6.0 account at the ceilings of inventory §3, ready to hop.
struct Ceiling {
    env: Env,
    u: User,
    s: Signer,
    v170: String,
    ak: String,
    probe: Probe,
}

/// Inventory §3's state, on the published 1.6.0 code, through 1.6.0's own calls where they reach it and its own record
/// layouts where 1.6.0 needs hundreds of calls (each planted layout is the one 1.6.0 writes):
/// - 64 orders: 1.6.0's MAX_OPEN_ORDERS (lib.rs:59 at cca18512): 3 placed (a plain buy with `max_out`, a Chain buy with
///   its `via`, a sell), 61 copies of the first;
/// - routes: 16 Funded intents buys with a continuation and a fee in escrow (1.6.0's MAX_OPEN_ROUTES, chain/store.rs:8),
///   32 Held (MAX_HELD_LISTED, store.rs:154), `expired` expired and unswept (UNR-C-15, as tests/v170_routes.rs);
/// - locks: a live Q lock and one past its height; the escrow total of the Funded routes;
/// - owner: signatures on, 4 auth keys (owner_auth::MAX_AUTH_KEYS), an automation key, a 1Click config (3 keys,
///   MAX_ONECLICK_KEYS), a relayer allowance, 16 destinations (MAX_DESTS) of which the last is pending, a pending cap
///   raise, auto-upgrade on with this build pending, a trade's seen id and day spend;
/// - `ag`: a gas-key record naming the automation key (as a 1.7.0 round trip would leave; `migrate` must drop it).
///
/// `liquid`: liquid NEAR set last (None: as funded). `expired`: 1,000 lists 1,048 routes, past migrate's bound (it reads
/// none); 80 lists exactly chain::MIGRATE_ROUTE_READS 128, the most it reads.
async fn ceiling(label: &str, liquid: Option<u128>, expired: u64) -> anyhow::Result<Ceiling> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    assert_eq!(code_hash(&out("trading_account_v1_6_0")), MAINNET_160);
    let v170 = env.deploy_global(target_wasm()).await?;
    let (u, s) = signer_user(&env, label, 10 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let acc = u.account.clone();
    assert_eq!(env.global_hash(&acc).await?.as_deref(), Some(MAINNET_160));
    assert_eq!(env.config(&acc).await?["version"], "1.6.0");
    ok(owner_call(&u, "owner_set_signed_enabled", json!({"enabled": true})).await?)?;
    let auth = [
        Signer::p256(&format!("{label}-a")),
        Signer::secp256k1(&format!("{label}-b")),
        Signer::ed25519(&format!("{label}-c")),
        Signer::p256(&format!("{label}-d")),
    ];
    for k in auth.iter() {
        let mp =
            sign(&env, &s, &acc, json!([{"op": "add_auth_key", "public_key": k.public_key().to_string()}]))
                .await?;
        ok(relay(&env, &acc, &mp).await?)?;
    }
    ok(env.exec(&u.device, &acc, env.buy_ops(NEAR / 2, 1, true), "buy", NEAR).await?)?;
    let exp = env.now_ns().await? + 30 * 24 * 3_600_000_000_000;
    let order = |tin: &AccountId, tout: &AccountId, dexes: Value| {
        json!({"token_in": tin, "token_out": tout, "amount_in": "1000", "min_out": "1",
            "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(), "dexes": dexes})
    };
    let mut o1 = order(env.wrap.id(), env.meme.id(), json!([env.rhea.id()]));
    o1["max_out"] = json!("5000");
    place(&u, o1).await?;
    let mut o2 = order(env.wrap.id(), env.meme.id(), json!([env.rhea.id(), env.dcl.id()]));
    o2["via"] = json!({"q": "qa.near", "leg1_dex": env.rhea.id(), "leg2_dex": env.dcl.id(), "min_mid": "1", "max_mid": "1000"});
    place(&u, o2).await?;
    place(&u, order(env.meme.id(), env.wrap.id(), json!([env.rhea.id()]))).await?;
    let ak = SecretKey::from_random(KeyType::ED25519).public_key().to_string();
    ok(owner_call(&u, "owner_set_automation_key", json!({"public_key": ak, "allowance": NEAR.to_string()}))
        .await?)?;
    let k2 = SecretKey::from_random(KeyType::ED25519).public_key().to_string();
    let k3 = SecretKey::from_random(KeyType::ED25519).public_key().to_string();
    ok(owner_call(
        &u,
        "owner_set_oneclick_config",
        json!({"keys": [MANAGER, k2, k3], "max_slippage_bps": 300}),
    )
    .await?)?;
    ok(owner_call(&u, "owner_set_relayer_allowance", json!({"weekly_yocto": (3 * NEAR).to_string()}))
        .await?)?;
    for i in 0..15 {
        ok(owner_call(&u, "owner_add_withdraw_destination", dest(&format!("d{i}"))).await?)?;
    }
    // 1.6.0's 1 h destination delay (intents.rs DEST_DELAY_NS) has run out for these 15 (the sandbox's blocks don't
    // move its clock an hour: their `active_at_ns` is set in the past, the record otherwise as 1.6.0 wrote it)
    let st = env.worker.view_state(&acc).await?;
    let mut d: DestsB = borsh::from_slice(st.get(b"wds".as_slice()).expect("wds"))?;
    let past = env.now_ns().await? - 1;
    for (_, x) in d.list.iter_mut() {
        x.active_at_ns = past;
    }
    env.worker.patch_state(&acc, b"wds", &borsh::to_vec(&d)?).await?;
    let ds: Vec<Value> = env.worker.view(&acc, "get_withdraw_destinations").await?.json()?;
    assert!(ds.iter().all(|d| d["active"] == true), "15 active destinations: {ds:?}");
    ok(owner_call(&u, "owner_set_auto_upgrade", json!({"enabled": true})).await?)?;
    approve(&env, &v170).await?;
    let r = okr(poke(&env, &u, "schedule_auto_upgrade").await?)?;
    assert!(logs_have(&r, "auto_upgrade_scheduled"), "{:?}", r.logs());
    ok(owner_call(&u, "owner_set_caps", json!({"caps": caps_json((4 * NEAR, 10 * NEAR))})).await?)?;
    ok(owner_call(&u, "owner_add_withdraw_destination", dest("d15")).await?)?;

    // the records 1.6.0 needs hundreds of calls for (view_state reads the account while it is under 50 KB)
    let st = env.worker.view_state(&acc).await?;
    let okey = |id: u64| [b"o".as_slice(), &id.to_le_bytes()].concat();
    let rec = st.get(okey(1).as_slice()).expect("order 1").clone();
    let mut oi: Vec<(u64, u64)> = borsh::from_slice(st.get(b"oi".as_slice()).expect("oi"))?;
    assert_eq!(oi.len(), 3);
    let mut kv: Vec<(Vec<u8>, Vec<u8>)> = vec![];
    for id in 4..=64u64 {
        kv.push((okey(id), rec.clone()));
        oi.push((id, exp));
    }
    kv.push((b"oi".to_vec(), borsh::to_vec(&oi)?));
    kv.push((b"on".to_vec(), 65u64.to_le_bytes().to_vec()));
    let ak_pk: near_sdk::PublicKey = ak.parse()?;
    kv.push((b"ag".to_vec(), near_sdk::borsh::to_vec(&(1u8, vec![(0u8, ak_pk, 4u32)]))?));
    let now = env.now_ns().await?;
    let height = env.worker.view_block().await?.height();
    let (meme, wrap) = (env.meme.id().to_string(), env.wrap.id().to_string());
    let mut idx: Vec<String> = vec![];
    let fee = NEAR / 1_000;
    let mut deposits = vec![];
    let mut route = |id: String, r: RouteB, kv: &mut Vec<(Vec<u8>, Vec<u8>)>| {
        if r.cont_id != 0 {
            kv.push(([b"rk".as_slice(), &r.cont_id.to_le_bytes()].concat(), borsh::to_vec(&id).unwrap()));
        }
        kv.push(([b"rt".as_slice(), id.as_bytes()].concat(), borsh::to_vec(&r).unwrap()));
        idx.push(id);
    };
    let base = |kind: u8, q: &str, origin: &str, state: u8, dep: String| RouteB {
        kind,
        q: q.into(),
        origin: origin.into(),
        deposit_address: dep,
        funded: NEAR / 10,
        quote_amount: NEAR / 10,
        q_min: 1_000,
        q_quoted: 1_100,
        slippage_bps: 100,
        fee_escrow: 0,
        cont: None,
        cont_deadline_ns: 0,
        quote_deadline_ns: 0,
        credited: 0,
        spent: 0,
        state,
        cont_id: 0,
        pending: false,
        pending_height: 0,
    };
    for i in 0..16u64 {
        let dep = format!("{:064x}", 0xf000 + i);
        deposits.push(dep.clone());
        let mut r = base(0, &meme, &wrap, 0, dep);
        r.fee_escrow = fee;
        r.cont =
            Some(ContB { token_out: wrap.clone(), dexes: vec![env.rhea.id().to_string()], min_final: 1 });
        r.cont_deadline_ns = now + 20 * MIN_NS;
        r.quote_deadline_ns = now + 30 * MIN_NS;
        r.cont_id = CONT_BASE + i;
        route(format!("f{i:02}"), r, &mut kv);
    }
    for i in 0..32u64 {
        let q = if i % 2 == 0 { "qa.near" } else { "qb.near" };
        let mut r = base(2, q, &wrap, 3, String::new());
        r.credited = 1_000;
        route(format!("h{i:02}"), r, &mut kv);
    }
    for i in 0..expired {
        let mut r = base(1, &meme, &meme, 0, "cd".repeat(32));
        r.cont_deadline_ns = now - 3 * 24 * 3_600_000_000_000;
        r.quote_deadline_ns = r.cont_deadline_ns;
        r.cont_id = CONT_BASE + 1_000_000 + i;
        route(format!("x{i:04}"), r, &mut kv);
    }
    kv.push((b"ri".to_vec(), borsh::to_vec(&idx)?));
    kv.push((b"rn".to_vec(), (CONT_BASE + 16).to_le_bytes().to_vec()));
    kv.push((b"fe".to_vec(), borsh::to_vec(&(16 * fee))?));
    kv.push((
        [b"lk".as_slice(), b"qa.near"].concat(),
        borsh::to_vec(&("h00".to_string(), height + 100_000))?,
    ));
    kv.push(([b"lk".as_slice(), b"qb.near"].concat(), borsh::to_vec(&("h01".to_string(), height - 10))?));
    plant(&env, &acc, kv).await?;
    if let Some(l) = liquid {
        set_liquid(&env, &acc, l).await?;
    }
    // past the setup buy's settle window (1.6.0 SETTLE_WINDOW_BLOCKS 100, upgrade::mark_in_flight): the doors refuse
    // E_IN_FLIGHT inside it, whatever the state
    env.worker.fast_forward(101).await?;
    let check =
        sign(&env, &s, &acc, json!([{"op": "set_relayer_allowance", "weekly_yocto": NEAR.to_string()}]))
            .await?;
    let probe = Probe {
        orders: vec![1, 2, 3, 64, 999],
        routes: vec!["f00".into(), "h00".into(), "x0000".into(), "none".into()],
        qs: vec!["qa.near".into(), "qb.near".into(), meme],
        deposits: vec![deposits[0].clone(), "00".repeat(32)],
        seen: vec!["buy".into(), "none".into()],
        check,
    };
    Ok(Ceiling { env, u, s, v170, ak, probe })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Door {
    /// 1.6.0's predecessor door, `owner_upgrade` at the terminal's OWNER_DOOR_TGAS
    Owner,
    /// 1.6.0's signed door, `owner_signed{upgrade}` relayed at the engine's SIGNED_DOOR_TGAS (the factory approves this
    /// build)
    Signed,
    /// 1.6.0's permissionless auto-apply at the executor's AUTO_DOOR_TGAS, its pending entry past its 72 h eta
    Auto,
}

impl Door {
    /// the gas our caller of this door attaches (where it is set: OWNER_DOOR_TGAS, SIGNED_DOOR_TGAS, AUTO_DOOR_TGAS)
    fn tgas(self) -> u64 {
        match self {
            Door::Owner => OWNER_DOOR_TGAS,
            Door::Signed => SIGNED_DOOR_TGAS,
            Door::Auto => AUTO_DOOR_TGAS,
        }
    }
}

/// Runs `door`; the result and the transaction's signer.
async fn hop(c: &Ceiling, door: Door) -> anyhow::Result<(ExecutionFinalResult, AccountId)> {
    let (env, u) = (&c.env, &c.u);
    Ok(match door {
        Door::Owner => (owner_upgrade(u, &c.v170).await?, u.owner.id().clone()),
        Door::Signed => {
            let mp = sign(env, &c.s, &u.account, json!([{"op": "upgrade", "code_hash": c.v170}])).await?;
            (relay(env, &u.account, &mp).await?, env.root.id().clone())
        }
        Door::Auto => {
            // 1.6.0 installs a pending hash only after its 72 h eta (upgrade.rs:296 at cca18512): the eta is moved
            // into the past, the rest of `au` as 1.6.0's schedule wrote it
            let h: [u8; 32] = bs58::decode(&c.v170).into_vec()?.try_into().unwrap();
            let au = borsh::to_vec(&(true, Some((h, 1u64)), Vec::<[u8; 32]>::new()))?;
            env.worker.patch_state(&u.account, b"au", &au).await?;
            (poke(env, u, "apply_auto_upgrade").await?, env.root.id().clone())
        }
    })
}

/// The view differences a hop through `door` makes, each with its rule; every other 1.6.0 view is identical.
fn allowed(door: Door) -> BTreeSet<String> {
    let mut v = vec![
        // the version field
        "get_config.version changed",
        "get_auto_upgrade.state_version changed",
        // C70-22 T4 (inventory :420, "a cap raise applies at once"; lib.rs migrate): the pending raise bound to the
        // caps in force applies; the withdraw window's yocto cap follows the daily cap (no withdraw cap set)
        "get_config.caps.daily_cap_yocto changed",
        "get_config.caps.max_trade_yocto changed",
        "get_withdraw_day.cap_yocto changed",
        // inventory :438 (C70-22 m3): get_pending_caps stays, always none
        "get_pending_caps changed",
        // D2.4 (docs/contracts/ta-170-time-rules.md:199): a pending destination becomes active at once
        "get_withdraw_destinations[].active changed",
        "get_withdraw_destinations[].active_at_ns changed",
        // WP4 (upgrade.rs AutoUpgradeView.delay_ns): always 0, 1.6.0 showed its 72 h
        "get_auto_upgrade.delay_ns changed",
        // D1.13 (time-rules :176): older code's pending auto-upgrade is dropped; on the auto door the hash this batch
        // installs is confirmed by on_code_installed instead: either way none is pending after
        "get_auto_upgrade.pending changed",
        // C70-28 / X70-26 (inventory :1124): the additive order row: `revision` (0 for a 1.6.0 order), and get_order
        // returns get_orders' row (`id`, a Chain order's `via`), the order's own fields where they were
        "get_orders[].revision added",
        "get_order(*).id added",
        "get_order(*).revision added",
        "get_order(*).via added",
        // C70-15 (inventory :351, owner.rs summary): the signed summary names each op's values, so the probe's
        // "set_relayer_allowance" reads "set_relayer_allowance weekly_yocto <n>" on 1.7.0
        "owner_signed_check.ops[] changed",
        // owner.rs:503 SignedCheck.accept: the carried consent next to the ops (null here, none carried)
        "owner_signed_check.accept added",
    ];
    if door != Door::Owner {
        // A-15: the guarded doors record the installed hash (`ch`); 1.6.0's predecessor door records nothing
        v.push("get_auto_upgrade.installed changed");
    }
    if door == Door::Signed {
        // the door's own signed payload uses a nonce
        v.push("get_owner_auth.nonces_live changed");
    }
    v.into_iter().map(String::from).collect()
}

/// Folds a view key's argument (`get_order(2)` -> `get_order(*)`).
fn fold(d: BTreeSet<String>) -> BTreeSet<String> {
    d.into_iter()
        .map(|x| match (x.find('('), x.find(')')) {
            (Some(a), Some(b)) if a < b => format!("{}(*){}", &x[..a], &x[b + 1..]),
            _ => x,
        })
        .collect()
}

/// Row 1 / 2: the ceiling account (`expired` + 48 routes listed) hops through `door` at the gas our caller attaches
/// (`Door::tgas`, the bar); prints the batch's margin (the TGas it was given less what it burnt: 1.6.0's doors give
/// migrate all their unused gas by weight, upgrade.rs:170-186 / lib.rs:2241-2249 at cca18512) and the transaction's
/// burn. The batch writes `sv` = 170, sweeps nothing, drops `ag`, writes no key action, and every 1.6.0 view reads as
/// before but for `allowed(door)`.
async fn ceiling_hop(label: &str, liquid: Option<u128>, door: Door, expired: u64) -> anyhow::Result<()> {
    let c = ceiling(label, liquid, expired).await?;
    let (env, acc) = (&c.env, &c.u.account);
    let listed = 48 + expired as usize;
    let before = views_160(env, acc, &c.probe).await?;
    assert_eq!(before["get_orders"].as_array().unwrap().len(), 64);
    assert_eq!(before["get_routes"].as_array().unwrap().len(), listed);
    assert_eq!(before["get_owner_auth"]["auth_keys"].as_array().unwrap().len(), 4);
    let ds = before["get_withdraw_destinations"].as_array().unwrap();
    assert_eq!((ds.len(), ds[15]["active"].clone()), (16, json!(false)), "16 destinations, the last pending");
    assert!(before["get_pending_caps"].is_object(), "a pending cap raise");
    assert_eq!(before["get_auto_upgrade"]["pending"]["code_hash"], c.v170.as_str(), "a pending auto-upgrade");
    assert_eq!(before["get_automation_key"], c.ak.as_str());
    assert_eq!(before["get_q_lock(qa.near)"][0], "h00", "a live lock");
    assert_eq!(before["get_auto_upgrade"]["state_version"], 160);
    let keys0 = {
        let mut k: Vec<String> = env.access_keys(acc).await?.iter().map(|x| x.to_string()).collect();
        k.sort();
        k
    };
    let liquid0 = env.near_balance(acc).await?;
    let (r, signer) = hop(&c, door).await?;
    let failures = format!("{:?}", r.receipt_failures());
    let gas = batch_tgas(env, &r, &signer).await;
    let ta: Vec<f64> =
        gas_by_receipt(&r).into_iter().filter(|(w, _)| w == acc.as_str()).map(|x| x.1).collect();
    let tx_burnt: f64 = gas_by_receipt(&r).iter().map(|x| x.1).sum();
    println!(
        "WP7 {label} ({door:?}, liquid {liquid:?}, {listed} routes): the batch receipt (UseGlobalContract + migrate{}) \
         {gas:?} TGas (burnt, given); the account's receipts {ta:?}; balance before {liquid0}; failures {failures}",
        if door == Door::Owner { "" } else { " + on_code_installed" }
    );
    if let Ok((burnt, given)) = gas {
        println!(
            "GASBAR {label} | {door:?} | {listed} routes + 64 orders | attached {} | batch given {given:.2} burnt \
             {burnt:.2} margin {:.2} | receipts burnt {tx_burnt:.2} | ok {}",
            door.tgas(),
            given - burnt,
            r.is_success()
        );
    }
    ok(r)?;
    assert_eq!(env.global_hash(acc).await?.as_deref(), Some(c.v170.as_str()));
    assert_eq!(env.config(acc).await?["version"], "1.7.0");
    gas?;
    let after = views_160(env, acc, &c.probe).await?;
    assert_eq!(after["get_auto_upgrade"]["state_version"], 170, "sv = 170 written");
    assert_eq!(after["get_routes"].as_array().unwrap().len(), listed, "migrate sweeps nothing");
    let a: Value = env.worker.view(acc, "get_automation").await?.json()?;
    assert_eq!(
        a["keys"]
            .as_array()
            .unwrap()
            .iter()
            .find(|k| k["public_key"] == c.ak.as_str())
            .map(|k| k["lanes"].clone()),
        Some(Value::Null),
        "ag dropped (its record named the key with 4 lanes): {a}"
    );
    let keys1 = {
        let mut k: Vec<String> = env.access_keys(acc).await?.iter().map(|x| x.to_string()).collect();
        k.sort();
        k
    };
    assert_eq!(keys1, keys0, "the hop writes no key action");
    // the exceptions read as their rules say
    for o in after["get_orders"].as_array().unwrap() {
        assert_eq!(o["revision"], "0", "a 1.6.0 order starts at revision 0");
    }
    let (db, da) = (
        before["get_withdraw_destinations"].as_array().unwrap(),
        after["get_withdraw_destinations"].as_array().unwrap(),
    );
    assert_eq!(da[..15], db[..15], "the active destinations untouched");
    assert_eq!((da[15]["active"].clone(), da[15]["label"].clone()), (json!(true), json!("d15")));
    assert_eq!(after["get_config"]["caps"], caps_json((4 * NEAR, 10 * NEAR)), "the raise applied");
    assert_eq!(after["get_pending_caps"], Value::Null);
    assert_eq!(after["get_auto_upgrade"]["pending"], Value::Null);
    assert_eq!(after["get_auto_upgrade"]["delay_ns"], "0");
    let installed = if door == Door::Owner { MAINNET_160 } else { c.v170.as_str() };
    assert_eq!(after["get_auto_upgrade"]["installed"], installed);
    let d = fold(diffs(&before, &after));
    println!("WP7 {label}: every 1.6.0 view key compared: {:?}", before.keys().collect::<Vec<_>>());
    println!("WP7 {label}: the differences: {d:#?}");
    let ok_list = allowed(door);
    let extra: Vec<&String> = d.difference(&ok_list).collect();
    assert!(extra.is_empty(), "WP7 {label}: 1.6.0 views changed outside the allowed list: {extra:?}");
    Ok(())
}

#[tokio::test]
async fn wp7_ceiling_hop_owner_door() -> anyhow::Result<()> {
    ceiling_hop("cown", None, Door::Owner, 1_000).await
}

#[tokio::test]
async fn wp7_ceiling_hop_signed_door() -> anyhow::Result<()> {
    ceiling_hop("csig", None, Door::Signed, 1_000).await
}

#[tokio::test]
async fn wp7_ceiling_hop_auto_door() -> anyhow::Result<()> {
    ceiling_hop("caut", None, Door::Auto, 1_000).await
}

/// migrate's worst read: exactly chain::MIGRATE_ROUTE_READS (128) listed routes + 64 orders, every route read
#[tokio::test]
async fn wp7_ceiling128_hop_owner_door() -> anyhow::Result<()> {
    ceiling_hop("r128own", None, Door::Owner, 80).await
}

#[tokio::test]
async fn wp7_ceiling128_hop_signed_door() -> anyhow::Result<()> {
    ceiling_hop("r128sig", None, Door::Signed, 80).await
}

#[tokio::test]
async fn wp7_ceiling128_hop_auto_door() -> anyhow::Result<()> {
    ceiling_hop("r128aut", None, Door::Auto, 80).await
}

/// queue-contract WP5b (CTO 25 Nov 11:50Z): a 1.6.0 account holding listed routes (16 Funded intents buys, one of them
/// pending from a fire past its 300-block window, 32 Held, 4 expired unswept; `ri` interleaved, as 1.6.0 keeps no order
/// rule) hops to 1.7.0 through the owner door. Afterwards `rh` (chain/store.rs K_ROUTE_HELD, the listed Held ids) and
/// `rp` (K_ROUTE_FLIGHT, the listed Funded / Pulled routes as (id, until, pending height)) equal a scan of `ri` and the
/// route records, every one read raw, and `rp`'s live entries number the old count (in flight and not expired). Red at
/// 1798301c9: its migrate builds no `rp`.
#[tokio::test]
async fn wp5b_hop_builds_rh_and_rp_from_the_listed_routes() -> anyhow::Result<()> {
    // chain::STRAND_BLOCKS (ROUTE_PENDING_TTL_BLOCKS 300 + 24 x 400) and an hour, ns
    const STRAND_BLOCKS: u64 = 300 + 24 * 400;
    const H_NS: u64 = 3_600_000_000_000;
    let c = ceiling("rpown", None, 4).await?;
    let (env, acc) = (&c.env, &c.u.account);
    let w = &env.worker;
    let rt = |id: &str| [b"rt".as_slice(), id.as_bytes()].concat();
    let ids = |b: Option<Vec<u8>>| -> anyhow::Result<Vec<String>> {
        Ok(b.map(|b| borsh::from_slice::<Vec<String>>(&b)).transpose()?.unwrap_or_default())
    };
    let ri0 = ids(ceiling::raw_record(w, acc, b"ri").await?)?;
    assert_eq!(ri0.len(), 52, "16 Funded + 32 Held + 4 expired");
    let group = |p: char| ri0.iter().filter(|x| x.starts_with(p)).cloned().collect::<Vec<_>>();
    let (f, h, x) = (group('f'), group('h'), group('x'));
    let mut ri = vec![];
    for i in 0..32 {
        for g in [&f, &h, &x] {
            if let Some(id) = g.get(i) {
                ri.push(id.clone());
            }
        }
    }
    assert_eq!(ri.len(), 52);
    // f05 pending from a fire at this height: 1.6.0's Route layout ends with `pending` (1) and `pending_height` (8)
    let fired = w.view_block().await?.height();
    let mut r5 = ceiling::raw_record(w, acc, &rt("f05")).await?.expect("f05");
    let n = r5.len();
    r5[n - 9] = 1;
    r5[n - 8..].copy_from_slice(&fired.to_le_bytes());
    w.patch_state(acc, &rt("f05"), &r5).await?;
    w.patch_state(acc, b"ri", &borsh::to_vec(&ri)?).await?;
    // past the fire's ROUTE_PENDING_TTL_BLOCKS (300): 1.6.0's doors and 1.7.0's migrate see no continuation in flight
    // (F3 holds the hop otherwise, `wp7_f3_in_flight_reverts_the_whole_hop`); its strand bound is 9,900 blocks off
    w.fast_forward(301).await?;
    let (r, _) = hop(&c, Door::Owner).await?;
    ok(r)?;
    assert_eq!(env.config(acc).await?["version"], "1.7.0");
    // the scan: every listed route's raw record, in `ri` order
    let ri = ids(ceiling::raw_record(w, acc, b"ri").await?)?;
    let now = env.now_ns().await?;
    let height = w.view_block().await?.height();
    let (mut held, mut fl, mut count) = (vec![], vec![], 0usize);
    for id in &ri {
        let r: RouteB =
            borsh::from_slice(&ceiling::raw_record(w, acc, &rt(id)).await?.expect("a listed route"))?;
        match r.state {
            3 => held.push(id.clone()),
            0 | 1 => {
                // `Route::expires_at`: the quote deadline counts up to 168 h (IntentsBuy) or 24 h past the
                // continuation's, + ROUTE_EXPIRY_GRACE_NS 24 h
                let span = if r.kind == 0 { 168 * H_NS } else { 24 * H_NS };
                let quote = r.quote_deadline_ns.min(r.cont_deadline_ns.saturating_add(span));
                let expires = quote.max(r.cont_deadline_ns).saturating_add(24 * H_NS);
                let until = if r.state == 0 && !r.pending { expires } else { u64::MAX };
                fl.push((id.clone(), until, r.pending.then_some(r.pending_height)));
                // `Route::expired`
                let expired = if r.pending {
                    height >= r.pending_height.saturating_add(STRAND_BLOCKS)
                } else {
                    r.state == 0 && now > expires
                };
                count += usize::from(!expired);
            }
            _ => {}
        }
    }
    let rh = ids(ceiling::raw_record(w, acc, b"rh").await?)?;
    let rp: Vec<(String, u64, Option<u64>)> = ceiling::raw_record(w, acc, b"rp")
        .await?
        .map(|b| borsh::from_slice(&b))
        .transpose()?
        .unwrap_or_default();
    println!(
        "WP5b hop: ri {} listed, rh {} ids, rp {} entries, {count} in flight",
        ri.len(),
        rh.len(),
        rp.len()
    );
    assert_eq!(ri.len(), 52, "migrate sweeps nothing");
    assert_eq!(rh, held, "rh = the listed Held ids, in ri order");
    assert_eq!(rp, fl, "rp = the listed Funded / Pulled routes, in ri order");
    assert_eq!((held.len(), fl.len()), (32, 20));
    assert!(
        rp.iter().any(|(id, until, ph)| id == "f05" && *until == u64::MAX && *ph == Some(fired)),
        "the pending route: {rp:?}"
    );
    let live = rp
        .iter()
        .filter(|(_, until, ph)| match ph {
            Some(p) => height < p.saturating_add(STRAND_BLOCKS),
            None => now <= *until,
        })
        .count();
    assert_eq!(
        (live, count),
        (16, 16),
        "the 16 slots: 15 Funded and the pending one; the 4 expired take none"
    );
    Ok(())
}

/// 1.6.0's predecessor door has no gas floor (`owner_upgrade`, lib.rs:2227-2234 at cca18512) and removes `sv` in its own
/// receipt (:2238) before the batch, whose migrate gets GAS_MIGRATE 20 (lib.rs:40, :2241-2249) + the unused gas. A wallet that
/// sends it with less than our 300: at the worst read (128 routes + 64 orders), `owner_upgrade` at the lowest gas its
/// own receipt succeeds with. The batch runs out of gas and reverts, code included: the account still runs 1.6.0, and
/// every 1.6.0 view reads as before but `get_auto_upgrade.state_version` (0, `sv` removed). 1.6.0 reads `sv` nowhere
/// else (cca18512: upgrade.rs:376 `get_auto_upgrade` is the only read; written by `new` lib.rs:309, `migrate`
/// lib.rs:502, `on_code_installed` upgrade.rs:358; removed only at lib.rs:2238), so 1.6.0 runs as before: a device buy
/// goes through. Then `owner_upgrade` at OWNER_DOOR_TGAS hops and writes `sv` = 170.
#[tokio::test]
async fn wp7_owner_door_at_its_lowest_gas_reverts_then_hops() -> anyhow::Result<()> {
    let c = ceiling("rlow", None, 80).await?;
    let (env, u, acc) = (&c.env, &c.u, &c.u.account);
    let before = views_160(env, acc, &c.probe).await?;
    assert_eq!(before["get_routes"].as_array().unwrap().len(), 128);
    assert_eq!(before["get_auto_upgrade"]["state_version"], 160);
    let mut found = None;
    for g in 20..=150u64 {
        let r = owner_upgrade_at(u, &c.v170, g).await?;
        let rs = receipts(env, &r, u.owner.id()).await?;
        if !rs.first().is_some_and(|x| x.ok) {
            // only running out is a reason to try 1 TGas more (the receipt wrote nothing); anything else ends the row
            let why = format!("{:?}", r.receipt_failures());
            assert!(why.contains("Exceeded the prepaid gas"), "owner_upgrade at {g} TGas: {why}");
            continue;
        }
        found = Some((g, r, rs));
        break;
    }
    let (g, r, rs) =
        found.ok_or_else(|| anyhow::anyhow!("no gas up to 150 TGas let the door's receipt through"))?;
    let batch = rs.iter().find(|x| x.methods.iter().any(|m| m == "migrate"));
    println!(
        "LOWGAS owner_upgrade at {g} TGas: door receipt ok, burnt {:.2}; batch {:?} (burnt, given, ok); failures {:?}",
        rs[0].tgas,
        batch.map(|b| (b.tgas, b.prepaid, b.ok)),
        r.receipt_failures().iter().map(|x| format!("{:?}", (**x).clone().into_result().err())).collect::<Vec<_>>()
    );
    let batch = batch.expect("the door scheduled the batch");
    assert!(!batch.ok, "the batch at {g} TGas ({:.2} given) reverts at the worst read", batch.prepaid);
    assert_eq!(
        env.global_hash(acc).await?.as_deref(),
        Some(MAINNET_160),
        "the whole batch reverted, code included"
    );
    assert_eq!(env.config(acc).await?["version"], "1.6.0");
    let after = views_160(env, acc, &c.probe).await?;
    let d = fold(diffs(&before, &after));
    println!("LOWGAS: the differences: {d:#?}");
    assert_eq!(
        d,
        BTreeSet::from(["get_auto_upgrade.state_version changed".to_string()]),
        "only sv's removal (lib.rs:2238 at cca18512)"
    );
    assert_eq!(after["get_auto_upgrade"]["state_version"], 0, "sv removed");
    // 1.6.0 with `sv` removed trades as before
    ok(env.exec(&u.device, acc, env.buy_ops(NEAR / 4, 1, true), "buy-after", NEAR).await?)?;
    env.worker.fast_forward(101).await?; // the buy's settle window (1.6.0 SETTLE_WINDOW_BLOCKS)
    let r = owner_upgrade(u, &c.v170).await?;
    let gas = batch_tgas(env, &r, u.owner.id()).await?;
    println!("LOWGAS: owner_upgrade at {OWNER_DOOR_TGAS}: the batch {gas:?} (burnt, given)");
    ok(r)?;
    assert_eq!(env.global_hash(acc).await?.as_deref(), Some(c.v170.as_str()));
    assert_eq!(env.config(acc).await?["version"], "1.7.0");
    assert_eq!(auto(env, u).await?["state_version"], 170);
    Ok(())
}

/// The same for 1.6.0's signed door, which has no gas floor either (`signed_upgrade`, owner.rs:514-538 at cca18512) but
/// never touches `sv`: whoever relays the owner's signed upgrade, at the lowest gas `owner_signed`'s own receipt takes,
/// its callback still holds GAS_UPGRADE_CB 60 (owner.rs:17) and gives the batch what it leaves (owner.rs:394-416,
/// upgrade.rs:170-186). At the worst read (128 routes + 64 orders) that is enough: the hop goes through.
#[tokio::test]
async fn wp7_signed_door_at_its_lowest_gas_hops() -> anyhow::Result<()> {
    let c = ceiling("rlows", None, 80).await?;
    let (env, u, acc) = (&c.env, &c.u, &c.u.account);
    let mut found = None;
    for g in 20..=150u64 {
        let mp = sign(env, &c.s, acc, json!([{"op": "upgrade", "code_hash": c.v170}])).await?;
        let r = relay_at(env, acc, &mp, g).await?;
        let rs = receipts(env, &r, env.root.id()).await?;
        if !rs.first().is_some_and(|x| x.ok) {
            let why = format!("{:?}", r.receipt_failures());
            assert!(why.contains("Exceeded the prepaid gas"), "owner_signed at {g} TGas: {why}");
            continue;
        }
        found = Some((g, r, rs));
        break;
    }
    let (g, r, rs) =
        found.ok_or_else(|| anyhow::anyhow!("no gas up to 150 TGas let owner_signed's receipt through"))?;
    let cb = rs.iter().find(|x| x.methods.iter().any(|m| m == "on_upgrade_checked"));
    let batch = rs.iter().find(|x| x.methods.iter().any(|m| m == "migrate"));
    println!(
        "LOWGAS signed at {g} TGas: owner_signed burnt {:.2}; on_upgrade_checked {:?}; batch {:?} (burnt, given, ok); \
         logs {:?}; failures {:?}",
        rs[0].tgas,
        cb.map(|b| (b.tgas, b.prepaid, b.ok)),
        batch.map(|b| (b.tgas, b.prepaid, b.ok)),
        r.logs(),
        r.receipt_failures().iter().map(|x| format!("{:?}", (**x).clone().into_result().err())).collect::<Vec<_>>()
    );
    ok(r)?;
    assert!(batch.is_some_and(|b| b.ok), "the batch ran at the signed door's lowest gas");
    assert_eq!(env.global_hash(acc).await?.as_deref(), Some(c.v170.as_str()));
    assert_eq!(env.config(acc).await?["version"], "1.7.0");
    assert_eq!(auto(env, u).await?["state_version"], 170);
    Ok(())
}

#[tokio::test]
async fn wp7_ceiling_hop_at_liquid_zero() -> anyhow::Result<()> {
    ceiling_hop("cliq0", Some(0), Door::Owner, 1_000).await
}

#[tokio::test]
async fn wp7_ceiling_hop_at_liquid_reserve() -> anyhow::Result<()> {
    ceiling_hop("cliqr", Some(RESERVE), Door::Owner, 1_000).await
}

async fn done(tx: near_workspaces::operations::TransactionStatus) -> anyhow::Result<ExecutionFinalResult> {
    loop {
        if let std::task::Poll::Ready(r) = tx.status().await? {
            return Ok(r);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Row 3, F3 / INDEP-4: a device sell starts after 1.6.0's door checked (`owner_upgrade` refuses in flight at its entry)
/// and before the batch receipt: migrate's own check refuses (`E_IN_FLIGHT`) and the whole batch reverts, code included:
/// the account's code hash still reads 1.6.0's. Once the sell's window passed the same door installs. The sell is sent a
/// few blocks after the door; each try classifies its timing from the receipts' blocks (a device transaction runs in
/// the block that includes it, before that block's incoming receipts) and a fresh account tries again until one lands in
/// the window.
#[tokio::test]
async fn wp7_f3_in_flight_reverts_the_whole_hop() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let v170 = env.deploy_global(target_wasm()).await?;
    for (n, off) in [2u64, 1, 3, 2, 1, 3, 2, 1, 3, 2].into_iter().enumerate() {
        let u = env.user(&format!("f3x{n}"), 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
        ok(env.exec(&u.device, &u.account, env.buy_ops(NEAR / 2, 1, true), "buy", NEAR).await?)?;
        env.worker.fast_forward(101).await?; // the buy's 1.6.0 window (SETTLE_WINDOW_BLOCKS)
        let amount = env.ft_balance(env.meme.id(), &u.account).await? / 8;
        let exp = env.now_ns().await? + MIN_NS;
        let door = u
            .owner
            .call(&u.account, "owner_upgrade")
            .args_json(json!({"code_hash": v170}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(300))
            .transact_async()
            .await?;
        let h = env.worker.view_block().await?.height();
        while env.worker.view_block().await?.height() < h + off {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let sell = u
            .device
            .call(&u.account, "execute")
            .args_json(json!({"ops": env.sell_ops(amount, 1, false), "client_order_id": "f3",
                "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
            .gas(Gas::from_tgas(300))
            .transact_async()
            .await?;
        let (d, s) = (done(door).await?, done(sell).await?);
        let sh = receipts(&env, &s, &u.account).await?.first().map(|x| x.height).unwrap_or(0);
        let dr = receipts(&env, &d, u.owner.id()).await?;
        let door_h = dr.first().map(|x| x.height).unwrap_or(0);
        let batch_h = dr.iter().find(|x| x.methods.iter().any(|m| m == "migrate")).map(|x| x.height);
        println!(
            "F3 try {n} (+{off}): door at {door_h} ok={}, batch at {batch_h:?}, sell at {sh}; failures {:?}",
            d.is_success(),
            d.receipt_failures()
                .iter()
                .map(|f| format!("{:?}", (**f).clone().into_result().err()))
                .collect::<Vec<_>>()
        );
        let Some(bh) = batch_h.filter(|bh| d.is_success() && sh > door_h && sh <= *bh) else {
            continue;
        };
        println!("F3: the sell ran at {sh}, after the door ({door_h}) and before the batch ({bh})");
        let why = format!("{:?}", d.receipt_failures());
        assert!(why.contains("E_IN_FLIGHT"), "F3: migrate's own check refuses the batch: {why}");
        assert_eq!(
            env.global_hash(&u.account).await?.as_deref(),
            Some(MAINNET_160),
            "the whole batch reverted, code included"
        );
        assert_eq!(env.config(&u.account).await?["version"], "1.6.0");
        ok(s)?;
        env.worker.fast_forward(101).await?;
        ok(owner_upgrade(&u, &v170).await?)?;
        assert_eq!(env.global_hash(&u.account).await?.as_deref(), Some(v170.as_str()));
        return Ok(());
    }
    anyhow::bail!("no try landed the sell between the door and the batch")
}

fn events(r: &ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

/// Row 4, "What can't change" (I7-I9): callbacks 1.6.0 code scheduled land on 1.7.0 and complete. One owner transaction
/// on a 1.6.0 account sends a wNEAR and a MEME `owner_withdraw` (each send's `on_withdraw_one`, 1.6.0's arguments) and
/// then the hop; a device sell scheduled earlier by 1.6.0 waits on the token past 1.6.0's 100-block settle window, so
/// the door lets the hop through, and its `on_swap_settled` (1.6.0's arguments) runs after it. Each callback runs in a
/// later block than the hop's migrate, logs its event and leaves the balances it reports. (`on_automation_set`:
/// tests/v170_gas_key.rs i7_a_160_install_callback_lands_on_170.)
#[tokio::test]
async fn wp7_late_160_callbacks_land_on_170() -> anyhow::Result<()> {
    use near_workspaces::operations::Function;
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let v170 = env.deploy_global(target_wasm()).await?;
    let u = env.user("late", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let acc = &u.account;
    ok(env.exec(&u.device, acc, env.buy_ops(NEAR / 2, 1, true), "buy", NEAR).await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    ok(env.root.call(env.wrap.id(), "near_deposit").deposit(NearToken::from_near(2)).transact().await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer")
        .args_json(json!({"receiver_id": acc, "amount": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    // the sell 1.6.0 schedules: the token holds its result
    ok(env.meme.call("hold_next").transact().await?)?;
    let meme0 = env.ft_balance(env.meme.id(), acc).await?;
    let exp = env.now_ns().await? + MIN_NS;
    let sell = u
        .device
        .call(acc, "execute")
        .args_json(json!({"ops": env.sell_ops(meme0 / 4, 1, false), "client_order_id": "late-sell",
            "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    for _ in 0..1000 {
        if env.meme.view("held").await?.json::<u32>()? > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(env.meme.view("held").await?.json::<u32>()?, 1, "the sell waits on the token");
    env.worker.fast_forward(101).await?; // past 1.6.0's settle window: the door lets the hop through
    let wnear0 = env.ft_balance(env.wrap.id(), acc).await?;
    let near0 = env.near_balance(u.owner.id()).await?;
    let withdraw = |token: &AccountId, amount: u128| {
        Function::new("owner_withdraw")
            .args_json(json!({"token": token, "amount": amount.to_string(), "to": u.owner.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(40))
    };
    let hop = Function::new("owner_upgrade")
        .args_json(json!({"code_hash": v170}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(200));
    let r = u
        .owner
        .batch(acc)
        .call(withdraw(env.wrap.id(), NEAR / 2))
        .call(withdraw(env.meme.id(), 1_000))
        .call(hop)
        .transact()
        .await?;
    let rs = receipts(&env, &r, u.owner.id()).await?;
    let hop_h =
        rs.iter().find(|x| x.methods.iter().any(|m| m == "migrate")).map(|x| x.height).expect("the hop");
    let cbs: Vec<u64> =
        rs.iter().filter(|x| x.methods.iter().any(|m| m == "on_withdraw_one")).map(|x| x.height).collect();
    println!("late: migrate at {hop_h}, on_withdraw_one at {cbs:?}; logs {:?}", r.logs());
    let r = okr(r)?;
    assert_eq!(env.config(acc).await?["version"], "1.7.0");
    assert_eq!(cbs.len(), 2);
    assert!(cbs.iter().all(|h| *h > hop_h), "both callbacks ran on 1.7.0 ({cbs:?} vs the hop at {hop_h})");
    let w = events(&r, "owner_withdraw");
    assert_eq!(
        w,
        vec![
            json!({"token": env.wrap.id(), "amount": (NEAR / 2).to_string(), "to": u.owner.id(), "ok": true}),
            json!({"token": env.meme.id(), "amount": "1000", "to": u.owner.id(), "ok": true}),
        ],
        "each send reported by 1.7.0's callback"
    );
    assert_eq!(env.ft_balance(env.wrap.id(), acc).await?, wnear0 - NEAR / 2);
    assert_eq!(env.ft_balance(env.meme.id(), u.owner.id()).await?, 1_000, "MEME arrived");
    let got = env.near_balance(u.owner.id()).await? as i128 - near0 as i128;
    assert!(got > (NEAR / 2 - NEAR / 20) as i128, "the unwrapped wNEAR was forwarded as NEAR: {got}");

    // the held sell's settle lands on 1.7.0
    let wnear1 = env.ft_balance(env.wrap.id(), acc).await?;
    ok(env.meme.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    let s = logged_event(&sell, "settled").await?;
    let rs = receipts(&env, &s, acc).await?;
    let settle_h = rs.iter().find(|x| x.methods.iter().any(|m| m == "on_swap_settled")).map(|x| x.height);
    let ours: Vec<String> = s
        .receipt_failures()
        .into_iter()
        .filter(|o| &o.executor_id == acc)
        .map(|o| format!("{:?}", o.clone().into_result().err()))
        .collect();
    let st = events(&s, "settled");
    println!("late: on_swap_settled at {settle_h:?} (hop at {hop_h}); settled {st:?}; failures {ours:?}");
    assert!(ours.is_empty(), "the 1.6.0 settle decodes and runs on 1.7.0: {ours:?}");
    assert!(settle_h.is_some_and(|h| h > hop_h), "the settle ran after the hop");
    assert_eq!(st.len(), 1);
    assert_eq!(st[0]["client_order_id"], "late-sell");
    // the swap's wNEAR reached the account in Rhea's on_transfer, before the hold; the settle moves only its fee
    assert_eq!(st[0]["used"], (meme0 / 4).to_string(), "the whole sell used");
    let fee: u128 = st[0]["fee"].as_str().unwrap().parse()?;
    assert_eq!(env.ft_balance(env.wrap.id(), acc).await?, wnear1 - fee);
    assert_eq!(env.ft_balance(env.meme.id(), acc).await?, meme0 - meme0 / 4 - 1_000);
    Ok(())
}

/// Row 5 (§3: "A same-version reinstall skips the cap and destination re-arm"): on an account that hopped to 1.7.0, a
/// destination not active yet, a cap raise bound to the caps in force (what only older code leaves; a hop applies both
/// at once) and a pending auto-upgrade 1.7.0 scheduled itself. A reinstall of the same code (`sv` 170 at migrate entry)
/// leaves all three as they were: no event, the views unchanged but for the hash the guarded door records (A-15).
#[tokio::test]
async fn wp7_reinstall_skips_the_cap_and_destination_rearm() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let v170 = env.deploy_global(target_wasm()).await?;
    let u = env.user("rein", 6 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    ok(owner_call(&u, "owner_add_withdraw_destination", dest("d0")).await?)?;
    ok(owner_upgrade(&u, &v170).await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    assert_eq!(auto(&env, &u).await?["state_version"], 170);
    let st = env.worker.view_state(&u.account).await?;
    let mut d: DestsB = borsh::from_slice(st.get(b"wds".as_slice()).expect("wds"))?;
    let far = env.now_ns().await? + 3_600_000_000_000;
    d.list[0].1.active_at_ns = far;
    let raise = ((3 * NEAR, 8 * NEAR), far);
    plant(
        &env,
        &u.account,
        vec![
            (b"wds".to_vec(), borsh::to_vec(&d)?),
            (b"cp".to_vec(), borsh::to_vec(&raise)?),
            (b"cb".to_vec(), borsh::to_vec(&((2 * NEAR, 5 * NEAR), raise))?),
        ],
    )
    .await?;
    auto_on(&u).await?;
    let next = env.deploy_global(out("trading_account_upgrade_test")).await?;
    approve(&env, &next).await?;
    ok(poke(&env, &u, "schedule_auto_upgrade").await?)?;
    let views = || async {
        let mut v = vec![];
        for m in ["get_config", "get_withdraw_destinations", "get_auto_upgrade"] {
            v.push(env.worker.view(&u.account, m).await?.json::<Value>()?);
        }
        anyhow::Ok(v)
    };
    let before = views().await?;
    assert_eq!(before[1][0]["active"], false, "a destination not active yet");
    assert_eq!(before[2]["pending"]["code_hash"], next.as_str(), "an auto-upgrade pending");
    let r = okr(owner_upgrade(&u, &v170).await?)?;
    println!("reinstall: logs {:?}", r.logs());
    for e in ["caps_raised", "caps_raise_cancelled", "withdraw_destinations_active", "auto_upgrade_dropped"] {
        assert!(events(&r, e).is_empty(), "a reinstall re-arms nothing: {e} in {:?}", r.logs());
    }
    let mut after = views().await?;
    assert_eq!(after[2]["installed"], v170.as_str(), "A-15: the guarded door records the reinstalled hash");
    after[2]["installed"] = before[2]["installed"].clone();
    assert_eq!(after, before, "caps, destinations and the pending auto-upgrade as they were");
    Ok(())
}

// ------------------------------------------------------------------ M-1: 1.6.0 -> 1.7.0 5 TGas on_code_installed proof

fn leb(mut n: usize) -> Vec<u8> {
    let mut v = vec![];
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            v.push(b);
            return v;
        }
        v.push(b | 0x80);
    }
}

fn padded_wasm(wasm: &[u8], len: usize) -> Vec<u8> {
    let name = b"nt-pad";
    let name_hdr = leb(name.len());
    for payload in (0..=len.saturating_sub(wasm.len())).rev() {
        let body_len = name_hdr.len() + name.len() + payload;
        let sec_len = 1 + leb(body_len).len() + body_len;
        if wasm.len() + sec_len == len {
            let mut out = Vec::with_capacity(len);
            out.extend_from_slice(wasm);
            out.push(0u8);
            out.extend_from_slice(&leb(body_len));
            out.extend_from_slice(&name_hdr);
            out.extend_from_slice(name);
            out.resize(len, 0u8);
            return out;
        }
        if wasm.len() + sec_len < len {
            break;
        }
    }
    panic!("no padding reaches {len} B");
}

#[derive(borsh::BorshSerialize, borsh::BorshDeserialize)]
struct AutoUpgradeB {
    enabled: bool,
    pending: Option<([u8; 32], u64)>,
    vetoed: Vec<[u8; 32]>,
}

/// Measures exact standalone `on_code_installed` gas on a 2.0 MB padded 1.7.0 WASM account with
/// 256 x 64 B `seen_orders` + 16 vetoed hashes + matching pending entry (using a full-access-key
/// self-call to invoke `#[private] on_code_installed` directly).
async fn measure_standalone_on_code_installed_2mb(
    env: &Env,
    padded: &[u8],
    v170_hash: &str,
) -> anyhow::Result<f64> {
    let acc = env
        .root
        .create_subaccount("m1probe")
        .initial_balance(NearToken::from_near(40))
        .transact()
        .await?
        .into_result()?;
    let c = deploy_code(&acc, padded).await?;
    ok(c.call("init")
        .args_json(json!({
            "owner": env.root.id(),
            "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": env.fees.id()},
            "caps": caps_json((NEAR, 2 * NEAR)),
            "dex_allowlist": [{"id": env.rhea.id(), "kind": "RheaClassic"}],
            "wrap": env.wrap.id(),
        }))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    integration_tests::ceiling::seen_full(&env.worker, c.id()).await?;
    let h_bytes: [u8; 32] = bs58::decode(v170_hash).into_vec()?.try_into().unwrap();
    let vetoed: Vec<[u8; 32]> = (1..=16u8).map(|i| [i; 32]).collect();
    let au = AutoUpgradeB { enabled: true, pending: Some((h_bytes, 0)), vetoed };
    plant(
        env,
        c.id(),
        vec![
            (b"au".to_vec(), borsh::to_vec(&au)?),
            (b"ap".to_vec(), borsh::to_vec(&(h_bytes, 999_999u64))?),
        ],
    )
    .await?;
    let r = okr(acc
        .call(c.id(), "on_code_installed")
        .args_json(json!({"code_hash": v170_hash}))
        .gas(Gas::from_tgas(5))
        .transact()
        .await?)?;
    let rs = receipts(env, &r, acc.id()).await?;
    let burn = rs.first().map(|x| x.tgas).unwrap_or(0.0);
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "{:?}", r.logs());
    assert!(logs_have(&r, "\"event\":\"auto_upgrade_applied\""), "{:?}", r.logs());
    Ok(burn)
}

/// M-1: Live 1.6.0 -> 1.7.0 signed-door hop at worst state (wp7 ceiling + 256 x 64 B `seen_orders`
/// + 2.0 MB padded WASM) MUST succeed inside live 1.6.0's immutable fixed 5 TGas `on_code_installed`!
#[tokio::test]
async fn m1_hop_160_to_170_signed_door_worst_state_5tgas() -> anyhow::Result<()> {
    let padded = padded_wasm(&out("trading_account"), 2_000_000);
    assert_eq!(padded.len(), 2_000_000);
    let mut c = ceiling("m1sig", None, 80).await?;
    let v170_2mb = c.env.deploy_global(padded.clone()).await?;
    approve(&c.env, &v170_2mb).await?;
    c.v170 = v170_2mb.clone();
    integration_tests::ceiling::seen_full(&c.env.worker, &c.u.account).await?;

    let standalone = measure_standalone_on_code_installed_2mb(&c.env, &padded, &v170_2mb).await?;
    let (r, signer) = hop(&c, Door::Signed).await?;
    let (burnt, given) = batch_tgas(&c.env, &r, &signer).await?;
    println!(
        "M-1 signed door (2.0 MB padded + 256 seen_orders + wp7 ceiling): batch={burnt:.3}/{given:.2} TGas, standalone on_code_installed={standalone:.3} / 5.000 TGas"
    );
    assert!(standalone < 5.0, "on_code_installed must stay well under 5 TGas: {standalone:.3}");
    ok(r.clone())?;
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "{:?}", r.logs());
    assert_eq!(c.env.config(&c.u.account).await?["version"], "1.7.0");
    assert_eq!(auto(&c.env, &c.u).await?["state_version"], 170);
    assert_eq!(c.env.global_hash(&c.u.account).await?.as_deref(), Some(v170_2mb.as_str()));
    Ok(())
}

/// M-1: Live 1.6.0 -> 1.7.0 auto-upgrade door hop at worst state (wp7 ceiling + 256 x 64 B
/// `seen_orders` + 16 vetoed hashes + pending entry + 2.0 MB padded WASM) MUST succeed inside live
/// 1.6.0's immutable fixed 5 TGas `on_code_installed`!
#[tokio::test]
async fn m1_hop_160_to_170_auto_door_worst_state_5tgas() -> anyhow::Result<()> {
    let padded = padded_wasm(&out("trading_account"), 2_000_000);
    assert_eq!(padded.len(), 2_000_000);
    let mut c = ceiling("m1aut", None, 80).await?;
    let v170_2mb = c.env.deploy_global(padded.clone()).await?;
    approve(&c.env, &v170_2mb).await?;
    c.v170 = v170_2mb.clone();
    integration_tests::ceiling::seen_full(&c.env.worker, &c.u.account).await?;

    // Full 16-entry vetoed list + pending 2.0 MB hash past its 72 h eta
    let h_bytes: [u8; 32] = bs58::decode(&v170_2mb).into_vec()?.try_into().unwrap();
    let vetoed: Vec<[u8; 32]> = (1..=16u8).map(|i| [i; 32]).collect();
    let au = AutoUpgradeB { enabled: true, pending: Some((h_bytes, 0)), vetoed };
    plant(&c.env, &c.u.account, vec![(b"au".to_vec(), borsh::to_vec(&au)?)]).await?;

    let standalone = measure_standalone_on_code_installed_2mb(&c.env, &padded, &v170_2mb).await?;
    let (r, signer) = hop(&c, Door::Auto).await?;
    let (burnt, given) = batch_tgas(&c.env, &r, &signer).await?;
    println!(
        "M-1 auto door (2.0 MB padded + 256 seen_orders + 16 vetoed + wp7 ceiling): batch={burnt:.3}/{given:.2} TGas, standalone on_code_installed={standalone:.3} / 5.000 TGas"
    );
    assert!(standalone < 5.0, "on_code_installed must stay well under 5 TGas: {standalone:.3}");
    ok(r.clone())?;
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "{:?}", r.logs());
    assert!(logs_have(&r, "\"event\":\"auto_upgrade_applied\""), "{:?}", r.logs());
    assert_eq!(c.env.config(&c.u.account).await?["version"], "1.7.0");
    assert_eq!(auto(&c.env, &c.u).await?["state_version"], 170);
    assert_eq!(c.env.global_hash(&c.u.account).await?.as_deref(), Some(v170_2mb.as_str()));
    Ok(())
}
