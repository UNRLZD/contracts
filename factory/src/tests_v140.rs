//! 1.4.0 unit tests (WP8; row map contracts/audit-evidence/v170/wp8/0-checklist-map.txt): the doors
//! at once (time-rules F1, F2, G1), the platform config publisher and restrict channel, `init`'s
//! arguments and gas (X-03), the config allocation (at `init`, `allocate_config`), `on_account_closed`,
//! the lazy-aware `min_funding()`, `CreateMsg` v2, the WP8 rules (R-1..R-14) and the mirror of
//! trading-account 1.7.0's shapes and sizes (the TA crate's own parse and records).
use super::platform::*;
use super::*;
use near_sdk::mock::MockAction;
use near_sdk::serde_json::{json, Map, Value};
use near_sdk::test_utils::{get_created_receipts, get_logs, VMContextBuilder};
use near_sdk::{testing_env, CurveType, PromiseResult};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::Standard;
use std::collections::BTreeMap;

const NEAR: u128 = 1_000_000_000_000_000_000_000_000;
const BYTE: u128 = 10_000_000_000_000_000_000;
const T0: u64 = 1_790_000_000_000_000_000;
const FACTORY: &str = "trade.unrlzd.near";
const DEVICE: &str = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp";
const PLATFORM: CodeKind = CodeKind { platform: true, lazy: false };
const LAZY: CodeKind = CodeKind { platform: true, lazy: true };

fn aid(s: &str) -> AccountId {
    s.parse().unwrap()
}

fn ctx(pred: &str, deposit: u128, balance: u128) -> VMContextBuilder {
    let mut b = VMContextBuilder::new();
    b.current_account_id(aid(FACTORY))
        .predecessor_account_id(aid(pred))
        .signer_account_id(aid(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(balance))
        .prepaid_gas(Gas::from_tgas(300))
        .block_timestamp(T0);
    b
}

/// The next call's context: `pred` attaches `deposit`; the factory holds 100 N.
fn at(pred: &str, deposit: u128) {
    testing_env!(ctx(pred, deposit, 100 * NEAR + deposit).build());
}

/// The next call's context with the factory's `balance` before `deposit` arrives: the VM adds the
/// deposit to it, as the runtime does (near-vm-runner `VMLogic::new`).
fn at_balance(pred: &str, deposit: u128, balance: u128) {
    testing_env!(ctx(pred, deposit, balance).build());
}

fn with_results(pred: &str, results: Vec<PromiseResult>) {
    testing_env!(
        ctx(pred, 0, 100 * NEAR).build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results,
    );
}

/// A fresh factory on code [7; 32] (signed) of `kind`, with `dexes`.
fn fresh(kind: Option<CodeKind>, dexes: Vec<Dex>) -> Factory {
    env::set_blockchain_interface(near_sdk::MockedBlockchain::new(
        ctx("admin.near", 0, 100 * NEAR).build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        vec![],
        Default::default(),
        Default::default(),
        None,
    ));
    let mut f = Factory::new(
        aid("admin.near"),
        [7u8; 32].into(),
        FeeConfig { fee_bps: 75, fee_recipient: aid("fees.near") },
        dexes,
        aid("wrap.near"),
        None,
    );
    at("admin.near", 1);
    f.set_code_hash([7u8; 32].into(), Some(true), kind);
    f
}

fn base() -> Vec<Dex> {
    serde_json::from_value(json!([
        {"id": "v2.ref-finance.near", "kind": "RheaClassic"},
        {"id": "dclv2.ref-labs.near", "kind": "RheaDcl"},
        {"id": "dex.intear.near", "kind": "Plach"},
        {"id": "factory.shardsmarket.near", "kind": "ShardsToken"}
    ]))
    .unwrap()
}

fn panics<R>(f: impl FnOnce() -> R) -> String {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    let e = r.err().expect("expected a panic");
    e.downcast_ref::<String>()
        .cloned()
        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_default()
}

fn assert_code<R>(code: &str, f: impl FnOnce() -> R) {
    let m = panics(f);
    assert!(m.contains(code), "expected {code}, got {m}");
}

/// An admin call (1 yocto).
fn admin<R>(f: impl FnOnce() -> R) -> R {
    at("admin.near", 1);
    f()
}

/// (receiver, method, args, deposit, gas) of every function call created.
fn calls() -> Vec<(String, String, String, u128, u64)> {
    let mut out = vec![];
    for r in get_created_receipts() {
        for a in r.actions {
            if let MockAction::FunctionCallWeight {
                method_name, args, attached_deposit, prepaid_gas, ..
            } = a
            {
                out.push((
                    r.receiver_id.to_string(),
                    String::from_utf8(method_name).unwrap(),
                    String::from_utf8(args).unwrap(),
                    attached_deposit.as_yoctonear(),
                    prepaid_gas.as_gas(),
                ));
            }
        }
    }
    out
}

/// The `init` call of the last creation: its arguments, its gas and the batch's transfer.
fn init_call() -> (Value, u64, u128) {
    let rs = get_created_receipts();
    let r = rs
        .iter()
        .find(|r| r.actions.iter().any(|a| matches!(a, MockAction::CreateAccount { .. })))
        .expect("batch");
    let mut out = (Value::Null, 0, 0);
    for a in r.actions.iter() {
        match a {
            MockAction::FunctionCallWeight { method_name, args, prepaid_gas, .. }
                if method_name == b"init" =>
            {
                out.0 = serde_json::from_slice(args).unwrap();
                out.1 = prepaid_gas.as_gas();
            }
            MockAction::Transfer { deposit, .. } => out.2 = deposit.as_yoctonear(),
            _ => {}
        }
    }
    out
}

fn events(name: &str) -> Vec<Value> {
    get_logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|s| serde_json::from_str::<Value>(s).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

/// A distinct ed25519 key string.
fn key(i: u8) -> String {
    String::from(&PublicKey::from_parts(CurveType::ED25519, vec![i; 32]).unwrap())
}

type Pages = BTreeMap<String, Option<String>>;

/// Pages replaced by these texts.
fn secs<S: AsRef<str>>(pairs: &[(S, Value)]) -> Pages {
    pairs.iter().map(|(n, v)| (n.as_ref().to_string(), Some(v.to_string()))).collect()
}

fn publish<S: AsRef<str>>(f: &mut Factory, pairs: &[(S, Value)]) {
    admin(|| f.set_platform_config(secs(pairs)));
}

/// Pages removed.
fn remove_pages(f: &mut Factory, names: &[&str]) {
    admin(|| f.set_platform_config(names.iter().map(|n| (n.to_string(), None)).collect()));
}

/// `get_platform_pages(names)`, by anyone: the text it returns (`pages_read`), parsed.
fn read_pages(_f: &Factory, names: &[&str]) -> Value {
    at("x.near", 0);
    serde_json::from_str(&pages_read(names.iter().map(|n| n.to_string()).collect())).unwrap()
}

fn index_of(f: &Factory, table: &str) -> Value {
    at("x.near", 0);
    f.get_platform_index(table.to_string(), None, None)
}

/// Overlay page `k` at `gen`.
fn overlay_page(k: usize, gen: u32, entries: Value) -> (String, Value) {
    (format!("venues:{k}"), json!({"gen": gen, "entries": entries}))
}

/// Relayer page `k` at `gen`: (slot, key) pairs.
fn relayer_page(k: usize, gen: u32, keys: &[(usize, String)]) -> (String, Value) {
    let keys: Vec<Value> = keys.iter().map(|(i, key)| json!({"idx": i, "key": key})).collect();
    (format!("relayer:{k}"), json!({"gen": gen, "keys": keys}))
}

/// A distinct ed25519 key string for any `i` (`key` covers 256).
fn nkey(i: usize) -> String {
    let mut b = vec![7u8; 32];
    b[..8].copy_from_slice(&(i as u64).to_le_bytes());
    String::from(&PublicKey::from_parts(CurveType::ED25519, b).unwrap())
}

fn logs_len() -> usize {
    get_logs().iter().map(|l| l.len()).sum()
}

fn restrict(f: &mut Factory, items: Vec<Value>, supersede: Option<bool>) {
    admin(|| f.restrict_platform(items, supersede));
}

fn create(f: &mut Factory, owner: &str, automation: Option<AutomationInit>, follow: Option<bool>) {
    let d = f.min_funding().as_yoctonear();
    at(owner, d);
    f.create_account(Some(DEVICE.parse().unwrap()), None, None, automation, follow, None).detach();
}

fn gas_key(lanes: Option<u32>) -> AutomationInit {
    AutomationInit {
        public_key: key(200).parse().unwrap(),
        allowance: U128(if lanes.is_some() { 0 } else { NEAR }),
        weekly_yocto: None,
        lanes,
    }
}

fn account_of(f: &Factory, owner: &str) -> AccountId {
    f.account_for(aid(owner))
}

/// The factory's storage cost when `owner`'s `create_account` checks its balance: a call context's
/// starting usage (the mock's: it never carries the last call's growth over) plus the `created`
/// record the call writes first (`store::LookupSet::insert` writes at once).
fn locked_at_create(f: &Factory, owner: &str) -> u128 {
    at("x.near", 0);
    let entry = 1 + 4 + account_of(f, owner).as_str().len() as u128 + 40;
    (env::storage_usage() as u128 + entry) * BYTE
}

// ------------------------------------------------------------ the doors at once (F1, F2, G1)

/// Time-rules F1 (decided 2026-10-08: the admin multisig applies at its call). Red on the parent:
/// every value waited 24 h (contracts/audit-evidence/v170/wp8/3-red.txt).
#[test]
fn f1_admin_doors_apply_at_once() {
    let mut f = fresh(None, base());
    let h = Base58CryptoHash::from([8u8; 32]);
    admin(|| f.set_code_hash(h, Some(true), Some(LAZY)));
    let l = vec![Dex { id: aid("v2.ref-finance.near"), kind: DexKind::RheaClassic }];
    admin(|| f.set_dex_allowlist(l));
    admin(|| f.set_fee_config(FeeConfig { fee_bps: 50, fee_recipient: aid("treasury.near") }));
    admin(|| f.set_verifier(aid("intents2.near")));
    admin(|| f.pause_creation());
    admin(|| f.resume_creation());
    // the same block
    at("x.near", 0);
    let c = f.get_config();
    assert_eq!(c.code_hash, h);
    assert_eq!(c.dex_allowlist.len(), 1);
    assert_eq!((c.fee_config.fee_bps, c.fee_config.fee_recipient.as_str()), (50, "treasury.near"));
    assert_eq!(f.get_signed_config().verifier, aid("intents2.near"));
    assert_eq!(f.get_approved_code_hashes(), vec![h]);
    assert_eq!(f.get_code_kind(), LAZY);
    let s = f.get_admin_state();
    assert!(!s.creation_paused);
    assert!(s.pending_code.is_none() && s.pending_dex_allowlist.is_none() && s.pending_fee_config.is_none());
    assert!(s.pending_verifier.is_none() && s.resume_eta_ns.is_none());
    assert_eq!(s.code_timelock_ns.0, 0);
    create(&mut f, "alice.near", None, None);
    let (v, _, _) = init_call();
    assert_eq!(v["fee_config"]["fee_recipient"], "treasury.near");
    assert_eq!(v["code_hash"], json!(h));
}

/// Time-rules G1: the published config is in force at the admin's call (no proposal, no 24 h).
#[test]
fn g1_platform_config_at_once() {
    let mut f = fresh(Some(PLATFORM), base());
    assert_eq!(read_pages(&f, &[]), json!({"seq": "0", "restrict": [], "pages": {}, "relayer_gen": 1}));
    publish(&mut f, &[("limits", json!({"max_open_orders": "200"}))]);
    let v = read_pages(&f, &["limits", "fee"]);
    assert_eq!(v["seq"], "1");
    assert_eq!(v["pages"]["limits"], json!({"max_open_orders": "200"}).to_string());
    assert_eq!(v["pages"]["fee"], Value::Null, "null: no such page");
    assert_eq!(v["restrict"], json!([]));
}

// ------------------------------------------------------------ W8-1, W8-2: the publisher

#[test]
fn w8_1_admin_and_one_yocto() {
    let mut f = fresh(Some(PLATFORM), base());
    at("mallory.near", 1);
    assert_code("E_NOT_ADMIN", || f.set_platform_config(Pages::new()));
    at("admin.near", 0);
    assert_code("1 yoctoNEAR", || f.set_platform_config(Pages::new()));
    at("mallory.near", 1);
    assert_code("E_NOT_ADMIN", || {
        f.restrict_platform(vec![json!({"features": {"bit": 1, "on": false}})], None)
    });
    at("mallory.near", 1);
    assert_code("E_NOT_ADMIN", || f.lift_restriction(U64(1)));
}

/// Doc §1.1: the page-name grammar `^[a-z0-9_]{1,32}(:[0-9]{1,2})?$`; a name of a section trading-account 1.7.0
/// reads that isn't one of its 20 pages is refused (it would never be read); any other name is stored as is.
#[test]
fn w8_1_section_shape() {
    let mut f = fresh(Some(PLATFORM), base());
    let one = |n: &str, t: &str| -> Pages { [(n.to_string(), Some(t.to_string()))].into_iter().collect() };
    for bad in
        ["", "Venues", "a-b", "x y", &"a".repeat(33), "venues:", "venues:123", "venues:a", "a:b:1", ":1"]
    {
        at("admin.near", 1);
        assert_code("E_SECTION_NAME", || f.set_platform_config(one(bad, "{}")));
    }
    for bad in ["relayer", "relayer:4", "venues:8", "venues:01", "fee:0", "cosign:1", "relayer:00"] {
        at("admin.near", 1);
        assert_code("E_PAGE_RANGE", || f.set_platform_config(one(bad, "{}")));
    }
    at("admin.near", 1);
    assert_code("E_SECTION:venues", || f.set_platform_config(one("venues", "[{")));
    // any well-formed name and JSON text: the factory never interprets an unknown page
    let mut m = Pages::new();
    m.insert("future_section_9".to_string(), Some("{\"anything\": [1, 2]}".to_string()));
    m.insert("z".repeat(32), Some("1".to_string()));
    m.insert("fire_terms:42".to_string(), Some("{}".to_string()));
    at("admin.near", 1);
    f.set_platform_config(m.clone());
    let e = events("platform_config_set");
    assert_eq!(e.len(), 1);
    assert_eq!(e[0]["seq"], "1");
    let h: Base58CryptoHash = env::sha256_array(b"{\"anything\": [1, 2]}").into();
    assert_eq!(e[0]["pages"]["future_section_9"], json!(h));
    assert_eq!(e[0]["pages"].as_object().unwrap().len(), 3);
    assert_eq!(e[0]["delisted"], json!([]));
    assert!(e[0].get("gen").is_none());
    let v = read_pages(&f, &["fire_terms:42", "future_section_9"]);
    assert_eq!(v["pages"]["fire_terms:42"], "{}");
}

/// U-F3, U-F4 (doc §0 decision 2): each page within P and the restriction set within R, both on the
/// serialized form the view emits; neither counts the other's contents.
#[test]
fn w8_1_page_and_restrict_bounds() {
    let mut f = fresh(Some(PLATFORM), base());
    let pad = |n: usize| json!({"pad": "x".repeat(n)});
    let room = MAX_PAGE_BYTES - page_bytes(&pad(0).to_string());
    publish(&mut f, &[("fire_terms", pad(room)), ("fire_terms:1", pad(room))]);
    let v = read_pages(&f, &["fire_terms"]);
    assert_eq!(
        Value::String(v["pages"]["fire_terms"].as_str().unwrap().into()).to_string().len(),
        MAX_PAGE_BYTES
    );
    at("admin.near", 1);
    assert_code("E_PAGE_SIZE", || f.set_platform_config(secs(&[("fire_terms", pad(room + 1))])));
    // escaped, as the view emits it: a quote costs more than one byte
    let quotes = json!({"pad": "\"".repeat(room / 2)});
    assert!(quotes.to_string().len() < MAX_PAGE_BYTES);
    at("admin.near", 1);
    assert_code("E_PAGE_SIZE", || f.set_platform_config(secs(&[("fire_terms", quotes.clone())])));
    // R: the restriction set as the view serializes it, whatever the pages hold
    let item = |n: usize| json!({"fire_terms": {"pad": "x".repeat(n)}});
    let empty =
        restrict_value(&[Restriction { at: 2, section: "fire_terms".into(), body: "{\"pad\":\"\"}".into() }]);
    restrict(&mut f, vec![item(MAX_RESTRICT_BYTES - empty.to_string().len())], None);
    let v = read_pages(&f, &[]);
    assert_eq!(v["restrict"].to_string().len(), MAX_RESTRICT_BYTES);
    at("admin.near", 1);
    assert_code("E_RESTRICT_SIZE", || {
        f.restrict_platform(vec![json!({"features": {"bit": 1, "on": false}})], None)
    });
    // a lift frees it
    admin(|| f.lift_restriction(U64(2)));
    restrict(&mut f, vec![json!({"features": {"bit": 1, "on": false}})], None);
}

/// Lead's rule (doc §4): the 8 narrowing pages' serialized sum within N_INIT; other pages never count.
#[test]
fn c77_narrowing_pages_within_n_init() {
    let mut f = fresh(Some(PLATFORM), base());
    let pad = |n: usize| json!({"pad": "x".repeat(n)});
    let half = N_INIT / 2 - page_bytes(&pad(0).to_string());
    publish(&mut f, &[("home", pad(half)), ("features", pad(half))]);
    at("admin.near", 1);
    assert_code("E_INIT_SIZE", || f.set_platform_config(secs(&[("features", pad(half + 1))])));
    at("admin.near", 1);
    assert_code("E_INIT_SIZE", || f.set_platform_config(secs(&[("limits", json!({}))])));
    // a removal frees room; pages outside the 8 never count
    remove_pages(&mut f, &["home"]);
    publish(&mut f, &[("limits", json!({})), ("fire_terms", pad(half * 2))]);
}

/// W8-2 / R-6: one `seq`, bumped by exactly one on every set, restriction and lift that lands, never
/// by a refused one; every `at` is the seq of the call that added it.
#[test]
fn w8_2_seq_monotonic() {
    use proptest::prelude::*;
    let mut runner =
        proptest::test_runner::TestRunner::new(ProptestConfig { cases: 64, ..Default::default() });
    runner
        .run(&proptest::collection::vec(0u8..6, 1..24), |ops| {
            let mut f = fresh(Some(PLATFORM), base());
            let mut expect = 0u64;
            for (n, op) in ops.iter().enumerate() {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match op {
                    0 => publish(&mut f, &[("limits", json!({"sweep_batch": (16 + n).to_string()}))]),
                    1 => {
                        restrict(&mut f, vec![json!({"features": {"bit": n as u32 % 7, "on": false}})], None)
                    }
                    2 => restrict(&mut f, vec![json!({"features": {"bit": 3, "on": false}})], Some(true)),
                    3 => admin(|| f.lift_restriction(U64(expect))),
                    4 => restrict(&mut f, vec![json!({"features": {"bit": 1, "on": true}})], None), // refused
                    _ => admin(|| f.lift_restriction(U64(u64::MAX))),                               // refused
                }));
                if r.is_ok() {
                    expect += 1;
                }
                let v = read_pages(&f, &[]);
                prop_assert_eq!(v["seq"].as_str().unwrap().parse::<u64>().unwrap(), expect);
                for r in v["restrict"].as_array().unwrap() {
                    prop_assert!(r["at"].as_str().unwrap().parse::<u64>().unwrap() <= expect);
                }
            }
            Ok(())
        })
        .unwrap();
}

