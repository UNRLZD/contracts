//! v1.4.4 regressions (docs/audit/tob-contracts-v143-reaudit.md). Each test fails on 0c166d8.
use super::*;

fn pk(i: u8) -> PublicKey {
    format!("ed25519:{}", near_sdk::bs58::encode([i; 32]).into_string()).parse().unwrap()
}

fn owner_ctx(now: u64) {
    ctx("owner.near", 1, 10 * NEAR, now);
}

fn remove(c: &mut TradingAccount, k: PublicKey) -> String {
    owner_ctx(T0 + 1);
    panics(std::panic::AssertUnwindSafe(|| c.owner_remove_key(k)))
}

// ---------------- RA-1 (Low) ----------------

/// [owner_set_automation_key(A), owner_remove_key(A)]: the remove of a pending install is refused
/// (the batch reverts), as is removing a key whose retirement is in flight.
#[test]
fn v144_ra1_remove_of_non_current_member_is_busy() {
    let mut c = new_account();
    owner_ctx(T0 + 1);
    c.owner_set_automation_key(pk(3), U128(NEAR), None, None);
    assert_eq!(remove(&mut c, pk(3)), "E_AUTOMATION_BUSY");
    // install confirmed: now it's the current key and goes through the revoke path
    key_cb(PromiseResult::Successful(vec![]));
    c.on_automation_set(pk(3), None, Some(true), None, None);
    owner_ctx(T0 + 2);
    c.owner_remove_key(pk(3));
    assert_eq!(c.get_automation_key(), None);
    assert_eq!(c.get_relayer_keys(), vec![pk(3)]);
    // its DeleteKey is in flight: removing it again is refused too
    assert_eq!(remove(&mut c, pk(3)), "E_AUTOMATION_BUSY");
    // an ordinary (device) key is still removable
    owner_ctx(T0 + 3);
    c.owner_remove_key(pk(9));
    assert!(format!("{:?}", get_created_receipts()[0].actions[0]).starts_with("DeleteKey"));
}

// ---------------- SC-8 (Low) ----------------

/// A stuck entry (a key that never existed, e.g. a legacy `ak` whose AddKey failed). v1.7 (WP10,
/// plan §5.12): it no longer blocks installs (busy = an install in flight only), and a failed
/// DeleteKey no longer reads as "absent": a gas key above 1 N is still there (review M5), so the
/// entry stays, dead: refused, never a device, counted toward no limit.
#[test]
fn v144_sc8_stuck_entry_cleared_by_chain_proof() {
    let mut c = new_account();
    // stuck: in the set, not the current key, its DeleteKey already failed
    near_sdk::env::storage_write(b"ar", &near_sdk::borsh::to_vec(&vec![pk(5)]).unwrap());
    // guards: non-member, current key, install in flight
    owner_ctx(T0 + 1);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.owner_clear_relayer_key(pk(7)))), "E_NO_KEY");
    owner_ctx(T0 + 1);
    c.owner_clear_relayer_key(pk(5));
    let rs = get_created_receipts();
    assert!(format!("{:?}", rs[0].actions[0]).starts_with("DeleteKey"), "{rs:?}");
    assert_eq!(c.get_relayer_keys(), vec![pk(5)], "stays until the chain answers");
    key_cb(PromiseResult::Failed); // DeleteKeyDoesNotExist, or a gas key above 1 N
    c.on_relayer_key_cleared(pk(5));
    assert_eq!(c.get_relayer_keys(), vec![pk(5)], "kept, dead");
    assert_ne!(crate::platform::roles::load_rl().flags(&pk(5)) & crate::platform::roles::F_DEAD, 0);
    assert!(get_logs().iter().any(|l| l.contains("relayer_key_cleared") && l.contains("\"existed\":false")));
    owner_ctx(T0 + 2);
    c.owner_set_automation_key(pk(6), U128(NEAR), None, None);
    assert_eq!(c.get_relayer_keys(), vec![pk(5), pk(6)], "the dead entry doesn't block the install");
    // an install in flight can't be cleared
    owner_ctx(T0 + 3);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.owner_clear_relayer_key(pk(6)))),
        "E_AUTOMATION_BUSY"
    );
    key_cb(PromiseResult::Successful(vec![]));
    c.on_automation_set(pk(6), None, Some(true), None, None);
    // nor the current key
    owner_ctx(T0 + 4);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.owner_clear_relayer_key(pk(6)))), "E_AUTOMATION_KEY");
}

// ---------------- RA-3 (Info) ----------------

/// RA-3 / T4 (v1.7, WP4; the time-rule decisions of 2026-10-08): a raise older code left pending,
/// bound to the caps in force, applies at migrate, matured or not (1.4.5-1.6.0 re-armed one still
/// pending for a full hour from the upgrade).
#[test]
fn v144_ra3_migrate_applies_pending_raise_at_once() {
    let c = new_account();
    let hour = 3_600 * NS_PER_SEC;
    legacy_raise(&c, caps(100 * NEAR, 200 * NEAR), T0 + hour, true);
    near_sdk::env::state_write(&c);
    // the older code's door removed `sv`
    near_sdk::env::storage_remove(crate::upgrade::K_STATE_VERSION);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + hour / 2);
    let c = TradingAccount::migrate();
    assert_eq!(c.get_config().caps, caps(100 * NEAR, 200 * NEAR), "applied at once");
    assert!(c.get_pending_caps().is_none());
    assert!(
        !near_sdk::env::storage_has_key(K_PENDING_CAPS) && !near_sdk::env::storage_has_key(K_PENDING_BASE)
    );
    assert!(get_logs().iter().any(|l| l.contains("caps_raised")));
    assert!(!get_logs().iter().any(|l| l.contains("caps_raise_pending")));
}
