//! TA 1.7.0 C70-52 (`owner_withdraw_all` skip-held + `get_locks` + gas-sized count + C70-63/D13).
//! These initial tests compile against `afe89798b` to prove RED-before failures (E_Q_BUSY / no skip /
//! missing D2-D4 refusal / E_TOO_MANY_TOKENS at 7 / wrong gas checks), then expand after C70-52 lands.
use super::*;
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::{Home, OwnerAuthInit, Standard};

fn ta_with_home(owner: &str, init: Option<OwnerAuthInit>) -> TradingAccount {
    ctx("tt.near", 0, 10 * NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, 10 * NEAR, T0);
    TradingAccount::init(
        a(owner),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        vec![Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic }],
        a("wrap.near"),
        None,
        init,
        None,
    )
}

fn events(ev: &str) -> Vec<near_sdk::serde_json::Value> {
    get_logs()
        .into_iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:").map(|s| s.to_string()))
        .filter_map(|s| near_sdk::serde_json::from_str::<near_sdk::serde_json::Value>(&s).ok())
        .filter(|v| v["event"] == ev)
        .map(|v| v["data"].clone())
        .collect()
}

/// B1 (WD1): locked token at entry is skipped (`owner_withdraw{ok:false}` +
/// `owner_withdraw_skipped{reason:"locked"}`), NOT panicked with `E_Q_BUSY`, and only unlocked
/// tokens trigger view calls.
#[test]
fn b1_entry_skips_locked_token_instead_of_panicking() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    crate::chain::lock("t1.near", "r1");

    ctx_gas("owner.near", 1, 10 * NEAR, T0 + 2, 300);
    c.owner_withdraw_all(a("bob.near"), vec![a("t1.near"), a("t2.near")]);

    let skipped = events("owner_withdraw_skipped");
    assert_eq!(skipped.len(), 1, "expected 1 skipped event, logs={:?}", get_logs());
    assert_eq!(skipped[0]["token"], "t1.near");
    assert_eq!(skipped[0]["reason"], "locked");
    let wd = events("owner_withdraw");
    assert!(wd.iter().any(|d| d["token"] == "t1.near" && d["ok"] == false), "{wd:?}");

    let rs = get_created_receipts();
    let sent: Vec<String> = rs.iter().map(|r| r.receiver_id.to_string()).collect();
    assert!(!sent.contains(&"t1.near".to_string()), "locked token must save view reads: {sent:?}");
    assert!(sent.contains(&"t2.near".to_string()), "unlocked token must still query: {sent:?}");
}

/// B4 (WD1/WD2): token locked between entry and phase 2 is skipped in `on_withdraw_all_balances`
/// (not `E_Q_BUSY`), while unlocked `t2.near` still dispatches `ft_transfer`.
#[test]
fn b4_phase2_skips_token_locked_between_phases() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    crate::chain::lock("t1.near", "r1");

    let ok_s = |s: &str| PromiseResult::Successful(s.as_bytes().to_vec());
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(STORAGE_BYTES)
            .block_timestamp(T0 + 2)
            .prepaid_gas(Gas::from_tgas(180))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![
            ok_s("\"0\""),
            ok_s("\"50\""),
            ok_s("\"80\""),
            ok_s("{\"total\":\"1250000000000000000000\"}"),
            ok_s("{\"total\":\"1250000000000000000000\"}"),
        ],
    );
    c.on_withdraw_all_balances(a("bob.near"), vec![a("t1.near"), a("t2.near")], None, None);

    let skipped = events("owner_withdraw_skipped");
    assert!(
        skipped.iter().any(|d| d["token"] == "t1.near" && d["reason"] == "locked" && d["amount"] == "50"),
        "expected phase-2 locked skip for t1.near: {:?}",
        get_logs()
    );
    let rs = get_created_receipts();
    assert!(rs.iter().any(|r| r.receiver_id == a("t2.near")), "t2.near must dispatch: {rs:?}");
    assert!(!rs.iter().any(|r| r.receiver_id == a("t1.near")), "t1.near must not dispatch: {rs:?}");
}