// ------------------------------------------------------------ W8-3..W8-5: the restrict channel

#[test]
fn w8_3_restrict_shapes() {
    let mut f = fresh(Some(PLATFORM), base());
    let refused = [
        (json!({"venuez": {"id": "a.near", "enabled": false}}), "E_RESTRICT_SECTION"),
        (json!({"venues": {"id": "a.near", "enabled": false}, "taxed": {}}), "E_RESTRICT_ITEM"),
        (json!([1]), "E_RESTRICT_ITEM"),
        (json!({"venues": "off"}), "E_RESTRICT_BODY"),
        // R-5: a body the account can't read, or a widening form it refuses as not_narrowing
        (json!({"venues": {"id": "a.near", "enabled": false, "enabeld": false}}), "E_RESTRICT_BODY"),
        (json!({"venues": {"id": "a.near", "enabled": true}}), "E_RESTRICT_BODY"),
        (json!({"venues": {"id": "a.near"}}), "E_RESTRICT_BODY"),
        (json!({"venues": {"id": "a.near", "storage_top_up_day": "1"}}), "E_RESTRICT_BODY"),
        (json!({"venues": {"id": "a.near", "programs_removed": ["bad\"p"]}}), "E_RESTRICT_BODY"),
        (json!({"taxed": {"suffix": "x.near", "kind": "Nearly", "view_gas_tgas": 21}}), "E_RESTRICT_BODY"),
        (json!({"taxed": {"suffix": "x.near", "kind": "Nearly", "view_gas_tgas": 4}}), "E_RESTRICT_BODY"),
        (
            json!({"taxed": {"suffix": "x.near", "kind": "Nearly", "view_gas_tgas": 5, "removed": true}}),
            "E_RESTRICT_BODY",
        ),
        (json!({"taxed": {"suffix": "x.near", "kind": "Other", "view_gas_tgas": 5}}), "E_RESTRICT_BODY"),
        (json!({"limits": {"name": "max_order_ttl_days", "value": "90"}}), "E_RESTRICT_BODY"),
        (json!({"limits": {"name": "max_open_orders", "value": "63"}}), "E_RESTRICT_BODY"),
        (json!({"limits": {"name": "max_open_orders", "value": "1025"}}), "E_RESTRICT_BODY"),
        (json!({"features": {"bit": 1, "on": true}}), "E_RESTRICT_BODY"),
        (json!({"fee": {"fee_bps": 101}}), "E_RESTRICT_BODY"),
        (json!({"fee": {"recipient": "x.near"}}), "E_RESTRICT_BODY"),
        (json!({"fee": {"key": key(1), "removed": false}}), "E_RESTRICT_BODY"),
        (json!({"fee": {"fee_bps": 5, "key": key(1), "removed": true}}), "E_RESTRICT_BODY"),
        (json!({"relayer": {"key": key(1), "idx": 40, "refused": false}}), "E_RESTRICT_BODY"),
        (json!({"relayer": {"key": key(1), "idx": 255, "refused": true}}), "E_RELAYER_IDX"),
        // `gen` is the factory's to fill, as `idx` is for a key it indexed
        (json!({"relayer": {"key": key(1), "idx": 40, "refused": true, "gen": 1}}), "E_RESTRICT_BODY"),
        (json!({"relayer": {"key": key(1), "refused": true}}), "E_RELAYER_IDX"),
        (json!({"oneclick": {"key": {"idx": 0, "key": key(1)}, "removed": false}}), "E_RESTRICT_BODY"),
        (json!({"oneclick": {"max_slippage_bps": 49}}), "E_RESTRICT_BODY"),
        (json!({"oneclick": {"max_loss_bps": 29}}), "E_RESTRICT_BODY"),
        (json!({"oneclick": {}}), "E_RESTRICT_BODY"),
        (json!({"home": {"chain": "eth", "removed": false}}), "E_RESTRICT_BODY"),
        (json!({"home": {"chain": "ETH", "removed": true}}), "E_RESTRICT_BODY"),
        (json!({"cosign": {"role": "watcher", "k": 2}}), "E_RESTRICT_BODY"),
        (json!({"cosign": {"k": 0}}), "E_RESTRICT_BODY"),
        (json!({"cosign": {"k": 17}}), "E_RESTRICT_BODY"),
        (json!({"cosign": {"max_age": 4}}), "E_RESTRICT_BODY"),
        (json!({"cosign": {"max_age": 301}}), "E_RESTRICT_BODY"),
        (json!({"cosign": {"key": {"idx": 64, "key": key(1)}, "removed": true}}), "E_COSIGN_IDX"),
    ];
    for (item, code) in refused {
        at("admin.near", 1);
        assert_code(code, || f.restrict_platform(vec![item.clone()], None));
    }
    at("admin.near", 1);
    assert_code("E_RESTRICT_ITEMS", || f.restrict_platform(vec![], None));
    assert_eq!(read_pages(&f, &[])["seq"], "0", "nothing refused moved seq");
}

/// W8-3: `at` is the factory's (the new seq); an identical active item keeps its `at` unless
/// `supersede`; keys are stored in canonical form; a relayer refusal gets its slot from the table.
#[test]
fn w8_3_at_dedupe_supersede() {
    let mut f = fresh(Some(PLATFORM), base());
    publish(&mut f, &[relayer_page(0, 1, &[(40, key(9))])]);
    let off = json!({"venues": {"id": "v2.ref-finance.near", "enabled": false}});
    restrict(&mut f, vec![off.clone()], None);
    restrict(&mut f, vec![off.clone(), json!({"relayer": {"key": key(9), "refused": true}})], None);
    let v = read_pages(&f, &[]);
    assert_eq!(v["seq"], "3");
    let r = v["restrict"].as_array().unwrap();
    assert_eq!(r.len(), 2, "the identical item is not added twice");
    assert_eq!(r[0]["at"], "2", "re-publication keeps its at");
    assert_eq!(r[1]["at"], "3");
    assert_eq!(r[1]["relayer"], json!({"key": key(9), "idx": 40, "refused": true, "gen": 1}));
    restrict(&mut f, vec![off.clone()], Some(true));
    // the event of that call (the next context starts with no logs)
    let ev = events("platform_restricted");
    assert_eq!(ev[0]["supersede"], true);
    let v = read_pages(&f, &[]);
    assert_eq!(v["restrict"][0]["at"], "4", "supersede refreshes it");
    // a key never indexed takes the slot named (a compiled one's here), then that slot is its own
    restrict(&mut f, vec![json!({"relayer": {"key": key(10), "idx": 3, "refused": true}})], None);
    at("admin.near", 1);
    assert_code("E_RELAYER_IDX", || {
        f.restrict_platform(vec![json!({"relayer": {"key": key(11), "idx": 3, "refused": true}})], None)
    });
    at("admin.near", 1);
    assert_code("E_RELAYER_IDX", || {
        f.restrict_platform(vec![json!({"relayer": {"key": key(9), "idx": 41, "refused": true}})], None)
    });
    // the off-chain section is accepted as is
    restrict(&mut f, vec![json!({"fire_terms": {"anything": 1}})], None);
}

/// W8-4 / R18: the overlay's capacities over the whole active set.
#[test]
fn w8_4_capacity() {
    let mut f = fresh(Some(PLATFORM), base());
    let patch = |i: usize| json!({"venues": {"id": format!("v{i}.near"), "max_gas_tgas": 200}});
    restrict(&mut f, (0..16).map(patch).collect(), None);
    at("admin.near", 1);
    assert_code("E_CAPACITY:patches", || f.restrict_platform(vec![patch(16)], None));
    // two fields of one venue are two patches
    let mut f = fresh(Some(PLATFORM), base());
    restrict(&mut f, (0..15).map(patch).collect(), None);
    at("admin.near", 1);
    assert_code("E_CAPACITY:patches", || {
        f.restrict_platform(
            vec![json!({"venues": {"id": "v0.near", "leg2_min_gas_tgas": 100, "storage_top_up_op": "0"}})],
            None,
        )
    });
    let prog = |i: usize| json!({"venues": {"id": "dex.intear.near", "programs_removed": [format!("p{i}.near/xyk")]}});
    let mut f = fresh(Some(PLATFORM), base());
    restrict(&mut f, (0..8).map(prog).collect(), None);
    at("admin.near", 1);
    assert_code("E_CAPACITY:programs", || f.restrict_platform(vec![prog(8)], None));
    let taxed =
        |i: usize| json!({"taxed": {"suffix": format!("t{i}.near"), "kind": "Nearly", "view_gas_tgas": 5}});
    let mut f = fresh(Some(PLATFORM), base());
    restrict(&mut f, (0..4).map(taxed).collect(), None);
    at("admin.near", 1);
    assert_code("E_CAPACITY:taxed", || f.restrict_platform(vec![taxed(4)], None));
    let fee = |i: u8| json!({"fee": {"key": key(i), "removed": true}});
    let mut f = fresh(Some(PLATFORM), base());
    restrict(&mut f, (0..4).map(fee).collect(), None);
    at("admin.near", 1);
    assert_code("E_CAPACITY:fee_keys", || f.restrict_platform(vec![fee(4)], None));
    // a lift frees room
    at("admin.near", 1);
    f.lift_restriction(U64(1));
    restrict(&mut f, vec![fee(4)], None);
}

#[test]
fn w8_5_lift() {
    let mut f = fresh(Some(PLATFORM), base());
    restrict(
        &mut f,
        vec![
            json!({"features": {"bit": 1, "on": false}}),
            json!({"home": {"chain": "eth", "removed": true}}),
        ],
        None,
    );
    restrict(&mut f, vec![json!({"features": {"bit": 2, "on": false}})], None);
    at("admin.near", 1);
    assert_code("E_NO_RESTRICTION", || f.lift_restriction(U64(7)));
    admin(|| f.lift_restriction(U64(1)));
    let e = events("platform_restriction_lifted");
    assert_eq!(e[0]["seq"], "3");
    assert_eq!(e[0]["lifted"], "1");
    assert_eq!(e[0]["items"].as_array().unwrap().len(), 2);
    let v = read_pages(&f, &[]);
    assert_eq!(v["restrict"], json!([{"at": "2", "features": {"bit": 2, "on": false}}]));
    at("admin.near", 1);
    assert_code("E_NO_RESTRICTION", || f.lift_restriction(U64(1)));
}

// ------------------------------------------------------------ W8-7..W8-9: init on platform code

/// W8-7 (U13): code that isn't platform-kind gets 1.3.0's arguments; platform-kind code gets the
/// config, what was paid and the owner's `follow`.
#[test]
fn w8_7_init_args() {
    let mut f = fresh(None, base());
    create(&mut f, "alice.near", None, Some(true));
    let (v, _, _) = init_call();
    assert!(v.get("platform").is_none() && v.get("follow").is_none(), "{v}");
    let mut f = fresh(Some(PLATFORM), base());
    restrict(&mut f, vec![json!({"features": {"bit": 1, "on": false}})], None);
    create(&mut f, "bob.near", None, Some(false));
    let (v, _, _) = init_call();
    // the init read: at today's listing every page the account compiles, each null when not published
    let all: Vec<String> = compiled_pages();
    let names: Vec<&str> = all.iter().map(String::as_str).collect();
    let config: Value = serde_json::from_str(v["platform"]["config"].as_str().unwrap()).unwrap();
    assert_eq!(config, read_pages(&f, &names));
    assert_eq!(config["pages"].as_object().unwrap().len(), N_PAGES);
    assert_eq!(v["follow"], false);
    let mut f = fresh(Some(PLATFORM), base());
    create(&mut f, "carol.near", None, None);
    let (v, _, _) = init_call();
    assert!(v.get("follow").is_none(), "absent = on");
}

/// W8-7 / W8-14: a gas key (`lanes`) or `follow: false` only on code that honours them.
#[test]
fn w8_7_unsupported_on_legacy_code() {
    let mut f = fresh(None, base());
    let d = f.min_funding().as_yoctonear();
    at("alice.near", d);
    assert_code("E_UNSUPPORTED", || {
        f.create_account(Some(DEVICE.parse().unwrap()), None, None, Some(gas_key(Some(4))), None, None)
    });
    at("alice.near", d);
    assert_code("E_UNSUPPORTED", || {
        f.create_account(Some(DEVICE.parse().unwrap()), None, None, None, Some(false), None)
    });
    at("alice.near", d);
    assert_code("E_LANES", || {
        f.create_account(Some(DEVICE.parse().unwrap()), None, None, Some(gas_key(Some(0))), None, None)
    });
    // platform code: a gas key with its lanes reaches init
    let mut f = fresh(Some(LAZY), base());
    create(&mut f, "bob.near", Some(gas_key(Some(4))), None);
    let (v, _, _) = init_call();
    assert_eq!(v["automation"]["lanes"], 4);
    let mut f = fresh(Some(LAZY), base());
    let d = f.min_funding().as_yoctonear();
    at("bob.near", d);
    assert_code("E_LANES", || {
        f.create_account(Some(DEVICE.parse().unwrap()), None, None, Some(gas_key(Some(17))), None, None)
    });
}

/// W8-8 (X-03, LR11): `init`'s gas from the code kind, the allowlist and the automation install.
#[test]
fn w8_8_init_gas() {
    let dcl = |n: usize| -> Vec<Dex> {
        let mut l = vec![Dex { id: aid("v2.ref-finance.near"), kind: DexKind::RheaClassic }];
        l.extend((0..n).map(|i| Dex { id: aid(&format!("dcl{i}.near")), kind: DexKind::RheaDcl }));
        l
    };
    let t = |g: Gas| g.as_gas() / 1_000_000_000_000;
    // 1.6.0 code: 1.3.0's 50 / 70 with up to one DCL entry, 20 more for the second
    assert_eq!(t(init_gas(CodeKind::default(), &dcl(0), false)), 50);
    assert_eq!(t(init_gas(CodeKind::default(), &dcl(1), false)), 50);
    assert_eq!(t(init_gas(CodeKind::default(), &dcl(1), true)), 70);
    assert_eq!(t(init_gas(CodeKind::default(), &dcl(2), false)), 70);
    assert_eq!(t(init_gas(CodeKind::default(), &dcl(2), true)), 90);
    // platform code: loading at the TA's cap + its measured burn + the margin, then what it
    // schedules
    let own = TA_LOAD_GAS + BURN_INIT_PLATFORM + GAS_MARGIN;
    // (DCL240-1: wNEAR only, whatever the DCL count)
    let reg = GAS_INIT_WRAP_REG + GAS_INIT_REG_CB;
    assert_eq!(init_gas(PLATFORM, &dcl(0), false).as_gas(), own + reg);
    assert_eq!(init_gas(PLATFORM, &dcl(2), false).as_gas(), own + reg);
    assert_eq!(init_gas(PLATFORM, &dcl(2), true).as_gas(), own + reg + GAS_INIT_AUTOMATION_CB);
    assert_eq!(init_gas(LAZY, &dcl(2), false).as_gas(), own, "lazy: no registrations (LR11)");
    assert_eq!(init_gas(LAZY, &dcl(2), true).as_gas(), own + GAS_INIT_AUTOMATION_CB);
    // the mirrors of trading-account's budgets
    assert_eq!(TA_LOAD_GAS, trading_account::cb_gas(0));
    assert_eq!(GAS_INIT_AUTOMATION_CB, trading_account::cb_gas(11 * TGAS));
    assert_eq!(GAS_INIT_REG_CB, trading_account::cb_gas(5 * TGAS));
    // the batch carries it
    let mut f = fresh(Some(LAZY), dcl(2));
    create(&mut f, "alice.near", Some(gas_key(Some(4))), None);
    let (_, gas, _) = init_call();
    assert_eq!(gas, own + GAS_INIT_AUTOMATION_CB);
    // the signed door's gas: on_auth's own + init's + on_create_intents', never below MIN_AUTH_GAS
    assert_eq!(auth_gas(CodeKind::default(), &dcl(0), false), MIN_AUTH_GAS);
    // (DCL240-1: no DCL part; WP5b, BURN_INIT_PLATFORM 85: the sum passes the floor with no automation key,
    // 205.4 TGas, and with one, 214.5, and is the gas asked)
    let sum = GAS_ON_AUTH_OWN + own + reg + GAS_ON_CREATE_INTENTS.as_gas();
    assert!(sum > MIN_AUTH_GAS.as_gas());
    assert_eq!(auth_gas(PLATFORM, &dcl(2), false).as_gas(), sum);
    let sum = sum + GAS_INIT_AUTOMATION_CB;
    assert!(sum > MIN_AUTH_GAS.as_gas());
    assert_eq!(auth_gas(PLATFORM, &dcl(2), true).as_gas(), sum);
    at("x.near", 0);
    assert_eq!(f.get_signed_config().min_auth_gas.0, auth_gas(LAZY, &dcl(2), true).as_gas());
}

/// W8-9 (UNR-D-01 2A): the factory pays zero treasury subsidy at `init` (`paid: "0"`, `min_funding()`
/// unchanged), records no `ga` debt, and newly created accounts self-fund from their own deposit.
#[test]
fn w8_9_allocation_paid_by_factory() {
    let mut f = fresh(Some(PLATFORM), base());
    publish(&mut f, &[relayer_page(0, 1, &[(40, key(9))])]);
    let d = f.min_funding().as_yoctonear();
    // (platform-kind code has no DCL part, DCL240-1)
    assert_eq!(d, MIN_FUNDING.as_yoctonear(), "unchanged by the config");
    at("alice.near", d);
    f.create_account(Some(DEVICE.parse().unwrap()), None, None, None, None, None).detach();
    let (v, _, transfer) = init_call();
    assert!(page_atoms("relayer:0") > 0);
    assert_eq!(v["platform"]["paid"], "0");
    let a = account_of(&f, "alice.near");
    let entry = (1 + 4 + a.as_str().len() as u128 + 40) * BYTE;
    assert_eq!(transfer, d - entry, "creator's deposit only, zero factory subsidy");
    assert_eq!(f.get_allocation(a.clone()), None);
    // the creation settles: no allocation_paid event and no ga debt
    with_results(FACTORY, vec![PromiseResult::Successful(vec![])]);
    f.on_create(aid("alice.near"), a.clone(), U128(d));
    assert!(events("allocation_paid").is_empty());
    assert_eq!(f.get_allocation(a.clone()), None);
    // a failed creation frees `created` and refunds creator's deposit
    at("bob.near", d);
    f.create_account(Some(DEVICE.parse().unwrap()), None, None, None, None, None).detach();
    let b = account_of(&f, "bob.near");
    assert_eq!(f.get_allocation(b.clone()), None);
    with_results(FACTORY, vec![PromiseResult::Failed]);
    f.on_create(aid("bob.near"), b.clone(), U128(d));
    assert_eq!(f.get_allocation(b.clone()), None);
    assert!(!f.created.contains(&b));
}

