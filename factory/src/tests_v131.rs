//! 1.3.1 unit tests: the factory's upgrade lever (docs/contracts/factory-lever.md, rows L1-L22).
//! 1.4.0 (WP8, time-rules F2 as decided 2026-10-08): the lever ships in 1.4.0 with no wait: a
//! proposal is appliable as soon as its bytes are staged; every check on the code stays (the
//! sha256 of the staged bytes, the gas floor, the accepted `from` list, the migrate guard).
use super::*;
use near_sdk::mock::MockAction;
use near_sdk::test_utils::{get_created_receipts, get_logs, VMContextBuilder};
use near_sdk::testing_env;

const T0: u64 = 1_790_000_000_000_000_000;
const FACTORY: &str = "trade.unrlzd.near";
const ADMIN: &str = "admin.near";
/// 1.4.0: the version `apply_factory_code` hands over from (MIGRATE_FROM)
const FROM: &str = "1.4.0";

fn aid(s: &str) -> AccountId {
    s.parse().unwrap()
}

fn ctx(pred: &str, deposit: u128, now: u64) -> VMContextBuilder {
    let mut b = VMContextBuilder::new();
    b.current_account_id(aid(FACTORY))
        .predecessor_account_id(aid(pred))
        .signer_account_id(aid(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_near(100))
        .prepaid_gas(Gas::from_tgas(300))
        .block_timestamp(now);
    b
}

fn set(pred: &str, deposit: u128, now: u64) {
    testing_env!(ctx(pred, deposit, now).build());
}

fn set_input(pred: &str, deposit: u128, now: u64, input: Vec<u8>) {
    let mut c = ctx(pred, deposit, now).build();
    c.input = input.into();
    testing_env!(c);
}

fn set_gas(pred: &str, now: u64, tgas: u64) {
    testing_env!(ctx(pred, 0, now).prepaid_gas(Gas::from_tgas(tgas)).build());
}

/// A fresh factory with the mainnet default code timelock (no `ft` key).
fn factory() -> Factory {
    env::set_blockchain_interface(near_sdk::MockedBlockchain::new(
        ctx(ADMIN, 0, T0).build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        vec![],
        Default::default(),
        Default::default(),
        None,
    ));
    Factory::new(
        aid(ADMIN),
        [7u8; 32].into(),
        FeeConfig { fee_bps: 75, fee_recipient: aid("fees.near") },
        vec![],
        aid("wrap.near"),
        None,
    )
}

fn code() -> Vec<u8> {
    b"\0asm-the-next-factory-code".to_vec()
}

fn hash_of(c: &[u8]) -> Base58CryptoHash {
    Base58CryptoHash::from(env::sha256_array(c))
}

fn proposed(f: &mut Factory) -> Base58CryptoHash {
    set(ADMIN, 1, T0);
    let h = hash_of(&code());
    f.propose_factory_code(h);
    h
}

fn staged(f: &mut Factory) -> Base58CryptoHash {
    let h = proposed(f);
    set_input("anyone.near", 10u128.pow(24), T0, code());
    f.stage_factory_code();
    h
}

fn has_event(name: &str) -> bool {
    get_logs().iter().any(|l| l.contains(&format!("\"event\":\"{name}\"")))
}

// L1
#[test]
#[should_panic(expected = "E_NOT_ADMIN")]
fn propose_admin_only() {
    let mut f = factory();
    set("stranger.near", 1, T0);
    f.propose_factory_code(hash_of(&code()));
}

#[test]
#[should_panic(expected = "1 yoctoNEAR")]
fn propose_needs_one_yocto() {
    let mut f = factory();
    set(ADMIN, 0, T0);
    f.propose_factory_code(hash_of(&code()));
}

// L2 (1.4.0: no wait; `eta_ns` is the proposal's time)
#[test]
fn propose_appliable_at_once() {
    let mut f = factory();
    let h = proposed(&mut f);
    assert!(has_event("factory_code_proposed"));
    let s = f.get_factory_code_state();
    let p = s.pending.expect("pending");
    assert_eq!(p.code_hash, h);
    assert_eq!(p.eta_ns.0, T0);
    assert!(!s.staged);
    assert_eq!(s.version, FACTORY_VERSION);
    assert_eq!(s.lever_timelock_ns.0, 0);
}

/// 1.3.1 read a fresh test factory's `ft`; 1.4.0 ignores it (nothing waits).
#[test]
fn a_code_timelock_key_changes_nothing() {
    let mut f = factory();
    env::storage_write(b"ft", &60_000_000_000u64.to_le_bytes());
    proposed(&mut f);
    assert_eq!(f.get_factory_code_state().pending.unwrap().eta_ns.0, T0);
}

// L3
#[test]
fn repropose_drops_staged() {
    let mut f = factory();
    staged(&mut f);
    assert!(f.get_factory_code_state().staged);
    set(ADMIN, 1, T0 + 2);
    f.propose_factory_code(hash_of(b"other"));
    let s = f.get_factory_code_state();
    assert!(!s.staged);
    assert_eq!(s.pending.unwrap().eta_ns.0, T0 + 2);
}

// L4
#[test]
fn cancel_rules() {
    let mut f = factory();
    staged(&mut f);
    set(ADMIN, 1, T0 + 2);
    f.cancel_factory_code();
    assert!(has_event("factory_code_cancelled"));
    let s = f.get_factory_code_state();
    assert!(s.pending.is_none() && !s.staged);
}

#[test]
#[should_panic(expected = "E_NOT_ADMIN")]
fn cancel_admin_only() {
    let mut f = factory();
    proposed(&mut f);
    set("stranger.near", 1, T0);
    f.cancel_factory_code();
}

#[test]
#[should_panic(expected = "E_NO_PENDING")]
fn cancel_nothing_pending() {
    let mut f = factory();
    set(ADMIN, 1, T0);
    f.cancel_factory_code();
}

// L5
#[test]
#[should_panic(expected = "E_NO_PENDING")]
fn stage_needs_proposal() {
    let mut f = factory();
    set_input("anyone.near", 10u128.pow(24), T0, code());
    f.stage_factory_code();
}

// L6
#[test]
#[should_panic(expected = "E_CODE_HASH")]
fn stage_wrong_hash() {
    let mut f = factory();
    proposed(&mut f);
    set_input("anyone.near", 10u128.pow(24), T0, b"not the proposed code".to_vec());
    f.stage_factory_code();
}

// L7
#[test]
#[should_panic(expected = "E_STAGED")]
fn stage_twice() {
    let mut f = factory();
    staged(&mut f);
    set_input("anyone.near", 10u128.pow(24), T0 + 2, code());
    f.stage_factory_code();
}

// L8
#[test]
#[should_panic(expected = "E_DEPOSIT")]
fn stage_deposit_short() {
    let mut f = factory();
    proposed(&mut f);
    set_input("anyone.near", 1, T0, code());
    f.stage_factory_code();
}

#[test]
fn stage_refunds_excess_exactly() {
    let mut f = factory();
    proposed(&mut f);
    let deposit = 10u128.pow(24);
    set_input("anyone.near", deposit, T0, code());
    let before = env::storage_usage();
    f.stage_factory_code();
    let cost = env::storage_byte_cost().as_yoctonear() * u128::from(env::storage_usage() - before);
    assert!(cost > 0);
    let refund = get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == aid("anyone.near"))
        .flat_map(|r| r.actions.iter())
        .find_map(|a| match a {
            MockAction::Transfer { deposit, .. } => Some(deposit.as_yoctonear()),
            _ => None,
        })
        .expect("refund");
    assert_eq!(refund, deposit - cost);
    assert!(has_event("factory_code_staged"));
}

