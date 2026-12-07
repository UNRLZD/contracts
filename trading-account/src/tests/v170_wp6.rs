//! v1.7.0 WP6 (docs/contracts/ta-final-plan.md §4 WP6, §5.3, §10 m5 / m11; money flows
//! venue-storage-top-up.md, wnear-unwrap-u1-u3.md, order-rebase-reduce.md §2d): the new ops' rules
//! at their real entry points (`execute`, `execute_order`, the settle callbacks with mocked
//! results). Rows are named as audit-evidence/v170/wp6/0-checklist-map.txt names them.
use super::v170_config::{allocated, with_records};
use super::*;
use crate::platform::controls::OverrideState;
use crate::platform::model::*;
use crate::platform::records::*;
use near_sdk::serde_json::{self, json, Value};

const RHEA: &str = "v2.ref-finance.near";
const DCL: &str = "dclv2.ref-labs.near";
const PLACH: &str = "dex.intear.near";
const MEME: &str = "meme.near";
const DAY: u64 = 86_400 * NS_PER_SEC;
const SEED: &str = "slimedragon.near/xyk";
/// Pool 1, the canonical xyk message (borsh u32 LE, padded base64).
const POOL1: &str = "AQAAAA==";
const OP_MAX: u128 = NEAR / 80;
/// Headroom for the mocked VM's fees (near-sdk's test fees: a function call 4.64 TGas, a data receipt 4.7, the
/// pre-protocol-66 schedule) over protocol 86's (A12: ~1.2 TGas an action). The sandbox runs the real budgets.
const MOCK: u64 = 20 * TGAS;

fn cx_gas(pred: &str, pk: Option<PublicKey>, deposit: u128, now: u64, tgas: u64, balance: u128) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(balance))
        .block_timestamp(now)
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(tgas));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    testing_env!(b.build());
}

fn device(now: u64) {
    cx_gas(me().as_str(), None, 0, now, 300, 20 * NEAR);
}

fn relayer(now: u64) {
    cx_gas(me().as_str(), Some(auto_pk()), 0, now, 300, 20 * NEAR);
}

fn owner(now: u64) {
    cx_gas("owner.near", None, 1, now, 300, 20 * NEAR);
}

/// "ok", or the panic code.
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

/// The base venues of `new_account`, the automation key installed, the fixed allocation made.
fn account() -> TradingAccount {
    let mut c = new_account();
    owner(T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    allocated();
    c
}

/// A unique client order id per execute (the mocked VM keeps the dedupe set of a refused call).
fn next_id() -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!("x{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

fn exec_at(c: &mut TradingAccount, ops: Vec<Op>, now: u64) -> String {
    outcome(|| {
        c.execute(crate::tests::out_regs(c, None, ops), next_id(), U64(now + 60 * NS_PER_SEC), U128(2 * NEAR))
    })
}

/// A refused fire reverts on chain; the mocked VM keeps its writes (the order's `pending`): undo it.
fn unpend(id: u64) {
    if let Some(mut o) = load_order(id) {
        o.pending = false;
        save_order(id, &o);
    }
}

/// A device execute.
fn trade(c: &mut TradingAccount, ops: Vec<Op>, now: u64) -> String {
    device(now);
    exec_at(c, ops, now)
}

fn fire(c: &mut TradingAccount, id: u64, ops: Vec<Op>, by_relayer: bool, now: u64) -> String {
    if by_relayer {
        relayer(now)
    } else {
        device(now)
    }
    outcome(|| {
        c.execute_order(U64(id), crate::tests::out_regs(c, Some(id), ops), None, crate::tests::rev(U64(id)))
    })
}

fn events(name: &str) -> Vec<Value> {
    get_logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

fn fn_calls(r: &near_sdk::mock::Receipt) -> Vec<(String, Value, u128, u64)> {
    r.actions
        .iter()
        .filter_map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, attached_deposit, prepaid_gas, .. } => {
                Some((
                    String::from_utf8(method_name.clone()).unwrap(),
                    super::v170_deliver::raw_or_json(args),
                    attached_deposit.as_yoctonear(),
                    prepaid_gas.as_gas(),
                ))
            }
            _ => None,
        })
        .collect()
}

/// Every function call created by the last call: (receiver, method, args, deposit, gas).
fn calls() -> Vec<(String, String, Value, u128, u64)> {
    get_created_receipts()
        .iter()
        .flat_map(|r| {
            fn_calls(r)
                .into_iter()
                .map(|(m, v, d, g)| (r.receiver_id.to_string(), m, v, d, g))
                .collect::<Vec<_>>()
        })
        .collect()
}

// ======================= P-02: the Plach program pin =======================

fn plach_msg(program: &str, message: &str, asset_in: &str, asset_out: &str) -> String {
    json!({"operations": [
        {"SwapSimple": {"dex_id": program, "message": message, "asset_in": asset_in,
            "asset_out": asset_out, "amount": {"Amount": {"ExactIn": "1000"}}, "constraint": "5"}},
        {"Withdraw": {"asset_id": asset_out, "amount": {"Full": {"at_least": "5"}},
            "to": null, "rescue_address": null}}
    ]})
    .to_string()
}

/// A sell of 1000 MEME through Plach, `program` / `message`.
fn plach_sell(program: &str, message: &str) -> Vec<Op> {
    vec![Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(PLACH),
        amount: U128(1000),
        msg: plach_msg(program, message, "nep141:meme.near", "nep141:wrap.near"),
        gas: U64(150 * TGAS),
    }]
}

fn plach_near_buy(program: &str, message: &str) -> Op {
    Op::PlachDepositNear {
        dex: a(PLACH),
        amount: U128(NEAR / 100),
        msg: plach_msg(program, message, "near", "nep141:meme.near"),
        gas: U64(150 * TGAS),
    }
}

/// The message form (P-02): standard padded base64 of a borsh u32, canonical; the kind is the
/// program id's last `/` segment; `xyk` refuses `u32::MAX`; an unknown kind refuses everything.
#[test]
fn p02_xyk_message_forms() {
    assert_eq!(msg::xyk_pool("0AAAAA=="), Some(208), "mainnet dex_event: pool 208");
    assert_eq!(msg::xyk_pool("AQAAAA=="), Some(1));
    assert_eq!(msg::xyk_pool("DwAAAA=="), Some(15), "router fixture");
    assert_eq!(msg::xyk_pool("AAAAAQ=="), Some(1 << 24));
    assert_eq!(msg::xyk_pool("/////w=="), Some(u32::MAX));
    // every digit class of the alphabet (mutant P8: `+` and `/` are 62 and 63)
    assert_eq!(msg::xyk_pool("+AAAAA=="), Some(0xF8));
    assert_eq!(msg::xyk_pool("/AAAAA=="), Some(0xFC));
    assert_eq!(msg::xyk_pool("zAAAAA=="), Some(0xCC));
    assert_eq!(msg::xyk_pool("9AAAAA=="), Some(0xF4));
    for bad in
        ["", "AA==", "AAAAAA", "AAAAAAA=", "AQAAAA=A", "AQAAAB==", "AQAA-A==", "AQAAAA===", "AQAAAAA=="]
    {
        assert_eq!(msg::xyk_pool(bad), None, "{bad:?}");
    }
    assert!(msg::program_message_ok(SEED, "0AAAAA=="));
    assert!(msg::program_message_ok("other.near/xyk", POOL1), "the kind, whoever deployed it");
    assert!(!msg::program_message_ok(SEED, "/////w=="), "u32::MAX = the last pool created");
    assert!(!msg::program_message_ok(SEED, "AA=="));
    assert!(!msg::program_message_ok("other.near/clmm", POOL1), "a kind this code doesn't know");
    assert!(!msg::program_message_ok("xyk", POOL1), "no deployer segment");
}

/// P-02 on the trade, NEAR-buy and fire paths: only the entry's programs (the compiled seed by
/// default) with a pinned message. Red on the parent: `other.near/xyk` traded and the message was
/// never read (v170_dispatch.rs v12 asserted `other.near/xyk` "ok").
#[test]
fn p02_pin_on_every_plach_path() {
    let mut c = account();
    device(T0 + 1);
    let id = c
        .place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), U64(T0 + DAY), vec![a(PLACH)])
        .0;
    let other = "E_PROGRAM_OFF:other.near/xyk";
    assert_eq!(trade(&mut c, plach_sell("other.near/xyk", POOL1), T0 + 2), other);
    assert_eq!(trade(&mut c, vec![plach_near_buy("other.near/xyk", POOL1)], T0 + 3), other);
    assert_eq!(fire(&mut c, id, plach_sell("other.near/xyk", POOL1), true, T0 + 4), other);
    unpend(id);
    for m in ["/////w==", "AA==", "AQAAAB==", ""] {
        assert_eq!(trade(&mut c, plach_sell(SEED, m), T0 + 5), "E_BAD_MSG", "{m:?}");
        assert_eq!(trade(&mut c, vec![plach_near_buy(SEED, m)], T0 + 6), "E_BAD_MSG", "{m:?}");
    }
    assert_eq!(fire(&mut c, id, plach_sell(SEED, "/////w=="), true, T0 + 7), "E_BAD_MSG");
    unpend(id);
    assert_eq!(trade(&mut c, plach_sell(SEED, POOL1), T0 + 8), "ok");
    assert_eq!(trade(&mut c, vec![plach_near_buy(SEED, "0AAAAA==")], T0 + 9), "ok");
    assert_eq!(fire(&mut c, id, plach_sell(SEED, POOL1), true, T0 + 10), "ok");
}

/// P-02 by config: an applied entry that lists another program admits it; a program of a kind this
/// code doesn't know is listed but never passes (fail closed); a restriction's removal wins.
#[test]
fn p02_programs_come_from_the_entry() {
    let mut c = account();
    with_records(|r| {
        let pc = r.pc.as_mut().unwrap();
        let mut s = VenueSpec::default_for(DexKind::Plach, None);
        s.programs = vec![SEED.into(), "other.near/xyk".into(), "other.near/clmm".into()];
        pc.atoms.push((ItemKey::new(S_VENUES, 0, PLACH), Val::Venue(Some(Box::new(s)))));
    });
    assert_eq!(trade(&mut c, plach_sell("other.near/xyk", POOL1), T0 + 1), "ok");
    assert_eq!(trade(&mut c, plach_sell("other.near/clmm", POOL1), T0 + 2), "E_BAD_MSG");
    assert_eq!(trade(&mut c, plach_sell("third.near/xyk", POOL1), T0 + 3), "E_PROGRAM_OFF:third.near/xyk");
    with_records(|r| {
        r.px.as_mut().unwrap().remove_program(env::sha256_array(b"other.near/xyk"));
    });
    assert_eq!(trade(&mut c, plach_sell("other.near/xyk", POOL1), T0 + 4), "E_PROGRAM_OFF:other.near/xyk");
}

