//! TA 1.7.0 C70-50 (`owner_close_account`, `OwnerOp::Close`, `Px.sync_paid_bytes`):
//! unit + property proofs for close entry checks, `E_CLOSING`, 6 close phases, shell end, abort,
//! and `sync_paid_bytes` tracking.
use super::v170_config::{allocated, cfg_read, sync_ctx, synced};
use super::v170_frozen::outcome;
use super::*;
use crate::platform::model::*;
use crate::platform::records::*;
use crate::platform::{self};
use near_sdk::serde_json::{json, Value};

#[test]
fn c70_50_sync_paid_bytes_layout_and_tracking() {
    let px = Px::empty(123);
    assert_eq!(px.sync_paid_bytes, 0);
    assert_eq!(px.reserved.len(), 3);
    assert_eq!(near_sdk::borsh::to_vec(&px).unwrap().len(), PX_BYTES);

    let mut c = new_account();
    allocated();
    assert_eq!(platform::load().px.unwrap().sync_paid_bytes, 0);

    // Grow platform rows via sync_platform_config deposit -> sync_paid_bytes rises by exact bytes added
    let entries: Vec<Value> =
        (0..4).map(|i| json!({"id": format!("new{i}.near"), "idx": i, "family": "RheaClassic"})).collect();
    let asked = 1u32 << PG_OVERLAY;
    let raw = cfg_read(2, &json!({"venues": entries}), json!([]), 0, asked);
    sync_ctx(T0);
    let storage0 = env::storage_usage();
    c.apply_platform_pages(&raw, asked, NEAR);
    let _ = synced();
    let grown_bytes = env::storage_usage().saturating_sub(storage0) as u32;
    assert!(grown_bytes > 0);
    assert_eq!(platform::load().px.unwrap().sync_paid_bytes, grown_bytes);

    // An in-place sync preserves sync_paid_bytes across machine::run's Px rebuild
    let r = json!([{"at": "10", "features": {"bit": 1, "on": false}}]);
    let raw_restr = cfg_read(3, &json!({}), r.clone(), 0, 0);
    sync_ctx(T0 + 1);
    c.apply_platform_pages(&raw_restr, 0, 0);
    assert_eq!(platform::load().px.unwrap().sync_paid_bytes, grown_bytes);

    // Dropping the rows frees platform storage; sync_paid_bytes lowers (and floors at 0)
    let raw_drop = cfg_read(4, &json!({"venues": []}), r, 0, asked);
    sync_ctx(T0 + 2);
    c.apply_platform_pages(&raw_drop, asked, 0);
    let freed_after = platform::load().px.unwrap().sync_paid_bytes;
    assert!(freed_after < grown_bytes, "expected lowered sync_paid_bytes from {grown_bytes}, got {freed_after}");
    assert_eq!(platform::load().px.unwrap().platform_paid, 18 * NEAR / 1_000);
}

#[test]
fn c70_50_sync_paid_bytes_ignores_owner_records_and_tracks_seed() {
    let mut c = new_account();
    allocated();
    // Grow sync_paid_bytes via a venue row + consent-free sync
    let entries = vec![json!({"id": "new0.near", "idx": 0, "family": "RheaClassic"})];
    let asked = 1u32 << PG_OVERLAY;
    sync_ctx(T0);
    c.apply_platform_pages(&cfg_read(2, &json!({"venues": entries}), json!([]), 0, asked), asked, NEAR);
    let paid1 = platform::load().px.unwrap().sync_paid_bytes;
    assert!(paid1 > 0);

    // Owner stores consent in `oa` (owner-paid); when sync consumes & frees `oa`, sync_paid_bytes must NOT decrease
    let rel = json!({"keys": [{"idx": 40, "key": super::v170_config::key(1)}]});
    let h = super::v170_config::page_hash(&json!({"relayer": rel}), "relayer:0");
    platform::store_consent(Consent { section: PG_RELAYER, hash: h, explicit: true, clear_oneclick: false });
    let rel_raw = cfg_read(3, &json!({"relayer": rel}), json!([]), 0, 1 << PG_RELAYER);
    sync_ctx(T0 + 1);
    c.apply_platform_pages(&rel_raw, 1 << PG_RELAYER, NEAR);
    let paid2 = platform::load().px.unwrap().sync_paid_bytes;
    assert!(paid2 >= paid1, "freeing owner consent must never reduce sync_paid_bytes ({paid1} -> {paid2})");

    // Pre-1.7.0 relayer key without `rl` entry gets seeded during sync: rl growth raises sync_paid_bytes
    let pk: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();
    let old_rl = platform::roles::stored();
    assert_eq!(old_rl.rl().roles.iter().flat_map(|x| &x.keys).count(), 0);
    let mut rk = crate::relayer_keys_or_empty();
    rk.push(pk.clone());
    crate::save_relayer_keys(&rk);
    let before_seed = platform::load().px.unwrap().sync_paid_bytes;
    let raw_seed = cfg_read(4, &json!({}), json!([]), 0, 0);
    sync_ctx(T0 + 2);
    let rl_before = env::storage_usage();
    c.apply_platform_pages(&raw_seed, 0, NEAR);
    let seed_bytes = env::storage_usage().saturating_sub(rl_before) as u32;
    assert!(seed_bytes > 0);
    assert_eq!(platform::load().px.unwrap().sync_paid_bytes, before_seed + seed_bytes);
}

#[test]
fn c70_50_init_config_keeps_sync_paid_bytes_zero() {
    let mut c = new_account();
    let paid = 25 * NEAR / 1_000;
    platform::allocate_fresh(100, paid);
    let entries = vec![json!({"id": "init0.near", "idx": 0, "family": "RheaClassic"})];
    let raw = cfg_read(1, &json!({"venues": entries}), json!([]), 0, ALL_PAGES);
    sync_ctx(T0);
    c.apply_config_init(&raw, paid);
    let px = platform::load().px.unwrap();
    assert_eq!(px.platform_paid, paid);
    assert_eq!(px.sync_paid_bytes, 0, "init bytes belong to platform_paid, never sync_paid_bytes");
}

#[test]
fn c70_50_close_entry_guards_and_e_closing() {
    let mut c = new_account();
    ctx("stranger.near", 1, 10 * NEAR, T0);
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_NOT_OWNER");

    ctx("owner.near", 0, 10 * NEAR, T0);
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_ONE_YOCTO");

    ctx("owner.near", 1, 10 * NEAR, T0);
    assert_eq!(outcome(|| c.owner_close_account(Some(me()), None, None, None)), "E_BAD_OP");
    assert_eq!(outcome(|| c.owner_close_account(Some(a("intents.near")), None, None, None)), "E_BAD_OP");
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, Some(true))), "E_NOT_CLOSING");

    c.owner_close_account(None, None, None, None);
    assert!(crate::close::is_closing());

    // While closing, state-growing / work-adding doors refuse E_CLOSING
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    assert_eq!(
        outcome(|| c.execute(vec![Op::NearDeposit { amount: U128(1) }], "x1".into(), U64(T0 + 60 * NS_PER_SEC), U128(NEAR))),
        "E_CLOSING"
    );
    ctx("someone.near", NEAR, 10 * NEAR, T0 + 1);
    assert_eq!(outcome(|| c.sync_platform_config()), "E_CLOSING");
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    assert_eq!(outcome(|| c.owner_upgrade([1u8; 32].into())), "E_CLOSING");

    // Abort (Q5) lifts E_CLOSING cleanly
    c.owner_close_account(None, None, None, Some(true));
    assert!(!crate::close::is_closing());
}

