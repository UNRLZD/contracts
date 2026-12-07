//! v1.7 WP8 (plan §3.6 `init`; checklist docs/money-flows/config-sync-restrictions.md S21, S22, U4,
//! U5; row map contracts/audit-evidence/v170/wp8/0-checklist-map.txt TA-1, TA-2): an account factory
//! 1.4.0 creates on platform-kind code is created under the published config, with the owner's
//! `follow`, the factory-paid allocation, and the rest of the payment back to the factory.
use super::*;
use crate::platform::created::PlatformInit;
use crate::platform::model::{
    item_name, page_code, ItemKey, ALL_PAGES, NARROWING_PAGES, N_PAGES, S_RELAYER, S_VENUES,
};
use crate::platform::records::{K_PC, K_PO, K_PQ, K_PS, K_PX};
use crate::platform::try_load;
use near_sdk::serde_json::{json, Value};

const FACTORY: &str = "tt.near";
const BYTE: u128 = 10_000_000_000_000_000_000;
/// The fixed allocation (5d2, `rl_sizes_are_pinned_for_wp8`): `px`, `pc`'s fixed slots and `ps`.
const ALLOCATION: u128 = 2_058;

fn key(i: u8) -> String {
    String::from(&PublicKey::from_parts(near_sdk::CurveType::ED25519, vec![i; 32]).unwrap())
}

fn base() -> Vec<Dex> {
    vec![
        Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic },
        Dex { id: a("dclv2.ref-labs.near"), kind: DexKind::RheaDcl },
    ]
}

/// `init` as factory 1.4.0 calls it: the raw arguments carry `platform` and `follow`.
fn create(input: Value) -> TradingAccount {
    ctx(FACTORY, 0, 2 * NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    let mut c = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a(FACTORY))
        .signer_account_id(a(FACTORY))
        .account_balance(NearToken::from_yoctonear(2 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build();
    c.input = input.to_string().into_bytes().into();
    testing_env!(c);
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 75, fee_recipient: a("fees.near") },
        caps(UNLIMITED, UNLIMITED),
        base(),
        a("wrap.near"),
        None,
        None,
        None,
    )
}

fn platform(config: &Value, paid: u128) -> Value {
    json!({"config": config.to_string(), "paid": paid.to_string()})
}

/// A published config: an overlay venue and a relayer addition (widenings), a lower limit
/// (narrowing), and a feature restricted. The `init` read carries the restrictions, every narrowing page and
/// the two additive pages holding the additions (C70-77, the lead's build rule for Q2 = B).
fn config() -> Value {
    let s = json!({
        "venues": [{"id": "pool.newdex.near", "idx": 0, "family": "RheaClassic"}],
        "relayer": {"keys": [{"idx": 40, "key": key(2)}]},
        "limits": {"max_open_orders": "100"},
    });
    let carried =
        NARROWING_PAGES | 1 << page_code("venues:0").unwrap() | 1 << page_code("relayer:0").unwrap();
    init_read(7, &s, json!([{"at": "6", "features": {"bit": 2, "on": false}}]), carried)
}

/// The `init` read factory 1.4.0 builds: `get_platform_pages`' value for the pages `carried`.
fn init_read(seq: u64, sections: &Value, restrict: Value, carried: u32) -> Value {
    let raw = super::v170_config::cfg_read(seq, sections, restrict, 0, carried);
    near_sdk::serde_json::from_slice(&raw).unwrap()
}

fn events(name: &str) -> Vec<Value> {
    get_logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|s| near_sdk::serde_json::from_str::<Value>(s).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

/// What went back to the factory in `init`'s receipt.
fn refund() -> u128 {
    get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a(FACTORY))
        .flat_map(|r| r.actions.iter())
        .filter_map(|x| match x {
            near_sdk::mock::MockAction::Transfer { deposit, .. } => Some(deposit.as_yoctonear()),
            _ => None,
        })
        .sum()
}

fn venue_key() -> ItemKey {
    ItemKey::new(S_VENUES, 0, "pool.newdex.near")
}

fn relayer_key() -> ItemKey {
    ItemKey::new(S_RELAYER, 0, &key(2))
}

/// TA-2 (U13): a 1.6.0-style `init` (no `platform`, no `follow`, an older factory) stores nothing
/// of the config, as 1.6.0.
#[test]
fn w8_init_without_platform() {
    let _ = create(json!({"owner": "owner.near"}));
    for k in [K_PC, K_PQ, K_PX, K_PO, K_PS] {
        assert!(!env::storage_has_key(k), "{k:?}");
    }
    assert_eq!(refund(), 0);
    assert!(events("config_allocated").is_empty());
}

