//! TA 1.7.0 step 0 (docs/contracts/ta-final-plan.md §5.12, docs/money-flows/247-fire-gas.md §4d): the seven NEP-611
//! gas-key facts WP10 rests on, measured with real TESTNET transactions.
//!
//! near-workspaces can't sign with a gas key (it builds TransactionV0 only), so every tx here is built and signed with
//! near-primitives / near-crypto =0.37.4 (the versions Cargo.toml pins; 0.37.4 == nearcore 2.13.4 == mainnet protocol
//! 86, and the TransactionV1 / TransactionNonce / NonceMode layout is byte-identical in nearcore 2.14.0-rc.3, testnet
//! protocol 87) and sent with `send_tx`.
//!
//! Accounts: two throwaway subaccounts of ntt-fund5 (contracts/.keys/ntt-fund5.json), a "TA stand-in" holding the
//! existing gas_burner mock (contracts/out/gas_burner.wasm) and a "stranger". Their keys go to
//! contracts/.keys/gk-step0.json (gitignored) and are never printed. Both accounts are deleted back to ntt-fund5 at
//! the end. No mainnet account is touched.
//!
//!   cargo test --test gas_key_step0 -- --ignored step0_live --nocapture     # sends the txs, writes the fixture
//!   cargo test --test gas_key_step0 -- --ignored step0_recheck --nocapture  # re-reads every recorded tx on testnet
//!   cargo test --test gas_key_step0                                         # offline: the facts + V1 byte vectors
//!
//! Fixture: contracts/tests/fixtures/gas-key-step0/testnet.json.
use base64::Engine;
use integration_tests::{out, NEAR, TGAS};
use near_crypto::{KeyType, PublicKey, SecretKey};
use near_primitives::account::{AccessKey, AccessKeyPermission, FunctionCallPermission, GasKeyInfo};
use near_primitives::action::{TransferToGasKeyAction, WithdrawFromGasKeyAction};
use near_primitives::hash::CryptoHash;
use near_primitives::transaction::{
    Action, AddKeyAction, CreateAccountAction, DeleteAccountAction, DeleteKeyAction, DeployContractAction,
    FunctionCallAction, NonceMode, SignedTransaction, Transaction, TransactionNonce, TransactionV0,
    TransactionV1, TransferAction,
};
use near_primitives::types::{AccountId, Balance};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::time::Duration;

const RPC: &str = "https://test.rpc.fastnear.com";
const RPC_FALLBACK: &str = "https://rpc.testnet.near.org";
const NEARDATA: &str = "https://testnet.neardata.xyz";
const PAYER_KEY: &str = "ntt-fund5";
const FIXTURE: &str = "fixtures/gas-key-step0/testnet.json";
/// the gas_burner methods the gas keys may call (receiver = the account itself, like `execute_order` on a TA)
const METHODS: [&str; 2] = ["ft_balance_of", "ft_transfer_call"];

fn manifest(p: &str) -> String {
    format!("{}/{p}", env!("CARGO_MANIFEST_DIR"))
}

fn yocto(n: f64) -> u128 {
    (n * 1e6) as u128 * (NEAR / 1_000_000)
}

fn bal(y: u128) -> Balance {
    Balance::from_yoctonear(y)
}

