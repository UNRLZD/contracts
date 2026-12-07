//! v1.7.0 WP10 (plan §5.12, O-14, O-09; docs/money-flows/247-gas-key.md §2-§3, the U rows): the
//! automation slot. Test names carry the checklist's row (A*, B*, C*, D*, E*) where one applies.
use super::v170_config::events;
use super::v170_frozen::*;
use super::*;
use crate::automation::AutomationMode;
use crate::platform::model::*;
use crate::platform::roles::{self, F_DEAD, F_DELETING, F_NEXT, F_RETIRED, F_REV_DEVICE, F_REV_OWNER};

const H: u64 = 3_600 * 1_000_000_000;

fn pk(i: u8) -> PublicKey {
    let mut b = vec![0u8];
    b.extend([i; 32]);
    PublicKey::try_from(b).unwrap()
}

/// A platform relayer addition `key` at `slot` (32..224), applied (what a sync writes in `pc`).
fn list(key: &PublicKey, slot: u8) {
    records(|r| {
        let pc = r.pc.get_or_insert_with(|| crate::platform::records::Pc::compiled(100));
        pc.atoms.push((ItemKey::new(S_RELAYER, RELAYER_ADD, &String::from(key)), Val::Key(Some(slot))));
        pc.mark_relayer_was(slot);
    });
}

/// An account whose automation key `auto_pk()` is a listed platform key (slot 32), installed and
/// current (the base helper's install, as a 1.6.0 receipt lands it).
fn listed_account() -> TradingAccount {
    let c = account_with(&[]);
    list(&auto_pk(), 32);
    c
}

/// `on_automation_set` as the code schedules it (`kind`, `lanes`), the AddKey `ok` or failed.
fn landed(c: &mut TradingAccount, key: &PublicKey, ok: bool, kind: &str, lanes: Option<u32>) {
    cb(if ok { PromiseResult::Successful(vec![]) } else { PromiseResult::Failed }, 10 * NEAR, T0 + 50);
    c.on_automation_set(key.clone(), None, Some(true), Some(kind.into()), lanes);
}

fn owner_at(now: u64) {
    ctx("owner.near", 1, 10 * NEAR, now);
}

/// A relayer-signable sell order on Rhea classic, and its fire's ops.
fn sell_order(c: &mut TradingAccount) -> u64 {
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    c.place_order(
        a(MEME),
        a("wrap.near"),
        U128(1000),
        U128(5),
        "{}".into(),
        U64(T0 + 30 * 24 * H),
        vec![a(RHEA)],
    )
    .0
}

fn sell_ops() -> Vec<Op> {
    vec![sell_on(RHEA, classic_msg(MEME, "wrap.near", Some(1000), 5))]
}

fn fire(c: &mut TradingAccount, key: &PublicKey, id: u64, now: u64) -> String {
    ctx_pk(me().as_str(), Some(key.clone()), 0, now);
    outcome(|| c.execute_order(U64(id), sell_ops(), None, crate::tests::rev(U64(id))))
}

fn flags(key: &PublicKey) -> u8 {
    roles::load_rl().flags(key)
}

fn current(c: &TradingAccount) -> Option<PublicKey> {
    c.get_automation().current
}

fn device_exec(c: &mut TradingAccount, op: Op, id: &str, now: u64) -> String {
    ctx(me().as_str(), 0, 10 * NEAR, now);
    outcome(|| exec(c, vec![op], id, 2 * NEAR))
}

/// The device's pause (`Op::PauseAutomation`, C70-81) at `now`.
fn device_pause(c: &mut TradingAccount, now: u64) {
    assert_eq!(device_exec(c, Op::PauseAutomation {}, "pause", now), "ok");
}

fn rotate_op(key: &PublicKey, gas: bool, mode: Option<AutomationMode>) -> Op {
    Op::RotateAutomation { public_key: key.clone(), gas_key: gas, allowance: U128(NEAR), mode }
}

/// Every key action this context created: (kind, key, lanes or allowance).
fn key_actions() -> Vec<(&'static str, String, u128)> {
    get_created_receipts()
        .into_iter()
        .flat_map(|r| r.actions.into_iter())
        .filter_map(|x| match x {
            MockAction::AddGasKeyWithFunctionCall {
                public_key, num_nonces, allowance, method_names, ..
            } => {
                assert!(allowance.is_none(), "a gas key carries no allowance");
                assert_eq!(method_names, vec![b"execute_order".to_vec()]);
                Some(("add_gas", public_key.to_string(), num_nonces as u128))
            }
            MockAction::AddKeyWithFunctionCall { public_key, allowance, .. } => {
                Some(("add", public_key.to_string(), allowance.map_or(0, |x| x.as_yoctonear())))
            }
            MockAction::DeleteKey { public_key, .. } => Some(("delete", public_key.to_string(), 0)),
            // queue-contract Q9 (automation-gas.md R1): the account never funds a gas key, on any path
            MockAction::TransferToGasKey { public_key, deposit, .. } => {
                panic!("the account funded gas key {public_key} with {}", deposit.as_yoctonear())
            }
            _ => None,
        })
        .collect()
}

fn s(k: &PublicKey) -> String {
    String::from(k)
}

// ======================= A. install and convert =======================

/// A1/A13 (`owner_set_automation_key{gas_key}`): a NEP-611 gas key, `gas_key_nonces` lanes (4 by
/// default), no allowance, `execute_order` only; it joins the role set before its AddKey lands and
/// becomes current (with `ag`) only in the success callback; the old key is retired, never in the
/// same batch.
#[test]
fn a1_owner_installs_a_gas_key() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    assert_eq!(
        key_actions(),
        vec![("add_gas", s(&pk(9)), 4)],
        "AddKey(gas) only: no DeleteKey of the old key"
    );
    assert!(c.get_automation().keys.iter().any(|k| k.public_key == pk(9)));
    assert_eq!(current(&c), Some(auto_pk()), "current until the AddKey lands");
    landed(&mut c, &pk(9), true, "now", Some(4));
    assert_eq!(current(&c), Some(pk(9)));
    assert_eq!(crate::automation::gas_lanes(&pk(9)), Some(4));
    assert_eq!(flags(&auto_pk()) & F_RETIRED, F_RETIRED, "the old key is retired");
}

/// A2 (fact 1): a gas key never carries an allowance; lanes past the ceiling are refused.
#[test]
fn a12_lanes_bounds() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    assert_eq!(outcome(|| c.owner_set_automation_key(pk(9), U128(0), Some(true), Some(17))), "E_LANES");
    assert_eq!(outcome(|| c.owner_set_automation_key(pk(9), U128(0), Some(true), Some(0))), "E_LANES");
    owner_at(T0 + 3);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), Some(16));
    assert_eq!(key_actions(), vec![("add_gas", s(&pk(9)), 16)]);
}

/// A3 / FR3: a failed AddKey leaves the old key current and firing; the failed key leaves the set.
#[test]
fn a3_failed_add_keeps_the_old_key() {
    let mut c = listed_account();
    let id = sell_order(&mut c);
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), false, "now", Some(4));
    assert_eq!(current(&c), Some(auto_pk()));
    assert!(!is_relayer(&pk(9)));
    assert_eq!(crate::automation::gas_lanes(&pk(9)), None);
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 60), "ok");
}

/// A5 / G19: same-key conversion refused (`E_SAME_KEY`); A16: a key in any role set refused
/// (`E_KEY_IN_ROLE`), except the current plain key's refill: one DeleteKey + AddKey batch.
#[test]
fn a5_a16_same_key_and_role_keys() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    assert_eq!(outcome(|| c.owner_set_automation_key(auto_pk(), U128(0), Some(true), None)), "E_SAME_KEY");
    // the refill: same key, plain, a fresh allowance
    owner_at(T0 + 3);
    c.owner_set_automation_key(auto_pk(), U128(2 * NEAR), None, None);
    assert_eq!(key_actions(), vec![("delete", s(&auto_pk()), 0), ("add", s(&auto_pk()), 2 * NEAR)]);
    landed(&mut c, &auto_pk(), true, "refill", None);
    assert_eq!(current(&c), Some(auto_pk()));
    // a retired key is in the role set: never installed again
    owner_at(T0 + 4);
    c.owner_set_automation_key(pk(9), U128(NEAR), None, None);
    landed(&mut c, &pk(9), true, "now", None);
    owner_at(T0 + 5);
    assert_eq!(outcome(|| c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None)), "E_KEY_IN_ROLE");
    // a refill while the current key's DeleteKey is in flight
    let mut rl = roles::load_rl();
    rl.set_flags(&pk(9), |f| f | F_DELETING);
    roles::save(&rl);
    owner_at(T0 + 6);
    assert_eq!(outcome(|| c.owner_set_automation_key(pk(9), U128(NEAR), None, None)), "E_KEY_IN_ROLE");
}

