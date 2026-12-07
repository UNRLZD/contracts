//! Unit + property tests (native, mocked blockchain). Sandbox tests live in contracts/tests.
use super::msg::{self, Ctx, DexKind, Swap};
use super::policy::*;
use super::*;
use near_sdk::mock::MockAction;
use near_sdk::test_utils::{get_created_receipts, get_logs, VMContextBuilder};
use near_sdk::testing_env;
use near_sdk::PromiseResult;
use proptest::prelude::*;

const NEAR: u128 = 1_000_000_000_000_000_000_000_000;
const T0: u64 = 1_800_000_000_000_000_000;
/// v1.4.1 (D5): 00:00 UTC of T0's day (the daily window start).
const D0: u64 = T0 - T0 % (86_400 * 1_000_000_000);
/// Mocked storage usage; LOCKED yocto of the balance is storage stake (not liquid).
const STORAGE_BYTES: u64 = 1_000;
const LOCKED: u128 = STORAGE_BYTES as u128 * 10_000_000_000_000_000_000;
/// v1.2.1: the daily gas tally record ("gd" + 24 bytes + 40 per record) locks this much.
const GD_LOCK: u128 = (2 + 24 + 40) * 10_000_000_000_000_000_000;

fn a(s: &str) -> AccountId {
    s.parse().unwrap()
}

// ======================= msg parsers: real router fixtures =======================

#[derive(near_sdk::serde::Deserialize)]
#[serde(crate = "near_sdk::serde")]
struct Fixture {
    name: String,
    /// RheaClassic | RheaDcl | Plach (ft_transfer_call msg) | PlachNear (deposit_near operations)
    kind: String,
    token: String,
    msg: String,
    expect_min_out: String,
    out_is_near: bool,
}

fn kind_of(k: &str) -> Option<DexKind> {
    match k {
        "RheaClassic" => Some(DexKind::RheaClassic),
        "RheaDcl" => Some(DexKind::RheaDcl),
        "Plach" => Some(DexKind::Plach),
        _ => None,
    }
}

/// The referrer/referral_id a captured router msg names (router default: intear's).
fn referrer_of(msg: &str) -> AccountId {
    let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_str(msg).unwrap_or_default();
    let r = v.get("referral_id").or(v.get("referrer")).or(v.get("Swap").and_then(|s| s.get("referral_id")));
    a(r.and_then(|x| x.as_str()).unwrap_or("none.near"))
}

fn parse_fixture(f: &Fixture, m: &str, me: &AccountId) -> Result<Swap, &'static str> {
    let r = referrer_of(&f.msg);
    match kind_of(&f.kind) {
        Some(k) => {
            let (wrap, t) = (a("wrap.near"), a(&f.token));
            msg::parse(k, m, &Ctx { self_id: me, wrap: &wrap, token_in: &t, referrer: &r })
        }
        None => msg::parse_plach_near(m, me, &a("wrap.near"), &r),
    }
}

fn fixtures() -> Vec<Fixture> {
    near_sdk::serde_json::from_str(include_str!("../tests/fixtures/router_msgs.json")).unwrap()
}

#[test]
fn real_router_msgs_parse_to_router_worst_case() {
    let fx = fixtures();
    assert!(fx.len() >= 20);
    let me = a("aaaa.near");
    let mut kinds = std::collections::BTreeMap::new();
    for f in &fx {
        let s = parse_fixture(f, &f.msg, &me).unwrap_or_else(|e| panic!("{}: {e}", f.name));
        assert_eq!(s.min_out.to_string(), f.expect_min_out, "{}", f.name);
        assert_eq!(s.out_is_near, f.out_is_near, "{}", f.name);
        *kinds.entry(f.kind.clone()).or_insert(0) += 1;
    }
    assert_eq!(kinds.len(), 4, "every DEX kind + Plach deposit_near covered: {kinds:?}");
}

#[test]
fn real_msgs_rejected_by_wrong_dex_parser() {
    let (me, wrap) = (a("aaaa.near"), a("wrap.near"));
    for f in fixtures() {
        let t = if f.token == "near" { a("wrap.near") } else { a(&f.token) };
        for k in [DexKind::RheaClassic, DexKind::RheaDcl] {
            if Some(k) != kind_of(&f.kind) {
                let rf = referrer_of(&f.msg);
                let r =
                    msg::parse(k, &f.msg, &Ctx { self_id: &me, wrap: &wrap, token_in: &t, referrer: &rf });
                assert_eq!(r, Err("E_BAD_MSG"), "{} as {k:?}", f.name);
            }
        }
        if !f.kind.starts_with("Plach") {
            assert_eq!(
                msg::parse_plach_near(&f.msg, &me, &a("wrap.near"), &referrer_of(&f.msg)),
                Err("E_BAD_MSG"),
                "{}",
                f.name
            );
        }
    }
}

