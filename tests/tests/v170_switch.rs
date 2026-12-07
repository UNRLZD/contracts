//! TA 1.7.0 WP6s part 2 (card queue-contract, C70-87; docs/contracts/ta-170-switch-keys.md): the one-call device
//! switch on the real runtime, on both owner doors: `owner_switch_keys` (a NEAR owner, predecessor) and `owner_signed`
//! with SwitchKeys alone (an EVM secp256k1 owner's Erc191 payload, relayed by a sandbox account). The gas row at the
//! worst path (every add already listed, so failed and replaced) sets BURN_SWITCH_PER_KEY and holds MAX_SWITCH_KEYS
//! within half the door's budget; the rows after it read the account's key list on chain.
//! RED on 1.6.0: NT_ACCOUNT_WASM=tests/fixtures/trading_account_v1_6_0.wasm cargo test --test v170_switch
use integration_tests::ceiling;
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{AccessKey, Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::{MultiPayload, Standard};
use serde_json::{json, Value};

/// What the factory attaches (factory `ALLOCATION_BYTES` 2,678 x the byte cost), as v170_config.rs.
const ALLOCATION: u128 = 2_678 * 10u128.pow(19);
/// The door's budget: what a call can attach.
const DOOR_BUDGET: f64 = 300.0;

/// The right side of `<vis> const <name>: <ty> = <value>;` in the TA's lib.rs (the source this suite builds).
fn src(name: &str) -> String {
    let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../trading-account/src/lib.rs");
    let s = std::fs::read_to_string(p).unwrap();
    let hits: Vec<String> = s
        .lines()
        .filter_map(|l| {
            let l = l.strip_prefix("pub ").unwrap_or(l);
            let rest = l.strip_prefix(&format!("const {name}: "))?;
            Some(rest.split_once(" = ")?.1.strip_suffix(';')?.to_string())
        })
        .collect();
    assert_eq!(hits.len(), 1, "{name}: {hits:?}");
    hits[0].clone()
}

/// A gas constant of lib.rs in TGas: `<n> * TGAS`, `TGAS`, `TGAS / <m>`, `<n> * TGAS / <m>`, or a flat TGas count.
fn src_tgas(name: &str) -> f64 {
    let v = src(name);
    let (num, den) = match v.split_once(" / ") {
        Some((a, b)) => (a.to_string(), b.parse::<f64>().unwrap()),
        None => (v.clone(), 1.0),
    };
    let n = match num.strip_suffix(" * TGAS") {
        Some(n) => n.parse::<f64>().unwrap(),
        None if num == "TGAS" => 1.0,
        None => num.parse::<f64>().unwrap_or_else(|e| panic!("{name} = {v}: {e}")),
    };
    n / den
}

fn device_methods() -> String {
    src("DEVICE_METHODS").trim_matches('"').to_string()
}

fn max_switch_keys() -> usize {
    src("MAX_SWITCH_KEYS").parse().unwrap()
}

/// Loading at WASM_MAX_BYTES (2,000,000 B; protocol 86 contract_loading_base / _bytes), TGas.
fn load_full() -> f64 {
    (35_445_963.0 + 1_089_295.0 * 2_000_000.0) / 1e12
}

/// lib.rs `keys_cb_gas(k)`, TGas, from the source's constants.
fn keys_cb(k: usize) -> f64 {
    load_full() + src_tgas("BURN_KEY_CB") + src_tgas("BURN_SWITCH_PER_KEY") * k as f64 + src_tgas("CB_MARGIN")
}

/// lib.rs `keys_switched_gas(adds, removes)`, TGas.
fn keys_switched(adds: usize, removes: usize) -> f64 {
    keys_cb(adds + removes)
        + if adds > 0 {
            src_tgas("GAS_REPLACE_RECEIPT") * adds as f64 + src_tgas("GAS_PER_ACTION") + keys_cb(adds)
        } else {
            0.0
        }
}

/// How an account's owner reaches it.
enum Door {
    /// A NEAR owner account: `owner_*` methods, 1 yocto.
    Pred(Account),
    /// An EVM secp256k1 owner: Erc191 payloads, relayed by the account in the second field.
    Signed(Box<Signer>, Account),
}

struct Ta {
    acc: AccountId,
    door: Door,
    /// A device key of the account (places orders).
    device: Account,
}

impl Ta {
    fn name(&self) -> &'static str {
        match self.door {
            Door::Pred(_) => "predecessor",
            Door::Signed(..) => "signed",
        }
    }

    /// The transaction's signer (for EXPERIMENTAL_tx_status).
    fn sender(&self) -> &AccountId {
        match &self.door {
            Door::Pred(o) => o.id(),
            Door::Signed(_, r) => r.id(),
        }
    }

    /// The owner op: `method(args)` on the predecessor door, `op` (one op) on the signed one; 300 TGas.
    async fn owner(
        &self,
        env: &Env,
        method: &str,
        args: Value,
        op: Value,
    ) -> anyhow::Result<ExecutionFinalResult> {
        Ok(match &self.door {
            Door::Pred(o) => {
                o.call(&self.acc, method)
                    .args_json(args)
                    .deposit(NearToken::from_yoctonear(1))
                    .gas(Gas::from_tgas(300))
                    .transact()
                    .await?
            }
            Door::Signed(s, r) => {
                let mp = sign(env, s, &self.acc, &json!([op])).await?;
                r.call(&self.acc, "owner_signed")
                    .args_json(json!({"signed": mp}))
                    .gas(Gas::from_tgas(300))
                    .transact()
                    .await?
            }
        })
    }

    async fn switch(
        &self,
        env: &Env,
        add: &[String],
        remove: &[String],
    ) -> anyhow::Result<ExecutionFinalResult> {
        self.owner(
            env,
            "owner_switch_keys",
            json!({"add": add, "remove": remove}),
            json!({"op": "switch_keys", "add": add, "remove": remove}),
        )
        .await
    }

    async fn set_automation(&self, env: &Env, pk: &str) -> anyhow::Result<()> {
        ok(self
            .owner(
                env,
                "owner_set_automation_key",
                json!({"public_key": pk, "allowance": NEAR.to_string()}),
                json!({"op": "set_automation_key", "public_key": pk, "allowance": NEAR.to_string()}),
            )
            .await?)
    }
}