// L20: anyone may stage the proposed bytes
#[test]
fn stage_by_anyone() {
    let mut f = factory();
    staged(&mut f);
    assert!(f.get_factory_code_state().staged);
}

// L9 (1.4.0, time-rules F2: the 72 h is gone): apply in the block the bytes were staged in
#[test]
fn f2_lever_applies_at_once() {
    let mut f = factory();
    staged(&mut f);
    set("anyone.near", 0, T0);
    let _ = f.apply_factory_code();
    assert!(has_event("factory_code_apply_scheduled"));
    assert!(get_created_receipts().iter().any(|r| r.receiver_id == aid(FACTORY)));
}

// L10
#[test]
#[should_panic(expected = "E_NOT_STAGED")]
fn apply_needs_staged() {
    let mut f = factory();
    proposed(&mut f);
    set("anyone.near", 0, T0);
    let _ = f.apply_factory_code();
}

// L11
#[test]
#[should_panic(expected = "E_GAS")]
fn apply_min_gas() {
    let mut f = factory();
    staged(&mut f);
    set_gas("anyone.near", T0, 199);
    let _ = f.apply_factory_code();
}

// L12 (the batch; the real deploy runs in the sandbox test)
#[test]
fn apply_schedules_deploy_then_migrate_and_changes_nothing() {
    let mut f = factory();
    let h = staged(&mut f);
    set("anyone.near", 0, T0);
    let _ = f.apply_factory_code();
    let rs = get_created_receipts();
    let r = rs.iter().find(|r| r.receiver_id == aid(FACTORY)).expect("batch on the factory");
    match (&r.actions[0], &r.actions[1]) {
        (
            MockAction::DeployContract { code: c, .. },
            MockAction::FunctionCallWeight { method_name, args, attached_deposit, .. },
        ) => {
            assert_eq!(c, &code());
            assert_eq!(method_name, b"migrate_factory");
            assert_eq!(attached_deposit.as_yoctonear(), 0);
            let a: serde_json::Value = serde_json::from_slice(args).unwrap();
            assert_eq!(a["from"], FACTORY_VERSION);
            assert_eq!(a["code_hash"], serde_json::json!(h));
        }
        other => panic!("unexpected batch {other:?}"),
    }
    // apply itself leaves the proposal and the bytes (a failed batch can be retried)
    let s = f.get_factory_code_state();
    assert!(s.pending.is_some() && s.staged);
}

