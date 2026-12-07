//! Round 4 Pillow Auditors remediation regression tests (Queue-Contract v1.7.0).
//! Every test here compiles against the pre-fix 5d990fcd2 baseline, FAILS before the fix
//! (red-before), and PASSES after (green-after).
use super::v170_config::{allocated, events, key, sync_pages};
use super::*;
use crate::platform::model::*;
use near_sdk::serde_json::json;

const RHEA: &str = "v2.ref-finance.near";
const DCL: &str = "dclv2.ref-labs.near";
const PLACH: &str = "dex.intear.near";
const MEME: &str = "meme.near";
const WRAP: &str = "wrap.near";
const AIDOLS: &str = "aidols.near";

fn audit_account() -> TradingAccount {
    ctx("tt.near", 0, NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, NEAR, T0);
    let mut c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(5 * NEAR, 10 * NEAR),
        vec![
            Dex { id: a(RHEA), kind: DexKind::RheaClassic },
            Dex { id: a(DCL), kind: DexKind::RheaDcl },
            Dex { id: a(PLACH), kind: DexKind::Plach },
            Dex { id: a(AIDOLS), kind: DexKind::AidolsCurve(crate::venues::AidolsPad::Near) },
        ],
        a(WRAP),
        None,
        None,
        None,
    );
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(vec![])],
    );
    c.on_automation_set(auto_pk(), None, Some(true), Some("now".into()), None);
    allocated();
    c
}

fn rhea_msg_raw(tin: &str, tout: &str, min: u128, skip_unwrap: bool) -> String {
    json!({
        "actions": [{"pool_id": 7, "token_in": tin, "token_out": tout, "min_amount_out": min.to_string()}],
        "skip_unwrap_near": skip_unwrap
    })
    .to_string()
}

#[test]
fn unr_d_02_owner_call_blocks_factory_id() {
    let mut c = audit_account();
    ctx("owner.near", 1, 10 * NEAR, T0 + 2);
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.owner_call(a("tt.near"), "on_account_closed".into(), "{}".into(), U128(0), U64(20 * TGAS));
    }));
    assert_eq!(err, "E_BAD_OP");
}

#[test]
fn unr_d_04_blocks_default_intents_and_live_intents_change() {
    let mut c = audit_account();
    // Override verifier to an attacker mock
    ctx("owner.near", 1, 10 * NEAR, T0 + 2);
    c.owner_set_oneclick_config(vec![key(9)], 100, Some(a("evil-verifier.near")), None);
    // owner_call targeting DEFAULT_INTENTS ("intents.near") must still fail E_BAD_OP
    ctx("owner.near", 1, 10 * NEAR, T0 + 3);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            c.owner_call(
                a(crate::intents::DEFAULT_INTENTS),
                "ft_withdraw".into(),
                "{}".into(),
                U128(1),
                U64(30 * TGAS),
            );
        })),
        "E_BAD_OP"
    );
    // Live IntentsBuy route blocks owner_set_oneclick_config / owner_clear_oneclick_config changing intents
    let rid = "r-intents-live";
    crate::chain::save_route(
        rid,
        &crate::chain::Route {
            kind: crate::chain::RouteKind::IntentsBuy,
            q: a(MEME),
            origin: a(WRAP),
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
    crate::chain::escrow_add(NEAR / 100);
    ctx("owner.near", 1, 10 * NEAR, T0 + 4);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            c.owner_set_oneclick_config(vec![key(9)], 100, Some(a("other-verifier.near")), None);
        })),
        "E_Q_BUSY"
    );
    ctx("owner.near", 1, 10 * NEAR, T0 + 5);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            c.owner_clear_oneclick_config();
        })),
        "E_Q_BUSY"
    );
}

#[test]
fn unr_d_05_set_automation_key_summary_includes_allowance_and_lanes() {
    let op_plain = crate::owner::OwnerOp::SetAutomationKey {
        public_key: auto_pk(),
        allowance: U128(NEAR),
        gas_key: None,
        lanes: None,
    };
    let s_plain = op_plain.summary();
    assert!(s_plain.contains(&NEAR.to_string()), "plain missing allowance: {s_plain}");

    let op_gas = crate::owner::OwnerOp::SetAutomationKey {
        public_key: auto_pk(),
        allowance: U128(0),
        gas_key: Some(true),
        lanes: Some(8),
    };
    let s_gas = op_gas.summary();
    assert!(s_gas.contains('8'), "gas key missing lanes: {s_gas}");
}