static RND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// `ops` signed by `s` (Erc191) for `acc` with a fresh nonce, as v170_config.rs `sign`.
async fn sign(env: &Env, s: &Signer, acc: &AccountId, ops: &Value) -> anyhow::Result<MultiPayload> {
    let now = env.now_ns().await?;
    let dl = (now + 600 * 1_000_000_000) / 1_000_000 * 1_000_000;
    let r = RND.fetch_add(1, std::sync::atomic::Ordering::SeqCst).to_le_bytes();
    let mut rnd = [0u8; 15];
    rnd[..8].copy_from_slice(&r);
    let auth: Value = env.worker.view(acc, "get_owner_auth").await?.json()?;
    let hex = auth["salt"].as_str().unwrap();
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap());
    Ok(s.sign_ops(
        Standard::Erc191,
        &BodySpec {
            signer_id: s.owner_id(),
            verifying_contract: acc.to_string(),
            deadline_ns: dl,
            nonce: owner_auth::versioned_nonce(salt, dl, rnd),
            items_json: ops.to_string(),
        },
    ))
}

fn key() -> SecretKey {
    SecretKey::from_random(KeyType::ED25519)
}

fn pks(ks: &[SecretKey]) -> Vec<String> {
    ks.iter().map(|k| k.public_key().to_string()).collect()
}

/// A NEAR owner's account (factory `create_account`, one device key; no full-access key).
async fn pred_ta(env: &Env, name: &str, fund: u128) -> anyhow::Result<Ta> {
    let u = env.user(name, fund, (100 * NEAR, 100 * NEAR)).await?;
    Ok(Ta { acc: u.account, door: Door::Pred(u.owner), device: u.device })
}

/// An EVM secp256k1 owner's account at `<label>.<factory>`, initialised as the factory would (`owner_auth`, as
/// v170_config.rs `signer_ta`), with the factory-paid allocation, the sandbox's full-access key deleted (a real
/// account has none), a relayer, and one device key added through the signed door (SwitchKeys). Its code is its own
/// (deployed, not a global contract), so `fund_near` covers its ~19.3 NEAR stake: 30 at least.
async fn signed_ta(env: &Env, label: &str, fund_near: u128) -> anyhow::Result<Ta> {
    let s = Signer::secp256k1(label);
    let f = env.factory.id();
    assert!(env.root.transfer_near(f, NearToken::from_near(fund_near + 1)).await?.is_success());
    let acc = env
        .factory
        .as_account()
        .create_subaccount(label)
        .initial_balance(NearToken::from_near(fund_near))
        .transact()
        .await?
        .into_result()?;
    let code = std::env::var("NT_ACCOUNT_WASM").ok().map(std::fs::read).transpose()?;
    let code = code.unwrap_or_else(|| out("trading_account"));
    let c = deploy_code(&acc, &code).await?;
    let kind = serde_json::to_value(s.kind())?;
    // `created`: an older build's init (NT_ACCOUNT_WASM, the red run) still sends 1.2's DCL registration, refused
    env.created(
        c.call("init")
            .args_json(json!({
                "owner": s.owner_id(),
                "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": env.fees.id()},
                "caps": caps_json((100 * NEAR, 100 * NEAR)),
                "dex_allowlist": [
                    {"id": env.rhea.id(), "kind": "RheaClassic"},
                    {"id": env.dcl.id(), "kind": "RheaDcl"},
                    {"id": env.plach.id(), "kind": "Plach"},
                ],
                "wrap": env.wrap.id(),
                "automation": null,
                "owner_auth": {"kind": kind, "home": "Near"},
            }))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?,
    )?;
    // the allocation is 1.7.0's (WP8): a build without it (the red run's 1.6.0) has none to receive
    if wasm_exports(&code).iter().any(|e| e == "receive_allocation") {
        ok(env
            .factory
            .as_account()
            .call(c.id(), "receive_allocation")
            .deposit(NearToken::from_yoctonear(ALLOCATION))
            .gas(Gas::from_tgas(30))
            .transact()
            .await?)?;
    }
    ok(acc.batch(acc.id()).delete_key(acc.secret_key().public_key()).transact().await?)?;
    let relayer = sub(&env.root, &format!("{label}-r"), 50 * NEAR).await?;
    let dev = key();
    let mut ta = Ta { acc: c.id().clone(), door: Door::Signed(Box::new(s), relayer), device: acc.clone() };
    ok(ta.switch(env, &pks(std::slice::from_ref(&dev)), &[]).await?)?;
    ta.device = Account::from_secret_key(ta.acc.clone(), dev, &env.worker);
    Ok(ta)
}

