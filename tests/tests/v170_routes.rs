//! TA 1.7.0 WP2, routes (docs/contracts/ta-final-plan.md §2.1 A-02, A-03, A-10, §5.3 `IntentsPull`
//! m14, §5.5 FR18; contracts/audit-evidence/v170/wp2/0-checklist-map.txt) in the sandbox with the
//! REAL intents.near and wrap.near: the protocol's 100-log receipt limit, gas charges, callbacks
//! and receipt order. Red on the parent: NT_ACCOUNT_WASM = the parent's wasm (or the published
//! 1.6.0 fixture, `trading_account_v1_6_0`).
//!
//! Time: a route's deadlines are stored in its record, so "74 h after funding" is the record's
//! deadlines moved 74 h back (a state patch of those 16 bytes only); the block clock is the
//! sandbox's own.
use anyhow::Result;
use ed25519_dalek::{Signer, SigningKey};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId};
use serde_json::{json, Map, Value};

const H: u64 = 3_600_000_000_000;
const DAY: u64 = 24 * H;
/// `routes_expired` closes at most `sweep_batch` (default 32) per call.
const BATCH: u64 = 32;

fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn iso(ns: u64) -> String {
    let s = ns / 1_000_000_000;
    let (y, m, d) = civil((s / 86_400) as i64);
    let r = s % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", r / 3600, r / 60 % 60, r % 60)
}

fn stable(m: &Map<String, Value>) -> String {
    let mut ks: Vec<&String> = m.keys().collect();
    ks.sort();
    let body: Vec<String> = ks
        .iter()
        .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), serde_json::to_string(&m[*k]).unwrap()))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn key() -> SigningKey {
    SigningKey::from_bytes(&[11u8; 32])
}

fn pk_str(sk: &SigningKey) -> String {
    format!("ed25519:{}", bs58::encode(sk.verifying_key().to_bytes()).into_string())
}

fn sign(sk: &SigningKey, s: &str) -> String {
    use sha2::Digest;
    let msg = bs58::encode(sha2::Sha256::digest(s.as_bytes())).into_string();
    format!("ed25519:{}", bs58::encode(sk.sign(msg.as_bytes()).to_bytes()).into_string())
}

fn events(r: &ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

/// The account's own receipts' gas (TGas), in order.
fn ta_gas(r: &ExecutionFinalResult, ta: &AccountId) -> Vec<f64> {
    r.outcomes().iter().filter(|o| &o.executor_id == ta).map(|o| o.gas_burnt.as_gas() as f64 / 1e12).collect()
}

async fn account_env() -> Result<Env> {
    let wasm = std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"));
    Env::new_with(wasm, None).await
}

async fn install_intents(env: &Env) -> Result<AccountId> {
    let c = install_mainnet(&env.worker, "intents.near").await?;
    ok(c.call("new")
        .args_json(json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()}, "roles": {}}}))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": c.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    Ok(c.id().clone())
}

async fn mt_balance(env: &Env, intents: &AccountId, who: &AccountId, token: &AccountId) -> Result<u128> {
    let v: String = env
        .worker
        .view(intents, "mt_balance_of")
        .args_json(json!({"account_id": who, "token_id": format!("nep141:{token}")}))
        .await?
        .json()?;
    Ok(v.parse()?)
}

// ---------------- route records (the 1.6.0 = 1.7.0 Route layout, chain/store.rs) ----------------

#[derive(borsh::BorshSerialize)]
struct ContB {
    token_out: String,
    dexes: Vec<String>,
    min_final: u128,
}

#[derive(borsh::BorshSerialize)]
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

/// An expired, unswept IntentsSell route (zero escrow), funded `ago` before `now`: what 1.6.0 left
/// listed when its continuations were never fired (UNR-C-15).
fn expired_sell(q: &AccountId, wrap: &AccountId, now: u64, cont_id: u64) -> Vec<u8> {
    let _ = wrap;
    borsh::to_vec(&RouteB {
        kind: 1,
        q: q.to_string(),
        origin: q.to_string(),
        deposit_address: "cd".repeat(32),
        funded: NEAR,
        quote_amount: NEAR,
        q_min: NEAR / 2,
        q_quoted: NEAR / 2,
        slippage_bps: 100,
        fee_escrow: 0,
        cont: None,
        cont_deadline_ns: now - 3 * DAY,
        quote_deadline_ns: now - 3 * DAY,
        credited: 0,
        spent: 0,
        state: 0,
        cont_id,
        pending: false,
        pending_height: 0,
    })
    .unwrap()
}

/// Writes `n` expired listed routes (ids `x0000`..) and their continuation mappings onto `ta`,
/// keeping the routes already listed, and raises the account's storage_usage by what they take.
/// `flights`: each also in `rp` (chain/store.rs K_ROUTE_FLIGHT, borsh (id, until, pending height)), as 1.7.0 keeps
/// every listed in-flight route there (W20's sweeps read their candidates from it); a 1.6.0 account keeps none.
async fn plant_expired(env: &Env, ta: &AccountId, n: usize, flights: bool) -> Result<Vec<String>> {
    let now = env.now_ns().await?;
    let st = env.worker.view_state(ta).await?;
    let mut idx: Vec<String> =
        st.get(b"ri".as_slice()).map(|b| borsh::from_slice(b).unwrap()).unwrap_or_default();
    let mut fl: Vec<(String, u64, Option<u64>)> =
        st.get(b"rp".as_slice()).map(|b| borsh::from_slice(b).unwrap()).unwrap_or_default();
    let mut recs: Vec<(Vec<u8>, Vec<u8>)> = vec![];
    for i in 0..n {
        let id = format!("x{i:04}");
        let cid = (1u64 << 63) + 1_000_000 + i as u64;
        recs.push((
            [b"rt".as_slice(), id.as_bytes()].concat(),
            expired_sell(env.meme.id(), env.wrap.id(), now, cid),
        ));
        recs.push(([b"rk".as_slice(), &cid.to_le_bytes()].concat(), borsh::to_vec(&id).unwrap()));
        // Route::expires_at of `expired_sell`: max(min(quote, cont + 24 h), cont) + 24 h = now - 2 days
        fl.push((id.clone(), now - 2 * DAY, None));
        idx.push(id);
    }
    recs.push((b"ri".to_vec(), borsh::to_vec(&idx).unwrap()));
    if flights {
        recs.push((b"rp".to_vec(), borsh::to_vec(&fl).unwrap()));
    }
    let extra: u64 = recs.iter().map(|(k, v)| (k.len() + v.len() + 40) as u64).sum();
    env.worker
        .patch(ta)
        .account_from_current(move |a| {
            let usage = a.storage_usage;
            let mut p: near_workspaces::types::AccountDetailsPatch = a.into();
            p.storage_usage = Some(usage + extra);
            p
        })
        .transact()
        .await?;
    for c in recs.chunks(200) {
        env.worker.patch(ta).states(c.iter().map(|(k, v)| (k.as_slice(), v.as_slice()))).transact().await?;
    }
    Ok(idx)
}

/// The listed routes (`get_routes`: the RPC's view_state refuses an account past 50,000 B of state,
/// for every prefix, so the index is read through the contract).
async fn listed(env: &Env, ta: &AccountId) -> Result<usize> {
    let v: Vec<Value> = env.worker.view(ta, "get_routes").await?.json()?;
    Ok(v.len())
}

