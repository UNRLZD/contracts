//! v1.7.0 WP2, routes (docs/contracts/ta-final-plan.md §2.1 A-02, A-03, A-09, A-10, §2.5 W-02, §2.10
//! X-12, §5.3 `IntentsPull` m14; checklists docs/money-flows/wnear-unwrap-u1-u3.md §2b, §3 V1-V12):
//! the synchronous rules, through the real entry points and callbacks (`deliver`). Rows that turn on
//! a promise, gas or the protocol's log limit have their sandbox test too
//! (contracts/tests/tests/v170_routes.rs; contracts/audit-evidence/v170/wp2/0-checklist-map.txt).
use super::v170_config::events;
use super::v170_deliver::deliver;
use super::v170_frozen::*;
use super::*;
use crate::chain::exec::IntentsPull;
use crate::chain::TGAS;
use crate::chain::*;
use crate::platform::model::*;
use crate::platform::records::*;
use ed25519_dalek::{Signer, SigningKey};
use near_sdk::serde_json::{self, json, Value};

const H: u64 = 3_600 * NS_PER_SEC;
const FEE: u128 = NEAR / 100;
const BIG: u128 = 100 * NEAR;

fn rctx(pred: &str, pk: Option<PublicKey>, deposit: u128, now: u64, gas_tgas: u64) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(BIG))
        .block_timestamp(now)
        .block_height(1_000)
        .storage_usage(1_000_000)
        .prepaid_gas(Gas::from_tgas(gas_tgas));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    testing_env!(b.build());
}

fn rcb(result: PromiseResult, now: u64) {
    rcb_by(result, now, None);
}

/// A callback of a fire signed by `pk` (a callback keeps its transaction's signer key: WP1's m14
/// count reads it there).
fn rcb_by(result: PromiseResult, now: u64, pk: Option<PublicKey>) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(BIG))
        .block_timestamp(now)
        .block_height(1_001)
        .storage_usage(1_000_000)
        .prepaid_gas(Gas::from_tgas(300));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    testing_env!(
        b.build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result]
    );
}

fn pull(t: &str, x: u128) -> IntentsPull {
    IntentsPull { token: a(t), amount: U128(x) }
}

/// A route as `dispatch_intents` / `on_chain_funded` write it, funded at T0 (cont deadline +10 min,
/// quote deadline `qdl` after T0).
fn route(kind: RouteKind, qdl: u64) -> Route {
    Route {
        kind,
        q: a(Q),
        origin: if kind == RouteKind::IntentsBuy { a("wrap.near") } else { a(Q) },
        deposit_address: "addr".into(),
        funded: U128(NEAR),
        quote_amount: U128(NEAR),
        q_min: U128(if kind == RouteKind::IntentsBuy { 990 } else { NEAR / 2 }),
        q_quoted: U128(if kind == RouteKind::IntentsBuy { 1_000 } else { NEAR / 2 }),
        slippage_bps: 100,
        fee_escrow: U128(if kind == RouteKind::IntentsBuy { FEE } else { 0 }),
        cont: (kind == RouteKind::IntentsBuy).then(|| ContTerms {
            token_out: a(OUT),
            dexes: vec![a(DCL)],
            min_final: U128(50),
        }),
        cont_deadline_ns: U64(T0 + 600 * NS_PER_SEC),
        quote_deadline_ns: U64(T0 + qdl),
        credited: U128(0),
        spent: U128(0),
        state: RouteState::Funded,
        cont_id: U64(0),
        pending: false,
        pending_height: U64(0),
    }
}

/// Stores `r` under `id` with its escrow and continuation id (written directly: the index cap is
/// an entry rule, so a 1.6.0 account can hold any number). W20: an in-flight route's `rp` entry too (the
/// `Flight` borsh, as `save_route` and `migrate_routes` keep it), last, as its `ri` entry.
fn stored(id: &str, r: Route) -> u64 {
    let cid = new_cont(id);
    let mut r = r;
    r.cont_id = U64(cid);
    escrow_add(r.fee_escrow.0);
    let mut idx = route_index();
    idx.push(id.into());
    env::storage_write(b"ri", &near_sdk::borsh::to_vec(&idx).unwrap());
    if matches!(r.state, RouteState::Funded | RouteState::Pulled) {
        let mut fl: Vec<(String, u64, Option<u64>)> =
            env::storage_read(b"rp").map(|b| near_sdk::borsh::from_slice(&b).unwrap()).unwrap_or_default();
        let until = if r.state == RouteState::Funded && !r.pending { r.expires_at() } else { u64::MAX };
        fl.push((id.into(), until, r.pending.then_some(r.pending_height.0)));
        env::storage_write(b"rp", &near_sdk::borsh::to_vec(&fl).unwrap());
    }
    env::storage_write(&[b"rt".as_slice(), id.as_bytes()].concat(), &near_sdk::borsh::to_vec(&r).unwrap());
    cid
}

fn logs_named(name: &str) -> usize {
    events(name).len()
}

fn fee_transfers() -> u128 {
    get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id.as_str() == "fees.near")
        .flat_map(|r| r.actions.iter())
        .map(|x| match x {
            MockAction::Transfer { deposit, .. } => deposit.as_yoctonear(),
            _ => 0,
        })
        .sum()
}

/// A device (the account's own default key) context.
fn device(now: u64) {
    rctx(me().as_str(), None, 0, now, 300);
}

fn relayer(now: u64, gas_tgas: u64) {
    rctx(me().as_str(), Some(auto_pk()), 0, now, gas_tgas);
}

fn owner(now: u64) {
    rctx("owner.near", None, 1, now, 300);
}

/// The 1Click signing key installed as the owner's config; returns it.
fn oneclick(c: &mut TradingAccount) -> SigningKey {
    let sk = SigningKey::from_bytes(&[7u8; 32]);
    let pk = format!("ed25519:{}", near_sdk::bs58::encode(sk.verifying_key().to_bytes()).into_string());
    owner(T0);
    c.owner_set_oneclick_config(vec![pk], 300, None, None);
    sk
}

fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn iso(ns: u64) -> String {
    let s = ns / NS_PER_SEC;
    let (y, m, d) = civil((s / 86_400) as i64);
    let r = s % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", r / 3600, r % 3600 / 60, r % 60)
}

fn stable(m: &serde_json::Map<String, Value>) -> String {
    let mut ks: Vec<&String> = m.keys().collect();
    ks.sort();
    let body: Vec<String> =
        ks.iter().map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), m[*k])).collect();
    format!("{{{}}}", body.join(","))
}

/// An IntentsSwap (buy wNEAR -> Q) signed by `sk`, issued at `issued`, deadline `deadline`, to
/// deposit address `addr` (64 hex).
fn swap_op(sk: &SigningKey, issued: u64, deadline: u64, addr: &str, amount: u128) -> Op {
    let quote = json!({
        "dry": false, "swapType": "EXACT_INPUT", "depositType": "INTENTS",
        "originAsset": "nep141:wrap.near", "destinationAsset": format!("nep141:{Q}"),
        "amount": amount.to_string(), "amountIn": amount.to_string(),
        "refundTo": me(), "refundType": "INTENTS", "recipient": me(), "recipientType": "INTENTS",
        "slippageTolerance": 100, "minAmountOut": "990", "amountOut": "1000",
        "amountInUsd": "5.00", "amountOutUsd": "4.97",
        "deadline": iso(deadline), "timestamp": iso(issued),
        "depositAddress": addr, "depositMemo": null, "customRecipientMsg": null});
    let s = stable(quote.as_object().unwrap());
    let msg = crate::intents::signed_message(s.as_bytes());
    let sig = format!("ed25519:{}", near_sdk::bs58::encode(sk.sign(msg.as_bytes()).to_bytes()).into_string());
    Op::IntentsSwap(IntentsSwap {
        signed_quote: s,
        signature: sig,
        q: a(Q),
        cont: ContTerms { token_out: a(OUT), dexes: vec![a(DCL)], min_final: U128(50) },
        cont_deadline_ns: U64(issued + 600 * NS_PER_SEC),
    })
}

fn addr(i: u64) -> String {
    format!("{:064x}", i + 1)
}

fn exec_at(c: &mut TradingAccount, ops: Vec<Op>, id: &str, now: u64) -> String {
    // a 1.7.0 Chain is sized on the transaction's 1,000 TGas (CTO 8 Nov): a 1Click sell Chain's need is past 300
    // since CTO 25 Nov 13:38Z (layout 11.1); the other executes keep the device's 300
    if ops.iter().any(|o| matches!(o, Op::Chain(_))) {
        rctx(me().as_str(), None, 0, now, crate::tests::MOCK_PREPAID_TGAS);
    } else {
        device(now);
    }
    outcome(|| {
        c.execute(crate::tests::out_regs(c, None, ops), id.into(), U64(now + 60 * NS_PER_SEC), U128(2 * NEAR))
    })
}

/// The day's gas tally (yocto) as `get_day` shows it.
fn day_gas(c: &TradingAccount) -> u128 {
    c.get_day().gas_spent_yocto.0
}

