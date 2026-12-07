//! Unit + property tests (native, mocked host: the real ed25519 / P-256 / ecrecover host logic).
use super::testkit::{iso, with_high_s, with_v27, BodySpec, Signer, FLAGS_UP_UV};
use super::*;
use proptest::prelude::*;

const TA: &str = "0123456789abcdef.trade.unrlzd.near";
const SALT: [u8; 4] = [0x25, 0x28, 0x12, 0xb3];
/// 2026-09-30T17:41:52Z, 5 min before the spike vectors' deadline
const NOW: u64 = 1_790_790_112_602_000_000;

fn signers() -> Vec<(Signer, Vec<Standard>)> {
    vec![
        (Signer::ed25519("ed"), vec![Standard::RawEd25519, Standard::Nep413, Standard::WebAuthn]),
        (Signer::secp256k1("k1"), vec![Standard::Erc191]),
        (Signer::p256("r1"), vec![Standard::WebAuthn]),
    ]
}

fn spec(s: &Signer, deadline_ns: u64, nonce: [u8; 32]) -> BodySpec {
    BodySpec {
        signer_id: s.owner_id(),
        verifying_contract: TA.into(),
        deadline_ns,
        nonce,
        items_json: r#"[{"op":"rotate_salt"}]"#.into(),
    }
}

fn nonce(dl: u64) -> [u8; 32] {
    versioned_nonce(SALT, dl, [7; 15])
}

type Ops = Vec<near_sdk::serde_json::Value>;

// ---------------------------------------------------------------- golden vectors (mainnet-proven)

#[derive(near_sdk::serde::Deserialize)]
#[serde(crate = "near_sdk::serde")]
struct Vectors {
    ta: String,
    salt: String,
    vectors: Vec<Vector>,
}
#[derive(near_sdk::serde::Deserialize)]
#[serde(crate = "near_sdk::serde")]
struct Vector {
    signer: String,
    hash: String,
    mp: MultiPayload,
}

/// spikes/intents-owner/out/vectors.json: signed by @noble (independent of this crate) and
/// accepted by mainnet intents.near `simulate_intents` (spec §12.1).
#[test]
fn golden_vectors_verify_and_bind() {
    let v: Vectors =
        near_sdk::serde_json::from_str(include_str!("../fixtures/intents_vectors.json")).unwrap();
    assert_eq!(v.salt, hex(&SALT));
    assert_eq!(v.vectors.len(), 5);
    let mut seen = vec![];
    for x in &v.vectors {
        let key = verify(&x.mp).unwrap_or_else(|e| panic!("{}: {e}", x.signer));
        assert_eq!(key.classical_implicit_id().as_deref(), Some(x.signer.as_str()));
        let b: Body<Ops> = parse_ops(&x.mp).unwrap();
        assert_eq!((b.signer_id.as_str(), b.verifying_contract.as_str()), (x.signer.as_str(), v.ta.as_str()));
        assert_eq!(b.items, vec![near_sdk::serde_json::json!({"op": "rotate_salt"})]);
        assert_eq!(iso_ns("2026-09-30T17:46:52.602Z"), Some(b.deadline_ns));
        assert_eq!(check_nonce(&b.nonce, &SALT, b.deadline_ns, NOW), Ok(b.deadline_ns));
        match &x.mp {
            MultiPayload::Erc191 { payload, .. } => assert_eq!(hex(&erc191_hash(payload)), x.hash),
            MultiPayload::Nep413 { payload, .. } => {
                assert_eq!(hex(&nep413_hash(payload, &b.nonce)), x.hash);
                assert_eq!(nep413_hash(payload, &b.nonce), testkit::nep413_native_hash(payload, &b.nonce));
            }
            _ => {}
        }
        seen.push((x.mp.standard(), key.classical_kind().unwrap()));
    }
    for want in [
        (Standard::RawEd25519, OwnerKind::Ed25519),
        (Standard::Erc191, OwnerKind::Secp256k1),
        (Standard::Nep413, OwnerKind::Ed25519),
        (Standard::WebAuthn, OwnerKind::P256),
        (Standard::WebAuthn, OwnerKind::Ed25519),
    ] {
        assert!(seen.contains(&want), "{want:?}");
    }
}

#[test]
fn golden_vector_tamper_fails() {
    let v: Vectors =
        near_sdk::serde_json::from_str(include_str!("../fixtures/intents_vectors.json")).unwrap();
    for x in v.vectors {
        let mut mp = x.mp.clone();
        match &mut mp {
            MultiPayload::Nep413 { payload, .. } => {
                payload.message = payload.message.replace("rotate", "rotatE")
            }
            MultiPayload::Erc191 { payload, .. }
            | MultiPayload::RawEd25519 { payload, .. }
            | MultiPayload::WebAuthn { payload, .. }
            | MultiPayload::MlDsa65 { payload, .. } => *payload = payload.replace("rotate", "rotatE"),
            MultiPayload::Hybrid { .. } => unreachable!("golden vectors are classical"),
        }
        let want = if matches!(mp, MultiPayload::WebAuthn { .. }) { E_WEBAUTHN } else { E_SIG };
        match (verify(&mp), &mp) {
            // erc191 recovers SOME key from any hash: it just is not the signer's
            (Ok(k), MultiPayload::Erc191 { .. }) => {
                assert_ne!(k.classical_implicit_id().as_deref(), Some(x.signer.as_str()))
            }
            (r, _) => assert_eq!(r, Err(want), "{}", x.signer),
        }
    }
}

// ---------------------------------------------------------------- every arm, testkit round trip

#[test]
fn every_arm_round_trips() {
    let dl = NOW + 60_000_000_000;
    for (s, stds) in signers() {
        for std in stds {
            let mp = s.sign_ops(std, &spec(&s, dl, nonce(dl)));
            assert_eq!(mp.standard(), std);
            assert_eq!(verify(&mp), Ok(s.public_key()), "{std:?}");
            assert_eq!(s.public_key().classical_implicit_id().as_deref(), Some(s.owner_id().as_str()));
            let b: Body<Ops> = parse_ops(&mp).unwrap();
            assert_eq!(b.signer_id, s.owner_id());
            assert_eq!(b.verifying_contract, TA);
            assert_eq!(b.deadline_ns, dl / 1_000_000 * 1_000_000);
            assert_eq!(b.nonce, nonce(dl));
            // serde round trip of the envelope (what the relayer forwards)
            let j = near_sdk::serde_json::to_string(&mp).unwrap();
            assert_eq!(near_sdk::serde_json::from_str::<MultiPayload>(&j).unwrap(), mp);
        }
    }
}