#[test]
fn unr_d_18_zero_storage_deposit_and_aidols_fail_closed() {
    let mut c = audit_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    let id = c
        .place_order(
            a(WRAP),
            a(MEME),
            U128(NEAR / 10),
            U128(10),
            "{}".into(),
            U64(T0 + 86_400 * NS_PER_SEC),
            vec![a(AIDOLS)],
        )
        .0;

    // 1. Extra zero-amount StorageDeposit must fail closed (E_BAD_OP) and never consume MS6 side_limit
    let ops_extra_zero = vec![
        Op::StorageDeposit { token: a(MEME), amount: U128(0) },
        Op::StorageDeposit { token: a(MEME), amount: U128(0) },
        Op::NearDeposit { amount: U128(NEAR / 10) },
        Op::CurveBuy(crate::venues::CurveTrade {
            venue: a(AIDOLS),
            market: Some(MEME.into()),
            quote: None,
            amount: U128(NEAR / 10),
            min_out: U128(10),
            max_out: None,
            gas: U64(120 * TGAS),
            setup: false,
        }),
    ];
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 3);
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.execute_order(U64(id), ops_extra_zero, None, rev(U64(id)));
    }));
    assert_eq!(err, "E_BAD_OP");

    // 2. If MS6 side_limit on Aidols output token is already exhausted (2/2), Aidols CurveBuy must fail closed E_OUTPUT_STORAGE
    let aidols_tok = format!("meme.{AIDOLS}");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 4);
    let id2 = c
        .place_order(
            a(WRAP),
            a(&aidols_tok),
            U128(NEAR / 10),
            U128(10),
            "{}".into(),
            U64(T0 + 86_400 * NS_PER_SEC),
            vec![a(AIDOLS)],
        )
        .0;
    let mut rf = crate::fires::Rf::load(id2);
    assert!(rf.take_side(&a(&aidols_tok), 2));
    assert!(rf.take_side(&a(&aidols_tok), 2));
    rf.save(id2);
    let ops_aidols = vec![
        Op::StorageDeposit { token: a(&aidols_tok), amount: U128(0) },
        Op::NearDeposit { amount: U128(NEAR / 10) },
        Op::CurveBuy(crate::venues::CurveTrade {
            venue: a(AIDOLS),
            market: Some(aidols_tok),
            quote: None,
            amount: U128(NEAR / 10),
            min_out: U128(10),
            max_out: None,
            gas: U64(120 * TGAS),
            setup: false,
        }),
    ];
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 5);
    let err2 = panics(std::panic::AssertUnwindSafe(|| {
        c.execute_order(U64(id2), ops_aidols, None, rev(U64(id2)));
    }));
    assert_eq!(err2, crate::fires::E_OUTPUT_STORAGE);
}

#[test]
fn unr_d_06_required_positive_deposit_respects_ms6_limit() {
    let mut c = audit_account();
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 2);
    let id = c
        .place_order(
            a(WRAP),
            a(MEME),
            U128(NEAR / 10),
            U128(5),
            "{}".into(),
            U64(T0 + 86_400 * NS_PER_SEC),
            vec![a(RHEA)],
        )
        .0;
    let ops = vec![
        Op::StorageDeposit { token: a(MEME), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::FtTransferCall {
            token: a(WRAP),
            receiver_id: a(RHEA),
            amount: U128(NEAR / 10),
            msg: rhea_msg_raw(WRAP, MEME, 5, false),
            gas: U64(150 * TGAS),
        },
    ];
    for i in 0..3u64 {
        ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 10 + i);
        c.execute_order(U64(id), ops.clone(), None, rev(U64(id)));
        let skipped = events("side_deposit_skipped");
        assert_eq!(skipped.len(), usize::from(i >= 2), "fire {i}: {skipped:?}");
        if i >= 2 {
            assert!(get_created_receipts().iter().all(|r| r.receiver_id.as_str() != MEME));
        }
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .account_balance(NearToken::from_yoctonear(20 * NEAR))
                .block_timestamp(T0 + 10 + i)
                .storage_usage(200_000)
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![PromiseResult::Failed],
        );
        // Settle callback not needed here; directly reopen via storage or execute fail
        let mut o = load_order(id).unwrap();
        o.pending = false;
        save_order(id, &o);
    }
    assert_eq!(c.get_fire_state(U64(id)).side, vec![(a(MEME), 2)]);
}