#[test]
fn c70_50_entry_rules_refused_and_open_doors_plus_migrate() {
    let mut c = new_account();
    let pk_dev: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();
    let pk_rel: PublicKey = "ed25519:5cK9xV3mH7Q4L2nW8P1rT6yZ9A3B5C7D8E9F1G2H3J4K".parse().unwrap();
    let tok = a("ft1.near");
    let now = T0;

    // 1. Entry guards: gas, in-flight, auto applying, installing automation, held/live route, locks
    ctx("owner.near", 1, 10 * NEAR, now);
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(30))
        .build());
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_GAS");

    ctx("owner.near", 1, 10 * NEAR, now);
    // In-flight mark
    crate::upgrade::mark_in_flight(100);
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_IN_FLIGHT");
    env::storage_remove(crate::upgrade::K_IN_FLIGHT);

    // Auto-upgrade applying mark
    env::storage_write(
        crate::upgrade::K_APPLYING,
        &near_sdk::borsh::to_vec(&([1u8; 32], env::block_height() + 5)).unwrap(),
    );
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_AUTO_APPLYING");
    env::storage_remove(crate::upgrade::K_APPLYING);

    // Installing automation key
    env::storage_write(crate::K_INSTALLING, &near_sdk::borsh::to_vec(&pk_rel).unwrap());
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_AUTOMATION_BUSY");
    env::storage_remove(crate::K_INSTALLING);

    // Active lock on wrap / measure / named FT / named intents nep141
    crate::chain::lock(tok.as_str(), "h1");
    assert_eq!(
        outcome(|| c.owner_close_account(None, Some(vec![crate::close::CloseAsset::Ft(tok.clone())]), None, None)),
        "E_Q_BUSY"
    );
    assert_eq!(
        outcome(|| c.owner_close_account(
            None,
            Some(vec![crate::close::CloseAsset::Intents(format!("nep141:{tok}"))]),
            None,
            None
        )),
        "E_Q_BUSY"
    );
    crate::chain::unlock(tok.as_str(), "h1");

    crate::chain::lock(crate::unwrap::K_MEASURE, "h2");
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_Q_BUSY");
    crate::chain::unlock(crate::unwrap::K_MEASURE, "h2");

    // Signer-kind owner cannot pass itself as beneficiary (home is intents, not NEAR account)
    let ed_owner = a(&"a".repeat(64));
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("tt.near"))
        .signer_account_id(a("tt.near"))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .storage_usage(100_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    let mut c_sol = TradingAccount::init(
        ed_owner.clone(),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![],
        a("wrap.near"),
        None,
        Some(owner_auth::OwnerAuthInit {
            kind: owner_auth::OwnerKind::Ed25519,
            home: owner_auth::Home::Solana,
        }),
        None,
    );
    ctx(ed_owner.as_str(), 1, 10 * NEAR, now);
    assert_eq!(
        outcome(|| c_sol.owner_close_account(Some(ed_owner.clone()), None, None, None)),
        "E_BAD_OP"
    );
    // Reset clean Named NEAR-wallet account and enter closing cleanly (after placing an open order to test cancel_order open)
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, now);
    let oid = c.place_order(a("wrap.near"), tok.clone(), U128(NEAR), U128(100), "m".into(), U64(now + 60 * NS_PER_SEC), vec![a("v2.ref-finance.near")]);
    // Prepend 80 dummy order ids so page 1 cancels those 80 and keeps `oid` open while closing
    let mut idx = crate::order_index();
    let mut dummy_idx: Vec<(u64, u64)> = (1000..1080u64).map(|i| (i, now + 60 * NS_PER_SEC)).collect();
    dummy_idx.append(&mut idx);
    crate::set_order_index(&dummy_idx);

    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now + 1)
        .storage_usage(100_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    c.owner_close_account(Some(a("other.near")), None, None, None);
    assert!(crate::close::is_closing());

    // Refused doors while closing (`E_CLOSING`)
    ctx(me().as_str(), 0, 10 * NEAR, now + 2);
    assert_eq!(
        outcome(|| c.execute(
            vec![Op::IntentsConvert {
                token_id: "nep141:wrap.near".into(),
                amount: U128(1),
                signed_quote: "{}".into(),
                signature: "ed25519:x".into(),
            }],
            "x_ic".into(),
            U64(now + 60 * NS_PER_SEC),
            U128(NEAR)
        )),
        "E_CLOSING"
    );
    assert_eq!(
        outcome(|| c.execute_order(oid, vec![], None, Some(U64(0)))),
        "E_CLOSING"
    );
    assert_eq!(
        outcome(|| {
            c.place_order(a("wrap.near"), tok.clone(), U128(NEAR), U128(100), "m".into(), U64(now + 60 * NS_PER_SEC), vec![a("v2.ref-finance.near")]);
        }),
        "E_CLOSING"
    );
    assert_eq!(outcome(|| c.withdraw_to_owner(None, U128(1))), "E_CLOSING");
    assert_eq!(outcome(|| c.withdraw_from_intents(tok.clone(), U128(1))), "E_CLOSING");
    assert_eq!(
        outcome(|| c.withdraw_cross_chain(1, tok.clone(), U128(1), "q".into(), "s".into(), "c1".into(), U64(now + 10))),
        "E_CLOSING"
    );

    ctx("stranger.near", NEAR, 10 * NEAR, now + 2);
    assert_eq!(outcome(|| c.schedule_auto_upgrade()), "E_CLOSING");
    assert_eq!(outcome(|| c.apply_auto_upgrade()), "E_CLOSING");
    assert_eq!(outcome(|| c.request_allocation()), "E_CLOSING");
    assert_eq!(outcome(|| c.receive_allocation()), "E_CLOSING");

    ctx("owner.near", 1, 10 * NEAR, now + 2);
    assert_eq!(outcome(|| c.owner_add_key(pk_dev.clone(), KeyKind::FunctionCall)), "E_CLOSING");
    assert_eq!(outcome(|| c.owner_switch_keys(vec![pk_dev.clone()], vec![])), "E_CLOSING");
    assert_eq!(outcome(|| c.owner_set_caps(Caps { max_trade_yocto: U128(NEAR), daily_cap_yocto: U128(NEAR) })), "E_CLOSING");
    assert_eq!(outcome(|| c.owner_set_automation_key(pk_rel.clone(), U128(NEAR), None, None)), "E_CLOSING");
    assert_eq!(outcome(|| c.owner_set_relayer_allowance(U128(NEAR))), "E_CLOSING");
    assert_eq!(
        outcome(|| {
            c.owner_add_withdraw_destination("l".into(), "NEAR".into(), "a.near".into(), "near".into());
        }),
        "E_CLOSING"
    );
    assert_eq!(outcome(|| c.owner_set_route_terms(Some(30), None)), "E_CLOSING");
    assert_eq!(outcome(|| c.owner_set_withdraw_cap(Some(U128(NEAR)), None)), "E_CLOSING");
    assert_eq!(outcome(|| c.owner_approve_builder(a("b.near"), 10)), "E_CLOSING");
    assert_eq!(outcome(|| c.owner_set_auto_upgrade(true)), "E_CLOSING");
    assert_eq!(outcome(|| c.owner_set_signed_enabled(true)), "E_CLOSING");
    assert_eq!(outcome(|| c.owner_rotate_salt()), "E_CLOSING");

    // Rule 4 OPEN doors remain permitted while closing: cancel_order, owner_withdraw*, owner_call, retry_dead_keys, ft_on_transfer, migrate
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now + 2)
        .storage_usage(100_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    c.cancel_order(oid);
    assert!(c.get_orders().is_empty());
    assert_eq!(c.ft_on_transfer(a("s.near"), U128(10), "m".into()), U128(0));

    ctx("owner.near", 1, 10 * NEAR, now + 2);
    c.owner_withdraw(None, U128(1), a("owner.near"));
    c.owner_call(a("other.near"), "ping".into(), "{}".into(), U128(0), U64(5 * 1_000_000_000_000));

    // Rule 6.5: migrate preserves `cz` and does NOT re-create `px` when closing
    env::storage_remove(K_PX);
    env::state_write(&c);
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now + 2)
        .storage_usage(100_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    let c = TradingAccount::migrate();
    assert!(crate::close::is_closing());
    assert!(!env::storage_has_key(K_PX));
    let _ = c;
}