/// P-02 on a Chain leg and a continuation's swap: both go through `Dispatch::leg`, which pins a
/// Plach `ft_transfer_call` leg and a `deposit_near` leg.
#[test]
fn p02_pin_on_chain_and_continuation_legs() {
    let c = account();
    device(T0 + 1);
    let d = c.dispatch(T0 + 1);
    let leg = |program: &str, message: &str| chain::ChainLeg::FtTransferCall {
        token: a(MEME),
        receiver_id: a(PLACH),
        amount: U128(1000),
        msg: plach_msg(program, message, "nep141:meme.near", "nep141:wrap.near"),
        gas: U64(150 * TGAS),
    };
    let near_leg = |program: &str, message: &str| chain::ChainLeg::PlachDepositNear {
        dex: a(PLACH),
        amount: U128(NEAR / 100),
        msg: plach_msg(program, message, "near", "nep141:meme.near"),
        gas: U64(150 * TGAS),
    };
    for (relayer, leg2) in [(false, false), (true, false), (false, true)] {
        assert_eq!(outcome(|| d.leg(&leg(SEED, POOL1), PLACH, relayer, leg2)), "ok");
        assert_eq!(
            outcome(|| d.leg(&leg("other.near/xyk", POOL1), PLACH, relayer, leg2)),
            "E_PROGRAM_OFF:other.near/xyk"
        );
        assert_eq!(outcome(|| d.leg(&leg(SEED, "/////w=="), PLACH, relayer, leg2)), "E_BAD_MSG");
        assert_eq!(outcome(|| d.leg(&near_leg(SEED, "AA=="), PLACH, relayer, leg2)), "E_BAD_MSG");
        assert_eq!(outcome(|| d.leg(&near_leg(SEED, POOL1), PLACH, relayer, leg2)), "ok");
    }
}

// ======================= O-01: UpdateOrder =======================

fn place(c: &mut TradingAccount, meta: &str, expires: u64, now: u64) -> u64 {
    device(now);
    c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), meta.into(), U64(expires), vec![a(DCL)]).0
}

fn upd(id: u64, amount_in: u128) -> update::OrderUpdate {
    update::OrderUpdate {
        order_id: U64(id),
        amount_in: U128(amount_in),
        min_out: None,
        trigger_meta: None,
        expires_at_ns: None,
        max_out: None,
        min_mid: None,
        max_mid: None,
        dexes: None,
        route_mids: None,
        route_edges: None,
    }
}

fn update(c: &mut TradingAccount, u: update::OrderUpdate, now: u64) -> String {
    trade(c, vec![Op::UpdateOrder(u)], now)
}

fn dcl_sell(min: u128) -> Vec<Op> {
    let msg = json!({"Swap": {"pool_ids": ["meme.near|wrap.near|2000"], "output_token": "wrap.near",
        "min_output_amount": min.to_string()}})
    .to_string();
    vec![Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(DCL),
        amount: U128(1000),
        msg,
        gas: U64(150 * TGAS),
    }]
}

/// O-01: an edit in place, one event, the new terms stored; the order index carries the new
/// expiry; nothing moves (no receipt), the execute's gas is charged like a placement. Several
/// orders in one execute (the re-sign of every old order behind one unlock, §5.16).
#[test]
fn o01_update_changes_terms_in_place() {
    let mut c = account();
    let a1 = place(&mut c, "{\"kind\":\"sl\"}", T0 + DAY, T0 + 1);
    let a2 = place(&mut c, "{}", T0 + DAY, T0 + 2);
    let gas_before = day_gas(c.get_day().start_ns.0);
    let mut u = upd(a1, 1000);
    u.min_out = Some(U128(7));
    u.trigger_meta = Some(r#"{"kind":"tsl","l":[400,1000,2000],"lg":0}"#.into());
    u.expires_at_ns = Some(U64(T0 + 2 * DAY));
    let mut u2 = upd(a2, 1000);
    u2.max_out = Some(U128(9));
    device(T0 + 3);
    assert_eq!(exec_at(&mut c, vec![Op::UpdateOrder(u), Op::UpdateOrder(u2)], T0 + 3), "ok");
    assert!(get_created_receipts().is_empty(), "nothing moves");
    let o = c.get_order(U64(a1)).unwrap();
    assert_eq!((o.min_out.0, o.expires_at_ns.0), (7, T0 + 2 * DAY));
    assert_eq!(o.trigger_meta, r#"{"kind":"tsl","l":[400,1000,2000],"lg":0}"#);
    assert_eq!((o.amount_in.0, o.token_in.as_str(), o.dexes.clone()), (1000, MEME, vec![a(DCL)]));
    assert!(!o.pending);
    assert_eq!(order_index().iter().find(|(i, _)| *i == a1).map(|x| x.1), Some(T0 + 2 * DAY));
    assert_eq!(c.get_order_max_out(U64(a2)), Some(U128(9)));
    let ids: Vec<String> =
        events("order_updated").iter().map(|d| d["order_id"].as_str().unwrap().into()).collect();
    assert_eq!(ids, vec![a1.to_string(), a2.to_string()]);
    assert!(day_gas(c.get_day().start_ns.0) > gas_before, "the execute's gas is charged");
}

/// O-01 refusals: no order, a pending order (RI4), a stale `amount_in` (`E_ORDER_CHANGED`), an
/// empty edit, each changed field by `place_order`'s rule, via fields on a plain order, mixed with
/// another op, more than MAX_OPS, and every non-device path.
#[test]
fn o01_update_refusals() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + DAY, T0 + 1);
    let ok_u = |id| {
        let mut u = upd(id, 1000);
        u.min_out = Some(U128(6));
        u
    };
    assert_eq!(update(&mut c, ok_u(999), T0 + 2), "E_NO_ORDER");
    let mut u = ok_u(id);
    u.amount_in = U128(999);
    assert_eq!(update(&mut c, u, T0 + 3), "E_ORDER_CHANGED");
    assert_eq!(update(&mut c, upd(id, 1000), T0 + 4), "E_BAD_OP", "nothing to change");
    let mut u = upd(id, 1000);
    u.min_out = Some(U128(0));
    assert_eq!(update(&mut c, u, T0 + 5), "E_BAD_ORDER");
    let mut u = upd(id, 1000);
    u.trigger_meta = Some("x".repeat(LIMITS[L_MAX_TRIGGER_META].default as usize + 1));
    assert_eq!(update(&mut c, u, T0 + 6), "E_BAD_ORDER");
    let mut u = upd(id, 1000);
    u.expires_at_ns = Some(U64(T0 + 7));
    assert_eq!(update(&mut c, u, T0 + 7), "E_EXPIRED");
    // T15 removed: no ceiling (t15_an_order_expires_whenever_its_owner_says)
    for (mn, mx) in [(Some(1), None), (None, Some(9))] {
        let mut u = upd(id, 1000);
        u.min_mid = mn.map(U128);
        u.max_mid = mx.map(U128);
        assert_eq!(update(&mut c, u, T0 + 9), "E_BAD_ORDER", "a plain order has no via");
    }
    let mut u = upd(id, 1000);
    u.max_out = Some(U128(4));
    assert_eq!(update(&mut c, u, T0 + 10), "E_BAD_ORDER", "max_out < min_out");
    // mixed with another op, or past MAX_OPS: refused whole
    let mixed = vec![Op::UpdateOrder(ok_u(id)), Op::NearDeposit { amount: U128(1) }];
    assert_eq!(trade(&mut c, mixed, T0 + 11), "E_BAD_OP");
    let many = (0..=MAX_OPS).map(|_| Op::UpdateOrder(ok_u(id))).collect();
    assert_eq!(trade(&mut c, many, T0 + 12), "E_BAD_OP");
    // a fire (relayer or device) can't carry it; the relayer key can't call execute
    let mut ops = dcl_sell(5);
    ops.insert(0, Op::UpdateOrder(ok_u(id)));
    assert_eq!(fire(&mut c, id, ops.clone(), true, T0 + 13), "E_ORDER_OPS");
    unpend(id);
    assert_eq!(fire(&mut c, id, ops, false, T0 + 14), "E_ORDER_OPS");
    unpend(id);
    relayer(T0 + 15);
    assert_eq!(exec_at(&mut c, vec![Op::UpdateOrder(ok_u(id))], T0 + 15), "E_AUTOMATION_KEY");
    // pending: refused until the fire settles (RI4)
    assert_eq!(fire(&mut c, id, dcl_sell(5), true, T0 + 16), "ok");
    assert_eq!(update(&mut c, ok_u(id), T0 + 17), "E_ORDER_PENDING");
    assert_eq!(c.get_order(U64(id)).unwrap().min_out.0, 5, "unchanged");
}

/// O-01 / S9 (order-rebase-reduce.md §4 P3): an update signed before a reduce or a rebase landed
/// carries the old `amount_in` and is refused; re-read and re-signed, it applies. The reduce is
/// written here as O-03's settle writes it (amount_in cut, min_out scaled).
#[test]
fn o01_stale_update_after_a_reduce_is_refused() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + DAY, T0 + 1);
    let mut o = load_order(id).unwrap();
    o.amount_in = U128(600);
    o.min_out = U128(3);
    save_order(id, &o);
    let mut u = upd(id, 1000);
    u.min_out = Some(U128(6));
    assert_eq!(update(&mut c, u.clone(), T0 + 2), "E_ORDER_CHANGED");
    u.amount_in = U128(600);
    assert_eq!(update(&mut c, u, T0 + 3), "ok");
    assert_eq!(c.get_order(U64(id)).unwrap().min_out.0, 6);
}