/// The account's access keys: (public key, permission).
async fn key_list(env: &Env, acc: &AccountId) -> anyhow::Result<Vec<(String, Value)>> {
    Ok(env
        .access_keys(acc)
        .await?
        .into_iter()
        .map(|k| (k["public_key"].as_str().unwrap().to_string(), k["access_key"]["permission"].clone()))
        .collect())
}

/// A FunctionCall key to the account itself with DEVICE_METHODS and no allowance (what the TA adds).
fn is_device(acc: &AccountId, perm: &Value) -> bool {
    let fc = &perm["FunctionCall"];
    fc["receiver_id"] == json!(acc)
        && fc["allowance"].is_null()
        && fc["method_names"]
            .as_array()
            .map(|m| m.iter().map(|x| x.as_str().unwrap()).collect::<Vec<_>>().join(","))
            == Some(device_methods())
}

/// The device-key events of `r`, in log order: (event, public key, replaced, ok).
fn key_events(r: &ExecutionFinalResult) -> Vec<(String, String, bool, bool)> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| e["event"].as_str().is_some_and(|n| n.starts_with("device_key_")))
        .map(|e| {
            let d = &e["data"];
            (
                e["event"].as_str().unwrap().to_string(),
                d["public_key"].as_str().unwrap().to_string(),
                d["replaced"].as_bool().unwrap_or(false),
                d["ok"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// Every receipt of `r` in outcome order: (its actions by kind, a function call by its method, joined " + "; gas
/// burnt, TGas; failed), from the node's EXPERIMENTAL_tx_status.
async fn receipts(
    env: &Env,
    r: &ExecutionFinalResult,
    sender: &AccountId,
) -> anyhow::Result<Vec<(String, f64, bool)>> {
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), sender).await?;
    let name = |acts: &[Value]| -> String {
        acts.iter()
            .map(|a| match a {
                Value::String(s) => s.clone(),
                Value::Object(o) => match o.get("FunctionCall") {
                    Some(f) => f["method_name"].as_str().unwrap_or_default().to_string(),
                    None => o.keys().next().cloned().unwrap_or_default(),
                },
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join(" + ")
    };
    let mut names = std::collections::BTreeMap::new();
    for rc in st["receipts"].as_array().cloned().unwrap_or_default() {
        if let Some(acts) = rc["receipt"]["Action"]["actions"].as_array() {
            names.insert(rc["receipt_id"].as_str().unwrap_or_default().to_string(), name(acts));
        }
    }
    let first =
        st["transaction_outcome"]["outcome"]["receipt_ids"][0].as_str().unwrap_or_default().to_string();
    names.entry(first).or_insert_with(|| name(st["transaction"]["actions"].as_array().unwrap()));
    Ok(st["receipts_outcome"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            let n = names.get(o["id"].as_str().unwrap()).cloned().unwrap_or_else(|| "?".into());
            let g = o["outcome"]["gas_burnt"].as_u64().unwrap() as f64 / 1e12;
            (n, g, o["outcome"]["status"].get("Failure").is_some())
        })
        .collect())
}

/// Protocol fees from the node (EXPERIMENTAL_protocol_config, runtime_config.transaction_costs), TGas.
struct Fees {
    tc: Value,
}

impl Fees {
    async fn read(env: &Env) -> anyhow::Result<Self> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_protocol_config",
            "params": {"finality": "final"}});
        let v: Value =
            reqwest::Client::new().post(env.worker.rpc_addr()).json(&body).send().await?.json().await?;
        println!("WP6S protocol_version {}", v["result"]["protocol_version"]);
        Ok(Fees { tc: v["result"]["runtime_config"]["transaction_costs"].clone() })
    }
    fn f(&self, path: &[&str], part: &str) -> f64 {
        let mut x = &self.tc;
        for p in path {
            x = &x[*p];
        }
        x[part].as_u64().unwrap_or_else(|| panic!("fee {path:?}.{part}: {x}")) as f64 / 1e12
    }
    /// One replace receipt (DeleteKey + AddKey(DEVICE_METHODS) to self) and its data receipt to `on_keys_replaced`:
    /// (send, execution).
    fn replace(&self) -> (f64, f64) {
        let bytes = device_methods().len() as f64;
        let ac = ["action_creation_config"];
        let part = |p: &str| {
            self.f(&["action_receipt_creation_config"], p)
                + self.f(&[ac[0], "delete_key_cost"], p)
                + self.f(&[ac[0], "add_key_cost", "function_call_cost"], p)
                + self.f(&[ac[0], "add_key_cost", "function_call_cost_per_byte"], p) * bytes
                + self.f(&["data_receipt_creation_config", "base_cost"], p)
        };
        (part("send_sir"), part("execution"))
    }
    /// A callback function call to self with `args` bytes: (send, execution).
    fn call(&self, args: usize) -> (f64, f64) {
        let ac = ["action_creation_config"];
        let part = |p: &str| {
            self.f(&["action_receipt_creation_config"], p)
                + self.f(&[ac[0], "function_call_cost"], p)
                + self.f(&[ac[0], "function_call_cost_per_byte"], p) * args as f64
        };
        (part("send_sir"), part("execution"))
    }
}