/// A4/A6 (convert via `next`): a device rotation from the listed plain key to a listed gas key;
/// both fire until `next`'s first fire promotes it; then the old key is refused.
#[test]
fn a4_rotation_via_next_promotes_on_first_fire() {
    let mut c = listed_account();
    list(&pk(9), 33);
    let id = sell_order(&mut c);
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 2), "ok");
    assert_eq!(key_actions(), vec![("add_gas", s(&pk(9)), 4)]);
    // the callback the code scheduled: a device rotation without `mode` lands as `next`
    let (m, v) = scheduled();
    assert_eq!(
        (m.as_str(), v["kind"].as_str(), v["lanes"].as_u64()),
        ("on_automation_set", Some("next"), Some(4))
    );
    landed(&mut c, &pk(9), true, v["kind"].as_str().unwrap(), v["lanes"].as_u64().map(|x| x as u32));
    assert_eq!((current(&c), flags(&pk(9)) & F_NEXT), (Some(auto_pk()), F_NEXT));
    // the old key still fires (an order fire settles; the order reopens on a failed swap)
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 60), "ok");
    let (m, v) = scheduled();
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 61);
    super::v170_deliver::deliver(&mut c, &m, &v);
    // next's first fire promotes it
    assert_eq!(fire(&mut c, &pk(9), id, T0 + 62), "ok");
    assert_eq!(current(&c), Some(pk(9)));
    assert!(events("automation_promoted").iter().any(|d| d["public_key"] == s(&pk(9))));
    assert_eq!(flags(&auto_pk()) & F_RETIRED, F_RETIRED);
    let (m, v) = scheduled();
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 63);
    super::v170_deliver::deliver(&mut c, &m, &v);
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 64), "E_AUTOMATION_RETIRED");
}

/// A9 / O-09: a device never replaces an owner-chosen (unlisted) key, never rotates to an unlisted
/// or refused key, and a plain key's allowance is bounded and counted toward the day's spend.
#[test]
fn a9_device_rotation_rules() {
    let mut c = account_with(&[]); // auto_pk() unlisted: the owner chose it
    list(&pk(9), 33);
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 2), "E_AUTOMATION_KEY");
    list(&auto_pk(), 32);
    assert_eq!(
        device_exec(&mut c, rotate_op(&pk(8), true, None), "r2", T0 + 3),
        "E_KEY_REFUSED",
        "unlisted to"
    );
    let mut op = rotate_op(&pk(9), false, None);
    if let Op::RotateAutomation { allowance, .. } = &mut op {
        *allowance = U128(LIMITS[L_MAX_AUTOMATION_ALLOWANCE].default + 1);
    }
    assert_eq!(device_exec(&mut c, op, "r3", T0 + 4), "E_ALLOWANCE");
    // a listed key the platform refuses is never a rotation's target
    list(&pk(7), 34);
    records(|r| r.px.get_or_insert_with(|| crate::platform::records::Px::empty(0)).refuse_key(34));
    assert_eq!(
        device_exec(&mut c, rotate_op(&pk(7), true, None), "r3b", T0 + 4),
        "E_KEY_REFUSED",
        "refused to"
    );
    // the plain key's 1 N allowance is spend: 2 N max_in, 5 N a day
    let before = c.day.spent_yocto;
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), false, None), "r4", T0 + 5), "ok");
    assert_eq!(c.day.spent_yocto - before, NEAR);
}

/// A15: a rotation replaces an unfired `next` (busy only while an install is in flight); A14:
/// `retire_now` makes the new key current at once and retires the old one.
#[test]
fn a14_a15_retire_now_and_replacing_next() {
    let mut c = listed_account();
    list(&pk(8), 33);
    list(&pk(9), 34);
    device_exec(&mut c, rotate_op(&pk(8), true, None), "r1", T0 + 2);
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r2", T0 + 3), "E_AUTOMATION_BUSY");
    landed(&mut c, &pk(8), true, "next", Some(4));
    assert_eq!(
        device_exec(&mut c, rotate_op(&pk(9), true, Some(AutomationMode::RetireNow)), "r3", T0 + 4),
        "ok"
    );
    assert_eq!(scheduled().1["kind"].as_str(), Some("now"), "retire_now lands as now");
    landed(&mut c, &pk(9), true, "now", Some(4));
    assert_eq!(current(&c), Some(pk(9)));
    assert_eq!(flags(&pk(8)) & (F_NEXT | F_RETIRED), F_RETIRED, "the unfired next is retired");
    assert_eq!(flags(&auto_pk()) & F_RETIRED, F_RETIRED);
}

/// A18: an AddKey that lands after `ai` stopped naming it (an owner revoke with delete vacated the
/// slot) is retired, never current, in both orders.
#[test]
fn a18_late_addkey_after_vacate_is_never_current() {
    for vacate_first in [true, false] {
        let mut c = listed_account();
        owner_at(T0 + 2);
        c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
        if vacate_first {
            owner_at(T0 + 3);
            c.owner_revoke_automation();
            landed(&mut c, &pk(9), true, "now", Some(4));
        } else {
            landed(&mut c, &pk(9), true, "now", Some(4));
            owner_at(T0 + 3);
            c.owner_revoke_automation();
        }
        assert_eq!(current(&c), None, "vacated first: {vacate_first}");
        assert_eq!(flags(&pk(9)) & F_RETIRED, F_RETIRED);
        assert!(is_relayer(&pk(9)), "never a device");
    }
}

/// A18 (1.6.0 receipts): an install begun on 1.6.0 (DeleteKey(old) + AddKey(new) in one batch)
/// whose receipt lands after a 1.7.0 owner vacate is retired, never current; the vacate's sweep
/// never sends a DeleteKey of the key being installed; the two DeleteKeys of the old key race
/// harmlessly (the loser finds it already out of the set: no dead key, no entry left).
#[test]
fn a18_a_160_install_vacated_before_its_receipt_is_never_current() {
    let mut c = listed_account();
    env::storage_write(b"ar", &near_sdk::borsh::to_vec(&vec![auto_pk(), pk(9)]).unwrap());
    env::storage_write(b"ai", &near_sdk::borsh::to_vec(&pk(9)).unwrap());
    owner_at(T0 + 3);
    c.owner_revoke_automation();
    assert_eq!(key_actions(), vec![("delete", s(&auto_pk()), 0)], "never the key being installed");
    assert_eq!(flags(&pk(9)), F_RETIRED | F_DELETING);
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 4);
    c.on_automation_set(pk(9), Some(auto_pk()), Some(true), None, None);
    assert_eq!(current(&c), None, "vacated: never current");
    assert_eq!(flags(&pk(9)), F_RETIRED, "retired, deletable");
    assert!(!is_relayer(&auto_pk()), "the 1.6.0 batch deleted it");
    // the vacate's DeleteKey of the old key lost the race
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 5);
    c.on_relayer_key_deleted(auto_pk());
    assert!(!is_relayer(&auto_pk()) && events("relayer_key_dead").is_empty());
    assert_eq!(roles::load_rl().with(u8::MAX), vec![pk(9)], "no entry left for the old key");
    anyone_late(T0 + 6);
    c.retry_dead_keys();
    assert_eq!(key_actions(), vec![("delete", s(&pk(9)), 0)]);
}

/// The owner's door never reads the platform config: a record this code can't read (after a downgrade) never blocks
/// the owner's install; its lanes default to the compiled `gas_key_nonces` (4). A device rotation reads it and fails
/// closed.
#[test]
fn a19_the_owner_door_reads_no_config() {
    let mut c = listed_account();
    env::storage_write(b"pc", &[0xEE, 1, 2, 3]);
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 2), "E_STATE");
    owner_at(T0 + 3);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    assert_eq!(key_actions(), vec![("add_gas", s(&pk(9)), 4)]);
}

// ======================= B. funding =======================

/// queue-contract Q9 (automation-gas.md R1, design A): no door moves the account's NEAR into a gas key. The device op
/// `FundAutomationGas` and the signed owner op `fund_automation_gas` no longer decode (the predecessor door
/// `owner_fund_automation_gas` is gone from the exports, scripts/exports/trading-account.txt), `get_automation` has no
/// `gas_funded`, and the retired limit row is no config item. Every test reading `key_actions` also fails on any
/// TransferToGasKey the account sends.
#[test]
fn q9_no_door_funds_a_gas_key() {
    let op = serde_json::from_value::<Vec<Op>>(serde_json::json!([{"FundAutomationGas": {"amount": "1"}}]));
    let e = op.expect_err("the device op decodes").to_string();
    assert!(e.starts_with("unknown variant `FundAutomationGas`, expected one of "), "{e}");
    let op = serde_json::from_value::<Vec<crate::owner::OwnerOp>>(
        serde_json::json!([{"op": "fund_automation_gas", "amount": "1"}]),
    );
    let e = op.expect_err("the owner op decodes").to_string();
    assert!(e.starts_with("unknown variant `fund_automation_gas`, expected one of "), "{e}");
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4));
    let a = serde_json::to_value(c.get_automation()).unwrap();
    let fields: Vec<&String> = a.as_object().unwrap().keys().collect();
    assert_eq!(fields, ["current", "installing", "keys"], "no gas_funded: {a}");
    assert!(limit_index("max_gas_fund").is_none());
    assert!(limit_index("retired_max_gas_fund").is_none());
}

// ======================= C. firing =======================

