//! v1.7.0 WP5b (docs/contracts/ta-170-wp5b-layout.md §5, §9 Q-B, Q-C, Q-F; card queue-contract task 2b):
//! C70-78 `in_flight()` at O(1) (a continuation is a fire mark, carried to each of its ends), and the
//! `update_order(["*"])` snapshot measured at 24 and at the most live venues the sync path reaches (Q-C as the
//! CTO changed it 24 Nov 03:43Z: keep the snapshot, measure; the rows print and assert nothing about flatness).
//! Every figure printed here is the mocked VM's `used_gas`: unit tests run native code, so it meters host calls only
//! (storage reads and writes by byte, promises and the gas they attach, logs), at near-sdk's test fee schedule. The
//! compute is not metered: the borsh decode of a snapshot, `o.dexes.contains` at a fire, and `update_order`'s
//! per-candidate `s.contains` + `order_dex` + `check` (each a scan of the table: O(table^2) at the update) cost zero
//! here. A delta between two rows is their storage bytes; the on-chain burn is the sandbox's to measure.
use super::v170_deliver::deliver;
use super::v170_frozen::*;
use super::*;
use crate::chain::*;
use crate::upgrade::K_IN_FLIGHT;
use near_sdk::serde_json::{json, Value};

/// A call context at `height` (the mark's window and `pending_live` are block heights).
fn at(pred: &str, pk: Option<PublicKey>, now: u64, height: u64) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .block_height(height)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    testing_env!(b.build());
}

/// The account's own callback receiving `result`, at `height`.
fn cb_at(result: PromiseResult, now: u64, height: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(now)
            .block_height(height)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result]
    );
}

/// The upgrade doors' check, as an outcome.
fn door() -> String {
    std::panic::catch_unwind(crate::upgrade::assert_not_in_flight).map_or_else(
        |e| {
            e.downcast_ref::<String>()
                .cloned()
                .or(e.downcast_ref::<&str>().map(|s| s.to_string()))
                .map(|m| if m.contains("E_IN_FLIGHT") { "E_IN_FLIGHT".to_string() } else { m })
                .unwrap_or_default()
        },
        |_| "open".to_string(),
    )
}

// ======================= C70-78: in_flight() at O(1) =======================

/// C70-78 (§5): `in_flight()` loads no route. Its mocked-VM burn with 48 listed routes (16 Funded + 32 Held,
/// `MAX_OPEN_ROUTES` + `MAX_HELD_LISTED`, the most the index lists, Q-B) equals its burn with none, with no mark open
/// and no order pending (so nothing short-circuits before the routes). Red at 2094835c2: it walked and loaded all 48.
#[test]
fn c70_78_in_flight_loads_no_route() {
    let _c = account_with(&[]);
    let burn = || {
        at(me().as_str(), None, T0 + 1, 1_000);
        let g = env::used_gas().as_gas();
        let f = crate::upgrade::in_flight();
        (f, env::used_gas().as_gas() - g)
    };
    let (f0, g0) = burn();
    // the Held ones first: each is funded (one of the 16 slots) and then held (none)
    for i in 0..MAX_HELD_LISTED {
        let id = format!("h{i:02}");
        funded_buy_route_on(&id, &[DCL]);
        let r = load_route(&id).unwrap();
        save_route(&id, &Route { state: RouteState::Held, ..r }).unwrap();
    }
    for i in 0..MAX_OPEN_ROUTES {
        funded_buy_route_on(&format!("f{i:02}"), &[DCL]);
    }
    assert_eq!(route_index().len(), 48);
    let (f48, g48) = burn();
    println!("C70-78 in_flight() mocked gas: 0 routes {g0}, 48 listed routes {g48}");
    assert!(!f0 && !f48, "nothing in flight");
    assert!(g48 <= g0 + g0 / 100, "flat within 1%: 0 routes {g0}, 48 routes {g48}");
}