/// TA-1 (S21, S22): created under the published config: the allocation, the widenings applied at
/// once (no 72 h: nothing pending), the narrowing and the restriction applied; `platform_paid` is
/// exactly the storage the platform paid for, and the rest goes back to the factory.
#[test]
fn w8_init_applies_config_now() {
    let paid = NEAR / 10;
    // what the same `init` stores without the platform part (the owner records, the state version)
    let _ = create(json!({"owner": "owner.near"}));
    let without = env::storage_usage();
    let c = create(json!({"platform": platform(&config(), paid)}));
    let r = try_load().unwrap();
    let px = r.px.as_ref().expect("allocated");
    let pc = r.pc.as_ref().expect("applied");
    assert!(pc.atoms.iter().any(|(k, _)| *k == venue_key()), "the overlay venue applied at once");
    assert!(pc.atoms.iter().any(|(k, _)| *k == relayer_key()), "the relayer addition applied at once");
    assert!(
        r.pq.items.is_empty(),
        "nothing waits: {:?}",
        r.pq.items.iter().map(|e| item_name(&e.key)).collect::<Vec<_>>()
    );
    assert_eq!(px.features_off & (1 << 2), 1 << 2, "the restriction applied");
    assert_eq!(r.ps, Some(7));
    let used = px.platform_paid;
    let grown = (env::storage_usage() - without) as u128 * BYTE;
    assert_eq!(used, grown, "platform_paid = the storage the payment covered");
    assert!(used > ALLOCATION * BYTE);
    assert_eq!(refund(), paid - used, "the rest back to the factory");
    let e = &events("config_allocated")[0];
    assert_eq!(
        (e["platform_paid"].clone(), e["returned"].clone()),
        (json!(used.to_string()), json!((paid - used).to_string()))
    );
    let s = &events("config_synced")[0];
    assert_eq!(s["mode"], "full");
    assert_eq!(s["seq"], "7");
    // the effective table dispatches the overlay venue and refuses nothing
    let v = c.get_effective_venues();
    assert!(v.iter().any(|x| x.id.as_str() == "pool.newdex.near" && x.enabled));
    assert!(c.get_platform_state().follow);
}

/// TA-1 (U5, F3): `follow: false` (the owner's choice at creation) is stored first: widenings stay
/// available, never applied or pending; narrowings and restrictions apply.
#[test]
fn w8_init_follow_off() {
    let c = create(json!({"platform": platform(&config(), NEAR / 10), "follow": false}));
    let r = try_load().unwrap();
    assert!(!r.po.as_ref().unwrap().follow);
    let pc = r.pc.as_ref().unwrap();
    assert!(!pc.atoms.iter().any(|(k, _)| *k == venue_key() || *k == relayer_key()));
    assert!(r.pq.items.is_empty());
    assert!(
        pc.atoms.iter().any(|(k, _)| k.section == crate::platform::model::S_LIMITS),
        "the narrowing applied"
    );
    assert_eq!(r.px.as_ref().unwrap().features_off & (1 << 2), 1 << 2);
    assert!(!c.get_platform_state().follow);
    assert_eq!(events("follow_set")[0]["by"], "owner");
    // `follow` alone (a deferred allocation) is stored too
    let c = create(json!({"follow": false}));
    assert!(!c.get_platform_state().follow);
    assert!(!env::storage_has_key(K_PX));
}

/// S22: a payment that covers only the fixed allocation applies the restriction set (in the
/// allocation) and refuses what needs more by name (`deposit`); nothing goes back. Less than the
/// allocation fails `init` (the factory refunds the creation).
#[test]
fn w8_init_paid_only_the_allocation() {
    let _ = create(json!({"platform": platform(&config(), ALLOCATION * BYTE)}));
    let r = try_load().unwrap();
    assert_eq!(r.px.as_ref().unwrap().features_off & (1 << 2), 1 << 2);
    assert!(!r.pc.as_ref().unwrap().atoms.iter().any(|(k, _)| *k == venue_key()));
    let s = &events("config_synced")[0];
    assert_ne!(s["mode"], "full");
    assert_eq!(refund(), 0);
    assert_eq!(r.px.as_ref().unwrap().platform_paid, ALLOCATION * BYTE);
    let e = panics(|| {
        let _ = create(json!({"platform": platform(&config(), ALLOCATION * BYTE - 1)}));
    });
    assert_eq!(e, "E_ALLOCATION_DEPOSIT");
}