#[test]
fn c70_50_signed_owner_close_op_solo_summary_check_and_auth_kinds() {
    use owner_auth::testkit::{BodySpec, Signer};
    use owner_auth::{self as oa, OwnerAuthInit, Standard};

    let signer = Signer::ed25519("close7");
    let owner_id = a(&signer.owner_id());
    let ta_id = a("0123456789abcdef.factory.near");

    let setup_ta = |account: &AccountId| {
        testing_env!(VMContextBuilder::new()
            .current_account_id(account.clone())
            .predecessor_account_id(a("factory.near"))
            .signer_account_id(a("factory.near"))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
        near_sdk::mock::with_mocked_blockchain(|b| {
            b.take_storage();
        });
        testing_env!(VMContextBuilder::new()
            .current_account_id(account.clone())
            .predecessor_account_id(a("factory.near"))
            .signer_account_id(a("factory.near"))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
        TradingAccount::init(
            owner_id.clone(),
            FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
            Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
            vec![],
            a("wrap.near"),
            None,
            Some(OwnerAuthInit {
                kind: signer.kind(),
                home: owner_auth::Home::Solana,
            }),
            None,
        )
    };

    let mut c = setup_ta(&ta_id);
    let salt = crate::owner::owner_auth(&owner_id).salt;
    let dl = (T0 + 60 * NS_PER_SEC) / 1_000_000 * 1_000_000;
    let sign_json = |items_json: &str, rnd: u8| {
        signer.sign_ops(
            Standard::Nep413,
            &BodySpec {
                signer_id: owner_id.to_string(),
                verifying_contract: ta_id.to_string(),
                deadline_ns: dl,
                nonce: oa::versioned_nonce(salt, dl, [rnd; 15]),
                items_json: items_json.into(),
            },
        )
    };

    // Alone rule: mixing Close with another OwnerOp OR with Accept refuses E_OPS
    testing_env!(VMContextBuilder::new()
        .current_account_id(ta_id.clone())
        .predecessor_account_id(a("relayer.near"))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    let mixed = sign_json(r#"[{"op":"close"},{"op":"rotate_salt"}]"#, 1);
    assert_eq!(outcome(|| c.owner_signed(mixed)), "E_OPS");
    let h = format!("\"{}\"", near_sdk::bs58::encode(&env::sha256(b"x")).into_string());
    let with_acc = sign_json(&format!(r#"[{{"op":"close"}},{{"op":"accept","section":"relayer","hash":{h}}}]"#), 2);
    assert_eq!(outcome(|| c.owner_signed(with_acc)), "E_OPS");

    // owner_signed_check verifies summary without mutating state
    let p_shell = sign_json(
        r#"[{"op":"close","assets":[{"ft":"usdc.near"},{"intents":"nep141:eth.omft.near"}]}]"#,
        3,
    );
    let chk = c.owner_signed_check(p_shell.clone());
    assert_eq!(chk.ops.len(), 1);
    assert!(chk.ops[0].contains("close beneficiary default"), "{}", chk.ops[0]);
    assert!(chk.ops[0].contains("ft:usdc.near,intents:nep141:eth.omft.near"), "{}", chk.ops[0]);
    assert!(!chk.ops[0].contains("deletes_account"), "{}", chk.ops[0]);
    assert!(!crate::close::is_closing());

    // Execute signed Close (signer-kind default beneficiary = None -> shell path)
    c.owner_signed(p_shell);
    let cz = crate::close::load_close().unwrap();
    assert_eq!(cz.beneficiary, None);
    assert_eq!(cz.phase, crate::close::ClosePhase::Assets); // 0 orders, 0 keys -> fast-forwarded to Assets!

    // Signed Close with explicit beneficiary sets deletes_account in summary & resumes
    let p_del = sign_json(r#"[{"op":"close","beneficiary":"alice.near"}]"#, 4);
    let chk2 = c.owner_signed_check(p_del.clone());
    assert!(chk2.ops[0].contains("beneficiary alice.near") && chk2.ops[0].contains("deletes_account"));
    c.owner_signed(p_del);
    assert_eq!(crate::close::load_close().unwrap().beneficiary, Some(a("alice.near")));

    // Signed Abort lifts closing & logs close abort summary
    let p_abort = sign_json(r#"[{"op":"close","abort":true}]"#, 5);
    let chk3 = c.owner_signed_check(p_abort.clone());
    assert_eq!(chk3.ops[0], "close abort");
    c.owner_signed(p_abort);
    assert!(!crate::close::is_closing());
}

#[test]
fn c70_50_phase2_settle_orders_paging_undeletable_gas_key_and_abort_q5() {
    let mut c = new_account();
    let gas_pk: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();
    let dev_pk: PublicKey = "ed25519:5cK9xV3mH7Q4L2nW8P1rT6yZ9A3B5C7D8E9F1G2H3J4K".parse().unwrap();

    // Seed 160 open orders (> 2 pages of CLOSE_ORDERS_PAGE = 80) + gas key
    ctx(me().as_str(), 0, 20 * NEAR, T0);
    c.caps = Caps { max_trade_yocto: U128(5 * NEAR), daily_cap_yocto: U128(50 * NEAR) };
    let mut idx = vec![];
    for id in 1..=160u64 {
        let ord = Order {
            token_in: a("wrap.near"),
            token_out: a("meme.near"),
            amount_in: U128(1000),
            min_out: U128(1),
            trigger_meta: "m".into(),
            expires_at_ns: U64(T0 + 60 * NS_PER_SEC),
            dexes: vec![a("v2.ref-finance.near")],
            pending: false,
        };
        env::storage_write(&crate::order_key(id), &near_sdk::borsh::to_vec(&ord).unwrap());
        idx.push((id, T0 + 60 * NS_PER_SEC));
    }
    crate::set_order_index(&idx);
    env::storage_write(crate::K_ORDER_NEXT, &161u64.to_le_bytes());

    crate::save_relayer_keys(std::slice::from_ref(&gas_pk));
    env::storage_write(crate::K_AUTOMATION, &near_sdk::borsh::to_vec(&gas_pk).unwrap());
    env::storage_write(
        crate::K_GAS_KEYS,
        &near_sdk::borsh::to_vec(&(1u8, vec![(0u8, gas_pk.clone(), 4u32)])).unwrap(),
    );

    let owner_ctx = |ts: u64| {
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("owner.near"))
            .signer_account_id(a("owner.near"))
            .attached_deposit(NearToken::from_yoctonear(1))
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(ts)
            .storage_usage(200_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
    };

    // Call 1: deletes 80 orders, <= 80 logs (< 100 NEAR cap), stays in Settle
    owner_ctx(T0);
    c.owner_close_account(Some(a("alice.near")), None, Some(vec![dev_pk.clone()]), None);
    let logs1 = get_logs().into_iter().filter(|l| l.contains("order_cancelled")).count();
    assert_eq!(logs1, crate::close::CLOSE_ORDERS_PAGE);
    assert_eq!(crate::order_index().len(), 80);
    assert!(!crate::close::load_close().unwrap().settled_orders);

    // Call 2: finishes remaining 80 orders, revokes automation (`ak` removed), schedules DeleteKey (`on_close_keys`)
    owner_ctx(T0 + 1);
    c.owner_close_account(None, None, None, None);
    assert_eq!(crate::order_index().len(), 0);
    assert!(!env::storage_has_key(crate::K_AUTOMATION));
    assert!(crate::close::load_close().unwrap().settled_orders);
    let cb = super::v170_frozen::self_calls();
    assert_eq!(cb[0].0, "on_close_keys");

    // Simulate DeleteKey failure on >1 N gas key and success on device key
    super::v170_frozen::cbs(vec![PromiseResult::Failed, PromiseResult::Successful(vec![])], 20 * NEAR, T0 + 2);
    c.on_close_keys(vec![gas_pk.clone()], vec![dev_pk]);
    let cz = crate::close::load_close().unwrap();
    assert!(cz.undeletable);
    assert_eq!(cz.undeletable_relayers, vec![gas_pk.clone()]);
    assert_eq!(cz.phase, crate::close::ClosePhase::Assets);
    assert!(get_logs().iter().any(|l| l.contains("\"close_stopped\"") && l.contains("\"undeletable\"")));

    // Skip Phase 3 (0 assets, wnear & venues mocked done) and run Phase 4 (State clears ar/rl)
    let mut cz2 = cz;
    cz2.venues_done = true;
    cz2.wnear_done = true;
    cz2.phase = crate::close::ClosePhase::State;
    env::storage_write(crate::close::K_CLOSE, &near_sdk::borsh::to_vec(&cz2).unwrap());
    for i in 0..4u64 {
        if crate::close::load_close().unwrap().phase != crate::close::ClosePhase::State {
            break;
        }
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(a("owner.near"))
            .signer_account_id(a("owner.near"))
            .attached_deposit(NearToken::from_yoctonear(1))
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 3 + i)
            .storage_usage(5_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
        c.owner_close_account(None, None, None, None);
    }
    assert!(crate::relayer_keys_or_empty().is_empty(), "ar cleared during State");

    // BUG-1: State auto-chained into Factory (`state_stage == 4`), so abort while `on_account_closed`
    // is in flight MUST be refused (`E_CLOSING`) until `on_close_factory` settles into `Leave`.
    owner_ctx(T0 + 4);
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        c.owner_close_account(None, None, None, Some(true));
    }))
    .is_err());
    super::v170_frozen::cbs(vec![PromiseResult::Successful(vec![])], 20 * NEAR, T0 + 4);
    c.on_close_factory(None, U128(0));
    assert_eq!(crate::close::load_close().unwrap().phase, crate::close::ClosePhase::Leave);

    // Q5 Abort in Leave restores undeletable_relayers into ar & rl with F_RETIRED | F_DEAD
    owner_ctx(T0 + 5);
    c.owner_close_account(None, None, None, Some(true));
    assert!(!crate::close::is_closing());
    assert_eq!(crate::relayer_keys_or_empty(), vec![gas_pk.clone()]);
    let rl_after = crate::platform::roles::load_rl();
    let fl = rl_after
        .roles
        .iter()
        .flat_map(|r| r.keys.iter())
        .find(|rk| rk.key == gas_pk)
        .unwrap()
        .flags;
    assert_ne!(fl & crate::platform::roles::F_DEAD, 0);
    assert_ne!(fl & crate::platform::roles::F_RETIRED, 0);
}

#[test]
fn c70_50_phase4_state_phase5_factory_and_phase6_leave_matrix() {
    let mut c = new_account();
    allocated();
    // Raise sync_paid_bytes so Factory hook test exercises platform_paid + sync_paid_bytes
    let entries = vec![json!({"id": "new0.near", "idx": 0, "family": "RheaClassic"})];
    let asked = 1u32 << PG_OVERLAY;
    sync_ctx(T0);
    c.apply_platform_pages(&cfg_read(2, &json!({"venues": entries}), json!([]), 0, asked), asked, NEAR);
    let px_before = platform::load().px.unwrap();
    assert!(px_before.sync_paid_bytes > 0);

    // Dirty every non-kept storage bucket: seen_orders, routes, continuations, escrow, locks, dests, quotes, builders, fb, unwrap
    c.seen_orders.0.push(("coid1".into(), T0 + 10));
    c.day.spent_yocto = 12345;
    env::storage_write(crate::unwrap::K_UNWRAP_PENDING, &1u128.to_le_bytes());
    env::storage_write(crate::fires::K_FB, &5u32.to_le_bytes());
    env::storage_write(crate::builder::K_BUILDERS, b"stub");
    env::storage_write(crate::intents::K_DESTS, b"stub");
    env::storage_write(crate::intents::K_ONECLICK, b"stub");
    env::storage_write(crate::intents::K_WITHDRAW_CAP, b"stub");
    env::storage_write(crate::intents::K_WITHDRAW_DAY, b"stub");
    env::storage_write(crate::intents::K_WITHDRAW_CAP_USD, b"stub");
    env::storage_write(crate::intents::K_OWNER_QUOTES, &near_sdk::borsh::to_vec(&vec![([9u8; 32], T0 + 100)]).unwrap());
    env::storage_write(b"gf", b"old");

    // Start close at Phase 4 State (`F1` check: first verify oversized state stops `state_too_large`)
    let init_cz = crate::close::CloseState {
        v: 1,
        beneficiary: Some(a("alice.near")),
        phase: crate::close::ClosePhase::State,
        assets: vec![],
        spec_assets: vec![],
        keys: vec![],
        spec_keys: vec![],
        settled_orders: true,
        venues_done: true,
        wnear_done: true,
        state_stage: 0,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 100,
        resync_required: false,
    };
    env::storage_write(crate::close::K_CLOSE, &near_sdk::borsh::to_vec(&init_cz).unwrap());

    // Simulate oversized state (> 9,000 + px_bytes): State refuses to advance
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 5)
        .block_height(101)
        .storage_usage(12_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    c.owner_close_account(None, None, None, None);
    assert_eq!(crate::close::load_close().unwrap().phase, crate::close::ClosePhase::State);
    assert!(get_logs().iter().any(|l| l.contains("state_too_large")));

    // Now under normal storage_usage: State clears non-kept keys, carries forward withdraw_pending_until_ns = T0 + 100,
    // removes px on Factory dispatch, attaches platform_paid + sync_paid_bytes * byte_cost
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 5)
        .block_height(102)
        .storage_usage(5_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    c.owner_close_account(None, None, None, None);
    assert!(c.seen_orders.0.is_empty());
    assert_eq!(c.day.spent_yocto, 0);
    for k in [
        crate::unwrap::K_UNWRAP_PENDING,
        crate::fires::K_FB,
        crate::builder::K_BUILDERS,
        crate::intents::K_DESTS,
        crate::intents::K_ONECLICK,
        crate::intents::K_WITHDRAW_CAP,
        crate::intents::K_WITHDRAW_DAY,
        crate::intents::K_WITHDRAW_CAP_USD,
        crate::intents::K_OWNER_QUOTES,
        platform::records::K_PC,
        platform::roles::K_RL,
        b"gf".as_slice(),
    ] {
        assert!(!env::storage_has_key(k), "key {:?} should be wiped", String::from_utf8_lossy(k));
    }
    // NV-05: `px` stays intact during dispatch to `on_account_closed` (removed only on `ok == true`)
    assert!(env::storage_has_key(K_PX));
    assert_eq!(crate::close::load_close().unwrap().phase, crate::close::ClosePhase::Factory);
    assert_eq!(crate::close::load_close().unwrap().withdraw_pending_until_ns, T0 + 100);
    let expected_attach = px_before.platform_paid
        + u128::from(px_before.sync_paid_bytes) * env::storage_byte_cost().as_yoctonear();

    // Simulate Factory hook failure (e.g. factory 1.3.0): px stays intact with zero storage-growing writes!
    super::v170_frozen::cbs(vec![PromiseResult::Failed], 10 * NEAR, T0 + 6);
    c.on_close_factory(Some(near_sdk::borsh::to_vec(&px_before).unwrap()), U128(expected_attach));
    assert_eq!(crate::close::load_close().unwrap().phase, crate::close::ClosePhase::Factory);
    assert_eq!(platform::load().px.unwrap(), px_before);
    assert!(get_logs().iter().any(|l| l.contains("factory_failed")));

    // Now succeed Factory hook -> `K_PX` removed and phase advances to Leave
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(500_000)
            .block_timestamp(T0 + 7)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(vec![])]
    );
    c.on_close_factory(Some(near_sdk::borsh::to_vec(&px_before).unwrap()), U128(expected_attach));
    assert!(!env::storage_has_key(K_PX));
    let cz_l = crate::close::load_close().unwrap();
    assert_eq!(cz_l.phase, crate::close::ClosePhase::Leave);

    // Phase 6 checks Q7 `E_CLOSE_WITHDRAW_PENDING` while T0 + 50 <= T0 + 100
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 50)
        .block_height(cz_l.last_move_height + crate::close::CLOSE_SETTLE_BLOCKS)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_CLOSE_WITHDRAW_PENDING");

    // Once past withdraw_pending_until_ns, Q6 `E_CLOSE_SETTLING` blocks inside settle window (< last_move_height + 10)
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 200)
        .block_height(cz_l.last_move_height + crate::close::CLOSE_SETTLE_BLOCKS - 1)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    assert_eq!(outcome(|| c.owner_close_account(None, None, None, None)), "E_CLOSE_SETTLING");

    // At T0 + 200 and height >= last_move_height + 10 -> schedules probe Transfer(liq) + on_close_probe
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(T0 + 200)
        .block_height(cz_l.last_move_height + crate::close::CLOSE_SETTLE_BLOCKS)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    c.owner_close_account(None, None, None, None);
    let receipts = get_created_receipts();
    assert!(receipts.iter().any(|r| r.receiver_id == a("alice.near")
        && r.actions.iter().any(|act| matches!(act, MockAction::Transfer { .. }))));

    // Probe fail: beneficiary_missing, no DeleteAccount scheduled
    super::v170_frozen::cbs(vec![PromiseResult::Failed], 10 * NEAR, T0 + 201);
    c.on_close_probe(a("alice.near"), U128(9 * NEAR));
    assert!(!get_created_receipts().iter().any(|r| r.actions.iter().any(|act| matches!(act, MockAction::DeleteAccount { .. }))));
    assert!(get_logs().iter().any(|l| l.contains("beneficiary_missing")));

    // Probe success: schedules DeleteAccount(alice.near) on own batch
    super::v170_frozen::cbs(vec![PromiseResult::Successful(vec![])], 100_000, T0 + 202);
    c.on_close_probe(a("alice.near"), U128(9 * NEAR));
    assert!(get_created_receipts().iter().any(|r| r.receiver_id == me()
        && r.actions.iter().any(|act| matches!(act, MockAction::DeleteAccount { beneficiary_id, .. } if beneficiary_id == &a("alice.near")))));
}

