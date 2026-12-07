//! v1.7.0 WP9 (docs/contracts/ta-final-plan.md §5.1 U4, §5.12 M15, A-15): `migrate` dispatches on
//! the state version found at entry, and no upgrade door removes `sv` any more.
use super::*;
use crate::upgrade::{K_STATE_VERSION, STATE_VERSION};

fn owner_ctx(now: u64) {
    ctx("owner.near", 1, 10 * NEAR, now);
}

fn set_sv(v: Option<u32>) {
    match v {
        Some(v) => {
            env::storage_write(K_STATE_VERSION, &v.to_le_bytes());
        }
        None => {
            env::storage_remove(K_STATE_VERSION);
        }
    }
}

/// An account with a gas-key record, a cap raise and a withdraw destination left pending by older
/// code (pending until T0 + 1 h), upgraded at `now` from a state whose version is `sv`.
fn upgraded_from(sv: Option<u32>, now: u64) -> (TradingAccount, u32) {
    let mut c = new_account();
    owner_ctx(T0);
    let dest = c.owner_add_withdraw_destination(
        "b".into(),
        "nep141:sol.omft.near".into(),
        "9xQeWvG816bUx9EPjHmaT23yvVM2ZWbrrpZb9PusVFin".into(),
        "DESTINATION_CHAIN".into(),
    );
    legacy_raise(&c, caps(100 * NEAR, 200 * NEAR), T0 + HOUR, true);
    legacy_pending_dest(dest, T0 + HOUR);
    env::storage_write(K_GAS_KEYS, b"gas-key record");
    env::state_write(&c);
    set_sv(sv);
    ctx(me().as_str(), 0, 10 * NEAR, now);
    (TradingAccount::migrate(), dest)
}

const HOUR: u64 = 3_600 * NS_PER_SEC;
/// Half-way through the hour older code gave both.
const MID: u64 = T0 + HOUR / 2;

/// A hop from <= 1.6.0 (sv 160, or absent because 1.6.0's door removed it): `ag` is dropped
/// (a 1.6.0 round trip may have replaced the key it describes), `sv` = 170, and (v1.7, WP4, T4 /
/// D2.4) the raise and the destination older code left pending apply at once (1.4.5-1.6.0 re-armed
/// them for a full hour).
#[test]
fn wp9_hop_from_160_drops_ag_and_applies_what_waited() {
    for sv in [Some(160), None, Some(0)] {
        let (c, dest) = upgraded_from(sv, MID);
        assert!(!env::storage_has_key(K_GAS_KEYS), "{sv:?}: ag dropped");
        assert_eq!(c.get_auto_upgrade().state_version, STATE_VERSION);
        assert_eq!(c.get_config().caps, caps(100 * NEAR, 200 * NEAR), "{sv:?}");
        assert!(c.get_pending_caps().is_none());
        let v = c.get_withdraw_destinations();
        let d = v.iter().find(|d| d.dest_id == dest).unwrap();
        assert_eq!((d.dest.active_at_ns.0, d.active), (MID, true), "{sv:?}");
        assert!(!get_logs().iter().any(|l| l.contains("rearmed") || l.contains("caps_raise_pending")));
    }
}

/// A same-version reinstall (sv == 170 at entry: nothing foreign ran) keeps `ag` and touches
/// nothing else (no record older code wrote can be there).
#[test]
fn wp9_same_version_reinstall_keeps_ag_and_touches_nothing() {
    let (c, dest) = upgraded_from(Some(STATE_VERSION), MID);
    assert_eq!(env::storage_read(K_GAS_KEYS).as_deref(), Some(&b"gas-key record"[..]));
    assert_eq!(c.get_auto_upgrade().state_version, STATE_VERSION);
    assert_eq!(c.get_config().caps, caps(2 * NEAR, 5 * NEAR), "untouched");
    assert!(env::storage_has_key(K_PENDING_CAPS), "untouched");
    // v1.7 (T4): nothing ever waits, so the view never shows a raise (1.7.0 never writes one)
    assert!(c.get_pending_caps().is_none());
    let v = c.get_withdraw_destinations();
    let d = v.iter().find(|d| d.dest_id == dest).unwrap();
    assert_eq!(d.dest.active_at_ns.0, T0 + HOUR, "untouched");
    assert!(!get_logs()
        .iter()
        .any(|l| l.contains("withdraw_destinations_active") || l.contains("caps_raised")));
}