/// The gas charge (plan §5.12): a gas key's fire charges no gas to the day; a plain key's does. Both log the gas
/// they attached (C70-64, below).
#[test]
fn c1_gas_key_fires_charge_no_day_gas() {
    for gas in [false, true] {
        let mut c = listed_account();
        if gas {
            owner_at(T0 + 2);
            c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
            landed(&mut c, &pk(9), true, "now", Some(4));
        }
        let key = if gas { pk(9) } else { auto_pk() };
        let id = sell_order(&mut c);
        let before = c.get_day().gas_spent_yocto.0;
        assert_eq!(fire(&mut c, &key, id, T0 + 60), "ok");
        assert_eq!(c.get_day().gas_spent_yocto.0 == before, gas, "gas key {gas}");
    }
}

/// C70-64 (docs/audit/v170-wp10-review.md n5; plan §5.12 "logged in the event for monitoring"): a fire logs the gas
/// it attached in `execute`'s `gas_spend`, priced as the day cap prices gas (prepaid x GAS_PRICE_BOUND), whoever
/// pays it. A gas key's fire charges none of it: the day's gas tally is unchanged, its settle's `relayer_gas` (what
/// a reopen gives back to the day) is 0, and a relayer buy's weekly charge (an owner-set allowance) is its spend
/// alone; a plain key's fire is charged that same figure, in all three. Red on bd70765ce: a gas key's `gas_spend`
/// is "0".
#[test]
fn c70_64_gas_key_fire_logs_its_prepaid_gas() {
    let attached = u128::from(300 * TGAS) * GAS_PRICE_BOUND;
    for gas in [false, true] {
        let mut c = listed_account();
        if gas {
            owner_at(T0 + 2);
            c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
            landed(&mut c, &pk(9), true, "now", Some(4));
        }
        let key = if gas { pk(9) } else { auto_pk() };
        let charged = if gas { 0 } else { attached };
        // a sell: the event, the day's tally, the settle's relayer_gas
        let id = sell_order(&mut c);
        let before = c.get_day().gas_spent_yocto.0;
        assert_eq!(fire(&mut c, &key, id, T0 + 60), "ok");
        assert_eq!(events("execute")[0]["gas_spend"], attached.to_string(), "gas key {gas}: logged");
        assert_eq!(c.get_day().gas_spent_yocto.0 - before, charged, "gas key {gas}: day tally");
        assert_eq!(scheduled().1["relayer_gas"], charged.to_string(), "gas key {gas}: relayer_gas");
        // a buy with an owner-set weekly allowance: charged its spend (+ the gas a plain key charges)
        owner_at(T0 + 61);
        c.owner_set_relayer_allowance(U128(NEAR));
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 62);
        let amount = NEAR / 10;
        let buy = c
            .place_order(
                a("wrap.near"),
                a(MEME),
                U128(amount),
                U128(5),
                "{}".into(),
                U64(T0 + 24 * H),
                vec![a(RHEA)],
            )
            .0;
        ctx_pk(me().as_str(), Some(key.clone()), 0, T0 + 63);
        let op = Op::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a(RHEA),
            amount: U128(amount),
            msg: classic_msg("wrap.near", MEME, Some(amount), 5),
            gas: U64(100 * TGAS),
        };
        let ops = crate::tests::out_regs(&c, Some(buy), vec![op]);
        assert_eq!(outcome(|| c.execute_order(U64(buy), ops, None, crate::tests::rev(U64(buy)))), "ok");
        let spend = amount + amount / 100;
        assert_eq!(
            events("execute")[0]["gas_spend"],
            attached.to_string(),
            "gas key {gas}: a buy logs it too"
        );
        assert_eq!(c.get_relayer_week().spent_yocto.0, spend + charged, "gas key {gas}: weekly charge");
    }
}

/// C70-83: a gas key's fire charges no day gas (its settle's `relayer_gas` is 0), yet its settle measures the
/// dust floor on the gas the fire needs (its 100 TGas swap's budget, whoever pays it): a partial fill of 600 of
/// 1000 MEME leaves min_out 2 yocto wNEAR, under that floor, so the order completes (`order_filled` with `dust`).
#[test]
fn c70_83_gas_key_fire_measures_its_floor() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4));
    let id = sell_order(&mut c);
    assert_eq!(fire(&mut c, &pk(9), id, T0 + 60), "ok");
    assert_eq!(scheduled().1["relayer_gas"], "0", "nothing charged");
    super::v170_fires::settle_scheduled(&mut c, PromiseResult::Successful(b"\"600\"".to_vec()), false);
    assert!(c.get_order(U64(id)).is_none(), "completed");
    assert_eq!(
        events("order_filled")[0]["dust"],
        (u128::from(fires::canonical_fire_gas(false, false)) * crate::GAS_PRICE_BOUND).to_string()
    );
}

/// C8 / G17: the same key rule in `fire_continuation`: a retired key's continuation is refused.
#[test]
fn c8_continuation_retired_key_refused() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4));
    let cid = funded_buy_route_on("co1", &[DCL]);
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 60);
    let pull = Op::IntentsPull(crate::chain::exec::IntentsPull { token: a(Q), amount: U128(1_000) });
    assert_eq!(
        outcome(|| c.execute_order(U64(cid), vec![pull.clone()], None, crate::tests::rev(U64(cid)))),
        "E_AUTOMATION_RETIRED"
    );
    ctx_pk(me().as_str(), Some(pk(9)), 0, T0 + 61);
    assert_ne!(
        outcome(|| c.execute_order(U64(cid), vec![pull], None, crate::tests::rev(U64(cid)))),
        "E_AUTOMATION_RETIRED"
    );
}

// ======================= D. revocation, rotation, dead keys =======================

/// 1.6.0's `automation_revoked` log, byte for byte (UNRLZD/contracts@fa50eb18 = cca18512
/// trading-account/src/lib.rs:2802, `clear_automation`).
const V160_REVOKED: &str =
    "EVENT_JSON:{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"automation_revoked\",\"data\":{}}";

/// C70-81 (plan D10, X70-01): the device's `revoke_automation` keeps 1.6.0's meaning, events
/// included: the slot vacated, the key's DeleteKey then `on_relayer_key_deleted{public_key}`
/// (cca18512 lib.rs:1701, :2795, :3281), exactly 1.6.0's log; the callback drops the key from the
/// role set and logs 1.6.0's `relayer_key_deleted{public_key, ok}` (:1986-:1993).
/// RED on a35bddc0d: it paused (`{"by":"device","delete":false}`, the key kept, no DeleteKey).
#[test]
fn c70_81_device_revoke_has_160s_effects_and_events() {
    let mut c = listed_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    c.revoke_automation();
    assert_eq!(get_logs(), vec![V160_REVOKED.to_string()]);
    assert_eq!(key_actions(), vec![("delete", s(&auto_pk()), 0)]);
    assert_eq!(
        super::v170_frozen::self_calls(),
        vec![("on_relayer_key_deleted".to_string(), serde_json::json!({"public_key": s(&auto_pk())}))]
    );
    assert_eq!(current(&c), None);
    assert!(is_relayer(&auto_pk()), "a relayer until its DeleteKey is confirmed (C1-M1)");
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 3);
    c.on_relayer_key_deleted(auto_pk());
    assert_eq!(
        get_logs(),
        vec![format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"relayer_key_deleted\",\"data\":{{\"public_key\":\"{}\",\"ok\":true}}}}",
            s(&auto_pk())
        )]
    );
    assert!(!is_relayer(&auto_pk()));
    assert!(c.get_automation().keys.is_empty());
}

/// D1/D1b/B7 (C70-81: the pause doors): a device pause refuses the slot at once and keeps the key (no
/// DeleteKey); only the device's own pause is lifted by `ResumeAutomation`; an owner pause only by the
/// owner. Each logs `automation_paused{by}`, never 1.6.0's `automation_revoked`.
#[test]
fn d1_pause_and_resume() {
    let mut c = listed_account();
    let id = sell_order(&mut c);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    assert_eq!(outcome(|| exec(&mut c, vec![Op::PauseAutomation {}], "p", 2 * NEAR)), "ok");
    assert!(key_actions().is_empty(), "the key is kept: nothing deleted, nothing burns");
    assert_eq!(
        get_logs(),
        vec!["EVENT_JSON:{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"automation_paused\",\"data\":{\"by\":\"device\"}}".to_string()]
    );
    assert_eq!(flags(&auto_pk()) & F_REV_DEVICE, F_REV_DEVICE);
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 3), "E_AUTOMATION_RETIRED");
    assert_eq!(device_exec(&mut c, Op::ResumeAutomation {}, "u1", T0 + 4), "ok");
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 5), "ok");
    let (m, v) = scheduled();
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 6);
    super::v170_deliver::deliver(&mut c, &m, &v);
    owner_at(T0 + 7);
    c.owner_pause_automation();
    assert!(key_actions().is_empty());
    assert!(get_logs()
        .iter()
        .any(|l| l.contains("\"event\":\"automation_paused\",\"data\":{\"by\":\"owner\"}")));
    assert_eq!(flags(&auto_pk()) & F_REV_OWNER, F_REV_OWNER);
    assert_eq!(device_exec(&mut c, Op::ResumeAutomation {}, "u2", T0 + 8), "E_OWNER_REVOKED");
    owner_at(T0 + 9);
    c.owner_resume_automation();
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 10), "ok");
}