#[test]
fn unr_d_11_msg_bounds_enforced_in_parse() {
    let wrap_id = a(WRAP);
    let meme_id = a(MEME);
    let fees_id = a("fees.near");
    let self_id = me();
    let ctx_m = crate::msg::Ctx { self_id: &self_id, wrap: &wrap_id, token_in: &wrap_id, referrer: &fees_id };
    let huge = format!(
        "{{\"Swap\":{{\"pool_ids\":[\"wrap.near|meme.near|100\"],\"output_token\":\"meme.near\",\"min_output_amount\":\"1\",\"client_id\":\"{}\"}}}}",
        "x".repeat(3000)
    );
    assert!(crate::msg::parse(DexKind::RheaDcl, &huge, &ctx_m).is_err(), "oversized msg must fail");
    let bad_pool =
        r#"{"Swap":{"pool_ids":["wrap.near|meme.near"],"output_token":"meme.near","min_output_amount":"1"}}"#;
    assert!(crate::msg::parse(DexKind::RheaDcl, bad_pool, &ctx_m).is_err(), "2-field DCL pool must fail");
    let nine_pools = format!(
        "{{\"Swap\":{{\"pool_ids\":[{}],\"output_token\":\"meme.near\",\"min_output_amount\":\"1\"}}}}",
        std::iter::repeat_n("\"wrap.near|meme.near|100\"", 9).collect::<Vec<_>>().join(",")
    );
    assert!(crate::msg::parse(DexKind::RheaDcl, &nine_pools, &ctx_m).is_err(), ">8 DCL pools must fail");
    let _ = meme_id;
}

#[test]
fn unr_d_12_op_route_plach_wnear_and_chain_pays_wnear() {
    let mut c = audit_account();
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 2);
    // 1. Op::Route selling MEME -> WRAP with a split leg on Plach paying "nep141:wrap.near" at to==0 must fail E_ROUTE_SHAPE
    let leg_rhea = crate::chain::route::RouteLeg {
        from: 0,
        to: 0,
        input: crate::chain::route::LegIn::Exact { amount: U128(500), min_out: U128(50) },
        leg: crate::chain::ChainLeg::RheaSwap {
            dex: a(RHEA),
            hops: vec![crate::chain::RheaPathHop { pool_id: 7, token_out: a(WRAP) }],
            gas: U64(60 * TGAS),
        },
    };
    let leg_plach = crate::chain::route::RouteLeg {
        from: 0,
        to: 0,
        input: crate::chain::route::LegIn::Exact { amount: U128(500), min_out: U128(50) },
        leg: crate::chain::ChainLeg::PlachSwap {
            dex: a(PLACH),
            swaps: vec![crate::chain::PlachHop {
                dex_id: "rhea".into(),
                message: "7".into(),
                asset_in: format!("nep141:{MEME}"),
                asset_out: format!("nep141:{WRAP}"),
            }],
            min_out: U128(0),
            gas: U64(60 * TGAS),
        },
    };
    let r = crate::chain::route::RouteOp {
        token_in: a(MEME),
        amount: U128(1000),
        token_out: a(WRAP),
        min_final: U128(100),
        layers: vec![crate::chain::route::RouteLayer { legs: vec![leg_rhea, leg_plach], mids: vec![] }],
    };
    let ops = vec![Op::Route(Box::new(r))];
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.execute(ops, "r-plach-wnear".into(), U64(T0 + 60 * NS_PER_SEC), U128(0));
    }));
    assert_eq!(err, crate::chain::route::E_ROUTE_SHAPE);

    // 2. Op::Chain selling MEME -> Q -> WRAP via PlachSwap outputting "nep141:wrap.near" with low liquid
    // NEAR must set FeeHop::Wnear (takes fee from wNEAR proceeds rather than native NEAR / failing E_RESERVE).
    let locked = (env::storage_usage() as u128) * env::storage_byte_cost().as_yoctonear();
    ctx_gas(me().as_str(), 0, locked + RESERVE + NEAR / 1000, T0 + 3, MOCK_PREPAID_TGAS);
    let ch = crate::chain::Chain {
        leg1: crate::chain::ChainLeg::FtTransferCall {
            token: a(MEME),
            receiver_id: a(RHEA),
            amount: U128(1000),
            msg: rhea_msg_raw(MEME, "usdc.near", 10, false),
            gas: U64(60 * TGAS),
        },
        leg2: crate::chain::ChainLeg::PlachSwap {
            dex: a(PLACH),
            swaps: vec![crate::chain::PlachHop {
                dex_id: PLACH_PROGRAM_SEED.into(),
                message: "0AAAAA==".into(),
                asset_in: "nep141:usdc.near".into(),
                asset_out: format!("nep141:{WRAP}"),
            }],
            min_out: U128(10 * NEAR),
            gas: U64(60 * TGAS),
        },
        q: a("usdc.near"),
        min_mid: U128(10),
        max_mid: U128(100),
        min_final: U128(10 * NEAR),
    };
    c.execute(
        vec![Op::StorageDeposit { token: a("usdc.near"), amount: U128(0) }, Op::Chain(Box::new(ch))],
        "ch-plach-wnear".into(),
        U64(T0 + 60 * NS_PER_SEC),
        U128(NEAR),
    );
    let rs = get_created_receipts();
    let cb = rs.last().unwrap();
    let st_json = match &cb.actions[0] {
        MockAction::FunctionCallWeight { args, .. } => String::from_utf8_lossy(args).to_string(),
        _ => panic!("expected callback"),
    };
    assert!(
        st_json.contains("\"fee_hop\":\"Wnear\""),
        "Op::Chain Plach wNEAR sell must set FeeHop::Wnear: {st_json}"
    );
}

