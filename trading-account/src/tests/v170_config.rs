//! v1.7.0 WP5 5a/5b (docs/contracts/ta-final-plan.md §3.3-§3.5, §5.15 `cosign`): the platform
//! records, the effective config, the views and the sync's state machine. Test names follow the
//! rows of docs/money-flows/config-sync-restrictions.md §4 (U:: rows).
use super::*;
use crate::platform::controls::OverrideState;
use crate::platform::effective::Effective;
use crate::platform::machine::{self, Ctx, Mode};
use crate::platform::model::*;
use crate::platform::parse;
use crate::platform::records::*;
use crate::platform::{self};
use near_sdk::serde_json::{self, json, Value};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::{Home, MultiPayload, OwnerAuthInit, Standard};

const H: u64 = 3_600 * 1_000_000_000;
const DAY: u64 = 24 * H;
const DEP: u128 = NEAR;
const RHEA: &str = "v2.ref-finance.near";
const DCL: &str = "dclv2.ref-labs.near";
const PLACH: &str = "dex.intear.near";

/// The factory read of every page (`get_platform_pages` with all 20 names, C70-77 §1.5) at generation 0, from
/// sections written in the whole-section shape (`cfg_gen`).
pub(super) fn cfg(seq: u64, sections: Value, restrict: Value) -> Vec<u8> {
    cfg_gen(seq, sections, restrict, 0)
}

/// `cfg` at index generation `gen`: each page's text as the factory stores it (`page_text`; its sha256 is the
/// consent hash), `null` for a page with nothing.
pub(super) fn cfg_gen(seq: u64, sections: Value, restrict: Value, gen: u32) -> Vec<u8> {
    cfg_read(seq, &sections, restrict, gen, ALL_PAGES)
}

/// The factory's answer to `get_platform_pages` for the pages `asked` (bit per page) only.
pub(super) fn cfg_read(seq: u64, sections: &Value, restrict: Value, gen: u32, asked: u32) -> Vec<u8> {
    let pages: serde_json::Map<String, Value> = PAGES
        .iter()
        .enumerate()
        .filter(|(p, _)| asked & (1 << p) != 0)
        .map(|(_, n)| (n.to_string(), page_text(sections, n, gen).map_or(Value::Null, Value::String)))
        .collect();
    json!({"seq": seq.to_string(), "restrict": restrict, "pages": pages}).to_string().into_bytes()
}

/// A sync of the pages `asked` (`sync_platform_config({pages})`'s callback).
pub(super) fn sync_pages(c: &mut TradingAccount, raw: &[u8], asked: u32, deposit: u128, now: u64) {
    sync_ctx(now);
    c.apply_platform_pages(raw, asked, deposit);
}

/// Page `name`'s text, translated from a whole-section value (the test's shape): `venues` items with a numeric
/// `idx` go to the overlay page of that index (`{"gen", "entries"}`), the others (and a `venues` that isn't a
/// list) to the base page; `relayer` keys go to the page of their slot (`{"gen", "keys"}`; a key whose slot
/// can't be read, or a `relayer` that isn't `{"keys": [..]}`, to `relayer:0`); every other section is its
/// own page. None: the page has nothing (`null` in the read).
pub(super) fn page_text(sections: &Value, name: &str, gen: u32) -> Option<String> {
    let pg = page_code(name).unwrap();
    let section = SECTIONS[page_section(pg) as usize];
    let v = sections.get(section)?;
    let range = page_range(pg);
    let idx = |x: &Value, field: &str| x.get(field).and_then(Value::as_u64).map(|i| i as usize);
    match (section, v.as_array(), v.get("keys").and_then(Value::as_array)) {
        ("venues", Some(items), _) => {
            let mine: Vec<&Value> = items
                .iter()
                .filter(|x| match idx(x, "idx") {
                    Some(i) => pg != PG_VENUES && range.contains(&i.min(OVERLAY_SLOTS - 1)),
                    None => pg == PG_VENUES,
                })
                .collect();
            match pg {
                PG_VENUES => Some(Value::from(mine.into_iter().cloned().collect::<Vec<_>>()).to_string()),
                _ if mine.is_empty() => None,
                _ => Some(json!({"gen": gen, "entries": mine}).to_string()),
            }
        }
        ("venues", None, _) => (pg == PG_VENUES).then(|| v.to_string()),
        ("relayer", _, Some(keys)) => {
            let mine: Vec<&Value> = keys
                .iter()
                .filter(|x| match idx(x, "idx").filter(|i| *i >= COMPILED_KEY_SLOTS) {
                    Some(i) => relayer_page(i.min(KEY_SLOTS - 1) as u8) == pg,
                    None => pg == PG_RELAYER,
                })
                .collect();
            (!mine.is_empty()).then(|| json!({"gen": gen, "keys": mine}).to_string())
        }
        ("relayer", _, None) => (pg == PG_RELAYER).then(|| v.to_string()),
        _ => Some(v.to_string()),
    }
}

/// The sha256 of page `name`'s text in `cfg(_, sections, _)` (the consent hash an owner accepts).
pub(super) fn page_hash(sections: &Value, name: &str) -> [u8; 32] {
    env::sha256_array(page_text(sections, name, 0).unwrap().as_bytes())
}

fn section_hash(v: &Value) -> [u8; 32] {
    env::sha256_array(v.to_string().as_bytes())
}

/// A callback context. The mocked VM checks storage accounting, and earlier contexts' writes are
/// not in a fresh context's `storage_usage`, so it starts high enough for any overwrite.
pub(super) fn sync_ctx(now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .storage_usage(1_000_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
}

pub(super) fn sync_at(c: &mut TradingAccount, raw: &[u8], deposit: u128, now: u64) {
    sync_ctx(now);
    c.apply_platform_pages(raw, ALL_PAGES, deposit);
}

pub(super) fn events(name: &str) -> Vec<Value> {
    get_logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

pub(super) fn synced() -> Value {
    let e = events("config_synced");
    assert_eq!(e.len(), 1, "one config_synced per sync: {:?}", get_logs());
    e[0].clone()
}

pub(super) fn listed(d: &Value, list: &str, item: &str) -> bool {
    d[list].as_array().is_some_and(|a| a.iter().any(|x| x == item || x["item"] == item))
}

pub(super) fn refused(d: &Value, item: &str) -> Option<String> {
    d["refused"]
        .as_array()?
        .iter()
        .find(|x| x["item"] == item)
        .map(|x| x["reason"].as_str().unwrap_or("").into())
}

fn sync_refused() -> Option<String> {
    events("config_sync_refused").first().map(|d| d["reason"].as_str().unwrap_or("").into())
}

pub(super) fn allocated() {
    sync_ctx(T0);
    platform::allocate(100, 18 * NEAR / 1_000).unwrap();
}

fn limit(c: &TradingAccount, i: usize) -> u128 {
    c.get_limits()[i].value.0
}

fn pending_eta(c: &TradingAccount, item: &str) -> Option<u64> {
    c.get_platform_state().pending.iter().find(|p| p.item == item).map(|p| p.eta_ns.0)
}

fn venue(c: &TradingAccount, id: &str) -> Option<VenueSpec> {
    c.get_venues().into_iter().find(|v| v.id.as_str() == id).map(|v| v.spec)
}

pub(super) fn with_facts<T>(c: &TradingAccount, f: impl FnOnce(&Facts) -> T) -> T {
    let r = a("fees.near");
    f(&Facts { base: &c.dex_allowlist, creation_fee: 100, creation_recipient: &r })
}

pub(super) fn eff() -> Effective {
    Effective::new(&platform::load(), 100)
}

pub(super) fn with_records(f: impl FnOnce(&mut Records)) {
    let old = platform::load();
    let mut new = old.clone();
    f(&mut new);
    platform::save(&old, &new);
}

pub(super) fn key(i: u8) -> String {
    ed25519_str(&[i; 32])
}

const MANAGER: &str = crate::intents::ONECLICK_MANAGER_KEY;

fn overlay_venue(id: &str, idx: u8) -> Value {
    json!({"id": id, "idx": idx, "family": "RheaClassic"})
}

// ======================= 5a: records, defaults, views =======================

/// U1 (U4): a fresh or migrated account holds no platform record; absent = the compiled defaults.
#[test]
fn fresh_account_has_no_platform_records_and_compiled_defaults() {
    let c = new_account();
    for k in [K_PC, K_PQ, K_PV, K_PX, K_PO, K_OA, K_PS] {
        assert!(!env::storage_has_key(k), "{}", String::from_utf8_lossy(k));
    }
    let st = c.get_platform_state();
    assert!(st.follow && !st.cosign && !st.allocated);
    assert_eq!((st.seq.0, st.fee_bps, st.features_on.len()), (0, 100, FEATURES.len()));
    assert_eq!(st.oneclick.keys, vec![MANAGER.to_string()]);
    // Q20: the slot's loss bound is 150 bps (1.6.1: 50); slippage stays 100
    assert_eq!((st.oneclick.max_slippage_bps, st.oneclick.max_loss_bps), (100, 150));
    assert_eq!(st.home, COMPILED_HOME.map(String::from).to_vec());
    let v = c.get_venues();
    assert_eq!(v.iter().map(|v| v.id.to_string()).collect::<Vec<_>>(), vec![RHEA, DCL, PLACH]);
    assert_eq!(venue(&c, PLACH).unwrap().programs, vec![PLACH_PROGRAM_SEED.to_string()]);
    assert_eq!(venue(&c, RHEA).unwrap().max_gas_tgas, MAX_SWAP_GAS_RHEA as u32);
    assert_eq!(venue(&c, DCL).unwrap().max_gas_tgas, MAX_SWAP_GAS_DCL as u32);
    assert_eq!(venue(&c, PLACH).unwrap().max_gas_tgas, MAX_SWAP_GAS_PLACH as u32);
}

/// T8: the platform keys are the planned ones in the f03 table (Fixed(2) each, prefix-free there).
#[test]
fn raw_keys_match_the_f03_table() {
    let planned: [&[u8]; 7] = [b"pc", b"pq", b"pv", b"px", b"po", b"oa", b"ps"];
    assert_eq!([K_PC, K_PQ, K_PV, K_PX, K_PO, K_OA, K_PS], planned);
}

/// The fixed allocation: px at exactly 1,280 B, pc's fixed slots and ps; made once.
#[test]
fn allocation_is_fixed_and_once() {
    new_account();
    allocated();
    let px = env::storage_read(K_PX).unwrap();
    assert_eq!(px.len(), PX_BYTES);
    let pc = env::storage_read(K_PC).unwrap();
    // mirror: factory `platform::PC_FIXED_BYTES` (its ALLOCATION_BYTES is built from it)
    assert_eq!(pc.len(), 644, "pc's fixed part");
    let total =
        [(K_PX, px.len()), (K_PC, pc.len()), (K_PS, 8)].iter().map(|(k, l)| k.len() + l + 40).sum::<usize>();
    // plan §3.3 with C70-77 / C70-44 (pc's 20 read seqs and 2 generations, 255 key slots): 2,058 B, ≈ 0.021 N
    assert!(total <= 2_058, "allocation {total} B");
    assert_eq!(platform::allocate(100, 1), Err("E_ALLOCATED"));
    // a restriction set never changes px's size
    let mut p = Px::empty(1);
    for i in 0..VENUE_SLOTS {
        p.set_venue_off(i, VF_RELAYER);
    }
    p.limits = [1; N_LIMITS];
    assert_eq!(near_sdk::borsh::to_vec(&p).unwrap().len(), PX_BYTES);
}

/// L1: 256 orders (C70-29; was 128), 90 d, 512 B, 64 routes, sweep 32, both emergency levers off, 1 N, 4 lanes,
/// slot 9 retired (queue-contract Q9; was 0.9 N), 75 h, 200, 2 (plan revision 11). Red on 1.6.0 in placement (64 orders, 256 B): the
/// placement checks read these in 5d.
#[test]
fn limit_defaults() {
    let c = new_account();
    let l: Vec<u128> = c.get_limits().iter().map(|l| l.value.0).collect();
    let off = u32::MAX as u128;
    // slot 1: the retired max_order_ttl_days (WP6, T15 removed); slot 5: max_unproven_reopens (UNR-D-32 default 5);
    // slot 9: the retired max_gas_fund (Q9)
    assert_eq!(l, vec![256, 0, 512, 64, 32, 5, off, NEAR, 4, 0, 75, 200, 2, 1000, 10]);
    assert!(
        l[L_MAX_OPEN_ORDERS] > MAX_OPEN_ORDERS as u128 && l[L_MAX_TRIGGER_META] > MAX_TRIGGER_META as u128
    );
    let all = c.get_limits();
    let live: Vec<&str> = all.iter().filter(|l| !l.live).map(|l| l.name.as_str()).collect();
    assert_eq!(
        live,
        vec![
            "max_open_orders",
            "retired_max_order_ttl_days",
            "max_trigger_meta",
            "max_listed_routes",
            "retired_max_gas_fund",
            "max_quote_deadline_h",
            "max_builders"
        ],
        "the grandfathered limits (m11), the retired slots, and the builder count (C70-40: a stored record's bound)"
    );
}

/// L2 (C4): every floor is at least the 1.6.0 value or the honest need; below it is refused.
#[test]
fn limit_floors_at_or_above_160() {
    assert!(LIMITS[L_MAX_OPEN_ORDERS].floor >= MAX_OPEN_ORDERS as u128);
    assert!(LIMITS[L_MAX_TRIGGER_META].floor >= MAX_TRIGGER_META as u128);
    assert!(LIMITS[L_MAX_LISTED_ROUTES].floor > 40, "above the terminal's 40");
    assert!(LIMITS[L_MAX_AUTOMATION_ALLOWANCE].floor >= MIN_AUTOMATION_ALLOWANCE);
    // slots 1 (WP6, T15 removed) and 9 (Q9) are retired: never a config item, so no bounds to check
    for (i, l) in
        LIMITS.iter().enumerate().filter(|(i, _)| *i != L_RETIRED_ORDER_TTL && *i != L_RETIRED_GAS_FUND)
    {
        assert!(l.floor <= l.default && l.default <= l.ceiling, "{}", l.name);
        // builder_max_fee's floor is 0 (C70-40: the platform may turn builder fees off): nothing under it
        if l.floor > 0 {
            assert_eq!(check_limit(i, l.floor - 1), Err("under_floor"));
        }
        assert_eq!(check_limit(i, l.ceiling + 1), Err("over_ceiling"));
    }
    let mut c = new_account();
    sync_at(&mut c, &cfg(1, json!({"limits": {"max_open_orders": "63"}}), json!([])), DEP, T0);
    assert_eq!(refused(&synced(), "limits:max_open_orders").as_deref(), Some("under_floor"));
    assert_eq!(limit(&c, L_MAX_OPEN_ORDERS), 256);
}

/// F18 (C9): overrides are 2-bit fields over fixed indices: no count limit, fixed size.
#[test]
fn overrides_fixed_size_no_cap() {
    let empty = near_sdk::borsh::to_vec(&Po::default()).unwrap().len();
    let mut po = Po::default();
    for i in 0..VENUE_SLOTS {
        po.set_venue(i, [OVR_OWNER_OFF, OVR_DEVICE_OFF, OVR_OWNER_ON][i % 3]);
    }
    for b in 0..32 {
        po.set_feature(b, OVR_OWNER_OFF);
    }
    for s in 0..KEY_SLOTS {
        po.set_relayer(s, OVR_DEVICE_OFF);
    }
    assert_eq!(near_sdk::borsh::to_vec(&po).unwrap().len(), empty);
    for i in 0..VENUE_SLOTS {
        assert_eq!(po.venue(i), [OVR_OWNER_OFF, OVR_DEVICE_OFF, OVR_OWNER_ON][i % 3]);
    }
    assert_eq!((po.feature(31), po.relayer(KEY_SLOTS - 1)), (OVR_OWNER_OFF, OVR_DEVICE_OFF));
    // the full record with every bound override and fee record stays under 1 KiB
    po.bound = (0..MAX_BOUND as u16).map(|i| Bound { kind: 0, index: i, seq: u64::MAX }).collect();
    po.fee.live = vec![(1, u64::MAX); MAX_FEE_RECORDS];
    po.fee.seqs = vec![([9; 32], u64::MAX); MAX_FEE_SEQS];
    assert!(near_sdk::borsh::to_vec(&po).unwrap().len() <= MAX_PO_BYTES);
}

/// F15: the veto set is bounded by the registry size.
#[test]
fn veto_set_bounded() {
    let registry = BASE_SLOTS
        + OVERLAY_SLOTS
        + MAX_TAXED * 4
        + N_LIMITS
        + FEATURES.len()
        + 2
        + MAX_FEE_KEYS
        + MAX_RELAYER_ADDS
        + MAX_COSIGN_KEYS
        + 2;
    assert!(MAX_VETOES >= registry, "{MAX_VETOES} < {registry}");
}

/// V10: narrowing / widening per VenueSpec field (plan §3.4).
#[test]
fn venue_spec_direction_per_field() {
    let b = Some(Box::new(VenueSpec::default_for(DexKind::Plach, Some(3))));
    let with = |f: &dyn Fn(&mut VenueSpec)| {
        let mut s = (**b.as_ref().unwrap()).clone();
        f(&mut s);
        Some(Box::new(s))
    };
    assert_eq!(venue_dir(&None, &b), Dir::Widen, "a new entry");
    assert_eq!(venue_dir(&b, &None), Dir::Narrow, "an entry removed");
    assert_eq!(venue_dir(&b, &with(&|s| s.enabled = false)), Dir::Narrow);
    assert_eq!(venue_dir(&with(&|s| s.relayer = false), &b), Dir::Widen);
    assert_eq!(venue_dir(&b, &with(&|s| s.programs.push("x/y".into()))), Dir::Widen, "program added");
    assert_eq!(venue_dir(&b, &with(&|s| s.programs.clear())), Dir::Narrow, "program removed");
    assert_eq!(venue_dir(&b, &with(&|s| s.leg2_min_gas_tgas = 50)), Dir::Narrow, "leg-2 floor raised");
    assert_eq!(venue_dir(&with(&|s| s.leg2_min_gas_tgas = 50), &b), Dir::Widen, "leg-2 floor lowered");
    // (WP6: the top-up day window is gone, P7; the per-op value is the one top-up field)
    assert_eq!(venue_dir(&b, &with(&|s| s.storage_top_up_op = U128(NEAR / 100))), Dir::Narrow);
    assert_eq!(venue_dir(&b, &with(&|s| s.storage_top_up_op = U128(NEAR / 40))), Dir::Widen);
    // identity: a remove + add
    assert_eq!(venue_dir(&b, &with(&|s| s.idx = Some(4))), Dir::Split(Val::Venue(None)));
    // mixed: the narrowing part now
    let mixed = with(&|s| {
        s.enabled = false;
        s.storage_top_up_op = U128(NEAR / 40);
    });
    assert_eq!(venue_dir(&b, &mixed), Dir::Split(Val::Venue(with(&|s| s.enabled = false))));
    // compiled bounds: refused, never clamped (S19, S20)
    assert_eq!(with(&|s| s.max_gas_tgas = 266).unwrap().check(), Err("over_ceiling"));
    let rhea = VenueSpec { max_gas_tgas: 199, ..VenueSpec::default_for(DexKind::RheaClassic, None) };
    assert_eq!(rhea.check(), Err("under_floor"));
    assert_eq!(with(&|s| s.storage_top_up_op = U128(NEAR / 10)).unwrap().check(), Err("over_ceiling"));
    assert_eq!(with(&|s| s.storage_top_up_op = U128(NEAR / 100 + 1)).unwrap().check(), Err("invalid"));
}

// ======================= 5b: the sync and its state machine =======================

/// S1: a published item equal to the applied one changes nothing.
#[test]
fn sync_same_item_is_noop() {
    let mut c = new_account();
    allocated();
    let raw = cfg(1, json!({"limits": {"max_open_orders": "128"}, "features": {"off": []}}), json!([]));
    sync_at(&mut c, &raw, 0, T0);
    let d = synced();
    assert_eq!((d["applied"].as_array().unwrap().len(), d["pending"].as_array().unwrap().len()), (0, 0));
    let r = platform::load();
    assert_eq!(r.pc.as_ref().unwrap().atoms.len(), 0);
    sync_at(&mut c, &raw, 0, T0 + H);
    assert_eq!(platform::load(), r, "no storage write");
}

/// S16: below 150 TGas the sync is refused before the factory read.
#[test]
fn sync_min_gas() {
    let mut c = new_account();
    for (tgas, ok) in [(149, false), (150, true)] {
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("stranger.near"))
            .attached_deposit(NearToken::from_yoctonear(NEAR / 100))
            .prepaid_gas(Gas::from_tgas(tgas))
            .build());
        if ok {
            c.sync_platform_config();
            let rs = get_created_receipts();
            assert_eq!(rs.len(), 2, "the view + the callback");
            assert_eq!(rs[0].receiver_id, a("tt.near"), "the factory = the parent");
            match &rs[1].actions[0] {
                MockAction::FunctionCallWeight { method_name, args, prepaid_gas, gas_weight, .. } => {
                    assert_eq!(method_name, b"on_platform_pages");
                    let (dep, _, _): (U128, Vec<String>, Option<u32>) =
                        near_sdk::borsh::from_slice(args).unwrap();
                    assert_eq!(dep.0, NEAR / 100, "the callback knows the deposit");
                    assert_eq!(
                        (*prepaid_gas, gas_weight.0),
                        (Gas::from_tgas(30), 1),
                        "static + all leftover"
                    );
                }
                x => panic!("{x:?}"),
            }
            assert_eq!(rs[1].receipt_indices, vec![0]);
        } else {
            assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.sync_platform_config())), "E_SYNC_GAS");
            assert!(get_created_receipts().is_empty());
        }
    }
}

/// S13 (FR1): an unreadable, oversized, malformed or empty read changes nothing.
#[test]
fn oversized_or_bad_json_changes_nothing() {
    let mut c = new_account();
    allocated();
    let before = platform::load();
    let big = format!("{{\"seq\":\"1\",\"pad\":\"{}\"}}", "x".repeat(parse::max_read_bytes(N_PAGES)));
    for (raw, why) in [
        (big.as_bytes(), "too_large"),
        (&b"not json"[..], "bad_json"),
        (&b""[..], "bad_json"),
        (&b"{}"[..], "bad_json"),
        (&br#"{"seq":"x"}"#[..], "bad_json"),
    ] {
        sync_at(&mut c, raw, DEP, T0);
        assert_eq!(sync_refused().as_deref(), Some(why));
        assert!(events("config_synced").is_empty());
        assert_eq!(platform::load(), before);
    }
    for (res, why) in [
        (PromiseResult::Failed, "factory_unreadable"),
        (PromiseResult::Successful(big.into_bytes()), "too_large"),
    ] {
        testing_env!(
            VMContextBuilder::new().current_account_id(me()).predecessor_account_id(me()).build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![res],
        );
        c.on_platform_pages(U128(DEP), PAGES.iter().map(|p| p.to_string()).collect(), None);
        assert_eq!(sync_refused().as_deref(), Some(why));
        assert_eq!(platform::load(), before);
    }
}

/// S15: the state machine computes everything first; storage is written only at the end.
#[test]
fn sync_callback_writes_last() {
    let c = new_account();
    allocated();
    let before = platform::load();
    let raw = cfg(3, json!({"limits": {"max_open_orders": "100", "sweep_batch": "40"}}), json!([]));
    let facts = Facts { base: &c.dex_allowlist, creation_fee: 100, creation_recipient: &a("fees.near") };
    let p = parse::parse(&raw, Some(ALL_PAGES), &facts).unwrap();
    let (new, rep) = machine::run(
        &Ctx { now: T0, facts, rl: Default::default(), relayer_keys: vec![], custom_intents_busy: false },
        &before,
        &p,
        Mode::Full,
    );
    assert!(new != before && !rep.applied.is_empty());
    assert_eq!(platform::load(), before, "run() wrote nothing");
}

/// T2 (the owner's real-time rule, time-rules decisions part 3): a widening the account follows applies at the sync
/// that reads it, with no wait and nothing pending.
#[test]
fn t2_a_widening_applies_at_the_sync_that_reads_it() {
    let mut c = new_account();
    let raw = cfg(1, json!({"limits": {"max_open_orders": "200", "sweep_batch": "64"}}), json!([]));
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert!(
        listed(&d, "applied", "limits:max_open_orders") && listed(&d, "applied", "limits:sweep_batch"),
        "{d}"
    );
    assert_eq!((limit(&c, L_MAX_OPEN_ORDERS), limit(&c, L_SWEEP_BATCH)), (200, 64));
    assert!(c.get_platform_state().pending.is_empty());
    // a widening that grows no record costs no storage: it applies at a sync with no deposit too
    sync_at(&mut c, &cfg(2, json!({"limits": {"max_open_orders": "210"}}), json!([])), 0, T0 + 1);
    assert_eq!((limit(&c, L_MAX_OPEN_ORDERS), synced()["mode"].clone()), (210, json!("full")));
    // one that grows `pc` (a new venue) is refused at a deposit-short sync, nothing stored, and applies at the
    // next paid sync, never later
    let v = cfg(3, json!({"venues": [overlay_venue("pool.near", 0)]}), json!([]));
    sync_at(&mut c, &v, 0, T0 + 2);
    let d = synced();
    assert_eq!(
        (refused(&d, "venues:pool.near").as_deref(), venue(&c, "pool.near").is_none()),
        (Some("deposit"), true),
        "{d}"
    );
    sync_at(&mut c, &v, DEP, T0 + 3);
    assert!(listed(&synced(), "applied", "venues:pool.near") && venue(&c, "pool.near").is_some());
    assert!(c.get_platform_state().pending.is_empty());
}

/// The fee raise (T3's 30-day notice, the only widening that still pends), on S4, S5, S7 and the step-6 rule:
/// identical content keeps its eta; changed content re-arms a fresh 30 days; past its eta it applies only inside a
/// sync.
fn fee_lowered(c: &mut TradingAccount) {
    sync_at(c, &cfg(1, json!({"fee": {"fee_bps": 50}}), json!([])), DEP, T0);
    assert_eq!(c.get_platform_state().fee_bps, 50);
}

#[test]
fn identical_pending_keeps_eta() {
    let mut c = new_account();
    fee_lowered(&mut c);
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + H);
    assert_eq!(pending_eta(&c, "fee:fee_bps"), Some(T0 + H + 30 * DAY));
    sync_at(&mut c, &cfg(3, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + 10 * H);
    assert_eq!(pending_eta(&c, "fee:fee_bps"), Some(T0 + H + 30 * DAY), "re-sync keeps the eta");
    assert_eq!(c.get_platform_state().fee_bps, 50);
}

#[test]
fn changed_pending_rearms_72h() {
    let mut c = new_account();
    fee_lowered(&mut c);
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + H);
    sync_at(&mut c, &cfg(3, json!({"fee": {"fee_bps": 90}}), json!([])), DEP, T0 + 70 * H);
    let d = synced();
    assert!(listed(&d, "dropped", "fee:fee_bps") && listed(&d, "pending", "fee:fee_bps"), "{d}");
    assert_eq!(pending_eta(&c, "fee:fee_bps"), Some(T0 + 70 * H + 30 * DAY));
    sync_at(&mut c, &cfg(4, json!({"fee": {"fee_bps": 90}}), json!([])), DEP, T0 + H + 30 * DAY + 1);
    assert_eq!(c.get_platform_state().fee_bps, 50, "the old eta no longer counts");
}

#[test]
fn pending_applies_only_in_sync() {
    let mut c = new_account();
    fee_lowered(&mut c);
    let raw = |seq| cfg(seq, json!({"fee": {"fee_bps": 80}}), json!([]));
    sync_at(&mut c, &raw(2), DEP, T0 + H);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 40 * DAY);
    assert_eq!(c.get_platform_state().fee_bps, 50, "past its eta, no sync yet: not applied");
    sync_at(&mut c, &raw(2), DEP, T0 + 40 * DAY);
    assert!(listed(&synced(), "applied", "fee:fee_bps"));
    assert_eq!(c.get_platform_state().fee_bps, 80);
    assert!(c.get_platform_state().pending.is_empty());
}

/// S6 / S8 (the UNR-C-07 class), unit side: a fee raise withdrawn before or after its eta is dropped and never
/// applies; published again, it gets a fresh 30 days.
#[test]
fn withdrawn_widening_dropped_never_applies() {
    let mut c = new_account();
    fee_lowered(&mut c);
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + H);
    sync_at(&mut c, &cfg(3, json!({"fee": {"fee_bps": 50}}), json!([])), DEP, T0 + 31 * DAY);
    let d = synced();
    assert!(listed(&d, "dropped", "fee:fee_bps") && !listed(&d, "applied", "fee:fee_bps"), "{d}");
    assert_eq!(c.get_platform_state().fee_bps, 50);
    sync_at(&mut c, &cfg(4, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + 32 * DAY);
    assert_eq!(pending_eta(&c, "fee:fee_bps"), Some(T0 + 62 * DAY), "a fresh 30 days");
}

/// S9 (rule 2, FR15): a read with a seq below the highest seen is dropped whole.
#[test]
fn stale_seq_callback_discarded() {
    let mut c = new_account();
    sync_at(&mut c, &cfg(11, json!({"limits": {"max_open_orders": "100"}}), json!([])), DEP, T0);
    let after_new = platform::load();
    // the older read (it still had a widening the DAO since withdrew) lands last
    sync_at(&mut c, &cfg(10, json!({"limits": {"sweep_batch": "64"}}), json!([])), DEP, T0 + 1);
    assert_eq!(sync_refused().as_deref(), Some("stale_seq"));
    assert_eq!(platform::load(), after_new);
}

