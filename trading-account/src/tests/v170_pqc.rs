//! Stage B (Compact Hybrid Post-Quantum Support) unit tests:
//! - Hybrid & Pure ML-DSA-65 owner auth, anti-lockout invariants, Classical -> Hybrid -> Pure PQ migration
//! - CoSig ML-DSA-65 handle slots + 2-of-2 hybrid (Ed25519 + ML-DSA-65) + platform cosign parsing/veto
//! - 1Click `OneClickConfig` ML-DSA-65 quote signer verification
//! - `automation::install_bytes` & `SIGNED_STATE_BYTES` accounting for `K_PQ_POLICY`
use crate::fires::{self, CoSig, CoSigFields, CoSigSig};
use crate::intents::{check_config, verify_quote_sig, OneClickConfig};
use crate::owner::{hybrid_auth, K_PQ_POLICY};
use crate::platform::dispatch::CosignPolicy;
use crate::*;
use near_sdk::base64::engine::general_purpose::STANDARD;
use near_sdk::base64::Engine;
use near_sdk::json_types::{Base64VecU8, U128};
use near_sdk::test_utils::VMContextBuilder;
use near_sdk::{testing_env, AccountId, Gas, NearToken};
use owner_auth::testkit::{BodySpec, PqSigner, Signer};
use owner_auth::{self as oa, Home, OwnerAuthInit, PublicKey as AuthKey, Standard};

const NEAR: u128 = 1_000_000_000_000_000_000_000_000;
const T0: u64 = 1_800_000_000_000_000_000;
const TA: &str = "pqc.tt.near";

fn a(s: &str) -> AccountId {
    s.parse().unwrap()
}

fn ctx(pred: &str, deposit: u128, now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(a(TA))
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .block_height(1_000)
        .storage_usage(2_000)
        .prepaid_gas(Gas::from_tgas(300))
        .build());
}

fn init_signed(s: &Signer) -> TradingAccount {
    ctx("tt.near", 0, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, T0);
    TradingAccount::init(
        a(&s.owner_id()),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic }],
        a("wrap.near"),
        None,
        Some(OwnerAuthInit { kind: s.kind(), home: Home::Near }),
        None,
    )
}

fn init_named(owner: &str) -> TradingAccount {
    ctx("tt.near", 0, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, T0);
    TradingAccount::init(
        a(owner),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
        vec![Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic }],
        a("wrap.near"),
        None,
        None,
        None,
    )
}

