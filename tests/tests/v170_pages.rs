//! C70-77 + C70-44 (factory 1.4.0 config pages, trading-account 1.7.0; docs/contracts/ta-170-config-pages.md §1-§3,
//! §5.2), end to end on the final wasm:
//! - `m7_refusal_follows_the_key_across_a_relayer_gen`: a relayer key the platform refused at generation 1 stays
//!   refused on an account rebased to generation 2 (the factory's `rebase_refusals` carries the refusal to the key's
//!   slot in the new generation, mutant M7);
//! - `worst_read_all_pages_attach`: the all-pages sync's attach (rule B, CTO 25 Nov 03:10Z; Phase 3 resolved <= 500)
//!   over every row that sizes it, both shapes on their own sandboxes at once: ta-chain-gas.json's 1.7.0
//!   SYNC_ALL_PAGES_TGAS is ceil(2 x the worst callback burn + the fixed part) over all 8 rows, at most 500
//!   (docs/facts A3). The shapes:
//!   - `worst_read_real_factory`: a sync of all 20 pages from the real factory with the restriction set at R, every
//!     overlay page near P and the narrowing pages at N_INIT (as far as the factory's own bounds let a config go),
//!     fresh and steady, deposit 0 and 5 N;
//!   - `worst_read_reachable_bytes`: the byte-max read a real factory accepts (every relayer and overlay page at P,
//!     the overlay entries plannable), fresh and steady, deposit 0 and 5 N;
//! - `worst_read_every_page_at_p`: the literal ceiling a factory can't publish (every page near P, R full), served
//!   by the paged mock, so the callback's budget is measured past anything real;
//! - `g5_restrict_only_at_r_real_factory` (G5 / G2, doc §A): the restrictions read (`pages: []`) at R full on the real
//!   factory lands within MIN_SYNC_GAS on a fresh account and on one whose `pc` is near MAX_PC_BYTES;
//! - `g1_sync_units_full_pc` (G1, doc §A.2 b): the units an account converges by (the 8 overlay pages as a `gen` bump,
//!   one page, the 4 relayer pages as a `gen` bump) each land within SYNC_GAS 300 on a full `pc` with R full.
//!
//!   cargo test --test v170_pages -- --nocapture
use integration_tests::pages::{self, Pages};
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId};
use serde_json::{json, Value};

