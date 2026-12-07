//! Regression tests for `DexKind::Adapter` and `ChainLeg::AdapterSwap` (card queue-contract).
//! Designed red-before / green-after against the pre-Adapter baseline.
use super::v170_config::{allocated, events, sync_pages};
use super::*;
use crate::chain::ChainLeg;
use crate::fires::{self, CoSig, CoSigSig, Hop, Step, Strand};
use crate::platform::model::*;
use crate::venues::{AidolsPad, FactoryPad, TokenPad};
use ed25519_dalek::{Signer, SigningKey};
use near_sdk::json_types::Base64VecU8;
use near_sdk::serde_json::{self, json};

const RHEA: &str = "v2.ref-finance.near";
const DCL: &str = "dclv2.ref-labs.near";
const PLACH: &str = "dex.intear.near";
const ADAPTER: &str = "adapter.near";
const MEME: &str = "meme.near";
const WRAP: &str = "wrap.near";

fn adapter_account() -> TradingAccount {
    ctx("tt.near", 0, 10 * NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, 10 * NEAR, T0);
    let mut c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(5 * NEAR, 10 * NEAR),
        vec![
            Dex { id: a(RHEA), kind: DexKind::RheaClassic },
            Dex { id: a(DCL), kind: DexKind::RheaDcl },
            Dex { id: a(PLACH), kind: DexKind::Plach },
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

#[test]
fn p3_adapter_borsh_tags_and_json() {
    // DexKind tags 0..=7 unchanged; tag 8 is Adapter.
    let dtag = |k: DexKind| near_sdk::borsh::to_vec(&k).unwrap();
    assert_eq!(dtag(DexKind::RheaClassic), [0]);
    assert_eq!(dtag(DexKind::RheaDcl), [1]);
    assert_eq!(dtag(DexKind::Plach), [2]);
    assert_eq!(dtag(DexKind::ShardsToken), [3]);
    assert_eq!(dtag(DexKind::AidolsCurve(AidolsPad::Near)), [4, 0]);
    assert_eq!(dtag(DexKind::FactoryCurve(FactoryPad::VistaLaunch)), [5, 0]);
    assert_eq!(dtag(DexKind::TokenCurve(TokenPad::Npad)), [6, 6]);
    assert_eq!(dtag(DexKind::Kelytra), [7]);

    let adapter_kind: DexKind =
        serde_json::from_str("\"Adapter\"").expect("TA DexKind must deserialize \"Adapter\"");
    assert_eq!(dtag(adapter_kind), [8]);
    assert_eq!(near_sdk::borsh::from_slice::<DexKind>(&[8]).unwrap(), adapter_kind);
    assert_eq!(serde_json::to_string(&adapter_kind).unwrap(), "\"Adapter\"");

    // ChainLeg tags 0..=9 unchanged; tag 10 is AdapterSwap.
    let dummy_ft = ChainLeg::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(RHEA),
        amount: U128(1),
        msg: "{}".into(),
        gas: U64(50 * TGAS),
    };
    let dummy_dcl = ChainLeg::DclSwap { dex: a(DCL), pool_ids: vec!["p".into()], gas: U64(50 * TGAS) };
    assert_eq!(near_sdk::borsh::to_vec(&dummy_ft).unwrap()[0], 0);
    assert_eq!(near_sdk::borsh::to_vec(&dummy_dcl).unwrap()[0], 9);

    let leg: ChainLeg = serde_json::from_value(json!({
        "AdapterSwap": {"dex": ADAPTER, "route": "r-opaque", "gas": (120 * TGAS).to_string()}
    }))
    .expect("ChainLeg must deserialize AdapterSwap");
    assert_eq!(near_sdk::borsh::to_vec(&leg).unwrap()[0], 10);
}

#[test]
fn p3_adapter_overlay_sync_instant_chain_route_and_cosign() {
    let mut c = adapter_account();
    // Before overlay sync, adapter.near is not allowlisted.
    let adapter_msg = |tout: &str, min: u128, skip: Option<bool>, route: &str| {
        let mut v = json!({
            "token_out": tout,
            "min_out": min.to_string(),
            "recipient": me(),
            "route": route
        });
        if let Some(s) = skip {
            v["skip_unwrap_near"] = json!(s);
        }
        v.to_string()
    };

    // Onboard adapter.near purely via Factory 1.4.0 venues:0 overlay page + sync.
    let sk = SigningKey::from_bytes(&[9; 32]);
    let cosign_pk =
        format!("ed25519:{}", near_sdk::bs58::encode(sk.verifying_key().to_bytes()).into_string());
    let page_v0 = json!({
        "gen": 0,
        "entries": [{
            "id": ADAPTER,
            "idx": 0,
            "family": "Adapter",
            "orderable": true,
            "chain_leg": true,
            "relayer": true,
            "enabled": true,
            "max_gas_tgas": 250
        }]
    })
    .to_string();
    let cosign_sec =
        json!({"relayer": {"keys": [{"idx": 0, "key": cosign_pk}], "k": 1, "on": true}, "max_age": 20})
            .to_string();
    let raw = json!({
        "seq": "1",
        "restrict": [],
        "pages": {
            "venues:0": page_v0,
            "cosign": cosign_sec
        }
    })
    .to_string()
    .into_bytes();
    let asked = (1u32 << PG_OVERLAY) | (1u32 << PG_COSIGN);
    sync_pages(&mut c, &raw, asked, NEAR, T0 + 2);
    let ev = events("config_synced");
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["refused"], json!([]), "venues:0 Adapter overlay must apply cleanly: {}", ev[0]);

    // Effective venue spec + gas bounds.
    let adapter_family: DexKind = serde_json::from_str("\"Adapter\"").unwrap();
    let gb = gas_bounds(adapter_family);
    assert_eq!((gb.default, gb.floor, gb.ceiling), (250, 150, 265));
    let spec = VenueSpec::default_for(adapter_family, Some(0));
    assert!(spec.orderable && spec.chain_leg && spec.relayer && spec.enabled);
    assert_eq!(spec.max_gas_tgas, 250);
    assert!(spec.check().is_ok());
    assert!(!crate::venues::is_factory_entry(adapter_family));

    // msg::parse, pays_wnear, spend edge cases.
    let m_wnear = adapter_msg(WRAP, 50, Some(true), "r1");
    let m_native = adapter_msg(WRAP, 50, Some(false), "r1");
    let ctx_wrap = msg::Ctx { self_id: &me(), wrap: &a(WRAP), token_in: &a(MEME), referrer: &a("fees.near") };
    let parsed = msg::parse(adapter_family, &m_wnear, &ctx_wrap).unwrap();
    assert_eq!((parsed.out.as_str(), parsed.min_out, parsed.out_is_near), (WRAP, 50, true));
    assert!(msg::pays_wnear(adapter_family, &m_wnear, &a(WRAP)));
    assert!(!msg::pays_wnear(adapter_family, &m_native, &a(WRAP)));
    assert_eq!(msg::adapter_info(&m_wnear).unwrap(), (a(WRAP), "r1".to_string()));
    assert_eq!(msg::spend(adapter_family, &m_wnear, MEME, msg::Spend::Exact(100)), Ok(100));
    assert_eq!(msg::spend(adapter_family, &m_wnear, MEME, msg::Spend::AtMost(100)), Ok(100));
    assert_eq!(msg::spend(adapter_family, &m_wnear, MEME, msg::Spend::Measured), Ok(0));

    // Parser rejects unknown fields, bad recipient, min_out=0, token_out==token_in/self_id, bad referrer, >512 B route.
    assert_eq!(
        msg::parse(
            adapter_family,
            &json!({"token_out": WRAP, "min_out": "1", "recipient": me(), "route": "r", "extra": 1})
                .to_string(),
            &ctx_wrap
        ),
        Err(msg::E_BAD_MSG)
    );
    assert_eq!(
        msg::parse(
            adapter_family,
            &json!({"token_out": WRAP, "min_out": "0", "recipient": me(), "route": "r"}).to_string(),
            &ctx_wrap
        ),
        Err(msg::E_MIN_OUT)
    );
    assert_eq!(
        msg::parse(
            adapter_family,
            &json!({"token_out": WRAP, "min_out": "1", "recipient": "evil.near", "route": "r"}).to_string(),
            &ctx_wrap
        ),
        Err(msg::E_RECIPIENT)
    );
    assert_eq!(
        msg::parse(
            adapter_family,
            &json!({"token_out": MEME, "min_out": "1", "recipient": me(), "route": "r"}).to_string(),
            &ctx_wrap
        ),
        Err(msg::E_BAD_MSG)
    );
    assert_eq!(
        msg::parse(
            adapter_family,
            &json!({"token_out": me(), "min_out": "1", "recipient": me(), "route": "r"}).to_string(),
            &ctx_wrap
        ),
        Err(msg::E_BAD_MSG)
    );
    assert_eq!(
        msg::parse(
            adapter_family,
            &json!({"token_out": WRAP, "min_out": "1", "recipient": me(), "referrer": "evil.near", "route": "r"}).to_string(),
            &ctx_wrap
        ),
        Err(msg::E_REFERRER)
    );
    assert_eq!(
        msg::parse(adapter_family, &adapter_msg(WRAP, 1, None, &"a".repeat(513)), &ctx_wrap),
        Err(msg::E_BAD_MSG)
    );

    // (a) Instant trade via Op::FtTransferCall.
    let buy_msg = adapter_msg(MEME, 100, None, "buy-route");
    big_ctx(me().as_str(), T0 + 10);
    c.execute(
        vec![
            Op::NearDeposit { amount: U128(NEAR) },
            Op::StorageDeposit { token: a(MEME), amount: U128(0) },
            Op::FtTransferCall {
                token: a(WRAP),
                receiver_id: a(ADAPTER),
                amount: U128(NEAR),
                msg: buy_msg,
                gas: U64(150 * TGAS),
            },
        ],
        "adapter-instant-1".into(),
        U64(T0 + 60 * NS_PER_SEC),
        U128(3 * NEAR),
    );
    let rs = get_created_receipts();
    assert!(rs.iter().any(|r| r.receiver_id == a(WRAP)));
    // Settle instant swap to clear pending wrap lock before next trade.
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 11)
            .storage_usage(200_000)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(format!("\"{NEAR}\"").into_bytes())],
    );
    c.on_swap_settled(
        "adapter-instant-1".into(),
        U128(NEAR),
        U128(NEAR),
        U128(NEAR / 100),
        U64(D0),
        None,
        None,
        None,
        Some("wrap".into()),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    );

    // (b) Op::Chain with Adapter FtTransferCall as leg 1 (with Rhea as leg 2) and as leg 2 (with Rhea as leg 1),
    // and AdapterSwap refused in Op::Chain.
    let q_msg = adapter_msg("q.near", 200, Some(true), "leg1-r");
    let rhea_l2 = json!({"actions": [{"pool_id": 7, "token_in": "q.near", "token_out": WRAP, "min_amount_out": "300"}]}).to_string();
    let chain_l1: Op = serde_json::from_value(json!({
        "Chain": {
            "q": "q.near",
            "min_mid": "200",
            "max_mid": "1000",
            "min_final": "300",
            "leg1": {
                "FtTransferCall": {
                    "token": MEME,
                    "receiver_id": ADAPTER,
                    "amount": "1000",
                    "msg": q_msg,
                    "gas": (120 * TGAS).to_string()
                }
            },
            "leg2": {
                "FtTransferCall": {
                    "token": "q.near",
                    "receiver_id": RHEA,
                    "amount": "0",
                    "msg": rhea_l2,
                    "gas": (120 * TGAS).to_string()
                }
            }
        }
    }))
    .unwrap();
    let rhea_l1 = json!({"actions": [{"pool_id": 7, "token_in": MEME, "token_out": "q.near", "amount_in": "1000", "min_amount_out": "200"}]}).to_string();
    let out_msg = adapter_msg(WRAP, 300, Some(false), "leg2-r");
    let chain_l2: Op = serde_json::from_value(json!({
        "Chain": {
            "q": "q.near",
            "min_mid": "200",
            "max_mid": "1000",
            "min_final": "300",
            "leg1": {
                "FtTransferCall": {
                    "token": MEME,
                    "receiver_id": RHEA,
                    "amount": "1000",
                    "msg": rhea_l1,
                    "gas": (120 * TGAS).to_string()
                }
            },
            "leg2": {
                "FtTransferCall": {
                    "token": "q.near",
                    "receiver_id": ADAPTER,
                    "amount": "0",
                    "msg": out_msg,
                    "gas": (120 * TGAS).to_string()
                }
            }
        }
    }))
    .unwrap();
    let d = c.dispatch(T0 + 12);
    let e = crate::chain::Env {
        me: &me(),
        wrap: &a(WRAP),
        allow: &d,
        referrer: &a("fees.near"),
        fee_bps: 100,
        now_ns: T0 + 12,
    };
    let Op::Chain(ch1) = &chain_l1 else { unreachable!() };
    let Op::Chain(ch2) = &chain_l2 else { unreachable!() };
    assert_eq!(crate::chain::check_chain(&e, ch1, false, None).map(|_| ()), Ok(()));
    assert_eq!(crate::chain::check_chain(&e, ch2, false, None).map(|_| ()), Ok(()));
    assert!(fires::bound_of(&e, &chain_l1).is_some(), "Chain with Adapter leg 1 binds cosig");
    assert!(fires::bound_of(&e, &chain_l2).is_some(), "Chain with Adapter leg 2 binds cosig");

    let bad_chain: Op = serde_json::from_value(json!({
        "Chain": {
            "q": "q.near",
            "min_mid": "200",
            "max_mid": "1000",
            "min_final": "300",
            "leg1": {"AdapterSwap": {"dex": ADAPTER, "route": "r", "gas": (120 * TGAS).to_string()}},
            "leg2": {"FtTransferCall": {"token": "q.near", "receiver_id": ADAPTER, "amount": "0", "msg": out_msg, "gas": (120 * TGAS).to_string()}}
        }
    }))
    .unwrap();
    let Op::Chain(bad_ch) = &bad_chain else { unreachable!() };
    assert_eq!(crate::chain::check_chain(&e, bad_ch, false, None).unwrap_err(), crate::chain::E_CHAIN_LEG);

    // (c) Op::Route with ChainLeg::AdapterSwap lowers to FtTransferCall with skip_unwrap_near: false for wrap.near
    // and passes check_route (>= 2 legs: AdapterSwap split with DclSwap).
    let route_op: Op = serde_json::from_value(json!({
        "Route": {
            "token_in": MEME,
            "amount": "1000",
            "token_out": WRAP,
            "min_final": "400",
            "layers": [{
                "legs": [
                    {
                        "leg": {"AdapterSwap": {"dex": ADAPTER, "route": "route-opaque", "gas": (120 * TGAS).to_string()}},
                        "from": 0,
                        "to": 0,
                        "input": {"Exact": {"amount": "600", "min_out": "240"}}
                    },
                    {
                        "leg": {"DclSwap": {"dex": DCL, "pool_ids": ["meme.near|wrap.near|2000"], "gas": (80 * TGAS).to_string()}},
                        "from": 0,
                        "to": 0,
                        "input": {"Exact": {"amount": "400", "min_out": "160"}}
                    }
                ],
                "mids": []
            }]
        }
    }))
    .unwrap();
    let Op::Route(ro) = &route_op else { unreachable!() };
    let lowered =
        crate::chain::route::lower(&e, &ro.layers[0].legs[0].leg, true, &a(MEME), &a(WRAP), 600, 240)
            .unwrap();
    let ChainLeg::FtTransferCall { msg: lowered_msg, receiver_id, .. } = &lowered else {
        panic!("expected FtTransferCall, got {lowered:?}");
    };
    assert_eq!(receiver_id, &a(ADAPTER));
    assert!(!msg::pays_wnear(adapter_family, lowered_msg, &a(WRAP)), "sell to wrap unwraps NEAR");
    assert_eq!(msg::adapter_info(lowered_msg).unwrap(), (a(WRAP), "route-opaque".to_string()));
    assert_eq!(crate::chain::route::check_route(&e, ro).map(|_| ()), Ok(()));
    assert!(fires::leg_strands(&e, &ro.layers[0].legs[0].leg, 600).is_none());

    // (d) 24/7 co-signed limit order on Adapter binds dex + token_out + sha256(route).
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 20);
    let oid = c
        .place_order(
            a(MEME),
            a(WRAP),
            U128(1000),
            U128(50),
            r#"{"v":2,"k":"sl","l":[400,1000,2000]}"#.into(),
            U64(T0 + 3600 * NS_PER_SEC),
            vec![a(ADAPTER)],
        )
        .0;
    let route_s = "co-route-bytes";
    let sell_msg = adapter_msg(WRAP, 50, Some(true), route_s);
    let fire_op = Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(ADAPTER),
        amount: U128(1000),
        msg: sell_msg.clone(),
        gas: U64(150 * TGAS),
    };
    let d = c.dispatch(T0 + 21);
    let e = crate::chain::Env {
        me: &me(),
        wrap: &a(WRAP),
        allow: &d,
        referrer: &a("fees.near"),
        fee_bps: 100,
        now_ns: T0 + 21,
    };
    let expected_pool = format!("wrap.near|{}", owner_auth::hex(&env::sha256_array(route_s.as_bytes())));
    let bound = fires::bound_of(&e, &fire_op).expect("bound_of Adapter");
    assert_eq!(bound.min_out, 50);
    assert_eq!(
        bound.path,
        vec![Strand {
            amount_in: U128(1000),
            hops: vec![Hop { venue: ADAPTER.to_string(), pool: expected_pool.clone() }],
        }]
    );

    // Real co-signed execute_order accepts valid bound and rejects tampered route hash.
    let sign_cosig = |pool: &str| {
        let fields = fires::CoSigFields {
            nonce: 0,
            min_out_final: U128(50),
            path: vec![Strand {
                amount_in: U128(1000),
                hops: vec![Hop { venue: ADAPTER.to_string(), pool: pool.to_string() }],
            }],
            chain_mid: None,
            step: Some(Step::N(1)),
            width_bps: Some(400),
            route: None,
        };
        let msg = fires::cosig_msg(me().as_str(), oid, fires::revision(oid), 1000, &fields);
        CoSig {
            h: 1000,
            fields,
            sigs: vec![CoSigSig {
                key_index: 0,
                sig: Base64VecU8(sk.sign(&msg).to_bytes().to_vec()),
                pk: None,
            }],
        }
    };
    let fire_ctx = || {
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .signer_account_pk(auto_pk())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 22)
            .block_height(1005)
            .storage_usage(200_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build()
    };
    let snap = near_sdk::mock::with_mocked_blockchain(|b| b.take_storage());
    env::set_blockchain_interface(near_sdk::MockedBlockchain::new(
        fire_ctx(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        vec![],
        snap.clone(),
        Default::default(),
        None,
    ));
    let wrong_sig = sign_cosig(&format!("wrap.near|{}", "00".repeat(32)));
    let fire_ops = vec![fire_op];
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.execute_order(U64(oid), fire_ops.clone(), Some(wrong_sig), rev(U64(oid)));
    }));
    assert_eq!(err, "E_COSIG_MISMATCH");

    env::set_blockchain_interface(near_sdk::MockedBlockchain::new(
        fire_ctx(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        vec![],
        snap,
        Default::default(),
        None,
    ));
    c.execute_order(U64(oid), fire_ops, Some(sign_cosig(&expected_pool)), rev(U64(oid)));
    assert!(c.get_order(U64(oid)).unwrap().pending);
}