/// m11: only the fields an update changes are checked, so an order placed under a higher limit
/// stays editable; a changed field meets today's limit.
#[test]
fn o01_m11_checks_changed_fields_only() {
    let mut c = account();
    let meta = "x".repeat(LIMITS[L_MAX_TRIGGER_META].default as usize);
    let id = place(&mut c, &meta, T0 + 80 * DAY, T0 + 1);
    with_records(|r| {
        let px = r.px.get_or_insert_with(|| Px::empty(0));
        px.limits[L_MAX_TRIGGER_META] = LIMITS[L_MAX_TRIGGER_META].floor;
    });
    let mut u = upd(id, 1000);
    u.min_out = Some(U128(6));
    assert_eq!(update(&mut c, u, T0 + 2), "ok", "the stored 512 B trigger isn't re-checked");
    let mut u = upd(id, 1000);
    u.trigger_meta = Some("y".repeat(LIMITS[L_MAX_TRIGGER_META].floor as usize + 1));
    assert_eq!(update(&mut c, u, T0 + 3), "E_BAD_ORDER", "a changed trigger meets today's limit");
    let mut u = upd(id, 1000);
    u.trigger_meta = Some("y".repeat(LIMITS[L_MAX_TRIGGER_META].floor as usize));
    assert_eq!(update(&mut c, u, T0 + 4), "ok");
}

/// O-01 on a Chain order (O-02: raising the leg-1 bounds with a trail): `via.min_mid` /
/// `via.max_mid` edit in place within V16-01 (min_mid > 0, max_mid >= min_mid); the legs and Q
/// never change.
#[test]
fn o01_chain_order_mid_bounds() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + DAY, T0 + 1);
    let v = chain::OrderVia {
        q: a("zec.omft.near"),
        leg1_dex: a(RHEA),
        leg2_dex: a(DCL),
        min_mid: U128(100),
        max_mid: U128(200),
    };
    chain::save_via(id, &v);
    let mut u = upd(id, 1000);
    u.min_mid = Some(U128(150));
    assert_eq!(update(&mut c, u, T0 + 2), "ok");
    let w = chain::load_via(id).unwrap();
    assert_eq!(
        (w.min_mid.0, w.max_mid.0, w.q.as_str(), w.leg1_dex.as_str()),
        (150, 200, "zec.omft.near", RHEA)
    );
    let mut u = upd(id, 1000);
    u.max_mid = Some(U128(149));
    assert_eq!(update(&mut c, u, T0 + 3), "E_BAD_ORDER", "max_mid < min_mid");
    let mut u = upd(id, 1000);
    u.min_mid = Some(U128(0));
    assert_eq!(update(&mut c, u, T0 + 4), "E_BAD_ORDER");
    let mut u = upd(id, 1000);
    u.min_mid = Some(U128(300));
    u.max_mid = Some(U128(400));
    assert_eq!(update(&mut c, u, T0 + 5), "ok", "both together");
    assert_eq!(chain::load_via(id).map(|w| (w.min_mid.0, w.max_mid.0)), Some((300, 400)));
}

/// RI4: a fire after an update fires the new terms (a msg bound under the new floor is refused).
#[test]
fn o01_a_fire_after_the_update_uses_the_new_terms() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + DAY, T0 + 1);
    let mut u = upd(id, 1000);
    u.min_out = Some(U128(8));
    assert_eq!(update(&mut c, u, T0 + 2), "ok");
    assert_eq!(fire(&mut c, id, dcl_sell(5), true, T0 + 3), "E_ORDER_MIN_OUT");
    unpend(id);
    assert_eq!(fire(&mut c, id, dcl_sell(8), true, T0 + 4), "ok");
}

// ======================= C70-28: the order revision, NL-10 venues =======================

/// A fire that names `revision` (None: a 1.6-shaped call), by the relayer or the device.
fn fire_rev(c: &mut TradingAccount, id: u64, by_relayer: bool, revision: Option<u64>, now: u64) -> String {
    if by_relayer {
        relayer(now)
    } else {
        device(now)
    }
    outcome(|| {
        c.execute_order(U64(id), crate::tests::out_regs(c, Some(id), dcl_sell(5)), None, revision.map(U64))
    })
}

/// C70-28 / C70-67: a stored order's fire names the revision it was decided on. None (a 1.6-shaped call)
/// or another one is `E_ORDER_CHANGED` on the relayer and the device path, before any promise and before
/// the order goes pending; the current one fires.
#[test]
fn c70_28_a_fire_names_the_current_revision() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + DAY, T0 + 1);
    assert_eq!(c.get_order(U64(id)).unwrap().revision, U64(0), "a new order is at 0");
    for by_relayer in [true, false] {
        for r in [None, Some(1)] {
            assert_eq!(fire_rev(&mut c, id, by_relayer, r, T0 + 2), "E_ORDER_CHANGED", "{by_relayer} {r:?}");
            assert!(get_created_receipts().is_empty(), "no promise");
            assert!(!load_order(id).unwrap().pending, "never pending");
        }
    }
    assert_eq!(fire_rev(&mut c, id, true, Some(0), T0 + 3), "ok");
    assert!(load_order(id).unwrap().pending);
}

/// C70-28: every `UpdateOrder` is a new revision (+1), shown by `get_order` and `get_orders`; a fire
/// decided before it is refused, the re-read one fires.
#[test]
fn c70_28_update_is_a_new_revision() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + DAY, T0 + 1);
    let mut u = upd(id, 1000);
    u.trigger_meta = Some("{\"px\":\"2\"}".into());
    assert_eq!(update(&mut c, u.clone(), T0 + 2), "ok");
    assert_eq!(c.get_order(U64(id)).unwrap().revision, U64(1));
    assert_eq!(update(&mut c, u, T0 + 3), "ok");
    assert_eq!(c.get_orders().iter().find(|v| v.id == U64(id)).map(|v| v.revision), Some(U64(2)));
    assert_eq!(fire_rev(&mut c, id, true, Some(1), T0 + 4), "E_ORDER_CHANGED");
    assert_eq!(fire_rev(&mut c, id, true, Some(2), T0 + 5), "ok");
}

/// C70-28: an order a 1.6.0 account placed (the `o` record in its unchanged layout, U16; no `rv`) reads at
/// revision 0; its 1.6-shaped fire is refused once, the re-read fire at 0 fires.
#[test]
fn c70_28_a_migrated_order_starts_at_revision_0() {
    let mut c = account();
    let id = 41;
    let o = Order {
        token_in: a(MEME),
        token_out: a("wrap.near"),
        amount_in: U128(1000),
        min_out: U128(5),
        trigger_meta: "{}".into(),
        expires_at_ns: U64(T0 + DAY),
        dexes: vec![a(DCL)],
        pending: false,
    };
    save_order(id, &o);
    set_order_index(&vec![(id, T0 + DAY)]);
    assert!(env::storage_read(&[b"rv".as_slice(), &id.to_le_bytes()].concat()).is_none());
    assert_eq!(c.get_order(U64(id)).unwrap().revision, U64(0));
    assert_eq!(c.get_orders().iter().find(|v| v.id == U64(id)).map(|v| v.revision), Some(U64(0)));
    assert_eq!(fire_rev(&mut c, id, true, None, T0 + 2), "E_ORDER_CHANGED");
    assert_eq!(fire_rev(&mut c, id, true, Some(0), T0 + 3), "ok");
}

/// C70-28: a 1.6-shaped `execute_order` JSON (no `revision`, no `cosig`) still decodes. The argument struct
/// as near-sdk 5.29.1 generates it (near-sdk-macros attr_sig_info.rs `input_struct_deser`: a plain serde
/// derive, no deny_unknown_fields, a missing Option field = None), so the call reaches the rule above. The
/// deployed decode: contracts/tests/tests/v170_update.rs `a_fire_decided_on_a_stale_revision_never_fills`.
#[test]
fn c70_28_a_16_shaped_call_decodes() {
    #[derive(near_sdk::serde::Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Input {
        order_id: U64,
        ops: Vec<Op>,
        cosig: Option<fires::CoSig>,
        revision: Option<U64>,
    }
    let i: Input = serde_json::from_value(json!({"order_id": "7", "ops": []})).unwrap();
    assert_eq!((i.order_id, i.ops.len(), i.cosig.is_none(), i.revision), (U64(7), 0, true, None));
    let i: Input = serde_json::from_value(json!({"order_id": "7", "ops": [], "revision": "3"})).unwrap();
    assert_eq!(i.revision, Some(U64(3)));
}

/// C70-28 (NL-10): `UpdateOrder` edits the venues. `["*"]` stores a snapshot of the venues place_order would
/// accept for this order now (a venue the device switched off is left out of a later one); an explicit list
/// of 1..=8 by place_order's rule (9 or none: E_BAD_ORDER; a bad id, "*" in a list: E_BAD_ORDER; an unknown
/// venue: E_BAD_DEX; a venue off: its named refusal). A Chain order's legs stay listed.
#[test]
fn c70_28_nl10_update_dexes() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + DAY, T0 + 1);
    let with = |l: &[&str]| {
        let mut u = upd(id, 1000);
        u.dexes = Some(l.iter().map(|s| s.to_string()).collect());
        u
    };
    let dexes = |c: &TradingAccount| c.get_order(U64(id)).unwrap().dexes.clone();
    assert_eq!(update(&mut c, with(&["*"]), T0 + 2), "ok");
    assert_eq!(dexes(&c), vec![a(RHEA), a(DCL), a(PLACH)]);
    assert_eq!(trade(&mut c, vec![Op::DisableVenue { id: a(PLACH), off: true }], T0 + 3), "ok");
    assert_eq!(update(&mut c, with(&["*"]), T0 + 4), "ok");
    assert_eq!(dexes(&c), vec![a(RHEA), a(DCL)], "a snapshot at update time");
    let eight = [RHEA, DCL, RHEA, DCL, RHEA, DCL, RHEA, DCL];
    assert_eq!(update(&mut c, with(&eight), T0 + 5), "ok");
    assert_eq!(dexes(&c).len(), 8);
    assert_eq!(update(&mut c, with(&[&eight[..], &[RHEA]].concat()), T0 + 6), "E_BAD_ORDER", "9");
    assert_eq!(update(&mut c, with(&[]), T0 + 7), "E_BAD_ORDER");
    assert_eq!(update(&mut c, with(&["*", RHEA]), T0 + 8), "E_BAD_ORDER");
    assert_eq!(update(&mut c, with(&["nope.near"]), T0 + 9), "E_BAD_DEX");
    assert!(update(&mut c, with(&[PLACH]), T0 + 10).starts_with("E_VENUE_OFF:dex.intear.near:"));
    assert_eq!(c.get_order(U64(id)).unwrap().revision, U64(3), "three accepted updates");
    // a Chain order: both legs stay in its venues
    chain::save_via(
        id,
        &chain::OrderVia {
            q: a("zec.omft.near"),
            leg1_dex: a(RHEA),
            leg2_dex: a(DCL),
            min_mid: U128(100),
            max_mid: U128(200),
        },
    );
    assert_eq!(update(&mut c, with(&[RHEA]), T0 + 11), "E_BAD_ORDER");
    assert_eq!(update(&mut c, with(&[DCL, RHEA]), T0 + 12), "ok");
}