#[test]
fn c70_50_phase3_assets_and_shell_sweep_callbacks() {
    let mut c = new_account();
    let cz = crate::close::CloseState {
        v: 1,
        beneficiary: None,
        phase: crate::close::ClosePhase::Assets,
        assets: vec![
            crate::close::CloseAsset::Intents("nep141:ft1.near".into()),
            crate::close::CloseAsset::Ft(a("ft2.near")),
            crate::close::CloseAsset::Mt { contract: a("mt.near"), token_id: "t1".into() },
        ],
        spec_assets: vec![],
        keys: vec![],
        spec_keys: vec![],
        settled_orders: true,
        venues_done: false,
        wnear_done: false,
        state_stage: 0,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 10,
        resync_required: false,
    };
    env::storage_write(crate::close::K_CLOSE, &near_sdk::borsh::to_vec(&cz).unwrap());

    // Venues: DCL non-empty + Plach empty storage_balance=null -> schedules DCL withdraw_asset + queues pulled FT
    super::v170_frozen::cbs(
        vec![
            PromiseResult::Successful(br#"{"ft1.near":"500"}"#.to_vec()),
            PromiseResult::Successful(b"null".to_vec()),
            PromiseResult::Successful(b"[]".to_vec()),
        ],
        10 * NEAR,
        T0,
    );
    c.on_close_venues_read(vec![a("dclv2.ref-labs.near")], vec![a("dex.intear.near")], 0, 0, 0);
    assert!(get_created_receipts().iter().any(|r| r.receiver_id == a("dclv2.ref-labs.near")));

    // Venues verify success advances venues_done and appends ft1.near
    super::v170_frozen::cbs(
        vec![PromiseResult::Successful(b"{}".to_vec()), PromiseResult::Successful(b"[]".to_vec())],
        10 * NEAR,
        T0 + 1,
    );
    c.on_close_venues_verified(true, vec![a("ft1.near")], false, 1, true, 0, 1, 0, false, 0);
    let cz = crate::close::load_close().unwrap();
    assert!(cz.venues_done);
    assert!(cz.assets.contains(&crate::close::CloseAsset::Ft(a("ft1.near"))));

    // wNEAR: missing storage_unregister (Err) with bal == 0 STILL succeeds (`unregistered: false`)
    super::v170_frozen::cbs(vec![PromiseResult::Failed], 10 * NEAR, T0 + 2);
    c.on_close_wnear_moved(true, true);
    super::v170_frozen::cbs(vec![PromiseResult::Successful(b"\"0\"".to_vec())], 10 * NEAR, T0 + 3);
    c.on_close_wnear_verified(true, true, false);
    assert!(crate::close::load_close().unwrap().wnear_done);
    assert!(get_logs().iter().any(|l| l.contains("\"unregistered\":false")));

    // FT concurrent deposit stopping unregister (`bal > 0` on re-read -> asset_balance_remaining)
    super::v170_frozen::cbs(vec![PromiseResult::Successful(b"\"99\"".to_vec())], 10 * NEAR, T0 + 4);
    c.on_close_ft_verified(vec![a("ft2.near")], vec![false], vec![true]);
    assert!(get_logs().iter().any(|l| l.contains("asset_balance_remaining")));
    assert!(crate::close::load_close().unwrap().assets.contains(&crate::close::CloseAsset::Ft(a("ft2.near"))));

    // Signer-kind shell wrap sweep when wrap unregistered: calls storage_deposit -> on_close_shell_deposit -> near_deposit + ft_transfer_call
    ctx("tt.near", 0, 10 * NEAR, T0 + 5);
    let mut c_sol = TradingAccount::init(
        a(&"b".repeat(64)),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![],
        a("wrap.near"),
        None,
        Some(owner_auth::OwnerAuthInit {
            kind: owner_auth::OwnerKind::Ed25519,
            home: owner_auth::Home::Solana,
        }),
        None,
    );
    super::v170_frozen::cbs(vec![PromiseResult::Successful(b"null".to_vec())], NEAR, T0 + 5);
    c_sol.on_close_shell_wrap();
    assert!(get_created_receipts().iter().any(|r| r.receiver_id == a("wrap.near")));
    super::v170_frozen::cbs(vec![PromiseResult::Successful(b"{}".to_vec())], NEAR, T0 + 6);
    c_sol.on_close_shell_deposit();
    assert!(get_logs().iter().any(|l| l.contains("\"close_shell\"")));
}

#[test]
fn c70_50_signer_owner_zero_balance_registered_ft_unregisters_cleanly() {
    ctx("tt.near", 0, 10 * NEAR, T0);
    let mut c = TradingAccount::init(
        a(&"c".repeat(64)),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![],
        a("wrap.near"),
        None,
        Some(owner_auth::OwnerAuthInit {
            kind: owner_auth::OwnerKind::Ed25519,
            home: owner_auth::Home::Solana,
        }),
        None,
    );
    let cz = crate::close::CloseState {
        v: 1,
        beneficiary: Some(a("dest.near")),
        phase: crate::close::ClosePhase::Assets,
        assets: vec![crate::close::CloseAsset::Ft(a("dust.near"))],
        spec_assets: vec![crate::close::CloseAsset::Ft(a("dust.near"))],
        keys: vec![],
        spec_keys: vec![],
        settled_orders: true,
        venues_done: true,
        wnear_done: true,
        state_stage: 0,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 1,
        resync_required: false,
    };
    near_sdk::env::storage_write(crate::close::K_CLOSE, &near_sdk::borsh::to_vec(&cz).unwrap());

    // Zero-balance registered FT on a signer-kind (home_is_intents) account: probe returns "0",
    // must proceed to storage_unregister (not fail as a zero-used ft_transfer_call!).
    super::v170_frozen::cbs(
        vec![PromiseResult::Successful(b"\"0\"".to_vec())],
        10 * NEAR,
        T0 + 1,
    );
    c.on_close_ft_moved(vec![a("dust.near")], vec![true], vec![false], "cl:1".to_string());
    let receipts = get_created_receipts();
    assert!(
        receipts.iter().any(|r| r.receiver_id == a("dust.near")),
        "must schedule storage_unregister on dust.near"
    );
    // And verify `on_close_ft_unreg` + `on_close_ft_verified` advance cleanly past Assets.
    super::v170_frozen::cbs(vec![PromiseResult::Successful(b"true".to_vec())], 10 * NEAR, T0 + 2);
    c.on_close_ft_unreg(vec![a("dust.near")], vec![true], vec![true]);
    super::v170_frozen::cbs(vec![PromiseResult::Successful(b"\"0\"".to_vec())], 10 * NEAR, T0 + 3);
    c.on_close_ft_verified(vec![a("dust.near")], vec![true], vec![true]);
    let after = crate::close::load_close().unwrap();
    assert!(after.assets.is_empty());
    assert_eq!(after.phase, crate::close::ClosePhase::State);
}

#[test]
fn c70_50_abort_race_on_failed_factory_hook_restores_px() {
    let mut c = new_account();
    let px = crate::platform::records::Px::empty(NEAR / 10);
    let raw_px = near_sdk::borsh::to_vec(&px).unwrap();
    // NV-05: K_PX stays in storage across run_close_factory; failed callback leaves K_PX intact
    // (zero storage growth) even if K_CLOSE is absent, and succeeding callback removes K_PX before early return.
    near_sdk::env::storage_write(crate::platform::records::K_PX, &raw_px);
    near_sdk::env::storage_remove(crate::close::K_CLOSE);
    super::v170_frozen::cbs(vec![PromiseResult::Failed], 10 * NEAR, T0 + 1);
    c.on_close_factory(Some(raw_px.clone()), U128(NEAR / 10));
    assert_eq!(
        near_sdk::env::storage_read(crate::platform::records::K_PX),
        Some(raw_px.clone()),
        "NV-05: failed factory hook keeps K_PX intact with zero storage-growing writes"
    );
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(500_000)
            .block_timestamp(T0 + 2)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(vec![])]
    );
    c.on_close_factory(Some(raw_px), U128(NEAR / 10));
    assert!(
        !near_sdk::env::storage_has_key(crate::platform::records::K_PX),
        "NV-05: succeeding factory hook removes K_PX even before early K_CLOSE return"
    );
}

