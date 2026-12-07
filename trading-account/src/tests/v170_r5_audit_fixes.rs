//! Round 5 Pillow Auditors remediation regression tests (Contract v1.7.0).
//! Covers every Round 5 High, Medium, Low, and Info fix in unit tests alongside the
//! real-WASM sandbox proofs in `contracts/tests/tests/v170_r5_audit_fixes.rs` and `harness_staged.rs`.
use super::intents::{fmt_iso, intents_account, obj, sign, stable, test_sk};
use super::v170_config::{allocated, cfg_read, events, key, sync_ctx};
use super::v170_frozen::outcome;
use super::*;
use crate::chain::exec::{IntentsPull, RouteSt};
use crate::chain::rebase::{load_rate, load_rebased, save_rate, ChainRate};
use crate::chain::route::{
    check_route_class, flow, wnear_out, LegIn, RouteClassIn, RouteEdge, RouteLayer, RouteLeg, RouteMid,
    RouteOp, MAX_ROUTE_EDGES,
};
use crate::chain::store::{
    clear_state_for_close_page, load_route, new_cont, save_order_route, save_route, Route, RouteKind,
    RouteState,
};
use crate::chain::{ChainLeg, Env, RheaPathHop};
use crate::close::{CloseAsset, ClosePhase, CloseState};
use crate::platform::model::*;
use crate::platform::records::*;
use crate::platform::{self};
use crate::venues::{self, CurveTrade};
use near_sdk::serde_json::{self, json, Map, Value};

const RHEA: &str = "v2.ref-finance.near";
const DCL: &str = "dclv2.ref-labs.near";
const PLACH: &str = "dex.intear.near";
const AIDOLS: &str = "aidols.near";
const KELYTRA: &str = "exchange.kelytradevs.near";
const ADAPTER: &str = "adapter.near";
const MEME: &str = "meme.near";
const USDC: &str = "usdc.near";
const USDT: &str = "usdt.near";
const WRAP: &str = "wrap.near";

fn r5_account() -> TradingAccount {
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
            Dex { id: a(KELYTRA), kind: DexKind::Kelytra },
            Dex { id: a(ADAPTER), kind: DexKind::Adapter },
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
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(STORAGE_BYTES)
            .block_timestamp(T0 + 1)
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

fn owner_env(bal: u128, tgas: u64, now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(bal))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(tgas))
        .block_timestamp(now)
        .build());
}

fn cb_env(bal: u128, tgas: u64, now: u64, results: Vec<PromiseResult>) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(bal))
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(tgas))
            .block_timestamp(now)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results,
    );
}

fn device_env(bal: u128, tgas: u64, now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(bal))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(tgas))
        .block_timestamp(now)
        .build());
}

fn relayer_env(bal: u128, tgas: u64, now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .signer_account_pk(auto_pk())
        .account_balance(NearToken::from_yoctonear(bal))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(tgas))
        .block_timestamp(now)
        .build());
}

fn rhea_leg(dex: &str, pool_id: u64, out: &str) -> ChainLeg {
    ChainLeg::RheaSwap {
        dex: a(dex),
        hops: vec![RheaPathHop { pool_id, token_out: a(out) }],
        gas: U64(60 * TGAS),
    }
}

fn dcl_leg(dex: &str, pool: &str) -> ChainLeg {
    ChainLeg::DclSwap { dex: a(dex), pool_ids: vec![pool.into()], gas: U64(60 * TGAS) }
}

fn make_settle(cid: &str, order_id: Option<u64>, amount: u128, fee: u128) -> SettleArgs {
    let mut v = json!({
        "client_order_id": cid,
        "amount": amount.to_string(),
        "counted": "0",
        "fee": fee.to_string(),
        "day_start": D0.to_string(),
        "proof": "token",
        "fee_bps": 100,
        "route": true,
    });
    if let Some(id) = order_id {
        v["order_id"] = json!(id.to_string());
    }
    serde_json::from_value(v).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn place_route(
    c: &mut TradingAccount,
    tin: &str,
    tout: &str,
    amount: u128,
    min_out: u128,
    dexes: &[&str],
    rc: &RouteClassIn,
    now: u64,
) -> u64 {
    let body = json!({
        "token_in": tin,
        "token_out": tout,
        "amount_in": amount.to_string(),
        "min_out": min_out.to_string(),
        "trigger_meta": "{}",
        "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
        "dexes": dexes,
        "route": rc,
    });
    let mut cx = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .block_timestamp(now)
        .build();
    cx.input = body.to_string().into_bytes().into();
    testing_env!(cx);
    c.place_order(
        a(tin),
        a(tout),
        U128(amount),
        U128(min_out),
        "{}".into(),
        U64(T0 + 3_600 * NS_PER_SEC),
        dexes.iter().map(|s| a(s)).collect(),
    )
    .0
}

#[allow(clippy::too_many_arguments)]
fn make_base_route_st(
    order_id: u64,
    route: RouteOp,
    used: Vec<u128>,
    credited: Vec<u128>,
    delta: Vec<u128>,
    held: Vec<u128>,
    held_reason: Vec<Option<&str>>,
    used1: u128,
    out: u128,
) -> RouteSt {
    let m_len = delta.len();
    let l_len = used.len();
    RouteSt {
        settle: make_settle(&format!("order:{order_id}"), Some(order_id), used1.max(1), 0),
        route,
        rid: format!("order:{order_id}"),
        liquid: None,
        allowance: None,
        venues: None,
        skip: None,
        lock_in: None,
        base: U128(0),
        k: 0,
        before: vec![Some(U128(0)); m_len],
        credited: credited.into_iter().map(U128).collect(),
        dead: vec![false; m_len],
        sent: used.iter().copied().map(U128).collect(),
        used: used.into_iter().map(U128).collect(),
        lg: vec![60 * TGAS; l_len],
        used1: U128(used1),
        charged: U128(0),
        bcharged: U128(0),
        unused_w: U128(0),
        out: U128(out),
        u1: 0,
        wbefore: None,
        delta: delta.into_iter().map(U128).collect(),
        unreadable: vec![false; m_len],
        held: held.into_iter().map(U128).collect(),
        held_reason: held_reason.into_iter().map(|r| r.map(String::from)).collect(),
        phi_mid: vec![U128(1); m_len], // deliberately crushed to 1 to prove rebase ignores phi_mid!
        rates: vec![None; l_len],
        rebases: 0,
    }
}

fn make_close_state(phase: ClosePhase, state_stage: u8, venues_done: bool, wnear_done: bool) -> CloseState {
    CloseState {
        v: 1,
        beneficiary: Some(a("owner.near")),
        phase,
        assets: vec![],
        spec_assets: vec![],
        keys: vec![],
        spec_keys: vec![],
        settled_orders: true,
        venues_done,
        wnear_done,
        state_stage,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 0,
        resync_required: false,
    }
}

// =================================================================================================
// HIGH 1 — UNR-E-01: layer-0 rate floor required, skewed split rejected, layer-0 amount-weighted flow
// =================================================================================================
#[test]
fn unr_e_01_layer0_rate_required_skewed_split_rejected_and_flow_weighted() {
    let mut c = r5_account();
    let allow = c.dex_allowlist.clone();

    // 1. check_route_class rejects layer-0 edge with rate: None
    let bad_rc = RouteClassIn {
        mids: vec![vec![]],
        edges: vec![RouteEdge {
            layer: 0,
            from: 0,
            to: 0,
            venues: vec![a(RHEA), a(DCL)],
            rate: None,
        }],
    };
    assert_eq!(
        check_route_class(&bad_rc, &a(MEME), &a(WRAP), &[a(RHEA), a(DCL)], &allow, &a(WRAP), &me()),
        Err("E_BAD_ORDER")
    );

    // 2. Place Route order with valid layer-0 rate floor (1/2)
    let good_rc = RouteClassIn {
        mids: vec![vec![]],
        edges: vec![RouteEdge {
            layer: 0,
            from: 0,
            to: 0,
            venues: vec![a(RHEA), a(DCL)],
            rate: Some(ChainRate { out: U128(1), per: U128(2) }),
        }],
    };
    let oid = place_route(&mut c, MEME, WRAP, 1_000_000, 500_000, &[RHEA, DCL], &good_rc, T0 + 2);

    // 3. Relayer firing skewed split (999_999 -> min 1, 1 -> min 499_999) fails E_ORDER_MID
    let skewed = Op::Route(Box::new(RouteOp {
        token_in: a(MEME),
        amount: U128(1_000_000),
        token_out: a(WRAP),
        min_final: U128(500_000),
        layers: vec![RouteLayer {
            legs: vec![
                RouteLeg {
                    leg: rhea_leg(RHEA, 1, WRAP),
                    from: 0,
                    to: 0,
                    input: LegIn::Exact { amount: U128(999_999), min_out: U128(1) },
                },
                RouteLeg {
                    leg: rhea_leg(RHEA, 2, WRAP),
                    from: 0,
                    to: 0,
                    input: LegIn::Exact { amount: U128(1), min_out: U128(499_999) },
                },
            ],
            mids: vec![],
        }],
    }));
    relayer_env(10 * NEAR, 300, T0 + 3);
    assert_eq!(
        outcome(|| c.execute_order(U64(oid), vec![skewed], None, Some(U64(0)))),
        "E_ORDER_MID"
    );

    // 4. Layer-0 multi-leg flow into middle m1 uses max(amount_share, min0_share):
    //    Leg 0 carries 999_999 of 1_000_000 (fills 100%) with min0=1; Leg 1 carries 1 (reverts) with min0=499_999.
    //    Amount weighting yields phi_mid[0] ~= ONE (not 1/500_000)!
    let r2 = RouteOp {
        token_in: a(MEME),
        amount: U128(1_000_000),
        token_out: a(WRAP),
        min_final: U128(500_000),
        layers: vec![
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: rhea_leg(RHEA, 1, USDC),
                        from: 0,
                        to: 1,
                        input: LegIn::Exact { amount: U128(999_999), min_out: U128(1) },
                    },
                    RouteLeg {
                        leg: rhea_leg(RHEA, 2, USDC),
                        from: 0,
                        to: 1,
                        input: LegIn::Exact { amount: U128(1), min_out: U128(499_999) },
                    },
                ],
                mids: vec![RouteMid { token: a(USDC), min_mid: U128(500_000), max_mid: U128(1_000_000) }],
            },
            RouteLayer {
                legs: vec![RouteLeg {
                    leg: dcl_leg(DCL, "usdc.near|wrap.near|100"),
                    from: 1,
                    to: 0,
                    input: LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(1), per: U128(1) } },
                }],
                mids: vec![],
            },
        ],
    };
    let fl = flow(
        &r2,
        &[1, 499_999, 500_000],
        &[Some((999_999, 999_999)), Some((0, 1)), None],
        &[false],
    );
    assert!(
        fl.mids[0] >= crate::chain::route::ONE * 999_998 / 1_000_000,
        "layer-0 amount share must dominate decoy min0: got {}",
        fl.mids[0]
    );
}

// =================================================================================================
// HIGH 2 — UNR-E-02: platform_close_hold() + factory_in_flight() block withdraw & Q5 abort
// =================================================================================================
#[test]
fn unr_e_02_platform_close_hold_and_factory_in_flight_block_withdraw_and_abort() {
    let mut c = r5_account();
    // Simulate third-party syncer having paid for 3,000 B of platform config (sync_paid_bytes = 3000)
    let mut px = platform::load().px.unwrap();
    px.platform_paid = 20 * NEAR / 1_000; // 0.02 N
    px.sync_paid_bytes = 3_000; // 0.03 N
    env::storage_write(K_PX, &near_sdk::borsh::to_vec(&px).unwrap());

    // Normal active account (K_PC present): platform_close_hold() == 0!
    assert!(env::storage_has_key(K_PC));
    assert_eq!(c.owner_hold(), 0);

    // Phase 4 stage 2 wipes K_PC (leaving K_PX with sync_paid_bytes = 3000): owner_hold() jumps to protect freed storage!
    env::storage_remove(K_PC);
    let hold_after_wipe = c.owner_hold();
    let byte_cost = env::storage_byte_cost().as_yoctonear();
    assert!(
        hold_after_wipe >= 3_000 * byte_cost,
        "owner_hold must include sync_paid_bytes after K_PC wiped: got {hold_after_wipe}"
    );

    // Put TA into Phase 4 stage 3 with K_PX still present:
    let cz = make_close_state(ClosePhase::State, 3, true, true);
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz).unwrap());

    // owner_withdraw attempting to drain into platform_close_hold fails E_HELD_BALANCE
    owner_env(LOCKED + hold_after_wipe + NEAR / 1_000, 100, T0 + 10);
    assert_eq!(
        outcome(|| c.owner_withdraw(None, U128(hold_after_wipe), a("owner.near"))),
        "E_HELD_BALANCE"
    );

    // Q5 abort is blocked with E_CLOSING in BOTH close_account_entry and check_close_op!
    assert_eq!(
        outcome(|| c.owner_close_account(None, None, None, Some(true))),
        "E_CLOSING"
    );
    assert_eq!(
        outcome(|| c.check_close_op(None, None, None, Some(true))),
        "E_CLOSING"
    );

    // When Phase 5 on_account_closed is in flight (phase == Factory && state_stage == 4), K_PX is temporarily
    // removed but factory_in_flight() returns true -> platform_close_hold() == u128::MAX & abort still E_CLOSING!
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(200))
        .block_timestamp(T0 + 11)
        .build());
    env::storage_remove(K_PX);
    let mut cz_f = cz;
    cz_f.phase = ClosePhase::Factory;
    cz_f.state_stage = 4;
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz_f).unwrap());
    assert_eq!(c.owner_hold(), u128::MAX);
    assert_eq!(
        outcome(|| c.owner_withdraw(None, U128(1), a("owner.near"))),
        "E_HELD_BALANCE"
    );
    assert_eq!(
        outcome(|| c.owner_close_account(None, None, None, Some(true))),
        "E_CLOSING"
    );
}