// ======================= P-01: VenueStorageDeposit =======================

fn top_up(venue: &str, amount: u128) -> Op {
    Op::VenueStorageDeposit { venue: a(venue), amount: U128(amount) }
}

/// P-01 row 1: the call (no `registration_only`, deposit = amount, 10 TGas), its report after the
/// venue's batch, spend counted, `venue_storage_deposit`.
#[test]
fn p01_top_up_shape_and_spend() {
    let mut c = account();
    let spent = c.get_day().spent_yocto.0;
    assert_eq!(trade(&mut c, vec![top_up(PLACH, OP_MAX)], T0 + 1), "ok");
    let cs = calls();
    assert_eq!(cs.len(), 2, "{cs:?}");
    assert_eq!((cs[0].0.as_str(), cs[0].1.as_str()), (PLACH, "storage_deposit"));
    assert_eq!(cs[0].2, json!({"account_id": me()}), "no registration_only");
    assert_eq!((cs[0].3, cs[0].4), (OP_MAX, GAS_STORAGE_DEPOSIT * TGAS));
    assert_eq!((cs[1].0.as_str(), cs[1].1.as_str()), (me().as_str(), "on_venue_storage"));
    let got: (AccountId, U128, U64, Option<U64>) = {
        use near_sdk::base64::Engine;
        let bytes = near_sdk::base64::engine::general_purpose::STANDARD
            .decode(cs[1].2["_borsh"].as_str().unwrap())
            .unwrap();
        near_sdk::borsh::from_slice(&bytes).unwrap()
    };
    assert_eq!(got, (a(PLACH), U128(OP_MAX), U64(D0), Some(U64(0))));
    assert_eq!(cs[1].4, venue_storage::GAS_VS_CB);
    assert_eq!(get_created_receipts()[1].receipt_indices, vec![0], "after the venue's batch");
    assert_eq!(c.get_day().spent_yocto.0, spent + OP_MAX);
    assert_eq!(events("venue_storage_deposit"), vec![json!({"venue": PLACH, "amount": OP_MAX.to_string()})]);
}

/// P-01 rows 6-13, 16-18, 25-29: every refusal, synchronous in the device's execute.
#[test]
fn p01_top_up_refusals() {
    let mut c = account();
    assert_eq!(trade(&mut c, vec![top_up(PLACH, 0)], T0 + 1), "E_BAD_OP");
    assert_eq!(trade(&mut c, vec![top_up(PLACH, OP_MAX + 1)], T0 + 2), "E_BAD_OP");
    for v in [RHEA, DCL] {
        assert_eq!(trade(&mut c, vec![top_up(v, NEAR / 100)], T0 + 3), "E_BAD_DEX", "{v}: no top-up allowed");
    }
    for v in ["wrap.near", MEME, "evil.near"] {
        assert_eq!(trade(&mut c, vec![top_up(v, NEAR / 100)], T0 + 4), "E_BAD_DEX", "{v}");
    }
    assert_eq!(trade(&mut c, vec![top_up(me().as_str(), NEAR / 100)], T0 + 5), "E_BAD_OP");
    // swap last, as ever (row 29)
    let mut ops = plach_sell(SEED, POOL1);
    ops.push(top_up(PLACH, NEAR / 100));
    assert_eq!(trade(&mut c, ops, T0 + 6), "E_BAD_OP");
    // a fire never carries it, whoever fires (rows 16-17)
    device(T0 + 7);
    let id = c
        .place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), U64(T0 + DAY), vec![a(PLACH)])
        .0;
    let mut ops = plach_sell(SEED, POOL1);
    ops.insert(0, top_up(PLACH, NEAR / 100));
    assert_eq!(fire(&mut c, id, ops.clone(), true, T0 + 8), "E_ORDER_OPS");
    unpend(id);
    assert_eq!(fire(&mut c, id, ops, false, T0 + 9), "E_ORDER_OPS");
    // the feature switch (new entries only)
    with_records(|r| r.px.get_or_insert_with(|| Px::empty(0)).features_off |= 1 << F_VENUE_TOP_UP);
    assert_eq!(trade(&mut c, vec![top_up(PLACH, NEAR / 100)], T0 + 10), "E_FEATURE_OFF:VENUE_TOP_UP");
}

/// P-01 rows 11-12: the device's switch-off refuses it (PlachWithdraw still runs); a platform
/// switch-off answered by the owner's allow runs it.
#[test]
fn p01_top_up_follows_the_venue_switches() {
    let mut c = account();
    device(T0 + 1);
    c.execute(vec![Op::DisableVenue { id: a(PLACH), off: true }], "d1".into(), U64(T0 + DAY), U128(0));
    assert_eq!(
        trade(&mut c, vec![top_up(PLACH, NEAR / 100)], T0 + 2),
        format!("E_VENUE_OFF:{PLACH}:enabled")
    );
    let w = Op::PlachWithdraw { dex: a(PLACH), asset_id: "nep141:meme.near".into(), amount: None };
    assert_eq!(trade(&mut c, vec![w], T0 + 3), "ok", "recovery");
    device(T0 + 4);
    c.execute(vec![Op::DisableVenue { id: a(PLACH), off: false }], "d2".into(), U64(T0 + DAY), U128(0));
    with_records(|r| r.px.get_or_insert_with(|| Px::empty(0)).set_venue_off(2, VF_ENABLED));
    assert_eq!(
        trade(&mut c, vec![top_up(PLACH, NEAR / 100)], T0 + 5),
        format!("E_VENUE_OFF:{PLACH}:enabled")
    );
    owner(T0 + 6);
    c.owner_venue_override(a(PLACH), OverrideState::Enabled, Some(U64(0)));
    assert_eq!(trade(&mut c, vec![top_up(PLACH, NEAR / 100)], T0 + 7), "ok", "the owner's allow");
}

/// P-01 rows 8, 28, 42 as revised (P7 removed: no daily window; tests `p07_no_daily_window_on_top_ups` below): two
/// top-ups in one execute each meet the per-op value; their sum is counted as spend.
#[test]
fn p01_two_top_ups_one_execute() {
    let mut c = account();
    let spent = c.get_day().spent_yocto.0;
    assert_eq!(trade(&mut c, vec![top_up(PLACH, OP_MAX), top_up(PLACH, OP_MAX)], T0 + 1), "ok");
    assert_eq!(c.get_day().spent_yocto.0, spent + 2 * OP_MAX);
    assert_eq!(calls().iter().filter(|x| x.1 == "on_venue_storage").count(), 2, "one report each");
}

/// P-01 rows 14-15 at dispatch: the entry's per-op and day values are the effective ones (a
/// restriction lowers them at once; an applied raise up to the ceilings).
#[test]
fn p01_top_up_limits_are_the_effective_entry() {
    let mut c = account();
    with_records(|r| {
        r.px.get_or_insert_with(|| Px::empty(0)).patch(2, VP_TOPUP_OP, (NEAR / 200 / TOPUP_UNIT) as u32);
    });
    assert_eq!(trade(&mut c, vec![top_up(PLACH, NEAR / 200 + TOPUP_UNIT)], T0 + 1), "E_BAD_OP");
    assert_eq!(trade(&mut c, vec![top_up(PLACH, NEAR / 200)], T0 + 2), "ok");
    with_records(|r| {
        r.px = Some(Px::empty(0));
        let pc = r.pc.as_mut().unwrap();
        let mut s = VenueSpec::default_for(DexKind::Plach, None);
        s.storage_top_up_op = U128(TOPUP_OP_CEILING);
        pc.atoms.push((ItemKey::new(S_VENUES, 0, PLACH), Val::Venue(Some(Box::new(s)))));
        let mut d = VenueSpec::default_for(DexKind::RheaDcl, None);
        d.storage_top_up_op = U128(NEAR / 100);
        pc.atoms.push((ItemKey::new(S_VENUES, 0, DCL), Val::Venue(Some(Box::new(d)))));
    });
    assert_eq!(trade(&mut c, vec![top_up(PLACH, TOPUP_OP_CEILING)], T0 + 3), "ok", "an applied raise");
    assert_eq!(trade(&mut c, vec![top_up(DCL, NEAR / 100)], T0 + 4), "ok", "an entry the config allows");
}

/// P-01 rows 25-27: counted as spend (the trade and daily caps), RESERVE kept.
#[test]
fn p01_top_up_counts_spend_and_keeps_reserve() {
    let mut c = account();
    device(T0 + 1);
    assert_eq!(
        outcome(|| c.execute(
            vec![top_up(PLACH, OP_MAX)],
            "c1".into(),
            U64(T0 + 60 * NS_PER_SEC),
            U128(OP_MAX - 1)
        )),
        "E_CAP_TRADE"
    );
    owner(T0 + 2);
    c.owner_set_caps(caps(2 * NEAR, OP_MAX / 2));
    assert_eq!(trade(&mut c, vec![top_up(PLACH, OP_MAX)], T0 + 3), "E_CAP_DAILY");
    let mut c = account();
    // liquid = RESERVE + a little: the top-up would dip under it
    let locked = 200_000u128 * env::storage_byte_cost().as_yoctonear();
    cx_gas(me().as_str(), None, 0, T0 + 4, 300, locked + RESERVE + OP_MAX - 1);
    assert_eq!(exec_at(&mut c, vec![top_up(PLACH, OP_MAX)], T0 + 4), "E_RESERVE");
    cx_gas(me().as_str(), None, 0, T0 + 5, 300, locked + RESERVE);
    assert_eq!(exec_at(&mut c, vec![top_up(PLACH, TOPUP_UNIT)], T0 + 5), "E_RESERVE", "at RESERVE exactly");
}