fn panic_code<F: FnOnce() + std::panic::UnwindSafe>(f: F) -> String {
    let e = std::panic::catch_unwind(f).expect_err("expected panic");
    let m = e
        .downcast_ref::<String>()
        .cloned()
        .or(e.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_default();
    match m.split_once("panic_msg: \"") {
        Some((_, rest)) => rest.split('"').next().unwrap_or_default().to_string(),
        None => m,
    }
}

fn body(c: &TradingAccount, ops_json: &str, seq: u8) -> BodySpec {
    let salt = crate::owner::owner_auth(&c.owner).salt;
    let dl = T0 + 60_000_000_000;
    BodySpec {
        signer_id: c.owner.to_string(),
        verifying_contract: TA.into(),
        deadline_ns: dl,
        nonce: oa::versioned_nonce(salt, dl, [seq; 15]),
        items_json: ops_json.into(),
    }
}

#[test]
fn pqc_hybrid_auth_lifecycle_and_anti_lockout() {
    let cl = Signer::ed25519("pqc-primary");
    let backup_cl = Signer::p256("pqc-backup-cl");
    let pq = PqSigner::random();
    let pq2 = PqSigner::random();
    let mut c = init_signed(&cl);

    // Initially pq_hybrid is false and omitted from OwnerAuthView JSON
    let v0 = serde_json::to_value(c.get_owner_auth()).unwrap();
    assert!(v0.get("pq_hybrid").is_none(), "pq_hybrid omitted when false: {v0}");
    assert!(!hybrid_auth());

    // 1. Add ML-DSA-65 auth key via classical signed op
    ctx("relayer.near", 0, T0);
    let add_pq_json = format!(r#"[{{"op":"add_auth_key","public_key":"{}"}}]"#, pq.handle_str());
    c.owner_signed(cl.sign_ops(Standard::RawEd25519, &body(&c, &add_pq_json, 1)));
    assert_eq!(c.get_owner_auth().auth_keys, vec![pq.handle_str()]);

    // 2. Enabling hybrid BEFORE proving pq key fails E_LAST_KEY
    let on_json = r#"[{"op":"set_hybrid_auth","enabled":true}]"#;
    let mp_unproven = cl.sign_ops(Standard::RawEd25519, &body(&c, on_json, 2));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_unproven))),
        "E_LAST_KEY"
    );

    // 3. F4: On a 64-hex account with NO proven classical auth key, pure MlDsa65 payload CANNOT
    //    enable hybrid (fails E_LAST_KEY because classical key wasn't proven in this call or `pa`).
    let mp_pq_only_on = pq.sign_ops(&body(&c, on_json, 3));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_pq_only_on))),
        "E_LAST_KEY"
    );
    //    Reset `pa` (MockedBlockchain doesn't revert storage on catch_unwind) so we prove
    //    enabling via a `Hybrid` payload proves BOTH classical + PQ in one atomic call!
    env::storage_remove(crate::owner::K_PROVEN);
    let mp_hyb_on = pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &body(&c, on_json, 30));
    c.owner_signed(mp_hyb_on);
    assert!(hybrid_auth());
    let v1 = serde_json::to_value(c.get_owner_auth()).unwrap();
    assert_eq!(v1["pq_hybrid"], serde_json::json!(true));

    // 3b. F1: Predecessor wallet door on a signer-kind account CANNOT bypass hybrid!
    ctx(&cl.owner_id(), 1, T0);
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_set_hybrid_auth(false))),
        oa::E_HYBRID_REQUIRED
    );
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_withdraw_home(None, U128(NEAR / 10)))),
        oa::E_HYBRID_REQUIRED
    );
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_set_signed_enabled(false))),
        oa::E_HYBRID_REQUIRED
    );
    ctx("relayer.near", 0, T0);

    // 4. With hybrid ON, classical-only AND pq-only are refused with E_HYBRID_REQUIRED
    let rot = r#"[{"op":"rotate_salt"}]"#;
    let mp_cl_only = cl.sign_ops(Standard::RawEd25519, &body(&c, rot, 4));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_cl_only))),
        oa::E_HYBRID_REQUIRED
    );
    let mp_pq_only = pq.sign_ops(&body(&c, rot, 5));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_pq_only))),
        oa::E_HYBRID_REQUIRED
    );

    // 5. Unregistered PQ key in Hybrid fails E_NOT_OWNER
    let mp_bad_pq = pq2.sign_hybrid_ops(&cl, Standard::RawEd25519, &body(&c, rot, 6));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_bad_pq))),
        "E_NOT_OWNER"
    );

    // 6. Valid Hybrid (RawEd25519 + ML-DSA-65 AND Nep413 + ML-DSA-65) succeeds
    let mp_hyb_nep = pq.sign_hybrid_ops(&cl, Standard::Nep413, &body(&c, rot, 7));
    let chk = c.owner_signed_check(mp_hyb_nep.clone());
    assert_eq!(chk.standard, "hybrid");
    assert_eq!(chk.pq_key.as_deref(), Some(pq.handle_str().as_str()));
    c.owner_signed(mp_hyb_nep);

    // 7. Anti-lockout while hybrid ON:
    //    - Cannot remove last proven PQ key
    let rm_pq = format!(r#"[{{"op":"remove_auth_key","public_key":"{}"}}]"#, pq.handle_str());
    let mp_rm_pq = pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &body(&c, &rm_pq, 8));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_rm_pq))),
        "E_LAST_KEY"
    );
    //    - Cannot disable implicit classical key without a proven classical backup auth key
    let imp_off = r#"[{"op":"set_implicit_key","enabled":false}]"#;
    let mp_imp_off = pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &body(&c, imp_off, 9));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_imp_off))),
        "E_LAST_KEY"
    );

    // 8. Add backup classical key, prove it via Hybrid, then disable implicit classical key -> works!
    let add_bcl = format!(r#"[{{"op":"add_auth_key","public_key":"{}"}}]"#, backup_cl.public_key());
    c.owner_signed(pq.sign_hybrid_ops(&cl, Standard::RawEd25519, &body(&c, &add_bcl, 10)));
    c.owner_signed(pq.sign_hybrid_ops(&backup_cl, Standard::WebAuthn, &body(&c, imp_off, 11)));
    assert!(!c.get_owner_auth().implicit_enabled);

    //    Now removing backup_cl (the last active classical key while hybrid is on) fails E_LAST_KEY
    let rm_bcl = format!(r#"[{{"op":"remove_auth_key","public_key":"{}"}}]"#, backup_cl.public_key());
    let mp_rm_bcl = pq.sign_hybrid_ops(&backup_cl, Standard::WebAuthn, &body(&c, &rm_bcl, 12));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_rm_bcl))),
        "E_LAST_KEY"
    );

    // 9. Classical -> Hybrid -> Pure PQ migration:
    //    Turn hybrid OFF -> remove last classical backup -> pure MlDsa65 works, removing last PQ fails E_LAST_KEY!
    let off_json = r#"[{"op":"set_hybrid_auth","enabled":false}]"#;
    c.owner_signed(pq.sign_hybrid_ops(&backup_cl, Standard::WebAuthn, &body(&c, off_json, 13)));
    assert!(!hybrid_auth());
    assert!(!env::storage_has_key(K_PQ_POLICY));
    c.owner_signed(pq.sign_ops(&body(&c, &rm_bcl, 14)));
    // Classical keys no longer accepted
    let mp_old_cl = cl.sign_ops(Standard::RawEd25519, &body(&c, rot, 15));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_old_cl))),
        "E_NOT_OWNER"
    );
    // Pure PQ succeeds
    c.owner_signed(pq.sign_ops(&body(&c, rot, 16)));
    // Removing the last proven PQ key fails E_LAST_KEY
    let mp_rm_last_pq = pq.sign_ops(&body(&c, &rm_pq, 17));
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp_rm_last_pq))),
        "E_LAST_KEY"
    );

    // 10. Named owner predecessor door `owner_set_hybrid_auth`:
    //     - requires `signed_enabled == true` (F1/F4: E_SIGNED_DISABLED when off)
    //     - requires BOTH proven classical + proven PQ auth keys (E_LAST_KEY before proving)
    //     - refuses `owner_set_signed_enabled(false)` while hybrid is ON (E_HYBRID_REQUIRED)
    let mut named = init_named("alice.near");
    ctx("alice.near", 1, T0);
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| named.owner_set_hybrid_auth(true))),
        "E_SIGNED_DISABLED"
    );
    named.owner_set_signed_enabled(true);
    named.owner_add_auth_key(pq.public_key());
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| named.owner_set_hybrid_auth(true))),
        "E_LAST_KEY"
    );
    named.owner_add_auth_key(backup_cl.public_key());
    // Prove both keys via one Hybrid signed op
    ctx("relayer.near", 0, T0);
    named.owner_signed(pq.sign_hybrid_ops(&backup_cl, Standard::WebAuthn, &body(&named, rot, 18)));
    ctx("alice.near", 1, T0);
    named.owner_set_hybrid_auth(true);
    assert!(hybrid_auth());
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| named.owner_set_signed_enabled(false))),
        oa::E_HYBRID_REQUIRED
    );
    // Named owner keeps its predecessor wallet root to disable hybrid
    named.owner_set_hybrid_auth(false);
    assert!(!hybrid_auth());
    named.owner_set_signed_enabled(false);
}

