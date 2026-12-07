//! v1.7.0 WP1 (docs/contracts/ta-final-plan.md §4 WP1, §5.12, §5.14, §5.15, §5.16 item 1): order fires.
//! Unit rows: synchronous logic driven through the real entry points (`execute`, `execute_order`,
//! `place_order`, the settle callbacks with the promise results the protocol would deliver), or pure
//! functions with their own property tests. The sandbox rows are contracts/tests/tests/v170_fires.rs;
//! the row map is contracts/audit-evidence/v170/wp1/0-checklist-map.txt.
use super::v170_config::{allocated, events, with_records};
use super::*;
use crate::fires::{self, Bound, CoSig, CoSigFields, CoSigSig, Hop, Ladder, Rf, Step, Strand};
use crate::platform::model::*;
use ed25519_dalek::{Signer, SigningKey};
use near_sdk::json_types::Base64VecU8;
use near_sdk::serde_json::{self, json, Value};

const RHEA: &str = "v2.ref-finance.near";
const DCL: &str = "dclv2.ref-labs.near";
const PLACH: &str = "dex.intear.near";
const MEME: &str = "meme.near";
const WRAP: &str = "wrap.near";
const AIDOLS: &str = "aidols.near";
const DAY: u64 = 86_400 * NS_PER_SEC;
const H: u64 = 1_000;

thread_local! {
    /// The context of the last `cx`: a fire runs on it and, refused, leaves the state as it found it
    /// (the chain reverts a failed receipt; the mocked VM keeps what ran before the panic).
    static CUR: std::cell::RefCell<Option<near_sdk::VMContext>> = const { std::cell::RefCell::new(None) };
    /// The prepaid gas (TGas) `cx` gives a call: 300 unless a row raises it (C70-83).
    static PREPAID: std::cell::Cell<u64> = const { std::cell::Cell::new(300) };
}

fn cx(pred: &str, pk: Option<PublicKey>, deposit: u128, now: u64, height: u64) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .block_timestamp(now)
        .block_height(height)
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(PREPAID.with(|p| p.get())));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    let ctx = b.build();
    CUR.with(|c| *c.borrow_mut() = Some(ctx.clone()));
    testing_env!(ctx);
}

/// Runs `f` on the last `cx`'s context; a refusal restores the storage it found (a failed receipt).
fn atomic<F: FnOnce()>(f: F) -> String {
    let ctx = CUR.with(|c| c.borrow().clone()).expect("cx first");
    let snap = near_sdk::mock::with_mocked_blockchain(|b| b.take_storage());
    let load = |s| {
        env::set_blockchain_interface(near_sdk::MockedBlockchain::new(
            ctx.clone(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            vec![],
            s,
            Default::default(),
            None,
        ))
    };
    load(snap.clone());
    let r = outcome(f);
    if r != "ok" {
        load(snap);
    }
    r
}

fn device(now: u64) {
    cx(me().as_str(), None, 0, now, H);
}

fn relayer_at(now: u64, height: u64) {
    cx(me().as_str(), Some(auto_pk()), 0, now, height);
}

fn relayer(now: u64) {
    relayer_at(now, H);
}

fn owner(now: u64) {
    cx("owner.near", None, 1, now, H);
}

fn outcome<F: FnOnce()>(f: F) -> String {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(()) => "ok".into(),
        Err(e) => {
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
    }
}

/// The base venues plus an Aidols-family pad, the automation key installed, the fixed allocation made.
fn account() -> TradingAccount {
    account_with(vec![])
}

/// `account()` with `extra` venues allowlisted too.
fn account_with(extra: Vec<Dex>) -> TradingAccount {
    ctx("tt.near", 0, NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, NEAR, T0);
    let mut c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        vec![
            Dex { id: a(RHEA), kind: DexKind::RheaClassic },
            Dex { id: a(DCL), kind: DexKind::RheaDcl },
            Dex { id: a(PLACH), kind: DexKind::Plach },
            Dex { id: a(AIDOLS), kind: DexKind::AidolsCurve(crate::venues::AidolsPad::Near) },
        ]
        .into_iter()
        .chain(extra)
        .collect(),
        a(WRAP),
        None,
        None,
        None,
    );
    owner(T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    // the AddKey lands (co-signing stays at its default: on)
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
    c.on_automation_set(auto_pk(), None, None, None, None);
    allocated();
    c
}

/// C70-26: the platform's co-signing switch (`cosign.relayer.on`) as a sync leaves it applied.
fn cosign_switch(on: bool) {
    with_records(|r| {
        let pc = r.pc.as_mut().unwrap();
        pc.atoms.retain(|(k, _)| !(k.section == S_COSIGN && k.field == COSIGN_ON));
        if on {
            pc.atoms.push((ItemKey::new(S_COSIGN, COSIGN_ON, ""), Val::Flag(true)));
        }
    });
}

/// The relayer role's co-signer keys `seeds` at indices 0.., threshold `k`, max_age `age`, applied, with
/// the platform's switch on.
fn cosign_keys(seeds: &[u8], k: u128, age: u128) -> Vec<SigningKey> {
    let sks: Vec<SigningKey> = seeds.iter().map(|s| SigningKey::from_bytes(&[*s; 32])).collect();
    with_records(|r| {
        let pc = r.pc.as_mut().unwrap();
        for (i, sk) in sks.iter().enumerate() {
            let key = ed25519_str(&sk.verifying_key().to_bytes());
            pc.atoms.push((ItemKey::new(S_COSIGN, COSIGN_KEY, &key), Val::Key(Some(i as u8))));
        }
        pc.atoms.push((ItemKey::new(S_COSIGN, COSIGN_K, ""), Val::Num(k)));
        pc.atoms.push((ItemKey::new(S_COSIGN, COSIGN_MAX_AGE, ""), Val::Num(age)));
    });
    cosign_switch(true);
    sks
}

fn rhea_one(tin: &str, tout: &str, min: u128) -> String {
    json!({"actions": [{"pool_id": 7, "token_in": tin, "token_out": tout, "min_amount_out": min.to_string()}]})
        .to_string()
}

/// A sell of 1000 MEME for at least `min` wNEAR on Rhea pool 7.
fn sell_op(min: u128) -> Op {
    Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(RHEA),
        amount: U128(1000),
        msg: rhea_one(MEME, WRAP, min),
        gas: U64(150 * TGAS),
    }
}

/// A stop-loss sell order of 1000 MEME for at least 5 wNEAR on Rhea and DCL.
fn place(c: &mut TradingAccount, meta: &str, now: u64) -> u64 {
    device(now);
    c.place_order(
        a(MEME),
        a(WRAP),
        U128(1000),
        U128(5),
        meta.into(),
        U64(T0 + 30 * DAY),
        vec![a(RHEA), a(DCL)],
    )
    .0
}

fn path1(amount: u128, hops: &[(&str, &str)]) -> Vec<Strand> {
    vec![Strand {
        amount_in: U128(amount),
        hops: hops.iter().map(|(v, p)| Hop { venue: v.to_string(), pool: p.to_string() }).collect(),
    }]
}

fn fields(nonce: u64, min: u128, path: Vec<Strand>) -> CoSigFields {
    CoSigFields {
        nonce,
        min_out_final: U128(min),
        path,
        chain_mid: None,
        step: Some(Step::N(1)),
        width_bps: Some(400),
        route: None,
    }
}

/// Signed over the order's revision as it stands now (C70-26).
fn sign(sks: &[(u8, &SigningKey)], order_id: u64, h: u64, f: CoSigFields) -> CoSig {
    let m = fires::cosig_msg(me().as_str(), order_id, fires::revision(order_id), h, &f);
    let sigs = sks
        .iter()
        .map(|(i, sk)| CoSigSig {
            key_index: *i,
            sig: Base64VecU8(sk.sign(&m).to_bytes().to_vec()),
            pk: None,
        })
        .collect();
    CoSig { h, fields: f, sigs }
}

fn fire(c: &mut TradingAccount, id: u64, ops: Vec<Op>, cosig: Option<CoSig>) -> String {
    atomic(|| {
        c.execute_order(U64(id), crate::tests::out_regs(c, Some(id), ops), cosig, crate::tests::rev(U64(id)))
    })
}

/// The settle of a fire whose swap promise resolved to `r` (what the protocol delivers).
fn settle(c: &mut TradingAccount, id: u64, amount: u128, r: PromiseResult, proof: &str, extra: Value) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .signer_account_pk(auto_pk())
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 10)
            .storage_usage(200_000)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![r],
    );
    let mut a: SettleArgs = serde_json::from_value(json!({
        "client_order_id": format!("order:{id}"), "amount": amount.to_string(), "counted": "0",
        "fee": "0", "day_start": D0.to_string(), "order_id": id.to_string(), "proof": proof,
        "relayer_gas": "0"
    }))
    .unwrap();
    if let Some(n) = extra.get("native_trade") {
        a.native_trade = n.as_bool();
    }
    if let Some(n) = extra.get("no_reduce") {
        a.no_reduce = n.as_bool();
    }
    if let Some(d) = extra.get("day").and_then(|d| d.as_u64()) {
        // the fire's UTC day (run's `day_start`)
        a.day_start = U64(d);
    }
    if extra.get("device") == Some(&json!(true)) {
        // a device fire's settle carries no relayer gas
        a.relayer_gas = None;
    }
    c.on_swap_settled(
        a.client_order_id,
        a.amount,
        a.counted,
        a.fee,
        a.day_start,
        a.order_id,
        None,
        None,
        a.proof,
        a.relayer_gas,
        a.native_trade,
        a.no_reduce,
        None,
        None,
        None,
        a.fire_gas,
        a.mark,
        None,
    );
}

fn used(n: u128) -> PromiseResult {
    PromiseResult::Successful(format!("\"{n}\"").into_bytes())
}

// ======================= the co-signature (§5.15, CS1-CS5, CS18, CS23, CS24, CS37) =======================

/// The signed bytes, written out field by field (an independent encoder): tag (`nttrade-fireterms-v2`),
/// account, role, order id, the order's revision (C70-26), h, nonce, min_out_final, the path (strands: amount, hops: venue, pool), chain_mid, step,
/// width_bps; borsh: u32 LE lengths, LE integers, `Option` = 0 | 1 + value, the step enum's index.
#[test]
fn cosig_message_layout_is_pinned() {
    account();
    let s = |b: &mut Vec<u8>, x: &str| {
        b.extend((x.len() as u32).to_le_bytes());
        b.extend(x.as_bytes());
    };
    let mut f = fields(3, 1234, path1(1000, &[(RHEA, "7"), (DCL, "a|b|2000")]));
    f.chain_mid = Some(fires::ChainMid { min_mid: U128(5), max_mid: U128(9) });
    let mut want = vec![];
    s(&mut want, "nttrade-fireterms-v2");
    s(&mut want, me().as_str());
    s(&mut want, "relayer");
    want.extend(42u64.to_le_bytes());
    want.extend(5u64.to_le_bytes()); // C70-26: the order's revision
    want.extend(H.to_le_bytes());
    want.extend(3u64.to_le_bytes());
    want.extend(1234u128.to_le_bytes());
    want.extend(1u32.to_le_bytes());
    want.extend(1000u128.to_le_bytes());
    want.extend(2u32.to_le_bytes());
    for (v, p) in [(RHEA, "7"), (DCL, "a|b|2000")] {
        s(&mut want, v);
        s(&mut want, p);
    }
    want.extend([1u8]);
    want.extend(5u128.to_le_bytes());
    want.extend(9u128.to_le_bytes());
    want.extend([1u8, 0u8, 1u8]); // Some(N(1))
    want.extend([1u8]);
    want.extend(400u32.to_le_bytes());
    assert_eq!(fires::cosig_msg(me().as_str(), 42, 5, H, &f), want);
    // the floor, no width, no chain bounds
    f.step = Some(Step::Floor(fires::FloorTag::Floor));
    f.width_bps = None;
    f.chain_mid = None;
    let m = fires::cosig_msg(me().as_str(), 42, 5, H, &f);
    assert_eq!(&m[m.len() - 4..], &[0u8, 1, 1, 0], "chain_mid None, step Some(Floor), width None");
    // the JSON form: `step` a number or "floor", `h` a number, amounts decimal strings
    let j: CoSig = serde_json::from_value(json!({"h": 7, "fields": {"nonce": 0, "min_out_final": "5",
        "path": [{"amount_in": "1000", "hops": [{"venue": RHEA, "pool": "7"}]}], "step": "floor"},
        "sigs": []}))
    .unwrap();
    assert_eq!(j.fields.step, Some(Step::Floor(fires::FloorTag::Floor)));
    assert!(serde_json::from_value::<CoSig>(json!({"h": 7, "fields": {"nonce": 0, "min_out_final": "5",
        "path": [], "step": "ceiling"}, "sigs": []}))
    .is_err());
}

/// CS4, C70-26: with the platform's switch off (the default) a relayer fires alone; on, a relayer fire
/// without a co-signature is refused, and the check and the view read the switch in the same block; a
/// device fire never needs one; off again, the relayer fires alone.
#[test]
fn cs4_relayer_fire_needs_a_cosignature_when_on() {
    let mut c = account();
    let ids: Vec<u64> = (0..4).map(|i| place(&mut c, "{}", T0 + 1 + i)).collect();
    relayer(T0 + 10);
    assert!(!c.get_cosign_policy().on, "off by default");
    assert_eq!(fire(&mut c, ids[0], vec![sell_op(5)], None), "ok", "the relayer fires alone");
    cosign_switch(true);
    relayer(T0 + 11);
    assert!(c.get_cosign_policy().on, "the view in the same block");
    assert_eq!(fire(&mut c, ids[1], vec![sell_op(5)], None), fires::E_COSIG_MISSING);
    device(T0 + 12);
    assert_eq!(fire(&mut c, ids[2], vec![sell_op(5)], None), "ok", "a device fire (tab runner)");
    cosign_switch(false);
    relayer(T0 + 13);
    assert_eq!(fire(&mut c, ids[1], vec![sell_op(5)], None), "ok", "off again");
}

/// CS1, CS3, CS5, CS23, CS37 through `execute_order`: k = 2 of 3 keys; a valid pair fires; one
/// signature, the same key twice, an index outside the set or a bad signature are `E_COSIG`; fields
/// that differ from the op (the minimum, the path, a step outside the order's ladder) are
/// `E_COSIG_MISMATCH`; a device fire carrying a bad co-signature is refused the same way (WP5 duty 4).
#[test]
fn cs1_k_of_n_signatures_and_the_binding() {
    let mut c = account();
    let sks = cosign_keys(&[1, 2, 3], 2, 20);
    let ids: Vec<u64> =
        (0..8).map(|i| place(&mut c, r#"{"v":2,"k":"sl","l":[400,1000,2000]}"#, T0 + 1 + i)).collect();
    let good = |_id: u64| fields(0, 5, path1(1000, &[(RHEA, "7")]));
    let two = |id: u64, f: CoSigFields| sign(&[(0, &sks[0]), (2, &sks[2])], id, H - 1, f);
    relayer(T0 + 20);
    assert_eq!(
        fire(&mut c, ids[0], vec![sell_op(5)], Some(sign(&[(0, &sks[0])], ids[0], H - 1, good(ids[0])))),
        fires::E_COSIG,
        "k = 2"
    );
    assert_eq!(
        fire(
            &mut c,
            ids[0],
            vec![sell_op(5)],
            Some(sign(&[(1, &sks[1]), (1, &sks[1])], ids[0], H - 1, good(ids[0])))
        ),
        fires::E_COSIG,
        "one key twice"
    );
    assert_eq!(
        fire(
            &mut c,
            ids[0],
            vec![sell_op(5)],
            Some(sign(&[(0, &sks[0]), (5, &sks[1])], ids[0], H - 1, good(ids[0])))
        ),
        fires::E_COSIG,
        "no key 5"
    );
    let mut bad = two(ids[0], good(ids[0]));
    bad.sigs[1].sig.0[3] ^= 1;
    assert_eq!(fire(&mut c, ids[0], vec![sell_op(5)], Some(bad)), fires::E_COSIG, "a bad signature");
    // signed for another order: the signature doesn't verify for this one
    assert_eq!(fire(&mut c, ids[0], vec![sell_op(5)], Some(two(ids[1], good(ids[0])))), fires::E_COSIG);
    assert_eq!(fire(&mut c, ids[0], vec![sell_op(5)], Some(two(ids[0], good(ids[0])))), "ok");
    // the binding
    assert_eq!(
        fire(&mut c, ids[1], vec![sell_op(6)], Some(two(ids[1], good(ids[1])))),
        fires::E_COSIG_MISMATCH,
        "minimum"
    );
    let other_pool = fields(0, 5, path1(1000, &[(RHEA, "8")]));
    assert_eq!(
        fire(&mut c, ids[1], vec![sell_op(5)], Some(two(ids[1], other_pool))),
        fires::E_COSIG_MISMATCH,
        "path"
    );
    let mut w = good(ids[1]);
    w.width_bps = Some(500);
    assert_eq!(
        fire(&mut c, ids[1], vec![sell_op(5)], Some(two(ids[1], w))),
        fires::E_COSIG_MISMATCH,
        "a width the order didn't sign"
    );
    let mut s3 = good(ids[1]);
    (s3.step, s3.width_bps) = (Some(Step::N(3)), Some(2000));
    assert_eq!(fire(&mut c, ids[1], vec![sell_op(5)], Some(two(ids[1], s3))), "ok", "the order's third step");
    let mut fl = good(ids[2]);
    (fl.step, fl.width_bps) = (Some(Step::Floor(fires::FloorTag::Floor)), None);
    assert_eq!(fire(&mut c, ids[2], vec![sell_op(5)], Some(two(ids[2], fl))), "ok", "the floor");
    // a device fire carrying one: verified the same way
    device(T0 + 30);
    let mut bad = two(ids[3], good(ids[3]));
    bad.sigs[0].sig.0[0] ^= 1;
    assert_eq!(fire(&mut c, ids[3], vec![sell_op(5)], Some(bad)), fires::E_COSIG);
    assert_eq!(fire(&mut c, ids[3], vec![sell_op(5)], Some(two(ids[3], good(ids[3])))), "ok");
    // CS5: the restriction raises k past the keys: every relayer fire fails closed
    with_records(|r| r.px.as_mut().unwrap().cosign_k_min = 4);
    relayer(T0 + 40);
    assert_eq!(fire(&mut c, ids[4], vec![sell_op(5)], Some(two(ids[4], good(ids[4])))), fires::E_COSIG);
    let all = sign(&[(0, &sks[0]), (1, &sks[1]), (2, &sks[2])], ids[4], H - 1, good(ids[4]));
    assert_eq!(fire(&mut c, ids[4], vec![sell_op(5)], Some(all)), fires::E_COSIG, "3 keys < k 4");
}

/// CS2: the age (`h` at most `max_age` blocks back, never ahead) and the nonce: each fire that passes
/// its first receipt takes the next one, so a co-signature replayed after a reopen is stale and one
/// signed for a later nonce never was; the view shows it.
#[test]
fn cs2_age_and_nonce() {
    let mut c = account();
    let sks = cosign_keys(&[9], 1, 20);
    let id = place(&mut c, "{}", T0 + 1);
    let f = |n: u64| {
        let mut f = fields(n, 5, path1(1000, &[(RHEA, "7")]));
        (f.step, f.width_bps) = (None, None);
        f
    };
    let one = |h: u64, n: u64| sign(&[(0, &sks[0])], id, h, f(n));
    relayer_at(T0 + 2, 500);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], Some(one(479, 0))), fires::E_COSIG_STALE, "21 blocks");
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], Some(one(501, 0))), fires::E_COSIG_MISMATCH, "ahead");
    assert_eq!(
        fire(&mut c, id, vec![sell_op(5)], Some(one(500, 1))),
        fires::E_COSIG_MISMATCH,
        "a later nonce"
    );
    let cs = one(480, 0);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], Some(cs.clone())), "ok", "20 blocks");
    assert_eq!(c.get_fire_state(U64(id)).nonce, U64(1));
    // the DEX refused it: the order reopens; the same co-signature again is stale by its nonce alone
    // (15 blocks old, within max_age)
    settle(&mut c, id, 1000, PromiseResult::Failed, "token", json!({}));
    relayer_at(T0 + 3, 495);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], Some(cs)), fires::E_COSIG_STALE, "a replayed nonce");
    relayer_at(T0 + 3, 501);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], Some(one(500, 1))), "ok");
}

/// C70-26 (found in C70-28's review): the co-signature binds the order's revision. One signed at revision
/// 0 is refused (`E_COSIG`: the account builds the signed message with the stored revision) after an
/// `UpdateOrder` moves the order to revision 1, though its nonce and age still pass; a fresh one over
/// revision 1 fires.
#[test]
fn c70_26_cosignature_binds_the_revision() {
    let mut c = account();
    let sks = cosign_keys(&[9], 1, 20);
    let id = place(&mut c, "{}", T0 + 1);
    let mut f = fields(0, 5, path1(1000, &[(RHEA, "7")]));
    (f.step, f.width_bps) = (None, None);
    let old = sign(&[(0, &sks[0])], id, H - 1, f.clone());
    device(T0 + 2);
    let u = crate::update::OrderUpdate {
        order_id: U64(id),
        amount_in: U128(1000),
        min_out: None,
        trigger_meta: None,
        expires_at_ns: Some(U64(T0 + 20 * DAY)),
        max_out: None,
        min_mid: None,
        max_mid: None,
        dexes: None,
        route_mids: None,
        route_edges: None,
    };
    let upd = atomic(|| c.execute(vec![Op::UpdateOrder(u)], "u".into(), U64(T0 + 60 * NS_PER_SEC), U128(0)));
    assert_eq!((upd.as_str(), fires::revision(id)), ("ok", 1));
    relayer(T0 + 3);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], Some(old)), fires::E_COSIG, "signed at revision 0");
    let new = sign(&[(0, &sks[0])], id, H - 1, f);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], Some(new)), "ok", "signed at revision 1");
}