/// W8-9 (UNR-D-01 2A): even when the factory holds minimal balance below the old floor, creation
/// never defers platform init or emits `allocation_deferred` (accounts self-fund from `min_funding`).
#[test]
fn w8_9_allocation_deferred() {
    let mut f = fresh(Some(PLATFORM), base());
    let d = f.min_funding().as_yoctonear();
    let locked = locked_at_create(&f, "alice.near");
    let need = ALLOCATION_BYTES * BYTE + ALLOCATION_FLOOR.as_yoctonear();
    // even below the old floor, platform init still runs with paid: "0" and zero subsidy
    at_balance("alice.near", d, locked + need - 1);
    f.create_account(Some(DEVICE.parse().unwrap()), None, None, None, None, None).detach();
    let (v, _, _) = init_call();
    assert_eq!(v["platform"]["paid"], "0", "{v}");
    assert!(events("allocation_deferred").is_empty());
    assert_eq!(f.get_allocation(account_of(&f, "alice.near")), None);
}

/// The owed-refund guard: native NEAR held for a refund intents didn't take is never touched by
/// creation under 2A and remains intact until `retry_refund`.
#[test]
fn w8_9_owed_refunds_are_not_spent() {
    let mut f = fresh(Some(PLATFORM), base());
    with_results(FACTORY, vec![]);
    f.on_refund(aid("owner.near"), U128(5 * NEAR), U128(0), Err(PromiseError::Failed));
    assert_eq!(owed_near(), 5 * NEAR);
    let d = f.min_funding().as_yoctonear();
    let locked = locked_at_create(&f, "alice.near");
    let need = ALLOCATION_BYTES * BYTE + ALLOCATION_FLOOR.as_yoctonear();
    at_balance("alice.near", d, locked + need + 5 * NEAR - 1);
    f.create_account(Some(DEVICE.parse().unwrap()), None, None, None, None, None).detach();
    assert_eq!(init_call().0["platform"]["paid"], "0");
    assert_eq!(owed_near(), 5 * NEAR, "the owed 5 N stays untouched");
    at("anyone.near", 0);
    f.retry_refund(aid("owner.near"));
    assert_eq!(owed_near(), 0);
}

// ------------------------------------------------------------ W8-10: allocate_config

#[test]
fn w8_10_allocate_config() {
    let mut f = fresh(Some(PLATFORM), base());
    let a = account_of(&f, "alice.near");
    let amount = ALLOCATION_BYTES * BYTE;
    // only the account itself (a sub-account only this factory can have created)
    at("alice.near", amount);
    assert_code("E_NOT_ACCOUNT", || f.allocate_config(aid("alice.near")));
    at(a.as_str(), amount);
    assert_code("E_NOT_ACCOUNT", || f.allocate_config(aid("bob.near")));
    // under-funded (0 or < amount): never spends factory treasury; emits allocation_deferred, refunds any attached
    at(a.as_str(), 0);
    assert!(f.allocate_config(aid("alice.near")).is_none());
    assert_eq!(events("allocation_deferred")[0]["account"], a.as_str());
    assert_eq!(f.get_allocation(a.clone()), None);
    at(a.as_str(), amount - 1);
    assert!(f.allocate_config(aid("alice.near")).is_none());
    assert_eq!(events("allocation_deferred")[0]["account"], a.as_str());
    assert_eq!(f.get_allocation(a.clone()), None);
    let refund_short: u128 = get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a)
        .flat_map(|r| r.actions.iter())
        .filter_map(|act| match act {
            MockAction::Transfer { deposit, .. } => Some(deposit.as_yoctonear()),
            _ => None,
        })
        .sum();
    assert_eq!(refund_short, amount - 1);

    // caller-funded (>= amount): forwards attached deposit and records 0 treasury debt
    at(a.as_str(), amount);
    f.allocate_config(aid("alice.near")).unwrap().detach();
    let c = calls();
    let r = c.iter().find(|c| c.1 == "receive_allocation").unwrap();
    assert_eq!((r.0.as_str(), r.3, r.4), (a.as_str(), amount, GAS_RECEIVE_ALLOCATION.as_gas()));
    assert!(GAS_RECEIVE_ALLOCATION.as_gas() >= 16 * TGAS, "5d2: >= 2x the 7.90 TGas measured");
    assert!(amount >= 2_506 * BYTE, "5d2: the allocation and rl at its role cap");
    assert_eq!(
        amount,
        2_678 * BYTE,
        "config pages: pc's fixed part + 2 gens + 20 read seqs + relayer_was at 255 slots (doc §3.5)"
    );
    assert!(c.iter().any(|c| c.1 == "on_allocated"));
    assert_eq!(f.get_allocation(a.clone()), Some(U128(0)));
    // deduped while it holds one
    at(a.as_str(), amount);
    assert_code("E_ALLOCATED", || f.allocate_config(aid("alice.near")));
    // a failed receive_allocation: the record goes and the caller-funded deposit returns to `a`
    with_results(FACTORY, vec![PromiseResult::Failed]);
    f.on_allocated(a.clone(), U128(amount));
    assert_eq!(events("allocation_failed").len(), 1);
    assert_eq!(f.get_allocation(a.clone()), None);
    let refund_fail: u128 = get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a)
        .flat_map(|r| r.actions.iter())
        .filter_map(|act| match act {
            MockAction::Transfer { deposit, .. } => Some(deposit.as_yoctonear()),
            _ => None,
        })
        .sum();
    assert_eq!(refund_fail, amount);

    at(a.as_str(), amount);
    f.allocate_config(aid("alice.near")).unwrap().detach();
    with_results(FACTORY, vec![PromiseResult::Successful(vec![])]);
    f.on_allocated(a.clone(), U128(amount));
    assert_eq!(events("allocation_paid")[0]["amount"], amount.to_string());
    assert_eq!(f.get_allocation(a), Some(U128(0)));
}

// ------------------------------------------------------------ W8-11: min_funding

/// LR9: `min_funding()` follows the effective code: the DCL part only while it registers on DCL at
/// `init` (1.6.0 code). DCL240-1: platform-kind code (1.7.0+) never does, lazy or not.
#[test]
fn w8_11_min_funding_follows_code() {
    let mut f = fresh(None, base());
    let dcl = MIN_FUNDING.as_yoctonear() + DCL_REGISTRATION.as_yoctonear();
    at("x.near", 0);
    assert_eq!(f.min_funding().as_yoctonear(), dcl);
    admin(|| f.set_code_hash([8u8; 32].into(), Some(true), Some(PLATFORM)));
    at("x.near", 0);
    assert_eq!(f.min_funding(), MIN_FUNDING, "platform, not lazy: still no DCL part (DCL240-1)");
    admin(|| f.set_code_hash([9u8; 32].into(), Some(true), Some(LAZY)));
    at("x.near", 0);
    assert_eq!(f.min_funding(), MIN_FUNDING);
    // the kind is bound to the hash: another hash set without one registers again
    admin(|| f.set_code_hash([10u8; 32].into(), Some(true), None));
    at("x.near", 0);
    assert_eq!(f.min_funding().as_yoctonear(), dcl);
    assert_eq!(f.get_code_kind(), CodeKind::default());
    // and a 1.3.0 proposal pending at the deploy brings no kind with it
    admin(|| f.set_code_hash([9u8; 32].into(), Some(true), Some(LAZY)));
    write(
        KEY_PENDING_CODE,
        &PendingCode { code_hash: [11u8; 32].into(), signed_code: true, eta_ns: U64(T0) },
    );
    at("x.near", 0);
    assert_eq!(f.get_code_kind(), CodeKind::default());
    assert_eq!(f.min_funding().as_yoctonear(), dcl);
}

// ------------------------------------------------------------ W8-12: on_account_closed

/// CA9, C18, C19, C24's factory half: the account itself frees its id and any legacy allocation record.
#[test]
fn w8_12_on_account_closed() {
    let mut f = fresh(Some(PLATFORM), base());
    create(&mut f, "alice.near", None, None);
    let a = account_of(&f, "alice.near");
    assert_eq!(f.get_allocation(a.clone()), None, "2A self-funded create writes no ga record");
    with_results(FACTORY, vec![PromiseResult::Successful(vec![])]);
    f.on_create(aid("alice.near"), a.clone(), U128(NEAR));
    // nobody else, and not for another owner
    at("alice.near", 0);
    assert_code("E_NOT_ACCOUNT", || f.on_account_closed(aid("alice.near")));
    at(a.as_str(), 0);
    assert_code("E_NOT_ACCOUNT", || f.on_account_closed(aid("bob.near")));
    at("alice.near", NEAR);
    assert_code("E_EXISTS", || f.create_account(Some(DEVICE.parse().unwrap()), None, None, None, None, None));
    // 2A account closes cleanly with 0 attached
    at(a.as_str(), 0);
    f.on_account_closed(aid("alice.near"));
    let e = &events("account_closed")[0];
    assert_eq!(e["account"], a.as_str());
    assert_eq!((e["returned"].clone(), e["paid"].clone()), (json!("0"), Value::Null));
    assert_eq!(f.get_allocation(a.clone()), None);
    // twice is harmless (a shell's later close)
    at(a.as_str(), 0);
    f.on_account_closed(aid("alice.near"));
    // Legacy ga<account> allocation requires full repayment before removing created / alloc_key
    let legacy_paid = ALLOCATION_BYTES * BYTE;
    f.created.insert(a.clone());
    env::storage_write(&alloc_key(&a), &legacy_paid.to_le_bytes());
    at(a.as_str(), legacy_paid - 1);
    assert_code("E_REPAY_ALLOCATION", || f.on_account_closed(aid("alice.near")));
    assert!(f.created.contains(&a));
    assert_eq!(f.get_allocation(a.clone()), Some(U128(legacy_paid)));
    at(a.as_str(), legacy_paid);
    f.on_account_closed(aid("alice.near"));
    assert!(!f.created.contains(&a));
    assert_eq!(f.get_allocation(a.clone()), None);
    // C18: the owner can create again (old balances under the same id reappear)
    create(&mut f, "alice.near", None, None);
    assert!(init_call().0.get("platform").is_some());
    // C19: the delete had failed, so the account still exists: the batch fails, everything is
    // refunded, the id is free again, and closed_key remains set until creation succeeds
    with_results(FACTORY, vec![PromiseResult::Failed]);
    f.on_create(aid("alice.near"), a.clone(), U128(NEAR));
    assert_eq!(events("create_failed").len(), 1);
    assert_eq!(f.get_allocation(a.clone()), None);
    assert!(env::storage_has_key(&closed_key(&a)));
    let refund = get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == aid("alice.near"))
        .flat_map(|r| r.actions.clone())
        .find_map(|x| match x {
            MockAction::Transfer { deposit, .. } => Some(deposit.as_yoctonear()),
            _ => None,
        });
    assert_eq!(refund, Some(NEAR));
}

// ------------------------------------------------------------ W8-13: CreateMsg v2

fn msg_json(v: Value) -> String {
    v.to_string()
}

/// U5: `follow` and `lanes` ride inside the owner's signed message (v2), never a relayer argument;
/// v1 stays accepted (follow on) and may not carry them.
#[test]
fn w8_13_create_msg_v2() {
    let base_msg = |v: u8| json!({"v": v, "device_public_keys": [DEVICE], "caps": null, "automation": null});
    assert!(parse_create_msg(&msg_json(base_msg(1))).is_ok());
    assert!(parse_create_msg(&msg_json(base_msg(2))).is_ok());
    for bad in [
        json!({"v": 1, "device_public_keys": [DEVICE], "caps": null, "automation": null, "follow": false}),
        json!({"v": 1, "device_public_keys": [DEVICE], "caps": null,
               "automation": {"public_key": key(200), "allowance": "0", "weekly_yocto": null, "lanes": 4}}),
        json!({"v": 3, "device_public_keys": [DEVICE], "caps": null, "automation": null}),
        json!({"v": 2, "device_public_keys": [DEVICE], "caps": null, "automation": null, "relayer": "x"}),
        json!({"v": 2, "device_public_keys": [DEVICE], "caps": null, "automation": null, "follow": "no"}),
    ] {
        assert!(parse_create_msg(&msg_json(bad.clone())).is_err(), "{bad}");
    }
    let m = parse_create_msg(&msg_json(json!({"v": 2, "device_public_keys": [DEVICE], "caps": null,
        "automation": {"public_key": key(200), "allowance": "0", "weekly_yocto": null, "lanes": 4}, "follow": false})))
    .unwrap();
    assert_eq!((m.follow, m.automation.unwrap().lanes), (Some(false), Some(4)));
}

fn signed_create(s: &Signer, m: &str, min_gas_tgas: u64) -> MultiPayload {
    signed_create_with(s, m, min_gas_tgas, NEAR)
}

fn signed_create_with(s: &Signer, m: &str, min_gas_tgas: u64, deposit: u128) -> MultiPayload {
    let items = json!([{"intent": "auth_call", "contract_id": FACTORY, "msg": m,
        "attached_deposit": deposit.to_string(), "min_gas": (min_gas_tgas * TGAS).to_string()}])
    .to_string();
    s.sign_intents(
        Standard::WebAuthn,
        &BodySpec {
            signer_id: s.owner_id(),
            verifying_contract: "intents.near".into(),
            deadline_ns: T0 + 60_000_000_000,
            nonce: owner_auth::versioned_nonce([1, 2, 3, 4], T0 + 60_000_000_000, [9; 15]),
            items_json: items,
        },
    )
}

/// U5 end to end: the signed `follow` reaches `init`; the relayer can't add it; code that can't
/// honour it refuses the precommit, and refunds when the code changed after it; the auth call
/// must carry `init`'s gas.
#[test]
fn w8_13_signed_follow_and_gas() {
    let mut f = fresh(Some(LAZY), base());
    let s = Signer::p256("v2");
    let m = msg_json(
        json!({"v": 2, "device_public_keys": [DEVICE], "caps": null, "automation": null, "follow": false}),
    );
    let mp = signed_create(&s, &m, 200);
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    f.create_via_intents(mp).detach();
    testing_env!(ctx("intents.near", NEAR, 100 * NEAR + NEAR).build());
    f.on_auth(aid(&s.owner_id()), m.clone());
    let (v, _, _) = init_call();
    assert_eq!(v["follow"], false);
    assert!(v["owner_auth"].is_object());
    // too little gas for init: refused at the precommit (nothing held yet)
    let mut f =
        fresh(Some(PLATFORM), [base(), vec![Dex { id: aid("dcl2.near"), kind: DexKind::RheaDcl }]].concat());
    let need = auth_gas(PLATFORM, &f.dexes(), true).as_gas();
    // WP5b (BURN_INIT_PLATFORM 85): init's gas puts the need past the floor
    assert!(need > MIN_AUTH_GAS.as_gas());
    let auto = json!({"v": 2, "device_public_keys": [DEVICE], "caps": null,
        "automation": {"public_key": key(200), "allowance": "0", "weekly_yocto": null, "lanes": 4}});
    let s2 = Signer::p256("gas");
    let d2 = 2 * NEAR;
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    assert_code("E_INTENT", || {
        f.create_via_intents(signed_create_with(&s2, &auto.to_string(), need.div_ceil(TGAS) - 1, d2))
    });
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    f.create_via_intents(signed_create_with(&s2, &auto.to_string(), need.div_ceil(TGAS), d2)).detach();
    // the auth call arrives with less than it needs: refunded, never a panic
    testing_env!(ctx("intents.near", d2, 102 * NEAR).prepaid_gas(Gas::from_tgas(150)).build());
    f.on_auth(aid(&s2.owner_id()), auto.to_string());
    assert_eq!(events("create_refunded")[0]["reason"], "gas");
    // legacy code: `follow: false` refused at the precommit; a code switch after it refunds
    let mut f = fresh(None, base());
    let s3 = Signer::p256("legacy");
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    assert_code("E_UNSUPPORTED", || f.create_via_intents(signed_create(&s3, &m, 200)));
    let mut f = fresh(Some(LAZY), base());
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    f.create_via_intents(signed_create(&s3, &m, 200)).detach();
    admin(|| f.set_code_hash([7u8; 32].into(), Some(true), None));
    testing_env!(ctx("intents.near", NEAR, 101 * NEAR).build());
    f.on_auth(aid(&s3.owner_id()), m.clone());
    assert_eq!(events("create_refunded")[0]["reason"], "unsupported");
}

// ------------------------------------------------------------ C70-40: the builder approval at creation

fn approval(builder: &str, max_fee: u32) -> BuilderApproval {
    BuilderApproval { builder: aid(builder), max_fee }
}