/// The four ends of a continuation's `pending` (§5): a pull that brought nothing (`on_cont_pulled`), a refused refund
/// (`on_cont_refund_check`), and `route_done` after a refund pull and after the swap (`on_cont_swapped`). The fire opens
/// a mark (`K_IN_FLIGHT`, its name in the scheduled callback's `mark`), the doors refuse while it is out, and each end
/// clears it. Red at 2094835c2: the fire opened no mark (the door read the route).
#[test]
fn c70_78_a_continuation_is_a_mark_until_each_end() {
    const H0: u64 = 5_000;
    let fired = |m: &str, v: &Value| {
        assert!(v["mark"].is_string(), "{m}: the mark rides in the callback args: {v}");
        assert!(env::storage_has_key(K_IN_FLIGHT), "{m}: a fire mark is open");
        assert_eq!(door(), "E_IN_FLIGHT", "{m}");
    };
    let ended = |what: &str| {
        assert!(!env::storage_has_key(K_IN_FLIGHT), "{what}: the mark is cleared");
        assert!(!crate::upgrade::in_flight(), "{what}");
        assert_eq!(door(), "open", "{what}");
    };
    // 1. the swap step: pulled, swapped, route_done in on_cont_swapped
    let mut c = account_with(&[]);
    let cid = funded_buy_route_on("s1", &[DCL]);
    at(me().as_str(), None, T0 + 1, H0);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), pull_swap(DCL)),
        None,
        crate::tests::rev(U64(cid)),
    );
    let (m, v) = scheduled();
    assert_eq!(m, "on_cont_pulled");
    fired(&m, &v);
    cb_at(ok_str(1_000), T0 + 2, H0 + 1);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_cont_swapped");
    fired(&m, &v);
    cb_at(ok_str(1_000), T0 + 3, H0 + 2);
    deliver(&mut c, &m, &v);
    assert_eq!(c.get_route("s1".into()).unwrap().state, RouteState::Done);
    ended("swapped (route_done)");
    // 2. a pull that brought nothing: on_cont_pulled ends it (route unchanged, retry later)
    let mut c = account_with(&[]);
    let cid = funded_buy_route_on("s2", &[DCL]);
    at(me().as_str(), None, T0 + 1, H0);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), pull_swap(DCL)),
        None,
        crate::tests::rev(U64(cid)),
    );
    let (m, v) = scheduled();
    fired(&m, &v);
    cb_at(ok_str(0), T0 + 2, H0 + 1);
    deliver(&mut c, &m, &v);
    assert_eq!(c.get_route("s2".into()).unwrap().state, RouteState::Funded);
    ended("pull failed");
    // 3. a refund refused (the delivery is in the intents balance): on_cont_refund_check ends it
    let refund_fire = |rid: &str| {
        let mut c = account_with(&[]);
        let cid = funded_buy_route_on(rid, &[DCL]);
        let after = T0 + 2_001 * NS_PER_SEC;
        at(me().as_str(), None, after, H0);
        c.execute_order(
            U64(cid),
            vec![Op::IntentsPull(crate::chain::exec::IntentsPull {
                token: a("wrap.near"),
                amount: U128(NEAR),
            })],
            None,
            crate::tests::rev(U64(cid)),
        );
        let (m, v) = scheduled();
        assert_eq!(m, "on_cont_refund_check");
        fired(&m, &v);
        (c, m, v, after)
    };
    let (mut c, m, v, now) = refund_fire("s3");
    cb_at(ok_str(990), now + 1, H0 + 1);
    deliver(&mut c, &m, &v);
    assert_eq!(events_named("route_refund_refused"), 1);
    ended("refund refused");
    // 4. a refund pulled: on_cont_refund_check passes the mark on, route_done in on_cont_pulled ends it
    let (mut c, m, v, now) = refund_fire("s4");
    cb_at(ok_str(0), now + 1, H0 + 1);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_cont_pulled");
    fired(&m, &v);
    cb_at(ok_str(NEAR), now + 2, H0 + 2);
    deliver(&mut c, &m, &v);
    assert_eq!(c.get_route("s4".into()).unwrap().state, RouteState::Refunded);
    // AUTO_UNWRAP (on by default) turns the refunded wNEAR back into NEAR: that report is a mark of its own
    // (`unwrap_then`, SETTLE_WINDOW_BLOCKS), opened after route_done ended the continuation's
    let (m, v) = scheduled();
    assert_eq!(m, "on_cont_unwrapped");
    let (_, _, _, mark) = super::v170_deliver::raw_borsh::<(String, U128, U128, Option<U64>)>(&v).unwrap();
    assert!(mark.is_some_and(|x| x.0 != H0), "a new window: {mark:?}");
    cb_at(PromiseResult::Successful(vec![]), now + 3, H0 + 3);
    deliver(&mut c, &m, &v);
    ended("refunded (route_done), then its unwrap");
}