/// P-01 rows 4-5: a first buy [top-up, registration, NEAR buy] and a first sell [top-up,
/// registration, the output's storage, sell] fit MAX_OPS; the venue's actions are one batch, with
/// both the top-up's report and the swap's settle after it.
#[test]
fn p01_first_buy_and_sell_fit_max_ops() {
    let mut c = account();
    let reg =
        Op::PlachRegisterAssets { dex: a(PLACH), asset_ids: vec!["near".into(), "nep141:meme.near".into()] };
    let ops = vec![top_up(PLACH, NEAR / 100), reg.clone(), plach_near_buy(SEED, POOL1)];
    assert_eq!(trade(&mut c, ops, T0 + 1), "ok");
    let rs = get_created_receipts();
    let batch = rs.iter().position(|r| r.receiver_id == a(PLACH)).unwrap();
    let m: Vec<String> = fn_calls(&rs[batch]).into_iter().map(|x| x.0).collect();
    assert_eq!(m, vec!["storage_deposit", "register_assets", "deposit_near"]);
    let after: Vec<String> = rs
        .iter()
        .filter(|r| r.receipt_indices == vec![batch as u64])
        .flat_map(|r| fn_calls(r).into_iter().map(|x| x.0))
        .collect();
    assert_eq!(after.len(), 2, "{after:?}");
    assert!(
        after.contains(&"on_venue_storage".to_string()) && after.contains(&"on_swap_settled".to_string())
    );
    let ops = vec![
        top_up(PLACH, NEAR / 100),
        reg,
        Op::StorageDeposit { token: a("wrap.near"), amount: U128(NEAR / 800) },
        plach_sell(SEED, POOL1).remove(0),
    ];
    assert_eq!(trade(&mut c, ops, T0 + 2), "ok");
}

fn venue_storage_cb(c: &mut TradingAccount, result: PromiseResult, day_start: u64, now: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .storage_usage(200_000)
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(now)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
    c.on_venue_storage(a(PLACH), U128(OP_MAX), U64(day_start), None);
}

/// P-01 row 30 (`on_venue_storage`): a failed top-up came back, so the day's spend gets it back while it is the
/// day it was counted in; a successful one changes nothing.
#[test]
fn p01_failed_top_up_gives_the_spend_back() {
    let mut c = account();
    assert_eq!(trade(&mut c, vec![top_up(PLACH, OP_MAX), top_up(PLACH, OP_MAX)], T0 + 1), "ok");
    let spent = c.get_day().spent_yocto.0;
    venue_storage_cb(&mut c, PromiseResult::Successful(b"{}".to_vec()), D0, T0 + 2);
    assert_eq!(c.get_day().spent_yocto.0, spent, "success: nothing back");
    venue_storage_cb(&mut c, PromiseResult::Failed, D0, T0 + 3);
    assert_eq!(c.get_day().spent_yocto.0, spent - OP_MAX);
    assert_eq!(events("venue_storage_returned"), vec![json!({"venue": PLACH, "amount": OP_MAX.to_string()})]);
    // a report from an older day leaves the new one alone
    venue_storage_cb(&mut c, PromiseResult::Failed, D0 - DAY, T0 + 4);
    assert_eq!(c.get_day().spent_yocto.0, spent - OP_MAX);
}

// ======================= W-01: U1 =======================

/// The refund a settle unwraps (W2, W4-W7, §2a.2): min(amount - used, wrapped); a Failed swap
/// only when the wrap was in an earlier receipt.
#[test]
fn u1_refund_rule() {
    use crate::unwrap::refund;
    assert_eq!(refund(100, 0, false, 100, false), 100, "W2: resolved 0");
    assert_eq!(refund(100, 40, false, 100, false), 60, "W3: partial");
    assert_eq!(refund(100, 100, false, 100, false), 0, "W4: all used");
    assert_eq!(refund(100, 0, false, 0, false), 0, "W5: held wNEAR, nothing wrapped");
    assert_eq!(refund(100, 0, false, 30, false), 30, "W6: part wrapped");
    assert_eq!(refund(100, 0, true, 100, false), 0, "W7: one batch, reverted with the wrap");
    assert_eq!(refund(100, 0, true, 100, true), 100, "W2 separate: a Failed swap after the wrap landed");
    assert_eq!(refund(100, 0, true, 70, true), 70);
    assert_eq!(refund(100, 30, false, 100, true), 70, "separate partial");
}

fn settle_json() -> Value {
    let cs = calls();
    let s = cs.iter().find(|x| x.1 == "on_swap_settled").expect("settle");
    s.2.clone()
}

fn settle_gas() -> u64 {
    calls().iter().find(|x| x.1 == "on_swap_settled").expect("settle").4
}

/// W-01 §2a.1 at `run`: a buy of what the execute wrapped carries `wrapped` and its settle gets
/// U1's gas; no NearDeposit, a sell, AUTO_UNWRAP off: nothing. A prepaid with no room for the
/// unwrap is never refused (W24: no E_GAS): the settle records the refund instead (`uw`).
#[test]
fn u1_run_sets_wrapped_and_the_settle_budget() {
    let mut c = account();
    let x = NEAR / 10;
    assert_eq!(trade(&mut c, buy(x), T0 + 1), "ok");
    let s = settle_json();
    assert_eq!((s["wrapped"].clone(), s.get("wrap_separate")), (json!(x.to_string()), None));
    assert_eq!(settle_gas(), GAS_CALLBACK * TGAS + unwrap::U1_GAS);
    // part held wNEAR: wrapped = the NearDeposit only (W6)
    let mut ops = buy(x);
    ops[0] = Op::NearDeposit { amount: U128(x / 4) };
    assert_eq!(trade(&mut c, ops, T0 + 2), "ok");
    assert_eq!(settle_json()["wrapped"], json!((x / 4).to_string()));
    // held wNEAR only (W5) and a sell: nothing
    assert_eq!(trade(&mut c, buy(x).split_off(1), T0 + 3), "ok");
    assert_eq!((settle_json().get("wrapped").cloned(), settle_gas()), (None, GAS_CALLBACK * TGAS));
    assert_eq!(trade(&mut c, sell(5), T0 + 4), "ok");
    assert_eq!(settle_json().get("wrapped").cloned(), None);
    // no room: the budget without U1 is 3 + 5 + 150 + 5 + GAS_CALLBACK + 5 TGas + GAS_OVERHEAD 28 kept (W24;
    // 19 at WP5b Q-E, 15 before)
    cx_gas(
        me().as_str(),
        None,
        0,
        T0 + 5,
        168 + crate::policy::GAS_OVERHEAD / TGAS + GAS_CALLBACK,
        20 * NEAR,
    );
    assert_eq!(exec_at(&mut c, buy(x), T0 + 5), "ok");
    assert_eq!((settle_json()["wrapped"].clone(), settle_gas()), (json!(x.to_string()), GAS_CALLBACK * TGAS));
    // AUTO_UNWRAP off (new entries only)
    with_records(|r| r.px.get_or_insert_with(|| Px::empty(0)).features_off |= 1 << F_AUTO_UNWRAP);
    assert_eq!(trade(&mut c, buy(x), T0 + 6), "ok");
    assert_eq!((settle_json().get("wrapped").cloned(), settle_gas()), (None, GAS_CALLBACK * TGAS));
}

/// W1: a relayer buy fire wraps at most amount_in; its settle carries `wrapped` too.
#[test]
fn u1_relayer_buy_fire_carries_wrapped() {
    let mut c = account();
    let id = place_buy(&mut c, NEAR, 5);
    relayer(T0 + 2);
    c.execute_order(U64(id), order_buy_ops(NEAR, 5), None, crate::tests::rev(U64(id)));
    assert_eq!(settle_json()["wrapped"], json!(NEAR.to_string()));
    assert_eq!(settle_gas(), GAS_CALLBACK * TGAS + unwrap::U1_GAS);
}

/// The settle with `wrapped` (mocked swap result), at `tgas` prepaid.
fn u1_settle(c: &mut TradingAccount, result: PromiseResult, wrapped: u128, separate: bool, tgas: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .storage_usage(200_000)
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 5)
            .prepaid_gas(Gas::from_tgas(tgas))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
    c.on_swap_settled(
        "o1".into(),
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
        Some(U128(wrapped)),
        separate.then_some(true),
        None,
        None,
        None,
        None,
    );
}

fn unwraps() -> Vec<(u128, u64)> {
    calls()
        .iter()
        .filter(|x| x.0 == "wrap.near" && x.1 == "near_withdraw")
        .map(|x| (x.2["amount"].as_str().unwrap().parse().unwrap(), x.4))
        .collect()
}

/// W2-W7 at the settle: the refund unwrapped inline after the fee, its report attached; nothing
/// for a full fill or a one-batch failure; a Failed separate swap unwraps min(amount, wrapped).
#[test]
fn u1_settle_unwraps_the_refund_inline() {
    let mut c = account();
    let big = 300;
    u1_settle(&mut c, ok_json(0), NEAR, false, big);
    assert_eq!(unwraps(), vec![(NEAR, GAS_NEAR_WITHDRAW * TGAS)]);
    let cs = calls();
    let rep = cs.iter().find(|x| x.1 == "on_refund_unwrapped").expect("report");
    let (id, amt, mark) = super::v170_deliver::raw_borsh::<(String, U128, Option<U64>)>(&rep.2).unwrap();
    assert_eq!((id.as_str(), amt.0, mark, rep.4), ("o1", NEAR, None, unwrap::GAS_U1_CB));
    assert_eq!(cs.last().map(|x| x.1.as_str()), Some("on_refund_unwrapped"), "the unwrap is scheduled last");
    u1_settle(&mut c, ok_json(NEAR * 2 / 5), NEAR, false, big);
    assert_eq!(unwraps(), vec![(NEAR * 3 / 5, GAS_NEAR_WITHDRAW * TGAS)], "W3: partial");
    assert!(fee_paid() > 0, "the fee of the part used, before the unwrap");
    u1_settle(&mut c, ok_json(NEAR), NEAR, false, big);
    assert!(unwraps().is_empty(), "W4");
    u1_settle(&mut c, ok_json(0), NEAR / 4, false, big);
    assert_eq!(unwraps(), vec![(NEAR / 4, GAS_NEAR_WITHDRAW * TGAS)], "W6");
    u1_settle(&mut c, PromiseResult::Failed, NEAR, false, big);
    assert!(unwraps().is_empty(), "W7: one batch, the wrap reverted");
    u1_settle(&mut c, PromiseResult::Failed, NEAR / 2, true, big);
    assert_eq!(unwraps(), vec![(NEAR / 2, GAS_NEAR_WITHDRAW * TGAS)], "separate");
    assert!(unwrap::pending() == 0);
}