/// Both doors carry one approval to platform-kind code's `init` (as `approve_builder`, the account's own
/// check runs there); the factory refuses what the account would (past 1%, the account itself) before the
/// batch, legacy code never gets one (`E_UNSUPPORTED`), a v1 message can't carry one, and the relayer can't add
/// one (it rides inside the owner's signed message).
#[test]
fn c70_40_create_carries_one_builder_approval() {
    // the NEAR-wallet door
    let mut f = fresh(Some(PLATFORM), base());
    let d = f.min_funding().as_yoctonear();
    at("alice.near", d);
    f.create_account(
        Some(DEVICE.parse().unwrap()),
        None,
        None,
        None,
        None,
        Some(approval("partner.near", 700)),
    )
    .detach();
    let (v, _, _) = init_call();
    assert_eq!(v["approve_builder"], json!({"builder": "partner.near", "max_fee": 700}));
    let mut f = fresh(Some(PLATFORM), base());
    create(&mut f, "carol.near", None, None);
    let (v, _, _) = init_call();
    assert!(v.get("approve_builder").is_none(), "absent: none");
    for (owner, a, code) in [
        ("bob.near", approval("partner.near", 1_001), "E_BUILDER_FEE"),
        ("dave.near", approval("self-placeholder", 1), "E_BUILDER"),
    ] {
        let mut f = fresh(Some(PLATFORM), base());
        let a = if a.builder.as_str() == "self-placeholder" {
            approval(account_of(&f, owner).as_str(), 1)
        } else {
            a
        };
        at(owner, d);
        assert_code(code, || {
            f.create_account(Some(DEVICE.parse().unwrap()), None, None, None, None, Some(a))
        });
    }
    let mut f = fresh(None, base());
    let legacy = f.min_funding().as_yoctonear();
    at("erin.near", legacy);
    assert_code("E_UNSUPPORTED", || {
        f.create_account(
            Some(DEVICE.parse().unwrap()),
            None,
            None,
            None,
            None,
            Some(approval("partner.near", 7)),
        )
    });
    // the signed door: v2 only
    let with = |v: u8| {
        msg_json(json!({"v": v, "device_public_keys": [DEVICE], "caps": null, "automation": null,
            "approve_builder": {"builder": "partner.near", "max_fee": 250}}))
    };
    assert!(parse_create_msg(&with(1)).is_err());
    assert_eq!(parse_create_msg(&with(2)).unwrap().approve_builder.map(|a| a.max_fee), Some(250));
    let bad = msg_json(json!({"v": 2, "device_public_keys": [DEVICE], "caps": null, "automation": null,
        "approve_builder": {"builder": "partner.near", "max_fee": 250, "x": 1}}));
    assert!(parse_create_msg(&bad).is_err(), "unknown fields refused");
    let mut f = fresh(Some(LAZY), base());
    let s = Signer::p256("b40");
    let m = with(2);
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    f.create_via_intents(signed_create(&s, &m, 200)).detach();
    testing_env!(ctx("intents.near", NEAR, 100 * NEAR + NEAR).build());
    f.on_auth(aid(&s.owner_id()), m.clone());
    let (v, _, _) = init_call();
    assert_eq!(v["approve_builder"], json!({"builder": "partner.near", "max_fee": 250}));
    assert!(v["owner_auth"].is_object());
    // past 1% in the signed message: refused at the precommit
    let s2 = Signer::p256("b40-2");
    let m2 = msg_json(json!({"v": 2, "device_public_keys": [DEVICE], "caps": null, "automation": null,
        "approve_builder": {"builder": "partner.near", "max_fee": 1_001}}));
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    assert_code("E_BUILDER_FEE", || f.create_via_intents(signed_create(&s2, &m2, 200)));
    // legacy code: refused at the precommit
    let mut f = fresh(None, base());
    let s3 = Signer::p256("b40-3");
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    assert_code("E_UNSUPPORTED", || f.create_via_intents(signed_create(&s3, &m, 200)));
}

// ------------------------------------------------------------ the WP8 rules

fn pg(name: &str, v: Value) -> (String, Value) {
    (name.to_string(), v)
}

/// R-1 / R-2: relayer additions on their page's slots (32..255 over `relayer:0..3`), a slot names one key
/// and a key one slot within a `gen`, and a key a page dropped is never listed again.
#[test]
fn r1_r2_relayer_index() {
    let mut f = fresh(Some(PLATFORM), base());
    let rel =
        |ks: &[(usize, u8)]| relayer_page(0, 1, &ks.iter().map(|(i, k)| (*i, key(*k))).collect::<Vec<_>>());
    for (bad, code) in [
        (rel(&[(31, 1)]), "E_PAGE_RANGE"),
        (rel(&[(88, 1)]), "E_PAGE_RANGE"),
        (relayer_page(3, 1, &[(255, key(1))]), "E_PAGE_RANGE"),
        (pg("relayer:0", json!({"gen": 1, "keys": [{"idx": 40, "key": "nope"}]})), "E_SECTION:relayer:0"),
        (pg("relayer:0", json!({"keys": []})), "E_SECTION:relayer:0"),
        (pg("relayer:0", json!({"gen": 1, "keys": [], "x": 1})), "E_SECTION:relayer:0"),
        (pg("relayer:0", json!({"gen": -1, "keys": []})), "E_SECTION:relayer:0"),
    ] {
        at("admin.near", 1);
        assert_code(code, || f.set_platform_config(secs(std::slice::from_ref(&bad))));
    }
    publish(&mut f, &[rel(&[(32, 1), (33, 2)])]);
    for (bad, code) in [(rel(&[(32, 3)]), "E_RELAYER_IDX"), (rel(&[(34, 1)]), "E_RELAYER_IDX")] {
        at("admin.near", 1);
        assert_code(code, || f.set_platform_config(secs(std::slice::from_ref(&bad))));
    }
    // one slot per key across pages
    at("admin.near", 1);
    assert_code("E_RELAYER_IDX", || f.set_platform_config(secs(&[relayer_page(1, 1, &[(88, key(1))])])));
    publish(&mut f, &[rel(&[(32, 1)])]); // key 2 dropped
    for bad in [rel(&[(32, 1), (33, 2)]), rel(&[(32, 1), (40, 2)]), relayer_page(2, 1, &[(150, key(2))])] {
        at("admin.near", 1);
        assert_code("E_KEY_RETIRED", || f.set_platform_config(secs(std::slice::from_ref(&bad))));
    }
    // its slot stays its own: no other key takes it
    at("admin.near", 1);
    assert_code("E_RELAYER_IDX", || f.set_platform_config(secs(&[rel(&[(33, 5)])])));
    publish(&mut f, &[rel(&[(32, 1), (34, 6)])]);
    // the last slot (KEY_SLOTS 255: 223 additions per gen, CTO ruling Q1)
    publish(&mut f, &[relayer_page(3, 1, &[(254, key(7))])]);
    // a removed page retires its keys
    remove_pages(&mut f, &["relayer:3"]);
    assert_eq!(
        index_of(&f, "retired")["items"],
        json!([{"kind": "relayer", "key": key(2)}, {"kind": "relayer", "key": key(7)}])
    );
}

/// R-2 (5d2): a property over random publications and refusals: no index is ever given to two keys
/// and no key to two indices.
#[test]
fn r2_no_index_to_two_keys() {
    use proptest::prelude::*;
    let mut runner =
        proptest::test_runner::TestRunner::new(ProptestConfig { cases: 48, ..Default::default() });
    runner
        .run(&proptest::collection::vec((any::<bool>(), 32usize..40, 0u8..6), 1..20), |ops| {
            let mut f = fresh(Some(PLATFORM), base());
            for (publ, idx, k) in ops {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if publ {
                        publish(&mut f, &[relayer_page(0, 1, &[(idx, key(k))])]);
                    } else {
                        restrict(
                            &mut f,
                            vec![json!({"relayer": {"key": key(k), "idx": idx, "refused": true}})],
                            None,
                        );
                    }
                }));
                let t = relayer_table();
                for (i, (a, ka)) in t.slots.iter().enumerate() {
                    for (b, kb) in t.slots[..i].iter() {
                        prop_assert!(a != b && ka != kb, "{:?}", t.slots);
                    }
                }
            }
            Ok(())
        })
        .unwrap();
}

/// R-3: a fee key the published page dropped is never listed again.
#[test]
fn r3_fee_key_never_again() {
    let mut f = fresh(Some(PLATFORM), base());
    publish(&mut f, &[("fee", json!({"fee_keys": [key(1), key(2)]}))]);
    publish(&mut f, &[("fee", json!({"fee_keys": [key(1)]}))]);
    at("admin.near", 1);
    assert_code("E_KEY_RETIRED", || f.set_platform_config(secs(&[("fee", json!({"fee_keys": [key(2)]}))])));
    at("admin.near", 1);
    assert_code("E_SECTION:fee", || f.set_platform_config(secs(&[("fee", json!({"fee_keys": ["nope"]}))])));
    // a removed page drops its keys too
    remove_pages(&mut f, &["fee"]);
    at("admin.near", 1);
    assert_code("E_KEY_RETIRED", || f.set_platform_config(secs(&[("fee", json!({"fee_keys": [key(1)]}))])));
}

/// Overlay page `venues:0` at gen 1.
fn overlay(entries: Value) -> (String, Value) {
    overlay_page(0, 1, entries)
}

/// R-7, W8-16: overlay indices append-only within a `gen` (an index names one id, an id one index), each
/// on its page's range, unique; no `storage_top_up_day`; the base page holds patches only.
#[test]
fn r7_venue_index() {
    let mut f = fresh(Some(PLATFORM), base());
    publish(&mut f, &[overlay(json!([{"id": "pool.newdex.near", "idx": 0, "family": "RheaClassic"}]))]);
    for (bad, code) in [
        (overlay(json!([{"id": "other.near", "idx": 0, "family": "RheaClassic"}])), "E_VENUE_IDX"),
        (overlay(json!([{"id": "pool.newdex.near", "idx": 1, "family": "RheaClassic"}])), "E_VENUE_IDX"),
        (
            overlay_page(1, 1, json!([{"id": "pool.newdex.near", "idx": 28, "family": "RheaClassic"}])),
            "E_VENUE_IDX",
        ),
        (overlay_page(7, 1, json!([{"id": "x.near", "idx": 224, "family": "RheaClassic"}])), "E_VENUE_IDX"),
        (overlay(json!([{"id": "x.near", "idx": 28}])), "E_PAGE_RANGE"),
        (overlay(json!([{"id": "x.near"}])), "E_PAGE_RANGE"),
        (pg("venues", json!([{"id": "x.near", "idx": 2}])), "E_PAGE_RANGE"),
        (overlay(json!([{"id": "x.near", "idx": 2}, {"id": "y.near", "idx": 2}])), "E_VENUE_DUPLICATE"),
        (overlay(json!([{"id": "x.near", "idx": 2}, {"id": "x.near", "idx": 3}])), "E_VENUE_DUPLICATE"),
        (
            overlay(json!([{"id": "x.near", "idx": 2, "storage_top_up_day": "1"}])),
            "E_VENUE_FIELD:storage_top_up_day",
        ),
        (overlay(json!({"id": "x.near"})), "E_SECTION:venues:0"),
        (pg("venues:0", json!([{"id": "x.near", "idx": 2}])), "E_SECTION:venues:0"),
        (pg("venues", json!({"id": "x.near"})), "E_SECTION:venues"),
    ] {
        at("admin.near", 1);
        assert_code(code, || f.set_platform_config(secs(std::slice::from_ref(&bad))));
    }
    // re-typed in place keeps its index (5e: an identity corrected in place)
    publish(&mut f, &[overlay(json!([{"id": "pool.newdex.near", "idx": 0, "family": "RheaDcl"}]))]);
}

/// R-8, R-9, R-10: no overlap with a base row (ever listed), another entry (on any page) or one ever
/// listed (with the family it was last listed with); base rows never overlap each other or an overlay
/// venue; overlay ids sane.
#[test]
fn r8_r9_r10_overlap_and_ids() {
    let mut f = fresh(Some(PLATFORM), base());
    for (bad, code) in [
        // a base id is a patch, never an overlay entry
        (json!([{"id": "v2.ref-finance.near", "idx": 0, "family": "RheaClassic"}]), "E_VENUE_OVERLAP"),
        // one label under the base Shards factory (a label family)
        (
            json!([{"id": "tok.factory.shardsmarket.near", "idx": 0, "family": "RheaClassic"}]),
            "E_VENUE_OVERLAP",
        ),
        // a label family over an exact base row
        (
            json!([{"id": "ref-finance.near", "idx": 0, "family": {"TokenCurve": "NearFun"}}]),
            "E_VENUE_OVERLAP",
        ),
        // two newcomers that overlap, either order
        (
            json!([{"id": "pad.near", "idx": 0, "family": {"TokenCurve": "NearFun"}}, {"id": "a.pad.near", "idx": 1}]),
            "E_VENUE_OVERLAP",
        ),
        (
            json!([{"id": "a.pad.near", "idx": 0}, {"id": "pad.near", "idx": 1, "family": {"TokenCurve": "NearFun"}}]),
            "E_VENUE_OVERLAP",
        ),
        // an unknown family reads as a label family
        (
            json!([{"id": "fut.near", "idx": 0, "family": "Future"}, {"id": "a.fut.near", "idx": 1, "family": "RheaClassic"}]),
            "E_VENUE_OVERLAP",
        ),
        (json!([{"id": "wrap.near", "idx": 0}]), "E_VENUE_ID"),
        (json!([{"id": "intents.near", "idx": 0}]), "E_VENUE_ID"),
        (json!([{"id": FACTORY, "idx": 0}]), "E_VENUE_ID"),
        (json!([{"id": "0123456789abcdef.trade.unrlzd.near", "idx": 0}]), "E_VENUE_ID"),
        (json!([{"id": "a".repeat(64), "idx": 0}]), "E_VENUE_ID"),
        (json!([{"id": "Bad Id", "idx": 0}]), "E_VENUE_ID"),
    ] {
        at("admin.near", 1);
        assert_code(code, || f.set_platform_config(secs(&[overlay(bad.clone())])));
    }
    // a refused set writes nothing (the door writes after every check: the unit mock keeps a panicked
    // call's writes, a chain doesn't)
    assert_eq!(index_of(&f, "overlay_rows")["total"], 0);
    assert_eq!(index_of(&f, "venues")["total"], 0);
    // a removed exact entry keeps its space (its recovery row) against an overlapping label entry,
    // not against an unrelated exact one
    publish(&mut f, &[overlay(json!([{"id": "pool.near", "idx": 0, "family": "RheaClassic"}]))]);
    publish(&mut f, &[overlay(json!([]))]);
    assert_eq!(events("platform_config_set")[0]["delisted"], json!(["pool.near"]));
    at("admin.near", 1);
    assert_code("E_VENUE_OVERLAP", || {
        f.set_platform_config(secs(&[overlay(
            json!([{"id": "near", "idx": 1, "family": {"TokenCurve": "NearFun"}}]),
        )]))
    });
    publish(
        &mut f,
        &[overlay(json!([
            {"id": "x.pool.near", "idx": 1, "family": "RheaClassic"},
            {"id": "lab.near", "idx": 2, "family": {"TokenCurve": "NearFun"}},
            {"id": "c.dad.near", "idx": 3, "family": "RheaClassic"}
        ]))],
    );
    // a base list never overlaps itself (5e n1) or an overlay venue ever listed
    let d = |id: &str, kind: DexKind| Dex { id: aid(id), kind };
    at("admin.near", 1);
    assert_code("E_BAD_ALLOWLIST", || {
        f.set_dex_allowlist(vec![
            d("tok.factory.shardsmarket.near", DexKind::RheaClassic),
            d("factory.shardsmarket.near", DexKind::ShardsToken),
        ])
    });
    for l in [
        // an id ever listed (removed since: its recovery row)
        vec![d("pool.near", DexKind::RheaClassic)],
        // one label under a label-family id listed (the parent lookup)
        vec![d("a.lab.near", DexKind::RheaClassic)],
        // a label family over an id listed one label under it (the marker lookup)
        vec![d("dad.near", DexKind::ShardsToken)],
    ] {
        at("admin.near", 1);
        assert_code("E_BAD_ALLOWLIST", || f.set_dex_allowlist(l.clone()));
    }
    at("admin.near", 1);
    assert_code("E_BAD_ALLOWLIST", || f.set_verifier(aid("pool.near")));
    // and an overlay entry never overlaps a base row the factory has had (accounts keep theirs)
    admin(|| f.set_dex_allowlist(vec![d("v2.ref-finance.near", DexKind::RheaClassic)]));
    at("admin.near", 1);
    assert_code("E_VENUE_OVERLAP", || {
        f.set_platform_config(secs(&[overlay(
            json!([{"id": "dex.intear.near", "idx": 2, "family": "Plach"}]),
        )]))
    });
    // across pages: a label family on one page, an id one label under it on another
    publish(
        &mut f,
        &[overlay_page(1, 1, json!([{"id": "pad2.near", "idx": 28, "family": {"TokenCurve": "NearFun"}}]))],
    );
    at("admin.near", 1);
    assert_code("E_VENUE_OVERLAP", || {
        f.set_platform_config(secs(&[overlay_page(2, 1, json!([{"id": "a.pad2.near", "idx": 56}]))]))
    });
}

/// R-11 (5e N1; doc §3.4): the applied-config bound counts every published page's atoms; recovery rows
/// left by a de-listing are each account's own and no longer count (they made a lifetime lock: the sum
/// only grew).
#[test]
fn r11_pc_bound() {
    let mut f = fresh(Some(PLATFORM), base());
    let tok: Vec<String> = (0..5).map(|j| format!("t{j}.{}.near", "y".repeat(55))).collect();
    let entry = |p: &str, i: usize| {
        json!({"id": format!("{p}{i:03}.{}.near", "x".repeat(50)), "idx": i, "family": "RheaClassic",
               "token_rule": {"exact": tok}})
    };
    // 20 a page (each page within P), at indices 28k..28k+20
    let pages = |p: &str, n: usize| -> Vec<(String, Value)> {
        (0..n.div_ceil(20))
            .map(|k| {
                let es: Vec<Value> =
                    (0..n).filter(|j| j / 20 == k).map(|j| entry(p, 28 * k + j % 20)).collect();
                overlay_page(k, 1, Value::Array(es))
            })
            .collect()
    };
    let room = MAX_PC_BYTES - PC_FIXED_BYTES - PC_COMPILED_RESERVE;
    let atom = venue_entries(&json!([entry("v", 0)]).to_string())[0].atom;
    let n = room / atom;
    assert!(n <= OVERLAY_SLOTS && n > 40, "{n}");
    publish(&mut f, &pages("v", n));
    at("admin.near", 1);
    assert_code("E_PC_SIZE", || f.set_platform_config(secs(&pages("v", n + 1))));
    // removing the last page frees its entries' whole atoms: as many new ids fit there again
    let last = (n - 1) / 20;
    let m = n - 20 * last;
    assert!(2 * m < OVERLAY_PAGE_SLOTS, "{m}");
    let name = format!("venues:{last}");
    remove_pages(&mut f, &[name.as_str()]);
    assert_eq!(events("platform_config_set")[0]["delisted"].as_array().unwrap().len(), m);
    // (the removed ids keep their indices in this gen: the new ids take the page's free ones)
    let refill: Vec<Value> = (0..m).map(|j| entry("w", 28 * last + m + j)).collect();
    publish(&mut f, &[overlay_page(last, 1, Value::Array(refill.clone()))]);
    let mut over = refill;
    over.push(entry("u", 28 * last + 2 * m));
    at("admin.near", 1);
    assert_code("E_PC_SIZE", || f.set_platform_config(secs(&[overlay_page(last, 1, Value::Array(over))])));
}