// =================================================================================================
// HIGH 4 — UNR-E-36 (+ UNR-E-16, UNR-E-33): rebase_route uses st.used, preserves rates, same_dex & storage
// =================================================================================================
#[test]
fn unr_e_36_rebase_route_used_weights_rate_floors_same_dex_and_storage_skips() {
    let mut c = r5_account();

    // Case A: Multi-branch route (0->m1 filled, 0->m2 decoy failed with huge fired min0) + 2 consumer edges on m1
    //         m1->0 on RHEA and DCL with floor 5/1. Rebased order MUST keep min_out >= max(rem_out, 5*h) AND save `rr`!
    let rc_multi = RouteClassIn {
        mids: vec![
            vec![
                RouteMid { token: a(USDC), min_mid: U128(1_000), max_mid: U128(2_000) },
                RouteMid { token: a(USDT), min_mid: U128(1), max_mid: U128(1_000_000) },
            ],
            vec![],
        ],
        edges: vec![
            RouteEdge {
                layer: 0,
                from: 0,
                to: 1,
                venues: vec![a(PLACH)],
                rate: Some(ChainRate { out: U128(1), per: U128(1) }),
            },
            RouteEdge {
                layer: 0,
                from: 0,
                to: 2,
                venues: vec![a(PLACH)],
                rate: Some(ChainRate { out: U128(1), per: U128(1) }),
            },
            RouteEdge {
                layer: 1,
                from: 1,
                to: 0,
                venues: vec![a(RHEA)],
                rate: Some(ChainRate { out: U128(5), per: U128(1) }),
            },
            RouteEdge {
                layer: 1,
                from: 1,
                to: 0,
                venues: vec![a(DCL)],
                rate: Some(ChainRate { out: U128(6), per: U128(1) }),
            },
            RouteEdge {
                layer: 1,
                from: 2,
                to: 0,
                venues: vec![a(RHEA)],
                rate: Some(ChainRate { out: U128(1), per: U128(1) }),
            },
        ],
    };
    let oid = place_route(&mut c, MEME, WRAP, 1_000, 4_000, &[PLACH, RHEA, DCL], &rc_multi, T0 + 2);

    let r_op = RouteOp {
        token_in: a(MEME),
        amount: U128(1_000),
        token_out: a(WRAP),
        min_final: U128(4_000),
        layers: vec![
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: rhea_leg(PLACH, 1, USDC),
                        from: 0,
                        to: 1,
                        input: LegIn::Exact { amount: U128(999), min_out: U128(1_000) },
                    },
                    RouteLeg {
                        leg: rhea_leg(PLACH, 2, USDT),
                        from: 0,
                        to: 2,
                        input: LegIn::Exact { amount: U128(1), min_out: U128(1_000_000) },
                    },
                ],
                mids: vec![
                    RouteMid { token: a(USDC), min_mid: U128(1_000), max_mid: U128(2_000) },
                    RouteMid { token: a(USDT), min_mid: U128(1_000_000), max_mid: U128(1_000_000) },
                ],
            },
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: rhea_leg(RHEA, 3, WRAP),
                        from: 1,
                        to: 0,
                        input: LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(5), per: U128(1) } },
                    },
                    RouteLeg {
                        leg: rhea_leg(RHEA, 4, WRAP),
                        from: 2,
                        to: 0,
                        input: LegIn::Share {
                            bps: 10_000,
                            rate: ChainRate { out: U128(1_000_000), per: U128(1) },
                        },
                    },
                ],
                mids: vec![],
            },
        ],
    };
    // m1 filled 999 -> delta=1_000, held=1_000; m2 failed (used=0, held=0); out=0
    let st = make_base_route_st(
        oid,
        r_op,
        vec![999, 0, 0, 0],
        vec![1_000, 0],
        vec![1_000, 0],
        vec![1_000, 0],
        vec![Some("leg_failed"), None],
        999,
        0,
    );
    cb_env(10 * NEAR, 300, T0 + 5, vec![]);
    let kept_in_place = c.rebase_route(&st);
    assert!(!kept_in_place, "partial layer-0 fill (999 < 1000) must rebase into a new order slot");
    let reb_ev = events("order_rebased");
    assert_eq!(reb_ev.len(), 1, "expected 1 order_rebased event: {reb_ev:?}");
    let nid: u64 = reb_ev[0]["order_id"].as_str().unwrap().parse().unwrap();
    let new_o = crate::load_order(nid).unwrap();
    // min_edge_rate across (5/1, 6/1) is 5/1 -> 5 * 1000 = 5000 >= rem_out (~3996)! NOT 1!
    assert_eq!(new_o.min_out.0, 5_000, "rebased min_out must preserve min consumer rate floor");
    assert_eq!(load_rate(nid), Some(ChainRate { out: U128(5), per: U128(1) }));
    assert!(load_rebased(nid).is_some());

    // Case B: Non-plain 3-layer tail preserves rate on nl == 0 AND checks same_dex (UNR-E-33)
    let rc_3layer = RouteClassIn {
        mids: vec![
            vec![RouteMid { token: a(USDC), min_mid: U128(100), max_mid: U128(500) }],
            vec![RouteMid { token: a(USDT), min_mid: U128(200), max_mid: U128(1_000) }],
            vec![],
        ],
        edges: vec![
            RouteEdge {
                layer: 0,
                from: 0,
                to: 1,
                venues: vec![a(RHEA)],
                rate: Some(ChainRate { out: U128(1), per: U128(1) }),
            },
            RouteEdge {
                layer: 1,
                from: 1,
                to: 2,
                venues: vec![a(DCL)],
                rate: Some(ChainRate { out: U128(2), per: U128(1) }),
            },
            RouteEdge {
                layer: 2,
                from: 2,
                to: 0,
                venues: vec![a(PLACH)],
                rate: Some(ChainRate { out: U128(3), per: U128(1) }),
            },
        ],
    };
    let oid3 = place_route(&mut c, MEME, WRAP, 100, 500, &[RHEA, DCL, PLACH], &rc_3layer, T0 + 10);
    let r_op3 = RouteOp {
        token_in: a(MEME),
        amount: U128(100),
        token_out: a(WRAP),
        min_final: U128(500),
        layers: vec![
            RouteLayer {
                legs: vec![RouteLeg {
                    leg: rhea_leg(RHEA, 1, USDC),
                    from: 0,
                    to: 1,
                    input: LegIn::Exact { amount: U128(100), min_out: U128(100) },
                }],
                mids: vec![RouteMid { token: a(USDC), min_mid: U128(100), max_mid: U128(500) }],
            },
            RouteLayer {
                legs: vec![RouteLeg {
                    leg: dcl_leg(DCL, "usdc.near|usdt.near|100"),
                    from: 1,
                    to: 2,
                    input: LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(2), per: U128(1) } },
                }],
                mids: vec![RouteMid { token: a(USDT), min_mid: U128(200), max_mid: U128(1_000) }],
            },
            RouteLayer {
                legs: vec![RouteLeg {
                    leg: rhea_leg(PLACH, 2, WRAP),
                    from: 2,
                    to: 0,
                    input: LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(3), per: U128(1) } },
                }],
                mids: vec![],
            },
        ],
    };
    let st3 = make_base_route_st(
        oid3,
        r_op3.clone(),
        vec![100, 0, 0],
        vec![100, 0],
        vec![100, 0],
        vec![100, 0],
        vec![Some("leg_failed"), None],
        100,
        0,
    );
    cb_env(10 * NEAR, 300, T0 + 12, vec![]);
    assert!(c.rebase_route(&st3), "full layer-0 fill rebases in place");
    let reb_ord3 = crate::load_order(oid3).unwrap();
    // Composite stored path rate: 100 * (2/1) * (3/1) = 600 > rem_out(500)!
    assert_eq!(reb_ord3.min_out.0, 600);
    let ro3 = crate::chain::load_order_route(oid3).unwrap().to_view(&reb_ord3.dexes);
    // nl == 0 MUST preserve stored rate (2/1) so rebased Route order stays valid & fireable!
    assert_eq!(ro3.edges[0].layer, 0);
    assert_eq!(ro3.edges[0].rate, Some(ChainRate { out: U128(2), per: U128(1) }));

    // Case C (UNR-E-33): converging 3-layer diamond whose surviving tail collapses to same_dex skips cleanly
    let rc_dia = RouteClassIn {
        mids: vec![
            vec![
                RouteMid { token: a(USDC), min_mid: U128(100), max_mid: U128(500) },
                RouteMid { token: a("dai.near"), min_mid: U128(100), max_mid: U128(500) },
            ],
            vec![RouteMid { token: a(USDT), min_mid: U128(200), max_mid: U128(1_000) }],
            vec![],
        ],
        edges: vec![
            RouteEdge {
                layer: 0,
                from: 0,
                to: 1,
                venues: vec![a(RHEA)],
                rate: Some(ChainRate { out: U128(1), per: U128(1) }),
            },
            RouteEdge {
                layer: 0,
                from: 0,
                to: 2,
                venues: vec![a(RHEA)],
                rate: Some(ChainRate { out: U128(1), per: U128(1) }),
            },
            RouteEdge {
                layer: 1,
                from: 1,
                to: 3,
                venues: vec![a(DCL)],
                rate: Some(ChainRate { out: U128(2), per: U128(1) }),
            },
            RouteEdge {
                layer: 1,
                from: 2,
                to: 3,
                venues: vec![a(PLACH)],
                rate: Some(ChainRate { out: U128(2), per: U128(1) }),
            },
            RouteEdge {
                layer: 2,
                from: 3,
                to: 0,
                venues: vec![a(DCL)],
                rate: Some(ChainRate { out: U128(3), per: U128(1) }),
            },
        ],
    };
    let oid_dia = place_route(&mut c, MEME, WRAP, 200, 500, &[RHEA, DCL, PLACH], &rc_dia, T0 + 15);
    let r_dia = RouteOp {
        token_in: a(MEME),
        amount: U128(200),
        token_out: a(WRAP),
        min_final: U128(500),
        layers: vec![
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: rhea_leg(RHEA, 1, USDC),
                        from: 0,
                        to: 1,
                        input: LegIn::Exact { amount: U128(100), min_out: U128(100) },
                    },
                    RouteLeg {
                        leg: rhea_leg(RHEA, 2, "dai.near"),
                        from: 0,
                        to: 2,
                        input: LegIn::Exact { amount: U128(100), min_out: U128(100) },
                    },
                ],
                mids: vec![
                    RouteMid { token: a(USDC), min_mid: U128(100), max_mid: U128(500) },
                    RouteMid { token: a("dai.near"), min_mid: U128(100), max_mid: U128(500) },
                ],
            },
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: dcl_leg(DCL, "usdc.near|usdt.near|100"),
                        from: 1,
                        to: 3,
                        input: LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(2), per: U128(1) } },
                    },
                    RouteLeg {
                        leg: rhea_leg(PLACH, 3, USDT),
                        from: 2,
                        to: 3,
                        input: LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(2), per: U128(1) } },
                    },
                ],
                mids: vec![RouteMid { token: a(USDT), min_mid: U128(200), max_mid: U128(1_000) }],
            },
            RouteLayer {
                legs: vec![RouteLeg {
                    leg: dcl_leg(DCL, "usdt.near|wrap.near|100"),
                    from: 3,
                    to: 0,
                    input: LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(3), per: U128(1) } },
                }],
                mids: vec![],
            },
        ],
    };
    let st_dia = make_base_route_st(
        oid_dia,
        r_dia,
        vec![100, 0, 0, 0, 0],
        vec![100, 0, 0],
        vec![100, 0, 0],
        vec![100, 0, 0],
        vec![Some("leg_failed"), None, None],
        100,
        0,
    );
    cb_env(10 * NEAR, 300, T0 + 16, vec![]);
    assert!(!c.rebase_route(&st_dia));
    let skipped = events("order_rebase_skipped");
    assert!(
        skipped.iter().any(|e| e["reason"] == "same_dex"),
        "expected same_dex skip, got {skipped:?}"
    );

    // Case D (UNR-E-16): insufficient free_liquid() skips with reason "storage" instead of LackBalanceForState
    let st_low = make_base_route_st(
        oid,
        r_op3,
        vec![50, 0, 0],
        vec![50, 0],
        vec![50, 0],
        vec![50, 0],
        vec![Some("leg_failed"), None],
        50,
        0,
    );
    cb_env(LOCKED + 100, 300, T0 + 17, vec![]); // free_liquid == 100 yocto << need_near
    assert!(!c.rebase_route(&st_low));
    let skipped2 = events("order_rebase_skipped");
    assert!(
        skipped2.iter().any(|e| e["reason"] == "storage"),
        "expected storage skip, got {skipped2:?}"
    );
}