/// CS5: a threshold k of 0 (a record this code never writes: config bounds k >= 1) still needs one
/// signature: a co-signature listing none is `E_COSIG`.
#[test]
fn cs5_k_zero_still_needs_a_signature() {
    let mut c = account();
    cosign_keys(&[4], 0, 20);
    let id = place(&mut c, "{}", T0 + 1);
    let mut f = fields(0, 5, path1(1000, &[(RHEA, "7")]));
    (f.step, f.width_bps) = (None, None);
    relayer(T0 + 2);
    let none = CoSig { h: H - 1, fields: f, sigs: vec![] };
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], Some(none)), fires::E_COSIG);
}

/// CS3 / §5.16 through `bind`: a Chain's signed `(min_mid, max_mid)` equal the op's (another, or none,
/// is a mismatch); a continuation (no ladder) admits only no step or the floor, never a width.
#[test]
fn cs3_chain_bounds_and_continuation_steps_bind() {
    use fires::{bind, ChainMid, FloorTag};
    let b = Bound { min_out: 5, path: path1(1000, &[(RHEA, "7")]), chain_mid: Some((50, 60)), route: None };
    let mut f = fields(0, 5, path1(1000, &[(RHEA, "7")]));
    (f.step, f.width_bps) = (None, None);
    f.chain_mid = Some(ChainMid { min_mid: U128(50), max_mid: U128(60) });
    assert_eq!(bind(&f, &b, None), Ok(()));
    for mid in [
        Some(ChainMid { min_mid: U128(50), max_mid: U128(61) }),
        Some(ChainMid { min_mid: U128(49), max_mid: U128(60) }),
        None,
    ] {
        let g = CoSigFields { chain_mid: mid, ..f.clone() };
        assert_eq!(bind(&g, &b, None), Err(fires::E_COSIG_MISMATCH), "{mid:?}");
    }
    let plain = Bound { chain_mid: None, ..b.clone() };
    let g = CoSigFields { chain_mid: None, ..f.clone() };
    assert_eq!(bind(&g, &plain, None), Ok(()));
    for (step, w, ok) in [
        (Some(Step::Floor(FloorTag::Floor)), None, true),
        (Some(Step::N(1)), Some(400), false),
        (Some(Step::N(1)), None, false),
        (None, Some(400), false),
        (Some(Step::Floor(FloorTag::Floor)), Some(400), false),
    ] {
        let g = CoSigFields { chain_mid: None, step, width_bps: w, ..f.clone() };
        assert_eq!(bind(&g, &plain, None).is_ok(), ok, "a continuation's {step:?} {w:?}");
    }
}

/// CS18: the gateway's nonce kill (order id u64::MAX) is refused first, on any key and from any caller.
#[test]
fn cs18_nonce_advance_is_refused_first() {
    let mut c = account();
    for pk in [Some(auto_pk()), None] {
        cx(me().as_str(), pk, 0, T0 + 1, H);
        assert_eq!(fire(&mut c, u64::MAX, vec![], None), fires::E_NONCE_ADVANCE);
    }
    cx("stranger.near", None, 0, T0 + 1, H);
    assert_eq!(fire(&mut c, u64::MAX, vec![sell_op(5)], None), fires::E_NONCE_ADVANCE);
    cx("stranger.near", None, 0, T0 + 1, H);
    assert_eq!(fire(&mut c, u64::MAX - 1, vec![sell_op(5)], None), "E_NOT_SELF");
}

/// §5.16 item 1: the order's own ladder. A stop admits its steps with their widths and the floor; a
/// limit admits no step with its measured term up to `lm` (400 by default), or the floor; a meta that
/// names no kind admits either; `l` absent or unreadable is V1 `[400]`.
#[test]
fn ladder_is_the_orders_own() {
    let n = |i: u8, w: u32| (Some(Step::N(i)), Some(w));
    let floor = (Some(Step::Floor(fires::FloorTag::Floor)), None);
    let sl = Ladder::of(r#"{"v":2,"k":"sl","l":[400,1000,2000],"lg":0}"#);
    for (s, w, ok) in [
        (n(1, 400), true),
        (n(2, 1000), true),
        (n(3, 2000), true),
        (n(3, 1000), false),
        (n(4, 2000), false),
        (n(0, 400), false),
        (floor, true),
        ((None, Some(300)), false),
        ((None, None), false),
        ((Some(Step::Floor(fires::FloorTag::Floor)), Some(400)), false),
    ]
    .map(|((a, b), ok)| (a, b, ok))
    {
        assert_eq!(sl.admits(s, w), ok, "sl {s:?} {w:?}");
    }
    let v1 = Ladder::of(r#"{"v":2,"k":"tr","p":"1","d":24}"#);
    assert_eq!(v1.widths, vec![400]);
    assert!(v1.admits(Some(Step::N(1)), Some(400)) && !v1.admits(Some(Step::N(2)), Some(1000)));
    assert_eq!(Ladder::of(r#"{"k":"sl","l":[0,-1]}"#).widths, vec![400], "unreadable l");
    let lim = Ladder::of(r#"{"v":2,"k":"lim","lm":250}"#);
    assert!(lim.admits(None, Some(250)) && lim.admits(None, None) && lim.admits(floor.0, floor.1));
    assert!(!lim.admits(None, Some(251)) && !lim.admits(Some(Step::N(1)), Some(400)));
    let minout = Ladder::of("");
    assert_eq!((minout.protective, minout.cap), (Some(false), 400));
    let unknown = Ladder::of("not json");
    assert!(unknown.admits(Some(Step::N(1)), Some(400)) && unknown.admits(None, Some(400)));
    assert!(!unknown.admits(Some(Step::N(2)), Some(1000)) && !unknown.admits(None, Some(401)));
}

/// §3.9 the canonical path per family (247-signed-min.md): Rhea classic strands (a split, sorted), DCL
/// pool ids as named, Plach `<program>|<message>`, Shards `amm`, a curve pad `(pad, token)`, a Chain's
/// leg 1 strands continued by leg 2; an action that doesn't continue its strand derives nothing.
#[test]
fn bound_of_every_family() {
    let c = account();
    device(T0 + 1);
    let d = c.dispatch(T0 + 1);
    let me = me();
    let e = crate::chain::Env {
        me: &me,
        wrap: &a(WRAP),
        allow: &d,
        referrer: &a("fees.near"),
        fee_bps: 100,
        now_ns: T0,
    };
    let ft = |rcv: &str, tin: &str, amount: u128, msg: String| Op::FtTransferCall {
        token: a(tin),
        receiver_id: a(rcv),
        amount: U128(amount),
        msg,
        gas: U64(150 * TGAS),
    };
    let b = |op: &Op| fires::bound_of(&e, op);
    assert_eq!(
        b(&sell_op(5)),
        Some(Bound { min_out: 5, path: path1(1000, &[(RHEA, "7")]), chain_mid: None, route: None })
    );
    // a split: two strands, each on its own pool, the second continuing through pool 3; sorted
    let split = json!({"actions": [
        {"pool_id": 9, "token_in": MEME, "token_out": WRAP, "amount_in": "600", "min_amount_out": "2"},
        {"pool_id": 2, "token_in": MEME, "token_out": "usdc.near", "amount_in": "400", "min_amount_out": "0"},
        {"pool_id": 3, "token_in": "usdc.near", "token_out": WRAP, "min_amount_out": "3"}]})
    .to_string();
    let got = b(&ft(RHEA, MEME, 1000, split)).unwrap();
    assert_eq!(got.min_out, 5);
    assert_eq!(
        got.path,
        [path1(400, &[(RHEA, "2"), (RHEA, "3")]), path1(600, &[(RHEA, "9")])].concat(),
        "canonical: (venue, pool) byte order, \"2\" before \"9\""
    );
    let broken = json!({"actions": [
        {"pool_id": 9, "token_in": MEME, "token_out": "usdc.near", "min_amount_out": "0"},
        {"pool_id": 3, "token_in": "usdt.near", "token_out": WRAP, "min_amount_out": "3"}]})
    .to_string();
    assert_eq!(b(&ft(RHEA, MEME, 1000, broken)), None, "a hop from a token the strand didn't deliver");
    let fixed = json!({"actions": [
        {"pool_id": 9, "token_in": MEME, "token_out": "usdc.near", "amount_in": "1000", "min_amount_out": "0"},
        {"pool_id": 3, "token_in": "usdc.near", "token_out": WRAP, "amount_in": "5", "min_amount_out": "3"}]})
    .to_string();
    assert_eq!(b(&ft(RHEA, MEME, 1000, fixed)), None, "a hop that fixes its own amount continues no strand");
    let dcl = json!({"Swap": {"pool_ids": ["meme.near|wrap.near|2000"], "output_token": WRAP, "min_output_amount": "5"}})
        .to_string();
    assert_eq!(b(&ft(DCL, MEME, 1000, dcl)).unwrap().path, path1(1000, &[(DCL, "meme.near|wrap.near|2000")]));
    let plach = json!({"operations": [
        {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AAAAAQ==", "asset_in": "nep141:meme.near",
            "asset_out": "nep141:wrap.near", "amount": {"Amount": {"ExactIn": "1000"}}, "constraint": "5"}},
        {"Withdraw": {"asset_id": "nep141:wrap.near", "amount": {"Full": {"at_least": "5"}}, "to": null, "rescue_address": null}}]})
    .to_string();
    assert_eq!(
        b(&ft(PLACH, MEME, 1000, plach)).unwrap().path,
        path1(1000, &[(PLACH, "slimedragon.near/xyk|AAAAAQ==")])
    );
    let shards =
        Op::ShardsSell { token: a("x.shards.near"), amount: U128(10), min_out: U128(3), gas: U64(60 * TGAS) };
    assert_eq!(
        b(&shards),
        Some(Bound { min_out: 3, path: path1(10, &[("x.shards.near", "amm")]), chain_mid: None, route: None })
    );
    let aid = Op::CurveBuy(crate::venues::CurveTrade {
        venue: a(AIDOLS),
        market: Some("tok.aidols.near".into()),
        quote: None,
        amount: U128(50),
        min_out: U128(7),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    });
    assert_eq!(
        b(&aid),
        Some(Bound { min_out: 7, path: path1(50, &[(AIDOLS, "tok.aidols.near")]), chain_mid: None, route: None })
    );
    // a curve sell's hop names the token sold (its input), never the payout
    let aid_sell = Op::CurveSell(crate::venues::CurveTrade {
        venue: a(AIDOLS),
        market: Some("tok.aidols.near".into()),
        quote: None,
        amount: U128(80),
        min_out: U128(9),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    });
    assert_eq!(
        b(&aid_sell),
        Some(Bound { min_out: 9, path: path1(80, &[(AIDOLS, "tok.aidols.near")]), chain_mid: None, route: None })
    );
    let chain = Op::Chain(Box::new(crate::chain::Chain {
        leg1: crate::chain::ChainLeg::FtTransferCall {
            token: a(MEME),
            receiver_id: a(RHEA),
            amount: U128(1000),
            msg: rhea_one(MEME, "q.near", 50),
            gas: U64(100 * TGAS),
        },
        leg2: crate::chain::ChainLeg::FtTransferCall {
            token: a("q.near"),
            receiver_id: a(DCL),
            amount: U128(0),
            msg: json!({"Swap": {"pool_ids": ["q.near|wrap.near|400"], "output_token": WRAP, "min_output_amount": "5"}})
                .to_string(),
            gas: U64(100 * TGAS),
        },
        q: a("q.near"),
        min_mid: U128(50),
        max_mid: U128(60),
        min_final: U128(5),
    }));
    assert_eq!(
        b(&chain),
        Some(Bound {
            min_out: 5,
            path: path1(1000, &[(RHEA, "7"), (DCL, "q.near|wrap.near|400")]),
            chain_mid: Some((50, 60)),
            route: None,
        })
    );
    // review m3: each leg's own minimum is exactly what the bound names (min_mid, min_final)
    let Op::Chain(base) = &chain else { unreachable!() };
    let mut hi2 = base.clone();
    hi2.leg2 = crate::chain::ChainLeg::FtTransferCall {
        token: a("q.near"),
        receiver_id: a(DCL),
        amount: U128(0),
        msg: json!({"Swap": {"pool_ids": ["q.near|wrap.near|400"], "output_token": WRAP, "min_output_amount": "99"}})
            .to_string(),
        gas: U64(100 * TGAS),
    };
    assert_eq!(b(&Op::Chain(hi2)), None, "leg 2's minimum above min_final: no binding");
    let mut hi1 = base.clone();
    hi1.leg1 = crate::chain::ChainLeg::FtTransferCall {
        token: a(MEME),
        receiver_id: a(RHEA),
        amount: U128(1000),
        msg: rhea_one(MEME, "q.near", 51),
        gas: U64(100 * TGAS),
    };
    assert_eq!(b(&Op::Chain(hi1)), None, "leg 1's minimum above min_mid: no binding");
    // a leg 2 split in two strands has no single continuation: no binding
    let Op::Chain(mut split2) = chain else { unreachable!() };
    split2.leg2 = crate::chain::ChainLeg::FtTransferCall {
        token: a("q.near"),
        receiver_id: a(RHEA),
        amount: U128(0),
        msg: json!({"actions": [
            {"pool_id": 4, "token_in": "q.near", "token_out": WRAP, "amount_in": "30", "min_amount_out": "2"},
            {"pool_id": 5, "token_in": "q.near", "token_out": WRAP, "amount_in": "20", "min_amount_out": "3"}]})
        .to_string(),
        gas: U64(100 * TGAS),
    };
    assert_eq!(b(&Op::Chain(split2)), None);
}

/// A-11 / UNR-C-16 and P-03 / C1-I4 (msg::spend): the input's actions spend exactly the transfer on
/// a fire (`Exact`), at most it on a device execute (`AtMost`, the fee base Σ), one action fixing none
/// on a Chain leg 2 (`Measured`); Plach `EntireBalanceIn` never.
#[test]
fn a11_p03_exact_spend_rules() {
    use crate::msg::{spend, Spend, E_EXACT_SPEND};
    let rhea = |acts: Value| json!({"actions": acts}).to_string();
    let act = |tin: &str, amt: Option<u128>| match amt {
        Some(x) => {
            json!({"pool_id": 1, "token_in": tin, "token_out": "o.near", "amount_in": x.to_string(), "min_amount_out": "1"})
        }
        None => json!({"pool_id": 1, "token_in": tin, "token_out": "o.near", "min_amount_out": "1"}),
    };
    let k = DexKind::RheaClassic;
    let one_free = rhea(json!([act(MEME, None)]));
    assert_eq!(spend(k, &one_free, MEME, Spend::Exact(100)), Ok(100));
    assert_eq!(spend(k, &one_free, MEME, Spend::Measured), Ok(0));
    let split = rhea(json!([act(MEME, Some(60)), act(MEME, Some(40))]));
    assert_eq!(spend(k, &split, MEME, Spend::Exact(100)), Ok(100));
    assert_eq!(spend(k, &split, MEME, Spend::Exact(101)), Err(E_EXACT_SPEND), "UNR-C-16: 1 unswapped");
    assert_eq!(spend(k, &split, MEME, Spend::AtMost(101)), Ok(100), "a device's fee base is Σ");
    assert_eq!(spend(k, &split, MEME, Spend::AtMost(99)), Err(E_EXACT_SPEND));
    assert_eq!(spend(k, &split, MEME, Spend::Measured), Err(E_EXACT_SPEND));
    let mixed = rhea(json!([act(MEME, None), act(MEME, Some(40))]));
    assert_eq!(spend(k, &mixed, MEME, Spend::AtMost(100)), Err(E_EXACT_SPEND));
    assert_eq!(
        spend(k, &rhea(json!([act("x.near", None)])), MEME, Spend::AtMost(100)),
        Err(E_EXACT_SPEND),
        "nothing spent"
    );
    assert_eq!(spend(DexKind::RheaDcl, "{}", MEME, Spend::Exact(5)), Ok(5));
    let plach = |amt: Value, asset_in: &str| {
        json!({"operations": [{"SwapSimple": {"dex_id": "d/xyk", "message": "AA==", "asset_in": asset_in,
        "asset_out": "nep141:o.near", "amount": amt, "constraint": "1"}},
        {"Withdraw": {"asset_id": "nep141:o.near", "amount": {"Full": {"at_least": "1"}}}}]})
        .to_string()
    };
    let p = DexKind::Plach;
    let input = "nep141:meme.near";
    let exact_in = plach(json!({"Amount": {"ExactIn": "100"}}), input);
    assert_eq!(spend(p, &exact_in, input, Spend::Exact(100)), Ok(100));
    assert_eq!(spend(p, &exact_in, input, Spend::Exact(101)), Err(E_EXACT_SPEND));
    assert_eq!(spend(p, &exact_in, input, Spend::AtMost(120)), Ok(100));
    let entire = plach(json!("EntireBalanceIn"), input);
    assert_eq!(spend(p, &entire, input, Spend::AtMost(100)), Err(E_EXACT_SPEND), "C1-I4, every path");
    // ExactIn adding up beside another form on the input: not exact on a fire
    let mixed = json!({"operations": [
        {"SwapSimple": {"dex_id": "d/xyk", "message": "AA==", "asset_in": input, "asset_out": "nep141:o.near",
            "amount": {"Amount": {"ExactIn": "100"}}, "constraint": "1"}},
        {"SwapSimple": {"dex_id": "d/xyk", "message": "AA==", "asset_in": input, "asset_out": "nep141:o.near",
            "amount": {"Amount": {"ExactOut": "3"}}, "constraint": "1"}}]})
    .to_string();
    assert_eq!(spend(p, &mixed, input, Spend::Exact(100)), Err(E_EXACT_SPEND), "another form beside ExactIn");
    let out = plach(json!({"Amount": {"ExactOut": "7"}}), input);
    assert_eq!(spend(p, &out, input, Spend::Exact(100)), Err(E_EXACT_SPEND), "not exact on a fire");
    assert_eq!(spend(p, &out, input, Spend::AtMost(100)), Ok(100), "a device: the whole deposit as base");
    assert_eq!(
        spend(p, &plach(json!({"Amount": {"ExactIn": "100"}}), "near"), "near", Spend::Exact(100)),
        Ok(100)
    );
}

/// A-11 through the entry points: a device buy whose Rhea split leaves part of its wNEAR unswapped is
/// accepted with its fee on what the split spends; the same as an order fire is `E_EXACT_SPEND`.
#[test]
fn a11_device_buy_fee_on_the_split_and_fires_exact() {
    let mut c = account();
    let split = json!({"actions": [
        {"pool_id": 1, "token_in": WRAP, "token_out": MEME, "amount_in": "600000", "min_amount_out": "1"}]})
    .to_string();
    let buy = Op::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(RHEA),
        amount: U128(1_000_000),
        msg: split.clone(),
        gas: U64(150 * TGAS),
    };
    device(T0 + 1);
    exec(&mut c, vec![buy.clone()], "b1", NEAR);
    let ex = events("execute");
    assert_eq!(ex.last().unwrap()["fee"], "6000", "1% of the 600,000 swapped, not of 1,000,000");
    device(T0 + 2);
    let id = c
        .place_order(a(WRAP), a(MEME), U128(1_000_000), U128(1), "{}".into(), U64(T0 + DAY), vec![a(RHEA)])
        .0;
    relayer(T0 + 3);
    assert_eq!(fire(&mut c, id, vec![buy], None), crate::msg::E_EXACT_SPEND);
}

/// A-01 / UNR-C-01: a raw FtTransferCall into a curve venue is refused on every path (device
/// `execute`, an order fire, a Chain leg); the typed CurveBuy plans the registration first.
#[test]
fn a01_raw_curve_transfer_refused_everywhere() {
    let mut c = account();
    let raw = Op::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(AIDOLS),
        amount: U128(1000),
        msg: crate::venues::aidols::msg(Some(&a("tok.aidols.near")), 5),
        gas: U64(100 * TGAS),
    };
    device(T0 + 1);
    assert_eq!(outcome(|| exec(&mut c, vec![raw.clone()], "r1", NEAR)), crate::msg::E_RAW_TRANSFER);
    device(T0 + 2);
    let id = c
        .place_order(
            a(WRAP),
            a("tok.aidols.near"),
            U128(1000),
            U128(5),
            "{}".into(),
            U64(T0 + DAY),
            vec![a(AIDOLS)],
        )
        .0;
    relayer(T0 + 3);
    assert_eq!(fire(&mut c, id, vec![raw.clone()], None), crate::msg::E_RAW_TRANSFER);
    device(T0 + 4);
    assert_eq!(fire(&mut c, id, vec![raw], None), crate::msg::E_RAW_TRANSFER, "the tab runner too");
    let leg = crate::chain::ChainLeg::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(AIDOLS),
        amount: U128(1000),
        msg: crate::venues::aidols::msg(Some(&a("q.aidols.near")), 5),
        gas: U64(100 * TGAS),
    };
    let me = me();
    device(T0 + 5);
    let d = c.dispatch(T0 + 5);
    let e = crate::chain::Env {
        me: &me,
        wrap: &a(WRAP),
        allow: &d,
        referrer: &a("fees.near"),
        fee_bps: 100,
        now_ns: T0,
    };
    assert_eq!(crate::chain::leg_info(&e, &leg, false).unwrap_err(), crate::msg::E_RAW_TRANSFER);
}

/// X-25 (RD9-1, RA7-3, review M9, S6): a relayer fire registers storage only on its order's
/// token_out, wNEAR on a buy and a Chain order's Q, and registers Plach assets only for `near` and its
/// order's own tokens; the device keeps 1.6.0's targets.
#[test]
fn x25_relayer_storage_only_on_the_orders_tokens() {
    let mut c = account();
    let ids: Vec<u64> = (0..6).map(|i| place(&mut c, "{}", T0 + 1 + i)).collect();
    let sd = |t: &str| Op::StorageDeposit { token: a(t), amount: U128(1_250_000_000_000_000_000_000) };
    let reg = |ids: &[&str]| Op::PlachRegisterAssets {
        dex: a(PLACH),
        asset_ids: ids.iter().map(|x| x.to_string()).collect(),
    };
    relayer(T0 + 10);
    assert_eq!(fire(&mut c, ids[0], vec![sd("junk.near"), sell_op(5)], None), "E_STORAGE_TARGET");
    assert_eq!(
        fire(&mut c, ids[0], vec![sd(MEME), sell_op(5)], None),
        "E_STORAGE_TARGET",
        "token_in of a sell"
    );
    assert_eq!(fire(&mut c, ids[0], vec![sd(WRAP), sell_op(5)], None), "ok", "token_out");
    assert_eq!(fire(&mut c, ids[1], vec![reg(&["nep141:junk.near"]), sell_op(5)], None), "E_STORAGE_TARGET");
    assert_eq!(
        fire(&mut c, ids[1], vec![reg(&["near", "nep141:meme.near", "nep141:wrap.near"]), sell_op(5)], None),
        "ok"
    );
    // a buy registers its wNEAR input too
    device(T0 + 10);
    let buy = c
        .place_order(a(WRAP), a(MEME), U128(1_000_000), U128(1), "{}".into(), U64(T0 + DAY), vec![a(RHEA)])
        .0;
    let buy_op = Op::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(RHEA),
        amount: U128(1_000_000),
        msg: rhea_one(WRAP, MEME, 1),
        gas: U64(150 * TGAS),
    };
    relayer(T0 + 10);
    assert_eq!(fire(&mut c, buy, vec![sd(WRAP), buy_op], None), "ok", "wNEAR on a buy");
    // the tab runner (a device key) keeps 1.6.0's StorageDeposit targets (the swap's tokens, a venue)
    device(T0 + 11);
    assert_eq!(fire(&mut c, ids[2], vec![sd(MEME), sell_op(5)], None), "ok");
}