#[test]
fn unr_d_20_pre_tax_min_does_not_wrap_on_huge_floor() {
    assert_eq!(crate::venues::tax::pre_tax_min(u128::MAX, 1_000), None);
}

#[test]
fn unr_d_21_kelytra_registered_aborts_if_token_in_busy() {
    let mut c = audit_account();
    let kel = a("kel.near");
    c.dex_allowlist.push(Dex { id: kel.clone(), kind: DexKind::Kelytra });
    let token_in = crate::venues::kelytra::launch_token(0, &kel).unwrap();
    crate::chain::lock(token_in.as_str(), "other-route");
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 2)
            .storage_usage(200_000)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(vec![])],
    );
    let settle = crate::SettleArgs {
        client_order_id: "kel-busy".into(),
        amount: U128(1000),
        counted: U128(0),
        fee: U128(0),
        day_start: U64(utc_day_start(T0)),
        order_id: None,
        relayer_week: None,
        relayer_counted: None,
        proof: Some("curve_out".into()),
        relayer_gas: None,
        fee_bps: None,
        native_trade: Some(false),
        no_reduce: None,
        wrapped: None,
        wrap_separate: None,
        fee_hop: None,
        fire_gas: None,
        mark: None,
        builder: None,
        unwrap_out: None,
        route: None,
        auto_unwrap: None,
    };
    let k = crate::venues::kelytra::KelArgs {
        buy: false,
        launch: U64(0),
        min_out: U128(10),
        dex: 4,
        ex: Some(kel),
    };
    c.on_kelytra_registered(settle, k);
    assert!(get_created_receipts().is_empty(), "must not deposit while token_in is locked");
}

#[test]
fn unr_d_31_unr_d_03_unr_d_36_withdraw_holds_and_ft_reserve() {
    let mut c = audit_account();
    let esc = 2 * NEAR;
    crate::chain::escrow_add(esc);
    // With active escrow, owner_withdraw must keep escrow + RESERVE
    let bal = 10 * NEAR;
    ctx("owner.near", 1, bal, T0 + 2);
    let liq = liquid_balance();
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.owner_withdraw(None, U128(liq - esc - RESERVE + 2), a("bob.near"));
    }));
    assert_eq!(err, "E_HELD_BALANCE");

    // Non-wNEAR FT owner_withdraw omits MAX_STORAGE_DEPOSIT check when close to hold
    ctx("owner.near", 1, LOCKED + esc + RESERVE + 1_000, T0 + 3);
    let err_ft = panics(std::panic::AssertUnwindSafe(|| {
        c.owner_withdraw(Some(a(MEME)), U128(100), a("bob.near"));
    }));
    assert_eq!(err_ft, "E_HELD_BALANCE");

    // on_withdraw_all_report sweep fits GAS_REPORT_CB (< GAS_OVERHEAD = 28 TGas): expired buy route sweeps at 10 TGas
    let rid = "expired-sweep";
    crate::chain::save_route(
        rid,
        &crate::chain::Route {
            kind: crate::chain::RouteKind::IntentsBuy,
            q: a(MEME),
            origin: a(WRAP),
            deposit_address: "d2.near".into(),
            funded: U128(NEAR),
            quote_amount: U128(NEAR),
            q_min: U128(100),
            q_quoted: U128(100),
            slippage_bps: 100,
            fee_escrow: U128(NEAR / 100),
            cont: None,
            cont_deadline_ns: U64(T0 + 1),
            quote_deadline_ns: U64(T0 + 1),
            credited: U128(0),
            spent: U128(0),
            state: crate::chain::RouteState::Funded,
            cont_id: U64(2),
            pending: false,
            pending_height: U64(0),
        },
    )
    .unwrap();
    crate::chain::escrow_add(NEAR / 100);
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + crate::chain::ROUTE_EXPIRY_GRACE_NS + 10_000)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(25))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![],
    );
    c.on_withdraw_all_report(a("bob.near"), vec![], None, None);
    assert!(
        events("routes_expired")
            .iter()
            .any(|d| { d["ids"].as_array().is_some_and(|arr| arr.iter().any(|x| x == rid)) }),
        "expired route should sweep in on_withdraw_all_report: {:?}",
        get_logs()
    );
}