/// W-01 W1 (§4): a settle that can't pay for the unwrap records it in `uw`
/// (`refund_unwrap_pending`), summed over settles; nothing is scheduled.
#[test]
fn u1_no_gas_records_the_refund() {
    let mut c = account();
    u1_settle(&mut c, ok_json(0), NEAR, false, GAS_CALLBACK);
    assert!(unwraps().is_empty());
    assert_eq!(unwrap::pending(), NEAR);
    u1_settle(&mut c, ok_json(NEAR / 2), NEAR, false, GAS_CALLBACK);
    assert_eq!(c.get_unwrap_pending().0, NEAR * 3 / 2);
    assert_eq!(
        events("refund_unwrap_pending"),
        vec![
            json!({"client_order_id": "o1", "amount": (NEAR / 2).to_string(), "pending": (NEAR * 3 / 2).to_string()})
        ]
    );
}

/// W-01 (I7): a settle without `wrapped` (1.6.0-shaped) unwraps nothing.
#[test]
fn u1_a_160_settle_unwraps_nothing() {
    let mut c = account();
    settle(&mut c, ok_json(0), NEAR, NEAR, NEAR / 100, D0);
    assert!(unwraps().is_empty());
    assert_eq!(unwrap::pending(), 0);
}

fn report(c: &mut TradingAccount, result: PromiseResult) {
    testing_env!(
        VMContextBuilder::new().current_account_id(me()).predecessor_account_id(me()).build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
    c.on_refund_unwrapped("o1".into(), U128(NEAR), None);
}

/// FR4: `refund_unwrapped{ok}` from the unwrap's own result.
#[test]
fn u1_report_event() {
    let mut c = account();
    report(&mut c, PromiseResult::Successful(vec![]));
    report(&mut c, PromiseResult::Failed);
    let all: Vec<Value> = get_logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .map(|v| v["data"].clone())
        .collect();
    assert_eq!(all, vec![json!({"client_order_id": "o1", "amount": NEAR.to_string(), "ok": false})]);
}

fn stranger(now: u64, tgas: u64) {
    cx_gas("relayer.unrlzd.near", None, 0, now, tgas, 20 * NEAR);
}

fn pending_cb(c: &mut TradingAccount, result: PromiseResult, now: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .storage_usage(200_000)
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(now)
            .block_height(10_000)
            // + MOCK: the mocked VM charges near-sdk's test fees (4.64 TGas a function call, 4.7 a data
            // receipt: pre-protocol-66 values), far above protocol 86's; the sandbox runs the real budget
            .prepaid_gas(Gas::from_gas(unwrap::GAS_UNWRAP_PENDING_CB + MOCK))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
    c.on_unwrap_pending();
}

/// W-01 / m5: `unwrap_pending` (permissionless): nothing pending, in flight or wNEAR locked:
/// refused; else the wNEAR balance read, then min(`uw`, balance) unwrapped and `uw` cleared either
/// way; a refusal at the callback (an execute since) or an unreadable balance keeps `uw`.
#[test]
fn u1_unwrap_pending_rules() {
    let mut c = account();
    stranger(T0 + 1, 300);
    assert_eq!(outcome(|| c.unwrap_pending()), "E_NOTHING_PENDING");
    u1_settle(&mut c, ok_json(0), NEAR, false, GAS_CALLBACK);
    assert_eq!(unwrap::pending(), NEAR);
    // in flight: a swap's settle window (block height 0 < the window's end in the mocked VM)
    crate::upgrade::mark_in_flight(100);
    stranger(T0 + 2, 300);
    assert_eq!(outcome(|| c.unwrap_pending()), "E_IN_FLIGHT");
    env::storage_remove(crate::upgrade::K_IN_FLIGHT);
    chain::lock("wrap.near", "r1");
    env::storage_remove(crate::upgrade::K_IN_FLIGHT);
    stranger(T0 + 3, 300);
    assert_eq!(outcome(|| c.unwrap_pending()), chain::E_Q_BUSY);
    chain::unlock("wrap.near", "r1");
    stranger(T0 + 4, 20);
    assert_eq!(outcome(|| c.unwrap_pending()), "E_GAS");
    stranger(T0 + 5, 300);
    assert_eq!(outcome(|| c.unwrap_pending()), "ok");
    let cs = calls();
    assert_eq!(
        (cs[0].0.as_str(), cs[0].1.as_str(), cs[0].2.clone()),
        ("wrap.near", "ft_balance_of", json!({"account_id": me()}))
    );
    assert_eq!((cs[1].1.as_str(), cs[1].4), ("on_unwrap_pending", unwrap::GAS_UNWRAP_PENDING_CB));
    // the callback: the balance is below uw -> that balance, uw cleared
    pending_cb(&mut c, ok_json(NEAR / 3), T0 + 6);
    assert_eq!(unwraps(), vec![(NEAR / 3, GAS_NEAR_WITHDRAW * TGAS)]);
    assert_eq!(unwrap::pending(), 0);
    assert_eq!(
        events("unwrap_pending"),
        vec![json!({"pending": NEAR.to_string(), "amount": (NEAR / 3).to_string()})]
    );
    // above uw -> uw
    u1_settle(&mut c, ok_json(0), NEAR, false, GAS_CALLBACK);
    pending_cb(&mut c, ok_json(5 * NEAR), T0 + 7);
    assert_eq!(unwraps(), vec![(NEAR, GAS_NEAR_WITHDRAW * TGAS)]);
    // an unreadable balance, or in flight again at the callback: uw kept, nothing moves
    u1_settle(&mut c, ok_json(0), NEAR, false, GAS_CALLBACK);
    pending_cb(&mut c, PromiseResult::Failed, T0 + 8);
    assert!(unwraps().is_empty());
    assert_eq!(events("unwrap_pending_refused"), vec![json!({"reason": "E_BALANCE"})]);
    crate::upgrade::mark_in_flight(20_000);
    pending_cb(&mut c, ok_json(5 * NEAR), T0 + 9);
    assert!(unwraps().is_empty());
    assert_eq!(unwrap::pending(), NEAR);
    // zero balance: uw cleared, nothing to unwrap
    env::storage_remove(crate::upgrade::K_IN_FLIGHT);
    pending_cb(&mut c, ok_json(0), T0 + 10);
    assert!(unwraps().is_empty());
    assert_eq!(unwrap::pending(), 0);
}

/// W8 (gate refused) and W9 (the gate passed): a gated wrapping buy's settle is separate; a refusal
/// at the gate unwraps min(amount, wrapped) inline (its unspent swap gas pays it).
#[test]
fn u1_gated_refusal_unwraps() {
    let mut c = account();
    let gate = venues::tax::Gate {
        token: a("ribbit-2.nearlytrade.near"),
        dex: RHEA.into(),
        kind: venues::tax::TaxKind::Nearly,
        floor: U128(5),
        min_out: U128(5),
        native_out: U128(1),
        view_gas_tgas: 5,
        any_pair: false,
    };
    let call = venues::tax::GatedCall {
        receiver: a("wrap.near"),
        method: "ft_transfer_call".into(),
        args: "{}".into(),
        deposit: U128(1),
        gas: U64(150 * TGAS),
    };
    let mut s = SettleArgs {
        client_order_id: "o1".into(),
        amount: U128(NEAR),
        counted: U128(NEAR),
        fee: U128(NEAR / 100),
        day_start: U64(D0),
        order_id: None,
        relayer_week: None,
        relayer_counted: None,
        proof: Some("wrap".into()),
        relayer_gas: None,
        fee_bps: Some(100),
        native_trade: None,
        no_reduce: None,
        wrapped: Some(U128(NEAR)),
        wrap_separate: Some(true),
        fee_hop: None,
        fire_gas: None,
        mark: None,
        builder: None,
        unwrap_out: None,
        route: None,
        auto_unwrap: None,
    };
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .storage_usage(200_000)
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 5)
            .prepaid_gas(Gas::from_gas(
                (venues::tax::GAS_TAX_GATE_CB + 150 + GAS_CALLBACK + 10) * TGAS + unwrap::U1_GAS + MOCK
            ))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Successful(b"not a tax view".to_vec())],
    );
    c.on_tax_gate(s.clone(), gate.clone(), call.clone());
    assert_eq!(unwraps(), vec![(NEAR, GAS_NEAR_WITHDRAW * TGAS)], "W8: refused at the gate");
    // the gate passes: the swap, then a settle with U1's gas
    s.wrapped = Some(U128(NEAR / 2));
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .storage_usage(200_000)
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 6)
            .prepaid_gas(Gas::from_gas(
                (venues::tax::GAS_TAX_GATE_CB + 150 + GAS_CALLBACK + 10) * TGAS + unwrap::U1_GAS + MOCK
            ))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Failed],
    );
    c.on_tax_gate(s.clone(), gate.clone(), call.clone());
    assert!(unwraps().is_empty(), "passed: the swap goes first");
    let st = calls();
    let x = st.iter().find(|x| x.1 == "on_swap_settled").expect("the gated swap's settle");
    assert_eq!(x.4, GAS_CALLBACK * TGAS + unwrap::U1_GAS, "W9: the settle has U1's gas");
    assert_eq!(x.2["wrapped"], json!((NEAR / 2).to_string()));
    assert_eq!(x.2["wrap_separate"], json!(true));
}

/// W17 (§4 W2): an IntentsSwap's funding (`wrap.ft_transfer_call` to the verifier, its own
/// receipt after the wrap) that failed leaves the wrapped NEAR as wNEAR: its settle is separate and
/// unwraps min(amount, wrapped); a partial funding unwraps the part that came back.
#[test]
fn u1_intents_funding_refund_unwraps() {
    let mut c = account();
    let s = |w: u128| SettleArgs {
        client_order_id: "r9".into(),
        amount: U128(NEAR),
        counted: U128(NEAR),
        fee: U128(NEAR / 100),
        day_start: U64(D0),
        order_id: None,
        relayer_week: None,
        relayer_counted: None,
        proof: Some("wrap".into()),
        relayer_gas: None,
        fee_bps: Some(100),
        native_trade: None,
        no_reduce: None,
        wrapped: Some(U128(w)),
        wrap_separate: Some(true),
        fee_hop: None,
        fire_gas: None,
        mark: None,
        builder: None,
        unwrap_out: None,
        route: None,
        auto_unwrap: None,
    };
    for (result, want) in [
        (PromiseResult::Failed, vec![NEAR]),
        (ok_json(0), vec![NEAR]),
        (ok_json(NEAR / 4), vec![NEAR * 3 / 4]),
        (ok_json(NEAR), vec![]),
    ] {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .storage_usage(200_000)
                .account_balance(NearToken::from_yoctonear(20 * NEAR))
                .block_timestamp(T0 + 5)
                .prepaid_gas(Gas::from_gas(GAS_CALLBACK * TGAS + unwrap::U1_GAS + MOCK))
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![result],
        );
        c.on_route_funded("r9".into(), s(NEAR));
        let got: Vec<u128> = unwraps().into_iter().map(|x| x.0).collect();
        assert_eq!(got, want);
    }
}