#[test]
fn plach_near_buy_rules() {
    let me = a("me.near");
    let buy = |ops: &str| format!(r#"{{"operations":[{ops}],"referrer":"r.near"}}"#);
    let sw = r#"{"SwapSimple":{"dex_id":"d/xyk","message":"AA==","asset_in":"near","asset_out":"nep141:m.near","amount":{"Amount":{"ExactIn":"10"}},"constraint":"7"}}"#;
    let wd = |to: &str, at: &str| {
        format!(
            r#"{{"Withdraw":{{"asset_id":"nep141:m.near","amount":{{"Full":{{"at_least":{at}}}}},"to":{to},"rescue_address":null}}}}"#
        )
    };
    assert_eq!(
        msg::parse_plach_near(
            &buy(&[sw, &wd("null", r#""7""#)].join(",")),
            &me,
            &a("wrap.near"),
            &a("r.near")
        ),
        Ok(Swap { out_is_near: false, min_out: 7, out: "m.near".into() })
    );
    assert_eq!(
        msg::parse_plach_near(
            &buy(&[sw, &wd(r#""evil.near""#, r#""7""#)].join(",")),
            &me,
            &a("wrap.near"),
            &a("r.near")
        ),
        Err("E_RECIPIENT")
    );
    assert_eq!(msg::parse_plach_near(&buy(sw), &me, &a("wrap.near"), &a("r.near")), Err("E_BAD_MSG")); // output never withdrawn
    let sw0 = sw.replace(r#""constraint":"7""#, r#""constraint":null"#);
    assert_eq!(
        msg::parse_plach_near(
            &buy(&[sw0.as_str(), &wd("null", "null")].join(",")),
            &me,
            &a("wrap.near"),
            &a("r.near")
        ),
        Err("E_MIN_OUT")
    );
    let cyc = sw.replace("nep141:m.near", "near");
    assert_eq!(msg::parse_plach_near(&buy(&cyc), &me, &a("wrap.near"), &a("r.near")), Err("E_BAD_MSG"));
    // untagged bare-array DepositMessage form is not accepted (router never sends it)
    assert_eq!(
        msg::parse_plach_near(&format!("[{sw}]"), &me, &a("wrap.near"), &a("r.near")),
        Err("E_BAD_MSG")
    );
    // trailing garbage after the object is rejected (msg is spliced raw into args)
    let ok = buy(&[sw, &wd("null", r#""7""#)].join(","));
    assert_eq!(
        msg::parse_plach_near(&format!(r#"{ok},"x":1"#), &me, &a("wrap.near"), &a("r.near")),
        Err("E_BAD_MSG")
    );
}

fn ctx_parse(kind: DexKind, m: &str, token: &str) -> Result<Swap, &'static str> {
    let (me, wrap, t) = (a("me.near"), a("wrap.near"), a(token));
    msg::parse(kind, m, &Ctx { self_id: &me, wrap: &wrap, token_in: &t, referrer: &a("r.near") })
}

const RHEA_SELL: &str = r#"{"force":0,"actions":[{"pool_id":1,"token_in":"x.near","token_out":"y.near","amount_in":"10","amount_out":"0","min_amount_out":"0"},{"pool_id":2,"token_in":"y.near","token_out":"wrap.near","amount_out":"0","min_amount_out":"7"},{"pool_id":3,"token_in":"x.near","token_out":"wrap.near","amount_in":"5","min_amount_out":"3"}],"skip_unwrap_near":false,"referral_id":"r.near"}"#;

#[test]
fn rhea_sums_final_token_outputs() {
    assert_eq!(
        ctx_parse(DexKind::RheaClassic, RHEA_SELL, "x.near"),
        Ok(Swap { out_is_near: true, min_out: 10, out: "wrap.near".into() })
    );
}

#[test]
fn rhea_rejections() {
    let k = DexKind::RheaClassic;
    let one = |extra: &str, act_extra: &str, min: &str, tin: &str, tout: &str| {
        format!(
            r#"{{"actions":[{{"pool_id":1,"token_in":"{tin}","token_out":"{tout}","min_amount_out":"{min}"{act_extra}}}]{extra}}}"#
        )
    };
    assert!(ctx_parse(k, &one("", "", "5", "x.near", "wrap.near",), "x.near").is_ok());
    // unknown top-level / action fields
    assert_eq!(
        ctx_parse(k, &one(r#","client_echo":"x""#, "", "5", "x.near", "wrap.near"), "x.near"),
        Err("E_BAD_MSG")
    );
    assert_eq!(
        ctx_parse(k, &one("", r#","max_amount_in":"5""#, "5", "x.near", "wrap.near"), "x.near"),
        Err("E_BAD_MSG")
    );
    // output recipient must be self
    assert_eq!(
        ctx_parse(k, &one(r#","swap_out_recipient":"evil.near""#, "", "5", "x.near", "wrap.near"), "x.near"),
        Err("E_RECIPIENT")
    );
    assert!(ctx_parse(
        k,
        &one(r#","swap_out_recipient":"me.near""#, "", "5", "x.near", "wrap.near"),
        "x.near"
    )
    .is_ok());
    // min_out 0
    assert_eq!(ctx_parse(k, &one("", "", "0", "x.near", "wrap.near"), "x.near"), Err("E_MIN_OUT"));
    // swap-by-output amount_out != 0
    assert_eq!(
        ctx_parse(k, &one("", r#","amount_out":"9""#, "5", "x.near", "wrap.near"), "x.near"),
        Err("E_BAD_MSG")
    );
    // output == input token (cycle)
    assert_eq!(ctx_parse(k, &one("", "", "5", "x.near", "x.near"), "x.near"), Err("E_BAD_MSG"));
    assert_eq!(ctx_parse(k, &one("", "", "5", "wrap.near", "y.near"), "y.near"), Err("E_BAD_MSG"));
    // empty actions, malformed, duplicate key, number instead of string
    assert_eq!(ctx_parse(k, r#"{"actions":[]}"#, "x.near"), Err("E_BAD_MSG"));
    assert_eq!(ctx_parse(k, "{", "x.near"), Err("E_BAD_MSG"));
    assert_eq!(ctx_parse(k, "", "x.near"), Err("E_BAD_MSG"));
    assert_eq!(
        ctx_parse(
            k,
            r#"{"actions":[{"pool_id":1,"token_in":"x.near","token_out":"wrap.near","min_amount_out":"5","min_amount_out":"6"}]}"#,
            "x.near"
        ),
        Err("E_BAD_MSG")
    );
    assert_eq!(
        ctx_parse(
            k,
            r#"{"actions":[{"pool_id":1,"token_in":"x.near","token_out":"wrap.near","min_amount_out":5}]}"#,
            "x.near"
        ),
        Err("E_BAD_MSG")
    );
    // overflowing sum
    let max = u128::MAX;
    let m = format!(
        r#"{{"actions":[{{"pool_id":1,"token_in":"x.near","token_out":"wrap.near","min_amount_out":"{max}"}},{{"pool_id":2,"token_in":"x.near","token_out":"wrap.near","min_amount_out":"1"}}]}}"#
    );
    assert_eq!(ctx_parse(k, &m, "x.near"), Err("E_BAD_MSG"));
    // final token consumed by a later hop
    let m = r#"{"actions":[{"pool_id":1,"token_in":"x.near","token_out":"y.near","min_amount_out":"5"},{"pool_id":2,"token_in":"y.near","token_out":"z.near","min_amount_out":"0"},{"pool_id":3,"token_in":"z.near","token_out":"y.near","min_amount_out":"1"}]}"#;
    assert_eq!(ctx_parse(k, m, "x.near"), Err("E_BAD_MSG"));
}

#[test]
fn dcl_cases() {
    let k = DexKind::RheaDcl;
    let ok = r#"{"Swap":{"pool_ids":["x.near|wrap.near|100"],"output_token":"wrap.near","min_output_amount":"42","skip_unwrap_near":false}}"#;
    assert_eq!(
        ctx_parse(k, ok, "x.near"),
        Ok(Swap { out_is_near: true, min_out: 42, out: "wrap.near".into() })
    );
    let buy = r#"{"Swap":{"pool_ids":["wrap.near|x.near|100"],"output_token":"x.near","min_output_amount":"42","referral_id":"r.near","client_id":"c"}}"#;
    assert_eq!(
        ctx_parse(k, buy, "wrap.near"),
        Ok(Swap { out_is_near: false, min_out: 42, out: "x.near".into() })
    );
    for bad in [
        r#"{"SwapByOutput":{"pool_ids":["a"],"output_token":"wrap.near","output_amount":"5"}}"#,
        r#"{"Swap":{"pool_ids":[],"output_token":"wrap.near","min_output_amount":"42"}}"#,
        r#"{"Swap":{"pool_ids":["a"],"output_token":"wrap.near","min_output_amount":"42","recipient":"evil.near"}}"#,
        r#"{"Swap":{"pool_ids":["a"],"output_token":"x.near","min_output_amount":"42"}}"#, // output == input
        r#"{"Swap":{"pool_ids":["a"],"output_token":"wrap.near"}}"#,
        r#"{"LimitOrder":{}}"#,
    ] {
        assert_eq!(ctx_parse(k, bad, "x.near"), Err("E_BAD_MSG"), "{bad}");
    }
    let zero = r#"{"Swap":{"pool_ids":["x.near|wrap.near|100"],"output_token":"wrap.near","min_output_amount":"0"}}"#;
    assert_eq!(ctx_parse(k, zero, "x.near"), Err("E_MIN_OUT"));
}

fn plach(ops: &str) -> String {
    format!(r#"{{"operations":[{ops}],"referrer":"r.near"}}"#)
}
const P_SWAP: &str = r#"{"SwapSimple":{"dex_id":"d/xyk","message":"AA==","asset_in":"nep141:x.near","asset_out":"near","amount":{"Amount":{"ExactIn":"10"}},"constraint":"7"}}"#;

#[test]
fn plach_cases() {
    let k = DexKind::Plach;
    let w = |amount: &str, extra: &str| {
        format!(
            r#"{{"Withdraw":{{"asset_id":"near","amount":{amount},"to":null,"rescue_address":null{extra}}}}}"#
        )
    };
    let full = w(r#"{"Full":{"at_least":"5"}}"#, "");
    assert_eq!(
        ctx_parse(k, &plach(&[P_SWAP, &full].join(",")), "x.near"),
        Ok(Swap { out_is_near: true, min_out: 7, out: "wrap.near".into() })
    );
    let full9 = w(r#"{"Full":{"at_least":"9"}}"#, "");
    assert_eq!(ctx_parse(k, &plach(&[P_SWAP, &full9].join(",")), "x.near").unwrap().min_out, 9);
    let exact = w(r#"{"Exact":"3"}"#, "");
    assert_eq!(ctx_parse(k, &plach(&[P_SWAP, &exact].join(",")), "x.near").unwrap().min_out, 3);
    // no withdraw of output -> tokens would stay on the DEX
    assert_eq!(ctx_parse(k, &plach(P_SWAP), "x.near"), Err("E_BAD_MSG"));
    // recipients
    let to_evil = w(r#"{"Full":{"at_least":"5"}}"#, "").replace(r#""to":null"#, r#""to":"evil.near""#);
    assert_eq!(ctx_parse(k, &plach(&[P_SWAP, &to_evil].join(",")), "x.near"), Err("E_RECIPIENT"));
    let rescue_evil = full.replace(r#""rescue_address":null"#, r#""rescue_address":"evil.near""#);
    assert_eq!(ctx_parse(k, &plach(&[P_SWAP, &rescue_evil].join(",")), "x.near"), Err("E_RECIPIENT"));
    let to_me = full.replace(r#""to":null"#, r#""to":"me.near""#);
    assert!(ctx_parse(k, &plach(&[P_SWAP, &to_me].join(",")), "x.near").is_ok());
    // other op types, PreviousSwapOutput, double withdraw, unknown fields
    for bad in [
        plach(
            &[
                P_SWAP,
                &full,
                r#"{"TransferAsset":{"to":{"Account":"evil.near"},"asset_id":"near","amount":"1"}}"#,
            ]
            .join(","),
        ),
        plach(
            &[P_SWAP, &full, r#"{"DexCall":{"dex_id":"d","method":"m","args":"","attached_assets":{}}}"#]
                .join(","),
        ),
        plach(&[P_SWAP, &w(r#""PreviousSwapOutput""#, "")].join(",")),
        plach(&[P_SWAP, &full, &full].join(",")),
        plach(&[P_SWAP, &w(r#"{"Full":{"at_least":"5"}}"#, r#","extra":1"#)].join(",")),
        r#"{"operations":[],"referrer":null}"#.to_string(),
        format!(r#"{{"operations":[{P_SWAP},{full}],"evil":1}}"#),
    ] {
        assert_eq!(ctx_parse(k, &bad, "x.near"), Err("E_BAD_MSG"), "{bad}");
    }
    // zero guarantee
    let none = w(r#"{"Full":{"at_least":null}}"#, "");
    let s0 = P_SWAP.replace(r#""constraint":"7""#, r#""constraint":null"#);
    assert_eq!(ctx_parse(k, &plach(&[s0.as_str(), &none].join(",")), "x.near"), Err("E_MIN_OUT"));
    // wrap asset counts as NEAR; ExactOut guarantees its amount
    let s_wrap = P_SWAP
        .replace(r#""asset_out":"near""#, r#""asset_out":"nep141:wrap.near""#)
        .replace(r#"{"ExactIn":"10"}"#, r#"{"ExactOut":"11"}"#);
    let w_wrap = none.replace(r#""asset_id":"near""#, r#""asset_id":"nep141:wrap.near""#);
    assert_eq!(
        ctx_parse(k, &plach(&[s_wrap.as_str(), &w_wrap].join(",")), "x.near"),
        Ok(Swap { out_is_near: true, min_out: 11, out: "wrap.near".into() })
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]
    #[test]
    fn parsers_never_panic_on_arbitrary_input(s in ".{0,400}", k in 0u8..4) {
        if k == 3 {
            let _ = msg::parse_plach_near(&s, &a("me.near"), &a("wrap.near"), &a("r.near"));
        } else {
            let kind = [DexKind::RheaClassic, DexKind::RheaDcl, DexKind::Plach][k as usize];
            let _ = ctx_parse(kind, &s, "x.near");
        }
    }

    #[test]
    fn parsers_never_panic_on_mutated_real_msgs(idx in 0usize..64, pos in any::<prop::sample::Index>(),
                                              byte in any::<u8>(), mode in 0u8..3) {
        let fx = fixtures();
        let f = &fx[idx % fx.len()];
        let mut b = f.msg.clone().into_bytes();
        let i = pos.index(b.len());
        match mode { 0 => b[i] = byte, 1 => { b.remove(i); }, _ => b.insert(i, byte) }
        if let Ok(m) = String::from_utf8(b) {
            if let Ok(s) = parse_fixture(f, &m, &a("aaaa.near")) {
                prop_assert!(s.min_out > 0);
            }
        }
    }

    #[test]
    fn rhea_recipient_never_other_than_self(r in "[a-z]{2,10}\\.near") {
        let m = format!(r#"{{"actions":[{{"pool_id":1,"token_in":"x.near","token_out":"wrap.near","min_amount_out":"5"}}],"swap_out_recipient":"{r}"}}"#);
        let res = ctx_parse(DexKind::RheaClassic, &m, "x.near");
        prop_assert_eq!(res.is_ok(), r == "me.near");
    }
}

// ======================= policy =======================

/// v1.7 (WP4, T4): a cap raise to `to` as 1.4.5-1.6.0's `owner_set_caps` left it pending, active at
/// `at` (`cp`), with its base bound to it (`cb`) when `bound`.
fn legacy_raise(c: &TradingAccount, to: Caps, at: u64, bound: bool) {
    let p = PendingCaps { caps: to, active_at_ns: U64(at) };
    env::storage_write(K_PENDING_CAPS, &near_sdk::borsh::to_vec(&p).unwrap());
    if bound {
        env::storage_write(K_PENDING_BASE, &near_sdk::borsh::to_vec(&(c.caps.clone(), p)).unwrap());
    }
}

/// v1.7 (WP4, D2): destination `id` still pending until `at`, as 1.4.1-1.6.0 added it.
fn legacy_pending_dest(id: u32, at: u64) {
    let mut d = crate::intents::dests();
    for (i, x) in d.list.iter_mut() {
        if *i == id {
            x.active_at_ns = U64(at);
        }
    }
    crate::intents::save_dests(&d);
}

fn caps(t: u128, d: u128) -> Caps {
    Caps { max_trade_yocto: U128(t), daily_cap_yocto: U128(d) }
}

#[test]
fn expiry_bounds() {
    assert_eq!(check_expiry(100, 99), Err("E_EXPIRED"));
    assert_eq!(check_expiry(100, 100), Ok(()));
    assert_eq!(check_expiry(100, 100 + MAX_EXPIRY_AHEAD_NS), Ok(()));
    assert_eq!(check_expiry(100, 101 + MAX_EXPIRY_AHEAD_NS), Err("E_EXPIRY_TOO_FAR"));
    assert_eq!(check_expiry(u64::MAX - 1, u64::MAX), Ok(()));
}

#[test]
fn dedupe_and_eviction() {
    let mut s = SeenOrders::default();
    assert_eq!(s.insert("a".into(), 200, 100), Ok(()));
    assert_eq!(s.insert("a".into(), 250, 150), Err("E_DUPLICATE"));
    assert_eq!(s.insert("a".into(), 250, 200), Err("E_DUPLICATE")); // expiry inclusive
    assert!(s.contains("a", 200) && !s.contains("a", 201));
    assert_eq!(s.insert("".into(), 250, 100), Err("E_BAD_ORDER_ID"));
    assert_eq!(s.insert("x".repeat(65), 250, 100), Err("E_BAD_ORDER_ID"));
    assert_eq!(s.insert("x".repeat(64), 250, 100), Ok(()));
    // fill to capacity with unexpired entries -> reject
    let mut s = SeenOrders::default();
    for i in 0..MAX_SEEN_ORDERS {
        s.insert(format!("o{i}"), 1000, 10).unwrap();
    }
    assert_eq!(s.insert("new".into(), 1000, 10), Err("E_ORDERS_FULL"));
    // once they expire they are evicted and storage shrinks
    assert_eq!(s.insert("new".into(), 2000, 1001), Ok(()));
    assert_eq!(s.0.len(), 1);
}

#[test]
fn caps_trade_daily_and_rollover() {
    let c = caps(10, 25);
    let mut d = Day { start_ns: 0, spent_yocto: 0 };
    assert_eq!(check_caps(&mut d, &c, 1, 11, 11), Err("E_CAP_TRADE")); // max_in > cap
    assert_eq!(check_caps(&mut d, &c, 1, 6, 5), Err("E_CAP_TRADE")); // spend > max_in
    assert_eq!(check_caps(&mut d, &c, 1, 10, 10), Ok(()));
    assert_eq!(check_caps(&mut d, &c, 2, 10, 10), Ok(()));
    assert_eq!(check_caps(&mut d, &c, 3, 6, 10), Err("E_CAP_DAILY"));
    assert_eq!(d.spent_yocto, 20); // failed check does not commit
    assert_eq!(check_caps(&mut d, &c, 3, 5, 10), Ok(()));
    assert_eq!(check_caps(&mut d, &c, DAY_NS - 1, 1, 10), Err("E_CAP_DAILY"));
    assert_eq!(check_caps(&mut d, &c, DAY_NS, 10, 10), Ok(())); // window rolls at exactly +24h
    assert_eq!(d, Day { start_ns: DAY_NS, spent_yocto: 10 });
    let mut d = Day { start_ns: 0, spent_yocto: u128::MAX };
    assert_eq!(check_caps(&mut d, &caps(u128::MAX, u128::MAX), 1, 1, 1), Err("E_CAP_DAILY"));
}

#[test]
fn gas_reserve_lower() {
    let p = 300 * TGAS;
    // check_gas keeps GAS_OVERHEAD 26 TGas (Phase 3 re-pin; 28 at W24; 19 at WP5b Q-E: 281; 15 before: 285)
    assert_eq!(check_gas(4, 274 * TGAS, p), Ok(()));
    assert_eq!(check_gas(4, 274 * TGAS + 1, p), Err("E_GAS"));
    assert_eq!(check_gas(5, 1, p), Err("E_GAS"));
    assert_eq!(check_gas(1, 1, 10 * TGAS), Err("E_GAS"));
    assert_eq!(check_reserve(RESERVE + 5, 5), Ok(()));
    assert_eq!(check_reserve(RESERVE + 5, 6), Err("E_RESERVE"));
    assert_eq!(check_reserve(1, 2), Err("E_RESERVE"));
    assert_eq!(check_lower(&caps(10, 20), &caps(10, 20)), Ok(()));
    assert_eq!(check_lower(&caps(10, 20), &caps(5, 1)), Ok(()));
    assert_eq!(check_lower(&caps(10, 20), &caps(11, 1)), Err("E_CAP_RAISE"));
    assert_eq!(check_lower(&caps(10, 20), &caps(1, 21)), Err("E_CAP_RAISE"));
}

#[test]
fn mul_div_edges() {
    assert_eq!(mul_div(u128::MAX, u128::MAX, u128::MAX), u128::MAX);
    assert_eq!(mul_div(u128::MAX, 1, u128::MAX), 1);
    assert_eq!(mul_div(u128::MAX, u128::MAX - 1, u128::MAX), u128::MAX - 1);
    assert_eq!(mul_div(10u128.pow(22), 10u128.pow(32) / 3, 10u128.pow(32)), 10u128.pow(22) / 3);
    assert_eq!(mul_div(5, 0, 7), 0);
    assert_eq!(mul_div(5, 7, 0), 0);
}

#[test]
fn fee_math() {
    assert_eq!(bps(10_000, 100), 100);
    assert_eq!(bps(9_999, 100), 99); // floor
    assert_eq!(bps(99, 100), 0);
    assert_eq!(bps(NEAR, 30), NEAR * 30 / 10_000);
    assert_eq!(bps(u128::MAX, 100), u128::MAX / 100); // no overflow
    assert_eq!(bps(12345, 0), 0);
}

proptest! {
    #[test]
    fn bps_is_exact_floor(x in any::<u128>(), b in 0u16..=100) {
        let exact = x.checked_mul(b as u128).map(|p| p / 10_000);
        if let Some(e) = exact { prop_assert_eq!(bps(x, b), e); }
        prop_assert!(bps(x, b) <= x / 100);
    }

    #[test]
    fn mul_div_exact(a_ in any::<u128>(), b in any::<u128>(), c in 1u128..) {
        let (b, c) = if b <= c { (b, c) } else { (c, b) };
        let r = mul_div(a_, b, c);
        prop_assert!(r <= a_);
        if let Some(p) = a_.checked_mul(b) { prop_assert_eq!(r, p / c); }
        if b == c { prop_assert_eq!(r, a_); }
    }

    #[test]
    fn day_spent_never_exceeds_cap(steps in prop::collection::vec((0u64..(3 * DAY_NS / 2), 0u128..40), 1..60),
                                   t in 1u128..40, dcap in 1u128..100) {
        let c = caps(t, dcap);
        let mut d = Day { start_ns: 0, spent_yocto: 0 };
        let mut now = 0u64;
        for (dt, spend) in steps {
            now += dt;
            let before = d.clone();
            let r = check_caps(&mut d, &c, now, spend, spend);
            prop_assert!(d.spent_yocto <= dcap);
            if r.is_err() { prop_assert!(d.spent_yocto == before.spent_yocto || d.start_ns != before.start_ns); }
        }
    }

    #[test]
    fn seen_orders_bounded(ops in prop::collection::vec((0u16..300, 0u64..500), 1..800)) {
        let mut s = SeenOrders::default();
        let mut now = 0u64;
        for (id, dt) in ops {
            now += dt / 50;
            let exp = now + dt;
            let was = s.contains(&id.to_string(), now);
            let r = s.insert(id.to_string(), exp, now);
            if was { prop_assert_eq!(r, Err("E_DUPLICATE")); }
            prop_assert!(s.0.len() <= MAX_SEEN_ORDERS);
        }
    }
}

// ======================= contract (mocked env) =======================

fn me() -> AccountId {
    a("abcd.tt.near")
}

/// The gas a mocked execute is given (C70-85): 1.7.0's ceiling. The executor attaches what a fire's ops need, up
/// to the protocol's 1,000 TGas (chain::MAX_TX_GAS_TGAS), and the mocked VM charges far more host gas than the
/// chain does (an execute burns about 8 TGas there), so at 300 the mock can't run the real Chain shape (two
/// 80 TGas legs + NearDeposit + Q's and the output's deposits: 335 TGas by `run`'s budget, which
/// v170_chains.rs `c70_85_dex_chain_80_80_with_both_deposits_needs_its_run` pins). Gas refusals at a given
/// prepaid build their own context.
pub(crate) const MOCK_PREPAID_TGAS: u64 = crate::chain::MAX_TX_GAS_TGAS;

/// A plain Kelytra sell's op gas as the clients declare it (packages/trade pads.ts KELYTRA_PLAIN_GAS, kelytra.rs
/// `plan`: the deposit + GAS_CB_DEPOSITED beyond the GAS_CALLBACK `run` attaches): 181 since W33 (173 at W12).
pub(crate) const KEL_SELL_TGAS: u64 =
    crate::venues::kelytra::GAS_DEPOSIT + crate::venues::kelytra::GAS_CB_DEPOSITED - crate::GAS_CALLBACK;
/// A plain Kelytra buy's: the sell's + near_deposit, 191 since W33 (183 at W12).
pub(crate) const KEL_BUY_TGAS: u64 = KEL_SELL_TGAS + crate::venues::kelytra::GAS_NEAR_DEPOSIT;

fn ctx(pred: &str, deposit: u128, balance: u128, now: u64) {
    ctx_gas(pred, deposit, balance, now, 300);
}

/// `ctx` with `tgas` prepaid (a Chain's tests give MOCK_PREPAID_TGAS).
fn ctx_gas(pred: &str, deposit: u128, balance: u128, now: u64, tgas: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(balance))
        .block_timestamp(now)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(tgas))
        .build());
}

fn new_account() -> TradingAccount {
    ctx("tt.near", 0, NEAR, T0);
    // fresh account: drop raw storage (v1.3 orders live outside the struct) from earlier cases
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, NEAR, T0);
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        vec![
            Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic },
            Dex { id: a("dclv2.ref-labs.near"), kind: DexKind::RheaDcl },
            Dex { id: a("dex.intear.near"), kind: DexKind::Plach },
        ],
        a("wrap.near"),
        None,
        None,
        None,
    )
}

fn rhea_msg(tin: &str, tout: &str, min: u128) -> String {
    format!(
        r#"{{"force":0,"actions":[{{"pool_id":1,"token_in":"{tin}","token_out":"{tout}","amount_out":"0","min_amount_out":"{min}"}}],"skip_unwrap_near":true}}"#
    )
}

fn buy(amount: u128) -> Vec<Op> {
    vec![
        Op::NearDeposit { amount: U128(amount) },
        Op::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(amount),
            msg: rhea_msg("wrap.near", "meme.near", 5),
            gas: U64(150 * TGAS),
        },
    ]
}

fn sell(min_out: u128) -> Vec<Op> {
    vec![Op::FtTransferCall {
        token: a("meme.near"),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(10u128.pow(30)),
        msg: rhea_msg("meme.near", "wrap.near", min_out),
        gas: U64(150 * TGAS),
    }]
}

/// A device execute; a Chain gets its required output deposits (`out_regs`). The C70-85 rows use `exec_raw`.
fn exec(c: &mut TradingAccount, ops: Vec<Op>, id: &str, max_in: u128) {
    let ops = out_regs(c, None, ops);
    exec_raw(c, ops, id, max_in);
}

fn exec_raw(c: &mut TradingAccount, ops: Vec<Op>, id: &str, max_in: u128) {
    c.execute(ops, id.into(), U64(env::block_timestamp() + 60 * NS_PER_SEC), U128(max_in));
}

fn panics<F: FnOnce() + std::panic::UnwindSafe>(f: F) -> String {
    let e = std::panic::catch_unwind(f).expect_err("expected panic");
    let m = e
        .downcast_ref::<String>()
        .cloned()
        .or(e.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_default();
    // mocked env wraps contract panics: ...GuestPanic { panic_msg: "E_X" }...
    match m.split_once("panic_msg: \"") {
        Some((_, rest)) => rest.split('"').next().unwrap_or_default().to_string(),
        None => m,
    }
}

/// The swap batch is scheduled immediately; the only `.then` is the settlement callback
/// after it. No fee transfer at execute time (v1.1).
#[test]
fn execute_buy_shape_fee_deferred_to_callback() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, buy(NEAR), "o1", NEAR + NEAR / 100);
    assert_eq!(c.get_day().spent_yocto.0, NEAR + NEAR / 100);
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 2, "{rs:?}");
    assert_eq!(rs[0].receiver_id, a("wrap.near"));
    assert!(rs[0].receipt_indices.is_empty(), "swap not delayed");
    assert_eq!(rs[0].actions.len(), 2);
    match &rs[0].actions[1] {
        MockAction::FunctionCallWeight { method_name, attached_deposit, args, .. } => {
            assert_eq!(method_name, b"ft_transfer_call");
            assert_eq!(attached_deposit.as_yoctonear(), 1);
            let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_slice(args).unwrap();
            assert_eq!(v["receiver_id"], "v2.ref-finance.near");
            assert_eq!(v["amount"], NEAR.to_string());
            assert_eq!(v["msg"], rhea_msg("wrap.near", "meme.near", 5));
        }
        x => panic!("{x:?}"),
    }
    assert_eq!(rs[1].receiver_id, me());
    assert_eq!(rs[1].receipt_indices, vec![0], "callback depends on the swap only");
    match &rs[1].actions[0] {
        MockAction::FunctionCallWeight { method_name, args, prepaid_gas, attached_deposit, .. } => {
            assert_eq!(method_name, b"on_swap_settled");
            assert_eq!(attached_deposit.as_yoctonear(), 0);
            // v1.7 (WP6, W-01): a wrapping buy's settle carries U1's gas (the prepaid has room)
            assert_eq!(*prepaid_gas, Gas::from_gas(GAS_CALLBACK * TGAS + crate::unwrap::U1_GAS));
            let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_slice(args).unwrap();
            assert_eq!(v["amount"], NEAR.to_string());
            assert_eq!(v["counted"], NEAR.to_string());
            assert_eq!(v["fee"], (NEAR / 100).to_string());
            assert_eq!(v["day_start"], D0.to_string());
        }
        x => panic!("{x:?}"),
    }
    assert!(rs.iter().all(|r| r.receiver_id != a("fees.near")));
    assert_eq!(
        get_logs()[0],
        format!(
            r#"EVENT_JSON:{{"standard":"nttrade","version":"1","event":"execute","data":{{"client_order_id":"o1","spend":"{}","fee":"{}","gas_spend":"{}"}}}}"#,
            NEAR + NEAR / 100,
            NEAR / 100,
            // A1-F1: the whole prepaid gas (300 TGas in the mock) x GAS_PRICE_BOUND
            (300 * TGAS) as u128 * GAS_PRICE_BOUND
        )
    );
}

fn settle(
    c: &mut TradingAccount,
    result: PromiseResult,
    amount: u128,
    counted: u128,
    fee: u128,
    day_start: u64,
) {
    settle_bal(c, result, amount, counted, fee, day_start, 10 * NEAR)
}

fn settle_bal(
    c: &mut TradingAccount,
    result: PromiseResult,
    amount: u128,
    counted: u128,
    fee: u128,
    day_start: u64,
    balance: u128,
) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .storage_usage(STORAGE_BYTES)
            .account_balance(NearToken::from_yoctonear(balance))
            .block_timestamp(T0 + 5)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
    c.on_swap_settled(
        "o1".into(),
        U128(amount),
        U128(counted),
        U128(fee),
        U64(day_start),
        None,
        None,
        None,
        None,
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
}

fn fee_paid() -> u128 {
    get_created_receipts()
        .iter()
        .filter(|r| r.receiver_id == a("fees.near"))
        .flat_map(|r| r.actions.iter())
        .map(|x| match x {
            MockAction::Transfer { deposit, .. } => deposit.as_yoctonear(),
            _ => 0,
        })
        .sum()
}

fn ok_json(v: u128) -> PromiseResult {
    PromiseResult::Successful(format!("\"{v}\"").into_bytes())
}

#[test]
fn settle_success_charges_fee_keeps_spend() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, buy(NEAR), "o1", 2 * NEAR);
    let spent = c.get_day().spent_yocto.0;
    settle(&mut c, ok_json(NEAR), NEAR, NEAR, NEAR / 100, D0);
    assert_eq!(fee_paid(), NEAR / 100);
    assert_eq!(c.day.spent_yocto, spent);
    assert!(
        get_logs()[0].contains(r#""event":"settled""#) && get_logs()[0].contains(r#""spend_returned":"0""#)
    );
    // deposit_near-style success (empty result) = all used
    settle(&mut c, PromiseResult::Successful(vec![]), NEAR, NEAR, NEAR / 100, D0);
    assert_eq!(fee_paid(), NEAR / 100);
}

#[test]
fn settle_failure_no_fee_and_restores_spend() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, buy(NEAR), "o1", 2 * NEAR);
    assert_eq!(c.day.spent_yocto, NEAR + NEAR / 100);
    // slippage: ft_transfer_call resolves to used = 0
    settle(&mut c, ok_json(0), NEAR, NEAR, NEAR / 100, D0);
    assert_eq!(fee_paid(), 0);
    assert!(get_created_receipts().is_empty());
    assert_eq!(c.day.spent_yocto, 0);
    // batch failed outright (e.g. deposit_near panicked): same
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    exec(&mut c, buy(NEAR), "o2", 2 * NEAR);
    settle(&mut c, PromiseResult::Failed, NEAR, NEAR, NEAR / 100, D0);
    assert_eq!((fee_paid(), c.day.spent_yocto), (0, 0));
}

#[test]
fn settle_partial_is_pro_rata_and_sell_counts_only_fee() {
    let mut c = new_account();
    c.day.spent_yocto = 5 * NEAR;
    settle(&mut c, ok_json(NEAR / 4), NEAR, NEAR, NEAR / 100, D0);
    assert_eq!(fee_paid(), NEAR / 400);
    assert_eq!(c.day.spent_yocto, 5 * NEAR - (3 * NEAR / 4) - (NEAR / 100 - NEAR / 400));
    // sell: 1e30 tokens in, counted 0, fee on min_out; failed -> only fee returned
    let mut c = new_account();
    c.day.spent_yocto = NEAR / 10;
    settle(&mut c, ok_json(0), 10u128.pow(30), 0, NEAR / 100, D0);
    assert_eq!((fee_paid(), c.day.spent_yocto), (0, NEAR / 10 - NEAR / 100));
    // garbage / oversized result from an arbitrary token: treated as fully used (no free refund)
    let mut c = new_account();
    c.day.spent_yocto = NEAR;
    settle(&mut c, PromiseResult::Successful(b"not json".to_vec()), NEAR, NEAR, NEAR / 100, D0);
    assert_eq!((fee_paid(), c.day.spent_yocto), (NEAR / 100, NEAR));
    // result above amount is clamped
    settle(&mut c, ok_json(u128::MAX), NEAR, NEAR, NEAR / 100, D0);
    assert_eq!((fee_paid(), c.day.spent_yocto), (NEAR / 100, NEAR));
}

/// Accepted race: concurrent executes ate the RESERVE headroom -> fee skipped (never dip
/// below RESERVE), `fee_skipped` logged, and the fee's spend is returned to the window.
#[test]
fn settle_skips_fee_below_reserve() {
    let mut c = new_account();
    c.day.spent_yocto = NEAR + NEAR / 100;
    settle_bal(&mut c, ok_json(NEAR), NEAR, NEAR, NEAR / 100, D0, LOCKED + RESERVE + NEAR / 100 - 1);
    assert_eq!(fee_paid(), 0);
    let logs = get_logs();
    assert!(
        logs[0].contains(r#""event":"fee_skipped""#)
            && logs[0].contains(&format!(r#""fee":"{}""#, NEAR / 100)),
        "{logs:?}"
    );
    assert!(logs[1].contains(r#""event":"settled""#) && logs[1].contains(r#""fee":"0""#));
    assert_eq!(c.day.spent_yocto, NEAR);
    // exactly enough headroom: charged
    settle_bal(&mut c, ok_json(NEAR), NEAR, NEAR, NEAR / 100, D0, LOCKED + RESERVE + NEAR / 100);
    assert_eq!(fee_paid(), NEAR / 100);
}

/// v1.2: init registers on wNEAR. v1.7 (DCL240-1, C70-01): and on nothing else: no DCL receipt
/// (DCL 2.4.x has no storage_withdraw, so 1.2's lean registration batch failed for every account).
#[test]
fn init_registers_wrap_only() {
    let _c = new_account();
    let rs = get_created_receipts();
    // wNEAR's storage_deposit + the on_init_registered callback joined on it
    assert_eq!(rs.len(), 2, "{rs:?}");
    assert_eq!(rs[0].receiver_id, a("wrap.near"));
    assert_eq!(rs[1].receiver_id, me());
    assert_eq!(rs[1].receipt_indices.len(), 1);
    assert!(rs.iter().all(|r| r.receiver_id != a("dclv2.ref-labs.near")), "no DCL receipt at init");
    match &rs[1].actions[0] {
        MockAction::FunctionCallWeight { method_name, args, .. } => {
            assert_eq!(method_name, b"on_init_registered");
            assert_eq!(std::str::from_utf8(args).unwrap(), r#"{"targets":["wrap.near"]}"#);
        }
        x => panic!("{x:?}"),
    }
}

/// v1.7 (DCL240-1): `DexStorageDeposit` is refused `E_BAD_OP` on every venue, nothing sent, nothing
/// counted. `DexWithdraw` keeps both forms (CA4: DCL `withdraw_asset` for an inner balance, classic
/// `claim_lostfound`), to self and not spend.
#[test]
fn dcl_storage_and_dex_withdraw_ops() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let dcl = a("dclv2.ref-labs.near");
    let ops = vec![
        Op::DexWithdraw { dex: dcl.clone(), token: a("meme.near"), amount: None },
        Op::DexWithdraw { dex: dcl.clone(), token: a("meme.near"), amount: Some(U128(5)) },
        Op::DexWithdraw { dex: a("v2.ref-finance.near"), token: a("meme.near"), amount: None },
    ];
    exec(&mut c, ops, "d", 0);
    assert_eq!(c.day.spent_yocto, 0, "withdraw is not spend");
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 2);
    assert_eq!(rs[1].receiver_id, a("v2.ref-finance.near"));
    match &rs[1].actions[0] {
        MockAction::FunctionCallWeight { method_name, attached_deposit, args, .. } => {
            assert_eq!(method_name, b"claim_lostfound");
            assert_eq!(attached_deposit.as_yoctonear(), 1);
            assert_eq!(std::str::from_utf8(args).unwrap(), r#"{"token_id":"meme.near"}"#);
        }
        x => panic!("{x:?}"),
    }
    let m: Vec<(String, u128, String)> = rs[0]
        .actions
        .iter()
        .map(|x| match x {
            MockAction::FunctionCallWeight { method_name, attached_deposit, args, .. } => (
                String::from_utf8(method_name.clone()).unwrap(),
                attached_deposit.as_yoctonear(),
                String::from_utf8(args.clone()).unwrap(),
            ),
            _ => panic!(),
        })
        .collect();
    assert_eq!(m.len(), 2, "{m:?}");
    assert_eq!(m[0], ("withdraw_asset".into(), 0, r#"{"token_id":"meme.near"}"#.into()));
    assert_eq!(m[1], ("withdraw_asset".into(), 0, r#"{"token_id":"meme.near","amount":"5"}"#.into()));
    for (op, code, max) in [
        (Op::DexStorageDeposit { dex: dcl.clone() }, "E_BAD_OP", NEAR),
        (Op::DexStorageDeposit { dex: a("v2.ref-finance.near") }, "E_BAD_OP", NEAR),
        (Op::DexStorageDeposit { dex: a("dex.intear.near") }, "E_BAD_OP", NEAR),
        (Op::DexWithdraw { dex: a("dex.intear.near"), token: a("meme.near"), amount: None }, "E_BAD_DEX", 0),
        (Op::DexWithdraw { dex: a("evil.near"), token: a("meme.near"), amount: None }, "E_BAD_DEX", 0),
        (Op::DexWithdraw { dex: dcl.clone(), token: me(), amount: None }, "E_BAD_OP", 0),
        (Op::DexWithdraw { dex: dcl.clone(), token: a("meme.near"), amount: Some(U128(0)) }, "E_BAD_OP", 0),
        (
            Op::DexWithdraw { dex: a("v2.ref-finance.near"), token: a("meme.near"), amount: Some(U128(5)) },
            "E_BAD_OP",
            0,
        ),
    ] {
        let mut c = new_account();
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![op.clone()], "x", max))), code);
        assert!(get_created_receipts().is_empty(), "nothing sent");
        assert_eq!(c.day.spent_yocto, 0, "nothing counted");
    }
}

/// v1.7 (DCL240-2, C70-02): the reclaim door is refused `E_BAD_DEX` for every venue (DCL 2.4.x has
/// no storage_unregister), after the owner and 1-yocto checks, and sends nothing.
#[test]
fn owner_reclaim_dex_storage_rules() {
    let mut c = new_account();
    for (pred, dep, dex, code) in [
        ("owner.near", 1, "dclv2.ref-labs.near", "E_BAD_DEX"),
        ("owner.near", 1, "v2.ref-finance.near", "E_BAD_DEX"),
        ("owner.near", 1, "dex.intear.near", "E_BAD_DEX"),
        ("abcd.tt.near", 1, "dclv2.ref-labs.near", "E_NOT_OWNER"),
        ("owner.near", 0, "dclv2.ref-labs.near", "E_ONE_YOCTO"),
    ] {
        ctx(pred, dep, 10 * NEAR, T0 + 1);
        assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.owner_reclaim_dex_storage(a(dex)))), code);
        assert!(get_created_receipts().is_empty(), "nothing sent");
    }
}

#[test]
fn plach_withdraw_to_self_not_spend() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let ops = vec![
        Op::PlachWithdraw { dex: a("dex.intear.near"), asset_id: "nep141:meme.near".into(), amount: None },
        Op::PlachWithdraw { dex: a("dex.intear.near"), asset_id: "near".into(), amount: Some(U128(7)) },
    ];
    exec(&mut c, ops, "w", 0);
    assert_eq!(c.day.spent_yocto, 0, "not spend");
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 1, "no callback (not a swap)");
    assert_eq!(rs[0].receiver_id, a("dex.intear.near"));
    let args: Vec<String> = rs[0]
        .actions
        .iter()
        .map(|x| match x {
            MockAction::FunctionCallWeight { method_name, args, attached_deposit, .. } => {
                assert_eq!(method_name, b"withdraw");
                assert_eq!(attached_deposit.as_yoctonear(), 1);
                String::from_utf8(args.clone()).unwrap()
            }
            _ => panic!(),
        })
        .collect();
    assert_eq!(
        args,
        vec![
            r#"{"asset_id":"nep141:meme.near","amount":{"Full":{"at_least":null}}}"#.to_string(),
            r#"{"asset_id":"near","amount":{"Exact":"7"}}"#.to_string()
        ]
    );
    for (op, code) in [
        (
            Op::PlachWithdraw { dex: a("v2.ref-finance.near"), asset_id: "near".into(), amount: None },
            "E_BAD_DEX",
        ),
        (Op::PlachWithdraw { dex: a("dex.intear.near"), asset_id: "".into(), amount: None }, "E_BAD_OP"),
        (
            Op::PlachWithdraw { dex: a("dex.intear.near"), asset_id: "near".into(), amount: Some(U128(0)) },
            "E_BAD_OP",
        ),
    ] {
        let mut c = new_account();
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, vec![op.clone()], "x", 0))), code);
    }
}

#[test]
fn settle_after_window_rollover_does_not_touch_new_window() {
    let mut c = new_account();
    c.day = Day { start_ns: T0 + DAY_NS, spent_yocto: 7 };
    settle(&mut c, ok_json(0), NEAR, NEAR, NEAR / 100, D0);
    assert_eq!(c.day.spent_yocto, 7);
}

// `#[private]` on on_swap_settled is enforced by the generated wasm entrypoint, not the
// Rust method, so it is tested in the sandbox (tests/tests/swap.rs).

#[test]
fn execute_sell_fee_on_min_out_and_prewrap_not_spend() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, sell(3 * NEAR), "s1", 3 * NEAR / 100);
    assert_eq!(c.get_day().spent_yocto.0, 3 * NEAR / 100); // only the fee counts
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 2);
    match &rs[1].actions[0] {
        MockAction::FunctionCallWeight { args, .. } => {
            let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_slice(args).unwrap();
            assert_eq!(
                (v["counted"].as_str(), v["fee"].clone()),
                (Some("0"), (3 * NEAR / 100).to_string().into())
            );
        }
        x => panic!("{x:?}"),
    }
    // pre-wrapping is not spend and has no callback
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    exec(&mut c, vec![Op::NearDeposit { amount: U128(NEAR) }], "w1", 0);
    assert_eq!(c.get_day().spent_yocto.0, 3 * NEAR / 100);
    assert_eq!(get_created_receipts().len(), 1);
}

fn plach_buy_ops(amount: u128, min: u128) -> Vec<Op> {
    let m = format!(
        r#"{{"operations":[{{"SwapSimple":{{"dex_id":"slimedragon.near/xyk","message":"AQAAAA==","asset_in":"near","asset_out":"nep141:meme.near","amount":{{"Amount":{{"ExactIn":"{amount}"}}}},"constraint":"{min}"}}}},{{"Withdraw":{{"asset_id":"nep141:meme.near","amount":{{"Full":{{"at_least":"{min}"}}}},"to":null,"rescue_address":null}}}}],"referrer":"fees.near"}}"#
    );
    vec![
        Op::StorageDeposit { token: a("dex.intear.near"), amount: U128(5 * 10u128.pow(21)) },
        Op::PlachRegisterAssets {
            dex: a("dex.intear.near"),
            asset_ids: vec!["near".into(), "nep141:meme.near".into()],
        },
        Op::StorageDeposit { token: a("meme.near"), amount: U128(1_250_000_000_000_000_000_000) },
        Op::PlachDepositNear {
            dex: a("dex.intear.near"),
            amount: U128(amount),
            msg: m,
            gas: U64(200 * TGAS),
        },
    ]
}

#[test]
fn plach_buy_shape_and_spend() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let st = 5 * 10u128.pow(21) + 1_250_000_000_000_000_000_000;
    exec(&mut c, plach_buy_ops(NEAR, 7), "p1", NEAR + NEAR / 100 + st);
    assert_eq!(c.day.spent_yocto, NEAR + NEAR / 100 + st);
    let rs = get_created_receipts();
    // dex batch (storage + register + deposit_near), meme storage, callback on the dex batch
    assert_eq!(rs.len(), 3, "{rs:?}");
    assert_eq!(rs[0].receiver_id, a("dex.intear.near"));
    let names: Vec<(String, u128)> = rs[0]
        .actions
        .iter()
        .map(|x| match x {
            MockAction::FunctionCallWeight { method_name, attached_deposit, .. } => {
                (String::from_utf8(method_name.clone()).unwrap(), attached_deposit.as_yoctonear())
            }
            _ => panic!(),
        })
        .collect();
    assert_eq!(
        names,
        vec![
            ("storage_deposit".into(), 5 * 10u128.pow(21)),
            ("register_assets".into(), 1),
            ("deposit_near".into(), NEAR)
        ]
    );
    match (&rs[0].actions[1], &rs[0].actions[2]) {
        (MockAction::FunctionCallWeight { args: r, .. }, MockAction::FunctionCallWeight { args: d, .. }) => {
            assert_eq!(std::str::from_utf8(r).unwrap(), r#"{"asset_ids":["near","nep141:meme.near"]}"#);
            let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_slice(d).unwrap();
            assert_eq!(v["operations"]["referrer"], "fees.near");
            assert_eq!(v["operations"]["operations"][1]["Withdraw"]["to"], near_sdk::serde_json::Value::Null);
        }
        _ => panic!(),
    }
    assert_eq!(rs[2].receiver_id, me());
    assert_eq!(rs[2].receipt_indices, vec![0]);
}

#[test]
fn plach_buy_real_router_msgs_accepted() {
    for f in fixtures().into_iter().filter(|f| f.kind == "PlachNear") {
        let mut c = new_account();
        ctx(me().as_str(), 0, 100 * NEAR, T0 + 1);
        // v1.7 (WP1, P-03): the deposit is what the router's ExactIn swaps on `near` take (an ExactOut
        // message: any deposit, the whole of it the fee base)
        let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_str(&f.msg).unwrap();
        let exact_in: u128 = v["operations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|o| o["SwapSimple"]["asset_in"] == "near")
            .filter_map(|o| o["SwapSimple"]["amount"]["Amount"]["ExactIn"].as_str())
            .map(|x| x.parse::<u128>().unwrap())
            .sum();
        let amount = if exact_in > 0 { exact_in } else { 10u128.pow(23) };
        // the max for a lone deposit_near at a 300 TGas execute: 300 - GAS_OVERHEAD 28 - GAS_CALLBACK - 2x5 action fees
        // v1.2.1: the router must be asked for our referrer (fee_recipient)
        let msg = f.msg.replace(referrer_of(&f.msg).as_str(), "fees.near");
        let ops = vec![Op::PlachDepositNear {
            dex: a("dex.intear.near"),
            amount: U128(amount),
            msg,
            gas: U64((300
                - crate::policy::GAS_OVERHEAD / TGAS
                - crate::GAS_CALLBACK
                - 2 * crate::GAS_PER_ACTION)
                * TGAS),
        }];
        c.caps = caps(10 * NEAR, 10 * NEAR);
        exec(&mut c, ops, "p", 10 * NEAR);
        assert_eq!(c.day.spent_yocto, amount + amount / 100, "{}", f.name);
    }
}

#[test]
fn execute_other_pair_zero_fee_and_storage_is_spend() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let mut ops =
        vec![Op::StorageDeposit { token: a("meme.near"), amount: U128(1_250_000_000_000_000_000_000) }];
    ops.push(Op::FtTransferCall {
        token: a("usdt.near"),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(100),
        msg: rhea_msg("usdt.near", "meme.near", 7),
        gas: U64(100 * TGAS),
    });
    exec(&mut c, ops, "x1", 1_250_000_000_000_000_000_000);
    assert_eq!(c.get_day().spent_yocto.0, 1_250_000_000_000_000_000_000);
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 3); // storage (meme) + swap (usdt) + settle callback; no fee transfer
    assert!(rs.iter().all(|r| r.receiver_id != a("fees.near")));
}

#[test]
fn execute_error_codes() {
    type Case = (&'static str, Box<dyn Fn(&mut TradingAccount)>);
    let cases: Vec<Case> = vec![
        (
            "E_BAD_OP",
            Box::new(|c| {
                // swap must be the last op (and so at most one swap)
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let mut ops = buy(NEAR / 10);
                ops.push(Op::NearDeposit { amount: U128(1) });
                exec(c, ops, "a", NEAR);
            }),
        ),
        (
            "E_BAD_OP",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let mut ops = sell(NEAR);
                ops.extend(sell(NEAR));
                exec(c, ops, "a", NEAR);
            }),
        ),
        (
            "E_BAD_DEX",
            Box::new(|c| {
                // Plach ops only to a Plach-kind DEX
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let mut ops = plach_buy_ops(NEAR, 7);
                if let Op::PlachDepositNear { dex, .. } = &mut ops[3] {
                    *dex = a("v2.ref-finance.near");
                }
                exec(c, ops, "a", 2 * NEAR);
            }),
        ),
        (
            "E_BAD_DEX",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(
                    c,
                    vec![Op::PlachRegisterAssets { dex: a("evil.near"), asset_ids: vec!["near".into()] }],
                    "a",
                    0,
                );
            }),
        ),
        (
            "E_BAD_OP",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let ids = (0..5).map(|i| format!("nep141:t{i}.near")).collect();
                exec(c, vec![Op::PlachRegisterAssets { dex: a("dex.intear.near"), asset_ids: ids }], "a", 0);
            }),
        ),
        (
            "E_RECIPIENT",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let mut ops = plach_buy_ops(NEAR, 7);
                if let Op::PlachDepositNear { msg, .. } = &mut ops[3] {
                    *msg = msg.replace(r#""to":null"#, r#""to":"evil.near""#);
                }
                exec(c, ops, "a", 2 * NEAR);
            }),
        ),
        (
            "E_MIN_OUT",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, plach_buy_ops(NEAR, 0), "a", 2 * NEAR);
            }),
        ),
        (
            "E_GAS",
            Box::new(|c| {
                // router's 280 TGas deposit_near + 10 callback + 15 overhead > 300
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let mut ops = plach_buy_ops(NEAR, 7);
                if let Op::PlachDepositNear { gas, .. } = &mut ops[3] {
                    *gas = U64(280 * TGAS);
                }
                exec(c, ops, "a", 2 * NEAR);
            }),
        ),
        (
            "E_CAP_TRADE",
            Box::new(|c| {
                // deposit_near amount is spend
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, vec![plach_buy_ops(NEAR, 7).pop().unwrap()], "a", NEAR);
            }),
        ),
        (
            "E_NOT_SELF",
            Box::new(|c| {
                ctx("owner.near", 0, 10 * NEAR, T0 + 1);
                exec(c, buy(NEAR), "a", 2 * NEAR);
            }),
        ),
        (
            "E_EXPIRED",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 10);
                c.execute(buy(NEAR), "a".into(), U64(T0 + 9), U128(2 * NEAR));
            }),
        ),
        (
            "E_EXPIRY_TOO_FAR",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 10);
                c.execute(buy(NEAR), "a".into(), U64(T0 + 11 + MAX_EXPIRY_AHEAD_NS), U128(2 * NEAR));
            }),
        ),
        (
            "E_DUPLICATE",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, buy(NEAR / 10), "dup", NEAR);
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
                exec(c, buy(NEAR / 10), "dup", NEAR);
            }),
        ),
        (
            "E_BAD_ORDER_ID",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, buy(NEAR), &"z".repeat(65), 2 * NEAR);
            }),
        ),
        (
            "E_BAD_OP",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, vec![], "a", 0);
            }),
        ),
        (
            "E_BAD_OP",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, vec![Op::NearDeposit { amount: U128(0) }], "a", 0);
            }),
        ),
        (
            "E_BAD_OP",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(
                    c,
                    vec![Op::StorageDeposit { token: a("t.near"), amount: U128(MAX_STORAGE_DEPOSIT + 1) }],
                    "a",
                    NEAR,
                );
            }),
        ),
        (
            "E_BAD_OP",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, vec![Op::StorageDeposit { token: me(), amount: U128(1) }], "a", NEAR);
            }),
        ),
        (
            "E_BAD_DEX",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let mut ops = buy(NEAR);
                if let Op::FtTransferCall { receiver_id, .. } = &mut ops[1] {
                    *receiver_id = a("evil.near");
                }
                exec(c, ops, "a", 2 * NEAR);
            }),
        ),
        (
            "E_BAD_MSG",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let mut ops = buy(NEAR);
                if let Op::FtTransferCall { msg, .. } = &mut ops[1] {
                    *msg = "{}".into();
                }
                exec(c, ops, "a", 2 * NEAR);
            }),
        ),
        (
            "E_RECIPIENT",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let mut ops = buy(NEAR);
                if let Op::FtTransferCall { msg, .. } = &mut ops[1] {
                    *msg = msg.replace(r#""force":0"#, r#""force":0,"swap_out_recipient":"evil.near""#);
                }
                exec(c, ops, "a", 2 * NEAR);
            }),
        ),
        (
            "E_MIN_OUT",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, sell(0), "a", 2 * NEAR);
            }),
        ),
        (
            "E_CAP_TRADE",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, buy(NEAR), "a", NEAR); // spend = 1.01 > max_in
            }),
        ),
        (
            "E_CAP_TRADE",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                exec(c, buy(NEAR), "a", 2 * NEAR + 1); // max_in > caps.max_trade
            }),
        ),
        (
            "E_CAP_DAILY",
            Box::new(|c| {
                for i in 0..3 {
                    ctx(me().as_str(), 0, 100 * NEAR, T0 + 1);
                    exec(c, buy(3 * NEAR / 2), &format!("d{i}"), 2 * NEAR);
                }
                ctx(me().as_str(), 0, 100 * NEAR, T0 + 1);
                exec(c, buy(3 * NEAR / 2), "d4", 2 * NEAR);
            }),
        ),
        (
            "E_GAS",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let ops = (0..5).map(|_| Op::NearDeposit { amount: U128(1) }).collect();
                exec(c, ops, "a", 0);
            }),
        ),
        (
            "E_GAS",
            Box::new(|c| {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let mut ops = buy(NEAR);
                if let Op::FtTransferCall { gas, .. } = &mut ops[1] {
                    *gas = U64(258 * TGAS);
                } // + 3 near_deposit + 10 callback + 3x5 action fees = 286 > 285
                exec(c, ops, "a", 2 * NEAR);
            }),
        ),
        (
            "E_RESERVE",
            Box::new(|c| {
                ctx(me().as_str(), 0, LOCKED + NEAR + NEAR / 100 + RESERVE, T0 + 1); // missing the 1 yocto
                exec(c, buy(NEAR), "a", 2 * NEAR);
            }),
        ),
    ];
    for (code, f) in cases {
        let mut c = new_account();
        let msg = panics(std::panic::AssertUnwindSafe(|| f(&mut c)));
        assert_eq!(msg, code);
    }
}