async fn admin(env: &Env, method: &str, args: Value) -> anyhow::Result<ExecutionFinalResult> {
    Ok(env
        .admin
        .call(env.factory.id(), method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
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

/// A sync of `asked` (None: every page) at 300 TGas with `deposit`.
async fn sync(
    by: &Account,
    u: &User,
    deposit: u128,
    asked: Option<&[&str]>,
) -> anyhow::Result<ExecutionFinalResult> {
    sync_at(by, u, deposit, asked, 300).await
}

/// `sync` with `tgas` attached.
async fn sync_at(
    by: &Account,
    u: &User,
    deposit: u128,
    asked: Option<&[&str]>,
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    let c = by.call(&u.account, "sync_platform_config");
    let c = match asked {
        Some(a) => c.args_json(json!({ "pages": a })),
        None => c,
    };
    Ok(c.deposit(NearToken::from_yoctonear(deposit)).gas(Gas::from_tgas(tgas)).transact().await?)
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

/// The automation (relayer) key of `u`, installed by its owner.
async fn relayer_of(env: &Env, u: &User) -> anyhow::Result<Account> {
    let sk = SecretKey::from_random(KeyType::ED25519);
    ok(owner_do(
        u,
        "owner_set_automation_key",
        json!({"public_key": sk.public_key(), "allowance": NEAR.to_string()}),
        50,
    )
    .await?)?;
    Ok(Account::from_secret_key(u.account.clone(), sk, &env.worker))
}

async fn place_buy(env: &Env, u: &User, amount: u128) -> anyhow::Result<u64> {
    let exp = env.now_ns().await? + 3_600_000_000_000;
    let r = okr(u
        .device
        .call(&u.account, "place_order")
        .args_json(json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": amount.to_string(),
            "min_out": "1", "trigger_meta": "{\"kind\":\"limit\"}", "expires_at_ns": exp.to_string(), "dexes": [env.rhea.id()]}))
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    Ok(r.json::<String>()?.parse()?)
}

/// A relayer fire of order `id` through Rhea: "filled", or the contract's panic code.
async fn fire(env: &Env, by: &Account, u: &User, id: u64, amount: u128) -> anyhow::Result<String> {
    let r = by
        .call(&u.account, "execute_order")
        .args_json(json!({"order_id": id.to_string(), "ops": env.buy_ops(amount, 1, true), "revision": "0"}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    Ok(match r.clone().into_result() {
        Ok(_) if r.logs().iter().any(|l| l.contains("order_filled")) => "filled".to_string(),
        Ok(_) => format!("no fill: {:?}", r.logs()),
        Err(e) => format!("{e:?}")
            .split("Smart contract panicked: ")
            .nth(1)
            .unwrap_or("?")
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || *c == '_')
            .collect(),
    })
}

/// The active relayer refusal of `key` as `get_platform_pages` serves it (every read carries the restriction set).
async fn refusal_of(env: &Env, key: &str) -> anyhow::Result<Value> {
    let v: Value = env
        .worker
        .view(env.factory.id(), "get_platform_pages")
        .args_json(json!({"pages": []}))
        .await?
        .json()?;
    Ok(v["restrict"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["relayer"]["key"] == key)
        .map(|r| r["relayer"].clone())
        .unwrap_or(Value::Null))
}

/// M7 (C70-44 §3.3, the factory's `rebase_refusals`): relayer key K is listed at generation 1 (slot 40) and installed
/// on an account as its automation key; the platform refuses K and the account applies it (K's fire refused). The
/// platform starts generation 2 on all 4 relayer pages, listing another key L at 32 and not K. The factory carries
/// the refusal to K's slot in generation 2 (the lowest free addition slot, 33, bound to K); the account rebases at
/// the sync that reads every relayer page and K's fire is still refused on chain. Red with the carry branch
/// reverted (`None => continue`): the refusal stays at generation 1 slot 40, binds nothing on the rebased account
/// (`other_gen`) and K fires.
#[tokio::test]
async fn m7_refusal_follows_the_key_across_a_relayer_gen() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("m7", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    assert_eq!(st["allocated"], true, "allocated at create");
    let stranger = sub(&env.root, "m7-s", 10 * NEAR).await?;
    let relayer = relayer_of(&env, &u).await?;
    let k = relayer.secret_key().public_key().to_string();
    let amount = NEAR / 10;
    let ids = [place_buy(&env, &u, amount).await?, place_buy(&env, &u, amount).await?];

    // generation 1: K at slot 40; the platform refuses it
    let g1 = json!({"gen": 1, "keys": [{"idx": 40, "key": k}]}).to_string();
    ok(admin(&env, "set_platform_config", json!({"pages": {"relayer:0": g1}})).await?)?;
    ok(sync(&stranger, &u, NEAR / 10, None).await?)?;
    ok(admin(&env, "restrict_platform", json!({"items": [{"relayer": {"key": k, "refused": true}}]}))
        .await?)?;
    let r1 = refusal_of(&env, &k).await?;
    ok(sync(&stranger, &u, 0, None).await?)?;
    let st1: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    let fire1 = fire(&env, &relayer, &u, ids[0], amount).await?;

    // generation 2 on every relayer page: L at 32, K not listed
    let l = SecretKey::from_random(KeyType::ED25519).public_key().to_string();
    let mut g2 = serde_json::Map::new();
    g2.insert("relayer:0".into(), json!(json!({"gen": 2, "keys": [{"idx": 32, "key": l}]}).to_string()));
    for p in 1..4 {
        g2.insert(format!("relayer:{p}"), json!(json!({"gen": 2, "keys": []}).to_string()));
    }
    let set = okr(admin(&env, "set_platform_config", json!({"pages": g2})).await?)?;
    println!("gen-2 set: {:?}", events(&set, "platform_config_set"));
    let r2 = refusal_of(&env, &k).await?;
    let table: Value = env
        .worker
        .view(env.factory.id(), "get_platform_index")
        .args_json(json!({"table": "relayer"}))
        .await?
        .json()?;
    let s2 = okr(sync(&stranger, &u, NEAR / 10, None).await?)?;
    let st2: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    let fire2 = fire(&env, &relayer, &u, ids[1], amount).await?;

    println!("M7 refusal at gen 1: {r1}");
    println!("M7 refusal after the gen-2 set: {r2}; factory relayer table {table}");
    println!(
        "M7 account after gen 1: relayer_gen {} keys_refused {}; after gen 2: relayer_gen {} keys_refused {}; gen-2 sync {:?}",
        st1["relayer_gen"],
        st1["restrictions"]["keys_refused"],
        st2["relayer_gen"],
        st2["restrictions"]["keys_refused"],
        events(&s2, "config_synced")
    );
    println!("M7 K's fire at gen 1: {fire1}; at gen 2: {fire2}");
    let slot = r2["idx"].as_u64().unwrap_or(0);
    let got = (
        (r1["gen"].clone(), r1["idx"].clone()),
        fire1.clone(),
        (r2["gen"].clone(), slot),
        st2["relayer_gen"].clone(),
        st2["restrictions"]["keys_refused"].as_array().is_some_and(|a| a.contains(&json!(slot))),
        fire2.clone(),
    );
    let want = (
        (json!(1), json!(40)),
        "E_KEY_REFUSED".to_string(),
        // the lowest addition slot generation 2 doesn't list (L holds 32)
        (json!(2), 33u64),
        json!(2),
        true,
        "E_KEY_REFUSED".to_string(),
    );
    assert_eq!(
        got, want,
        "M7: (gen-1 refusal, gen-1 fire, gen-2 refusal, account gen, slot refused, gen-2 fire)"
    );
    assert!(
        table["items"].as_array().unwrap().iter().any(|e| e == &json!([33, k])) && table["gen"] == 2,
        "the free slot is bound to K in generation 2: {table}"
    );
    Ok(())
}

// ------------------------------------------------------------------------------------------------ the worst read

fn ed(i: u32) -> String {
    let mut b = [0x5au8; 32];
    b[..4].copy_from_slice(&i.to_le_bytes());
    format!("ed25519:{}", bs58::encode(b).into_string())
}

fn secp(i: u32) -> String {
    let mut b = [0x3cu8; 64];
    b[..4].copy_from_slice(&i.to_le_bytes());
    format!("secp256k1:{}", bs58::encode(b).into_string())
}

/// An overlay page `venues:k` of 28 entries (RheaDcl, a token rule), each padded with an advisory `code_hash` (never
/// read on chain, never counted in the account's bytes) so the page is `target` bytes as P counts it, give or take
/// one entry's rounding.
fn overlay_page(k: u64, gen: u32, target: usize) -> String {
    overlay_page_o(k, gen, target, true)
}

/// `overlay_page` with every entry's `orderable` set to `orderable`.
fn overlay_page_o(k: u64, gen: u32, target: usize, orderable: bool) -> String {
    let entry = |i: u64, pad: usize| {
        json!({"id": format!("ov{i:03}.near"), "idx": i, "family": "RheaDcl", "orderable": orderable,
            "token_rule": {"under": ["tkn.near"], "exact": []}, "code_hash": "h".repeat(pad)})
    };
    let build = |pad: usize| {
        let es: Vec<Value> = (28 * k..28 * k + 28).map(|i| entry(i, pad)).collect();
        json!({"gen": gen, "entries": es}).to_string()
    };
    let base = pages::page_bytes(&build(0));
    build(target.saturating_sub(base) / 28)
}

/// The restriction set the worst reads carry: relayer refusals at `slots` (by published slot, generation `gen`),
/// the 16 venue patch slots on Rhea, then feature switch-offs, until the next item would pass R.
fn restrict_at_r(env: &Env, slots: std::ops::Range<u32>, gen: u32) -> Value {
    let items = (0..16u32)
        .map(|i| json!({"at": "2", "venues": {"id": env.rhea.id(), "max_gas_tgas": 240 - i}}))
        .chain(slots.map(
            |s| json!({"at": "3", "relayer": {"key": ed(1_000 + s), "idx": s, "refused": true, "gen": gen}}),
        ))
        .chain((0..256u32).map(|b| json!({"at": "4", "features": {"bit": b, "on": false}})));
    let mut r: Vec<Value> = vec![];
    for it in items {
        r.push(it);
        if Value::Array(r.clone()).to_string().len() > pages::MAX_RESTRICT_BYTES {
            r.pop();
            break;
        }
    }
    Value::Array(r)
}

/// One sync's measure: the callback's and the view's (burnt, attached) TGas, and the failed receipts.
struct Measured {
    cb: (f64, f64),
    view: (f64, f64),
    failed: Vec<String>,
    /// `config_synced`'s mode, None when the sync emitted none (refused, or its callback failed)
    mode: Option<Value>,
}

/// One sync's measure: the view's and the callback's burn against the gas each was attached, the read's bytes.
async fn measure(
    env: &Env,
    what: &str,
    r: &ExecutionFinalResult,
    by: &AccountId,
    read_bytes: usize,
) -> anyhow::Result<Measured> {
    let rows = pages::receipt_gas(env, r, by).await?;
    for (to, m, att, burnt) in &rows {
        println!("WORST {what}: {m} on {to}: burnt {burnt:.3} of {att:.3} TGas attached");
    }
    // the gas profile of a receipt past 50 TGas (the callback of a large read): what its burn is made of
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), by).await?;
    let t =
        |g: &Value| g.as_u64().or_else(|| g.as_str().and_then(|s| s.parse().ok())).unwrap_or(0) as f64 / 1e12;
    for o in st["receipts_outcome"].as_array().cloned().unwrap_or_default() {
        if t(&o["outcome"]["gas_burnt"]) < 50.0 {
            continue;
        }
        for p in o["outcome"]["metadata"]["gas_profile"].as_array().cloned().unwrap_or_default() {
            let g = t(&p["gas_used"]);
            if g >= 0.5 {
                println!("WORST {what}: PROFILE {} {g:.3}", p["cost"].as_str().unwrap_or(""));
            }
        }
    }
    let row = |m: &str| rows.iter().find(|x| x.1 == m).map(|x| (x.2, x.3)).unwrap_or((0.0, 0.0));
    // the sync's read (W2c: `get_platform_pages_gen`, the plain view's text at the account's generation)
    let (view_att, view_burnt) = row("get_platform_pages_gen");
    let (cb_att, cb_burnt) = row("on_platform_pages");
    let refused = events(r, "config_sync_refused");
    let synced = events(r, "config_synced");
    let logs: usize = r
        .receipt_outcomes()
        .iter()
        .filter(|o| o.logs.iter().any(|l| l.contains("\"event\":\"config_")))
        .map(|o| o.logs.iter().map(|l| l.len()).sum::<usize>())
        .sum();
    println!(
        "WORST {what}: read {read_bytes} B; view {view_burnt:.3}/{view_att:.3} TGas; on_platform_pages {cb_burnt:.3}/{cb_att:.3} \
         TGas (target 100); logs {logs} B; failures {:?}; mode {:?}; refused {:?}",
        r.receipt_failures().len(),
        synced.first().map(|d| d["mode"].clone()),
        refused
    );
    assert!(logs < 16 * 1_024, "{what}: logs {logs} B");
    // a failed receipt is the row's finding: every figure is printed first, the caller asserts at the end
    let failed: Vec<String> = r
        .receipt_failures()
        .iter()
        .map(|o| format!("{what}: {} {:?}", o.executor_id, (*o).clone().into_result().err()))
        .collect();
    let mode = synced.first().map(|d| d["mode"].clone());
    Ok(Measured { cb: (cb_burnt, cb_att), view: (view_burnt, view_att), failed, mode })
}

/// Rule B (CTO 25 Nov 03:10Z; Phase 3 resolved <= 500): what a caller attaches to `sync_platform_config` naming
/// every page (or no argument), ta-chain-gas.json's 1.7.0 SYNC_ALL_PAGES_TGAS.
fn sync_all_tgas() -> u64 {
    ceiling::entry_tgas("SYNC_ALL_PAGES_TGAS")
}

/// One all-pages sync's row under rule B: (row, callback burn, fixed part, need).
type RuleB = (String, f64, f64, f64);

/// One all-pages sync's need under rule B: 2 x its callback's burn + the fixed part (the attach less the gas the
/// callback was given: the call's own burn and the view's reserve). Only a sync that landed has a need (a sync refused
/// burns less than one that applies; a callback out of gas burns what it was given): it emitted `config_synced`, and
/// the caller asserts `m.failed` is empty.
fn rule_b(what: &str, m: &Measured, attach: u64) -> RuleB {
    assert!(m.mode.is_some(), "{what}: no config_synced, so its burn is not an applied sync's");
    let fixed = attach as f64 - m.cb.1;
    let need = 2.0 * m.cb.0 + fixed;
    println!(
        "RULE B {what}: callback {:.3} of {:.3}; fixed {fixed:.3}; need {need:.3} of {attach}",
        m.cb.0, m.cb.1
    );
    (what.to_string(), m.cb.0, fixed, need)
}

/// Rule B over every row (ruling 4): the rule's number, ceil(2 x burn + fixed) at the row of the largest need, is at
/// most 500 TGas (above it is unverified: docs/facts/external-facts.md A3), and the file's SYNC_ALL_PAGES_TGAS is
/// that number.
fn assert_rule_b(rows: &[RuleB]) {
    let (what, burn, fixed, need) = rows.iter().max_by(|a, b| a.3.total_cmp(&b.3)).expect("rows");
    let rule = need.ceil() as u64;
    println!("RULE B: {} rows; worst {what}: ceil(2 x {burn:.3} + {fixed:.3}) = {rule}", rows.len());
    assert!(rule <= 500, "{what}: 2 x {burn:.3} + {fixed:.3} = {need:.3} TGas, past 500 (A3): rule A");
    assert_eq!(
        sync_all_tgas(),
        rule,
        "SYNC_ALL_PAGES_TGAS is not ceil(2 x {burn:.3} + {fixed:.3}) = {rule} ({what})"
    );
}

/// How a caller syncs every page (ruling 1-4), over every row that sizes it (ruling 3): the real factory's worst
/// read and the reachable byte-max read, each fresh and steady at deposit 0 and 5 N, on their own sandboxes at once;
/// the 8 rows' rule B number is SYNC_ALL_PAGES_TGAS (`assert_rule_b`). The mock rows size nothing.
#[tokio::test]
async fn worst_read_all_pages_attach() -> anyhow::Result<()> {
    let (mut rows, reach) = tokio::try_join!(worst_read_real_factory(), worst_read_reachable_bytes())?;
    rows.extend(reach);
    assert_rule_b(&rows);
    Ok(())
}

/// `restrict_at_r`'s items published on the real factory (it fills each refusal's `gen` itself), in calls its gas
/// takes; the item past R is E_RESTRICT_SIZE. Returns how many it took.
async fn restrict_real(env: &Env, restrict: &Value) -> anyhow::Result<usize> {
    let items: Vec<Value> = restrict
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let (s, b) = x.as_object().unwrap().iter().find(|(k, _)| *k != "at").unwrap();
            let mut b = b.clone();
            if s == "relayer" {
                b.as_object_mut().unwrap().remove("gen");
            }
            json!({ s: b })
        })
        .collect();
    let mut added = 0;
    for c in items.chunks(40) {
        let r = admin(env, "restrict_platform", json!({ "items": c })).await?;
        if !r.is_success() {
            fails_with(&r, "E_RESTRICT_SIZE");
            for one in c {
                if !admin(env, "restrict_platform", json!({ "items": [one] })).await?.is_success() {
                    break;
                }
                added += 1;
            }
            break;
        }
        added += c.len();
    }
    Ok(added)
}