/// MS6 (MS-T9): side deposits per order and target: past `side_deposits_per_target` (default 2) a
/// relayer fire's registration to that target is dropped (`side_deposit_skipped`), the fire goes on;
/// device fires never count.
#[test]
fn ms6_third_side_deposit_to_one_target_is_dropped() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + 1);
    let sd = Op::StorageDeposit { token: a(WRAP), amount: U128(1_250_000_000_000_000_000_000) };
    for i in 0..3u64 {
        relayer(T0 + 10 + i);
        assert_eq!(fire(&mut c, id, vec![sd.clone(), sell_op(5)], None), "ok");
        let regs = get_created_receipts().iter().filter(|r| r.receiver_id.as_str() == WRAP).count();
        let skipped = events("side_deposit_skipped");
        if i < 2 {
            assert_eq!((regs, skipped.len()), (1, 0), "fire {i}");
        } else {
            assert_eq!((regs, skipped.len()), (0, 1), "fire {i}");
            assert_eq!(skipped[0], json!({"order_id": id.to_string(), "target": WRAP}));
        }
        settle(&mut c, id, 1000, PromiseResult::Failed, "token", json!({}));
    }
    assert_eq!(c.get_fire_state(U64(id)).side, vec![(a(WRAP), 2)]);
    // the record holds at most MAX_SIDE_TARGETS targets; a limit of 0 sends none
    let mut rf = Rf::default();
    for i in 0..fires::MAX_SIDE_TARGETS {
        assert!(rf.take_side(&a(&format!("t{i}.near")), 2), "target {i}");
    }
    assert!(!rf.take_side(&a("t8.near"), 2), "a ninth target");
    assert!(rf.take_side(&a("t0.near"), 2), "a known target's second");
    assert!(!Rf::default().take_side(&a("x.near"), 0), "limit 0");
}

/// §5.12 / §5.14 design 10: the emergency levers, off by default. `order_fires_per_day` counts a
/// relayer fire that ends without a fill (a reduce or fill gives it back); at the limit the fire that
/// reaches it logs `relayer_fire_budget_exhausted` and the next is `E_RELAYER_BUDGET`; device fires never
/// count; the next UTC day starts at 0.
#[test]
fn levers_order_fires_per_day() {
    let mut c = account();
    with_records(|r| r.px.as_mut().unwrap().limits[L_ORDER_FIRES_PER_DAY] = 2);
    let id = place(&mut c, "{}", T0 + 1);
    for i in 0..2u64 {
        relayer(T0 + 10 + i);
        assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
        assert_eq!(events("relayer_fire_budget_exhausted").len(), i as usize);
        settle(&mut c, id, 1000, PromiseResult::Failed, "token", json!({}));
    }
    relayer(T0 + 20);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), fires::E_RELAYER_BUDGET);
    device(T0 + 21);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok", "a device fire isn't counted");
    // the device fire's partial fill reduces; it was never counted, so nothing is given back
    settle(&mut c, id, 1000, used(400), "token", json!({"device": true}));
    assert_eq!(c.get_fire_state(U64(id)).fires, 2, "the device fire was never counted");
    relayer(T0 + DAY + 1);
    let rest = Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(RHEA),
        amount: U128(600),
        msg: rhea_one(MEME, WRAP, 3),
        gas: U64(150 * TGAS),
    };
    assert_eq!(fire(&mut c, id, vec![rest], None), "ok", "a new day, the reduced order");
    settle(&mut c, id, 600, used(100), "token", json!({"day": D0 + DAY}));
    assert_eq!(c.get_fire_state(U64(id)).fires, 0, "the reduce gave it back");
}

/// §5.14 design 10, MS-T3: `max_unproven_reopens` counts relayer reopens after a trade call that sent
/// native NEAR outside wrap.near (`order_unproven_reopen`); at the limit the next relayer fire is
/// `E_ORDER_UNPROVEN` until a device action (a device fire resets it); a token-proof reopen never counts.
#[test]
fn levers_max_unproven_reopens() {
    let mut c = account();
    with_records(|r| r.px.as_mut().unwrap().limits[L_MAX_UNPROVEN_REOPENS] = 3);
    let id = place(&mut c, "{}", T0 + 1);
    for i in 0..3u64 {
        relayer(T0 + 10 + i);
        assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
        settle(&mut c, id, 1000, used(0), "token", json!({"native_trade": true}));
        assert_eq!(events("order_unproven_reopen")[0]["count"], i + 1);
    }
    relayer(T0 + 20);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), fires::E_ORDER_UNPROVEN);
    device(T0 + 21);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
    assert_eq!(c.get_fire_state(U64(id)).unproven, 0, "a device fire resets it");
    settle(&mut c, id, 1000, used(0), "token", json!({}));
    relayer(T0 + 22);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
    settle(&mut c, id, 1000, PromiseResult::Failed, "token", json!({}));
    assert_eq!(c.get_fire_state(U64(id)).unproven, 0, "no native NEAR: never counted");
    // a relayer fire that trades (a partial fill reduces the order) starts the count again
    relayer(T0 + 23);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
    settle(&mut c, id, 1000, used(0), "token", json!({"native_trade": true}));
    assert_eq!(c.get_fire_state(U64(id)).unproven, 1);
    relayer(T0 + 24);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
    settle(&mut c, id, 1000, used(400), "token", json!({}));
    assert_eq!(c.get_order(U64(id)).unwrap().amount_in, U128(600), "reduced");
    assert_eq!(c.get_fire_state(U64(id)).unproven, 0, "a trade resets it");
}

/// O-03 (Q10): a partial fill on the token proof (a sell) or wrap.near's resolve (a buy) reduces the
/// order: amount − used, min_out pro rata rounded up; the order reopens (`order_reduced`); a Chain
/// order's legs scale (min_mid up, max_mid down); `ORDER_REDUCE` off at the fire, or a curve proof,
/// consumes it as 1.6.0.
#[test]
fn o03_partial_fill_reduces() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + 1);
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
    assert_eq!(crate::tests::pending_record_exact(), vec![id], "C70-29: the fire lists it");
    settle(&mut c, id, 1000, used(333), "token", json!({}));
    assert!(crate::tests::pending_record_exact().is_empty(), "C70-29: a reduce unlists it");
    let o = c.get_order(U64(id)).unwrap();
    assert_eq!((o.amount_in.0, o.min_out.0, o.pending), (667, 4, false), "ceil(5 x 667 / 1000) = 4");
    assert_eq!(o.revision, U64(1), "C70-28: a reduce is a new revision");
    assert_eq!(
        events("order_reduced")[0],
        json!({"order_id": id.to_string(), "used": "333", "amount_in": "667", "min_out": "4"})
    );
    // flagged off at the fire: consumed
    relayer(T0 + 3);
    let op = Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(RHEA),
        amount: U128(667),
        msg: rhea_one(MEME, WRAP, 4),
        gas: U64(150 * TGAS),
    };
    assert_eq!(fire(&mut c, id, vec![op], None), "ok");
    settle(&mut c, id, 667, used(100), "token", json!({"no_reduce": true}));
    assert!(c.get_order(U64(id)).is_none());
    assert_eq!(c.get_fire_state(U64(id)).nonce, U64(0), "the fire record goes with its order");
    // a curve proof never reduces
    let id2 = place(&mut c, "{}", T0 + 4);
    relayer(T0 + 5);
    assert_eq!(fire(&mut c, id2, vec![sell_op(5)], None), "ok");
    settle(&mut c, id2, 1000, used(400), "curve_out", json!({}));
    assert!(c.get_order(U64(id2)).is_none());
    // the Chain legs
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 6);
    let mut o = crate::Order {
        token_in: a(MEME),
        token_out: a(WRAP),
        amount_in: U128(1000),
        min_out: U128(10),
        trigger_meta: String::new(),
        expires_at_ns: U64(T0 + DAY),
        dexes: vec![a(RHEA), a(DCL)],
        pending: true,
    };
    crate::chain::save_via(
        99,
        &crate::chain::OrderVia {
            q: a("q.near"),
            leg1_dex: a(RHEA),
            leg2_dex: a(DCL),
            min_mid: U128(301),
            max_mid: U128(1003),
        },
    );
    assert!(fires::reduce(99, &mut o, 700, None, &a(WRAP)));
    let v = crate::chain::load_via(99).unwrap();
    assert_eq!((o.amount_in.0, o.min_out.0, v.min_mid.0, v.max_mid.0), (300, 3, 91, 300));
    // equal bounds: min_mid rounds up, max_mid down; max_mid never under min_mid
    o.amount_in = U128(1000);
    crate::chain::save_via(
        98,
        &crate::chain::OrderVia {
            q: a("q.near"),
            leg1_dex: a(RHEA),
            leg2_dex: a(DCL),
            min_mid: U128(301),
            max_mid: U128(301),
        },
    );
    assert!(fires::reduce(98, &mut o, 700, None, &a(WRAP)));
    let v = crate::chain::load_via(98).unwrap();
    assert_eq!((v.min_mid.0, v.max_mid.0), (91, 91));
}

/// m14: only a relayer's no-op continuation pull counts toward `cont_noop_per_day`; the pull that
/// reaches the limit logs `cont_noop_budget_exhausted` (the callbacks keep the fire's signer key).
#[test]
fn m14_only_relayer_noops_count() {
    let c = account();
    let id = crate::chain::CONT_BASE + 5;
    device(T0 + 2);
    fires::cont_noop(id, 2, T0 + 2);
    assert_eq!(c.get_fire_state(U64(id)).fires, 0, "a device pull");
    relayer(T0 + 2);
    fires::cont_noop(id, 2, T0 + 2);
    assert!(events("cont_noop_budget_exhausted").is_empty());
    relayer(T0 + 3);
    fires::cont_noop(id, 2, T0 + 3);
    assert_eq!(events("cont_noop_budget_exhausted"), vec![json!({"id": id.to_string()})]);
    assert_eq!(c.get_fire_state(U64(id)).fires, 2);
}

proptest! {
    /// O-03 rounding (D10): the reduced floor is never below pro rata and never 0; the legs' bounds
    /// never cross; `mul_div_ceil` is exact.
    #[test]
    fn prop_reduce_never_loosens(total in 2u128..u128::MAX, min_out in 1u128..u128::MAX, used_pct in 1u128..10_000,
        min_mid in 1u128..u128::MAX / 2, spread in 0u128..u128::MAX / 2) {
        let used = (crate::policy::mul_div(total, used_pct, 10_000)).clamp(1, total - 1);
        let left = total - used;
        let m = fires::mul_div_ceil(min_out, left, total).max(1);
        prop_assert!(m >= crate::policy::mul_div(min_out, left, total) && m >= 1);
        prop_assert!(m <= min_out);
        let lo = fires::mul_div_ceil(min_mid, left, total).max(1);
        let hi = crate::policy::mul_div(min_mid + spread, left, total).max(lo);
        prop_assert!(lo <= hi);
    }

    #[test]
    fn prop_mul_div_ceil_exact(a in any::<u64>(), b in 0u64..1_000_000, c in 1u64..1_000_000) {
        let (a, b, c) = (a as u128, b.min(c) as u128, c as u128);
        prop_assert_eq!(fires::mul_div_ceil(a, b, c), (a * b).div_ceil(c));
    }
}

/// X-19 (§5.14 design 3): the measured-settle gas allowance per key kind: a plain key (device or a
/// plain automation key) prepaid x 1e9; a gas key `ag` names only the reward bound (3/10 of it).
#[test]
fn x19_allowance_per_key_kind() {
    account();
    cx(me().as_str(), None, 0, T0, H);
    assert_eq!(crate::venues::settle::gas_allowance(), 300 * TGAS as u128 * 1_000_000_000);
    relayer(T0);
    assert_eq!(
        crate::venues::settle::gas_allowance(),
        300 * TGAS as u128 * 1_000_000_000,
        "a plain automation key"
    );
    // the owner installs a gas key; its AddKey lands (`ag` names it)
    let mut c = account();
    let gk: PublicKey = ed25519_str(&[9; 32]).parse().unwrap();
    owner(T0 + 1);
    c.owner_set_automation_key(gk.clone(), U128(0), Some(true), None);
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
    c.on_automation_set(gk.clone(), None, Some(true), Some("now".into()), Some(4));
    assert_eq!(crate::automation::gas_lanes(&gk), Some(4));
    cx(me().as_str(), Some(gk), 0, T0 + 2, H);
    assert_eq!(
        crate::venues::settle::gas_allowance(),
        300 * TGAS as u128 * 300_000_000,
        "a gas key: the reward only"
    );
}

/// A-06: the fill threshold (89% of min_out, rounded up, at least 1), and the branches of
/// `on_nearrr_settled`: under the lock a readable balance decides (dust reopens, the threshold fills);
/// the lock expired or re-taken consumes with no fee (MS-T5's lock half: a sandbox can't hold a receipt
/// 300 blocks; the unreadable half is the sandbox row).
#[test]
fn a06_nearrr_threshold_and_lock() {
    use crate::venues::factory::nearrr_threshold;
    assert_eq!(
        (nearrr_threshold(0), nearrr_threshold(1), nearrr_threshold(100), nearrr_threshold(101)),
        (1, 1, 89, 90)
    );
    let mut c = account();
    let tok = a("t.nearrr.near");
    let run = |c: &mut TradingAccount, locked: bool, after: u128| {
        ctx(me().as_str(), 0, 20 * NEAR, T0);
        let id = "order:1".to_string();
        crate::chain::unlock(tok.as_str(), &crate::venues::factory::lock_holder(&id));
        if locked {
            crate::chain::lock(tok.as_str(), &crate::venues::factory::lock_holder(&id));
        }
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .account_balance(NearToken::from_yoctonear(20 * NEAR))
                .block_timestamp(T0 + 10)
                .storage_usage(200_000)
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![PromiseResult::Successful(format!("\"{after}\"").into_bytes())],
        );
        let s: SettleArgs =
            serde_json::from_value(json!({"client_order_id": id, "amount": "1000", "counted": "1000",
            "fee": "10", "day_start": D0.to_string(), "proof": "curve_near"}))
            .unwrap();
        c.on_nearrr_settled(s, U128(10), tok.clone(), Some(U128(100)));
        (events("settled")[0].clone(), events("nearrr_refunded"), events("nearrr_unproven"))
    };
    let (s, r, u) = run(&mut c, true, 98);
    assert_eq!((s["used"].clone(), s["fee"].clone(), r.len(), u.len()), (json!("0"), json!("0"), 1, 0));
    assert_eq!(r[0], json!({"client_order_id": "order:1", "received": "88", "threshold": "89"}));
    let (s, ..) = run(&mut c, true, 99);
    assert_eq!((s["used"].clone(), s["fee"].clone()), (json!("1000"), json!("10")), "89 received: a fill");
    let (s, r, u) = run(&mut c, false, 500);
    assert_eq!((s["used"].clone(), s["fee"].clone(), r.len()), (json!("1000"), json!("0"), 0));
    assert_eq!(u[0], json!({"client_order_id": "order:1", "reason": "lock_expired", "received": "490"}));
}

/// A-06 (§5.4): `ft_on_transfer` is the one new method any caller reaches: it keeps the tokens ("0"),
/// writes no state, logs nothing, and refuses a deposit.
#[test]
fn a06_ft_on_transfer_keeps_and_writes_nothing() {
    let c = account();
    for pred in ["meme.near", "stranger.near", me().as_str()] {
        cx(pred, None, 0, T0, H);
        let before = env::storage_usage();
        assert_eq!(c.ft_on_transfer(a("x.near"), U128(5), "anything".into()), U128(0));
        assert_eq!(env::storage_usage(), before);
        assert!(get_logs().is_empty());
    }
    cx("meme.near", None, 1, T0, H);
    assert_eq!(
        outcome(|| {
            c.ft_on_transfer(a("x.near"), U128(5), String::new());
        }),
        "E_NOT_PAYABLE"
    );
}

/// §5.12: the account's relayer fires are counted per UTC day (`fb`): the 500th logs
/// `relayer_fire_rate_high` once; nothing is refused.
#[test]
fn fb_relayer_fire_rate_alarm_only() {
    let mut c = account();
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 1);
    let mut v = (T0 - T0 % DAY).to_le_bytes().to_vec();
    v.extend(498u32.to_le_bytes());
    env::storage_write(b"fb", &v);
    let ids: Vec<u64> = (0..3).map(|i| place(&mut c, "{}", T0 + 2 + i)).collect();
    for (i, id) in ids.iter().enumerate() {
        relayer(T0 + 10 + i as u64);
        assert_eq!(fire(&mut c, *id, vec![sell_op(5)], None), "ok");
        assert_eq!(events("relayer_fire_rate_high").len(), usize::from(i == 1), "fire {i}");
    }
    assert_eq!(c.get_fire_state(U64(ids[0])).account_fires_today, 501);
    // a new UTC day starts the count again (yesterday's 499 never reaches the alarm)
    let id = place(&mut c, "{}", T0 + 20);
    let mut v = (T0 - T0 % DAY - DAY).to_le_bytes().to_vec();
    v.extend(499u32.to_le_bytes());
    env::storage_write(b"fb", &v);
    relayer(T0 + 21);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
    assert!(events("relayer_fire_rate_high").is_empty());
    assert_eq!(c.get_fire_state(U64(id)).account_fires_today, 1);
}

/// X-18 (Q17): a meme.cooking presale deposit carries no fee (its spend still counts).
#[test]
fn x18_presale_deposit_has_no_fee() {
    let allow = vec![Dex {
        id: a("meme-cooking.near"),
        kind: DexKind::FactoryCurve(crate::venues::FactoryPad::MemeCooking),
    }];
    let t = crate::venues::CurveTrade {
        venue: a("meme-cooking.near"),
        market: Some("42".into()),
        quote: None,
        amount: U128(NEAR),
        min_out: U128(1),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    };
    let (m, w) = (me(), a(WRAP));
    let ctx = crate::venues::Ctx {
        me: &m,
        wrap: &w,
        fee_bps: 100,
        now_ns: T0,
        order_min_out: None,
        table: &crate::venues::Rows::NONE,
    };
    let p = crate::venues::plan(&allow, true, &t, &ctx).unwrap();
    assert_eq!((p.fee, p.spend, p.counted), (0, NEAR, NEAR));
}

/// X-10 (RA7-6): `init` logs the weekly allowance it writes.
#[test]
fn x10_init_logs_the_allowance() {
    ctx("tt.near", 0, NEAR, T0);
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        vec![Dex { id: a(RHEA), kind: DexKind::RheaClassic }],
        a(WRAP),
        Some(AutomationInit {
            public_key: auto_pk(),
            allowance: U128(NEAR),
            weekly_yocto: Some(U128(7 * NEAR)),
            lanes: None,
        }),
        None,
        None,
    );
    assert_eq!(
        events("relayer_allowance_set"),
        vec![json!({"old_weekly_yocto": null, "new_weekly_yocto": (7 * NEAR).to_string()})]
    );
}

/// m14: a relayer continuation is refused past `cont_noop_per_day` no-op pulls of its route today
/// (`E_CONT_BUDGET`, 200 by default), a pull-only step too; a device continuation never is; a new day
/// starts at 0.
#[test]
fn m14_continuation_noop_budget() {
    use crate::chain::*;
    let mut c = account();
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 1);
    let route = Route {
        kind: RouteKind::IntentsBuy,
        q: a("q.near"),
        origin: a(WRAP),
        deposit_address: "addr".into(),
        funded: U128(NEAR),
        quote_amount: U128(NEAR),
        q_min: U128(990),
        q_quoted: U128(1000),
        slippage_bps: 100,
        fee_escrow: U128(0),
        cont: Some(ContTerms { token_out: a(MEME), dexes: vec![a(DCL)], min_final: U128(50) }),
        cont_deadline_ns: U64(T0 + 1),
        quote_deadline_ns: U64(T0 + DAY),
        credited: U128(0),
        spent: U128(0),
        state: RouteState::Funded,
        cont_id: U64(CONT_BASE),
        pending: false,
        pending_height: U64(0),
    };
    save_route("r1", &route).unwrap();
    let cont = new_cont("r1");
    let mut rf = Rf::default();
    *rf.fires_on(T0 + 2) = 200;
    rf.save(cont);
    let pull = Op::IntentsPull(crate::chain::exec::IntentsPull { token: a("q.near"), amount: U128(1000) });
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, cont, vec![pull.clone()], None), fires::E_CONT_BUDGET, "a pull-only step too");
    device(T0 + 2);
    assert_eq!(fire(&mut c, cont, vec![pull.clone()], None), "ok", "a device continuation");
    assert_eq!(c.get_fire_state(U64(cont)).nonce, U64(1));
    let mut r = load_route("r1").unwrap();
    r.pending = false;
    save_route("r1", &r).unwrap();
    crate::chain::unlock("q.near", "r1");
    relayer(D0 + DAY + 1);
    assert_eq!(fire(&mut c, cont, vec![pull], None), "ok", "a new day");
}