/// A Chain MEME -> Q (DCL) -> NEAR through a 1Click FLEX quote signed by `sk` at `now` (deposit
/// address `addr(i)`).
fn sell_chain(sk: &SigningKey, now: u64, i: u64) -> Chain {
    let quote = json!({
        "dry": false, "swapType": "FLEX_INPUT", "depositType": "INTENTS",
        "originAsset": format!("nep141:{Q}"), "destinationAsset": "nep141:wrap.near",
        "amount": "110", "amountIn": "110", "minAmountIn": "100",
        "refundTo": me(), "refundType": "INTENTS", "recipient": me(), "recipientType": "INTENTS",
        "slippageTolerance": 100, "minAmountOut": "60", "amountOut": "70",
        "amountInUsd": "5.00", "amountOutUsd": "4.97",
        "deadline": iso(now + 10 * H), "timestamp": iso(now),
        "depositAddress": addr(i), "depositMemo": null, "customRecipientMsg": null});
    let s = stable(quote.as_object().unwrap());
    let msg = crate::intents::signed_message(s.as_bytes());
    let sig = format!("ed25519:{}", near_sdk::bs58::encode(sk.sign(msg.as_bytes()).to_bytes()).into_string());
    Chain {
        leg1: ChainLeg::FtTransferCall {
            token: a(MEME),
            receiver_id: a(DCL),
            amount: U128(1_000),
            msg: dcl_msg(&format!("{MEME}|{Q}|2000"), Q, 100),
            gas: U64(80 * TGAS),
        },
        leg2: ChainLeg::IntentsFund { signed_quote: s, signature: sig },
        q: a(Q),
        min_mid: U128(100),
        max_mid: U128(110),
        min_final: U128(50),
    }
}

// ======================= A-02: the bounded sweep and the listing cap =======================

/// A-02 (UNR-C-15): 216 listed expired routes (zero-escrow sells and escrowed buys). A sweep closes
/// at most `sweep_batch` (32) per call, oldest first, with ONE `routes_expired` event (the receipt
/// limit is 100 logs), writes the trimmed index and pays the batch's escrow in one transfer; the
/// calls together close every route exactly once. 1.6.0 closed them all in one call, one log each.
#[test]
fn a02_sweep_closes_at_most_the_batch_with_one_event() {
    let _c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..200 {
        stored(&format!("s{i:03}"), route(RouteKind::IntentsSell, H));
    }
    for i in 0..16 {
        stored(&format!("b{i:03}"), route(RouteKind::IntentsBuy, H));
    }
    let past = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    let mut closed = vec![];
    for call in 0..7 {
        rctx("x.near", None, 0, past, 300);
        expire_routes(&a("fees.near"), 32, 0);
        let logs = get_logs();
        assert_eq!(logs.len(), 1, "one event per call: {logs:?}");
        let e = &events("routes_expired")[0];
        let ids: Vec<String> =
            e["ids"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().into()).collect();
        let want = if call < 6 { 32 } else { 216 - 6 * 32 };
        assert_eq!((e["count"].as_u64(), ids.len()), (Some(want as u64), want), "call {call}");
        assert_eq!(e["remaining"].as_u64(), Some((216 - closed.len() - want) as u64), "call {call}");
        assert_eq!(route_index().len(), 216 - closed.len() - want);
        closed.extend(ids);
    }
    assert_eq!(closed.len(), 216);
    closed.sort();
    closed.dedup();
    assert_eq!(closed.len(), 216, "each closed once");
    assert_eq!(escrow_total(), 0);
    // nothing left: no event
    rctx("x.near", None, 0, past, 300);
    expire_routes(&a("fees.near"), 32, 0);
    assert!(get_logs().is_empty());
}

/// A-02: the buys' escrow in the last batch: paid in one transfer, counted in `fee_paid_total`.
#[test]
fn a02_sweep_pays_the_batch_escrow_once() {
    let _c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let mut first = 0;
    for i in 0..40 {
        let cid = stored(&format!("b{i:03}"), route(RouteKind::IntentsBuy, H));
        if i == 0 {
            first = cid;
        }
    }
    // a no-op count on the oldest route goes with it (WP0: in its continuation's `rf` record)
    crate::fires::Rf { fires: 3, ..Default::default() }.save(first);
    let past = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    rctx("x.near", None, 0, past, 300);
    expire_routes(&a("fees.near"), 32, 0);
    assert!(crate::fires::Rf::view(first).is_none());
    assert_eq!(fee_transfers(), 32 * FEE);
    assert_eq!(events("routes_expired")[0]["fee_paid_total"], (32 * FEE).to_string());
    assert_eq!(escrow_total(), 8 * FEE, "the rest stays escrowed until its sweep");
    rctx("x.near", None, 0, past, 300);
    expire_routes(&a("fees.near"), 32, 0);
    assert_eq!(fee_transfers(), 8 * FEE);
    assert_eq!(escrow_total(), 0);
}

/// A-02: with 1,000 listed expired routes every door that sweeps works (1.6.0: NumberOfLogsExceeded
/// in each, for good): the device's intents pull, the owner's, a native withdraw, a continuation
/// of a live route, an execute while escrow is held, `sweep_routes`. Each closes one batch.
#[test]
fn a02_every_door_works_with_1000_expired_routes() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    // 300 (> 100 logs for 1.6.0's per-route events); the sandbox row runs 1,000 (the mocked VM's gas
    // for a read is not the protocol's)
    for i in 0..300 {
        stored(&format!("s{i:04}"), route(RouteKind::IntentsSell, H));
    }
    stored("b-escrow", route(RouteKind::IntentsBuy, H));
    let past = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    // a live route (funded later) for the continuation door
    // past its continuation deadline (a pull-to-hold), not expired
    let mut live = route(RouteKind::IntentsBuy, H);
    live.cont_deadline_ns = U64(past - 1);
    live.quote_deadline_ns = U64(past + 900 * NS_PER_SEC);
    let live_c = stored("live", live);
    let mut left = 302;
    let mut door = |name: &str, f: &mut dyn FnMut(&mut TradingAccount) -> String, c: &mut TradingAccount| {
        let r = f(c);
        assert_eq!(r, "ok", "{name}");
        assert!(get_logs().len() <= 100, "{name}: {} logs", get_logs().len());
        let n = events("routes_expired").first().map_or(0, |e| e["count"].as_u64().unwrap());
        assert!(n > 0 && n <= 32, "{name}: closed {n}");
        left -= n as usize;
        assert_eq!(route_index().len(), left, "{name}");
    };
    door(
        "device withdraw_from_intents",
        &mut |c| {
            device(past);
            outcome(|| c.withdraw_from_intents(a("usdc.near"), U128(1)))
        },
        &mut c,
    );
    door(
        "owner_withdraw_from_intents",
        &mut |c| {
            owner(past);
            outcome(|| c.owner_withdraw_from_intents(a("usdc.near"), U128(1), None))
        },
        &mut c,
    );
    door(
        "owner_withdraw (NEAR)",
        &mut |c| {
            owner(past);
            outcome(|| c.owner_withdraw(None, U128(1), a("owner.near")))
        },
        &mut c,
    );
    door(
        "continuation of a live route",
        &mut |c| {
            relayer(past, 300);
            outcome(|| {
                c.execute_order(
                    U64(live_c),
                    vec![Op::IntentsPull(pull(Q, 1_000))],
                    None,
                    crate::tests::rev(U64(live_c)),
                )
            })
        },
        &mut c,
    );
    door(
        "sweep_routes (anyone)",
        &mut |c| {
            rctx("stranger.near", None, 0, past, 300);
            outcome(|| c.sweep_routes())
        },
        &mut c,
    );
    assert!(escrow_total() == 0 || route_index().iter().any(|i| i == "b-escrow"));
}

/// A-02: a new intents route needs room under `max_listed_routes` (64, expired-unswept routes
/// included). 1.6.0 listed it (expired routes took no slot), so the index grew without bound.
/// W20 (CTO 25 Nov 13:38Z): the op closes the expired routes its room needs (oldest first), past the
/// sweep's batch when it needs more: with 100 expired routes listed, the first IntentsSwap closes the
/// 37 over the cap in its one event and lists (64). At the base it closed the batch (32), was refused
/// (68 listed, E_ROUTES_FULL), and only the next execute listed.
#[test]
fn a02_a_new_route_sweeps_first_then_needs_room() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..100 {
        stored(&format!("s{i:03}"), route(RouteKind::IntentsSell, H));
    }
    let now = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    let op = |i| swap_op(&sk, now, now + 10 * H, &addr(i), NEAR);
    let r = exec_at(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, op(1)], "new-1", now);
    assert_eq!(r, "ok");
    let e = events("routes_expired");
    assert_eq!((e.len(), e[0]["count"].as_u64()), (1, Some(37)), "one event");
    assert_eq!(route_index().len(), 64);
    assert_eq!(route_index()[0], "s037", "the oldest 37 closed");
    assert_eq!(c.get_route("new-1".into()).unwrap().state, RouteState::Funded);
}

/// A-02: a Chain whose leg 2 funds 1Click sweeps first too (no escrow is held, so only the new
/// route makes its execute sweep): 70 expired zero-escrow routes listed, the sweep closes 32 and
/// the Chain lists under the cap.
#[test]
fn a02_a_1click_chain_sweeps_first() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..70 {
        stored(&format!("s{i:03}"), route(RouteKind::IntentsSell, H));
    }
    assert_eq!(escrow_total(), 0);
    let now = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    let r = exec_at(&mut c, vec![Op::Chain(Box::new(sell_chain(&sk, now, 41)))], "ch-s", now);
    assert_eq!(r, "ok");
    assert_eq!(events("routes_expired")[0]["count"], 32);
    assert_eq!(route_index().len(), 38);
}

/// A-02: the cap counts listed routes, not only expired ones: at 64 listed (none expired) a new
/// route is refused; a Chain whose leg 2 funds 1Click is refused at its execute too, before leg 1
/// moves anything.
#[test]
fn a02_the_listing_cap_refuses_a_1click_chain_at_its_execute() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..64 {
        stored(
            &format!("h{i:03}"),
            Route { state: RouteState::Held, ..route(RouteKind::IntentsSell, 100 * H) },
        );
    }
    let ch = sell_chain(&sk, T0 + 1, 9);
    let r = exec_at(&mut c, vec![Op::Chain(Box::new(ch))], "ch-1", T0 + 1);
    assert_eq!(r, "E_ROUTES_FULL");
    assert!(get_created_receipts().is_empty(), "nothing scheduled");
}