/// D2-D4 + D13 (WD7 / C70-63): `intents_home` refuses `to == owner` with `E_BAD_OP` (plain AND
/// signed `owner_signed_check` / `owner_signed`), while `near_home` allows `to == owner`; both
/// refuse `to` in `{me, wrap, verifier(), DEFAULT_INTENTS}`.
#[test]
fn d2_to_d4_intents_home_and_protocol_destinations_refused() {
    // 1) Named intents_home owner: plain owner_withdraw_all(owner, []) must refuse E_BAD_OP
    let s = Signer::ed25519("wd-ih");
    let init = OwnerAuthInit { kind: s.kind(), home: Home::Near };
    let mut c = ta_with_home(&s.owner_id(), Some(init));
    let owner_id = a(&s.owner_id());

    ctx_gas(&s.owner_id(), 1, 10 * NEAR, T0 + 1, 300);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.owner_withdraw_all(owner_id.clone(), vec![]))),
        "E_BAD_OP",
        "D2: intents_home plain door must refuse to == owner"
    );

    // 2) Signed WithdrawAll to == owner on intents_home must fail check and signed door with E_BAD_OP
    let auth = c.get_owner_auth();
    let salt_hex = auth.salt;
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&salt_hex[2 * i..2 * i + 2], 16).unwrap());
    let dl = T0 + 60 * NS_PER_SEC;
    let mp = s.sign_ops(
        Standard::Nep413,
        &BodySpec {
            signer_id: s.owner_id(),
            verifying_contract: me().to_string(),
            deadline_ns: dl,
            nonce: owner_auth::versioned_nonce(salt, dl, [1u8; 15]),
            items_json: format!(r#"[{{"op":"withdraw_all","to":"{}","tokens":[]}}]"#, s.owner_id()),
        },
    );
    ctx_gas("relayer.near", 0, 10 * NEAR, T0 + 2, 300);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            let _ = c.owner_signed_check(mp.clone());
        })),
        "E_BAD_OP"
    );
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.owner_signed(mp))), "E_BAD_OP");

    // 3) D13: both near_home and intents_home refuse to == me | wrap | intents.near
    let mut near_c = new_account();
    for bad in [me(), a("wrap.near"), a("intents.near")] {
        ctx_gas("owner.near", 1, 10 * NEAR, T0 + 3, 300);
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| near_c.owner_withdraw_all(bad.clone(), vec![]))),
            "E_BAD_OP",
            "D13 near_home must refuse {bad}"
        );
    }

    // 4) near_home allows to == owner
    ctx_gas("owner.near", 1, 10 * NEAR, T0 + 4, 300);
    near_c.owner_withdraw_all(a("owner.near"), vec![]);
}

/// WD5: attaching less than base minimum fails `E_GAS` before scheduling anything; 17 tokens fit
/// under ceiling without `E_TOO_MANY_TOKENS`.
#[test]
fn d5_d8_base_gas_floor_and_ceiling_17_allowed() {
    let mut c = new_account();
    // Less than phase-1 + phase-2 base minimum (e.g. 20 TGas) must fail E_GAS with no receipts
    ctx_gas("owner.near", 1, 10 * NEAR, T0 + 1, 20);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.owner_withdraw_all(a("bob.near"), vec![]))), "E_GAS");
    assert!(get_created_receipts().is_empty(), "E_GAS must not create receipts");

    // 17 distinct tokens at 1,000 TGas must be accepted (free() avoids mock-VM's 25x per-promise fee inflation;
    // real nearcore 1,000 TGas is tested in sandbox `v170_withdraw_all`).
    let toks: Vec<AccountId> = (0..17).map(|i| a(&format!("t{i:02}.near"))).collect();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("owner.near"))
            .signer_account_id(a("owner.near"))
            .attached_deposit(NearToken::from_yoctonear(1))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 2)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(1_000))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::free(),
        Default::default(),
        vec![],
    );
    c.owner_withdraw_all(a("bob.near"), toks);
    assert!(events("owner_withdraw_skipped_gas").is_empty());

    // Low gas trims excess unlocked tokens with ONE `owner_withdraw_skipped_gas{tokens}` log
    let toks5: Vec<AccountId> = (0..5).map(|i| a(&format!("g{i}.near"))).collect();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("owner.near"))
            .signer_account_id(a("owner.near"))
            .attached_deposit(NearToken::from_yoctonear(1))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 3)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(115))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::free(),
        Default::default(),
        vec![],
    );
    c.owner_withdraw_all(a("bob.near"), toks5);
    let trim = events("owner_withdraw_skipped_gas");
    assert_eq!(trim.len(), 1, "{trim:?}");
    assert_eq!(trim[0]["tokens"].as_array().unwrap().len(), 4);

    // 18 distinct tokens refused E_TOO_MANY_TOKENS
    let toks18: Vec<AccountId> = (0..18).map(|i| a(&format!("t{i:02}.near"))).collect();
    ctx_gas("owner.near", 1, 10 * NEAR, T0 + 4, 1_000);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.owner_withdraw_all(a("bob.near"), toks18))),
        "E_TOO_MANY_TOKENS"
    );
}