/// The worst read the real factory can publish (doc §5.2 G1 at all 20 pages): every overlay page near P (28 entries
/// padded with `code_hash`, their atoms within the factory's E_PC_SIZE), relayer additions to the rest of the
/// account's bound (P can't be reached by a relayer page: 56 keys), the narrowing pages at N_INIT, the restriction
/// set at R (relayer refusals by slot, venue patches, feature offs). A stranger's sync of all 20 pages at 300 TGas,
/// with no deposit (all three modes evaluated) and with a deposit: the view's and the callback's burn against their
/// attached gas, and the read's bytes. Then the steady re-sync (every row applied) at MEASURE_TGAS, at deposit 0 and
/// 5 N. Then rule A's units on a second account no sync has touched (`unit_rows`). Returns the four rows' rule B
/// needs and the unit rows (`worst_read_all_pages_attach`).
async fn worst_read_real_factory() -> anyhow::Result<Vec<RuleB>> {
    let env = Env::new_unbounded().await?;
    let u = env.user("worst", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "worst-s", 50 * NEAR).await?;
    let mut p: Pages = pages::PAGES.iter().map(|n| (n.to_string(), None)).collect();
    for k in 0..8u64 {
        p.insert(format!("venues:{k}"), Some(overlay_page(k, 1, pages::MAX_PAGE_BYTES - 64)));
    }
    // the narrowing pages at N_INIT: taxed templates (16 apply, the rest are read and refused `too_many`)
    let mut taxed: Vec<Value> = vec![];
    for i in 0.. {
        taxed.push(json!({"suffix": format!("tx{i:03}.near"), "kind": "Nearly", "view_gas_tgas": 5}));
        if pages::page_bytes(&Value::Array(taxed.clone()).to_string()) > pages::N_INIT {
            taxed.pop();
            break;
        }
    }
    p.insert("taxed".into(), Some(Value::Array(taxed).to_string()));
    // one page a call (a set names only the pages it changes; the others are kept)
    for (name, text) in p.iter().filter(|(_, t)| t.is_some()) {
        let r = admin(&env, "set_platform_config", json!({"pages": { name.clone(): text }})).await?;
        println!("WORST set {name}: {:.3} TGas", r.total_gas_burnt.as_gas() as f64 / 1e12);
        ok(r)?;
    }
    // relayer additions on the 4 relayer pages: as many as the account's bound (E_PC_SIZE) takes, from slot 32
    let mut n = 223u32;
    loop {
        let keys: Vec<Value> = (0..n).map(|i| json!({"idx": 32 + i, "key": secp(i)})).collect();
        let mut q = serde_json::Map::new();
        for k in 0..4usize {
            let chunk: Vec<Value> = keys.iter().skip(56 * k).take(56).cloned().collect();
            q.insert(format!("relayer:{k}"), json!(json!({"gen": 1, "keys": chunk}).to_string()));
        }
        let r = admin(&env, "set_platform_config", json!({ "pages": q })).await?;
        if r.is_success() {
            break;
        }
        let e = format!("{:?}", r.failures());
        assert!(e.contains("E_PC_SIZE"), "{n} additions: {e}");
        n -= 8;
    }
    let added = restrict_real(&env, &restrict_at_r(&env, (32 + n)..255, 1)).await?;
    let raw = env.worker.view(env.factory.id(), "get_platform_pages").args(pages::ask(&pages::PAGES)).await?;
    let read_bytes = raw.result.len();
    let v: Value = raw.json()?;
    // the factory's view as a call at 300 TGas: what a read of the first n pages burns, against the 5 + 1 per page
    // TGas the account attaches to it (VIEW_GAS_BASE, VIEW_GAS_PAGE)
    for n in [0usize, 1, 5, 10, 15, 20] {
        let names: Vec<&str> = pages::PAGES[..n].to_vec();
        let r = stranger
            .call(env.factory.id(), "get_platform_pages")
            .args(pages::ask(&names))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        let burnt = r
            .receipt_outcomes()
            .iter()
            .find(|o| o.executor_id == *env.factory.id())
            .map_or(0, |o| o.gas_burnt.as_gas());
        println!(
            "WORST real factory: get_platform_pages of {n} pages as a call: burnt {:.3} TGas, the account attaches {} \
             ({})",
            burnt as f64 / 1e12,
            5 + n,
            if r.is_success() { "ok" } else { "FAILED" }
        );
    }
    let sizes: Vec<String> = pages::PAGES
        .iter()
        .map(|n| format!("{n}:{}", v["pages"][*n].as_str().map_or(0, pages::page_bytes)))
        .collect();
    println!(
        "WORST real factory: {n} relayer additions, {added} restrictions ({} B of R {}), page bytes {sizes:?}",
        v["restrict"].to_string().len(),
        pages::MAX_RESTRICT_BYTES
    );
    let r = sync(&stranger, &u, 0, None).await?;
    let m = measure(&env, "real factory, deposit 0", &r, stranger.id(), read_bytes).await?;
    let mut need = vec![rule_b("real factory, fresh, deposit 0", &m, 300)];
    let ((worst, att), mut failed, mut views) = (m.cb, m.failed, vec![m.view]);
    let r = sync(&stranger, &u, 5 * NEAR, None).await?;
    let m = measure(&env, "real factory, deposit 5 N", &r, stranger.id(), read_bytes).await?;
    need.push(rule_b("real factory, fresh, deposit 5 N", &m, 300));
    let (full, f) = (m.cb.0, m.failed);
    views.push(m.view);
    failed.extend(f);
    // the same read again, every row applied (the steady shape), at the attach rule B names
    for (what, dep) in
        [("real factory, steady, deposit 0", 0), ("real factory, steady, deposit 5 N", 5 * NEAR)]
    {
        let r = sync_at(&stranger, &u, dep, None, sync_all_tgas()).await?;
        let m = measure(&env, what, &r, stranger.id(), read_bytes).await?;
        need.push(rule_b(what, &m, sync_all_tgas()));
        views.push(m.view);
        failed.extend(m.failed);
    }
    let pc = pc_bytes(&env, &u).await?;
    println!("WORST real factory: pc {pc} B of MAX_PC_BYTES {}; callback worst {worst:.3}, full {full:.3} of {att:.3} attached", pages::MAX_PC_BYTES);
    // the account's callback on this same read, served by the paged mock (its view costs a fraction of the
    // factory's), so the callback is measured even where the factory's view does not fit its gas
    let served: Pages =
        pages::PAGES.iter().map(|n| (n.to_string(), v["pages"][*n].as_str().map(String::from))).collect();
    let seq: u64 = v["seq"].as_str().unwrap_or("0").parse()?;
    pages::publish(&env.worker, env.factory.as_account(), seq, &served, &v["restrict"], &[]).await?;
    let r = sync(&stranger, &u, 0, None).await?;
    let m =
        measure(&env, "real factory's read via the mock, deposit 0", &r, stranger.id(), read_bytes).await?;
    let (m0, f) = (m.cb.0, m.failed);
    failed.extend(f);
    let r = sync(&stranger, &u, 5 * NEAR, None).await?;
    let m =
        measure(&env, "real factory's read via the mock, deposit 5 N", &r, stranger.id(), read_bytes).await?;
    let (m5, f) = (m.cb.0, m.failed);
    failed.extend(f);
    let pc = pc_bytes(&env, &u).await?;
    println!("WORST real factory's read via the mock: callback worst {m0:.3}, full {m5:.3} TGas; pc {pc} B");
    assert!(failed.is_empty(), "the worst publishable read does not land: {failed:?}");
    // G5 (doc §A.2 c): the real factory's view inside the sync, its result's data receipt included, within half the
    // view gas the account attaches
    // the sandbox's fee lines are mainnet's (the lead diffed `EXPERIMENTAL_protocol_config`, 18 Nov: every cost line
    // identical; only newer host functions and limits differ), so its burn is mainnet's
    for (burnt, att) in views {
        println!("WORST real factory view: {burnt:.3} TGas of {att:.3} attached");
        assert!(burnt <= att / 2.0, "the view burns {burnt:.3} TGas, past half of {att:.3}");
    }
    // every row above landed (`failed` is empty), so each callback burn is the need, not the gas it ran out of
    Ok(need)
}