/// A-02: `on_chain_mid` re-checks the cap before it funds a 1Click quote (no sweep in a callback): a
/// route listed since the execute fills the index, so the Chain holds its Q (`route_held`, reason
/// `routes_full`) and funds nothing.
#[test]
fn a02_on_chain_mid_holds_when_the_listing_is_full() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    // Held routes: they take no in-flight slot (16), so only the listing cap can refuse
    for i in 0..64 {
        stored(
            &format!("h{i:03}"),
            Route { state: RouteState::Held, ..route(RouteKind::IntentsSell, 100 * H) },
        );
    }
    assert!(route_slot_free());
    let st = json!({
        "settle": {"client_order_id": "ch-2", "amount": "1000", "counted": "0", "fee": "0",
            "day_start": D0.to_string(), "proof": "token", "fee_bps": 100},
        "chain": {"leg1": {"FtTransferCall": {"token": MEME, "receiver_id": DCL, "amount": "1000",
                "msg": dcl_msg(&format!("{MEME}|{Q}|2000"), Q, 100), "gas": (80 * TGAS).to_string()}},
            "leg2": {"IntentsFund": {"signed_quote": "{}", "signature": "x"}},
            "q": Q, "min_mid": "100", "max_mid": "110", "min_final": "50"},
        "rid": "ch-2", "before": "0", "used1": "1000", "charged": "0"});
    lock(Q, "ch-2");
    rcb(ok_str(105), T0 + 2);
    deliver(&mut c, "on_chain_mid", &json!({"st": st}));
    let held = events("route_held");
    assert_eq!((held.len(), held[0]["reason"].as_str()), (1, Some("routes_full")), "{:?}", get_logs());
    assert!(!sent("zec.omft.near", Some("ft_transfer_call")), "nothing funded");
}

/// A-02: `max_listed_routes` is config (a limit, grandfathered): lowered by a restriction to its floor
/// (48), a new route is refused at 48 listed.
#[test]
fn a02_a_lowered_listing_cap_applies() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    records(|r| r.px.get_or_insert_with(|| Px::empty(0)).limits[L_MAX_LISTED_ROUTES] = 48);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..48 {
        stored(
            &format!("h{i:03}"),
            Route { state: RouteState::Held, ..route(RouteKind::IntentsSell, 100 * H) },
        );
    }
    let r = exec_at(&mut c, vec![Op::Chain(Box::new(sell_chain(&sk, T0 + 1, 11)))], "ch-48", T0 + 1);
    assert_eq!(r, "E_ROUTES_FULL");
}

// ======================= W20: the gas-metered sweep (queue-contract WP5b, CTO 25 Nov 13:38Z) =======================

/// The gas left of this context's prepaid gas.
fn gas_left() -> u64 {
    env::prepaid_gas().as_gas() - env::used_gas().as_gas()
}

/// W20 (ruling 2): the sweep closes only on gas beyond `keep`, checked before each close. With none beyond it, it
/// closes nothing and writes nothing (no event; `ri`, `rp` and the escrow as they were). With room for 5 closes
/// beyond it (the mocked VM burns less than ROUTE_CLOSE_GAS a close, so more fit), it closes the oldest listed first
/// and leaves `keep` whole; `remaining` counts the expired routes it left. Uncapped, the batch bounds it. Red at the
/// base: `expire_routes(fee, batch)` took no `keep` and closed its batch whatever the gas (doesn't compile here).
#[test]
fn w20_sweep_takes_only_the_gas_beyond_keep() {
    let _c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..100 {
        stored(&format!("b{i:03}"), route(RouteKind::IntentsBuy, H));
    }
    let past = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    rctx("x.near", None, 0, past, 300);
    let before = (route_index(), escrow_total(), env::storage_read(b"rp"));
    let keep = gas_left();
    assert_eq!(expire_routes(&a("fees.near"), 64, keep), 0);
    assert!(get_logs().is_empty(), "{:?}", get_logs());
    assert_eq!((route_index(), escrow_total(), env::storage_read(b"rp")), before, "nothing written");
    let keep = gas_left() - SWEEP_TAIL_GAS - 5 * ROUTE_CLOSE_GAS;
    let n = expire_routes(&a("fees.near"), 100, keep);
    assert!(gas_left() >= keep, "the sweep took gas `keep` held: {} < {keep}", gas_left());
    assert!((3..100).contains(&n), "closed {n}");
    let e = &events("routes_expired")[0];
    assert_eq!((e["count"].as_u64(), e["remaining"].as_u64()), (Some(n as u64), Some(100 - n as u64)));
    let want: Vec<String> = (n..100).map(|i| format!("b{i:03}")).collect();
    assert_eq!(route_index(), want, "the oldest {n} closed");
    assert_eq!(escrow_total(), (100 - n as u128) * FEE);
    assert_eq!(fee_transfers(), n as u128 * FEE, "one transfer of what it closed");
    rctx("x.near", None, 0, past, 300);
    assert_eq!(expire_routes(&a("fees.near"), 64, 0), (100 - n).min(64), "the batch bounds it");
    assert_eq!(route_index().len(), 100 - n - (100 - n).min(64));
}

/// W20 (ruling 1): the sweep finds its candidates in `rp` and loads only the routes it closes: a live Funded route
/// and a Held one listed before and between the expired ones, their records unreadable (F2: a load fails E_STATE),
/// are never read; the two expired ones close, oldest first. Red at the base: its `ri` walk loaded `live` (E_STATE).
#[test]
fn w20_sweep_loads_only_the_routes_it_closes() {
    let _c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    stored("live", route(RouteKind::IntentsBuy, 100 * H));
    stored("e1", route(RouteKind::IntentsBuy, H));
    stored("held", Route { state: RouteState::Held, ..route(RouteKind::IntentsSell, 100 * H) });
    stored("e2", route(RouteKind::IntentsSell, H));
    for id in ["live", "held"] {
        env::storage_write(&[b"rt".as_slice(), id.as_bytes()].concat(), &[0xff]);
    }
    rctx("x.near", None, 0, T0 + H + ROUTE_EXPIRY_GRACE_NS + 1, 300);
    assert_eq!(expired_listed(), 2);
    assert_eq!(outcome(|| assert_eq!(expire_routes(&a("fees.near"), 32, 0), 2)), "ok");
    let e = events("routes_expired");
    let ids: Vec<&str> = e[0]["ids"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    assert_eq!(ids, ["e1", "e2"]);
    assert_eq!(route_index(), ["live", "held"]);
    assert_eq!(expired_listed(), 0);
}

/// One run of W20 row 2: 8 expired escrowed buys listed before a live route, whose relayer pull-to-hold fires with
/// `fire_tgas`; then anyone's `sweep_routes`. Returns what the fire closed, the fees paid in both calls, the escrow
/// after, and the 8 routes' states.
fn w20_fire_then_sweep(fire_tgas: u64) -> (u64, u128, u128, Vec<RouteState>) {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..8 {
        stored(&format!("b{i}"), route(RouteKind::IntentsBuy, H));
    }
    let past = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    // past its continuation deadline (a pull-to-hold), not expired
    let mut live = route(RouteKind::IntentsBuy, H);
    live.cont_deadline_ns = U64(past - 1);
    live.quote_deadline_ns = U64(past + 900 * NS_PER_SEC);
    let cid = stored("live", live);
    relayer(past, fire_tgas);
    let r = outcome(|| {
        c.execute_order(U64(cid), vec![Op::IntentsPull(pull(Q, 1_000))], None, crate::tests::rev(U64(cid)))
    });
    assert_eq!(r, "ok", "the fire at {fire_tgas} TGas");
    assert!(c.get_route("live".into()).unwrap().pending, "its pull is in flight");
    let in_fire = events("routes_expired").first().map_or(0, |e| e["count"].as_u64().unwrap());
    let mut paid = fee_transfers();
    rctx("stranger.near", None, 0, past, 300);
    c.sweep_routes();
    paid += fee_transfers();
    let states = (0..8).map(|i| c.get_route(format!("b{i}")).unwrap().state).collect();
    (in_fire, paid, escrow_total(), states)
}

/// W20 (ruling rows 2 and 4): a relayer pull-to-hold attached exactly as the executor sizes it (its 72 TGas +
/// GAS_OVERHEAD, 108 at 28) closes none of the 8 expired routes and lands; a later `sweep_routes` (anyone, its own gas)
/// closes them. The same fire at 300 TGas (the relayer with its own attach) closes all 8 itself. Fees paid, the
/// escrow left (the live route's) and the routes' states are equal either way. Red at the base: the sweep ran first
/// with no `keep`, so the exact fire closed all 8 too (in_fire 8; on chain at 64 it reverted: the sandbox row).
#[test]
fn w20_short_gas_closes_none_and_a_later_call_pays_the_same_fees() {
    // 50 + GAS_CHAIN_CB + 2 actions + GAS_OVERHEAD: 91 at GAS_CHAIN_CB 12, 99 at 20 (WP5b max inputs), 108 at
    // GAS_OVERHEAD 28 (W24)
    let exact = 50 + GAS_CHAIN_CB + 2 * GAS_ACTION + crate::policy::GAS_OVERHEAD / TGAS;
    let short = w20_fire_then_sweep(exact);
    let spare = w20_fire_then_sweep(300);
    assert_eq!((short.0, spare.0), (0, 8), "closed in the fire");
    assert_eq!(short.1, 8 * FEE);
    assert_eq!(short.2, FEE, "the live route's escrow only");
    assert!(short.3.iter().all(|s| *s == RouteState::Expired));
    assert_eq!((short.1, short.2, short.3), (spare.1, spare.2, spare.3), "fees, escrow and states equal");
}

/// W20 (ruling 3, the listing cap: `listing_room` counts an expired-unswept route, the one reserve read that sees
/// one as held): the op closes the expired routes its room needs, on its own budget. At 64 expired zero-escrow
/// sells listed, an IntentsSwap execute attached exactly (its ops' 99 TGas: NearDeposit 3 and IntentsSwap 67
/// (GAS_VERIFIER + GAS_CHAIN_CB + GAS_ACTION) + 5 a action each, the settle's 14 + 5; + GAS_OVERHEAD; one TGas less
/// is E_GAS) has no gas for the sweep, closes the one route its room needs and lists. Red at the base: its sweep at
/// the top closed the batch (32) whatever the gas (here 32 closed, `count` 32); on chain that burnt past the overhead.
#[test]
fn w20_a_new_route_closes_the_room_it_needs_when_the_sweep_has_no_gas() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..64 {
        stored(&format!("s{i:03}"), route(RouteKind::IntentsSell, H));
    }
    let now = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    // the ops' gas: NearDeposit 3 + its action, IntentsSwap GAS_VERIFIER + GAS_CHAIN_CB + GAS_ACTION + its action, and
    // the settle's GAS_CALLBACK + its action (99 at GAS_CHAIN_CB 12 and GAS_CALLBACK 14), + GAS_OVERHEAD
    let exact = 3
        + (crate::chain::exec::GAS_VERIFIER + GAS_CHAIN_CB + GAS_ACTION)
        + 2 * GAS_ACTION
        + crate::GAS_CALLBACK
        + GAS_ACTION
        + crate::policy::GAS_OVERHEAD / TGAS;
    let at = |c: &mut TradingAccount, tgas: u64, i: u64, id: &str| {
        let ops =
            vec![Op::NearDeposit { amount: U128(NEAR) }, swap_op(&sk, now, now + 10 * H, &addr(i), NEAR)];
        rctx(me().as_str(), None, 0, now, tgas);
        outcome(|| c.execute(ops, id.into(), U64(now + 60 * NS_PER_SEC), U128(2 * NEAR)))
    };
    assert_eq!(at(&mut c, exact - 1, 1, "w20-probe"), "E_GAS");
    assert_eq!(route_index().len(), 64, "refused before any close");
    assert_eq!(at(&mut c, exact, 2, "w20-new"), "ok");
    let e = events("routes_expired");
    assert_eq!((e.len(), e[0]["count"].as_u64(), e[0]["remaining"].as_u64()), (1, Some(1), Some(63)));
    assert_eq!(route_index().len(), 64);
    assert_eq!(c.get_route("s000".into()).unwrap().state, RouteState::Expired, "the oldest");
    assert_eq!(c.get_route("w20-new".into()).unwrap().state, RouteState::Funded);
}