/// S10: a factory seq that goes backwards is treated as stale; the same seq again is fine.
#[test]
fn seq_regression_refused() {
    let mut c = new_account();
    sync_at(&mut c, &cfg(5, json!({}), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(4, json!({}), json!([])), DEP, T0 + 1);
    assert_eq!(sync_refused().as_deref(), Some("stale_seq"));
    sync_at(&mut c, &cfg(5, json!({"limits": {"sweep_batch": "20"}}), json!([])), DEP, T0 + 2);
    assert!(sync_refused().is_none());
    assert_eq!(limit(&c, L_SWEEP_BATCH), 20);
    assert_eq!(c.get_platform_state().seq.0, 5);
}

/// S11, K1, K2 (C10): unknown restriction sections, limit keys and feature bits are refused or ignored one by
/// one; the rest applies. C70-77: a future section is a future page, never asked by 1.7.0 (no `section:` item).
#[test]
fn unknown_items_refused_one_by_one() {
    let mut c = new_account();
    let raw = cfg(
        1,
        json!({"copy": {"leaders": []}, "limits": {"bogus": "1", "max_open_orders": "100"},
               "features": {"off": [1, 31, 40]}}),
        json!([{"at": "1", "copy": {"x": 1}}]),
    );
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert_eq!(refused(&d, "limits:bogus").as_deref(), Some("unknown_limit"));
    assert_eq!(refused(&d, "restrict:copy@1").as_deref(), Some("unknown_section"));
    assert!(
        listed(&d, "applied", "limits:max_open_orders") && listed(&d, "applied", "features:CHAIN_ORDERS")
    );
    assert_eq!(limit(&c, L_MAX_OPEN_ORDERS), 100);
    let on = c.get_platform_state().features_on;
    assert!(!on.contains(&"CHAIN_ORDERS".to_string()) && on.len() == FEATURES.len() - 1);
}

/// C70-77 (§1.5): a future section is a future page, which a 1.7.0 account never asks for, so it stays unread and
/// the sync applies the rest; a read carrying a page the account didn't ask for is refused whole (`bad_read`, the
/// factory never sends one) and changes nothing.
#[test]
fn unknown_future_section_refused_sync_ok() {
    let mut c = new_account();
    sync_at(&mut c, &cfg(1, json!({"copy": {}, "limits": {"sweep_batch": "20"}}), json!([])), DEP, T0);
    assert!(sync_refused().is_none());
    assert_eq!(limit(&c, L_SWEEP_BATCH), 20);
    let raw =
        json!({"seq": "2", "restrict": [], "pages": {"limits": "{\"sweep_batch\":\"10\"}", "copy": "{}"}});
    sync_at(&mut c, raw.to_string().as_bytes(), DEP, T0 + 1);
    assert_eq!(sync_refused().as_deref(), Some("bad_read"));
    assert_eq!(limit(&c, L_SWEEP_BATCH), 20, "nothing applied");
    assert_eq!(c.get_platform_state().seq.0, 1);
}

#[test]
fn unknown_feature_bit_ignored() {
    let mut c = new_account();
    allocated();
    let raw = cfg(
        1,
        json!({"features": {"off": [8, 12, 63]}}),
        json!([{"at": "1", "features": {"bit": 30, "on": false}}]),
    );
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert_eq!(d["refused"].as_array().unwrap().len(), 0);
    assert_eq!(c.get_platform_state().features_on.len(), FEATURES.len());
    assert_eq!(platform::load().px.unwrap().features_off, 0);
}

/// S12 (FR2): an invalid item is refused with its reason and changes nothing; the others apply.
#[test]
fn invalid_item_refused_rest_applies() {
    let mut c = new_account();
    let raw = cfg(
        1,
        json!({
            "venues": [
                {"id": "Bad Id!"},
                {"id": "new.near", "idx": 0, "family": "NoSuchFamily"},
                {"id": DCL, "family": "Plach"},
                {"id": RHEA, "leg2_min_gas_tgas": 20},
                {"id": RHEA, "leg2_min_gas_tgas": 30},
            ],
            "limits": {"max_open_orders": "1025", "sweep_batch": "20"},
        }),
        json!([]),
    );
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert_eq!(refused(&d, "venues:#0").as_deref(), Some("bad_id"));
    assert_eq!(refused(&d, "venues:new.near").as_deref(), Some("invalid"));
    assert_eq!(refused(&d, &format!("venues:{DCL}")).as_deref(), Some("family_mismatch"));
    // C70-77: `new.near` (idx 0) is on venues:0, so the second RHEA patch is the base page's 4th item
    assert_eq!(refused(&d, "venues:#3").as_deref(), Some("duplicate"));
    assert_eq!(refused(&d, "limits:max_open_orders").as_deref(), Some("over_ceiling"));
    assert_eq!(limit(&c, L_SWEEP_BATCH), 20);
    assert_eq!(limit(&c, L_MAX_OPEN_ORDERS), 256, "refused, never clamped");
    assert_eq!(venue(&c, RHEA).unwrap().leg2_min_gas_tgas, 20, "the valid patch applied (narrowing)");
    assert_eq!(venue(&c, DCL).unwrap().family, DexKind::RheaDcl);
}

/// S19 / S20: over a ceiling or under a floor is refused, never clamped.
#[test]
fn ceiling_refused_not_clamped() {
    let mut c = new_account();
    let raw = cfg(
        1,
        json!({"limits": {"max_open_orders": "1025"}, "venues": [{"id": DCL, "max_gas_tgas": 251}],
               "taxed": [{"suffix": "nearpaid.near", "kind": "NearPaid", "view_gas_tgas": 21}]}),
        json!([]),
    );
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert_eq!(refused(&d, "limits:max_open_orders").as_deref(), Some("over_ceiling"));
    assert_eq!(refused(&d, &format!("venues:{DCL}")).as_deref(), Some("over_ceiling"));
    assert_eq!(refused(&d, "taxed:nearpaid.near:NearPaid").as_deref(), Some("over_ceiling"));
    for i in ["limits:max_open_orders", "taxed:nearpaid.near:NearPaid", &format!("venues:{DCL}")] {
        assert!(pending_eta(&c, i).is_none(), "{i}");
    }
    assert_eq!(venue(&c, DCL).unwrap().max_gas_tgas, 150);
}

#[test]
fn floor_refused_not_clamped() {
    let mut c = new_account();
    allocated();
    let raw = cfg(
        1,
        json!({"limits": {"sweep_batch": "15"}, "venues": [{"id": RHEA, "max_gas_tgas": 149}]}),
        json!([{"at": "1", "limits": {"name": "max_trigger_meta", "value": "255"}},
               {"at": "1", "venues": {"id": DCL, "max_gas_tgas": 100}}]),
    );
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert_eq!(refused(&d, "limits:sweep_batch").as_deref(), Some("under_floor"));
    assert_eq!(refused(&d, &format!("venues:{RHEA}")).as_deref(), Some("under_floor"));
    assert_eq!(refused(&d, "restrict:limits@1").as_deref(), Some("under_floor"));
    assert_eq!(refused(&d, &format!("restrict:venues:{DCL}@1")).as_deref(), Some("under_floor"));
    assert_eq!((limit(&c, L_SWEEP_BATCH), limit(&c, L_MAX_TRIGGER_META)), (32, 512));
}

/// S18: a section that mixes narrowing and widening fields is split field by field.
#[test]
fn mixed_item_split_per_field() {
    let mut c = new_account();
    let item = json!({"venues": [{"id": PLACH, "relayer": false, "programs": ["slimedragon.near/xyk", "a.near/clmm"]}]});
    sync_at(&mut c, &cfg(1, item.clone(), json!([])), DEP, T0);
    let d = synced();
    let name = format!("venues:{PLACH}");
    assert!(listed(&d, "applied", &name) && !listed(&d, "pending", &name), "{d}");
    let v = venue(&c, PLACH).unwrap();
    // T2: the narrowing field and the widening one both apply now
    assert!(!v.relayer && v.programs.len() == 2, "{:?}", v.programs);
    sync_at(&mut c, &cfg(1, item, json!([])), DEP, T0 + 1);
    let v = venue(&c, PLACH).unwrap();
    assert!(!v.relayer && v.programs.len() == 2);
}

// ======================= restrictions (the overlay and the destructive slots) =======================

/// R5: the restrict channel can't widen: venue on, bit on, key un-refused, a recipient, a template
/// removed, a chain re-added (widening forms, refused); a fee cap over the creation fee is refused
/// `over_ceiling`. A cap above the applied value is a narrowing form: kept, and harmless (M1).
#[test]
fn restrict_widening_item_refused_by_ta() {
    let mut c = new_account();
    allocated();
    // the read's seq covers every `at` it carries (5d nit b clamps an `at` above it)
    let raw = cfg(
        2,
        json!({}),
        json!([
            {"at": "1", "venues": {"id": RHEA, "enabled": true}},
            {"at": "1", "features": {"bit": 1, "on": true}},
            {"at": "1", "relayer": {"key": key(1), "idx": 40, "refused": false}},
            {"at": "1", "fee": {"recipient": "evil.near"}},
            {"at": "1", "taxed": {"suffix": "x.near", "kind": "Nearly", "view_gas_tgas": 9, "removed": true}},
            {"at": "1", "home": {"chain": "eth", "removed": false}},
            {"at": "2", "fee": {"fee_bps": 101}},
            {"at": "2", "limits": {"name": "max_open_orders", "value": "300"}},
        ]),
    );
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    for item in [
        format!("restrict:venues:{RHEA}@1"),
        "restrict:features@1".into(),
        "restrict:relayer@1".into(),
        "restrict:fee@1".into(),
        "restrict:taxed@1".into(),
        "restrict:home@1".into(),
    ] {
        assert_eq!(refused(&d, &item).as_deref(), Some("not_narrowing"), "{item}");
    }
    assert_eq!(refused(&d, "restrict:fee@2").as_deref(), Some("over_ceiling"));
    assert_eq!(refused(&d, "restrict:limits@2"), None, "a cap above the applied value: kept");
    let mut px = Px::empty(18 * NEAR / 1_000);
    px.limits[L_MAX_OPEN_ORDERS] = 300;
    // the over-ceiling fee cap keeps the fee section's overlay: feature allows bind below it
    px.kept_at = [0, 2, 0];
    // and the highest restriction in force per kind (third pass Minor): the kept fee cap's
    px.restricted_max_at = [0, 2, 0];
    assert_eq!(platform::load().px.unwrap(), px, "nothing else in the overlay");
    assert_eq!((limit(&c, L_MAX_OPEN_ORDERS), c.get_platform_state().fee_bps), (256, 100));
}

/// R5 / second-pass M-E: lowering a tax view's gas fails open, so it is widening either way.
#[test]
fn tax_view_gas_lowering_is_widening() {
    let mut c = new_account();
    allocated();
    let t = |g: u8| {
        json!({"taxed": [{"suffix": "nearlytrade.near", "kind": "Nearly", "view_gas_tgas": g},
                                      {"suffix": "nearpaid.near", "kind": "NearPaid", "view_gas_tgas": 5},
                                      {"suffix": "nucleusbroker.near", "kind": "Nucleus", "view_gas_tgas": 5},
                                      {"suffix": "nearrr-fun.near", "kind": "Nearrr", "view_gas_tgas": 5}]})
    };
    sync_at(&mut c, &cfg(1, t(10), json!([])), DEP, T0);
    assert!(
        listed(&synced(), "applied", "taxed:nearlytrade.near:Nearly"),
        "raised: a widening, at once (T2)"
    );
    sync_at(&mut c, &cfg(2, t(5), json!([])), DEP, T0 + 73 * H);
    assert!(
        listed(&synced(), "applied", "taxed:nearlytrade.near:Nearly"),
        "lowered: a widening too, at once"
    );
    // through the restrict channel a lower view gas composes by max: it never lowers pc's (M1)
    let r =
        json!([{"at": "3", "taxed": {"suffix": "nearlytrade.near", "kind": "Nearly", "view_gas_tgas": 6}}]);
    sync_at(&mut c, &cfg(3, t(10), r), DEP, T0 + 74 * H);
    assert_eq!(refused(&synced(), "restrict:taxed@3"), None);
    let g = with_facts(&c, |f| eff().taxed(f)).into_iter().find(|t| t.0 == "nearlytrade.near").map(|t| t.2);
    assert_eq!(g, Some(10), "max of pc's 10 and the overlay's 6");
}

/// R8: active restrictions compose (numbers min, flags AND); lifting one returns the next value,
/// lifting all returns pc's (no restore data, any follow setting).
#[test]
fn overlay_composes_and_lift_returns_to_next() {
    let mut c = new_account();
    allocated();
    let r100 = json!({"at": "5", "limits": {"name": "max_open_orders", "value": "100"}});
    let r80 = json!({"at": "6", "limits": {"name": "max_open_orders", "value": "80"}});
    let off = |at: &str| json!({"at": at, "venues": {"id": DCL, "enabled": false}});
    sync_at(&mut c, &cfg(6, json!({}), json!([r100, r80, off("5"), off("6")])), 0, T0);
    assert_eq!(limit(&c, L_MAX_OPEN_ORDERS), 80);
    assert!(venue(&c, DCL).is_none());
    with_records(|r| r.po.get_or_insert_with(Po::default).follow = false);
    sync_at(&mut c, &cfg(7, json!({}), json!([r100, off("5")])), 0, T0 + 8 * DAY);
    assert_eq!(limit(&c, L_MAX_OPEN_ORDERS), 100, "lifting the 80 returns the 100");
    assert!(venue(&c, DCL).is_none(), "one switch-off still stands");
    sync_at(&mut c, &cfg(8, json!({}), json!([])), 0, T0 + 9 * DAY);
    assert_eq!(limit(&c, L_MAX_OPEN_ORDERS), 256, "lifting both returns pc's value, follow off, day 9");
    assert!(venue(&c, DCL).is_some());
    assert!(c.get_limits().iter().all(|l| !l.restricted));
}

/// R8 / rule 15: a taxed template in the overlay whose suffix is in pc runs with the max view gas.
#[test]
fn taxed_overlay_view_gas_is_max() {
    let mut c = new_account();
    allocated();
    let r = json!([
        {"at": "1", "taxed": {"suffix": "nearpaid.near", "kind": "NearPaid", "view_gas_tgas": 12}},
        {"at": "2", "taxed": {"suffix": "newpad.near", "kind": "Nearly", "view_gas_tgas": 6}},
        {"at": "3", "taxed": {"suffix": "newpad.near", "kind": "Nearly", "view_gas_tgas": 9}},
        {"at": "4", "taxed": {"suffix": "nearpaid.near", "kind": "Nearrr", "view_gas_tgas": 7}},
    ]);
    sync_at(&mut c, &cfg(4, json!({}), r), 0, T0);
    let t = with_facts(&c, |f| eff().taxed(f));
    let g = |s: &str, k: u8| t.iter().find(|x| x.0 == s && x.1 == k).map(|x| x.2);
    assert_eq!(g("nearpaid.near", 1), Some(12), "max of pc's 5 and the overlay's 12");
    assert_eq!(g("newpad.near", 0), Some(9), "two restrictions: the max");
    assert_eq!(g("nearpaid.near", 3), Some(7), "another view kind on the same suffix: both run");
    assert_eq!(t.len(), 6);
}

/// R9: a fee restriction writes the lowered fee into pc; a lift never raises it; after the lift
/// the published fee is a raise with 30 days' notice; no raise can pend while it stands.
#[test]
fn fee_restriction_lift_waits_30_days() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "2", "fee": {"fee_bps": 50}}]);
    sync_at(&mut c, &cfg(2, json!({}), r), 0, T0);
    assert_eq!(c.get_platform_state().fee_bps, 50);
    sync_at(&mut c, &cfg(3, json!({}), json!([])), 0, T0 + H);
    assert_eq!(c.get_platform_state().fee_bps, 50, "the lift doesn't raise it");
    assert!(listed(&synced(), "refused", "fee:fee_bps"), "no deposit: the raise can't be stored");
    sync_at(&mut c, &cfg(3, json!({}), json!([])), DEP, T0 + 2 * H);
    assert_eq!(pending_eta(&c, "fee:fee_bps"), Some(T0 + 2 * H + 30 * DAY));
    sync_at(&mut c, &cfg(3, json!({}), json!([])), DEP, T0 + 2 * H + 29 * DAY);
    assert_eq!(c.get_platform_state().fee_bps, 50);
    sync_at(&mut c, &cfg(3, json!({}), json!([])), DEP, T0 + 2 * H + 30 * DAY);
    assert_eq!(c.get_platform_state().fee_bps, 100);
}

#[test]
fn no_fee_raise_pends_under_restriction() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "2", "fee": {"fee_bps": 50}}]);
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 100}}), r.clone()), DEP, T0);
    sync_at(&mut c, &cfg(3, json!({"fee": {"fee_bps": 90}}), r), DEP, T0 + H);
    assert_eq!(refused(&synced(), "fee:fee_bps").as_deref(), Some("restricted"));
    assert!(c.get_platform_state().pending.is_empty());
    assert_eq!(c.get_platform_state().fee_bps, 50);
}

/// R10, V6: a lift never lifts the user's own switch-off; an owner override wins over a sync,
/// binds only the restriction it answered (M11), is superseded by a newer one, cleared by a lift.
#[test]
fn lift_never_lifts_user_override() {
    let mut c = new_account();
    allocated();
    at5c(me().as_str(), 0, T0);
    c.execute(
        vec![Op::DisableVenue { id: a(PLACH), off: true }],
        "d".into(),
        U64(T0 + 60 * NS_PER_SEC),
        U128(0),
    );
    let off = json!([{"at": "3", "venues": {"id": PLACH, "enabled": false}}]);
    sync_at(&mut c, &cfg(3, json!({}), off), 0, T0);
    sync_at(&mut c, &cfg(4, json!({}), json!([])), 0, T0 + H);
    assert!(venue(&c, PLACH).is_none(), "the device's own switch-off stands");
    assert_eq!(platform::load().po.unwrap().venue(2), OVR_DEVICE_OFF);
}

#[test]
fn override_beats_sync() {
    let mut c = new_account();
    allocated();
    let off = |at: &str| json!([{"at": at, "venues": {"id": DCL, "enabled": false}}]);
    sync_at(&mut c, &cfg(3, json!({}), off("3")), 0, T0);
    assert!(venue(&c, DCL).is_none());
    // the owner's door binds the restriction it answers at the account's own read (ps)
    let allow = |c: &mut TradingAccount, seq: u64| {
        at5c("owner.near", 1, T0);
        c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(u64::MAX)));
        let st = c.get_platform_state();
        assert_eq!(st.overrides[0].bound_seq, Some(U64(seq)));
    };
    allow(&mut c, 3);
    sync_at(&mut c, &cfg(4, json!({}), off("3")), 0, T0 + 1);
    assert!(venue(&c, DCL).is_some(), "the owner's override wins for this account");
    // supersede: a fresh restricted_at_seq on the same item (no lift gap)
    sync_at(&mut c, &cfg(5, json!({}), off("5")), 0, T0 + 2);
    assert!(listed(&synced(), "superseded", "venue:1"));
    assert!(venue(&c, DCL).is_none());
    allow(&mut c, 5);
    sync_at(&mut c, &cfg(6, json!({}), json!([])), 0, T0 + 3);
    assert!(listed(&synced(), "cleared", "venue:1"), "a lift clears the override");
    assert_eq!(platform::load().po.unwrap().venue(1), OVR_PLATFORM);
    assert!(venue(&c, DCL).is_some());
}

/// R12: on an allocated account a restriction writes in place with no deposit (stranger sync).
#[test]
fn restriction_without_deposit_writes_in_place() {
    let mut c = new_account();
    allocated();
    let before = platform::load();
    let r = json!([{"at": "1", "venues": {"id": RHEA, "relayer": false, "leg2_min_gas_tgas": 10}},
                   {"at": "1", "limits": {"name": "order_fires_per_day", "value": "1500"}},
                   {"at": "1", "relayer": {"key": key(1), "idx": 40, "refused": true}}]);
    let raw = cfg(1, json!({"relayer": {"keys": [{"idx": 40, "key": key(1)}]}}), r);
    sync_at(&mut c, &raw, 0, T0);
    let d = synced();
    assert_eq!(d["mode"], "narrow_only");
    assert_eq!(refused(&d, &format!("relayer:{}", key(1))).as_deref(), Some("deposit"));
    let after = platform::load();
    assert_eq!(growth(&before, &after), 0);
    let v = venue(&c, RHEA).unwrap();
    assert!(!v.relayer && v.leg2_min_gas_tgas == 10);
    assert_eq!(limit(&c, L_ORDER_FIRES_PER_DAY), 1_500);
    assert!(after.px.unwrap().key_refused(40), "a key the account doesn't hold yet is still recorded");
}

/// R13: with no allocation the overlay can't be written in place: refused until it exists.
#[test]
fn no_allocation_refuses_restriction() {
    let mut c = new_account();
    let r = json!([{"at": "1", "venues": {"id": RHEA, "enabled": false}}]);
    // with no deposit nothing can be written at all (not even `ps`)
    sync_at(&mut c, &cfg(1, json!({}), r.clone()), 0, T0);
    assert_eq!(sync_refused().as_deref(), Some("deposit"));
    assert_eq!(platform::load().ps, None);
    sync_at(&mut c, &cfg(1, json!({}), r), DEP, T0 + 1);
    assert_eq!(refused(&synced(), &format!("restrict:venues:{RHEA}@1")).as_deref(), Some("no_allocation"));
    assert!(platform::load().px.is_none());
    assert!(venue(&c, RHEA).is_some());
}

/// R18: an overlay set past a capacity fails closed, each item falling back to its coarser bit.
#[test]
fn overlay_overflow_fails_closed() {
    let mut c = new_account();
    allocated();
    let pools: Vec<String> = (0..5).map(|i| format!("pool{i}.near")).collect();
    let venues: Vec<Value> = pools.iter().enumerate().map(|(i, p)| overlay_venue(p, i as u8)).collect();
    let mut r: Vec<Value> = vec![];
    for id in [RHEA, DCL, PLACH].iter().map(|s| s.to_string()).chain(pools.clone()) {
        // 2 patches per venue: 16 in all, the overlay's capacity
        r.push(json!({"at": "1", "venues": {"id": id, "leg2_min_gas_tgas": 10,
                                            "storage_top_up_op": (NEAR / 40).to_string()}}));
    }
    r.push(json!({"at": "2", "venues": {"id": RHEA, "max_gas_tgas": 220}}));
    let progs: Vec<String> = (0..9).map(|i| format!("p{i}.near/xyk")).collect();
    r.push(json!({"at": "2", "venues": {"id": PLACH, "programs_removed": progs}}));
    for i in 0..5 {
        r.push(json!({"at": "2", "taxed": {"suffix": format!("t{i}.near"), "kind": "Nearly", "view_gas_tgas": 5}}));
        r.push(json!({"at": "2", "fee": {"key": key(i), "removed": true}}));
    }
    r.push(json!({"at": "2", "cosign": {"key": {"idx": 70, "key": key(9)}, "removed": true}}));
    sync_at(&mut c, &cfg(9, json!({"venues": venues}), json!(r)), DEP, T0);
    let px = platform::load().px.unwrap();
    assert_eq!(px.patches.iter().filter(|p| p.venue != NO_PATCH).count(), N_PATCHES);
    assert!(px.venue_off(0, VF_ENABLED), "a venue patch that doesn't fit: that venue off");
    assert!(px.venue_off(2, VF_ENABLED), "a 9th program: its Plach venue off");
    assert!(px.feature_off(F_RELAYER_BUYS), "a 5th taxed template: RELAYER_BUYS off");
    assert!(px.feature_off(F_FEE_RECORDS), "a 5th fee key: FEE_RECORDS off");
    assert_eq!(px.cosign_k_min, u8::MAX, "a watcher slot past 64: relayer fires fail closed");
    assert!(venue(&c, RHEA).is_none() && venue(&c, PLACH).is_none() && venue(&c, DCL).is_some());
    let st = c.get_platform_state();
    assert!(!st.features_on.contains(&"RELAYER_BUYS".to_string()));
}

// ======================= follow, consents, veto =======================

/// F2 under T2: follow turned on (`owner_set_follow(true)`): the available items apply at the next sync.
#[test]
fn follow_on_pends_available_items() {
    let mut c = new_account();
    at5c("owner.near", 1, T0);
    c.owner_set_follow(false);
    let raw = |s| cfg(s, json!({"limits": {"sweep_batch": "64"}}), json!([]));
    sync_at(&mut c, &raw(1), DEP, T0);
    assert!(c.get_platform_state().pending.is_empty(), "follow off: available only");
    sync_at(&mut c, &raw(1), DEP, T0 + 100 * H);
    assert_eq!(limit(&c, L_SWEEP_BATCH), 32);
    at5c("owner.near", 1, T0 + 101 * H);
    c.owner_set_follow(true);
    assert!(c.get_platform_state().follow && c.get_platform_state().pending.is_empty());
    assert_eq!(limit(&c, L_SWEEP_BATCH), 32, "nothing applies outside a sync");
    sync_at(&mut c, &raw(1), DEP, T0 + 101 * H);
    assert_eq!(limit(&c, L_SWEEP_BATCH), 64);
    assert!(c.get_platform_state().pending.is_empty());
}

/// F3, F1: follow off (the device's `SetFollow{on:false}`) moves a pending item (a fee raise, the only one that
/// still pends) to available at once, and later widenings stay available only (nothing applies); restrictions still
/// apply.
#[test]
fn follow_off_parks_pending() {
    let mut c = new_account();
    allocated();
    sync_at(&mut c, &cfg(1, json!({"fee": {"fee_bps": 50}}), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + 1);
    assert!(pending_eta(&c, "fee:fee_bps").is_some());
    at5c(me().as_str(), 0, T0 + 2);
    c.execute(vec![Op::SetFollow { on: false }], "f".into(), U64(T0 + 60 * NS_PER_SEC), U128(0));
    assert!(c.get_platform_state().pending.is_empty(), "moved to available at once");
    let rr = json!([{"at": "3", "limits": {"name": "max_open_orders", "value": "64"}}]);
    let raw = cfg(3, json!({"limits": {"sweep_batch": "64"}, "fee": {"fee_bps": 80}}), rr);
    sync_at(&mut c, &raw, DEP, T0 + 80 * H);
    assert!(c.get_platform_state().pending.is_empty());
    assert_eq!((limit(&c, L_SWEEP_BATCH), c.get_platform_state().fee_bps), (32, 50));
    assert_eq!(limit(&c, L_MAX_OPEN_ORDERS), 64, "a restriction applies whatever the follow setting");
}

/// F5: a consent applies its section (fixed slots only), never touches px, and is removed when
/// applied; a consent whose hash is no longer published is dropped (`config_consent_dropped`).
#[test]
fn accept_never_touches_px() {
    let mut c = new_account();
    allocated();
    // (5d: the slot's compiled bounds are slippage 100, loss 150 (Q20): 80 and 40 are lower)
    let oc = json!({"keys": [{"idx": 0, "key": MANAGER}, {"idx": 1, "key": key(7)}],
                    "max_slippage_bps": 80, "max_loss_bps": 40});
    let off = json!([{"at": "1", "venues": {"id": RHEA, "enabled": false}}]);
    sync_at(&mut c, &cfg(1, json!({"oneclick": oc}), off.clone()), 0, T0);
    let px = platform::load().px;
    let st = c.get_platform_state();
    assert_eq!(st.oneclick.keys, vec![MANAGER.to_string()], "never applies by follow");
    assert_eq!(st.oneclick.max_slippage_bps, 80, "a lower bound narrows at once");
    assert_eq!(st.oneclick.max_loss_bps, 40, "a lower bound narrows at once");
    platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: section_hash(&oc),
        explicit: true,
        clear_oneclick: false,
    });
    sync_at(&mut c, &cfg(2, json!({"oneclick": oc}), off), 0, T0 + 1);
    assert!(listed(&synced(), "consents_applied", "oneclick"));
    assert_eq!(c.get_platform_state().oneclick.keys, vec![MANAGER.to_string(), key(7)]);
    assert_eq!(platform::load().px, px, "px untouched");
}

#[test]
fn consent_removed_when_applied_or_dropped() {
    let mut c = new_account();
    allocated();
    let home = json!({"chains": ["eth", "base", "sonic"]});
    platform::store_consent(Consent {
        section: PG_HOME,
        hash: section_hash(&home),
        explicit: false,
        clear_oneclick: false,
    });
    platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: [1; 32],
        explicit: false,
        clear_oneclick: false,
    });
    sync_at(&mut c, &cfg(1, json!({"home": home}), json!([])), 0, T0);
    let d = synced();
    assert!(listed(&d, "consents_applied", "home") && listed(&d, "consents_dropped", "oneclick"));
    assert_eq!(events("config_consent_dropped")[0]["sections"], json!(["oneclick"]));
    assert_eq!(c.get_platform_state().home, vec!["eth", "base", "sonic"]);
    assert!(platform::load().oa.items.is_empty());
    // the consent was consumed: a later restriction and lift never re-apply the chain (F5b)
    let r = json!([{"at": "2", "home": {"chain": "sonic", "removed": true}}]);
    sync_at(&mut c, &cfg(2, json!({"home": home}), r), 0, T0 + 1);
    sync_at(&mut c, &cfg(3, json!({"home": home}), json!([])), 0, T0 + 2);
    assert_eq!(c.get_platform_state().home, vec!["eth", "base"]);
}

/// `oa` keyed by section: an explicit accept replaces; a carried one never replaces an explicit.
#[test]
fn consent_keyed_by_section() {
    let mut oa = Oa::default();
    let c =
        |h: u8, explicit| Consent { section: PG_ONECLICK, hash: [h; 32], explicit, clear_oneclick: false };
    assert!(oa.store(c(1, false)) && oa.store(c(2, false)));
    assert!(oa.store(c(3, true)));
    assert!(!oa.store(c(4, false)), "a carried consent never replaces an explicit one");
    assert!(oa.store(c(5, true)));
    assert_eq!(oa.items, vec![c(5, true)]);
}

/// R7 + F5c: a restricted 1Click key is tombstoned for good: a lift never re-arms it, no accept
/// re-adds it, and the 256-bit set never evicts.
#[test]
fn tombstone_set_no_eviction() {
    let mut c = new_account();
    allocated();
    for half in 0..2u16 {
        let r: Vec<Value> = (half * 128..half * 128 + 128)
            .map(
                |i| json!({"at": "1", "oneclick": {"key": {"idx": i, "key": key(i as u8)}, "removed": true}}),
            )
            .collect();
        sync_at(&mut c, &cfg(1 + half as u64, json!({}), json!(r)), 0, T0 + half as u64);
        assert!(sync_refused().is_none(), "{:?}", get_logs());
    }
    let pc = platform::load().pc.unwrap();
    assert!((0..=255u8).all(|i| pc.oneclick.tombstoned(i)));
    assert_eq!(c.get_platform_state().oneclick_tombstones, 256);
    // nothing is ever cleared: a lift and an accept of tombstoned keys add nothing
    let oc = json!({"keys": [{"idx": 7, "key": key(7)}, {"idx": 0, "key": MANAGER}],
                    "max_slippage_bps": 150, "max_loss_bps": 50});
    platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: section_hash(&oc),
        explicit: true,
        clear_oneclick: false,
    });
    sync_at(&mut c, &cfg(3, json!({"oneclick": oc}), json!([])), 0, T0 + 2);
    assert!(listed(&synced(), "consents_applied", "oneclick"));
    assert!(c.get_platform_state().oneclick.keys.is_empty(), "fails closed until the owner sets one");
}

#[test]
fn lift_never_rearms_oneclick_key() {
    let mut c = new_account();
    allocated();
    let oc = json!({"keys": [{"idx": 0, "key": MANAGER}, {"idx": 1, "key": key(2)}],
                    "max_slippage_bps": 150, "max_loss_bps": 50});
    let r = json!([{"at": "4", "oneclick": {"key": {"idx": 0, "key": MANAGER}, "removed": true}}]);
    sync_at(&mut c, &cfg(4, json!({"oneclick": oc}), r), 0, T0);
    assert!(c.get_platform_state().oneclick.keys.is_empty());
    sync_at(&mut c, &cfg(5, json!({"oneclick": oc}), json!([])), 0, T0 + 1);
    assert!(c.get_platform_state().oneclick.keys.is_empty(), "the lift re-arms nothing");
    // an accept of the section adding the replacement still costs no extra signature
    platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: section_hash(&oc),
        explicit: false,
        clear_oneclick: false,
    });
    sync_at(&mut c, &cfg(6, json!({"oneclick": oc}), json!([])), 0, T0 + 2);
    assert_eq!(c.get_platform_state().oneclick.keys, vec![key(2)], "minus the tombstoned key");
}