/// The byte-max read a real factory accepts (W9's reachable worst): 223 relayer additions (the most), every relayer
/// page padded to P with whitespace (page_bytes counts it; neither side refuses it); each overlay page at P with as
/// many entries as E_PC_SIZE leaves beside them, with no token_rule, so each is plannable and the sync's overlap walk
/// (`machine::overlaps_older`) runs; padded by code_hash; the narrowing pages at N_INIT; R full (the venue patches,
/// the feature offs, then refusals of listed relayer keys: no slot is free). Fresh and steady, at
/// deposit 0 and 5 N, each at the attach rule B names: each lands and its view is within half its gas. Returns the
/// four rows' rule B needs (`worst_read_all_pages_attach`).
async fn worst_read_reachable_bytes() -> anyhow::Result<Vec<RuleB>> {
    let env = Env::new_unbounded().await?;
    let u = env.user("reach", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "reach-s", 50 * NEAR).await?;
    let target = pages::MAX_PAGE_BYTES - 64;
    let pad_to = |s: String| {
        let n = target.saturating_sub(pages::page_bytes(&s));
        format!("{}{}}}", &s[..s.len() - 1], " ".repeat(n))
    };
    let keys: Vec<Value> = (0..223u32).map(|i| json!({"idx": 32 + i, "key": secp(i)})).collect();
    let mut q = serde_json::Map::new();
    for k in 0..4usize {
        let chunk: Vec<Value> = keys.iter().skip(56 * k).take(56).cloned().collect();
        q.insert(format!("relayer:{k}"), json!(pad_to(json!({"gen": 1, "keys": chunk}).to_string())));
    }
    ok(admin(&env, "set_platform_config", json!({ "pages": q })).await?)?;
    let mut taxed: Vec<Value> = vec![];
    for i in 0.. {
        taxed.push(json!({"suffix": format!("tx{i:03}.near"), "kind": "Nearly", "view_gas_tgas": 5}));
        if pages::page_bytes(&Value::Array(taxed.clone()).to_string()) > pages::N_INIT {
            taxed.pop();
            break;
        }
    }
    ok(admin(&env, "set_platform_config", json!({"pages": {"taxed": Value::Array(taxed).to_string()}}))
        .await?)?;
    let page = |k: u64, n: u64| {
        if n == 0 {
            return pad_to(json!({"gen": 1, "entries": []}).to_string());
        }
        let entry = |i: u64, pad: usize| {
            json!({"id": format!("ov{i:03}.near"), "idx": i, "family": "RheaDcl", "orderable": true,
                "code_hash": "h".repeat(pad)})
        };
        let build = |pad: usize| {
            let es: Vec<Value> = (28 * k..28 * k + n).map(|i| entry(i, pad)).collect();
            json!({"gen": 1, "entries": es}).to_string()
        };
        build(target.saturating_sub(pages::page_bytes(&build(0))) / n as usize)
    };
    // once a page had to step down, the room is spent: the pages after it start at 0 (at most 28 failed sets)
    let (mut listed, mut start) = (vec![], 28u64);
    for k in 0..8u64 {
        let mut n = start;
        loop {
            let r =
                admin(&env, "set_platform_config", json!({"pages": { format!("venues:{k}"): page(k, n) }}))
                    .await?;
            if r.is_success() {
                break;
            }
            let e = format!("{:?}", r.failures());
            assert!(e.contains("E_PC_SIZE") && n > 0, "venues:{k} at {n} entries: {e}");
            n -= 1;
        }
        if n < start {
            start = 0;
        }
        listed.push(n);
    }
    let added = restrict_real(&env, &restrict_at_r(&env, 255..255, 1)).await?;
    // R's rest: every relayer slot holds an addition, so a relayer refusal names a listed key (the factory takes it at
    // that key's own slot, `check_body`), until the next would pass R
    let refuse: Vec<Value> =
        (0..223u32).map(|i| json!({"at": "3", "relayer": {"key": secp(i), "refused": true}})).collect();
    let added = added + restrict_real(&env, &Value::Array(refuse)).await?;
    let raw = env.worker.view(env.factory.id(), "get_platform_pages").args(pages::ask(&pages::PAGES)).await?;
    let read_bytes = raw.result.len();
    let v: Value = raw.json()?;
    let sizes: Vec<String> = pages::PAGES
        .iter()
        .map(|n| format!("{n}:{}", v["pages"][*n].as_str().map_or(0, pages::page_bytes)))
        .collect();
    println!(
        "REACH: read {read_bytes} B; overlay entries per page {listed:?}; {added} restrictions ({} B); page bytes {sizes:?}",
        v["restrict"].to_string().len()
    );
    let (mut need, mut failed) = (vec![], vec![]);
    for (what, dep) in [
        ("reachable, fresh, deposit 0", 0),
        ("reachable, fresh, deposit 5 N", 5 * NEAR),
        ("reachable, steady, deposit 0", 0),
        ("reachable, steady, deposit 5 N", 5 * NEAR),
    ] {
        let r = sync_at(&stranger, &u, dep, None, sync_all_tgas()).await?;
        let m = measure(&env, what, &r, stranger.id(), read_bytes).await?;
        need.push(rule_b(what, &m, sync_all_tgas()));
        assert!(
            m.view.0 <= m.view.1 / 2.0,
            "{what}: the view burns {:.3} TGas, past half of {:.3}",
            m.view.0,
            m.view.1
        );
        failed.extend(m.failed);
    }
    assert!(failed.is_empty(), "the reachable byte-max read does not land: {failed:?}");
    Ok(need)
}