// =================================================================================================
// MEDIUM 1 — UNR-E-04: close resume gas floor + persisting pulled assets & dynamic callback gas
// =================================================================================================
#[test]
fn unr_e_04_close_resume_gas_floor_and_persist_pulled_assets() {
    let mut c = r5_account();
    // Put account in ClosePhase::Assets
    let cz = make_close_state(ClosePhase::Assets, 0, false, true);
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz).unwrap());

    // Resume call with < GAS_MIN_ENTRY (40 TGas) panics E_GAS
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(25))
        .block_timestamp(T0 + 10)
        .build());
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_GAS");

    // Q5 abort at low gas (25 TGas) STILL SUCCEEDS!
    c.owner_close_account(None, None, None, Some(true));
    assert!(!crate::close::is_closing());

    // on_close_venues_read persists discovered DCL pulled_fts into cz.assets BEFORE moving
    // AND rejects with E_GAS if gas is too low to cover move + dynamic callback!
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz).unwrap());
    let dcl_map = json!({ MEME: "5000" }).to_string().into_bytes();
    cb_env(10 * NEAR, 40, T0 + 11, vec![PromiseResult::Successful(dcl_map.clone())]);
    assert_eq!(
        outcome(|| c.on_close_venues_read(vec![a(DCL)], vec![], 0, 0, 0)),
        "E_GAS",
        "under-gassed on_close_venues_read must fail atomically before moving"
    );

    // With sufficient gas (250 TGas), on_close_venues_read persists MEME into cz.assets right away!
    cb_env(10 * NEAR, 250, T0 + 12, vec![PromiseResult::Successful(dcl_map)]);
    c.on_close_venues_read(vec![a(DCL)], vec![], 0, 0, 0);
    let cz_after = crate::close::load_close().unwrap();
    assert!(
        cz_after.assets.iter().any(|x| matches!(x, CloseAsset::Ft(t) if t.as_str() == MEME)),
        "pulled DCL FT must be persisted to cz.assets before move completes: {:?}",
        cz_after.assets
    );
}

// =================================================================================================
// MEDIUM 2 — UNR-E-05: Aidols wNEAR sell sets pays_wnear in CurveSell, Chain, and Route
// =================================================================================================
#[test]
fn unr_e_05_aidols_wnear_sell_sets_pays_wnear_across_curve_chain_route() {
    let c = r5_account();
    let allow = c.dex_allowlist.clone();
    let wrap = a(WRAP);
    let fees = a("fees.near");
    let vctx = venues::Ctx {
        me: &me(),
        wrap: &wrap,
        fee_bps: 100,
        now_ns: T0,
        order_min_out: None,
        table: &allow,
    };
    let trade = CurveTrade {
        venue: a(AIDOLS),
        market: Some(format!("tok.{AIDOLS}")),
        quote: None,
        amount: U128(1_000_000),
        min_out: U128(NEAR),
        max_out: None,
        gas: U64(120 * TGAS),
        setup: false,
    };
    let plan = venues::plan(&allow, false, &trade, &vctx).unwrap();
    assert!(plan.pays_wnear, "AidolsPad::Near sell must set Plan.pays_wnear = true");

    // Chain LegInfo propagates pays_wnear
    let env = Env { me: &me(), wrap: &wrap, allow: &allow, referrer: &fees, fee_bps: 100, now_ns: T0 };
    let leg = ChainLeg::CurveSell(CurveTrade { amount: U128(0), min_out: U128(NEAR), ..trade.clone() });
    let li = crate::chain::leg_info(&env, &leg, true).unwrap();
    assert!(li.pays_wnear, "LegInfo.pays_wnear must be true for AidolsPad::Near CurveSell");

    // Op::Route route::wnear_out returns true for AidolsPad::Near CurveSell
    let rleg = RouteLeg {
        leg: ChainLeg::CurveSell(trade),
        from: 0,
        to: 0,
        input: LegIn::Exact { amount: U128(1_000_000), min_out: U128(NEAR) },
    };
    assert!(wnear_out(&env, &rleg), "route::wnear_out must return true for AidolsPad::Near CurveSell");
}

// =================================================================================================
// MEDIUM 3 — UNR-E-06: K_KEY_HOLD blocks same-block withdraw/device drain & releases on callback
// =================================================================================================
#[test]
fn unr_e_06_key_hold_blocks_same_block_toctou_and_releases_on_callback() {
    let mut c = r5_account();
    // Activate escrow_total() = 2 NEAR
    crate::chain::escrow_add(2 * NEAR);
    let bal = LOCKED + 2 * NEAR + RESERVE + NEAR / 10; // 0.1 N headroom above escrow + RESERVE

    let add_pk: PublicKey = "ed25519:5cK9xV3mH7Q4L2nW8P1rT6yZ9A3B5C7D8E9F1G2H3J4K".parse().unwrap();
    owner_env(bal, 100, T0 + 2);
    c.owner_add_key(add_pk.clone(), KeyKind::FunctionCall);
    assert!(crate::pending_key_hold() > 0, "owner_add_key must push K_KEY_HOLD");
    let hold_amt = crate::pending_key_hold();

    // Same-block owner_withdraw trying to take full 0.1 N headroom fails E_HELD_BALANCE!
    owner_env(bal, 100, T0 + 2);
    assert_eq!(
        outcome(|| c.owner_withdraw(None, U128(NEAR / 10), a("owner.near"))),
        "E_HELD_BALANCE"
    );

    // Same-block free_liquid() also subtracts pending_key_hold()
    assert!(
        crate::free_liquid() <= NEAR / 10 + RESERVE - hold_amt + 1,
        "free_liquid must subtract pending_key_hold"
    );

    // Callback on_key_added releases the exact tag and removes K_KEY_HOLD
    cb_env(bal, 100, T0 + 3, vec![PromiseResult::Successful(vec![])]);
    c.on_key_added(add_pk);
    assert_eq!(crate::pending_key_hold(), 0, "on_key_added must release K_KEY_HOLD");
    assert!(!env::storage_has_key(b"kh"), "empty K_KEY_HOLD must be deleted from storage");

    // owner_set_automation_key (rotate) also checks owner_hold() and pushes/releases K_KEY_HOLD
    let new_rel: PublicKey = "ed25519:7f9cUVWzj4DE8Xn32n1aF4gE9w8Z2g3K4h5J6m7N8p9Q".parse().unwrap();
    owner_env(bal, 100, T0 + 4);
    c.owner_set_automation_key(new_rel.clone(), U128(NEAR / 2), None, None);
    assert!(crate::pending_key_hold() > 0, "rotate must push K_KEY_HOLD");
    cb_env(bal, 100, T0 + 5, vec![PromiseResult::Successful(vec![])]);
    c.on_automation_set(new_rel, None, Some(true), Some("now".into()), None);
    assert_eq!(crate::pending_key_hold(), 0, "on_automation_set must release K_KEY_HOLD");
}

// =================================================================================================
// MEDIUM 4 — UNR-E-07: on_route_layer, continuations, and Kelytra enforce out_busy / token_busy
// =================================================================================================
#[test]
fn unr_e_07_continuation_and_kelytra_enforce_out_busy_and_charge_buy_fee() {
    let mut c = r5_account();
    let rid = "r-cont-busy";
    let cont_id = new_cont(rid);
    let r = Route {
        kind: RouteKind::IntentsBuy,
        q: a(USDC),
        origin: a(WRAP),
        deposit_address: "aa".repeat(32),
        funded: U128(NEAR),
        quote_amount: U128(NEAR),
        q_min: U128(1_000),
        q_quoted: U128(1_000),
        slippage_bps: 100,
        fee_escrow: U128(NEAR / 100),
        cont: Some(crate::chain::ContTerms {
            token_out: a(MEME),
            min_final: U128(500),
            dexes: vec![a(RHEA)],
        }),
        cont_deadline_ns: U64(T0 + 3_600 * NS_PER_SEC),
        quote_deadline_ns: U64(T0 + 3_600 * NS_PER_SEC),
        credited: U128(0),
        spent: U128(0),
        state: RouteState::Funded,
        cont_id: U64(cont_id),
        pending: true,
        pending_height: U64(0),
    };
    save_route(rid, &r).unwrap();
    crate::chain::escrow_add(NEAR / 100);
    crate::chain::lock(USDC, rid);
    // Lock the continuation's OUTPUT token MEME by another route AND seed K_CONT_DCL marker!
    crate::chain::lock(MEME, "other-order");
    env::storage_write(&[b"cdcl".as_slice(), rid.as_bytes()].concat(), &[1]);

    // 1. on_cont_pulled MUST consume K_CONT_DCL, unlock Q, and hold as "out_busy" without swapping!
    let rhea_msg = json!({
        "actions": [{"pool_id": 1, "token_in": USDC, "token_out": MEME, "min_amount_out": "500"}]
    })
    .to_string();
    let chain_swap = ChainLeg::FtTransferCall {
        token: a(USDC),
        receiver_id: a(RHEA),
        amount: U128(1_000),
        msg: rhea_msg,
        gas: U64(60 * TGAS),
    };
    cb_env(10 * NEAR, 250, T0 + 5, vec![PromiseResult::Successful(b"\"1000\"".to_vec())]);
    c.on_cont_pulled(
        rid.into(),
        IntentsPull { token: a(USDC), amount: U128(1_000) },
        Some(chain_swap),
        None,
        None,
        None,
        None,
    );
    assert!(
        !env::storage_has_key(&[b"cdcl".as_slice(), rid.as_bytes()].concat()),
        "K_CONT_DCL must be consumed before early out_busy return (no storage leak)"
    );
    assert!(!crate::chain::busy(USDC), "Q must be unlocked when held on out_busy");
    assert_eq!(load_route(rid).unwrap().state, RouteState::Held);
    assert!(
        events("route_held").iter().any(|e| e["reason"] == "out_busy"),
        "expected route_held reason=out_busy, got {:?}",
        events("route_held")
    );

    // 2. Kelytra on_kelytra_registered aborts cleanly when buy output token t7.exchange.kelytradevs.near is locked
    let kel_tok = format!("t7.{KELYTRA}");
    crate::chain::lock(&kel_tok, "other-route");
    let k_args = crate::venues::kelytra::KelArgs {
        buy: true,
        launch: U64(7),
        min_out: U128(100),
        dex: 4,
        ex: None,
    };
    let s_kel = make_settle("kel-1", None, NEAR, NEAR / 100);
    cb_env(10 * NEAR, 200, T0 + 6, vec![PromiseResult::Successful(vec![])]);
    c.on_kelytra_registered(s_kel.clone(), k_args.clone());
    assert!(
        get_created_receipts().is_empty(),
        "on_kelytra_registered must not deposit when buy output token is busy"
    );

    // 3. Kelytra on_kelytra_swapped holds "token_busy" AND charges pro-rata buy fee (never 0!)
    let swap_out = json!({"amount_in": NEAR.to_string(), "amount_out": "500"}).to_string().into_bytes();
    cb_env(10 * NEAR, 200, T0 + 7, vec![PromiseResult::Successful(swap_out)]);
    c.on_kelytra_swapped(s_kel, k_args, U128(NEAR));
    assert!(
        events("kelytra_held").iter().any(|e| e["reason"] == "token_busy"),
        "expected kelytra_held token_busy: {:?}",
        events("kelytra_held")
    );
    assert!(
        events("settled").iter().any(|e| e["fee"] == (NEAR / 100).to_string()),
        "Kelytra buy held on token_busy must still charge buy fee: {:?}",
        events("settled")
    );
}