/// Arguments that name `platform` or `follow` in a form this code can't read fail `init`; a config
/// the account can't read allocates and applies nothing else (the sync's own refusal), and the
/// rest of the payment goes back.
#[test]
fn w8_init_bad_args_and_bad_config() {
    for bad in [json!({"platform": "x"}), json!({"follow": "no"}), json!({"platform": {"config": "{}"}})] {
        let e = panics(move || {
            let _ = create(bad.clone());
        });
        assert_eq!(e, "E_INIT_ARGS");
    }
    let paid = NEAR / 10;
    let _ = create(json!({"platform": {"config": "{not json", "paid": paid.to_string()}}));
    assert_eq!(events("config_sync_refused")[0]["reason"], "bad_json");
    let r = try_load().unwrap();
    let used = r.px.as_ref().unwrap().platform_paid;
    assert_eq!(used, ALLOCATION * BYTE);
    assert_eq!(refund(), paid - used);
}

/// The creation run's second pass never leaves an item pending for good: an item the first pass
/// had no `pq` room for is armed from now (time-rules T2 makes both passes one at the merge).
#[test]
fn w8_init_creation_run_never_parks_an_item() {
    let venues: Vec<Value> = (0..48)
        .map(|i| json!({"id": format!("pool{i:02}.{}.near", "x".repeat(30)), "idx": i, "family": "RheaClassic"}))
        .collect();
    let keys: Vec<Value> = (0..60u8).map(|i| json!({"idx": 40 + i as u16, "key": key(10 + i)})).collect();
    let cfg = init_read(3, &json!({"venues": venues, "relayer": {"keys": keys}}), json!([]), ALL_PAGES);
    let _ = create(json!({"platform": platform(&cfg, NEAR)}));
    let r = try_load().unwrap();
    for e in r.pq.items.iter() {
        assert!(
            e.eta <= T0 + crate::platform::model::widen_delay(&e.key),
            "{} waits until {}",
            item_name(&e.key),
            e.eta
        );
    }
    for p in events("config_synced")[0]["pending"].as_array().unwrap() {
        assert!(p["eta_ns"].as_str().unwrap().parse::<u64>().unwrap() <= T0 + 72 * 3_600 * 1_000_000_000);
    }
}

/// U-T15 and V8 (mutant M17), C70-77 Q2 = B: an `init` read cut after the narrowing pages applies them and the
/// restrictions, leaves the 12 additive pages unread and counts them (`config_allocated.unread`); each page's
/// `read` is the `init` seq or 0. A same-`seq` sync of an additive page applies it; a restrictions read moves
/// no `read`; a read where `venues:1` is too large and `venues:2` applies moves only `venues:2`'s.
#[test]
fn c77_init_leaves_additive_unread_and_page_lag_visible() {
    let s = json!({
        "venues": [
            {"id": "pool.newdex.near", "idx": 0, "family": "RheaClassic"},
            {"id": "two.newdex.near", "idx": 60, "family": "RheaClassic"},
        ],
        "limits": {"max_open_orders": "100"},
    });
    let r = json!([{"at": "6", "features": {"bit": 2, "on": false}}]);
    let mut c =
        create(json!({"platform": platform(&init_read(7, &s, r.clone(), NARROWING_PAGES), NEAR / 10)}));
    assert_eq!(events("config_allocated")[0]["unread"], 12, "{:?}", get_logs());
    let reads =
        |c: &TradingAccount| c.get_platform_state().pages.iter().map(|p| p.read.0).collect::<Vec<_>>();
    let mut want: Vec<u64> =
        (0..N_PAGES).map(|p| if NARROWING_PAGES & (1 << p) != 0 { 7 } else { 0 }).collect();
    assert_eq!(reads(&c), want);
    let listed = |c: &TradingAccount, id: &str| c.get_venues().iter().any(|v| v.id.as_str() == id);
    assert!(!listed(&c, "pool.newdex.near"), "no additive page applied at init");
    assert!(c.get_platform_state().restrictions.features_off.contains(&"RELAYER_BUYS".to_string()));
    assert_eq!(c.get_limits()[crate::platform::model::L_MAX_OPEN_ORDERS].value.0, 100, "the narrowing page");
    // the executor's sync of the additive page, at the same seq
    let v0 = 1 << page_code("venues:0").unwrap();
    let raw = near_sdk::serde_json::to_vec(&init_read(7, &s, r.clone(), v0)).unwrap();
    super::v170_config::sync_pages(&mut c, &raw, v0, NEAR, T0 + 1);
    assert!(listed(&c, "pool.newdex.near"));
    want[1] = 7;
    assert_eq!(reads(&c), want);
    // a restrictions read moves no read
    let raw = json!({"seq": "8", "restrict": r, "pages": {}}).to_string();
    super::v170_config::sync_pages(&mut c, raw.as_bytes(), 0, NEAR, T0 + 2);
    assert_eq!(reads(&c), want, "a restrictions read");
    // venues:1 over P (unread, too_large), venues:2 applied
    let (v1, v2) = (page_code("venues:1").unwrap(), page_code("venues:2").unwrap());
    let fat = format!(
        "{{\"gen\":0,\"entries\":[],\"x\":\"{}\"}}",
        "a".repeat(crate::platform::parse::MAX_PAGE_BYTES)
    );
    let v2_text = super::v170_config::page_text(&s, "venues:2", 0).unwrap();
    let raw = json!({"seq": "9", "restrict": r, "pages": {"venues:1": fat, "venues:2": v2_text}}).to_string();
    super::v170_config::sync_pages(&mut c, raw.as_bytes(), 1 << v1 | 1 << v2, NEAR, T0 + 3);
    assert_eq!(
        super::v170_config::refused(&super::v170_config::synced(), "venues:1").as_deref(),
        Some("too_large")
    );
    assert!(listed(&c, "two.newdex.near"));
    want[v2 as usize] = 9;
    assert_eq!(reads(&c), want, "venues:1 keeps its read, venues:2 moves");
}