/// The literal ceiling (doc §5.2 G1 past the factory's bounds): every one of the 20 pages near P and the restriction
/// set at R, served by the paged mock. No real factory publishes it (N_INIT bounds the narrowing pages as a group,
/// E_PC_SIZE the atoms, a relayer page holds 56 keys), so pages hold items the account reads and refuses. Measured
/// like the real one; the read stays within `max_read_bytes(20)`.
///
/// A printed measurement, not a gate (Q-A, CTO 24 Nov 03:39Z, ta-170-wp5b-layout.md §9; amendment A ruling 18 Nov,
/// ta-170-config-pages.md §A.2): whether it lands at 300 TGas is printed, never asserted. The read is unreachable: the
/// factory refuses the atoms past E_PC_SIZE at `set_platform_config` (factory/src/tests_v140.rs:1384 `r11_pc_bound`,
/// the publish of one entry past the room; :1398, the refill of a removed page past it), so the gates are the units
/// of amendment A (b) at their real worst (`worst_read_real_factory`, `g1_sync_units_full_pc`).
#[tokio::test]
async fn worst_read_every_page_at_p() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("ceil", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "ceil-s", 50 * NEAR).await?;
    let target = pages::MAX_PAGE_BYTES - 32;
    // a list page grown item by item to `target`
    let grow = |wrap: &dyn Fn(&Vec<Value>) -> String, item: &dyn Fn(u32) -> Value| {
        let mut l: Vec<Value> = vec![];
        for i in 0.. {
            l.push(item(i));
            if pages::page_bytes(&wrap(&l)) > target {
                l.pop();
                break;
            }
        }
        wrap(&l)
    };
    let mut p: Pages = Pages::new();
    p.insert(
        "venues".into(),
        Some(grow(&|l| Value::Array(l.clone()).to_string(), &|i| {
            json!({"id": format!("base{i:04}.near"), "max_gas_tgas": 200, "programs": ["slimedragon.near/xyk"]})
        })),
    );
    for k in 0..8u64 {
        p.insert(format!("venues:{k}"), Some(overlay_page(k, 1, target)));
    }
    p.insert(
        "taxed".into(),
        Some(grow(
            &|l| Value::Array(l.clone()).to_string(),
            &|i| json!({"suffix": format!("t{i:04}.near"), "kind": "Nearly", "view_gas_tgas": 5}),
        )),
    );
    let lim = grow(
        &|l| {
            let m: serde_json::Map<String, Value> =
                l.iter().map(|x| (x[0].as_str().unwrap().to_string(), x[1].clone())).collect();
            Value::Object(m).to_string()
        },
        &|i| json!([format!("unknown_limit_{i:04}"), "100"]),
    );
    p.insert("limits".into(), Some(lim));
    p.insert("features".into(), Some(grow(&|l| json!({ "off": l }).to_string(), &|i| json!(i))));
    p.insert(
        "fee".into(),
        Some(grow(&|l| json!({"fee_bps": 50, "fee_keys": l}).to_string(), &|i| json!(ed(i)))),
    );
    p.insert(
        "oneclick".into(),
        Some(grow(
            &|l| json!({"keys": l, "max_slippage_bps": 100, "max_loss_bps": 50}).to_string(),
            &|i| json!({"idx": i % 256, "key": ed(500 + i)}),
        )),
    );
    p.insert(
        "home".into(),
        Some(grow(&|l| json!({ "chains": l }).to_string(), &|i| json!(format!("c{i:04}")))),
    );
    p.insert(
        "cosign".into(),
        Some(grow(
            &|l| json!({"relayer": {"keys": l, "k": 2}}).to_string(),
            &|i| json!({"idx": i % 64, "key": ed(2_000 + i)}),
        )),
    );
    for k in 0..4u32 {
        let lo = 32 + 56 * k;
        p.insert(
            format!("relayer:{k}"),
            Some(grow(&|l| json!({"gen": 1, "keys": l}).to_string(), &|i| {
                // the page's own slots first, then entries out of its range (each refused alone, `bad_index`)
                json!({"idx": (lo + i) % 255, "key": secp(10_000 * (k + 1) + i)})
            })),
        );
    }
    let restrict = restrict_at_r(&env, 120..255, 1);
    let read = pages::read_text(1, &p, &restrict, &pages::PAGES);
    let max_read = 16 * 1_024 + 20 * (pages::MAX_PAGE_BYTES + 16) + 64;
    let sizes: Vec<String> = pages::PAGES
        .iter()
        .map(|n| format!("{n}:{}", p[*n].as_deref().map_or(0, pages::page_bytes)))
        .collect();
    println!(
        "CEILING: read {} B of max_read_bytes(20) {max_read}; restrict {} B; page bytes {sizes:?}",
        read.len(),
        restrict.to_string().len()
    );
    assert!(read.len() <= max_read);
    pages::publish(&env.worker, env.factory.as_account(), 1, &p, &restrict, &[]).await?;
    let r = sync(&stranger, &u, 0, None).await?;
    let m = measure(&env, "every page at P, deposit 0", &r, stranger.id(), read.len()).await?;
    let ((worst, att), mut failed) = (m.cb, m.failed);
    let r = sync(&stranger, &u, 5 * NEAR, None).await?;
    let m = measure(&env, "every page at P, deposit 5 N", &r, stranger.id(), read.len()).await?;
    let (full, f) = (m.cb.0, m.failed);
    failed.extend(f);
    println!("CEILING: callback worst {worst:.3}, full {full:.3} of {att:.3} TGas attached (target 100)");
    // what the callback needs: the same syncs with more gas attached than 300 (the sandbox takes past 300, as
    // `chain_tgas_170()` does)
    for tgas in [600u64, 1_000] {
        let r = sync_at(&stranger, &u, 0, None, tgas).await?;
        let m =
            measure(&env, &format!("every page at P, deposit 0, {tgas} TGas"), &r, stranger.id(), read.len())
                .await?;
        let ((w, a), f) = (m.cb, m.failed);
        let r = sync_at(&stranger, &u, 5 * NEAR, None, tgas).await?;
        let m = measure(
            &env,
            &format!("every page at P, deposit 5 N, {tgas} TGas"),
            &r,
            stranger.id(),
            read.len(),
        )
        .await?;
        let (fu, g) = (m.cb.0, m.failed);
        println!(
            "CEILING at {tgas} TGas: callback worst {w:.3}, full {fu:.3} of {a:.3} attached; lands: {}",
            f.is_empty() && g.is_empty()
        );
        if f.is_empty() && g.is_empty() {
            break;
        }
    }
    println!(
        "CEILING (Q-A: printed, not a gate): lands at 300 TGas: {}{}",
        failed.is_empty(),
        if failed.is_empty() { String::new() } else { format!(" ({failed:?})") }
    );
    Ok(())
}