/// X-13 (WP1): every `tax_gate_refused` names its reason; a reserve race or a busy input never reads
/// as a tax. The races (a concurrent execute spending the reserved NEAR, a route locking the input
/// between the fire and its gate) are two receipts a sandbox can't order: here `on_tax_gate` runs on the
/// state each race leaves, with the view result the protocol delivers. (`tax` and `unreadable` are also
/// the sandbox's: venues_tax.rs.)
#[test]
fn x13_tax_gate_refused_reasons() {
    use crate::venues::tax::{Gate, GatedCall, TaxKind};
    let mut c = account();
    let g = Gate {
        token: a("ribbit-2.nearlytrade.near"),
        dex: RHEA.into(),
        kind: TaxKind::Nearly,
        floor: U128(1_000),
        min_out: U128(10_000),
        native_out: U128(0),
        view_gas_tgas: 5,
        any_pair: false,
    };
    let call = |deposit: u128, receiver: &str| GatedCall {
        receiver: a(receiver),
        method: if deposit > 1 { "deposit_near".into() } else { "ft_transfer_call".into() },
        args: "{}".into(),
        deposit: U128(deposit),
        gas: U64(30 * TGAS),
    };
    ctx(me().as_str(), 0, 20 * NEAR, T0);
    crate::chain::lock("busy.near", "route-x");
    let nearly =
        |buy: u32| json!({"tax": {"buy_bps": buy, "sell_bps": 0, "pairs": [RHEA]}}).to_string().into_bytes();
    for (r, cl, want) in [
        (PromiseResult::Successful(nearly(9_000)), call(1, MEME), "tax"),
        (PromiseResult::Successful(nearly(1_200)), call(1, MEME), "tax"),
        (PromiseResult::Successful(b"not json".to_vec()), call(1, MEME), "unreadable"),
        (PromiseResult::Successful(vec![b' '; 20_000]), call(1, MEME), "unreadable"),
        (PromiseResult::Failed, call(100 * NEAR, PLACH), "reserve"),
        (PromiseResult::Failed, call(1, "busy.near"), "q_busy"),
    ] {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .account_balance(NearToken::from_yoctonear(20 * NEAR))
                .storage_usage(200_000)
                .block_timestamp(T0 + 1)
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![r],
        );
        let s: SettleArgs = serde_json::from_value(json!({"client_order_id": "order:1", "amount": "5",
            "counted": "0", "fee": "0", "day_start": D0.to_string(), "proof": "token"}))
        .unwrap();
        c.on_tax_gate(s, g.clone(), cl);
        assert_eq!(events("tax_gate_refused")[0]["reason"], want);
    }
}

/// B5b (CTO, 27 Nov 10:52Z): a gated fire's native deposit (Plach `deposit_near`) is re-checked against free
/// liquid NEAR, escrowed route fees out, as `on_tax_gate_chain` does (`reserve_ok_at`): a deposit that leaves
/// RESERVE + 0.005 N is refused `reserve` while 0.01 N sits in escrow, and sent once it is gone. Red before:
/// `on_tax_gate` read `liquid_balance()` alone, so the escrow went out as the deposit.
#[test]
fn b5b_tax_gate_deposit_keeps_escrow() {
    use crate::venues::tax::{Gate, GatedCall, TaxKind};
    let mut c = account();
    let g = Gate {
        token: a("ribbit-2.nearlytrade.near"),
        dex: RHEA.into(),
        kind: TaxKind::Nearly,
        floor: U128(1_000),
        min_out: U128(10_000),
        native_out: U128(0),
        view_gas_tgas: 5,
        any_pair: false,
    };
    let liquid = 20 * NEAR - 200_000 * env::storage_byte_cost().as_yoctonear();
    let call = GatedCall {
        receiver: a(PLACH),
        method: "deposit_near".into(),
        args: "{}".into(),
        deposit: U128(liquid - RESERVE - NEAR / 200),
        gas: U64(30 * TGAS),
    };
    let gate = |c: &mut TradingAccount| {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .account_balance(NearToken::from_yoctonear(20 * NEAR))
                .storage_usage(200_000)
                .block_timestamp(T0 + 1)
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![PromiseResult::Failed],
        );
        let s: SettleArgs = serde_json::from_value(json!({"client_order_id": "order:1", "amount": "5",
            "counted": "0", "fee": "0", "day_start": D0.to_string(), "proof": "token"}))
        .unwrap();
        c.on_tax_gate(s, g.clone(), call.clone());
        events("tax_gate_refused")
    };
    crate::chain::escrow_add(NEAR / 100);
    let r = gate(&mut c);
    assert_eq!(r.first().map(|e| e["reason"].clone()), Some(json!("reserve")), "escrow is not free");
    crate::chain::escrow_sub(NEAR / 100);
    assert_eq!(gate(&mut c), Vec::<Value>::new(), "sent");
}

/// MS7 (MS-T10, plan §5.14): `on_kelytra_done` on an undelivered refund (`withdraw` resolved false)
/// consumes the order with no fee and keeps the spend; a delivered refund is a failed swap (reopen).
#[test]
fn ms7_kelytra_undelivered_refund_consumes() {
    let mut c = account();
    let ids = [place(&mut c, "{}", T0 + 1), place(&mut c, "{}", T0 + 2)];
    for (id, r, reopened) in [(ids[0], b"false".to_vec(), false), (ids[1], b"true".to_vec(), true)] {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .account_balance(NearToken::from_yoctonear(20 * NEAR))
                .storage_usage(200_000)
                .block_timestamp(T0 + 3)
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![PromiseResult::Successful(r)],
        );
        let s: SettleArgs = serde_json::from_value(json!({"client_order_id": format!("order:{id}"), "amount": "1000",
            "counted": "1000", "fee": "10", "day_start": D0.to_string(), "order_id": id.to_string(), "proof": "curve_out"}))
        .unwrap();
        let k: crate::venues::kelytra::KelArgs = serde_json::from_value(
            json!({"buy": true, "launch": "0", "min_out": "5", "dex": 0, "ex": "kel.near"}),
        )
        .unwrap();
        c.on_kelytra_done(s, k, a(WRAP), U128(1000), U128(0), true);
        assert_eq!(events("kelytra_held").len(), usize::from(!reopened));
        assert_eq!(events("order_reopened").len(), usize::from(reopened));
        let st = &events("settled")[0];
        assert_eq!(
            (st["used"].clone(), st["fee"].clone()),
            if reopened { (json!("0"), json!("0")) } else { (json!("1000"), json!("0")) }
        );
        ctx(me().as_str(), 0, 20 * NEAR, T0 + 4);
        assert_eq!(c.get_order(U64(id)).is_some(), reopened, "consumed by the undelivered refund");
    }
}

/// MS6 for a venue's planned pre-calls (UNR-C-01 / UNR-D-18): an Aidols-family buy registers the
/// account on its token first; past `side_deposits_per_target`, a relayer fire fails closed with
/// `E_OUTPUT_STORAGE` and never silently drops the registration or calls the curve.
#[test]
fn ms6_venue_pre_calls_count_per_target() {
    let mut c = account();
    let tok = "tok.aidols.near";
    device(T0 + 1);
    let id =
        c.place_order(a(WRAP), a(tok), U128(1000), U128(5), "{}".into(), U64(T0 + DAY), vec![a(AIDOLS)]).0;
    let buy = Op::CurveBuy(crate::venues::CurveTrade {
        venue: a(AIDOLS),
        market: Some(tok.into()),
        quote: None,
        amount: U128(1000),
        min_out: U128(5),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    });
    for i in 0..3u64 {
        relayer(T0 + 10 + i);
        let res = fire(&mut c, id, vec![buy.clone()], None);
        if i < 2 {
            assert_eq!(res, "ok", "fire {i}");
            let regs = get_created_receipts().iter().filter(|r| r.receiver_id.as_str() == tok).count();
            assert_eq!((regs, events("side_deposit_skipped").len()), (1, 0), "fire {i}");
            settle(&mut c, id, 1000, PromiseResult::Failed, "token", json!({}));
        } else {
            assert_eq!(res, fires::E_OUTPUT_STORAGE, "fire {i}: Aidols pre-call fails closed past MS6");
            assert!(get_created_receipts().is_empty(), "fire {i}: no swap scheduled");
            assert!(events("side_deposit_skipped").is_empty(), "fire {i}: never dropped");
        }
    }
}

/// §5.14 design 10's wiring: a relayer fire whose trade call sends native NEAR outside wrap.near (a
/// Plach `deposit_near`) marks its settle `native_trade`; a device fire of it, and a token sell, never do.
#[test]
fn native_trade_flag_rides_in_the_settle() {
    use super::v170_frozen::self_calls;
    let mut c = account();
    let amt = NEAR / 100;
    let near_buy = || {
        Op::PlachDepositNear {
        dex: a(PLACH),
        amount: U128(amt),
        msg: json!({"operations": [
            {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "0AAAAA==", "asset_in": "near",
                "asset_out": "nep141:meme.near", "amount": {"Amount": {"ExactIn": amt.to_string()}}, "constraint": "7"}},
            {"Withdraw": {"asset_id": "nep141:meme.near", "amount": {"Full": {"at_least": "7"}},
                "to": null, "rescue_address": null}}], "referrer": "fees.near"})
        .to_string(),
        gas: U64(200 * TGAS),
    }
    };
    let settle_of = || {
        self_calls()
            .into_iter()
            .find(|(m, _)| m == "on_swap_settled")
            .map(|(_, v)| v)
            .expect("on_swap_settled")
    };
    let ids: Vec<u64> = (0..2)
        .map(|i| {
            device(T0 + 1 + i);
            c.place_order(a(WRAP), a(MEME), U128(amt), U128(7), "{}".into(), U64(T0 + DAY), vec![a(PLACH)]).0
        })
        .collect();
    relayer(T0 + 10);
    assert_eq!(fire(&mut c, ids[0], vec![near_buy()], None), "ok");
    assert_eq!(settle_of()["native_trade"], json!(true));
    device(T0 + 11);
    assert_eq!(fire(&mut c, ids[1], vec![near_buy()], None), "ok");
    assert_eq!(settle_of().get("native_trade"), None, "a device fire");
    let sell = place(&mut c, "{}", T0 + 12);
    relayer(T0 + 13);
    assert_eq!(fire(&mut c, sell, vec![sell_op(5)], None), "ok");
    assert_eq!(settle_of().get("native_trade"), None, "a token sell");
}

/// O-03: `ORDER_REDUCE` is read at the fire (plan §3.5 features): off, the fire's settle carries
/// `no_reduce` (a partial fill then consumes the order, as 1.6.0); on, it carries nothing.
#[test]
fn o03_feature_off_at_the_fire_rides_in_the_settle() {
    use super::v170_frozen::self_calls;
    let mut c = account();
    let settle_of = || {
        self_calls()
            .into_iter()
            .find(|(m, _)| m == "on_swap_settled")
            .map(|(_, v)| v)
            .expect("on_swap_settled")
    };
    let id = place(&mut c, "{}", T0 + 1);
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
    assert_eq!(settle_of().get("no_reduce"), None);
    settle(&mut c, id, 1000, PromiseResult::Failed, "token", json!({}));
    with_records(|r| r.px.as_mut().unwrap().features_off |= 1 << F_ORDER_REDUCE);
    relayer(T0 + 3);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok");
    assert_eq!(settle_of()["no_reduce"], json!(true));
}

/// §5.14 design 10: a Kelytra buy wraps its NEAR (the exchange never takes native NEAR), so its setup's
/// paid registrations (the last planned call) never mark the fire a native trade.
#[test]
fn kelytra_setup_is_not_a_native_trade() {
    use super::v170_frozen::self_calls;
    // a relayer setup fire registers its output too (out_regs): 10 + 5 + KELYTRA_SETUP_TGAS 250 + 5 + its two planned
    // calls 2 x 5 + GAS_CALLBACK 22 + 5 + GAS_OVERHEAD 28 = 335 (W33; 323 at W12), past 300 on 1.7.0 (layout 11.1): the executor's attach
    PREPAID.with(|p| p.set(crate::tests::MOCK_PREPAID_TGAS));
    let ex = "kel.near";
    let mut c = account_with(vec![Dex { id: a(ex), kind: DexKind::Kelytra }]);
    device(T0 + 1);
    let id = c
        .place_order(
            a(WRAP),
            a("t0.kel.near"),
            U128(NEAR / 10),
            U128(5),
            "{}".into(),
            U64(T0 + DAY),
            vec![a(ex)],
        )
        .0;
    let buy = Op::CurveBuy(crate::venues::CurveTrade {
        venue: a(ex),
        market: Some("0".into()),
        quote: None,
        amount: U128(NEAR / 10),
        min_out: U128(5),
        max_out: None,
        gas: U64(crate::venues::kelytra::SETUP_GAS * TGAS),
        setup: true,
    });
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, id, vec![buy], None), "ok");
    let (m, v) = self_calls().pop().expect("a scheduled callback");
    assert_eq!(m, "on_kelytra_registered");
    assert_eq!(v["settle"].get("native_trade"), None, "{v}");
    // review m4 (MS6): the setup sends two register_balance deposits to the exchange, so a relayer
    // fire counts two side deposits there (one on the launch token)
    let side = c.get_fire_state(U64(id)).side;
    assert_eq!(side, vec![(a("t0.kel.near"), 1), (a(ex), 2)], "{side:?}");
    PREPAID.with(|p| p.set(300));
}

/// Review m4 (MS6): with one side deposit left at the exchange, a Kelytra setup (which needs two there)
/// is skipped whole: the fire trades without it and logs `side_deposit_skipped` for the exchange.
#[test]
fn kelytra_setup_needs_room_for_both_registrations() {
    let ex = "kel.near";
    let mut rf = Rf::default();
    assert!(rf.take_side(&a(ex), 2), "one deposit already sent to the exchange");
    let targets = [a("t0.kel.near"), a(ex), a(ex)];
    assert!(!fires::takes_all(&mut rf.clone(), &targets, 2), "the second registration has no room");
    assert!(fires::takes_all(&mut Rf::default(), &targets, 2), "a fresh record takes all three");
}

/// Review m4 (MS6) at the lever's ceiling (`side_deposits_per_target` 8, model.rs LIMITS): each relayer
/// setup fire takes one deposit on the launch token and two at the exchange, so fires 1-4 take the
/// whole setup (t0 4, exchange 8) and fire 5 trades without it (its first callback is the deposit
/// step's), logging one `side_deposit_skipped`, for the exchange; the token's room is left unused.
/// Red at 08cb2d148 (the exchange counted once: fire 5 took the setup again).
#[test]
fn kelytra_setup_at_the_ceiling_limit() {
    use super::v170_frozen::self_calls;
    // a relayer setup fire registers its output too (out_regs): 10 + 5 + KELYTRA_SETUP_TGAS 250 + 5 + its two planned
    // calls 2 x 5 + GAS_CALLBACK 22 + 5 + GAS_OVERHEAD 28 = 335 (W33; 323 at W12), past 300 on 1.7.0 (layout 11.1): the executor's attach
    PREPAID.with(|p| p.set(crate::tests::MOCK_PREPAID_TGAS));
    let ex = "kel.near";
    let mut c = account_with(vec![Dex { id: a(ex), kind: DexKind::Kelytra }]);
    // the applied value, as a sync that applied a published limit leaves it (the overlay `px` only
    // lowers: effective.rs `limit`)
    with_records(|r| {
        use crate::platform::records::Pc;
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        let i = L_SIDE_DEPOSITS_PER_TARGET as u8;
        pc.atoms.retain(|(k, _)| !(k.section == S_LIMITS && k.field == i));
        pc.atoms.push((ItemKey::new(S_LIMITS, i, ""), Val::Num(LIMITS[L_SIDE_DEPOSITS_PER_TARGET].ceiling)));
    });
    device(T0 + 1);
    let id = c
        .place_order(
            a(WRAP),
            a("t0.kel.near"),
            U128(NEAR / 10),
            U128(5),
            "{}".into(),
            U64(T0 + DAY),
            vec![a(ex)],
        )
        .0;
    let buy = Op::CurveBuy(crate::venues::CurveTrade {
        venue: a(ex),
        market: Some("0".into()),
        quote: None,
        amount: U128(NEAR / 10),
        min_out: U128(5),
        max_out: None,
        gas: U64(crate::venues::kelytra::SETUP_GAS * TGAS),
        setup: true,
    });
    for i in 1..=5u64 {
        relayer(T0 + 1 + i);
        assert_eq!(fire(&mut c, id, vec![buy.clone()], None), "ok", "fire {i}");
        let (m, _) = self_calls().pop().expect("a scheduled callback");
        let skipped = events("side_deposit_skipped");
        let side = c.get_fire_state(U64(id)).side;
        if i <= 4 {
            assert_eq!(m, "on_kelytra_registered", "fire {i} takes the setup");
            assert!(skipped.is_empty(), "fire {i}: {skipped:?}");
            assert_eq!(side, vec![(a("t0.kel.near"), i as u8), (a(ex), 2 * i as u8)], "fire {i}");
        } else {
            assert_eq!(m, "on_kelytra_deposited", "fire {i} trades without the setup");
            assert_eq!(skipped, vec![json!({"order_id": id.to_string(), "target": ex})], "fire {i}");
            assert_eq!(side, vec![(a("t0.kel.near"), 4), (a(ex), 8)], "fire {i}: nothing taken");
        }
        settle(&mut c, id, NEAR / 10, PromiseResult::Failed, "wrap", json!({}));
    }
    PREPAID.with(|p| p.set(300));
}

/// Review m4 (MS6) in `run`, at an odd applied limit (3): fire 1 takes the whole setup (token 1,
/// exchange 2); fire 2 has one deposit of room left at the exchange, where the setup needs two, so it
/// trades without the setup, logs one `side_deposit_skipped` for the exchange and takes nothing.
/// Red at 08cb2d148 (the exchange counted once) and with the exchange listed twice but each target's
/// room checked alone (fire 2 passes the check on one deposit of room and takes the setup).
#[test]
fn kelytra_setup_one_room_left_at_the_exchange_skips_whole() {
    use super::v170_frozen::self_calls;
    // a relayer setup fire registers its output too (out_regs): 10 + 5 + KELYTRA_SETUP_TGAS 250 + 5 + its two planned
    // calls 2 x 5 + GAS_CALLBACK 22 + 5 + GAS_OVERHEAD 28 = 335 (W33; 323 at W12), past 300 on 1.7.0 (layout 11.1): the executor's attach
    PREPAID.with(|p| p.set(crate::tests::MOCK_PREPAID_TGAS));
    let ex = "kel.near";
    let mut c = account_with(vec![Dex { id: a(ex), kind: DexKind::Kelytra }]);
    with_records(|r| {
        use crate::platform::records::Pc;
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        let i = L_SIDE_DEPOSITS_PER_TARGET as u8;
        pc.atoms.retain(|(k, _)| !(k.section == S_LIMITS && k.field == i));
        pc.atoms.push((ItemKey::new(S_LIMITS, i, ""), Val::Num(3)));
    });
    device(T0 + 1);
    let id = c
        .place_order(
            a(WRAP),
            a("t0.kel.near"),
            U128(NEAR / 10),
            U128(5),
            "{}".into(),
            U64(T0 + DAY),
            vec![a(ex)],
        )
        .0;
    let buy = Op::CurveBuy(crate::venues::CurveTrade {
        venue: a(ex),
        market: Some("0".into()),
        quote: None,
        amount: U128(NEAR / 10),
        min_out: U128(5),
        max_out: None,
        gas: U64(crate::venues::kelytra::SETUP_GAS * TGAS),
        setup: true,
    });
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, id, vec![buy.clone()], None), "ok", "fire 1");
    let (m, _) = self_calls().pop().expect("a scheduled callback");
    assert_eq!(m, "on_kelytra_registered", "fire 1 takes the setup");
    assert!(events("side_deposit_skipped").is_empty(), "fire 1");
    assert_eq!(c.get_fire_state(U64(id)).side, vec![(a("t0.kel.near"), 1), (a(ex), 2)], "fire 1");
    settle(&mut c, id, NEAR / 10, PromiseResult::Failed, "wrap", json!({}));
    relayer(T0 + 3);
    assert_eq!(fire(&mut c, id, vec![buy], None), "ok", "fire 2");
    let (m, _) = self_calls().pop().expect("a scheduled callback");
    assert_eq!(m, "on_kelytra_deposited", "fire 2 trades without the setup");
    assert_eq!(
        events("side_deposit_skipped"),
        vec![json!({"order_id": id.to_string(), "target": ex})],
        "fire 2"
    );
    assert_eq!(
        c.get_fire_state(U64(id)).side,
        vec![(a("t0.kel.near"), 1), (a(ex), 2)],
        "fire 2: nothing taken"
    );
    PREPAID.with(|p| p.set(300));
}

