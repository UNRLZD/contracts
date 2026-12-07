//! Crates P4 prize landing rows (docs/money-flows/crates-prizes.md §5 "Sandbox"; R1, R3, R4, R16, rule 6,
//! rule 10), on the real mainnet code, each wasm pinned by its code hash:
//! - a NEAR Transfer lands on a 1.5.0 TA (factory 1.2.0 `AK2VXZns…` + the 1.5.0 global code `G2Rfp2PC…` fetched
//!   by `view_global_contract_code`, registry P21) and on a 1.6.0 TA (the published `53kXHafS…`);
//! - the two-action sponsor-token shape (`storage_deposit {registration_only}` + `ft_transfer`) on a fresh TA and
//!   again on the now-registered TA (the deposit comes back), with the real RHEA token code; the rule-10 reroute
//!   into NEAR Intents (`ft_transfer_call`, `msg = owner`);
//! - an NFT `nft_transfer_call` into the real intents.near v0.4.5 (`BtA1BEFN…`, registry P1) with `msg = owner`
//!   (`mt_balance_of` = "1") for a 0x and a 64-hex owner, a 127-byte id landing, a 128-byte id bouncing back to the
//!   sender, and a plain `nft_transfer` to a NEAR owner, with the real Near Tinker Union NFT code.
//!
//! The sends use the shapes services/rewards/src/prizes/shapes.ts builds (methods, arguments, deposits, gas).
use integration_tests::*;
use near_workspaces::operations::Function;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};

const TA_150_HASH: &str = "G2Rfp2PCJrLNSnsknmT2npcMZYje5Zg8fAUL4DPzgmCD";
const TA_160_HASH: &str = "53kXHafSbLaYp8ZNbmgwDnWXrz8DtrpEvvQAHzNmY6Fu";
const FACTORY_120_HASH: &str = "AK2VXZnsFvJgK6XX9y5RoFEx985wq41nL3VEg2cp77dC";
/// intents.near v0.4.5 (near/intents 16d04f6e), `view_code` at block 219,722,503 (registry P1, P23)
const INTENTS_045_HASH: &str = "BtA1BEFNS619KkvXFsgcpQ21Tb5yMm32aaUkn7xNothk";
/// `tinkerunion_nft.enleap.near`, `view_code` at block 219,722,510 (registry P23)
const TINKER_HASH: &str = "HNcQhVoe11JJkHevCtJdNVH16iGLx3NdbwZunyb23aMv";
/// `token.rhealab.near` (ref-finance/rhea-token 78f048e5), `view_code` at block 219,722,589 (registry P23)
const RHEA_HASH: &str = "3XbB1xkQTNFhtizVSCNW5xM9MyuF3AYhFKc8HAPc3pdx";

const EVM_OWNER: &str = "0x925123666a58efc56e5a0ee46138ad6360887848";
const SOL_OWNER: &str = "1b4b2bd4f0b5b4d6a7c2f10c9e8d7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d1e0f";
const NFT: &str = "tinkerunion_nft.enleap.near";
const TOKEN: &str = "token.rhealab.near";

/// `tests/fixtures/<path>`, refused unless it is the pinned mainnet code.
fn pinned(path: &str, hash: &str) -> Vec<u8> {
    let p = format!("{}/fixtures/{path}", env!("CARGO_MANIFEST_DIR"));
    let code = std::fs::read(&p).unwrap_or_else(|_| panic!("{p} missing"));
    assert_eq!(code_hash(&code), hash, "{path} is not the pinned mainnet code");
    code
}

/// The prize wallet's one Transfer, and what the TA received.
async fn near_prize(env: &Env, ta: &AccountId) -> anyhow::Result<()> {
    let prizes = sub(&env.root, "prizes", 5 * NEAR).await?;
    let before = env.near_balance(ta).await?;
    ok(prizes.transfer_near(ta, NearToken::from_yoctonear(NEAR / 2)).await?)?;
    assert_eq!(env.near_balance(ta).await? - before, NEAR / 2, "R1: the TA gets exactly the prize");
    Ok(())
}

