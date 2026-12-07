//! TA 1.7.0 WP10 (plan §5.12, O-14; docs/money-flows/247-gas-key.md §3, the S rows) in the sandbox (protocol 86, the
//! mainnet parity of step 0 fact 10): the automation key as a NEP-611 gas key, its fires signed as TransactionV1
//! with a nonce lane (near-workspaces signs V0 only; the builder is step 0's, gas_key_step0.rs).
//!
//!   cargo test --test v170_gas_key -- --nocapture            # this build (contracts/out/)
//!   NT_ACCOUNT_WASM=<parent wasm> cargo test --test v170_gas_key   # red on the parent
use integration_tests::v1::*;
use integration_tests::*;
use near_crypto::{KeyType as CKeyType, SecretKey as CSecretKey};
use near_primitives::account::{AccessKey, AccessKeyPermission, FunctionCallPermission, GasKeyInfo};
use near_primitives::action::TransferToGasKeyAction;
use near_primitives::transaction::{Action, AddKeyAction, DeleteKeyAction, FunctionCallAction};
use near_primitives::types::Balance;
use near_workspaces::types::{Gas, NearToken};
use serde_json::{json, Value};

async fn owner(
    u: &User,
    method: &str,
    args: Value,
) -> anyhow::Result<near_workspaces::result::ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)
}

async fn place_buy(env: &Env, u: &User, amount: u128) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let r = okr(u.device.call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": amount.to_string(), "min_out": "1",
            "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30)).transact().await?)?;
    let id: String = r.json()?;
    Ok(id.parse()?)
}

async fn automation(env: &Env, u: &User) -> anyhow::Result<Value> {
    Ok(env.worker.view(&u.account, "get_automation").await?.json()?)
}

/// lib.rs `BURN_AUTOMATION_CB` and `BURN_RELAYER_DELETE_CB` (TGas): each callback's own burn, contract loading
/// excluded; a fixed budget is loading at the size bound + this + a margin (no-limit sweep §6.9).
const BURN_AUTOMATION_CB: f64 = 9.0;
const BURN_RELAYER_DELETE_CB: f64 = 9.0;
/// lib.rs `BURN_INIT_REG_CB` and `BURN_KEY_CB` (TGas).
const BURN_INIT_REG_CB: f64 = 3.0;
const BURN_KEY_CB: f64 = 9.0;

/// The TGas burnt by the receipt that logged `event`, less contract loading at this build's size
/// (35,445,963 gas + 1,089,295 gas per byte, protocol 86).
fn own_burn(r: &near_workspaces::result::ExecutionFinalResult, event: &str) -> f64 {
    let tag = format!("\"event\":\"{event}\"");
    let o =
        r.receipt_outcomes().iter().find(|o| o.logs.iter().any(|l| l.contains(&tag))).cloned().expect(event);
    let path = std::env::var("NT_ACCOUNT_WASM")
        .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../out/trading_account.wasm").into());
    let size = std::fs::metadata(path).unwrap().len();
    (o.gas_burnt.as_gas() as f64 - (35_445_963 + 1_089_295 * size) as f64) / 1e12
}

