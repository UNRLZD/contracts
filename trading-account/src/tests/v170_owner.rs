//! v1.7 (WP4): the owner and upgrade doors (plan §4 WP4; docs/contracts/ta-170-time-rules.md T4,
//! D1 part 3, D2): T4 and D2 at once, the auto-upgrade at once (D1.12-D1.14), A-08, A-12, A-13,
//! A-14 (proof by use), A-18, X-04 (a Named owner's backup keys) and X-05 (`owner_call`,
//! docs/money-flows/owner-call.md). Unit tests of synchronous contract logic on the real entry
//! points; every row that needs a receipt, gas, an access key or a revert is in the sandbox
//! (contracts/tests/tests/v170_owner.rs, ta_owner_signed.rs). A child of tests/v160.rs: it shares
//! its signed-door helpers. The map: contracts/audit-evidence/v170/wp4/0-checklist-map.txt.
use super::*;
use crate::owner::{OwnerOp, MAX_CALL_ARGS, MAX_CALL_METHOD};
use crate::upgrade::{AutoUpgrade, K_APPLYING, K_AUTO_UPGRADE, K_STATE_VERSION, STATE_VERSION};

const HOUR: u64 = 3_600 * NS_PER_SEC;

fn h32(h: &str) -> [u8; 32] {
    near_sdk::bs58::decode(h).into_vec().unwrap().try_into().unwrap()
}

/// `at` with an explicit prepaid gas and balance.
fn at_with(account: &str, pred: &str, deposit: u128, now: u64, tgas: u64, balance: u128) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(a(account))
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(balance))
        .block_timestamp(now)
        .block_height(1_000)
        .storage_usage(100_000)
        .prepaid_gas(Gas::from_tgas(tgas))
        .build());
}

/// A callback context with `tgas` prepaid and one promise result.
fn cb_gas(now: u64, tgas: u64, r: PromiseResult) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(a(TA))
            .predecessor_account_id(a(TA))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(100_000)
            .block_timestamp(now)
            .block_height(1_000)
            .prepaid_gas(Gas::from_tgas(tgas))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![r],
    );
}

fn named() -> TradingAccount {
    ta_at(TA, "alice.near", None, T0)
}