/// R19 / F5d, unit side: a 1Click restriction edits the owner's own `1c` once, and only a newer
/// restriction edits it again (the owner's own re-set survives); the clear keeps stricter bounds.
#[test]
fn oneclick_restriction_edits_own_config_once() {
    let mut c = new_account();
    allocated();
    let mut own = crate::intents::default_oneclick();
    own.keys = vec![MANAGER.to_string(), key(3)];
    own.max_slippage_bps = 90;
    crate::intents::save_oneclick(&own);
    let r = |at: &str| {
        json!([{"at": at, "oneclick": {"key": {"idx": 0, "key": MANAGER}, "removed": true}},
                             {"at": at, "oneclick": {"max_loss_bps": 35}}])
    };
    sync_at(&mut c, &cfg(5, json!({}), r("5")), 0, T0);
    let got = crate::intents::oneclick().unwrap();
    assert_eq!((got.keys.clone(), got.max_loss_bps), (vec![key(3)], 35));
    assert_eq!(platform::load().pc.unwrap().oneclick.own_seq, 5);
    // the owner re-sets the key at their own risk; the same restriction never strips it again
    crate::intents::save_oneclick(&own);
    sync_at(&mut c, &cfg(6, json!({}), r("5")), 0, T0 + 1);
    assert_eq!(crate::intents::oneclick().unwrap().keys, own.keys);
    // a newer restriction of the key does
    sync_at(&mut c, &cfg(7, json!({}), r("7")), 0, T0 + 2);
    assert_eq!(crate::intents::oneclick().unwrap().keys, vec![key(3)]);
    // a carried consent with clear_oneclick drops 1c and keeps the stricter bounds of the two
    let oc = json!({"keys": [{"idx": 4, "key": key(4)}], "max_slippage_bps": 150, "max_loss_bps": 50});
    platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: section_hash(&oc),
        explicit: false,
        clear_oneclick: true,
    });
    sync_at(&mut c, &cfg(8, json!({"oneclick": oc}), json!([])), 0, T0 + 3);
    assert!(crate::intents::oneclick().is_none());
    let st = c.get_platform_state().oneclick;
    assert_eq!((st.keys, st.max_slippage_bps, st.max_loss_bps), (vec![key(4)], 90, 35));
}

/// F12 under T2: a vetoed identity never applies, even re-published with a trivial change (F11); once the owner lifts
/// it (`owner_lift_veto`), it applies at the next sync. The owner vetoes ahead of publication; `all` lifts every veto.
#[test]
fn owner_lifts_veto_fresh_72h() {
    let mut c = new_account();
    let raw = |s: u64, v: &str| cfg(s, json!({"limits": {"sweep_batch": v}}), json!([]));
    as_owner(T0);
    c.owner_veto_config(Some(vec!["limits:sweep_batch".into()]), None);
    assert_eq!(events("config_vetoed")[0]["by"], "owner");
    sync_at(&mut c, &raw(1, "64"), DEP, T0 + 1);
    sync_at(&mut c, &raw(2, "63"), DEP, T0 + 100 * H);
    assert!(c.get_platform_state().pending.is_empty());
    assert_eq!(limit(&c, L_SWEEP_BATCH), 32, "vetoed: never applies");
    assert_eq!(c.get_platform_state().vetoes, vec!["limits:sweep_batch".to_string()]);
    as_owner(T0 + 101 * H);
    c.owner_lift_veto(Some(vec!["limits:sweep_batch".into()]), None);
    assert!(c.get_platform_state().vetoes.is_empty());
    assert_eq!(events("config_veto_lifted")[0]["items"], json!(["limits:sweep_batch"]));
    sync_at(&mut c, &raw(3, "63"), DEP, T0 + 101 * H);
    assert_eq!(limit(&c, L_SWEEP_BATCH), 63, "lifted: applies at the next sync");
    as_owner(T0 + 102 * H);
    c.owner_veto_config(Some(vec!["limits:max_open_orders".into()]), None);
    as_owner(T0 + 103 * H);
    c.owner_lift_veto(None, Some(true));
    assert!(c.get_platform_state().vetoes.is_empty());
}

// ======================= venues =======================

/// V1: the effective table = base with patches + overlay entries - disabled entries.
#[test]
fn effective_table_composition() {
    let mut c = new_account();
    allocated();
    let s = json!({"venues": [overlay_venue("pool.near", 0), {"id": RHEA, "leg2_min_gas_tgas": 20},
                              {"id": "aidols.near", "idx": 1, "family": {"AidolsCurve": "Near"},
                               "quote": "jambo.near", "orderable": false}]});
    let r = json!([{"at": "1", "venues": {"id": DCL, "enabled": false}}]);
    sync_at(&mut c, &cfg(1, s.clone(), r.clone()), DEP, T0);
    let ids = |c: &TradingAccount| c.get_venues().iter().map(|v| v.id.to_string()).collect::<Vec<_>>();
    // T2: the overlay entries apply at once; DCL disabled
    assert_eq!(ids(&c), vec![RHEA, PLACH, "aidols.near", "pool.near"]);
    assert_eq!(venue(&c, RHEA).unwrap().leg2_min_gas_tgas, 20);
    sync_at(&mut c, &cfg(1, s, r), DEP, T0 + 1);
    assert_eq!(ids(&c), vec![RHEA, PLACH, "aidols.near", "pool.near"]);
    let v = c.get_venues();
    let aidols = v.iter().find(|v| v.id.as_str() == "aidols.near").unwrap();
    assert_eq!(
        (aidols.index, aidols.spec.quote.clone(), aidols.spec.orderable),
        (33, Some(a("jambo.near")), false)
    );
    assert_eq!(v.iter().find(|v| v.id.as_str() == "pool.near").unwrap().index, 32);
    // - disabled: a device's switch-off; + an owner's allow of the platform-off DCL
    at5c(me().as_str(), 0, T0 + 73 * H);
    c.execute(
        vec![Op::DisableVenue { id: a("pool.near"), off: true }],
        "d".into(),
        U64(T0 + 74 * H),
        U128(0),
    );
    at5c("owner.near", 1, T0 + 73 * H);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(u64::MAX)));
    assert_eq!(ids(&c), vec![RHEA, DCL, PLACH, "aidols.near"]);
}

/// V3: an overlay entry removed is tombstoned; its index is never reused.
#[test]
fn overlay_tombstone_keeps_indices() {
    let mut c = new_account();
    let s = |v: Vec<Value>| json!({"venues": v});
    sync_at(&mut c, &cfg(1, s(vec![overlay_venue("pool.near", 0)]), json!([])), DEP, T0);
    assert!(venue(&c, "pool.near").is_some(), "T2: at once");
    with_records(|r| r.po.get_or_insert_with(Po::default).set_venue(BASE_SLOTS, OVR_OWNER_ON));
    sync_at(&mut c, &cfg(2, s(vec![]), json!([])), 0, T0 + 73 * H);
    assert!(listed(&synced(), "applied", "venues:pool.near"), "removal is narrowing: at once");
    assert!(venue(&c, "pool.near").is_none());
    let r = platform::load();
    assert!(r.pc.unwrap().venue_tombstoned(0));
    assert_eq!(r.po.unwrap().venue(BASE_SLOTS), OVR_PLATFORM, "its overrides go with it");
    sync_at(
        &mut c,
        &cfg(3, s(vec![overlay_venue("other.near", 0), overlay_venue("pool.near", 0)]), json!([])),
        DEP,
        T0 + 74 * H,
    );
    let d = synced();
    assert_eq!(refused(&d, "venues:other.near").as_deref(), Some("index_reused"));
    assert_eq!(refused(&d, "venues:pool.near").as_deref(), Some("duplicate_index"));
    sync_at(&mut c, &cfg(4, s(vec![overlay_venue("other.near", 1)]), json!([])), DEP, T0 + 75 * H);
    assert!(venue(&c, "other.near").is_some(), "a new index is fine");
}

// ======================= limits, features, taxed =======================

/// L4, L4b (C3): the fire budget is an emergency lever, off (u32::MAX) by default; turning it on
/// is a lowering (instant through the restrict channel, >= 1,500); raising back off widens.
#[test]
fn fire_budget_off_by_default() {
    let c = new_account();
    assert_eq!(limit(&c, L_ORDER_FIRES_PER_DAY), u32::MAX as u128);
    assert_eq!(limit(&c, L_MAX_UNPROVEN_REOPENS), 5);
}

#[test]
fn fire_budget_lever_narrowing() {
    let mut c = new_account();
    allocated();
    let r = |v: &str| json!([{"at": "1", "limits": {"name": "order_fires_per_day", "value": v}}]);
    sync_at(&mut c, &cfg(1, json!({}), r("1499")), 0, T0);
    assert_eq!(refused(&synced(), "restrict:limits@1").as_deref(), Some("under_floor"));
    sync_at(&mut c, &cfg(2, json!({}), r("1500")), 0, T0 + 1);
    assert_eq!(limit(&c, L_ORDER_FIRES_PER_DAY), 1_500);
}

#[test]
fn lever_off_is_max_and_lowering_narrows() {
    let k = ItemKey::new(S_LIMITS, L_MAX_UNPROVEN_REOPENS as u8, "");
    assert_eq!(direction(&k, &Val::Num(OFF), &Val::Num(3)), Dir::Narrow);
    assert_eq!(direction(&k, &Val::Num(3), &Val::Num(OFF)), Dir::Widen);
    assert_eq!(check_limit(L_MAX_UNPROVEN_REOPENS, OFF), Ok(()));
    assert_eq!(check_limit(L_MAX_UNPROVEN_REOPENS, OFF + 1), Err("over_ceiling"));
    assert_eq!(check_limit(L_MAX_UNPROVEN_REOPENS, 2), Err("under_floor"));
    let mut px = Px::empty(0);
    for v in [7, 4, 9] {
        px.limits[L_MAX_UNPROVEN_REOPENS] = px.limits[L_MAX_UNPROVEN_REOPENS].min(v);
    }
    assert_eq!(px.limits[L_MAX_UNPROVEN_REOPENS], 4, "composed by min: the lowest active value");
}

/// L5, L6, L7, L8: a taxed template added narrows (now); removed or its view gas changed widens (now too, T2); view
/// gas > 20 refused; an unknown view kind refused alone.
#[test]
fn taxed_added_is_narrowing() {
    let mut c = new_account();
    let mut list: Vec<Value> = crate::venues::tax::TAXED_FACTORIES
        .iter()
        .map(|(s, k)| json!({"suffix": s, "kind": tax_kind_name(tax_kind_code(*k)), "view_gas_tgas": 5}))
        .collect();
    list.push(json!({"suffix": "newpad.near", "kind": "Nucleus", "view_gas_tgas": 8}));
    sync_at(&mut c, &cfg(1, json!({"taxed": list}), json!([])), DEP, T0);
    assert!(listed(&synced(), "applied", "taxed:newpad.near:Nucleus"));
    assert!(with_facts(&c, |f| eff().taxed(f)).contains(&("newpad.near".into(), 2, 8)));
}

#[test]
fn taxed_removed_waits() {
    let mut c = new_account();
    let list = json!([{"suffix": "nearlytrade.near", "kind": "Nearly", "view_gas_tgas": 5}]);
    sync_at(&mut c, &cfg(1, json!({"taxed": list}), json!([])), DEP, T0);
    let d = synced();
    for t in
        ["taxed:nearpaid.near:NearPaid", "taxed:nucleusbroker.near:Nucleus", "taxed:nearrr-fun.near:Nearrr"]
    {
        assert!(listed(&d, "applied", t), "{t}: a removal widens, at once (T2)");
    }
    assert_eq!(with_facts(&c, |f| eff().taxed(f)).len(), 1);
}

#[test]
fn taxed_view_gas_ceiling() {
    let mut c = new_account();
    let list = json!([{"suffix": "nearlytrade.near", "kind": "Nearly", "view_gas_tgas": 21}]);
    sync_at(&mut c, &cfg(1, json!({"taxed": list}), json!([])), DEP, T0);
    assert_eq!(refused(&synced(), "taxed:nearlytrade.near:Nearly").as_deref(), Some("over_ceiling"));
    assert!(!c.get_platform_state().pending.iter().any(|p| p.item == "taxed:nearlytrade.near:Nearly"));
}

#[test]
fn taxed_unknown_view_kind() {
    let mut c = new_account();
    let list = json!([{"suffix": "x.near", "kind": "Bogus", "view_gas_tgas": 5},
                      {"suffix": "y.near", "kind": "Nearly", "view_gas_tgas": 5}]);
    sync_at(&mut c, &cfg(1, json!({"taxed": list}), json!([])), DEP, T0);
    let d = synced();
    assert_eq!(refused(&d, "taxed:#0").as_deref(), Some("invalid"));
    assert!(listed(&d, "applied", "taxed:y.near:Nearly"));
}

// ======================= fee and fee records =======================

/// P2, P3, P4: a fee raise waits 30 days (never with follow off, never above the creation fee); a
/// recipient change waits 72 h.
#[test]
fn fee_raise_waits_30_days() {
    let mut c = new_account();
    sync_at(&mut c, &cfg(1, json!({"fee": {"fee_bps": 50}}), json!([])), DEP, T0);
    assert_eq!(c.get_platform_state().fee_bps, 50, "lowered: at once");
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + H);
    assert_eq!(pending_eta(&c, "fee:fee_bps"), Some(T0 + H + 30 * DAY));
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + H + 72 * H);
    assert_eq!(c.get_platform_state().fee_bps, 50);
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + H + 30 * DAY);
    assert_eq!(c.get_platform_state().fee_bps, 80);
    // follow off: a raise never applies
    with_records(|r| r.po.get_or_insert_with(Po::default).follow = false);
    sync_at(&mut c, &cfg(3, json!({"fee": {"fee_bps": 100}}), json!([])), DEP, T0 + 40 * DAY);
    sync_at(&mut c, &cfg(3, json!({"fee": {"fee_bps": 100}}), json!([])), DEP, T0 + 80 * DAY);
    assert_eq!(c.get_platform_state().fee_bps, 80);
}

#[test]
fn fee_never_above_creation() {
    let mut c = new_account();
    sync_at(&mut c, &cfg(1, json!({"fee": {"fee_bps": 101}}), json!([])), DEP, T0);
    assert_eq!(refused(&synced(), "fee:fee_bps").as_deref(), Some("over_ceiling"));
    assert!(c.get_platform_state().pending.is_empty());
}

/// F-01 as built (5e review M3): the platform config never names who is paid. A published
/// `recipient` is refused alone (`unsupported`), never pending or applied; every fee goes to
/// STATE's recipient (v170_frozen_fix::m3_the_published_fee_recipient_is_refused pays one).
#[test]
fn recipient_refused_unsupported() {
    let mut c = new_account();
    let rec = ItemKey::new(S_FEE, FEE_RECIPIENT, "");
    for at in [T0, T0 + 72 * H] {
        sync_at(&mut c, &cfg(1, json!({"fee": {"recipient": "vault.near"}}), json!([])), DEP, at);
        assert_eq!(refused(&synced(), "fee:recipient").as_deref(), Some("unsupported"));
        assert_eq!(pending_eta(&c, "fee:recipient"), None);
        assert_eq!(with_facts(&c, |f| eff().applied(&rec, f)), Val::Text("fees.near".into()));
    }
}

fn rec(fee: u16, until: u64, seq: u64) -> FeeRecord {
    FeeRecord { account: me(), fee_bps: fee, until_ns: U64(until), fee_seq: U64(seq) }
}

/// P6: the signed bytes bind the tag, the account and the factory; another account is refused;
/// a same-account replay is refused by the key's monotonic fee_seq.
#[test]
fn fee_record_domain_bound() {
    let r = rec(50, T0 + DAY, 1);
    let b = fee_record_bytes(&r, &a("tt.near"));
    assert_ne!(b, fee_record_bytes(&r, &a("tt.testnet")), "another network");
    assert_ne!(b, fee_record_bytes(&FeeRecord { account: a("other.tt.near"), ..r.clone() }, &a("tt.near")));
    assert!(b.windows(FEE_RECORD_TAG.len()).any(|w| w == FEE_RECORD_TAG.as_bytes()));
    let mut f = FeeRecords::default();
    let k = [1u8; 32];
    let other = FeeRecord { account: a("other.tt.near"), ..r.clone() };
    assert_eq!(f.insert(&other, &me(), k, &[k], 100, T0), Err("E_FEE_RECORD_ACCOUNT"));
    assert_eq!(f.insert(&r, &me(), k, &[k], 100, T0), Ok(()));
    assert_eq!(f.insert(&r, &me(), k, &[k], 100, T0), Err("E_FEE_SEQ"));
}

/// P7: a record never raises (fee >= base refused).
#[test]
fn fee_record_never_raises() {
    let mut f = FeeRecords::default();
    let k = [1u8; 32];
    assert_eq!(f.insert(&rec(100, T0 + DAY, 1), &me(), k, &[k], 100, T0), Err("E_FEE_RECORD_RAISE"));
    assert_eq!(f.insert(&rec(40, T0 + 181 * DAY, 1), &me(), k, &[k], 100, T0), Err("E_FEE_RECORD_UNTIL"));
    assert_eq!(f.insert(&rec(40, T0, 1), &me(), k, &[k], 100, T0), Err("E_FEE_RECORD_UNTIL"));
    assert_eq!(f.effective(100, T0), 100);
}

/// P8: a removed fee key's live record stays valid until expiry; new records from it are refused.
#[test]
fn fee_key_removed_live_record() {
    let mut f = FeeRecords::default();
    let k = [1u8; 32];
    f.insert(&rec(40, T0 + DAY, 1), &me(), k, &[k], 100, T0).unwrap();
    assert_eq!(f.insert(&rec(30, T0 + DAY, 2), &me(), k, &[], 100, T0), Err("E_FEE_KEY"));
    assert_eq!(f.effective(100, T0 + DAY - 1), 40);
    assert_eq!(f.effective(100, T0 + DAY), 100, "expired");
}

/// P9 (m19, M14): FEE_RECORDS off gates new submissions only; applied records run to expiry. The
/// replay guard is the key's fee_seq, never the owner-auth nonce store.
#[test]
fn fee_records_bit_off_keeps_applied() {
    let c = new_account();
    allocated();
    with_records(|r| {
        let po = r.po.get_or_insert_with(Po::default);
        po.fee.insert(&rec(40, T0 + DAY, 1), &me(), [1; 32], &[[1; 32]], 100, T0).unwrap();
        r.px.as_mut().unwrap().features_off |= 1 << F_FEE_RECORDS;
    });
    ctx(me().as_str(), 0, 10 * NEAR, T0 + H);
    let st = c.get_platform_state();
    assert!(!st.features_on.contains(&"FEE_RECORDS".to_string()));
    assert_eq!(st.fee_bps, 40, "the applied record still lowers the fee");
}

#[test]
fn fee_seq_replay_and_no_nonce_store_use() {
    new_account();
    let mut f = FeeRecords::default();
    let k = [1u8; 32];
    f.insert(&rec(40, T0 + DAY, 5), &me(), k, &[k], 100, T0).unwrap();
    assert_eq!(f.insert(&rec(30, T0 + DAY, 5), &me(), k, &[k], 100, T0), Err("E_FEE_SEQ"));
    assert_eq!(f.insert(&rec(30, T0 + DAY, 4), &me(), k, &[k], 100, T0), Err("E_FEE_SEQ"));
    f.insert(&rec(30, T0 + DAY, 6), &me(), k, &[k], 100, T0).unwrap();
    // a leaked key that jumps to u64::MAX blocks only itself
    let k2 = [2u8; 32];
    f.insert(&rec(35, T0 + DAY, u64::MAX), &me(), k2, &[k, k2], 100, T0).unwrap();
    assert_eq!(f.insert(&rec(20, T0 + DAY, 7), &me(), k, &[k, k2], 100, T0), Ok(()));
    assert!(!env::storage_has_key(crate::owner::K_OWNER_NONCES));
}

/// P11 (m9): with 4 live, a new record replaces one only if it dominates it (fee <=, until >=).
#[test]
fn fee_record_dominance_only() {
    let mut f = FeeRecords::default();
    let k = [1u8; 32];
    for (i, (fee, until)) in [(50, 10), (60, 20), (70, 30), (80, 40)].iter().enumerate() {
        f.insert(&rec(*fee, T0 + until * DAY, i as u64 + 1), &me(), k, &[k], 100, T0).unwrap();
    }
    // shorter than every live one: dominates none
    assert_eq!(f.insert(&rec(10, T0 + 5 * DAY, 9), &me(), k, &[k], 100, T0), Err("E_FEE_RECORDS_FULL"));
    // dominates (70, 30) and (60, 20), and replaces the least valuable of them
    f.insert(&rec(60, T0 + 35 * DAY, 10), &me(), k, &[k], 100, T0).unwrap();
    let mut live = f.live.clone();
    live.sort();
    assert_eq!(
        live,
        vec![(50, T0 + 10 * DAY), (60, T0 + 20 * DAY), (60, T0 + 35 * DAY), (80, T0 + 40 * DAY)]
    );
    assert_eq!(f.effective(100, T0), 50);
    assert_eq!(f.effective(100, T0 + 15 * DAY), 60, "no record ends an earlier, lower one early");
}

// ======================= storage and deposits =======================

/// T3 (C1): a short deposit applies the narrowing items only and stores no pending item.
#[test]
fn short_deposit_applies_narrowing_only() {
    let mut c = new_account();
    allocated();
    let raw = cfg(1, json!({"limits": {"max_open_orders": "100", "sweep_batch": "64"}}), json!([]));
    let old = platform::load();
    let facts = Facts { base: &c.dex_allowlist, creation_fee: 100, creation_recipient: &a("fees.near") };
    let p = parse::parse(&raw, Some(ALL_PAGES), &facts).unwrap();
    let cx = Ctx { now: T0, facts, rl: Default::default(), relayer_keys: vec![], custom_intents_busy: false };
    let g_full = growth(&old, &machine::run(&cx, &old, &p, Mode::Full).0);
    let g_narrow = growth(&old, &machine::run(&cx, &old, &p, Mode::NarrowOnly("deposit")).0);
    assert!(0 < g_narrow && g_narrow < g_full, "{g_narrow} {g_full}");
    let cost = env::storage_byte_cost().as_yoctonear();
    sync_at(&mut c, &raw, g_narrow as u128 * cost, T0);
    let d = synced();
    assert_eq!(d["mode"], "narrow_only");
    assert!(listed(&d, "applied", "limits:max_open_orders"));
    assert_eq!(refused(&d, "limits:sweep_batch").as_deref(), Some("deposit"));
    assert!(c.get_platform_state().pending.is_empty());
    assert!(get_created_receipts().is_empty(), "the excess is never refunded; nothing moves");
}

/// T7: a dropped item frees its storage; the NEAR stays with the account.
#[test]
fn dropped_item_frees_storage() {
    let mut c = new_account();
    fee_lowered(&mut c);
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 80}}), json!([])), DEP, T0 + 1);
    let with = platform::load();
    assert!(env::storage_has_key(K_PQ));
    sync_at(&mut c, &cfg(3, json!({"fee": {"fee_bps": 50}}), json!([])), 0, T0 + H);
    assert!(!env::storage_has_key(K_PQ));
    assert!(growth(&with, &platform::load()) < 0);
    assert!(get_created_receipts().is_empty());
}

/// T6 under T2, WP5b (Q-G, CTO 24 Nov 03:39Z): `pc` stays its fixed size whatever is listed (each venue row is its
/// own record), so no widening is refused `size` for `pc`'s room any more (C70-32's lock-in): 72 fat Plach entries,
/// past the old 32 KiB, all apply and nothing pends. C70-77: no item count bound; a page's 28 idx and P bound it.
#[test]
fn config_storage_bound() {
    let mut c = new_account();
    let venues = fat_venues(72);
    for k in 0..4 {
        let t = page_text(&json!({"venues": venues}), &format!("venues:{k}"), 0).unwrap();
        assert!(t.len() <= parse::MAX_PAGE_BYTES, "venues:{k} {}", t.len());
    }
    let raw = cfg(1, json!({"venues": venues}), json!([]));
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert_eq!(d["mode"], "full");
    let applied = d["applied"].as_array().unwrap().len();
    assert!(applied == 72 && d["refused"].as_array().unwrap().is_empty(), "{d}");
    assert!(c.get_platform_state().pending.is_empty(), "nothing pends");
    let fixed = env::storage_read(K_PC).unwrap().len();
    assert!(fixed < 1_024, "pc is its fixed part: {fixed} B");
    // a later sync of the same read changes nothing
    sync_at(&mut c, &raw, DEP, T0 + 1);
    let d = synced();
    assert!(
        d["applied"].as_array().unwrap().is_empty() && d["refused"].as_array().unwrap().is_empty(),
        "{d}"
    );
    // a full page of 28 venues (venues:4): no count refusal, every one applies
    let many: Vec<Value> = (0..28)
        .map(|i| {
            json!({"id": format!("venue-number-with-a-rather-long-name-{i:03}.near"), "idx": 112 + i,
        "family": "RheaDcl"})
        })
        .collect();
    sync_at(&mut c, &cfg(2, json!({"venues": many}), json!([])), DEP, T0 + 73 * H);
    let d = synced();
    let why = |r: &str| d["refused"].as_array().unwrap().iter().filter(|x| x["reason"] == r).count();
    let added = d["applied"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x.as_str().unwrap().contains("venue-number"))
        .count();
    assert!(d["pending"].as_array().unwrap().is_empty() && added == 28 && why("size") == 0, "{d}");
    assert!(d["refused"].as_array().unwrap().is_empty(), "{d}");
    assert_eq!(env::storage_read(K_PC).unwrap().len(), fixed, "pc keeps its fixed size");
}

/// `n` Plach overlay venues of 8 programs of 64 B each (~600 B of `pc` each), 18 to a page from venues:0, so
/// every page stays under P and 72 of them overfill the 32 KiB `pc`.
fn fat_venues(n: usize) -> Vec<Value> {
    let progs =
        |i: usize| (0..MAX_PROGRAMS).map(|j| format!("{i:02}{j}{}", "p".repeat(61))).collect::<Vec<_>>();
    (0..n)
        .map(|i| {
            json!({"id": format!("plach{i}.near"), "idx": 28 * (i / 18) + i % 18, "family": "Plach",
        "programs": progs(i)})
        })
        .collect()
}

/// Plan §3.3 bounds with C70-22 (every widening applies at the sync that reads it): a read that lists past the old
/// 32 KiB `pc` and also narrows applies in full mode, never dropped whole to narrow_only (the sandbox's 16 KiB read
/// did: no widening applied at any sync). WP5b (Q-G): with no account-side `pc` bound, every narrowing and every
/// widening applies.
#[test]
fn narrowings_take_pc_room_before_widenings() {
    let mut c = new_account();
    let venues = fat_venues(72);
    let mut taxed: Vec<Value> = crate::venues::tax::TAXED_FACTORIES
        .iter()
        .map(|(s, k)| json!({"suffix": s, "kind": tax_kind_name(tax_kind_code(*k)), "view_gas_tgas": 5}))
        .collect();
    let pad = |i: usize| json!({"suffix": format!("pad{i:02}.near"), "kind": "Nearly", "view_gas_tgas": 5});
    taxed.extend((0..12).map(pad));
    let limits = json!({"max_open_orders": "64", "max_trigger_meta": "256", "max_listed_routes": "48",
        "sweep_batch": "16", "max_unproven_reopens": "3", "order_fires_per_day": "1500", "gas_key_nonces": "3",
        "builder_max_fee": "0", "cont_noop_per_day": "100"});
    let raw = cfg(1, json!({"venues": venues, "taxed": taxed, "limits": limits}), json!([]));
    assert!(raw.len() <= parse::max_read_bytes(N_PAGES), "{}", raw.len());
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert_eq!(d["mode"], "full", "{d}");
    assert_eq!((limit(&c, L_SWEEP_BATCH), limit(&c, L_MAX_OPEN_ORDERS)), (16, 64), "every narrowing applied");
    assert!(listed(&d, "applied", "taxed:pad11.near:Nearly"), "{d}");
    let venue_applied = d["applied"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x.as_str().unwrap().starts_with("venues:"))
        .count();
    let sized = d["refused"].as_array().unwrap().iter().filter(|r| r["reason"] == "size").count();
    assert!(venue_applied == 72 && sized == 0, "{d}");
    assert!(env::storage_read(K_PC).unwrap().len() < 1_024, "pc is its fixed part");
}

// ======================= events, roles, the copy slot =======================

/// E1 (UNR-C-15): one config_synced per sync; past 8 KiB the lists become counts.
#[test]
fn one_event_per_sync_truncates_at_8kib() {
    let mut c = new_account();
    let mut limits = serde_json::Map::new();
    for i in 0..200 {
        limits.insert(format!("future_limit_with_a_long_name_{i:03}"), json!("1"));
    }
    sync_at(&mut c, &cfg(1, json!({"limits": limits}), json!([])), DEP, T0);
    assert!(get_logs().len() <= 2);
    let d = synced();
    assert_eq!(d["truncated"], json!(true));
    assert_eq!(d["refused"], json!(200));
    assert!(get_logs().iter().map(|l| l.len()).sum::<usize>() < 16 * 1_024);
}

/// K4: the cosign section names roles; only `relayer` is read in 1.7.0, another role is refused
/// and never read as the relayer role's.
#[test]
fn relayer_section_is_relayer_role_only() {
    let mut c = new_account();
    let s = json!({"cosign": {"copy": {"keys": [{"idx": 0, "key": key(1)}], "k": 1},
                              "relayer": {"keys": [{"idx": 0, "key": key(2)}], "k": 1}},
                   "relayer": {"keys": [{"idx": 40, "key": key(3)}]}});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    assert_eq!(refused(&synced(), "cosign:copy").as_deref(), Some("unknown_role"));
    sync_at(&mut c, &cfg(1, s, json!([])), DEP, T0 + 72 * H);
    let (keys, k, age) = with_facts(&c, |f| eff().cosign(f));
    assert_eq!((keys, k, age), (vec![(0, key(2))], 1, 20));
}