// =================================================================================================
// MEDIUM 5 — UNR-E-08: owner_set_oneclick_config / owner_clear_oneclick_config blocked while in_flight
// =================================================================================================
#[test]
fn unr_e_08_oneclick_verifier_change_blocked_while_in_flight() {
    let mut c = r5_account();
    let mark = crate::upgrade::mark_in_flight(100);
    ctx("owner.near", 1, 10 * NEAR, T0 + 2);
    assert_eq!(
        outcome(|| c.owner_set_oneclick_config(vec![key(9)], 100, Some(a("evil.near")), None)),
        "E_Q_BUSY"
    );
    // Seed a custom verifier first (when idle), then verify owner_clear_oneclick_config fails E_Q_BUSY while in flight
    crate::upgrade::clear_in_flight(Some(U64(mark)));
    ctx("owner.near", 1, 10 * NEAR, T0 + 3);
    c.owner_set_oneclick_config(vec![key(9)], 100, Some(a("custom.near")), None);
    let mark2 = crate::upgrade::mark_in_flight(100);
    ctx("owner.near", 1, 10 * NEAR, T0 + 4);
    assert_eq!(outcome(|| c.owner_clear_oneclick_config()), "E_Q_BUSY");
    crate::upgrade::clear_in_flight(Some(U64(mark2)));
    ctx("owner.near", 1, 10 * NEAR, T0 + 5);
    c.owner_clear_oneclick_config();
}

// =================================================================================================
// MEDIUM 6 — UNR-E-09: gas-key lanes restored on Q5 abort; failed non-gas DeleteKey doesn't loop
// =================================================================================================
#[test]
fn unr_e_09_gas_lanes_restored_on_abort_and_non_gas_failed_delete_terminates() {
    let mut c = r5_account();
    let gas_pk: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();
    let plain_pk: PublicKey = "ed25519:7f9cUVWzj4DE8Xn32n1aF4gE9w8Z2g3K4h5J6m7N8p9Q".parse().unwrap();

    // Case A: Undeletable (>1 N) gas key recorded with 4 lanes -> Phase 4 wipes K_GAS_KEYS -> Q5 abort restores it!
    crate::save_relayer_keys(std::slice::from_ref(&gas_pk));
    crate::automation::ag_set(&gas_pk, Some(4));
    let cz = make_close_state(ClosePhase::Settle, 0, false, false);
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz).unwrap());
    cb_env(10 * NEAR, 200, T0 + 5, vec![PromiseResult::Failed]);
    c.on_close_keys(vec![gas_pk.clone()], vec![]);
    let cz1 = crate::close::load_close().unwrap();
    assert!(cz1.undeletable);
    assert_eq!(cz1.undeletable_gas_lanes, vec![(gas_pk.clone(), 4)]);

    // Simulate Phase 4 wiping K_GAS_KEYS + K_RELAYER_KEYS (and K_PX already settled so abort is allowed)
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(200))
        .block_timestamp(T0 + 6)
        .build());
    env::storage_remove(b"ag");
    env::storage_remove(b"ar");
    env::storage_remove(K_PX);
    assert_eq!(crate::automation::gas_lanes(&gas_pk), None);

    // Q5 abort restores K_GAS_KEYS with 4 lanes!
    c.owner_close_account(None, None, None, Some(true));
    assert_eq!(
        crate::automation::gas_lanes(&gas_pk),
        Some(4),
        "Q5 abort must restore undeletable gas key lanes into K_GAS_KEYS"
    );

    // Case B: Non-gas orphan key in `ar` fails DeleteKey -> recorded in undeletable_relayers (no loop!)
    //         WITHOUT setting cz.undeletable = true (so full DeleteAccount is NOT blocked!)
    crate::save_relayer_keys(std::slice::from_ref(&plain_pk));
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz).unwrap());
    cb_env(10 * NEAR, 200, T0 + 7, vec![PromiseResult::Failed]);
    c.on_close_keys(vec![plain_pk.clone()], vec![]);
    let cz2 = crate::close::load_close().unwrap();
    assert!(
        cz2.undeletable_relayers.contains(&plain_pk),
        "failed non-gas key retained in ar must be tracked so Settle terminates"
    );
    assert!(
        !cz2.undeletable,
        "failed non-gas key must NOT force shell mode / block DeleteAccount"
    );
    assert_eq!(cz2.phase, ClosePhase::Assets, "Phase 2 must advance cleanly to Assets");
}

// =================================================================================================
// MEDIUM 7 — UNR-E-11 (+ UNR-E-28): clear_state_for_close_page + DCL paging + mid-lock cleanup
// =================================================================================================
#[test]
fn unr_e_11_and_28_paged_clear_state_for_close_and_dcl_close_paging() {
    let mut c = r5_account();

    // Seed 130 historical continuation records (> 100 per page cap) + a RouteClass order with stale middle lock
    for i in 0..130 {
        let rid = format!("hist-{i}");
        let _ = new_cont(&rid);
    }
    let rc = crate::chain::route::RouteClass::from_checked(
        &RouteClassIn {
            mids: vec![vec![RouteMid { token: a(USDC), min_mid: U128(1), max_mid: U128(10) }], vec![]],
            edges: vec![
                RouteEdge {
                    layer: 0,
                    from: 0,
                    to: 1,
                    venues: vec![a(RHEA)],
                    rate: Some(ChainRate { out: U128(1), per: U128(1) }),
                },
                RouteEdge {
                    layer: 1,
                    from: 1,
                    to: 0,
                    venues: vec![a(DCL)],
                    rate: Some(ChainRate { out: U128(1), per: U128(1) }),
                },
            ],
        },
        &[a(RHEA), a(DCL)],
    );
    save_order_route(99, &rc);
    crate::chain::lock(USDC, "stale-route");
    assert!(crate::chain::busy(USDC));

    // Page 1: cleans 100 cids AND clears stale mid-token lock (UNR-E-28) before deleting ro<99>
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(300))
        .block_timestamp(T0 + 5)
        .build());
    let mut cursor = 0u64;
    let done1 = clear_state_for_close_page(&[], &mut cursor, 70 * TGAS);
    assert!(!done1, "130 records must paginate at 100 per call");
    assert_eq!(cursor, 100);
    assert!(!crate::chain::busy(USDC), "UNR-E-28: middle-token lock must be cleared before ro<id> deleted");

    // Page 2: finishes remaining 30 records and clears K_CONT_NEXT
    let done2 = clear_state_for_close_page(&[], &mut cursor, 70 * TGAS);
    assert!(done2);
    assert!(!env::storage_has_key(b"rn"));

    // DCL close paging: 4 non-zero DCL tokens capped at CLOSE_DCL_PAGE = 2 (schedules 2 moves, not 4!)
    let cz = make_close_state(ClosePhase::Assets, 0, false, true);
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz).unwrap());
    let four_toks = json!({
        "t1.near": "100",
        "t2.near": "200",
        "t3.near": "300",
        "t4.near": "400"
    })
    .to_string()
    .into_bytes();
    cb_env(10 * NEAR, 280, T0 + 10, vec![PromiseResult::Successful(four_toks)]);
    c.on_close_venues_read(vec![a(DCL)], vec![], 0, 0, 0);
    let dcl_calls = get_created_receipts().iter().filter(|r| r.receiver_id == a(DCL)).count();
    assert!(dcl_calls <= 2, "DCL close must page <= 2 withdrawals per call, scheduled {dcl_calls}");
}

// =================================================================================================
// MEDIUM 8 — UNR-E-12: run_close_factory re-entry E_CLOSING + Q7 live abort blocked
// =================================================================================================
#[test]
fn unr_e_12_factory_reentry_and_q7_abort_blocked() {
    let mut c = r5_account();
    env::storage_remove(K_PX); // isolate Q7 / factory_in_flight from K_PX

    // 1. factory_in_flight (phase == Factory && state_stage == 4) blocks re-entry with E_CLOSING
    let cz_in_flight = make_close_state(ClosePhase::Factory, 4, true, true);
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz_in_flight).unwrap());
    ctx("owner.near", 1, 10 * NEAR, T0 + 10);
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_CLOSING");

    // 2. Live Q7 withdraw_pending_until_ns >= now blocks Q5 abort; once expired, abort succeeds!
    let mut cz_q7 = cz_in_flight;
    cz_q7.phase = ClosePhase::Leave;
    cz_q7.state_stage = 0;
    cz_q7.withdraw_pending_until_ns = T0 + 1_000;
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz_q7).unwrap());
    ctx("owner.near", 1, 10 * NEAR, T0 + 500);
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, Some(true))), "E_CLOSING");
    assert_eq!(outcome(|| c.check_close_op(None, None, None, Some(true))), "E_CLOSING");

    ctx("owner.near", 1, 10 * NEAR, T0 + 2_000);
    c.owner_close_account(None, None, None, Some(true));
    assert!(!crate::close::is_closing());
}

// =================================================================================================
// MEDIUM 9 — UNR-E-13: Adapter any_pair tax gate enforced for TaxKind::Nearly and TaxKind::Nucleus
// =================================================================================================
#[test]
fn unr_e_13_adapter_any_pair_tax_gate_enforced() {
    use crate::venues::tax::{passes, Gate, TaxKind};
    let nearly_view = json!({
        "tax": {"buy_bps": 1000, "sell_bps": 500, "pairs": [RHEA], "admin": "a.near", "exempt": []},
        "pending": "0"
    })
    .to_string()
    .into_bytes();
    let nucleus_view = json!([700, RHEA]).to_string().into_bytes();

    // Without any_pair (non-Adapter): adapter.near is not in pairs -> 0 bps
    let g_off = Gate {
        token: a("tok.nearlytrade.near"),
        dex: ADAPTER.into(),
        kind: TaxKind::Nearly,
        floor: U128(1_000),
        min_out: U128(1_000),
        native_out: U128(0),
        view_gas_tgas: 5,
        any_pair: false,
    };
    assert_eq!(passes(&g_off, Some(&nearly_view)), Ok(0));

    // With any_pair = true (Adapter): 1000 bps Nearly buy tax applies -> un-grossed min_out=1000 REJECTED!
    let g_nearly = Gate { any_pair: true, ..g_off };
    assert_eq!(passes(&g_nearly, Some(&nearly_view)), Err(Some(1_000)));
    // Grossed up min_out (ceil(1000 * 10000 / 9000) = 1112) passes!
    let g_nearly_ok = Gate { min_out: U128(1_112), ..g_nearly };
    assert_eq!(passes(&g_nearly_ok, Some(&nearly_view)), Ok(1_000));

    // Nucleus with any_pair = true: 700 bps applies for non-empty pair -> min_out=1000 REJECTED!
    let g_nuc = Gate {
        token: a("tok.nucleusbroker.near"),
        dex: ADAPTER.into(),
        kind: TaxKind::Nucleus,
        floor: U128(1_000),
        min_out: U128(1_000),
        native_out: U128(0),
        view_gas_tgas: 5,
        any_pair: true,
    };
    assert_eq!(passes(&g_nuc, Some(&nucleus_view)), Err(Some(700)));
    let g_nuc_ok = Gate { min_out: U128(1_076), ..g_nuc };
    assert_eq!(passes(&g_nuc_ok, Some(&nucleus_view)), Ok(700));
}

// =================================================================================================
// MEDIUM 10 & 11 — UNR-E-14 & UNR-E-15: intents_convert charges min_amount_out + usd_in_micros &
//                  both intents_convert / withdraw_from_intents protect owner_hold + escrow RESERVE
// =================================================================================================
fn make_signed_convert(
    sk: &ed25519_dalek::SigningKey,
    addr: &str,
    now: u64,
    min_out_near: u128,
    usd_str: &str,
) -> (String, String) {
    let mut m: Map<String, Value> = obj(
        &super::intents::vectors()
            .into_iter()
            .find(|v| v.name == "convert-live-base-usdc")
            .unwrap()
            .signed_quote,
    );
    m["originAsset"] = json!("nep141:base-0x8335.omft.near");
    m["destinationAsset"] = json!("nep141:wrap.near");
    m["recipient"] = json!(me().to_string());
    m["recipientType"] = json!("DESTINATION_CHAIN");
    m["refundTo"] = json!(me().to_string());
    m["refundType"] = json!("INTENTS");
    m["amount"] = json!("1000000");
    m["amountIn"] = json!("1000000");
    m["amountInUsd"] = json!(usd_str);
    m["amountOutUsd"] = json!(usd_str);
    m["minAmountOut"] = json!(min_out_near.to_string());
    m["amountOut"] = json!(min_out_near.to_string());
    m["depositAddress"] = json!(addr);
    m["timestamp"] = json!(fmt_iso(now));
    m["deadline"] = json!(fmt_iso(now + 72 * 3_600 * NS_PER_SEC));
    let s = stable(&Value::Object(m));
    let sig = sign(sk, &s);
    (s, sig)
}