/// Q-F (CTO 24 Nov 03:39Z, ta-170-wp5b-layout.md §9): a downgrade from later code (sv > 170) is refused,
/// `E_STATE_VERSION`, before the state is read and before anything is written: this code can't know what a later
/// layout stores. Red at 2094835c2: it migrated (kept `ag`, applied the raise, wrote sv 170).
#[test]
fn qf_migrate_refuses_a_newer_state_version() {
    for sv in [STATE_VERSION + 1, STATE_VERSION + 10, u32::MAX] {
        let c = new_account();
        owner_ctx(T0);
        legacy_raise(&c, caps(100 * NEAR, 200 * NEAR), T0 + HOUR, true);
        env::storage_write(K_GAS_KEYS, b"gas-key record");
        env::state_write(&c);
        set_sv(Some(sv));
        ctx(me().as_str(), 0, 10 * NEAR, MID);
        assert_eq!(panics(|| drop(TradingAccount::migrate())), "E_STATE_VERSION", "sv {sv}");
        // the mocked VM keeps a panicking call's writes: none were made
        assert_eq!(crate::upgrade::stored_state_version(), Some(sv), "sv {sv} untouched");
        assert_eq!(env::storage_read(K_GAS_KEYS).as_deref(), Some(&b"gas-key record"[..]));
        assert!(env::storage_has_key(K_PENDING_CAPS), "sv {sv}: the raise untouched");
    }
}

/// Running migrate twice is the same as once (idempotent, U4).
#[test]
fn wp9_migrate_is_idempotent() {
    let (c, _) = upgraded_from(Some(160), MID);
    let caps1 = c.get_config().caps;
    let dests1 = near_sdk::serde_json::to_string(&c.get_withdraw_destinations()).unwrap();
    env::state_write(&c);
    ctx(me().as_str(), 0, 10 * NEAR, MID + 1);
    let c = TradingAccount::migrate();
    assert_eq!(c.get_config().caps, caps1);
    assert_eq!(near_sdk::serde_json::to_string(&c.get_withdraw_destinations()).unwrap(), dests1);
}

/// M15 + A-15: the predecessor door keeps `sv` and runs the checked batch: UseGlobalContract,
/// migrate (>= 20 TGas + all leftover), then on_code_installed with the hash (the old-code guard,
/// which also records `ch`). Red on 1.6.1: sv removed, two actions, no guard.
#[test]
fn wp9_owner_upgrade_keeps_sv_and_is_guarded() {
    const H: &str = "4Ui31XRhRuVTU7tYQo1gptXWU6qDdmQJ2K3QcaqKfjkY";
    let mut c = new_account();
    owner_ctx(T0);
    c.owner_upgrade(H.parse().unwrap());
    assert_eq!(c.get_auto_upgrade().state_version, STATE_VERSION, "sv kept");
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 1);
    let acts = &rs[0].actions;
    assert_eq!(acts.len(), 3);
    assert!(matches!(acts[0], MockAction::UseGlobalContract { .. }));
    assert!(matches!(&acts[1], MockAction::FunctionCallWeight { method_name, gas_weight, prepaid_gas, .. }
        if method_name == b"migrate" && gas_weight.0 == 1 && *prepaid_gas == Gas::from_tgas(20)));
    assert!(matches!(&acts[2], MockAction::FunctionCallWeight { method_name, args, gas_weight, .. }
        if method_name == b"on_code_installed" && gas_weight.0 == 0
            && String::from_utf8_lossy(args).contains(H)));
}