/// W20 (ruling 3, the other reads): an expired-unswept route reserves nothing in the intents balance
/// (`intents_reserved_tokens`, `Route::reserves`) and takes no slot (`in_flight_count`); and a paid close leaves the
/// reserve check's base where it was: its fee leaves the balance and `escrow_total` alike (`free` = liquid -
/// escrow, lib.rs `free_liquid`), so no reserve read waits for the sweep.
#[test]
fn w20_the_reserve_reads_dont_wait_for_the_sweep() {
    let _c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..3 {
        stored(&format!("b{i}"), route(RouteKind::IntentsBuy, H));
    }
    rctx("x.near", None, 0, T0 + H + ROUTE_EXPIRY_GRACE_NS + 1, 300);
    assert!(intents_reserved_tokens(&a("wrap.near")).is_empty());
    assert_eq!(in_flight_count(), 0);
    let free = || env::account_balance().as_yoctonear() - escrow_total();
    let before = free();
    assert_eq!(expire_routes(&a("fees.near"), 32, 0), 3);
    assert_eq!(fee_transfers(), 3 * FEE);
    assert_eq!(free(), before, "a paid close leaves the balance less escrow as it was");
}

// ======================= W24: `rp` incomplete past the migrate bound (queue-contract, CTO fix 3) =======================

/// A 1.6.0 index of `n` more expired zero-escrow sells (`s0000`..) after the hop: 1.6.0 keeps no `rp`, and
/// `migrate_routes` reads none of an index past MIGRATE_ROUTE_READS (W24: it marks `rp` incomplete, `rx`).
fn marked(n: usize) {
    rctx("x.near", None, 0, T0, 300);
    for i in 0..n {
        stored(&format!("s{i:04}"), route(RouteKind::IntentsSell, H));
    }
    env::storage_remove(b"rp");
    assert_eq!(migrate_routes(), (0, false));
    assert!(!env::storage_has_key(b"rp"));
}

/// The ids of this context's `routes_expired` event (none: empty).
fn expired_ids() -> Vec<String> {
    events("routes_expired")
        .first()
        .map(|e| e["ids"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect())
        .unwrap_or_default()
}

/// The listed in-flight ids `rp` holds, in its order.
fn rp_ids() -> Vec<String> {
    let fl: Vec<(String, u64, Option<u64>)> =
        env::storage_read(b"rp").map(|b| near_sdk::borsh::from_slice(&b).unwrap()).unwrap_or_default();
    fl.into_iter().map(|f| f.0).collect()
}

/// W24 (CTO fix 3, row b): 130 expired routes listed past the migrate bound. The sweep that leaves 129 listed walks
/// `ri` and keeps the marker (`rp` still absent: no expired route counted from it); the one that leaves 128 rebuilds
/// `rp` from those 128 and removes the marker. Red at 17fab9e39: the sweeps read `rp` only, so neither closed one.
#[test]
fn w24_the_marker_clears_at_128_listed_not_129() {
    let _c = account_with(&[]);
    marked(130);
    let past = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    for (left, mark) in [(129, true), (128, false)] {
        rctx("x.near", None, 0, past, crate::tests::MOCK_PREPAID_TGAS);
        assert_eq!(expire_routes(&a("fees.near"), 1, 0), 1, "{left}");
        assert_eq!(route_index().len(), left);
        // `remaining` on the walk: the listed ids past where it stopped
        assert_eq!(events("routes_expired")[0]["remaining"].as_u64(), Some(left as u64));
        assert_eq!(env::storage_has_key(b"rx"), mark, "the marker at {left} listed");
        assert_eq!(expired_listed(), if mark { 0 } else { 128 }, "`rp` at {left} listed");
    }
    assert_eq!(rp_ids(), route_index(), "the rebuilt `rp`: the 128 listed in-flight routes, in `ri` order");
}

/// W24 (CTO fix 3, row c): a live Funded route, a pending one (its fire inside STRAND_BLOCKS) and a Held one listed
/// first, then 200 expired routes, past the migrate bound. The sweeps walk `ri` and close only the expired ones,
/// oldest first; the one that leaves 128 or fewer rebuilds `rp` (the live two, then the expired rest) and `rh`; the
/// later sweeps read `rp`. Left: the three, as they were. Red at 17fab9e39: nothing closed (no sweep read `ri`).
#[test]
fn w24_the_walk_never_closes_a_live_route_and_the_rebuilt_rp_holds_it() {
    let _c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    stored("live", route(RouteKind::IntentsBuy, 100 * H));
    stored(
        "pend",
        Route { pending: true, pending_height: U64(1_000), ..route(RouteKind::IntentsSell, 100 * H) },
    );
    stored("held", Route { state: RouteState::Held, ..route(RouteKind::IntentsSell, 100 * H) });
    marked(200);
    let past = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    let mut closed = vec![];
    let mut rebuilt = false;
    for _ in 0..8 {
        rctx("x.near", None, 0, past, crate::tests::MOCK_PREPAID_TGAS);
        expire_routes(&a("fees.near"), 64, 0);
        closed.extend(expired_ids());
        if !rebuilt && !env::storage_has_key(b"rx") {
            rebuilt = true;
            assert!(route_index().len() <= MIGRATE_ROUTE_READS, "rebuilt at {}", route_index().len());
            assert_eq!(rp_ids()[..2], ["live", "pend"], "the live two in the rebuilt `rp`, first");
            assert_eq!(in_flight_count(), 2);
            assert_eq!(held_index(), ["held"], "`rh` rebuilt with it");
        }
    }
    assert!(rebuilt, "the marker never cleared");
    let want: Vec<String> = (0..200).map(|i| format!("s{i:04}")).collect();
    assert_eq!(closed, want, "only the expired ones, each once, oldest first");
    assert_eq!(route_index(), ["live", "pend", "held"]);
    assert_eq!(rp_ids(), ["live", "pend"]);
    let (l, p) = (load_route("live").unwrap(), load_route("pend").unwrap());
    assert_eq!((l.state, p.state, p.pending), (RouteState::Funded, RouteState::Funded, true));
}

/// W24 (CTO fix 3, row d): on a marked account (300 expired routes past the bound, a live route listed first) the
/// doors close their batch (`sweep_batch` 32) through the walk: a continuation of the live route, the device's
/// intents pull, `sweep_routes`. Red at 17fab9e39: each closed none (`rp` absent).
#[test]
fn w24_a_continuation_and_a_withdraw_on_a_marked_account_close_their_batch() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let past = T0 + H + ROUTE_EXPIRY_GRACE_NS + 1;
    // past its continuation deadline (a pull-to-hold), not expired
    let mut live = route(RouteKind::IntentsBuy, H);
    live.cont_deadline_ns = U64(past - 1);
    live.quote_deadline_ns = U64(past + 900 * NS_PER_SEC);
    let live_c = stored("live", live);
    marked(300);
    let mut left = 301;
    let mut door = |name: &str, f: &mut dyn FnMut(&mut TradingAccount) -> String, c: &mut TradingAccount| {
        assert_eq!(f(c), "ok", "{name}");
        assert_eq!(events("routes_expired").len(), 1, "{name}: one event");
        assert_eq!(events("routes_expired")[0]["count"].as_u64(), Some(32), "{name}: its batch");
        left -= 32;
        assert_eq!(route_index().len(), left, "{name}");
        assert!(env::storage_has_key(b"rx"), "{name}: still past the bound");
    };
    door(
        "continuation of a live route",
        &mut |c| {
            relayer(past, crate::tests::MOCK_PREPAID_TGAS);
            outcome(|| {
                c.execute_order(
                    U64(live_c),
                    vec![Op::IntentsPull(pull(Q, 1_000))],
                    None,
                    crate::tests::rev(U64(live_c)),
                )
            })
        },
        &mut c,
    );
    door(
        "device withdraw_from_intents",
        &mut |c| {
            rctx(me().as_str(), None, 0, past, crate::tests::MOCK_PREPAID_TGAS);
            outcome(|| c.withdraw_from_intents(a("usdc.near"), U128(1)))
        },
        &mut c,
    );
    door(
        "sweep_routes (anyone)",
        &mut |c| {
            rctx("stranger.near", None, 0, past, crate::tests::MOCK_PREPAID_TGAS);
            outcome(|| c.sweep_routes())
        },
        &mut c,
    );
    assert_eq!(route_index()[0], "live", "the live route stays listed");
}