/// A continuation whose callback never runs holds the doors for ROUTE_PENDING_TTL_BLOCKS from its fire and no longer
/// (the mark's own window, as `pending_live` bounded it); its route stays `pending` (nothing may clear it).
#[test]
fn c70_78_a_continuation_that_never_lands_holds_until_its_ttl() {
    const H0: u64 = 7_000;
    let mut c = account_with(&[]);
    let cid = funded_buy_route_on("t1", &[DCL]);
    at(me().as_str(), None, T0 + 1, H0);
    c.execute_order(
        U64(cid),
        crate::tests::out_regs(&c, Some(cid), pull_swap(DCL)),
        None,
        crate::tests::rev(U64(cid)),
    );
    assert!(env::storage_has_key(K_IN_FLIGHT), "a fire mark is open");
    at(me().as_str(), None, T0 + 2, H0 + ROUTE_PENDING_TTL_BLOCKS - 1);
    assert_eq!(door(), "E_IN_FLIGHT", "inside its window");
    at(me().as_str(), None, T0 + 3, H0 + ROUTE_PENDING_TTL_BLOCKS);
    assert_eq!(door(), "open", "past its window");
    assert!(c.get_route("t1".into()).unwrap().pending, "the route keeps pending");
}

fn events_named(name: &str) -> usize {
    super::v170_config::events(name).len()
}

// ======================= Q-C: the `["*"]` snapshot, measured =======================

/// A fresh account whose base table has `base` rows (Rhea classic, DCL, Plach, then Rhea classic pools), the fixed
/// allocation made, then `overlay` Rhea classic overlay entries listed through the public sync (`apply_platform_pages`,
/// 8 overlay pages of 28). Returns it with the order venues the dispatch table reads back as live (enabled,
/// orderable, not removed) and the sync's applied count.
fn venues_account(base: usize, overlay: usize) -> (TradingAccount, usize, usize) {
    venues_account_named(base, overlay, |i| format!("ovl{i:03}.near"))
}

/// `venues_account` with the overlay entries' ids named by `id`.
fn venues_account_named(
    base: usize,
    overlay: usize,
    id: fn(usize) -> String,
) -> (TradingAccount, usize, usize) {
    ctx("tt.near", 0, NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, NEAR, T0);
    let mut dexes = vec![
        Dex { id: a(RHEA), kind: DexKind::RheaClassic },
        Dex { id: a(DCL), kind: DexKind::RheaDcl },
        Dex { id: a(PLACH), kind: DexKind::Plach },
    ];
    dexes.extend((3..base).map(|i| Dex { id: a(&format!("base{i:02}.near")), kind: DexKind::RheaClassic }));
    let mut c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        dexes,
        a("wrap.near"),
        None,
        None,
        None,
    );
    super::v170_config::allocated();
    let mut applied = 0;
    if overlay > 0 {
        let entries: Vec<Value> =
            (0..overlay).map(|i| json!({"id": id(i), "idx": i, "family": "RheaClassic"})).collect();
        let raw = super::v170_config::cfg(1, json!({"venues": entries}), json!([]));
        super::v170_config::sync_at(&mut c, &raw, NEAR, T0);
        let d = super::v170_config::synced();
        applied = d["applied"].as_array().map_or(0, |a| a.len());
        assert_eq!(d["refused"].as_array().map_or(0, |a| a.len()), 0, "{d}");
    }
    let live = c.get_effective_venues().iter().filter(|v| v.enabled && v.orderable && !v.removed).count();
    (c, live, applied)
}