/// U4 / U15: `migrate` never writes `uw` (absent = nothing pending) and keeps it through a hop from older code or
/// a same-version reinstall (1.6.0 never reads it: a round trip through it leaves it as it was).
#[test]
fn wp6_uw_survives_migrate() {
    for sv in [None, Some(160), Some(crate::upgrade::STATE_VERSION)] {
        let mut c = account();
        assert_eq!(trade(&mut c, vec![top_up(PLACH, OP_MAX)], T0 + 1), "ok");
        u1_settle(&mut c, ok_json(0), NEAR, false, GAS_CALLBACK);
        let p = unwrap::pending();
        env::state_write(&c);
        match sv {
            Some(v) => env::storage_write(crate::upgrade::K_STATE_VERSION, &v.to_le_bytes()),
            None => env::storage_remove(crate::upgrade::K_STATE_VERSION),
        };
        crate::upgrade::mark_in_flight(0);
        env::storage_remove(crate::upgrade::K_IN_FLIGHT);
        cx_gas(me().as_str(), None, 0, T0 + 2, 300, 20 * NEAR);
        let _ = TradingAccount::migrate();
        assert_eq!(unwrap::pending(), p, "{sv:?}");
        assert_eq!(p, NEAR);
    }
    let _c = new_account();
    assert_eq!(unwrap::pending(), 0, "absent = nothing pending");
}

/// §2a.1 more: a gated relayer buy (its output taxes transfers: the swap leaves in `on_tax_gate`, after the wrap
/// landed) carries `wrap_separate`, and the gate callback's budget carries U1's gas; a sell in an execute that
/// also wraps carries nothing (only a wNEAR-paid swap's refund is the wrapped NEAR).
#[test]
fn u1_gated_fire_is_separate_and_a_sell_never_wraps() {
    let mut c = account();
    device(T0 + 1);
    let token = "ribbit.nearlytrade.near";
    let id = c
        .place_order(
            a("wrap.near"),
            a(token),
            U128(NEAR / 10),
            U128(100),
            "{}".into(),
            U64(T0 + DAY),
            vec![a(RHEA)],
        )
        .0;
    let ops = vec![
        Op::NearDeposit { amount: U128(NEAR / 10) },
        Op::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a(RHEA),
            amount: U128(NEAR / 10),
            msg: rhea_msg("wrap.near", token, 200),
            // 140 (150 before C70-42 B2): the relayer's 300 still has U1's room (U1_GAS 30.18 -> 35.18, BURN_U1_CB 8)
            gas: U64(140 * TGAS),
        },
    ];
    assert_eq!(fire(&mut c, id, ops, true, T0 + 2), "ok");
    let cs = calls();
    let g = cs.iter().find(|x| x.1 == "on_tax_gate").expect("gated");
    assert_eq!(g.2["settle"]["wrapped"], json!((NEAR / 10).to_string()));
    assert_eq!(g.2["settle"]["wrap_separate"], json!(true));
    let base = (venues::tax::GAS_TAX_GATE_CB + 140 + GAS_CALLBACK + 2 * GAS_PER_ACTION) * TGAS;
    assert_eq!(g.4, base + unwrap::U1_GAS);
    // [NearDeposit, sell MEME -> wNEAR]: nothing wrapped for the settle
    let mut ops = sell(5);
    ops.insert(0, Op::NearDeposit { amount: U128(NEAR / 10) });
    assert_eq!(trade(&mut c, ops, T0 + 3), "ok");
    assert_eq!(settle_json().get("wrapped").cloned(), None);
}

/// `on_tax_gate`'s pass: the settle gets U1's gas only for a wrapping buy and only when the gate's receipt still has
/// it (else the settle records `uw`; never an over-attach that would fail the gate).
#[test]
fn u1_gate_pass_attaches_u1_only_with_room() {
    let mut c = account();
    let gate = venues::tax::Gate {
        token: a("ribbit-2.nearlytrade.near"),
        dex: RHEA.into(),
        kind: venues::tax::TaxKind::Nearly,
        floor: U128(5),
        min_out: U128(5),
        native_out: U128(1),
        view_gas_tgas: 5,
        any_pair: false,
    };
    let call = venues::tax::GatedCall {
        receiver: a("wrap.near"),
        method: "ft_transfer_call".into(),
        args: "{}".into(),
        deposit: U128(1),
        gas: U64(150 * TGAS),
    };
    let s = |w: Option<u128>| SettleArgs {
        client_order_id: "o1".into(),
        amount: U128(NEAR),
        counted: U128(NEAR),
        fee: U128(NEAR / 100),
        day_start: U64(D0),
        order_id: None,
        relayer_week: None,
        relayer_counted: None,
        proof: Some("wrap".into()),
        relayer_gas: None,
        fee_bps: Some(100),
        native_trade: None,
        no_reduce: None,
        wrapped: w.map(U128),
        wrap_separate: w.map(|_| true),
        fee_hop: None,
        fire_gas: None,
        mark: None,
        builder: None,
        unwrap_out: None,
        route: None,
        auto_unwrap: None,
    };
    let budget = (venues::tax::GAS_TAX_GATE_CB + 150 + GAS_CALLBACK + 2 * GAS_PER_ACTION) * TGAS + MOCK;
    // WP5b Q-E raised the gate's own budget 10 -> 15 for its 7.05 TGas worst burn; the mocked VM burns less than
    // that, so the no-room case takes the raise back off (on chain `budget` leaves ~34 TGas, under cb + U1 + 5)
    let no_room = budget - (venues::tax::GAS_TAX_GATE_CB - 10) * TGAS;
    for (w, prepaid, want) in [
        (Some(NEAR), budget + unwrap::U1_GAS, GAS_CALLBACK * TGAS + unwrap::U1_GAS),
        (Some(NEAR), no_room, GAS_CALLBACK * TGAS),
        (None, budget + unwrap::U1_GAS, GAS_CALLBACK * TGAS),
    ] {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .storage_usage(200_000)
                .account_balance(NearToken::from_yoctonear(20 * NEAR))
                .block_timestamp(T0 + 6)
                .prepaid_gas(Gas::from_gas(prepaid))
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![PromiseResult::Failed],
        );
        c.on_tax_gate(s(w), gate.clone(), call.clone());
        let cs = calls();
        let x = cs.iter().find(|x| x.1 == "on_swap_settled").expect("passed");
        assert_eq!(x.4, want, "{w:?} at {prepaid}");
    }
}

/// O-01: an edit that grows the order's storage keeps RESERVE (as `place_order`).
#[test]
fn o01_update_keeps_reserve() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + DAY, T0 + 1);
    let locked = 200_000u128 * env::storage_byte_cost().as_yoctonear();
    let mut u = upd(id, 1000);
    u.trigger_meta = Some("x".repeat(400));
    cx_gas(me().as_str(), None, 0, T0 + 2, 300, locked + RESERVE);
    assert_eq!(exec_at(&mut c, vec![Op::UpdateOrder(u.clone())], T0 + 2), "E_RESERVE");
    cx_gas(me().as_str(), None, 0, T0 + 3, 300, locked + RESERVE + NEAR / 100);
    assert_eq!(exec_at(&mut c, vec![Op::UpdateOrder(u)], T0 + 3), "ok");
}

/// B5 (CTO, 27 Nov): an edit's reserve check reads free liquid NEAR, escrowed route fees out of it, as every other
/// door does (`free_liquid`): the same growing edit as `o01_update_keeps_reserve`, with 0.01 N of slack over RESERVE,
/// is refused E_RESERVE while 0.01 N of route fees sit in escrow, and passes once the escrow is gone. Red before:
/// UpdateOrder read `liquid_balance()` alone.
#[test]
fn o01_update_keeps_escrow() {
    let mut c = account();
    let id = place(&mut c, "{}", T0 + DAY, T0 + 1);
    let locked = 200_000u128 * env::storage_byte_cost().as_yoctonear();
    let mut u = upd(id, 1000);
    u.trigger_meta = Some("x".repeat(400));
    crate::chain::escrow_add(NEAR / 100);
    cx_gas(me().as_str(), None, 0, T0 + 2, 300, locked + RESERVE + NEAR / 100);
    assert_eq!(exec_at(&mut c, vec![Op::UpdateOrder(u.clone())], T0 + 2), "E_RESERVE", "escrow is not free");
    crate::chain::escrow_sub(NEAR / 100);
    cx_gas(me().as_str(), None, 0, T0 + 3, 300, locked + RESERVE + NEAR / 100);
    assert_eq!(exec_at(&mut c, vec![Op::UpdateOrder(u)], T0 + 3), "ok");
}

/// B5b (CTO, 27 Nov 10:52Z: one bug class, every site): a new order's storage leaves RESERVE of free liquid NEAR,
/// escrowed route fees out of it (`free_liquid`). With 0.01 N of slack over RESERVE (an order's storage is under
/// 0.004 N) the place is refused E_RESERVE while 0.01 N sits in escrow and passes once it is gone. Red before:
/// `place_order` read `liquid_balance()` alone, so the escrow paid the order's storage.
#[test]
fn b5b_place_order_keeps_escrow() {
    let mut c = account();
    let locked = 200_000u128 * env::storage_byte_cost().as_yoctonear();
    let at = |c: &mut TradingAccount, now: u64| {
        cx_gas(me().as_str(), None, 0, now, 300, locked + RESERVE + NEAR / 100);
        outcome(|| {
            c.place_order(
                a(MEME),
                a("wrap.near"),
                U128(1000),
                U128(5),
                "{}".into(),
                U64(T0 + DAY),
                vec![a(DCL)],
            );
        })
    };
    crate::chain::escrow_add(NEAR / 100);
    assert_eq!(at(&mut c, T0 + 1), "E_RESERVE", "escrow is not free");
    crate::chain::escrow_sub(NEAR / 100);
    assert_eq!(at(&mut c, T0 + 2), "ok");
}