/// "A rotation inherits the slot's revoke state" (plan §5.12; C70-81: the pause): rotating a paused
/// slot installs the new key refused.
#[test]
fn d1_rotation_inherits_the_pause() {
    let mut c = listed_account();
    device_pause(&mut c, T0 + 2);
    owner_at(T0 + 3);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4));
    assert_eq!(flags(&pk(9)) & F_REV_DEVICE, F_REV_DEVICE);
}

/// D2/D6 (C70-81): a revoke vacates the slot. A gas key's DeleteKey runs only when the account is not
/// in flight (its refunds land on the key, rule 6), each in its own batch; a plain key's goes at once
/// even in flight, as 1.6.0 (its refunds land on the account either way). D7/D11: a failed DeleteKey
/// leaves the key dead (still a relayer, never a device), and `retry_dead_keys` tries it again.
#[test]
fn d2_d7_delete_after_settle_and_dead_keys() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4));
    let id = sell_order(&mut c);
    assert_eq!(fire(&mut c, &pk(9), id, T0 + 2), "ok"); // the order is pending: in flight
    let (m, v) = scheduled();
    // the retired plain key (the install's old one) still waits: the account is in flight
    assert_eq!(flags(&auto_pk()) & F_RETIRED, F_RETIRED);
    owner_at(T0 + 3);
    c.owner_revoke_automation();
    assert!(key_actions().is_empty(), "no DeleteKey of a gas key while in flight");
    assert_eq!(get_logs(), vec![V160_REVOKED.to_string()]);
    assert_eq!(current(&c), None);
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 4);
    super::v170_deliver::deliver(&mut c, &m, &v); // reopened: no longer pending
    anyone_late(T0 + 1_000 * H); // past the settle window
    c.retry_dead_keys();
    let mut del = key_actions();
    del.sort();
    assert_eq!(del, vec![("delete", s(&auto_pk()), 0), ("delete", s(&pk(9)), 0)]);
    assert_eq!(flags(&pk(9)) & F_DELETING, F_DELETING);
    // the DeleteKey failed (a gas key above 1 N): dead, still a relayer
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 1_001 * H);
    c.on_relayer_key_deleted(pk(9));
    assert_eq!(flags(&pk(9)) & (F_DEAD | F_DELETING), F_DEAD);
    assert!(is_relayer(&pk(9)));
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 1_001 * H);
    c.on_relayer_key_deleted(auto_pk());
    ctx_pk(me().as_str(), Some(pk(9)), 0, T0 + 1_002 * H);
    assert_eq!(outcome(|| c.revoke_automation()), "E_AUTOMATION_KEY", "never a device");
    // an automation door's sweep deletes retired keys only (the account not in flight): a dead one waits for
    // retry_dead_keys
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 1_002 * H + 1)
        .block_height(1_000_000)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    c.owner_set_automation_key(pk(10), U128(NEAR), None, None);
    assert!(!key_actions().iter().any(|(k, p, _)| *k == "delete" && *p == s(&pk(9))), "{:?}", key_actions());
    anyone_late(T0 + 1_003 * H);
    c.retry_dead_keys();
    assert_eq!(key_actions(), vec![("delete", s(&pk(9)), 0)]);
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 1_004 * H);
    c.on_relayer_key_deleted(pk(9));
    assert!(!is_relayer(&pk(9)), "gone after a successful DeleteKey");
}

/// C70-81: a plain key's revoke while the account is in flight (its own fire pending): the DeleteKey
/// goes at once, as 1.6.0; the pending fire still settles (the settle reads no key).
#[test]
fn c70_81_a_plain_keys_revoke_in_flight_deletes_at_once() {
    let mut c = listed_account();
    let id = sell_order(&mut c);
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 2), "ok");
    let (m, v) = scheduled();
    assert!(crate::upgrade::in_flight());
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 3);
    c.revoke_automation();
    assert_eq!(key_actions(), vec![("delete", s(&auto_pk()), 0)]);
    assert_eq!(get_logs(), vec![V160_REVOKED.to_string()]);
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 4);
    super::v170_deliver::deliver(&mut c, &m, &v);
    assert!(c.get_order(U64(id)).is_some_and(|o| !o.pending), "the fire's settle ran: reopened");
}

/// C70-81: the revoke's edge list, one row per state the slot can be in (the sandbox rows read the
/// key on chain): an empty slot does nothing (no event, as 1.6.0); `next` and an install in flight
/// leave with the current key; a paused slot revokes; retired keys outside the slot are swept; a dead
/// key is left to `retry_dead_keys`; nothing of the slot carries to the next install.
#[test]
fn c70_81_revoke_edges() {
    // empty slot
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_revoke_automation();
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 3);
    c.on_relayer_key_deleted(auto_pk());
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 4);
    c.revoke_automation();
    assert!(get_logs().is_empty() && get_created_receipts().is_empty(), "nothing to revoke");
    // current + next (mid-rotation) + a paused slot: both deleted, the pause gone with them
    let mut c = listed_account();
    list(&pk(9), 33);
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 2), "ok");
    landed(&mut c, &pk(9), true, "next", Some(4));
    device_pause(&mut c, T0 + 3);
    owner_at(T0 + 4);
    c.owner_revoke_automation();
    let mut del = key_actions();
    del.sort();
    assert_eq!(del, vec![("delete", s(&auto_pk()), 0), ("delete", s(&pk(9)), 0)]);
    assert_eq!(get_logs(), vec![V160_REVOKED.to_string()]);
    assert_eq!(c.get_automation().current, None);
    assert_eq!(flags(&pk(9)) & F_NEXT, 0, "no next left to promote");
    // a new install afterwards is current and unpaused
    owner_at(T0 + 5);
    c.owner_set_automation_key(pk(10), U128(NEAR), None, None);
    landed(&mut c, &pk(10), true, "now", None);
    assert_eq!((current(&c), flags(&pk(10))), (Some(pk(10)), 0));
    // an install in flight: never current, its DeleteKey only after its callback (F_DELETING)
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(NEAR), None, None);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 3);
    c.revoke_automation();
    assert_eq!(key_actions(), vec![("delete", s(&auto_pk()), 0)], "never the key being installed");
    assert_eq!(flags(&pk(9)), F_RETIRED | F_DELETING);
    landed(&mut c, &pk(9), true, "now", None);
    assert_eq!((current(&c), flags(&pk(9))), (None, F_RETIRED));
    anyone_late(T0 + 4);
    c.retry_dead_keys();
    assert_eq!(key_actions(), vec![("delete", s(&pk(9)), 0)], "the next sweep deletes it");
    // retired keys outside the slot are swept; a dead one waits for retry_dead_keys
    let mut c = listed_account();
    env::storage_write(b"ar", &near_sdk::borsh::to_vec(&vec![auto_pk(), pk(7), pk(8)]).unwrap());
    let mut rl = roles::load_rl();
    rl.set_flags(&pk(7), |f| f | F_RETIRED);
    rl.set_flags(&pk(8), |f| f | F_RETIRED | F_DEAD);
    roles::save(&rl);
    owner_at(T0 + 2);
    c.owner_revoke_automation();
    let mut del = key_actions();
    del.sort();
    assert_eq!(del, vec![("delete", s(&auto_pk()), 0), ("delete", s(&pk(7)), 0)]);
}

/// C70-81: a revoke never fails for gas. 1.6.0's device revoke ran at near-workspaces' 10 TGas default
/// (packages/trade/src/limits.ts); a DeleteKey and its 8.2 TGas callback no longer fit there. The DeleteKeys go as
/// the gas left pays (`DELETE_COST` each, the current key first): at 10 TGas none (the slot still vacated, both keys
/// retired and refused at once), at 300 both. What did not fit waits for `retry_dead_keys`. (20 TGas, the terminal's,
/// deletes one on chain: sandbox v170_config c70_81; the mock's RuntimeFeesConfig::test prices a function call at 2.32 TGas
/// and a data receipt at 4.70 TGas, pre-protocol-48/66 values, so a callback costs more here than on chain.)
#[test]
fn c70_81_a_revoke_deletes_what_its_gas_pays() {
    for (tgas, deleted) in [(10, 0), (300, 2)] {
        let mut c = listed_account();
        list(&pk(9), 33);
        assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 2), "ok");
        landed(&mut c, &pk(9), true, "next", Some(4));
        let id = sell_order(&mut c);
        ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 3, tgas);
        c.revoke_automation();
        assert_eq!(get_logs(), vec![V160_REVOKED.to_string()], "{tgas}");
        let want: Vec<_> = [auto_pk(), pk(9)].iter().take(deleted).map(|k| ("delete", s(k), 0)).collect();
        assert_eq!(key_actions(), want, "{tgas} TGas");
        assert_eq!(current(&c), None);
        for k in [auto_pk(), pk(9)] {
            assert_eq!(flags(&k) & F_RETIRED, F_RETIRED, "{tgas}: retired, refused at once");
        }
        assert_eq!(fire(&mut c, &pk(9), id, T0 + 4), "E_AUTOMATION_RETIRED");
        if deleted < 2 {
            anyone_late(T0 + 5);
            c.retry_dead_keys();
            let mut rest: Vec<_> =
                [auto_pk(), pk(9)].iter().skip(deleted).map(|k| ("delete", s(k), 0)).collect();
            let mut got = key_actions();
            got.sort();
            rest.sort();
            assert_eq!(got, rest, "{tgas}: the rest at retry_dead_keys");
        }
    }
}