/// W24 (CTO fix 3, row e): one walk at the max batch (64) on a marked account, with escrowed fees: one
/// `routes_expired` event naming the 64 and nothing else logged (a receipt holds at most 100 logs), the 64 fees in one
/// transfer, `remaining` the 136 ids it did not reach. Red at 17fab9e39: no event (nothing closed).
#[test]
fn w24_one_walk_at_the_max_batch_logs_one_event() {
    let _c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    for i in 0..200 {
        stored(&format!("b{i:04}"), route(RouteKind::IntentsBuy, H));
    }
    marked(0);
    rctx("x.near", None, 0, T0 + H + ROUTE_EXPIRY_GRACE_NS + 1, crate::tests::MOCK_PREPAID_TGAS);
    assert_eq!(expire_routes(&a("fees.near"), 64, 0), 64);
    assert_eq!(get_logs().len(), 1, "{:?}", get_logs());
    let e = &events("routes_expired")[0];
    assert_eq!((e["count"].as_u64(), e["remaining"].as_u64()), (Some(64), Some(136)));
    assert_eq!(expired_ids(), (0..64).map(|i| format!("b{i:04}")).collect::<Vec<_>>());
    assert_eq!(fee_transfers(), 64 * FEE);
    assert_eq!(escrow_total(), 136 * FEE);
}

// ======================= A-03: the buy route's deadline and the owner's force pull =======================

/// A-03 (UNR-C-02): an IntentsBuy route lives until its quote deadline + 24 h (capped at the
/// continuation deadline + 168 h), so its refund pull (after the quote deadline) is reachable; a
/// sell keeps today's span (the quote counts <= the continuation + 24 h).
#[test]
fn a03_a_buy_route_lives_to_its_quote_deadline() {
    let cont = T0 + 600 * NS_PER_SEC;
    let b = route(RouteKind::IntentsBuy, 73 * H);
    assert_eq!(b.expires_at(), T0 + 73 * H + ROUTE_EXPIRY_GRACE_NS);
    let s = route(RouteKind::IntentsSell, 73 * H);
    assert_eq!(s.expires_at(), cont + 24 * H + ROUTE_EXPIRY_GRACE_NS);
    // a route funded on 1.6.0 with an uncapped signed deadline: still bounded
    let far = route(RouteKind::IntentsBuy, 365 * 24 * H);
    assert_eq!(far.expires_at(), cont + 168 * H + ROUTE_EXPIRY_GRACE_NS);
    // a deadline before the continuation's: never expires before the continuation
    let mut early = route(RouteKind::IntentsBuy, 0);
    early.quote_deadline_ns = U64(T0 + 60 * NS_PER_SEC);
    assert_eq!(early.expires_at(), cont + ROUTE_EXPIRY_GRACE_NS);
}

/// A-03: the signed deadline at most `max_quote_deadline_h` (75 h) after funding: +76 h refused
/// (E_QUOTE_TOO_FAR, nothing funded), +75 h funds and the route holds that deadline.
#[test]
fn a03_a_buy_deadline_past_the_limit_is_refused() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    // a whole second, so the +75 h quote's signed deadline is exactly now + the limit (allowed)
    let now = T0 + NS_PER_SEC;
    let far = swap_op(&sk, now, now + 76 * H, &addr(1), NEAR);
    assert_eq!(
        exec_at(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, far], "i1", now),
        "E_QUOTE_TOO_FAR"
    );
    let ok = swap_op(&sk, now, now + 75 * H, &addr(2), NEAR);
    assert_eq!(exec_at(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, ok], "i2", now), "ok");
    // the signed deadline has second precision
    let dl = (now + 75 * H) - (now + 75 * H) % NS_PER_SEC;
    let r = c.get_route("i2".into()).unwrap();
    assert_eq!(r.quote_deadline_ns.0, dl);
    assert_eq!(r.expires_at(), dl + ROUTE_EXPIRY_GRACE_NS);
}

/// A-03: the limit is config (m13): raised to 168 h, a +100 h deadline funds.
#[test]
fn a03_the_deadline_limit_is_config() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    records(|r| {
        r.pc.get_or_insert_with(|| Pc::compiled(100))
            .atoms
            .push((ItemKey::new(S_LIMITS, L_MAX_QUOTE_DEADLINE_H as u8, ""), Val::Num(168)));
    });
    let now = T0 + 10;
    let op = swap_op(&sk, now, now + 100 * H, &addr(3), NEAR);
    assert_eq!(exec_at(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, op], "i3", now), "ok");
}

/// A-03 (the +73 h fixture shape, Pillow poc_f1): a buy funded at T0 with 1Click's ~73 h deadline,
/// not filled. At +74 h the route is still live and the refund pull runs: the escrowed fee is
/// released pro rata to what came back (all of it here: no fee), the spend returned. 1.6.0 had
/// expired it at ~48.5 h and paid the fee.
#[test]
fn a03_the_refund_pull_is_reachable_at_74h() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("rb", route(RouteKind::IntentsBuy, 73 * H));
    let at = T0 + 74 * H;
    relayer(at, 300);
    c.execute_order(
        U64(cid),
        vec![Op::IntentsPull(pull("wrap.near", NEAR))],
        None,
        crate::tests::rev(U64(cid)),
    );
    let (m, v) = scheduled();
    assert_eq!(m, "on_cont_refund_check");
    rcb(ok_str(0), at + 1);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    rcb(ok_str(NEAR), at + 2);
    deliver(&mut c, &m, &v);
    assert_eq!(c.get_route("rb".into()).unwrap().state, RouteState::Refunded);
    assert_eq!(fee_transfers(), 0, "a whole refund pays no fee");
    assert_eq!(escrow_total(), 0);
}

/// A-03 (Q19, §7.1 L9, FR18): the owner's `force` pull. Without it a token a live route reserves
/// is refused (E_Q_BUSY); with it every reserving route is closed first (`route_abandoned`,
/// unlisted): the buy pays its escrowed fee, the sell the fee its pull would have charged on its
/// signed minimum at its frozen fee; then the pull runs. Other routes are untouched.
#[test]
fn a03_the_owners_force_pull_closes_the_reserving_routes() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    stored("buy", route(RouteKind::IntentsBuy, 73 * H));
    stored("sell", route(RouteKind::IntentsSell, H));
    env::storage_write(&[b"sf".as_slice(), b"sell"].concat(), &near_sdk::borsh::to_vec(&50u16).unwrap());
    let mut other = route(RouteKind::IntentsBuy, 73 * H);
    other.q = a("usdc.near");
    other.origin = a("usdc.near");
    stored("other", other);
    // a Held route of the same Q reserves nothing: never abandoned
    stored(
        "held",
        Route { state: RouteState::Held, fee_escrow: U128(0), ..route(RouteKind::IntentsSell, H) },
    );
    owner(T0 + 1);
    assert_eq!(outcome(|| c.owner_withdraw_from_intents(a(Q), U128(5), None)), "E_Q_BUSY");
    owner(T0 + 2);
    assert_eq!(outcome(|| c.owner_withdraw_from_intents(a(Q), U128(5), Some(true))), "ok");
    let ab = events("route_abandoned");
    assert_eq!(ab.len(), 2, "{ab:?}");
    assert_eq!(ab.iter().find(|e| e["id"] == "buy").unwrap()["fee"], FEE.to_string());
    assert_eq!(ab.iter().find(|e| e["id"] == "sell").unwrap()["fee"], bps(NEAR / 2, 50).to_string());
    assert_eq!(fee_transfers(), FEE + bps(NEAR / 2, 50));
    assert_eq!(escrow_total(), FEE, "the abandoned buy's escrow leaves the total; the other route's stays");
    assert_eq!(events("fee_paid").len(), 2);
    for id in ["buy", "sell"] {
        assert_eq!(c.get_route(id.into()).unwrap().state, RouteState::Expired);
    }
    assert_eq!(route_index(), vec!["other".to_string(), "held".to_string()], "the others stay");
    assert_eq!(c.get_route("held".into()).unwrap().state, RouteState::Held);
    assert!(sent("intents.near", Some("ft_withdraw")), "then the pull");
    assert!(env::storage_read(&[b"sf".as_slice(), b"sell"].concat()).is_none());
    // the signed door carries `force` too
    let op: crate::owner::OwnerOp = serde_json::from_str(
        r#"{"op":"withdraw_from_intents","token":"wrap.near","amount":"1","force":true}"#,
    )
    .unwrap();
    assert!(matches!(op, crate::owner::OwnerOp::WithdrawFromIntents { force: Some(true), .. }));
}