/// The JSON shape factory 1.4.0 sends (`PlatformInit`).
#[test]
fn w8_platform_init_shape() {
    let p: PlatformInit = near_sdk::serde_json::from_value(json!({"config": "{}", "paid": "5"})).unwrap();
    assert_eq!((p.config.as_str(), p.paid.0), ("{}", 5));
    let src = include_str!("../../../factory/src/lib.rs");
    assert!(src.contains("pub struct PlatformInit {\n    pub config: String,\n    pub paid: U128,\n}"));
}

#[test]
fn unr_d_01_2a_init_platform_zero_paid_self_funds_and_low_balance_no_panic() {
    let c = create(json!({"platform": platform(&config(), 0)}));
    let r = try_load().unwrap();
    let px = r.px.as_ref().expect("allocated under 2A self-funded path");
    assert_eq!(px.platform_paid, 0, "2A self-funded init owes 0 to factory");
    assert_eq!(refund(), 0, "no refund to factory");
    let e = &events("config_allocated")[0];
    assert_eq!(e["platform_paid"], "0");
    assert_eq!(e["returned"], "0");
    assert!(e["self_paid"].as_str().unwrap().parse::<u128>().unwrap() >= ALLOCATION * BYTE);
    assert_eq!(c.get_limits()[crate::platform::model::L_MAX_OPEN_ORDERS].value.0, 100);

    // Low balance (< RESERVE + WRAP_STORAGE + headroom): init must NOT panic, leaves unallocated
    ctx(FACTORY, 0, crate::policy::RESERVE + crate::WRAP_STORAGE + 100 * BYTE, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    let mut vm = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a(FACTORY))
        .signer_account_id(a(FACTORY))
        .account_balance(NearToken::from_yoctonear(crate::policy::RESERVE + crate::WRAP_STORAGE + 100 * BYTE))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build();
    vm.input = json!({"platform": platform(&config(), 0)}).to_string().into_bytes().into();
    testing_env!(vm);
    let _ = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 75, fee_recipient: a("fees.near") },
        caps(UNLIMITED, UNLIMITED),
        base(),
        a("wrap.near"),
        None,
        None,
        None,
    );
    assert!(!env::storage_has_key(K_PX), "low balance must skip allocation cleanly");
}

#[test]
fn unr_d_43_init_platform_propagates_relayer_slots() {
    let mut c = create(json!({"owner": "owner.near"}));
    ctx(FACTORY, 0, 2 * NEAR, T0);
    let pk2: PublicKey = key(2).parse().unwrap();
    let slots = c.init_platform(Some(PlatformInit { config: config().to_string(), paid: U128(0) }), None);
    assert!(
        slots.contains(&(key(2), 40)),
        "init_platform must return resolved/refused relayer slots: {slots:?}"
    );
    let mut rl = crate::platform::roles::stored();
    crate::platform::roles::seed(&mut rl, std::slice::from_ref(&pk2), NEAR);
    crate::platform::roles::learn(&mut rl, &slots);
    assert_eq!(
        crate::platform::roles::load_rl().slot(crate::platform::roles::ROLE_RELAYER_ID, &pk2),
        Some(40)
    );
}