#[test]
fn unr_d_33_switch_keys_enforces_storage_when_owner_hold_positive() {
    let mut c = audit_account();
    let esc = NEAR;
    crate::chain::escrow_add(esc);
    // Balance only barely covers RESERVE + escrow, not 32 new keys!
    ctx("owner.near", 1, LOCKED + esc + RESERVE + 1_000, T0 + 2);
    let adds: Vec<PublicKey> = (10u8..20).map(|i| key(i).parse().unwrap()).collect();
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.owner_switch_keys(adds, vec![]);
    }));
    assert_eq!(err, "E_RESERVE");
}

#[test]
fn unr_d_37_on_tax_gate_refuses_when_token_is_locked() {
    let mut c = audit_account();
    crate::chain::lock(MEME, "nearrr-active");
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 2)
            .storage_usage(200_000)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(b"\"0\"".to_vec())],
    );
    let settle = crate::SettleArgs {
        client_order_id: "tax-busy".into(),
        amount: U128(NEAR / 10),
        counted: U128(NEAR / 10),
        fee: U128(0),
        day_start: U64(utc_day_start(T0)),
        order_id: None,
        relayer_week: None,
        relayer_counted: None,
        proof: Some("wrap".into()),
        relayer_gas: None,
        fee_bps: None,
        native_trade: Some(false),
        no_reduce: None,
        wrapped: None,
        wrap_separate: None,
        fee_hop: None,
        fire_gas: None,
        mark: None,
        builder: None,
        unwrap_out: None,
        route: None,
        auto_unwrap: None,
    };
    let gate = crate::venues::tax::Gate {
        token: a(MEME),
        dex: RHEA.into(),
        kind: crate::venues::tax::TaxKind::Nearly,
        floor: U128(10),
        min_out: U128(10),
        native_out: U128(0),
        view_gas_tgas: 5,
        any_pair: false,
    };
    let call = crate::venues::tax::GatedCall {
        receiver: a(WRAP),
        method: "ft_transfer_call".into(),
        args: "{}".into(),
        deposit: U128(1),
        gas: U64(80 * TGAS),
    };
    c.on_tax_gate(settle, gate, call);
    assert!(get_created_receipts().is_empty(), "must refuse tax gate while gate.token locked");
    assert!(
        events("tax_gate_refused").iter().any(|e| e["reason"] == "out_busy" || e["reason"] == "q_busy"),
        "expected out_busy/q_busy event: {:?}",
        get_logs()
    );
}

#[test]
fn unr_d_42_fee_cap_above_creation_fee_does_not_poison_restrict_keep() {
    let c = audit_account();
    let f = Facts { base: &c.dex_allowlist, creation_fee: 50, creation_recipient: &a("fees.near") };
    let r = crate::platform::parse::parse(
        &json!({
            "seq": "1",
            "restrict": [{"at": "1", "fee": {"fee_bps": 80}}],
            "pages": {}
        })
        .to_string()
        .into_bytes(),
        None,
        &f,
    )
    .unwrap();
    assert_eq!(r.restrict_keep & (1 << S_FEE), 0, "fee_bps 80 <= MAX_FEE_BPS 100 must not set restrict_keep");
}

