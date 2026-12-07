//! TA 1.7.0 WP1 (docs/contracts/ta-final-plan.md §4 WP1, §5.12, §5.14, §5.15; row map
//! contracts/audit-evidence/v170/wp1/0-checklist-map.txt): order fires on a real chain. Each test is red on
//! the parent build (NT_ACCOUNT_WASM = the base's wasm) where its row says so (3-red.txt).
//!
//! Venues the rows need and no mainnet contract can stage (a pad that refunds part and sends dust, keeps
//! the NEAR, lends tokens by a transfer-call, breaks the balance read; a Kelytra exchange whose refund is
//! undelivered; a raw-swap venue that reports part of its input unused) are `mocks/mock-venue`, deployed at
//! the ids the factory's allowlist names under the sandbox root (`test.near`).
use ed25519_dalek::{Signer, SigningKey};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use serde_json::{json, Value};

const ROOT: &str = "test.near";
const SD: u128 = 1_250_000_000_000_000_000_000; // 0.00125 N

fn id(s: &str) -> AccountId {
    s.parse().unwrap()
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

/// The TGas burnt by the receipt that logged `event`, less contract loading at this build's size.
fn own_burn(r: &ExecutionFinalResult, event: &str) -> f64 {
    let tag = format!("\"event\":\"{event}\"");
    let o =
        r.receipt_outcomes().iter().find(|o| o.logs.iter().any(|l| l.contains(&tag))).cloned().expect(event);
    let path = std::env::var("NT_ACCOUNT_WASM")
        .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../out/trading_account.wasm").into());
    let size = std::fs::metadata(path).unwrap().len();
    (o.gas_burnt.as_gas() as f64 - (35_445_963 + 1_089_295 * size) as f64) / 1e12
}

/// The build a red run swaps in (`NT_ACCOUNT_WASM`, `NT_FACTORY_WASM`; as `Env::new`).
fn wasm_var(k: &str) -> Option<Vec<u8>> {
    std::env::var(k).ok().map(|p| std::fs::read(p).expect(k))
}

/// A settle callback's own burn fits 10 TGas (GAS_CALLBACK before the gas-fit pass; stricter than every budget
/// these callbacks get now) with loading at WASM_MAX_BYTES (2,000,000 B) and the 2 TGas margin (lib.rs CB_MARGIN).
fn fits_callback(burn: f64, what: &str) {
    let load = (35_445_963 + 1_089_295 * 2_000_000u64) as f64 / 1e12;
    println!("{what}: {burn:.2} TGas own burn (+ {load:.2} loading at 2 MB + 2 margin <= 10)");
    assert!(burn + load + 2.0 <= 10.0, "{what}: {burn:.2} TGas");
}

/// A plain automation key (co-signing stays at its default, off).
async fn relayer(env: &Env, u: &User) -> anyhow::Result<Account> {
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&u.account, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    Ok(Account::from_secret_key(u.account.clone(), sk, &env.worker))
}

#[allow(clippy::too_many_arguments)]
async fn place(
    env: &Env,
    u: &User,
    tin: &AccountId,
    tout: &AccountId,
    amount: u128,
    min_out: u128,
    dexes: Vec<&AccountId>,
    via: Option<Value>,
) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let mut args = json!({"token_in": tin, "token_out": tout, "amount_in": amount.to_string(),
        "min_out": min_out.to_string(), "trigger_meta": "{\"v\":2,\"k\":\"sl\",\"l\":[400,1000,2000]}",
        "expires_at_ns": exp.to_string(), "dexes": dexes});
    if let Some(v) = via {
        args["via"] = v;
    }
    let r = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(args)
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let s: String = r.json()?;
    Ok(s.parse()?)
}

async fn fire(
    by: &Account,
    u: &User,
    order: u64,
    ops: Value,
    cosig: Option<Value>,
) -> anyhow::Result<ExecutionFinalResult> {
    fire_at(by, u, order, ops, cosig, 300).await
}

/// `fire` with `tgas` prepaid.
async fn fire_at(
    by: &Account,
    u: &User,
    order: u64,
    ops: Value,
    cosig: Option<Value>,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    // C70-28: a fire names the revision it read (a reduce is a new one)
    let revision = revision(by, &u.account, &order.to_string()).await?;
    let mut args = json!({"order_id": order.to_string(), "ops": ops, "revision": revision});
    if let Some(c) = cosig {
        args["cosig"] = c;
    }
    Ok(by.call(&u.account, "execute_order").args_json(args).gas(Gas::from_tgas(tgas)).transact().await?)
}

async fn view(env: &Env, u: &User, m: &str, args: Value) -> anyhow::Result<Value> {
    Ok(env.worker.view(&u.account, m).args_json(args).await?.json()?)
}

async fn order(env: &Env, u: &User, oid: u64) -> anyhow::Result<Value> {
    view(env, u, "get_order", json!({"order_id": oid.to_string()})).await
}

async fn owner_do(u: &User, method: &str, args: Value, tgas: u64) -> anyhow::Result<ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn mint(t: &AccountId, root: &Account, to: &AccountId, amount: u128) -> anyhow::Result<()> {
    ok(root
        .call(t, "mint")
        .args_json(json!({"account_id": to, "amount": amount.to_string()}))
        .transact()
        .await?)
}

/// A mock venue / token (`mocks/mock-venue`) at `<name>.<parent>` (12 N under the root, so it can hold a
/// 4 N mock of its own).
async fn mock(parent: &Account, name: &str) -> anyhow::Result<(Account, Contract)> {
    let near = if parent.id().as_str() == ROOT { 12 } else { 4 };
    let acc = parent
        .create_subaccount(name)
        .initial_balance(NearToken::from_near(near))
        .transact()
        .await?
        .into_result()?;
    let c = acc.deploy(&out("mock_venue")).await?.into_result()?;
    ok(c.call("new").transact().await?)?;
    Ok((acc, c))
}

async fn set(
    c: &Contract,
    mode: &str,
    out: Option<&AccountId>,
    pay: u128,
    unused: u128,
    refund: u128,
) -> anyhow::Result<()> {
    ok(c.call("set")
        .args_json(json!({"mode": mode, "out": out, "pay": pay.to_string(), "unused": unused.to_string(), "refund": refund.to_string()}))
        .transact()
        .await?)
}

// ---------------------------------------------------------------- the co-signature

/// The bytes a watcher signs (plan §5.15; fires.rs `cosig_msg`), written out field by field; `rev` is the
/// order's revision (`get_order().revision`, C70-26).
fn cosig_msg(account: &str, order_id: u64, rev: u64, h: u64, f: &Value) -> Vec<u8> {
    let mut b = vec![];
    let s = |b: &mut Vec<u8>, x: &str| {
        b.extend((x.len() as u32).to_le_bytes());
        b.extend(x.as_bytes());
    };
    let u = |x: &Value| x.as_str().unwrap().parse::<u128>().unwrap();
    s(&mut b, "nttrade-fireterms-v2");
    s(&mut b, account);
    s(&mut b, "relayer");
    b.extend(order_id.to_le_bytes());
    b.extend(rev.to_le_bytes());
    b.extend(h.to_le_bytes());
    b.extend(f["nonce"].as_u64().unwrap().to_le_bytes());
    b.extend(u(&f["min_out_final"]).to_le_bytes());
    let path = f["path"].as_array().unwrap();
    b.extend((path.len() as u32).to_le_bytes());
    for st in path {
        b.extend(u(&st["amount_in"]).to_le_bytes());
        let hops = st["hops"].as_array().unwrap();
        b.extend((hops.len() as u32).to_le_bytes());
        for h in hops {
            s(&mut b, h["venue"].as_str().unwrap());
            s(&mut b, h["pool"].as_str().unwrap());
        }
    }
    match f.get("chain_mid").filter(|m| !m.is_null()) {
        Some(m) => {
            b.push(1);
            b.extend(u(&m["min_mid"]).to_le_bytes());
            b.extend(u(&m["max_mid"]).to_le_bytes());
        }
        None => b.push(0),
    }
    match f.get("step") {
        Some(Value::Number(n)) => b.extend([1, 0, n.as_u64().unwrap() as u8]),
        Some(Value::String(_)) => b.extend([1, 1]),
        _ => b.push(0),
    }
    match f.get("width_bps").and_then(|w| w.as_u64()) {
        Some(w) => {
            b.push(1);
            b.extend((w as u32).to_le_bytes());
        }
        None => b.push(0),
    }
    b
}

fn cosig(sk: &SigningKey, u: &User, order_id: u64, rev: u64, h: u64, f: Value) -> Value {
    use base64::Engine;
    let sig = sk.sign(&cosig_msg(u.account.as_str(), order_id, rev, h, &f)).to_bytes();
    json!({"h": h, "fields": f, "sigs": [{"key_index": 0, "sig": base64::engine::general_purpose::STANDARD.encode(sig)}]})
}