#[test]
fn unr_e_14_and_15_intents_convert_caps_and_escrow_owner_hold_guards() {
    let sk = test_sk();
    let mut c = intents_account();
    let now = T0 + 3_600 * NS_PER_SEC;
    ctx("owner.near", 1, 10 * NEAR, now);
    // Set withdraw_cap = 2 NEAR, withdraw_cap_usd = $100 (100_000_000 micros)
    c.owner_set_withdraw_cap(Some(U128(2 * NEAR)), Some(U128(100_000_000)));

    // UNR-E-14 (a): Valid convert charges min_amount_out (1 NEAR) + gas AND usd_in_micros ($60)
    let q1 = make_signed_convert(&sk, &"11".repeat(32), now, NEAR, "60.00");
    device_env(10 * NEAR, 60, now);
    c.execute(
        vec![Op::IntentsConvert {
            token_id: "nep141:base-0x8335.omft.near".into(),
            amount: U128(1_000_000),
            signed_quote: q1.0,
            signature: q1.1,
        }],
        "conv-1".into(),
        U64(now + 60 * NS_PER_SEC),
        U128(0),
    );
    let day = crate::intents::withdraw_day();
    assert!(day.spent_yocto > NEAR, "spent_yocto must include min_amount_out + gas");
    assert_eq!(day.spent_usd, 60_000_000, "spent_usd must include usd_in_micros");

    // UNR-E-14 (b): Next convert $50 exceeds $100 USD cap -> E_WITHDRAW_CAP (even though min_out fits 2 NEAR!)
    let q2 = make_signed_convert(&sk, &"22".repeat(32), now, NEAR / 10, "50.00");
    device_env(10 * NEAR, 60, now);
    assert_eq!(
        outcome(|| c.execute(
            vec![Op::IntentsConvert {
                token_id: "nep141:base-0x8335.omft.near".into(),
                amount: U128(1_000_000),
                signed_quote: q2.0,
                signature: q2.1,
            }],
            "conv-2".into(),
            U64(now + 60 * NS_PER_SEC),
            U128(0),
        )),
        "E_WITHDRAW_CAP"
    );

    // UNR-E-14 (c): Convert with min_amount_out = 1.5 NEAR exceeds remaining yocto cap -> E_WITHDRAW_CAP
    let q3 = make_signed_convert(&sk, &"33".repeat(32), now, 3 * NEAR / 2, "10.00");
    device_env(10 * NEAR, 60, now);
    assert_eq!(
        outcome(|| c.execute(
            vec![Op::IntentsConvert {
                token_id: "nep141:base-0x8335.omft.near".into(),
                amount: U128(1_000_000),
                signed_quote: q3.0,
                signature: q3.1,
            }],
            "conv-3".into(),
            U64(now + 60 * NS_PER_SEC),
            U128(0),
        )),
        "E_WITHDRAW_CAP"
    );

    // UNR-E-15: With active escrow_total() = 1 NEAR and liquid == escrow + RESERVE:
    //           BOTH Op::IntentsConvert AND withdraw_from_intents panic E_RESERVE!
    crate::chain::escrow_add(NEAR);
    let q4 = make_signed_convert(&sk, &"44".repeat(32), now, NEAR / 10, "5.00");
    device_env(LOCKED + NEAR + RESERVE, 60, now);
    assert_eq!(
        outcome(|| c.execute(
            vec![Op::IntentsConvert {
                token_id: "nep141:base-0x8335.omft.near".into(),
                amount: U128(1_000_000),
                signed_quote: q4.0,
                signature: q4.1,
            }],
            "conv-4".into(),
            U64(now + 60 * NS_PER_SEC),
            U128(0),
        )),
        "E_RESERVE"
    );
    device_env(LOCKED + NEAR + RESERVE, 80, now);
    assert_eq!(
        outcome(|| c.withdraw_from_intents(a(WRAP), U128(100))),
        "E_RESERVE"
    );
}

// =================================================================================================
// MEDIUM 12 — UNR-E-17: K_VGONE written on venue_gen bump & purged cleanly by clear_for_close_page
// =================================================================================================
#[test]
fn unr_e_17_vgone_tombstones_written_and_purged_by_close() {
    let mut c = r5_account();
    // Gen 1: sync 4 overlay venues on page 0
    let entries1: Vec<Value> = (0..4)
        .map(|i| json!({"id": format!("gone{i}.near"), "idx": i, "family": "RheaClassic"}))
        .collect();
    let asked0 = 1u32 << PG_OVERLAY;
    sync_ctx(T0);
    c.apply_platform_pages(&cfg_read(2, &json!({"venues": entries1}), json!([]), 0, asked0), asked0, NEAR);
    assert!(env::storage_has_key(&rkey(Rk::Row("gone0.near"))));

    // Gen 2 (multi-step page-by-page bump): sync venues:0 first (starts Vt), then venues:1..7 (complete_venues).
    // `complete_venues` deletes vi<0..8><0> and writes compact `vg<0>` (`Rk::Gone(0)`) with all unmoved gen-0 IDs!
    let pg0 = 1u32 << PG_OVERLAY;
    let rest_ov: u32 = (1..N_OVERLAY_PAGES as u8).fold(0u32, |m, i| m | (1u32 << (PG_OVERLAY + i)));
    let raw_start = json!({
        "seq": "3",
        "restrict": [],
        "pages": {
            "venues:0": json!({"gen": 1, "entries": [{"id": "keep.near", "idx": 0, "family": "RheaClassic"}]}).to_string()
        }
    })
    .to_string()
    .into_bytes();
    sync_ctx(T0 + 1);
    c.apply_platform_pages(&raw_start, pg0, NEAR);
    let mut rest_pages = serde_json::Map::new();
    for i in 1..N_OVERLAY_PAGES {
        rest_pages.insert(format!("venues:{i}"), json!(json!({"gen": 1, "entries": []}).to_string()));
    }
    let raw_finish = json!({"seq": "3", "restrict": [], "pages": rest_pages}).to_string().into_bytes();
    sync_ctx(T0 + 2);
    c.apply_platform_pages(&raw_finish, rest_ov, NEAR);
    // Verify vg<0> was written, vi<0><0> removed, and vr rows still exist before close
    let gk = rkey(Rk::Gone(0));
    assert!(env::storage_has_key(&gk), "completed venue_gen bump must write K_VGONE (vg<0>)");
    assert!(!env::storage_has_key(&rkey(Rk::Index(0, 0))), "old vi<0><0> must be deleted on completion");
    assert!(env::storage_has_key(&rkey(Rk::Row("gone0.near"))));

    // Phase 4 paged clear_for_close_page purges vg<0> AND all orphaned gone0..3 vr rows!
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(300))
        .block_timestamp(T0 + 3)
        .build());
    let mut cursor = 0u64;
    let mut done = false;
    for _ in 0..8 {
        if platform::clear_for_close_page(&[], &mut cursor, 70 * TGAS) {
            done = true;
            break;
        }
    }
    assert!(done, "clear_for_close_page must complete");
    assert!(!env::storage_has_key(&gk), "vg<0> must be removed by close");
    for i in 0..4 {
        assert!(
            !env::storage_has_key(&rkey(Rk::Row(&format!("gone{i}.near")))),
            "orphaned vr row gone{i}.near must be purged by close"
        );
    }
}

// =================================================================================================
// KEY LOWS / INFO: UNR-E-18, 19, 23, 25, 26, 27, 29, 31, 35
// =================================================================================================
#[test]
fn unr_e_18_on_shards_sold_low_liquid_consumes_order_not_reopens() {
    let mut c = r5_account();
    let shard_tok = a("coin.factory.shardsmarket.near");
    let oid = 77u64;
    crate::save_order(
        oid,
        &Order {
            token_in: shard_tok.clone(),
            token_out: a(WRAP),
            amount_in: U128(1_000),
            min_out: U128(100),
            trigger_meta: "{}".into(),
            expires_at_ns: U64(T0 + 3_600 * NS_PER_SEC),
            dexes: vec![a("factory.shardsmarket.near")],
            pending: true,
        },
    );
    let settle = make_settle(&format!("order:{oid}"), Some(oid), 1_000, 10);
    // credit > 0 succeeded on token.sell_exact_in, but free_liquid() == 0!
    cb_env(LOCKED, 100, T0 + 5, vec![PromiseResult::Successful(b"\"500\"".to_vec())]);
    c.on_shards_sold(shard_tok, serde_json::to_string(&settle).unwrap());
    assert!(
        crate::load_order(oid).is_none(),
        "UNR-E-18: filled Shards sell with free_liquid==0 must consume order, NEVER reopen!"
    );
}

#[test]
fn unr_e_19_dcl_gate_ft_and_chain_enforce_live_send_ok() {
    let mut c = r5_account();
    // Disable DCL via owner venue override while storage_balance_of view is in flight
    ctx("owner.near", 1, 10 * NEAR, T0 + 2);
    c.owner_venue_override(a(DCL), crate::platform::controls::OverrideState::Disabled, None);

    // DclGate::Ft must refuse with send_refused and emit 0 swap receipts
    let settle_json = serde_json::to_string(&make_settle("dcl-ft-1", None, 1_000, 0)).unwrap();
    let gate_ft = crate::DclGate::Ft {
        call: venues::tax::GatedCall {
            receiver: a(WRAP),
            method: "ft_transfer_call".into(),
            args: "{}".into(),
            deposit: U128(1),
            gas: U64(60 * TGAS),
        },
        dex: a(DCL),
        tax_gate: None,
        settle: settle_json,
        tail_gas: U64(30 * TGAS),
        out_token: Some(a(MEME)),
    };
    let ok_reg = br#"{"total":"1250000000000000000000","available":"0"}"#.to_vec();
    cb_env(10 * NEAR, 200, T0 + 3, vec![PromiseResult::Successful(ok_reg)]);
    c.on_dcl_storage_checked(1, gate_ft);
    assert!(get_created_receipts().is_empty(), "DclGate::Ft must not dispatch into disabled DCL");
    assert!(
        events("send_refused").iter().any(|e| e["step"] == "on_dcl_storage_checked"),
        "expected send_refused at on_dcl_storage_checked: {:?}",
        events("send_refused")
    );
}

#[test]
fn unr_e_23_retry_dead_keys_and_unwrap_pending_blocked_while_closing() {
    let mut c = r5_account();
    // Enter closing state
    ctx("owner.near", 1, 10 * NEAR, T0 + 2);
    c.owner_close_account(None, None, None, None);
    assert!(crate::close::is_closing());

    // Seed non-zero pending unwrap so unwrap_pending reaches the E_CLOSING guard
    env::storage_write(b"uw", &1_000u128.to_le_bytes());

    // Permissionless retry_dead_keys and unwrap_pending both fail E_CLOSING
    ctx("stranger.near", 0, 10 * NEAR, T0 + 3);
    assert_eq!(outcome(|| c.retry_dead_keys()), "E_CLOSING");
    assert_eq!(outcome(|| c.unwrap_pending()), "E_CLOSING");
}

#[test]
fn unr_e_25_and_26_withdraw_all_probe_and_intents_to_self_owner_hold() {
    let mut c = r5_account();
    // Activate escrow_total() = 1 NEAR -> owner_hold() = 1 NEAR
    crate::chain::escrow_add(NEAR);

    // UNR-E-25: withdraw_all named-to probe fails closed E_HELD_BALANCE when liquid <= owner_hold()
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(0))
        .account_balance(NearToken::from_yoctonear(LOCKED + NEAR))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(200))
        .block_timestamp(T0 + 5)
        .build());
    assert_eq!(
        outcome(|| c.withdraw_all(a("alice.near"), vec![])),
        "E_HELD_BALANCE"
    );

    // UNR-E-26: owner_intents_to_self at exact RESERVE + MAX_STORAGE_DEPOSIT (missing +1 yocto!)
    //           must NOT set register=true (attaches only ft_withdraw, no storage_deposit!)
    let exact_minus_1 = LOCKED + NEAR + RESERVE + MAX_STORAGE_DEPOSIT - 1; // +1 attached deposit = exact RESERVE+MAX_STORAGE_DEPOSIT
    ctx("owner.near", 1, exact_minus_1, T0 + 6);
    c.owner_withdraw_from_intents(a(MEME), U128(500), None);
    let calls: Vec<_> = get_created_receipts().iter().map(|r| r.receiver_id.clone()).collect();
    assert!(
        !calls.contains(&a(MEME)),
        "UNR-E-26: missing +1 yocto must not dispatch storage_deposit on MEME: {calls:?}"
    );
}