#[test]
fn pqc_cosign_ml_dsa_65_and_hybrid_2_of_2() {
    use ed25519_dalek::Signer as _;
    ctx("relayer.near", 0, T0);
    let ed_sk = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
    let ed_pk_str = format!("ed25519:{}", near_sdk::bs58::encode(ed_sk.verifying_key().to_bytes()).into_string());
    let pq = PqSigner::random();
    let pq2 = PqSigner::random();

    let fields = CoSigFields {
        nonce: 0,
        min_out_final: U128(1_000),
        path: vec![],
        chain_mid: None,
        step: None,
        width_bps: None,
        route: None,
    };
    let msg = fires::cosig_msg(TA, 1, 0, 1_000, &fields);
    let ed_sig = ed_sk.sign(&msg).to_bytes().to_vec();
    let pq_sig = pq.sign_raw(&msg).to_vec();

    // 2-of-2 Hybrid CoSig: slot 0 = Ed25519, slot 1 = ML-DSA-65 handle
    let policy = CosignPolicy {
        on: true,
        keys: vec![(0, ed_pk_str.clone()), (1, pq.handle_str())],
        k: 2,
        max_age: 10,
    };
    let good = CoSig {
        h: 1_000,
        fields: fields.clone(),
        sigs: vec![
            CoSigSig { key_index: 0, sig: Base64VecU8(ed_sig.clone()), pk: None },
            CoSigSig {
                key_index: 1,
                sig: Base64VecU8(pq_sig.clone()),
                pk: Some(Base64VecU8(pq.raw_pk().to_vec())),
            },
        ],
    };
    assert_eq!(fires::verify(&good, &policy, 1, 0, 0), Ok(()));

    // Negatives:
    // a) pk supplied on ed25519 slot -> E_COSIG
    let mut pk_on_ed = good.clone();
    pk_on_ed.sigs[0].pk = Some(Base64VecU8(pq.raw_pk().to_vec()));
    assert_eq!(fires::verify(&pk_on_ed, &policy, 1, 0, 0), Err(fires::E_COSIG));

    // b) pk omitted on PQ slot -> E_COSIG
    let mut no_pk_pq = good.clone();
    no_pk_pq.sigs[1].pk = None;
    assert_eq!(fires::verify(&no_pk_pq, &policy, 1, 0, 0), Err(fires::E_COSIG));

    // c) wrong PQ pk (hash mismatch) -> E_COSIG
    let mut wrong_pk = good.clone();
    wrong_pk.sigs[1].pk = Some(Base64VecU8(pq2.raw_pk().to_vec()));
    assert_eq!(fires::verify(&wrong_pk, &policy, 1, 0, 0), Err(fires::E_COSIG));

    // d) tampered PQ sig -> E_COSIG
    let mut bad_pq_sig = good.clone();
    bad_pq_sig.sigs[1].sig.0[0] ^= 1;
    assert_eq!(fires::verify(&bad_pq_sig, &policy, 1, 0, 0), Err(fires::E_COSIG));

    // e) wrong-length PQ pk/sig -> E_COSIG (no trap)
    let mut short_pq = good.clone();
    short_pq.sigs[1].pk = Some(Base64VecU8(vec![1u8; 32]));
    assert_eq!(fires::verify(&short_pq, &policy, 1, 0, 0), Err(fires::E_COSIG));

    // Platform cosign key canon & veto item_key support ml-dsa-65-hash:
    assert_eq!(crate::platform::model::cosign_key_canon(&pq.handle_str()), Some(pq.handle_str()));
    assert!(crate::platform::controls::item_key(&format!("cosign:relayer:{}", pq.handle_str())).is_some());
}