/// R-12, R-13: the 1Click key index (next index only, deduped by key, <= 256, idx 0 reserved for
/// ONECLICK_MANAGER_KEY) and the co-signer indices per role.
#[test]
fn r12_r13_key_indices() {
    let mut f = fresh(Some(PLATFORM), base());
    let oc = |ks: &[(u16, u8)]| json!({"keys": ks.iter().map(|(i, k)| json!({"idx": i, "key": key(*k)})).collect::<Vec<_>>(), "max_slippage_bps": 100, "max_loss_bps": 150});
    publish(&mut f, &[("oneclick", oc(&[(1, 1), (2, 2)]))]);
    for bad in [oc(&[(0, 3)]), oc(&[(4, 3)]), oc(&[(2, 3)]), oc(&[(3, 1)])] {
        at("admin.near", 1);
        assert_code("E_ONECLICK_IDX", || f.set_platform_config(secs(&[("oneclick", bad.clone())])));
    }
    publish(&mut f, &[("oneclick", oc(&[(2, 2), (3, 3)]))]);
    restrict(&mut f, vec![json!({"oneclick": {"key": {"idx": 1, "key": key(1)}, "removed": true}})], None);
    at("admin.near", 1);
    assert_code("E_ONECLICK_IDX", || {
        f.restrict_platform(
            vec![json!({"oneclick": {"key": {"idx": 9, "key": key(1)}, "removed": true}})],
            None,
        )
    });
    let cs = |ks: &[(u16, u8)]| json!({"relayer": {"keys": ks.iter().map(|(i, k)| json!({"idx": i, "key": key(*k)})).collect::<Vec<_>>(), "k": 1}, "max_age": 20});
    publish(&mut f, &[("cosign", cs(&[(16, 1), (21, 2)]))]);
    for bad in [cs(&[(16, 3)]), cs(&[(17, 1)]), cs(&[(64, 4)])] {
        at("admin.near", 1);
        assert_code("E_COSIGN_IDX", || f.set_platform_config(secs(&[("cosign", bad.clone())])));
    }
    restrict(&mut f, vec![json!({"cosign": {"key": {"idx": 21, "key": key(2)}, "removed": true}})], None);
    at("admin.near", 1);
    assert_code("E_COSIGN_IDX", || {
        f.restrict_platform(
            vec![json!({"cosign": {"key": {"idx": 22, "key": key(2)}, "removed": true}})],
            None,
        )
    });
}

// ------------------------------------------------------------ the mirror of trading-account 1.7.0

use trading_account::platform::model as ta_model;
use trading_account::platform::parse as ta_parse;
use trading_account::platform::records as ta_records;

fn ta_base() -> Vec<trading_account::Dex> {
    serde_json::from_value(serde_json::to_value(base()).unwrap()).unwrap()
}

/// The constants the factory checks against are trading-account's. The two WP6 deltas (until WP6
/// is merged here): the retired `max_order_ttl_days` limit and `VenueSpec.storage_top_up_day`.
#[test]
fn ta_mirror_constants() {
    assert_eq!(OVERLAY_SLOTS, ta_model::OVERLAY_SLOTS);
    assert_eq!(COMPILED_KEY_SLOTS, ta_model::COMPILED_KEY_SLOTS);
    assert_eq!(COSIGN_KEY_SLOTS, ta_model::COSIGN_KEY_SLOTS);
    assert_eq!(MAX_COSIGN_KEYS as u128, ta_model::COSIGN_K_MAX);
    assert_eq!(
        (COSIGN_MAX_AGE.0 as u128, COSIGN_MAX_AGE.1 as u128),
        (ta_model::COSIGN_MAX_AGE_MIN, ta_model::COSIGN_MAX_AGE_MAX)
    );
    assert_eq!(TAX_GAS, (ta_model::TAX_VIEW_GAS_MIN, ta_model::TAX_VIEW_GAS_MAX));
    assert_eq!(
        (ONECLICK_SLIPPAGE_MIN, ONECLICK_LOSS_MIN),
        (ta_model::ONECLICK_SLIPPAGE_MIN, ta_model::ONECLICK_LOSS_MIN)
    );
    assert_eq!(
        (MAX_PROGRAM_LEN, PLACH_PROGRAM_SEED),
        (ta_model::MAX_PROGRAM_LEN, ta_model::PLACH_PROGRAM_SEED)
    );
    assert_eq!(
        (N_PATCHES, N_PROGRAMS_OFF, N_TAXED_ADDED, N_FEE_KEYS_OFF),
        (
            ta_records::N_PATCHES,
            ta_records::N_PROGRAMS_OFF,
            ta_records::N_TAXED_ADDED,
            ta_records::N_FEE_KEYS_OFF
        )
    );
    // Config pages (docs/contracts/ta-170-config-pages.md §0 Q1/Q10, §3.4, §3.5): each the TA's own value
    // (KEY_SLOTS 255 on both sides, the lead's ruling on CTO ruling 2, 18 Nov)
    assert_eq!((KEY_SLOTS, MAX_RELAYER_ADDS), (255, 223));
    assert_eq!(KEY_SLOTS, ta_model::KEY_SLOTS, "mirror ta_model::KEY_SLOTS");
    assert_eq!(MAX_RELAYER_ADDS, ta_model::MAX_RELAYER_ADDS, "mirror ta_model::MAX_RELAYER_ADDS");
    // (WP5b W2, CTO ruling Q-G: the account holds no `pc` bound any more; MAX_PC_BYTES bounds what the factory
    // publishes, `E_PC_SIZE`, alone, so it mirrors nothing)
    assert_eq!(
        (OVERLAY_PAGES, OVERLAY_PAGE_SLOTS, RELAYER_PAGES, RELAYER_PAGE_SLOTS, N_PAGES),
        (
            ta_model::N_OVERLAY_PAGES,
            ta_model::OVERLAY_PAGE_IDX,
            ta_model::N_RELAYER_PAGES,
            ta_model::RELAYER_PAGE_SLOTS,
            ta_model::N_PAGES
        )
    );
    // borsh(Pc::compiled): the fixed part of the applied config (+ 2 gens, + 20 read seqs, relayer_was at
    // 255 slots)
    let pc = ta_records::Pc::compiled(75);
    assert_eq!(PC_FIXED_BYTES, near_sdk::borsh::to_vec(&pc).unwrap().len(), "mirror borsh(Pc::compiled)");
    assert_eq!(PC_FIXED_BYTES, 644);
    // the fixed allocation the factory pays = the TA's px + pc's fixed part + ps (each with its key and the
    // protocol's 40 B per record) + rl at its role cap (8 secp256k1 keys: 620 B, trading-account
    // v170_dispatch::rl_sizes_are_pinned_for_wp8, which pins the same 2,678)
    let rec = |k: &[u8], n: usize| k.len() + n + 40;
    let fixed = rec(ta_records::K_PX, ta_records::PX_BYTES)
        + rec(ta_records::K_PC, PC_FIXED_BYTES)
        + rec(ta_records::K_PS, 8);
    assert_eq!((fixed, fixed + 620), (2_058, 2_678));
    assert_eq!(ALLOCATION_BYTES, (fixed + 620) as u128, "mirror the TA's worst-case allocation");
    // the TA's read bounds (doc §1.4): R and P are the TA's; an init read fits the TA's 8-page read
    assert_eq!(
        (MAX_RESTRICT_BYTES, MAX_PAGE_BYTES),
        (ta_parse::MAX_RESTRICT_BYTES, ta_parse::MAX_PAGE_BYTES),
        "mirror R / P"
    );
    assert_eq!(ONECLICK_MANAGER_KEY, trading_account::intents::ONECLICK_MANAGER_KEY);
    assert_eq!(COMPILED_COSIGN_KEYS.as_slice(), ta_model::COMPILED_COSIGN_KEYS.as_slice());
    assert_eq!(canon_cosign_key(ONECLICK_MANAGER_KEY), Some(ONECLICK_MANAGER_KEY.to_string()));
    // the init read (`parse` with no ask: any page may be named) is within the TA's bound for it
    assert!(INIT_BYTES <= ta_parse::max_read_bytes(N_PAGES));
    // the 20 pages the TA compiles (doc §1.3, Q10), and the 8 it can be narrowed by
    let names: Vec<String> = ["venues"]
        .into_iter()
        .map(String::from)
        .chain((0..8).map(|k| format!("venues:{k}")))
        .chain(["taxed", "limits", "features", "fee", "oneclick", "home", "cosign"].map(String::from))
        .chain((0..4).map(|k| format!("relayer:{k}")))
        .collect();
    assert_eq!(compiled_pages(), names);
    assert_eq!(
        NARROWING_PAGES.to_vec(),
        ["venues", "taxed", "limits", "features", "fee", "oneclick", "home", "cosign"]
    );
    let mut sections: Vec<&str> = ta_model::SECTIONS.to_vec();
    sections.push(ta_model::OFFCHAIN_FIRE_TERMS);
    assert_eq!(RESTRICT_SECTIONS.to_vec(), sections);
    let ta: Vec<(&str, u128, u128)> = ta_model::LIMITS
        .iter()
        .filter(|l| ta_model::limit_index(l.name).is_some() && l.name != "max_order_ttl_days")
        .map(|l| (l.name, l.floor, l.ceiling))
        .collect();
    assert_eq!(LIMITS.to_vec(), ta);
    assert_eq!(MAX_FEE_BPS, trading_account::policy::MAX_FEE_BPS);
    let taxed: Vec<(&str, &str)> = trading_account::venues::tax::TAXED_FACTORIES
        .iter()
        .map(|(s, k)| (*s, ta_model::tax_kind_name(ta_model::tax_kind_code(*k))))
        .collect();
    assert_eq!(COMPILED_TAXED.to_vec(), taxed);
    assert_eq!(ONECLICK_MANAGER_KEY, trading_account::intents::ONECLICK_MANAGER_KEY);
    assert_eq!(COMPILED_COSIGN_KEYS, ta_model::COMPILED_COSIGN_KEYS);
}

/// A config with one of every kind of item the factory takes, as published and restricted.
fn full_config(f: &mut Factory) {
    publish(
        f,
        &[
            pg("venues", json!([{"id": "v2.ref-finance.near", "max_gas_tgas": 220}])),
            overlay(json!([
                {"id": "pool.newdex.near", "idx": 0, "family": "RheaClassic"},
                {"id": "curve.newpad.near", "idx": 1, "family": {"AidolsCurve": "Near"}, "quote": "jambo.near"},
                {"id": "plach.newdex.near", "idx": 2, "family": "Plach"},
                {"id": "vista.newpad.near", "idx": 3, "family": {"FactoryCurve": "VistaLaunch"},
                 "token_rule": {"under": ["tkn.near"], "exact": ["a.near", "b.near"]}}
            ])),
            pg("taxed", json!([{"suffix": "nearlytrade.near", "kind": "Nearly", "view_gas_tgas": 10}])),
            pg("limits", json!({"max_open_orders": "200", "sweep_batch": "40"})),
            pg("features", json!({"off": [1]})),
            pg("fee", json!({"fee_bps": 50, "fee_keys": [key(1)]})),
            relayer_page(0, 1, &[(40, key(2))]),
            pg(
                "oneclick",
                json!({"keys": [{"idx": 1, "key": key(3)}], "max_slippage_bps": 100, "max_loss_bps": 150}),
            ),
            pg("home", json!({"chains": ["eth", "sol"]})),
            pg("cosign", json!({"relayer": {"keys": [{"idx": 16, "key": key(4)}], "k": 1}, "max_age": 20})),
            pg("fire_terms", json!({"steps": [1, 2]})),
        ],
    );
    restrict(
        f,
        vec![
            json!({"venues": {"id": "pool.newdex.near", "enabled": false, "orderable": false, "chain_leg": false, "relayer": false}}),
            json!({"venues": {"id": "v2.ref-finance.near", "max_gas_tgas": 200, "leg2_min_gas_tgas": 100, "storage_top_up_op": "10000000000000000000"}}),
            json!({"venues": {"id": "plach.newdex.near", "programs_removed": ["slimedragon.near/xyk"]}}),
            json!({"taxed": {"suffix": "evil.near", "kind": "NearPaid", "view_gas_tgas": 8}}),
            json!({"limits": {"name": "max_open_orders", "value": "64"}}),
            json!({"features": {"bit": 2, "on": false}}),
            json!({"fee": {"fee_bps": 10}}),
            json!({"fee": {"key": key(1), "removed": true}}),
            json!({"relayer": {"key": key(2), "refused": true}}),
            json!({"oneclick": {"key": {"idx": 1, "key": key(3)}, "removed": true}}),
            json!({"oneclick": {"max_slippage_bps": 60, "max_loss_bps": 40}}),
            json!({"home": {"chain": "sol", "removed": true}}),
            json!({"cosign": {"key": {"idx": 16, "key": key(4)}, "removed": true}}),
            json!({"cosign": {"k": 2}}),
            json!({"cosign": {"max_age": 10}}),
            json!({"fire_terms": {"halt": true}}),
        ],
        None,
    );
}

/// The account's sync read of every compiled page: `get_platform_pages` as the TA receives it, and the
/// page mask it asked (a bit per page code).
fn sync_view(_f: &Factory) -> (String, Option<u32>) {
    at("x.near", 0);
    (pages_read(compiled_pages()), Some((1u32 << N_PAGES) - 1))
}

/// Every page and restriction the factory accepts reads in trading-account 1.7.0 as published: no
/// item refused (but the off-chain `fire_terms` restriction, which the account names and skips)
/// and no field ignored; and the init read is the narrowing pages and the first published additive page.
#[test]
fn ta_mirror_view_parses() {
    let mut f = fresh(Some(PLATFORM), base());
    full_config(&mut f);
    at("x.near", 0);
    let (init, _) = init_read();
    // K_INIT (§A.2 a): the narrowing pages and the first published additive page (`venues:0`)
    let mut names: Vec<&str> = NARROWING_PAGES.to_vec();
    names.push("venues:0");
    assert_eq!(serde_json::from_str::<Value>(&init).unwrap(), read_pages(&f, &names));
    let (view, asked) = sync_view(&f);
    let recipient = aid("fees.near");
    let ta_dexes = ta_base();
    let facts = ta_model::Facts { base: &ta_dexes, creation_fee: 75, creation_recipient: &recipient };
    let p = ta_parse::parse(view.as_bytes(), asked, &facts).expect("the account reads the view");
    assert_eq!(p.seq, 2);
    assert!(p.ignored.is_empty(), "{:?}", p.ignored);
    let refused: Vec<_> = p.refused.iter().filter(|(n, _)| !n.contains("fire_terms")).collect();
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(p.restrict.len(), 15, "every restriction but fire_terms accepted");
    assert_eq!(p.restrict_keep, 0);
    for r in p.restrict.iter() {
        assert_eq!(r.at, 2);
    }
}

/// R-11's model against the account's own sizes: the factory's estimate of the applied config is
/// the TA's borsh size for every venue atom and recovery row, and an upper bound for the rest; the
/// published pages' atoms (`gb<page>`) are their sum.
#[test]
fn ta_mirror_pc_model() {
    use trading_account::platform::model::{GoneVenue, Val};
    let mut f = fresh(Some(PLATFORM), base());
    full_config(&mut f);
    let (view, asked) = sync_view(&f);
    let recipient = aid("fees.near");
    let ta_dexes = ta_base();
    let facts = ta_model::Facts { base: &ta_dexes, creation_fee: 75, creation_recipient: &recipient };
    let p = ta_parse::parse(view.as_bytes(), asked, &facts).unwrap();
    let size = |k: &ta_model::ItemKey, v: &Val| near_sdk::borsh::to_vec(&(k, v)).unwrap().len();
    // the WP6 delta until WP6 is merged here: this TA's VenueSpec still has storage_top_up_day (16 B)
    let spec = ta_model::VenueSpec::default_for(trading_account::msg::DexKind::RheaClassic, None);
    let extra = if serde_json::to_value(&spec).unwrap().get("storage_top_up_day").is_some() { 16 } else { 0 };
    let mut entries = venue_entries(&page_text("venues").unwrap());
    entries.extend(overlay_entries("venues:0", 0, &page_text("venues:0").unwrap()).1);
    let mut ta_other = 0;
    for (k, v) in p.atoms.iter() {
        match v {
            Val::Venue(Some(s)) => {
                let e = entries.iter().find(|e| e.id == k.key).expect("an entry");
                if e.idx.is_some() {
                    assert_eq!(e.atom + extra, size(k, v), "{}", k.key);
                } else {
                    // a base patch names no family: the factory counts the wider one (1 B more)
                    assert_eq!(e.atom + extra, size(k, v) + 1, "{}", k.key);
                }
                if let Some(g) = GoneVenue::of(s, u32::MAX) {
                    assert_eq!(e.row, size(k, &Val::Gone(Box::new(g))), "{}", k.key);
                }
            }
            _ => ta_other += size(k, v),
        }
    }
    let ours: usize =
        NARROWING_PAGES[1..].iter().filter_map(|n| page_text(n).map(|t| other_atoms(n, &t))).sum::<usize>()
            + other_atoms("relayer", &page_text("relayer:0").unwrap());
    // Removal atoms for compiled cosign keys left out of the published `cosign` page are covered by
    // `PC_COMPILED_RESERVE` (up to `9 + 60` B per compiled cosigner key).
    let compiled_cosign_rem = COMPILED_COSIGN_KEYS.len() * (9 + 60);
    assert!(
        ours + compiled_cosign_rem >= ta_other,
        "the factory's {ours} B (+ {compiled_cosign_rem} B compiled reserve) under the account's {ta_other} B"
    );
    let published: usize = compiled_pages().iter().map(|n| page_atoms(n)).sum();
    assert_eq!(published, entries.iter().map(|e| e.atom).sum::<usize>() + ours);
}

// ------------------------------------------------------------ C70-77 + C70-44 (config pages)

/// R1 (headline, A1): pages far past 16 KiB never crowd out a restriction: `restrict_platform` is bounded by
/// R alone and never counts a page. Red on the parent: E_CONFIG_SIZE (`platform.rs:936` -> `:188-191`).
#[test]
fn c77_restrict_with_sections_full() {
    let mut f = fresh(Some(PLATFORM), base());
    let pad = |n: usize| json!({"pad": "x".repeat(n)});
    let room = MAX_PAGE_BYTES - page_bytes(&pad(0).to_string());
    publish(
        &mut f,
        &[
            pg("fire_terms", pad(room)),
            pg("fire_terms:1", pad(room)),
            pg("features", pad(N_INIT - page_bytes(&pad(0).to_string()))),
            relayer_page(0, 1, &[(40, key(9))]),
        ],
    );
    restrict(
        &mut f,
        vec![
            json!({"relayer": {"key": key(9), "refused": true}}),
            json!({"venues": {"id": "v2.ref-finance.near", "enabled": false}}),
        ],
        None,
    );
    let v = read_pages(&f, &[]);
    assert_eq!(
        v["restrict"],
        json!([
            {"at": "2", "relayer": {"gen": 1, "idx": 40, "key": key(9), "refused": true}},
            {"at": "2", "venues": {"enabled": false, "id": "v2.ref-finance.near"}}
        ])
    );
    // and up to R itself, with the pages unchanged
    let set = restrictions();
    let item = |n: usize| json!({"fire_terms": {"pad": "x".repeat(n)}});
    let probe = [
        set.clone(),
        vec![Restriction { at: 3, section: "fire_terms".into(), body: "{\"pad\":\"\"}".into() }],
    ]
    .concat();
    restrict(&mut f, vec![item(MAX_RESTRICT_BYTES - restrict_value(&probe).to_string().len())], None);
    assert_eq!(read_pages(&f, &[])["restrict"].to_string().len(), MAX_RESTRICT_BYTES);
}