#[test]
fn unr_e_27_drop_orders_unconditionally_cleans_ov_and_rr() {
    let _c = r5_account();
    let oid = 55u64;
    crate::save_order(
        oid,
        &Order {
            token_in: a(USDC),
            token_out: a(WRAP),
            amount_in: U128(100),
            min_out: U128(50),
            trigger_meta: "{}".into(),
            expires_at_ns: U64(T0 + 100),
            dexes: vec![a(RHEA)],
            pending: false,
        },
    );
    save_rate(oid, &ChainRate { out: U128(1), per: U128(2) });
    env::storage_write(&[b"ov".as_slice(), &oid.to_le_bytes()].concat(), b"dummy");
    // drop_orders with chain_or_route = false MUST still remove ov<oid> and rr<oid>!
    crate::drop_orders(&[oid], false);
    assert!(load_rate(oid).is_none(), "rr<oid> must be removed even when chain_or_route == false");
    assert!(!env::storage_has_key(&[b"ov".as_slice(), &oid.to_le_bytes()].concat()));
}

#[test]
fn unr_e_29_op_summary_lanes_default_and_close_deletes_account() {
    let c = r5_account();
    let pk: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();
    let op_gas = crate::owner::OwnerOp::SetAutomationKey {
        public_key: pk,
        allowance: U128(0),
        gas_key: Some(true),
        lanes: None,
    };
    let s_gas = c.op_summary(&op_gas);
    assert!(
        s_gas.ends_with("gas lanes 4"),
        "UNR-E-29: omitted lanes must summarize effective default 4, got {s_gas}"
    );

    // Named owner Close with beneficiary: None still deletes the account -> must emit "deletes_account"
    let op_close = crate::owner::OwnerOp::Close {
        beneficiary: None,
        assets: None,
        keys: None,
        abort: None,
    };
    let s_close = c.op_summary(&op_close);
    assert!(
        s_close.ends_with(" deletes_account"),
        "UNR-E-29: Named owner Close with beneficiary:None must include deletes_account, got {s_close}"
    );
}

#[test]
fn unr_e_31_and_35_route_edge_cap_dupes_and_unicode_accept_key() {
    let mut c = r5_account();
    let allow = c.dex_allowlist.clone();

    // UNR-E-31 (a): duplicate edges rejected with E_ROUTE_SHAPE
    let e = RouteEdge {
        layer: 0,
        from: 0,
        to: 0,
        venues: vec![a(RHEA)],
        rate: Some(ChainRate { out: U128(1), per: U128(1) }),
    };
    let dup_rc = RouteClassIn { mids: vec![vec![]], edges: vec![e.clone(), e.clone()] };
    assert_eq!(
        check_route_class(&dup_rc, &a(MEME), &a(WRAP), &[a(RHEA)], &allow, &a(WRAP), &me()),
        Err(crate::chain::route::E_ROUTE_SHAPE)
    );

    // UNR-E-31 (b): > MAX_ROUTE_EDGES rejected with E_ROUTE_SHAPE
    let too_many = RouteClassIn { mids: vec![vec![]], edges: vec![e; MAX_ROUTE_EDGES + 1] };
    assert_eq!(
        check_route_class(&too_many, &a(MEME), &a(WRAP), &[a(RHEA)], &allow, &a(WRAP), &me()),
        Err(crate::chain::route::E_ROUTE_SHAPE)
    );

    // UNR-E-35: Unicode-escaped "\u0061ccept" key with invalid value MUST emit config_consent_refused{reason:"invalid"}
    let mut cx = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .storage_usage(STORAGE_BYTES)
        .block_timestamp(T0 + 20)
        .build();
    cx.input = br#"{"\u0061ccept":"bad","other":123}"#.to_vec().into();
    testing_env!(cx);
    crate::platform::controls::carry_from_input();
    let refused = events("config_consent_refused");
    assert!(
        refused.iter().any(|e| e["reason"] == "invalid"),
        "UNR-E-35: Unicode-escaped accept key must be detected after map drain: {refused:?}"
    );
    let _ = &mut c;
}

// =================================================================================================
// POST-AUDIT BLOCKER REGRESSION TESTS (Fable CLI + Adversarial Auditor Items 1..7)
// =================================================================================================

#[test]
fn r5_blocker1_stage2_paging_blocks_withdraw_abort_and_factory_gas_guard() {
    let mut c = r5_account();
    let now = T0 + 100;
    let mut px = Px::empty(NEAR / 5);
    px.sync_paid_bytes = 5_000;
    let pc = Pc::compiled(100);
    let px_raw = near_sdk::borsh::to_vec(&px).unwrap();
    let pc_raw = near_sdk::borsh::to_vec(&pc).unwrap();
    let base_su = env::storage_usage().max(STORAGE_BYTES) + 20_000;
    let set_owner = |bal: u128, tgas: u64| {
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("owner.near"))
            .signer_account_id(a("owner.near"))
            .attached_deposit(NearToken::from_yoctonear(1))
            .account_balance(NearToken::from_yoctonear(bal))
            .storage_usage(base_su)
            .prepaid_gas(Gas::from_tgas(tgas))
            .block_timestamp(now)
            .build());
    };
    set_owner(10 * NEAR, 250);
    env::storage_write(crate::platform::records::K_PX, &px_raw);
    env::storage_write(crate::platform::records::K_PC, &pc_raw);

    // Stage 2 with cursor == 0 (not started yet): K_PC present -> hold is 0, abort allowed
    let cz_before = crate::close::CloseState {
        v: 1,
        beneficiary: Some(a("owner.near")),
        phase: crate::close::ClosePhase::State,
        assets: vec![],
        spec_assets: vec![],
        keys: vec![],
        spec_keys: vec![],
        settled_orders: true,
        venues_done: true,
        wnear_done: true,
        state_stage: 2,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 0,
        resync_required: false,
    };
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz_before).unwrap());
    assert!(!crate::close::platform_clearing_started());
    assert_eq!(c.owner_hold(), 0);

    // Stage 2 paged mid-clear (`state_stage == 2, state_cursor == 1`, K_PC STILL present):
    // platform_clearing_started() == true -> owner_withdraw blocked (E_HELD_BALANCE) & abort blocked (E_CLOSING).
    let mut cz_mid = cz_before.clone();
    cz_mid.state_cursor = 1;
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz_mid).unwrap());
    assert!(crate::close::platform_clearing_started());
    let hold = c.owner_hold();
    assert!(hold > NEAR / 5, "mid-stage-2 paging must hold platform_paid + sync_paid_bytes: {hold}");

    // Withdraw attempting to cut into the platform close hold -> E_HELD_BALANCE
    let cur_su = env::storage_usage();
    let tight_bal = (cur_su as u128) * 10_000_000_000_000_000_000u128 + hold + 1_000;
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(tight_bal))
        .storage_usage(cur_su)
        .prepaid_gas(Gas::from_tgas(250))
        .block_timestamp(now)
        .build());
    assert_eq!(
        outcome(|| c.owner_withdraw(None, U128(hold), a("owner.near"))),
        "E_HELD_BALANCE"
    );

    // Q5 abort mid-stage-2 -> E_CLOSING
    set_owner(10 * NEAR, 250);
    assert_eq!(
        outcome(|| c.owner_close_account(None, None, None, Some(true))),
        "E_CLOSING"
    );

    // Phase 5 run_close_factory gas guard: low prepaid gas (< 62 TGas) fails E_GAS BEFORE removing K_PX / setting stage 4
    let mut cz_fac = cz_before;
    cz_fac.phase = crate::close::ClosePhase::Factory;
    cz_fac.state_stage = 3;
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz_fac).unwrap());
    set_owner(10 * NEAR, 50);
    assert_eq!(
        outcome(|| c.owner_close_account(Some(a("owner.near")), None, None, None)),
        "E_GAS"
    );
    assert!(env::storage_has_key(crate::platform::records::K_PX), "K_PX must stay intact on E_GAS");
    assert_eq!(crate::close::load_close().unwrap().state_stage, 3);
}

#[test]
fn r5_blocker2_multi_branch_rebased_route_tail_fires_and_enforces_rates() {
    let mut c = r5_account();
    let now = T0 + 100;
    // 3-layer Route order:
    //   layer 0: MEME -> Q1 (RHEA, rate 1/1)
    //   layer 1: Q1 -> B1 (DCL, rate 1/1) AND Q1 -> B2 (RHEA, rate 1/1)  [multi-branch!]
    //   layer 2: B1 -> WRAP (RHEA, rate 1/2) AND B2 -> WRAP (DCL, rate 1/2)
    let route_json = json!({
        "mids": [
            [{"token": "q1.near", "min_mid": "100000", "max_mid": "2000000"}],
            [
                {"token": "b1.near", "min_mid": "1", "max_mid": "2000000"},
                {"token": "b2.near", "min_mid": "1", "max_mid": "2000000"}
            ],
            []
        ],
        "edges": [
            {"layer": 0, "from": 0, "to": 1, "venues": [RHEA], "rate": {"out": "1", "per": "1"}},
            {"layer": 1, "from": 1, "to": 2, "venues": [DCL], "rate": {"out": "1", "per": "1"}},
            {"layer": 1, "from": 1, "to": 3, "venues": [RHEA], "rate": {"out": "1", "per": "1"}},
            {"layer": 2, "from": 2, "to": 0, "venues": [RHEA], "rate": {"out": "1", "per": "2"}},
            {"layer": 2, "from": 3, "to": 0, "venues": [DCL], "rate": {"out": "1", "per": "2"}}
        ]
    });
    let rc_in: RouteClassIn = serde_json::from_value(route_json).unwrap();
    let oid = place_route(
        &mut c,
        MEME,
        WRAP,
        1_000_000,
        500_000,
        &[RHEA, DCL],
        &rc_in,
        now,
    );

    // Q1 received 1_000_000 and is held (in-place rebase into 2-layer multi-branch tail: Q1 -> {B1, B2} -> WRAP)
    let route_op = RouteOp {
        token_in: a(MEME),
        amount: U128(1_000_000),
        token_out: a(WRAP),
        min_final: U128(500_000),
        layers: vec![
            RouteLayer {
                legs: vec![RouteLeg {
                    leg: rhea_leg(RHEA, 1, "q1.near"),
                    from: 0,
                    to: 1,
                    input: LegIn::Exact { amount: U128(1_000_000), min_out: U128(1_000_000) },
                }],
                mids: vec![RouteMid { token: a("q1.near"), min_mid: U128(100_000), max_mid: U128(2_000_000) }],
            },
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: dcl_leg(DCL, "q1.near|b1.near|2000"),
                        from: 1,
                        to: 2,
                        input: LegIn::Share {
                            bps: 5_000,
                            rate: ChainRate { out: U128(1), per: U128(1) },
                        },
                    },
                    RouteLeg {
                        leg: rhea_leg(RHEA, 2, "b2.near"),
                        from: 1,
                        to: 3,
                        input: LegIn::Share {
                            bps: 5_000,
                            rate: ChainRate { out: U128(1), per: U128(1) },
                        },
                    },
                ],
                mids: vec![
                    RouteMid { token: a("b1.near"), min_mid: U128(1), max_mid: U128(2_000_000) },
                    RouteMid { token: a("b2.near"), min_mid: U128(1), max_mid: U128(2_000_000) },
                ],
            },
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: rhea_leg(RHEA, 3, WRAP),
                        from: 2,
                        to: 0,
                        input: LegIn::Share {
                            bps: 10_000,
                            rate: ChainRate { out: U128(1), per: U128(2) },
                        },
                    },
                    RouteLeg {
                        leg: dcl_leg(DCL, "b2.near|wrap.near|2000"),
                        from: 3,
                        to: 0,
                        input: LegIn::Share {
                            bps: 10_000,
                            rate: ChainRate { out: U128(1), per: U128(2) },
                        },
                    },
                ],
                mids: vec![],
            },
        ],
    };
    let st = make_base_route_st(
        oid,
        route_op,
        vec![1_000_000, 0, 0, 0, 0],
        vec![1_000_000, 0, 0],
        vec![1_000_000, 0, 0],
        vec![1_000_000, 0, 0],
        vec![Some("below_rate"), None, None],
        1_000_000,
        0,
    );
    ctx("relayer.near", 0, 10 * NEAR, now);
    assert!(c.rebase_route(&st), "expected in-place rebase of Q1");

    let new_ord = crate::load_order(oid).unwrap();
    let new_rc = crate::chain::load_order_route(oid).unwrap();
    let view = new_rc.to_view(&new_ord.dexes);
    // Multi-branch layer-0 middles (B1 and B2) must have min_mid == 1 (not 1_000_000!) so a 50/50 split can fire
    assert_eq!(view.mids[0].len(), 2);
    assert_eq!(view.mids[0][0].min_mid.0, 1);
    assert_eq!(view.mids[0][1].min_mid.0, 1);
    assert!(view.mids[0][0].max_mid.0 >= 1_000_000);
    assert!(view.mids[0][1].max_mid.0 >= 1_000_000);
    // Stored layer-0 and layer-1 rate floors MUST still be preserved on every edge!
    assert!(view.edges.iter().all(|e| e.rate.is_some()), "every rebased edge keeps its stored rate floor");

    // (a) Fair 50/50 split across B1 and B2 MUST PASS check_route_order!
    let fair_fire = RouteOp {
        token_in: a("q1.near"),
        amount: U128(1_000_000),
        token_out: a(WRAP),
        min_final: U128(500_000),
        layers: vec![
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: dcl_leg(DCL, "q1.near|b1.near|2000"),
                        from: 0,
                        to: 1,
                        input: LegIn::Exact { amount: U128(500_000), min_out: U128(500_000) },
                    },
                    RouteLeg {
                        leg: rhea_leg(RHEA, 2, "b2.near"),
                        from: 0,
                        to: 2,
                        input: LegIn::Exact { amount: U128(500_000), min_out: U128(500_000) },
                    },
                ],
                mids: vec![
                    RouteMid { token: a("b1.near"), min_mid: U128(500_000), max_mid: U128(1_000_000) },
                    RouteMid { token: a("b2.near"), min_mid: U128(500_000), max_mid: U128(1_000_000) },
                ],
            },
            RouteLayer {
                legs: vec![
                    RouteLeg {
                        leg: rhea_leg(RHEA, 3, WRAP),
                        from: 1,
                        to: 0,
                        input: LegIn::Share {
                            bps: 10_000,
                            rate: ChainRate { out: U128(1), per: U128(2) },
                        },
                    },
                    RouteLeg {
                        leg: dcl_leg(DCL, "b2.near|wrap.near|2000"),
                        from: 2,
                        to: 0,
                        input: LegIn::Share {
                            bps: 10_000,
                            rate: ChainRate { out: U128(1), per: U128(2) },
                        },
                    },
                ],
                mids: vec![],
            },
        ],
    };
    let allow = c.dex_allowlist.clone();
    let e_env = crate::chain::Env {
        me: &me(),
        wrap: &a(WRAP),
        allow: &allow,
        referrer: &a("fees.near"),
        fee_bps: 50,
        now_ns: now,
    };
    let plan_ok = crate::chain::route::check_route(&e_env, &fair_fire).unwrap();
    assert!(
        crate::chain::route::check_route_order(&new_ord, Some(&new_rc), &fair_fire, &plan_ok).is_ok(),
        "fair 50/50 multi-branch fire of rebased tail MUST succeed"
    );

    // (b) Skewed fire passing aggregate `check_route` (B1: 500k -> 100, B2: 500k -> 999_900,
    //     total final 50 + 499_950 = 500_000) MUST FAIL `check_route_order` with E_ORDER_MID!
    let mut bad_fire = fair_fire;
    bad_fire.layers[0].legs[0].input = LegIn::Exact { amount: U128(500_000), min_out: U128(100) };
    bad_fire.layers[0].legs[1].input = LegIn::Exact { amount: U128(500_000), min_out: U128(999_900) };
    bad_fire.layers[0].mids[0].min_mid = U128(100);
    bad_fire.layers[0].mids[1].min_mid = U128(999_900);
    let plan_bad = crate::chain::route::check_route(&e_env, &bad_fire).unwrap();
    assert_eq!(
        crate::chain::route::check_route_order(&new_ord, Some(&new_rc), &bad_fire, &plan_bad),
        Err("E_ORDER_MID")
    );
}