/// A device context with `tgas` attached.
fn device_gas(now: u64, tgas: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .block_timestamp(now)
        .block_height(1_000)
        .storage_usage(1_000_000)
        .prepaid_gas(Gas::from_tgas(tgas))
        .build());
}

/// The burn of `f` in the current context (mocked VM gas).
fn burn(f: impl FnOnce()) -> u64 {
    let g = env::used_gas().as_gas();
    f();
    env::used_gas().as_gas() - g
}

fn order_bytes(id: u64) -> usize {
    env::storage_read(&[b"o".as_slice(), &id.to_le_bytes()].concat()).map_or(0, |b| b.len())
}

const MEASURE_TGAS: u64 = 300;

/// One row's figures.
struct Row {
    live: usize,
    applied: usize,
    len: usize,
    bytes: usize,
    update: u64,
    fire: u64,
    through: String,
}

/// One measured order on a fresh account of `base` + `overlay` venues: placed on one venue, then (`wildcard`)
/// updated with `["*"]`, then fired by the device through `venue` (None: the snapshot's last entry, the worst case
/// for its `contains`).
fn measure(base: usize, overlay: usize, wildcard: bool, venue: Option<&str>) -> Row {
    let (mut c, live, applied) = venues_account(base, overlay);
    device_gas(T0 + 1, MEASURE_TGAS);
    let first = venue.unwrap_or(RHEA);
    let exp = U64(T0 + 86_400 * NS_PER_SEC);
    let id = c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), exp, vec![a(first)]).0;
    let mut update = 0;
    if wildcard {
        device_gas(T0 + 2, MEASURE_TGAS);
        let u = update::OrderUpdate {
            order_id: U64(id),
            amount_in: U128(1000),
            min_out: None,
            trigger_meta: None,
            expires_at_ns: None,
            max_out: None,
            min_mid: None,
            max_mid: None,
            dexes: Some(vec!["*".into()]),
            route_mids: None,
            route_edges: None,
        };
        let deadline = U64(T0 + 60 * NS_PER_SEC);
        update = burn(|| c.execute(vec![Op::UpdateOrder(u)], format!("u{id}"), deadline, U128(2 * NEAR)));
    }
    let o = c.get_order(U64(id)).unwrap();
    let through = venue.map_or_else(|| o.dexes.last().unwrap().to_string(), |v| v.to_string());
    let (len, bytes) = (o.dexes.len(), order_bytes(id));
    device_gas(T0 + 3, MEASURE_TGAS);
    let ops = vec![Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(&through),
        amount: U128(1000),
        msg: classic_msg(MEME, "wrap.near", None, 5),
        gas: U64(150 * crate::chain::TGAS),
    }];
    let ops = crate::tests::out_regs(&c, Some(id), ops);
    let fire = burn(|| c.execute_order(U64(id), ops, None, crate::tests::rev(U64(id))));
    assert!(c.get_order(U64(id)).unwrap().pending, "fired through {through}");
    Row { live, applied, len, bytes, update, fire, through }
}

fn tg3(g: u64) -> String {
    format!("{:.3}", g as f64 / 1e12)
}