/// U-F2 (doc §1.1, decision 1): one atomic read; `pages: []` is the restrictions read; `null` for a page
/// not published (or removed); more than 20 names or a name asked twice refused.
#[test]
fn c77_get_platform_pages() {
    let mut f = fresh(Some(PLATFORM), base());
    publish(&mut f, &[("fee", json!({"fee_bps": 50}))]);
    restrict(&mut f, vec![json!({"features": {"bit": 1, "on": false}})], None);
    assert_eq!(
        read_pages(&f, &[]),
        json!({"seq": "2", "restrict": [{"at": "2", "features": {"bit": 1, "on": false}}], "pages": {}, "relayer_gen": 1})
    );
    let mut names = compiled_pages();
    let n: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    let v = read_pages(&f, &n);
    assert_eq!(v["pages"].as_object().unwrap().len(), N_PAGES);
    assert_eq!(v["pages"]["fee"], json!({"fee_bps": 50}).to_string());
    assert_eq!(v["pages"]["venues:3"], Value::Null);
    names.push("fire_terms".into());
    at("x.near", 0);
    assert_code("E_PAGES_ARG", || f.get_platform_pages(names.clone()));
    at("x.near", 0);
    assert_code("E_PAGES_ARG", || f.get_platform_pages(vec!["fee".into(), "fee".into()]));
    remove_pages(&mut f, &["fee"]);
    assert_eq!(read_pages(&f, &["fee"])["pages"]["fee"], Value::Null);
}

/// Doc §A.2 c: the reads carry the restrictions as their stored text, never parsed. That text is byte-identical
/// to the set parsed and serialized (1.4.0's builder, `restrict_value`, kept as the oracle) for every kind of item
/// the factory takes, a refusal rebased by a gen bump and a body of escapes, unicode, signs, floats and nesting; so
/// are both reads (`get_platform_pages`, `init`'s) and the bytes E_RESTRICT_SIZE counts.
#[test]
fn restrict_text_is_the_parsed_form() {
    let mut f = fresh(Some(PLATFORM), base());
    full_config(&mut f);
    let odd = json!({"q": "a\"b\\c\n\t\u{1}\u{7f}é😀</>", "n": -1, "x": 1.5e300, "y": 0.1, "z": [null, true, {"b": 1, "a": 2}]});
    restrict(&mut f, vec![json!({ "fire_terms": odd })], None);
    let gen2 = [
        relayer_page(0, 2, &[(32, key(5))]),
        relayer_page(1, 2, &[]),
        relayer_page(2, 2, &[]),
        relayer_page(3, 2, &[]),
    ];
    publish(&mut f, &gen2);
    let set = restrictions();
    for s in RESTRICT_SECTIONS {
        assert!(set.iter().any(|r| r.section == s), "no {s} item");
    }
    assert!(set.iter().any(|r| r.section == "relayer" && r.body.contains("\"gen\":2")), "rebased");
    assert_eq!(restrict_text(&set), restrict_value(&set).to_string());
    assert_eq!(restrict_text(&[]), restrict_value(&[]).to_string());
    let names = compiled_pages();
    let pages: Map<String, Value> =
        names.iter().map(|n| (n.clone(), page_text(n).map_or(Value::Null, Value::String))).collect();
    let oracle = |pages: Value| {
        json!({ "seq": U64(seq()), "restrict": restrict_value(&set), "pages": pages, "relayer_gen": relayer_table().gen }).to_string()
    };
    at("x.near", 0);
    assert_eq!(pages_read(names), oracle(Value::Object(pages)));
    let (init, _) = init_read();
    let carried: Value = serde_json::from_str(&init).unwrap();
    assert_eq!(init, oracle(carried["pages"].clone()));
    // E_RESTRICT_SIZE counts the same bytes: the set padded to exactly R lands, one byte more is refused
    let len = restrict_text(&restrictions()).len();
    let probe = [Restriction { at: seq() + 1, section: "fire_terms".into(), body: "{\"pad\":\"\"}".into() }];
    let pad = MAX_RESTRICT_BYTES - len - restrict_text(&probe).len() + 1; // `[]` once, `,` before the item
    at("admin.near", 1);
    assert_code("E_RESTRICT_SIZE", || {
        f.restrict_platform(vec![json!({"fire_terms": {"pad": "x".repeat(pad + 1)}})], None)
    });
    restrict(&mut f, vec![json!({"fire_terms": {"pad": "x".repeat(pad)}})], None);
    assert_eq!(read_pages(&f, &[])["restrict"].to_string().len(), MAX_RESTRICT_BYTES);
}

/// Doc §1.1, §2.1: the paged index. Table `pages` keeps each page's `changed`, a removal included (so an
/// account's per-page `read` can lag behind it); `overlay_rows` lists every id ever listed.
#[test]
fn c77_platform_index() {
    let mut f = fresh(Some(PLATFORM), base());
    publish(&mut f, &[("fee", json!({"fee_bps": 50}))]);
    publish(&mut f, &[("limits", json!({}))]);
    remove_pages(&mut f, &["fee"]);
    publish(
        &mut f,
        &[overlay(json!([{"id": "a.near", "idx": 0}, {"id": "b.near", "idx": 1, "family": "Plach"}]))],
    );
    let h = |t: &str| -> Base58CryptoHash { env::sha256_array(t.as_bytes()).into() };
    let v = index_of(&f, "pages");
    assert_eq!(v["total"], 3);
    assert_eq!(v["items"][0], json!({"name": "fee", "changed": "3", "sha256": null}));
    assert_eq!(v["items"][1], json!({"name": "limits", "changed": "2", "sha256": h("{}")}));
    assert_eq!(v["items"][2]["changed"], "4");
    at("x.near", 0);
    let v = f.get_platform_index("pages".into(), Some(1), Some(1));
    assert_eq!((v["total"].clone(), v["items"].as_array().unwrap().len()), (json!(3), 1));
    assert_eq!(v["items"][0]["name"], "limits");
    remove_pages(&mut f, &["venues:0"]);
    assert_eq!(events("platform_config_set")[0]["delisted"], json!(["a.near", "b.near"]));
    let v = index_of(&f, "overlay_rows");
    assert_eq!(v["total"], 2);
    assert_eq!(v["items"][1][0], "b.near");
    assert_eq!(v["items"][1][2], "Plach");
    assert_eq!(
        index_of(&f, "venues"),
        json!({"gen": 1, "total": 2, "items": [[0, "a.near"], [1, "b.near"]]})
    );
    at("x.near", 0);
    assert_code("E_TABLE", || f.get_platform_index("sections".into(), None, None));
}

/// Doc §A.2 (a), CTO ruling 18 Nov 09:28Z (K_INIT = 1): the init read carries the whole restriction set, all 8
/// narrowing pages and at most one published additive page: the first with a text in the order `venues:0..7`,
/// `relayer:0..3`. The null pages before it ride as `null` (read: nothing published there); every page after it is
/// left out (the account counts it `unread` and the executor syncs it). With no additive page published, all 12 ride
/// as `null`. `paid` is the fixed allocation plus the atoms of the pages it carries. Red on the parent (`init_read`
/// adds additive pages while INIT_BYTES holds): the read carries `venues:0` and the pages after it.
#[test]
fn c77_init_read_carries_one_additive_page() {
    let mut f = fresh(Some(PLATFORM), base());
    restrict(&mut f, vec![json!({"features": {"bit": 1, "on": false}})], None);
    let entries = |k: usize| -> Value {
        Value::Array(
            (0..28)
                .map(|i| json!({"id": format!("v{k}x{i:02}.near"), "idx": 28 * k + i, "family": "RheaClassic"}))
                .collect(),
        )
    };
    let mut ps: Vec<(String, Value)> = (0..8).map(|k| overlay_page(k, 1, entries(k))).collect();
    ps.push(pg("limits", json!({"max_open_orders": "200"})));
    ps.push(pg("venues", json!([{"id": "v2.ref-finance.near", "max_gas_tgas": 220}])));
    ps.push(relayer_page(0, 1, &[(40, key(9))]));
    publish(&mut f, &ps);
    let order = additive_pages();
    // the init read, the additive pages it carries, and zero factory subsidy (UNR-D-01 2A)
    let mut n = 0;
    let mut init = |f: &mut Factory| -> (Value, Vec<String>, String) {
        n += 1;
        create(f, &format!("o{n}.near"), None, None);
        let (v, _, _) = init_call();
        let c: Value = serde_json::from_str(v["platform"]["config"].as_str().unwrap()).unwrap();
        assert_eq!(c["restrict"], read_pages(f, &[])["restrict"], "the whole restriction set");
        for p in NARROWING_PAGES {
            assert!(c["pages"].get(p).is_some(), "{p}");
        }
        let taken: Vec<String> =
            order.iter().filter(|p| c["pages"].get(p.as_str()).is_some()).cloned().collect();
        assert_eq!(v["platform"]["paid"], "0");
        (c, taken, v["platform"]["paid"].as_str().unwrap().to_string())
    };
    // every additive page published: `venues:0` alone (11 left out)
    let (c, taken, _) = init(&mut f);
    assert_eq!(taken, ["venues:0"]);
    assert_eq!(c["pages"]["venues:0"], json!(page_text("venues:0").unwrap()));
    assert_eq!(c["pages"].as_object().unwrap().len(), 9, "8 narrowing + 1: unread 11");
    assert!(page_atoms("venues:1") > 0, "a page left out is not paid");
    // `venues:0..2` removed: they ride as null up to `venues:3`, nothing after it
    remove_pages(&mut f, &["venues:0", "venues:1", "venues:2"]);
    let (c, taken, _) = init(&mut f);
    assert_eq!(taken, ["venues:0", "venues:1", "venues:2", "venues:3"]);
    for p in ["venues:0", "venues:1", "venues:2"] {
        assert!(c["pages"][p].is_null(), "{p}");
    }
    assert_eq!(c["pages"]["venues:3"], json!(page_text("venues:3").unwrap()));
    // no overlay page: the 8 null overlay pages, then `relayer:0`; `relayer:1..3` left out
    remove_pages(&mut f, &["venues:3", "venues:4", "venues:5", "venues:6", "venues:7"]);
    let (c, taken, paid) = init(&mut f);
    assert_eq!(taken, order[..9]);
    assert_eq!(c["pages"]["relayer:0"], json!(page_text("relayer:0").unwrap()));
    assert!(page_atoms("venues") + page_atoms("limits") + page_atoms("relayer:0") > 0);
    assert_eq!(paid, "0");
    // no additive page published: all 12 ride as null, nothing left out
    remove_pages(&mut f, &["relayer:0"]);
    let (c, taken, _) = init(&mut f);
    assert_eq!(taken, order);
    assert!(order.iter().all(|p| c["pages"][p.as_str()].is_null()));
    assert_eq!(c["pages"].as_object().unwrap().len(), N_PAGES);
}

/// INIT_BYTES (§A.2 a) = R + N_INIT + P + INIT_ENVELOPE holds the worst init read: `seq` at its widest, the
/// restriction set at R, the 8 narrowing pages at N_INIT, the 11 null additive pages before the carried one and its
/// name (the envelope at its worst: every name, `relayer:3` the one carried), the carried page at P. Red on the
/// parent: INIT_BYTES has no P in it.
#[test]
fn c77_init_envelope() {
    let mut names: Map<String, Value> =
        NARROWING_PAGES.iter().map(|n| (n.to_string(), Value::Null)).collect();
    for n in additive_pages() {
        names.insert(n, Value::Null);
    }
    names.insert("relayer:3".into(), json!(""));
    // `[]` and the carried page's `""` are counted in R and P; a narrowing page's `null` is longer than nothing
    let envelope = json!({"seq": U64(u64::MAX), "restrict": [], "pages": names}).to_string().len() - 2 - 2;
    assert_eq!(envelope, 354);
    assert!(envelope + ",\"relayer_gen\":4294967295".len() <= INIT_ENVELOPE);
    assert_eq!(INIT_BYTES, MAX_RESTRICT_BYTES + N_INIT + MAX_PAGE_BYTES + INIT_ENVELOPE);
    // the worst a factory can publish: `venues:7` at P with `venues:0..6` unpublished, R and N_INIT full
    let mut f = fresh(Some(PLATFORM), base());
    let probe = [Restriction { at: 1, section: "fire_terms".into(), body: "{\"pad\":\"\"}".into() }];
    let pad = MAX_RESTRICT_BYTES - restrict_value(&probe).to_string().len();
    restrict(&mut f, vec![json!({"fire_terms": {"pad": "x".repeat(pad)}})], None);
    let p = |n: usize| json!({"pad": "x".repeat(n)});
    let each = N_INIT / 7 - page_bytes(&p(0).to_string());
    let ps: Vec<(String, Value)> = NARROWING_PAGES[1..].iter().map(|n| pg(n, p(each))).collect();
    publish(&mut f, &ps);
    let entries = |hash: usize| -> Value {
        Value::Array(
            (196..224)
                .map(|i| {
                    json!({"id": format!("w{i:03}.near"), "idx": i, "family": "RheaClassic",
                        "code_hash": "h".repeat(hash)})
                })
                .collect(),
        )
    };
    let room = MAX_PAGE_BYTES - page_bytes(&overlay_page(7, 1, entries(0)).1.to_string());
    let page = overlay_page(7, 1, entries(room / 28));
    assert!(MAX_PAGE_BYTES - page_bytes(&page.1.to_string()) < 28, "venues:7 at P");
    publish(&mut f, &[page]);
    at("x.near", 0);
    env::storage_write(b"gs", &u64::MAX.to_le_bytes());
    let (c, _) = init_read();
    assert!(c.len() <= INIT_BYTES, "{} of {INIT_BYTES}", c.len());
    let v: Value = serde_json::from_str(&c).unwrap();
    assert_eq!(v["seq"], u64::MAX.to_string());
    for n in NARROWING_PAGES {
        assert!(v["pages"].get(n).is_some(), "{n}");
    }
    assert_eq!(v["restrict"].to_string().len(), MAX_RESTRICT_BYTES);
    assert_eq!(v["pages"]["venues:7"], json!(page_text("venues:7").unwrap()), "the page at P carried");
}

/// R4 (C70-44): 224 overlay ids listed in gen 1 fill every index; the 225th takes gen 2, every page of the
/// family replaced at once with compact indices. Red on the parent: E_VENUE_IDX at idx 224
/// (`platform.rs:268-273`). U-F7 / M8: a skip, a lower `gen`, or a new `gen` on some pages only: E_GEN.
#[test]
fn c44_225th_overlay_venue_by_gen() {
    let mut f = fresh(Some(PLATFORM), base());
    let id = |i: usize| format!("p{i:03}.near");
    let fam = |i: usize| if i == 5 { json!({"TokenCurve": "NearFun"}) } else { json!("RheaClassic") };
    let gen1: Vec<(String, Value)> = (0..8)
        .map(|k| {
            overlay_page(
                k,
                1,
                Value::Array(
                    (28 * k..28 * k + 28).map(|i| json!({"id": id(i), "idx": i, "family": fam(i)})).collect(),
                ),
            )
        })
        .collect();
    publish(&mut f, &gen1);
    assert_eq!(index_of(&f, "venues")["total"], 224);
    // no free index in gen 1: a newcomer at any index is refused
    let mut taken0 = gen1[0].1["entries"].as_array().unwrap()[1..].to_vec();
    taken0.push(json!({"id": "new225.near", "idx": 0}));
    at("admin.near", 1);
    assert_code("E_VENUE_IDX", || f.set_platform_config(secs(&[overlay_page(0, 1, Value::Array(taken0))])));
    // gen 2: p000..p009 dropped, p010..p223 at 0..213, the 225th at 214
    let ids2: Vec<String> = (10..224).map(id).chain(["new225.near".to_string()]).collect();
    let page2 = |k: usize, g: u32| {
        let es: Vec<Value> = ids2
            .iter()
            .enumerate()
            .filter(|(j, _)| j / 28 == k)
            .map(|(j, x)| json!({"id": x, "idx": j, "family": "RheaClassic"}))
            .collect();
        overlay_page(k, g, Value::Array(es))
    };
    let gen2 = |g: u32| -> Vec<(String, Value)> { (0..8).map(|k| page2(k, g)).collect() };
    let mut mixed = gen2(2);
    mixed[7] = page2(7, 1);
    let mut nulled = secs(&gen2(2));
    nulled.insert("venues:7".into(), None);
    for bad in [secs(&gen2(3)), secs(&gen2(2)[..7]), secs(&mixed), nulled, secs(&[page2(0, 0)])] {
        at("admin.near", 1);
        assert_code("E_GEN", || f.set_platform_config(bad));
    }
    publish(&mut f, &gen2(2));
    let e = &events("platform_config_set")[0];
    assert_eq!(e["gen"], json!({"venues": 2}));
    assert_eq!(e["delisted"], json!((0..10).map(id).collect::<Vec<_>>()));
    let v = index_of(&f, "venues");
    assert_eq!((v["gen"].clone(), v["total"].clone()), (json!(2), json!(215)));
    assert_eq!(v["items"][214], json!([214, "new225.near"]));
    // a page at the old gen after the bump
    at("admin.near", 1);
    assert_code("E_GEN", || f.set_platform_config(secs(&[page2(7, 1)])));
    // gen 1's ids keep their space: one label under the delisted label-family p005 is refused
    let mut p7 = page2(7, 2).1["entries"].as_array().unwrap().clone();
    p7.push(json!({"id": "a.p005.near", "idx": 215}));
    at("admin.near", 1);
    assert_code("E_VENUE_OVERLAP", || {
        f.set_platform_config(secs(&[overlay_page(7, 2, Value::Array(p7.clone()))]))
    });
    // within gen 2 the index is append-only again
    p7.pop();
    let mut moved = p7.clone();
    moved.retain(|e| e["id"] != "new225.near");
    moved.push(json!({"id": "new225.near", "idx": 215}));
    at("admin.near", 1);
    assert_code("E_VENUE_IDX", || f.set_platform_config(secs(&[overlay_page(7, 2, Value::Array(moved))])));
    p7.push(json!({"id": "q216.near", "idx": 215}));
    publish(&mut f, &[overlay_page(7, 2, Value::Array(p7))]);
}