/// D2b: retired keys have their own cap of 8; past it, the oldest is deleted at once, in flight or
/// not. Dead and retired keys don't count toward MAX_RELAYER_KEYS (8 live keys).
#[test]
fn d2b_retired_key_cap() {
    let mut c = listed_account();
    // the account stays in flight (a pending order), so only the cap deletes
    let id = sell_order(&mut c);
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 2), "ok");
    for i in 0..9u8 {
        owner_at(T0 + 10 + i as u64);
        c.owner_set_automation_key(pk(100 + i), U128(NEAR), None, None);
        assert!(key_actions().iter().all(|x| x.0 != "delete"), "under the cap: nothing deleted");
        landed(&mut c, &pk(100 + i), true, "now", None);
    }
    owner_at(T0 + 31);
    c.owner_set_automation_key(pk(120), U128(NEAR), None, None);
    let del: Vec<String> = key_actions().into_iter().filter(|x| x.0 == "delete").map(|x| x.1).collect();
    assert_eq!(del, vec![s(&auto_pk())], "the oldest retired key, at once");
}

/// C1-M1 kept: a retired, dead or revoked relayer key is never a device.
#[test]
fn retired_keys_are_never_devices() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4));
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 3);
    assert_eq!(outcome(|| exec(&mut c, sell_ops(), "x", 2 * NEAR)), "E_AUTOMATION_KEY");
}

/// C70-81 (CTO review point a): a retired key and a dead key are refused at every entry. `execute_order` is the only
/// method on a relayer key's list (AUTOMATION_METHODS), and `fire_key` runs before its order and its continuation
/// branch; every other method of DEVICE_METHODS (a key can't reach them, this is the defence in depth) is `assert_device`.
#[test]
fn c70_81_a_retired_or_dead_key_is_refused_at_every_entry() {
    for dead in [false, true] {
        let mut c = listed_account();
        let order = sell_order(&mut c);
        let cid = funded_buy_route_on("co1", &[DCL]);
        owner_at(T0 + 2);
        c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
        landed(&mut c, &pk(9), true, "now", Some(4));
        if dead {
            let mut rl = roles::load_rl();
            rl.set_flags(&auto_pk(), |f| f | F_DEAD);
            roles::save(&rl);
        }
        let exp = U64(T0 + 30 * 24 * H);
        let at = |c: &mut TradingAccount, f: &mut dyn FnMut(&mut TradingAccount)| {
            ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 60);
            outcome(std::panic::AssertUnwindSafe(|| f(c)))
        };
        // the fires: an order, and a continuation (`fire_continuation`, reached only through this gate)
        let pull = Op::IntentsPull(crate::chain::exec::IntentsPull { token: a(Q), amount: U128(1_000) });
        let fires: [(u64, Vec<Op>); 2] = [(order, sell_ops()), (cid, vec![pull])];
        for (id, ops) in fires {
            let mut f = |c: &mut TradingAccount| {
                c.execute_order(U64(id), ops.clone(), None, crate::tests::rev(U64(id)))
            };
            assert_eq!(at(&mut c, &mut f), "E_AUTOMATION_RETIRED", "fire {id}, dead {dead}");
        }
        // every typed op's door: a trade, a control, an automation op
        let typed: [Vec<Op>; 3] =
            [sell_ops(), vec![Op::SetFollow { on: false }], vec![rotate_op(&pk(8), true, None)]];
        for ops in typed {
            let mut f =
                |c: &mut TradingAccount| c.execute(ops.clone(), "x".into(), U64(T0 + H), U128(2 * NEAR));
            assert_eq!(at(&mut c, &mut f), "E_AUTOMATION_KEY", "execute, dead {dead}");
        }
        // the rest of DEVICE_METHODS
        type Door = (&'static str, Box<dyn FnMut(&mut TradingAccount)>);
        let mut doors: Vec<Door> = vec![
            ("withdraw_to_owner", Box::new(|c| c.withdraw_to_owner(None, U128(1)))),
            ("lower_caps", Box::new(|c| c.lower_caps(caps(0, 0)))),
            (
                "place_order",
                Box::new(move |c| {
                    c.place_order(a(MEME), a("wrap.near"), U128(1), U128(1), "{}".into(), exp, vec![a(RHEA)]);
                }),
            ),
            ("cancel_order", Box::new(move |c| c.cancel_order(U64(order)))),
            ("revoke_automation", Box::new(|c| c.revoke_automation())),
            (
                "withdraw_cross_chain",
                Box::new(move |c| {
                    c.withdraw_cross_chain(0, a(MEME), U128(1), "q".into(), "s".into(), "w".into(), exp);
                }),
            ),
            ("remove_withdraw_destination", Box::new(|c| c.remove_withdraw_destination(0))),
            ("withdraw_from_intents", Box::new(|c| c.withdraw_from_intents(a(Q), U128(1)))),
        ];
        // the list above is DEVICE_METHODS less `execute` and `execute_order`, the rows before it
        assert_eq!(doors.len() + 2, crate::DEVICE_METHODS.split(',').count());
        for (name, f) in doors.iter_mut() {
            assert!(crate::DEVICE_METHODS.split(',').any(|m| m == *name), "{name}");
            assert_eq!(at(&mut c, &mut **f), "E_AUTOMATION_KEY", "{name}, dead {dead}");
        }
    }
    // a relayer key's list is execute_order alone
    assert_eq!(crate::AUTOMATION_METHODS, "execute_order");
}

// ======================= E. upgrade and state =======================

/// E1 / U4 / G15: `migrate` from code before 1.7.0 drops `ag` and clears the slot's flags (that code
/// may have replaced the keys); a same-version reinstall keeps them (E2).
#[test]
fn e1_migrate_drops_gas_keys_and_flags_from_older_code() {
    for (sv, keeps) in [(160u32, false), (crate::upgrade::STATE_VERSION, true)] {
        let mut c = listed_account();
        owner_at(T0 + 2);
        c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
        landed(&mut c, &pk(9), true, "now", Some(4));
        device_pause(&mut c, T0 + 3);
        let mut rl = roles::load_rl();
        rl.set_flags(&auto_pk(), |f| f | F_DELETING);
        roles::save(&rl);
        sync_ctx_at(T0 + 4);
        env::state_write(&c);
        env::storage_write(crate::upgrade::K_STATE_VERSION, &sv.to_le_bytes());
        let _ = TradingAccount::migrate();
        assert_eq!(crate::automation::gas_lanes(&pk(9)).is_some(), keeps, "sv {sv}");
        assert_eq!(flags(&auto_pk()) & F_DELETING != 0, keeps, "flags from older code cleared: sv {sv}");
        // a pause is never lifted by a round trip through older code (review m4)
        assert_ne!(flags(&pk(9)) & F_REV_DEVICE, 0, "sv {sv}");
        // the old key is retired either way (kept, or seeded from the set by the migrate)
        assert_eq!(flags(&auto_pk()) & F_RETIRED, F_RETIRED, "sv {sv}");
        assert_eq!(flags(&pk(9)) & F_RETIRED, 0, "the current key is never seeded: sv {sv}");
    }
}

/// E1 (seed): from 1.6.0, every relayer key but the current one and an install in flight is a
/// leftover retirement (a DeleteKey that failed or is in flight): flagged retired, then deleted by
/// `retry_dead_keys`; the install in flight keeps its 1.6.0 meaning (I7).
#[test]
fn e1_migrate_from_160_seeds_its_leftover_retirements() {
    let mut c = account_with(&[]);
    env::storage_write(b"ar", &near_sdk::borsh::to_vec(&vec![auto_pk(), pk(7), pk(9)]).unwrap());
    env::storage_write(b"ai", &near_sdk::borsh::to_vec(&pk(9)).unwrap());
    sync_ctx_at(T0 + 2);
    env::state_write(&c);
    env::storage_write(crate::upgrade::K_STATE_VERSION, &160u32.to_le_bytes());
    c = TradingAccount::migrate();
    assert_eq!((flags(&auto_pk()), flags(&pk(7)), flags(&pk(9))), (0, F_RETIRED, 0));
    anyone_late(T0 + 3);
    c.retry_dead_keys();
    assert_eq!(key_actions(), vec![("delete", s(&pk(7)), 0)], "never the current key or the install");
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 4);
    c.on_automation_set(pk(9), Some(auto_pk()), Some(true), None, None);
    assert_eq!(current(&c), Some(pk(9)));
}