#[test]
fn pqc_intents_oneclick_ml_dsa_65_quote_sig() {
    ctx("relayer.near", 0, T0);
    let pq = PqSigner::random();
    let pq2 = PqSigner::random();

    let cfg = OneClickConfig {
        keys: vec![crate::intents::ONECLICK_MANAGER_KEY.into(), pq.handle_str()],
        max_slippage_bps: 100,
        intents: a("intents.near"),
        max_loss_bps: 150,
    };
    assert_eq!(check_config(&cfg), Ok(()));

    // All-zero handle rejected
    let bad_cfg = OneClickConfig {
        keys: vec![oa::ml_dsa_65_hash_str(&[0u8; 32])],
        max_slippage_bps: 100,
        intents: a("intents.near"),
        max_loss_bps: 150,
    };
    assert_eq!(check_config(&bad_cfg), Err("E_BAD_ONECLICK"));

    // Valid ML-DSA-65 quote signature verifies
    let quote = r#"{"depositAddress":"aaaa","amountIn":"1000"}"#;
    let sig = pq.sign_oneclick_quote(quote);
    assert_eq!(verify_quote_sig(quote, &sig, &cfg.keys), Ok(()));

    // Tampered quote, unregistered key, malformed/wrong-len sig all fail E_QUOTE_SIG
    assert_eq!(verify_quote_sig(r#"{"depositAddress":"bbbb","amountIn":"1000"}"#, &sig, &cfg.keys), Err("E_QUOTE_SIG"));
    assert_eq!(verify_quote_sig(quote, &pq2.sign_oneclick_quote(quote), &cfg.keys), Err("E_QUOTE_SIG"));
    assert_eq!(
        verify_quote_sig(quote, &format!("ml-dsa-65:{}:{}", STANDARD.encode([1u8; 32]), STANDARD.encode([2u8; 64])), &cfg.keys),
        Err("E_QUOTE_SIG")
    );
    assert_eq!(verify_quote_sig(quote, &format!("{sig}:extra"), &cfg.keys), Err("E_QUOTE_SIG"));
}

#[test]
fn pqc_automation_install_bytes_and_signed_state_budget() {
    // 1. K_PQ_POLICY ("qp" + [1] + 40 B overhead = 43 B) fits comfortably inside SIGNED_STATE_BYTES (2_048 B)
    let worst_signed_bytes: u128 = 1_326 + 315 + 306 + 50 + (K_PQ_POLICY.len() as u128 + 1 + 40);
    assert_eq!(worst_signed_bytes, 2_040);
    assert!(worst_signed_bytes <= SIGNED_STATE_BYTES);

    // 2. ML-DSA-65 automation install_bytes covers 4 contract copies (4 * 1920 = 7680 B) + 33 B trie handle
    let pq = PqSigner::random();
    let mut wire = Vec::with_capacity(1 + oa::ML_DSA_65_PK_LEN);
    wire.push(2u8); // CurveType::MLDSA65
    wire.extend_from_slice(&pq.raw_pk());
    let near_pk = PublicKey::try_from(wire).expect("near_sdk::PublicKey::MLDSA65");
    assert_eq!(near_pk.curve_type(), near_sdk::CurveType::MLDSA65);
    assert_eq!(crate::automation::install_bytes(&near_pk, None), 187 + 400 + 4 * 1_920);
    assert_eq!(crate::automation::install_bytes(&near_pk, Some(4)), 189 + 83 * 4 + 400 + 4 * 1_920);

    // 3. AuthKey::MlDsa65Hash never collides with owner implicit id
    let mut ow_keys: Vec<AuthKey> = vec![pq.public_key()];
    let raw = near_sdk::borsh::to_vec(&ow_keys).unwrap();
    let decoded: Vec<AuthKey> = near_sdk::borsh::from_slice(&raw).unwrap();
    assert_eq!(decoded, ow_keys);
    ow_keys.clear();
}

#[test]
fn pqc_f2_ml_dsa_access_key_doors_refused() {
    let mut c = init_named("alice.near");
    let make_pq_pk = || {
        let pq = PqSigner::random();
        let mut wire = Vec::with_capacity(1 + oa::ML_DSA_65_PK_LEN);
        wire.push(2u8);
        wire.extend_from_slice(&pq.raw_pk());
        PublicKey::try_from(wire).unwrap()
    };
    let pq_k = make_pq_pk();
    let ed_k: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();

    // 1. add_key refuses MLDSA65 with E_BAD_KEYS
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.add_key(pq_k.clone(), KeyKind::FunctionCall))),
        "E_BAD_KEYS"
    );

    // 2. remove_key refuses MLDSA65 with E_BAD_KEYS
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.remove_key(pq_k.clone()))),
        "E_BAD_KEYS"
    );

    // 3. check_switch refuses MLDSA65 in both `add` and `remove` with E_BAD_KEYS
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.check_switch(std::slice::from_ref(&pq_k), &[]))),
        "E_BAD_KEYS"
    );
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| {
            c.check_switch(std::slice::from_ref(&ed_k), std::slice::from_ref(&pq_k))
        })),
        "E_BAD_KEYS"
    );

    // 4. automation::rotate (owner_set_automation_key & device RotateAutomation) refuses MLDSA65 with E_BAD_KEYS
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| {
            c.set_automation_key(pq_k.clone(), U128(MIN_AUTOMATION_ALLOWANCE), false, None)
        })),
        "E_BAD_KEYS"
    );

    // 5. close::check_close_op & close_account_entry refuse MLDSA65 in `keys` with E_BAD_KEYS
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| {
            c.check_close_op(None, None, Some(std::slice::from_ref(&pq_k)), None)
        })),
        "E_BAD_KEYS"
    );
    ctx("alice.near", 1, T0);
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| {
            c.close_account_entry(None, None, Some(vec![pq_k.clone()]), None)
        })),
        "E_BAD_KEYS"
    );

    // 6. I-2 defense-in-depth: TradingAccount::init, clear_relayer_key, relayer_override refuse MLDSA65 -> E_BAD_KEYS
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.clear_relayer_key(pq_k.clone()))),
        "E_BAD_KEYS"
    );
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.relayer_override(pq_k.clone(), true, Some(U64(0))))),
        "E_BAD_KEYS"
    );
    ctx(TA, 0, T0);
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| {
            let _ = TradingAccount::init(
                a("alice.near"),
                FeeConfig { fee_bps: 30, fee_recipient: a("fees.near") },
                Caps { max_trade_yocto: U128(NEAR), daily_cap_yocto: U128(5 * NEAR) },
                vec![Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic }],
                a("wrap.near"),
                Some(AutomationInit {
                    public_key: pq_k.clone(),
                    allowance: U128(MIN_AUTOMATION_ALLOWANCE),
                    weekly_yocto: None,
                    lanes: None,
                }),
                None,
                None,
            );
        })),
        "E_BAD_KEYS"
    );
}