/// §3.5 `cosign`: a watcher key added or k lowered widens (at once, T2); a key removed, k raised or max_age lowered
/// narrows (at once); fewer than k keys fails closed at use.
#[test]
fn cosign_section_directions() {
    let mut c = new_account();
    allocated();
    let s = |keys: Vec<u8>, k: u8, age: u32| {
        let keys: Vec<Value> = keys.iter().map(|i| json!({"idx": i, "key": key(*i)})).collect();
        json!({"cosign": {"relayer": {"keys": keys, "k": k}, "max_age": age}})
    };
    sync_at(&mut c, &cfg(1, s(vec![1, 2, 3], 1, 20), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s(vec![1, 2, 3], 1, 20), json!([])), DEP, T0 + 72 * H);
    sync_at(&mut c, &cfg(2, s(vec![1, 2], 2, 10), json!([])), 0, T0 + 73 * H);
    let d = synced();
    for i in [format!("cosign:relayer:{}", key(3)), "cosign:relayer:k".into(), "cosign:max_age".into()] {
        assert!(listed(&d, "applied", &i), "{i}: narrowing, at once");
    }
    sync_at(&mut c, &cfg(3, s(vec![1, 2], 3, 10), json!([])), DEP, T0 + 74 * H);
    assert_eq!(refused(&synced(), "cosign:relayer:k").as_deref(), Some("over_ceiling"), "k <= n");
    let r = json!([{"at": "4", "cosign": {"role": "relayer", "key": {"idx": 1, "key": key(1)}, "removed": true}},
                   {"at": "4", "cosign": {"max_age": 8}}]);
    sync_at(&mut c, &cfg(4, s(vec![1, 2], 1, 10), r), DEP, T0 + 75 * H);
    assert!(listed(&synced(), "applied", "cosign:relayer:k"), "k lowered: a widening, at once (T2)");
    let (keys, k, age) = with_facts(&c, |f| eff().cosign(f));
    assert_eq!((keys, k, age), (vec![(2, key(2))], 1, 8));
}

/// C70-26 (CTO 7 Nov; 1.7.0-plan D4, end state 3): co-signing is the platform's one switch,
/// `cosign.relayer.on`, off by default (absent = off). On narrows: at once, and only while the
/// effective set (the overlay's removals and k floor applied) holds at least k keys, else every relayer
/// fire would be refused (`keys_below_k`: it stays off). On stays on when a restriction later leaves
/// fewer than k keys (fail closed). Off widens: at the sync that reads it (T2), and like every widening
/// not for an account that stopped following, and never past the owner's veto of the identity.
#[test]
fn c70_26_cosign_switch_turn_on_and_off() {
    let mut c = new_account();
    allocated();
    let s = |keys: &[u8], k: u8, on: Option<bool>| {
        let keys: Vec<Value> = keys.iter().map(|i| json!({"idx": i, "key": key(*i)})).collect();
        let mut r = json!({"keys": keys, "k": k});
        if let Some(on) = on {
            r["on"] = json!(on);
        }
        json!({"cosign": {"relayer": r}})
    };
    let on = |c: &TradingAccount| (c.get_cosign_policy().on, c.get_platform_state().cosign);
    assert_eq!(on(&c), (false, false), "default: off");
    // turn-on with no key at k 1: refused by name, stays off
    sync_at(&mut c, &cfg(1, s(&[], 1, Some(true)), json!([])), DEP, T0);
    assert_eq!(refused(&synced(), "cosign:relayer:on").as_deref(), Some("keys_below_k"));
    assert_eq!(on(&c), (false, false));
    // two keys at k 2, one of them removed by a restriction: the effective set holds 1 < 2, refused
    let rm = |at: &str| json!([{"at": at, "cosign": {"key": {"idx": 1, "key": key(1)}, "removed": true}}]);
    sync_at(&mut c, &cfg(2, s(&[1, 2], 2, Some(true)), rm("2")), DEP, T0 + 1);
    let d = synced();
    assert_eq!(refused(&d, "cosign:relayer:on").as_deref(), Some("keys_below_k"), "{d}");
    assert!(listed(&d, "applied", "cosign:relayer:k") && !listed(&d, "applied", "cosign:relayer:on"), "{d}");
    assert_eq!(on(&c), (false, false));
    // the restriction lifted: 2 keys >= k 2, on at once
    sync_at(&mut c, &cfg(3, s(&[1, 2], 2, Some(true)), json!([])), DEP, T0 + 2);
    assert!(listed(&synced(), "applied", "cosign:relayer:on"), "a narrowing: at once");
    let p = c.get_cosign_policy();
    assert_eq!((p.on, p.keys.len(), p.k.0), (true, 2, 2));
    // on stays on when a later restriction leaves fewer than k keys: relayer fires fail closed
    sync_at(&mut c, &cfg(4, s(&[1, 2], 2, Some(true)), rm("4")), DEP, T0 + 3);
    assert_eq!(refused(&synced(), "cosign:relayer:on"), None);
    let p = c.get_cosign_policy();
    assert_eq!((p.on, p.keys.len()), (true, 1));
    // off: a widening, at the sync that reads it (T2); absent = off
    sync_at(&mut c, &cfg(5, s(&[1, 2], 2, None), json!([])), DEP, T0 + 4);
    assert!(listed(&synced(), "applied", "cosign:relayer:on"));
    assert_eq!(on(&c), (false, false));
    // `"on": false` reads as absent: nothing to apply
    sync_at(&mut c, &cfg(6, s(&[1, 2], 2, Some(false)), json!([])), DEP, T0 + 5);
    assert!(!listed(&synced(), "applied", "cosign:relayer:on"));
    // the owner's veto of the identity keeps it on when the platform turns it off
    sync_at(&mut c, &cfg(7, s(&[1, 2], 2, Some(true)), json!([])), DEP, T0 + 6);
    at5c("owner.near", 1, T0 + 7);
    c.owner_veto_config(Some(vec!["cosign:relayer:on".into()]), None);
    sync_at(&mut c, &cfg(8, s(&[1, 2], 2, None), json!([])), DEP, T0 + 8);
    assert_eq!(on(&c), (true, true), "vetoed: the widening never applies");
    at5c("owner.near", 1, T0 + 9);
    c.owner_lift_veto(None, Some(true));
    // follow off: on still applies (a narrowing), off waits for the owner's consent
    at5c("owner.near", 1, T0 + 10);
    c.owner_set_follow(false);
    sync_at(&mut c, &cfg(9, s(&[1, 2], 2, None), json!([])), DEP, T0 + 11);
    assert_eq!(on(&c), (true, true), "follow off: the widening is available only");
    let sec = s(&[1, 2], 2, None)["cosign"].clone();
    at5c("owner.near", 1, T0 + 12);
    c.owner_accept_config("cosign".into(), section_hash(&sec).into(), None);
    sync_at(&mut c, &cfg(10, s(&[1, 2], 2, None), json!([])), DEP, T0 + 13);
    assert_eq!(on(&c), (false, false), "the owner's consent applies it");
}

/// The base table never changes: a sync can only patch its entries (V8: 1.6.0 indices resolve).
#[test]
fn base_table_is_immutable() {
    let mut c = new_account();
    let s = json!({"venues": [{"id": RHEA, "enabled": false}, {"id": DCL, "idx": 5, "family": "RheaDcl"}]});
    sync_at(&mut c, &cfg(1, s, json!([])), DEP, T0);
    assert_eq!(refused(&synced(), &format!("venues:{DCL}")).as_deref(), Some("invalid"));
    assert_eq!(
        c.get_config().dex_allowlist.iter().map(|d| d.id.to_string()).collect::<Vec<_>>(),
        vec![RHEA, DCL, PLACH]
    );
    assert!(venue(&c, RHEA).is_none(), "disabled by the patch");
}

/// Plan §3.5 `relayer` (O-09): additions apply at once (T2); a removal narrows at once but the
/// account keeps an append-only memory of every slot whose addition it applied ("from = was
/// listed", a bit per slot, m5); a slot another key holds now is never given to a key; a refusal
/// of a removed key is still recorded by its slot. A removed slot never comes back under another
/// key: the factory's append-only index (WP8), and since 5d2 (nit 1) the account itself refuses a
/// slot its memory holds (`index_reused`; the memory can't tell keys apart, so a re-added key
/// takes a fresh index).
#[test]
fn relayer_memory_append_only() {
    let mut c = new_account();
    allocated();
    let s = |keys: Vec<(u8, u8)>| {
        let keys: Vec<Value> = keys.iter().map(|(i, k)| json!({"idx": i, "key": key(*k)})).collect();
        json!({"relayer": {"keys": keys}})
    };
    sync_at(&mut c, &cfg(1, s(vec![(40, 1), (42, 5)]), json!([])), DEP, T0);
    assert_eq!(with_facts(&c, |f| eff().relayer_approved(&key(1), f)), Some(40), "at once (T2)");
    sync_at(&mut c, &cfg(2, s(vec![(42, 5)]), json!([])), 0, T0 + 73 * H);
    assert!(listed(&synced(), "applied", &format!("relayer:{}", key(1))), "removal: at once");
    assert!(with_facts(&c, |f| eff().relayer_approved(&key(1), f)).is_none());
    assert!(eff().relayer_slot_was_listed(40), "the memory keeps its slot");
    assert!(!eff().relayer_slot_was_listed(41));
    let r = json!([{"at": "3", "relayer": {"key": key(1), "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(3, s(vec![(42, 5), (42, 2), (41, 3)]), r), DEP, T0 + 74 * H);
    let d = synced();
    assert_eq!(refused(&d, &format!("relayer:{}", key(2))).as_deref(), Some("duplicate"));
    assert!(listed(&d, "applied", &format!("relayer:{}", key(3))));
    assert!(platform::load().px.unwrap().key_refused(40), "the removed key's slot");
    sync_at(&mut c, &cfg(4, s(vec![(41, 3)]), json!([])), DEP, T0 + 75 * H);
    sync_at(&mut c, &cfg(5, s(vec![(41, 3), (42, 6)]), json!([])), DEP, T0 + 76 * H);
    assert_eq!(
        refused(&synced(), &format!("relayer:{}", key(6))).as_deref(),
        Some("index_reused"),
        "slot 42 left the set: the memory still holds it (5d2 nit 1)"
    );
    // the memory survives any later published set
    sync_at(&mut c, &cfg(6, json!({}), json!([])), DEP, T0 + 77 * H);
    assert!(eff().relayer_slot_was_listed(40) && eff().relayer_slot_was_listed(42));
}

// ======================= review 2026-10-05 (REVISE: M1-M2, m1-m9, nits) =======================

/// M1 (R8): a restriction is classified by its form, never against the applied value, so it
/// composes instead of being dropped: a k floor of 2 under an applied k = 3 still stands when a
/// published k = 1 applies.
#[test]
fn restriction_kept_below_applied_cosign_k() {
    let mut c = new_account();
    allocated();
    let s = |k: u8| {
        let keys: Vec<Value> = (1..=3u8).map(|i| json!({"idx": i, "key": key(i)})).collect();
        json!({"cosign": {"relayer": {"keys": keys, "k": k}}})
    };
    sync_at(&mut c, &cfg(1, s(1), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s(1), json!([])), DEP, T0 + 72 * H);
    sync_at(&mut c, &cfg(2, s(3), json!([])), DEP, T0 + 73 * H);
    assert_eq!(with_facts(&c, |f| eff().cosign(f)).1, 3, "k raised: at once");
    let r = json!([{"at": "3", "cosign": {"k": 2}}]);
    sync_at(&mut c, &cfg(3, s(1), r.clone()), DEP, T0 + 74 * H);
    let d = synced();
    assert_eq!(refused(&d, "restrict:cosign@3"), None, "{d}");
    assert!(listed(&d, "applied", "cosign:relayer:k"), "k lowered: a widening, at once (T2)");
    sync_at(&mut c, &cfg(3, s(1), r), DEP, T0 + 75 * H);
    assert_eq!(with_facts(&c, |f| eff().cosign(f)).1, 2, "the k = 2 restriction stands as a floor");
}

/// M1 (R9): a fee restriction above the applied fee still stands: no raise can pend under it.
#[test]
fn restriction_kept_above_applied_fee() {
    let mut c = new_account();
    allocated();
    sync_at(&mut c, &cfg(1, json!({"fee": {"fee_bps": 10}}), json!([])), DEP, T0);
    assert_eq!(c.get_platform_state().fee_bps, 10);
    let r = json!([{"at": "2", "fee": {"fee_bps": 20}}]);
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 50}}), r.clone()), DEP, T0 + H);
    assert_eq!(refused(&synced(), "fee:fee_bps").as_deref(), Some("restricted"));
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 50}}), r), DEP, T0 + H + 31 * DAY);
    assert_eq!(c.get_platform_state().fee_bps, 10, "the raise never applied while the restriction stood");
}

/// M1: a 1Click bound restricted above the applied one still caps a later accept.
#[test]
fn restriction_kept_above_applied_oneclick_bound() {
    let mut c = new_account();
    allocated();
    let oc =
        |s: u16| json!({"keys": [{"idx": 0, "key": MANAGER}], "max_slippage_bps": s, "max_loss_bps": 50});
    sync_at(&mut c, &cfg(1, json!({"oneclick": oc(100)}), json!([])), 0, T0);
    assert_eq!(c.get_platform_state().oneclick.max_slippage_bps, 100, "a lower bound narrows at once");
    let r = json!([{"at": "2", "oneclick": {"max_slippage_bps": 120}}]);
    platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: section_hash(&oc(150)),
        explicit: true,
        clear_oneclick: false,
    });
    sync_at(&mut c, &cfg(2, json!({"oneclick": oc(150)}), r), 0, T0 + 1);
    let d = synced();
    assert!(listed(&d, "consents_applied", "oneclick"), "{d}");
    assert_eq!(c.get_platform_state().oneclick.max_slippage_bps, 120, "the accept stays under the cap");
}

/// M1 (R8): a limit cap and a venue gas cap above the applied values still cap a later widening.
#[test]
fn restriction_kept_above_applied_limit_and_gas() {
    let mut c = new_account();
    allocated();
    let s = |orders: &str, gas: u32| json!({"limits": {"max_open_orders": orders}, "venues": [{"id": DCL, "max_gas_tgas": gas}]});
    sync_at(&mut c, &cfg(1, s("100", 250), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s("100", 250), json!([])), DEP, T0 + 72 * H);
    sync_at(&mut c, &cfg(2, s("100", 160), json!([])), DEP, T0 + 73 * H);
    assert_eq!((limit(&c, L_MAX_OPEN_ORDERS), venue(&c, DCL).unwrap().max_gas_tgas), (100, 160));
    let r = json!([{"at": "3", "limits": {"name": "max_open_orders", "value": "110"}},
                   {"at": "3", "venues": {"id": DCL, "max_gas_tgas": 200}}]);
    sync_at(&mut c, &cfg(3, s("200", 250), r.clone()), DEP, T0 + 74 * H);
    let d = synced();
    assert_eq!(refused(&d, "restrict:limits@3"), None, "{d}");
    assert_eq!(refused(&d, &format!("restrict:venues:{DCL}@3")), None, "{d}");
    sync_at(&mut c, &cfg(3, s("200", 250), r), DEP, T0 + 146 * H);
    assert_eq!((limit(&c, L_MAX_OPEN_ORDERS), venue(&c, DCL).unwrap().max_gas_tgas), (110, 200));
}

/// M2 (S12): a refused item whose identity can't be read changes nothing. A cosign role with a
/// mistyped field, or a key that doesn't parse, never reads as "every watcher key removed" (that
/// would leave fewer keys than k: every relayer fire failing closed for ~96 h).
#[test]
fn unreadable_cosign_items_change_nothing() {
    let mut c = new_account();
    allocated();
    let keys: Vec<Value> = (1..=3u8).map(|i| json!({"idx": i, "key": key(i)})).collect();
    let s = json!({"cosign": {"relayer": {"keys": keys, "k": 2}}});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s, json!([])), DEP, T0 + 72 * H);
    let before = with_facts(&c, |f| eff().cosign(f));
    assert_eq!((before.0.len(), before.1), (3, 2));
    let mut part = keys.clone();
    part[1] = json!({"idx": 2, "key": "ed25519:not-a-key"});
    for (n, (bad, item, why)) in [
        (json!({"relayer": {"keys": keys, "k": "2"}}), "cosign:relayer", "invalid"),
        (json!({"relayer": {"keys": keys, "k": 2, "note": "x"}}), "cosign:relayer", "invalid"),
        (json!({"relayer": {"keys": part, "k": 2}}), "cosign:#1", "bad_key"),
    ]
    .into_iter()
    .enumerate()
    {
        sync_at(&mut c, &cfg(2 + n as u64, json!({"cosign": bad}), json!([])), DEP, T0 + 73 * H + n as u64);
        let d = synced();
        assert_eq!(refused(&d, item).as_deref(), Some(why), "{d}");
        assert!(
            d["applied"].as_array().unwrap().is_empty() && d["pending"].as_array().unwrap().is_empty(),
            "{d}"
        );
        assert_eq!(with_facts(&c, |f| eff().cosign(f)), before);
    }
}

/// M2: a taxed item with a mistyped kind never turns a compiled template's absence into a
/// removal (after 72 h the tax check would fail open).
#[test]
fn unreadable_taxed_item_keeps_compiled_templates() {
    let mut c = new_account();
    let mut list: Vec<Value> = crate::venues::tax::TAXED_FACTORIES
        .iter()
        .map(|(s, k)| json!({"suffix": s, "kind": tax_kind_name(tax_kind_code(*k)), "view_gas_tgas": 5}))
        .collect();
    list[1]["kind"] = json!("nearpaid");
    list.push(json!({"suffix": "newpad.near", "kind": "Nucleus", "view_gas_tgas": 8}));
    let raw = cfg(1, json!({"taxed": list}), json!([]));
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert_eq!(refused(&d, "taxed:#1").as_deref(), Some("invalid"));
    assert!(d["pending"].as_array().unwrap().is_empty(), "no removal pends: {d}");
    assert!(listed(&d, "applied", "taxed:newpad.near:Nucleus"), "the readable items still apply");
    sync_at(&mut c, &raw, DEP, T0 + 72 * H);
    assert_eq!(with_facts(&c, |f| eff().taxed(f)).len(), 5, "the 4 compiled templates + the addition");
}

/// M2: a venue item without a readable id (none, or one that isn't an account) never reads as
/// "every absent venue removed" (an overlay removal tombstones its index for good).
#[test]
fn unreadable_venue_item_keeps_applied_entries() {
    let mut c = new_account();
    let ok = json!({"venues": [overlay_venue("pool.near", 0)]});
    sync_at(&mut c, &cfg(1, ok.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, ok, json!([])), DEP, T0 + 72 * H);
    assert!(venue(&c, "pool.near").is_some());
    for (n, (bad, why)) in [
        (json!({"idx": 0, "family": "RheaClassic"}), "invalid"),
        (json!({"id": "pool.near ", "idx": 0, "family": "RheaClassic"}), "bad_id"),
    ]
    .into_iter()
    .enumerate()
    {
        let s = json!({"venues": [bad, {"id": RHEA, "relayer": false}]});
        sync_at(&mut c, &cfg(2 + n as u64, s, json!([])), DEP, T0 + 73 * H + n as u64);
        let d = synced();
        assert_eq!(refused(&d, "venues:0:#0").as_deref(), Some(why), "{d}");
        assert!(!listed(&d, "applied", "venues:pool.near"), "{d}");
        assert!(venue(&c, "pool.near").is_some());
        assert!(!platform::load().pc.unwrap().venue_tombstoned(0));
        assert!(!venue(&c, RHEA).unwrap().relayer, "the readable items still apply");
    }
}

/// M2: a relayer addition or a fee key that doesn't parse never removes the applied ones.
#[test]
fn unreadable_key_items_keep_applied_keys() {
    let mut c = new_account();
    let ok = json!({"relayer": {"keys": [{"idx": 40, "key": key(1)}]}, "fee": {"fee_keys": [key(5)]}});
    sync_at(&mut c, &cfg(1, ok.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, ok, json!([])), DEP, T0 + 72 * H);
    assert_eq!(with_facts(&c, |f| eff().relayer_approved(&key(1), f)), Some(40));
    assert_eq!(eff().fee_keys(), vec![[5u8; 32]]);
    let bad = json!({"relayer": {"keys": [{"idx": 40, "key": "ed25519:not-a-key"}]}, "fee": {"fee_keys": ["nope"]}});
    sync_at(&mut c, &cfg(2, bad, json!([])), DEP, T0 + 73 * H);
    let d = synced();
    assert_eq!(refused(&d, "relayer:0:#0").as_deref(), Some("bad_key"));
    assert_eq!(refused(&d, "fee:key:#0").as_deref(), Some("bad_key"));
    assert!(d["applied"].as_array().unwrap().is_empty(), "{d}");
    assert_eq!(with_facts(&c, |f| eff().relayer_approved(&key(1), f)), Some(40));
    assert_eq!(eff().fee_keys(), vec![[5u8; 32]]);
}

/// m1 (F6, C5): an owner's allow-override answers every switch-off of its venue (enabled,
/// orderable, chain_leg, relayer), from a restriction or from the applied section; a restriction
/// of any of the four flags is the target it binds (kept while it stands, superseded by a newer
/// one, cleared by a lift).
#[test]
fn owner_override_answers_every_venue_flag() {
    let mut c = new_account();
    allocated();
    let r = |at: &str| json!([{"at": at, "venues": {"id": PLACH, "relayer": false, "orderable": false, "chain_leg": false}}]);
    sync_at(&mut c, &cfg(3, json!({}), r("3")), 0, T0);
    let v = venue(&c, PLACH).unwrap();
    assert!(v.enabled && !v.relayer && !v.orderable && !v.chain_leg);
    with_records(|rec| {
        let po = rec.po.get_or_insert_with(Po::default);
        po.set_venue(2, OVR_OWNER_ON);
        po.bound.push(Bound { kind: BOUND_VENUE, index: 2, seq: 3 });
    });
    sync_at(&mut c, &cfg(4, json!({}), r("3")), 0, T0 + 1);
    let d = synced();
    assert!(!listed(&d, "cleared", "venue:2"), "the restriction it answered still stands: {d}");
    let v = venue(&c, PLACH).unwrap();
    assert!(v.relayer && v.orderable && v.chain_leg, "the override answers the three flags");
    sync_at(&mut c, &cfg(5, json!({}), r("5")), 0, T0 + 2);
    assert!(listed(&synced(), "superseded", "venue:2"));
    assert!(!venue(&c, PLACH).unwrap().relayer);
    // a switch-off in the applied section (no restriction): the override answers it too
    with_records(|rec| rec.po.get_or_insert_with(Po::default).set_venue(2, OVR_OWNER_ON));
    sync_at(&mut c, &cfg(6, json!({"venues": [{"id": PLACH, "orderable": false}]}), json!([])), 0, T0 + 3);
    let v = venue(&c, PLACH).unwrap();
    assert!(v.enabled && v.orderable && v.relayer && v.chain_leg);
}

/// m2 (F5d): the `1c` guard seq advances for every applied 1Click restriction, also while the
/// owner has no `1c`, so an owner who sets `1c` after the restriction keeps it at the next sync of
/// the same restriction.
#[test]
fn owner_oneclick_set_after_restriction_survives() {
    let mut c = new_account();
    allocated();
    assert!(crate::intents::oneclick().is_none());
    let r = json!([{"at": "5", "oneclick": {"key": {"idx": 0, "key": MANAGER}, "removed": true}},
                   {"at": "5", "oneclick": {"max_loss_bps": 35}}]);
    sync_at(&mut c, &cfg(5, json!({}), r.clone()), 0, T0);
    assert_eq!(platform::load().pc.unwrap().oneclick.own_seq, 5);
    let mut own = crate::intents::default_oneclick();
    own.keys = vec![MANAGER.to_string()];
    crate::intents::save_oneclick(&own);
    sync_at(&mut c, &cfg(6, json!({}), r), 0, T0 + 1);
    assert_eq!(crate::intents::oneclick(), Some(own), "the owner's re-set survives the same restriction");
}

/// m3 (second-pass M-E): the RheaClassic gas floor is 200, the router's cap there
/// (packages/trade/src/ops.ts SWAP_GAS_CAP) and 1.6.0's MAX_SWAP_GAS_RHEA, so no lowering can
/// strand a stored order until WP3's gas-fit table measures the real need.
#[test]
fn rhea_classic_gas_floor_is_the_router_cap() {
    assert_eq!(gas_bounds(DexKind::RheaClassic).floor, MAX_SWAP_GAS_RHEA as u32);
    let mut c = new_account();
    allocated();
    let raw = cfg(
        1,
        json!({"venues": [{"id": RHEA, "max_gas_tgas": 199}]}),
        json!([{"at": "1", "venues": {"id": RHEA, "max_gas_tgas": 150}}]),
    );
    sync_at(&mut c, &raw, DEP, T0);
    let d = synced();
    assert_eq!(refused(&d, &format!("venues:{RHEA}")).as_deref(), Some("under_floor"));
    assert_eq!(refused(&d, &format!("restrict:venues:{RHEA}@1")).as_deref(), Some("under_floor"));
    assert_eq!(venue(&c, RHEA).unwrap().max_gas_tgas, 200);
}

/// m4 (R18, plan §3.3 `px`): a Plach program removal applies on every Plach venue, so one that
/// doesn't fit the overlay switches every Plach venue off (base and overlay), not only the one
/// the restriction named.
#[test]
fn program_overflow_switches_every_plach_venue_off() {
    let mut c = new_account();
    allocated();
    let s = json!({"venues": [{"id": "plach2.near", "idx": 0, "family": "Plach"}]});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0 + 72 * H);
    assert!(venue(&c, "plach2.near").is_some());
    let progs: Vec<String> = (0..9).map(|i| format!("p{i}.near/xyk")).collect();
    let r = json!([{"at": "2", "venues": {"id": PLACH, "programs_removed": progs}}]);
    sync_at(&mut c, &cfg(2, s, r), DEP, T0 + 73 * H);
    assert!(venue(&c, PLACH).is_none());
    assert!(venue(&c, "plach2.near").is_none(), "the 9th program can't be recorded: every Plach venue off");
    assert!(venue(&c, RHEA).is_some() && venue(&c, DCL).is_some());
}

/// m5 (plan §3.5 `relayer`): the memory of every relayer addition the account applied is a bit set
/// over the platform key slots in pc's fixed part, so additions over the platform's life (all 192
/// added slots) never grow pc past its fixed part and every one still applies in full mode.
#[test]
fn relayer_memory_is_a_fixed_bit_set() {
    let mut c = new_account();
    allocated();
    let fixed = env::storage_read(K_PC).unwrap().len();
    let mut t = T0;
    for round in 0..6u8 {
        let keys: Vec<Value> = (0..32u8)
            .map(|j| {
                let i = 32 + round * 32 + j;
                json!({"idx": i, "key": key(i)})
            })
            .collect();
        let s = json!({"relayer": {"keys": keys}});
        let seq = round as u64 * 2 + 1;
        sync_at(&mut c, &cfg(seq, s.clone(), json!([])), DEP, t);
        t += 72 * H;
        sync_at(&mut c, &cfg(seq, s, json!([])), DEP, t);
        assert_eq!(synced()["mode"], "full", "round {round}");
        let i = 32 + round * 32 + 31;
        assert_eq!(with_facts(&c, |f| eff().relayer_approved(&key(i), f)), Some(i), "round {round}");
        t += H;
    }
    sync_at(&mut c, &cfg(13, json!({}), json!([])), 0, t);
    assert_eq!(
        env::storage_read(K_PC).unwrap().len(),
        fixed,
        "the memory takes no room past pc's fixed part"
    );
}