/// A permissionless caller past the settle window (the mocked block height starts at 0).
fn anyone_late(now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("anyone.near"))
        .signer_account_id(a("anyone.near"))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .block_height(1_000_000)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
}

fn sync_ctx_at(now: u64) {
    super::v170_config::sync_ctx(now);
}

/// I7: a 1.6.0 `on_automation_set` receipt in flight at the upgrade (no `kind`: DeleteKey(old) +
/// AddKey(new) landed together) keeps 1.6.0's meaning: the new key current, the old one gone.
#[test]
fn i7_a_160_install_receipt_keeps_its_meaning() {
    let mut c = listed_account();
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 2);
    c.on_automation_set(pk(9), Some(auto_pk()), Some(true), None, None);
    assert_eq!(current(&c), Some(pk(9)));
    assert!(!is_relayer(&auto_pk()) && is_relayer(&pk(9)));
}

/// D4 / ResumeAutomation (plan §5.3): a device never resumes a key the platform refused.
#[test]
fn d4_device_never_resumes_a_platform_refused_key() {
    let mut c = listed_account();
    device_pause(&mut c, T0 + 2);
    records(|r| r.px.get_or_insert_with(|| crate::platform::records::Px::empty(0)).refuse_key(32));
    assert_eq!(device_exec(&mut c, Op::ResumeAutomation {}, "u1", T0 + 3), "E_KEY_REFUSED");
    owner_at(T0 + 4);
    c.owner_resume_automation();
    assert_eq!(
        flags(&auto_pk()) & F_REV_DEVICE,
        0,
        "the owner lifts it (the platform's refusal stays its own)"
    );
}

/// No-limit sweep §6.9: every fixed callback budget covers contract loading at the built wasm size
/// plus the callback's own measured burn (the sandbox test fails when a burn passes its `BURN_*`),
/// and `WASM_MAX_BYTES` is build.sh's TA gate, so no larger TA ships with these budgets. The three
/// TGas floors of 1.6.0 are refused here (size feasibility §7: >= 5 TGas).
#[test]
fn fixed_callback_budgets_cover_loading_at_the_built_size() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let sh = std::fs::read_to_string(format!("{dir}/../build.sh")).unwrap();
    assert!(
        sh.contains(&format!("wasm_limits.py out/trading_account.wasm {WASM_MAX_BYTES} ")),
        "build.sh's TA gate"
    );
    let built =
        std::fs::metadata(format!("{dir}/../out/trading_account.wasm")).map_or(WASM_MAX_BYTES, |m| m.len());
    assert!(built <= WASM_MAX_BYTES, "{built} B");
    let load = 35_445_963 + 1_089_295 * built;
    for (name, budget, burn) in [
        ("on_automation_set", GAS_AUTOMATION_CB, BURN_AUTOMATION_CB),
        ("on_relayer_key_deleted / _cleared", GAS_RELAYER_DELETE_CB, BURN_RELAYER_DELETE_CB),
        ("on_init_registered", GAS_INIT_REG_CB, BURN_INIT_REG_CB),
        ("on_key_added / _removed", GAS_KEY_CB, BURN_KEY_CB),
        // v1.7 (WP2, U3): measured in tests/tests/venues_chain.rs intents_sell_fund_pull_and_refund
        (
            "on_cont_unwrapped",
            crate::chain::exec::GAS_CONT_UNWRAPPED_CB,
            crate::chain::exec::BURN_CONT_UNWRAPPED_CB,
        ),
        // v1.7 (WP6)
        ("on_venue_storage", crate::venue_storage::GAS_VS_CB, crate::venue_storage::BURN_VS_CB),
        ("on_refund_unwrapped", crate::unwrap::GAS_U1_CB, crate::unwrap::BURN_U1_CB),
        (
            "on_unwrap_pending (its own part)",
            crate::unwrap::GAS_UNWRAP_PENDING_CB - crate::unwrap::U1_SCHEDULE,
            crate::unwrap::BURN_UNWRAP_PENDING_CB,
        ),
    ] {
        assert!(budget >= load + burn + CB_MARGIN, "{name}: {budget} < {load} + {burn} + the margin");
        assert!(budget >= cb_gas(burn) && budget >= 5 * TGAS, "{name}: {budget}");
    }
}

/// C70-25 n2: each WP10 callback's own burn (loading excluded), measured in the sandbox at the ceiling (1,024
/// worst-case orders, 256 seen ids of 64 B: tests/tests/v170_config.rs c70_29_order_walks_at_1024, which asserts the
/// live number against the same constants), stays within its BURN constant, so CB_MARGIN is left whole on top.
#[test]
fn c70_25_burns_cover_the_measured_ceiling() {
    const GGAS: u64 = 1_000_000_000;
    for (name, burn, measured) in [
        ("on_automation_set", BURN_AUTOMATION_CB, 4_050 * GGAS),
        ("on_relayer_key_deleted / _cleared", BURN_RELAYER_DELETE_CB, 3_963 * GGAS),
        ("on_key_added / _removed", BURN_KEY_CB, 3_407 * GGAS),
    ] {
        assert!(burn >= measured, "{name}: BURN {burn} < {measured} measured at the ceiling");
    }
}

/// A slot key is never deleted, and its own DeleteKey result (an older clear that raced its install, RA4-1) never
/// removes or kills it: flagged retired by older state, `retry_dead_keys` passes it over; a success or a failure of a
/// DeleteKey of it keeps it current, a relayer, alive.
#[test]
fn a_slot_key_is_never_deleted_nor_dropped_by_a_delete_result() {
    let mut c = listed_account();
    let mut rl = roles::load_rl();
    rl.set_flags(&auto_pk(), |f| f | F_RETIRED);
    roles::save(&rl);
    anyone_late(T0 + 2);
    c.retry_dead_keys();
    assert!(key_actions().is_empty(), "the current key is never swept");
    for ok in [true, false] {
        cb(if ok { PromiseResult::Successful(vec![]) } else { PromiseResult::Failed }, 10 * NEAR, T0 + 3);
        c.on_relayer_key_deleted(auto_pk());
        assert!(is_relayer(&auto_pk()) && current(&c) == Some(auto_pk()), "ok {ok}");
        assert_eq!(flags(&auto_pk()) & F_DEAD, 0, "ok {ok}");
    }
}

/// The current plain key's refill (DeleteKey + AddKey of `ak`, marked `ai` = `ak`) across a migrate: a same-version
/// migrate keeps the marker (review n5: RA4-3 drops `ai` = `ak` only from code before 1.7.0); and if a marker is gone
/// anyway, the late callback still keeps the key current and firing, never retired (defence in depth).
#[test]
fn a_refill_across_a_migrate_keeps_the_key_current() {
    for sv in [crate::upgrade::STATE_VERSION, 160] {
        let mut c = listed_account();
        let id = sell_order(&mut c);
        owner_at(T0 + 2);
        c.owner_set_automation_key(auto_pk(), U128(2 * NEAR), None, None);
        assert_eq!(
            key_actions(),
            vec![("delete", s(&auto_pk()), 0), ("add", s(&auto_pk()), 2 * NEAR)],
            "the refill batch"
        );
        sync_ctx_at(T0 + 3);
        env::state_write(&c);
        env::storage_write(crate::upgrade::K_STATE_VERSION, &sv.to_le_bytes());
        let mut c = TradingAccount::migrate();
        assert_eq!(c.get_automation().installing.is_none(), sv < 170, "sv {sv}");
        landed(&mut c, &auto_pk(), true, "refill", None);
        assert_eq!(current(&c), Some(auto_pk()), "sv {sv}");
        assert_eq!(flags(&auto_pk()) & F_RETIRED, 0, "sv {sv}");
        assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 4), "ok", "sv {sv}");
    }
}

/// C8 (the gas rule, review M1): a continuation fired by a gas key charges no gas to the day; fired by a plain key,
/// its whole prepaid gas (as 1.6.0).
#[test]
fn c8_a_gas_keys_continuation_charges_no_day_gas() {
    for gas in [false, true] {
        let mut c = listed_account();
        let key = if gas {
            owner_at(T0 + 2);
            c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
            landed(&mut c, &pk(9), true, "now", Some(4));
            pk(9)
        } else {
            auto_pk()
        };
        let cid = funded_buy_route_on("co1", &[DCL]);
        let before = c.get_day().gas_spent_yocto.0;
        ctx_pk(me().as_str(), Some(key), 0, T0 + 61);
        let ops = crate::tests::out_regs(&c, Some(cid), pull_swap(DCL));
        assert_eq!(
            outcome(|| c.execute_order(U64(cid), ops, None, crate::tests::rev(U64(cid)))),
            "ok",
            "gas key {gas}"
        );
        assert_eq!(c.get_day().gas_spent_yocto.0 == before, gas, "gas key {gas}");
    }
}