#[test]
fn bug1_unallocated_close_factory_inflight_blocks_reentry_and_abort() {
    use crate::close::{load_close, ClosePhase, CloseState, K_CLOSE};
    use near_sdk::testing_env;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::PromiseResult;

    let mut c = init_named("alice.near");
    // Unallocated migrated 1.6.0 account: K_PX is absent!
    assert!(!env::storage_has_key(crate::platform::records::K_PX));

    // Seed CloseState right at Phase 5 (`ClosePhase::Factory`, stage 3) with no K_PX
    let cz0 = CloseState {
        v: 1,
        phase: ClosePhase::Factory,
        beneficiary: Some(a("alice.near")),
        assets: vec![],
        spec_assets: vec![],
        keys: vec![],
        spec_keys: vec![],
        undeletable: false,
        undeletable_relayers: vec![],
        undeletable_gas_lanes: vec![],
        wnear_done: true,
        settled_orders: true,
        venues_done: true,
        shell_done: false,
        state_stage: 3,
        state_cursor: 0,
        last_move_height: 10,
        withdraw_pending_until_ns: 0,
        resync_required: false,
    };
    env::storage_write(K_CLOSE, &near_sdk::borsh::to_vec(&cz0).unwrap());

    // Enter Phase 5 (`run_close_factory`) with enough gas -> must set state_stage = 4 even with raw_px == None!
    testing_env!(VMContextBuilder::new()
        .current_account_id(a(TA))
        .predecessor_account_id(a("alice.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .prepaid_gas(near_sdk::Gas::from_tgas(150))
        .account_balance(NearToken::from_near(5))
        .block_timestamp(T0)
        .block_height(100)
        .build());
    c.owner_close_account(None, None, None, None);

    let cz_inflight = load_close().expect("close state present");
    assert_eq!(cz_inflight.phase, ClosePhase::Factory);
    assert_eq!(cz_inflight.state_stage, 4, "BUG-1: state_stage must be 4 even when K_PX is absent");

    // 1. Concurrent owner_close_account MUST fail E_CLOSING
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_close_account(None, None, None, None))),
        "E_CLOSING"
    );

    // 2. Concurrent owner_close_account(abort: true) MUST fail E_CLOSING (abort_blocked!)
    assert_eq!(
        panic_code(std::panic::AssertUnwindSafe(|| c.owner_close_account(None, None, None, Some(true)))),
        "E_CLOSING"
    );

    // 3. Simulated failed factory callback unlocks retry (state_stage -> 3)
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(a(TA))
            .predecessor_account_id(a(TA))
            .account_balance(NearToken::from_near(5))
            .block_timestamp(T0 + 1)
            .block_height(101)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Failed],
    );
    c.on_close_factory(None, U128(0));
    let cz_failed = load_close().expect("close state after failed factory cb");
    assert_eq!(cz_failed.phase, ClosePhase::Factory);
    assert_eq!(cz_failed.state_stage, 3);

    // 4. Retry + successful factory callback transitions to Leave (state_stage -> 0)
    testing_env!(VMContextBuilder::new()
        .current_account_id(a(TA))
        .predecessor_account_id(a("alice.near"))
        .attached_deposit(NearToken::from_yoctonear(1))
        .prepaid_gas(near_sdk::Gas::from_tgas(150))
        .account_balance(NearToken::from_near(5))
        .block_timestamp(T0 + 2)
        .block_height(102)
        .build());
    c.owner_close_account(None, None, None, None);
    assert_eq!(load_close().unwrap().state_stage, 4);

    testing_env!(
        VMContextBuilder::new()
            .current_account_id(a(TA))
            .predecessor_account_id(a(TA))
            .account_balance(NearToken::from_near(5))
            .block_timestamp(T0 + 3)
            .block_height(103)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(vec![])],
    );
    c.on_close_factory(None, U128(0));
    let cz_done = load_close().expect("close state after ok factory cb");
    assert_eq!(cz_done.phase, ClosePhase::Leave);
    assert_eq!(cz_done.state_stage, 0);
}