#[test]
fn intents_body_for_the_factory() {
    let s = Signer::p256("creator");
    let mut b = spec(&s, NOW + 1, nonce(NOW + 1));
    b.verifying_contract = "intents.near".into();
    b.items_json = r#"[{"intent":"auth_call","contract_id":"trade.unrlzd.near","msg":"{}","attached_deposit":"1","min_gas":"200000000000000"}]"#.into();
    let mp = s.sign_intents(Standard::WebAuthn, &b);
    assert_eq!(verify(&mp), Ok(s.public_key()));
    let body: Body<Ops> = parse_intents(&mp).unwrap();
    assert_eq!(body.verifying_contract, "intents.near");
    assert_eq!(body.items.len(), 1);
    // an intents body is not an ops body and vice versa (spec §10: schemas differ)
    assert_eq!(parse_ops::<Ops>(&mp).err(), Some(E_PAYLOAD));
    let ta = s.sign_ops(Standard::WebAuthn, &spec(&s, NOW + 1, nonce(NOW + 1)));
    assert_eq!(parse_intents::<Ops>(&ta).err(), Some(E_PAYLOAD));
    let e = Signer::ed25519("n");
    let mut b = spec(&e, NOW + 1, nonce(NOW + 1));
    b.verifying_contract = "intents.near".into();
    let n = e.sign_intents(Standard::Nep413, &b);
    assert_eq!(parse_intents::<Ops>(&n).map(|b| b.verifying_contract), Ok("intents.near".into()));
}

// ---------------------------------------------------------------- negative signatures

#[test]
fn erc191_v27_and_high_s_refused() {
    let s = Signer::secp256k1("k1");
    let mp = s.erc191(&spec(&s, NOW, nonce(NOW)).text("ops"));
    assert!(verify(&mp).is_ok());
    // v = 27/28: our own E_SIG before the host (which would abort the call)
    assert_eq!(verify(&with_v27(&mp)), Err(E_SIG));
    // the high-s twin is a valid ECDSA signature; the host malleability flag refuses it
    assert_eq!(verify(&with_high_s(&mp)), Err(E_SIG));
    let MultiPayload::Erc191 { signature, .. } = &mp else { unreachable!() };
    let mut b = near_sdk::bs58::decode(&signature[10..]).into_vec().unwrap();
    for v in [2u8, 3, 4, 255] {
        b[64] = v;
        let m = MultiPayload::Erc191 {
            payload: mp.text().into(),
            signature: format!("secp256k1:{}", near_sdk::bs58::encode(&b).into_string()),
        };
        assert_eq!(verify(&m), Err(E_SIG), "v={v}");
    }
}

#[test]
fn p256_high_s_refused_low_s_accepted() {
    let s = Signer::p256("r1");
    let mp = s.webauthn(&spec(&s, NOW, nonce(NOW)).text("ops"));
    assert_eq!(verify(&mp), Ok(s.public_key()));
    assert_eq!(verify(&with_high_s(&mp)), Err(E_HIGH_S));
    // and the twin of the twin (low again) passes
    assert_eq!(verify(&with_high_s(&with_high_s(&mp))), Ok(s.public_key()));
}

#[test]
fn webauthn_flags_type_and_challenge() {
    let text = spec(&Signer::p256("r1"), NOW, nonce(NOW)).text("ops");
    for s in [Signer::p256("r1"), Signer::ed25519("ed")] {
        assert!(verify(&s.webauthn_with(&text, FLAGS_UP_UV, "webauthn.get")).is_ok());
        // UV missing (UP only), UP missing, BS without BE: refused (intents ignores UV)
        for flags in [0x01, 0x04, 0x00, 0x15] {
            assert_eq!(verify(&s.webauthn_with(&text, flags, "webauthn.get")), Err(E_WEBAUTHN), "{flags:#x}");
        }
        // BE + BS (a synced passkey) and BE alone: fine
        for flags in [0x1d, 0x0d, 0x45] {
            assert!(verify(&s.webauthn_with(&text, flags, "webauthn.get")).is_ok(), "{flags:#x}");
        }
        assert_eq!(verify(&s.webauthn_with(&text, FLAGS_UP_UV, "webauthn.create")), Err(E_WEBAUTHN));
        // challenge bound to the payload: swap the payload
        let mut mp = s.webauthn(&text);
        if let MultiPayload::WebAuthn { payload, .. } = &mut mp {
            payload.push(' ');
        }
        assert_eq!(verify(&mp), Err(E_WEBAUTHN));
        // short authenticator data
        let mut mp = s.webauthn(&text);
        if let MultiPayload::WebAuthn { authenticator_data, .. } = &mut mp {
            *authenticator_data = URL_SAFE_NO_PAD.encode([5u8; 36]);
        }
        assert_eq!(verify(&mp), Err(E_WEBAUTHN));
        // padded base64 is not base64url-nopad
        let mut mp = s.webauthn(&text);
        if let MultiPayload::WebAuthn { authenticator_data, .. } = &mut mp {
            authenticator_data.push('=');
        }
        assert_eq!(verify(&mp), Err(E_WEBAUTHN));
    }
}