/// A-03 (m4): `force` is refused (E_ROUTE_PENDING) while a reserving route has a continuation in
/// flight, and nothing is closed or charged; a stuck one (past ROUTE_PENDING_TTL_BLOCKS) reserves
/// nothing and doesn't block it.
#[test]
fn a03_force_waits_for_a_continuation_in_flight() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    stored("buy", Route { pending: true, pending_height: U64(990), ..route(RouteKind::IntentsBuy, 73 * H) });
    owner(T0 + 1);
    assert_eq!(outcome(|| c.owner_withdraw_from_intents(a(Q), U128(5), Some(true))), "E_ROUTE_PENDING");
    assert!(events("route_abandoned").is_empty() && fee_transfers() == 0);
    assert_eq!(c.get_route("buy".into()).unwrap().state, RouteState::Funded);
}

// ======================= A-09: trade-quote markers =======================

/// A-09 (UNR-C-08): a trade quote's replay marker lives until issue + 300 s + 300 s + 1 h (then
/// every replay fails E_QUOTE_DEADLINE), not until the signed deadline + 1 h (~74 h). 129 IntentsSwap
/// buys over 3 h (each refunded at funding, so the 16 route slots never bind) all fund; 1.6.0 refused
/// the 129th (E_QUOTES_FULL: 128 markers live ~74 h each).
#[test]
fn a09_129_trade_quotes_in_3h() {
    let mut c = account_with(&[]);
    // room in the day for 129 executes' gas (0.06 N each at 300 TGas)
    c.caps = caps(2 * NEAR, 1_000 * NEAR);
    let sk = oneclick(&mut c);
    for i in 0..129u64 {
        let now = T0 + 10 + i * 84 * NS_PER_SEC;
        let op = swap_op(&sk, now, now + 73 * H, &addr(i), NEAR / 100);
        let r =
            exec_at(&mut c, vec![Op::NearDeposit { amount: U128(NEAR / 100) }, op], &format!("q{i}"), now);
        assert_eq!(r, "ok", "quote {i}");
        // the marker: issued + 300 s (the age ceiling) + 300 s + 1 h
        let k = crate::intents::used_quotes().into_iter().map(|(_, t)| t).max().unwrap();
        assert_eq!(k, now - now % NS_PER_SEC + 4_200 * NS_PER_SEC, "quote {i}");
        // 1Click refused the deposit: the route is Refunded, its slot free
        let (m, v) = scheduled();
        rcb(PromiseResult::Failed, now + 1);
        deliver(&mut c, &m, &v);
        assert_eq!(c.get_route(format!("q{i}")).unwrap().state, RouteState::Refunded);
    }
}

/// A-09: a 1Click sell's marker is taken after leg 1, so its capacity is checked at the execute:
/// with 128 live markers the Chain is refused (E_QUOTES_FULL) before anything moves.
#[test]
fn a09_a_1click_sell_checks_marker_room_before_leg_1() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    device(T0 + 1);
    for i in 0..128u64 {
        crate::intents::mark_quote_used(&addr(1_000 + i), T0 + H, T0 + 1).unwrap();
    }
    let now = T0 + 2;
    let ch = sell_chain(&sk, now, 7);
    assert_eq!(exec_at(&mut c, vec![Op::Chain(Box::new(ch.clone()))], "sell-1", now), "E_QUOTES_FULL");
    assert!(get_created_receipts().is_empty(), "leg 1 never sent");
    // an hour later the markers are gone and a fresh quote goes
    let ch = sell_chain(&sk, T0 + H + 2, 8);
    assert_eq!(exec_at(&mut c, vec![Op::Chain(Box::new(ch))], "sell-2", T0 + H + 2), "ok");
}

// ======================= A-10 and m14: the continuation's gas and no-op pulls =======================

/// A-10 (UNR-C-09): a continuation's prepaid gas must cover what it schedules (E_GAS: nothing pulled,
/// nothing charged, the route not pending), and only that is charged to the day (prepaid capped at
/// the budget + execute's GAS_OVERHEAD 28 TGas), so extra gas never fills the daily cap. The pull's callback is
/// GAS_CHAIN_CB 20 (CTO 25 Nov 13:38Z; 12 at WP5b Q-E, 10 before) and the overhead 28 (W24; 19 at WP5b Q-E, 15
/// before): 108 (99 at 19, 91, 85).
#[test]
fn a10_continuation_gas_is_checked_and_capped() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("rb", route(RouteKind::IntentsBuy, 73 * H));
    // a pull-to-hold (after the continuation deadline): 50 (ft_withdraw) + GAS_CHAIN_CB 20 (callback) + 10 (actions)
    let pull_at = 50 + GAS_CHAIN_CB + 2 * GAS_ACTION + crate::policy::GAS_OVERHEAD / TGAS;
    assert_eq!(pull_at, 107);
    let late = T0 + 601 * NS_PER_SEC;
    relayer(late, pull_at - 1);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(cid),
            vec![Op::IntentsPull(pull(Q, 1_000))],
            None,
            crate::tests::rev(U64(cid))
        )),
        "E_GAS"
    );
    assert!(get_created_receipts().is_empty());
    assert!(!c.get_route("rb".into()).unwrap().pending);
    let g0 = day_gas(&c);
    relayer(late, 300);
    c.execute_order(U64(cid), vec![Op::IntentsPull(pull(Q, 1_000))], None, crate::tests::rev(U64(cid)));
    let charged = day_gas(&c) - g0;
    assert_eq!(charged, u128::from(pull_at * TGAS) * GAS_PRICE_BOUND, "the budget + GAS_OVERHEAD, not 300");
}

/// A-10: a continuation that moves nothing (`route_pull_failed`, `route_refund_refused`) gives its gas
/// charge back to the day it was charged in; a gas-key fire charges nothing; 1.6.0 kept the whole
/// prepaid gas charged, so a leaked key could fill the daily cap with failing pulls.
#[test]
fn a10_a_no_op_continuation_gives_its_gas_back() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("rb", route(RouteKind::IntentsBuy, 73 * H));
    let late = T0 + 601 * NS_PER_SEC;
    let g0 = day_gas(&c);
    relayer(late, 300);
    c.execute_order(U64(cid), vec![Op::IntentsPull(pull(Q, 1_000))], None, crate::tests::rev(U64(cid)));
    assert!(day_gas(&c) > g0);
    let (m, v) = scheduled();
    rcb(PromiseResult::Failed, late + 1);
    deliver(&mut c, &m, &v);
    assert_eq!(logs_named("route_pull_failed"), 1);
    assert_eq!(day_gas(&c), g0, "given back");
    // the refund check refused (the delivery is there): given back too
    let at = T0 + 74 * H;
    let g1 = day_gas(&c);
    relayer(at, 300);
    c.execute_order(
        U64(cid),
        vec![Op::IntentsPull(pull("wrap.near", NEAR))],
        None,
        crate::tests::rev(U64(cid)),
    );
    let (m, v) = scheduled();
    rcb(ok_str(1_000), at + 1);
    deliver(&mut c, &m, &v);
    assert_eq!(logs_named("route_refund_refused"), 1);
    assert_eq!(day_gas(&c), g1);
}

/// m14 (plan §5.3 `IntentsPull`): a relayer fires at most `cont_noop_per_day` (200) no-op pulls of a
/// route per UTC day: the 201st fire is refused (E_CONT_BUDGET; WP0: the count is WP1's `rf` record); the device still fires; the
/// next day the relayer fires again; a pull that delivers ends the count with the route.
#[test]
fn m14_relayer_no_op_pulls_have_a_daily_budget() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("rb", route(RouteKind::IntentsBuy, 73 * H));
    let late = T0 + 601 * NS_PER_SEC;
    for i in 0..200 {
        relayer(late + i, 300);
        c.execute_order(U64(cid), vec![Op::IntentsPull(pull(Q, 1_000))], None, crate::tests::rev(U64(cid)));
        let (m, v) = scheduled();
        rcb_by(PromiseResult::Failed, late + i, Some(auto_pk()));
        deliver(&mut c, &m, &v);
    }
    relayer(late + 300, 300);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(cid),
            vec![Op::IntentsPull(pull(Q, 1_000))],
            None,
            crate::tests::rev(U64(cid))
        )),
        "E_CONT_BUDGET"
    );
    // the device is never counted or refused
    device(late + 301);
    // C70-28: a continuation keeps its own nonce and ignores `revision` (none here, any below)
    assert_eq!(
        outcome(|| c.execute_order(U64(cid), vec![Op::IntentsPull(pull(Q, 1_000))], None, None)),
        "ok"
    );
    let (m, v) = scheduled();
    rcb(PromiseResult::Failed, late + 302);
    deliver(&mut c, &m, &v);
    assert_eq!(crate::fires::Rf::view(cid).unwrap().fires, 200, "a device no-op is not counted");
    // the next UTC day
    let next = late - late % (86_400 * NS_PER_SEC) + 86_400 * NS_PER_SEC + 1;
    relayer(next, 300);
    assert_eq!(
        outcome(|| c.execute_order(U64(cid), vec![Op::IntentsPull(pull(Q, 1_000))], None, Some(U64(9)))),
        "ok"
    );
    let (m, v) = scheduled();
    rcb(ok_str(1_000), next + 1);
    deliver(&mut c, &m, &v);
    assert_eq!(c.get_route("rb".into()).unwrap().state, RouteState::Held);
    assert!(crate::fires::Rf::view(cid).is_none(), "the count goes with the route");
}

// ======================= W-02 (U3) and X-12 =======================