// ------------------------------------------------------------------------------------------------ G5 / G1 (doc §A)

/// G7's overlay entry (v170_gas_needs.rs `typical`): a 64-char id, RheaDcl, orderable, one `under` rule id of `l`
/// chars.
fn typical(i: u64, l: usize) -> Value {
    json!({"id": format!("{}{i:03}.near", "v".repeat(56)), "idx": i, "family": "RheaDcl", "orderable": true,
        "token_rule": {"under": [format!("{}.near", "t".repeat(l - 5))], "exact": []}})
}

/// G7's fill: 224 `typical` overlay entries at generation 1, each page's rule id shortened until the factory's
/// E_PC_SIZE takes it.
async fn g7_fill(env: &Env) -> anyhow::Result<()> {
    for k in 0..8u64 {
        let mut l = 17;
        loop {
            let es: Vec<Value> = (28 * k..28 * k + 28).map(|i| typical(i, l)).collect();
            let text = json!({"gen": 1, "entries": es}).to_string();
            let r =
                admin(env, "set_platform_config", json!({"pages": { format!("venues:{k}"): text }})).await?;
            if r.is_success() {
                break;
            }
            let e = format!("{:?}", r.failures());
            assert!(e.contains("E_PC_SIZE") && l > 6, "venues:{k}: {e}");
            l -= 1;
        }
    }
    Ok(())
}

/// `names` applied on `u`, 2 pages a sync with 2 N at 300 TGas, each sync in full.
async fn apply_pages(by: &Account, u: &User, names: &[&str]) -> anyhow::Result<()> {
    for c in names.chunks(2) {
        let r = okr(sync(by, u, 2 * NEAR, Some(c)).await?)?;
        let mode = events(&r, "config_synced").first().map(|d| d["mode"].clone());
        assert_eq!(mode, Some(json!("full")), "{c:?}: {:?}", r.logs());
    }
    Ok(())
}

/// `pc`'s bytes, read by its key. On an `Env::new_unbounded` node: neard refuses `view_state` of an
/// account past `trie_viewer_state_size_limit` whatever the prefix, and a full listing's rows pass it.
async fn pc_bytes(env: &Env, u: &User) -> anyhow::Result<usize> {
    Ok(env.worker.view_state(&u.account).prefix(b"pc").await?.get(b"pc".as_slice()).map_or(0, |v| v.len()))
}

