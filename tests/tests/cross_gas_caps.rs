//! Rule 7 (docs/money-flows/spendable-near.md §2, review P3-1): the cross-chain send's two attaches
//! (packages/trade limits.ts: the wrap `execute([NearDeposit])` WRAP_GAS_TGAS, `withdraw_cross_chain`)
//! measured at the contract's caps instead of estimated (2026-10-15: the send 70.4 TGas, over the
//! 80 it had less 10, so 85; the wrap 23, the contract's floor, its receipt burning 16.96: 35; on 1.7.0 the floor is 27 at
//! 1.7.0 the floor is 27 at GAS_OVERHEAD 19: 40; 36 at W24's GAS_OVERHEAD 28: 50; 34 at Phase 3's
//! GAS_OVERHEAD 26: 45). Each case finds the smallest attach that succeeds (binary search, 0.1 TGas
//! steps; a shorter one fails "Exceeded the prepaid gas" and rolls back), re-patching the worst-case
//! state before every attempt:
//! - send: 3 1Click keys with the signer last (intents.rs:14), 16 destinations at their field
//!   bounds with ours last (:11-13), 128 device + 512 owner used-quote entries (:32, :45; the
//!   device list full but one expired, so the send prunes and writes all 128), a 2,048-byte signed
//!   quote (:18), 256 seen ids of 64 bytes, one expired (policy.rs:9-10), a 64-byte order id;
//! - wrap: the escrow sweep's own worst case (chain/store.rs: 16 expired funded routes with their
//!   escrowed fees, paid in one transfer, + 32 Held listed: MAX_OPEN_ROUTES + MAX_HELD_LISTED,
//!   64-byte ids, the 16 in `rp`) and the same 256 seen ids;
//! - each against a baseline account (1 key, 1 destination, empty lists, the live 892-byte quote).
//!
//! The margin rule needs measured worst case + 10 TGas ≤ the attach.
use ed25519_dalek::{Signer, SigningKey};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{AccountDetailsPatch, Gas};
use near_workspaces::AccountId;
use serde_json::{json, Map, Value};
use std::cell::Cell;

const MANAGER: &str = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
const SOL: &str = "nep141:sol-5ce3bf3a31af18be40ba30f721101b4341690186.omft.near";
const SOL_RCPT: &str = "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM";
const HOUR_NS: u64 = 3_600_000_000_000;
/// packages/trade limits.ts DEVICE_GAS_TGAS.withdraw_cross_chain, wrapGasTgas. On 1.7.0 the send is 95 (CTO 25 Nov
/// 13:38Z: on_intents_sent takes GAS_CALLBACK 22, so the caps case, 75.1 measured at 14, needs 83.1 + 10, up to 5; 90
/// at GAS_CALLBACK 14); limits.ts's 85 is 1.6.0's and goes per TA version in X70-38 (withdraw_cross_chain runs no
/// check_gas and no sweep, so GAS_OVERHEAD does not move it). The wrap on 1.7.0 is 45 (Phase 3: GAS_OVERHEAD 28 -> 26
/// lowers its floor, NearDeposit 3 + one action 5 <= prepaid - GAS_OVERHEAD, from 36 to 34; 34 + 10 = 44, up to 5 -> 45;
/// 50 at W24's 28, 40 at 19, WP5b Q-E); W20's sweep closes routes only on gas beyond that floor, so the caps case needs
/// no more for its closes. 1.6.0's stays 35. The clients' copy: packages/trade limits.ts wrapGasTgas for 1.7.0 (50 -> 45)
const SEND_TGAS: u64 = 95;
const WRAP_TGAS: u64 = 45;
/// the margin rule's headroom over the measured worst case
const MARGIN_TGAS: u64 = 10;
const STEP: u64 = 100_000_000_000; // 0.1 TGas
const FEE: u128 = NEAR / 1_000;