#[test]
fn reserve_boundary_passes() {
    let mut c = new_account();
    ctx(me().as_str(), 0, LOCKED + GD_LOCK + NEAR + NEAR / 100 + 1 + RESERVE, T0 + 1);
    exec(&mut c, buy(NEAR), "a", 2 * NEAR);
}

#[test]
fn withdraw_to_owner_and_lower_caps() {
    let mut c = new_account();
    ctx(me().as_str(), 0, LOCKED + GD_LOCK + NEAR, T0 + 1);
    c.withdraw_to_owner(None, U128(NEAR - RESERVE));
    // v1.4.3 (CAPACCT-001): the token path's storage deposit must leave RESERVE too
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.withdraw_to_owner(Some(a("meme.near")), U128(77)))),
        "E_RESERVE"
    );
    ctx(me().as_str(), 0, LOCKED + GD_LOCK + NEAR, T0 + 1);
    c.withdraw_to_owner(None, U128(NEAR - RESERVE - MAX_STORAGE_DEPOSIT - 1));
    c.withdraw_to_owner(Some(a("meme.near")), U128(77));
    let rs = get_created_receipts();
    assert_eq!(rs[0].receiver_id, a("owner.near"));
    // v1.3.2: register the owner on the token, then ft_transfer, then report
    let calls: Vec<(String, String, u128, String)> = rs[1..]
        .iter()
        .flat_map(|r| r.actions.iter().map(move |x| (r.receiver_id.to_string(), x)))
        .filter_map(|(rcv, x)| match x {
            MockAction::FunctionCallWeight { method_name, args, attached_deposit, .. } => Some((
                rcv,
                String::from_utf8(method_name.clone()).unwrap(),
                attached_deposit.as_yoctonear(),
                String::from_utf8(args.clone()).unwrap(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        vec![
            (
                "meme.near".into(),
                "storage_deposit".into(),
                MAX_STORAGE_DEPOSIT,
                r#"{"account_id":"owner.near","registration_only":true}"#.into()
            ),
            (
                "meme.near".into(),
                "ft_transfer".into(),
                1,
                r#"{"receiver_id":"owner.near","amount":"77"}"#.into()
            ),
            (
                me().to_string(),
                "on_withdraw_one".into(),
                0,
                r#"{"token":"meme.near","amount":"77","to":"owner.near"}"#.into()
            ),
        ]
    );
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.withdraw_to_owner(None, U128(NEAR - RESERVE + 1)))),
        "E_RESERVE"
    );
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.withdraw_to_owner(Some(me()), U128(1)))), "E_BAD_OP");
    c.lower_caps(caps(NEAR, NEAR));
    assert_eq!(c.get_config().caps, caps(NEAR, NEAR));
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.lower_caps(caps(NEAR + 1, NEAR)))), "E_CAP_RAISE");
    ctx("owner.near", 0, NEAR, T0 + 1);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.withdraw_to_owner(None, U128(1)))), "E_NOT_SELF");
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.lower_caps(caps(1, 1)))), "E_NOT_SELF");
}