/// Review m1, m3: a sweep deletes retired keys before dead ones (a key that can never be deleted never starves a
/// retired one), and only as many as the call's gas pays; with nothing to delete it writes nothing.
#[test]
fn sweeps_take_retired_keys_first_and_only_what_their_gas_pays() {
    let mut c = listed_account();
    let keys: Vec<PublicKey> = (40..46u8).map(pk).collect();
    let mut ar = vec![auto_pk()];
    ar.extend(keys.iter().cloned());
    env::storage_write(b"ar", &near_sdk::borsh::to_vec(&ar).unwrap());
    let mut rl = roles::load_rl();
    for (i, k) in keys.iter().enumerate() {
        // four dead keys first in `rl` order, then two retired ones
        rl.set_flags(k, |f| f | F_RETIRED | if i < 4 { F_DEAD } else { 0 });
    }
    roles::save(&rl);
    anyone_late(T0 + 2);
    c.retry_dead_keys();
    let deleted: Vec<String> = key_actions().into_iter().map(|x| x.1).collect();
    assert_eq!(&deleted[..2], &[s(&keys[4]), s(&keys[5])], "retired first: {deleted:?}");
    assert_eq!(deleted.len(), 4);
    // a call whose gas doesn't pay for one DeleteKey (beyond what it keeps for itself) sends none: the keys wait for a
    // `retry_dead_keys` with gas
    let mut rl = roles::load_rl();
    for k in keys.iter() {
        rl.set_flags(k, |f| f & !F_DELETING);
    }
    roles::save(&rl);
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("anyone.near"))
        .signer_account_id(a("anyone.near"))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 3)
        .block_height(1_000_000)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_gas(crate::automation::SWEEP_KEEP + crate::automation::DELETE_COST / 2))
        .build());
    c.retry_dead_keys();
    assert!(key_actions().is_empty());
    assert!(keys.iter().all(|k| flags(k) & F_DELETING == 0), "nothing marked");
}

/// Review m2: `owner_clear_relayer_key` waits while a DeleteKey of the key (or its own AddKey after a vacate) is in
/// flight; every landed 1.7.0 AddKey writes the key's kind, so a plain re-install of a key a stale `ag` entry names is
/// charged gas as a plain key.
#[test]
fn clears_wait_for_deleting_and_every_addkey_writes_the_kind() {
    let mut c = listed_account();
    env::storage_write(b"ar", &near_sdk::borsh::to_vec(&vec![auto_pk(), pk(7)]).unwrap());
    let mut rl = roles::load_rl();
    rl.set_flags(&pk(7), |f| f | F_RETIRED | F_DELETING);
    roles::save(&rl);
    owner_at(T0 + 2);
    assert_eq!(outcome(|| c.owner_clear_relayer_key(pk(7))), "E_AUTOMATION_BUSY");
    // a stale gas-key record for pk(9), then a plain install of pk(9)
    owner_at(T0 + 3);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4));
    assert_eq!(crate::automation::gas_lanes(&pk(9)), Some(4));
    env::storage_write(b"ar", &near_sdk::borsh::to_vec(&vec![auto_pk()]).unwrap());
    env::storage_write(b"ak", &near_sdk::borsh::to_vec(&auto_pk()).unwrap());
    owner_at(T0 + 4);
    c.owner_set_automation_key(pk(9), U128(NEAR), None, None);
    landed(&mut c, &pk(9), true, "now", None);
    assert_eq!(crate::automation::gas_lanes(&pk(9)), None, "a plain key now");
}

/// A11 (plan §5.12 rule 8, review M1): a new key's storage stake (a gas key 189 + 83 B per lane) comes out of liquid
/// NEAR and must leave RESERVE: refused below, accepted once the stake is there.
#[test]
fn a11_a_new_keys_storage_leaves_reserve() {
    let mut c = listed_account();
    let b = 10u128.pow(19);
    let locked = STORAGE_BYTES as u128 * b;
    let key = (189 + 83 * 4) as u128 * b;
    let all = key + 400 * b;
    // the key's own stake alone is not enough: the account's records of it count too (F5)
    for (extra, want) in [(all / 2, "E_RESERVE"), (key + b, "E_RESERVE"), (all, "ok")] {
        ctx("owner.near", 1, locked + crate::policy::RESERVE + extra, T0 + 2);
        assert_eq!(outcome(|| c.owner_set_automation_key(pk(9), U128(0), Some(true), None)), want);
    }
    landed(&mut c, &pk(9), true, "now", Some(4));
    // a secp256k1 key (65 B in borsh, 32 more than ed25519) in each of 5 + 4 records
    let secp = PublicKey::try_from([vec![1u8], vec![7u8; 64]].concat()).unwrap();
    for (extra, want) in [(all, "E_RESERVE"), (all + 32 * 9 * b - b, "E_RESERVE"), (all + 32 * 9 * b, "ok")] {
        ctx("owner.near", 1, locked + crate::policy::RESERVE + extra, T0 + 3);
        assert_eq!(outcome(|| c.owner_set_automation_key(secp.clone(), U128(0), Some(true), None)), want);
    }
    landed(&mut c, &secp, true, "now", Some(4));
    // a plain ed25519 key: its own 187 B and the records' 400
    let plain = (187 + 400) * b;
    for (extra, want) in [(plain - b, "E_RESERVE"), (plain, "ok")] {
        ctx("owner.near", 1, locked + crate::policy::RESERVE + extra, T0 + 4);
        assert_eq!(outcome(|| c.owner_set_automation_key(pk(10), U128(NEAR), None, None)), want);
    }
}

/// C8 / G17 (the key rule in fire_continuation, review F-1's red): a paused key's continuation is refused (and a
/// revoked one's, whose key is retired and on its way out).
#[test]
fn c8_a_revoked_keys_continuation_is_refused() {
    for revoke in [false, true] {
        let mut c = listed_account();
        let cid = funded_buy_route_on("co1", &[DCL]);
        if revoke {
            ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
            c.revoke_automation();
        } else {
            device_pause(&mut c, T0 + 2);
        }
        ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 61);
        let pull = Op::IntentsPull(crate::chain::exec::IntentsPull { token: a(Q), amount: U128(1_000) });
        assert_eq!(
            outcome(|| c.execute_order(U64(cid), vec![pull], None, crate::tests::rev(U64(cid)))),
            "E_AUTOMATION_RETIRED",
            "revoke {revoke}"
        );
    }
}

/// D3: a pause while an install is in flight flags the installing key too: once it lands it is refused.
#[test]
fn d3_a_pause_during_an_install_refuses_the_new_key() {
    let mut c = listed_account();
    let id = sell_order(&mut c);
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(NEAR), None, None);
    device_pause(&mut c, T0 + 3);
    landed(&mut c, &pk(9), true, "now", None);
    assert_eq!(current(&c), Some(pk(9)));
    assert_eq!(fire(&mut c, &pk(9), id, T0 + 5), "E_AUTOMATION_RETIRED");
}

/// `owner_clear_relayer_key` never deletes a slot key: the current key or `next` (W40) is `E_AUTOMATION_KEY` (the
/// owner's revoke vacates the slot instead).
#[test]
fn clears_never_take_next_or_current() {
    let mut c = listed_account();
    list(&pk(9), 33);
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 2), "ok");
    landed(&mut c, &pk(9), true, "next", Some(4));
    for k in [pk(9), auto_pk()] {
        owner_at(T0 + 3);
        assert_eq!(outcome(|| c.owner_clear_relayer_key(k.clone())), "E_AUTOMATION_KEY", "{}", s(&k));
    }
}

/// A18, the other cause (W24): a callback whose key `ai` no longer names (whatever replaced the marker) lands retired,
/// never current.
#[test]
fn a18_a_callback_ai_no_longer_names_is_never_current() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    env::storage_write(b"ai", &near_sdk::borsh::to_vec(&pk(8)).unwrap());
    landed(&mut c, &pk(9), true, "now", Some(4));
    assert_eq!(current(&c), Some(auto_pk()));
    assert_eq!(flags(&pk(9)) & F_RETIRED, F_RETIRED);
}

/// D1 / A15 (W26): a `next` that lands while the slot is paused inherits the pause: its first fire is refused.
#[test]
fn d1_a_next_inherits_the_pause() {
    let mut c = listed_account();
    list(&pk(9), 33);
    let id = sell_order(&mut c);
    device_pause(&mut c, T0 + 2);
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 3), "ok");
    landed(&mut c, &pk(9), true, "next", Some(4));
    assert_eq!(flags(&pk(9)) & (F_NEXT | F_REV_DEVICE), F_NEXT | F_REV_DEVICE);
    assert_eq!(fire(&mut c, &pk(9), id, T0 + 60), "E_AUTOMATION_RETIRED");
}

/// D2b (W48): while the account is in flight, only the over-cap retired keys go; a dead key never does, even when
/// every retired key's DeleteKey is already in flight.
#[test]
fn in_flight_sweeps_never_take_a_dead_key() {
    let mut c = listed_account();
    let id = sell_order(&mut c);
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 2), "ok"); // a pending order: in flight
    let retired: Vec<PublicKey> = (60..69u8).map(pk).collect();
    let mut ar = vec![auto_pk(), pk(70)];
    ar.extend(retired.iter().cloned());
    env::storage_write(b"ar", &near_sdk::borsh::to_vec(&ar).unwrap());
    let mut rl = roles::load_rl();
    rl.set_flags(&pk(70), |f| f | F_RETIRED | F_DEAD);
    for k in retired.iter() {
        rl.set_flags(k, |f| f | F_RETIRED | F_DELETING);
    }
    roles::save(&rl);
    anyone_late(T0 + 3);
    c.retry_dead_keys();
    assert!(key_actions().is_empty(), "{:?}", key_actions());
}