fn key_str(sk: &SigningKey) -> String {
    format!("ed25519:{}", bs58::encode(sk.verifying_key().to_bytes()).into_string())
}

// the paged mock factory of WP5's suite (integration_tests::pages, C70-77): it answers each ask with a fixed read

/// A factory read: `seq`, the 20 pages (a config in the section shape, paged at generation 1) and the restrictions.
struct Read {
    seq: u64,
    pages: std::collections::BTreeMap<String, Option<String>>,
    restrict: Value,
}

fn read(seq: u64, sections: Value, restrict: Value) -> Read {
    Read { seq, pages: pages::pages_of(&sections, 1), restrict }
}

/// The factory publishes `r` (its other methods are gone until `restore`).
async fn publish(env: &Env, r: &Read) -> anyhow::Result<()> {
    pages::publish(&env.worker, env.factory.as_account(), r.seq, &r.pages, &r.restrict, &[]).await
}

async fn sync_paid(stranger: &Account, acc: &AccountId) -> anyhow::Result<ExecutionFinalResult> {
    Ok(stranger
        .call(acc, "sync_platform_config")
        .deposit(NearToken::from_near(1))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?)
}

/// The platform publishes `sec` as its `cosign` section at `seq` and a paid sync reads it on `u` (follow on: a
/// narrowing and a widening both apply at that sync, T2); the real factory back after. The sync's result.
async fn publish_cosign(env: &Env, u: &User, seq: u64, sec: Value) -> anyhow::Result<ExecutionFinalResult> {
    publish(env, &read(seq, json!({"cosign": sec}), json!([]))).await?;
    let stranger = sub(&env.root, &format!("syncer{seq}"), 10 * NEAR).await?;
    let r = okr(sync_paid(&stranger, &u.account).await?)?;
    env.factory.as_account().deploy(&out("factory")).await?.into_result()?;
    Ok(r)
}

/// C70-26 (CTO 7 Nov) with CS1-CS4, CS18 (plan §5.15) on a real chain, against real Rhea:
/// - co-signing is the platform's one switch, off by default: on a fresh 1.7.0 account a relayer fire with no
///   co-signature fills (red on 18401d452: `E_COSIG_MISSING`); the owner door `owner_set_cosign` is gone;
/// - the platform turns it on with no watcher key (k 1): refused at the sync (`keys_below_k`), it stays off and
///   the relayer still fires alone;
/// - on with a watcher key (k 1): a relayer fire without a co-signature is `E_COSIG_MISSING`; a co-signed fire
///   (nonce 0, the op's path and minimum, the order's revision) passes; the DEX refuses it, the order reopens,
///   and the same co-signature replayed is stale; another pool or a step outside the ladder is a mismatch; the
///   floor fires; one older than `max_age` is stale;
/// - the co-signature binds the order's revision: one signed before an `UpdateOrder` is `E_COSIG` after it;
/// - a device fire carrying a bad co-signature is refused; the nonce kill is refused first;
/// - the platform turns it off (a widening, at the sync that reads it): the relayer fires alone;
/// - gas: an order fire's first receipt with the switch off and on (k 1).
#[tokio::test]
async fn wp1_cosign_switch_on_a_real_chain() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("cs", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let meme = env.meme.id().clone();
    let wrap = env.wrap.id().clone();
    let rhea = env.rhea.id().clone();
    mint(&meme, &env.root, &u.account, 10u128.pow(24)).await?;
    let amt = 10u128.pow(21);
    let filled = |r: &ExecutionFinalResult| r.is_success() && !events(r, "order_filled").is_empty();
    // off by default: the relayer fires alone
    let b = place(&env, &u, &meme, &wrap, amt, 1, vec![&rhea], None).await?;
    let r = fire(&auto, &u, b, env.sell_ops(amt, 1, false), None).await?;
    assert!(filled(&r), "switch off (the default): fills alone: {:?}", r.failures());
    println!("relayer fire, switch off: execute_order {:.2} TGas own burn", own_burn(&r, "execute"));
    assert_eq!(view(&env, &u, "get_cosign_policy", json!({})).await?["on"], json!(false));
    let r = owner_do(&u, "owner_set_cosign", json!({"on": true}), 30).await?;
    assert!(
        format!("{:?}", r.failures()).contains("MethodNotFound"),
        "the owner door is gone: {:?}",
        r.failures()
    );
    // turn-on with fewer than k keys: refused, still off
    let r = publish_cosign(&env, &u, 1, json!({"relayer": {"keys": [], "k": 1, "on": true}})).await?;
    let synced = events(&r, "config_synced");
    assert!(
        synced[0]["refused"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["item"] == "cosign:relayer:on" && x["reason"] == "keys_below_k"),
        "{synced:?}"
    );
    assert_eq!(view(&env, &u, "get_cosign_policy", json!({})).await?["on"], json!(false));
    let c = place(&env, &u, &meme, &wrap, amt, 1, vec![&rhea], None).await?;
    assert!(filled(&fire(&auto, &u, c, env.sell_ops(amt, 1, false), None).await?), "still off");
    // on, one watcher key at k 1
    let sk = SigningKey::from_bytes(&[7; 32]);
    let sec =
        json!({"relayer": {"keys": [{"idx": 0, "key": key_str(&sk)}], "k": 1, "on": true}, "max_age": 20});
    let r = publish_cosign(&env, &u, 2, sec).await?;
    assert!(events(&r, "config_synced")[0]["applied"]
        .as_array()
        .unwrap()
        .contains(&json!("cosign:relayer:on")));
    let pol = view(&env, &u, "get_cosign_policy", json!({})).await?;
    assert_eq!(
        (pol["on"].clone(), pol["keys"][0][1].clone(), pol["k"].clone()),
        (json!(true), json!(key_str(&sk)), json!("1"))
    );
    assert_eq!(view(&env, &u, "get_platform_state", json!({})).await?["cosign"], json!(true));
    // order A: a floor Rhea can't meet (each fire is refused by the DEX and reopens)
    let a = place(&env, &u, &meme, &wrap, amt, NEAR, vec![&rhea], None).await?;
    fails_with(&fire(&auto, &u, a, env.sell_ops(amt, NEAR, false), None).await?, "E_COSIG_MISSING");
    let path = |amount: u128| json!([{"amount_in": amount.to_string(), "hops": [{"venue": rhea, "pool": env.pool_id.to_string()}]}]);
    let fields = |nonce: u64, min: u128, step: Value, w: Value| json!({"nonce": nonce, "min_out_final": min.to_string(), "path": path(amt), "step": step, "width_bps": w});
    let head = env.worker.view_block().await?.height();
    let c0 = cosig(&sk, &u, a, 0, head, fields(0, NEAR, json!(1), json!(400)));
    let r = fire(&auto, &u, a, env.sell_ops(amt, NEAR, false), Some(c0.clone())).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert!(!events(&r, "order_reopened").is_empty(), "the DEX refused it: reopened");
    assert_eq!(view(&env, &u, "get_fire_state", json!({"id": a.to_string()})).await?["nonce"], json!("1"));
    fails_with(&fire(&auto, &u, a, env.sell_ops(amt, NEAR, false), Some(c0)).await?, "E_COSIG_STALE");
    let wrong = {
        let mut f = fields(1, NEAR, json!(1), json!(400));
        f["path"][0]["hops"][0]["pool"] = json!("999");
        cosig(&sk, &u, a, 0, head, f)
    };
    fails_with(&fire(&auto, &u, a, env.sell_ops(amt, NEAR, false), Some(wrong)).await?, "E_COSIG_MISMATCH");
    let off_ladder = cosig(&sk, &u, a, 0, head, fields(1, NEAR, json!(2), json!(500)));
    fails_with(
        &fire(&auto, &u, a, env.sell_ops(amt, NEAR, false), Some(off_ladder)).await?,
        "E_COSIG_MISMATCH",
    );
    let r = fire(
        &auto,
        &u,
        a,
        env.sell_ops(amt, NEAR, false),
        Some(cosig(&sk, &u, a, 0, head, fields(1, NEAR, json!("floor"), Value::Null))),
    )
    .await?;
    assert!(
        r.is_success() && !events(&r, "order_reopened").is_empty(),
        "the floor step passes; the DEX refuses: {:?}",
        r.logs()
    );
    env.worker.fast_forward(25).await?;
    let old = cosig(&sk, &u, a, 0, head, fields(2, NEAR, json!(1), json!(400)));
    fails_with(&fire(&auto, &u, a, env.sell_ops(amt, NEAR, false), Some(old)).await?, "E_COSIG_STALE");
    // order B2 fills on a fresh co-signature
    let b2 = place(&env, &u, &meme, &wrap, amt, 1, vec![&rhea], None).await?;
    let head = env.worker.view_block().await?.height();
    let r = fire(
        &auto,
        &u,
        b2,
        env.sell_ops(amt, 1, false),
        Some(cosig(&sk, &u, b2, 0, head, fields(0, 1, json!(1), json!(400)))),
    )
    .await?;
    assert!(filled(&r), "{:?}", r.logs());
    println!("relayer fire, switch on (k = 1): execute_order {:.2} TGas own burn", own_burn(&r, "execute"));
    // the revision: a co-signature over revision 0 is refused once an UpdateOrder moves the order to 1
    let d = place(&env, &u, &meme, &wrap, amt, 1, vec![&rhea], None).await?;
    let before = cosig(&sk, &u, d, 0, head, fields(0, 1, json!(1), json!(400)));
    let exp = env.now_ns().await? + 7_200_000_000_000;
    let edit = json!([{"UpdateOrder": {"order_id": d.to_string(), "amount_in": amt.to_string(), "expires_at_ns": exp.to_string()}}]);
    ok(env.exec(&u.device, &u.account, edit, "upd-d", 0).await?)?;
    assert_eq!(order(&env, &u, d).await?["revision"], json!("1"));
    fails_with(&fire(&auto, &u, d, env.sell_ops(amt, 1, false), Some(before)).await?, "E_COSIG");
    let head = env.worker.view_block().await?.height();
    let after = cosig(&sk, &u, d, 1, head, fields(0, 1, json!(1), json!(400)));
    assert!(filled(&fire(&auto, &u, d, env.sell_ops(amt, 1, false), Some(after)).await?), "revision 1");
    // a device fire carrying a bad co-signature
    let e = place(&env, &u, &meme, &wrap, amt, 1, vec![&rhea], None).await?;
    let mut bad = cosig(&sk, &u, e, 0, head, fields(0, 1, json!(1), json!(400)));
    bad["sigs"][0]["key_index"] = json!(3);
    fails_with(&fire(&u.device, &u, e, env.sell_ops(amt, 1, false), Some(bad)).await?, "E_COSIG");
    // CS18: the nonce kill, refused first; the key's next transaction goes through
    fails_with(&fire(&auto, &u, u64::MAX, json!([]), None).await?, "E_NONCE_ADVANCE");
    fails_with(&fire(&auto, &u, e, env.sell_ops(amt, 1, false), None).await?, "E_COSIG_MISSING");
    // the platform turns it off (absent = off): the relayer fires alone again
    let sec = json!({"relayer": {"keys": [{"idx": 0, "key": key_str(&sk)}], "k": 1}, "max_age": 20});
    let r = publish_cosign(&env, &u, 3, sec).await?;
    assert!(events(&r, "config_synced")[0]["applied"]
        .as_array()
        .unwrap()
        .contains(&json!("cosign:relayer:on")));
    assert_eq!(view(&env, &u, "get_cosign_policy", json!({})).await?["on"], json!(false));
    let r = fire(&auto, &u, e, env.sell_ops(amt, 1, false), None).await?;
    assert!(filled(&r), "{:?}", r.failures());
    Ok(())
}