#[test]
fn owner_methods_require_owner_and_one_yocto() {
    let mut c = new_account();
    let pk: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();
    type F = Box<dyn Fn(&mut TradingAccount)>;
    let pk2 = pk.clone();
    let pk3 = pk.clone();
    let calls: Vec<F> = vec![
        Box::new(move |c| c.owner_add_key(pk.clone(), KeyKind::FunctionCall)),
        Box::new(move |c| c.owner_remove_key(pk2.clone())),
        Box::new(|c| c.owner_withdraw(None, U128(1), a("x.near"))),
        Box::new(|c| c.owner_set_caps(caps(1, 1))),
        Box::new(|c| c.owner_upgrade([0u8; 32].into())),
        Box::new(move |c| c.owner_add_key(pk3.clone(), KeyKind::FunctionCall)),
    ];
    for f in &calls {
        for (pred, dep, code) in [
            (me().as_str(), 1, "E_NOT_OWNER"),
            ("evil.near", 1, "E_NOT_OWNER"),
            ("owner.near", 0, "E_ONE_YOCTO"),
            ("owner.near", 2, "E_ONE_YOCTO"),
        ] {
            ctx(pred, dep, 10 * NEAR, T0 + 1);
            assert_eq!(panics(std::panic::AssertUnwindSafe(|| f(&mut c))), code);
        }
        ctx("owner.near", 1, 10 * NEAR, T0 + 1);
        f(&mut c);
    }
    // owner_set_caps may raise
    assert_eq!(c.get_config().caps, caps(1, 1));
}

#[test]
fn owner_add_key_never_full_access() {
    let mut c = new_account();
    let pk: PublicKey = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp".parse().unwrap();
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    let mut seen = 0;
    c.owner_add_key(pk, KeyKind::FunctionCall);
    let rs = get_created_receipts();
    for r in &rs {
        assert_eq!(r.receiver_id, me());
        for act in &r.actions {
            match act {
                MockAction::AddKeyWithFunctionCall { receiver_id, method_names, allowance, .. } => {
                    assert_eq!(receiver_id, &me());
                    assert_eq!(method_names.join(","), DEVICE_METHODS);
                    assert!(allowance.is_none());
                    seen += 1;
                }
                // v1.4.1 (B1-L1): the AddKey result callback
                MockAction::FunctionCallWeight { method_name, .. } => {
                    assert_eq!(method_name, b"on_key_added")
                }
                MockAction::AddKeyWithFullAccess { .. } | MockAction::AddGasKeyWithFullAccess { .. } => {
                    panic!("full access")
                }
                x => panic!("unexpected {x:?}"),
            }
        }
    }
    assert_eq!(seen, 1);
}

// ---------- invariant property test over random execute sequences ----------

fn arb_op() -> impl Strategy<Value = Op> {
    let tok = prop::sample::select(vec!["wrap.near", "meme.near", "usdt.near", "abcd.tt.near"]);
    let dex = prop::sample::select(vec![
        "v2.ref-finance.near",
        "dclv2.ref-labs.near",
        "dex.intear.near",
        "evil.near",
    ]);
    let out = prop::sample::select(vec!["wrap.near", "meme.near", "usdt.near"]);
    let recip = prop::sample::select(vec![None, Some("abcd.tt.near"), Some("evil.near")]);
    prop_oneof![
        (0u128..3 * NEAR).prop_map(|x| Op::NearDeposit { amount: U128(x) }),
        (0u128..3 * NEAR).prop_map(|x| Op::NearWithdraw { amount: U128(x) }),
        (tok.clone(), 0u128..MAX_STORAGE_DEPOSIT * 2).prop_map(|(t, x)| Op::StorageDeposit { token: a(t), amount: U128(x) }),
        (tok, dex, out, 0u128..3 * NEAR, 0u128..3 * NEAR, recip, 0u64..300).prop_map(|(t, d, o, amt, min, r, g)| {
            let msg = match d {
                "dclv2.ref-labs.near" => format!(r#"{{"Swap":{{"pool_ids":["{t}|{o}|2000"],"output_token":"{o}","min_output_amount":"{min}"}}}}"#),
                "dex.intear.near" => {
                    let to = r.map_or("null".to_string(), |x| format!("\"{x}\""));
                    format!(r#"{{"operations":[{{"SwapSimple":{{"dex_id":"d","message":"","asset_in":"nep141:{t}","asset_out":"nep141:{o}","amount":{{"Amount":{{"ExactIn":"{amt}"}}}},"constraint":"{min}"}}}},{{"Withdraw":{{"asset_id":"nep141:{o}","amount":{{"Full":{{"at_least":null}}}},"to":{to}}}}}]}}"#)
                }
                _ => {
                    let rr = r.map_or(String::new(), |x| format!(r#","swap_out_recipient":"{x}""#));
                    format!(r#"{{"actions":[{{"pool_id":1,"token_in":"{t}","token_out":"{o}","min_amount_out":"{min}"}}]{rr}}}"#)
                }
            };
            Op::FtTransferCall { token: a(t), receiver_id: a(d), amount: U128(amt), msg, gas: U64(g * TGAS) }
        }),
        (prop::sample::select(vec!["dex.intear.near", "v2.ref-finance.near"]), 0usize..6).prop_map(|(d, n)| Op::PlachRegisterAssets {
            dex: a(d),
            asset_ids: (0..n).map(|i| format!("nep141:t{i}\"x.near")).collect(),
        }),
        prop::sample::select(vec!["dclv2.ref-labs.near", "dex.intear.near"]).prop_map(|d| Op::DexStorageDeposit { dex: a(d) }),
        (prop::sample::select(vec!["dclv2.ref-labs.near", "v2.ref-finance.near", "dex.intear.near"]), prop::option::of(0u128..10)).prop_map(|(d, x)| Op::DexWithdraw {
            dex: a(d),
            token: a("meme.near"),
            amount: x.map(U128),
        }),
        (prop::sample::select(vec!["dex.intear.near", "v2.ref-finance.near"]), prop::option::of(0u128..10)).prop_map(|(d, x)| Op::PlachWithdraw {
            dex: a(d),
            asset_id: "nep141:meme\",\"withdraw_to\":\"evil.near".into(),
            amount: x.map(U128),
        }),
        (prop::sample::select(vec!["dex.intear.near", "evil.near"]), 0u128..3 * NEAR, 0u128..NEAR, prop::sample::select(vec!["null", "\"abcd.tt.near\"", "\"evil.near\""]), 0u64..300)
            .prop_map(|(d, amt, min, to, g)| Op::PlachDepositNear {
                dex: a(d),
                amount: U128(amt),
                msg: format!(r#"{{"operations":[{{"SwapSimple":{{"dex_id":"d","message":"","asset_in":"near","asset_out":"nep141:meme.near","amount":{{"Amount":{{"ExactIn":"{amt}"}}}},"constraint":"{min}"}}}},{{"Withdraw":{{"asset_id":"nep141:meme.near","amount":{{"Full":{{"at_least":null}}}},"to":{to}}}}}]}}"#),
                gas: U64(g * TGAS),
            }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]
    /// Invariants 1, 3, 4, 6 over random sequences of (mostly hostile) execute calls.
    #[test]
    fn execute_invariants(calls in prop::collection::vec((prop::collection::vec(arb_op(), 0..6), 0u64..(DAY_NS / 4), 0u8..40, 0u128..4 * NEAR), 1..25)) {
        let mut c = new_account();
        let allowed = ["wrap.near", "meme.near", "usdt.near", "dex.intear.near", "v2.ref-finance.near", "dclv2.ref-labs.near"];
        let dexes = ["v2.ref-finance.near", "dclv2.ref-labs.near", "dex.intear.near"];
        let mut now = T0;
        for (ops, dt, id, max_in) in calls {
            now += dt;
            ctx(me().as_str(), 0, 20 * NEAR, now);
            let id = format!("id{id}");
            let spent_before = c.get_day().spent_yocto.0;
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut c2 = TradingAccount { seen_orders: c.seen_orders.clone(), day: c.day.clone(), caps: c.caps.clone(), fee: c.fee.clone(), dex_allowlist: c.dex_allowlist.clone(), wrap: c.wrap.clone(), owner: c.owner.clone() };
                c2.execute(ops.clone(), id.clone(), U64(now + 60 * NS_PER_SEC), U128(max_in));
                c2
            }));
            if let Ok(c2) = r {
                c = c2;
                let rs = get_created_receipts();
                let mut callbacks = 0;
                let mut wrap_in = 0u128;
                for r in &rs {
                    // (1) receivers only: wrap, token contracts, Plach (NEAR deposit), self (callback).
                    // No fee transfer at execute time: fees move only in on_swap_settled.
                    prop_assert!(allowed.contains(&r.receiver_id.as_str()) || r.receiver_id == me(), "receiver {}", r.receiver_id);
                    if r.receiver_id == me() {
                        callbacks += 1;
                        prop_assert_eq!(r.receipt_indices.len(), 1);
                    } else {
                        prop_assert!(r.receipt_indices.is_empty(), "swap never delayed");
                    }
                    for act in &r.actions {
                        match act {
                            MockAction::FunctionCallWeight { method_name, args, attached_deposit, .. } => {
                                let m = std::str::from_utf8(method_name).unwrap();
                                if r.receiver_id == me() {
                                    prop_assert_eq!(m, "on_swap_settled");
                                    let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_slice(args).unwrap();
                                    let fee: u128 = v["fee"].as_str().unwrap().parse().unwrap();
                                    prop_assert!(fee <= c.get_day().spent_yocto.0);
                                    continue;
                                }
                                prop_assert!(["near_deposit", "near_withdraw", "storage_deposit", "ft_transfer_call", "register_assets", "deposit_near", "withdraw", "storage_withdraw", "withdraw_asset", "claim_lostfound"].contains(&m));
                                if m == "claim_lostfound" {
                                    prop_assert_eq!(r.receiver_id.as_str(), "v2.ref-finance.near");
                                }
                                if m == "storage_withdraw" || m == "withdraw_asset" {
                                    prop_assert_eq!(r.receiver_id.as_str(), "dclv2.ref-labs.near");
                                }
                                if m == "withdraw" {
                                    let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_slice(args).unwrap();
                                    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
                                    prop_assert_eq!(keys, vec!["asset_id", "amount"], "Plach withdraw only to self (no withdraw_to key)");
                                }
                                if m == "ft_transfer_call" {
                                    let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_slice(args).unwrap();
                                    prop_assert!(dexes.contains(&v["receiver_id"].as_str().unwrap()));
                                    if r.receiver_id.as_str() == "wrap.near" {
                                        wrap_in += v["amount"].as_str().unwrap().parse::<u128>().unwrap();
                                    }
                                }
                                if m == "deposit_near" || m == "register_assets" {
                                    prop_assert_eq!(r.receiver_id.as_str(), "dex.intear.near");
                                }
                                if m == "register_assets" {
                                    prop_assert_eq!(attached_deposit.as_yoctonear(), 1);
                                    prop_assert!(!std::str::from_utf8(args).unwrap().contains("\"for\""));
                                }
                                if m == "storage_deposit" {
                                    prop_assert!(std::str::from_utf8(args).unwrap().contains(r#""account_id":"abcd.tt.near""#));
                                }
                            }
                            x => prop_assert!(false, "unexpected action {:?}", x),
                        }
                    }
                }
                prop_assert!(callbacks <= 1);
                let day = c.get_day().spent_yocto.0;
                if wrap_in > 0 { prop_assert!(day >= wrap_in + bps(wrap_in, 100)); }
                // (4) daily cap
                prop_assert!(day <= c.caps.daily_cap_yocto.0);
                prop_assert!(day >= spent_before || day <= max_in);
                // (6) bounded storage
                prop_assert!(c.seen_orders.0.len() <= MAX_SEEN_ORDERS);
                // (3) the same id cannot execute again while its order is still valid
                let again = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut c3 = TradingAccount { seen_orders: c.seen_orders.clone(), day: c.day.clone(), caps: c.caps.clone(), fee: c.fee.clone(), dex_allowlist: c.dex_allowlist.clone(), wrap: c.wrap.clone(), owner: c.owner.clone() };
                    c3.execute(vec![Op::NearDeposit { amount: U128(1) }], id.clone(), U64(now + 60 * NS_PER_SEC), U128(0));
                }));
                prop_assert!(again.is_err());
            }
        }
    }
}

// ======================= v1.3 orders + automation key =======================

const AUTO_PK: &str = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp";

fn auto_pk() -> PublicKey {
    AUTO_PK.parse().unwrap()
}

/// C70-28, for the rows that aren't about it: the revision a fresh read of `id` shows (a fire decided on
/// the current terms). The rule's own rows: tests/v170_wp6.rs `c70_28_*`.
pub(crate) fn rev(id: U64) -> Option<U64> {
    Some(U64(crate::fires::revision(id.0)))
}

/// C70-85, for the rows that aren't about it: `ops` with the output deposits `run` requires put first (amount 0,
/// no NEAR moves): on a relayer fire of `order`, its token_out (not wNEAR, not a Nira position) and its stored Q;
/// for each Chain, Q and its final output (not wNEAR), as check_chain derives it; on a relayer continuation's swap
/// step (C70-86), the route's stored output after the pull. Call it in the execute's context.
/// The rule's own rows: tests/v170_fires.rs and tests/v170_chains.rs `c70_85_*`, chain/tests.rs `c70_86_*`.
pub(crate) fn out_regs(c: &TradingAccount, order: Option<u64>, ops: Vec<Op>) -> Vec<Op> {
    let d = c.dispatch_tolerant();
    let base = venues::Rows {
        allow: std::borrow::Cow::Borrowed(&c.dex_allowlist),
        rules: std::borrow::Cow::Borrowed(&[]),
    };
    let allow: &dyn venues::Table = match &d {
        Some(d) => d,
        None => &base,
    };
    let me = env::current_account_id();
    let e = c.route_env(&me, env::block_timestamp(), 100, allow);
    let nira = |t: &venues::CurveTrade| {
        venues::resolve(allow, &t.venue) == Some(venues::Venue::Factory(venues::FactoryPad::Nira))
    };
    let held = match ops.last() {
        Some(Op::CurveBuy(t)) => nira(t),
        Some(Op::Chain(ch)) => matches!(&ch.leg2, chain::ChainLeg::CurveBuy(t) if nira(t)),
        _ => false,
    };
    // C70-86: a relayer continuation's swap step `[IntentsPull, swap]` registers the route's stored output (not
    // wNEAR, not a Nira position) after the pull, as the executor sends it
    let cont = order.filter(|id| *id >= chain::CONT_BASE && is_relayer(&env::signer_account_pk()));
    if let Some(r) = cont.and_then(chain::cont_route).and_then(|rid| chain::load_route(&rid)) {
        let out = r.cont.map(|t| t.token_out).filter(|t| *t != c.wrap && !held);
        return match (out, &ops[..]) {
            (Some(t), [Op::IntentsPull(_), swap]) if !matches!(swap, Op::StorageDeposit { .. }) => {
                let mut it = ops.into_iter();
                let pull = it.next().unwrap();
                vec![pull, Op::StorageDeposit { token: t, amount: U128(0) }, it.next().unwrap()]
            }
            _ => ops,
        };
    }
    let mut ts: Vec<AccountId> = vec![];
    if let Some(id) = order.filter(|_| is_relayer(&env::signer_account_pk())) {
        if let Some(o) = c.get_order(U64(id)) {
            if o.token_out != c.wrap && !held {
                ts.push(o.order.token_out);
            }
        }
        ts.extend(chain::load_via(id).map(|v| v.q));
    }
    for o in &ops {
        if let Op::Chain(ch) = o {
            ts.push(ch.q.clone());
            if let Ok(li) = chain::leg_info(&e, &ch.leg2, true) {
                if !li.out_is_near && li.out != c.wrap.as_str() && !held {
                    ts.extend(li.out.parse::<AccountId>().ok());
                }
            }
        }
    }
    let mut out: Vec<Op> = vec![];
    for t in ts {
        let has = |x: &Op| matches!(x, Op::StorageDeposit { token, .. } if *token == t);
        if !ops.iter().any(has) && !out.iter().any(has) {
            out.push(Op::StorageDeposit { token: t, amount: U128(0) });
        }
    }
    out.extend(ops);
    out
}

/// Context signed by `pk` (device default pk vs automation pk).
fn ctx_pk(pred: &str, pk: Option<PublicKey>, deposit: u128, now: u64) {
    ctx_pk_gas(pred, pk, deposit, now, 300);
}

/// `ctx_pk` with `tgas` prepaid (a Chain's tests give MOCK_PREPAID_TGAS).
fn ctx_pk_gas(pred: &str, pk: Option<PublicKey>, deposit: u128, now: u64, tgas: u64) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(10 * NEAR))
        .block_timestamp(now)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(tgas));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    testing_env!(b.build());
}

/// Mock storage_usage is per-context; order-heavy tests need a realistic figure.
fn big_ctx(pred: &str, now: u64) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .account_balance(NearToken::from_yoctonear(100 * NEAR))
        .storage_usage(100_000)
        .block_timestamp(now)
        .build());
}

fn with_automation() -> TradingAccount {
    let mut c = new_account();
    ctx("owner.near", 1, 10 * NEAR, T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    c
}

/// v1.4.8: no default weekly relayer allowance; tests of the weekly accounting opt into the
/// former default (10 NEAR) explicitly.
const V147_DEFAULT_WEEKLY: u128 = 10 * NEAR;

fn with_automation_weekly(weekly: u128) -> TradingAccount {
    let mut c = with_automation();
    ctx("owner.near", 1, 10 * NEAR, T0);
    c.owner_set_relayer_allowance(U128(weekly));
    c
}

/// A1-F2: the key is stored by the success callback of the AddKey batch.
fn automation_cb(c: &mut TradingAccount, pk: PublicKey, success: bool) {
    let rs = get_created_receipts();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![if success { PromiseResult::Successful(vec![]) } else { PromiseResult::Failed }],
    );
    let _ = rs;
    c.on_automation_set(pk, None, None, None, None);
}

fn place_buy(c: &mut TradingAccount, amount: u128, min_out: u128) -> u64 {
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    c.place_order(
        a("wrap.near"),
        a("meme.near"),
        U128(amount),
        U128(min_out),
        r#"{"kind":"limit","price":"0.001"}"#.into(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a("v2.ref-finance.near")],
    )
    .0
}

/// v1.4.1 (D6): buy orders are executed by a device key (tab runner); the relayer is sell-only.
fn exec_order(c: &mut TradingAccount, id: u64, ops: Vec<Op>) {
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    c.execute_order(U64(id), ops, None, crate::tests::rev(U64(id)));
}

fn order_buy_ops(amount: u128, min_out: u128) -> Vec<Op> {
    vec![
        Op::StorageDeposit { token: a("meme.near"), amount: U128(1_250_000_000_000_000_000_000) },
        Op::NearDeposit { amount: U128(amount) },
        Op::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(amount),
            msg: rhea_msg("wrap.near", "meme.near", min_out),
            gas: U64(150 * TGAS),
        },
    ]
}