#[test]
fn wrong_key_and_encodings_refused() {
    let text = spec(&Signer::ed25519("ed"), NOW, nonce(NOW)).text("ops");
    let a = Signer::ed25519("ed");
    let b = Signer::ed25519("other");
    let mut mp = a.raw_ed25519(&text);
    if let MultiPayload::RawEd25519 { public_key, .. } = &mut mp {
        *public_key = b.public_key().to_string();
    }
    assert_eq!(verify(&mp), Err(E_SIG));
    for bad in ["ed25519:", "ed25519:1111", "secp256k1:abc", "p256:zz", "", "ED25519:x"] {
        let mut m = a.raw_ed25519(&text);
        if let MultiPayload::RawEd25519 { public_key, .. } = &mut m {
            *public_key = bad.into();
        }
        assert_eq!(verify(&m), Err(E_SIG), "{bad}");
        assert_eq!(PublicKey::parse(bad), Err(E_KEY_FORMAT));
    }
    // a P-256 signature string on an ed25519 key, and the reverse
    let r = Signer::p256("r1").webauthn(&text);
    let e = a.webauthn(&text);
    if let (MultiPayload::WebAuthn { signature: rs, .. }, MultiPayload::WebAuthn { signature: es, .. }) =
        (&r, &e)
    {
        let mut x = r.clone();
        if let MultiPayload::WebAuthn { signature, .. } = &mut x {
            *signature = es.clone();
        }
        assert_eq!(verify(&x), Err(E_SIG));
        let mut y = e.clone();
        if let MultiPayload::WebAuthn { signature, .. } = &mut y {
            *signature = rs.clone();
        }
        assert_eq!(verify(&y), Err(E_SIG));
    }
}

// ---------------------------------------------------------------- body shape

fn raw(text: &str) -> MultiPayload {
    Signer::ed25519("ed").raw_ed25519(text)
}