#[test]
fn unr_d_43_initial_relayer_gen_adopts_on_empty_sync() {
    let mut c = audit_account();
    let k = key(2);
    let raw = json!({
        "seq": "1",
        "restrict": [{"at": "1", "relayer": {"key": k, "idx": 32, "refused": true, "gen": 1}}],
        "pages": {},
        "relayer_gen": 1
    })
    .to_string()
    .into_bytes();
    sync_pages(&mut c, &raw, 0, 0, T0 + 2);
    let synced = events("config_synced").pop().unwrap();
    assert!(
        synced["refused"].as_array().unwrap().is_empty(),
        "empty sync must adopt relayer_gen=1 cleanly, got {:?}",
        synced
    );
    assert_eq!(platform::load().pc.unwrap().relayer_gen, 1);
}

#[test]
fn unr_d_32_max_unproven_reopens_defaults_to_5() {
    assert_eq!(LIMITS[L_MAX_UNPROVEN_REOPENS].default, 5);
    assert_eq!(LIMITS[L_MAX_UNPROVEN_REOPENS].floor, 3);
    assert!(LIMITS[L_MAX_UNPROVEN_REOPENS].live);
}

#[test]
fn unr_d_35_curve_claim_register_checks_venue_switch() {
    let mut c = audit_account();
    let mc = a("meme-cooking.near");
    // Disable meme-cooking.near via platform veto / owner off? Add meme-cooking first then disable via restriction:
    c.dex_allowlist
        .push(Dex { id: mc.clone(), kind: DexKind::FactoryCurve(crate::venues::FactoryPad::MemeCooking) });
    let raw = json!({
        "seq": "1",
        "restrict": [{"at": "1", "venues": {"id": mc.as_str(), "enabled": false}}],
        "pages": {}
    })
    .to_string()
    .into_bytes();
    sync_pages(&mut c, &raw, 0, 0, T0 + 2);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 3);
    let op = Op::CurveClaim(crate::venues::CurveClaim {
        venue: mc,
        action: crate::venues::ClaimAction::MemeCookingRegister,
        market: None,
        token: None,
        amount: Some(U128(1_000_000_000_000_000_000_000)),
    });
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.execute(vec![op], "mc-reg-off".into(), U64(T0 + 60 * NS_PER_SEC), U128(NEAR));
    }));
    assert!(err.contains("E_VENUE_OFF") || err.contains("E_DEX"), "unexpected: {err}");
}

#[test]
fn unr_d_40_near_deposit_refused_while_k_measure_busy() {
    let mut c = audit_account();
    crate::chain::lock(crate::unwrap::K_MEASURE, "active-revshare");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.execute(
            vec![Op::NearDeposit { amount: U128(NEAR / 10) }],
            "nd-during-measure".into(),
            U64(T0 + 60 * NS_PER_SEC),
            U128(0),
        );
    }));
    assert_eq!(err, "E_Q_BUSY");
}

#[test]
fn unr_d_07_gas_key_daily_cap_counts_spent_plus_day_gas() {
    let mut c = audit_account();
    let gas_pk: PublicKey = key(3).parse().unwrap();
    ctx("owner.near", 1, 10 * NEAR, T0 + 10);
    c.owner_set_automation_key(gas_pk.clone(), U128(0), Some(true), Some(4));
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(vec![])],
    );
    c.on_automation_set(gas_pk.clone(), None, Some(true), Some("now".into()), Some(4));
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 11);
    let id = c
        .place_order(
            a(WRAP),
            a(MEME),
            U128(NEAR),
            U128(5),
            "{}".into(),
            U64(T0 + 86_400 * NS_PER_SEC),
            vec![a(RHEA)],
        )
        .0;
    let day = crate::utc_day_start(T0 + 11);
    c.day.start_ns = day;
    c.caps.daily_cap_yocto = U128(2 * NEAR);
    save_day_gas(day, 1_500_000_000_000_000_000_000_000);
    let ops = vec![
        Op::StorageDeposit { token: a(MEME), amount: U128(0) },
        Op::NearDeposit { amount: U128(NEAR) },
        Op::FtTransferCall {
            token: a(WRAP),
            receiver_id: a(RHEA),
            amount: U128(NEAR),
            msg: rhea_msg_raw(WRAP, MEME, 5, false),
            gas: U64(150 * TGAS),
        },
    ];
    ctx_pk(me().as_str(), Some(gas_pk), 0, T0 + 12);
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.execute_order(U64(id), ops, None, rev(U64(id)));
    }));
    assert_eq!(err, "E_CAP_DAILY");
}