#[test]
fn automation_key_install_rotate_revoke() {
    let mut c = new_account();
    ctx("owner.near", 1, 10 * NEAR, T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    let rs = get_created_receipts();
    assert_eq!(rs.len(), 2, "key batch + on_automation_set callback");
    assert_eq!(c.get_automation_key(), None, "A1-F2: not stored before the batch succeeded");
    automation_cb(&mut c, auto_pk(), true);
    match &rs[0].actions[..] {
        [MockAction::AddKeyWithFunctionCall { receiver_id, method_names, allowance, .. }] => {
            assert_eq!(receiver_id, &me());
            assert_eq!(method_names, &vec!["execute_order".to_string()]);
            assert_eq!(allowance.map(|x| x.as_yoctonear()), Some(NEAR), "allowance bounds gas burn");
        }
        x => panic!("{x:?}"),
    }
    assert_eq!(c.get_automation_key(), Some(auto_pk()));
    // rotate. v1.7 (WP10, plan §5.12): the batch only adds the new key; the old one is retired and
    // deleted once the account is not in flight, in a batch of its own (a gas key above 1 N would
    // fail an AddKey batch it shared)
    let pk2: PublicKey = "ed25519:DcA2MzgpJbrUATQLLceocVckhhAqrkingax4oJ9kZ847".parse().unwrap();
    ctx("owner.near", 1, 10 * NEAR, T0);
    c.owner_set_automation_key(pk2.clone(), U128(NEAR), None, None);
    let acts = get_created_receipts()[0].actions.clone();
    assert!(acts.len() == 1 && matches!(acts[0], MockAction::AddKeyWithFunctionCall { .. }), "{acts:?}");
    // A1-F2: a FAILED batch (e.g. pk already on the account) changes nothing
    automation_cb(&mut c, pk2.clone(), false);
    assert_eq!(c.get_automation_key(), Some(auto_pk()));
    automation_cb(&mut c, pk2.clone(), true);
    assert_eq!(c.get_automation_key(), Some(pk2.clone()));
    // rules
    for (pred, dep, allow, code) in [
        ("owner.near", 1, NEAR / 10, "E_ALLOWANCE"),
        ("abcd.tt.near", 1, NEAR, "E_NOT_OWNER"),
        ("owner.near", 0, NEAR, "E_ONE_YOCTO"),
    ] {
        ctx(pred, dep, 10 * NEAR, T0);
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| c.owner_set_automation_key(
                auto_pk(),
                U128(allow),
                None,
                None
            ))),
            code
        );
    }
    // device one-click revoke, 1.6.0's meaning (v1.7, C70-81): the key's DeleteKey, the slot vacated
    ctx(me().as_str(), 0, 10 * NEAR, T0);
    c.revoke_automation();
    assert!(format!("{:?}", get_created_receipts()[0].actions[0]).starts_with("DeleteKey"));
    assert_eq!(c.get_automation_key(), None);
}

type OrderArgs = (AccountId, AccountId, u128, u128, String, u64, Vec<AccountId>);

#[test]
fn place_order_rules_and_bounds() {
    const DEFAULT_TRIGGER_META: usize =
        crate::platform::model::LIMITS[crate::platform::model::L_MAX_TRIGGER_META].default as usize;
    const DEFAULT_OPEN_ORDERS: usize =
        crate::platform::model::LIMITS[crate::platform::model::L_MAX_OPEN_ORDERS].default as usize;
    let mut c = new_account();
    // v1.4.3 (SC-2): each placement's prepaid gas is charged; room for ~80 calls at 300 TGas
    c.caps = caps(2 * NEAR, 1_000 * NEAR);
    let base = |c: &mut TradingAccount, f: &dyn Fn(&mut OrderArgs)| {
        let mut p = (
            a("wrap.near"),
            a("meme.near"),
            NEAR,
            5,
            String::new(),
            T0 + 60 * NS_PER_SEC,
            vec![a("v2.ref-finance.near")],
        );
        f(&mut p);
        big_ctx(me().as_str(), T0 + 1);
        c.place_order(p.0, p.1, U128(p.2), U128(p.3), p.4, U64(p.5), p.6)
    };
    type Mut = Box<dyn Fn(&mut OrderArgs)>;
    let cases: Vec<(&str, Mut)> = vec![
        ("E_BAD_ORDER", Box::new(|p| p.2 = 0)),
        ("E_BAD_ORDER", Box::new(|p| p.3 = 0)),
        ("E_BAD_ORDER", Box::new(|p| p.1 = a("wrap.near"))),
        ("E_BAD_ORDER", Box::new(|p| p.1 = me())),
        // v1.7 (O-07): the effective max_trigger_meta, 512 B by default (1.6.0: 256)
        ("E_BAD_ORDER", Box::new(|p| p.4 = "x".repeat(DEFAULT_TRIGGER_META + 1))),
        ("E_BAD_ORDER", Box::new(|p| p.6 = vec![])),
        // v1.7 (C70-28, NL-10): MAX_ORDER_DEXES 8 (1.6.0: 3, so 4 was refused)
        ("E_BAD_ORDER", Box::new(|p| p.6 = vec![a("v2.ref-finance.near"); MAX_ORDER_DEXES + 1])),
        ("E_BAD_DEX", Box::new(|p| p.6 = vec![a("evil.near")])),
        ("E_EXPIRED", Box::new(|p| p.5 = T0)),
        // v1.7 (WP6, T15 removed): no ceiling on an order's expiry (tests/v170_wp6.rs t15)
    ];
    for (code, f) in cases {
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| {
                base(&mut c, &*f);
            })),
            code
        );
    }
    // bounded: v1.7 (O-08) the effective max_open_orders, 128 by default (1.6.0: 64), then
    // E_ORDER_LIMIT; nothing spent by placing
    for _ in 0..DEFAULT_OPEN_ORDERS {
        base(&mut c, &|_| {});
    }
    assert_eq!(c.get_orders().len(), DEFAULT_OPEN_ORDERS);
    assert_eq!(c.day.spent_yocto, 0);
    assert!(c.get_day().gas_spent_yocto.0 > 0, "SC-2: place_order gas is charged");
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            base(&mut c, &|_| {});
        })),
        "E_ORDER_LIMIT"
    );
    // expired orders are pruned on the next placement, v1.7 (O-08): at most 32, the oldest
    // expiry first, ties by id (here ids 1..=32)
    // (mock: storage_usage is per-context, so give this call a realistic figure)
    testing_env!(VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(100 * NEAR))
        .storage_usage(100_000)
        .block_timestamp(T0 + 61 * NS_PER_SEC)
        .build());
    let id = c.place_order(
        a("wrap.near"),
        a("meme.near"),
        U128(1),
        U128(1),
        String::new(),
        U64(T0 + 120 * NS_PER_SEC),
        vec![a("v2.ref-finance.near")],
    );
    let ids: Vec<u64> = c.get_orders().iter().map(|o| o.id.0).collect();
    assert_eq!(ids, (33..=DEFAULT_OPEN_ORDERS as u64).chain([id.0]).collect::<Vec<_>>());
    // only device keys (not owner directly, not the automation key)
    let mut c = with_automation();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ctx("owner.near", 0, 10 * NEAR, T0 + 1);
        c.place_order(
            a("wrap.near"),
            a("meme.near"),
            U128(1),
            U128(1),
            String::new(),
            U64(T0 + NS_PER_SEC * 60),
            vec![a("v2.ref-finance.near")],
        );
    }));
    assert!(format!("{:?}", r.err().and_then(|e| e.downcast_ref::<String>().cloned())).contains("E_NOT_SELF"));
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 1);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            c.place_order(
                a("wrap.near"),
                a("meme.near"),
                U128(1),
                U128(1),
                String::new(),
                U64(T0 + NS_PER_SEC * 60),
                vec![a("v2.ref-finance.near")],
            );
        })),
        "E_AUTOMATION_KEY"
    );
}

#[test]
fn cancel_order_rules() {
    let mut c = with_automation();
    let id = place_buy(&mut c, NEAR, 5);
    let id2 = place_buy(&mut c, NEAR, 5);
    // automation key may not cancel; strangers may not; owner needs 1 yocto
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 1);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.cancel_order(U64(id)))), "E_AUTOMATION_KEY");
    ctx("evil.near", 1, 10 * NEAR, T0 + 1);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.cancel_order(U64(id)))), "E_NOT_SELF");
    ctx("owner.near", 0, 10 * NEAR, T0 + 1);
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.cancel_order(U64(id)))), "E_ONE_YOCTO");
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    c.cancel_order(U64(id));
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    c.cancel_order(U64(id2));
    assert!(c.get_orders().is_empty());
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.cancel_order(U64(id)))), "E_NO_ORDER");
    // a cancelled order can't be executed
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec_order(&mut c, id, order_buy_ops(NEAR, 5)))),
        "E_NO_ORDER"
    );
}

#[test]
fn execute_order_happy_path_and_settle() {
    let mut c = with_automation();
    let id = place_buy(&mut c, NEAR, 5);
    exec_order(&mut c, id, order_buy_ops(NEAR, 6)); // better than the order's min_out is fine
    assert!(c.get_order(U64(id)).unwrap().pending);
    assert_eq!(c.day.spent_yocto, NEAR + NEAR / 100 + 1_250_000_000_000_000_000_000, "counted when executed");
    let rs = get_created_receipts();
    let cb = rs.iter().find(|r| r.receiver_id == me()).unwrap();
    match &cb.actions[0] {
        MockAction::FunctionCallWeight { args, .. } => {
            let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_slice(args).unwrap();
            assert_eq!(v["order_id"], id.to_string());
            assert_eq!(v["client_order_id"], format!("order:{id}"));
        }
        x => panic!("{x:?}"),
    }
    // exactly once: pending order can't be executed again
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec_order(&mut c, id, order_buy_ops(NEAR, 6)))),
        "E_ORDER_PENDING"
    );
    // swap failed (used 0) -> reopened, spend returned
    settle_order(&mut c, ok_json(0), id);
    assert!(!c.get_order(U64(id)).unwrap().pending);
    assert_eq!(c.day.spent_yocto, 1_250_000_000_000_000_000_000);
    // retry succeeds -> filled and removed
    exec_order(&mut c, id, order_buy_ops(NEAR, 5));
    settle_order(&mut c, ok_json(NEAR), id);
    assert!(c.get_order(U64(id)).is_none());
    assert!(get_logs().iter().any(|l| l.contains("order_filled")));
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec_order(&mut c, id, order_buy_ops(NEAR, 5)))),
        "E_NO_ORDER"
    );
}

fn settle_order(c: &mut TradingAccount, result: PromiseResult, id: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .storage_usage(STORAGE_BYTES)
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 3)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
    c.on_swap_settled(
        format!("order:{id}"),
        U128(NEAR),
        U128(NEAR),
        U128(NEAR / 100),
        U64(D0),
        Some(U64(id)),
        None,
        None,
        None,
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
}

#[test]
fn execute_order_rejections() {
    type Case = (&'static str, Box<dyn Fn(&mut TradingAccount, u64)>);
    let cases: Vec<Case> = vec![
        (
            // v1.4.1 (D6) sell-only; v1.4.7: relayer buys are bounded by the weekly allowance
            "E_RELAYER_WEEKLY",
            Box::new(|c, id| {
                ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 2);
                near_sdk::env::storage_write(b"ra", &0u128.to_le_bytes());
                c.execute_order(U64(id), order_buy_ops(NEAR, 5), None, crate::tests::rev(U64(id)));
            }),
        ),
        (
            "E_NOT_SELF",
            Box::new(|c, id| {
                ctx_pk("evil.near", Some(auto_pk()), 0, T0 + 2);
                c.execute_order(U64(id), order_buy_ops(NEAR, 5), None, crate::tests::rev(U64(id)));
            }),
        ),
    ];
    for (code, f) in cases {
        let mut c = with_automation();
        let id = place_buy(&mut c, NEAR, 5);
        let msg = panics(std::panic::AssertUnwindSafe(|| f(&mut c, id)));
        assert_eq!(msg, code);
        let _ = c.get_order(U64(id));
    }
    // a device key (tab runner) may execute a buy order, with or without a relayer installed
    let mut c = new_account();
    let id = place_buy(&mut c, NEAR, 5);
    exec_order(&mut c, id, order_buy_ops(NEAR, 5));
    assert!(c.get_order(U64(id)).unwrap().pending);
}

// ======================= v1.4.1: D5 (UTC day) and D6 (sell-only relayer) =======================

const DAY: u64 = 86_400 * NS_PER_SEC;

fn place_sell(c: &mut TradingAccount, amount: u128, min_out: u128) -> u64 {
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    c.place_order(
        a("meme.near"),
        a("wrap.near"),
        U128(amount),
        U128(min_out),
        r#"{"kind":"tp"}"#.into(),
        U64(T0 + 30 * DAY),
        vec![a("v2.ref-finance.near")],
    )
    .0
}

fn order_sell_ops(amount: u128, min_out: u128) -> Vec<Op> {
    vec![Op::FtTransferCall {
        token: a("meme.near"),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(amount),
        msg: rhea_msg("meme.near", "wrap.near", min_out),
        gas: U64(150 * TGAS),
    }]
}

fn relayer_fire(c: &mut TradingAccount, id: u64, amount: u128, min_out: u128, now: u64) {
    ctx_pk(me().as_str(), Some(auto_pk()), 0, now);
    c.execute_order(U64(id), order_sell_ops(amount, min_out), None, crate::tests::rev(U64(id)));
}

#[test]
fn d5_utc_day_window_and_migration() {
    // pure rules
    let midnight = D0 + DAY;
    let mut d = Day { start_ns: D0, spent_yocto: 7 };
    roll_day(&mut d, midnight - 1);
    assert_eq!(d, Day { start_ns: D0, spent_yocto: 7 }, "same UTC day");
    roll_day(&mut d, midnight);
    assert_eq!(d, Day { start_ns: midnight, spent_yocto: 0 }, "resets exactly at 00:00 UTC");
    // legacy (pre-v1.4.1) rolling window started yesterday 20:00, still live: spent kept today
    let legacy = D0 - 4 * 3_600 * NS_PER_SEC;
    let mut d = Day { start_ns: legacy, spent_yocto: 9 };
    roll_day(&mut d, D0 + 3_600 * NS_PER_SEC);
    assert_eq!(d, Day { start_ns: D0, spent_yocto: 9 });
    roll_day(&mut d, midnight);
    assert_eq!(d.spent_yocto, 0);
    // expired legacy window: reset
    let mut d = Day { start_ns: D0 - DAY - 1, spent_yocto: 9 };
    roll_day(&mut d, D0 + 1);
    assert_eq!(d, Day { start_ns: D0, spent_yocto: 0 });
    // contract: a new account's window starts at 00:00 UTC; view shows the reset time
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, buy(NEAR), "o1", 2 * NEAR);
    let v = c.get_day();
    assert_eq!((v.start_ns.0, v.resets_at_ns.0), (D0, midnight));
    ctx(me().as_str(), 0, 10 * NEAR, midnight);
    assert_eq!(c.get_day().spent_yocto.0, 0, "reset at 00:00 UTC, not 24 h after the first spend");
    // withdraw window too
    assert_eq!(c.get_withdraw_day().resets_at_ns.0, midnight + DAY);
}

#[test]
fn d5_legacy_gas_tally_carries_into_utc_day() {
    let mut c = new_account();
    // simulate a v1.3.2 state: rolling window from yesterday 20:00 with spend + gas tally
    let legacy = D0 - 4 * 3_600 * NS_PER_SEC;
    c.day = Day { start_ns: legacy, spent_yocto: NEAR };
    let mut v = legacy.to_le_bytes().to_vec();
    v.extend_from_slice(&(NEAR / 10).to_le_bytes());
    env::storage_write(b"gd", &v);
    ctx(me().as_str(), 0, 10 * NEAR, D0 + 1);
    let d = c.get_day();
    assert_eq!((d.start_ns.0, d.spent_yocto.0, d.gas_spent_yocto.0), (D0, NEAR, NEAR / 10));
    ctx(me().as_str(), 0, 10 * NEAR, D0 + DAY);
    let d = c.get_day();
    assert_eq!((d.spent_yocto.0, d.gas_spent_yocto.0), (0, 0));
}

#[test]
fn d6_relayer_sell_only_and_weekly_allowance() {
    let mut c = with_automation_weekly(V147_DEFAULT_WEEKLY);
    ctx(me().as_str(), 0, 10 * NEAR, T0);
    let v = c.get_relayer_week();
    assert_eq!(v.allowance_yocto, Some(U128(V147_DEFAULT_WEEKLY)));
    // T0 is a Friday: the ISO week starts Monday 00:00 UTC
    assert_eq!(v.start_ns.0, iso_week_start(T0));
    assert_eq!((v.start_ns.0 / DAY + 3) % 7, 0, "Monday");
    assert!(v.start_ns.0 <= T0 && T0 < v.resets_at_ns.0 && v.resets_at_ns.0 - v.start_ns.0 == 7 * DAY);
    // sells fire; min_out counts
    let s1 = place_sell(&mut c, 10u128.pow(24), 6 * NEAR);
    relayer_fire(&mut c, s1, 10u128.pow(24), 6 * NEAR, T0 + 2);
    assert_eq!(c.get_relayer_week().spent_yocto.0, 6 * NEAR);
    // 6 + 5 > 10: refused, nothing counted
    let s2 = place_sell(&mut c, 10u128.pow(24), 5 * NEAR);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| relayer_fire(&mut c, s2, 10u128.pow(24), 5 * NEAR, T0 + 3))),
        "E_RELAYER_WEEKLY"
    );
    assert_eq!(c.get_relayer_week().spent_yocto.0, 6 * NEAR);
    // the device key can still run it (tab runner), uncounted
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 4);
    c.execute_order(U64(s2), order_sell_ops(10u128.pow(24), 5 * NEAR), None, crate::tests::rev(U64(s2)));
    assert_eq!(c.get_relayer_week().spent_yocto.0, 6 * NEAR);
    // owner raises the allowance
    ctx("owner.near", 1, 10 * NEAR, T0 + 5);
    c.owner_set_relayer_allowance(U128(20 * NEAR));
    assert_eq!(c.get_relayer_week().allowance_yocto, Some(U128(20 * NEAR)));
    // resets next Monday 00:00 UTC
    let next = c.get_relayer_week().resets_at_ns.0;
    ctx(me().as_str(), 0, 10 * NEAR, next);
    assert_eq!(c.get_relayer_week().spent_yocto.0, 0);
    // device may not set the allowance
    let mut c2 = with_automation();
    ctx(me().as_str(), 0, 10 * NEAR, T0);
    assert_eq!(panics(move || c2.owner_set_relayer_allowance(U128(u128::MAX))), "E_NOT_OWNER");
}

#[test]
fn d6_failed_relayer_fire_returns_allowance() {
    let mut c = with_automation_weekly(V147_DEFAULT_WEEKLY);
    let floor = V147_DEFAULT_WEEKLY / MAX_RELAYER_FIRES_PER_WEEK;
    let s1 = place_sell(&mut c, 10u128.pow(24), 4 * NEAR);
    relayer_fire(&mut c, s1, 10u128.pow(24), 4 * NEAR, T0 + 2);
    let rs = get_created_receipts();
    let cb = rs.iter().find(|r| r.receiver_id == me()).unwrap();
    let args: near_sdk::serde_json::Value = match &cb.actions[0] {
        MockAction::FunctionCallWeight { args, .. } => near_sdk::serde_json::from_slice(args).unwrap(),
        x => panic!("{x:?}"),
    };
    // v1.4.8 (RA7-1): only the part above the floor is refundable
    assert_eq!(args["relayer_counted"], (4 * NEAR - floor).to_string());
    let wk = args["relayer_week"].as_str().unwrap().parse::<u64>().unwrap();
    // swap failed (provable) -> order reopened and the allowance returned
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .storage_usage(STORAGE_BYTES)
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 5)
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![PromiseResult::Failed],
    );
    c.on_swap_settled(
        format!("order:{s1}"),
        U128(10u128.pow(24)),
        U128(0),
        U128(NEAR / 100),
        U64(D0),
        Some(U64(s1)),
        Some(U64(wk)),
        Some(U128(4 * NEAR - floor)),
        None,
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
    assert!(!c.get_order(U64(s1)).unwrap().pending, "reopened");
    // the floor stays charged (<= 20 fires per week, failures included)
    assert_eq!(c.get_relayer_week().spent_yocto.0, floor);
}