/// Every `#[private]` callback in this build's source, as `name -> [param:Type]` (whitespace
/// removed), the format of contracts/scripts/private-callbacks.py.
fn private_callbacks() -> std::collections::BTreeMap<String, Vec<String>> {
    const SRC: [&str; 20] = [
        include_str!("../chain/exec.rs"),
        include_str!("../chain/mod.rs"),
        include_str!("../chain/quote.rs"),
        include_str!("../chain/store.rs"),
        include_str!("../close.rs"),
        include_str!("../intents.rs"),
        include_str!("../lib.rs"),
        include_str!("../msg.rs"),
        include_str!("../fires.rs"),
        include_str!("../owner.rs"),
        include_str!("../policy.rs"),
        include_str!("../upgrade.rs"),
        include_str!("../venues/aidols.rs"),
        include_str!("../venues/factory.rs"),
        include_str!("../venues/kelytra.rs"),
        include_str!("../venues/mod.rs"),
        include_str!("../venues/order_terms.rs"),
        include_str!("../venues/settle.rs"),
        include_str!("../venues/tax.rs"),
        include_str!("../venues/token.rs"),
    ];
    let mut out = std::collections::BTreeMap::new();
    for src in SRC {
        let mut pos = 0;
        for line in src.split_inclusive('\n') {
            pos += line.len();
            if line.trim() != "#[private]" {
                continue;
            }
            let j = pos + src[pos..].find("fn ").unwrap();
            let k = j + src[j..].find('(').unwrap();
            let (mut depth, mut p) = (0i32, k);
            for (i, c) in src[k..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    p = k + i;
                    break;
                }
            }
            let (mut parts, mut d, mut cur) = (vec![], 0i32, String::new());
            for c in src[k + 1..p].chars() {
                if "(<[".contains(c) {
                    d += 1;
                }
                if ")>]".contains(c) {
                    d -= 1;
                }
                if c == ',' && d == 0 {
                    parts.push(std::mem::take(&mut cur));
                } else {
                    cur.push(c);
                }
            }
            parts.push(cur);
            let params = parts
                .iter()
                .map(|x| x.split_whitespace().collect::<String>())
                .filter(|x| !x.is_empty() && !["&mutself", "&self", "self", "mutself"].contains(&x.as_str()))
                .collect();
            out.insert(src[j + 3..k].trim().to_string(), params);
        }
    }
    out
}

/// I7 (plan §5.2): a 1.6.0 callback that lands after the hop still parses. Every `#[private]`
/// callback of the published 1.6.0 source keeps its name and every parameter with its exact type
/// (JSON field name and shape), or the same type made an `Option` (the 1.6.0 receipt's field still
/// parses, as `Some`; v1.7 WP4: `on_auto_apply_checked{code_hash}`); a parameter added later must be
/// an `Option` (absent in a 1.6.0 receipt). The list is tests/fixtures/private_callbacks_v1_6_0.txt.
#[test]
fn wp9_every_160_callback_still_parses() {
    let now = private_callbacks();
    let old = include_str!("../../tests/fixtures/private_callbacks_v1_6_0.txt");
    let mut n = 0;
    for line in old.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let (name, rest) = line.split_once('(').unwrap();
        let params: Vec<&str> = rest.trim_end_matches(')').split(", ").filter(|p| !p.is_empty()).collect();
        let cur = now.get(name).unwrap_or_else(|| panic!("1.6.0 callback {name} is gone"));
        // `p: T` kept, or widened to `p: Option<T>`
        let widened = |p: &str| {
            let (n, ty) = p.split_once(':').unwrap();
            format!("{n}:Option<{ty}>")
        };
        for p in &params {
            assert!(
                cur.iter().any(|c| c == p || *c == widened(p)),
                "{name}: 1.6.0 param {p} changed or removed: {cur:?}"
            );
        }
        for c in cur.iter().filter(|c| !params.iter().any(|p| c == p || **c == widened(p))) {
            let ty = c.split_once(':').unwrap().1;
            assert!(ty.starts_with("Option<"), "{name}: new param {c} must be an Option");
        }
        n += 1;
    }
    assert_eq!(n, 39, "the 1.6.0 list");
    assert!(now.len() >= n);
}