#[test]
fn r5_blocker3_phase3_callbacks_save_before_budget_and_preserve_more_pending() {
    let mut c = r5_account();
    let now = T0 + 100;
    let base_cz = crate::close::CloseState {
        v: 1,
        beneficiary: Some(a("owner.near")),
        phase: crate::close::ClosePhase::Assets,
        assets: vec![],
        spec_assets: vec![],
        keys: vec![],
        spec_keys: vec![],
        settled_orders: true,
        venues_done: false,
        wnear_done: true,
        state_stage: 0,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 0,
        resync_required: false,
    };

    // (a) on_close_venues_verified: move_ok=true + empty views + more_pending=true MUST keep venues_done == false!
    cb_env(10 * NEAR, 250, now, vec![PromiseResult::Successful(b"{}".to_vec())]);
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&base_cz).unwrap());
    c.on_close_venues_verified(true, vec![], true, 1, false, 0, 0, 0, false, 0);
    let cz_after_v = crate::close::load_close().unwrap();
    assert!(
        !cz_after_v.venues_done,
        "deferred Plach storage_withdraw (more_pending=true) must NOT mark venues_done=true"
    );

    // (b) on_close_venues_read: persists discovered FT into cz.assets and sets wnear_done=false BEFORE spending budget
    let tight = (STORAGE_BYTES as u128) * 10_000_000_000_000_000_000u128 + MAX_STORAGE_DEPOSIT;
    cb_env(
        tight,
        250,
        now,
        vec![PromiseResult::Successful(br#"{"ft1.near":"100","wrap.near":"50"}"#.to_vec())],
    );
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&base_cz).unwrap());
    c.on_close_venues_read(vec![a(DCL)], vec![], 0, 0, 0);
    let cz_after_r = crate::close::load_close().unwrap();
    assert!(!cz_after_r.wnear_done, "discovered wrap.near must reset wnear_done before budget spend");
    assert!(
        cz_after_r.assets.contains(&crate::close::CloseAsset::Ft(a("ft1.near"))),
        "discovered DCL FT must be persisted in cz.assets before budget spend"
    );

    // (c) on_close_intents_balances: persists pulled FT, MT, and wnear_done=false into cz BEFORE spending budget
    let mut cz_int = base_cz;
    cz_int.venues_done = true;
    cz_int.assets = vec![
        crate::close::CloseAsset::Intents("nep141:ft2.near".into()),
        crate::close::CloseAsset::Intents("nep245:mt.near:t1".into()),
        crate::close::CloseAsset::Intents("nep141:wrap.near".into()),
    ];
    cb_env(
        10 * NEAR,
        250,
        now,
        vec![
            PromiseResult::Successful(b"\"100\"".to_vec()),
            PromiseResult::Successful(b"\"200\"".to_vec()),
            PromiseResult::Successful(b"\"300\"".to_vec()),
        ],
    );
    env::storage_write(b"cz", &near_sdk::borsh::to_vec(&cz_int).unwrap());
    c.on_close_intents_balances(vec![
        "nep141:ft2.near".into(),
        "nep245:mt.near:t1".into(),
        "nep141:wrap.near".into(),
    ]);
    let cz_after_i = crate::close::load_close().unwrap();
    assert!(!cz_after_i.wnear_done, "pulled wrap.near from intents must set wnear_done=false before budget spend");
    assert!(cz_after_i.assets.contains(&crate::close::CloseAsset::Ft(a("ft2.near"))));
    assert!(cz_after_i.assets.contains(&crate::close::CloseAsset::Mt {
        contract: a("mt.near"),
        token_id: "t1".into(),
    }));
}

#[test]
fn r5_blocker4_check_key_storage_records_hold_when_owner_hold_zero() {
    let mut c = r5_account();
    let now = T0 + 100;
    ctx("owner.near", 1, 10 * NEAR, now);
    assert_eq!(c.owner_hold(), 0, "precondition: Named owner without signed/escrow has owner_hold == 0");

    let pk: PublicKey = key(88).parse().unwrap();
    let liquid_before = crate::free_liquid();
    c.owner_add_key(pk.clone(), KeyKind::FunctionCall);
    let hold_after = crate::pending_key_hold();
    assert!(hold_after > 0, "owner_add_key with hold==0 MUST still record K_KEY_HOLD");
    assert!(
        crate::free_liquid() <= liquid_before.saturating_sub(hold_after),
        "same-block execute/free_liquid must observe K_KEY_HOLD (plus K_KEY_HOLD storage)"
    );
    assert_eq!(
        crate::liquid_balance().saturating_sub(crate::free_liquid()),
        hold_after,
        "free_liquid must deduct exact pending_key_hold"
    );

    // Callback releases the key hold cleanly
    cb_env(10 * NEAR, 250, now, vec![PromiseResult::Successful(vec![])]);
    c.on_key_added(pk);
    assert_eq!(crate::pending_key_hold(), 0, "on_key_added must release K_KEY_HOLD");
}

#[test]
fn r5_blocker5_withdraw_all_probe_respects_escrow_reserve() {
    let mut c = r5_account();
    let now = T0 + 100;
    let esc = NEAR / 10;
    // Account has liquid == escrow + RESERVE (exactly at withdraw_hold() = escrow + RESERVE, while owner_hold() = escrow)
    let bal = (STORAGE_BYTES as u128) * 10_000_000_000_000_000_000u128 + esc + RESERVE;
    owner_env(bal, 100, now);
    crate::chain::store::escrow_add(esc);
    assert_eq!(c.owner_hold(), esc);
    assert_eq!(c.withdraw_hold(), esc + RESERVE);
    assert_eq!(
        outcome(|| c.owner_withdraw_all(a("bob.near"), vec![])),
        "E_HELD_BALANCE",
        "Named 1-yocto probe must respect withdraw_hold() (escrow + RESERVE) and fail E_HELD_BALANCE"
    );
}

#[test]
fn r5_blocker6_on_cont_pulled_clears_dcl_check_on_pulled_zero_and_expired() {
    let mut c = r5_account();
    let now = T0 + 100;
    let pull = IntentsPull { token: a("q.near"), amount: U128(1_000) };

    // (a) pulled == 0 must still consume `cdcl<rid>` so a retry doesn't carry a stale DCL gate
    cb_env(10 * NEAR, 250, now, vec![PromiseResult::Successful(b"\"0\"".to_vec())]);
    let rid1 = "cont-zero-1".to_string();
    let r1 = Route {
        kind: RouteKind::IntentsBuy,
        q: a("q.near"),
        origin: a(WRAP),
        deposit_address: "aa".repeat(32),
        funded: U128(1_000),
        quote_amount: U128(1_000),
        q_min: U128(1_000),
        q_quoted: U128(1_000),
        slippage_bps: 100,
        fee_escrow: U128(0),
        cont: None,
        cont_deadline_ns: U64(now + 1000),
        quote_deadline_ns: U64(now + 1000),
        credited: U128(0),
        spent: U128(0),
        state: RouteState::Funded,
        cont_id: U64(new_cont(&rid1)),
        pending: true,
        pending_height: U64(0),
    };
    save_route(&rid1, &r1).unwrap();
    crate::chain::store::set_cont_dcl_check(&rid1, true);
    c.on_cont_pulled(rid1.clone(), pull.clone(), None, None, None, None, None);
    assert!(
        !crate::chain::store::take_cont_dcl_check(&rid1),
        "cdcl<rid> must be cleared even when pulled == 0"
    );

    // (b) Expired/missing route must also consume `cdcl<rid>`
    cb_env(10 * NEAR, 250, now, vec![PromiseResult::Successful(b"\"1000\"".to_vec())]);
    let rid2 = "cont-exp-2".to_string();
    crate::chain::store::set_cont_dcl_check(&rid2, true);
    c.on_cont_pulled(rid2.clone(), pull, None, None, None, None, None);
    assert!(
        !crate::chain::store::take_cont_dcl_check(&rid2),
        "cdcl<rid> must be cleared even when route is expired/missing"
    );
}