/// A Nira NEAR buy's `setup` (the account's first buy of the launch) is no side deposit: the 0.02 N
/// storage part rides in the buy's own deposit (a failed buy refunds it whole, a fill consumes the
/// order), so a relayer fire attaches amount + NIRA_BUY_STORAGE on every fire, past
/// `side_deposits_per_target` too, records no side target and skips nothing; without setup it
/// attaches exactly the amount.
#[test]
fn nira_setup_fire_is_not_a_side_deposit() {
    use crate::venues::{CurveTrade, FactoryPad, NIRA_BUY_STORAGE};
    let nira = "curve10.latedata9580.near";
    let mut c = account_with(vec![Dex { id: a(nira), kind: DexKind::FactoryCurve(FactoryPad::Nira) }]);
    device(T0 + 1);
    let amt = NEAR / 10;
    let pos = a(&format!("ncat-270cba21.{nira}"));
    let id = c.place_order(a(WRAP), pos, U128(amt), U128(5), "{}".into(), U64(T0 + DAY), vec![a(nira)]).0;
    let buy = |setup: bool| {
        Op::CurveBuy(CurveTrade {
            venue: a(nira),
            market: Some("ncat-270cba21".into()),
            quote: None,
            amount: U128(amt),
            min_out: U128(5),
            max_out: None,
            gas: U64(100 * TGAS),
            setup,
        })
    };
    let deposits = || {
        get_created_receipts()
            .iter()
            .filter(|r| r.receiver_id.as_str() == nira)
            .flat_map(|r| r.actions.iter())
            .filter_map(|x| match x {
                MockAction::FunctionCallWeight { method_name, attached_deposit, .. } => {
                    Some((String::from_utf8(method_name.clone()).unwrap(), attached_deposit.as_yoctonear()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for (i, setup) in [true, true, true, false].into_iter().enumerate() {
        relayer(T0 + 10 + i as u64);
        assert_eq!(fire(&mut c, id, vec![buy(setup)], None), "ok", "fire {i}");
        let extra = if setup { NIRA_BUY_STORAGE } else { 0 };
        assert_eq!(deposits(), vec![("buy".to_string(), amt + extra)], "fire {i}");
        assert!(events("side_deposit_skipped").is_empty(), "fire {i}");
        settle(&mut c, id, amt, PromiseResult::Failed, "curve_near", json!({}));
    }
    assert!(c.get_fire_state(U64(id)).side.is_empty());
}

/// A funded IntentsBuy route `rid` whose continuation buys MEME on DCL from its Q (`q.near`); its id.
fn cont_route(rid: &str) -> u64 {
    use crate::chain::*;
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 1);
    let cont = new_cont(rid);
    let route = Route {
        kind: RouteKind::IntentsBuy,
        q: a("q.near"),
        origin: a(WRAP),
        deposit_address: "addr".into(),
        funded: U128(NEAR),
        quote_amount: U128(NEAR),
        q_min: U128(990),
        q_quoted: U128(1000),
        slippage_bps: 100,
        fee_escrow: U128(0),
        cont: Some(ContTerms { token_out: a(MEME), dexes: vec![a(DCL)], min_final: U128(50) }),
        cont_deadline_ns: U64(T0 + DAY),
        quote_deadline_ns: U64(T0 + DAY),
        credited: U128(0),
        spent: U128(0),
        state: RouteState::Funded,
        cont_id: U64(cont),
        pending: false,
        pending_height: U64(0),
    };
    save_route(rid, &route).unwrap();
    cont
}

/// CS15: a relayer continuation's swap step needs a co-signature while the platform's switch is on
/// (`E_COSIG_MISSING`); with it off it fires alone.
#[test]
fn cs15_relayer_continuation_swap_needs_a_cosignature() {
    let mut c = account();
    cosign_switch(true);
    let cont = cont_route("r2");
    let ops = vec![
        Op::IntentsPull(crate::chain::exec::IntentsPull { token: a("q.near"), amount: U128(1000) }),
        Op::FtTransferCall {
            token: a("q.near"),
            receiver_id: a(DCL),
            amount: U128(1000),
            msg: json!({"Swap": {"pool_ids": ["q.near|meme.near|2000"], "output_token": MEME, "min_output_amount": "50"}})
                .to_string(),
            gas: U64(100 * TGAS),
        },
    ];
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, cont, ops.clone(), None), fires::E_COSIG_MISSING);
    cosign_switch(false);
    relayer(T0 + 3);
    assert_eq!(fire(&mut c, cont, ops, None), "ok");
}

/// m14: the two no-op outcomes of a relayer continuation count toward its route's day: a refund
/// refused (the Q still at intents) and a pull that brought nothing (the callbacks keep the signer key).
#[test]
fn m14_noop_callbacks_count_the_route() {
    let mut c = account();
    let cont = cont_route("r3");
    let pull = crate::chain::exec::IntentsPull { token: a("q.near"), amount: U128(1000) };
    let cb = |r: PromiseResult| {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .signer_account_pk(auto_pk())
                .account_balance(NearToken::from_yoctonear(20 * NEAR))
                .block_timestamp(T0 + 5)
                .storage_usage(200_000)
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![r],
        );
    };
    cb(used(1000));
    c.on_cont_refund_check("r3".into(), pull.clone(), None, None, None);
    assert_eq!(events("route_refund_refused").len(), 1);
    assert_eq!(c.get_fire_state(U64(cont)).fires, 1, "a refused refund");
    cb(used(0));
    c.on_cont_pulled("r3".into(), pull, None, None, None, None, None);
    assert_eq!(events("route_pull_failed").len(), 1);
    assert_eq!(c.get_fire_state(U64(cont)).fires, 2, "a pull that brought nothing");
    // the route ends (its origin pulled back: refunded): its fire record goes with it
    cb(used(NEAR));
    c.on_cont_pulled(
        "r3".into(),
        crate::chain::exec::IntentsPull { token: a(WRAP), amount: U128(NEAR) },
        None,
        None,
        None,
        None,
        None,
    );
    assert_eq!(c.get_route("r3".into()).map(|r| r.state), Some(crate::chain::RouteState::Refunded));
    assert_eq!(c.get_fire_state(U64(cont)).fires, 0, "the ended route's record is gone");
}

// ======================= C70-85: a relayer fire registers its output =======================

/// A fire through `atomic` that also returns how many receipts it created before a refusal dropped them.
fn fire_sent(c: &mut TradingAccount, id: u64, ops: Vec<Op>) -> (String, usize) {
    let mut sent = 0;
    let r = atomic(|| {
        let r = outcome(|| c.execute_order(U64(id), ops, None, crate::tests::rev(U64(id))));
        sent = get_created_receipts().len();
        if r != "ok" {
            std::panic::panic_any(r);
        }
    });
    (r, sent)
}

const SDA: u128 = 1_250_000_000_000_000_000_000;

fn sd(t: &str) -> Op {
    Op::StorageDeposit { token: a(t), amount: U128(SDA) }
}

/// C70-85 rule 1 (contracts/tests/tests/dcl.rs `dcl_buy_output_unregistered_measured`: DCL 2.4.2 parks an
/// unregistered account's output in its owner-only lostfound and still charges the fee): a relayer fire whose
/// order pays out a token other than wNEAR carries a StorageDeposit of that token, through every swap op a
/// fire may carry (FtTransferCall, PlachDepositNear, ShardsBuy, CurveBuy). Without it the fire is
/// `E_OUTPUT_STORAGE` and no promise exists; the order is untouched (not Pending). With it (any amount,
/// 0 for an already registered token) it fires. Red on 9c152d720: every fire without it is "ok".
#[test]
fn c70_85_relayer_fire_needs_its_output_registered() {
    use super::v170_frozen::{SHARDS_F, SHARDS_T};
    let mut c = account_with(vec![Dex { id: a(SHARDS_F), kind: DexKind::ShardsToken }]);
    let amt = NEAR / 10;
    let plach_msg = format!(
        r#"{{"operations":[{{"SwapSimple":{{"dex_id":"slimedragon.near/xyk","message":"AQAAAA==","asset_in":"near","asset_out":"nep141:meme.near","amount":{{"Amount":{{"ExactIn":"{amt}"}}}},"constraint":"5"}}}},{{"Withdraw":{{"asset_id":"nep141:meme.near","amount":{{"Full":{{"at_least":"5"}}}},"to":null,"rescue_address":null}}}}],"referrer":"fees.near"}}"#
    );
    let tok = "tok.aidols.near";
    let cases: Vec<(&str, &str, &str, Op)> = vec![
        (
            "Rhea FtTransferCall",
            MEME,
            RHEA,
            Op::FtTransferCall {
                token: a(WRAP),
                receiver_id: a(RHEA),
                amount: U128(amt),
                msg: rhea_one(WRAP, MEME, 5),
                gas: U64(150 * TGAS),
            },
        ),
        (
            "DCL FtTransferCall",
            MEME,
            DCL,
            Op::FtTransferCall {
                token: a(WRAP),
                receiver_id: a(DCL),
                amount: U128(amt),
                msg: json!({"Swap": {"pool_ids": ["wrap.near|meme.near|2000"], "output_token": MEME,
                    "min_output_amount": "5"}})
                .to_string(),
                gas: U64(150 * TGAS),
            },
        ),
        (
            "PlachDepositNear",
            MEME,
            PLACH,
            Op::PlachDepositNear { dex: a(PLACH), amount: U128(amt), msg: plach_msg, gas: U64(200 * TGAS) },
        ),
        (
            "ShardsBuy",
            SHARDS_T,
            SHARDS_T,
            Op::ShardsBuy {
                token: a(SHARDS_T),
                amount: U128(amt),
                min_out: U128(5),
                gas: U64(100 * TGAS),
                pay: None,
            },
        ),
        (
            "CurveBuy",
            tok,
            AIDOLS,
            Op::CurveBuy(crate::venues::CurveTrade {
                venue: a(AIDOLS),
                market: Some(tok.into()),
                quote: None,
                amount: U128(amt),
                min_out: U128(5),
                max_out: None,
                gas: U64(100 * TGAS),
                setup: false,
            }),
        ),
    ];
    for (i, (what, out, dex, swap)) in cases.into_iter().enumerate() {
        let t = T0 + 10 * (i as u64 + 1);
        device(t);
        let id =
            c.place_order(a(WRAP), a(out), U128(amt), U128(5), "{}".into(), U64(T0 + DAY), vec![a(dex)]).0;
        relayer(t + 1);
        let (r, sent) = fire_sent(&mut c, id, vec![swap.clone()]);
        assert_eq!((r.as_str(), sent), ("E_OUTPUT_STORAGE", 0), "{what}: refused before any promise");
        assert!(!c.get_order(U64(id)).unwrap().pending, "{what}: the order is untouched");
        // a deposit to another token is not the output's
        let (r, _) = fire_sent(&mut c, id, vec![sd(WRAP), swap.clone()]);
        assert_eq!(r, "E_OUTPUT_STORAGE", "{what}: wNEAR is not its output");
        let reg = Op::StorageDeposit { token: a(out), amount: U128(0) };
        let (r, sent) = fire_sent(&mut c, id, vec![reg, swap]);
        assert_eq!(r, "ok", "{what}: with its output's deposit (0 for an already registered token)");
        assert!(sent > 0, "{what}");
        assert!(get_created_receipts().iter().any(|x| x.receiver_id.as_str() == out), "{what}: registered");
    }
}

/// C70-85 rule 1: an order paying wNEAR (a sell) needs no output deposit; the tab runner (a device fire of a
/// plain order) keeps 1.6.0's rule and needs none either (rule 3).
#[test]
fn c70_85_wnear_output_and_device_fires_need_no_deposit() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + 1);
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, id, vec![sell_op(5)], None), "ok", "a relayer sell");
    device(T0 + 3);
    let buy = c
        .place_order(a(WRAP), a(MEME), U128(NEAR / 10), U128(5), "{}".into(), U64(T0 + DAY), vec![a(RHEA)])
        .0;
    let op = Op::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(RHEA),
        amount: U128(NEAR / 10),
        msg: rhea_one(WRAP, MEME, 5),
        gas: U64(150 * TGAS),
    };
    device(T0 + 4);
    assert_eq!(fire(&mut c, buy, vec![op], None), "ok", "a device fire of a buy");
}

/// C70-85 rule 5: the required output deposit never counts toward MAX_OPS (4): 4 counted ops + the output's
/// deposit fire; 5 counted ops are still `E_GAS`, and a second deposit to the output is an ordinary op that
/// counts. Red on 9c152d720: the 4 + 1 fire is `E_GAS`.
#[test]
fn c70_85_required_deposit_not_counted_toward_max_ops() {
    let mut c = account();
    let amt = NEAR / 10;
    device(T0 + 1);
    let id = c.place_order(a(WRAP), a(MEME), U128(amt), U128(5), "{}".into(), U64(T0 + DAY), vec![a(RHEA)]).0;
    let buy = Op::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(RHEA),
        amount: U128(amt),
        msg: rhea_one(WRAP, MEME, 5),
        gas: U64(100 * TGAS),
    };
    let reg = Op::PlachRegisterAssets { dex: a(PLACH), asset_ids: vec!["near".into()] };
    let nd = |x: u128| Op::NearDeposit { amount: U128(x) };
    relayer(T0 + 2);
    // 5 counted + the output's deposit: still refused
    let five = vec![sd(MEME), nd(amt / 2), nd(amt / 2), sd(WRAP), reg.clone(), buy.clone()];
    assert_eq!(fire_sent(&mut c, id, five).0, "E_GAS");
    // a second deposit to the output counts like any other op (4 + 1 counted)
    let twice = vec![sd(MEME), sd(MEME), nd(amt), sd(WRAP), reg.clone(), buy.clone()];
    assert_eq!(fire_sent(&mut c, id, twice).0, "E_GAS");
    // 4 counted + the output's deposit
    let four = vec![sd(MEME), nd(amt), sd(WRAP), reg, buy];
    let (r, sent) = fire_sent(&mut c, id, four);
    assert_eq!(r, "ok");
    assert!(sent > 0);
}

/// C70-85 rule 6: MS6's side-deposit limit never drops or counts the required output deposit (it goes out on
/// every fire, past `side_deposits_per_target` too, and is never in the record); a side deposit to another
/// target is still counted and dropped past the limit. Red on 9c152d720: the third fire drops it.
#[test]
fn c70_85_ms6_never_drops_the_required_deposit() {
    let mut c = account();
    let amt = NEAR / 10;
    device(T0 + 1);
    let id = c.place_order(a(WRAP), a(MEME), U128(amt), U128(5), "{}".into(), U64(T0 + DAY), vec![a(RHEA)]).0;
    let buy = Op::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(RHEA),
        amount: U128(amt),
        msg: rhea_one(WRAP, MEME, 5),
        gas: U64(150 * TGAS),
    };
    let to = |t: &str| get_created_receipts().iter().filter(|r| r.receiver_id.as_str() == t).count();
    let reg_zero = Op::StorageDeposit { token: a(MEME), amount: U128(0) };
    // Zero-amount required output deposits remain exempt from MS6 while side deposits are capped at 2.
    for i in 0..4u64 {
        relayer(T0 + 10 + i);
        assert_eq!(fire(&mut c, id, vec![reg_zero.clone(), sd(WRAP), buy.clone()], None), "ok", "fire {i}");
        assert_eq!(to(MEME), 1, "fire {i}: zero-amount output deposit always goes out");
        let skipped = events("side_deposit_skipped");
        assert_eq!(skipped.len(), usize::from(i >= 2), "fire {i}: {skipped:?}");
        assert!(skipped.iter().all(|s| s["target"] == WRAP), "fire {i}: {skipped:?}");
        settle(&mut c, id, amt, PromiseResult::Failed, "wrap", json!({}));
    }
    assert_eq!(c.get_fire_state(U64(id)).side, vec![(a(WRAP), 2)], "zero-amount output never recorded");

    // UNR-D-06: positive (> 0) output deposits count toward MS6 and are dropped cleanly past the limit.
    device(T0 + 19);
    let id2 =
        c.place_order(a(WRAP), a(MEME), U128(amt), U128(5), "{}".into(), U64(T0 + DAY), vec![a(RHEA)]).0;
    for i in 0..3u64 {
        relayer(T0 + 20 + i);
        assert_eq!(fire(&mut c, id2, vec![sd(MEME), buy.clone()], None), "ok", "pos fire {i}");
        assert_eq!(to(MEME), usize::from(i < 2), "pos fire {i}: positive deposit dropped past limit");
        let skipped = events("side_deposit_skipped");
        assert_eq!(skipped.len(), usize::from(i >= 2), "pos fire {i}: {skipped:?}");
        assert!(skipped.iter().all(|s| s["target"] == MEME), "pos fire {i}: {skipped:?}");
        settle(&mut c, id2, amt, PromiseResult::Failed, "wrap", json!({}));
    }
    assert_eq!(c.get_fire_state(U64(id2)).side, vec![(a(MEME), 2)]);
}

// ======================= C70-83: the dust floor (with C70-27) =======================

/// `tgas` at GAS_PRICE_BOUND, in yocto.
fn floor_at(tgas: u64) -> u128 {
    u128::from(tgas * TGAS) * GAS_PRICE_BOUND
}

/// The settle the last fire scheduled, as the code wrote its args (`v160`: in their 1.6.0 shape, no
/// `fire_gas`), delivered with the swap's result `r`.
pub(super) fn settle_scheduled(c: &mut TradingAccount, r: PromiseResult, v160: bool) {
    let (m, v) = super::v170_frozen::scheduled();
    assert_eq!(m, "on_swap_settled");
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .signer_account_pk(auto_pk())
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 10)
            .storage_usage(200_000)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![r],
    );
    super::v170_deliver::deliver(c, &m, &super::v170_frozen::shape(v, v160));
}

/// C70-83 / C70-27: a sell to wNEAR partly filled (the token's resolve) completes when its reduced min_out (in
/// NEAR) is under the fire's cost (the order removed, `order_filled` with `dust` = the floor), and is reduced at
/// the floor (`order_reduced`). A relayer fire of a 150 TGas swap: floor 185 TGas x 2e8 = 0.037 N. A 1.6.0
/// receipt (no `fire_gas`) reduces as WP1 did. Red at the plumbing commit: the dust remainder stays.
#[test]
fn c70_83_sell_to_wnear_dust_floor() {
    let floor = floor_at(fires::canonical_fire_gas(false, false) / TGAS);
    for (min, dust, v160) in
        [(2 * (floor - 1), true, false), (2 * floor, false, false), (2 * (floor - 1), false, true)]
    {
        let mut c = account();
        owner(T0);
        device(T0 + 1);
        let id = c
            .place_order(a(MEME), a(WRAP), U128(1000), U128(min), "{}".into(), U64(T0 + DAY), vec![a(RHEA)])
            .0;
        let op = Op::FtTransferCall {
            token: a(MEME),
            receiver_id: a(RHEA),
            amount: U128(1000),
            msg: rhea_one(MEME, WRAP, min),
            gas: U64(150 * TGAS),
        };
        relayer(T0 + 2);
        assert_eq!(fire(&mut c, id, vec![op], None), "ok");
        settle_scheduled(&mut c, used(500), v160);
        let left_min = (min / 2).to_string();
        let row = format!("min_out {min}, 1.6.0 shape {v160}");
        if dust {
            assert!(c.get_order(U64(id)).is_none(), "{row}: completed");
            assert_eq!(
                events("order_filled"),
                vec![
                    json!({"order_id": id.to_string(), "used": "500", "amount_in": "500", "min_out": left_min,
                    "dust": floor.to_string()})
                ],
                "{row}"
            );
            assert!(events("order_reduced").is_empty(), "{row}");
            assert_eq!(c.get_fire_state(U64(id)).nonce, U64(0), "{row}: the fire record goes with its order");
        } else {
            let o = c.get_order(U64(id)).expect(&row);
            assert_eq!((o.amount_in.0, o.min_out.0.to_string(), o.pending), (500, left_min, false), "{row}");
            assert_eq!(events("order_reduced").len(), 1, "{row}");
            assert!(events("order_filled").is_empty(), "{row}");
        }
    }
}

/// C70-83 / C70-27: a buy (token_in wNEAR) partly filled (wrap.near's resolve) uses canonical buy
/// fire gas (175 TGas x 2e8) regardless of relayer vs device or extra prep ops / swap gas.
#[test]
fn c70_83_buy_dust_floor() {
    let amt = NEAR / 2;
    let floor = floor_at(fires::canonical_fire_gas(false, true) / TGAS);
    for (below, by_device) in [(true, false), (false, false), (true, true), (false, true)] {
        let (left, dust) = if below { (floor - 1, true) } else { (floor, false) };
        let mut c = account();
        owner(T0);
        device(T0 + 1);
        let id =
            c.place_order(a(WRAP), a(MEME), U128(amt), U128(5), "{}".into(), U64(T0 + DAY), vec![a(RHEA)]).0;
        let buy = Op::FtTransferCall {
            token: a(WRAP),
            receiver_id: a(RHEA),
            amount: U128(amt),
            msg: rhea_one(WRAP, MEME, 5),
            gas: U64(150 * TGAS),
        };
        if by_device {
            device(T0 + 2);
        } else {
            relayer(T0 + 2);
        }
        assert_eq!(fire(&mut c, id, vec![buy], None), "ok");
        settle_scheduled(&mut c, used(amt - left), false);
        let row = format!("left {left}, device {by_device}");
        assert_eq!(c.get_order(U64(id)).is_none(), dust, "{row}");
        if dust {
            let f = events("order_filled");
            assert_eq!(
                (f[0]["amount_in"].clone(), f[0]["dust"].clone()),
                (json!(left.to_string()), json!(floor.to_string())),
                "{row}"
            );
        } else {
            assert_eq!(c.get_order(U64(id)).unwrap().amount_in, U128(left), "{row}");
        }
    }
}