/// G5 / G2 (doc §A.1 G5, §A.2 b and c; the security row): the platform's brake on the real factory at R full. Two
/// accounts made before any restriction: a fresh one (`pc` its allocation) and one whose `pc` is near MAX_PC_BYTES
/// (G7's fill, applied 2 pages a sync with 2 N). Both are at the factory's relayer generation 1 (the 4 relayer pages
/// published empty and read in one sync: a refusal binds by its slot only in the account's own generation, and an
/// account that never read a relayer page is at 0, where it holds no addition to refuse). The restriction set then fills R (relayer refusals at every addition
/// slot, the 16 venue patches, feature offs) and a stranger syncs `pages: []` at MIN_SYNC_GAS 150 with no deposit. On
/// each account: `config_synced` (the set applied), every relayer refusal the factory serves in `keys_refused`, the
/// callback within half its gas, and the view's burn, its result's data receipt included (the sandbox's fee lines are
/// mainnet's), within half the view gas attached. Red on the parent: the view (VIEW_GAS_BASE 5 TGas) runs out of gas at R full and
/// the sync refuses `factory_unreadable`: no restriction reaches a 1.7.0 account.
#[tokio::test]
async fn g5_restrict_only_at_r_real_factory() -> anyhow::Result<()> {
    let env = Env::new_unbounded().await?;
    let fresh = env.user("g5f", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let full = env.user("g5p", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "g5-s", 50 * NEAR).await?;
    let empty: serde_json::Map<String, Value> = pages::PAGES[16..20]
        .iter()
        .map(|n| (n.to_string(), json!(json!({"gen": 1, "keys": []}).to_string())))
        .collect();
    ok(admin(&env, "set_platform_config", json!({ "pages": empty })).await?)?;
    for u in [&fresh, &full] {
        // okr fails the test on a failed tx or receipt; the outcome itself is not read here
        let _ = okr(sync(&stranger, u, 2 * NEAR, Some(&pages::PAGES[16..20])).await?)?;
        let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
        assert_eq!(st["relayer_gen"], json!(1), "the account adopts the factory's relayer generation");
    }
    g7_fill(&env).await?;
    apply_pages(&stranger, &full, &pages::PAGES[1..9]).await?;
    let added = restrict_real(&env, &restrict_at_r(&env, 32..255, 1)).await?;
    let raw = env.worker.view(env.factory.id(), "get_platform_pages").args(pages::ask(&[])).await?;
    let read_bytes = raw.result.len();
    let v: Value = raw.json()?;
    let refused: Vec<Value> =
        v["restrict"].as_array().unwrap().iter().filter_map(|r| r["relayer"].get("idx").cloned()).collect();
    println!(
        "G5: {added} restrictions, R {} B of {}, {} relayer refusals; the read {read_bytes} B",
        v["restrict"].to_string().len(),
        pages::MAX_RESTRICT_BYTES,
        refused.len()
    );
    // the sandbox's fee lines are mainnet's (the lead diffed `EXPERIMENTAL_protocol_config`, 18 Nov: every cost line
    // identical; only newer host functions and limits differ), so its burn is mainnet's
    let mut rows = vec![];
    for (who, u) in [("fresh", &fresh), ("full pc", &full)] {
        let pc = pc_bytes(&env, u).await?;
        let r = sync_at(&stranger, u, 0, Some(&[]), 150).await?;
        let m = measure(&env, &format!("G5 restrict-only, {who}"), &r, stranger.id(), read_bytes).await?;
        let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
        let main = m.view.0;
        // the account's storage (state records + the account record; its code is the global contract's)
        let usage = env.worker.view_account(&u.account).await?.storage_usage;
        println!(
            "G5 {who}: storage_usage {usage} B; pc {pc} B of {}; callback {:.3} of {:.3} TGas; view {:.3} of {:.3}; \
             keys_refused {}",
            pages::MAX_PC_BYTES,
            m.cb.0,
            m.cb.1,
            m.view.0,
            m.view.1,
            st["restrictions"]["keys_refused"].as_array().map_or(0, |a| a.len())
        );
        let synced = events(&r, "config_synced").len();
        rows.push((
            who,
            synced,
            events(&r, "config_sync_refused"),
            st["restrictions"]["keys_refused"].clone(),
            m,
            main,
        ));
    }
    // printed for the record (doc §A.2 b, not a unit): the no-argument sync (all 20 pages) at MIN_SYNC_GAS on the full
    // `pc`; a caller short of what it asks reverts in its callback, writing nothing (S15)
    let all = env.worker.view(env.factory.id(), "get_platform_pages").args(pages::ask(&pages::PAGES)).await?;
    let r = sync_at(&stranger, &full, 0, None, 150).await?;
    let m = measure(&env, "G5 no-argument sync at 150, full pc", &r, stranger.id(), all.result.len()).await?;
    println!(
        "G5 all 20 pages at 150: tx burnt {:.3} TGas; view {:.3} of {:.3}; callback {:.3} of {:.3}; synced {}; failures {:?}",
        r.total_gas_burnt.as_gas() as f64 / 1e12,
        m.view.0,
        m.view.1,
        m.cb.0,
        m.cb.1,
        events(&r, "config_synced").len(),
        m.failed
    );
    for (who, synced, why, keys, m, main) in rows {
        assert_eq!(
            synced, 1,
            "{who}: the restrictions read does not land: refused {why:?}, failures {:?}",
            m.failed
        );
        let keys = keys.as_array().cloned().unwrap_or_default();
        let missing: Vec<&Value> = refused.iter().filter(|s| !keys.contains(s)).collect();
        assert!(missing.is_empty(), "{who}: published refusals not applied: {missing:?}");
        assert!(m.failed.is_empty(), "{who}: {:?}", m.failed);
        assert!(m.cb.0 <= m.cb.1 / 2.0, "{who}: the callback burns {:.3} of {:.3} TGas", m.cb.0, m.cb.1);
        assert!(main <= m.view.1 / 2.0, "{who}: the view burns {main:.3} TGas of {:.3}", m.view.1);
    }
    Ok(())
}

/// G5 at R's most items (doc §A.2 c): the restriction set filled with the smallest items the factory takes (feature
/// switch-offs, then home-chain removals) until E_RESTRICT_SIZE, the most items R holds. The restrictions read
/// (`pages: []`) at MIN_SYNC_GAS 150 on a fresh account lands, its callback within half its gas, the view's burn
/// within half the view gas (the sandbox's fee lines are mainnet's). With `g5_restrict_only_at_r_real_factory` (the
/// mixed set) it is the measure VIEW_GAS_BASE is 2x of.
#[tokio::test]
async fn g5_view_max_item_count() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("g5n", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let stranger = sub(&env.root, "g5n-s", 50 * NEAR).await?;
    let chain = |i: u32| {
        let a = b"abcdefghijklmnopqrstuvwxyz0123456789";
        format!("{}{}", a[(i / 36) as usize % 36] as char, a[(i % 36) as usize] as char)
    };
    let items: Vec<Value> = (0..256u32)
        .map(|b| json!({"features": {"bit": b, "on": false}}))
        .chain((0..1_296u32).map(|i| json!({"home": {"chain": chain(i), "removed": true}})))
        .collect();
    let mut added = 0;
    'fill: for c in items.chunks(40) {
        let r = admin(&env, "restrict_platform", json!({ "items": c })).await?;
        if r.is_success() {
            added += c.len();
            continue;
        }
        for one in c {
            let r = admin(&env, "restrict_platform", json!({ "items": [one] })).await?;
            if r.is_success() {
                added += 1;
            } else if format!("{:?}", r.failures()).contains("E_RESTRICT_SIZE") {
                break 'fill;
            }
        }
    }
    let raw = env.worker.view(env.factory.id(), "get_platform_pages").args(pages::ask(&[])).await?;
    let read_bytes = raw.result.len();
    let v: Value = raw.json()?;
    let r_len = v["restrict"].to_string().len();
    println!(
        "G5 max items: {added} restrictions, R {r_len} B of {}; the read {read_bytes} B",
        pages::MAX_RESTRICT_BYTES
    );
    assert!(r_len + 64 > pages::MAX_RESTRICT_BYTES, "R is not full: {r_len} B");
    let r = sync_at(&stranger, &u, 0, Some(&[]), 150).await?;
    let m = measure(&env, "G5 max items, fresh", &r, stranger.id(), read_bytes).await?;
    println!(
        "G5 max items: callback {:.3} of {:.3} TGas; view {:.3} of {:.3}",
        m.cb.0, m.cb.1, m.view.0, m.view.1
    );
    // VIEW_GAS_BASE's own rule (platform/mod.rs:32-37): ceil(2 x the worse in-sync view at 0 pages with R full), this
    // row (g5_restrict_only's 0-page view is the lighter one); the attach at `pages: []` is VIEW_GAS_BASE
    let rule = (2.0 * m.view.0).ceil() as u64;
    assert_eq!(
        m.view.1.round() as u64,
        rule,
        "VIEW_GAS_BASE {:.0} is not its rule's {rule} (2 x the R-full 0-page view {:.3})",
        m.view.1,
        m.view.0
    );
    assert_eq!(
        events(&r, "config_synced").len(),
        1,
        "does not land: {:?} {:?}",
        events(&r, "config_sync_refused"),
        m.failed
    );
    assert!(m.failed.is_empty(), "{:?}", m.failed);
    assert!(m.cb.0 <= m.cb.1 / 2.0, "the callback burns {:.3} of {:.3} TGas", m.cb.0, m.cb.1);
    assert!(m.view.0 <= m.view.1 / 2.0, "the view burns {:.3} TGas of {:.3}", m.view.0, m.view.1);
    Ok(())
}