/// The account at the ceiling the unit row names: 1,024 stored orders (copies of one plain buy order, placed by the
/// device) and 256 seen ids of 64 B (integration_tests::ceiling); loading at 2.0 MB by arithmetic (this build is
/// smaller: `ceiling::load_to_2mb`).
async fn at_ceiling(env: &Env, ta: &Ta) -> anyhow::Result<()> {
    let exp = env.now_ns().await? + 30 * 86_400_000_000_000;
    let r = okr(ta
        .device
        .call(&ta.acc, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": "1000",
            "min_out": "1", "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let id: u64 = r.json::<String>()?.parse()?;
    ceiling::orders_full(&env.worker, &ta.acc, id, exp).await?;
    ceiling::seen_full(&env.worker, &ta.acc).await?;
    Ok(())
}

/// One switch's gas, measured: each receipt and the rules.
struct Measured {
    what: String,
    adds: usize,
    removes: usize,
    door: f64,
    keys: f64,
    sw: f64,
    replaces: f64,
    rp: f64,
    path: f64,
    reserved: f64,
}

/// `ta.switch(add, remove)` measured from its receipts: the door's own receipt, the key receipts, `on_keys_switched`,
/// the replace receipts and `on_keys_replaced`, each wasm receipt with loading at 2.0 MB. `path`: every receipt's
/// burn (the whole transaction, `total_gas_burnt`, + the loading gap per wasm receipt); `reserved`: what the door
/// must hold back, its own burn + the key receipts + `on_keys_switched`'s static gas (which pays for everything after
/// it) + that callback's execution fees.
async fn measure(
    env: &Env,
    fees: &Fees,
    ta: &Ta,
    what: &str,
    add: &[String],
    remove: &[String],
    listed: bool,
) -> anyhow::Result<(Measured, ExecutionFinalResult)> {
    let r = ta.switch(env, add, remove).await?;
    assert!(r.is_success(), "{what}: {:?}", r.clone().into_result().err());
    let rs = receipts(env, &r, ta.sender()).await?;
    let gap = ceiling::load_to_2mb();
    let of = |n: &str| rs.iter().filter(|x| x.0 == n).map(|x| x.1).sum::<f64>();
    let count = |n: &str| rs.iter().filter(|x| x.0 == n).count();
    let door_name = if matches!(ta.door, Door::Pred(_)) { "owner_switch_keys" } else { "owner_signed" };
    let (a, n) = (add.len(), add.len() + remove.len());
    // the shape: each key its own receipt, one on_keys_switched; on the listed path one replace receipt per add and
    // one on_keys_replaced
    assert_eq!(
        (count("AddKey"), count("DeleteKey"), count("on_keys_switched")),
        (a, remove.len(), 1),
        "{what}"
    );
    let failed_adds = rs.iter().filter(|x| x.0 == "AddKey" && x.2).count();
    assert_eq!(failed_adds, if listed { a } else { 0 }, "{what}: failed AddKey receipts");
    let reps = if listed { a } else { 0 };
    assert_eq!(count("DeleteKey + AddKey"), reps, "{what}");
    assert_eq!(count("on_keys_replaced"), usize::from(reps > 0), "{what}");
    assert!(rs.iter().filter(|x| x.0 != "AddKey").all(|x| !x.2), "{what}: a failed receipt {rs:?}");
    let wasm = 2 + usize::from(reps > 0);
    let args = serde_json::to_vec(&json!({"add": add, "remove": remove}))?.len();
    let m = Measured {
        what: format!("{} {what}", ta.name()),
        adds: a,
        removes: remove.len(),
        door: of(door_name) + gap,
        keys: of("AddKey") + of("DeleteKey"),
        sw: of("on_keys_switched") + gap,
        replaces: of("DeleteKey + AddKey"),
        rp: if reps > 0 { of("on_keys_replaced") + gap } else { 0.0 },
        path: r.total_gas_burnt.as_gas() as f64 / 1e12 + gap * wasm as f64,
        reserved: of(door_name)
            + gap
            + of("AddKey")
            + of("DeleteKey")
            + keys_switched(a, remove.len())
            + fees.call(args).1
            + fees.f(&["data_receipt_creation_config", "base_cost"], "execution") * n as f64,
    };
    for (name, g, failed) in &rs {
        println!(
            "WP6S_RECEIPT {} | {name} | {g:.3} TGas burnt{}",
            m.what,
            if *failed { " (failed)" } else { "" }
        );
    }
    Ok((m, r))
}

/// The rows of one measured switch: the 2x rule on each callback (its burn at 2.0 MB, less the send fees of what it
/// schedules that GAS_REPLACE_RECEIPT and GAS_PER_ACTION reserve, at most half its own budget `keys_cb`), the
/// replaces within GAS_REPLACE_RECEIPT each, `on_keys_switched`'s static gas covering itself and all it schedules, and
/// the whole path within half the door's budget. Returns the failures and the BURN_SWITCH_PER_KEY each callback's
/// burn needs by the rule (`(2 x burn - loading - CB_MARGIN - BURN_KEY_CB) / keys`).
fn rules(m: &Measured, fees: &Fees, args_rp: usize) -> (Vec<String>, f64) {
    let mut bad = vec![];
    let (rep_send, rep_exec) = fees.replace();
    let (cb_send, cb_exec) = fees.call(args_rp);
    let reps = if m.rp > 0.0 { m.adds } else { 0 };
    let sched_send = if reps > 0 { rep_send * reps as f64 + cb_send } else { 0.0 };
    let sw_net = m.sw - sched_send;
    let need = |at: f64, k: usize| {
        (2.0 * at - load_full() - src_tgas("CB_MARGIN") - src_tgas("BURN_KEY_CB")) / k as f64
    };
    let n = m.adds + m.removes;
    let mut bpk = need(sw_net, n);
    let half = |b: f64| b / 2.0;
    if sw_net > half(keys_cb(n)) {
        bad.push(format!("{}: on_keys_switched {sw_net:.3} > half of {:.3}", m.what, keys_cb(n)));
    }
    if reps > 0 {
        bpk = bpk.max(need(m.rp, reps));
        if m.rp > half(keys_cb(reps)) {
            bad.push(format!("{}: on_keys_replaced {:.3} > half of {:.3}", m.what, m.rp, keys_cb(reps)));
        }
        // each replace: its send (burnt in on_keys_switched) + its execution (its own receipt's burn, or the fee
        // table's, its data receipt's included, whichever is more) within GAS_REPLACE_RECEIPT
        let per = rep_send + rep_exec.max(m.replaces / reps as f64);
        println!(
            "WP6S_REPLACE {} | per replace {per:.3} of GAS_REPLACE_RECEIPT {:.3}",
            m.what,
            src_tgas("GAS_REPLACE_RECEIPT")
        );
        if per > src_tgas("GAS_REPLACE_RECEIPT") {
            bad.push(format!("{}: a replace {per:.3} > GAS_REPLACE_RECEIPT", m.what));
        }
        // on_keys_switched's static gas: its burn (the sends included), the replaces' execution, the callback's
        // execution and on_keys_replaced's static gas
        let used = m.sw + m.replaces + cb_exec + keys_cb(reps);
        let st = keys_switched(m.adds, m.removes);
        println!("WP6S_STATIC {} | on_keys_switched uses {used:.3} of its static {st:.3}", m.what);
        if used > st {
            bad.push(format!("{}: on_keys_switched {used:.3} > static {st:.3}", m.what));
        }
    }
    for (what, v) in [("path burnt", m.path), ("reserved", m.reserved)] {
        if v > DOOR_BUDGET / 2.0 {
            bad.push(format!("{}: {what} {v:.3} > half of {DOOR_BUDGET}", m.what));
        }
    }
    println!(
        "WP6S_GAS {} | adds {} removes {} | door {:.3} | key receipts {:.3} | on_keys_switched {:.3} (net {sw_net:.3}, \
         own budget {:.3}) | replaces {:.3} | on_keys_replaced {:.3} (own budget {:.3}) | path {:.3} | reserved {:.3} \
         of {DOOR_BUDGET} (margin to half {:.3}) | BURN_SWITCH_PER_KEY need {bpk:.3}",
        m.what,
        m.adds,
        m.removes,
        m.door,
        m.keys,
        m.sw,
        keys_cb(n),
        m.replaces,
        m.rp,
        if reps > 0 { keys_cb(reps) } else { 0.0 },
        m.path,
        m.reserved,
        DOOR_BUDGET / 2.0 - m.path.max(m.reserved)
    );
    (bad, bpk)
}

/// CTO 27 Nov 19:15Z (1b), the unit row's part 2: MAX_SWITCH_KEYS on both doors at the ceiling (`at_ceiling`), on the
/// worst path (every add already listed, so every AddKey fails and is replaced) at 8 + 24 and 32 + 0, each beside the
/// same switch with every add new (no replace). Every receipt's burn is printed (`WP6S_RECEIPT`); each callback held to
/// the 2x rule, which sets BURN_SWITCH_PER_KEY (the largest need printed, `WP6S_BPK`); every replace within
/// GAS_REPLACE_RECEIPT; on_keys_switched's static gas covering all it schedules; the whole path within half the door's
/// 300 TGas.
#[tokio::test]
async fn wp6s_sandbox_gas_at_the_bound() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let fees = Fees::read(&env).await?;
    let n = max_switch_keys();
    assert!(n >= 32, "MAX_SWITCH_KEYS below the plan's floor");
    let mut bad = vec![];
    let mut bpk: f64 = 0.0;
    for ta in [pred_ta(&env, "gasp", 60 * NEAR).await?, signed_ta(&env, "gass", 60).await?] {
        at_ceiling(&env, &ta).await?;
        let ks: Vec<SecretKey> = (0..n).map(|_| key()).collect();
        let k = pks(&ks);
        let more: Vec<String> = pks(&(0..24).map(|_| key()).collect::<Vec<_>>());
        let rp_args = |a: &[String]| serde_json::to_vec(&json!({"public_keys": a})).unwrap().len();
        let mut run = |m: Measured, args: usize| {
            let (b, need) = rules(&m, &fees, args);
            bad.extend(b);
            bpk = bpk.max(need);
        };
        // 32 + 0: new, then every add listed
        let (m, _) = measure(&env, &fees, &ta, "32 + 0, every add new", &k, &[], false).await?;
        run(m, 0);
        let (m, _) = measure(&env, &fees, &ta, "32 + 0, every add listed", &k, &[], true).await?;
        run(m, rp_args(&k));
        // 8 + 24: 8 new adds and 24 present removes, then 8 listed adds and 24 present removes
        let (m, _) = measure(&env, &fees, &ta, "8 + 24, every add new", &more[..8], &k[8..], false).await?;
        run(m, 0);
        let fill: Vec<String> = pks(&(0..16).map(|_| key()).collect::<Vec<_>>());
        ok(ta.switch(&env, &fill, &[]).await?)?;
        let gone: Vec<String> = more[..8].iter().chain(fill.iter()).cloned().collect();
        let (m, _) = measure(&env, &fees, &ta, "8 + 24, every add listed", &k[..8], &gone, true).await?;
        run(m, rp_args(&k[..8]));
    }
    println!(
        "WP6S_BPK the 2x rule's BURN_SWITCH_PER_KEY: {bpk:.3} TGas (lib.rs {:.3}); MAX_SWITCH_KEYS {n}",
        src_tgas("BURN_SWITCH_PER_KEY")
    );
    assert!(bpk <= src_tgas("BURN_SWITCH_PER_KEY"), "raise BURN_SWITCH_PER_KEY to {bpk:.3}");
    assert!(bad.is_empty(), "{bad:#?}");
    Ok(())
}

/// (b) on both doors: a remove of a key already gone fails only itself (`device_key_removed{ok: false}`), the other
/// remove and both adds land, and the key list says so.
#[tokio::test]
async fn wp6s_a_removed_key_already_gone_fails_only_itself() -> anyhow::Result<()> {
    let env = Env::new().await?;
    for ta in [pred_ta(&env, "gonep", 12 * NEAR).await?, signed_ta(&env, "gones", 30).await?] {
        let (x, ghost, a, b) = (key(), key(), key(), key());
        ok(ta.switch(&env, &pks(std::slice::from_ref(&x)), &[]).await?)?;
        let r = ta.switch(&env, &pks(&[a.clone(), b.clone()]), &pks(&[x.clone(), ghost.clone()])).await?;
        assert!(r.is_success(), "{}: {:?}", ta.name(), r.clone().into_result().err());
        let pk = |k: &SecretKey| k.public_key().to_string();
        assert_eq!(
            key_events(&r),
            vec![
                ("device_key_added".into(), pk(&a), false, true),
                ("device_key_added".into(), pk(&b), false, true),
                ("device_key_removed".into(), pk(&x), false, true),
                ("device_key_removed".into(), pk(&ghost), false, false),
            ],
            "{}",
            ta.name()
        );
        let failed: Vec<String> = r.receipt_failures().iter().map(|f| format!("{f:?}")).collect();
        assert_eq!(failed.len(), 1, "{}: only the gone key's DeleteKey fails: {failed:?}", ta.name());
        let l = key_list(&env, &ta.acc).await?;
        let has = |k: &SecretKey| l.iter().any(|(p, perm)| *p == pk(k) && is_device(&ta.acc, perm));
        assert!(has(&a) && has(&b), "{}: {l:?}", ta.name());
        assert!(!l.iter().any(|(p, _)| *p == pk(&x) || *p == pk(&ghost)), "{}: {l:?}", ta.name());
    }
    Ok(())
}

/// (c) on both doors: a remove of the automation key is refused `E_AUTOMATION_KEY`, nothing sent: the key list is
/// unchanged, the good add beside it included.
#[tokio::test]
async fn wp6s_automation_key_remove_refused_nothing_sent() -> anyhow::Result<()> {
    let env = Env::new().await?;
    for ta in [pred_ta(&env, "autop", 12 * NEAR).await?, signed_ta(&env, "autos", 30).await?] {
        let auto = key();
        ta.set_automation(&env, &auto.public_key().to_string()).await?;
        let before = key_list(&env, &ta.acc).await?;
        let r = ta.switch(&env, &pks(&[key()]), &pks(std::slice::from_ref(&auto))).await?;
        fails_with(&r, "E_AUTOMATION_KEY");
        assert!(key_events(&r).is_empty(), "{}", ta.name());
        env.worker.fast_forward(2).await?;
        assert_eq!(key_list(&env, &ta.acc).await?, before, "{}", ta.name());
    }
    Ok(())
}

/// (d) on both doors: a listed add (the key on the account already, here with another permission and nonce, patched)
/// gets the replace: its AddKey fails, `on_keys_switched` replaces it in its own receipt, `on_keys_replaced` reports
/// `replaced: true, ok: true`, and view_access_key_list shows it as a FunctionCall key with DEVICE_METHODS, its nonce
/// the new key's (the runtime's block-based one), not the old.
#[tokio::test]
async fn wp6s_a_listed_add_gets_the_replace() -> anyhow::Result<()> {
    let env = Env::new().await?;
    for ta in [pred_ta(&env, "listp", 12 * NEAR).await?, signed_ta(&env, "lists", 30).await?] {
        let k = key();
        let mut ak = AccessKey::function_call_access(&ta.acc, &["get_config"], None);
        ak.nonce = 7;
        env.worker.patch(&ta.acc).access_key(k.public_key(), ak).transact().await?;
        let r = ta.switch(&env, &pks(std::slice::from_ref(&k)), &[]).await?;
        assert!(r.is_success(), "{}", ta.name());
        let pk = k.public_key().to_string();
        assert_eq!(
            key_events(&r),
            vec![("device_key_added".into(), pk.clone(), true, true)],
            "{}",
            ta.name()
        );
        let rs = receipts(&env, &r, ta.sender()).await?;
        assert!(rs.iter().any(|x| x.0 == "DeleteKey + AddKey" && !x.2), "{}: {rs:?}", ta.name());
        let all = env.access_keys(&ta.acc).await?;
        let v = all.iter().find(|x| x["public_key"] == json!(pk)).expect("the key");
        assert!(is_device(&ta.acc, &v["access_key"]["permission"]), "{}: {v}", ta.name());
        assert_ne!(v["access_key"]["nonce"], json!(7), "{}: the old key's nonce", ta.name());
        println!("WP6S listed add after the replace ({}): {v}", ta.name());
    }
    Ok(())
}

/// (e) TA 1.6.0 has no such method: `owner_switch_keys` fails MethodNotFound, and the signed door refuses the
/// unknown op (`switch_keys` is no OwnerOp of 1.6.0: E_PAYLOAD); the key list is unchanged on both.
#[tokio::test]
async fn wp6s_1_6_0_has_no_such_method() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let u = env.user("old", 12 * NEAR, (NEAR, NEAR)).await?;
    let before = key_list(&env, &u.account).await?;
    let r = u
        .owner
        .call(&u.account, "owner_switch_keys")
        .args_json(json!({"add": pks(&[key()]), "remove": []}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    let e = format!("{:?}", r.clone().into_result().err());
    assert!(e.contains("MethodNotFound"), "{e}");
    // the signed door of 1.6.0, on an EVM owner's 1.6.0 account
    let s = Signer::secp256k1("old-s");
    let f = env.factory.id();
    assert!(env.root.transfer_near(f, NearToken::from_near(13)).await?.is_success());
    let acc = env
        .factory
        .as_account()
        .create_subaccount("olds")
        .initial_balance(NearToken::from_near(12))
        .transact()
        .await?
        .into_result()?;
    let c = deploy_code(&acc, &out("trading_account_v1_6_0")).await?;
    ok(c.call("init")
        .args_json(json!({
            "owner": s.owner_id(),
            "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": env.fees.id()},
            "caps": caps_json((NEAR, NEAR)),
            "dex_allowlist": [{"id": env.rhea.id(), "kind": "RheaClassic"}],
            "wrap": env.wrap.id(),
            "automation": null,
            "owner_auth": {"kind": serde_json::to_value(s.kind())?, "home": "Near"},
        }))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    let relayer = sub(&env.root, "olds-r", 10 * NEAR).await?;
    let before_s = key_list(&env, c.id()).await?;
    let mp =
        sign(&env, &s, c.id(), &json!([{"op": "switch_keys", "add": pks(&[key()]), "remove": []}])).await?;
    let r = relayer
        .call(c.id(), "owner_signed")
        .args_json(json!({"signed": mp}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    let e = format!("{:?}", r.clone().into_result().err());
    println!("WP6S 1.6.0 signed door: {}", &e[..e.len().min(400)]);
    fails_with(&r, "E_PAYLOAD");
    env.worker.fast_forward(2).await?;
    assert_eq!(key_list(&env, &u.account).await?, before);
    assert_eq!(key_list(&env, c.id()).await?, before_s);
    Ok(())
}

/// (f) "Sign out everywhere" on both doors: 5 devices x 3 keys (15 device keys), the automation key and one stored
/// 24/7 order; one call, add [] and all 15. After it the list holds no device key (no FunctionCall key with
/// DEVICE_METHODS), the automation key is still there, and the order still fires; then a fresh add of 3 keys lands and
/// the list is exactly those 3 and the automation key.
#[tokio::test]
async fn wp6s_sign_out_everywhere() -> anyhow::Result<()> {
    let env = Env::new().await?;
    for ta in [pred_ta(&env, "outp", 12 * NEAR).await?, signed_ta(&env, "outs", 30).await?] {
        let w = ta.name();
        let auto = key();
        ta.set_automation(&env, &auto.public_key().to_string()).await?;
        // 15 device keys: the device's own, and 14 more
        let more: Vec<SecretKey> = (0..14).map(|_| key()).collect();
        ok(ta.switch(&env, &pks(&more), &[]).await?)?;
        let exp = env.now_ns().await? + 3_600_000_000_000;
        let amount = NEAR / 10;
        let id: String = okr(ta
            .device
            .call(&ta.acc, "place_order")
            .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": amount.to_string(),
                "min_out": "1", "trigger_meta": "{}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
            .gas(Gas::from_tgas(30))
            .transact()
            .await?)?
        .json()?;
        let l = key_list(&env, &ta.acc).await?;
        let devices: Vec<String> =
            l.iter().filter(|(_, p)| is_device(&ta.acc, p)).map(|(k, _)| k.clone()).collect();
        assert_eq!(devices.len(), 15, "{w}: {l:?}");
        let r = ta.switch(&env, &[], &devices).await?;
        assert!(r.is_success() && r.receipt_failures().is_empty(), "{w}: {:?}", r.receipt_failures());
        assert_eq!(key_events(&r).iter().filter(|e| e.0 == "device_key_removed" && e.3).count(), 15, "{w}");
        let l = key_list(&env, &ta.acc).await?;
        assert_eq!(
            l.iter().map(|x| x.0.clone()).collect::<Vec<_>>(),
            vec![auto.public_key().to_string()],
            "{w}: {l:?}"
        );
        assert!(!l.iter().any(|(_, p)| is_device(&ta.acc, p)), "{w}");
        // the order still fires
        let bot = Account::from_secret_key(ta.acc.clone(), auto.clone(), &env.worker);
        let f = bot
            .call(&ta.acc, "execute_order")
            .args_json(json!({"order_id": id, "ops": env.buy_ops(amount, 1, true), "revision": "0"}))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        assert!(f.logs().iter().any(|l| l.contains("order_filled")), "{w}: {:?}", f.failures());
        // a fresh sign-in: 3 keys
        let fresh: Vec<SecretKey> = (0..3).map(|_| key()).collect();
        ok(ta.switch(&env, &pks(&fresh), &[]).await?)?;
        let mut got: Vec<String> = key_list(&env, &ta.acc).await?.into_iter().map(|x| x.0).collect();
        let mut want: Vec<String> = pks(&fresh).into_iter().chain([auto.public_key().to_string()]).collect();
        got.sort();
        want.sort();
        assert_eq!(got, want, "{w}");
    }
    Ok(())
}

/// (g) Row 1a on chain (predecessor door): of 3 listed adds, the 2nd's replace fails for its storage balance. Keys 1
/// and 3 are listed as the TA lists a device key (their replace changes no byte); key 2 is listed with a one-method
/// permission (patched), so its replace grows the account by the rest of DEVICE_METHODS. With the account's balance
/// at its storage stake + less than that growth, key 2's replace receipt fails (LackBalanceForState) and reverts
/// whole: keys 1 and 3 replaced (`ok: true`), key 2 `ok: false` and in the list exactly as before the switch.
/// The signed door writes its nonce, so its balance can't sit that close: the predecessor door only.
#[tokio::test]
async fn wp6s_a_failed_replace_fails_only_its_key() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let ta = pred_ta(&env, "stor", 12 * NEAR).await?;
    let (k1, k2, k3) = (key(), key(), key());
    ok(ta.switch(&env, &pks(&[k1.clone(), k3.clone()]), &[]).await?)?;
    let mut ak = AccessKey::function_call_access(&ta.acc, &["execute"], None);
    ak.nonce = 7;
    env.worker.patch(&ta.acc).access_key(k2.public_key(), ak).transact().await?;
    let pk = |k: &SecretKey| k.public_key().to_string();
    let k2_before =
        env.access_keys(&ta.acc).await?.into_iter().find(|x| x["public_key"] == json!(pk(&k2))).unwrap();
    // the balance: its storage stake + 5/8 of key 2's growth — enough for UNR-E-06's temporary 78 B
    // `K_KEY_HOLD` (written in `switch_keys` and freed in `on_keys_switched` before replace receipts
    // run), yet still below key 2's ~182 B `DEVICE_METHODS` replace growth even after gas rewards.
    env.worker.fast_forward(3).await?;
    let growth = (device_methods().len() - "execute".len()) as u128 * 10u128.pow(19);
    env.worker
        .patch(&ta.acc)
        .account_from_current(move |a| {
            let stake = a.storage_usage as u128 * 10u128.pow(19);
            let mut p = near_workspaces::types::AccountDetailsPatch::from(a);
            p.balance = Some(NearToken::from_yoctonear(stake + growth * 5 / 8));
            p
        })
        .transact()
        .await?;
    let r = ta.switch(&env, &pks(&[k1.clone(), k2.clone(), k3.clone()]), &[]).await?;
    assert!(r.is_success(), "{:?}", r.clone().into_result().err());
    let ev = key_events(&r);
    println!("WP6S 1a events {ev:?}");
    assert_eq!(
        ev,
        vec![
            ("device_key_added".into(), pk(&k1), true, true),
            ("device_key_added".into(), pk(&k2), true, false),
            ("device_key_added".into(), pk(&k3), true, true),
        ]
    );
    let rs = receipts(&env, &r, ta.sender()).await?;
    let reps: Vec<bool> = rs.iter().filter(|x| x.0 == "DeleteKey + AddKey").map(|x| x.2).collect();
    assert_eq!(reps, vec![false, true, false], "{rs:?}");
    let all = env.access_keys(&ta.acc).await?;
    let find = |k: &SecretKey| all.iter().find(|x| x["public_key"] == json!(pk(k))).cloned().expect("listed");
    assert!(is_device(&ta.acc, &find(&k1)["access_key"]["permission"]));
    assert!(is_device(&ta.acc, &find(&k3)["access_key"]["permission"]));
    assert_eq!(find(&k2), k2_before, "key 2 exactly as before the switch");
    Ok(())
}