fn u128_of(v: &Value) -> u128 {
    match v {
        Value::String(s) => s.parse().unwrap_or_else(|_| panic!("not a u128: {s}")),
        Value::Number(n) => n.as_u64().unwrap() as u128,
        _ => panic!("not a u128: {v}"),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// RPC

struct Rpc {
    http: reqwest::Client,
    last: std::sync::Mutex<std::time::Instant>,
    /// testnet (with the public fallback) or a sandbox node
    url: Option<String>,
}

impl Rpc {
    fn new() -> Self {
        Rpc {
            http: reqwest::Client::builder().timeout(Duration::from_secs(60)).build().unwrap(),
            last: std::sync::Mutex::new(std::time::Instant::now() - Duration::from_secs(1)),
            url: None,
        }
    }

    /// testnet reads at `final`; a sandbox reads `optimistic` (its final head lags a block or two behind a tx)
    fn fin(&self) -> &'static str {
        if self.url.is_some() {
            "optimistic"
        } else {
            "final"
        }
    }

    fn at(url: String) -> Self {
        Rpc { url: Some(url), ..Rpc::new() }
    }

    async fn pace(&self) {
        let wait = {
            let mut l = self.last.lock().unwrap();
            let next = *l + Duration::from_millis(250);
            let now = std::time::Instant::now();
            let w = next.saturating_duration_since(now);
            *l = now.max(next);
            w
        };
        tokio::time::sleep(wait).await;
    }

    /// Ok(result) or Err(the JSON-RPC `error` object, verbatim). Retries transport errors and 429s only.
    async fn call(&self, method: &str, params: Value) -> anyhow::Result<Result<Value, Value>> {
        let body = json!({"jsonrpc": "2.0", "id": "gk0", "method": method, "params": params});
        let mut last_err = String::new();
        for attempt in 0..8u64 {
            self.pace().await;
            let url = match &self.url {
                Some(u) => u.as_str(),
                None if attempt >= 4 => RPC_FALLBACK,
                None => RPC,
            };
            match self.http.post(url).json(&body).send().await {
                Ok(r) if r.status().as_u16() == 429 || r.status().is_server_error() => {
                    last_err = format!("{url} HTTP {}", r.status());
                    tokio::time::sleep(Duration::from_millis(1500 * (attempt + 1))).await;
                }
                Ok(r) => {
                    let v: Value = r.json().await?;
                    if let Some(e) = v.get("error") {
                        return Ok(Err(e.clone()));
                    }
                    return Ok(Ok(v["result"].clone()));
                }
                Err(e) => {
                    last_err = format!("{url}: {e}");
                    tokio::time::sleep(Duration::from_millis(1500 * (attempt + 1))).await;
                }
            }
        }
        anyhow::bail!("{method}: {last_err}")
    }

    async fn ok(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        match self.call(method, params).await? {
            Ok(v) => Ok(v),
            Err(e) => anyhow::bail!("{method}: {e}"),
        }
    }

    async fn query(&self, params: Value) -> anyhow::Result<Result<Value, Value>> {
        let r = self.call("query", params).await?;
        // view errors come back as a result with an `error` string on some nodes
        Ok(match r {
            Ok(v) if v.get("error").is_some() => Err(v),
            x => x,
        })
    }

    async fn account(&self, id: &str) -> anyhow::Result<Value> {
        match self
            .query(json!({"request_type": "view_account", "finality": self.fin(), "account_id": id}))
            .await?
        {
            Ok(v) => Ok(v),
            Err(e) => anyhow::bail!("view_account {id}: {e}"),
        }
    }

    async fn key(&self, id: &str, pk: &PublicKey) -> anyhow::Result<Result<Value, Value>> {
        self.query(json!({"request_type": "view_access_key", "finality": self.fin(), "account_id": id,
            "public_key": pk.to_string()}))
            .await
    }

    async fn gas_nonces(&self, id: &str, pk: &PublicKey) -> anyhow::Result<Vec<u64>> {
        let v = self
            .query(json!({"request_type": "view_gas_key_nonces", "finality": self.fin(), "account_id": id,
                "public_key": pk.to_string()}))
            .await?
            .map_err(|e| anyhow::anyhow!("view_gas_key_nonces: {e}"))?;
        Ok(v["nonces"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap()).collect())
    }

    async fn final_block(&self) -> anyhow::Result<(CryptoHash, u64)> {
        let b = self.ok("block", json!({"finality": self.fin()})).await?;
        Ok((b["header"]["hash"].as_str().unwrap().parse().unwrap(), b["header"]["height"].as_u64().unwrap()))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// signing

/// One signing key on one account: a plain key (V0, one nonce) or a gas key (V1, a nonce per lane).
struct Signer {
    account: AccountId,
    sk: SecretKey,
    nonces: Vec<u64>,
    gas_key: bool,
}

impl Signer {
    fn pk(&self) -> PublicKey {
        self.sk.public_key()
    }
}

#[derive(Default)]
struct Rec {
    txs: Vec<Value>,
    refused: Vec<Value>,
    vectors: Vec<Value>,
    /// V0 txs carrying TransferToGasKey (the top-up service's encoder pins to these)
    v0_vectors: Vec<Value>,
    facts: Map<String, Value>,
    views: Map<String, Value>,
}

fn encode(stx: &SignedTransaction) -> String {
    base64::engine::general_purpose::STANDARD.encode(borsh::to_vec(stx).unwrap())
}

fn build(
    s: &mut Signer,
    lane: u16,
    receiver: &AccountId,
    block_hash: CryptoHash,
    actions: Vec<Action>,
) -> SignedTransaction {
    let tx = if s.gas_key {
        let nonce = s.nonces[lane as usize] + 1;
        Transaction::V1(TransactionV1 {
            signer_id: s.account.clone(),
            public_key: s.pk(),
            nonce: TransactionNonce::from_nonce_and_index(nonce, lane),
            receiver_id: receiver.clone(),
            block_hash,
            actions,
            nonce_mode: NonceMode::Monotonic,
        })
    } else {
        let nonce = s.nonces[0] + 1;
        Transaction::V0(TransactionV0 {
            signer_id: s.account.clone(),
            public_key: s.pk(),
            nonce,
            receiver_id: receiver.clone(),
            block_hash,
            actions,
        })
    };
    let (h, _) = tx.get_hash_and_size();
    SignedTransaction::new(s.sk.sign(h.as_ref()), tx)
}

/// Outcome of one send: `Ok(final tx result)` or `Err(rpc error)` when the tx was refused before inclusion.
struct Sent {
    hash: String,
    res: Result<Value, Value>,
}

impl Sent {
    fn ok(&self) -> &Value {
        self.res.as_ref().unwrap_or_else(|e| panic!("{} refused: {e}", self.hash))
    }
    fn err(&self) -> &Value {
        match &self.res {
            Err(e) => e,
            Ok(_) => panic!("{} was accepted, expected a refusal", self.hash),
        }
    }
    /// the tx's final status (`{"SuccessValue": ..}` or `{"Failure": ..}`)
    fn status(&self) -> &Value {
        &self.ok()["status"]
    }
    fn success(&self) -> bool {
        self.status().get("Failure").is_none()
    }
    fn tokens_burnt(&self) -> u128 {
        let r = self.ok();
        let mut t = u128_of(&r["transaction_outcome"]["outcome"]["tokens_burnt"]);
        for o in r["receipts_outcome"].as_array().unwrap() {
            t += u128_of(&o["outcome"]["tokens_burnt"]);
        }
        t
    }
}

async fn send(
    rpc: &Rpc,
    rec: &mut Rec,
    step: &str,
    s: &mut Signer,
    lane: u16,
    receiver: &AccountId,
    actions: Vec<Action>,
) -> anyhow::Result<Sent> {
    let (block_hash, _) = rpc.final_block().await?;
    let funds_gas_key = actions.iter().any(|a| matches!(a, Action::TransferToGasKey(_)));
    let stx = build(s, lane, receiver, block_hash, actions);
    let hash = stx.get_hash().to_string();
    let b64 = encode(&stx);
    let kind = if s.gas_key { "V1" } else { "V0" };
    let res = match rpc.call("send_tx", json!({"signed_tx_base64": b64, "wait_until": "FINAL"})).await? {
        Ok(v) => Ok(v),
        Err(e) if e.to_string().contains("TIMEOUT") => {
            // the tx is in; wait for it by hash
            let mut got = Err(e.clone());
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_secs(3)).await;
                if let Ok(v) = rpc
                    .call("tx", json!({"tx_hash": hash, "sender_account_id": s.account.as_str(), "wait_until": "FINAL"}))
                    .await?
                {
                    got = Ok(v);
                    break;
                }
            }
            got
        }
        Err(e) => Err(e),
    };
    match &res {
        Ok(v) => {
            if s.gas_key {
                s.nonces[lane as usize] += 1;
            } else {
                s.nonces[0] += 1;
            }
            let failures: Vec<Value> = v["receipts_outcome"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|o| o["outcome"]["status"].get("Failure").is_some())
                .map(|o| o["outcome"]["status"]["Failure"].clone())
                .collect();
            let t = json!({
                "step": step, "hash": hash, "kind": kind, "signer": s.account.as_str(),
                "public_key": s.pk().to_string(), "nonce_index": if s.gas_key { json!(lane) } else { Value::Null },
                "receiver": receiver.as_str(), "block_hash": v["transaction_outcome"]["block_hash"],
                "status": v["status"], "receipt_failures": failures,
                "explorer": format!("https://testnet.nearblocks.io/txns/{hash}"),
            });
            println!("{step}: {hash} {kind} success={}", v["status"].get("Failure").is_none());
            rec.txs.push(t);
            if s.gas_key {
                rec.vectors.push(json!({"step": step, "hash": hash, "signed_tx_base64": b64}));
            } else if funds_gas_key {
                rec.v0_vectors.push(json!({"step": step, "hash": hash, "signed_tx_base64": b64}));
            }
        }
        Err(e) => {
            println!("{step}: refused before inclusion ({kind})");
            rec.refused.push(json!({
                "step": step, "local_hash": hash, "kind": kind, "signer": s.account.as_str(),
                "public_key": s.pk().to_string(), "nonce_index": if s.gas_key { json!(lane) } else { Value::Null },
                "rpc_error": e, "rpc_error_string": e.to_string(), "signed_tx_base64": b64,
            }));
        }
    }
    Ok(Sent { hash, res })
}

fn fc(method: &str, tgas: u64) -> Action {
    Action::FunctionCall(Box::new(FunctionCallAction {
        method_name: method.into(),
        args: if method == "ft_balance_of" {
            br#"{"account_id":"a.testnet"}"#.to_vec()
        } else {
            br#"{"receiver_id":"a.testnet","amount":"1","msg":""}"#.to_vec()
        },
        gas: near_primitives::gas::Gas::from_gas(tgas * TGAS),
        deposit: bal(0),
    }))
}

fn gas_key(num_nonces: u16, receiver: &AccountId, allowance: Option<u128>) -> AccessKey {
    AccessKey {
        nonce: 0,
        permission: AccessKeyPermission::GasKeyFunctionCall(
            GasKeyInfo { balance: bal(0), num_nonces },
            FunctionCallPermission {
                allowance: allowance.map(bal),
                receiver_id: receiver.to_string(),
                method_names: METHODS.iter().map(|m| m.to_string()).collect(),
            },
        ),
    }
}

fn plain_fc_key(receiver: &AccountId, allowance: u128) -> AccessKey {
    AccessKey {
        nonce: 0,
        permission: AccessKeyPermission::FunctionCall(FunctionCallPermission {
            allowance: Some(bal(allowance)),
            receiver_id: receiver.to_string(),
            method_names: METHODS.iter().map(|m| m.to_string()).collect(),
        }),
    }
}

fn add_key(pk: &PublicKey, k: AccessKey) -> Action {
    Action::AddKey(Box::new(AddKeyAction { public_key: pk.clone(), access_key: k }))
}

fn del_key(pk: &PublicKey) -> Action {
    Action::DeleteKey(Box::new(DeleteKeyAction { public_key: pk.clone() }))
}

fn fund(pk: &PublicKey, y: u128) -> Action {
    Action::TransferToGasKey(Box::new(TransferToGasKeyAction { public_key: pk.clone(), deposit: bal(y) }))
}

fn withdraw(pk: &PublicKey, y: u128) -> Action {
    Action::WithdrawFromGasKey(Box::new(WithdrawFromGasKeyAction { public_key: pk.clone(), amount: bal(y) }))
}

async fn key_balance(rpc: &Rpc, id: &str, pk: &PublicKey) -> anyhow::Result<u128> {
    let v = rpc.key(id, pk).await?.map_err(|e| anyhow::anyhow!("view_access_key: {e}"))?;
    let p = &v["permission"];
    let g = p
        .get("GasKeyFunctionCall")
        .or_else(|| p.get("GasKeyFullAccess"))
        .ok_or_else(|| anyhow::anyhow!("not a gas key: {v}"))?;
    Ok(u128_of(&g["balance"]))
}

async fn amount(rpc: &Rpc, id: &str) -> anyhow::Result<(u128, u64)> {
    let a = rpc.account(id).await?;
    Ok((u128_of(&a["amount"]), a["storage_usage"].as_u64().unwrap()))
}

async fn signer_from_chain(
    rpc: &Rpc,
    account: &AccountId,
    sk: SecretKey,
    gas_key: bool,
) -> anyhow::Result<Signer> {
    let pk = sk.public_key();
    let nonces = if gas_key {
        rpc.gas_nonces(account.as_str(), &pk).await?
    } else {
        let v = rpc.key(account.as_str(), &pk).await?.map_err(|e| anyhow::anyhow!("view_access_key: {e}"))?;
        vec![v["nonce"].as_u64().unwrap()]
    };
    Ok(Signer { account: account.clone(), sk, nonces, gas_key })
}

fn read_key(name: &str) -> anyhow::Result<(AccountId, SecretKey)> {
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(manifest(&format!("../.keys/{name}.json")))?)?;
    Ok((v["account_id"].as_str().unwrap().parse()?, v["private_key"].as_str().unwrap().parse()?))
}