#[test]
fn unr_d_22_owner_release_stake_gates_live_route_and_frees_orphan() {
    let mut c = audit_account();
    let rid = "live-stake";
    assert!(crate::stake::take(rid, 256));
    crate::chain::save_route(
        rid,
        &crate::chain::Route {
            kind: crate::chain::RouteKind::IntentsBuy,
            q: a(MEME),
            origin: a(WRAP),
            deposit_address: "d1.near".into(),
            funded: U128(NEAR),
            quote_amount: U128(NEAR),
            q_min: U128(100),
            q_quoted: U128(100),
            slippage_bps: 100,
            fee_escrow: U128(0),
            cont: None,
            cont_deadline_ns: U64(T0 + 86_400 * NS_PER_SEC),
            quote_deadline_ns: U64(T0 + 86_400 * NS_PER_SEC),
            credited: U128(0),
            spent: U128(0),
            state: crate::chain::RouteState::Funded,
            cont_id: U64(1),
            pending: false,
            pending_height: U64(0),
        },
    )
    .unwrap();
    ctx("owner.near", 1, 10 * NEAR, T0 + 2);
    let err_live = panics(std::panic::AssertUnwindSafe(|| {
        c.owner_release_stake(rid.into());
    }));
    assert_eq!(err_live, "E_ROUTE_PENDING");

    // Orphaned stake (no live route) frees storage when upgrade not in flight.
    let orphan = "orphan-stake";
    let orphan_k = [crate::stake::K_STAKE, orphan.as_bytes()].concat();
    assert!(crate::stake::take(orphan, 512));
    assert!(env::storage_has_key(&orphan_k));
    ctx("owner.near", 1, 10 * NEAR, T0 + 3);
    c.owner_release_stake(orphan.into());
    assert!(!env::storage_has_key(&orphan_k));

    let err_missing = panics(std::panic::AssertUnwindSafe(|| {
        c.owner_release_stake(orphan.into());
    }));
    assert_eq!(err_missing, "E_BAD_OP");
}

#[test]
fn unr_d_01_migrate_self_allocates_when_surplus_covers() {
    let c = audit_account();
    env::state_write(&c);
    // Simulate a legacy v1.6.0 account migrating with no K_PX and surplus balance.
    env::storage_remove(crate::platform::records::K_PX);
    env::storage_remove(crate::platform::records::K_PC);
    env::storage_remove(crate::platform::records::K_PO);
    env::storage_remove(crate::platform::records::K_PS);
    env::storage_remove(crate::platform::roles::K_RL);
    crate::upgrade::write_state_version();
    ctx("owner.near", 0, 10 * NEAR, T0 + 2);
    let _migrated = TradingAccount::migrate();
    let rec = crate::platform::try_load_light().unwrap();
    let px = rec.px.expect("migrate should self-allocate K_PX from surplus");
    assert_eq!(px.platform_paid, 0);
}

#[test]
fn unr_d_43_init_learns_refused_slot_after_automation_install() {
    let k = key(2);
    let pk: PublicKey = k.parse().unwrap();
    let raw = super::v170_config::cfg_read(
        1,
        &json!({}),
        json!([{"at": "1", "relayer": {"key": k, "idx": 40, "refused": true}}]),
        0,
        NARROWING_PAGES,
    );
    let cfg_val: near_sdk::serde_json::Value = near_sdk::serde_json::from_slice(&raw).unwrap();
    let input = json!({
        "owner": "owner.near",
        "platform": {"config": cfg_val.to_string(), "paid": "0"}
    });
    let mut b = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("tt.near"))
        .signer_account_id(a("owner.near"))
        .account_balance(NearToken::from_yoctonear(2 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build();
    b.input = input.to_string().into_bytes().into();
    testing_env!(b);
    let _c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 75, fee_recipient: a("fees.near") },
        caps(5 * NEAR, 10 * NEAR),
        vec![Dex { id: a(RHEA), kind: DexKind::RheaClassic }],
        a(WRAP),
        Some(AutomationInit {
            public_key: pk.clone(),
            allowance: U128(NEAR),
            weekly_yocto: None,
            lanes: None,
        }),
        None,
        None,
    );
    assert_eq!(
        crate::platform::roles::load_rl().slot(crate::platform::roles::ROLE_RELAYER_ID, &pk),
        Some(40)
    );
}