fn live_quote() -> Map<String, Value> {
    let v: Vec<Value> =
        serde_json::from_str(include_str!("../../trading-account/tests/fixtures/oneclick_quotes.json"))
            .unwrap();
    let q = v.into_iter().find(|v| v["name"] == "quote-live-wd-intents").unwrap();
    serde_json::from_str::<Value>(q["signed_quote"].as_str().unwrap()).unwrap().as_object().unwrap().clone()
}

/// SDK stableStringify (sorted keys, compact) of a flat object.
fn stable(m: &Map<String, Value>) -> String {
    let mut ks: Vec<&String> = m.keys().collect();
    ks.sort();
    let body: Vec<String> = ks
        .iter()
        .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), serde_json::to_string(&m[*k]).unwrap()))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn iso(ns: u64) -> String {
    let s = ns / 1_000_000_000;
    let z = (s / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let r = s % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", r / 3600, r / 60 % 60, r % 60)
}

fn signer() -> SigningKey {
    SigningKey::from_bytes(&[7u8; 32])
}

fn pk(sk: &SigningKey) -> String {
    format!("ed25519:{}", bs58::encode(sk.verifying_key().to_bytes()).into_string())
}

fn sign(s: &str) -> String {
    use sha2::Digest;
    let msg = bs58::encode(sha2::Sha256::digest(s.as_bytes())).into_string();
    format!("ed25519:{}", bs58::encode(signer().sign(msg.as_bytes()).to_bytes()).into_string())
}

/// `s` padded with `c` to `n` bytes
fn pad(s: &str, c: char, n: usize) -> String {
    format!("{s}{}", c.to_string().repeat(n - s.len()))
}

fn borsh_str(v: &mut Vec<u8>, s: &str) {
    v.extend((s.len() as u32).to_le_bytes());
    v.extend(s.as_bytes());
}

/// SeenOrders at MAX_SEEN_ORDERS: 256 ids of MAX_ORDER_ID_LEN bytes, the first expired (so the
/// next insert prunes it and writes 256 again).
fn seen_worst(now: u64) -> Vec<u8> {
    let mut v = 256u32.to_le_bytes().to_vec();
    for i in 0..256u64 {
        borsh_str(&mut v, &format!("s{i:063}"));
        v.extend(if i == 0 { 0 } else { now + 10 * HOUR_NS }.to_le_bytes());
    }
    v
}

/// A used-quote list (`qs` / `qo`): `n` entries, the first expired when `one_expired`.
fn quotes_worst(n: usize, tag: u8, now: u64, one_expired: bool) -> Vec<u8> {
    let mut v = (n as u32).to_le_bytes().to_vec();
    for i in 0..n {
        let mut k = [tag; 32];
        k[..4].copy_from_slice(&(i as u32).to_be_bytes());
        v.extend(k);
        v.extend(if one_expired && i == 0 { 0 } else { now + 100 * HOUR_NS }.to_le_bytes());
    }
    v
}

/// chain/store.rs `Route` (borsh, field order of the struct): an IntentsBuy with a continuation,
/// 64-char names; Funded and long expired (deadlines at 1 ns), or Held.
fn route(held: bool, origin: &str) -> Vec<u8> {
    let mut v = vec![0u8]; // RouteKind::IntentsBuy
    let name = |p: &str| pad(p, 'q', 64 - ".near".len()) + ".near";
    borsh_str(&mut v, &name("zec"));
    borsh_str(&mut v, origin);
    borsh_str(&mut v, &"ab".repeat(32));
    for x in [NEAR / 10, NEAR / 10, 990, 1000] {
        v.extend(x.to_le_bytes()); // funded, quote_amount, q_min, q_quoted
    }
    v.extend(100u16.to_le_bytes()); // slippage_bps
    v.extend(if held { 0 } else { FEE }.to_le_bytes()); // fee_escrow
    v.push(1); // cont: Some(ContTerms)
    borsh_str(&mut v, &name("meme"));
    v.extend(2u32.to_le_bytes());
    borsh_str(&mut v, &name("dexa"));
    borsh_str(&mut v, &name("dexb"));
    v.extend(1u128.to_le_bytes()); // min_final
    v.extend(1u64.to_le_bytes()); // cont_deadline_ns
    v.extend(1u64.to_le_bytes()); // quote_deadline_ns
    v.extend(0u128.to_le_bytes()); // credited
    v.extend(0u128.to_le_bytes()); // spent
    v.push(if held { 3 } else { 0 }); // RouteState::Held / Funded
    v.extend((1u64 << 63).to_le_bytes()); // cont_id
    v.push(0); // pending
    v.extend(0u64.to_le_bytes()); // pending_height
    v
}

/// The offset where STATE's last field (`seen_orders`) starts, checked: from there it decodes as
/// a SeenOrders that ends exactly at the end.
fn seen_at(raw: &[u8], at: usize) -> bool {
    let u32_at = |p: usize| raw.get(p..p + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let Some(n) = u32_at(at) else { return false };
    let mut p = at + 4;
    for _ in 0..n {
        let Some(l) = u32_at(p) else { return false };
        p += 4 + l + 8;
    }
    p == raw.len()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Case {
    SendBase,
    SendCaps,
    WrapBase,
    WrapCaps,
}

struct Bench<'a> {
    env: &'a Env,
    base: User,
    caps: User,
    /// the caps account's STATE before `seen_orders` (its last field), read before any patch: the
    /// fields before it don't change size, and the patched state is past view_state's size limit
    head: Vec<u8>,
    n: Cell<u64>,
}

impl Bench<'_> {
    fn user(&self, c: Case) -> &User {
        if matches!(c, Case::SendBase | Case::WrapBase) {
            &self.base
        } else {
            &self.caps
        }
    }

    async fn patch(&self, k: &[u8], v: &[u8]) -> anyhow::Result<()> {
        Ok(self.env.worker.patch_state(&self.caps.account, k, v).await?)
    }

    /// The worst-case state of a caps case, written again before every attempt.
    async fn prepare(&self, c: Case) -> anyhow::Result<()> {
        if !matches!(c, Case::SendCaps | Case::WrapCaps) {
            return Ok(());
        }
        let now = self.env.now_ns().await?;
        let mut s = self.head.clone();
        s.extend(seen_worst(now));
        self.patch(b"STATE", &s).await?;
        if c == Case::SendCaps {
            self.patch(b"qs", &quotes_worst(128, 0xaa, now, true)).await?;
            self.patch(b"qo", &quotes_worst(512, 0xbb, now, false)).await?;
        } else {
            let mut idx = 48u32.to_le_bytes().to_vec();
            let origin = self.env.wrap.id().to_string();
            // `rp` (chain/store.rs K_ROUTE_FLIGHT), the listed Funded / Pulled routes as (id, until, pending height)
            // in `ri` order, as save_route keeps it: the sweep drops the ids it closes from it. Each Funded route here
            // expires at max(1, min(1, 1 + 168 h)) + ROUTE_EXPIRY_GRACE_NS 24 h (`Route::expires_at`), not pending
            let mut rp: Vec<(String, u64, Option<u64>)> = vec![];
            for i in 0..48 {
                let held = i < 32;
                let id = format!("{}{i:063}", if held { 'h' } else { 'x' });
                borsh_str(&mut idx, &id);
                self.patch(&[b"rt".as_slice(), id.as_bytes()].concat(), &route(held, &origin)).await?;
                if !held {
                    rp.push((id.clone(), 1 + 24 * HOUR_NS, None));
                    let mut spend = 0u64.to_le_bytes().to_vec();
                    spend.extend((NEAR / 10).to_le_bytes());
                    spend.extend(FEE.to_le_bytes());
                    self.patch(&[b"rs".as_slice(), id.as_bytes()].concat(), &spend).await?;
                }
            }
            self.patch(b"ri", &idx).await?;
            self.patch(b"rp", &borsh::to_vec(&rp)?).await?;
            self.patch(b"fe", &(16 * FEE).to_le_bytes()).await?;
        }
        // sandbox_patch_state applies on the next block; advance once so run() never reads pre-patch STATE
        self.env.worker.fast_forward(1).await?;
        Ok(())
    }

    async fn run(&self, c: Case, gas: u64) -> anyhow::Result<ExecutionFinalResult> {
        let u = self.user(c);
        let n = self.n.get() + 1;
        self.n.set(n);
        let now = self.env.now_ns().await?;
        let id = format!("z{n:063}");
        let exp = (now + 60_000_000_000).to_string();
        let call = u.device.call(
            &u.account,
            if matches!(c, Case::SendBase | Case::SendCaps) { "withdraw_cross_chain" } else { "execute" },
        );
        let args = match c {
            Case::SendBase | Case::SendCaps => {
                let caps = c == Case::SendCaps;
                let amount = NEAR / 100;
                let mut m = live_quote();
                m["refundTo"] = u.account.to_string().into();
                m["refundType"] = "ORIGIN_CHAIN".into();
                m["amount"] = amount.to_string().into();
                m["amountIn"] = amount.to_string().into();
                m["depositAddress"] = format!("cc{n:062x}").into();
                m["deadline"] = iso(now + HOUR_NS).into();
                m["timestamp"] = iso(now).into();
                if caps {
                    m["recipient"] = pad(SOL_RCPT, 'x', 128).into();
                    m.insert("referral".into(), "".into());
                    let len = stable(&m).len();
                    m["referral"] = "r".repeat(2048 - len).into();
                }
                let q = stable(&m);
                assert_eq!(q.len() == 2048, caps, "{c:?} quote {} bytes", q.len());
                json!({"dest_id": if caps { 15 } else { 0 }, "token": self.env.wrap.id(), "amount": amount.to_string(),
                    "signed_quote": q, "signature": sign(&q), "client_order_id": id, "expires_at_ns": exp})
            }
            Case::WrapBase | Case::WrapCaps => {
                let amount = (NEAR / 1_000).to_string();
                json!({"ops": [{"NearDeposit": {"amount": amount}}], "client_order_id": id, "expires_at_ns": exp,
                    "max_in_yocto": amount})
            }
        };
        Ok(call.args_json(args).gas(Gas::from_gas(gas)).transact().await?)
    }

    /// Ok(true): filled, as it should; Ok(false): the attach was short; Err: anything else.
    async fn attempt(&self, c: Case, gas: u64) -> anyhow::Result<bool> {
        self.prepare(c).await?;
        let r = self.run(c, gas).await?;
        if r.is_success() && r.receipt_failures().is_empty() {
            let logs = r.logs().join("\n");
            match c {
                Case::SendBase | Case::SendCaps => {
                    assert!(logs.contains("\"used\":\"10000000000000000000000\""), "{c:?}: {logs}")
                }
                // v1.7 (C70-05, inventory: "one aggregate `routes_expired` event plus a bounded
                // sweep"); W20 (CTO 25 Nov 13:38Z): the sweep closes only on gas beyond the execute's keep (its ops'
                // gas + GAS_OVERHEAD), so an attach near the floor closes none and a larger one some or all of the
                // 16: at most one event, whose closes and `remaining` account for all 16, never one per route
                Case::WrapCaps => {
                    let ev = logs
                        .lines()
                        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
                        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                        .filter(|v| v["event"] == "routes_expired")
                        .collect::<Vec<_>>();
                    assert!(ev.len() <= 1, "{logs}");
                    if let Some(e) = ev.first() {
                        let count = e["data"]["count"].as_u64().expect("count");
                        assert_eq!(count + e["data"]["remaining"].as_u64().expect("remaining"), 16, "{logs}");
                        assert_eq!(e["data"]["ids"].as_array().map(Vec::len), Some(count as usize), "{logs}");
                    }
                    assert_eq!(logs.matches("\"event\":\"route_expired\"").count(), 0, "{logs}")
                }
                Case::WrapBase => {}
            }
            return Ok(true);
        }
        let f = format!("{:?}", r.failures());
        // out of gas, or under the contract's own floor (execute: E_GAS, policy.rs:112-114)
        let e_gas = f
            .match_indices("panicked: E_GAS")
            .any(|(i, p)| !f[i + p.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
        if f.contains("Exceeded the prepaid gas") || f.contains("GasExceeded") || e_gas {
            return Ok(false);
        }
        anyhow::bail!("{c:?} at {gas} gas: {}", &f[..f.len().min(1500)])
    }

    /// The smallest attach (0.1 TGas steps) that fills: `lo` fails, `hi` fills.
    async fn need(&self, c: Case, lo: u64, hi: u64) -> anyhow::Result<u64> {
        let (mut lo, mut hi) = (lo * TGAS, hi * TGAS);
        assert!(self.attempt(c, hi).await?, "{c:?} fails at {hi}");
        assert!(!self.attempt(c, lo).await?, "{c:?} fills at {lo}");
        while hi - lo > STEP {
            let mid = (lo + hi) / 2 / STEP * STEP;
            let mid = if mid <= lo { lo + STEP } else { mid };
            if self.attempt(c, mid).await? {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Ok(hi)
    }
}

async fn setup_user(
    env: &Env,
    intents: &AccountId,
    name: &str,
    keys: Vec<String>,
    dests: Vec<Value>,
) -> anyhow::Result<User> {
    let u = env.user(name, 8 * NEAR, (5 * NEAR, 5 * NEAR)).await?;
    let owner = |m: &'static str, a: Value| {
        u.owner
            .call(&u.account, m)
            .args_json(a)
            .deposit(near_workspaces::types::NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
    };
    ok(owner(
        "owner_set_oneclick_config",
        json!({"keys": keys, "max_slippage_bps": 300, "intents": intents}),
    )
    .await?)?;
    for d in dests {
        ok(owner("owner_add_withdraw_destination", d).await?)?;
    }
    ok(env
        .exec(&u.device, &u.account, json!([{"NearDeposit": {"amount": NEAR.to_string()}}]), "wrap", NEAR)
        .await?)?;
    Ok(u)
}

#[tokio::test]
async fn cross_send_gas_at_the_contract_caps() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let intents = install_mainnet(&env.worker, "intents.near").await?;
    ok(intents
        .call("new")
        .args_json(json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()}, "roles": {}}}))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": intents.id()}))
        .deposit(near_workspaces::types::NearToken::from_millinear(125))
        .transact()
        .await?)?;
    let sol = |label: &str, rcpt: &str| json!({"label": label, "asset": SOL, "recipient": rcpt, "recipient_type": "DESTINATION_CHAIN"});
    let base = setup_user(&env, intents.id(), "gb", vec![pk(&signer())], vec![sol("sol", SOL_RCPT)]).await?;
    // 15 destinations at their field bounds, ours last (16 = MAX_DESTS)
    let mut dests: Vec<Value> = (0..15)
        .map(|i| {
            json!({"label": pad(&format!("d{i}"), 'l', 32), "asset": pad(&format!("nep141:a{i}"), 'a', 128),
                "recipient": pad(&format!("r{i}"), 'r', 128), "recipient_type": "INTENTS"})
        })
        .collect();
    dests.push(sol(&pad("sol", 'l', 32), &pad(SOL_RCPT, 'x', 128)));
    let other = pk(&SigningKey::from_bytes(&[9u8; 32]));
    let caps =
        setup_user(&env, intents.id(), "gc", vec![MANAGER.into(), other, pk(&signer())], dests).await?;
    // the caps account's one device call so far: its wrap, seen_orders = [("wrap", exp)]
    let raw = env.worker.view_state(&caps.account).await?.get(b"STATE".as_slice()).expect("STATE").clone();
    let prefix = raw.len() - (4 + 4 + 4 + 8);
    assert_eq!(&raw[prefix..prefix + 12], [&1u32.to_le_bytes()[..], &4u32.to_le_bytes(), b"wrap"].concat());
    assert!(seen_at(&raw, prefix), "STATE layout: seen_orders at {prefix}");
    let head = raw[..prefix].to_vec();
    eprintln!("cross_gas_caps: STATE prefix {prefix} of {}", raw.len());
    // destinations activate 1 h after the add
    let ready = env.now_ns().await? + HOUR_NS + 60_000_000_000;
    while env.now_ns().await? < ready {
        env.worker.fast_forward(2_000).await?;
    }
    eprintln!("cross_gas_caps: accounts ready, destinations active");
    // patched records don't count in the account's storage_usage; without room for them the first
    // overwrite underflows it and the node stops (InconsistentState). 300 KB > every record below
    env.worker
        .patch(&caps.account)
        .account_from_current(|a| {
            let used = a.storage_usage;
            let mut p = AccountDetailsPatch::from(a);
            p.storage_usage = Some(used + 300_000);
            p
        })
        .transact()
        .await?;
    let b = Bench { env: &env, base, caps, head, n: Cell::new(0) };

    // the patched routes decode as the contract's own Route (get_routes reads every record)
    b.prepare(Case::WrapCaps).await?;
    let routes: Vec<Value> = env.worker.view(&b.caps.account, "get_routes").await?.json()?;
    assert_eq!(routes.len(), 48);
    assert_eq!(routes.iter().filter(|r| r[1]["state"] == "Held").count(), 32);

    let mut rows = vec![];
    for (c, lo, hi, attach) in [
        (Case::SendBase, 60, 100, SEND_TGAS),
        (Case::SendCaps, 60, 100, SEND_TGAS),
        (Case::WrapBase, 3, 60, WRAP_TGAS),
        (Case::WrapCaps, 3, 60, WRAP_TGAS),
    ] {
        let need = b.need(c, lo, hi).await?;
        eprintln!("cross_gas_caps: {c:?} needs {:.1} TGas", need as f64 / 1e12);
        // what each receipt burns at the attach the client signs
        b.prepare(c).await?;
        let r = b.run(c, attach * TGAS).await?;
        let r = okr(r)?;
        let burnt: Vec<String> = gas_by_receipt(&r).iter().map(|(e, g)| format!("{e} {g:.3}")).collect();
        rows.push((c, need, attach, burnt));
    }
    println!("case | smallest attach that fills (TGas) | + {MARGIN_TGAS} | attach | burnt per receipt at the attach");
    for (c, need, attach, burnt) in &rows {
        let need_t = *need as f64 / 1e12;
        println!(
            "{c:?} | {need_t:.1} | {:.1} | {attach} | {}",
            need_t + MARGIN_TGAS as f64,
            burnt.join(", ")
        );
    }
    for (c, need, attach, _) in &rows {
        assert!(
            need + MARGIN_TGAS * TGAS <= attach * TGAS,
            "{c:?}: {need} + {MARGIN_TGAS} TGas > {attach} TGas"
        );
    }
    // each attach is its rule's own number (CTO 25 Nov 02:40Z: never carried over): the worst of its cases' smallest
    // filling attach + MARGIN_TGAS, up to the next 5 TGas, so a re-measure that moves it either way moves the constant
    for attach in [SEND_TGAS, WRAP_TGAS] {
        let worst = rows.iter().filter(|r| r.2 == attach).map(|r| r.1).max().unwrap_or(0);
        let rule = (worst + MARGIN_TGAS * TGAS).div_ceil(5 * TGAS) * 5;
        assert_eq!(
            attach, rule,
            "attach {attach} TGas is not its rule's {rule} (worst {worst} gas + {MARGIN_TGAS})"
        );
    }
    Ok(())
}