/// R5 (C70-44): 223 relayer additions fill gen 1's slots (32..255, slot 224 included); the 224th key takes
/// gen 2, compact, every page replaced at once; a retired key stays refused at every gen (E_KEY_RETIRED).
/// Active refusals follow their key to its new slot; a refused key the new gen doesn't list is carried to a
/// free slot of the new gen (M7), so a bump that lists every addition slot while such a key is refused is
/// E_RELAYER_IDX. Red on the parent: E_RELAYER_IDX at slot 224 (`platform.rs:427-428`).
#[test]
fn c44_relayer_addition_past_224_by_gen() {
    let mut f = fresh(Some(PLATFORM), base());
    let gen1: Vec<(String, Value)> = (0..4)
        .map(|k| {
            let ks: Vec<(usize, String)> =
                (32..255).filter(|s| (s - 32) / 56 == k).map(|s| (s, nkey(s))).collect();
            relayer_page(k, 1, &ks)
        })
        .collect();
    publish(&mut f, &gen1);
    let v = index_of(&f, "relayer");
    assert_eq!(v["total"], 223);
    assert!(v["items"].as_array().unwrap().contains(&json!([224, nkey(224)])));
    restrict(
        &mut f,
        vec![
            json!({"relayer": {"key": nkey(40), "refused": true}}),
            json!({"relayer": {"key": nkey(32), "refused": true}}),
        ],
        None,
    );
    // the 224th key: no free slot in gen 1
    let mut p3: Vec<(usize, String)> = (200..255).map(|s| (s, nkey(s))).collect();
    p3.push((255, nkey(999)));
    at("admin.near", 1);
    assert_code("E_PAGE_RANGE", || f.set_platform_config(secs(&[relayer_page(3, 1, &p3)])));
    p3.pop();
    p3.pop();
    p3.push((254, nkey(999)));
    at("admin.near", 1);
    assert_code("E_RELAYER_IDX", || f.set_platform_config(secs(&[relayer_page(3, 1, &p3)])));
    // gen 2 drops nkey(32), which is refused: nkey(33..255) at 32..253, nkey(999) at 254
    let keys2: Vec<String> = (33..255).map(nkey).chain([nkey(999)]).collect();
    let gen2 = |keys: &[String], swap: Option<String>| -> Vec<(String, Value)> {
        (0..4)
            .map(|k| {
                let ks: Vec<(usize, String)> = keys
                    .iter()
                    .enumerate()
                    .map(|(j, key)| {
                        (
                            32 + j,
                            if j + 1 == keys.len() {
                                swap.clone().unwrap_or(key.clone())
                            } else {
                                key.clone()
                            },
                        )
                    })
                    .filter(|(s, _)| (s - 32) / 56 == k)
                    .collect();
                relayer_page(k, 2, &ks)
            })
            .collect()
    };
    // every addition slot listed: the refused nkey(32) has no slot of gen 2 to be carried to (M7)
    at("admin.near", 1);
    assert_code("E_RELAYER_IDX", || f.set_platform_config(secs(&gen2(&keys2, None))));
    assert_eq!(index_of(&f, "relayer")["gen"], 1, "nothing written");
    // nkey(999) left out: slot 254 is free, and the refusal is carried there
    let keys2 = &keys2[..222];
    publish(&mut f, &gen2(keys2, None));
    let e = &events("platform_config_set")[0];
    assert_eq!(e["gen"], json!({"relayer": 2}));
    // the key gen 2 dropped is retired: never listed again, at any slot
    at("admin.near", 1);
    assert_code("E_KEY_RETIRED", || f.set_platform_config(secs(&gen2(keys2, Some(nkey(32)))[3..])));
    let v = index_of(&f, "relayer");
    assert_eq!((v["gen"].clone(), v["total"].clone()), (json!(2), json!(223)));
    assert!(v["items"].as_array().unwrap().contains(&json!([254, nkey(32)])));
    assert_eq!(index_of(&f, "retired")["items"], json!([{"kind": "relayer", "key": nkey(32)}]));
    // the refusals: nkey(40) moved to slot 39 at gen 2; nkey(32), not listed, carried to slot 254 of gen 2
    let r = read_pages(&f, &[])["restrict"].clone();
    assert_eq!(r[0]["relayer"], json!({"gen": 2, "idx": 39, "key": nkey(40), "refused": true}));
    assert_eq!(r[1]["relayer"], json!({"gen": 2, "idx": 254, "key": nkey(32), "refused": true}));
    // and a later identical refusal in gen 2 is the same body (deduped)
    restrict(&mut f, vec![json!({"relayer": {"key": nkey(40), "refused": true}})], None);
    assert_eq!(read_pages(&f, &[])["restrict"].as_array().unwrap().len(), 2);
}

/// V6 (M9): a gen bump delisting 224 ids and a restrict call of R bytes both land, their lists past 8 KiB
/// replaced by a count, each call's logs under the protocol's 16 KiB; that restriction stays liftable.
#[test]
fn c77_event_bounds() {
    let mut f = fresh(Some(PLATFORM), base());
    let id = |i: usize| format!("v{i:03}.{}.near", "x".repeat(50));
    let gen1: Vec<(String, Value)> = (0..8)
        .map(|k| {
            overlay_page(
                k,
                1,
                Value::Array(
                    (28 * k..28 * k + 28)
                        .map(|i| json!({"id": id(i), "idx": i, "family": "RheaClassic"}))
                        .collect(),
                ),
            )
        })
        .collect();
    publish(&mut f, &gen1);
    let empty: Vec<(String, Value)> = (0..8).map(|k| overlay_page(k, 2, json!([]))).collect();
    publish(&mut f, &empty);
    let e = &events("platform_config_set")[0];
    assert_eq!((e["delisted"].clone(), e["truncated"].clone()), (json!(224), json!(true)));
    assert_eq!(e["gen"], json!({"venues": 2}));
    assert!(logs_len() < 16 * 1_024, "{}", logs_len());
    let probe = [Restriction { at: 3, section: "fire_terms".into(), body: "{\"pad\":\"\"}".into() }];
    let pad = MAX_RESTRICT_BYTES - restrict_value(&probe).to_string().len();
    restrict(&mut f, vec![json!({"fire_terms": {"pad": "x".repeat(pad)}})], None);
    let e = &events("platform_restricted")[0];
    assert_eq!((e["items"].clone(), e["truncated"].clone()), (json!(1), json!(true)));
    assert!(logs_len() < 16 * 1_024, "{}", logs_len());
    admin(|| f.lift_restriction(U64(3)));
    let e = &events("platform_restriction_lifted")[0];
    assert_eq!((e["items"].clone(), e["truncated"].clone()), (json!(1), json!(true)));
    assert!(logs_len() < 16 * 1_024, "{}", logs_len());
    // short lists stay lists
    restrict(&mut f, vec![json!({"features": {"bit": 1, "on": false}})], None);
    assert_eq!(events("platform_restricted")[0]["items"], json!([{"features": {"bit": 1, "on": false}}]));
}

/// V7 (M16): a relayer gen bump rewrites the active refusals' `idx` and `gen`; one whose rewritten bodies
/// would pass R is refused E_RESTRICT_SIZE with nothing written; one that lands exactly at R is taken.
#[test]
fn c44_gen_bump_rewrites_bodies_within_r() {
    let mut f = fresh(Some(PLATFORM), base());
    let gen1: Vec<(usize, String)> = (32..88).map(|s| (s, nkey(s))).collect();
    publish(&mut f, &[relayer_page(0, 1, &gen1)]); // seq 1
    restrict(&mut f, (32..88).map(|s| json!({"relayer": {"key": nkey(s), "refused": true}})).collect(), None); // 2
    let pad = |n: usize| json!({"fire_terms": {"pad": "x".repeat(n)}});
    restrict(&mut f, vec![pad(0)], None); // 3
    let base_len = read_pages(&f, &[])["restrict"].to_string().len();
    // gen 2 moves the 56 keys to relayer:2 (slots 144..200): each body's idx gains a digit (+56 B)
    let moved: Vec<(usize, String)> = (32..88).map(|s| (s + 112, nkey(s))).collect();
    let gen2 = vec![
        relayer_page(0, 2, &[]),
        relayer_page(1, 2, &[]),
        relayer_page(2, 2, &moved),
        relayer_page(3, 2, &[]),
    ];
    admin(|| f.lift_restriction(U64(3))); // 4
    restrict(&mut f, vec![pad(MAX_RESTRICT_BYTES - base_len - 55)], None); // 5
    at("admin.near", 1);
    assert_code("E_RESTRICT_SIZE", || f.set_platform_config(secs(&gen2)));
    assert_eq!(read_pages(&f, &[])["seq"], "5", "nothing written");
    assert_eq!(index_of(&f, "relayer")["gen"], 1);
    assert_eq!(read_pages(&f, &[])["restrict"][0]["relayer"]["idx"], 32);
    admin(|| f.lift_restriction(U64(5))); // 6
    restrict(&mut f, vec![pad(MAX_RESTRICT_BYTES - base_len - 56)], None); // 7
    publish(&mut f, &gen2);
    let v = read_pages(&f, &[]);
    assert_eq!(v["restrict"].to_string().len(), MAX_RESTRICT_BYTES);
    assert_eq!(v["restrict"][0]["relayer"], json!({"gen": 2, "idx": 144, "key": nkey(32), "refused": true}));
    assert_eq!(index_of(&f, "relayer")["gen"], 2);
}

/// M7: a refused key the new relayer `gen` doesn't list is carried into it: its refusal names the lowest
/// free addition slot of the new `gen`, bound to it in the table (an account rebased to the new `gen` holds
/// the key at no slot, so a refusal left at gen 1 would bind nothing there and the key would fire). A page
/// of that `gen` can't then list another key at the carried slot.
#[test]
fn c44_gen_bump_carries_a_refused_key_it_doesnt_list() {
    let mut f = fresh(Some(PLATFORM), base());
    publish(&mut f, &[relayer_page(0, 1, &[(40, nkey(40)), (41, nkey(41))])]);
    restrict(&mut f, vec![json!({"relayer": {"key": nkey(40), "refused": true}})], None);
    assert_eq!(read_pages(&f, &[])["restrict"][0]["relayer"]["gen"], 1);
    // gen 2 lists only nkey(41), now at slot 32
    let gen2 = [
        relayer_page(0, 2, &[(32, nkey(41))]),
        relayer_page(1, 2, &[]),
        relayer_page(2, 2, &[]),
        relayer_page(3, 2, &[]),
    ];
    publish(&mut f, &gen2);
    let v = read_pages(&f, &[]);
    assert_eq!(v["restrict"][0]["relayer"], json!({"gen": 2, "idx": 33, "key": nkey(40), "refused": true}));
    let ix = index_of(&f, "relayer");
    assert_eq!((ix["gen"].clone(), ix["items"].clone()), (json!(2), json!([[32, nkey(41)], [33, nkey(40)]])));
    // the carried slot is the refused key's for the rest of gen 2
    at("admin.near", 1);
    assert_code("E_RELAYER_IDX", || {
        f.set_platform_config(secs(&[relayer_page(0, 2, &[(32, nkey(41)), (33, nkey(99))])]))
    });
}

/// W2c (CTO ruling 24 Nov 21:14Z): the set that starts venue generation g + 1 freezes the 8 overlay pages as g left
/// them, and `get_platform_pages_gen` serves them to an account still landing g, whatever the factory set since: the
/// overlay pages at the generation asked (a past one frozen, never pruned; the current one live), every other page
/// and the restrictions current, `"venue_gen"` the current generation; a generation not started is E_GEN.
/// `get_platform_pages` is unchanged. Red before: there was one text per page (`set_platform_config`'s overwrite),
/// so an account that landed one page of g before g + 1 could never read g's other pages.
#[test]
fn w2c_each_venue_generation_frozen_and_read_by_generation() {
    let mut f = fresh(Some(PLATFORM), base());
    let es = |g: u32, k: usize, n: usize| -> Value {
        Value::Array(
            (28 * k..28 * k + n).map(|i| json!({"id": format!("g{g}x{i:03}.near"), "idx": i})).collect(),
        )
    };
    let gen = |g: u32, n: usize| -> Vec<(String, Value)> {
        (0..8).map(|k| overlay_page(k, g, es(g, k, n))).collect()
    };
    let names = ["venues:0", "venues:5", "fee"];
    let read_gen = |at_gen: Option<u32>| -> Value {
        at("x.near", 0);
        serde_json::from_str(&pages_read_gen(names.iter().map(|n| n.to_string()).collect(), at_gen)).unwrap()
    };
    publish(&mut f, &[("fee", json!({"fee_bps": 50}))]);
    // generation 1 (the bump from 0 freezes 0's pages: none were published)
    publish(&mut f, &gen(1, 2));
    assert_eq!(read_gen(Some(0))["pages"]["venues:0"], Value::Null);
    let g1 = read_gen(None);
    assert_eq!(g1["venue_gen"], 1);
    // a set within generation 1 replaces page 0 (no bump): the live page changes, nothing is frozen yet
    publish(&mut f, &[overlay_page(0, 1, es(1, 0, 3))]);
    let g1_last = read_gen(Some(1));
    assert_ne!(g1_last["pages"]["venues:0"], g1["pages"]["venues:0"]);
    assert_eq!(g1_last["pages"]["venues:0"], json!(page_text("venues:0").unwrap()));
    // generation 2: generation 1's pages as it left them, frozen; the current ones live
    publish(&mut f, &gen(2, 1));
    publish(&mut f, &[("fee", json!({"fee_bps": 40}))]);
    let at1 = read_gen(Some(1));
    assert_eq!(at1["pages"]["venues:0"], g1_last["pages"]["venues:0"], "venues:0 as generation 1 left it");
    assert_eq!(at1["pages"]["venues:5"], g1_last["pages"]["venues:5"]);
    assert_eq!(at1["pages"]["fee"], json!({"fee_bps": 40}).to_string(), "every other page current");
    assert_eq!(at1["venue_gen"], 2);
    let cur = read_gen(None);
    assert_eq!(cur, read_gen(Some(2)));
    assert_eq!(cur["pages"]["venues:0"], json!(page_text("venues:0").unwrap()));
    assert_ne!(cur["pages"]["venues:0"], at1["pages"]["venues:0"]);
    // the rest of the envelope is `get_platform_pages`' own read, unchanged
    let mut plain = read_pages(&f, &names);
    plain["venue_gen"] = json!(2);
    assert_eq!(cur, plain);
    // generation 3: 1 still readable (never pruned), 2 frozen as it was
    publish(&mut f, &gen(3, 1));
    assert_eq!(read_gen(Some(1))["pages"]["venues:0"], g1_last["pages"]["venues:0"]);
    assert_eq!(read_gen(Some(2))["pages"]["venues:0"], cur["pages"]["venues:0"]);
    at("x.near", 0);
    assert_code("E_GEN", || f.get_platform_pages_gen(vec!["venues:0".into()], Some(4)));
    at("x.near", 0);
    assert_code("E_PAGES_ARG", || f.get_platform_pages_gen(vec!["fee".into(), "fee".into()], Some(1)));
}

// ======================= Round 4 Pillow Audit Fixes =======================

#[test]
fn audit_unr_d_01_2a_no_factory_treasury_subsidy_and_closed_deposit_guard() {
    let mut f = fresh(Some(PLATFORM), base());
    let d = f.min_funding().as_yoctonear();
    // Even if factory only has 1 NEAR liquid above storage (below old allocation floor), create_account succeeds
    // self-funded and leaves ZERO ga<account> allocation record.
    let locked = locked_at_create(&f, "alice.near");
    at_balance("alice.near", d, locked + ALLOCATION_FLOOR.as_yoctonear());
    f.create_account(Some(DEVICE.parse().unwrap()), None, None, None, None, None).detach();
    let acc = account_of(&f, "alice.near");
    assert_eq!(f.get_allocation(acc.clone()), None, "no factory allocation debt under 2A");
    // Attached NEAR passed to init batch must equal creator's MIN_FUNDING deposit only (0 factory subsidy)
    let created_deposit: u128 = get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == acc)
        .flat_map(|r| r.actions.iter())
        .filter_map(|act| match act {
            MockAction::Transfer { deposit, .. } => Some(deposit.as_yoctonear()),
            MockAction::FunctionCallWeight { attached_deposit, .. } => Some(attached_deposit.as_yoctonear()),
            _ => None,
        })
        .sum();
    let entry_cost = BYTE * (1 + 4 + acc.as_str().len() as u128 + 40);
    assert!(
        init_call().0.get("platform").is_some(),
        "self-funded init_platform must still carry config even near old floor"
    );
    assert_eq!(created_deposit, d.saturating_sub(entry_cost), "factory must attach zero extra subsidy");

    // allocate_config must never drain factory treasury without caller deposit
    at(acc.as_str(), 0);
    assert!(
        f.allocate_config(aid("alice.near")).is_none(),
        "0 deposit allocate_config must not pay from treasury"
    );
    assert_eq!(f.get_allocation(acc.clone()), None);

    // Legacy ga<account> protection: if a legacy allocation exists, on_account_closed with < paid fails E_REPAY_ALLOCATION
    let paid = ALLOCATION_BYTES * BYTE;
    env::storage_write(&[b"ga", acc.as_bytes()].concat(), &paid.to_le_bytes());
    at(acc.as_str(), paid - 1);
    assert_code("E_REPAY_ALLOCATION", || f.on_account_closed(aid("alice.near")));
    assert_eq!(f.get_allocation(acc), Some(U128(paid)));
}

#[test]
fn audit_unr_d_27_set_dex_allowlist_seeds_base_ever_from_existing_dexes() {
    let mut f = fresh(Some(PLATFORM), base());
    // Simulate in-place 1.3 -> 1.4 upgrade where KEY_BASE_EVER ("gie") is empty
    env::storage_remove(b"gie");
    // Replace base allowlist removing v2.ref-finance.near -> remember_base MUST still retain v2.ref-finance.near
    admin(|| f.set_dex_allowlist(vec![Dex { id: aid("dclv2.ref-labs.near"), kind: DexKind::RheaDcl }]));
    // Attempting to list v2.ref-finance.near as an overlay must fail overlap with historical base
    let page = overlay_page(0, 1, json!([{"id": "v2.ref-finance.near", "idx": 0, "family": "RheaClassic"}]));
    at("admin.near", 1);
    let mut m = BTreeMap::new();
    m.insert(page.0, Some(page.1.to_string()));
    assert_code("E_VENUE_OVERLAP", || f.set_platform_config(m));
}

#[test]
fn audit_unr_d_28_overlay_label_family_history_is_sticky() {
    let mut f = fresh(Some(PLATFORM), base());
    // List parent.near under a label family (ShardsToken), then re-list it under a non-label family (RheaClassic)
    publish(&mut f, &[overlay_page(0, 1, json!([{"id": "parent.near", "idx": 0, "family": "ShardsToken"}]))]);
    publish(&mut f, &[overlay_page(0, 1, json!([{"id": "parent.near", "idx": 0, "family": "RheaClassic"}]))]);
    // Child label under parent.near must still be refused as overlapping historical label-family parent
    let page = overlay_page(
        0,
        1,
        json!([
            {"id": "parent.near", "idx": 0, "family": "RheaClassic"},
            {"id": "sub.parent.near", "idx": 1, "family": "RheaClassic"}
        ]),
    );
    at("admin.near", 1);
    let mut m = BTreeMap::new();
    m.insert(page.0, Some(page.1.to_string()));
    assert_code("E_VENUE_OVERLAP", || f.set_platform_config(m));
}