#[test]
fn n1_abort_while_delete_key_inflight_clears_f_deleting() {
    let mut c = new_account();
    let rel_pk: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();
    crate::save_relayer_keys(std::slice::from_ref(&rel_pk));
    let mut rl = crate::platform::roles::load_rl();
    rl.roles.push(crate::platform::roles::RoleKeys {
        role: crate::platform::roles::ROLE_RELAYER_ID,
        keys: vec![crate::platform::roles::RoleKey {
            key: rel_pk.clone(),
            slot: crate::platform::roles::NO_SLOT,
            flags: crate::platform::roles::F_RETIRED | crate::platform::roles::F_DELETING,
        }],
    });
    crate::platform::roles::save(&rl);
    // Simulate concurrent abort removing `K_CLOSE` while DeleteKey batch was in flight
    near_sdk::env::storage_remove(crate::close::K_CLOSE);

    // 1. Failed DeleteKey still clears F_DELETING and marks F_DEAD without panicking E_STATE
    super::v170_frozen::cbs(vec![PromiseResult::Failed], 10 * NEAR, T0 + 1);
    c.on_close_keys(vec![rel_pk.clone()], vec![]);
    let fl_failed = crate::platform::roles::load_rl()
        .roles
        .into_iter()
        .flat_map(|r| r.keys)
        .find(|e| e.key == rel_pk)
        .map(|e| e.flags)
        .unwrap_or(0);
    assert_eq!(fl_failed & crate::platform::roles::F_DELETING, 0, "F_DELETING must be cleared");
    assert_ne!(fl_failed & crate::platform::roles::F_DEAD, 0, "failed non-gas key marked F_DEAD");

    // 2. Successful DeleteKey removes key from `ar` & `rl` without panicking E_STATE
    super::v170_frozen::cbs(vec![PromiseResult::Successful(vec![])], 10 * NEAR, T0 + 2);
    c.on_close_keys(vec![rel_pk.clone()], vec![]);
    assert!(crate::relayer_keys_or_empty().is_empty(), "relayer key removed from ar");
}