// L15: `#[private]` is enforced by the wasm entry point only, so it is a sandbox test
// (contracts/tests/tests/factory_lever.rs::migrate_factory_private).

fn as_self(now: u64) {
    set(FACTORY, 0, now);
}

#[test]
fn migrate_factory_hands_over_and_clears() {
    let mut f = factory();
    let h = staged(&mut f);
    as_self(T0);
    f.migrate_factory(FROM.into(), h);
    assert!(has_event("factory_code_applied"));
    let s = f.get_factory_code_state();
    assert!(s.pending.is_none() && !s.staged);
}

// L16: 1.3.0 has no lever and 1.3.1 was never deployed: 1.4.0 accepts only itself
#[test]
fn migrate_factory_unaccepted_from() {
    for from in ["1.3.0", "1.3.1", "1.4.0-lever-test", "1.4.1"] {
        let mut f = factory();
        let h = staged(&mut f);
        as_self(T0);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f.migrate_factory(from.into(), h)));
        let e = r.expect_err(from);
        assert!(e.downcast_ref::<String>().is_some_and(|m| m.contains("E_MIGRATE_FROM")), "{from}");
    }
    assert_eq!(MIGRATE_FROM, &["1.4.0"]);
}

// L13 / L14: a cancel or a first apply landed between apply and the batch
#[test]
#[should_panic(expected = "E_NO_PENDING")]
fn migrate_factory_after_cancel_reverts() {
    let mut f = factory();
    let h = staged(&mut f);
    set(ADMIN, 1, T0 + 5);
    f.cancel_factory_code();
    as_self(T0 + 6);
    f.migrate_factory(FROM.into(), h);
}

#[test]
#[should_panic(expected = "E_CODE_HASH")]
fn migrate_factory_wrong_hash() {
    let mut f = factory();
    staged(&mut f);
    as_self(T0);
    f.migrate_factory(FROM.into(), hash_of(b"other"));
}

