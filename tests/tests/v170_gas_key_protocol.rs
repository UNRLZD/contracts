//! queue-contract Q9 (docs/money-flows/automation-gas.md, design A): the gas-key protocol facts the design rests on, on
//! mainnet's runtime (nearcore 2.14.1, protocol 88; near-sandbox's default for the rest of the suite is 2.13.4,
//! protocol 86, where `burnt_gas_reward` was still 3/10), and the contract's own row: no TA door funds a gas key.
//! Every row starts its own 2.14.1 node (`Env::new_on_sandbox_version`) and asserts protocol 88 first.
//!
//!   cargo test --test v170_gas_key_protocol -- --nocapture                    # this build (contracts/out/)
//!   NT_ACCOUNT_WASM=<parent wasm> cargo test --test v170_gas_key_protocol q9_  # red on the parent (3d860e1d5)
//!
//! The three p88 rows are protocol facts: no contract code runs in them, so no build of ours can make them red.
use integration_tests::v1::*;
use integration_tests::*;
use near_crypto::{KeyType as CKeyType, SecretKey as CSecretKey};
use near_primitives::account::{AccessKey, AccessKeyPermission, FunctionCallPermission, GasKeyInfo};
use near_primitives::action::TransferToGasKeyAction;
use near_primitives::transaction::{Action, AddKeyAction, DeleteKeyAction, FunctionCallAction};
use near_primitives::types::Balance;
use near_workspaces::types::{Gas, NearToken};
use serde_json::{json, Value};

const SANDBOX: &str = "2.14.1";

/// The node runs protocol 88 with `burnt_gas_reward` 0/1 (nearcore 2.14.1 core/parameters/res/runtime_configs/87.yaml:1-7);
/// returns its gas price.
async fn protocol_88(rpc: &Rpc) -> anyhow::Result<u128> {
    let s = rpc.call("status", json!([])).await?.map_err(|e| anyhow::anyhow!("{e}"))?;
    assert_eq!(s["protocol_version"], 88, "the node: {}", s["version"]);
    assert_eq!(s["version"]["version"], SANDBOX);
    let c = rpc
        .call("EXPERIMENTAL_protocol_config", json!({"finality": "final"}))
        .await?
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    assert_eq!(c["runtime_config"]["transaction_costs"]["burnt_gas_reward"], json!([0, 1]));
    let g = rpc.call("gas_price", json!([null])).await?.map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(g["gas_price"].as_str().unwrap().parse()?)
}

/// A plain account `x` (its own full-access key) that adds a 1-lane gas key for `wrap.ft_balance_of` and funds it with
/// `balance` from its own balance (a protocol fact row: no TA involved).
async fn account_with_gas_key(
    env: &Env,
    rpc: &Rpc,
    name: &str,
    balance: u128,
) -> anyhow::Result<(String, CSecretKey, CSecretKey)> {
    let x = sub(&env.root, name, 5 * NEAR).await?;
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
    let mut actions =
        vec![Action::AddKey(Box::new(AddKeyAction { public_key: g.public_key(), access_key: key }))];
    if balance > 0 {
        actions.push(Action::TransferToGasKey(Box::new(TransferToGasKeyAction {
            public_key: g.public_key(),
            deposit: Balance::from_yoctonear(balance),
        })));
    }
    let r = rpc.send(&xid, &xsk, false, &xid, actions).await?;
    assert!(r["status"].get("Failure").is_none(), "{r}");
    assert_eq!(rpc.gas_key(&xid, &g.public_key()).await?.0, balance);
    Ok((xid, xsk, g))
}

fn balance_of(gas: u64, xid: &str) -> Vec<Action> {
    vec![Action::FunctionCall(Box::new(FunctionCallAction {
        method_name: "ft_balance_of".into(),
        args: json!({"account_id": xid}).to_string().into_bytes(),
        gas: near_primitives::gas::Gas::from_gas(gas * TGAS),
        deposit: Balance::from_yoctonear(0),
    }))]
}

/// The account's `amount` (final).
async fn amount(rpc: &Rpc, id: &str) -> anyhow::Result<u128> {
    let v = rpc
        .call("query", json!({"request_type": "view_account", "finality": "final", "account_id": id}))
        .await?
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(v["amount"].as_str().unwrap().parse()?)
}

/// Σ tokens_burnt of a final outcome: the transaction's conversion and every receipt.
fn tokens_burnt(r: &Value) -> u128 {
    let one = |o: &Value| o["outcome"]["tokens_burnt"].as_str().unwrap().parse::<u128>().unwrap();
    one(&r["transaction_outcome"]) + r["receipts_outcome"].as_array().unwrap().iter().map(one).sum::<u128>()
}

/// The first object under `v` named `name`, at any depth.
fn find<'a>(v: &'a Value, name: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(name).or_else(|| m.values().find_map(|x| find(x, name))),
        Value::Array(a) => a.iter().find_map(|x| find(x, name)),
        _ => None,
    }
}