fn caps_op(t: u128, d: u128) -> String {
    format!(r#"[{{"op":"set_caps","caps":{{"max_trade_yocto":"{t}","daily_cap_yocto":"{d}"}}}}]"#)
}

fn logged(ev: &str) -> Vec<String> {
    get_logs().into_iter().filter(|l| l.contains(&format!("\"event\":\"{ev}\""))).collect()
}

fn proven(c: &TradingAccount) -> Vec<String> {
    c.get_owner_auth().proven_keys
}

/// Signs `ops` for the account's owner (`signer_id`) with `s`, nonce byte `rnd`.
fn sign_as(
    s: &Signer,
    std: Standard,
    c: &TradingAccount,
    signer_id: &str,
    ops: &str,
    now: u64,
    rnd: u8,
) -> MultiPayload {
    sign_with(s, std, TA, signer_id, salt_of(c), ops, now, now + 60 * NS_PER_SEC, rnd)
}

// ============================================================ T4 / D2 (time-rule decisions)

/// T4 through the signed door: a raise applies at once (as the predecessor door, v143 tests).
/// RED on the parent: `caps_raise_pending`, the caps in force unchanged.
#[test]
fn t4_signed_door_raise_applies_at_once() {
    let s = Signer::ed25519("o-ed");
    let mut c = signer_ta(&s, T0);
    let mp = sign(&s, Standard::Nep413, TA, &c, &caps_op(100 * NEAR, 200 * NEAR), T0);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    assert_eq!(c.get_config().caps, caps(100 * NEAR, 200 * NEAR));
    assert!(c.get_pending_caps().is_none());
    assert!(logged("caps_raise_pending").is_empty());
    assert_eq!(logged("caps_set").len(), 1);
}

/// D2.6: a raise and a destination added in one signed payload are both in force when it lands.
#[test]
fn d2_6_caps_and_destination_both_at_once() {
    let s = Signer::ed25519("o-ed");
    let mut c = signer_ta(&s, T0);
    let ops = format!(
        r#"[{},{{"op":"add_withdraw_destination","label":"sol","asset":"nep141:sol.omft.near","recipient":"9xQeWvG816bUx9EPjHmaT23yvVM2ZWbrrpZb9PusVFin","recipient_type":"DESTINATION_CHAIN"}}]"#,
        caps_op(9 * NEAR, 9 * NEAR).trim_start_matches('[').trim_end_matches(']')
    );
    let mp = sign(&s, Standard::Nep413, TA, &c, &ops, T0);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    assert_eq!(c.get_config().caps, caps(9 * NEAR, 9 * NEAR));
    let d = c.get_withdraw_destinations();
    assert_eq!((d[0].dest.active_at_ns.0, d[0].active), (T0, true));
}

// ============================================================ A-18

/// A-18 (UNR-C-18): the device's `lower_caps` brings an explicit withdraw cap above the new daily
/// cap down to it (the USD cap untouched); a lower explicit cap stays; one never set keeps
/// following the daily cap. RED on the parent: the explicit cap stays at 100 N.
#[test]
fn a18_lower_caps_tightens_an_explicit_withdraw_cap() {
    let mut c = named();
    at(TA, "alice.near", 1, T0);
    c.owner_set_withdraw_cap(Some(U128(100 * NEAR)), Some(U128(7)));
    at(TA, TA, 0, T0);
    c.lower_caps(caps(NEAR, 3 * NEAR));
    let w = c.get_withdraw_day();
    assert_eq!((w.cap_yocto.0, w.cap_usd.0), (3 * NEAR, 7));
    assert_eq!(crate::intents::withdraw_cap(), Some(3 * NEAR), "stored, not only shown");
    let ev = logged("withdraw_cap_set");
    assert_eq!(ev.len(), 1);
    assert!(ev[0].contains(&format!("\"new_daily_cap_yocto\":\"{}\"", 3 * NEAR)), "{ev:?}");
    // an explicit cap at or below the new daily cap is kept, with no event
    at(TA, TA, 0, T0 + 1);
    c.lower_caps(caps(NEAR, 3 * NEAR));
    assert!(logged("withdraw_cap_set").is_empty());
    at(TA, "alice.near", 1, T0 + 2);
    c.owner_set_withdraw_cap(Some(U128(NEAR / 2)), None);
    at(TA, TA, 0, T0 + 3);
    c.lower_caps(caps(NEAR / 4, 2 * NEAR));
    assert_eq!(crate::intents::withdraw_cap(), Some(NEAR / 2));
    assert!(logged("withdraw_cap_set").is_empty());
    // never set: it follows the daily cap by itself, nothing is written
    let mut d = named();
    at(TA, TA, 0, T0);
    d.lower_caps(caps(NEAR, 3 * NEAR));
    assert_eq!(crate::intents::withdraw_cap(), None);
    assert_eq!(d.get_withdraw_day().cap_yocto.0, 3 * NEAR);
    assert!(logged("withdraw_cap_set").is_empty());
}

// ============================================================ D1 (auto-upgrade at once), A-08, A-12

/// D1.12 (the owner's call of 2026-10-08): an approved hash installs on the first permissionless
/// apply, with no schedule before it. RED on the parent: `E_AUTO_NONE` (and `E_AUTO_EARLY` 72 h).
#[test]
fn d1_12_apply_installs_an_approved_hash_with_no_schedule() {
    let mut c = named();
    auto_on(&mut c, "alice.near", T0);
    assert_eq!(apply(&mut c, T0 + 1, approved(&[H1])), "ok");
    assert!(upgraded_to(H1), "{:?}", get_created_receipts());
    assert_eq!(logged("auto_upgrade_started").len(), 1);
    // the pending entry marks the install until the new code confirms it
    assert_eq!(c.get_auto_upgrade().pending.unwrap().code_hash, H1);
    cb_ctx(T0 + 2, PromiseResult::Successful(vec![]));
    TradingAccount::on_code_installed(H1.parse().unwrap());
    assert_eq!(logged("auto_upgrade_applied").len(), 1);
    assert_eq!(logged("upgrade_applied").len(), 1);
    assert!(c.get_auto_upgrade().pending.is_none());
}

/// A-08 / I7: a callback older code scheduled names its hash: it installs only when that hash is
/// the one chosen now.
#[test]
fn a08_a_160_callback_installs_only_the_hash_chosen_now() {
    let mut c = named();
    auto_on(&mut c, "alice.near", T0);
    cb_gas(T0 + 1, 300, approved(&[H1]));
    c.on_auto_apply_checked(Some(H2.parse().unwrap()));
    assert!(get_created_receipts().is_empty());
    assert!(get_logs()[0].contains("nothing_new"), "{:?}", get_logs());
    cb_gas(T0 + 1, 300, approved(&[H1]));
    c.on_auto_apply_checked(Some(H1.parse().unwrap()));
    assert!(upgraded_to(H1));
}

fn write_auto(a: &AutoUpgrade) {
    env::storage_write(K_AUTO_UPGRADE, &near_sdk::borsh::to_vec(a).unwrap());
}

/// D1.13: a hop drops a pending auto-upgrade older code scheduled (its 72 h eta is a wait that no
/// longer exists), but keeps the one the batch itself installs (older code's auto-apply wrote
/// `ap`), so the new code still confirms it; a same-version reinstall touches neither. RED on the
/// parent: the pending entry is kept.
#[test]
fn d1_13_migrate_drops_an_old_pending_auto_upgrade() {
    for (applying, sv, dropped) in
        [(false, None, true), (true, None, false), (false, Some(STATE_VERSION), false)]
    {
        let c = named();
        write_auto(&AutoUpgrade { enabled: true, pending: Some((h32(H1), T0 + 72 * HOUR)), vetoed: vec![] });
        if applying {
            env::storage_write(K_APPLYING, &near_sdk::borsh::to_vec(&(h32(H1), 1_050u64)).unwrap());
        }
        env::state_write(&c);
        match sv {
            Some(v) => {
                env::storage_write(K_STATE_VERSION, &v.to_le_bytes());
            }
            None => {
                env::storage_remove(K_STATE_VERSION);
            }
        }
        at_with(TA, TA, 0, T0 + 1, 300, 10 * NEAR);
        let c = TradingAccount::migrate();
        let ev = logged("auto_upgrade_dropped");
        assert_eq!(c.get_auto_upgrade().pending.is_none(), dropped, "{applying} {sv:?}");
        assert_eq!(ev.len(), usize::from(dropped), "{ev:?}");
        if dropped {
            assert!(ev[0].contains("\"reason\":\"migrate\"") && ev[0].contains(H1), "{ev:?}");
        }
        if applying {
            cb_ctx(T0 + 2, PromiseResult::Successful(vec![]));
            TradingAccount::on_code_installed(H1.parse().unwrap());
            assert_eq!(logged("auto_upgrade_applied").len(), 1, "older code's apply confirmed");
            assert!(c.get_auto_upgrade().pending.is_none());
        }
    }
}

/// A-12 (UNR-C-17): the signed `upgrade` needs MIN_APPLY_GAS (250 TGas) prepaid, checked before
/// any promise (on chain the receipt reverts with its nonce unused: sandbox). RED on the parent:
/// the factory read is scheduled at 249 TGas.
#[test]
fn a12_signed_upgrade_needs_the_apply_gas_floor() {
    let s = Signer::ed25519("o-ed");
    let mut c = signer_ta(&s, T0);
    let ops = format!(r#"[{{"op":"upgrade","code_hash":"{H1}"}}]"#);
    for (tgas, rnd, want) in [(249, 1u8, "E_APPLY_GAS"), (250, 2, "ok")] {
        let mp = sign_with(
            &s,
            Standard::Nep413,
            TA,
            &s.owner_id(),
            salt_of(&c),
            &ops,
            T0,
            T0 + 60 * NS_PER_SEC,
            rnd,
        );
        at_with(TA, RELAYER, 0, T0, tgas, 10 * NEAR);
        assert_eq!(outcome(|| c.owner_signed(mp)), want, "{tgas}");
        let rs = get_created_receipts();
        assert_eq!(rs.is_empty(), want != "ok", "{tgas}: {rs:?}");
    }
    assert_eq!(fc(&get_created_receipts()[1], 0).0, "on_upgrade_checked");
}

/// A-12: the signed upgrade's callback refuses (`upgrade_refused{low_gas}`) below
/// MIN_APPLY_CB_GAS, as the auto-apply's; at the floor it installs. (Through the door the
/// callback always gets more: the door's 250 TGas floor; this is the callback's own guard.) RED on
/// the parent: the batch is scheduled at 199 TGas.
#[test]
fn a12_on_upgrade_checked_refuses_a_starved_callback() {
    let mut c = named();
    cb_gas(T0, 199, approved(&[H1]));
    c.on_upgrade_checked(H1.parse().unwrap());
    assert!(get_created_receipts().is_empty());
    let ev = logged("upgrade_refused");
    assert!(ev.len() == 1 && ev[0].contains("\"reason\":\"low_gas\""), "{ev:?}");
    cb_gas(T0, 200, approved(&[H1]));
    c.on_upgrade_checked(H1.parse().unwrap());
    assert!(upgraded_to(H1));
    assert_eq!(logged("upgrade_started").len(), 1, "upgrade_started keeps its meaning: scheduled");
}

/// A-12: `upgrade_applied` comes from the new code at the end of every checked install, whichever
/// door scheduled it (the auto-apply's `auto_upgrade_applied` only when it was the auto path).
#[test]
fn a12_upgrade_applied_from_every_door() {
    let _c = named();
    cb_ctx(T0, PromiseResult::Successful(vec![]));
    TradingAccount::on_code_installed(H2.parse().unwrap());
    let ev = logged("upgrade_applied");
    assert!(ev.len() == 1 && ev[0].contains(H2), "{ev:?}");
    assert!(logged("auto_upgrade_applied").is_empty());
}

// ============================================================ A-13

fn summaries(c: &TradingAccount, s: &Signer, ops: &str) -> Vec<String> {
    let mp = sign(s, Standard::Nep413, TA, c, ops, T0);
    relayer(TA, T0);
    c.owner_signed_check(mp).ops
}

/// A-13 (UNR-C-10): the signed summary (event `owner_signed`, view `owner_signed_check`) names
/// every destination: `withdraw_all`'s `to` and tokens, the keys, verifier and bounds of
/// `set_oneclick_config`, the recipient and asset of `add_withdraw_destination`, and the new
/// `call` (receiver, method, deposit, gas, sha256 of the args). RED on the parent: bare op names.
#[test]
fn a13_summaries_name_every_destination() {
    let s = Signer::ed25519("o-ed");
    let c = signer_ta(&s, T0);
    let k1 = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
    let k2 = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp";
    for (ops, want) in [
        (r#"[{"op":"withdraw_all","to":"bob.near","tokens":["wrap.near","meme.near"]}]"#.to_string(),
            "withdraw_all to bob.near tokens wrap.near,meme.near".to_string()),
        (r#"[{"op":"withdraw_all","to":"bob.near","tokens":[]}]"#.to_string(), "withdraw_all to bob.near tokens none".to_string()),
        (r#"[{"op":"add_withdraw_destination","label":"sol","asset":"nep141:sol.omft.near","recipient":"9xQeWvG816bUx9EPjHmaT23yvVM2ZWbrrpZb9PusVFin","recipient_type":"DESTINATION_CHAIN"}]"#.to_string(),
            "add_withdraw_destination nep141:sol.omft.near to 9xQeWvG816bUx9EPjHmaT23yvVM2ZWbrrpZb9PusVFin DESTINATION_CHAIN label sol".to_string()),
        (format!(r#"[{{"op":"set_oneclick_config","keys":["{k1}","{k2}"],"max_slippage_bps":100}}]"#),
            format!("set_oneclick_config keys {k1},{k2} intents default max_slippage_bps 100 max_loss_bps default")),
        (format!(r#"[{{"op":"set_oneclick_config","keys":["{k1}"],"max_slippage_bps":30,"intents":"verifier.near","max_loss_bps":50}}]"#),
            format!("set_oneclick_config keys {k1} intents verifier.near max_slippage_bps 30 max_loss_bps 50")),
        (r#"[{"op":"call","receiver":"wrap.near","method":"storage_deposit","args":"{}","deposit":"1250000000000000000000","gas":"10000000000000"}]"#.to_string(),
            format!("call wrap.near storage_deposit deposit 1250000000000000000000 gas 10000000000000 args {}", oa::hex(&env::sha256_array(b"{}")))),
    ] {
        assert_eq!(summaries(&c, &s, &ops), vec![want], "{ops}");
    }
}

/// C70-15 (A-13 / UNR-C-10): every op names what it moves, to whom, or what power it changes
/// (keys, code hash, caps, allowance, amounts, ids, on/off), never its bare name alone; ops with no
/// fields keep the bare name. The first word stays the op name (the engine reads `^[a-z_]+`).
/// RED on the parent (c1532dc6d): a fallback arm summarised these as their bare name.
#[test]
fn c70_15_summaries_name_every_field() {
    let s = Signer::ed25519("o-ed");
    let c = signer_ta(&s, T0);
    let k1 = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
    let ak = Signer::p256("o-bk").public_key().to_string();
    let h = near_sdk::bs58::encode([7u8; 32]).into_string();
    for (ops, want) in [
        (format!(r#"[{{"op":"remove_key","public_key":"{k1}"}}]"#), format!("remove_key {k1}")),
        (r#"[{"op":"set_caps","caps":{"max_trade_yocto":"10","daily_cap_yocto":"20"}}]"#.to_string(),
            "set_caps max_trade_yocto 10 daily_cap_yocto 20".to_string()),
        (r#"[{"op":"revoke_automation"}]"#.to_string(), "revoke_automation".to_string()),
        (r#"[{"op":"pause_automation"}]"#.to_string(), "pause_automation".to_string()),
        (r#"[{"op":"resume_automation"}]"#.to_string(), "resume_automation".to_string()),
        (format!(r#"[{{"op":"clear_relayer_key","public_key":"{k1}"}}]"#), format!("clear_relayer_key {k1}")),
        (r#"[{"op":"set_relayer_allowance","weekly_yocto":"3000"}]"#.to_string(),
            "set_relayer_allowance weekly_yocto 3000".to_string()),
        (r#"[{"op":"reclaim_dex_storage","dex":"v2.ref-finance.near"}]"#.to_string(),
            "reclaim_dex_storage v2.ref-finance.near".to_string()),
        (r#"[{"op":"remove_withdraw_destination","dest_id":7}]"#.to_string(),
            "remove_withdraw_destination 7".to_string()),
        (r#"[{"op":"set_route_terms","quote_age_s":40}]"#.to_string(),
            "set_route_terms quote_age_s 40 cont_max_s unchanged".to_string()),
        (r#"[{"op":"set_route_terms","cont_max_s":90}]"#.to_string(),
            "set_route_terms quote_age_s unchanged cont_max_s 90".to_string()),
        (r#"[{"op":"set_withdraw_cap","daily_cap_yocto":"500","daily_cap_usd":null}]"#.to_string(),
            "set_withdraw_cap daily_cap_yocto 500 daily_cap_usd unchanged".to_string()),
        (r#"[{"op":"set_withdraw_cap","daily_cap_yocto":null,"daily_cap_usd":"25"}]"#.to_string(),
            "set_withdraw_cap daily_cap_yocto unchanged daily_cap_usd 25".to_string()),
        (r#"[{"op":"withdraw_from_intents","token":"wrap.near","amount":"9"}]"#.to_string(),
            "withdraw_from_intents 9 wrap.near".to_string()),
        (r#"[{"op":"withdraw_from_intents","token":"wrap.near","amount":"9","force":true}]"#.to_string(),
            "withdraw_from_intents 9 wrap.near force".to_string()),
        (format!(r#"[{{"op":"upgrade","code_hash":"{h}"}}]"#), format!("upgrade {h}")),
        (format!(r#"[{{"op":"remove_auth_key","public_key":"{ak}"}}]"#), format!("remove_auth_key {ak}")),
        (r#"[{"op":"set_implicit_key","enabled":false}]"#.to_string(), "set_implicit_key off".to_string()),
        (r#"[{"op":"set_implicit_key","enabled":true}]"#.to_string(), "set_implicit_key on".to_string()),
        (r#"[{"op":"rotate_salt"}]"#.to_string(), "rotate_salt".to_string()),
        (r#"[{"op":"set_auto_upgrade","enabled":true}]"#.to_string(), "set_auto_upgrade on".to_string()),
        (r#"[{"op":"set_auto_upgrade","enabled":false}]"#.to_string(), "set_auto_upgrade off".to_string()),
        (r#"[{"op":"cancel_auto_upgrade"}]"#.to_string(), "cancel_auto_upgrade".to_string()),
        (r#"[{"op":"rescue","asset":{"Ft":{"contract":"meme.near","amount":"11"}}}]"#.to_string(),
            "rescue ft 11 meme.near".to_string()),
        (r#"[{"op":"rescue","asset":{"Mt":{"contract":"v2_1.omni.hot.tg","token_id":"56_abc","amount":"12"}}}]"#
            .to_string(), "rescue mt 12 v2_1.omni.hot.tg 56_abc".to_string()),
        (r#"[{"op":"rescue","asset":{"Nft":{"contract":"nft.near","token_id":"42"}}}]"#.to_string(),
            "rescue nft nft.near 42".to_string()),
        (r#"[{"op":"clear_oneclick_config"}]"#.to_string(), "clear_oneclick_config".to_string()),
    ] {
        assert_eq!(summaries(&c, &s, &ops), vec![want], "{ops}");
    }
    // `accept` is taken out before the op rules (it rides as the check's `accept`), so its own
    // summary is read directly: the same text as the carried consent's
    for clear in [false, true] {
        let op: OwnerOp = serde_json::from_str(&format!(
            r#"{{"op":"accept","section":"oneclick","hash":"{h}","clear_oneclick":{clear}}}"#
        ))
        .unwrap();
        let want = format!("accept oneclick {h}{}", if clear { " clear_oneclick" } else { "" });
        assert_eq!(op.summary(), want);
        let carried = crate::platform::controls::Accept {
            section: "oneclick".into(),
            hash: h32(&h).into(),
            clear_oneclick: clear,
        };
        assert_eq!(carried.summary(), want);
    }
}

// ============================================================ A-14 (proof by use)

/// A-14 (UNR-C-11): an auth key that doesn't decode to a point of its curve is refused where it
/// enters, the JSON argument (owner-auth 1.1.0, `E_KEY_FORMAT`). RED on the parent: parsed.
#[test]
fn a14_auth_key_json_refuses_points_off_the_curve() {
    let mut y2 = [0u8; 32];
    y2[0] = 2;
    for bad in [
        format!("\"ed25519:{}\"", near_sdk::bs58::encode(y2).into_string()),
        format!("\"secp256k1:{}\"", near_sdk::bs58::encode([0u8; 64]).into_string()),
    ] {
        let e = serde_json::from_str::<AuthKey>(&bad).unwrap_err().to_string();
        assert!(e.contains(oa::E_KEY_FORMAT), "{bad}: {e}");
        assert!(serde_json::from_str::<OwnerOp>(&format!(r#"{{"op":"add_auth_key","public_key":{bad}}}"#))
            .is_err());
    }
    for s in [Signer::ed25519("x"), Signer::secp256k1("x"), Signer::p256("x")] {
        let k = serde_json::to_string(&s.public_key()).unwrap();
        assert_eq!(serde_json::from_str::<AuthKey>(&k).unwrap(), s.public_key());
    }
}

/// A-14: only a key that signed an accepted payload counts for `E_LAST_KEY` (with the implied key
/// off, the last PROVEN auth key can't go; the implied key can't be turned off on an unproven
/// one). `auth_key_proven` once per key; the view lists them. RED on the parent: the implied key
/// turns off on an auth key that never signed.
#[test]
fn a14_only_proven_keys_count_for_e_last_key() {
    let s = Signer::ed25519("o-ed");
    let bk = Signer::p256("o-bk");
    let bk2 = Signer::p256("o-bk2");
    let mut c = signer_ta(&s, T0);
    let me = s.owner_id();
    let run = |c: &mut TradingAccount, k: &Signer, std: Standard, ops: &str, rnd: u8| {
        let mp = sign_as(k, std, c, &me, ops, T0, rnd);
        run_signed(c, TA, mp, T0)
    };
    let add = |k: &Signer| format!(r#"[{{"op":"add_auth_key","public_key":"{}"}}]"#, k.public_key());
    let remove = |k: &Signer| format!(r#"[{{"op":"remove_auth_key","public_key":"{}"}}]"#, k.public_key());
    let off = r#"[{"op":"set_implicit_key","enabled":false}]"#;
    let rot = r#"[{"op":"rotate_salt"}]"#;
    assert_eq!(run(&mut c, &s, Standard::Nep413, &add(&bk), 1), "ok");
    assert!(proven(&c).is_empty(), "added is not proven");
    assert!(logged("auth_key_proven").is_empty(), "the implied key is never listed");
    assert_eq!(run(&mut c, &s, Standard::Nep413, off, 2), "E_LAST_KEY");
    assert_eq!(run(&mut c, &bk, Standard::WebAuthn, rot, 3), "ok");
    assert_eq!(proven(&c), vec![bk.public_key().to_string()]);
    let ev = logged("auth_key_proven");
    assert!(ev.len() == 1 && ev[0].contains(&bk.public_key().to_string()), "{ev:?}");
    assert_eq!(run(&mut c, &bk, Standard::WebAuthn, rot, 4), "ok");
    assert!(logged("auth_key_proven").is_empty(), "once per key");
    assert_eq!(run(&mut c, &s, Standard::Nep413, off, 5), "ok");
    // implied key off: the last proven key stays, an unproven second key doesn't count
    assert_eq!(run(&mut c, &bk, Standard::WebAuthn, &remove(&bk), 6), "E_LAST_KEY");
    assert_eq!(run(&mut c, &bk, Standard::WebAuthn, &add(&bk2), 7), "ok");
    assert_eq!(run(&mut c, &bk, Standard::WebAuthn, &remove(&bk), 8), "E_LAST_KEY");
    assert_eq!(run(&mut c, &bk2, Standard::WebAuthn, rot, 9), "ok");
    assert_eq!(run(&mut c, &bk2, Standard::WebAuthn, &remove(&bk), 10), "ok");
    assert_eq!(proven(&c), vec![bk2.public_key().to_string()], "a removed key loses its proof");
    assert_eq!(c.get_owner_auth().auth_keys, vec![bk2.public_key().to_string()]);
}

/// Review n1: a key whose first accepted payload removes itself is never logged `auth_key_proven`.
#[test]
fn n1_self_removing_key_is_not_logged_proven() {
    let s = Signer::ed25519("o-ed");
    let bk = Signer::p256("o-bk");
    let mut c = signer_ta(&s, T0);
    let me = s.owner_id();
    let add = format!(r#"[{{"op":"add_auth_key","public_key":"{}"}}]"#, bk.public_key());
    let remove = format!(r#"[{{"op":"remove_auth_key","public_key":"{}"}}]"#, bk.public_key());
    let mp = sign_as(&s, Standard::Nep413, &c, &me, &add, T0, 1);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    let mp = sign_as(&bk, Standard::WebAuthn, &c, &me, &remove, T0, 2);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    assert!(c.get_owner_auth().auth_keys.is_empty(), "removed");
    assert!(logged("auth_key_proven").is_empty(), "{:?}", logged("auth_key_proven"));
}

/// A-14: a key's first payload may itself turn the implied key off (the key is proven before the
/// ops run); a re-added key starts unproven.
#[test]
fn a14_first_payload_proves_before_its_ops() {
    let s = Signer::ed25519("o-ed");
    let bk = Signer::p256("o-bk");
    let mut c = signer_ta(&s, T0);
    let me = s.owner_id();
    let add = format!(r#"[{{"op":"add_auth_key","public_key":"{}"}}]"#, bk.public_key());
    let mp = sign_as(&s, Standard::Nep413, &c, &me, &add, T0, 1);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    let mp =
        sign_as(&bk, Standard::WebAuthn, &c, &me, r#"[{"op":"set_implicit_key","enabled":false}]"#, T0, 2);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    assert!(!c.get_owner_auth().implicit_enabled);
    let mp =
        sign_as(&bk, Standard::WebAuthn, &c, &me, r#"[{"op":"set_implicit_key","enabled":true}]"#, T0, 3);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    let rm = format!(r#"[{{"op":"remove_auth_key","public_key":"{}"}}]"#, bk.public_key());
    let mp = sign_as(&s, Standard::Nep413, &c, &me, &rm, T0, 4);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    assert!(proven(&c).is_empty());
    assert!(!env::storage_has_key(crate::owner::K_PROVEN), "no empty record left");
    let mp = sign_as(&s, Standard::Nep413, &c, &me, &add, T0, 5);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    assert!(proven(&c).is_empty(), "re-added: unproven again");
}

// ============================================================ X-04 (Named owners' backup keys)

/// X-04 (Q12): a NEAR-wallet (Named) owner adds a backup key with its wallet (`owner_add_auth_key`,
/// 1 yocto), turns signatures on, and the backup key then signs any owner op for it; a key it
/// didn't add is refused (`E_OWNER_KIND`: a Named owner has no implied key), and so is a payload
/// for another owner. The wallet door keeps working. RED on the parent: `E_OWNER_KIND` (signatures
/// can't be turned on for a Named owner).
#[test]
fn x04_named_owner_backup_key_signs() {
    let mut c = named();
    let bk = Signer::p256("o-bk");
    let other = Signer::ed25519("o-other");
    at(TA, "alice.near", 1, T0);
    c.owner_add_auth_key(bk.public_key());
    assert_eq!(logged("auth_key_added").len(), 1);
    at(TA, "alice.near", 1, T0);
    c.owner_set_signed_enabled(true);
    let mp = sign_as(&bk, Standard::WebAuthn, &c, "alice.near", &caps_op(50 * NEAR, 60 * NEAR), T0, 1);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    assert_eq!(c.get_config().caps, caps(50 * NEAR, 60 * NEAR));
    assert_eq!(proven(&c), vec![bk.public_key().to_string()]);
    for std in [Standard::Nep413, Standard::RawEd25519, Standard::WebAuthn] {
        let mp = sign_as(&other, std, &c, "alice.near", r#"[{"op":"rotate_salt"}]"#, T0, 2);
        assert_eq!(run_signed(&mut c, TA, mp, T0), "E_OWNER_KIND", "{std:?}");
    }
    let mp = sign_as(&bk, Standard::WebAuthn, &c, "bob.near", r#"[{"op":"rotate_salt"}]"#, T0, 3);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "E_NOT_OWNER");
    at(TA, "alice.near", 1, T0);
    c.owner_set_caps(caps(NEAR, NEAR));
    assert_eq!(c.get_config().caps, caps(NEAR, NEAR), "the wallet door still works");
}

/// X-04: a Named owner's wallet door can't be closed (it has no implied key to turn off), so its
/// last auth key can always go; with signatures off its keys sign nothing; the auth-key rules of
/// signer kinds apply (no duplicate, no small-order key, at most MAX_AUTH_KEYS, `E_NO_KEY`).
#[test]
fn x04_named_owner_keeps_its_wallet_door() {
    let mut c = named();
    let bk = Signer::p256("o-bk");
    at(TA, "alice.near", 1, T0);
    c.owner_add_auth_key(bk.public_key());
    let mp = sign_as(&bk, Standard::WebAuthn, &c, "alice.near", r#"[{"op":"rotate_salt"}]"#, T0, 1);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "E_SIGNED_DISABLED");
    at(TA, "alice.near", 1, T0);
    c.owner_set_signed_enabled(true);
    let mp = sign_as(
        &bk,
        Standard::WebAuthn,
        &c,
        "alice.near",
        r#"[{"op":"set_implicit_key","enabled":false}]"#,
        T0,
        2,
    );
    assert_eq!(run_signed(&mut c, TA, mp, T0), "E_OWNER_KIND");
    assert!(c.get_owner_auth().implicit_enabled);
    // the auth-key rules
    let mut keys = vec![bk.public_key()];
    for (i, k) in [Signer::ed25519("k1"), Signer::secp256k1("k2"), Signer::p256("k3")].into_iter().enumerate()
    {
        at(TA, "alice.near", 1, T0 + i as u64);
        c.owner_add_auth_key(k.public_key());
        keys.push(k.public_key());
    }
    let fifth = Signer::ed25519("k5").public_key();
    for (k, want) in [
        (fifth.clone(), "E_AUTH_KEYS_FULL"),
        (bk.public_key(), "E_BAD_AUTH_KEY"),
        (AuthKey::Ed25519([0; 32]), "E_BAD_AUTH_KEY"),
    ] {
        at(TA, "alice.near", 1, T0);
        assert_eq!(outcome(|| c.owner_add_auth_key(k)), want);
    }
    at(TA, "alice.near", 1, T0);
    assert_eq!(outcome(|| c.owner_remove_auth_key(fifth.clone())), "E_NO_KEY");
    // every key goes, the last one too: a Named owner's wallet door stays, so `E_LAST_KEY` never applies
    for k in keys {
        at(TA, "alice.near", 1, T0);
        c.owner_remove_auth_key(k);
    }
    assert!(c.get_owner_auth().auth_keys.is_empty() && proven(&c).is_empty());
    assert_eq!(logged("auth_key_removed").len(), 1);
}

/// The new owner methods (`owner_add_auth_key`, `owner_remove_auth_key`, `owner_call`) are owner
/// doors: a stranger `E_NOT_OWNER`, no yocto `E_ONE_YOCTO`, a signer-kind owner with its implied
/// key off `E_IMPLICIT_OFF` (owner-call.md rows 2, 3, 10).
#[test]
fn x04_x05_new_owner_methods_are_owner_doors() {
    let k = Signer::p256("o-bk").public_key();
    let call =
        |c: &mut TradingAccount| c.owner_call(a("x.near"), "m".into(), "{}".into(), U128(0), U64(TGAS));
    let mut c = named();
    for (pred, dep, want) in
        [("mallory.near", 1, "E_NOT_OWNER"), ("alice.near", 0, "E_ONE_YOCTO"), (TA, 1, "E_NOT_OWNER")]
    {
        at(TA, pred, dep, T0);
        assert_eq!(outcome(|| c.owner_add_auth_key(k.clone())), want, "{pred}");
        at(TA, pred, dep, T0);
        assert_eq!(outcome(|| c.owner_remove_auth_key(k.clone())), want, "{pred}");
        at(TA, pred, dep, T0);
        assert_eq!(outcome(|| call(&mut c)), want, "{pred}");
    }
    // implied key off: the predecessor door is closed; the signed door with an auth key works
    let s = Signer::ed25519("o-ed");
    let bk = Signer::p256("o-bk");
    let mut d = signer_ta(&s, T0);
    let me = s.owner_id();
    let add = format!(r#"[{{"op":"add_auth_key","public_key":"{}"}}]"#, bk.public_key());
    let mp = sign_as(&s, Standard::Nep413, &d, &me, &add, T0, 1);
    assert_eq!(run_signed(&mut d, TA, mp, T0), "ok");
    let mp =
        sign_as(&bk, Standard::WebAuthn, &d, &me, r#"[{"op":"set_implicit_key","enabled":false}]"#, T0, 2);
    assert_eq!(run_signed(&mut d, TA, mp, T0), "ok");
    at(TA, &me, 1, T0);
    assert_eq!(outcome(|| call(&mut d)), "E_IMPLICIT_OFF");
    let op =
        r#"[{"op":"call","receiver":"x.near","method":"m","args":"{}","deposit":"0","gas":"1000000000000"}]"#;
    let mp = sign_as(&bk, Standard::WebAuthn, &d, &me, op, T0, 3);
    assert_eq!(run_signed(&mut d, TA, mp, T0), "ok");
    assert_eq!(get_created_receipts()[0].receiver_id, a("x.near"));
}

// ============================================================ X-05 owner_call

fn pcall(
    c: &mut TradingAccount,
    receiver: &str,
    method: &str,
    args: &str,
    deposit: u128,
    gas: u64,
) -> String {
    at(TA, "alice.near", 1, T0);
    outcome(|| c.owner_call(a(receiver), method.into(), args.into(), U128(deposit), U64(gas)))
}

/// owner-call.md rows 1, 5, 27 (unit part), 7 (rule 7 event): one detached FunctionCall from the
/// account with exactly the owner's method, args, deposit and gas, no callback; the event names
/// receiver, method, deposit, gas and the args' sha256.
#[test]
fn x05_owner_call_shape_and_event() {
    let mut c = named();
    let args = r#"{"account_id":"abc.near","registration_only":true}"#;
    assert_eq!(pcall(&mut c, "wrap.near", "storage_deposit", args, NEAR / 800, 10 * TGAS), "ok");
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 1, "no callback: {rs:?}");
    assert_eq!(rs[0].receiver_id, a("wrap.near"));
    assert_eq!(rs[0].actions.len(), 1);
    let (m, v, dep, g) = fc(&rs[0], 0);
    assert_eq!(
        (m.as_str(), v, dep, g),
        ("storage_deposit", serde_json::from_str::<Value>(args).unwrap(), NEAR / 800, 10)
    );
    let ev = logged("owner_call");
    assert_eq!(ev.len(), 1);
    let want = format!(
        r#""data":{{"receiver":"wrap.near","method":"storage_deposit","deposit":"{}","gas":"{}","args_sha256":"{}"}}"#,
        NEAR / 800,
        10 * TGAS,
        oa::hex(&env::sha256_array(args.as_bytes()))
    );
    assert!(ev[0].contains(&want), "{ev:?}");
}

/// owner-call.md rows 15, 16, 17, 23, 24 and rule 3: refused before any promise.
#[test]
fn x05_owner_call_refusals() {
    let mut c = named();
    let long = "m".repeat(MAX_CALL_METHOD + 1);
    let big = format!("\"{}\"", "a".repeat(MAX_CALL_ARGS - 1));
    for (receiver, method, args, gas, want) in [
        (TA, "migrate", "{}", TGAS, "E_BAD_OP"),
        ("intents.near", "add_public_key", "{}", TGAS, "E_BAD_OP"),
        ("x.near", "", "{}", TGAS, "E_BAD_OP"),
        ("x.near", long.as_str(), "{}", TGAS, "E_BAD_OP"),
        ("x.near", "m", big.as_str(), TGAS, "E_BAD_OP"),
        ("x.near", "m", "not json", TGAS, "E_BAD_OP"),
        ("x.near", "m", "", TGAS, "E_BAD_OP"),
        ("x.near", "m", "{}", TGAS - 1, "E_GAS"),
        ("x.near", "m", "{}", 0, "E_GAS"),
        ("x.near", "m", "{}", 296 * TGAS, "E_GAS"),
    ] {
        assert_eq!(
            pcall(&mut c, receiver, method, args, 0, gas),
            want,
            "{receiver} {method:.9} {args:.9} {gas}"
        );
        assert!(get_created_receipts().is_empty());
        assert!(logged("owner_call").is_empty());
    }
    // the bounds themselves pass
    let ok_method = "m".repeat(MAX_CALL_METHOD);
    let ok_args = format!("\"{}\"", "a".repeat(MAX_CALL_ARGS - 2));
    assert_eq!(pcall(&mut c, "x.near", &ok_method, &ok_args, 0, TGAS), "ok");
    assert_eq!(pcall(&mut c, "x.near", "m", "{}", 0, 290 * TGAS), "ok");
    // a token a route or a Nearrr buy holds (R2-05)
    at(TA, TA, 0, T0);
    crate::chain::store::lock("zec.omft.near", "r1");
    assert_eq!(pcall(&mut c, "zec.omft.near", "ft_transfer", "{}", 0, TGAS), "E_Q_BUSY");
    assert_eq!(pcall(&mut c, "other.near", "ft_transfer", "{}", 0, TGAS), "ok");
}

/// owner-call.md rows 20-21 and rule 4: a deposit leaves `liquid − owner_hold` at RESERVE or more
/// (escrowed route fees and the signed-path state reserve are never spent); a call with no deposit
/// is never refused for the balance.
#[test]
fn x05_owner_call_keeps_reserve_escrow_and_the_signed_reserve() {
    let mut c = named();
    // liquid = 10 N − 100,000 B of storage (1 N) = 9 N, plus the door's 1 yocto: an attached
    // deposit is in the balance when the call runs (measured, WP0: 10 N + 1 in the mock)
    let liquid = 9 * NEAR + 1;
    let max = liquid - RESERVE;
    assert_eq!(pcall(&mut c, "x.near", "m", "{}", max + 1, TGAS), "E_RESERVE");
    assert_eq!(pcall(&mut c, "x.near", "m", "{}", max, TGAS), "ok");
    // escrow
    at(TA, TA, 0, T0);
    crate::chain::store::escrow_add(NEAR);
    assert_eq!(pcall(&mut c, "x.near", "m", "{}", max - NEAR + 1, TGAS), "E_RESERVE");
    assert_eq!(pcall(&mut c, "x.near", "m", "{}", max - NEAR, TGAS), "ok");
    // the signed-path state reserve (signatures on)
    at(TA, "alice.near", 1, T0);
    c.owner_set_signed_enabled(true);
    let signed = SIGNED_STATE_BYTES * env::storage_byte_cost().as_yoctonear();
    assert_eq!(pcall(&mut c, "x.near", "m", "{}", max - NEAR - signed + 1, TGAS), "E_RESERVE");
    assert_eq!(pcall(&mut c, "x.near", "m", "{}", max - NEAR - signed, TGAS), "ok");
    // below RESERVE: a call with no deposit goes, one with 1 yocto doesn't
    let mut d = named();
    for (dep, want) in [(0, "ok"), (1, "E_RESERVE")] {
        at_with(TA, "alice.near", 1, T0, 300, NEAR + RESERVE / 2);
        assert_eq!(
            outcome(|| d.owner_call(a("airdrop.near"), "claim".into(), "{}".into(), U128(dep), U64(TGAS))),
            want
        );
    }
}

/// owner-call.md rows 4 (unit), 6, 7: the signed `call` op runs the same body; in a batch with
/// other ops each runs in order; never beside `upgrade` or `withdraw_all` (they stand alone).
#[test]
fn x05_owner_call_signed_door_batches() {
    let s = Signer::ed25519("o-ed");
    let mut c = signer_ta(&s, T0);
    let call = r#"{"op":"call","receiver":"x.near","method":"claim","args":"{}","deposit":"0","gas":"5000000000000"}"#;
    let ops = format!(r#"[{call},{{"op":"withdraw","token":null,"amount":"1","to":"bob.near"}}]"#);
    let mp = sign(&s, Standard::Nep413, TA, &c, &ops, T0);
    assert_eq!(run_signed(&mut c, TA, mp, T0), "ok");
    let rs = get_created_receipts();
    assert_eq!(rs.iter().map(|r| r.receiver_id.as_str()).collect::<Vec<_>>(), vec!["x.near", "bob.near"]);
    assert!(get_logs()
        .iter()
        .any(|l| l.contains(r#""ops":["call x.near claim deposit 0 gas 5000000000000 args "#)));
    for solo in [
        format!(r#"{{"op":"upgrade","code_hash":"{H1}"}}"#),
        r#"{"op":"withdraw_all","to":"bob.near","tokens":[]}"#.into(),
    ] {
        for ops in [format!("[{call},{solo}]"), format!("[{solo},{call}]")] {
            let mp = sign_with(
                &s,
                Standard::Nep413,
                TA,
                &s.owner_id(),
                salt_of(&c),
                &ops,
                T0,
                T0 + 60 * NS_PER_SEC,
                9,
            );
            assert_eq!(run_signed(&mut c, TA, mp, T0), "E_OPS", "{ops}");
        }
    }
}

/// owner-call.md rows 33, 41, 43: no cap is charged (device day, relayer week, withdraw day),
/// nothing is stored but the event, nothing is marked in flight (an upgrade right after goes).
#[test]
fn x05_owner_call_charges_nothing_and_holds_no_door() {
    let mut c = named();
    let day = serde_json::to_string(&c.get_day()).unwrap();
    let week = serde_json::to_string(&c.get_relayer_week()).unwrap();
    let wd = serde_json::to_string(&c.get_withdraw_day()).unwrap();
    at(TA, "alice.near", 1, T0);
    let used = env::storage_usage();
    c.owner_call(a("x.near"), "claim".into(), r#"{"a":1}"#.into(), U128(NEAR), U64(20 * TGAS));
    assert_eq!(env::storage_usage(), used, "nothing stored");
    assert_eq!(serde_json::to_string(&c.get_day()).unwrap(), day);
    assert_eq!(serde_json::to_string(&c.get_relayer_week()).unwrap(), week);
    assert_eq!(serde_json::to_string(&c.get_withdraw_day()).unwrap(), wd);
    assert!(!crate::upgrade::in_flight());
    at(TA, "alice.near", 1, T0);
    assert_eq!(outcome(|| c.owner_upgrade(H1.parse().unwrap())), "ok");
}

/// owner-call.md row 31: the input token of a pending order fire is not locked (only a route or a Nearrr
/// lock is), so a call to it goes, as `owner_withdraw` of it does; the fire's settle reads what came back.
#[test]
fn x05_owner_call_to_a_pending_fires_input_token() {
    let mut c = named();
    at(TA, TA, 0, T0);
    let o = Order {
        token_in: a("wrap.near"),
        token_out: a("meme.near"),
        amount_in: U128(NEAR),
        min_out: U128(1),
        trigger_meta: String::new(),
        expires_at_ns: U64(u64::MAX),
        dexes: vec![a("v2.ref-finance.near")],
        pending: true,
    };
    crate::save_order(7, &o);
    let mut idx = crate::order_index();
    idx.push((7, u64::MAX));
    crate::set_order_index(&idx);
    assert!(crate::upgrade::in_flight(), "the fire is pending");
    assert_eq!(pcall(&mut c, "wrap.near", "near_withdraw", r#"{"amount":"1"}"#, 1, 5 * TGAS), "ok");
    assert_eq!(get_created_receipts()[0].receiver_id, a("wrap.near"));
}

// ============================================================ C70-16 (M5): the used-nonce ring

/// The `un` record as 1.6.0 lays it out (borsh `Vec<([u8; 32], u64)>`): every read here decodes
/// the raw bytes with that layout, so a layout change fails these tests too.
fn raw_nonces() -> Vec<([u8; 32], u64)> {
    near_sdk::borsh::from_slice(&env::storage_read(crate::owner::K_OWNER_NONCES).unwrap()).unwrap()
}

/// A `set_caps` payload (it leaves the salt alone, so an old payload meets only the nonce store)
/// with nonce deadline = deadline `dl` (whole ms) and nonce random bytes `[rnd; 15]`.
fn ring_payload(s: &Signer, salt: [u8; 4], dl: u64, rnd: u8) -> MultiPayload {
    sign_with(s, Standard::RawEd25519, TA, &s.owner_id(), salt, &caps_op(NEAR, 3 * NEAR), T0, dl, rnd)
}

/// Both doors on one payload: the view (`owner_signed_check`, what the engine trusts) and the
/// call must reach the same verdict.
fn both_doors(c: &mut TradingAccount, mp: MultiPayload, now: u64) -> String {
    let view = check_err(c, TA, mp.clone(), now);
    let call = run_signed(c, TA, mp, now);
    assert_eq!(view, call, "owner_signed_check and owner_signed disagree");
    call
}

/// C70-16 (a, b, c, e): more than 32 payloads inside one 15-min window all run (no capacity
/// refusal); the store never holds more than 32; the earliest nonce deadline is evicted and every
/// evicted nonce is refused `E_NONCE_DEADLINE`, every live one `E_NONCE_USED`, by both doors; a
/// later payload runs after. Ties: payloads 2k and 2k + 1 share a nonce deadline, so after the
/// 33rd the floor equals a deadline still live in the store (payload 1), which keeps
/// `E_NONCE_USED`. RED at c1532dc6d: the 33rd payload is refused `E_NONCES_FULL`.
#[test]
fn c70_16_more_than_32_payloads_run_and_none_replays() {
    let s = Signer::ed25519("o-ed");
    let mut c = signer_ta(&s, T0);
    let salt = salt_of(&c);
    // monotone nonce deadlines (as the owner-payload builder signs: now + 10 min), pairs tied
    let dl = |i: u64| T0 + 600 * NS_PER_SEC + (i / 2) * NS_PER_SEC;
    let mp = |i: u64| ring_payload(&s, salt, dl(i), i as u8);
    // (a) 33 inside one window
    for i in 0..33 {
        assert_eq!(both_doors(&mut c, mp(i), T0 + i * NS_PER_SEC), "ok", "payload {i}");
        assert!(raw_nonces().len() <= oa::MAX_OWNER_NONCES, "payload {i}");
    }
    let now = T0 + 33 * NS_PER_SEC;
    assert_eq!(raw_nonces().len(), oa::MAX_OWNER_NONCES);
    assert_eq!(c.get_owner_auth().nonces_live, 32);
    // payload 0 was evicted (earliest deadline, first of its tie); payload 1 shares its deadline
    // (= the floor) and is still in the store
    assert_eq!(both_doors(&mut c, mp(0), now), "E_NONCE_DEADLINE");
    assert_eq!(both_doors(&mut c, mp(1), now), "E_NONCE_USED");
    // (a) then 40
    for i in 33..40 {
        assert_eq!(both_doors(&mut c, mp(i), T0 + i * NS_PER_SEC), "ok", "payload {i}");
        assert_eq!(raw_nonces().len(), oa::MAX_OWNER_NONCES, "payload {i}");
    }
    // (b) after 40: 0..8 were evicted, 8..40 are live; every replay refused, both doors agree
    let now = T0 + 40 * NS_PER_SEC;
    for i in 0..40 {
        let want = if i < 8 { "E_NONCE_DEADLINE" } else { "E_NONCE_USED" };
        assert_eq!(both_doors(&mut c, mp(i), now), want, "replay {i}");
    }
    let mut live: Vec<u64> = raw_nonces().iter().map(|(_, e)| *e).collect();
    live.sort();
    assert_eq!(live, (8..40).map(dl).collect::<Vec<_>>());
    // the floor record: 8 bytes, the last evicted deadline (payload 7's)
    assert_eq!(env::storage_read(crate::owner::K_NONCE_FLOOR).unwrap(), dl(7).to_le_bytes());
    // (c) a later payload with a later nonce deadline runs; the store stays at 32
    let later = ring_payload(&s, salt, T0 + 700 * NS_PER_SEC, 200);
    assert_eq!(both_doors(&mut c, later.clone(), now), "ok");
    assert_eq!(raw_nonces().len(), oa::MAX_OWNER_NONCES);
    assert_eq!(c.get_owner_auth().nonces_live, 32);
    assert_eq!(both_doors(&mut c, later, now + 1), "E_NONCE_USED");
    assert_eq!(both_doors(&mut c, mp(8), now + 1), "E_NONCE_DEADLINE", "evicted by the 41st");
    assert_eq!(both_doors(&mut c, mp(9), now + 1), "E_NONCE_USED", "tied with the floor, live");
    // the bounded store's one cost: a never-used payload whose nonce deadline is at or below the
    // floor (33 payloads with deadlines at or above it landed first) is refused as evicted ones
    let floor = dl(8);
    assert_eq!(both_doors(&mut c, ring_payload(&s, salt, floor, 201), now + 1), "E_NONCE_DEADLINE");
    assert_eq!(both_doors(&mut c, ring_payload(&s, salt, floor + 1_000_000, 202), now + 1), "ok");
}

/// C70-16 (d): a 1.6.0 account's `un` record already holding 32 live entries decodes unchanged
/// after the upgrade (no migrate step): it counts, its nonces stay used, and the 33rd payload
/// runs, evicting the earliest. RED at c1532dc6d: the 33rd is refused `E_NONCES_FULL`.
#[test]
fn c70_16_a_full_160_store_takes_the_33rd() {
    let s = Signer::ed25519("o-ed");
    let mut c = signer_ta(&s, T0);
    let salt = salt_of(&c);
    // 32 payloads 1.6.0 accepted, written newest first (eviction picks by deadline, not place)
    let dl = |i: u64| T0 + 300 * NS_PER_SEC + i * NS_PER_SEC;
    let old: Vec<([u8; 32], u64)> =
        (0..32u64).rev().map(|i| (oa::versioned_nonce(salt, dl(i), [i as u8; 15]), dl(i))).collect();
    env::storage_write(crate::owner::K_OWNER_NONCES, &near_sdk::borsh::to_vec(&old).unwrap());
    assert_eq!(c.get_owner_auth().nonces_live, 32);
    let mp = |i: u64| ring_payload(&s, salt, dl(i), i as u8);
    assert_eq!(both_doors(&mut c, mp(0), T0), "E_NONCE_USED");
    assert_eq!(both_doors(&mut c, mp(31), T0), "E_NONCE_USED");
    assert!(!env::storage_has_key(crate::owner::K_NONCE_FLOOR), "a 1.6.0 account has no floor");
    assert_eq!(both_doors(&mut c, mp(32), T0), "ok", "the 33rd");
    assert_eq!(env::storage_read(crate::owner::K_NONCE_FLOOR).unwrap(), dl(0).to_le_bytes());
    let st = raw_nonces();
    assert_eq!(st.len(), oa::MAX_OWNER_NONCES);
    assert!(!st.iter().any(|(_, e)| *e == dl(0)), "the earliest deadline went");
    assert_eq!(both_doors(&mut c, mp(0), T0 + 1), "E_NONCE_DEADLINE");
    for i in 1..33 {
        assert_eq!(both_doors(&mut c, mp(i), T0 + 1), "E_NONCE_USED", "replay {i}");
    }
}

// ============================================================ C70-66 (D11: forward only)

/// The published account code of the releases before 1.7.0 (docs/contract-report.md "Reproducible build" lines;
/// mainnet ran 1.5.0 and 1.6.0, deploy/contracts/mainnet.expected.json), written out here on their own so these
/// rows don't read the list they test.
const PUBLISHED: [&str; 5] = [
    "53kXHafSbLaYp8ZNbmgwDnWXrz8DtrpEvvQAHzNmY6Fu", // 1.6.0
    "G2Rfp2PCJrLNSnsknmT2npcMZYje5Zg8fAUL4DPzgmCD", // 1.5.0
    "F42ovtTDyMNt1oZTbpxiijajTBdbMU26WKLxoSBj2t7r", // 1.4.8
    "BGL5djpSQjLeAcxRSemA4QY6jRaV9JVe8fPHpS6HeQy9", // 1.4.7
    "8izy9cwgboerCGnzXjmVC2mCr7HqWStWhhpmSqomb8oQ", // 1.4.6
];
const V160: &str = PUBLISHED[0];

fn earlier_refusal(ev: &str, h: &str) -> bool {
    let want = format!("{{\"code_hash\":\"{h}\",\"reason\":\"earlier_release\"}}");
    logged(ev).iter().any(|l| l.contains(&want))
}

/// The recorded installed hash: None (`ch` absent: created before 1.6.0, hopped by predecessor doors), the stale
/// 1.6.0 one (created at 1.6.0, hopped by 1.6.0's door, which records nothing) or this account's own 1.7.0 code
/// (created at 1.7.0, or reinstalled by a 1.7.0 door).
fn with_installed(h: Option<&str>) -> TradingAccount {
    let mut c = named();
    auto_on(&mut c, "alice.near", T0);
    match h {
        Some(h) => env::storage_write(crate::upgrade::K_CODE_HASH, &h32(h)),
        None => env::storage_remove(crate::upgrade::K_CODE_HASH),
    };
    c
}

/// C70-66 (a): the permissionless apply never installs the published code of an earlier release, whatever the
/// account recorded as installed, and names it (`auto_upgrade_refused{code_hash, reason: earlier_release}`). RED on
/// contracts/v170-final bd70765ce: it installs the hash (with `ch` absent or 1.7.0's), or says `nothing_new` when
/// the stale record happens to name it.
#[test]
fn c70_66_auto_apply_refuses_every_earlier_release() {
    for installed in [None, Some(V160), Some(H2)] {
        for h in PUBLISHED {
            let mut c = with_installed(installed);
            assert_eq!(apply(&mut c, T0 + 1, approved(&[h])), "ok");
            assert!(get_created_receipts().is_empty(), "{installed:?} {h}: {:?}", get_created_receipts());
            assert!(earlier_refusal("auto_upgrade_refused", h), "{installed:?} {h}: {:?}", get_logs());
            assert!(c.get_auto_upgrade().pending.is_none());
            assert!(!env::storage_has_key(K_APPLYING), "no apply in flight is recorded");
        }
    }
}

/// C70-66 (a): the schedule never makes an earlier release pending and names the refusal. RED on
/// contracts/v170-final bd70765ce: `auto_upgrade_scheduled` with the earlier hash.
#[test]
fn c70_66_schedule_refuses_every_earlier_release() {
    for installed in [None, Some(V160), Some(H2)] {
        for h in PUBLISHED {
            let mut c = with_installed(installed);
            schedule(&mut c, T0 + 1, approved(&[h]));
            assert!(c.get_auto_upgrade().pending.is_none(), "{installed:?} {h}");
            assert!(earlier_refusal("auto_upgrade_refused", h), "{installed:?} {h}: {:?}", get_logs());
            assert!(logged("auto_upgrade_scheduled").is_empty());
        }
    }
}

/// C70-66: an approved earlier release ahead of a later one in the factory's list blocks nothing: the schedule
/// makes the later one pending and the apply installs it. RED on contracts/v170-final bd70765ce: both take the
/// earlier release, the first in the list.
#[test]
fn c70_66_an_earlier_release_never_blocks_a_later_one() {
    let mut c = with_installed(Some(H2));
    schedule(&mut c, T0 + 1, approved(&[V160, H1]));
    assert_eq!(c.get_auto_upgrade().pending.unwrap().code_hash, H1);
    assert_eq!(apply(&mut c, T0 + 2, approved(&[V160, H1])), "ok");
    assert!(upgraded_to(H1), "{:?}", get_created_receipts());
}

/// C70-66: an earlier release left pending (a schedule of earlier 1.7.x code, kept by a same-version reinstall) is
/// dropped by the next schedule or apply, as a hash the factory stopped approving is (`auto_upgrade_dropped{reason:
/// earlier_release}`), never left to hold or install. RED on contracts/v170-final bd70765ce: the apply installs it.
#[test]
fn c70_66_an_earlier_release_left_pending_is_dropped() {
    for by_apply in [false, true] {
        let mut c = with_installed(Some(H2));
        write_auto(&AutoUpgrade { enabled: true, pending: Some((h32(V160), T0)), vetoed: vec![] });
        if by_apply {
            assert_eq!(apply(&mut c, T0 + 1, approved(&[V160])), "ok");
        } else {
            schedule(&mut c, T0 + 1, approved(&[V160]));
        }
        assert!(get_created_receipts().is_empty(), "{by_apply}: {:?}", get_created_receipts());
        assert!(c.get_auto_upgrade().pending.is_none(), "{by_apply}");
        assert!(earlier_refusal("auto_upgrade_dropped", V160), "{by_apply}: {:?}", get_logs());
        assert!(earlier_refusal("auto_upgrade_refused", V160), "{by_apply}: {:?}", get_logs());
    }
}

/// C70-66: a callback older code scheduled (1.6.0's apply names its hash) that names an earlier release installs
/// nothing. RED on contracts/v170-final bd70765ce: it installs 1.6.0.
#[test]
fn c70_66_an_older_codes_callback_naming_an_earlier_release() {
    let mut c = with_installed(None);
    cb_gas(T0 + 1, 300, approved(&[V160]));
    c.on_auto_apply_checked(Some(V160.parse().unwrap()));
    assert!(get_created_receipts().is_empty(), "{:?}", get_created_receipts());
    assert!(earlier_refusal("auto_upgrade_refused", V160), "{:?}", get_logs());
}

/// C70-66 (a): the owner's signed `upgrade` to an earlier release is refused in its own receipt
/// (`E_EARLIER_RELEASE`, before the factory read: the nonce stays unused), and its callback refuses one that a
/// callback older code scheduled names (`upgrade_refused{reason: earlier_release}`). RED on contracts/v170-final
/// bd70765ce: the factory read is scheduled and the callback installs it.
#[test]
fn c70_66_signed_upgrade_refuses_every_earlier_release() {
    let s = Signer::ed25519("o-ed");
    for h in PUBLISHED {
        let mut c = signer_ta(&s, T0);
        let ops = format!(r#"[{{"op":"upgrade","code_hash":"{h}"}}]"#);
        let mp = sign_with(
            &s,
            Standard::Nep413,
            TA,
            &s.owner_id(),
            salt_of(&c),
            &ops,
            T0,
            T0 + 60 * NS_PER_SEC,
            1,
        );
        at_with(TA, RELAYER, 0, T0, 300, 10 * NEAR);
        assert_eq!(outcome(|| c.owner_signed(mp)), "E_EARLIER_RELEASE", "{h}");
        assert!(get_created_receipts().is_empty());
        cb_gas(T0, 300, approved(&[h]));
        c.on_upgrade_checked(h.parse().unwrap());
        assert!(get_created_receipts().is_empty(), "{h}: {:?}", get_created_receipts());
        assert!(earlier_refusal("upgrade_refused", h), "{h}: {:?}", get_logs());
    }
}

/// C70-66: `EARLIER_RELEASES` is the published record. Every account release docs/contract-report.md records as a
/// reproducible build ("Reproducible build ... trading_account X.Y.Z `hash`") older than this crate's version is
/// listed with its version, and nothing else is: this release's own code never is, so the check stays true once
/// this release is published and pinned. The code deploy/contracts/mainnet.expected.json pins must be one the
/// report records, so a release that pins new code without recording it (and so without listing the code it
/// replaced, at the next version) fails here. The rows above check each listed hash on every door. In the public
/// contracts tree (no monorepo around it) neither file exists and there is nothing to read; in the monorepo
/// (pnpm-workspace.yaml) both must.
#[test]
fn c70_66_earlier_releases_match_the_published_record() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let read = |p: &str| std::fs::read_to_string(format!("{root}/{p}")).ok();
    let (report, expected) =
        (read("docs/contract-report.md"), read("deploy/contracts/mainnet.expected.json"));
    let monorepo = std::path::Path::new(&format!("{root}/pnpm-workspace.yaml")).exists();
    let (Some(report), Some(expected)) = (report.clone(), expected.clone()) else {
        assert!(!monorepo && report.is_none() && expected.is_none(), "the monorepo holds both files");
        return;
    };
    let ver = |s: &str| -> (u32, u32, u32) {
        let v: Vec<u32> = s.split('.').map(|x| x.parse().unwrap_or_else(|_| panic!("version {s}"))).collect();
        assert_eq!(v.len(), 3, "version {s}");
        (v[0], v[1], v[2])
    };
    let published: Vec<(String, String)> = report
        .lines()
        .filter(|l| l.contains("Reproducible build"))
        .filter_map(|l| {
            let mut w = l.split_once("trading_account ")?.1.split_whitespace();
            let v = w.next()?.to_string();
            let h = w.next()?.trim_matches(|c| c == '`' || c == ',').to_string();
            assert_eq!(h32(&h).len(), 32, "{l}");
            Some((v, h))
        })
        .collect();
    assert!(published.len() >= crate::upgrade::EARLIER_RELEASES.len(), "{published:?}");
    let me = ver(env!("CARGO_PKG_VERSION"));
    let mut want: Vec<(&str, &str)> =
        published.iter().filter(|(v, _)| ver(v) < me).map(|(v, h)| (v.as_str(), h.as_str())).collect();
    want.sort();
    want.dedup();
    let mut listed = crate::upgrade::EARLIER_RELEASES.to_vec();
    listed.sort();
    assert_eq!(
        listed, want,
        "EARLIER_RELEASES vs docs/contract-report.md's reproducible builds before {me:?}"
    );
    let pinned =
        serde_json::from_str::<Value>(&expected).unwrap()["account_code_hash"].as_str().unwrap().to_string();
    assert!(published.iter().any(|(_, h)| *h == pinned), "the pinned {pinned} is not in the report");
    // and the rows above use the same set
    let mut rows = PUBLISHED.to_vec();
    rows.sort();
    let mut hashes: Vec<&str> = listed.iter().map(|(_, h)| *h).collect();
    hashes.sort();
    assert_eq!(rows, hashes);
}

/// C70-66 (b): the owner's predecessor door stays sovereign: `owner_upgrade` to the published 1.6.0 still schedules
/// the guarded batch (the owner's risk).
#[test]
fn c70_66_owner_upgrade_stays_sovereign() {
    let mut c = with_installed(Some(H2));
    at(TA, "alice.near", 1, T0 + 1);
    c.owner_upgrade(V160.parse().unwrap());
    assert!(upgraded_to(V160), "{:?}", get_created_receipts());
}