/// 1.4.0: the hand-over runs in the proposal's own block (no eta to wait for).
#[test]
fn migrate_factory_same_block() {
    let mut f = factory();
    let h = staged(&mut f);
    as_self(T0);
    f.migrate_factory(FROM.into(), h);
    assert!(f.get_factory_code_state().pending.is_none());
}

// L22: the lever touches only `fk` / `fq`
#[test]
fn lever_touches_only_fk_fq() {
    let mut f = factory();
    set(ADMIN, 0, T0);
    let cfg = serde_json::to_string(&f.get_config()).unwrap();
    let admin = serde_json::to_string(&f.get_admin_state()).unwrap();
    let h = staged(&mut f);
    as_self(T0);
    f.migrate_factory(FROM.into(), h);
    assert_eq!(serde_json::to_string(&f.get_config()).unwrap(), cfg);
    assert_eq!(serde_json::to_string(&f.get_admin_state()).unwrap(), admin);
}

// L18: the factory callbacks keep their 1.3.0 names and argument shapes (a hop never strands a
// create, refund or auth in flight). The strings are the 1.3.0 source (a771c591).
#[test]
fn callback_signatures_unchanged() {
    let src = include_str!("lib.rs");
    for sig in [
        "pub fn on_create(&mut self, owner: AccountId, account: AccountId, deposit: U128) -> Option<AccountId>",
        "pub fn on_intents_executed(\n        &mut self,\n        owner: AccountId,\n        msg: String,\n        nonce: near_sdk::json_types::Base64VecU8,\n    )",
        "pub fn on_auth(&mut self, signer_id: AccountId, msg: String)",
        "pub fn on_create_intents(&mut self, owner: AccountId, account: AccountId, deposit: U128)",
        "pub fn on_refund(\n        &mut self,\n        owner: AccountId,\n        near: U128,\n        wnear: U128,\n        #[callback_result] used: Result<U128, PromiseError>,\n    )",
    ] {
        assert!(src.contains(sig), "callback signature changed: {sig}");
    }
}

// M2 (review of 1.3.1) is void in 1.4.0 (there is no window to restart): staging later keeps the
// proposal as it was, and it applies at once
#[test]
fn stage_later_keeps_the_proposal() {
    let mut f = factory();
    let h = proposed(&mut f);
    let late = T0 + 10;
    set_input("anyone.near", 10u128.pow(24), late, code());
    f.stage_factory_code();
    assert_eq!(f.get_factory_code_state().pending.unwrap().eta_ns.0, T0);
    set("anyone.near", 0, late);
    let _ = f.apply_factory_code();
    as_self(late);
    f.migrate_factory(FROM.into(), h);
    assert!(f.get_factory_code_state().pending.is_none());
}

// an admin change mid-proposal: the new admin controls the lever, the old one no longer does
#[test]
fn admin_change_mid_proposal() {
    let mut f = factory();
    proposed(&mut f);
    set(ADMIN, 1, T0 + 1);
    f.propose_admin(aid("dao2.near"));
    set("dao2.near", 1, T0 + 2);
    f.accept_admin();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        set(ADMIN, 1, T0 + 3);
        f.cancel_factory_code();
    }));
    assert!(r.expect_err("old admin").downcast_ref::<String>().is_some_and(|m| m.contains("E_NOT_ADMIN")));
    set("dao2.near", 1, T0 + 4);
    f.cancel_factory_code();
    assert!(f.get_factory_code_state().pending.is_none());
}

// proposing the code already running is allowed (a no-op hop)
#[test]
fn propose_current_code_allowed() {
    let mut f = factory();
    set(ADMIN, 1, T0);
    f.propose_factory_code(hash_of(&code()));
    set(ADMIN, 1, T0 + 1);
    f.propose_factory_code(hash_of(&code()));
    assert_eq!(f.get_factory_code_state().pending.unwrap().eta_ns.0, T0 + 1);
}