/// m8 (b): a relayer refusal carries the key's platform slot (`idx`, the factory's append-only
/// index), so a key the account no longer knows by name, or never saw, is still refused at its
/// slot; for a key the account knows, its own slot wins whatever `idx` says.
#[test]
fn relayer_refusal_by_published_slot() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "1", "relayer": {"key": key(9), "idx": 50, "refused": true}}]);
    sync_at(&mut c, &cfg(1, json!({}), r), 0, T0);
    let d = synced();
    assert_eq!(d["refused"].as_array().unwrap().len(), 0, "{d}");
    assert!(platform::load().px.unwrap().key_refused(50), "a key never seen: refused at its slot");
    let s = json!({"relayer": {"keys": [{"idx": 40, "key": key(1)}]}});
    sync_at(&mut c, &cfg(2, s.clone(), json!([])), DEP, T0 + 1);
    sync_at(&mut c, &cfg(2, s, json!([])), DEP, T0 + 72 * H + 1);
    let r = json!([{"at": "3", "relayer": {"key": key(1), "idx": 41, "refused": true}}]);
    sync_at(&mut c, &cfg(3, json!({}), r.clone()), 0, T0 + 73 * H);
    let px = platform::load().px.unwrap();
    assert!(px.key_refused(40) && !px.key_refused(41), "a known key: its own slot");
    // removed from the section since, the account knows the key only by its slot: the published
    // slot (the factory's append-only index) refuses it
    let r = json!([{"at": "3", "relayer": {"key": key(1), "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(4, json!({}), r), 0, T0 + 74 * H);
    assert!(platform::load().px.unwrap().key_refused(40));
}

/// m6: an owner's call never fails because of a consent: storing one reads and writes only `oa`,
/// tolerates an `oa` it can't decode (replaced) and never reads the other records.
#[test]
fn store_consent_touches_only_oa_and_never_fails() {
    new_account();
    env::storage_write(K_PC, &[9, 9, 9]);
    env::storage_write(K_OA, &[7]);
    let c = Consent { section: PG_HOME, hash: [3; 32], explicit: true, clear_oneclick: false };
    assert!(platform::store_consent(c.clone()));
    assert_eq!(env::storage_read(K_PC).unwrap(), vec![9, 9, 9], "pc untouched");
    let oa: Oa = near_sdk::borsh::from_slice(&env::storage_read(K_OA).unwrap()).unwrap();
    assert_eq!(oa.items, vec![c]);
}

/// m6: records dispatch on their version byte: a record of a version this code doesn't know (a
/// newer layout read after a downgrade) refuses the sync with an event, is never misread as v1,
/// never panics, and nothing is written.
#[test]
fn unknown_record_version_refuses_sync() {
    let mut c = new_account();
    allocated();
    let mut pc = env::storage_read(K_PC).unwrap();
    pc[0] = 2;
    env::storage_write(K_PC, &pc);
    let before = (env::storage_read(K_PC), env::storage_read(K_PX), env::storage_read(K_PS));
    let r = json!([{"at": "1", "venues": {"id": RHEA, "enabled": false}}]);
    sync_at(&mut c, &cfg(1, json!({}), r), DEP, T0);
    assert_eq!(sync_refused().as_deref(), Some("state"));
    assert_eq!((env::storage_read(K_PC), env::storage_read(K_PX), env::storage_read(K_PS)), before);
}

/// m6: an owner `1c` this code can't decode (a v1.4.0 layout, RA5-2) never blocks a sync:
/// restrictions still apply, and that record is left as it is.
#[test]
fn undecodable_owner_oneclick_never_blocks_sync() {
    let mut c = new_account();
    allocated();
    env::storage_write(crate::intents::K_ONECLICK, &[1, 2, 3]);
    let r = json!([{"at": "1", "venues": {"id": RHEA, "enabled": false}},
                   {"at": "1", "oneclick": {"max_loss_bps": 35}}]);
    sync_at(&mut c, &cfg(1, json!({}), r), 0, T0);
    assert!(sync_refused().is_none());
    assert!(venue(&c, RHEA).is_none());
    assert_eq!(c.get_platform_state().oneclick.max_loss_bps, 35);
    assert_eq!(env::storage_read(crate::intents::K_ONECLICK).unwrap(), vec![1, 2, 3]);
}

/// m7 (plan §3.3 `oa`): a carried consent (riding in any owner signature) is taken only for the
/// sections whose items reach follow-off accounts that way (oneclick, home, relayer, cosign); one
/// for venues, taxed, limits, features or fee is refused, and one stored anyway never applies, so
/// it can't skip the 72 h veto window. An explicit accept may name any page (C70-77 Q9: a consent is per page).
/// Bound: one entry per page, 20 x 35 B + 5 B = 705 B.
#[test]
fn carried_consent_only_for_carried_sections() {
    new_account();
    let v = json!([overlay_venue("pool.near", 0)]);
    let consent = |section, hash, explicit| Consent { section, hash, explicit, clear_oneclick: false };
    assert!(!platform::store_consent(consent(PG_VENUES, section_hash(&v), false)), "carried: refused");
    assert!(platform::load().oa.items.is_empty());
    for p in [PG_ONECLICK, PG_HOME, PG_RELAYER, PG_RELAYER + 3, PG_COSIGN] {
        assert!(platform::store_consent(consent(p, [p; 32], false)), "{}", PAGES[p as usize]);
    }
    assert!(
        !platform::store_consent(consent(PG_OVERLAY, [1; 32], false)),
        "carried: an overlay page refused"
    );
    for p in 0..N_PAGES as u8 {
        assert!(platform::store_consent(consent(p, [9; 32], true)), "explicit: any page");
    }
    assert!(!platform::store_consent(consent(N_PAGES as u8, [9; 32], true)), "no such page");
    assert_eq!(env::storage_read(K_OA).unwrap().len(), 705);
}

/// m7: a carried consent for a follow section that isn't consent-carried, stored anyway (an older record), is
/// dropped; the item applies as any widening does for a following account (at once, T2), never through the consent.
#[test]
fn stored_carried_consent_never_skips_the_veto_window() {
    let mut c = new_account();
    let v = json!([overlay_venue("pool.near", 0)]);
    with_records(|r| {
        r.oa.items.push(Consent {
            section: PG_VENUES,
            hash: section_hash(&v),
            explicit: false,
            clear_oneclick: false,
        })
    });
    sync_at(&mut c, &cfg(1, json!({"venues": v}), json!([])), DEP, T0);
    let d = synced();
    assert!(listed(&d, "applied", "venues:pool.near") && !listed(&d, "pending", "venues:pool.near"), "{d}");
    assert!(listed(&d, "consents_dropped", "venues"), "{d}");
    assert!(venue(&c, "pool.near").is_some());
}

/// Nit (V3, plan §3.4): an overlay venue whose identity changes (here its family) but keeps its
/// idx is a remove + add: the old form is removed and its idx tombstoned (5e review M2: a recovery-only row), and the
/// new form applies in the same sync (T2) at the same index (the id whose recovery row holds it; another id never
/// takes it).
#[test]
fn overlay_identity_change_comes_back_at_its_index() {
    let mut c = new_account();
    let s = |fam: &str| json!({"venues": [{"id": "pool.near", "idx": 3, "family": fam}]});
    sync_at(&mut c, &cfg(1, s("RheaDcl"), json!([])), DEP, T0);
    assert_eq!(venue(&c, "pool.near").unwrap().family, DexKind::RheaDcl);
    sync_at(&mut c, &cfg(2, s("RheaClassic"), json!([])), DEP, T0 + 73 * H);
    let d = synced();
    assert!(listed(&d, "applied", "venues:pool.near") && !listed(&d, "pending", "venues:pool.near"), "{d}");
    assert_eq!(refused(&d, "venues:pool.near"), None, "{d}");
    assert_eq!(venue(&c, "pool.near").unwrap().family, DexKind::RheaClassic);
    assert_eq!(venue(&c, "pool.near").unwrap().idx, Some(3));
    assert!(c.get_platform_state().pending.is_empty());
}

/// Nit: FeeRecords::insert changes nothing when it refuses: with 8 listed keys' fee_seq kept, a
/// 9th key's record is refused E_FEE_RECORDS_FULL and the live records are as they were.
#[test]
fn fee_record_refusal_changes_nothing() {
    let mut f = FeeRecords::default();
    let keys: Vec<[u8; 32]> = (1..=9u8).map(|i| [i; 32]).collect();
    for (i, k) in keys[..8].iter().enumerate() {
        let now = T0 + 2 * i as u64 * DAY;
        f.insert(&rec(50, now + DAY, 1), &me(), *k, &keys, 100, now).unwrap();
    }
    let before = f.clone();
    let now = T0 + 20 * DAY;
    assert_eq!(f.insert(&rec(40, now + DAY, 1), &me(), keys[8], &keys, 100, now), Err("E_FEE_RECORDS_FULL"));
    assert_eq!(f, before, "nothing changed");
}

/// Nit, under C70-77 (R6, Q9): a page whose published text can't be parsed is refused by name and stays unread, so
/// a consent for it is neither applied nor dropped: it waits for a read of that page (the page's text may still
/// be the one the owner accepted, fixed at the factory's next publication).
#[test]
fn consent_for_unreadable_page_is_kept() {
    let mut c = new_account();
    let bad = json!({"keys": "not a list"});
    let consent =
        Consent { section: PG_RELAYER, hash: section_hash(&bad), explicit: false, clear_oneclick: false };
    platform::store_consent(consent.clone());
    sync_at(&mut c, &cfg(1, json!({"relayer": bad}), json!([])), DEP, T0);
    let d = synced();
    assert_eq!(refused(&d, "relayer:0").as_deref(), Some("invalid"), "{d}");
    assert!(
        !listed(&d, "consents_dropped", "relayer:0") && !listed(&d, "consents_applied", "relayer:0"),
        "{d}"
    );
    assert_eq!(platform::load().oa.items, vec![consent], "kept for the page's next read");
    assert_eq!(c.get_platform_state().pages[PG_RELAYER as usize].read.0, 0, "relayer:0 unread");
}

/// Nit: a co-signer key removal names its key; the account's own index for that key wins over
/// the published idx, so a wrong idx can't remove another watcher key and keep the named one.
#[test]
fn cosign_key_removal_by_key() {
    let mut c = new_account();
    allocated();
    let keys: Vec<Value> = (1..=3u8).map(|i| json!({"idx": i, "key": key(i)})).collect();
    let s = json!({"cosign": {"relayer": {"keys": keys, "k": 1}}});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0 + 72 * H);
    let r = json!([{"at": "2", "cosign": {"key": {"idx": 3, "key": key(2)}, "removed": true}}]);
    sync_at(&mut c, &cfg(2, s, r), DEP, T0 + 73 * H);
    let (keys, _, _) = with_facts(&c, |f| eff().cosign(f));
    assert_eq!(keys.iter().map(|(i, _)| *i).collect::<Vec<_>>(), vec![1, 3], "key(2) off at its own index");
}

/// Nit (F5c): a 1Click key restriction tombstones the index the account holds for that key as
/// well as the published one, so a wrong published idx can't leave the key re-acceptable after a
/// lift.
#[test]
fn oneclick_key_restriction_tombstones_its_own_index() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "2", "oneclick": {"key": {"idx": 5, "key": MANAGER}, "removed": true}}]);
    sync_at(&mut c, &cfg(2, json!({}), r), 0, T0);
    let pc = platform::load().pc.unwrap();
    assert!(pc.oneclick.tombstoned(0) && pc.oneclick.tombstoned(5));
    let oc = json!({"keys": [{"idx": 0, "key": MANAGER}, {"idx": 6, "key": key(6)}],
                    "max_slippage_bps": 150, "max_loss_bps": 50});
    platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: section_hash(&oc),
        explicit: true,
        clear_oneclick: false,
    });
    sync_at(&mut c, &cfg(3, json!({"oneclick": oc}), json!([])), 0, T0 + 1);
    assert_eq!(c.get_platform_state().oneclick.keys, vec![key(6)], "the lift and an accept never re-arm it");
}

/// Nit (V10): reordering a venue's programs is neither narrowing nor widening (a set): nothing
/// applies and nothing pends.
#[test]
fn reordered_programs_are_the_same() {
    let o = VenueSpec {
        programs: vec!["a.near/x".into(), "b.near/y".into()],
        ..VenueSpec::default_for(DexKind::Plach, Some(1))
    };
    let n = VenueSpec { programs: vec!["b.near/y".into(), "a.near/x".into()], ..o.clone() };
    assert_eq!(venue_dir(&Some(Box::new(o.clone())), &Some(Box::new(n.clone()))), Dir::Same);
    let fewer = VenueSpec { programs: vec!["b.near/y".into()], ..o.clone() };
    assert_eq!(venue_dir(&Some(Box::new(o)), &Some(Box::new(fewer))), Dir::Narrow);
    let mut c = new_account();
    let p = |progs: Vec<&str>| json!({"venues": [{"id": PLACH, "programs": progs}]});
    let both = vec![PLACH_PROGRAM_SEED, "other.near/clmm"];
    sync_at(&mut c, &cfg(1, p(both.clone()), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, p(both), json!([])), DEP, T0 + 72 * H);
    sync_at(&mut c, &cfg(2, p(vec!["other.near/clmm", PLACH_PROGRAM_SEED]), json!([])), DEP, T0 + 73 * H);
    let d = synced();
    assert!(
        d["applied"].as_array().unwrap().is_empty() && d["pending"].as_array().unwrap().is_empty(),
        "{d}"
    );
}

/// Plan revision 21 (§3.5 `fire_terms`, §5.15 CS-I10): the off-chain `fire_terms` section (the stop
/// ladder's step widths, read by the off-chain checkers) is skipped silently: no
/// `config_item_refused`, nothing stored, not counted. C70-77: it is never a page, so no read carries it (nor
/// any other unknown section: a future page is never asked).
#[test]
fn fire_terms_section_skipped_silently() {
    let mut c = new_account();
    allocated();
    let before = platform::load();
    let s = json!({"fire_terms": {"steps_bps": [400, 800]}, "copy": {}});
    sync_at(&mut c, &cfg(1, s, json!([])), 0, T0);
    let d = synced();
    assert_eq!(d["refused"], json!([]), "{d}");
    let after = platform::load();
    // C70-77 (§2.1): a full sync records the seq of each page it read
    assert_eq!(after.pc.as_ref().unwrap().read, [1; N_PAGES]);
    let mut moved = after.clone();
    moved.ps = before.ps;
    moved.pc.as_mut().unwrap().read = before.pc.as_ref().unwrap().read;
    assert_eq!(moved, before, "only ps and the read seqs moved");
    assert_eq!(after.ps, Some(1));
}

// ======================= re-check round: the rest of the M2 class =======================

/// Restriction bodies tolerate unknown fields (a newer factory's qualifiers): the readable part
/// applies, which is at least as narrow, and one `config_fields_ignored` event names the fields.
/// An active fee restriction whose body gains a field still blocks a raise.
#[test]
fn fee_restriction_with_unknown_fields_still_blocks_a_raise() {
    let mut c = new_account();
    allocated();
    sync_at(&mut c, &cfg(2, json!({}), json!([{"at": "2", "fee": {"fee_bps": 50}}])), 0, T0);
    assert_eq!(c.get_platform_state().fee_bps, 50);
    let r = json!([{"at": "2", "fee": {"fee_bps": 50, "scope": "all"}, "by": "dao"}]);
    sync_at(&mut c, &cfg(3, json!({"fee": {"fee_bps": 100}}), r), DEP, T0 + H);
    let d = synced();
    assert_eq!(refused(&d, "restrict:fee@2"), None, "{d}");
    assert_eq!(refused(&d, "fee:fee_bps").as_deref(), Some("restricted"), "{d}");
    assert!(c.get_platform_state().pending.is_empty() && c.get_platform_state().fee_bps == 50);
    let ign = events("config_fields_ignored");
    assert_eq!(ign, vec![json!({"items": [{"item": "restrict:fee@2", "fields": ["by", "fee.scope"]}]})]);
}

/// A cosign k restriction with an extra field (also inside a key object) still holds.
#[test]
fn cosign_k_restriction_with_extra_field_holds() {
    let mut c = new_account();
    allocated();
    let keys: Vec<Value> = (1..=3u8).map(|i| json!({"idx": i, "key": key(i)})).collect();
    let s = json!({"cosign": {"relayer": {"keys": keys, "k": 1}}});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0 + 72 * H);
    let r = json!([{"at": "2", "cosign": {"k": 2, "note": "raise"}},
                   {"at": "2", "cosign": {"key": {"idx": 3, "key": key(3), "gen": 2}, "removed": true}}]);
    sync_at(&mut c, &cfg(2, s, r), DEP, T0 + 73 * H);
    let d = synced();
    assert_eq!(d["refused"].as_array().unwrap().len(), 0, "{d}");
    let (keys, k, _) = with_facts(&c, |f| eff().cosign(f));
    assert_eq!((keys.len(), k), (2, 2));
    let fields: Vec<Value> = events("config_fields_ignored")[0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["fields"].clone())
        .collect();
    assert_eq!(fields, vec![json!(["cosign.note"]), json!(["cosign.key.gen"])]);
}

/// A restriction whose required field is missing or unreadable is still refused, and the refusal
/// changes nothing: the overlay already applied for its section stays (it may be that very
/// restriction), so it never reads as a lift. Owner overrides it answered are not cleared.
#[test]
fn unreadable_restriction_keeps_the_applied_overlay() {
    let mut c = new_account();
    allocated();
    let r = json!([
        {"at": "3", "venues": {"id": DCL, "enabled": false}},
        {"at": "3", "venues": {"id": PLACH, "relayer": false}},
        {"at": "3", "cosign": {"k": 2}},
        {"at": "3", "fee": {"fee_bps": 50}},
        {"at": "3", "limits": {"name": "max_open_orders", "value": "100"}},
        {"at": "3", "relayer": {"key": key(1), "idx": 40, "refused": true}},
    ]);
    sync_at(&mut c, &cfg(3, json!({}), r), 0, T0);
    assert!(venue(&c, DCL).is_none() && limit(&c, L_MAX_OPEN_ORDERS) == 100);
    with_records(|rec| {
        let po = rec.po.get_or_insert_with(Po::default);
        po.set_venue(2, OVR_OWNER_ON);
        po.bound.push(Bound { kind: BOUND_VENUE, index: 2, seq: 3 });
    });
    let px = platform::load().px.unwrap();
    let r = json!([
        {"at": "3", "venues": {"enabled": false}},
        {"at": "3", "cosign": {"k": "2"}},
        {"at": "3", "fee": {"fee_bps": "50"}},
        {"at": "3", "limits": {"name": "max_open_orders"}},
        {"relayer": {"key": key(1), "idx": 40, "refused": true}},
    ]);
    sync_at(&mut c, &cfg(4, json!({"fee": {"fee_bps": 100}}), r), DEP, T0 + H);
    let d = synced();
    for item in
        ["restrict:venues@3", "restrict:cosign@3", "restrict:fee@3", "restrict:limits@3", "restrict:#4"]
    {
        assert_eq!(refused(&d, item).as_deref(), Some("invalid"), "{item}: {d}");
    }
    assert_eq!(refused(&d, "fee:fee_bps").as_deref(), Some("restricted"), "{d}");
    assert!(!listed(&d, "cleared", "venue:2"), "{d}");
    // re-check Nit 2: the lowest `at` kept per override kind (the relayer item's `at` is
    // unreadable: the read's seq)
    let mut px = px;
    px.kept_at = [3, 3, 4];
    px.restricted_max_at = [3, 3, 4];
    // 5d nit a: the relayer item's unreadable `at` counts at the seq that first kept it
    px.kept_unread_at = [0, 0, 4];
    assert_eq!(platform::load().px.unwrap(), px, "the overlay stays as applied");
    assert!(venue(&c, DCL).is_none() && limit(&c, L_MAX_OPEN_ORDERS) == 100);
    assert_eq!(with_facts(&c, |f| eff().cosign(f)).1, 2);
    assert!(c.get_platform_state().pending.is_empty() && c.get_platform_state().fee_bps == 50);
    assert_eq!(platform::load().po.unwrap().venue(2), OVR_OWNER_ON);
    // a readable set again: the lift applies, and nothing is kept any more
    sync_at(&mut c, &cfg(5, json!({}), json!([])), 0, T0 + 2 * H);
    assert!(venue(&c, DCL).is_some() && limit(&c, L_MAX_OPEN_ORDERS) == 256);
    assert_eq!(platform::load().px.unwrap().kept_at, [0, 0, 0]);
    assert_eq!(platform::load().px.unwrap().restricted_max_at, [0, 0, 0]);
}

/// A publication with one misspelled (unknown) limit name doesn't move the limits it leaves out:
/// the reader can't trust that set is complete, so the omitted one keeps its applied value.
#[test]
fn misspelled_limit_keeps_omitted_limits() {
    let mut c = new_account();
    let s = json!({"limits": {"max_open_orders": "100", "sweep_batch": "20"}});
    sync_at(&mut c, &cfg(1, s, json!([])), DEP, T0);
    assert_eq!((limit(&c, L_MAX_OPEN_ORDERS), limit(&c, L_SWEEP_BATCH)), (100, 20));
    let s = json!({"limits": {"max_open_order": "100", "sweep_batch": "20"}});
    sync_at(&mut c, &cfg(2, s.clone(), json!([])), DEP, T0 + H);
    let d = synced();
    assert_eq!(refused(&d, "limits:max_open_order").as_deref(), Some("unknown_limit"));
    assert!(d["pending"].as_array().unwrap().is_empty(), "{d}");
    sync_at(&mut c, &cfg(2, s, json!([])), DEP, T0 + 80 * H);
    assert_eq!(limit(&c, L_MAX_OPEN_ORDERS), 100);
}

// ======================= second re-check (2026-10-05): 2 Minor, 5 Nit =======================

/// Minor 1 (R9, reviewer probe P1): a skipped fee atom (published over the creation fee) still
/// loses its pending raise under a fee restriction; after the lift the raise waits a fresh 30 days.
#[test]
fn skipped_fee_raise_dropped_under_restriction() {
    let mut c = new_account();
    allocated();
    sync_at(&mut c, &cfg(1, json!({"fee": {"fee_bps": 50}}), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(2, json!({"fee": {"fee_bps": 100}}), json!([])), DEP, T0 + H);
    assert!(pending_eta(&c, "fee:fee_bps").is_some(), "raise pends 30 d");
    let r = json!([{"at": "3", "fee": {"fee_bps": 50}}]);
    sync_at(&mut c, &cfg(3, json!({"fee": {"fee_bps": 101}}), r), DEP, T0 + 2 * H);
    let d = synced();
    assert_eq!(refused(&d, "fee:fee_bps").as_deref(), Some("over_ceiling"), "{d}");
    assert!(listed(&d, "dropped", "fee:fee_bps") && pending_eta(&c, "fee:fee_bps").is_none(), "{d}");
    sync_at(&mut c, &cfg(4, json!({"fee": {"fee_bps": 100}}), json!([])), DEP, T0 + 31 * DAY);
    assert_eq!(c.get_platform_state().fee_bps, 50, "the lift never raises it at once");
    assert_eq!(pending_eta(&c, "fee:fee_bps"), Some(T0 + 61 * DAY), "a fresh 30 days");
}

/// Minor 1 (S6, probe P2): an atom kept only because its section had an unreadable item keeps its applied value; a
/// pending entry (one left by older code) can't be confirmed as still published: dropped, so it never applies at its
/// old eta.
#[test]
fn keep_absent_drops_the_pending_entry() {
    let mut c = new_account();
    sync_at(&mut c, &cfg(1, json!({"venues": [overlay_venue("pool.near", 0)]}), json!([])), DEP, T0);
    assert!(venue(&c, "pool.near").is_some(), "T2: at once");
    let k = ItemKey::new(S_VENUES, 0, "other.near");
    with_records(|r| r.pq.items.push(Pending { key: k, hash: [0; 32], eta: T0 + 72 * H }));
    sync_at(
        &mut c,
        &cfg(2, json!({"venues": [{"idx": 1, "family": "RheaClassic"}]}), json!([])),
        DEP,
        T0 + H,
    );
    let d = synced();
    assert!(venue(&c, "pool.near").is_some(), "kept: its section had an unreadable item: {d}");
    assert!(c.get_platform_state().pending.is_empty(), "{d}");
}

/// Minor 1 (F3/F2, probe P6): follow off drops a skipped atom's pending entry too (one left by older code); follow
/// back on, it applies at the next sync (T2).
#[test]
fn follow_off_drops_a_skipped_pending_entry() {
    let mut c = new_account();
    allocated();
    let k = ItemKey::new(S_LIMITS, L_SWEEP_BATCH as u8, "");
    with_records(|r| r.pq.items.push(Pending { key: k, hash: [0; 32], eta: T0 + 72 * H }));
    assert!(pending_eta(&c, "limits:sweep_batch").is_some());
    with_records(|r| r.po.get_or_insert_with(Po::default).follow = false);
    let typo = json!({"limits": {"sweep_batchh": "64"}});
    sync_at(&mut c, &cfg(2, typo, json!([])), DEP, T0 + H);
    let d = synced();
    assert!(listed(&d, "dropped", "limits:sweep_batch"), "{d}");
    // a key refused by its value (identity known) with follow off: dropped as well
    let k = ItemKey::new(S_LIMITS, L_SWEEP_BATCH as u8, "");
    with_records(|r| r.pq.items.push(Pending { key: k, hash: [0; 32], eta: T0 }));
    sync_at(&mut c, &cfg(3, json!({"limits": {"sweep_batch": "999"}}), json!([])), DEP, T0 + 2 * H);
    assert!(listed(&synced(), "dropped", "limits:sweep_batch"));
    assert!(c.get_platform_state().pending.is_empty());
    with_records(|r| r.po.get_or_insert_with(Po::default).follow = true);
    sync_at(&mut c, &cfg(4, json!({"limits": {"sweep_batch": "64"}}), json!([])), DEP, T0 + 73 * H);
    assert_eq!(limit(&c, L_SWEEP_BATCH), 64, "follow back on: at the next sync");
    assert!(c.get_platform_state().pending.is_empty());
}

/// Minor 2 (probe P3): a readable cosign section without a `relayer` role (a misspelled role)
/// keeps the role's keys and k as applied, instead of removing every platform-added watcher key.
/// Removing them all stays expressible (`"relayer": {"keys": [], "k": 1}`), and a future role
/// next to `relayer` changes nothing.
#[test]
fn misspelled_cosign_role_keeps_the_relayer_role() {
    let mut c = new_account();
    allocated();
    let keys: Vec<Value> = (1..=3u8).map(|i| json!({"idx": i, "key": key(i)})).collect();
    let s = json!({"cosign": {"relayer": {"keys": keys, "k": 2}}});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s, json!([])), DEP, T0 + 72 * H);
    let before = with_facts(&c, |f| eff().cosign(f));
    assert_eq!((before.0.len(), before.1), (3, 2));
    sync_at(
        &mut c,
        &cfg(2, json!({"cosign": {"relayr": {"keys": keys, "k": 2}}}), json!([])),
        DEP,
        T0 + 73 * H,
    );
    let d = synced();
    assert_eq!(refused(&d, "cosign:relayr").as_deref(), Some("unknown_role"));
    assert!(
        d["applied"].as_array().unwrap().is_empty() && d["pending"].as_array().unwrap().is_empty(),
        "{d}"
    );
    assert_eq!(with_facts(&c, |f| eff().cosign(f)), before);
    let s = json!({"cosign": {"relayer": {"keys": keys, "k": 2}, "copy": {"keys": [], "k": 1}}});
    sync_at(&mut c, &cfg(3, s, json!([])), DEP, T0 + 74 * H);
    assert_eq!(with_facts(&c, |f| eff().cosign(f)), before, "a future role beside it: nothing");
    sync_at(
        &mut c,
        &cfg(4, json!({"cosign": {"relayer": {"keys": [], "k": 1}}}), json!([])),
        DEP,
        T0 + 75 * H,
    );
    assert!(with_facts(&c, |f| eff().cosign(f)).0.is_empty(), "remove all: still expressible");
}

/// Nit 1 (FR1, probe P4): `sections` and `restrict` are required: a read missing either is refused
/// whole and changes nothing (a read without `restrict` lifted every restriction).
#[test]
fn read_without_restrict_or_sections_changes_nothing() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "1", "venues": {"id": DCL, "enabled": false}}]);
    sync_at(&mut c, &cfg(1, json!({}), r), 0, T0);
    let before = platform::load();
    for raw in [json!({"seq": "2", "sections": {}}), json!({"seq": "2", "restrict": []})] {
        sync_at(&mut c, raw.to_string().as_bytes(), 0, T0 + H);
        assert_eq!(sync_refused().as_deref(), Some("bad_json"), "{raw}");
        assert_eq!(platform::load(), before);
        assert!(venue(&c, DCL).is_none());
    }
}

/// Nit 2 (probe P5): a key item whose key is readable but which fails the strict shape (an extra
/// field) is refused alone, keeping that key; it doesn't hold back the section's removals by
/// omission (key(1), left out, is removed).
#[test]
fn key_item_with_extra_field_refused_alone() {
    let mut c = new_account();
    let s = json!({"relayer": {"keys": [{"idx": 40, "key": key(1)}, {"idx": 41, "key": key(2)}]}});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s, json!([])), DEP, T0 + 72 * H);
    let s = json!({"relayer": {"keys": [{"idx": 41, "key": key(2), "gen": 2}]}});
    sync_at(&mut c, &cfg(2, s, json!([])), DEP, T0 + 73 * H);
    let d = synced();
    assert_eq!(refused(&d, &format!("relayer:{}", key(2))).as_deref(), Some("invalid"), "{d}");
    assert!(with_facts(&c, |f| eff().relayer_approved(&key(1), f)).is_none(), "removed by omission");
    assert_eq!(with_facts(&c, |f| eff().relayer_approved(&key(2), f)), Some(41), "refused alone: kept");
}

/// Nit 3: a venues restriction that carries unknown fields and no effect this code knows fails
/// closed (the venue off, as an overflow); one with a known effect applies only that effect.
#[test]
fn venue_restriction_with_only_unknown_effects_switches_it_off() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "2", "venues": {"id": DCL, "max_gas_tgas_v2": 180}},
                   {"at": "2", "venues": {"id": RHEA, "relayer": false, "new_cap": 5}}]);
    sync_at(&mut c, &cfg(2, json!({}), r), 0, T0);
    assert!(venue(&c, DCL).is_none(), "no known effect: off");
    let v = venue(&c, RHEA).unwrap();
    assert!(!v.relayer && v.enabled, "a known effect: that one only");
    let items: Vec<Value> = events("config_fields_ignored")[0]["items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 2);
}

/// Nit 4a (M11): an owner allow-override with no bound (it answered only a section switch-off, so
/// restricted_at_seq 0) is superseded by any restriction of its target, for venues, features and
/// relayer slots alike; the owner can override again, bound to that restriction.
#[test]
fn unbound_owner_override_superseded_by_a_restriction() {
    let mut c = new_account();
    allocated();
    let s = json!({"venues": [{"id": PLACH, "enabled": false}], "features": {"off": [1]}});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    assert!(venue(&c, PLACH).is_none());
    with_records(|r| {
        let po = r.po.get_or_insert_with(Po::default);
        po.set_venue(2, OVR_OWNER_ON);
        po.set_feature(1, OVR_OWNER_ON);
        po.set_relayer(40, OVR_OWNER_ON);
    });
    sync_at(&mut c, &cfg(2, s.clone(), json!([])), DEP, T0 + 1);
    assert!(venue(&c, PLACH).is_some(), "the owner overrides the section's switch-off");
    let r = json!([{"at": "3", "venues": {"id": PLACH, "enabled": false}},
                   {"at": "3", "features": {"bit": 1, "on": false}},
                   {"at": "3", "relayer": {"key": key(1), "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(3, s, r), DEP, T0 + 2);
    let d = synced();
    for t in ["venue:2", "feature:1", "relayer:40"] {
        assert!(listed(&d, "superseded", t), "{t}: {d}");
    }
    assert!(venue(&c, PLACH).is_none());
    assert!(!c.get_platform_state().features_on.contains(&"CHAIN_ORDERS".to_string()));
    assert!(eff().key_refused(40));
}

/// Nit 4d: a `clear_oneclick` consent on an owner `1c` this code can't decode clears it (the
/// record is removed), as it does a readable one; it never reports applied and leaves it.
#[test]
fn clear_oneclick_consent_clears_an_undecodable_own_config() {
    let mut c = new_account();
    allocated();
    env::storage_write(crate::intents::K_ONECLICK, &[1, 2, 3]);
    let oc = json!({"keys": [{"idx": 4, "key": key(4)}], "max_slippage_bps": 150, "max_loss_bps": 50});
    platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: section_hash(&oc),
        explicit: false,
        clear_oneclick: true,
    });
    sync_at(&mut c, &cfg(1, json!({"oneclick": oc}), json!([])), 0, T0);
    assert!(listed(&synced(), "consents_applied", "oneclick"));
    assert!(!env::storage_has_key(crate::intents::K_ONECLICK), "the clear removed it");
    assert_eq!(c.get_platform_state().oneclick.keys, vec![key(4)]);
}

/// Fix-only re-check nit: a refused widening form (a flag set true) with an unknown field is
/// `not_narrowing` and changes nothing; the fail-closed fallback is only for a body that names
/// no known field besides `id`.
#[test]
fn refused_widening_form_with_unknown_field_changes_nothing() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "2", "venues": {"id": RHEA, "enabled": true, "reason": "re-enable"}}]);
    sync_at(&mut c, &cfg(2, json!({}), r), 0, T0);
    let d = synced();
    assert_eq!(refused(&d, &format!("restrict:venues:{RHEA}@2")).as_deref(), Some("not_narrowing"), "{d}");
    assert!(venue(&c, RHEA).is_some(), "the venue stays on");
    assert_eq!(platform::load().px.unwrap(), Px::empty(18 * NEAR / 1_000), "nothing in the overlay");
}

/// The same rule with an empty `programs_removed`: a known field named, so no fallback.
#[test]
fn venue_restriction_naming_an_empty_known_field_changes_nothing() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "2", "venues": {"id": PLACH, "programs_removed": [], "scope": "all"}}]);
    sync_at(&mut c, &cfg(2, json!({}), r), 0, T0);
    assert!(venue(&c, PLACH).is_some());
}

// ======================= 5c: owner and device controls =======================
//
// Plan §3.2 (who can change what), §3.3 "Owner and device controls" and "Owner consent that rides
// in a signature" (`oa`), §5.15 configuration 4; checklist rows F1-F20, C5-C9.

/// A context with headroom: the mocked VM resets `storage_usage` per context while raw storage
/// persists, so a removal of a record written in an earlier context needs room under it.
fn at5c(pred: &str, deposit: u128, now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .block_timestamp(now)
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
}

pub(super) fn as_owner(now: u64) {
    at5c("owner.near", 1, now);
}

/// "ok", or the panic code.
fn run<F: FnOnce()>(f: F) -> String {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(()) => "ok".into(),
        Err(e) => {
            let m = e
                .downcast_ref::<String>()
                .cloned()
                .or(e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            match m.split_once("panic_msg: \"") {
                Some((_, rest)) => rest.split('"').next().unwrap_or_default().to_string(),
                None => m,
            }
        }
    }
}