/// C70-83 (lead review of a5adbf604 + UNR-D-09): more prepaid gas, dummy prep ops, and inflated swap
/// gas never move the canonical floor.
#[test]
fn c70_83_more_prepaid_gas_never_moves_the_floor() {
    let floor = floor_at(fires::canonical_fire_gas(false, false) / TGAS);
    assert!(4 * floor < floor_at(1000));
    for (min, dust) in [(4 * floor, false), (2 * (floor - 1), true)] {
        for (tgas, extra_ops) in [(300, false), (1000, true)] {
            PREPAID.with(|p| p.set(tgas));
            let mut c = account();
            owner(T0);
            device(T0 + 1);
            let id = c
                .place_order(
                    a(MEME),
                    a(WRAP),
                    U128(1000),
                    U128(min),
                    "{}".into(),
                    U64(T0 + DAY),
                    vec![a(RHEA)],
                )
                .0;
            let swap_gas = if extra_ops { 200 } else { 150 };
            let op = Op::FtTransferCall {
                token: a(MEME),
                receiver_id: a(RHEA),
                amount: U128(1000),
                msg: rhea_one(MEME, WRAP, min),
                gas: U64(swap_gas * TGAS),
            };
            let mut ops =
                if extra_ops { vec![Op::StorageDeposit { token: a(WRAP), amount: U128(1) }] } else { vec![] };
            ops.push(op);
            relayer(T0 + 2);
            let fired = fire(&mut c, id, ops, None);
            PREPAID.with(|p| p.set(300));
            assert_eq!(fired, "ok", "{tgas} TGas");
            settle_scheduled(&mut c, used(500), false);
            let row = format!("{tgas} TGas prepaid, extra_ops {extra_ops}, min_out {min}");
            assert_eq!(c.get_order(U64(id)).is_none(), dust, "{row}");
            if dust {
                assert_eq!(events("order_filled")[0]["dust"], floor.to_string(), "{row}");
            } else {
                assert_eq!(c.get_order(U64(id)).unwrap().min_out, U128(min / 2), "{row}");
            }
        }
    }
}

/// C70-83 (lead review of 4d1b41f15 + UNR-D-09): U1 unwrap budget and NearDeposit never move the
/// canonical buy floor (175 TGas x 2e8).
#[test]
fn c70_83_u1_budget_never_moves_the_floor() {
    let amt = NEAR / 2;
    let min_tgas = GAS_NEAR_DEPOSIT
        + GAS_STORAGE_DEPOSIT
        + 150
        + GAS_CALLBACK
        + 4 * GAS_PER_ACTION
        + crate::policy::GAS_OVERHEAD / TGAS;
    let floor = floor_at(fires::canonical_fire_gas(false, true) / TGAS);
    for (left, dust) in [(floor, false), (floor - 1, true)] {
        for tgas in [min_tgas, 1000] {
            PREPAID.with(|p| p.set(tgas));
            let mut c = account();
            owner(T0);
            device(T0 + 1);
            let id = c
                .place_order(a(WRAP), a(MEME), U128(amt), U128(5), "{}".into(), U64(T0 + DAY), vec![a(RHEA)])
                .0;
            let ops = vec![
                Op::NearDeposit { amount: U128(amt) },
                Op::FtTransferCall {
                    token: a(WRAP),
                    receiver_id: a(RHEA),
                    amount: U128(amt),
                    msg: rhea_one(WRAP, MEME, 5),
                    gas: U64(150 * TGAS),
                },
            ];
            relayer(T0 + 2);
            let fired = fire(&mut c, id, ops, None);
            PREPAID.with(|p| p.set(300));
            let row = format!("{tgas} TGas prepaid, left {left}");
            assert_eq!(fired, "ok", "{row}");
            settle_scheduled(&mut c, used(amt - left), false);
            assert_eq!(c.get_order(U64(id)).is_none(), dust, "{row}");
            if dust {
                assert_eq!(events("order_filled")[0]["dust"], floor.to_string(), "{row}");
            } else {
                assert_eq!(c.get_order(U64(id)).unwrap().amount_in, U128(left), "{row}");
            }
        }
    }
}

/// C70-83 with C70-57, the reduce restated now that the relayer fires these orders: an order with wNEAR on neither side
/// (here MEME -> USDC) has no NEAR measure of its remainder that a fire can't choose (its amounts are in its own tokens,
/// `trigger_meta` prices nothing, a mid hop's minimum is the firing key's, a Chain's Q is never wNEAR), so it keeps WP1's
/// reduce and `fire_gas` rides in the settle unread. A wrong completion deletes a stop (C70-27); a wrong keep costs
/// fires that end: each reduce strictly lowers `amount_in`, a 1-unit remainder can't partly fill (it reopens at 0 used
/// and fills at 1), and a plain key's fire keeps its gas on the day's tally through a reduce. Red on bd70765ce: the
/// relayer fire is E_RELAYER_SELL_ONLY.
#[test]
fn c70_83_token_to_token_keeps_the_reduce() {
    let mut c = account();
    let id = place_t2t(&mut c, vec![RHEA], T0 + 1);
    relayer(T0 + 2);
    let tally = c.get_day().gas_spent_yocto.0;
    assert_eq!(fire(&mut c, id, vec![t2t_op(RHEA, rhea_one(MEME, USDC, 5))], None), "ok");
    let charged = c.get_day().gas_spent_yocto.0 - tally;
    assert_eq!(charged, u128::from(300 * TGAS) * GAS_PRICE_BOUND);
    settle_scheduled(&mut c, used(999), false);
    let o = c.get_order(U64(id)).unwrap();
    assert_eq!((o.amount_in.0, o.min_out.0, o.pending), (1, 1, false));
    assert!(events("order_filled").is_empty());
    assert_eq!(events("order_reduced").len(), 1);
    assert_eq!(fires::revision(id), 1, "new terms, a new revision");
    assert_eq!(c.get_fire_state(U64(id)).fires, 0, "a reduce gives the day's count back");
    assert_eq!(
        c.get_day().gas_spent_yocto.0 - tally,
        charged,
        "a plain key's fire keeps its gas on the day's tally: the bound on fires that only reduce"
    );
    // the 1-unit remainder: refused at 0 used it reopens, unchanged; it never reduces again; at 1 used it fills
    let rest = |c: &mut TradingAccount, now: u64| {
        relayer(now);
        let op = Op::FtTransferCall {
            token: a(MEME),
            receiver_id: a(RHEA),
            amount: U128(1),
            msg: rhea_one(MEME, USDC, 1),
            gas: U64(150 * TGAS),
        };
        assert_eq!(fire(c, id, vec![op], None), "ok");
    };
    rest(&mut c, T0 + 3);
    settle_scheduled(&mut c, used(0), false);
    assert_eq!(events("order_reopened").len(), 1);
    let o = c.get_order(U64(id)).unwrap();
    assert_eq!((o.amount_in.0, o.pending), (1, false));
    rest(&mut c, T0 + 4);
    settle_scheduled(&mut c, used(1), false);
    assert!(c.get_order(U64(id)).is_none());
    assert_eq!(events("order_filled").len(), 1);
    assert!(events("order_filled")[0].get("dust").is_none(), "a fill, never the dust rule");
}

// ======================= C70-57: the relayer fires token -> token =======================

const USDC: &str = "usdc.near";

/// A token -> token order: 1000 MEME for at least 5 USDC on `dexes`.
fn place_t2t(c: &mut TradingAccount, dexes: Vec<&str>, now: u64) -> u64 {
    device(now);
    c.place_order(
        a(MEME),
        a(USDC),
        U128(1000),
        U128(5),
        "{}".into(),
        U64(T0 + 30 * DAY),
        dexes.into_iter().map(a).collect(),
    )
    .0
}

/// C70-57 follow-up (weekly-t2t): what the last relayer token -> token fire charged an owner-set week of `allowance`,
/// as a buy is charged (lib.rs `run`): its NEAR out (the `execute` event's `spend`: its output deposits) + its gas
/// (`gas_spend`, a plain key's charge), at least the floor (allowance / MAX_RELAYER_FIRES_PER_WEEK).
fn t2t_week_charge(allowance: u128) -> u128 {
    let e = events("execute")[0].clone();
    let n = |k: &str| e[k].as_str().unwrap().parse::<u128>().unwrap();
    (n("spend") + n("gas_spend")).max(allowance / crate::MAX_RELAYER_FIRES_PER_WEEK)
}

/// Its fire's one swap: 1000 MEME into `venue` with `msg`.
fn t2t_op(venue: &str, msg: String) -> Op {
    Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(venue),
        amount: U128(1000),
        msg,
        gas: U64(150 * TGAS),
    }
}

/// A Plach msg: 1000 MEME through `hops` (asset in, asset out; the first ExactIn, the rest the last output), the
/// last output withdrawn to self (at least `min`).
fn plach_msg(hops: &[(&str, &str)], min: u128) -> String {
    let swaps = hops.iter().enumerate().map(|(i, (ain, aout))| {
        let amount = if i == 0 { json!({"Amount": {"ExactIn": "1000"}}) } else { json!("OutputOfLastIn") };
        let constraint = if i + 1 == hops.len() { json!(min.to_string()) } else { Value::Null };
        json!({"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AQAAAA==", "asset_in": ain,
            "asset_out": aout, "amount": amount, "constraint": constraint}})
    });
    let out = hops.last().unwrap().1;
    let withdraw = json!({"Withdraw": {"asset_id": out, "amount": {"Full": {"at_least": min.to_string()}},
        "to": null, "rescue_address": null}});
    json!({"operations": swaps.chain([withdraw]).collect::<Vec<Value>>(), "referrer": "fees.near"})
        .to_string()
}

/// C70-57 (NL-11; docs/releases/routing-end-state.md §4.4 "24/7 token -> token by the relayer"): the relayer fires a
/// stored token -> token order exactly as stored on every venue a plain fire reaches: Rhea classic one hop and two
/// hops through wNEAR in one op, DCL two pools through wNEAR, Plach one and two swaps (through wNEAR), and a Shards
/// coin paid in a token (`ShardsBuy{pay}`, A-04 P2). No NEAR is traded (the output's deposit is free here: registered)
/// and no fee (no NEAR leg); the owner-set week is charged as a buy's (gas, at least the floor: weekly-t2t). The Rhea
/// fire fills and removes the order.
/// Red on bd70765ce: every relayer fire is E_RELAYER_SELL_ONLY.
#[test]
fn c70_57_relayer_fires_token_to_token_on_every_venue() {
    use super::v170_frozen::{Q, SHARDS_F, SHARDS_T};
    let mut c = account_with(vec![Dex { id: a(SHARDS_F), kind: DexKind::ShardsToken }]);
    owner(T0);
    c.owner_set_relayer_allowance(U128(10 * NEAR));
    let (m, w, u) = ("nep141:meme.near", "nep141:wrap.near", "nep141:usdc.near");
    let two_hops = json!({"actions": [
        {"pool_id": 7, "token_in": MEME, "token_out": WRAP, "min_amount_out": "1"},
        {"pool_id": 8, "token_in": WRAP, "token_out": USDC, "min_amount_out": "5"}]})
    .to_string();
    let dcl2 = json!({"Swap": {"pool_ids": ["meme.near|wrap.near|2000", "wrap.near|usdc.near|2000"],
        "output_token": USDC, "min_output_amount": "5"}})
    .to_string();
    let cases: Vec<(&str, &str, Op)> = vec![
        ("Rhea one hop", RHEA, t2t_op(RHEA, rhea_one(MEME, USDC, 5))),
        ("Rhea two hops via wNEAR", RHEA, t2t_op(RHEA, two_hops)),
        ("DCL two pools via wNEAR", DCL, t2t_op(DCL, dcl2)),
        ("Plach one swap", PLACH, t2t_op(PLACH, plach_msg(&[(m, u)], 5))),
        ("Plach two swaps via wNEAR", PLACH, t2t_op(PLACH, plach_msg(&[(m, w), (w, u)], 5))),
    ];
    let mut week = 0;
    for (i, (what, venue, op)) in cases.into_iter().enumerate() {
        let t = T0 + 10 * (i as u64 + 1);
        let id = place_t2t(&mut c, vec![venue], t);
        relayer(t + 1);
        assert_eq!(fire(&mut c, id, vec![op], None), "ok", "{what}");
        assert!(c.get_order(U64(id)).unwrap().pending, "{what}");
        let e = events("execute")[0].clone();
        assert_eq!(
            (e["spend"].as_str(), e["fee"].as_str()),
            (Some("0"), Some("0")),
            "{what}: no NEAR, no fee"
        );
        week += t2t_week_charge(10 * NEAR);
        assert_eq!(c.get_relayer_week().spent_yocto.0, week, "{what}: the week charged as a buy");
        if i == 0 {
            settle_scheduled(&mut c, used(1000), false);
            assert!(c.get_order(U64(id)).is_none(), "{what}: filled");
            assert_eq!(events("order_filled").len(), 1, "{what}");
        }
    }
    // a Shards coin paid in Q: token -> token through the curve
    device(T0 + 100);
    let id =
        c.place_order(a(Q), a(SHARDS_T), U128(500), U128(9), "{}".into(), U64(T0 + DAY), vec![a(SHARDS_T)]).0;
    let shards = |amount: u128, min_out: u128, pay: &str| Op::ShardsBuy {
        token: a(SHARDS_T),
        amount: U128(amount),
        min_out: U128(min_out),
        gas: U64(80 * TGAS),
        pay: Some(a(pay)),
    };
    relayer(T0 + 101);
    for (what, op, want) in [
        ("another paying token", shards(500, 9, MEME), "E_ORDER_MISMATCH"),
        ("another amount", shards(499, 9, Q), "E_ORDER_MISMATCH"),
        ("min_out under the order's", shards(500, 8, Q), "E_ORDER_MIN_OUT"),
    ] {
        assert_eq!(fire(&mut c, id, vec![op], None), want, "ShardsBuy: {what}");
    }
    assert_eq!(fire(&mut c, id, vec![shards(500, 9, Q)], None), "ok", "ShardsBuy pay Q");
    let e = events("execute")[0].clone();
    assert_eq!((e["spend"].as_str(), e["fee"].as_str()), (Some("0"), Some("0")));
    week += t2t_week_charge(10 * NEAR);
    assert_eq!(c.get_relayer_week().spent_yocto.0, week);
}

/// C70-57: an order on a curve with a quote token is token -> token too (wNEAR on neither side), each way: the three
/// Aidols pads whose only quote is a token (PATATA, JAMBO, NEARDOG), the token-held curves with a quote path (Umbra,
/// Chipfi) and Nira's Q-quoted launch. The relayer fires each exactly as stored, no fee, the owner-set week charged as a
/// buy's (weekly-t2t); a quote
/// other than the order's is refused. Red on bd70765ce: E_RELAYER_SELL_ONLY.
#[test]
fn c70_57_relayer_fires_a_quote_token_curve_order() {
    use super::v170_frozen::{NIRA, Q};
    use crate::venues::{AidolsPad, CurveTrade, FactoryPad, TokenPad, JAMBO, NEARDOG, PATATA};
    const PAT: &str = "patata-monster.near";
    const GAY: &str = "gaypad.j1-racing.near";
    const WHOLE: &str = "v1.whole-market.near";
    const UMBRA: &str = "umbrafun.near";
    const CHIP: &str = "chipfi.near";
    let mut c = account_with(vec![
        Dex { id: a(PAT), kind: DexKind::AidolsCurve(AidolsPad::Patata) },
        Dex { id: a(GAY), kind: DexKind::AidolsCurve(AidolsPad::Jambo) },
        Dex { id: a(WHOLE), kind: DexKind::AidolsCurve(AidolsPad::Neardog) },
        Dex { id: a(UMBRA), kind: DexKind::TokenCurve(TokenPad::Umbra) },
        Dex { id: a(CHIP), kind: DexKind::TokenCurve(TokenPad::Chipfi) },
        Dex { id: a(NIRA), kind: DexKind::FactoryCurve(FactoryPad::Nira) },
    ]);
    owner(T0);
    c.owner_set_relayer_allowance(U128(10 * NEAR));
    let (pat_t, gay_t, whole_t) = (format!("tok.{PAT}"), format!("tok.{GAY}"), format!("tok.{WHOLE}"));
    let (umbra_t, chip_t) = (format!("tok.{UMBRA}"), format!("tok.{CHIP}"));
    let pos = format!("launch1.{NIRA}");
    // (what, the venue, market, quote, the token that isn't the quote)
    let rows: [(&str, &str, Option<&str>, &str, &str); 6] = [
        ("Aidols PATATA", PAT, Some(&pat_t), PATATA, &pat_t),
        ("Aidols JAMBO", GAY, Some(&gay_t), JAMBO, &gay_t),
        ("Aidols NEARDOG", WHOLE, Some(&whole_t), NEARDOG, &whole_t),
        ("Umbra Q", &umbra_t, None, Q, &umbra_t),
        ("Chipfi Q", &chip_t, None, Q, &chip_t),
        ("Nira Q", NIRA, Some("launch1"), Q, &pos),
    ];
    let mut t = T0;
    let mut week = 0;
    for (what, venue, market, quote, token) in rows {
        for buy in [true, false] {
            let (token_in, token_out) = if buy { (quote, token) } else { (token, quote) };
            t += 10;
            device(t);
            let id = c
                .place_order(
                    a(token_in),
                    a(token_out),
                    U128(1000),
                    U128(5),
                    "{}".into(),
                    U64(T0 + 30 * DAY),
                    vec![a(venue)],
                )
                .0;
            let trade = |q: &str| CurveTrade {
                venue: a(venue),
                market: market.map(str::to_string),
                quote: Some(a(q)),
                amount: U128(1000),
                min_out: U128(5),
                max_out: None,
                gas: U64(80 * TGAS),
                setup: false,
            };
            let op = |q: &str| if buy { Op::CurveBuy(trade(q)) } else { Op::CurveSell(trade(q)) };
            relayer(t + 1);
            assert_ne!(fire(&mut c, id, vec![op(MEME)], None), "ok", "{what} buy={buy}: another quote");
            assert_eq!(fire(&mut c, id, vec![op(quote)], None), "ok", "{what} buy={buy}");
            assert!(c.get_order(U64(id)).unwrap().pending, "{what} buy={buy}");
            let e = events("execute")[0].clone();
            assert_eq!(e["fee"].as_str(), Some("0"), "{what} buy={buy}: no fee");
            week += t2t_week_charge(10 * NEAR);
            assert_eq!(
                c.get_relayer_week().spent_yocto.0,
                week,
                "{what} buy={buy}: the week charged as a buy"
            );
        }
    }
}