/// R1 on 1.5.0: factory 1.2.0 + TA 1.5.0, the pair mainnet ran before 2026-10-01.
#[tokio::test]
async fn p4_r1_near_prize_lands_on_a_1_5_0_ta() -> anyhow::Result<()> {
    let env = Env::new_with(
        Some(pinned("trading_account_v1_5_0.wasm", TA_150_HASH)),
        Some(pinned("intents/factory_1_2_0_mainnet.wasm", FACTORY_120_HASH)),
    )
    .await?;
    let u = env.user("alice", 2 * NEAR, (NEAR, 5 * NEAR)).await?;
    assert_eq!(env.global_hash(&u.account).await?.as_deref(), Some(TA_150_HASH));
    assert_eq!(env.config(&u.account).await?["version"], "1.5.0");
    // the version map's second column: 1.5.0 has no get_owner_auth
    assert!(env.worker.view(&u.account, "get_owner_auth").await.is_err());
    near_prize(&env, &u.account).await
}

/// R1 on 1.6.0 (the live code); its get_owner_auth answers a Named owner with intents_home false.
#[tokio::test]
async fn p4_r1_near_prize_lands_on_a_1_6_0_ta() -> anyhow::Result<()> {
    let env = Env::new_with(Some(pinned("trading_account_v1_6_0.wasm", TA_160_HASH)), None).await?;
    let u = env.user("bob", 2 * NEAR, (NEAR, 5 * NEAR)).await?;
    assert_eq!(env.global_hash(&u.account).await?.as_deref(), Some(TA_160_HASH));
    assert_eq!(env.config(&u.account).await?["version"], "1.6.0");
    let auth: Value = env.worker.view(&u.account, "get_owner_auth").await?.json()?;
    assert_eq!((auth["kind"].clone(), auth["intents_home"].clone()), (json!("Named"), json!(false)));
    near_prize(&env, &u.account).await
}

/// intents.near v0.4.5 at its mainnet id.
async fn install_intents(env: &Env) -> anyhow::Result<Contract> {
    let c = install_code(&env.worker, "intents.near", &pinned("p4/intents_v0_4_5.wasm", INTENTS_045_HASH))
        .await?;
    ok(c
        .call("new")
        .args_json(json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()}, "roles": {}}}))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    Ok(c)
}

async fn mt_balance(intents: &Contract, owner: &str, token: &str) -> anyhow::Result<String> {
    Ok(intents
        .view("mt_balance_of")
        .args_json(json!({"account_id": owner, "token_id": token}))
        .await?
        .json()?)
}

async fn storage_min(env: &Env, token: &AccountId) -> anyhow::Result<u128> {
    let b: Value = env.worker.view(token, "storage_balance_bounds").args_json(json!({})).await?.json()?;
    Ok(b["min"].as_str().unwrap().parse()?)
}

/// The sponsor-token shape (shapes.ts): one transaction, two actions on the token.
async fn ft_prize(
    sponsors: &Account,
    token: &AccountId,
    register: &str,
    min: u128,
    last: Function,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(sponsors
        .batch(token)
        .call(
            Function::new("storage_deposit")
                .args_json(json!({"account_id": register, "registration_only": true}))
                .deposit(NearToken::from_yoctonear(min))
                .gas(Gas::from_tgas(10)),
        )
        .call(last)
        .transact()
        .await?)
}