/// nearcore 2.14.1 runtime/runtime/src/verifier.rs:595-600: a gas key whose balance is below the transaction's
/// gas_cost (config.rs:521-534: the conversion's burn at the gas price + the remaining prepaid gas at max(gas price,
/// min_gas_purchase_price 1e9)) is refused `NotEnoughGasKeyBalance` at admission, whatever the account holds: nothing
/// lands, the key, its nonce and the account are untouched. A transaction its balance covers lands.
#[tokio::test]
async fn p88_a_gas_key_below_the_gas_cost_is_refused() -> anyhow::Result<()> {
    let env = Env::new_on_sandbox_version(SANDBOX).await?;
    let rpc = Rpc(env.worker.rpc_addr());
    let price = protocol_88(&rpc).await?;
    let (xid, _, g) = account_with_gas_key(&env, &rpc, "p88a", NEAR / 5).await?;
    let (a0, (k0, n0)) = (amount(&rpc, &xid).await?, rpc.gas_key(&xid, &g.public_key()).await?);
    let (b64, _) = rpc.sign(&xid, &g, true, env.wrap.id().as_str(), balance_of(300, &xid)).await?;
    let e = rpc
        .call("send_tx", json!({"signed_tx_base64": b64, "wait_until": "FINAL"}))
        .await?
        .expect_err("a 300 TGas tx from a 0.2 N gas key is admitted");
    let refused =
        find(&e, "NotEnoughGasKeyBalance").unwrap_or_else(|| panic!("not NotEnoughGasKeyBalance: {e}"));
    let (bal, cost): (u128, u128) =
        (refused["balance"].as_str().unwrap().parse()?, refused["cost"].as_str().unwrap().parse()?);
    let purchase = price.max(1_000_000_000);
    println!("p88 refused: balance {bal}, cost {cost} (gas price {price}, purchase price {purchase})");
    assert_eq!(bal, NEAR / 5, "the key's balance");
    // the 300 TGas prepaid at the purchase price, plus the conversion's and the receipt's fees (well under 0.001 N)
    assert!(
        cost > 300 * TGAS as u128 * purchase && cost < 300 * TGAS as u128 * purchase + NEAR / 1_000,
        "{cost}"
    );
    assert_eq!(rpc.gas_key(&xid, &g.public_key()).await?, (k0, n0), "the key and its nonce untouched");
    assert_eq!(amount(&rpc, &xid).await?, a0, "the account's 5 N is never a fallback");
    let r = rpc.send(&xid, &g, true, env.wrap.id().as_str(), balance_of(150, &xid)).await?;
    assert!(r["status"].get("SuccessValue").is_some(), "a 150 TGas tx the key covers lands: {r}");
    Ok(())
}

/// The key pays only the burn: the prepay leaves the key at admission and the unused part comes back into the key
/// when the receipts finish (2.14.1 lib.rs `new_gas_refund` names the signer key; actions.rs `try_refund_gas_key_balance`).
/// The key's drop equals the outcome's Σ tokens_burnt to the yocto, far under the 0.3 N prepay, and the account's
/// amount does not move.
#[tokio::test]
async fn p88_the_unused_prepay_is_refunded_into_the_key() -> anyhow::Result<()> {
    let env = Env::new_on_sandbox_version(SANDBOX).await?;
    let rpc = Rpc(env.worker.rpc_addr());
    protocol_88(&rpc).await?;
    let (xid, _, g) = account_with_gas_key(&env, &rpc, "p88b", NEAR / 2).await?;
    let (a0, k0) = (amount(&rpc, &xid).await?, rpc.gas_key(&xid, &g.public_key()).await?.0);
    let r = rpc.send(&xid, &g, true, env.wrap.id().as_str(), balance_of(300, &xid)).await?;
    assert!(r["status"].get("SuccessValue").is_some(), "{r}");
    // the refund receipt runs after the call: wait until the key holds it (FINAL waited for the tree)
    let k1 = rpc.gas_key(&xid, &g.public_key()).await?.0;
    let burnt = tokens_burnt(&r);
    println!("p88 refund: key {k0} -> {k1} (paid {}), Σ tokens_burnt {burnt}", k0 - k1);
    assert_eq!(k0 - k1, burnt, "the key paid exactly the burn");
    assert!(k0 - k1 < NEAR / 100, "the unused prepay came back to the key");
    assert_eq!(amount(&rpc, &xid).await?, a0, "the account's amount does not move");
    Ok(())
}