// ---------------------------------------------------------------------------------------------------------------
// the live run

#[tokio::test]
#[ignore]
async fn step0_live() -> anyhow::Result<()> {
    let rpc = Rpc::new();
    let mut rec = Rec::default();

    // 0. the network, as it is now
    let status = rpc.ok("status", json!([])).await?;
    let pcfg = rpc.ok("EXPERIMENTAL_protocol_config", json!({"finality": "final"})).await?;
    let gas_price = rpc.ok("gas_price", json!([null])).await?;
    let rc = &pcfg["runtime_config"];
    let network = json!({
        "chain_id": status["chain_id"], "protocol_version": status["protocol_version"],
        "node_version": status["version"], "rpc": RPC,
        "gas_price": gas_price["gas_price"], "min_gas_purchase_price": rc["min_gas_purchase_price"],
        "burnt_gas_reward": rc["transaction_costs"]["burnt_gas_reward"],
        "storage_amount_per_byte": rc["storage_amount_per_byte"],
        "num_extra_bytes_record": rc["transaction_costs"]["storage_usage_config"]["num_extra_bytes_record"],
        "crates": {"near-primitives": "=0.37.4", "near-crypto": "=0.37.4"},
    });
    assert_eq!(status["chain_id"], "testnet", "testnet only");
    println!("testnet protocol {} node {}", status["protocol_version"], status["version"]["version"]);

    let (payer_id, payer_sk) = read_key(PAYER_KEY)?;
    assert!(payer_id.as_str().ends_with(".testnet"), "testnet payer only");
    let (payer_before, _) = amount(&rpc, payer_id.as_str()).await?;
    let mut payer = signer_from_chain(&rpc, &payer_id, payer_sk, false).await?;

    // throwaway keys, saved before anything is created (gitignored; never printed)
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let ta: AccountId = format!("gk0t{ts}.{payer_id}").parse()?;
    let st: AccountId = format!("gk0s{ts}.{payer_id}").parse()?;
    let names = ["ta_full", "st_full", "g1", "g2", "c1", "gl1", "gl16", "gn"];
    let keys: HashMap<&str, SecretKey> =
        names.iter().map(|n| (*n, SecretKey::from_random(KeyType::ED25519))).collect();
    let mut kf = Map::new();
    kf.insert("ta".into(), json!(ta.as_str()));
    kf.insert("stranger".into(), json!(st.as_str()));
    for n in names {
        kf.insert(n.into(), json!(keys[n].to_string()));
    }
    std::fs::write(manifest("../.keys/gk-step0.json"), serde_json::to_string_pretty(&Value::Object(kf))?)?;
    let pk = |n: &str| keys[n].public_key();

    // the TA stand-in (code = gas_burner) and the stranger
    let code = out("gas_burner");
    let code_sha = integration_tests::code_hash(&code);
    let acct = |near: u128, k: &PublicKey| {
        vec![
            Action::CreateAccount(CreateAccountAction {}),
            Action::Transfer(TransferAction { deposit: bal(near) }),
            add_key(k, AccessKey { nonce: 0, permission: AccessKeyPermission::FullAccess }),
        ]
    };
    let r = send(
        &rpc,
        &mut rec,
        "setup: create TA stand-in",
        &mut payer,
        0,
        &ta,
        acct(yocto(2.5), &pk("ta_full")),
    )
    .await?;
    assert!(r.success());
    let r =
        send(&rpc, &mut rec, "setup: create stranger", &mut payer, 0, &st, acct(yocto(1.6), &pk("st_full")))
            .await?;
    assert!(r.success());
    let mut ta_full = signer_from_chain(&rpc, &ta, keys["ta_full"].clone(), false).await?;
    let mut st_full = signer_from_chain(&rpc, &st, keys["st_full"].clone(), false).await?;
    let r = send(
        &rpc,
        &mut rec,
        "setup: deploy gas_burner on the TA stand-in",
        &mut ta_full,
        0,
        &ta,
        vec![Action::DeployContract(DeployContractAction { code })],
    )
    .await?;
    assert!(r.success());

    // ---- fact 1 (part a) + fact 5: install, allowance, storage per lane
    let (_, s0) = amount(&rpc, ta.as_str()).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f1: AddKey gas key WITH an FC allowance",
        &mut ta_full,
        0,
        &ta,
        vec![add_key(&pk("g1"), gas_key(4, &ta, Some(yocto(0.25))))],
    )
    .await?;
    let f1_allowance_refused = r.res.is_err() || !r.success();
    let f1_allowance_error = match &r.res {
        Err(e) => e.to_string(),
        Ok(v) => v["status"].to_string(),
    };
    let r = send(
        &rpc,
        &mut rec,
        "f1/f5: AddKey gas key, 4 lanes, allowance None",
        &mut ta_full,
        0,
        &ta,
        vec![add_key(&pk("g1"), gas_key(4, &ta, None))],
    )
    .await?;
    assert!(r.success(), "gas key install failed: {}", r.status());
    let (_, s1) = amount(&rpc, ta.as_str()).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f5: AddKey gas key, 1 lane",
        &mut ta_full,
        0,
        &ta,
        vec![add_key(&pk("gl1"), gas_key(1, &ta, None))],
    )
    .await?;
    assert!(r.success());
    let (_, s2) = amount(&rpc, ta.as_str()).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f5: AddKey gas key, 16 lanes",
        &mut ta_full,
        0,
        &ta,
        vec![add_key(&pk("gl16"), gas_key(16, &ta, None))],
    )
    .await?;
    assert!(r.success());
    let (_, s3) = amount(&rpc, ta.as_str()).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f5/f1: AddKey plain FC key (allowance 0.25 N), the 1.6.0 automation-key shape",
        &mut ta_full,
        0,
        &ta,
        vec![add_key(&pk("c1"), plain_fc_key(&ta, yocto(0.25)))],
    )
    .await?;
    assert!(r.success());
    let (_, s4) = amount(&rpc, ta.as_str()).await?;
    // a 16-lane key minus a 1-lane key (same permission) = 15 lanes
    let lane_bytes = ((s3 - s2) - (s2 - s1)) / 15;
    rec.views.insert("g1_after_install".into(), rpc.key(ta.as_str(), &pk("g1")).await?.unwrap_or_else(|e| e));
    rec.views.insert("g1_nonces_after_install".into(), json!(rpc.gas_nonces(ta.as_str(), &pk("g1")).await?));
    rec.views.insert(
        "c1_plain_after_install".into(),
        rpc.key(ta.as_str(), &pk("c1")).await?.unwrap_or_else(|e| e),
    );
    rec.facts.insert("f5".into(), json!({
        "storage_usage_bytes": {"gas_key_4_lanes": s1 - s0, "gas_key_1_lane": s2 - s1, "gas_key_16_lanes": s3 - s2,
            "plain_fc_key": s4 - s3},
        "bytes_per_lane": lane_bytes,
        "gas_key_base_bytes": (s2 - s1) - lane_bytes,
        "near_per_lane": format!("{}", lane_bytes as f64 * 1e-5),
        "formula": "per lane = trie_id_len(pk) 33 + NonceIndex 2 + nonce 8 + num_extra_bytes_record 40 = 83 B \
                    (nearcore runtime/runtime/src/access_keys.rs gas_key_storage_cost)",
    }));

    // ---- fact 2: the prepay comes from the key's balance; the account's NEAR is never touched
    let mut g1 = signer_from_chain(&rpc, &ta, keys["g1"].clone(), true).await?;
    let (ta_amt0, _) = amount(&rpc, ta.as_str()).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f2: V1 fire, 300 TGas, key balance 0 (account holds ~1.5 N)",
        &mut g1,
        0,
        &ta,
        vec![fc("ft_balance_of", 300)],
    )
    .await?;
    let f2_empty = r.err().clone();
    let r = send(
        &rpc,
        &mut rec,
        "f2: TransferToGasKey 0.2 N from the account's own full key",
        &mut ta_full,
        0,
        &ta,
        vec![fund(&pk("g1"), yocto(0.2))],
    )
    .await?;
    assert!(r.success());
    let r = send(
        &rpc,
        &mut rec,
        "f2: V1 fire, 300 TGas, key balance 0.2 N (< one prepay)",
        &mut g1,
        0,
        &ta,
        vec![fc("ft_balance_of", 300)],
    )
    .await?;
    let f2_short = r.err().clone();
    let (ta_amt1, _) = amount(&rpc, ta.as_str()).await?;
    let k_before = key_balance(&rpc, ta.as_str(), &pk("g1")).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f2: V1 fire, 150 TGas, key balance 0.2 N",
        &mut g1,
        0,
        &ta,
        vec![fc("ft_balance_of", 150)],
    )
    .await?;
    assert!(r.success(), "{}", r.status());
    let fire_hash = r.hash.clone();
    let fire_block = r.ok()["transaction_outcome"]["block_hash"].as_str().unwrap().to_string();
    let fire_burnt = r.tokens_burnt();
    let k_after = key_balance(&rpc, ta.as_str(), &pk("g1")).await?;
    let (ta_amt2, _) = amount(&rpc, ta.as_str()).await?;
    // the key at the inclusion block (charged the full prepay, refunds not back yet)
    let k_at_inclusion = rpc
        .query(json!({"request_type": "view_access_key", "block_id": fire_block, "account_id": ta.as_str(),
            "public_key": pk("g1").to_string()}))
        .await?;
    let r = send(
        &rpc,
        &mut rec,
        "f2: V1 fire that burns 90% of 50 TGas (gas_burner.ft_transfer_call)",
        &mut g1,
        1,
        &ta,
        vec![fc("ft_transfer_call", 50)],
    )
    .await?;
    let burn_burnt = r.tokens_burnt();
    let k_after_burn = key_balance(&rpc, ta.as_str(), &pk("g1")).await?;
    let (ta_amt3, _) = amount(&rpc, ta.as_str()).await?;
    let fire_status = rpc
        .ok(
            "EXPERIMENTAL_tx_status",
            json!({"tx_hash": fire_hash, "sender_account_id": ta.as_str(), "wait_until": "FINAL"}),
        )
        .await?;
    rec.facts.insert("f2".into(), json!({
        "refused_key_empty": f2_empty,
        "refused_key_short": f2_short,
        "account_amount": {"before_any_fire": ta_amt0.to_string(), "after_funding_key": ta_amt1.to_string(),
            "after_150tgas_fire": ta_amt2.to_string(), "after_burn_fire": ta_amt3.to_string()},
        "key_balance": {"before_fire": k_before.to_string(), "at_inclusion_block": k_at_inclusion.unwrap_or_else(|e| e),
            "after_fire_final": k_after.to_string(), "after_burn_fire": k_after_burn.to_string()},
        "fire_150tgas": {"hash": fire_hash, "tokens_burnt_all_outcomes": fire_burnt.to_string(),
            "key_delta": (k_before - k_after).to_string()},
        "burn_fire_50tgas": {"tokens_burnt_all_outcomes": burn_burnt.to_string(),
            "key_delta": (k_after - k_after_burn).to_string()},
        "receipts_of_150tgas_fire": fire_status["receipts"],
    }));

    // ---- fact 1 (part b): a plain FC key's allowance is charged; a gas key has none to charge
    let mut c1 = signer_from_chain(&rpc, &ta, keys["c1"].clone(), false).await?;
    let a_before = rpc.key(ta.as_str(), &pk("c1")).await?.unwrap_or_else(|e| e);
    let r = send(
        &rpc,
        &mut rec,
        "f1: V0 fire with the plain FC key, 100 TGas (allowance contrast)",
        &mut c1,
        0,
        &ta,
        vec![fc("ft_balance_of", 100)],
    )
    .await?;
    assert!(r.success());
    let c1_burnt = r.tokens_burnt();
    let a_after = rpc.key(ta.as_str(), &pk("c1")).await?.unwrap_or_else(|e| e);
    let g1_view = rpc.key(ta.as_str(), &pk("g1")).await?.unwrap_or_else(|e| e);
    rec.facts.insert(
        "f1".into(),
        json!({
            "add_gas_key_with_allowance_refused": f1_allowance_refused,
            "add_gas_key_with_allowance_error": f1_allowance_error,
            "gas_key_view_after_fires": g1_view,
            "plain_key_allowance_before": a_before["permission"],
            "plain_key_allowance_after": a_after["permission"],
            "plain_key_fire_tokens_burnt": c1_burnt.to_string(),
        }),
    );

    // ---- fact 3: a stranger funds the TA's gas key (signer != receiver)
    let r = send(
        &rpc,
        &mut rec,
        "f3: stranger -> TA TransferToGasKey(g1, 0.3 N)",
        &mut st_full,
        0,
        &ta,
        vec![fund(&pk("g1"), yocto(0.3))],
    )
    .await?;
    let f3_ok = r.success();
    let f3_hash = r.hash.clone();
    let k_after_stranger = key_balance(&rpc, ta.as_str(), &pk("g1")).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f3: stranger -> TA TransferToGasKey to a PLAIN key (c1)",
        &mut st_full,
        0,
        &ta,
        vec![fund(&pk("c1"), yocto(0.01))],
    )
    .await?;
    let f3_plain = r.status().clone();
    rec.facts.insert(
        "f3".into(),
        json!({
            "stranger_fund_success": f3_ok, "hash": f3_hash,
            "key_balance_after": k_after_stranger.to_string(),
            "fund_plain_key_status": f3_plain,
        }),
    );

    // ---- fact 4: DeleteKey above 1 N, alone and inside a batch with an AddKey
    let r = send(
        &rpc,
        &mut rec,
        "f4: AddKey g2 (gas key, 1 lane)",
        &mut ta_full,
        0,
        &ta,
        vec![add_key(&pk("g2"), gas_key(1, &ta, None))],
    )
    .await?;
    assert!(r.success());
    let r = send(
        &rpc,
        &mut rec,
        "f4: stranger over-funds g2 with 1.05 N",
        &mut st_full,
        0,
        &ta,
        vec![fund(&pk("g2"), yocto(1.05))],
    )
    .await?;
    assert!(r.success());
    let r =
        send(&rpc, &mut rec, "f4: DeleteKey(g2) at 1.05 N", &mut ta_full, 0, &ta, vec![del_key(&pk("g2"))])
            .await?;
    let f4_alone = r.status().clone();
    let r = send(
        &rpc,
        &mut rec,
        "f4: batch [AddKey(gn), DeleteKey(g2)] at 1.05 N",
        &mut ta_full,
        0,
        &ta,
        vec![add_key(&pk("gn"), plain_fc_key(&ta, yocto(0.25))), del_key(&pk("g2"))],
    )
    .await?;
    let f4_batch = r.status().clone();
    let gn_after_batch = rpc.key(ta.as_str(), &pk("gn")).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f4: batch [DeleteKey(g2), AddKey(gn)] at 1.05 N",
        &mut ta_full,
        0,
        &ta,
        vec![del_key(&pk("g2")), add_key(&pk("gn"), plain_fc_key(&ta, yocto(0.25)))],
    )
    .await?;
    let f4_batch_rev = r.status().clone();
    let gn_after_batch_rev = rpc.key(ta.as_str(), &pk("gn")).await?;
    let mut g2 = signer_from_chain(&rpc, &ta, keys["g2"].clone(), true).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f4: the undeletable key still signs a V1 fire",
        &mut g2,
        0,
        &ta,
        vec![fc("ft_balance_of", 30)],
    )
    .await?;
    let f4_dead_fires = r.success();
    let g2_bal = key_balance(&rpc, ta.as_str(), &pk("g2")).await?;
    // only an account with a full-access key can pull it back (WithdrawFromGasKey is a tx action, no host function)
    let keep = yocto(0.01);
    let r = send(
        &rpc,
        &mut rec,
        "f4: WithdrawFromGasKey(g2) down to 0.01 N (full-access key only)",
        &mut ta_full,
        0,
        &ta,
        vec![withdraw(&pk("g2"), g2_bal - keep)],
    )
    .await?;
    assert!(r.success(), "{}", r.status());
    let (amt_before_del, _) = amount(&rpc, ta.as_str()).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f4: DeleteKey(g2) at 0.01 N (burns it)",
        &mut ta_full,
        0,
        &ta,
        vec![del_key(&pk("g2"))],
    )
    .await?;
    assert!(r.success(), "{}", r.status());
    let del_burnt: u128 = r.ok()["receipts_outcome"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| u128_of(&o["outcome"]["tokens_burnt"]))
        .sum();
    let (amt_after_del, _) = amount(&rpc, ta.as_str()).await?;
    rec.facts.insert(
        "f4".into(),
        json!({
            "delete_alone_status": f4_alone,
            "batch_add_then_delete_status": f4_batch,
            "gn_after_batch": gn_after_batch.unwrap_or_else(|e| e),
            "batch_delete_then_add_status": f4_batch_rev,
            "gn_after_batch_rev": gn_after_batch_rev.unwrap_or_else(|e| e),
            "undeletable_key_fire_success": f4_dead_fires,
            "delete_at_0_01_receipt_tokens_burnt": del_burnt.to_string(),
            "account_amount_before_after_delete": [amt_before_del.to_string(), amt_after_del.to_string()],
        }),
    );

    // ---- fact 7: DeleteKey(plain FC key) + AddKey(gas key, SAME public key) in one batch
    let r = send(
        &rpc,
        &mut rec,
        "f7: AddKey(g1) again while it exists (1.6.0's same-key refill)",
        &mut ta_full,
        0,
        &ta,
        vec![add_key(&pk("g1"), gas_key(4, &ta, None))],
    )
    .await?;
    let f7_same_key = r.status().clone();
    let r = send(
        &rpc,
        &mut rec,
        "f7: batch [DeleteKey(c1 plain), AddKey(c1 as gas key, 4 lanes)]",
        &mut ta_full,
        0,
        &ta,
        vec![del_key(&pk("c1")), add_key(&pk("c1"), gas_key(4, &ta, None))],
    )
    .await?;
    let f7_ok = r.success();
    let f7_status = r.status().clone();
    let f7_hash = r.hash.clone();
    let c1_view = rpc.key(ta.as_str(), &pk("c1")).await?.unwrap_or_else(|e| e);
    let c1_nonces = rpc
        .gas_nonces(ta.as_str(), &pk("c1"))
        .await
        .map(|n| json!(n))
        .unwrap_or_else(|e| json!(e.to_string()));
    // the old V0 signing path on the converted key
    let r = send(
        &rpc,
        &mut rec,
        "f7: V0 tx signed by the converted key",
        &mut c1,
        0,
        &ta,
        vec![fc("ft_balance_of", 30)],
    )
    .await?;
    let f7_v0 = r.err().clone();
    let r = send(
        &rpc,
        &mut rec,
        "f7: stranger funds the converted key 0.05 N",
        &mut st_full,
        0,
        &ta,
        vec![fund(&pk("c1"), yocto(0.05))],
    )
    .await?;
    assert!(r.success());
    let mut c1g = signer_from_chain(&rpc, &ta, keys["c1"].clone(), true).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f7: V1 fire signed by the converted key",
        &mut c1g,
        0,
        &ta,
        vec![fc("ft_balance_of", 30)],
    )
    .await?;
    let f7_v1 = r.success();
    let c1_bal = key_balance(&rpc, ta.as_str(), &pk("c1")).await?;
    let r = send(
        &rpc,
        &mut rec,
        "f7: reverse batch [DeleteKey(c1 gas), AddKey(c1 plain)] (burns the float)",
        &mut ta_full,
        0,
        &ta,
        vec![del_key(&pk("c1")), add_key(&pk("c1"), plain_fc_key(&ta, yocto(0.25)))],
    )
    .await?;
    let f7_rev = r.status().clone();
    let rev_burnt: u128 = r.ok()["receipts_outcome"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| u128_of(&o["outcome"]["tokens_burnt"]))
        .sum();
    rec.facts.insert(
        "f7".into(),
        json!({
            "same_key_add_status": f7_same_key,
            "convert_batch_success": f7_ok, "convert_batch_status": f7_status, "convert_hash": f7_hash,
            "converted_key_view": c1_view, "converted_key_nonces": c1_nonces,
            "v0_on_converted_key_error": f7_v0,
            "v1_on_converted_key_success": f7_v1,
            "reverse_batch_status": f7_rev, "float_before_reverse": c1_bal.to_string(),
            "reverse_receipt_tokens_burnt": rev_burnt.to_string(),
        }),
    );

    // ---- G2 (extra): concurrent fires on separate lanes against one key balance
    let cur = key_balance(&rpc, ta.as_str(), &pk("g1")).await?;
    let target = yocto(0.65);
    if cur < target {
        let r = send(
            &rpc,
            &mut rec,
            "g2: top g1 up to 0.65 N",
            &mut ta_full,
            0,
            &ta,
            vec![fund(&pk("g1"), target - cur)],
        )
        .await?;
        assert!(r.success());
    }
    let g2_start = key_balance(&rpc, ta.as_str(), &pk("g1")).await?;
    let (block_hash, _) = rpc.final_block().await?;
    let mut g1c = signer_from_chain(&rpc, &ta, keys["g1"].clone(), true).await?;
    let stxs: Vec<SignedTransaction> = (0..4u16)
        .map(|lane| build(&mut g1c, lane, &ta, block_hash, vec![fc("ft_balance_of", 200)]))
        .collect();
    let call = |stx: &SignedTransaction| {
        let p = json!({"signed_tx_base64": encode(stx), "wait_until": "INCLUDED"});
        let rpc = &rpc;
        async move { rpc.call("send_tx", p).await }
    };
    // all four at once (separate lanes, one key balance)
    let (o0, o1, o2, o3) = tokio::join!(call(&stxs[0]), call(&stxs[1]), call(&stxs[2]), call(&stxs[3]));
    let outs = vec![o0, o1, o2, o3];
    let mut concurrent = vec![];
    for (lane, (stx, o)) in stxs.iter().zip(outs).enumerate() {
        let h = stx.get_hash().to_string();
        let o = o?;
        let accepted = o.is_ok();
        if accepted {
            rec.vectors.push(
                json!({"step": format!("g2: lane {lane}"), "hash": h, "signed_tx_base64": encode(stx)}),
            );
        }
        concurrent.push(json!({"lane": lane, "hash": h, "accepted": accepted,
            "rpc": o.map_or_else(|e| e, |v| json!({"final_execution_status": v["final_execution_status"]}))}));
    }
    tokio::time::sleep(Duration::from_secs(8)).await;
    for c in concurrent.iter_mut() {
        if c["accepted"] == true {
            let h = c["hash"].as_str().unwrap().to_string();
            let v = rpc
                .ok("tx", json!({"tx_hash": h, "sender_account_id": ta.as_str(), "wait_until": "FINAL"}))
                .await?;
            c["status"] = v["status"].clone();
            c["block_hash"] = v["transaction_outcome"]["block_hash"].clone();
            rec.txs.push(json!({"step": format!("g2: concurrent lane {}", c["lane"]), "hash": h, "kind": "V1",
                "signer": ta.as_str(), "public_key": pk("g1").to_string(), "nonce_index": c["lane"], "receiver": ta.as_str(),
                "block_hash": v["transaction_outcome"]["block_hash"], "status": v["status"], "receipt_failures": [],
                "explorer": format!("https://testnet.nearblocks.io/txns/{h}")}));
        } else {
            rec.refused.push(json!({"step": format!("g2: concurrent lane {}", c["lane"]), "local_hash": c["hash"],
                "kind": "V1", "nonce_index": c["lane"], "rpc_error": c["rpc"], "rpc_error_string": c["rpc"].to_string()}));
        }
    }
    rec.facts.insert(
        "g2_concurrency".into(),
        json!({"key_balance_at_start": g2_start.to_string(),
        "fires": concurrent, "attached_tgas_each": 200}),
    );

    // ---- fact 6: what RPC JSON and neardata show for a V1 tx (and its refund)
    let tx_rpc = rpc
        .ok(
            "tx",
            json!({"tx_hash": fire_status["transaction_outcome"]["id"], "sender_account_id": ta.as_str(),
        "wait_until": "FINAL"}),
        )
        .await?;
    let blk = rpc.ok("block", json!({"block_id": fire_status["transaction_outcome"]["block_hash"]})).await?;
    let height = blk["header"]["height"].as_u64().unwrap();
    let nd: Value = reqwest::get(format!("{NEARDATA}/v0/block/{height}")).await?.json().await?;
    let mut nd_tx = Value::Null;
    let mut nd_refunds = vec![];
    for sh in nd["shards"].as_array().unwrap_or(&vec![]) {
        for t in sh["chunk"]["transactions"].as_array().unwrap_or(&vec![]) {
            if t["transaction"]["hash"] == fire_status["transaction_outcome"]["id"] {
                nd_tx = t.clone();
            }
        }
    }
    // the refund receipts land a few blocks later: look for receipts the fire produced
    let receipt_ids: Vec<String> = fire_status["receipts_outcome"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap().to_string())
        .collect();
    for dh in 1..8u64 {
        let nd2: Value = reqwest::get(format!("{NEARDATA}/v0/block/{}", height + dh))
            .await?
            .json()
            .await
            .unwrap_or(Value::Null);
        for sh in nd2["shards"].as_array().unwrap_or(&vec![]) {
            for o in sh["receipt_execution_outcomes"].as_array().unwrap_or(&vec![]) {
                if receipt_ids.iter().any(|r| o["receipt"]["receipt_id"].as_str() == Some(r)) {
                    nd_refunds.push(json!({"block": height + dh, "receipt": o["receipt"]}));
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    rec.facts.insert("f6".into(), json!({
        "rpc_tx_transaction": tx_rpc["transaction"],
        "rpc_tx_status_receipts": fire_status["receipts"],
        "neardata_block_height": height,
        "neardata_tx": nd_tx,
        "neardata_receipts": nd_refunds,
        "rpc_add_gas_key_action": rec.txs.iter().find(|t| t["step"].as_str().unwrap_or("").starts_with("f1/f5")).cloned(),
    }));

    // ---- cleanup: pull every float back with the full key, delete both accounts into the payer
    for n in ["g1", "gl1", "gl16"] {
        let b = key_balance(&rpc, ta.as_str(), &pk(n)).await.unwrap_or(0);
        if b > 0 {
            let r = send(
                &rpc,
                &mut rec,
                &format!("cleanup: WithdrawFromGasKey({n})"),
                &mut ta_full,
                0,
                &ta,
                vec![withdraw(&pk(n), b)],
            )
            .await?;
            assert!(r.success(), "{}", r.status());
        }
    }
    let r = send(
        &rpc,
        &mut rec,
        "cleanup: delete TA stand-in -> payer",
        &mut ta_full,
        0,
        &ta,
        vec![Action::DeleteAccount(DeleteAccountAction { beneficiary_id: payer_id.clone() })],
    )
    .await?;
    assert!(r.success(), "{}", r.status());
    let r = send(
        &rpc,
        &mut rec,
        "cleanup: delete stranger -> payer",
        &mut st_full,
        0,
        &st,
        vec![Action::DeleteAccount(DeleteAccountAction { beneficiary_id: payer_id.clone() })],
    )
    .await?;
    assert!(r.success(), "{}", r.status());
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (payer_after, _) = amount(&rpc, payer_id.as_str()).await?;

    let fixture = json!({
        "what": "TA 1.7.0 step 0: NEP-611 gas-key facts measured on testnet (docs/money-flows/247-fire-gas.md §4d)",
        "network": network,
        "run_at_unix": ts,
        "accounts": {"payer": payer_id.as_str(), "ta_stand_in": ta.as_str(), "stranger": st.as_str(),
            "ta_code": "contracts/out/gas_burner.wasm", "ta_code_sha256": code_sha},
        "spend_yocto": (payer_before - payer_after).to_string(),
        "facts": Value::Object(rec.facts),
        "views": Value::Object(rec.views),
        "txs": rec.txs,
        "refused": rec.refused,
        "v1_vectors": rec.vectors,
    });
    let path = manifest(FIXTURE);
    std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap())?;
    std::fs::write(&path, serde_json::to_string_pretty(&fixture)? + "\n")?;
    println!("spend: {} N; fixture: {path}", (payer_before - payer_after) as f64 / 1e24);
    Ok(())
}

/// The same V1 builder against the near-workspaces sandbox (nearcore 2.13.4, mainnet's protocol 86): a gas-key fire
/// runs there too, so WP10's contract tests can sign real V1 fires in the sandbox (the plan assumed testnet only).
/// Also shows protocol 86's difference from testnet 87: the account is credited `burnt_gas_reward` (3/10) on a fire
/// even though the key paid all of it.
#[tokio::test]
async fn step0_sandbox_v1_protocol86() -> anyhow::Result<()> {
    let w = near_workspaces::sandbox().await?;
    let rpc = Rpc::at(w.rpc_addr());
    let mut rec = Rec::default();
    let status = rpc.ok("status", json!([])).await?;
    let pv = status["protocol_version"].as_u64().unwrap();
    let ta_ws = w
        .root_account()?
        .create_subaccount("ta")
        .initial_balance(near_workspaces::types::NearToken::from_near(5))
        .transact()
        .await?
        .into_result()?;
    ta_ws.deploy(&out("gas_burner")).await?.into_result()?;
    let ta: AccountId = ta_ws.id().as_str().parse()?;
    let mut full = signer_from_chain(&rpc, &ta, ta_ws.secret_key().to_string().parse()?, false).await?;
    let g = SecretKey::from_random(KeyType::ED25519);
    let r = send(
        &rpc,
        &mut rec,
        "sandbox: AddKey gas key",
        &mut full,
        0,
        &ta,
        vec![add_key(&g.public_key(), gas_key(4, &ta, None))],
    )
    .await?;
    assert!(r.success(), "{}", r.status());
    let r = send(
        &rpc,
        &mut rec,
        "sandbox: fund 0.5 N",
        &mut full,
        0,
        &ta,
        vec![fund(&g.public_key(), yocto(0.5))],
    )
    .await?;
    assert!(r.success());
    let mut gs = signer_from_chain(&rpc, &ta, g.clone(), true).await?;
    let (a0, _) = amount(&rpc, ta.as_str()).await?;
    let k0 = key_balance(&rpc, ta.as_str(), &g.public_key()).await?;
    let r = send(
        &rpc,
        &mut rec,
        "sandbox: V1 fire burning 90% of 50 TGas",
        &mut gs,
        2,
        &ta,
        vec![fc("ft_transfer_call", 50)],
    )
    .await?;
    assert!(r.success(), "{}", r.status());
    let burnt = r.tokens_burnt();
    let (a1, _) = amount(&rpc, ta.as_str()).await?;
    let k1 = key_balance(&rpc, ta.as_str(), &g.public_key()).await?;
    assert_eq!(k0 - k1, burnt, "the key pays the whole burn");
    assert!(a1 >= a0, "the account's NEAR never pays a gas-key fire");
    println!("protocol {pv}: key paid {burnt} yocto; account +{} yocto (burnt_gas_reward)", a1 - a0);
    let mut v0 = signer_from_chain(&rpc, &ta, g, false).await.unwrap_or(Signer {
        account: ta.clone(),
        sk: gs.sk.clone(),
        nonces: vec![gs.nonces[0]],
        gas_key: false,
    });
    let r = send(
        &rpc,
        &mut rec,
        "sandbox: V0 tx with the gas key",
        &mut v0,
        0,
        &ta,
        vec![fc("ft_balance_of", 30)],
    )
    .await?;
    assert!(r.err().to_string().contains("InvalidNonceIndex"), "{}", r.err());
    Ok(())
}

/// m8 of the revision-3 review: V0 `TransferToGasKey` byte vectors for the top-up service's encoder (the funding
/// side; step0_live recorded V1 vectors only). A throwaway account adds a gas key, funds it from its own full key and
/// from a stranger, then everything is deleted back to the payer. Merges `v0_vectors` (and the txs) into the fixture.
#[tokio::test]
#[ignore]
async fn step0_v0_vectors() -> anyhow::Result<()> {
    let rpc = Rpc::new();
    let mut rec = Rec::default();
    let (payer_id, payer_sk) = read_key(PAYER_KEY)?;
    assert!(payer_id.as_str().ends_with(".testnet"), "testnet payer only");
    let (payer_before, _) = amount(&rpc, payer_id.as_str()).await?;
    let mut payer = signer_from_chain(&rpc, &payer_id, payer_sk, false).await?;
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let ta: AccountId = format!("gk0v{ts}.{payer_id}").parse()?;
    let st: AccountId = format!("gk0w{ts}.{payer_id}").parse()?;
    let (ta_sk, st_sk, g) = (
        SecretKey::from_random(KeyType::ED25519),
        SecretKey::from_random(KeyType::ED25519),
        SecretKey::from_random(KeyType::ED25519),
    );
    let mut kf = Map::new();
    kf.insert("ta".into(), json!(ta.as_str()));
    kf.insert("stranger".into(), json!(st.as_str()));
    kf.insert("ta_full".into(), json!(ta_sk.to_string()));
    kf.insert("st_full".into(), json!(st_sk.to_string()));
    kf.insert("g1".into(), json!(g.to_string()));
    std::fs::write(manifest("../.keys/gk-step0.json"), serde_json::to_string_pretty(&Value::Object(kf))?)?;
    let full = || AccessKey { nonce: 0, permission: AccessKeyPermission::FullAccess };
    for (id, k, n) in [(&ta, &ta_sk, 0.3), (&st, &st_sk, 0.2)] {
        let r = send(
            &rpc,
            &mut rec,
            "v0: create account",
            &mut payer,
            0,
            id,
            vec![
                Action::CreateAccount(CreateAccountAction {}),
                Action::Transfer(TransferAction { deposit: bal(yocto(n)) }),
                add_key(&k.public_key(), full()),
            ],
        )
        .await?;
        assert!(r.success());
    }
    let mut ta_full = signer_from_chain(&rpc, &ta, ta_sk.clone(), false).await?;
    let mut st_full = signer_from_chain(&rpc, &st, st_sk.clone(), false).await?;
    let r = send(
        &rpc,
        &mut rec,
        "v0: AddKey gas key",
        &mut ta_full,
        0,
        &ta,
        vec![add_key(&g.public_key(), gas_key(4, &ta, None))],
    )
    .await?;
    assert!(r.success());
    let r = send(
        &rpc,
        &mut rec,
        "v0: TransferToGasKey from the account's own full key",
        &mut ta_full,
        0,
        &ta,
        vec![fund(&g.public_key(), yocto(0.01))],
    )
    .await?;
    assert!(r.success());
    let r = send(
        &rpc,
        &mut rec,
        "v0: TransferToGasKey from a stranger (the top-up service's shape)",
        &mut st_full,
        0,
        &ta,
        vec![fund(&g.public_key(), yocto(0.02))],
    )
    .await?;
    assert!(r.success());
    let b = key_balance(&rpc, ta.as_str(), &g.public_key()).await?;
    let r = send(
        &rpc,
        &mut rec,
        "v0: cleanup withdraw",
        &mut ta_full,
        0,
        &ta,
        vec![withdraw(&g.public_key(), b)],
    )
    .await?;
    assert!(r.success());
    for (who, id) in [(&mut ta_full, &ta), (&mut st_full, &st)] {
        let r = send(
            &rpc,
            &mut rec,
            "v0: cleanup delete",
            who,
            0,
            id,
            vec![Action::DeleteAccount(DeleteAccountAction { beneficiary_id: payer_id.clone() })],
        )
        .await?;
        assert!(r.success());
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (payer_after, _) = amount(&rpc, payer_id.as_str()).await?;
    let mut fx = fixture();
    fx["v0_vectors"] = json!(rec.v0_vectors);
    fx["v0_vectors_spend_yocto"] = json!((payer_before - payer_after).to_string());
    fx["txs"].as_array_mut().unwrap().extend(rec.txs);
    std::fs::write(manifest(FIXTURE), serde_json::to_string_pretty(&fx)? + "\n")?;
    println!(
        "v0 vectors: {}; spend {} N",
        fx["v0_vectors"].as_array().unwrap().len(),
        (payer_before - payer_after) as f64 / 1e24
    );
    Ok(())
}

const ARCHIVAL: &str = "https://archival-rpc.testnet.near.org";

fn fixture() -> Value {
    serde_json::from_str(&std::fs::read_to_string(manifest(FIXTURE)).expect("run step0_live first")).unwrap()
}

/// Re-reads every recorded tx on testnet archival RPC and checks its final status is the one recorded (and that
/// every refused tx is unknown to the chain). With GK0_WRITE_SHAPES=1 it also writes the RPC JSON of the gas-key
/// actions (AddKey with a GasKeyFunctionCall permission, TransferToGasKey) into facts.f6.action_shapes.
#[tokio::test]
#[ignore]
async fn step0_recheck() -> anyhow::Result<()> {
    let mut fx = fixture();
    let http = reqwest::Client::new();
    let tx = |hash: String, sender: String| {
        let http = http.clone();
        async move {
            for attempt in 0..5u64 {
                let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tx",
                    "params": {"tx_hash": hash, "sender_account_id": sender, "wait_until": "NONE"}});
                if let Ok(r) = http.post(ARCHIVAL).json(&body).send().await {
                    if r.status().is_success() {
                        return r.json::<Value>().await.map_err(anyhow::Error::from);
                    }
                }
                tokio::time::sleep(Duration::from_millis(1500 * (attempt + 1))).await;
            }
            anyhow::bail!("archival rpc unreachable")
        }
    };
    let mut shapes = vec![];
    for t in fx["txs"].as_array().unwrap().clone() {
        let v = tx(t["hash"].as_str().unwrap().into(), t["signer"].as_str().unwrap().into()).await?;
        let r = &v["result"];
        assert_eq!(r["status"], t["status"], "{} {}", t["step"], t["hash"]);
        assert_eq!(r["transaction"]["signer_id"], t["signer"]);
        assert_eq!(r["transaction"]["public_key"], t["public_key"]);
        assert_eq!(r["transaction"].get("nonce_index").cloned().unwrap_or(Value::Null), t["nonce_index"]);
        let acts = r["transaction"]["actions"].as_array().unwrap();
        if acts.iter().any(|a| {
            a.get("TransferToGasKey").is_some()
                || a["AddKey"]["access_key"]["permission"].get("GasKeyFunctionCall").is_some()
        }) {
            shapes.push(json!({"step": t["step"], "hash": t["hash"], "transaction": r["transaction"]}));
        }
        println!("ok {} {}", t["hash"], t["step"]);
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    for t in fx["refused"].as_array().unwrap() {
        let signer = t
            .get("signer")
            .and_then(|s| s.as_str())
            .unwrap_or(fx["accounts"]["ta_stand_in"].as_str().unwrap());
        let v = tx(t["local_hash"].as_str().unwrap().into(), signer.into()).await?;
        assert_eq!(v["error"]["cause"]["name"], "UNKNOWN_TRANSACTION", "{} landed after all", t["step"]);
        println!("never on chain: {} {}", t["local_hash"], t["step"]);
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    if std::env::var("GK0_WRITE_SHAPES").is_ok() {
        for s in shapes.iter_mut() {
            s["transaction"].as_object_mut().unwrap().remove("signature");
        }
        fx["facts"]["f6"]["action_shapes"] = json!(shapes);
        std::fs::write(manifest(FIXTURE), serde_json::to_string_pretty(&fx)? + "\n")?;
    }
    Ok(())
}

fn tx_by_step<'a>(fx: &'a Value, prefix: &str) -> &'a Value {
    fx["txs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["step"].as_str().unwrap().starts_with(prefix))
        .unwrap_or_else(|| panic!("no tx {prefix}"))
}

fn kind<'a>(status: &'a Value, err: &str) -> &'a Value {
    &status["Failure"]["ActionError"]["kind"][err]
}