#[test]
fn unr_d_22_owner_signed_release_stake() {
    use owner_auth::testkit::{BodySpec, Signer};
    use owner_auth::{self as oa, Home, OwnerAuthInit, OwnerKind, Standard};

    let s = Signer::ed25519("d22-signed");
    ctx("tt.near", 0, 10 * NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, 10 * NEAR, T0);
    let mut c = TradingAccount::init(
        a(&s.owner_id()),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(5 * NEAR, 10 * NEAR),
        vec![Dex { id: a(RHEA), kind: DexKind::RheaClassic }],
        a(WRAP),
        None,
        Some(OwnerAuthInit { kind: OwnerKind::Ed25519, home: Home::Near }),
        None,
    );
    allocated();
    let salt = crate::owner::owner_auth(&a(&s.owner_id())).salt;
    let sign = |ops: &str, rnd: u8| {
        let dl = (T0 + 60 * NS_PER_SEC) / 1_000_000 * 1_000_000;
        s.sign_ops(
            Standard::Nep413,
            &BodySpec {
                signer_id: s.owner_id(),
                verifying_contract: me().to_string(),
                deadline_ns: dl,
                nonce: oa::versioned_nonce(salt, dl, [rnd; 15]),
                items_json: ops.to_string(),
            },
        )
    };
    let check_call = |c: &TradingAccount, mp: oa::MultiPayload| {
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("relayer.near"))
            .signer_account_id(a("relayer.near"))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 5)
            .storage_usage(200_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
        c.owner_signed_check(mp)
    };
    let signed_call = |c: &mut TradingAccount, mp: oa::MultiPayload| {
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("relayer.near"))
            .signer_account_id(a("relayer.near"))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 5)
            .storage_usage(200_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
        panics(std::panic::AssertUnwindSafe(|| c.owner_signed(mp)))
    };

    // 1. Live unexpired route stake -> owner_signed_check accepts op & summarizes; owner_signed refuses E_ROUTE_PENDING.
    let rid = "live:stake-1";
    assert!(crate::stake::take(rid, 256));
    crate::chain::save_route(
        rid,
        &crate::chain::Route {
            kind: crate::chain::RouteKind::IntentsBuy,
            q: a(MEME),
            origin: a(WRAP),
            deposit_address: "d1.near".into(),
            funded: U128(NEAR),
            quote_amount: U128(NEAR),
            q_min: U128(100),
            q_quoted: U128(100),
            slippage_bps: 100,
            fee_escrow: U128(0),
            cont: None,
            cont_deadline_ns: U64(T0 + 86_400 * NS_PER_SEC),
            quote_deadline_ns: U64(T0 + 86_400 * NS_PER_SEC),
            credited: U128(0),
            spent: U128(0),
            state: crate::chain::RouteState::Funded,
            cont_id: U64(1),
            pending: false,
            pending_height: U64(0),
        },
    )
    .unwrap();
    let op_live = format!(r#"[{{"op":"release_stake","id":"{rid}"}}]"#);
    let chk = check_call(&c, sign(&op_live, 1));
    assert_eq!(chk.ops, vec![format!("release_stake {rid}")]);
    assert_eq!(signed_call(&mut c, sign(&op_live, 2)), "E_ROUTE_PENDING");

    // 2. Orphaned stake while an operation is in flight -> E_IN_FLIGHT.
    let orphan = "orphan:stake-2";
    let orphan_k = [crate::stake::K_STAKE, orphan.as_bytes()].concat();
    assert!(crate::stake::take(orphan, 512));
    assert!(env::storage_has_key(&orphan_k));
    crate::upgrade::mark_in_flight(10);
    let op_orphan = format!(r#"[{{"op":"release_stake","id":"{orphan}"}}]"#);
    assert_eq!(signed_call(&mut c, sign(&op_orphan, 3)), "E_IN_FLIGHT");
    env::storage_remove(crate::upgrade::K_IN_FLIGHT);

    // 3. Orphaned stake when upgrade not in flight -> frees storage; repeat -> E_BAD_OP.
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("relayer.near"))
        .signer_account_id(a("relayer.near"))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 5)
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    c.owner_signed(sign(&op_orphan, 4));
    assert!(!env::storage_has_key(&orphan_k));
    assert_eq!(signed_call(&mut c, sign(&op_orphan, 5)), "E_BAD_OP");

    // 4. VenueOverride still rejects non-AccountId strings when Field::Id becomes String.
    let bad_vo = r#"[{"op":"venue_override","id":"not a valid account!","state":"off","seq":"1"}]"#;
    let err_vo = panics(std::panic::AssertUnwindSafe(|| {
        check_call(&c, sign(bad_vo, 6));
    }));
    assert_eq!(err_vo, "E_PAYLOAD");
}