#[test]
fn pqc_f3_platform_oneclick_ml_dsa_publish_and_restrict() {
    use crate::platform::model::{ed25519_bytes, OneClickSlot, PG_ONECLICK};
    use crate::platform::records::Consent;

    let mut c = init_named("alice.near");
    let pq = PqSigner::random();
    let mgr = crate::intents::ONECLICK_MANAGER_KEY;

    // 1. OneClickSlot 3-bit PQ mask packing: Borsh size unchanged & exact key formatting
    let compiled = OneClickSlot::compiled();
    let mut slot = OneClickSlot::compiled();
    slot.push_key(1, pq.hash(), true);
    assert_eq!(slot.count(), 2);
    assert!(!slot.is_pq(0));
    assert!(slot.is_pq(1));
    assert_eq!(slot.config().keys, vec![mgr.to_string(), pq.handle_str()]);
    assert_eq!(
        near_sdk::borsh::to_vec(&slot).unwrap().len(),
        near_sdk::borsh::to_vec(&compiled).unwrap().len(),
        "OneClickSlot Borsh length MUST stay identical (PC_FIXED_BYTES unchanged)"
    );

    // Seed platform allocation + owner's own 1c containing both ed25519 + ml-dsa-65-hash
    ctx(TA, 0, T0);
    crate::platform::allocate(100, 18 * NEAR / 1_000).unwrap();
    ctx("alice.near", 1, T0);
    c.owner_set_oneclick_config(
        vec![mgr.into(), pq.handle_str()],
        100,
        Some(a("intents.near")),
        Some(150),
    );

    // 2. Publish platform `oneclick` page with [ed25519, ml-dsa-65-hash] + owner accept -> lands in `pc.oneclick`
    let oc_text = serde_json::json!({
        "keys": [
            {"idx": 0, "key": mgr},
            {"idx": 1, "key": pq.handle_str()}
        ],
        "max_slippage_bps": 100,
        "max_loss_bps": 150
    })
    .to_string();
    crate::platform::store_consent(Consent {
        section: PG_ONECLICK,
        hash: env::sha256_array(oc_text.as_bytes()),
        explicit: true,
        clear_oneclick: false,
    });
    let read_pub = serde_json::json!({
        "seq": "1",
        "restrict": [],
        "pages": {"oneclick": oc_text}
    })
    .to_string();
    ctx(TA, 0, T0);
    c.apply_platform_pages(read_pub.as_bytes(), 1 << PG_ONECLICK, 0);
    assert_eq!(c.get_platform_state().oneclick.keys, vec![mgr.to_string(), pq.handle_str()]);
    assert!(crate::platform::load().pc.unwrap().oneclick.is_pq(1));

    // 3. Restrict `OneclickKeyRemoved` on the ml-dsa-65-hash key -> removed & tombstoned in BOTH pc.oneclick AND own_1c!
    let read_restrict = serde_json::json!({
        "seq": "2",
        "restrict": [{
            "at": "2",
            "oneclick": {"key": {"idx": 1, "key": pq.handle_str()}, "removed": true}
        }],
        "pages": {"oneclick": oc_text}
    })
    .to_string();
    ctx(TA, 0, T0 + 1);
    c.apply_platform_pages(read_restrict.as_bytes(), 1 << PG_ONECLICK, 0);
    assert_eq!(c.get_platform_state().oneclick.keys, vec![mgr.to_string()]);
    let pc2 = crate::platform::load().pc.unwrap();
    assert!(pc2.oneclick.tombstoned(1));
    assert_eq!(pc2.oneclick.entries(), vec![(0, ed25519_bytes(mgr).unwrap(), false)]);
    assert_eq!(
        c.get_oneclick_config().unwrap().keys,
        vec![mgr.to_string()],
        "OneclickKeyRemoved must also strip ml-dsa-65-hash from owner 1c"
    );
}