#[test]
fn unr_f_06_withdraw_via_intents_post_state_and_hold_guards() {
    use crate::close::{ClosePhase, CloseState, K_CLOSE};
    let mut c = r5_account();
    let dep = "44".repeat(32);

    // 1. Zero amount or self-token fails E_BAD_OP
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    assert_eq!(outcome(|| c.owner_withdraw_via_intents(a("meme.near"), U128(0), dep.clone())), "E_BAD_OP");
    ctx("owner.near", 1, 10 * NEAR, T0 + 2);
    assert_eq!(outcome(|| c.owner_withdraw_via_intents(me(), U128(100), dep.clone())), "E_BAD_OP");

    // 2. Post-State (ClosePhase::Factory) and shell_done fail E_CLOSING
    let cz_fac = CloseState {
        v: 1,
        beneficiary: Some(a("owner.near")),
        phase: ClosePhase::Factory,
        spec_assets: vec![],
        spec_keys: vec![],
        assets: vec![],
        keys: vec![],
        settled_orders: true,
        venues_done: true,
        wnear_done: true,
        state_stage: 3,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 0,
        resync_required: false,
    };
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz_fac).unwrap());
    ctx("owner.near", 1, 10 * NEAR, T0 + 3);
    assert_eq!(outcome(|| c.owner_withdraw_via_intents(a("meme.near"), U128(100), dep.clone())), "E_CLOSING");

    let mut cz_shell = cz_fac;
    cz_shell.phase = ClosePhase::Assets;
    cz_shell.shell_done = true;
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz_shell).unwrap());
    ctx("owner.near", 1, 10 * NEAR, T0 + 4);
    assert_eq!(outcome(|| c.owner_withdraw_via_intents(a("meme.near"), U128(100), dep.clone())), "E_CLOSING");
    env::storage_remove(K_CLOSE);

    // 3. Enforce withdraw_hold() + 1 yocto post mark_owner_quote
    let bal_at_hold = (STORAGE_BYTES as u128) * 10_000_000_000_000_000_000u128 + RESERVE;
    crate::chain::escrow_add(10_000_000_000_000_000_000_000);
    ctx("owner.near", 1, bal_at_hold, T0 + 5);
    assert_eq!(
        outcome(|| c.owner_withdraw_via_intents(a("meme.near"), U128(100), dep)),
        "E_HELD_BALANCE"
    );
}

#[test]
fn unr_f_07_rescue_mt_nft_0_deposit_guards() {
    use crate::close::{ClosePhase, CloseState, K_CLOSE};
    use crate::upgrade::RescueAsset;
    let mut c = r5_account();

    // 1. factory_in_flight() blocks Mt/Nft rescue even with 1 yocto deposit
    let cz_inf = CloseState {
        v: 1,
        beneficiary: Some(a("owner.near")),
        phase: ClosePhase::Factory,
        spec_assets: vec![],
        spec_keys: vec![],
        assets: vec![],
        keys: vec![],
        settled_orders: true,
        venues_done: true,
        wnear_done: true,
        state_stage: 4,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 0,
        resync_required: false,
    };
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz_inf).unwrap());
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    assert_eq!(
        outcome(|| c.owner_rescue(RescueAsset::Nft { contract: a("nft.near"), token_id: "1".into() })),
        "E_HELD_BALANCE"
    );
    env::storage_remove(K_CLOSE);

    // 2. 0-deposit (owner_signed) Mt/Nft rescue enforces owner_hold() and escrow RESERVE
    crate::chain::escrow_add(10_000_000_000_000_000_000_000);
    let tight = (STORAGE_BYTES as u128) * 10_000_000_000_000_000_000u128 + 10_000_000_000_000_000_000_000 + RESERVE;
    ctx("relayer.near", 0, tight, T0 + 2);
    assert_eq!(
        outcome(|| c.rescue(RescueAsset::Mt { contract: a("mt.near"), token_id: "t1".into(), amount: U128(5) })),
        "E_RESERVE"
    );
}

#[test]
fn r6_s1_shell_resume_abort_fail_closes_and_nv05_keeps_px_until_cb_ok() {
    use crate::close::{ClosePhase, CloseState, K_CLOSE};
    use crate::platform::records::{Px, K_PX};

    // 1. S1 (UNR-F-02 shell-resume bypass): shell_done=true account (intents home) resuming into Assets
    //    with a beneficiary MUST stamp resync_required=true, and aborting there MUST fail-close.
    let mut c = r5_account();
    let oa = crate::owner::OwnerAuth {
        kind: owner_auth::OwnerKind::Ed25519,
        home: owner_auth::Home::Near,
        signed_enabled: true,
        implicit_enabled: true,
        auth_keys: vec![],
        salt: [1, 2, 3, 4],
        intents_home: true,
    };
    env::storage_write(b"ow", &near_sdk::borsh::to_vec(&oa).unwrap());
    let cz_shell = CloseState {
        v: 1,
        beneficiary: None,
        phase: ClosePhase::Leave,
        spec_assets: vec![],
        spec_keys: vec![],
        assets: vec![],
        keys: vec![],
        settled_orders: true,
        venues_done: true,
        wnear_done: true,
        state_stage: 0,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: true,
        withdraw_pending_until_ns: 0,
        last_move_height: 0,
        resync_required: false,
    };
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz_shell).unwrap());
    // Resume shell with beneficiary after settle window -> transitions to Assets with resync_required=true
    let mut b = VMContextBuilder::new();
    b.current_account_id(a("ta.near"))
        .predecessor_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_near(10))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(250))
        .block_height(100)
        .block_timestamp(T0 + 10);
    testing_env!(b.build());
    c.owner_close_account(Some(a("ben.near")), None, None, None);
    let cz_after = crate::close::load_close().expect("close state saved");
    assert!(cz_after.resync_required, "S1: shell resume must stamp resync_required=true");
    assert_eq!(cz_after.phase, ClosePhase::Assets);
    // Now abort during Assets -> MUST write CLOSE_ABORT_LOCK ([0]) and zero withdraw caps!
    c.owner_close_account(None, None, None, Some(true));
    assert_eq!(
        env::storage_read(K_CLOSE).as_deref(),
        Some(&[0u8][..]),
        "S1: abort after shell resume must write CLOSE_ABORT_LOCK"
    );
    assert_eq!(crate::intents::withdraw_cap(), Some(0));
    assert_eq!(crate::intents::withdraw_cap_usd_set(), Some(0));

    // 2. NV-05: run_close_factory keeps K_PX intact across the cross-contract call; on_close_factory
    //    leaves K_PX untouched on failure (zero storage-growing writes) and removes K_PX on success.
    let mut c2 = r5_account();
    let px = Px::empty(0);
    let px_raw = near_sdk::borsh::to_vec(&px).unwrap();
    env::storage_write(K_PX, &px_raw);
    let cz_fac = CloseState {
        v: 1,
        beneficiary: Some(a("owner.near")),
        phase: ClosePhase::Factory,
        spec_assets: vec![],
        spec_keys: vec![],
        assets: vec![],
        keys: vec![],
        settled_orders: true,
        venues_done: true,
        wnear_done: true,
        state_stage: 3,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 0,
        resync_required: false,
    };
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz_fac).unwrap());
    let mut b2 = VMContextBuilder::new();
    b2.current_account_id(a("ta.near"))
        .predecessor_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_near(10))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(250))
        .block_height(101)
        .block_timestamp(T0 + 20);
    testing_env!(b2.build());
    c2.owner_close_account(Some(a("owner.near")), None, None, None);
    assert!(env::storage_has_key(K_PX), "NV-05: K_PX must stay in storage while state_stage==4");
    assert_eq!(crate::close::load_close().unwrap().state_stage, 4);

    // Failed callback -> K_PX stays present, state_stage rolls back to 3 (zero storage growth)
    let mut b_fail = VMContextBuilder::new();
    b_fail
        .current_account_id(a("ta.near"))
        .predecessor_account_id(a("ta.near"))
        .account_balance(NearToken::from_near(10))
        .storage_usage(STORAGE_BYTES)
        .block_height(102);
    testing_env!(
        b_fail.build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![near_sdk::PromiseResult::Failed]
    );
    c2.on_close_factory(Some(px_raw.clone()), U128(0));
    assert!(env::storage_has_key(K_PX), "NV-05: K_PX must remain intact on failed callback");
    assert_eq!(crate::close::load_close().unwrap().state_stage, 3);

    // Successful callback -> K_PX removed, phase advances to Leave
    let mut b_ok = VMContextBuilder::new();
    b_ok.current_account_id(a("ta.near"))
        .predecessor_account_id(a("ta.near"))
        .account_balance(NearToken::from_near(10))
        .storage_usage(500_000)
        .block_height(103);
    testing_env!(
        b_ok.build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![near_sdk::PromiseResult::Successful(vec![])]
    );
    c2.on_close_factory(Some(px_raw), U128(0));
    assert!(!env::storage_has_key(K_PX), "NV-05: K_PX must be removed when on_account_closed succeeds");
    assert_eq!(crate::close::load_close().unwrap().phase, ClosePhase::Leave);
    assert_eq!(crate::close::load_close().unwrap().state_stage, 0);
}

#[test]
fn r6_signoff_unr_g01_g03_g06_invariants() {
    use crate::close::{ClosePhase, CloseState, K_CLOSE, K_CLOSE_VENUES};

    // 1. UNR-G-01: overlapping resume while K_CLOSE_VENUES TTL is active fails E_CLOSING
    let mut c = r5_account();
    let cz_ast = CloseState {
        v: 1,
        beneficiary: Some(a("owner.near")),
        phase: ClosePhase::Assets,
        spec_assets: vec![],
        spec_keys: vec![],
        assets: vec![],
        keys: vec![],
        settled_orders: true,
        venues_done: false,
        wnear_done: true,
        state_stage: 0,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 0,
        resync_required: false,
    };
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz_ast).unwrap());
    let mut b = VMContextBuilder::new();
    b.current_account_id(a("ta.near"))
        .predecessor_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_near(10))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(250))
        .block_height(100)
        .block_timestamp(T0 + 10);
    testing_env!(b.build());
    c.owner_close_account(Some(a("owner.near")), None, None, None);
    assert!(env::storage_has_key(K_CLOSE_VENUES), "UNR-G-01: lock written on dispatch");
    // Second resume 1 block later MUST fail E_CLOSING while TTL (100 + 30 = 130) is active!
    b.block_height(101);
    testing_env!(b.build());
    assert_eq!(
        outcome(|| c.owner_close_account(Some(a("owner.near")), None, None, None)),
        "E_CLOSING"
    );

    // 2. UNR-G-03: Stage 0/1 pause + abort preserves seen_orders, day.spent_yocto, and K_ROUTE_TERMS
    let mut c2 = r5_account();
    c2.seen_orders.0.push(("seen-1".to_string(), T0 + 1_000_000_000));
    c2.day.spent_yocto = 123_456;
    env::storage_write(crate::chain::store::K_ROUTE_TERMS, &near_sdk::borsh::to_vec(&(100u32, 200u32)).unwrap());
    let mut cz_s0 = cz_ast.clone();
    cz_s0.phase = ClosePhase::State;
    cz_s0.venues_done = true;
    cz_s0.state_stage = 0;
    cz_s0.state_cursor = 0;
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz_s0).unwrap());
    // Low prepaid gas causes Stage 0 to pause before Stage 3
    let mut b_low = VMContextBuilder::new();
    b_low
        .current_account_id(a("ta.near"))
        .predecessor_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_near(10))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(55))
        .block_height(200)
        .block_timestamp(T0 + 20);
    testing_env!(b_low.build());
    c2.owner_close_account(Some(a("owner.near")), None, None, None);
    // Abort at Stage 1 -> seen_orders, day.spent_yocto, and K_ROUTE_TERMS MUST still be intact!
    c2.owner_close_account(None, None, None, Some(true));
    assert!(c2.seen_orders.0.iter().any(|(k, _)| k == "seen-1"), "UNR-G-03: seen_orders must survive Stage 0/1 abort");
    assert_eq!(c2.day.spent_yocto, 123_456, "UNR-G-03: day.spent_yocto must survive Stage 0/1 abort");
    assert!(
        env::storage_has_key(crate::chain::store::K_ROUTE_TERMS),
        "UNR-G-03: K_ROUTE_TERMS must survive Stage 0/1 abort"
    );

    // 3. UNR-G-06: on_close_wnear_read fails closed on wrap.near storage_balance_of PromiseError or malformed JSON
    let mut cz_w = cz_ast;
    cz_w.venues_done = true;
    cz_w.wnear_done = false;
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz_w).unwrap());
    cb_env(
        10 * NEAR,
        200,
        T0 + 30,
        vec![PromiseResult::Successful(b"\"0\"".to_vec()), PromiseResult::Failed],
    );
    c2.on_close_wnear_read();
    assert!(!crate::close::load_close().unwrap().wnear_done, "UNR-G-06: Failed storage_balance_of must not finish wnear_done");
    cb_env(
        10 * NEAR,
        200,
        T0 + 31,
        vec![PromiseResult::Successful(b"\"0\"".to_vec()), PromiseResult::Successful(b"\"bad\"".to_vec())],
    );
    c2.on_close_wnear_read();
    assert!(!crate::close::load_close().unwrap().wnear_done, "UNR-G-06: malformed storage_balance_of must not finish wnear_done");
}