/// The IntentsSell continuation of `stored("is", ..)` fired by the relayer, its pull delivered
/// `pulled`; returns the scheduled callback after `on_cont_pulled`.
fn sell_pulled(c: &mut TradingAccount, pulled: u128, shape160: bool) {
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("is", route(RouteKind::IntentsSell, H));
    env::storage_write(&[b"sf".as_slice(), b"is"].concat(), &near_sdk::borsh::to_vec(&100u16).unwrap());
    relayer(T0 + 1, 300);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(c, Some(cid), vec![Op::IntentsPull(pull("wrap.near", pulled))]),
        None,
        crate::tests::rev(U64(cid)),
    );
    let (m, v) = scheduled();
    assert_eq!(m, "on_cont_pulled");
    rcb(ok_str(pulled), T0 + 2);
    deliver(c, &m, &shape(v, shape160));
}

/// U3 (V1, W4): a NEAR Intents sell's pull ends the route (Done, `route_done`) and unwraps what it
/// pulled; the fee (bps of the pull, at the route's frozen fee) is paid from the NEAR that arrived
/// (`cont_unwrapped{ok}`, `fee_paid`). 1.6.0 paid the fee at once from native NEAR and left wNEAR.
#[test]
fn u3_an_intents_sell_unwraps_then_pays_the_fee() {
    let mut c = account_with(&[]);
    let pulled = NEAR / 2;
    sell_pulled(&mut c, pulled, false);
    assert_eq!(c.get_route("is".into()).unwrap().state, RouteState::Done);
    assert_eq!(logs_named("route_done"), 1);
    assert_eq!(fee_transfers(), 0, "the fee waits for the NEAR");
    let w =
        calls().into_iter().find(|x| x.0.as_str() == "wrap.near" && x.1 == "near_withdraw").expect("unwrap");
    assert_eq!((w.2["amount"].as_str(), w.3), (Some(pulled.to_string().as_str()), 1));
    let (m, v) = scheduled();
    let (_, _, fee, _): (String, U128, U128, Option<U64>) = {
        use near_sdk::base64::Engine;
        let bytes = near_sdk::base64::engine::general_purpose::STANDARD
            .decode(v["_borsh"].as_str().unwrap())
            .unwrap();
        near_sdk::borsh::from_slice(&bytes).unwrap()
    };
    assert_eq!((m.as_str(), fee.0), ("on_cont_unwrapped", bps(pulled, 100)));
    rcb(PromiseResult::Successful(vec![]), T0 + 3);
    deliver(&mut c, &m, &v);
    assert_eq!(fee_transfers(), bps(pulled, 100));
    let e = &events("cont_unwrapped")[0];
    assert_eq!((e["amount"].as_str(), e["ok"].as_bool()), (Some(pulled.to_string().as_str()), Some(true)));
    assert_eq!(events("fee_paid")[0]["amount"], bps(pulled, 100).to_string());
}

/// U3 (V4, FR5): the unwrap failed (the device spent that wNEAR in between): the wNEAR stays, the fee
/// is still bps of the pull, from native NEAR under the reserve rule; `cont_unwrapped{ok:false}`.
#[test]
fn u3_a_failed_unwrap_still_charges_the_fee() {
    let mut c = account_with(&[]);
    sell_pulled(&mut c, NEAR / 2, false);
    let (m, v) = scheduled();
    rcb(PromiseResult::Failed, T0 + 3);
    deliver(&mut c, &m, &v);
    assert_eq!(fee_transfers(), bps(NEAR / 2, 100));
    assert_eq!(events("cont_unwrapped")[0]["ok"], false);
}

/// U3 (V5): native NEAR at RESERVE when the sell's pull lands. 1.6.0's order pays the fee from native
/// NEAR at once: skipped (`fee_skipped`); U3 pays it in `on_cont_unwrapped`, after the pulled NEAR has
/// arrived: paid. (The mocked callback context sets the balance the unwrap left.)
#[test]
fn u3_low_native_fee_is_paid_after_the_unwrap() {
    let pulled = NEAR / 2;
    let at_reserve = 1_000_000 * 10_000_000_000_000_000_000 + RESERVE;
    let cb_at = |balance: u128, result: PromiseResult, now: u64| {
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .account_balance(NearToken::from_yoctonear(balance))
                .block_timestamp(now)
                .block_height(1_001)
                .storage_usage(1_000_000)
                .prepaid_gas(Gas::from_tgas(300))
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![result]
        );
    };
    for off in [true, false] {
        let mut c = account_with(&[]);
        if off {
            records(|r| r.po.get_or_insert_with(Po::default).set_feature(F_AUTO_UNWRAP, OVR_OWNER_OFF));
        }
        rctx("x.near", None, 0, T0, 300);
        let cid = stored("is", route(RouteKind::IntentsSell, H));
        relayer(T0 + 1, 300);
        c.execute_order(
            U64(cid),
            vec![Op::IntentsPull(pull("wrap.near", pulled))],
            None,
            crate::tests::rev(U64(cid)),
        );
        let (m, v) = scheduled();
        cb_at(at_reserve, ok_str(pulled), T0 + 2);
        deliver(&mut c, &m, &v);
        if off {
            assert_eq!((fee_transfers(), logs_named("fee_skipped")), (0, 1), "1.6.0's order: skipped");
            continue;
        }
        let (m, v) = scheduled();
        cb_at(at_reserve + pulled, PromiseResult::Successful(vec![]), T0 + 3);
        deliver(&mut c, &m, &v);
        assert_eq!(fee_transfers(), bps(pulled, 100), "paid from the NEAR that arrived");
    }
}

/// U3 (V9, I7): AUTO_UNWRAP off at the fire, or a 1.6.0-shaped receipt: 1.6.0's order (the fee now,
/// the wNEAR stays).
#[test]
fn u3_bit_off_or_a_160_receipt_keeps_the_160_order() {
    for off in [true, false] {
        let mut c = account_with(&[]);
        if off {
            records(|r| r.po.get_or_insert_with(Po::default).set_feature(F_AUTO_UNWRAP, OVR_OWNER_OFF));
        }
        sell_pulled(&mut c, NEAR / 2, !off);
        assert_eq!(fee_transfers(), bps(NEAR / 2, 100), "off {off}");
        assert!(!sent("wrap.near", Some("near_withdraw")), "off {off}");
    }
}

/// U3 (checklist §4 W3): a NEAR Intents buy's refund pull of its wNEAR origin unwraps it too, after
/// the route is Refunded; no fee.
#[test]
fn u3_a_buy_refund_unwraps_with_no_fee() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("rb", route(RouteKind::IntentsBuy, 73 * H));
    let at = T0 + 74 * H;
    relayer(at, 300);
    c.execute_order(
        U64(cid),
        vec![Op::IntentsPull(pull("wrap.near", NEAR))],
        None,
        crate::tests::rev(U64(cid)),
    );
    let (m, v) = scheduled();
    rcb(ok_str(0), at + 1);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    rcb(ok_str(NEAR), at + 2);
    deliver(&mut c, &m, &v);
    assert_eq!(c.get_route("rb".into()).unwrap().state, RouteState::Refunded);
    assert!(sent("wrap.near", Some("near_withdraw")));
    let (m, v) = scheduled();
    let (_, _, fee, _): (String, U128, U128, Option<U64>) = {
        use near_sdk::base64::Engine;
        let bytes = near_sdk::base64::engine::general_purpose::STANDARD
            .decode(v["_borsh"].as_str().unwrap())
            .unwrap();
        near_sdk::borsh::from_slice(&bytes).unwrap()
    };
    assert_eq!((m.as_str(), fee.0), ("on_cont_unwrapped", 0));
    rcb(PromiseResult::Successful(vec![]), at + 3);
    deliver(&mut c, &m, &v);
    assert_eq!(fee_transfers(), 0);
}

/// U3 (V11): the continuation's prepaid gas includes the unwrap (A-10's check): without it the pull
/// is refused at entry, nothing pulled.
#[test]
fn u3_the_unwrap_is_in_the_gas_check() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("is", route(RouteKind::IntentsSell, H));
    // 80 TGas of pull budget + GAS_OVERHEAD 28 fit 108 (W24; + 19 = 99 before; GAS_CHAIN_CB 20, CTO 25 Nov 13:38Z;
    // 72 + 19 at 12, WP5b Q-E; 70 + 15 before); the unwrap needs GAS_CONT_UNWRAP more
    let pull_at = 50 + GAS_CHAIN_CB + 2 * GAS_ACTION + crate::policy::GAS_OVERHEAD / TGAS;
    relayer(T0 + 1, pull_at + 1);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(cid),
            vec![Op::IntentsPull(pull("wrap.near", NEAR / 2))],
            None,
            crate::tests::rev(U64(cid))
        )),
        "E_GAS"
    );
    relayer(T0 + 2, pull_at + 1 + crate::chain::exec::GAS_CONT_UNWRAP);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(cid),
            vec![Op::IntentsPull(pull("wrap.near", NEAR / 2))],
            None,
            crate::tests::rev(U64(cid))
        )),
        "ok"
    );
}

/// X-12: every route fee payment is a `fee_paid{id, amount}` event (a delivered buy's escrow here);
/// a fee the reserve rule skips is `fee_skipped`, not `fee_paid`.
#[test]
fn x12_route_fees_are_events() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("rb", route(RouteKind::IntentsBuy, 73 * H));
    let late = T0 + 601 * NS_PER_SEC;
    relayer(late, 300);
    c.execute_order(U64(cid), vec![Op::IntentsPull(pull(Q, 1_000))], None, crate::tests::rev(U64(cid)));
    let (m, v) = scheduled();
    rcb(ok_str(1_000), late + 1);
    deliver(&mut c, &m, &v);
    let e = events("fee_paid");
    assert_eq!(
        (e.len(), e[0]["id"].as_str(), e[0]["amount"].as_str()),
        (1, Some("rb"), Some(FEE.to_string().as_str()))
    );
    // a fee the reserve can't pay: skipped, no fee_paid
    let cid2 = stored("rb2", route(RouteKind::IntentsBuy, 73 * H));
    relayer(late + 2, 300);
    c.execute_order(U64(cid2), vec![Op::IntentsPull(pull(Q, 1_000))], None, crate::tests::rev(U64(cid2)));
    let (m, v) = scheduled();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(1_000_000 * 10_000_000_000_000_000_000 + RESERVE))
            .block_timestamp(late + 3)
            .storage_usage(1_000_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![ok_str(1_000)]
    );
    deliver(&mut c, &m, &v);
    assert!(events("fee_paid").is_empty());
    assert_eq!(logs_named("fee_skipped"), 1);
}