#[test]
fn automation_key_cannot_use_device_methods() {
    let mut c = with_automation();
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 1);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec(&mut c, buy(NEAR), "x", 2 * NEAR))),
        "E_AUTOMATION_KEY"
    );
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.withdraw_to_owner(None, U128(1)))),
        "E_AUTOMATION_KEY"
    );
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.lower_caps(caps(1, 1)))), "E_AUTOMATION_KEY");
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.revoke_automation())), "E_AUTOMATION_KEY");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]
    /// A compromised automation key can only execute EXISTING open orders, exactly as placed
    /// (input token/amount, order DEX, output token, parsed min_out >= order.min_out), once
    /// at a time; nothing else moves.
    #[test]
    fn compromised_automation_key(attempts in prop::collection::vec((0u64..6, prop::collection::vec(arb_op(), 0..5)), 1..30)) {
        let mut c = with_automation();
        let placed: Vec<(u64, Order)> = (0..3).map(|i| {
            let id = place_buy(&mut c, NEAR / 2 + i as u128, 1_000 + i as u128);
            (id, c.get_order(U64(id)).unwrap().order)
        }).collect();
        for (oid, ops) in attempts {
            let before = c.get_order(U64(oid));
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut c2 = TradingAccount { seen_orders: c.seen_orders.clone(), day: c.day.clone(), caps: c.caps.clone(), fee: c.fee.clone(), dex_allowlist: c.dex_allowlist.clone(), wrap: c.wrap.clone(), owner: c.owner.clone() };
                exec_order(&mut c2, oid, ops.clone());
                c2
            }));
            match r {
                Ok(c2) => {
                    let o = before.expect("executed a non-existent order");
                    prop_assert!(!o.pending, "executed a pending order twice");
                    prop_assert!(placed.iter().any(|(i, p)| *i == oid && p == &o.order));
                    let swaps: Vec<&Op> = ops.iter().filter(|op| matches!(op, Op::FtTransferCall { .. } | Op::PlachDepositNear { .. })).collect();
                    prop_assert_eq!(swaps.len(), 1);
                    if let Op::FtTransferCall { token, receiver_id, amount, msg, .. } = swaps[0] {
                        prop_assert_eq!(token, &o.token_in);
                        prop_assert_eq!(amount.0, o.amount_in.0);
                        prop_assert!(o.dexes.contains(receiver_id));
                        let kind = crate::kind_in(&c.dex_allowlist, receiver_id).unwrap();
                        let s = msg::parse(kind, msg, &Ctx { self_id: &me(), wrap: &a("wrap.near"), token_in: token, referrer: &a("fees.near") }).unwrap();
                        prop_assert!(s.min_out >= o.min_out.0 && s.out == o.token_out.as_str());
                    }
                    for op in &ops {
                        let allowed = matches!(op, Op::FtTransferCall { .. } | Op::PlachDepositNear { .. } | Op::StorageDeposit { .. } | Op::PlachRegisterAssets { .. } | Op::NearDeposit { .. });
                        prop_assert!(allowed, "op kind not allowed for orders");
                    }
                    prop_assert!(c2.day.spent_yocto <= c2.caps.daily_cap_yocto.0);
                    c = c2;
                }
                Err(_) => {
                    // mocked storage is not rolled back on panic; restore the order record
                    if let Some(o) = &before { save_order(oid, o); }
                }
            }
        }
    }
}

#[test]
fn compromised_key_valid_execution_is_reachable() {
    // sanity for the proptest above: a matching attempt does succeed
    let mut c = with_automation();
    let id = place_buy(&mut c, NEAR / 2, 1_000);
    exec_order(&mut c, id, order_buy_ops(NEAR / 2, 1_000));
    assert!(c.get_order(U64(id)).unwrap().pending);
}

// ======================= v1.2.1 hardening (audit) =======================

#[test]
fn hardening_storage_deposit_targets() {
    let st = U128(1_250_000_000_000_000_000_000);
    // alone: only wrap / allowlisted DEXes
    for (tok, ok_) in
        [("evil.near", false), ("meme.near", false), ("wrap.near", true), ("dex.intear.near", true)]
    {
        let mut c = new_account();
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exec(&mut c, vec![Op::StorageDeposit { token: a(tok), amount: st }], "s", NEAR)
        }));
        assert_eq!(r.is_ok(), ok_, "{tok}");
    }
    // with a swap: its input and output token become valid targets, others don't
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let mut ops = vec![Op::StorageDeposit { token: a("meme.near"), amount: st }];
    ops.extend(buy(NEAR / 10));
    exec(&mut c, ops, "b", NEAR);
    let mut ops = vec![Op::StorageDeposit { token: a("evil.near"), amount: st }];
    ops.extend(buy(NEAR / 10));
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, ops, "c", NEAR))), "E_STORAGE_TARGET");
}

#[test]
fn hardening_referrer_must_be_platform() {
    for (m, ok_) in [
        (
            rhea_msg("wrap.near", "meme.near", 5)
                .replace(r#""force":0"#, r#""force":0,"referral_id":"evil.near""#),
            false,
        ),
        (
            rhea_msg("wrap.near", "meme.near", 5)
                .replace(r#""force":0"#, r#""force":0,"referral_id":"fees.near""#),
            true,
        ),
        (rhea_msg("wrap.near", "meme.near", 5), true),
    ] {
        let mut c = new_account();
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let mut ops = buy(NEAR / 10);
        if let Op::FtTransferCall { msg, .. } = &mut ops[1] {
            *msg = m.clone();
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exec(&mut c, ops, "r", NEAR)));
        assert_eq!(r.is_ok(), ok_, "{m}");
    }
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let mut ops = plach_buy_ops(NEAR / 10, 7);
    if let Op::PlachDepositNear { msg, .. } = &mut ops[3] {
        *msg = msg.replace("fees.near", "evil.near");
    }
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, ops, "p", NEAR))), "E_REFERRER");
    let dcl = r#"{"Swap":{"pool_ids":["p"],"output_token":"meme.near","min_output_amount":"5","referral_id":"evil.near"}}"#;
    assert_eq!(ctx_parse(DexKind::RheaDcl, dcl, "wrap.near"), Err("E_REFERRER"));
}

#[test]
fn hardening_swap_gas_caps_per_kind() {
    for (dex, g, ok_) in [
        ("v2.ref-finance.near", MAX_SWAP_GAS_RHEA, true),
        ("v2.ref-finance.near", MAX_SWAP_GAS_RHEA + 1, false),
        ("dclv2.ref-labs.near", MAX_SWAP_GAS_DCL + 1, false),
    ] {
        let mut c = new_account();
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let msg = if dex.starts_with("dcl") {
            r#"{"Swap":{"pool_ids":["meme.near|x.near|2000"],"output_token":"x.near","min_output_amount":"5"}}"#.to_string()
        } else {
            rhea_msg("meme.near", "x.near", 5)
        };
        let ops = vec![Op::FtTransferCall {
            token: a("meme.near"),
            receiver_id: a(dex),
            amount: U128(1),
            msg,
            gas: U64(g * TGAS),
        }];
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exec(&mut c, ops, "g", 0)));
        assert_eq!(r.is_ok(), ok_, "{dex} {g}");
    }
}

#[test]
fn hardening_gas_counts_toward_daily_cap() {
    // a zero-spend op sequence (sell into a non-NEAR token) still consumes the daily cap
    let mut c = new_account();
    ctx("owner.near", 1, 10 * NEAR, T0);
    c.owner_set_caps(caps(NEAR, NEAR / 10));
    let ops = || {
        vec![Op::FtTransferCall {
            token: a("gasburner.near"),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(1),
            msg: rhea_msg("gasburner.near", "x.near", 5),
            gas: U64(200 * TGAS),
        }]
    };
    let mut n = 0;
    loop {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1 + n);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exec(&mut c, ops(), &format!("g{n}"), 0)
        }));
        if r.is_err() {
            break;
        }
        n += 1;
        assert!(n < 100, "gas burn not bounded by the daily cap");
    }
    let d = c.get_day();
    assert_eq!(d.spent_yocto.0, 0);
    assert!(d.gas_spent_yocto.0 <= NEAR / 10 && d.gas_spent_yocto.0 > 0);
    let per = 300 * TGAS as u128 * GAS_PRICE_BOUND; // A1-F1: whole prepaid gas
    assert_eq!(n as u128, NEAR / 10 / per, "exactly floor(cap / per-execute gas) executes");
    // withdraw_to_owner(ft) is charged too (45 TGas each, 43 before C70-42 B2's GAS_WITHDRAW_CB 12) and refused once the cap is used;
    // v1.4.3 (CAPACCT-001): so is its storage deposit to the token (MAX_STORAGE_DEPOSIT)
    let left = NEAR / 10 - d.gas_spent_yocto.0;
    let wd = (GAS_FT_STORAGE + GAS_FT_SEND + GAS_WITHDRAW_CB + 3 * GAS_PER_ACTION) * TGAS;
    assert_eq!(wd, 45 * TGAS, "register + transfer + report");
    let w = wd as u128 * GAS_PRICE_BOUND; // v1.3.2: register + transfer + report
    for i in 0..(left / (w + MAX_STORAGE_DEPOSIT)) {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1_000 + i as u64);
        c.withdraw_to_owner(Some(a("gasburner.near")), U128(1));
    }
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2_000);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| c.withdraw_to_owner(Some(a("gasburner.near")), U128(1)))),
        "E_CAP_DAILY"
    );
    // new window: tally resets
    ctx(me().as_str(), 0, 10 * NEAR, T0 + DAY_NS + 5);
    c.withdraw_to_owner(Some(a("gasburner.near")), U128(1));
    assert_eq!(c.get_day().gas_spent_yocto.0, wd as u128 * GAS_PRICE_BOUND);
    assert_eq!(c.get_day().spent_yocto.0, MAX_STORAGE_DEPOSIT);
}

// ======================= A1 audit regressions (ported from audit/a1-contracts) =======================

/// A1-F1 (u01): the swap receives exactly its declared gas (weight 0) and the WHOLE prepaid
/// gas is charged, so nothing reachable by a hostile token escapes the daily cap.
#[test]
fn a1_u01_swap_leftover_gas_is_charged() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let ops = vec![Op::FtTransferCall {
        token: a("burner.near"),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(1),
        msg: rhea_msg("burner.near", "x.near", 1),
        gas: U64(MIN_SWAP_GAS * TGAS),
    }];
    exec(&mut c, ops, "g", 0);
    let mut weights = vec![];
    for r in get_created_receipts() {
        for act in r.actions {
            if let MockAction::FunctionCallWeight { gas_weight, .. } = act {
                weights.push(gas_weight.0);
            }
        }
    }
    assert!(weights.iter().all(|w| *w == 0), "no call may receive leftover gas: {weights:?}");
    assert_eq!(c.get_day().gas_spent_yocto.0, 300 * TGAS as u128 * GAS_PRICE_BOUND, "whole prepaid charged");
    // declarations below the minimum are refused
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let ops = vec![Op::FtTransferCall {
        token: a("burner.near"),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(1),
        msg: rhea_msg("burner.near", "x.near", 1),
        gas: U64(TGAS),
    }];
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, ops, "h", 0))), "E_GAS");
}

/// A1-F5 (u02): one execute_order wraps at most amount_in in total.
#[test]
fn a1_u02_order_total_wrap_bounded_by_amount_in() {
    let mut c = with_automation();
    let id = place_buy(&mut c, NEAR / 2, 5);
    let mut ops = vec![Op::NearDeposit { amount: U128(NEAR / 4) }; 3];
    ops.push(Op::FtTransferCall {
        token: a("wrap.near"),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(NEAR / 2),
        msg: rhea_msg("wrap.near", "meme.near", 5),
        gas: U64(150 * TGAS),
    });
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec_order(&mut c, id, ops))), "E_ORDER_OPS");
    // exactly amount_in split over two wraps is fine
    let mut c = with_automation();
    let id = place_buy(&mut c, NEAR / 2, 5);
    let mut ops = vec![Op::NearDeposit { amount: U128(NEAR / 4) }; 2];
    ops.push(Op::FtTransferCall {
        token: a("wrap.near"),
        receiver_id: a("v2.ref-finance.near"),
        amount: U128(NEAR / 2),
        msg: rhea_msg("wrap.near", "meme.near", 5),
        gas: U64(150 * TGAS),
    });
    exec_order(&mut c, id, ops);
}

/// A1-F3 (u03): Plach final-asset Withdraw must follow the final swap.
#[test]
fn a1_u03_plach_withdraw_must_follow_final_swap() {
    let (me_, wrap, r) = (me(), a("wrap.near"), a("fees.near"));
    let swap = r#"{"SwapSimple":{"dex_id":"d","message":"","asset_in":"near","asset_out":"nep141:meme.near","amount":{"Amount":{"ExactIn":"100"}},"constraint":"1000"}}"#;
    for w in [
        r#"{"Withdraw":{"asset_id":"nep141:meme.near","amount":{"Full":{"at_least":null}}}}"#,
        r#"{"Withdraw":{"asset_id":"nep141:meme.near","amount":{"Exact":"1000"}}}"#,
    ] {
        let m = format!(r#"{{"operations":[{w},{swap}]}}"#);
        assert_eq!(msg::parse_plach_near(&m, &me_, &wrap, &r), Err("E_BAD_MSG"), "{m}");
        let ok_ = format!(r#"{{"operations":[{swap},{w}]}}"#);
        assert!(msg::parse_plach_near(&ok_, &me_, &wrap, &r).is_ok());
    }
}

/// A1-F6 (u04), clamp semantics: lower_caps below the current window's spend is allowed (the
/// device may always lower); `spent` is kept (it is history) and NO further execute is
/// accepted in that window (effective remaining = max(0, cap - spent - gas_spent)).
#[test]
fn a1_u04_lower_caps_below_spent_blocks_further_spend() {
    let mut c = new_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, buy(NEAR), "b", 2 * NEAR);
    let spent = c.get_day().spent_yocto.0;
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    c.lower_caps(caps(1, 1));
    assert_eq!(c.get_day().spent_yocto.0, spent);
    for (i, ops) in [buy(1), vec![Op::NearDeposit { amount: U128(1) }]].into_iter().enumerate() {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 3 + i as u64);
        let m = panics(std::panic::AssertUnwindSafe(|| exec(&mut c, ops, &format!("c{i}"), 1)));
        assert!(m == "E_CAP_DAILY" || m == "E_CAP_TRADE", "{m}");
    }
}

/// A1-F4 (u07): an order reopens only on a PROVABLE refund. A user-chosen token_in reporting
/// "0" leaves the order consumed (can't be refilled); wrap.near "0" or a failed batch reopens.
#[test]
fn a1_u07_order_reopens_only_on_provable_refund() {
    // sell order of a (possibly non-standard) token
    let sell_order = |c: &mut TradingAccount| {
        big_ctx(me().as_str(), T0 + 1);
        c.place_order(
            a("meme.near"),
            a("wrap.near"),
            U128(1000),
            U128(5),
            String::new(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a("v2.ref-finance.near")],
        )
        .0
    };
    let sell_ops = || {
        vec![Op::FtTransferCall {
            token: a("meme.near"),
            receiver_id: a("v2.ref-finance.near"),
            amount: U128(1000),
            msg: rhea_msg("meme.near", "wrap.near", 5),
            gas: U64(150 * TGAS),
        }]
    };
    let mut c = with_automation();
    let id = sell_order(&mut c);
    exec_order(&mut c, id, sell_ops());
    settle_order(&mut c, ok_json(0), id);
    assert!(c.get_order(U64(id)).is_none(), "non-wrap token_in reporting 0 must not reopen");
    assert!(get_logs().iter().any(|l| l.contains("order_consumed_unproven_refund")));
    // failed batch (runtime revert) is a provable refund -> reopened
    let mut c = with_automation();
    let id = sell_order(&mut c);
    exec_order(&mut c, id, sell_ops());
    settle_order(&mut c, PromiseResult::Failed, id);
    assert!(!c.get_order(U64(id)).unwrap().pending);
    // wrap.near (buy order) reporting 0 -> reopened
    let mut c = with_automation();
    let id = place_buy(&mut c, NEAR, 5);
    exec_order(&mut c, id, order_buy_ops(NEAR, 5));
    settle_order(&mut c, ok_json(0), id);
    assert!(!c.get_order(U64(id)).unwrap().pending);
}

/// A1 u05 (ported): settlement completes whatever size the swap result is (order never stuck).
#[test]
fn a1_u05_settle_completes_for_any_result_size() {
    for size in [128usize, 100_000, 1_000_000, 3_000_000] {
        let mut c = with_automation();
        let id = place_buy(&mut c, NEAR / 2, 5);
        exec_order(&mut c, id, order_buy_ops(NEAR / 2, 5));
        let mut big = vec![b'0'; size];
        big[0] = b'"';
        big[size - 1] = b'"';
        testing_env!(
            VMContextBuilder::new()
                .current_account_id(me())
                .predecessor_account_id(me())
                .signer_account_id(me())
                .storage_usage(STORAGE_BYTES)
                .account_balance(NearToken::from_yoctonear(10 * NEAR))
                .block_timestamp(T0 + 3)
                .prepaid_gas(Gas::from_tgas(GAS_CALLBACK))
                .build(),
            near_sdk::test_vm_config(),
            near_sdk::RuntimeFeesConfig::test(),
            Default::default(),
            vec![PromiseResult::Successful(big)],
        );
        c.on_swap_settled(
            format!("order:{id}"),
            U128(NEAR / 2),
            U128(NEAR / 2),
            U128(NEAR / 200),
            U64(D0),
            Some(U64(id)),
            None,
            None,
            None,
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
        // settlement ran: never left Pending ("000..0" = 0 used -> wNEAR order reopened;
        // oversized result = success, all used -> filled)
        assert!(c.get_order(U64(id)).is_none_or(|o| !o.pending), "{size}: order left Pending");
    }
}

/// C70-29 (F2): `op` lists exactly the stored orders that are `pending`, ascending (every path that starts or ends a
/// fire calls this after it).
pub(crate) fn pending_record_exact() -> Vec<u64> {
    let mut want: Vec<u64> = order_index()
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| load_order(*id).is_some_and(|o| o.pending))
        .collect();
    want.sort_unstable();
    assert_eq!(pending_order_ids(), want, "op = the pending orders");
    want
}

/// C70-29 (F2): an order record is written and removed only by the order store (`save_order`, `drop_orders`), the
/// one place `op` is kept, so no path can store a pending order without listing it. Every non-test source is read.
#[test]
fn c70_29_order_records_written_only_by_the_order_store() {
    fn walk(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if p.is_dir() {
                if name != "tests" {
                    walk(&p, out);
                }
            } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
                out.push((p.display().to_string(), std::fs::read_to_string(&p).unwrap()));
            }
        }
    }
    let mut files = vec![];
    walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    assert!(files.len() > 20, "{} sources", files.len());
    // the enclosing fn of every `order_key(` use
    let mut uses = vec![];
    for (path, src) in &files {
        let mut f = String::new();
        for line in src.lines() {
            let t = line.trim_start();
            if let Some(rest) =
                t.strip_prefix("fn ").or(t.strip_prefix("pub(crate) fn ")).or(t.strip_prefix("pub fn "))
            {
                f = rest.split('(').next().unwrap().to_string();
            }
            if line.contains("order_key(") {
                uses.push(format!("{}:{f}", path.rsplit('/').next().unwrap()));
            }
        }
    }
    uses.sort();
    assert_eq!(
        uses,
        ["lib.rs:drop_orders", "lib.rs:load_order", "lib.rs:order_key", "lib.rs:save_order"],
        "an order record written outside the order store would skip `op`"
    );
    // the one fire that sets `pending` persists it through save_order
    let lib = &files.iter().find(|(p, _)| p.ends_with("/src/lib.rs")).unwrap().1;
    assert_eq!(lib.matches("order.pending = true;\n        save_order(order_id.0, &order);").count(), 1);
    // every `pending = true` in the sources: that one, and a continuation route's (its own record, chain/exec.rs)
    let mut sets: Vec<String> = files
        .iter()
        .flat_map(|(p, s)| {
            s.lines()
                .filter(|l| l.contains(".pending = true"))
                .map(move |l| format!("{}: {}", p.rsplit("/src/").next().unwrap(), l.trim()))
        })
        .collect();
    sets.sort();
    assert_eq!(
        sets,
        ["chain/exec.rs: r.pending = true;", "lib.rs: order.pending = true;"],
        "one place an order goes Pending"
    );
}