#[test]
fn audit_unr_d_43_read_text_and_pages_gen_emit_relayer_gen() {
    let _f = fresh(Some(PLATFORM), base());
    at("x.near", 0);
    let v: Value = serde_json::from_str(&pages_read(vec![])).unwrap();
    assert_eq!(v["relayer_gen"], json!(1), "read_text must include relayer_gen");
    at("x.near", 0);
    let v2: Value = serde_json::from_str(&pages_read_gen(vec![], None)).unwrap();
    assert_eq!(v2["relayer_gen"], json!(1), "pages_read_gen must preserve relayer_gen");
}

#[test]
fn audit_unr_d_44_create_via_intents_refuses_live_pending() {
    let mut f = fresh(None, base());
    let s = Signer::ed25519("replay-pending");
    let m = msg_json(json!({"v": 1, "device_public_keys": [DEVICE], "caps": null, "automation": null}));
    let mp = signed_create(&s, &m, 200);
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    f.create_via_intents(mp.clone()).detach();
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    assert_code("E_PENDING_EXISTS", || {
        let _ = f.create_via_intents(mp);
    });
}

#[test]
fn audit_unr_d_29_closed_hash_blocks_recreation_collision_and_allows_owner() {
    let mut f = fresh(Some(PLATFORM), base());
    // 1. Original owner closes and can recreate; closed hash record is cleared once recreated.
    create(&mut f, "alice.near", None, None);
    let alice_acc = account_of(&f, "alice.near");
    with_results(FACTORY, vec![PromiseResult::Successful(vec![])]);
    f.on_create(aid("alice.near"), alice_acc.clone(), U128(f.min_funding().as_yoctonear()));
    at(alice_acc.as_str(), 0);
    f.on_account_closed(aid("alice.near"));
    assert_eq!(
        env::storage_read(&[b"fh", alice_acc.as_bytes()].concat()).as_deref(),
        Some(env::sha256_array(b"alice.near").as_slice()),
        "on_account_closed must persist 256-bit owner hash under fh<account>"
    );

    // Simulate another owner colliding on the same 64-bit subaccount prefix: both doors must reject E_CLOSED_HASH.
    let collider_owner = "collider.near";
    let collider_acc = account_of(&f, collider_owner);
    env::storage_write(&[b"fh", collider_acc.as_bytes()].concat(), &env::sha256_array(b"original.near"));
    at(collider_owner, f.min_funding().as_yoctonear());
    assert_code("E_CLOSED_HASH", || {
        f.create_account(Some(DEVICE.parse().unwrap()), None, None, None, None, None)
    });

    // Signed door (check_create & create_via_intents) must also reject E_CLOSED_HASH on collision.
    let s = Signer::p256("recreate-d29");
    let signed_acc = account_of(&f, &s.owner_id());
    env::storage_write(&[b"fh", signed_acc.as_bytes()].concat(), &env::sha256_array(b"original-signed.near"));
    let m = msg_json(json!({"v": 2, "device_public_keys": [DEVICE], "caps": null, "automation": null}));
    let mp = signed_create(&s, &m, 250);
    at("relayer.near", 0);
    assert_code("E_CLOSED_HASH", || f.check_create(mp.clone()));
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    assert_code("E_CLOSED_HASH", || f.create_via_intents(mp.clone()));

    // Original owner (alice.near) recreates: failed create keeps closed_key; successful create clears it.
    create(&mut f, "alice.near", None, None);
    with_results(FACTORY, vec![PromiseResult::Failed]);
    f.on_create(aid("alice.near"), alice_acc.clone(), U128(f.min_funding().as_yoctonear()));
    assert!(env::storage_has_key(&[b"fh", alice_acc.as_bytes()].concat()));
    create(&mut f, "alice.near", None, None);
    with_results(FACTORY, vec![PromiseResult::Successful(vec![])]);
    f.on_create(aid("alice.near"), alice_acc.clone(), U128(f.min_funding().as_yoctonear()));
    assert!(!env::storage_has_key(&[b"fh", alice_acc.as_bytes()].concat()));

    // Original signed owner recreates cleanly too after closing; on_auth refunds "closed_hash" if mismatched.
    env::storage_remove(&[b"fh", signed_acc.as_bytes()].concat());
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    f.create_via_intents(mp).detach();
    env::storage_write(&[b"fh", signed_acc.as_bytes()].concat(), &env::sha256_array(b"original-signed.near"));
    testing_env!(ctx("intents.near", NEAR, 100 * NEAR + NEAR).build());
    f.on_auth(aid(&s.owner_id()), m.clone());
    assert_eq!(events("create_refunded")[0]["reason"], "closed_hash");
    env::storage_remove(&[b"fh", signed_acc.as_bytes()].concat());
    let mp_ok = signed_create(&s, &m, 250);
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    f.create_via_intents(mp_ok).detach();
    testing_env!(ctx("intents.near", NEAR, 100 * NEAR + NEAR).build());
    f.on_auth(aid(&s.owner_id()), m.clone());
    with_results(FACTORY, vec![PromiseResult::Successful(vec![])]);
    f.on_create_intents(aid(&s.owner_id()), signed_acc.clone(), U128(NEAR));
    at(signed_acc.as_str(), 0);
    f.on_account_closed(aid(&s.owner_id()));
    assert!(env::storage_has_key(&[b"fh", signed_acc.as_bytes()].concat()));
    let mp2 = signed_create(&s, &m, 250);
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    f.create_via_intents(mp2).detach();
    testing_env!(ctx("intents.near", NEAR, 100 * NEAR + NEAR).build());
    f.on_auth(aid(&s.owner_id()), m);
    with_results(FACTORY, vec![PromiseResult::Successful(vec![])]);
    f.on_create_intents(aid(&s.owner_id()), signed_acc.clone(), U128(NEAR));
    assert!(!env::storage_has_key(&[b"fh", signed_acc.as_bytes()].concat()));
}

#[test]
fn p3_adapter_factory_overlay_and_tags() {
    use trading_account::platform::model::{Val as TaVal, VenueSpec as TaVenueSpec};
    // Existing Borsh tags 0..=7 stay intact and tag 8 decodes/encodes Adapter + JSON "Adapter".
    let tag = |k: &DexKind| near_sdk::borsh::to_vec(k).unwrap();
    assert_eq!(tag(&DexKind::RheaClassic), [0]);
    assert_eq!(tag(&DexKind::RheaDcl), [1]);
    assert_eq!(tag(&DexKind::Plach), [2]);
    assert_eq!(tag(&DexKind::ShardsToken), [3]);
    assert_eq!(tag(&DexKind::AidolsCurve(AidolsPad::Near)), [4, 0]);
    assert_eq!(tag(&DexKind::FactoryCurve(FactoryPad::VistaLaunch)), [5, 0]);
    assert_eq!(tag(&DexKind::TokenCurve(TokenPad::Npad)), [6, 6]);
    assert_eq!(tag(&DexKind::Kelytra), [7]);

    let adapter: DexKind =
        serde_json::from_str("\"Adapter\"").expect("factory DexKind must accept JSON \"Adapter\"");
    assert_eq!(tag(&adapter), [8]);
    assert_eq!(serde_json::to_string(&adapter).unwrap(), "\"Adapter\"");
    assert_eq!(near_sdk::borsh::from_slice::<DexKind>(&[8]).unwrap(), adapter);
    assert!(!adapter.has_pad());
    assert!(!adapter.label_family());

    // Factory allowlist and venues:0 overlay accept Adapter (exact id, no .label wildcard, 1 B Borsh family size).
    let mut f = fresh(Some(PLATFORM), base());
    publish(
        &mut f,
        &[overlay(json!([
            {
                "id": "adapter.near",
                "idx": 0,
                "family": "Adapter",
                "orderable": true,
                "chain_leg": true,
                "relayer": true,
                "enabled": true,
                "max_gas_tgas": 250
            },
            {
                "id": "sub.adapter.near",
                "idx": 1,
                "family": "Adapter"
            }
        ]))],
    );
    let text = page_text("venues:0").expect("venues:0 stored");
    let (_, entries) = overlay_entries("venues:0", 0, &text);
    assert_eq!(entries.len(), 2);
    let ta_family: trading_account::msg::DexKind = serde_json::from_str("\"Adapter\"").unwrap();
    let ta_spec = TaVenueSpec::default_for(ta_family, Some(0));
    let expected_sz = near_sdk::borsh::to_vec(&(
        trading_account::platform::model::ItemKey::new(
            trading_account::platform::model::S_VENUES,
            0,
            "adapter.near",
        ),
        TaVal::Venue(Some(Box::new(ta_spec))),
    ))
    .unwrap()
    .len();
    assert_eq!(entries[0].atom, expected_sz);

    // Base allowlist setter also accepts DexKind::Adapter.
    at("admin.near", 1);
    f.set_dex_allowlist(vec![
        Dex { id: aid("v2.ref-finance.near"), kind: DexKind::RheaClassic },
        Dex { id: aid("adapter-base.near"), kind: adapter },
    ]);
}

#[test]
fn pqc_factory_cosign_handle_and_create_guards() {
    let mut f = fresh(Some(PLATFORM), base());
    let pq = owner_auth::testkit::PqSigner::random();
    let handle = pq.handle_str();

    // 1. Factory cosign page & restriction accept ml-dsa-65-hash:<bs58(32)> alongside ed25519
    let cosign_page = json!({
        "relayer": {
            "keys": [
                {"idx": 16, "key": DEVICE},
                {"idx": 17, "key": handle}
            ],
            "k": 2,
            "on": true
        },
        "max_age": 10
    });
    publish(&mut f, &[("cosign", cosign_page)]);
    at("admin.near", 1);
    f.restrict_platform(
        vec![json!({"cosign": {"role": "relayer", "key": {"idx": 17, "key": handle}, "removed": true}})],
        None,
    );

    // All-zero ml-dsa-65-hash refused in cosign page
    let zero_handle = owner_auth::ml_dsa_65_hash_str(&[0u8; 32]);
    let bad_cosign = json!({
        "relayer": {"keys": [{"idx": 18, "key": zero_handle}], "k": 1}
    })
    .to_string();
    at("admin.near", 1);
    let mut m = BTreeMap::new();
    m.insert("cosign".into(), Some(bad_cosign));
    assert_code("E_SECTION:cosign", || f.set_platform_config(m));

    // 1b. F3: Factory oneclick page & restriction also accept ml-dsa-65-hash:<bs58(32)> alongside ed25519
    let oneclick_page = json!({
        "keys": [
            {"idx": 1, "key": DEVICE},
            {"idx": 2, "key": handle}
        ],
        "max_slippage_bps": 100,
        "max_loss_bps": 150
    });
    publish(&mut f, &[("oneclick", oneclick_page)]);
    at("admin.near", 1);
    f.restrict_platform(
        vec![json!({"oneclick": {"key": {"idx": 2, "key": handle}, "removed": true}})],
        None,
    );

    // 2. ML-DSA-65 full public key refused in relayer page (preserves ALLOCATION_BYTES / rl 620 B cap)
    let mut wire = Vec::with_capacity(1 + owner_auth::ML_DSA_65_PK_LEN);
    wire.push(2u8);
    wire.extend_from_slice(&pq.raw_pk());
    let pq_near_pk = PublicKey::try_from(wire).unwrap();
    let bad_relayer = json!({"gen": 1, "keys": [{"idx": 32, "key": String::from(&pq_near_pk)}]}).to_string();
    at("admin.near", 1);
    let mut rm = BTreeMap::new();
    rm.insert("relayer:0".into(), Some(bad_relayer));
    assert_code("E_SECTION:relayer:0", || f.set_platform_config(rm));

    // 3. F2: create_account refuses ML-DSA-65 in BOTH device_public_keys AND automation (E_BAD_KEYS)
    at("pqdev.near", f.min_funding().as_yoctonear());
    assert_code("E_BAD_KEYS", || {
        f.create_account(Some(pq_near_pk.clone()), None, None, None, None, None)
    });
    at("pqauto.near", f.min_funding().as_yoctonear());
    assert_code("E_BAD_KEYS", || {
        f.create_account(
            Some(DEVICE.parse().unwrap()),
            None,
            None,
            Some(AutomationInit {
                public_key: pq_near_pk.clone(),
                allowance: U128(MIN_AUTOMATION_ALLOWANCE),
                weekly_yocto: None,
                lanes: None,
            }),
            None,
            None,
        )
    });

    // 4. create_via_intents / check_create reject MlDsa65 and Hybrid arms cleanly with E_PAYLOAD
    let s = Signer::ed25519("pqc-create-guard");
    let create_msg = msg_json(json!({"v": 2, "device_public_keys": [DEVICE], "caps": null, "automation": null}));
    let classical_mp = signed_create(&s, &create_msg, 250);
    let hybrid_mp = pq.sign_hybrid(classical_mp.clone());
    let pure_pq_mp = pq.sign_ml_dsa_65(classical_mp.text());
    at("relayer.near", 0);
    assert_code(owner_auth::E_PAYLOAD, || f.check_create(hybrid_mp.clone()));
    assert_code(owner_auth::E_PAYLOAD, || f.check_create(pure_pq_mp.clone()));
    at("relayer.near", PENDING_DEPOSIT.as_yoctonear());
    assert_code(owner_auth::E_PAYLOAD, || {
        let _ = f.create_via_intents(hybrid_mp);
    });
    assert_code(owner_auth::E_PAYLOAD, || {
        let _ = f.create_via_intents(pure_pq_mp);
    });
}

#[test]
fn audit_unr_f_09_f_10_compiled_slot_reservations_and_lazy_preseed() {
    let mut f = fresh(Some(PLATFORM), base());
    // 1. Fresh factory lazily reports ONECLICK_MANAGER_KEY at idx 0 before any write.
    assert_eq!(
        index_of(&f, "oneclick"),
        json!({"total": 1, "items": [ONECLICK_MANAGER_KEY]})
    );

    // 2. Foreign key at 1Click idx 0 is rejected in both set_platform_config and restrict_platform.
    let foreign_oc = json!({
        "keys": [{"idx": 0, "key": key(1)}],
        "max_slippage_bps": 100,
        "max_loss_bps": 150
    });
    at("admin.near", 1);
    assert_code("E_ONECLICK_IDX", || f.set_platform_config(secs(&[("oneclick", foreign_oc.clone())])));
    at("admin.near", 1);
    assert_code("E_ONECLICK_IDX", || {
        f.restrict_platform(
            vec![json!({"oneclick": {"key": {"idx": 0, "key": key(1)}, "removed": true}})],
            None,
        )
    });

    // 3. ONECLICK_MANAGER_KEY at idx != 0 is rejected in both paths.
    let moved_mgr = json!({
        "keys": [{"idx": 1, "key": ONECLICK_MANAGER_KEY}],
        "max_slippage_bps": 100,
        "max_loss_bps": 150
    });
    at("admin.near", 1);
    assert_code("E_ONECLICK_IDX", || f.set_platform_config(secs(&[("oneclick", moved_mgr)])));
    at("admin.near", 1);
    assert_code("E_ONECLICK_IDX", || {
        f.restrict_platform(
            vec![json!({"oneclick": {"key": {"idx": 1, "key": ONECLICK_MANAGER_KEY}, "removed": true}})],
            None,
        )
    });

    // 4. ONECLICK_MANAGER_KEY at idx 0 is allowed in both publish and restrict, and new keys take idx 1+.
    let valid_oc = json!({
        "keys": [
            {"idx": 0, "key": ONECLICK_MANAGER_KEY},
            {"idx": 1, "key": key(1)}
        ],
        "max_slippage_bps": 100,
        "max_loss_bps": 150
    });
    publish(&mut f, &[("oneclick", valid_oc)]);
    restrict(
        &mut f,
        vec![json!({"oneclick": {"key": {"idx": 0, "key": ONECLICK_MANAGER_KEY}, "removed": true}})],
        None,
    );
    assert_eq!(
        index_of(&f, "oneclick"),
        json!({"total": 2, "items": [ONECLICK_MANAGER_KEY, key(1)]})
    );

    // 5. Cosign compiled-slot pre-seeding and reservation logic (with non-empty compiled set).
    // Clear `gic` first so this sub-check runs cleanly even when `COMPILED_COSIGN_KEYS` is populated (`--features release`).
    near_sdk::env::storage_remove(b"gic");
    let k0 = key(10);
    let k1 = key(11);
    let foreign = key(12);
    let compiled = [k0.as_str(), k1.as_str()];
    let mut t = cosign_table_with(&compiled);
    assert_eq!(t, vec![("relayer".to_string(), 0, k0.clone()), ("relayer".to_string(), 1, k1.clone())]);

    // Compiled key at its own slot succeeds.
    bind_cosign_with(&mut t, "relayer", 0, &k0, &compiled);
    bind_cosign_with(&mut t, "relayer", 1, &k1, &compiled);
    // Foreign key at a non-compiled slot succeeds.
    bind_cosign_with(&mut t, "relayer", 16, &foreign, &compiled);
    // Foreign key at a compiled slot fails E_COSIGN_IDX (even on an unseeded table).
    let mut empty: Vec<(String, u8, String)> = vec![];
    assert_code("E_COSIGN_IDX", || bind_cosign_with(&mut empty, "relayer", 0, &foreign, &compiled));
    assert_code("E_COSIGN_IDX", || bind_cosign_with(&mut t, "relayer", 0, &foreign, &compiled));
    // UNR-F-09: compiled key re-bound at a non-compiled slot fails E_COSIGN_IDX.
    assert_code("E_COSIGN_IDX", || bind_cosign_with(&mut empty, "relayer", 17, &k0, &compiled));
    assert_code("E_COSIGN_IDX", || bind_cosign_with(&mut t, "relayer", 17, &k0, &compiled));
    // Non-relayer role is unaffected by relayer compiled slots.
    bind_cosign_with(&mut t, "other", 0, &foreign, &compiled);
    assert!(t.contains(&("other".to_string(), 0, foreign.clone())));

    // 6. Lazy pre-seed still seeds `"relayer"` when another role is already bound,
    //    and never overwrites an already-populated `"relayer"` entry in `gic`.
    write(b"gic", &vec![("other".to_string(), 0u8, foreign.clone())]);
    assert_eq!(
        cosign_table_with(&compiled),
        vec![
            ("other".to_string(), 0, foreign),
            ("relayer".to_string(), 0, k0.clone()),
            ("relayer".to_string(), 1, k1.clone()),
        ]
    );
    write(b"gic", &vec![("relayer".to_string(), 16u8, key(99))]);
    assert_eq!(cosign_table_with(&compiled), vec![("relayer".to_string(), 16u8, key(99))]);
}