/// A device `execute` (predecessor = signer = self, a device key) at `now`.
fn dev(c: &mut TradingAccount, ops: Vec<Op>, now: u64) -> String {
    at5c(me().as_str(), 0, now);
    run(|| c.execute(ops, format!("c{now}"), U64(now + 60 * NS_PER_SEC), U128(0)))
}

fn names(v: &[&str]) -> Option<Vec<String>> {
    Some(v.iter().map(|s| s.to_string()).collect())
}

fn veto_items(v: &[&str]) -> Op {
    Op::VetoConfig { items: names(v), all: None }
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// A widening limit, an overlay venue and a fee raise, published. Follow on (C70-22, no waits): the limit and the
/// venue apply at the sync that reads them; only the raise pends (T3's 30-day notice), the one thing a device veto
/// can still stop. Call `fee_raise_pending` first: the raise is a raise only over a lowered fee.
fn two_widenings(seq: u64) -> Vec<u8> {
    cfg(
        seq,
        json!({"limits": {"sweep_batch": "64"}, "venues": [overlay_venue("pool.near", 0)], "fee": {"fee_bps": 80}}),
        json!([]),
    )
}

/// The fee lowered to 50 (seq 1), then `two_widenings(2)` read at `now`: the limit and the venue applied, the raise
/// to 80 pending until `now` + 30 days.
fn fee_raise_pending(c: &mut TradingAccount, now: u64) {
    sync_at(c, &cfg(1, json!({"fee": {"fee_bps": 50}}), json!([])), DEP, now);
    sync_at(c, &two_widenings(2), DEP, now);
    assert_eq!((limit(c, L_SWEEP_BATCH), venue(c, "pool.near").is_some()), (64, true), "applied at once");
    assert_eq!(pending_items(c), vec!["fee:fee_bps".to_string()]);
}

fn pending_items(c: &TradingAccount) -> Vec<String> {
    sorted(c.get_platform_state().pending.into_iter().map(|p| p.item).collect())
}

/// F9: the device's `VetoConfig{items}` drops the named pending item at once and records its
/// identity in `pv`; past its eta the vetoed item never applies. With no waits (C70-22) the only
/// item that pends is a fee raise (T3): a widening already applied isn't pending, so the device's
/// veto skips it (its tools there are follow off and DisableVenue). Names it can't read, and
/// owner-accept items (they never pend), are refused whole.
#[test]
fn device_veto_by_identity() {
    let mut c = new_account();
    fee_raise_pending(&mut c, T0);
    assert_eq!(dev(&mut c, vec![veto_items(&["fee:fee_bps", "limits:sweep_batch"])], T0 + 1), "ok");
    let st = c.get_platform_state();
    assert_eq!(st.vetoes, vec!["fee:fee_bps".to_string()]);
    assert!(pending_items(&c).is_empty());
    let e = events("config_vetoed");
    assert_eq!(
        e[0],
        json!({"items": ["fee:fee_bps"], "dropped": ["fee:fee_bps"], "by": "device", "skipped": ["limits:sweep_batch"]})
    );
    sync_at(&mut c, &two_widenings(3), DEP, T0 + 31 * DAY);
    assert_eq!(c.get_platform_state().fee_bps, 50, "the vetoed identity never applies");
    assert!(c.get_platform_state().pending.is_empty(), "nor pends again");
    assert_eq!(
        (limit(&c, L_SWEEP_BATCH), venue(&c, "pool.near").is_some()),
        (64, true),
        "the others stay applied"
    );
    for bad in
        ["limits:nope", "oneclick:x", "home:eth", "venues:", "venues:Bad!", "relayer:notakey", "fee:x", "x"]
    {
        assert_eq!(
            dev(&mut c, vec![veto_items(&["limits:max_open_orders", bad])], T0 + 74 * H),
            "E_CONFIG_ITEM",
            "{bad}"
        );
    }
    assert_eq!(c.get_platform_state().vetoes, vec!["fee:fee_bps".to_string()], "nothing changed");
    // every identity form the views name round-trips
    let all = [
        format!("venues:{RHEA}"),
        "taxed:pad.near:Nearly".to_string(),
        "limits:max_open_orders".to_string(),
        "features:CHAIN_ORDERS".to_string(),
        "fee:fee_bps".to_string(),
        "fee:recipient".to_string(),
        format!("fee:key:{}", key(3)),
        format!("relayer:{}", key(4)),
        format!("cosign:relayer:{}", key(5)),
        "cosign:relayer:k".to_string(),
        "cosign:relayer:on".to_string(),
        "cosign:max_age".to_string(),
    ];
    // vetoes ahead of publication are the owner's (review Minor 3)
    as_owner(T0 + 75 * H);
    c.owner_veto_config(Some(all.to_vec()), None);
    assert_eq!(sorted(c.get_platform_state().vetoes), sorted(all.to_vec()), "fee:fee_bps once");
}

/// F10: `VetoConfig{all}` vetoes every pending item by identity (with no waits, the fee raise:
/// the applied widenings aren't pending and aren't vetoed); exactly one of `items` / `all`.
#[test]
fn veto_all() {
    let mut c = new_account();
    fee_raise_pending(&mut c, T0);
    assert_eq!(dev(&mut c, vec![Op::VetoConfig { items: None, all: Some(true) }], T0 + 1), "ok");
    let st = c.get_platform_state();
    assert!(st.pending.is_empty());
    assert_eq!(st.vetoes, vec!["fee:fee_bps".to_string()]);
    sync_at(&mut c, &two_widenings(3), DEP, T0 + 31 * DAY);
    assert!(c.get_platform_state().pending.is_empty());
    assert_eq!(c.get_platform_state().fee_bps, 50, "the raise never applies");
    assert_eq!((limit(&c, L_SWEEP_BATCH), venue(&c, "pool.near").is_some()), (64, true));
    for (items, all) in [
        (None, None),
        (Some(vec![]), None),
        (names(&["limits:sweep_batch"]), Some(true)),
        (None, Some(false)),
    ] {
        assert_eq!(dev(&mut c, vec![Op::VetoConfig { items, all }], T0 + 74 * H), "E_CONFIG_ITEMS");
    }
}

/// F13: only the owner lifts a veto. The device has no lift (its `VetoConfig` only adds), and the
/// owner door refuses it.
#[test]
fn device_cannot_lift_veto() {
    let mut c = new_account();
    as_owner(T0);
    c.owner_veto_config(names(&["limits:sweep_batch"]), None);
    for dep in [0, 1] {
        at5c(me().as_str(), dep, T0 + 1);
        assert_eq!(run(|| c.owner_lift_veto(None, Some(true))), "E_NOT_OWNER");
    }
    assert_eq!(c.get_platform_state().vetoes, vec!["limits:sweep_batch".to_string()]);
}

/// F14 (extends v160 r2_03_device_veto_works_past_the_daily_cap): an execute of restrict-only
/// controls only is a safety action: past the daily cap it is charged and never refused. A
/// control mixed with any other op is refused (controls stand alone).
#[test]
fn veto_only_execute_past_cap() {
    let mut c = new_account();
    fee_raise_pending(&mut c, T0);
    roll_day(&mut c.day, T0 + 1);
    c.day.spent_yocto = c.caps.daily_cap_yocto.0;
    let before = c.get_day().gas_spent_yocto.0;
    assert_eq!(dev(&mut c, vec![Op::VetoConfig { items: None, all: Some(true) }], T0 + 1), "ok");
    assert!(c.get_day().gas_spent_yocto.0 > before, "charged");
    assert!(c.get_platform_state().pending.is_empty());
    let mixed = vec![veto_items(&["limits:sweep_batch"]), Op::NearDeposit { amount: U128(1) }];
    assert_eq!(dev(&mut c, mixed, T0 + 2), "E_BAD_OP");
}

/// F15: the veto set is bounded by the registry size: past it the veto is refused whole
/// (`E_VETOES_FULL`), never evicting one; re-vetoing a vetoed identity is a no-op.
#[test]
fn veto_set_bounded_through_the_doors() {
    let mut c = new_account();
    let venues = |r: std::ops::Range<usize>| Some(r.map(|i| format!("venues:v{i}.near")).collect::<Vec<_>>());
    as_owner(T0);
    c.owner_veto_config(venues(0..MAX_VETOES), None);
    assert_eq!(c.get_platform_state().vetoes.len(), MAX_VETOES);
    as_owner(T0 + 1);
    assert_eq!(run(|| c.owner_veto_config(venues(MAX_VETOES..MAX_VETOES + 1), None)), "E_VETOES_FULL");
    assert_eq!(dev(&mut c, vec![veto_items(&["venues:extra.near"])], T0 + 2), "ok", "not pending: skipped");
    assert_eq!(events("config_vetoed")[0]["skipped"], json!(["venues:extra.near"]));
    as_owner(T0 + 3);
    c.owner_veto_config(venues(0..1), None);
    let v = c.get_platform_state().vetoes;
    assert_eq!((v.len(), v[0].as_str()), (MAX_VETOES, "venues:v0.near"), "never evicted");
}

/// F4 (C6): the device may turn follow off (restrict-only, on the R2-03 path: past the daily cap
/// too); turning it on stays owner-only. Off drops the pending fee raise; while off a published
/// widening applies at no sync (with no waits, follow off is how a device stops one).
#[test]
fn device_can_only_turn_follow_off() {
    let mut c = new_account();
    fee_raise_pending(&mut c, T0);
    roll_day(&mut c.day, T0 + 1);
    c.day.spent_yocto = c.caps.daily_cap_yocto.0;
    assert_eq!(dev(&mut c, vec![Op::SetFollow { on: true }], T0 + 1), "E_RESTRICT_ONLY");
    assert!(c.get_platform_state().follow);
    assert_eq!(dev(&mut c, vec![Op::SetFollow { on: false }], T0 + 2), "ok");
    let st = c.get_platform_state();
    assert!(!st.follow && st.pending.is_empty());
    let e = &events("follow_set")[0];
    assert_eq!((e["on"].clone(), e["by"].clone()), (json!(false), json!("device")));
    assert_eq!(e["dropped"], json!(["fee:fee_bps"]));
    assert_eq!(dev(&mut c, vec![Op::SetFollow { on: true }], T0 + 3), "E_RESTRICT_ONLY");
    assert!(!c.get_platform_state().follow);
    // a sync while off lists the widenings as available only: none applies, none pends
    let more = json!({"limits": {"sweep_batch": "70"}, "venues": [overlay_venue("pool.near", 0), overlay_venue("pool2.near", 1)],
        "fee": {"fee_bps": 80}});
    sync_at(&mut c, &cfg(3, more.clone(), json!([])), DEP, T0 + 4);
    sync_at(&mut c, &cfg(4, more, json!([])), DEP, T0 + 31 * DAY);
    let st = c.get_platform_state();
    assert!(st.pending.is_empty() && st.fee_bps == 50);
    assert_eq!((limit(&c, L_SWEEP_BATCH), venue(&c, "pool2.near").is_none()), (64, true));
    as_owner(T0 + 31 * DAY + 1);
    c.owner_set_follow(true);
    assert!(c.get_platform_state().follow);
    assert_eq!(events("follow_set")[0]["by"], "owner");
}

fn venue_ovr(id: &str, off: bool) -> Op {
    Op::DisableVenue { id: a(id), off }
}

pub(super) fn po_now() -> Po {
    platform::load().po.unwrap_or_default()
}

/// F16 (C7): the device's `DisableVenue` is instant and restrict-only, on the R2-03 path; it may
/// set its own switch-off back to `Platform`, never enable a venue the platform has off, and never
/// lift (or downgrade) an owner's switch-off.
#[test]
fn device_disable_and_back_to_platform() {
    let mut c = new_account();
    allocated();
    let off = json!([{"at": "2", "venues": {"id": DCL, "enabled": false}}]);
    sync_at(&mut c, &cfg(2, json!({}), off), 0, T0);
    roll_day(&mut c.day, T0 + 1);
    c.day.spent_yocto = c.caps.daily_cap_yocto.0;
    assert_eq!(dev(&mut c, vec![venue_ovr(RHEA, true)], T0 + 1), "ok", "past the daily cap too");
    assert!(venue(&c, RHEA).is_none());
    assert_eq!(po_now().venue(0), OVR_DEVICE_OFF);
    let e = &events("config_override_set")[0];
    assert_eq!(
        e,
        &json!({"target": format!("venue:{RHEA}"), "index": 0, "state": "device_off", "by": "device", "bound_seq": null})
    );
    assert_eq!(dev(&mut c, vec![venue_ovr(RHEA, false)], T0 + 2), "ok");
    assert!(venue(&c, RHEA).is_some() && po_now().venue(0) == OVR_PLATFORM);
    // the platform's switch-off: back to Platform enables nothing
    assert_eq!(dev(&mut c, vec![venue_ovr(DCL, false)], T0 + 3), "ok");
    assert!(venue(&c, DCL).is_none());
    // the owner's switch-off: the device can neither lift nor downgrade it
    as_owner(T0 + 4);
    c.owner_venue_override(a(PLACH), OverrideState::Disabled, None);
    assert_eq!(dev(&mut c, vec![venue_ovr(PLACH, false)], T0 + 5), "E_OWNER_OVERRIDE");
    assert_eq!(dev(&mut c, vec![venue_ovr(PLACH, true)], T0 + 6), "ok");
    assert_eq!(po_now().venue(2), OVR_OWNER_OFF, "kept the owner's");
    assert_eq!(dev(&mut c, vec![venue_ovr(PLACH, false)], T0 + 7), "E_OWNER_OVERRIDE");
    assert!(venue(&c, PLACH).is_none());
    // an owner's allow is not the device's either (it may switch the venue off over it)
    as_owner(T0 + 8);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(u64::MAX)));
    assert_eq!(dev(&mut c, vec![venue_ovr(DCL, false)], T0 + 9), "E_OWNER_OVERRIDE");
    assert_eq!(dev(&mut c, vec![venue_ovr(DCL, true)], T0 + 10), "ok");
    assert!(venue(&c, DCL).is_none() && po_now().bound.is_empty());
    assert_eq!(dev(&mut c, vec![venue_ovr("nope.near", true)], T0 + 11), "E_UNKNOWN_VENUE");
}

/// Owner overrides: three states each (C5, C7, F6): `Enabled` answers every switch-off of the
/// venue (the four flags, as built 8), `Disabled` switches it off, `Platform` returns to the
/// platform's state, the device's switch-off included.
#[test]
fn owner_venue_override_states() {
    let mut c = new_account();
    allocated();
    let off = json!([{"at": "2", "venues": {"id": PLACH, "relayer": false, "orderable": false, "chain_leg": false}}]);
    sync_at(&mut c, &cfg(2, json!({}), off), 0, T0);
    as_owner(T0 + 1);
    c.owner_venue_override(a(PLACH), OverrideState::Enabled, Some(U64(u64::MAX)));
    let v = venue(&c, PLACH).unwrap();
    assert!(v.enabled && v.relayer && v.orderable && v.chain_leg, "all four flags");
    let st = c.get_platform_state();
    assert_eq!((st.overrides[0].state.as_str(), st.overrides[0].bound_seq), ("owner_on", Some(U64(2))));
    as_owner(T0 + 2);
    c.owner_venue_override(a(PLACH), OverrideState::Disabled, None);
    assert!(venue(&c, PLACH).is_none() && po_now().bound.is_empty());
    as_owner(T0 + 3);
    c.owner_venue_override(a(PLACH), OverrideState::Platform, None);
    assert!(!venue(&c, PLACH).unwrap().relayer, "back to the platform's state");
    assert_eq!(dev(&mut c, vec![venue_ovr(RHEA, true)], T0 + 4), "ok");
    as_owner(T0 + 5);
    c.owner_venue_override(a(RHEA), OverrideState::Platform, None);
    assert!(venue(&c, RHEA).is_some(), "the owner clears a device's switch-off");
    as_owner(T0 + 6);
    assert_eq!(
        run(|| c.owner_venue_override(a("nope.near"), OverrideState::Enabled, Some(U64(u64::MAX)))),
        "E_UNKNOWN_VENUE"
    );
    // only the owner
    at5c(me().as_str(), 1, T0 + 7);
    assert_eq!(
        run(|| c.owner_venue_override(a(RHEA), OverrideState::Enabled, Some(U64(u64::MAX)))),
        "E_NOT_OWNER"
    );
}

/// Review Major 1 (M11), as built 5c duty: an allow binds the seq the owner's screen read
/// (`get_platform_state().seq`), capped at `ps`, so a caller's `u64::MAX` can't defeat M11; the
/// seq is required on an allow; an allow of a target with no active restriction (a section
/// switch-off) is unbound, so any restriction of it supersedes it; a restriction no newer than the
/// bound keeps it, a newer one supersedes it, a lift clears it.
#[test]
fn override_bound_seq_from_the_read() {
    let mut c = new_account();
    allocated();
    let off = |at: &str| json!({"at": at, "venues": {"id": DCL, "enabled": false}});
    sync_at(&mut c, &cfg(3, json!({}), json!([off("3")])), 0, T0);
    // unrelated publications move ps past the restriction's seq
    sync_at(&mut c, &cfg(7, json!({}), json!([off("3")])), 0, T0 + 1);
    as_owner(T0 + 2);
    assert_eq!(run(|| c.owner_venue_override(a(DCL), OverrideState::Enabled, None)), "E_OVERRIDE_SEQ");
    as_owner(T0 + 2);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(u64::MAX)));
    assert_eq!(po_now().bound, vec![Bound { kind: BOUND_VENUE, index: 1, seq: 7 }], "capped at ps");
    assert_eq!(events("config_override_set")[0]["bound_seq"], "7");
    assert!(get_created_receipts().is_empty(), "a seq at or above ps starts no sync");
    sync_at(&mut c, &cfg(8, json!({}), json!([off("3")])), 0, T0 + 3);
    assert!(venue(&c, DCL).is_some(), "the restriction it answered still stands: kept");
    sync_at(&mut c, &cfg(9, json!({}), json!([off("3"), off("9")])), 0, T0 + 4);
    assert!(listed(&synced(), "superseded", "venue:1") && venue(&c, DCL).is_none());
    // a section switch-off: unbound
    sync_at(&mut c, &cfg(10, json!({"venues": [{"id": PLACH, "enabled": false}]}), json!([])), DEP, T0 + 5);
    as_owner(T0 + 6);
    c.owner_venue_override(a(PLACH), OverrideState::Enabled, Some(U64(10)));
    assert!(po_now().bound.is_empty() && venue(&c, PLACH).is_some());
    let r = json!([{"at": "11", "venues": {"id": PLACH, "chain_leg": false}}]);
    sync_at(&mut c, &cfg(11, json!({"venues": [{"id": PLACH, "enabled": false}]}), r), DEP, T0 + 7);
    assert!(listed(&synced(), "superseded", "venue:2"));
}

/// Review Major 1 / third pass Minor (the race, both doors): DCL paused at seq 10; the owner
/// signs an allow having read seq 10; ops escalate to "hacked" with `supersede` at seq 12 and the
/// account syncs before the owner's call lands. The account holds a restriction of that kind newer
/// than the owner's read (`px.restricted_max_at`), so the allow is refused at the door
/// (`config_override_refused{stale}`), nothing changes, no sync is needed, and the call succeeds:
/// the app re-reads and re-signs. The seq stays required.
#[test]
fn review_m11_escalation_race() {
    let mut c = new_account();
    allocated();
    let off = |at: &str| json!([{"at": at, "venues": {"id": DCL, "enabled": false}}]);
    sync_at(&mut c, &cfg(10, json!({}), off("10")), 0, T0);
    sync_at(&mut c, &cfg(12, json!({}), off("12")), 0, T0 + 1);
    assert_eq!(platform::load().px.unwrap().restricted_max_at, [12, 0, 0]);
    as_owner(T0 + 2);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(10)));
    let stale =
        json!({"target": format!("venue:{DCL}"), "reason": "stale", "seen": "10", "restricted_at": "12"});
    assert_eq!(events("config_override_refused"), vec![stale.clone()]);
    assert!(events("config_override_set").is_empty() && events("config_owner_sync").is_empty());
    assert!(get_created_receipts().is_empty(), "no sync");
    assert!(platform::load().po.is_none() && venue(&c, DCL).is_none(), "nothing changed");
    // the signed door: the same refusal, and the call goes on with its other ops
    let s = Signer::secp256k1("o-k1");
    let mut c = signed_ta(&s);
    allocated();
    sync_at(&mut c, &cfg(10, json!({}), off("10")), 0, T0);
    sync_at(&mut c, &cfg(12, json!({}), off("12")), 0, T0 + 1);
    let op = json!({"op": "venue_override", "id": DCL, "state": "Enabled", "seq": "10"});
    let follow = json!({"op": "set_follow", "on": false});
    assert_eq!(relay(&mut c, signed(&s, json!([op, follow]), T0 + 2, 1), T0 + 2), "ok");
    assert_eq!(events("config_override_refused"), vec![stale]);
    assert!(!c.get_platform_state().follow, "the other op landed");
    assert!(po_now().bound.is_empty() && venue(&c, DCL).is_none());
    let op = json!({"op": "venue_override", "id": DCL, "state": "Enabled"});
    assert_eq!(relay(&mut c, signed(&s, json!([op]), T0 + 3, 2), T0 + 3), "E_OVERRIDE_SEQ");
}

/// Third pass Minor, the reviewer's scenario: the end-of-call sync can't fit (a predecessor call
/// at 30 TGas), so before this fix the allow at seq 10 took effect at once against the escalation
/// at 12 the owner never saw. Now it is refused at the door; DCL stays off.
#[test]
fn review3_skipped_sync_leaves_allow_in_force() {
    let mut c = new_account();
    allocated();
    let off = |at: &str| json!([{"at": at, "venues": {"id": DCL, "enabled": false}}]);
    sync_at(&mut c, &cfg(10, json!({}), off("10")), 0, T0);
    sync_at(&mut c, &cfg(12, json!({}), off("12")), 0, T0 + 1);
    owner_args(T0 + 2, json!({"id": DCL, "state": "Enabled", "seq": "10"}), 20 * NEAR, 30);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(10)));
    assert_eq!(events("config_override_refused")[0]["reason"], "stale");
    assert!(venue(&c, DCL).is_none(), "DCL still off");
    assert_eq!(po_now().venue(1), OVR_PLATFORM);
}

/// Third pass Minor, tests 3-5: a fresh read (`seq = ps`) always binds; a restriction the account
/// hasn't synced yet supersedes the allow at the next sync; and the accepted over-refusal, named:
/// a newer restriction on a *different* venue refuses this allow too (`stale`), since the account
/// keeps one `restricted_at` per kind, not per target.
#[test]
fn stale_allow_refusal_per_kind() {
    let mut c = new_account();
    allocated();
    let r = |items: &[(&str, &str)]| {
        json!(items
            .iter()
            .map(|(id, at)| json!({"at": at, "venues": {"id": id, "enabled": false}}))
            .collect::<Vec<_>>())
    };
    sync_at(&mut c, &cfg(12, json!({}), r(&[(DCL, "10"), (PLACH, "12")])), 0, T0);
    // over-refusal: the owner read seq 11 (DCL's restriction at 10 seen), PLACH's at 12 refuses it
    as_owner(T0 + 1);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(11)));
    let e = &events("config_override_refused")[0];
    assert_eq!((e["reason"].clone(), e["restricted_at"].clone()), (json!("stale"), json!("12")));
    assert!(venue(&c, DCL).is_none());
    // a fresh read always binds
    as_owner(T0 + 2);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(12)));
    assert_eq!(po_now().bound, vec![Bound { kind: BOUND_VENUE, index: 1, seq: 12 }]);
    assert!(venue(&c, DCL).is_some());
    // a newer restriction the account hasn't synced yet supersedes it at the next sync
    sync_at(&mut c, &cfg(13, json!({}), r(&[(DCL, "13"), (PLACH, "12")])), 0, T0 + 3);
    assert!(listed(&synced(), "superseded", "venue:1"));
    assert!(venue(&c, DCL).is_none());
    // the lift clears restricted_at with the restriction
    sync_at(&mut c, &cfg(14, json!({}), json!([])), 0, T0 + 4);
    assert_eq!(platform::load().px.unwrap().restricted_max_at, [0, 0, 0]);
}

/// As built 5c duty: at most MAX_BOUND (16) bound overrides; a 17th is refused with a named error
/// and none is evicted (an evicted bound would be silently cancelled at the next sync). Re-binding
/// a bound target, and an unbound allow, never need a new slot.
#[test]
fn max_bound_refuses_17th() {
    let mut c = new_account();
    allocated();
    with_records(|r| {
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        for i in 0..=MAX_BOUND as u8 {
            pc.atoms.push((ItemKey::new(S_RELAYER, RELAYER_ADD, &key(i + 1)), Val::Key(Some(32 + i))));
        }
        let px = r.px.as_mut().unwrap();
        for i in 0..=MAX_BOUND {
            px.refuse_key(32 + i);
        }
        r.ps = Some(5);
    });
    let pk = |i: u8| key(i + 1).parse::<PublicKey>().unwrap();
    for i in 0..MAX_BOUND as u8 {
        as_owner(T0 + i as u64);
        c.owner_relayer_override(pk(i), true, Some(U64(u64::MAX)));
    }
    let before = po_now().bound;
    assert_eq!(before.len(), MAX_BOUND);
    as_owner(T0 + 100);
    assert_eq!(
        run(|| c.owner_relayer_override(pk(MAX_BOUND as u8), true, Some(U64(u64::MAX)))),
        "E_OVERRIDE_BOUNDS_FULL"
    );
    assert!(eff().key_refused(32 + MAX_BOUND));
    assert_eq!(po_now().bound, before, "none evicted");
    as_owner(T0 + 101);
    c.owner_relayer_override(pk(0), true, Some(U64(u64::MAX)));
    as_owner(T0 + 102);
    c.owner_feature_override(F_CHAIN_ORDERS, OverrideState::Enabled, Some(U64(u64::MAX)));
    assert_eq!(po_now().bound.len(), MAX_BOUND);
    // freeing one (back to Platform) makes room
    as_owner(T0 + 103);
    c.owner_relayer_override(pk(0), false, None);
    assert!(eff().key_refused(32));
    as_owner(T0 + 104);
    c.owner_relayer_override(pk(MAX_BOUND as u8), true, Some(U64(u64::MAX)));
    assert!(!eff().key_refused(32 + MAX_BOUND));
}

/// C5 (F6): the owner overrides a feature switch-off for its account (bound to the restriction
/// it answered), or switches a feature off itself; unknown bits are refused.
#[test]
fn owner_feature_override_door() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "4", "features": {"bit": 1, "on": false}}]);
    sync_at(&mut c, &cfg(4, json!({}), r), 0, T0);
    let on = |c: &TradingAccount, n: &str| c.get_platform_state().features_on.contains(&n.to_string());
    assert!(!on(&c, "CHAIN_ORDERS"));
    as_owner(T0 + 1);
    c.owner_feature_override(F_CHAIN_ORDERS, OverrideState::Enabled, Some(U64(u64::MAX)));
    assert!(on(&c, "CHAIN_ORDERS"));
    assert_eq!(po_now().bound, vec![Bound { kind: BOUND_FEATURE, index: 1, seq: 4 }]);
    assert_eq!(events("config_override_set")[0]["target"], "feature:CHAIN_ORDERS");
    as_owner(T0 + 2);
    c.owner_feature_override(F_AUTO_UNWRAP, OverrideState::Disabled, None);
    assert!(!on(&c, "AUTO_UNWRAP"));
    for bit in [FEATURES.len() as u8, 40] {
        as_owner(T0 + 3);
        assert_eq!(
            run(|| c.owner_feature_override(bit, OverrideState::Enabled, Some(U64(u64::MAX)))),
            "E_FEATURE"
        );
    }
}

/// R3: the owner allows a platform-refused relayer key for its account (bound to the refusal),
/// and `allow: false` returns it to the platform's state; a key the account doesn't know is refused.
#[test]
fn owner_relayer_override_door() {
    let mut c = new_account();
    allocated();
    let s = json!({"relayer": {"keys": [{"idx": 40, "key": key(1)}]}});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0 + 72 * H);
    let r = json!([{"at": "2", "relayer": {"key": key(1), "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(2, s, r), DEP, T0 + 73 * H);
    assert!(eff().key_refused(40));
    let pk: PublicKey = key(1).parse().unwrap();
    as_owner(T0 + 74 * H);
    c.owner_relayer_override(pk.clone(), true, Some(U64(u64::MAX)));
    assert!(!eff().key_refused(40));
    assert_eq!(po_now().bound, vec![Bound { kind: BOUND_RELAYER, index: 40, seq: 2 }]);
    as_owner(T0 + 75 * H);
    c.owner_relayer_override(pk, false, None);
    assert!(eff().key_refused(40) && po_now().bound.is_empty());
    as_owner(T0 + 76 * H);
    assert_eq!(
        run(|| c.owner_relayer_override(key(9).parse().unwrap(), true, Some(U64(u64::MAX)))),
        "E_UNKNOWN_KEY"
    );
}

/// F18 (C9), through the doors: overrides are 2-bit fields over fixed indices, so any number of
/// them never grows `po` (no count limit; only bound allows are capped, by MAX_BOUND).
#[test]
fn overrides_through_the_doors_fixed_size() {
    let mut c = new_account();
    as_owner(T0);
    c.owner_venue_override(a(RHEA), OverrideState::Disabled, None);
    let size = env::storage_read(K_PO).unwrap().len();
    for (i, id) in [RHEA, DCL, PLACH].iter().enumerate() {
        as_owner(T0 + i as u64);
        c.owner_venue_override(a(id), OverrideState::Disabled, None);
    }
    for b in 0..FEATURES.len() as u8 {
        as_owner(T0 + 10 + b as u64);
        c.owner_feature_override(b, OverrideState::Enabled, Some(U64(u64::MAX)));
    }
    assert_eq!(env::storage_read(K_PO).unwrap().len(), size);
    assert_eq!(c.get_platform_state().overrides.len(), 3 + FEATURES.len());
}

fn b58(h: &[u8; 32]) -> String {
    near_sdk::bs58::encode(h).into_string()
}

fn accept(section: &str, h: u8) -> Value {
    json!({"section": section, "hash": b58(&[h; 32])})
}

/// A predecessor owner call whose JSON arguments are `args` (near-sdk parses its typed arguments
/// from the same input), with `balance` and `tgas`.
fn owner_args(now: u64, args: Value, balance: u128, tgas: u64) {
    let mut v = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(balance))
        .block_timestamp(now)
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(tgas))
        .build();
    v.input = args.to_string().into_bytes().into();
    testing_env!(v);
}

fn consent(section: u8, h: u8, explicit: bool) -> Consent {
    Consent { section, hash: [h; 32], explicit, clear_oneclick: false }
}

/// F5: `owner_accept_config(section, hash)` stores an explicit consent in `oa` and starts a sync
/// that carries the call's 1 yocto (so it applies fixed-slot sections only); that sync applies it.
/// Any section may be named explicitly. Below the sync's gas the consent is stored and no sync
/// starts: the owner's call never fails because of the sync.
#[test]
fn owner_accept_config_stores_and_starts_a_sync() {
    let mut c = new_account();
    allocated();
    let oc = json!({"keys": [{"idx": 0, "key": MANAGER}, {"idx": 1, "key": key(7)}],
                    "max_slippage_bps": 120, "max_loss_bps": 40});
    let h = section_hash(&oc);
    as_owner(T0);
    c.owner_accept_config("oneclick".into(), h.into(), None);
    let k = Consent { section: PG_ONECLICK, hash: h, explicit: true, clear_oneclick: false };
    assert_eq!(platform::load().oa.items, vec![k]);
    assert_eq!(
        events("config_consent_stored")[0],
        json!({"section": "oneclick", "hash": b58(&h), "explicit": true, "clear_oneclick": false})
    );
    assert_eq!(events("config_owner_sync"), vec![json!({"started": true})]);
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 2, "the factory read + the sync callback");
    assert_eq!(rs[0].receiver_id, a("tt.near"));
    match &rs[1].actions[0] {
        MockAction::FunctionCallWeight { method_name, args, .. } => {
            assert_eq!(method_name, b"on_platform_pages");
            let (dep, _, _): (U128, Vec<String>, Option<u32>) = near_sdk::borsh::from_slice(args).unwrap();
            assert_eq!(dep.0, 1, "the call's 1 yocto");
        }
        x => panic!("{x:?}"),
    }
    sync_at(&mut c, &cfg(1, json!({"oneclick": oc}), json!([])), 1, T0 + 1);
    assert!(listed(&synced(), "consents_applied", "oneclick"));
    assert_eq!(c.get_platform_state().oneclick.keys, vec![MANAGER.to_string(), key(7)]);
    assert!(platform::load().oa.items.is_empty(), "removed when applied");
    as_owner(T0 + 2);
    c.owner_accept_config("venues".into(), [1; 32].into(), None);
    assert_eq!(platform::load().oa.items, vec![consent(PG_VENUES, 1, true)], "explicit: any section");
    for (section, clear, code) in [
        ("fire_terms", None, "E_CONFIG_SECTION"),
        ("nope", None, "E_CONFIG_SECTION"),
        ("home", Some(true), "E_CONFIG_CONSENT"),
    ] {
        as_owner(T0 + 3);
        assert_eq!(run(|| c.owner_accept_config(section.into(), [2; 32].into(), clear)), code, "{section}");
    }
    owner_args(T0 + 4, json!({}), 20 * NEAR, 100);
    c.owner_accept_config("home".into(), [3; 32].into(), None);
    assert!(get_created_receipts().is_empty(), "no sync below its gas");
    assert_eq!(events("config_owner_sync"), vec![json!({"started": false})]);
    assert!(platform::load().oa.items.contains(&consent(PG_HOME, 3, true)));
    at5c(me().as_str(), 1, T0 + 5);
    assert_eq!(run(|| c.owner_accept_config("home".into(), [3; 32].into(), None)), "E_NOT_OWNER");
}