/// C70-57: every check a relayer sell has holds for a token -> token fire, each a refusal against an otherwise valid
/// fire that leaves the order as it was (not Pending): the revision (E_ORDER_CHANGED), expiry (E_EXPIRED), the ops'
/// shape (a NearDeposit or no swap: E_ORDER_OPS; two swaps: E_BAD_OP), the swap against the stored order (amount, output, a DEX outside
/// the order's: E_ORDER_MISMATCH), min_out (E_ORDER_MIN_OUT), output to self (E_RECIPIENT: Rhea's
/// `swap_out_recipient`, Plach's Withdraw `to`), the allowlist (E_BAD_DEX), no raw transfer into a curve
/// (E_RAW_TRANSFER), the venue's gas cap (E_GAS), its output registered (E_OUTPUT_STORAGE, before any promise),
/// registrations only on the order's own tokens (E_STORAGE_TARGET), the platform's RELAYER_BUYS switch (a non-NEAR
/// output), the co-signature while the platform's switch is on (E_COSIG_MISSING), a Chain's op on a plain order
/// (E_ORDER_OPS), a token a route holds (E_Q_BUSY), the levers (E_RELAYER_BUDGET, E_ORDER_UNPROVEN), the day cap
/// (E_CAP_DAILY), RESERVE (E_RESERVE) and a retired key (E_AUTOMATION_RETIRED). The platform's venue and key rows:
/// tests/v170_dispatch.rs `c70_57_token_to_token_under_the_platform_rows`. Then the valid fire goes, and a
/// second one while it is in flight is E_ORDER_PENDING (dedupe). Red on bd70765ce: the valid fire is
/// E_RELAYER_SELL_ONLY.
#[test]
fn c70_57_token_to_token_keeps_every_relayer_check() {
    let mut c = account();
    let id = place_t2t(&mut c, vec![RHEA], T0 + 1);
    let ok_op = || t2t_op(RHEA, rhea_one(MEME, USDC, 5));
    let swap = |amount: u128, venue: &str, msg: String, tgas: u64| Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(venue),
        amount: U128(amount),
        msg,
        gas: U64(tgas * TGAS),
    };
    let untouched = |c: &TradingAccount, what: &str| {
        assert!(!c.get_order(U64(id)).unwrap().pending, "{what}: the order is untouched");
    };
    let at = T0 + 2;
    // the revision the fire was decided on
    relayer(at);
    let ops = crate::tests::out_regs(&c, Some(id), vec![ok_op()]);
    assert_eq!(atomic(|| c.execute_order(U64(id), ops, None, Some(U64(1)))), "E_ORDER_CHANGED");
    untouched(&c, "revision");
    // expiry
    relayer(T0 + 30 * DAY + 1);
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), "E_EXPIRED");
    untouched(&c, "expiry");
    let recipient =
        json!({"actions": [{"pool_id": 7, "token_in": MEME, "token_out": USDC, "min_amount_out": "5"}],
        "swap_out_recipient": "evil.near"})
        .to_string();
    let dcl_one =
        json!({"Swap": {"pool_ids": ["meme.near|usdc.near|2000"], "output_token": USDC, "min_output_amount": "5"}})
            .to_string();
    let rows: Vec<(&str, Vec<Op>, &str)> = vec![
        (
            "a NearDeposit (token_in is not wNEAR)",
            vec![Op::NearDeposit { amount: U128(1) }, ok_op()],
            "E_ORDER_OPS",
        ),
        ("two swaps", vec![ok_op(), ok_op()], "E_BAD_OP"),
        ("a registration with no swap (USDC is no target without one)", vec![sd(USDC)], "E_STORAGE_TARGET"),
        ("another amount", vec![swap(999, RHEA, rhea_one(MEME, USDC, 5), 150)], "E_ORDER_MISMATCH"),
        ("another output", vec![swap(1000, RHEA, rhea_one(MEME, WRAP, 5), 150)], "E_ORDER_MISMATCH"),
        ("a DEX outside the order's", vec![swap(1000, DCL, dcl_one, 150)], "E_ORDER_MISMATCH"),
        (
            "min_out under the order's",
            vec![swap(1000, RHEA, rhea_one(MEME, USDC, 4), 150)],
            "E_ORDER_MIN_OUT",
        ),
        ("Rhea's output to another account", vec![swap(1000, RHEA, recipient, 150)], "E_RECIPIENT"),
        (
            "a DEX off the allowlist",
            vec![swap(1000, "evil-dex.near", rhea_one(MEME, USDC, 5), 150)],
            "E_BAD_DEX",
        ),
        (
            "a raw transfer into a curve",
            vec![swap(1000, AIDOLS, rhea_one(MEME, USDC, 5), 150)],
            crate::msg::E_RAW_TRANSFER,
        ),
        ("over the venue's gas cap", vec![swap(1000, RHEA, rhea_one(MEME, USDC, 5), 201)], "E_GAS"),
        ("a registration on junk", vec![sd("junk.near"), ok_op()], "E_STORAGE_TARGET"),
        ("a registration on token_in", vec![sd(MEME), ok_op()], "E_STORAGE_TARGET"),
        (
            "a Plach registration on junk",
            vec![
                Op::PlachRegisterAssets { dex: a(PLACH), asset_ids: vec!["nep141:junk.near".into()] },
                ok_op(),
            ],
            "E_STORAGE_TARGET",
        ),
    ];
    for (what, ops, want) in rows {
        relayer(at);
        assert_eq!(fire(&mut c, id, ops, None), want, "{what}");
        untouched(&c, what);
    }
    // Plach's Withdraw to another account (an order on Plach)
    let pid = place_t2t(&mut c, vec![PLACH], at);
    let to_evil = plach_msg(&[("nep141:meme.near", "nep141:usdc.near")], 5)
        .replace("\"to\":null", "\"to\":\"evil.near\"");
    relayer(at);
    assert_eq!(fire(&mut c, pid, vec![t2t_op(PLACH, to_evil)], None), "E_RECIPIENT", "Plach's Withdraw to");
    // no swap at all (no deposit added: a lone `near` registration)
    relayer(at);
    let near_only = Op::PlachRegisterAssets { dex: a(PLACH), asset_ids: vec!["near".into()] };
    assert_eq!(fire_sent(&mut c, id, vec![near_only]).0, "E_ORDER_OPS", "no swap");
    untouched(&c, "no swap");
    // the output unregistered (no deposit added)
    relayer(at);
    let (r, sent) = fire_sent(&mut c, id, vec![ok_op()]);
    assert_eq!((r.as_str(), sent), ("E_OUTPUT_STORAGE", 0), "refused before any promise");
    untouched(&c, "output storage");
    // the platform's RELAYER_BUYS switch (a relayer fire with a non-NEAR output)
    let off = |bits: u32| {
        with_records(|r| {
            r.px.get_or_insert_with(|| crate::platform::records::Px::empty(0)).features_off = bits
        })
    };
    off(1 << F_RELAYER_BUYS);
    relayer(at);
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), "E_FEATURE_OFF:RELAYER_BUYS");
    untouched(&c, "RELAYER_BUYS off");
    off(0);
    // the co-signature, while the platform's switch is on
    cosign_switch(true);
    relayer(at);
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), fires::E_COSIG_MISSING);
    untouched(&c, "co-signature");
    cosign_switch(false);
    // a Chain's op on a plain order
    let ch = Op::Chain(Box::new(crate::chain::Chain {
        leg1: crate::chain::ChainLeg::FtTransferCall {
            token: a(MEME),
            receiver_id: a(RHEA),
            amount: U128(1000),
            msg: rhea_one(MEME, "q.near", 50),
            gas: U64(100 * TGAS),
        },
        leg2: crate::chain::ChainLeg::FtTransferCall {
            token: a("q.near"),
            receiver_id: a(DCL),
            amount: U128(0),
            msg: json!({"Swap": {"pool_ids": ["q.near|usdc.near|400"], "output_token": USDC, "min_output_amount": "5"}})
                .to_string(),
            gas: U64(100 * TGAS),
        },
        q: a("q.near"),
        min_mid: U128(50),
        max_mid: U128(60),
        min_final: U128(5),
    }));
    relayer(at);
    assert_eq!(fire(&mut c, id, vec![ch], None), "E_ORDER_OPS", "a Chain on a plain order");
    untouched(&c, "a Chain");
    // a token a route holds in flight (input, output)
    for t in [MEME, USDC] {
        relayer(at);
        crate::chain::lock(t, "route-x");
        assert_eq!(fire(&mut c, id, vec![ok_op()], None), crate::chain::E_Q_BUSY, "{t} busy");
        untouched(&c, "busy");
        crate::chain::unlock(t, "route-x");
    }
    // the emergency levers, at 0
    let lever = |i: usize, v: u128| with_records(|r| r.px.as_mut().unwrap().limits[i] = v);
    let saved = crate::platform::load().px.unwrap().limits;
    relayer(at);
    lever(L_ORDER_FIRES_PER_DAY, 0);
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), fires::E_RELAYER_BUDGET);
    untouched(&c, "order_fires_per_day");
    lever(L_ORDER_FIRES_PER_DAY, saved[L_ORDER_FIRES_PER_DAY]);
    lever(L_MAX_UNPROVEN_REOPENS, 0);
    relayer(at);
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), fires::E_ORDER_UNPROVEN);
    untouched(&c, "max_unproven_reopens");
    lever(L_MAX_UNPROVEN_REOPENS, saved[L_MAX_UNPROVEN_REOPENS]);
    // the owner's day cap (the gas this fire would charge)
    let cap = c.caps.daily_cap_yocto;
    c.caps.daily_cap_yocto = U128(1);
    relayer(at);
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), "E_CAP_DAILY");
    untouched(&c, "day cap");
    c.caps.daily_cap_yocto = cap;
    // RESERVE (the account's liquid NEAR can't pay the swap's yocto and keep it)
    relayer(at);
    CUR.with(|x| {
        let mut ctx = x.borrow().clone().unwrap();
        ctx.account_balance =
            NearToken::from_yoctonear(u128::from(ctx.storage_usage) * 10u128.pow(19) + RESERVE);
        *x.borrow_mut() = Some(ctx.clone());
        testing_env!(ctx);
    });
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), "E_RESERVE");
    untouched(&c, "RESERVE");
    // a retired key
    let mut rl = crate::platform::roles::load_rl();
    rl.set_flags(&auto_pk(), |f| f | crate::platform::roles::F_RETIRED);
    crate::platform::roles::save(&rl);
    relayer(at);
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), "E_AUTOMATION_RETIRED");
    untouched(&c, "a retired key");
    rl.set_flags(&auto_pk(), |f| f & !crate::platform::roles::F_RETIRED);
    crate::platform::roles::save(&rl);
    // the valid fire, then dedupe while it is in flight
    relayer(at);
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), "ok");
    assert!(c.get_order(U64(id)).unwrap().pending);
    relayer(at + 1);
    assert_eq!(fire(&mut c, id, vec![ok_op()], None), "E_ORDER_PENDING");
}

/// C70-57, the one NEAR a token -> token fire can move: its required deposit on `token_out` (C70-85, at most
/// MAX_STORAGE_DEPOSIT). It counts on the day's spend (the owner's day cap bounds it) and stays counted through a
/// reopen. weekly-t2t: an owner-set weekly allowance bounds it too, as a buy's spend: the week takes deposit + gas, at
/// least the floor (here the floor, 10 N / 20, over the 0.0125 N + 0.06 N), and a provable reopen gives back what a
/// buy's would beyond its kept part (the deposit, the gas, the floor): nothing. Red on 7dbc221aa: the week stays 0.
#[test]
fn c70_57_required_deposit_counts_on_the_day_and_the_week() {
    let mut c = account();
    owner(T0);
    c.owner_set_relayer_allowance(U128(10 * NEAR));
    let id = place_t2t(&mut c, vec![RHEA], T0 + 1);
    relayer(T0 + 2);
    let before = c.get_day().spent_yocto.0;
    let deposit = || Op::StorageDeposit { token: a(USDC), amount: U128(MAX_STORAGE_DEPOSIT) };
    let op = || t2t_op(RHEA, rhea_one(MEME, USDC, 5));
    assert_eq!(fire(&mut c, id, vec![deposit(), op()], None), "ok");
    assert_eq!(c.get_day().spent_yocto.0 - before, MAX_STORAGE_DEPOSIT);
    let gas = u128::from(300 * TGAS) * GAS_PRICE_BOUND;
    let floor = 10 * NEAR / crate::MAX_RELAYER_FIRES_PER_WEEK;
    assert!(MAX_STORAGE_DEPOSIT + gas < floor);
    assert_eq!(c.get_relayer_week().spent_yocto.0, floor, "the week: deposit + gas, at least the floor");
    assert_eq!(super::v170_frozen::scheduled().1["relayer_counted"], "0", "a reopen gives back nothing");
    settle_scheduled(&mut c, used(0), false);
    assert_eq!(c.get_day().spent_yocto.0 - before, MAX_STORAGE_DEPOSIT, "a reopen keeps it counted");
    assert_eq!(c.get_relayer_week().spent_yocto.0, floor, "a reopen keeps the week's charge");
    // a second deposit over the day cap (the gas of this fire would fit): refused, the order untouched
    c.caps.daily_cap_yocto = U128(before + 2 * MAX_STORAGE_DEPOSIT - 1 + gas);
    relayer(T0 + 3);
    assert_eq!(fire(&mut c, id, vec![deposit(), op()], None), "E_CAP_DAILY");
    assert!(!c.get_order(U64(id)).unwrap().pending);
}

/// C70-57, the co-signature: a token -> token fire (two Rhea hops through wNEAR in one op) binds as a sell does. With the
/// switch on: another minimum or another path is `E_COSIG_MISMATCH`, the valid one fires; its partial fill's reduce is a
/// new revision, so a signature over the rest's terms at the old revision can't fire (`E_COSIG`), one at the new does.
/// Red on bd70765ce: the valid fire is E_RELAYER_SELL_ONLY.
#[test]
fn c70_57_token_to_token_binds_its_cosignature() {
    let mut c = account();
    let id = place_t2t(&mut c, vec![RHEA], T0 + 1);
    let sks = cosign_keys(&[1], 1, 20);
    let two_hops = |amount: u128, min: u128| Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(RHEA),
        amount: U128(amount),
        msg: json!({"actions": [
            {"pool_id": 7, "token_in": MEME, "token_out": WRAP, "min_amount_out": "1"},
            {"pool_id": 8, "token_in": WRAP, "token_out": USDC, "min_amount_out": min.to_string()}]})
        .to_string(),
        gas: U64(150 * TGAS),
    };
    let f = |nonce: u64, min: u128, path: Vec<Strand>| CoSigFields {
        nonce,
        min_out_final: U128(min),
        path,
        chain_mid: None,
        step: None,
        width_bps: None,
        route: None,
    };
    let path = |amount: u128| {
        fires::canonical(
            [path1(amount, &[(RHEA, "7"), (RHEA, "8")]), path1(0, &[("storage_deposit", USDC)])].concat(),
        )
    };
    let s = |f: CoSigFields| Some(sign(&[(0, &sks[0])], id, H - 1, f));
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, id, vec![two_hops(1000, 5)], None), fires::E_COSIG_MISSING);
    assert_eq!(fire(&mut c, id, vec![two_hops(1000, 5)], s(f(0, 6, path(1000)))), fires::E_COSIG_MISMATCH);
    assert_eq!(
        fire(&mut c, id, vec![two_hops(1000, 5)], s(f(0, 5, path1(1000, &[(RHEA, "7")])))),
        fires::E_COSIG_MISMATCH
    );
    let signed_at_0 = s(f(1, 2, path(400)));
    assert_eq!(fire(&mut c, id, vec![two_hops(1000, 5)], s(f(0, 5, path(1000)))), "ok");
    settle_scheduled(&mut c, used(600), false);
    relayer(T0 + 3);
    assert_eq!(fire(&mut c, id, vec![two_hops(400, 2)], signed_at_0), fires::E_COSIG, "the older revision");
    assert_eq!(fire(&mut c, id, vec![two_hops(400, 2)], s(f(1, 2, path(400)))), "ok");
}

/// C70-83, the no-loop property: fires that each fill half of what is left (sells to wNEAR and buys, plain and
/// Chain) never leave the order alive under its fire's cost, and the order completes within a bounded number of
/// fires; a Chain order's stored legs go with it. Boundary: floor - 1 completes, the floor stays (both kinds).
#[test]
fn c70_83_no_loop_and_boundary() {
    account();
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 6);
    let gas = Some(U64(300 * TGAS));
    let wrap = a(WRAP);
    let order = |buy: bool, amount: u128, min: u128| crate::Order {
        token_in: a(if buy { WRAP } else { MEME }),
        token_out: a(if buy { MEME } else { WRAP }),
        amount_in: U128(amount),
        min_out: U128(min),
        trigger_meta: String::new(),
        expires_at_ns: U64(T0 + DAY),
        dexes: vec![a(RHEA), a(DCL)],
        pending: true,
    };
    let via = || crate::chain::OrderVia {
        q: a("q.near"),
        leg1_dex: a(RHEA),
        leg2_dex: a(DCL),
        min_mid: U128(10 * NEAR),
        max_mid: U128(20 * NEAR),
    };
    let mut id = 70;
    for (buy, chain) in [(false, false), (true, false), (false, true), (true, true)] {
        let floor = floor_at(fires::canonical_fire_gas(chain, buy) / TGAS);
        id += 1;
        let mut o = order(buy, 10 * NEAR, 10 * NEAR);
        crate::save_order(id, &o);
        if chain {
            crate::chain::save_via(id, &via());
        }
        let mut fires = 0;
        loop {
            let half = o.amount_in.0 / 2;
            if !fires::reduce(id, &mut o, half, gas, &wrap) {
                break;
            }
            fires += 1;
            let near = if buy { o.amount_in.0 } else { o.min_out.0 };
            assert!(
                near >= floor,
                "buy {buy} chain {chain}: fire {fires} left {near} under the floor {floor}"
            );
            assert_eq!(crate::load_order(id).as_ref(), Some(&o));
            assert!(fires < 16, "buy {buy} chain {chain}: still firing");
        }
        assert!(crate::load_order(id).is_none(), "buy {buy} chain {chain}");
        assert!(crate::chain::load_via(id).is_none(), "buy {buy} chain {chain}: the legs go with it");
        // the boundary: used leaves exactly floor - 1 / the floor (a sell's min_out is its amount here)
        for (left, gone) in [(floor - 1, true), (floor, false)] {
            id += 1;
            let mut o = order(buy, 10 * NEAR, 10 * NEAR);
            crate::save_order(id, &o);
            if chain {
                crate::chain::save_via(id, &via());
            }
            assert_eq!(
                !fires::reduce(id, &mut o, 10 * NEAR - left, gas, &wrap),
                gone,
                "buy {buy} chain {chain} left {left}"
            );
            assert_eq!(crate::load_order(id).is_none(), gone, "buy {buy} chain {chain} left {left}");
        }
    }
    // no fire gas (a 1.6.0 receipt): WP1's reduce, down to one unit
    let mut o = order(false, 1000, 1000);
    crate::save_order(90, &o);
    assert!(fires::reduce(90, &mut o, 999, None, &wrap));
    assert_eq!((o.amount_in.0, o.min_out.0), (1, 1));
}

// ======================= W27: a tax-gated fire at the max gate, on the day cap =======================

/// A Nearly template a restriction added (`newpad.near`), so its gate runs at the view gas the row picks.
const W27_ADDED: &str = "x.newpad.near";
/// A compiled Nearly template's token: its gate runs at the compiled GAS_TAX_VIEW 5.
const W27_COMPILED: &str = "ribbit.nearlytrade.near";

/// `account()` built at the default 300 TGas prepaid: a row's device calls (each charges its prepaid to the day's gas
/// tally) cost every fresh account the same, whatever the last fire set `PREPAID` to.
fn w27_account() -> TradingAccount {
    PREPAID.with(|p| p.set(300));
    account()
}

/// A relayer buy of NEAR / 10 wNEAR into `token` (min_out 100) through Rhea, placed by the device; `view`: the view
/// gas of the added template `newpad.near` (None: no added template).
fn w27_order(c: &mut TradingAccount, token: &str, view: Option<u8>) -> u64 {
    device(T0 + 1);
    let id = c
        .place_order(a(WRAP), a(token), U128(NEAR / 10), U128(100), "{}".into(), U64(T0 + DAY), vec![a(RHEA)])
        .0;
    if let Some(g) = view {
        with_records(|r| {
            r.px.get_or_insert_with(|| crate::platform::records::Px::empty(0)).add_taxed(
                "newpad.near",
                tax_kind_code(crate::venues::tax::TaxKind::Nearly),
                g,
            );
        });
    }
    id
}

/// The buy's swap: a 150 TGas Rhea op whose msg min_out (200) clears the gate's floor (100) at a 0% tax.
fn w27_buy(token: &str) -> Op {
    Op::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(RHEA),
        amount: U128(NEAR / 10),
        msg: rhea_one(WRAP, token, 200),
        gas: U64(150 * TGAS),
    }
}

/// The run `execute_order` budgets for that fire (lib.rs `run`): the output's required StorageDeposit (C70-85,
/// `out_regs`) GAS_STORAGE_DEPOSIT + GAS_PER_ACTION, the swap 150 + GAS_PER_ACTION, the settle GAS_CALLBACK +
/// GAS_PER_ACTION: 197 TGas, the executor's `gasBudget` for it.
fn w27_run() -> u64 {
    (GAS_STORAGE_DEPOSIT + GAS_PER_ACTION) + (150 + GAS_PER_ACTION) + (GAS_CALLBACK + GAS_PER_ACTION)
}

/// What the executor attaches to a gated fire (services/executor executeOrderGas): the run + the gate + the entry's
/// executeMargin (GAS_OVERHEAD + 10). Before W27 the gate was the compiled GATE_EXTRA_TGAS 34; W27 (CTO ruling B)
/// sizes it at the max view gas: TAX_VIEW_GAS_MAX + GAS_TAX_GATE_CB + 2 x GAS_PER_ACTION = 49.
fn w27_attach(gate: u64) -> u64 {
    w27_run() + gate + crate::policy::GAS_OVERHEAD / TGAS + 10
}

fn w27_max_gate() -> u64 {
    u64::from(TAX_VIEW_GAS_MAX) + crate::venues::tax::GAS_TAX_GATE_CB + 2 * GAS_PER_ACTION
}

/// The view gas the fire scheduled on `token`'s `get_tax`, if it scheduled one.
fn w27_view_gas(token: &str) -> Option<u64> {
    get_created_receipts().into_iter().filter(|r| r.receiver_id.as_str() == token).find_map(|r| {
        r.actions.into_iter().find_map(|x| match x {
            near_sdk::mock::MockAction::FunctionCallWeight { method_name, prepaid_gas, .. }
                if method_name == b"get_tax" =>
            {
                Some(prepaid_gas.as_gas() / TGAS)
            }
            _ => None,
        })
    })
}

/// Delivers the gate the last fire scheduled (`on_tax_gate`), its view answering a Nearly `buy_bps` on Rhea.
fn w27_gate(c: &mut TradingAccount, buy_bps: u32) {
    let (m, v) = super::v170_frozen::scheduled();
    assert_eq!(m, "on_tax_gate");
    let view = json!({"tax": {"buy_bps": buy_bps, "sell_bps": 0, "pairs": [RHEA]}}).to_string().into_bytes();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .signer_account_pk(auto_pk())
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 5)
            .storage_usage(200_000)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(view)],
    );
    c.on_tax_gate(
        serde_json::from_value(v["settle"].clone()).unwrap(),
        serde_json::from_value(v["gate"].clone()).unwrap(),
        serde_json::from_value(v["call"].clone()).unwrap(),
    );
}

/// W27 (a): a relayer fire gated at the template's max view gas (TAX_VIEW_GAS_MAX 20, a template a restriction added:
/// venues/tax.rs gate_extra = 20 + GAS_TAX_GATE_CB + 2 x GAS_PER_ACTION = 49). At the executor's attach before W27
/// (the run + 34 + the margin) the contract refuses it E_GAS and charges nothing; at W27's (the run + 49 + the margin) it
/// fires, its view scheduled at 20, and the day cap is charged its whole prepaid gas x GAS_PRICE_BOUND (lib.rs:1835
/// charge_gas, :4039). The contract refunds no unburnt part of that charge: a fill keeps all of it (lib.rs has no such
/// write); only a fire that moved nothing gives the whole charge back (the gate refused it: on_tax_gate ->
/// finish_settle failed -> on the reopen lib.rs:2664-2666 takes `relayer_gas` off the tally).
#[test]
fn w27_gated_fire_at_the_max_gate_charges_its_whole_prepaid() {
    assert_eq!(w27_max_gate(), 49);
    assert_eq!(crate::venues::tax::GATE_EXTRA_TGAS, 34, "the compiled gate is the view at 5");
    for refused in [false, true] {
        let mut c = w27_account();
        let id = w27_order(&mut c, W27_ADDED, Some(TAX_VIEW_GAS_MAX));
        let before = c.get_day().gas_spent_yocto.0;
        // the executor's attach before W27: E_GAS, nothing charged, the order untouched
        PREPAID.with(|p| p.set(w27_attach(crate::venues::tax::GATE_EXTRA_TGAS)));
        relayer(T0 + 2);
        assert_eq!(fire(&mut c, id, vec![w27_buy(W27_ADDED)], None), "E_GAS", "refused {refused}");
        assert_eq!(c.get_day().gas_spent_yocto.0, before);
        assert!(!c.get_order(U64(id)).unwrap().pending);
        // W27's attach: fired, the view at 20, the whole prepaid charged
        let attach = w27_attach(w27_max_gate());
        PREPAID.with(|p| p.set(attach));
        relayer(T0 + 3);
        assert_eq!(fire(&mut c, id, vec![w27_buy(W27_ADDED)], None), "ok", "refused {refused}");
        assert_eq!(w27_view_gas(W27_ADDED), Some(u64::from(TAX_VIEW_GAS_MAX)));
        assert_eq!(c.get_day().gas_spent_yocto.0 - before, floor_at(attach), "prepaid x GAS_PRICE_BOUND");
        if refused {
            // a 90% tax: the gate refuses (`tax`), the order reopens, the whole charge leaves the tally
            w27_gate(&mut c, 9_000);
            assert_eq!(events("tax_gate_refused")[0]["reason"], "tax");
            assert!(!c.get_order(U64(id)).unwrap().pending);
            assert_eq!(c.get_day().gas_spent_yocto.0, before, "a fire that moved nothing: all of it back");
        } else {
            // 0%: the gate forwards the swap; its fill keeps the whole charge (no unburnt refund)
            w27_gate(&mut c, 0);
            settle_scheduled(&mut c, used(NEAR / 10), false);
            assert!(c.get_order(U64(id)).is_none(), "filled");
            assert_eq!(c.get_day().gas_spent_yocto.0 - before, floor_at(attach), "a fill keeps it all");
        }
    }
    PREPAID.with(|p| p.set(300));
}