/// Q-C (CTO 24 Nov 03:43Z: keep the snapshot, measure; C70-28, 1.7.0-inventory.md:544-560): `execute_order` on an
/// order updated with `["*"]` at 24 live venues and at the most the sync path reaches (32 base + 224 overlay =
/// `VENUE_SLOTS` 256), fired through the snapshot's last entry; the same fire on a 1-venue order through the same
/// venue at each count. Prints the fire's metered gas (host calls only, including the gas the fire attaches to its
/// swap and callback: compare rows, not totals), the stored order's bytes and the snapshot's length. A measurement
/// row: it asserts the counts reached and that each fire went through, nothing about flatness.
#[test]
fn qc_measure_wildcard_snapshot_fire() {
    println!("Q-C fire rows (mocked VM used_gas, host calls only, TGas; device fire, {MEASURE_TGAS} TGas attached)");
    println!("live_venues | sync_applied | order | snapshot_len | order_bytes | fire_tgas | through");
    for (base, overlay) in [(24, 0), (32, 224)] {
        let w = measure(base, overlay, true, None);
        println!(
            "{} | {} | [\"*\"] | {} | {} | {} | {}",
            w.live,
            w.applied,
            w.len,
            w.bytes,
            tg3(w.fire),
            w.through
        );
        assert_eq!((w.live, w.applied), (base + overlay, overlay));
        let one = measure(base, overlay, false, Some(&w.through));
        println!(
            "{} | {} | [one] | {} | {} | {} | {}",
            one.live,
            one.applied,
            one.len,
            one.bytes,
            tg3(one.fire),
            one.through
        );
        assert_eq!(one.len, 1);
    }
}

/// Q-C (CTO 24 Nov 04:20Z): the `["*"]` snapshot compares only `token_in` / `token_out` against the list (the allow
/// ids are distinct). On a table that also lists `token_in` (a base row of that id) and at 256 live venues, the stored
/// snapshot equals the pre-change rule's (every allow id, then the two tokens, each once, kept when orderable) and
/// holds `token_in` once.
#[test]
fn qc_wildcard_snapshot_equals_the_old_dedupe() {
    for (base, overlay) in [(4, 0), (32, 224)] {
        let (mut c, _, _) = venues_account(base, overlay);
        // the order's token_in, also a venue id of the table
        let mut dexes = c.dex_allowlist.clone();
        dexes[3] = Dex { id: a(MEME), kind: DexKind::RheaClassic };
        c.dex_allowlist = dexes;
        device_gas(T0 + 1, MEASURE_TGAS);
        let exp = U64(T0 + 86_400 * NS_PER_SEC);
        let id =
            c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), exp, vec![a(RHEA)]).0;
        device_gas(T0 + 2, MEASURE_TGAS);
        let u = update::OrderUpdate {
            order_id: U64(id),
            amount_in: U128(1000),
            min_out: None,
            trigger_meta: None,
            expires_at_ns: None,
            max_out: None,
            min_mid: None,
            max_mid: None,
            dexes: Some(vec!["*".into()]),
            route_mids: None,
            route_edges: None,
        };
        c.execute(vec![Op::UpdateOrder(u)], format!("u{id}"), U64(T0 + 60 * NS_PER_SEC), U128(2 * NEAR));
        let got = c.get_order(U64(id)).unwrap().dexes.clone();
        // the pre-change rule (update.rs at 2094835c2: every candidate compared to the list), over the listed ids
        let d = c.dispatch(T0 + 2);
        let on = |v: &AccountId| {
            crate::order_dex(&d, v) && d.check(v.as_str(), platform::dispatch::Use::order(false)).is_ok()
        };
        let mut old: Vec<AccountId> = vec![];
        for v in d.listed_ids().iter().chain([&a(MEME), &a("wrap.near")]) {
            if !old.contains(v) && on(v) {
                old.push(v.clone());
            }
        }
        assert_eq!(got, old, "base {base} + overlay {overlay}");
        assert_eq!(got.iter().filter(|v| v.as_str() == MEME).count(), 1, "token_in once");
        assert_eq!(got.len(), base + overlay, "every live venue, token_in among them");
    }
}