/// WD5 / Rule 6: proves `MAX_WITHDRAW_TOKENS_170 = 17` is the exact tight ceiling under N4 (<=128
/// joined views + probe), N2 (<=100 logs & <=16,384 B across phase 2 & report with worst-case
/// 64-byte ids, 39-digit amounts, and 64-id `routes_expired`), and 1,000 TGas tx cap, while 18 fails N2.
#[test]
fn ceiling_proof_n2_n4_gas_budget() {
    let n = crate::MAX_WITHDRAW_TOKENS_170;
    let id64 = "a".repeat(64);
    let to64 = "b".repeat(64);
    let max_amt = u128::MAX.to_string();
    assert_eq!(max_amt.len(), 39);

    // N4: 1 wrap + 2n token views + 1 optional probe <= 128 (i.e., 1 + 2n < 128)
    assert!(1 + 2 * n < 128, "N4 joined deps exceeded for n={n}");

    // Worst-case Phase 2 log for one skipped token (`owner_withdraw{ok:false}` + `owner_withdraw_skipped{low_native}`)
    let ev_fail = format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw\",\"data\":{{\"token\":\"{id64}\",\"amount\":\"{max_amt}\",\"to\":\"{to64}\",\"ok\":false}}}}"
    );
    let ev_skip_native = format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw_skipped\",\"data\":{{\"token\":\"{id64}\",\"amount\":\"{max_amt}\",\"to\":\"{to64}\",\"reason\":\"low_native\",\"needed_yocto\":\"{max_amt}\"}}}}"
    );
    let ev_skip_until = format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw_skipped\",\"data\":{{\"token\":\"{id64}\",\"amount\":\"{max_amt}\",\"to\":\"{to64}\",\"reason\":\"locked\",\"until\":\"{}\"}}}}",
        u64::MAX
    );
    assert!(ev_skip_native.len() >= ev_skip_until.len());
    let per_item_bytes = ev_fail.len() + ev_skip_native.len();

    // Worst-case `routes_expired` at 64 x 64-byte ids + 39-digit totals
    let ids_64 = (0..64).map(|_| format!("\"{id64}\"")).collect::<Vec<_>>().join(",");
    let ev_routes = format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"routes_expired\",\"data\":{{\"count\":64,\"ids\":[{ids_64}],\"fee_paid_total\":\"{max_amt}\",\"fee_skipped_total\":\"{max_amt}\",\"remaining\":0}}}}"
    );
    let ev_kept = format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw_kept\",\"data\":{{\"amount\":\"{max_amt}\",\"reason\":\"route_live\"}}}}"
    );

    // Phase 2 at ceiling `n = 17` (`n` tokens + `wrap` skipped, + one `routes_expired` at 64-id bound; `owner_withdraw_kept` is report-only)
    let phase2_bytes = (n + 1) * per_item_bytes + ev_routes.len();
    let phase2_logs = (n + 1) * 2 + 1;
    assert!(phase2_logs <= 100, "phase 2 logs {phase2_logs} > 100");
    assert!(phase2_bytes <= 16_384, "phase 2 log bytes {phase2_bytes} > 16384");

    // n + 1 = 18 breaks N2 in phase 2
    assert!((n + 2) * per_item_bytes + ev_routes.len() > 16_384, "expected n+1 to breach N2");

    // Report at ceiling `n = 17` (`n + 1` item logs + native skip + `owner_withdraw_kept` + `routes_expired`)
    let report_bytes = (n + 1) * ev_fail.len() + per_item_bytes + ev_kept.len() + ev_routes.len();
    let report_logs = (n + 1) + 4;
    assert!(report_logs <= 100 && report_bytes <= 16_384, "report logs={report_logs} bytes={report_bytes}");

    // Gas check: entry at `n = 17` <= 1,000 TGas; `k = 6` fits inside 300 TGas & 330 TGas signed
    let entry_17 = crate::GAS_WITHDRAW_ALL_ENTRY_BASE + (n as u64) * crate::GAS_WITHDRAW_ALL_ENTRY_STEP;
    assert!(entry_17 <= 1_000, "entry gas at n=17 ({entry_17}) > 1000");
    let entry_6 = crate::GAS_WITHDRAW_ALL_ENTRY_BASE + 6 * crate::GAS_WITHDRAW_ALL_ENTRY_STEP;
    assert!(entry_6 <= 280, "k=6 must fit 300 TGas (entry={entry_6}) and 330 TGas signed");
}