/// B5b (CTO, 27 Nov 10:52Z): a carried consent is stored only when free liquid NEAR (escrowed route fees out) pays
/// its record: with 0.01 N liquid all of it in escrow, `storage`; once the escrow is gone, stored. Red before:
/// `store_paid` compared the record's cost with `liquid_balance()` alone, so the escrow paid for it.
#[test]
fn b5b_a_carried_consent_keeps_escrow() {
    let mut c = new_account();
    let bal = 200_000 * env::storage_byte_cost().as_yoctonear() + NEAR / 100;
    crate::chain::escrow_add(NEAR / 100);
    owner_args(T0, json!({"accept": accept("cosign", 7)}), bal, 300);
    c.owner_cancel_auto_upgrade();
    assert_eq!(events("config_consent_refused").first().map(|e| e["reason"].clone()), Some(json!("storage")));
    crate::chain::escrow_sub(NEAR / 100);
    owner_args(T0 + 1, json!({"accept": accept("cosign", 8)}), bal, 300);
    c.owner_cancel_auto_upgrade();
    assert_eq!(events("config_consent_stored").len(), 1, "stored");
}

/// F8a, C8 (plan §3.3 `oa`): every predecessor owner door takes an optional carried `accept`
/// next to its own arguments, stored in `oa` synchronously after the owner checks. A carried
/// consent counts only for oneclick, home, relayer and cosign, never replaces an explicit one, and
/// never makes the owner's call fail: a refused one is named in `config_consent_refused`.
#[test]
fn carried_accept_predecessor_doors() {
    let mut c = new_account();
    let caps_j = json!({"max_trade_yocto": "3", "daily_cap_yocto": "4"});
    owner_args(T0, json!({"caps": caps_j, "accept": accept("oneclick", 1)}), 20 * NEAR, 300);
    c.owner_set_caps(caps(3, 4));
    assert_eq!(platform::load().oa.items, vec![consent(PG_ONECLICK, 1, false)]);
    assert_eq!(events("config_consent_stored")[0]["explicit"], false);
    owner_args(T0 + 1, json!({"on": false, "accept": accept("home", 2)}), 20 * NEAR, 300);
    c.owner_set_follow(false);
    owner_args(T0 + 2, json!({"accept": accept("relayer:0", 3)}), 20 * NEAR, 300);
    c.owner_cancel_auto_upgrade();
    let want =
        vec![consent(PG_ONECLICK, 1, false), consent(PG_HOME, 2, false), consent(PG_RELAYER, 3, false)];
    assert_eq!(platform::load().oa.items, want);
    let refused = |c: &mut TradingAccount, args: Value, balance: u128| {
        owner_args(T0 + 3, args, balance, 300);
        c.owner_cancel_auto_upgrade();
        events("config_consent_refused")[0].clone()
    };
    for s in ["venues", "taxed", "limits", "features", "fee"] {
        let e = refused(&mut c, json!({"accept": accept(s, 4)}), 20 * NEAR);
        assert_eq!(e, json!({"section": s, "reason": "not_carried"}));
    }
    platform::store_consent(consent(PG_ONECLICK, 5, true));
    let e = refused(&mut c, json!({"accept": accept("oneclick", 6)}), 20 * NEAR);
    assert_eq!(e["reason"], "explicit_kept");
    assert!(platform::load().oa.items.contains(&consent(PG_ONECLICK, 5, true)));
    let bad = json!({"accept": {"section": "oneclick", "hash": "not-b58"}});
    assert_eq!(refused(&mut c, bad, 20 * NEAR), json!({"section": null, "reason": "invalid"}));
    assert_eq!(refused(&mut c, json!({"accept": accept("nope", 1)}), 20 * NEAR)["reason"], "unknown_section");
    let clear = json!({"accept": {"section": "home", "hash": b58(&[1; 32]), "clear_oneclick": true}});
    assert_eq!(refused(&mut c, clear, 20 * NEAR)["reason"], "clear_not_oneclick");
    // an account that can't pay the record keeps the owner's call working
    let locked = 200_000 * env::storage_byte_cost().as_yoctonear();
    assert_eq!(refused(&mut c, json!({"accept": accept("cosign", 7)}), locked)["reason"], "storage");
    assert!(!platform::load().oa.items.iter().any(|k| k.section == S_COSIGN));
    // never before the owner checks
    let mut v = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("evil.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .build();
    v.input = json!({"accept": accept("cosign", 8)}).to_string().into_bytes().into();
    testing_env!(v);
    assert_eq!(run(|| c.owner_cancel_auto_upgrade()), "E_NOT_OWNER");
    assert!(!platform::load().oa.items.iter().any(|k| k.section == S_COSIGN));
}

/// A TA at `me()` owned by a signer-kind owner (factory 1.3.0's `owner_auth`), signatures on.
fn signed_ta(s: &Signer) -> TradingAccount {
    ctx("tt.near", 0, NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, NEAR, T0);
    TradingAccount::init(
        a(&s.owner_id()),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        vec![
            Dex { id: a(RHEA), kind: DexKind::RheaClassic },
            Dex { id: a(DCL), kind: DexKind::RheaDcl },
            Dex { id: a(PLACH), kind: DexKind::Plach },
        ],
        a("wrap.near"),
        None,
        Some(OwnerAuthInit { kind: s.kind(), home: Home::Near }),
        None,
    )
}

/// `items` (a JSON array of owner ops) signed by `s` for `me()`, deadline now + 60 s.
fn signed(s: &Signer, items: Value, now: u64, rnd: u8) -> MultiPayload {
    let dl = (now + 60 * NS_PER_SEC) / 1_000_000 * 1_000_000;
    let salt = crate::owner::owner_auth(&a(&s.owner_id())).salt;
    s.sign_ops(
        Standard::Erc191,
        &BodySpec {
            signer_id: s.owner_id(),
            verifying_contract: me().to_string(),
            deadline_ns: dl,
            nonce: owner_auth::versioned_nonce(salt, dl, [rnd; 15]),
            items_json: items.to_string(),
        },
    )
}

fn relay(c: &mut TradingAccount, mp: MultiPayload, now: u64) -> String {
    at5c("relayer.near", 0, now);
    run(|| c.owner_signed(mp))
}

/// F8b (plan §3.3 `oa`): the carried accept rides in an `owner_signed` envelope next to its ops
/// (`{"op": "accept", ...}`). It is not an op, so `Upgrade` (and `WithdrawAll`) still stand alone;
/// at most one; never alone; stored before the ops run; named by `owner_signed_check` and the
/// `owner_signed` event.
#[test]
fn carried_accept_in_signed_envelope() {
    let s = Signer::secp256k1("o-k1");
    let mut c = signed_ta(&s);
    let acc = json!({"op": "accept", "section": "oneclick", "hash": b58(&[1; 32])});
    let up = json!({"op": "upgrade", "code_hash": b58(&[2; 32])});
    let mp = signed(&s, json!([up, acc]), T0, 1);
    at5c("relayer.near", 0, T0);
    let chk = c.owner_signed_check(mp.clone());
    assert_eq!((chk.ops.len(), chk.accept.clone()), (1, Some(format!("accept oneclick {}", b58(&[1; 32])))));
    assert_eq!(relay(&mut c, mp, T0), "ok");
    assert_eq!(platform::load().oa.items, vec![consent(PG_ONECLICK, 1, false)]);
    let ev = events("owner_signed");
    assert_eq!(
        ev[0]["accept"],
        json!({"section": "oneclick", "hash": b58(&[1; 32]), "clear_oneclick": false})
    );
    assert_eq!(ev[0]["ops"].as_array().unwrap().len(), 1);
    let rot = json!({"op": "rotate_salt"});
    for (items, code) in [
        (json!([up, {"op": "set_follow", "on": false}, acc]), "E_OPS"),
        (json!([acc]), "E_OPS"),
        (json!([rot, acc, acc]), "E_PAYLOAD"),
        (json!([{"op": "rotate_salt", "accept": accept("home", 1)}]), "E_PAYLOAD"),
        (json!([rot, {"accept": accept("home", 1)}]), "E_PAYLOAD"),
    ] {
        let mp = signed(&s, items.clone(), T0 + 1, 2);
        assert_eq!(relay(&mut c, mp, T0 + 1), code, "{items}");
    }
}

/// B-04 (plan §2.2, §3.3): `owner_clear_oneclick_config` drops the owner's own 1Click config, so
/// the account follows the default again; an undecodable one is removed too; both doors.
#[test]
fn owner_clear_oneclick_config_drops_the_stored_config() {
    let mut c = new_account();
    let own = vec![key(9)];
    as_owner(T0);
    c.owner_set_oneclick_config(own.clone(), 120, None, Some(40));
    assert!(c.get_effective_oneclick_config().owner_set);
    as_owner(T0 + 1);
    c.owner_clear_oneclick_config();
    assert!(c.get_oneclick_config().is_none());
    let eff1c = c.get_effective_oneclick_config();
    assert!(!eff1c.owner_set && eff1c.config == crate::platform::oneclick_slot().config());
    let e = &events("oneclick_config_cleared")[0];
    assert_eq!(e["old"]["keys"], json!(own));
    env::storage_write(crate::intents::K_ONECLICK, &[1, 2, 3]);
    as_owner(T0 + 2);
    c.owner_clear_oneclick_config();
    assert!(!env::storage_has_key(crate::intents::K_ONECLICK));
    assert_eq!(events("oneclick_config_cleared")[0], json!({"old": null}));
    at5c(me().as_str(), 1, T0 + 3);
    assert_eq!(run(|| c.owner_clear_oneclick_config()), "E_NOT_OWNER");
    // the signed door runs the same body
    let s = Signer::secp256k1("o-k1");
    let mut c = signed_ta(&s);
    crate::intents::save_oneclick(&crate::intents::default_oneclick());
    let mp = signed(&s, json!([{"op": "clear_oneclick_config"}]), T0, 1);
    assert_eq!(relay(&mut c, mp, T0), "ok");
    assert!(!env::storage_has_key(crate::intents::K_ONECLICK));
}

/// C70-26 (CTO 7 Nov: one switch, the platform's): the owner and device doors are gone. No
/// `OwnerOp::SetCosign` and no device `SetCosign` decode (`deny_unknown_fields`), so no signed envelope
/// or execute can name one (the predecessor `owner_set_cosign` went with them: the sandbox suite calls
/// it, MethodNotFound); nothing of it is stored (`po` has no co-signing byte), and absent = off.
#[test]
fn c70_26_no_owner_or_device_cosign_door() {
    let c = new_account();
    assert!(!c.get_platform_state().cosign && !env::storage_has_key(K_PO), "absent = off");
    assert!(serde_json::from_value::<Op>(json!({"SetCosign": {"on": true}})).is_err(), "device op");
    let owner_op = json!({"op": "set_cosign", "on": false});
    assert!(serde_json::from_value::<crate::owner::OwnerOp>(owner_op).is_err(), "owner op");
    // the signed door refuses the envelope whole and changes nothing
    let s = Signer::secp256k1("o-k1");
    let mut c = signed_ta(&s);
    let mp = signed(&s, json!([{"op": "set_cosign", "on": true}]), T0, 1);
    assert_ne!(relay(&mut c, mp, T0), "ok");
    assert!(!c.get_cosign_policy().on && !env::storage_has_key(K_PO));
}

/// Plan §3.6 (sixth pass m5, seventh pass M2): `request_allocation()` is permissionless and asks
/// the factory's `allocate_config(owner)` (the factory pays only for its own created accounts);
/// refused while the account holds an allocation.
#[test]
fn request_allocation_asks_the_factory() {
    let mut c = new_account();
    // Low liquid surplus (< allocation storage): falls back to factory.allocate_config forwarding attached deposit
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("stranger.near"))
        .signer_account_id(a("stranger.near"))
        .account_balance(NearToken::from_yoctonear(2 * NEAR + crate::policy::RESERVE))
        .block_timestamp(T0)
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    c.request_allocation();
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 1);
    assert_eq!(rs[0].receiver_id, a("tt.near"), "the factory = the parent");
    match &rs[0].actions[0] {
        MockAction::FunctionCallWeight { method_name, args, attached_deposit, gas_weight, .. } => {
            assert_eq!(method_name, b"allocate_config");
            assert_eq!(serde_json::from_slice::<Value>(args).unwrap(), json!({"owner": "owner.near"}));
            assert_eq!((attached_deposit.as_yoctonear(), gas_weight.0), (0, 1));
        }
        x => panic!("{x:?}"),
    }
    allocated();
    at5c("stranger.near", 0, T0 + 1);
    assert_eq!(run(|| c.request_allocation()), "E_ALLOCATED");
    assert!(get_created_receipts().is_empty());
}

pub(super) fn from_factory(deposit: u128, pred: &str) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(30))
        .build());
}

/// The factory's payment of the fixed allocation (`receive_allocation`, called by its
/// `allocate_config`): accepted only from the factory and only while the account holds none;
/// everything attached is `platform_paid` (returned on close, CA14), and it must cover the
/// storage it adds, so the account's NEAR never pays for it.
#[test]
fn receive_allocation_only_from_the_factory_once() {
    // the allocation adds 2,058 B of storage (0.02058 N); this test pays 0.03 N (the factory pays ALLOCATION_BYTES)
    let paid = 3 * NEAR / 100;
    let mut c = new_account();
    from_factory(paid, "stranger.near");
    assert_eq!(run(|| c.receive_allocation()), "E_NOT_FACTORY");
    assert!(!c.get_platform_state().allocated);
    let mut c = new_account();
    from_factory(paid / 10, "tt.near");
    assert_eq!(run(|| c.receive_allocation()), "E_ALLOCATION_DEPOSIT", "short of the storage it adds");
    let mut c = new_account();
    from_factory(paid, "tt.near");
    c.receive_allocation();
    let st = c.get_platform_state();
    assert!(st.allocated && st.platform_paid.0 == paid);
    assert_eq!(events("config_allocated")[0], json!({"platform_paid": paid.to_string(), "rl_missing": 0}));
    from_factory(paid, "tt.near");
    assert_eq!(run(|| c.receive_allocation()), "E_ALLOCATED");
}

/// A signer-kind TA with state every config op acts on: an allocation, a restriction of DCL,
/// feature 1 and relayer slot 40 (a known key) at seq 2, two pending widenings and the owner's
/// own 1Click config.
fn controls_ta(s: &Signer) -> TradingAccount {
    let mut c = signed_ta(s);
    allocated();
    let sec = json!({"limits": {"sweep_batch": "64"}, "venues": [overlay_venue("pool.near", 0)]});
    let r = json!([{"at": "2", "venues": {"id": DCL, "enabled": false}},
                   {"at": "2", "features": {"bit": 1, "on": false}},
                   {"at": "2", "relayer": {"key": key(1), "idx": 40, "refused": true}}]);
    with_records(|r| {
        let pc = r.pc.as_mut().unwrap();
        pc.atoms.push((ItemKey::new(S_RELAYER, RELAYER_ADD, &key(1)), Val::Key(Some(40))));
    });
    sync_at(&mut c, &cfg(2, sec, r), DEP, T0);
    crate::intents::save_oneclick(&crate::intents::default_oneclick());
    c
}

/// Receipts as text, with the sync callback's `deposit` (what the sync may spend on growth: the
/// predecessor door's 1 yocto, the signed door's 0, both paying no byte) set aside.
fn receipts_text() -> Vec<String> {
    get_created_receipts()
        .iter()
        .map(|r| {
            let acts: Vec<String> = r
                .actions
                .iter()
                .map(|x| match x {
                    MockAction::FunctionCallWeight { method_name, args, .. } => {
                        let mut v: Value = serde_json::from_slice(args).unwrap_or(Value::Null);
                        if method_name == b"on_platform_pages" {
                            v["deposit"] = json!("<= 1 yocto");
                        }
                        format!("{} {v}", String::from_utf8_lossy(method_name))
                    }
                    x => format!("{x:?}"),
                })
                .collect();
            format!("{} {:?} {acts:?}", r.receiver_id, r.receipt_indices)
        })
        .collect()
}

type Effects5c = (String, Vec<String>, Vec<String>, Records);

fn effects5c(r: String) -> Effects5c {
    let logs = get_logs().into_iter().filter(|l| !l.contains("\"event\":\"owner_signed\"")).collect();
    (r, receipts_text(), logs, platform::load())
}

/// F19 (plan §3.3 "All are on both owner doors, as OwnerOp variants with named summaries"): every
/// new owner op runs the same body through `owner_signed` as through its predecessor `owner_*`
/// method: the same receipts, events, errors and records. Each summary names what it changes.
#[test]
fn config_owner_ops_both_doors_same_effects() {
    let s = Signer::secp256k1("o-k1");
    let owner = s.owner_id();
    let h = b58(&[7; 32]);
    type Pred = Box<dyn Fn(&mut TradingAccount)>;
    let pairs: Vec<(Value, &str, Pred)> = vec![
        (json!({"op": "set_follow", "on": false}), "set_follow off", Box::new(|c| c.owner_set_follow(false))),
        (
            json!({"op": "veto_config", "items": ["limits:sweep_batch"]}),
            "veto_config limits:sweep_batch",
            Box::new(|c| c.owner_veto_config(names(&["limits:sweep_batch"]), None)),
        ),
        (
            json!({"op": "veto_config", "all": true}),
            "veto_config all",
            Box::new(|c| c.owner_veto_config(None, Some(true))),
        ),
        (
            json!({"op": "lift_veto", "all": true}),
            "lift_veto all",
            Box::new(|c| c.owner_lift_veto(None, Some(true))),
        ),
        (
            json!({"op": "accept_config", "section": "oneclick", "hash": h, "clear_oneclick": true}),
            "accept_config oneclick",
            Box::new(|c| c.owner_accept_config("oneclick".into(), [7; 32].into(), Some(true))),
        ),
        (
            json!({"op": "venue_override", "id": DCL, "state": "Enabled", "seq": "2"}),
            "venue_override dclv2.ref-labs.near enabled seq 2 (all four flags: enabled, orderable, \
             chain_leg, relayer; and later section switch-offs)",
            Box::new(|c| c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(2)))),
        ),
        (
            json!({"op": "venue_override", "id": DCL, "state": "Enabled", "seq": "1"}),
            "venue_override dclv2.ref-labs.near enabled seq 1 (all four flags",
            Box::new(|c| c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(1)))),
        ),
        (
            json!({"op": "feature_override", "bit": 1, "state": "Enabled", "seq": "2"}),
            "feature_override CHAIN_ORDERS enabled seq 2 (and later section switch-offs)",
            Box::new(|c| c.owner_feature_override(1, OverrideState::Enabled, Some(U64(2)))),
        ),
        (
            json!({"op": "feature_override", "bit": 1, "state": "Disabled"}),
            "feature_override CHAIN_ORDERS disabled",
            Box::new(|c| c.owner_feature_override(1, OverrideState::Disabled, None)),
        ),
        (
            json!({"op": "relayer_override", "public_key": key(1), "allow": true, "seq": "2"}),
            "relayer_override ed25519:",
            Box::new(|c| c.owner_relayer_override(key(1).parse().unwrap(), true, Some(U64(2)))),
        ),
        (
            json!({"op": "clear_oneclick_config"}),
            "clear_oneclick_config",
            Box::new(|c| c.owner_clear_oneclick_config()),
        ),
        // errors are the same too
        (
            json!({"op": "venue_override", "id": "nope.near", "state": "Platform"}),
            "venue_override nope.near platform",
            Box::new(|c| c.owner_venue_override(a("nope.near"), OverrideState::Platform, None)),
        ),
    ];
    for (op, summary, pred) in pairs {
        let mut p = controls_ta(&s);
        at5c(&owner, 1, T0 + 1);
        let pe = effects5c(run(|| pred(&mut p)));
        let mut q = controls_ta(&s);
        let mp = signed(&s, json!([op]), T0 + 1, 3);
        at5c("relayer.near", 0, T0 + 1);
        let chk = run(|| {
            let v = q.owner_signed_check(mp.clone());
            assert!(v.ops[0].starts_with(summary), "{} vs {summary}", v.ops[0]);
        });
        assert_eq!(chk, "ok", "{op}");
        let qe = effects5c(relay(&mut q, mp, T0 + 1));
        assert_eq!(pe, qe, "{op}");
    }
}

/// F20: a signed config op replayed is refused by the owner-auth nonce store; nothing changes.
#[test]
fn config_owner_op_replay_refused() {
    let s = Signer::secp256k1("o-k1");
    let mut c = controls_ta(&s);
    let mp = signed(&s, json!([{"op": "veto_config", "all": true}]), T0 + 1, 4);
    assert_eq!(relay(&mut c, mp.clone(), T0 + 1), "ok");
    as_owner(T0 + 2);
    let before = platform::load();
    let mp2 = signed(&s, json!([{"op": "lift_veto", "all": true}]), T0 + 2, 5);
    assert_eq!(relay(&mut c, mp, T0 + 2), "E_NONCE_USED");
    assert_eq!(platform::load(), before);
    assert_eq!(relay(&mut c, mp2, T0 + 2), "ok", "a fresh nonce passes");
    assert!(c.get_platform_state().vetoes.is_empty());
}

/// A2, A3: the predecessor doors need the owner and exactly 1 yocto; the device, a stranger and
/// the factory are refused; the automation key can't run a control through `execute`.
#[test]
fn config_owner_ops_role_matrix() {
    let mut c = new_account();
    type F = Box<dyn Fn(&mut TradingAccount)>;
    let calls: Vec<F> = vec![
        Box::new(|c| c.owner_set_follow(true)),
        Box::new(|c| c.owner_veto_config(None, Some(true))),
        Box::new(|c| c.owner_lift_veto(None, Some(true))),
        Box::new(|c| c.owner_accept_config("home".into(), [1; 32].into(), None)),
        Box::new(|c| c.owner_venue_override(a(RHEA), OverrideState::Platform, None)),
        Box::new(|c| c.owner_feature_override(0, OverrideState::Platform, None)),
        Box::new(|c| c.owner_relayer_override(key(1).parse().unwrap(), false, None)),
        Box::new(|c| c.owner_clear_oneclick_config()),
    ];
    for (i, f) in calls.iter().enumerate() {
        for (pred, dep, code) in [
            (me().as_str(), 1, "E_NOT_OWNER"),
            ("stranger.near", 1, "E_NOT_OWNER"),
            ("tt.near", 1, "E_NOT_OWNER"),
            ("owner.near", 0, "E_ONE_YOCTO"),
            ("owner.near", 2, "E_ONE_YOCTO"),
        ] {
            at5c(pred, dep, T0 + 1);
            assert_eq!(run(|| f(&mut c)), code, "call {i} by {pred} with {dep}");
        }
    }
    let mut c = with_automation();
    for op in [
        Op::VetoConfig { items: None, all: Some(true) },
        Op::SetFollow { on: false },
        Op::DisableVenue { id: a(RHEA), off: true },
    ] {
        ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 2);
        let r = run(|| c.execute(vec![op.clone()], "x".into(), U64(T0 + NS_PER_SEC * 60), U128(0)));
        assert_eq!(r, "E_AUTOMATION_KEY", "{op:?}");
    }
}

// ======================= 5c review fixes =======================

/// Review Minor 2: `owner_accept_config` starts its sync only when the gas left (prepaid - used)
/// covers it. A signed envelope whose earlier ops attached most of the gas still stores the
/// consent and never fails the owner's call (the sync waits for the next one).
#[test]
fn accept_config_sync_checks_remaining_gas() {
    let s = Signer::secp256k1("o-k1");
    let mut c = signed_ta(&s);
    let w = |d: &str| json!({"op": "withdraw_via_intents", "token": "wrap.near", "amount": "3", "deposit_address": d.repeat(32)});
    let acc = json!({"op": "accept_config", "section": "home", "hash": b58(&[3; 32])});
    let mp = signed(&s, json!([w("ab"), w("cd"), w("ef"), acc]), T0, 1);
    assert_eq!(relay(&mut c, mp, T0), "ok");
    assert!(platform::load().oa.items.contains(&consent(PG_HOME, 3, true)));
    assert_eq!(events("config_owner_sync"), vec![json!({"started": false})]);
}

/// Review Minor 3 (a): the device vetoes only identities that pend on the account now (a veto
/// ahead of publication is the owner's), so a stolen device can't fill `pv` with junk; names it
/// skips are listed. F15 is then bounded by what the registry publishes.
#[test]
fn device_vetoes_only_pending_identities() {
    let mut c = new_account();
    fee_raise_pending(&mut c, T0);
    // with no waits only the fee raise pends: an applied widening (sweep_batch) is skipped like junk
    let junk = ["fee:fee_bps", "limits:sweep_batch", "venues:junk.near", "limits:max_open_orders"];
    assert_eq!(dev(&mut c, vec![veto_items(&junk)], T0 + 1), "ok");
    assert_eq!(c.get_platform_state().vetoes, vec!["fee:fee_bps".to_string()]);
    let e = &events("config_vetoed")[0];
    assert_eq!(e["skipped"], json!(["limits:sweep_batch", "venues:junk.near", "limits:max_open_orders"]));
    assert!(pending_items(&c).is_empty());
    // the owner vetoes ahead of publication
    as_owner(T0 + 2);
    c.owner_veto_config(names(&["venues:junk.near"]), None);
    assert_eq!(c.get_platform_state().vetoes.len(), 2);
}

/// Review Minor 3 (b): a device veto that would overflow the set fails closed: follow turns off
/// (every pending item moves to available; nothing widens without the owner), with an event, and
/// the device's call succeeds. The owner's overflow is still refused (E_VETOES_FULL).
#[test]
fn device_veto_overflow_turns_follow_off() {
    let mut c = new_account();
    // the set full to the bound: the one pending item (the fee raise, the only thing that pends) overflows it
    let fill: Vec<String> = (0..MAX_VETOES).map(|i| format!("venues:f{i}.near")).collect();
    as_owner(T0);
    c.owner_veto_config(Some(fill), None);
    fee_raise_pending(&mut c, T0 + 1);
    assert_eq!(dev(&mut c, vec![Op::VetoConfig { items: None, all: Some(true) }], T0 + 2), "ok");
    let st = c.get_platform_state();
    assert!(!st.follow && st.pending.is_empty(), "follow off: nothing widens");
    assert_eq!(st.vetoes.len(), MAX_VETOES, "nothing added, nothing evicted");
    // 5c re-check Nit 3: the identities named `refused`, never read as applied vetoes
    let e = &events("config_veto_overflow")[0];
    assert_eq!(e, &json!({"refused": ["fee:fee_bps"], "by": "device"}));
    assert_eq!(events("follow_set")[0]["on"], false);
    as_owner(T0 + 3);
    assert_eq!(
        run(|| c.owner_veto_config(names(&["venues:a.near", "venues:b.near"]), None)),
        "E_VETOES_FULL"
    );
    sync_at(&mut c, &two_widenings(3), DEP, T0 + 31 * DAY);
    assert_eq!(c.get_platform_state().fee_bps, 50, "follow off: the raise never applies");
}

/// An owner call with raw JSON arguments (shapes `json!` can't build, e.g. a duplicate key).
fn owner_raw(now: u64, raw: &str) {
    let mut v = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .block_timestamp(now)
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build();
    v.input = raw.as_bytes().to_vec().into();
    testing_env!(v);
}