/// W5 (Q-C condition 2, card queue-contract): `update_order(["*"])` at 256 live venues resolves each venue once and
/// reads its row once, whichever check asks (`kept`, `order_dex`'s `order_venue` and `kind_in`, `check`). Red before
/// W5: `resolve` ran in `kept`, then again in each of `order_venue`, `kind_in` and `check` (4 runs a venue).
#[test]
fn qc_wildcard_update_resolves_each_venue_once() {
    let (mut c, live, _) = venues_account(32, 224);
    device_gas(T0 + 1, MEASURE_TGAS);
    let exp = U64(T0 + 86_400 * NS_PER_SEC);
    let id = c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), exp, vec![a(RHEA)]).0;
    device_gas(T0 + 2, MEASURE_TGAS);
    let u = update::OrderUpdate {
        order_id: U64(id),
        amount_in: U128(1000),
        min_out: None,
        trigger_meta: None,
        expires_at_ns: None,
        max_out: None,
        min_mid: None,
        max_mid: None,
        dexes: Some(vec!["*".into()]),
        route_mids: None,
        route_edges: None,
    };
    platform::dispatch::take_counts();
    c.execute(vec![Op::UpdateOrder(u)], format!("u{id}"), U64(T0 + 60 * NS_PER_SEC), U128(2 * NEAR));
    let [calls, runs, rows, flags] = platform::dispatch::take_counts();
    let n = c.get_order(U64(id)).unwrap().dexes.len();
    let per = |x: u32| x as f64 / live as f64;
    println!(
        "W5 update_order([\"*\"]) at {live} live venues: resolve called {calls} ({:.2} a venue), run {runs} ({:.2}); \
         {rows} row reads ({:.2}), {flags} flag reads; snapshot {n}",
        per(calls),
        per(runs),
        per(rows)
    );
    assert_eq!(n, live, "every live venue");
    // the two tokens (not venues here) are resolved once each too
    assert!(runs as usize <= live + 2, "resolve runs {runs} at {live} venues: more than once a venue");
    // each venue's row, plus the few parents (`near`, the base ids' parents) and the tokens' rows
    assert!(rows as usize <= live + 8, "row reads {rows} at {live} venues: more than once a venue");
}

/// Q-C: `update_order(["*"])` at 24 and at the most live venues the sync path reaches (256), its burn against the
/// gas the execute attached (MEASURE_TGAS 300: no client builds an UpdateOrder yet, none in packages/, apps/ or
/// services/; 300 is 1.6.0's transaction gas, packages/trade/src/fee-hop.ts:13). Host calls only: its O(table^2)
/// candidate scan (update.rs:124-130) is not metered here. Prints, asserts nothing about flatness.
#[test]
fn qc_measure_wildcard_update() {
    for (base, overlay) in [(24, 0), (32, 224)] {
        let w = measure(base, overlay, true, None);
        println!(
            "Q-C update_order([\"*\"]) at {} live venues: {} TGas of {MEASURE_TGAS} attached (mocked VM, host calls only); \
             snapshot {}, order {} B",
            w.live,
            tg3(w.update),
            w.len,
            w.bytes
        );
    }
}