/// C70-29 (F2): `op` on every path that starts or ends an order fire: the fire, a cancel while pending, a
/// failed settle (reopen), a fill (consumed), a prune of an expired pending order; an id left in `op` for an order
/// that is gone or not pending holds nothing; `migrate` builds `op` on a hop and keeps it on a reinstall.
#[test]
fn c70_29_pending_record_follows_every_path() {
    let place = |c: &mut TradingAccount, exp: u64| {
        c.place_order(
            a("wrap.near"),
            a("meme.near"),
            U128(NEAR / 100),
            U128(5),
            String::new(),
            U64(exp),
            vec![a("v2.ref-finance.near")],
        )
        .0
    };
    let mut c = with_automation();
    big_ctx(me().as_str(), T0 + 1);
    let (a1, a2, a3) = (place(&mut c, T0 + 10), place(&mut c, T0 + 10), place(&mut c, T0 + 10));
    assert!(pending_record_exact().is_empty());
    // fire: listed
    exec_order(&mut c, a1, order_buy_ops(NEAR / 100, 5));
    exec_order(&mut c, a2, order_buy_ops(NEAR / 100, 5));
    exec_order(&mut c, a3, order_buy_ops(NEAR / 100, 5));
    assert_eq!(pending_record_exact(), vec![a1, a2, a3]);
    assert!(crate::upgrade::in_flight());
    // a failed settle reopens: unlisted
    settle_order(&mut c, PromiseResult::Failed, a1);
    assert!(!c.get_order(U64(a1)).unwrap().pending);
    assert_eq!(pending_record_exact(), vec![a2, a3]);
    // a fill consumes: unlisted
    settle_order(&mut c, ok_json(NEAR / 100), a2);
    assert!(c.get_order(U64(a2)).is_none());
    assert_eq!(pending_record_exact(), vec![a3]);
    // a cancel while pending: unlisted
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 2);
    c.cancel_order(U64(a3));
    assert!(pending_record_exact().is_empty());
    // past the settle window (its mark is a block height): only an order can hold the account in flight
    let hop = || {
        testing_env!(VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .account_balance(NearToken::from_yoctonear(100 * NEAR))
            .storage_usage(100_000)
            .block_timestamp(T0 + 3_000 * NS_PER_SEC)
            .block_height(10_000)
            .build())
    };
    hop();
    assert!(!crate::upgrade::in_flight());
    // a stale id (a test-only write: no path leaves one) for an order that is not pending, or gone, holds nothing
    set_pending_order_ids(&vec![a1, 999]);
    assert!(!crate::upgrade::in_flight());
    set_pending_order_ids(&vec![]);
    // an expired pending order pruned by a placement: unlisted
    exec_order(&mut c, a1, order_buy_ops(NEAR / 100, 5));
    assert_eq!(pending_record_exact(), vec![a1]);
    hop();
    assert!(crate::upgrade::in_flight(), "listed and pending: in flight from op alone");
    big_ctx(me().as_str(), T0 + 100);
    place(&mut c, T0 + 3_600 * NS_PER_SEC);
    assert!(c.get_order(U64(a1)).is_none(), "pruned");
    assert!(pending_record_exact().is_empty());
    // migrate on a hop from 1.6.0 builds `op` from the stored orders: a pending one (a fire older code started
    // after its door) refuses the install
    let b1 = place(&mut c, T0 + 3_600 * NS_PER_SEC);
    exec_order(&mut c, b1, order_buy_ops(NEAR / 100, 5));
    let raw = |c: &TradingAccount| {
        env::state_write(c);
        env::storage_remove(K_ORDERS_PENDING);
    };
    raw(&c);
    env::storage_write(crate::upgrade::K_STATE_VERSION, &160u32.to_le_bytes());
    hop();
    assert_eq!(panics(|| drop(TradingAccount::migrate())), "E_IN_FLIGHT");
    assert_eq!(pending_order_ids(), vec![b1], "built by the hop's walk (reverted with the refusal on chain)");
    // a reinstall reads the `op` it kept: refused while listed, installed once the fire ends
    env::storage_write(crate::upgrade::K_STATE_VERSION, &crate::upgrade::STATE_VERSION.to_le_bytes());
    assert_eq!(panics(|| drop(TradingAccount::migrate())), "E_IN_FLIGHT");
    settle_order(&mut c, PromiseResult::Failed, b1);
    hop();
    env::state_write(&c);
    let _ = TradingAccount::migrate();
    assert!(pending_record_exact().is_empty());
    // the hop with nothing pending installs, `op` absent
    env::storage_write(crate::upgrade::K_STATE_VERSION, &160u32.to_le_bytes());
    let _ = TradingAccount::migrate();
    assert!(!env::storage_has_key(K_ORDERS_PENDING));
}

/// C70-29 (F2): after any sequence of place, fire, settle (fill or reopen), cancel, expiry (a later placement prunes)
/// and UpdateOrder, `op` equals the walk's set of pending orders. Seeded (xorshift), deterministic: 300 sequences of
/// 24 ops, each on a fresh mocked chain; a refused op is part of the sequence (a mocked panic keeps its writes, the
/// harsher case). The contract has no cancel-all path.
#[test]
fn c70_29_pending_record_equals_the_walk_after_random_sequences() {
    let mut quiet = Some(std::panic::take_hook());
    std::panic::set_hook(Box::new(|_| {}));
    let mut seed: u64 = 0x7029_0025_f00d_beef;
    let mut stats = [0usize; 4]; // fires that went pending, settles that ended one, prunes of a pending one, max op
    for seq in 0..300u64 {
        seed ^= seq.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let s0 = seed;
        let r = std::thread::spawn(move || {
            let mut x = s0 | 1;
            let mut next = move |n: u64| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x % n
            };
            let try_ = |f: &mut dyn FnMut()| drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)));
            let mut st = [0usize; 4];
            let mut c = with_automation();
            let mut now = T0 + 1;
            for step in 0..24u64 {
                now += next(2) * NS_PER_SEC;
                let ids: Vec<u64> = order_index().iter().map(|(id, _)| *id).collect();
                let pick = if ids.is_empty() { 1 } else { ids[next(ids.len() as u64) as usize] };
                let before = pending_order_ids();
                match next(7) {
                    0 => try_(&mut || {
                        big_ctx(me().as_str(), now);
                        c.place_order(
                            a("wrap.near"),
                            a("meme.near"),
                            U128(NEAR / 1000),
                            U128(5),
                            String::new(),
                            U64(now + (1 + next(4)) * NS_PER_SEC),
                            vec![a("v2.ref-finance.near")],
                        );
                    }),
                    1 => try_(&mut || {
                        ctx(me().as_str(), 0, 10 * NEAR, now);
                        // C70-28: fire on the order's current revision, so the fire path is exercised
                        let rev = Some(U64(crate::fires::revision(pick)));
                        c.execute_order(U64(pick), order_buy_ops(NEAR / 1000, 5), None, rev);
                    }),
                    k @ (2 | 3) => try_(&mut || {
                        let res = if k == 2 { ok_json(NEAR / 1000) } else { PromiseResult::Failed };
                        testing_env!(
                            VMContextBuilder::new()
                                .current_account_id(me())
                                .predecessor_account_id(me())
                                .signer_account_id(me())
                                .storage_usage(STORAGE_BYTES)
                                .account_balance(NearToken::from_yoctonear(10 * NEAR))
                                .block_timestamp(now)
                                .build(),
                            near_sdk::test_vm_config(),
                            near_sdk::RuntimeFeesConfig::test(),
                            Default::default(),
                            vec![res],
                        );
                        c.on_swap_settled(
                            format!("order:{pick}"),
                            U128(NEAR / 1000),
                            U128(NEAR / 1000),
                            U128(NEAR / 100_000),
                            U64(D0),
                            Some(U64(pick)),
                            None,
                            None,
                            None,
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
                    }),
                    4 => try_(&mut || {
                        ctx(me().as_str(), 0, 10 * NEAR, now);
                        c.cancel_order(U64(pick));
                    }),
                    5 => try_(&mut || {
                        ctx(me().as_str(), 0, 10 * NEAR, now);
                        let amount_in = load_order(pick).map_or(U128(1), |o| o.amount_in);
                        let u = update::OrderUpdate {
                            order_id: U64(pick),
                            amount_in,
                            min_out: Some(U128(6)),
                            trigger_meta: None,
                            expires_at_ns: Some(U64(now + 3 * NS_PER_SEC)),
                            max_out: None,
                            min_mid: None,
                            max_mid: None,
                            dexes: None,
                            route_mids: None,
                            route_edges: None,
                        };
                        c.execute(
                            vec![Op::UpdateOrder(u)],
                            format!("u{step}"),
                            U64(now + 60 * NS_PER_SEC),
                            U128(0),
                        );
                    }),
                    _ => now += 5 * NS_PER_SEC, // everything listed so far expires: the next placement prunes it
                }
                let after = pending_record_exact();
                st[0] += after.iter().filter(|i| !before.contains(i)).count();
                let gone: Vec<&u64> = before.iter().filter(|i| !after.contains(i)).collect();
                st[1] += gone.iter().filter(|i| load_order(***i).is_some()).count();
                st[2] += gone.iter().filter(|i| load_order(***i).is_none()).count();
                st[3] = st[3].max(after.len());
            }
            st
        })
        .join();
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                std::panic::set_hook(quiet.take().unwrap());
                let why = e.downcast_ref::<String>().cloned().unwrap_or_default();
                panic!("sequence {seq} (seed {s0:#x}): {why}");
            }
        };
        for i in 0..3 {
            stats[i] += r[i];
        }
        stats[3] = stats[3].max(r[3]);
    }
    std::panic::set_hook(quiet.take().unwrap());
    println!("c70_29 property [listed by a fire, unlisted with the order kept, unlisted with it gone, max listed]: {stats:?}");
    // the sequences reach every transition (seeded: [224, 46, 146, 2] every run)
    assert!(stats[0] >= 200 && stats[1] >= 40 && stats[2] >= 100 && stats[3] >= 2, "{stats:?}");
}

/// A1 u06 (ported): a Pending order pruned after expiry is never reopened by a late settle.
#[test]
fn a1_u06_pruned_pending_order_is_not_resurrected() {
    let mut c = with_automation();
    big_ctx(me().as_str(), T0 + 1);
    let id = c
        .place_order(
            a("wrap.near"),
            a("meme.near"),
            U128(NEAR / 2),
            U128(5),
            String::new(),
            U64(T0 + 10),
            vec![a("v2.ref-finance.near")],
        )
        .0;
    exec_order(&mut c, id, order_buy_ops(NEAR / 2, 5));
    big_ctx(me().as_str(), T0 + 100);
    c.place_order(
        a("wrap.near"),
        a("meme.near"),
        U128(1),
        U128(1),
        String::new(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a("v2.ref-finance.near")],
    );
    assert!(c.get_order(U64(id)).is_none());
    for res in [PromiseResult::Failed, ok_json(0)] {
        settle_order(&mut c, res, id);
        assert!(c.get_order(U64(id)).is_none(), "reopened a pruned order");
    }
}

mod audit_a;
mod audit_ext;
mod intents;
mod v143;
mod v144;
mod v145;
mod v146;
mod v147;
mod v147_init;
mod v148;
mod v149;
mod v160;
mod v161;
mod v170;
mod v170_adapter;
mod v170_audit_fixes;
mod v170_builder;
mod v170_chains;
mod v170_close;
mod v170_config;
mod v170_convert;
mod v170_deliver;
mod v170_dispatch;
mod v170_fires;
mod v170_frozen;
mod v170_frozen_fix;
mod v170_gas_fit;
mod v170_gas_key;
mod v170_marks;
mod v170_pages;
mod v170_pqc;
mod v170_r5_audit_fixes;
mod v170_route_op;
mod v170_routes;
mod v170_withdraw_all;
mod v170_wp5b;
mod v170_wp5b_dispatch;
mod v170_wp5b_sync;
mod v170_wp6;
mod v170_wp8;

// ======================= v1.4.2: re-audit C1 =======================

/// Fires a stored BUY with `pk`. v1.4.7: relayer buys are allowed but charged in full to the
/// weekly relayer allowance, which is set to 0 here: a relayer (role-set member) gets
/// E_RELAYER_WEEKLY, a device key is never weekly-charged.
fn buy_fire_by(c: &mut TradingAccount, pk: PublicKey, id: u64) -> String {
    ctx_pk(me().as_str(), Some(pk), 0, T0 + 2);
    near_sdk::env::storage_write(b"ra", &0u128.to_le_bytes());
    panics(std::panic::AssertUnwindSafe(|| {
        c.execute_order(U64(id), order_buy_ops(NEAR, 5), None, crate::tests::rev(U64(id)))
    }))
}

fn key_cb(result: PromiseResult) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
}

/// C1-M1 (revoke window): the revoked key stays a relayer (never a device) until a DeleteKey of it
/// is confirmed by on_relayer_key_deleted. v1.7 (WP10, plan §5.12): its fire is refused at once
/// (E_AUTOMATION_RETIRED, was: it fired until deleted); a failed DeleteKey leaves it dead, still a
/// relayer. v1.7 (C70-81): both doors keep 1.6.0's meaning (the slot vacated, the DeleteKey sent).
#[test]
fn c1_m1_revoked_relayer_stays_relayer_until_deletion_confirmed() {
    for by_owner in [true, false] {
        let mut c = with_automation();
        let id = place_buy(&mut c, NEAR, 5);
        if by_owner {
            ctx("owner.near", 1, 10 * NEAR, T0 + 1);
            c.owner_revoke_automation();
        } else {
            ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
            c.revoke_automation();
        }
        let rs = get_created_receipts();
        assert!(format!("{:?}", rs[0].actions[0]).starts_with("DeleteKey"), "{rs:?}");
        assert_eq!(rs.len(), 2, "DeleteKey + on_relayer_key_deleted");
        assert_eq!(c.get_automation_key(), None);
        assert_eq!(c.get_relayer_keys(), vec![auto_pk()]);
        // refused at once, still a relayer
        assert_eq!(buy_fire_by(&mut c, auto_pk(), id), "E_AUTOMATION_RETIRED");
        ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 3);
        assert_eq!(panics(std::panic::AssertUnwindSafe(|| c.lower_caps(caps(0, 0)))), "E_AUTOMATION_KEY");
        // deletion failed -> still a relayer (dead)
        key_cb(PromiseResult::Failed);
        c.on_relayer_key_deleted(auto_pk());
        assert_eq!(c.get_relayer_keys(), vec![auto_pk()]);
        // deletion confirmed -> leaves the set
        key_cb(PromiseResult::Successful(vec![]));
        c.on_relayer_key_deleted(auto_pk());
        assert!(c.get_relayer_keys().is_empty());
    }
}

/// C1-M1 (rotation window): the NEW key is a relayer before on_automation_set; the OLD one
/// stays a relayer until the batch that deletes it is confirmed.
#[test]
fn c1_m1_rotation_pending_and_retired_keys_are_relayers() {
    let new_pk: PublicKey = "ed25519:DcA2MzgpJbrUATQLLceocVckhhAqrkingax4oJ9kZ847".parse().unwrap();
    for success in [true, false] {
        let mut c = with_automation();
        let id = place_buy(&mut c, NEAR, 5);
        ctx("owner.near", 1, 10 * NEAR, T0 + 1);
        c.owner_set_automation_key(new_pk.clone(), U128(NEAR), None, None);
        assert_eq!(c.get_relayer_keys(), vec![auto_pk(), new_pk.clone()]);
        // v1.7 (WP10): an install in flight is a relayer that doesn't fire yet; the current key does
        assert_eq!(buy_fire_by(&mut c, new_pk.clone(), id), "E_AUTOMATION_RETIRED");
        assert_eq!(buy_fire_by(&mut c, auto_pk(), id), "E_RELAYER_WEEKLY");
        // the owner can't make a relayer key a device key meanwhile
        ctx("owner.near", 1, 10 * NEAR, T0 + 1);
        let pk = new_pk.clone();
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| c.owner_add_key(pk, KeyKind::FunctionCall))),
            "E_AUTOMATION_KEY"
        );
        // v1.7 (WP10, review m8): the receipt 1.7.0 sends (`kind: now`; the batch holds no DeleteKey of the old key)
        key_cb(if success { PromiseResult::Successful(vec![]) } else { PromiseResult::Failed });
        c.on_automation_set(new_pk.clone(), None, Some(true), Some("now".into()), None);
        if success {
            // the old key stays a relayer, retired (refused, never a device) until its DeleteKey is confirmed
            assert_eq!(c.get_relayer_keys(), vec![auto_pk(), new_pk.clone()]);
            assert_eq!(c.get_automation_key(), Some(new_pk.clone()));
            assert_eq!(buy_fire_by(&mut c, auto_pk(), id), "E_AUTOMATION_RETIRED");
        } else {
            assert_eq!(c.get_relayer_keys(), vec![auto_pk()]);
            assert_eq!(c.get_automation_key(), Some(auto_pk()));
        }
    }
}

/// C1-M1: the role set is bounded. v1.4.3 (ROLESET-001): only one change may be in flight, so
/// a second install before the first callback is refused (the set holds current + pending).
#[test]
fn c1_m1_role_set_bounded() {
    let mut c = with_automation();
    let pk = |i: u8| -> PublicKey {
        format!("ed25519:{}", near_sdk::bs58::encode([i; 32]).into_string()).parse().unwrap()
    };
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    c.owner_set_automation_key(pk(1), U128(NEAR), None, None); // callback never arrives
    assert_eq!(c.get_relayer_keys().len(), 2);
    for i in 2..MAX_RELAYER_KEYS as u8 + 2 {
        ctx("owner.near", 1, 10 * NEAR, T0 + 1);
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| c.owner_set_automation_key(
                pk(i),
                U128(NEAR),
                None,
                None
            ))),
            "E_AUTOMATION_BUSY"
        );
    }
    assert_eq!(c.get_relayer_keys().len(), 2);
    // the bound itself still holds for sets written before v1.4.3
    let full: Vec<PublicKey> = (1..=MAX_RELAYER_KEYS as u8).map(pk).collect();
    near_sdk::env::storage_write(b"ar", &near_sdk::borsh::to_vec(&full).unwrap());
    near_sdk::env::storage_remove(b"ak");
    assert_eq!(
        panics(|| {
            relayer_role_add(&pk(99));
        }),
        "E_AUTOMATION_BUSY"
    );
}

/// C1-L3: a relayer fire costs max(min_out, allowance / 20): tiny-min_out orders can't fire
/// without limit.
#[test]
fn c1_l3_relayer_fire_floor() {
    let mut c = with_automation_weekly(V147_DEFAULT_WEEKLY);
    let floor = V147_DEFAULT_WEEKLY / MAX_RELAYER_FIRES_PER_WEEK;
    let mut fired = 0;
    for i in 0..25u64 {
        let id = place_sell(&mut c, 10u128.pow(24), 1);
        ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 10 + i);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            c.execute_order(U64(id), order_sell_ops(10u128.pow(24), 1), None, crate::tests::rev(U64(id)))
        }));
        if r.is_ok() {
            fired += 1;
        }
    }
    assert_eq!(fired, MAX_RELAYER_FIRES_PER_WEEK as usize);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 100);
    assert_eq!(c.get_relayer_week().spent_yocto.0, floor * MAX_RELAYER_FIRES_PER_WEEK);
    // a large order counts its min_out
    let mut c = with_automation_weekly(V147_DEFAULT_WEEKLY);
    let id = place_sell(&mut c, 10u128.pow(24), 3 * NEAR);
    relayer_fire(&mut c, id, 10u128.pow(24), 3 * NEAR, T0 + 2);
    assert_eq!(c.get_relayer_week().spent_yocto.0, 3 * NEAR);
}

// ======================= v1.5: Shards (ShardsBuy / ShardsSell / ShardsWithdrawQuote) =======================

const SHARDS_F: &str = "factory.shardsmarket.near";
const SHARDS_T: &str = "l000143.factory.shardsmarket.near";
/// Shards token registration (storage_balance_bounds min = max)
const SHARDS_REG: u128 = 5_000_000_000_000_000_000_000;

fn new_shards_account() -> TradingAccount {
    ctx("tt.near", 0, NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, NEAR, T0);
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        vec![
            Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic },
            Dex { id: a("dclv2.ref-labs.near"), kind: DexKind::RheaDcl },
            Dex { id: a("dex.intear.near"), kind: DexKind::Plach },
            Dex { id: a(SHARDS_F), kind: DexKind::ShardsToken },
        ],
        a("wrap.near"),
        None,
        None,
        None,
    )
}

fn shards_buy_ops(token: &str, amount: u128, min_out: u128) -> Vec<Op> {
    vec![
        Op::NearDeposit { amount: U128(amount) },
        Op::StorageDeposit { token: a(token), amount: U128(SHARDS_REG) },
        Op::ShardsBuy {
            token: a(token),
            amount: U128(amount),
            min_out: U128(min_out),
            gas: U64(100 * TGAS),
            pay: None,
        },
    ]
}

fn shards_sell_op(token: &str, amount: u128, min_out: u128) -> Op {
    Op::ShardsSell { token: a(token), amount: U128(amount), min_out: U128(min_out), gas: U64(50 * TGAS) }
}