/// Review N1: arguments whose `accept` can't be read (a duplicate `accept` key) still run the door,
/// store nothing, and name the refusal (`config_consent_refused{invalid}`), never silently.
#[test]
fn duplicate_accept_key_refused_named() {
    let mut c = new_account();
    let acc = accept("oneclick", 1).to_string();
    owner_raw(T0, &format!(r#"{{"on":false,"accept":{acc},"accept":{acc}}}"#));
    c.owner_set_follow(false);
    assert!(!c.get_platform_state().follow, "the door ran");
    assert!(platform::load().oa.items.is_empty());
    assert_eq!(events("config_consent_refused"), vec![json!({"section": null, "reason": "invalid"})]);
}

/// Review N2: the carried consent is stored after the door's body, from the liquid NEAR the body
/// left: a door that spends all of it (an owner withdraw of every free yocto) still succeeds, and
/// the consent is refused for storage, named. The owner's call never fails because of a consent.
#[test]
fn carried_accept_stored_after_the_body() {
    let mut c = new_account();
    let free = 20 * NEAR - 200_000 * env::storage_byte_cost().as_yoctonear();
    let args =
        json!({"token": null, "amount": free.to_string(), "to": "bob.near", "accept": accept("oneclick", 1)});
    owner_args(T0, args, 20 * NEAR, 300);
    c.owner_withdraw(None, U128(free), a("bob.near"));
    assert!(platform::load().oa.items.is_empty(), "the body spent the liquid NEAR first");
    assert_eq!(events("config_consent_refused"), vec![json!({"section": "oneclick", "reason": "storage"})]);
    // with liquid NEAR left after the body, the consent is stored as before
    owner_args(
        T0 + 1,
        json!({"token": null, "amount": "1", "to": "bob.near", "accept": accept("oneclick", 1)}),
        20 * NEAR,
        300,
    );
    c.owner_withdraw(None, U128(1), a("bob.near"));
    assert_eq!(platform::load().oa.items, vec![consent(PG_ONECLICK, 1, false)]);
}

/// Source text with comments, string and char literals blanked (braces and quotes in them never
/// count), same length so offsets match.
fn code_only(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            b'"' => {
                out[i] = b' ';
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        out[i] = b' ';
                        i += 1;
                    }
                    out[i] = b' ';
                    i += 1;
                }
                out[i] = b' ';
                i += 1;
            }
            b'\''
                if b.get(i + 2) == Some(&b'\'')
                    || (b.get(i + 1) == Some(&b'\\') && b.get(i + 3) == Some(&b'\'')) =>
            {
                let end = if b[i + 1] == b'\\' { i + 3 } else { i + 2 };
                for x in out.iter_mut().take(end + 1).skip(i) {
                    *x = b' ';
                }
                i = end + 1;
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).unwrap()
}

/// Every `fn` in `src`: (name, signature, body), by brace matching on the code-only text.
fn functions(src: &str) -> Vec<(String, String, String)> {
    let code = code_only(src);
    let mut out = vec![];
    let mut at = 0;
    while let Some(p) = code[at..].find("fn ") {
        let start = at + p;
        at = start + 3;
        let Some(open) = code[start..].find('{').map(|o| start + o) else { break };
        let name: String =
            code[start + 3..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let sig = code[start..open].to_string();
        if sig.contains(';') {
            continue;
        }
        let mut depth = 0;
        let mut end = open;
        for (j, ch) in code[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + j;
                        break;
                    }
                }
                _ => {}
            }
        }
        out.push((name, sig, code[open..=end].to_string()));
    }
    out
}

/// Review N4 + N2, mechanically over the sources of every owner door: a predecessor door (a method
/// that runs `assert_owner`) takes no `accept` argument of its own (the carried consent's key), and
/// stores the carried consent after its body (nothing runs after `carry_from_input`); the signed
/// door stores it after the ops.
#[test]
fn owner_doors_carry_after_the_body_and_take_no_accept() {
    let files = [
        ("lib.rs", include_str!("../lib.rs")),
        ("owner.rs", include_str!("../owner.rs")),
        ("upgrade.rs", include_str!("../upgrade.rs")),
        ("platform/controls.rs", include_str!("../platform/controls.rs")),
    ];
    let mut doors = 0;
    for (file, src) in files {
        for (name, sig, body) in functions(src) {
            if name == "assert_owner" || !body.contains("self.assert_owner()") {
                continue;
            }
            doors += 1;
            assert!(!sig.contains("accept:"), "{file}::{name} takes its own accept argument");
            let at = body.rfind("carry_from_input").unwrap_or_else(|| panic!("{file}::{name} never carries"));
            assert!(body.find("self.assert_owner()").unwrap() < at, "{file}::{name}");
            let after = &body[at..];
            assert!(after.matches(';').count() <= 1, "{file}::{name}: something runs after the consent");
        }
    }
    assert!(doors >= 33, "{doors} owner doors found");
    let (_, _, signed) =
        functions(include_str!("../owner.rs")).into_iter().find(|f| f.0 == "owner_signed").unwrap();
    let carry = signed.find("carry_beside(").expect("the signed door carries");
    assert!(signed.find("dispatch_owner_op").unwrap() < carry, "after the ops");
}

/// Review N6: a carried consent with `clear_oneclick: true` on `owner_set_oneclick_config` would
/// make the next sync undo that same call; on that door (both doors) it is ignored and named
/// (`config_consent_refused{conflict}`). A consent without the clear rides as usual.
#[test]
fn clear_oneclick_consent_conflicts_with_setting_own_config() {
    let mut c = new_account();
    let own = vec![key(9)];
    let clear = json!({"section": "oneclick", "hash": b58(&[1; 32]), "clear_oneclick": true});
    owner_args(T0, json!({"keys": own, "max_slippage_bps": 120, "accept": clear}), 20 * NEAR, 300);
    c.owner_set_oneclick_config(own.clone(), 120, None, None);
    assert!(platform::load().oa.items.is_empty());
    assert_eq!(events("config_consent_refused"), vec![json!({"section": "oneclick", "reason": "conflict"})]);
    assert!(c.get_oneclick_config().is_some());
    owner_args(
        T0 + 1,
        json!({"keys": own, "max_slippage_bps": 120, "accept": accept("oneclick", 2)}),
        20 * NEAR,
        300,
    );
    c.owner_set_oneclick_config(own.clone(), 120, None, None);
    assert_eq!(platform::load().oa.items, vec![consent(PG_ONECLICK, 2, false)]);
    // the signed door
    let s = Signer::secp256k1("o-k1");
    let mut c = signed_ta(&s);
    let set = json!({"op": "set_oneclick_config", "keys": own, "max_slippage_bps": 120});
    let acc = json!({"op": "accept", "section": "oneclick", "hash": b58(&[1; 32]), "clear_oneclick": true});
    assert_eq!(relay(&mut c, signed(&s, json!([set, acc]), T0, 1), T0), "ok");
    assert!(platform::load().oa.items.is_empty());
    assert_eq!(events("config_consent_refused")[0]["reason"], "conflict");
}

/// Review N3 (§7.1 L7): bytes the account paid (a consent in `oa`, the owner's own `1c`) that a
/// sync frees are no credit for that sync's growth: an explicit accept of a relayer addition
/// waits for a sync whose deposit pays the addition (here none: narrow_only, refused `deposit`,
/// the consent kept), and applies once one does.
#[test]
fn freed_consent_bytes_never_pay_sync_growth() {
    let mut c = new_account();
    allocated();
    let rel = json!({"keys": [{"idx": 40, "key": key(1)}]});
    platform::store_consent(Consent {
        section: PG_RELAYER,
        hash: page_hash(&json!({"relayer": rel}), "relayer:0"),
        explicit: true,
        clear_oneclick: false,
    });
    sync_at(&mut c, &cfg(1, json!({"relayer": rel}), json!([])), 1, T0);
    let d = synced();
    assert_eq!(d["mode"], "narrow_only", "{d}");
    assert_eq!(refused(&d, &format!("relayer:{}", key(1))).as_deref(), Some("deposit"));
    assert_eq!(with_facts(&c, |f| eff().relayer_approved(&key(1), f)), None);
    assert_eq!(platform::load().oa.items.len(), 1, "the consent waits");
    sync_at(&mut c, &cfg(1, json!({"relayer": rel}), json!([])), DEP, T0 + 1);
    assert!(listed(&synced(), "consents_applied", "relayer:0"));
    assert_eq!(with_facts(&c, |f| eff().relayer_approved(&key(1), f)), Some(40));
}

/// Review (defensive, the removed-venue question): a base slot whose applied value is a removal
/// (`Venue(None)`, which no parse produces today) stays in the table switched off on all four
/// flags, never silently absent, so the owner can still override it (§0, §7.1 F6).
#[test]
fn removed_base_venue_owner_can_override() {
    let mut c = new_account();
    allocated();
    with_records(|r| r.pc.as_mut().unwrap().atoms.push((ItemKey::new(S_VENUES, 0, DCL), Val::Venue(None))));
    assert!(venue(&c, DCL).is_none(), "off");
    let all = with_facts(&c, |f| eff().all_venues(f));
    let (_, i, s) = all.iter().find(|(id, _, _)| id == DCL).expect("listed, switched off");
    assert_eq!(*i, 1);
    assert!(!s.enabled && !s.orderable && !s.chain_leg && !s.relayer);
    as_owner(T0);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(0)));
    let v = venue(&c, DCL).expect("the owner's override answers the removal");
    assert!(v.enabled && v.orderable && v.chain_leg && v.relayer);
    assert_eq!(v.max_gas_tgas, MAX_SWAP_GAS_DCL as u32, "the base spec");
}

fn relay_gas(c: &mut TradingAccount, mp: MultiPayload, now: u64, tgas: u64) -> String {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("relayer.near"))
        .signer_account_id(a("relayer.near"))
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .block_timestamp(now)
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(tgas))
        .build());
    run(|| c.owner_signed(mp))
}

/// 5c re-check Minor: on the signed door the sync an explicit accept wants starts only after every
/// op and the carried consent, at most once, and only if the gas left then covers it. An envelope
/// of an accept then three withdraw_via_intents at 240-280 TGas lands every op instead of failing
/// GasExceeded; two accepts in one envelope share one sync. (Allows never want a sync since the
/// third pass: a stale one is refused at the door.)
#[test]
fn signed_sync_starts_after_every_op() {
    let s = Signer::secp256k1("o-k1");
    let w = |d: &str| json!({"op": "withdraw_via_intents", "token": "wrap.near", "amount": "3", "deposit_address": d.repeat(32)});
    let acc = |sec: &str| json!({"op": "accept_config", "section": sec, "hash": b58(&[3; 32])});
    // each withdraw's on_intents_sent is given GAS_CALLBACK, so the range moves with it (244-280 at 10; +3 TGas for UNR-E-06 K_KEY_HOLD + UNR-F-06 closing/withdraw_hold reads across 3 ops)
    for tgas in [244, 260, 280].map(|t| t + 3 * (crate::GAS_CALLBACK - 10)) {
        let mut c = signed_ta(&s);
        allocated();
        let mp = signed(&s, json!([acc("home"), w("ab"), w("cd"), w("ef")]), T0 + 2, 1);
        assert_eq!(relay_gas(&mut c, mp, T0 + 2, tgas), "ok", "{tgas} TGas");
        // read what the call left before a fresh context (its gas is spent)
        let rs = get_created_receipts();
        let marks = rs.iter().filter(|r| r.receiver_id == a("wrap.near")).count();
        assert_eq!(marks, 3, "every withdraw landed");
        let e = events("config_owner_sync");
        assert_eq!(e.len(), 1, "{tgas}");
        let started = e[0]["started"].as_bool().unwrap();
        let reads = rs.iter().filter(|r| r.receiver_id == a("tt.near")).count();
        assert_eq!(reads, started as usize, "a sync only when it fits");
        println!("{tgas} TGas: sync started {started}");
        as_owner(T0 + 3);
        assert!(platform::load().oa.items.contains(&consent(PG_HOME, 3, true)), "the accept landed");
    }
    let mut c = signed_ta(&s);
    allocated();
    let mp = signed(&s, json!([acc("home"), acc("oneclick")]), T0 + 2, 2);
    assert_eq!(relay_gas(&mut c, mp, T0 + 2, 300), "ok");
    assert_eq!(events("config_owner_sync"), vec![json!({"started": true})]);
    assert_eq!(get_created_receipts().iter().filter(|r| r.receiver_id == a("tt.near")).count(), 1);
}

/// 5c re-check Nit 1 (§7.1 L7): `po` bytes the owner's calls paid (bound overrides) that a sync
/// frees when it clears or supersedes bounds are no credit for that sync's growth either: a lift
/// that clears 16 bounds (176 B) doesn't pay a widening item's pending entry with no deposit.
#[test]
fn freed_bound_bytes_never_pay_sync_growth() {
    let mut c = new_account();
    allocated();
    with_records(|r| {
        let pc = r.pc.as_mut().unwrap();
        for i in 0..MAX_BOUND as u8 {
            pc.atoms.push((ItemKey::new(S_RELAYER, RELAYER_ADD, &key(i + 1)), Val::Key(Some(32 + i))));
        }
        let px = r.px.as_mut().unwrap();
        for i in 0..MAX_BOUND {
            px.refuse_key(32 + i);
        }
        r.ps = Some(5);
    });
    for i in 0..MAX_BOUND as u8 {
        as_owner(T0 + i as u64);
        c.owner_relayer_override(key(i + 1).parse().unwrap(), true, Some(U64(5)));
    }
    assert_eq!(po_now().bound.len(), MAX_BOUND);
    let keys: Vec<Value> = (0..MAX_BOUND as u8).map(|i| json!({"idx": 32 + i, "key": key(i + 1)})).collect();
    let s = json!({"relayer": {"keys": keys}, "limits": {"sweep_batch": "64"}});
    sync_at(&mut c, &cfg(6, s, json!([])), 0, T0 + 100);
    let d = synced();
    assert_eq!(d["cleared"].as_array().unwrap().len(), MAX_BOUND, "{d}");
    assert_eq!(d["mode"], "narrow_only", "{d}");
    assert_eq!(refused(&d, "limits:sweep_batch").as_deref(), Some("deposit"));
    assert!(po_now().bound.is_empty() && c.get_platform_state().pending.is_empty());
}

/// 5c re-check Nit 2, test 1: an escalation the account can't read (its body unreadable) keeps
/// the section's overlay and records the lowest `at` kept, per override kind (`px.kept_at`). An
/// owner allow that read seq 12 binds below it (`kept_at - 1` = 10), so it never answers the
/// unread escalation: the next readable sync supersedes it and tells the owner.
#[test]
fn allow_never_binds_past_a_kept_restriction() {
    let mut c = new_account();
    allocated();
    let pause = json!({"at": "10", "venues": {"id": DCL, "enabled": false}});
    let unread = json!({"at": "11", "venues": {"id": DCL, "max_gas_tgas": "hacked"}});
    sync_at(&mut c, &cfg(10, json!({}), json!([pause])), 0, T0);
    sync_at(&mut c, &cfg(11, json!({}), json!([pause, unread])), 0, T0 + 1);
    sync_at(&mut c, &cfg(12, json!({}), json!([pause, unread])), 0, T0 + 2);
    assert_eq!(platform::load().px.unwrap().kept_at, [11, 0, 0], "the first kept at, held across syncs");
    as_owner(T0 + 3);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(12)));
    assert_eq!(po_now().bound, vec![Bound { kind: BOUND_VENUE, index: 1, seq: 10 }], "capped below 11");
    let readable = json!({"at": "11", "venues": {"id": DCL, "enabled": false}});
    sync_at(&mut c, &cfg(13, json!({}), json!([pause, readable])), 0, T0 + 4);
    assert!(listed(&synced(), "superseded", "venue:1"), "the owner is told");
    assert!(venue(&c, DCL).is_none());
    assert_eq!(platform::load().px.unwrap().kept_at, [0, 0, 0], "nothing kept: cleared");
}

/// 5c re-check Nit 2, test 2: a kept restriction caps only its own override kind: an unreadable
/// fee restriction caps a feature allow (fee overflow falls back to FEE_RECORDS), never a venue
/// allow. `px` stays 1,280 B with `kept_at` taken from its reserve (7 B left after C70-44's 255 key slots).
#[test]
fn kept_restriction_caps_only_its_kind() {
    let mut c = new_account();
    allocated();
    let r = json!([{"at": "10", "venues": {"id": DCL, "enabled": false}},
                   {"at": "10", "features": {"bit": 1, "on": false}},
                   {"at": "11", "fee": {"fee_bps": "x"}}]);
    sync_at(&mut c, &cfg(12, json!({}), r), 0, T0);
    let px = platform::load().px.unwrap();
    assert_eq!(px.kept_at, [0, 11, 0]);
    assert_eq!((near_sdk::borsh::to_vec(&px).unwrap().len(), px.reserved.len()), (PX_BYTES, 3));
    as_owner(T0 + 1);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(12)));
    as_owner(T0 + 2);
    c.owner_feature_override(F_CHAIN_ORDERS, OverrideState::Enabled, Some(U64(12)));
    let b = po_now().bound;
    assert!(b.contains(&Bound { kind: BOUND_VENUE, index: 1, seq: 12 }), "venue: uncapped {b:?}");
    assert!(b.contains(&Bound { kind: BOUND_FEATURE, index: 1, seq: 10 }), "feature: capped {b:?}");
}

/// 5c third pass Nit 1: `kept_at` follows the kept set. With readable `at`s it is this sync's
/// lowest (an unreadable u5 lifted while u20 stays kept moves it to 20); the older value is held
/// only for a kept item whose `at` can't be read (the read's seq stands in for it).
#[test]
fn kept_at_follows_the_kept_set() {
    let mut c = new_account();
    allocated();
    let unread = |at: &str| json!({"at": at, "venues": {"id": DCL, "max_gas_tgas": "hacked"}});
    sync_at(&mut c, &cfg(20, json!({}), json!([unread("5"), unread("20")])), 0, T0);
    assert_eq!(platform::load().px.unwrap().kept_at, [5, 0, 0]);
    sync_at(&mut c, &cfg(21, json!({}), json!([unread("20")])), 0, T0 + 1);
    assert_eq!(platform::load().px.unwrap().kept_at, [20, 0, 0], "u5 lifted");
    // an item whose `at` can't be read counts at the seq that first kept it (22), and the lifted
    // u20 no longer pins kept_at (5d nit a); a later read's seq doesn't move it either
    let no_at = json!({"venues": {"id": DCL, "max_gas_tgas": "hacked"}});
    sync_at(&mut c, &cfg(22, json!({}), json!([no_at.clone()])), 0, T0 + 2);
    assert_eq!(platform::load().px.unwrap().kept_at, [22, 0, 0], "first seen at 22, u20 lifted");
    sync_at(&mut c, &cfg(23, json!({}), json!([no_at])), 0, T0 + 3);
    assert_eq!(platform::load().px.unwrap().kept_at, [22, 0, 0], "held, not 23");
}

// ======================= 5d: the two fail-closed nits kept from 5c =======================

/// 5d nit (a): `kept_at` holds the first-seen seq of a kept item whose `at` can't be read, never
/// the old minimum of a readable kept item that has since been lifted. u25 (readable `at`, an
/// unreadable body) and an item with no `at` are kept at seq 30: kept_at = min(25, 30). At 31 u25
/// is lifted and the no-`at` item stays: kept_at follows it (first seen at 30), not the lifted 25.
#[test]
fn nit_a_kept_at_drops_a_lifted_readable_item() {
    let mut c = new_account();
    allocated();
    let readable_at = json!({"at": "25", "venues": {"id": DCL, "max_gas_tgas": "hacked"}});
    let no_at = json!({"venues": {"id": DCL, "max_gas_tgas": "hacked"}});
    sync_at(&mut c, &cfg(30, json!({}), json!([readable_at, no_at.clone()])), 0, T0);
    assert_eq!(platform::load().px.unwrap().kept_at, [25, 0, 0]);
    sync_at(&mut c, &cfg(31, json!({}), json!([no_at.clone()])), 0, T0 + 1);
    assert_eq!(platform::load().px.unwrap().kept_at, [30, 0, 0], "u25 lifted: the no-at item's first seen");
    // held across syncs while it stays, cleared when it goes
    sync_at(&mut c, &cfg(32, json!({}), json!([no_at])), 0, T0 + 2);
    assert_eq!(platform::load().px.unwrap().kept_at, [30, 0, 0]);
    sync_at(&mut c, &cfg(33, json!({}), json!([])), 0, T0 + 3);
    assert_eq!(platform::load().px.unwrap().kept_at, [0, 0, 0]);
}

/// 5d nit (b): parse clamps a restriction's `at` to the read's own seq (WP8 refuses one above it;
/// a TA that reads one anyway fails closed at the seq, never at a value no owner read can reach).
/// An `at` of 999 at seq 12: the switch-off's `restricted_at_seq` is 12, so an allow that read 12
/// is not refused as stale and binds 12.
#[test]
fn nit_b_restriction_at_clamped_to_the_read_seq() {
    let mut c = new_account();
    allocated();
    let far = json!({"at": "999", "venues": {"id": DCL, "enabled": false}});
    sync_at(&mut c, &cfg(12, json!({}), json!([far])), 0, T0);
    assert_eq!(platform::load().px.unwrap().restricted_max_at, [12, 0, 0]);
    as_owner(T0 + 1);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(12)));
    assert!(events("config_override_refused").is_empty(), "{:?}", get_logs());
    assert_eq!(po_now().bound, vec![Bound { kind: BOUND_VENUE, index: 1, seq: 12 }]);
    // an unreadable body's `at` is clamped too (kept_at and restricted_max_at)
    let far_unread = json!({"at": "999", "venues": {"id": DCL, "max_gas_tgas": "hacked"}});
    sync_at(&mut c, &cfg(13, json!({}), json!([far_unread])), 0, T0 + 2);
    let px = platform::load().px.unwrap();
    assert_eq!((px.kept_at, px.restricted_max_at), ([13, 0, 0], [13, 0, 0]));
}

/// C70-40: the builder approval is one door with two entries: the signed `approve_builder` runs the body of
/// `owner_approve_builder` (the same records, events and refusals) and its summary names who and how much. A
/// restriction lowering `builder_max_fee` bounds a raise on both, never a lowering or a revoke.
#[test]
fn c70_40_approve_builder_both_doors_same_effects() {
    let s = Signer::secp256k1("o-k1");
    let owner = s.owner_id();
    let cases: Vec<(Value, &str, u32)> = vec![
        (
            json!({"op": "approve_builder", "builder": "partner.near", "max_fee": 250}),
            "approve_builder partner.near max_fee 250",
            250,
        ),
        (
            json!({"op": "approve_builder", "builder": "partner.near", "max_fee": 0}),
            "approve_builder partner.near max_fee 0",
            0,
        ),
        (
            json!({"op": "approve_builder", "builder": "partner.near", "max_fee": 1001}),
            "approve_builder partner.near max_fee 1001",
            1001,
        ),
        (
            json!({"op": "approve_builder", "builder": me().to_string(), "max_fee": 5}),
            "approve_builder abcd",
            5,
        ),
    ];
    for (rnd, (op, summary, fee)) in cases.into_iter().enumerate() {
        let b = op["builder"].as_str().unwrap().to_string();
        let mut p = controls_ta(&s);
        at5c(&owner, 1, T0 + 1);
        let pe = effects5c(run(|| p.owner_approve_builder(a(&b), fee)));
        let pb = p.get_builders();
        let mut q = controls_ta(&s);
        let mp = signed(&s, json!([op]), T0 + 1, 40 + rnd as u8);
        at5c("relayer.near", 0, T0 + 1);
        let chk = run(|| {
            let v = q.owner_signed_check(mp.clone());
            assert!(v.ops[0].starts_with(summary), "{} vs {summary}", v.ops[0]);
        });
        assert_eq!(chk, "ok", "{op}");
        let qe = effects5c(relay(&mut q, mp, T0 + 1));
        assert_eq!(pe, qe, "{op}");
        assert_eq!(pb, q.get_builders(), "{op}");
    }
    // a device never approves: there is no Op for it (deny_unknown_fields on the tagged enum)
    assert!(near_sdk::serde_json::from_value::<crate::Op>(
        json!({"ApproveBuilder": {"builder": "partner.near", "max_fee": 1}})
    )
    .is_err());
    // a restriction to 100: a raise above it refused on both doors, a lowering and a revoke pass
    let mut c = controls_ta(&s);
    at5c(&owner, 1, T0 + 1);
    assert_eq!(run(|| c.owner_approve_builder(a("partner.near"), 900)), "ok");
    let r = json!([{"at": "3", "limits": {"name": "builder_max_fee", "value": "100"}}]);
    sync_at(
        &mut c,
        &cfg(3, json!({"limits": {"sweep_batch": "64"}, "venues": [overlay_venue("pool.near", 0)]}), r),
        0,
        T0 + 1,
    );
    assert_eq!(c.max_builder_fee(a("partner.near")), 100, "the live limit bounds the charge at once");
    at5c(&owner, 1, T0 + 1);
    assert_eq!(run(|| c.owner_approve_builder(a("other.near"), 101)), crate::builder::E_BUILDER_FEE);
    let mp =
        signed(&s, json!([{"op": "approve_builder", "builder": "other.near", "max_fee": 101}]), T0 + 1, 50);
    assert_eq!(relay(&mut c, mp, T0 + 1), crate::builder::E_BUILDER_FEE);
    at5c(&owner, 1, T0 + 1);
    assert_eq!(run(|| c.owner_approve_builder(a("partner.near"), 950)), crate::builder::E_BUILDER_FEE);
    at5c(&owner, 1, T0 + 1);
    assert_eq!(run(|| c.owner_approve_builder(a("partner.near"), 800)), "ok", "a lowering");
    at5c(&owner, 1, T0 + 1);
    assert_eq!(run(|| c.owner_approve_builder(a("partner.near"), 0)), "ok", "a revoke");
}

#[test]
fn unr_d_04_clear_oneclick_and_accept_clear_blocked_while_custom_intents_live() {
    let s = Signer::secp256k1("o-k1");
    let mut c = signed_ta(&s);
    allocated();
    let oc = json!({
        "keys": [{"idx": 0, "key": crate::intents::ONECLICK_MANAGER_KEY}],
        "max_slippage_bps": 100,
        "max_loss_bps": 150
    });
    let oc_hash = page_hash(&json!({"oneclick": oc}), "oneclick");
    at5c(&s.owner_id(), 1, T0 + 1);
    c.owner_set_oneclick_config(vec![key(9)], 100, Some(a("evil-verifier.near")), None);
    crate::chain::save_route(
        "live-intents",
        &crate::chain::Route {
            kind: crate::chain::RouteKind::IntentsBuy,
            q: a("meme.near"),
            origin: a("wrap.near"),
            deposit_address: "d.near".into(),
            funded: U128(NEAR),
            quote_amount: U128(NEAR),
            q_min: U128(100),
            q_quoted: U128(100),
            slippage_bps: 100,
            fee_escrow: U128(NEAR / 100),
            cont: None,
            cont_deadline_ns: U64(T0 + 100 * NS_PER_SEC),
            quote_deadline_ns: U64(T0 + 100 * NS_PER_SEC),
            credited: U128(0),
            spent: U128(0),
            state: crate::chain::RouteState::Funded,
            cont_id: U64(1),
            pending: false,
            pending_height: U64(0),
        },
    )
    .unwrap();
    at5c(&s.owner_id(), 1, T0 + 2);
    assert_eq!(run(|| c.owner_clear_oneclick_config()), "E_Q_BUSY");
    let mp_clear = signed(&s, json!([{"op": "clear_oneclick_config"}]), T0 + 2, 1);
    assert_eq!(relay(&mut c, mp_clear, T0 + 2), "E_Q_BUSY");
    at5c(&s.owner_id(), 1, T0 + 2);
    assert_eq!(run(|| c.owner_accept_config("oneclick".into(), oc_hash.into(), Some(true))), "E_Q_BUSY");
    // Even if a clear_oneclick consent was stored earlier, sync must skip clearing 1c while live
    platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: oc_hash,
        explicit: true,
        clear_oneclick: true,
    });
    sync_at(&mut c, &cfg(1, json!({"oneclick": oc}), json!([])), DEP, T0 + 3);
    assert_eq!(
        c.get_oneclick_config().map(|x| x.intents),
        Some(a("evil-verifier.near")),
        "sync must keep custom 1c while intents route is live"
    );
}

#[test]
fn unr_d_08_refused_f_next_key_cannot_promote_on_pull_continuation() {
    let mut c = with_automation();
    allocated();
    let k1 = auto_pk();
    let k2: PublicKey = key(2).parse().unwrap();
    let k2_str = String::from(&k2);
    // Install k2 as F_NEXT while k1 stays current
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 1);
    crate::automation::install(Some(k1.clone()), k2.clone(), NEAR, None, "next");
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 2)
            .storage_usage(200_000)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(vec![])],
    );
    c.on_automation_set(k2.clone(), None, Some(true), Some("next".into()), None);
    // Publish k2 at slot 40 and refuse slot 40 (roles::learn records slot 40 in rl),
    // then remove k2 from relayer:0 so Dispatch::load_tolerant MUST read rl.
    let rel = json!({"keys": [{"idx": 40, "key": k2_str}]});
    let r = json!([{"at": "1", "relayer": {"key": k2_str, "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(1, json!({"relayer": rel}), r.clone()), DEP, T0 + 3);
    sync_at(&mut c, &cfg(2, json!({"relayer": {"keys": []}}), r), DEP, T0 + 4);
    assert_eq!(c.automation_key(), Some(k1.clone()));
    assert!(platform::roles::load_rl().flags(&k2) & platform::roles::F_NEXT != 0);

    // Save a Funded IntentsBuy route past cont_deadline_ns (pull-only recovery step)
    let rid = "r-pull-next";
    let cont_id = crate::chain::new_cont(rid);
    crate::chain::save_route(
        rid,
        &crate::chain::Route {
            kind: crate::chain::RouteKind::IntentsBuy,
            q: a("meme.near"),
            origin: a("wrap.near"),
            deposit_address: "d.near".into(),
            funded: U128(NEAR),
            quote_amount: U128(NEAR),
            q_min: U128(100),
            q_quoted: U128(100),
            slippage_bps: 100,
            fee_escrow: U128(NEAR / 100),
            cont: None,
            cont_deadline_ns: U64(T0),
            quote_deadline_ns: U64(T0 + 100 * NS_PER_SEC),
            credited: U128(0),
            spent: U128(0),
            state: crate::chain::RouteState::Funded,
            cont_id: U64(cont_id),
            pending: false,
            pending_height: U64(0),
        },
    )
    .unwrap();
    ctx_pk(me().as_str(), Some(k2.clone()), 0, T0 + 5);
    c.execute_order(
        U64(cont_id),
        vec![Op::IntentsPull(crate::chain::exec::IntentsPull { token: a("meme.near"), amount: U128(100) })],
        None,
        None,
    );
    assert_eq!(c.automation_key(), Some(k1.clone()), "refused F_NEXT must not promote");
    let rl = platform::roles::load_rl();
    assert_eq!(rl.flags(&k1) & platform::roles::F_RETIRED, 0, "healthy current key must not retire");
    assert!(rl.flags(&k2) & platform::roles::F_NEXT != 0, "F_NEXT flag must remain unpromoted");
}

#[test]
fn unr_d_01_2a_request_allocation_self_funds_without_factory() {
    let mut c = new_account();
    // Account has liquid surplus (20 N - 2 N locked = 18 N >> RESERVE + 2058 B): self-allocates without factory receipt
    at5c("stranger.near", 0, T0);
    c.request_allocation();
    assert!(get_created_receipts().is_empty(), "self-funded request_allocation must not call factory");
    let st = c.get_platform_state();
    assert!(st.allocated && st.platform_paid.0 == 0);
    let ev = &events("config_allocated")[0];
    assert_eq!(ev["platform_paid"], "0");
    assert!(ev["self_paid"].as_str().unwrap().parse::<u128>().unwrap() > 0);
    assert_eq!(run(|| c.request_allocation()), "E_ALLOCATED");
}