/// W2b (CTO 24 Nov 16:33Z): `update_order(["*"])` at 256 live venues reads the 9 page indices and no venue row of the
/// table (each index carries its rows as the rule reads them, `records::Snap`): the only rows read by id are the
/// order's two tokens (`qc_wildcard_update_reads_only_the_tokens_rows`), each once. The snapshot is the table's every live venue. Red before W2b: one row read per listed venue (W5: 256 + the parents + the tokens).
#[test]
fn qc_wildcard_update_reads_the_indices_not_the_rows() {
    let (mut c, live, _) = venues_account(32, 224);
    device_gas(T0 + 1, MEASURE_TGAS);
    let exp = U64(T0 + 86_400 * NS_PER_SEC);
    let id = c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), exp, vec![a(RHEA)]).0;
    device_gas(T0 + 2, MEASURE_TGAS);
    let u = update::OrderUpdate {
        order_id: U64(id),
        amount_in: U128(1000),
        min_out: None,
        trigger_meta: None,
        expires_at_ns: None,
        max_out: None,
        min_mid: None,
        max_mid: None,
        dexes: Some(vec!["*".into()]),
        route_mids: None,
        route_edges: None,
    };
    platform::reads_take();
    c.execute(vec![Op::UpdateOrder(u)], format!("u{id}"), U64(T0 + 60 * NS_PER_SEC), U128(2 * NEAR));
    let read = platform::reads_take();
    let listed = c.get_order(U64(id)).unwrap().dexes.clone();
    let rows: Vec<String> = read
        .iter()
        .filter(|k| k.starts_with(platform::records::K_VROW))
        .map(|k| String::from_utf8_lossy(&k[2..]).into_owned())
        .collect();
    let indices = read.iter().filter(|k| k.starts_with(platform::records::K_VIDX)).count();
    println!("W2b update_order([\"*\"]) at {live} live venues: {indices} index reads, row reads {rows:?}");
    assert_eq!(listed.len(), live, "every live venue");
    // the tokens and the one-label parents of the listed ids and the tokens (none is in an index: no overlay row)
    let tokens = [MEME, "wrap.near"];
    let parents: Vec<&str> = listed
        .iter()
        .map(|v| v.as_str())
        .chain(tokens)
        .filter_map(platform::dispatch::label_parent)
        .collect();
    assert!(
        rows.iter().all(|r| tokens.contains(&r.as_str()) || parents.contains(&r.as_str())),
        "a row read that is neither a token nor a parent: {rows:?}"
    );
    let distinct: std::collections::BTreeSet<&String> = rows.iter().collect();
    assert_eq!(distinct.len(), rows.len(), "a row read twice: {rows:?}");
    assert!(
        rows.iter().all(|r| !listed.iter().any(|v| v.as_str() == r)),
        "a listed venue's row read: {rows:?}"
    );
    assert_eq!(indices, 9, "the base index and the 8 overlay indices, once each");
}

/// W2c (CTO 24 Nov 21:14Z point 6: `["*"]`'s gas does not grow with the live rows): `["*"]` reads no venue row by id
/// but the order's two tokens. The parent row of a venue with an exact overlay row can't change its answer (I1: an
/// exact overlay row never sits under a label row, live or recovery; `Dispatch::resolve_now`), so `snapshot` doesn't
/// read it. Here 224 live overlay ids under 224 distinct parents no index lists. Red before (W2b, 5dc2858ee): 224
/// parent reads + the two tokens' rows (`resolve` read each parent for an older generation's recovery row, Q-H).
#[test]
fn qc_wildcard_update_reads_only_the_tokens_rows() {
    let (mut c, live, _) = venues_account_named(32, 224, |i| format!("v{i:03}.p{i:03}.near"));
    device_gas(T0 + 1, MEASURE_TGAS);
    let exp = U64(T0 + 86_400 * NS_PER_SEC);
    let id = c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), exp, vec![a(RHEA)]).0;
    device_gas(T0 + 2, MEASURE_TGAS);
    let u = update::OrderUpdate {
        order_id: U64(id),
        amount_in: U128(1000),
        min_out: None,
        trigger_meta: None,
        expires_at_ns: None,
        max_out: None,
        min_mid: None,
        max_mid: None,
        dexes: Some(vec!["*".into()]),
        route_mids: None,
        route_edges: None,
    };
    platform::reads_take();
    c.execute(vec![Op::UpdateOrder(u)], format!("u{id}"), U64(T0 + 60 * NS_PER_SEC), U128(2 * NEAR));
    let read = platform::reads_take();
    let listed = c.get_order(U64(id)).unwrap().dexes.clone();
    let rows: std::collections::BTreeSet<String> = read
        .iter()
        .filter(|k| k.starts_with(platform::records::K_VROW))
        .map(|k| String::from_utf8_lossy(&k[2..]).into_owned())
        .collect();
    let parents = rows.iter().filter(|r| r.starts_with('p')).count();
    println!("W2c update_order([\"*\"]) at {live} live venues under distinct parents: {} row reads ({parents} parents)", rows.len());
    assert_eq!(listed.len(), live, "every live venue");
    let want: std::collections::BTreeSet<String> = [MEME, "wrap.near"].map(String::from).into();
    assert_eq!(rows, want, "the tokens' rows, no other");
}