/// (receiver, method, args json, deposit, gas) of every function call created so far
fn calls() -> Vec<(AccountId, String, near_sdk::serde_json::Value, u128, Gas, Vec<u64>)> {
    get_created_receipts()
        .into_iter()
        .flat_map(|r| {
            let (rcv, deps) = (r.receiver_id.clone(), r.receipt_indices.clone());
            r.actions
                .into_iter()
                .filter_map(move |x| match x {
                    MockAction::FunctionCallWeight {
                        method_name,
                        args,
                        attached_deposit,
                        prepaid_gas,
                        ..
                    } => Some((
                        rcv.clone(),
                        String::from_utf8(method_name).unwrap(),
                        super::tests::v170_deliver::raw_or_json(&args),
                        attached_deposit.as_yoctonear(),
                        prepaid_gas,
                        deps.clone(),
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn shards_token_of_rule() {
    let f = a(SHARDS_F);
    for ok in [SHARDS_T, "l000000.factory.shardsmarket.near", "x.factory.shardsmarket.near"] {
        assert!(msg::shards_token_of(&f, &a(ok)), "{ok}");
    }
    for bad in [
        SHARDS_F,                                      // the factory itself
        "shardsmarket.near",                           // its parent
        "x.y.factory.shardsmarket.near",               // could be created by a token
        "xfactory.shardsmarket.near",                  // no dot before the suffix
        "l000143.factory.shardsmarket.near.evil.near", // suffix not at the end
        "evil.near",
        "l000143.factory.shardsmarket.nea",
    ] {
        assert!(!msg::shards_token_of(&f, &a(bad)), "{bad}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]
    /// The suffix rule equals "exactly one label, then '.', then the factory id", for any ids.
    #[test]
    fn shards_token_of_matches_reference(label in "[a-z0-9_.-]{0,12}", tail in "[a-z0-9.]{0,6}", f in "[a-z]{1,8}\\.near") {
        let f: AccountId = match f.parse() { Ok(x) => x, Err(_) => return Ok(()) };
        let s = format!("{label}.{f}{tail}");
        if let Ok(t) = s.parse::<AccountId>() {
            let reference = tail.is_empty() && !label.is_empty() && !label.contains('.');
            prop_assert_eq!(msg::shards_token_of(&f, &t), reference);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(150))]

    /// The buy msg the contract builds is valid JSON with exactly the 6 known fields, whatever
    /// client_order_id holds (quotes, backslashes, unicode): nothing a caller sends can add a field.
    #[test]
    fn shards_buy_msg_has_exactly_six_fields(id in "\\PC{1,16}", min_out in 1u128..u128::MAX) {
        let mut c = new_shards_account();
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let ops = vec![Op::ShardsBuy { token: a(SHARDS_T), amount: U128(NEAR / 10), min_out: U128(min_out), gas: U64(100 * TGAS), pay: None }];
        c.execute(ops, id.clone(), U64(T0 + 60 * NS_PER_SEC), U128(NEAR));
        let cs = calls();
        let (_, _, args, _, _, _) = cs.iter().find(|c| c.1 == "ft_transfer_call").unwrap();
        let m: near_sdk::serde_json::Value = near_sdk::serde_json::from_str(args["msg"].as_str().unwrap()).unwrap();
        let o = m.as_object().unwrap();
        prop_assert_eq!(o.len(), 6);
        prop_assert_eq!(o["order_id"].as_str().unwrap(), id.as_str());
        prop_assert_eq!(o["min_amount_out"].as_str().unwrap(), min_out.to_string());
        prop_assert!(!o.contains_key("recipient_id"));
    }
}

/// Buy: [NearDeposit, StorageDeposit(token), ShardsBuy] -> wrap batch (near_deposit +
/// ft_transfer_call to the token with the contract-built msg), token registration, and the
/// on_swap_settled callback (proof "wrap") after the wrap batch only.
#[test]
fn shards_buy_shape() {
    let mut c = new_shards_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, shards_buy_ops(SHARDS_T, NEAR, 7), "o1", 2 * NEAR);
    assert_eq!(c.get_day().spent_yocto.0, NEAR + NEAR / 100 + SHARDS_REG);
    let cs = calls();
    let ftc = cs.iter().find(|c| c.1 == "ft_transfer_call").unwrap();
    assert_eq!(ftc.0, a("wrap.near"));
    assert_eq!(ftc.2["receiver_id"], SHARDS_T);
    assert_eq!(ftc.2["amount"], NEAR.to_string());
    assert_eq!(ftc.3, 1);
    assert_eq!(ftc.4, Gas::from_tgas(100));
    assert_eq!(
        ftc.2["msg"],
        format!(
            r#"{{"v":1,"action":"buy","order_id":"o1","min_amount_out":"7","max_total_fee_bps":1100,"deadline_ns":"{}"}}"#,
            T0 + 1 + MAX_EXPIRY_AHEAD_NS
        )
    );
    let reg = cs.iter().find(|c| c.1 == "storage_deposit" && c.0 == a(SHARDS_T)).unwrap();
    assert_eq!(reg.3, SHARDS_REG);
    assert_eq!(reg.2["account_id"], me().as_str());
    let cb = cs.iter().find(|c| c.1 == "on_swap_settled").unwrap();
    assert_eq!(cb.0, me());
    assert_eq!(cb.2["proof"], "wrap");
    assert_eq!(cb.2["amount"], NEAR.to_string());
    assert_eq!(cb.2["counted"], NEAR.to_string());
    assert_eq!(cb.2["fee"], (NEAR / 100).to_string());
    // nothing is sent to the factory, and no call names a recipient
    assert!(cs.iter().all(|c| c.0 != a(SHARDS_F)));
    assert!(cs.iter().all(|c| c.2.get("recipient_id").is_none()));
}

/// Sell: token.sell_exact_in (1 yocto) then on_shards_sold (static GAS_SHARDS_SOLD_CB) carrying the
/// settle args; the reserved fee is bps(min_out) and a sell counts only that fee.
#[test]
fn shards_sell_shape() {
    let mut c = new_shards_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![shards_sell_op(SHARDS_T, 10u128.pow(24), NEAR)], "s1", 2 * NEAR);
    assert_eq!(c.get_day().spent_yocto.0, NEAR / 100);
    let cs = calls();
    assert_eq!(cs.len(), 2, "{cs:?}");
    let sell = &cs[0];
    assert_eq!((sell.0.as_str(), sell.1.as_str(), sell.3), (SHARDS_T, "sell_exact_in", 1));
    assert_eq!(
        sell.2,
        near_sdk::serde_json::json!({"amount": 10u128.pow(24).to_string(), "min_amount_out": NEAR.to_string(),
            "max_total_fee_bps": 1100, "deadline_ns": (T0 + 1 + MAX_EXPIRY_AHEAD_NS).to_string()})
    );
    let cb = &cs[1];
    assert_eq!((cb.0.clone(), cb.1.as_str()), (me(), "on_shards_sold"));
    assert_eq!(cb.4, Gas::from_tgas(GAS_SHARDS_SOLD_CB));
    assert_eq!(cb.5, vec![0], "after the sell only");
    assert_eq!(cb.2["token"], SHARDS_T);
    let s: near_sdk::serde_json::Value =
        near_sdk::serde_json::from_str(cb.2["settle"].as_str().unwrap()).unwrap();
    assert_eq!(s["proof"], "shards_sell");
    assert_eq!(s["fee"], (NEAR / 100).to_string());
    assert_eq!(s["counted"], "0");
}

#[test]
fn shards_rejections() {
    type Case = (&'static str, Vec<Op>, bool);
    let buy = |t: &str| Op::ShardsBuy {
        token: a(t),
        amount: U128(NEAR),
        min_out: U128(1),
        gas: U64(100 * TGAS),
        pay: None,
    };
    let cases: Vec<Case> = vec![
        ("E_BAD_DEX", vec![buy("evil.near")], true),
        ("E_BAD_DEX", vec![buy(SHARDS_F)], true),
        ("E_BAD_DEX", vec![buy("x.l000143.factory.shardsmarket.near")], true),
        ("E_BAD_DEX", vec![shards_sell_op("l1.evil.near", 1, 1)], true),
        ("E_BAD_DEX", vec![Op::ShardsWithdrawQuote { token: a(SHARDS_F) }], true),
        // an account whose allowlist has no ShardsToken entry
        ("E_BAD_DEX", vec![buy(SHARDS_T)], false),
        // no raw msg path to a Shards token or to the factory
        (
            "E_BAD_DEX",
            vec![Op::FtTransferCall {
                token: a("wrap.near"),
                receiver_id: a(SHARDS_T),
                amount: U128(NEAR),
                msg: r#"{"v":1,"action":"buy","order_id":"x","min_amount_out":"1","max_total_fee_bps":1100,"deadline_ns":"1","recipient_id":"evil.near"}"#.into(),
                gas: U64(100 * TGAS),
            }],
            true,
        ),
        (
            "E_BAD_DEX",
            vec![Op::FtTransferCall {
                token: a("wrap.near"),
                receiver_id: a(SHARDS_F),
                amount: U128(NEAR),
                msg: "{}".into(),
                gas: U64(100 * TGAS),
            }],
            true,
        ),
        // the factory is not a storage target; a token not traded in this execute neither
        ("E_STORAGE_TARGET", vec![Op::StorageDeposit { token: a(SHARDS_F), amount: U128(SHARDS_REG) }], true),
        (
            "E_STORAGE_TARGET",
            vec![
                Op::StorageDeposit { token: a("l9.factory.shardsmarket.near"), amount: U128(SHARDS_REG) },
                buy(SHARDS_T),
            ],
            true,
        ),
        ("E_BAD_OP", vec![Op::ShardsBuy { token: a(SHARDS_T), amount: U128(0), min_out: U128(1), gas: U64(100 * TGAS), pay: None }], true),
        ("E_BAD_OP", vec![Op::ShardsBuy { token: a(SHARDS_T), amount: U128(1), min_out: U128(0), gas: U64(100 * TGAS), pay: None }], true),
        ("E_BAD_OP", vec![shards_sell_op(SHARDS_T, 1, 0)], true),
        ("E_BAD_OP", vec![shards_sell_op(SHARDS_T, 0, 1)], true),
        ("E_GAS", vec![Op::ShardsBuy { token: a(SHARDS_T), amount: U128(1), min_out: U128(1), gas: U64(151 * TGAS), pay: None }], true),
        ("E_GAS", vec![Op::ShardsBuy { token: a(SHARDS_T), amount: U128(1), min_out: U128(1), gas: U64(19 * TGAS), pay: None }], true),
        ("E_GAS", vec![Op::ShardsSell { token: a(SHARDS_T), amount: U128(1), min_out: U128(1), gas: U64(101 * TGAS) }], true),
        // one swap, last
        ("E_BAD_OP", vec![shards_sell_op(SHARDS_T, 1, 1), Op::NearWithdraw { amount: U128(1) }], true),
        ("E_BAD_OP", vec![shards_sell_op(SHARDS_T, 1, 1), buy(SHARDS_T)], true),
    ];
    for (code, ops, shards) in cases {
        let mut c = if shards { new_shards_account() } else { new_account() };
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let dbg = format!("{ops:?}");
        assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec(&mut c, ops, "r1", 2 * NEAR))), code, "{dbg}");
    }
}

fn shards_cb_ctx(result: PromiseResult, balance: u128) {
    shards_cb_ctx_gas(result, balance, GAS_SHARDS_SOLD_CB)
}

/// The mock's fee schedule differs from the chain's; real gas is measured in the sandbox.
fn shards_cb_ctx_gas(result: PromiseResult, balance: u128, tgas: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .storage_usage(STORAGE_BYTES)
            .account_balance(NearToken::from_yoctonear(balance))
            .block_timestamp(T0 + 5)
            .prepaid_gas(Gas::from_tgas(tgas))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![result],
    );
}

fn sell_settle(fee: u128, order_id: Option<u64>) -> String {
    let o = order_id.map_or(String::new(), |i| format!(r#","order_id":"{i}""#));
    format!(
        r#"{{"client_order_id":"s1","amount":"{}","counted":"0","fee":"{fee}","day_start":"{D0}","proof":"shards_sell"{o}}}"#,
        10u128.pow(24)
    )
}

/// sell_exact_in reverted -> settled as failed: no payout call, no fee, the reserved fee returns.
#[test]
fn shards_sold_failed_returns_spend() {
    let mut c = new_shards_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![shards_sell_op(SHARDS_T, 10u128.pow(24), NEAR)], "s1", 2 * NEAR);
    assert_eq!(c.day.spent_yocto, NEAR / 100);
    shards_cb_ctx(PromiseResult::Failed, 10 * NEAR);
    c.on_shards_sold(a(SHARDS_T), sell_settle(NEAR / 100, None));
    assert_eq!(c.day.spent_yocto, 0);
    assert!(calls().is_empty());
    assert_eq!(fee_paid(), 0);
    assert!(get_logs().iter().any(|l| l.contains(r#""event":"settled""#) && l.contains(r#""used":"0""#)));
}

/// Credited -> withdraw_quote{amount: credit} on the token (1 yocto, never a recipient_id), then
/// on_shards_settled with the credit and the liquid balance before the payout.
#[test]
fn shards_sold_withdraws_exact_credit_to_self() {
    let mut c = new_shards_account();
    shards_cb_ctx_gas(ok_json(3 * NEAR), 10 * NEAR, 300);
    c.on_shards_sold(a(SHARDS_T), sell_settle(NEAR / 100, None));
    let cs = calls();
    assert_eq!(cs.len(), 2, "{cs:?}");
    assert_eq!((cs[0].0.as_str(), cs[0].1.as_str(), cs[0].3), (SHARDS_T, "withdraw_quote", 1));
    assert_eq!(cs[0].2, near_sdk::serde_json::json!({"amount": (3 * NEAR).to_string()}));
    assert_eq!(cs[0].4, Gas::from_tgas(GAS_SHARDS_WITHDRAW));
    assert_eq!((cs[1].0.clone(), cs[1].1.as_str()), (me(), "on_shards_settled"));
    assert_eq!(cs[1].5, vec![0]);
    assert_eq!(cs[1].2["credit"], (3 * NEAR).to_string());
    assert_eq!(cs[1].2["liquid_before"], (10 * NEAR - LOCKED).to_string());
    assert_eq!(cs[1].2["settle"]["proof"], "shards_sell");
    assert_eq!(fee_paid(), 0, "no fee before the payout arrived");
    // no readable positive credit: used, no payout, no fee
    for r in [ok_json(0), PromiseResult::Successful(b"nope".to_vec()), PromiseResult::Successful(vec![])] {
        let mut c = new_shards_account();
        shards_cb_ctx(r, 10 * NEAR);
        c.on_shards_sold(a(SHARDS_T), sell_settle(NEAR / 100, None));
        assert!(calls().is_empty());
        assert!(get_logs().iter().any(|l| l.contains(r#""fee":"0""#)));
    }
}

/// Fee = fee_bps x min(credit, NEAR that arrived). A token can't raise it above what it paid; a
/// failed payout pays none; an honest output above min_out pays its full bps (counted as spend).
#[test]
fn shards_settled_fee_on_actual_output() {
    let before = 10 * NEAR - LOCKED;
    // (credit, arrived, expected fee)
    for (credit, arrived, fee) in [
        (3 * NEAR, 3 * NEAR, 3 * NEAR / 100), // honest: above the reserved bps(min_out = 1 NEAR)
        (3 * NEAR, 5 * NEAR, 3 * NEAR / 100), // unrelated inflow: capped by the credit
        (1_000 * NEAR, 2 * NEAR, 2 * NEAR / 100), // lying credit: capped by what arrived
        (3 * NEAR, 0, 0),                     // payout failed (credit stays in the token)
    ] {
        let mut c = new_shards_account();
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        exec(&mut c, vec![shards_sell_op(SHARDS_T, 10u128.pow(24), NEAR)], "s1", 2 * NEAR);
        let reserved = NEAR / 100;
        shards_cb_ctx(PromiseResult::Successful(vec![]), 10 * NEAR + arrived);
        let settle: SettleArgs = near_sdk::serde_json::from_str(&sell_settle(reserved, None)).unwrap();
        c.on_shards_settled(settle, U128(credit), U128(before));
        assert_eq!(fee_paid(), fee, "credit {credit} arrived {arrived}");
        assert_eq!(c.day.spent_yocto, fee, "spend = the fee actually charged");
    }
}

/// A Shards order: the token is its venue; the relayer fires the stored sell exactly; a reverted
/// sell reopens it; a sell that went through consumes it (even if the payout failed).
fn shards_with_automation() -> TradingAccount {
    let mut c = new_shards_account();
    ctx("owner.near", 1, 10 * NEAR, T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    c
}

fn place_shards_sell(c: &mut TradingAccount) -> u64 {
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    c.place_order(
        a(SHARDS_T),
        a("wrap.near"),
        U128(10),
        U128(NEAR),
        "{}".into(),
        U64(T0 + 3_600 * NS_PER_SEC),
        vec![a(SHARDS_T)],
    )
    .0
}

#[test]
fn shards_orders() {
    let mut c = shards_with_automation();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            c.place_order(
                a(SHARDS_T),
                a("wrap.near"),
                U128(10),
                U128(NEAR),
                "{}".into(),
                U64(T0 + 3_600 * NS_PER_SEC),
                vec![a(SHARDS_F)],
            );
        })),
        "E_BAD_DEX"
    );
    // relayer: different amount / other token / lower min_out refused (fresh account per case: the
    // mocked env does not revert state on a panic)
    for (ops, code) in [
        (vec![shards_sell_op(SHARDS_T, 11, NEAR)], "E_ORDER_MISMATCH"),
        (vec![shards_sell_op("l9.factory.shardsmarket.near", 10, NEAR)], "E_ORDER_MISMATCH"),
        (vec![shards_sell_op(SHARDS_T, 10, NEAR - 1)], "E_ORDER_MIN_OUT"),
        (
            vec![Op::ShardsWithdrawQuote { token: a(SHARDS_T) }, shards_sell_op(SHARDS_T, 10, NEAR)],
            "E_ORDER_OPS",
        ),
    ] {
        let mut c = shards_with_automation();
        let id = place_shards_sell(&mut c);
        ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 2);
        assert_eq!(
            panics(std::panic::AssertUnwindSafe(|| c.execute_order(
                U64(id),
                ops.clone(),
                None,
                crate::tests::rev(U64(id))
            ))),
            code
        );
    }
    let id = place_shards_sell(&mut c);
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 2);
    c.execute_order(U64(id), vec![shards_sell_op(SHARDS_T, 10, 2 * NEAR)], None, crate::tests::rev(U64(id)));
    assert!(c.get_order(U64(id)).unwrap().pending);
    let cs = calls();
    let settle =
        cs.iter().find(|x| x.1 == "on_shards_sold").unwrap().2["settle"].as_str().unwrap().to_string();
    let v: near_sdk::serde_json::Value = near_sdk::serde_json::from_str(&settle).unwrap();
    // UNR-A-01: the reserved sell fee is from the STORED min_out, not the fire's higher one
    assert_eq!(v["fee"], (NEAR / 100).to_string());
    assert_eq!(v["order_id"], id.to_string());
    // reverted -> reopened
    shards_cb_ctx(PromiseResult::Failed, 10 * NEAR);
    c.on_shards_sold(a(SHARDS_T), settle.clone());
    assert!(!c.get_order(U64(id)).unwrap().pending);
    assert!(get_logs().iter().any(|l| l.contains("order_reopened")));
    // fired again, credited, payout failed -> consumed, no fee
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 3);
    c.execute_order(U64(id), vec![shards_sell_op(SHARDS_T, 10, NEAR)], None, crate::tests::rev(U64(id)));
    let s: SettleArgs = near_sdk::serde_json::from_str(&settle).unwrap();
    shards_cb_ctx(PromiseResult::Failed, 10 * NEAR);
    c.on_shards_settled(s, U128(NEAR), U128(10 * NEAR - LOCKED));
    assert!(c.get_order(U64(id)).is_none());
    assert_eq!(fee_paid(), 0);
    // buy order on the token
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 4);
    let b = c
        .place_order(
            a("wrap.near"),
            a(SHARDS_T),
            U128(NEAR),
            U128(5),
            "{}".into(),
            U64(T0 + 3_600 * NS_PER_SEC),
            vec![a(SHARDS_T)],
        )
        .0;
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 5);
    c.execute_order(U64(b), shards_buy_ops(SHARDS_T, NEAR, 5), None, crate::tests::rev(U64(b)));
    let cs = calls();
    let cb = cs.iter().find(|x| x.1 == "on_swap_settled").unwrap();
    assert_eq!(cb.2["proof"], "wrap");
    assert_eq!(cb.2["order_id"], b.to_string());
    // a refused buy (wrap resolves 0 used) reopens it: the token refunds every refusal in full
    settle_order_proof(&mut c, ok_json(0), b, "wrap");
    assert!(!c.get_order(U64(b)).unwrap().pending);
}

fn settle_order_proof(c: &mut TradingAccount, result: PromiseResult, id: u64, proof: &str) {
    shards_cb_ctx(result, 10 * NEAR);
    c.on_swap_settled(
        format!("order:{id}"),
        U128(NEAR),
        U128(NEAR),
        U128(NEAR / 100),
        U64(D0),
        Some(U64(id)),
        None,
        None,
        Some(proof.into()),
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
}

/// Graduation clamp: the token used only part of the wNEAR (the rest is refunded by wrap): the fee
/// is pro-rata on what was used and the unused spend returns.
#[test]
fn shards_buy_partial_fill_graduation_clamp() {
    let mut c = new_shards_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, shards_buy_ops(SHARDS_T, NEAR, 7), "o1", 2 * NEAR);
    settle(&mut c, ok_json(NEAR / 4), NEAR, NEAR, NEAR / 100, D0);
    assert_eq!(fee_paid(), NEAR / 400);
    assert_eq!(c.day.spent_yocto, NEAR / 4 + NEAR / 400 + SHARDS_REG);
}

/// Recovery: ShardsWithdrawQuote pays the account's own credit (no recipient, not spend).
#[test]
fn shards_withdraw_quote_recovery() {
    let mut c = new_shards_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::ShardsWithdrawQuote { token: a(SHARDS_T) }], "w1", 0);
    assert_eq!(c.day.spent_yocto, 0);
    let cs = calls();
    assert_eq!(cs.len(), 1);
    assert_eq!((cs[0].0.as_str(), cs[0].1.as_str(), cs[0].3), (SHARDS_T, "withdraw_quote", 1));
    assert_eq!(cs[0].2, near_sdk::serde_json::json!({}));
}

/// v1.5 review (Low): a FAILED withdraw_quote pays no fee even when unrelated NEAR arrived in the
/// same window (owner deposit, another payout) and the token claims a credit. Red before the fix:
/// fee = bps(min(credit, arrived)) = 0.03 NEAR.
#[test]
fn shards_settled_failed_payout_no_fee_despite_concurrent_inflow() {
    let mut c = new_shards_account();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![shards_sell_op(SHARDS_T, 10u128.pow(24), NEAR)], "s1", 2 * NEAR);
    // 5 NEAR arrived from elsewhere while the payout failed
    shards_cb_ctx(PromiseResult::Failed, 15 * NEAR);
    let settle: SettleArgs = near_sdk::serde_json::from_str(&sell_settle(NEAR / 100, None)).unwrap();
    c.on_shards_settled(settle, U128(3 * NEAR), U128(10 * NEAR - LOCKED));
    assert_eq!(fee_paid(), 0);
    assert_eq!(c.day.spent_yocto, 0, "the reserved fee returns");
    assert!(get_logs().iter().any(|l| l.contains(r#""event":"settled""#) && l.contains(r#""fee":"0""#)));
}