/// nearcore 2.14.1 runtime/runtime/src/access_keys.rs:93-113 (`delete_gas_key`): DeleteKey of a gas key holding
/// <= 1 N (GasKeyInfo::MAX_BALANCE_TO_BURN) burns its balance: it is part of the receipt's tokens_burnt and never
/// reaches the account. Above 1 N the DeleteKey fails `GasKeyBalanceTooHigh` and the key stays with its balance.
#[tokio::test]
async fn p88_delete_key_burns_a_gas_keys_balance() -> anyhow::Result<()> {
    let env = Env::new_on_sandbox_version(SANDBOX).await?;
    let rpc = Rpc(env.worker.rpc_addr());
    protocol_88(&rpc).await?;
    let (xid, xsk, g) = account_with_gas_key(&env, &rpc, "p88c", 3 * NEAR / 10).await?;
    let a0 = amount(&rpc, &xid).await?;
    let del =
        |k: &CSecretKey| vec![Action::DeleteKey(Box::new(DeleteKeyAction { public_key: k.public_key() }))];
    let r = rpc.send(&xid, &xsk, false, &xid, del(&g)).await?;
    assert!(r["status"].get("SuccessValue").is_some(), "{r}");
    assert!(rpc.key(&xid, &g.public_key().to_string()).await?.is_err(), "the gas key is gone");
    let (a1, burnt) = (amount(&rpc, &xid).await?, tokens_burnt(&r));
    println!("p88 delete: amount {a0} -> {a1} (-{}), Σ tokens_burnt {burnt}", a0 - a1);
    assert!(burnt > 3 * NEAR / 10, "the key's 0.3 N is burnt: {burnt}");
    assert_eq!(
        a0 - a1,
        burnt - 3 * NEAR / 10,
        "the account paid only the tx's own fees; the 0.3 N never reached it"
    );
    // above 1 N: refused, the key kept with its balance
    let (x2, xsk2, g2) = account_with_gas_key(&env, &rpc, "p88d", NEAR + NEAR / 10).await?;
    let r = rpc.send(&x2, &xsk2, false, &x2, del(&g2)).await?;
    assert!(r.to_string().contains("GasKeyBalanceTooHigh"), "{r}");
    assert_eq!(rpc.gas_key(&x2, &g2.public_key()).await?.0, NEAR + NEAR / 10, "kept with its balance");
    Ok(())
}

/// queue-contract Q9 (automation-gas.md R1, §10's red-first row): the TA's own doors cannot move its NEAR into a gas
/// key. Red on 3d860e1d5: the device's `FundAutomationGas` and the owner's `owner_fund_automation_gas` each send
/// 0.9 N into the key, which then holds 1.8 N (> 1 N: its DeleteKey would fail `GasKeyBalanceTooHigh`, the key dead).
/// Green: the device op fails to decode, the owner door does not exist, and the key holds only what an outside funder
/// (the platform's top-up service) sent; the revoke's DeleteKey burns that, none of the account's NEAR.
#[tokio::test]
async fn q9_own_doors_cannot_strand() -> anyhow::Result<()> {
    let env = Env::new_on_sandbox_version(SANDBOX).await?;
    let rpc = Rpc(env.worker.rpc_addr());
    protocol_88(&rpc).await?;
    let u = env.user("q9", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let ta = u.account.to_string();
    let g = CSecretKey::from_random(CKeyType::ED25519);
    let owner = |method: &'static str, args: Value| {
        u.owner
            .call(&u.account, method)
            .args_json(args)
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
    };
    ok(owner(
        "owner_set_automation_key",
        json!({"public_key": wk(&g), "allowance": "0", "gas_key": true, "lanes": 4}),
    )
    .await?)?;
    assert_eq!(rpc.gas_key(&ta, &g.public_key()).await?.0, 0, "installed with no funding");
    let device = env
        .exec(
            &u.device,
            &u.account,
            json!([{"FundAutomationGas": {"amount": (9 * NEAR / 10).to_string()}}]),
            "f1",
            NEAR,
        )
        .await?;
    let owner_door =
        owner("owner_fund_automation_gas", json!({"amount": (9 * NEAR / 10).to_string()})).await?;
    println!("q9: key after both doors: {}", rpc.gas_key(&ta, &g.public_key()).await?.0);
    let d = format!("{:?}", device.clone().into_result().err());
    assert!(
        d.contains("Failed to deserialize input from JSON.")
            && d.contains("unknown variant `FundAutomationGas`"),
        "the device op decodes: {d}"
    );
    let o = format!("{:?}", owner_door.clone().into_result().err());
    assert!(o.contains("MethodNotFound"), "the owner door exists: {o}");
    assert_eq!(
        rpc.gas_key(&ta, &g.public_key()).await?.0,
        0,
        "no door moved the account's NEAR into the key"
    );
    // the platform's float, from outside
    let hot = sub(&env.root, "hot", 5 * NEAR).await?;
    rpc.top_up(&hot, &ta, &g.public_key(), 4 * NEAR / 10).await?;
    assert_eq!(rpc.gas_key(&ta, &g.public_key()).await?.0, 4 * NEAR / 10, "only the outside funder's");
    // a revoke (1.6.0's meaning: the slot vacated, its keys deleted) burns that float, deletable (<= 1 N)
    ok(owner("owner_revoke_automation", json!({})).await?)?;
    env.worker.fast_forward(120).await?;
    ok(env.root.call(&u.account, "retry_dead_keys").gas(Gas::from_tgas(100)).transact().await?)?;
    assert!(rpc.key(&ta, &g.public_key().to_string()).await?.is_err(), "the key is deleted");
    Ok(())
}