/// The new route records are in the raw-key table (`cn`), and `on_cont_unwrapped`'s budget pays
/// loading at the size target + its measured burn + the margin (the WP10 gate's rule).
#[test]
fn wp2_callback_budget_covers_loading_at_the_size_target() {
    let load = 35_445_963 + 1_089_295 * WASM_MAX_BYTES;
    let b = crate::chain::exec::GAS_CONT_UNWRAPPED_CB;
    assert!(b >= load + crate::chain::exec::BURN_CONT_UNWRAPPED_CB + CB_MARGIN);
    const { assert!(crate::chain::exec::GAS_CONT_UNWRAP >= 25, "the plan's +25 TGas") };
}

/// U3 (V6): a sell's refund pull brings Q back: nothing is unwrapped, no fee.
#[test]
fn u3_a_sell_refund_unwraps_nothing() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("sr", route(RouteKind::IntentsSell, H));
    let at = T0 + 2 * H;
    relayer(at, 300);
    c.execute_order(U64(cid), vec![Op::IntentsPull(pull(Q, NEAR))], None, crate::tests::rev(U64(cid)));
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), v["uw"].as_bool()), ("on_cont_refund_check", Some(false)));
    rcb(ok_str(0), at + 1);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    rcb(ok_str(NEAR), at + 2);
    deliver(&mut c, &m, &v);
    assert_eq!(c.get_route("sr".into()).unwrap().state, RouteState::Refunded);
    assert!(!sent("wrap.near", Some("near_withdraw")));
    assert_eq!(fee_transfers(), 0);
}

/// U3 (V10, I7): a 1.6.0-shaped refund check (no `uw`) leads to a pull that unwraps nothing.
#[test]
fn u3_a_160_refund_receipt_unwraps_nothing() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("rb", route(RouteKind::IntentsBuy, 73 * H));
    let at = T0 + 74 * H;
    relayer(at, 300);
    c.execute_order(
        U64(cid),
        vec![Op::IntentsPull(pull("wrap.near", NEAR))],
        None,
        crate::tests::rev(U64(cid)),
    );
    let (m, v) = scheduled();
    rcb(ok_str(0), at + 1);
    deliver(&mut c, &m, &shape(v, true));
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), v["uw"].as_bool()), ("on_cont_pulled", Some(false)));
    rcb(ok_str(NEAR), at + 2);
    deliver(&mut c, &m, &v);
    assert!(!sent("wrap.near", Some("near_withdraw")));
}

/// A-10: a no-op's gas goes back only to the day it was charged in: a callback that lands after
/// 00:00 UTC leaves the new day's tally alone.
#[test]
fn a10_a_late_no_op_never_lowers_the_next_days_gas() {
    let mut c = account_with(&[]);
    rctx("x.near", None, 0, T0, 300);
    let cid = stored("rb", route(RouteKind::IntentsBuy, 73 * H));
    let day1 = T0 - T0 % (86_400 * NS_PER_SEC) + 86_400 * NS_PER_SEC;
    let late = day1 - 1;
    relayer(late, 300);
    c.execute_order(U64(cid), vec![Op::IntentsPull(pull(Q, 1_000))], None, crate::tests::rev(U64(cid)));
    let (m, v) = scheduled();
    // the next day: a device call charges its own gas first
    device(day1 + 1);
    c.revoke_automation();
    let g1 = day_gas(&c);
    assert!(g1 > 0);
    rcb(PromiseResult::Failed, day1 + 2);
    deliver(&mut c, &m, &v);
    assert_eq!(day_gas(&c), g1, "the new day's tally is untouched");
}

/// A-09: a 1Click sell's marker (taken in `on_chain_mid`, after leg 1) also lives issue + 300 s +
/// 300 s + 1 h, not to the signed deadline.
#[test]
fn a09_a_1click_sell_marker_lives_an_hour() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    let now = T0 + 2;
    let ch = sell_chain(&sk, now, 21);
    let st = json!({
        "settle": {"client_order_id": "sm", "amount": "1000", "counted": "0", "fee": "0",
            "day_start": D0.to_string(), "proof": "token", "fee_bps": 100},
        "chain": ch, "rid": "sm", "before": "0", "used1": "1000", "charged": "0"});
    lock(Q, "sm");
    rcb(ok_str(105), now);
    deliver(&mut c, "on_chain_mid", &json!({"st": st}));
    let (m, _) = scheduled();
    assert_eq!(m, "on_chain_funded", "funded: {:?}", get_logs());
    let keep = crate::intents::used_quotes().into_iter().map(|(_, t)| t).max().unwrap();
    assert_eq!(keep, now - now % NS_PER_SEC + 4_200 * NS_PER_SEC);
}

// ======================= T10, T13: the owner's route terms =======================

/// T10, T13 (docs/contracts/ta-170-time-rules.md "Decisions"): the 60 s quote age and the 30 min
/// continuation span are the owner's settings (defaults unchanged; ceilings 300 s and 6 h; out of
/// bounds E_ROUTE_TERMS; only the owner). A 90 s-old quote with a 2 h continuation is refused by
/// default (E_QUOTE_DEADLINE, then E_BAD_OP) and funds once the owner allows 120 s and 3 h.
#[test]
fn t10_t13_quote_age_and_continuation_span_are_owner_settings() {
    let mut c = account_with(&[]);
    let sk = oneclick(&mut c);
    assert_eq!(c.get_route_terms(), (60, 1_800));
    let issued = T0;
    let now = T0 + 90 * NS_PER_SEC;
    let old = |i| swap_op(&sk, issued, issued + 10 * H, &addr(i), NEAR);
    assert_eq!(
        exec_at(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, old(31)], "t1", now),
        "E_QUOTE_DEADLINE"
    );
    for (q, k) in [(Some(0), None), (Some(301), None), (None, Some(59)), (None, Some(21_601))] {
        owner(now);
        assert_eq!(outcome(|| c.owner_set_route_terms(q, k)), "E_ROUTE_TERMS", "{q:?} {k:?}");
    }
    device(now);
    assert_eq!(outcome(|| c.owner_set_route_terms(Some(120), None)), "E_NOT_OWNER");
    owner(now);
    c.owner_set_route_terms(Some(120), Some(3 * 3_600));
    assert_eq!(c.get_route_terms(), (120, 10_800));
    assert_eq!(events("route_terms_set")[0]["cont_max_s"], 10_800);
    // the 90 s-old quote now funds; a continuation 2 h out is accepted, 3 h + 1 s refused
    let mut op = old(32);
    if let Op::IntentsSwap(s) = &mut op {
        s.cont_deadline_ns = U64(now + 3 * H + NS_PER_SEC);
    }
    assert_eq!(
        exec_at(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, op.clone()], "t2", now),
        "E_BAD_OP"
    );
    if let Op::IntentsSwap(s) = &mut op {
        s.cont_deadline_ns = U64(now + 2 * H);
    }
    assert_eq!(exec_at(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }, op], "t3", now), "ok");
    assert_eq!(c.get_route("t3".into()).unwrap().cont_deadline_ns.0, now + 2 * H);
    // a 1Click sell's route takes the owner's span as its continuation deadline
    let ch = sell_chain(&sk, now, 33);
    assert_eq!(exec_at(&mut c, vec![Op::Chain(Box::new(ch.clone()))], "t4", now), "ok");
    let st = json!({
        "settle": {"client_order_id": "t4", "amount": "1000", "counted": "0", "fee": "0",
            "day_start": D0.to_string(), "proof": "token", "fee_bps": 100},
        "chain": ch, "rid": "t4", "credited": "105", "used1": "1000"});
    let quote = json!({"deposit_address": addr(33), "deadline_ns": now + 10 * H, "amount": "110",
        "min_amount_out": "60", "amount_out": "70", "slippage_bps": 100});
    rcb(ok_str(105), now + 1);
    deliver(&mut c, "on_chain_funded", &json!({"st": st, "quote": quote}));
    assert_eq!(c.get_route("t4".into()).unwrap().cont_deadline_ns.0, now + 1 + 3 * H);
    // the signed door carries it too
    let op: crate::owner::OwnerOp =
        serde_json::from_str(r#"{"op":"set_route_terms","quote_age_s":60,"cont_max_s":1800}"#).unwrap();
    assert!(matches!(
        op,
        crate::owner::OwnerOp::SetRouteTerms { quote_age_s: Some(60), cont_max_s: Some(1_800) }
    ));
}

// ======================= C70-58: the marks end at the settle =======================

/// C70-58, U3: the route ends at `on_cont_pulled` and its unwrap's report is still to land: live (the report pays the
/// fee), over when it lands. Red at bd70765ce: nothing holds the doors while it is out.
#[test]
fn c70_58_a_continuations_unwrap_is_live_until_its_report() {
    let mut c = account_with(&[]);
    sell_pulled(&mut c, NEAR / 2, false);
    assert!(!c.get_route("is".into()).unwrap().pending);
    assert!(crate::upgrade::in_flight(), "on_cont_unwrapped is out");
    let (m, v) = scheduled();
    assert_eq!(m, "on_cont_unwrapped");
    rcb(PromiseResult::Successful(vec![]), T0 + 3);
    deliver(&mut c, &m, &v);
    assert!(!crate::upgrade::in_flight(), "it landed");
}