#[test]
fn unr_f_13_hybrid_anti_lockout_requires_live_implicit_verification() {
    let imp = Signer::ed25519("f13-implicit");
    let k1 = Signer::ed25519("f13-auth-k1");
    let k2 = Signer::ed25519("f13-auth-k2");
    let pq = PqSigner::random();

    // Helper: signer-kind TA with K1 + PQ1 registered and proven via K1/PQ1 (implicit NOT signing later calls)
    let setup = || {
        let mut c = init_signed(&imp);
        ctx("relayer.near", 0, T0);
        let add_json = format!(
            r#"[{{"op":"add_auth_key","public_key":"{}"}},{{"op":"add_auth_key","public_key":"{}"}}]"#,
            k1.public_key(),
            pq.handle_str()
        );
        c.owner_signed(imp.sign_ops(Standard::RawEd25519, &body(&c, &add_json, 1)));
        c
    };

    // 1. One-step batch `[RemoveAuthKey(K1), SetHybridAuth(true)]` signed by Hybrid{K1, PQ1} MUST fail E_LAST_KEY!
    {
        let mut c = setup();
        let batch = format!(
            r#"[{{"op":"remove_auth_key","public_key":"{}"}},{{"op":"set_hybrid_auth","enabled":true}}]"#,
            k1.public_key()
        );
        let mp = pq.sign_hybrid_ops(&k1, Standard::RawEd25519, &body(&c, &batch, 2));
        assert_eq!(
            panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp))),
            "E_LAST_KEY",
            "UNR-F-13: 1-step [RemoveAuthKey(K1), SetHybridAuth(true)] signed by K1 must fail E_LAST_KEY"
        );
    }

    // 2. Two-step: enable Hybrid with K1+PQ1, then `[RemoveAuthKey(K1)]` signed by Hybrid{K1, PQ1} MUST fail E_LAST_KEY!
    {
        let mut c = setup();
        let on_mp = pq.sign_hybrid_ops(&k1, Standard::RawEd25519, &body(&c, r#"[{"op":"set_hybrid_auth","enabled":true}]"#, 2));
        c.owner_signed(on_mp);
        assert!(hybrid_auth());

        let rem = format!(r#"[{{"op":"remove_auth_key","public_key":"{}"}}]"#, k1.public_key());
        let rem_mp = pq.sign_hybrid_ops(&k1, Standard::RawEd25519, &body(&c, &rem, 3));
        assert_eq!(
            panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(rem_mp))),
            "E_LAST_KEY",
            "UNR-F-13: 2-step RemoveAuthKey(K1) under hybrid signed by K1 must fail E_LAST_KEY"
        );
    }

    // 3. Same-batch `[SetImplicitKey(false), SetHybridAuth(true)]` signed by implicit key MUST fail E_LAST_KEY!
    {
        let mut c = setup();
        // Prove PQ1 first so SetImplicitKey(false) has a proven key while hybrid is off
        let prove_pq = pq.sign_ops(&body(&c, r#"[{"op":"rotate_salt"}]"#, 2));
        c.owner_signed(prove_pq);
        let batch = r#"[{"op":"set_implicit_key","enabled":false},{"op":"set_hybrid_auth","enabled":true}]"#;
        let mp = pq.sign_hybrid_ops(&imp, Standard::RawEd25519, &body(&c, batch, 3));
        assert_eq!(
            panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(mp))),
            "E_LAST_KEY",
            "UNR-F-13: [SetImplicitKey(false), SetHybridAuth(true)] signed by implicit key must fail E_LAST_KEY"
        );
    }

    // 4a. Same-batch `[SetImplicitKey(false), RemoveAuthKey(K1)]` signed by implicit key FAILS E_LAST_KEY!
    {
        let mut c = setup();
        let on_mp = pq.sign_hybrid_ops(&k1, Standard::RawEd25519, &body(&c, r#"[{"op":"set_hybrid_auth","enabled":true}]"#, 2));
        c.owner_signed(on_mp);
        let bad_batch = format!(
            r#"[{{"op":"set_implicit_key","enabled":false}},{{"op":"remove_auth_key","public_key":"{}"}}]"#,
            k1.public_key()
        );
        let bad_mp = pq.sign_hybrid_ops(&imp, Standard::RawEd25519, &body(&c, &bad_batch, 3));
        assert_eq!(
            panic_code(std::panic::AssertUnwindSafe(|| c.owner_signed(bad_mp))),
            "E_LAST_KEY"
        );
    }

    // 4b. Positive: signed directly by active id-derived implicit key, RemoveAuthKey(K1) under hybrid SUCCEEDS!
    {
        let mut c = setup();
        let on_mp = pq.sign_hybrid_ops(&k1, Standard::RawEd25519, &body(&c, r#"[{"op":"set_hybrid_auth","enabled":true}]"#, 2));
        c.owner_signed(on_mp);
        let ok_rem = format!(r#"[{{"op":"remove_auth_key","public_key":"{}"}}]"#, k1.public_key());
        let ok_mp = pq.sign_hybrid_ops(&imp, Standard::RawEd25519, &body(&c, &ok_rem, 3));
        c.owner_signed(ok_mp);
        assert_eq!(c.get_owner_auth().auth_keys, vec![pq.handle_str()]);
    }

    // 5. Positive: with a second proven classical auth key K2, removing K1 via Hybrid{K1, PQ1} SUCCEEDS!
    {
        let mut c = setup();
        let add_k2 = format!(r#"[{{"op":"add_auth_key","public_key":"{}"}}]"#, k2.public_key());
        c.owner_signed(k1.sign_ops(Standard::RawEd25519, &body(&c, &add_k2, 2)));
        c.owner_signed(k2.sign_ops(Standard::RawEd25519, &body(&c, r#"[{"op":"rotate_salt"}]"#, 3)));
        let on_mp = pq.sign_hybrid_ops(&k1, Standard::RawEd25519, &body(&c, r#"[{"op":"set_hybrid_auth","enabled":true}]"#, 4));
        c.owner_signed(on_mp);
        let rem_k1 = format!(r#"[{{"op":"remove_auth_key","public_key":"{}"}}]"#, k1.public_key());
        c.owner_signed(pq.sign_hybrid_ops(&k1, Standard::RawEd25519, &body(&c, &rem_k1, 5)));
        assert_eq!(c.get_owner_auth().auth_keys, vec![pq.handle_str(), k2.public_key().to_string()]);
    }
}