#[test]
fn body_shape_rules() {
    let s = Signer::ed25519("ed");
    let good = spec(&s, NOW, nonce(NOW)).text("ops");
    assert!(parse_ops::<Ops>(&raw(&good)).is_ok());
    // key order is free (the TA parses as-is, never re-serialises)
    let n = STANDARD.encode(nonce(NOW));
    let reordered = format!(
        r#"{{"ops":[{{"op":"rotate_salt"}}],"nonce":"{n}","deadline":"{}","verifying_contract":"{TA}","signer_id":"{}"}}"#,
        iso(NOW),
        s.owner_id()
    );
    assert!(parse_ops::<Ops>(&raw(&reordered)).is_ok());
    let cases: Vec<(String, &str)> = vec![
        (good.replace(r#""ops""#, r#""ops":[],"extra":1,"x""#), E_PAYLOAD), // unknown key
        (good.replace(r#""signer_id":"#, r#""signer_id":"a","signer_id":"#), E_PAYLOAD), // duplicate
        (good.replacen('{', "[", 1), E_PAYLOAD),
        (good.replace(&n, "AAAA"), E_PAYLOAD), // nonce 3 bytes
        (good.replace(&n, &STANDARD.encode([1u8; 33])), E_PAYLOAD), // 33 bytes
        (good.replace(&n, &URL_SAFE_NO_PAD.encode(nonce(NOW))), E_PAYLOAD), // base64url
        (good.replace(&iso(NOW), "2026-09-30T17:41:52+00:00"), E_DEADLINE),
        (good.replace(&iso(NOW), "2026-02-30T00:00:00Z"), E_DEADLINE),
        (good.replace(&iso(NOW), "2026-09-30 17:41:52Z"), E_DEADLINE),
        (good.replace(&iso(NOW), "2026-09-30T17:41:52.1234567890Z"), E_DEADLINE),
        (good.replace(r#""ops""#, r#""op""#), E_PAYLOAD),
    ];
    for (t, want) in cases {
        assert_eq!(parse_ops::<Ops>(&raw(&t)).err(), Some(want), "{t}");
    }
    let big = good.replace(r#"[{"op":"rotate_salt"}]"#, &format!("[\"{}\"]", "x".repeat(MAX_PAYLOAD_LEN)));
    assert_eq!(parse_ops::<Ops>(&raw(&big)).err(), Some(E_PAYLOAD_SIZE));
    // nep413: callbackUrl refused, recipient = verifying_contract
    let mut mp = s.nep413(&spec(&s, NOW, nonce(NOW)).nep413_message("ops"), nonce(NOW), TA);
    assert!(parse_ops::<Ops>(&mp).is_ok());
    if let MultiPayload::Nep413 { payload, .. } = &mut mp {
        payload.callback_url = Some("https://x".into());
    }
    assert_eq!(parse_ops::<Ops>(&mp).err(), Some(E_PAYLOAD));
    // a full body inside a nep413 message is refused (verifying_contract/nonce are not message keys)
    let nm = s.nep413(&good, nonce(NOW), TA);
    assert_eq!(parse_ops::<Ops>(&nm).err(), Some(E_PAYLOAD));
}

#[test]
fn envelope_deny_unknown_fields() {
    let s = Signer::ed25519("ed");
    let mp = s.raw_ed25519(&spec(&s, NOW, nonce(NOW)).text("ops"));
    let mut v = near_sdk::serde_json::to_value(&mp).unwrap();
    v["extra"] = 1.into();
    assert!(near_sdk::serde_json::from_value::<MultiPayload>(v.clone()).is_err());
    v.as_object_mut().unwrap().remove("extra");
    v["standard"] = "tip191".into();
    assert!(near_sdk::serde_json::from_value::<MultiPayload>(v).is_err());
    let n = s.nep413("{}", nonce(NOW), TA);
    let mut v = near_sdk::serde_json::to_value(&n).unwrap();
    v["payload"]["callback_url"] = "x".into(); // snake_case is unknown (camelCase only)
    assert!(near_sdk::serde_json::from_value::<MultiPayload>(v).is_err());
}

// ---------------------------------------------------------------- deadline and nonce

#[test]
fn deadline_window() {
    let ttl = OWNER_PAYLOAD_TTL_NS;
    assert_eq!(check_deadline(NOW, NOW, ttl), Ok(()));
    assert_eq!(check_deadline(NOW + ttl, NOW, ttl), Ok(()));
    assert_eq!(check_deadline(NOW - 1, NOW, ttl), Err(E_DEADLINE));
    assert_eq!(check_deadline(NOW + ttl + 1, NOW, ttl), Err(E_DEADLINE));
}

#[test]
fn nonce_rules() {
    let dl = NOW + 60_000_000_000;
    let n = versioned_nonce(SALT, dl, [9; 15]);
    assert_eq!(check_nonce(&n, &SALT, dl, NOW), Ok(dl));
    assert_eq!(check_nonce(&n, &[0, 0, 0, 0], dl, NOW), Err(E_NONCE_SALT));
    let mut m = n;
    m[0] ^= 1;
    assert_eq!(check_nonce(&m, &SALT, dl, NOW), Err(E_NONCE_SALT)); // magic
    let mut m = n;
    m[4] = 1;
    assert_eq!(check_nonce(&m, &SALT, dl, NOW), Err(E_NONCE_SALT)); // version
                                                                    // nonce deadline < payload deadline, > now + TTL, negative
    assert_eq!(check_nonce(&n, &SALT, dl + 1, NOW), Err(E_NONCE_DEADLINE));
    let far = versioned_nonce(SALT, NOW + OWNER_PAYLOAD_TTL_NS + 1, [9; 15]);
    assert_eq!(check_nonce(&far, &SALT, dl, NOW), Err(E_NONCE_DEADLINE));
    let mut neg = n;
    neg[9..17].copy_from_slice(&(-1i64).to_le_bytes());
    assert_eq!(check_nonce(&neg, &SALT, 0, NOW), Err(E_NONCE_DEADLINE));
    // a legacy (unversioned, random) nonce is refused
    assert_eq!(check_nonce(&[7; 32], &SALT, dl, NOW), Err(E_NONCE_SALT));
}

#[test]
fn nonce_store_prune_bound_and_no_reuse() {
    let mut st = NonceStore::default();
    let mut floor = 0;
    for i in 0..MAX_OWNER_NONCES as u64 {
        st.insert(versioned_nonce(SALT, NOW + 10 + i, [i as u8; 15]), NOW + 10 + i, &mut floor, NOW).unwrap();
    }
    let first = versioned_nonce(SALT, NOW + 10, [0; 15]);
    assert_eq!(st.insert(first, NOW + 10, &mut floor, NOW), Err(E_NONCE_USED));
    assert_eq!(st.live(NOW), MAX_OWNER_NONCES);
    assert_eq!(floor, 0, "nothing evicted at 32");
    // time passes: the first entry expires and is pruned (no eviction, the floor stays); its nonce
    // can no longer pass the deadline checks, so pruning never makes it reusable
    let later = NOW + 11;
    assert_eq!(st.check(&[1; 32], later + 5, floor, later), Ok(()));
    st.insert([1; 32], later + 5, &mut floor, later).unwrap();
    assert!(!st.contains(&first));
    assert_eq!(floor, 0);
    assert_eq!(check_nonce(&first, &SALT, NOW + 10, later), Ok(NOW + 10));
    assert_eq!(check_deadline(NOW + 10, later, OWNER_PAYLOAD_TTL_NS), Err(E_DEADLINE));
    assert_eq!(st.0.len(), MAX_OWNER_NONCES);
}

/// 1.1.0 (M5): a full store evicts the earliest nonce deadline (the first stored of a tie, the
/// new entry included) into the floor; the floor refuses `E_NONCE_DEADLINE`, a live entry keeps
/// `E_NONCE_USED` even at the floor's deadline.
#[test]
fn nonce_store_evicts_earliest_into_the_floor() {
    let n = |d: u64, r: u8| versioned_nonce(SALT, d, [r; 15]);
    let mut st = NonceStore::default();
    let mut floor = 0;
    // 32 entries, deadlines NOW + 100 + 10 * (i / 2) (pairs tied), stored newest first
    let d = |i: u64| NOW + 100 + 10 * (i / 2);
    for i in (0..32u64).rev() {
        st.insert(n(d(i), i as u8), d(i), &mut floor, NOW).unwrap();
    }
    // the 33rd: the tie at NOW + 100 is entries 1 then 0 in storage order; 1 goes, 0 stays
    st.insert(n(NOW + 500, 99), NOW + 500, &mut floor, NOW).unwrap();
    assert_eq!((st.0.len(), floor), (MAX_OWNER_NONCES, NOW + 100));
    assert!(!st.contains(&n(d(1), 1)) && st.contains(&n(d(0), 0)));
    assert_eq!(st.check(&n(d(1), 1), d(1), floor, NOW), Err(E_NONCE_DEADLINE));
    assert_eq!(st.check(&n(d(0), 0), d(0), floor, NOW), Err(E_NONCE_USED));
    // a fresh nonce at the floor is refused like the evicted one; one above it is not
    assert_eq!(st.check(&n(NOW + 100, 200), NOW + 100, floor, NOW), Err(E_NONCE_DEADLINE));
    assert_eq!(st.check(&n(NOW + 101, 200), NOW + 101, floor, NOW), Ok(()));
    // NOW + 105 evicts entry 0 (NOW + 100): the floor stays
    st.insert(n(NOW + 105, 201), NOW + 105, &mut floor, NOW).unwrap();
    assert_eq!(floor, NOW + 100);
    assert!(!st.contains(&n(d(0), 0)));
    // a new entry earlier than every stored one is the one evicted: accepted, then refused
    st.insert(n(NOW + 103, 202), NOW + 103, &mut floor, NOW).unwrap();
    assert_eq!((st.0.len(), floor), (MAX_OWNER_NONCES, NOW + 103));
    assert!(!st.contains(&n(NOW + 103, 202)));
    assert_eq!(st.check(&n(NOW + 103, 202), NOW + 103, floor, NOW), Err(E_NONCE_DEADLINE));
    assert_eq!(st.check(&n(NOW + 105, 201), NOW + 105, floor, NOW), Err(E_NONCE_USED));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    /// Any sequence of fresh payloads and replays: the store stays at <= 32; every nonce once
    /// accepted is refused while its deadline still lets it pass the deadline checks; a fresh
    /// nonce is refused only at or below the floor (`E_NONCE_DEADLINE`), and the floor never
    /// falls; `check` decides as `insert` does.
    #[test]
    fn nonce_store_bounded_and_never_replays(
        steps in prop::collection::vec((0u64..50, 0u64..400, any::<bool>(), any::<usize>()), 1..300)
    ) {
        let mut st = NonceStore::default();
        let mut floor = 0u64;
        let mut now = NOW;
        let mut used: Vec<([u8; 32], u64)> = vec![];
        for (k, (adv, ttl, replay, pick)) in steps.into_iter().enumerate() {
            now += adv;
            if replay && !used.is_empty() {
                let (nonce, nd) = used[pick % used.len()];
                if nd >= now {
                    let r = st.check(&nonce, nd, floor, now);
                    prop_assert!(r.is_err(), "replay accepted");
                    let mut s2 = st.clone();
                    let mut f2 = floor;
                    prop_assert_eq!(s2.insert(nonce, nd, &mut f2, now), r);
                }
                continue;
            }
            let mut r = [0u8; 15];
            r[..8].copy_from_slice(&(k as u64).to_le_bytes());
            let nd = now + ttl;
            let nonce = versioned_nonce(SALT, nd, r);
            let view = st.check(&nonce, nd, floor, now);
            let before = floor;
            let got = st.insert(nonce, nd, &mut floor, now);
            prop_assert_eq!(view, got);
            prop_assert!(floor >= before);
            match got {
                Ok(()) => used.push((nonce, nd)),
                Err(e) => {
                    prop_assert_eq!(e, E_NONCE_DEADLINE);
                    prop_assert!(nd <= floor);
                }
            }
            prop_assert!(st.0.len() <= MAX_OWNER_NONCES);
        }
    }
}

// ---------------------------------------------------------------- ids, kinds, keys

#[test]
fn owner_kind_id_rule() {
    assert_eq!(OwnerKind::from_id(&"a".repeat(64)), OwnerKind::Ed25519);
    assert_eq!(OwnerKind::from_id(&format!("0x{}", "0".repeat(40))), OwnerKind::Secp256k1);
    for named in [
        "alice.near",
        &"A".repeat(64),
        &"a".repeat(63),
        &format!("0x{}", "A".repeat(40)),
        "0x12",
        &format!("0X{}", "0".repeat(40)),
    ] {
        assert_eq!(OwnerKind::from_id(named), OwnerKind::Named, "{named}");
    }
    assert!(!OwnerKind::Named.is_signer() && OwnerKind::P256.is_signer());
    assert_eq!(home_for(Standard::RawEd25519), Home::Solana);
    for s in [Standard::Nep413, Standard::WebAuthn, Standard::Erc191] {
        assert_eq!(home_for(s), Home::Near);
    }
    // json shape the factory sends
    let j =
        near_sdk::serde_json::to_string(&OwnerAuthInit { kind: OwnerKind::P256, home: Home::Near }).unwrap();
    assert_eq!(j, r#"{"kind":"P256","home":"Near"}"#);
}

#[test]
fn key_strings_round_trip_and_ids_match_host() {
    for (s, _) in signers() {
        let k = s.public_key();
        assert_eq!(PublicKey::parse(&k.to_string()), Ok(k.clone()));
        // host keccak (implicit_id) == native keccak (testkit)
        assert_eq!(k.classical_implicit_id().as_deref(), Some(s.owner_id().as_str()));
        assert!(OwnerKind::from_id(&s.owner_id()).is_signer());
        let j = near_sdk::serde_json::to_string(&k).unwrap();
        assert_eq!(near_sdk::serde_json::from_str::<PublicKey>(&j).unwrap(), k);
    }
    // the p256 id differs from the k1 id of the same 64 bytes (domain "p256")
    let b = [3u8; 64];
    assert_ne!(PublicKey::P256(b).classical_implicit_id(), PublicKey::Secp256k1(b).classical_implicit_id());
    assert_eq!(unhex32(&"ab".repeat(32)), Some([0xab; 32]));
    assert_eq!(unhex32(&"AB".repeat(32)), None);
}

#[test]
fn small_order_ed25519_matches_dalek() {
    use curve25519_dalek::constants::EIGHT_TORSION;
    for p in EIGHT_TORSION {
        let mut e = p.compress().to_bytes();
        assert!(is_small_order_ed25519(&e), "{e:?}");
        e[31] ^= 0x80; // other sign bit
        assert!(is_small_order_ed25519(&e));
    }
    // non-canonical encodings of y = 0, 1 (y + p)
    let mut p0 = [0xff; 32];
    p0[31] = 0x7f;
    p0[0] = 0xed;
    assert!(is_small_order_ed25519(&p0));
    p0[0] = 0xee;
    assert!(is_small_order_ed25519(&p0));
    for (s, _) in signers() {
        if let PublicKey::Ed25519(k) = s.public_key() {
            assert!(!is_small_order_ed25519(&k));
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Random 32-byte encodings: ours == dalek's is_small_order for every decodable point.
    #[test]
    fn prop_small_order_agrees_with_dalek(b in any::<[u8; 32]>()) {
        if let Some(p) = curve25519_dalek::edwards::CompressedEdwardsY(b).decompress() {
            prop_assert_eq!(is_small_order_ed25519(&b), p.is_small_order());
        }
    }

    /// iso_ns(testkit::iso(t)) == t (ms precision) for every ms in 1970..2500.
    #[test]
    fn prop_iso_round_trip(ms in 0u64..16_725_225_600_000) {
        let t = ms * 1_000_000;
        prop_assert_eq!(iso_ns(&iso(t)), Some(t));
    }

    /// Arbitrary strings never panic the parsers; anything accepted re-validates.
    #[test]
    fn prop_iso_never_panics(s in "\\PC{0,40}") {
        let _ = iso_ns(&s);
    }

    /// Flipping any byte of any signed text breaks the signature (or the challenge).
    #[test]
    fn prop_tamper_any_byte(i in 0usize..200, arm in 0usize..5) {
        // Fresh mocked chain per case: gas is metered per thread, so 20k cases of real signature
        // checks on one mock hit GasLimitExceeded (~7.2k cases) in the harness, not the code.
        near_sdk::testing_env!(near_sdk::test_utils::VMContextBuilder::new().build());
        let (s, std) = [
            (Signer::ed25519("ed"), Standard::RawEd25519),
            (Signer::ed25519("ed"), Standard::Nep413),
            (Signer::ed25519("ed"), Standard::WebAuthn),
            (Signer::secp256k1("k1"), Standard::Erc191),
            (Signer::p256("r1"), Standard::WebAuthn),
        ][arm].clone();
        let mp = s.sign_ops(std, &spec(&s, NOW, nonce(NOW)));
        let mut t = mp.clone();
        let text = match &mut t {
            MultiPayload::Nep413 { payload, .. } => &mut payload.message,
            MultiPayload::Erc191 { payload, .. }
            | MultiPayload::RawEd25519 { payload, .. }
            | MultiPayload::WebAuthn { payload, .. }
            | MultiPayload::MlDsa65 { payload, .. } => payload,
            MultiPayload::Hybrid { .. } => unreachable!(),
        };
        let i = i % text.len();
        let c = text.as_bytes()[i];
        let r = if c.is_ascii_alphanumeric() { if c == b'a' { 'b' } else { 'a' } } else { return Ok(()) };
        text.replace_range(i..i + 1, &r.to_string());
        match verify(&t) {
            Ok(k) => prop_assert_ne!(k, s.public_key()),
            Err(e) => prop_assert!(e == E_SIG || e == E_WEBAUTHN),
        }
    }

    /// Random JSON-ish noise as a payload never panics parse_ops.
    #[test]
    fn prop_parse_never_panics(t in "\\PC{0,300}") {
        let _ = parse_ops::<Ops>(&raw(&t));
    }
}

/// V16-14 (internal review): the PoC flipped. A P-256 key with the real X and a different Y of
/// the same parity is off the curve: refused by `verify` (E_SIG) and by `PublicKey::parse`.
/// RED before: `verify` returned the forged key.
#[test]
fn v16_14_p256_off_curve_key_refused() {
    let s = Signer::p256("r1");
    let mp = s.webauthn(&spec(&s, NOW, nonce(NOW)).text("ops"));
    let MultiPayload::WebAuthn { payload, public_key, signature, client_data_json, authenticator_data } = mp
    else {
        panic!()
    };
    let PublicKey::P256(mut k) = PublicKey::parse(&public_key).unwrap() else { panic!() };
    k[40] ^= 0x55;
    let forged = PublicKey::P256(k);
    let mp2 = MultiPayload::WebAuthn {
        payload,
        public_key: forged.to_string(),
        signature,
        client_data_json,
        authenticator_data,
    };
    assert_eq!(verify(&mp2), Err(E_SIG));
    assert_eq!(PublicKey::parse(&forged.to_string()), Err(E_KEY_FORMAT));
    assert!(!p256_on_curve(&[0u8; 64]));
    assert!(!p256_on_curve(&[0xff; 64]));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Every real P-256 public key (and its negation, x ‖ p − y) is on the curve; a changed
    /// coordinate is not.
    #[test]
    fn prop_p256_on_curve_matches_real_keys(seed in any::<[u8; 32]>(), flip in 0usize..64, bit in 0u8..8) {
        let Ok(sk) = p256::ecdsa::SigningKey::from_slice(&seed) else { return Ok(()) };
        let pt = sk.verifying_key().to_encoded_point(false);
        let xy: [u8; 64] = pt.as_bytes()[1..].try_into().unwrap();
        prop_assert!(p256_on_curve(&xy));
        let mut t = xy;
        t[flip] ^= 1 << bit;
        prop_assert!(!p256_on_curve(&t));
    }
}

/// 1.1.0 (A-14 / UNR-C-11): an auth key must decode to a point of its curve. RED on 1.0.0: `parse`
/// accepted any 32 / 64 bytes for ed25519 / secp256k1.
#[test]
fn a14_parse_refuses_keys_off_their_curve() {
    // y = 2 is not the y of any edwards25519 point (checked against curve25519-dalek below)
    let mut y2 = [0u8; 32];
    y2[0] = 2;
    let bad_ed = format!("ed25519:{}", near_sdk::bs58::encode(y2).into_string());
    assert_eq!(PublicKey::parse(&bad_ed), Err(E_KEY_FORMAT));
    assert!(curve25519_dalek::edwards::CompressedEdwardsY(y2).decompress().is_none());
    // y >= p
    let mut big = [0xffu8; 32];
    big[31] = 0x7f;
    assert!(!ed25519_decompresses(&big));
    // x = 0 with the sign bit set (y = 1 is the identity: x = 0)
    let mut one_neg = [0u8; 32];
    one_neg[0] = 1;
    assert!(ed25519_decompresses(&one_neg));
    one_neg[31] |= 0x80;
    assert!(!ed25519_decompresses(&one_neg));
    // y = p − 1 (= −1): x = 0 too
    let mut m1 = [0xffu8; 32];
    m1[0] = 0xec;
    m1[31] = 0x7f;
    assert!(ed25519_decompresses(&m1));
    m1[31] |= 0x80;
    assert!(!ed25519_decompresses(&m1));
    // y = p exactly (non-canonical 0) and y = p + 1 (non-canonical 1): refused (RFC 8032)
    let mut p0 = [0xffu8; 32];
    p0[0] = 0xed;
    p0[31] = 0x7f;
    assert!(!ed25519_decompresses(&p0));
    p0[0] = 0xee;
    assert!(!ed25519_decompresses(&p0));
    // the base point, and its negation
    let mut bp = curve25519_dalek::constants::ED25519_BASEPOINT_COMPRESSED.to_bytes();
    assert!(ed25519_decompresses(&bp));
    bp[31] ^= 0x80;
    assert!(ed25519_decompresses(&bp));
    // secp256k1: (0, 0) and a real key with a changed Y
    let bad_k1 = format!("secp256k1:{}", near_sdk::bs58::encode([0u8; 64]).into_string());
    assert_eq!(PublicKey::parse(&bad_k1), Err(E_KEY_FORMAT));
    let s = Signer::secp256k1("k1");
    let PublicKey::Secp256k1(mut k) = s.public_key() else { panic!() };
    assert!(secp256k1_on_curve(&k));
    k[63] ^= 1;
    assert!(!secp256k1_on_curve(&k));
    // real keys of every curve still parse
    for (s, _) in signers() {
        let pk = s.public_key();
        assert_eq!(PublicKey::parse(&pk.to_string()), Ok(pk));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// `ed25519_decompresses` agrees with curve25519-dalek on any 32 bytes (dalek also takes the 19
    /// non-canonical y >= p, which random bytes never hit; the fixed vectors above pin those).
    #[test]
    fn prop_ed25519_decompresses_matches_dalek(b in any::<[u8; 32]>()) {
        let dalek = curve25519_dalek::edwards::CompressedEdwardsY(b).decompress().is_some();
        prop_assert_eq!(ed25519_decompresses(&b), dalek);
    }

    /// Every real public key (a scalar times the base point) and its negation decompress; with one
    /// bit of y changed, the verdict is dalek's.
    #[test]
    fn prop_ed25519_real_keys_decompress(seed in any::<[u8; 32]>(), flip in 0usize..255) {
        let pt = curve25519_dalek::constants::ED25519_BASEPOINT_POINT
            * curve25519_dalek::scalar::Scalar::from_bytes_mod_order(seed);
        let mut b = pt.compress().to_bytes();
        prop_assert!(ed25519_decompresses(&b));
        b[31] ^= 0x80;
        // x = 0 (the identity) has no negative form
        let identity = <curve25519_dalek::EdwardsPoint as curve25519_dalek::traits::Identity>::identity();
        prop_assert!(ed25519_decompresses(&b) || pt == identity);
        b[flip / 8] ^= 1 << (flip % 8);
        let dalek = curve25519_dalek::edwards::CompressedEdwardsY(b).decompress().is_some();
        prop_assert_eq!(ed25519_decompresses(&b), dalek);
    }

    /// Every real secp256k1 public key (and its negation) is on the curve; a changed coordinate is not.
    #[test]
    fn prop_secp256k1_on_curve_matches_real_keys(seed in any::<[u8; 32]>(), flip in 0usize..64, bit in 0u8..8) {
        let Ok(sk) = k256::ecdsa::SigningKey::from_slice(&seed) else { return Ok(()) };
        let pt = sk.verifying_key().to_encoded_point(false);
        let xy: [u8; 64] = pt.as_bytes()[1..].try_into().unwrap();
        prop_assert!(secp256k1_on_curve(&xy));
        let mut t = xy;
        t[flip] ^= 1 << bit;
        prop_assert!(!secp256k1_on_curve(&t));
    }
}

/// 1.1.0: the field arithmetic behind the point checks, at its edges (p − 1 squared, a carry out of 2^256 in
/// secp256k1's field, a value in [2p, 2^256) that needs two subtractions in 2^255 − 19's).
#[test]
fn a14_field_arithmetic_edges() {
    for f in [&F25519, &FK1] {
        let one: U256 = [1, 0, 0, 0];
        let pm1 = u256_sub(&f.p, &one);
        let pm2 = u256_sub(&pm1, &one);
        assert_eq!(f.add(&pm1, &pm1), pm2, "(p − 1) + (p − 1) = p − 2");
        assert_eq!(f.mul(&pm1, &pm1), one, "(−1)² = 1");
        assert_eq!(f.sub(&[0; 4], &one), pm1, "0 − 1 = p − 1");
        assert_eq!(f.sub(&one, &one), [0; 4]);
        assert_eq!(f.pow(&pm1, &[2, 0, 0, 0]), one);
        assert_eq!(f.mul(&f.mul(&pm2, &pm2), &[4, 0, 0, 0]), [16, 0, 0, 0], "(−2)² · 4 = 16");
    }
    // 2p + 5 < 2^256 = 2p + 38 reduces to 5 (two subtractions)
    let p = F25519.p;
    let mut two_p = [0u64; 4];
    let mut carry = 0u128;
    for i in 0..4 {
        let t = p[i] as u128 * 2 + carry;
        two_p[i] = t as u64;
        carry = t >> 64;
    }
    let mut x = two_p;
    x[0] += 5;
    assert_eq!(F25519.norm(x), [5, 0, 0, 0]);
    // Fermat: a^(p−1) = 1 for a ≠ 0
    for f in [&F25519, &FK1] {
        let e = u256_sub(&f.p, &[1, 0, 0, 0]);
        assert_eq!(f.pow(&[12_345, 0, 0, 7], &e), [1, 0, 0, 0]);
    }
}

#[test]
fn pqc_ml_dsa_65_and_hybrid_round_trip_and_negatives() {
    near_sdk::testing_env!(near_sdk::test_utils::VMContextBuilder::new().build());
    let pq = testkit::PqSigner::random();
    let pq2 = testkit::PqSigner::random();
    let k = pq.public_key();
    assert!(k.is_post_quantum());
    assert_eq!(k.classical_kind(), None);
    assert_eq!(k.classical_implicit_id(), None);
    assert_eq!(PublicKey::parse(&k.to_string()), Ok(k.clone()));
    assert_eq!(ml_dsa_65_hash(&pq.raw_pk()), pq.hash());

    // All-zero ML-DSA-65 handle rejected
    let zero_handle = ml_dsa_65_hash_str(&[0u8; 32]);
    assert_eq!(parse_ml_dsa_65_hash(&zero_handle), None);
    assert_eq!(PublicKey::parse(&zero_handle), Err(E_KEY_FORMAT));

    // Borsh compatibility: variants 0/1/2/3 round-trip with expected discriminant
    let borsh_pq = near_sdk::borsh::to_vec(&k).unwrap();
    assert_eq!(borsh_pq[0], 3, "MlDsa65Hash MUST be Borsh discriminant 3");
    assert_eq!(near_sdk::borsh::from_slice::<PublicKey>(&borsh_pq).unwrap(), k);
    let ed = Signer::ed25519("borsh").public_key();
    assert_eq!(near_sdk::borsh::to_vec(&ed).unwrap()[0], 0);

    // Pure MlDsa65 payload verifies, parses ops, JSON round-trips
    let classical_ed = Signer::ed25519("pqc-owner");
    let b = spec(&classical_ed, NOW, nonce(NOW));
    let mp_pq = pq.sign_ops(&b);
    let json_pq = near_sdk::serde_json::to_string(&mp_pq).unwrap();
    let decoded_pq: MultiPayload = near_sdk::serde_json::from_str(&json_pq).unwrap();
    assert_eq!(decoded_pq, mp_pq);
    assert_eq!(decoded_pq.standard(), Standard::MlDsa65);
    assert!(parse_ops::<Ops>(&decoded_pq).is_ok());
    let v_pq = verify_sig(&decoded_pq).unwrap();
    assert_eq!(v_pq, VerifiedSig { key: k.clone(), pq_key: None });

    // Pure MlDsa65 negatives: tampered payload, wrong pk, wrong len, malformed 0xFF bytes
    let mut bad_payload = mp_pq.clone();
    if let MultiPayload::MlDsa65 { payload, .. } = &mut bad_payload {
        payload.push(' ');
    }
    assert_eq!(verify_sig(&bad_payload), Err(E_SIG));
    let mut wrong_pk = mp_pq.clone();
    if let MultiPayload::MlDsa65 { public_key, .. } = &mut wrong_pk {
        *public_key = pq2.pk_b64();
    }
    assert_eq!(verify_sig(&wrong_pk), Err(E_SIG));
    let short_pk = MultiPayload::MlDsa65 {
        payload: b.text("ops"),
        public_key: STANDARD.encode([1u8; 32]),
        signature: STANDARD.encode([2u8; ML_DSA_65_SIG_LEN]),
    };
    assert_eq!(verify_sig(&short_pk), Err(E_SIG));
    let malformed = MultiPayload::MlDsa65 {
        payload: b.text("ops"),
        public_key: STANDARD.encode([0xFFu8; ML_DSA_65_PK_LEN]),
        signature: STANDARD.encode([0xFFu8; ML_DSA_65_SIG_LEN]),
    };
    assert_eq!(verify_sig(&malformed), Err(E_SIG));

    // Hybrid across ALL 4 classical standards (RawEd25519, Nep413, Erc191, WebAuthn P-256 & Ed25519)
    for (s, stds) in signers() {
        for std in stds {
            let bs = spec(&s, NOW, nonce(NOW));
            let hyb = pq.sign_hybrid_ops(&s, std, &bs);
            let j = near_sdk::serde_json::to_string(&hyb).unwrap();
            let dec: MultiPayload = near_sdk::serde_json::from_str(&j).unwrap();
            assert_eq!(dec, hyb);
            assert_eq!(dec.standard(), Standard::Hybrid);
            let parsed = parse_ops::<Ops>(&dec).expect("parse hybrid ops");
            assert_eq!(parsed.signer_id, s.owner_id());
            let vs = verify_sig(&dec).expect("verify hybrid");
            assert_eq!(vs.key, s.public_key());
            assert_eq!(vs.pq_key, Some(k.clone()));
        }
    }

    // Hybrid NEP-413 binds recipient & nonce under PQ sig (quantum replay prevention)
    let bs_nep = spec(&classical_ed, NOW, nonce(NOW));
    let hyb_nep = pq.sign_hybrid_ops(&classical_ed, Standard::Nep413, &bs_nep);
    let mut retargeted = hyb_nep.clone();
    if let MultiPayload::Hybrid { classical, .. } = &mut retargeted {
        let new_nonce = nonce(NOW + 1_000_000_000);
        **classical = classical_ed.nep413(
            &bs_nep.nep413_message("ops"),
            new_nonce,
            "other.tt.near",
        );
    }
    assert_eq!(verify_sig(&retargeted), Err(E_SIG), "retargeted NEP-413 must fail PQ verify");

    // F5: Hybrid NEP-413 rejects callback_url and recipient newline, and length-prefixes unambiguously
    let mut with_cb = classical_ed.nep413(&bs_nep.nep413_message("ops"), nonce(NOW), "a.tt.near");
    if let MultiPayload::Nep413 { payload, .. } = &mut with_cb {
        payload.callback_url = Some("https://example.com".into());
    }
    assert_eq!(hybrid_pq_message(&with_cb), Err(E_PAYLOAD));
    let mut with_nl = classical_ed.nep413(&bs_nep.nep413_message("ops"), nonce(NOW), "a.tt.near");
    if let MultiPayload::Nep413 { payload, .. } = &mut with_nl {
        payload.recipient = "a\nb".into();
    }
    assert_eq!(hybrid_pq_message(&with_nl), Err(E_PAYLOAD));
    let m1 = hybrid_pq_message(&classical_ed.nep413("cd", nonce(NOW), "ab")).unwrap();
    let m2 = hybrid_pq_message(&classical_ed.nep413("d", nonce(NOW), "abc")).unwrap();
    assert_ne!(m1, m2, "length-prefixed NEP-413 hybrid framing must be unambiguous");

    // Nested Hybrid and Hybrid{MlDsa65} rejected cleanly with E_PAYLOAD
    let hyb_ed = pq.sign_hybrid_ops(&classical_ed, Standard::RawEd25519, &b);
    let nested = MultiPayload::Hybrid {
        classical: Box::new(hyb_ed.clone()),
        pq_public_key: pq.pk_b64(),
        pq_signature: STANDARD.encode([0u8; ML_DSA_65_SIG_LEN]),
    };
    let nested_json = near_sdk::serde_json::to_string(&nested).unwrap();
    let nested_dec: MultiPayload = near_sdk::serde_json::from_str(&nested_json).unwrap();
    assert_eq!(parse_ops::<Ops>(&nested_dec), Err(E_PAYLOAD));
    assert_eq!(verify_sig(&nested_dec), Err(E_PAYLOAD));

    let hybrid_over_pq = MultiPayload::Hybrid {
        classical: Box::new(mp_pq.clone()),
        pq_public_key: pq.pk_b64(),
        pq_signature: STANDARD.encode([0u8; ML_DSA_65_SIG_LEN]),
    };
    assert_eq!(parse_ops::<Ops>(&hybrid_over_pq), Err(E_PAYLOAD));
    assert_eq!(verify_sig(&hybrid_over_pq), Err(E_PAYLOAD));

    // Hybrid tampered classical sig fails; tampered PQ sig fails
    let mut bad_pq_sig = hyb_ed.clone();
    if let MultiPayload::Hybrid { pq_signature, .. } = &mut bad_pq_sig {
        let mut raw = STANDARD.decode(&*pq_signature).unwrap();
        raw[0] ^= 1;
        *pq_signature = STANDARD.encode(raw);
    }
    assert_eq!(verify_sig(&bad_pq_sig), Err(E_SIG));

    let mut bad_cl_sig = hyb_ed;
    if let MultiPayload::Hybrid { classical, .. } = &mut bad_cl_sig {
        if let MultiPayload::RawEd25519 { signature, .. } = classical.as_mut() {
            *signature = format!("ed25519:{}", near_sdk::bs58::encode([0u8; 64]).into_string());
        }
    }
    assert_eq!(verify_sig(&bad_cl_sig), Err(E_SIG));
}
