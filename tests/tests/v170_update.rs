//! TA 1.7.0 WP6, O-01 (plan §2.6 O-01, §5.3, §5.8 RI4, §6.3 "O-01: update vs a concurrent fire";
//! docs/money-flows/order-rebase-reduce.md §2d, U1-U4) against real wrap.near and Rhea classic.
//!
//!   cargo test --test v170_update -- --nocapture                       # this build (contracts/out/)
//!   NT_ACCOUNT_WASM=<1.6.0 or the parent wasm> cargo test --test v170_update   # red
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::Account;
use serde_json::{json, Value};
use std::task::Poll;

async fn wait(s: near_workspaces::operations::TransactionStatus) -> anyhow::Result<ExecutionFinalResult> {
    for _ in 0..300 {
        if let Poll::Ready(r) = s.status().await? {
            return Ok(r);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    anyhow::bail!("not executed")
}

fn code(r: &ExecutionFinalResult) -> String {
    if r.is_success() {
        return "ok".into();
    }
    let s = format!("{:?}", r.clone().into_result().err());
    s.split("Smart contract panicked: ")
        .nth(1)
        .map_or(s.clone(), |x| x.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect())
}

async fn place(env: &Env, u: &User, min_out: u128) -> anyhow::Result<String> {
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let r = okr(u.device.call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": (NEAR / 100).to_string(),
            "min_out": min_out.to_string(), "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(),
            "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30)).transact().await?)?;
    Ok(r.json()?)
}

fn update(id: &str, min_out: u128) -> Value {
    json!([{"UpdateOrder": {"order_id": id, "amount_in": (NEAR / 100).to_string(), "min_out": min_out.to_string(),
        "trigger_meta": "{\"kind\":\"limit\",\"v\":2}"}}])
}

async fn order(env: &Env, u: &User, id: &str) -> anyhow::Result<Value> {
    Ok(env.worker.view(&u.account, "get_order").args_json(json!({"order_id": id})).await?.json()?)
}

/// O-01 / RI4 (red first): an edit in place, then a fire under the old floor is refused and the new terms stand;
/// then an update and a relayer fire of the same order sent together: whichever lands first wins, and the two
/// never both apply (no fill at the old floor after an accepted update, and no update while the fire is pending).
#[tokio::test]
async fn update_then_fire_and_update_vs_a_concurrent_fire() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("upd", 5 * NEAR, (NEAR, 5 * NEAR)).await?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(u.account.clone(), sk, &env.worker);
    // C70-28: each fire names the revision it was decided on
    let fire = |id: &str, min: u128, revision: &str| {
        auto.call(&u.account, "execute_order")
            .args_json(
                json!({"order_id": id, "ops": env.buy_ops(NEAR / 100, min, true), "revision": revision}),
            )
            .gas(Gas::from_tgas(300))
    };
    let big = 1_000_000 * NEAR;
    // in place: the device edits, nothing moves, the next fire is held to the new floor
    let id = place(&env, &u, 1).await?;
    let r = okr(env.exec(&u.device, &u.account, update(&id, big), "u1", 0).await?)?;
    assert!(r.logs().iter().any(|l| l.contains("\"order_updated\"")));
    let o = order(&env, &u, &id).await?;
    assert_eq!(
        (o["min_out"].clone(), o["trigger_meta"].clone()),
        (json!(big.to_string()), json!("{\"kind\":\"limit\",\"v\":2}"))
    );
    assert_eq!(code(&fire(&id, 1, "1").transact().await?), "E_ORDER_MIN_OUT", "the old floor is gone");
    // a stale amount_in is refused
    let stale = json!([{"UpdateOrder": {"order_id": id, "amount_in": "1", "min_out": "2"}}]);
    fails_with(&env.exec(&u.device, &u.account, stale, "u2", 0).await?, "E_ORDER_CHANGED");
    // the race, a few times
    let mut seen = std::collections::BTreeSet::new();
    for i in 0..4 {
        let id = place(&env, &u, 1).await?;
        let f = fire(&id, 1, "0").transact_async().await?;
        let up = env.exec(&u.device, &u.account, update(&id, big), &format!("r{i}"), 0).await?;
        let fr = wait(f).await?;
        let (cu, cf) = (code(&up), code(&fr));
        let filled = fr.logs().iter().any(|l| l.contains("\"order_filled\""));
        match cu.as_str() {
            // C70-28: the fire was decided on revision 0, the update made it 1 (1.6.0's refusal here was the
            // new floor's E_ORDER_MIN_OUT, which a fire re-read at 1 still meets above)
            "ok" => assert!(
                !filled && cf == "E_ORDER_CHANGED",
                "{i}: update first: the stale fire is refused ({cf})"
            ),
            "E_ORDER_PENDING" | "E_NO_ORDER" => assert!(cf == "ok", "{i}: fire first ({cf}), then {cu}"),
            x => panic!("{i}: update {x}, fire {cf}"),
        }
        seen.insert(cu);
    }
    println!("update vs fire outcomes seen: {seen:?}");
    Ok(())
}

/// C70-28 / C70-67 (red first; docs/audit/executor-reads-review.md:226-227): the relayer reads an order at
/// revision 0 and decides to fire it; the device edits the order in place (a new trigger, the same floor) before
/// that fire lands. The fire built on the stale read must not fill on the new terms: `E_ORDER_CHANGED` before any
/// promise (nothing leaves the account, the order is not pending), and a 1.6-shaped fire (no `revision`) decodes
/// and is refused the same way. Re-read at revision 1, the same fire fills. Prints the TGas each step burns at
/// the account (the update's receipt, the fire's first receipt) for the card's gas line.
#[tokio::test]
async fn a_fire_decided_on_a_stale_revision_never_fills() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("rev", 5 * NEAR, (NEAR, 5 * NEAR)).await?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let auto = Account::from_secret_key(u.account.clone(), sk, &env.worker);
    let tgas = |r: &ExecutionFinalResult| r.receipt_outcomes()[0].gas_burnt.as_gas() as f64 / 1e12;
    let id = place(&env, &u, 1).await?;
    // the relayer's read (a build without the rule shows no revision: 0)
    let read = order(&env, &u, &id).await?;
    assert_eq!(read["revision"].as_str().unwrap_or("0"), "0");
    let fire = |revision: Option<&str>| {
        let mut args = json!({"order_id": id, "ops": env.buy_ops(NEAR / 100, 1, true)});
        if let Some(r) = revision {
            args["revision"] = json!(r);
        }
        auto.call(&u.account, "execute_order").args_json(args).gas(Gas::from_tgas(300))
    };
    // the device moves the trigger; the floor (1) stays, so the stale fire's op still meets it
    let meta = "{\"kind\":\"limit\",\"px\":\"2\"}";
    let edit = json!([{"UpdateOrder": {"order_id": id, "amount_in": (NEAR / 100).to_string(), "trigger_meta": meta}}]);
    let up = okr(env.exec(&u.device, &u.account, edit, "rev1", 0).await?)?;
    println!("GAS update_order receipt: {:.3} TGas", tgas(&up));
    let stale = fire(Some("0")).transact().await?;
    let filled = |r: &ExecutionFinalResult| r.logs().iter().any(|l| l.contains("\"order_filled\""));
    println!(
        "GAS stale fire first receipt: {:.3} TGas ({}, filled: {})",
        tgas(&stale),
        code(&stale),
        filled(&stale)
    );
    assert_eq!(code(&stale), "E_ORDER_CHANGED", "a fire decided on revision 0 filled the edited order");
    assert!(!filled(&stale));
    assert!(stale.receipt_outcomes().iter().all(|o| o.executor_id == u.account), "nothing left the account");
    let o = order(&env, &u, &id).await?;
    assert_eq!(
        (o["pending"].clone(), o["revision"].clone(), o["trigger_meta"].clone()),
        (json!(false), json!("1"), json!(meta))
    );
    // a 1.6-shaped fire (no revision) decodes and is refused
    let legacy = fire(None).transact().await?;
    assert_eq!(code(&legacy), "E_ORDER_CHANGED");
    // re-read: the same fire at revision 1 fills
    let fresh = okr(fire(Some("1")).transact().await?)?;
    println!("GAS fire at the current revision, first receipt: {:.3} TGas", tgas(&fresh));
    assert!(filled(&fresh));
    Ok(())
}