#[test]
fn n2_shell_resume_enforces_q6_settle_window() {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("tt.near"))
        .signer_account_id(a("tt.near"))
        .account_balance(NearToken::from_near(10))
        .block_timestamp(T0)
        .storage_usage(2_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
    let ed_owner: AccountId = "01".repeat(32).parse().unwrap();
    let mut c = TradingAccount::init(
        ed_owner,
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![],
        a("wrap.near"),
        None,
        Some(owner_auth::OwnerAuthInit {
            kind: owner_auth::OwnerKind::Ed25519,
            home: owner_auth::Home::Solana,
        }),
        None,
    );
    let cz = crate::close::CloseState {
        v: 1,
        beneficiary: None,
        phase: crate::close::ClosePhase::Leave,
        assets: vec![],
        spec_assets: vec![],
        keys: vec![],
        spec_keys: vec![],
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
        last_move_height: 100,
        resync_required: false,
    };
    near_sdk::env::storage_write(crate::close::K_CLOSE, &near_sdk::borsh::to_vec(&cz).unwrap());

    // Shell wrap callback sends at height 200 -> MUST stamp last_move_height = 200
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_near(5))
            .storage_usage(2_000)
            .block_timestamp(T0 + 1)
            .block_height(200)
            .prepaid_gas(Gas::from_tgas(200))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(b"{\"total\":\"1250000000000000000000\"}".to_vec())],
    );
    c.on_close_shell_wrap();
    assert_eq!(crate::close::load_close().unwrap().last_move_height, 200);

    // Resuming within CLOSE_SETTLE_BLOCKS (height 205 < 210) MUST fail E_CLOSE_SETTLING
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .account_balance(NearToken::from_near(5))
        .storage_usage(2_000)
        .block_timestamp(T0 + 2)
        .block_height(205)
        .prepaid_gas(Gas::from_tgas(150))
        .build());
    let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        c.close_account_entry(Some(a("alice.near")), None, None, None);
    }))
    .unwrap_err();
    let msg = err
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| err.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(msg.contains("E_CLOSE_SETTLING"), "expected E_CLOSE_SETTLING, got {msg}");

    // Resuming at height 210 (>= 200 + CLOSE_SETTLE_BLOCKS) succeeds and re-checks wNEAR in Assets
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .account_balance(NearToken::from_near(5))
        .storage_usage(2_000)
        .block_timestamp(T0 + 3)
        .block_height(210)
        .prepaid_gas(Gas::from_tgas(150))
        .build());
    c.close_account_entry(Some(a("alice.near")), None, None, None);
    let after = crate::close::load_close().unwrap();
    assert_eq!(after.phase, crate::close::ClosePhase::Assets);
    assert!(!after.wnear_done);
    assert_eq!(after.beneficiary, Some(a("alice.near")));
}

#[test]
fn n3_resume_changed_assets_preserves_discovered_ft() {
    use crate::close::CloseAsset;

    let mut c = new_account();
    let cz = crate::close::CloseState {
        v: 1,
        beneficiary: Some(a("alice.near")),
        phase: crate::close::ClosePhase::Assets,
        assets: vec![CloseAsset::Ft(a("a.near")), CloseAsset::Ft(a("discovered.near"))],
        spec_assets: vec![CloseAsset::Ft(a("a.near"))],
        keys: vec![],
        spec_keys: vec![],
        settled_orders: true,
        venues_done: true,
        wnear_done: true,
        state_stage: 0,
        state_cursor: 0,
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 10,
        resync_required: false,
    };
    near_sdk::env::storage_write(crate::close::K_CLOSE, &near_sdk::borsh::to_vec(&cz).unwrap());

    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_near(5))
        .storage_usage(2_000)
        .block_timestamp(T0 + 1)
        .block_height(100)
        .prepaid_gas(Gas::from_tgas(150))
        .build());
    c.owner_close_account(None, Some(vec![CloseAsset::Ft(a("b.near"))]), None, None);
    let after = crate::close::load_close().unwrap();
    assert_eq!(after.spec_assets, vec![CloseAsset::Ft(a("b.near"))]);
    assert_eq!(
        after.assets,
        vec![CloseAsset::Ft(a("b.near")), CloseAsset::Ft(a("discovered.near"))],
        "close-discovered FT must survive a resume call with a modified assets list"
    );
}