// ---------------------------------------------------------------- A-01, X-25, MS6

/// A-01 / UNR-C-01 (Pillow `poc_f2`): a raw FtTransferCall into an Aidols-family pad is refused on a
/// relayer fire (a never-registered account would lose the input) and on a device execute; a raw Q-quoted
/// sell on gaypad too. Red on the parent: it dispatches them.
#[tokio::test]
async fn wp1_a01_raw_curve_transfers_refused() -> anyhow::Result<()> {
    let env = Env::new_with_dexes(
        wasm_var("NT_ACCOUNT_WASM"),
        wasm_var("NT_FACTORY_WASM"),
        vec![
            json!({"id": format!("aidols.{ROOT}"), "kind": {"AidolsCurve": "Near"}}),
            json!({"id": format!("gaypad.{ROOT}"), "kind": {"AidolsCurve": "Jambo"}}),
        ],
    )
    .await?;
    let u = env.user("ra", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let (aid, tok) = (id(&format!("aidols.{ROOT}")), id(&format!("tok.aidols.{ROOT}")));
    let wrap = env.wrap.id().clone();
    let oid = place(&env, &u, &wrap, &tok, NEAR / 10, 1, vec![&aid], None).await?;
    let raw = |amount: u128| {
        json!([{"NearDeposit": {"amount": amount.to_string()}},
            {"FtTransferCall": {"token": wrap, "receiver_id": aid, "amount": amount.to_string(),
            "msg": json!({"token": tok, "min_swap_amount": "1"}).to_string(), "gas": (100 * TGAS).to_string()}}])
    };
    fails_with(&fire(&auto, &u, oid, raw(NEAR / 10), None).await?, "E_RAW_TRANSFER");
    fails_with(&env.exec(&u.device, &u.account, raw(NEAR / 10), "raw1", NEAR).await?, "E_RAW_TRANSFER");
    let gay = id(&format!("gaypad.{ROOT}"));
    let sell = json!([{"FtTransferCall": {"token": format!("jh.gaypad.{ROOT}"), "receiver_id": gay, "amount": "1000",
        "msg": json!({"token": null, "min_swap_amount": "1"}).to_string(), "gas": (100 * TGAS).to_string()}}]);
    fails_with(&env.exec(&u.device, &u.account, sell, "raw2", NEAR).await?, "E_RAW_TRANSFER");
    Ok(())
}

/// X-25 (review M9, S6) and MS6 (MS-T9): a relayer fire registers only on its order's own tokens: a
/// StorageDeposit to the swap's input or to a DEX (the parent allows both) and a Plach asset of another
/// token are `E_STORAGE_TARGET`; past `side_deposits_per_target` (2) a registration to the order's
/// token_out is dropped (`side_deposit_skipped`, no deposit sent) and the fire goes on. Red on the parent.
#[tokio::test]
async fn wp1_x25_ms6_relayer_side_deposits() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("sd", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let (meme, wrap, rhea) = (env.meme.id().clone(), env.wrap.id().clone(), env.rhea.id().clone());
    mint(&meme, &env.root, &u.account, 10u128.pow(24)).await?;
    let amt = 10u128.pow(21);
    let oid = place(&env, &u, &meme, &wrap, amt, NEAR, vec![&rhea], None).await?;
    let with = |pre: Value| {
        let mut v = vec![pre];
        v.extend(env.sell_ops(amt, NEAR, false).as_array().unwrap().clone());
        Value::Array(v)
    };
    let sd = |t: &AccountId| json!({"StorageDeposit": {"token": t, "amount": SD.to_string()}});
    fails_with(&fire(&auto, &u, oid, with(sd(&meme)), None).await?, "E_STORAGE_TARGET");
    fails_with(&fire(&auto, &u, oid, with(sd(&rhea)), None).await?, "E_STORAGE_TARGET");
    let reg = json!({"PlachRegisterAssets": {"dex": env.plach.id(), "asset_ids": ["nep141:junk.near"]}});
    fails_with(&fire(&auto, &u, oid, with(reg), None).await?, "E_STORAGE_TARGET");
    for i in 0..3 {
        let r = fire(&auto, &u, oid, with(sd(&wrap)), None).await?;
        assert!(r.is_success(), "{:?}", r.failures());
        let sent = r
            .receipt_outcomes()
            .iter()
            .filter(|o| o.executor_id == wrap && o.logs.iter().any(|_| true))
            .count();
        let skipped = events(&r, "side_deposit_skipped");
        println!("fire {i}: wrap receipts with logs {sent}, skipped {skipped:?}");
        assert_eq!(skipped.len(), usize::from(i == 2), "fire {i}");
        assert!(!events(&r, "order_reopened").is_empty());
    }
    let st = view(&env, &u, "get_fire_state", json!({"id": oid.to_string()})).await?;
    assert_eq!(st["side"], json!([[wrap, 2]]));
    Ok(())
}

// ---------------------------------------------------------------- O-03

/// O-03 (Q10): a partial fill reduces instead of consuming (red on the parent: the order is gone):
/// - a sell on a raw-swap venue that reports 40% of its input unused (the token's resolve: `used` 60%);
/// - a buy whose wNEAR comes back 40% (wrap.near's resolve);
/// - a Chain order whose leg 1 fills 60% and delivers no Q (held `not_delivered`): the original id keeps
///   the reduced amount and its stored legs scale (min_mid up, max_mid down).
/// Gas: each settle callback's own burn with the reduce (GAS_CALLBACK 10 TGas, loading at 2 MB 2.2).
#[tokio::test]
async fn wp1_o03_partial_fills_reduce() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("rd", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    let plach_acc = env.plach.clone();
    // the mock's code needs more storage than the Plach mock it replaces
    env.root.transfer_near(plach_acc.id(), NearToken::from_near(5)).await?.into_result()?;
    let venue = plach_acc.deploy(&out("mock_venue")).await?.into_result()?;
    ok(venue.call("new").transact().await?)?;
    let plach = venue.id().clone();
    // the venue takes MEME and wNEAR transfers (registered, as a real DEX is)
    mint(&meme, &env.root, &plach, 0).await?;
    ok(env
        .root
        .call(&wrap, "storage_deposit")
        .args_json(json!({"account_id": plach}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    mint(&meme, &env.root, &u.account, 10u128.pow(24)).await?;
    let amt = 10u128.pow(21);
    let plach_msg = |tin: &str, tout: &str, amount: u128, min: u128| {
        json!({"operations": [
            {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AAAAAQ==", "asset_in": format!("nep141:{tin}"),
                "asset_out": format!("nep141:{tout}"), "amount": {"Amount": {"ExactIn": amount.to_string()}}, "constraint": min.to_string()}},
            {"Withdraw": {"asset_id": format!("nep141:{tout}"), "amount": {"Full": {"at_least": min.to_string()}}, "to": null, "rescue_address": null}}]})
        .to_string()
    };
    // C70-83: every remainder here stays above its fire's dust floor (300 TGas x 2e8 = 0.06 N)
    // a sell: 40% unused
    set(&venue, "", None, 0, amt * 4 / 10, 0).await?;
    let s = place(&env, &u, &meme, &wrap, amt, NEAR, vec![&plach], None).await?;
    let ops = json!([{"FtTransferCall": {"token": meme, "receiver_id": plach, "amount": amt.to_string(),
        "msg": plach_msg(meme.as_str(), wrap.as_str(), amt, NEAR), "gas": (150 * TGAS).to_string()}}]);
    let r = fire(&auto, &u, s, ops, None).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let red = events(&r, "order_reduced");
    let min4 = (NEAR * 4 / 10).to_string();
    assert_eq!(
        red,
        vec![
            json!({"order_id": s.to_string(), "used": (amt * 6 / 10).to_string(), "amount_in": (amt * 4 / 10).to_string(), "min_out": min4})
        ],
        "{:?}",
        r.logs()
    );
    fits_callback(own_burn(&r, "order_reduced"), "on_swap_settled with a reduce");
    let o = order(&env, &u, s).await?;
    assert_eq!(
        (o["amount_in"].clone(), o["min_out"].clone(), o["pending"].clone(), o["revision"].clone()),
        (json!((amt * 4 / 10).to_string()), json!(min4), json!(false), json!("1"))
    );
    // a buy: wrap.near's resolve brings 40% back
    set(&venue, "", None, 0, NEAR / 5, 0).await?;
    let bq = NEAR / 2;
    let b = place(&env, &u, &wrap, &meme, bq, 1000, vec![&plach], None).await?;
    let ops = json!([{"StorageDeposit": {"token": meme, "amount": SD.to_string()}}, {"NearDeposit": {"amount": bq.to_string()}},
        {"FtTransferCall": {"token": wrap, "receiver_id": plach, "amount": bq.to_string(),
        "msg": plach_msg(wrap.as_str(), meme.as_str(), bq, 1000), "gas": (150 * TGAS).to_string()}}]);
    let r = fire(&auto, &u, b, ops, None).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(order(&env, &u, b).await?["amount_in"], json!((NEAR / 5).to_string()), "{:?}", r.logs());
    // a Chain: leg 1 fills 60%, delivers no Q
    let (_qa, q) = mock(&env.root, "q").await?;
    mint(q.id(), &env.root, &u.account, 0).await?;
    set(&venue, "", None, 0, amt * 4 / 10, 0).await?;
    let via = json!({"q": q.id(), "leg1_dex": plach, "leg2_dex": env.rhea.id(), "min_mid": "1000", "max_mid": "5000"});
    let c = place(&env, &u, &meme, &wrap, amt, NEAR, vec![&plach, env.rhea.id()], Some(via)).await?;
    let leg2 = json!({"actions": [{"pool_id": 999, "token_in": q.id(), "token_out": wrap, "min_amount_out": NEAR.to_string()}]})
        .to_string();
    let ops = json!([{"StorageDeposit": {"token": q.id(), "amount": SD.to_string()}}, {"Chain": {
        "leg1": {"FtTransferCall": {"token": meme, "receiver_id": plach, "amount": amt.to_string(),
            "msg": plach_msg(meme.as_str(), q.id().as_str(), amt, 1000), "gas": (60 * TGAS).to_string()}},
        "leg2": {"FtTransferCall": {"token": q.id(), "receiver_id": env.rhea.id(), "amount": "0", "msg": leg2, "gas": (60 * TGAS).to_string()}},
        "q": q.id(), "min_mid": "1000", "max_mid": "5000", "min_final": NEAR.to_string()}}]);
    let r = fire(&auto, &u, c, ops, None).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert!(!events(&r, "order_reduced").is_empty(), "{:?}", r.logs());
    fits_callback(own_burn(&r, "order_reduced"), "the Chain's held settle with a reduce");
    let v = view(&env, &u, "get_order_via", json!({"order_id": c.to_string()})).await?;
    assert_eq!((v["min_mid"].clone(), v["max_mid"].clone()), (json!("400"), json!("2000")));
    Ok(())
}

/// C70-57 with C70-83: a relayer's fire of a stored token -> token order (MEME -> Q, the mock venue at the Plach id) whose
/// venue reports 40% of its input unused reduces the order (no dust rule: nothing measures the rest in NEAR), and the
/// rest then fills. Each settle's own burn is printed and held to GAS_CALLBACK (10 TGas with loading at 2 MB and the
/// 2 TGas margin). Red on bd70765ce: the relayer's fire is E_RELAYER_SELL_ONLY.
#[tokio::test]
async fn c70_57_token_to_token_partial_reduces_then_fills() -> anyhow::Result<()> {
    let env = Env::new_with_dexes(wasm_var("NT_ACCOUNT_WASM"), wasm_var("NT_FACTORY_WASM"), vec![]).await?;
    let u = env.user("t2p", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let meme = env.meme.id().clone();
    env.root.transfer_near(env.plach.id(), NearToken::from_near(5)).await?.into_result()?;
    let venue = env.plach.deploy(&out("mock_venue")).await?.into_result()?;
    ok(venue.call("new").transact().await?)?;
    let plach = venue.id().clone();
    let (_qa, q) = mock(&env.root, "q").await?;
    mint(&meme, &env.root, &plach, 0).await?;
    mint(&meme, &env.root, &u.account, 10u128.pow(24)).await?;
    let amt = 10u128.pow(21);
    set(&venue, "", None, 0, amt * 4 / 10, 0).await?;
    let id = place(&env, &u, &meme, q.id(), amt, 1000, vec![&plach], None).await?;
    let ops = |amount: u128, min: u128| {
        json!([{"StorageDeposit": {"token": q.id(), "amount": SD.to_string()}},
            {"FtTransferCall": {"token": meme, "receiver_id": plach, "amount": amount.to_string(),
            "msg": plach_msg(meme.as_str(), q.id().as_str(), amount, min), "gas": (150 * TGAS).to_string()}}])
    };
    let r = fire(&auto, &u, id, ops(amt, 1000), None).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(
        events(&r, "order_reduced"),
        vec![
            json!({"order_id": id.to_string(), "used": (amt * 6 / 10).to_string(), "amount_in": (amt * 4 / 10).to_string(), "min_out": "400"})
        ],
        "{:?}",
        r.logs()
    );
    assert_eq!(events(&r, "execute")[0]["fee"], "0", "no NEAR leg, no fee");
    fits_callback(own_burn(&r, "order_reduced"), "GAS C70-57 on_swap_settled, a token -> token reduce");
    let o = order(&env, &u, id).await?;
    assert_eq!(
        (o["amount_in"].clone(), o["min_out"].clone(), o["pending"].clone(), o["revision"].clone()),
        (json!((amt * 4 / 10).to_string()), json!("400"), json!(false), json!("1"))
    );
    set(&venue, "", None, 0, 0, 0).await?;
    let r = fire(&auto, &u, id, ops(amt * 4 / 10, 400), None).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(events(&r, "order_filled").len(), 1, "{:?}", r.logs());
    assert!(events(&r, "order_filled")[0].get("dust").is_none());
    fits_callback(own_burn(&r, "order_filled"), "GAS C70-57 on_swap_settled, a token -> token fill");
    assert_eq!(order(&env, &u, id).await?, Value::Null);
    Ok(())
}

// ---------------------------------------------------------------- C70-83, the dust floor (with C70-27)

/// TA lib.rs GAS_PRICE_BOUND: the price the day cap charges a fire's prepaid gas at.
const GAS_PRICE_BOUND: u128 = 200_000_000;

/// A fire whose remainder is a few yocto (always under the floor): the order completes and its `dust` is the
/// floor of this ops shape, which the rows then sit either side of. The floor is the gas the fire needs (run's
/// budget for its ops + execute's overhead), strictly under the `prepaid` TGas the fire attached: more prepaid gas
/// never raises it (red at a5adbf604, where it was the prepaid gas).
async fn probe(
    env: &Env,
    u: &User,
    what: &str,
    oid: u64,
    r: &ExecutionFinalResult,
    prepaid: u64,
) -> anyhow::Result<u128> {
    assert!(r.is_success(), "{what} probe: {:?}", r.failures());
    assert_eq!(order(env, u, oid).await?, Value::Null, "{what} probe: completed; {:?}", r.logs());
    let f = events(r, "order_filled");
    let floor: u128 = f[0]["dust"].as_str().unwrap_or_default().parse()?;
    let tgas = floor as f64 / GAS_PRICE_BOUND as f64 / 1e12;
    println!("{what}: floor {floor} yocto = {tgas:.0} TGas needed x 2e8");
    assert!(
        floor > 0 && floor < u128::from(prepaid * TGAS) * GAS_PRICE_BOUND,
        "{what}: the needed gas, not the prepaid"
    );
    Ok(floor)
}

/// The Plach `SwapSimple` + `Withdraw` message the mock venue (at the Plach id) is sent.
fn plach_msg(tin: &str, tout: &str, amount: u128, min: u128) -> String {
    json!({"operations": [
        {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AAAAAQ==", "asset_in": format!("nep141:{tin}"),
            "asset_out": format!("nep141:{tout}"), "amount": {"Amount": {"ExactIn": amount.to_string()}}, "constraint": min.to_string()}},
        {"Withdraw": {"asset_id": format!("nep141:{tout}"), "amount": {"Full": {"at_least": min.to_string()}}, "to": null, "rescue_address": null}}]})
    .to_string()
}

/// A venue `kind`'s swap message (Rhea classic, DCL or Plach shape) of `amount` `tin` for at least `min` `tout`.
fn venue_msg(kind: &str, tin: &AccountId, tout: &AccountId, amount: u128, min: u128) -> String {
    match kind {
        "rhea" => json!({"actions": [{"pool_id": 0, "token_in": tin, "token_out": tout, "amount_in": amount.to_string(),
            "min_amount_out": min.to_string()}]})
        .to_string(),
        "dcl" => json!({"Swap": {"pool_ids": [format!("{tin}|{tout}|2000")], "output_token": tout,
            "min_output_amount": min.to_string(), "skip_unwrap_near": true}})
        .to_string(),
        _ => plach_msg(tin.as_str(), tout.as_str(), amount, min),
    }
}

/// One C70-83 row: `dust` = the order completed (gone, one `order_filled` whose `dust` is the floor and whose
/// `amount_in` / `min_out` are the remainder's, no `order_reduced`); else it was reduced to `left` / `left_min`.
/// Prints the settle's own burn and the fire's total burn.
#[allow(clippy::too_many_arguments)]
async fn dust_row(
    env: &Env,
    u: &User,
    what: &str,
    oid: u64,
    r: &ExecutionFinalResult,
    dust: bool,
    floor: u128,
    left: u128,
    left_min: u128,
) -> anyhow::Result<()> {
    assert!(r.is_success(), "{what}: {:?}", r.failures());
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    if dust {
        assert_eq!(order(env, u, oid).await?, Value::Null, "{what}: completed; {:?}", r.logs());
        let f = events(r, "order_filled");
        assert_eq!(f.len(), 1, "{what}: {:?}", r.logs());
        assert_eq!(
            (f[0]["dust"].clone(), f[0]["amount_in"].clone(), f[0]["min_out"].clone()),
            (json!(floor.to_string()), json!(left.to_string()), json!(left_min.to_string())),
            "{what}"
        );
        assert!(events(r, "order_reduced").is_empty(), "{what}");
        assert_eq!(
            view(env, u, "get_order_via", json!({"order_id": oid.to_string()})).await?,
            Value::Null,
            "{what}"
        );
        let own = own_burn(r, "order_filled");
        println!("{what}: completed by the dust rule; settle own burn {own:.2} TGas; fire total {burnt:.2} TGas burnt");
        fits_callback(own, what);
    } else {
        let o = order(env, u, oid).await?;
        assert_eq!(
            (o["amount_in"].clone(), o["min_out"].clone(), o["pending"].clone()),
            (json!(left.to_string()), json!(left_min.to_string()), json!(false)),
            "{what}: {:?}",
            r.logs()
        );
        assert_eq!(events(r, "order_reduced").len(), 1, "{what}");
        assert!(events(r, "order_filled").is_empty(), "{what}");
        println!("{what}: reduced; fire total {burnt:.2} TGas burnt");
    }
    Ok(())
}

/// C70-83 with C70-27 (red on 1cab637f3: each dust row's order stays with its remainder, `order_reduced`): a
/// partial fill whose remainder can no longer pay its own fire completes the order (`order_filled` with
/// `dust` = the floor); just at the floor it stays, reduced. The floor is the gas the fire needs (each shape's,
/// learned by `probe`) x GAS_PRICE_BOUND; a buy measures the wNEAR left, a sell to wNEAR its reduced min_out.
/// Venues that report part of their input unused (`mocks/mock-venue` at each kind's id: a staged partial):
/// - plain: Rhea classic, DCL, Plach (a sell and a buy each, both sides of the floor), a Shards buy (wrap.near's
///   resolve), a Nearrr curve sell (the token's resolve, `Settle::Token`);
/// - Chain: a sell and a buy whose leg 1 fills part and delivers no Q (held, then reduced or completed; a
///   completed order's stored legs go with it);
/// - prepaid: the same Rhea classic partial sell (a 0.08 N remainder, under 1,000 TGas x 2e8 = 0.2 N) fired at
///   300 and at 1,000 TGas stays reduced both times (red at a5adbf604: the 1,000 TGas fire removed it).
#[tokio::test]
async fn c70_83_dust_floor_per_venue() -> anyhow::Result<()> {
    let env = Env::new_with_dexes(
        wasm_var("NT_ACCOUNT_WASM"),
        wasm_var("NT_FACTORY_WASM"),
        vec![
            json!({"id": format!("rc.{ROOT}"), "kind": "RheaClassic"}),
            json!({"id": format!("dm.{ROOT}"), "kind": "RheaDcl"}),
            json!({"id": format!("shf.{ROOT}"), "kind": "ShardsToken"}),
            json!({"id": format!("nearrr.{ROOT}"), "kind": {"FactoryCurve": "Nearrr"}}),
        ],
    )
    .await?;
    let u = env.user("dust", 20 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let (meme, wrap) = (env.meme.id().clone(), env.wrap.id().clone());
    let (_rca, rc) = mock(&env.root, "rc").await?;
    let (_dma, dm) = mock(&env.root, "dm").await?;
    env.root.transfer_near(env.plach.id(), NearToken::from_near(5)).await?.into_result()?;
    let pl = env.plach.deploy(&out("mock_venue")).await?.into_result()?;
    ok(pl.call("new").transact().await?)?;
    let shf = sub(&env.root, "shf", 10 * NEAR).await?;
    let (_ska, sk) = mock(&shf, "tk").await?;
    let (pad_acc, pad) = mock(&env.root, "nearrr").await?;
    let (_nta, ntok) = mock(&pad_acc, "tok").await?;
    let (_qa, q) = mock(&env.root, "q").await?;
    // every venue takes MEME, wNEAR and Q transfers (registered, as a real DEX is)
    for v in [rc.id(), dm.id(), pl.id(), sk.id(), pad.id()] {
        mint(&meme, &env.root, v, 0).await?;
        mint(q.id(), &env.root, v, 0).await?;
        ok(env
            .root
            .call(&wrap, "storage_deposit")
            .args_json(json!({"account_id": v}))
            .deposit(NearToken::from_millinear(125))
            .transact()
            .await?)?;
    }
    mint(ntok.id(), &env.root, pad.id(), 0).await?;
    mint(&meme, &env.root, &u.account, 10u128.pow(24)).await?;
    mint(ntok.id(), &env.root, &u.account, 10u128.pow(24)).await?;
    mint(q.id(), &env.root, &u.account, 0).await?;
    let (amt, bq) = (10u128.pow(21), NEAR / 5);
    let sd = |t: &AccountId| json!({"StorageDeposit": {"token": t, "amount": SD.to_string()}});
    let nd = || json!({"NearDeposit": {"amount": bq.to_string()}});
    let ftc = |token: &AccountId, to: &AccountId, amount: u128, msg: String, tgas: u64| {
        json!({"FtTransferCall": {"token": token, "receiver_id": to, "amount": amount.to_string(), "msg": msg,
            "gas": (tgas * TGAS).to_string()}})
    };
    // more prepaid gas never moves the floor: one Rhea classic partial sell (half used, min_out 0.16 N) leaves a
    // 0.08 N remainder, above the gas it needs (~185 TGas x 2e8 = 0.037 N) and under 1,000 TGas x 2e8 = 0.2 N: at
    // 300 and at 1,000 TGas prepaid it stays, reduced (red at a5adbf604: the 1,000 TGas fire removed it as dust).
    // The attacker attaches the protocol's 1,000 TGas: a plain key's 1 N allowance (the default
    // max_automation_allowance) can't pay that at the gas price (NotEnoughAllowance), a gas key or a raised limit
    // can, so the relayer key's allowance is lifted here (a state patch, the key and its nonce unchanged)
    let pk = auto.secret_key().public_key();
    let mut k = env.worker.view_access_key(&u.account, &pk).await?;
    if let near_workspaces::types::AccessKeyPermission::FunctionCall(p) = &mut k.permission {
        p.allowance = None;
    }
    env.worker.patch(&u.account).access_key(pk, k).transact().await?;
    for tgas in [300, 1000] {
        let min = 16 * 10u128.pow(22);
        set(&rc, "", None, 0, amt / 2, 0).await?;
        let o = place(&env, &u, &meme, &wrap, amt, min, vec![rc.id()], None).await?;
        let ops = json!([ftc(&meme, rc.id(), amt, venue_msg("rhea", &meme, &wrap, amt, min), 150)]);
        let r = fire_at(&auto, &u, o, ops, None, tgas).await?;
        let what = format!("Rhea classic sell at {tgas} TGas prepaid");
        dust_row(&env, &u, &what, o, &r, false, 0, amt / 2, min / 2).await?;
    }
    // plain fires on the raw-swap kinds: a sell (half used) at min_out 2(floor - 1) | 2 floor, a buy whose
    // wNEAR comes back floor - 1 | floor; each shape's floor from a probe (min_out 2 | 1 yocto back)
    for (name, v, kind) in [("Rhea classic", &rc, "rhea"), ("DCL", &dm, "dcl"), ("Plach", &pl, "plach")] {
        let sell = |min: u128| json!([ftc(&meme, v.id(), amt, venue_msg(kind, &meme, &wrap, amt, min), 150)]);
        set(v, "", None, 0, amt / 2, 0).await?;
        let o = place(&env, &u, &meme, &wrap, amt, 2, vec![v.id()], None).await?;
        let floor =
            probe(&env, &u, &format!("{name} sell"), o, &fire(&auto, &u, o, sell(2), None).await?, 300)
                .await?;
        for (dust, min) in [(true, 2 * (floor - 1)), (false, 2 * floor)] {
            let o = place(&env, &u, &meme, &wrap, amt, min, vec![v.id()], None).await?;
            let r = fire(&auto, &u, o, sell(min), None).await?;
            dust_row(&env, &u, &format!("{name} sell, dust {dust}"), o, &r, dust, floor, amt / 2, min / 2)
                .await?;
        }
        let buy =
            || json!([sd(&meme), nd(), ftc(&wrap, v.id(), bq, venue_msg(kind, &wrap, &meme, bq, 1), 150)]);
        set(v, "", None, 0, 1, 0).await?;
        let o = place(&env, &u, &wrap, &meme, bq, 1, vec![v.id()], None).await?;
        let floor =
            probe(&env, &u, &format!("{name} buy"), o, &fire(&auto, &u, o, buy(), None).await?, 300).await?;
        for (dust, left) in [(true, floor - 1), (false, floor)] {
            set(v, "", None, 0, left, 0).await?;
            let o = place(&env, &u, &wrap, &meme, bq, 1, vec![v.id()], None).await?;
            let r = fire(&auto, &u, o, buy(), None).await?;
            // min_out 1 scales to ceil(1 x left / bq) = 1
            dust_row(&env, &u, &format!("{name} buy, dust {dust}"), o, &r, dust, floor, left, 1).await?;
        }
    }
    // a Shards buy (wrap.near's resolve), and a Nearrr curve sell (the token's resolve)
    let shards = || {
        json!([sd(sk.id()), nd(),
        {"ShardsBuy": {"token": sk.id(), "amount": bq.to_string(), "min_out": "1", "gas": (100 * TGAS).to_string()}}])
    };
    set(&sk, "", None, 0, 1, 0).await?;
    let o = place(&env, &u, &wrap, sk.id(), bq, 1, vec![sk.id()], None).await?;
    let floor = probe(&env, &u, "Shards buy", o, &fire(&auto, &u, o, shards(), None).await?, 300).await?;
    for (dust, left) in [(true, floor - 1), (false, floor)] {
        set(&sk, "", None, 0, left, 0).await?;
        let o = place(&env, &u, &wrap, sk.id(), bq, 1, vec![sk.id()], None).await?;
        let r = fire(&auto, &u, o, shards(), None).await?;
        dust_row(&env, &u, &format!("Shards buy, dust {dust}"), o, &r, dust, floor, left, 1).await?;
    }
    let curve = |min: u128| {
        json!([{"CurveSell": {"venue": pad.id(), "market": ntok.id(), "amount": amt.to_string(),
            "min_out": min.to_string(), "gas": (100 * TGAS).to_string()}}])
    };
    set(&pad, "", None, 0, amt / 2, 0).await?;
    let o = place(&env, &u, ntok.id(), &wrap, amt, 2, vec![pad.id()], None).await?;
    let floor =
        probe(&env, &u, "Nearrr curve sell", o, &fire(&auto, &u, o, curve(2), None).await?, 300).await?;
    for (dust, min) in [(true, 2 * (floor - 1)), (false, 2 * floor)] {
        let o = place(&env, &u, ntok.id(), &wrap, amt, min, vec![pad.id()], None).await?;
        let r = fire(&auto, &u, o, curve(min), None).await?;
        dust_row(&env, &u, &format!("Nearrr curve sell, dust {dust}"), o, &r, dust, floor, amt / 2, min / 2)
            .await?;
    }
    // Chain sells (MEME -> Q on Plach -> wNEAR on Rhea): leg 1 uses 60%, no Q arrives; min_out 2 floor leaves
    // 0.8 floor (dust), 3 floor leaves 1.2 floor (reduced)
    let via = |l1: &AccountId| json!({"q": q.id(), "leg1_dex": l1, "leg2_dex": env.rhea.id(), "min_mid": "1000", "max_mid": "5000"});
    let leg2_msg = |out: &AccountId, min: u128| {
        json!({"actions": [{"pool_id": 999, "token_in": q.id(), "token_out": out, "min_amount_out": min.to_string()}]})
            .to_string()
    };
    let chain_sell = |min: u128| {
        json!([sd(q.id()), {"Chain": {
            "leg1": ftc(&meme, pl.id(), amt, plach_msg(meme.as_str(), q.id().as_str(), amt, 1000), 60),
            "leg2": ftc(q.id(), env.rhea.id(), 0, leg2_msg(&wrap, min), 60),
            "q": q.id(), "min_mid": "1000", "max_mid": "5000", "min_final": min.to_string()}}])
    };
    set(&pl, "", None, 0, amt * 4 / 10, 0).await?;
    let o = place(&env, &u, &meme, &wrap, amt, 2, vec![pl.id(), env.rhea.id()], Some(via(pl.id()))).await?;
    let floor =
        probe(&env, &u, "Chain sell", o, &fire(&auto, &u, o, chain_sell(2), None).await?, 300).await?;
    for (dust, min) in [(true, 2 * floor), (false, 3 * floor)] {
        let o =
            place(&env, &u, &meme, &wrap, amt, min, vec![pl.id(), env.rhea.id()], Some(via(pl.id()))).await?;
        let r = fire(&auto, &u, o, chain_sell(min), None).await?;
        let left_min = (min * 4).div_ceil(10);
        dust_row(&env, &u, &format!("Chain sell, dust {dust}"), o, &r, dust, floor, amt * 4 / 10, left_min)
            .await?;
    }
    // a Chain buy (wNEAR -> Q on Plach -> MEME on Rhea): leg 1's wNEAR comes back but floor - 1 | floor, no Q
    let chain_buy = || {
        json!([nd(), sd(q.id()), sd(&meme), {"Chain": {
            "leg1": ftc(&wrap, pl.id(), bq, plach_msg(wrap.as_str(), q.id().as_str(), bq, 1000), 60),
            "leg2": ftc(q.id(), env.rhea.id(), 0, leg2_msg(&meme, 1), 60),
            "q": q.id(), "min_mid": "1000", "max_mid": "5000", "min_final": "1"}}])
    };
    // its run (276: the wrap, two deposits, the Chain 60/60 + CHAIN_OVERHEAD_TGAS, the callback) + GAS_OVERHEAD 28 is
    // past 300: fired at the executor's attach (`ceiling::fire_tgas`, the need + 10)
    let chain_tgas = ceiling::fire_tgas(&chain_buy(), false);
    set(&pl, "", None, 0, 1, 0).await?;
    let o = place(&env, &u, &wrap, &meme, bq, 1, vec![pl.id(), env.rhea.id()], Some(via(pl.id()))).await?;
    let r = fire_at(&auto, &u, o, chain_buy(), None, chain_tgas).await?;
    let floor = probe(&env, &u, "Chain buy", o, &r, chain_tgas).await?;
    for (dust, left) in [(true, floor - 1), (false, floor)] {
        set(&pl, "", None, 0, left, 0).await?;
        let o =
            place(&env, &u, &wrap, &meme, bq, 1, vec![pl.id(), env.rhea.id()], Some(via(pl.id()))).await?;
        let r = fire_at(&auto, &u, o, chain_buy(), None, chain_tgas).await?;
        dust_row(&env, &u, &format!("Chain buy, dust {dust}"), o, &r, dust, floor, left, 1).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------- A-06, MS-T3, MS7, X-19, X-18

/// The factory env with mock venues allowlisted: a Nearrr pad (`nearrr.test.near`, its token
/// `tok.nearrr.test.near`), a Kelytra exchange (`kel.test.near`), a token-held curve
/// (`nearfun.test.near`, the token `tok.nearfun.test.near` is the venue) and meme.cooking (`memec.test.near`).
async fn venue_env() -> anyhow::Result<Env> {
    Env::new_with_dexes(
        wasm_var("NT_ACCOUNT_WASM"),
        wasm_var("NT_FACTORY_WASM"),
        vec![
            json!({"id": format!("nearrr.{ROOT}"), "kind": {"FactoryCurve": "Nearrr"}}),
            json!({"id": format!("kel.{ROOT}"), "kind": "Kelytra"}),
            json!({"id": format!("nearfun.{ROOT}"), "kind": {"TokenCurve": "NearFun"}}),
            json!({"id": format!("memec.{ROOT}"), "kind": {"FactoryCurve": "MemeCooking"}}),
        ],
    )
    .await
}

fn curve_buy(venue: &AccountId, market: Option<&str>, amount: u128, min_out: u128, gas: u64) -> Value {
    json!([{"CurveBuy": {"venue": venue, "market": market, "amount": amount.to_string(),
        "min_out": min_out.to_string(), "gas": (gas * TGAS).to_string()}}])
}

/// A-06 / UNR-C-05 (§5.14, MS-T2, MS-T5): a Nearrr buy's fate comes from the output token alone, under its
/// lock: dust under the threshold (89% of min_out) is a no-fill (`nearrr_refunded{received, threshold}`,
/// reopened, no fee; red on the parent: a fill with the fee); at the threshold a fill with the full fee;
/// tokens a transfer-call brings stay (`ft_on_transfer`) and count; an unreadable after-balance consumes
/// with no fee (`nearrr_unproven`; red on the parent: a fill with the fee).
#[tokio::test]
async fn wp1_a06_nearrr_output_token_proof() -> anyhow::Result<()> {
    let env = venue_env().await?;
    let u = env.user("nr", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let (pad_acc, pad) = mock(&env.root, "nearrr").await?;
    let (_t, tok) = mock(&pad_acc, "tok").await?;
    mint(tok.id(), &env.root, pad.id(), 10u128.pow(30)).await?;
    mint(tok.id(), &env.root, &u.account, 0).await?;
    let wrap = env.wrap.id().clone();
    let (amt, min) = (NEAR / 10, 1_000_000u128);
    let buy = || curve_buy(pad.id(), Some(tok.id().as_str()), amt, min, NEARRR_BUY_TGAS_170);
    let bal = |who: &AccountId| {
        let t = tok.id().clone();
        let w = env.worker.clone();
        let who = who.clone();
        async move {
            let v: String =
                w.view(&t, "ft_balance_of").args_json(json!({"account_id": who})).await?.json()?;
            anyhow::Ok(v.parse::<u128>()?)
        }
    };
    // dust, NEAR back
    set(&pad, "transfer", Some(tok.id()), min / 2, 0, amt).await?;
    let o = place(&env, &u, &wrap, tok.id(), amt, min, vec![pad.id()], None).await?;
    let r = fire(&u.device, &u, o, buy(), None).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(
        events(&r, "nearrr_refunded"),
        vec![
            json!({"client_order_id": format!("order:{o}"), "received": (min / 2).to_string(), "threshold": "890000"})
        ]
    );
    assert!(
        !events(&r, "order_reopened").is_empty() && events(&r, "settled")[0]["fee"] == "0",
        "{:?}",
        r.logs()
    );
    assert_eq!(bal(&u.account).await?, min / 2, "the dust is the user's");
    // the threshold: a fill, the full fee
    set(&pad, "transfer", Some(tok.id()), min * 89 / 100, 0, 0).await?;
    let r = fire(&u.device, &u, o, buy(), None).await?;
    assert!(!events(&r, "order_filled").is_empty(), "{:?}", r.logs());
    assert_eq!(events(&r, "settled")[0]["fee"], json!((amt / 100).to_string()));
    fits_callback(own_burn(&r, "settled"), "on_nearrr_settled (a fill)");
    // a transfer-call of the output during the window: kept, counted (MS-T2)
    let o2 = place(&env, &u, &wrap, tok.id(), amt, min, vec![pad.id()], None).await?;
    set(&pad, "call", Some(tok.id()), min, 0, amt).await?;
    let before = bal(&u.account).await?;
    let r = fire(&u.device, &u, o2, buy(), None).await?;
    assert!(!events(&r, "order_filled").is_empty(), "{:?}", r.logs());
    assert_eq!(bal(&u.account).await? - before, min, "the transfer-call's tokens stay");
    // an unreadable after-balance (MS-T5): consumed, no fee
    let o3 = place(&env, &u, &wrap, tok.id(), amt, min, vec![pad.id()], None).await?;
    set(&pad, "break", Some(tok.id()), 0, 0, 0).await?;
    let r = fire(&u.device, &u, o3, buy(), None).await?;
    assert_eq!(
        events(&r, "nearrr_unproven"),
        vec![json!({"client_order_id": format!("order:{o3}"), "reason": "unreadable", "received": null})],
        "{:?}",
        r.logs()
    );
    assert_eq!(events(&r, "settled")[0]["fee"], json!("0"));
    assert_eq!(order(&env, &u, o3).await?, Value::Null, "consumed");
    ok(tok.call("set_broken").args_json(json!({"broken": false})).transact().await?)?;
    Ok(())
}

/// MS-T3 and §5.14 design 10 (MS6's lever twin): a Nearrr pad that keeps the NEAR: each relayer fire
/// reopens with the spend back and counts an unproven reopen; with `max_unproven_reopens` at 3 (an emergency
/// restriction, instant) the 4th relayer fire is `E_ORDER_UNPROVEN` until a device fire resets it.
#[tokio::test]
async fn wp1_ms_t3_unproven_reopens_lever() -> anyhow::Result<()> {
    let env = venue_env().await?;
    let u = env.user("lv", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    // the factory paid the allocation at create (Env sets mainnet's kind, platform and not lazy: review M2)
    let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    assert_eq!(st["allocated"], true, "allocated at create");
    let restrict = json!([{"at": "1", "limits": {"name": "max_unproven_reopens", "value": "3"}}]);
    publish(&env, &read(1, json!({}), restrict)).await?;
    let stranger = sub(&env.root, "lvs", 10 * NEAR).await?;
    ok(sync_paid(&stranger, &u.account).await?)?;
    let (pad_acc, pad) = mock(&env.root, "nearrr").await?;
    let (_t, tok) = mock(&pad_acc, "tok").await?;
    mint(tok.id(), &env.root, &u.account, 0).await?;
    set(&pad, "keep", None, 0, 0, 0).await?;
    let wrap = env.wrap.id().clone();
    let (amt, min) = (NEAR / 100, 1_000u128);
    let o = place(&env, &u, &wrap, tok.id(), amt, min, vec![pad.id()], None).await?;
    let mut buy = curve_buy(pad.id(), Some(tok.id().as_str()), amt, min, NEARRR_BUY_TGAS_170);
    // C70-85: a relayer fire registers its output (0: already registered)
    buy.as_array_mut().unwrap().insert(0, json!({"StorageDeposit": {"token": tok.id(), "amount": "0"}}));
    // past 300 on 1.7.0 (10 + 5 + 235 + 5 + 22 + 5 + 19 = 301): the executor's executeOrderGas
    let tg = ceiling::fire_tgas(&buy, false);
    for i in 1..=3 {
        let r = fire_at(&auto, &u, o, buy.clone(), None, tg).await?;
        assert_eq!(
            events(&r, "order_unproven_reopen"),
            vec![json!({"order_id": o.to_string(), "count": i})],
            "{:?}",
            r.logs()
        );
    }
    fails_with(&fire_at(&auto, &u, o, buy.clone(), None, tg).await?, "E_ORDER_UNPROVEN");
    // (the mock token has no `tax_state` view: that side receipt fails, read as untaxed, as 1.6.0 reads it)
    let r = fire_at(&u.device, &u, o, buy.clone(), None, tg).await?;
    assert!(r.is_success() && !events(&r, "order_reopened").is_empty(), "{:?}", r.logs());
    assert_eq!(view(&env, &u, "get_fire_state", json!({"id": o.to_string()})).await?["unproven"], json!(0));
    let r = fire_at(&auto, &u, o, buy, None, tg).await?;
    assert!(r.is_success() && !events(&r, "order_unproven_reopen").is_empty(), "{:?}", r.logs());
    Ok(())
}

/// MS7 (MS-T10): a Kelytra refund the exchange didn't deliver (`withdraw` false) consumes the order with no
/// fee (`kelytra_held{refund_undelivered}` names the CurveClaim); red on the parent (it reopens).
#[tokio::test]
async fn wp1_ms7_kelytra_refund_undelivered_consumes() -> anyhow::Result<()> {
    let env = venue_env().await?;
    let u = env.user("kl", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let (ex_acc, ex) = mock(&env.root, "kel").await?;
    let (_t, _launch) = mock(&ex_acc, "t0").await?;
    set(&ex, "", None, 0, 0, 0).await?;
    let wrap = env.wrap.id().clone();
    // the exchange takes wNEAR deposits (registered on wrap.near, as the real one is)
    ok(env
        .root
        .call(&wrap, "storage_deposit")
        .args_json(json!({"account_id": ex.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    let launch = id(&format!("t0.kel.{ROOT}"));
    let o = place(&env, &u, &wrap, &launch, NEAR / 10, 5, vec![ex.id()], None).await?;
    // a plain buy declares its floor, packages/trade pads.ts KELYTRA_PLAIN_GAS 1.7.0 191 (W33; 183 at W12)
    let r = fire(&u.device, &u, o, curve_buy(ex.id(), Some("0"), NEAR / 10, 5, 191), None).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    let held = events(&r, "kelytra_held");
    assert_eq!(
        held.first().map(|h| h["reason"].clone()),
        Some(json!("refund_undelivered")),
        "{:?}",
        r.logs()
    );
    assert!(
        !events(&r, "order_filled").is_empty() && events(&r, "order_reopened").is_empty(),
        "{:?}",
        r.logs()
    );
    assert_eq!(events(&r, "settled").last().unwrap()["fee"], "0");
    assert_eq!(order(&env, &u, o).await?, Value::Null);
    Ok(())
}

/// X-19 (MS-T6, §5.14 design 3): a measured NEAR-paid buy (`near_in`) that keeps all the NEAR, fired by a
/// plain relayer key at 300 TGas: its unused gas comes back to the account at the purchase price (1e9) before
/// the settle, and the allowance per key kind keeps it from reading as a pad refund: the full fee (red on the
/// parent, whose 2e8 allowance under-charges).
#[tokio::test]
async fn wp1_x19_plain_key_refunds_are_not_a_pad_refund() -> anyhow::Result<()> {
    let env = venue_env().await?;
    let u = env.user("x19", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let auto = relayer(&env, &u).await?;
    let (fac, _) = mock(&env.root, "nearfun").await?;
    let (_t, tok) = mock(&fac, "tok").await?;
    mint(tok.id(), &env.root, tok.id(), 10u128.pow(30)).await?;
    mint(tok.id(), &env.root, &u.account, 0).await?;
    set(&tok, "transfer", Some(tok.id()), 5_000, 0, 0).await?;
    let wrap = env.wrap.id().clone();
    let amt = NEAR / 2;
    let o = place(&env, &u, &wrap, tok.id(), amt, 1_000, vec![tok.id()], None).await?;
    let mut buy = curve_buy(tok.id(), None, amt, 1_000, 100);
    // C70-85: a relayer fire registers its output (0: already registered)
    buy.as_array_mut().unwrap().insert(0, json!({"StorageDeposit": {"token": tok.id(), "amount": "0"}}));
    let r = fire(&auto, &u, o, buy, None).await?;
    assert!(r.is_success() && !events(&r, "order_filled").is_empty(), "{:?}", r.logs());
    let fee = events(&r, "settled")[0]["fee"].as_str().unwrap().parse::<u128>()?;
    println!("near_in fill on a plain key: fee {fee} of {}", amt / 100);
    assert_eq!(fee, amt / 100, "the full fee");
    Ok(())
}

/// X-18 (Q17): a meme.cooking presale deposit carries no fee (red on the parent: 1%).
#[tokio::test]
async fn wp1_x18_presale_deposit_no_fee() -> anyhow::Result<()> {
    let env = venue_env().await?;
    let u = env.user("pd", 10 * NEAR, (5 * NEAR, 50 * NEAR)).await?;
    let (_m, mc) = mock(&env.root, "memec").await?;
    set(&mc, "", None, 0, 0, 0).await?;
    let ops = json!([{"NearDeposit": {"amount": (NEAR / 10).to_string()}},
        {"CurveBuy": {"venue": mc.id(), "market": "42", "amount": (NEAR / 10).to_string(), "min_out": "1", "gas": (60 * TGAS).to_string()}}]);
    let r = env.exec(&u.device, &u.account, ops, "pd1", NEAR).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(events(&r, "settled")[0]["fee"], json!("0"), "{:?}", r.logs());
    assert_eq!(events(&r, "execute")[0]["fee"], json!("0"));
    Ok(())
}

/// A-06 design 2 (§5.4): every NEP-141 inflow is permanent: a stranger's transfer-call to the account keeps
/// its tokens (red on the parent: no `ft_on_transfer`, they bounce back); the method writes no state.
#[tokio::test]
async fn wp1_ft_on_transfer_keeps_tokens() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("ft", 5 * NEAR, (NEAR, 2 * NEAR)).await?;
    let meme = env.meme.id().clone();
    mint(&meme, &env.root, env.root.id(), 1_000).await?;
    mint(&meme, &env.root, &u.account, 0).await?;
    let before = env.worker.view_account(&u.account).await?.storage_usage;
    ok(env
        .root
        .call(&meme, "ft_transfer_call")
        .args_json(json!({"receiver_id": u.account, "amount": "700", "msg": "anything"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?)?;
    assert_eq!(env.ft_balance(&meme, &u.account).await?, 700);
    assert_eq!(env.worker.view_account(&u.account).await?.storage_usage, before, "no state written");
    Ok(())
}

/// X-10 (RA7-6): the factory's create with a weekly relayer allowance logs `relayer_allowance_set` from `init`.
#[tokio::test]
async fn wp1_x10_init_logs_the_allowance() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let owner = sub(&env.root, "x10", 30 * NEAR).await?;
    let device = SecretKey::from_random(KeyType::ED25519);
    let auto = SecretKey::from_random(KeyType::ED25519);
    let r = owner
        .call(env.factory.id(), "create_account")
        .args_json(json!({"device_public_key": device.public_key(), "caps": caps_json((NEAR, 2 * NEAR)),
            "automation": {"public_key": auto.public_key(), "allowance": NEAR.to_string(), "weekly_yocto": (3 * NEAR).to_string()}}))
        .deposit(NearToken::from_near(5))
        .gas(CREATE_GAS)
        .transact()
        .await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(
        events(&r, "relayer_allowance_set"),
        vec![json!({"old_weekly_yocto": null, "new_weekly_yocto": (3 * NEAR).to_string()})]
    );
    Ok(())
}