/// A device sell whose settle is live: the mock token holds the swap's result until `let_settle`. (C70-58: a settled
/// swap holds nothing, so a row that needs the account in flight needs this.)
async fn live_sell(
    env: &Env,
    u: &User,
    id: &str,
) -> anyhow::Result<near_workspaces::operations::TransactionStatus> {
    ok(env.meme.call("hold_next").transact().await?)?;
    let amount = env.ft_balance(env.meme.id(), &u.account).await? / 8;
    let exp = env.now_ns().await? + 60_000_000_000;
    let tx = u
        .device
        .call(&u.account, "execute")
        .args_json(json!({"ops": env.sell_ops(amount, 1, false), "client_order_id": id,
            "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    while env.meme.view("held").await?.json::<u32>()? == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(tx)
}

async fn let_settle(env: &Env, tx: near_workspaces::operations::TransactionStatus) -> anyhow::Result<()> {
    ok(env.meme.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    ok(logged_event(&tx, "settled").await?)
}

/// A1/A13, B12, C1, D1, B7, D5, D2/D6 and D7/B11 on one account, every fire a V1 tx signed by the gas key:
/// - the owner installs a gas key (4 lanes, no allowance, `execute_order` only) and it becomes current;
/// - the platform's top-up service funds it from outside (queue-contract Q9: no TA door does; the account pays nothing);
/// - its V1 fire pays its own gas (nothing charged to the day, the key's balance pays; `gas_spend` logs what it attached);
/// - a device pause (`PauseAutomation`, C70-81) refuses it at once (the key kept), `ResumeAutomation` lets it fire
///   again;
/// - a rotation retires it; `retry_dead_keys` deletes it once the account is not in flight (its float burns);
/// - a retired gas key over-funded past 1 N by a stranger can't be deleted: dead, refused, still a relayer.
#[tokio::test]
async fn gas_key_lifecycle() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let u = user_final(&env, "gk", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let ta = u.account.to_string();
    let g = CSecretKey::from_random(CKeyType::ED25519);
    let r = owner(
        &u,
        "owner_set_automation_key",
        json!({"public_key": wk(&g), "allowance": "0", "gas_key": true, "lanes": 4}),
    )
    .await?;
    println!("install: {:?}", gas_by_receipt(&r));
    let mut cb = vec![own_burn(&r, "automation_set")];
    // `liquid` below reads `view_account` at `final`: wait for the AddKey + callback receipts to finalize first
    final_all(&env, &r, u.owner.id()).await?;
    ok(r)?;
    let k = rpc.key(&ta, &g.public_key().to_string()).await?.map_err(|e| anyhow::anyhow!("{e}"))?;
    let p = &k["permission"]["GasKeyFunctionCall"];
    assert_eq!(
        (p["num_nonces"].as_u64(), &p["allowance"], &p["method_names"]),
        (Some(4), &Value::Null, &json!(["execute_order"])),
        "{k}"
    );
    assert_eq!(p["receiver_id"], ta);
    assert_eq!(automation(&env, &u).await?["current"], g.public_key().to_string());
    // queue-contract Q9 (automation-gas.md R1, R2): the platform's top-up service funds it from outside; the
    // account's NEAR and its day's spend do not move (no TA door funds a gas key: v170_gas_key_protocol.rs q9_)
    let (spent0, a0) = (env.day_spent(&u).await?, liquid(&rpc, &ta).await?);
    let hot = sub(&env.root, "hot", 5 * NEAR).await?;
    rpc.top_up(&hot, &ta, &g.public_key(), 8 * NEAR / 10).await?;
    assert_eq!(rpc.gas_key(&ta, &g.public_key()).await?.0, 8 * NEAR / 10);
    assert_eq!((env.day_spent(&u).await?, liquid(&rpc, &ta).await?), (spent0, a0));
    // C1: a V1 fire; the key pays the gas, nothing is charged to the day
    let id = place_buy(&env, &u, NEAR / 10).await?;
    let k0 = rpc.gas_key(&ta, &g.public_key()).await?.0;
    let tally: Value = env.worker.view(&u.account, "get_day").await?.json()?;
    let r = rpc.send(&ta, &g, true, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
    assert_eq!(panic_code(&r), None, "{r}");
    let after: Value = env.worker.view(&u.account, "get_day").await?.json()?;
    assert_eq!(
        after["gas_spent_yocto"], tally["gas_spent_yocto"],
        "a gas key's fire charges no gas to the day"
    );
    // C70-64: its event logs the gas it attached, 300 TGas as the day cap prices gas (x 2e8)
    assert_eq!(logs(&r, "execute")[0]["gas_spend"], (u128::from(300 * TGAS) * 200_000_000).to_string());
    assert!(!logs(&r, "order_filled").is_empty(), "{r}");
    let k1 = rpc.gas_key(&ta, &g.public_key()).await?.0;
    println!("V1 fire: key paid {} yocto; receipts {:?}", k0 - k1, gas_of(&r));
    assert!(k1 < k0);
    // D1 / B7: a device pause is a refusal, the key kept; resume fires again (C70-81: the pause is its own door;
    // `revoke_automation` keeps 1.6.0's meaning, v170_revoke.rs)
    let id = place_buy(&env, &u, NEAR / 10).await?;
    let exp = env.now_ns().await? + 60_000_000_000;
    let r = u
        .device
        .call(&u.account, "execute")
        .args_json(json!({"ops": [{"PauseAutomation": {}}], "client_order_id": "p1", "expires_at_ns": exp.to_string(),
            "max_in_yocto": "0"}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?;
    // C10 reads balances next: every receipt of the pause (its refund to the account) final first
    final_all(&env, &r, &u.account).await?;
    ok(r)?;
    assert!(rpc.key(&ta, &g.public_key().to_string()).await?.is_ok(), "the key is kept");
    // C10: a refused fire costs the account nothing: the key pays its gas (send_tx waits until it is FINAL)
    let (l0, k0) = (liquid(&rpc, &ta).await?, rpc.gas_key(&ta, &g.public_key()).await?.0);
    let r = rpc.send(&ta, &g, true, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
    assert_eq!(panic_code(&r).as_deref(), Some("E_AUTOMATION_RETIRED"));
    let (l1, k1) = (liquid(&rpc, &ta).await?, rpc.gas_key(&ta, &g.public_key()).await?.0);
    // the account pays nothing; on protocol 86 it gains the receiver's share of the burnt gas (C1's reward)
    println!("C10: a refused fire: account {l0} -> {l1} (+{}), key {k0} -> {k1}", l1 as i128 - l0 as i128);
    assert!(l1 >= l0, "C10: the account pays nothing for a refused fire");
    assert!(k1 < k0, "C10: the key pays");
    ok(env.exec(&u.device, &u.account, json!([{"ResumeAutomation": {}}]), "u1", NEAR).await?)?;
    let r = rpc.send(&ta, &g, true, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
    assert_eq!(panic_code(&r), None, "{r}");
    // D5/D6: a rotation retires it; deleted when not in flight, its float burns (<= 1 N). A settle stays live through
    // this rotation and the refill below, so neither door's sweep takes the key
    let live = live_sell(&env, &u, "live").await?;
    let p2 = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    let r = owner(
        &u,
        "owner_set_automation_key",
        json!({"public_key": p2.public_key(), "allowance": NEAR.to_string()}),
    )
    .await?;
    cb.push(own_burn(&r, "automation_set"));
    ok(r)?;
    // A16's allowed case: the current plain key's refill (DeleteKey + AddKey of the live key in one batch, its
    // callback `refill`): the new allowance on chain, the key still current and firing
    let r = owner(
        &u,
        "owner_set_automation_key",
        json!({"public_key": p2.public_key(), "allowance": (2 * NEAR).to_string()}),
    )
    .await?;
    cb.push(own_burn(&r, "automation_set"));
    ok(r)?;
    let k = rpc.key(&ta, &p2.public_key().to_string()).await?.map_err(|e| anyhow::anyhow!("{e}"))?;
    assert_eq!(k["permission"]["FunctionCall"]["allowance"], (2 * NEAR).to_string(), "A16: {k}");
    assert_eq!(automation(&env, &u).await?["current"], p2.public_key().to_string());
    let sk2: CSecretKey = p2.to_string().parse()?;
    let id = place_buy(&env, &u, NEAR / 10).await?;
    let r = rpc.send(&ta, &sk2, false, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
    assert_eq!(panic_code(&r), None, "A16: the refilled key fires: {r}");
    let_settle(&env, live).await?; // the settle has run: nothing holds the key now
                                   // review m1: a call whose gas doesn't pay for a DeleteKey (about 9.2 TGas each, beyond its own) sends none
    ok(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(12)).transact().await?)?;
    assert!(rpc.key(&ta, &g.public_key().to_string()).await?.is_ok(), "not deleted with 12 TGas");
    let r = okr(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
    println!("retry_dead_keys (one delete): {:?}", gas_by_receipt(&r));
    let mut del = vec![own_burn(&r, "relayer_key_deleted")];
    assert!(rpc.key(&ta, &g.public_key().to_string()).await?.is_err(), "deleted");
    // D7 / B11: a retired gas key a stranger funded past 1 N can't be deleted: dead, refused, still a relayer
    let g3 = CSecretKey::from_random(CKeyType::ED25519);
    let r = owner(
        &u,
        "owner_set_automation_key",
        json!({"public_key": wk(&g3), "allowance": "0", "gas_key": true}),
    )
    .await?;
    cb.push(own_burn(&r, "automation_set"));
    ok(r)?;
    let stranger = sub(&env.root, "stranger", 5 * NEAR).await?;
    let ssk: CSecretKey = stranger.secret_key().to_string().parse()?;
    let fund = Action::TransferToGasKey(Box::new(TransferToGasKeyAction {
        public_key: g3.public_key(),
        deposit: Balance::from_yoctonear(NEAR + NEAR / 10),
    }));
    let r = rpc.send(stranger.id().as_str(), &ssk, false, &ta, vec![fund]).await?;
    assert_eq!(panic_code(&r), None, "{r}");
    let p4 = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    let r = owner(
        &u,
        "owner_set_automation_key",
        json!({"public_key": p4.public_key(), "allowance": NEAR.to_string()}),
    )
    .await?;
    cb.push(own_burn(&r, "automation_set"));
    ok(r)?;
    env.worker.fast_forward(120).await?;
    let r = env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?;
    println!("retry_dead_keys (a failed delete): {:?}", gas_by_receipt(&r));
    assert!(r.is_success());
    del.push(own_burn(&r, "relayer_key_deleted"));
    // no-limit sweep §6.9: each callback's own burn stays under what its compiled budget assumes
    println!("own burn (TGas, loading excluded): on_automation_set {cb:?}, on_relayer_key_deleted {del:?}");
    assert!(cb.iter().all(|x| *x <= BURN_AUTOMATION_CB), "raise lib.rs BURN_AUTOMATION_CB: {cb:?}");
    assert!(del.iter().all(|x| *x <= BURN_RELAYER_DELETE_CB), "raise lib.rs BURN_RELAYER_DELETE_CB: {del:?}");
    assert!(rpc.key(&ta, &g3.public_key().to_string()).await?.is_ok(), "above 1 N: not deleted");
    let a = automation(&env, &u).await?;
    let e = a["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["public_key"] == g3.public_key().to_string())
        .cloned();
    assert_eq!(e.map(|k| k["flags"].as_u64().unwrap() & 4), Some(4), "dead: {a}");
    let id = place_buy(&env, &u, NEAR / 10).await?;
    let r = rpc.send(&ta, &g3, true, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
    assert_eq!(panic_code(&r).as_deref(), Some("E_AUTOMATION_RETIRED"));
    Ok(())
}

/// No-limit sweep §6.9 / size feasibility §7: the other fixed callback floors, measured where they run: `init`
/// through today's factory (its fixed 50 TGas, and 70 with an automation key; a gas key at creation needs factory
/// 1.4.0, which passes `lanes`: unit test v170_init_installs_a_gas_key) with `on_init_registered` and
/// `on_automation_set`; `owner_add_key` / `owner_remove_key` with `on_key_added` / `on_key_removed`. Each own burn
/// (loading excluded) stays under what its compiled budget assumes, and init fits the factory's gas.
#[tokio::test]
async fn callback_floors_at_creation_and_keys() -> anyhow::Result<()> {
    let env = Env::new().await?;
    // the legacy kind's fixed init gas (50, 70 with a key) is what this measures: Env sets mainnet's kind
    // (platform, not lazy: review M2), so set the hash with no kind here. Mainnet's kind's init fit, both
    // doors, at the 16 KiB config: v170_platform_create.rs m2_platform_kind_create_fits_init_gas
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": env.code_hash}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let g = CSecretKey::from_random(CKeyType::ED25519);
    let (mut init, mut key) = (vec![], vec![]);
    for (name, automation) in
        [("cf0", Value::Null), ("cf1", json!({"public_key": wk(&g), "allowance": NEAR.to_string()}))]
    {
        let ow = sub(&env.root, name, 30 * NEAR).await?;
        let dsk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
        let r = ow
            .call(env.factory.id(), "create_account")
            .args_json(
                json!({"device_public_key": dsk.public_key(), "caps": caps_json((5 * NEAR, 50 * NEAR)),
                "automation": automation}),
            )
            .deposit(NearToken::from_near(10))
            .gas(CREATE_GAS)
            .transact()
            .await?;
        println!("create_account {name}: {:?}", gas_by_receipt(&r));
        init.push(own_burn(&r, "init_registration"));
        if !automation.is_null() {
            init.push(own_burn(&r, "automation_set"));
        }
        let acc = env.account_for(ow.id()).await?;
        {
            // `init` must fit the deployed factory's fixed gas (factory/src/lib.rs GAS_INIT 50 TGas, GAS_INIT_AUTOMATION
            // 70 with an automation key) at the 2.0 MB size bound: its own burn (this receipt, its batch's other actions
            // included: an upper bound) grown by loading the bigger wasm, plus the gas it attaches: wNEAR's
            // storage_deposit 10 (1.7.0 registers nothing on DCL, DCL240-1), on_init_registered's floor (lib.rs
            // GAS_INIT_REG_CB: loading at 2,000,000 B + 2 + 2 TGas) and, with a key, on_automation_set's (+ 3 + 2)
            let burn = r
                .receipt_outcomes()
                .iter()
                .filter(|o| o.executor_id == acc)
                .map(|o| o.gas_burnt.as_gas())
                .max()
                .unwrap() as f64
                / 1e12;
            let size =
                std::fs::metadata(concat!(env!("CARGO_MANIFEST_DIR"), "/../out/trading_account.wasm"))?.len();
            let at_2mb = burn + (2_000_000u64.saturating_sub(size) * 1_089_295) as f64 / 1e12;
            let load = (35_445_963 + 1_089_295 * 2_000_000u64) as f64 / 1e12;
            let (prepaid, attached) = if automation.is_null() {
                (50.0, 10.0 + load + 4.0)
            } else {
                (70.0, 10.0 + 2.0 * load + 9.0)
            };
            let spare = prepaid - at_2mb - attached;
            println!(
                "init {name}: burn {burn:.2} TGas here, {at_2mb:.2} at 2.0 MB; attaches {attached:.2}; spare in {prepaid} TGas {spare:.2}"
            );
            assert!(
                spare >= 0.5,
                "init {name} no longer fits the factory's {prepaid} TGas at 2.0 MB: {spare:.2} spare"
            );
        }
        ok(r)?;
        let reg: Value = env.worker.view(&acc, "get_init_registration").await?.json()?;
        assert!(reg.to_string().contains("true"), "registered: {reg}");
        if !automation.is_null() {
            let a: Value = env.worker.view(&acc, "get_automation").await?.json()?;
            assert_eq!(a["current"], g.public_key().to_string(), "installed at creation: {a}");
            let u =
                User { owner: ow.clone(), account: acc.clone(), device: ow.clone(), device_sk: dsk.clone() };
            let k = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
            let r = owner(&u, "owner_add_key", json!({"public_key": k.public_key(), "kind": "FunctionCall"}))
                .await?;
            key.push(own_burn(&r, "device_key_added"));
            ok(r)?;
            let r = owner(&u, "owner_remove_key", json!({"public_key": k.public_key()})).await?;
            key.push(own_burn(&r, "device_key_removed"));
            ok(r)?;
        }
    }
    println!("own burn (TGas, loading excluded): init {init:?} (on_init_registered, on_automation_set), keys {key:?}");
    assert!(
        init[0] <= BURN_INIT_REG_CB && init[1] <= BURN_INIT_REG_CB,
        "raise lib.rs BURN_INIT_REG_CB: {init:?}"
    );
    assert!(init[2] <= BURN_AUTOMATION_CB, "raise lib.rs BURN_AUTOMATION_CB: {init:?}");
    assert!(key.iter().all(|x| *x <= BURN_KEY_CB), "raise lib.rs BURN_KEY_CB: {key:?}");
    // B2 (C70-42, CTO 26 Nov): the WP5b rule at creation (a fresh account: no seen ids, no orders, its only state)
    let short: Vec<String> = [
        ("on_init_registered (no key)", init[0], "BURN_INIT_REG_CB"),
        ("on_init_registered (a key)", init[1], "BURN_INIT_REG_CB"),
        ("on_automation_set (at creation)", init[2], "BURN_AUTOMATION_CB"),
    ]
    .into_iter()
    .filter_map(|(what, own, name)| ceiling::two_x_burn(what, own, ("lib.rs", "", name)))
    .collect();
    assert!(short.is_empty(), "short of the 2x rule: {short:#?}");
    Ok(())
}

/// A11 (plan §5.12 rule 8, WP10 review M1): an account at RESERVE converts in the plan's order. A gas key's storage
/// stake (4 lanes: 189 + 332 B, step 0 fact 5) must leave RESERVE (0.05 N): the install is refused while liquid NEAR
/// can't cover it; a plain Transfer of the stake (the hot wallet's first step) makes it pass, and liquid NEAR stays at
/// or above RESERVE after the AddKey lands.
#[tokio::test]
async fn a11_gas_key_storage_at_reserve() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    const RESERVE: u128 = 50_000_000_000_000_000_000_000;
    // lib `install_bytes`: the key's stake (step 0 fact 5) and the account's records of it (INSTALL_RECORD_BYTES 400),
    // plus 32 B per record holding a secp256k1 key (5 + one per lane)
    for (name, kt, lanes) in [
        ("a11e", CKeyType::ED25519, Some(4u128)),
        ("a11s", CKeyType::SECP256K1, Some(4)),
        ("a11p", CKeyType::SECP256K1, None),
        ("a11x", CKeyType::ED25519, Some(16)),
    ] {
        let u = user_final(&env, name, 3 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
        let ta = u.account.to_string();
        let extra = if matches!(kt, CKeyType::SECP256K1) { 32 } else { 0 };
        let bytes = lanes.map_or(187, |n| 189 + 83 * n) + 400 + extra * (5 + lanes.unwrap_or(0));
        let stake = bytes * 10u128.pow(19);
        // the owner (who pays the gas) takes liquid NEAR down to RESERVE + half the stake; every receipt of the
        // creation (init's DCL registration returns 0.4 N) is final first (`user_final`)
        let l0 = liquid(&rpc, &ta).await?;
        let out = l0 - RESERVE - stake / 2;
        let r = owner(
            &u,
            "owner_withdraw",
            json!({"token": null, "amount": out.to_string(), "to": u.owner.id()}),
        )
        .await?;
        final_all(&env, &r, u.owner.id()).await?;
        ok(r)?;
        let l1 = liquid(&rpc, &ta).await?;
        println!("A11 {name}: liquid {l0} -> {l1} yocto (RESERVE {RESERVE}, stake {stake})");
        assert!(l1 >= RESERVE && l1 < RESERVE + stake, "{l1}");
        let g = CSecretKey::from_random(kt);
        let install = match lanes {
            Some(n) => json!({"public_key": wk(&g), "allowance": "0", "gas_key": true, "lanes": n}),
            None => json!({"public_key": wk(&g), "allowance": NEAR.to_string()}),
        };
        fails_with(&owner(&u, "owner_set_automation_key", install.clone()).await?, "E_RESERVE");
        // the hot wallet's plain Transfer of the stake first (rule 8), then the install passes
        let hot = sub(&env.root, &format!("{name}hot"), 2 * NEAR).await?;
        let r = hot.transfer_near(&u.account, NearToken::from_yoctonear(stake)).await?;
        assert!(r.is_success());
        final_all(&env, &r, hot.id()).await?;
        let before = usage(&rpc, &ta).await?;
        let r = owner(&u, "owner_set_automation_key", install).await?;
        final_all(&env, &r, u.owner.id()).await?;
        ok(r)?;
        let a = automation(&env, &u).await?;
        assert_eq!(a["current"], g.public_key().to_string(), "{a}");
        let l2 = liquid(&rpc, &ta).await?;
        let added = usage(&rpc, &ta).await? - before;
        println!(
            "A11 {name}: the install added {added} B of storage (the stake check bounds it at {bytes} B)"
        );
        println!("A11 {name}: after the stake and the AddKey, liquid {l2} yocto");
        assert!(added as u128 <= bytes, "{name}: {added} B past the bound {bytes}");
        assert!(l2 >= RESERVE, "{name}: liquid {l2} below RESERVE");
    }
    Ok(())
}

/// D6 / G18 (step 0 fact 8, read from nearcore's source and not measured until now; WP10 review M1): the gas refund
/// of a fire whose gas key is deleted before the refund lands goes to the account, not to the key. Measured on a
/// plain account with a full-access key (a TA never deletes a key while a fire of it is in flight: rule 6, `d2_d7`):
/// a V1 call with 300 TGas from a gas key, then a DeleteKey of that key, which runs as a local receipt before the
/// refund (two blocks after the call's inclusion). Expected: the account's balance rises by about the refund.
#[tokio::test]
async fn g18_a_refund_after_its_key_is_deleted_lands_on_the_account() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let x = sub(&env.root, "g18", 5 * NEAR).await?;
    let xid = x.id().to_string();
    let xsk: CSecretKey = x.secret_key().to_string().parse()?;
    let g = CSecretKey::from_random(CKeyType::ED25519);
    let key = AccessKey {
        nonce: 0,
        permission: AccessKeyPermission::GasKeyFunctionCall(
            GasKeyInfo { balance: Balance::from_yoctonear(0), num_nonces: 1 },
            FunctionCallPermission {
                allowance: None,
                receiver_id: env.wrap.id().to_string(),
                method_names: vec!["ft_balance_of".into()],
            },
        ),
    };
    let add = Action::AddKey(Box::new(AddKeyAction { public_key: g.public_key(), access_key: key }));
    let fund = Action::TransferToGasKey(Box::new(TransferToGasKeyAction {
        public_key: g.public_key(),
        deposit: Balance::from_yoctonear(NEAR / 2),
    }));
    let r = rpc.send(&xid, &xsk, false, &xid, vec![add, fund]).await?;
    assert_eq!(panic_code(&r), None, "{r}");
    let call = Action::FunctionCall(Box::new(FunctionCallAction {
        method_name: "ft_balance_of".into(),
        args: json!({"account_id": xid}).to_string().into_bytes(),
        gas: near_primitives::gas::Gas::from_gas(300 * TGAS),
        deposit: Balance::from_yoctonear(0),
    }));
    let before = liquid(&rpc, &xid).await?;
    let h1 = rpc.submit(&xid, &g, true, env.wrap.id().as_str(), vec![call]).await?;
    rpc.outcome(&h1, &xid, "INCLUDED").await?;
    let del = Action::DeleteKey(Box::new(DeleteKeyAction { public_key: g.public_key() }));
    let h2 = rpc.submit(&xid, &xsk, false, &xid, vec![del]).await?;
    let (o1, o2) = (rpc.outcome(&h1, &xid, "FINAL").await?, rpc.outcome(&h2, &xid, "FINAL").await?);
    assert_eq!((panic_code(&o1), panic_code(&o2)), (None, None), "{o1} {o2}");
    assert!(rpc.key(&xid, &g.public_key().to_string()).await?.is_err(), "the gas key is gone");
    let after = liquid(&rpc, &xid).await?;
    let burnt: u128 = o1["receipts_outcome"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["outcome"]["gas_burnt"].as_u64().unwrap() as u128)
        .sum::<u128>()
        + o1["transaction_outcome"]["outcome"]["gas_burnt"].as_u64().unwrap() as u128;
    // the call prepaid 300 TGas at max(gas price, 1e9) (protocol 85); the unused part comes back at that price
    let refund = (300 * TGAS as u128 - burnt) * 1_000_000_000;
    println!(
        "G18: liquid {before} -> {after} ({:+} yocto); refund of the call about {refund}; the DeleteKey tx's own fees \
         are paid from the account too",
        after as i128 - before as i128
    );
    assert!(after > before + refund * 9 / 10, "the refund did not land on the account");
    Ok(())
}

/// A18 / D3 (a callback after a revoke, in receipt order; review M1): an install and a revoke (or a pause) in ONE
/// owner transaction, so it runs while the install's AddKey is in flight. A revoke (1.6.0's meaning, C70-81): the key
/// lands but is never current: retired, then deleted by `retry_dead_keys`. A pause: it lands current and inherits the
/// pause: its V1 fire is refused.
#[tokio::test]
async fn a18_d3_a_revoke_while_the_install_is_in_flight() -> anyhow::Result<()> {
    use near_workspaces::operations::Function;
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    for (name, delete) in [("a18", true), ("d3", false)] {
        let u = env.user(name, 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
        let ta = u.account.to_string();
        let g = CSecretKey::from_random(CKeyType::ED25519);
        let set = Function::new("owner_set_automation_key")
            .args_json(json!({"public_key": wk(&g), "allowance": "0", "gas_key": true}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(60));
        let revoke = Function::new(if delete { "owner_revoke_automation" } else { "owner_pause_automation" })
            .args_json(json!({}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(60));
        let r = u.owner.batch(&u.account).call(set).call(revoke).transact().await?;
        assert!(r.is_success(), "{name}: {:?}", r.failures());
        assert!(rpc.key(&ta, &g.public_key().to_string()).await?.is_ok(), "{name}: the AddKey landed");
        let a = automation(&env, &u).await?;
        let flags = a["keys"]
            .as_array()
            .unwrap()
            .iter()
            .find(|k| k["public_key"] == g.public_key().to_string())
            .map(|k| k["flags"].as_u64().unwrap());
        println!("{name}: {a}");
        if delete {
            assert!(a["current"].is_null(), "never current: {a}");
            assert_eq!(flags.map(|f| f & 2), Some(2), "retired: {a}");
            env.worker.fast_forward(120).await?;
            ok(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
            assert!(rpc.key(&ta, &g.public_key().to_string()).await?.is_err(), "deleted");
        } else {
            assert_eq!(a["current"], g.public_key().to_string(), "{a}");
            assert_eq!(flags.map(|f| f & 32), Some(32), "the owner's pause inherited: {a}");
            let hot = sub(&env.root, &format!("hot{name}"), NEAR).await?;
            rpc.top_up(&hot, &ta, &g.public_key(), NEAR / 2).await?;
            let id = place_buy(&env, &u, NEAR / 10).await?;
            let r = rpc.send(&ta, &g, true, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
            assert_eq!(panic_code(&r).as_deref(), Some("E_AUTOMATION_RETIRED"), "{r}");
        }
    }
    Ok(())
}

/// The account's storage usage (final).
async fn usage(rpc: &Rpc, id: &str) -> anyhow::Result<u64> {
    let v = rpc
        .call("query", json!({"request_type": "view_account", "finality": "final", "account_id": id}))
        .await?
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(v["storage_usage"].as_u64().unwrap())
}

/// D2b (plan §5.12): while the account is in flight, past 8 retired keys the oldest is deleted at once (a DeleteKey
/// from the door), the rest wait. Then review m1's door half: once the account settles, a door with retired keys to
/// sweep and the terminal's attach (104 TGas: @nt/trade ownerDoorGasTgas set_automation_key, onboarding.test.ts pins it;
/// 30 before C70-42 B2, which the 2x rule's BURN_AUTOMATION_CB 9 left no delete) deletes only what its gas pays beyond
/// its install's budget (at most MAX_DELETES 4), and its install lands.
#[tokio::test]
async fn d2b_past_eight_retired_keys_the_oldest_goes_at_once() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let u = env.user("d2b", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let ta = u.account.to_string();
    let exists = |k: String| {
        let rpc = &rpc;
        let ta = &ta;
        async move { anyhow::Ok(rpc.key(ta, &k).await?.is_ok()) }
    };
    let mut cur = automation(&env, &u).await?["current"].as_str().map(String::from);
    // a device sell whose settle stays live: the account is in flight, its 100-block window the fallback
    ok(env.exec(&u.device, &u.account, env.buy_ops(NEAR / 10, 1, true), "pre", NEAR).await?)?;
    let live = live_sell(&env, &u, "live").await?;
    let h0 = env.worker.view_block().await?.height();
    let (mut retired, mut deleted): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for _ in 0..11 {
        let k = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
        // the door's sweep, in flight: the oldest retired keys past 8 go
        while retired.len() > 8 {
            deleted.push(retired.remove(0));
        }
        ok(owner(
            &u,
            "owner_set_automation_key",
            json!({"public_key": k.public_key(), "allowance": NEAR.to_string()}),
        )
        .await?)?;
        if let Some(c) = cur.replace(k.public_key().to_string()) {
            retired.push(c);
        }
    }
    let h1 = env.worker.view_block().await?.height();
    println!("D2b: 11 doors in {} blocks; deleted at once {deleted:?}", h1 - h0);
    assert!(h1 - h0 < 100, "still in the settle window: {} blocks", h1 - h0);
    assert!(!deleted.is_empty());
    for k in deleted.iter() {
        assert!(!exists(k.clone()).await?, "D2b: {k} deleted at once");
    }
    for k in retired.iter() {
        assert!(exists(k.clone()).await?, "D2b: {k} waits for the account to settle");
    }
    // m1's door half: settled, 9 retired keys to sweep, a door at the terminal's attach
    let_settle(&env, live).await?;
    let k = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    let r = u
        .owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": k.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(104))
        .transact()
        .await?;
    println!("door at 104 TGas: {:?}", gas_by_receipt(&r));
    ok(r)?;
    assert_eq!(automation(&env, &u).await?["current"], k.public_key().to_string(), "the install landed");
    let mut gone = 0;
    for k in retired.iter() {
        gone += !exists(k.clone()).await? as usize;
    }
    println!("door at 104 TGas: deleted {gone} of {} retired keys", retired.len());
    assert!((1..retired.len()).contains(&gone), "only what its gas pays: {gone}");
    Ok(())
}

/// I7 (plan §5.12): a 1.6.0 install's callback lands on 1.7.0 code. One owner transaction on a 1.6.0 account sends
/// 1.6.0's install (AddKey, then `on_automation_set` with 1.6.0's arguments) and then the hop to this build; the
/// AddKey and the hop's deploy run in the next block, the callback a block later, on the new code: the key is
/// current and fires.
#[tokio::test]
async fn i7_a_160_install_callback_lands_on_170() -> anyhow::Result<()> {
    use near_workspaces::operations::Function;
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let u = env.user("i7", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let ta = u.account.to_string();
    assert_eq!(env.config(&u.account).await?["version"], "1.6.0");
    let v170 = env.deploy_global(out("trading_account")).await?;
    let k = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    let set = Function::new("owner_set_automation_key")
        .args_json(json!({"public_key": k.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(40));
    let hop = Function::new("owner_upgrade")
        .args_json(json!({"code_hash": v170}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(250));
    let r = u.owner.batch(&u.account).call(set).call(hop).transact().await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    // which code ran the callback: its block against the hop's `migrate` (the receipt that installs the code)
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), u.owner.id()).await?;
    let mut height = std::collections::HashMap::new();
    for o in st["receipts_outcome"].as_array().unwrap() {
        let b = rpc
            .call("block", json!({"block_id": o["block_hash"]}))
            .await?
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        height.insert(o["id"].as_str().unwrap().to_string(), b["header"]["height"].as_u64().unwrap());
    }
    let at = |method: &str| {
        st["receipts"].as_array().unwrap().iter().find_map(|x| {
            let acts = x["receipt"]["Action"]["actions"].as_array()?;
            acts.iter()
                .any(|a| a["FunctionCall"]["method_name"] == method)
                .then(|| height[x["receipt_id"].as_str().unwrap()])
        })
    };
    let (cbh, hop_h) =
        (at("on_automation_set").expect("the callback"), at("migrate").expect("the hop's migrate"));
    println!("I7: migrate at block {hop_h}, on_automation_set at {cbh}");
    assert!(cbh > hop_h, "the callback ran after the hop, on 1.7.0 ({cbh} vs {hop_h})");
    let a = automation(&env, &u).await?;
    assert_eq!(a["current"], k.public_key().to_string(), "I7: the 1.6.0 receipt keeps its meaning: {a}");
    assert!(rpc.key(&ta, &k.public_key().to_string()).await?.is_ok());
    let sk: CSecretKey = k.to_string().parse()?;
    let id = place_buy(&env, &u, NEAR / 10).await?;
    let r = rpc.send(&ta, &sk, false, &ta, fire(id, &env.buy_ops(NEAR / 10, 1, true))).await?;
    assert_eq!(panic_code(&r), None, "I7: the key fires on 1.7.0: {r}");
    Ok(())
}

/// Waits on a condition, not a clock: the RPC answers `wait_until: FINAL` once the transaction and every receipt it
/// caused (returns and refunds included) are executed in final blocks, so nothing is still on its way to the account.
async fn final_all(
    env: &Env,
    r: &near_workspaces::result::ExecutionFinalResult,
    signer: &near_workspaces::AccountId,
) -> anyhow::Result<()> {
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), signer).await?;
    anyhow::ensure!(
        st["final_execution_status"] == "FINAL",
        "the transaction's receipts are not all final: {st}"
    );
    Ok(())
}

/// `Env::user`, then waits until every receipt of the creation is final (`final_all`): init's registration returns
/// have landed before a test reads the account's balance.
async fn user_final(env: &Env, name: &str, fund: u128, caps: (u128, u128)) -> anyhow::Result<User> {
    let owner = sub(&env.root, name, fund + 20 * NEAR).await?;
    let device_sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    let r = owner
        .call(env.factory.id(), "create_account")
        .args_json(json!({"device_public_key": device_sk.public_key(), "caps": caps_json(caps)}))
        .deposit(NearToken::from_yoctonear(fund))
        .gas(CREATE_GAS)
        .transact()
        .await?;
    final_all(env, &r, owner.id()).await?;
    ok(r)?;
    let account = env.account_for(owner.id()).await?;
    let device = near_workspaces::Account::from_secret_key(account.clone(), device_sk.clone(), &env.worker);
    Ok(User { owner, account, device, device_sk })
}