/// Every door that sweeps works with 1,000 listed expired routes; each closes one batch with one
/// event (1.6.0: NumberOfLogsExceeded, for good). W20 (CTO 25 Nov 13:38Z): a sweep closes only on the gas beyond what
/// its receipt needs, so the door's first sweep, at 300 TGas, closes its batch and a callback's may close fewer.
async fn doors_with(env: &Env, u: &User, n: usize, tag: &str) -> Result<()> {
    let ta = &u.account;
    let stranger = sub(&env.root, &format!("{tag}-s"), 5 * NEAR).await?;
    let mut left = listed(env, ta).await?;
    assert!(left >= n);
    let doors: Vec<(&str, ExecutionFinalResult)> = vec![
        (
            "device withdraw_from_intents",
            u.device
                .call(ta, "withdraw_from_intents")
                .args_json(json!({"token": "usdc.near", "amount": "1"}))
                .gas(Gas::from_tgas(300))
                .transact()
                .await?,
        ),
        (
            "owner_withdraw_from_intents",
            u.owner
                .call(ta, "owner_withdraw_from_intents")
                .args_json(json!({"token": "usdc.near", "amount": "1"}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(300))
                .transact()
                .await?,
        ),
        (
            "owner_withdraw NEAR",
            u.owner
                .call(ta, "owner_withdraw")
                .args_json(json!({"token": null, "amount": "1", "to": u.owner.id()}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(300))
                .transact()
                .await?,
        ),
        (
            // its balances callback (180 TGas) and its report callback (25 TGas) each sweep one batch
            "owner_withdraw_all (no tokens)",
            u.owner
                .call(ta, "owner_withdraw_all")
                .args_json(json!({"to": u.owner.id(), "tokens": []}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(300))
                .transact()
                .await?,
        ),
        (
            "sweep_routes (a stranger)",
            stranger
                .call(ta, "sweep_routes")
                .args_json(json!({}))
                .gas(Gas::from_tgas(300))
                .transact()
                .await?,
        ),
    ];
    for (name, r) in doors {
        // every receipt of the account succeeded (1.6.0: the door's receipt fails, more than 100 logs);
        // what it sends on fails where its target isn't in this sandbox (no intents.near here)
        let ours: Vec<String> = r
            .receipt_failures()
            .into_iter()
            .filter(|o| &o.executor_id == ta)
            .map(|o| format!("{} logs, {:?}", o.logs.len(), o.clone().into_result().err()))
            .collect();
        assert!(ours.is_empty(), "{name}: {ours:?}");
        let e = events(&r, "routes_expired");
        assert!(!e.is_empty() && e.len() <= 2, "{name}: one event per sweeping receipt");
        assert_eq!(e[0]["count"].as_u64(), Some(BATCH.min(left as u64)), "{name}: its batch");
        assert!(e.iter().all(|x| x["count"].as_u64().unwrap() <= BATCH), "{name}");
        let closed: u64 = e.iter().map(|x| x["count"].as_u64().unwrap()).sum();
        left -= closed as usize;
        assert!(r.logs().len() <= 100);
        println!("A-02 door {name} (one batch each sweep, {closed} closed): {:?} TGas", ta_gas(&r, ta));
    }
    // the doors ran one after the other above (each awaited); the index lost exactly what they closed
    assert_eq!(listed(env, ta).await?, left);
    Ok(())
}

/// A-02 (UNR-C-15; plan §6.3): 1,000 listed expired routes. Every sweeping door works again, each
/// closing one batch (32) with one `routes_expired` event; and the hop from the published 1.6.0
/// code with 1,000 listed routes fits 100 TGas in `migrate` (it never sweeps; its in-flight check
/// reads the index). Red: the same doors on the parent / 1.6.0 fail NumberOfLogsExceeded.
/// W24 (CTO fix 3, rows a and d): after the hop `rp` is incomplete (migrate reads no index past
/// MIGRATE_ROUTE_READS), so the doors (a withdraw among them) close their batch through the walk of `ri`; repeated
/// `sweep_routes` calls drain the 1,000, the sweep that leaves 128 or fewer rebuilds `rp`, and a new IntentsSwap lists.
/// Red at 17fab9e39: W20's sweeps read `rp` only, which migrate removed: the doors closed none and every new
/// intents route was E_ROUTES_FULL for good.
#[tokio::test]
async fn a02_1000_listed_expired_routes_every_door_and_the_hop() -> Result<()> {
    let env = account_env().await?;
    let u = env.user("sweep", 10 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    plant_expired(&env, &u.account, 1_000, true).await?;
    doors_with(&env, &u, 1_000, "a").await?;

    // the hop: an account on the published 1.6.0 code with 1,000 listed routes
    if std::env::var("NT_ACCOUNT_WASM").is_err() {
        let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
        let u = env.user("hop", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
        // the account's NEAR and storage (W33: whether 1,000 routes outgrow its balance)
        let stake = |at: &'static str| {
            let (w, ta) = (env.worker.clone(), u.account.clone());
            async move {
                let a = w.view_account(&ta).await?;
                let locked = u128::from(a.storage_usage) * 10u128.pow(19);
                println!(
                    "A-02 hop account {at}: balance {:.4} N, storage_usage {} B (stake {:.4} N), liquid {:.4} N",
                    a.balance.as_yoctonear() as f64 / NEAR as f64,
                    a.storage_usage,
                    locked as f64 / NEAR as f64,
                    a.balance.as_yoctonear().saturating_sub(locked) as f64 / NEAR as f64
                );
                anyhow::Ok(())
            }
        };
        stake("created").await?;
        plant_expired(&env, &u.account, 1_000, false).await?;
        stake("1,000 routes planted").await?;
        let v170 = env.deploy_global(out("trading_account")).await?;
        let r = u
            .owner
            .call(&u.account, "owner_upgrade")
            .args_json(json!({"code_hash": v170}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        let gas = ta_gas(&r, &u.account);
        println!("A-02 hop 1.6.0 -> 1.7.0 with 1,000 routes: the account's receipts {gas:?} TGas");
        ok(r)?;
        assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
        // the batch (UseGlobalContract + migrate) is the account's last receipt
        assert!(*gas.last().unwrap() <= 100.0, "migrate {gas:?}");
        assert_eq!(listed(&env, &u.account).await?, 1_000, "migrate never sweeps");
        doors_with(&env, &u, 1_000, "b").await?;
        stake("after the doors").await?;
        // W24 row a: anyone's sweeps drain the rest (each its batch, one event), then a new route lists
        let sweeper = sub(&env.root, "hop-sweeper", 20 * NEAR).await?;
        let mut left = listed(&env, &u.account).await?;
        let mut calls = 0;
        while left > 0 {
            calls += 1;
            assert!(calls <= 40, "{left} left after 40 sweeps");
            let r = sweeper
                .call(&u.account, "sweep_routes")
                .args_json(json!({}))
                .gas(Gas::from_tgas(300))
                .transact()
                .await?;
            let gas = ta_gas(&r, &u.account);
            let e = events(&r, "routes_expired");
            ok(r)?;
            assert_eq!(e.len(), 1, "sweep {calls}: one event");
            let n = e[0]["count"].as_u64().unwrap() as usize;
            assert_eq!(n, BATCH.min(left as u64) as usize, "sweep {calls}: its batch");
            left -= n;
            assert_eq!(listed(&env, &u.account).await?, left);
            println!(
                "W24 sweep {calls}: closed {n}, {left} listed, remaining {}: {gas:?} TGas",
                e[0]["remaining"]
            );
        }
        stake("drained").await?;
        // W33: the doors' owner_withdraw_all took the liquid NEAR to ~0 (the stake of the 1,000 records stays: a
        // sweep writes each route Expired, chain/store.rs `close`), so the owner deposits for the new buy: its 1 N wrap
        // and its 300 TGas, bought up front
        ok(u.owner.transfer_near(&u.account, NearToken::from_near(2)).await?)?;
        stake("topped up").await?;
        let intents = install_intents(&env).await?;
        let cont = list_buy(&env, &intents, &u, "w24", 73 * H).await?;
        assert_eq!(listed(&env, &u.account).await?, 1, "the new route lists (continuation {cont})");
    }
    Ok(())
}

// ---------------- an IntentsSwap buy route on the real intents.near ----------------

struct Buy {
    env: Env,
    intents: AccountId,
    u: User,
    rid: String,
    cont_id: String,
}

fn buy_quote(
    ta: &AccountId,
    env: &Env,
    amount: u128,
    issued: u64,
    deadline: u64,
    addr: &str,
) -> (String, String) {
    let quote = json!({
        "dry": false, "swapType": "EXACT_INPUT", "depositType": "INTENTS",
        "originAsset": format!("nep141:{}", env.wrap.id()), "destinationAsset": format!("nep141:{}", env.meme.id()),
        "amount": amount.to_string(), "amountIn": amount.to_string(),
        "refundTo": ta, "refundType": "INTENTS", "recipient": ta, "recipientType": "INTENTS",
        "slippageTolerance": 100, "minAmountOut": (NEAR / 2 * 99 / 100).to_string(), "amountOut": (NEAR / 2).to_string(),
        "amountInUsd": "5.00", "amountOutUsd": "4.97", "deadline": iso(deadline), "timestamp": iso(issued),
        "depositAddress": addr, "depositMemo": null, "customRecipientMsg": null});
    let s = stable(quote.as_object().unwrap());
    let sig = sign(&key(), &s);
    (s, sig)
}

/// A user with the test 1Click key, and an IntentsSwap (wNEAR -> MEME as Q, 1 NEAR) funded into
/// intents.near with a signed deadline `deadline_ahead` after now.
async fn buy_route(name: &str, deadline_ahead: u64) -> Result<Buy> {
    buy_route_on(account_env().await?, name, deadline_ahead).await
}

async fn buy_route_on(env: Env, name: &str, deadline_ahead: u64) -> Result<Buy> {
    let intents = install_intents(&env).await?;
    let u = env.user(name, 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let cont_id = list_buy(&env, &intents, &u, "b1", deadline_ahead).await?;
    Ok(Buy { env, intents, u, rid: "b1".into(), cont_id })
}

/// `u`'s account set up for 1Click (the test key, intents.near registered on Q) and an IntentsSwap `rid` (wNEAR ->
/// MEME as Q, 1 NEAR) funded into intents.near with a signed deadline `deadline_ahead` after now; its continuation id.
async fn list_buy(
    env: &Env,
    intents: &AccountId,
    u: &User,
    rid: &str,
    deadline_ahead: u64,
) -> Result<String> {
    let cont = json!({"token_out": env.fees.id(), "dexes": [env.rhea.id()], "min_final": "1"});
    list_buy_cont(env, intents, u, rid, deadline_ahead, cont).await
}

/// `list_buy` with the continuation terms `cont`.
async fn list_buy_cont(
    env: &Env,
    intents: &AccountId,
    u: &User,
    rid: &str,
    deadline_ahead: u64,
    cont: Value,
) -> Result<String> {
    let ta = u.account.clone();
    // the account and intents.near registered on Q (MEME)
    for who in [&ta, intents] {
        ok(env.meme.call("mint").args_json(json!({"account_id": who, "amount": "0"})).transact().await?)?;
    }
    ok(u.owner
        .call(&ta, "owner_set_oneclick_config")
        .args_json(json!({"keys": [pk_str(&key())], "max_slippage_bps": 300, "intents": intents}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let now = env.now_ns().await?;
    let (s, sig) = buy_quote(&ta, env, NEAR, now, now + deadline_ahead, &"ab".repeat(32));
    let op = json!({"IntentsSwap": {"signed_quote": s, "signature": sig, "q": env.meme.id(), "cont": cont,
        "cont_deadline_ns": (now + 600_000_000_000).to_string()}});
    let r = env
        .exec(&u.device, &ta, json!([{"NearDeposit": {"amount": NEAR.to_string()}}, op]), rid, 3 * NEAR)
        .await?;
    if !(r.is_success() && r.receipt_failures().is_empty()) {
        anyhow::bail!("the IntentsSwap failed: {:?}", r.failures());
    }
    let route: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": rid})).await?.json()?;
    assert_eq!(route["state"], "Funded");
    Ok(route["cont_id"].as_str().unwrap().to_string())
}

impl Buy {
    async fn route(&self) -> Result<Value> {
        Ok(self
            .env
            .worker
            .view(&self.u.account, "get_route")
            .args_json(json!({"id": self.rid}))
            .await?
            .json()?)
    }

    /// The route's deadlines moved `by` into the past (as if funded `by` earlier).
    async fn age(&self, by: u64) -> Result<()> {
        let k = [b"rt".as_slice(), self.rid.as_bytes()].concat();
        let mut raw = self.env.worker.view_state(&self.u.account).await?.get(&k).cloned().expect("route");
        // ... cont_deadline_ns, quote_deadline_ns, credited, spent, state, cont_id, pending, pending_height
        let at = raw.len() - (8 + 8 + 16 + 16 + 1 + 8 + 1 + 8);
        for off in [at, at + 8] {
            let v = u64::from_le_bytes(raw[off..off + 8].try_into().unwrap()) - by;
            raw[off..off + 8].copy_from_slice(&v.to_le_bytes());
        }
        self.env.worker.patch_state(&self.u.account, &k, &raw).await?;
        Ok(())
    }

    /// 1Click refunds the deposit into the account's intents balance (a solver's wNEAR deposit).
    async fn refund(&self, amount: u128) -> Result<()> {
        let s = sub(&self.env.root, "refunder", 5 * NEAR).await?;
        // near_deposit registers a new account out of the deposit (STORAGE): deposit that on top
        ok(s.call(self.env.wrap.id(), "near_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_yoctonear(amount + STORAGE))
            .transact()
            .await?)?;
        ok(s.call(self.env.wrap.id(), "ft_transfer_call")
            .args_json(
                json!({"receiver_id": self.intents, "amount": amount.to_string(), "msg": self.u.account}),
            )
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)
    }

    async fn fire(&self, signer: &Account, ops: Value) -> Result<ExecutionFinalResult> {
        Ok(signer
            .call(&self.u.account, "execute_order")
            .args_json(json!({"order_id": self.cont_id, "ops": ops}))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?)
    }
}

/// A-03 (UNR-C-02, the +73 h fixture shape, Pillow poc_f1): a buy funded with 1Click's ~73 h deadline
/// that 1Click didn't fill. At +74 h the route is still live: the refund check passes (no delivery),
/// the refund pull brings the wNEAR back (unwrapped, U3), the escrowed fee is released and the spend
/// returned; no fee is paid. Red on 1.6.0: the route expired at ~48.5 h, the continuation's sweep
/// closes it and pays the fee (E_NO_ORDER for the pull).
#[tokio::test]
async fn a03_refund_pull_at_74h_releases_the_escrow() -> Result<()> {
    let b = buy_route("rf74", 73 * H).await?;
    let env = &b.env;
    let ta = &b.u.account;
    let r0 = b.route().await?;
    let qdl: u64 = r0["quote_deadline_ns"].as_str().unwrap().parse()?;
    assert!(qdl > env.now_ns().await? + 72 * H, "holds the signed deadline");
    b.age(74 * H).await?;
    b.refund(NEAR).await?;
    let fees0 = env.near_balance(env.fees.id()).await?;
    let n0 = env.near_balance(ta).await?;
    let w0 = env.ft_balance(env.wrap.id(), ta).await?;
    let r = b
        .fire(&b.u.device, json!([{"IntentsPull": {"token": env.wrap.id(), "amount": NEAR.to_string()}}]))
        .await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(b.route().await?["state"], "Refunded");
    assert_eq!(env.near_balance(env.fees.id()).await?, fees0, "no fee on a refund");
    assert_eq!(env.ft_balance(env.wrap.id(), ta).await?, w0, "the refund was unwrapped");
    let n1 = env.near_balance(ta).await?;
    assert!(n1 > n0 + NEAR / 2, "native NEAR back: {n0} -> {n1}");
    assert_eq!(events(&r, "cont_unwrapped")[0]["ok"], true);
    assert_eq!(mt_balance(env, &b.intents, ta, env.wrap.id()).await?, 0);
    Ok(())
}

/// A-03 (m13): a signed deadline later than funding + `max_quote_deadline_h` (75 h) is refused
/// (E_QUOTE_TOO_FAR), nothing funded. Red on 1.6.0: funded.
#[tokio::test]
async fn a03_a_76h_deadline_is_refused() -> Result<()> {
    let r = buy_route("far76", 76 * H).await;
    let e = format!("{:?}", r.err());
    assert!(e.contains("E_QUOTE_TOO_FAR"), "{e}");
    Ok(())
}

/// A-03 (Q19, §7.1 L9, FR18): the owner's `force` pull of a token a live route reserves: the route is
/// closed first (`route_abandoned`, its escrowed fee paid as at expiry, `fee_paid`), then the pull
/// brings the owner's wNEAR home from intents. Without `force`: E_Q_BUSY. Red on 1.6.0: E_Q_BUSY
/// with `force` too (no such argument: the owner is locked out until the route expires).
#[tokio::test]
async fn a03_the_owners_force_pull() -> Result<()> {
    let b = buy_route("force", 73 * H).await?;
    let env = &b.env;
    let ta = &b.u.account;
    b.refund(NEAR / 3).await?;
    let pull = |force: Option<bool>| {
        b.u.owner
            .call(ta, "owner_withdraw_from_intents")
            .args_json(json!({"token": env.wrap.id(), "amount": (NEAR / 3).to_string(), "force": force}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(300))
            .transact()
    };
    fails_with(&pull(None).await?, "E_Q_BUSY");
    let fees0 = env.near_balance(env.fees.id()).await?;
    let w0 = env.ft_balance(env.wrap.id(), ta).await?;
    let r = pull(Some(true)).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    let ab = events(&r, "route_abandoned");
    assert_eq!((ab.len(), ab[0]["id"].as_str()), (1, Some("b1")));
    assert_eq!(env.near_balance(env.fees.id()).await? - fees0, NEAR / 100, "the escrowed fee, as at expiry");
    assert_eq!(events(&r, "fee_paid").len(), 1);
    assert_eq!(b.route().await?["state"], "Expired");
    assert_eq!(env.ft_balance(env.wrap.id(), ta).await? - w0, NEAR / 3, "pulled home");
    Ok(())
}

/// A-10 (UNR-C-09): a continuation pull that moves nothing (`route_pull_failed`: the delivery isn't
/// in intents yet) gives its gas charge back to the day; one that moves something is charged its
/// budget + the entry's 15 TGas, never the whole prepaid gas. Red on 1.6.0: the failed pull keeps 300
/// TGas charged.
#[tokio::test]
async fn a10_a_failed_pull_gives_its_gas_back() -> Result<()> {
    let b = buy_route("gas", 73 * H).await?;
    let env = &b.env;
    let ta = &b.u.account;
    async fn day_gas(env: &Env, ta: &AccountId) -> Result<u128> {
        let v: Value = env.worker.view(ta, "get_day").await?.json()?;
        Ok(v["gas_spent_yocto"].as_str().unwrap().parse::<u128>()?)
    }
    b.age(H).await?; // past the continuation deadline: pull-to-hold
    let g0 = day_gas(env, ta).await?;
    let r = b
        .fire(
            &b.u.device,
            json!([{"IntentsPull": {"token": env.meme.id(), "amount": (NEAR / 2).to_string()}}]),
        )
        .await?;
    assert!(r.is_success(), "{:?}", r.failures());
    assert_eq!(events(&r, "route_pull_failed").len(), 1, "{:?}", r.logs());
    assert_eq!(day_gas(env, ta).await?, g0, "given back");
    // the delivery lands: the pull holds Q and stays charged, at its budget (50 + GAS_CHAIN_CB 20 + 10 + GAS_OVERHEAD
    // 19 TGas, read from ta-chain-gas.json; CTO 25 Nov 13:38Z, 72 + 19 at GAS_CHAIN_CB 12; WP5b Q-E, was 70 + 15)
    let solver = sub(&env.root, "solver", 5 * NEAR).await?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": solver.id(), "amount": NEAR.to_string()}))
        .transact()
        .await?)?;
    ok(solver
        .call(env.meme.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": b.intents, "amount": (NEAR / 2).to_string(), "msg": ta}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let r = b
        .fire(
            &b.u.device,
            json!([{"IntentsPull": {"token": env.meme.id(), "amount": (NEAR / 2).to_string()}}]),
        )
        .await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?}", r.failures());
    assert_eq!(b.route().await?["state"], "Held");
    assert_eq!(
        day_gas(env, ta).await? - g0,
        u128::from((50 + ceiling::entry_tgas("GAS_CHAIN_CB") + 10 + ceiling::gas_overhead()) * TGAS)
            * 200_000_000,
        "the budget, not the prepaid 300 TGas"
    );
    Ok(())
}

/// Card queue-contract WP5b (end state 3): a route or order fire pending this many blocks after its fire is stranded
/// (`chain::STRAND_BLOCKS`: ROUTE_PENDING_TTL_BLOCKS 300 + 24 receipts x 400 blocks; written out so the row runs on
/// the base code).
const STRAND_BLOCKS: u64 = 300 + 24 * 400;

/// Card queue-contract WP5b (end state 3, "24/7 never strands a user"): a continuation whose pull callback really fails
/// (the strand-test build, `out/trading_account_strand_test.wasm`: `on_cont_pulled` panics, Cargo.toml `strand-test`).
/// The pull itself ran: Q is in the wallet, the route pending, its fee escrowed (`fe`). 400 blocks on, past the Q lock
/// and the fire's mark, anyone's sweep still leaves it; past STRAND_BLOCKS after the fire anyone's sweep closes it
/// Expired, its escrowed fee paid as at expiry and gone from `fe`, the pulled Q still in the wallet. Red on the base
/// (445270512 + this row and the hook): pending, its fee escrowed, for good.
#[tokio::test]
async fn wp5b_a_stranded_continuation_is_closed_past_the_bound() -> Result<()> {
    let b =
        buy_route_on(Env::new_with(Some(out("trading_account_strand_test")), None).await?, "strand", 73 * H)
            .await?;
    let env = &b.env;
    let ta = &b.u.account;
    let escrow = |state: &std::collections::HashMap<Vec<u8>, Vec<u8>>| {
        state.get(b"fe".as_slice()).map_or(0, |v| u128::from_le_bytes(v[..16].try_into().unwrap()))
    };
    b.age(H).await?; // past the continuation deadline: the pull-to-hold
    let solver = sub(&env.root, "solver", 5 * NEAR).await?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": solver.id(), "amount": NEAR.to_string()}))
        .transact()
        .await?)?;
    ok(solver
        .call(env.meme.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": b.intents, "amount": (NEAR / 2).to_string(), "msg": ta}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let q0 = env.ft_balance(env.meme.id(), ta).await?;
    let r = b
        .fire(
            &b.u.device,
            json!([{"IntentsPull": {"token": env.meme.id(), "amount": (NEAR / 2).to_string()}}]),
        )
        .await?;
    assert!(
        r.receipt_failures().iter().any(|f| format!("{f:?}").contains("E_STRAND_TEST")),
        "the pull's callback failed: {:?}",
        r.failures()
    );
    assert_eq!(env.ft_balance(env.meme.id(), ta).await? - q0, NEAR / 2, "the pull delivered");
    let r0 = b.route().await?;
    assert_eq!((r0["state"].as_str(), r0["pending"].as_bool()), (Some("Funded"), Some(true)), "{r0}");
    let h: u64 = r0["pending_height"].as_str().unwrap().parse()?;
    let fee: u128 = r0["fee_escrow"].as_str().unwrap().parse()?;
    assert!(fee > 0 && escrow(&env.worker.view_state(ta).await?) == fee, "its fee is escrowed");
    let sweep = || solver.call(ta, "sweep_routes").gas(Gas::from_tgas(300)).transact();
    env.worker.fast_forward(400).await?;
    assert!(env.worker.view_block().await?.height() < h + STRAND_BLOCKS);
    ok(sweep().await?)?;
    assert_eq!(b.route().await?, r0, "before the bound: untouched");
    assert_eq!(escrow(&env.worker.view_state(ta).await?), fee);
    env.worker.fast_forward(STRAND_BLOCKS).await?;
    assert!(env.worker.view_block().await?.height() >= h + STRAND_BLOCKS);
    let fees0 = env.near_balance(env.fees.id()).await?;
    let r = sweep().await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?}", r.failures());
    let r1 = b.route().await?;
    assert_eq!((r1["state"].as_str(), r1["pending"].as_bool()), (Some("Expired"), Some(false)), "{r1}");
    assert_eq!(escrow(&env.worker.view_state(ta).await?), 0, "its fee left escrow_total");
    assert_eq!(env.near_balance(env.fees.id()).await? - fees0, fee, "paid once, as at expiry");
    assert_eq!(env.ft_balance(env.meme.id(), ta).await? - q0, NEAR / 2, "the pulled Q stays in the wallet");
    Ok(())
}

/// m14 (plan §5.3 `IntentsPull`): a relayer fires at most `cont_noop_per_day` (200) no-op pulls of a
/// route a UTC day. The day's count is planted at 199 in the continuation's fire record (WP1's `rf` +
/// cont id: version 1, borsh {nonce, day start, fires, unproven, side}; WP0 merged WP2's `cn` count
/// into it); the relayer's next no-op pull counts the 200th, the one after is refused E_CONT_BUDGET;
/// the device still pulls. Red on the parent: no budget, the 201st fires.
#[tokio::test]
async fn m14_relayer_no_op_pull_budget() -> Result<()> {
    let b = buy_route("noop", 73 * H).await?;
    let env = &b.env;
    let ta = &b.u.account;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(b.u
        .owner
        .call(ta, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let relayer = Account::from_secret_key(ta.clone(), sk, &env.worker);
    b.age(H).await?;
    let now = env.now_ns().await?;
    let day = now - now % DAY;
    let cid: u64 = b.cont_id.parse()?;
    let k = [b"rf".as_slice(), &cid.to_le_bytes()].concat();
    let mut v = vec![1u8];
    v.extend(borsh::to_vec(&(0u64, day, 199u32, 0u32, Vec::<(String, u8)>::new())).unwrap());
    env.worker.patch_state(ta, &k, &v).await?;
    // W24 diagnostic (the row was red at 28 with its cause unread): each step it rests on, read on its own
    let fs = || async {
        anyhow::Ok(
            env.worker
                .view(ta, "get_fire_state")
                .args_json(json!({"id": cid.to_string()}))
                .await?
                .json::<Value>()?,
        )
    };
    let st = fs().await?;
    assert_eq!(
        (st["day"].as_str(), &st["fires"]),
        (Some(day.to_string().as_str()), &json!(199)),
        "planted: {st}"
    );
    let pull = json!([{"IntentsPull": {"token": env.meme.id(), "amount": (NEAR / 2).to_string()}}]);
    let r = b.fire(&relayer, pull.clone()).await?;
    assert!(r.is_success(), "{:?}", r.failures());
    // the account's own receipts (intents refusing the unpayable pull is the no-op itself)
    let own: Vec<_> = r.receipt_failures().into_iter().filter(|o| &o.executor_id == ta).collect();
    assert!(
        own.is_empty(),
        "the account's receipt failed: {own:?}; all: {:?} {:?}",
        r.receipt_failures(),
        r.logs()
    );
    assert_eq!(events(&r, "route_pull_failed").len(), 1, "{:?}", r.logs());
    assert_eq!(events(&r, "cont_noop_budget_exhausted").len(), 1, "the 200th: {:?}", r.logs());
    let st = fs().await?;
    assert_eq!(st["fires"], json!(200), "counted: {st}");
    fails_with(&b.fire(&relayer, pull.clone()).await?, "E_CONT_BUDGET");
    let r = b.fire(&b.u.device, pull).await?;
    assert!(r.is_success(), "the device is never refused: {:?}", r.failures());
    // T10/T13: the owner's route terms door takes its 1 yocto (payable) and the view reads it back
    ok(b.u
        .owner
        .call(ta, "owner_set_route_terms")
        .args_json(json!({"quote_age_s": 90, "cont_max_s": 3_600}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let terms: Value = env.worker.view(ta, "get_route_terms").await?.json()?;
    assert_eq!(terms, json!([90, 3_600]));
    Ok(())
}

/// Card queue-contract W24 (the 300-500 rule, CTO 25 Nov 11:56Z; layout §11.1): the largest continuation lands at the
/// executor's exact attach. A relayer's pull + swap step with the output's registration needs (chain/exec.rs `need`)
/// 2 x GAS_ACTION + the registration (GAS_STORAGE_DEPOSIT 10 + GAS_ACTION) + GAS_VERIFIER + GAS_CHAIN_CB + the leg +
/// GAS_CHAIN_CB + 2 x GAS_ACTION, + GAS_OVERHEAD: 153 + the leg; the executor attaches the same (@nt/trade
/// `continuationGasTgas(ta, "pull", swap, reg)` + executeOrderGas, services/executor/src/continuation.ts:328). The
/// largest leg is Plach's 265 (`gas_bounds` ceiling, platform/model.rs; a curve leg is at most 250 + its extra calls,
/// Kelytra and Nearrr are never legs): 418 at GAS_OVERHEAD 28. One TGas less is refused E_GAS with nothing pulled; at
/// it the swap runs on the mock Plach (mocks/mock-plach) and the route is Done.
#[tokio::test]
async fn w24_cont_plach_265_with_registration_at_the_executor_attach() -> Result<()> {
    let env = account_env().await?;
    let intents = install_intents(&env).await?;
    // the output: a fresh token the account is not registered on (the step's StorageDeposit registers it)
    let x = sub(&env.root, "xo", 50 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(x.call("new").transact().await?)?;
    ok(env.root.transfer_near(env.plach.id(), NearToken::from_near(3)).await?)?;
    let plach = env.plach.deploy(&out("mock_plach")).await?.into_result()?;
    ok(plach.call("new").transact().await?)?;
    let (ma, xa) = (format!("nep141:{}", env.meme.id()), format!("nep141:{}", x.id()));
    // 1 MEME buys 2 X at the mock; it holds the X it pays out
    ok(plach
        .call("set_rate")
        .args_json(json!({"asset_in": ma, "asset_out": xa, "out": "2", "per": "1"}))
        .transact()
        .await?)?;
    ok(env.meme.call("mint").args_json(json!({"account_id": plach.id(), "amount": "0"})).transact().await?)?;
    ok(x.call("mint")
        .args_json(json!({"account_id": plach.id(), "amount": (1_000 * NEAR).to_string()}))
        .transact()
        .await?)?;
    let u = env.user("cpl", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    let cont = json!({"token_out": x.id(), "dexes": [plach.id()], "min_final": "1"});
    let cont_id = list_buy_cont(&env, &intents, &u, "cp1", 73 * H, cont).await?;
    // 1Click delivers the quoted MEME into the account's intents balance
    let solver = sub(&env.root, "solver", 5 * NEAR).await?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": solver.id(), "amount": NEAR.to_string()}))
        .transact()
        .await?)?;
    ok(solver
        .call(env.meme.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": &intents, "amount": (NEAR / 2).to_string(), "msg": &ta}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let relayer = Account::from_secret_key(ta.clone(), sk, &env.worker);
    let q = NEAR / 2;
    let msg = json!({"operations": [
        {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "8wAAAA==", "asset_in": ma, "asset_out": xa,
            "amount": {"Amount": {"ExactIn": q.to_string()}}, "constraint": "1"}},
        {"Withdraw": {"asset_id": xa, "amount": {"Full": {"at_least": "1"}}, "to": null, "rescue_address": null}}]});
    let swap = json!({"FtTransferCall": {"token": env.meme.id(), "receiver_id": plach.id(), "amount": q.to_string(),
        "msg": msg.to_string(), "gas": (265 * TGAS).to_string()}});
    let ops = json!([{"IntentsPull": {"token": env.meme.id(), "amount": q.to_string()}},
        {"StorageDeposit": {"token": x.id(), "amount": STORAGE.to_string()}}, swap.clone()]);
    // the executor's attach: cont_pull_tgas (no registration) + the registration's GAS_STORAGE_DEPOSIT 10 (lib.rs:43,
    // not in the entry) + GAS_ACTION
    let attach = ceiling::cont_pull_tgas(&swap) + 10 + ceiling::entry_tgas("GAS_ACTION");
    assert_eq!(attach, 151 + 265, "the executor's attach is 151 + the leg at GAS_OVERHEAD 26");
    assert!(attach <= 500, "past the 300-500 band: {attach}");
    let fire = |tgas: u64| {
        relayer
            .call(&ta, "execute_order")
            .args_json(json!({"order_id": &cont_id, "ops": &ops}))
            .gas(Gas::from_tgas(tgas))
            .transact()
    };
    fails_with(&fire(attach - 1).await?, "E_GAS");
    assert_eq!(env.ft_balance(env.meme.id(), &ta).await?, 0, "nothing pulled below the need");
    let r = fire(attach).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    let route: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": "cp1"})).await?.json()?;
    assert_eq!((route["state"].as_str(), route["pending"].as_bool()), (Some("Done"), Some(false)), "{route}");
    assert_eq!(env.ft_balance(x.id(), &ta).await?, 2 * q, "the output arrived");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!("CROSSING continuation pull + StorageDeposit + Plach 265 (relayer) | attached {attach} TGas | burnt {burnt:.3} TGas in all");
    assert!(burnt < attach as f64, "burnt {burnt:.3} of {attach}");
    Ok(())
}

/// Card queue-contract W25 (layout §11.1, CTO 26 Nov 17:53Z: one row per distinct external-call sequence): a
/// continuation's pull + registration + a Rhea classic 200 leg (`dcl` false) or a DCL 150 leg (`dcl` true,
/// DCL_GAS_BY_HOPS[3], packages/trade dcl-paths.ts:24-28): intents.mt_withdraw → on_cont_pulled → x.storage_deposit;
/// meme.ft_transfer_call(venue) → on_cont_swapped. The executor adds the registration only for a token_out other than
/// wNEAR (services/executor/src/continuation.ts:295-300) and attaches executeOrderGas on continuationGasTgas(ta,
/// "pull", swap, reg) (continuation.ts:328, packages/trade/src/route-exec.ts:413): 153 + the leg at GAS_OVERHEAD 28,
/// the TA's need exactly (chain/exec.rs `need`). One TGas less is E_GAS with nothing pulled; at it the leg swaps MEME
/// for a fresh token X on a MEME/X pool and the route is Done.
async fn w25_cont_leg_with_registration(dcl: bool) -> Result<()> {
    let env = account_env().await?;
    let intents = install_intents(&env).await?;
    let x = sub(&env.root, "xo", 50 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(x.call("new").transact().await?)?;
    let (meme, xid) = (env.meme.id().clone(), x.id().clone());
    let lp = sub(&env.root, "w25lp", 300 * NEAR).await?;
    let venue = if dcl { env.dcl.id().clone() } else { env.rhea.id().clone() };
    for t in [&meme, &xid] {
        for who in [&venue, lp.id()] {
            ok(env
                .root
                .call(t, "mint")
                .args_json(json!({"account_id": who, "amount": "0"}))
                .transact()
                .await?)?;
        }
        let a = (1_000 * NEAR).to_string();
        ok(env
            .root
            .call(t, "mint")
            .args_json(json!({"account_id": lp.id(), "amount": a}))
            .transact()
            .await?)?;
    }
    ok(lp
        .call(&venue, "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let q = NEAR / 2;
    let (swap, label) = if dcl {
        let r = lp
            .call(&venue, "create_pool")
            .args_json(json!({"token_a": &xid, "token_b": &meme, "fee": 2000, "init_point": 0}))
            .deposit(NearToken::from_near(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?;
        let pid: String = okr(r)?.json()?;
        dcl_register_tokens(&lp, &venue, &[&xid, &meme]).await?;
        for t in [&xid, &meme] {
            ok(lp
                .call(t, "ft_transfer_call")
                .args_json(
                    json!({"receiver_id": &venue, "amount": (100 * NEAR).to_string(), "msg": "\"Deposit\""}),
                )
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(100))
                .transact()
                .await?)?;
        }
        ok(lp.call(&venue, "add_liquidity").args_json(json!({"pool_id": &pid, "left_point": -8000, "right_point": 8000,
            "amount_x": (90 * NEAR).to_string(), "amount_y": (90 * NEAR).to_string(), "min_amount_x": "0", "min_amount_y": "0"}))
            .gas(Gas::from_tgas(200)).transact().await?)?;
        let qv: Value = env
            .worker
            .view(&venue, "quote")
            .args_json(json!({"pool_ids": [&pid], "input_token": &meme, "output_token": &xid,
                "input_amount": q.to_string()}))
            .await?
            .json()?;
        let min = qv["amount"].as_str().unwrap_or("0").parse::<u128>()? * 99 / 100;
        assert!(min > 0, "the DCL quote: {qv}");
        let msg = json!({"Swap": {"pool_ids": [&pid], "output_token": &xid, "min_output_amount": min.to_string(),
            "skip_unwrap_near": true}});
        let s = json!({"FtTransferCall": {"token": &meme, "receiver_id": &venue, "amount": q.to_string(),
            "msg": msg.to_string(), "gas": (150 * TGAS).to_string()}});
        (s, "DCL 150")
    } else {
        ok(lp
            .call(&venue, "register_tokens")
            .args_json(json!({"token_ids": [&meme, &xid]}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
            .await?)?;
        let pool: u64 = okr(lp
            .call(&venue, "add_simple_pool")
            .args_json(json!({"tokens": [&meme, &xid], "fee": 25}))
            .deposit(NearToken::from_millinear(100))
            .transact()
            .await?)?
        .json()?;
        for t in [&meme, &xid] {
            ok(lp
                .call(t, "ft_transfer_call")
                .args_json(json!({"receiver_id": &venue, "amount": (100 * NEAR).to_string(), "msg": ""}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(100))
                .transact()
                .await?)?;
        }
        ok(lp
            .call(&venue, "add_liquidity")
            .args_json(
                json!({"pool_id": pool, "amounts": [(100 * NEAR).to_string(), (100 * NEAR).to_string()]}),
            )
            .deposit(NearToken::from_millinear(10))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;
        let out_q: String = env
            .worker
            .view(&venue, "get_return")
            .args_json(
                json!({"pool_id": pool, "token_in": &meme, "amount_in": q.to_string(), "token_out": &xid}),
            )
            .await?
            .json()?;
        let min = out_q.parse::<u128>()? * 99 / 100;
        let msg = json!({"force": 0, "actions": [{"pool_id": pool, "token_in": &meme, "token_out": &xid,
            "amount_in": q.to_string(), "amount_out": "0", "min_amount_out": min.to_string()}], "skip_unwrap_near": true});
        let s = json!({"FtTransferCall": {"token": &meme, "receiver_id": &venue, "amount": q.to_string(),
            "msg": msg.to_string(), "gas": (200 * TGAS).to_string()}});
        (s, "Rhea 200")
    };
    let u = env.user(if dcl { "w25cd" } else { "w25cr" }, 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    let rid = if dcl { "w25d" } else { "w25r" };
    let cont = json!({"token_out": &xid, "dexes": [&venue], "min_final": "1"});
    let cont_id = list_buy_cont(&env, &intents, &u, rid, 73 * H, cont).await?;
    // 1Click delivers the quoted MEME into the account's intents balance
    let solver = sub(&env.root, "solver", 5 * NEAR).await?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": solver.id(), "amount": NEAR.to_string()}))
        .transact()
        .await?)?;
    ok(solver
        .call(&meme, "ft_transfer_call")
        .args_json(json!({"receiver_id": &intents, "amount": q.to_string(), "msg": &ta}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let relayer = Account::from_secret_key(ta.clone(), sk, &env.worker);
    let ops = json!([{"IntentsPull": {"token": &meme, "amount": q.to_string()}},
        {"StorageDeposit": {"token": &xid, "amount": STORAGE.to_string()}}, swap.clone()]);
    // the executor's attach: cont_pull_tgas (no registration) + the registration's GAS_STORAGE_DEPOSIT 10 (lib.rs:43)
    // + GAS_ACTION
    let dcl_gate = ceiling::cont_dcl_gate_tgas(&ops);
    let attach = ceiling::cont_pull_tgas(&swap) + 10 + ceiling::entry_tgas("GAS_ACTION") + dcl_gate;
    let leg = if dcl { 150 } else { 200 };
    assert_eq!(attach, 151 + leg + dcl_gate, "{label}: the executor's attach + DCL gate at GAS_OVERHEAD 26");
    assert!(attach <= 500, "{label}: past the 300-500 band: {attach}");
    let fire = |tgas: u64| {
        relayer
            .call(&ta, "execute_order")
            .args_json(json!({"order_id": &cont_id, "ops": &ops}))
            .gas(Gas::from_tgas(tgas))
            .transact()
    };
    fails_with(&fire(attach - 1).await?, "E_GAS");
    assert_eq!(env.ft_balance(&meme, &ta).await?, 0, "{label}: nothing pulled below the need");
    assert_eq!(mt_balance(&env, &intents, &ta, &meme).await?, q, "{label}: the MEME still in intents");
    let r = fire(attach).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{label}: {:?} {:?}", r.failures(), r.logs());
    let route: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": rid})).await?.json()?;
    assert_eq!(
        (route["state"].as_str(), route["pending"].as_bool()),
        (Some("Done"), Some(false)),
        "{label}: {route}"
    );
    assert!(env.ft_balance(&xid, &ta).await? > 0, "{label}: the output arrived");
    let own: Vec<String> =
        ceiling::calls_on(&env.worker, &r, &ta, &ta).await?.into_iter().map(|c| c.method).collect();
    for m in ["on_cont_pulled", "on_cont_swapped"] {
        assert!(own.iter().any(|c| c == m), "{label}: {m} never ran: {own:?}");
    }
    let at_x: Vec<String> =
        ceiling::calls_on(&env.worker, &r, &ta, &xid).await?.into_iter().map(|c| c.method).collect();
    assert!(at_x.iter().any(|c| c == "storage_deposit"), "{label}: X never registered: {at_x:?}");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!("CROSSING w25 continuation pull + StorageDeposit + {label} (relayer) | need {attach} | attached {attach} TGas | burnt {burnt:.3} TGas in all");
    assert!(burnt < attach as f64, "{label}: burnt {burnt:.3} of {attach}");
    Ok(())
}

#[tokio::test]
async fn w25_cont_rhea_200_with_registration() -> Result<()> {
    w25_cont_leg_with_registration(false).await
}

#[tokio::test]
async fn w25_cont_dcl_150_with_registration() -> Result<()> {
    w25_cont_leg_with_registration(true).await
}

/// Card queue-contract W31 (layout §11.1, the continuation curve leg): a continuation's pull + a Nira Q-pair curve
/// leg, the one client curve leg in 300-500. A 1Click buy of a Q-quoted Nira launch plans leg 2 as
/// `client.quote(pairToken: Q)` (packages/trade/src/intents-plan.ts:192-197), mapped to `CurveBuy{quote: Q}`
/// (ops.ts:422-430) and fired by the executor as [IntentsPull, CurveBuy], no registration: a Nira position is the
/// curve's (services/executor/src/continuation.ts:297; the TA, chain/exec.rs:1454-1458). Its plan is one call,
/// q.ft_transfer_call(F) at the leg's 250 (venues/factory.rs:517-531), so the sequence is intents.ft_withdraw →
/// on_cont_pulled → q.ft_transfer_call(F) → on_cont_swapped, and the executor attaches
/// continuationGasTgas(ta, "pull", swap, false) + executeMargin (continuation.ts:328, route-exec.ts:413-432): 138 +
/// 250 = 388 at GAS_OVERHEAD 28, the TA's need exactly (chain/exec.rs `need`). F is mocks/mock-venue allowlisted as
/// `FactoryCurve(Nira)`: the TA reads only the transfer's used amount back (`on_cont_swapped` `leg_used`, a `Token`
/// settle), never a view on F, so the stand-in proves the TA side only: the real curve finishing inside 250 is
/// unproven (packages/trade/src/venues/pads.ts:230: "pair buys forward ~290 TGas on mainnet"), and curve10's FT pair
/// needs the operator's `add_pair_asset`, not staged here. One TGas less is E_GAS with nothing pulled; at it the route is Done.
#[tokio::test]
async fn w31_cont_nira_q_pair_leg_at_the_executor_attach() -> Result<()> {
    const F: &str = "nq.test.near";
    const LAUNCH: &str = "w31q";
    let wasm = std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"));
    let env =
        Env::new_with_dexes(wasm, None, vec![json!({"id": F, "kind": {"FactoryCurve": "Nira"}})]).await?;
    let intents = install_intents(&env).await?;
    let f = sub(&env.root, "nq", 12 * NEAR).await?.deploy(&out("mock_venue")).await?.into_result()?;
    assert_eq!(f.id().as_str(), F, "the allowlisted curve");
    ok(f.call("new").transact().await?)?;
    let meme = env.meme.id().clone();
    // the curve takes Q (MEME) transfers, registered as a real pair is; it reports none unused (`unused` 0)
    ok(env.meme.call("mint").args_json(json!({"account_id": f.id(), "amount": "0"})).transact().await?)?;
    let pos: AccountId = format!("{LAUNCH}.{F}").parse()?;
    let u = env.user("w31cn", 10 * NEAR, (5 * NEAR, 20 * NEAR)).await?;
    let ta = u.account.clone();
    let cont = json!({"token_out": &pos, "dexes": [F], "min_final": "1"});
    let cont_id = list_buy_cont(&env, &intents, &u, "w31n", 73 * H, cont).await?;
    // 1Click delivers the quoted MEME into the account's intents balance
    let q = NEAR / 2;
    let solver = sub(&env.root, "solver", 5 * NEAR).await?;
    ok(env
        .meme
        .call("mint")
        .args_json(json!({"account_id": solver.id(), "amount": NEAR.to_string()}))
        .transact()
        .await?)?;
    ok(solver
        .call(&meme, "ft_transfer_call")
        .args_json(json!({"receiver_id": &intents, "amount": q.to_string(), "msg": &ta}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(u.owner
        .call(&ta, "owner_set_automation_key")
        .args_json(json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)?;
    let relayer = Account::from_secret_key(ta.clone(), sk, &env.worker);
    let swap = json!({"CurveBuy": {"venue": F, "market": LAUNCH, "quote": &meme, "amount": q.to_string(),
        "min_out": "1", "gas": (250 * TGAS).to_string()}});
    let ops = json!([{"IntentsPull": {"token": &meme, "amount": q.to_string()}}, swap]);
    // continuationGasTgas "pull", no registration: GAS_VERIFIER + on_cont_pulled's GAS_CHAIN_CB + the leg + on_cont_swapped's
    // GAS_CHAIN_CB + 2 actions; executeOrderGas adds GAS_OVERHEAD + 10 (the two step actions)
    let (cb, act) = (ceiling::entry_tgas("GAS_CHAIN_CB"), ceiling::entry_tgas("GAS_ACTION"));
    let verifier = ceiling::entry_tgas("GAS_FUND") - cb - act;
    let attach = verifier + cb + 250 + cb + 2 * act + ceiling::gas_overhead() + 10;
    assert_eq!(attach, 136 + 250, "the executor's attach is 136 + the leg at GAS_OVERHEAD 26");
    assert!(attach <= 500, "past the 300-500 band: {attach}");
    let fire = |tgas: u64| {
        relayer
            .call(&ta, "execute_order")
            .args_json(json!({"order_id": &cont_id, "ops": &ops}))
            .gas(Gas::from_tgas(tgas))
            .transact()
    };
    fails_with(&fire(attach - 1).await?, "E_GAS");
    assert_eq!(env.ft_balance(&meme, &ta).await?, 0, "nothing pulled below the need");
    assert_eq!(mt_balance(&env, &intents, &ta, &meme).await?, q, "the MEME still in intents");
    let r = fire(attach).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    let route: Value = env.worker.view(&ta, "get_route").args_json(json!({"id": "w31n"})).await?.json()?;
    assert_eq!((route["state"].as_str(), route["pending"].as_bool()), (Some("Done"), Some(false)), "{route}");
    assert_eq!(env.ft_balance(&meme, f.id()).await?, q, "the curve took the whole Q");
    assert_eq!(env.ft_balance(&meme, &ta).await?, 0, "no Q left on the account");
    let own: Vec<String> =
        ceiling::calls_on(&env.worker, &r, &ta, &ta).await?.into_iter().map(|c| c.method).collect();
    for m in ["on_cont_pulled", "on_cont_swapped"] {
        assert!(own.iter().any(|c| c == m), "{m} never ran: {own:?}");
    }
    let at_q: Vec<String> =
        ceiling::calls_on(&env.worker, &r, &ta, &meme).await?.into_iter().map(|c| c.method).collect();
    assert!(at_q.iter().any(|c| c == "ft_transfer_call"), "the leg is q.ft_transfer_call(F): {at_q:?}");
    assert!(!at_q.iter().any(|c| c == "storage_deposit"), "no registration on a Nira leg: {at_q:?}");
    let burnt = r.total_gas_burnt.as_gas() as f64 / 1e12;
    println!("CROSSING w31 continuation pull + Nira Q-pair 250 (relayer) | need {attach} | attached {attach} TGas | burnt {burnt:.3} TGas in all");
    assert!(burnt < attach as f64, "burnt {burnt:.3} of {attach}");
    Ok(())
}

/// A-03 / I4 / V10 (plan §5.2 I4, §6.3 A-03): a buy route funded on the published 1.6.0 code (its
/// signed ~73 h deadline unbounded there), the account updated to this build while the route is
/// Funded (allowed: not in flight), then 1Click refunds: at +74 h the refund pull runs on 1.7.0
/// against the 1.6.0 record: Refunded, no fee, the wNEAR unwrapped. 1.6.0 itself expired the route
/// at ~48.5 h and paid the fee (a03_refund_pull_at_74h_releases_the_escrow, red).
#[tokio::test]
async fn i4_a_route_funded_on_160_refunds_on_170() -> Result<()> {
    if std::env::var("NT_ACCOUNT_WASM").is_ok() {
        return Ok(());
    }
    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    let b = buy_route_on(env, "i4", 73 * H).await?;
    let env = &b.env;
    let ta = &b.u.account;
    assert_eq!(env.config(ta).await?["version"], "1.6.0");
    let v170 = env.deploy_global(out("trading_account")).await?;
    // past the settle window of the funding execute (SETTLE_WINDOW_BLOCKS)
    env.worker.fast_forward(110).await?;
    ok(b.u
        .owner
        .call(ta, "owner_upgrade")
        .args_json(json!({"code_hash": v170}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    assert_eq!(env.config(ta).await?["version"], "1.7.0");
    assert_eq!(b.route().await?["state"], "Funded");
    b.age(74 * H).await?;
    b.refund(NEAR).await?;
    let fees0 = env.near_balance(env.fees.id()).await?;
    let w0 = env.ft_balance(env.wrap.id(), ta).await?;
    let r = b
        .fire(&b.u.device, json!([{"IntentsPull": {"token": env.wrap.id(), "amount": NEAR.to_string()}}]))
        .await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?} {:?}", r.failures(), r.logs());
    assert_eq!(b.route().await?["state"], "Refunded");
    assert_eq!(env.near_balance(env.fees.id()).await?, fees0, "no fee on a refund");
    assert_eq!(env.ft_balance(env.wrap.id(), ta).await?, w0, "unwrapped");
    Ok(())
}

// ---------------- the hop's in-flight check past migrate's route bound (queue-contract 9 Nov) ----------------

struct Rcpt {
    methods: Vec<String>,
    height: u64,
}

/// Every receipt of `r` with its method names and block height.
async fn receipts(env: &Env, r: &ExecutionFinalResult, signer: &AccountId) -> Result<Vec<Rcpt>> {
    let rpc = integration_tests::v1::Rpc(env.worker.rpc_addr());
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), signer).await?;
    let mut methods: std::collections::HashMap<String, Vec<String>> = Default::default();
    for x in st["receipts"].as_array().unwrap() {
        let m = x["receipt"]["Action"]["actions"]
            .as_array()
            .map(|a| {
                a.iter().filter_map(|a| a["FunctionCall"]["method_name"].as_str().map(String::from)).collect()
            })
            .unwrap_or_default();
        methods.insert(x["receipt_id"].as_str().unwrap().to_string(), m);
    }
    let mut out = vec![];
    for o in st["receipts_outcome"].as_array().unwrap() {
        let b = rpc
            .call("block", json!({"block_id": o["block_hash"]}))
            .await?
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        out.push(Rcpt {
            methods: methods.remove(o["id"].as_str().unwrap()).unwrap_or_default(),
            height: b["header"]["height"].as_u64().unwrap(),
        });
    }
    Ok(out)
}

async fn done(tx: near_workspaces::operations::TransactionStatus) -> Result<ExecutionFinalResult> {
    loop {
        if let std::task::Poll::Ready(r) = tx.status().await? {
            return Ok(r);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// `n` routes listed on `ta` as 1.6.0 writes them (ids `<tag>NN`), kept with the routes already listed.
async fn plant_listed(
    env: &Env,
    ta: &AccountId,
    tag: &str,
    n: usize,
    r: impl Fn(u64) -> RouteB,
) -> Result<()> {
    let st = env.worker.view_state(ta).await?;
    let mut idx: Vec<String> =
        st.get(b"ri".as_slice()).map(|b| borsh::from_slice(b).unwrap()).unwrap_or_default();
    let mut recs: Vec<(Vec<u8>, Vec<u8>)> = vec![];
    for i in 0..n {
        let id = format!("{tag}{i:02}");
        recs.push(([b"rt".as_slice(), id.as_bytes()].concat(), borsh::to_vec(&r(i as u64)).unwrap()));
        idx.push(id);
    }
    recs.push((b"ri".to_vec(), borsh::to_vec(&idx).unwrap()));
    let extra: u64 = recs.iter().map(|(k, v)| (k.len() + v.len() + 40) as u64).sum();
    env.worker
        .patch(ta)
        .account_from_current(move |a| {
            let usage = a.storage_usage;
            let mut p: near_workspaces::types::AccountDetailsPatch = a.into();
            p.storage_usage = Some(usage + extra);
            p
        })
        .transact()
        .await?;
    env.worker.patch(ta).states(recs.iter().map(|(k, v)| (k.as_slice(), v.as_slice()))).transact().await?;
    Ok(())
}

/// F3 past migrate's route bound (chain::MIGRATE_ROUTE_READS 128): a 1.6.0 account lists 129 routes, the most a
/// continuation fire can still run on is about this many (its sweep logs one event per expired route: 81 here, under
/// the receipt's 100): the buy `b1` (Funded, its quote deadline passed, the refund in its intents balance), 15 more
/// Funded not expired (16 in flight, 1.6.0's MAX_OPEN_ROUTES), 32 Held (MAX_HELD_LISTED) and 81 expired. The owner door
/// checks (1.6.0 walks all 129: nothing in flight), then b1's refund pull (PullRefund: 1.6.0 takes no Q lock and marks
/// no window for it) runs before the batch. The fire swept the 81 first, so migrate finds 48 routes, reads them, finds
/// b1's continuation in flight and the whole batch reverts (E_IN_FLIGHT), code included. Once the refund has landed
/// the hop goes through. Each try classifies its timing from the receipts' blocks, as tests/v170_upgrade.rs's F3 row.
#[tokio::test]
async fn wp7_cont_fire_past_the_route_bound_still_holds_the_hop() -> Result<()> {
    cont_fire_holds_the_hop("cb", &[("f", 15)], 32, 81).await
}

/// F3 at the most a 1.6.0 index can list while a continuation is in flight (chain::MIGRATE_ROUTE_READS's argument):
/// 64 = the 16 in flight at the fire (`b1` + 15 Funded; they may expire inside ROUTE_PENDING_TTL_BLOCKS, but nothing
/// sweeps them before the batch and migrate reads every listed record whatever its state), 16 new ones that took their
/// slots (1.6.0 store.rs:215 counts only routes not expired) and 32 Held (MAX_HELD_LISTED, store.rs:225-238). Nothing
/// is expired at the fire: it sweeps none, and migrate must read all 64 to find `b1`'s continuation in flight. The 16 new
/// routes are planted with the rest: the batch reads the index the reachable sequence leaves, whatever order it was
/// written in. Red with MIGRATE_ROUTE_READS = 63 (the index is skipped, the batch installs 1.7.0 under the fire).
#[tokio::test]
async fn wp7_cont_fire_at_64_listed_holds_the_hop() -> Result<()> {
    cont_fire_holds_the_hop("cm", &[("f", 15), ("n", 16)], 32, 0).await
}

/// The F3 continuation row: a 1.6.0 account with the buy `b1` (Funded, its refund pull ready) and, planted as 1.6.0
/// writes them, `live` Funded routes not expired (per id tag), `held` Held and `expired` expired ones. The owner door,
/// then b1's refund fire between the door and the batch: the fire sweeps the `expired`, migrate reads the rest, finds
/// the continuation in flight and the whole batch reverts. After the refund lands the hop goes through.
async fn cont_fire_holds_the_hop(
    tag: &str,
    live: &[(&str, usize)],
    held: usize,
    expired: usize,
) -> Result<()> {
    if std::env::var("NT_ACCOUNT_WASM").is_ok() {
        return Ok(());
    }
    let left = 1 + live.iter().map(|x| x.1).sum::<usize>() + held;
    let base = |kind: u8, state: u8, deadline: u64, q: &str, wrap: &str| RouteB {
        kind,
        q: q.into(),
        origin: wrap.into(),
        deposit_address: String::new(),
        funded: NEAR / 10,
        quote_amount: NEAR / 10,
        q_min: 1_000,
        q_quoted: 1_100,
        slippage_bps: 100,
        fee_escrow: 0,
        cont: None,
        cont_deadline_ns: deadline,
        quote_deadline_ns: deadline,
        credited: 0,
        spent: 0,
        state,
        cont_id: 0,
        pending: false,
        pending_height: 0,
    };
    // a fresh sandbox a try (buy_route_on installs intents.near)
    for (n, off) in [2u64, 1, 3, 2, 1, 3, 2, 1].into_iter().enumerate() {
        let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
        let v170 = env.deploy_global(out("trading_account")).await?;
        let (wrap, meme) = (env.wrap.id().to_string(), env.meme.id().to_string());
        let b = buy_route_on(env, &format!("{tag}{n}"), 10 * 60_000_000_000).await?;
        let ta = &b.u.account;
        b.age(H).await?; // the quote deadline passed: a refund pull (1.6.0 cont_step), the route not expired
        b.refund(NEAR).await?;
        let now = b.env.now_ns().await?;
        for (t, k) in live {
            plant_listed(&b.env, ta, t, *k, |_| base(0, 0, now + 30 * 60_000_000_000, &meme, &wrap)).await?;
        }
        plant_listed(&b.env, ta, "h", held, |_| {
            let mut r = base(2, 3, 0, "qa.near", &wrap);
            r.credited = 1_000;
            r
        })
        .await?;
        if expired > 0 {
            plant_listed(&b.env, ta, "x", expired, |_| base(1, 0, now - 3 * DAY, &meme, &wrap)).await?;
        }
        assert_eq!(listed(&b.env, ta).await?, left + expired, "listed at the door");
        b.env.worker.fast_forward(110).await?; // the funding execute's settle window (1.6.0 SETTLE_WINDOW_BLOCKS)
        let door =
            b.u.owner
                .call(ta, "owner_upgrade")
                .args_json(json!({"code_hash": v170}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(300))
                .transact_async()
                .await?;
        let h = b.env.worker.view_block().await?.height();
        while b.env.worker.view_block().await?.height() < h + off {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let fire =
            b.u.device
                .call(ta, "execute_order")
                .args_json(json!({"order_id": b.cont_id,
                "ops": [{"IntentsPull": {"token": b.env.wrap.id(), "amount": NEAR.to_string()}}]}))
                .gas(Gas::from_tgas(300))
                .transact_async()
                .await?;
        let (d, f) = (done(door).await?, done(fire).await?);
        let fh = receipts(&b.env, &f, ta).await?.first().map(|x| x.height).unwrap_or(0);
        let dr = receipts(&b.env, &d, b.u.owner.id()).await?;
        let door_h = dr.first().map(|x| x.height).unwrap_or(0);
        let batch_h = dr.iter().find(|x| x.methods.iter().any(|m| m == "migrate")).map(|x| x.height);
        let swept = events(&f, "route_expired").len();
        println!(
            "cont try {n} (+{off}): door at {door_h} ok={}, batch at {batch_h:?}, fire at {fh} (swept {swept}); \
             failures {:?}",
            d.is_success(),
            d.receipt_failures().iter().map(|x| format!("{:?}", (**x).clone().into_result().err())).collect::<Vec<_>>()
        );
        let Some(bh) = batch_h.filter(|bh| fh > door_h && fh <= *bh) else {
            continue;
        };
        println!("cont: the refund fire ran at {fh}, after the door ({door_h}) and before the batch ({bh})");
        assert_eq!(swept, expired, "the fire closed every expired route first (1.6.0 chain/exec.rs:777)");
        assert_eq!(
            listed(&b.env, ta).await?,
            left - 1,
            "listed after the fire, less b1 (Refunded once the pull landed)"
        );
        let why = format!("{:?}", d.receipt_failures());
        assert!(why.contains("E_IN_FLIGHT"), "migrate read the {left} routes left and refused: {why}");
        assert_eq!(b.env.config(ta).await?["version"], "1.6.0", "the whole batch reverted, code included");
        assert!(f.is_success() && f.receipt_failures().is_empty(), "{:?}", f.failures());
        assert_eq!(b.route().await?["state"], "Refunded", "the refund completed on 1.6.0");
        b.env.worker.fast_forward(110).await?;
        ok(b.u
            .owner
            .call(ta, "owner_upgrade")
            .args_json(json!({"code_hash": v170}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?)?;
        assert_eq!(b.env.config(ta).await?["version"], "1.7.0");
        return Ok(());
    }
    anyhow::bail!("no try landed the refund fire between the door and the batch")
}