/// G1 units (doc §A.1 G1/G7, §A.2 b): every unit an account converges by lands on a `pc` near MAX_PC_BYTES with R
/// full, within its gas (SYNC_GAS 300; the 8-page `gen` bump SYNC_GAS_GEN 400: the lead measured its callback at 200.10
/// of 282.37 TGas at 300, past two-thirds), its callback within two-thirds of its gas, at deposit 0 and at 2 N (one account each, both
/// holding the same unapplied change). The fill: 224 overlay entries with every overlay page near P (G1's padded
/// entries, `overlay_page`) and relayer additions on the 4 relayer pages up to the factory's E_PC_SIZE (G7's 64-char
/// ids leave no room for any). R: relayer refusals on every other addition slot (so a relayer `gen` bump that keeps
/// the listed keys has a free slot for each refused key), the 16 venue patches, feature offs. The units, the 8-page
/// one first: the 8 overlay pages at gen 2 (a `gen` applies only with every page of its family in one read), one
/// overlay page changed (`venues:0`, no entry orderable), the 4 relayer pages at gen 2. The view's burn within half
/// its gas too (the sandbox's fee lines are mainnet's). Red on the parent: the view runs out of its 5 + 1 per page TGas at R full.
#[tokio::test]
async fn g1_sync_units_full_pc() -> anyhow::Result<()> {
    let env = Env::new_unbounded().await?;
    let accs = [
        env.user("g1z", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?,
        env.user("g1d", 8 * NEAR, (2 * NEAR, 5 * NEAR)).await?,
    ];
    let deposits = [0, 2 * NEAR];
    let stranger = sub(&env.root, "g1-s", 80 * NEAR).await?;
    let target = pages::MAX_PAGE_BYTES - 64;
    for k in 0..8u64 {
        let text = overlay_page(k, 1, target);
        ok(admin(&env, "set_platform_config", json!({"pages": { format!("venues:{k}"): text }})).await?)?;
    }
    // the relayer pages holding the first `n` additions from slot 32, at `gen`
    let relayer = |n: u32, gen: u32| -> serde_json::Map<String, Value> {
        let keys: Vec<Value> = (0..n).map(|i| json!({"idx": 32 + i, "key": secp(i)})).collect();
        (0..4usize)
            .map(|k| {
                let chunk: Vec<Value> = keys.iter().skip(56 * k).take(56).cloned().collect();
                (format!("relayer:{k}"), json!(json!({"gen": gen, "keys": chunk}).to_string()))
            })
            .collect()
    };
    // the most additions E_PC_SIZE takes beside the overlay entries (the bound is monotone in `n`)
    let (mut lo, mut hi) = (0u32, 224u32);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        let r = admin(&env, "set_platform_config", json!({"pages": relayer(mid, 1)})).await?;
        if r.is_success() {
            lo = mid;
        } else {
            let e = format!("{:?}", r.failures());
            assert!(e.contains("E_PC_SIZE"), "{mid} additions: {e}");
            hi = mid;
        }
    }
    let n = lo;
    ok(admin(&env, "set_platform_config", json!({"pages": relayer(n, 1)})).await?)?;
    for u in &accs {
        apply_pages(&stranger, u, &pages::PAGES[16..20]).await?;
        apply_pages(&stranger, u, &pages::PAGES[1..9]).await?;
    }
    let added = restrict_real(&env, &restrict_at_r(&env, (32 + n)..255, 1)).await?;
    let r_len = env
        .worker
        .view(env.factory.id(), "get_platform_pages")
        .args(pages::ask(&[]))
        .await?
        .json::<Value>()?["restrict"]
        .to_string()
        .len();
    let pcs = [pc_bytes(&env, &accs[0]).await?, pc_bytes(&env, &accs[1]).await?];
    println!(
        "G1: {n} relayer additions beside 224 overlay entries; pc {pcs:?} B of {}; {added} restrictions, R {r_len} B",
        pages::MAX_PC_BYTES
    );
    let overlay8: serde_json::Map<String, Value> =
        (0..8u64).map(|k| (format!("venues:{k}"), json!(overlay_page(k, 2, target)))).collect();
    let units: [(&str, Value, Vec<&str>, u64); 3] = [
        ("the 8 overlay pages at gen 2", Value::Object(overlay8), pages::PAGES[1..9].to_vec(), 400),
        ("venues:0 changed", json!({"venues:0": overlay_page_o(0, 2, target, false)}), vec!["venues:0"], 300),
        ("the 4 relayer pages at gen 2", Value::Object(relayer(n, 2)), pages::PAGES[16..20].to_vec(), 300),
    ];
    let mut rows = vec![];
    for (what, set, asked, tgas) in units {
        let s = admin(&env, "set_platform_config", json!({ "pages": set })).await?;
        println!("G1 set {what}: {:.3} TGas", s.total_gas_burnt.as_gas() as f64 / 1e12);
        ok(s)?;
        let read_bytes = env
            .worker
            .view(env.factory.id(), "get_platform_pages")
            .args(pages::ask(&asked))
            .await?
            .result
            .len();
        for (u, dep) in accs.iter().zip(deposits) {
            let case = format!("G1 {what} at {tgas} TGas, deposit {} N", dep / NEAR);
            let r = sync_at(&stranger, u, dep, Some(asked.as_slice()), tgas).await?;
            let m = measure(&env, &case, &r, stranger.id(), read_bytes).await?;
            let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
            let main = m.view.0;
            let mode = events(&r, "config_synced").first().map(|d| d["mode"].clone());
            println!(
                "{case}: mode {mode:?}; callback {:.3} of {:.3} TGas; view {:.3} of {:.3}; venue_gen {} \
                 relayer_gen {}; pc {} B",
                m.cb.0,
                m.cb.1,
                m.view.0,
                m.view.1,
                st["venue_gen"],
                st["relayer_gen"],
                pc_bytes(&env, u).await?
            );
            let gens = (st["venue_gen"].clone(), st["relayer_gen"].clone());
            rows.push((case, mode, events(&r, "config_sync_refused"), m, main, what, gens));
        }
    }
    for (case, mode, why, m, main, what, gens) in rows {
        assert!(mode.is_some(), "{case}: does not land: refused {why:?}, failures {:?}", m.failed);
        assert!(m.failed.is_empty(), "{case}: {:?}", m.failed);
        assert!(
            m.cb.0 <= m.cb.1 * 2.0 / 3.0,
            "{case}: the callback burns {:.3} of {:.3} TGas",
            m.cb.0,
            m.cb.1
        );
        assert!(main <= m.view.1 / 2.0, "{case}: the view burns {main:.3} TGas of {:.3}", m.view.1);
        // a `gen` unit converges: the account is at the new generation after it
        if what.starts_with("the 8 overlay") {
            assert_eq!(gens.0, json!(2), "{case}: venue_gen");
        }
        if what.starts_with("the 4 relayer") {
            assert_eq!(gens.1, json!(2), "{case}: relayer_gen");
        }
    }
    Ok(())
}