/// W27 (b): what sizing the gate at the max costs a fire on a compiled template (view gas 5, where the compiled 34
/// fits): 15 TGas more prepaid, 15 x 1e12 x GAS_PRICE_BOUND = 0.003 N more on the day cap. A cap whose room is exactly
/// that fire's spend + its charge at W27's attach fires it; one yocto less refuses it with the existing reason,
/// E_CAP_DAILY (lib.rs:4041-4043 charge_gas, called at :1835), nothing moved, while the same fire at the pre-W27
/// attach (0.003 N less) still fits. No new reason.
#[test]
fn w27_cap_at_its_last_0_003_n_fires_or_refuses_e_cap_daily() {
    let over = floor_at(w27_max_gate() - crate::venues::tax::GATE_EXTRA_TGAS);
    assert_eq!(over, 3 * NEAR / 1_000, "the max gate's 15 TGas cost 0.003 N of the cap");
    let attach = w27_attach(w27_max_gate());
    // the fire's spend and its charge, as charge_gas compares them (read off a fire with room)
    let (spent, gas) = {
        let mut c = w27_account();
        let id = w27_order(&mut c, W27_COMPILED, None);
        let before = c.get_day().gas_spent_yocto.0;
        PREPAID.with(|p| p.set(attach));
        relayer(T0 + 2);
        assert_eq!(fire(&mut c, id, vec![w27_buy(W27_COMPILED)], None), "ok");
        assert_eq!(w27_view_gas(W27_COMPILED), Some(crate::venues::tax::GAS_TAX_VIEW));
        let d = c.get_day();
        assert_eq!(d.gas_spent_yocto.0 - before, floor_at(attach));
        (d.spent_yocto.0, d.gas_spent_yocto.0)
    };
    for (cap, tgas, want) in [
        (spent + gas, attach, "ok"),
        (spent + gas - 1, attach, "E_CAP_DAILY"),
        (spent + gas - 1, w27_attach(crate::venues::tax::GATE_EXTRA_TGAS), "ok"),
    ] {
        let mut c = w27_account();
        let id = w27_order(&mut c, W27_COMPILED, None);
        c.caps.daily_cap_yocto = U128(cap);
        PREPAID.with(|p| p.set(tgas));
        relayer(T0 + 2);
        assert_eq!(fire(&mut c, id, vec![w27_buy(W27_COMPILED)], None), want, "cap {cap}, {tgas} TGas");
        assert_eq!(c.get_order(U64(id)).unwrap().pending, want == "ok", "cap {cap}, {tgas} TGas");
    }
    PREPAID.with(|p| p.set(300));
}

/// C70-35 (W39, wnear-unwrap-u1-u3.md matrix S8): a relayer fire of a sell order on a wNEAR-paying venue runs the same
/// `run` as a device sell: its settle carries `unwrap_out` and its callback the unwrap's gas (RevShare: the measure's
/// too, with the wNEAR view beside the sell), all inside the fire's need. Red at c6a00963c: no `unwrap_out`.
#[test]
fn w39_relayer_wnear_sell_fires_carry_the_unwrap() {
    use crate::unwrap::{MEASURE_CB_TGAS, SELL_UNWRAP_TGAS};
    use crate::venues::{CurveTrade, TokenPad};
    use near_sdk::mock::MockAction;
    const RS: &str = "revshare-launch.near";
    const KEL: &str = "exchange.kelytradevs.near";
    let (rs_t, kel_t) = (format!("l0.{RS}"), format!("t0.{KEL}"));
    let mut c = account_with(vec![
        Dex { id: a(RS), kind: DexKind::TokenCurve(TokenPad::RevShare) },
        Dex { id: a(KEL), kind: DexKind::Kelytra },
    ]);
    let rows = [
        (
            "RevShare",
            rs_t.as_str(),
            None,
            rs_t.as_str(),
            95,
            "on_curve_settled",
            crate::GAS_CALLBACK + SELL_UNWRAP_TGAS + MEASURE_CB_TGAS,
        ),
        (
            "Kelytra",
            KEL,
            Some("0"),
            kel_t.as_str(),
            crate::tests::KEL_SELL_TGAS,
            "on_kelytra_deposited",
            crate::venues::kelytra::GAS_CB_DEPOSITED + SELL_UNWRAP_TGAS,
        ),
    ];
    let mut t = T0;
    for (what, venue, market, token, tgas, cb, want) in rows {
        t += 10;
        device(t);
        let id = c
            .place_order(
                a(token),
                a(WRAP),
                U128(1000),
                U128(5),
                "{}".into(),
                U64(T0 + 30 * DAY),
                vec![a(venue)],
            )
            .0;
        relayer(t + 1);
        let op = Op::CurveSell(CurveTrade {
            venue: a(venue),
            market: market.map(str::to_string),
            quote: None,
            amount: U128(1000),
            min_out: U128(5),
            max_out: None,
            gas: U64(tgas * TGAS),
            setup: false,
        });
        assert_eq!(fire(&mut c, id, vec![op], None), "ok", "{what}");
        let receipts = near_sdk::test_utils::get_created_receipts();
        let (args, g) = receipts
            .iter()
            .flat_map(|r| r.actions.iter())
            .find_map(|x| match x {
                MockAction::FunctionCallWeight { method_name, args, prepaid_gas, .. }
                    if method_name == cb.as_bytes() =>
                {
                    Some((serde_json::from_slice::<Value>(args).unwrap(), prepaid_gas.as_gas() / TGAS))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{what}: no {cb} in {receipts:?}"));
        assert_eq!(
            (args["settle"]["unwrap_out"].as_str(), args["settle"]["order_id"].as_str()),
            (Some("0"), Some(id.to_string().as_str())),
            "{what}"
        );
        assert_eq!(g, want, "{what}: the callback carries the unwrap");
        let views = receipts
            .iter()
            .filter(|r| r.receiver_id.as_str() == WRAP)
            .flat_map(|r| r.actions.iter())
            .filter(|x| {
                matches!(x, MockAction::FunctionCallWeight { method_name, .. } if method_name == b"ft_balance_of")
            })
            .count();
        assert_eq!(views, usize::from(what == "RevShare"), "{what}: the measure's view beside the sell");
    }
}

/// UNR-D-18 (b): Aidols `setup: true` never bypasses MS6, and past `side_deposits_per_target` it
/// fails closed with `E_OUTPUT_STORAGE` (never silently dropping the pre-call).
#[test]
fn unr_d_18_aidols_setup_true_still_enforces_ms6_fail_closed() {
    let mut c = account();
    let tok = "tok.aidols.near";
    device(T0 + 1);
    let id =
        c.place_order(a(WRAP), a(tok), U128(1000), U128(5), "{}".into(), U64(T0 + DAY), vec![a(AIDOLS)]).0;
    let buy = Op::CurveBuy(crate::venues::CurveTrade {
        venue: a(AIDOLS),
        market: Some(tok.into()),
        quote: None,
        amount: U128(1000),
        min_out: U128(5),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    });
    for i in 0..3u64 {
        relayer(T0 + 10 + i);
        let res = fire(&mut c, id, vec![buy.clone()], None);
        if i < 2 {
            assert_eq!(res, "ok", "fire {i}");
            settle(&mut c, id, 1000, PromiseResult::Failed, "token", json!({}));
        } else {
            assert_eq!(res, fires::E_OUTPUT_STORAGE, "setup: true must still fail closed past MS6");
            assert!(get_created_receipts().is_empty());
        }
    }
}

/// UNR-D-18 (c): Relayer DCL fires (plain `FtTransferCall` and `Op::Chain`) with `StorageDeposit`
/// below `MAX_STORAGE_DEPOSIT` gate on `out.storage_balance_of(me)`: `null` settles failed and reopens;
/// registered `{...}` dispatches the DCL swap / Chain.
#[test]
fn unr_d_18_dcl_relayer_order_storage_gate() {
    let mut c = account();
    let amt = NEAR / 10;
    device(T0 + 1);
    let id = c.place_order(a(WRAP), a(MEME), U128(amt), U128(5), "{}".into(), U64(T0 + DAY), vec![a(DCL)]).0;
    let dcl_msg = json!({"Swap": {"pool_ids": ["wrap.near|meme.near|2000"], "output_token": MEME, "min_output_amount": "5"}}).to_string();
    let buy_ops = vec![
        Op::StorageDeposit { token: a(MEME), amount: U128(0) },
        Op::NearDeposit { amount: U128(amt) },
        Op::FtTransferCall {
            token: a(WRAP),
            receiver_id: a(DCL),
            amount: U128(amt),
            msg: dcl_msg.clone(),
            gas: U64(100 * TGAS),
        },
    ];
    // 1. Null storage_balance_of => failed settle + reopen without touching DCL
    relayer(T0 + 2);
    c.execute_order(U64(id), buy_ops.clone(), None, crate::tests::rev(U64(id)));
    assert!(!get_created_receipts().iter().any(|r| r.receiver_id.as_str() == WRAP
        && r.actions.iter().any(|x| matches!(x, MockAction::FunctionCallWeight { method_name, .. } if method_name == b"ft_transfer_call"))));
    let dcl_cb_args = || {
        get_created_receipts()
            .into_iter()
            .flat_map(|r| r.actions)
            .find_map(|x| match x {
                MockAction::FunctionCallWeight { method_name, args, .. }
                    if method_name == b"on_dcl_storage_checked" =>
                {
                    Some(near_sdk::borsh::from_slice::<(u64, crate::DclGate)>(&args).unwrap())
                }
                _ => None,
            })
            .expect("on_dcl_storage_checked")
    };
    let (n_checks, gate) = dcl_cb_args();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 3)
            .storage_usage(200_000)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(b"null".to_vec())],
    );
    c.on_dcl_storage_checked(n_checks, gate);
    assert!(!c.get_order(U64(id)).unwrap().pending, "unregistered DCL must reopen order");
    assert_eq!(events("settled")[0]["used"], "0");
    let rcpts = get_created_receipts();
    assert!(!rcpts.iter().any(|r| r.receiver_id.as_str() == WRAP
        && r.actions.iter().any(|x| matches!(x, MockAction::FunctionCallWeight { method_name, .. } if method_name == b"ft_transfer_call"))));
    assert!(rcpts.iter().any(|r| r.receiver_id.as_str() == WRAP
        && r.actions.iter().any(|x| matches!(x, MockAction::FunctionCallWeight { method_name, args, .. }
            if method_name == b"near_withdraw" && std::str::from_utf8(args).unwrap().contains(&amt.to_string())))),
        "failed DCL gate after NearDeposit must unwrap wrapped NEAR");

    // 2. Registered storage_balance_of => schedules DCL ft_transfer_call + on_swap_settled
    relayer(T0 + 4);
    c.execute_order(U64(id), buy_ops, None, crate::tests::rev(U64(id)));
    let (n_checks, gate) = dcl_cb_args();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 5)
            .storage_usage(200_000)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(br#"{"total":"1250000000000000000000","available":"0"}"#.to_vec())],
    );
    c.on_dcl_storage_checked(n_checks, gate);
    assert!(get_created_receipts().iter().any(|r| r.receiver_id.as_str() == WRAP
        && r.actions.iter().any(|x| matches!(x, MockAction::FunctionCallWeight { method_name, .. } if method_name == b"ft_transfer_call"))));
    assert_eq!(super::v170_frozen::scheduled().0, "on_swap_settled");
}

/// UNR-D-18 (e): `bound_of_ops` and `cont_bound` bind every `Op::StorageDeposit` target and amount.
#[test]
fn unr_d_18_bound_binds_storage_deposit_target_and_amount() {
    let (m, w, al, r) =
        (me(), a(WRAP), vec![Dex { id: a(RHEA), kind: DexKind::RheaClassic }], a("fees.near"));
    let e = crate::chain::Env { me: &m, wrap: &w, allow: &al, referrer: &r, fee_bps: 100, now_ns: T0 };
    let swap = Op::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(RHEA),
        amount: U128(NEAR),
        msg: rhea_one(WRAP, MEME, 5),
        gas: U64(100 * TGAS),
    };
    let b_zero =
        fires::bound_of_ops(&e, &[Op::StorageDeposit { token: a(MEME), amount: U128(0) }, swap.clone()]);
    let b_max = fires::bound_of_ops(
        &e,
        &[Op::StorageDeposit { token: a(MEME), amount: U128(MAX_STORAGE_DEPOSIT) }, swap.clone()],
    );
    let b_other = fires::bound_of_ops(&e, &[Op::StorageDeposit { token: a(USDC), amount: U128(0) }, swap]);
    assert_ne!(b_zero, b_max, "amount must be bound");
    assert_ne!(b_zero, b_other, "target must be bound");

    let leg = crate::chain::ChainLeg::FtTransferCall {
        token: a(USDC),
        receiver_id: a(RHEA),
        amount: U128(1000),
        msg: rhea_one(USDC, MEME, 5),
        gas: U64(80 * TGAS),
    };
    assert_ne!(
        fires::cont_bound(&e, Some(&leg), 1000, None),
        fires::cont_bound(&e, Some(&leg), 1000, Some(&(a(MEME), 0)))
    );
    assert_ne!(
        fires::cont_bound(&e, Some(&leg), 1000, Some(&(a(MEME), 0))),
        fires::cont_bound(&e, Some(&leg), 1000, Some(&(a(MEME), MAX_STORAGE_DEPOSIT)))
    );
}

/// UNR-D-09: `fire_gas` and `fires::reduce` use the canonical shape budget, immune to dummy prep ops
/// and inflated swap gas.
#[test]
fn unr_d_09_canonical_floor_immune_to_dummy_ops_and_gas() {
    let mut c = account();
    let amt = NEAR / 2;
    device(T0 + 1);
    let id_bare =
        c.place_order(a(WRAP), a(MEME), U128(amt), U128(100), "{}".into(), U64(T0 + DAY), vec![a(RHEA)]).0;
    let id_padded =
        c.place_order(a(WRAP), a(MEME), U128(amt), U128(100), "{}".into(), U64(T0 + DAY), vec![a(RHEA)]).0;
    let swap = |g: u64| Op::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(RHEA),
        amount: U128(amt),
        msg: rhea_one(WRAP, MEME, 100),
        gas: U64(g * TGAS),
    };
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, id_bare, vec![swap(20)], None), "ok");
    let (_, fg_bare) = super::v170_frozen::scheduled();
    relayer(T0 + 3);
    assert_eq!(fire(&mut c, id_padded, vec![sd(WRAP), sd(MEME), swap(200)], None), "ok");
    let (_, fg_padded) = super::v170_frozen::scheduled();
    assert_eq!(fg_bare["fire_gas"], fg_padded["fire_gas"]);
    assert_eq!(fg_bare["fire_gas"], fires::canonical_fire_gas(false, true).to_string());
}

/// UNR-D-04 (part 3): `owner_set_oneclick_config` sweeps expired routes and refuses changing
/// `intents` while an `IntentsBuy`/`IntentsSell` route is live (`E_Q_BUSY`).
#[test]
fn unr_d_04_set_oneclick_config_sweeps_expired_and_blocks_live_intents_change() {
    use crate::chain::*;
    let mut c = account();
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 1);
    let live = Route {
        kind: RouteKind::IntentsBuy,
        q: a(USDC),
        origin: a(WRAP),
        deposit_address: "addr".into(),
        funded: U128(NEAR),
        quote_amount: U128(NEAR),
        q_min: U128(990),
        q_quoted: U128(1000),
        slippage_bps: 100,
        fee_escrow: U128(0),
        cont: None,
        cont_deadline_ns: U64(T0 + 600 * NS_PER_SEC),
        quote_deadline_ns: U64(T0 + 900 * NS_PER_SEC),
        credited: U128(0),
        spent: U128(0),
        state: RouteState::Funded,
        cont_id: U64(CONT_BASE),
        pending: false,
        pending_height: U64(0),
    };
    save_route("r-live", &live).unwrap();
    let pk = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".to_string();
    owner(T0 + 10);
    let err = panics(std::panic::AssertUnwindSafe(|| {
        c.owner_set_oneclick_config(vec![pk.clone()], 100, Some(a("evil-intents.near")), None);
    }));
    assert_eq!(err, E_Q_BUSY);
    // Past quote_deadline + grace, sweep expires it and lets intents change
    owner(T0 + 900 * NS_PER_SEC + ROUTE_EXPIRY_GRACE_NS + 10);
    c.owner_set_oneclick_config(vec![pk], 100, Some(a("other-intents.near")), None);
    assert_eq!(load_route("r-live").unwrap().state, RouteState::Expired);
}

/// UNR-D-07 (`Op::RotateAutomation`): daily cap checks `spent_yocto + day_gas` after adding the
/// rotated key's allowance.
#[test]
fn unr_d_07_rotate_automation_checks_daily_cap_after_rotate() {
    use crate::platform::model::*;
    let mut c = super::v170_frozen::account_with(&[]);
    let pk2: PublicKey = ed25519_str(&[8; 32]).parse().unwrap();
    super::v170_frozen::records(|r| {
        let pc = r.pc.get_or_insert_with(|| crate::platform::records::Pc::compiled(100));
        pc.atoms.push((ItemKey::new(S_RELAYER, RELAYER_ADD, &String::from(&auto_pk())), Val::Key(Some(32))));
        pc.mark_relayer_was(32);
        pc.atoms.push((ItemKey::new(S_RELAYER, RELAYER_ADD, &String::from(&pk2)), Val::Key(Some(33))));
        pc.mark_relayer_was(33);
    });
    owner(T0 + 1);
    c.owner_set_caps(Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(NEAR) });
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 2);
    let op = Op::RotateAutomation { public_key: pk2, gas_key: false, allowance: U128(NEAR), mode: None };
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            c.execute(vec![op], "rot-cap".into(), U64(T0 + 60 * NS_PER_SEC), U128(NEAR));
        })),
        "E_CAP_DAILY"
    );
}

/// UNR-D-34: `on_key_added` and `on_keys_switched` never emit `DeleteKey` for relayer/automation keys.
#[test]
fn unr_d_34_on_key_added_and_switched_never_delete_relayer_key() {
    let mut c = account();
    let pk = auto_pk();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Failed],
    );
    c.on_key_added(pk.clone());
    assert!(get_created_receipts().is_empty(), "on_key_added must not DeleteKey relayer key");
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Failed],
    );
    c.on_keys_switched(vec![pk], vec![]);
    assert!(get_created_receipts().is_empty(), "on_keys_switched must not DeleteKey relayer key");
}

/// UNR-D-38: `settle_fee` clamps `day.spent_yocto` at `daily_cap_yocto`.
#[test]
fn unr_d_38_settle_fee_clamps_spent_yocto_at_daily_cap() {
    let mut c = account();
    device(T0 + 1);
    let id =
        c.place_order(a(MEME), a(WRAP), U128(1000), U128(NEAR), "{}".into(), U64(T0 + DAY), vec![a(RHEA)]).0;
    relayer(T0 + 2);
    assert_eq!(fire(&mut c, id, vec![sell_op(NEAR)], None), "ok");
    c.day.start_ns = D0;
    c.day.spent_yocto = c.caps.daily_cap_yocto.into();
    let (m, v) = super::v170_frozen::scheduled();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 3)
            .storage_usage(200_000)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(b"\"1000\"".to_vec())],
    );
    super::v170_deliver::deliver(&mut c, &m, &v);
    assert_eq!(c.get_day().spent_yocto.0, c.caps.daily_cap_yocto.0);
}

/// UNR-D-40: `Op::NearDeposit` fails `E_Q_BUSY` while `K_MEASURE` is locked, and a batch with both
/// `NearDeposit` and a RevShare `CurveSell` fails `E_Q_BUSY`.
#[test]
fn unr_d_40_near_deposit_and_measure_conflict() {
    let mut c = super::v170_frozen::account_with(&[(
        super::v170_frozen::REVSHARE,
        DexKind::TokenCurve(crate::venues::TokenPad::RevShare),
    )]);
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 1);
    crate::chain::lock(crate::unwrap::K_MEASURE, "other-sell");
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            c.execute(
                vec![Op::NearDeposit { amount: U128(1000) }],
                "nd-busy".into(),
                U64(T0 + 60 * NS_PER_SEC),
                U128(NEAR),
            );
        })),
        crate::chain::E_Q_BUSY
    );
    crate::chain::unlock(crate::unwrap::K_MEASURE, "other-sell");
    let sell = Op::CurveSell(crate::venues::CurveTrade {
        venue: a(&format!("t.{}", super::v170_frozen::REVSHARE)),
        market: None,
        quote: None,
        amount: U128(1000),
        min_out: U128(NEAR),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    });
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            c.execute(
                vec![Op::NearDeposit { amount: U128(1000) }, sell],
                "nd-rev".into(),
                U64(T0 + 60 * NS_PER_SEC),
                U128(NEAR),
            );
        })),
        crate::chain::E_Q_BUSY
    );
}