/// B5b: `withdraw_to_owner`'s non-wNEAR token path attaches MAX_STORAGE_DEPOSIT to the token's `storage_deposit`
/// and keeps RESERVE after it, of free liquid NEAR: at RESERVE + MAX_STORAGE_DEPOSIT + 0.01 N it is refused
/// E_RESERVE while 0.01 N sits in escrow, and sent once it is gone. Red before: the check read `liquid_balance()`
/// alone, so the escrow paid the deposit.
#[test]
fn b5b_withdraw_token_deposit_keeps_escrow() {
    let mut c = account();
    let locked = 200_000u128 * env::storage_byte_cost().as_yoctonear();
    let at = |c: &mut TradingAccount, now: u64| {
        cx_gas(me().as_str(), None, 0, now, 300, locked + RESERVE + MAX_STORAGE_DEPOSIT + NEAR / 100);
        outcome(|| c.withdraw_to_owner(Some(a("usdc.near")), U128(5)))
    };
    crate::chain::escrow_add(NEAR / 100);
    assert_eq!(at(&mut c, T0 + 1), "E_RESERVE", "escrow is not free");
    crate::chain::escrow_sub(NEAR / 100);
    assert_eq!(at(&mut c, T0 + 2), "ok");
}

/// P-01: only an exact-id entry tops up its own storage. A factory row (its venues are tokens one label under it)
/// is refused even when the config gives it a per-op value: a token is never a storage venue.
#[test]
fn p01_a_factory_row_never_tops_up() {
    let mut c =
        new_account_with(vec![Dex { id: a("factory.shardsmarket.near"), kind: DexKind::ShardsToken }]);
    owner(T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    allocated();
    with_records(|r| {
        let pc = r.pc.as_mut().unwrap();
        let mut s = VenueSpec::default_for(DexKind::ShardsToken, None);
        s.storage_top_up_op = U128(NEAR / 100);
        pc.atoms
            .push((ItemKey::new(S_VENUES, 0, "factory.shardsmarket.near"), Val::Venue(Some(Box::new(s)))));
    });
    for v in ["l000001.factory.shardsmarket.near", "factory.shardsmarket.near"] {
        assert_eq!(trade(&mut c, vec![top_up(v, NEAR / 100)], T0 + 1), "E_BAD_DEX", "{v}");
    }
}

fn new_account_with(extra: Vec<Dex>) -> TradingAccount {
    cx_gas("tt.near", None, 0, T0, 300, NEAR);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    cx_gas("tt.near", None, 0, T0, 300, NEAR);
    let mut dexes = vec![
        Dex { id: a(RHEA), kind: DexKind::RheaClassic },
        Dex { id: a(DCL), kind: DexKind::RheaDcl },
        Dex { id: a(PLACH), kind: DexKind::Plach },
    ];
    dexes.extend(extra);
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        dexes,
        a("wrap.near"),
        None,
        None,
        None,
    )
}

// ======================= the coordinator's real-time decisions (ta-170-time-rules.md, c760d16a) =======================

fn try_place(c: &mut TradingAccount, expires: u64, now: u64) -> String {
    device(now);
    outcome(|| {
        c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), U64(expires), vec![a(DCL)]);
    })
}

/// T15 removed: an order expires whenever its owner says, any time after now, or never (`u64::MAX`), at placement
/// and through `UpdateOrder`; storage stays bounded by the open-order count (`max_open_orders`). The retired
/// `max_order_ttl_days` limit is no longer a config item (`unknown_limit`) nor listed. Red before: E_EXPIRY_TOO_FAR
/// past 90 days.
#[test]
fn t15_an_order_expires_whenever_its_owner_says() {
    let mut c = account();
    for exp in [T0 + 91 * DAY, T0 + 3_650 * DAY, u64::MAX] {
        assert_eq!(try_place(&mut c, exp, T0 + 1), "ok", "{exp}");
    }
    assert_eq!(try_place(&mut c, T0 + 2, T0 + 2), "E_EXPIRED", "now or before: never");
    let id = c.get_orders()[0].id.0;
    let mut u = upd(id, 1000);
    u.expires_at_ns = Some(U64(u64::MAX));
    assert_eq!(update(&mut c, u, T0 + 3), "ok");
    assert_eq!(c.get_order(U64(id)).unwrap().expires_at_ns.0, u64::MAX);
    assert!(c.get_limits().iter().all(|l| l.name != "max_order_ttl_days"));
    // neither the old name nor the retired slot's own name is a config item (mutant T1)
    let raw = super::v170_config::cfg(
        9,
        json!({"limits": {"max_order_ttl_days": "120", "retired_max_order_ttl_days": "0"}}),
        json!([]),
    );
    super::v170_config::sync_at(&mut c, &raw, 10 * NEAR, T0 + 4);
    let d = super::v170_config::synced();
    for n in ["limits:max_order_ttl_days", "limits:retired_max_order_ttl_days"] {
        assert_eq!(super::v170_config::refused(&d, n).as_deref(), Some("unknown_limit"), "{n}");
    }
}

/// P7 removed: no daily window on `VenueStorageDeposit`. Each top-up is bounded by the entry's per-op value (the
/// most one execute's registrations can need: `storage_top_up_op`, 0.0125 N for Plach), counted as spend (the
/// owner's caps), and nothing else; a sixth top-up in a day goes through. Red before: E_VENUE_STORAGE_CAP past
/// 0.05 N a day.
#[test]
fn p07_no_daily_window_on_top_ups() {
    let mut c = account();
    for i in 0..6 {
        assert_eq!(trade(&mut c, vec![top_up(PLACH, OP_MAX)], T0 + 1 + i), "ok", "top-up {i}");
    }
    assert_eq!(
        trade(&mut c, vec![top_up(PLACH, OP_MAX + TOPUP_UNIT)], T0 + 10),
        "E_BAD_OP",
        "the per-op cap"
    );
    let ops =
        vec![top_up(PLACH, OP_MAX), top_up(PLACH, OP_MAX), top_up(PLACH, OP_MAX), top_up(PLACH, OP_MAX)];
    assert_eq!(trade(&mut c, ops, T0 + 11), "ok", "MAX_OPS of them in one execute");
}

// ======================= C70-58: the marks end at the settle =======================

/// C70-58, U1 inline: the settle schedules the unwrap, so the mark stays until `on_refund_unwrapped`; no room for the
/// unwrap (the refund recorded in `uw`): nothing more is scheduled and the settle ends it.
#[test]
fn c70_58_u1_ends_at_the_report_or_at_the_settle() {
    let mut c = account();
    let x = NEAR / 10;
    assert_eq!(trade(&mut c, buy(x), T0 + 1), "ok");
    let v = settle_json();
    assert!(crate::upgrade::in_flight());
    cb_settle(&mut c, &v, ok_json(0), 300);
    assert!(!unwraps().is_empty());
    assert!(crate::upgrade::in_flight(), "the unwrap is out");
    let (m, r) = calls().into_iter().find(|x| x.1 == "on_refund_unwrapped").map(|x| (x.1, x.2)).unwrap();
    cb_settle_ctx(PromiseResult::Successful(vec![]), 30);
    super::v170_deliver::deliver(&mut c, &m, &r);
    assert!(!crate::upgrade::in_flight(), "ended at the report");
    // no room: 168 + GAS_OVERHEAD 28 + GAS_CALLBACK prepaid at the execute, the settle holds only its GAS_CALLBACK
    cx_gas(
        me().as_str(),
        None,
        0,
        T0 + 5,
        168 + crate::policy::GAS_OVERHEAD / TGAS + GAS_CALLBACK,
        20 * NEAR,
    );
    assert_eq!(exec_at(&mut c, buy(x), T0 + 5), "ok");
    let v = settle_json();
    cb_settle(&mut c, &v, ok_json(0), GAS_CALLBACK);
    assert!(unwraps().is_empty(), "recorded, not sent");
    assert!(unwrap::pending() > 0);
    assert!(!crate::upgrade::in_flight(), "the settle ended it");
}

/// C70-58: a venue top-up's report is a callback of the execute: live until it lands, with or without a swap beside it.
#[test]
fn c70_58_a_top_up_report_holds_until_it_lands() {
    let mut c = account();
    assert_eq!(trade(&mut c, vec![top_up(PLACH, NEAR / 100)], T0 + 1), "ok");
    assert!(crate::upgrade::in_flight(), "the report is out");
    let cs = calls();
    let r = cs.iter().find(|x| x.1 == "on_venue_storage").unwrap();
    cb_settle_ctx(PromiseResult::Successful(vec![]), 30);
    super::v170_deliver::deliver(&mut c, "on_venue_storage", &r.2);
    assert!(!crate::upgrade::in_flight(), "it landed");
    // beside a swap: both must land
    let mut ops = vec![top_up(PLACH, NEAR / 100)];
    ops.extend(buy(NEAR / 10));
    assert_eq!(trade(&mut c, ops, T0 + 2), "ok");
    let cs = calls();
    let r = cs.iter().find(|x| x.1 == "on_venue_storage").unwrap().2.clone();
    let v = settle_json();
    cb_settle(&mut c, &v, ok_json(NEAR / 10), 300);
    assert!(crate::upgrade::in_flight(), "the report has not landed");
    cb_settle_ctx(PromiseResult::Failed, 30);
    super::v170_deliver::deliver(&mut c, "on_venue_storage", &r);
    assert!(!crate::upgrade::in_flight(), "both landed");
}

fn cb_settle_ctx(result: PromiseResult, tgas: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .storage_usage(200_000)
            .account_balance(NearToken::from_yoctonear(20 * NEAR))
            .block_timestamp(T0 + 5)
            .prepaid_gas(Gas::from_tgas(tgas))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
}

/// The settle `run` scheduled (its JSON), delivered at `tgas` prepaid.
fn cb_settle(c: &mut TradingAccount, v: &Value, result: PromiseResult, tgas: u64) {
    cb_settle_ctx(result, tgas);
    super::v170_deliver::deliver(c, "on_swap_settled", v);
}