/// A15 (W28): a second `next` that lands replaces the unfired one: the old `next` is retired.
#[test]
fn a15_a_new_next_retires_the_unfired_one() {
    let mut c = listed_account();
    list(&pk(8), 33);
    list(&pk(9), 34);
    for (i, k) in [pk(8), pk(9)].iter().enumerate() {
        assert_eq!(device_exec(&mut c, rotate_op(k, true, None), &format!("r{i}"), T0 + 2 + i as u64), "ok");
        landed(&mut c, k, true, "next", Some(4));
    }
    assert_eq!(flags(&pk(8)) & (F_NEXT | F_RETIRED), F_RETIRED);
    assert_eq!(flags(&pk(9)) & F_NEXT, F_NEXT);
    assert_eq!(current(&c), Some(auto_pk()));
}

// ======================= the re-check's mutants (V1-V9) =======================

/// V1: a vacated install's late callback never clears the newer install's `ai`: the newer key lands current.
#[test]
fn a_stale_callback_never_clears_a_newer_install() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    owner_at(T0 + 3);
    c.owner_revoke_automation();
    owner_at(T0 + 4);
    c.owner_set_automation_key(pk(8), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4)); // the vacated install's receipt, late
    landed(&mut c, &pk(8), true, "now", Some(4));
    assert_eq!(current(&c), Some(pk(8)));
    assert_eq!(flags(&pk(9)) & F_RETIRED, F_RETIRED);
}

/// V2: a promoted `next` is no longer `next`, so a later `next` never retires the current key.
#[test]
fn a_later_next_never_retires_the_promoted_key() {
    let mut c = listed_account();
    list(&pk(9), 33);
    list(&pk(8), 34);
    let id = sell_order(&mut c);
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 2), "ok");
    landed(&mut c, &pk(9), true, "next", Some(4));
    assert_eq!(fire(&mut c, &pk(9), id, T0 + 60), "ok");
    assert_eq!((current(&c), flags(&pk(9)) & F_NEXT), (Some(pk(9)), 0));
    let (m, v) = scheduled();
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 61);
    super::v170_deliver::deliver(&mut c, &m, &v);
    assert_eq!(device_exec(&mut c, rotate_op(&pk(8), true, None), "r2", T0 + 62), "ok");
    landed(&mut c, &pk(8), true, "next", Some(4));
    assert_eq!(flags(&pk(9)) & F_RETIRED, 0, "the current key stays");
    assert_eq!(fire(&mut c, &pk(9), id, T0 + 63), "ok");
}

/// V3: a deleted gas key leaves `ag` with it (no record of a key the account no longer has).
#[test]
fn a_deleted_gas_key_leaves_ag() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4));
    owner_at(T0 + 3);
    c.owner_set_automation_key(pk(8), U128(NEAR), Some(false), None);
    landed(&mut c, &pk(8), true, "now", None);
    assert_eq!(crate::automation::gas_lanes(&pk(9)), Some(4));
    anyone_late(T0 + 4);
    c.retry_dead_keys();
    assert!(key_actions().contains(&("delete", s(&pk(9)), 0)), "{:?}", key_actions());
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 5);
    c.on_relayer_key_deleted(pk(9));
    assert!(!is_relayer(&pk(9)));
    assert_eq!(crate::automation::gas_lanes(&pk(9)), None);
}

/// V6: a device rotation's lanes default to the effective `gas_key_nonces` (an applied 8), not the compiled 4.
#[test]
fn a_device_rotation_takes_the_configs_lanes() {
    let mut c = listed_account();
    list(&pk(9), 33);
    records(|r| {
        let pc = r.pc.get_or_insert_with(|| crate::platform::records::Pc::compiled(100));
        pc.atoms.push((ItemKey::new(S_LIMITS, L_GAS_KEY_NONCES as u8, ""), Val::Num(8)));
    });
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 2), "ok");
    assert_eq!(key_actions(), vec![("add_gas", s(&pk(9)), 8)]);
}

/// V9: an automation op's gas counts toward the day's gas like any device call.
#[test]
fn automation_ops_charge_the_days_gas() {
    let mut c = listed_account();
    list(&pk(9), 33);
    let now = T0 + 40 * 24 * H;
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", now), "ok");
    assert_eq!(c.day.start_ns, crate::utc_day_start(now));
    assert!(crate::day_gas(crate::utc_day_start(now)) > 0, "charged");
}

/// V24: a refill keeps the key's flags: an owner's pause survives the owner's refill of the current key.
#[test]
fn a_refill_keeps_the_keys_pause() {
    let mut c = listed_account();
    let id = sell_order(&mut c);
    owner_at(T0 + 2);
    c.owner_pause_automation();
    owner_at(T0 + 3);
    c.owner_set_automation_key(auto_pk(), U128(2 * NEAR), None, None);
    assert!(key_actions().iter().any(|x| x.0 == "add" && x.1 == s(&auto_pk())), "{:?}", key_actions());
    landed(&mut c, &auto_pk(), true, "refill", None);
    assert_eq!(current(&c), Some(auto_pk()));
    assert_eq!(flags(&auto_pk()) & F_REV_OWNER, F_REV_OWNER);
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 60), "E_AUTOMATION_RETIRED");
}

/// V32 (A5): the current gas key is never re-set as a plain key in place (`E_SAME_KEY`): its float would burn in the
/// DeleteKey.
#[test]
fn a5_a_current_gas_key_is_never_refilled_as_plain() {
    let mut c = listed_account();
    owner_at(T0 + 2);
    c.owner_set_automation_key(pk(9), U128(0), Some(true), None);
    landed(&mut c, &pk(9), true, "now", Some(4));
    owner_at(T0 + 3);
    assert_eq!(outcome(|| c.owner_set_automation_key(pk(9), U128(NEAR), Some(false), None)), "E_SAME_KEY");
    assert_eq!(outcome(|| c.owner_set_automation_key(pk(9), U128(NEAR), None, None)), "E_SAME_KEY");
}

/// Review n1 (F9): an entry `set_flags` creates, for a key that older code installed without one, takes its listed
/// slot.
#[test]
fn a_new_rl_entry_takes_its_listed_slot() {
    let mut c = listed_account();
    let mut rl = roles::load_rl();
    rl.remove(&auto_pk());
    roles::save(&rl);
    assert_eq!(roles::load_rl().slot(roles::ROLE_RELAYER_ID, &auto_pk()), None);
    device_pause(&mut c, T0 + 2);
    assert_eq!(roles::load_rl().slot(roles::ROLE_RELAYER_ID, &auto_pk()), Some(32));
}

/// F17: a refill of the current key adds no key, so it needs no RESERVE room for one.
#[test]
fn a_refill_at_reserve_needs_no_room_for_a_new_key() {
    let mut c = listed_account();
    ctx("owner.near", 1, STORAGE_BYTES as u128 * 10u128.pow(19) + crate::policy::RESERVE, T0 + 2);
    assert_eq!(outcome(|| c.owner_set_automation_key(auto_pk(), U128(2 * NEAR), None, None)), "ok");
}

/// W9: a device never rotates to a key whose recorded slot the platform refuses, even when it is also listed at another
/// index (a state no 1.7.0 path writes: the relayer set and the slot rule are two checks, both kept).
#[test]
fn a_device_never_rotates_to_a_key_whose_recorded_slot_is_refused() {
    let mut c = listed_account();
    list(&pk(9), 33);
    let mut rl = roles::load_rl();
    let r = rl.roles.iter_mut().find(|r| r.role == roles::ROLE_RELAYER_ID).unwrap();
    r.keys.push(roles::RoleKey { key: pk(9), slot: 40, flags: 0 });
    roles::save(&rl);
    records(|r| r.px.get_or_insert_with(|| crate::platform::records::Px::empty(0)).refuse_key(40));
    assert_eq!(device_exec(&mut c, rotate_op(&pk(9), true, None), "r1", T0 + 2), "E_KEY_REFUSED");
}

/// D9: a refused fire never marks the account in flight (a leaked key can't hold the upgrade doors); a passing one does.
#[test]
fn d9_a_refused_fire_never_marks_in_flight() {
    let mut c = listed_account();
    let id = sell_order(&mut c);
    device_pause(&mut c, T0 + 2);
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 3), "E_AUTOMATION_RETIRED");
    assert!(!crate::upgrade::in_flight(), "a refused fire marks nothing");
    assert_eq!(device_exec(&mut c, Op::ResumeAutomation {}, "u1", T0 + 4), "ok");
    assert_eq!(fire(&mut c, &auto_pk(), id, T0 + 5), "ok");
    assert!(crate::upgrade::in_flight(), "a passing fire does");
    assert_eq!(crate::tests::pending_record_exact(), vec![id], "C70-29: through op");
}