#[test]
fn n4_n6_factory_px_cost_and_plach_over_page_fail_closed() {
    let mut c = new_account();
    // N-4: liquid_balance() checked BEFORE removing K_PX (so K_PX bytes stay reserved for restore
    // without relying on refund ordering): with attach = 2000 bytes and liquid_before = 1900 bytes
    // (old code freed ~1322 B first -> 3222 >= 2000 and let it through!), MUST stop `low_native`.
    let attach = 2_000 * 10u128.pow(19);
    let px = crate::platform::records::Px::empty(attach);
    let raw_px = near_sdk::borsh::to_vec(&px).unwrap();
    near_sdk::env::storage_write(crate::platform::records::K_PX, &raw_px);
    let cz_fac = crate::close::CloseState {
        v: 1,
        beneficiary: Some(a("alice.near")),
        phase: crate::close::ClosePhase::Factory,
        assets: vec![],
        spec_assets: vec![],
        keys: vec![],
        spec_keys: vec![],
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
        last_move_height: 10,
        resync_required: false,
    };
    near_sdk::env::storage_write(crate::close::K_CLOSE, &near_sdk::borsh::to_vec(&cz_fac).unwrap());
    // storage_usage = 5000 (includes K_PX), liquid_before = 1900 bytes < attach (2000 bytes)
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(6_900 * 10u128.pow(19)))
        .storage_usage(5_000)
        .block_timestamp(T0 + 1)
        .block_height(100)
        .prepaid_gas(Gas::from_tgas(150))
        .build());
    c.owner_close_account(None, None, None, None);
    assert!(get_logs().iter().any(|l| l.contains("\"reason\":\"low_native\"")));
    assert!(near_sdk::env::storage_has_key(crate::platform::records::K_PX), "K_PX untouched on low_native");
    assert_eq!(crate::close::load_close().unwrap().state_stage, 3);

    // UNR-F-01: Plach 15-entry full page advances `cz.state_cursor` (`0 -> 15`) instead of failing
    // closed `venue_assets_over_page`, then final short page completes `venues_done` and resets cursor.
    let mut cz_ast = cz_fac;
    cz_ast.phase = crate::close::ClosePhase::Assets;
    cz_ast.venues_done = false;
    cz_ast.state_stage = 0;
    cz_ast.state_cursor = 0;
    near_sdk::env::storage_write(crate::close::K_CLOSE, &near_sdk::borsh::to_vec(&cz_ast).unwrap());
    let full_page: Vec<(String, String)> = (0..15).map(|i| (format!("nep141:t{i}.near"), "0".into())).collect();
    let full_page_bytes = near_sdk::serde_json::to_vec(&full_page).unwrap();

    super::v170_frozen::cbs(
        vec![
            PromiseResult::Successful(b"{\"available\":\"0\"}".to_vec()),
            PromiseResult::Successful(full_page_bytes.clone()),
        ],
        5 * NEAR,
        T0 + 2,
    );
    c.on_close_venues_read(vec![], vec![a("plach.near")], 0, 0, 0);
    let cz_mid = crate::close::load_close().unwrap();
    assert!(!cz_mid.venues_done, "full page must not finish venues_done");
    assert_eq!(cz_mid.state_stage, 0);
    assert_eq!(cz_mid.state_cursor, 15, "full 15-entry page must advance cursor to 15");

    // UNR-G-01: stale callback carrying old (seq=0, cursor=0) MUST be ignored without advancing cursor!
    super::v170_frozen::cbs(vec![PromiseResult::Successful(b"[]".to_vec())], 5 * NEAR, T0 + 3);
    c.on_close_venues_verified(true, vec![], false, 0, true, 0, 1, 0, false, 0);
    let cz_stale = crate::close::load_close().unwrap();
    assert!(!cz_stale.venues_done, "stale callback must not mark venues_done");
    assert_eq!(cz_stale.state_cursor, 15, "stale callback must not alter cursor");

    // Matching active seq=1 (from internal chain) advances cursor 15 -> 30.
    let active_seq = u64::from_le_bytes(
        near_sdk::env::storage_read(crate::close::K_CLOSE_VENUES).unwrap()[..8].try_into().unwrap(),
    );
    super::v170_frozen::cbs(vec![PromiseResult::Successful(full_page_bytes)], 5 * NEAR, T0 + 3);
    c.on_close_venues_verified(true, vec![], false, 0, true, 0, 1, 15, true, active_seq);
    let cz_mid2 = crate::close::load_close().unwrap();
    assert!(!cz_mid2.venues_done);
    assert_eq!(cz_mid2.state_cursor, 30, "verified full page advances cursor 15 -> 30");

    // Final short page (< 15 entries) marks venues_done = true and resets stage/cursor to 0.
    super::v170_frozen::cbs(vec![PromiseResult::Successful(b"[[\"nep141:t30.near\",\"0\"]]".to_vec())], 5 * NEAR, T0 + 4);
    c.on_close_venues_verified(true, vec![], false, 0, true, 0, 1, 30, false, active_seq);
    let cz_done = crate::close::load_close().unwrap();
    assert!(cz_done.venues_done);
    assert_eq!(cz_done.state_stage, 0);
    assert_eq!(cz_done.state_cursor, 0);

    // UNR-F-12: malformed DCL / Plach payloads MUST fail closed `venue_read_failed` (never set venues_done).
    near_sdk::env::storage_remove(crate::close::K_CLOSE_VENUES);
    let mut cz_bad = cz_ast.clone();
    cz_bad.venues_done = false;
    cz_bad.state_stage = 0;
    cz_bad.state_cursor = 0;
    near_sdk::env::storage_write(crate::close::K_CLOSE, &near_sdk::borsh::to_vec(&cz_bad).unwrap());
    // (a) unparsable DCL amount
    super::v170_frozen::cbs(vec![PromiseResult::Successful(br#"{"ft1.near":"not-a-num"}"#.to_vec())], 5 * NEAR, T0 + 5);
    c.on_close_venues_read(vec![a("dcl.near")], vec![], 0, 0, 0);
    assert!(get_logs().iter().any(|l| l.contains("\"venue_read_failed\"")));
    assert!(!crate::close::load_close().unwrap().venues_done);
    // (b) unparsable DCL token id
    super::v170_frozen::cbs(vec![PromiseResult::Successful(br#"{"BAD TOKEN!":"0"}"#.to_vec())], 5 * NEAR, T0 + 6);
    c.on_close_venues_read(vec![a("dcl.near")], vec![], 0, 0, 0);
    assert!(get_logs().iter().any(|l| l.contains("\"venue_read_failed\"")));
    assert!(!crate::close::load_close().unwrap().venues_done);
    // (c) unparsable Plach storage_balance_of available
    super::v170_frozen::cbs(
        vec![
            PromiseResult::Successful(br#"{"available":"oops"}"#.to_vec()),
            PromiseResult::Successful(b"[]".to_vec()),
        ],
        5 * NEAR,
        T0 + 7,
    );
    c.on_close_venues_read(vec![], vec![a("plach.near")], 0, 0, 0);
    assert!(get_logs().iter().any(|l| l.contains("\"venue_read_failed\"")));
    assert!(!crate::close::load_close().unwrap().venues_done);
    // (d) unparsable Plach registered_assets_of Ok body even when storage_balance_of == null
    super::v170_frozen::cbs(
        vec![
            PromiseResult::Successful(b"null".to_vec()),
            PromiseResult::Successful(b"{\"unexpected\":1}".to_vec()),
        ],
        5 * NEAR,
        T0 + 8,
    );
    c.on_close_venues_read(vec![], vec![a("plach.near")], 0, 0, 0);
    assert!(get_logs().iter().any(|l| l.contains("\"venue_read_failed\"")));
    assert!(!crate::close::load_close().unwrap().venues_done);
    // (e) unparsable Plach asset amount
    super::v170_frozen::cbs(
        vec![
            PromiseResult::Successful(b"{\"available\":\"0\"}".to_vec()),
            PromiseResult::Successful(br#"[["nep141:a.near","bad"]]"#.to_vec()),
        ],
        5 * NEAR,
        T0 + 9,
    );
    c.on_close_venues_read(vec![], vec![a("plach.near")], 0, 0, 0);
    assert!(get_logs().iter().any(|l| l.contains("\"venue_read_failed\"")));
    assert!(!crate::close::load_close().unwrap().venues_done);
}

#[test]
fn n7_busy_in_blocks_wnear_under_measure_lock() {
    let _c = new_account();
    let wrap = a("wrap.near");
    assert!(!crate::chain::busy_in("wrap.near", &wrap));
    crate::chain::lock(crate::unwrap::K_MEASURE, "revshare-sell");
    assert!(
        crate::chain::busy_in("wrap.near", &wrap),
        "N-7: busy_in(wrap, wrap) must be true while #wnear_out K_MEASURE lock is held"
    );
    assert!(
        !crate::chain::busy_in("meme.near", &wrap),
        "non-wrap token unaffected by K_MEASURE"
    );
    crate::chain::unlock(crate::unwrap::K_MEASURE, "revshare-sell");
    assert!(!crate::chain::busy_in("wrap.near", &wrap));
}

#[test]
fn unr_f_02_q5_abort_after_phase4_fail_closes_security_and_blocks_until_sync() {
    use crate::close::{is_abort_locked, is_closing, load_close, ClosePhase, CloseState, K_CLOSE};
    let mut c = new_account();
    // Simulate ClosePhase::Leave (after Phase 4 wiped caps/1c/po/pc/px and Phase 5 cleared px)
    let cz = CloseState {
        v: 1,
        beneficiary: Some(a("owner.near")),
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
        shell_done: false,
        withdraw_pending_until_ns: 0,
        last_move_height: 0,
        resync_required: false,
    };
    near_sdk::env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz).unwrap());

    // Execute Q5 abort
    ctx("owner.near", 1, 5 * NEAR, T0);
    c.owner_close_account(None, None, None, Some(true));
    assert!(!is_closing(), "abort lock sentinel must not report closing");
    assert!(load_close().is_none(), "abort lock sentinel must report get_close_state() == None");
    assert!(is_abort_locked(), "post-Phase-4 abort must set abort lock sentinel");

    // All wiped security controls must be fail-closed!
    let wd = c.get_withdraw_day();
    assert_eq!(wd.cap_yocto.0, 0, "K_WITHDRAW_CAP must fail closed to 0");
    assert_eq!(wd.cap_usd.0, 0, "K_WITHDRAW_CAP_USD must fail closed to 0");
    assert_eq!(
        near_sdk::env::storage_read(crate::K_RELAYER_ALLOWANCE).map(|b| u128::from_le_bytes(b.try_into().unwrap())),
        Some(0),
        "K_RELAYER_ALLOWANCE must fail closed to 0"
    );
    let eff1c = c.get_effective_oneclick_config();
    assert!(eff1c.owner_set, "K_ONECLICK must be fail-closed override");
    assert!(eff1c.config.keys.is_empty(), "K_ONECLICK keys must be empty");
    assert_eq!(eff1c.config.max_slippage_bps, 0);
    assert!(!c.get_platform_state().follow, "K_PO.follow must be false");
    assert_eq!(c.day.spent_yocto, c.caps.daily_cap_yocto.0, "daily spend must be saturated");

    // clear_oneclick_config & set_follow(true) must fail E_SYNC_REQUIRED while abort-locked!
    ctx("owner.near", 1, 5 * NEAR, T0 + 1);
    assert_eq!(outcome(|| c.owner_clear_oneclick_config()), "E_SYNC_REQUIRED");
    ctx("owner.near", 1, 5 * NEAR, T0 + 2);
    assert_eq!(outcome(|| c.owner_set_follow(true)), "E_SYNC_REQUIRED");

    // Device execute & place_order & relayer execute_order must fail E_SYNC_REQUIRED while abort-locked!
    ctx(me().as_str(), 0, 5 * NEAR, T0 + 3);
    assert_eq!(
        outcome(|| c.execute(vec![], "id1".into(), U64(T0 + 60_000_000_000), U128(0))),
        "E_SYNC_REQUIRED"
    );
    ctx(me().as_str(), 0, 5 * NEAR, T0 + 4);
    assert_eq!(
        outcome(|| {
            let _ = c.place_order(
                a("wrap.near"),
                a("meme.near"),
                U128(100),
                U128(1),
                "{}".into(),
                U64(T0 + 60_000_000_000),
                vec![a("v2.ref-finance.near")],
            );
        }),
        "E_SYNC_REQUIRED"
    );
    ctx(me().as_str(), 0, 5 * NEAR, T0 + 5);
    assert_eq!(outcome(|| c.execute_order(U64(1), vec![], None, None)), "E_SYNC_REQUIRED");

    // Starting a new close while abort-locked and aborting early in Settle/Assets MUST preserve `K_CLOSE = [0]`!
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a("owner.near"))
        .signer_account_id(a("owner.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .account_balance(NearToken::from_yoctonear(5 * NEAR))
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(50))
        .block_timestamp(T0 + 5)
        .build());
    c.owner_close_account(Some(a("owner.near")), None, None, None);
    let restarted = load_close().expect("fresh CloseState written");
    assert!(restarted.resync_required, "fresh CloseState from abort-locked state must carry resync_required=true");
    assert!(restarted.phase < ClosePhase::State, "must still be before Phase 4");
    ctx("owner.near", 1, 5 * NEAR, T0 + 5);
    c.owner_close_account(None, None, None, Some(true));
    assert!(is_abort_locked(), "early Settle/Assets abort must preserve K_CLOSE=[0] abort lock");
    assert!(!is_closing());
    ctx(me().as_str(), 0, 5 * NEAR, T0 + 5);
    assert_eq!(
        outcome(|| c.execute(vec![], "id2".into(), U64(T0 + 60_000_000_000), U128(0))),
        "E_SYNC_REQUIRED"
    );

    // UNR-G-03: withdraw_to_owner MUST also fail E_SYNC_REQUIRED while abort-locked!
    ctx(me().as_str(), 0, 5 * NEAR, T0 + 5);
    assert_eq!(
        outcome(|| c.withdraw_to_owner(None, U128(1))),
        "E_SYNC_REQUIRED"
    );

    // UNR-G-02: permissionless pages=[] (asked = 0) or RestrictOnly sync MUST NOT clear K_CLOSE=[0]!
    allocated();
    sync_ctx(T0 + 6);
    let read_empty = cfg_read(1, &json!({}), json!([]), 0, 0);
    c.apply_platform_pages(&read_empty, 0, 0);
    assert!(is_abort_locked(), "UNR-G-02: pages=[] sync must keep K_CLOSE=[0] abort lock");
    assert!(near_sdk::env::storage_has_key(K_CLOSE));

    // Syncing all NARROWING_PAGES in Full mode (with deposit) lifts the abort lock cleanly!
    sync_ctx(T0 + 7);
    let read_full = cfg_read(
        1,
        &json!({}),
        json!([]),
        0,
        crate::platform::model::NARROWING_PAGES,
    );
    c.apply_platform_pages(&read_full, crate::platform::model::NARROWING_PAGES, NEAR / 10);
    assert!(!is_abort_locked(), "Full sync of all NARROWING_PAGES must lift abort lock");
    assert!(!near_sdk::env::storage_has_key(K_CLOSE), "K_CLOSE sentinel must be removed on full sync");
    ctx("owner.near", 1, 5 * NEAR, T0 + 8);
    c.owner_clear_oneclick_config();
}

proptest! {
    #[test]
    fn c70_50_prop_close_asset_serde_and_normalize(tok in "[a-z][a-z0-9]{1,8}\\.near", tid in "[a-z0-9_:-]{1,20}") {
        use crate::close::CloseAsset;
        let ft_json = format!("{{\"ft\":\"{tok}\"}}");
        let parsed: CloseAsset = near_sdk::serde_json::from_str(&ft_json).unwrap();
        prop_assert_eq!(parsed, CloseAsset::Ft(tok.parse().unwrap()));

        let intents_json = format!("{{\"intents\":\"nep141:{tok}\"}}");
        let parsed_i: CloseAsset = near_sdk::serde_json::from_str(&intents_json).unwrap();
        prop_assert_eq!(parsed_i, CloseAsset::Intents(format!("nep141:{tok}")));

        let mt_json = format!("{{\"mt\":{{\"contract\":\"{tok}\",\"token_id\":\"{tid}\"}}}}");
        let parsed_m: CloseAsset = near_sdk::serde_json::from_str(&mt_json).unwrap();
        prop_assert_eq!(parsed_m, CloseAsset::Mt { contract: tok.parse().unwrap(), token_id: tid });

        // Unknown fields always fail CloseAsset::Deserialize
        let bad = format!("{{\"ft\":\"{tok}\",\"extra\":1}}");
        prop_assert!(near_sdk::serde_json::from_str::<CloseAsset>(&bad).is_err());
    }
}