fn ft_transfer(to: &str, amount: u128, memo: &str) -> Function {
    Function::new("ft_transfer")
        .args_json(json!({"receiver_id": to, "amount": amount.to_string(), "memo": memo}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(20))
}

/// R3, R4, rule 5: storage_deposit + ft_transfer on a fresh TA (registers it), then on the registered TA (the
/// deposit comes back); rule 10: the reroute into NEAR Intents credits `msg`.
#[tokio::test]
async fn p4_r3_r4_sponsor_token_two_actions_and_intents_reroute() -> anyhow::Result<()> {
    let env = Env::new_with(Some(pinned("trading_account_v1_6_0.wasm", TA_160_HASH)), None).await?;
    let u = env.user("carol", 2 * NEAR, (NEAR, 5 * NEAR)).await?;
    let sponsors = sub(&env.root, "sponsors", 10 * NEAR).await?;
    let token = install_code(&env.worker, TOKEN, &pinned("p4/rhea_token.wasm", RHEA_HASH)).await?;
    let supply: u128 = 1_000_000 * 10u128.pow(18);
    ok(token
        .call("new_default_meta")
        .args_json(json!({"owner_id": sponsors.id(), "total_supply": supply.to_string()}))
        .transact()
        .await?)?;
    let min = storage_min(&env, token.id()).await?;
    assert_eq!(min, 1_250_000_000_000_000_000_000, "registry P8: RHEA min 1.25e21");
    let ta = u.account.to_string();
    let reg: Value = env
        .worker
        .view(token.id(), "storage_balance_of")
        .args_json(json!({"account_id": ta}))
        .await?
        .json()?;
    assert!(reg.is_null(), "the TA starts unregistered");

    let amount: u128 = 25 * 10u128.pow(18);
    let b0 = sponsors.view_account().await?.balance.as_yoctonear();
    ok(ft_prize(&sponsors, token.id(), &ta, min, ft_transfer(&ta, amount, "crate p4:0")).await?)?;
    let b1 = sponsors.view_account().await?.balance.as_yoctonear();
    assert_eq!(env.ft_balance(token.id(), &u.account).await?, amount, "R3: registered and paid in one tx");
    ok(ft_prize(&sponsors, token.id(), &ta, min, ft_transfer(&ta, amount, "crate p4:1")).await?)?;
    let b2 = sponsors.view_account().await?.balance.as_yoctonear();
    assert_eq!(env.ft_balance(token.id(), &u.account).await?, 2 * amount, "R4: the transfer lands");
    // signed: the first send's unused-gas refund lands after b1 is read (sandbox: second = -3.07e22)
    let (first, second) = (b0 as i128 - b1 as i128, b1 as i128 - b2 as i128);
    println!("sponsor cost: fresh TA {first} yocto, registered TA {second} yocto (min {min})");
    assert!(first > min as i128, "the first send paid the registration");
    assert!(second < (min / 2) as i128, "R4: registration_only refunded the second deposit");
    let held: Value = env
        .worker
        .view(token.id(), "storage_balance_of")
        .args_json(json!({"account_id": ta}))
        .await?
        .json()?;
    assert_eq!(held["total"], json!(min.to_string()), "R4: the token holds one registration, not two");

    // rule 10 reroute to an Intents home: storage for intents.near + ft_transfer_call, msg = the owner
    let intents = install_intents(&env).await?;
    let call = Function::new("ft_transfer_call")
        .args_json(json!({"receiver_id": "intents.near", "amount": amount.to_string(), "memo": "crate p4:2", "msg": EVM_OWNER}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100));
    let r = ft_prize(&sponsors, token.id(), "intents.near", min, call).await?;
    assert!(r.receipt_failures().is_empty(), "reroute failed: {:?}", r.receipt_failures());
    assert_eq!(mt_balance(&intents, EVM_OWNER, &format!("nep141:{TOKEN}")).await?, amount.to_string());
    Ok(())
}

/// The sponsor wallet's NFT send (shapes.ts), at the collection's gas (100 TGas, the floor).
async fn nft_send(sponsors: &Account, method: &str, args: Value) -> anyhow::Result<ExecutionFinalResult> {
    Ok(sponsors
        .call(&NFT.parse()?, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)
}

async fn nft_owner(env: &Env, id: &str) -> anyhow::Result<Value> {
    let t: Value =
        env.worker.view(&NFT.parse()?, "nft_token").args_json(json!({"token_id": id})).await?.json()?;
    Ok(t["owner_id"].clone())
}

/// Rule 6, R10-R13, R16, P3: `nft_transfer_call {receiver_id: "intents.near", token_id, msg: owner}` credits the
/// owner's NEAR Intents balance with `nep171:<contract>:<id>` = 1; a 128-byte id bounces back to the sender; a NEAR
/// owner gets a plain `nft_transfer`.
#[tokio::test]
async fn p4_rule6_nft_into_intents_msg_owner_and_the_127_byte_bound() -> anyhow::Result<()> {
    let env = Env::new_with(Some(pinned("trading_account_v1_6_0.wasm", TA_160_HASH)), None).await?;
    let intents = install_intents(&env).await?;
    let sponsors = sub(&env.root, "sponsors", 20 * NEAR).await?;
    let alice = sub(&env.root, "alice", NEAR).await?;
    let nft = install_code(&env.worker, NFT, &pinned("p4/tinkerunion_nft.wasm", TINKER_HASH)).await?;
    ok(nft.call("new_default_meta").args_json(json!({"owner_id": nft.id()})).transact().await?)?;
    let id127 = "a".repeat(127);
    let id128 = "b".repeat(128);
    for id in ["1", "2", "3", id127.as_str(), id128.as_str()] {
        let r = nft
            .call("nft_mint")
            .args_json(json!({"token_id": id, "metadata": {"title": "p4"}, "receiver_id": sponsors.id()}))
            .deposit(NearToken::from_millinear(100))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?;
        assert!(r.is_success(), "mint {}: {:?}", id.len(), r.clone().into_result().err());
        assert_eq!(nft_owner(&env, id).await?, json!(sponsors.id()));
    }

    // a 0x owner (EVM-signed, passkey, eth-implicit) and a 64-hex Solana-signed owner: msg = owner
    for (id, owner) in [("1", EVM_OWNER), ("2", SOL_OWNER), (id127.as_str(), EVM_OWNER)] {
        let r = nft_send(
            &sponsors,
            "nft_transfer_call",
            json!({"receiver_id": "intents.near", "token_id": id, "msg": owner}),
        )
        .await?;
        println!("nft_transfer_call id {} bytes: gas burnt {} gas", id.len(), r.total_gas_burnt.as_gas());
        assert!(r.receipt_failures().is_empty(), "id {}: {:?}", id.len(), r.receipt_failures());
        assert!(r.json::<bool>()?, "nft_transfer_call returns true when it stays transferred");
        assert_eq!(nft_owner(&env, id).await?, json!("intents.near"));
        assert_eq!(
            mt_balance(&intents, owner, &format!("nep171:{NFT}:{id}")).await?,
            "1",
            "P3: credited to msg"
        );
        assert_eq!(mt_balance(&intents, sponsors.id().as_str(), &format!("nep171:{NFT}:{id}")).await?, "0");
    }

    // R16: a 128-byte id: intents.near refuses it and the NFT comes back to the sender
    let r = nft_send(
        &sponsors,
        "nft_transfer_call",
        json!({"receiver_id": "intents.near", "token_id": id128, "msg": EVM_OWNER}),
    )
    .await?;
    assert!(!r.receipt_failures().is_empty(), "intents.near must refuse a 128-byte id");
    assert!(!r.json::<bool>()?, "the resolve reports it not transferred");
    assert_eq!(nft_owner(&env, &id128).await?, json!(sponsors.id()), "R16: back in stock");
    assert_eq!(mt_balance(&intents, EVM_OWNER, &format!("nep171:{NFT}:{id128}")).await?, "0");

    // R8, R9: a NEAR owner gets a plain nft_transfer
    ok(nft_send(&sponsors, "nft_transfer", json!({"receiver_id": alice.id(), "token_id": "3"})).await?)?;
    assert_eq!(nft_owner(&env, "3").await?, json!(alice.id()));
    Ok(())
}