/// WD4: `get_locks` reports wrap lock, per-token locks, `in_flight` expiry height, `route_live`,
/// `measure` lock state, and `ceiling == MAX_WITHDRAW_TOKENS_170`.
#[test]
fn get_locks_reports_all_fields() {
    let c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    crate::chain::lock("wrap.near", "uw:1");
    crate::chain::lock("t1.near", "wa:deadbeef");
    crate::chain::lock(crate::unwrap::K_MEASURE, "unwrap:measure");
    crate::upgrade::mark_in_flight(100);
    // Insert one in-flight route (`rp`: `(id, until, pending_height)`) so `route_live` is true
    let rp_val =
        near_sdk::borsh::to_vec(&vec![("r-live".to_string(), T0 + 100_000u64, None::<u64>)]).unwrap();
    env::storage_write(crate::chain::store::K_ROUTE_FLIGHT, &rp_val);

    let v = c.get_locks(vec![a("t1.near"), a("t2.near")]);
    assert_eq!(v.wrap.as_ref().map(|x| x.0.as_str()), Some("uw:1"));
    assert_eq!(v.tokens.len(), 2);
    assert_eq!(v.tokens[0].0, a("t1.near"));
    assert_eq!(v.tokens[0].1.as_ref().map(|x| x.0.as_str()), Some("wa:deadbeef"));
    assert_eq!(v.tokens[1], (a("t2.near"), None));
    assert!(v.in_flight.is_some());
    assert!(v.route_live);
    assert!(v.measure);
    assert_eq!(v.ceiling, crate::MAX_WITHDRAW_TOKENS_170);
}

/// WD2: phase 2 locks dispatched tokens + wrap under `wa:<prefix>`, report unlocks BEFORE reading
/// `liquid_balance()`, and `lock_and_spend` unlocks and skips `low_native` when lock storage would
/// breach `LackBalanceForState`.
#[test]
fn wd2_wa_locks_and_lack_balance_for_state_guard() {
    let mut c = new_account();
    let ok_s = |s: &str| PromiseResult::Successful(s.as_bytes().to_vec());
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(STORAGE_BYTES)
            .block_timestamp(T0 + 2)
            .prepaid_gas(Gas::from_tgas(180))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![
            ok_s("\"500\""),                                // wrap balance > 0 -> locked
            ok_s("\"800\""),                                // t1 balance > 0 -> locked
            ok_s("{\"total\":\"1250000000000000000000\"}"), // t1 registered
        ],
    );
    c.on_withdraw_all_balances(a("bob.near"), vec![a("t1.near")], None, None);

    let w_lock = crate::chain::lock_of("wrap.near").expect("wrap locked by wa:");
    let t_lock = crate::chain::lock_of("t1.near").expect("t1 locked by wa:");
    assert!(w_lock.0.starts_with("wa:"), "{}", w_lock.0);
    assert_eq!(w_lock.0, t_lock.0);
    let holder = w_lock.0.clone();

    // Report unlocks before sweeping native NEAR
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(STORAGE_BYTES)
            .block_timestamp(T0 + 3)
            .prepaid_gas(Gas::from_tgas(25))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(b"{}".to_vec()), PromiseResult::Successful(b"\"ok\"".to_vec())],
    );
    c.on_withdraw_all_report(
        a("bob.near"),
        vec![(a("wrap.near"), U128(500)), (a("t1.near"), U128(800))],
        None,
        Some(holder),
    );
    assert!(crate::chain::lock_of("wrap.near").is_none());
    assert!(crate::chain::lock_of("t1.near").is_none());

    // LackBalanceForState guard inside `withdraw_ft_item` when balance covers `cost` ONLY without lock stake
    ctx(me().as_str(), 0, env::storage_usage() as u128 * 10u128.pow(19) + MAX_STORAGE_DEPOSIT + 1, T0 + 4);
    let mut budget = MAX_STORAGE_DEPOSIT + 1;
    let mut keep = 0;
    let p = crate::withdraw_ft_item(
        &a("t_guard.near"),
        99,
        &a("bob.near"),
        true,
        "wa:guard",
        &mut budget,
        &mut keep,
    );
    assert!(p.is_none(), "expected low_native skip when storage stake would drop liquid below cost");
    assert!(crate::chain::lock_of("t_guard.near").is_none(), "lock must be undone on guard skip");
    assert_eq!(keep, MAX_STORAGE_DEPOSIT + 1 + crate::lock_keep("t_guard.near"));
}