/// Offline (runs in every `cargo test`): the seven facts as recorded, and the V1 byte vectors decode, hash and
/// verify with near-primitives =0.37.4. A fixture that says otherwise fails here.
#[test]
fn step0_fixture_pins() {
    let fx = fixture();
    let f = &fx["facts"];
    assert_eq!(fx["network"]["chain_id"], "testnet");
    assert_eq!(fx["network"]["protocol_version"], 87);
    assert_eq!(fx["network"]["min_gas_purchase_price"], "1000000000");

    // f1: a gas key has no allowance (AddKey with one is refused before inclusion); a plain key's allowance is
    // charged what its tx burnt
    assert!(f["f1"]["add_gas_key_with_allowance_error"]
        .as_str()
        .unwrap()
        .contains("\"ActionsValidation\":\"GasKeyFunctionCallAllowanceNotAllowed\""));
    assert_eq!(
        f["f1"]["gas_key_view_after_fires"]["permission"]["GasKeyFunctionCall"]["allowance"],
        Value::Null
    );
    let before = u128_of(&f["f1"]["plain_key_allowance_before"]["FunctionCall"]["allowance"]);
    let after = u128_of(&f["f1"]["plain_key_allowance_after"]["FunctionCall"]["allowance"]);
    assert_eq!(before - after, u128_of(&f["f1"]["plain_key_fire_tokens_burnt"]));

    // f2: the prepay comes from the key; the account's NEAR never moves; refunds return to the key
    let e =
        &f["f2"]["refused_key_empty"]["data"]["TxExecutionError"]["InvalidTxError"]["NotEnoughGasKeyBalance"];
    assert_eq!(e["balance"], "0");
    let s =
        &f["f2"]["refused_key_short"]["data"]["TxExecutionError"]["InvalidTxError"]["NotEnoughGasKeyBalance"];
    assert_eq!(s["balance"], "200000000000000000000000");
    let prepay_300 = u128_of(&s["cost"]);
    assert!(
        prepay_300 > 300 * TGAS as u128 * 1_000_000_000 && prepay_300 < 302 * TGAS as u128 * 1_000_000_000
    );
    let a = &f["f2"]["account_amount"];
    assert_eq!(a["after_funding_key"], a["after_150tgas_fire"]);
    assert_eq!(a["after_funding_key"], a["after_burn_fire"]);
    let k = &f["f2"]["key_balance"];
    let at_incl = u128_of(&k["at_inclusion_block"]["permission"]["GasKeyFunctionCall"]["balance"]);
    assert!(
        u128_of(&k["before_fire"]) - at_incl > 150 * TGAS as u128 * 1_000_000_000,
        "the full prepay left the key"
    );
    for fire in ["fire_150tgas", "burn_fire_50tgas"] {
        assert_eq!(
            f["f2"][fire]["key_delta"], f["f2"][fire]["tokens_burnt_all_outcomes"],
            "{fire}: key pays exactly the burn"
        );
    }
    let refund = f["f2"]["receipts_of_150tgas_fire"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["predecessor_id"] == "system")
        .unwrap();
    assert!(refund["receipt"]["Action"]["actions"][0].get("Transfer").is_some());
    // the refund names the gas key as signer_public_key; the runtime credits that key, not the account (above)
    assert_eq!(
        refund["receipt"]["Action"]["signer_public_key"],
        tx_by_step(&fx, "f2: V1 fire, 150 TGas")["public_key"]
    );

    // f3: anyone funds a gas key (signer != receiver); a plain key can't be funded
    let t = tx_by_step(&fx, "f3: stranger -> TA TransferToGasKey(g1");
    assert_ne!(t["signer"], t["receiver"]);
    assert_eq!(t["status"], json!({"SuccessValue": ""}));
    assert!(kind(&f["f3"]["fund_plain_key_status"], "GasKeyDoesNotExist").is_object());

    // f4: DeleteKey above 1 N fails, alone or in a batch (atomic: the AddKey is undone); the key keeps signing
    for (k, idx) in
        [("delete_alone_status", 0), ("batch_add_then_delete_status", 1), ("batch_delete_then_add_status", 0)]
    {
        assert_eq!(f["f4"][k]["Failure"]["ActionError"]["index"], idx, "{k}");
        assert_eq!(kind(&f["f4"][k], "GasKeyBalanceTooHigh")["balance"], "1050000000000000000000000", "{k}");
    }
    for k in ["gn_after_batch", "gn_after_batch_rev"] {
        assert!(f["f4"][k]["error"].as_str().unwrap().contains("does not exist"), "{k}");
    }
    assert_eq!(f["f4"]["undeletable_key_fire_success"], true);
    assert!(
        u128_of(&f["f4"]["delete_at_0_01_receipt_tokens_burnt"]) >= yocto(0.01),
        "a deletion burns the float"
    );

    // f5: storage per lane
    let b = &f["f5"]["storage_usage_bytes"];
    let (l1, l4, l16) = (
        b["gas_key_1_lane"].as_u64().unwrap(),
        b["gas_key_4_lanes"].as_u64().unwrap(),
        b["gas_key_16_lanes"].as_u64().unwrap(),
    );
    assert_eq!((l16 - l1) / 15, 83);
    assert_eq!((l4 - l1) / 3, 83);
    assert_eq!(f["f5"]["bytes_per_lane"], 83);

    // f6: RPC and neardata show a V1 tx as V0's fields + `nonce_index`; the refund is a system Transfer
    assert_eq!(f["f6"]["rpc_tx_transaction"]["nonce_index"], 0);
    assert_eq!(f["f6"]["neardata_tx"]["transaction"]["nonce_index"], 0);
    assert_eq!(f["f6"]["neardata_receipts"][0]["receipt"]["predecessor_id"], "system");

    // f7: DeleteKey(plain) + AddKey(gas, same pk) runs as one; the old V0 path is refused at once
    assert!(kind(&f["f7"]["same_key_add_status"], "AddKeyAlreadyExists").is_object());
    assert_eq!(f["f7"]["convert_batch_success"], true);
    assert_eq!(f["f7"]["converted_key_view"]["permission"]["GasKeyFunctionCall"]["num_nonces"], 4);
    let ni = &f["f7"]["v0_on_converted_key_error"]["data"]["TxExecutionError"]["InvalidTxError"]
        ["InvalidNonceIndex"];
    assert_eq!(ni["tx_nonce_index"], Value::Null);
    assert_eq!(f["f7"]["v1_on_converted_key_success"], true);
    assert!(u128_of(&f["f7"]["reverse_receipt_tokens_burnt"]) >= u128_of(&f["f7"]["float_before_reverse"]));

    // G2: three 200 TGas fires on three lanes fit a 0.65 N key; the fourth is never included
    let fires = f["g2_concurrency"]["fires"].as_array().unwrap();
    assert_eq!(fires.iter().filter(|x| x["accepted"] == true).count(), 3);
    assert_eq!(fires[3]["rpc"]["cause"]["name"], "TIMEOUT_ERROR");

    // V0 TransferToGasKey vectors (the top-up service's funding shape): decode as V0, hash and signature verify
    let v0 = fx["v0_vectors"].as_array().expect("run step0_v0_vectors");
    assert_eq!(v0.len(), 2);
    for v in v0 {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(v["signed_tx_base64"].as_str().unwrap())
            .unwrap();
        let stx: SignedTransaction = borsh::from_slice(&bytes).unwrap();
        let Transaction::V0(t0) = &stx.transaction else { panic!("not V0") };
        assert!(t0.actions.iter().any(|a| matches!(a, Action::TransferToGasKey(_))));
        assert_eq!(stx.get_hash().to_string(), v["hash"].as_str().unwrap());
        assert!(stx.signature.verify(stx.get_hash().as_ref(), &t0.public_key));
    }

    // V1 byte vectors: decode, V1 with a lane, hash = the on-chain hash, signature verifies
    let vs = fx["v1_vectors"].as_array().unwrap();
    assert!(vs.len() >= 5);
    for v in vs {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(v["signed_tx_base64"].as_str().unwrap())
            .unwrap();
        let stx: SignedTransaction = borsh::from_slice(&bytes).unwrap();
        assert_eq!(bytes[0], 1, "V1 tag byte");
        let Transaction::V1(t1) = &stx.transaction else { panic!("not V1") };
        assert!(t1.nonce.nonce_index().is_some());
        assert_eq!(stx.get_hash().to_string(), v["hash"].as_str().unwrap());
        assert!(stx.signature.verify(stx.get_hash().as_ref(), &t1.public_key));
    }
}