/// WD3 / B11: open upgrade mark skips wNEAR in phase 2 and native sweep in report (`reason:"in_flight"`),
/// while `route_live` without marks keeps `RESERVE` on top of `owner_hold` and emits `owner_withdraw_kept`.
#[test]
fn b11_wd3_in_flight_mark_and_route_live_keep() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    crate::upgrade::mark_in_flight(50);

    let ok_s = |s: &str| PromiseResult::Successful(s.as_bytes().to_vec());
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(STORAGE_BYTES)
            .block_timestamp(T0 + 2)
            .prepaid_gas(Gas::from_tgas(100))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![
            ok_s("\"1000\""),                               // wNEAR > 0
            ok_s("\"50\""),                                 // t1 > 0
            ok_s("{\"total\":\"1250000000000000000000\"}"), // registered
        ],
    );
    c.on_withdraw_all_balances(a("bob.near"), vec![a("t1.near")], None, None);
    let skipped = events("owner_withdraw_skipped");
    assert!(skipped.iter().any(|d| d["token"] == "wrap.near" && d["reason"] == "in_flight"), "{skipped:?}");
    assert!(crate::chain::lock_of("wrap.near").is_none(), "skipped wrap must not be locked");
    assert!(get_created_receipts().iter().any(|r| r.receiver_id == a("t1.near")), "t1 still moves");

    // Report during open mark skips native sweep with reason:"in_flight"
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(STORAGE_BYTES)
            .block_timestamp(T0 + 3)
            .prepaid_gas(Gas::from_tgas(25))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![],
    );
    c.on_withdraw_all_report(a("bob.near"), vec![], None, None);
    assert!(events("owner_withdraw_skipped")
        .iter()
        .any(|d| d["token"] == "near" && d["reason"] == "in_flight"));
    assert!(get_created_receipts().is_empty(), "native transfer must not happen during open mark");

    // Clear mark; leave `route_live` active -> report sweeps leaving RESERVE and emits `owner_withdraw_kept`
    let mut c2 = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 4);
    let rp_val =
        near_sdk::borsh::to_vec(&vec![("r-live-2".to_string(), T0 + 100_000u64, None::<u64>)]).unwrap();
    env::storage_write(crate::chain::store::K_ROUTE_FLIGHT, &rp_val);
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(STORAGE_BYTES)
            .block_timestamp(T0 + 5)
            .prepaid_gas(Gas::from_tgas(25))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![],
    );
    c2.on_withdraw_all_report(a("bob.near"), vec![], None, None);
    let kept = events("owner_withdraw_kept");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["reason"], "route_live");
    assert_eq!(kept[0]["amount"], RESERVE.to_string());
    let rs = get_created_receipts();
    match &rs[0].actions[0] {
        MockAction::Transfer { deposit, .. } => {
            assert_eq!(deposit.as_yoctonear(), 10 * NEAR - LOCKED - RESERVE);
        }
        other => panic!("expected Transfer, got {other:?}"),
    }
}

/// WD7 / D11: failed probe on named `to` emits `owner_withdraw_refused{reason:"no_account"}` and
/// stops phase 2 cleanly; 64-hex & `0x`+40-hex destinations omit the probe Transfer.
#[test]
fn d11_wd7_probe_failure_and_implicit_skip() {
    let mut c = new_account();
    let ok_s = |s: &str| PromiseResult::Successful(s.as_bytes().to_vec());
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(STORAGE_BYTES)
            .block_timestamp(T0 + 2)
            .prepaid_gas(Gas::from_tgas(100))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![
            ok_s("\"500\""),
            ok_s("\"800\""),
            ok_s("null"),
            PromiseResult::Failed, // probe failed
        ],
    );
    c.on_withdraw_all_balances(a("ghost.near"), vec![a("t1.near")], None, Some(true));
    let refused = events("owner_withdraw_refused");
    assert_eq!(refused.len(), 1, "{:?}", get_logs());
    assert_eq!(refused[0]["to"], "ghost.near");
    assert_eq!(refused[0]["reason"], "no_account");
    assert!(events("owner_withdraw").is_empty(), "must not emit owner_withdraw when probe failed");
    assert!(get_created_receipts().is_empty(), "must not dispatch or schedule report on failed probe");

    // 64-hex & 0x+40-hex implicit recipients skip the 1-yocto probe at entry
    for imp in ["a1b2c3d4".repeat(8), format!("0x{}", "cd".repeat(20))] {
        ctx_gas("owner.near", 1, 10 * NEAR, T0 + 3, 300);
        c.owner_withdraw_all(a(&imp), vec![a("t1.near")]);
        assert!(
            !get_created_receipts().iter().any(|r| r.receiver_id == a(&imp)),
            "implicit {imp} must not receive probe Transfer"
        );
    }
}