/// Recovery if `step0_live` stopped half way: pulls every float back and deletes both throwaway accounts into the
/// payer, with the keys step0_live saved. Safe to re-run.
#[tokio::test]
#[ignore]
async fn step0_cleanup() -> anyhow::Result<()> {
    let rpc = Rpc::new();
    let mut rec = Rec::default();
    let kf: Value = serde_json::from_str(&std::fs::read_to_string(manifest("../.keys/gk-step0.json"))?)?;
    let (payer_id, _) = read_key(PAYER_KEY)?;
    let ta: AccountId = kf["ta"].as_str().unwrap().parse()?;
    let st: AccountId = kf["stranger"].as_str().unwrap().parse()?;
    let sk = |n: &str| -> SecretKey { kf[n].as_str().unwrap().parse().unwrap() };
    if rpc.account(ta.as_str()).await.is_ok() {
        let mut full = signer_from_chain(&rpc, &ta, sk("ta_full"), false).await?;
        for n in ["g1", "g2", "c1", "gl1", "gl16"] {
            let pk = sk(n).public_key();
            if let Ok(b) = key_balance(&rpc, ta.as_str(), &pk).await {
                if b > 0 {
                    let r = send(
                        &rpc,
                        &mut rec,
                        &format!("cleanup: withdraw {n}"),
                        &mut full,
                        0,
                        &ta,
                        vec![withdraw(&pk, b)],
                    )
                    .await?;
                    println!("withdraw {n}: success={}", r.success());
                }
            }
        }
        let r = send(
            &rpc,
            &mut rec,
            "cleanup: delete TA",
            &mut full,
            0,
            &ta,
            vec![Action::DeleteAccount(DeleteAccountAction { beneficiary_id: payer_id.clone() })],
        )
        .await?;
        println!("delete TA: success={}", r.success());
    }
    if rpc.account(st.as_str()).await.is_ok() {
        let mut full = signer_from_chain(&rpc, &st, sk("st_full"), false).await?;
        let r = send(
            &rpc,
            &mut rec,
            "cleanup: delete stranger",
            &mut full,
            0,
            &st,
            vec![Action::DeleteAccount(DeleteAccountAction { beneficiary_id: payer_id.clone() })],
        )
        .await?;
        println!("delete stranger: success={}", r.success());
    }
    Ok(())
}
